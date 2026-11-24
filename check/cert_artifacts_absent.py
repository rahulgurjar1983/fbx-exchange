import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives import serialization

INPUT_CHARSET = "0123456789()[],'/*abcdefgh@:$%{}IJKLMNOPQRSTUVWXYZ&+-.;<=>?!^_|~ijklmnopqrstuvwxyzABCDEFGH`#\"\\ "
CHECKSUM_CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
GENERATOR = [0xf5dee51989, 0xa9fdca3312, 0x1bab10e32d, 0x3706b1677a, 0x644d626ffd]
HEX64 = re.compile(r"^[0-9a-f]{64}$")
CERT_BEGIN = b"-----BEGIN CERTIFICATE-----"
KEY = re.compile(rb"-----BEGIN ([A-Z ]*)PRIVATE KEY-----")
INVENTORY_KEYS = ("spki_sha256", "launch", "descriptor_checksums")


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
        for number, line in enumerate(Path(path).read_text().splitlines(), 1):
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            key, sep, value = line.partition("=")
            if not sep or not re.fullmatch(r"[A-Z_][A-Z0-9_]*", key):
                raise ValueError(f"{path}:{number} is not KEY=VALUE")
            found[key] = value.strip().strip('"')
    return found


def file_keys(key, path):
    data = Path(path).read_bytes()
    keys = []
    if CERT_BEGIN in data:
        for cert in x509.load_pem_x509_certificates(data):
            keys.append((f"{key} {path}: a certificate", spki(cert.public_key())))
    for match in KEY.finditer(data):
        start = match.start()
        end_marker = b"-----END " + match.group(1) + b"PRIVATE KEY-----"
        end = data.find(end_marker, start)
        if end < 0:
            raise ValueError(f"{key} {path}: a private key with no end")
        private = serialization.load_pem_private_key(data[start:end + len(end_marker)], password=None)
        keys.append((f"{key} {path}: a private key", spki(private.public_key())))
    return keys


def gate(inventory, setting_files, descriptors, journal):
    listed = {k: set(inventory.get(k) or []) for k in INVENTORY_KEYS}
    found, unknown, compared = [], [], {k: 0 for k in INVENTORY_KEYS}
    try:
        values = settings(setting_files)
    except (OSError, ValueError) as e:
        return [], [f"the settings: {e}"], compared
    for key, value in sorted(values.items()):
        if key.endswith("_LEAF_KEYS"):
            for entry in value.split(","):
                if not HEX64.match(entry):
                    unknown.append(f"{key} holds {entry!r}, not 64 hex digits")
                    continue
                compared["spki_sha256"] += 1
                if entry in listed["spki_sha256"]:
                    found.append(f"{key} lists the certification key {entry}")
        if value.startswith("/"):
            try:
                pairs = file_keys(key, value)
            except (OSError, ValueError) as e:
                unknown.append(f"{key} names {value}, which cannot be read as PEM: {e}")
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
    if not isinstance(inventory, dict) or set(inventory) - set(INVENTORY_KEYS) or "spki_sha256" not in inventory:
        raise ValueError(f"{path} has the keys {sorted(inventory) if isinstance(inventory, dict) else type(inventory)}, not spki_sha256 and optionally launch and descriptor_checksums")
    for key in INVENTORY_KEYS:
        if not all(isinstance(v, str) and v for v in inventory.get(key) or []):
            raise ValueError(f"{path} {key} holds a value that is not text")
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
