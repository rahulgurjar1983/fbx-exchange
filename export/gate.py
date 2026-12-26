import base64
import hashlib
import ipaddress
import json
import os
import re
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
OFF = set()
BIP39_SHA256 = "2f5eed53a4727b4bf8880d8f3f199efc90e58503646d9ff8eff3a2ed3b24dbda"
REQUIRED = ["Cargo.toml", "Cargo.lock", "README.md", "SECURITY.md", "docs/workspace.dsl",
            ".github/workflows/ci.yml", ".github/workflows/daily-audit.yml", ".github/workflows/fuzz-journal.yml"]
REQUIRED_PREFIX = "crates/"
MINIMUM = {"person": 2, "account": 2, "home": 6}
TERMS_MINIMUM = 10
NEVER = {"SETTINGS.md"}
REVIEWABLE = {"public-identifiers.txt": {"host", "arn", "bucket", "email"}, "fixtures-reviewed.txt": {"gitleaks", "key", "ip", "name-digest"},
              "narrative-cleared.txt": {"narrative"}}
COMPRESSED = (b"\x1f\x8b", b"PK\x03\x04", b"\x28\xb5\x2f\xfd", b"BZh", b"\xfd7zXZ", b"7z\xbc\xaf", b"\x04\x22\x4d\x18")
EXAMPLE_DOMAINS = re.compile(r"(^|\.)(example\.(com|org|net)|[a-z0-9-]+\.(test|example|invalid|localhost)|test|example|invalid|localhost)$")
HEX64 = re.compile(r"(?<![0-9a-fA-F])[0-9a-fA-F]{64}(?![0-9a-fA-F])")
KEY_WORD = re.compile(r"key|secret|seed|priv|signing|mnemonic|passphrase|password|token", re.I)
KEY_VALUE = re.compile(r"[\w-]{0,40}\\?[\"']?\s{0,3}(?::\s{0,3}&?'?[\w\[\]; ]{1,20}?\s{0,3}=|:|=>|=)\s{0,3}(\[[^\]]{0,400}\]?|\\?[\"']?(?:0x)?[0-9a-fA-F]{64}(?![0-9a-fA-F]))")
KEY_BLOCK = re.compile(r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----", re.I)
KEY_SQUASHED = re.compile(r"-----BEGIN(?:[A-Z0-9]*)PRIVATEKEY", re.I)
KEY_BYTES = re.compile(r"(?:0x[0-9a-fA-F]{2}\s*,\s*){31,}0x[0-9a-fA-F]{2}")
EXTENDED = re.compile(r"(?<![1-9A-HJ-NP-Za-km-z])[xtyzuv]prv[1-9A-HJ-NP-Za-km-z]{100,112}")
WIF = re.compile(r"(?<![1-9A-HJ-NP-Za-km-z])[5KLc9][1-9A-HJ-NP-Za-km-z]{50,51}(?![1-9A-HJ-NP-Za-km-z])")
URL = re.compile(r"\b([a-z][a-z0-9+.-]*)://(?:[^\s/@\"'`<>]*@)?(\[[0-9a-fA-F:.]+\]|[^\s/:\"'`<>)\]\\?#,;&=]+)", re.I)
BARE_HOST = re.compile(r"(?<![\w.$@/-])((?:[a-z0-9-]+\.)+(?:com|org|io|dev|cloud|ai))\b(?![.(\w-])", re.I)
PRIVATE_HOST = re.compile(r"(?<![\w.$@/-])((?:[a-z0-9-]+\.)+(?:internal|local|lan|localdomain|corp|intranet|home\.arpa))\b(?![.(\w-])", re.I)
EMAIL = re.compile(r"(?<![\w.%+-])([A-Za-z0-9._%+-]+)@([A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,})\b")
ARN = re.compile(r"arn:aws[a-z-]*:[^\s\"'`<>\\),;]*", re.I)
BUCKETS = [
    re.compile(r"s3://([^\s/\"'`<>)]+)", re.I),
    re.compile(r"\bbucket(?:_name)?[\"']?\s*[:=]\s*[\"']([^\"'\s]+)[\"']", re.I),
    re.compile(r"<Bucket>([^<]+)</Bucket>", re.I),
    re.compile(r"--bucket[ =][\"']?([^\s\"']+)", re.I),
    re.compile(r"\bbucket\(\s*[\"']([^\"']+)[\"']\s*\)", re.I),
]
IPV4 = re.compile(r"(?<![\w.])(\d{1,3}(?:\.\d{1,3}){3})(?![\w]|\.\d)")
IPV6 = re.compile(r"(?<![\w:.])((?:[0-9a-fA-F]{0,4}:){2,7}(?:\d{1,3}(?:\.\d{1,3}){3}|[0-9a-fA-F]{1,4})?)(?![\w:.])")
ESCAPES = re.compile(r"\\u([0-9a-fA-F]{4})|\\x([0-9a-fA-F]{2})|%([0-9a-fA-F]{2})")
DOC_NETS = [ipaddress.ip_network(n) for n in ("127.0.0.0/8", "0.0.0.0/32", "192.0.2.0/24", "198.51.100.0/24", "203.0.113.0/24", "::1/128", "::/128", "2001:db8::/32")]
JOIN = re.compile(r"[\"']\s*[+,]?\s*[\"']|\\\n\s*")
BASE58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"


def on(rule):
    return rule not in OFF


def die(message):
    sys.exit(f"FAIL {message}")


def digest(kind, value):
    return hashlib.sha256(f"{kind}\0{value}".encode()).hexdigest()[:16]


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


def b64_middles(raw):
    found = set()
    for shift in range(3):
        b64 = base64.b64encode(b"\0" * shift + raw + b"\0\0").decode()
        found.add(b64[-(-8 * shift // 6):8 * (shift + len(raw)) // 6])
    return found


def account_patterns(number):
    if not re.fullmatch(r"\d{12}", number):
        die("export/private-patterns.txt: an account is twelve digits")
    spaced = re.compile(r"[^0-9A-Za-z]{0,16}".join(number))
    encoded = {number.encode().hex(), format(int(number), "x")}
    encoded |= b64_middles(number.encode())
    return spaced, [re.compile(re.escape(e), re.I) for e in sorted(encoded) if len(e) >= 8]


def base58check(text):
    n = 0
    for ch in text:
        n = n * 58 + BASE58.index(ch)
    raw = n.to_bytes((n.bit_length() + 7) // 8, "big")
    if len(raw) < 5:
        return False
    return hashlib.sha256(hashlib.sha256(raw[:-4]).digest()).digest()[:4] == raw[-4:]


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


def host_allowed(host):
    h = host.lower().rstrip(".")
    if not h or any(c in h for c in "{}$%<>*()|") or "." not in h or EXAMPLE_DOMAINS.search(h):
        return True
    try:
        ipaddress.ip_address(h.strip("[]"))
        return True
    except ValueError:
        return False


def ip_allowed(text):
    if re.fullmatch(r"\d{1,3}(?:\.\d{1,3}){3}", text):
        text = ".".join(str(int(o)) for o in text.split("."))
    try:
        addr = ipaddress.ip_address(text)
    except ValueError:
        return True
    if addr.version == 6 and addr.ipv4_mapped:
        addr = addr.ipv4_mapped
    return any(addr in net for net in DOC_NETS if net.version == addr.version)


def placeholder(value):
    return any(c in value for c in "{}$<>%")


def identifiers(line, cfg):
    out = []
    for kind, pattern in cfg["patterns"]:
        if on(kind):
            out += [(kind, m.group(0)) for m in pattern.finditer(line)]
    if on("account"):
        for spaced, encoded in cfg["accounts"]:
            out += [("account", m.group(0)) for m in spaced.finditer(line)]
            out += [("account", m.group(0)) for p in encoded for m in p.finditer(line)]
    if on("email"):
        out += [("email", m.group(0)) for m in EMAIL.finditer(line) if not EXAMPLE_DOMAINS.search(m.group(2).lower()) and not placeholder(m.group(1))]
    if on("host"):
        out += [("host", m.group(2)) for m in URL.finditer(line) if m.group(1).lower() != "s3" and not host_allowed(m.group(2))]
        out += [("host", m.group(1)) for m in BARE_HOST.finditer(line) if not host_allowed(m.group(1))]
    if on("private-host"):
        out += [("host", m.group(1)) for m in PRIVATE_HOST.finditer(line)]
    if on("arn"):
        out += [("arn", m.group(0)) for m in ARN.finditer(line)]
    if on("bucket"):
        out += [("bucket", m.group(1)) for p in BUCKETS for m in p.finditer(line) if not placeholder(m.group(1))]
    if on("ip"):
        for m in IPV4.finditer(line):
            before = line[:m.start()]
            if before.endswith(("==", "@")) or re.search(r"::(?:[0-9a-fA-F]{1,4}:)*$", before):
                continue
            if all(int(o) <= 255 for o in m.group(1).split(".")) and not ip_allowed(m.group(1)):
                out.append(("ip", m.group(1)))
        for m in IPV6.finditer(line):
            text = m.group(1)
            short = text.count(":") < 3 and not text.startswith("::") and max(len(g) for g in re.split(r"[:.]", text)) < 2
            if text.count(":") >= 2 and not short and re.search(r"[0-9]", text) and not ip_allowed(text):
                try:
                    ipaddress.IPv6Address(text)
                except ValueError:
                    continue
                out.append(("ip", text))
    if on("key-block"):
        out += [("key", m.group(0)) for m in KEY_BLOCK.finditer(line)]
    if on("key-extended"):
        out += [("key", m.group(0)) for m in EXTENDED.finditer(line)]
    if on("key-wif"):
        out += [("key", m.group(0)) for m in WIF.finditer(line) if base58check(m.group(0))]
    if on("key-mnemonic"):
        out += [("key", p) for p in mnemonic_hits(line, cfg["bip39"])]
    return out


def decoded(line):
    def one(m):
        if m.group(1):
            return chr(int(m.group(1), 16))
        return chr(int(m.group(2) or m.group(3), 16))
    return ESCAPES.sub(one, line)


def scan_line(rel, n, line, cfg, add, in_key_array):
    found = identifiers(line, cfg)
    for kind, value in found:
        add(rel, n, kind, value)
    if on("decode"):
        plain = decoded(line)
        if plain != line:
            seen = set(found)
            for kind, value in identifiers(plain, cfg):
                if (kind, value) not in seen:
                    add(rel, n, kind, value)
    open_array = False
    if on("encoded"):
        for kind, pattern in cfg["encoded"]:
            for m in pattern.finditer(line):
                add(rel, n, kind, m.group(0))
    if on("key-hex"):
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
    if on("gitleaks-allow") and "gitleaks:allow" in line.lower():
        add(rel, n, "gitleaks-allow", "gitleaks:allow")
    if rel.startswith(".github/") and on("runner") and re.search(r"self[\s_-]*hosted", line, re.I):
        add(rel, n, "runner", "self-hosted")
    if on("narrative"):
        for term in cfg["narrative"]:
            if term.search(line):
                add(rel, n, "narrative", line.strip())
                break
    return open_array


def line_at(text, index):
    return text.count("\n", 0, index) + 1


def scan_joined(rel, text, cfg, add):
    if on("concat"):
        keep, last = [], 0
        for m in JOIN.finditer(text):
            keep += list(range(last, m.start()))
            last = m.end()
        keep += list(range(last, len(text)))
        joined = "".join(text[i] for i in keep)
        for kind, pattern in cfg["patterns"]:
            for m in pattern.finditer(joined):
                start, end = keep[m.start()], keep[m.end() - 1] + 1
                if end - start != m.end() - m.start():
                    add(rel, line_at(text, start), kind, m.group(0))
    if on("joined"):
        for spaced, _ in cfg["accounts"]:
            for m in spaced.finditer(text):
                if "\n" in m.group(0):
                    add(rel, line_at(text, m.start()), "account", m.group(0))
    if on("key-split"):
        keep = [(i, c) for i, c in enumerate(text) if not (c.isspace() or c in "\"'+\\,()")]
        squashed = "".join(c for _, c in keep)
        for m in KEY_SQUASHED.finditer(squashed):
            start = keep[m.start()][0]
            end = keep[m.end() - 1][0]
            if "\n" in text[start:end]:
                add(rel, line_at(text, start), "key", m.group(0))
    if on("key-bytes"):
        for m in KEY_BYTES.finditer(text):
            add(rel, line_at(text, m.start()), "key", "".join(re.findall(r"0x([0-9a-fA-F]{2})", m.group(0))).lower())
    if rel.startswith(".github/") and on("secret-ref"):
        for m in re.finditer(r"\$\{\{(.*?)\}\}", text, re.S):
            if re.search(r"\bsecrets\b", m.group(1), re.I):
                add(rel, line_at(text, m.start()), "secret-ref", "secrets")
        for m in re.finditer(r"^\s*secrets\s*:", text, re.M | re.I):
            add(rel, line_at(text, m.start()), "secret-ref", "secrets")


def scan_digests(rel, text, cfg, add):
    if not on("name-digest"):
        return
    found = [(line_at(text, m.start()), m.group(0).lower()) for m in HEX64.finditer(text) if m.group(0).lower() in cfg["digests"]]
    if found:
        add(rel, found[0][0], "name-digest", "\n".join(sorted({v for _, v in found})))


def first_line(text, pattern):
    m = re.search(pattern, text, re.I)
    return line_at(text, m.start()) if m else 1


def scan_workflow(rel, text, add):
    if not re.fullmatch(r"\.github/workflows/[^/]+\.ya?ml", rel):
        return
    try:
        data = yaml.safe_load(text)
    except yaml.YAMLError:
        data = None
    if not isinstance(data, dict):
        add(rel, 1, "workflow-event", "unparsable")
        return
    if on("workflow-event"):
        events = data.get("on", data.get(True))
        names = [events] if isinstance(events, str) else list(events) if isinstance(events, (list, dict)) else []
        for name in names:
            if str(name).lower() in ("pull_request_target", "workflow_run"):
                add(rel, first_line(text, re.escape(str(name))), "workflow-event", str(name))
    jobs = {job: spec for job, spec in (data.get("jobs") or {}).items() if isinstance(spec, dict)}
    for job, spec in jobs.items():
        if on("runner") and "uses" not in spec and spec.get("runs-on") != "ubuntu-24.04":
            add(rel, first_line(text, rf"^\s*{re.escape(job)}\s*:"), "runner", f"{job} runs-on {spec.get('runs-on')!r}")
        if on("workflow-reuse") and "uses" in spec and not str(spec["uses"]).startswith("./"):
            add(rel, first_line(text, re.escape(str(spec["uses"]))), "workflow-reuse", str(spec["uses"]))
    if on("workflow-permission"):
        scopes = [("top", data.get("permissions"))]
        scopes += [(job, (spec or {}).get("permissions")) for job, spec in (data.get("jobs") or {}).items() if isinstance(spec, dict) and "permissions" in spec]
        if data.get("permissions") is None:
            add(rel, 1, "workflow-permission", "no top-level permissions")
        for where, perms in scopes:
            if isinstance(perms, str) and perms.lower() != "read-all":
                add(rel, first_line(text, re.escape(perms)), "workflow-permission", f"{where} {perms}")
            if isinstance(perms, dict):
                for scope, level in perms.items():
                    if str(level).lower() != "read" and str(level).lower() != "none":
                        add(rel, first_line(text, rf"{re.escape(str(scope))}\s*:\s*{re.escape(str(level))}"), "workflow-permission", f"{where} {scope}: {level}")


def gitleaks(out):
    with tempfile.TemporaryDirectory() as t:
        report = Path(t) / "report.json"
        ignore = Path(t) / "ignore"
        ignore.write_text("")
        env = {k: v for k, v in os.environ.items() if not k.startswith("GITLEAKS")}
        r = subprocess.run(["gitleaks", "dir", str(out), "--no-banner", "--redact=0", "-f", "json", "-r", str(report),
                            "--exit-code", "0", "--gitleaks-ignore-path", str(ignore), "--log-level", "error"],
                           capture_output=True, text=True, env=env)
        if r.returncode != 0 or not report.is_file():
            die(f"gitleaks did not run (exit {r.returncode}): {r.stderr[-500:]}")
        return json.loads(report.read_text() or "[]")


def stem_of(pattern):
    runs = re.findall(r"[A-Za-z0-9]{4,}", re.sub(r"\\[bdswBDSW]", " ", pattern))
    return max(runs, key=len).lower() if runs else None


def name_digests(pattern):
    stem = stem_of(pattern)
    if stem is None:
        return set()
    labels = []
    for v in {stem, stem.capitalize()}:
        labels += [v, f"{v} wallet"] + [f"{v} wallet {n}" for n in range(100)]
    return {hashlib.sha256(label.encode()).hexdigest() for label in labels}


def encodings(pattern):
    stem = stem_of(pattern)
    if stem is None:
        return []
    found = set()
    for variant in {stem, stem.capitalize(), stem.upper()}:
        raw = variant.encode()
        found.add(re.compile(re.escape(raw.hex()), re.I))
        for middle in b64_middles(raw):
            if len(middle) >= 6:
                found.add(re.compile(re.escape(middle)))
    return sorted(found, key=lambda p: p.pattern)


def config(add):
    patterns, accounts, counts = [], [], Counter()
    encoded, digests = [], set()
    for kind, value in table("private-patterns.txt", 2):
        counts[kind] += 1
        if kind == "account":
            accounts.append(account_patterns(value))
        elif kind in ("person", "home"):
            patterns.append((kind, re.compile(value, re.I)))
            if kind == "person":
                encoded += [("person", p) for p in encodings(value)]
                digests |= name_digests(value)
        else:
            die(f"export/private-patterns.txt: unknown kind {kind}")
    terms = [re.compile(t, re.I) for t in lines_of("narrative-terms.txt")]
    if on("policy"):
        for kind, least in MINIMUM.items():
            if counts[kind] < least:
                add("export/private-patterns.txt", 0, "policy", f"{kind} {counts[kind]} < {least}")
        if len(terms) < TERMS_MINIMUM:
            add("export/narrative-terms.txt", 0, "policy", f"terms {len(terms)} < {TERMS_MINIMUM}")
    reviewed = Counter()
    for name, kinds in REVIEWABLE.items():
        for kind, rel, line, fp, _ in table(name, 5):
            if kind not in kinds or not line.isdigit() or not re.fullmatch(r"[0-9a-f]{16}", fp):
                die(f"export/{name}: an entry needs a kind of {sorted(kinds)}, a line number and a 16-hex digest: {kind} {rel} {line}")
            reviewed[(kind, rel, int(line), fp)] += 1
    binaries = {}
    for rel, sha, _ in table("binaries-reviewed.txt", 3):
        binaries[rel] = sha
    bip39 = HERE / "bip39-english.txt"
    if not bip39.is_file() or hashlib.sha256(bip39.read_bytes()).hexdigest() != BIP39_SHA256:
        die("export/bip39-english.txt is missing or is not the BIP-39 English list")
    overlay = HERE / "overlay"
    overlay_files = {str(p.relative_to(overlay)) for p in overlay.rglob("*") if (p.is_file() or p.is_symlink()) and p.name != ".gitkeep" and str(p.relative_to(overlay)) not in NEVER} if overlay.is_dir() else set()
    return {"patterns": patterns, "encoded": encoded, "digests": digests, "accounts": accounts, "narrative": terms, "reviewed": reviewed, "binaries": binaries,
            "bip39": set(bip39.read_text().split()), "allowed": set(lines_of("public-paths.txt")) | overlay_files}


def binary(data):
    if data.startswith(COMPRESSED) or b"\0" in data:
        return True
    try:
        data.decode("utf-8")
        return False
    except UnicodeDecodeError:
        return True


def message(path):
    hits = []

    def add(rel, n, kind, value):
        hits.append((n, kind, value))

    cfg = config(add)
    text = Path(path).read_text()
    for n, line in enumerate(text.splitlines(), 1):
        for kind, value in identifiers(line, cfg):
            add("message", n, kind, value)
        if on("encoded"):
            for kind, pattern in cfg["encoded"]:
                hits += [(n, kind, m.group(0)) for m in pattern.finditer(line)]
    scan_joined("message", text, cfg, add)
    for n, kind, value in hits:
        print(f"message:{n} {kind} {value[:4]}…")
    if hits:
        sys.exit(1)


def main():
    if len(sys.argv) == 3 and sys.argv[1] == "--message":
        return message(sys.argv[2])
    if len(sys.argv) != 2:
        die("usage: export/gate.py <out-dir> | export/gate.py --message <file>")
    out = Path(sys.argv[1]).resolve()
    hits = []

    def add(rel, n, kind, value):
        hits.append((rel, n, kind, value, digest(kind, value)))

    cfg = config(add)
    entries = sorted(out.rglob("*"))
    files = [p for p in entries if p.is_file() or p.is_symlink()]
    rels = [str(p.relative_to(out)) for p in files]
    if on("tree"):
        if not files:
            add(".", 0, "tree", "empty")
        for need in REQUIRED:
            if need not in rels:
                add(need, 0, "tree", "missing")
        if not any(r.startswith(REQUIRED_PREFIX) for r in rels):
            add(REQUIRED_PREFIX, 0, "tree", "missing")
    allowed_files = {r for r in rels if r in cfg["allowed"] and r not in NEVER}
    for p in entries:
        rel = str(p.relative_to(out))
        if on("names"):
            for kind, value in identifiers(rel, cfg):
                add(rel, 0, kind, value)
        if p.is_dir() and not p.is_symlink() and on("dir") and not any(f.startswith(rel + "/") for f in allowed_files):
            add(rel, 0, "dir", rel)
    unread = set()
    for path, rel in zip(files, rels):
        if on("path") and (rel not in cfg["allowed"] or rel in NEVER):
            add(rel, 0, "path", rel)
        if path.is_symlink():
            add(rel, 0, "path", os.readlink(path))
            continue
        data = path.read_bytes()
        if binary(data):
            sha = hashlib.sha256(data).hexdigest()
            if cfg["binaries"].get(rel) == sha:
                cfg["binaries"][rel] = None
                text = data.decode("latin-1")
            elif on("binary"):
                add(rel, 0, "binary", sha)
                unread.add(rel)
                continue
            else:
                text = data.decode("utf-8", errors="replace")
        else:
            text = data.decode("utf-8")
        in_key_array = False
        for n, line in enumerate(text.splitlines(), 1):
            in_key_array = scan_line(rel, n, line, cfg, add, in_key_array)
        scan_joined(rel, text, cfg, add)
        scan_digests(rel, text, cfg, add)
        scan_workflow(rel, text, add)
    if on("gitleaks"):
        for f in gitleaks(out):
            rel = str(Path(f["File"]).resolve().relative_to(out))
            add(rel, f["StartLine"], "gitleaks", f"{f['RuleID']}\0{f['Secret']}")
    reviewed = Counter(cfg["reviewed"])
    unreviewed = []
    for rel, n, kind, value, fp in sorted(hits):
        key = (kind, rel, n, fp)
        if reviewed[key] > 0:
            reviewed[key] -= 1
        else:
            unreviewed.append((rel, n, kind, value, fp))
    counts = Counter()
    for rel, n, kind, value, fp in unreviewed:
        counts[kind] += 1
        shown = value.split("\0")[0] if kind == "gitleaks" else value
        print(f"{rel}:{n} {kind} {shown[:4]}… {fp}")
    producers = {"host": ("host", "private-host", "names"), "arn": ("arn",), "bucket": ("bucket",), "email": ("email",),
                 "ip": ("ip",), "gitleaks": ("gitleaks",), "narrative": ("narrative",)}
    for (kind, rel, n, fp), left in sorted(reviewed.items()):
        if not all(on(r) for r in producers.get(kind, ())):
            continue
        for _ in range(left):
            counts["stale"] += 1
            print(f"stale reviewed entry, it matches no occurrence: {kind} {rel}:{n} {fp}")
    for rel, sha in sorted(cfg["binaries"].items()):
        if sha is not None and rel not in unread:
            counts["stale"] += 1
            print(f"stale reviewed binary, it matches no file: {rel}")
    if counts:
        print("FAIL " + ", ".join(f"{k} {v}" for k, v in sorted(counts.items())))
        sys.exit(1)
    print(f"PASS the public tree holds {len(files)} files and no unreviewed hit")


main()
