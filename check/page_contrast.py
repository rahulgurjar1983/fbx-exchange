import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "deploy" / "front" / "site"
CSS = SITE / "app.css"
JS = SITE / "app.js"
HTML = SITE / "index.html"
NEED = {"text": 4.5, "non-text": 3.0}
LIGHT = ((), ":root")
DARK_MEDIA = (("@media (prefers-color-scheme: dark)",), ':root:not([data-theme="light"])')
DARK_ATTR = ((), ':root[data-theme="dark"]')
LIGHT_ATTR = ((), ':root[data-theme="light"]')
TOKEN_RULES = {LIGHT, DARK_MEDIA, DARK_ATTR}
BACKGROUNDS = ["bg", "surface", "surface-2"]
USES = {"text": "body text, numbers, headings", "text-muted": "hints, labels of secondary values, times",
        "buy": "Buy word and arrow", "sell": "Sell word and arrow", "danger": "field error message, Rejected",
        "success": "Accepted, Filled"}
FILLED = [("on-accent", "accent", "primary button"), ("on-accent", "accent-hover", "primary button, hover"),
          ("on-buy", "buy", "Buy button, checked Buy, buy tag"), ("on-buy", "buy-hover", "Buy button, hover"),
          ("on-sell", "sell", "Sell button, checked Sell, sell tag"), ("on-sell", "sell-hover", "Sell button, hover"),
          ("on-danger", "danger", "danger button (Revoke), Rejected badge"),
          ("on-danger", "danger-hover", "danger button, hover"), ("on-success", "success", "Accepted / Filled badge"),
          ("warning-text", "warning-bg", "TEST MONEY band, warning banner"),
          ("real-text", "real-bg", "REAL MONEY band"),
          ("disabled-text", "disabled-bg", "disabled control label"), ("placeholder", "field-bg", "placeholder"),
          ("text", "field-bg", "typed value"), ("qr-dark", "qr-light", "QR on its plate")]
FILLS = {"accent": "on-accent", "accent-hover": "on-accent", "buy": "on-buy", "buy-hover": "on-buy",
         "sell": "on-sell", "sell-hover": "on-sell", "danger": "on-danger", "danger-hover": "on-danger",
         "success": "on-success"}
LITERAL = re.compile(r"#[0-9a-fA-F]{3,8}\b|\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color|color-mix|light-dark|"
                     r"(?:repeating-)?(?:linear|radial|conic)-gradient)\(", re.I)
COLOUR_PROPERTY = re.compile(r"^(?:color|background(?:-color|-image)?|border(?:-(?:top|right|bottom|left|block|inline)(?:-(?:start|end))?)?(?:-color)?|"
                             r"border-image(?:-source)?|outline(?:-color)?|fill|stroke|stop-color|flood-color|lighting-color|filter|"
                             r"box-shadow|text-shadow|caret-color|accent-color|scrollbar-color|-webkit-text-fill-color|"
                             r"-webkit-text-stroke(?:-color)?|text-emphasis(?:-color)?|text-decoration(?:-color)?|column-rule(?:-color)?)$")
COLOUR_VARS = re.compile(r"var\(--(?:color-[a-z0-9-]+|shadow-[a-z0-9-]+|border-width|focus-width|focus-offset)\)")
COLOUR_WORDS = {"var", "solid", "dashed", "dotted", "double", "none", "transparent", "inherit",
                "initial", "unset", "revert", "inset", "auto", "thin", "medium", "thick", "underline", "px", "rem",
                "em", "important"}
SYSTEM_COLOURS = {"canvas", "canvastext", "linktext", "visitedtext", "activetext", "buttonface", "buttontext",
                  "buttonborder", "field", "fieldtext", "highlight", "highlighttext", "graytext", "mark", "marktext"}
JS_LITERAL = re.compile(r"""["'`](#[0-9a-fA-F]{6}|#[0-9a-fA-F]{3}|(?:rgba?|hsla?)\([^"'`]*\))["'`]""")
JS_STYLE = re.compile(r"""\.style\b|\[\s*["']style["']\s*\]|cssText|setAttribute\(\s*["']style["']|["']?\bstyle["']?\s*:|"""
                      r"""innerHTML|outerHTML|insertAdjacentHTML|createElement\(\s*["']style["']|insertRule|adoptedStyleSheets|CSSStyleSheet""")
HTML_STYLE = re.compile(r"""<style\b|\sstyle\s*=""", re.I)


def fail(message):
    sys.exit(f"FAIL: {message}")


