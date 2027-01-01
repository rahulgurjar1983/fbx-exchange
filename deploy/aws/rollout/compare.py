import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from release import net_image, release_uses, requirements

CODES = {"writer-stops": 35, "restarts": 21, "serve": 22, "chain": 23, "identities": 24, "sessions": 25, "orders": 26, "signup": 27, "listeners": 28,
         "images": 29, "migrations": 30, "settings": 31, "play": 32, "logs": 33, "limits": 34}
LISTENERS = "*:8000,*:8443,127.0.0.1:8080"
EXCHANGE_LISTENING = "FBX_LISTEN 127.0.0.1:8080"
RUNNING = json.loads((Path(__file__).resolve().parent / "running.json").read_text())
FILES = ("Caddyfile.pilot", "compose.yaml", "compose.identity.yaml", "compose.invites.yaml", "compose.cert.yaml", "compose.pilot.yaml",
         "compose.pilot-identity.yaml", "compose.backup.yaml", "compose.pilot-backup.yaml", "fbx-pilot.service", "kratos.yml", "invites")
LIMITS = (("FBX_BOOK_OPEN_MAX", "book_open_max"), ("FBX_ACCOUNT_OPEN_MAX", "account_open_max"),
          ("FBX_ACCOUNT_ORDER_MAX", "account_order_max"), ("FBX_ORDER_WINDOW", "order_window"))
SIGNED_OUT_TESTERS = 3
ORDERS = re.compile(r"total \d+ tester (\d+) tester_order_ids \[([\d, ]*)\] tester_open_lots (\d+)")
PLAY_INPUTS = Path(__file__).resolve().parent.parent / "ansible" / "pilot-inputs.yml"
SET_NAMES = ("FBX_HOLDER", "FBX_LEASE_MS", "FBX_LAUNCH_TERMS", "FBX_FEED_URL", "FBX_OPEN_REGISTRATION", "FBX_ACCOUNT_OPEN_MAX", "FBX_BOOK_OPEN_MAX",
             "FBX_ACCOUNT_ORDER_MAX", "FBX_ORDER_WINDOW", "FBX_COMPRESSED_SNAPSHOTS", "FBX_PRUNED_SNAPSHOTS", "FBX_POSTGRES_IMAGE", "FBX_DATABASE_BACKUP_BUCKET", "FBX_DATABASE_BACKUP_REGION",
             "FBX_DATABASE_BACKUP_ENDPOINT", "FBX_DATA_DIR")
PLACED = {
    "FBX_POSTGRES_IMAGE": ("host",),
    "FBX_DATABASE_BACKUP_BUCKET": ("host",),
    "FBX_DATABASE_BACKUP_REGION": ("host",),
    "FBX_DATABASE_BACKUP_ENDPOINT": ("host",),
    "FBX_DATA_DIR": ("exch",),
    "FBX_OPEN_REGISTRATION": ("host", "exch"),
    "FBX_ACCOUNT_OPEN_MAX": ("host", "exch"),
    "FBX_BOOK_OPEN_MAX": ("host", "exch"),
    "FBX_ACCOUNT_ORDER_MAX": ("host", "exch"),
    "FBX_ORDER_WINDOW": ("host", "exch"),
    "FBX_TERMS_COMPOSE": ("host",),
    "FBX_ARCHIVE_EXPIRY_DAYS": ("phase", "exch"),
    "FBX_HOLDER": ("exch",),
    "FBX_LEASE_MS": ("exch",),
    "FBX_LAUNCH_TERMS": ("exch",),
    "FBX_FEED_URL": ("exch",),
}
VALUE_PLACED = {"FBX_ACCOUNT_OPEN_MAX", "FBX_BOOK_OPEN_MAX", "FBX_ACCOUNT_ORDER_MAX", "FBX_ORDER_WINDOW", "FBX_COMPRESSED_SNAPSHOTS", "FBX_PRUNED_SNAPSHOTS", "FBX_FORMAT3_SWITCH", "FBX_FORMAT2_STEP"}
WHERE = {"host": "host.env", "phase": "the phase env", "exch": "the exchange env"}


