import hashlib
import http.server
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TOOL = ROOT / "check" / "pilot_cert_apt.py"
SNAPSHOT = "20261101T000000Z"
DEB = "agetest_1.0-1_amd64.deb"
CURL_RETRIES = 40


def fail(message):
    sys.exit(f"FAIL: {message}")


class Upstream(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, status, body):
        super().__init__(("127.0.0.1", 0), Handler)
        self.status = status
        self.body = body
        self.requests = []
        threading.Thread(target=self.serve_forever, daemon=True).start()

    @property
    def url(self):
        return f"http://127.0.0.1:{self.server_address[1]}/ubuntu/{SNAPSHOT}"


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.server.requests.append(self.path)
        body = self.server.body if self.server.status == 200 else b"upstream says no\n"
        self.send_response(self.server.status)
        if self.server.status == 503:
            self.send_header("Retry-After", "1")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def build_deb(work):
    tree = work / "tree"
    (tree / "DEBIAN").mkdir(parents=True)
    (tree / "DEBIAN" / "control").write_text("Package: agetest\nVersion: 1.0-1\nArchitecture: amd64\nMaintainer: check <check@example.invalid>\nDescription: a check package\n")
    deb = work / DEB
    subprocess.run(["dpkg-deb", "--build", "--root-owner-group", str(tree), str(deb)], check=True, capture_output=True)
    return deb.read_bytes()


def write_pins(path, sha, name="agetest", version="1.0-1"):
    path.write_text(json.dumps({"snapshot_url": f"https://snapshot.ubuntu.com/ubuntu/{SNAPSHOT}", "packages": [
        {"name": name, "version": version, "path": f"pool/universe/a/agetest/{DEB}", "sha256": sha}]}))
    return path


def repo(tools):
    return tools / "downloads" / f"apt-{SNAPSHOT}"


def stage(pins, tools, url, home):
    env = {"PATH": os.environ["PATH"], "HOME": str(home)}
    if tools is not None:
        env["FBX_CI_TOOLS"] = str(tools)
    return subprocess.run([sys.executable, "-I", str(TOOL), "stage", "--pins", str(pins), "--base-url", url],
                          capture_output=True, text=True, timeout=300, env=env, check=False)


def last(r):
    lines = r.stderr.strip().splitlines()
    return lines[-1] if lines else "(nothing on stderr)"


