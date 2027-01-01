import base64
import hashlib
import json
import os
import re
import secrets
import socket
import struct
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ed25519_rfc8032

TAG = b"fbx-house-adjusted-v1"
FILE = "format2-step.json"
UNSIGNED = "format2-step.unsigned.json"
ASSETS = ("BTC", "USDT")
CLAIM = {"BTC": 10_000_000, "USDT": 10_000_000_000}
QUOTA_CLAIMS_A_DAY = 500
API_GUEST_CLAIMS_A_DAY = 200
DAYS = 30
CLAIMS = (QUOTA_CLAIMS_A_DAY + API_GUEST_CLAIMS_A_DAY) * DAYS
FLOAT = {asset: CLAIM[asset] * CLAIMS for asset in ASSETS}
CEILING = {"BTC": 2_100_000_000_000_000, "USDT": 10**18}
LIMITS = {
    "BTC": {"ceiling": "2100000000000000", "day": "5000000", "exchange_day": None, "net": None},
    "ETH": {"ceiling": "1000000000000000000000000000", "day": None, "exchange_day": None, "net": None},
    "TRX": {"ceiling": "1000000000000000000", "day": None, "exchange_day": None, "net": None},
    "USDT": {"ceiling": "1000000000000000000", "day": "5000000000", "exchange_day": None, "net": None},
}
MARKETS = {"BTC-USDT": {"max_lots": 10_000_000, "max_open": 200, "max_price": 10_000_000_000, "max_value": "100000000000000", "min_price": 1}}
EVIDENCE = {asset: f"format-2 step: the {asset} faucet float, {DAYS} days of {QUOTA_CLAIMS_A_DAY + API_GUEST_CLAIMS_A_DAY} claims" for asset in ASSETS}
USAGE = "usage: format2_step.py prepare <operator key 1> <operator key 2> <directory> | sign <directory> <operator key .pub file> | assemble <directory> | verify <file> [<operator key 1> <operator key 2>]"
SIGN_REQUEST = 13
SIGN_RESPONSE = 14


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def is_key(text):
    return isinstance(text, str) and re.fullmatch(r"[0-9a-f]{64}", text) is not None and ed25519_rfc8032.point_decompress(bytes.fromhex(text)) is not None


def terms_for(keys):
    return {"faucet_assets": list(ASSETS), "limits": LIMITS, "markets": MARKETS, "operators": sorted(keys), "rails": []}


def unsigned_body(asset, nonce):
    return {"amount": str(FLOAT[asset]), "asset": asset, "evidence": EVIDENCE[asset], "nonce": nonce, "reason": "seed"}


def message(body):
    return TAG + canonical({k: v for k, v in body.items() if k != "operators"}).encode()


def write_private(path, data):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "wb") as f:
        f.write(data)


def prepare(key_a, key_b, directory):
    for key in (key_a, key_b):
        if not is_key(key):
            return fail(f"{key!r} is not an Ed25519 public key as 64 lower-case hex (the last 32 bytes of openssl pkey -pubout -outform DER)")
    if key_a == key_b:
        return fail("the two operator keys are equal; the terms need two operators")
    out = Path(directory)
    out.mkdir(parents=True, exist_ok=True)
    funding = [unsigned_body(asset, secrets.token_hex(16)) for asset in ASSETS]
    write_private(out / UNSIGNED, (canonical({"funding": funding, "terms": terms_for([key_a, key_b])}) + "\n").encode())
    print(f"float: ({QUOTA_CLAIMS_A_DAY} quota claims + {API_GUEST_CLAIMS_A_DAY} API guest claims) a day x {DAYS} days = {CLAIMS} claims")
    for body in funding:
        asset = body["asset"]
        write_private(out / f"sign-{asset}.bin", message(body))
        print(f"{asset}: {CLAIMS} x {CLAIM[asset]} = {FLOAT[asset]} base units, nonce {body['nonce']}")
        print(f"  body to sign: {canonical(body)}")
        print(f"  bytes to sign ({out / f'sign-{asset}.bin'}): {message(body).hex()}")
    print("each operator signs both files on their own computer, the key loaded in ssh-agent (ssh-add -c -t 600 <key>):")
    print(f"  python3 check/format2_step.py sign {out} <that operator's key .pub file>")
    print(f"then, with all four .sig files in {out}: python3 check/format2_step.py assemble {out}")
    return 0


def ssh_string(data):
    return struct.pack(">I", len(data)) + data


