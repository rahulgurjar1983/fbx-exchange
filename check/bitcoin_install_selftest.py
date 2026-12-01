import hashlib
import importlib.util
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PILOT = ROOT / "deploy" / "pilot"
INSTALLER = PILOT / "bitcoin_install.py"
BUILDERS = PILOT / "bitcoin-builders"
PINS = PILOT / "ansible" / "pins.json"
CACHE = Path(os.environ.get("FBX_CI_TOOLS", Path.home() / ".cache" / "fbx-ci")) / "downloads"


def fail(message):
    sys.exit(f"FAIL: {message}")


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def fetch(url, name):
    CACHE.mkdir(parents=True, exist_ok=True)
    out = CACHE / name
    if not out.is_file():
        fd, part = tempfile.mkstemp(dir=CACHE, prefix=f"{name}.", suffix=".part")
        os.close(fd)
        try:
            for attempt in range(5):
                try:
                    with urllib.request.urlopen(url, timeout=120) as r, open(part, "wb") as f:
                        shutil.copyfileobj(r, f)
                    break
                except OSError as e:
                    if attempt == 4:
                        fail(f"could not download {url}: {e}")
                    time.sleep(10)
            os.replace(part, out)
        finally:
            Path(part).unlink(missing_ok=True)
    return out


def gpg(home, *args, check=True):
    r = subprocess.run(["gpg", "--homedir", str(home), "--batch", "--no-tty", "--pinentry-mode", "loopback", "--passphrase", "", *args], capture_output=True, text=True)
    if check and r.returncode != 0:
        fail(f"gpg {' '.join(args)}: {r.stderr}")
    return r


def install(release, verify_py, verify_sha, builders, prefix, version, path=None):
    return subprocess.run(
        [sys.executable, "-I", str(INSTALLER), "--release-dir", str(release), "--version", version, "--verify-py", str(verify_py),
         "--verify-py-sha256", verify_sha, "--builders", str(builders), "--prefix", str(prefix)],
        capture_output=True, text=True, env={**os.environ, "PATH": path or os.environ["PATH"]})


def fake_tarball(path, version, marker="good", extra=()):
    script = f"#!/bin/sh\necho 'Bitcoin Core daemon version v{version}.0 {marker}'\n".encode()
    with tarfile.open(path, "w:gz") as tar:
        for name in ("bitcoind", "bitcoin-cli"):
            info = tarfile.TarInfo(f"bitcoin-{version}/bin/{name}")
            info.size = len(script)
            info.mode = 0o755
            tar.addfile(info, io.BytesIO(script))
        for member in extra:
            tar.addfile(member, io.BytesIO(b"unsafe\n") if member.isreg() else None)


def member(name, kind=tarfile.REGTYPE, link=""):
    info = tarfile.TarInfo(name)
    info.type = kind
    info.linkname = link
    info.size = len(b"unsafe\n") if kind == tarfile.REGTYPE else 0
    info.mode = 0o644
    return info


