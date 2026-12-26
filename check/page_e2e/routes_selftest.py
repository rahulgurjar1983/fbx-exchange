import sys
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import routes

fails = 0
STEP_S = 0.01
LIMIT_S = 5


def check(what, ok):
    global fails
    if not ok:
        fails += 1
        print(f"FAIL {what}")


class Handled(Exception):
    pass


class FakeRoute:
    def __init__(self, page):
        self.page = page
        self.handled = None
        self.fetched = threading.Event()

    def fetch(self):
        self.page.in_flight.add(self)
        self.page.answers.wait(LIMIT_S)
        self.fetched.set()
        return {"entries": []}

    def finish(self, how):
        self.page.in_flight.discard(self)
        if self.handled is not None:
            raise Handled("Route is already handled!")
        self.handled = how

    def fulfill(self, **kw):
        self.finish("fulfilled")

    def fallback(self):
        self.finish("fallback")


class FakePage:
    def __init__(self):
        self.handlers = []
        self.in_flight = set()
        self.answers = threading.Event()
        self.errors = []
        self.unrouted_with_in_flight = None

    def route(self, pattern, handler):
        self.handlers.append((pattern, handler))

    def unroute(self, pattern, handler=None):
        self.unrouted_with_in_flight = len(self.in_flight)
        for r in list(self.in_flight):
            r.handled = "continued by the unroute"
        self.handlers = [(p, h) for p, h in self.handlers if p != pattern or (handler is not None and h != handler)]

    def wait_for_timeout(self, ms):
        self.answers.set()
        time.sleep(ms / 1000)

    def request(self, pattern):
        route = FakeRoute(self)
        matching = [h for p, h in self.handlers if p == pattern]

        def run():
            try:
                if matching:
                    matching[0](route)
                else:
                    route.finish("continued")
            except Handled as e:
                self.errors.append(str(e))

        t = threading.Thread(target=run, daemon=True)
        t.start()
        return route, t


def until(cond):
    deadline = time.monotonic() + LIMIT_S
    while not cond():
        if time.monotonic() > deadline:
            return False
        time.sleep(STEP_S)
    return True


def plant(route):
    route.fetch()
    route.fulfill(json={"entries": ["planted"]})


page = FakePage()
page.route("history", plant)
route, t = page.request("history")
until(lambda: route in page.in_flight)
page.unroute("history")
page.answers.set()
t.join(LIMIT_S)
check(f"the stand-in page reproduces the race: a plain unroute while the handler fetches continues the route and its fulfill fails: {page.errors}", page.errors == ["Route is already handled!"])

page = FakePage()
held = routes.hold(page, "history", plant)
route, t = page.request("history")
until(lambda: route in page.in_flight)
routes.release(page, "history", held, limit_s=LIMIT_S)
t.join(LIMIT_S)
check(f"release waits for a handler still fetching: no error {page.errors}, the handler fulfilled ({route.handled!r}) and nothing was in flight at the unroute ({page.unrouted_with_in_flight})",
      page.errors == [] and route.handled == "fulfilled" and page.unrouted_with_in_flight == 0)
check("release removes the handler", page.handlers == [])

page = FakePage()
called = []
held = routes.hold(page, "history", lambda route: called.append(route))
held.closing = True
route, t = page.request("history")
t.join(LIMIT_S)
check(f"a request that arrives once release has begun falls back without calling the handler: {route.handled!r}, handler called {len(called)} times",
      route.handled == "fallback" and called == [])

page = FakePage()
held = routes.hold(page, "history", lambda route: until(lambda: False) or route.fulfill())
route, t = page.request("history")
until(lambda: held.busy == 1)
try:
    routes.release(page, "history", held, limit_s=0.2)
    check("release of a handler that never finishes fails", False)
except TimeoutError as e:
    check(f"the timeout names the route pattern: {e}", "history" in str(e))
check("a handler that never finished is still routed, not unrouted under it", len(page.handlers) == 1)

page = FakePage()
seen = []
held = routes.hold(page, "history", lambda route: seen.append(route) or route.fulfill())
route, t = page.request("history")
t.join(LIMIT_S)
check(f"a held handler gets the route and answers it: {route.handled!r}", seen == [route] and route.handled == "fulfilled" and held.busy == 0)

if fails:
    sys.exit(f"{fails} failed")
print("PASS: a route handler is released only once no call of it is still fetching, a request that comes after release began falls back untouched, a handler that never finishes fails release naming its route, and a plain unroute under a fetching handler is shown to break its fulfill")
