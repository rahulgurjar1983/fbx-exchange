import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

try:
    import yaml
except ImportError:
    sys.exit("FAIL: PyYAML is required (pip install PyYAML==6.0.3)")

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SCRIPT = HERE / "daily_audit.py"
FIXTURES = HERE / "fixtures" / "daily_audit"
WORKFLOW = ROOT / ".github" / "workflows" / "daily-audit.yml"
CI = ROOT / ".github" / "workflows" / "ci.yml"
SHA = "3d7f2477" + "0" * 32
DB = "c9f6c91a44dbad9d71742329e9df061279f9c4be"
TOKEN = "ghs_selftesttoken0123456789"
REPO = "owner/repo"

FAKE_CARGO = """#!{python} -I
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
norm = []
for a in args:
    p = Path(a)
    if p.name in ("advisory-db", "empty.lock") and p.parent.name.startswith("daily-audit-"):
        if p.name == "empty.lock" and not p.is_file():
            print("the empty lockfile is missing", file=sys.stderr)
            sys.exit(98)
        a = "{{tmp}}/" + p.name
    norm.append(a)
with open(os.environ["FAKE_LOG"], "a") as log:
    log.write(json.dumps(norm) + "\\n")
for call in json.loads(Path(os.environ["FAKE_FIXTURE"]).read_text())["calls"]:
    if call["argv"] == norm:
        sys.stdout.write(call["stdout"])
        sys.stderr.write(call["stderr"])
        sys.exit(call["exit"])
print("unexpected cargo call: " + " ".join(norm), file=sys.stderr)
sys.exit(99)
"""


class GitHub:
    def __init__(self):
        self.issues = []
        self.artifacts = []
        self.requests = []
        self.refuse_create = False
        self.lock = threading.Lock()
        handler = self.handler()
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def add(self, title, pull_request=False, state="open"):
        issue = {"number": len(self.issues) + 1, "title": title, "body": "", "state": state, "comments": []}
        if pull_request:
            issue["pull_request"] = {"url": "x"}
        self.issues.append(issue)
        return issue

    def by_title(self, title):
        return [i for i in self.issues if i["title"] == title]

    def handler(gh):
        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def answer(self, status, body, headers=None):
                data = json.dumps(body).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                for k, v in (headers or {}).items():
                    self.send_header(k, v)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def record(self, body):
                with gh.lock:
                    gh.requests.append({"method": self.command, "path": self.path, "auth": self.headers.get("Authorization"), "body": body})

            def authorized(self):
                if self.headers.get("Authorization") != f"Bearer {TOKEN}":
                    self.answer(401, {"message": "Bad credentials"})
                    return False
                return True

            def do_GET(self):
                self.record("")
                if not self.authorized():
                    return
                u = urlsplit(self.path)
                q = parse_qs(u.query)
                state = q.get("state", ["open"])[0]
                if u.path == f"/repos/{REPO}/actions/artifacts":
                    with gh.lock:
                        named = [a for a in gh.artifacts if a["name"] == q.get("name", [None])[0]]
                    return self.answer(200, {"total_count": len(named), "artifacts": named[: int(q.get("per_page", ["30"])[0])]})
                if u.path != f"/repos/{REPO}/issues" or state not in ("open", "all"):
                    return self.answer(404, {"message": "Not Found"})
                per = int(q.get("per_page", ["30"])[0])
                page = int(q.get("page", ["1"])[0])
                with gh.lock:
                    open_ = [{k: v for k, v in i.items() if k != "comments"} for i in gh.issues if state == "all" or i["state"] == "open"]
                chunk = open_[(page - 1) * per : page * per]
                headers = {}
                if page * per < len(open_):
                    headers["Link"] = f'<{gh.url}/repos/{REPO}/issues?state={state}&per_page={per}&page={page + 1}>; rel="next"'
                self.answer(200, chunk, headers)

            def do_POST(self):
                body = self.rfile.read(int(self.headers.get("Content-Length", "0"))).decode()
                self.record(body)
                if not self.authorized():
                    return
                data = json.loads(body)
                parts = urlsplit(self.path).path.strip("/").split("/")
                if parts == ["repos", *REPO.split("/"), "issues"]:
                    if gh.refuse_create:
                        return self.answer(403, {"message": "Resource not accessible by integration"})
                    with gh.lock:
                        issue = gh.add(data["title"])
                        issue["body"] = data["body"]
                    return self.answer(201, {"number": issue["number"], "html_url": f"{gh.url}/{issue['number']}"})
                if len(parts) == 6 and parts[:4] == ["repos", *REPO.split("/"), "issues"] and parts[5] == "comments":
                    with gh.lock:
                        match = [i for i in gh.issues if str(i["number"]) == parts[4]]
                        if not match:
                            return self.answer(404, {"message": "Not Found"})
                        match[0]["comments"].append(data["body"])
                    return self.answer(201, {"id": 1})
                self.answer(404, {"message": "Not Found"})

            def do_PATCH(self):
                body = self.rfile.read(int(self.headers.get("Content-Length", "0"))).decode()
                self.record(body)
                if not self.authorized():
                    return
                data = json.loads(body)
                parts = urlsplit(self.path).path.strip("/").split("/")
                if len(parts) == 5 and parts[:4] == ["repos", *REPO.split("/"), "issues"] and set(data) == {"state"}:
                    with gh.lock:
                        match = [i for i in gh.issues if str(i["number"]) == parts[4]]
                        if not match:
                            return self.answer(404, {"message": "Not Found"})
                        match[0]["state"] = data["state"]
                    return self.answer(200, {"number": match[0]["number"]})
                self.answer(404, {"message": "Not Found"})

        return H