def main():
    for tool in ("gpg", "gpgconf"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    if not INSTALLER.is_file():
        fail(f"{INSTALLER.relative_to(ROOT)} is missing")
    pins = json.loads(PINS.read_text())
    version = pins["bitcoin_version"]
    tarball = f"bitcoin-{version}-{pins['bitcoin_platform']}.tar.gz"
    verify_py = fetch(pins["verify_py_url"], f"verify-binaries-{pins['verify_py_commit']}.py")
    if sha256(verify_py) != pins["verify_py_sha256"]:
        fail(f"{pins['verify_py_url']} is not the pinned verify.py")

    work = Path(tempfile.mkdtemp(prefix="fbx-core-selftest-"))
    signer_home = work / "signers"
    signer_home.mkdir(mode=0o700)
    try:
        real = work / "real"
        real.mkdir()
        os.symlink(fetch(f"{pins['bitcoin_release_url']}/{tarball}", tarball), real / tarball)
        for name in ("SHA256SUMS", "SHA256SUMS.asc"):
            os.symlink(fetch(f"{pins['bitcoin_release_url']}/{name}", f"bitcoin-{version}-{name}"), real / name)
        r = install(real, verify_py, pins["verify_py_sha256"], BUILDERS, work / "real-prefix", version)
        if r.returncode != 0:
            fail(f"the installer refused the real {version} release:\n{r.stdout}{r.stderr}")
        report = json.loads(r.stdout)
        if len(report["signers"]) < pins["bitcoin_min_good_sigs"]:
            fail(f"the real release was installed with {len(report['signers'])} signers")
        out = subprocess.run([str(work / "real-prefix" / "bin" / "bitcoind"), "-version"], capture_output=True, text=True).stdout
        if f"v{version}.0" not in out.splitlines()[0]:
            fail(f"the installed bitcoind says {out.splitlines()[:1]}")
        again = install(real, verify_py, pins["verify_py_sha256"], BUILDERS, work / "real-prefix", version)
        if again.returncode != 0 or json.loads(again.stdout)["changed"]:
            fail(f"a second install of the same release changed something:\n{again.stdout}{again.stderr}")
        print(f"PASS: the real {version} release installs with {len(report['signers'])} good signatures from pinned builders, and a second run changes nothing")

        keys = {}
        faked = {"expired": ["--faked-system-time", "20200101T001000!"]}
        for name in ("pinned-1", "pinned-2", "pinned-3", "outsider-1", "outsider-2", "outsider-3", "revoked"):
            gpg(signer_home, "--quick-gen-key", f"{name} <{name}@example.invalid>", "ed25519", "sign", "never")
        gpg(signer_home, "--faked-system-time", "20200101T000000!", "--quick-gen-key", "expired <expired@example.invalid>", "ed25519", "sign", "1d")
        for name in ("pinned-1", "pinned-2", "pinned-3", "outsider-1", "outsider-2", "outsider-3", "revoked", "expired"):
            listing = gpg(signer_home, "--with-colons", "--list-keys", f"{name}@example.invalid").stdout
            keys[name] = next(line.split(":")[9] for line in listing.splitlines() if line.startswith("fpr:"))

        def builders(names, fingerprints=None):
            d = Path(tempfile.mkdtemp(dir=work, prefix="builders-"))
            for name in names:
                (d / f"{name}.gpg").write_bytes(subprocess.run(["gpg", "--homedir", str(signer_home), "--batch", "--export", keys[name]], capture_output=True, check=True).stdout)
            (d / "fingerprints").write_text("".join(f"{keys[n]}\n" for n in (fingerprints or names)))
            return d

        def release(sign_with, sums_hash=None, asc=None, tamper=False, marker="good", extra=()):
            d = Path(tempfile.mkdtemp(dir=work, prefix="release-"))
            fake_tarball(d / tarball, version, marker, extra)
            digest = sums_hash or sha256(d / tarball)
            (d / "SHA256SUMS").write_text(f"{digest}  {tarball}\n")
            sigs = []
            for i, name in enumerate(sign_with):
                sig = d / f"{i}-{name}.asc"
                gpg(signer_home, *faked.get(name, []), "--yes", "--local-user", keys[name], "--armor", "--detach-sign", "--output", str(sig), str(d / "SHA256SUMS"))
                sigs.append(sig.read_text())
            (d / "SHA256SUMS.asc").write_text(asc if asc is not None else "".join(sigs))
            if tamper:
                (d / tarball).write_bytes((d / tarball).read_bytes() + b"\0")
            return d

        pinned = builders(["pinned-1", "pinned-2", "pinned-3"])
        good = release(["pinned-1", "pinned-2", "pinned-3"])
        prefix = work / "planted-good"
        r = install(good, verify_py, pins["verify_py_sha256"], pinned, prefix, version)
        if r.returncode != 0 or not (prefix / "bin" / "bitcoind").is_file():
            fail(f"the installer refused a planted release with three good pinned signatures, so the cases below prove nothing:\n{r.stdout}{r.stderr}")
        print("PASS: a planted release with three good pinned signatures installs")

        spec = importlib.util.spec_from_file_location("bitcoin_install", INSTALLER)
        installer = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(installer)
        for name in ("Refused", "key_owners", "good_builders"):
            if not hasattr(installer, name):
                fail(f"the installer has no {name}: it must count builders from GnuPG's VALIDSIG lines and refuse ambiguous key mappings")
        verify_home = work / "status-home"
        verify_home.mkdir(mode=0o700)
        for key in sorted(pinned.glob("*.gpg")):
            gpg(verify_home, "--import", str(key))
        listing = gpg(verify_home, "--with-colons", "--fixed-list-mode", "--list-keys").stdout
        status = gpg(verify_home, "--status-fd", "1", "--verify", str(good / "SHA256SUMS.asc"), str(good / "SHA256SUMS"), check=False).stdout
        subprocess.run(["gpgconf", "--homedir", str(verify_home), "--kill", "all"], capture_output=True)
        pin_set = {keys[n] for n in ("pinned-1", "pinned-2", "pinned-3")}
        owners = installer.key_owners(listing, pin_set)
        counted = installer.good_builders(status, owners)
        if set(counted) != pin_set:
            fail(f"a real GnuPG status stream with three good pinned signatures counts {sorted(counted)}")
        blocks = re.split(r"(?=^\[GNUPG:\] NEWSIG)", status, flags=re.M)
        sig_blocks = [b for b in blocks if "VALIDSIG" in b]
        validsig = re.compile(r"^(\[GNUPG:\] VALIDSIG \S+(?: \S+){8}) (\S+)$", re.M)
        first_primary = validsig.search(sig_blocks[0]).group(2)
        other_primary = validsig.search(sig_blocks[1]).group(2)
        signing_id = re.search(r"^\[GNUPG:\] GOODSIG (\S+)", sig_blocks[0], re.M).group(1)
        other_id = re.search(r"^\[GNUPG:\] GOODSIG (\S+)", sig_blocks[1], re.M).group(1)
        claimed = "\n".join(line.replace(" " + signing_id[-16:] + " ", " " + other_id[-16:] + " ") if line.startswith("[GNUPG:] GOODSIG") else line for line in sig_blocks[0].splitlines())
        twin = next(line for line in listing.splitlines() if line.startswith("fpr:") and line.split(":")[9] == keys["pinned-1"])
        forged = listing.replace(twin, twin + "\nsub:u:255:22:" + keys["pinned-2"][-16:] + ":::::::s:::::ed25519:\nfpr:::::::::" + "F" * 24 + keys["pinned-2"][-16:] + ":")
        edited = {
            "a VALIDSIG whose primary is another pinned builder than the keyring's": (lambda: installer.good_builders(status.replace(sig_blocks[0], validsig.sub(lambda m: f"{m.group(1)} {other_primary}", sig_blocks[0])), owners), "ambiguous"),
            "a GOODSIG whose key ID is not the VALIDSIG key's": (lambda: installer.good_builders(status.replace(sig_blocks[0], claimed + "\n"), owners), "ambiguous"),
            "a keyring listing where two fingerprints share one 64-bit key ID": (lambda: installer.key_owners(forged, pin_set), "ambiguous"),
        }
        for name, (call, reason) in edited.items():
            try:
                call()
            except installer.Refused as e:
                if reason not in str(e):
                    fail(f"the parser refused {name} for another reason: {e}")
            else:
                fail(f"the parser accepted {name}")
            print(f"PASS: refused at the parser, from a real GnuPG status stream or key listing edited by this test: {name}")
        repeated = installer.good_builders(status + sig_blocks[0] + sig_blocks[0], owners)
        expired = installer.good_builders(status.replace(sig_blocks[0], sig_blocks[0].replace("[GNUPG:] GOODSIG", "[GNUPG:] EXPKEYSIG")), owners)
        if set(repeated) != pin_set or set(expired) != pin_set - {first_primary}:
            fail(f"the parser counted a repeated signature or an expired key: repeated {sorted(repeated)}, expired {sorted(expired)}")
        print("PASS: the parser counts each pinned primary once from VALIDSIG, however often it signs, and not at all when its key is expired")

        evil = release(["pinned-1", "pinned-2", "pinned-3"], marker="evil")
        swapped = release(["pinned-1", "pinned-2", "pinned-3"])
        done = work / "swap-done"
        wrap = work / "gpg-swaps-the-release"
        wrap.mkdir()
        (wrap / "gpg").write_text(
            "#!/bin/sh\n"
            f'case " $* " in *" --verify "*) if [ ! -e "{done}" ]; then cp "{evil / tarball}" "{swapped / tarball}"; : > "{done}"; fi ;; esac\n'
            f'exec "{shutil.which("gpg")}" "$@"\n')
        (wrap / "gpg").chmod(0o755)
        prefix = work / "planted-swap"
        r = install(swapped, verify_py, pins["verify_py_sha256"], pinned, prefix, version, path=f"{wrap}:{os.environ['PATH']}")
        if not done.exists() or sha256(swapped / tarball) != sha256(evil / tarball):
            fail("the swap did not happen during verification, so this case proves nothing")
        if r.returncode != 0:
            fail(f"the installer refused a release whose directory was swapped after it copied it; it must verify and install its copy:\n{r.stdout}{r.stderr}")
        installed = subprocess.run([str(prefix / "bin" / "bitcoind"), "-version"], capture_output=True, text=True).stdout
        if "good" not in installed:
            fail(f"a tarball swapped in during verification was installed: {installed.strip()}")
        print("PASS: a tarball swapped into the release directory during verification changes nothing; the installer verifies, hashes and installs its own copy")

        expired_and_revoked = {
            "two good pinned signatures and one from an expired pinned key": release(["pinned-1", "pinned-2", "expired"]),
            "two good pinned signatures and one from a revoked pinned key": release(["pinned-1", "pinned-2", "revoked"]),
        }
        revocation = next((signer_home / "openpgp-revocs.d").glob(f"{keys['revoked']}.rev")).read_text().replace(":-----BEGIN", "-----BEGIN")
        (work / "revoked.rev").write_text(revocation)
        gpg(signer_home, "--import", str(work / "revoked.rev"))
        statuses = gpg(signer_home, "--with-colons", "--list-keys", keys["revoked"], keys["expired"]).stdout
        if not re.search(r"^pub:r:", statuses, re.M) or not re.search(r"^pub:e:", statuses, re.M):
            fail(f"the planted keys are not revoked and expired:\n{statuses}")
        invalid = builders(["pinned-1", "pinned-2", "expired", "revoked"])

        altered = work / "verify-altered.py"
        altered.write_bytes(verify_py.read_bytes() + b"\n")
        refused = {
            "a planted bad hash in SHA256SUMS": (release(["pinned-1", "pinned-2", "pinned-3"], sums_hash="0" * 64), pinned, verify_py, "verify.py exited 1"),
            "a tarball changed after signing": (release(["pinned-1", "pinned-2", "pinned-3"], tamper=True), pinned, verify_py, "verify.py exited 1"),
            "an unsigned SHA256SUMS (empty .asc)": (release([], asc=""), pinned, verify_py, "verify.py exited"),
            "an unsigned SHA256SUMS (.asc holds the sums, no signature)": (release([], asc=f"{sha256(good / tarball)}  {tarball}\n"), pinned, verify_py, "verify.py exited"),
            "SHA256SUMS signed only by keys outside the pinned list": (release(["outsider-1", "outsider-2", "outsider-3"]), pinned, verify_py, "verify.py exited 9: [ERROR] not enough trusted sigs to meet threshold (0 vs. 3)"),
            "two pinned signatures and one outsider's": (release(["pinned-1", "pinned-2", "outsider-1"]), pinned, verify_py, "verify.py exited 9: [ERROR] not enough trusted sigs to meet threshold (2 vs. 3)"),
            "a builder key file outside the pinned fingerprints": (good, builders(["pinned-1", "pinned-2", "pinned-3", "outsider-1"], ["pinned-1", "pinned-2", "pinned-3"]), verify_py, "the builder keys are not the pinned ones: extra"),
            "a pinned fingerprint with no key file": (good, builders(["pinned-1", "pinned-2"], ["pinned-1", "pinned-2", "pinned-3"]), verify_py, "the builder keys are not the pinned ones: extra [], missing"),
            "a verify.py that is not the pinned file": (good, pinned, altered, "is not the pinned verify.py"),
            "one pinned key signing SHA256SUMS three times": (release(["pinned-1", "pinned-1", "pinned-1"]), pinned, verify_py, "1 distinct pinned builders signed with good keys"),
            **{name: (rel, invalid, verify_py, "2 distinct pinned builders signed with good keys") for name, rel in expired_and_revoked.items()},
            "a tarball member with an absolute path": (release(["pinned-1", "pinned-2", "pinned-3"], extra=[member("/tmp/fbx-unsafe-member")]), pinned, verify_py, "unsafe member"),
            "a tarball member with a .. part": (release(["pinned-1", "pinned-2", "pinned-3"], extra=[member(f"bitcoin-{version}/../../fbx-unsafe-member")]), pinned, verify_py, "unsafe member"),
            "a tarball symlink to an absolute path": (release(["pinned-1", "pinned-2", "pinned-3"], extra=[member(f"bitcoin-{version}/lib/escape", tarfile.SYMTYPE, "/etc")]), pinned, verify_py, "unsafe member"),
            "a tarball symlink that climbs out": (release(["pinned-1", "pinned-2", "pinned-3"], extra=[member(f"bitcoin-{version}/lib/escape", tarfile.SYMTYPE, "../../../etc")]), pinned, verify_py, "unsafe member"),
            "a tarball hard link that climbs out": (release(["pinned-1", "pinned-2", "pinned-3"], extra=[member(f"bitcoin-{version}/lib/hard", tarfile.LNKTYPE, "../outside")]), pinned, verify_py, "unsafe member"),
        }
        for name, (rel, keydir, script, reason) in refused.items():
            prefix = Path(tempfile.mkdtemp(dir=work, prefix="refused-"))
            r = install(rel, script, pins["verify_py_sha256"], keydir, prefix, version)
            if r.returncode == 0 or "REFUSED: " not in r.stderr or reason not in r.stderr:
                fail(f"the installer did not refuse {name} for its reason ({reason}):\n{r.stdout}{r.stderr}")
            if any(prefix.rglob("*")):
                fail(f"the installer refused {name} but left files in its prefix: {sorted(prefix.rglob('*'))}")
            print(f"PASS: refused, nothing installed: {name}")
    finally:
        subprocess.run(["gpgconf", "--homedir", str(signer_home), "--kill", "all"], capture_output=True)
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
