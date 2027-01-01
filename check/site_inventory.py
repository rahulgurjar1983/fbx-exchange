import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import site_generate

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "deploy" / "front" / "site"
SPEC = ROOT / "specs" / "001zk-page-discover.md"
HREF = re.compile(r'(?:href|data-to)="([^"]+)"')
NEWS = re.compile(r"window\.fbxNews\s*=\s*(\[.*\]);?\s*\Z", re.S)
NEWS_KEYS = {"date", "text", "path"}
NOT_PAGES = {"vendor"}
HEADER_SLOT = "<site-header></site-header>"


class Broken(Exception):
    pass


def pages(site):
    found = {"/": site / "index.html"}
    for index in sorted(site.glob("*/index.html")) + sorted(site.glob("*/*/index.html")):
        rel = index.parent.relative_to(site)
        if rel.parts[0] in NOT_PAGES:
            continue
        found[f"/{rel.as_posix()}/"] = index
    return found


def clean(href):
    return href.split("#")[0].split("?")[0]


def nav_links(text):
    block = re.search(r'<nav class="sitenav" aria-label="Site">(.*?)</nav>', text, re.S)
    menu = re.search(r'<nav aria-label="Site menu">(.*?)</nav>', text, re.S)
    if not block or not menu:
        return None
    return HREF.findall(block.group(1)), HREF.findall(menu.group(1))


def check(site=SITE, spec=SPEC):
    problems = []
    found = pages(site)
    text = spec.read_text(encoding="utf-8")
    header = site / "header.html"
    fragment = header.read_text(encoding="utf-8") if header.is_file() else ""
    front_page = found["/"].read_text(encoding="utf-8").replace(HEADER_SLOT, fragment)
    front = nav_links(front_page)
    if front is None:
        raise Broken("the front page has no Site navigation and Site menu")
    footer = re.search(r'<footer class="site-links">(.*?)</footer>', front_page, re.S)
    if not footer or "/log/" not in HREF.findall(footer.group(1)):
        problems.append("the front page footer does not link /log/")
    if "/log/" not in front[1]:
        problems.append("the Site menu does not link /log/")
    reached = {clean(h) for h in front[0] + front[1]}
    for path, index in found.items():
        page = index.read_text(encoding="utf-8").replace(HEADER_SLOT, fragment)
        if path not in text:
            problems.append(f"the page {path} is not in the inventory in specs/001zk-page-discover.md")
        links = nav_links(page)
        if links is None:
            problems.append(f"the page {path} has no Site navigation and Site menu")
        elif links[0] != front[0] and path != "/":
            problems.append(f"the page {path} has a Site navigation that differs from the front page's")
        elif links[1] != front[1] and path != "/":
            problems.append(f"the page {path} has a Site menu that differs from the front page's")
    for path in sorted(found):
        if path not in reached:
            for other in sorted(reached & set(found)):
                if re.search(rf'href="{re.escape(path)}"', found[other].read_text(encoding="utf-8")):
                    break
            else:
                problems.append(f"the page {path} is reached from no page the navigation reaches")
    for target in sorted(reached):
        if target.startswith("https://"):
            continue
        local = site / target.lstrip("/")
        if not (local.is_file() or (local / "index.html").is_file() or target == "/"):
            problems.append(f"the navigation links {target}, which the site does not hold")
    app = (site / "app.js").read_text(encoding="utf-8")
    views = re.search(r"const VIEWS = \[([^\]]*)\]", app)
    for view in re.findall(r'"([a-z]+)"', views.group(1)) if views else []:
        if f"`{view}`" not in text and view.capitalize() not in text:
            problems.append(f"the view {view} of app.js is not in the inventory")
    news = site / "whatsnew.js"
    if not news.is_file():
        problems.append("the site has no whatsnew.js")
    else:
        body = NEWS.search(news.read_text(encoding="utf-8").strip())
        try:
            items = json.loads(body.group(1)) if body else None
        except json.JSONDecodeError:
            items = None
        if not items:
            problems.append("whatsnew.js is not 'window.fbxNews = [...]' holding JSON with at least one entry")
        else:
            for item in items:
                if set(item) != NEWS_KEYS:
                    problems.append(f"a whatsnew.js entry has keys {sorted(item)}, not {sorted(NEWS_KEYS)}")
                elif item["path"] not in found:
                    problems.append(f"a whatsnew.js entry points at {item['path']}, which is no page of the site")
            if not any(item.get("path") in reached for item in items):
                problems.append("no whatsnew.js entry points at a page the navigation reaches")
    problems.extend(site_generate.problems(site))
    for needed in ("/changelog.json", "/changelog.atom", "/agents.md", "/docs.md", "/docs/quickstart.md", "/skill.md", "/.well-known/security.txt", "/log.md", "/log.json"):
        if not (site / needed.lstrip("/")).is_file():
            problems.append(f"the site does not hold {needed}")
    if "/league/" not in found:
        problems.append("the site does not hold /league/")
    for name in ("agents/index.html", "challenge/index.html", "leaderboard/index.html", "llms.txt", "skill.md"):
        if not re.search(r'/league/(?:[?"`)\s]|$)', (site / name).read_text(encoding="utf-8")):
            problems.append(f"{name} does not link /league/")
    if (site / "sitemap.xml").read_text(encoding="utf-8").count("<loc>https://pilot.fbatchex.com/league/</loc>") != 1:
        problems.append("sitemap.xml must list /league/ once")
    problems.extend(skill_problems(site, spec))
    return problems


