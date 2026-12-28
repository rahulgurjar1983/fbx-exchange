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
SWITCH_GEN = "d3c2b1a0f9e8d7c6b5a4938271605f4e"
OLDER_REFUSAL = (f"fbx-exchange: the writer: replay at {SWITCH_GEN}:3: a snapshot record of encoding 5 inside a record format 2 generation; "
                 f"snapshots passed over: {SWITCH_GEN}:2: format 5 has no decoder here")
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
    need("upgrade-rehearsal" in classes["full"], "class full runs the job")
    others = sorted(c for c, jobs in classes.items() if "upgrade-rehearsal" in jobs and c not in ("full", "scheduled"))
    need(not others, f"no other class runs the job on a pull request: {others}")
    chosen, selected, skip, why = ci_classes.decide("pull_request", ["crates/fbx-core/src/lib.rs"], classes, paths)
    need("upgrade-rehearsal" in skip, "a FULL pull request skips the rehearsal")
    for event in ("schedule", "workflow_dispatch"):
        chosen, selected, skip, why = ci_classes.decide(event, [], classes, paths)
        need("upgrade-rehearsal" in selected and "upgrade-rehearsal" not in skip, f"a {event} run runs the rehearsal")
    snapshots = (ROOT / ".github" / "workflows" / "upgrade-snapshots.yml").read_text()
    need("run: python3 -I check/upgrade_rehearsal.py --prune" in snapshots,
         "the upgrade-snapshots workflow runs the S2b rehearsal (plan 1zz S2b row 7, U28-U32)")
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


def staged():
    old, new = f"{'1' * 32}:4100", f"{'1' * 32}:11300"
    line = lambda at, form: f"start: from the snapshot at {at}, 0 passed over; compressed snapshots {form}"
    stage = lambda text: {"line": text, "served_s": 3.5, "state_same": True}
    return {"old": old, "new": new, "bound_s": 60.0, "keys_old": ["4100"], "keys_new": ["11300.z"],
            "tail": {"rows": 14100, "seals": 6960}, "rolled": f"{'1' * 32}:25500", "keys_rolled": ["25500"],
            "stages": {"s1a": stage(line(old, "off")), "s1b": stage(line(old, "on")), "s1b_again": stage(line(new, "on")),
                       "rollback": stage(line(new, "off")),
                       "below": {"line": None, "served_s": 9.0, "state_same": True, "rows_read": 240}}}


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
    need(not set(ur.PRUNE_CHECK_IDS) & (set(ur.CHECK_IDS) | set(ur.SNAPSHOT_CHECK_IDS) | set(ur.SWITCH_CHECK_IDS)), "the prune checks have their own ids")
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


def switch_staged():
    gen = SWITCH_GEN
    at = f"{gen}:2"
    stage = lambda text: {"line": text, "served_s": 3.5, "serving": True}
    return {"bound_s": 60.0, "switch_at": at, "switch_record": f"{gen}:3", "stages": {
        "switch": stage(f"start: from the snapshot at {at}, 0 passed over; compressed snapshots off"),
        "old": {"log": f"listening FBX_LISTEN 127.0.0.1:8080\n{OLDER_REFUSAL}\n",
                "served": False, "exit_code": 1, "restarts": 2},
        "missing": stage(f"start: from the launch, 1 passed over: {at} (the object is missing); compressed snapshots off"),
        "before_cut": stage("start: from the launch, 0 passed over; compressed snapshots off"),
        "after_cut": stage(f"start: from the snapshot at {at}, 0 passed over; compressed snapshots off"),
        "fallback": stage(f"start: from the snapshot at {gen}:2, 1 passed over: {gen}:3 (the object is missing); compressed snapshots off")},
        "fallback_older": f"{gen}:2", "fallback_switch": f"{gen}:3"}


def snapshot_plant(name, expect, change):
    f = staged()
    change(f)
    got = sorted(i for i, why in ur.judge_snapshots(f).items() if why)
    need(got == sorted(expect), f"snapshot plant {name}: red {got}, want {sorted(expect)}")


def snapshot_stages():
    f = staged()
    need(sorted(ur.judge_snapshots(f)) == sorted(ur.SNAPSHOT_CHECK_IDS), "the snapshot judge answers for every snapshot check")
    need(all(not why for why in ur.judge_snapshots(f).values()), f"the snapshot control turns no check red: {ur.judge_snapshots(f)}")
    need(not set(ur.SNAPSHOT_CHECK_IDS) & set(ur.CHECK_IDS), "the snapshot checks have their own ids")
    snapshot_plant("S1a started from the launch", ["U17"], lambda f: f["stages"]["s1a"].update(line="start: from the launch, 1 passed over: x (y); compressed snapshots off"))
    snapshot_plant("S1a compressing", ["U17"], lambda f: f["stages"]["s1a"].update(line=f"start: from the snapshot at {f['old']}, 0 passed over; compressed snapshots on"))
    snapshot_plant("S1b's snapshot also at the old key", ["U18"], lambda f: f.update(keys_new=["11300", "11300.z"]))
    snapshot_plant("S1b's snapshot only at the old key", ["U18"], lambda f: f.update(keys_new=["11300"]))
    snapshot_plant("S1b not compressing", ["U18"], lambda f: f["stages"]["s1b"].update(line=f"start: from the snapshot at {f['old']}, 0 passed over; compressed snapshots off"))
    snapshot_plant("S1b's restart passed the .z over", ["U19"], lambda f: f["stages"]["s1b_again"].update(line=f"start: from the snapshot at {f['old']}, 1 passed over: {f['new']} (z); compressed snapshots on"))
    snapshot_plant("the rollback to S1a passed the .z over", ["U20"], lambda f: f["stages"]["rollback"].update(line=f"start: from the snapshot at {f['old']}, 1 passed over: {f['new']} (z); compressed snapshots off"))
    snapshot_plant("the rollback to S1a slower than the bound", ["U20", "U21"], lambda f: f["stages"]["rollback"].update(served_s=61.0))
    snapshot_plant("a restart that lost an order", ["U21"], lambda f: f["stages"]["s1b"].update(state_same=False))
    snapshot_plant("the release below S1a slower than the bound", ["U22"], lambda f: f["stages"]["below"].update(served_s=75.0))
    snapshot_plant("the release below S1a lost a balance", ["U22"], lambda f: f["stages"]["below"].update(state_same=False))
    snapshot_plant("the old release's snapshot missing", ["U17"], lambda f: f.update(keys_old=[]))
    snapshot_plant("a rollback tail shorter than the seals since the snapshot", ["U20"], lambda f: f["tail"].update(rows=6000))
    snapshot_plant("the rolled-back S1a's snapshot at its .z key", ["U20"], lambda f: f.update(keys_rolled=["25500.z"]))
    snapshot_plant("the rolled-back S1a wrote no snapshot", ["U20"], lambda f: f.update(keys_rolled=[]))
    snapshot_plant("the old release replayed from the launch", ["U22"], lambda f: f["stages"]["below"].update(rows_read=25600))
    snapshot_plant("the old release's rows read unmeasured", ["U22"], lambda f: f["stages"]["below"].update(rows_read=None))


