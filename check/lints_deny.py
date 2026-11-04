import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CARGO = ["cargo", "+1.96.0"]
LEVELS = {"deny", "forbid", "allow"}

lints = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["lints"]
bad = [
    f"{tool}::{name} = {cfg if isinstance(cfg, str) else cfg['level']}"
    for tool, table in lints.items()
    for name, cfg in table.items()
    if (cfg if isinstance(cfg, str) else cfg["level"]) not in LEVELS
]
if bad:
    sys.exit("FAIL lint levels not deny, forbid or allow: " + ", ".join(bad))

PROBES = [
    ("build", "pub fn probe() -> u8 {\n    3u8 as u8\n}\n", "trivial numeric cast"),
    ("clippy", "/// Probe.\npub fn probe() -> u8 {\n    3\n}\n", "this function could have a `#[must_use]` attribute"),
    ("doc", "/// See https://example.com\n#[must_use]\npub fn probe() -> u8 {\n    3\n}\n", "this URL is not a hyperlink"),
]

env = {k: v for k, v in os.environ.items() if k not in {"RUSTFLAGS", "RUSTDOCFLAGS", "CARGO_ENCODED_RUSTFLAGS"}}
with tempfile.TemporaryDirectory() as tmp:
    work = Path(tmp) / "ws"
    shutil.copytree(ROOT, work, ignore=shutil.ignore_patterns("target", ".git"))
    env["CARGO_TARGET_DIR"] = str(Path(tmp) / "target")
    lib = work / "crates" / "fbx-core" / "src" / "lib.rs"
    clean = lib.read_text()

    def run(cmd):
        return subprocess.run([*CARGO, cmd, "-p", "fbx-core", "--locked"], cwd=work, env=env, capture_output=True, text=True)

    for cmd, _, _ in PROBES:
        r = run(cmd)
        if r.returncode != 0:
            sys.exit(f"FAIL clean tree: cargo {cmd} exit {r.returncode}\n{r.stderr}")
    for cmd, probe, message in PROBES:
        lib.write_text(clean + "\n" + probe)
        r = run(cmd)
        if r.returncode == 0 or f"error: {message}" not in r.stderr:
            sys.exit(f"FAIL planted lint did not stop a plain cargo {cmd} (exit {r.returncode}): expected error: {message}\n{r.stderr}")
        print(f"cargo {cmd} with no flags: exit {r.returncode}, error: {message}")
print("PASS every lint level is deny, forbid or allow, and a planted lint stops a plain build, clippy and doc run")
