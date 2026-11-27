import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import daily_audit

ROOT = Path(__file__).resolve().parent.parent
FUZZ = ROOT / "fuzz"
REGRESSIONS = FUZZ / "regressions"
NIGHTLY = "nightly-2026-08-04"
CARGO_FUZZ = "0.13.2"
SMOKE_RUNS = {"record_line": 20000, "segment_bytes": 5000, "chain_replay": 500}
TARGETS = list(SMOKE_RUNS)
DICTIONARY_TARGETS = ("record_line", "segment_bytes")
LIMITS = ["-timeout=10", "-rss_limit_mb=2048", "-malloc_limit_mb=512"]
TIME_BOX = 14400
FORKS = 4
TMIN_RUNS = 20000
TMIN_SECONDS = 600
PREFIX = "fuzz journal: "
RUN_KEY = "fuzz-run-failed"
KINDS = ("crash", "timeout", "oom", "leak", "slow-unit")
HEX40 = re.compile(r"[0-9a-f]{40}")
SIG = re.compile(r"[0-9a-f]{12}")
KIND = re.compile(r"[a-z-]{1,40}")
RUN_ID = re.compile(r"[0-9]{1,20}")
FAILURE = re.compile(r"[A-Za-z0-9_ ().,:/=-]{1,300}")
FRAME = re.compile(r"^\s*#\d+ 0x[0-9a-f]+ in (\S+)")
PANIC = re.compile(r"panicked at (\S+?):\d+:\d+")
LIBFUZZER = re.compile(r"ERROR: libFuzzer: ([a-z-]+)")
LIBFUZZER_KINDS = {"out-of-memory": "oom", "timeout": "timeout", "malloc-limit": "oom"}
HASH_SUFFIX = re.compile(r"::h[0-9a-f]{16}$")
OURS = tuple(f"{p}{c}::" for c in ("fbx_journal", "fbx_journal_fuzz", "record_line", "segment_bytes", "chain_replay") for p in ("", "<"))
SANITIZER = re.compile(r"ERROR: (?:AddressSanitizer|LeakSanitizer): ([a-z][a-z -]*[a-z])")
SANITIZER_KINDS = {"out of memory": "oom", "allocation-size-too-big": "oom", "requested allocation size exceeds maximum supported size": "oom"}
RUST_FRAME = re.compile(r"^\s*\d+: (\S+)$")


class Hard(daily_audit.Hard):
    pass


def cargo(args, **kw):
    try:
        return subprocess.run(["cargo", f"+{NIGHTLY}", *args], cwd=ROOT, **kw)
    except OSError as e:
        raise Hard(f"cargo {' '.join(args)} could not start: {e}") from e


def fuzz_args(sub, target, *rest):
    return ["fuzz", sub, "--fuzz-dir", "fuzz", "--target-dir", "fuzz/target", target, *rest]


def dictionary(target, seeds):
    return [f"-dict={seeds / 'journal.dict'}"] if target in DICTIONARY_TARGETS else []


def need_tools():
    if shutil.which("addr2line") is None:
        raise Hard("addr2line is required: AddressSanitizer names a crash's functions through it")
    r = cargo(["fuzz", "--version"], capture_output=True, text=True)
    got = r.stdout.strip()
    if r.returncode != 0 or got != f"cargo-fuzz {CARGO_FUZZ}":
        raise Hard(f"cargo +{NIGHTLY} fuzz --version gave {got!r} (exit {r.returncode}), not cargo-fuzz {CARGO_FUZZ}")


def build_and_seed(seeds):
    r = cargo(["fuzz", "build", "--fuzz-dir", "fuzz", "--target-dir", "fuzz/target"])
    if r.returncode != 0:
        raise Hard(f"the fuzz targets did not build (exit {r.returncode})")
    r = cargo(["run", "--locked", "--release", "--manifest-path", "fuzz/Cargo.toml", "--target-dir", "fuzz/target", "--bin", "seed_corpus", "--", str(seeds)])
    if r.returncode != 0:
        raise Hard(f"the seed corpus was not written (exit {r.returncode})")
    for target in TARGETS:
        if not any((seeds / target).glob("*")):
            raise Hard(f"the seed corpus for {target} is empty")
    if not (seeds / "journal.dict").is_file():
        raise Hard("the seed corpus has no dictionary")