def switch_plant(name, expect, change):
    f = switch_staged()
    change(f)
    got = sorted(i for i, why in ur.judge_switch(f).items() if why)
    need(got == sorted(expect), f"switch plant {name}: red {got}, want {sorted(expect)}")


def switch_stages():
    f = switch_staged()
    need(sorted(ur.judge_switch(f)) == sorted(ur.SWITCH_CHECK_IDS), "the switch judge answers for every switch check")
    need(all(not why for why in ur.judge_switch(f).values()), f"the switch control turns no check red: {ur.judge_switch(f)}")
    need(not set(ur.SWITCH_CHECK_IDS) & (set(ur.CHECK_IDS) | set(ur.SNAPSHOT_CHECK_IDS)),
         "the switch checks have their own ids")
    at = f["switch_at"]
    switch_plant("the new reader from the launch", ["U23"], lambda f: f["stages"]["switch"].update(
        line="start: from the launch, 1 passed over: x (y); compressed snapshots off"))
    switch_plant("the new reader passed the switch over", ["U23"], lambda f: f["stages"]["switch"].update(
        line=f"start: from the snapshot at {at}, 1 passed over: x (y); compressed snapshots off"))
    switch_plant("the new reader slower than the bound", ["U23"], lambda f: f["stages"]["switch"].update(served_s=61.0))
    switch_plant("the new reader never served", ["U23"], lambda f: f["stages"]["switch"].update(serving=False))
    switch_plant("the older reader logged the snapshot words and served", ["U24"], lambda f: f["stages"]["old"].update(
        log="snapshot: encoding 5 seen, format 5 has no encoder here, passed over\nlistening FBX_LISTEN 127.0.0.1:8080\n",
        served=True, exit_code=0, restarts=0))
    switch_plant("the older reader logged the snapshot words but no refusal", ["U24"], lambda f: f["stages"]["old"].update(
        log="snapshot: encoding 5: no encoder for snapshot format 5\nfbx-exchange: database: connection refused\n"))
    switch_plant("the older reader logged the refusal and still served", ["U24"], lambda f: f["stages"]["old"].update(served=True))
    switch_plant("the older reader logged the refusal and never exited", ["U24"], lambda f: f["stages"]["old"].update(exit_code=0, restarts=0))
    switch_plant("the older reader refused another encoding", ["U24"], lambda f: f["stages"]["old"].update(
        log=OLDER_REFUSAL.replace("encoding 5", "encoding 6") + "\n"))
    switch_plant("the older reader refused at another record than the switch", ["U24"], lambda f: f["stages"]["old"].update(
        log=OLDER_REFUSAL.replace(f"replay at {SWITCH_GEN}:3", f"replay at {SWITCH_GEN}:4") + "\n"))
    switch_plant("the older reader gave the grammar's refusal, which is for encoding 5 in a record format 1 generation", ["U24"],
                 lambda f: f["stages"]["old"].update(log="fbx-exchange: journal: a snapshot encoding that never was: 5\n"))
    switch_plant("the refusal words in a line the exchange did not stop on", ["U24"], lambda f: f["stages"]["old"].update(
        log=OLDER_REFUSAL.replace("fbx-exchange: the writer: ", "archive walk: ") + "\n"))
    switch_plant("the missing object raised no pass-over", ["U25"], lambda f: f["stages"]["missing"].update(
        line="start: from the launch, 0 passed over; compressed snapshots off"))
    switch_plant("the missing object named another position", ["U25"], lambda f: f["stages"]["missing"].update(
        line="start: from the launch, 1 passed over: x (the object is missing); compressed snapshots off"))
    switch_plant("the missing object's reader slower than the bound", ["U25"], lambda f: f["stages"]["missing"].update(served_s=61.0))
    switch_plant("the cut before the switch started from a snapshot", ["U26"], lambda f: f["stages"]["before_cut"].update(
        line=f"start: from the snapshot at {at}, 0 passed over; compressed snapshots off"))
    switch_plant("the cut after the switch dropped it", ["U26"], lambda f: f["stages"]["after_cut"].update(
        line="start: from the launch, 1 passed over: x (y); compressed snapshots off"))
    switch_plant("the cut after the switch slower than the bound", ["U26"], lambda f: f["stages"]["after_cut"].update(served_s=61.0))
    switch_plant("the cut before the switch never served", ["U26"], lambda f: f["stages"]["before_cut"].update(serving=False))
    older, switch = f["fallback_older"], f["fallback_switch"]
    need("U27" in ur.SWITCH_CHECK_IDS, "the fallback across the switch has its own check")
    switch_plant("the fallback replayed from the launch", ["U27"], lambda f: f["stages"]["fallback"].update(
        line=f"start: from the launch, 2 passed over: {switch} (the object is missing); {older} (the object is missing); compressed snapshots off"))
    switch_plant("the fallback read the switch's object", ["U27"], lambda f: f["stages"]["fallback"].update(
        line=f"start: from the snapshot at {switch}, 0 passed over; compressed snapshots off"))
    switch_plant("the fallback passed the switch over for another reason", ["U27"], lambda f: f["stages"]["fallback"].update(
        line=f"start: from the snapshot at {older}, 1 passed over: {switch} (its digest differs); compressed snapshots off"))
    switch_plant("the fallback slower than the bound", ["U27"], lambda f: f["stages"]["fallback"].update(served_s=61.0))
    switch_plant("the fallback never served", ["U27"], lambda f: f["stages"]["fallback"].update(serving=False))


