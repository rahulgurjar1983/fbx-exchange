import base64
import gzip
import hashlib
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
PERSON = "zor" + "bulon"
ACCOUNT = "4000" + "5000" + "6000"
ACCOUNT2 = "4111" + "5222" + "6333"
WORKFLOW = "on: pull_request\npermissions:\n  contents: read\njobs:\n  quick:\n    runs-on: ubuntu-24.04\n    steps:\n      - run: true\n"
OVERLAY = {
    "README.md": "# Engine\n",
    "SECURITY.md": "# Security\n",
    "docs/workspace.dsl": "workspace {}\n",
    ".github/workflows/ci.yml": WORKFLOW,
    ".github/workflows/daily-audit.yml": WORKFLOW,
    ".github/workflows/fuzz-journal.yml": WORKFLOW,
}
CLEAN = {
    "Cargo.toml": "[workspace]\n",
    "Cargo.lock": "version = 4\n",
    "crates/a/src/lib.rs": "pub fn add(a: u64, b: u64) -> u64 {\n    a + b\n}\n",
    "check/run.py": "URL = \"https://crates.io/crates/serde\"\nLOCAL = \"http://127.0.0.1:8080\"\nDOC = \"203.0.113.7\"\nMAIL = \"user@example.test\"\n",
}
GEN = "import sys\nfrom pathlib import Path\nassert sys.argv[1:] == [\"gen\"]\nroot = Path(__file__).resolve().parent.parent\n(root / \"README.md\").write_text((root / \"README.md\").read_text() + \"generated\\n\")\n(root / \"target\" / \"repodocs\").mkdir(parents=True)\n"
HOMES = "".join(f"home\thomebox{n}\\d+\n" for n in range(6))
TERMS = "exploit\n" + "".join(f"zzterm{n}\n" for n in range(9))


def digest(kind, value):
    return hashlib.sha256(f"{kind}\0{value}".encode()).hexdigest()[:16]


def public_paths(extra=()):
    return "".join(f"{p}\n" for p in sorted({*CLEAN, "check/repodocs.py", *extra}))


def private_paths(paths):
    return "".join(f"{p}\n" for p in sorted(set(paths) - set(public_paths().splitlines())))


