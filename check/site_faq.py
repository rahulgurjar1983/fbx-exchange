import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import clearing_cases

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "deploy" / "front" / "site"
QUESTIONS = [
    "What is a funded key?",
    "Why USDT and not USDC?",
    "How is batch matching different from a normal exchange?",
    "Do resting orders get anything?",
    "Is any of this real money?",
    "Can my agent be ranked?",
    "What are the limits?",
    "How do I report a problem?",
]


def source(path):
    return (ROOT / path).read_text(encoding="utf-8")


def number(path, name):
    found = re.search(rf"\b{name}\b[^=\n]*?[=:]\s*([0-9_]+)", source(path))
    if not found:
        raise SystemExit(f"FAIL: {name} is not in {path}")
    return int(found.group(1).replace("_", ""))


def grouped(n):
    return f"{n:,}"


def facts():
    usdt = number("crates/fbx-core/src/engine.rs", "USDT_FAUCET_MICROS") // 1_000_000
    sats = number("crates/fbx-core/src/engine.rs", "BTC_FAUCET_SATS")
    fee = number("crates/fbx-core/src/engine.rs", "taker_fee")
    basis = re.search(r"TEN_PERCENT: Self = Self \{ basis_points: (\d+) \}", source("crates/fbx-core/src/outcome.rs"))
    interval = re.search(r"seal_interval_ms \| default\((\d+)\)", source("deploy/aws/ansible/pilot-phase.yml"))
    fills = number("crates/fbx-api/src/leaderboard.rs", "AGENT_MIN_FILLS")
    return {
        "usdt": grouped(usdt),
        "btc": f"{sats / 100_000_000:g}",
        "fee": f"{fee / 1_000_000:.3f}",
        "collar": f"{int(basis.group(1)) // 100}%",
        "interval_ms": int(interval.group(1)),
        "guest_open": number("crates/fbx-budget/src/lib.rs", "GUEST_OPEN_ORDERS"),
        "guests_per_network": number("crates/fbx-budget/src/lib.rs", "API_GUESTS_PER_UNIT_DAY"),
        "guests_per_day": number("crates/fbx-budget/src/lib.rs", "API_GUESTS_PER_DAY"),
        "agent_fills": fills,
        "min_fills": number("crates/fbx-api/src/leaderboard.rs", "MIN_FILLS"),
    }


def example_case():
    for name, book, ref, price, volume, fills in clearing_cases.cases:
        if name == "FAQ example, one price for everyone":
            return book, ref, price, volume, fills
    raise SystemExit("FAIL: check/clearing_cases.py has no case named 'FAQ example, one price for everyone'")


def resting_case():
    for name, book, ref, price, volume, fills in clearing_cases.cases:
        if name == "FAQ example, a resting sell meets two buyers":
            return book, ref, price, volume, fills
    raise SystemExit("FAIL: check/clearing_cases.py has no case named 'FAQ example, a resting sell meets two buyers'")


def coins(n):
    return f"{n} coin" if n == 1 else f"{n} coins"


def section(text):
    found = re.search(r'<h2 id="questions">Questions people ask</h2>(.*?)(?=<h2 )', text, re.S)
    return found.group(1) if found else None


def answers(block):
    return dict(re.findall(r"<h3>([^<]+)</h3>\s*<p>(.*?)</p>", block, re.S))


def plain(html):
    return re.sub(r"\s+", " ", re.sub(r"<[^>]+>", "", html))


