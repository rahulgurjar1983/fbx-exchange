import argparse
import contextlib
import hashlib
import http.client
import itertools
import json
import os
import re
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
RELEASE_FILE = Path("deploy") / "aws" / "pilot-release"
FULL_SHA = re.compile(r"[0-9a-f]{40}")
SOCAT = "alpine/socat@sha256:7f9a06753033f2b7de18edc2353f2c15153413d95a039163c6db270fc7a6c3b0"
LISTENERS = {8080, 8081}
CYCLES = 40
LABELS = ("alice", "bob", "carol", "dave")

NAMES = {
    "U2": "the volumes are kept across compose down",
    "U3": "the new exchange image runs and was never restarted",
    "U4": "the new exchange serves /v1/markets within START_BOUND of its process start",
    "U5": "every earlier migration version is kept in order and each new one applied once, in both databases",
    "U6": "no table or column of either database is removed or retyped",
    "U7": "the journal chain has no gap, bad hash or bad prev, loses no row, and the lease epoch is plus 1",
    "U8": "accounts, API keys, Kratos identities and active Kratos sessions are unchanged",
    "U9": "every user's session, account and sign-in survive",
    "U10": "every user's open orders are unchanged",
    "U11": "every user's balance is unchanged",
    "U12": "old API keys still read, and a new order is accepted",
    "U13": "/v1/status and /v1/live are unchanged and /v1/markets loses no field",
    "U14": "sign-up without an invite is refused as before and open registration is not on",
    "U15": "only 8080 and 8081 listen, no extra listener setting, nothing published on all interfaces",
    "U16": "the exchange log has no error, panic or fatal line",
}
CHECK_IDS = list(NAMES)
SNAPSHOT_NAMES = {
    "U17": "with FBX_COMPRESSED_SNAPSHOTS unset (S1a) the new exchange started from the old release's snapshot at its old key",
    "U18": "set to true (S1b) it started from the same snapshot, and its next hourly snapshot is a .z object alone",
    "U19": "restarted, S1b started from that .z snapshot",
    "U20": "rolled back to S1a (the setting unset) after the largest tail the hour allows, it started from the newest .z snapshot within START_BOUND and wrote its next hourly snapshot at the old key",
    "U21": "every restart served within START_BOUND and kept each user's open orders and balance",
    "U22": "the old release, rolled back below S1a, started from S1a's old-key snapshot, reading fewer journal rows than it covers, and served within START_BOUND with each user's state",
}
SNAPSHOT_CHECK_IDS = list(SNAPSHOT_NAMES)
SWITCH_NAMES = {
    "U23": "the new reader started from the encoding-5 switch fixture and kept it",
    "U24": "the older reader refused the journal holding the switch, so the readers go first",
    "U25": "with the switch's object missing the new reader passed it over and replayed across it",
    "U26": "a recovery cut before the switch and one after it each started within the bound",
    "U27": "with the switch's object missing and an encoding-4 snapshot before it, the new reader fell back to that snapshot and replayed across the switch",
}
SWITCH_CHECK_IDS = list(SWITCH_NAMES)
PRUNE_NAMES = {
    "U28": "on a record format 2 journal the from release wrote an encoding-4 hourly snapshot, and this commit with FBX_PRUNED_SNAPSHOTS off (S2a) started from it",
    "U29": "with FBX_PRUNED_SNAPSHOTS=true (S2b) it started from the same snapshot and its next hourly snapshot record is encoding 5, the switch",
    "U30": "restarted, S2b started from the switch's encoding-5 object",
    "U31": "rolled back to S2a (the setting unset) it started from the switch's object within START_BOUND and its next hourly snapshot is encoding 5, never 4",
    "U32": "every restart served within START_BOUND and kept each user's open orders and balance",
}
PRUNE_CHECK_IDS = list(PRUNE_NAMES)
PRUNE_STAGES = ("s2a", "s2b", "s2b_again", "rollback")
ROLLBACK_NAMES = {
    "U33": "every start of the new release in the pilot's own settings (the upgrade, forward again after a rollback, an hour later) was from the old release's snapshot, 0 passed over",
    "U34": "the new release's next hourly snapshot is in the form its settings name, alone",
    "U35": "the old release, rolled back on the migrated schema, started from the new release's snapshot, 0 passed over",
    "U36": "after the rollback the journal chain has no gap, bad hash or bad prev and loses no row, and the old release accepts a new order",
    "U37": "the old release, rolled back before the new one wrote a snapshot, started from its own snapshot, 0 passed over, over every record the new one wrote",
    "U38": "after each rollback the API keys made before it read, a user signs in anew and a new user signs up, verifies and gets an account",
    "U39": "no start of either release logged an error, panic or fatal line or restarted while it served",
}
ROLLBACK_CHECK_IDS = list(ROLLBACK_NAMES)
ORDER_KINDS = ("order_accepted", "order_cancelled", "order_modified", "order_replaced", "order_expired", "request_refused", "cancel_all", "fill")
PILOT_KINDS = {*ORDER_KINDS, "launch", "book_listed", "clock_sample", "seal", "seal_skipped", "region_loss_recovery", "account_opened", "faucet_credit",
               "order_rejected", "request_queued", "outcome", "balance", "rotation", "snapshot", "fee_released"}
STARTS = {
    "upgraded": ("U33", "old", "to", "the new release, upgraded", ORDER_KINDS),
    "own": ("U37", "old", "from", "the old release, rolled back to its own snapshot", (*ORDER_KINDS, "seal_skipped")),
    "forward": ("U33", "old", "to", "the new release, forward again", (*ORDER_KINDS, "seal_skipped")),
    "next_hour": ("U33", "old", "to", "the new release, an hour later", (*ORDER_KINDS, "seal_skipped")),
    "back": ("U35", "new", "from", "the old release, rolled back to the new one's snapshot", ORDER_KINDS),
}
SETTLE_S = 60
STEP_LEAD_S = 60
STEP_TOTAL_MAX_S = 7800
STEP_SNAPSHOT_WAIT_S = 300
TIME_DAEMONS = ("chrony.service", "chronyd.service", "systemd-timesyncd.service", "ntp.service", "ntpsec.service", "ptp4l.service", "phc2sys.service")
SETTINGS_FILE = Path("deploy") / "aws" / "pilot-settings.json"
SWITCH_FIXTURE = HERE / "switch_fixture.json"
FALLBACK_FIXTURE = HERE / "switch_fallback_fixture.json"
RETIMED_SAMPLE = HERE / "switch_retimed_sample.json"
TIME_KEY = re.compile(r"_at$|time|scheduled|until|expir")
SWITCH_GENERATION = "51" * 16
PRE_S2A_READER = "431560dc8efe5f6056be168fec22f87339803cff"
OLDER_REFUSAL = "fbx-exchange: the writer: replay at {}: a snapshot record of encoding 5 inside a record format 2 generation"
REFUSAL_WAIT_S = 300
STAGES = ("s1a", "s1b", "s1b_again", "rollback")
BUCKET_SNAPSHOTS = "/data/fbx-journal/snapshots"
SNAPSHOT_LEAD_S = 360
ROLLBACK_LEAD_S = 120
QUIET_S = 60


class Refusal(Exception):
    pass


class NeverServed(Exception):
    pass


def git(root, *args):
    r = subprocess.run(["git", "-C", str(root), *args], capture_output=True, text=True, check=False)
    return r.returncode, r.stdout.strip(), r.stderr.strip()


def release_pair(root, from_sha, to):
    root = Path(root)
    if from_sha is None:
        path = root / RELEASE_FILE
        try:
            text = path.read_text()
        except OSError as e:
            raise Refusal(f"{RELEASE_FILE} is unreadable: {e}") from e
        if not re.fullmatch(r"[0-9a-f]{40}\n", text):
            raise Refusal(f"{RELEASE_FILE} must hold one full 40-hex commit and a newline, not {text[:60]!r}")
        from_sha = text.strip()
    for name, sha in (("from", from_sha), ("to", to)):
        if not FULL_SHA.fullmatch(sha):
            raise Refusal(f"the {name} release {sha!r} is not a full 40-hex commit")
        if git(root, "cat-file", "-e", f"{sha}^{{commit}}")[0] != 0:
            raise Refusal(f"the {name} release {sha} is not a commit in this clone; fetch the history")
    rc, _, err = git(root, "merge-base", "--is-ancestor", from_sha, to)
    if rc == 1:
        raise Refusal(f"the pilot's release {from_sha} is not an ancestor of {to}: a rollout only goes forward")
    if rc != 0:
        raise Refusal(f"git merge-base --is-ancestor exited {rc}: {err}")
    return from_sha, to


def parse_chain(text):
    return dict(p.split("=", 1) for p in text.split())


def versions(text):
    return [int(v) for v in text.split(",") if v]


def judge(before, after, facts):
    out = {i: [] for i in CHECK_IDS}
    after_vols, before_vols = set(facts["volumes"]), set(facts["volumes_before"])
    lost = sorted(before_vols - after_vols)
    stray = sorted(after_vols - before_vols - set(facts["volumes_declared"]))
    if not before_vols or lost or stray:
        out["U2"].append(f"volumes {sorted(after_vols)}: the from release's {sorted(before_vols)} lost {lost}, new ones the to release does not declare {stray}")
    if facts["running_image_id"] != facts["to_image_id"]:
        out["U3"].append(f"the exchange runs {facts['running_image_id']}, not the to image {facts['to_image_id']}")
    if facts["restarts"] != "0":
        out["U3"].append(f"RestartCount {facts['restarts']}, want 0")
    if not facts["from_start_s"] < facts["bound_s"]:
        out["U4"].append(f"served {facts['from_start_s']:.1f} s after its process started, bound {facts['bound_s']:g} s")
    for key in ("refinery_journal", "refinery_identity"):
        b, a = versions(before[key]), versions(after[key])
        extra = a[len(b):]
        if a[:len(b)] != b:
            out["U5"].append(f"{key}: {after[key]} does not keep {before[key]} in order")
        elif extra != sorted(set(extra)) or (extra and extra[0] <= b[-1]):
            out["U5"].append(f"{key}: new versions {extra} are not each applied once after {b[-1]}")
    for key in ("schema_journal", "schema_identity"):
        gone = sorted(set(before[key]) - set(after[key]))
        if gone:
            out["U6"].append(f"{key} lost {gone[:5]}")
    cb, ca, cf = parse_chain(before["chain"]), parse_chain(after["chain"]), parse_chain(facts["final_chain"])
    for label, c in (("after the upgrade", ca), ("after new traffic", cf)):
        if c["gaps"] != "0" or c["bad_hash"] != "0" or c["bad_prev"] != "0" or c["count"] != c["max"]:
            out["U7"].append(f"chain {label}: {c}")
    if int(ca["count"]) < int(cb["count"]):
        out["U7"].append(f"journal rows {cb['count']} -> {ca['count']}")
    eb, ea = int(before["lease"].split("|")[0]), int(after["lease"].split("|")[0])
    step = facts.get("epoch_step", 1)
    if ea != eb + step:
        out["U7"].append(f"lease epoch {eb} -> {ea}, want plus {step}")
    for key in ("accounts", "api_keys", "kratos_identities", "kratos_sessions_active"):
        if before[key] != after[key]:
            out["U8"].append(f"{key} {before[key]} -> {after[key]}")
    for name, b in before["users"].items():
        a = after["users"][name]
        for key in ("session", "account", "whoami"):
            if a[key] != b[key]:
                out["U9"].append(f"{name} {key} {b[key]} -> {a[key]}")
        if (a["orders_status"], a["orders"]) != (b["orders_status"], b["orders"]):
            out["U10"].append(f"{name} open orders {b['orders']} -> {a['orders']} ({a['orders_status']})")
        if (a["balance_status"], a["balance"]) != (b["balance_status"], b["balance"]):
            out["U11"].append(f"{name} balance {b['balance']} -> {a['balance']} ({a['balance_status']})")
    if facts["read_key_status"] != 200 or not facts["read_key_same"]:
        out["U12"].append(f"the read key made before reads {facts['read_key_status']}, same answer {facts['read_key_same']}")
    if facts["trade_key_status"] != 200 or facts["trade_key_orders"] != facts["bob_orders_before"]:
        out["U12"].append(f"the trade key reads {facts['trade_key_status']} with {facts['trade_key_orders']} orders, want {facts['bob_orders_before']}")
    if not facts.get("unfunded") and (facts["new_order_status"] != 200 or facts["new_order_reply"] != "accepted"):
        out["U12"].append(f"a new order answered {facts['new_order_status']} {facts['new_order_reply']}")
    po, pn = facts["probes_old"], facts["probes_new"]
    for path in ("/v1/status", "/v1/live"):
        if po[path] != pn[path]:
            out["U13"].append(f"{path} {po[path]} -> {pn[path]}")
    lost = sorted(set(po["/v1/markets"]["shape"]) - set(pn["/v1/markets"]["shape"]))
    if lost or pn["/v1/markets"]["status"] != 200:
        out["U13"].append(f"/v1/markets status {pn['/v1/markets']['status']}, lost fields {lost}")
    so, sn = po["uninvited_signup"], pn["uninvited_signup"]
    if sn["status"] == 200 or sn != so:
        out["U14"].append(f"uninvited sign-up answered {so} before and {sn} after")
    env = facts["env"].splitlines()
    if "FBX_OPEN_REGISTRATION=true" in env:
        out["U14"].append("FBX_OPEN_REGISTRATION=true")
    if not any(line.startswith("FBX_REGISTRATION_INVITES=") for line in env):
        out["U14"].append("FBX_REGISTRATION_INVITES is not set")
    if set(facts["ports"]) != LISTENERS:
        out["U15"].append(f"listening ports {sorted(set(facts['ports']))}, want {sorted(LISTENERS)}")
    extra = [line for line in env if "_LISTEN=" in line and not line.startswith("FBX_LISTEN=127.0.0.1:")]
    if extra:
        out["U15"].append(f"listener settings {[line.split('=')[0] for line in extra]}")
    if re.search(r"0\.0\.0\.0:|:::", facts["published"]):
        out["U15"].append(f"published on all interfaces: {facts['published']}")
    if facts["log_bad"]:
        out["U16"].append(f"{len(facts['log_bad'])} line(s): {facts['log_bad'][:2]}")
    return out