CONFIG = {
    "public-paths.txt": public_paths(),
    "private-patterns.txt": f"person\t{PERSON}\nperson\tqq" + "vorn\n" + f"account\t{ACCOUNT}\naccount\t{ACCOUNT2}\n" + HOMES,
    "public-identifiers.txt": f"host\tcheck/run.py\t1\t{digest('host', 'crates.io')}\tthe Rust package registry\n",
    "fixtures-reviewed.txt": "",
    "narrative-terms.txt": TERMS,
    "narrative-cleared.txt": "",
    "binaries-reviewed.txt": "",
}
WIF = "5HueCGU8rMjxEXxiPuD5BDku4MkFqeZyd4dZ1jvhTVqvbTLvyTJ"
TOKEN_A = "ghp_" + "4Xk9TzQ2mLw7Rb1Nc8Vd3Hs6Jf0Gp5Ya2Ue9"
TOKEN_B = "ghp_" + "8Qw3Er5Ty7Ui9Op1As2Df4Gh6Jk0Lz3Xc5Vb7"
ESCAPED = "".join(f"\\u{ord(c):04x}" for c in ACCOUNT)
BYTES = ", ".join(["0x9f"] * 32)
PLANTS = {
    "path": ("check/secret-host.sh", "true\n", None),
    "settings": ("SETTINGS.md", "# settings\n", None),
    "names": (f"crates/{PERSON}/notes.txt", "notes\n", "allow"),
    "binary": ("crates/a/blob.bin", b"\x00\x01data\x00", "allow"),
    "compressed": ("crates/a/blob.gz", gzip.compress(f"id {ACCOUNT}\n".encode(), mtime=0), "allow"),
    "gitleaks": ("check/run.py", f"TOKEN = \"{TOKEN_A}\"\n", None),
    "gitleaks-allow": ("check/run.py", "X = 1  # gitleaks:allow\n", None),
    "account": ("check/run.py", f"BUCKET = \"{ACCOUNT[:4]} - {ACCOUNT[4:8]} . . {ACCOUNT[8:]}\"\n", None),
    "decode": ("check/run.py", f"J = \"{ESCAPED}\"\n", None),
    "joined": ("check/run.py", f"PARTS = [\n    \"{ACCOUNT[:4]}\",\n    \"{ACCOUNT[4:8]}\",\n    \"{ACCOUNT[8:]}\",\n]\n", None),
    "key-split": ("check/run.py", "PEM = (\"-----BEGIN \"\n       \"PRIVATE KEY-----\")\n", None),
    "arn": ("check/run.py", "TOPIC = \"ARN:AWS:SQS:us-east-1:111122223333:alerts\"\n", None),
    "bucket": ("check/run.py", "bucket = \"records-primary-west\"\n", None),
    "host": ("check/run.py", "API = \"https://api.example-corp.com/v1\"\n", None),
    "private-host": ("check/run.py", "BOX = \"build01.internal\"\n", None),
    "ip": ("check/run.py", "PEER = \"10.20.30.40\"\n", None),
    "home": ("check/run.py", "RUNNER = \"homebox37\"\n", None),
    "person": ("crates/a/src/lib.rs", f"pub const LABEL: &str = \"{PERSON.capitalize()} wallet\";\n", None),
    "email": ("check/run.py", "OWNER = \"someone@mailhost.com\"\n", None),
    "key-hex": ("check/run.py", "SECRET_KEY = \"" + "9f" * 32 + "\"\n", None),
    "key-bytes": ("crates/a/src/lib.rs", f"pub const SEED: [u8; 32] = [{BYTES}];\n", None),
    "key-block": ("check/run.py", "PEM = \"-----BEGIN " + "PRIVATE KEY-----\"\n", None),
    "key-extended": ("check/run.py", "X = \"xprv" + "9" * 107 + "\"\n", None),
    "key-wif": ("check/run.py", f"W = \"{WIF}\"\n", None),
    "key-mnemonic": ("check/run.py", "WORDS = \"" + "abandon " * 11 + "about\"\n", None),
    "narrative": ("crates/a/src/lib.rs", "pub fn an_exploit_still_open() {}\n", None),
    "runner": (".github/workflows/ci.yml", "    runs-on: [Self-Hosted, big]\n", None),
    "secret-ref": (".github/workflows/ci.yml", "    env:\n      T: ${{\n        SECRETS.deploy }}\n", None),
    "workflow-event": (".github/workflows/ci.yml", WORKFLOW.replace("on: pull_request", "on:\n  Pull_Request_Target:"), "replace"),
    "workflow-run": (".github/workflows/ci.yml", WORKFLOW.replace("on: pull_request", "on:\n  workflow_run:\n    workflows: [x]"), "replace"),
    "workflow-permission": (".github/workflows/ci.yml", WORKFLOW.replace("contents: read", "contents: Write"), "replace"),
    "name-digest": ("check/run.py", "D = \"" + hashlib.sha256(f"{PERSON} wallet 3".encode()).hexdigest() + "\"\n", None),
    "ip-assign": ("check/run.sh", "HOST=10.20.30.40\n", "allow"),
    "ip-zero": ("check/run.py", "PEER = \"10.020.030.042\"\n", None),
    "runner-expr": (".github/workflows/ci.yml", WORKFLOW.replace("runs-on: ubuntu-24.04", "runs-on: ${{ vars.RUNNER }}"), "replace"),
    "runner-group": (".github/workflows/ci.yml", WORKFLOW.replace("runs-on: ubuntu-24.04", "runs-on:\n      group: big"), "replace"),
    "workflow-reuse": (".github/workflows/ci.yml", WORKFLOW + "  shared:\n    uses: someone/else/.github/workflows/x.yml@main\n", "replace"),
    "concat": ("check/run.py", "LABEL = \"Zor\" + \"bulon wallet\"\n", None),
    "concat-rust": ("crates/a/src/lib.rs", "pub const L: &str = concat!(\"zor\", \"bul\", \"on\");\n", None),
    "concat-lines": ("check/run.py", "LABEL = (\"ZOR\"\n         \"BULON\")\n", None),
    "concat-continued": ("check/run.py", "LABEL = \"zor\\\nbulon\"\n", None),
    "concat-home": ("check/run.py", "BOX = \"homebox3\" + \"7\"\n", None),
    "encoded-base64": ("check/run.py", "B = \"" + base64.b64encode(b"x" + PERSON.capitalize().encode() + b" wallet").decode() + "\"\n", None),
    "encoded-hex": ("check/run.py", "H = \"" + PERSON.encode().hex() + "\"\n", None),
}
RULE = {"ip-assign": "ip", "ip-zero": "ip", "runner-expr": "runner", "runner-group": "runner", "settings": "path", "compressed": "binary", "workflow-run": "workflow-event", "concat-rust": "concat", "concat-lines": "concat",
        "concat-continued": "concat", "concat-home": "concat", "encoded-base64": "encoded", "encoded-hex": "encoded"}