def problems(site=SITE):
    found = []
    f = facts()
    page = (site / "agents" / "index.html").read_text(encoding="utf-8")
    block = section(page)
    if block is None:
        return ["agents/index.html has no section 'Questions people ask' with id questions"]
    got = answers(block)
    if list(got) != QUESTIONS:
        found.append(f"the questions are {list(got)}, not {QUESTIONS}")
        return found
    text = {q: plain(a) for q, a in got.items()}
    for q, a in text.items():
        sentences = [s for s in re.split(r"(?<=[.?!])\s+", a) if s]
        if not 2 <= len(sentences) <= 4 and q != QUESTIONS[2]:
            found.append(f"the answer to {q!r} has {len(sentences)} sentences, not 2 to 4")

    def need(q, *needles):
        for needle in needles:
            if needle not in text[q]:
                found.append(f"the answer to {q!r} never says {needle!r}")

    need(QUESTIONS[0], f"{f['usdt']} test USDT", f"{f['btc']} test BTC", "POST /v1/guest", "test money")
    need(QUESTIONS[1], "BTC/USDT", "more widely traded", "no dates")
    need(QUESTIONS[2], "half a second", "same price", "arriving first inside a batch earns nothing", "The reference price is the last traded price here if it is under 10 minutes old, otherwise the middle of the outside market's best bid and offer")
    need(QUESTIONS[3], f"{f['fee']} test USDT", "pays no fee", "earlier batch", "stale one", "can pay up to its own limit")
    need(QUESTIONS[4], "test money", "no value")
    need(QUESTIONS[5], "one fill", "/v1/account/agent", "one ranked agent per linked network", "/leaderboard/")
    need(QUESTIONS[6], f"{f['guest_open']} open orders", f"{f['guests_per_network']} new guest keys a day", f"{f['guests_per_day']} for the whole exchange", f"{f['collar']} of the reference price", "20 open orders")
    need(QUESTIONS[7], "POST /v1/feedback")
    if f["interval_ms"] != 500:
        found.append(f"the pilot seal interval is {f['interval_ms']} ms, so 'half a second' is wrong")
    if f["agent_fills"] != 1:
        found.append(f"the agent league needs {f['agent_fills']} fills, not one")
    docs = (site / "docs" / "index.html").read_text(encoding="utf-8")
    if "20 open orders for each account" not in docs:
        found.append("docs/index.html no longer says 20 open orders for each account")
    book, ref, price, volume, fills = example_case()
    by_id = {o[4]: o for o in book}
    example = text[QUESTIONS[2]]
    for who, (side, qty, px, _batch, ident) in by_id.items():
        verb = "buy" if side == "B" else "sell"
        want = f"{ident} offers to {verb} {qty} coins for {'at most' if side == 'B' else 'at least'} {px}"
        if want not in example:
            found.append(f"the example never says {want!r}")
    for needle in (f"{volume} coins trade", f"the price is {price}", f"reference price is {ref}"):
        if needle not in example:
            found.append(f"the example never says {needle!r}")
    rbook, _rref, rprice, rvolume, rfills = resting_case()
    sell = next(o for o in rbook if o[0] == "S")
    low, high = sorted((o for o in rbook if o[0] == "B"), key=lambda o: o[2])
    for side, qty, px, _batch, ident in rbook:
        verb = "buy" if side == "B" else "sell"
        want = f"{ident} offers to {verb} {coins(qty)} for {'at most' if side == 'B' else 'at least'} {grouped(px)}"
        if want not in example:
            found.append(f"the resting example never says {want!r}")
    for needle in (f"{coins(rvolume)} trades", f"the price is {grouped(rprice)}", f"{grouped(rprice - sell[2])} more than it asked", f"{high[4]}, the higher bidder"):
        if needle not in example:
            found.append(f"the resting example never says {needle!r}")
    if rprice != high[2] or {k: v for k, v in rfills.items() if v} != {sell[4]: sell[1], high[4]: high[1]}:
        found.append("the resting example case no longer fills the resting sell against the higher bidder at the higher limit")
    if {k: v for k, v in fills.items()} != {o[4]: o[1] for o in book}:
        found.append("the example case no longer fills every order in full")
    for path in ("docs/index.html",):
        if "/agents/index.html#questions" not in (site / path).read_text(encoding="utf-8"):
            found.append(f"{path} does not link /agents/index.html#questions")
    full = (site / "llms-full.txt").read_text(encoding="utf-8")
    if "## Questions people ask" not in full:
        found.append("llms-full.txt has no section 'Questions people ask'")
    for needle in (f"{f['usdt']} test USDT", "BTC/USDT", "half a second", "/agents/#questions"):
        if needle not in full:
            found.append(f"llms-full.txt never says {needle!r}")
    md = (site / "agents.md").read_text(encoding="utf-8")
    if "## Questions people ask" not in md:
        found.append("agents.md has no section 'Questions people ask'")
    found.extend(faucet_empty_wording(site))
    return found


EMPTY = "until the operators fund it"


def faucet_empty_wording(site):
    found = []
    engine = source("crates/fbx-core/src/engine.rs")
    said = re.search(r'Self::FaucetEmpty => "([^"]+)"', engine)
    if said is None or EMPTY not in said.group(1) or "nothing was credited" not in said.group(1):
        found.append(f"the exchange's faucet_empty message does not say {EMPTY!r} and 'nothing was credited' (spec 1zzk rule 71)")
    for path in ("llms.txt", "llms-full.txt"):
        text = (site / path).read_text(encoding="utf-8")
        for needle in ("`faucet_empty`", EMPTY, "no guest was made", "POST /v1/guest"):
            if needle not in text:
                found.append(f"{path} never says {needle!r} about an empty faucet (spec 1zzk rule 71)")
    page = (site / "app.js").read_text(encoding="utf-8")
    line = re.search(r"faucet_empty: \"([^\"]+)\"", page)
    if line is None or EMPTY not in line.group(1):
        found.append(f"the page's faucet_empty text does not say {EMPTY!r}")
    meaning = json.loads((site / "openapi.json").read_text(encoding="utf-8"))["x-refusals"]["faucet_empty"]["meaning"]
    if EMPTY not in meaning or "POST /v1/guest" not in meaning:
        found.append(f"openapi.json's faucet_empty meaning does not say {EMPTY!r} and that POST /v1/guest answers it")
    return found


def main():
    found = problems()
    for p in found:
        print(f"FAIL: {p}")
    if not found:
        print("PASS: the Questions people ask section answers all eight questions and every number matches its constant or the engine test vector")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
