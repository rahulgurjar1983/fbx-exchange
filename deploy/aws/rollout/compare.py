import json
import re
import sys
from pathlib import Path

CODES = {"restarts": 21, "serve": 22, "chain": 23, "identities": 24, "sessions": 25, "orders": 26, "signup": 27, "listeners": 28,
         "images": 29, "migrations": 30, "settings": 31, "play": 32, "logs": 33}
LISTENERS = "*:8000,*:8443,127.0.0.1:8080"
EXCHANGE_LISTENING = "FBX_LISTEN 127.0.0.1:8080"
RUNNING = {"fbx-exchange-1": "fbx-exchange", "fbx-front-1": "fbx-front", "fbx-net-1": "fbx-front"}
FILES = ("Caddyfile.pilot", "compose.yaml", "compose.identity.yaml", "compose.invites.yaml", "compose.cert.yaml", "compose.pilot.yaml",
         "compose.pilot-identity.yaml", "kratos.yml", "invites")
SET_NAMES = ("FBX_HOLDER", "FBX_LEASE_MS", "FBX_LAUNCH_TERMS", "FBX_FEED_URL", "FBX_OPEN_REGISTRATION")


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

    def fail(self, family, message):
        self.out[family].append(message)

    def both(self, family, what, before, after):
        missing = [side for side, v in (("before", before), ("after", after)) if v is None]
        if missing:
            self.fail(family, f"{what} is missing or empty {' and '.join(missing)}")
            return False
        return True


def names(text, key):
    v = value(text, key)
    return None if v is None else set(v.split(","))


