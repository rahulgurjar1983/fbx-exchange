import time

SETTLE_S = 30
STEP_MS = 50


class Held:
    def __init__(self, handler):
        self.handler = handler
        self.busy = 0
        self.closing = False

    def handle(self, route):
        if self.closing:
            route.fallback()
            return
        self.busy += 1
        try:
            self.handler(route)
        finally:
            self.busy -= 1


def hold(page, pattern, handler):
    held = Held(handler)
    page.route(pattern, held.handle)
    return held


def release(page, pattern, held, limit_s=SETTLE_S):
    held.closing = True
    deadline = time.monotonic() + limit_s
    while held.busy:
        if time.monotonic() > deadline:
            raise TimeoutError(f"a handler of the route {pattern} was still running {limit_s} s after its release began")
        page.wait_for_timeout(STEP_MS)
    page.unroute(pattern, held.handle)
