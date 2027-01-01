import base64
import hashlib
import json
import os
import socket
import struct
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import ed25519_rfc8032

TOOL = HERE / "format2_step.py"
SECRETS = [
    "14fccbaaa7255c078b5b5e2f9a5ec60c07203b626d43ca0f45b981142b9b00d8",
    "490f5dbe7691ae36109623d12506fbbd4582b1603ac948d012cd15dbac16104d",
]
OTHER = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60"
KEYS = [ed25519_rfc8032.secret_to_public(bytes.fromhex(s)).hex() for s in SECRETS]
results = []


def check(name, problems):
    results.append((name, problems))


def tool(*args, env=None):
    r = subprocess.run([sys.executable, "-I", str(TOOL), *map(str, args)], capture_output=True, text=True, timeout=120, check=False,
                       env={**os.environ, **(env or {})})
    return r.returncode, r.stdout + r.stderr


def ssh_string(data):
    return struct.pack(">I", len(data)) + data


def pub_line(key):
    return "ssh-ed25519 " + base64.b64encode(ssh_string(b"ssh-ed25519") + ssh_string(bytes.fromhex(key))).decode() + " fbx-operator-test\n"


def read_exact(conn, n):
    data = b""
    while len(data) < n:
        got = conn.recv(n - len(data))
        if not got:
            raise ConnectionError("closed")
        data += got
    return data


def fake_agent(path, loaded):
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind(str(path))
    server.listen()

    def serve():
        while True:
            try:
                conn, _ = server.accept()
            except OSError:
                return
            with conn:
                try:
                    body = read_exact(conn, struct.unpack(">I", read_exact(conn, 4))[0])
                    n = struct.unpack(">I", body[1:5])[0]
                    blob, rest = body[5:5 + n], body[5 + n:]
                    m = struct.unpack(">I", rest[:4])[0]
                    data = rest[4:4 + m]
                    key = blob[-32:].hex()
                    if body[0] != 13 or key not in loaded:
                        conn.sendall(ssh_string(bytes([5])))
                        continue
                    sig = ed25519_rfc8032.sign(bytes.fromhex(loaded[key]), data)
                    conn.sendall(ssh_string(bytes([14]) + ssh_string(ssh_string(b"ssh-ed25519") + ssh_string(sig))))
                except (ConnectionError, OSError, struct.error):
                    continue

    threading.Thread(target=serve, daemon=True).start()
    return server


def sign_all(directory, secrets=SECRETS):
    for asset in ("BTC", "USDT"):
        data = (directory / f"sign-{asset}.bin").read_bytes()
        for n, secret in enumerate(secrets, 1):
            (directory / f"{asset}.{n}.sig").write_bytes(ed25519_rfc8032.sign(bytes.fromhex(secret), data))


def prepared(tmp, name):
    directory = tmp / name
    code, out = tool("prepare", KEYS[1], KEYS[0], directory)
    if code != 0:
        raise AssertionError(f"prepare exited {code}: {out[-400:]}")
    return directory, out


def edited(path, change):
    doc = json.loads(path.read_text())
    change(doc)
    path.write_text(json.dumps(doc))
    return path


