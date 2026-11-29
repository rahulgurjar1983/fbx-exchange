import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "check" / "page_contrast.py"
CSS = ROOT / "deploy" / "front" / "site" / "app.css"


def main():
    if not CHECK.is_file():
        sys.exit(f"FAIL: {CHECK.relative_to(ROOT)} is missing")
    sys.path.insert(0, str(ROOT / "check"))
    import page_contrast as c

    problems = []
    real = CSS.read_text()
    result = c.check(real)
    for key in ("T1", "T2", "T3"):
        if result[key]:
            problems.append(f"the page's app.css fails {key}: {result[key][:3]}")
    if len(result["lines"]) != 2 * len(c.pairs()):
        problems.append(f"{len(result['lines'])} readings, not two schemes of {len(c.pairs())} pairs")

    planted = c.check(real, [("text", "text", "buy", "normal text on a dark buy fill")])
    if not any("dark text #E9EBEF on buy #78AEFF is 1.89:1" in p for p in planted["T1"]):
        problems.append(f"the dark text-on-buy pair (1.89:1) was not refused: {planted['T1']}")

    breaks = {
        "a muted text colour under 4.5:1": ("T1", real.replace("--color-text-muted: #596270;", "--color-text-muted: #8A929E;", 1)),
        "dark tokens that differ between the media query and data-theme": ("T1", real.replace("--color-bg: #0E1014;", "--color-bg: #0F1014;", 1)),
        "no data-theme light rule": ("T1", real.replace(':root[data-theme="light"]', ':root[data-theme="pale"]')),
        "a buy fill under body text": ("T2", real + "\n.x {\n  background: var(--color-buy);\n  color: var(--color-text);\n}\n"),
        "on-accent text with no fill": ("T2", real + "\n.x {\n  color: var(--color-on-accent);\n}\n"),
        "a hex literal in a rule": ("T3", real + "\nbody {\n  color: #b3261e;\n}\n"),
        "an rgb() literal in a rule": ("T3", real + "\n.x {\n  border: 1px solid rgb(0 0 0);\n}\n"),
        "a named colour": ("T3", real + "\n.x {\n  outline-color: red;\n}\n"),
        "a colour literal in a custom property outside the tokens": ("T3", real + "\n.x {\n  --mine: #000000;\n}\n"),
        "a fill undone by a later rule (review 1)": ("T2", real + "\n.x {\n  color: var(--color-on-buy);\n  background: var(--color-buy);\n}\n.x:hover {\n  background: var(--color-surface);\n}\n"),
        "a rule after an @import statement (review 2)": ("T3", '@import url("a.css");\n' + real + "\n.x {\n  color: #ff0000;\n}\n"),
        "a named colour in a custom property (review 3)": ("T3", real + "\n.x {\n  --mine: red;\n  color: var(--mine);\n}\n"),
        "a gradient background (review 4)": ("T3", real + "\n.x {\n  background-image: linear-gradient(red, blue);\n}\n"),
        "a text fill colour (review 4)": ("T3", real + "\n.x {\n  -webkit-text-fill-color: red;\n}\n"),
        "a token remapped in a subtree (review 5)": ("T3", real + "\n.x {\n  --color-text: var(--color-bg);\n}\n"),
    }
    for name, (key, text) in breaks.items():
        if not c.check(text)[key]:
            problems.append(f"{key} did not refuse {name}")
    if problems:
        print("FAIL page_contrast_selftest: " + "; ".join(problems))
        sys.exit(1)
    print(f"PASS page_contrast_selftest: app.css passes T1-T3, and {len(breaks) + 1} planted breaks each fail")


if __name__ == "__main__":
    main()