def start_line(at, compressed):
    return f"start: from the snapshot at {at}, 0 passed over; compressed snapshots {'on' if compressed else 'off'}"


def judge_snapshots(f):
    out = {i: [] for i in SNAPSHOT_CHECK_IDS}
    st, bound = f["stages"], f["bound_s"]
    old_seq, new_seq = f["old"].split(":")[1], f["new"].split(":")[1]
    if st["s1a"]["line"] != start_line(f["old"], False):
        out["U17"].append(f"the start said {st['s1a']['line']!r}")
    if old_seq not in f["keys_old"]:
        out["U17"].append(f"the old release's snapshot {old_seq} is not at its old key: {f['keys_old']}")
    if st["s1b"]["line"] != start_line(f["old"], True):
        out["U18"].append(f"the start said {st['s1b']['line']!r}")
    if f["keys_new"] != [f"{new_seq}.z"]:
        out["U18"].append(f"the next snapshot {new_seq} is at {f['keys_new']}, not at its .z key alone")
    if st["s1b_again"]["line"] != start_line(f["new"], True):
        out["U19"].append(f"the start said {st['s1b_again']['line']!r}")
    if st["rollback"]["line"] != start_line(f["new"], False):
        out["U20"].append(f"the start said {st['rollback']['line']!r}")
    if not st["rollback"]["served_s"] < bound:
        out["U20"].append(f"served {st['rollback']['served_s']:.1f} s after its process started, bound {bound:g} s")
    tail = f["tail"]
    if not tail["rows"] >= tail["seals"]:
        out["U20"].append(f"its tail of {tail['rows']} records is shorter than the {tail['seals']} seals since the .z snapshot")
    rolled_seq = f["rolled"].split(":")[1]
    if f["keys_rolled"] != [rolled_seq]:
        out["U20"].append(f"the rolled-back S1a's hourly snapshot {rolled_seq} is at {f['keys_rolled']}, not at its old key alone")
    for name in STAGES:
        if not st[name]["served_s"] < bound:
            out["U21"].append(f"{name} served {st[name]['served_s']:.1f} s after its process started, bound {bound:g} s")
        if not st[name]["state_same"]:
            out["U21"].append(f"{name} changed a user's open orders or balance")
    below = st["below"]
    if not below["served_s"] < bound:
        out["U22"].append(f"served {below['served_s']:.1f} s after its process started, bound {bound:g} s")
    if not below["state_same"]:
        out["U22"].append("it changed a user's open orders or balance")
    read = below.get("rows_read")
    if read is None:
        out["U22"].append(f"the journal rows its start read were not counted: {below.get('rows_why') or 'no count'}")
    elif not read < int(rolled_seq):
        out["U22"].append(f"its start read {read} journal rows, not fewer than the {rolled_seq} its old-key snapshot covers: it replayed from the launch")
    return out


def judge_prune(f):
    out = {i: [] for i in PRUNE_CHECK_IDS}
    st, bound = f["stages"], f["bound_s"]
    if f["record_format"] != 2:
        out["U28"].append(f"the journal is record format {f['record_format']}, not 2")
    if f["old_format"] != 4:
        out["U28"].append(f"the from release's hourly snapshot is encoding {f['old_format']}, not 4")
    for name, check, at, pruned in (("s2a", "U28", f["old"], "off"), ("s2b", "U29", f["old"], "on"),
                                    ("s2b_again", "U30", f["new"], "on"), ("rollback", "U31", f["new"], "off")):
        if st[name]["line"] != start_line(at, False):
            out[check].append(f"{name}'s start said {st[name]['line']!r}")
        if st[name]["pruned"] != f"snapshots: pruned {pruned}":
            out[check].append(f"{name} said {st[name]['pruned']!r}, not pruned {pruned}")
    if f["new_format"] != 5:
        out["U29"].append(f"S2b's hourly snapshot is encoding {f['new_format']}, not 5")
    if not st["rollback"]["served_s"] < bound:
        out["U31"].append(f"served {st['rollback']['served_s']:.1f} s after its process started, bound {bound:g} s")
    if f["rolled_format"] != 5:
        out["U31"].append(f"the rolled-back S2a's hourly snapshot is encoding {f['rolled_format']}, not 5")
    for name in PRUNE_STAGES:
        if not st[name]["served_s"] < bound:
            out["U32"].append(f"{name} served {st[name]['served_s']:.1f} s after its process started, bound {bound:g} s")
        if not st[name]["state_same"]:
            out["U32"].append(f"{name} changed a user's open orders or balance")
    return out


def state_changes(held, found):
    out = []
    for name, part in ((name, part) for name in held for part in held[name]):
        a, b = held[name][part], found[name][part]
        if a != b and isinstance(a, list) and isinstance(b, list):
            a, b = next((x, y) for x, y in itertools.zip_longest(a, b) if x != y)
        if a != b:
            out.append(f"{name}'s {part} {a} -> {b}")
    return out


def judge_rollback(f):
    out, bound = {i: [] for i in ROLLBACK_CHECK_IDS}, f["bound_s"]
    key = lambda whose, ran: [f[whose].split(":")[1] + (".z" if f[ran] else "")]
    for name, (check, whose, ran, label, kinds) in STARTS.items():
        stage = f["stages"].get(name)
        if stage is None:
            out[check].append(f"{label}: not asked, an earlier start did not serve")
            continue
        if not stage["serving"]:
            out[check].append(f"{label}: did not serve, RestartCount {stage['restarts']}; its last lines: {stage['said']}")
            continue
        if not stage["served_s"] < bound:
            out[check].append(f"{label}: served {stage['served_s']:.1f} s after its process started, bound {bound:g} s")
        if stage["line"] != start_line(f[whose], f[ran]):
            out[check].append(f"{label}: the start said {stage['line']!r}")
        if stage["restarts"] != "0":
            out[check].append(f"{label}: RestartCount {stage['restarts']}, want 0")
        out[check] += [f"{label}: {change}" for change in stage["changed"]]
        missing = [kind for kind in kinds if not stage["crossed"].get(kind)]
        if missing:
            out[check].append(f"{label}: replayed no {missing} record")
    if "keys_old" in f and f["keys_old"] != key("old", "from"):
        out["U33"].append(f"the old release's snapshot {f['old']} is at {f['keys_old']}, not at {key('old', 'from')} alone")
    if "new" not in f:
        out["U34"].append("not asked, the new release wrote no snapshot")
    elif f["keys_new"] != key("new", "to"):
        out["U34"].append(f"the new release's snapshot {f['new']} is at {f['keys_new']}, not at {key('new', 'to')} alone")
    if "order" not in f:
        out["U36"].append("not asked, the old release did not serve on the new one's snapshot")
    else:
        before, after = parse_chain(f["chain_before"]), parse_chain(f["chain_after"])
        if after["gaps"] != "0" or after["bad_hash"] != "0" or after["bad_prev"] != "0" or after["count"] != after["max"]:
            out["U36"].append(f"chain {after}")
        if int(after["count"]) < int(before["count"]):
            out["U36"].append(f"journal rows {before['count']} -> {after['count']}")
        if f["order"][:2] != (200, "accepted"):
            out["U36"].append(f"a new order answered {f['order']}")
    for name in ("own", "back"):
        out["U38"] += f["access"].get(name, [f"{STARTS[name][3]}: not asked, it did not serve"])
    out["U39"] += f["log_bad"]
    return out


def report_rollback(results):
    for i in ROLLBACK_CHECK_IDS:
        print(f"{'FAIL' if results[i] else 'PASS'} rollback {i} {ROLLBACK_NAMES[i]}{': ' + '; '.join(results[i])[:2000] if results[i] else ''}", flush=True)
    return sorted(i for i in ROLLBACK_CHECK_IDS if results[i])


def report_prune(results):
    for i in PRUNE_CHECK_IDS:
        print(f"{'FAIL' if results[i] else 'PASS'} prune {i} {PRUNE_NAMES[i]}{': ' + '; '.join(results[i])[:400] if results[i] else ''}", flush=True)
    return sorted(i for i in PRUNE_CHECK_IDS if results[i])


def report_snapshots(results):
    for i in SNAPSHOT_CHECK_IDS:
        print(f"{'FAIL' if results[i] else 'PASS'} snapshots {i} {SNAPSHOT_NAMES[i]}{': ' + '; '.join(results[i])[:400] if results[i] else ''}", flush=True)
    return sorted(i for i in SNAPSHOT_CHECK_IDS if results[i])


def switch_fixture():
    doc = json.loads(SWITCH_FIXTURE.read_text())
    records = doc["journal"]
    switch = json.loads(records[2]["line"])["body"]
    at = f"{switch['covers_gen']}:{switch['covers_seq']}"
    return records, bytes.fromhex(doc["object"]), at, switch["covers_gen"], switch["covers_seq"]


def switch_record():
    line = json.loads(json.loads(SWITCH_FIXTURE.read_text())["journal"][2]["line"])
    return f"{line['gen']}:{line['seq']}"


def fallback_fixture():
    doc = json.loads(FALLBACK_FIXTURE.read_text())
    older = doc["older"]
    obj = bytes.fromhex(older["object"])
    if hashlib.sha256(obj).hexdigest() != older["sha256"]:
        die(f"{FALLBACK_FIXTURE.name}: the older object does not hash to its sha256")
    generation = json.loads(doc["journal"][0]["line"])["gen"]
    return doc["journal"], obj, generation, older["covers_seq"], doc["switch"]["covers_seq"]


def record_time(record):
    return datetime.strptime(record["time"], "%Y-%m-%dT%H:%M:%S.%fZ").replace(tzinfo=timezone.utc)


def cbor(data, at=0):
    head = data[at]
    major, info = head >> 5, head & 31
    at += 1
    if info < 24:
        n = info
    elif info in (24, 25, 26, 27):
        size = 1 << (info - 24)
        n, at = int.from_bytes(data[at:at + size], "big"), at + size
    else:
        die(f"a snapshot object holds CBOR the retiming cannot read (major {major}, info {info})")
    if major in (0, 1):
        return (n if major == 0 else -1 - n), at
    if major in (2, 3):
        raw = data[at:at + n]
        return (raw if major == 2 else raw.decode()), at + n
    if major == 4:
        items = []
        for _ in range(n):
            item, at = cbor(data, at)
            items.append(item)
        return items, at
    if major == 5:
        pairs = []
        for _ in range(n):
            key, at = cbor(data, at)
            value, at = cbor(data, at)
            pairs.append((key, value))
        return pairs, at
    if major == 6:
        return cbor(data, at)
    return {20: False, 21: True, 22: None}.get(info, n), at


