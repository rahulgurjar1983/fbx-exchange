import argparse
import json
import os
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

FIELDS = ("chain", "blocks", "headers", "verificationprogress", "initialblockdownload", "pruned", "pruneheight", "size_on_disk")
DIRECTORIES = ("blocks", "chainstate", "indexes")


def fail(message):
    print(f"FAIL: {message}", file=sys.stderr)
    sys.exit(1)


def bytes_in(path):
    if not path.is_dir():
        fail(f"{path} is not a directory")
    r = subprocess.run(["du", "-sb", str(path)], capture_output=True, text=True)
    if r.returncode != 0:
        fail(f"du -sb {path} failed: {r.stderr.strip()}")
    return int(r.stdout.split()[0])


def main():
    parser = argparse.ArgumentParser(description="Append one JSON line measuring the node's sync and disk.")
    parser.add_argument("--datadir", required=True, type=Path)
    parser.add_argument("--chaindir", type=Path, help="where blocks, chainstate and indexes are; the datadir on mainnet, <datadir>/testnet4 on testnet4")
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--cli", default="bitcoin-cli")
    parser.add_argument("--cli-arg", action="append", default=[])
    args = parser.parse_args()

    r = subprocess.run([args.cli, f"-datadir={args.datadir}", *args.cli_arg, "getblockchaininfo"], capture_output=True, text=True)
    if r.returncode != 0:
        fail(f"getblockchaininfo failed: {r.stderr.strip()}")
    info = json.loads(r.stdout)
    line = {"time": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")}
    line.update({field: info.get(field) for field in FIELDS})
    chaindir = args.chaindir or args.datadir
    line["du_bytes"] = {name: bytes_in(chaindir / name) for name in DIRECTORIES}
    with open(args.out, "a") as f:
        f.write(json.dumps(line, sort_keys=True) + "\n")
        f.flush()
        os.fsync(f.fileno())
    print(json.dumps(line, sort_keys=True))


if __name__ == "__main__":
    main()
