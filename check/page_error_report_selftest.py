import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "deploy" / "front" / "site"

HARNESS = r"""
const fs = require("fs");
const vm = require("vm");
const site = process.argv[2];
const report = fs.readFileSync(site + "/report.js", "utf8");
const calls = [];
let listeners = {};
const sandbox = {
  Date, Math, JSON, Map, Set, String, Number, RegExp, Object, Array, Promise, TypeError, Error,
  console,
  location: { hash: "" },
  document: { querySelector: () => ({ textContent: "Sign in" }) },
  fetch: async (url, init) => {
    calls.push({ url, init, body: init && init.body ? JSON.parse(init.body) : null });
    return { ok: true, status: 200, text: async () => "" };
  },
  addEventListener: (name, fn) => { listeners[name] = fn; },
  setTimeout,
};
sandbox.window = sandbox;
sandbox.window.fbxCurrentView = () => "trade";
vm.runInNewContext(report, sandbox);
function check(cond, msg) {
  if (!cond) throw new Error(msg);
}
function last() {
  return calls[calls.length - 1];
}
(async () => {
try {
  check(sandbox.window.fbxPageErrors, "report.js exposes window.fbxPageErrors");
  check(typeof listeners.error === "function", "report.js listens for error");
  check(typeof listeners.unhandledrejection === "function", "report.js listens for unhandledrejection");
  listeners.error({ error: { name: "TypeError", message: "boom someone@example.test https://x.test/p?token=abc <bad>\u0007" }, message: "ignored" });
  check(calls.length === 1, "a JavaScript error sends one report");
  let c = last();
  check(c.url === "/v1/page-error", "error report goes to /v1/page-error: " + c.url);
  check(c.init.method === "POST", "error report is POST");
  check(String(c.init.headers["Content-Type"]).toLowerCase() === "application/json", "error report is JSON");
  check(c.init.credentials === "omit", "error report sends no cookies: " + c.init.credentials);
  check(JSON.stringify(Object.keys(c.body).sort()) === JSON.stringify(["code", "message", "status", "view"]), "error report fields: " + Object.keys(c.body));
  check(c.body.view === "trade", "error report view: " + c.body.view);
  check(c.body.status === null && c.body.code === null, "a script error carries null status and code");
  check(/TypeError/.test(c.body.message) && /boom/.test(c.body.message), "error report keeps the error name and message: " + c.body.message);
  check(!/example\.test|@|token=|\/\/|<|>|\u0007/.test(c.body.message), "error report strips an address, a URL, markup and control characters: " + c.body.message);
  check(c.body.message.length <= 300, "error report message is capped at 300 characters");
  sandbox.window.fbxCurrentView = () => "sign-in";
  listeners.unhandledrejection({ reason: { name: "RangeError", message: "too many?" } });
  c = last();
  check(c.body.view === "sign-in", "an unhandled rejection keeps the current view: " + c.body.view);
  check(/RangeError/.test(c.body.message), "an unhandled rejection keeps its name: " + c.body.message);
  sandbox.window.fbxCurrentView = () => "Bad View<script>";
  sandbox.window.fbxPageErrors.requestFailed("POST", "/v1/orders/123456?token=secret#frag", 409, "book_full", "TypeError");
  c = last();
  check(c.body.status === 409 && c.body.code === "book_full", "a failed request keeps status and code: " + JSON.stringify(c.body));
  check(c.body.view === "bad-view-script" || /^[a-z-]{1,20}$/.test(c.body.view), "a bad view is reduced to a known shape: " + c.body.view);
  check(/POST/.test(c.body.message) && /\/v1\/orders\/:id/.test(c.body.message), "a failed request names its method and path shape: " + c.body.message);
  check(!/123456|token|secret|frag/.test(c.body.message), "a failed request drops ids and the query: " + c.body.message);
  sandbox.window.fbxCurrentView = () => "funds";
  sandbox.window.fbxPageErrors.requestFailed("GET", "/v1/balance", 0, "Not A Code", null);
  c = last();
  check(c.body.status === null && c.body.code === null, "an invalid status or code is null: " + JSON.stringify(c.body));
  const before = calls.length;
  sandbox.window.fbxPageErrors.reportPageError("the same error", 0, null);
  sandbox.window.fbxPageErrors.reportPageError("the same error", 0, null);
  check(calls.length === before + 1, "a duplicate report in the window is dropped");
  for (const [event, view] of [
    ["sign_up_opened", "sign-up"], ["sign_up_left", "signup-email"],
    ["sign_up_left", "signup-code"], ["sign_up_left", "signup-authenticator"],
    ["first_order_placed", "trade"], ["navigation_used", "funds"],
  ]) {
    sandbox.window.fbxPageErrors.reportEvent(event, view);
    const sent = last();
    check(sent.url === "/v1/page-error" && sent.init.credentials === "omit" &&
      sent.init.keepalive && sent.init.referrerPolicy === "no-referrer", "visitor events use anonymous keepalive");
    check(JSON.stringify(sent.body) === JSON.stringify({ message: event, view, status: null, code: "visitor_event" }),
      "visitor event carries only the fixed event and view in the page-error envelope");
  }
  const afterEvents = calls.length;
  sandbox.window.fbxPageErrors.reportEvent("free text", "trade");
  sandbox.window.fbxPageErrors.reportEvent("navigation_used", "private-view");
  check(calls.length === afterEvents, "visitor events reject unknown names and views");
  listeners.click({ target: { closest: () => ({ matches: () => false }) } });
  check(calls.length === afterEvents + 1 && last().body.message === "navigation_used" &&
    last().body.view === "funds", "activated navigation reports the view it started from");
  console.log("PASS: visitor events use the anonymous page-error path with fixed data and keepalive");
  sandbox.fetch = async () => { throw new Error("offline"); };
  var threw = false;
  try {
    sandbox.window.fbxPageErrors.reportPageError("a different error while offline", 0, null);
    await Promise.resolve();
  } catch (e) {
    threw = true;
  }
  check(!threw, "a failed report does not throw in the page");
  console.log("PASS: report.js sends page errors and failed requests to /v1/page-error with cleaned fields, capped length, dedupe and no cookies");
} catch (e) {
  console.log("FAIL: " + e.message);
  process.exit(1);
}
})();
"""