def the_fallback_fixture_holds_an_encoding_4_snapshot_then_the_switch():
    records, older, gen, older_seq, switch_seq = ur.fallback_fixture()
    bodies = [json.loads(r["line"]) for r in records]
    need([b["kind"] for b in bodies] == ["launch", "book_listed", "snapshot", "snapshot"],
         f"the fallback journal is the launch, the listing, a snapshot and the switch: {[b['kind'] for b in bodies]}")
    need(all(__import__("hashlib").sha256(r["line"].encode()).hexdigest() == r["hash"] for r in records)
         and all(bodies[k]["prev"] == records[k - 1]["hash"] for k in range(1, len(records))),
         "each fallback line hashes to its published hash and chains to the one before")
    first, second = bodies[2]["body"], bodies[3]["body"]
    need(first["format"] == 4 and first["covers_seq"] == older_seq == 2 and first["covers_gen"] == gen,
         f"the older snapshot is encoding 4 of the listing: {first}")
    need(second["format"] == 5 and second["covers_seq"] == switch_seq == 3 and bodies[3]["seq"] == 4,
         f"the switch is encoding 5 of the older snapshot's record: {second}")
    need(__import__("hashlib").sha256(older).hexdigest() == first["digest"],
         "the older object is the one its record names")
    switched, _, _, _, _ = ur.switch_fixture()
    need([r["line"] for r in records[:2]] == [r["line"] for r in switched[:2]],
         "the fallback journal starts with the switch fixture's launch and listing")


def older_reader(timeline):
    clock, calls = Clock(), []

    def at():
        return timeline[min(int(clock.now - 1000.0), len(timeline) - 1)]

    def docker(*args, timeout=600, input=None):
        calls.append(args)
        if args[0] == "logs":
            return subprocess.CompletedProcess(args, 0, at()["log"], at().get("stderr", ""))
        if args[0] == "inspect":
            running, code, restarts = at()["state"]
            return subprocess.CompletedProcess(args, 0, f"{running}|{code}|{restarts}\n", "")
        return subprocess.CompletedProcess(args, 0, "", "")

    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.env, r.stack, r.exchange = {}, SimpleNamespace(env=None), "fbx-rehearsal-x-exchange-1"
    r.compose = lambda *args, timeout=600: calls.append(("compose", *args)) or subprocess.CompletedProcess(args, 0, "", "")
    r.tag = lambda name, ref: None
    r.serving = lambda: at()["status"]
    r.monotonic, r.sleep = clock.monotonic, clock.sleep
    real = ur.docker, ur.time.monotonic, ur.time.sleep
    ur.docker, ur.time.monotonic, ur.time.sleep = docker, clock.monotonic, clock.sleep
    try:
        stage = r.switch_refusal({"fbx-exchange": "x"}, "the older reader")
    finally:
        ur.docker, ur.time.monotonic, ur.time.sleep = real
    f = switch_staged()
    f["stages"]["old"] = stage
    return ur.judge_switch(f)["U24"], calls


def the_older_reader_is_judged_on_its_refusal_and_its_exit():
    refusal = OLDER_REFUSAL + "\n"
    started = "start: from the launch, 0 passed over; compressed snapshots off\n"
    why, calls = older_reader([
        {"log": "", "state": ("true", 0, 0), "status": None},
        {"log": refusal, "state": ("false", 1, 0), "status": None}])
    need(not why, f"an older reader that names the refusal and exits without starting its writer passes U24: {why}")
    ups = [c for c in calls if c[:2] == ("compose", "up")]
    need(len(ups) == 1 and ups[0][-1] == "exchange" and "front" not in ups[0] and "--force-recreate" in ups[0],
         f"the older reader is recreated alone: a front cannot join the namespace of a process that exits: {ups}")
    why, _ = older_reader([
        {"log": refusal, "state": ("true", 0, 0), "status": None},
        {"log": refusal + started, "state": ("true", 0, 0), "status": None},
        {"log": refusal + started, "state": ("false", 1, 1), "status": None}])
    need(why, "an older reader that logs the refusal first and then starts its writer fails U24")
    why, _ = older_reader([
        {"log": "snapshot: encoding 5, format 5: no encoder\n" + started, "state": ("true", 0, 0), "status": None}])
    need(why, "an older reader that logs the snapshot words and starts its writer fails U24")
    why, _ = older_reader([
        {"log": "", "state": ("true", 0, 0), "status": None},
        {"log": refusal, "state": ("false", 1, 0), "status": None},
        {"log": refusal, "state": ("true", 1, 1), "status": None},
        {"log": refusal, "state": ("true", 0, 1), "status": None}] + [
        {"log": refusal + "listening FBX_LISTEN 127.0.0.1:8080\n" + started, "state": ("true", 0, 1), "status": None}] * 3)
    need(why, "an older reader that refuses once and starts its writer on a later attempt after its restart fails U24")
    why, _ = older_reader([{"log": refusal, "state": ("true", 0, 0), "status": None}])
    need(why, "an older reader that names the refusal but never exits within the wait fails U24")


def the_older_reader_is_the_pinned_release_before_s2a():
    sha = getattr(ur, "PRE_S2A_READER", "")
    need(re.fullmatch(r"[0-9a-f]{40}", sha) is not None, f"U24's older reader is pinned to one full commit: {sha!r}")
    if not sha:
        return
    rc = subprocess.run(["git", "-C", str(ROOT), "merge-base", "--is-ancestor", sha, "HEAD"], capture_output=True, check=False).returncode
    need(rc == 0, f"the pinned older reader {sha} is an ancestor of HEAD in this clone (exit {rc})")
    shown = subprocess.run(["git", "-C", str(ROOT), "show", f"{sha}:crates/fbx-server/src/replay.rs"], capture_output=True, text=True, check=False)
    need(shown.returncode == 0 and "a snapshot record of encoding {format} inside a record format 2 generation" in shown.stdout,
         "the pinned older reader's replay holds the refusal U24 requires")
    need(shown.returncode == 0 and "SNAPSHOT_FORMAT_5" not in shown.stdout,
         "the pinned older reader's replay has no encoding 5: it is a release before S2a")
    calls = []
    real = ur.export_tree, ur.build
    ur.export_tree = lambda s, dest: calls.append(("export", s, dest))
    ur.build = lambda tree, context, tag, dockerfile=None: calls.append(("build", tree, context, tag, dockerfile))
    try:
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()):
            images = ur.build_older_reader(Path(tmp), "fbx-rehearsal-x")
            tree = Path(tmp) / "older"
            want = [("export", sha, tree), ("build", tree, tree, "fbx-rehearsal-build:older-exchange-fbx-rehearsal-x", tree / "Dockerfile")]
    except AttributeError as e:
        images, want = None, [str(e)]
    finally:
        ur.export_tree, ur.build = real
    need(calls == want and images == {"fbx-exchange": "fbx-rehearsal-build:older-exchange-fbx-rehearsal-x"},
         f"the switch stages build the older reader's exchange from the pinned commit, not the pilot's release: {calls} {images}")


