import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path

ID = re.compile(r"[A-Z]+-[0-9A-Za-z-]{4,40}")
CRATE = re.compile(r"[A-Za-z0-9_-]{1,64}")
VERSION = re.compile(r"[0-9A-Za-z.+-]{1,64}")
KIND = re.compile(r"[a-z-]{1,40}")
HEX40 = re.compile(r"[0-9a-f]{40}")
PREFIX = "daily audit: "
FETCH_KEY = "advisory-database-fetch-failed"
RUN_KEY = "audit-run-failed"
REPRODUCE = "cargo audit --deny warnings && cargo deny check"


class Hard(Exception):
    pass


def need_env(name):
    value = os.environ.get(name, "")
    if not value:
        raise Hard(f"{name} is required")
    return value


def need_main():
    ref = os.environ.get("GITHUB_REF", "")
    if ref != "refs/heads/main":
        raise Hard(f"GITHUB_REF is {ref!r}, not refs/heads/main: the daily audit files only for main")


def cargo(args):
    try:
        return subprocess.run(["cargo", *args], capture_output=True, text=True)
    except OSError as e:
        raise Hard(f"cargo {' '.join(args)} could not start: {e}") from e


def tool_version(sub, prefix, want):
    r = cargo([sub, "--version"])
    got = r.stdout.strip()
    if r.returncode != 0 or got != f"{prefix} {want}":
        raise Hard(f"cargo {sub} --version gave {got!r} (exit {r.returncode}), not {prefix} {want}")
    return want


def checked(pattern, value, what):
    if not isinstance(value, str) or not pattern.fullmatch(value):
        raise Hard(f"{what} {value!r} is not a name this audit files")
    return value


class Findings:
    def __init__(self):
        self.by_key = {}

    def add(self, tool, key, kind, crate, version):
        crate = checked(CRATE, crate, "crate")
        version = checked(VERSION, version, "version")
        entry = self.by_key.setdefault(key, {"key": key, "kind": checked(KIND, kind, "kind"), "crates": [], "by": []})
        name = f"{crate} {version}"
        if name not in entry["crates"]:
            entry["crates"].append(name)
        if tool not in entry["by"]:
            entry["by"].append(tool)

    def key(self, advisory_id, kind, crate, version):
        if advisory_id:
            return checked(ID, advisory_id, "advisory id")
        return f"{checked(KIND, kind, 'kind')} {checked(CRATE, crate, 'crate')} {checked(VERSION, version, 'version')}"

    def list(self):
        return [dict(v, crates=sorted(v["crates"]), by=sorted(v["by"])) for _, v in sorted(self.by_key.items())]


def audit_findings(stdout, findings):
    try:
        report = json.loads(stdout)
        vulns = report["vulnerabilities"]["list"]
        warnings = report["warnings"]
    except (ValueError, KeyError, TypeError) as e:
        raise Hard(f"cargo audit gave no report it could read ({type(e).__name__})") from e
    count = 0
    items = [("vulnerability", v) for v in vulns]
    for kind, group in (warnings.items() if isinstance(warnings, dict) else []):
        items += [(kind, w) for w in group]
    for kind, item in items:
        pkg = item.get("package") or {}
        advisory = item.get("advisory") or {}
        key = findings.key(advisory.get("id"), item.get("kind", kind), pkg.get("name"), pkg.get("version"))
        findings.add("cargo-audit", key, item.get("kind", kind), pkg.get("name"), pkg.get("version"))
        count += 1
    return count


def deny_findings(stderr, findings):
    count = 0
    for line in stderr.splitlines():
        if not line.strip():
            continue
        try:
            msg = json.loads(line)
            kind = msg["type"]
            fields = msg["fields"]
        except (ValueError, KeyError, TypeError) as e:
            raise Hard("cargo deny printed a line that is not its JSON") from e
        if kind == "log":
            if str(fields.get("level", "")).upper() == "ERROR":
                raise Hard(f"cargo deny logged at {fields.get('level')}, which this audit does not read as a finding")
            continue
        if kind != "diagnostic" or fields.get("severity") != "error":
            continue
        graphs = fields.get("graphs") or [{}]
        krate = (graphs[0] or {}).get("Krate") or {}
        code = fields.get("code")
        advisory = fields.get("advisory") or {}
        if not krate:
            raise Hard(f"cargo deny reported {code!r} with no crate")
        key = findings.key(advisory.get("id"), code, krate.get("name"), krate.get("version"))
        findings.add("cargo-deny", key, code, krate.get("name"), krate.get("version"))
        count += 1
    return count


