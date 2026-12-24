import importlib
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(HERE))

import daily_audit_selftest as audit
import fuzz_journal
import yaml

SCRIPT = HERE / "fuzz_journal.py"
FIXTURES = HERE / "fixtures" / "fuzz_journal"
WORKFLOW = ROOT / ".github" / "workflows" / "fuzz-journal.yml"
CI = ROOT / ".github" / "workflows" / "ci.yml"
SHA = "349184bf" + "0" * 32
TOKEN = audit.TOKEN
REPO = audit.REPO
MARKER = "SECRET-INPUT-BYTES-0123"

FAKE_CARGO = """#!{python} -I
import json, os, re, sys
from pathlib import Path
args = sys.argv[1:]
with open(os.environ["FAKE_LOG"], "a") as log:
    log.write(json.dumps(args) + "\\n")
if args[:1] != ["+" + os.environ["FAKE_NIGHTLY"]]:
    print("no such toolchain", file=sys.stderr)
    sys.exit(1)
args = args[1:]
if args == ["fuzz", "--version"]:
    print("cargo-fuzz " + os.environ["FAKE_CARGO_FUZZ"])
    sys.exit(0)
if args[:2] == ["fuzz", "build"]:
    sys.exit(0)
if args[:1] == ["run"] and "seed_corpus" in args:
    out = Path(args[-1])
    for t in ("record_line", "segment_bytes", "chain_replay"):
        (out / t).mkdir(parents=True, exist_ok=True)
        (out / t / "seed").write_text("seed")
    (out / "journal.dict").write_text('"x"\\n')
    sys.exit(0)
if args[:2] in (["fuzz", "run"], ["fuzz", "cmin"], ["fuzz", "tmin"]):
    target = args[6]
    crash = os.environ.get("FAKE_CRASH_TARGET")
    if args[1] == "cmin":
        sys.exit(0)
    if args[1] == "run" and "-merge=1" in args:
        if os.environ.get("FAKE_MERGE_EXIT"):
            sys.exit(int(os.environ["FAKE_MERGE_EXIT"]))
        if not os.environ.get("FAKE_MERGE_EMPTY"):
            Path(args[7], "merged").write_text("merged")
        sys.exit(0)
    if args[1] == "run" and "-runs=0" in args:
        sys.exit(int(os.environ.get("FAKE_NEXT_REPLAY_EXIT", "0")))
    if args[1] == "run" and "/fuzz/regressions/" in args[7]:
        sys.exit(0)
    if args[1] == "tmin":
        out = next(a.split("=", 1)[1] for a in args if a.startswith("-exact_artifact_path="))
        Path(out).write_text(os.environ["FAKE_MARKER"])
        sys.exit(0)
    prefix = next((a.split("=", 1)[1] for a in args if a.startswith("-artifact_prefix=")), None)
    if prefix is not None:
        if target == crash:
            for i in range(int(os.environ.get("FAKE_CRASHES", "1"))):
                Path(prefix, "crash-" + ("a" * 40 if i == 0 else "%040x" % i)).write_text(os.environ["FAKE_MARKER"])
        sys.exit(1 if target == os.environ.get("FAKE_FAIL_TARGET") else 0)
    if os.environ.get("FAKE_DISTINCT"):
        sys.stderr.write("    #0 0x1 in fbx_journal::distinct_" + Path(args[7]).name.replace("-", "_") + "\\n")
    sys.stderr.write(Path(os.environ["FAKE_REPORT"]).read_text())
    sys.exit(1)
print("unexpected cargo call: " + " ".join(args), file=sys.stderr)
sys.exit(99)
"""


def report(name):
    return (FIXTURES / f"{name}.log").read_text()


def rebuilt(text):
    text = re.sub(r"0x[0-9a-f]{6,16}", lambda m: "0x" + "%x" % (int(m.group(0), 16) ^ 0x5a5a), text)
    text = re.sub(r"::h[0-9a-f]{16}", "::h0123456789abcdef", text)
    return re.sub(r"\.rs:\d+(:\d+)?", ".rs:9999:1", text)


