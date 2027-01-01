import argparse
import gzip
import hashlib
import json
import os
import re
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

sys.dont_write_bytecode = True
KIND = "fbx-journal-dump"
FORMAT = 1
RATE_DEFAULT = "4M"
RATE_MIN = 64 * 1024
RATE_MAX = 64 * 1024 * 1024
HEALTH_EVERY_S = 15
HEALTH_TIMEOUT_S = 10
PROGRESS_EVERY_S = 30
LOCK_TIMEOUT = "2s"
ISOLATION = "repeatable read"
COLUMNS = ("seq", "generation", "line", "hash", "epoch")
COPY_AS = "journal-rows-from-0.copy"
DUMPS = ("identity.dump", "kratos.dump", "journal-except-journal-rows.dump")
BEGIN = b"FBX-DUMP-BEGIN\t"
END = b"FBX-DUMP-END"
ESCAPES = {"b": "\b", "f": "\f", "n": "\n", "r": "\r", "t": "\t", "v": "\v", "\\": "\\"}
ESCAPE = re.compile(r"\\(.)", re.S)


class Refused(Exception):
    pass


def parse_rate(text):
    m = re.fullmatch(r"([1-9][0-9]*)([KM]?)", text or "")
    if not m:
        raise Refused(f"--rate {text!r} is bytes a second, a whole number with an optional K or M (binary)")
    n = int(m.group(1)) * {"": 1, "K": 1024, "M": 1024 * 1024}[m.group(2)]
    if not RATE_MIN <= n <= RATE_MAX:
        raise Refused(f"--rate {text} is {n} bytes a second; it must be from 64K to 64M")
    return n


def shown(n):
    return f"{n / 1024 / 1024:.1f} MiB" if n >= 1024 * 1024 else f"{n / 1024:.0f} KiB"


def unescape(field):
    return ESCAPE.sub(lambda m: ESCAPES.get(m.group(1), m.group(1)), field)


def hash_hex(field):
    return field[3:] if field.startswith("\\\\x") else field[2:] if field.startswith("\\x") else field


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


class Chain:
    def __init__(self):
        self.rows, self.first, self.last, self.last_hash = 0, None, None, None

    def feed(self, raw):
        if not raw.endswith(b"\n"):
            raise Refused(f"the copy ends inside a row after row {self.last}: it was cut")
        parts = raw[:-1].decode("utf-8").split("\t")
        if len(parts) != len(COLUMNS):
            raise Refused(f"the row after {self.last} has {len(parts)} columns, not {len(COLUMNS)} ({', '.join(COLUMNS)})")
        if not parts[0].isdigit():
            raise Refused(f"the row after {self.last} has no seq")
        seq, line, got = int(parts[0]), unescape(parts[2]), hash_hex(parts[3])
        if self.last is not None and seq != self.last + 1:
            raise Refused(f"the chain breaks at row {seq}: the row before is {self.last} (a gap)")
        want = hashlib.sha256(line.encode("utf-8")).hexdigest()
        if got != want:
            raise Refused(f"the chain breaks at row {seq}: its hash is {got}, the SHA-256 of its line is {want}")
        try:
            prev = json.loads(line).get("prev")
        except (ValueError, AttributeError) as e:
            raise Refused(f"the chain breaks at row {seq}: its line is not a JSON object ({e})") from e
        if self.last_hash is not None and prev is not None and str(prev) != self.last_hash:
            raise Refused(f"the chain breaks at row {seq}: it links to {prev}, the row before has hash {self.last_hash}")
        if self.first is None:
            self.first = seq
        self.rows, self.last, self.last_hash = self.rows + 1, seq, got


class Pace:
    def __init__(self, rate):
        self.rate, self.sent, self.t0 = rate, 0, time.monotonic()

    def wait(self, n):
        self.sent += n
        ahead = self.sent / self.rate - (time.monotonic() - self.t0)
        if ahead > 0:
            time.sleep(ahead)

    def speed(self):
        spent = time.monotonic() - self.t0
        return self.sent / spent if spent > 0 else 0.0