def _image(v):
    return re.fullmatch(r"\S+@sha256:[0-9a-f]{64}", v) is not None


def _plain(v):
    return v not in ("", "0", "-")


def _positive(v):
    return v.isdigit() and int(v) > 0


def _count(most):
    return lambda v: v.isdigit() and 1 <= int(v) <= most


def _terms(v):
    return v == "" or re.fullmatch(r"(?:-f \S+\.yaml)(?: -f \S+\.yaml)*", v) is not None


LEGIT = {
    "FBX_POSTGRES_IMAGE": ("an image reference by digest, <name>@sha256:<64 hex>", _image),
    "FBX_DATABASE_BACKUP_BUCKET": ("a bucket name, not empty, 0 or -", _plain),
    "FBX_DATABASE_BACKUP_REGION": ("a region name, not empty, 0 or -", _plain),
    "FBX_DATABASE_BACKUP_ENDPOINT": ("an S3 endpoint, not empty, 0 or -", _plain),
    "FBX_DATA_DIR": ("an absolute path", lambda v: v.startswith("/")),
    "FBX_OPEN_REGISTRATION": ("true or false", lambda v: v in ("true", "false")),
    "FBX_ACCOUNT_OPEN_MAX": ("a whole number from 1 to 200", _count(200)),
    "FBX_BOOK_OPEN_MAX": ("a whole number from 1 to 10000", _count(10000)),
    "FBX_ACCOUNT_ORDER_MAX": ("a whole number from 1 to 2000", _count(2000)),
    "FBX_ORDER_WINDOW": ("a whole number from 1 to 345600", _count(345600)),
    "FBX_COMPRESSED_SNAPSHOTS": ("true or false", lambda v: v in ("true", "false")),
    "FBX_PRUNED_SNAPSHOTS": ("true or false", lambda v: v in ("true", "false")),
    "FBX_FORMAT3_SWITCH": ("true or false", lambda v: v in ("true", "false")),
    "FBX_FORMAT2_STEP": ("true or false", lambda v: v in ("true", "false")),
    "FBX_TERMS_COMPOSE": ("empty or a list of -f overlays", _terms),
    "FBX_ARCHIVE_EXPIRY_DAYS": ("a whole number of days", _positive),
    "FBX_HOLDER": ("a name, not empty, 0 or -", _plain),
    "FBX_LEASE_MS": ("a whole number of milliseconds", _positive),
    "FBX_LAUNCH_TERMS": ("a path, not empty, 0 or -", _plain),
    "FBX_FEED_URL": ("a URL, not empty, 0 or -", _plain),
}


def placed_value(text, name, where):
    if name in VALUE_PLACED:
        got = (value(text, f"VALUE {name}") or "").split()
        i = {"host": 0, "exch": 1}.get(where)
        return got[i] if i is not None and len(got) > i else None
    return value(text, f"VALUE_{where.upper()} {name}")


def read(directory, phase, name):
    path = directory / phase / f"{name}.txt"
    try:
        return path.read_text()
    except OSError as e:
        sys.exit(f"FAIL: {path} is unreadable: {e}")


def value(text, key):
    for ln in text.splitlines():
        if ln == key or ln.startswith(key + " "):
            rest = ln[len(key):].strip()
            return rest or None
    return None


def fact(text, name):
    return value(text, f"FACT {name}")


def number(pattern, text):
    m = re.search(pattern, text or "")
    return int(m.group(1)) if m else None


def budget_seconds(path):
    found = re.findall(r"^pub const START_BOUND: Duration = ms\(([0-9_]+)\);$", Path(path).read_text(), re.M)
    if len(found) != 1:
        sys.exit(f"FAIL: {path} does not define START_BOUND as ms(...) once")
    return int(found[0].replace("_", "")) / 1000


def play_book_open_max():
    found = re.findall(r'^    pilot_book_open_max: "\{\{ book_open_max \| default\(([0-9]+)\) \}\}"$', PLAY_INPUTS.read_text(), re.M)
    if len(found) != 1:
        sys.exit(f"FAIL: {PLAY_INPUTS} does not define pilot_book_open_max's default once")
    return int(found[0])