class Box:
    def __init__(self, tmp, name):
        self.dir = Path(tmp) / name
        self.bin = self.dir / "bin"
        self.bin.mkdir(parents=True)
        self.home = self.dir / "srv-data"
        self.home.mkdir()
        self.log = self.dir / "calls.log"
        self.log.write_text("")
        self.outcome = self.dir / "outcome.json"
        self.attempt = 1
        cargo = self.bin / "cargo"
        cargo.write_text(FAKE_CARGO.format(python=sys.executable))
        cargo.chmod(0o755)
        (self.bin / "addr2line").write_text("#!/bin/sh\nexit 0\n")
        (self.bin / "addr2line").chmod(0o755)

    def env(self, **extra):
        env = {
            "PATH": str(self.bin),
            "FAKE_LOG": str(self.log),
            "FAKE_NIGHTLY": fuzz_journal.NIGHTLY,
            "FAKE_CARGO_FUZZ": fuzz_journal.CARGO_FUZZ,
            "FAKE_REPORT": str(FIXTURES / "w1-panic.log"),
            "FAKE_MARKER": MARKER,
            "FBX_FUZZ_HOME": str(self.home),
            "GITHUB_SHA": SHA,
            "GITHUB_RUN_ID": "777",
            "GITHUB_RUN_ATTEMPT": str(self.attempt),
            "GITHUB_REF": "refs/heads/main",
        }
        self.attempt += 1
        env.update(extra)
        return {k: v for k, v in env.items() if v is not None}

    def run(self, *args, **extra):
        if self.outcome.exists():
            self.outcome.unlink()
        return subprocess.run([sys.executable, "-I", str(SCRIPT), *args], capture_output=True, text=True, env=self.env(**extra), cwd=self.dir)

    def minimise(self, **extra):
        env = self.env(**extra)
        self.attempt -= 1
        return subprocess.run([sys.executable, "-I", str(SCRIPT), "minimise", str(self.outcome)], capture_output=True, text=True, env=env, cwd=self.dir)

    def calls(self):
        return [json.loads(line) for line in self.log.read_text().splitlines()]


def file(gh, outcome_text, result="success", ref="refs/heads/main"):
    env = {
        "PATH": "/usr/bin:/bin",
        "GITHUB_TOKEN": TOKEN,
        "GITHUB_REPOSITORY": REPO,
        "GITHUB_API_URL": gh.url,
        "GITHUB_SERVER_URL": "https://github.com",
        "GITHUB_RUN_ID": "777",
        "GITHUB_SHA": SHA,
        "FBX_FUZZ_OUTCOME": outcome_text,
        "FBX_FUZZ_RUN_RESULT": result,
        "GITHUB_REF": ref,
    }
    env = {k: v for k, v in env.items() if v is not None}
    return subprocess.run([sys.executable, "-I", str(SCRIPT), "file"], capture_output=True, text=True, env=env)


def crash(target="record_line", kind="panic", sig="0123456789ab", minimised=True):
    path = f"/srv/data/fbx-fuzz/journal/{target}/crashes/{SHA}-777-1/crash-{'a' * 40}"
    small = f"/srv/data/fbx-fuzz/journal/{target}/crashes/{SHA}-777-1/work/minimized-crash-{'a' * 40}"
    return {"target": target, "kind": kind, "signature": sig, "input": path, "minimised": small if minimised else None, "reproduced": True}


def outcome(*crashes, failures=()):
    return json.dumps({"commit": SHA, "toolchain": fuzz_journal.NIGHTLY, "cargo_fuzz": fuzz_journal.CARGO_FUZZ, "crashes": list(crashes), "failures": list(failures), "unreplayed": []})


def corpora(home):
    return {t: sorted(p.name for p in (home / "journal" / t / "corpus").glob("*")) for t in fuzz_journal.TARGETS}


def beside(home):
    return sorted(p.name for t in fuzz_journal.TARGETS for p in (home / "journal" / t).glob("corpus.*"))


def plant_old(home):
    for t in fuzz_journal.TARGETS:
        (home / "journal" / t / "corpus" / "old").write_text("old")


