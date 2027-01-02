import argparse
import datetime
import decimal
import gzip
import hashlib
import ipaddress
import json
import os
import posixpath
import re
import secrets
import shutil
import subprocess
import sys
import tarfile
import time
import urllib.parse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE / "page_e2e"))
import fbx_request
import format2_step
import journal_dump as jd
from kratos_flows import Client
import upgrade_rehearsal as ur

USAGE = ("journal_rehearsal.py run (--backup <archive or directory> [--backup ...] | --dump <name>.copy.gz [--dump-manifest <file>])"
         " --release <commit> --previous <commit> --work <empty directory>"
         " [--funding-file <signed format2-step.json>] [--reader-release <commit>] [--format3]"
         " | selftest --release <commit> --previous <commit> --work <empty directory>")
PILOT_SIZES = {"t3.small": (2, 2048), "t3.medium": (2, 4096), "t3a.small": (2, 2048), "t3a.medium": (2, 4096)}
LOOPBACK_NAMES = {"localhost"}
ENDPOINT_KEY = re.compile(r"(_URL|_URI|_ENDPOINT|_HOST|^DSN|_DSN|_ADDR|_ADDRESS)$")
URL_VALUE = re.compile(r"^[a-z][a-z0-9+.-]*://", re.I)
AWS_REAL = ("AWS_PROFILE", "AWS_SESSION_TOKEN", "AWS_SHARED_CREDENTIALS_FILE", "AWS_CONFIG_FILE", "AWS_ROLE_ARN", "AWS_WEB_IDENTITY_TOKEN_FILE",
            "AWS_CONTAINER_CREDENTIALS_FULL_URI", "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI")
PRIVATE_DIRS = (".aws", ".ssh", ".config/fbx", ".cloudflared")
HEARTBEAT = ("clock_sample", "seal", "seal_skipped", "outcome", "order_expired", "fee_released", "balance", "snapshot", "segment_confirmed")
STEP_FILE_IN = "/var/lib/fbx/" + format2_step.FILE
EXPIRY_DAYS = 1
SEGMENT_KEEP_DAYS = 3
SETTLEMENT_HOUSE = b"fbx-settle-house".hex()
MAX_ATTEMPTS = 3
SIGNALS = {134: "SIGABRT", 137: "SIGKILL", 139: "SIGSEGV", 143: "SIGTERM"}
LEASE_OR_LISTEN = re.compile(r"^(standby: |takeover: |listening )")
RESTART_PLANT_VALUE = "rehearsal-not-a-number"
RESTART_PLANT_LINE = "fbx-exchange: FBX_SEAL_INTERVAL_MS is not a number: "
RESTART_PLANT_FAST_S = 300
COLD_REPLAY_TIMEOUT_S = 6 * 3600
SEED_WITHIN_S = 6 * 3600
COLD_START_FLOOR_S = 900
COLD_START_HEADROOM = 4
COLD_START_CEILING_S = 8 * 3600
SEED_SNAPSHOT_WAIT_S = 75 * 60
RESTORE_INDEX_MEMORY = "512MB"
STATE_WAIT_S = 300
BALANCE_FIELDS = ("btc_available", "btc_reserved", "btc_held", "usdt_available", "usdt_reserved", "usdt_held", "fee_reserved")
BOARD_GROUPS = ("ranked", "unranked", "operator")
STAGES = ("plant_restart_reason", "a0_cold_replay", "a0_cold_start", "a0_seed_snapshot", "a_format1_start", "plant_no_funding_file", "plant_bad_signature", "b_format2_step", "b_restart_from_step_snapshot", "b_faucet_pays_a_guest",
          "e_previous_release_on_format2", "plant_switch_without_floor", "c_reader_release", "plant_switch_without_grant", "d_format3_switch",
          "d_restart_from_encoding6", "e_previous_release_refused_after_floor")
LINES = {
    "no_file": "format-2 step refused: step-file: no file at " + STEP_FILE_IN + "; starting on record format 1",
    "bad_signature": "format-2 step refused: funding: funding record 1 is refused: ",
    "stepped": "format-2 step: record format 2 started, {n} house funding records applied, snapshot written",
    "again": "format-2 step: the head generation is already record format 2, 0 new house funding records applied",
    "no_floor": "format switch refused: reader-floor: the database has no schema_floor; starting on record format 2",
    "no_grant": "format switch refused: append-grant: ",
    "switched": "format switch: record format 3 started, settlement house opened, snapshot written",
}
OUTCOME_BLOCK = ("CREATE FUNCTION public.rehearsal_hold_outcome() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN "
                 "IF (NEW.line::jsonb)->>'kind' = 'outcome' AND EXISTS (SELECT 1 FROM public.journal j WHERE j.seq > {after} "
                 "AND j.seq < ((NEW.line::jsonb)->'body'->>'batch_seq')::bigint AND j.kind = 'order_accepted' "
                 "AND (j.line::jsonb)->'body'->>'client_id' = '{client_id}') THEN RAISE EXCEPTION 'rehearsal: the outcome waits'; END IF; RETURN NEW; END $$; "
                 "CREATE TRIGGER rehearsal_hold_outcome BEFORE INSERT ON public.journal FOR EACH ROW EXECUTE FUNCTION public.rehearsal_hold_outcome()")
OUTCOME_UNBLOCK = "DROP TRIGGER rehearsal_hold_outcome ON public.journal; DROP FUNCTION public.rehearsal_hold_outcome()"


class Refused(Exception):
    pass


class StateReadError(Refused):
    pass


def say(*a):
    print(f"[{time.strftime('%H:%M:%S', time.gmtime())}Z]", *a, flush=True)


def is_loopback(host):
    if host in LOOPBACK_NAMES:
        return True
    try:
        return ipaddress.ip_address(host.strip("[]")).is_loopback
    except ValueError:
        return False


def host_of(value):
    if URL_VALUE.match(value):
        parsed = urllib.parse.urlsplit(value)
        return parsed.hostname or ""
    return value.rsplit(":", 1)[0] if re.fullmatch(r"[A-Za-z0-9.\-\[\]:]+:\d+", value) else value


def endpoint_problems(config, home):
    services = config.get("services") or {}
    names = set(services)
    for svc in services.values():
        nets = svc.get("networks") or {}
        for net in (nets.values() if isinstance(nets, dict) else []):
            names |= set((net or {}).get("aliases") or [])
    problems = []
    for name, svc in sorted(services.items()):
        if svc.get("network_mode") == "host" or svc.get("network_mode", "").startswith("container:") and svc["network_mode"].split(":", 1)[1] not in names:
            problems.append(f"{name}: network_mode {svc['network_mode']} leaves the project")
        if svc.get("extra_hosts"):
            problems.append(f"{name}: extra_hosts {svc['extra_hosts']} can point a service name elsewhere")
        for port in svc.get("ports") or []:
            ip = port.get("host_ip") if isinstance(port, dict) else None
            if not ip or not is_loopback(ip):
                problems.append(f"{name}: port {port} is published on {ip or 'every interface'}, not on loopback")
        env = svc.get("environment") or {}
        if isinstance(env, list):
            env = dict(item.split("=", 1) if "=" in item else (item, "") for item in env)
        for key in AWS_REAL:
            if key in env:
                problems.append(f"{name}: {key} is set; the rehearsal never holds an AWS credential")
        if "AWS_ACCESS_KEY_ID" in env and not (env.get("AWS_ENDPOINT_URL") and host_of(env["AWS_ENDPOINT_URL"]) in names):
            problems.append(f"{name}: an S3 key without an AWS_ENDPOINT_URL at a service of this project would reach AWS")
        for key, value in sorted(env.items()):
            if value is None or not isinstance(value, str) or not value:
                continue
            if URL_VALUE.match(value) or ENDPOINT_KEY.search(key):
                host = host_of(value)
                if host and host not in names and not is_loopback(host):
                    problems.append(f"{name}: {key} names {host}, which is neither a service of this project nor loopback")
        for volume in svc.get("volumes") or []:
            source = volume.get("source", "") if isinstance(volume, dict) else str(volume).split(":", 1)[0]
            for private in PRIVATE_DIRS:
                top = str(Path(home) / private)
                if source == top or source.startswith(top + "/"):
                    problems.append(f"{name}: mounts {source}, a private directory of this machine")
    return problems


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def verify_archive(archive):
    archive = Path(archive)
    if not archive.name.endswith(".tar.gz"):
        raise Refused(f"{archive} is not a <name>.tar.gz host backup archive")
    name = archive.name[:-len(".tar.gz")]
    manifest_path = archive.with_name(name + ".manifest.json")
    try:
        manifest = json.loads(manifest_path.read_text())
    except (OSError, ValueError) as e:
        raise Refused(f"{manifest_path} cannot be read: {e}; every archive is checked against its manifest first") from e
    want = manifest.get("sha256") if isinstance(manifest, dict) else None
    if not isinstance(want, str) or not re.fullmatch(r"[0-9a-f]{64}", want):
        raise Refused(f"{manifest_path} holds no sha256")
    if manifest.get("name") != name or manifest.get("compression") != "gzip":
        raise Refused(f"{manifest_path} names {manifest.get('name')!r} ({manifest.get('compression')!r}), not {name} (gzip)")
    size = archive.stat().st_size
    if manifest.get("bytes") != size:
        raise Refused(f"checksum differs: {archive} holds {size} bytes, the manifest {manifest.get('bytes')}")
    got = sha256_file(archive)
    if got != want:
        raise Refused(f"checksum differs: manifest {want}, file {got} ({archive})")
    return {"name": name, "sha256": got, "bytes": size, "rollout": manifest.get("rollout"), "uploaded_at": manifest.get("uploaded_at")}


def archives_in(paths):
    found = []
    for p in map(Path, paths):
        if p.is_dir():
            found += sorted(p.glob("fbx-*.tar.gz"))
        else:
            found.append(p)
    if not found:
        raise Refused("no fbx-*.tar.gz archive was given")
    return found


def extract(archive, name, into):
    with tarfile.open(archive, "r:gz") as tar:
        members = tar.getmembers()
        bad = [m.name for m in members if posixpath.normpath(m.name).split("/")[0] != name or ".." in m.name.split("/") or not (m.isfile() or m.isdir())]
        if bad:
            raise Refused(f"{archive} holds {bad[:3]} outside {name}/ or not a plain file")
        try:
            tar.extractall(into, filter="data")
        except tarfile.FilterError as e:
            raise Refused(f"{archive}: {e}") from e
    return Path(into) / name


def edge_rows(path):
    with open(path, "rb") as f:
        first = f.readline()
        f.seek(0, os.SEEK_END)
        end = f.tell()
        back = min(end, 1 << 20)
        while True:
            f.seek(end - back)
            tail = f.read(back).rstrip(b"\n").rsplit(b"\n", 1)
            if len(tail) == 2 or back == end:
                break
            back = min(end, back * 4)
        last = tail[-1]
    return first.decode().split("\t"), last.decode().split("\t")


def row_hash(field):
    return field[3:] if field.startswith("\\\\x") else field[2:] if field.startswith("\\x") else field


def backup_chain(copies):
    ordered = sorted(copies, key=lambda c: c["from"])
    problems, expect, prev_hash = [], 0, None
    for c in ordered:
        if c["from"] != expect:
            problems.append(f"{c['path']} starts after row {c['from']}, but the rows before end at {expect}: fetch every backup between (they are incremental)")
        if c["first_seq"] != c["from"] + 1:
            problems.append(f"{c['path']} begins at row {c['first_seq']}, not {c['from'] + 1}")
        if prev_hash is not None and c["first_prev"] != prev_hash:
            problems.append(f"{c['path']}: row {c['first_seq']} links to {c['first_prev']}, the row before has hash {prev_hash}")
        expect, prev_hash = c["last_seq"], c["last_hash"]
    return problems, expect


def copy_facts(path):
    first, last = edge_rows(path)
    m = re.fullmatch(r"journal-rows-from-(\d+)\.copy", Path(path).name)
    return {"path": str(path), "from": int(m.group(1)), "first_seq": int(first[0]), "first_prev": json.loads(first[2].replace("\\\\", "\\")).get("prev"),
            "last_seq": int(last[0]), "last_hash": row_hash(last[3])}


def segment_bytes(lines, generation, first, last, end_hash):
    trailer = json.dumps({"segment": {"end_hash": end_hash, "first": first, "gen": generation, "last": last}}, separators=(",", ":"))
    return "".join(line + "\n" for line in lines).encode() + trailer.encode() + b"\n"


def needed_segments(segments, now, keep_days=SEGMENT_KEEP_DAYS):
    tail = {s["first"] for s in sorted(segments, key=lambda s: s["first"])[-2:]}
    return [s for s in segments if s["first"] in tail or s["last_time"] > now - keep_days * 86400]


