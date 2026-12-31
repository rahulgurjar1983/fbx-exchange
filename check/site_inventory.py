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
    front = nav_links(found["/"].read_text(encoding="utf-8").replace(HEADER_SLOT, fragment))
    if front is None:
        raise Broken("the front page has no Site navigation and Site menu")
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
    for needed in ("/changelog.json", "/changelog.atom", "/agents.md", "/docs.md", "/docs/quickstart.md", "/.well-known/security.txt"):
        if not (site / needed.lstrip("/")).is_file():
            problems.append(f"the site does not hold {needed}")
    return problems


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