def real():
    try:
        fuzz_journal.need_tools()
    except fuzz_journal.Hard as e:
        sys.exit(f"FAIL F9: {e}")
    shm = Path("/dev/shm")
    if not shm.is_dir() or shm.stat().st_dev == ROOT.stat().st_dev:
        sys.exit("FAIL F9: /dev/shm must be a directory on another filesystem than the checkout")
    fails = []
    with tempfile.TemporaryDirectory(prefix="fuzz-cmin-real-", dir=shm) as tmp:
        tmp = Path(tmp)
        fuzz_journal.build_and_seed(tmp / "seeds")
        corpus = tmp / "journal" / "record_line" / "corpus"
        shutil.copytree(tmp / "seeds" / "record_line", corpus)
        before = len(list(corpus.iterdir()))
        try:
            failures = fuzz_journal.minimise_corpus(corpus, "record_line", time.monotonic() + fuzz_journal.CMIN_SECONDS)
        except AttributeError as e:
            failures = [repr(e)]
        after = len(list(corpus.iterdir())) if corpus.is_dir() else 0
        left_beside = sorted(p.name for p in corpus.parent.iterdir() if p.name != "corpus")
        if failures or not 0 < after < before or corpus.stat().st_dev != shm.stat().st_dev or left_beside:
            fails.append(f"F9: failures {failures}, files {before} -> {after}, beside the corpus {left_beside}")
    if fails:
        for f in fails:
            print(f"FAIL {f}")
        sys.exit(1)
    print(f"PASS F9: the real cargo-fuzz {fuzz_journal.CARGO_FUZZ} minimised a record_line corpus on /dev/shm ({before} -> {after} files) with the checkout on another filesystem")


def const(name):
    return getattr(fuzz_journal, name, None)


BOXED = ("BUILD_SECONDS", "TIME_BOX", "FUZZ_GRACE", "REPLAY_FILES", "REPLAY_SECONDS", "RUN_SECONDS", "CMIN_SECONDS", "TMIN_FILES", "TMIN_SECONDS", "TIDY_SECONDS", "MINIMISE_SECONDS", "MARGIN_SECONDS")


def boxed(value):
    saved = os.environ.get("FBX_FUZZ_TIME_BOX")
    try:
        if value is None:
            os.environ.pop("FBX_FUZZ_TIME_BOX", None)
        else:
            os.environ["FBX_FUZZ_TIME_BOX"] = str(value)
        module = importlib.reload(fuzz_journal)
        return {n: getattr(module, n, None) for n in BOXED}
    finally:
        if saved is None:
            os.environ.pop("FBX_FUZZ_TIME_BOX", None)
        else:
            os.environ["FBX_FUZZ_TIME_BOX"] = saved
        importlib.reload(fuzz_journal)


def tmin_calls(calls):
    return [c for c in calls if c[1:3] == ["fuzz", "tmin"]]


def replays(calls):
    return [c for c in calls if c[1:3] == ["fuzz", "run"] and "/crashes/" in c[8] and not any(a.startswith("-artifact_prefix=") for a in c)]


def out(r):
    return f"exit {r.returncode}: {(r.stdout + r.stderr).strip()[-600:]}"


def running(pid):
    for _ in range(40):
        try:
            state = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]
        except (FileNotFoundError, ProcessLookupError, IndexError):
            return False
        if state == "Z":
            return False
        time.sleep(0.05)
    return True


