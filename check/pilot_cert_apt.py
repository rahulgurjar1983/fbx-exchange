import argparse
import json
import os
import urllib.request
from pathlib import Path


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=["stage"])
    parser.add_argument("--pins", required=True)
    parser.add_argument("--base-url")
    args = parser.parse_args()
    pins = json.loads(Path(args.pins).read_text())
    tools = Path(os.environ.get("FBX_CI_TOOLS", Path.home() / ".cache" / "fbx-ci"))
    repo = tools / "downloads" / f"apt-{pins['snapshot_url'].rsplit('/', 1)[1]}"
    repo.mkdir(parents=True, exist_ok=True)
    stanzas = []
    for pin in pins["packages"]:
        name = pin["path"].rsplit("/", 1)[1]
        with urllib.request.urlopen(f"{args.base_url or pins['snapshot_url']}/{pin['path']}") as r:
            body = r.read()
        (repo / name).write_bytes(body)
        stanzas.append(f"Package: {pin['name']}\nVersion: {pin['version']}\nFilename: ./{name}\nSize: {len(body)}\nSHA256: {pin['sha256']}\n")
    (repo / "Packages").write_text("\n".join(stanzas))
    print(repo)


if __name__ == "__main__":
    main()
