import json
import os
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
HELPER = HERE.parent / "deploy" / "aws" / "rollout" / "pilot_release.py"
REPO = "example/fbx-exchange"
TOKEN = "selftest-token"
OLD, NEW, NEWER = "1" * 40, "2" * 40, "3" * 40
LISTING = "/repos/example/fbx-exchange/deployments?environment=pilot&per_page=100&page=1"
PAGE2 = "/repos/example/fbx-exchange/deployments?environment=pilot&per_page=100&page=2"


def statuses(dep):
    return f"/repos/example/fbx-exchange/deployments/{dep}/statuses?per_page=100"


class Api(BaseHTTPRequestHandler):
    answers = {}
    seen = []

    def do_GET(self):
        Api.seen.append((self.path, self.headers.get("Authorization")))
        if self.headers.get("Authorization") != f"Bearer {TOKEN}":
            self.send_error(401)
            return
        answer = Api.answers.get(self.path)
        if answer is None or answer == 502:
            self.send_error(404 if answer is None else 502)
            return
        body = json.dumps(answer).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def git(root, *args, data=None):
    r = subprocess.run(["git", "-C", str(root), "-c", "user.name=t", "-c", "user.email=t@invalid", "-c", "commit.gpgsign=false", *args],
                       capture_output=True, text=True, input=data, check=False)
    if r.returncode != 0:
        sys.exit(f"FAIL: git {' '.join(args)}: {r.stderr.strip()}")
    return r.stdout.strip()


def repo(tmp, pointer):
    root = Path(tmp) / f"repo-{len(list(Path(tmp).iterdir()))}"
    git(tmp, "init", "-q", "-b", "main", str(root))
    if pointer is not None:
        (root / "deploy" / "aws").mkdir(parents=True)
        (root / "deploy" / "aws" / "pilot-release").write_text(pointer)
    (root / "README.md").write_text("selftest\n")
    git(root, "add", "-A")
    git(root, "commit", "-q", "-m", "selftest")
    (root / "deploy" / "aws" / "rollout").mkdir(parents=True, exist_ok=True)
    (root / "deploy" / "aws" / "rollout" / "pilot_release.py").write_bytes(HELPER.read_bytes())
    return root


def deployment(dep, sha):
    return {"id": dep, "sha": sha, "environment": "pilot", "payload": {"rollout": f"auto-{dep}", "from": OLD}}


def status(state, text):
    return {"state": state, "description": text, "environment": "pilot"}