def record_time(line):
    t = json.loads(line)["time"]
    return datetime.datetime.strptime(t, "%Y-%m-%dT%H:%M:%S.%fZ").replace(tzinfo=datetime.timezone.utc).timestamp()


def judge_new_rows(rows, required, allowed_accounts=()):
    problems, at = [], 0
    for seq, kind, line in rows:
        record = json.loads(line)
        if at < len(required) and required[at][0] == kind and required[at][1](record):
            at += 1
            continue
        if kind in HEARTBEAT or record.get("account") in allowed_accounts:
            continue
        problems.append(f"row {seq} is an unexpected {kind}: {line[:200]}")
    for kind, _, what in required[at:]:
        problems.append(f"no {kind} record {what} was written")
    return problems


def compare_states(before, after, expired=(), *, accounts_only=False):
    problems = []
    gone = set(before["accounts"]) - set(after["accounts"])
    if gone:
        problems.append(f"{len(gone)} accounts no longer read: {sorted(gone)[:5]}")
    for account, b in sorted(before["accounts"].items()):
        a = after["accounts"].get(account)
        if a is None:
            continue
        kept = [o for o in b["orders"] if not (isinstance(o, dict) and o.get("id") in expired)]
        if not ur.fits(kept, a["orders"]):
            problems.append(f"{account}: open orders in priority {kept[:3]} -> {a['orders'][:3]}")
        if not ur.fits(b["balance"], a["balance"]):
            problems.append(f"{account}: balance {b['balance']} -> {a['balance']}")
        if not accounts_only and "fills" in b and not ur.fits(b["fills"], a["fills"]):
            problems.append(f"{account}: fills {b['fills'][:3]} -> {a['fills'][:3]}")
    if not accounts_only:
        for key in ("book", "leaderboard"):
            if not ur.fits(before[key], after[key]):
                problems.append(f"{key}: {json.dumps(before[key])[:300]} -> {json.dumps(after[key])[:300]}")
    return problems


def budget(name):
    text = (ROOT / "crates" / "fbx-budget" / "src" / "lib.rs").read_text()
    found = re.findall(rf"^pub const {name}: Duration = ms\(([0-9_]+)\);$", text, re.M)
    if len(found) != 1:
        raise Refused(f"crates/fbx-budget/src/lib.rs does not define {name} as ms(...) once")
    return int(found[0].replace("_", "")) / 1000


def needs_seed(served_s, seeded, start_bound_s):
    if seeded:
        return None
    if served_s is not None and served_s < start_bound_s:
        return None
    if served_s is None:
        return "the cold start did not serve and left no usable snapshot"
    return f"the cold start served in {served_s} s, past the {start_bound_s:g} s start bound, and left no usable snapshot"


def pilot_size():
    text = (ROOT / "deploy" / "aws" / "terraform" / "pilot" / "variables.tf").read_text()
    m = re.search(r'variable "exchange_instance_type" \{[^}]*default\s*=\s*"([^"]+)"', text)
    if not m or m.group(1) not in PILOT_SIZES:
        raise Refused(f"the pilot's exchange_instance_type {m.group(1) if m else None!r} is not one whose CPUs and memory this tool knows {sorted(PILOT_SIZES)}")
    cpus, mib = PILOT_SIZES[m.group(1)]
    return {"instance": m.group(1), "cpus": cpus, "memory_mib": mib}


def budgets():
    size = pilot_size()
    return {"start_bound_s": budget("START_BOUND"), "writer_transaction_s": budget("WRITER_TRANSACTION_BOUND"),
            "memory_bytes": size["memory_mib"] * 1024 * 1024, "cpus": size["cpus"], "instance": size["instance"]}


def stamp_ns(stamp):
    m = re.fullmatch(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(?:\.(\d+))?Z", stamp)
    if not m:
        return None
    whole = datetime.datetime.strptime(m.group(1), "%Y-%m-%dT%H:%M:%S").replace(tzinfo=datetime.timezone.utc)
    return int(whole.timestamp()) * 10**9 + int((m.group(2) or "0").ljust(9, "0")[:9])


def kill_reason(code, oom):
    if oom:
        return "killed for memory (the kernel's OOM killer at the container's memory limit)"
    if code in SIGNALS:
        return f"killed by {SIGNALS[code]}"
    return f"exited {code}"


def attempts(events, lines):
    dies, ooms = [], []
    for e in events:
        action = e.get("Action") or e.get("status") or ""
        at = int(e.get("timeNano") or int(e.get("time") or 0) * 10**9)
        if action == "oom":
            ooms.append(at)
        elif action == "die":
            code = ((e.get("Actor") or {}).get("Attributes") or {}).get("exitCode", "-1")
            dies.append((at, int(code) if str(code).lstrip("-").isdigit() else -1))
    stamped = []
    for ln in lines:
        head, _, text = ln.partition(" ")
        ns = stamp_ns(head)
        if ns is not None:
            stamped.append((ns, text))
    out, begin = [], None
    for at, code in sorted(dies):
        mine = [text for ns, text in stamped if (begin is None or ns > begin) and ns <= at]
        errors = [text for text in mine if text.strip() and not LEASE_OR_LISTEN.match(text)]
        oom = any((begin is None or o > begin) and o <= at for o in ooms)
        out.append({"exit": code, "oom": oom, "reason": kill_reason(code, oom), "last_error": errors[-1] if errors else None,
                    "last_line": mine[-1] if mine else None})
        begin = at
    return out


def give_up(found):
    return any(a["oom"] for a in found) or len(found) >= MAX_ATTEMPTS


def describe_attempts(found):
    out = []
    for i, a in enumerate(found, 1):
        said = (f"last error line {a['last_error']!r}" if a["last_error"]
                else f"printed no error line (its last line {a['last_line']!r})")
        out.append(f"attempt {i}: exit {a['exit']}, {a['reason']}, {said}")
    return "; ".join(out)


def never_served(facts):
    found = facts.get("attempts") or []
    if not found:
        return f"the exchange never served in {facts['within']:g} s and no attempt ended; its last lines: {facts['said'][-4:]}"
    why = "a memory kill repeats on every attempt" if any(a["oom"] for a in found) else f"the cap of {MAX_ATTEMPTS} attempts"
    return f"the exchange never served: {len(found)} attempts ended (gave up on {why}): {describe_attempts(found)}"


def restart_plant_problems(facts, elapsed):
    out = []
    if facts["served_s"] is not None:
        out.append(f"the exchange served in {facts['served_s']} s with a seal interval it must refuse")
    found = facts.get("attempts") or []
    if not found:
        out.append("no attempt ended, so no restart reason could be read")
    if len(found) > MAX_ATTEMPTS:
        out.append(f"{len(found)} attempts were watched, over the cap of {MAX_ATTEMPTS}")
    for i, a in enumerate(found, 1):
        if a["exit"] != 1 or not (a["last_error"] or "").startswith(RESTART_PLANT_LINE):
            out.append(f"attempt {i} ended with exit {a['exit']} and last error line {a['last_error']!r}, not exit 1 and {RESTART_PLANT_LINE!r}")
    if found:
        line = never_served(facts)
        if "exit 1" not in line or RESTART_PLANT_LINE not in line:
            out.append(f"the failure line does not carry the exit code and the error line: {line}")
    if elapsed >= RESTART_PLANT_FAST_S:
        out.append(f"the stage gave up only after {elapsed:.0f} s, not within {RESTART_PLANT_FAST_S} s")
    return out


def rows_per_s(v):
    return round(v["rows"] / v["verifier_s"], 1) if v.get("verifier_s") else None


def cold_replay_problems(v, bounds):
    out = []
    code = v.get("verifier_exit")
    if not v.get("verifier_ok"):
        how = kill_reason(code, code == 137) if code not in (0, None) else "ended"
        out.append(f"the windowed replay (restore replay) did not finish: exit {code}, {how}; it said {v.get('verifier_said')!r} over {v.get('rows')} rows")
    peak = v.get("verifier_peak_memory_bytes")
    if peak is not None and not peak < bounds["memory_bytes"]:
        out.append(f"peak memory {peak} bytes is not under {bounds['memory_bytes']}")
    return out


START_SNAPSHOT_SAID = ("replay: snapshot at ", "replay: no snapshot ")


def start_snapshot_line(said):
    return next((s for s in reversed(said or []) if s.startswith(START_SNAPSHOT_SAID)), None)


def replay_timing(lines, started_at, served_at):
    replay_end, snapshot_end = None, None
    for line in lines:
        stamp, _, said = line.partition(" ")
        if said.startswith("start: "):
            replay_end, snapshot_end = stamp_ns(stamp), None
        elif said.startswith(START_SNAPSHOT_SAID[0]):
            snapshot_end = stamp_ns(stamp)
    return {"replay_s": round(replay_end / 10**9 - started_at, 2) if replay_end is not None else None,
            "snapshot_write_s": round((snapshot_end - replay_end) / 10**9, 3) if snapshot_end is not None and replay_end is not None else None,
            "replay_end_to_serving_s": round(served_at - replay_end / 10**9, 3) if served_at is not None and replay_end is not None else None}


def pilot_compressed_snapshots():
    settings = json.loads((ROOT / "deploy" / "aws" / "pilot-settings.json").read_text())
    return "true" if settings.get("compressed_snapshots") is True else "false"


def cold_start_within(replay_s):
    if replay_s is None:
        return COLD_START_CEILING_S
    return min(COLD_START_CEILING_S, max(COLD_START_FLOOR_S, replay_s * COLD_START_HEADROOM))


def cold_start_problems(facts, bounds):
    out = []
    if facts["nano_cpus"] != bounds["cpus"] * 10**9 or facts["memory_limit_bytes"] != bounds["memory_bytes"] or facts["memory_swap_bytes"] != bounds["memory_bytes"]:
        out.append(f"the exchange ran with NanoCpus {facts['nano_cpus']}, Memory {facts['memory_limit_bytes']}, MemorySwap {facts['memory_swap_bytes']}, "
                   f"not the pilot's {bounds['cpus']} CPUs and {bounds['memory_bytes']} bytes")
    if facts["oom_killed"] or any(a["oom"] for a in facts.get("attempts") or []):
        out.append("the exchange was killed for memory")
    if facts["served_s"] is None:
        out.append(never_served(facts))
        return out
    if facts["peak_memory_bytes"] is not None and not facts["peak_memory_bytes"] < bounds["memory_bytes"]:
        out.append(f"peak memory {facts['peak_memory_bytes']} bytes is not under {bounds['memory_bytes']}")
    if facts["restarts"] != "0":
        out.append(f"RestartCount {facts['restarts']}: {describe_attempts(facts.get('attempts') or [])}")
    return out


def host_memory_bytes(meminfo):
    m = re.search(r"^MemTotal:\s+(\d+) kB$", meminfo, re.M)
    return int(m.group(1)) * 1024 if m else None


def seed_env(bounds, meminfo):
    host = host_memory_bytes(meminfo)
    if host is None or host <= bounds["memory_bytes"]:
        return None
    return {"FBX_MEMORY": f"{host}b"}


def mib(n):
    return f"{n // 2**20} MiB" if isinstance(n, int) else "an unmeasured amount"


def cold_start_line(result):
    st, b = result.get("stages", {}), result["budgets"]
    replay = st.get("a0_cold_replay", {}).get("measured") or {}
    start = st.get("a0_cold_start")
    if start is None:
        return "cold start from the first record: not reached"
    windowed = (f"; the windowed replay (restore replay) of {replay.get('rows')} rows took {replay.get('replay_s')} s ({replay.get('rows_per_s')} rows/s, "
                f"peak {mib(replay.get('peak_memory_bytes'))}) in {b['cpus']} CPUs and {b['memory_bytes'] // 2**20} MiB") if replay else ""
    served = (start.get("measured") or {}).get("served_s")
    if served is not None:
        m = start["measured"]
        snap = {True: "yes", False: "no"}.get(m.get("snapshot_before_serving"), "not read")
        snapshot_bytes = m.get("snapshot_bytes")
        if snapshot_bytes is not None:
            snap += f" ({snapshot_bytes} bytes, {m.get('snapshot_write_s')} s from replay to snapshot, {m.get('replay_end_to_serving_s')} s from replay to serving)"
        return (f"cold start from the first record: served {served} s after its process started ({m.get('rows_per_s')} rows/s), "
                f"peak {mib(m.get('peak_memory_bytes'))}, snapshot written before serving: {snap}{windowed}")
    kills = [a["reason"] for a in start.get("attempts") or []]
    seed = (st.get("a0_seed_snapshot") or {}).get("measured") or {}
    lifted = (f"; with the memory limit lifted it served in {seed['served_s']} s and peaked at {mib(seed.get('peak_memory_bytes'))}"
              if seed.get("served_s") is not None else "; with the memory limit lifted it did not serve either")
    return (f"cold start from the first record: the writer's start cannot finish in {b['memory_bytes'] // 2**20} MiB "
            f"({kills[0] if kills else 'it never served'}){lifted}{windowed}")


def reader_release_present(tree):
    migrations = Path(tree) / "crates" / "fbx-io" / "migrations"
    for path in sorted(migrations.glob("V*__*.sql")):
        m = re.match(r"V(\d+)__", path.name)
        if m and int(m.group(1)) >= 28 and re.search(r"CREATE TABLE\s+(public\.)?schema_floor", path.read_text(), re.I):
            return True
    return False


def work_dir(path):
    path = Path(path)
    if path.exists() and (not path.is_dir() or any(path.iterdir())):
        raise Refused(f"the work directory {path} is not empty; every run starts in an empty one")
    path.mkdir(parents=True, exist_ok=True)
    os.chmod(path, 0o755)
    return path.resolve()


def operator_pair(work):
    keys = []
    for n in (1, 2):
        pem = work / f"rehearsal-operator-{n}.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", str(pem)], check=True, capture_output=True)
        os.chmod(pem, 0o600)
        der = subprocess.run(["openssl", "pkey", "-in", str(pem), "-pubout", "-outform", "DER"], check=True, capture_output=True).stdout
        keys.append((der[-32:].hex(), pem))
    return sorted(keys)