def fail(message):
    sys.exit(f"FAIL: {message}")


def main():
    node = shutil.which("node")
    if node is None:
        fail("node is required")
    report = SITE / "report.js"
    if not report.is_file():
        fail(f"{report} does not exist")
    index = (SITE / "index.html").read_text()
    app = (SITE / "app.js").read_text()
    report_at = index.find('src="/report.js"')
    app_at = index.find('src="/app.js"')
    if report_at < 0 or app_at < 0 or report_at > app_at:
        fail("index.html does not load /report.js before /app.js")
    if "window.fbxPageErrors" not in app or "window.fbxCurrentView" not in app:
        fail("app.js does not wire window.fbxPageErrors and window.fbxCurrentView")
    if "window.fbxPageErrors.requestFailed(" not in app:
        fail("app.js does not report failed requests")
    with tempfile.TemporaryDirectory() as tmp:
        harness = Path(tmp) / "harness.js"
        harness.write_text(HARNESS)
        r = subprocess.run([node, str(harness), str(SITE)], capture_output=True, text=True, timeout=60, check=False,
                           env={**os.environ, "PATH": "/usr/bin:/usr/local/bin:/home/oem/.local/bin:/bin:/usr/sbin:/sbin"})
    if r.returncode != 0 or "PASS: report.js" not in r.stdout:
        fail(f"report.js selftest failed ({r.returncode}): {(r.stdout + r.stderr)[-800:]}")
    print(r.stdout.strip())
    print("PASS: the page loads report.js first and app.js calls it")


if __name__ == "__main__":
    main()