def say(*a):
    print(f"[{time.strftime('%H:%M:%S', time.gmtime())}Z]", *a, file=sys.stderr, flush=True)


def live(url):
    try:
        with urllib.request.urlopen(urllib.request.Request(url, headers={"Accept": "application/json"}), timeout=HEALTH_TIMEOUT_S) as r:
            return r.status == 200, f"answered {r.status}"
    except urllib.error.HTTPError as e:
        return False, f"answered {e.code}"
    except (OSError, ValueError) as e:
        return False, f"gave no answer ({type(e).__name__})"


class Health(threading.Thread):
    def __init__(self, url, parts):
        super().__init__(daemon=True)
        self.url, self.parts = url, parts

    def run(self):
        while True:
            time.sleep(HEALTH_EVERY_S)
            ok, why = live(self.url)
            if not ok:
                for p in self.parts:
                    remove(p)
                say(f"FAIL: the exchange's health route {self.url} {why}; the dump stopped at once and its partial files were removed. "
                    "Nothing was written on the host; run it again when the exchange answers")
                os._exit(4)


def remove(path):
    try:
        os.unlink(path)
    except FileNotFoundError:
        pass


def receive_file(out, rate, health, what, stream):
    Health(health, [out]).start()
    pace, h, t_say = Pace(rate), hashlib.sha256(), time.monotonic()
    with open(out, "xb") as f:
        for block in iter(lambda: stream.read(1 << 16), b""):
            f.write(block)
            h.update(block)
            pace.wait(len(block))
            if time.monotonic() - t_say >= PROGRESS_EVERY_S:
                say(f"{what}: {shown(pace.sent)} received, {shown(pace.speed())}/s")
                t_say = time.monotonic()
    if pace.sent == 0:
        raise Refused(f"the host sent nothing for {what}")
    say(f"{what}: {pace.sent} bytes received, sha256 {h.hexdigest()}")


def header_of(line):
    parts = line.rstrip(b"\n").decode("utf-8").split("\t")
    if len(parts) != 9 or not parts[1].isdigit() or not parts[2].isdigit():
        raise Refused(f"the FBX-DUMP-BEGIN line has {len(parts)} fields, not 9")
    facts = dict(zip(("first_seq", "last_seq", "head_hash", "isolation", "read_only", "lock_timeout", "statement_timeout", "snapshot_at"), parts[1:]))
    facts["first_seq"], facts["last_seq"] = int(facts["first_seq"]), int(facts["last_seq"])
    if facts["isolation"] != ISOLATION or facts["read_only"] != "on":
        raise Refused(f"the copy's transaction is {facts['isolation']}, read only {facts['read_only']}; it must be {ISOLATION}, read only on")
    if facts["lock_timeout"] != LOCK_TIMEOUT:
        raise Refused(f"the copy's lock_timeout is {facts['lock_timeout']}, not {LOCK_TIMEOUT}")
    return facts


def receive_rows(out, facts_out, rate, health, stream):
    Health(health, [out, facts_out]).start()
    first = stream.readline()
    if not first.startswith(BEGIN):
        raise Refused("the host sent no FBX-DUMP-BEGIN line: the copy did not start" + (" (it sent something else)" if first else ""))
    facts = header_of(first)
    say(f"copy started in one {facts['isolation']}, read-only transaction (lock_timeout {facts['lock_timeout']}, statement_timeout "
        f"{facts['statement_timeout']}), snapshot {facts['snapshot_at']}: rows {facts['first_seq']} to {facts['last_seq']}")
    pace, chain, h, ended, t_say = Pace(rate), Chain(), hashlib.sha256(), False, time.monotonic()
    with open(out, "xb") as raw, gzip.GzipFile(filename="", mode="wb", fileobj=raw, compresslevel=6, mtime=0) as gz:
        for line in stream:
            if line.startswith(END):
                ended = True
                break
            chain.feed(line)
            gz.write(line)
            h.update(line)
            pace.wait(len(line))
            if time.monotonic() - t_say >= PROGRESS_EVERY_S:
                say(f"rows: up to {chain.last} of {facts['last_seq']}, {shown(pace.sent)} of copy, {shown(pace.speed())}/s, health ok")
                t_say = time.monotonic()
    if not ended:
        raise Refused(f"the stream ended after row {chain.last} before FBX-DUMP-END: the copy did not finish (cancelled, timed out or the connection ended)")
    if stream.read().strip():
        raise Refused("the host sent more after FBX-DUMP-END")
    if chain.rows == 0 or chain.first != facts["first_seq"] or chain.last != facts["last_seq"] or chain.last_hash != facts["head_hash"]:
        raise Refused(f"the copy holds rows {chain.first} to {chain.last} ending in hash {chain.last_hash}; the same transaction said rows "
                      f"{facts['first_seq']} to {facts['last_seq']} ending in {facts['head_hash']}")
    facts.update(rows=chain.rows, copy_bytes=pace.sent, copy_sha256=h.hexdigest())
    with open(facts_out, "x") as f:
        json.dump(facts, f, sort_keys=True)
    say(f"rows: {chain.rows} rows, {pace.sent} bytes of copy, chain verified from row {chain.first} to {chain.last}, head hash {chain.last_hash}")