KIND = {"ip-assign": "ip", "ip-zero": "ip", "runner-expr": "runner", "runner-group": "runner", "concat": "person", "concat-rust": "person", "concat-lines": "person", "concat-continued": "person", "concat-home": "home",
        "encoded-base64": "person", "encoded-hex": "person", "settings": "path", "names": "person", "compressed": "binary", "decode": "account", "joined": "account",
        "key-split": "key", "key-hex": "key", "key-bytes": "key", "key-block": "key", "key-extended": "key", "key-wif": "key",
        "key-mnemonic": "key", "private-host": "host", "workflow-run": "workflow-event"}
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


def wrapper_bin(tmp, name, binary, body):
    d = tmp / f"wrap-{name}"
    d.mkdir()
    tool = d / Path(binary).name
    tool.write_text(f"#!/bin/sh\n{body}\nexec {shlex.quote(binary)} \"$@\"\n")
    tool.chmod(0o755)
    return d


def write(root, files):
    for rel, text in files.items():
        p = root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(text, bytes):
            p.write_bytes(text)
        else:
            p.write_text(text)


def export_repo(tmp, name, extra=None, gen=GEN):
    repo = tmp / name
    repo.mkdir()
    git(repo, "init", "-q")
    files = {**CLEAN, "check/repodocs.py": gen, "deploy/private.sh": "true\n", "deploy/private@.service": "true\n",
             "export/public-paths.txt": public_paths(), "export/private-paths.txt": "", "export/overlay/.gitkeep": "",
             "export/overlay/SETTINGS.md": "# operator only\n", **{f"export/overlay/{k}": v for k, v in OVERLAY.items()}, **(extra or {})}
    files["export/private-paths.txt"] = private_paths(files)
    write(repo, files)
    (repo / "check/run.py").chmod(0o755)
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "-m", "c")
    return repo