def a_recovery_line_chains_from_its_parent():
    parent_line = json.dumps({"account": None, "body": {"base": "BTC", "book": "BTC-USDT", "exercise_style": None,
                                                       "expiry": None, "instrument_id": None, "lot": 10000, "max_lots": 10000000,
                                                       "option_type": None, "product": "spot", "quote": "USDT", "rule_version": 2,
                                                       "settlement": "USDT", "settlement_style": None, "strike": None, "tick": 10000},
                              "fmt": 2, "gen": "d3c2b1a0f9e8d7c6b5a4938271605f4e", "kind": "book_listed",
                              "prev": "05" + "00" * 31, "seq": 2, "time": "2026-11-05T03:00:00.000000Z"},
                             separators=(",", ":"), sort_keys=True)
    parent = {"line": parent_line, "hash": __import__("hashlib").sha256(parent_line.encode()).hexdigest()}
    rec = ur.recovery_line(parent, "51" * 16)
    body = json.loads(rec["line"])
    need(body["kind"] == "region_loss_recovery" and body["prev"] == parent["hash"] and body["seq"] == 3,
         "a recovery line is at the parent's next sequence and names the parent's hash as its prev")
    need(body["body"]["parent_gen"] == "d3c2b1a0f9e8d7c6b5a4938271605f4e" and body["gen"] == "51" * 16
         and body["body"]["parent_hash"] == parent["hash"] and body["body"]["parent_seq"] == 2,
         "a recovery line names its parent's generation, hash and sequence in a new generation")
    need(body["time"] == "2026-11-05T03:00:01.000000Z", "a recovery line is a second after its parent")
    need(rec["hash"] == __import__("hashlib").sha256(rec["line"].encode()).hexdigest(),
         "a recovery line's published hash is its line's")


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