def scan(out):
    need_main()
    audit_version = need_env("CARGO_AUDIT_VERSION")
    deny_version = need_env("CARGO_DENY_VERSION")
    commit = checked(HEX40, need_env("GITHUB_SHA"), "commit")
    for tool in ("cargo", "cargo-audit", "cargo-deny", "git"):
        if shutil.which(tool) is None:
            raise Hard(f"{tool} is required")
    outcome = {
        "commit": commit,
        "tools": {"cargo-audit": tool_version("audit", "cargo-audit-audit", audit_version), "cargo-deny": tool_version("deny", "cargo-deny", deny_version)},
        "database": None,
        "fetch_failed": [],
        "findings": [],
    }
    work = Path(tempfile.mkdtemp(prefix="daily-audit-", dir=os.environ.get("RUNNER_TEMP") or None))
    try:
        db = work / "advisory-db"
        lock = work / "empty.lock"
        lock.write_text("version = 4\n")
        r = cargo(["audit", "--json", "--db", str(db), "--file", str(lock)])
        if r.returncode != 0:
            outcome["fetch_failed"].append("cargo-audit")
        else:
            try:
                outcome["database"] = checked(HEX40, json.loads(r.stdout)["database"]["last-commit"], "database commit")
            except (ValueError, KeyError, TypeError) as e:
                raise Hard("cargo audit's fetch gave no database commit") from e
            r = cargo(["deny", "--format", "json", "fetch", "db", "index"])
            if r.returncode != 0:
                outcome["fetch_failed"].append("cargo-deny")
        if not outcome["fetch_failed"]:
            findings = Findings()
            r = cargo(["audit", "--json", "--deny", "warnings", "--no-fetch", "--db", str(db)])
            named = audit_findings(r.stdout, findings)
            if (r.returncode != 0) != (named > 0):
                raise Hard(f"cargo audit exited {r.returncode} and named {named} finding(s)")
            r = cargo(["deny", "--format", "json", "--offline", "check"])
            named = deny_findings(r.stderr, findings)
            if (r.returncode != 0) != (named > 0):
                raise Hard(f"cargo deny exited {r.returncode} and named {named} finding(s)")
            outcome["findings"] = findings.list()
    finally:
        shutil.rmtree(work, ignore_errors=True)
    Path(out).write_text(json.dumps(outcome, sort_keys=True, separators=(",", ":")) + "\n")
    return outcome


def load_outcome(text):
    try:
        o = json.loads(text)
        checked(HEX40, o["commit"], "commit")
        if o["database"] is not None:
            checked(HEX40, o["database"], "database commit")
        tools = {checked(CRATE, k, "tool"): checked(VERSION, v, "tool version") for k, v in o["tools"].items()}
        fetch = [checked(CRATE, t, "tool") for t in o["fetch_failed"]]
        findings = []
        for f in o["findings"]:
            key = f["key"]
            if not ID.fullmatch(key):
                kind, crate, version = key.split(" ")
                checked(KIND, kind, "kind"), checked(CRATE, crate, "crate"), checked(VERSION, version, "version")
            findings.append({
                "key": key,
                "kind": checked(KIND, f["kind"], "kind"),
                "crates": [" ".join((checked(CRATE, c.split(" ")[0], "crate"), checked(VERSION, c.split(" ")[1], "version"))) for c in f["crates"]],
                "by": [checked(CRATE, t, "tool") for t in f["by"]],
            })
    except (ValueError, KeyError, TypeError, AttributeError, IndexError) as e:
        raise Hard(f"the outcome is not one this audit wrote ({type(e).__name__})") from e
    return {"commit": o["commit"], "database": o["database"], "tools": tools, "fetch_failed": fetch, "findings": findings}


def verdict(path):
    o = load_outcome(Path(path).read_text())
    for tool in o["fetch_failed"]:
        print(f"FAIL the advisory database fetch failed for {tool}")
    for f in o["findings"]:
        print(f"FAIL {f['key']} ({f['kind']}): {', '.join(f['crates'])}")
    if o["fetch_failed"] or o["findings"]:
        return 1
    print(f"PASS: no advisory for {o['commit']} on database {o['database']}")
    return 0


