import json
import os
import socket
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.dont_write_bytecode = True
os.environ["FBX_RIG_DIR"] = tempfile.mkdtemp()
sys.path.insert(0, str(Path(__file__).resolve().parent))
import rehearsal as r

GOOD = {
    "R1": lambda: r.verify_r1("status: disabled"),
    "R2": lambda: r.verify_r2(0, {"head": "g:3:h", "checkpoint": "g:1:a", "records": 2, "segments": 1, "limit": 350000}, "g:3:h"),
    "R3": lambda: r.verify_r3([], "/rig/operator/invites"),
    "R4": lambda: r.verify_r4(0, "unsealed secrets/x.tar.age into /s: 15 files", True),
    "R5": lambda: r.verify_r5(0, "P00 INFO: restore command end: completed successfully\nrestored into g14r_postgres in 40.0 s"),
    "R6": lambda: r.verify_r6("f", 0, "90103"),
    "R7": lambda: r.verify_r7(0, "g:3:h", "g:3:h"),
    "R7b": lambda: r.verify_r7b(0, {"suspended": 6}, 0, "0"),
    "R8": lambda: r.verify_r8(0, "lost-owner aa opened at 5 after the database cut 4\nPASS 2 accounts", ["aa"]),
    "R9a": lambda: r.verify_r9a(200, {"reply": "accepted"}),
    "R9": lambda: r.verify_r9({"a": 200, "b": 204}, {"a": 200, "b": (200, 204)}),
    "R9b": lambda: r.verify_r9b(True),
    "R10": lambda: r.verify_r10(0, "backup command end: completed successfully", 0),
    "P": lambda: r.verify_p([]),
}
PLANTED = {
    "R1": lambda: r.verify_r1("status: enabled"),
    "R2": lambda: r.verify_r2(0, {"head": "g:2:x", "checkpoint": "g:1:a", "records": 1, "segments": 1, "limit": 350000}, "g:3:h"),
    "R3": lambda: r.verify_r3(["g14r_postgres"], "/rig/operator/invites"),
    "R4": lambda: r.verify_r4(0, "unsealed secrets/x.tar.age into /s: 15 files", False),
    "R5": lambda: r.verify_r5(0, ""),
    "R6": lambda: r.verify_r6("f", 1, 'database "journal" does not exist'),
    "R7": lambda: r.verify_r7(0, "g:2:x", "g:3:h"),
    "R7b": lambda: r.verify_r7b(0, {"suspended": 6}, 0, "1"),
    "R8": lambda: r.verify_r8(1, "account aa identity none kratos no\nFAIL aa has 0 owner rows", ["aa"]),
    "R9a": lambda: r.verify_r9a(503, {"code": "records_unavailable"}),
    "R9": lambda: r.verify_r9({"late revoked key (u3), after": 200}, {"late revoked key (u3), after": 401}),
    "R9b": lambda: r.verify_r9b(False),
    "R10": lambda: r.verify_r10(0, "verification failed", 0),
    "P": lambda: r.verify_p(["1 balance differences"]),
}
failures = 0
for status, answer, passed in (
    (409, {"code": "refused", "reason": "the rail stays paused until this exchange finishes checking the archive from the beginning"}, True),
    (409, {"code": "refused", "reason": "the signatures do not verify"}, False),
    (503, {"code": "stopped"}, False),
    (200, {"position": {"seq": 4}}, False),
):
    try:
        r.require_pending_resume_refusal(status, answer)
    except (r.StopLine, AttributeError):
        accepted = False
    else:
        accepted = True
    if accepted != passed:
        failures += 1
        print(f"FAIL R13: operator response {status} {answer!r} gave {accepted}")

for walked, passed in ((None, False), ("g:2:x", False), ("g:3:h", True), ("g:4:y", True)):
    try:
        r.verify_rail_release("g:3:h", walked)
    except (r.StopLine, AttributeError):
        accepted = False
    else:
        accepted = True
    if accepted != passed:
        failures += 1
        print(f"FAIL R13: full-walk result {walked!r} gave rail release {accepted}")
for step in GOOD:
    try:
        GOOD[step]()
    except r.StopLine as e:
        failures += 1
        print(f"FAIL {step}: a good observation stopped: {e}")
    try:
        PLANTED[step]()
        failures += 1
        print(f"FAIL {step}: a planted failure did not stop")
    except r.StopLine:
        print(f"PASS {step}: a planted failure stops")
ran = []
order = ["R1", "R3", "R4", "R5", "R6", "R7", "R2", "R7b", "R8", "R9", "R9a", "R9b", "P", "R10"]


def stepper(name, planted):
    def step():
        ran.append(name)
        if name == planted:
            PLANTED[name]()
    return step


