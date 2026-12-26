import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import waits

fails = 0


def check(what, ok):
    global fails
    if not ok:
        fails += 1
        print(f"FAIL: {what}")


records = [
    {"method": "GET", "path": f"/v1/history/{i}", "at": 100.0 + i, "status": 200, "finished": 100.2 + i, "done": 100.2 + i, "error": None}
    for i in range(20)
] + [
    {"method": "POST", "path": "/v1/keys", "at": 130.0, "status": None, "finished": None, "done": None, "error": None},
    {"method": "DELETE", "path": "/v1/orders", "at": 131.0, "status": None, "finished": None, "done": 131.5, "error": "net::ERR_ABORTED"},
]
console = [f"line {i}" for i in range(15)]
lines = waits.describe(
    records,
    now=160.5,
    status="wait for your last request's answer",
    holds={"__hold": "write", "__held": 0, "__holdSend": None, "__sendHeld": 0},
    console=console,
)
text = "\n".join(lines)
check("an unanswered request is named, with how long ago it was sent", "POST /v1/keys sent 30.5 s ago: no answer" in text)
check("a failed request is named with its error", "DELETE /v1/orders sent 29.5 s ago: failed after 0.5 s: net::ERR_ABORTED" in text)
check("an answered request shows its status and its time", "GET /v1/history/19 sent 41.5 s ago: 200 after 0.2 s" in text)
check("only the last 12 requests are listed", "/v1/history/9 " not in text and "/v1/history/10 " in text)
check("the page's status line is shown", "status line: wait for your last request's answer" in text)
check("the fetch hook's state is shown", "__hold=write" in text and "__held=0" in text)
check("the last 10 console lines are shown, and no older one", "console: line 14" in text and "console: line 5" in text and "console: line 4" not in text)
old = [{"method": "POST", "path": "/v1/keys", "at": 10.0, "status": None, "finished": None, "done": None, "error": None}] + [
    {"method": "GET", "path": f"/v1/balance?poll={i}", "at": 20.0 + i, "status": 200, "finished": 20.1 + i, "done": 20.1 + i, "error": None}
    for i in range(30)
]
polled = "\n".join(waits.describe(old, now=50.0, status="", holds={}, console=[]))
check("an unanswered request older than the latest ones is still listed", "POST /v1/keys sent 40.0 s ago: no answer" in polled)
secret = "4f" * 32
private = "\n".join(waits.describe(
    [{"method": "GET", "path": "/auth/self-service/logout?token=abcDEF123456789xyz", "at": 1.0, "status": None, "finished": None, "done": None, "error": None}],
    now=2.0, status="", holds={}, console=[f"made key {secret}"],
))
check("a request's query string is never printed", "token=" not in private and "/auth/self-service/logout sent" in private)
check("a long token in the console is redacted", secret not in private and "[redacted]" in private)
many = [{"method": "POST", "path": f"/v1/orders/{i}", "at": float(i), "status": None, "finished": None, "done": None, "error": None} for i in range(15)] + [
    {"method": "GET", "path": "/v1/balance", "at": 20.0 + i, "status": 200, "finished": 20.1 + i, "done": 20.1 + i, "error": None}
    for i in range(12)
]
listed = "\n".join(waits.describe(many, now=40.0, status="", holds={}, console=[]))
check("every unanswered request is listed, however many", all(f"POST /v1/orders/{i} sent" in listed for i in range(15)))
loading = "\n".join(waits.describe(
    [{"method": "POST", "path": "/v1/keys", "at": 1.0, "status": 200, "finished": None, "done": 1.5, "error": None}] + [
        {"method": "GET", "path": "/v1/balance", "at": 2.0 + i, "status": 200, "finished": 2.1 + i, "done": 2.1 + i, "error": None}
        for i in range(12)
    ],
    now=40.0, status="", holds={}, console=[],
))
check("a request whose headers came but whose body did not is listed as unfinished", "POST /v1/keys sent 39.0 s ago: 200 headers after 0.5 s, body not finished" in loading)
check("no request recorded is said plainly", "no request recorded" in "\n".join(waits.describe([], now=1.0, status="", holds={}, console=[])))
fresh = "Funds last updated 12:00:00 UTC; retrying."
check("a_stale_line_shown_29_seconds_after_the_shown_time_fails", waits.since_updated(fresh, 12 * 3600 + 29) < 30)
check("one_shown_30_seconds_after_passes", waits.since_updated(fresh, 12 * 3600 + 30) >= 30)
check("a_midnight_wrap_is_handled", waits.since_updated("Funds last updated 23:59:50 UTC; retrying.", 10) == 20)
if fails:
    sys.exit(f"{fails} failed")
print("PASS: a timed-out wait names the last requests (unanswered, failed or answered, with times), the status line, the fetch hook's state and the last console lines")
