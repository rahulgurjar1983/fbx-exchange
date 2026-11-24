import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

from cryptography import x509
from cryptography.exceptions import UnsupportedAlgorithm
from cryptography.hazmat.primitives import serialization

INPUT_CHARSET = "0123456789()[],'/*abcdefgh@:$%{}IJKLMNOPQRSTUVWXYZ&+-.;<=>?!^_|~ijklmnopqrstuvwxyzABCDEFGH`#\"\\ "
CHECKSUM_CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
GENERATOR = [0xf5dee51989, 0xa9fdca3312, 0x1bab10e32d, 0x3706b1677a, 0x644d626ffd]
HEX64 = re.compile(r"^[0-9a-f]{64}$")
PEM_BLOCK = re.compile(rb"-----BEGIN ([A-Z0-9 ]+)-----")
INVENTORY_KEYS = ("spki_sha256", "launch", "descriptor_checksums")
INVENTORY_FORM = {"spki_sha256": HEX64, "launch": HEX64, "descriptor_checksums": re.compile(f"^[{CHECKSUM_CHARSET}]{{8}}$")}
MUST_HOLD_KEY = re.compile(r"_(CA|CERT|KEY)$")


def polymod(symbols):
    chk = 1
    for value in symbols:
        top = chk >> 35
        chk = (chk & 0x7ffffffff) << 5 ^ value
        for i in range(5):
            if (top >> i) & 1:
                chk ^= GENERATOR[i]
    return chk


def descriptor_checksum(text):
    symbols, groups = [], []
    for c in text:
        v = INPUT_CHARSET.find(c)
        if v < 0:
            return None
        symbols.append(v & 31)
        groups.append(v >> 5)
        if len(groups) == 3:
            symbols.append(groups[0] * 9 + groups[1] * 3 + groups[2])
            groups = []
    if len(groups) == 1:
        symbols.append(groups[0])
    elif len(groups) == 2:
        symbols.append(groups[0] * 3 + groups[1])
    value = polymod(symbols + [0] * 8) ^ 1
    return "".join(CHECKSUM_CHARSET[(value >> (5 * (7 - i))) & 31] for i in range(8))


def spki(public_key):
    der = public_key.public_bytes(serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo)
    return hashlib.sha256(der).hexdigest()


def settings(paths):
    found = {}
    for path in paths:
        base = Path(path).resolve().parent
        for number, line in enumerate(Path(path).read_text().splitlines(), 1):
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            key, sep, value = line.partition("=")
            if not sep or not re.fullmatch(r"[A-Z_][A-Z0-9_]*", key):
                raise ValueError(f"{path}:{number} is not KEY=VALUE")
            found[key] = (value.strip().strip('"'), base)
    return found


def pem_keys(block):
    label = PEM_BLOCK.match(block).group(1)
    if label == b"CERTIFICATE":
        return [("a certificate", spki(c.public_key())) for c in x509.load_pem_x509_certificates(block)]
    if label.endswith(b"PRIVATE KEY"):
        return [("a private key", spki(serialization.load_pem_private_key(block, password=None).public_key()))]
    if label == b"PUBLIC KEY":
        return [("a public key", spki(serialization.load_pem_public_key(block)))]
    return []


def der_keys(data):
    for what, load in (("a certificate", lambda: x509.load_der_x509_certificate(data).public_key()),
                       ("a private key", lambda: serialization.load_der_private_key(data, password=None).public_key()),
                       ("a public key", lambda: serialization.load_der_public_key(data))):
        try:
            return [(what, spki(load()))]
        except (ValueError, TypeError, UnsupportedAlgorithm):
            continue
    return []


def file_keys(key, path):
    data = Path(path).read_bytes()
    keys = []
    for match in PEM_BLOCK.finditer(data):
        end_marker = b"-----END " + match.group(1) + b"-----"
        end = data.find(end_marker, match.start())
        if end < 0:
            raise ValueError(f"{key} {path}: a PEM {match.group(1).decode()} with no end")
        try:
            found = pem_keys(data[match.start():end + len(end_marker)])
        except (ValueError, TypeError, UnsupportedAlgorithm) as e:
            raise ValueError(f"{key} {path}: a PEM {match.group(1).decode()} that cannot be read: {e}") from e
        keys += [(f"{key} {path}: {what}", digest) for what, digest in found]
    if b"-----BEGIN " not in data:
        keys += [(f"{key} {path}: {what} (DER)", digest) for what, digest in der_keys(data)]
    return keys


def named_file(value, base, must):
    if not value or "://" in value or "," in value:
        return None
    path = Path(value)
    if not path.is_absolute():
        if "/" not in value and not must and not path.suffix:
            return None
        path = base / path
    return path