def smoke():
    need_tools()
    with tempfile.TemporaryDirectory(prefix="fuzz-smoke-") as tmp:
        tmp = Path(tmp)
        build_and_seed(tmp / "seeds")
        for target in TARGETS:
            found = sorted(p for p in (REGRESSIONS / target).glob("*") if p.is_file())
            if found:
                r = cargo(fuzz_args("run", target, *map(str, found), "--", *LIMITS))
                if r.returncode != 0:
                    raise Hard(f"{target} fails on a committed regression input (exit {r.returncode})")
            print(f"PASS {target}: {len(found)} regression input(s) replayed")
        for target, runs in SMOKE_RUNS.items():
            corpus = tmp / "corpus" / target
            art = tmp / "artifacts" / target
            corpus.mkdir(parents=True)
            art.mkdir(parents=True)
            r = cargo(fuzz_args("run", target, str(corpus), str(tmp / "seeds" / target), "--", "-seed=1", f"-runs={runs}", *LIMITS, *dictionary(target, tmp / "seeds"), f"-artifact_prefix={art}/"))
            if r.returncode != 0:
                raise Hard(f"{target} failed its {runs} seeded runs (exit {r.returncode}); input in {sorted(art.glob('*'))}")
            print(f"PASS {target}: {runs} runs from seed 1, no crash, hang or limit")
    print("PASS: the journal fuzz smoke")
    return 0


def panic_site(report):
    m = PANIC.search(report)
    if not m:
        return None
    path = m.group(1)
    for root in ("/crates/", "/fuzz/"):
        if root in path:
            return root.strip("/") + "/" + path.rsplit(root, 1)[1]
    return path


def signature(kind, report):
    names = []
    for line in report.splitlines():
        m = FRAME.match(line) or RUST_FRAME.match(line)
        if m and m.group(1).startswith(OURS):
            name = HASH_SUFFIX.sub("", m.group(1))
            if not names or names[-1] != name:
                names.append(name)
    site = panic_site(report)
    fuzzer = LIBFUZZER.search(report)
    san = SANITIZER.search(report)
    if site:
        kind = "panic"
    elif fuzzer and fuzzer.group(1) in LIBFUZZER_KINDS:
        kind = LIBFUZZER_KINDS[fuzzer.group(1)]
    elif san:
        kind = SANITIZER_KINDS.get(san.group(1), san.group(1).replace(" ", "-"))
    text = "\n".join([kind, site or "", *names[:8]])
    return kind, hashlib.sha256(text.encode()).hexdigest()[:12]


def symbolized():
    env = dict(os.environ)
    env["RUST_BACKTRACE"] = "1"
    env["ASAN_OPTIONS"] = f"symbolize=1:external_symbolizer_path={shutil.which('addr2line')}"
    return env


def artifact_kind(path):
    for kind in KINDS:
        if path.name.startswith(kind + "-"):
            return kind
    return None


def need_home():
    home = os.environ.get("FBX_FUZZ_HOME", "")
    if not home:
        raise Hard("FBX_FUZZ_HOME is required: the corpus lives on the runner's data disk")
    home = Path(home)
    if not home.is_dir() or not os.access(home, os.W_OK):
        raise Hard(f"FBX_FUZZ_HOME {home} is not an existing writable directory")
    return home