class Box:
    def __init__(self, tmp, name):
        self.dir = Path(tmp) / name
        self.bin = self.dir / "bin"
        self.bin.mkdir(parents=True)
        self.log = self.dir / "calls.log"
        self.log.write_text("")
        self.outcome = self.dir / "outcome.json"
        self.fixture = self.dir / "fixture.json"
        cargo = self.bin / "cargo"
        cargo.write_text(FAKE_CARGO.format(python=sys.executable))
        cargo.chmod(0o755)
        for tool in ("cargo-audit", "cargo-deny"):
            stub = self.bin / tool
            stub.write_text("#!/bin/sh\necho 'called directly' >&2\nexit 97\n")
            stub.chmod(0o755)
        git = shutil.which("git")
        if git is None:
            sys.exit("FAIL: git is required")
        (self.bin / "git").symlink_to(git)

    def use(self, case, edit=None):
        data = json.loads((FIXTURES / f"{case}.json").read_text())
        if edit:
            edit(data["calls"])
        self.fixture.write_text(json.dumps(data))
        return self

    def env(self, **extra):
        env = {
            "PATH": str(self.bin),
            "FAKE_LOG": str(self.log),
            "FAKE_FIXTURE": str(self.fixture),
            "CARGO_AUDIT_VERSION": "0.22.2",
            "CARGO_DENY_VERSION": "0.20.2",
            "GITHUB_SHA": SHA,
            "GITHUB_REF": "refs/heads/main",
            "RUNNER_TEMP": str(self.dir),
        }
        env.update(extra)
        return {k: v for k, v in env.items() if v is not None}

    def scan(self, **extra):
        if self.outcome.exists():
            self.outcome.unlink()
        return subprocess.run([sys.executable, "-I", str(SCRIPT), "scan", str(self.outcome)], capture_output=True, text=True, env=self.env(**extra), cwd=self.dir)

    def calls(self):
        return [json.loads(line) for line in self.log.read_text().splitlines()]


def verdict(outcome):
    return subprocess.run([sys.executable, "-I", str(SCRIPT), "verdict", str(outcome)], capture_output=True, text=True, env={"PATH": "/usr/bin:/bin"})