def names(out):
    out = Path(out)
    if not out.name.endswith(".copy.gz") or out.name == ".copy.gz":
        raise Refused(f"{out} must be <name>.copy.gz")
    base = out.name[:-len(".copy.gz")]
    return {"copy": out, "manifest": out.with_name(base + ".manifest.json"), "facts": out.with_name(base + ".facts.part"),
            **{d: out.with_name(f"{base}.{d}") for d in DUMPS}}


def finish(out, rate):
    n = names(out)
    facts = json.loads(Path(n["facts"]).read_text())
    parts = [Path(str(n[k]) + ".part") for k in ("copy", *DUMPS)]
    for p in parts:
        if not p.is_file():
            raise Refused(f"{p} is missing")
    files = {}
    for d in DUMPS:
        part = Path(str(n[d]) + ".part")
        files[d] = {"name": n[d].name, "bytes": part.stat().st_size, "sha256": sha256_file(part)}
    copy_part = Path(str(n["copy"]) + ".part")
    copy = {"name": n["copy"].name, "as": COPY_AS, "columns": list(COLUMNS), "compression": "gzip", "bytes": copy_part.stat().st_size,
            "sha256": sha256_file(copy_part), "copy_bytes": facts["copy_bytes"], "copy_sha256": facts["copy_sha256"]}
    manifest = {"kind": KIND, "format": FORMAT, "made_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "rate_bytes_per_s": rate,
                "copy": copy, "files": files, **{k: facts[k] for k in ("rows", "first_seq", "last_seq", "head_hash", "snapshot_at", "isolation",
                                                                        "read_only", "lock_timeout", "statement_timeout")}}
    for d in DUMPS:
        os.replace(str(n[d]) + ".part", n[d])
    os.replace(copy_part, n["copy"])
    tmp = Path(str(n["manifest"]) + ".part")
    tmp.write_text(json.dumps(manifest, sort_keys=True, indent=1) + "\n")
    os.replace(tmp, n["manifest"])
    os.unlink(n["facts"])
    print(f"journal dump done: {n['copy']} ({copy['bytes']} bytes, sha256 {copy['sha256']}), rows {manifest['first_seq']} to {manifest['last_seq']}, "
          f"head hash {manifest['head_hash']}; manifest {n['manifest']}", flush=True)
    return manifest


def checked(path, want_bytes, want_sha, what):
    size = Path(path).stat().st_size
    if size != want_bytes:
        raise Refused(f"checksum differs: {path} holds {size} bytes, the manifest {want_bytes} ({what})")
    got = sha256_file(path)
    if got != want_sha:
        raise Refused(f"checksum differs: manifest {want_sha}, file {got} ({path})")