def unshifted_times(value, path=""):
    found = []
    pairs = value if isinstance(value, list) and all(isinstance(x, tuple) for x in value) else value.items() if isinstance(value, dict) else None
    if pairs is not None:
        for key, item in pairs:
            name = f"{path}.{key}"
            if isinstance(key, str) and TIME_KEY.search(key) and name not in (".time", ".book.launched_at") and item not in (None, [], {}):
                found.append(name)
            found += unshifted_times(item, name)
    elif isinstance(value, list):
        for item in value:
            found += unshifted_times(item, path + "[]")
    return found


def retimed(records, objects, now):
    for item in records:
        found = unshifted_times(json.loads(item["line"]))
        if found:
            die(f"a fixture record holds a time the retiming does not shift: {found}")
    for k, obj in objects.items():
        decoded, end = cbor(obj)
        found = unshifted_times(decoded)
        if end != len(obj) or found:
            die(f"the object of {k} holds a time the retiming does not shift: {found or 'trailing bytes'}")
    first = json.loads(records[0]["line"])
    last = json.loads(records[-1]["line"])
    shift = timedelta(seconds=int(now) - 2 - int(record_time(last).timestamp()))
    old_launch = int(record_time(first).timestamp() * 1_000_000).to_bytes(8, "big")
    new_launch = int((record_time(first) + shift).timestamp() * 1_000_000).to_bytes(8, "big")
    out, moved, hashes = [], {}, {}
    for item in records:
        record = json.loads(item["line"])
        if json.dumps(record, sort_keys=True, separators=(",", ":")) != item["line"]:
            die(f"a fixture line is not canonical JSON: {item['line'][:120]}")
        record["time"] = (record_time(record) + shift).strftime("%Y-%m-%dT%H:%M:%S.%fZ")
        if out:
            record["prev"] = out[-1]["hash"]
        if record["kind"] == "snapshot":
            k = record["body"]["covers_seq"]
            obj = objects[k]
            for old, new in ((bytes.fromhex(hashes[k][0]), bytes.fromhex(hashes[k][1])), (b"launched_at\x1b" + old_launch, b"launched_at\x1b" + new_launch)):
                if obj.count(old) != 1:
                    die(f"the object of {k} holds {obj.count(old)} copies of a value the retiming replaces, not one")
                obj = obj.replace(old, new)
            moved[k] = obj
            record["body"]["digest"] = hashlib.sha256(obj).hexdigest()
        line = json.dumps(record, sort_keys=True, separators=(",", ":"))
        out.append({"line": line, "hash": hashlib.sha256(line.encode()).hexdigest()})
        hashes[record["seq"]] = (item["hash"], out[-1]["hash"])
    return out, moved


def retimed_sample(now):
    sample = {"now": now}
    records, obj, _, _, seq = switch_fixture()
    fallback, older, _, older_seq, switch_seq = fallback_fixture()
    switch_object = bytes.fromhex(json.loads(FALLBACK_FIXTURE.read_text())["switch"]["object"])
    for name, journal, objects in (("switch", records, {seq: obj}), ("fallback", fallback, {older_seq: older, switch_seq: switch_object})):
        moved_journal, moved = retimed(journal, objects, now)
        sample[name] = {"journal": moved_journal, "objects": {str(k): v.hex() for k, v in sorted(moved.items())}}
    return sample


def recovery_line(parent, generation):
    record = json.loads(parent["line"])
    at = datetime.strptime(record["time"], "%Y-%m-%dT%H:%M:%S.%fZ").replace(tzinfo=timezone.utc) + timedelta(seconds=1)
    body = {
        "orphaned": [],
        "parent_gen": record["gen"],
        "parent_hash": parent["hash"],
        "parent_seq": record["seq"],
    }
    wired = {
        "account": None,
        "body": body,
        "fmt": record["fmt"],
        "gen": generation,
        "kind": "region_loss_recovery",
        "prev": parent["hash"],
        "seq": record["seq"] + 1,
        "time": at.strftime("%Y-%m-%dT%H:%M:%S.%fZ"),
    }
    line = json.dumps(wired, sort_keys=True, separators=(",", ":"))
    return {"line": line, "hash": hashlib.sha256(line.encode()).hexdigest()}


def older_refusal(switch_record):
    return re.compile(re.escape(OLDER_REFUSAL.format(switch_record)) + r"(; .*)?")


def judge_switch(f):
    out = {i: [] for i in SWITCH_CHECK_IDS}
    bound = f["bound_s"]
    at = f["switch_at"]
    from_switch = start_line(at, False)
    switch = f["stages"]["switch"]
    if switch["line"] != from_switch:
        out["U23"].append(f"the start said {switch['line']!r}")
    if not switch["served_s"] < bound:
        out["U23"].append(f"served {switch['served_s']:.1f} s after its process started, bound {bound:g} s")
    if not switch["serving"]:
        out["U23"].append("it never served /v1/status")
    old = f["stages"]["old"]
    refusal = older_refusal(f["switch_record"])
    if not any(refusal.fullmatch(line) for line in old["log"].splitlines()):
        out["U24"].append(f"the older release's log has no line {refusal.pattern!r}: {old['log'][-300:]!r}")
    if old["served"]:
        out["U24"].append("the older release started its writer (a start line) on a journal holding the switch")
    if old["exit_code"] == 0 and old["restarts"] == 0:
        out["U24"].append(f"the older release never exited within {REFUSAL_WAIT_S} s")
    missing = f["stages"]["missing"]
    expected = f"start: from the launch, 1 passed over: {at} (the object is missing); compressed snapshots off"
    if missing["line"] != expected:
        out["U25"].append(f"the start said {missing['line']!r}")
    if not missing["served_s"] < bound:
        out["U25"].append(f"served {missing['served_s']:.1f} s after its process started, bound {bound:g} s")
    if not missing["serving"]:
        out["U25"].append("it never served /v1/status")
    before = f["stages"]["before_cut"]
    if before["line"] != "start: from the launch, 0 passed over; compressed snapshots off":
        out["U26"].append(f"the cut before the switch's start said {before['line']!r}")
    if not before["served_s"] < bound:
        out["U26"].append(f"the cut before the switch served {before['served_s']:.1f} s, bound {bound:g} s")
    if not before["serving"]:
        out["U26"].append("the cut before the switch never served /v1/status")
    after = f["stages"]["after_cut"]
    if after["line"] != from_switch:
        out["U26"].append(f"the cut after the switch's start said {after['line']!r}")
    if not after["served_s"] < bound:
        out["U26"].append(f"the cut after the switch served {after['served_s']:.1f} s, bound {bound:g} s")
    if not after["serving"]:
        out["U26"].append("the cut after the switch never served /v1/status")
    fallback = f["stages"]["fallback"]
    expected = (f"start: from the snapshot at {f['fallback_older']}, 1 passed over: {f['fallback_switch']} (the object is missing); "
                "compressed snapshots off")
    if fallback["line"] != expected:
        out["U27"].append(f"the start said {fallback['line']!r}, not {expected!r}")
    if not fallback["served_s"] < bound:
        out["U27"].append(f"served {fallback['served_s']:.1f} s after its process started, bound {bound:g} s")
    if not fallback["serving"]:
        out["U27"].append("it never served /v1/status")
    return out


def report_switch(results):
    for i in SWITCH_CHECK_IDS:
        print(f"{'FAIL' if results[i] else 'PASS'} switch {i} {SWITCH_NAMES[i]}{': ' + '; '.join(results[i])[:400] if results[i] else ''}", flush=True)
    return sorted(i for i in SWITCH_CHECK_IDS if results[i])


def report(results, stage):
    for i in CHECK_IDS:
        print(f"{'FAIL' if results[i] else 'PASS'} {stage} {i} {NAMES[i]}{': ' + '; '.join(results[i]) if results[i] else ''}", flush=True)
    return sorted(i for i in CHECK_IDS if results[i])


def say(*a):
    print(f"[{time.strftime('%H:%M:%S', time.gmtime())}Z]", *a, flush=True)


def die(message):
    sys.exit(f"FAIL: {message}")


def docker(*args, timeout=600, input=None):
    return subprocess.run(["docker", *args], capture_output=True, text=True, timeout=timeout, check=False, input=input)


def tools():
    for tool in ("docker", "git", "openssl", "tar", "bash"):
        if shutil.which(tool) is None:
            die(f"{tool} is required")
    if docker("compose", "version").returncode != 0:
        die("docker compose is required")
    if docker("buildx", "version").returncode != 0:
        die("docker buildx is required: docker build --build-context needs it")


def snapshot_value(tree):
    m = re.search(r'^x-debian-snapshot: &debian-snapshot "(\d{8}T\d{6}Z)"$', (tree / "deploy" / "compose.yaml").read_text(), re.M)
    if not m:
        die(f"{tree}/deploy/compose.yaml names no x-debian-snapshot")
    return m.group(1)


def build(tree, context, tag, dockerfile=None):
    cmd = ["build", "--quiet", "-t", tag, "--build-arg", f"DEBIAN_SNAPSHOT={snapshot_value(tree)}",
           "--build-context", f"snapshot={tree / 'deploy' / 'snapshot'}"]
    if dockerfile:
        cmd += ["-f", str(dockerfile)]
    t0 = time.monotonic()
    r = docker(*cmd, str(context), timeout=3600)
    if r.returncode != 0:
        die(f"docker build {tag} exited {r.returncode}: {(r.stdout + r.stderr)[-1500:]}")
    say(f"built {tag} in {time.monotonic() - t0:.0f} s")


def build_older_reader(tmp, project):
    tree = tmp / "older"
    tree.mkdir()
    export_tree(PRE_S2A_READER, tree)
    tag = f"fbx-rehearsal-build:older-exchange-{project}"
    build(tree, tree, tag, tree / "Dockerfile")
    return {"fbx-exchange": tag}


def export_tree(sha, dest):
    git_archive = subprocess.Popen(["git", "-C", str(ROOT), "archive", sha], stdout=subprocess.PIPE)
    r = subprocess.run(["tar", "-x", "-C", str(dest)], stdin=git_archive.stdout, capture_output=True, check=False)
    git_archive.stdout.close()
    if git_archive.wait() != 0 or r.returncode != 0:
        die(f"git archive {sha} | tar -x failed: {r.stderr.decode()[-300:]}")


def start_bound_s():
    text = (ROOT / "crates" / "fbx-budget" / "src" / "lib.rs").read_text()
    found = re.findall(r"^pub const START_BOUND: Duration = ms\(([0-9_]+)\);$", text, re.M)
    if len(found) != 1:
        die("crates/fbx-budget/src/lib.rs does not define START_BOUND as ms(...) once")
    return int(found[0].replace("_", "")) / 1000


def snapshot_every_s():
    text = (ROOT / "crates" / "fbx-budget" / "src" / "lib.rs").read_text()
    found = re.findall(r"^pub const SNAPSHOT_EVERY: Duration = ms\(([0-9_]+)\);$", text, re.M)
    if len(found) != 1:
        die("crates/fbx-budget/src/lib.rs does not define SNAPSHOT_EVERY as ms(...) once")
    return int(found[0].replace("_", "")) // 1000


def hour_wait(now, every, lead):
    remaining = every - now % every
    return remaining - lead if remaining >= lead else remaining + every - lead


def rollback_wait(now, snapshot_at, every, lead):
    return max(0, snapshot_at + every - lead - now)


def step_boundary(now, every):
    return (int(now) + STEP_LEAD_S + 5) // every * every + every


def pilot_compressed(tree):
    found = json.loads((tree / SETTINGS_FILE).read_text())
    if set(found) != {"sign_up", "account_open_max", "compressed_snapshots"} or type(found["compressed_snapshots"]) is not bool:
        die(f"{SETTINGS_FILE} holds {found}; the rollback rehearsal knows exactly sign_up, account_open_max and compressed_snapshots, true or false")
    return found["compressed_snapshots"]


