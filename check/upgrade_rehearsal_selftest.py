import contextlib
import copy
import io
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace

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
    need("upgrade-rehearsal" in classes["full"], "class full runs the job")
    others = sorted(c for c, jobs in classes.items() if "upgrade-rehearsal" in jobs and c not in ("full", "scheduled"))
    need(not others, f"no other class runs the job on a pull request: {others}")
    chosen, selected, skip, why = ci_classes.decide("pull_request", ["crates/fbx-core/src/lib.rs"], classes, paths)
    need("upgrade-rehearsal" in skip, "a FULL pull request skips the rehearsal")
    for event in ("schedule", "workflow_dispatch"):
        chosen, selected, skip, why = ci_classes.decide(event, [], classes, paths)
        need("upgrade-rehearsal" in selected and "upgrade-rehearsal" not in skip, f"a {event} run runs the rehearsal")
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
    need("upgrade_rehearsal_selftest.py" not in wf, "the workflow leaves this selftest to ci.yml's upgrade-rehearsal job, so ci.yml is not a snapshot input")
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


def rollback_staged(compressed=True):
    old, new = f"{'1' * 32}:4100", f"{'1' * 32}:11300"
    key = lambda at: [at.split(":")[1] + (".z" if compressed else "")]
    line = lambda at: f"start: from the snapshot at {at}, 0 passed over; compressed snapshots {'on' if compressed else 'off'}"
    stage = lambda at: {"line": line(at), "served_s": 3.5, "serving": True, "restarts": "0", "said": "", "changed": []}
    chain = lambda count: f"count={count} max={count} gaps=0 bad_hash=0 bad_prev=0 gens=1 epochs=1..6"
    return {"bound_s": 60.0, "from_compressed": compressed, "to_compressed": compressed, "old": old, "keys_old": key(old), "new": new, "keys_new": key(new),
            "late": {"order_accepted": 4, "order_cancelled": 1, "fill": 2}, "chain_before": chain(11360), "chain_after": chain(11420),
            "order": (200, "accepted"), "stages": {"upgraded": stage(old), "next_hour": stage(old), "back": stage(new)}}


def rollback_plant(name, expect, change):
    f = rollback_staged()
    change(f)
    got = sorted(i for i, why in ur.judge_rollback(f).items() if why)
    need(got == sorted(expect), f"rollback plant {name}: red {got}, want {sorted(expect)}")


def rollback_judge():
    need(sorted(ur.judge_rollback(rollback_staged())) == sorted(ur.ROLLBACK_CHECK_IDS) == ["U33", "U34", "U35", "U36"], "the rollback judge answers for U33 to U36")
    for compressed in (True, False):
        judged = ur.judge_rollback(rollback_staged(compressed))
        need(not any(judged.values()), f"the rollback control turns no check red with compressed snapshots {compressed}: {judged}")
    passed = lambda f, at, newer: f"start: from the snapshot at {at}, 1 passed over: {newer} (unreadable: unknown field); compressed snapshots on"
    rollback_plant("the new release passed the old one's snapshot over", ["U33"], lambda f: f["stages"]["upgraded"].update(
        line=f"start: from the launch, 1 passed over: {f['old']} (unreadable: unknown field); compressed snapshots on"))
    rollback_plant("the new release's start at the next hour passed it over", ["U33"], lambda f: f["stages"]["next_hour"].update(line=passed(f, "x:1", f["old"])))
    rollback_plant("the old release's snapshot in the other form", ["U33"], lambda f: f.update(keys_old=["4100"]))
    rollback_plant("the new release changed a balance at its next start", ["U33"], lambda f: f["stages"]["next_hour"].update(changed=["carol's balance a -> b"]))
    rollback_plant("the new snapshot in both forms", ["U34"], lambda f: f.update(keys_new=["11300", "11300.z"]))
    rollback_plant("the old release passed the new one's snapshot over", ["U35"], lambda f: f["stages"]["back"].update(line=passed(f, f["old"], f["new"])))
    held = {"alice": (200, [1, 2], 200, "9"), "carol": (200, [], 200, "5")}
    for what, found in (("an order made after the snapshot lost", {"alice": (200, [1], 200, "9")}), ("another balance opened", {"carol": (200, [], 200, "6")})):
        rollback_plant(what, ["U35"], lambda f: f["stages"]["back"].update(changed=ur.state_changes(held, {**held, **found})))
    rollback_plant("the old release served late", ["U35"], lambda f: f["stages"]["back"].update(served_s=61.0))
    rollback_plant("the old release served after a crash", ["U35"], lambda f: f["stages"]["back"].update(restarts="1"))
    rollback_plant("no cancel after the snapshot to replay", ["U35"], lambda f: f["late"].pop("order_cancelled"))
    rollback_plant("the old release never served", ["U35", "U36"], lambda f: (f["stages"]["back"].update(line=None, served_s=None, serving=False, changed=[]), f.update(order=None)))
    rollback_plant("a chain gap", ["U36"], lambda f: f.update(chain_after=f["chain_after"].replace("gaps=0", "gaps=1")))
    rollback_plant("journal rows lost", ["U36"], lambda f: f.update(chain_after=f["chain_before"].replace("11360", "11300")))
    rollback_plant("a new order refused", ["U36"], lambda f: f.update(order=(503, None)))