def export_cases(tmp):
    tool = str(HERE / "export.sh")
    repo = export_repo(tmp, "repo")
    head = git(repo, "rev-parse", "HEAD")
    a, b = run(["bash", tool, head, str(tmp / "a")], repo), run(["bash", tool, head, str(tmp / "b")], repo)
    files = sorted(str(p.relative_to(tmp / "a")) for p in (tmp / "a").rglob("*") if p.is_file()) if (tmp / "a").is_dir() else []
    want = sorted([*CLEAN, "check/repodocs.py", *OVERLAY])
    claim("E1 export writes the allowlist and the overlay without SETTINGS.md, nothing else", a.returncode == 0 and files == want, f"exit {a.returncode} {a.stderr} files {files}")
    claim("E2 the same commit gives the same tree hash", a.returncode == 0 and a.stdout.split() == b.stdout.split() and len(a.stdout.split()) == 1 and len(a.stdout.split()[0]) == 40, f"{a.stdout!r} vs {b.stdout!r}")
    claim("E3 modes survive", a.returncode == 0 and os.access(tmp / "a" / "check/run.py", os.X_OK), "check/run.py lost its execute bit")
    rel = run(["bash", tool, head, "rel-out"], repo)
    rel_dir = repo / "rel-out"
    rel_files = sorted(str(p.relative_to(rel_dir)) for p in rel_dir.rglob("*") if p.is_file()) if rel_dir.is_dir() else []
    claim("E21 a relative output path exports the same tree as an absolute one",
          rel.returncode == 0 and rel_files == want and rel.stdout.split() == a.stdout.split(),
          f"exit {rel.returncode} {rel.stderr} files {rel_files[:5]}")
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
    readme = (tmp / "a" / "README.md").read_text() if (tmp / "a" / "README.md").is_file() else ""
    claim("E7 export runs repodocs gen in the exported tree and keeps none of its build output", readme == "# Engine\ngenerated\n" and not (tmp / "a" / "target").exists(), f"README {readme!r}")
    write(repo, {"export/public-paths.txt": public_paths(["crates/gone.rs"])})
    git(repo, "commit", "-qam", "d")
    r = run(["bash", tool, git(repo, "rev-parse", "HEAD"), str(tmp / "d")], repo)
    claim("E6 an allowlisted path missing from the commit fails", r.returncode != 0 and "crates/gone.rs" in r.stderr, f"exit {r.returncode} {r.stderr}")
    link = export_repo(tmp, "link")
    (link / "crates/a/link.rs").symlink_to("lib.rs")
    write(link, {"export/public-paths.txt": public_paths(["crates/a/link.rs"])})
    git(link, "add", "-A")
    git(link, "commit", "-qm", "link")
    r = run(["bash", tool, git(link, "rev-parse", "HEAD"), str(tmp / "e")], link)
    claim("E8 an allowlisted symlink is refused", r.returncode != 0 and "crates/a/link.rs" in r.stderr, f"exit {r.returncode} {r.stderr}")
    sub = export_repo(tmp, "sub")
    git(sub, "update-index", "--add", "--cacheinfo", f"160000,{git(sub, 'rev-parse', 'HEAD')},crates/vendored")
    write(sub, {"export/public-paths.txt": public_paths(["crates/vendored"])})
    git(sub, "add", "export/public-paths.txt")
    git(sub, "commit", "-qm", "gitlink")
    r = run(["bash", tool, git(sub, "rev-parse", "HEAD"), str(tmp / "f")], sub)
    claim("E9 an allowlisted gitlink is refused", r.returncode != 0 and "crates/vendored" in r.stderr, f"exit {r.returncode} {r.stderr}")
    extra = export_repo(tmp, "extra", gen=GEN + "(root / \"check\" / \"generated.txt\").write_text(\"x\\n\")\n")
    r = run(["bash", tool, git(extra, "rev-parse", "HEAD"), str(tmp / "g")], extra)
    claim("E10 a file the generator leaves that is neither allowlisted nor overlay is refused", r.returncode != 0 and "check/generated.txt" in r.stderr, f"exit {r.returncode} {r.stderr}")
    ovl = export_repo(tmp, "ovl", extra={"export/overlay/link.md": "x\n"})
    os.remove(ovl / "export/overlay/link.md")
    (ovl / "export/overlay/link.md").symlink_to("README.md")
    git(ovl, "add", "-A")
    git(ovl, "commit", "-qm", "overlay link")
    r = run(["bash", tool, git(ovl, "rev-parse", "HEAD"), str(tmp / "h")], ovl)
    claim("E11 a symlink in the overlay is refused", r.returncode != 0 and "link.md" in r.stderr, f"exit {r.returncode} {r.stderr}")
    closed = export_repo(tmp, "closed")
    write(closed, {"sts/unclassed.txt": "x\n"})
    git(closed, "add", "-A")
    git(closed, "commit", "-qm", "unclassed")
    r = run(["bash", tool, git(closed, "rev-parse", "HEAD"), str(tmp / "i")], closed)
    claim("E14 a tracked path in neither path list is refused", r.returncode != 0 and "sts/unclassed.txt" in r.stderr, f"exit {r.returncode} {r.stderr}")
    both = export_repo(tmp, "both")
    lines = (both / "export/private-paths.txt").read_text().splitlines() + ["Cargo.toml"]
    (both / "export/private-paths.txt").write_text("".join(f"{p}\n" for p in sorted(lines)))
    git(both, "commit", "-qam", "both lists")
    r = run(["bash", tool, git(both, "rev-parse", "HEAD"), str(tmp / "j")], both)
    claim("E15 a path in both path lists is refused", r.returncode != 0 and "Cargo.toml" in r.stderr and "both" in r.stderr, f"exit {r.returncode} {r.stderr}")
    nolist = export_repo(tmp, "nolist")
    (nolist / "export/private-paths.txt").unlink()
    git(nolist, "commit", "-qam", "no private list")
    r = run(["bash", tool, git(nolist, "rev-parse", "HEAD"), str(tmp / "k")], nolist)
    claim("E16 a commit with no private path list is refused", r.returncode != 0 and "private-paths.txt" in r.stderr, f"exit {r.returncode} {r.stderr}")
    failgen = export_repo(tmp, "failgen", gen="import sys\nsys.exit(1)\n")
    failhead = git(failgen, "rev-parse", "HEAD")
    new_out = tmp / "failgen-new"
    old_out = tmp / "failgen-old"
    old_out.mkdir()
    r1 = run(["bash", tool, failhead, str(new_out)], failgen)
    r2 = run(["bash", tool, failhead, str(old_out)], failgen)
    fresh_left = sorted(p.name for p in new_out.iterdir()) if new_out.is_dir() else []
    old_left = sorted(p.name for p in old_out.iterdir()) if old_out.is_dir() else []
    claim("E17 a failed repodocs gen leaves no exported files in a new or an existing empty output directory",
          r1.returncode != 0 and r2.returncode != 0 and not fresh_left and old_out.is_dir() and not old_left,
          f"exit {r1.returncode}/{r2.returncode} new {fresh_left[:5]} old {old_left[:5]}")
    real_python = shutil.which("python3")
    foreign_out = tmp / "foreign-out"
    foreign_out.mkdir()
    foreign = foreign_out / "keep.txt"
    w = wrapper_bin(tmp, "foreign-python", real_python, f"printf 'keep\\n' > {shlex.quote(str(foreign))}")
    r = run(["bash", tool, failhead, str(foreign_out)], failgen, env={**os.environ, "PATH": f"{w}:{os.environ['PATH']}"})
    left = sorted(p.name for p in foreign_out.iterdir()) if foreign_out.is_dir() else []
    claim("E18 a failed export keeps a file another process wrote into the output directory",
          r.returncode != 0 and foreign.is_file() and foreign.read_text() == "keep\n" and left == ["keep.txt"],
          f"exit {r.returncode} {r.stderr} left {left}")
    rep_out = tmp / "rep-out"
    rep_out.mkdir()
    rep_old = tmp / "rep-out-old"
    body = (f"mv {shlex.quote(str(rep_out))} {shlex.quote(str(rep_old))}\n"
            f"mkdir {shlex.quote(str(rep_out))}\n"
            f"printf 'keep\\n' > {shlex.quote(str(rep_out / 'keep.txt'))}")
    w = wrapper_bin(tmp, "replace-python", real_python, body)
    r = run(["bash", tool, failhead, str(rep_out)], failgen, env={**os.environ, "PATH": f"{w}:{os.environ['PATH']}"})
    kept = rep_out / "keep.txt"
    claim("E19 a failed export whose existing output directory was replaced leaves the replacement untouched",
          r.returncode != 0 and kept.is_file() and kept.read_text() == "keep\n",
          f"exit {r.returncode} {r.stderr} left {sorted(p.name for p in rep_out.iterdir()) if rep_out.is_dir() else 'gone'}")
    new_rep = tmp / "new-rep-out"
    new_old = tmp / "new-rep-out-old"
    body = (f"mv {shlex.quote(str(new_rep))} {shlex.quote(str(new_old))}\n"
            f"mkdir {shlex.quote(str(new_rep))}\n"
            f"printf 'keep\\n' > {shlex.quote(str(new_rep / 'keep.txt'))}")
    w = wrapper_bin(tmp, "replace-new-python", real_python, body)
    r = run(["bash", tool, failhead, str(new_rep)], failgen, env={**os.environ, "PATH": f"{w}:{os.environ['PATH']}"})
    kept = new_rep / "keep.txt"
    claim("E20 a failed export whose newly created output directory was replaced leaves the replacement untouched",
          r.returncode != 0 and kept.is_file() and kept.read_text() == "keep\n",
          f"exit {r.returncode} {r.stderr} left {sorted(p.name for p in new_rep.iterdir()) if new_rep.is_dir() else 'gone'}")
    race_out = tmp / "race-out"
    race_readme = race_out / "README.md"
    body = f"if [ ! -e {shlex.quote(str(race_readme))} ]; then printf 'keep\\n' > {shlex.quote(str(race_readme))}; fi"
    w = wrapper_bin(tmp, "race-mv", shutil.which("mv"), body)
    r = run(["bash", tool, head, str(race_out)], repo, env={**os.environ, "PATH": f"{w}:{os.environ['PATH']}"})
    left = sorted(p.name for p in race_out.iterdir()) if race_out.is_dir() else []
    got = race_readme.read_text() if race_readme.is_file() else "gone"
    claim("E22 a file another process creates in the output directory at publication is kept and the export fails",
          r.returncode != 0 and race_readme.is_file() and got == "keep\n" and left == ["README.md"],
          f"exit {r.returncode} {r.stderr} left {left} readme {got!r}")