def rollback_waits_for_the_largest_tail_the_hour_allows():
    every, lead = 3600, ur.ROLLBACK_LEAD_S
    need(0 < lead < every // 4, f"the rollback lead is a few minutes: {lead}")
    base = 1_765_000_000 - 1_765_000_000 % every
    snapshot_at = base + 5
    need(ur.rollback_wait(snapshot_at + 60, snapshot_at, every, lead) == every - lead - 60,
         "after the .z snapshot the rollback waits until the lead before the next hour")
    need(ur.rollback_wait(base + every - lead + 10, snapshot_at, every, lead) == 0,
         "a rollback already inside the lead goes at once")
    order = []
    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.clock = lambda: snapshot_at + 100
    r.sleep = lambda secs: order.append(("sleep", secs))
    r.say = lambda *a: order.append(("say", " ".join(str(x) for x in a)))
    r.wait_for_the_tail(snapshot_at)
    need([o[0] for o in order] == ["say", "sleep"] and order[1][1] == every - lead - 100 and str(every - lead - 100) in order[0][1],
         f"the rehearsal says the tail wait in seconds, then waits it: {order}")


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
    r.restage({"fbx-exchange": "x"}, True, "S1b")
    ups = [c for c in calls if c[:1] == ("up",)]
    need(len(ups) == 2 and ups[0][-1] == "exchange" and "front" not in ups[0] and ups[1][-1] == "front"
         and all("--force-recreate" in u for u in ups),
         f"a restage recreates the exchange and then the front, which joins the new exchange's network namespace: {calls}")


def a_switch_reader_starts_on_the_fixture_without_asking_the_stopped_exchange_for_users():
    asked = []
    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.env, r.stack = {}, SimpleNamespace(env=None)
    r.compose = lambda *args, timeout=600: subprocess.CompletedProcess(args, 0, "", "")
    r.tag = lambda name, ref: None
    r.users_state = lambda: asked.append("users") or (_ for _ in ()).throw(ConnectionRefusedError(111, "Connection refused"))
    r.markets = lambda: (200, {})
    r.serving = lambda: 200
    r.started_at = lambda: __import__("time").time()
    r.start_said = lambda: "start: x"
    try:
        stage = r.switch_reader({"fbx-exchange": "x"}, "the switch fixture")
    except ConnectionRefusedError:
        stage = None
    need(stage is not None and not asked and stage.get("serving") is True and stage.get("line") == "start: x",
         f"a switch reader starts on the fixture journal, which holds no users, without measuring the exchange the load stopped: asked {asked}, stage {stage}")


def a_switch_load_leaves_no_earlier_journal_in_the_database_or_the_bucket():
    events = []
    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.project, r.env, r.stack = "fbx-rehearsal-x", {}, SimpleNamespace(env=None)
    r.pil = SimpleNamespace(FILES=["-f", "deploy/compose.yaml"])
    r.compose = lambda *args, timeout=600: events.append(("compose", *args)) or subprocess.CompletedProcess(args, 0, "", "")

    def psql(db, sql):
        events.append(("psql", sql))
        return "7" if "fbx_acquire" in sql else "1" if "RETURNING" in sql else ""

    def docker(*args, timeout=600, input=None):
        events.append(("docker", *args))
        if args[:1] == ("inspect",):
            return subprocess.CompletedProcess(args, 0, "MINIO_ROOT_USER=u\nMINIO_ROOT_PASSWORD=p\n", "")
        return subprocess.CompletedProcess(args, 0, "", "")

    r.psql = psql
    real = ur.docker
    ur.docker = docker
    try:
        r.switch_load([{"line": "{}", "hash": "00"}])
    finally:
        ur.docker = real
    sql = " ".join(e[1] for e in events if e[0] == "psql")
    cleared = [e for e in events if e[0] == "docker" and "rm" in e and "--recursive" in e and "--force" in e
               and any(str(a).rstrip("/").endswith("local/fbx-journal") for a in e)]
    need(re.search(r"TRUNCATE[^;]*\bjournal\b[^;]*\bsegment\b|TRUNCATE[^;]*\bsegment\b[^;]*\bjournal\b", sql) is not None,
         f"a switch load empties the journal and its segment definitions together: {sql}")
    need("archive_walk" in sql, f"a switch load resets the archive walk, which names the earlier journal's position: {sql}")
    need("DELETE FROM archive_walk" not in sql and re.search(
        r"UPDATE archive_walk SET through = 0, through_generation = NULL, through_hash = NULL, breach_first = NULL, "
        r"breach_generation = NULL, breach = NULL WHERE id = 1", sql) is not None,
         f"a switch load keeps the archive walk's one row (V19 inserts it; the walk reads it with query_one) and sets it to the launch: {sql}")
    need(len(cleared) == 1, f"a switch load hides every earlier object in the bucket, so the fixture's journal has archived nothing beside another: {events}")
    order = [e[0] + (":append" if e[0] == "psql" and "fbx_append" in e[1] else "") for e in events]
    need("psql:append" in order and cleared and events.index(cleared[0]) < order.index("psql:append"),
         f"the bucket is cleared before the fixture is appended: {order}")


def a_start_that_never_serves_fails_naming_the_exchanges_last_lines():
    clock = Clock()
    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.env, r.stack, r.exchange = {}, SimpleNamespace(env=None), "fbx-rehearsal-x-exchange-1"
    r.compose = lambda *args, timeout=600: subprocess.CompletedProcess(args, 0, "", "")
    r.tag = lambda name, ref: None
    r.markets = lambda: (None, None)
    r.serving = lambda: None
    real = ur.docker, ur.time.monotonic, ur.time.sleep
    logs = lambda *args, timeout=600, input=None: subprocess.CompletedProcess(
        args, 0, "listening FBX_LISTEN 127.0.0.1:8080\n", "fbx-exchange: the launch names custody rails this exchange has no settings for\n")
    ur.docker, ur.time.monotonic, ur.time.sleep = logs, clock.monotonic, clock.sleep
    said = ""
    try:
        r.restage({"fbx-exchange": "x"}, False, "the switch fixture", users=False)
    except SystemExit as e:
        said = str(e)
    finally:
        ur.docker, ur.time.monotonic, ur.time.sleep = real
    need("never served" in said and "custody rails this exchange has no settings for" in said,
         f"a start that never serves fails naming the exchange's last log lines: {said!r}")


def a_retimed_fixture_ends_now_and_still_chains_and_names_its_objects():
    import hashlib
    from datetime import datetime, timezone
    now = datetime(2026, 12, 14, 19, 30, 0, 250000, tzinfo=timezone.utc).timestamp()
    stamp = lambda line: datetime.strptime(json.loads(line)["time"], "%Y-%m-%dT%H:%M:%S.%fZ").replace(tzinfo=timezone.utc).timestamp()
    records, obj, at, gen, seq = ur.switch_fixture()
    fallback, older, fgen, older_seq, switch_seq = ur.fallback_fixture()
    doc = json.loads(ur.FALLBACK_FIXTURE.read_text())
    for name, journal, objects in (("switch", records, {seq: obj}),
                                   ("fallback", fallback, {older_seq: older, switch_seq: bytes.fromhex(doc["switch"]["object"])})):
        new, moved = ur.retimed(journal, objects, now)
        bodies = [json.loads(r["line"]) for r in new]
        need(len(new) == len(journal) and [b["seq"] for b in bodies] == [json.loads(r["line"])["seq"] for r in journal],
             f"{name}: a retimed fixture keeps every record in order")
        need(all(hashlib.sha256(r["line"].encode()).hexdigest() == r["hash"] for r in new)
             and all(bodies[k]["prev"] == new[k - 1]["hash"] for k in range(1, len(new))),
             f"{name}: each retimed line hashes to its hash and chains to the one before")
        need(all(json.dumps(b, sort_keys=True, separators=(",", ":")) == r["line"] for b, r in zip(bodies, new)),
             f"{name}: each retimed line is canonical JSON")
        shifts = {round(stamp(n["line"]) - stamp(o["line"]), 6) for n, o in zip(new, journal)}
        need(len(shifts) == 1 and float(next(iter(shifts))).is_integer(),
             f"{name}: every record moves by one whole number of seconds: {shifts}")
        need(0 < now - stamp(new[-1]["line"]) <= 5, f"{name}: the retimed journal ends just before now: {now - stamp(new[-1]['line'])} s")
        launch_us = int(round(stamp(new[0]["line"]) * 1_000_000))
        for b in bodies:
            if b["kind"] != "snapshot":
                continue
            k = b["body"]["covers_seq"]
            o = moved[k]
            need(hashlib.sha256(o).hexdigest() == b["body"]["digest"], f"{name}: the snapshot of {k} names its retimed object's digest")
            need(bytes.fromhex(new[k - 1]["hash"]) in o and bytes.fromhex(journal[k - 1]["hash"]) not in o,
                 f"{name}: the object of {k} holds its covered record's new hash, not the old one")
            need(b"launched_at\x1b" + launch_us.to_bytes(8, "big") in o, f"{name}: the object of {k} holds the retimed launch time")


def a_switch_load_names_every_generation_the_bucket_lists_as_beside():
    records, _, _, gen, _ = ur.switch_fixture()
    listing = ("[2026-12-14 20:33:00 UTC]     0B 52acaaa0c27cb5ae4e40b21939bb9ff6/\n"
               "[2026-12-14 20:33:00 UTC]     0B snapshots/\n")
    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.project, r.env, r.stack = "fbx-rehearsal-x", {}, SimpleNamespace(env=None)
    r.pil = SimpleNamespace(FILES=["-f", "deploy/compose.yaml"])
    r.compose = lambda *args, timeout=600: subprocess.CompletedProcess(args, 0, "", "")
    r.psql = lambda db, sql: "7" if "fbx_acquire" in sql else "1" if "RETURNING" in sql else ""

    def docker(*args, timeout=600, input=None):
        if args[:1] == ("inspect",):
            return subprocess.CompletedProcess(args, 0, "MINIO_ROOT_USER=u\nMINIO_ROOT_PASSWORD=p\n", "")
        if "ls" in args:
            return subprocess.CompletedProcess(args, 0, listing, "")
        return subprocess.CompletedProcess(args, 0, "", "")

    real = ur.docker
    ur.docker = docker
    try:
        r.switch_load(records)
        r.switch_load(records)
    finally:
        ur.docker = real
    want = ",".join(sorted({"52acaaa0c27cb5ae4e40b21939bb9ff6", gen}))
    need(r.env.get("FBX_LAUNCH_BESIDE") == want and r.stack.env is r.env,
         f"a switch load names every generation the bucket lists, and the fixture's own, as FBX_LAUNCH_BESIDE (MinIO lists a prefix whose objects are all delete markers): {r.env.get('FBX_LAUNCH_BESIDE')!r}, want {want!r}")
    extra = str(ur.HERE / "upgrade_rehearsal.switch.compose.yaml")
    need(r.pil.FILES.count(extra) == 1 and r.pil.FILES[r.pil.FILES.index(extra) - 1] == "-f",
         f"the switch stages add their compose file once: {r.pil.FILES}")
    text = (ur.HERE / "upgrade_rehearsal.switch.compose.yaml").read_text() if Path(extra).exists() else ""
    need(re.search(r"^  exchange:\n    environment:\n      FBX_LAUNCH_BESIDE: \"\$\{FBX_LAUNCH_BESIDE:\?[^}]+\}\"$", text, re.M) is not None,
         f"the switch compose file passes FBX_LAUNCH_BESIDE to the exchange and refuses it unset: {text!r}")


def each_switch_stage_that_reads_the_switch_object_has_it_put_after_its_load():
    events = []
    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.clock = lambda: 1_797_000_000.0
    r.switch_load = lambda records: events.append(("load", len(records)))
    r.switch_object = lambda obj, generation, seq, put=True: events.append(("put" if put else "rm", seq))
    stage = {"line": "", "served_s": 1.0, "serving": True}
    r.switch_reader = lambda images, label: events.append(("read", label)) or dict(stage)
    r.switch_refusal = lambda images, label: events.append(("read", label)) or {"log": "", "served": False, "exit_code": 1, "restarts": 1}
    with contextlib.redirect_stdout(io.StringIO()):
        r.switch_stages({}, {}, 60.0)
    _, _, _, _, seq = ur.switch_fixture()
    for label in ("the switch fixture", "a recovery cut after the switch"):
        at = events.index(("read", label))
        before = events[:at]
        loads = [k for k, e in enumerate(before) if e[0] == "load"]
        puts = [k for k, e in enumerate(before) if e == ("put", seq)]
        rms = [k for k, e in enumerate(before) if e == ("rm", seq)]
        need(loads and puts and puts[-1] > loads[-1] and (not rms or puts[-1] > rms[-1]),
             f"{label}: the switch object is put after the last load, which hides every object, and after any removal: {before}")


def retiming_refuses_a_time_it_does_not_shift():
    records, obj, at, gen, seq = ur.switch_fixture()
    now = 1_797_000_000.0
    stamp = (1_797_000_000 * 1_000_000).to_bytes(8, "big")
    for name, journal, objects in (
            ("an object time other than launched_at", records, {seq: obj.replace(b"recovered_at\xf6", b"recovered_at\x1b" + stamp)}),
            ("a record body time", [records[0], {"line": records[1]["line"].replace('"tick":10000', '"tick":10000,"listed_at":"2026-11-05T03:00:00.000000Z"'), "hash": ""}] + records[2:],
             {seq: obj})):
        try:
            ur.retimed(journal, objects, now)
            said = None
        except SystemExit as e:
            said = str(e)
        need(said is not None and "time" in said, f"retiming fails hard on {name}, which it does not know how to shift: {said!r}")


def the_retimed_sample_is_what_retiming_makes_now():
    sample = json.loads(ur.RETIMED_SAMPLE.read_text()) if ur.RETIMED_SAMPLE.exists() else {}
    made = ur.retimed_sample(sample.get("now", 0))
    need(sample and made == sample,
         "check/switch_retimed_sample.json is ur.retimed_sample at its own now; the writer test "
         "the_retimed_switch_fixtures_are_what_the_writer_writes_at_the_shifted_time pins it to the writer's bytes")


def the_archive_walk_reset_must_change_its_one_row():
    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.project, r.env, r.stack = "fbx-rehearsal-x", {}, SimpleNamespace(env=None)
    r.pil = SimpleNamespace(FILES=["-f", "deploy/compose.yaml"])
    r.compose = lambda *args, timeout=600: subprocess.CompletedProcess(args, 0, "", "")
    r.psql = lambda db, sql: "7" if "fbx_acquire" in sql else ""
    real = ur.docker
    ur.docker = lambda *args, timeout=600, input=None: subprocess.CompletedProcess(args, 0, "MINIO_ROOT_USER=u\nMINIO_ROOT_PASSWORD=p\n", "")
    try:
        r.switch_load([{"line": "{}", "hash": "00"}])
        said = None
    except SystemExit as e:
        said = str(e)
    finally:
        ur.docker = real
    need(said is not None and "archive walk" in said, f"a switch load fails clearly when the archive walk reset changes no row: {said!r}")


def the_older_readers_log_keeps_its_streams_apart():
    refusal = OLDER_REFUSAL
    why, _ = older_reader([
        {"log": "", "state": ("true", 0, 0), "status": None},
        {"log": "listening FBX_LISTEN 127.0.0.1:8080", "stderr": refusal + "\n", "state": ("false", 1, 0), "status": None}])
    need(not why, f"a stdout line without a final newline does not swallow the refusal on stderr: {why}")


def a_counted_start_excludes_the_rehearsals_own_reads():
    rows = {"read": 1000}
    events = []
    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.env, r.stack = {}, SimpleNamespace(env=None)

    def compose(*args, timeout=600):
        events.append(args[0] if args[0] != "up" or "exchange" in args else "up front")
        if args[:1] == ("up",) and "exchange" in args:
            rows["read"] += 200
        return subprocess.CompletedProcess(args, 0, "", "")

    def users_state():
        rows["read"] += 30000
        return {"bob": 1}

    def psql(db, sql):
        if "pg_stat_activity" in sql:
            events.append("quiet")
            return "0"
        raise AssertionError(sql)

    def counted():
        events.append("count")
        return {"rows": rows["read"], "db_reset": "2026-12-11 00:00:00+00", "table_reset": None, "autovacuum": 3}

    r.compose = compose
    r.psql = psql
    r.tag = lambda name, ref: None
    r.users_state = users_state
    r.journal_counters = counted
    r.markets = lambda: (200, {})
    r.serving = lambda: 200
    r.started_at = lambda: __import__("time").time()
    r.start_said = lambda: None
    r.sleep = lambda secs: None
    stage = r.restage({"fbx-exchange": "x"}, False, "below", count_reads=True)
    need(stage.get("rows_read") == 200,
         f"the counted start is the exchange's 200 rows, not the rehearsal's own reads of the journal: {stage.get('rows_read')}")
    need(stage.get("state_same") is True, f"the state is still compared after the count: {stage}")
    seq = [e for e in events if e in ("stop", "up", "quiet", "count")]
    first_count = seq.index("count") if "count" in seq else -1
    need(seq[:2] == ["stop", "quiet"] and "up" in seq and seq[seq.index("up") + 1:seq.index("up") + 3] == ["stop", "quiet"]
         and seq.count("up") == 2 and first_count > 0,
         f"each count is taken with the exchange stopped and no journal session left, before and after the counted start, and the exchange starts again after: {seq}")


def a_counted_start_fails_closed_on_a_reset_or_autovacuum():
    for name, second, says in (("reset", {"rows": 300, "db_reset": "2026-12-12 05:00:00+00", "table_reset": None, "autovacuum": 3}, "reset"),
                               ("table reset", {"rows": 1500, "db_reset": "2026-12-11 00:00:00+00", "table_reset": "2026-12-12 05:00:00+00", "autovacuum": 3}, "reset"),
                               ("counters fell", {"rows": 900, "db_reset": "2026-12-11 00:00:00+00", "table_reset": None, "autovacuum": 3}, "reset"),
                               ("autovacuum", {"rows": 1200, "db_reset": "2026-12-11 00:00:00+00", "table_reset": None, "autovacuum": 4}, "autovacuum")):
        readings = iter([{"rows": 1000, "db_reset": "2026-12-11 00:00:00+00", "table_reset": None, "autovacuum": 3}] * 2 + [second] * 2)
        r = ur.Rehearsal.__new__(ur.Rehearsal)
        r.env, r.stack = {}, SimpleNamespace(env=None)
        r.compose = lambda *args, timeout=600: subprocess.CompletedProcess(args, 0, "", "")
        r.psql = lambda db, sql: "0"
        r.tag = lambda n, ref: None
        r.users_state = lambda: {"bob": 1}
        r.journal_counters = lambda: next(readings)
        r.markets = lambda: (200, {})
        r.serving = lambda: 200
        r.started_at = lambda: __import__("time").time()
        r.start_said = lambda: None
        r.sleep = lambda secs: None
        stage = r.restage({"fbx-exchange": "x"}, False, "below", count_reads=True)
        need(stage.get("rows_read") is None and says in (stage.get("rows_why") or ""),
             f"a count across a {name} is no count: {stage}")
        f = staged()
        f["stages"]["below"].update(rows_read=stage.get("rows_read"), rows_why=stage.get("rows_why"))
        why = ur.judge_snapshots(f)["U22"]
        need(why and says in why[0], f"U22 fails on a {name}, naming it: {why}")


def snapshots_run():
    wf_path = ROOT / ".github" / "workflows" / "upgrade-snapshots.yml"
    need(wf_path.is_file(), "the snapshot stages run in their own workflow, upgrade-snapshots.yml")
    if not wf_path.is_file():
        return
    wf = wf_path.read_text()
    triggers = wf[wf.index("on:\n"):wf.index("\npermissions:")]
    need(re.fullmatch(r"on:\n  workflow_dispatch:\s*", triggers) is not None,
         f"the workflow runs only by hand (workflow_dispatch), not on a nightly schedule: {triggers!r}")
    need("python3 -I check/upgrade_rehearsal.py --snapshots" in wf, "the workflow runs the rehearsal's snapshot stages")
    need("python3 -I check/upgrade_rehearsal.py --switch" in wf, "the workflow runs the rehearsal's switch stages")
    need("upgrade_rehearsal_selftest.py" not in wf, "the workflow leaves this selftest to ci.yml's upgrade-rehearsal job, so ci.yml is not a snapshot input")
    need("github.ref == 'refs/heads/main'" in wf, "the workflow runs on main only")
    ci_text = (ROOT / ".github" / "workflows" / "ci.yml").read_text()
    job = ci_text[ci_text.index("\n  upgrade-rehearsal:\n"):]
    job = job[:job.index("\n  ci-gate:\n")] if "\n  ci-gate:\n" in job else job
    for where, text, stage in (("upgrade-snapshots.yml", wf, "--snapshots"), ("upgrade-snapshots.yml", wf, "--switch"), ("upgrade-snapshots.yml", wf, "--prune"),
                               ("ci.yml's upgrade-rehearsal job", job, "--plants")):
        need(f'python3 -I check/upgrade_rehearsal.py {stage} --from "$FBX_UPGRADE_FROM"' in text,
             f"{where} upgrades from the release the pilot's last stack deployment names, not deploy/aws/pilot-release ({stage})")
    for where, text in (("upgrade-snapshots.yml", wf), ("ci.yml's upgrade-rehearsal job", job)):
        need("python3 -I deploy/aws/rollout/pilot_release.py" in text, f"{where} asks deploy/aws/rollout/pilot_release.py for the release")
        need('echo "::notice title=upgrade-from::$from"' in text, f"{where} leaves the release it upgrades from as an upgrade-from notice the gate reads")
        need("deployments: read" in text and "GH_TOKEN: ${{ github.token }}" in text, f"{where} reads the deployments with its own token")
    need("pull_request" not in wf, "no pull request starts it")
    ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text()
    need("--snapshots" not in ci, "the pull request workflow never runs the snapshot stages")
    need("--switch" not in ci, "the pull request workflow never runs the switch stages")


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
        self.journal.append({"account": account, "body": body, "fmt": 1, "gen": GEN, "kind": kind, "seq": len(self.journal) + 1, "time": "t", "prev": "0"})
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
        self.log += ["ERROR boom"] if name == "logs" else []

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
            need(first["changed"] == [] and first["crossed"].get("order_rejected") == 1 and r.place("dave", 1, "buy", 1)[:2] == (409, "funds"),
                 f"the first start replays the journaled rejection and still gives its reason: {first}")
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
                        ("crashed@4", ["U33", "U39"]), ("logs@5", ["U39"]), ("forgets@3", ["U33", "U35", "U37"]), ("pays@6", ["U35"]), ("edits@3", ["U37"]), ("locks@3", ["U38"])):
        sim = Sim(fault)
        got = sim.rehearse()
        need(got == want and ("refuses" in fault) == ("RestartCount 4; its last lines: fbx-exchange: the writer" in sim.out.getvalue()), f"an exchange that {fault} its start: red {got}, want {want}")
    for what, want, change in (
            ("a start from the launch", ["U33"], lambda f: f["stages"]["forward"].update(line="start: from the launch, 0 passed over; compressed snapshots off")),
            ("a late start of the new release", ["U33"], lambda f: f["stages"]["next_hour"].update(served_s=61.0)),
            ("a replay that crossed no modify", ["U37"], lambda f: f["stages"]["own"]["crossed"].pop("order_modified")),
            ("a replay that crossed no downtime", ["U37"], lambda f: f["stages"]["own"]["crossed"].pop("seal_skipped")),
            ("a chain gap", ["U36"], lambda f: f.update(chain_after=f["chain_after"].replace("gaps=0", "gaps=1"))),
            ("journal rows lost", ["U36"], lambda f: f.update(chain_after="count=1 max=1 gaps=0 bad_hash=0 bad_prev=0")),
            ("a new order refused", ["U36"], lambda f: f.update(order=(503, "stopped", None)))):
        f = copy.deepcopy(whole.facts)
        change(f)
        got = sorted(i for i, why in ur.judge_rollback(f).items() if why)
        need(got == want, f"{what}: red {got}, want {want}")


