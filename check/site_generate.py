import html
import json
import re
import sys
from html.parser import HTMLParser
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "deploy" / "front" / "site"
ORIGIN = "https://pilot.fbatchex.com"
MARKDOWN = {"agents.md": "agents/index.html", "docs.md": "docs/index.html", "docs/quickstart.md": "docs/quickstart/index.html"}
BLOCKS = {"h1": "# ", "h2": "## ", "h3": "### ", "h4": "#### "}
SKIP = {"script", "style", "site-header", "head", "nav", "noscript"}


class Convert(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.out = []
        self.skip = 0
        self.href = []
        self.lists = []
        self.pre = False
        self.row = None
        self.cell = None
        self.rows = []
        self.heading = None

    def text(self, s):
        if self.cell is not None:
            self.cell.append(s)
        else:
            self.out.append(s)

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag in SKIP:
            self.skip += 1
            return
        if self.skip:
            return
        if tag in BLOCKS:
            self.out.append("\n\n" + BLOCKS[tag])
            self.heading = tag
        elif tag == "p":
            self.out.append("\n\n")
        elif tag in ("ul", "ol"):
            self.lists.append([tag, 0])
            self.out.append("\n")
        elif tag == "li":
            kind = self.lists[-1] if self.lists else ["ul", 0]
            kind[1] += 1
            mark = f"{kind[1]}. " if kind[0] == "ol" else "- "
            self.out.append("\n" + "  " * max(len(self.lists) - 1, 0) + mark)
        elif tag == "pre":
            self.pre = True
            self.out.append("\n\n```\n")
        elif tag == "code" and not self.pre:
            self.text("`")
        elif tag in ("strong", "b"):
            self.text("**")
        elif tag in ("em", "i"):
            self.text("*")
        elif tag == "a":
            self.href.append(a.get("href", ""))
            self.text("[")
        elif tag == "table":
            self.rows = []
        elif tag == "tr":
            self.row = []
        elif tag in ("td", "th"):
            self.cell = []
        elif tag == "br":
            self.text("\n")

    def handle_endtag(self, tag):
        if tag in SKIP:
            self.skip -= 1
            return
        if self.skip:
            return
        if tag in BLOCKS:
            self.heading = None
        elif tag in ("ul", "ol"):
            if self.lists:
                self.lists.pop()
            self.out.append("\n")
        elif tag == "pre":
            self.pre = False
            self.out.append("\n```\n")
        elif tag == "code" and not self.pre:
            self.text("`")
        elif tag in ("strong", "b"):
            self.text("**")
        elif tag in ("em", "i"):
            self.text("*")
        elif tag == "a":
            href = self.href.pop() if self.href else ""
            if href.startswith("/"):
                href = ORIGIN + href
            self.text(f"]({href})")
        elif tag in ("td", "th"):
            if self.row is not None and self.cell is not None:
                self.row.append(re.sub(r"\s+", " ", "".join(self.cell)).strip().replace("|", "\\|"))
            self.cell = None
        elif tag == "tr":
            if self.row:
                self.rows.append(self.row)
            self.row = None
        elif tag == "table":
            if self.rows:
                width = max(len(r) for r in self.rows)
                lines = []
                for i, r in enumerate(self.rows):
                    r = r + [""] * (width - len(r))
                    lines.append("| " + " | ".join(r) + " |")
                    if i == 0:
                        lines.append("| " + " | ".join("---" for _ in r) + " |")
                self.out.append("\n\n" + "\n".join(lines) + "\n")
            self.rows = []

    def handle_data(self, data):
        if self.skip:
            return
        if self.pre:
            self.out.append(data)
        elif self.cell is not None or self.out:
            self.text(re.sub(r"\s+", " ", data))


def markdown_of(page):
    parser = Convert()
    parser.feed(page.read_text(encoding="utf-8"))
    text = "".join(parser.out)
    text = re.sub(r"[ \t]+\n", "\n", text)
    text = re.sub(r"\n{3,}", "\n\n", text).strip()
    return text + "\n"


def items_of(site):
    return json.loads((site / "changelog.json").read_text(encoding="utf-8"))["items"]


def changelog_page(site):
    rows = []
    for item in items_of(site):
        day = item["date_published"][:10]
        rows.append(
            f'<section id="{html.escape(item["id"])}">\n<h2>{html.escape(item["title"])}</h2>\n'
            f'<p><time datetime="{day}">{day}</time></p>\n<p>{html.escape(item["content_text"])}</p>\n'
            f'<p><a href="{html.escape(item["url"])}">Open it</a></p>\n</section>'
        )
    body = "\n".join(rows)
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Changelog - FbatchEx</title>
<meta name="description" content="What changed on the FbatchEx pilot, a BTC/USDT exchange with test money only. Also as JSON and Atom feeds.">
<link rel="icon" type="image/svg+xml" href="/icon.svg">
<link rel="stylesheet" href="/app.css">
<link rel="stylesheet" href="/docs/docs.css">
<link rel="alternate" type="application/feed+json" href="/changelog.json" title="FbatchEx changelog (JSON Feed)">
<link rel="alternate" type="application/atom+xml" href="/changelog.atom" title="FbatchEx changelog (Atom)">
</head>
<body class="docs">
<site-header></site-header>
<script src="/header.js"></script>
<main class="docs-main">
<h1>Changelog</h1>
<p>FbatchEx is a pilot exchange for BTC/USDT with test money only. This page lists what changed, newest first. Poll it as <a href="/changelog.json">JSON Feed</a> or <a href="/changelog.atom">Atom</a>.</p>
{body}
</main>
</body>
</html>
"""


def changelog_atom(site):
    items = items_of(site)
    updated = max(i["date_published"] for i in items)
    entries = []
    for i in items:
        entries.append(
            f"<entry><id>{ORIGIN}/changelog/#{html.escape(i['id'])}</id><title>{html.escape(i['title'])}</title>"
            f"<updated>{i['date_published']}</updated><link href=\"{html.escape(i['url'])}\"/>"
            f"<content type=\"text\">{html.escape(i['content_text'])}</content></entry>"
        )
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n<feed xmlns="http://www.w3.org/2005/Atom">\n'
        f"<id>{ORIGIN}/changelog/</id><title>FbatchEx changelog</title>"
        "<subtitle>What changed on the FbatchEx pilot, a BTC/USDT exchange with test money only.</subtitle>"
        f'<updated>{updated}</updated><link rel="self" href="{ORIGIN}/changelog.atom"/>'
        f'<link rel="alternate" href="{ORIGIN}/changelog/"/>\n' + "\n".join(entries) + "\n</feed>\n"
    )


def generated(site=SITE):
    out = {name: markdown_of(site / src) for name, src in MARKDOWN.items()}
    out["changelog/index.html"] = changelog_page(site)
    out["changelog.atom"] = changelog_atom(site)
    return out


def problems(site=SITE):
    found = []
    for name, want in generated(site).items():
        path = site / name
        if not path.is_file():
            found.append(f"{name} is missing; run python3 check/site_generate.py --write")
        elif path.read_text(encoding="utf-8") != want:
            found.append(f"{name} differs from what its source makes; run python3 check/site_generate.py --write")
    return found


def main():
    if "--write" in sys.argv:
        for name, text in generated().items():
            (SITE / name).parent.mkdir(parents=True, exist_ok=True)
            (SITE / name).write_text(text, encoding="utf-8")
        return 0
    found = problems()
    for p in found:
        print(f"FAIL: {p}")
    if not found:
        print(f"PASS: the {len(MARKDOWN)} Markdown pages, the changelog page and the Atom feed match their sources")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
