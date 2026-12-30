import argparse
import ast
import collections
import contextlib
import copy
import io
import json
import os
import re
import subprocess
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(HERE))
import ci_classes
import upgrade_rehearsal as ur

FROM = "a" * 40
TO = "b" * 40
fails = []
total = 0


def need(ok, what):
    global total
    total += 1
    if not ok:
        fails.append(what)
        print(f"FAIL {what}")


def user(account, orders, usdt):
    return {"session": 200, "account": account, "whoami": 200, "orders_status": 200,
            "orders": {"orders": orders}, "balance_status": 200, "balance": {"usdt_available": usdt, "btc_available": "10000000"}}


def order(n):
    return {"order": n, "side": "buy", "price": 9_500_000, "lots": 2, "tif": "gtc"}


def snapshot(count, epoch, journal_versions, extra_columns=()):
    columns = ["journal.seq:bigint", "journal.line:text", "journal.hash:bytea", "account.account:bytea", "account.state:text", *extra_columns]
    return {
        "chain": f"count={count} max={count} gaps=0 bad_hash=0 bad_prev=0 gens=1 epochs=1..{epoch}",
        "accounts": "4",
        "api_keys": "2|0123456789abcdef0123456789abcdef",
        "refinery_journal": ",".join(str(v) for v in journal_versions),
        "refinery_identity": "1,2,3,4,5,6,7,8,9",
        "kratos_identities": "4",
        "kratos_sessions_active": "4",
        "lease": f"{epoch}|holder-{epoch}",
        "schema_journal": sorted(columns),
        "schema_identity": sorted(["api_key.id:bytea", "api_key.state:text"]),
        "users": {
            "alice": user("aa", [order(5), order(6)], "9000000000"),
            "bob": user("bb", [order(7)], "9500000000"),
            "carol": user("cc", [order(8)], "10000000000"),
            "dave": user("dd", [], "0"),
        },
    }


def probe(status=200, shape=(".a", ".b")):
    return {"status": status, "shape": sorted(shape), "headers": {"content-type": "application/json", "cache-control": "no-store"}}


def control():
    before = snapshot(100, 1, range(1, 21))
    after = snapshot(160, 2, range(1, 22), ["record_kind.note:text"])
    old = {"/v1/status": probe(), "/v1/live": probe(shape=(".live",)), "/v1/markets": probe(shape=(".reference", ".generation")),
           "uninvited_signup": {"status": 403, "answer": '{"code": "invite"}'}}
    new = copy.deepcopy(old)
    new["/v1/markets"]["shape"] = sorted([".reference", ".generation", ".mode"])
    facts = {
        "project": "fbx-rehearsal-x",
        "volumes": ["fbx-rehearsal-x_exchange-data", "fbx-rehearsal-x_minio", "fbx-rehearsal-x_postgres"],
        "volumes_before": ["fbx-rehearsal-x_minio", "fbx-rehearsal-x_postgres"],
        "volumes_declared": ["fbx-rehearsal-x_exchange-data", "fbx-rehearsal-x_minio", "fbx-rehearsal-x_postgres"],
        "to_image_id": "sha256:" + "1" * 64,
        "running_image_id": "sha256:" + "1" * 64,
        "restarts": "0",
        "from_start_s": 3.6,
        "bound_s": 60.0,
        "read_key_status": 200,
        "read_key_same": True,
        "trade_key_status": 200,
        "trade_key_orders": 1,
        "bob_orders_before": 1,
        "new_order_status": 200,
        "new_order_reply": "accepted",
        "probes_old": old,
        "probes_new": new,
        "env": "FBX_OPEN_REGISTRATION=false\nFBX_REGISTRATION_INVITES=/run/fbx-invites/invites\nFBX_LISTEN=127.0.0.1:8080\n",
        "ports": [8080, 8081],
        "published": "127.0.0.1:40000->8081/tcp",
        "log_bad": [],
        "final_chain": "count=170 max=170 gaps=0 bad_hash=0 bad_prev=0 gens=1 epochs=1..2",
    }
    return before, after, facts


def red(before, after, facts):
    return sorted(i for i, problems in ur.judge(before, after, facts).items() if problems)


def plant(name, expect, change):
    before, after, facts = control()
    change(before, after, facts)
    got = red(before, after, facts)
    need(got == sorted(expect), f"{name}: red checks {got}, want {sorted(expect)}")


def drop_column(before, after, facts):
    after["schema_journal"] = [c for c in after["schema_journal"] if c != "account.state:text"]


def retype_column(before, after, facts):
    after["schema_journal"] = [c.replace("journal.line:text", "journal.line:jsonb") for c in after["schema_journal"]]


def drop_table(before, after, facts):
    after["schema_identity"] = []


def lose_session(before, after, facts):
    after["users"]["alice"]["whoami"] = 401
    after["users"]["alice"]["session"] = 401
    after["kratos_sessions_active"] = "3"


def lose_order(before, after, facts):
    after["users"]["alice"]["orders"]["orders"] = [order(5)]


def change_balance(before, after, facts):
    after["users"]["dave"]["balance"]["usdt_available"] = "10000000000"


def open_signup(before, after, facts):
    facts["env"] = facts["env"].replace("FBX_OPEN_REGISTRATION=false", "FBX_OPEN_REGISTRATION=true")
    facts["probes_new"]["uninvited_signup"] = {"status": 200, "answer": '{"state": "sent_email"}'}


def public_listener(before, after, facts):
    facts["env"] += "FBX_OPERATOR_LISTEN=0.0.0.0:9000\n"
    facts["ports"] = [8080, 8081, 9000]
    facts["published"] += ", 0.0.0.0:9000->9000/tcp"


def releases():
    global total
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp) / "repo"

        def g(*a):
            r = subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@invalid", "-c", "commit.gpgsign=false", *a],
                               capture_output=True, text=True, check=True)
            return r.stdout.strip()

        (repo / "deploy" / "aws").mkdir(parents=True)
        subprocess.run(["git", "init", "-q", "-b", "main", str(repo)], check=True)
        (repo / "x").write_text("1")
        g("add", "-A")
        g("commit", "-q", "-m", "one")
        one = g("rev-parse", "HEAD")
        (repo / "x").write_text("2")
        g("add", "-A")
        g("commit", "-q", "-m", "two")
        two = g("rev-parse", "HEAD")
        release = repo / "deploy" / "aws" / "pilot-release"

        def refused(text, args, what):
            if text is None:
                release.unlink(missing_ok=True)
            else:
                release.write_text(text)
            try:
                ur.release_pair(repo, *args)
            except ur.Refusal:
                need(True, what)
                return
            need(False, what)

        release.write_text(one + "\n")
        need(ur.release_pair(repo, None, two) == (one, two), "the from release is the tracked file's commit, the to release the given commit")
        need(ur.release_pair(repo, None, one) == (one, one), "a to equal to the from release is a restart rehearsal, not an error")
        refused(None, (None, two), "no release file is refused")
        refused("", (None, two), "an empty release file is refused")
        refused(one[:12] + "\n", (None, two), "a short commit in the release file is refused")
        refused(one + "\n" + two + "\n", (None, two), "two commits in the release file are refused")
        refused("main\n", (None, two), "a branch name in the release file is refused")
        refused("f" * 40 + "\n", (None, two), "a release commit the clone does not have is refused")
        refused(two + "\n", (None, one), "a from release that is not an ancestor of to is refused (roll forward only)")
        refused(one + "\n", (None, "e" * 40), "a to commit the clone does not have is refused")
        refused(one + "\n", (None, "main"), "a to that is not a full commit is refused")


