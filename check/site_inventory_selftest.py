import shutil
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import site_inventory as c


def fail(message):
    sys.exit(f"FAIL site_inventory_selftest: {message}")


def run(edit):
    with tempfile.TemporaryDirectory() as tmp:
        site = Path(tmp) / "site"
        shutil.copytree(c.SITE, site)
        spec = Path(tmp) / "spec.md"
        spec.write_text(c.SPEC.read_text(encoding="utf-8"), encoding="utf-8")
        edit(site, spec)
        try:
            return c.check(site, spec)
        except c.Broken as e:
            return [str(e)]


def new_page(site, spec):
    (site / "newthing").mkdir()
    (site / "newthing" / "index.html").write_text("<html></html>")


def page_unlisted_in_spec(site, spec):
    spec.write_text(spec.read_text(encoding="utf-8").replace("/leaderboard/", "/board-gone/"), encoding="utf-8")


def nav_dropped(site, spec):
    page = site / "terms" / "index.html"
    text = page.read_text(encoding="utf-8")
    page.write_text(text.replace(c.HEADER_SLOT, "").replace('aria-label="Site"', 'aria-label="Other"'), encoding="utf-8")


def nav_link_dropped(site, spec):
    page = site / "docs" / "index.html"
    text = page.read_text(encoding="utf-8")
    header = site / "header.html"
    if header.is_file():
        text = text.replace(c.HEADER_SLOT, header.read_text(encoding="utf-8"))
    page.write_text(text.replace('<a href="/leaderboard/">Leaderboard</a>', "", 1), encoding="utf-8")


def dead_link(site, spec):
    page = site / "header.html"
    if not page.is_file():
        page = site / "index.html"
    text = page.read_text(encoding="utf-8")
    page.write_text(text.replace('="/terms/"', '="/nowhere/"', 1), encoding="utf-8")


def new_view(site, spec):
    page = site / "app.js"
    text = page.read_text(encoding="utf-8")
    page.write_text(text.replace('"account"]', '"account", "watchlist"]', 1), encoding="utf-8")


def news_to_nowhere(site, spec):
    page = site / "whatsnew.js"
    text = page.read_text(encoding="utf-8")
    page.write_text(text.replace('"/market/"', '"/nowhere/"'), encoding="utf-8")


def news_gone(site, spec):
    (site / "whatsnew.js").unlink()


def skill_edit(old, new):
    def edit(site, spec):
        page = site / "skill.md"
        text = page.read_text(encoding="utf-8")
        if old not in text:
            fail(f"the plant {old!r} is not in skill.md")
        page.write_text(text.replace(old, new, 1), encoding="utf-8")
    return edit


def skill_long(site, spec):
    page = site / "skill.md"
    page.write_text(page.read_text(encoding="utf-8") + "\nmore\n" * 90, encoding="utf-8")


def skill_unlisted(site, spec):
    page = site / "llms.txt"
    page.write_text(page.read_text(encoding="utf-8").replace("/skill.md", "/skill-gone.md"), encoding="utf-8")


BREAKS = {
    "a new page nobody lists": new_page,
    "a page missing from the inventory": page_unlisted_in_spec,
    "a page without the Site navigation": nav_dropped,
    "a page whose navigation lost a link": nav_link_dropped,
    "a navigation link to a page that is not there": dead_link,
    "a new view in app.js the inventory does not list": new_view,
    "a what's new entry that points nowhere": news_to_nowhere,
    "the what's new file gone": news_gone,
    "a skill.md without front matter": skill_edit("name: fbatchex-pilot", "name: other"),
    "a skill.md over 90 lines": skill_long,
    "a skill.md route openapi.json lacks": skill_edit("POST /v1/guest", "POST /v1/nowhere"),
    "a skill.md page link without ?ref=skill": skill_edit("/agents/?ref=skill", "/agents/"),
    "a skill.md that schedules the agent": skill_edit("test money", "test money, check every hour for news"),
    "a skill.md that dropped the reset warning": skill_edit("may be reset", "may change"),
    "a skill.md that llms.txt does not list": skill_unlisted,
}


def main():
    clean = run(lambda site, spec: None)
    if clean:
        fail(f"the real tree has problems before any plant: {clean[:3]}")
    for name, edit in BREAKS.items():
        if not run(edit):
            fail(f"{name}: the check stayed green")
    print(f"PASS site_inventory_selftest: the real site is clean, and {len(BREAKS)} planted breaks each turn the check red")
    return 0


if __name__ == "__main__":
    sys.exit(main())
