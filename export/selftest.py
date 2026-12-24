import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
PERSON = "zor" + "bulon"
ACCOUNT = "4000" + "5000" + "6000"
CLEAN = {
    "crates/a/src/lib.rs": "pub fn add(a: u64, b: u64) -> u64 {\n    a + b\n}\n",
    "check/run.py": "URL = \"https://crates.io/crates/serde\"\nLOCAL = \"http://127.0.0.1:8080\"\nDOC = \"203.0.113.7\"\nMAIL = \"user@example.test\"\n",
    ".github/workflows/ci.yml": "on: pull_request\njobs:\n  quick:\n    runs-on: ubuntu-24.04\n    steps:\n      - run: true\n",
}
GEN = "import sys\nfrom pathlib import Path\nassert sys.argv[1:] == [\"gen\"]\nroot = Path(__file__).resolve().parent.parent\n(root / \"README.md\").write_text((root / \"README.md\").read_text() + \"generated\\n\")\n(root / \"target\" / \"repodocs\").mkdir(parents=True)\n"
CONFIG = {
    "public-paths.txt": "".join(f"{p}\n" for p in sorted([*CLEAN, "check/repodocs.py"]) if not p.startswith(".github/")),
    "private-patterns.txt": f"person\t{PERSON}\naccount\t{ACCOUNT}\nhome\thomebox\\d+\n",
    "public-identifiers.txt": "host\tcrates.io\tthe Rust package registry\n",
    "fixtures-reviewed.txt": "",
    "narrative-terms.txt": "exploit\n",
    "narrative-cleared.txt": "",
}
WIF = "5HueCGU8rMjxEXxiPuD5BDku4MkFqeZyd4dZ1jvhTVqvbTLvyTJ"
PLANTS = {
    "path": ("deploy/secret-host.sh", "true\n"),
    "path-settings": ("SETTINGS.md", "# settings\n"),
    "gitleaks": ("check/token.py", "TOKEN = \"" + "ghp_" + "4Xk9TzQ2mLw7Rb1Nc8Vd3Hs6Jf0Gp5Ya2Ue9" + "\"\n"),
    "account": ("check/run.py", "BUCKET = \"" + "-".join([ACCOUNT[:4], ACCOUNT[4:8], ACCOUNT[8:]]) + "\"\n"),
    "arn": ("check/run.py", "TOPIC = \"arn:aws:sqs:us-east-1:111122223333:alerts\"\n"),
    "bucket": ("check/run.py", "TARGET = \"s3://records-primary-west/journal\"\n"),
    "host": ("check/run.py", "API = \"https://api.internal-corp.com/v1\"\n"),
    "ip": ("check/run.py", "PEER = \"10.20.30.40\"\n"),
    "home": ("check/run.py", "RUNNER = \"homebox7\"\n"),
    "person": ("crates/a/src/lib.rs", f"pub const LABEL: &str = \"{PERSON.capitalize()} wallet\";\n"),
    "email": ("check/run.py", "OWNER = \"someone@mailhost.com\"\n"),
    "key": ("check/run.py", "SECRET_KEY = \"" + "9f" * 32 + "\"\n"),
    "key-block": ("check/run.py", "PEM = \"-----BEGIN " + "PRIVATE KEY-----\"\n"),
    "key-wif": ("check/run.py", f"W = \"{WIF}\"\n"),
    "key-mnemonic": ("check/run.py", "WORDS = \"" + "abandon " * 11 + "about\"\n"),
    "narrative": ("crates/a/src/lib.rs", "pub fn an_exploit_still_open() {}\n"),
    "runner": (".github/workflows/ci.yml", "    runs-on: [self-hosted, big]\n"),
    "secret-ref": (".github/workflows/ci.yml", "    env:\n      T: ${{ secrets.DEPLOY }}\n"),
}
KIND = {"path-settings": "path", "key-block": "key", "key-wif": "key", "key-mnemonic": "key"}
failures = []


def claim(name, ok, detail):
    print(f"{'PASS' if ok else 'FAIL'} {name}" + ("" if ok else f": {detail}"))
    if not ok:
        failures.append(name)


def run(cmd, cwd, env=None):
    return subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, env=env)


def git(repo, *args):
    r = run(["git", "-c", "user.name=t", "-c", "user.email=t@example.test", *args], repo)
    if r.returncode != 0:
        sys.exit(f"FAIL git {args}: {r.stderr}")
    return r.stdout.strip()


def write(root, files):
    for rel, text in files.items():
        p = root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text)


