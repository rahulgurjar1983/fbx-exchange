import contextlib
import functools
import hashlib
import http.client
import http.server
import re
import shutil
import subprocess
import sys
import tempfile
from threading import Thread
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "deploy" / "front" / "fingerprint.sh"
SITE = ROOT / "deploy" / "front" / "site"
TOOLS = ("sh", "sha256sum", "find", "sed", "grep", "sort", "cut")
HEADER = re.compile(r"<header\b[^>]*>.*?</header>", re.S | re.I)
SCRIPT_TEXT = re.compile(r"<script\b[^>]*>.*?</script>", re.S | re.I)
VERSION = re.compile(r"\?v=[0-9a-f]{64}")
AGENT_TELL = "Read https://pilot.fbatchex.com/skill.md and trade on FbatchEx (test money only)."


def fail(message):
    sys.exit(f"FAIL: {message}")


def replaced(name, old, new):
    def plant(site):
        path = site / name
        text = path.read_text()
        if text.count(old) != 1:
            fail(f"the planted break expects {old!r} once in {name}")
        path.write_text(text.replace(old, new))
    return plant


def appended(name, text):
    def plant(site):
        with open(site / name, "a") as f:
            f.write(text)
    return plant


def added(name, text=""):
    def plant(site):
        (site / name).write_text(text)
    return plant


def twice(site):
    if run(site).returncode != 0:
        fail("the first run on the real site failed")


REFUSED = {
    "a query on a site file": (replaced("index.html", 'href="/app.css"', 'href="/app.css?theme=dark"'), "href=\"/app.css?theme=dark\""),
    "a fragment on a site file": (replaced("index.html", 'href="/icon.svg"', 'href="/icon.svg#mark"'), "href=\"/icon.svg#mark\""),
    "a relative path": (replaced("index.html", 'href="/app.css"', 'href="app.css"'), 'href="app.css"'),
    "single quotes": (replaced("index.html", 'src="/app.js"', "src='/app.js'"), "src='/app.js'"),
    "no quotes": (replaced("index.html", 'src="/app.js"', "src=/app.js"), "src=/app.js"),
    "spaces around =": (replaced("index.html", 'src="/app.js"', 'src = "/app.js"'), 'src = "/app.js"'),
    "an upper-case attribute": (replaced("index.html", 'src="/app.js"', 'SRC="/app.js"'), 'SRC="/app.js"'),
    "srcset": (replaced("index.html", '<p role="status"', '<img alt="" srcset="/icon.svg 1x"><p role="status"'), 'srcset="/icon.svg 1x"'),
    "xlink:href": (replaced("index.html", '<p role="status"', '<svg><use xlink:href="/logo.svg"/></svg><p role="status"'), 'xlink:href="/logo.svg"'),
    "an outside URL": (replaced("index.html", 'src="/vendor/qrcode.js"', 'src="https://example.test/qrcode.js"'), 'src="https://example.test/qrcode.js"'),
    "a missing file": (replaced("index.html", 'src="/app.js"', 'src="/gone.js"'), "/gone.js, which the site does not hold"),
    "a site file named in index.html text": (replaced("index.html", '<main id="app">', '<main id="app">logo-dark.svg'), "index.html names logo-dark.svg"),
    "an unfingerprinted link rel for skill.md": (appended("index.html", '\n<link rel="prefetch" href="https://pilot.fbatchex.com/skill.md">\n'), 'href="https://pilot.fbatchex.com/skill.md"'),
    "an unfingerprinted script load of skill.md": (appended("index.html", '\n<script src="https://pilot.fbatchex.com/skill.md"></script>\n'), 'src="https://pilot.fbatchex.com/skill.md"'),
    "an inline fetch of skill.md": (appended("index.html", '\n<script>fetch("/skill.md");</script>\n'), 'index.html names skill.md'),
    "a near match for the displayed sentence": (appended("index.html", f'\n<code id="front-agent-text">{AGENT_TELL[:-1]} now.</code>\n'), 'index.html names skill.md'),
    "url() in app.css": (appended("app.css", "\n.x { background: url(/icon.svg); }\n"), "url(/icon.svg)"),
    "url() to an outside file in app.css": (appended("app.css", "\n.x { background: URL(\"https://example.test/a.png\"); }\n"), 'URL("https://example.test/a.png")'),
    "@import in app.css": (appended("app.css", '\n@import "/vendor/x.css";\n'), '@import "/vendor/x.css"'),
    "a site file named in app.js": (appended("app.js", '\nfetch("/logo.svg");\n'), 'fetch("/logo.svg")'),
    "a fetch of skill.md in app.js": (appended("app.js", '\nfetch("/skill.md");\n'), 'fetch("/skill.md")'),
    "a fetch of the full skill.md address in app.js": (appended("app.js", '\nfetch("https://pilot.fbatchex.com/skill.md");\n'), 'fetch("https://pilot.fbatchex.com/skill.md")'),
    "a site file named in app.css": (appended("app.css", "\n/* logo-mono.svg */\n"), "app.css names logo-mono.svg"),
    "import() in app.js": (appended("app.js", '\nimport("/x.js");\n'), 'import("/x.js")'),
    "a Worker in app.js": (appended("app.js", '\nnew Worker("/w.js");\n'), 'new Worker("/w.js")'),
    "a file name with a space": (added("a b.css"), "a b.css"),
    "a file name with a shell substitution": (added("$(touch x).css"), "$(touch x).css"),
    "a file name with a glob": (added("*.css"), "*.css"),
    "a file name with a newline": (added("a\nb.css"), "a\nb.css"),
    "a second run on its own output": (twice, "already names a file with ?v="),
}