def sign_with(pem, data, scratch):
    scratch.write_bytes(data)
    return subprocess.run(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", str(pem), "-in", str(scratch)], check=True, capture_output=True).stdout


def rehearsal_step_file(work):
    keys = operator_pair(work)
    funding = []
    for asset in format2_step.ASSETS:
        body = format2_step.unsigned_body(asset, secrets.token_hex(16))
        data = format2_step.message(body)
        operators = [{"operator": key, "signature": sign_with(pem, data, work / "rehearsal-sign.bin").hex()} for key, pem in keys]
        funding.append({**body, "operators": operators})
    (work / "rehearsal-sign.bin").unlink()
    doc = {"funding": funding, "terms": format2_step.terms_for([k for k, _ in keys])}
    found = format2_step.problems_of(doc, None)
    if found:
        raise Refused(f"the rehearsal's own step file fails format2_step.py verify: {found}")
    return doc


def broken_signature(doc):
    bad = json.loads(json.dumps(doc))
    sig = bad["funding"][0]["operators"][0]["signature"]
    bad["funding"][0]["operators"][0]["signature"] = ("0" if sig[0] != "0" else "1") + sig[1:]
    return bad


def write_private(path, doc):
    path.write_text(format2_step.canonical(doc) + "\n")
    os.chmod(path, 0o600)
    return path


def summary(result):
    out = [f"journal rehearsal {result['verdict']}: release {result['release'][:12]}, previous {result['previous'][:12]}, rows {result.get('rows_restored')}"]
    b = result["budgets"]
    out.append(f"bounds from the code: start {b['start_bound_s']:g} s, writer transaction {b['writer_transaction_s']:g} s, memory {b['memory_bytes'] // 2**20} MiB, {b['cpus']} CPUs ({b['instance']})")
    out.append(cold_start_line(result))
    for name in STAGES:
        s = result["stages"].get(name)
        if s is None:
            out.append(f"  ---- {name}: not reached")
        elif s.get("skipped"):
            out.append(f"  SKIP {name}: {s['skipped']}")
        else:
            m = s.get("measured", {})
            facts = ", ".join(f"{k} {v}" for k, v in m.items())
            out.append(f"  {'FAIL' if s['problems'] else 'PASS'} {name}{': ' + facts if facts else ''}")
            out += [f"       {p[:1200]}" for p in s["problems"][:5]]
    out.append(f"result {result['path']} sha256 {result.get('sha256', '?')}: cite this hash as the approval entry's rehearsal")
    return "\n".join(out)


class Stack:
    def __init__(self, work, release, previous, reader, files, bounds):
        self.work, self.release, self.previous, self.reader, self.files, self.bounds = work, release, previous, reader, files, bounds
        self.project = f"fbx-jr-{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(3)}"
        self.exchange = f"{self.project}-exchange-1"
        self.postgres = f"{self.project}-postgres-1"
        self.minio = f"{self.project}-minio-1"
        self.env = {}
        self.keys = work / "keys"
        self.base = None
        self.accounts = []
        self.trader = None

    def compose(self, *args, timeout=1800):
        return subprocess.run(["docker", "compose", "-p", self.project, *self.files, *args], env=self.env, capture_output=True, text=True, timeout=timeout, check=False)

    def must(self, r, what):
        if r.returncode != 0:
            raise Refused(f"{what} exited {r.returncode}: {(r.stderr or r.stdout)[-1500:]}")
        return r.stdout

    def psql(self, db, sql, timeout=3600):
        r = ur.docker("exec", "-i", "-u", "postgres", self.postgres, "psql", "-X", "-q", "-tA", "-v", "ON_ERROR_STOP=1", "-d", db, "-c", sql, timeout=timeout)
        return self.must(r, f"psql {db}").strip()

    def fresh(self):
        for kind in ("ps", "volume"):
            args = ["ps", "-aq"] if kind == "ps" else ["volume", "ls", "-q"]
            if ur.docker(*args, "--filter", f"label=com.docker.compose.project={self.project}").stdout.strip():
                raise Refused(f"docker already holds a {kind} of project {self.project}")

    def prepare(self):
        self.fresh()
        secrets_dir, fixture, invites_dir = self.work / "secrets", self.work / "fixture", self.work / "invites"
        for d in (fixture, invites_dir, self.keys):
            d.mkdir(mode=0o700)
        subprocess.run([str(ROOT / "deploy" / "make-secrets.sh"), str(secrets_dir)], check=True, capture_output=True)
        import pilot_identity_local as pil
        pil.page_e2e.feed_certificates(fixture)
        (invites_dir / "invites").touch(mode=0o600)
        keep = {k: os.environ[k] for k in ("PATH", "HOME", "DOCKER_HOST", "DOCKER_CONFIG", "XDG_RUNTIME_DIR") if k in os.environ}
        self.env = {**keep, "FBX_SECRETS": str(secrets_dir), "FBX_INVITES_DIR": str(invites_dir), "FBX_ENVIRONMENT": "certification",
                    "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()), "FBX_PORT": str(ur.free_port()), "FBX_MAIL_PORT": str(ur.free_port()),
                    "FBX_TAG": self.project, "FBX_PAGE_FIXTURE": str(fixture), "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc"),
                    "FBX_ARCHIVE_EXPIRY_DAYS": str(EXPIRY_DAYS), "FBX_CPUS": str(self.bounds["cpus"]), "FBX_MEMORY": f"{self.bounds['memory_bytes']}b",
                    "FBX_FORMAT2_STEP": "false", "FBX_FORMAT3_SWITCH": "false", "FBX_COMPRESSED_SNAPSHOTS": pilot_compressed_snapshots()}
        self.base = f"http://127.0.0.1:{self.env['FBX_PORT']}"
        self.guard()

    def guard(self):
        r = self.compose("config", "--format", "json")
        config = json.loads(self.must(r, "docker compose config"))
        problems = endpoint_problems(config, os.environ.get("HOME", "/nonexistent"))
        if problems:
            raise Refused("the stack could reach something outside itself: " + "; ".join(problems))
        self.guarded = sorted(config.get("services") or {})

    def tag(self, images):
        for name, ref in images.items():
            self.must(ur.docker("tag", ref, f"{name}:{self.project}"), f"docker tag {ref}")

    def restart(self, label, env=None, expect_serving=True, within=None):
        self.compose("stop", "exchange", "front", timeout=900)
        self.env.update(env or {})
        self.must(self.compose("run", "--rm", "--no-deps", "install", timeout=1800), f"{label}: install")
        self.up_at = int(time.time()) - 1
        r = self.compose("up", "-d", "--no-build", "--no-deps", "--force-recreate", "exchange", timeout=900)
        self.must(r, f"{label}: recreating the exchange")
        r = self.compose("up", "-d", "--no-build", "--no-deps", "--force-recreate", "front", timeout=900)
        state = ur.docker("inspect", "-f", "{{.State.Status}} {{.RestartCount}}", self.exchange).stdout.split()
        if r.returncode != 0 and state == ["running", "0"]:
            self.must(r, f"{label}: recreating the front")
        return self.observe(label, expect_serving, within)

    def started_at(self):
        return ur.Rehearsal.started_at(self)

    def logs(self):
        r = ur.docker("logs", "--timestamps", self.exchange)
        return (r.stdout + r.stderr).splitlines()

    def attempts(self, cid, since):
        r = ur.docker("events", "--since", str(since), "--until", str(int(time.time()) + 1), "--filter", f"container={cid}",
                      "--filter", "event=die", "--filter", "event=oom", "--format", "{{json .}}", timeout=120)
        events = []
        for ln in r.stdout.splitlines():
            try:
                events.append(json.loads(ln))
            except ValueError:
                continue
        return attempts(events, self.logs())

    def observe(self, label, expect_serving, within):
        bound = self.bounds["start_bound_s"]
        within = within or max(900, bound * 20)
        deadline = time.monotonic() + within
        cid = ur.docker("inspect", "-f", "{{.Id}}", self.exchange).stdout.strip() or self.exchange
        since = getattr(self, "up_at", int(time.time()) - 1)
        served_at, seen, found = None, 0, []
        while time.monotonic() < deadline:
            status = fbx_request_status(self.base)
            if status == 200:
                served_at = time.time()
                break
            state = ur.docker("inspect", "-f", "{{.State.Status}} {{.RestartCount}} {{.State.OOMKilled}}", self.exchange).stdout.split()
            if state and (state[1] != "0" or state[2] == "true") and not expect_serving:
                break
            if state and (int(state[1]) > seen or state[0] in ("exited", "dead") or state[2] == "true"):
                seen = int(state[1])
                found = self.attempts(cid, since)
                if give_up(found) or state[0] in ("exited", "dead"):
                    ur.docker("update", "--restart", "no", cid)
                    ur.docker("kill", cid)
                    break
            time.sleep(0.25)
        seen_all = self.attempts(cid, since)
        found = seen_all[:MAX_ATTEMPTS] if give_up(seen_all) else seen_all
        inspect = ur.docker("inspect", "-f", "{{.HostConfig.NanoCpus}} {{.HostConfig.Memory}} {{.HostConfig.MemorySwap}} {{.RestartCount}} {{.State.OOMKilled}}", self.exchange).stdout.split()
        lines = self.logs()
        start_line = next((ln for ln in reversed(lines) if ln.split(" ", 1)[-1].startswith("start: ")), None)
        started_at = self.started_at() if start_line or served_at is not None else None
        served = served_at - started_at if served_at is not None else None
        timing = replay_timing(lines, started_at, served_at)
        peak = None
        if served is not None:
            r = ur.docker("exec", self.exchange, "cat", "/sys/fs/cgroup/memory.peak")
            if r.returncode != 0 or not r.stdout.strip().isdigit():
                raise Refused(f"{label}: the exchange's cgroup gives no memory.peak (cgroup v2 on kernel 5.19 or later is required): {r.stderr.strip()}")
            peak = int(r.stdout.strip())
        said = [ln.split(" ", 1)[-1] for ln in lines]
        facts = {"served_s": round(served, 2) if served is not None else None, **timing, "peak_memory_bytes": peak,
                 "nano_cpus": int(inspect[0]) if inspect else None, "memory_limit_bytes": int(inspect[1]) if inspect else None,
                 "memory_swap_bytes": int(inspect[2]) if inspect else None, "restarts": inspect[3] if inspect else None,
                 "oom_killed": inspect[4] == "true" if inspect else None, "start_line": start_line.split(" ", 1)[-1] if start_line else None,
                 "said": said, "attempts": found, "attempts_seen": len(seen_all), "within": within}
        say(f"{label}: served {facts['served_s']} s, replay {facts['replay_s']} s, peak {peak} bytes; {facts['start_line']}")
        return facts

    def bound_problems(self, facts, serving=True):
        b, out = self.bounds, []
        if facts["nano_cpus"] != b["cpus"] * 10**9 or facts["memory_limit_bytes"] != b["memory_bytes"] or facts["memory_swap_bytes"] != b["memory_bytes"]:
            out.append(f"the exchange ran with NanoCpus {facts['nano_cpus']}, Memory {facts['memory_limit_bytes']}, MemorySwap {facts['memory_swap_bytes']}, not the pilot's {b['cpus']} CPUs and {b['memory_bytes']} bytes")
        if facts["oom_killed"] or any(a["oom"] for a in facts.get("attempts") or []):
            out.append("the exchange was killed for memory")
        if not serving:
            return out
        if facts["served_s"] is None:
            out.append(never_served(facts))
            return out
        if not facts["served_s"] < b["start_bound_s"]:
            out.append(f"served {facts['served_s']} s after its process started, over the start bound {b['start_bound_s']:g} s")
        if facts["peak_memory_bytes"] is not None and not facts["peak_memory_bytes"] < b["memory_bytes"]:
            out.append(f"peak memory {facts['peak_memory_bytes']} bytes is not under {b['memory_bytes']}")
        if facts["restarts"] != "0":
            out.append(f"RestartCount {facts['restarts']}: {describe_attempts(facts.get('attempts') or [])}")
        return out

    def slow_statements(self, since):
        r = ur.docker("logs", "--since", since, self.postgres)
        worst, over = 0.0, []
        for line in (r.stdout + r.stderr).splitlines():
            m = re.search(r" fbx_writer .*duration: ([0-9.]+) ms", line)
            if m:
                ms = float(m.group(1))
                worst = max(worst, ms)
                if ms >= self.bounds["writer_transaction_s"] * 1000:
                    over.append(line[-300:])
            if " fbx_writer " in line and "transaction timeout" in line:
                over.append(line[-300:])
        return worst, over

    def head(self, *, timeout=3600):
        row = self.psql("journal", "SELECT seq || '|' || (line::jsonb->>'fmt') FROM journal ORDER BY seq DESC LIMIT 1", timeout=timeout)
        seq, fmt = row.split("|")
        return int(seq), int(fmt or 1)

    def rows_after(self, seq):
        out = self.psql("journal", f"SELECT seq || E'\\t' || kind || E'\\t' || line FROM journal WHERE seq > {int(seq)} ORDER BY seq")
        return [tuple([int(p[0]), p[1], p[2]]) for p in (ln.split("\t", 2) for ln in out.splitlines() if ln)]

    def verifier(self, image, timeout=7200):
        pw = (self.work / "secrets" / "postgres.env").read_text().split("=", 1)[1].strip()
        url = f"postgres://postgres:{pw}@postgres:5432/journal?options=-c%20default_transaction_read_only%3Don"
        script = 'fbx-exchange restore replay; rc=$?; echo "memory.peak $(cat /sys/fs/cgroup/memory.peak)"; exit $rc'
        t0 = time.monotonic()
        r = ur.docker("run", "--rm", "--pull", "never", "--network", f"{self.project}_default", "--cpus", str(self.bounds["cpus"]),
                      "--memory", f"{self.bounds['memory_bytes']}b", "--memory-swap", f"{self.bounds['memory_bytes']}b", "--read-only", "--cap-drop", "ALL",
                      "-e", f"FBX_JOURNAL_URL={url}", "--entrypoint", "/bin/sh", image, "-c", script, timeout=timeout)
        took = round(time.monotonic() - t0, 1)
        said = [ln.replace(pw, "[password]") for ln in (r.stdout + r.stderr).strip().splitlines()]
        peak = next((int(ln.split()[1]) for ln in reversed(said) if re.fullmatch(r"memory\.peak \d+", ln)), None)
        told = [ln for ln in said if not ln.startswith("memory.peak")]
        last = told[-1] if told else ""
        rows = int(self.psql("journal", "SELECT count(*) FROM journal"))
        m = re.fullmatch(r"REPLAY ok records=(\d+) generations=(\d+)", last)
        ok = r.returncode == 0 and m is not None and int(m.group(1)) == rows
        return {"verifier_s": took, "verifier_said": last, "verifier_ok": ok, "rows": rows, "verifier_exit": r.returncode, "verifier_peak_memory_bytes": peak}

    def mc(self, *args, timeout=3600):
        pw = (self.work / "secrets" / "minio.env").read_text().split("=", 1)[1].strip()
        return ur.docker("exec", "-e", f"MC_HOST_local=http://fbx:{pw}@127.0.0.1:9000", "-e", "MC_CONFIG_DIR=/tmp/mc", self.minio, "mc", *args, timeout=timeout)

    def object_size(self, key):
        for name in (key, key + ".z"):
            r = self.mc("stat", "--json", f"local/fbx-journal/{name}")
            if r.returncode == 0:
                return json.loads(r.stdout.splitlines()[-1]).get("size")
        return None

    def place_step_file(self, doc):
        path = write_private(self.work / "format2-step.json", doc)
        self.compose("stop", "exchange", "front", timeout=900)
        self.must(ur.docker("cp", "-a", str(path), f"{self.exchange}:{STEP_FILE_IN}"), "placing the step file")

    def remove_step_file(self):
        self.compose("stop", "exchange", "front", timeout=900)
        image = "postgres:17.6@sha256:00bc86618629af00d2937fdc5a5d63db3ff8450acf52f0636ec813c7f4902929"
        self.must(ur.docker("run", "--rm", "--network", "none", "--user", "0:0", "--cap-drop", "ALL", "--cap-add", "DAC_OVERRIDE", "-v", f"{self.project}_exchange-data:/d",
                            "--entrypoint", "rm", image, "-f", "/d/" + format2_step.FILE), "removing the step file")

    def markets(self):
        status, answer = fbx_request.call(self.base, "GET", "/v1/markets")
        return status, answer

    def ready_for_state(self, phase, *, accounts_only=False):
        deadline = time.monotonic() + STATE_WAIT_S
        client = Client(self.base)
        try:
            head, _ = self.head(timeout=STATE_WAIT_S)
        except (Refused, subprocess.TimeoutExpired) as e:
            raise StateReadError(f"could not read the journal head while taking the {phase} state: {e}") from e

        def probe(route, shape):
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return None, None
            status, answer = state_response(client, route, timeout=min(5, remaining))
            if status == 200 and (not isinstance(answer, dict) or not shape(answer)):
                raise StateReadError(state_read_problem(route, status, phase) + " with an unexpected response shape")
            if status not in (200, 429, 502, 503, 504, None):
                raise StateReadError(state_read_problem(route, status, phase))
            return status, answer

        probes = [
            ("/v1/status", lambda body: isinstance(body.get("state"), str), lambda body: body["state"] == "serving", "writer lease and service loop"),
            ("/v1/markets", lambda body: isinstance(body.get("generation"), str) and position_seq(body.get("watermark")) is not None,
             lambda body: position_seq(body["watermark"]) >= head, f"archive acknowledgement of journal row {head}"),
        ]
        if not accounts_only:
            probes.extend([
                ("/v1/book?depth=3", lambda body: "as_of" in body and rows_shape(body, "bids", "asks"),
                 lambda book: bool(book.get("as_of")), "the book's first confirmed outcome"),
                ("/v1/leaderboard", lambda body: type(body.get("warming")) is bool and rows_shape(body, *BOARD_GROUPS),
                 lambda body: not body["warming"], "leaderboard warm-up"),
            ])
        while True:
            views = {}
            for route, shape, ready, waiting in probes:
                status, answer = probe(route, shape)
                if status != 200 or not ready(answer):
                    break
                views[route] = answer
            else:
                return views["/v1/markets"]["generation"], views.get("/v1/book?depth=3"), views.get("/v1/leaderboard")
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise StateReadError(f"{state_read_problem(route, status, phase)}; timed out after {STATE_WAIT_S} s waiting for {waiting}")
            time.sleep(min(0.25 if route != "/v1/leaderboard" else 2, remaining))

    def state(self, phase="before", *, accounts_only=False):
        generation, book, board = self.ready_for_state(phase, accounts_only=accounts_only)
        book = steady(book)

        def one(item):
            account, key = item
            balance = self.state_balance(key, generation, phase)
            orders = self.account_state(key, generation, phase, "/v1/orders/open",
                                        lambda body: rows_shape(body, "orders") and all(type(row.get("id")) is int for row in body["orders"]))
            read = {"balance": ur.bare(balance), "orders": ur.bare(orders["orders"])}
            if not accounts_only:
                fills = self.account_state(key, generation, phase, "/v1/fills",
                                           lambda body: rows_shape(body, "fills") and all(position_seq(row.get("position")) is not None for row in body["fills"]))
                read["fills"] = ur.bare(fills["fills"])
            return account, read

        with ThreadPoolExecutor(max_workers=8) as pool:
            accounts = dict(pool.map(one, self.accounts))
        return {"accounts": accounts, "book": book, "leaderboard": board_totals(steady(board))}

    def account_state(self, key, generation, phase, route, shape):
        key_id, secret = fbx_request.read_key(key)
        nonce = time.time_ns() // 1000
        timestamp = nonce // 1000
        signature = fbx_request.sign(secret, generation, timestamp, nonce, "GET", route, b"")
        headers = {"fbx-key": key_id, "fbx-generation": generation, "fbx-timestamp": str(timestamp), "fbx-nonce": str(nonce), "fbx-signature": signature}
        status, answer = state_response(Client(self.base), route, headers=headers)
        if status != 200:
            raise StateReadError(state_read_problem(route, status, phase))
        if not isinstance(answer, dict) or not shape(answer):
            raise StateReadError(state_read_problem(route, status, phase) + " with an unexpected response shape")
        return answer

    def state_balance(self, key, generation, phase):
        def shape(body):
            return all(isinstance(body.get(field), str) and (body[field].isdecimal() or field.endswith("_held")) for field in BALANCE_FIELDS)

        return self.account_state(key, generation, phase, "/v1/balance", shape)

    def read_keys(self):
        listed = self.psql("journal", "SELECT DISTINCT line::jsonb->>'account' FROM journal WHERE kind = 'account_opened'").split()
        def make(account):
            r = self.compose("exec", "-T", "exchange", "fbx-exchange", "key", "create", "--account", account, "--scope", "read", timeout=300)
            if r.returncode != 0:
                return account, None
            path = self.keys / f"{account}.json"
            path.write_text(r.stdout.strip() + "\n")
            os.chmod(path, 0o600)
            return account, path
        with ThreadPoolExecutor(max_workers=8) as pool:
            made = list(pool.map(make, listed))
        self.accounts = [(a, p) for a, p in made if p]
        return [a for a, p in made if not p]

    def trade_key(self, state):
        rich = sorted(((int(v["balance"].get("usdt_available", "0")), a) for a, v in state["accounts"].items() if "usdt_available" in v["balance"]), reverse=True)
        for _, account in [x for x in rich if x[0] > 0][:5]:
            r = self.compose("exec", "-T", "exchange", "fbx-exchange", "key", "create", "--account", account, "--scope", "trade", timeout=300)
            if r.returncode == 0:
                path = self.keys / f"trade-{account}.json"
                path.write_text(r.stdout.strip() + "\n")
                os.chmod(path, 0o600)
                self.trader = (account, path)
                return
        raise Refused("no account with USDT could take a trade key for the pending-seal plant")

    def ioc(self, client_id):
        _, markets = self.markets()
        ticks = int(float(markets["reference"]["price"]) * 100)
        body = json.dumps({"client_id": client_id, "side": "buy", "price": int(ticks * 0.97), "lots": 1, "tif": "ioc"}).encode()
        return fbx_request.signed(self.base, str(self.trader[1]), "POST", "/v1/orders", body)

    def pending_seal(self, client_id):
        before = self.head()[0]
        self.psql("journal", OUTCOME_BLOCK.format(after=int(before), client_id=int(client_id)))
        try:
            status, answer = self.ioc(client_id)
            if status != 200:
                raise Refused(f"the pending-seal order answered {status} {answer}")
            accepted = (f"(SELECT min(seq) FROM journal WHERE seq > {int(before)} AND kind = 'order_accepted' "
                        f"AND (line::jsonb)->'body'->>'client_id' = '{int(client_id)}')")
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline and self.psql("journal", f"SELECT count(*) FROM journal WHERE kind = 'seal' AND seq > {accepted}") == "0":
                time.sleep(0.25)
            self.compose("stop", "exchange", "front", timeout=900)
        finally:
            self.psql("journal", OUTCOME_UNBLOCK)
        last = self.psql("journal", "SELECT kind FROM journal WHERE kind IN ('seal', 'outcome', 'seal_skipped') ORDER BY seq DESC LIMIT 1")
        if last != "seal":
            raise Refused(f"the pending-seal plant left the last batch record {last!r}, not a seal without its outcome")
        return int(self.psql("journal", "SELECT max(seq) FROM journal WHERE kind = 'seal'"))

    def teardown(self):
        r = self.compose("down", "-v", "--remove-orphans", "--timeout", "5", timeout=1800)
        for name in ("fbx-exchange", "fbx-front", "fbx-minio", "fbx-chrony", "fbx-page-test"):
            ur.docker("rmi", f"{name}:{self.project}")
        left = ur.docker("ps", "-aq", "--filter", f"label=com.docker.compose.project={self.project}").stdout.split()
        vols = ur.docker("volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={self.project}").stdout.split()
        say(f"teardown exit {r.returncode}; containers left {left}; volumes left {vols}")
        return not (r.returncode or left or vols)


