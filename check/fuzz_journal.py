import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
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
BUILD_SECONDS = 900
FUZZ_GRACE = 300
REPLAY_FILES = 30
REPLAY_SECONDS = 30
RUN_SECONDS = BUILD_SECONDS + TIME_BOX + FUZZ_GRACE + REPLAY_FILES * REPLAY_SECONDS
CMIN_SECONDS = 400
TMIN_FILES = 6
TMIN_SECONDS = 150
TMIN_SLACK = 15
TIDY_SECONDS = 300
MINIMISE_SECONDS = CMIN_SECONDS + TMIN_FILES * TMIN_SECONDS + TIDY_SECONDS
MARGIN_SECONDS = 1200
KEEP_RUNS = 14
RECIPIENTS = FUZZ / "crash-recipients.txt"
HOME_CAP_BYTES = 20 * 2**30
PREFIX = "fuzz journal: "
RUN_KEY = "fuzz-run-failed"
KINDS = ("crash", "timeout", "oom", "leak", "slow-unit")
HEX40 = re.compile(r"[0-9a-f]{40}")
SIG = re.compile(r"[0-9a-f]{12}")
KIND = re.compile(r"[a-z-]{1,40}")
RUN_ID = re.compile(r"[0-9]{1,20}")
FAILURE = re.compile(r"[A-Za-z0-9_ ().,;:/=-]{1,300}")
FRAME = re.compile(r"^\s*#\d+ 0x[0-9a-f]+ in (\S+)")
PANIC = re.compile(r"panicked at (\S+?):\d+:\d+")
LIBFUZZER = re.compile(r"ERROR: libFuzzer: ([a-z-]+)")
LIBFUZZER_KINDS = {"out-of-memory": "oom", "timeout": "timeout", "malloc-limit": "oom"}
HASH_SUFFIX = re.compile(r"::h[0-9a-f]{16}$")
OURS = tuple(f"{p}{c}::" for c in ("fbx_journal", "fbx_journal_fuzz", "record_line", "segment_bytes", "chain_replay") for p in ("", "<"))
SANITIZER = re.compile(r"ERROR: (?:AddressSanitizer|LeakSanitizer): ([a-z][a-z -]*[a-z])")
SANITIZER_KINDS = {"out of memory": "oom", "allocation-size-too-big": "oom", "requested allocation size exceeds maximum supported size": "oom"}
RUST_FRAME = re.compile(r"^\s*\d+: (\S+)$")
CORPUS_ARTIFACT = "fuzz-journal-corpus-{}"
CRASH_ARTIFACT = "fuzz-journal-crashes-{}"
SEALED = "crashes.tar.age"
KEEP_DAYS = 90
SEAL_SECONDS = 60
AGE_HEADER = b"age-encryption.org/v1\n"


class Hard(daily_audit.Hard):
    pass


def cargo(args, **kw):
    try:
        return subprocess.run(["cargo", f"+{NIGHTLY}", *args], cwd=ROOT, **kw)
    except OSError as e:
        raise Hard(f"cargo {' '.join(args)} could not start: {e}") from e