def changed_tasks(play):
    names, current = set(), None
    for ln in play.splitlines():
        m = re.match(r"(TASK|RUNNING HANDLER) \[(.*)\]", ln)
        if m:
            current = m.group(2)
        elif current is not None and ln.startswith("changed:"):
            names.add(current)
    return names


class Judge:
    def __init__(self):
        self.out = {name: [] for name in CODES}
        self.notes = []

    def fail(self, family, message):
        self.out[family].append(message)

    def both(self, family, what, before, after):
        missing = [side for side, v in (("before", before), ("after", after)) if v is None]
        if missing:
            self.fail(family, f"{what} is missing or empty {' and '.join(missing)}")
            return False
        return True


def listed(text, key):
    return [ln[len(key) + 1:].split(" ")[0] for ln in text.splitlines() if ln.startswith(key + " ")]


def none_lost(j, family, what, count_key, item_key, text_b, text_a):
    counts = []
    for side, text in (("before", text_b), ("after", text_a)):
        n = number(r"^(\d+)", value(text, count_key))
        items = listed(text, item_key)
        if n is None:
            j.fail(family, f"{count_key} is missing or empty {side}")
        elif n != len(items):
            j.fail(family, f"{count_key} says {n} {side} but {len(items)} {item_key} lines are listed")
        counts.append(set(items))
    if j.out[family]:
        return None, None
    return counts


def judge_sessions(j, text_b, text_a):
    b, a = none_lost(j, "sessions", "active sessions", "KRATOS_SESSIONS active", "KRATOS_ACTIVE_SESSION", text_b, text_a)
    now = number(r"^(\d+)$", value(text_a, "NOW"))
    rows_b, rows_a = (number(r" total (\d+) ", value(t, "KRATOS_SESSIONS")) for t in (text_b, text_a))
    people = number(r"identities_with_active (\d+)$", value(text_b, "KRATOS_SESSIONS"))
    if b is None:
        return
    if None in (now, rows_b, rows_a, people):
        j.fail("sessions", "NOW or a total of KRATOS_SESSIONS is missing or empty")
        return
    expires = {ln.split()[1]: int(ln.split()[3]) for ln in text_b.splitlines() if ln.startswith("KRATOS_ACTIVE_SESSION ") and len(ln.split()) == 4}
    expired = {h for h in b if expires.get(h, now + 1) <= now}
    ended = b - a - expired
    if not b & a:
        if (rows_a - len(a)) * 2 < rows_b:
            j.fail("sessions", f"the session table lost its rows: {rows_b} -> {rows_a}, {len(a)} of them new, and no session of the before-record is active")
        if people - len(expired) >= SIGNED_OUT_TESTERS:
            j.fail("sessions", f"every session of {SIGNED_OUT_TESTERS} or more testers of the before-record ended before it expired")
    j.notes.append(f"active sessions: {len(a - b)} new, {len(b & expired)} expired and {len(ended)} ended before they expire since the before-record")


def tester_orders(j, side, text):
    found = ORDERS.match(value(text, "OPEN_GTC_ORDERS") or "")
    accounts = number(r"^(\d+)$", value(text, "TESTER_ACCOUNTS_WITH_OPEN_ORDERS"))
    ids = {int(i) for i in found[2].split(",") if i} if found else set()
    if found is None or accounts is None or len(ids) != int(found[1]):
        j.fail("orders", f"OPEN_GTC_ORDERS or TESTER_ACCOUNTS_WITH_OPEN_ORDERS is missing, empty or not one list {side}")
        return None
    return ids, int(found[3]), accounts


def judge_orders(j, rec_b, rec_a, head_b, head_a):
    b, a = tester_orders(j, "before", rec_b), tester_orders(j, "after", rec_a)
    if b is None or a is None or b == a:
        return
    new, gone = a[0] - b[0], b[0] - a[0]
    change = f"{len(new)} new, {len(gone)} gone, open lots {b[1]} -> {a[1]}, accounts {b[2]} -> {a[2]}"
    if None in (head_b, head_a) or head_a <= head_b or any(not head_b < i <= head_a for i in new) or (not new and (a[1] > b[1] or a[2] > b[2])):
        j.fail("orders", f"testers' open orders changed ({change}) and no journal row after the before-record ({head_b} to {head_a}) explains it")
        return
    j.notes.append(f"testers' open orders: {change}, by journal rows after {head_b}")


