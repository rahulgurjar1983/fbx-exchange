import datetime
import hashlib
import json
import subprocess
import sys
import tempfile
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID

ROOT = Path(__file__).resolve().parent.parent
GATE = ROOT / "check" / "cert_artifacts_absent.py"
FIXTURES = ROOT / "check" / "fixtures"
CERT_WALLET = FIXTURES / "pilot_cert_wallet_descriptors.json"
FRESH_WALLET = FIXTURES / "pilot_fresh_wallet_descriptors.json"
LAUNCH = "a1" * 32
FRESH_LAUNCH = "b2" * 32
results = []


def spki(public_key):
    der = public_key.public_bytes(serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo)
    return hashlib.sha256(der).hexdigest()


def made(name):
    key = ec.generate_private_key(ec.SECP256R1())
    subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, name)])
    now = datetime.datetime.now(datetime.timezone.utc)
    cert = (x509.CertificateBuilder().subject_name(subject).issuer_name(subject).public_key(key.public_key())
            .serial_number(x509.random_serial_number()).not_valid_before(now).not_valid_after(now + datetime.timedelta(days=1))
            .sign(key, hashes.SHA256()))
    return {"key": key, "cert": cert, "spki": spki(key.public_key())}


def forms(item):
    key, cert = item["key"], item["cert"]
    return {
        "cert.pem": cert.public_bytes(serialization.Encoding.PEM),
        "cert.der": cert.public_bytes(serialization.Encoding.DER),
        "key-pkcs8.pem": key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()),
        "key-sec1.pem": key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.TraditionalOpenSSL, serialization.NoEncryption()),
        "key-pkcs8.der": key.private_bytes(serialization.Encoding.DER, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()),
        "public.pem": key.public_key().public_bytes(serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo),
        "public.der": key.public_key().public_bytes(serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo),
        "key-encrypted.pem": key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                                               serialization.BestAvailableEncryption(b"check")),
    }


def gate(inventory, settings, descriptors, journal):
    r = subprocess.run([sys.executable, "-I", str(GATE), "--inventory", str(inventory), "--settings", str(settings),
                        "--descriptors", str(descriptors), "--journal", str(journal)], capture_output=True, text=True, timeout=60, check=False)
    return r.returncode, (r.stdout + r.stderr).strip()


def check(name, problems):
    results.append((name, problems))


