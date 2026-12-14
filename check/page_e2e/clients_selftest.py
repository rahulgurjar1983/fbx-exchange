import http.server
import json
import sys
import threading
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent))
import clients
import kratos_flows

BUDGET = HERE.parent.parent / "crates" / "fbx-budget" / "src" / "lib.rs"
fails = 0


def check(what, ok):
    global fails
    if not ok:
        fails += 1
        print(f"FAIL {what}")


class Stand(http.server.BaseHTTPRequestHandler):
    answers = []
    asked = []

    def log_message(self, *args):
        pass

    def reply(self):
        Stand.asked.append((self.command, self.path))
        status, body, headers = Stand.answers.pop(0) if Stand.answers else (200, {"account": "a" * 32}, {})
        raw = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        for k, v in headers.items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(raw)

    do_GET = reply
    do_POST = reply


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Stand)
threading.Thread(target=server.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{server.server_address[1]}"

text = BUDGET.read_text()
retry_after, longest = clients.budget_seconds(text, "RETRY_AFTER"), clients.budget_seconds(text, "RETRY_AFTER_HELD")
check(f"RETRY_AFTER is 2 s and RETRY_AFTER_HELD 60 s in the budget: {retry_after} {longest}", (retry_after, longest) == (2.0, 60.0))
check("the tries are the budget's longest wait over its retry wait", clients.tries(text) == 30)
check("another budget gives other tries", clients.tries(text.replace("ms(60_000)", "ms(10_000)")) == 5)
try:
    clients.budget_seconds("pub const RETRY_AFTER: Duration = ms(1);\npub const RETRY_AFTER: Duration = ms(2);\n", "RETRY_AFTER")
    check("a budget naming RETRY_AFTER twice is refused", False)
except ValueError:
    pass

OPENING = (503, {"code": "opening", "message": "the account is being opened; ask again shortly", "outcome": "unknown"}, {"Retry-After": "0"})
RESUMING = (503, {"code": "resuming", "outcome": "not_applied"}, {"Retry-After": "0"})
PAUSED = (503, {"code": "records_unavailable", "outcome": "not_applied"}, {"Retry-After": "0"})
LIMITED = (429, {"code": "rate_limited"}, {"Retry-After": "0"})
STOPPED = (503, {"code": "stopped", "outcome": "unknown"}, {"Retry-After": "0"})

for name, refusal in (("opening", OPENING), ("resuming", RESUMING), ("records_unavailable", PAUSED), ("429", LIMITED)):
    Stand.answers, Stand.asked = [refusal, refusal], []
    c = kratos_flows.Client(base)
    status, answer = c.ready("GET", "/v1/session", tries=30, wait=0)
    check(f"a session read answered {name} twice is asked again and answered: {status} {answer} after {len(Stand.asked)} asks",
          status == 200 and len(Stand.asked) == 3)

Stand.answers, Stand.asked = [OPENING, OPENING], []
status, answer = kratos_flows.Client(base).call("GET", "/v1/session")
check(f"one plain call takes the first answer, as the old check did: {status}", status == 503 and answer["code"] == "opening")

Stand.answers, Stand.asked = [STOPPED], []
status, answer = kratos_flows.Client(base).ready("GET", "/v1/session", tries=30, wait=0)
check(f"a 503 that is not one of the catching-up answers is given back at once: {status} {answer}", status == 503 and len(Stand.asked) == 1)

Stand.answers, Stand.asked = [OPENING] * 5, []
status, answer = kratos_flows.Client(base).ready("GET", "/v1/session", tries=3, wait=0)
check(f"the tries bound the asks and the last answer is given back: {status} {len(Stand.asked)}", status == 503 and len(Stand.asked) == 3)

asked = []
status, answer, _ = clients.until_answered(lambda: (asked.append(1), (503, {"code": "opening"}, {"Retry-After": "0"}))[1] if len(asked) < 2 else (200, {}, {}), tries=30, wait=0)
check("until_answered asks until a non-retryable answer", status == 200 and len(asked) == 2)
check("Retry-After in whole seconds is the wait", clients.wait_s({"retry-after": "3"}, 2.0) == 3.0)
check("no Retry-After waits the budget's retry wait", clients.wait_s({}, 2.0) == 2.0)

CLEARED = 584620.0
post = lambda at, outcome, act="passed": {"sent": at, "act": act, "outcome": outcome}
recorded_315 = [post(584622.753505862, 401), post(584622.766233432, 401), post(584619.9, "failed", "caddy_502")]
check("run 315's posts (two 401 and a cut post sent before the change) keep the invariant",
      clients.old_session_order_problems(recorded_315, CLEARED) == [])
check("a post after the change that never completes keeps the invariant",
      clients.old_session_order_problems([post(584621.0, "failed")], CLEARED) == [])
check("a post after the change still open at the end keeps the invariant",
      clients.old_session_order_problems([post(584621.0, None)], CLEARED) == [])
check("an order post after the change answered 200 breaks the invariant",
      clients.old_session_order_problems([post(584621.0, 200)], CLEARED) != [])
check("an order post after the change answered 503 breaks the invariant (only 401 or never completing)",
      clients.old_session_order_problems([post(584621.0, 503)], CLEARED) != [])
check("an order post before the change answered 200 is not the old session's after the change",
      clients.old_session_order_problems([post(584619.0, 200)], CLEARED) == [])

submitted, accepted = 100.0, 103.0
check("the other page's reads that lose access a moment before the changing page sees Kratos's answer still pass",
      clients.other_session_reads_problem([(101.0, 200), (102.999, 401)], submitted, accepted) is None)
check("the other page's read sent just before the submission and answered 401 after the change still passes",
      clients.other_session_reads_problem([(99.5, 401)], submitted, accepted) is None)
check("the other page's reads that never answer 401 fail",
      clients.other_session_reads_problem([(101.0, 200), (102.0, 200)], submitted, accepted) is not None)
check("the other page's read answered 200 after its first 401 fails",
      clients.other_session_reads_problem([(101.0, 401), (102.0, 200)], submitted, accepted) is not None)
check("the other page's read answered 200 after a 401 sent before the submission fails",
      clients.other_session_reads_problem([(99.5, 401), (101.0, 200)], submitted, accepted) is not None)
check("the other page's read answered 200 after Kratos answered the change fails",
      clients.other_session_reads_problem([(101.0, 200), (104.0, 200), (105.0, 401)], submitted, accepted) is not None)
check("the other page's read before the submission was sent does not count as one after it",
      clients.other_session_reads_problem([(99.0, 200)], submitted, accepted) is not None)
check("the other page's rate-limited read before its first 401 is retried, not a failure",
      clients.other_session_reads_problem([(101.0, 429), (102.0, 401)], submitted, accepted) is None)
check("the other page's read answered records-unavailable 503 before its first 401 is retried, not a failure",
      clients.other_session_reads_problem([(101.0, 503), (102.0, 401)], submitted, accepted) is None)
check("the other page's read answered a status neither 200 nor retried before its first 401 fails",
      clients.other_session_reads_problem([(101.0, 400), (102.0, 401)], submitted, accepted) is not None)

server.shutdown()
if fails:
    sys.exit(f"{fails} failed")
print("PASS: checks ask again on opening, resuming, records_unavailable and 429 as the page does, up to the budget's RETRY_AFTER_HELD over RETRY_AFTER tries, take any other answer at once, judge the old session's order posts after a password change one by one (each answered 401 or never completed), and judge a second signed-in page's reads after a change without comparing clocks taken on different sides of the answer: 200 only until the first 401 (a rate-limited or server-error read before it is retried, not a failure), at least one 401 counting one sent before the submission mark, only 401 after it, and 401 for any read that begins after Kratos answered")