def main():
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        directory, said = prepared(tmp, "happy")
        unsigned = json.loads((directory / "format2-step.unsigned.json").read_text())
        problems = []
        if any("operators" in body for body in unsigned["funding"]):
            problems.append("an unsigned body carries operators")
        amounts = {body["asset"]: body["amount"] for body in unsigned["funding"]}
        if amounts != {"BTC": "210000000000", "USDT": "210000000000000"}:
            problems.append(f"the float is {amounts}, not 21,000 claims of 0.1 BTC and 10,000 USDT")
        for need in ("(500 quota claims + 200 API guest claims) a day x 30 days = 21000 claims", "21000 x 10000000 = 210000000000",
                     "21000 x 10000000000 = 210000000000000", "check/format2_step.py sign", "ssh-add -c -t 600"):
            if need not in said:
                problems.append(f"prepare does not print {need!r}")
        if unsigned["terms"]["operators"] != sorted(KEYS) or unsigned["terms"]["rails"] != [] or unsigned["terms"]["faucet_assets"] != ["BTC", "USDT"]:
            problems.append(f"the terms are not rail-free BTC and USDT faucet terms of the two keys: {unsigned['terms']}")
        message = (directory / "sign-BTC.bin").read_bytes()
        body = next(b for b in unsigned["funding"] if b["asset"] == "BTC")
        want = b"fbx-house-adjusted-v1" + json.dumps(body, sort_keys=True, separators=(",", ":")).encode()
        if message != want:
            problems.append("the bytes to sign are not the tag and the canonical body")
        if (directory / "format2-step.unsigned.json").stat().st_mode & 0o077:
            problems.append("the unsigned file is not owner-only")
        check("prepare_writes_rail_free_terms_the_30_day_float_and_the_exact_bytes_each_operator_signs", problems)

        sign_all(directory)
        code, out = tool("assemble", directory)
        problems = [] if code == 0 and "PASS" in out else [f"assemble exited {code}: {out[-400:]}"]
        signed = directory / "format2-step.json"
        if signed.exists() and f'"format2_step": "{hashlib.sha256(signed.read_bytes()).hexdigest()}"' not in out:
            problems.append(f"assemble does not print the setting that names this file: {out[-300:]}")
        if signed.exists() and signed.stat().st_mode & 0o077:
            problems.append("the signed file is not owner-only")
        code, out = tool("verify", signed, *KEYS)
        if code != 0:
            problems.append(f"verify with the two keys exited {code}: {out[-300:]}")
        check("assemble_matches_each_signature_to_its_key_and_the_file_verifies", problems)

        problems = []
        code, out = tool("verify", signed, KEYS[0], ed25519_rfc8032.secret_to_public(bytes.fromhex(OTHER)).hex())
        if code == 0 or "not the two keys given" not in out:
            problems.append(f"another key pair exited {code}: {out[-300:]}")
        for label, change, said in (
            ("a raised amount", lambda d: d["funding"][0].update(amount=str(int(d["funding"][0]["amount"]) + 1)), "does not verify"),
            ("a rail", lambda d: d["terms"].update(rails=[{"minimum": "10000", "rail": "BTC/bitcoin-testnet4", "token": None}]), "no rail"),
            ("a USDT-only faucet", lambda d: d["terms"].update(faucet_assets=["USDT"]), "BTC and USDT"),
            ("a repeated nonce", lambda d: d["funding"][1].update(nonce=d["funding"][0]["nonce"]), "used once"),
            ("a gain, not a seed", lambda d: d["funding"][0].update(reason="gain"), "seed"),
            ("a missing USDT record", lambda d: d.update(funding=d["funding"][:1]), "below one claim"),
            ("one signature dropped", lambda d: d["funding"][0]["operators"].pop(), "one signature of each"),
            ("an unknown key", lambda d: d.update(more=1), "exactly the keys"),
        ):
            bad = tmp / f"{label}.json"
            bad.write_text(signed.read_text())
            code, out = tool("verify", edited(bad, change), *KEYS)
            if code == 0 or said not in out:
                problems.append(f"{label} exited {code}: {out[-300:]}")
        check("verify_refuses_other_keys_a_changed_amount_a_rail_another_faucet_a_repeated_nonce_and_a_missing_signature", problems)

        problems = []
        twice, _ = prepared(tmp, "twice")
        sign_all(twice, [SECRETS[0], SECRETS[0]])
        code, out = tool("assemble", twice)
        if code == 0 or (twice / "format2-step.json").exists():
            problems.append(f"one key's signatures twice exited {code}: {out[-300:]}")
        stranger, _ = prepared(tmp, "stranger")
        sign_all(stranger, [SECRETS[0], OTHER])
        code, out = tool("assemble", stranger)
        if code == 0 or (stranger / "format2-step.json").exists():
            problems.append(f"a stranger's signature exited {code}: {out[-300:]}")
        for args in (("prepare", KEYS[0], KEYS[0], tmp / "same"), ("prepare", "ab" * 32, KEYS[0], tmp / "bad"), ("verify",), ("sign", tmp)):
            code, out = tool(*args)
            if code == 0:
                problems.append(f"{args[0]} with {args[1:]} exited 0: {out[-200:]}")
        check("assemble_refuses_a_missing_operator_and_prepare_refuses_equal_or_bad_keys", problems)

        problems = []
        agent_dir, _ = prepared(tmp, "agent")
        sock = tmp / "agent.sock"
        server = fake_agent(sock, {KEYS[0]: SECRETS[0], KEYS[1]: SECRETS[1]})
        try:
            env = {"SSH_AUTH_SOCK": str(sock)}
            for n, key in enumerate(KEYS):
                pub = tmp / f"op{n}.pub"
                pub.write_text(pub_line(key))
                code, out = tool("sign", agent_dir, pub, env=env)
                if code != 0:
                    problems.append(f"sign with operator {n + 1} exited {code}: {out[-300:]}")
            code, out = tool("assemble", agent_dir)
            if code != 0:
                problems.append(f"assemble after the agent's signatures exited {code}: {out[-300:]}")
            stranger = tmp / "stranger.pub"
            stranger.write_text(pub_line(ed25519_rfc8032.secret_to_public(bytes.fromhex(OTHER)).hex()))
            code, out = tool("sign", agent_dir, stranger, env=env)
            if code == 0 or "not one of the terms' operator keys" not in out:
                problems.append(f"a key outside the terms exited {code}: {out[-300:]}")
        finally:
            server.close()
        unloaded = fake_agent(tmp / "empty.sock", {})
        try:
            code, out = tool("sign", agent_dir, tmp / "op0.pub", env={"SSH_AUTH_SOCK": str(tmp / "empty.sock")})
            if code == 0 or "is the key loaded" not in out:
                problems.append(f"an agent without the key exited {code}: {out[-300:]}")
        finally:
            unloaded.close()
        code, out = tool("sign", agent_dir, tmp / "op0.pub", env={"SSH_AUTH_SOCK": ""})
        if code == 0 or "SSH_AUTH_SOCK" not in out:
            problems.append(f"no agent exited {code}: {out[-300:]}")
        check("sign_asks_the_ssh_agent_for_each_body_and_refuses_a_key_outside_the_terms_or_not_loaded", problems)

        problems = []
        source = TOOL.read_text()
        for word in ("-----BEGIN", "secret_to_public", "ed25519_rfc8032.sign(", "getpass", "input("):
            if word in source:
                problems.append(f"the tool holds {word!r}: it must never read or make a private key")
        check("the_tool_handles_public_keys_and_signatures_only", problems)

        rust = (HERE.parent / "crates" / "fbx-server" / "tests" / "format2_step.rs").read_text()
        problems = []
        for need in ("max_lots: 10_000_000", "max_open: 200", "max_price: 10_000_000_000", "max_value: 100_000_000_000_000", "min_price: 1"):
            if need not in rust:
                problems.append(f"the writer's tests do not use the tool's market limit {need}")
        check("the_tools_market_limits_are_the_ones_the_writers_tests_step_with", problems)
    failed = 0
    for name, problems in results:
        print(f"{'FAIL' if problems else 'PASS'} {name}" + (f": {'; '.join(problems)}" if problems else ""))
        failed += bool(problems)
    if failed or len(results) != 7:
        sys.exit(1)


if __name__ == "__main__":
    main()