def main():
    fails = []
    passes = 0

    def claim(row, ok, why):
        nonlocal passes
        if ok:
            passes += 1
        else:
            fails.append(f"{row}: {why}")

    sig = fuzz_journal.signature
    w1 = sig("crash", report("w1-panic"))
    w1_other_input = sig("crash", report("w1-panic").replace("crash-", "crash-other-input-"))
    w5 = sig("crash", report("w5-chain"))
    claim("S1", w1 == w1_other_input and w1 != w5, f"W1 {w1}, W1 other input {w1_other_input}, W5 {w5}")
    claim("S1b", sig("crash", report("w6-replay")) not in (w1, w5), "W6 shares a signature")
    for name in ("w1-panic", "w2-oom", "w3-timeout", "w5-chain", "w6-replay"):
        kind = "timeout" if name == "w3-timeout" else "crash"
        claim(f"S2 {name}", sig(kind, report(name)) == sig(kind, rebuilt(report(name))), "a rebuilt binary changes the signature")
        claim(f"S2b {name}", sig(kind, report(name)) != sig(kind, ""), "the signature names no function")
    kinds = {name: sig(kind, report(name))[0] for name, kind in (("w1-panic", "crash"), ("w2-oom", "crash"), ("w3-timeout", "timeout"), ("w5-chain", "crash"))}
    claim("S3", kinds == {"w1-panic": "panic", "w2-oom": "oom", "w3-timeout": "timeout", "w5-chain": "panic"}, f"kinds {kinds}")

    with tempfile.TemporaryDirectory() as tmp:
        gh = audit.GitHub()
        r = file(gh, outcome(crash(), crash()))
        made = gh.by_title("fuzz journal: record_line panic 0123456789ab")
        claim("S5 open", r.returncode == 0 and len(made) == 1 and len(gh.issues) == 1, out(r))
        body = made[0]["body"] if made else ""
        need = [SHA, fuzz_journal.NIGHTLY, f"cargo-fuzz {fuzz_journal.CARGO_FUZZ}", "record_line", "panic", "0123456789ab", f"/srv/data/fbx-fuzz/journal/record_line/crashes/{SHA}-777-1/work/minimized-crash-", f"cargo +{fuzz_journal.NIGHTLY} fuzz run --fuzz-dir fuzz record_line /srv/data/"]
        claim("S4 facts", all(n in body for n in need), f"missing {[n for n in need if n not in body]}")
        leaked = [line for line in report("w1-panic").splitlines() if len(line.strip()) > 20 and line.strip() in body]
        claim("S4 no report", not leaked and MARKER not in body, f"body carries {leaked[:2]}")
        r = file(gh, outcome(crash()))
        claim("S5 again", r.returncode == 0 and len(gh.issues) == 1 and len(made[0]["comments"]) == 1, out(r))
        made[0]["state"] = "closed"
        r = file(gh, outcome(crash()))
        claim("S5 reopen", r.returncode == 0 and len(gh.issues) == 1 and made[0]["state"] == "open" and len(made[0]["comments"]) == 2, out(r))
        r = file(gh, outcome(crash(sig="ba9876543210")))
        claim("S5 other stack", r.returncode == 0 and len(gh.issues) == 2, out(r))
        r = file(gh, "", result="failure")
        claim("S6 no outcome", r.returncode == 0 and len(gh.by_title("fuzz journal: fuzz-run-failed")) == 1, out(r))
        run_failed = gh.by_title("fuzz journal: fuzz-run-failed")
        comments = len(run_failed[0]["comments"]) if run_failed else 0
        r = file(gh, outcome(crash(sig="00aa11bb22cc"), failures=["segment_bytes (exit 1)"]))
        new_crash = gh.by_title("fuzz journal: record_line panic 00aa11bb22cc")
        run_failed = gh.by_title("fuzz journal: fuzz-run-failed")
        claim("S10 file", r.returncode == 0 and len(new_crash) == 1 and len(run_failed) == 1 and len(run_failed[0]["comments"]) == comments + 1 and "segment_bytes (exit 1)" in run_failed[0]["comments"][-1], out(r))
        before = len(gh.requests)
        r = file(gh, outcome(crash()), ref="refs/heads/feature")
        claim("S7 file", r.returncode != 0 and len(gh.requests) == before, out(r))
        r = file(gh, outcome(crash() | {"input": "/srv/data/../../etc/passwd"}))
        claim("S4 path", r.returncode != 0, out(r))

        box = Box(tmp, "run")
        r = box.run("run", str(box.outcome), FAKE_CRASH_TARGET="record_line")
        early = json.loads(box.outcome.read_text()) if box.outcome.exists() else {}
        claim("S11 outcome first", len(early.get("crashes", [])) == 1 and not [c for c in box.calls() if c[1:3] in (["fuzz", "cmin"], ["fuzz", "tmin"])], out(r) + f" outcome {early}")
        m = box.minimise()
        o = json.loads(box.outcome.read_text()) if box.outcome.exists() else {}
        got = o.get("crashes", [])
        claim("S6 run", r.returncode == 0 and m.returncode == 0 and len(got) == 1 and got[0]["kind"] == "panic" and got[0]["signature"] == w1[1] and got[0]["minimised"] and got[0]["reproduced"], out(r) + out(m))
        calls = box.calls()
        ran = [c for c in calls if c[1:3] == ["fuzz", "run"] and any(a.startswith("-max_total_time=") for a in c)]
        claim("S6 time box", len(ran) == 3 and all(f"-max_total_time={fuzz_journal.TIME_BOX}" in c and f"-fork={fuzz_journal.FORKS}" in c for c in ran), f"{len(ran)} long runs")
        corpus = [c for c in ran if str(box.home / "journal" / c[7] / "corpus") in c]
        claim("S6 corpus", len(corpus) == 3, "a long run not on the data disk's corpus")
        claim("S6 cmin", len([c for c in calls if c[1:3] == ["fuzz", "run"] and "-merge=1" in c and c[8].endswith("/corpus.next")]) == 3, "a corpus not minimised")
        claim("S6 no bytes", MARKER not in box.outcome.read_text() if box.outcome.exists() else False, "the outcome carries input bytes")
        v = subprocess.run([sys.executable, "-I", str(SCRIPT), "verdict", str(box.outcome)], capture_output=True, text=True)
        claim("S6 verdict", v.returncode == 1 and "record_line panic" in v.stdout, out(v))
        r = box.run("run", str(box.outcome), FAKE_CRASH_TARGET="record_line", FAKE_FAIL_TARGET="segment_bytes")
        o = json.loads(box.outcome.read_text()) if box.outcome.exists() else {}
        got = o.get("crashes", [])
        failures = o.get("failures", [])
        claim("S10 outcome", len(got) == 1 and got[0]["signature"] == w1[1] and len(failures) == 1 and "segment_bytes" in failures[0], out(r) + f" outcome {o}")
        v = subprocess.run([sys.executable, "-I", str(SCRIPT), "verdict", str(box.outcome)], capture_output=True, text=True)
        claim("S10 verdict", v.returncode == 1 and "record_line panic" in v.stdout and "segment_bytes" in v.stdout, out(v))
        r = box.run("run", str(box.outcome))
        m = box.minimise()
        v = subprocess.run([sys.executable, "-I", str(SCRIPT), "verdict", str(box.outcome)], capture_output=True, text=True)
        claim("S6 clean", r.returncode == 0 and m.returncode == 0 and v.returncode == 0, out(r) + out(m) + out(v))

        swap = Box(tmp, "swap")
        r = swap.run("run", str(swap.outcome))
        plant_old(swap.home)
        m = swap.minimise()
        merges = [c for c in swap.calls() if c[1:3] == ["fuzz", "run"] and "-merge=1" in c]
        claim("S9 swap", r.returncode == 0 and m.returncode == 0 and corpora(swap.home) == {t: ["merged"] for t in fuzz_journal.TARGETS} and not beside(swap.home), out(m) + f" corpora {corpora(swap.home)}, beside {beside(swap.home)}")
        claim("S9 beside", len(merges) == 3 and all(c[8] == str(swap.home / "journal" / c[7] / "corpus.next") and c[9] == str(swap.home / "journal" / c[7] / "corpus") for c in merges) and not [c for c in swap.calls() if c[1:3] == ["fuzz", "cmin"]], f"merges {merges[:1]}")
        for what, extra in (("merge exit 1", {"FAKE_MERGE_EXIT": "1"}), ("empty merge", {"FAKE_MERGE_EMPTY": "1"}), ("corpus.next does not replay", {"FAKE_NEXT_REPLAY_EXIT": "1"})):
            kept = Box(tmp, "kept-" + what.replace(" ", "-").replace(".", "-"))
            r = kept.run("run", str(kept.outcome))
            plant_old(kept.home)
            m = kept.minimise(**extra)
            o = json.loads(kept.outcome.read_text()) if kept.outcome.exists() else {}
            v = subprocess.run([sys.executable, "-I", str(SCRIPT), "verdict", str(kept.outcome)], capture_output=True, text=True)
            claim(f"S9 {what}", m.returncode == 0 and corpora(kept.home) == {t: ["old"] for t in fuzz_journal.TARGETS} and not beside(kept.home) and len([f for f in o.get("failures", []) if "corpus" in f]) == 3 and v.returncode == 1, out(m) + f" corpora {corpora(kept.home)}, beside {beside(kept.home)}, failures {o.get('failures')}")
        cut = Box(tmp, "cut")
        prev = cut.home / "journal" / "record_line" / "corpus.prev"
        prev.mkdir(parents=True)
        (prev / "kept").write_text("kept")
        nxt = cut.home / "journal" / "segment_bytes" / "corpus.next"
        nxt.mkdir(parents=True)
        (nxt / "half").write_text("half")
        r = cut.run("run", str(cut.outcome))
        claim("S9 repair", r.returncode == 0 and corpora(cut.home)["record_line"] == ["kept"] and corpora(cut.home)["segment_bytes"] == [] and not beside(cut.home), out(r) + f" corpora {corpora(cut.home)}, beside {beside(cut.home)}")

        keep = Box(tmp, "keep")
        old_runs = keep.home / "journal" / "record_line" / "crashes"
        for i in range(16):
            d = old_runs / f"{'b' * 40}-{i}-1"
            (d / "work").mkdir(parents=True)
            (d / "work" / "fuzz.log").write_text("log")
            os.utime(d, (1_700_000_000 + i * 86400, 1_700_000_000 + i * 86400))
        r = keep.run("run", str(keep.outcome))
        seeds = keep.home / "journal" / "seeds"
        claim("S12 seeds after run", r.returncode == 0 and not (seeds.exists() and any(seeds.iterdir())), out(r) + f" seeds {sorted(p.name for p in seeds.glob('*'))}")
        (seeds / "cut-off-run" / "record_line").mkdir(parents=True)
        (seeds / "cut-off-run" / "record_line" / "seed").write_text("seed")
        m = keep.minimise()
        kept_runs = sorted(p.name for p in old_runs.iterdir())
        claim("S12 seeds left before", m.returncode == 0 and not (seeds.exists() and any(seeds.iterdir())), out(m) + f" seeds {sorted(p.name for p in seeds.glob('*'))}")
        claim("S12 keep 14", const("KEEP_RUNS") == 14 and len(kept_runs) == 14 and f"{SHA}-777-{keep.attempt - 1}" in kept_runs and f"{'b' * 40}-2-1" not in kept_runs and f"{'b' * 40}-3-1" in kept_runs, f"kept {kept_runs}")
        big = Box(tmp, "big")
        r = big.run("run", str(big.outcome))
        with open(big.home / "big", "wb") as f:
            f.truncate(21 * 2**30)
        m = big.minimise()
        o = json.loads(big.outcome.read_text()) if big.outcome.exists() else {}
        v = subprocess.run([sys.executable, "-I", str(SCRIPT), "verdict", str(big.outcome)], capture_output=True, text=True)
        claim("S12 cap", const("HOME_CAP_BYTES") == 20 * 2**30 and o.get("home_bytes", 0) > 21 * 2**30 - 1 and any("over its cap of 21474836480" in f for f in o.get("failures", [])) and v.returncode == 1, out(m) + out(v) + f" home_bytes {o.get('home_bytes')}")

        many = Box(tmp, "many")
        r = many.run("run", str(many.outcome), FAKE_CRASH_TARGET="record_line", FAKE_CRASHES="40")
        o = json.loads(many.outcome.read_text()) if many.outcome.exists() else {}
        cap = const("REPLAY_FILES")
        claim("S11 replay cap", cap == 30 and len(replays(many.calls())) == cap and len(o.get("crashes", [])) == cap and len(o.get("unreplayed", [])) == 10 and any("not replayed" in f for f in o.get("failures", [])), out(r) + f" {len(replays(many.calls()))} replays, outcome keys {sorted(o)}")
        m = many.minimise()
        claim("S11 one tmin per signature", m.returncode == 0 and len(tmin_calls(many.calls())) == 1, out(m) + f" {len(tmin_calls(many.calls()))} tmin calls")
        distinct = Box(tmp, "distinct")
        r = distinct.run("run", str(distinct.outcome), FAKE_CRASH_TARGET="record_line", FAKE_CRASHES="8", FAKE_DISTINCT="1")
        m = distinct.minimise()
        o = json.loads(distinct.outcome.read_text()) if distinct.outcome.exists() else {}
        got = o.get("crashes", [])
        t = tmin_calls(distinct.calls())
        limits = [int(a.split("=", 1)[1]) for c in t for a in c if a.startswith("-max_total_time=")]
        claim("S11 tmin cap", const("TMIN_FILES") == 6 and len({c["signature"] for c in got}) == 8 and len(t) == 6 and len(limits) == 6 and max(limits) <= const("TMIN_SECONDS") == 150 and len([c for c in got if c["minimised"] is None]) == 2, out(r) + out(m) + f" {len(t)} tmin calls, limits {limits}")

        pidfile = Path(tmp) / "child.pid"
        started = time.monotonic()
        try:
            res = fuzz_journal.bounded(["sh", "-c", f"sleep 60 & echo $! > {pidfile}; wait"], 1)
            killed = res.returncode is None
        except AttributeError as e:
            killed = False
            res = e
        took = time.monotonic() - started
        child = int(pidfile.read_text()) if pidfile.exists() else None
        alive = child is not None and running(child)
        claim("S11 deadline kills the group", killed and took < 10 and child is not None and not alive, f"{res!r} after {took:.1f} s, child {child} alive {alive}")
        for what, extra in (("no FBX_FUZZ_HOME", {"FBX_FUZZ_HOME": None}), ("a missing FBX_FUZZ_HOME", {"FBX_FUZZ_HOME": str(box.dir / "absent")}), ("cargo-fuzz 0.13.1", {"FAKE_CARGO_FUZZ": "0.13.1"}), ("no nightly", {"FAKE_NIGHTLY": "nightly-2000-01-01"})):
            r = box.run("run", str(box.outcome), **extra)
            claim(f"S6 {what}", r.returncode == 2 and not box.outcome.exists(), out(r))
        r = box.run("run", str(box.outcome), GITHUB_RUN_ATTEMPT="2")
        claim("S6 same attempt", r.returncode == 2 and not box.outcome.exists(), out(r))
        r = box.run("run", str(box.outcome), GITHUB_REF="refs/heads/feature")
        claim("S7 run", r.returncode != 0 and not box.outcome.exists(), out(r))
        smoke = Box(tmp, "smoke")
        r = smoke.run("smoke", FAKE_CARGO_FUZZ="0.13.1")
        claim("F8 cargo-fuzz", r.returncode == 2 and "cargo-fuzz 0.13.1" in r.stderr, out(r))
        r = smoke.run("smoke", FAKE_NIGHTLY="nightly-2000-01-01")
        claim("F8 nightly", r.returncode == 2, out(r))

    wf = yaml.safe_load(WORKFLOW.read_text())
    ci = yaml.safe_load(CI.read_text())
    jobs = wf["jobs"]
    pins = (wf["env"]["FUZZ_NIGHTLY"], wf["env"]["CARGO_FUZZ_VERSION"], ci["jobs"]["fuzz-smoke"]["env"]["FUZZ_NIGHTLY"], ci["jobs"]["fuzz-smoke"]["env"]["CARGO_FUZZ_VERSION"])
    udeps = [s["with"]["toolchain"] for s in ci["jobs"]["check"]["steps"] if "rust-toolchain" in str(s.get("uses", "")) and "nightly" in s["with"]["toolchain"]]
    claim("S8 pins", pins == (fuzz_journal.NIGHTLY, fuzz_journal.CARGO_FUZZ) * 2 and udeps == [fuzz_journal.NIGHTLY], f"pins {pins}, check job nightly {udeps}")
    smoke_steps = ci["jobs"]["fuzz-smoke"]["steps"]
    runs = [str(st.get("run", "")).strip() for st in smoke_steps]
    def tools(job):
        found = set()
        for st in ci["jobs"][job]["steps"]:
            if str(st.get("run", "")).startswith("check/ci_cargo_tools.sh check/ci_cargo_tools.pins "):
                found |= {t for t in shlex.split(str(st["run"]))[2:] if t.startswith(("cargo-audit@", "cargo-deny@"))}
            if "install-action" in str(st.get("uses", "")).lower():
                found.add(f"install-action {st.get('uses')}")
        return found
    need = ["cargo audit --deny warnings --file fuzz/Cargo.lock", "cargo deny --manifest-path fuzz/Cargo.toml check", "python3 -I check/fuzz_journal_selftest.py real"]
    claim("S13 fuzz dependencies", all(n in runs for n in need) and len(tools("check")) == 2 and tools("fuzz-smoke") == tools("check"), f"fuzz-smoke runs {runs}, tools {tools('fuzz-smoke')} vs check {tools('check')}")
    writers = [j for j, job in jobs.items() if (job.get("permissions") or {}).get("issues") == "write"]
    filing = sorted(j for j in jobs if j.endswith("-file"))
    claim("S8 writer", writers == filing and all(jobs[j].get("needs") == "fuzz-journal" for j in filing), f"writers {writers}, filing jobs {filing}")
    claim("S8 main", all("github.ref == 'refs/heads/main'" in str(job.get("if", "")) for job in jobs.values()), "a job without the main-only if")
    fj = jobs["fuzz-journal"]
    steps = fj["steps"]
    limits = [s.get("timeout-minutes") for s in steps]
    run_step = [s for s in steps if "fuzz_journal.py run " in str(s.get("run", ""))]
    min_step = [s for s in steps if "fuzz_journal.py minimise " in str(s.get("run", ""))]
    box = (run_step[0].get("env") or {}).get("FBX_FUZZ_TIME_BOX") if len(run_step) == 1 else None
    claim("S11 box positive", box is None or (str(box).isdigit() and int(box) > 0), f"the run step's FBX_FUZZ_TIME_BOX is {box!r}, not a positive number of seconds")
    try:
        c = boxed(box)
    except SystemExit as e:
        c = {n: None for n in BOXED}
        claim("S11 box", False, f"FBX_FUZZ_TIME_BOX {box!r} is refused: {e}")
    for bad in ("0", "-5", "abc", ""):
        try:
            boxed(bad)
            refused = ""
        except SystemExit as e:
            refused = str(e)
        claim(f"S11 box {bad!r} refused", "FBX_FUZZ_TIME_BOX" in refused and "positive" in refused, f"FBX_FUZZ_TIME_BOX={bad!r} gave {refused!r}")
    claim("S11 box read", boxed(12000)["TIME_BOX"] == 12000 and boxed(None)["TIME_BOX"] == 14400, "FBX_FUZZ_TIME_BOX does not set the time box, or unset it is not 14400 s")
    claim("S8 time box", isinstance(c["TIME_BOX"], int) and fj["timeout-minutes"] * 60 >= c["TIME_BOX"] + 3600, f"timeout {fj['timeout-minutes']} min for a {c['TIME_BOX']} s box")
    ok = all(isinstance(v, int) for v in c.values()) and all(isinstance(v, int) and not isinstance(v, bool) and v > 0 for v in limits) and len(run_step) == 1 and len(min_step) == 1
    if ok:
        ok = (c["RUN_SECONDS"] == c["BUILD_SECONDS"] + c["TIME_BOX"] + c["FUZZ_GRACE"] + c["REPLAY_FILES"] * c["REPLAY_SECONDS"]
              and c["MINIMISE_SECONDS"] == len(fuzz_journal.TARGETS) * c["CMIN_SECONDS"] + c["TMIN_FILES"] * c["TMIN_SECONDS"] + c["TIDY_SECONDS"]
              and run_step[0]["timeout-minutes"] * 60 >= c["RUN_SECONDS"]
              and min_step[0]["timeout-minutes"] * 60 >= c["MINIMISE_SECONDS"]
              and sum(limits) * 60 + c["MARGIN_SECONDS"] <= fj["timeout-minutes"] * 60)
    claim("S11 budget", ok, f"constants {c}, step limits {limits}, job {fj['timeout-minutes']} min")
    claim("S11 output", fj.get("outputs", {}).get("outcome") == "${{ steps.minimise.outputs.outcome || steps.run.outputs.outcome }}", f"outputs {fj.get('outputs')}")
    home = [s.get("env", {}).get("FBX_FUZZ_HOME") for s in jobs["fuzz-journal"]["steps"] if "fuzz_journal.py run" in str(s.get("run", ""))]
    claim("S8 home", home == ["/srv/data/fbx-fuzz"], f"FBX_FUZZ_HOME {home}")
    home = [s.get("env", {}).get("FBX_FUZZ_HOME") for s in steps if "fuzz_journal.py minimise " in str(s.get("run", ""))]
    claim("S8 home minimise", home == ["/srv/data/fbx-fuzz"], f"FBX_FUZZ_HOME {home}")

    if fails:
        for f in fails:
            print(f"FAIL {f}")
        sys.exit(f"{len(fails)} failed, {passes} passed")
    print(f"PASS: the journal fuzz run, its signatures and its filing hold on recorded libFuzzer reports and a stand-in GitHub ({passes} claims)")


if __name__ == "__main__":
    if sys.argv[1:] == ["real"]:
        real()
    elif sys.argv[1:]:
        sys.exit("usage: fuzz_journal_selftest.py [real]")
    else:
        main()