def cases():
    yield "the newest deployment succeeded as a stack", f"{NEWER} deployment 3", OLD + "\n", {
        LISTING: [deployment(3, NEWER), deployment(2, NEW)],
        statuses(3): [status("success", "stack auto-3"), status("in_progress", "running auto-3")], PAGE2: []}, []
    yield "a page deployment after a stack one leaves the stack's commit", f"{NEW} deployment 2", OLD + "\n", {
        LISTING: [deployment(3, NEWER), deployment(2, NEW)],
        statuses(3): [status("success", "page auto-3"), status("in_progress", "running auto-3")],
        statuses(2): [status("success", "stack auto-2"), status("in_progress", "running auto-2")]}, []
    yield "a failed stack deployment is passed over", f"{NEW} deployment 2", OLD + "\n", {
        LISTING: [deployment(3, NEWER), deployment(2, NEW)],
        statuses(3): [status("failure", "failed auto-3 (exit 1)"), status("in_progress", "running auto-3")],
        statuses(2): [status("success", "stack auto-2")]}, []
    yield "a word that only starts with stack is not a stack deployment", f"{NEW} deployment 2", OLD + "\n", {
        LISTING: [deployment(3, NEWER), deployment(2, NEW)],
        statuses(3): [status("success", "stacked auto-3")],
        statuses(2): [status("success", "stack auto-2")]}, []
    yield "no deployment falls back to deploy/aws/pilot-release", f"{OLD} file HEAD", OLD + "\n", {LISTING: []}, []
    yield "declined deployments only: they are passed over and deploy/aws/pilot-release is read", f"{OLD} file HEAD", OLD + "\n", {
        LISTING: [deployment(3, NEWER), deployment(2, NEW)],
        statuses(3): [status("inactive", "declined auto-3 at C1: io-pressure"), status("in_progress", "running auto-3")],
        statuses(2): [status("inactive", "declined auto-2 at U3: refused"), status("in_progress", "running auto-2")], PAGE2: []}, []
    yield "page and failed deployments only: no fallback to the file once any pilot deployment exists", None, OLD + "\n", {
        LISTING: [deployment(3, NEWER), deployment(2, NEW)], statuses(3): [status("success", "page auto-3")],
        statuses(2): [status("failure", "failed auto-2 (exit 1)")], PAGE2: []}, []
    yield "the stack deployment on the second page of deployments", f"{OLD} deployment 7", NEWER + "\n", {
        LISTING: [deployment(100 + i, NEWER) for i in range(100)], **{statuses(100 + i): [status("success", "page auto")] for i in range(100)},
        PAGE2: [deployment(7, OLD)], statuses(7): [status("success", "stack auto-7")]}, []
    yield "the fallback reads the named ref", f"{OLD} file main", OLD + "\n", {LISTING: []}, ["--fallback", "main"]
    yield "no deployment and no file", None, None, {LISTING: []}, []
    yield "no deployment and a file that is not one commit", None, "main\n", {LISTING: []}, []
    yield "the deployments listing fails", None, OLD + "\n", {LISTING: 502}, []
    yield "a deployment's statuses are missing", None, OLD + "\n", {LISTING: [deployment(3, NEWER)], PAGE2: []}, []
    yield "a listing that is not a list", None, OLD + "\n", {LISTING: {"message": "Not Found"}}, []
    yield "a stack deployment whose sha is not a commit", None, OLD + "\n", {
        LISTING: [deployment(3, "main")], statuses(3): [status("success", "stack auto-3")], PAGE2: []}, []
    yield "extra arguments", None, OLD + "\n", {LISTING: []}, ["--fallback"]


def run(root, port, args, token=TOKEN):
    env = {k: v for k, v in os.environ.items() if k not in ("GH_TOKEN", "GITHUB_TOKEN")}
    env.update(GITHUB_API_URL=f"http://127.0.0.1:{port}", GITHUB_REPOSITORY=REPO)
    if token:
        env["GH_TOKEN"] = token
    return subprocess.run([sys.executable, "-I", str(root / "deploy" / "aws" / "rollout" / "pilot_release.py"), *args],
                          capture_output=True, text=True, env=env, timeout=60, check=False)


def main():
    fails, total = 0, 0
    server = ThreadingHTTPServer(("127.0.0.1", 0), Api)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    port = server.server_address[1]
    try:
        with tempfile.TemporaryDirectory() as tmp:
            for what, want, pointer, answers, args in cases():
                total += 1
                Api.answers = answers
                root = repo(tmp, pointer)
                r = run(root, port, args)
                ok = (r.returncode == 0 and r.stdout == want + "\n") if want else (r.returncode == 2 and not r.stdout and ("FAIL" in r.stderr or "usage:" in r.stderr))
                if not ok:
                    fails += 1
                    print(f"FAIL {what}: exit {r.returncode}, want {want or 'exit 2'}: {r.stdout.strip()} {r.stderr.strip()[-300:]}")
            total += 1
            Api.answers, Api.seen = {LISTING: []}, []
            r = run(repo(tmp, OLD + "\n"), port, [], token=None)
            if r.returncode != 2 or Api.seen:
                fails += 1
                print(f"FAIL with no token the helper exited {r.returncode} and asked the API {len(Api.seen)} time(s), want exit 2 and none")
    finally:
        server.shutdown()
    if fails:
        sys.exit(f"{fails} of {total} cases failed")
    print(f"PASS: pilot_release.py names the commit of the newest pilot deployment with a success status whose description starts with the word stack, "
          f"reading every page and passing over declined deployments (inactive, described as declined at a step), falls back to deploy/aws/pilot-release only when no pilot deployment exists at all, and exits 2 on any unreadable answer, a missing token or bad arguments ({total} cases, a local API stand-in)")


if __name__ == "__main__":
    main()