def judge(directory, spec, budget):
    j = Judge()
    rec_b, rec_a = read(directory, "before", "record"), read(directory, "after", "record")
    fac_b, fac_a = read(directory, "before", "facts"), read(directory, "after", "facts")
    set_b, set_a = read(directory, "before", "settings"), read(directory, "after", "settings")
    if fact(fac_a, "exchange_restarts") != "0":
        j.fail("restarts", f"RestartCount {fact(fac_a, 'exchange_restarts')}, want 0")
    bound = budget_seconds(budget)
    serve = fact(fac_a, "serve_seconds")
    if fact(fac_a, "watch_done") != "1":
        j.fail("serve", "the watcher had not finished, so the time to serve is unknown")
    elif serve is None:
        j.fail("serve", "the watcher logged no first /v1/markets 200")
    elif not float(serve) < bound:
        j.fail("serve", f"served {serve} s after the process started, START_BOUND {bound:g} s")
    chain = read(directory, "after", "chain")
    for key in ("gaps", "bad_hash", "bad_prev"):
        found = re.search(rf"{key}=(\d+)", chain)
        if found is None or found.group(1) != "0":
            j.fail("chain", f"{key} {found.group(1) if found else 'missing'}, want 0")
    head_b, head_a = number(r"(?m)^J_HEAD (\d+) ", rec_b), number(r"(?m)^J_HEAD (\d+) ", rec_a)
    count_a = number(r"(?m)^J_HEAD \d+ count (\d+)", rec_a)
    if j.both("chain", "J_HEAD", head_b, head_a):
        if head_a != count_a:
            j.fail("chain", f"J_HEAD {head_a} is not the row count {count_a}: a gap")
        if head_a < head_b:
            j.fail("chain", f"the head went from {head_b} to {head_a}")
    gen_b, gen_a = value(rec_b, "J_GEN"), value(rec_a, "J_GEN")
    if j.both("chain", "J_GEN", gen_b, gen_a) and gen_b != gen_a:
        j.fail("chain", f"the generation changed: {gen_b} -> {gen_a}")
    if "breach NULL" not in (value(rec_a, "WALK") or ""):
        j.fail("chain", f"the archive walk reports {value(rec_a, 'WALK')}")
    for key in ("KRATOS_IDENTITIES", "KEYSTORE_ACCOUNTS"):
        b, a = value(rec_b, key), value(rec_a, key)
        if j.both("identities", key, b, a) and b != a:
            j.fail("identities", f"{key} {b} -> {a}")
    ses_b, ses_a = value(read(directory, "before", "sessions"), "KRATOS_SESSIONS"), value(read(directory, "after", "sessions"), "KRATOS_SESSIONS")
    active_b, active_a = number(r"active (\d+)", ses_b), number(r"active (\d+)", ses_a)
    if j.both("sessions", "KRATOS_SESSIONS active", active_b, active_a) and active_a != active_b:
        j.fail("sessions", f"active Kratos sessions {active_b} -> {active_a}")
    strip = lambda ln: re.sub(r" ioc_accepted \d+", "", ln)
    for key in ("OPEN_GTC_ORDERS", "TESTER_ACCOUNTS_WITH_OPEN_ORDERS"):
        b, a = value(rec_b, key), value(rec_a, key)
        if j.both("orders", key, b, a) and strip(b) != strip(a):
            j.fail("orders", f"{key} {b} -> {a}")
    try:
        signup = (directory / "signup-after.txt").read_text()
    except OSError:
        signup = ""
    if not re.search(r"answered 403\b", signup):
        j.fail("signup", f"an uninvited registration did not answer 403: {signup.strip()[:120] or 'no answer'}")
    if fact(fac_a, "listeners") != LISTENERS:
        j.fail("listeners", f"listening sockets {fact(fac_a, 'listeners')}, want exactly {LISTENERS}")
    if fact(fac_a, "listen_settings") != "none":
        j.fail("listeners", f"listener settings {fact(fac_a, 'listen_settings')}")
    if fact(fac_a, "open_registration") not in ("false", "unset"):
        j.fail("listeners", f"FBX_OPEN_REGISTRATION is {fact(fac_a, 'open_registration')}")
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
        if len(got) != 2 or got[0] != refs.get(repo) or got[1] != "yes":
            j.fail("images", f"{container} runs {got or 'nothing'}, want {refs.get(repo)} with its image id")
    lease_b, lease_a = number(r"^(\d+)\|", value(set_b, "LEASE")), number(r"^(\d+)\|", value(set_a, "LEASE"))
    if j.both("images", "LEASE", lease_b, lease_a) and lease_a != lease_b + 1:
        j.fail("images", f"lease epoch {lease_b} -> {lease_a}, want plus 1")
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
    for key, exact in (("HOST_ENV_NAMES", True), ("PHASE_ENV_NAMES", False), ("EXCH_ENV_NAMES", False)):
        b, a = names(set_b, key), names(set_a, key)
        if not j.both("settings", key, b, a):
            continue
        new, gone = a - b, b - a
        if gone or (new != allowed if exact else not new <= allowed):
            j.fail("settings", f"{key}: new {sorted(new)} (may be {sorted(allowed)}), removed {sorted(gone)}")
    for name in SET_NAMES:
        b, a = value(set_b, f"SET {name}"), value(set_a, f"SET {name}")
        if j.both("settings", f"SET {name}", b, a) and b != a and name not in allowed:
            j.fail("settings", f"{name} is set {b} -> {a} times")
    files = set(spec["expected_changed_files"])
    for name in FILES:
        b, a = value(set_b, f"FILE_SHA {name}"), value(set_a, f"FILE_SHA {name}")
        if j.both("settings", f"FILE_SHA {name}", b, a) and b != a and name not in files:
            j.fail("settings", f"{name} changed ({b} -> {a}) and the input does not expect it")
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
    return j.out


def main():
    if len(sys.argv) != 4:
        sys.exit("usage: compare.py <rollout directory> <input file> <fbx-budget lib.rs>")
    directory, spec = Path(sys.argv[1]), json.loads(Path(sys.argv[2]).read_text())
    out = judge(directory, spec, sys.argv[3])
    first = 0
    for name, problems in out.items():
        print(f"{'FAIL' if problems else 'PASS'} {name}" + (f": {'; '.join(problems)}" if problems else ""))
        if problems and not first:
            first = CODES[name]
    sys.exit(first)


if __name__ == "__main__":
    main()