def export_cases(tmp):
    repo = tmp / "repo"
    repo.mkdir()
    git(repo, "init", "-q")
    write(repo, {**CLEAN, "check/repodocs.py": GEN, "deploy/private.sh": "true\n", "export/public-paths.txt": CONFIG["public-paths.txt"],
                 "export/overlay/.gitkeep": "", "export/overlay/README.md": "# Engine\n", "export/overlay/SETTINGS.md": "# operator only\n",
                 "export/overlay/.github/workflows/ci.yml": CLEAN[".github/workflows/ci.yml"]})
    (repo / "check/run.py").chmod(0o755)
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "-m", "c")
    head = git(repo, "rev-parse", "HEAD")
    tool = str(HERE / "export.sh")
    a, b = run(["bash", tool, head, str(tmp / "a")], repo), run(["bash", tool, head, str(tmp / "b")], repo)
    files = sorted(str(p.relative_to(tmp / "a")) for p in (tmp / "a").rglob("*") if p.is_file()) if (tmp / "a").is_dir() else []
    want = sorted([*CLEAN, "README.md", "check/repodocs.py"])
    claim("E1 export writes the allowlist and the overlay without SETTINGS.md, nothing else", a.returncode == 0 and files == want, f"exit {a.returncode} {a.stderr} files {files}")
    readme = (tmp / "a" / "README.md").read_text() if (tmp / "a" / "README.md").is_file() else ""
    claim("E7 export runs repodocs gen in the exported tree and keeps none of its build output", readme == "# Engine\ngenerated\n" and not (tmp / "a" / "target").exists(), f"README {readme!r}")
    claim("E2 the same commit gives the same tree hash", a.returncode == 0 and a.stdout.split() == b.stdout.split() and len(a.stdout.split()) == 1 and len(a.stdout.split()[0]) == 40, f"{a.stdout!r} vs {b.stdout!r}")
    claim("E3 modes survive", a.returncode == 0 and os.access(tmp / "a" / "check/run.py", os.X_OK), "check/run.py lost its execute bit")
    full = tmp / "full"
    full.mkdir()
    (full / "x").write_text("x")
    r = run(["bash", tool, head, str(full)], repo)
    claim("E4 a non-empty output directory is refused", r.returncode != 0 and "not empty" in r.stderr, f"exit {r.returncode} {r.stderr}")
    bin_dir = tmp / "bin"
    bin_dir.mkdir()
    for name in ("bash", "mkdir", "dirname"):
        (bin_dir / name).symlink_to(shutil.which(name))
    r = run([str(bin_dir / "bash"), tool, head, str(tmp / "c")], repo, env={"PATH": str(bin_dir)})
    claim("E5 a missing tool fails hard", r.returncode != 0 and "git" in r.stderr, f"exit {r.returncode} {r.stderr}")
    write(repo, {"export/public-paths.txt": CONFIG["public-paths.txt"] + "crates/gone.rs\n"})
    git(repo, "commit", "-qam", "d")
    r = run(["bash", tool, git(repo, "rev-parse", "HEAD"), str(tmp / "d")], repo)
    claim("E6 an allowlisted path missing from the commit fails", r.returncode != 0 and "crates/gone.rs" in r.stderr, f"exit {r.returncode} {r.stderr}")


def gate_dir(tmp):
    g = tmp / "gate" / "export"
    (g / "overlay" / ".github" / "workflows").mkdir(parents=True)
    for name in ("gate.sh", "gate.py", "bip39-english.txt"):
        shutil.copy(HERE / name, g / name)
    write(g, CONFIG)
    (g / "overlay" / ".github" / "workflows" / "ci.yml").write_text(CLEAN[".github/workflows/ci.yml"])
    return g


def gate_cases(tmp):
    g = gate_dir(tmp)
    clean = tmp / "clean"
    write(clean, {**CLEAN, "check/repodocs.py": GEN})
    r = run(["bash", str(g / "gate.sh"), str(clean)], tmp)
    claim("G0 a clean tree passes", r.returncode == 0, f"exit {r.returncode}\n{r.stdout}{r.stderr}")
    for name, (rel, line) in PLANTS.items():
        tree = tmp / f"t-{name}"
        shutil.copytree(clean, tree)
        p = tree / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        with p.open("a") as f:
            f.write(line)
        r = run(["bash", str(g / "gate.sh"), str(tree)], tmp)
        kind = KIND.get(name, name)
        named = any(f" {kind} " in f" {row} " for row in r.stdout.splitlines() if rel in row)
        planted = line.split('"')[1] if '"' in line else ""
        shown = len(planted) > 4 and planted in r.stdout + r.stderr
        claim(f"G-{name} fails and names {kind} at {rel}", r.returncode != 0 and named and not shown, f"exit {r.returncode}, value shown {shown}\n{r.stdout}{r.stderr}")
    tree = tmp / "t-cleared"
    shutil.copytree(clean, tree)
    with (tree / "crates/a/src/lib.rs").open("a") as f:
        f.write(PLANTS["narrative"][1])
    first = run(["bash", str(g / "gate.sh"), str(tree)], tmp)
    print_line = [row for row in first.stdout.splitlines() if " narrative " in f" {row} "]
    fp = print_line[0].split()[-1] if print_line else ""
    (g / "narrative-cleared.txt").write_text(f"crates/a/src/lib.rs\t{fp}\ta defended case, cleared\n")
    r = run(["bash", str(g / "gate.sh"), str(tree)], tmp)
    claim("G-cleared a narrative hit listed as cleared passes", r.returncode == 0, f"exit {r.returncode} fingerprint {fp!r}\n{r.stdout}{r.stderr}")
    (g / "narrative-cleared.txt").write_text("")
    env = {"PATH": "/usr/bin:/bin"} if not Path("/usr/bin/gitleaks").exists() else None
    if env is not None:
        r = run(["bash", str(g / "gate.sh"), str(clean)], tmp, env=env)
        claim("G-tool no gitleaks on PATH fails hard", r.returncode != 0 and "gitleaks" in r.stderr, f"exit {r.returncode} {r.stderr}")


def main():
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        export_cases(tmp)
        gate_cases(tmp)
    if failures:
        sys.exit(f"FAIL {len(failures)} export and gate cases failed")
    print("PASS export and gate selftest")


main()