def rules(css):
    css = re.sub(r"/\*.*?\*/", "", css, flags=re.S)
    found = []

    def walk(i, context):
        while True:
            j = min((k for k in (css.find("{", i), css.find("}", i)) if k >= 0), default=-1)
            if j < 0 or css[j] == "}":
                return j + 1 if j >= 0 else len(css)
            prelude = " ".join(css[i:j].split())
            if prelude.startswith("@") and ";" in prelude:
                i += css[i:j].index(";") + 1
                continue
            if prelude.startswith("@"):
                i = walk(j + 1, context + (prelude,))
                continue
            end = css.find("}", j)
            if end < 0:
                fail(f"an unclosed rule after {prelude!r}")
            decls = []
            for part in css[j + 1:end].split(";"):
                prop, colon, value = part.partition(":")
                if colon:
                    decls.append((prop.strip().lower(), " ".join(value.split())))
            for selector in [s.strip() for s in prelude.split(",")] if not prelude.startswith(":root") else [prelude]:
                found.append((context, selector, decls))
            i = end + 1

    walk(0, ())
    return found


def tokens(found, key):
    out = {}
    for context, selector, decls in found:
        if (context, selector) == key:
            for prop, value in decls:
                if prop.startswith("--color-"):
                    out[prop.removeprefix("--color-")] = value
    return out


def schemes(css):
    found = rules(css)
    light, media, attr = (tokens(found, k) for k in (LIGHT, DARK_MEDIA, DARK_ATTR))
    problems = []
    if not light:
        problems.append("app.css defines no --color- token on :root")
    if not media:
        problems.append("app.css defines no dark tokens under @media (prefers-color-scheme: dark) :root:not([data-theme=\"light\"])")
    if media != attr:
        problems.append("the dark tokens under the media query and under :root[data-theme=\"dark\"] differ")
    for name, value in {**light, **media}.items():
        if not re.fullmatch(r"#[0-9A-Fa-f]{6}", value):
            problems.append(f"--color-{name} is {value!r}, not a six-digit hex colour")
    schemes_of = {}
    for context, selector, decls in found:
        for prop, value in decls:
            if prop == "color-scheme":
                schemes_of[(context, selector)] = value
    for key, want in ((LIGHT, "light dark"), (DARK_ATTR, "dark"), (LIGHT_ATTR, "light")):
        if schemes_of.get(key) != want:
            problems.append(f"{key[1]} sets color-scheme {schemes_of.get(key)!r}, not {want!r}")
    return {"light": light, "dark": {**light, **media}}, problems


def linear(c):
    c = c / 255
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def luminance(hexcolour):
    h = hexcolour.lstrip("#")
    r, g, b = (int(h[i:i + 2], 16) for i in (0, 2, 4))
    return 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)


def ratio(a, b):
    x, y = sorted((luminance(a), luminance(b)), reverse=True)
    return (x + 0.05) / (y + 0.05)


def pairs():
    out = [("text", f, b, USES[f]) for f in USES for b in BACKGROUNDS]
    out += [("text", f, b, u) for f, b, u in FILLED]
    out += [("non-text", "focus", b, "focus ring") for b in BACKGROUNDS + ["warning-bg"]]
    out += [("non-text", "border-strong", b, "field, switch and checkbox border") for b in BACKGROUNDS]
    out.append(("non-text", "disabled-border", "disabled-bg", "disabled field border"))
    out += [("non-text", "danger", b, "field error border and icon") for b in BACKGROUNDS]
    out += [("non-text", f, b, f"checked {f} segment") for f in ("buy", "sell") for b in ("surface", "bg")]
    out += [("non-text", f, "surface", "outcome box edge and icon") for f in ("success", "danger", "warning-text")]
    out.append(("text", "print-ink", "print-paper", "printed text and wordmark"))
    return out


def declared_pairs(found):
    out = []
    for context, selector, decls in found:
        d = dict(decls)
        fg = re.fullmatch(r"var\(--color-([a-z0-9-]+)\)(?: !important)?", d.get("color", ""))
        for prop in ("background", "background-color"):
            bg = re.fullmatch(r"var\(--color-([a-z0-9-]+)\)(?: !important)?", d.get(prop, ""))
            if fg and bg:
                pair = ("text", fg.group(1), bg.group(1), f"declared together in {' '.join(context + (selector,))}")
                if not any(p[1:3] == pair[1:3] for p in out):
                    out.append(pair)
    return out


def judge(scheme_tokens, wanted):
    lines, bad = [], []
    for kind, fg, bg, use in wanted:
        for scheme, t in scheme_tokens.items():
            if fg not in t or bg not in t:
                bad.append(f"{scheme} {fg} on {bg}: a token is missing")
                continue
            r = ratio(t[fg], t[bg])
            lines.append((kind, fg, bg, use, scheme, t[fg], t[bg], r))
            if r < NEED[kind]:
                bad.append(f"{scheme} {fg} {t[fg]} on {bg} {t[bg]} is {r:.2f}:1, under {NEED[kind]} for {kind} ({use})")
    return lines, bad


