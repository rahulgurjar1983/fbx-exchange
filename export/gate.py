import base64
import hashlib
import ipaddress
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
BIP39_SHA256 = "2f5eed53a4727b4bf8880d8f3f199efc90e58503646d9ff8eff3a2ed3b24dbda"
EXAMPLE_DOMAINS = re.compile(r"(^|\.)(example\.(com|org|net)|[a-z0-9-]+\.(test|example|invalid|localhost)|test|example|invalid|localhost)$")
HEX64 = re.compile(r"(?<![0-9a-fA-F])[0-9a-fA-F]{64}(?![0-9a-fA-F])")
KEY_WORD = re.compile(r"key|secret|seed|priv|signing|mnemonic|passphrase|password|token", re.I)
KEY_VALUE = re.compile(r"[\w-]{0,40}\\?[\"']?\s{0,3}(?::\s{0,3}&?'?[\w\[\]; ]{1,20}?\s{0,3}=|:|=>|=)\s{0,3}(\[[^\]]{0,400}\]?|\\?[\"']?(?:0x)?[0-9a-fA-F]{64}(?![0-9a-fA-F]))")
KEY_BLOCK = re.compile(r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----")
EXTENDED = re.compile(r"(?<![1-9A-HJ-NP-Za-km-z])[xtyzuv]prv[1-9A-HJ-NP-Za-km-z]{100,112}")
WIF = re.compile(r"(?<![1-9A-HJ-NP-Za-km-z])[5KLc9][1-9A-HJ-NP-Za-km-z]{50,51}(?![1-9A-HJ-NP-Za-km-z])")
URL = re.compile(r"\b([a-z][a-z0-9+.-]*)://(?:[^\s/@\"'`<>]*@)?(\[[0-9a-fA-F:.]+\]|[^\s/:\"'`<>)\]\\?#,;]+)", re.I)
BARE_HOST = re.compile(r"(?<![\w.$@/-])((?:[a-z0-9-]+\.)+(?:com|org|io|dev|cloud|ai))\b(?![.(\w-])", re.I)
EMAIL = re.compile(r"(?<![\w.%+-])([A-Za-z0-9._%+-]+)@([A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,})\b")
ARN = re.compile(r"arn:aws[a-z-]*:[^\s\"'`<>\\),;]*")
BUCKETS = [
    re.compile(r"s3://([^\s/\"'`<>)]+)"),
    re.compile(r"\"[Bb]ucket\"\s*:\s*\"([^\"]+)\""),
    re.compile(r"<Bucket>([^<]+)</Bucket>"),
    re.compile(r"--bucket[ =]\"?([^\s\"']+)"),
    re.compile(r"\bbucket\(\s*\"([^\"]+)\"\s*\)"),
]
IPV4 = re.compile(r"(?<![\w.=:])(\d{1,3}(?:\.\d{1,3}){3})(?![\w]|\.\d)")
IPV6 = re.compile(r"(?<![\w:.])((?:[0-9a-fA-F]{0,4}:){2,7}(?:\d{1,3}(?:\.\d{1,3}){3}|[0-9a-fA-F]{1,4})?)(?![\w:.])")
DOC_NETS = [ipaddress.ip_network(n) for n in ("127.0.0.0/8", "0.0.0.0/32", "192.0.2.0/24", "198.51.100.0/24", "203.0.113.0/24", "::1/128", "::/128", "2001:db8::/32")]
NEVER = {"SETTINGS.md"}
BASE58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"


def die(message):
    sys.exit(f"FAIL {message}")


def lines_of(name):
    path = HERE / name
    if not path.is_file():
        die(f"export/{name} is missing; the gate reads it")
    return [line for line in path.read_text().splitlines() if line.strip()]


def table(name, columns):
    rows = []
    for n, line in enumerate(lines_of(name), 1):
        cells = line.split("\t")
        if len(cells) != columns or not all(c.strip() for c in cells):
            die(f"export/{name}:{n} needs {columns} tab-separated non-empty columns")
        rows.append(cells)
    return rows


def fingerprint(kind, value):
    return hashlib.sha256(f"{kind}\0{value}".encode()).hexdigest()[:12]


def account_patterns(number):
    if not re.fullmatch(r"\d{12}", number):
        die("export/private-patterns.txt: an account is twelve digits")
    spaced = re.compile(r"[\s._-]?".join(number))
    encoded = {number.encode().hex(), format(int(number), "x")}
    for shift in range(3):
        b64 = base64.b64encode(b"\0" * shift + number.encode()).decode()
        encoded.add(b64[4:-4] if shift else b64[:-4])
    return [spaced] + [re.compile(re.escape(e), re.I) for e in sorted(encoded) if len(e) >= 8]


def base58check(text):
    n = 0
    for ch in text:
        n = n * 58 + BASE58.index(ch)
    raw = n.to_bytes((n.bit_length() + 7) // 8, "big")
    if len(raw) < 5:
        return False
    body, check = raw[:-4], raw[-4:]
    return hashlib.sha256(hashlib.sha256(body).digest()).digest()[:4] == check


def mnemonic_hits(line, words):
    found, run = [], []
    for m in re.finditer(r"[A-Za-z]+", line):
        token = m.group(0).lower()
        gap = line[run[-1][1]:m.start()] if run else " "
        if token in words and gap.strip() == "" and len(gap) <= 2:
            run.append((m.start(), m.end()))
        else:
            if len(run) >= 12:
                found.append(line[run[0][0]:run[-1][1]])
            run = [(m.start(), m.end())] if token in words else []
    if len(run) >= 12:
        found.append(line[run[0][0]:run[-1][1]])
    return found


def host_allowed(host, hosts):
    h = host.lower().rstrip(".")
    if not h or any(c in h for c in "{}$%<>*()|") or "." not in h:
        return True
    if h in hosts or EXAMPLE_DOMAINS.search(h):
        return True
    try:
        ipaddress.ip_address(h.strip("[]"))
        return True
    except ValueError:
        return False


def ip_allowed(text):
    try:
        addr = ipaddress.ip_address(text)
    except ValueError:
        return True
    if addr.version == 6 and addr.ipv4_mapped:
        addr = addr.ipv4_mapped
    return any(addr in net for net in DOC_NETS if net.version == addr.version)


def placeholder(value):
    return any(c in value for c in "{}$<>%")


def scan_line(rel, n, line, cfg, add, in_key_array=False):
    for kind, pattern in cfg["patterns"]:
        for m in pattern.finditer(line):
            add(rel, n, kind, m.group(0))
    for m in EMAIL.finditer(line):
        domain = m.group(2).lower()
        if not EXAMPLE_DOMAINS.search(domain) and m.group(0).lower() not in cfg["emails"] and not placeholder(m.group(1)):
            add(rel, n, "email", m.group(0))
    for m in URL.finditer(line):
        scheme, host = m.group(1).lower(), m.group(2)
        if scheme == "s3":
            continue
        if not host_allowed(host, cfg["hosts"]):
            add(rel, n, "host", host)
    for m in BARE_HOST.finditer(line):
        if not host_allowed(m.group(1), cfg["hosts"]):
            add(rel, n, "host", m.group(1))
    for m in ARN.finditer(line):
        if m.group(0) not in cfg["arns"]:
            add(rel, n, "arn", m.group(0))
    for pattern in BUCKETS:
        for m in pattern.finditer(line):
            name = m.group(1)
            if not placeholder(name) and name not in cfg["buckets"]:
                add(rel, n, "bucket", name)
    for m in IPV4.finditer(line):
        text = m.group(1)
        if all(int(o) <= 255 for o in text.split(".")) and not ip_allowed(text):
            add(rel, n, "ip", text)
    for m in IPV6.finditer(line):
        text = m.group(1)
        short = text.count(":") < 3 and not text.startswith("::") and max(len(g) for g in re.split(r"[:.]", text)) < 2
        if text.count(":") >= 2 and not short and re.search(r"[0-9]", text) and not ip_allowed(text):
            try:
                ipaddress.IPv6Address(text)
            except ValueError:
                continue
            add(rel, n, "ip", text)
    for m in KEY_BLOCK.finditer(line):
        add(rel, n, "key", m.group(0))
    for m in EXTENDED.finditer(line):
        add(rel, n, "key", m.group(0))
    for m in WIF.finditer(line):
        if base58check(m.group(0)):
            add(rel, n, "key", m.group(0))
    for phrase in mnemonic_hits(line, cfg["bip39"]):
        add(rel, n, "key", phrase)
    open_array = False
    if in_key_array:
        for h in HEX64.finditer(line.split("]")[0]):
            add(rel, n, "key", h.group(0))
        open_array = "]" not in line
    for w in KEY_WORD.finditer(line):
        m = KEY_VALUE.match(line, w.end())
        if m:
            for h in HEX64.finditer(m.group(1)):
                add(rel, n, "key", h.group(0))
            open_array = m.group(1).startswith("[") and "]" not in m.group(1)
    if "gitleaks:allow" in line:
        add(rel, n, "gitleaks", "gitleaks:allow")
    if rel.startswith(".github/"):
        if re.search(r"self-hosted", line, re.I):
            add(rel, n, "runner", "self-hosted")
        for m in re.finditer(r"\bsecrets\s*(?:\.\s*[A-Za-z_]\w*|\[)", line):
            add(rel, n, "secret-ref", m.group(0))
    for term in cfg["narrative"]:
        if term.search(line):
            add(rel, n, "narrative", line.strip(), fp=fingerprint("narrative", line.strip()))
            break
    return open_array


def gitleaks(out):
    with tempfile.TemporaryDirectory() as t:
        report = Path(t) / "report.json"
        ignore = Path(t) / "ignore"
        ignore.write_text("")
        env = {k: v for k, v in os.environ.items() if not k.startswith("GITLEAKS")}
        r = subprocess.run(["gitleaks", "dir", str(out), "--no-banner", "--redact=100", "-f", "json", "-r", str(report),
                            "--exit-code", "0", "--gitleaks-ignore-path", str(ignore), "--log-level", "error"],
                           capture_output=True, text=True, env=env)
        if r.returncode != 0 or not report.is_file():
            die(f"gitleaks did not run (exit {r.returncode}): {r.stderr[-500:]}")
        return json.loads(report.read_text() or "[]")


def config():
    patterns = []
    for kind, value in table("private-patterns.txt", 2):
        if kind == "account":
            patterns += [("account", p) for p in account_patterns(value)]
        elif kind in ("person", "home"):
            patterns.append((kind, re.compile(value, re.I)))
        else:
            die(f"export/private-patterns.txt: unknown kind {kind}")
    identifiers = {"host": set(), "arn": set(), "bucket": set(), "email": set()}
    for kind, value, _ in table("public-identifiers.txt", 3):
        if kind not in identifiers:
            die(f"export/public-identifiers.txt: unknown kind {kind}")
        identifiers[kind].add(value.lower() if kind in ("host", "email") else value)
    reviewed = {}
    for kind, fp, rel, _ in table("fixtures-reviewed.txt", 4):
        if kind not in ("gitleaks", "key", "ip"):
            die(f"export/fixtures-reviewed.txt: unknown kind {kind}")
        reviewed[(kind, fp, rel)] = False
    cleared = {(rel, fp): False for rel, fp, _ in table("narrative-cleared.txt", 3)}
    bip39 = HERE / "bip39-english.txt"
    if not bip39.is_file() or hashlib.sha256(bip39.read_bytes()).hexdigest() != BIP39_SHA256:
        die("export/bip39-english.txt is missing or is not the BIP-39 English list")
    overlay = HERE / "overlay"
    overlay_files = {str(p.relative_to(overlay)) for p in overlay.rglob("*") if (p.is_file() or p.is_symlink()) and p.name != ".gitkeep" and str(p.relative_to(overlay)) not in NEVER} if overlay.is_dir() else set()
    return {
        "patterns": patterns,
        "hosts": identifiers["host"], "arns": identifiers["arn"], "buckets": identifiers["bucket"], "emails": identifiers["email"],
        "reviewed": reviewed, "cleared": cleared,
        "narrative": [re.compile(t, re.I) for t in lines_of("narrative-terms.txt")],
        "bip39": set(bip39.read_text().split()),
        "allowed": set(lines_of("public-paths.txt")) | overlay_files,
    }


def main():
    if len(sys.argv) != 2:
        die("usage: export/gate.py <out-dir>")
    out = Path(sys.argv[1]).resolve()
    cfg = config()
    hits = []

    def add(rel, n, kind, value, fp=None):
        fp = fp or fingerprint(kind, value)
        if kind == "narrative" and (rel, fp) in cfg["cleared"]:
            cfg["cleared"][(rel, fp)] = True
            return
        if kind in ("gitleaks", "key", "ip") and (kind, fp, rel) in cfg["reviewed"]:
            cfg["reviewed"][(kind, fp, rel)] = True
            return
        hits.append((rel, n, kind, value, fp))

    files = sorted(p for p in out.rglob("*") if p.is_file() or p.is_symlink())
    for path in files:
        rel = str(path.relative_to(out))
        if rel not in cfg["allowed"] or rel in NEVER:
            add(rel, 0, "path", rel)
        if path.is_symlink():
            add(rel, 0, "path", os.readlink(path))
            continue
        text = path.read_bytes().decode("utf-8", errors="replace")
        in_key_array = False
        for n, line in enumerate(text.splitlines(), 1):
            in_key_array = scan_line(rel, n, line, cfg, add, in_key_array)
    for f in gitleaks(out):
        rel = str(Path(f["File"]).resolve().relative_to(out))
        fp = f"{rel}:{f['RuleID']}:{f['StartLine']}"
        add(rel, f["StartLine"], "gitleaks", f["RuleID"], fp=fp)
    stale = [f"{kind} {fp} {rel}" for (kind, fp, rel), used in cfg["reviewed"].items() if not used]
    stale += [f"narrative {fp} {rel}" for (rel, fp), used in cfg["cleared"].items() if not used]
    counts = {}
    for rel, n, kind, value, fp in sorted(set(hits)):
        counts[kind] = counts.get(kind, 0) + 1
        print(f"{rel}:{n} {kind} {value[:4]}… {fp}")
    for entry in stale:
        counts["stale"] = counts.get("stale", 0) + 1
        print(f"stale reviewed entry, it matches nothing: {entry}")
    if counts:
        print("FAIL " + ", ".join(f"{k} {v}" for k, v in sorted(counts.items())))
        sys.exit(1)
    print(f"PASS the public tree holds {len(files)} files and no unreviewed hit")


main()