def steady(view):
    if isinstance(view, dict):
        return {k: steady(v) for k, v in view.items() if k not in ("as_of", "watermark", "generation")}
    if isinstance(view, list):
        return [steady(v) for v in view]
    return view


def rows_shape(body, *fields):
    return all(isinstance(body.get(field), list) and all(isinstance(row, dict) for row in body[field]) for field in fields)


def position_seq(position):
    seq = position.get("seq") if isinstance(position, dict) else None
    return seq if type(seq) is int else None


def state_response(client, route, *, headers=None, timeout=30):
    try:
        return client.call("GET", route, extra=headers, timeout=timeout)
    except (OSError, UnicodeError):
        return None, None


def state_read_problem(route, status, phase):
    if status is None:
        return f"{route} did not answer while taking the {phase} state"
    return f"{route} answered {status} while taking the {phase} state"


def board_totals(board):
    if not isinstance(board, dict) or not any(isinstance(board.get(k), list) for k in ("ranked", "unranked", "operator")):
        return board
    out = {}
    for section in BOARD_GROUPS:
        rows = [r for r in board.get(section) or [] if isinstance(r, dict)]
        sums = {}
        for field in ("fills", "days", "fees", "pnl", "not_counted"):
            sums[field] = str(sum(decimal.Decimal(str(r.get(field) or 0)) for r in rows))
        out[section] = {"rows": len(rows), **sums, "ranks": sorted(r.get("rank") for r in rows if r.get("rank") is not None)}
    return out


