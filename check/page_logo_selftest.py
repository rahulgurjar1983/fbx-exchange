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
    index = (SITE / "index.html").read_text()
    result = lg.check(texts, css, index)
    for key in ("L1", "L2", "L6"):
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
    inline = {
        "an <img> wordmark, which the second factor screen refuses": ("L1", index.replace("<svg", '<img src="/logo.svg" alt="FbatchEx"><svg-x', 1)),
        "a style attribute on the header wordmark": ("L1", index.replace('<rect class="logo-buy"', '<rect style="fill:red" class="logo-buy"', 1)),
        "a header wordmark with other outlines": ("L1", index.replace(' d="M', ' d="M1 1L2 2ZM', 1)),
        "a header part classed as another colour": ("L2", index.replace('class="logo-sell"', 'class="logo-buy"', 1)),
        "an upper-case second SVG (review 2-1)": ("L1", index.replace("</header>", '<SVG><image href="https://example.test/y.png"/></SVG></header>', 1)),
        "an upper-case IMG (review 2-1)": ("L1", index.replace("</header>", '<IMG src="/x.png"></header>', 1)),
        "the wordmark moved out of the brand heading (review 2-3)": ("L1", index.replace('<h1 class="brand">', '<h1 class="brand"></h1><div>', 1).replace("</svg></h1>", "</svg></div>", 1)),
        "the wordmark without its class (review 2-4)": ("L1", index.replace('class="wordmark" ', "", 1)),
    }
    for name, (key, mutated) in inline.items():
        if mutated == index:
            problems.append(f"could not plant {name}: index.html has no inline wordmark")
            continue
        if not lg.check(texts, css, mutated)[key]:
            problems.append(f"{key} did not refuse {name}")
    swapped = css.replace(".logo-buy {\n  fill: var(--color-buy);", ".logo-buy {\n  fill: var(--color-sell);", 1)
    if swapped == css or not lg.check(texts, swapped, index)["L2"]:
        problems.append("L2 did not refuse the header's buy bar filled with the sell token")
    for name, extra in (("a stronger selector's fill (review 2-2)", "\n.brand rect {\n  fill: var(--color-sell);\n}\n"),
                        ("a fill inside a media query (review 2-2)", "\n@media (prefers-color-scheme: dark) {\n  .logo-buy {\n    fill: var(--color-sell);\n  }\n}\n")):
        if not lg.check(texts, css + extra, index)["L2"]:
            problems.append(f"L2 did not refuse {name}")
    import re
    geometry = {
        "bars as long as the stem is half tall (owner 2026-11-30)": ("logo.svg", r'(<rect x="[0-9.]+" y="0" width=")10(")', r"\g<1>12\2"),
        "a wide stem-to-bar gap that reads as I = (owner 2026-11-30)": ("logo-dark.svg", r'(<rect x=")6\.11(" y="[0-9.]+" width="10")', r"\g<1>9.11\2"),
        "bars of different lengths": ("logo-mono.svg", r'(<rect x="[0-9.]+" y="7\.94" width=")10(")', r"\g<1>9\2"),
        "the lower bar below the middle": ("icon.svg", r'(y=")11\.94(")', r"\g<1>17\2"),
        "an x without its cut-out": ("logo.svg", r'Z(M[0-9. L-]+Z)"/></svg>', r'Z"/></svg>'),
        "a cut-out drawn the same way round as the x, so it fills in (review 3-1)": ("logo-dark.svg", r'M132\.75 16\.77L134\.25 15\.27L132\.75 13\.77L131\.25 15\.27Z', "M132.75 16.77L131.25 15.27L132.75 13.77L134.25 15.27Z"),
        "a cut-out under 2 px at a 20 px cap": ("logo.svg", r'M132\.75 16\.77L134\.25 15\.27L132\.75 13\.77L131\.25 15\.27Z', "M132.75 15.77L133.25 15.27L132.75 14.77L132.25 15.27Z"),
    }
    for name, (file, old, new) in geometry.items():
        text = texts.get(file, "")
        mutated = re.sub(old, new, text, count=1)
        if mutated == text:
            problems.append(f"could not plant {name}: {file} does not hold the round 3 geometry")
            continue
        if not lg.check({**texts, file: mutated}, css, index)["L6"]:
            problems.append(f"L6 did not refuse {name}")
    for name, extra in (("a fill in forced colours that is not CanvasText (Codex 2)", "\n@media (forced-colors: active) {\n  .logo-ink {\n    fill: var(--color-text);\n  }\n}\n"),
                        ("a print fill that is not the print ink (Codex 3)", "\n@media print {\n  .logo-buy {\n    fill: var(--color-buy);\n  }\n}\n")):
        if not lg.check(texts, css + extra, index)["L2"]:
            problems.append(f"L2 did not refuse {name}")
    missing = {n: t for n, t in texts.items() if n != "icon.svg"}
    if not lg.check(missing, css)["L1"]:
        problems.append("L1 did not refuse a missing icon.svg")
    if problems:
        print("FAIL page_logo_selftest: " + "; ".join(problems))
        sys.exit(1)
    print(f"PASS page_logo_selftest: the logo files pass L1 and L2, and {len(breaks) + len(inline) + len(geometry) + 6} planted breaks each fail")


if __name__ == "__main__":
    main()