class GitHub:
    def __init__(self):
        self.api = need_env("GITHUB_API_URL").rstrip("/")
        self.repo = need_env("GITHUB_REPOSITORY")
        self.token = need_env("GITHUB_TOKEN")

    def call(self, method, url, body=None):
        if not url.startswith(self.api + "/"):
            raise Hard(f"{method} to a URL outside {self.api}")
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(url, data=data, method=method, headers={
            "Authorization": f"Bearer {self.token}",
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": "2022-11-28",
            "User-Agent": "fbx-daily-audit",
            "Content-Type": "application/json",
        })
        path = url[len(self.api):].split("?")[0]
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                return json.loads(r.read() or b"null"), r.headers.get("Link", "")
        except urllib.error.HTTPError as e:
            raise Hard(f"GitHub answered {e.code} to {method} {path}") from e
        except (urllib.error.URLError, OSError, ValueError) as e:
            raise Hard(f"GitHub could not be asked {method} {path}: {type(e).__name__}") from e

    def issues(self):
        url = f"{self.api}/repos/{self.repo}/issues?state=all&per_page=100"
        found = {}
        while url:
            page, link = self.call("GET", url)
            for issue in page:
                if "pull_request" not in issue:
                    found.setdefault(issue["title"], []).append((issue["number"], issue["state"]))
            url = next((m.group(1) for m in re.finditer(r'<([^>]+)>;\s*rel="next"', link)), None)
        return found

    def report(self, existing, key, body, prefix=PREFIX):
        title = prefix + key
        seen = existing.get(title, [])
        opened = [n for n, state in seen if state == "open"]
        closed = [n for n, state in seen if state != "open"]
        if opened:
            number = min(opened)
        elif closed:
            number = max(closed)
            self.call("PATCH", f"{self.api}/repos/{self.repo}/issues/{number}", {"state": "open"})
            print(f"reopened #{number}: {title}")
        else:
            made, _ = self.call("POST", f"{self.api}/repos/{self.repo}/issues", {"title": title, "body": body})
            print(f"opened #{made['number']}: {title}")
            return
        self.call("POST", f"{self.api}/repos/{self.repo}/issues/{number}/comments", {"body": "Found again.\n\n" + body})
        print(f"commented on #{number}: {title}")


def facts(o, run):
    tools = ", ".join(f"{k} {v}" for k, v in sorted(o["tools"].items()))
    return [f"- Commit: {o['commit']}", f"- Advisory database commit: {o['database'] or 'not fetched'}", f"- Tools: {tools}", f"- Run: {run}"]


def file():
    need_main()
    gh = GitHub()
    run = f"{need_env('GITHUB_SERVER_URL').rstrip('/')}/{gh.repo}/actions/runs/{need_env('GITHUB_RUN_ID')}"
    text = os.environ.get("FBX_AUDIT_OUTCOME", "")
    reports = []
    if not text.strip():
        commit = checked(HEX40, need_env("GITHUB_SHA"), "commit")
        result = checked(KIND, need_env("FBX_AUDIT_SCAN_RESULT"), "scan result")
        reports.append((RUN_KEY, "\n".join([
            f"The daily audit's scan job ended `{result}` and left no outcome: a tool was missing or the wrong version, or its output could not be read. The run's log says which.",
            "",
            f"- Commit: {commit}",
            f"- Run: {run}",
        ])))
    else:
        o = load_outcome(text)
        if o["fetch_failed"]:
            reports.append((FETCH_KEY, "\n".join([
                f"The advisory database fetch failed for {', '.join(o['fetch_failed'])}, so no audit ran on old data.",
                "",
                *facts(o, run),
            ])))
        for f in o["findings"]:
            advisory = [f"- Advisory: {f['key']}, https://rustsec.org/advisories/{f['key']}"] if f["key"].startswith("RUSTSEC-") else [f"- Advisory: {f['key']}"] if ID.fullmatch(f["key"]) else [f"- Finding: {f['key']}"]
            reports.append((f["key"], "\n".join([
                f"The daily audit found {f['key']} on the default branch.",
                "",
                *advisory,
                f"- Kind: {f['kind']}",
                f"- Crates: {', '.join(f['crates'])}",
                *facts(o, run),
                f"- Found by: {', '.join(f['by'])}",
                f"- Reproduce: `git checkout {o['commit']}`, then `{REPRODUCE}`",
            ])))
    if not reports:
        print("PASS: nothing to file")
        return 0
    existing = gh.issues()
    for key, body in reports:
        gh.report(existing, key, body)
    print(f"PASS: filed {len(reports)} report(s)")
    return 0


def main():
    args = sys.argv[1:]
    try:
        if len(args) == 2 and args[0] == "scan":
            o = scan(args[1])
            print(f"PASS: scanned {o['commit']}: {len(o['findings'])} finding(s), fetch failed for {o['fetch_failed'] or 'no tool'}")
            return 0
        if len(args) == 2 and args[0] == "verdict":
            return verdict(args[1])
        if args == ["file"]:
            return file()
    except Hard as e:
        print(f"FAIL: {e}", file=sys.stderr)
        return 1 if args and args[0] == "file" else 2
    print("usage: daily_audit.py scan <outcome> | verdict <outcome> | file", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