def stamps(root):
    return sorted((str(p.relative_to(root)), oct(p.stat().st_mode & 0o777), int(p.stat().st_mtime)) for p in [root, *root.rglob("*")])


def determinism_cases(tmp):
    repo = export_repo(tmp, "stamps", extra={"export/overlay/docs/extra.md": "x\n"})
    head = git(repo, "rev-parse", "HEAD")
    when = int(git(repo, "show", "-s", "--format=%ct", head))
    tool = HERE / "export.sh"
    off = tmp / "export-off.sh"
    source = tool.read_text()
    if source.count('normalise "$stage"\n') != 1:
        sys.exit("FAIL export.sh has no single normalise \"$stage\" line to switch off")
    off.write_text(source.replace('normalise "$stage"\n', ":\n"))
    for name, script in (("on", tool), ("off", off)):
        out = tmp / f"stamps-{name}"
        os.umask(0o002)
        r = run(["bash", str(script), head, str(out)], repo)
        os.umask(0o022)
        seen = stamps(out) if out.is_dir() else []
        modes = {m for _, m, _ in seen}
        times = {t for _, _, t in seen}
        ok = r.returncode == 0 and modes <= {"0o644", "0o755"} and times == {when}
        if name == "on":
            claim("E12 every exported file and directory has mode 644 or 755 and the commit's time", ok, f"exit {r.returncode} {r.stderr} modes {modes} times {sorted(times)[:3]} want {when}")
            claim("E13 export.sh names the git tree hash as the one to compare", "git tree hash" in r.stderr and r.stdout.strip() in r.stderr, r.stderr[-300:])
        else:
            claim("E12 without the normalisation the modes or times differ", r.returncode == 0 and not ok, f"exit {r.returncode} modes {modes} times {len(times)}")