def file(gh, outcome_text, result="success", ref="refs/heads/main"):
    env = {
        "PATH": "/usr/bin:/bin",
        "GITHUB_TOKEN": TOKEN,
        "GITHUB_REPOSITORY": REPO,
        "GITHUB_API_URL": gh.url,
        "GITHUB_SERVER_URL": "https://github.com",
        "GITHUB_RUN_ID": "12345",
        "GITHUB_SHA": SHA,
        "FBX_AUDIT_OUTCOME": outcome_text,
        "FBX_AUDIT_SCAN_RESULT": result,
        "GITHUB_REF": ref,
    }
    env = {k: v for k, v in env.items() if v is not None}
    return subprocess.run([sys.executable, "-I", str(SCRIPT), "file"], capture_output=True, text=True, env=env)


def out(r):
    return f"exit {r.returncode}: {(r.stdout + r.stderr).strip()[-600:]}"


def main():
    fails = []
    passes = 0

    def claim(row, ok, why):
        nonlocal passes
        if ok:
            passes += 1
        else:
            fails.append(f"{row}: {why}")

    if not SCRIPT.is_file():
        print(f"FAIL {SCRIPT.relative_to(ROOT)} does not exist")
        sys.exit("every row failed")

    with tempfile.TemporaryDirectory() as tmp:
        found = Box(tmp, "found").use("found")
        r = found.scan()
        outcome = found.outcome.read_text() if found.outcome.exists() else ""
        claim("D1 scan", r.returncode == 0 and outcome, f"scan of recorded findings: {out(r)}")
        data = json.loads(outcome) if outcome else {}
        keys = sorted(f["key"] for f in data.get("findings", []))
        claim("D1 findings", keys == ["RUSTSEC-2021-0003", "RUSTSEC-2021-0139"], f"findings {keys}")
        by = {f["key"]: (f.get("crates"), sorted(f.get("by", []))) for f in data.get("findings", [])}
        claim("D1 crates", by.get("RUSTSEC-2021-0003") == (["smallvec 1.6.0"], ["cargo-audit", "cargo-deny"]) and by.get("RUSTSEC-2021-0139") == (["ansi_term 0.12.1"], ["cargo-audit", "cargo-deny"]), f"crates and tools {by}")
        claim("D1 database", data.get("database") == DB and data.get("commit") == SHA, f"database {data.get('database')} commit {data.get('commit')}")
        v = verdict(found.outcome)
        claim("D1 verdict", v.returncode == 1 and "RUSTSEC-2021-0003" in v.stdout + v.stderr, f"verdict on findings: {out(v)}")

        gh = GitHub()
        gh.add("RUSTSEC-2021-0003 is it real?")
        gh.add("daily audit: RUSTSEC-2021-0003", pull_request=True)
        r = file(gh, outcome)
        made = [i for i in gh.issues if i["title"].startswith("daily audit: RUSTSEC") and "pull_request" not in i and i["state"] == "open"]
        claim("D1 two issues", r.returncode == 0 and sorted(i["title"] for i in made) == ["daily audit: RUSTSEC-2021-0003", "daily audit: RUSTSEC-2021-0139"], f"{out(r)}; open issues {[i['title'] for i in made]}")
        claim("D4 not reused", gh.issues[0]["comments"] == [] and gh.issues[1]["comments"] == [], "a different-title issue or a pull request was commented on")
        raw = json.loads((FIXTURES / "found.json").read_text())["calls"]
        lines = {line.strip() for c in raw for text in (c["stdout"], c["stderr"]) for line in text.splitlines() if len(line.strip()) > 30}
        for issue in made:
            body = issue["body"]
            key = issue["title"].removeprefix("daily audit: ")
            crate = {"RUSTSEC-2021-0003": "smallvec 1.6.0", "RUSTSEC-2021-0139": "ansi_term 0.12.1"}[key]
            need = [key, crate, SHA, DB, "cargo-audit 0.22.2", "cargo-deny 0.20.2", f"https://rustsec.org/advisories/{key}"]
            claim(f"D2 {key} names", all(n in body for n in need), f"body misses {[n for n in need if n not in body]}")
            claim(f"D2 {key} no raw output", not any(line in body for line in lines) and "Buffer overflow" not in body and "{" not in body, "the body carries tool output")
        n_before = len(gh.issues)
        r = file(gh, outcome)
        claim("D3 found again", r.returncode == 0 and len(gh.issues) == n_before and all(len(i["comments"]) == 1 for i in made), f"{out(r)}; issues {n_before}->{len(gh.issues)}, comments {[len(i['comments']) for i in made]}")
        claim("D3 comment names", all(SHA in i["comments"][0] and DB in i["comments"][0] for i in made if i["comments"]), "a comment misses the commit or database commit")
        claim("D11 token", all(TOKEN not in q["path"] and TOKEN not in q["body"] and q["auth"] == f"Bearer {TOKEN}" for q in gh.requests), "the token left the Authorization header")

        gh3 = GitHub()
        closed_found = gh3.add("daily audit: RUSTSEC-2021-0003", state="closed")
        closed_gone = gh3.add("daily audit: RUSTSEC-2020-0071", state="closed")
        r = file(gh3, outcome)
        copies = gh3.by_title("daily audit: RUSTSEC-2021-0003")
        claim("D4 closed and found", r.returncode == 0 and len(copies) == 1 and closed_found["state"] == "open" and len(closed_found["comments"]) == 1 and "Found again" in closed_found["comments"][0], f"{out(r)}; copies {len(copies)}, state {closed_found['state']}, comments {len(closed_found['comments'])}")
        claim("D4 closed and not found", closed_gone["state"] == "closed" and closed_gone["comments"] == [], f"state {closed_gone['state']}, comments {closed_gone['comments']}")

        ghsa = outcome.replace("RUSTSEC-2021-0003", "GHSA-43w2-9j62-hq99")
        gh4 = GitHub()
        r = file(gh4, ghsa)
        g_issue = gh4.by_title("daily audit: GHSA-43w2-9j62-hq99")
        r_issue = gh4.by_title("daily audit: RUSTSEC-2021-0139")
        claim("D14 link", r.returncode == 0 and len(g_issue) == 1 and "GHSA-43w2-9j62-hq99" in g_issue[0]["body"] and "rustsec.org" not in g_issue[0]["body"] and len(r_issue) == 1 and "https://rustsec.org/advisories/RUSTSEC-2021-0139" in r_issue[0]["body"], f"{out(r)}; bodies {[i['body'] for i in g_issue]}")

        for ref in ("refs/heads/feat/x", None):
            box = Box(tmp, f"ref-{ref is None}").use("found")
            r = box.scan(GITHUB_REF=ref)
            claim(f"D13 scan on {ref}", r.returncode != 0 and not box.outcome.exists() and box.calls() == [] and "GITHUB_REF" in r.stderr, f"{out(r)}; calls {box.calls()}")
            g = GitHub()
            r = file(g, outcome, ref=ref)
            claim(f"D13 file on {ref}", r.returncode != 0 and g.requests == [] and "GITHUB_REF" in r.stderr, f"{out(r)}; requests {len(g.requests)}")

        gh2 = GitHub()
        for k in range(101):
            gh2.add(f"unrelated {k}")
        page2 = gh2.add("daily audit: RUSTSEC-2021-0003")
        r = file(gh2, outcome)
        claim("D5 page two", r.returncode == 0 and len(page2["comments"]) == 1 and len(gh2.by_title("daily audit: RUSTSEC-2021-0003")) == 1, f"{out(r)}; comments {len(page2['comments'])}, copies {len(gh2.by_title('daily audit: RUSTSEC-2021-0003'))}")

        for case, tool in (("audit_fetch_failed", "cargo-audit"), ("deny_fetch_failed", "cargo-deny")):
            box = Box(tmp, case).use(case)
            r = box.scan()
            text = box.outcome.read_text() if box.outcome.exists() else ""
            d = json.loads(text) if text else {}
            claim(f"D6 {case} outcome", r.returncode == 0 and d.get("fetch_failed") == [tool] and d.get("findings") == [], f"{out(r)}; outcome {text[:300]}")
            audits = [c for c in box.calls() if "--no-fetch" in c or "check" in c]
            claim(f"D6 {case} no audit", audits == [], f"audit ran after a failed fetch: {audits}")
            v = verdict(box.outcome) if text else None
            claim(f"D6 {case} verdict", v is not None and v.returncode == 1 and "fetch" in v.stdout + v.stderr, f"verdict {out(v) if v else 'no outcome'}")
            g = GitHub()
            r1 = file(g, text)
            r2 = file(g, text)
            fetch = g.by_title("daily audit: advisory-database-fetch-failed")
            claim(f"D6 {case} issue", r1.returncode == 0 and r2.returncode == 0 and len(g.issues) == 1 and len(fetch) == 1 and len(fetch[0]["comments"]) == 1 and tool in fetch[0]["body"], f"{out(r1)} / {out(r2)}; issues {[i['title'] for i in g.issues]}")

        for missing in ("cargo-audit", "cargo-deny", "cargo"):
            box = Box(tmp, f"missing-{missing}").use("clean")
            (box.bin / missing).unlink()
            r = box.scan()
            claim(f"D7 no {missing}", r.returncode == 2 and missing in r.stderr and not box.outcome.exists(), f"{out(r)}; outcome written {box.outcome.exists()}")

        def old_audit(calls):
            calls[0]["stdout"] = "cargo-audit-audit 0.22.1\n"

        box = Box(tmp, "old-audit").use("clean", old_audit)
        r = box.scan()
        claim("D7 version", r.returncode == 2 and "0.22.2" in r.stderr and not box.outcome.exists(), out(r))
        box = Box(tmp, "no-version-env").use("clean")
        r = box.scan(CARGO_DENY_VERSION=None)
        claim("D7 version env", r.returncode == 2 and "CARGO_DENY_VERSION" in r.stderr and not box.outcome.exists(), out(r))
        g = GitHub()
        r = file(g, "", "failure")
        runs = g.by_title("daily audit: audit-run-failed")
        claim("D7 run-failed issue", r.returncode == 0 and len(runs) == 1 and len(g.issues) == 1 and "failure" in runs[0]["body"] and SHA in runs[0]["body"], f"{out(r)}; issues {[i['title'] for i in g.issues]}")

        def deny_exit_without_finding(calls):
            calls[-1]["exit"] = 1

        def deny_not_json(calls):
            calls[-1]["stderr"] = calls[-1]["stderr"] + "error: something broke\n"

        def deny_error_log(calls):
            calls[-1]["stderr"] = '{"fields":{"level":"ERROR","message":"failed"},"type":"log"}\n' + calls[-1]["stderr"]

        def audit_not_json(calls):
            calls[-2]["stdout"] = "not json"

        for n, (what, case, edit) in enumerate((
            ("cargo-deny exits 1 with no finding", "clean", deny_exit_without_finding),
            ("cargo-deny prints a line that is not JSON", "clean", deny_not_json),
            ("cargo-deny logs an error", "clean", deny_error_log),
            ("cargo-audit prints no JSON", "clean", audit_not_json),
        )):
            box = Box(tmp, f"d8-{n}").use(case, edit)
            r = box.scan()
            claim(f"D8 {what}", r.returncode == 2 and not box.outcome.exists(), out(r))

        box = Box(tmp, "clean").use("clean")
        r = box.scan()
        text = box.outcome.read_text() if box.outcome.exists() else ""
        v = verdict(box.outcome) if text else None
        claim("D9 clean", r.returncode == 0 and text and json.loads(text).get("findings") == [] and v is not None and v.returncode == 0, f"{out(r)}; verdict {out(v) if v else 'none'}")
        calls = box.calls()
        expect = [c["argv"] for c in json.loads((FIXTURES / "clean.json").read_text())["calls"]]
        claim("D9 commands", sorted(map(json.dumps, calls)) == sorted(map(json.dumps, expect)), f"cargo calls {calls}")
        g = GitHub()
        r = file(g, text) if text else None
        claim("D9 files nothing", r is not None and r.returncode == 0 and g.issues == [] and all(q["method"] == "GET" for q in g.requests), f"{out(r) if r else 'no outcome'}; issues {g.issues}")

        g = GitHub()
        g.refuse_create = True
        r = file(g, outcome)
        claim("D10 refused", r.returncode == 1 and "403" in r.stdout + r.stderr, out(r))

    try:
        wf = yaml.safe_load(WORKFLOW.read_text())
        ci = yaml.safe_load(CI.read_text())
    except (OSError, yaml.YAMLError) as e:
        wf, ci = None, None
        claim("D12 workflow", False, f"unreadable: {e}")
    if wf is not None:
        def cargo_tools(steps):
            return [shlex.split(str(s["run"]))[2:] for s in steps if str(s.get("run", "")).startswith("check/ci_cargo_tools.sh check/ci_cargo_tools.pins ")]
        pinned = cargo_tools(ci["jobs"]["check"]["steps"])
        ci_versions = dict(t.split("@") for t in pinned[0]) if len(pinned) == 1 else {}
        env = wf.get("env", {})
        daily = cargo_tools(wf.get("jobs", {}).get("daily-audit", {}).get("steps", []))
        used = [] if wf.get("jobs") is None else [s.get("uses") for j in wf["jobs"].values() for s in j.get("steps", []) if "install-action" in str(s.get("uses", "")).lower()]
        claim("D12 pins", ci_versions.get("cargo-audit") == env.get("CARGO_AUDIT_VERSION") and ci_versions.get("cargo-deny") == env.get("CARGO_DENY_VERSION") and daily == [["cargo-audit@$CARGO_AUDIT_VERSION", "cargo-deny@$CARGO_DENY_VERSION"]] and used == [], f"ci.yml {ci_versions}, daily audit {env}, its cargo tools {daily}, install-action steps {used}")
        jobs = wf.get("jobs", {})
        writers = sorted(j for j, spec in jobs.items() if (spec.get("permissions") or {}).get("issues") == "write")
        claim("D12 writers", writers == ["daily-audit-file"] and wf.get("permissions") == {"contents": "read"}, f"issues: write on {writers}, top permissions {wf.get('permissions')}")
        filing = jobs.get("daily-audit-file", {})
        claim("D12 filing runs", filing.get("needs") == "daily-audit" and "!cancelled()" in str(filing.get("if")), f"needs {filing.get('needs')}, if {filing.get('if')}")
        main_only = {j: "github.ref == 'refs/heads/main'" in str(spec.get("if")) for j, spec in jobs.items()}
        claim("D12 main only", main_only == {"daily-audit": True, "daily-audit-file": True}, f"jobs gated on main {main_only}")
        triggers = wf.get("on", wf.get(True, {}))
        claim("D12 triggers", sorted(triggers) == ["schedule", "workflow_dispatch"], f"triggers {triggers}")

    for f in fails:
        print(f"FAIL {f}")
    if fails:
        sys.exit(f"{len(fails)} failed, {passes} passed")
    print(f"PASS: the daily audit's scan, verdict and filing hold on recorded cargo-audit and cargo-deny output against a stand-in GitHub, and its workflow keeps CI's pins and one writer ({passes} claims)")


if __name__ == "__main__":
    main()
