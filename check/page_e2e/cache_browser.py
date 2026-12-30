import hashlib
import json
import os
import re
import sys

from playwright.sync_api import sync_playwright

BASE = "http://127.0.0.1:8081"
OLD_LAST_MODIFIED = os.environ["FBX_CACHE_LAST_MODIFIED"]
FACTS = """() => ({
  html: document.title,
  color_bg: getComputedStyle(document.documentElement).getPropertyValue("--color-bg").trim().toUpperCase(),
  js: document.documentElement.dataset.fbxRelease || null,
})"""
TAKEN = """() => performance.getEntriesByType("resource")
  .filter((e) => /\\/app\\.(css|js)(\\?|$)/.test(e.name))
  .map((e) => ({name: e.name.replace(location.origin, ""), transfer: e.transferSize, body: e.decodedBodySize}))"""
VERSIONED = re.compile(r"^(/[^?#]+)\?v=([0-9a-f]{64})$")
failures = []


def say(*words):
    print("CACHE", *words, flush=True)


def need(ok, what):
    say("PASS" if ok else "FAIL", what)
    if not ok:
        failures.append(what)


def swap(name):
    print(f"SWAP {name}", flush=True)
    answer = sys.stdin.readline().strip()
    if answer != f"SWAPPED {name}":
        say("FAIL", f"the host answered {answer!r} to the swap to {name}")
        sys.exit(1)


def release_of(facts, releases):
    for name, want in releases.items():
        if facts == want:
            return name
    return None


def opened(ctx):
    page = ctx.new_page()
    page.goto("/")
    return page


def old_premise(page):
    answer = page.request.get("/app.css")
    got = (answer.status, answer.headers.get("cache-control"), answer.headers.get("last-modified"))
    need(got == (200, None, OLD_LAST_MODIFIED),
         f"the release before this fix serves /app.css with no Cache-Control and Last-Modified {OLD_LAST_MODIFIED}: {got}")


def from_cache(ctx, how):
    probe = opened(ctx)
    taken = probe.evaluate(TAKEN)
    probe.close()
    names = sorted(t["name"] for t in taken)
    cached = names == ["/app.css", "/app.js"] and all(t["transfer"] == 0 and t["body"] > 0 for t in taken)
    need(cached, f"old -> b, before the swap ({how}): another tab takes /app.css and /app.js from the browser's cache "
                 f"(transferSize 0, body read): {taken}")
    if not cached:
        say("RESULT", "FAIL", "the browser did not cache the old release, so the swap would prove nothing")
        sys.exit(1)


def scenario(browser, first, releases):
    swap(first)
    held = {}
    for how in ("reload", "new tab"):
        ctx = browser.new_context(base_url=BASE, color_scheme="light")
        page = opened(ctx)
        got = page.evaluate(FACTS)
        need(got == releases[first], f"{first} -> b, before the swap ({how}): the page is release {first}: {got}")
        held[how] = (ctx, page)
    if first == "old":
        old_premise(held["reload"][1])
        for how, (ctx, _) in held.items():
            from_cache(ctx, how)
    swap("b")
    ctx, page = held["reload"]
    page.reload()
    got = page.evaluate(FACTS)
    need(got == releases["b"],
         f"{first} -> b, ordinary reload: the new HTML runs with the new stylesheet (--color-bg {releases['b']['color_bg']}) "
         f"and the new app.js: {got}")
    ctx.close()
    ctx, page = held["new tab"]
    tab = opened(ctx)
    got = tab.evaluate(FACTS)
    shown = release_of(got, releases)
    if first == "old":
        need(shown in ("old", "b"),
             f"{first} -> b, new tab: the page's HTML, stylesheet and app.js are one release; it showed release {shown}: {got}")
    else:
        need(got == releases["b"], f"{first} -> b, new tab: the new HTML runs with the new stylesheet and the new app.js: {got}")
    ctx.close()


def fingerprints(browser):
    ctx = browser.new_context(base_url=BASE)
    page = ctx.new_page()
    index = page.request.get("/")
    need(index.headers.get("cache-control") == "no-cache", f"/ carries Cache-Control no-cache: {index.headers.get('cache-control')!r}")
    markup = re.sub(r'<header\b[^>]*>.*?</header>', "", index.text(), flags=re.S)
    refs = re.findall(r'(?:href|src)="(/[^"]*)"', markup)
    plain = sorted({VERSIONED.match(r).group(1) if VERSIONED.match(r) else r for r in refs})
    need({"/app.css", "/app.js"} <= set(plain), f"index.html loads /app.css and /app.js: {plain}")
    for ref in refs:
        found = VERSIONED.match(ref)
        if not found:
            need(False, f"index.html names {ref} without ?v=<sha256>")
            continue
        answer = page.request.get(found.group(1))
        digest = hashlib.sha256(answer.body()).hexdigest()
        need(answer.status == 200 and digest == found.group(2),
             f"{ref}: the file served at {found.group(1)} answers {answer.status} with sha256 {digest}")
        need(answer.headers.get("cache-control") == "no-cache",
             f"{found.group(1)} carries Cache-Control no-cache: {answer.headers.get('cache-control')!r}")
    css = page.request.get("/app.css")
    again = page.request.get("/app.css", headers={"If-None-Match": css.headers.get("etag", "")})
    got = (again.status, again.headers.get("cache-control"))
    need(css.headers.get("etag") and got == (304, "no-cache"),
         f"/app.css asked again with its ETag {css.headers.get('etag')} answers 304 with Cache-Control no-cache: {got}")
    missing = page.request.get("/missing.css")
    got = (missing.status, missing.headers.get("cache-control"))
    need(got == (404, "no-cache"), f"a missing file of the site answers 404 with Cache-Control no-cache: {got}")
    for path in ("/v1/session", "/auth/sessions/whoami"):
        answer = page.request.get(path)
        control = answer.headers.get("cache-control")
        need(control != "no-cache", f"{path} (no exchange behind this front) answers {answer.status} with Cache-Control {control!r}, "
                                    "not the page files' no-cache")
    ctx.close()


def main():
    releases = json.loads(os.environ["FBX_CACHE_RELEASES"])
    with sync_playwright() as p:
        browser = p.chromium.launch()
        scenario(browser, "old", releases)
        scenario(browser, "a", releases)
        fingerprints(browser)
        browser.close()
    say("RESULT", "FAIL" if failures else "PASS", f"{len(failures)} failure(s)")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