def names(text, key):
    v = value(text, key)
    return None if v is None else set(v.split(","))


KRATOS_FILES = ("kratos.yml", "compose.identity.yaml", "compose.pilot-identity.yaml")


WRITER_TIME = re.compile(r"(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.(\d{1,9}))?Z")


def writer_time(text):
    m = WRITER_TIME.fullmatch(text or "")
    return (m[1], (m[2] or "").ljust(9, "0")) if m else None


def judge_writer_stops(j, directory, before, after):
    observations = [before]
    preplay = directory / "before" / "facts-preplay.txt"
    if preplay.is_file():
        observations.append(preplay.read_text())
    observations.append(after)
    readings = []
    for facts in observations:
        seen, container, restarts = writer_time(fact(facts, "exchange_observed")), fact(facts, "exchange_id"), fact(facts, "exchange_restarts")
        if seen is None or not container or not (restarts or "").isdigit():
            j.fail("writer-stops", "the exchange container id, the time of the reading or its restart count is unreadable, so writer stops cannot be counted")
            return
        readings.append((seen, container, int(restarts), re.findall(r"^FACT writer_stop (\S+)$", facts, re.M)))
    start, end, original = readings[0][0], readings[-1][0], readings[0][1]
    restarts, logged = {}, {}
    for seen, container, count, stamps in readings:
        restarts.setdefault(container, []).append(count)
        for stamp in stamps:
            when = writer_time(stamp)
            if when is not None and start < when <= end:
                logged.setdefault(container, {})[when] = stamp
    found, stamps = 0, []
    for container in restarts.keys() | logged.keys():
        counts = restarts.get(container, [0])
        baseline = counts[0] if container == original else 0
        log = logged.get(container, {})
        found += max(max(counts) - baseline, len(log))
        stamps.extend(log.items())
    if found:
        named = [stamp for _, stamp in sorted(stamps)]
        if found > len(named):
            named.append(f"unknown ({found - len(named)} without a writer-stop timestamp)")
        j.fail("writer-stops", f"{found} during the rollout at {', '.join(named)}")


