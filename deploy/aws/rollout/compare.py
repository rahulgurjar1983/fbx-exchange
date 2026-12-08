import json
import re
import sys
from pathlib import Path

CODES = {"restarts": 21, "serve": 22, "chain": 23, "identities": 24, "sessions": 25, "orders": 26, "signup": 27, "listeners": 28,
         "images": 29, "migrations": 30, "settings": 31, "play": 32}
LISTEN_PORTS = "8080,8081"


def read(directory, phase, name):
    path = directory / phase / f"{name}.txt"
    try:
        return path.read_text()
    except OSError as e:
        sys.exit(f"FAIL: {path} is unreadable: {e}")


def line(text, prefix):
    found = [ln for ln in text.splitlines() if ln.startswith(prefix)]
    return found[0] if found else None


def fact(text, name):
    found = [ln.split(" ", 2)[2] for ln in text.splitlines() if ln.startswith(f"FACT {name} ")]
    return found[0] if found else None


def facts_images(text):
    return sorted(ln.split(" ", 2)[2] for ln in text.splitlines() if ln.startswith("FACT image "))


def number(pattern, text):
    m = re.search(pattern, text or "")
    return int(m.group(1)) if m else None


def budget_seconds(path):
    found = re.findall(r"^pub const START_BOUND: Duration = ms\(([0-9_]+)\);$", Path(path).read_text(), re.M)
    if len(found) != 1:
        sys.exit(f"FAIL: {path} does not define START_BOUND as ms(...) once")
    return int(found[0].replace("_", "")) / 1000


def versions(text, prefix):
    ln = line(text, prefix)
    return [int(v) for v in ln.split(" ", 1)[1].split(" ")[0].split(",") if v] if ln else None


def changed_tasks(play):
    names, current = set(), None
    for ln in play.splitlines():
        m = re.match(r"(TASK|RUNNING HANDLER) \[(.*)\]", ln)
        if m:
            current = m.group(2)
        elif current is not None and ln.startswith("changed:"):
            names.add(current)
    return names