def gate_dir(root, config=None, off=None):
    g = root / "export"
    for rel, text in OVERLAY.items():
        p = g / "overlay" / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text)
    for name in ("gate.sh", "bip39-english.txt"):
        shutil.copy(HERE / name, g / name)
    source = (HERE / "gate.py").read_text()
    if off:
        if source.count("OFF = set()\n") != 1:
            sys.exit("FAIL gate.py has no single OFF = set() line to switch a rule off with")
        source = source.replace("OFF = set()\n", f"OFF = {{{off!r}}}\n")
    (g / "gate.py").write_text(source)
    write(g, config or CONFIG)
    return g


def gate(tmp, name, tree_files, config=None, off=None, extra_dirs=()):
    tree = tmp / f"t-{name}-{off or 'on'}"
    tree.mkdir(parents=True, exist_ok=True)
    write(tree, tree_files)
    for d in extra_dirs:
        (tree / d).mkdir(parents=True, exist_ok=True)
    g = gate_dir(tmp / f"g-{name}-{off or 'on'}", config, off)
    return run(["bash", str(g / "gate.sh"), str(tree)], tmp)


def planted(name):
    rel, content, how = PLANTS[name]
    files = {**CLEAN, **OVERLAY, "check/repodocs.py": GEN}
    if how == "replace" or isinstance(content, bytes) or rel not in files:
        files[rel] = content
    else:
        files[rel] = files[rel] + content
    config = dict(CONFIG)
    if how == "allow":
        config["public-paths.txt"] = public_paths([rel])
    return files, config