def fbx_request_status(base):
    status, body = state_response(Client(base), "/v1/markets", timeout=5)
    return status if isinstance(body, dict) else None


COMPOSE_FILES = ("deploy/compose.yaml", "deploy/compose.identity.yaml", "deploy/compose.invites.yaml", "check/smoke.compose.yaml",
                 "check/upgrade_rehearsal.compose.yaml", "check/journal_rehearsal.compose.yaml")


def compose_files():
    return [x for f in COMPOSE_FILES for x in ("-f", str(ROOT / f))]


def build_images(work, release, previous, reader):
    trees, images = {}, {}
    for label, sha in (("release", release), ("previous", previous), ("reader", reader)):
        if sha is None:
            continue
        tree = work / f"tree-{label}"
        tree.mkdir()
        ur.export_tree(sha, tree)
        trees[label] = tree
        tag = f"fbx-jr-build:{label}-{sha[:12]}-{work.name[-8:]}"
        ur.build(tree, tree, f"{tag}-exchange", tree / "Dockerfile")
        ur.build(tree, tree / "deploy" / "front", f"{tag}-front")
        images[label] = {"fbx-exchange": f"{tag}-exchange", "fbx-front": f"{tag}-front"}
    ur.build(ROOT, ROOT / "deploy" / "minio", f"fbx-jr-build:minio-{work.name[-8:]}")
    ur.build(ROOT, ROOT / "deploy" / "chrony", f"fbx-jr-build:chrony-{work.name[-8:]}")
    shared = {"fbx-minio": f"fbx-jr-build:minio-{work.name[-8:]}", "fbx-chrony": f"fbx-jr-build:chrony-{work.name[-8:]}"}
    return trees, images, shared


def commit(sha, what):
    if not ur.FULL_SHA.fullmatch(sha or ""):
        raise Refused(f"{what} {sha!r} is not a full 40-hex commit")
    if ur.git(ROOT, "cat-file", "-e", f"{sha}^{{commit}}")[0] != 0:
        raise Refused(f"{what} {sha} is not a commit in this clone; fetch it")
    return sha


def unpack(args, work):
    archives = archives_in(args.backup)
    manifests = [verify_archive(a) for a in archives]
    say(f"checksums verified: {[m['name'] for m in manifests]}")
    dirs = [extract(a, m["name"], work / "backup") for a, m in zip(archives, manifests)]
    copies = [copy_facts(p) for d in dirs for p in sorted(d.glob("journal-rows-from-*.copy"))]
    if not copies:
        raise Refused("no backup holds journal rows")
    problems, head = backup_chain(copies)
    if problems:
        raise Refused("the backups do not hold the journal from row 1: " + "; ".join(problems))
    newest = max(dirs, key=lambda d: max((c["last_seq"] for c in copies if c["path"].startswith(str(d))), default=-1))
    for dump in ("identity.dump", "kratos.dump", "journal-except-journal-rows.dump"):
        if not (newest / dump).is_file():
            raise Refused(f"{newest} holds no {dump}")
    return manifests, copies, head, newest


def unpack_dump(args, work):
    try:
        manifest, manifest_path = jd.verify(args.dump, args.dump_manifest)
        say(f"checksums verified: {args.dump} and its {len(jd.DUMPS)} database dumps against {manifest_path}")
        d = work / "dump"
        d.mkdir()
        copy = d / jd.COPY_AS
        facts = jd.expand(args.dump, manifest, copy)
    except jd.Refused as e:
        raise Refused(str(e)) from e
    for name in jd.DUMPS:
        shutil.copyfile(manifest_path.with_name(manifest["files"][name]["name"]), d / name)
    copies = [copy_facts(copy)]
    problems, head = backup_chain(copies)
    if problems:
        raise Refused("the dump does not hold the journal from row 1: " + "; ".join(problems))
    say(f"the dump holds rows 1 to {head}, its chain verified row by row; head hash {facts['head_hash']}")
    return [{"dump": Path(args.dump).name, "sha256": manifest["copy"]["sha256"], "bytes": manifest["copy"]["bytes"], "rows": manifest["rows"],
             "head_hash": manifest["head_hash"], "snapshot_at": manifest["snapshot_at"], "isolation": manifest["isolation"]}], copies, head, d


def restore(stack, copies, head, newest, images, shared):
    stack.tag({**images["release"], **shared})
    stack.must(stack.compose("build", "page-feed", timeout=2400), "building the feed fixture")
    stack.must(stack.compose("up", "-d", "--wait", "--no-build", "postgres", "minio", timeout=900), "postgres and minio")
    stack.must(stack.compose("run", "--rm", "--no-deps", "databases", timeout=600), "the databases service")
    stack.must(stack.compose("run", "--rm", "--no-deps", "kratos-database", timeout=600), "the kratos-database service")
    t0 = time.monotonic()
    parts, mark = {}, [time.monotonic()]

    def part(name):
        now = time.monotonic()
        parts[name] = round(now - mark[0], 1)
        mark[0] = now

    def pg_restore(db, dump, role, privileges, sections):
        cmd = ["exec", "-i", "-u", "postgres", "-e", f"PGOPTIONS=-c maintenance_work_mem={RESTORE_INDEX_MEMORY}", stack.postgres, "pg_restore", "--no-owner", *sections, "-d", db]
        cmd += [] if privileges else ["--no-privileges"]
        cmd += [f"--role={role}"] if role else []
        with open(newest / dump, "rb") as f:
            r = subprocess.run(["docker", *cmd], stdin=f, capture_output=True, text=True, timeout=7200, check=False)
        errors = [ln for ln in r.stderr.splitlines() if "error:" in ln.lower() and not re.search(r'role "fbx_[a-z_]+" does not exist', ln)]
        if r.returncode != 0 and (errors or "errors ignored on restore" not in r.stderr):
            raise Refused(f"pg_restore {dump} {' '.join(sections)}: {r.stderr[-1200:]}")

    for sql in ("ALTER SYSTEM SET max_wal_size = '16GB'", "ALTER SYSTEM SET checkpoint_timeout = '30min'", "SELECT pg_reload_conf()"):
        stack.psql("postgres", sql)
    pg_restore("journal", "journal-except-journal-rows.dump", None, True, ["--section=pre-data", "--section=data"])
    for db, dump, role in (("identity", "identity.dump", "fbx_keys"), ("kratos", "kratos.dump", "kratos")):
        pg_restore(db, dump, role, False, [])
    part("schema_and_other_tables_s")
    for c in sorted(copies, key=lambda c: c["from"]):
        with open(c["path"], "rb") as f:
            r = subprocess.run(["docker", "exec", "-i", "-u", "postgres", stack.postgres, "psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-d", "journal", "-c",
                                "SET session_replication_role = replica; COPY public.journal (seq, generation, line, hash, epoch) FROM STDIN"],
                               stdin=f, capture_output=True, text=True, timeout=14400, check=False)
        if r.returncode != 0:
            raise Refused(f"copying {c['path']} into the journal: {r.stderr[-800:]}")
    part("journal_rows_s")
    pg_restore("journal", "journal-except-journal-rows.dump", None, True, ["--section=post-data"])
    part("indexes_constraints_triggers_s")
    chain = ur.parse_chain(stack.psql("journal", ur.CHAIN_SQL, timeout=14400))
    part("chain_check_s")
    for sql in ("ALTER SYSTEM RESET max_wal_size", "ALTER SYSTEM RESET checkpoint_timeout", "SELECT pg_reload_conf()", "CHECKPOINT"):
        stack.psql("postgres", sql)
    part("settings_back_and_checkpoint_s")
    rows, top = int(chain["count"]), int(chain["max"] or 0)
    if rows != head or top != head:
        raise Refused(f"the restored journal holds {rows} rows up to {top}, the backups {head}")
    if chain["gaps"] != "0" or chain["bad_hash"] != "0" or chain["bad_prev"] != "0":
        raise Refused(f"the restored chain is broken: {chain}")
    say(f"restored {rows} rows in {time.monotonic() - t0:.0f} s ({', '.join(f'{k[:-2]} {v} s' for k, v in parts.items())}); chain {chain}")
    stack.must(stack.compose("run", "--rm", "--no-deps", "install", timeout=1800), "install on the restored journal")
    stack.must(stack.compose("run", "--rm", "--no-deps", "storage", timeout=600), "the storage setup")
    mark[0] = time.monotonic()
    put_segments(stack)
    part("segments_s")
    stack.must(stack.compose("up", "-d", "--wait", "--no-build", "page-feed", "kratos", "mailpit", timeout=1800), "the feed, Kratos and Mailpit")
    stack.restore_parts = parts
    return rows, round(time.monotonic() - t0, 1)


def put_segments(stack):
    listed = stack.psql("journal", "SELECT s.first || ' ' || s.last || ' ' || encode(s.generation, 'hex') || ' ' || encode(s.end_hash, 'hex') || ' ' || "
                        "(SELECT line::jsonb->>'time' FROM journal WHERE seq = s.last) FROM segment s ORDER BY s.first")
    segments = []
    for ln in listed.splitlines():
        first, last, gen, end, t = ln.split(" ")
        at = datetime.datetime.strptime(t, "%Y-%m-%dT%H:%M:%S.%fZ").replace(tzinfo=datetime.timezone.utc).timestamp()
        segments.append({"first": int(first), "last": int(last), "gen": gen, "end_hash": end, "last_time": at})
    needed = needed_segments(segments, time.time())
    out = stack.work / "segments"
    if needed:
        low, high = min(x["first"] for x in needed), max(x["last"] for x in needed)
        rows = stack.psql("journal", f"SELECT seq || E'\\t' || line FROM journal WHERE seq BETWEEN {low} AND {high} ORDER BY seq")
        lines = dict((int(a), b) for a, b in (ln.split("\t", 1) for ln in rows.splitlines() if ln))
    for s in needed:
        path = out / s["gen"] / f"{s['first']:020}"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(segment_bytes([lines[q] for q in range(s["first"], s["last"] + 1)], s["gen"], s["first"], s["last"], s["end_hash"]))
    if needed:
        stack.must(ur.docker("cp", str(out), f"{stack.minio}:/tmp/segments"), "copying the segments to MinIO")
        stack.must(stack.mc("cp", "--recursive", "--retention-mode", "COMPLIANCE", "--retention-duration", f"{SEGMENT_KEEP_DAYS}d",
                            "/tmp/segments/", "local/fbx-journal/"), "putting the segments")
    say(f"{len(segments)} segments defined; {len(needed)} put into the throwaway bucket (the last two and every one younger than {SEGMENT_KEEP_DAYS} days); "
        f"older ones count as expired under FBX_ARCHIVE_EXPIRY_DAYS={EXPIRY_DAYS}")
    return len(needed)