def main():
    if not GATE.is_file():
        sys.exit(f"FAIL: {GATE.relative_to(ROOT)} is missing")
    with tempfile.TemporaryDirectory() as d:
        work = Path(d)
        cert_phase, fresh = made("cert-phase"), made("fresh")
        listed = [cert_phase["spki"]]
        checksums = [e["desc"].rsplit("#", 1)[1] for e in json.loads(CERT_WALLET.read_text())["descriptors"]]
        complete = {"spki_sha256": listed, "launch": [LAUNCH], "descriptor_checksums": checksums}
        inventory = work / "inventory.json"
        inventory.write_text(json.dumps(complete))
        journal, fresh_journal = work / "journal.json", work / "fresh-journal.json"
        journal.write_text(json.dumps({"launch": LAUNCH}))
        fresh_journal.write_text(json.dumps({"launch": FRESH_LAUNCH}))
        trust = work / "trust"
        trust.mkdir()
        for prefix, item in (("cert", cert_phase), ("fresh", fresh)):
            for form, body in forms(item).items():
                (trust / f"{prefix}-{form}").write_bytes(body)
        (trust / "notes.txt").write_text("no key here\n")
        fresh_lines = [f"FBX_CUSTODY_CA={trust / 'fresh-cert.pem'}", f"FBX_INTERNAL_KEY={trust / 'fresh-key-pkcs8.pem'}",
                       f"FBX_CUSTODY_LEAF_KEYS={fresh['spki']}"]

        def settings(name, *lines, where=work):
            path = where / f"{name}.env"
            path.write_text("\n".join(fresh_lines + list(lines)) + "\n")
            return path

        parsed = []
        rc, said = gate(inventory, settings("fresh"), FRESH_WALLET, fresh_journal)
        if rc != 0 or not said.startswith("PASS"):
            parsed.append(f"fresh settings, wallet and journal were refused (exit {rc}): {said[-300:]}")
        for setting, value, what in (
            ("FBX_CUSTODY_CA", trust / "cert-cert.der", "the cert-phase CA as DER"),
            ("FBX_INTERNAL_KEY", trust / "cert-key-pkcs8.der", "the cert-phase key as DER"),
            ("FBX_INTERNAL_KEY", trust / "cert-key-sec1.pem", "the cert-phase key as SEC1 PEM"),
            ("FBX_CUSTODY_CA", trust / "cert-public.pem", "the cert-phase public key as PEM"),
            ("FBX_CUSTODY_CA", trust / "cert-public.der", "the cert-phase public key as DER"),
            ("FBX_CUSTODY_CA", "trust/cert-cert.pem", "the cert-phase CA by a relative path"),
            ("FBX_CUSTODY_CA", "./trust/cert-cert.der", "the cert-phase CA as DER by a ./ path"),
            ("FBX_TRUST_BUNDLE", trust / "cert-cert.der", "the cert-phase CA as DER under a name with no _CA"),
            ("FBX_TRUST_BUNDLE", "trust/cert-cert.pem", "the cert-phase CA by a relative path under a name with no _CA"),
        ):
            path = settings(f"listed-{len(parsed)}-{setting}", f"{setting}={value}")
            rc, said = gate(inventory, path, FRESH_WALLET, fresh_journal)
            if rc != 1 or "FAIL cert_artifacts_absent: " not in said or "unknown:" in said or cert_phase["spki"] not in said:
                parsed.append(f"{what} was not refused as the listed key (exit {rc}): {said[-200:]}")
        for setting, value, what in (
            ("FBX_CUSTODY_CA", trust / "notes.txt", "a _CA setting naming a file with no key"),
            ("FBX_INTERNAL_CERT", "trust/notes.txt", "a _CERT setting naming, by a relative path, a file with no key"),
            ("FBX_INTERNAL_KEY", trust / "cert-key-encrypted.pem", "a _KEY setting naming an encrypted key"),
            ("FBX_CUSTODY_CA", "trust/absent.pem", "a _CA setting naming, by a relative path, a missing file"),
        ):
            path = settings(f"unknown-{len(parsed)}-{setting}", f"{setting}={value}")
            rc, said = gate(inventory, path, FRESH_WALLET, fresh_journal)
            if rc != 1 or "unknown:" not in said:
                parsed.append(f"{what} did not fail as an unknown (exit {rc}): {said[-200:]}")
        check("cert_artifacts_absent_parses_pem_and_der_by_any_path_and_fails_closed", parsed)

        whole = []
        fresh_settings = settings("fresh-again")
        for name, body in (
            ("an empty spki_sha256 list", {**complete, "spki_sha256": []}),
            ("only spki_sha256", {"spki_sha256": listed}),
            ("no launch", {"spki_sha256": listed, "descriptor_checksums": checksums}),
            ("no descriptor checksums", {"spki_sha256": listed, "launch": [LAUNCH]}),
            ("an empty launch list", {**complete, "launch": []}),
            ("an empty descriptor list", {**complete, "descriptor_checksums": []}),
            ("a digest that is not 64 hex digits", {**complete, "spki_sha256": listed + ["abc"]}),
            ("a launch that is not 64 hex digits", {**complete, "launch": ["A1" * 32]}),
            ("a checksum that is not 8 checksum characters", {**complete, "descriptor_checksums": checksums + ["bcdefghi"]}),
            ("a list that is not a list", {**complete, "launch": LAUNCH}),
            ("an unknown key", {**complete, "house": ["tb1q"]}),
        ):
            path = work / f"inventory-{len(whole)}.json"
            path.write_text(json.dumps(body))
            rc, said = gate(path, fresh_settings, FRESH_WALLET, fresh_journal)
            if rc == 0 or said.startswith("PASS") or "PASS" in said:
                whole.append(f"an inventory with {name} passed (exit {rc}): {said[-200:]}")
        check("cert_artifacts_absent_refuses_an_incomplete_inventory", whole)

    failed = 0
    for name, problems in results:
        if problems:
            failed += 1
            print(f"FAIL {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {name}")
    if failed:
        sys.exit(1)


if __name__ == "__main__":
    main()