def fills_under_on_colours(found, scheme_tokens):
    bad = [f"{scheme}: fill {fill} or its {on} is not a token" for scheme, t in scheme_tokens.items()
           for fill, on in FILLS.items() if fill not in t or on not in t]
    for context, selector, decls in found:
        d = dict(decls)
        backs = [v for p, v in decls if p in ("background", "background-color")]
        if backs and "color" not in d:
            bad.append(f"{' '.join(context + (selector,))}: sets a background but not the colour of the text on it")
        for value in backs:
            for name in re.findall(r"var\(--color-([a-z0-9-]+)\)", value):
                on = FILLS.get(name)
                if on and d.get("color") != f"var(--color-{on})":
                    bad.append(f"{' '.join(context + (selector,))}: fill {name} sits under {d.get('color')!r}, not var(--color-{on})")
        colour = d.get("color", "")
        m = re.fullmatch(r"var\(--color-(on-[a-z]+)\)", colour)
        if m:
            allowed = {n for n, o in FILLS.items() if o == m.group(1)}
            under = {n for v in backs for n in re.findall(r"var\(--color-([a-z0-9-]+)\)", v)}
            if not under & allowed:
                bad.append(f"{' '.join(context + (selector,))}: {m.group(1)} text without its fill under it")
    return bad


def literals(found):
    bad = []
    declared = {prop for _, _, decls in found for prop, _ in decls if prop.startswith("--")}
    for context, selector, decls in found:
        for prop, value in decls:
            for name in re.findall(r"var\((--[a-z0-9-]+)", value):
                if name not in declared:
                    bad.append(f"{' '.join(context + (selector,))}: {prop} uses {name}, which app.css never declares")
    for context, selector, decls in found:
        where = " ".join(context + (selector,))
        for prop, value in decls:
            if prop.startswith("--"):
                if (context, selector) in TOKEN_RULES:
                    continue
                if prop.startswith("--color-") or prop.startswith("--shadow-"):
                    bad.append(f"{where}: {prop} is set outside the token rules")
                elif LITERAL.search(value) or re.search(r"[a-z]", re.sub(r"var\(--[a-z0-9-]+\)|[0-9.]+(?:ms|s|rem|em|px|%)?", "", value.lower())):
                    bad.append(f"{where}: {prop}: {value} is not a plain length or time outside the token rules")
                continue
            if LITERAL.search(value):
                bad.append(f"{where}: {prop}: {value} is a colour literal; use a --color- token")
                continue
            if COLOUR_PROPERTY.match(prop):
                others = [v for v in re.findall(r"var\(--[a-z0-9-]+\)", value) if not COLOUR_VARS.fullmatch(v)]
                if others:
                    bad.append(f"{where}: {prop}: {value} takes its colour from {others}, not a --color- token")
                rest = re.sub(r"var\(--[a-z0-9-]+\)", " ", value.lower())
                words = set(re.findall(r"[a-z][a-z-]*", rest)) - COLOUR_WORDS
                if "@media (forced-colors: active)" in context:
                    words -= SYSTEM_COLOURS
                if words:
                    bad.append(f"{where}: {prop}: {value} names a colour {sorted(words)}; use a --color- token")
    return bad


def sources(js, html, scheme_tokens):
    bad = []
    allowed = {scheme_tokens["light"].get(k, "").lower() for k in ("qr-dark", "qr-light")} - {""}
    if js is not None:
        for n, line in enumerate(js.splitlines(), 1):
            if JS_STYLE.search(line):
                bad.append(f"app.js:{n} sets a style from script: {line.strip()[:80]}")
            for value in JS_LITERAL.findall(line):
                if value.lower() not in allowed:
                    bad.append(f"app.js:{n} holds the colour {value}, not a qr-dark or qr-light token")
    if html is not None:
        for n, line in enumerate(html.splitlines(), 1):
            if HTML_STYLE.search(line):
                bad.append(f"index.html:{n} carries an inline style")
    return bad


def check(css, wanted=None, js=None, html=None):
    scheme_tokens, problems = schemes(css)
    found = rules(css)
    fixed = pairs() if wanted is None else wanted
    lines, bad = judge(scheme_tokens, fixed + [p for p in declared_pairs(found) if p[1:3] not in {q[1:3] for q in fixed}])
    return {"T1": problems + bad, "T2": fills_under_on_colours(found, scheme_tokens),
            "T3": literals(found) + sources(js, html, scheme_tokens), "lines": lines}


NAMES = {"T1": "page_colour_pairs_meet_wcag", "T2": "every_fill_sits_under_its_on_colour",
         "T3": "page_css_has_no_colour_outside_its_tokens"}


def main():
    if not CSS.is_file():
        fail(f"{CSS.relative_to(ROOT)} is missing")
    result = check(CSS.read_text(), js=JS.read_text(), html=HTML.read_text())
    failed = False
    for key, name in NAMES.items():
        if result[key]:
            failed = True
            print(f"FAIL {key} {name}: " + "; ".join(result[key][:12]))
        else:
            print(f"PASS {key} {name}")
    if not failed:
        n = len(result["lines"])
        low = min(result["lines"], key=lambda x: x[7] / NEED[x[0]])
        print(f"PASS: {n} pair readings from {CSS.relative_to(ROOT)}, the closest {low[4]} {low[1]} on {low[2]} at {low[7]:.2f}:1")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
