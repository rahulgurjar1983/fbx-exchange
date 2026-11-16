import email.utils
import json
import pathlib
import random
import re
import shutil
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import fbx_request

SIGN_JS = HERE.parent / "deploy" / "aws" / "try" / "sign.js"
MAX_SAFE = 2**53 - 1
SEED = 1_793_869_200
SLOW_MS = 2_000
PUBLISHED = [
    {
        "secret": bytes(range(32)).hex(),
        "generation": "6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071",
        "timestamp": 1_793_869_200_000,
        "nonce": 1_793_869_200_000_001,
        "method": "POST",
        "target": "/v1/orders",
        "body": '{"client_id":7,"side":"buy","price":10500000,"lots":10,"tif":"gtc"}',
        "want": "1252049a923d4498ca93d69a64e31427ff1122d43f8fc11f15dd8c6ccaed3d64",
    },
    {
        "secret": bytes(range(32)).hex(),
        "generation": "6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071",
        "timestamp": 1_793_869_200_000,
        "nonce": 1_793_869_200_000_002,
        "method": "GET",
        "target": "/v1/history?from_gen=6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071&from_seq=1&limit=100",
        "body": "",
        "want": "91f21445ab91260b81c08b03ae166e8299fa23f93073ca7519afe60be18e36c9",
    },
]
TARGETS = ["/v1/balance", "/v1/orders", "/v1/orders/open", "/v1/orders/42", "/v1/faucet", "/v1/history?from_gen={g}&from_seq=9&limit=5"]
BODIES = ["", "{}", '{"client_id":1,"side":"sell","price":1,"lots":1,"tif":"ioc"}', '{"note":"café ₿ \U0001f680"}']


def fail(message):
    sys.exit(f"FAIL: {message}")


def seeded_vectors():
    rng = random.Random(SEED)
    out = []
    for _ in range(64):
        generation = rng.randbytes(16).hex()
        out.append({
            "secret": rng.randbytes(32).hex(),
            "generation": generation,
            "timestamp": rng.randrange(1, 2**41),
            "nonce": rng.randrange(1, MAX_SAFE + 1),
            "method": rng.choice(["GET", "POST", "DELETE", "PATCH"]),
            "target": rng.choice(TARGETS).format(g=generation),
            "body": rng.choice(BODIES) + rng.choice(["", " ", str(rng.randrange(10**9))]),
        })
    return out


def expected_signature(v):
    return fbx_request.sign(bytes.fromhex(v["secret"]), v["generation"], v["timestamp"], v["nonce"], v["method"], v["target"], v["body"].encode())


KEY = {"account": "a" * 32, "id": "b" * 32, "scope": "trade", "secret": "c" * 64}
KEY_CASES = [
    (json.dumps(KEY), KEY),
    (json.dumps({**KEY, "scope": "read"}), {**KEY, "scope": "read"}),
    ("  " + json.dumps(KEY) + "\n", KEY),
    (json.dumps({**KEY, "extra": 1}), "keys"),
    (json.dumps({k: v for k, v in KEY.items() if k != "secret"}), "keys"),
    (json.dumps({**KEY, "scope": "withdraw"}), "scope"),
    (json.dumps({**KEY, "secret": "C" * 64}), "secret"),
    (json.dumps({**KEY, "secret": "c" * 63}), "secret"),
    (json.dumps({**KEY, "id": "b" * 31}), "id"),
    (json.dumps({**KEY, "account": 5}), "account"),
    ("not json", "JSON"),
    ("[1]", "keys"),
]
PRICE_CASES = [
    ("105000", "usdt", 10_500_000), ("105000.5", "usdt", 10_500_050), ("105000.25", "usdt", 10_500_025),
    ("0.01", "usdt", 1), ("10500025", "ticks", 10_500_025), ("1", "ticks", 1),
    ("105000.255", "usdt", None), ("-1", "usdt", None), ("1e5", "usdt", None), ("0", "usdt", None),
    ("0.00", "usdt", None), ("007", "ticks", None), ("1.5", "ticks", None), ("", "ticks", None),
    (" 1", "ticks", None), (str(MAX_SAFE), "ticks", MAX_SAFE), (str(MAX_SAFE + 1), "ticks", None),
    ("90071992547409.91", "usdt", MAX_SAFE), ("90071992547409.92", "usdt", None), ("01.5", "usdt", None),
    ("1.", "usdt", None), (".5", "usdt", None), ("5", "lots", None),
]
LOT_CASES = [("1", 1), ("10", 10), (str(MAX_SAFE), MAX_SAFE), ("0", None), ("1.0", None), ("-3", None), ("", None), ("08", None), (str(MAX_SAFE + 1), None)]
NONCE_CASES = [(0, 1_793_869_200_000), (1_793_869_200_000_000, 1_793_869_200_000), (1_793_869_300_000_000, 1_793_869_200_000)]
TARGET_CASES = [("7", "/v1/orders/7"), ("9007199254740991", "/v1/orders/9007199254740991"), ("", None), ("7a", None), ("../keys", None), ("-1", None), ("07", None)]
SEAL_CASES = [(1_793_869_200_000, 60_000), (1_793_869_201_234, 60_000), (1_793_869_259_999, 60_000), (1_793_869_200_250, 1_000), (1_793_869_200_000, 3_600_000)]