class HostedClock:
    def __init__(self):
        kind = os.environ.get("RUNNER_ENVIRONMENT")
        if kind != "github-hosted":
            die(f"--rollback sets the machine's clock, so it runs only on a GitHub-hosted runner; RUNNER_ENVIRONMENT is {kind!r}")
        self.true, self.ahead, self.stopped = None, 0.0, []

    def run(self, *args):
        return subprocess.run(args, capture_output=True, text=True, timeout=60, check=False)

    def uptime(self):
        return time.clock_gettime(time.CLOCK_BOOTTIME)

    def wall(self):
        return time.time()

    def moved(self):
        return self.wall() - self.uptime() - self.true - self.ahead

    def idle(self, unit):
        return self.run("systemctl", "is-active", unit).stdout.strip() in ("inactive", "failed", "unknown")

    def __enter__(self):
        for unit in TIME_DAEMONS:
            if not self.idle(unit):
                self.run("sudo", "-n", "systemctl", "stop", unit)
                if not self.idle(unit):
                    die(f"{unit} still runs, so it would fight a stepped clock")
                self.stopped.append(unit)
        self.true = self.wall() - self.uptime()
        return self

    def step(self, to, running):
        if running:
            die(f"the clock is never set while {running} runs: Postgres judges the lease by it")
        if abs(self.moved()) > 1:
            die(f"something else moved the clock by {self.moved():.1f} s")
        ahead = to - self.uptime() - self.true
        if not self.ahead < ahead <= STEP_TOTAL_MAX_S:
            die(f"a step from {self.ahead:.0f} s to {ahead:.0f} s ahead is not forward and within {STEP_TOTAL_MAX_S} s in total")
        self.set(ahead)

    def set(self, ahead):
        self.ahead = ahead
        r = self.run("sudo", "-n", "date", "-u", "-s", f"@{self.true + ahead + self.uptime():.6f}")
        if r.returncode != 0 or abs(self.moved()) > 1:
            die(f"the clock was not set {ahead:.0f} s ahead: date exited {r.returncode} {r.stderr.strip()}")
        say(f"the clock is {ahead:.0f} s ahead")

    def __exit__(self, *_):
        moved = self.moved()
        self.set(0.0)
        for unit in self.stopped:
            self.run("sudo", "-n", "systemctl", "start", unit)
        if abs(moved) > 1:
            die(f"something else moved the clock by {moved:.1f} s")


def launch_terms(tmp):
    keys = []
    for n in (1, 2):
        pem = tmp / f"operator-{n}.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", str(pem)], check=True, capture_output=True)
        der = subprocess.run(["openssl", "pkey", "-in", str(pem), "-pubout", "-outform", "DER"], check=True, capture_output=True).stdout
        keys.append(der[-32:].hex())
    work = tmp / "terms"
    work.mkdir(mode=0o700)
    r = subprocess.run(["bash", str(ROOT / "deploy" / "aws" / "launch-terms.sh"), *keys], env={**os.environ, "FBX_PILOT_CONFIG": str(work)},
                       capture_output=True, text=True, check=False)
    if r.returncode != 0:
        die(f"launch-terms.sh exited {r.returncode}: {r.stderr[-500:]}")
    path = work / "pilot-launch-terms.json"
    os.chmod(work, 0o755)
    os.chmod(path, 0o600)
    return path


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def bare(x):
    if isinstance(x, dict):
        return {k: bare(v) for k, v in x.items() if k not in ("watermark", "generation")}
    if isinstance(x, list):
        return [bare(v) for v in x]
    return x


def shape(x, prefix=""):
    out = set()
    if isinstance(x, dict):
        for key, v in x.items():
            out.add(prefix + "." + key)
            out |= shape(v, prefix + "." + key)
    elif isinstance(x, list):
        for v in x[:1]:
            out |= shape(v, prefix + "[]")
    return out


CHAIN_SQL = """
SELECT 'count=' || count(*) || ' max=' || max(seq) || ' gaps=' || count(*) FILTER (WHERE ls IS NOT NULL AND seq <> ls + 1)
 || ' bad_hash=' || count(*) FILTER (WHERE hash <> sha256(convert_to(line, 'UTF8')))
 || ' bad_prev=' || count(*) FILTER (WHERE ls IS NOT NULL AND (line::jsonb)->>'prev' <> encode(lh, 'hex'))
 || ' gens=' || count(DISTINCT generation) || ' epochs=' || min(epoch) || '..' || max(epoch)
FROM (SELECT seq, hash, line, generation, epoch, lag(seq) OVER (ORDER BY seq) ls, lag(hash) OVER (ORDER BY seq) lh FROM journal) t
"""
SCHEMA_SQL = ("SELECT string_agg(table_name || '.' || column_name || ':' || data_type, E'\\n' ORDER BY table_name, column_name) "
              "FROM information_schema.columns WHERE table_schema = 'public'")
HISTORY_SQL = "SELECT string_agg(version::text, ',' ORDER BY version) FROM refinery_schema_history"

PLANT_SQL = {
    "destructive_migration": ("identity", "SET lock_timeout = '20s'; ALTER TABLE public.api_key_address DROP COLUMN address"),
}


