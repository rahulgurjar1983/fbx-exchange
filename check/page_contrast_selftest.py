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
    js = (ROOT / "deploy" / "front" / "site" / "app.js").read_text()
    html = (ROOT / "deploy" / "front" / "site" / "index.html").read_text()
    result = c.check(real, js=js, html=html)
    for key in ("T1", "T2", "T3"):
        if result[key]:
            problems.append(f"the page's app.css fails {key}: {result[key][:3]}")
    if len(result["lines"]) < 2 * len(c.pairs()):
        problems.append(f"{len(result['lines'])} readings, fewer than two schemes of {len(c.pairs())} pairs")
    planted_pair = c.check(real + "\n.x {\n  color: var(--color-text-muted);\n  background: var(--color-disabled-bg);\n}\n",
                           [("text", "text", "bg", "body")])
    if not any(l[1:3] == ("text-muted", "disabled-bg") for l in planted_pair["lines"]):
        problems.append("T1 did not read a pair from a rule's declarations (Codex 4)")
    low = real.replace("--color-surface-2: #ECEEF2;", "--color-surface-2: #ECEEF2;\n  --color-low: #E0E0E0;", 1)
    if not c.check(low + "\n.x {\n  color: var(--color-low);\n  background: var(--color-bg);\n}\n", [])["T1"]:
        problems.append("T1 did not refuse a declared pair under 4.5:1 that is not in the fixed list (Codex 4)")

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
    breaks.update({
        "currentColor as a colour (Codex 4)": ("T3", real + "\n.x {\n  border-color: currentColor;\n}\n"),
        "a var() of an undeclared property (Codex 4)": ("T3", real + "\n.x {\n  color: var(--color-missing);\n}\n"),
        "a system colour outside forced colours (Codex 4)": ("T3", real + "\n.x {\n  fill: CanvasText;\n}\n"),
        "a system colour under forced-colors: none (review 3-3)": ("T3", real + "\n@media (forced-colors: none) {\n  .x {\n    fill: CanvasText;\n  }\n}\n"),
        "no print ink token (PR1)": ("T1", real.replace("--color-print-ink", "--color-print-gone")),
    })
    for name, (key, text) in breaks.items():
        if not c.check(text, js=js, html=html)[key]:
            problems.append(f"{key} did not refuse {name}")
    for name, (js_text, html_text) in {
        "a colour set from script (Codex 4)": (js + '\ndocument.body.style.color = "red";\n', html),
        "cssText from script (Codex 4)": (js + '\nnode.cssText = "";\n', html),
        "setAttribute style from script (Codex 4)": (js + '\nnode.setAttribute("style", "x");\n', html),
        "a style key in el() (Codex 4)": (js + '\nel("p", { style: "x" });\n', html),
        "a hex colour in script that is not a QR token (Codex 4)": (js + '\nconst c = "#ff0000";\n', html),
        "an inline style attribute in index.html (Codex 4)": (js, html.replace("<header>", '<header style="color: red">', 1)),
        "a style element in index.html (Codex 4)": (js, html.replace("</head>", "<style>body{color:red}</style></head>", 1)),
        "a bracketed style from script (review 3-4)": (js + '\nnode["style"].color = "x";\n', html),
        "markup with a style attribute from script (review 3-4)": (js + '\nnode.innerHTML = "<b style=x>";\n', html),
        "a style element made by script (review 3-4)": (js + '\ndocument.createElement("style");\n', html),
        "a rule inserted by script (review 3-4)": (js + '\nsheet.insertRule("a{}");\n', html),
        "an adopted style sheet (review 3-4)": (js + '\ndocument.adoptedStyleSheets = [];\n', html),
    }.items():
        if not c.check(real, js=js_text, html=html_text)["T3"]:
            problems.append(f"T3 did not refuse {name}")
    if problems:
        print("FAIL page_contrast_selftest: " + "; ".join(problems))
        sys.exit(1)
    print(f"PASS page_contrast_selftest: app.css passes T1-T3, and {len(breaks) + 1} planted breaks each fail")


if __name__ == "__main__":
    main()