def take_string(data):
    if len(data) < 4 or len(data) < 4 + struct.unpack(">I", data[:4])[0]:
        raise ValueError("a short SSH string")
    n = struct.unpack(">I", data[:4])[0]
    return data[4:4 + n], data[4 + n:]


def public_key_of(line):
    parts = line.split()
    if len(parts) < 2 or parts[0] != "ssh-ed25519":
        raise ValueError("an operator key is an ssh-ed25519 public key line, not a FIDO or other key")
    blob = base64.b64decode(parts[1], validate=True)
    kind, rest = take_string(blob)
    key, rest = take_string(rest)
    if kind != b"ssh-ed25519" or len(key) != 32 or rest:
        raise ValueError("the .pub line is not one ssh-ed25519 key")
    return key.hex()


def agent_sign(key, data):
    path = os.environ.get("SSH_AUTH_SOCK")
    if not path:
        raise ValueError("no ssh-agent: SSH_AUTH_SOCK is not set")
    blob = ssh_string(b"ssh-ed25519") + ssh_string(bytes.fromhex(key))
    request = bytes([SIGN_REQUEST]) + ssh_string(blob) + ssh_string(data) + struct.pack(">I", 0)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as agent:
        agent.connect(path)
        agent.sendall(ssh_string(request))
        head = b""
        while len(head) < 4:
            got = agent.recv(4 - len(head))
            if not got:
                raise ValueError("the ssh-agent closed the connection")
            head += got
        n = struct.unpack(">I", head)[0]
        if n > 64 * 1024:
            raise ValueError("the ssh-agent's answer is too long for a signature")
        answer = b""
        while len(answer) < n:
            got = agent.recv(n - len(answer))
            if not got:
                raise ValueError("the ssh-agent closed the connection")
            answer += got
    if not answer or answer[0] != SIGN_RESPONSE:
        raise ValueError(f"the ssh-agent did not sign with {key}: is the key loaded (ssh-add)?")
    signature, _ = take_string(answer[1:])
    kind, rest = take_string(signature)
    raw, _ = take_string(rest)
    if kind != b"ssh-ed25519" or len(raw) != 64:
        raise ValueError("the ssh-agent did not answer an Ed25519 signature")
    return raw


def sign(directory, public):
    out = Path(directory)
    try:
        doc = json.loads((out / UNSIGNED).read_text())
        key = public_key_of(Path(public).read_text())
    except (OSError, ValueError) as e:
        return fail(str(e))
    if key not in doc["terms"]["operators"]:
        return fail(f"{key} is not one of the terms' operator keys {doc['terms']['operators']}")
    for body in doc["funding"]:
        data = message(body)
        try:
            raw = agent_sign(key, data)
        except (OSError, ValueError) as e:
            return fail(str(e))
        if not ed25519_rfc8032.verify(bytes.fromhex(key), data, raw):
            return fail(f"the ssh-agent's signature for {body['asset']} does not verify against {key}")
        target = out / f"{body['asset']}.{key[:16]}.sig"
        target.unlink(missing_ok=True)
        write_private(target, raw)
        print(f"signed {body['asset']} {body['amount']} nonce {body['nonce']} with {key}: {target}")
    return 0


def signed(body, key, signatures):
    hits = [sig for sig in signatures if ed25519_rfc8032.verify(bytes.fromhex(key), message(body), sig)]
    return hits[0].hex() if len(hits) == 1 else None


def assemble(directory):
    out = Path(directory)
    try:
        doc = json.loads((out / UNSIGNED).read_text())
    except (OSError, ValueError) as e:
        return fail(f"{out / UNSIGNED} cannot be read: {e}")
    signatures = []
    for path in sorted(out.glob("*.sig")):
        data = path.read_bytes()
        if len(data) != 64:
            return fail(f"{path} holds {len(data)} bytes, not an Ed25519 signature of 64")
        signatures.append(data)
    keys = doc["terms"]["operators"]
    funding = []
    for body in doc["funding"]:
        operators = []
        for key in keys:
            signature = signed(body, key, signatures)
            if signature is None:
                return fail(f"no one .sig file in {out} is the {body['asset']} body signed by {key}")
            operators.append({"operator": key, "signature": signature})
        funding.append({**body, "operators": operators})
    target = out / FILE
    write_private(target, (canonical({"funding": funding, "terms": doc["terms"]}) + "\n").encode())
    print(f"wrote {target} (0600)")
    code = verify(target, keys)
    if code == 0:
        print(f'the setting that names this file, for deploy/aws/pilot-settings.json: "format2_step": "{hashlib.sha256(target.read_bytes()).hexdigest()}"')
    return code


