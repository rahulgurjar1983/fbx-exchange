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
HOSTED_JOB_MINUTES = 360
SHA = "349184bf" + "0" * 32
TOKEN = audit.TOKEN
REPO = audit.REPO
MARKER = "SECRET-INPUT-BYTES-0123"
RUNNER_HOME = "/home/runner/work/_temp/fbx-fuzz"
RECIPIENTS = ROOT / "fuzz" / "crash-recipients.txt"
CORPUS_PATH = "${{ runner.temp }}/fbx-fuzz/journal/${{ matrix.target }}/corpus"
SEALED_PATH = "${{ runner.temp }}/fuzz-journal-sealed/${{ matrix.target }}/crashes.tar.age"
UPLOAD = "actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9"
DOWNLOAD = "actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333"

FAKE_AGE = """#!{python} -I
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
with open(os.environ["FAKE_LOG"], "a") as log:
    log.write(json.dumps(["age", *args]) + "\\n")
if os.environ.get("FAKE_AGE_EXIT"):
    sys.exit(int(os.environ["FAKE_AGE_EXIT"]))
if len(args) != 5 or args[0] != "-R" or args[2] != "-o":
    print("unexpected age call: " + " ".join(args), file=sys.stderr)
    sys.exit(99)
keys = [k for k in Path(args[1]).read_text().split() if k.startswith("age1")]
data = Path(args[4]).read_bytes()
if os.environ.get("FAKE_AGE_INPUT"):
    Path(os.environ["FAKE_AGE_INPUT"]).write_bytes(data)
Path(args[3]).write_bytes(b"age-encryption.org/v1\\n" + b"".join(b"-> X25519 stand-in\\n" for _ in keys) + b"--- stand-in\\n" + bytes(b ^ 0x5A for b in data))
"""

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
        age = self.bin / "age"
        age.write_text(FAKE_AGE.format(python=sys.executable))
        age.chmod(0o755)
        self.sealed = self.dir / "sealed" / "crashes.tar.age"

    def env(self, **extra):
        env = {
            "PATH": str(self.bin),
            "FAKE_LOG": str(self.log),
            "FAKE_NIGHTLY": fuzz_journal.NIGHTLY,
            "FAKE_CARGO_FUZZ": fuzz_journal.CARGO_FUZZ,
            "FAKE_REPORT": str(FIXTURES / "w1-panic.log"),
            "FAKE_MARKER": MARKER,
            "FBX_FUZZ_HOME": str(self.home),
            "FBX_FUZZ_FIRST_RUN": "1",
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

    def minimise(self, target="record_line", **extra):
        env = self.env(**extra)
        self.attempt -= 1
        return subprocess.run([sys.executable, "-I", str(SCRIPT), "minimise", target, str(self.outcome)], capture_output=True, text=True, env=env, cwd=self.dir)

    def seal(self, target="record_line", **extra):
        env = self.env(**{"GITHUB_RUN_ATTEMPT": str(self.attempt - 1), **extra})
        self.attempt -= 1
        return subprocess.run([sys.executable, "-I", str(SCRIPT), "seal", target, str(self.sealed)], capture_output=True, text=True, env=env, cwd=self.dir)

    def calls(self):
        return [json.loads(line) for line in self.log.read_text().splitlines()]


def corpus_source(gh, target="record_line", ref="refs/heads/main", api=None):
    env = {
        "PATH": "/usr/bin:/bin",
        "GITHUB_TOKEN": TOKEN,
        "GITHUB_REPOSITORY": REPO,
        "GITHUB_API_URL": api or gh.url,
        "GITHUB_REF": ref,
    }
    return subprocess.run([sys.executable, "-I", str(SCRIPT), "corpus-source", target], capture_output=True, text=True, env=env)


def artifact(name, run_id, created, expired=False, branch="main", fork=False):
    a = json.loads((FIXTURES / "artifacts.json").read_text())["artifacts"][0]
    a.update({"name": name, "expired": expired, "created_at": created, "id": run_id + 1})
    a["workflow_run"] = dict(a["workflow_run"], id=run_id, head_branch=branch, head_repository_id=a["workflow_run"]["repository_id"] + (1 if fork else 0))
    return a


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
    path = f"{RUNNER_HOME}/journal/{target}/crashes/{SHA}-777-1/crash-{'a' * 40}"
    small = f"{RUNNER_HOME}/journal/{target}/crashes/{SHA}-777-1/work/minimized-crash-{'a' * 40}"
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
        need = [SHA, fuzz_journal.NIGHTLY, f"cargo-fuzz {fuzz_journal.CARGO_FUZZ}", "record_line", "panic", "0123456789ab",
                f"`journal/record_line/crashes/{SHA}-777-1/crash-{'a' * 40}`", f"`journal/record_line/crashes/{SHA}-777-1/work/minimized-crash-{'a' * 40}`",
                "`fuzz-journal-crashes-record_line`", "`crashes.tar.age`", "`fuzz/crash-recipients.txt`", "90 days",
                f"`gh run download 777 -R {REPO} -n fuzz-journal-crashes-record_line`", "`age -d -i ", "crashes.tar.age | tar -x`",
                f"`cargo +{fuzz_journal.NIGHTLY} fuzz run --fuzz-dir fuzz record_line journal/record_line/crashes/{SHA}-777-1/work/minimized-crash-{'a' * 40}`"]
        claim("S4 facts", all(n in body for n in need), f"missing {[n for n in need if n not in body]}")
        claim("S4 not on the runner", "on the runner" not in body and RUNNER_HOME not in body, "the body points at the runner, which is gone when the job ends")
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
        r = file(gh, outcome(crash() | {"input": f"{RUNNER_HOME}/../../etc/passwd"}))
        claim("S4 path", r.returncode != 0, out(r))
        before = len(gh.requests)
        r = file(gh, outcome(crash() | {"input": f"{RUNNER_HOME}/elsewhere/crash-{'a' * 40}"}))
        claim("S4 path outside the run's crashes", r.returncode != 0 and len(gh.requests) == before, out(r))

        gh.artifacts = [
            artifact("fuzz-journal-corpus-record_line", 501, "2026-12-27T13:00:00Z", expired=True),
            artifact("fuzz-journal-corpus-record_line", 502, "2026-12-27T12:00:00Z", branch="feature"),
            artifact("fuzz-journal-corpus-record_line", 503, "2026-12-27T11:00:00Z", fork=True),
            artifact("fuzz-journal-corpus-segment_bytes", 504, "2026-12-27T10:00:00Z"),
            artifact("fuzz-journal-corpus-record_line", 505, "2026-12-25T09:00:00Z"),
            artifact("fuzz-journal-corpus-record_line", 506, "2026-12-26T09:00:00Z"),
        ]
        r = corpus_source(gh)
        claim("S14 newest corpus", r.returncode == 0 and r.stdout.strip() == "506", out(r))
        r = corpus_source(gh, target="chain_replay")
        claim("S14 no corpus", r.returncode == 0 and r.stdout.strip() == "", out(r))
        gh.artifacts = gh.artifacts[:4]
        r = corpus_source(gh)
        claim("S14 only an expired, a branch's and a fork's corpus", r.returncode == 0 and r.stdout.strip() == "", out(r))
        r = corpus_source(gh, ref="refs/heads/feature")
        claim("S14 main only", r.returncode == 2 and not r.stdout.strip() and "not refs/heads/main" in r.stderr, out(r))
        r = corpus_source(gh, target="nonesuch")
        claim("S14 unknown target", r.returncode == 2 and not r.stdout.strip() and "'nonesuch' is not one of" in r.stderr, out(r))
        r = corpus_source(gh, api="http://127.0.0.1:9")
        claim("S14 no answer", r.returncode == 2 and not r.stdout.strip() and "GitHub could not be asked GET" in r.stderr, out(r))
        checked = subprocess.run([sys.executable, "-I", str(ROOT / "deploy" / "aws" / "age-recipients.py"), str(RECIPIENTS)], capture_output=True, text=True)
        claim("S15 recipients", checked.returncode == 0, out(checked))

        box = Box(tmp, "run")
        r = box.run("run", "record_line", str(box.outcome), FAKE_CRASH_TARGET="record_line")
        early = json.loads(box.outcome.read_text()) if box.outcome.exists() else {}
        claim("S11 outcome first", len(early.get("crashes", [])) == 1 and not [c for c in box.calls() if c[1:3] in (["fuzz", "cmin"], ["fuzz", "tmin"])], out(r) + f" outcome {early}")
        m = box.minimise("record_line")
        o = json.loads(box.outcome.read_text()) if box.outcome.exists() else {}
        got = o.get("crashes", [])
        claim("S6 run", r.returncode == 0 and m.returncode == 0 and len(got) == 1 and got[0]["kind"] == "panic" and got[0]["signature"] == w1[1] and got[0]["minimised"] and got[0]["reproduced"], out(r) + out(m))
        calls = box.calls()
        ran = [c for c in calls if c[1:3] == ["fuzz", "run"] and any(a.startswith("-max_total_time=") for a in c)]
        claim("S6 time box", len(ran) == 1 and all(f"-max_total_time={fuzz_journal.TIME_BOX}" in c and f"-fork={fuzz_journal.FORKS}" in c for c in ran) and fuzz_journal.TIME_BOX == 14400, f"{len(ran)} long runs, {fuzz_journal.TIME_BOX} s")
        corpus = [c for c in ran if str(box.home / "journal" / c[7] / "corpus") in c]
        claim("S6 corpus", len(corpus) == 1, "a long run not on the data disk's corpus")
        claim("S6 cmin", len([c for c in calls if c[1:3] == ["fuzz", "run"] and "-merge=1" in c and c[8].endswith("/corpus.next")]) == 1, "a corpus not minimised")
        claim("S6 no bytes", MARKER not in box.outcome.read_text() if box.outcome.exists() else False, "the outcome carries input bytes")
        plain = box.dir / "age-input.tar"
        sealed = box.seal("record_line", FAKE_AGE_INPUT=str(plain))
        members = []
        if plain.is_file():
            import tarfile
            with tarfile.open(plain) as t:
                members = t.getnames()
        stamp = f"journal/record_line/crashes/{SHA}-777-1"
        ages = [c for c in box.calls() if c[0] == "age"]
        head = box.sealed.read_bytes() if box.sealed.is_file() else b""
        claim("S15 seal", sealed.returncode == 0 and sealed.stdout.strip() == "true" and head.startswith(b"age-encryption.org/v1\n") and MARKER.encode() not in head
              and len(ages) == 1 and ages[0][1:3] == ["-R", str(RECIPIENTS)] and f"{stamp}/crash-{'a' * 40}" in members and f"{stamp}/work/fuzz.log" in members
              and f"{stamp}/work/minimized-crash-{'a' * 40}" in members
              and not [p for p in box.sealed.parent.iterdir() if p != box.sealed], out(sealed) + f" members {members}, age calls {ages}")
        failing = box.seal("record_line", FAKE_AGE_EXIT="1")
        claim("S15 age fails", failing.returncode == 2 and not box.sealed.exists() and not failing.stdout.strip() and "age could not seal" in failing.stderr, out(failing))
        (box.bin / "age").rename(box.dir / "age-aside")
        missing = box.seal("record_line")
        (box.dir / "age-aside").rename(box.bin / "age")
        claim("S15 no age", missing.returncode == 2 and not box.sealed.exists() and "age is required" in missing.stderr, out(missing))
        v = subprocess.run([sys.executable, "-I", str(SCRIPT), "verdict", str(box.outcome)], capture_output=True, text=True)
        claim("S6 verdict", v.returncode == 1 and "record_line panic" in v.stdout, out(v))
        r = box.run("run", "record_line", str(box.outcome), FAKE_FAIL_TARGET="record_line")
        o = json.loads(box.outcome.read_text()) if box.outcome.exists() else {}
        got = o.get("crashes", [])
        failures = o.get("failures", [])
        claim("S10 outcome", len(got) == 0 and len(failures) == 1 and "record_line (exit 1)" in failures[0], out(r) + f" outcome {o}")
        v = subprocess.run([sys.executable, "-I", str(SCRIPT), "verdict", str(box.outcome)], capture_output=True, text=True)
        claim("S10 verdict", v.returncode == 1 and "record_line (exit 1)" in v.stdout, out(v))
        r = box.run("run", "record_line", str(box.outcome))
        m = box.minimise("record_line")
        v = subprocess.run([sys.executable, "-I", str(SCRIPT), "verdict", str(box.outcome)], capture_output=True, text=True)
        claim("S6 clean", r.returncode == 0 and m.returncode == 0 and v.returncode == 0, out(r) + out(m) + out(v))
        before = len([c for c in box.calls() if c[0] == "age"])
        sealed = box.seal("record_line")
        claim("S15 nothing to seal", sealed.returncode == 0 and sealed.stdout.strip() == "false" and not box.sealed.exists()
              and len([c for c in box.calls() if c[0] == "age"]) == before, out(sealed))

        outcomes_dir = Path(tmp) / "collected"
        for target in fuzz_journal.TARGETS:
            (outcomes_dir / target).mkdir(parents=True)
        (outcomes_dir / "record_line" / "outcome.json").write_text(outcome(crash("record_line")))
        (outcomes_dir / "segment_bytes" / "outcome.json").write_text(outcome(failures=["segment_bytes (exit 1)"]))
        (outcomes_dir / "chain_replay" / "outcome.json").write_text(outcome())
        col = subprocess.run([sys.executable, "-I", str(SCRIPT), "collect", str(outcomes_dir)], capture_output=True, text=True)
        try:
            combined = json.loads(col.stdout) if col.returncode == 0 else {}
        except ValueError:
            combined = {}
        claim("S10 collect", col.returncode == 0 and len(combined.get("crashes", [])) == 1 and combined["crashes"][0]["target"] == "record_line" and combined.get("failures") == ["segment_bytes (exit 1)"], out(col) + f" outcome {combined}")
        combined_file = Path(tmp) / "combined.json"
        combined_file.write_text(col.stdout)
        v = subprocess.run([sys.executable, "-I", str(SCRIPT), "verdict", str(combined_file)], capture_output=True, text=True)
        claim("S10 collect verdict", v.returncode == 1 and "record_line panic" in v.stdout and "segment_bytes (exit 1)" in v.stdout, out(v))
        (outcomes_dir / "chain_replay" / "outcome.json").unlink()
        col = subprocess.run([sys.executable, "-I", str(SCRIPT), "collect", str(outcomes_dir)], capture_output=True, text=True)
        try:
            missing = json.loads(col.stdout) if col.returncode == 0 else {}
        except ValueError:
            missing = {}
        claim("S10 collect missing", col.returncode == 0 and any("chain_replay" in f and "no outcome" in f for f in missing.get("failures", [])), out(col) + f" outcome {missing}")
        none_dir = Path(tmp) / "collected-none"
        for target in fuzz_journal.TARGETS:
            (none_dir / target).mkdir(parents=True)
        col = subprocess.run([sys.executable, "-I", str(SCRIPT), "collect", str(none_dir)], capture_output=True, text=True)
        claim("S10 collect none", col.returncode == 0 and col.stdout.strip() == "", out(col))

        swap = Box(tmp, "swap")
        runs = [swap.run("run", t, str(swap.outcome)) for t in fuzz_journal.TARGETS]
        plant_old(swap.home)
        mini = [swap.minimise(t) for t in fuzz_journal.TARGETS]
        merges = [c for c in swap.calls() if c[1:3] == ["fuzz", "run"] and "-merge=1" in c]
        claim("S9 swap", all(r.returncode == 0 for r in runs) and all(m.returncode == 0 for m in mini) and corpora(swap.home) == {t: ["merged"] for t in fuzz_journal.TARGETS} and not beside(swap.home), out(mini[-1]) + f" corpora {corpora(swap.home)}, beside {beside(swap.home)}")
        claim("S9 beside", len(merges) == 3 and all(c[8] == str(swap.home / "journal" / c[7] / "corpus.next") and c[9] == str(swap.home / "journal" / c[7] / "corpus") for c in merges) and not [c for c in swap.calls() if c[1:3] == ["fuzz", "cmin"]], f"merges {merges[:1]}")
        for what, extra in (("merge exit 1", {"FAKE_MERGE_EXIT": "1"}), ("empty merge", {"FAKE_MERGE_EMPTY": "1"}), ("corpus.next does not replay", {"FAKE_NEXT_REPLAY_EXIT": "1"})):
            kept = Box(tmp, "kept-" + what.replace(" ", "-").replace(".", "-"))
            runs = [kept.run("run", t, str(kept.outcome)) for t in fuzz_journal.TARGETS]
            plant_old(kept.home)
            mini = [kept.minimise(t, **extra) for t in fuzz_journal.TARGETS]
            o = json.loads(kept.outcome.read_text()) if kept.outcome.exists() else {}
            v = subprocess.run([sys.executable, "-I", str(SCRIPT), "verdict", str(kept.outcome)], capture_output=True, text=True)
            claim(f"S9 {what}", all(r.returncode == 0 for r in runs) and all(m.returncode == 0 for m in mini) and corpora(kept.home) == {t: ["old"] for t in fuzz_journal.TARGETS} and not beside(kept.home) and len([f for f in o.get("failures", []) if "corpus" in f]) == 3 and v.returncode == 1, out(mini[-1]) + f" corpora {corpora(kept.home)}, beside {beside(kept.home)}, failures {o.get('failures')}")
        cut = Box(tmp, "cut")
        prev = cut.home / "journal" / "record_line" / "corpus.prev"
        prev.mkdir(parents=True)
        (prev / "kept").write_text("kept")
        nxt = cut.home / "journal" / "segment_bytes" / "corpus.next"
        nxt.mkdir(parents=True)
        (nxt / "half").write_text("half")
        runs = [cut.run("run", t, str(cut.outcome)) for t in fuzz_journal.TARGETS]
        claim("S9 repair", all(r.returncode == 0 for r in runs) and corpora(cut.home)["record_line"] == ["kept"] and corpora(cut.home)["segment_bytes"] == [] and not beside(cut.home), out(runs[-1]) + f" corpora {corpora(cut.home)}, beside {beside(cut.home)}")

        keep = Box(tmp, "keep")
        old_runs = keep.home / "journal" / "record_line" / "crashes"
        for i in range(16):
            d = old_runs / f"{'b' * 40}-{i}-1"
            (d / "work").mkdir(parents=True)
            (d / "work" / "fuzz.log").write_text("log")
            os.utime(d, (1_700_000_000 + i * 86400, 1_700_000_000 + i * 86400))
        r = keep.run("run", "record_line", str(keep.outcome))
        seeds = keep.home / "journal" / "seeds"
        claim("S12 seeds after run", r.returncode == 0 and not (seeds.exists() and any(seeds.iterdir())), out(r) + f" seeds {sorted(p.name for p in seeds.glob('*'))}")
        (seeds / "cut-off-run" / "record_line").mkdir(parents=True)
        (seeds / "cut-off-run" / "record_line" / "seed").write_text("seed")
        m = keep.minimise("record_line")
        kept_runs = sorted(p.name for p in old_runs.iterdir())
        claim("S12 seeds left before", m.returncode == 0 and not (seeds.exists() and any(seeds.iterdir())), out(m) + f" seeds {sorted(p.name for p in seeds.glob('*'))}")
        claim("S12 keep 14", const("KEEP_RUNS") == 14 and len(kept_runs) == 14 and f"{SHA}-777-{keep.attempt - 1}" in kept_runs and f"{'b' * 40}-2-1" not in kept_runs and f"{'b' * 40}-3-1" in kept_runs, f"kept {kept_runs}")
        big = Box(tmp, "big")
        r = big.run("run", "record_line", str(big.outcome))
        with open(big.home / "big", "wb") as f:
            f.truncate(21 * 2**30)
        m = big.minimise("record_line")
        o = json.loads(big.outcome.read_text()) if big.outcome.exists() else {}
        v = subprocess.run([sys.executable, "-I", str(SCRIPT), "verdict", str(big.outcome)], capture_output=True, text=True)
        claim("S12 cap", const("HOME_CAP_BYTES") == 20 * 2**30 and o.get("home_bytes", 0) > 21 * 2**30 - 1 and any("over its cap of 21474836480" in f for f in o.get("failures", [])) and v.returncode == 1, out(m) + out(v) + f" home_bytes {o.get('home_bytes')}")

        many = Box(tmp, "many")
        r = many.run("run", "record_line", str(many.outcome), FAKE_CRASH_TARGET="record_line", FAKE_CRASHES="40")
        o = json.loads(many.outcome.read_text()) if many.outcome.exists() else {}
        cap = const("REPLAY_FILES")
        claim("S11 replay cap", cap == 30 and len(replays(many.calls())) == cap and len(o.get("crashes", [])) == cap and len(o.get("unreplayed", [])) == 10 and any("not replayed" in f for f in o.get("failures", [])), out(r) + f" {len(replays(many.calls()))} replays, outcome keys {sorted(o)}")
        m = many.minimise("record_line")
        claim("S11 one tmin per signature", m.returncode == 0 and len(tmin_calls(many.calls())) == 1, out(m) + f" {len(tmin_calls(many.calls()))} tmin calls")
        distinct = Box(tmp, "distinct")
        r = distinct.run("run", "record_line", str(distinct.outcome), FAKE_CRASH_TARGET="record_line", FAKE_CRASHES="8", FAKE_DISTINCT="1")
        m = distinct.minimise("record_line")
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
        nocorpus = Box(tmp, "nocorpus")
        r = nocorpus.run("run", "record_line", str(nocorpus.outcome), FBX_FUZZ_FIRST_RUN=None)
        claim("S6 corpus missing", r.returncode == 2 and not nocorpus.outcome.exists() and "was not restored" in r.stderr, out(r))
        r = nocorpus.run("run", "record_line", str(nocorpus.outcome), FBX_FUZZ_FIRST_RUN="true")
        claim("S6 first run true", r.returncode == 0 and nocorpus.outcome.exists() and (nocorpus.home / "journal" / "record_line" / "corpus").is_dir(), out(r))
        r = nocorpus.run("run", "record_line", str(nocorpus.outcome))
        claim("S6 restored corpus", r.returncode == 0 and nocorpus.outcome.exists(), out(r))
        shutil.rmtree(nocorpus.home / "journal" / "record_line" / "corpus")
        r = nocorpus.run("run", "record_line", str(nocorpus.outcome), FBX_FUZZ_FIRST_RUN=None)
        claim("S6 lost corpus", r.returncode == 2 and not nocorpus.outcome.exists() and "was not restored" in r.stderr, out(r))
        falsebox = Box(tmp, "falsebox")
        r = falsebox.run("run", "record_line", str(falsebox.outcome), FBX_FUZZ_FIRST_RUN="false")
        claim("S6 first run false", r.returncode == 2 and not falsebox.outcome.exists() and "was not restored" in r.stderr, out(r))
        for what, extra in (("no FBX_FUZZ_HOME", {"FBX_FUZZ_HOME": None}), ("a missing FBX_FUZZ_HOME", {"FBX_FUZZ_HOME": str(box.dir / "absent")}), ("cargo-fuzz 0.13.1", {"FAKE_CARGO_FUZZ": "0.13.1"}), ("no nightly", {"FAKE_NIGHTLY": "nightly-2000-01-01"})):
            r = box.run("run", "record_line", str(box.outcome), **extra)
            claim(f"S6 {what}", r.returncode == 2 and not box.outcome.exists(), out(r))
        r = box.run("run", "record_line", str(box.outcome), GITHUB_RUN_ATTEMPT="2")
        claim("S6 same attempt", r.returncode == 2 and not box.outcome.exists(), out(r))
        r = box.run("run", "record_line", str(box.outcome), GITHUB_REF="refs/heads/feature")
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
    claim("S8 writer", writers == ["fuzz-journal-file"], f"writers {writers}")
    claim("S8 main", all("github.ref == 'refs/heads/main'" in str(job.get("if", "")) for job in jobs.values()), "a job without the main-only if")
    claim("S8 time box", jobs["fuzz-journal"]["timeout-minutes"] * 60 >= fuzz_journal.TIME_BOX + 3600, f"timeout {jobs['fuzz-journal']['timeout-minutes']} min for a {fuzz_journal.TIME_BOX} s box")
    fj = jobs["fuzz-journal"]
    steps = fj["steps"]
    limits = [s.get("timeout-minutes") for s in steps]
    run_step = [s for s in steps if "fuzz_journal.py run " in str(s.get("run", ""))]
    min_step = [s for s in steps if "fuzz_journal.py minimise " in str(s.get("run", ""))]
    names = ("BUILD_SECONDS", "TIME_BOX", "FUZZ_GRACE", "REPLAY_FILES", "REPLAY_SECONDS", "RUN_SECONDS", "CMIN_SECONDS", "TMIN_FILES", "TMIN_SECONDS", "TIDY_SECONDS", "MINIMISE_SECONDS", "MARGIN_SECONDS")
    c = {n: const(n) for n in names}
    ok = all(isinstance(v, int) for v in c.values()) and all(isinstance(v, int) and not isinstance(v, bool) and v > 0 for v in limits) and len(run_step) == 1 and len(min_step) == 1
    if ok:
        ok = (c["RUN_SECONDS"] == c["BUILD_SECONDS"] + c["TIME_BOX"] + c["FUZZ_GRACE"] + c["REPLAY_FILES"] * c["REPLAY_SECONDS"]
              and c["MINIMISE_SECONDS"] == c["CMIN_SECONDS"] + c["TMIN_FILES"] * c["TMIN_SECONDS"] + c["TIDY_SECONDS"]
              and c["TIME_BOX"] == 14400
              and run_step[0]["timeout-minutes"] * 60 >= c["RUN_SECONDS"]
              and min_step[0]["timeout-minutes"] * 60 >= c["MINIMISE_SECONDS"]
              and sum(limits) * 60 + c["MARGIN_SECONDS"] <= fj["timeout-minutes"] * 60)
    claim("S11 budget", ok, f"constants {c}, step limits {limits}, job {fj['timeout-minutes']} min")
    claim("S11 hosted cap", fj["timeout-minutes"] <= HOSTED_JOB_MINUTES, f"timeout {fj['timeout-minutes']} min, over the {HOSTED_JOB_MINUTES} min hosted job limit")
    target_matrix = ((fj.get("strategy") or {}).get("matrix") or {}).get("target")
    claim("S11 matrix", target_matrix == fuzz_journal.TARGETS and (fj.get("strategy") or {}).get("fail-fast") is False, f"matrix {fj.get('strategy')}")
    combined = [f"{j} {s.get('uses')}" for j, job in jobs.items() for s in job.get("steps") or [] if str(s.get("uses", "")).startswith("actions/cache@")]
    claim("S11 no post-step save", not combined, f"steps {combined} save only in a post step that runs on success, so a failed leg would keep nothing")
    saves = [s for s in steps if str(s.get("uses", "")).startswith("actions/cache/save@")]
    cached = [s for s in steps if str(s.get("uses", "")).startswith("actions/cache") and "/fbx-fuzz/" in str((s.get("with") or {}).get("path", ""))]
    claim("S11 no corpus in the cache", not cached, f"steps {[s.get('name') for s in cached]} keep the corpus in the Actions cache, which evicts by last access")
    at = {id(s): i for i, s in enumerate(steps)}
    verdict_step = [s for s in steps if "fuzz_journal.py verdict " in str(s.get("run", ""))]
    source = [s for s in steps if s.get("id") == "corpus_source"]
    src = source[0] if len(source) == 1 else {}
    claim("S14 corpus source", src.get("run", "").splitlines() == ['run_id="$(python3 -I check/fuzz_journal.py corpus-source "${{ matrix.target }}")"', "printf 'run-id=%s\\n' \"$run_id\" >> \"$GITHUB_OUTPUT\""]
          and (src.get("env") or {}).get("GITHUB_TOKEN") == "${{ github.token }}", f"corpus source step {src}")
    downloads = [s for s in steps if s.get("uses") == DOWNLOAD]
    dcfg = (downloads[0].get("with") or {}) if len(downloads) == 1 else {}
    claim("S11 corpus restore", len(downloads) == 1 and len(run_step) == 1 and len(source) == 1
          and downloads[0].get("if") == "${{ steps.corpus_source.outputs.run-id != '' }}"
          and dcfg == {"name": "fuzz-journal-corpus-${{ matrix.target }}", "path": CORPUS_PATH, "run-id": "${{ steps.corpus_source.outputs.run-id }}", "github-token": "${{ github.token }}"}
          and at[id(source[0])] < at[id(downloads[0])] < at[id(run_step[0])],
          f"download steps {len(downloads)}, inputs {dcfg}, if {downloads[0].get('if') if downloads else None}")
    claim("S11 artifact reader", fj.get("permissions") == {"actions": "read", "contents": "read"}, f"permissions {fj.get('permissions')}")
    uploads = [s for s in steps if s.get("uses") == UPLOAD]
    corpus_up = [s for s in uploads if (s.get("with") or {}).get("path") == CORPUS_PATH]
    ucfg = (corpus_up[0].get("with") or {}) if len(corpus_up) == 1 else {}
    claim("S11 corpus save", len(corpus_up) == 1 and len(min_step) == 1 and len(verdict_step) == 1 and run_step and run_step[0].get("id") == "run"
          and ucfg == {"name": "fuzz-journal-corpus-${{ matrix.target }}", "path": CORPUS_PATH, "retention-days": 90, "if-no-files-found": "error"}
          and corpus_up[0].get("if") == "${{ !cancelled() && steps.run.outcome == 'success' && (steps.corpus_source.outputs.run-id != '' || inputs.first_run) }}"
          and at[id(min_step[0])] < at[id(corpus_up[0])] < at[id(verdict_step[0])],
          f"corpus uploads {len(corpus_up)}, inputs {ucfg}, if {corpus_up[0].get('if') if corpus_up else None}")
    seal_step = [s for s in steps if s.get("id") == "seal"]
    sl = seal_step[0] if len(seal_step) == 1 else {}
    crash_up = [s for s in uploads if (s.get("with") or {}).get("path") == SEALED_PATH]
    kcfg = (crash_up[0].get("with") or {}) if len(crash_up) == 1 else {}
    age_step = [s for s in steps if "check/pilot_cert_apt_pins.json" in str(s.get("run", "")) and "sha256sum -c" in str(s.get("run", ""))]
    claim("S15 sealed crashes", len(seal_step) == 1 and len(crash_up) == 1 and len(age_step) == 1 and len(min_step) == 1
          and sl.get("if") == "${{ !cancelled() }}" and f'check/fuzz_journal.py seal "${{{{ matrix.target }}}}" "$RUNNER_TEMP/fuzz-journal-sealed/${{{{ matrix.target }}}}/crashes.tar.age"' in str(sl.get("run", ""))
          and "sealed=" in str(sl.get("run", "")) and (sl.get("env") or {}).get("FBX_FUZZ_HOME") == "${{ runner.temp }}/fbx-fuzz"
          and kcfg == {"name": "fuzz-journal-crashes-${{ matrix.target }}", "path": SEALED_PATH, "retention-days": 90, "if-no-files-found": "error"}
          and crash_up[0].get("if") == "${{ !cancelled() && steps.seal.outputs.sealed == 'true' }}"
          and at[id(age_step[0])] < at[id(seal_step[0])] and at[id(min_step[0])] < at[id(seal_step[0])] < at[id(crash_up[0])],
          f"seal steps {len(seal_step)}, crash uploads {len(crash_up)}, age steps {len(age_step)}, seal {sl}, upload {kcfg}")
    triggers = wf.get("on", wf.get(True, {}))
    inputs = (triggers.get("workflow_dispatch") or {}).get("inputs") or {}
    first = inputs.get("first_run") or {}
    fr_env = run_step[0].get("env", {}).get("FBX_FUZZ_FIRST_RUN") if run_step else None
    claim("S11 first run", first.get("type") == "boolean" and first.get("default") is False and fr_env == "${{ inputs.first_run }}", f"inputs {inputs}, run env {fr_env}")
    outcome_cache = [s for s in saves if "/fuzz-journal-outcomes/${{ matrix.target }}" in str((s.get("with") or {}).get("path", ""))]
    ocfg = (outcome_cache[0].get("with") or {}) if len(outcome_cache) == 1 else {}
    claim("S11 outcome cache", len(outcome_cache) == 1 and str(ocfg.get("key", "")) == "fuzz-journal-outcome-${{ github.run_id }}-${{ github.run_attempt }}-${{ matrix.target }}"
          and outcome_cache[0].get("if") == "${{ !cancelled() }}" and len(min_step) == 1 and at[id(min_step[0])] < at[id(outcome_cache[0])],
          f"outcome cache steps {len(outcome_cache)}, inputs {ocfg}")
    collect = jobs.get("fuzz-journal-collect") or {}
    csteps = collect.get("steps") or []
    ccaches = [s for s in csteps if str(s.get("uses", "")).startswith("actions/cache/restore@")]
    ckeys = sorted(str((s.get("with") or {}).get("key", "")) for s in ccaches)
    want_keys = sorted(f"fuzz-journal-outcome-${{{{ github.run_id }}}}-${{{{ github.run_attempt }}}}-{t}" for t in fuzz_journal.TARGETS)
    collect_run = [s for s in csteps if "fuzz_journal.py collect " in str(s.get("run", ""))]
    claim("S11 collect", collect.get("needs") == "fuzz-journal" and collect.get("outputs", {}).get("outcome") == "${{ steps.collect.outputs.outcome }}"
          and ckeys == want_keys and len(collect_run) == 1, f"collect needs {collect.get('needs')}, outputs {collect.get('outputs')}, keys {ckeys}")
    file_job = jobs["fuzz-journal-file"]
    fsteps = [s for s in file_job.get("steps", []) if "fuzz_journal.py file" in str(s.get("run", ""))]
    fenv = fsteps[0].get("env", {}) if len(fsteps) == 1 else {}
    claim("S11 file outcome", fenv.get("FBX_FUZZ_OUTCOME") == "${{ needs.fuzz-journal-collect.outputs.outcome }}"
          and fenv.get("FBX_FUZZ_RUN_RESULT") == "${{ needs.fuzz-journal.result }}", f"file env {fenv}")
    home = [s.get("env", {}).get("FBX_FUZZ_HOME") for s in jobs["fuzz-journal"]["steps"] if "fuzz_journal.py run" in str(s.get("run", ""))]
    claim("S8 home", home == ["${{ runner.temp }}/fbx-fuzz"], f"FBX_FUZZ_HOME {home}")
    home = [s.get("env", {}).get("FBX_FUZZ_HOME") for s in steps if "fuzz_journal.py minimise " in str(s.get("run", ""))]
    claim("S8 home minimise", home == ["${{ runner.temp }}/fbx-fuzz"], f"FBX_FUZZ_HOME {home}")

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
