import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "deploy" / "front" / "site"
sys.path.insert(0, str(ROOT / "check"))
import page_contrast as pc

NEED = 3.0
NAME = "FbatchEx"
INLINE_PARTS = {"logo-ink": "text", "logo-buy": "buy", "logo-sell": "sell"}
INLINE_ORDER = ["logo-ink", "logo-buy", "logo-sell", "logo-ink", "logo-ink"]
CAP = 24
HEADER_MIN_PX = 20
X_HEIGHT = 1056 * 24 / 1490
X_FOOT = 301.5 * 24 / 1490
DIAMOND_MIN = 2 * CAP / HEADER_MIN_PX
EPS = 0.05
MEDIA_FILLS = {"@media (forced-colors: active)": re.compile(r"canvastext", re.I),
               "@media print": re.compile(r"var\(--color-print-ink\)(?: !important)?")}
TAGS = {"svg", "title", "rect", "path"}
ATTRIBUTES = {"xmlns", "viewBox", "width", "height", "role", "aria-label", "x", "y", "rx", "ry", "fill", "d"}
VERSIONS = {
    "logo.svg": {"scheme": "light", "background": ("light", "bg"),
                 "parts": [("light", "text"), ("light", "buy"), ("light", "sell"), ("light", "text"), ("light", "text")]},
    "logo-dark.svg": {"scheme": "dark", "background": ("dark", "bg"),
                      "parts": [("dark", "text"), ("dark", "buy"), ("dark", "sell"), ("dark", "text"), ("dark", "text")]},
    "logo-mono.svg": {"scheme": "print", "background": "#FFFFFF",
                      "parts": ["#000000", "#000000", "#000000", "#000000", "#000000"]},
    "icon.svg": {"scheme": "tile", "background": ("light", "accent"),
                 "parts": [("light", "accent"), ("light", "on-accent"), ("dark", "buy"), ("dark", "sell")]},
}


def local(tag):
    return tag.rsplit("}", 1)[-1]


def outlines(name, text, allowed=ATTRIBUTES):
    if re.search(r"<\?(?!xml\s)|<!", text):
        return [f"{name} has a processing instruction, doctype or entity"], None
    try:
        root = ET.fromstring(text)
    except ET.ParseError as e:
        return [f"{name} is not well-formed XML: {e}"], None
    bad = []
    if local(root.tag) != "svg":
        bad.append(f"{name}: the root is {local(root.tag)}, not svg")
    for e in root.iter():
        tag = local(e.tag)
        if tag not in TAGS:
            bad.append(f"{name}: has a <{tag}> element; only {sorted(TAGS)} are drawn")
        for attr, value in e.attrib.items():
            a = local(attr)
            if a not in allowed:
                bad.append(f"{name}: <{tag}> has a {a} attribute; only {sorted(allowed)} are allowed")
            if re.search(r"url\(|https?:|javascript:", value):
                bad.append(f"{name}: <{tag}> {a} refers outside the file: {value}")
        if tag in ("rect", "path") and not re.fullmatch(r"#[0-9A-Fa-f]{6}", e.get("fill", "")):
            bad.append(f"{name}: <{tag}> has fill {e.get('fill')!r}, not a hex colour")
    if root.get("role") != "img" or root.get("aria-label") != NAME:
        bad.append(f"{name}: the svg is not role=img named {NAME}")
    titles = [e.text for e in root.iter() if local(e.tag) == "title"]
    if titles != [NAME]:
        bad.append(f"{name}: its title is {titles}, not [{NAME!r}]")
    return bad, root


def fills(root):
    return [e.get("fill") for e in root.iter() if local(e.tag) in ("rect", "path")]


def colour(scheme_tokens, ref):
    if isinstance(ref, str):
        return ref
    scheme, token = ref
    return scheme_tokens[scheme].get(token)


def contrast(name, root, scheme_tokens):
    v = VERSIONS[name]
    want = [colour(scheme_tokens, p) for p in v["parts"]]
    got = [(f or "").upper() for f in fills(root)]
    bad = []
    if got != [(w or "").upper() for w in want]:
        bad.append(f"{name}: fills {got}, not the tokens {want}")
    background = (colour(scheme_tokens, v["background"]) or "").upper()
    readings = []
    for f in set(got):
        if f == background:
            continue
        if not re.fullmatch(r"#[0-9A-F]{6}", f) or not re.fullmatch(r"#[0-9A-F]{6}", background):
            bad.append(f"{name}: {f} on {background} is not a pair of hex colours")
            continue
        r = pc.ratio(f, background)
        readings.append(r)
        if r < NEED:
            bad.append(f"{name}: {f} on {background} is {r:.2f}:1, under {NEED}")
    return bad, readings