def gate_cases(tmp):
    clean = {**CLEAN, **OVERLAY, "check/repodocs.py": GEN}
    r = gate(tmp, "clean", clean)
    claim("G0 a clean tree passes", r.returncode == 0, f"exit {r.returncode}\n{r.stdout}{r.stderr}")
    for name, (rel, content, _) in PLANTS.items():
        files, config = planted(name)
        rule, kind = RULE.get(name, name), KIND.get(name, name)
        r = gate(tmp, name, files, config)
        named = any(f" {kind} " in f" {row} " for row in r.stdout.splitlines() if rel.split("/")[0] in row)
        value = content.split('"')[1] if isinstance(content, str) and '"' in content else ""
        shown = len(value) > 4 and value in r.stdout + r.stderr
        claim(f"G-{name} fails and names {kind} at {rel}", r.returncode != 0 and named and not shown, f"exit {r.returncode}, value shown {shown}\n{r.stdout}{r.stderr}")
        r = gate(tmp, name, files, config, off=rule)
        claim(f"G-{name} passes with only the {rule} rule switched off", r.returncode == 0, f"exit {r.returncode}\n{r.stdout}{r.stderr}")
    r = gate(tmp, "dir", clean, extra_dirs=["crates/empty"])
    claim("G-dir a directory with no allowed file fails", r.returncode != 0 and "crates/empty:0 dir " in r.stdout, f"exit {r.returncode}\n{r.stdout}{r.stderr}")
    r = gate(tmp, "dir", clean, off="dir", extra_dirs=["crates/empty"])
    claim("G-dir passes with only the dir rule switched off", r.returncode == 0, f"exit {r.returncode}\n{r.stdout}{r.stderr}")
    for name, field in (("policy-terms", "narrative-terms.txt"), ("policy-patterns", "private-patterns.txt")):
        config = {**CONFIG, field: ""}
        r = gate(tmp, name, clean, config)
        claim(f"G-{name} an empty {field} fails", r.returncode != 0 and " policy " in f" {r.stdout} ", f"exit {r.returncode}\n{r.stdout}{r.stderr}")
        r = gate(tmp, name, clean, config, off="policy")
        claim(f"G-{name} passes with only the policy rule switched off", r.returncode == 0, f"exit {r.returncode}\n{r.stdout}{r.stderr}")
    bare = {**CONFIG, "public-identifiers.txt": ""}
    r = gate(tmp, "tree", {}, bare)
    claim("G-tree an empty tree fails", r.returncode != 0 and " tree " in f" {r.stdout} ", f"exit {r.returncode}\n{r.stdout}{r.stderr}")
    r = gate(tmp, "tree", {}, bare, off="tree")
    claim("G-tree passes with only the tree rule switched off", r.returncode == 0, f"exit {r.returncode}\n{r.stdout}{r.stderr}")
    occurrence_cases(tmp, clean)
    bin_dir = tmp / "gate-bin"
    bin_dir.mkdir()
    for name in ("bash", "dirname", "readlink"):
        (bin_dir / name).symlink_to(shutil.which(name))
    (bin_dir / "python3").write_text(f"#!/bin/sh\nexec {shlex.quote(sys.executable)} \"$@\"\n")
    (bin_dir / "python3").chmod(0o755)
    g = gate_dir(tmp / "g-tool")
    tree = tmp / "t-tool"
    write(tree, clean)
    r = run(["bash", str(g / "gate.sh"), str(tree)], tmp, env={"PATH": str(bin_dir)})
    claim("G-tool no gitleaks on PATH fails hard", r.returncode != 0 and "gitleaks" in r.stderr, f"exit {r.returncode} {r.stderr}")


def occurrence_cases(tmp, clean):
    moved = {**clean, "check/run.py": "\n" + clean["check/run.py"]}
    r = gate(tmp, "moved", moved)
    claim("X1 a reviewed host on another line is a new hit, and its old entry is stale", r.returncode != 0 and "check/run.py:2 host " in r.stdout and "stale" in r.stdout, f"exit {r.returncode}\n{r.stdout}")
    twice = {**clean, "check/run.py": clean["check/run.py"].replace("serde\"\n", "serde\"; MIRROR = \"https://crates.io/x\"\n", 1)}
    r = gate(tmp, "twice", twice)
    claim("X2 one entry clears one occurrence: a second on the same line fails", r.returncode != 0 and "check/run.py:1 host " in r.stdout, f"exit {r.returncode}\n{r.stdout}")
    files, _ = planted("gitleaks")
    first = gate(tmp, "leak-a", files)
    row = [x for x in first.stdout.splitlines() if " gitleaks " in f" {x} "]
    entry = ""
    if row:
        where, _, _, fp = row[0].split()
        rel, line = where.rsplit(":", 1)
        entry = f"gitleaks\t{rel}\t{line}\t{fp}\ta reviewed stand-in token\n"
    config = {**CONFIG, "fixtures-reviewed.txt": entry}
    r = gate(tmp, "leak-a-reviewed", files, config)
    claim("X3 a reviewed gitleaks occurrence passes", bool(entry) and r.returncode == 0, f"exit {r.returncode}\n{r.stdout}")
    other = {**files, "check/run.py": files["check/run.py"].replace(TOKEN_A, TOKEN_B)}
    r = gate(tmp, "leak-b", other, config)
    claim("X4 another secret on the reviewed line fails", r.returncode != 0 and " gitleaks " in f" {r.stdout} ", f"exit {r.returncode}\n{r.stdout}")