class Run:
    def __init__(self, stack, result):
        self.stack, self.result = stack, result

    def stage(self, name, problems, measured=None, **extra):
        self.result["stages"][name] = {"problems": problems, "measured": measured or {}, **extra}
        say(f"{'FAIL' if problems else 'PASS'} {name}" + (": " + "; ".join(problems)[:1500] if problems else ""))
        return not problems

    def skip(self, name, why):
        self.result["stages"][name] = {"skipped": why, "problems": []}
        say(f"SKIP {name}: {why}")

    def skip_after(self, failed, *, until=None):
        end = STAGES.index(until) if until else len(STAGES)
        for name in STAGES[STAGES.index(failed) + 1:end]:
            if name not in self.result["stages"]:
                self.skip(name, f"{failed} failed")

    def read_state(self, problems, phase, *, baseline=None, accounts_only=False):
        try:
            state = self.stack.state(phase, accounts_only=accounts_only)
        except StateReadError as e:
            problems.append(str(e))
            return None
        if baseline is not None:
            problems.extend(compare_states(baseline, state, accounts_only=accounts_only))
        return state

    def started(self, label, env, serving=True):
        since = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
        facts = self.stack.restart(label, env, expect_serving=serving)
        worst, over = self.stack.slow_statements(since)
        facts["writer_statement_max_ms"] = worst
        problems = self.stack.bound_problems(facts, serving) + [f"a writer statement reached the {self.stack.bounds['writer_transaction_s']:g} s limit: {o}" for o in over]
        return facts, problems

    def measured(self, facts, **more):
        keep = ("served_s", "replay_s", "peak_memory_bytes", "writer_statement_max_ms")
        return {**{k: facts[k] for k in keep}, **more}

    def refused_plant(self, name, env, line, baseline, prefix=False):
        h0, fmt0 = self.stack.head()
        facts, problems = self.started(name, env)
        said = facts["said"]
        if not any(s == line or prefix and s.startswith(line) for s in said):
            problems.append(f"the start did not say {line!r}; it said {[s for s in said if 'format' in s][-3:]}")
        if facts["served_s"] is not None:
            self.read_state(problems, "after", baseline=baseline)
        self.stack.compose("stop", "exchange", "front", timeout=900)
        problems += judge_new_rows(self.stack.rows_after(h0), [])
        if self.stack.head()[1] != fmt0:
            problems.append(f"the head left record format {fmt0}")
        return self.stage(name, problems, self.measured(facts), start_line=facts["start_line"])

    def restart_plant(self):
        s = self.stack
        t0 = time.monotonic()
        facts = s.restart("plant: a setting the exchange refuses", {"FBX_FORMAT2_STEP": "false", "FBX_FORMAT3_SWITCH": "false",
                                                                     "FBX_SEAL_INTERVAL_MS": RESTART_PLANT_VALUE}, within=RESTART_PLANT_FAST_S)
        elapsed = time.monotonic() - t0
        s.compose("stop", "exchange", "front", timeout=900)
        s.env.pop("FBX_SEAL_INTERVAL_MS", None)
        self.stage("plant_restart_reason", restart_plant_problems(facts, elapsed), {"gave_up_after_s": round(elapsed, 1), "attempts": len(facts["attempts"])},
                   failure_line=never_served(facts), attempts=facts["attempts"])

    def a0(self, release):
        s = self.stack
        v = s.verifier(release["fbx-exchange"], timeout=COLD_REPLAY_TIMEOUT_S)
        self.stage("a0_cold_replay", cold_replay_problems(v, s.bounds), {"rows": v["rows"], "replay_s": v["verifier_s"], "rows_per_s": rows_per_s(v),
                                                                      "peak_memory_bytes": v["verifier_peak_memory_bytes"], "exit": v["verifier_exit"]},
                   said=v["verifier_said"])
        h0, _ = s.head()
        since = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
        facts = s.restart("a0: cold start from the first record", {"FBX_FORMAT2_STEP": "false", "FBX_FORMAT3_SWITCH": "false"},
                          within=cold_start_within(v["verifier_s"] if v["verifier_ok"] else None))
        problems = cold_start_problems(facts, s.bounds)
        if facts["start_line"] and not facts["start_line"].startswith("start: from the launch"):
            problems.append(f"the start said {facts['start_line']!r}, not a start from the launch: the throwaway bucket should hold no snapshot yet")
        worst, over = s.slow_statements(since)
        problems += [f"a writer statement reached the {s.bounds['writer_transaction_s']:g} s limit: {o}" for o in over]
        before, snapshot_bytes = None, None
        if facts["served_s"] is not None:
            served_at = s.started_at() + facts["served_s"]
            snap = s.psql("journal", f"SELECT line FROM journal WHERE seq > {int(h0)} AND kind = 'snapshot' ORDER BY seq LIMIT 1")
            before = bool(snap) and record_time(snap) <= served_at
            if before:
                body = json.loads(snap)["body"]
                snapshot_bytes = s.object_size(f"snapshots/{body['covers_gen']}/{int(body['covers_seq']):020}")
                if snapshot_bytes is not None:
                    self.seeded = f"{body['covers_gen']}:{body['covers_seq']}"
        measured = {"served_s": facts["served_s"], "replay_s": facts["replay_s"], "rows": h0,
                    "rows_per_s": round(h0 / facts["served_s"], 1) if facts["served_s"] else None, "peak_memory_bytes": facts["peak_memory_bytes"],
                    "snapshot_before_serving": before, "snapshot_bytes": snapshot_bytes, "snapshot_write_s": facts["snapshot_write_s"],
                    "replay_end_to_serving_s": facts["replay_end_to_serving_s"], "writer_statement_max_ms": worst, "cap_s": facts["within"]}
        said = start_snapshot_line(facts["said"])
        self.stage("a0_cold_start", problems, measured, start_line=facts["start_line"], attempts=facts["attempts"],
                   snapshot_line=said or "the exchange printed no line about a snapshot after its start")
        s.compose("stop", "exchange", "front", timeout=900)
        why = needs_seed(facts["served_s"], self.seeded, s.bounds["start_bound_s"])
        if why is None and self.seeded:
            self.skip("a0_seed_snapshot", f"the cold start served in the pilot's size and left the snapshot at {self.seeded}, so stage a starts from it")
            return True
        if why is None:
            self.short = True
            self.skip("a0_seed_snapshot", f"the cold start served in {facts['served_s']} s, inside the start bound, so stage a may replay its {h0} rows from row 1")
            return True
        say(f"{why} ({said or 'it printed no line about one'}); seeding one so stage a does not start from row 1")
        return self.seed()

    def seed(self):
        s = self.stack
        try:
            meminfo = Path("/proc/meminfo").read_text()
        except OSError:
            meminfo = ""
        env = seed_env(s.bounds, meminfo)
        if env is None:
            self.stage("a0_seed_snapshot", [f"this machine has no more memory than the pilot's {s.bounds['memory_bytes']} bytes, so it cannot seed a snapshot"])
            return False
        h0, _ = s.head()
        try:
            since = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
            facts = s.restart("a0: seed start with the memory limit lifted", {**env, "FBX_FORMAT2_STEP": "false", "FBX_FORMAT3_SWITCH": "false"}, within=SEED_WITHIN_S)
        finally:
            s.env["FBX_MEMORY"] = f"{s.bounds['memory_bytes']}b"
        facts["writer_statement_max_ms"] = s.slow_statements(since)[0]
        problems, more = [], {"memory_limit_bytes": facts["memory_limit_bytes"], "cpus": facts["nano_cpus"] / 10**9 if facts["nano_cpus"] else None}
        if facts["served_s"] is None:
            problems.append(never_served(facts))
        else:
            t0, snap = time.monotonic(), ""
            while not snap and time.monotonic() < t0 + SEED_SNAPSHOT_WAIT_S:
                snap = s.psql("journal", f"SELECT line FROM journal WHERE seq > {int(h0)} AND kind = 'snapshot' ORDER BY seq LIMIT 1")
                if not snap:
                    time.sleep(10)
            more["snapshot_wait_s"] = round(time.monotonic() - t0, 1)
            if not snap:
                problems.append(f"no snapshot record was written within {SEED_SNAPSHOT_WAIT_S} s of serving (the writer snapshots on the hour)")
            else:
                body = json.loads(snap)["body"]
                self.seeded = f"{body['covers_gen']}:{body['covers_seq']}"
                size = s.object_size(f"snapshots/{body['covers_gen']}/{int(body['covers_seq']):020}")
                more.update(snapshot_at=self.seeded, snapshot_encoding=body["format"], snapshot_bytes=size)
                if size is None:
                    problems.append(f"the snapshot record at {self.seeded} has no object in the throwaway bucket")
        s.compose("stop", "exchange", "front", timeout=900)
        return self.stage("a0_seed_snapshot", problems, {**self.measured(facts, replay_s=facts["replay_s"]), **more}, start_line=facts["start_line"])

    def go(self, doc, images, trees, args):
        s = self.stack
        release, previous = images["release"], images["previous"]
        s.tag(release)
        self.seeded = None
        self.short = False
        self.restart_plant()
        if not self.a0(release):
            self.skip_after("a0_seed_snapshot")
            return
        facts, problems = self.started("a: format-1 start", {"FBX_FORMAT2_STEP": "false", "FBX_FORMAT3_SWITCH": "false"})
        if not self.seeded and not self.short:
            problems.append("no snapshot to start from: stage a would replay from row 1 again")
        if self.seeded and not (facts["start_line"] or "").startswith(f"start: from the snapshot at {self.seeded}"):
            problems.append(f"the start said {facts['start_line']!r}, not 'start: from the snapshot at {self.seeded}, ...'")
        if facts["served_s"] is None:
            self.stage("a_format1_start", problems, attempts=facts["attempts"])
            self.skip_after("a_format1_start")
            return
        missing = s.read_keys()
        if missing:
            problems.append(f"{len(missing)} accounts took no read key: {missing[:5]}")
        baseline = self.read_state(problems, "before")
        if baseline is not None:
            s.trade_key(baseline)
        s.compose("stop", "exchange", "front", timeout=900)
        head, fmt = s.head()
        if fmt != 1:
            problems.append(f"the restored head is record format {fmt}, not 1")
        v = s.verifier(release["fbx-exchange"])
        if not v["verifier_ok"]:
            problems.append(f"the verifier said {v['verifier_said']!r} over {v['rows']} rows")
        ok = self.stage("a_format1_start", problems, self.measured(facts, accounts=len(s.accounts), **v), start_line=facts["start_line"])
        if not ok:
            self.skip_after("a_format1_start")
            return
        s.remove_step_file()
        self.refused_plant("plant_no_funding_file", {"FBX_FORMAT2_STEP": "true"}, LINES["no_file"], baseline)
        s.place_step_file(broken_signature(doc))
        self.refused_plant("plant_bad_signature", {"FBX_FORMAT2_STEP": "true"}, LINES["bad_signature"], baseline, prefix=True)
        baseline = self.b(doc, baseline, release)
        if not baseline:
            return
        self.e_before(previous, baseline, release)
        s.tag(release)
        self.refused_plant("plant_switch_without_floor", {"FBX_FORMAT2_STEP": "true", "FBX_FORMAT3_SWITCH": "true"}, LINES["no_floor"], baseline)
        if "reader" not in images:
            why = ("no --reader-release was given" if args.reader_release is None else f"{args.reader_release[:12]} has no migration V28 or later that creates schema_floor")
            why += ": the readers-first release (plan item 4: V28 floor and the fbx_append_format_3_s1 grant) is not built"
            for name in ("c_reader_release", "plant_switch_without_grant", "d_format3_switch", "d_restart_from_encoding6", "e_previous_release_refused_after_floor"):
                self.skip(name, why)
            return
        self.c_and_d(images, baseline, args)

    def b(self, doc, baseline, release):
        s = self.stack
        s.tag(release)
        facts, problems = self.started("b: before the pending seal", {"FBX_FORMAT2_STEP": "false", "FBX_FORMAT3_SWITCH": "false"})
        try:
            if not problems:
                s.ready_for_state("before", accounts_only=True)
                sealed = s.pending_seal(900001)
        except Refused as e:
            problems.append(str(e))
        if problems:
            self.stage("b_format2_step", problems, self.measured(facts), start_line=facts["start_line"])
            self.skip_after("b_format2_step")
            return None
        h0, _ = s.head()
        s.place_step_file(doc)
        facts, problems = self.started("b: format-2 step", {"FBX_FORMAT2_STEP": "true", "FBX_FORMAT3_SWITCH": "false"})
        n = len(doc["funding"])
        if LINES["stepped"].format(n=n) not in facts["said"]:
            problems.append(f"the start did not say {LINES['stepped'].format(n=n)!r}: {[x for x in facts['said'] if 'format' in x][-3:]}")
        rows = s.rows_after(h0)
        houses = {"ff01" + a.encode().hex().rjust(28, "0") for a in format2_step.ASSETS}
        required = [("outcome", lambda r: True, f"completing the seal at row {sealed} before the step"),
                    ("format_upgrade", lambda r: r.get("fmt") == 2 and r["body"].get("from_format") == 1, "of record format 2 from format 1")]
        for body in doc["funding"]:
            required.append(("house_adjusted", lambda r, nonce=body["nonce"]: r["body"].get("nonce") == nonce, f"with nonce {body['nonce']}"))
            required.append(("balance", lambda r: r.get("account") in houses, "of a house"))
        required.append(("snapshot", lambda r: True, "after the step"))
        problems += judge_new_rows(rows, required)
        upgrade = next((r for r in rows if r[1] == "format_upgrade"), None)
        snap = next((r for r in rows if upgrade and r[0] > upgrade[0] and r[1] == "snapshot"), None)
        more = {}
        if upgrade and snap:
            body = json.loads(snap[2])["body"]
            more = {"snapshot_encoding": body["format"], "snapshot_bytes": s.object_size(f"snapshots/{body['covers_gen']}/{int(body['covers_seq']):020}"),
                    "snapshot_after_upgrade_s": round(record_time(snap[2]) - record_time(upgrade[2]), 3)}
            if body["format"] != 4:
                problems.append(f"the step's snapshot is encoding {body['format']}, not 4")
            self.step_snapshot = f"{body['covers_gen']}:{body['covers_seq']}"
        if facts["served_s"] is not None:
            self.read_state(problems, "after", baseline=baseline)
        s.compose("stop", "exchange", "front", timeout=900)
        v = s.verifier(release["fbx-exchange"])
        if not v["verifier_ok"]:
            problems.append(f"the verifier said {v['verifier_said']!r}")
        ok = self.stage("b_format2_step", problems, self.measured(facts, **more, **v), start_line=facts["start_line"])
        if not ok:
            self.skip_after("b_format2_step")
            return None
        h1, _ = s.head()
        facts, problems = self.started("b: restart from the step's snapshot", {"FBX_FORMAT2_STEP": "true"})
        want = f"start: from the snapshot at {getattr(self, 'step_snapshot', '?')}, 0 passed over"
        if not (facts["start_line"] or "").startswith(want):
            problems.append(f"the start said {facts['start_line']!r}, not {want!r}")
        if LINES["again"] not in facts["said"]:
            problems.append(f"the start did not say {LINES['again']!r}")
        if facts["served_s"] is not None:
            self.read_state(problems, "after", baseline=baseline)
        self.stage("b_restart_from_step_snapshot", problems, self.measured(facts))
        if facts["served_s"] is None:
            self.skip_after("b_restart_from_step_snapshot")
            return None
        problems = []
        try:
            s.ready_for_state("before", accounts_only=True)
            status, key = fbx_request.call(s.base, "POST", "/v1/guest")
            if status != 200 or not isinstance(key, dict) or not all(isinstance(key.get(k), str) for k in ("id", "secret")):
                problems.append(f"POST /v1/guest answered {status} without a guest key")
            else:
                path = write_private(s.keys / "guest.json", {"account": None, "id": key["id"], "scope": "trade", "secret": key["secret"]})
                generation, _, _ = s.ready_for_state("after", accounts_only=True)
                balance = s.state_balance(path, generation, "after")
                if int(balance["usdt_available"]) <= 0 and int(balance["btc_available"]) <= 0:
                    problems.append("the new guest has no available BTC or USDT")
        except StateReadError as e:
            problems.append(str(e))
        rows_of = lambda board: sum(v["rows"] for v in board.values()) if isinstance(board, dict) and "unranked" in board else None
        want, deadline = (rows_of(baseline["leaderboard"]) or 0) + 1, time.monotonic() + 180
        with_guest = self.read_state(problems, "after")
        while with_guest is not None and not problems and rows_of(with_guest["leaderboard"]) != want and time.monotonic() < deadline:
            time.sleep(5)
            with_guest = self.read_state(problems, "after")
        if with_guest is not None and rows_of(baseline["leaderboard"]) is not None and rows_of(with_guest["leaderboard"]) != want:
            problems.append(f"the leaderboard lists {rows_of(with_guest['leaderboard'])} rows after the guest, not {want}")
        s.compose("stop", "exchange", "front", timeout=900)
        rows = s.rows_after(h1)
        opened = {json.loads(line).get("account") for _, kind, line in rows if kind == "account_opened"}
        if len(opened) != 1:
            problems.append(f"the guest opened {len(opened)} accounts, not one: {sorted(opened)}")
        problems += judge_new_rows(rows, [], allowed_accounts=opened | houses)
        self.stage("b_faucet_pays_a_guest", problems)
        if with_guest is None:
            self.skip_after("b_faucet_pays_a_guest")
            return None
        return {**with_guest, "accounts": baseline["accounts"]}

    def e_before(self, previous, baseline, release):
        s = self.stack
        s.tag(previous)
        facts, problems = self.started("e: previous release on format 2", {"FBX_FORMAT2_STEP": "false", "FBX_FORMAT3_SWITCH": "false"})
        if facts["served_s"] is not None:
            self.read_state(problems, "after", baseline=baseline, accounts_only=True)
        if s.head()[1] != 2:
            problems.append("the head is not record format 2 after the previous release ran")
        self.stage("e_previous_release_on_format2", problems, self.measured(facts), start_line=facts["start_line"],
                   compared="every account's balance and open orders")
        s.compose("stop", "exchange", "front", timeout=900)
        s.tag(release)

    def c_and_d(self, images, baseline, args):
        s = self.stack
        s.tag(images["reader"])
        facts, problems = self.started("c: reader release", {"FBX_FORMAT3_SWITCH": "false"})
        if s.psql("journal", "SELECT coalesce(max(release), 0) FROM schema_floor") in ("", "0", "27"):
            problems.append("the reader release left no schema_floor row above 27")
        if s.psql("journal", "SELECT has_function_privilege('fbx_writer', 'public.fbx_append_format_3_s1(bigint,text[])', 'EXECUTE')") != "t":
            problems.append("the writer may not execute fbx_append_format_3_s1")
        if facts["served_s"] is not None:
            self.read_state(problems, "after", baseline=baseline)
        if not self.stage("c_reader_release", problems, self.measured(facts)):
            self.skip_after("c_reader_release")
            return
        s.compose("stop", "exchange", "front", timeout=900)
        s.psql("journal", "REVOKE EXECUTE ON FUNCTION public.fbx_append_format_3_s1(bigint, text[]) FROM fbx_writer")
        self.refused_plant("plant_switch_without_grant", {"FBX_FORMAT3_SWITCH": "true"}, LINES["no_grant"], baseline, prefix=True)
        if not args.format3:
            why = "--format3 was not given"
            for name in ("d_format3_switch", "d_restart_from_encoding6"):
                self.skip(name, why)
        else:
            self.d(images, baseline)
        s.tag(images["previous"])
        facts, problems = self.started("e: previous release after the floor", {"FBX_FORMAT3_SWITCH": "false"}, serving=False)
        if facts["served_s"] is not None:
            problems.append("the previous release served after the floor")
        if not any("schema floor is V" in x and "roll forward" in x for x in facts["said"]):
            problems.append(f"the previous release did not refuse by the floor: {facts['said'][-3:]}")
        self.stage("e_previous_release_refused_after_floor", problems)

    def d(self, images, baseline):
        s = self.stack
        s.tag(images["reader"])
        s.restart("d: regrant", {"FBX_FORMAT3_SWITCH": "false"})
        sealed = s.pending_seal(900002)
        h0, _ = s.head()
        facts, problems = self.started("d: format-3 switch", {"FBX_FORMAT3_SWITCH": "true"})
        if LINES["switched"] not in facts["said"]:
            problems.append(f"the start did not say {LINES['switched']!r}")
        status, _ = s.ioc(900003)
        deadline, seal = time.monotonic() + 120, ""
        while time.monotonic() < deadline and not seal:
            seal = s.psql("journal", f"SELECT line FROM journal WHERE seq > {h0} AND kind = 'seal' AND (line::jsonb->>'fmt') = '3' ORDER BY seq LIMIT 1")
            time.sleep(0.5)
        if not seal or json.loads(seal)["body"].get("rule_version") != 3:
            problems.append(f"the first format-3 seal names rule version {json.loads(seal)['body'].get('rule_version') if seal else None}, not 3")
        s.compose("stop", "exchange", "front", timeout=900)
        rows = [r for r in s.rows_after(h0) if not seal or r[0] < json.loads(seal)["seq"]]
        problems += judge_new_rows(rows, [("outcome", lambda r: True, f"completing the seal at row {sealed}"),
                                          ("account_opened", lambda r: r.get("account") == SETTLEMENT_HOUSE, "of the settlement house"),
                                          ("format_upgrade", lambda r: r.get("fmt") == 3, "of record format 3"),
                                          ("snapshot", lambda r: True, "after the switch")], allowed_accounts={s.trader[0]})
        upgrade = next((r for r in rows if r[1] == "format_upgrade"), None)
        snap = next((r for r in rows if upgrade and r[0] > upgrade[0] and r[1] == "snapshot"), None)
        more = {}
        if snap:
            body = json.loads(snap[2])["body"]
            more = {"snapshot_encoding": body["format"], "snapshot_bytes": s.object_size(f"snapshots/{body['covers_gen']}/{int(body['covers_seq']):020}"),
                    "snapshot_after_upgrade_s": round(record_time(snap[2]) - record_time(upgrade[2]), 3)}
            if body["format"] != 6:
                problems.append(f"the switch's snapshot is encoding {body['format']}, not 6")
            at = f"{body['covers_gen']}:{body['covers_seq']}"
        v = s.verifier(images["reader"]["fbx-exchange"])
        if not v["verifier_ok"]:
            problems.append(f"the verifier said {v['verifier_said']!r}")
        if not self.stage("d_format3_switch", problems, self.measured(facts, **more, **v)):
            self.skip_after("d_format3_switch", until="e_previous_release_refused_after_floor")
            return
        facts, problems = self.started("d: restart from encoding 6", {"FBX_FORMAT3_SWITCH": "true"})
        if snap and not (facts["start_line"] or "").startswith(f"start: from the snapshot at {at}, 0 passed over"):
            problems.append(f"the start said {facts['start_line']!r}")
        if facts["served_s"] is not None:
            self.read_state(problems, "after", baseline=baseline)
        self.stage("d_restart_from_encoding6", problems, self.measured(facts))
        s.compose("stop", "exchange", "front", timeout=900)