BASE = 1_797_000_000 - 1_797_000_000 % 3600


@contextlib.contextmanager
def runner(kind):
    had = os.environ.get("RUNNER_ENVIRONMENT")
    os.environ["RUNNER_ENVIRONMENT"] = kind
    try:
        yield
    finally:
        os.environ.pop("RUNNER_ENVIRONMENT")
        os.environ.update({"RUNNER_ENVIRONMENT": had} if had is not None else {})


def fake_clock(at=BASE + 100.0, kind="github-hosted"):
    commands, machine = [], {"offset": at - 5000.0, "up": 5000.0, "chrony": "active"}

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

    with runner(kind):
        return Fake(), commands, machine


def dies(what):
    try:
        what()
    except SystemExit as e:
        return str(e)
    return None


def clock_rules():
    the_clock_is_never_set_outside_a_hosted_runner()
    the_clock_is_restored_when_a_stage_dies()
    the_total_step_is_bounded()
    the_clock_is_never_set_while_the_exchange_runs()
    an_old_release_that_never_serves_is_a_red_check_not_a_crash()
    a_new_release_that_never_opens_the_old_ones_data_is_red_at_its_first_restart()


def the_clock_is_never_set_outside_a_hosted_runner():
    for kind in ("", "self-hosted"):
        need("GitHub-hosted" in (dies(lambda: fake_clock(kind=kind)) or ""), f"a clock on a runner of kind {kind!r} is refused")
    reached = []
    real = ur.tools, sys.argv
    ur.tools, sys.argv = lambda: reached.append("tools") or ur.die("went on"), ["upgrade_rehearsal.py", "--rollback"]
    try:
        with runner("self-hosted"):
            said = dies(ur.main)
    finally:
        ur.tools, sys.argv = real
    need(not reached and "GitHub-hosted" in (said or ""), f"--rollback on a self-hosted runner stops before anything is built: {said!r} {reached}")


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

    def moved():
        with clock:
            machine["offset"] += 30

    need("moved" in (dies(moved) or ""), "a clock that something else moved fails the run")


def the_total_step_is_bounded():
    clock, commands, machine = fake_clock()
    with clock:
        clock.step(BASE + 3540, [])
        sets = lambda: len([c for c in commands if " date " in c])
        need(sets() == 1, f"one step sets the clock once: {commands}")
        for what, to in (("backward", BASE + 3000), ("nowhere", BASE + 3540), ("past 2 h 10 min in total", BASE + 100 + 7801)):
            need(dies(lambda: clock.step(to, [])) is not None and sets() == 1, f"a step {what} is refused and sets nothing")
    furthest = max(ur.step_boundary(s, 3600) + 180 - s + 3600 for s in range(3600))
    need(furthest <= ur.STEP_TOTAL_MAX_S == 7800, f"two steps from any second of an hour stay inside the total: {furthest}")


def rolled(clock, containers, events):
    r = ur.Rehearsal.__new__(ur.Rehearsal)
    r.project, r.exchange, r.env, r.stack = "fbx-rehearsal-x", "fbx-rehearsal-x-exchange-1", {"FBX_SEAL_INTERVAL_MS": "500"}, SimpleNamespace(env=None)
    r.hosted, r.settings = clock, {"from": True, "to": True}
    r.users, r.ticks = {"bob": {"client": None}}, 100
    r.clock = clock.wall
    now = Clock()
    r.monotonic, r.sleep, r.say = now.monotonic, now.sleep, lambda *a: None
    r.users_state = lambda: {"carol": (200, {"orders": []}, 200, {"usdt_available": "5"})}
    r.compose = lambda *args, timeout=600: events.append(args) or subprocess.CompletedProcess(args, 0, "", "")
    r.running = lambda *services: sorted(set(services) & set(containers))
    r.tag = lambda name, ref: events.append(("tag", ref))
    r.markets, r.serving, r.started_at, r.start_said = lambda: (200, {}), lambda: 200, clock.wall, lambda: "start: x"
    r.wait_caught_up = lambda deadline, required=True: True
    r.newest_snapshot = lambda: events.append(("newest",)) or (f"{'1' * 32}:40", 40)
    r.wait_snapshot = lambda after, *_: events.append(("wait", after)) or (f"{'1' * 32}:90", 90)
    r.psql = lambda db, sql: "count=9 max=9 gaps=0 bad_hash=0 bad_prev=0"
    return r