def wiring():
    ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text()
    need(re.search(r"^  upgrade-rehearsal:\n", ci, re.M) is not None, "ci.yml has the job upgrade-rehearsal")
    block = ci[ci.index("  upgrade-rehearsal:\n"):]
    block = block[:block.index("\n  ci-gate:")] if "\n  ci-gate:" in block else block
    need("python3 -I check/upgrade_rehearsal_selftest.py" in block, "the job runs this selftest first")
    need("python3 -I check/upgrade_rehearsal.py --plants" in block, "the job runs the rehearsal with the planted breaks")
    need("fetch-depth: 0" in block, "the job's checkout has the history the from release needs")
    gate = ci[ci.index("\n  ci-gate:"):]
    need("upgrade-rehearsal" in gate.split("steps:")[0], "ci-gate needs the job")
    classes, paths = ci_classes.load()
    need(classes.get("scheduled") == ["upgrade-rehearsal"], "class scheduled names the job and only it")
    need("upgrade-rehearsal" not in classes["full"], "a push to main leaves the planted breaks to the nightly run; upgrade-snapshots upgrades the pilot's release before each deploy")
    need("python3 -I check/upgrade_rehearsal_selftest.py" in ci[ci.index("\n  selftests:\n"):ci.index("\n  journal-tools:\n")] and "selftests" in classes["full"], "a FULL run tests the rehearsal's judge")
    others = sorted(c for c, jobs in classes.items() if "upgrade-rehearsal" in jobs and c != "scheduled")
    need(not others, f"no other class runs the job on a pull request: {others}")
    chosen, selected, skip, why = ci_classes.decide("pull_request", ["crates/fbx-core/src/lib.rs"], classes, paths)
    need("upgrade-rehearsal" in skip, "a FULL pull request skips the rehearsal")
    chosen, selected, skip, why = ci_classes.decide("schedule", [], classes, paths)
    need("upgrade-rehearsal" in selected and not skip, "the nightly run runs the rehearsal, and skips nothing")
    text = (ROOT / "deploy" / "aws" / "pilot-release").read_text() if (ROOT / "deploy" / "aws" / "pilot-release").exists() else ""
    need(re.fullmatch(r"[0-9a-f]{40}\n", text) is not None, "deploy/aws/pilot-release holds one commit")


class Clock:
    def __init__(self):
        self.now = 1000.0

    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds


def plant_sign_up_open(clock, answers, asked):
    def raw(method, path):
        seq = answers[path]
        st = seq[min(asked[path], len(seq) - 1)]
        asked[path] += 1
        body = {"state": "serving", "generation": 1} if st == 200 else {
            "code": "resuming", "state": "resuming", "outcome": "not_applied",
            "message": "journaling the scheduled times missed while down"}
        return st, {}, json.dumps(body).encode()

    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.env, r.stack = {"FBX_SEAL_INTERVAL_MS": "500"}, SimpleNamespace(env=None)
    r.compose = lambda *args, timeout=600: subprocess.CompletedProcess(args, 0, "", "")
    r.raw, r.monotonic, r.sleep = raw, clock.monotonic, clock.sleep
    real_monotonic, real_sleep = ur.time.monotonic, ur.time.sleep
    ur.time.monotonic, ur.time.sleep = clock.monotonic, clock.sleep
    try:
        r.plant_stage("sign_up_open")
    finally:
        ur.time.monotonic, ur.time.sleep = real_monotonic, real_sleep


def restart_plant_waits_for_the_exchange_to_catch_up():
    clock = Clock()
    answers = {"/v1/status": [200, 503] + [200] * 100, "/v1/markets": [200] * 200}
    asked = {"/v1/status": 0, "/v1/markets": 0}
    plant_sign_up_open(clock, answers, asked)
    need(asked["/v1/status"] > 2,
         f"the sign_up_open plant waits past its first 200 and the 503 resuming that follows it (asked /v1/status {asked['/v1/status']} times)")


def plants_seen(status_after_each_plant):
    clock = Clock()
    seen, asked = [], {"n": 0, "since_plant": 0}

    def raw(method, path):
        script = status_after_each_plant
        st = script[min(asked["since_plant"], len(script) - 1)]
        asked["since_plant"] += 1
        body = {"state": "serving", "generation": 1} if st == 200 else {
            "code": "resuming", "state": "resuming", "outcome": "not_applied",
            "message": "journaling the scheduled times missed while down"}
        return st, {}, json.dumps(body).encode()

    def plant(name):
        asked["since_plant"] = 0
        seen.append({"plant": name, "start": clock.now})

    def facts(stage):
        st, _, _ = r.status_answer()
        seen[-1].update(status=st, end=clock.now)
        return {}

    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.env, r.stack = {"FBX_SEAL_INTERVAL_MS": "500"}, SimpleNamespace(env=None)
    r.raw, r.monotonic, r.sleep = raw, clock.monotonic, clock.sleep
    r.plant_stage, r.facts, r.measure = plant, facts, lambda: {}
    names = list(ur.PLANTS)
    real = ur.judge, ur.report, ur.say
    ur.judge = lambda before, after, facts: {}
    ur.report = lambda results, stage: sorted(set().union(*(ur.PLANTS[n] for n in names[:names.index(stage.split()[1]) + 1])))
    ur.say = lambda *a: None
    try:
        r.run_plants({}, {}, 60.0)
    finally:
        ur.judge, ur.report, ur.say = real
    return seen


def each_plant_is_judged_once_the_exchange_is_serving_again():
    seen = plants_seen([503, 200])
    need(len(seen) == len(ur.PLANTS) and all(s["status"] == 200 for s in seen),
         f"a seal one interval late right after a plant (resuming once) is waited out before the plant's facts: {seen}")


def a_plant_that_never_serves_again_is_still_judged_within_the_bound():
    seen = plants_seen([503])
    need(len(seen) == len(ur.PLANTS) and all(s["status"] == 503 and s["end"] - s["start"] <= 61.0 for s in seen),
         f"a plant whose exchange never serves again is judged on what it shows after at most the bound, not a crash: {seen}")


def restart_plant_fails_naming_the_body_when_the_exchange_never_settles():
    clock = Clock()
    answers = {"/v1/status": [503], "/v1/markets": [200]}
    asked = {"/v1/status": 0, "/v1/markets": 0}
    try:
        plant_sign_up_open(clock, answers, asked)
    except SystemExit as e:
        message = str(e)
    else:
        message = ""
    need("resuming" in message and "journaling the scheduled times missed while down" in message,
         f"a restart whose exchange never settles fails within the bound, naming the 503 body: {message!r}")


def probes_name_the_refusal_body():
    body = {"code": "resuming", "state": "resuming", "outcome": "not_applied",
            "message": "journaling the scheduled times missed while down",
            "watermark": {"generation": 1, "seq": 10}}

    def raw(method, path):
        if path == "/v1/status":
            return 503, {}, json.dumps(body).encode()
        return 200, {}, json.dumps({"state": "serving"}).encode()

    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.raw = raw
    r.stack = SimpleNamespace(auth="auth")
    r.k = SimpleNamespace(Client=lambda auth: object())
    r.pil = SimpleNamespace(join=lambda client, email, password: (403, {"code": "invite", "message": "registration is by invitation"}))
    probe = r.probes()["/v1/status"]
    need(probe["status"] == 503 and probe.get("code") == "resuming" and probe.get("state") == "resuming"
         and probe.get("message") == body["message"],
         f"a refused status probe carries the body's code, state and message: {probe}")