def run(site):
    return subprocess.run(["sh", str(SCRIPT), str(site)], capture_output=True, text=True, timeout=120)


def fresh(tmp, name):
    site = Path(tmp) / name
    shutil.copytree(SITE, site)
    return site


def plain_get(site):
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=site)
    with http.server.HTTPServer(("127.0.0.1", 0), handler) as server:
        worker = Thread(target=server.serve_forever)
        worker.start()
        try:
            with contextlib.closing(http.client.HTTPConnection(*server.server_address, timeout=10)) as client:
                client.request("GET", "/")
                response = client.getresponse()
                page = response.read().decode()
        finally:
            server.shutdown()
            worker.join()
    tell = rf'Tell your agent:\s*<code id="front-agent-text">{re.escape(AGENT_TELL)}</code>'
    if response.status != 200 or not re.search(tell, SCRIPT_TEXT.sub("", page)):
        fail("a plain GET / does not show the agent instruction in the HTML")
    print("PASS: a plain GET / shows the agent instruction in the HTML")


def accepted(tmp):
    site = fresh(tmp, "real")
    source = (SITE / "index.html").read_text()
    r = run(site)
    if r.returncode != 0:
        fail(f"fingerprint.sh refused the real site: {r.stderr.strip()}")
    out = (site / "index.html").read_text()
    fragment = SITE / "header.html"
    if fragment.is_file():
        source = source.replace("<site-header></site-header>\n", fragment.read_text())
    out = HEADER.sub("", out)
    source = HEADER.sub("", source)
    matches = r'(?:href|src)="(/[^"]*)"'
    refs = re.findall(matches, out)
    plain = re.findall(matches, source)
    if len(refs) != len(plain) or not refs:
        fail(f"fingerprint.sh changed the number of references: {plain} -> {refs}")
    for before, after in zip(plain, refs):
        digest = hashlib.sha256((site / before.lstrip("/")).read_bytes()).hexdigest()
        if after != f"{before}?v={digest}":
            fail(f"{before} became {after}, not {before}?v={digest}")
    if VERSION.sub("", out) != source:
        fail("fingerprint.sh changed index.html beyond the ?v= of each reference")
    log_digest = hashlib.sha256((site / "log/index.html").read_bytes()).hexdigest()
    if f'<a class="touch" href="/log/index.html?v={log_digest}" data-to="/log/">Build log</a>' not in out:
        fail("the footer must link to the fingerprinted build log file and use /log/ after the app loads")
    for name in ("app.css", "app.js", "icon.svg", "vendor/qrcode.js"):
        if (site / name).read_bytes() != (SITE / name).read_bytes():
            fail(f"fingerprint.sh changed {name}")
    print(f"PASS: the real site's {len(refs)} references each gain ?v=<the file's sha256> and nothing else changes: {plain}")
    plain_get(site)


MARKED = {
    "docs/index.html": "/docs/",
    "docs/quickstart/index.html": "/docs/",
    "leaderboard/index.html": "/leaderboard/",
    "market/index.html": "/market/",
    "terms/index.html": "/terms/",
}
PILL = '<span class="pill-test" id="money" hidden></span>'
PILL_TERMS = '<span class="pill-test" id="money">TEST MONEY</span>'
CHALLENGE = '<a href="/challenge/" data-challenge-link hidden>Challenge</a>'
CHALLENGE_TERMS = '<a href="/challenge/">Challenge</a>'
AGENT = '<a href="/agents/" data-agent-link hidden>Agent league</a>'
AGENT_CURRENT = '<a href="/agents/" aria-current="page" data-agent-link hidden>Agent league</a>'
AGENT_TERMS = '<a href="/agents/">Agent league</a>'