class Rehearsal:
    def __init__(self, pil, k, project, env, invites, keys, plants, snapshots=False):
        self.pil, self.k, self.project, self.env, self.invites, self.keys, self.plants = pil, k, project, env, invites, keys, plants
        self.snapshots = snapshots
        self.funded = True
        self.old_snapshot = None
        self.hosted, self.settings = None, {}
        self.gone, self.repeats, self.rest, self.up, self.log_bad, self.margins = [], [], None, True, [], {}
        self.clock, self.sleep, self.say = time.time, time.sleep, say
        self.monotonic = time.monotonic
        self.stack = pil.Stack(project, env, invites)
        original = pil.v1

        def retrying(stack, c, method, path, body=None):
            deadline = time.monotonic() + 120
            while True:
                status, answer = original(stack, c, method, path, body)
                held = status == 503 and isinstance(answer, dict) and answer.get("code") in ("resuming", "opening")
                if not held or time.monotonic() > deadline:
                    return status, answer
                time.sleep(1)

        pil.v1 = retrying
        self.exchange = f"{project}-exchange-1"
        self.users = {}
        self.helpers = []

    def compose(self, *args, timeout=600):
        return self.stack.compose(*args, timeout=timeout)

    def psql(self, db, sql):
        r = self.compose("exec", "-T", "postgres", "psql", "-q", "-U", "postgres", "-d", db, "-tA", "-v", "ON_ERROR_STOP=1", "-c", sql)
        if r.returncode != 0:
            die(f"psql {db}: {r.stderr[-500:]}")
        return r.stdout.strip()

    def v1(self, c, method, path, body=None):
        return self.pil.v1(self.stack, c, method, path, body)

    def raw(self, method, path):
        host, port = re.fullmatch(r"http://([^:]+):(\d+)", self.stack.base).groups()
        conn = http.client.HTTPConnection(host, int(port), timeout=15)
        try:
            conn.request(method, path)
            r = conn.getresponse()
            return r.status, {a.lower(): v for a, v in r.getheaders()}, r.read()
        finally:
            conn.close()

    def serving(self):
        try:
            return self.raw("GET", "/v1/status")[0]
        except (OSError, http.client.HTTPException):
            return None

    def status_answer(self):
        try:
            status, _, body = self.raw("GET", "/v1/status")
        except (OSError, http.client.HTTPException):
            return None, None, b""
        try:
            answer = json.loads(body)
        except ValueError:
            answer = None
        return status, answer, body

    def wait_caught_up(self, deadline, required=True):
        interval = int(self.env["FBX_SEAL_INTERVAL_MS"]) / 1000
        steady, last = None, "no answer"
        while True:
            now = self.monotonic()
            status, answer, body = self.status_answer()
            if status == 200:
                if steady is None:
                    steady = now
                elif now - steady >= 2 * interval:
                    return True
            else:
                steady = None
                last = answer if answer is not None else body.decode("utf-8", "replace") or "no answer"
            if now >= deadline:
                if not required:
                    return False
                die(f"/v1/status did not stay serving for two {interval * 1000:g} ms seal intervals within the wait: {last}")
            self.sleep(interval / 4)

    def markets(self):
        try:
            status, _, body = self.raw("GET", "/v1/markets")
            return status, json.loads(body or b"null")
        except (OSError, ValueError, http.client.HTTPException):
            return None, None

    def populate(self):
        status, m = None, None
        deadline = time.monotonic() + 180
        while time.monotonic() < deadline:
            status, m = self.markets()
            if status == 200 and ((m or {}).get("reference") or {}).get("price"):
                break
            time.sleep(2)
        else:
            die("the from release never served /v1/markets with a reference price")
        ticks = int(float(m["reference"]["price"]) * 100)
        self.ticks = ticks
        for label in LABELS:
            u, err = self.pil.enrolled_user(self.stack, label)
            if err:
                die(err)
            _, sess = self.v1(u["client"], "GET", "/v1/session")
            u["account"] = sess.get("account")
            if not u["account"]:
                die(f"{label}'s session opened no account")
            if label != "dave" and self.funded:
                st, _ = self.v1(u["client"], "POST", "/v1/faucet")
                if st != 200:
                    die(f"{label}'s faucet claim answered {st}")
            self.users[label] = u
        a, b, c = self.users["alice"], self.users["bob"], self.users["carol"]
        self.order_ids = {}
        if self.funded:
            for who, side, f, cid in ((a, "buy", 0.95, 1), (a, "buy", 0.94, 2), (b, "sell", 1.05, 3), (c, "buy", 0.97, 4)):
                st, ans = self.v1(who["client"], "POST", "/v1/orders", {"client_id": cid, "side": side, "price": int(ticks * f), "lots": 2, "tif": "gtc"})
                if st != 200 or ans.get("reply") != "accepted":
                    die(f"a resting {side} order answered {st} {ans}")
                who.setdefault("orders", []).append(ans.get("order"))
            st1, _ = self.v1(a["client"], "POST", "/v1/orders", {"client_id": 9, "side": "buy", "price": ticks, "lots": 1, "tif": "gtc"})
            st2, _ = self.v1(b["client"], "POST", "/v1/orders", {"client_id": 9, "side": "sell", "price": ticks, "lots": 1, "tif": "gtc"})
            if st1 != 200 or st2 != 200:
                die(f"the crossing pair answered {st1} {st2}")
            for i in range(CYCLES):
                st, ans = self.v1(b["client"], "POST", "/v1/orders", {"client_id": 100 + i, "side": "sell", "price": int(ticks * 1.2), "lots": 1, "tif": "gtc"})
                if st == 200 and isinstance(ans, dict) and ans.get("order"):
                    self.v1(b["client"], "DELETE", f"/v1/orders/{ans['order']}")
        for who, scope, name in ((a, "read", "read"), (b, "trade", "trade")):
            r = self.compose("exec", "-T", "exchange", "fbx-exchange", "key", "create", "--account", who["account"], "--scope", scope)
            if r.returncode != 0:
                die(f"key create {scope}: {r.stderr[-300:]}")
            path = self.keys / f"{name}.json"
            self.pil.page_e2e.private(path, r.stdout.strip())
            setattr(self, f"{name}_key", path)
        st, ob = self.pil.signed_ready(self.stack.base, str(self.read_key), "GET", "/v1/balance")
        if st != 200:
            die(f"the read key reads {st}")
        self.old_key_balance = bare(ob)
        time.sleep(4)

    def measure(self):
        s = {"chain": self.psql("journal", CHAIN_SQL),
             "accounts": self.psql("identity", "SELECT count(*) FROM account"),
             "api_keys": self.psql("identity", "SELECT count(*) || '|' || md5(string_agg(encode(id, 'hex') || state || permissions::text, ',' ORDER BY id)) FROM api_key"),
             "refinery_journal": self.psql("journal", HISTORY_SQL),
             "refinery_identity": self.psql("identity", HISTORY_SQL),
             "kratos_identities": self.psql("kratos", "SELECT count(*) FROM identities"),
             "kratos_sessions_active": self.psql("kratos", "SELECT count(*) FILTER (WHERE active AND expires_at > now()) FROM sessions"),
             "lease": self.psql("journal", "SELECT epoch || '|' || holder FROM lease"),
             "schema_journal": sorted(self.psql("journal", SCHEMA_SQL).splitlines()),
             "schema_identity": sorted(self.psql("identity", SCHEMA_SQL).splitlines()),
             "users": {}}
        for name, u in self.users.items():
            s1, sess = self.pil.v1(self.stack, u["client"], "GET", "/v1/session")
            s2, orders = self.pil.v1(self.stack, u["client"], "GET", "/v1/orders/open")
            s3, bal = self.pil.v1(self.stack, u["client"], "GET", "/v1/balance")
            s4, _ = u["client"].call("GET", "/sessions/whoami")
            s["users"][name] = {"session": s1, "account": sess.get("account") if isinstance(sess, dict) else None, "whoami": s4,
                                "orders_status": s2, "orders": bare(orders), "balance_status": s3, "balance": bare(bal)}
        return s

    def probes(self):
        out = {}
        for path in ("/v1/status", "/v1/live", "/v1/markets"):
            st, h, body = self.raw("GET", path)
            try:
                j = json.loads(body)
            except ValueError:
                j = None
            out[path] = {"status": st, "shape": sorted(shape(j)), "headers": {a: h.get(a) for a in ("content-type", "cache-control", "x-content-type-options")}}
            if st != 200:
                if isinstance(j, dict):
                    out[path].update({key: j.get(key) for key in ("code", "state", "message")})
                else:
                    out[path]["body"] = body.decode("utf-8", "replace")
        c = self.k.Client(self.stack.auth)
        status, answer = self.pil.join(c, f"stranger-{secrets.token_hex(4)}@example.test", secrets.token_urlsafe(18))
        out["uninvited_signup"] = {"status": status, "answer": json.dumps(answer, sort_keys=True)[:300]}
        return out

    def environment(self):
        envs = docker("inspect", "-f", "{{range .Config.Env}}{{println .}}{{end}}", self.exchange).stdout
        tcp = docker("exec", self.exchange, "cat", "/proc/net/tcp", "/proc/net/tcp6").stdout
        ports = sorted({int(line.split()[1].split(":")[1], 16) for line in tcp.splitlines()[1:]
                        if len(line.split()) > 3 and line.split()[3] == "0A" and line.split()[1].split(":")[0] != "0B00007F"})
        published = docker("ps", "--filter", f"label=com.docker.compose.project={self.project}", "--format", "{{.Ports}}").stdout
        log = docker("logs", self.exchange)
        bad = [ln for ln in (log.stdout + log.stderr).splitlines() if re.search(r"(?i)\b(error|panic|fatal)\b", ln)]
        return {"env": envs, "ports": ports, "published": published.strip(), "log_bad": bad}

    def volumes(self):
        return docker("volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={self.project}").stdout.split()

    def declared_volumes(self):
        r = self.compose("config", "--volumes")
        if r.returncode != 0:
            die(f"compose config --volumes exited {r.returncode}: {r.stderr[-300:]}")
        return [f"{self.project}_{name}" for name in r.stdout.split()]

    def facts(self, carried):
        info = docker("inspect", "-f", "{{.Image}}|{{.RestartCount}}", self.exchange).stdout.strip().split("|")
        vols = self.volumes()
        st, ob = self.pil.signed_ready(self.stack.base, str(self.read_key), "GET", "/v1/balance")
        st2, tr = self.pil.signed_ready(self.stack.base, str(self.trade_key), "GET", "/v1/orders/open")
        return {**carried, "project": self.project, "volumes": vols, "volumes_declared": self.declared_volumes(), "running_image_id": info[0], "restarts": info[1],
                "read_key_status": st, "read_key_same": st == 200 and bare(ob) == self.old_key_balance,
                "trade_key_status": st2, "trade_key_orders": len(bare(tr).get("orders", [])) if isinstance(tr, dict) else -1,
                "probes_new": self.probes(), **self.environment(), "final_chain": self.psql("journal", CHAIN_SQL)}

    def upgrade(self, from_images, to_images, bound):
        for name, ref in from_images.items():
            self.tag(name, ref)
        r = self.compose("build", "page-feed", timeout=2400)
        if r.returncode != 0:
            die(f"the feed fixture image did not build: {r.stderr[-800:]}")
        boundary = self.align_to_the_hour() if self.snapshots else None
        if self.hosted:
            self.pilot_settings("from")
        r = self.compose("up", "-d", "--wait", "--no-build", "front", "mailpit", timeout=1800)
        if r.returncode != 0:
            die(f"the from stack did not come up: {r.stderr[-1500:]}\n{self.compose('logs', '--no-color', '--tail', '60').stdout[-3000:]}")
        self.stack.base = f"http://127.0.0.1:{self.env['FBX_PORT']}"
        self.stack.auth = self.stack.base + "/auth"
        self.stack.mailpit = f"http://127.0.0.1:{self.env['FBX_MAIL_PORT']}"
        self.populate()
        if self.snapshots:
            if self.started_at() >= boundary:
                die(f"the from exchange started {self.started_at() - boundary:.0f} s after the hour it was aligned to: the stack took longer than the {SNAPSHOT_LEAD_S} s lead")
            self.say(f"the from stack is up and populated {boundary - time.time():.0f} s before its first hourly snapshot")
            self.old_snapshot = self.wait_snapshot(0)
            say(f"the from release wrote its hourly snapshot of {self.old_snapshot[0]}")
        if self.hosted:
            self.orders(1)
            stage = self.begin("the old release, before its hour", hour=True, reject=True)
            if not stage["serving"] or stage["changed"] or self.place("dave", 1, "buy", self.ticks * 2)[:2] != (409, "funds"):
                die(f"the old release did not carry its own state over its own restart: {stage}")
            self.old_snapshot = stage["wrote"]
            self.orders(2)
            self.old_key_balance = bare(self.pil.signed_ready(self.stack.base, str(self.read_key), "GET", "/v1/balance")[1])
        seq1 = self.psql("journal", "SELECT line FROM journal WHERE seq = 1")
        if '"kind":"launch"' not in seq1:
            die(f"the from journal's seq 1 is not a launch record: {seq1[:100]}")
        before = self.measure()
        probes_old = self.probes()
        say("BEFORE chain", before["chain"], "journal versions", before["refinery_journal"], "identity", before["refinery_identity"])
        volumes_before = self.volumes()
        if self.hosted:
            self.held, crossed = self.users_seen(), self.replayed(STARTS["upgraded"][3], self.old_snapshot[1])
            self.scan("the old release")
        r = self.compose("down", timeout=1800)
        if r.returncode != 0:
            die(f"compose down exited {r.returncode}: {r.stderr[-500:]}")
        for name, ref in to_images.items():
            self.tag(name, ref)
        if self.hosted:
            self.pilot_settings("to")
        t_up = time.monotonic()
        t_up_wall = time.time()
        up = subprocess.Popen(["docker", "compose", "-p", self.project, *self.pil.FILES, "up", "-d", "--no-build", "front", "mailpit"],
                              env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        first_wall = None
        while time.monotonic() - t_up < 900:
            if self.markets()[0] == 200:
                first_wall = time.time()
                break
            if self.hosted and self.restarts() not in ("", "0"):
                raise NeverServed(self.last_lines())
            time.sleep(0.25)
        _, uerr = up.communicate(timeout=900)
        if up.returncode != 0:
            die(f"compose up with the to images exited {up.returncode}: {uerr[-800:]}")
        if first_wall is None and self.hosted:
            raise NeverServed(self.last_lines())
        if first_wall is None:
            die("the to exchange never served /v1/markets within 900 s")
        started = docker("inspect", "-f", "{{.State.StartedAt}}", self.exchange).stdout.strip()
        m = re.fullmatch(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(?:\.(\d+))?Z", started)
        if not m:
            die(f"unreadable StartedAt {started!r}")
        epoch = datetime.strptime(m.group(1), "%Y-%m-%dT%H:%M:%S").replace(tzinfo=timezone.utc).timestamp() + float("0." + (m.group(2) or "0"))
        time.sleep(3)
        after = self.measure()
        if self.hosted:
            self.upgraded = {"line": self.start_said(), "served_s": first_wall - epoch, "serving": True, "restarts": self.restarts(),
                             "changed": state_changes(self.held, self.users_seen()) + self.gone_again(), "crossed": crossed}
        b = self.users["bob"]
        st, ans = (None, {}) if not self.funded else self.v1(b["client"], "POST", "/v1/orders", {"client_id": 5000, "side": "sell", "price": int(self.ticks * 1.25), "lots": 1, "tif": "gtc"})
        if st == 200 and isinstance(ans, dict) and ans.get("order"):
            self.v1(b["client"], "DELETE", f"/v1/orders/{ans['order']}")
        carried = {"unfunded": not self.funded, "to_image_id": docker("image", "inspect", "-f", "{{.Id}}", f"fbx-exchange:{self.project}").stdout.strip(),
                   "from_start_s": first_wall - epoch, "bound_s": bound,
                   "bob_orders_before": len(before["users"]["bob"]["orders"].get("orders", [])),
                   "new_order_status": st, "new_order_reply": ans.get("reply") if isinstance(ans, dict) else None,
                   "probes_old": probes_old, "volumes_before": volumes_before}
        say(f"served {first_wall - epoch:.1f} s after the process started, {first_wall - t_up_wall:.1f} s after compose up began")
        return before, after, self.facts(carried), carried

    def align_to_the_hour(self):
        every = snapshot_every_s()
        now = int(self.clock())
        wait = hour_wait(now, every, SNAPSHOT_LEAD_S)
        boundary = now + wait + SNAPSHOT_LEAD_S
        at = datetime.fromtimestamp(boundary, timezone.utc).strftime("%H:%M:%SZ")
        self.say(f"the snapshot stages need the from release's hourly snapshot: the stack waits {wait} s to start {SNAPSHOT_LEAD_S} s before {at}")
        self.sleep(wait)
        return boundary

    def newest_snapshot(self):
        line = self.psql("journal", "SELECT line FROM journal WHERE kind = 'snapshot' ORDER BY seq DESC LIMIT 1")
        if not line:
            return None
        body = json.loads(line)["body"]
        return f"{body['covers_gen']}:{body['covers_seq']}", int(body["covers_seq"])

    def wait_snapshot(self, after_seq, within=3900, every=15):
        deadline = self.monotonic() + within
        while self.monotonic() < deadline:
            found = self.newest_snapshot()
            if found and found[1] > after_seq:
                return found
            self.sleep(every)
        die(f"no hourly snapshot after seq {after_seq} within {within // 60} minutes")

    def snapshot_keys(self, seq):
        r = docker("exec", f"{self.project}-minio-1", "find", BUCKET_SNAPSHOTS, "-mindepth", "2", "-maxdepth", "2")
        if r.returncode != 0:
            die(f"listing {BUCKET_SNAPSHOTS} in the MinIO container exited {r.returncode}: {r.stderr[-300:]}")
        names = [Path(p).name for p in r.stdout.split()]
        return sorted(n.lstrip("0") for n in names if n.split(".")[0].lstrip("0") == str(seq))

    def started_at(self):
        started = docker("inspect", "-f", "{{.State.StartedAt}}", self.exchange).stdout.strip()
        m = re.fullmatch(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(?:\.(\d+))?Z", started)
        if not m:
            die(f"unreadable StartedAt {started!r}")
        return datetime.strptime(m.group(1), "%Y-%m-%dT%H:%M:%S").replace(tzinfo=timezone.utc).timestamp() + float("0." + (m.group(2) or "0"))

    def start_said(self):
        log = docker("logs", self.exchange)
        lines = [ln for ln in (log.stdout + log.stderr).splitlines() if ln.startswith("start: ")]
        return lines[-1] if lines else None

    def pruned_said(self):
        log = docker("logs", self.exchange)
        lines = [ln for ln in (log.stdout + log.stderr).splitlines() if ln.startswith("snapshots: pruned ")]
        return lines[-1] if lines else None

    def snapshot_record(self, seq):
        line = self.psql("journal", "SELECT line FROM journal WHERE kind = 'snapshot' "
                         f"AND (line::jsonb->'body'->>'covers_seq')::bigint = {int(seq)} ORDER BY seq DESC LIMIT 1")
        if not line:
            die(f"no snapshot record covers seq {seq}")
        record = json.loads(line)
        return int(record["body"]["format"]), int(record.get("fmt", 1))

    def users_state(self):
        return {name: (u["orders_status"], u["orders"], u["balance_status"], u["balance"]) for name, u in self.measure()["users"].items()}

    def quiet_counters(self, label):
        r = self.compose("stop", "exchange", "front", timeout=900)
        if r.returncode != 0:
            die(f"{label}: stopping the exchange exited {r.returncode}: {r.stderr[-500:]}")
        deadline = time.monotonic() + QUIET_S
        sessions = ("SELECT count(*) FROM pg_stat_activity WHERE datname = 'journal' AND pid <> pg_backend_pid() "
                    "AND backend_type IN ('client backend', 'autovacuum worker')")
        while int(self.psql("journal", sessions)) > 0:
            if time.monotonic() > deadline:
                seen = self.psql("journal", "SELECT string_agg(backend_type || ' ' || coalesce(usename, '') || ' ' || coalesce(application_name, '') || ' '"
                                 " || left(coalesce(query, ''), 80), '; ') FROM pg_stat_activity WHERE datname = 'journal' AND pid <> pg_backend_pid()")
                die(f"{label}: journal sessions were still open {QUIET_S} s after the exchange stopped: {seen}")
            self.sleep(0.5)
        last = None
        while True:
            now = self.journal_counters()
            if now == last:
                return now
            if time.monotonic() > deadline:
                die(f"{label}: the journal's read counters still moved {QUIET_S} s after the exchange stopped")
            last = now
            self.sleep(1)

    def journal_counters(self):
        line = self.psql("journal", "SELECT t.seq_tup_read + coalesce(t.idx_tup_fetch, 0) || '|' || coalesce(d.stats_reset::text, '') || '|' || "
                         "coalesce(to_jsonb(t) ->> 'stats_reset', '') || '|' || (t.autovacuum_count + t.autoanalyze_count) "
                         "FROM pg_stat_user_tables t, pg_stat_database d WHERE t.schemaname = 'public' AND t.relname = 'journal' AND d.datname = 'journal'")
        rows, db_reset, table_reset, auto = line.split("|")
        return {"rows": int(rows), "db_reset": db_reset or None, "table_reset": table_reset or None, "autovacuum": int(auto)}

    def wait_for_the_tail(self, snapshot_at):
        every = snapshot_every_s()
        wait = rollback_wait(int(self.clock()), snapshot_at, every, ROLLBACK_LEAD_S)
        self.say(f"the rollback to S1a takes the largest tail the hourly schedule allows: it waits {wait} s, to {ROLLBACK_LEAD_S} s before the next hourly snapshot")
        self.sleep(wait)

    def recreate(self, label, required=True):
        for service in ("exchange", "front"):
            r = self.compose("up", "-d", "--no-build", "--no-deps", "--force-recreate", service, timeout=900)
            if r.returncode != 0 and required:
                die(f"{label}: recreating the {service} exited {r.returncode}: {r.stderr[-500:]}")

    def restage(self, images, compressed, label, count_reads=False, users=True, pruned=False):
        held = self.users_state() if users else None
        for name, ref in images.items():
            self.tag(name, ref)
        if compressed:
            self.env["FBX_COMPRESSED_SNAPSHOTS"] = "true"
        else:
            self.env.pop("FBX_COMPRESSED_SNAPSHOTS", None)
        if pruned:
            self.env["FBX_PRUNED_SNAPSHOTS"] = "true"
        else:
            self.env.pop("FBX_PRUNED_SNAPSHOTS", None)
        self.stack.env = self.env
        read_before = self.quiet_counters(label) if count_reads else None
        self.recreate(label)
        deadline = time.monotonic() + 900
        while self.markets()[0] != 200:
            if time.monotonic() > deadline:
                logs = docker("logs", "--tail", "40", self.exchange)
                die(f"{label}: the exchange never served /v1/markets within 900 s; its last lines:\n{(logs.stdout + logs.stderr)[-4000:]}")
            time.sleep(0.25)
        served = time.time() - self.started_at()
        while self.serving() != 200 and time.monotonic() < deadline:
            time.sleep(0.5)
        stage = {"line": self.start_said(), "served_s": served}
        if count_reads:
            after = self.quiet_counters(label)
            stage["rows_read"], stage["rows_why"] = None, None
            if (after["db_reset"], after["table_reset"]) != (read_before["db_reset"], read_before["table_reset"]) or after["rows"] < read_before["rows"]:
                stage["rows_why"] = f"the statistics were reset between the counts: {read_before} then {after}"
            elif after["autovacuum"] != read_before["autovacuum"]:
                stage["rows_why"] = f"autovacuum ran on journal between the counts: {read_before} then {after}"
            else:
                stage["rows_read"] = after["rows"] - read_before["rows"]
            say(f"{label}: the journal table's seq_tup_read + idx_tup_fetch rose {stage['rows_read']} over its start and run until stopped"
                + (f"; no count: {stage['rows_why']}" if stage["rows_why"] else ""))
            r = self.compose("up", "-d", "--no-build", "--no-deps", "exchange", "front", timeout=900)
            if r.returncode != 0:
                die(f"{label}: starting the exchange again exited {r.returncode}: {r.stderr[-500:]}")
            while (self.markets()[0] != 200 or self.serving() != 200) and time.monotonic() < deadline + 900:
                time.sleep(0.5)
        stage["state_same"] = self.users_state() == held if users else None
        say(f"{label}: served {served:.1f} s after its process started; {stage['line']}")
        return stage

    def snapshot_stages(self, from_images, to_images, bound, carried, before, after):
        old_at, old_seq = self.old_snapshot
        same = all((after["users"][n]["orders"], after["users"][n]["balance"]) == (b["orders"], b["balance"]) for n, b in before["users"].items())
        f = {"old": old_at, "bound_s": bound, "keys_old": self.snapshot_keys(old_seq),
             "stages": {"s1a": {"line": self.start_said(), "served_s": carried["from_start_s"], "state_same": same}}}
        f["stages"]["s1b"] = self.restage(to_images, True, "S1b")
        new_at, new_seq = self.wait_snapshot(old_seq)
        seen = int(self.clock())
        say(f"S1b wrote its hourly snapshot of {new_at}")
        f["new"], f["keys_new"] = new_at, self.snapshot_keys(new_seq)
        f["stages"]["s1b_again"] = self.restage(to_images, True, "S1b restarted")
        self.wait_for_the_tail(seen)
        head = int(self.psql("journal", "SELECT max(seq) FROM journal"))
        seals = int((self.clock() - seen) * 1000 // int(self.env["FBX_SEAL_INTERVAL_MS"]))
        f["tail"] = {"rows": head - new_seq, "seals": seals}
        say(f"the rollback's tail: {head - new_seq} records after the .z snapshot, {seals} seals since it was seen")
        f["stages"]["rollback"] = self.restage(to_images, False, "rolled back to S1a")
        rolled_at, rolled_seq = self.wait_snapshot(new_seq)
        say(f"the rolled-back S1a wrote its hourly snapshot of {rolled_at}")
        f["rolled"], f["keys_rolled"] = rolled_at, self.snapshot_keys(rolled_seq)
        f["stages"]["below"] = self.restage(from_images, False, "rolled back below S1a", count_reads=True)
        return report_snapshots(judge_snapshots(f))

    def pilot_settings(self, release):
        self.env["FBX_COMPRESSED_SNAPSHOTS"] = "true" if self.settings[release] else "false"
        self.stack.env = self.env

    def running(self, *services):
        r = docker("ps", "--filter", f"label=com.docker.compose.project={self.project}", "--format", '{{.Label "com.docker.compose.service"}}')
        if r.returncode != 0:
            die(f"docker ps exited {r.returncode}: {r.stderr[-300:]}")
        return sorted(set(services) & set(r.stdout.split()))

    def restarts(self):
        return docker("inspect", "-f", "{{.RestartCount}}", self.exchange).stdout.strip()

    def last_lines(self):
        log = docker("logs", "--tail", "4", self.exchange)
        return " | ".join((log.stdout + log.stderr).splitlines())

    def served(self, label, within):
        deadline, served = self.monotonic() + within, None
        while served is None and self.monotonic() < deadline:
            if self.markets()[0] == 200:
                served = self.clock() - self.started_at()
            else:
                self.sleep(0.25)
        serving = served is not None and self.wait_caught_up(deadline, required=False)
        stage = {"line": self.start_said(), "served_s": served, "serving": serving, "said": self.last_lines(), "changed": [], "restarts": self.restarts()}
        self.say(f"{label}: serving {serving}, served {served} s after its process started; {stage['line']}")
        return stage

    def near(self, kind, what, took, bound):
        self.margins[kind] = max(self.margins.get(kind, (0, "")), (took / bound, f"{kind}: {what} {took:.1f} s of {bound:g} s"))

    def scan(self, label):
        bad = self.environment()["log_bad"] + ([f"RestartCount {self.restarts()}"] if self.restarts() != "0" else [])
        self.log_bad += [f"{label}: {line}" for line in bad]

    def replayed(self, label, after):
        counts = self.psql("journal", f"SELECT string_agg(kind || '=' || n, ' ') FROM (SELECT kind, count(*) n FROM journal WHERE seq > {int(after)} GROUP BY kind) t")
        crossed = {kind: int(n) for kind, n in parse_chain(counts).items()}
        self.say(f"{label} replays {crossed}; NOT CROSSED, though the pilot can write them: {sorted(PILOT_KINDS - set(crossed))}")
        return crossed

    def begin(self, label, images=None, release=None, hour=False, reject=False):
        if self.up:
            self.held = self.users_seen()
        r = self.compose("stop", "exchange", "front", timeout=900)
        if r.returncode != 0:
            die(f"{label}: stopping the exchange and the front exited {r.returncode}: {r.stderr[-500:]}")
        if self.up:
            self.scan(f"before {label}")
        earlier, within = self.newest_snapshot(), STEP_LEAD_S if hour else start_bound_s()
        if reject:
            self.journal_rejection()
        crossed = self.replayed(label, earlier[1] if earlier else 0)
        for name, ref in (images or {}).items():
            self.tag(name, ref)
        if release:
            self.pilot_settings(release)
        if hour:
            boundary = step_boundary(self.clock(), snapshot_every_s())
            self.hosted.step(boundary - STEP_LEAD_S, self.running("exchange", "front"))
            self.near("clock", "ahead", self.hosted.ahead, STEP_TOTAL_MAX_S)
        self.recreate(label, required=False)
        stage = {**self.served(label, within), "crossed": crossed}
        self.up = stage["serving"] = stage["serving"] and not (hour and self.clock() >= boundary)
        if not self.up:
            return stage
        self.near("start", label, stage["served_s"], within)
        if hour:
            stage["wrote"] = self.wait_snapshot(earlier[1] if earlier else 0, STEP_SNAPSHOT_WAIT_S, 1)
            self.near("snapshot", label, self.clock() - boundary + STEP_LEAD_S, STEP_SNAPSHOT_WAIT_S)
        stage["changed"] = state_changes(self.held, self.users_seen()) + self.gone_again()
        return stage

    def journal_rejection(self):
        head = json.loads(self.psql("journal", "SELECT line FROM journal ORDER BY seq DESC LIMIT 1"))
        body = {"book": "BTC-USDT", "client_id": 1, "lots": 1, "price": self.ticks, "reason": "funds", "reference": self.ticks, "side": "buy", "tif": "gtc"}
        line = json.dumps({**head, "account": self.users["dave"]["account"], "body": body, "kind": "order_rejected", "seq": head["seq"] + 1,
                           "prev": self.psql("journal", "SELECT encode(hash, 'hex') FROM journal ORDER BY seq DESC LIMIT 1")}, sort_keys=True, separators=(",", ":"))
        epoch = self.psql("journal", "SELECT fbx_acquire('rollback-rehearsal', 120000)")
        self.psql("journal", f"SELECT fbx_append({epoch}, ARRAY['{line}']::text[])")
        self.psql("journal", f"SELECT fbx_release({epoch})")
        self.repeats.append(("dave", 1, "buy", self.ticks * 2))
        self.held.pop("dave")

    def ask(self, who, method, path, body=None):
        status, answer = self.v1(self.users[who]["client"], method, path, body)
        return status, answer.get("reply") or answer.get("code"), answer.get("new") or answer.get("order")

    def place(self, who, client_id, side, price, lots=1, tif="gtc"):
        return self.ask(who, "POST", "/v1/orders", {"client_id": client_id, "side": side, "price": price, "lots": lots, "tif": tif})

    def open_lots(self, who):
        return {o["id"]: o["lots"] for o in self.v1(self.users[who]["client"], "GET", "/v1/orders/open")[1]["orders"]}

    def until(self, what, done):
        t0 = self.monotonic()
        while not done():
            if self.monotonic() - t0 > SETTLE_S:
                die(f"{what} did not settle within {SETTLE_S} s")
            self.sleep(0.25)
        self.near("settle", what, self.monotonic() - t0, SETTLE_S)

    def orders(self, n):
        price = lambda part: int(self.ticks * part)

        def must(want, got):
            if got[:2] != want:
                die(f"orders {n}: an answer was {got}, not {want}")
            return got[2]

        def put(who, k, side, part, lots=1, tif="gtc"):
            return must((200, "accepted"), self.place(who, 1000 * n + k, side, price(part), lots, tif))

        change = lambda order, part, lots, expected: self.ask("alice", "PATCH", f"/v1/orders/{order}", {"price": price(part), "lots": lots, "expected": expected})
        if self.rest:
            must((200, "cancelled"), self.ask("alice", "DELETE", f"/v1/orders/{self.rest}"))
        put("alice", 1, "buy", 0.93)
        cancelled = put("alice", 2, "buy", 0.92)
        must((200, "cancelled"), self.ask("alice", "DELETE", f"/v1/orders/{cancelled}"))
        must((200, "modified"), change(put("alice", 3, "buy", 0.91, lots=3), 0.91, 2, 3))
        must((200, "replaced"), change(put("alice", 4, "buy", 0.9), 0.905, 1, 1))
        put("carol", 5, "buy", 0.96)
        must((200, None), self.ask("carol", "DELETE", "/v1/orders"))
        put("carol", 6, "buy", 0.97)
        lapsed = put("alice", 7, "buy", 0.89, tif="ioc")
        self.rest, sold = put("alice", 8, "buy", 1, lots=3), put("bob", 8, "sell", 1)
        self.until(f"orders {n}", lambda: self.open_lots("alice").get(self.rest) == 2 and lapsed not in self.open_lots("alice") and sold not in self.open_lots("bob"))
        must((409, "changed_by_fill"), change(self.rest, 1, 1, 3))
        for who, order, why in (("alice", cancelled, "already_cancelled"), ("alice", lapsed, "already_expired"), ("bob", sold, "already_filled")):
            must((409, why), self.ask(who, "DELETE", f"/v1/orders/{order}"))
            self.gone.append((who, order, why))
        self.repeats += [("alice", 1000 * n + 7, "buy", price(0.8)), ("bob", 1000 * n + 8, "sell", price(1.3))]

    def gone_again(self):
        return [f"{who}'s gone order {order} answers {got}, not {want}" for who, order, want in self.gone
                for got in [self.ask(who, "DELETE", f"/v1/orders/{order}")[:2]] if got != (409, want)]

    def history(self, user):
        rows = int(self.psql("journal", f"SELECT count(*) FROM journal WHERE line::jsonb->>'account' = '{user['account']}'"))
        generation, page = json.loads(self.psql("journal", "SELECT line FROM journal WHERE seq = 1"))["gen"], []

        def read():
            page[:] = self.v1(user["client"], "GET", f"/v1/history?from_gen={generation}&from_seq=1")
            return page[0] != 200 or len(page[1]["entries"]) >= rows
        self.until("a history", read)
        return page[1]["entries"] if page[0] == 200 else page

    def users_seen(self):
        seen = {}
        for name, user in self.users.items():
            (orders_status, orders), (balance_status, balance) = (self.v1(user["client"], "GET", path) for path in ("/v1/orders/open", "/v1/balance"))
            seen[name] = {"open orders": bare(orders).get("orders", orders_status), "balance": bare(balance) if balance_status == 200 else balance_status,
                          "history": self.history(user), "first answers": [self.place(*again) for again in self.repeats if again[0] == name]}
        return seen

    def make_key(self, name):
        r = self.compose("exec", "-T", "exchange", "fbx-exchange", "key", "create", "--account", self.users["bob"]["account"], "--scope", "read")
        if r.returncode != 0:
            die(f"key create {name}: {r.stderr[-300:]}")
        self.pil.page_e2e.private(self.keys / f"{name}.json", r.stdout.strip())

    def access(self, label):
        problems = [f"{label}: the {key.stem} key answers {status}" for key in sorted(self.keys.glob("*.json"))
                    for status in [self.pil.signed_ready(self.stack.base, str(key), "GET", "/v1/balance")[0]] if status != 200]
        bob = self.users["bob"]
        client, signed, _ = self.pil.password_login(self.stack, bob["address"], bob["password"])
        who, _, bob["step"] = self.pil.second_factor(client, bob["secret"], bob["step"])
        status, session = self.v1(client, "GET", "/v1/session")
        if (signed, who, status) != (422, 200, 200) or session.get("account") != bob["account"]:
            problems.append(f"{label}: signing in anew answered {signed}, {who}, then the session {status} {session}")
        guest, why = self.pil.enrolled_user(self.stack, "guest")
        status, session = self.v1(guest["client"], "GET", "/v1/session") if guest else (None, why)
        if status != 200 or not session.get("account"):
            problems.append(f"{label}: a new sign-up answered {status} {session}")
        return problems

    def rollback_stages(self, from_images, to_images, bound):
        old, old_seq = self.old_snapshot
        f = {"bound_s": bound, **self.settings, "old": old, "keys_old": self.snapshot_keys(old_seq), "access": {}, "log_bad": self.log_bad,
             "stages": {"upgraded": self.upgraded}}

        def start(name, images, hour=False):
            f["stages"][name] = self.begin(STARTS[name][3], images, STARTS[name][2], hour)
            return self.up

        self.orders(3)
        self.make_key("newer")
        if start("own", from_images):
            f["access"]["own"] = self.access(STARTS["own"][3])
            self.orders(4)
        if start("forward", to_images) and start("next_hour", to_images, hour=True):
            f["new"], new_seq = f["stages"]["next_hour"]["wrote"]
            f["keys_new"] = self.snapshot_keys(new_seq)
            self.orders(5)
            f["chain_before"] = self.psql("journal", CHAIN_SQL)
            if start("back", from_images):
                f["access"]["back"] = self.access(STARTS["back"][3])
                f["order"] = self.place("bob", 9000, "sell", int(self.ticks * 1.25))
                f["chain_after"] = self.psql("journal", CHAIN_SQL)
                self.scan(STARTS["back"][3])
        self.say("nearest its bound: " + "; ".join(text for _, text in self.margins.values()))
        return report_rollback(judge_rollback(f))

    def prune_restage(self, images, label, pruned):
        stage = self.restage(images, False, label, pruned=pruned)
        stage["pruned"] = self.pruned_said()
        return stage

    def prune_stages(self, to_images, bound, before, after, carried):
        old_at, old_seq = self.old_snapshot
        same = all((after["users"][n]["orders"], after["users"][n]["balance"]) == (b["orders"], b["balance"]) for n, b in before["users"].items())
        old_format, record_format = self.snapshot_record(old_seq)
        f = {"bound_s": bound, "old": old_at, "old_format": old_format, "record_format": record_format,
             "stages": {"s2a": {"line": self.start_said(), "pruned": self.pruned_said(), "served_s": carried["from_start_s"], "state_same": same}}}
        f["stages"]["s2b"] = self.prune_restage(to_images, "S2b", True)
        new_at, new_seq = self.wait_snapshot(old_seq)
        f["new"], f["new_format"] = new_at, self.snapshot_record(new_seq)[0]
        say(f"S2b wrote its hourly snapshot of {new_at} in encoding {f['new_format']}")
        f["stages"]["s2b_again"] = self.prune_restage(to_images, "S2b restarted", True)
        f["stages"]["rollback"] = self.prune_restage(to_images, "rolled back to S2a", False)
        rolled_at, rolled_seq = self.wait_snapshot(new_seq)
        f["rolled"], f["rolled_format"] = rolled_at, self.snapshot_record(rolled_seq)[0]
        say(f"the rolled-back S2a wrote its hourly snapshot of {rolled_at} in encoding {f['rolled_format']}")
        return report_prune(judge_prune(f))

    def switch_load(self, records):
        self.compose("stop", "exchange", "front", timeout=900)
        self.psql("journal", "TRUNCATE journal, segment")
        changed = self.psql("journal", "UPDATE archive_walk SET through = 0, through_generation = NULL, through_hash = NULL, breach_first = NULL, "
                            "breach_generation = NULL, breach = NULL WHERE id = 1 RETURNING id")
        if changed != "1":
            die(f"the archive walk reset changed {changed!r}, not its one row (V19 inserts it)")
        r = self.mc("rm", "--recursive", "--force", "local/fbx-journal")
        if r.returncode != 0:
            die(f"the bucket's earlier objects were not hidden: {r.stderr[-300:]}")
        listed = self.mc("ls", "local/fbx-journal/")
        if listed.returncode != 0:
            die(f"the bucket could not be listed: {listed.stderr[-300:]}")
        beside = set(re.findall(r"\s([0-9a-f]{32})/$", listed.stdout, re.M))
        own = json.loads(records[0]["line"]).get("gen")
        beside |= {own} if own else set()
        self.env["FBX_LAUNCH_BESIDE"] = ",".join(sorted(beside))
        self.stack.env = self.env
        extra = str(HERE / "upgrade_rehearsal.switch.compose.yaml")
        if extra not in self.pil.FILES:
            self.pil.FILES += ["-f", extra]
        deadline = time.monotonic() + 90
        epoch = None
        while time.monotonic() < deadline:
            try:
                epoch = self.psql("journal", "SELECT fbx_acquire('switch-rehearsal', 120000)")
                break
            except SystemExit:
                time.sleep(2)
        if epoch is None:
            die("the switch rehearsal could not take the lease after the exchange stopped")
        lines = ", ".join("'" + record["line"].replace("'", "''") + "'" for record in records)
        self.psql("journal", f"SELECT fbx_append({epoch}, ARRAY[{lines}]::text[])")
        self.psql("journal", f"SELECT fbx_release({epoch})")

    def mc(self, *args):
        container = f"{self.project}-minio-1"
        envs = dict(line.split("=", 1) for line in docker("inspect", "-f", "{{range .Config.Env}}{{println .}}{{end}}", container).stdout.splitlines() if "=" in line)
        if "MINIO_ROOT_USER" not in envs or "MINIO_ROOT_PASSWORD" not in envs:
            die(f"the minio container names no root credentials: {sorted(envs)}")
        host = f"http://{envs['MINIO_ROOT_USER']}:{envs['MINIO_ROOT_PASSWORD']}@127.0.0.1:9000"
        return docker("exec", "-e", f"MC_HOST_local={host}", container, "mc", *args)

    def switch_object(self, obj, generation, seq, put=True):
        container = f"{self.project}-minio-1"
        key = f"snapshots/{generation}/{seq:020}"
        if put:
            with tempfile.NamedTemporaryFile(delete=False) as handle:
                handle.write(obj)
                local = handle.name
            os.chmod(local, 0o644)
            copied = docker("cp", local, f"{container}:/tmp/switch-object")
            if copied.returncode != 0:
                die(f"the switch object did not reach the minio container: {copied.stderr[-300:]}")
            r = self.mc("cp", "/tmp/switch-object", f"local/fbx-journal/{key}")
        else:
            r = self.mc("rm", f"local/fbx-journal/{key}")
        if r.returncode != 0:
            die(f"the switch object at {key} was not {'put' if put else 'removed'}: {r.stderr[-300:]}")

    def switch_reader(self, images, label):
        stage = self.restage(images, False, label, users=False)
        stage["serving"] = self.serving() == 200
        return stage

    def switch_refusal(self, images, label):
        for name, ref in images.items():
            self.tag(name, ref)
        self.env.pop("FBX_COMPRESSED_SNAPSHOTS", None)
        self.stack.env = self.env
        r = self.compose("up", "-d", "--no-build", "--no-deps", "--force-recreate", "exchange", timeout=900)
        if r.returncode != 0:
            die(f"{label}: recreating the exchange exited {r.returncode}: {r.stderr[-500:]}")
        deadline = self.monotonic() + REFUSAL_WAIT_S
        stage = {"log": "", "served": False, "exit_code": 0, "restarts": 0}
        while True:
            logs = docker("logs", self.exchange)
            stage["log"] = logs.stdout + "\n" + logs.stderr
            state = docker("inspect", "-f", "{{.State.Running}}|{{.State.ExitCode}}|{{.RestartCount}}", self.exchange).stdout.strip().split("|")
            if len(state) != 3:
                die(f"{label}: unreadable container state {state!r}")
            exited = state[0] == "false" and int(state[1]) != 0
            stage["exit_code"] = int(state[1]) if exited else stage["exit_code"]
            stage["restarts"] = int(state[2])
            stage["served"] = any(line.startswith("start: ") for line in stage["log"].splitlines())
            refused = any(older_refusal(switch_record()).fullmatch(line) for line in stage["log"].splitlines())
            if self.monotonic() >= deadline:
                break
            self.sleep(1)
        self.compose("stop", "exchange", timeout=900)
        say(f"{label}: refusal line {'seen' if refused else 'not seen'}, served {stage['served']}, exit {stage['exit_code']}, restarts {stage['restarts']}")
        return stage

    def switch_stages(self, older_images, to_images, bound):
        records, obj, at, generation, seq = switch_fixture()
        records, moved = retimed(records, {seq: obj}, self.clock())
        obj = moved[seq]
        f = {"bound_s": bound, "switch_at": at, "switch_record": switch_record(), "stages": {}}
        self.switch_load(records)
        self.switch_object(obj, generation, seq)
        f["stages"]["switch"] = self.switch_reader(to_images, "the switch fixture")
        f["stages"]["old"] = self.switch_refusal(older_images, "the older reader")
        self.switch_object(obj, generation, seq, put=False)
        f["stages"]["missing"] = self.switch_reader(to_images, "the switch object missing")
        self.switch_load(records[:2] + [recovery_line(records[1], SWITCH_GENERATION)])
        f["stages"]["before_cut"] = self.switch_reader(to_images, "a recovery cut before the switch")
        self.switch_load(records[:3] + [recovery_line(records[2], SWITCH_GENERATION)])
        self.switch_object(obj, generation, seq)
        f["stages"]["after_cut"] = self.switch_reader(to_images, "a recovery cut after the switch")
        fallback, older, fallback_gen, older_seq, switch_seq = fallback_fixture()
        switch_object = bytes.fromhex(json.loads(FALLBACK_FIXTURE.read_text())["switch"]["object"])
        fallback, moved = retimed(fallback, {older_seq: older, switch_seq: switch_object}, self.clock())
        older = moved[older_seq]
        f["fallback_older"], f["fallback_switch"] = f"{fallback_gen}:{older_seq}", f"{fallback_gen}:{switch_seq}"
        self.switch_load(fallback)
        self.switch_object(older, fallback_gen, older_seq)
        f["stages"]["fallback"] = self.switch_reader(to_images, "the switch object missing, an encoding-4 snapshot before it")
        return report_switch(judge_switch(f))

    def tag(self, name, ref):
        r = docker("tag", ref, f"{name}:{self.project}")
        if r.returncode != 0:
            die(f"docker tag {ref}: {r.stderr}")

    def plant_stage(self, name):
        if name == "sign_up_open":
            self.env["FBX_OPEN_REGISTRATION"] = "true"
            self.stack.env = self.env
            r = self.compose("up", "-d", "--no-build", "front", "mailpit", timeout=900)
            if r.returncode != 0:
                die(f"recreating the exchange with open registration exited {r.returncode}: {r.stderr[-500:]}")
            self.wait_caught_up(self.monotonic() + 300)
        elif name == "public_listener":
            r = docker("run", "-d", "--name", f"{self.project}-plant-listener", "--network", f"container:{self.exchange}", "--cap-drop", "ALL",
                       "--entrypoint", "socat", SOCAT, "TCP-LISTEN:9000,fork,reuseaddr", "-")
            if r.returncode != 0:
                die(f"the planted listener did not start: {r.stderr[-300:]}")
            self.helpers.append(f"{self.project}-plant-listener")
            time.sleep(1)
        elif name == "destructive_migration":
            db, sql = PLANT_SQL[name]
            self.psql(db, sql)
        elif name == "changed_balance":
            st, _ = self.v1(self.users["dave"]["client"], "POST", "/v1/faucet")
            if st != 200:
                die(f"the planted faucet claim answered {st}")
        elif name == "lost_open_order":
            c = self.users["carol"]
            st, _ = self.v1(c["client"], "DELETE", f"/v1/orders/{c['orders'][0]}")
            if st != 200:
                die(f"the planted cancel answered {st}")
        elif name == "lost_session":
            ident = self.users["bob"]["identity"]
            self.psql("kratos", f"UPDATE sessions SET active = false WHERE identity_id = '{ident}'")

    def run_plants(self, control_after, carried, settle_s):
        seen, expect, restarted = set(), set(), False
        for name, new in PLANTS.items():
            self.plant_stage(name)
            self.wait_caught_up(self.monotonic() + settle_s, required=False)
            expect |= new
            restarted = restarted or name == "sign_up_open"
            stage = {**carried, "epoch_step": 1 if restarted else 0}
            observed = self.facts(stage)
            snap = self.measure()
            got = set(report(judge(control_after, snap, observed), f"plant {name}"))
            seen = got
            if got != expect:
                die(f"plant {name}: red checks {sorted(got)}, want exactly {sorted(expect)}")
            say(f"plant {name}: red {sorted(got)} as declared")
        return seen

    def teardown(self):
        for h in self.helpers:
            docker("rm", "-f", h)
        r = self.compose("down", "-v", "--remove-orphans", "--timeout", "5", timeout=1800)
        left = docker("ps", "-aq", "--filter", f"label=com.docker.compose.project={self.project}").stdout.split()
        vols = docker("volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={self.project}").stdout.split()
        for name in ("fbx-exchange", "fbx-front", "fbx-minio", "fbx-chrony", "fbx-page-test"):
            docker("rmi", f"{name}:{self.project}")
        say(f"teardown down -v exit {r.returncode}; containers left {left}; volumes left {vols}")
        if r.returncode != 0 or left or vols:
            die(f"teardown left containers {left} or volumes {vols} (exit {r.returncode})")


PLANTS = {
    "changed_balance": {"U11"},
    "lost_open_order": {"U10"},
    "sign_up_open": {"U8", "U14"},
    "public_listener": {"U15"},
    "lost_session": {"U8", "U9"},
    "destructive_migration": {"U6", "U12"},
}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--plants", action="store_true")
    parser.add_argument("--from", dest="from_sha")
    parser.add_argument("--snapshots", action="store_true")
    parser.add_argument("--switch", action="store_true")
    parser.add_argument("--prune", action="store_true")
    parser.add_argument("--rollback", action="store_true")
    parser.add_argument("--record", metavar="DIR")
    parser.add_argument("--play-log", metavar="FILE")
    parser.add_argument("--settings-before", metavar="FILE")
    parser.add_argument("--settings-after", metavar="FILE")
    args = parser.parse_args()
    if args.plants and args.snapshots:
        die("--plants and --snapshots are separate runs: the plants change the state the snapshot stages compare")
    if args.switch and (args.plants or args.snapshots):
        die("--switch is a separate run: it truncates the journal the other stages compare")
    if args.prune and (args.plants or args.snapshots or args.switch):
        die("--prune is a separate run: it launches a record format 2 journal")
    if args.rollback and (args.plants or args.snapshots or args.switch or args.prune):
        die("--rollback is a separate run: it steps the clock")
    clock = HostedClock() if args.rollback else None
    if args.record and not (args.play_log and args.settings_before and args.settings_after):
        die("--record needs --play-log, --settings-before and --settings-after")
    tools()
    rc, head, err = git(ROOT, "rev-parse", "HEAD")
    if rc != 0:
        die(f"git rev-parse HEAD: {err}")
    rc, dirty, _ = git(ROOT, "status", "--porcelain", "--untracked-files=no")
    if dirty:
        die("the working tree has uncommitted changes to tracked files, so HEAD is not what would be built")
    try:
        from_sha, to = release_pair(ROOT, args.from_sha, head)
    except Refusal as e:
        die(str(e))
    say(f"upgrade rehearsal: from {from_sha} to {to}")
    bound = start_bound_s()
    sys.path.insert(0, str(HERE))
    sys.path.insert(0, str(HERE / "page_e2e"))
    import kratos_flows as k
    import pilot_identity_local as pil
    run = f"{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    project = f"fbx-rehearsal-{run}"
    results = None
    t0 = time.monotonic()
    with clock or contextlib.nullcontext(), tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        os.chmod(tmp, 0o755)
        from_tree = tmp / "from"
        from_tree.mkdir()
        export_tree(from_sha, from_tree)
        images = {}
        for label, tree in (("from", from_tree), ("to", ROOT)):
            build(tree, tree, f"fbx-rehearsal-build:{label}-exchange-{project}", tree / "Dockerfile")
            build(tree, tree / "deploy" / "front", f"fbx-rehearsal-build:{label}-front-{project}")
        build(ROOT, ROOT / "deploy" / "minio", f"fbx-rehearsal-build:minio-{project}")
        build(ROOT, ROOT / "deploy" / "chrony", f"fbx-rehearsal-build:chrony-{project}")
        pre = f"fbx-rehearsal-build:"
        from_images = {"fbx-exchange": f"{pre}from-exchange-{project}", "fbx-front": f"{pre}from-front-{project}",
                       "fbx-minio": f"{pre}minio-{project}", "fbx-chrony": f"{pre}chrony-{project}"}
        to_images = {"fbx-exchange": f"{pre}to-exchange-{project}", "fbx-front": f"{pre}to-front-{project}"}
        older_images = {}
        if args.switch:
            if git(ROOT, "merge-base", "--is-ancestor", PRE_S2A_READER, head)[0] != 0:
                die(f"the older reader {PRE_S2A_READER} is not an ancestor of {head} in this clone; fetch the history")
            older_images = build_older_reader(tmp, project)
        secrets_dir, fixture, invites_dir, keys = tmp / "secrets", tmp / "fixture", tmp / "invites", tmp / "keys"
        for d in (fixture, invites_dir, keys):
            d.mkdir(mode=0o700)
        subprocess.run([str(ROOT / "deploy" / "make-secrets.sh"), str(secrets_dir)], check=True, capture_output=True)
        pil.page_e2e.feed_certificates(fixture)
        invites = invites_dir / "invites"
        invites.touch(mode=0o600)
        files = ["-f", str(ROOT / "deploy" / "compose.yaml"), "-f", str(ROOT / "deploy" / "compose.identity.yaml"),
                 "-f", str(ROOT / "deploy" / "compose.invites.yaml"), "-f", str(ROOT / "check" / "smoke.compose.yaml"),
                 "-f", str(HERE / "upgrade_rehearsal.compose.yaml")]
        if args.prune:
            files += ["-f", str(HERE / "upgrade_prune.compose.yaml")]
        pil.FILES = files
        env = {**os.environ, "FBX_SECRETS": str(secrets_dir), "FBX_INVITES_DIR": str(invites_dir), "FBX_ENVIRONMENT": "certification",
               "FBX_SEAL_INTERVAL_MS": "500", "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()), "FBX_PORT": str(free_port()), "FBX_MAIL_PORT": str(free_port()),
               "FBX_TAG": project, "FBX_PAGE_FIXTURE": str(fixture), "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc")}
        for v in ("FBX_LAUNCH_TERMS", "FBX_HOLDER", "FBX_LEASE_MS", "FBX_OPEN_REGISTRATION", "FBX_COMPRESSED_SNAPSHOTS", "FBX_PRUNED_SNAPSHOTS"):
            env.pop(v, None)
        if args.prune:
            env["FBX_PRUNE_TERMS"] = str(launch_terms(tmp))
        r = Rehearsal(pil, k, project, env, invites, keys, args.plants, args.snapshots or args.prune)
        r.funded = not args.prune
        if args.rollback:
            r.hosted, r.settings = clock, {"from": pilot_compressed(from_tree), "to": pilot_compressed(ROOT)}
        try:
            before, after, facts, carried = r.upgrade(from_images, to_images, bound)
            results = report(judge(before, after, facts), "upgrade")
            if results:
                die(f"the upgrade turned {results} red")
            if args.plants:
                r.run_plants(after, carried, bound)
            if args.snapshots:
                red = r.snapshot_stages(from_images, to_images, bound, carried, before, after)
                if red:
                    die(f"the snapshot stages turned {red} red")
            if args.switch:
                red = r.switch_stages(older_images, to_images, bound)
                if red:
                    die(f"the switch stages turned {red} red")
            if args.prune:
                red = r.prune_stages(to_images, bound, before, after, carried)
                if red:
                    die(f"the prune stages turned {red} red")
            if args.rollback:
                red = r.rollback_stages(from_images, to_images, bound)
                if red:
                    die(f"the rollback stages turned {red} red")
        except NeverServed as e:
            stopped = {"bound_s": bound, "stages": {"upgraded": {"serving": False, "said": str(e), "restarts": r.restarts()}}, "access": {}, "log_bad": r.log_bad}
            die(f"the rollback stages turned {report_rollback(judge_rollback(stopped))} red")
        finally:
            if args.record:
                sys.path.insert(0, str(HERE))
                import rollout_play_truth
                rollout_play_truth.record(args.record, Path(args.play_log).read_text(), Path(args.settings_before).read_text(),
                                          Path(args.settings_after).read_text())
                say(f"recorded the play's changed tasks and the before and after settings in {args.record}")
            for ref in [*from_images.values(), *to_images.values(), *older_images.values()]:
                docker("rmi", ref)
            r.teardown()
    say(f"RESULT PASS: from {from_sha[:12]} to {to[:12]}, {len(CHECK_IDS)} checks green" + (f", {len(PLANTS)} planted breaks red as declared" if args.plants else "")
        + (f", {len(SNAPSHOT_CHECK_IDS)} snapshot checks green" if args.snapshots else "")
        + (f", {len(SWITCH_CHECK_IDS)} switch checks green" if args.switch else "")
        + (f", {len(PRUNE_CHECK_IDS)} prune checks green" if args.prune else "")
        + (f", {len(ROLLBACK_CHECK_IDS)} rollback checks green in {(time.monotonic() - t0) / 60:.1f} min" if args.rollback else ""))


if __name__ == "__main__":
    main()
