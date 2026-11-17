import argparse
import hashlib
import json
import os
import posixpath
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

INTEGRITY = 1
TOOLING = 2
FINGERPRINT = re.compile(r"[0-9A-F]{40}")


def refuse(code, message):
    print(f"REFUSED: {message}", file=sys.stderr)
    sys.exit(code)


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def gpg(home, *args):
    return subprocess.run(["gpg", "--homedir", str(home), "--batch", "--no-tty", *args], capture_output=True, text=True)


def pinned_fingerprints(builders):
    path = builders / "fingerprints"
    if not path.is_file():
        refuse(TOOLING, f"{path} is missing")
    pins = [line.split("#", 1)[0].strip() for line in path.read_text().splitlines()]
    pins = [p for p in pins if p]
    bad = [p for p in pins if not FINGERPRINT.fullmatch(p)]
    if bad or not pins:
        refuse(TOOLING, f"{path} must list 40-digit upper-case fingerprints, one a line: {bad or 'none'}")
    return set(pins)


class Refused(Exception):
    pass


def key_owners(listing, pins):
    owners, ids, primaries, kind, primary = {}, {}, set(), None, None
    for line in listing.splitlines():
        fields = line.split(":")
        if fields[0] in ("pub", "sub"):
            kind = fields[0]
        elif fields[0] == "fpr" and kind:
            fpr = fields[9]
            if kind == "pub":
                primary = fpr
                primaries.add(fpr)
            if owners.get(fpr, primary) != primary or ids.get(fpr[-16:], fpr) != fpr:
                raise Refused(f"ambiguous builder keys: {fpr} clashes with {ids.get(fpr[-16:])} under {owners.get(fpr)}")
            owners[fpr] = primary
            ids[fpr[-16:]] = fpr
            kind = None
    if primaries != pins:
        raise Refused(f"the builder keys are not the pinned ones: extra {sorted(primaries - pins)}, missing {sorted(pins - primaries)}")
    return owners


def keyring(home, builders, pins):
    keys = sorted(builders.glob("*.gpg"))
    if not keys:
        refuse(TOOLING, f"no builder keys in {builders}")
    for key in keys:
        r = gpg(home, "--import", str(key))
        if r.returncode != 0:
            refuse(INTEGRITY, f"gpg could not import {key.name}: {r.stderr.strip()}")
    listing = gpg(home, "--with-colons", "--fixed-list-mode", "--list-keys")
    if listing.returncode != 0:
        refuse(TOOLING, f"gpg could not list the builder keys: {listing.stderr.strip()}")
    try:
        return key_owners(listing.stdout, pins)
    except Refused as e:
        refuse(INTEGRITY, str(e))


def good_builders(status, owners):
    prefix = "[GNUPG:] "
    sigs = []
    for line in status.splitlines():
        if not line.startswith(prefix):
            continue
        word, *rest = line[len(prefix):].split()
        if word == "NEWSIG" or not sigs:
            sigs.append({})
        sig = sigs[-1]
        if word in ("GOODSIG", "EXPSIG", "EXPKEYSIG", "REVKEYSIG", "BADSIG", "ERRSIG") and rest:
            sig["status"], sig["key"] = word, rest[0]
        elif word == "VALIDSIG" and len(rest) >= 10:
            sig["fpr"], sig["primary"] = rest[0], rest[9]
    builders = {}
    for sig in sigs:
        if sig.get("status") != "GOODSIG":
            continue
        fpr, primary = sig.get("fpr"), sig.get("primary")
        if fpr is None:
            raise Refused(f"ambiguous signature: GnuPG called key {sig['key']} good but gave no VALIDSIG fingerprint")
        if sig["key"] != fpr and sig["key"][-16:] != fpr[-16:]:
            raise Refused(f"ambiguous signature: GOODSIG names key {sig['key']}, VALIDSIG names {fpr}")
        if owners.get(fpr) != primary:
            raise Refused(f"ambiguous signature: VALIDSIG says {fpr} belongs to {primary}, the pinned keyring says {owners.get(fpr)}")
        builders.setdefault(primary, fpr)
    return builders


def signers(report, home, asc, sums, owners, min_good):
    untrusted = report.get("good_untrusted_sigs") or []
    if untrusted:
        refuse(INTEGRITY, f"good signatures from keys outside the pinned list: {untrusted}")
    status = gpg(home, "--status-fd", "1", "--verify", str(asc), str(sums))
    try:
        builders = good_builders(status.stdout, owners)
    except Refused as e:
        refuse(INTEGRITY, str(e))
    if len(builders) < min_good:
        refuse(INTEGRITY, f"{len(builders)} distinct pinned builders signed with good keys (not expired or revoked); at least {min_good} are required")
    return [{"builder": primary, "key": fpr} for primary, fpr in sorted(builders.items())]


def unsafe(member):
    name = member.name
    if name.startswith("/") or ".." in name.split("/"):
        return True
    if not (member.isreg() or member.isdir() or member.issym() or member.islnk()):
        return True
    if member.issym() or member.islnk():
        base = posixpath.dirname(name) if member.issym() else ""
        target = posixpath.normpath(posixpath.join(base, member.linkname))
        if member.linkname.startswith("/") or target == ".." or target.startswith("../"):
            return True
    return False