def expected_header(front, relative):
    header = front
    href = MARKED.get(relative)
    if href:
        link = f'<a href="{href}">'
        if header.count(link) != 2:
            fail(f"the shared header must carry {link} once in the Site navigation and once in the Menu")
        header = header.replace(link, f'<a href="{href}" aria-current="page">')
    if relative == "log/index.html":
        link = '<a href="/log/">'
        if header.count(link) != 1:
            fail("Build log must appear once in the shared header's Menu")
        header = header.replace(link, '<a href="/log/" aria-current="page">')
    if relative == "agents/index.html":
        if header.count(AGENT) != 2:
            fail("Agent league must appear once in the Site navigation and once in the Menu")
        header = header.replace(AGENT, AGENT_CURRENT)
    if relative == "terms/index.html":
        if header.count(PILL) != 1 or header.count(CHALLENGE) != 2 or header.count(AGENT) != 2:
            fail("the shared header must carry the hidden money pill once and the hidden Challenge and Agent league links twice")
        header = header.replace(PILL, PILL_TERMS).replace(CHALLENGE, CHALLENGE_TERMS).replace(AGENT, AGENT_TERMS)
    return header


def shared_header(tmp):
    site = fresh(tmp, "header")
    result = run(site)
    if result.returncode != 0:
        fail(f"the site could not be built: {result.stderr.strip()}")
    front = HEADER.findall((site / "index.html").read_text())
    if len(front) != 1:
        fail("the built front page must have exactly one header")
    for path in sorted(site.rglob("index.html")):
        markup = path.read_text()
        relative = path.relative_to(site)
        if HEADER.findall(markup) != [expected_header(front[0], relative.as_posix())]:
            fail(f"/{relative.as_posix().removesuffix('index.html')} header differs from the front page")
        if (SITE / relative).read_text().count("<site-header></site-header>") != 1:
            fail(f"{relative} does not use the shared header exactly once")
        for href, fingerprint in re.findall(r'(?:<script src|<link[^>]+href)="(/[^"?]+)(?:\?v=([0-9a-f]{64}))?"', markup):
            if href.endswith((".css", ".js", ".svg")):
                digest = hashlib.sha256((site / href.lstrip("/")).read_bytes()).hexdigest()
                if fingerprint != digest:
                    fail(f"{relative} does not fingerprint {href}")
    if (site / "header.html").exists():
        fail("the shared header fragment was left in the published site")
    print("PASS: every built page has the front page's header and fingerprints its scripts, stylesheets and icon")


def main():
    missing = [t for t in TOOLS if shutil.which(t) is None]
    if missing:
        fail(f"required tools are missing: {missing}")
    if subprocess.run(["find", ".", "-maxdepth", "0", "-regex", r"\./*"], capture_output=True).returncode != 0:
        fail("find does not take -regex (GNU findutils is required)")
    problems = []
    with tempfile.TemporaryDirectory() as tmp:
        shared_header(tmp)
        accepted(tmp)
        for n, (case, (plant, named)) in enumerate(REFUSED.items()):
            site = fresh(tmp, f"case-{n}")
            plant(site)
            before = (site / "index.html").read_bytes()
            r = run(site)
            if r.returncode == 0:
                problem = "fingerprint.sh accepted it"
            elif named not in r.stderr:
                problem = f"fingerprint.sh exited {r.returncode} without naming {named!r}: {r.stderr.strip()[-400:]}"
            elif (site / "index.html").read_bytes() != before:
                problem = "fingerprint.sh refused but changed index.html"
            elif (site / "x").exists() or (Path.cwd() / "x").exists():
                problem = "a file name ran as a command"
            else:
                print(f"PASS: {case}: the build fails naming {named!r} and leaves index.html as it was")
                continue
            problems.append(case)
            print(f"FAIL: {case}: {problem}")
    if problems:
        fail(f"{len(problems)} of {len(REFUSED)} planted forms were not refused as they must be: {problems}")
    print(f"PASS front_fingerprint_selftest: the real site is fingerprinted, and {len(REFUSED)} planted forms each fail the build")


if __name__ == "__main__":
    main()