def a_refusal_is_printed_whole():
    message = "journaling " + "x" * 600
    results = {i: [] for i in ur.CHECK_IDS}
    results["U13"] = [message]
    text = io.StringIO()
    with contextlib.redirect_stdout(text):
        ur.report(results, "plant")
    need(message in text.getvalue(),
         f"the report prints a refusal whole, not clipped: {len(text.getvalue())} chars")


def prune_staged():
    old, new, rolled = f"{'1' * 32}:4100", f"{'1' * 32}:11300", f"{'1' * 32}:18500"
    line = lambda at: f"start: from the snapshot at {at}, 0 passed over; compressed snapshots off"
    stage = lambda at, pruned: {"line": line(at), "pruned": f"snapshots: pruned {pruned}", "served_s": 3.5, "state_same": True}
    return {"bound_s": 60.0, "old": old, "old_format": 4, "new": new, "new_format": 5, "rolled": rolled, "rolled_format": 5,
            "record_format": 2,
            "stages": {"s2a": stage(old, "off"), "s2b": stage(old, "on"), "s2b_again": stage(new, "on"), "rollback": stage(new, "off")}}


def prune_plant(name, expect, change):
    f = prune_staged()
    change(f)
    got = sorted(i for i, why in ur.judge_prune(f).items() if why)
    need(got == sorted(expect), f"prune plant {name}: red {got}, want {sorted(expect)}")


def prune_stages():
    f = prune_staged()
    need(sorted(ur.judge_prune(f)) == sorted(ur.PRUNE_CHECK_IDS), "the prune judge answers for every prune check")
    need(all(not why for why in ur.judge_prune(f).values()), f"the prune control turns no check red: {ur.judge_prune(f)}")
    need(not set(ur.PRUNE_CHECK_IDS) & (set(ur.CHECK_IDS) | set(ur.ROLLBACK_CHECK_IDS)), "the prune checks have their own ids")
    prune_plant("a journal launched in record format 1", ["U28"], lambda f: f.update(record_format=1))
    prune_plant("the from release wrote encoding 5", ["U28"], lambda f: f.update(old_format=5))
    prune_plant("S2a started from the launch", ["U28"], lambda f: f["stages"]["s2a"].update(line="start: from the launch, 0 passed over; compressed snapshots off"))
    prune_plant("S2a pruning", ["U28"], lambda f: f["stages"]["s2a"].update(pruned="snapshots: pruned on"))
    prune_plant("S2b not pruning", ["U29"], lambda f: f["stages"]["s2b"].update(pruned="snapshots: pruned off"))
    prune_plant("S2b's hourly snapshot in encoding 4", ["U29"], lambda f: f.update(new_format=4))
    prune_plant("S2b's restart passed the switch over", ["U30"], lambda f: f["stages"]["s2b_again"].update(line=f"start: from the snapshot at {f['old']}, 1 passed over: {f['new']} (x); compressed snapshots off"))
    prune_plant("the rollback to S2a passed the switch over", ["U31"], lambda f: f["stages"]["rollback"].update(line=f"start: from the snapshot at {f['old']}, 1 passed over: {f['new']} (x); compressed snapshots off"))
    prune_plant("the rollback to S2a still pruning", ["U31"], lambda f: f["stages"]["rollback"].update(pruned="snapshots: pruned on"))
    prune_plant("the rolled-back S2a wrote encoding 4", ["U31"], lambda f: f.update(rolled_format=4))
    prune_plant("the rollback to S2a slower than the bound", ["U31", "U32"], lambda f: f["stages"]["rollback"].update(served_s=61.0))
    prune_plant("a restart that lost an order", ["U32"], lambda f: f["stages"]["s2b_again"].update(state_same=False))
    prune_plant("a start that never said whether it prunes", ["U29"], lambda f: f["stages"]["s2b"].update(pruned=None))


def newest_snapshot_reads_the_record_line():
    gen = "6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071"
    line = json.dumps({"account": None, "body": {"covers_gen": gen, "covers_seq": 4100, "digest": "ab" * 32, "format": 3},
                       "fmt": 1, "gen": gen, "kind": "snapshot", "prev": "00" * 32, "seq": 4101, "time": "2026-12-11T14:00:00.000000Z"},
                      separators=(",", ":"), sort_keys=True)
    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.psql = lambda db, sql: line
    try:
        got = r.newest_snapshot()
    except (KeyError, ValueError) as e:
        got = f"{type(e).__name__}: {e}"
    need(got == (f"{gen}:4100", 4100), f"the newest snapshot is read from the record line's body: {got}")
    r.psql = lambda db, sql: ""
    need(r.newest_snapshot() is None, "no snapshot record reads as none")


def snapshot_hour_alignment():
    every = ur.snapshot_every_s()
    need(every == 3600, f"the hourly snapshot's interval is read from fbx-budget's SNAPSHOT_EVERY: {every}")
    lead = ur.SNAPSHOT_LEAD_S
    need(0 < lead < every, f"the lead before the hour is inside one interval: {lead}")
    base = 1_765_000_000 - 1_765_000_000 % every
    for now, want in ((base, every - lead), (base + every - lead, 0), (base + every - lead - 1, 1),
                      (base + every - lead + 1, every - 1), (base + every - 1, 1 + every - lead)):
        got = ur.hour_wait(now, every, lead)
        need(got == want, f"at {now % every} s past the hour the stack waits {got} s, want {want}")
        need(0 <= got < every and (now + got + lead) % every == 0, f"at {now % every} s past the hour the wait {got} s does not end {lead} s before an hour")
    need(ur.hour_wait(base + every - lead + 1, every, lead) > every - lead, "a start already inside the lead waits for the next hour instead of racing it")
    order = []
    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.clock = lambda: base + 100
    r.sleep = lambda s: order.append(("sleep", s))
    r.say = lambda *a: order.append(("say", " ".join(str(x) for x in a)))
    boundary = r.align_to_the_hour()
    need(boundary == base + every, f"aligning at 100 s past the hour aims at the next hour: {boundary - base}")
    need([o[0] for o in order] == ["say", "sleep"] and order[1][1] == every - lead - 100,
         f"the rehearsal says the wait, then waits it: {order}")
    need("waits" in order[0][1] and str(every - lead - 100) in order[0][1], f"the printed line names the wait in seconds: {order[0][1]!r}")


def restage_recreates_the_front_with_the_exchange():
    calls = []
    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.env, r.stack = {}, SimpleNamespace(env=None)
    r.compose = lambda *args, timeout=600: calls.append(args) or subprocess.CompletedProcess(args, 0, "", "")
    r.tag = lambda name, ref: None
    r.users_state = lambda: {"bob": 1}
    r.markets = lambda: (200, {})
    r.serving = lambda: 200
    r.started_at = lambda: __import__('time').time()
    r.start_said = lambda: "start: x"
    r.restage({"fbx-exchange": "x"}, "S2b", True)
    ups = [c for c in calls if c[:1] == ("up",)]
    need(len(ups) == 2 and ups[0][-1] == "exchange" and "front" not in ups[0] and ups[1][-1] == "front"
         and all("--force-recreate" in u for u in ups),
         f"a restage recreates the exchange and then the front, which joins the new exchange's network namespace: {calls}")