NOREPLY = "6424678+rahulgurjar@users.noreply.github.com"


def commit_tool(tmp, name, off=None):
    g = gate_dir(tmp / f"cc-{name}", off=None if off == "refs" else off)
    source = (HERE / "commit-check.sh").read_text()
    if off == "refs":
        if source.count("only_main\n") != 1:
            sys.exit("FAIL commit-check.sh has no single only_main line to switch off")
        source = source.replace("only_main\n", ":\n")
    (g / "commit-check.sh").write_text(source)
    return str(g / "commit-check.sh")


def commit_cases(tmp):
    base = {"GIT_AUTHOR_NAME": "rahulgurjar", "GIT_AUTHOR_EMAIL": NOREPLY, "GIT_COMMITTER_NAME": "rahulgurjar", "GIT_COMMITTER_EMAIL": NOREPLY}
    cases = {
        "C0 a fresh commit by the no-reply identity passes": ({}, "The engine, first public commit", False, True, None, None),
        "C1 a personal author address fails": ({"GIT_AUTHOR_EMAIL": "someone@mailhost.com"}, "x", False, False, None, None),
        "C2 a personal committer name fails": ({"GIT_COMMITTER_NAME": "Some Person"}, "x", False, False, None, None),
        "C3 a session trailer fails": ({}, "x\n\nClaude-Session: https://claude.ai/code/session_x", False, False, None, None),
        "C4 a co-author with a personal address fails": ({}, "x\n\nCo-Authored-By: Some One <someone@mailhost.com>", False, False, None, None),
        "C5 a commit with a parent fails": ({}, "x", True, False, None, None),
        "C6 a tree other than the export's fails": ({}, "x", False, False, None, None),
        "C7 a configured name in the message fails": ({}, f"With thanks to {PERSON.capitalize()}", False, False, None, "person"),
        "C8 a personal address in the message fails": ({}, "Questions to someone@mailhost.com", False, False, None, "email"),
        "C9 a tag beside main fails": ({}, "x", False, False, ["tag", "v1"], "refs"),
        "C10 a second branch beside main fails": ({}, "x", False, False, ["branch", "other"], "refs"),
    }
    for name, (env_over, message, parent, ok, ref, rule) in cases.items():
        repo = tmp / f"pub-{name.split()[0]}"
        repo.mkdir()
        git(repo, "init", "-q", "-b", "main")
        env = {**os.environ, **base, **env_over}
        if parent:
            write(repo, {"old.txt": "old\n"})
            git(repo, "add", "-A")
            subprocess.run(["git", "commit", "-q", "-m", "old"], cwd=repo, env=env, check=True)
        write(repo, {"crates/a/src/lib.rs": CLEAN["crates/a/src/lib.rs"]})
        git(repo, "add", "-A")
        subprocess.run(["git", "commit", "-q", "-m", message], cwd=repo, env=env, check=True)
        if ref:
            git(repo, *ref)
        tree = git(repo, "rev-parse", "HEAD^{tree}")
        want = "0" * 40 if name.startswith("C6") else tree
        r = run(["bash", commit_tool(tmp, name.split()[0]), str(repo), want], tmp)
        claim(name, (r.returncode == 0) == ok and (ok or "FAIL" in r.stdout + r.stderr), f"exit {r.returncode} {r.stdout}{r.stderr}")
        if rule:
            r = run(["bash", commit_tool(tmp, name.split()[0] + "-off", off=rule), str(repo), want], tmp)
            claim(f"{name.split()[0]} passes with only the {rule} rule switched off", r.returncode == 0, f"exit {r.returncode} {r.stdout}{r.stderr}")

def main():
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        commit_cases(tmp)
        export_cases(tmp)
        determinism_cases(tmp)
        gate_cases(tmp)
    if failures:
        sys.exit(f"FAIL {len(failures)} export and gate cases failed")
    print("PASS export and gate selftest")


main()