def judge(directory, spec, budget):
    j = Judge()
    root = Path(budget).resolve().parents[3]
    rec_b, rec_a = read(directory, "before", "record"), read(directory, "after", "record")
    fac_b, fac_a = read(directory, "before", "facts"), read(directory, "after", "facts")
    judge_writer_stops(j, directory, fac_b, fac_a)
    set_b, set_a = read(directory, "before", "settings"), read(directory, "after", "settings")
    if fact(fac_a, "exchange_restarts") != "0":
        j.fail("restarts", f"RestartCount {fact(fac_a, 'exchange_restarts')}, want 0")
    restarted = fact(fac_b, "exchange_started") != fact(fac_a, "exchange_started") or fact(fac_a, "serve_seconds") is not None \
        or fact(fac_a, "watch_done") == "1"
    bound = budget_seconds(budget)
    serve = fact(fac_a, "serve_seconds")
    config_b, config_a = fact(fac_b, "exchange_config"), fact(fac_a, "exchange_config")
    target_net = net_image(root, "HEAD")
    net_b = (fact(fac_b, "running fbx-net-1") or "").split()
    net_a = (fact(fac_a, "running fbx-net-1") or "").split()
    net_changed = (target_net is not None and len(net_b) == 2 and net_b[1] == "yes"
                   and net_a == [target_net, "yes"] and net_b[0] != target_net)
    restart_needed = net_changed or (config_b is not None and config_b != config_a)
    if config_a is None:
        j.fail("restarts", "the exchange's image and settings fingerprint is unreadable after W8, so whether it had to restart is unknown")
    elif config_b is not None and restarted and not restart_needed:
        j.fail("restarts", "the exchange started again without a change to its image, settings or net image")
    elif not restarted and restart_needed:
        j.fail("restarts", "the exchange's image, settings or net image changed but it did not start again")
    postgres_b, postgres_a = fact(fac_b, "started fbx-postgres-1"), fact(fac_a, "started fbx-postgres-1")
    if postgres_a is None:
        j.fail("restarts", "the start time of fbx-postgres-1 is unreadable after W8")
    elif postgres_b is not None and postgres_b != postgres_a and fact(fac_b, "running fbx-postgres-1") == fact(fac_a, "running fbx-postgres-1"):
        j.fail("restarts", f"fbx-postgres-1 started again ({postgres_b} -> {postgres_a}) though its image did not change")
    kratos_b, kratos_a = fact(fac_b, "started fbx-kratos-1"), fact(fac_a, "started fbx-kratos-1")
    if kratos_a is None:
        j.fail("restarts", "the start time of fbx-kratos-1 is unreadable after W8")
    elif kratos_b is not None and kratos_b != kratos_a and not any(value(set_b, f"FILE_SHA {f}") != value(set_a, f"FILE_SHA {f}") for f in KRATOS_FILES):
        j.fail("restarts", f"fbx-kratos-1 started again ({kratos_b} -> {kratos_a}) though none of its files changed")
    if not restarted:
        if not fact(fac_b, "exchange_started") or not fact(fac_a, "exchange_started"):
            j.fail("restarts", "the exchange start time is unreadable before or after W8, so whether it restarted is unknown")
        before_ref = fact(fac_b, "running fbx-exchange-1")
        after_ref = fact(fac_a, "running fbx-exchange-1")
        if before_ref != after_ref:
            j.fail("restarts", f"the exchange image changed from {before_ref} to {after_ref} but the exchange did not restart")
        j.notes.append("the exchange was not restarted: its image, settings and net image did not change")
    elif serve is None and fact(fac_a, "watch_done") != "1":
        j.fail("serve", "the watcher saw no first /v1/markets 200 from the new exchange and had not finished, so the time to serve is unknown")
    elif serve is None:
        j.fail("serve", "time to serve not measured: the watcher logged no first /v1/markets 200 from an exchange started after the unit left active")
    elif fact(fac_a, "serve_started") != fact(fac_a, "exchange_started"):
        j.fail("serve", f"the time to serve was measured for the exchange started {fact(fac_a, 'serve_started')}, not the one running, started {fact(fac_a, 'exchange_started')}")
    elif not float(serve) < bound:
        j.fail("serve", f"served {serve} s after the process started, START_BOUND {bound:g} s")
    chain = read(directory, "after", "chain")
    for key in ("gaps", "bad_hash", "bad_prev"):
        found = re.search(rf"{key}=(\d+)", chain)
        if found is None or found.group(1) != "0":
            j.fail("chain", f"{key} {found.group(1) if found else 'missing'}, want 0")
    head_b, head_a = number(r"(?m)^J_HEAD (\d+) ", rec_b), number(r"(?m)^J_HEAD (\d+) ", rec_a)
    count_a = number(r"(?m)^J_HEAD \d+ count (\d+)$", rec_a)
    unproven_a = re.search(r"(?m)^J_HEAD \d+ count unproven beyond (\d+) tail (\d+) of (\d+)$", rec_a)
    if j.both("chain", "J_HEAD", head_b, head_a):
        if unproven_a and unproven_a[2] != unproven_a[3]:
            j.fail("chain", f"J_HEAD {head_a}: the last {unproven_a[3]} rows below the head hold {unproven_a[2]}: a gap")
        elif unproven_a:
            j.notes.append(f"J_HEAD count unproven: the archive walk is at {unproven_a[1]}, {head_a - int(unproven_a[1])} rows behind the head; "
                           f"the last {unproven_a[3]} rows below the head are whole")
        elif head_a != count_a:
            j.fail("chain", f"J_HEAD {head_a} is not the row count {count_a}: a gap")
        if head_a < head_b:
            j.fail("chain", f"the head went from {head_b} to {head_a}")
    gen_b, gen_a = value(rec_b, "J_GEN"), value(rec_a, "J_GEN")
    if j.both("chain", "J_GEN", gen_b, gen_a) and gen_b != gen_a:
        j.fail("chain", f"the generation changed: {gen_b} -> {gen_a}")
    if "breach NULL" not in (value(rec_a, "WALK") or ""):
        j.fail("chain", f"the archive walk reports {value(rec_a, 'WALK')}")
    sess_b, sess_a = read(directory, "before", "sessions"), read(directory, "after", "sessions")
    for what, count_key, item_key, text_b, text_a in (("identities", "KRATOS_IDENTITIES", "KRATOS_IDENTITY", sess_b, sess_a),
                                                      ("key store accounts", "KEYSTORE_ACCOUNTS total", "KEYSTORE_ACCOUNT", rec_b, rec_a)):
        b, a = none_lost(j, "identities", what, count_key, item_key, text_b, text_a)
        if b is None:
            continue
        if b - a:
            j.fail("identities", f"{len(b - a)} {what} of the before-record are gone")
        j.notes.append(f"{what}: {len(a - b)} new since the before-record")
    judge_sessions(j, sess_b, sess_a)
    judge_orders(j, rec_b, rec_a, number(r"^(\d+)$", value(read(directory, "before", "pgstate"), "J_HEAD")), head_a)
    sign_up = spec.get("sign_up", "invited")
    try:
        signup = (directory / "signup-after.txt").read_text()
    except OSError:
        signup = ""
    answer, state = {"invited": ("403", "closed"), "open": ("400", "open")}[sign_up]
    if sign_up == "open" and re.search(r"answered 429\b", signup) and re.search(r"^PAUSED sign-up open: ", signup, re.M):
        j.notes.append("sign-up: open, but Kratos's own answer was not exercised: the day has no place left (429)")
    elif not re.search(rf"answered {answer}\b", signup) or not re.search(rf"^PROVED sign-up {state}$", signup, re.M):
        j.fail("signup", f"the sign-up probe did not prove sign-up {state} (an uninvited registration answered by {'Kratos with 400' if state == 'open' else 'the proxy with 403 invite'}): {signup.strip()[:160] or 'no answer'}")
    if fact(fac_a, "listeners") != LISTENERS:
        j.fail("listeners", f"listening sockets {fact(fac_a, 'listeners')}, want exactly {LISTENERS}")
    if fact(fac_a, "visitor_counter") != "active":
        j.fail("logs", f"the visitor counter (fbx-visitor-count) is {fact(fac_a, 'visitor_counter') or 'unread'} after the rollout, want active")
    if fact(fac_a, "listen_settings") != "none":
        j.fail("listeners", f"listener settings {fact(fac_a, 'listen_settings')}")
    wanted = ("true",) if sign_up == "open" else ("false", "unset")
    if fact(fac_a, "open_registration") not in wanted:
        j.fail("listeners", f"FBX_OPEN_REGISTRATION is {fact(fac_a, 'open_registration')}, want {' or '.join(wanted)} with sign-up {sign_up}")
    was = "open" if fact(fac_b, "open_registration") == "true" else "closed"
    if was != ("open" if sign_up == "open" else "closed"):
        j.notes.append(f"sign-up: {was} -> {'open' if sign_up == 'open' else 'closed'}")
    try:
        w1 = sorted(ln for ln in (directory / "w1-images.env").read_text().split() if ln)
    except OSError:
        w1 = []
    host_images = sorted(ln.split(" ", 2)[2] for ln in fac_a.splitlines() if ln.startswith("FACT image ") and len(ln.split(" ", 2)) == 3)
    if not w1 or host_images != w1:
        j.fail("images", f"host.env names {host_images}, W1 pushed {w1}")
    refs = {ln.split("=", 1)[1].split("@")[0].rsplit("/", 1)[-1]: ln.split("=", 1)[1] for ln in w1}
    for container, repo in RUNNING.items():
        got = (fact(fac_a, f"running {container}") or "").split()
        want = (target_net if container == "fbx-net-1" else None) or refs.get(repo)
        if got != [want, "yes"]:
            j.fail("images", f"{container} runs {got or 'nothing'}, want {want} with its image id")
    target_fifth = requirements(root, "HEAD")["FACT image FBX_POSTGRES_IMAGE="]
    from_fifth = requirements(root, spec["from"])["FACT image FBX_POSTGRES_IMAGE="]
    before_names = set()
    for key in ("HOST_ENV_NAMES", "PHASE_ENV_NAMES", "EXCH_ENV_NAMES"):
        before_names |= names(set_b, key) or set()
    fifth_new = target_fifth is True and (from_fifth is False or (from_fifth is None and "FBX_POSTGRES_IMAGE" not in before_names))
    if fifth_new and "FBX_POSTGRES_IMAGE" not in set(spec["expected_new_settings"]):
        j.fail("images", "this release's own tree places FBX_POSTGRES_IMAGE and the before-record did not name it, but the input does not list it in expected_new_settings")
    if refs.get("fbx-postgres") and (target_fifth or "FBX_POSTGRES_IMAGE" in set(spec["expected_new_settings"])):
        got = (fact(fac_a, "running fbx-postgres-1") or "").split()
        if len(got) != 2 or got[0] != refs["fbx-postgres"] or got[1] != "yes":
            j.fail("images", f"fbx-postgres-1 runs {got or 'nothing'}, want {refs['fbx-postgres']} with its image id")
    lease_b, lease_a = number(r"^(\d+)\|", value(set_b, "LEASE")), number(r"^(\d+)\|", value(set_a, "LEASE"))
    if j.both("images", "LEASE", lease_b, lease_a) and lease_a != lease_b + (1 if restarted else 0):
        j.fail("images", f"lease epoch {lease_b} -> {lease_a}, want {'plus 1' if restarted else 'unchanged'}")
    want = spec["expected_migrations"]
    for family_key, text_b, text_a, read_versions in (
            ("journal", read(directory, "before", "pgstate"), read(directory, "after", "pgstate"), lambda t: value(t, "REFINERY")),
            ("identity", fac_b, fac_a, lambda t: fact(t, "identity_migrations"))):
        vb, va = read_versions(text_b), read_versions(text_a)
        if not j.both("migrations", f"{family_key} migration history", vb, va):
            continue
        if not re.fullmatch(r"\d+(,\d+)*", vb) or not re.fullmatch(r"\d+(,\d+)*", va):
            j.fail("migrations", f"{family_key} migration history is not a list of versions: {vb} -> {va}")
            continue
        b = [int(v) for v in vb.split(",")]
        a = [int(v) for v in va.split(",")]
        if a != sorted(set(b) | set(want[family_key])):
            j.fail("migrations", f"{family_key} history {b} -> {a}, want plus {want[family_key]}")
    allowed = set(spec["expected_new_settings"])
    new, gone = set(), set()
    for key in ("HOST_ENV_NAMES", "PHASE_ENV_NAMES", "EXCH_ENV_NAMES"):
        b, a = names(set_b, key), names(set_a, key)
        if not j.both("settings", key, b, a):
            continue
        new |= a - b
        gone |= b - a
    if gone or new != allowed:
        j.fail("settings", f"the settings that are new {sorted(new)} and gone {sorted(gone)}, want exactly the input's new {sorted(allowed)}")
    for name in sorted(allowed):
        if name in VALUE_PLACED:
            continue
        if name not in PLACED:
            j.fail("settings", f"the input expects the new setting {name}, which this comparison has no placement rule for")
            continue
        for where in PLACED[name]:
            v = placed_value(set_a, name, where)
            if name == "FBX_TERMS_COMPOSE" and v is None:
                v = ""
            if v is None:
                j.fail("settings", f"{name} is missing in {WHERE[where]} after the rollout")
            elif not LEGIT[name][1](v):
                j.fail("settings", f"{name} is {v!r} in {WHERE[where]}; it is {LEGIT[name][0]}")
    for name in SET_NAMES:
        b, a = value(set_b, f"SET {name}"), value(set_a, f"SET {name}")
        if j.both("settings", f"SET {name}", b, a) and b != a and name not in allowed:
            j.fail("settings", f"{name} is set {b} -> {a} times")
    files = set(spec["expected_changed_files"])
    for name in FILES:
        b, a = value(set_b, f"FILE_SHA {name}"), value(set_a, f"FILE_SHA {name}")
        if j.both("settings", f"FILE_SHA {name}", b, a) and b != a and name not in files:
            j.fail("settings", f"{name} changed ({b} -> {a}) and the input does not expect it")
        if a in (None, "-"):
            j.fail("settings", f"{name} is missing after the rollout")
    for name in sorted(files):
        if value(set_a, f"FILE_SHA {name}") in (None, "-"):
            j.fail("settings", f"the input expects {name} changed, but it is missing after the rollout")
    if release_uses(root, "HEAD", "compose.backup.yaml", ("deploy/aws/fbx-pilot.service",)):
        start = value(set_a, "UNIT_EXECSTART") or ""
        for overlay in ("compose.backup.yaml", "compose.pilot-backup.yaml"):
            if f"-f {overlay}" not in start:
                j.fail("settings", f"the effective unit's ExecStart does not run with {overlay}: {start[:160] or 'missing'}")
    for name, key in LIMITS:
        want = spec.get(key, play_book_open_max() if key == "book_open_max" else None)
        if want is None:
            continue
        got = (value(set_a, f"VALUE {name}") or "").split()
        if got != [str(want), str(want)]:
            host, exch = (got + ["unread", "unread"])[:2]
            j.fail("limits", f"{name} after W8 is {host} in host.env and {exch} in the exchange, want {want} in both")
    for key, name in (("compressed_snapshots", "FBX_COMPRESSED_SNAPSHOTS"), ("pruned_snapshots", "FBX_PRUNED_SNAPSHOTS"), *((("format3_switch", "FBX_FORMAT3_SWITCH"),) if spec.get("format3_switch") is True else ()),
                      *((("format2_step", "FBX_FORMAT2_STEP"),) if spec.get("format2_step") is True else ())):
        want = "true true" if spec.get(key) is True else "- -"
        got = value(set_a, f"VALUE {name}")
        if got != want:
            j.fail("limits", f"{name} after W8 is {got or 'unread'} (host.env, exchange), want {want}")
    b, a = value(set_b, "DROPINS"), value(set_a, "DROPINS")
    if j.both("settings", "DROPINS", b, a) and b != a:
        j.fail("settings", f"systemd drop-ins {b} -> {a}")
    if fact(fac_a, "exchange_listening") != EXCHANGE_LISTENING:
        j.fail("logs", f"the exchange log says listening {fact(fac_a, 'exchange_listening')}, want {EXCHANGE_LISTENING}")
    applied = fact(fac_a, "migrations_applied") or ""
    if not applied.isdigit() or int(applied) < 1:
        j.fail("logs", f"the install log has {fact(fac_a, 'migrations_applied')} 'migrations applied' lines, want 1 or more")
    if fact(fac_a, "sqlstate_25p04") != "0":
        j.fail("logs", f"SQLSTATE 25P04 (idle-in-transaction timeout) appears {fact(fac_a, 'sqlstate_25p04')} times in the exchange and install logs")
    try:
        play = (directory / "w8.log").read_text()
    except OSError:
        play = ""
    recap = re.search(r"unreachable=(\d+)\s+failed=(\d+)", play)
    if recap is None or recap.group(1) != "0" or recap.group(2) != "0":
        j.fail("play", f"the play recap is {recap.groups() if recap else 'missing'}, want unreachable=0 failed=0")
    got, expected = changed_tasks(play), set(spec["expected_changed_tasks"])
    if got != expected:
        j.fail("play", f"changed tasks {sorted(got)}, want {sorted(expected)}")
    return j


def main():
    if len(sys.argv) != 4:
        sys.exit("usage: compare.py <rollout directory> <input file> <fbx-budget lib.rs>")
    directory, spec = Path(sys.argv[1]), json.loads(Path(sys.argv[2]).read_text())
    j = judge(directory, spec, sys.argv[3])
    out = j.out
    for note in j.notes:
        print(f"NOTE {note}")
    first = 0
    for name, problems in out.items():
        print(f"{'FAIL' if problems else 'PASS'} {name}" + (f": {'; '.join(problems)}" if problems else ""))
        if problems and not first:
            first = CODES[name]
    sys.exit(first)


if __name__ == "__main__":
    main()