def finish(result, work):
    bad = [n for n, s in result["stages"].items() if s["problems"]]
    result["verdict"] = "FAIL" if bad or result.get("error") else "PASS"
    path = work / "result.json"
    result["path"] = str(path)
    text = json.dumps(result, sort_keys=True, indent=1) + "\n"
    path.write_text(text)
    result["sha256"] = hashlib.sha256(text.encode()).hexdigest()
    (work / "result.sha256").write_text(f"{result['sha256']}  result.json\n")
    print(summary(result), flush=True)
    return 0 if result["verdict"] == "PASS" else 1


def run(args, built=None, stages=True, keep_images=False):
    work = work_dir(args.work)
    release, previous = commit(args.release, "--release"), commit(args.previous, "--previous")
    reader = commit(args.reader_release, "--reader-release") if args.reader_release else None
    bounds = budgets()
    result = {"release": release, "previous": previous, "reader_release": reader, "budgets": bounds, "stages": {},
              "exchange_flags": {"cpus": bounds["cpus"], "memory": bounds["memory_bytes"], "memory_swap": bounds["memory_bytes"]}}
    if args.funding_file:
        doc = json.loads(Path(args.funding_file).read_text())
        found = format2_step.problems_of(doc, None)
        if found:
            raise Refused(f"{args.funding_file} fails format2_step.py verify: {found}")
        result["funding"] = {"mode": "supplied", "sha256": sha256_file(args.funding_file), "operators": doc["terms"]["operators"]}
    else:
        doc = rehearsal_step_file(work)
        result["funding"] = {"mode": "rehearsal keys generated in the work directory", "operators": doc["terms"]["operators"]}
    manifests, copies, head, newest = unpack_dump(args, work) if args.dump else unpack(args, work)
    result["dump" if args.dump else "backups"] = manifests
    ur.tools()
    trees, images, shared = built or build_images(work, release, previous, reader)
    if reader and not reader_release_present(trees["reader"]):
        images.pop("reader")
    if args.format3 and "reader" not in images:
        raise Refused("--format3 needs a --reader-release whose tree creates schema_floor in a migration V28 or later; none was given")
    stack = Stack(work, release, previous, reader, compose_files(), bounds)
    stack.prepare()
    result["project"], result["guarded_services"] = stack.project, stack.guarded
    try:
        result["rows_restored"], result["restore_s"] = restore(stack, copies, head, newest, images, shared)
        result["restore_parts"] = stack.restore_parts
        if stages:
            Run(stack, result).go(doc, images, trees, args)
    except (Refused, subprocess.TimeoutExpired, KeyError, ValueError, OSError) as e:
        result["error"] = str(e)[-2000:]
        say(f"FAIL: {result['error']}")
    finally:
        logs = stack.compose("logs", "--no-color", "--timestamps", timeout=600)
        (work / "stack.log").write_text(logs.stdout[-20_000_000:])
        if not stack.teardown():
            result["error"] = (result.get("error") or "") + " teardown left containers or volumes"
        for ref in [] if keep_images else [r for group in images.values() for r in group.values()] + list(shared.values()):
            ur.docker("rmi", ref)
    return finish(result, work)