def the_clock_is_never_set_while_the_exchange_runs():
    real = ur.docker
    ur.docker = lambda *args, timeout=600, input=None: subprocess.CompletedProcess(args, 0, "0\n", "")
    try:
        for containers in (["exchange"], ["front"]):
            clock, commands, _ = fake_clock()
            with clock:
                said = dies(lambda: rolled(clock, containers, []).next_hour("x"))
                need(said is not None and containers[0] in said and not any(" date " in c for c in commands), f"no step with the {containers[0]} still running: {said!r}")
        clock, events, _ = fake_clock()
        with clock, contextlib.redirect_stdout(io.StringIO()):
            at, seq, stage = rolled(clock, [], events).next_hour("x")
        order = [next((k for k, e in enumerate(events) if found(e)), None) for found in (
            lambda e: e[0] == "stop" and set(e[1:]) == {"exchange", "front"}, lambda e: e == ("newest",), lambda e: " date " in e, lambda e: e[0] == "up", lambda e: e[0] == "wait")]
        need(None not in order and order == sorted(order), f"the exchange and the front stop, the newest snapshot is read, the clock steps, the exchange starts, its snapshot is awaited: {order} {events}")
        need(("wait", 40) in events and seq == 90 and stage["changed"] == [], "the awaited snapshot is later than the newest one before the step, so a real hour in between is not taken for it")
    finally:
        ur.docker = real


def an_old_release_that_never_serves_is_a_red_check_not_a_crash():
    events = []
    r = rolled(fake_clock()[0], [], events)
    r.compose = lambda *args, timeout=600: subprocess.CompletedProcess(args, int(args[-1] == "front"), "", "cannot join network of a non running container")
    r.markets, r.serving, r.start_said = lambda: (None, None), lambda: None, lambda: None
    refusal = "fbx-exchange: the writer: replay at 1:12639: wrong fields"
    real = ur.docker
    ur.docker = lambda *args, timeout=600, input=None: subprocess.CompletedProcess(args, 0, "4\n" if args[0] == "inspect" else "", refusal)
    try:
        with contextlib.redirect_stdout(io.StringIO()):
            stage, order = r.roll_back({"fbx-exchange": "old"}, 60.0)
    finally:
        ur.docker = real
    f = rollback_staged()
    f["stages"]["back"], f["order"] = stage, order
    judged = ur.judge_rollback(f)
    need(any(refusal in why for why in judged["U35"]) and judged["U36"], f"an old release that refuses the new one's record turns U35 red, naming its last lines: {judged}")
    need(("tag", "old") in events and r.env.get("FBX_COMPRESSED_SNAPSHOTS") == "true", f"the rollback runs the old release's images in its own settings: {events} {r.env}")


def a_new_release_that_never_opens_the_old_ones_data_is_red_at_its_first_restart():
    r = rolled(fake_clock()[0], [], [])
    r.markets, at = lambda: (None, None), r.monotonic()
    real = ur.docker
    ur.docker = lambda *args, timeout=600, input=None: subprocess.CompletedProcess(args, 0, "" if r.monotonic() < at + 5 else "1\n", "")
    try:
        need(r.first_served(900) is None and r.monotonic() - at < 6, f"a new release that crashed is not waited for: {r.monotonic() - at} s")
    finally:
        ur.docker = real
    judged = ur.unopened("the new release never served; its last lines: replay at 1:4101")
    need(sorted(judged) == ur.ROLLBACK_CHECK_IDS and all(judged.values()) and "replay at" in judged["U33"][0], f"U33 names why, and no later check passes unasked: {judged}")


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
    prune_stages()
    newest_snapshot_reads_the_record_line()
    snapshot_hour_alignment()
    restage_recreates_the_front_with_the_exchange()
    a_start_that_never_serves_fails_naming_the_exchanges_last_lines()
    the_release_check_is_the_rollback_alone()
    for name, cases, what in (("judge_rollback", rollback_judge, "no release is ever rolled back in the pilot's own settings"),
                              ("HostedClock", clock_rules, "the hours are waited for, not stepped under rules"),
                              ("pilot_compressed", each_release_runs_in_its_own_pilot_settings, "each release's own deploy/aws/pilot-settings.json is never read")):
        cases() if hasattr(ur, name) else need(False, f"upgrade_rehearsal has no {name}: {what}")
    records_a_real_play()
    if fails:
        sys.exit(f"{len(fails)} of {total} cases failed")
    print(f"PASS: upgrade_rehearsal judges a clean upgrade green and turns exactly the named checks red for each planted break, takes only a tracked full commit that is an ancestor of the candidate, and is wired as a scheduled-only CI job, the release check running the rollback alone ({total} cases)")


if __name__ == "__main__":
    main()