def kill_group(p):
    try:
        os.killpg(p.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass


def bounded(args, seconds, capture=False, quiet=False, env=None):
    out = subprocess.PIPE if capture else subprocess.DEVNULL if quiet else None
    try:
        p = subprocess.Popen(args, cwd=ROOT, stdout=out, stderr=out, text=True, errors="replace", env=env, start_new_session=True)
    except OSError as e:
        raise Hard(f"{' '.join(args[:4])} could not start: {e}") from e
    try:
        stdout, stderr = p.communicate(timeout=None if seconds is None else max(seconds, 0.1))
        return subprocess.CompletedProcess(args, p.returncode, stdout, stderr)
    except subprocess.TimeoutExpired:
        kill_group(p)
        stdout, stderr = p.communicate()
        return subprocess.CompletedProcess(args, None, stdout, stderr)


def cargo_within(args, seconds, **kw):
    return bounded(["cargo", f"+{NIGHTLY}", *args], seconds, **kw)


def left(deadline):
    return None if deadline is None else max(deadline - time.monotonic(), 0)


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


def build_and_seed(seeds, deadline=None):
    r = cargo_within(["fuzz", "build", "--fuzz-dir", "fuzz", "--target-dir", "fuzz/target"], left(deadline))
    if r.returncode != 0:
        raise Hard(f"the fuzz targets did not build (exit {r.returncode}; none is past the {BUILD_SECONDS} s budget)")
    r = cargo_within(["run", "--locked", "--release", "--manifest-path", "fuzz/Cargo.toml", "--target-dir", "fuzz/target", "--bin", "seed_corpus", "--", str(seeds)], left(deadline))
    if r.returncode != 0:
        raise Hard(f"the seed corpus was not written (exit {r.returncode}; none is past the {BUILD_SECONDS} s budget)")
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


def first_run():
    return os.environ.get("FBX_FUZZ_FIRST_RUN", "").strip().lower() in ("1", "true")


def run_stamp():
    commit = daily_audit.checked(HEX40, daily_audit.need_env("GITHUB_SHA"), "commit")
    run_id = daily_audit.checked(RUN_ID, daily_audit.need_env("GITHUB_RUN_ID"), "run id")
    attempt = daily_audit.checked(RUN_ID, daily_audit.need_env("GITHUB_RUN_ATTEMPT"), "run attempt")
    return commit, f"{commit}-{run_id}-{attempt}"


def need_target(target):
    if target not in TARGETS:
        raise Hard(f"target {target!r} is not one of {', '.join(TARGETS)}")


def newest_corpus(artifacts, target):
    name = CORPUS_ARTIFACT.format(target)
    kept = []
    for a in artifacts:
        if not isinstance(a, dict) or a.get("name") != name or a.get("expired") is not False or not isinstance(a.get("created_at"), str):
            continue
        made = a.get("workflow_run")
        if (isinstance(made, dict) and made.get("head_branch") == "main" and made.get("repository_id") is not None
                and made.get("head_repository_id") == made.get("repository_id") and RUN_ID.fullmatch(str(made.get("id")))):
            kept.append(a)
    return max(kept, key=lambda a: a["created_at"], default=None)


def corpus_source(target):
    daily_audit.need_main()
    need_target(target)
    gh = daily_audit.GitHub()
    page, _ = gh.call("GET", f"{gh.api}/repos/{gh.repo}/actions/artifacts?name={CORPUS_ARTIFACT.format(target)}&per_page=100")
    if not isinstance(page, dict) or not isinstance(page.get("artifacts"), list):
        raise Hard("the artifacts answer has no artifacts list")
    found = newest_corpus(page["artifacts"], target)
    if found is None:
        print(f"no unexpired {CORPUS_ARTIFACT.format(target)} artifact from a run on main", file=sys.stderr)
        return ""
    print(f"{CORPUS_ARTIFACT.format(target)} from run {found['workflow_run']['id']}, made {found['created_at']}", file=sys.stderr)
    return str(found["workflow_run"]["id"])


def recipients():
    try:
        keys = [k for k in RECIPIENTS.read_text().split() if k.startswith("age1")]
    except OSError as e:
        raise Hard(f"the crash recipients file {RECIPIENTS} is unreadable: {e}") from e
    if not keys:
        raise Hard(f"the crash recipients file {RECIPIENTS} holds no age1 recipient")
    return keys


def seal(target, archive):
    daily_audit.need_main()
    need_target(target)
    _, stamp = run_stamp()
    home = need_home()
    archive = Path(archive)
    archive.unlink(missing_ok=True)
    kept = home / "journal" / target / "crashes" / stamp
    if not kept.is_dir() or not any(a.is_file() and artifact_kind(a) for a in kept.iterdir()):
        return False
    if shutil.which("age") is None:
        raise Hard("age is required to seal the crash inputs: it is not on PATH")
    keys = recipients()
    archive.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="fuzz-seal-") as tmp:
        plain = Path(tmp) / "crashes.tar"
        with tarfile.open(plain, "w") as t:
            t.add(kept, arcname=str(kept.relative_to(home)))
        r = bounded(["age", "-R", str(RECIPIENTS), "-o", str(archive), str(plain)], SEAL_SECONDS, capture=True)
    head = archive.read_bytes()[:4096] if archive.is_file() else b""
    if r.returncode != 0 or not head.startswith(AGE_HEADER) or head.count(b"\n-> X25519 ") != len(keys):
        archive.unlink(missing_ok=True)
        raise Hard(f"age could not seal the crash inputs to the {len(keys)} recipient(s) in {RECIPIENTS.relative_to(ROOT)} (exit {r.returncode})")
    return True


