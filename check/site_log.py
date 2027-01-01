import html
import json
import re
import sys
from datetime import datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "deploy" / "front" / "site"
ORIGIN = "https://pilot.fbatchex.com"
FEED = "https://jsonfeed.org/version/1.1"
ANCHOR = re.compile(r"\A\d{4}-\d{2}-\d{2}-[a-z0-9]+(?:-[a-z0-9]+)*\Z")
SECTION = re.compile(r'<section id="([^"]*)">\s*<h2>(.*?)</h2>\s*<p><time datetime="([^"]*)">([^<]*)</time></p>(.*?)</section>', re.S)
MD_HEAD = re.compile(r"^## (.+)\n\n\*?(\d{4}-\d{2}-\d{2})\*? \[permalink\]\((\S+)\)\n", re.M)
WORDS = (80, 200)


def feed_problems(feed):
    found = []
    if feed.get("version") != FEED:
        found.append(f"log.json version is not {FEED}")
    for key in ("title", "home_page_url", "feed_url"):
        if not isinstance(feed.get(key), str) or not feed[key]:
            found.append(f"log.json has no {key}")
    if feed.get("feed_url") != f"{ORIGIN}/log.json":
        found.append(f"log.json feed_url is not {ORIGIN}/log.json")
    if feed.get("home_page_url") != f"{ORIGIN}/log/":
        found.append(f"log.json home_page_url is not {ORIGIN}/log/")
    items = feed.get("items")
    if not isinstance(items, list) or not items:
        return found + ["log.json has no items"]
    seen = set()
    last = None
    for n, item in enumerate(items, 1):
        name = f"item {n}"
        for key in ("id", "url", "title", "content_text", "date_published"):
            if not isinstance(item.get(key), str) or not item[key].strip():
                found.append(f"{name} has no {key}")
        if not all(isinstance(item.get(k), str) for k in ("id", "url", "title", "content_text", "date_published")):
            continue
        ident = item["id"]
        name = f"item {ident}"
        if ident in seen:
            found.append(f"{name} repeats an id")
        seen.add(ident)
        if not ANCHOR.match(ident):
            found.append(f"{name} has an id that is no permanent anchor (date, then lowercase words joined by hyphens)")
        if item["url"] != f"{ORIGIN}/log/#{ident}":
            found.append(f"{name} has the url {item['url']}, not {ORIGIN}/log/#{ident}")
        try:
            moment = datetime.strptime(item["date_published"], "%Y-%m-%dT%H:%M:%SZ")
        except ValueError:
            found.append(f"{name} has a date_published that is not RFC 3339 UTC")
            continue
        if not ident.startswith(moment.strftime("%Y-%m-%d")):
            found.append(f"{name} has an id that does not start with its date")
        if last is not None and moment > last:
            found.append(f"{name} is newer than the entry before it; newest first")
        last = moment
        count = len(item["content_text"].split())
        if not WORDS[0] <= count <= WORDS[1]:
            found.append(f"{name} has {count} words, not {WORDS[0]} to {WORDS[1]}")
        final = item["content_text"].rstrip().split("\n\n")[-1]
        if not re.search(r"https://pilot\.fbatchex\.com/\S*\?ref=log", final):
            found.append(f"{name} does not end with a line that names a pilot URL with ?ref=log")
    return found


def page_entries(text):
    return [(i, html.unescape(t), d, h, b) for i, t, d, h, b in SECTION.findall(text)]


def problems(site=SITE):
    found = []
    try:
        feed = json.loads((site / "log.json").read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as e:
        return [f"log.json cannot be read as JSON: {e}"]
    found.extend(feed_problems(feed))
    items = feed.get("items") if isinstance(feed.get("items"), list) else []
    ids = [i.get("id") for i in items]
    titles = [i.get("title") for i in items]
    dates = [str(i.get("date_published", ""))[:10] for i in items]
    page_path = site / "log" / "index.html"
    md_path = site / "log.md"
    if not page_path.is_file():
        found.append("the page log/index.html is missing")
    else:
        page = page_path.read_text(encoding="utf-8")
        rows = page_entries(page)
        if [r[0] for r in rows] != ids:
            found.append("the page holds different entry anchors, or in a different order, than log.json")
        if [r[1] for r in rows] != titles:
            found.append("the page holds different entry titles than log.json")
        for ident, _, day, shown, _ in rows:
            if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", day) or day != shown:
                found.append(f"the page entry {ident} has no matching date")
        if [r[2] for r in rows] != dates:
            found.append("the page holds different dates than log.json")
        for item, row in zip(items, rows):
            shown = html.unescape(re.sub(r"<[^>]+>", "", row[4]))
            for para in item.get("content_text", "").split("\n\n"):
                if para not in shown:
                    found.append(f"the page entry {row[0]} lacks a paragraph of log.json")
                    break
        scripts = re.findall(r"<script\b[^>]*>", page)
        if scripts != ['<script src="/header.js">']:
            found.append("the page loads a script other than the shared header.js")
        if '<link rel="alternate" type="application/feed+json" href="/log.json"' not in page:
            found.append("the page does not advertise /log.json as a feed")
    if not md_path.is_file():
        found.append("log.md is missing")
    else:
        md = md_path.read_text(encoding="utf-8")
        heads = MD_HEAD.findall(md)
        if [h[0] for h in heads] != titles:
            found.append("log.md holds different entry titles, or in a different order, than log.json")
        if [h[1] for h in heads] != dates:
            found.append("log.md holds different dates than log.json")
        if [h[2].rsplit("#", 1)[-1] for h in heads] != ids:
            found.append("log.md holds different entry anchors than log.json")
        for item in items:
            for para in item.get("content_text", "").split("\n\n"):
                if para not in md:
                    found.append(f"log.md lacks a paragraph of the entry {item.get('id')}")
                    break
    return found


def main():
    found = problems()
    for p in found:
        print(f"FAIL: {p}")
    if not found:
        print("PASS: the log page, log.md and log.json hold the same entries in the same order; log.json is a JSON Feed 1.1 with a date and an anchor on every entry")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