def unpack(tarball, version, work):
    root = work / "unpack"
    root.mkdir(mode=0o700)
    with tarfile.open(tarball) as tar:
        bad = [m.name for m in tar.getmembers() if unsafe(m)]
        if bad:
            refuse(INTEGRITY, f"unsafe member in the tarball, an absolute path, a .. part, a link leaving the unpack directory or a special file: {bad}")
        tar.extractall(root, filter="data")
    bindir = root / f"bitcoin-{version}" / "bin"
    found = {}
    for name in ("bitcoind", "bitcoin-cli"):
        path = bindir / name
        if not path.is_file():
            refuse(INTEGRITY, f"the tarball has no bitcoin-{version}/bin/{name}")
        found[name] = path
    r = subprocess.run([str(found["bitcoind"]), "-version"], capture_output=True, text=True)
    first = (r.stdout.splitlines() or [""])[0]
    if r.returncode != 0 or not re.search(rf"(^|\s)v{re.escape(version)}(\.0)?(\s|$)", first):
        refuse(INTEGRITY, f"bitcoind -version says {first!r}, not v{version}")
    return found


def install(found, prefix):
    bindir = prefix / "bin"
    bindir.mkdir(parents=True, exist_ok=True)
    changed = []
    for name, source in found.items():
        target = bindir / name
        if target.is_file() and sha256(target) == sha256(source):
            continue
        part = bindir / f".{name}.part"
        shutil.copyfile(source, part)
        os.chmod(part, 0o755)
        os.replace(part, target)
        changed.append(str(target))
    return changed


def main():
    parser = argparse.ArgumentParser(description="Install Bitcoin Core only from a release that verify.py accepts with pinned builder keys.")
    parser.add_argument("--release-dir", required=True, type=Path, help="holds the tarball, SHA256SUMS and SHA256SUMS.asc")
    parser.add_argument("--version", required=True)
    parser.add_argument("--platform", default="x86_64-linux-gnu")
    parser.add_argument("--verify-py", required=True, type=Path)
    parser.add_argument("--verify-py-sha256", required=True)
    parser.add_argument("--builders", required=True, type=Path)
    parser.add_argument("--min-good-sigs", type=int, default=3)
    parser.add_argument("--prefix", required=True, type=Path)
    args = parser.parse_args()

    for tool in ("gpg", "gpgconf"):
        if shutil.which(tool) is None:
            refuse(TOOLING, f"{tool} is required")
    if args.min_good_sigs < 3:
        refuse(TOOLING, "--min-good-sigs must be at least 3")
    tarball = args.release_dir / f"bitcoin-{args.version}-{args.platform}.tar.gz"
    sums = args.release_dir / "SHA256SUMS"
    asc = args.release_dir / "SHA256SUMS.asc"
    for path in (tarball, sums, asc, args.verify_py):
        if not path.is_file():
            refuse(TOOLING, f"{path} is missing")

    pins = pinned_fingerprints(args.builders)
    home = Path(tempfile.mkdtemp(prefix="fbx-gnupg-"))
    work = Path(tempfile.mkdtemp(prefix="fbx-core-"))
    try:
        os.chmod(home, 0o700)
        os.chmod(work, 0o700)
        copies = work / "release"
        copies.mkdir(mode=0o700)
        for source in (tarball, sums, asc, args.verify_py):
            with open(source, "rb") as src, open(copies / source.name, "xb") as dst:
                shutil.copyfileobj(src, dst)
        tarball, sums, asc, verify_py = (copies / p.name for p in (tarball, sums, asc, args.verify_py))
        if sha256(verify_py) != args.verify_py_sha256:
            refuse(INTEGRITY, f"{args.verify_py} is not the pinned verify.py")
        owners = keyring(home, args.builders, pins)
        run = subprocess.run(
            [sys.executable, "-I", str(verify_py), "--json", "--min-good-sigs", str(args.min_good_sigs),
             "--trusted-keys", ",".join(sorted({fpr[-16:] for fpr in owners})), "bin", "--sums-sig-file", str(asc), str(sums), str(tarball)],
            capture_output=True, text=True, cwd=work, env={**os.environ, "GNUPGHOME": str(home), "LANGUAGE": "en"})
        if run.returncode != 0:
            last = (run.stderr.strip().splitlines() or ["no output"])[-1]
            refuse(INTEGRITY, f"verify.py exited {run.returncode}: {last}")
        try:
            report = json.loads(run.stdout)
        except json.JSONDecodeError:
            refuse(INTEGRITY, "verify.py did not print its JSON report")
        digest = sha256(tarball)
        if report.get("verified_binaries") != {str(tarball): digest}:
            refuse(INTEGRITY, f"verify.py did not verify exactly {tarball.name} at {digest}: {report.get('verified_binaries')}")
        counted = signers(report, home, asc, sums, owners, args.min_good_sigs)
        found = unpack(tarball, args.version, work)
        changed = install(found, args.prefix)
    finally:
        subprocess.run(["gpgconf", "--homedir", str(home), "--kill", "all"], capture_output=True)
        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(work, ignore_errors=True)
    print(json.dumps({"tarball": tarball.name, "sha256": digest, "signers": counted, "changed": changed}, sort_keys=True))


if __name__ == "__main__":
    main()
