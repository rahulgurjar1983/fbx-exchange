import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ASK = "import sys; sys.path.insert(0, sys.argv[1]); import prebuilt; print(prebuilt.flags('p1', page=True))"
REHEARSAL = "import sys; sys.path.insert(0, sys.argv[1]); import upgrade_rehearsal as ur; print(ur.built_before('t', 'exchange', sys.argv[2]))"
FAKE = """#!/usr/bin/env bash
printf '%s\\n' "$*" >> "$FAKE_LOG"
case "$1 $2" in
  "image inspect") echo "$FAKE_LABEL" ;;
  "tag fbx-chrony:ci-built") [ -z "${FAKE_MISSING:-}" ] || { echo "No such image" >&2; exit 1; } ;;
esac
"""


def ask(tmp, script, *args, **env):
    log = Path(tmp) / "log"
    log.write_text("")
    r = subprocess.run([sys.executable, "-c", script, str(HERE), *args], capture_output=True, text=True, check=False,
                       env={**{k: v for k, v in os.environ.items() if k != "FBX_PREBUILT"}, "PATH": f"{tmp}:{os.environ['PATH']}", "FAKE_LOG": str(log), "FAKE_LABEL": "a" * 40, **env})
    return r.returncode, r.stdout.strip().splitlines()[-1:], log.read_text().splitlines()


def main():
    tags = [f"tag fbx-{n}:ci-built fbx-{n}:p1" for n in ("exchange", "front", "minio", "chrony")]
    fails = []
    with tempfile.TemporaryDirectory() as tmp:
        (Path(tmp) / "docker").write_text(FAKE)
        (Path(tmp) / "docker").chmod(0o755)
        for what, got, want in (
                ("with nothing loaded the stack builds its own", ask(tmp, ASK), (0, ["['--build']"], [])),
                ("loaded images are tagged for the stack and nothing but the browser image is built", ask(tmp, ASK, FBX_PREBUILT="loaded"),
                 (0, ["['--no-build']"], [*tags, f"build -q -t fbx-page-test:p1 {HERE / 'page_e2e'}"])),
                ("another word is refused", ask(tmp, ASK, FBX_PREBUILT="yes"), (1, [], [])),
                ("a missing image fails", ask(tmp, ASK, FBX_PREBUILT="loaded", FAKE_MISSING="1"), (1, [], tags)),
                ("the upgrade takes an image built from its commit", ask(tmp, REHEARSAL, "a" * 40)[1], ["True"]),
                ("the upgrade builds when the image is another commit's", ask(tmp, REHEARSAL, "b" * 40)[1], ["False"])):
            if got != want:
                fails.append(f"{what}: {got}, want {want}")
    if fails:
        sys.exit("FAIL: " + "; ".join(fails))
    print("PASS: a suite starts the images this run built once only when they are loaded, and the upgrade takes only images labelled with the commit it upgrades from or to")


if __name__ == "__main__":
    main()