def run(out):
    daily_audit.need_main()
    commit = daily_audit.checked(HEX40, daily_audit.need_env("GITHUB_SHA"), "commit")
    run_id = daily_audit.checked(RUN_ID, daily_audit.need_env("GITHUB_RUN_ID"), "run id")
    attempt = daily_audit.checked(RUN_ID, daily_audit.need_env("GITHUB_RUN_ATTEMPT"), "run attempt")
    stamp = f"{commit}-{run_id}-{attempt}"
    home = need_home()
    need_tools()
    seeds = home / "journal" / "seeds" / stamp
    shutil.rmtree(seeds, ignore_errors=True)
    build_and_seed(seeds)
    procs = {}
    for target in TARGETS:
        base = home / "journal" / target
        corpus = base / "corpus"
        crashes = base / "crashes" / stamp
        if crashes.exists():
            raise Hard(f"{crashes} exists already: each run keeps its own crashes")
        corpus.mkdir(parents=True, exist_ok=True)
        (crashes / "work").mkdir(parents=True)
        log = open(crashes / "work" / "fuzz.log", "w")
        try:
            p = subprocess.Popen(["cargo", f"+{NIGHTLY}", *fuzz_args("run", target, str(corpus), str(seeds / target), "--", f"-fork={FORKS}", "-ignore_crashes=1", "-ignore_timeouts=1", "-ignore_ooms=1", f"-max_total_time={TIME_BOX}", *LIMITS, *dictionary(target, seeds), f"-artifact_prefix={crashes}/")], cwd=ROOT, stdout=log, stderr=subprocess.STDOUT)
        except OSError as e:
            raise Hard(f"cargo fuzz run {target} could not start: {e}") from e
        procs[target] = (p, crashes, log)
    crashes_found = []
    failed = []
    for target, (p, crashes, log) in procs.items():
        code = p.wait()
        log.close()
        found = sorted(a for a in crashes.iterdir() if a.is_file() and artifact_kind(a))
        if code != 0 and not found:
            failed.append(f"{target} (exit {code})")
        r = cargo(fuzz_args("cmin", target, str(home / "journal" / target / "corpus"), "--", *LIMITS), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if r.returncode != 0:
            failed.append(f"{target} corpus minimisation (exit {r.returncode})")
        for artifact in found:
            small = crashes / "work" / f"minimized-{artifact.name}"
            replay_input = artifact
            if artifact_kind(artifact) != "timeout":
                tmin = cargo(fuzz_args("tmin", target, str(artifact), "-r", str(TMIN_RUNS), "--", *LIMITS, f"-max_total_time={TMIN_SECONDS}", f"-exact_artifact_path={small}"), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                if tmin.returncode == 0 and small.is_file():
                    replay_input = small
            replay = cargo(fuzz_args("run", target, str(replay_input), "--", *LIMITS), capture_output=True, text=True, errors="replace", env=symbolized())
            (crashes / "work" / f"{artifact.name}.replay.log").write_text(replay.stdout + replay.stderr)
            kind, sig = signature(artifact_kind(artifact), replay.stdout + replay.stderr)
            crashes_found.append({
                "target": target,
                "kind": kind,
                "signature": sig,
                "input": str(artifact),
                "minimised": str(small) if replay_input == small else None,
                "reproduced": replay.returncode != 0,
            })
    outcome = {"commit": commit, "toolchain": NIGHTLY, "cargo_fuzz": CARGO_FUZZ, "crashes": crashes_found, "failures": failed}
    Path(out).write_text(json.dumps(outcome, sort_keys=True))
    return outcome


def checked_path(value, what):
    if value is None:
        return None
    if not isinstance(value, str) or not re.fullmatch(r"/[A-Za-z0-9_./-]{1,400}", value) or ".." in value:
        raise Hard(f"{what} {value!r} is not a path this run writes")
    return value


def load_outcome(text):
    try:
        o = json.loads(text)
        crashes = []
        for c in o["crashes"]:
            if c["target"] not in TARGETS:
                raise Hard(f"target {c['target']!r} is not one this run fuzzes")
            if not isinstance(c["reproduced"], bool):
                raise Hard("reproduced is not true or false")
            crashes.append({
                "target": c["target"],
                "kind": daily_audit.checked(KIND, c["kind"], "kind"),
                "signature": daily_audit.checked(SIG, c["signature"], "signature"),
                "input": checked_path(c["input"], "input"),
                "minimised": checked_path(c["minimised"], "minimised input"),
                "reproduced": c["reproduced"],
            })
        return {
            "commit": daily_audit.checked(HEX40, o["commit"], "commit"),
            "toolchain": daily_audit.checked(re.compile(re.escape(NIGHTLY)), o["toolchain"], "toolchain"),
            "cargo_fuzz": daily_audit.checked(re.compile(re.escape(CARGO_FUZZ)), o["cargo_fuzz"], "cargo-fuzz version"),
            "crashes": crashes,
            "failures": [daily_audit.checked(FAILURE, f, "failure line") for f in o["failures"]],
        }
    except (ValueError, KeyError, TypeError, AttributeError) as e:
        raise Hard(f"the outcome is not one this run wrote ({type(e).__name__})") from e


def verdict(path):
    o = load_outcome(Path(path).read_text())
    for c in o["crashes"]:
        print(f"FAIL {c['target']} {c['kind']} {c['signature']}: {c['minimised'] or c['input']}")
    for f in o["failures"]:
        print(f"FAIL did not finish: {f}")
    if o["crashes"] or o["failures"]:
        return 1
    print(f"PASS: no crash in {', '.join(TARGETS)} at {o['commit']}")
    return 0


def key(c):
    return f"{c['target']} {c['kind']} {c['signature']}"


def body(o, c, run_url):
    stored = c["minimised"] or c["input"]
    lines = [
        f"The journal fuzzer found a {c['kind']} in `{c['target']}` on the default branch.",
        "",
        f"- Commit: {o['commit']}",
        f"- Toolchain: {o['toolchain']}, cargo-fuzz {o['cargo_fuzz']}",
        f"- Target: {c['target']}",
        f"- Kind: {c['kind']}",
        f"- Stack signature: {c['signature']}",
        f"- Input on the runner: {c['input']}",
    ]
    if c["minimised"]:
        lines.append(f"- Minimised input on the runner: {c['minimised']}")
    if not c["reproduced"]:
        lines.append("- Not reproduced: a replay of the stored input did not fail; this still counts as a failure (ruling 8)")
    lines += [
        f"- Run: {run_url}",
        f"- Reproduce: `git checkout {o['commit']}`, copy the input from the runner, then `cargo +{o['toolchain']} fuzz run --fuzz-dir fuzz {c['target']} {stored}`",
    ]
    return "\n".join(lines)


def file():
    daily_audit.need_main()
    gh = daily_audit.GitHub()
    run_url = f"{daily_audit.need_env('GITHUB_SERVER_URL').rstrip('/')}/{gh.repo}/actions/runs/{daily_audit.need_env('GITHUB_RUN_ID')}"
    text = os.environ.get("FBX_FUZZ_OUTCOME", "")
    reports = []
    if not text.strip():
        commit = daily_audit.checked(HEX40, daily_audit.need_env("GITHUB_SHA"), "commit")
        result = daily_audit.checked(KIND, daily_audit.need_env("FBX_FUZZ_RUN_RESULT"), "run result")
        reports.append((RUN_KEY, "\n".join([
            f"The journal fuzz job ended `{result}` and left no outcome: a tool was missing or the wrong version, the corpus directory was missing, or a target did not finish. The run's log says which.",
            "",
            f"- Commit: {commit}",
            f"- Run: {run_url}",
        ])))
    else:
        o = load_outcome(text)
        if o["failures"]:
            reports.append((RUN_KEY, "\n".join([
                "The journal fuzz job wrote its outcome, but these parts of the run did not finish:",
                "",
                *[f"- {f}" for f in o["failures"]],
                "",
                f"- Commit: {o['commit']}",
                f"- Run: {run_url}",
            ])))
        seen = set()
        for c in o["crashes"]:
            if key(c) not in seen:
                seen.add(key(c))
                reports.append((key(c), body(o, c, run_url)))
    if not reports:
        print("PASS: nothing to file")
        return 0
    existing = gh.issues()
    for k, b in reports:
        gh.report(existing, k, b, PREFIX)
    print(f"PASS: filed {len(reports)} report(s)")
    return 0


def main():
    args = sys.argv[1:]
    try:
        if args == ["smoke"]:
            return smoke()
        if len(args) == 2 and args[0] == "run":
            o = run(args[1])
            print(f"PASS: fuzzed {o['commit']}: {len(o['crashes'])} crash(es)")
            return 0
        if len(args) == 2 and args[0] == "verdict":
            return verdict(args[1])
        if args == ["file"]:
            return file()
    except daily_audit.Hard as e:
        print(f"FAIL: {e}", file=sys.stderr)
        return 1 if args and args[0] in ("file", "verdict") else 2
    print("usage: fuzz_journal.py smoke | run <outcome> | verdict <outcome> | file", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