r.STEPS.parent.mkdir(parents=True, exist_ok=True)
for planted in order:
    ran.clear()
    try:
        r.restore_steps([(n, stepper(n, planted)) for n in order])
        failures += 1
        print(f"FAIL driver: a planted {planted} did not end the restore")
    except SystemExit as e:
        after = ran[ran.index(planted) + 1:]
        if after or "STOP at " + planted not in str(e):
            failures += 1
            print(f"FAIL driver: after a planted {planted} these still ran: {after}")
        elif order.index(planted) < order.index("R9a") and "R9a" in ran:
            failures += 1
            print(f"FAIL driver: a failed {planted} reached serving")
        else:
            print(f"PASS driver: a planted {planted} stops the restore; nothing after it runs, serving included")


class Standby(BaseHTTPRequestHandler):
    def reply(self, code):
        self.send_response(503)
        self.end_headers()
        self.wfile.write(json.dumps({"code": code}).encode())

    def do_GET(self):
        self.reply("markets")

    def do_POST(self):
        self.reply("standby" if self.path == "/v1/orders" and self.headers["fbx-generation"] == generation else "wrong-probe")


generation = "01" * 16
key = r.STEPS.parent / "test-key.json"
key.write_text(json.dumps({"account": "02" * 16, "id": "03" * 16, "scope": "trade", "secret": "04" * 32}))
key.chmod(0o600)
extra_orders = r.growth_order_ids({"orders": [{"id": 5}, {"id": 7}, {"id": 9}]}, [{"order": 5}, {"order": 9}])
if extra_orders != [7]:
    failures += 1
    print(f"FAIL growth cleanup: expected to cancel only order 7, got {extra_orders}")
else:
    print("PASS growth cleanup: seeded resting orders survive")
with ThreadingHTTPServer(("127.0.0.1", 0), Standby) as server:
    worker = threading.Thread(target=server.serve_forever)
    worker.start()
    try:
        refused = r.fbx_request.signed(f"http://127.0.0.1:{server.server_port}", key, "POST", "/v1/orders", b"{}", generation=generation)
        if refused != (503, {"code": "standby"}):
            failures += 1
            print(f"FAIL old-host probe: expected the order refusal, got {refused}")
        else:
            print("PASS old-host probe: the order is sent even when markets cannot serve")
    finally:
        server.shutdown()
        worker.join()
class StartingAuth(BaseHTTPRequestHandler):
    requests = 0

    def do_GET(self):
        type(self).requests += 1
        if self.path == "/sessions/whoami" and self.headers.get("Cookie") == "session=test":
            if self.requests == 1:
                self.connection.shutdown(socket.SHUT_RDWR)
                return
            self.send_response(401 if self.requests == 2 else 200)
        else:
            self.send_response(400)
        self.end_headers()


with ThreadingHTTPServer(("127.0.0.1", 0), StartingAuth) as server:
    worker = threading.Thread(target=server.serve_forever)
    worker.start()
    try:
        auth = f"http://127.0.0.1:{server.server_port}"
        assert r.old_session_status(auth, {"session": "test"}) == 401
        assert StartingAuth.requests == 2
        assert r.old_session_status(auth, {"session": "test"}) == 200
        assert StartingAuth.requests == 3
        print("PASS R9 retries a transport failure and keeps the first HTTP verdict")
    finally:
        server.shutdown()
        worker.join()

class Readiness(BaseHTTPRequestHandler):
    paths = []

    def do_GET(self):
        self.paths.append(self.path)
        if self.path == "/v1/markets":
            first = self.paths.count(self.path) == 1
            status, body = (503, {"code": "resuming"}) if first else (200, {"generation": generation})
        else:
            status, body = 401, {}
        self.send_response(status)
        self.end_headers()
        self.wfile.write(json.dumps(body).encode())


with ThreadingHTTPServer(("127.0.0.1", 0), Readiness) as server:
    worker = threading.Thread(target=server.serve_forever)
    worker.start()
    try:
        base = f"http://127.0.0.1:{server.server_port}"
        r.wait_for_recovery_ready(base, generation, time.monotonic() + 3)
        assert Readiness.paths == ["/v1/markets", "/v1/markets", "/auth/sessions/whoami"]
        try:
            r.wait_for_recovery_ready(base, "02" * 16, time.monotonic() + 3)
        except r.StopLine:
            assert Readiness.paths[-1] == "/v1/markets"
        else:
            raise AssertionError("R9 accepted a different generation")
        print("PASS R9 waits for HTTP during startup and refuses another generation")
    finally:
        server.shutdown()
        worker.join()

if failures:
    sys.exit(f"{failures} failed")