SKILL_MAX_LINES = 90
SKILL_ROUTE = re.compile(r"\b(?:GET|POST|PUT|DELETE) (/v1/[A-Za-z0-9_/{}]+)")
SKILL_PAGE = re.compile(r"https://pilot\.fbatchex\.com(/[^\s)`>\"']*)")
SKILL_FRONT = re.compile(r"\A---\nname: fbatchex-pilot\ndescription: (\S.*)\n---\n")
SKILL_FORBIDDEN = ("every hour", "every minute", "hours", "settings", "crontab", "schedule", "password", "your credentials")


def skill_problems(site, spec):
    path = site / "skill.md"
    if not path.is_file():
        return []
    found = []
    text = path.read_text(encoding="utf-8")
    if not SKILL_FRONT.match(text):
        found.append("skill.md does not start with front matter holding name: fbatchex-pilot and a description")
    if len(text.splitlines()) > SKILL_MAX_LINES:
        found.append(f"skill.md is longer than {SKILL_MAX_LINES} lines")
    paths = json.loads((site / "openapi.json").read_text(encoding="utf-8"))["paths"]
    for route in sorted(set(SKILL_ROUTE.findall(text))):
        if route not in paths:
            found.append(f"skill.md names the route {route}, which openapi.json does not describe")
    for target in sorted(set(SKILL_PAGE.findall(text))):
        if target.split("?")[0].endswith("/") and "ref=skill" not in target:
            found.append(f"skill.md links the page {target} without ?ref=skill")
    for word in SKILL_FORBIDDEN:
        if word in text.lower():
            found.append(f"skill.md says {word!r}, which asks an agent for more than using this exchange")
    for needle in ("test money", "may be reset", "POST /v1/guest", "/v1/feedback", "uvx fbatchex-mcp", "hello_fill"):
        if needle not in text:
            found.append(f"skill.md never says {needle!r}")
    for name in ("llms.txt", "sitemap.xml", "agents/index.html"):
        if "/skill.md" not in (site / name).read_text(encoding="utf-8"):
            found.append(f"{name} does not list /skill.md")
    if "/skill.md" not in spec.read_text(encoding="utf-8"):
        found.append("the inventory in specs/001zk-page-discover.md does not list /skill.md")
    for proxy in (ROOT / "deploy" / "front" / "Caddyfile", ROOT / "deploy" / "aws" / "Caddyfile.pilot.j2"):
        if not re.search(r"@markdown path [^\n]*/skill\.md", proxy.read_text(encoding="utf-8")):
            found.append(f"{proxy.name} does not serve /skill.md as text/markdown")
    return found


def main():
    try:
        problems = check()
    except Broken as e:
        print(f"FAIL: {e}")
        return 1
    if problems:
        for p in problems:
            print(f"FAIL: {p}")
        return 1
    print(f"PASS: the {len(pages(SITE))} pages of the site are in the inventory, carry the same Site navigation, and are reached from it; every whatsnew.js entry points at a page")
    return 0


if __name__ == "__main__":
    sys.exit(main())