def check_args(args):
    if args.dump_manifest and not args.dump:
        raise Refused("--dump-manifest goes with --dump")
    if args.format3 and not args.reader_release:
        raise Refused("--format3 needs a --reader-release whose tree creates schema_floor in a migration V28 or later; none was given")


DUMP_SSH = """#!/bin/sh
while [ "$#" -gt 0 ] && [ "$1" != sudo ]; do shift; done
[ "$1 $2" = "sudo -n" ] || { echo "the command is not run through sudo -n" >&2; exit 97; }
shift 2
exec "$@"
"""


def dump_fixture(stack, made):
    tools, config, out_dir = made / "dump-bin", made / "dump-config", made / "dump"
    for d in (tools, config, out_dir):
        d.mkdir(mode=0o700)
    (tools / "ssh").write_text(DUMP_SSH)
    (tools / "ssh").chmod(0o755)
    (config / "pilot-exchange-known_hosts").write_text("192.0.2.1 ssh-ed25519 AAAA\n")
    out = out_dir / "fbx-selftest.copy.gz"
    env = {**os.environ, "PATH": f"{tools}:{os.environ['PATH']}", "FBX_PILOT_CONFIG": str(config), "FBX_PILOT_ORIGIN": stack.base,
           "FBX_PROJECT": stack.project, "FBX_RELEASE_LOCK": str(made / "no-release.lock")}
    r = subprocess.run(["bash", str(ROOT / "deploy" / "aws" / "pilot-ops.sh"), "journal-dump", "--out", str(out), "--rate", "64M", "--apply"],
                       env=env, capture_output=True, text=True, timeout=1800, check=False, stdin=subprocess.DEVNULL)
    print(r.stderr[-3000:], r.stdout[-1000:], flush=True)
    if r.returncode != 0:
        raise Refused(f"pilot-ops.sh journal-dump on the fixture's live Postgres exited {r.returncode}")
    return out


def planted_dump(dump, into, edit_rows=None, edit_manifest=None):
    into.mkdir()
    manifest = json.loads(dump.with_name(dump.name[:-len(".copy.gz")] + ".manifest.json").read_text())
    for name in jd.DUMPS:
        shutil.copy(dump.with_name(manifest["files"][name]["name"]), into)
    rows = gzip.decompress(dump.read_bytes())
    if edit_rows:
        rows = edit_rows(rows)
    gzip_rows = gzip.compress(rows, mtime=0)
    (into / dump.name).write_bytes(gzip_rows)
    manifest["copy"].update(bytes=len(gzip_rows), sha256=hashlib.sha256(gzip_rows).hexdigest(), copy_bytes=len(rows), copy_sha256=hashlib.sha256(rows).hexdigest())
    if edit_manifest:
        edit_manifest(manifest)
    (into / (dump.name[:-len(".copy.gz")] + ".manifest.json")).write_text(json.dumps(manifest) + "\n")
    return into / dump.name


def broken_row(rows):
    lines = rows.splitlines(keepends=True)
    at = len(lines) // 2
    parts = lines[at].split(b"\t")
    parts[3] = b"\\\\x" + b"f" * 64
    lines[at] = b"\t".join(parts)
    return b"".join(lines)


def dump_refusals(work, dump):
    tampered = planted_dump(dump, work / "dump-tampered", edit_manifest=lambda m: m["copy"].update(sha256="0" * 64))
    try:
        jd.verify(tampered)
        raise Refused("a dump whose manifest holds another SHA-256 was accepted")
    except jd.Refused as e:
        if "checksum differs" not in str(e):
            raise
    broken = planted_dump(dump, work / "dump-broken", edit_rows=broken_row)
    manifest, _ = jd.verify(broken)
    try:
        jd.expand(broken, manifest, work / "dump-broken" / "expanded.copy")
        raise Refused("a dump with a broken chain and a matching manifest was accepted")
    except jd.Refused as e:
        if "the chain breaks at row" not in str(e):
            raise
    say("the fixture's dump with a wrong checksum and with a broken chain were refused")


def make_backup(work, previous, shared):
    import kratos_flows as k
    import pilot_identity_local as pil
    made = work / "made"
    made.mkdir()
    stack = Stack(made, previous, previous, None, compose_files(), budgets())
    stack.prepare()
    pil.FILES = stack.files
    rehearsal = ur.Rehearsal(pil, k, stack.project, stack.env, made / "invites" / "invites", stack.keys, False)
    ur.CYCLES = 800
    try:
        stack.tag({"fbx-exchange": f"fbx-jr-build:previous-{previous[:12]}-{work.name[-8:]}-exchange",
                   "fbx-front": f"fbx-jr-build:previous-{previous[:12]}-{work.name[-8:]}-front", **shared})
        stack.must(stack.compose("build", "page-feed", timeout=2400), "building the feed fixture")
        stack.must(stack.compose("up", "-d", "--wait", "--no-build", "front", "mailpit", timeout=1800), "the fixture stack")
        rehearsal.stack.base, rehearsal.stack.auth = stack.base, stack.base + "/auth"
        rehearsal.stack.mailpit = f"http://127.0.0.1:{stack.env['FBX_MAIL_PORT']}"
        rehearsal.populate()
        time.sleep(5)
        dump = dump_fixture(stack, made)
        stack.compose("stop", "exchange", "front", timeout=900)
        name = "fbx-selftest"
        d = made / "host" / name
        d.mkdir(parents=True)
        for db, extra in (("identity", []), ("kratos", []), ("journal", ["-Z", "1", "--exclude-table-data=journal"])):
            out = d / ("journal-except-journal-rows.dump" if db == "journal" else f"{db}.dump")
            with open(out, "wb") as f:
                r = subprocess.run(["docker", "exec", "-u", "postgres", stack.postgres, "pg_dump", "-Fc", *extra, "-d", db], stdout=f, stderr=subprocess.PIPE, check=False, timeout=600)
                if r.returncode != 0:
                    raise Refused(f"pg_dump {db}: {r.stderr.decode()[-500:]}")
        with open(d / "journal-rows-from-0.copy", "wb") as f:
            r = subprocess.run(["docker", "exec", "-u", "postgres", stack.postgres, "psql", "-X", "-v", "ON_ERROR_STOP=1", "-d", "journal", "-c",
                                "COPY (SELECT seq, generation, line, hash, epoch FROM journal WHERE seq > 0 ORDER BY seq) TO STDOUT"], stdout=f, stderr=subprocess.PIPE, check=False, timeout=600)
            if r.returncode != 0:
                raise Refused(f"copying the fixture journal out: {r.stderr.decode()[-500:]}")
        rows = sum(1 for _ in open(d / "journal-rows-from-0.copy", "rb"))
        archive = made / "archive" / f"{name}.tar.gz"
        archive.parent.mkdir()
        with open(archive, "wb") as f:
            tar = subprocess.Popen(["tar", "-C", str(made / "host"), "-cf", "-", name], stdout=subprocess.PIPE)
            subprocess.run(["gzip", "-n", "-6"], stdin=tar.stdout, stdout=f, check=True)
            if tar.wait() != 0:
                raise Refused("tar of the fixture backup failed")
        manifest = {"name": name, "compression": "gzip", "bytes": archive.stat().st_size, "sha256": sha256_file(archive), "files": 4, "uploaded_at": "selftest", "rollout": "selftest"}
        archive.with_name(f"{name}.manifest.json").write_text(json.dumps(manifest, separators=(",", ":")) + "\n")
        say(f"the fixture journal has {rows} rows, backed up as the host does, archived as archive.sh does")
        return archive, rows, dump
    finally:
        stack.teardown()


def selftest(args):
    work = work_dir(args.work)
    release, previous = commit(args.release, "--release"), commit(args.previous, "--previous")
    ur.tools()
    t0 = time.monotonic()
    built = build_images(work, release, previous, None)
    shared = built[2]
    archive, rows, dump = make_backup(work, previous, shared)
    dump_refusals(work, dump)
    dumped = json.loads(dump.with_name(dump.name[:-len(".copy.gz")] + ".manifest.json").read_text())
    nd = argparse.Namespace(backup=None, dump=str(dump), dump_manifest=None, release=release, previous=previous, work=str(work / "run-dump"),
                            funding_file=None, reader_release=None, format3=False)
    rc = run(nd, built, stages=False, keep_images=True)
    from_dump = json.loads((work / "run-dump" / "result.json").read_text())
    if rc != 0 or from_dump.get("error") or from_dump.get("rows_restored") != dumped["rows"] or dumped["rows"] < 2000:
        sys.exit(f"FAIL: the restore from the fixture's dump: rc {rc}, error {from_dump.get('error')}, rows {from_dump.get('rows_restored')} of {dumped['rows']}")
    say(f"the fixture's dump of {dumped['rows']} rows, taken by pilot-ops.sh journal-dump while the exchange ran, restored with its chain verified")
    bad = work / "tampered"
    bad.mkdir()
    shutil.copy(archive, bad / archive.name)
    manifest = json.loads(archive.with_name(archive.name[:-7] + ".manifest.json").read_text())
    (bad / (archive.name[:-7] + ".manifest.json")).write_text(json.dumps({**manifest, "sha256": "0" * 64}) + "\n")
    try:
        verify_archive(bad / archive.name)
        raise Refused("a tampered manifest was accepted")
    except Refused as e:
        if "checksum differs" not in str(e):
            raise
    ns = argparse.Namespace(backup=[str(archive.parent)], dump=None, dump_manifest=None, release=release, previous=previous, work=str(work / "run"),
                            funding_file=None, reader_release=None, format3=False)
    rc = run(ns, built)
    result = json.loads((work / "run" / "result.json").read_text())
    must_pass = ("plant_restart_reason", "a0_cold_replay", "a0_cold_start", "a_format1_start", "plant_no_funding_file", "plant_bad_signature", "b_format2_step", "b_restart_from_step_snapshot", "b_faucet_pays_a_guest",
                 "e_previous_release_on_format2", "plant_switch_without_floor")
    missing = [n for n in must_pass if n not in result["stages"] or result["stages"][n]["problems"] or result["stages"][n].get("skipped")]
    skipped = [n for n in ("a0_seed_snapshot", "c_reader_release", "d_format3_switch") if not result["stages"].get(n, {}).get("skipped")]
    if rc != 0 or missing or skipped or result.get("rows_restored", 0) < 2000:
        sys.exit(f"FAIL: the small rehearsal on {rows} rows: rc {rc}, stages not green {missing}, reader stages not skipped {skipped}, rows {result.get('rows_restored')}")
    print(f"PASS: the journal rehearsal restored a {rows}-row format-1 journal from a checked archive and passed every stage and planted break, "
          f"the cold start from the first record with no snapshot and the restart reasons among them; the seed and reader stages were skipped by name; "
          f"{cold_start_line(result)}; {(time.monotonic() - t0) / 60:.1f} min", flush=True)
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(usage=USAGE)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("run")
    source = p.add_mutually_exclusive_group(required=True)
    source.add_argument("--backup", action="append")
    source.add_argument("--dump")
    p.add_argument("--dump-manifest")
    p.add_argument("--release", required=True)
    p.add_argument("--previous", required=True)
    p.add_argument("--work", required=True)
    p.add_argument("--funding-file")
    p.add_argument("--reader-release")
    p.add_argument("--format3", action="store_true")
    t = sub.add_parser("selftest")
    t.add_argument("--release", required=True)
    t.add_argument("--previous", required=True)
    t.add_argument("--work", required=True)
    args = parser.parse_args(argv)
    try:
        if args.command == "run":
            check_args(args)
            return run(args)
        return selftest(args)
    except Refused as e:
        print(f"REFUSED: {e}", file=sys.stderr, flush=True)
        return 2


if __name__ == "__main__":
    sys.exit(main())