def decimal(text):
    return int(text) if isinstance(text, str) and re.fullmatch(r"0|[1-9][0-9]*", text) else None


def problems_of(doc, keys):
    if not isinstance(doc, dict) or set(doc) != {"funding", "terms"}:
        return ["the file is one JSON object with exactly the keys funding and terms"]
    found = []
    terms = doc["terms"]
    if not isinstance(terms, dict) or set(terms) != {"faucet_assets", "limits", "markets", "operators", "rails"}:
        return ["terms hold exactly faucet_assets, limits, markets, operators and rails"]
    operators = terms["operators"]
    if not (isinstance(operators, list) and len(operators) == 2 and all(is_key(k) for k in operators) and operators == sorted(set(operators))):
        return ["terms name two different operator keys, each an Ed25519 point, sorted"]
    if keys is not None and sorted(keys) != operators:
        found.append("the terms' operator keys are not the two keys given")
    if terms["rails"] != []:
        found.append("the terms name no rail")
    if terms["faucet_assets"] != list(ASSETS):
        found.append("the faucet pays BTC and USDT")
    if terms["limits"] != LIMITS or terms["markets"] != MARKETS:
        found.append("the limits and markets are the format-2 step's (spec 1zzk rule 67)")
    funding = doc["funding"]
    if not isinstance(funding, list) or not funding:
        return found + ["funding is a list of house_adjusted bodies"]
    nonces, total = set(), dict.fromkeys(ASSETS, 0)
    for n, body in enumerate(funding, 1):
        if not isinstance(body, dict) or set(body) != {"amount", "asset", "evidence", "nonce", "operators", "reason"}:
            found.append(f"funding record {n} holds exactly amount, asset, evidence, nonce, operators and reason")
            continue
        amount = decimal(body["amount"])
        if body["asset"] not in ASSETS or body["reason"] != "seed" or not amount or amount > CEILING[body["asset"]] or amount > 2**64 - 1:
            found.append(f"funding record {n} is a positive BTC or USDT seed within the ceiling")
            continue
        if not isinstance(body["nonce"], str) or re.fullmatch(r"[0-9a-f]{32}", body["nonce"]) is None or body["nonce"] in nonces:
            found.append(f"funding record {n} has a nonce of 32 lower-case hex used once")
        nonces.add(body["nonce"])
        if not isinstance(body["evidence"], str) or not body["evidence"] or len(body["evidence"]) > 1024:
            found.append(f"funding record {n} has evidence of 1 to 1024 characters")
        sigs = body["operators"]
        if not (isinstance(sigs, list) and [s.get("operator") if isinstance(s, dict) else None for s in sigs] == operators
                and all(isinstance(s, dict) and set(s) == {"operator", "signature"} and isinstance(s["signature"], str)
                        and re.fullmatch(r"[0-9a-f]{128}", s["signature"]) for s in sigs)):
            found.append(f"funding record {n} carries one signature of each operator key, by key rising")
            continue
        if not all(ed25519_rfc8032.verify(bytes.fromhex(s["operator"]), message(body), bytes.fromhex(s["signature"])) for s in sigs):
            found.append(f"funding record {n}: a signature does not verify (Ed25519, RFC 8032)")
            continue
        total[body["asset"]] += amount
    for asset in ASSETS:
        if total[asset] < CLAIM[asset]:
            found.append(f"the {asset} house would hold {total[asset]}, below one claim of {CLAIM[asset]}")
    return found


def verify(path, keys=None):
    try:
        doc = json.loads(Path(path).read_text())
    except (OSError, ValueError) as e:
        return fail(f"{path} cannot be read as JSON: {e}")
    found = problems_of(doc, keys)
    for problem in found:
        print(f"FAIL {problem}", file=sys.stderr)
    if found:
        return 1
    for body in doc["funding"]:
        print(f"PASS {body['asset']} seed {body['amount']} nonce {body['nonce']} signed by both operators")
    print(f"PASS {path} is a format-2 step file for the operators {' '.join(doc['terms']['operators'])}")
    return 0


def fail(why):
    print(f"FAIL {why}", file=sys.stderr)
    return 1


def main(argv):
    if len(argv) == 4 and argv[0] == "prepare":
        return prepare(*argv[1:])
    if len(argv) == 3 and argv[0] == "sign":
        return sign(argv[1], argv[2])
    if len(argv) == 2 and argv[0] == "assemble":
        return assemble(argv[1])
    if len(argv) in (2, 4) and argv[0] == "verify":
        return verify(argv[1], argv[2:] or None)
    print(USAGE, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
