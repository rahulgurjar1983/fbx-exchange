import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "check" / "page_logo.py"
SITE = ROOT / "deploy" / "front" / "site"


def main():
    if not CHECK.is_file():
        sys.exit(f"FAIL: {CHECK.relative_to(ROOT)} is missing")
    sys.path.insert(0, str(ROOT / "check"))
    import page_logo as lg

    problems = []
    css = (SITE / "app.css").read_text()
    texts = {n: (SITE / n).read_text() for n in lg.VERSIONS if (SITE / n).is_file()}
    result = lg.check(texts, css)
    for key in ("L1", "L2"):
        if result[key]:
            problems.append(f"the page's logo files fail {key}: {result[key][:3]}")

    def planted(name, old, new):
        if name not in texts or old not in texts[name]:
            return None
        return {**texts, name: texts[name].replace(old, new, 1)}

    breaks = {
        "a <text> wordmark": ("L1", planted("logo.svg", "<path ", '<text x="0" y="20">batchEx</text><path ')),
        "a <style> element": ("L1", planted("logo-dark.svg", "<title>", "<style>path{fill:red}</style><title>")),
        "a style attribute": ("L1", planted("logo-mono.svg", "<path ", '<path style="fill:#000" ')),
        "an external image": ("L1", planted("icon.svg", "<title>", '<image href="https://example.test/f.png"/><title>')),
        "a script": ("L1", planted("logo.svg", "<title>", "<script>alert(1)</script><title>")),
        "a wrong accessible name": ("L1", planted("logo.svg", 'aria-label="FbatchEx"', 'aria-label="FBX"')),
        "the light buy bar on the ink tile (2.99:1)": ("L2", planted("icon.svg", 'fill="#78AEFF"', 'fill="#1F5FC4"')),
        "a dark-scheme stem in the light logo": ("L2", planted("logo.svg", 'fill="#14171C"', 'fill="#E9EBEF"')),
        "a bar off its token": ("L2", planted("logo-dark.svg", 'fill="#FF9F5A"', 'fill="#FF9F5B"')),
        "an xml-stylesheet instruction (review 6)": ("L1", planted("logo.svg", "<svg ", '<?xml-stylesheet href="https://example.test/a.css"?><svg ')),
        "a set animation to an outside href (review 6)": ("L1", planted("icon.svg", "<title>", '<set attributeName="href" to="https://example.test/"/><title>')),
        "a doctype with an entity (review 6)": ("L1", planted("logo-mono.svg", "<svg ", '<!DOCTYPE svg [<!ENTITY e "x">]><svg ')),
        "an ellipse in another colour (review 7)": ("L1", planted("logo.svg", "<path ", '<ellipse cx="1" cy="1" rx="1" ry="1" fill="#FFFF00"/><path ')),
        "a stroke on the wordmark (review 7)": ("L1", planted("logo.svg", "<path ", '<path stroke="#FFFF00" ')),
        "a faded bar (review 7)": ("L1", planted("logo-dark.svg", 'fill="#78AEFF"', 'fill="#78AEFF" opacity="0.1"')),
    }
    for name, (key, mutated) in breaks.items():
        if mutated is None:
            problems.append(f"could not plant {name}: the file or its text is missing")
            continue
        if not lg.check(mutated, css)[key]:
            problems.append(f"{key} did not refuse {name}")
    missing = {n: t for n, t in texts.items() if n != "icon.svg"}
    if not lg.check(missing, css)["L1"]:
        problems.append("L1 did not refuse a missing icon.svg")
    if problems:
        print("FAIL page_logo_selftest: " + "; ".join(problems))
        sys.exit(1)
    print(f"PASS page_logo_selftest: the logo files pass L1 and L2, and {len(breaks) + 1} planted breaks each fail")


if __name__ == "__main__":
    main()