def every_kind_the_pilot_can_write_is_named():
    migrations = sorted((ROOT / "crates" / "fbx-io" / "migrations").glob("V*.sql"), key=lambda p: int(re.match(r"V(\d+)", p.name).group(1)))
    text = [p.read_text() for p in migrations]
    known = {kind for t in text for block in re.findall(r"INTO public\.record_kind \(kind\) VALUES([^;]*)", t) for kind in re.findall(r"\('(\w+)'\)", block)}
    second = set(re.findall(r"'(\w+)'", [m for t in text for m in re.findall(r"f = '2' OR k NOT IN \(([^)]*)\)", t)][-1]))
    need(known - second == ur.PILOT_KINDS, f"PILOT_KINDS is the database's kinds less those of record format 2 alone: {sorted((known - second) ^ ur.PILOT_KINDS)}")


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

        def upgrade(self, *args):
            ran.append((self.hosted is clock, self.settings))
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
    fakes = [(ur, "HostedClock", lambda: clock), (ur, "Rehearsal", Rehearsal), (ur, "export_tree", export), (ur, "build", lambda *a: ran.append("build")), (ur, "tools", lambda: None),
             (ur, "git", lambda *a: (0, "", "")), (ur, "release_pair", lambda *a: (FROM, TO)), (ur, "docker", lambda *a: None), (sys, "argv", ["x", "--rollback"]),
             (ur, "subprocess", SimpleNamespace(run=lambda *a, **k: None)), (pil.page_e2e, "feed_certificates", lambda path: None)]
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
    snapshot_stages()
    switch_stages()
    prune_stages()
    the_older_reader_is_judged_on_its_refusal_and_its_exit()
    the_fallback_fixture_holds_an_encoding_4_snapshot_then_the_switch()
    the_older_reader_is_the_pinned_release_before_s2a()
    a_recovery_line_chains_from_its_parent()
    newest_snapshot_reads_the_record_line()
    snapshot_hour_alignment()
    restage_recreates_the_front_with_the_exchange()
    rollback_waits_for_the_largest_tail_the_hour_allows()
    a_switch_reader_starts_on_the_fixture_without_asking_the_stopped_exchange_for_users()
    a_switch_load_leaves_no_earlier_journal_in_the_database_or_the_bucket()
    a_start_that_never_serves_fails_naming_the_exchanges_last_lines()
    a_retimed_fixture_ends_now_and_still_chains_and_names_its_objects()
    a_switch_load_names_every_generation_the_bucket_lists_as_beside()
    each_switch_stage_that_reads_the_switch_object_has_it_put_after_its_load()
    retiming_refuses_a_time_it_does_not_shift()
    the_retimed_sample_is_what_retiming_makes_now()
    the_archive_walk_reset_must_change_its_one_row()
    the_older_readers_log_keeps_its_streams_apart()
    a_counted_start_excludes_the_rehearsals_own_reads()
    a_counted_start_fails_closed_on_a_reset_or_autovacuum()
    snapshots_run()
    for name, cases, what in (("STARTS", (a_whole_rollback_is_rehearsed, the_clock_is_never_set_while_the_exchange_runs, main_wires_the_rollback),
                               "the old release never starts from its own snapshot over the new one's records"),
                              ("PILOT_KINDS", (every_kind_the_pilot_can_write_is_named,), "a kind no replay crossed is passed over in silence"),
                              ("HostedClock", (the_clock_is_restored_when_a_stage_dies, the_total_step_is_bounded), "the hours are waited for, not stepped under rules"),
                              ("pilot_compressed", (each_release_runs_in_its_own_pilot_settings,), "each release's own deploy/aws/pilot-settings.json is never read")):
        for case in cases if hasattr(ur, name) else (lambda: need(False, f"upgrade_rehearsal has no {name}: {what}"),):
            case()
    records_a_real_play()
    if fails:
        sys.exit(f"{len(fails)} of {total} cases failed")
    print(f"PASS: upgrade_rehearsal judges a clean upgrade green and turns exactly the named checks red for each planted break, takes only a tracked full commit that is an ancestor of the candidate, and is wired as a scheduled-only CI job, the snapshot workflow running only by hand ({total} cases)")


if __name__ == "__main__":
    main()