def main():
    for tool in ("dpkg-deb", "curl", "sha256sum"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    problems = []
    passed = []
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        home = work / "home"
        home.mkdir()
        good = build_deb(work)
        sha = hashlib.sha256(good).hexdigest()
        pins = write_pins(work / "pins.json", sha)
        healthy = Upstream(200, good)
        down = Upstream(503, good)
        poisoned = Upstream(200, b"not the package")

        tools = work / "warm"
        r = stage(pins, tools, healthy.url, home)
        index = (repo(tools) / "Packages").read_text() if (repo(tools) / "Packages").is_file() else ""
        want = ("Package: agetest", "Version: 1.0-1", f"Filename: ./{DEB}", f"Size: {len(good)}", f"SHA256: {sha}")
        if r.returncode != 0 or not (repo(tools) / DEB).is_file() or (repo(tools) / DEB).read_bytes() != good or not all(w in index for w in want):
            problems.append(f"A.1: a cold cache and a healthy upstream did not stage the package and its index: exit {r.returncode}, index {index!r}: {last(r)}")
        else:
            r = stage(pins, tools, down.url, home)
            if r.returncode != 0 or down.requests:
                problems.append(f"A.1: a warm cache with the upstream answering 503 did not pass without asking it: exit {r.returncode}, {len(down.requests)} requests: {last(r)}")
            else:
                passed.append("A.1 a_warm_cache_needs_no_upstream: a warm cache passes with the upstream answering 503 and asks it nothing")

        tools = work / "cold"
        before = len(down.requests)
        r = stage(pins, tools, down.url, home)
        asked = len(down.requests) - before
        if r.returncode == 0 or "agetest 1.0-1" not in r.stderr or "503" not in last(r):
            problems.append(f"A.2: a cold cache and an upstream answering 503 did not fail naming the package and the upstream status: exit {r.returncode}: {last(r)}")
        elif asked != CURL_RETRIES + 1:
            problems.append(f"A.2: a cold cache and a 503 upstream made {asked} requests, not check/ci_download.sh's bounded {CURL_RETRIES + 1}")
        elif any(repo(tools).iterdir()):
            problems.append(f"A.2: a failed download left files: {sorted(p.name for p in repo(tools).iterdir())}")
        else:
            passed.append(f"A.2 a_cold_cache_and_a_503_names_the_package_and_status: exit {r.returncode} after {asked} requests, nothing cached; {last(r)}")

        tools = work / "altered"
        repo(tools).mkdir(parents=True)
        (repo(tools) / DEB).write_bytes(good[:-1] + bytes([good[-1] ^ 1]))
        r = stage(pins, tools, healthy.url, home)
        if r.returncode == 0 or "agetest 1.0-1" not in r.stderr or "SHA-256" not in last(r):
            problems.append(f"A.3: a cached .deb with an altered byte was not refused naming the package and the SHA-256: exit {r.returncode}: {last(r)}")
        elif (repo(tools) / DEB).exists():
            problems.append("A.3: a refused altered .deb stayed in the cache")
        else:
            r = stage(pins, tools, healthy.url, home)
            if r.returncode != 0 or (repo(tools) / DEB).read_bytes() != good:
                problems.append(f"A.3: the run after a refused altered .deb did not stage the pinned file: exit {r.returncode}: {last(r)}")
            else:
                passed.append("A.3 an_altered_cached_deb_is_refused: the altered file is refused naming the package and removed, and the next run stages the pinned file")

        tools = work / "poisoned"
        r = stage(pins, tools, poisoned.url, home)
        if r.returncode == 0 or "agetest 1.0-1" not in r.stderr or "SHA-256" not in last(r) or (repo(tools) / DEB).exists():
            problems.append(f"A.4: an upstream serving other bytes was not refused: exit {r.returncode}: {last(r)}")
        else:
            passed.append("A.4 an_upstream_serving_other_bytes_is_refused: nothing is cached and the package is named")

        for number, label, kwargs, said in (
            ("A.5", "the_deb_must_be_the_pinned_version", {"version": "9.9-9"}, ("9.9-9", "1.0-1")),
            ("A.6", "the_deb_must_be_the_pinned_package", {"name": "otherpkg"}, ("otherpkg", "agetest")),
        ):
            tools = work / number
            r = stage(write_pins(work / f"{number}.json", sha, **kwargs), tools, healthy.url, home)
            if r.returncode == 0 or not all(s in last(r) for s in said) or (repo(tools) / "Packages").exists():
                problems.append(f"{number}: a .deb whose control fields are agetest 1.0-1 was staged for a pin of {kwargs}: exit {r.returncode}: {last(r)}")
            else:
                passed.append(f"{number} {label}: {last(r)}")

        tools = work / "atomic"
        repo(tools).mkdir(parents=True)
        (repo(tools) / "Packages").write_text("an older index\n")
        os.link(repo(tools) / "Packages", repo(tools) / "Packages.reader")
        r = stage(pins, tools, healthy.url, home)
        names = sorted(p.name for p in repo(tools).iterdir())
        if r.returncode != 0 or f"SHA256: {sha}" not in (repo(tools) / "Packages").read_text():
            problems.append(f"A.7: staging over an older index failed: exit {r.returncode}: {last(r)}")
        elif (repo(tools) / "Packages.reader").read_text() != "an older index\n":
            problems.append("A.7: the index was rewritten in place, so a job reading the older index at that moment could read half of the new one")
        elif names != sorted([DEB, "Packages", "Packages.reader"]):
            problems.append(f"A.7: staging left other files beside the index: {names}")
        else:
            passed.append("A.7 the_index_is_replaced_whole: a reader of the older index keeps it whole and the new index takes its name in one step")

        r = stage(pins, None, healthy.url, home)
        left = sorted(str(p.relative_to(home)) for p in home.rglob("*"))
        if r.returncode == 0 or "FBX_CI_TOOLS" not in r.stderr or left:
            problems.append(f"A.8: staging with no FBX_CI_TOOLS did not fail naming it, or wrote under HOME: exit {r.returncode}, wrote {left}: {last(r)}")
        else:
            passed.append(f"A.8 no_tool_home_is_refused: {last(r)}")

        for server in (healthy, down, poisoned):
            server.shutdown()
    for line in passed:
        print(f"PASS {line}")
    if problems:
        for p in problems:
            print(f"FAIL {p}", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