def a_start_that_never_serves_fails_naming_the_exchanges_last_lines():
    clock = Clock()
    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.env, r.stack, r.exchange = {}, SimpleNamespace(env=None), "fbx-rehearsal-x-exchange-1"
    r.compose = lambda *args, timeout=600: subprocess.CompletedProcess(args, 0, "", "")
    r.tag = lambda name, ref: None
    r.markets = lambda: (None, None)
    r.serving = lambda: None
    r.users_state = lambda: {"bob": 1}
    real = ur.docker, ur.time.monotonic, ur.time.sleep
    logs = lambda *args, timeout=600, input=None: subprocess.CompletedProcess(
        args, 0, "listening FBX_LISTEN 127.0.0.1:8080\n", "fbx-exchange: the launch names custody rails this exchange has no settings for\n")
    ur.docker, ur.time.monotonic, ur.time.sleep = logs, clock.monotonic, clock.sleep
    said = ""
    try:
        r.restage({"fbx-exchange": "x"}, "S2b", True)
    except SystemExit as e:
        said = str(e)
    finally:
        ur.docker, ur.time.monotonic, ur.time.sleep = real
    need("never served" in said and "custody rails this exchange has no settings for" in said,
         f"a start that never serves fails naming the exchange's last log lines: {said!r}")


def the_release_check_is_the_rollback_alone():
    wf = (ROOT / ".github" / "workflows" / "upgrade-snapshots.yml").read_text()
    ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text()
    job = ci[ci.index("\n  upgrade-rehearsal:\n"):ci.index("\n  ci-gate:\n")]
    runs = re.findall(r"check/upgrade_rehearsal\.py.*", wf)
    pruned = "pruned_snapshots" in json.loads((ROOT / "deploy" / "aws" / "pilot-settings.json").read_text())
    rollback = 'check/upgrade_rehearsal.py --rollback --from "$FBX_UPGRADE_FROM"'
    need(runs == [rollback] or pruned, f"the workflow runs --rollback and no other rehearsal: {runs}")
    need(any("--prune" in r for r in runs) == pruned, f"the workflow runs --prune if and only if the pilot's settings name pruned_snapshots: {runs}")
    offered = subprocess.run([sys.executable, "-I", str(HERE / "upgrade_rehearsal.py"), "--help"], capture_output=True, text=True, check=False).stdout
    need("--rollback" in offered and "--prune" in offered and "--snapshots" not in offered and "--switch" not in offered,
         f"the rehearsal offers --rollback and --prune, and no longer --snapshots (U17-U22) or --switch (U23-U27): {offered[:400]}")
    readme = (ROOT / "README.md").read_text()
    copied = [i for i in ur.ROLLBACK_CHECK_IDS if re.search(rf"\b{i}\b", wf + readme)]
    need(not copied, f"the rollback check's ids are listed in ROLLBACK_NAMES alone, so a new one leaves no stale range in the workflow or the README: {copied}")
    need("upgrade_rehearsal_selftest.py" not in wf, "the workflow leaves this selftest to ci.yml's selftests job, so ci.yml is not a snapshot input")
    need('python3 -I check/upgrade_rehearsal.py --plants --from "$FBX_UPGRADE_FROM"' in job, "ci.yml's upgrade-rehearsal job upgrades from the release the pilot's last stack deployment names")
    notice = 'echo "::notice title=upgrade-from::$from"'
    for where, text in (("upgrade-snapshots.yml", wf), ("ci.yml's upgrade-rehearsal job", job)):
        need("python3 -I deploy/aws/rollout/pilot_release.py" in text, f"{where} asks deploy/aws/rollout/pilot_release.py for the release")
        need(notice in text, f"{where} leaves the release it upgrades from as an upgrade-from notice the gate reads")
        need("deployments: read" in text and "GH_TOKEN: ${{ github.token }}" in text, f"{where} reads the deployments with its own token")
    need(-1 < wf.find(notice) < wf.find(rollback), "the release is read and named before the rollback check steps the clock")
    need("--rollback" not in ci and "--prune" not in ci, "the pull request workflow never steps a clock or launches a format 2 journal")


def records_a_real_play():
    text = (HERE / "upgrade_rehearsal.py").read_text()
    need("--record" in text and "--play-log" in text and "--settings-before" in text and "--settings-after" in text,
         "the rehearsal can write a real play's changed tasks and before and after settings to an output directory")
    need("rollout_play_truth.record" in text, "the rehearsal writes that record with check/rollout_play_truth.py")
    sys.path.insert(0, str(HERE))
    import rollout_play_truth
    spec = json.loads((ROOT / "deploy" / "aws" / "rollout" / "inputs" / "p14-20261213.json").read_text())
    with tempfile.TemporaryDirectory() as tmp:
        rollout_play_truth.from_rollout(HERE / "fixtures" / "rollout-play", Path(tmp))
        rc, said = rollout_play_truth.compare(spec, Path(tmp))
    need(rc == 0, f"the recorded sample matches the p14 input: {said}")


BASE = 1_797_000_000 - 1_797_000_000 % 3600
GEN = "1" * 32


def fake_clock():
    commands, machine = [], {"offset": BASE + 100 - 5000.0, "up": 5000.0, "chrony": "active"}

    class Fake(ur.HostedClock):
        def run(self, *args):
            commands.append(" ".join(args))
            if "stop" in args or "start" in args:
                machine["chrony"] = "inactive" if "stop" in args else "active"
            elif "date" in args:
                machine["offset"] = float(args[-1].removeprefix("@")) - machine["up"]
            state = machine["chrony"] if "chrony.service" in args else "inactive"
            return subprocess.CompletedProcess(args, 0, state + "\n", "")

        def uptime(self):
            return machine["up"]

        def wall(self):
            return machine["offset"] + machine["up"]

    with mock.patch.dict(os.environ, {"RUNNER_ENVIRONMENT": "github-hosted"}):
        return Fake(), commands, machine


def dies(what):
    try:
        what()
    except SystemExit as e:
        return str(e)
    return None


def parsed(argv, flags="", options=""):
    p = argparse.ArgumentParser(add_help=False)
    for flag in flags.split():
        p.add_argument(flag, action="store_true")
    for option in options.split():
        p.add_argument(option)
    p.add_argument("rest", nargs="*")
    return p.parse_args(argv)


