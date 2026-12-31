import argparse
import datetime as dt
import fcntl
import hashlib
import ipaddress
import json
import os
import re
import secrets
import socketserver
import sqlite3
import sys
import time
from collections import Counter, defaultdict
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

HOUR = 3600
DAY = 24 * HOUR
RETENTION = 30 * DAY
MAX_VISITORS = 100_000
MAX_LABELS = 128
PAGES = {
    "/": "/", "/index.html": "/",
    **{path: base for base in ("/docs/", "/docs/quickstart/", "/leaderboard/", "/market/", "/terms/")
       for path in (base, base + "index.html")},
}
MACHINE = {
    "/llms.txt": "/llms.txt", "/llms-full.txt": "/llms-full.txt", "/agents/": "/agents/",
    "/agents/index.html": "/agents/", "/skill.md": "/skill.md", "/openapi.json": "/openapi.json", "/api-index.json": "/api-index.json",
    "/robots.txt": "/robots.txt", "/sitemap.xml": "/sitemap.xml", "/.well-known/api-catalog": "/.well-known/api-catalog",
}
FAMILIES = (
    ("GPTBot", re.compile(r"gptbot|oai-searchbot|chatgpt-user", re.I)),
    ("ClaudeBot", re.compile(r"claudebot|claude-web|claude-user|anthropic-ai", re.I)),
    ("PerplexityBot", re.compile(r"perplexity", re.I)),
    ("CCBot", re.compile(r"ccbot", re.I)),
    ("Google-Extended", re.compile(r"google-extended", re.I)),
    ("Googlebot", re.compile(r"googlebot", re.I)),
    ("Bingbot", re.compile(r"bingbot", re.I)),
    ("MCP client", re.compile(r"\bmcp\b|mcp-|modelcontextprotocol", re.I)),
    ("python-requests", re.compile(r"python-requests", re.I)),
    ("python-other", re.compile(r"python|aiohttp|httpx|urllib", re.I)),
    ("curl", re.compile(r"\bcurl/", re.I)),
    ("script-other", re.compile(r"wget|go-http-client|node|axios|okhttp|java/|libwww|postman", re.I)),
)
OURS = tuple(ipaddress.ip_network(net) for net in (
    "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "127.0.0.0/8", "169.254.0.0/16", "fc00::/7", "::1/128"))
BOT = re.compile(r"bot\b|crawl|spider|slurp|facebookexternalhit|headlesschrome|uptimerobot", re.I)
WORD = re.compile(r"[a-z][a-z0-9_-]{0,31}")
HOST = re.compile(r"(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{0,62}")
VIEWS = {"page", "sign-in", "sign-up", "verify-your-email", "second-factor", "authenticator-code",
         "trade", "orders", "history", "funds", "account", "send-feedback", "change-password",
         "docs", "quickstart", "leaderboard", "market", "terms"}
EVENT_VIEWS = {
    "sign_up_opened": {"sign-up"},
    "sign_up_left": {"signup-email", "signup-code", "signup-authenticator"},
    "first_order_placed": VIEWS,
}
STAGES = ("sign-up accepted", "email code verified", "authenticator enrolled", "account opened",
          "test money claimed", "first order", "first fill")
JOURNAL_STAGES = dict(zip(("account_opened", "faucet_credit", "order_accepted", "fill"), STAGES[3:]))
DIMENSIONS = ("page", "client", "distinct", "referrer", "utm_source", "ref", "events", "funnel", "stops", "coverage", "ours")
ACCESS = Path("/opt/fbx/caddy/config/front-access.log")
DATABASE = ACCESS.with_name("visitors.sqlite")
OURS_FILE = Path(os.environ.get("FBX_OURS_NETWORKS", "/opt/fbx/ours-networks"))
SPLIT = "machine-split"


def agent_family(agent):
    for name, pattern in FAMILIES:
        if pattern.search(agent):
            return name
    if not agent.strip():
        return "none"
    return "known-bot" if BOT.search(agent) else "browser" if agent.startswith("Mozilla/") else "other"


class OursNetworks:
    def __init__(self, path):
        self.path = Path(path)
        self.stamp = False
        self.nets = OURS

    def listed(self):
        try:
            info = self.path.stat()
            stamp = (info.st_mtime_ns, info.st_size)
        except OSError:
            stamp = None
        if stamp != self.stamp:
            self.stamp = stamp
            nets = list(OURS)
            try:
                lines = self.path.read_text().splitlines() if stamp else ()
            except (OSError, ValueError):
                lines = ()
            for line in lines:
                if line.strip() and not line.startswith("#"):
                    try:
                        nets.append(ipaddress.ip_network(line.strip()))
                    except ValueError:
                        pass
            self.nets = tuple(nets)
        return self.nets

    def __contains__(self, address):
        return any(address.version == net.version and address in net for net in self.listed())


def utc_day(epoch):
    return dt.datetime.fromtimestamp(epoch, dt.timezone.utc).date().isoformat()


def referrer_host(referrer):
    if not referrer:
        return "(none)"
    try:
        parsed = urlsplit(referrer)
        host = (parsed.hostname or "").rstrip(".")
    except ValueError:
        return "(other)"
    if parsed.scheme not in {"http", "https"} or parsed.username is not None:
        return "(other)"
    return host if len(host) <= 253 and HOST.fullmatch(host) else "(other)"


def campaign(query):
    try:
        args = parse_qs(query, keep_blank_values=True, max_num_fields=64)
    except ValueError:
        return
    for key in ("utm_source", "ref"):
        if key in args:
            word = args[key][0].lower()
            yield key, word if len(args[key]) == 1 and WORD.fullmatch(word) else "(other)"


class Counts:
    def __init__(self, path, now, ours=None):
        self.ours = OursNetworks(OURS_FILE if ours is None else ours)
        self.db = sqlite3.connect(path)
        self.db.execute("PRAGMA journal_mode=WAL")
        self.db.execute("PRAGMA synchronous=NORMAL")
        self.db.execute("PRAGMA secure_delete=ON")
        self.db.execute("""CREATE TABLE IF NOT EXISTS counts (
            hour INTEGER NOT NULL, dimension TEXT NOT NULL, label TEXT NOT NULL, n INTEGER NOT NULL,
            PRIMARY KEY (hour, dimension, label)
        ) WITHOUT ROWID""")
        self.day = None
        self.hour = None
        self.tick(now)

    def add(self, hour, dimension, label, n=1):
        self.db.execute("""INSERT INTO counts VALUES (?, ?, ?, ?)
            ON CONFLICT (hour, dimension, label) DO UPDATE SET n = n + excluded.n""",
                        (hour, dimension, label, n))

    def tick(self, now):
        day = now // DAY * DAY
        hour = now // HOUR * HOUR
        if hour == self.hour:
            return
        restart = False
        if day != self.day:
            self.salt = secrets.token_bytes(32)
            self.last = {}
            self.labels = defaultdict(set)
            restart = self.db.execute("""SELECT 1 FROM counts
                WHERE hour >= ? AND hour < ? AND dimension = 'coverage' LIMIT 1""", (day, day + DAY)).fetchone() is not None
            for dimension, label in self.db.execute("""SELECT DISTINCT dimension, label FROM counts
                    WHERE hour >= ? AND hour < ? AND dimension IN ('referrer', 'utm_source', 'ref')
                    AND label NOT IN ('(none)', '(other)')""", (day, day + DAY)):
                self.labels[dimension].add(label)
        with self.db:
            self.db.execute("INSERT OR IGNORE INTO counts VALUES (?, 'coverage', 'counter-hours', 1)", (hour,))
            self.db.execute("INSERT OR IGNORE INTO counts VALUES (?, ?, 'ours-file', 1)", (hour, SPLIT))
            if restart:
                self.add(hour, "coverage", "counter-restarts")
        self.prune(now)
        if day != self.day:
            self.db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        self.day, self.hour = day, hour

    def prune(self, now):
        with self.db:
            self.db.execute("DELETE FROM counts WHERE hour < ?", (now // HOUR * HOUR - RETENTION + HOUR,))

    def observe(self, now, target, address, agent, referrer):
        try:
            url = urlsplit(target)
            address = ipaddress.ip_address(address)
        except ValueError:
            return
        page = PAGES.get(url.path)
        machine = MACHINE.get(url.path)
        if page is None and machine is None:
            return
        self.tick(now)
        if machine is not None:
            with self.db:
                if address in self.ours:
                    self.add(self.hour, "machine-ours", machine)
                else:
                    self.add(self.hour, "machine", f"{machine} {agent_family(agent)}")
            return
        if address in self.ours:
            with self.db:
                self.add(self.hour, "ours", "page views")
            return
        client = "known-bot" if BOT.search(agent) else "browser"
        token = hashlib.blake2b(bytes([address.version]) + address.packed + agent.encode(),
                                key=self.salt, digest_size=16).digest()
        hour = self.hour
        previous = self.last.get(token)
        remember = previous is not None or len(self.last) < MAX_VISITORS
        seen, front = previous or (None, None)
        with self.db:
            self.add(hour, "page", page)
            self.add(hour, "client", client)
            for dimension, label in (("referrer", referrer_host(referrer)), *campaign(url.query)):
                labels = self.labels[dimension]
                if label not in {"(none)", "(other)"}:
                    if label in labels or len(labels) < MAX_LABELS:
                        labels.add(label)
                    else:
                        label = "(other)"
                self.add(hour, dimension, label)
            if remember:
                self.move(hour, seen, "distinct", client)
                if page == "/" and client == "browser":
                    self.move(hour, front, "funnel", "front page seen")
                    front = hour
            else:
                self.add(hour, "coverage", "uncounted-visitor-views")
        if remember:
            self.last[token] = (hour, front)

    def move(self, hour, previous, dimension, label):
        if previous != hour:
            if previous is not None:
                self.add(previous, dimension, label, -1)
                self.db.execute("DELETE FROM counts WHERE hour = ? AND dimension = ? AND label = ? AND n = 0",
                                (previous, dimension, label))
            self.add(hour, dimension, label)


class VisitorRequest(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_GET(self):
        self.server.counts.observe(int(time.time()), self.path, self.headers.get("X-Fbx-Address", ""),
                                   self.headers.get("X-Fbx-Agent", ""), self.headers.get("X-Fbx-Referrer", ""))
        self.send_response(204)
        self.end_headers()


class VisitorServer(socketserver.UnixStreamServer):
    request_queue_size = 64

    def get_request(self):
        conn, addr = super().get_request()
        conn.settimeout(1)
        return conn, addr

    def handle_error(self, _request, _address):
        print("visitor counter: the local request failed", file=sys.stderr)

    def service_actions(self):
        self.counts.tick(int(time.time()))


def serve(sock, db):
    sock.unlink(missing_ok=True)
    with VisitorServer(str(sock), VisitorRequest) as server:
        server.counts = Counts(db, int(time.time()))
        server.serve_forever()


def access_rows(path, start, end):
    for file in (path, *path.parent.glob(path.name + ".[0-9]*")):
        try:
            stream = file.open()
        except FileNotFoundError:
            continue
        with stream:
            for line in stream:
                try:
                    row = json.loads(line)
                except ValueError:
                    continue
                if isinstance(row, dict) and isinstance(row.get("ts"), (int, float)) and start <= row["ts"] < end:
                    yield row


def front_fives(path, start, end):
    return sum(isinstance(row.get("status"), int) and 500 <= row["status"] <= 599
               for row in access_rows(path, start, end))


def machine_rows(database, start, end):
    db = sqlite3.connect(database.resolve().as_uri() + "?mode=ro", uri=True)
    try:
        found = Counter()
        for hour, dimension, label, n in db.execute(
                "SELECT hour, dimension, label, n FROM counts WHERE hour >= ? AND hour < ? AND n > 0 AND dimension LIKE 'machine%' AND dimension != ?",
                (start, end, SPLIT)):
            if dimension == "machine-ours":
                found[(utc_day(hour), label, "(ours)")] += n
            else:
                path, family = label.split(" ", 1)
                found[(utc_day(hour), path, family)] += n
    finally:
        db.close()
    return sorted((*key, n) for key, n in found.items())


def split_from(database):
    db = sqlite3.connect(database.resolve().as_uri() + "?mode=ro", uri=True)
    try:
        return db.execute("SELECT min(hour) FROM counts WHERE dimension = ?", (SPLIT,)).fetchone()[0]
    finally:
        db.close()


def split_line(database):
    hour = split_from(database)
    if hour is None:
        return "ours networks file: not applied by any counted hour yet; only private and loopback addresses are ours"
    return (f"ours split counted from {dt.datetime.fromtimestamp(hour, dt.timezone.utc):%Y-%m-%d %H:%M} UTC "
            "(the ours-networks file, private and loopback addresses); earlier hours treated only private and loopback addresses as ours")


def rows(work, name):
    return (line.split("|") for line in (work / name).read_text().splitlines() if line)


def cohort(days, work):
    started = {identity: when[:10] for identity, when in rows(work, "started")}
    stages = {identity: {STAGES[0]} for identity in started}
    for source, stage in (("verified", STAGES[1]), ("totp", STAGES[2])):
        for identity, _ in rows(work, source):
            if identity in stages:
                stages[identity].add(stage)
    accounts = dict(rows(work, "accounts"))
    for kind, account, _ in rows(work, "journal"):
        identity = accounts.get(account)
        if identity in stages and kind in JOURNAL_STAGES:
            stages[identity].add(JOURNAL_STAGES[kind])
    for identity, reached in stages.items():
        day = days.get(started[identity])
        if day is not None:
            day["funnel"].update(reached)
            last = max(i for i, stage in enumerate(STAGES) if stage in reached)
            if last < len(STAGES) - 1:
                day["stops"][STAGES[last]] += 1


def report(database, access, work, start, end):
    days = {utc_day(hour): {dimension: Counter() for dimension in DIMENSIONS}
            for hour in range(start, end, HOUR)}
    db = sqlite3.connect(database.resolve().as_uri() + "?mode=ro", uri=True)
    try:
        for hour, dimension, label, n in db.execute(
                "SELECT hour, dimension, label, n FROM counts WHERE hour >= ? AND hour < ? AND n > 0 AND dimension NOT LIKE 'machine%'",
                (start, end)):
            days[utc_day(hour)][dimension][label] += n
    finally:
        db.close()
    for row in access_rows(access, start, end):
        day = days[utc_day(row["ts"])]
        if row.get("counter_unavailable"):
            day["coverage"]["counter-unavailable-views"] += 1
    for day, event, view, n in rows(work, "visitor-events"):
        if day in days and view in EVENT_VIEWS.get(event, ()):
            days[day]["events"][f"{event}/{view}"] += int(n)
            if event == "sign_up_opened":
                days[day]["funnel"]["Create an account opened"] += int(n)
            if event == "sign_up_left":
                days[day]["stops"][view.removeprefix("signup-")] += int(n)
    cohort(days, work)
    total = {dimension: Counter() for dimension in DIMENSIONS}
    for day in days.values():
        for dimension in DIMENSIONS:
            total[dimension].update(day[dimension])
    return {"days": days, "total": total, "split": split_line(database)}


def show(data):
    days = {**data["days"], "total": data["total"]}
    for dimension in ("page", "client", "distinct", "referrer", "utm_source", "ref", "events", "coverage", "ours"):
        print(f"\nours excluded from every count above (UTC):" if dimension == "ours" else f"\n{dimension} (UTC):")
        for date, counts in days.items():
            values = ", ".join(f"{label} {n}" for label, n in sorted(counts[dimension].items()))
            print(f"  {date}  {values or 'none'}")
    labels = ("front page seen", "Create an account opened", *STAGES)
    print("\nFunnel by UTC day (visitors and actions above sign-up accepted, identity cohorts thereafter)")
    print(f"{'stage':<27}  {'measure':<12} " + " ".join(f"{day:>10}" for day in days))
    for i, label in enumerate(labels):
        print(f"{label:<27}  {'reached':<12} " + " ".join(f"{day['funnel'][label]:>10}" for day in days.values()))
        if i < 2:
            following = labels[i + 1]
            print(f"{'':27}  {'gap to next':<12} " + " ".join(
                f"{day['funnel'][label] - day['funnel'][following]:>10}" for day in days.values()))
        elif label in STAGES[:-1]:
            print(f"{'':27}  {'stopped':<12} " + " ".join(f"{day['stops'][label]:>10}" for day in days.values()))
    for step in ("email", "code", "authenticator"):
        print(f"{step:<27}  {'left form':<12} " + " ".join(f"{day['stops'][step]:>10}" for day in days.values()))
    print(data["split"])
    print("Distinct totals sum UTC days. A counter restart within a day can count returning visitors again.")


def keep_day(path, day, line):
    payload = json.loads(line)
    if payload.get("day") != day or any(not isinstance(payload.get(key), dict) for key in DIMENSIONS if key != "ours"):
        raise ValueError("the host did not give the requested daily report")
    fd = os.open(path, os.O_RDWR | os.O_APPEND | os.O_CREAT, 0o600)
    with os.fdopen(fd, "a+") as record:
        fcntl.flock(record, fcntl.LOCK_EX)
        record.seek(0)
        if not any(json.loads(saved).get("day") == day for saved in record):
            record.write(line.rstrip("\n") + "\n")


def main():
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    server = commands.add_parser("serve")
    server.add_argument("--socket", type=Path, default=ACCESS.with_name("visitors.sock"))
    server.add_argument("--database", type=Path, default=DATABASE)
    run = commands.add_parser("report")
    run.add_argument("start", type=int)
    run.add_argument("end", type=int)
    run.add_argument("work", type=Path)
    run.add_argument("--day")
    run.add_argument("--database", type=Path, default=DATABASE)
    run.add_argument("--access", type=Path, default=ACCESS)
    files = commands.add_parser("machine")
    files.add_argument("start", type=int)
    files.add_argument("end", type=int)
    files.add_argument("--database", type=Path, default=DATABASE)
    fives = commands.add_parser("front-fives")
    fives.add_argument("hours", type=int)
    fives.add_argument("--access", type=Path, default=ACCESS)
    keep = commands.add_parser("keep-day")
    keep.add_argument("record", type=Path)
    keep.add_argument("day")
    args = parser.parse_args()
    os.umask(0o077)
    try:
        if args.command == "serve":
            serve(args.socket, args.database)
        elif args.command == "front-fives":
            now = int(time.time())
            print(front_fives(args.access, now - args.hours * HOUR, now + 1))
        elif args.command == "machine":
            for day, path, family, n in machine_rows(args.database, args.start, args.end):
                print(f"{day}|{path}|{family}|{n}")
            print(f"split|{split_from(args.database) or ''}")
        elif args.command == "keep-day":
            keep_day(args.record, args.day, sys.stdin.readline())
        else:
            data = report(args.database, args.access, args.work, args.start, args.end)
            if args.day:
                print(json.dumps({"day": args.day, **data["days"][args.day]}, sort_keys=True))
            else:
                show(data)
    except (OSError, ValueError, sqlite3.Error, KeyError):
        sys.exit("visitor counter: the requested data or local service is unavailable")


if __name__ == "__main__":
    main()