def gate(inventory, setting_files, descriptors, journal):
    listed = {k: set(inventory.get(k) or []) for k in INVENTORY_KEYS}
    found, unknown, compared = [], [], {k: 0 for k in INVENTORY_KEYS}
    try:
        values = settings(setting_files)
    except (OSError, ValueError) as e:
        return [], [f"the settings: {e}"], compared
    for key, (value, base) in sorted(values.items()):
        if key.endswith("_LEAF_KEYS"):
            for entry in value.split(","):
                if not HEX64.match(entry):
                    unknown.append(f"{key} holds {entry!r}, not 64 hex digits")
                    continue
                compared["spki_sha256"] += 1
                if entry in listed["spki_sha256"]:
                    found.append(f"{key} lists the certification key {entry}")
            continue
        must = MUST_HOLD_KEY.search(key) is not None
        path = named_file(value, base, must)
        if path is None or (not must and not path.is_file()):
            if must:
                unknown.append(f"{key} is {value!r}, which names no file, but a {key.rsplit('_', 1)[1]} setting must name one")
            continue
        try:
            pairs = file_keys(key, path)
        except (OSError, ValueError) as e:
            unknown.append(f"{key} names {path}, which cannot be read: {e}")
            continue
        if not pairs and must:
            unknown.append(f"{key} names {path}, which holds no certificate or key as PEM or DER")
            continue
        for what, digest in pairs:
                compared["spki_sha256"] += 1
                if digest in listed["spki_sha256"]:
                    found.append(f"{what} has the certification key {digest}")
    for entry in descriptors.get("descriptors") or []:
        desc = str(entry.get("desc", ""))
        body, sep, given = desc.rpartition("#")
        computed = descriptor_checksum(body) if sep else None
        if computed is None or computed != given:
            unknown.append(f"the descriptor {desc[:24]}... has the checksum {given!r}, not its computed {computed!r}")
            continue
        compared["descriptor_checksums"] += 1
        if computed in listed["descriptor_checksums"]:
            found.append(f"the wallet holds the certification descriptor #{computed}")
    if not isinstance(descriptors.get("descriptors"), list) or not descriptors["descriptors"]:
        unknown.append("the wallet's listdescriptors answer has no descriptors")
    launch = journal.get("launch")
    if not isinstance(launch, str) or not HEX64.match(launch):
        unknown.append(f"the journal answer's launch is {launch!r}, not 64 hex digits")
    else:
        compared["launch"] += 1
        if launch in listed["launch"]:
            found.append(f"the journal is the certification launch {launch}")
    return found, unknown, compared


def load_inventory(path):
    inventory = json.loads(Path(path).read_text())
    if not isinstance(inventory, dict) or set(inventory) != set(INVENTORY_KEYS):
        raise ValueError(f"{path} has the keys {sorted(inventory) if isinstance(inventory, dict) else type(inventory)}, not spki_sha256, launch and descriptor_checksums")
    for key in INVENTORY_KEYS:
        values = inventory[key]
        if not isinstance(values, list) or not values:
            raise ValueError(f"{path} {key} is {values!r}, not a non-empty list")
        for v in values:
            if not isinstance(v, str) or not INVENTORY_FORM[key].match(v):
                raise ValueError(f"{path} {key} holds {v!r}, not {'8 checksum characters' if key == 'descriptor_checksums' else '64 hex digits'}")
    return inventory


def main():
    parser = argparse.ArgumentParser(description="Refuse mainnet settings, a wallet or a journal holding a certification-phase artifact (plan 1zb section 5).")
    parser.add_argument("--inventory", required=True)
    parser.add_argument("--settings", required=True, action="append")
    parser.add_argument("--descriptors", required=True, help="the wallet's listdescriptors false answer")
    parser.add_argument("--journal", required=True, help="the exchange's GET /internal/v1/journal answer")
    args = parser.parse_args()
    try:
        inventory = load_inventory(args.inventory)
        descriptors = json.loads(Path(args.descriptors).read_text())
        journal = json.loads(Path(args.journal).read_text())
    except (OSError, ValueError) as e:
        sys.exit(f"FAIL cert_artifacts_absent: {e}")
    found, unknown, compared = gate(inventory, args.settings, descriptors, journal)
    for line in found:
        print(f"FAIL cert_artifacts_absent: {line}")
    for line in unknown:
        print(f"FAIL cert_artifacts_absent: unknown: {line}")
    if found or unknown:
        sys.exit(1)
    print(f"PASS cert_artifacts_absent: {compared['spki_sha256']} keys, {compared['descriptor_checksums']} descriptors and "
          f"{compared['launch']} launch compared with {sum(len(inventory.get(k) or []) for k in INVENTORY_KEYS)} listed values; none is listed")


if __name__ == "__main__":
    main()