class Sim:
    def __init__(self, fault=None):
        self.fault, self.journal, self.objects = fault, [], []
        self.live, self.gone, self.answers = {}, {}, {}
        self.up, self.starts, self.restarts, self.log = {"exchange", "front"}, 0, "0", ["listening"]
        self.clock, self.events, self.machine = fake_clock()
        r = self.r = ur.Rehearsal.__new__(ur.Rehearsal)
        r.project, r.exchange, r.ticks, r.stack = "p", "p-exchange-1", 10_000_000, SimpleNamespace(env=None, base="b")
        r.env, r.hosted, r.settings = {"FBX_SEAL_INTERVAL_MS": "500", "FBX_COMPRESSED_SNAPSHOTS": "true"}, self.clock, {"from": True, "to": False}
        r.gone, r.repeats, r.rest, r.up, r.log_bad, r.margins = [], [], None, True, [], {}
        r.ran, r.rejections = "from", []
        r.clock, r.monotonic, r.sleep, r.say = self.clock.wall, self.clock.uptime, self.sleep, lambda *a: None
        r.compose, r.psql, r.v1, r.raw = self.compose, self.psql, self.v1, self.raw
        r.users = {name: {"client": name, "account": name, "address": name, "password": "p", "secret": "s", "step": 1} for name in ur.LABELS}
        r.keys = Path(tempfile.mkdtemp())
        user = lambda stack, label: (self.write("account_opened", label), ({"client": label}, None))[1]
        r.pil = SimpleNamespace(signed_ready=lambda *a: (200, {}), page_e2e=SimpleNamespace(private=lambda path, text: path.write_text(text)),
                                password_login=lambda stack, address, password: (address, 422, {}), second_factor=lambda c, secret, step: (200, {}, step + 1), enrolled_user=user)
        self.write("launch")

    def sleep(self, seconds):
        before = self.clock.wall() // 3600
        self.machine["up"] += seconds
        if self.clock.wall() // 3600 > before and "exchange" in self.up:
            self.objects.append(f"{len(self.journal):020}" + (".z" if (self.r.env["FBX_COMPRESSED_SNAPSHOTS"] == "true") != (self.fault == "misfiles") else ""))
            self.write("snapshot", covers_gen=GEN, covers_seq=len(self.journal))

    def write(self, kind, account=None, **body):
        self.journal.append({"account": account, "body": body, "fmt": 2, "gen": GEN, "kind": kind, "seq": len(self.journal) + 1, "time": "t", "prev": "0"})
        return len(self.journal)

    def raw(self, method, path):
        if not {"exchange", "front"} <= self.up:
            raise OSError("refused")
        return 200, {}, b"{}"

    def compose(self, verb, *argv, timeout=600):
        self.events.append((verb, *argv))
        if verb == "stop":
            self.up -= set(parsed(argv).rest) - {self.fault}
        elif verb == "up":
            for service in parsed(argv, "-d --no-build --no-deps --force-recreate").rest:
                if service == "front" and "exchange" not in self.up:
                    return subprocess.CompletedProcess(argv, 1, "", "cannot join network of a non running container")
                self.start(service)
        elif verb == "exec":
            return subprocess.CompletedProcess(argv, 0, "key\n", "")
        return subprocess.CompletedProcess(argv, 0, "", "")

    def start(self, service):
        self.up.add(service)
        if service != "exchange":
            return
        self.starts += 1
        self.write("seal_skipped", reason="restart")
        at = next((e["body"]["covers_seq"] for e in reversed(self.journal) if e["kind"] == "snapshot"), None)
        self.restarts, self.log = "0", [ur.start_line(f"{GEN}:{at}", self.r.env["FBX_COMPRESSED_SNAPSHOTS"] == "true")]
        name, _, on = (self.fault or "").partition("@")
        if on != str(self.starts):
            return
        if name == "refuses":
            self.up.discard("exchange")
            self.log = ["fbx-exchange: the writer: wrong fields"]
        elif name == "forgets":
            self.gone = dict.fromkeys(self.gone, "unknown_order")
        self.restarts, self.fault = {"crashed": "1", "refuses": "4"}.get(name, "0"), name
        self.log += {"logs": ["ERROR boom"], "snaps": ["fbx-exchange: records snapshot failed: storage: timed out", "fbx-exchange: records snapshot works again"]}.get(name, [])

    def docker(self, verb, *argv, timeout=600, input=None):
        a, out = parsed([x.replace("-m", "--m", 1) if x.startswith("-m") else x for x in argv], options="--filter --format -f --tail --mindepth --maxdepth"), ""
        if verb == "ps" and (a.filter, a.format) == ("label=com.docker.compose.project=p", '{{.Label "com.docker.compose.service"}}'):
            out = "\n".join(sorted(self.up))
        elif verb == "inspect":
            stamp = datetime.fromtimestamp(self.clock.wall(), timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ")
            out = {"{{.RestartCount}}": self.restarts, "{{.State.StartedAt}}": stamp}.get(a.f, "")
        elif verb == "logs":
            out = "\n".join(self.log[-int(a.tail or 99):])
        elif verb == "exec" and a.rest[1] == "find" and (a.mindepth, a.maxdepth) == ("2", "2"):
            out = "\n".join(f"{a.rest[2]}/{GEN}/{name}" for name in self.objects)
        elif verb == "tag":
            self.events.append(("tag", *argv))
        return subprocess.CompletedProcess(argv, 0, out + "\n", "")

    def psql(self, db, sql):
        line = lambda e: json.dumps(e, sort_keys=True, separators=(",", ":"))
        after, account = re.search(r"WHERE seq > (\d+) GROUP BY kind", sql), re.search(r"line::jsonb->>'account' = '(\w+)'", sql)
        if "IS DISTINCT FROM '2'" in sql:
            return str(sum(e["fmt"] != 2 or e["kind"].startswith("option_") for e in self.journal))
        if sql == ur.CHAIN_SQL:
            return f"count={len(self.journal)} max={len(self.journal)} gaps=0 bad_hash=0 bad_prev=0"
        if after:
            return " ".join(f"{k}={n}" for k, n in collections.Counter(e["kind"] for e in self.journal[int(after.group(1)):]).items())
        if account:
            return str(sum(e["account"] == account.group(1) for e in self.journal))
        if "kind = 'snapshot'" in sql:
            return next((line(e) for e in reversed(self.journal) if e["kind"] == "snapshot"), "")
        if "fbx_append" in sql:
            entry = json.loads(re.search(r"ARRAY\['(.*)'\]", sql).group(1))
            self.journal.append(entry)
            self.answers[(entry["account"], entry["body"]["client_id"])] = (409, {"code": entry["body"]["reason"]})
        return "7" if "fbx_" in sql else GEN if "encode(" in sql else line(self.journal[-1])

    def end(self, order, why, kind):
        who = self.live.pop(order)[0]
        self.gone[order] = why
        self.write(kind, who, order=order)

    def v1(self, who, method, path, body=None):
        status, answer = self.answer(who, method, path, body)
        if self.r.env["FBX_COMPRESSED_SNAPSHOTS"] == "false" and self.fault in ("adds", "drops"):
            answer = copy.deepcopy(answer)
            for row in answer.get("entries", answer.get("orders", [answer] if path == "/v1/balance" else [])):
                for part in (row, row.get("body", row)):
                    part.update(added={"nested": [1]}) if self.fault == "adds" else part.pop("lots" if "entries" in answer else "usdt", None)
        return status, answer

    def answer(self, who, method, path, body):
        order = int(path.rsplit("/", 1)[1]) if re.search(r"/\d+$", path) else None
        if path == "/v1/session":
            return (500, {}) if self.fault == "locks" and who == "guest" else (200, {"account": who})
        if path == "/v1/balance":
            return 200, {"usdt": "6" if self.fault == "pays" and who == "carol" else "5"}
        if path.startswith("/v1/history"):
            return 200, {"entries": [{"kind": e["kind"], "body": self.fault == "edits" or e["body"]} for e in self.journal if e["account"] == who]}
        if path == "/v1/orders/open":
            for lapsed in [o for o, v in self.live.items() if v[3] == "ioc"]:
                self.end(lapsed, "already_expired", "order_expired")
            return 200, {"orders": [{"id": o, "lots": v[2]} for o, v in self.live.items() if v[0] == who]}
        if path == "/v1/faucet":
            return (200, {}) if self.write("faucet_credit", who) else None
        if method == "POST":
            key = (who, body["client_id"])
            if key not in self.answers:
                order = self.write("order_accepted", who, **body)
                self.live[order] = [who, body["price"], body["lots"], body["tif"], body["side"]]
                self.answers[key] = (200, {"reply": "accepted", "order": order})
                rest = next((o for o, v in self.live.items() if v[4] == "buy" and v[1] >= body["price"] and v[0] != who), None) if body["side"] == "sell" else None
                if rest:
                    self.live[rest][2] -= body["lots"]
                    self.write("fill", self.live[rest][0], order=rest)
                    self.end(order, "already_filled", "fill")
            return self.answers[key]
        if method == "DELETE" and order is None:
            self.write("cancel_all", who)
            self.live = {o: v for o, v in self.live.items() if v[0] != who}
            return 200, {"cancelled": [], "queued": []}
        if order not in self.live or method == "PATCH" and body["expected"] != self.live[order][2]:
            self.write("request_refused", who, order=order)
            return 409, {"code": self.gone.get(order, "changed_by_fill")}
        if method == "DELETE":
            self.end(order, "already_cancelled", "order_cancelled")
            return 200, {"reply": "cancelled", "order": order}
        if body["price"] == self.live[order][1]:
            self.live[order][2] = body["lots"]
            self.write("order_modified", who, order=order)
            return 200, {"reply": "modified", "order": order}
        new = self.write("order_replaced", who, order=order)
        self.live[new] = [who, body["price"], *self.live.pop(order)[2:]]
        return 200, {"reply": "replaced", "order": order, "new": new}

    def rehearse(self):
        r, self.out, judge = self.r, io.StringIO(), ur.judge_rollback
        with self.clock, contextlib.redirect_stdout(self.out), mock.patch.object(ur, "docker", self.docker), \
                mock.patch.object(ur, "judge_rollback", lambda f: setattr(self, "facts", f) or judge(f)):
            r.orders(1)
            first = r.begin("the old release, before its hour", hour=True, reject=True)
            need(first["changed"] == [] and first["crossed"].get("order_rejected") == 3 and [why for _, why in r.rejections] == ["funds", "collar", "self_trade"]
                 and all(r.place(*again)[:2] == (409, why) for again, why in r.rejections), f"the first start replays the journaled rejections and still gives each reason: {first}")
            r.old_snapshot = first["wrote"]
            r.orders(2)
            r.upgraded = r.begin("the upgrade", {"fbx-exchange": "new"}, "to")
            return r.rollback_stages({"fbx-exchange": "old"}, {"fbx-exchange": "new"}, 60.0)


def a_whole_rollback_is_rehearsed():
    whole = Sim()
    need(whole.rehearse() == [] and whole.facts["new"] != whole.facts["old"], f"a sound pair of releases turns no check red: {whole.out.getvalue()[-1500:]}")
    need([e[2] for e in whole.events if e[0] == "tag"] == ["fbx-exchange:p"] * 5 and [e[1] for e in whole.events if e[0] == "tag"] == ["new", "old", "new", "new", "old"],
         "the old release comes back on its own snapshot, the new one goes forward and writes one, the old one comes back on that")
    acts = "".join({"stop": "S", "up": "U"}.get(e[0], "T" if " date " in e else "") for e in whole.events)
    need(acts == "STUU" + "SUU" * 3 + "STUU" + "SUU" + "T", f"each step comes after a stop and before the next start, and the last one sets the clock back: {acts}")
    for fault, want in (("misfiles", ["U33", "U34"]), ("refuses@3", ["U37", "U38"]), ("refuses@4", ["U33", "U34", "U35", "U36", "U38"]), ("refuses@6", ["U35", "U36", "U38"]),
                        ("crashed@4", ["U33", "U39"]), ("logs@5", ["U39"]), ("snaps@5", ["U39"]), ("adds", []), ("drops", ["U33", "U35", "U37"]), ("forgets@3", ["U33", "U35", "U37"]), ("pays@6", ["U35"]), ("edits@3", ["U37"]), ("locks@3", ["U38"])):
        sim = Sim(fault)
        got = sim.rehearse()
        need(got == want and ("refuses" in fault) == ("RestartCount 4; its last lines: fbx-exchange: the writer" in sim.out.getvalue()), f"an exchange that {fault} its start: red {got}, want {want}")
    for what, want, change in (
            ("a start from the launch", ["U33"], lambda f: f["stages"]["forward"].update(line="start: from the launch, 0 passed over; compressed snapshots off")),
            ("a late start of the new release", ["U33"], lambda f: f["stages"]["next_hour"].update(served_s=61.0)),
            ("a replay that crossed no modify", ["U37"], lambda f: f["stages"]["own"]["crossed"].pop("order_modified")),
            ("a replay that crossed no new user", ["U37"], lambda f: f["stages"]["own"]["crossed"].pop("account_opened", None)),
            ("a replay that crossed no faucet claim", ["U33"], lambda f: f["stages"]["forward"]["crossed"].pop("faucet_credit", None)),
            ("a replay that crossed no downtime", ["U37"], lambda f: f["stages"]["own"]["crossed"].pop("seal_skipped")),
            ("an option record during a format-only upgrade", ["U34"], lambda f: f.update(unexpected_formats="1")),
            ("a chain gap", ["U36"], lambda f: f.update(chain_after=f["chain_after"].replace("gaps=0", "gaps=1"))),
            ("journal rows lost", ["U36"], lambda f: f.update(chain_after="count=1 max=1 gaps=0 bad_hash=0 bad_prev=0")),
            ("a new order refused", ["U36"], lambda f: f.update(order=(503, "stopped", None)))):
        f = copy.deepcopy(whole.facts)
        change(f)
        got = sorted(i for i, why in ur.judge_rollback(f).items() if why)
        need(got == want, f"{what}: red {got}, want {want}")


def only_the_older_releases_fields_are_compared():
    entry = lambda **more: {"kind": "fill", "body": {"lots": 1, "legs": [{"price": 5}]}, **more}
    seen = lambda *entries, balance=5: {"alice": {"history": list(entries), "balance": {"usdt": balance}}}
    nested = lambda leg: entry(body={"lots": 1, "legs": [leg]})
    older = seen(entry())
    for what, newer, fits in (("a field added to an entry", seen(entry(note="x")), True), ("a field added deep inside one", seen(nested({"price": 5, "fee": 1})), True),
                              ("the same answer", seen(entry()), True), ("a field removed", seen({"kind": "fill"}), False), ("a field removed deep inside", seen(nested({})), False),
                              ("a field changed", seen(entry(kind="other")), False), ("a field changed deep inside", seen(nested({"price": 6})), False),
                              ("an entry more", seen(entry(), entry()), False), ("an entry lost", seen(), False), ("a changed balance", seen(entry(), balance=6), False)):
        for held, found, side in ((older, newer, "held"), (newer, older, "found")):
            got = ur.state_changes(held, found, side)
            need((not got) == fits, f"{what} by the newer release, the older one {side}: {got}")
    need(ur.state_changes(older, seen(entry(note="x"))), "a field that appears between two starts of one release is a change")


def every_kind_the_pilot_can_write_is_named():
    migrations = sorted((ROOT / "crates" / "fbx-io" / "migrations").glob("V*.sql"), key=lambda p: int(re.match(r"V(\d+)", p.name).group(1)))
    text = [p.read_text() for p in migrations]
    known = {kind for t in text for block in re.findall(r"INTO public\.record_kind \(kind\) VALUES([^;]*)", t) for kind in re.findall(r"\('(\w+)'\)", block)}
    second = set(re.findall(r"'(\w+)'", [m for t in text for m in re.findall(r"f = '2' OR k NOT IN \(([^)]*)\)", t)][-1]))
    known -= second | {"request_queued"}
    need(known == ur.PILOT_KINDS, f"PILOT_KINDS is the database's kinds less those of record format 2 alone and request_queued, which the server's one step from seal to outcome never writes: {sorted(known ^ ur.PILOT_KINDS)}")


def no_command_of_the_clock_reaches_this_machine():
    text = ast.parse((HERE / "upgrade_rehearsal.py").read_text())
    clock = next(n for n in text.body if isinstance(n, ast.ClassDef) and n.name == "HostedClock")
    outside = [f.name for f in clock.body if f.name != "run" for n in ast.walk(f) if isinstance(n, ast.Name) and n.id in ("subprocess", "docker", "os") and f.name != "__init__"]
    need(not outside, f"HostedClock.run is the clock's only way to a command: {outside}")

    def refused(*args, **kwargs):
        raise AssertionError(f"the selftest reached a real command of the clock: {args}")
    ur.HostedClock.run = refused


def the_clock_is_restored_when_a_stage_dies():
    clock, commands, machine = fake_clock()
    true = machine["offset"]

    def stage():
        with clock:
            need(machine["chrony"] == "inactive", "the time daemon is stopped before the first step")
            clock.step(BASE + 3540, [])
            ur.die("a stage died")

    need(dies(stage) == "FAIL: a stage died", "a stage's own failure is what the run ends with")
    need(abs(machine["offset"] - true) < 0.001 and machine["chrony"] == "active", f"the clock is set back from the uptime and its daemon started again: {commands}")
    clock, commands, machine = fake_clock()
    clock.__enter__()
    machine["offset"] += 30
    need("moved" in (dies(clock.__exit__) or "") and abs(machine["offset"] - true) < 0.001, "a clock that something else moved is set back and fails the run")


def the_total_step_is_bounded():
    clock, commands, machine = fake_clock()
    with clock:
        clock.step(BASE + 3540, [])
        sets = lambda: len([c for c in commands if " date " in c])
        need(sets() == 1, f"one step sets the clock once: {commands}")
        for what, to in (("backward", BASE + 3000), ("nowhere", BASE + 3540), ("past 2 h 10 min in total", BASE + 100 + 7801)):
            need(dies(lambda: clock.step(to, [])) is not None and sets() == 1, f"a step {what} is refused and sets nothing")
    furthest = max(ur.step_boundary(s, 3600) + 600 - s + 3600 - 600 for s in range(3600))
    need(furthest <= ur.STEP_TOTAL_MAX_S == 7800, f"two steps from any second of an hour stay inside the total: {furthest}")


def the_clock_is_never_set_while_the_exchange_runs():
    for service in ("exchange", "front"):
        sim = Sim(service)
        said = dies(sim.rehearse) or ""
        need(f"never set while ['{service}'] runs" in said and sum(isinstance(e, str) and " date " in e for e in sim.events) == 1,
             f"no step with the {service} still running, only the restore: {said!r}")


def main_wires_the_rollback():
    ran, (clock, commands, machine) = [], fake_clock()
    settings = json.loads((ROOT / "deploy" / "aws" / "pilot-settings.json").read_text())

    class Rehearsal(SimpleNamespace):
        def __init__(self, *args):
            super().__init__(log_bad=[], restarts=lambda: "1", teardown=lambda: ran.append(f"teardown {clock.ahead:.0f}"))
            self.env = args[3]
            self.files = args[0].FILES

        def upgrade(self, *args):
            ran.append((self.hosted is clock, self.settings))
            need(str(HERE / "upgrade_prune.compose.yaml") in self.files
                 and Path(self.env["FBX_PRUNE_TERMS"]).name == "pilot-launch-terms.json"
                 and self.funding == ["seed"], "rollback launches the format-2 fixture and seeds its faucet")
            if opens is None:
                raise ur.NeverServed("replay at 1:4101")
            return control() + ({},)

        def rollback_stages(self, from_images, to_images, bound):
            clock.step(BASE + 3540, [])
            return opens if "from-exchange" in from_images["fbx-exchange"] and "to-exchange" in to_images["fbx-exchange"] else ["swapped"]

    def export(sha, tree):
        (tree / "deploy" / "aws").mkdir(parents=True)
        (tree / "deploy" / "aws" / "pilot-settings.json").write_text(json.dumps({**settings, "compressed_snapshots": False}))

    sys.path[:0] = [str(HERE), str(HERE / "page_e2e")]
    import pilot_identity_local as pil
    def launch_terms(tmp, funded=False):
        need(funded, "the rollback fixture funds both faucet assets")
        return tmp / "pilot-launch-terms.json", ["seed"]

    fakes = [(ur, "HostedClock", lambda: clock), (ur, "Rehearsal", Rehearsal), (ur, "export_tree", export), (ur, "build", lambda *a: ran.append("build")), (ur, "tools", lambda: None),
             (ur, "git", lambda *a: (0, "", "")), (ur, "release_pair", lambda *a: (FROM, TO)), (ur, "docker", lambda *a: None), (sys, "argv", ["x", "--rollback"]),
             (ur, "subprocess", SimpleNamespace(run=lambda *a, **k: None)), (ur, "launch_terms", launch_terms), (pil.page_e2e, "feed_certificates", lambda path: None)]
    for kind, opens, want in (("github-hosted", [], "None"), ("github-hosted", ["U35"], "['U35'] red"), ("github-hosted", None, "['U33', 'U34', 'U35', 'U36', 'U37', 'U38'] red"),
                              ("self-hosted", [], "GitHub-hosted"), ("", [], "GitHub-hosted")):
        ran.clear()
        with contextlib.ExitStack() as patched, mock.patch.dict(os.environ, {"RUNNER_ENVIRONMENT": kind}), contextlib.redirect_stdout(io.StringIO()):
            for where, name, fake in fakes[kind != "github-hosted":]:
                patched.enter_context(mock.patch.object(where, name, fake))
            said = str(dies(ur.main))
        need(want in said and machine["offset"] == BASE + 100 - 5000, f"--rollback on a {kind} runner ends with what its stages say, the clock set back: {said!r}, want {want}")
        need(not ran if kind != "github-hosted" else (True, {"from": False, "to": settings["compressed_snapshots"]}) in ran and ran[-1].startswith("teardown"),
             f"--rollback builds nothing on a {kind} runner it may not use, else runs each release in its own settings and tears down before the clock is set back: {ran}")


def each_release_runs_in_its_own_pilot_settings():
    good = {"sign_up": "invited", "account_open_max": 20, "compressed_snapshots": True}
    need(ur.pilot_compressed(ROOT) is json.loads((ROOT / "deploy" / "aws" / "pilot-settings.json").read_text())["compressed_snapshots"], "this commit's own setting is read")
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "deploy" / "aws" / "pilot-settings.json"
        path.parent.mkdir(parents=True)
        for what, settings, want in (("off", {**good, "compressed_snapshots": False}, False), ("a word", {**good, "compressed_snapshots": "true"}, None),
                                     ("a setting the rehearsal does not know", {**good, "pruned_snapshots": True}, None)):
            path.write_text(json.dumps(settings))
            got = []
            said = dies(lambda: got.append(ur.pilot_compressed(Path(tmp))))
            need(got == [want] if want is not None else said is not None, f"pilot settings with {what}: {got} {said!r}")


def main():
    if hasattr(ur, "HostedClock"):
        no_command_of_the_clock_reaches_this_machine()
    before, after, facts = control()
    need(red(before, after, facts) == [], "the control, a clean upgrade, turns no check red")
    need(sorted(ur.judge(before, after, facts)) == sorted(ur.CHECK_IDS), "the judge answers for every named check")
    plant("a destructive migration that drops a column", ["U6"], drop_column)
    plant("a destructive migration that retypes a column", ["U6"], retype_column)
    plant("a destructive migration that drops a table", ["U6"], drop_table)
    plant("a lost session", ["U8", "U9"], lose_session)
    plant("a lost open order", ["U10"], lose_order)
    plant("a changed balance", ["U11"], change_balance)
    plant("a field added to each open order and balance", [], lambda b, a, f: [u["balance"].update(added="1") or [o.update(added=1) for o in u["orders"]["orders"]] for u in a["users"].values()])
    plant("sign-up left open", ["U14"], open_signup)
    plant("a public operator listener", ["U15"], public_listener)
    plant("a removed migration version", ["U5"], lambda b, a, f: a.update(refinery_journal="1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,21"))
    plant("a migration applied twice", ["U5"], lambda b, a, f: a.update(refinery_journal="1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,21"))
    plant("a key store history that lost a version", ["U5"], lambda b, a, f: a.update(refinery_identity="1,2,3,4,5,6,7,8"))
    plant("a journal gap", ["U7"], lambda b, a, f: a.update(chain="count=160 max=161 gaps=1 bad_hash=0 bad_prev=0 gens=1 epochs=1..2"))
    plant("a bad hash", ["U7"], lambda b, a, f: a.update(chain="count=160 max=160 gaps=0 bad_hash=1 bad_prev=0 gens=1 epochs=1..2"))
    plant("fewer journal rows", ["U7"], lambda b, a, f: a.update(chain="count=90 max=90 gaps=0 bad_hash=0 bad_prev=0 gens=1 epochs=1..2"))
    plant("a lease epoch that jumped by two", ["U7"], lambda b, a, f: a.update(lease="3|holder-3"))
    plant("a lost identity", ["U8"], lambda b, a, f: a.update(kratos_identities="3"))
    plant("a changed API key set", ["U8"], lambda b, a, f: a.update(api_keys="2|ffffffffffffffffffffffffffffffff"))
    plant("a lost account", ["U8"], lambda b, a, f: a.update(accounts="3"))
    plant("an account that changed", ["U9"], lambda b, a, f: a["users"]["bob"].update(account="zz"))
    plant("a volume that was not kept", ["U2"], lambda b, a, f: f.update(volumes=[]))
    plant("the from release's postgres volume replaced", ["U2"], lambda b, a, f: f.update(volumes=["fbx-rehearsal-x_exchange-data", "fbx-rehearsal-x_minio"]))
    plant("a volume the to release does not declare", ["U2"], lambda b, a, f: f.update(volumes=f["volumes"] + ["fbx-rehearsal-x_stray"]))
    plant("the to release with no new volume", [], lambda b, a, f: f.update(volumes=["fbx-rehearsal-x_minio", "fbx-rehearsal-x_postgres"]))
    plant("the old image still running", ["U3"], lambda b, a, f: f.update(running_image_id="sha256:" + "2" * 64))
    plant("a restart", ["U3"], lambda b, a, f: f.update(restarts="1"))
    plant("a start slower than the bound", ["U4"], lambda b, a, f: f.update(from_start_s=61.0))
    plant("an old read key that stopped working", ["U12"], lambda b, a, f: f.update(read_key_status=401))
    plant("a read key that reads another balance", ["U12"], lambda b, a, f: f.update(read_key_same=False))
    plant("a new order refused", ["U12"], lambda b, a, f: f.update(new_order_status=503))
    plant("no new order asked on an unfunded format-2 journal (--prune)", [], lambda b, a, f: f.update(unfunded=True, new_order_status=None, new_order_reply=None))
    plant("an unfunded journal whose read key stopped working", ["U12"], lambda b, a, f: f.update(unfunded=True, new_order_status=None, new_order_reply=None, read_key_status=401))
    plant("a field lost from /v1/markets", ["U13"], lambda b, a, f: f["probes_new"]["/v1/markets"].update(shape=[".reference"]))
    plant("a changed /v1/status", ["U13"], lambda b, a, f: f["probes_new"]["/v1/status"].update(status=500))
    plant("an error line in the exchange log", ["U16"], lambda b, a, f: f.update(log_bad=["ERROR boom"]))
    plant("a broken chain after new traffic", ["U7"], lambda b, a, f: f.update(final_chain="count=170 max=170 gaps=2 bad_hash=0 bad_prev=0 gens=1 epochs=1..2"))
    need(ur.PLANTS and {n for n in ur.PLANTS} == {"destructive_migration", "lost_session", "lost_open_order", "changed_balance", "sign_up_open", "public_listener"},
         "the live rehearsal plants exactly the six named breaks")
    releases()
    wiring()
    restart_plant_waits_for_the_exchange_to_catch_up()
    each_plant_is_judged_once_the_exchange_is_serving_again()
    a_plant_that_never_serves_again_is_still_judged_within_the_bound()
    restart_plant_fails_naming_the_body_when_the_exchange_never_settles()
    probes_name_the_refusal_body()
    a_refusal_is_printed_whole()
    prune_stages()
    newest_snapshot_reads_the_record_line()
    snapshot_hour_alignment()
    restage_recreates_the_front_with_the_exchange()
    a_start_that_never_serves_fails_naming_the_exchanges_last_lines()
    the_release_check_is_the_rollback_alone()
    for name, cases, what in (("STARTS", (a_whole_rollback_is_rehearsed, the_clock_is_never_set_while_the_exchange_runs, main_wires_the_rollback),
                               "the old release never starts from its own snapshot over the new one's records"),
                              ("PILOT_KINDS", (every_kind_the_pilot_can_write_is_named,), "a kind no replay crossed is passed over in silence"),
                               ("fits", (only_the_older_releases_fields_are_compared,), "a harmless added field blocks every deploy"),
                              ("HostedClock", (the_clock_is_restored_when_a_stage_dies, the_total_step_is_bounded), "the hours are waited for, not stepped under rules"),
                              ("pilot_compressed", (each_release_runs_in_its_own_pilot_settings,), "each release's own deploy/aws/pilot-settings.json is never read")):
        for case in cases if hasattr(ur, name) else (lambda: need(False, f"upgrade_rehearsal has no {name}: {what}"),):
            case()
    records_a_real_play()
    if fails:
        sys.exit(f"{len(fails)} of {total} cases failed")
    print(f"PASS: upgrade_rehearsal judges a clean upgrade green and turns exactly the named checks red for each planted break, takes only a tracked full commit that is an ancestor of the candidate, and is wired as a scheduled-only CI job, the release check running the rollback alone ({total} cases)")


if __name__ == "__main__":
    main()