def drawn(root):
    return [(local(e.tag), {k: v for k, v in e.attrib.items() if local(k) not in ("fill", "class")})
            for e in root.iter() if local(e.tag) in ("rect", "path")]


def parsed(text):
    try:
        return ET.fromstring(text) if text else None
    except ET.ParseError:
        return None


def header(index, logo_text, css):
    found = re.findall(r"<svg\b.*?</svg>", index, re.S | re.I)
    placed = re.findall(r'<a class="brand" href="/">(<svg\b.*?</svg>)</a>', index, re.S)
    if len(found) != 1 or placed != found:
        return [f"index.html has {len(found)} inline svg wordmarks, not 1"], ["index.html has no header wordmark to colour"]
    bad, root = outlines("index.html's wordmark", found[0].replace(' class="', ' fill="#000000" class="'), ATTRIBUTES | {"class"})
    if re.search(r"<img\b", index, re.I):
        bad.append("index.html has an <img>, which the second factor screen refuses (browser.py main_flow)")
    if root is None:
        return bad, ["index.html's wordmark could not be read"]
    for e in root.iter():
        if "class" in e.attrib and local(e.tag) not in ("rect", "path", "svg"):
            bad.append(f"index.html's wordmark: <{local(e.tag)}> has a class")
    logo = parsed(logo_text)
    size = None if logo is None else (logo.get("width"), logo.get("height"))
    if root.get("class") != "wordmark" or (root.get("width"), root.get("height")) != size:
        bad.append("index.html's wordmark is not class wordmark with logo.svg's width and height")
    classes = [e.get("class") for e in root.iter() if local(e.tag) in ("rect", "path")]
    l2 = []
    if classes != INLINE_ORDER:
        l2.append(f"index.html's wordmark parts are classed {classes}, not {INLINE_ORDER}")
    if logo is None or drawn(root) != drawn(logo) or root.get("viewBox") != logo.get("viewBox"):
        bad.append("index.html's wordmark is not drawn with logo.svg's viewBox and outlines")
    rules = {}
    for context, selector, decls in pc.rules(css):
        for prop, value in decls:
            ok_media = len(context) == 1 and context[0] in MEDIA_FILLS and MEDIA_FILLS[context[0]].fullmatch(value)
            if prop == "fill" and (selector not in {f".{c}" for c in INLINE_PARTS} or (context and not ok_media)):
                l2.append(f"app.css sets fill in {' '.join(context + (selector,))}, outside .logo-ink, .logo-buy and .logo-sell")
        if not context:
            rules.setdefault(selector, {}).update(dict(decls))
    for cls, token in INLINE_PARTS.items():
        got = rules.get(f".{cls}", {}).get("fill")
        if got != f"var(--color-{token})":
            l2.append(f"app.css fills .{cls} with {got!r}, not var(--color-{token})")
    return bad, l2


def subpaths(d):
    out = []
    for part in re.findall(r"M[^M]*", d):
        if re.search(r"[^MLZ0-9.\s-]", part):
            return None
        nums = [float(v) for v in re.findall(r"-?[0-9.]+", part)]
        out.append(list(zip(nums[0::2], nums[1::2])))
    return out


def area(ring):
    return sum(x1 * y2 - x2 * y1 for (x1, y1), (x2, y2) in zip(ring, ring[1:] + ring[:1])) / 2


def inside(point, ring):
    x, y = point
    hit = False
    for (x1, y1), (x2, y2) in zip(ring, ring[1:] + ring[:1]):
        if (y1 > y) != (y2 > y) and x < x1 + (y - y1) * (x2 - x1) / (y2 - y1):
            hit = not hit
    return hit