def verify(copy_path, manifest_path=None):
    n = names(copy_path)
    manifest_path = Path(manifest_path) if manifest_path else n["manifest"]
    try:
        manifest = json.loads(manifest_path.read_text())
    except (OSError, ValueError) as e:
        raise Refused(f"{manifest_path} cannot be read: {e}; a dump is checked against its manifest first") from e
    if not isinstance(manifest, dict) or manifest.get("kind") != KIND or manifest.get("format") != FORMAT:
        raise Refused(f"{manifest_path} is not a {KIND} manifest of format {FORMAT}")
    copy = manifest.get("copy") or {}
    if copy.get("name") != Path(copy_path).name or copy.get("compression") != "gzip" or copy.get("columns") != list(COLUMNS):
        raise Refused(f"{manifest_path} names {copy.get('name')!r} ({copy.get('compression')!r}, {copy.get('columns')}), not {Path(copy_path).name} (gzip, {list(COLUMNS)})")
    checked(copy_path, copy.get("bytes"), copy.get("sha256"), "the compressed copy")
    files = manifest.get("files") or {}
    for d in DUMPS:
        f = files.get(d)
        if not isinstance(f, dict) or not isinstance(f.get("name"), str) or "/" in f["name"]:
            raise Refused(f"{manifest_path} lists no {d}")
        path = manifest_path.with_name(f["name"])
        if not path.is_file():
            raise Refused(f"{path} is missing; the manifest lists it as {d}")
        checked(path, f.get("bytes"), f.get("sha256"), d)
    return manifest, manifest_path


def expand(copy_path, manifest, dest):
    chain, h, n = Chain(), hashlib.sha256(), 0
    try:
        with gzip.open(copy_path, "rb") as src, open(dest, "xb") as out:
            for line in src:
                chain.feed(line)
                out.write(line)
                h.update(line)
                n += len(line)
    except (EOFError, gzip.BadGzipFile, UnicodeDecodeError) as e:
        raise Refused(f"{copy_path} cannot be read as a gzipped copy: {e}") from e
    copy = manifest["copy"]
    if n != copy.get("copy_bytes") or h.hexdigest() != copy.get("copy_sha256"):
        raise Refused(f"checksum differs: the copy inside {copy_path} is {n} bytes, sha256 {h.hexdigest()}; the manifest says {copy.get('copy_bytes')}, {copy.get('copy_sha256')}")
    if chain.first != 1:
        raise Refused(f"the dump begins at row {chain.first}, not row 1: it does not hold the journal from row 1")
    got = {"rows": chain.rows, "first_seq": chain.first, "last_seq": chain.last, "head_hash": chain.last_hash}
    want = {k: manifest.get(k) for k in got}
    if got != want:
        raise Refused(f"the copy holds {got}; the manifest says {want}")
    return got


def main(argv=None):
    p = argparse.ArgumentParser()
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("rate")
    r.add_argument("text")
    h = sub.add_parser("health")
    h.add_argument("--url", required=True)
    f = sub.add_parser("receive-file")
    rows = sub.add_parser("receive-rows")
    for q in (f, rows):
        q.add_argument("--out", required=True)
        q.add_argument("--rate", type=int, required=True)
        q.add_argument("--health", required=True)
    f.add_argument("--what", required=True)
    rows.add_argument("--facts", required=True)
    d = sub.add_parser("finish")
    d.add_argument("--out", required=True)
    d.add_argument("--rate", type=int, required=True)
    v = sub.add_parser("verify")
    v.add_argument("copy")
    v.add_argument("--manifest")
    args = p.parse_args(argv)
    try:
        if args.command == "rate":
            print(parse_rate(args.text))
        elif args.command == "health":
            ok, why = live(args.url)
            if not ok:
                raise Refused(f"the exchange's health route {args.url} {why}; the dump does not start")
            say(f"health route {args.url} {why}")
        elif args.command == "receive-file":
            receive_file(args.out, args.rate, args.health, args.what, sys.stdin.buffer)
        elif args.command == "receive-rows":
            receive_rows(args.out, args.facts, args.rate, args.health, sys.stdin.buffer)
        elif args.command == "finish":
            finish(args.out, args.rate)
        else:
            manifest, _ = verify(args.copy, args.manifest)
            print(f"checksums verified: {args.copy} and {', '.join(DUMPS)}; rows {manifest['first_seq']} to {manifest['last_seq']}")
    except Refused as e:
        print(f"FAIL: {e}", file=sys.stderr, flush=True)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