def judge(directory, spec, budget):
    out = {name: [] for name in CODES}
    rec_b, rec_a = read(directory, "before", "record"), read(directory, "after", "record")
    fac_b, fac_a = read(directory, "before", "facts"), read(directory, "after", "facts")
    if fact(fac_a, "exchange_restarts") != "0":
        out["restarts"].append(f"RestartCount {fact(fac_a, 'exchange_restarts')}, want 0")
    bound = budget_seconds(budget)
    serve = fact(fac_a, "serve_seconds")
    if fact(fac_a, "watch_done") != "1":
        out["serve"].append("the watcher had not finished, so the time to serve is unknown")
    elif serve is None:
        out["serve"].append("the watcher logged no first /v1/markets 200")
    elif not float(serve) < bound:
        out["serve"].append(f"served {serve} s after the process started, START_BOUND {bound:g} s")
    chain = read(directory, "after", "chain")
    for key in ("gaps", "bad_hash", "bad_prev"):
        value = re.search(rf"{key}=(\d+)", chain)
        if value is None or value.group(1) != "0":
            out["chain"].append(f"{key} {value.group(1) if value else 'missing'}, want 0")
    head_b, head_a = number(r"J_HEAD (\d+) ", rec_b), number(r"J_HEAD (\d+) ", rec_a)
    count_a = number(r"J_HEAD \d+ count (\d+)", rec_a)
    if head_a is None or head_a != count_a:
        out["chain"].append(f"J_HEAD {head_a} is not the row count {count_a}: a gap")
    if head_b is None or head_a is None or head_a < head_b:
        out["chain"].append(f"the head went from {head_b} to {head_a}")
    if line(rec_b, "J_GEN") != line(rec_a, "J_GEN"):
        out["chain"].append(f"the generation changed: {line(rec_b, 'J_GEN')} -> {line(rec_a, 'J_GEN')}")
    if "breach NULL" not in (line(rec_a, "WALK") or ""):
        out["chain"].append(f"the archive walk reports {line(rec_a, 'WALK')}")
    for prefix in ("KRATOS_IDENTITIES", "KEYSTORE_ACCOUNTS"):
        if line(rec_b, prefix) != line(rec_a, prefix):
            out["identities"].append(f"{line(rec_b, prefix)} -> {line(rec_a, prefix)}")
    ses_b, ses_a = line(read(directory, "before", "sessions"), "KRATOS_SESSIONS"), line(read(directory, "after", "sessions"), "KRATOS_SESSIONS")
    active_b, active_a = number(r"active (\d+)", ses_b), number(r"active (\d+)", ses_a)
    if active_b is None or active_a != active_b:
        out["sessions"].append(f"active Kratos sessions {active_b} -> {active_a}")
    strip = lambda ln: re.sub(r" ioc_accepted \d+", "", ln or "")
    for prefix in ("OPEN_GTC_ORDERS", "TESTER_ACCOUNTS_WITH_OPEN_ORDERS"):
        ob, oa = line(rec_b, prefix), line(rec_a, prefix)
        if ob is None or strip(ob) != strip(oa):
            out["orders"].append(f"{ob} -> {oa}")
    try:
        signup = (directory / "signup-after.txt").read_text()
    except OSError:
        signup = ""
    if not re.search(r"answered 403\b", signup):
        out["signup"].append(f"an uninvited registration did not answer 403: {signup.strip()[:120] or 'no answer'}")
    if fact(fac_a, "listen_ports") != LISTEN_PORTS:
        out["listeners"].append(f"listening ports {fact(fac_a, 'listen_ports')}, want {LISTEN_PORTS}")
    if fact(fac_a, "listen_settings") != "none":
        out["listeners"].append(f"listener settings {fact(fac_a, 'listen_settings')}")
    if fact(fac_a, "open_registration") not in ("false", "unset"):
        out["listeners"].append(f"FBX_OPEN_REGISTRATION is {fact(fac_a, 'open_registration')}")
    try:
        w1 = sorted(ln for ln in (directory / "w1-images.env").read_text().split() if ln)
    except OSError:
        w1 = []
    if not w1 or facts_images(fac_a) != w1:
        out["images"].append(f"the host runs {facts_images(fac_a)}, W1 pushed {w1}")
    lease_b, lease_a = number(r"LEASE (\d+)\|", line(read(directory, "before", "settings"), "LEASE")), number(r"LEASE (\d+)\|", line(read(directory, "after", "settings"), "LEASE"))
    if lease_b is None or lease_a != lease_b + 1:
        out["images"].append(f"lease epoch {lease_b} -> {lease_a}, want plus 1")
    want = spec.get("expected_migrations", {})
    jb, ja = versions(read(directory, "before", "pgstate"), "REFINERY "), versions(read(directory, "after", "pgstate"), "REFINERY ")
    if jb is None or ja != sorted(set(jb) | set(want.get("journal", []))):
        out["migrations"].append(f"journal history {jb} -> {ja}, want plus {want.get('journal', [])}")
    ib, ia = fact(fac_b, "identity_migrations"), fact(fac_a, "identity_migrations")
    ib_l = [int(v) for v in (ib or "").split(",") if v]
    ia_l = [int(v) for v in (ia or "").split(",") if v]
    if ia_l != sorted(set(ib_l) | set(want.get("identity", []))):
        out["migrations"].append(f"identity history {ib_l} -> {ia_l}, want plus {want.get('identity', [])}")
    names_b = set(((line(read(directory, "before", "settings"), "HOST_ENV_NAMES") or "").split(" ", 1) + [""])[1].split(","))
    names_a = set(((line(read(directory, "after", "settings"), "HOST_ENV_NAMES") or "").split(" ", 1) + [""])[1].split(","))
    new = names_a - names_b
    gone = names_b - names_a
    if new != set(spec.get("expected_new_settings", [])) or gone:
        out["settings"].append(f"new setting names {sorted(new)} (want {sorted(spec.get('expected_new_settings', []))}), removed {sorted(gone)}")
    try:
        play = (directory / "w8.log").read_text()
    except OSError:
        play = ""
    recap = re.search(r"unreachable=(\d+)\s+failed=(\d+)", play)
    if recap is None or recap.group(1) != "0" or recap.group(2) != "0":
        out["play"].append(f"the play recap is {recap.groups() if recap else 'missing'}, want unreachable=0 failed=0")
    got, expected = changed_tasks(play), set(spec.get("expected_changed_tasks", []))
    if got != expected:
        out["play"].append(f"changed tasks {sorted(got)}, want {sorted(expected)}")
    return out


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