def geometry(name, root, has_x):
    bad = []
    rects = [e for e in root.iter() if local(e.tag) == "rect"]
    if name == "icon.svg":
        rects = rects[1:]
    if len(rects) != 3:
        return [f"{name}: {len(rects)} F parts, not a stem and two bars"]
    (sx, sy, sw, sh), (ux, uy, uw, uh), (lx, ly, lw, lh) = (
        tuple(float(r.get(k, "0")) for k in ("x", "y", "width", "height")) for r in rects)
    if abs(sh - CAP) > EPS:
        bad.append(f"{name}: the stem is {sh} tall, not {CAP}")
    if abs(uw - lw) > EPS or abs(uh - lh) > EPS or abs(ux - lx) > EPS:
        bad.append(f"{name}: the bars differ ({uw}x{uh} at {ux}, {lw}x{lh} at {lx})")
    if uw >= sh / 2:
        bad.append(f"{name}: the bars are {uw} long, not under half the stem's {sh}")
    if abs(uy - sy) > EPS or ly + lh - sy > CAP / 2 + EPS:
        bad.append(f"{name}: the bars are not in the upper half of the stem")
    if abs((ly - uy - uh) - uh) > EPS:
        bad.append(f"{name}: the gap between the bars is {ly - uy - uh:.2f}, not one bar thickness {uh}")
    gap = ux - sx - sw
    if gap > uh + EPS or gap * HEADER_MIN_PX / CAP < 1 - EPS:
        bad.append(f"{name}: the stem-to-bar gap {gap:.2f} is over one bar thickness {uh} or under 1 CSS px at a {HEADER_MIN_PX} px cap")
    if not has_x:
        return bad
    paths = [e.get("d", "") for e in root.iter() if local(e.tag) == "path"]
    parts = subpaths(paths[-1]) if len(paths) >= 2 else None
    if not parts or len(parts) != 2 or len(parts[1]) != 4:
        return bad + [f"{name}: the x is not one path of its strokes and a four-cornered cut-out"]
    outer, hole = parts
    a, b, c, d = hole
    diagonals = (abs(a[0] - c[0]) + abs(a[1] - c[1]), abs(b[0] - d[0]) + abs(b[1] - d[1]))
    upright = (abs(a[0] - c[0]) < EPS or abs(a[1] - c[1]) < EPS) and (abs(b[0] - d[0]) < EPS or abs(b[1] - d[1]) < EPS)
    if not upright or abs(diagonals[0] - diagonals[1]) > EPS or min(diagonals) < DIAMOND_MIN - EPS:
        bad.append(f"{name}: the cut-out is not a square turned 45 degrees with diagonals of at least {DIAMOND_MIN} ({diagonals})")
    if area(outer) * area(hole) >= 0:
        bad.append(f"{name}: the cut-out is wound the same way as the x, so it fills in")
    if not all(inside(p, outer) for p in hole):
        bad.append(f"{name}: the cut-out does not lie inside the x")
    ys = [p[1] for p in outer]
    if abs(max(ys) - min(ys) - X_HEIGHT) > EPS:
        bad.append(f"{name}: the x is {max(ys) - min(ys):.2f} tall, not Inter's x-height {X_HEIGHT:.2f}")
    feet = sorted(p[0] for p in outer if abs(p[1] - max(ys)) < EPS)
    widths = [feet[i + 1] - feet[i] for i in range(0, len(feet) - 1, 2)]
    if len(widths) != 2 or any(abs(w - X_FOOT) > EPS for w in widths):
        bad.append(f"{name}: the x's feet are {widths} wide, not Inter's {X_FOOT:.2f}")
    return bad


def check(texts, css, index=None):
    scheme_tokens, problems = pc.schemes(css)
    l1, l2, l6, readings = [], list(problems), [], []
    for name in VERSIONS:
        if name not in texts:
            l1.append(f"{name} is missing from deploy/front/site")
            l2.append(f"{name} is missing, so none of its colours is judged")
            continue
        bad, root = outlines(name, texts[name])
        l1 += bad
        if root is not None:
            l6 += geometry(name, root, name != "icon.svg")
            bad, got = contrast(name, root, scheme_tokens)
            l2 += bad
            readings += got
    if index is not None:
        bad, colours = header(index, texts.get("logo.svg"), css)
        l1 += bad
        l2 += colours
        found = re.findall(r"<svg\b.*?</svg>", index, re.S | re.I)
        root = parsed(found[0]) if len(found) == 1 else None
        l6 += ["index.html has no inline wordmark to measure"] if root is None else geometry("index.html's wordmark", root, True)
    return {"L1": l1, "L2": l2, "L6": l6, "readings": readings}


NAMES = {"L1": "logo_svgs_are_outlines_with_no_external_reference", "L2": "logo_colours_meet_their_contrast",
         "L6": "logo_reads_as_F_and_x_keeps_its_cut_out"}


def index_markup():
    index = (SITE / "index.html").read_text()
    fragment = SITE / "header.html"
    return index.replace("<site-header></site-header>", fragment.read_text()) if fragment.is_file() else index


def main():
    texts = {n: (SITE / n).read_text() for n in VERSIONS if (SITE / n).is_file()}
    result = check(texts, (SITE / "app.css").read_text(), index_markup())
    failed = False
    for key, name in NAMES.items():
        if result[key]:
            failed = True
            print(f"FAIL {key} {name}: " + "; ".join(result[key][:12]))
        else:
            print(f"PASS {key} {name}")
    if not failed:
        print(f"PASS: {len(VERSIONS)} logo files, {len(result['readings'])} fill readings, the lowest {min(result['readings']):.2f}:1")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