def offset_cases():
    rng = random.Random(SEED + 1)
    out = []
    for skew in (0, 400, -400, 999, 1_600, -1_600, 120_000, -3_600_000):
        sent = 1_793_869_200_000 + rng.randrange(0, 1_000)
        received = sent + rng.randrange(0, 900)
        server = (sent + received) // 2 + skew
        out.append((email.utils.formatdate(server // 1000, usegmt=True), sent, received))
    out.append(("not a date", 1_793_869_200_000, 1_793_869_200_100))
    out.append(("", 1_793_869_200_000, 1_793_869_200_100))
    out.append((email.utils.formatdate(1_793_869_320, usegmt=True), 1_793_869_200_000, 1_793_869_202_001))
    return out


def expected_offset(date, sent, received):
    if received - sent > SLOW_MS:
        return None
    try:
        parsed = email.utils.parsedate_to_datetime(date)
    except (TypeError, ValueError):
        return None
    if parsed is None:
        return None
    at = int(email.utils.parsedate_to_datetime(date).timestamp() * 1000) + 500
    raw = at - round((sent + received) / 2)
    return raw if abs(raw) > 1_000 else 0


def expected_price(text, unit):
    if unit == "ticks":
        n = int(text) if re.fullmatch(r"[1-9][0-9]*", text) else None
    elif unit == "usdt":
        m = re.fullmatch(r"(0|[1-9][0-9]*)(?:\.([0-9]{1,2}))?", text)
        n = int(m.group(1)) * 100 + int((m.group(2) or "").ljust(2, "0")) if m else None
    else:
        n = None
    return n if n is not None and 1 <= n <= MAX_SAFE else None


DRIVER = r"""
import { pathToFileURL } from "node:url";
const input = JSON.parse(await new Promise((done) => { let t = ""; process.stdin.on("data", (c) => { t += c; }); process.stdin.on("end", () => done(t)); }));
const m = await import(pathToFileURL(input.module).href);
const attempt = (f) => { try { return { ok: f() }; } catch (e) { return { error: String(e && e.message) }; } };
const out = { signatures: [] };
for (const v of input.vectors) out.signatures.push(await m.sign(v.secret, v.generation, v.timestamp, v.nonce, v.method, v.target, v.body));
out.keys = input.keys.map((t) => attempt(() => m.parseKey(t)));
out.prices = input.prices.map(([t, u]) => attempt(() => m.priceTicks(t, u)));
out.lots = input.lots.map((t) => attempt(() => m.wholeLots(t)));
out.nonces = input.nonces.map(([last, now]) => m.nextNonce(last, now));
out.offsets = input.offsets.map(([d, s, r]) => m.clockOffset(d, s, r));
out.targets = input.targets.map((t) => attempt(() => m.orderTarget(t)));
out.seals = input.seals.map(([now, interval]) => m.nextSealIn(now, interval));
out.history = attempt(() => m.historyTarget("6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071", "1", "100"));
out.historyBad = [["6F1C3E2A9B8D4F7E0A1B2C3D4E5F6071", "1", "100"], ["6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071", "x", "100"], ["6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071", "1", "1&x=2"]].map(([g, s, l]) => attempt(() => m.historyTarget(g, s, l)));
process.stdout.write(JSON.stringify(out));
"""


def main():
    node = shutil.which("node")
    if node is None:
        fail("node is required: the check runs the page's own sign.js")
    if not SIGN_JS.is_file():
        fail(f"{SIGN_JS.relative_to(HERE.parent)} is missing")
    vectors = PUBLISHED + seeded_vectors()
    for v in PUBLISHED:
        if expected_signature(v) != v["want"]:
            fail("fbx_request.sign no longer gives the published vectors")
    offsets = offset_cases()
    payload = {
        "module": str(SIGN_JS), "vectors": vectors, "keys": [t for t, _ in KEY_CASES],
        "prices": [[t, u] for t, u, _ in PRICE_CASES], "lots": [t for t, _ in LOT_CASES],
        "nonces": NONCE_CASES, "offsets": offsets, "targets": [t for t, _ in TARGET_CASES], "seals": SEAL_CASES,
    }
    run = subprocess.run([node, "--input-type=module", "-e", DRIVER], input=json.dumps(payload), capture_output=True, text=True, timeout=120, check=False)
    if run.returncode != 0:
        fail(f"node exited {run.returncode}: {run.stderr[-2000:]}")
    got = json.loads(run.stdout)
    for i, v in enumerate(vectors):
        if got["signatures"][i] != expected_signature(v):
            fail(f"vector {i} ({v['method']} {v['target']}): sign.js gave {got['signatures'][i]}, fbx_request.sign {expected_signature(v)}")
    print(f"PASS: sign.js signs the {len(PUBLISHED)} published vectors and {len(vectors) - len(PUBLISHED)} seeded ones exactly as check/fbx_request.py does")
    for (text, want), answer in zip(KEY_CASES, got["keys"]):
        if isinstance(want, dict):
            if answer.get("ok") != want:
                fail(f"parseKey({text!r}) gave {answer}, not {want}")
        elif "error" not in answer or want not in answer["error"]:
            fail(f"parseKey({text!r}) gave {answer}, not a refusal naming {want}")
    print(f"PASS: the key-line parser takes {sum(isinstance(w, dict) for _, w in KEY_CASES)} key lines and refuses {sum(not isinstance(w, dict) for _, w in KEY_CASES)}, each by name")
    for (text, unit, want), answer in zip(PRICE_CASES, got["prices"]):
        if want != expected_price(text, unit) or answer.get("ok") != want or (want is None and "error" not in answer):
            fail(f"priceTicks({text!r}, {unit!r}) gave {answer}, not {want}")
    for (text, want), answer in zip(LOT_CASES, got["lots"]):
        if answer.get("ok") != want or (want is None and "error" not in answer):
            fail(f"wholeLots({text!r}) gave {answer}, not {want}")
    print(f"PASS: prices in USDT or ticks and whole lots parse exactly, {len(PRICE_CASES) + len(LOT_CASES)} cases")
    for (last, now), answer in zip(NONCE_CASES, got["nonces"]):
        if answer != max(last + 1, now * 1000):
            fail(f"nextNonce({last}, {now}) gave {answer}")
    for case, answer in zip(offsets, got["offsets"]):
        if answer != expected_offset(*case):
            fail(f"clockOffset{case} gave {answer}, not {expected_offset(*case)}")
    print(f"PASS: nonces rise past the last one; the Date header's offset is taken only past 1 s, and an invalid Date or a round trip over 2 s gives none, {len(offsets)} cases")
    for (text, want), answer in zip(TARGET_CASES, got["targets"]):
        if answer.get("ok") != want or (want is None and "error" not in answer):
            fail(f"orderTarget({text!r}) gave {answer}, not {want}")
    for (now, interval), answer in zip(SEAL_CASES, got["seals"]):
        if answer != interval - now % interval:
            fail(f"nextSealIn({now}, {interval}) gave {answer}")
    if got["history"].get("ok") != PUBLISHED[1]["target"] or any("error" not in a for a in got["historyBad"]):
        fail(f"historyTarget gave {got['history']} and {got['historyBad']}")
    print("PASS: order and history targets are built only from digits and lower-case hex, and the seal countdown follows the UTC-aligned schedule")


if __name__ == "__main__":
    main()