def run(target, out):
    daily_audit.need_main()
    need_target(target)
    commit, stamp = run_stamp()
    home = need_home()
    need_tools()
    Path(out).unlink(missing_ok=True)
    base = home / "journal" / target
    corpus = base / "corpus"
    repair(corpus)
    if not corpus.is_dir():
        if not first_run():
            raise Hard(f"the {target} corpus was not restored from its cache: {corpus} is missing; dispatch with first_run=true when no run has saved one yet")
        corpus.mkdir(parents=True)
    crashes = base / "crashes" / stamp
    if crashes.exists():
        raise Hard(f"{crashes} exists already: each run keeps its own crashes")
    seeds = home / "journal" / "seeds" / stamp
    shutil.rmtree(seeds, ignore_errors=True)
    p = None
    log = None
    try:
        build_and_seed(seeds, time.monotonic() + BUILD_SECONDS)
        (crashes / "work").mkdir(parents=True)
        log = open(crashes / "work" / "fuzz.log", "w")
        try:
            p = subprocess.Popen(["cargo", f"+{NIGHTLY}", *fuzz_args("run", target, str(corpus), str(seeds / target), "--", f"-fork={FORKS}", "-ignore_crashes=1", "-ignore_timeouts=1", "-ignore_ooms=1", f"-max_total_time={TIME_BOX}", *LIMITS, *dictionary(target, seeds), f"-artifact_prefix={crashes}/")], cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        except OSError as e:
            raise Hard(f"cargo fuzz run {target} could not start: {e}") from e
        end = time.monotonic() + TIME_BOX + FUZZ_GRACE
        failed = []
        found = []
        try:
            code = p.wait(timeout=left(end))
        except subprocess.TimeoutExpired:
            kill_group(p)
            p.wait()
            code = None
            failed.append(f"{target} ran past its {TIME_BOX + FUZZ_GRACE} s budget and was stopped")
        log.close()
        log = None
        mine = sorted(a for a in crashes.iterdir() if a.is_file() and artifact_kind(a))
        if code not in (0, None) and not mine:
            failed.append(f"{target} (exit {code})")
        found += [(target, a) for a in mine]
    finally:
        if p is not None and p.poll() is None:
            kill_group(p)
            p.wait()
        if log is not None:
            log.close()
        shutil.rmtree(seeds, ignore_errors=True)
    crashes_found = []
    unreplayed = []
    end = time.monotonic() + REPLAY_FILES * REPLAY_SECONDS
    for t, artifact in found:
        if len(crashes_found) >= REPLAY_FILES or left(end) < 1:
            unreplayed.append({"target": t, "kind": artifact_kind(artifact), "input": str(artifact)})
            continue
        replay = cargo_within(fuzz_args("run", t, str(artifact), "--", *LIMITS), min(REPLAY_SECONDS, left(end)), capture=True, env=symbolized())
        text = (replay.stdout or "") + (replay.stderr or "")
        (artifact.parent / "work" / f"{artifact.name}.replay.log").write_text(text)
        kind, sig = signature(artifact_kind(artifact), text)
        crashes_found.append({
            "target": t,
            "kind": kind,
            "signature": sig,
            "input": str(artifact),
            "minimised": None,
            "reproduced": replay.returncode != 0,
        })
    n = len([u for u in unreplayed if u["target"] == target])
    if n:
        failed.append(f"{target}: {n} crash file(s) not replayed, the replay budget was spent; the outcome names them")
    outcome = {"commit": commit, "toolchain": NIGHTLY, "cargo_fuzz": CARGO_FUZZ, "crashes": crashes_found, "failures": failed, "unreplayed": unreplayed}
    Path(out).parent.mkdir(parents=True, exist_ok=True)
    Path(out).write_text(json.dumps(outcome, sort_keys=True))
    return outcome


def repair(corpus):
    prev = corpus.with_name("corpus.prev")
    if not corpus.exists() and prev.is_dir():
        prev.rename(corpus)
    if corpus.is_dir():
        shutil.rmtree(prev, ignore_errors=True)
    shutil.rmtree(corpus.with_name("corpus.next"), ignore_errors=True)


def minimise_corpus(corpus, target, deadline):
    repair(corpus)
    nxt = corpus.with_name("corpus.next")
    prev = corpus.with_name("corpus.prev")
    nxt.mkdir()
    why = None
    r = cargo_within(fuzz_args("run", target, str(nxt), str(corpus), "--", "-merge=1", *LIMITS), left(deadline), quiet=True)
    if r.returncode != 0:
        why = f"the merge exited {r.returncode}" if r.returncode is not None else f"the merge ran past the {CMIN_SECONDS} s budget"
    elif not any(nxt.iterdir()):
        why = "the merge wrote no file"
    else:
        found = sorted(str(x) for x in (REGRESSIONS / target).glob("*") if x.is_file())
        if found:
            r = cargo_within(fuzz_args("run", target, *found, "--", *LIMITS), left(deadline), quiet=True)
            if r.returncode != 0:
                why = f"a regression input does not replay clean (exit {r.returncode})"
        if why is None:
            r = cargo_within(fuzz_args("run", target, str(nxt), "--", "-runs=0", *LIMITS), left(deadline), quiet=True)
            if r.returncode != 0:
                why = f"the merged corpus does not replay clean (exit {r.returncode})"
    if why is None:
        corpus.rename(prev)
        try:
            nxt.rename(corpus)
        except OSError as e:
            prev.rename(corpus)
            why = f"the swap failed ({e.strerror})"
    if why is not None:
        shutil.rmtree(nxt, ignore_errors=True)
        return [f"{target} corpus not minimised: {why}; the corpus is kept"]
    shutil.rmtree(prev)
    return []


def minimise(target, out):
    daily_audit.need_main()
    if target not in TARGETS:
        raise Hard(f"target {target!r} is not one of {', '.join(TARGETS)}")
    home = need_home()
    need_tools()
    o = load_outcome(Path(out).read_text())
    if any(c["target"] != target for c in o["crashes"]) or any(u["target"] != target for u in o["unreplayed"]):
        raise Hard(f"the outcome under {target} names another target")
    failed = list(o["failures"])
    failed += minimise_corpus(home / "journal" / target / "corpus", target, time.monotonic() + CMIN_SECONDS)
    seen = set()
    end = time.monotonic() + TMIN_FILES * TMIN_SECONDS
    for c in o["crashes"]:
        if c["kind"] == "timeout" or (c["target"], c["signature"]) in seen:
            continue
        seen.add((c["target"], c["signature"]))
        artifact = Path(c["input"])
        if len([x for x in o["crashes"] if x["minimised"]]) >= TMIN_FILES or left(end) < TMIN_SLACK + 1 or not artifact.is_relative_to(home):
            continue
        small = artifact.parent / "work" / f"minimized-{artifact.name}"
        seconds = min(TMIN_SECONDS, left(end))
        tmin = cargo_within(fuzz_args("tmin", c["target"], str(artifact), "-r", str(TMIN_RUNS), "--", *LIMITS, f"-max_total_time={int(seconds) - TMIN_SLACK}", f"-exact_artifact_path={small}"), seconds, quiet=True)
        if tmin.returncode == 0 and small.is_file():
            c["minimised"] = str(small)
    shutil.rmtree(home / "journal" / "seeds", ignore_errors=True)
    runs = home / "journal" / target / "crashes"
    if runs.is_dir():
        for old in sorted((d for d in runs.iterdir() if d.is_dir()), key=lambda d: d.stat().st_mtime, reverse=True)[KEEP_RUNS:]:
            shutil.rmtree(old)
    o["home_bytes"] = home_bytes(home)
    if o["home_bytes"] > HOME_CAP_BYTES:
        failed.append(f"the fuzz home holds {o['home_bytes']} bytes, over its cap of {HOME_CAP_BYTES}")
    o["failures"] = failed
    Path(out).write_text(json.dumps(o, sort_keys=True))
    return o


def collect(directory):
    directory = Path(directory)
    present = []
    missing = []
    for target in TARGETS:
        path = directory / target / "outcome.json"
        if not path.is_file():
            missing.append(target)
            continue
        try:
            present.append((target, load_outcome(path.read_text())))
        except (OSError, daily_audit.Hard):
            missing.append(target)
    if not present:
        return ""
    meta = present[0][1]
    crashes, failures, unreplayed = [], [], []
    for target, o in present:
        if o["commit"] != meta["commit"] or o["toolchain"] != meta["toolchain"] or o["cargo_fuzz"] != meta["cargo_fuzz"]:
            raise Hard(f"the {target} outcome is for another commit, toolchain or cargo-fuzz")
        if any(c["target"] != target for c in o["crashes"]) or any(u["target"] != target for u in o["unreplayed"]):
            raise Hard(f"the outcome under {target} names another target")
        crashes += o["crashes"]
        failures += o["failures"]
        unreplayed += o["unreplayed"]
    for target in missing:
        failures.append(f"{target} left no outcome: its job failed before writing one")
    return json.dumps({"commit": meta["commit"], "toolchain": meta["toolchain"], "cargo_fuzz": meta["cargo_fuzz"],
                       "crashes": crashes, "failures": failures, "unreplayed": unreplayed}, sort_keys=True)


def home_bytes(home):
    total = 0
    for top, _, files in os.walk(home):
        for name in files:
            total += os.lstat(os.path.join(top, name)).st_size
    return total


def checked_path(value, what):
    if value is None:
        return None
    if not isinstance(value, str) or not re.fullmatch(r"/[A-Za-z0-9_./-]{1,400}", value) or ".." in value:
        raise Hard(f"{what} {value!r} is not a path this run writes")
    return value


def unreplayed(u):
    if u["target"] not in TARGETS:
        raise Hard(f"target {u['target']!r} is not one this run fuzzes")
    return {"target": u["target"], "kind": daily_audit.checked(KIND, u["kind"], "kind"), "input": checked_path(u["input"], "input")}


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
            "unreplayed": [unreplayed(u) for u in o["unreplayed"]],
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


def stored(path, target):
    kept = re.search(rf"/(journal/{target}/crashes/[0-9a-f]{{40}}-[0-9]{{1,20}}-[0-9]{{1,20}}/(?:work/minimized-)?[A-Za-z0-9_.-]+)$", path)
    if kept is None:
        raise Hard(f"{path!r} is not a crash input kept under journal/{target}/crashes/<commit>-<run>-<attempt>")
    return kept.group(1)


def body(o, c, run_url, repo, run_id):
    name = CRASH_ARTIFACT.format(c["target"])
    given = stored(c["input"], c["target"])
    small = stored(c["minimised"], c["target"]) if c["minimised"] else None
    lines = [
        f"The journal fuzzer found a {c['kind']} in `{c['target']}` on the default branch.",
        "",
        f"- Commit: {o['commit']}",
        f"- Toolchain: {o['toolchain']}, cargo-fuzz {o['cargo_fuzz']}",
        f"- Target: {c['target']}",
        f"- Kind: {c['kind']}",
        f"- Stack signature: {c['signature']}",
        f"- Input: `{given}`",
    ]
    if small:
        lines.append(f"- Minimised input: `{small}`")
    if not c["reproduced"]:
        lines.append("- Not reproduced: a replay of the stored input did not fail; this still counts as a failure (ruling 8)")
    lines += [
        f"- Run: {run_url}",
        f"- Sealed inputs and logs: artifact `{name}` of that run, file `{SEALED}`, encrypted with age to the keys in `{RECIPIENTS.relative_to(ROOT)}`, kept {KEEP_DAYS} days",
        f"- Reproduce: `gh run download {run_id} -R {repo} -n {name}`, `age -d -i <identity> {SEALED} | tar -x`, `git checkout {o['commit']}`, then "
        f"`cargo +{o['toolchain']} fuzz run --fuzz-dir fuzz {c['target']} {small or given}`",
    ]
    return "\n".join(lines)


def file():
    daily_audit.need_main()
    gh = daily_audit.GitHub()
    run_id = daily_audit.checked(RUN_ID, daily_audit.need_env("GITHUB_RUN_ID"), "run id")
    run_url = f"{daily_audit.need_env('GITHUB_SERVER_URL').rstrip('/')}/{gh.repo}/actions/runs/{run_id}"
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
                reports.append((key(c), body(o, c, run_url, gh.repo, run_id)))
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
        if len(args) == 3 and args[0] == "run":
            o = run(args[1], args[2])
            print(f"PASS: fuzzed {o['commit']}: {len(o['crashes'])} crash(es)")
            return 0
        if len(args) == 3 and args[0] == "minimise":
            o = minimise(args[1], args[2])
            print(f"PASS: minimised at {o['commit']}: {len([c for c in o['crashes'] if c['minimised']])} crash input(s); {len(o['failures'])} failure line(s)")
            return 0
        if len(args) == 2 and args[0] == "corpus-source":
            print(corpus_source(args[1]))
            return 0
        if len(args) == 3 and args[0] == "seal":
            print("true" if seal(args[1], args[2]) else "false")
            return 0
        if len(args) == 2 and args[0] == "collect":
            print(collect(args[1]))
            return 0
        if len(args) == 2 and args[0] == "verdict":
            return verdict(args[1])
        if args == ["file"]:
            return file()
    except daily_audit.Hard as e:
        print(f"FAIL: {e}", file=sys.stderr)
        return 1 if args and args[0] in ("file", "verdict") else 2
    print("usage: fuzz_journal.py smoke | run <target> <outcome> | minimise <target> <outcome> | seal <target> <archive> | corpus-source <target> | collect <dir> | verdict <outcome> | file", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
