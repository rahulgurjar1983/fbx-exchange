import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

DOWNLOAD = Path(__file__).resolve().parent / "ci_download.sh"


def fail(message):
    sys.exit(f"FAIL: {message}")


def control(deb, *fields):
    return subprocess.run(["dpkg-deb", "-f", str(deb), *fields], capture_output=True, text=True, check=True).stdout.strip()


def write_whole(path, text):
    fd, part = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.", suffix=".part")
    try:
        with os.fdopen(fd, "w") as f:
            f.write(text)
        os.chmod(part, 0o644)
        os.replace(part, path)
    finally:
        Path(part).unlink(missing_ok=True)


def stage(pins, tools, base_url):
    repo = tools / "downloads" / f"apt-{pins['snapshot_url'].rsplit('/', 1)[1]}"
    repo.mkdir(parents=True, exist_ok=True)
    stanzas = []
    for pin in pins["packages"]:
        name = pin["path"].rsplit("/", 1)[1]
        url = f"{base_url}/{pin['path']}"
        r = subprocess.run([str(DOWNLOAD), url, pin["sha256"], f"{repo.name}/{name}"], capture_output=True, text=True, check=False)
        if r.returncode != 0:
            said = "; ".join(dict.fromkeys(r.stderr.strip().splitlines()[-2:])) or f"exit {r.returncode}"
            fail(f"{pin['name']} {pin['version']} could not be staged from {url}: {said}")
        deb = Path(r.stdout.strip())
        got = (control(deb, "Package"), control(deb, "Version"))
        if got != (pin["name"], pin["version"]):
            fail(f"the pins file says {pin['name']} {pin['version']}, but {deb.name} with the pinned SHA-256 is {got[0]} {got[1]}")
        stanzas.append(f"{control(deb)}\nFilename: ./{name}\nSize: {deb.stat().st_size}\nSHA256: {pin['sha256']}\n")
    write_whole(repo / "Packages", "\n".join(stanzas))
    return repo


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=["stage"])
    parser.add_argument("--pins", required=True)
    parser.add_argument("--base-url")
    args = parser.parse_args()
    tools = os.environ.get("FBX_CI_TOOLS")
    if not tools:
        fail("FBX_CI_TOOLS is required: check/ci_slot.sh sets the tool home of the slot")
    if shutil.which("dpkg-deb") is None:
        fail("dpkg-deb is required")
    pins = json.loads(Path(args.pins).read_text())
    print(stage(pins, Path(tools), args.base_url or pins["snapshot_url"]))


if __name__ == "__main__":
    main()
