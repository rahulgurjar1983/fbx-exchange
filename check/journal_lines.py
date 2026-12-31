import base64
import copy
import datetime
import hashlib
import json
import ipaddress
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bech32_bip350
import ed25519_rfc8032
import networks
import secp256k1_sec1
import snapshot_encoding_4

TESTS = Path(__file__).resolve().parent.parent / "crates" / "fbx-journal" / "tests"
LINES = TESTS / "record_lines.json"
LINES_FORMAT_2 = TESTS / "record_lines_format2.json"
LINES_MAINNET = TESTS / "record_lines_mainnet.json"
LINES_FAUCET = TESTS / "record_lines_faucet.json"
LINES_PILOT_ETH = TESTS / "record_lines_pilot_eth.json"
LINES_KILL_SWITCHES = TESTS / "record_lines_kill_switches.json"
STAGES = ("S1", "S2", "final")
MAINNET_FILE_STAGE = "final"
VECTORS = TESTS / "seal_commitment.json"
COMMITMENTS = {v["commitment"] for v in json.loads(VECTORS.read_text())}
LIMIT = 2**53 - 1
AMOUNT = 2**126
ADMIT = 2**125
HARD_MAXIMUM = {"BTC": 21_000_000 * 10**8, "ETH": 10**9 * 10**18, "TRX": 10**12 * 10**6, "USDT": 10**12 * 10**6}
IDENTITY_AMOUNT = 2**256 - 1
LOT = 10000
FAUCET_CREDITS = [{"amount": "10000000", "asset": "BTC"}, {"amount": "10000000000", "asset": "USDT"}]
FAUCET_LISTED = "faucet_assets, if present, is a list of faucet assets, BTC or USDT, by id rising and unique (plan 1zb section 16)"


def canonical(record):
    return json.dumps(record, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def numbers(value):
    if isinstance(value, bool) or value is None or isinstance(value, str):
        return
    if isinstance(value, int):
        yield value
    elif isinstance(value, dict):
        for v in value.values():
            yield from numbers(v)
    elif isinstance(value, list):
        for v in value:
            yield from numbers(v)
    else:
        raise TypeError(f"not allowed in a record: {value!r}")


BOOK_KINDS = {
    "seal", "seal_skipped", "order_accepted", "order_rejected", "order_cancelled", "order_modified",
    "order_replaced", "order_expired", "request_queued", "request_refused", "outcome", "fill", "fee_released",
}
CUSTODY_KINDS = {
    "format_upgrade", "deposit_address", "house_address", "house_funded", "foreign_received", "deposit_quarantined", "deposit_credited",
    "deposit_suspense", "deposit_removed", "suspense_credited", "withdrawal_requested", "withdrawal_cancelled",
    "withdrawal_prepared", "withdrawal_sent", "withdrawal_broadcast", "withdrawal_completed", "withdrawal_reopened",
    "withdrawal_paid_twice", "withdrawal_paid_twice_reversed", "withdrawal_failed", "withdrawal_failure_reversed",
    "house_adjusted", "limits_changed", "custody_cursor", "reconciliation", "segment_confirmed",
}
PILOT_TAGS = {
    kind: ("fbx-" + kind.replace("_", "-") + "-v1").encode()
    for kind in ("pilot_account_enrolled", "owner_wallet_added", "owner_wallet_removed", "owner_wallet_confirmed", "attempt_resolved", "rail_paused", "rail_resumed", "rail_closing")
}
PILOT_KINDS = set(PILOT_TAGS) | {"attempt_authorized", "funding_stop"}
MAINNET_TAGS = dict(PILOT_TAGS, house_address=b"fbx-house-address-v1", house_adjusted=b"fbx-house-adjusted-v1", limits_changed=b"fbx-limits-changed-v1")
CUSTODY_KINDS |= PILOT_KINDS
ZR_KINDS = {"sweep_requested", "top_up_requested", "attempt_execution_failed"}
ZR_TAGS = {"deposit_address": b"fbx-deposit-address-v1"}
ATTEMPT_KINDS = {
    "attempt_authorized", "withdrawal_prepared", "withdrawal_broadcast", "withdrawal_sent", "withdrawal_cancelled", "withdrawal_completed", "withdrawal_reopened",
    "withdrawal_paid_twice", "withdrawal_paid_twice_reversed", "withdrawal_failed", "withdrawal_failure_reversed", "attempt_resolved", "attempt_execution_failed",
}
CUSTODY_KINDS |= ZR_KINDS
SWITCHES = ("market_halt", "deposits_stop", "withdrawals_stop")
SWITCH_TAGS = {kind: ("fbx-" + kind.replace("_", "-") + "-v1").encode() for kind in SWITCHES}
CUSTODY_KINDS |= set(SWITCHES)
SKIP_REASONS = ("clock", "records", "outcome", "late", "restart")
HALT_EFFECTS_LATER = True
DEPOSIT_STOP_EFFECTS_LATER = True
WITHDRAWAL_STOP_EFFECTS_LATER = True
PRE_TICK_KINDS = PILOT_KINDS | ZR_KINDS | set(SWITCHES) | {"withdrawal_prepared", "withdrawal_requested", "deposit_credited", "deposit_suspense", "suspense_credited", "deposit_address", "house_address"}
KEY_KINDS = {"key_created", "key_scopes_changed", "key_revoked"}
NO_BOOK = KEY_KINDS | {"launch", "clock_sample", "region_loss_recovery", "account_opened", "faucet_credit", "cancel_all", "rotation", "snapshot"} | CUSTODY_KINDS
LISTING = {
    "base": "BTC",
    "book": "BTC-USDT",
    "exercise_style": None,
    "expiry": None,
    "instrument_id": None,
    "lot": 10000,
    "max_lots": 10000000,
    "option_type": None,
    "product": "spot",
    "quote": "USDT",
    "rule_version": 1,
    "settlement": "USDT",
    "settlement_style": None,
    "strike": None,
    "tick": 10000,
}
ASSETS_1 = [{"asset": "BTC", "scale": 8}, {"asset": "USDT", "scale": 6}]
MARKET_KEYS = {"max_lots", "max_open", "max_price", "max_value", "min_price"}
MARKET_REASONS = ("too_large", "price_range", "value_too_large")
ASSETS_2 = [{"asset": "BTC", "scale": 8}, {"asset": "ETH", "scale": 18}, {"asset": "TRX", "scale": 6}, {"asset": "USDT", "scale": 6}]
ASSET_IDS = [a["asset"] for a in ASSETS_2]
USER_ASSETS = {"BTC", "USDT"}
RAIL_IDS = {
    "BTC/bitcoin-testnet4", "USDT/tron-nile", "TRX/tron-nile", "USDT/ethereum-sepolia", "ETH/ethereum-sepolia",
    "BTC/bitcoin-regtest", "USDT/ethereum-anvil", "ETH/ethereum-anvil", "USDT/tron-tre", "TRX/tron-tre",
}
MAINNET_RAILS = {"BTC/bitcoin", "ETH/ethereum", "USDT/ethereum"}
RAIL_IDS |= MAINNET_RAILS
REHEARSAL_SETS = ({"BTC/bitcoin-testnet4", "ETH/ethereum-sepolia", "USDT/ethereum-sepolia"}, {"BTC/bitcoin-regtest", "ETH/ethereum-anvil", "USDT/ethereum-anvil"})
TOP_UP_CAP = 10**16
INDEX_TOP = 2**31 - 1
GAS_FLOOR = 21000
TETHER = "0xdac17f958d2ee523a2206206994597c13d831ec7"
ETH_ZERO = "0x" + "0" * 40
PILOT_CAPS = {"BTC": 50_000, "USDT": 50_000_000}
PILOT_LAUNCH = {"BTC": {"deposit_day": 180_000, "day": 1_800_000, "exchange_day": 1_800_000, "net": 90_000}, "USDT": {"deposit_day": 100_000_000, "day": 1_000_000_000, "exchange_day": 1_000_000_000, "net": 50_000_000}}
PILOT_MAXIMUM = {"BTC": {"deposit_day": 270_000, "day": 2_700_000, "exchange_day": 2_700_000, "net": 450_000}, "USDT": {"deposit_day": 100_000_000, "day": 1_000_000_000, "exchange_day": 1_000_000_000, "net": 250_000_000}}
UNPREPARED_MAX = datetime.timedelta(minutes=60)
OPEN_STATES = ("requested", "sending", "in_flight")
DEPOSIT_DAY_MAINNET_LATER = False
UNPREPARED_AGE_WRITER_LATER = False
SEATS = ("auditor", "maker", "retail-1", "retail-2")
PAUSE_CAUSES = ("node", "operator", "provider", "uncertain_send", "usdt_check")
TRANSFER = bytes.fromhex("a9059cbb")
DAY = datetime.timedelta(hours=24)
MINIMUM = {"BTC": "10000", "USDT": "1000000", "ETH": "0", "TRX": "0"}

DECIMAL = re.compile(r"0|[1-9][0-9]*")
NETWORK = re.compile(r"[a-z0-9]+(-[a-z0-9]+)*")
ADDRESS = re.compile(r"[A-Za-z0-9]{20,128}")
HEX32 = re.compile(r"[0-9a-f]{32}")
HEX64 = re.compile(r"[0-9a-f]{64}")
HEX128 = re.compile(r"[0-9a-f]{128}")
TX = re.compile(r"(?:[0-9a-f]{2}){1,524288}")
SEGMENT = re.compile(r"[0-9a-f]{32}/[0-9]{20}")
TIME = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{6}Z")
CONTROL = re.compile(r"[\x00-\x1f\x7f-\x9f]")
ETH_ADDRESS = re.compile(r"0x[0-9a-f]{40}")
EIP_191 = re.compile(r"0x[0-9a-f]{130}")
BASE64 = re.compile(r"(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?")


def is_int(v, low, high):
    return type(v) is int and low <= v <= high


def is_str(v, pattern):
    return isinstance(v, str) and pattern.fullmatch(v) is not None


def is_decimal(v):
    return is_str(v, DECIMAL) and int(v) <= AMOUNT


def is_signed(v):
    if isinstance(v, str) and v.startswith("-"):
        return is_decimal(v[1:]) and v[1:] != "0"
    return is_decimal(v)


def signed_value(v):
    return -int(v[1:]) if v.startswith("-") else int(v)


def is_text(v):
    return isinstance(v, str) and 1 <= len(v) <= 1024 and CONTROL.search(v) is None


def is_block(v):
    return isinstance(v, dict) and set(v) == {"hash", "height"} and is_str(v["hash"], HEX64) and is_int(v["height"], 0, LIMIT)


def is_position(v):
    return isinstance(v, dict) and set(v) == {"gen", "seq"} and is_str(v["gen"], HEX32) and is_int(v["seq"], 1, LIMIT)


def is_address(v):
    return is_str(v, ADDRESS)


def is_operator_key(v):
    return is_str(v, HEX64)


def is_point(v):
    return is_operator_key(v) and ed25519_rfc8032.point_decompress(bytes.fromhex(v)) is not None


def is_operator_keys(v):
    return isinstance(v, list) and len(v) == 2 and all(is_operator_key(k) for k in v) and v[0] < v[1]


def is_rail_id(v):
    return isinstance(v, str) and v in RAIL_IDS


def is_ethereum(rail):
    return networks.is_ethereum(network_of(rail))


def canonical_address(rail, v, tokens=(TETHER,)):
    if not isinstance(v, str):
        return False
    if networks.is_bitcoin(network_of(rail)):
        hrp = networks.bitcoin_part(network_of(rail))
        version, program = bech32_bip350.decode(hrp, v)
        return version is not None and (version, len(program)) in ((0, 20), (1, 32)) and bech32_bip350.encode(hrp, version, program) == v
    if networks.is_ethereum(network_of(rail)):
        return ETH_ADDRESS.fullmatch(v) is not None and v != ETH_ZERO and v not in tokens
    return False


def is_wallet_proof(rail, v):
    if not networks.is_bitcoin(network_of(rail)):
        return is_str(v, EIP_191)
    if not (isinstance(v, str) and 4 <= len(v) <= 1024 and BASE64.fullmatch(v)):
        return False
    raw = base64.b64decode(v, validate=True)
    return base64.b64encode(raw).decode() == v and is_witness_stack(raw)


def is_witness_stack(raw):
    try:
        items, i = varint(raw, 0)
        if items == 0:
            return False
        for _ in range(items):
            length, i = varint(raw, i)
            i += length
            if i > len(raw):
                return False
        return i == len(raw)
    except (IndexError, ValueError, KeyError):
        return False


def is_origin(v):
    if not (isinstance(v, list) and len(v) > 0):
        return False
    addresses = v[1:] if v[0] is None else v
    return all(is_address(a) for a in addresses) and addresses == sorted(set(addresses))


def is_outpoints(v):
    return (
        isinstance(v, list) and len(v) > 0
        and all(isinstance(o, dict) and set(o) == {"txid", "vout"} and is_str(o["txid"], HEX64) and is_int(o["vout"], 0, 2**32 - 1) for o in v)
        and [(o["txid"], o["vout"]) for o in v] == sorted({(o["txid"], o["vout"]) for o in v})
    )


def instant(time):
    return datetime.datetime.strptime(time, "%Y-%m-%dT%H:%M:%S.%fZ")


def varint(raw, i):
    head = raw[i]
    if head < 0xFD:
        return head, i + 1
    size = {0xFD: 2, 0xFE: 4, 0xFF: 8}[head]
    if len(raw) < i + 1 + size:
        raise ValueError("short varint")
    value = int.from_bytes(raw[i + 1:i + 1 + size], "little")
    if value < {2: 0xFD, 4: 0x10000, 8: 0x100000000}[size]:
        raise ValueError("varint not minimal")
    return value, i + 1 + size


KECCAK_ROTATIONS = [[0, 36, 3, 41, 18], [1, 44, 10, 45, 2], [62, 6, 43, 15, 61], [28, 55, 25, 21, 56], [27, 20, 39, 8, 14]]
SECP256K1_ORDER = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141
BTC_SUPPLY = 21_000_000 * 10**8


def keccak256(data):
    mask = 2**64 - 1
    rol = lambda v, n: ((v << n) | (v >> (64 - n))) & mask if n else v
    padded = bytearray(data) + b"\x01"
    while len(padded) % 136:
        padded.append(0)
    padded[-1] |= 0x80
    lanes = [[0] * 5 for _ in range(5)]
    for start in range(0, len(padded), 136):
        block = padded[start:start + 136]
        for n in range(17):
            lanes[n % 5][n // 5] ^= int.from_bytes(block[8 * n:8 * n + 8], "little")
        lfsr = 1
        for _ in range(24):
            c = [lanes[x][0] ^ lanes[x][1] ^ lanes[x][2] ^ lanes[x][3] ^ lanes[x][4] for x in range(5)]
            d = [c[(x - 1) % 5] ^ rol(c[(x + 1) % 5], 1) for x in range(5)]
            lanes = [[lanes[x][y] ^ d[x] for y in range(5)] for x in range(5)]
            b = [[0] * 5 for _ in range(5)]
            for x in range(5):
                for y in range(5):
                    b[y][(2 * x + 3 * y) % 5] = rol(lanes[x][y], KECCAK_ROTATIONS[x][y])
            lanes = [[b[x][y] ^ (~b[(x + 1) % 5][y] & b[(x + 2) % 5][y]) for y in range(5)] for x in range(5)]
            for j in range(7):
                lfsr = ((lfsr << 1) ^ ((lfsr >> 7) * 0x71)) % 256
                if lfsr & 2:
                    lanes[0][0] ^= 1 << ((1 << j) - 1)
    return b"".join(lanes[n % 5][n // 5].to_bytes(8, "little") for n in range(4))


def bitcoin_tx(raw):
    try:
        segwit = raw[4] == 0 and raw[5] == 1
        i = 6 if segwit else 4
        count, i = varint(raw, i)
        inputs = []
        for _ in range(count):
            if len(raw) < i + 36:
                return None
            inputs.append({"txid": raw[i:i + 32][::-1].hex(), "vout": int.from_bytes(raw[i + 32:i + 36], "little")})
            length, i = varint(raw, i + 36)
            i += length + 4
        count, i = varint(raw, i)
        outputs = []
        for _ in range(count):
            if len(raw) < i + 8:
                return None
            value = int.from_bytes(raw[i:i + 8], "little")
            length, i = varint(raw, i + 8)
            outputs.append((value, raw[i:i + length]))
            i += length
        witness_start = i
        stacks = []
        if segwit:
            for _ in inputs:
                items, i = varint(raw, i)
                stacks.append(items)
                for _ in range(items):
                    length, i = varint(raw, i)
                    i += length
        if i + 4 != len(raw) or not inputs or not outputs:
            return None
        if segwit and not any(stacks):
            return None
        if any(v > BTC_SUPPLY for v, _ in outputs) or sum(v for v, _ in outputs) > BTC_SUPPLY:
            return None
        stripped = raw[:4] + raw[6:witness_start] + raw[-4:] if segwit else raw
        txid = hashlib.sha256(hashlib.sha256(stripped).digest()).digest()[::-1].hex()
        return {"inputs": inputs, "outputs": outputs, "txid": txid}
    except (IndexError, ValueError, KeyError):
        return None


BITCOIN_SHAPE = {
    "whole": "a Bitcoin preparation is one whole consensus-encoded transaction",
    "segwit": "a Bitcoin preparation is in segwit serialization",
    "script_sig": "every input of a Bitcoin preparation has an empty scriptSig",
    "version": "a Bitcoin preparation is version 2",
    "sequence": "every input of a Bitcoin preparation has sequence 0xfffffffd",
    "lock_time": "a Bitcoin preparation's lock time is below 500,000,000",
    "witness": "every input's witness is exactly a signature and a public key",
    "der": "every input's signature is strict DER (BIP 66)",
    "range": "every input's signature has r below the curve order and a low s, neither zero",
    "sighash": "every input's signature ends in sighash byte 0x01 (SIGHASH_ALL)",
    "key": "every input's public key is a 33-byte compressed point",
}


def strict_der(sig):
    size = len(sig)
    if not 9 <= size <= 73 or sig[0] != 0x30 or sig[1] != size - 3:
        return False
    len_r = sig[3]
    if 5 + len_r >= size:
        return False
    len_s = sig[5 + len_r]
    return (
        len_r + len_s + 7 == size and sig[2] == 0x02 and len_r != 0 and not sig[4] & 0x80
        and (len_r == 1 or sig[4] != 0 or sig[5] & 0x80)
        and sig[len_r + 4] == 0x02 and len_s != 0 and not sig[len_r + 6] & 0x80
        and (len_s == 1 or sig[len_r + 6] != 0 or sig[len_r + 7] & 0x80)
    )


def bitcoin_shape_problem(raw):
    try:
        segwit = raw[4] == 0 and raw[5] == 1
        i = 6 if segwit else 4
        count, i = varint(raw, i)
        inputs = []
        for _ in range(count):
            length, i = varint(raw, i + 36)
            inputs.append((raw[i:i + length], int.from_bytes(raw[i + length:i + length + 4], "little"), []))
            i += length + 4
        count, i = varint(raw, i)
        for _ in range(count):
            length, i = varint(raw, i + 8)
            i += length
        for _, _, items in inputs if segwit else []:
            n, i = varint(raw, i)
            for _ in range(n):
                length, i = varint(raw, i)
                items.append(raw[i:i + length])
                i += length
        lock = int.from_bytes(raw[i:i + 4], "little")
        if i + 4 != len(raw) or not inputs or (segwit and not any(items for _, _, items in inputs)):
            return BITCOIN_SHAPE["whole"]
    except (IndexError, ValueError, KeyError):
        return BITCOIN_SHAPE["whole"]
    if not segwit:
        return BITCOIN_SHAPE["segwit"]
    if raw[:4] != (2).to_bytes(4, "little"):
        return BITCOIN_SHAPE["version"]
    for script_sig, sequence, items in inputs:
        if script_sig:
            return BITCOIN_SHAPE["script_sig"]
        if sequence != 0xFFFFFFFD:
            return BITCOIN_SHAPE["sequence"]
        if len(items) != 2:
            return BITCOIN_SHAPE["witness"]
        signature, key = (items + [b"", b""])[:2]
        if not strict_der(signature):
            return BITCOIN_SHAPE["der"]
        if signature[-1] != 0x01:
            return BITCOIN_SHAPE["sighash"]
        len_r = signature[3]
        r = int.from_bytes(signature[4:4 + len_r], "big")
        s = int.from_bytes(signature[6 + len_r:6 + len_r + signature[5 + len_r]], "big")
        if not (0 < r < SECP256K1_ORDER and 0 < s <= SECP256K1_ORDER // 2):
            return BITCOIN_SHAPE["range"]
        if len(key) != 33 or key[0] not in (2, 3) or secp256k1_sec1.lift_x(int.from_bytes(key[1:], "big"), key[0] & 1) is None:
            return BITCOIN_SHAPE["key"]
    if lock >= 500_000_000:
        return BITCOIN_SHAPE["lock_time"]
    return None


def script_address(script, hrp):
    if len(script) == 22 and script[:2] == b"\x00\x14":
        return bech32_bip350.encode(hrp, 0, script[2:])
    if len(script) == 34 and script[:2] == b"\x51\x20":
        return bech32_bip350.encode(hrp, 1, script[2:])
    return None


def rlp_item(raw, i):
    head = raw[i]
    if head < 0x80:
        return raw[i:i + 1], i + 1
    if head < 0xB8 or 0xC0 <= head < 0xF8:
        size, start = head - (0x80 if head < 0xC0 else 0xC0), i + 1
    else:
        width = head - (0xB7 if head < 0xC0 else 0xF7)
        size, start = int.from_bytes(raw[i + 1:i + 1 + width], "big"), i + 1 + width
        if raw[i + 1] == 0 or size < 56:
            raise ValueError("RLP length not minimal")
    end = start + size
    if end > len(raw):
        raise ValueError("RLP item past the end")
    if head < 0xC0:
        value = raw[start:end]
        if size == 1 and value[0] < 0x80:
            raise ValueError("RLP single byte not minimal")
        return value, end
    items, j = [], start
    while j < end:
        item, j = rlp_item(raw, j)
        items.append(item)
    if j != end:
        raise ValueError("RLP list overruns")
    return items, end


def rlp_list_head(size):
    if size < 56:
        return bytes([0xC0 + size])
    width = (size.bit_length() + 7) // 8
    return bytes([0xF7 + width]) + size.to_bytes(width, "big")


def ethereum_tx(raw, chain_id=1):
    try:
        if raw[:1] != b"\x02":
            return None
        items, end = rlp_item(raw, 1)
        if end != len(raw) or not isinstance(items, list) or len(items) != 12:
            return None
        chain, nonce, tip, cap, gas, to, value, data, access, parity, r, s = items
        integers = (chain, nonce, tip, cap, gas, value, parity, r, s)
        if not all(isinstance(x, bytes) and len(x) <= 32 and (not x or x[0] != 0) for x in integers):
            return None
        if not (isinstance(to, bytes) and len(to) == 20 and isinstance(data, bytes) and access == []):
            return None
        number = lambda b: int.from_bytes(b, "big")
        if (chain_id is not None and number(chain) != chain_id) or number(parity) not in (0, 1) or not 1 <= number(r) < SECP256K1_ORDER or not 1 <= number(s) <= SECP256K1_ORDER // 2:
            return None
        if number(tip) > number(cap) or number(gas) < 21000:
            return None
        head = raw[2] - 0xF7 if raw[2] >= 0xF8 else 0
        j = 3 + head
        for _ in range(9):
            _, j = rlp_item(raw, j)
        unsigned = raw[3 + head:j]
        signing = keccak256(b"\x02" + rlp_list_head(len(unsigned)) + unsigned)
        return {
            "nonce": number(nonce), "to": "0x" + to.hex(), "value": number(value), "data": data, "fee": number(gas) * number(cap), "txid": keccak256(raw).hex(),
            "chain": number(chain), "gas": number(gas), "cap": number(cap), "signing": signing, "signature": (number(r), number(s), number(parity)),
        }
    except (IndexError, ValueError):
        return None


def ethereum_signer(parsed):
    point = secp256k1_sec1.recover(parsed["signing"], *parsed["signature"])
    if point is None:
        return None
    return "0x" + keccak256(point[0].to_bytes(32, "big") + point[1].to_bytes(32, "big"))[12:].hex()


def parsed_tx(rail, tx, chain_id=1):
    raw = bytes.fromhex(tx)
    return bitcoin_tx(raw) if networks.is_bitcoin(network_of(rail)) else ethereum_tx(raw, chain_id)


def terms_problems(rail, tx, terms, change, houses, zr=False):
    kind, destination, amount, spent = terms["kind"], terms["destination"], int(terms["amount"]), terms["inputs_or_nonce"]
    if networks.family(network_of(rail)) is None:
        return ["the rail's network is in neither family"]
    parsed = parsed_tx(rail, tx, None if zr else 1)
    if networks.is_bitcoin(network_of(rail)):
        hrp = networks.bitcoin_part(network_of(rail))
        if parsed is None:
            return ["tx is not one whole Bitcoin transaction"]
        inputs, outputs = parsed["inputs"], parsed["outputs"]
        found = []
        if sorted(inputs, key=lambda o: (o["txid"], o["vout"])) != spent:
            found.append("its inputs are not the authorized outpoints")
        paid = [n for n, (_, script) in enumerate(outputs) if script_address(script, hrp) == destination]
        if kind == "cancel":
            if len(paid) != len(outputs) or change is not None:
                found.append("a cancel pays its destination alone, with no change")
        else:
            if len(paid) != 1 or outputs[paid[0]][0] != amount:
                found.append("not exactly one output pays the destination the amount")
            if [n for n in range(len(outputs)) if n not in paid] != ([] if change is None else [change]):
                found.append("an output other than the destination's is not the change output")
            elif change is not None and script_address(outputs[change][1], hrp) not in houses:
                found.append("the change output does not pay a house address of the rail")
        return found
    if parsed is None:
        return ["tx is not one whole EIP-1559 transaction"]
    found = []
    if parsed["nonce"] != spent:
        found.append("its nonce is not the authorized nonce")
    if zr:
        return found
    if kind == "cancel":
        want = (destination, 0, b"")
    else:
        want = (TETHER, 0, TRANSFER + bytes(12) + bytes.fromhex(destination[2:]) + amount.to_bytes(32, "big"))
    if (parsed["to"], parsed["value"], parsed["data"]) != want:
        found.append("its call is not the authorized transfer of the amount to the destination, or a cancel's empty self-send")
    return found


def transfer_call(destination, amount):
    return TRANSFER + bytes(12) + bytes.fromhex(destination[2:]) + amount.to_bytes(32, "big")


def ledger_id(role, asset):
    return "ff" + role + asset.encode().hex().rjust(28, "0")


LEDGERS = {ledger_id(role, a): (role, a) for role in ("01", "02", "03") for a in ASSET_IDS}


def network_of(rail):
    return rail.split("/", 1)[1]


def asset_of(rail):
    return rail.split("/", 1)[0]


def fee_coin(rail):
    return networks.fee_coin(network_of(rail))


def day_of(time):
    return (datetime.date.fromisoformat(time[:10]) - datetime.date(1970, 1, 1)).days


def rails_problems(rails):
    if not isinstance(rails, list):
        return ["rails is not an array"]
    found = []
    names = []
    tokens = {}
    for r in rails:
        if not (isinstance(r, dict) and set(r) == {"minimum", "rail", "token"} and isinstance(r["rail"], str)):
            found.append(f"rail entry {r!r} does not have exactly minimum, rail and token")
            continue
        rail = r["rail"]
        names.append(rail)
        if rail not in RAIL_IDS or len(network_of(rail)) > 40:
            found.append(f"rail {rail!r} is not one of format 2's")
            continue
        if r["minimum"] != MINIMUM[asset_of(rail)]:
            found.append(f"rail {rail} has minimum {r['minimum']!r}, not {MINIMUM[asset_of(rail)]!r}")
        if asset_of(rail) == "USDT":
            if not is_address(r["token"]):
                found.append(f"rail {rail} has no token contract address")
            elif tokens.setdefault((network_of(rail), r["token"]), rail) != rail:
                found.append(f"rails {tokens[(network_of(rail), r['token'])]} and {rail} share a token on one network")
        elif r["token"] is not None:
            found.append(f"rail {rail} names a token, but its asset is the network's own coin")
    if names != sorted(names) or len(set(names)) != len(names):
        found.append("rails are not by rail, once each")
    return found


FOUR_KEYS = {"ceiling", "day", "exchange_day", "net"}
FIVE_KEYS = {"ceiling", "day", "deposit_day", "exchange_day", "net"}


def limits_shape(v):
    return (
        isinstance(v, dict) and set(v) == set(ASSET_IDS)
        and all(isinstance(e, dict) and set(e) in (FOUR_KEYS, FIVE_KEYS) and is_decimal(e["ceiling"]) and all(e[k] is None or is_decimal(e[k]) for k in set(e) - {"ceiling"}) for e in v.values())
        and len({frozenset(e) for e in v.values()}) == 1
    )


def limits_problems(limits, rails):
    if not limits_shape(limits):
        return ["the map is not each of the four assets with exactly a decimal ceiling and a decimal or null day, exchange_day and net, and for plan 1zs's pilot-rules journals a deposit_day, on every asset or none"]
    found = []
    for asset, e in sorted(limits.items()):
        ceiling = int(e["ceiling"])
        minimum = max([int(r["minimum"]) for r in rails if isinstance(r, dict) and r.get("rail", "").split("/")[0] == asset] or [0])
        if not 1 <= ceiling <= HARD_MAXIMUM[asset] or ceiling < minimum:
            found.append(f"{asset}'s ceiling {ceiling} is not from 1 and its rails' minimum {minimum} to its hard maximum")
        user = asset in ("BTC", "USDT")
        if user and (e["day"] is None or int(e["day"]) > ceiling):
            found.append(f"{asset}'s day is not at most its ceiling")
        if not user and e["day"] is not None:
            found.append(f"{asset} is a gas asset with a day")
        if "deposit_day" in e:
            if user and (e["deposit_day"] is None or int(e["deposit_day"]) > ceiling):
                found.append(f"{asset}'s deposit_day is not a decimal at most its ceiling")
            if not user and e["deposit_day"] is not None:
                found.append(f"{asset} is a gas asset with a deposit_day")
        for cap in ("exchange_day", "net"):
            if (not user and e[cap] is not None) or (e[cap] is not None and int(e[cap]) > HARD_MAXIMUM[asset]):
                found.append(f"{asset}'s {cap} is not null or at most its hard maximum for a user asset, and null for a gas asset")
    return found


def markets_problems(m):
    if not isinstance(m, dict) or set(m) != {"BTC-USDT"}:
        return ["markets is not one entry, BTC-USDT"]
    e = m["BTC-USDT"]
    if not isinstance(e, dict) or set(e) != MARKET_KEYS:
        return ["a market entry other than max_lots, max_open, max_price, max_value and min_price"]
    problems = []
    if not is_int(e["max_lots"], 1, 10_000_000):
        problems.append("max_lots outside 1 to 10,000,000")
    if not is_int(e["max_open"], 1, 200):
        problems.append("max_open outside 1 to 200")
    if not is_int(e["min_price"], 1, LIMIT) or not is_int(e["max_price"], 1, 10_000_000_000) or e["min_price"] > e["max_price"]:
        problems.append("a price range outside 1 <= min_price <= max_price <= 10,000,000,000")
    if not is_decimal(e["max_value"]) or not 1 <= int(e["max_value"]) <= 10**14:
        problems.append("max_value not a decimal string from 1 to 10^14")
    return problems


def markets_check(checks, markets):
    problems = markets_problems(markets)
    checks[f"a markets map follows section 9: BTC-USDT alone, max_lots 1 to 10,000,000, max_open 1 to 200, 1 <= min_price <= max_price <= 10,000,000,000, max_value a decimal string from 1 to 10^14 ({'; '.join(problems) or 'ok'})"] = not problems
    return not problems


def market_failure(markets, lots, price):
    m = markets["BTC-USDT"]
    if lots == 0:
        return "zero_size"
    if lots > m["max_lots"]:
        return "too_large"
    if not m["min_price"] <= price <= m["max_price"]:
        return "price_range"
    if price * lots > int(m["max_value"]):
        return "value_too_large"
    return None


def limits_check(checks, limits, rails):
    problems = limits_problems(limits, rails)
    checks[f"a limits map follows section 2: four assets, each ceiling from 1 and its rails' minimums to its hard maximum, a day at most it for BTC and USDT, null for ETH and TRX, an exchange_day and net null or at most the hard maximum, null for ETH and TRX ({'; '.join(problems) or 'ok'})"] = not problems
    return not problems


def limits_of(limits):
    number = lambda v: None if v is None else int(v)
    return {a: (int(e["ceiling"]), number(e["day"]), number(e["exchange_day"]), number(e["net"]), number(e.get("deposit_day"))) for a, e in limits.items()}


def mainnet_rails_check(checks, rails):
    entries = [r for r in rails if isinstance(r, dict)] if isinstance(rails, list) else []
    names = [r.get("rail") for r in entries]
    mainnet = [n for n in names if n in MAINNET_RAILS]
    checks["a journal's rails are all mainnet or none: a mainnet journal is one kind (spec 1m section 1)"] = not mainnet or len(mainnet) == len(names)
    for r in entries:
        if r.get("rail") == "USDT/ethereum":
            checks["USDT/ethereum's token is Tether's pinned contract (spec 1m section 1)"] = r.get("token") == TETHER


def pilot_caps_check(checks, limits, gen, launch=False):
    five = five_keys(limits)
    if gen.deposit_day:
        checks[ZS["five"]] = five
        if not five:
            return
        values = [(limits[a]["deposit_day"], a, "deposit_day") for a in ("BTC", "USDT")] + [(limits[a][cap], a, cap) for a in ("BTC", "USDT") for cap in ("day", "exchange_day", "net")]
        if launch:
            checks[ZS["launch"]] = all(v is not None and int(v) == PILOT_LAUNCH[a][cap] for v, a, cap in values)
        else:
            checks[ZS["maximum"]] = all(v is not None and int(v) <= PILOT_MAXIMUM[a][cap] for v, a, cap in values)
        return
    checks[ZS["four"]] = not five
    caps = [(limits[a][cap], top) for a, top in PILOT_CAPS.items() for cap in ("day", "exchange_day", "net")] if limits_shape(limits) else None
    if launch:
        checks["a mainnet launch's BTC and USDT day, exchange_day and net are exactly 50,000 satoshis and 50,000,000 micro-USDT (spec 1m section 1)"] = caps is not None and all(v is not None and int(v) == top for v, top in caps)
    else:
        checks["in a mainnet journal BTC's and USDT's day, exchange_day and net are never null and at most 50,000 satoshis and 50,000,000 micro-USDT (spec 1m section 1)"] = caps is not None and all(v is not None and int(v) <= top for v, top in caps)


def faucet_list_ok(body):
    if "faucet_assets" not in body:
        return True
    listed = body["faucet_assets"]
    return isinstance(listed, list) and all(a in ("BTC", "USDT") for a in listed) and all(a < b for a, b in zip(listed, listed[1:]))


def rehearsal_rails(rails):
    names = {r.get("rail") for r in rails if isinstance(r, dict)} if isinstance(rails, list) else set()
    return len(names) == len(rails) and names in REHEARSAL_SETS if isinstance(rails, list) else False


class Generation:
    def __init__(self, fmt, rails, operators, launch_hash=None, faucet=None, pilot_rules=None, stage="final", profile=False):
        legacy = stage == "S1"
        self.fmt = fmt
        self.faucet = faucet
        self.rails = {r["rail"]: r for r in (rails if isinstance(rails, list) else []) if isinstance(r, dict) and isinstance(r.get("rail"), str)}
        self.operators = operators if isinstance(operators, list) else []
        self.mainnet_rails = any(rail in MAINNET_RAILS for rail in self.rails)
        self.rehearsal = not legacy and pilot_rules is True and rehearsal_rails(rails)
        self.mainnet = self.mainnet_rails or self.rehearsal
        self.zr = self.mainnet and not legacy
        self.gas = self.zr and stage == "final"
        self.stage = stage
        self.pilot_rules = pilot_rules
        self.legacy = legacy
        self.launch_hash = launch_hash
        self.deposit_day = self.rehearsal or (self.mainnet_rails and not DEPOSIT_DAY_MAINNET_LATER)
        self.tokens = {TETHER} | {r["token"] for r in self.rails.values() if isinstance(r.get("token"), str)}
        self.profile = profile is True and self.mainnet

    def chain_id(self, rail):
        return networks.chain_id(network_of(rail))


def identity_problems(v, rail):
    if not (isinstance(v, dict) and set(v) == {"amount", "k", "network", "to", "token", "txid"}):
        return ["identity does not have exactly amount, k, network, to, token, txid"]
    found = []
    if not (is_str(v["amount"], DECIMAL) and int(v["amount"]) <= IDENTITY_AMOUNT):
        found.append("identity amount is not a decimal string")
    if not is_int(v["k"], 0, LIMIT):
        found.append("identity k is not 0 to 2^53 - 1")
    if not is_str(v["network"], NETWORK) or (rail and v["network"] != network_of(rail)):
        found.append("identity network is not its rail's")
    if not is_address(v["to"]):
        found.append("identity to is not an address")
    if v["token"] is not None and not is_address(v["token"]):
        found.append("identity token is not an address or null")
    if not is_str(v["txid"], HEX64):
        found.append("identity txid is not 64 hex")
    return found


def is_gas(v):
    return (
        isinstance(v, dict) and set(v) == {"effective_price", "used"} and is_decimal(v["effective_price"]) and is_decimal(v["used"])
        and int(v["used"]) >= GAS_FLOOR and int(v["effective_price"]) >= 1 and int(v["used"]) * int(v["effective_price"]) <= AMOUNT
    )


def gas_fee(v):
    return int(v["used"]) * int(v["effective_price"])


def proof_problems(proof, zr=False):
    if not (isinstance(proof, list) and proof):
        return ["proof is not a non-empty array"]
    attempts = []
    for entry in proof:
        if not (isinstance(entry, dict) and set(entry) == {"attempt", "spenders"} and is_int(entry["attempt"], 1, LIMIT)):
            return [f"proof entry {entry!r} is not an attempt and its spenders"]
        attempts.append(entry["attempt"])
        spenders = entry["spenders"]
        if not (isinstance(spenders, list) and spenders):
            return [f"proof entry for attempt {entry['attempt']} has no spenders"]
        txids = []
        for s in spenders:
            if zr:
                if not (isinstance(s, dict) and set(s) == {"block", "gas", "txid"} and is_block(s["block"]) and is_str(s["txid"], HEX64) and (s["gas"] is None or is_gas(s["gas"]))):
                    return [f"spender {s!r} is not a block, a gas or null, and a txid"]
            elif not (isinstance(s, dict) and set(s) == {"block", "txid"} and is_block(s["block"]) and is_str(s["txid"], HEX64)):
                return [f"spender {s!r} is not a block and a txid"]
            txids.append(s["txid"])
        if txids != sorted(set(txids)):
            return ["spenders are not by txid rising, once each"]
    if attempts != sorted(set(attempts)):
        return ["proof is not by attempt rising, once each"]
    return []


def signatures_shape(v):
    return (
        isinstance(v, list) and len(v) == 2
        and all(isinstance(s, dict) and set(s) == {"operator", "signature"} and is_operator_key(s["operator"]) and is_str(s["signature"], HEX128) for s in v)
        and v[0]["operator"] < v[1]["operator"]
    )


def identities(v):
    return isinstance(v, list) and all(not identity_problems(x, None) for x in v) and [canonical(x) for x in v] == sorted({canonical(x) for x in v})


def out_entries(v):
    return (
        isinstance(v, list)
        and all(isinstance(o, dict) and set(o) == {"amount", "attempt", "id"} and is_decimal(o["amount"]) and is_int(o["attempt"], 1, LIMIT) and is_int(o["id"], 1, LIMIT) for o in v)
        and [(o["id"], o["attempt"]) for o in v] == sorted({(o["id"], o["attempt"]) for o in v})
    )


def heights_shape(v):
    return (
        isinstance(v, list)
        and all(isinstance(x, dict) and set(x) == {"block", "rail"} and is_block(x["block"]) and is_rail_id(x["rail"]) for x in v)
        and [x["rail"] for x in v] == sorted({x["rail"] for x in v})
    )


ID = lambda v: is_int(v, 1, LIMIT)
HASH = lambda v: is_str(v, HEX64)
IDENTITY = lambda v: not identity_problems(v, None)
ASSET = lambda v: isinstance(v, str) and v in ASSET_IDS
SCHEMAS = {
    "deposit_address": {"address": is_address, "rail": is_rail_id},
    "house_address": {"address": is_address, "asset": ASSET, "rail": is_rail_id},
    "house_funded": {"asset": ASSET, "block": is_block, "identity": IDENTITY, "occurrence": ID, "rail": is_rail_id},
    "foreign_received": {"block": is_block, "identity": IDENTITY, "occurrence": ID, "rail": is_rail_id},
    "deposit_quarantined": {"asset": ASSET, "block": is_block, "identity": IDENTITY, "occurrence": ID, "rail": is_rail_id, "reason": lambda v: v in ("over_ceiling", "over_flow")},
    "deposit_credited": {"block": is_block, "identity": IDENTITY, "occurrence": ID, "rail": is_rail_id},
    "deposit_suspense": {"asset": ASSET, "block": is_block, "identity": IDENTITY, "occurrence": ID, "rail": is_rail_id, "reason": lambda v: v in ("over_limit", "below_minimum", "unassigned_address", "wrong_asset")},
    "deposit_removed": {"identity": IDENTITY, "occurrence": ID},
    "suspense_credited": {"evidence": is_text, "identity": IDENTITY, "occurrence": ID, "operator": is_operator_key},
    "withdrawal_requested": {"amount": is_decimal, "client_id": lambda v: is_int(v, 0, LIMIT), "fee": lambda v: v == "0", "rail": is_rail_id, "to": is_address},
    "withdrawal_cancelled": {"id": ID},
    "withdrawal_prepared": {
        "attempt": ID, "change": lambda v: v is None or is_int(v, 0, LIMIT), "expiry": lambda v: v is None or is_str(v, TIME),
        "id": ID, "kind": lambda v: v in ("send", "bump", "cancel"), "network_fee": is_decimal, "tx": lambda v: is_str(v, TX), "txid": HASH,
    },
    "withdrawal_sent": {"attempt": ID, "id": ID, "txid": HASH},
    "withdrawal_broadcast": {"attempt": ID, "id": ID, "reason": lambda v: v is None or is_text(v), "result": lambda v: v in ("broadcast", "refused", "unknown")},
    "withdrawal_completed": {"attempt": ID, "block": is_block, "id": ID, "network_fee": is_decimal, "occurrence": ID, "txid": HASH},
    "withdrawal_reopened": {"attempt": ID, "id": ID, "occurrence": ID},
    "withdrawal_paid_twice": {"amount": is_decimal, "attempt": ID, "block": is_block, "id": ID, "network_fee": is_decimal, "occurrence": ID, "txid": HASH},
    "withdrawal_paid_twice_reversed": {"attempt": ID, "id": ID, "occurrence": ID},
    "withdrawal_failed": {"id": ID, "network_fee": is_decimal, "occurrence": ID, "proof": lambda v: not proof_problems(v)},
    "withdrawal_failure_reversed": {"id": ID, "occurrence": ID},
    "house_adjusted": {"amount": is_signed, "asset": ASSET, "evidence": is_text, "nonce": lambda v: is_str(v, HEX32), "operators": signatures_shape, "reason": lambda v: v in ("loss", "gain", "seed")},
    "limits_changed": {"limits": limits_shape, "markets": lambda v: not markets_problems(v), "nonce": lambda v: is_str(v, HEX32), "operators": signatures_shape},
    "custody_cursor": {"feed": lambda v: v == "deposits", "position": is_block, "rail": is_rail_id},
    "reconciliation": {
        "asset": ASSET, "cut": is_position, "difference": is_signed, "final_unjournaled_in": identities, "final_unjournaled_out": out_entries,
        "foreign": identities, "heights": heights_shape, "holdings": is_decimal, "owed": is_signed,
    },
    "segment_confirmed": {"clock_error_ns": lambda v: is_int(v, 0, LIMIT), "last": is_position, "segment": lambda v: is_str(v, SEGMENT)},
}
NONCE = lambda v: is_str(v, HEX32)
SCHEMAS.update({
    "pilot_account_enrolled": {"account": lambda v: is_str(v, HEX32) and v not in LEDGERS, "nonce": NONCE, "operators": signatures_shape, "seat": lambda v: v in SEATS},
    "owner_wallet_added": {"active_at": lambda v: is_str(v, TIME), "address": is_address, "evidence": is_text, "nonce": NONCE, "operators": signatures_shape, "rail": is_rail_id},
    "owner_wallet_removed": {"address": is_address, "nonce": NONCE, "operators": signatures_shape, "rail": is_rail_id},
    "owner_wallet_confirmed": {"address": is_address, "nonce": NONCE, "operators": signatures_shape, "rail": is_rail_id, "recovery": lambda v: is_str(v, HEX32)},
    "attempt_authorized": {
        "amount": is_decimal, "attempt": ID, "destination": is_address, "fence": ID, "id": ID,
        "inputs_or_nonce": lambda v: is_int(v, 0, LIMIT) or is_outpoints(v), "kind": lambda v: v in ("send", "bump", "cancel"),
    },
    "attempt_resolved": {"attempt": ID, "block": is_block, "evidence": is_text, "id": ID, "nonce": NONCE, "occurrence": ID, "operators": signatures_shape, "outcome": lambda v: v in ("paid", "not_paid")},
    "rail_paused": {
        "cause": lambda v: v in PAUSE_CAUSES, "nonce": NONCE, "rail": is_rail_id,
        "operators": lambda v: isinstance(v, list) and len(v) <= 1 and all(isinstance(s, dict) and set(s) == {"operator", "signature"} and is_operator_key(s["operator"]) and is_str(s["signature"], HEX128) for s in v),
    },
    "rail_resumed": {"nonce": NONCE, "operators": signatures_shape, "rail": is_rail_id},
    "rail_closing": {"nonce": NONCE, "operators": signatures_shape, "rail": is_rail_id},
    "funding_stop": {"on": lambda v: type(v) is bool, "rail": is_rail_id},
})
SWITCH_SIGNATURES = lambda v: isinstance(v, list) and 1 <= len(v) <= 2 and all(isinstance(s, dict) and set(s) == {"operator", "signature"} and is_operator_key(s["operator"]) and is_str(s["signature"], HEX128) for s in v)
SWITCH_STOP = lambda v: v is None or (isinstance(v, dict) and set(v) == {"gen", "seq"} and is_str(v["gen"], HEX32) and is_int(v["seq"], 1, LIMIT))
BOOK_ID = re.compile(r"[A-Z0-9]+(-[A-Z0-9]+)*")
SWITCH_SCOPE = {"market_halt": "book", "deposits_stop": "rail", "withdrawals_stop": "rail"}
SCOPE_GRAMMAR = {"book": lambda v: is_str(v, BOOK_ID) and len(v) <= 40, "rail": lambda v: v is None or is_rail_id(v)}
SCOPE_TAKEN = {"book": LISTING["book"], "rail": None}
SCHEMAS.update({kind: {"nonce": NONCE, "on": lambda v: type(v) is bool, "operators": SWITCH_SIGNATURES, "stop": SWITCH_STOP, SWITCH_SCOPE[kind]: SCOPE_GRAMMAR[SWITCH_SCOPE[kind]]} for kind in SWITCHES})
MAINNET_SCHEMAS = {
    "deposit_credited": dict(SCHEMAS["deposit_credited"], origin=is_origin),
    "deposit_suspense": dict(SCHEMAS["deposit_suspense"], origin=is_origin, reason=lambda v: v in ("over_limit", "below_minimum", "unassigned_address", "wrong_asset", "unknown_origin", "rail_stopped")),
    "withdrawal_prepared": dict(SCHEMAS["withdrawal_prepared"], fence=ID),
    "house_address": dict(SCHEMAS["house_address"], nonce=NONCE, operators=signatures_shape),
}
INDEX = lambda v: v is None or is_int(v, 0, INDEX_TOP)
GAS_OR_NULL = lambda v: v is None or is_gas(v)
ZR_SCHEMAS = {
    "deposit_address": {"address": is_address, "index": INDEX, "nonce": NONCE, "operators": signatures_shape, "rail": is_rail_id},
    "house_address": dict(MAINNET_SCHEMAS["house_address"], index=INDEX),
    "withdrawal_completed": dict(SCHEMAS["withdrawal_completed"], gas=GAS_OR_NULL),
    "withdrawal_paid_twice": dict(SCHEMAS["withdrawal_paid_twice"], gas=GAS_OR_NULL),
    "withdrawal_failed": dict(SCHEMAS["withdrawal_failed"], proof=lambda v: not proof_problems(v, True) or not proof_problems(v, False)),
    "attempt_resolved": dict(SCHEMAS["attempt_resolved"], gas=is_gas, network_fee=is_decimal),
    "sweep_requested": {"amount": is_decimal, "client_id": lambda v: is_int(v, 0, LIMIT), "rail": is_rail_id, "source": is_address},
    "top_up_requested": {"amount": is_decimal, "client_id": lambda v: is_int(v, 0, LIMIT), "destination": is_address, "rail": is_rail_id, "sweep": ID},
    "attempt_execution_failed": {"attempt": ID, "block": is_block, "gas": is_gas, "id": ID, "network_fee": is_decimal, "occurrence": ID, "txid": HASH},
}
GAS_KINDS = {"withdrawal_completed", "withdrawal_paid_twice", "withdrawal_failed", "attempt_resolved"}
NULL_ACCOUNT = {
    "format_upgrade", "foreign_received", "deposit_quarantined", "limits_changed", "custody_cursor", "reconciliation", "segment_confirmed",
    "pilot_account_enrolled", "owner_wallet_added", "owner_wallet_removed", "owner_wallet_confirmed", "rail_paused", "rail_resumed", "rail_closing", "funding_stop",
} | set(SWITCHES)
HOUSE_ACCOUNT = {"house_address", "house_funded", "house_adjusted"}
DISPOSITIONS = {"house_funded": "house", "foreign_received": "foreign", "deposit_quarantined": "quarantined", "deposit_credited": "credited", "deposit_suspense": "suspense"}
HOUSE_MAY_GO_NEGATIVE = {"withdrawal_completed", "withdrawal_paid_twice", "withdrawal_failed", "deposit_removed", "house_adjusted", "attempt_resolved", "attempt_execution_failed"}
USER_MAY_GO_NEGATIVE = {"deposit_removed", "withdrawal_paid_twice", "withdrawal_failure_reversed"}


ZR = {
    "launch": "pilot_rules launches only the rehearsal rail sets (plan 1zr section 3)",
    "chain": "the chain id is the rail network's (plan 1zr section 3)",
    "token": "the token is the rail's (plan 1zr section 3)",
    "deposit_index": "an Ethereum deposit address takes the network's next index from 1 (plan 1zr section 4)",
    "house_index": "an Ethereum house address has index 0 on both rails (plan 1zr section 4)",
    "source": "a sweep's source is a bound deposit address on its rail (plan 1zr check 1)",
    "sweepable": "a sweep is at most its source's sweepable amount (plan 1zr check 1)",
    "top_up": "a top-up pays a seat address of its network within the cap (plan 1zr check 2)",
    "waits": "a sweep's send waits for its open top-up (plan 1zr check 3)",
    "pays": "a house operation's transaction pays only our own address (plan 1zr check 4)",
    "per_sender": "a nonce is reserved per sender (plan 1zr check 5)",
    "above": "a send's nonce is above the sender's consumed nonces (plan 1zr check 5)",
    "gas": "network_fee is gas used times effective price, within the bound (plan 1zr check 6)",
    "exec": "a failed execution keeps the hold and kills its nonce (plan 1zr check 7)",
    "reopen": "a reopening returns exactly what it booked, once (plan 1zr check 9)",
    "principal": "house operations move no principal (plan 1zr section 4)",
    "recon": "reconciliation lists house operations' gas, never their principal (plan 1zr check 12)",
    "test": "a pilot-rules kind is refused in a test journal (plan 1zr section 2)",
    "signed": "a pilot-rules deposit address carries both operators' signatures (plan 1zr section 4)",
    "signer": "an Ethereum preparation's signer is the operation's sender (plan 1zr check 5a)",
    "once": "a failure proof counts each spender's gas once (plan 1zr section 4)",
    "killed": "a failure proof names attempts killed by a failed execution or a not_paid resolution (plan 1zr section 4)",
    "revived": "a reopened failed execution re-reserves its nonce in every state (plan 1zr check 9)",
    "seat_gate": "a sweep's cancel needs its seat to cover the cancel's own fee (plan 1zr section 4, the sweep-cancel sender gate)",
    "paused": "a house operation is refused while its rail is paused (plan 1zr checks 1 and 2)",
    "one_live": "an attempt has at most one live completion, paid-twice record, resolution or failed execution (plan 1zr check 7)",
    "names": "attempt_execution_failed names a live prepared send or bump of an operation sending, in flight or ambiguous, with its txid (plan 1zr check 7; plan 1zzc)",
    "occurrence": "a failed execution's occurrence is one past its attempt's last completion, paid-twice, resolution or failed execution (plan 1zr check 7)",
    "rail": "a house operation's rail is an Ethereum rail of its asset: USDT for a sweep, ETH for a top-up (plan 1zr section 4)",
    "bitcoin_gas": "gas is null on a Bitcoin rail, where the network_fee stays the prepared one (plan 1zr check 6)",
    "faucet": "a rehearsal launch carries no faucet (plan 1zr section 3)",
    "spender_gas": "a failure proof's spenders carry gas on an Ethereum rail and no gas on a Bitcoin rail (plan 1zr section 4)",
    "stage": "a staged mainnet journal holds only the forms its stage has reached (plan 1zr section 9)",
    "receipt_once": "a not_paid resolution books its receipt's gas once (plan 1zr check 8)",
}
OPEN = ("requested", "sending", "in_flight")
ZT = {
    "test": "a kill switch exists only in a pilot-rules journal: a mainnet or rehearsal journal (plan 1zt section 5.1, decision 1)",
    "stop": "a stop's stop is null and a resume's is a position (plan 1zt section 5.1, decision 2)",
    "signers": "a stop is signed by one of the generation's operator keys and a resume by both, rising, each once (plan 1zt section 5.1, decision 4)",
    "verifies": "each kill switch signature verifies over its tag, the launch hash, the record's gen and the body without operators (plan 1zt section 5.1, decision 3)",
    "off": "a stop is taken only while its switch is off: a reassertion writes no record (plan 1zt section 5.1, decisions 5 and 7)",
    "active": "a resume names its own switch's active stop (plan 1zt section 5.1, decision 5)",
    "stop_nonce": "a stop's nonce is new to the stop domain, which the three switches' stops share (plan 1zt section 5.1, decision 6)",
    "resume_nonce": "a resume's nonce is new to the resume domain, which the three switches' resumes share (plan 1zt section 5.1, decision 6)",
    "profile": "a certification profile journal never resumes trading: every market_halt on:false is refused (spec 1m section 1; plan 1zt section 5.1, decision 11)",
    "profile_launch": "certification_profile is true, and only in a pilot-rules launch (spec 1m section 1; plan 1zt section 5.1, decision 11)",
    "skip": "a seal_skipped names clock, records, outcome, late or restart, or market_halted in a pilot-rules journal while market_halt is on (plan 1zt section 5.1, decision 8)",
    "scope": "a kill switch covers the whole pilot: market_halt's book is the one listed book and a deposits or withdrawals switch's rail is null, every rail (plan 1zt sections 2 and 5.1, decision 2)",
}


def five_keys(limits):
    return limits_shape(limits) and all("deposit_day" in e for e in limits.values())


ZS = {
    "five": "a pilot-rules journal's limits map has the five keys, deposit_day between day and exchange_day (plan 1zs section 3.2)",
    "four": "only a pilot-rules journal carries deposit_day: any other journal's limits keeps its four keys (plan 1zs section 3.2)",
    "launch": "a pilot-rules launch's BTC and USDT deposit_day, day, exchange_day and net are exactly the 2026-12-04 values (plan 1zs section 3.3)",
    "maximum": "in a pilot-rules journal BTC's and USDT's deposit_day, day, exchange_day and net are never null and at most the 2026-12-04 maxima (plan 1zs section 3.3)",
    "deposit_day": "a credit keeps its account's credits of the asset on the record's UTC day within the deposit_day in force (plan 1zs section 3.2)",
    "credit_out": "a suspense_credited keeps the account's credits of the asset on its UTC day within the deposit_day in force (plan 1zs section 3.2)",
    "age": "a send or bump is prepared at most 60 minutes after its authorization's time (plan 1zs R1)",
    "r1x": "an expired send or bump is prepared only while its rail is paused, or any live unprepared one while its withdrawal is ambiguous, without a live completion, at one live nonce, and followed in its transaction by its final completion or, on Ethereum, its final failed execution (plan 1zs R1x; plan 1zzc)",
    "r1x_sent": "a recovery preparation is never sent (plan 1zs R1x)",
    "r1x_broadcast": "a recovery preparation is never broadcast (plan 1zs R1x)",
    "r2": "while a withdrawal has an expired attempt only a cancel is authorized (plan 1zs R2)",
    "r3": "a withdrawal_requested on a rail with an expired attempt is refused with reason limit (plan 1zs R3)",
}


class Withdrawal:
    def __init__(self, account, body, kind="withdrawal", sender=None, source=None, sweep=None):
        self.account = account
        self.rail = body["rail"]
        self.to = body["to"]
        self.authorized = {}
        self.auth_time = {}
        self.auth_high = {}
        self.amount = int(body["amount"])
        self.fee = int(body["fee"])
        self.state = "requested"
        self.attempts = {}
        self.broadcasts = {}
        self.completions = []
        self.paid_twice = []
        self.failures = []
        self.resolutions = []
        self.failure_proofs = {}
        self.executions = []
        self.touched = 0
        self.kind = kind
        self.sender = sender
        self.source = source
        self.sweep = sweep
        self.client_id = body.get("client_id")

    @property
    def house(self):
        return self.kind != "withdrawal"

    def occurrences(self, attempt):
        failed = [r for r in self.resolutions if r["outcome"] == "not_paid"]
        return [c["occurrence"] for c in self.completions + self.paid_twice + failed + self.executions if c["attempt"] == attempt]

    def booked(self, attempt):
        return [e for e in self.completions + self.paid_twice + self.resolutions + self.executions if e["live"] and e["attempt"] == attempt]

    def live(self, entries, **match):
        return [e for e in entries if e["live"] and all(e[k] == v for k, v in match.items())]


class Replay:
    def __init__(self):
        self.bal = {}
        self.users_1 = set()
        self.production_keys = {}
        self.creation_ops = set()
        self.inflow = {a: 0 for a in ASSET_IDS}
        self.outflow = {a: 0 for a in ASSET_IDS}
        self.adjusted = {a: 0 for a in ASSET_IDS}
        self.fees = {a: 0 for a in ASSET_IDS}
        self.base = {a: 0 for a in ASSET_IDS}
        self.flow = {a: 0 for a in ASSET_IDS}
        self.pending = {}
        self.pending_book = None
        self.cause = None
        self.last_key = None
        self.sums = {}
        self.keys = {}
        self.addresses = {}
        self.address_owner = {}
        self.house_addresses = set()
        self.dispositions = {}
        self.withdrawals = {}
        self.client_ids = set()
        self.daily = {}
        self.deposit_daily = {}
        self.clock_high = None
        self.aging = {}
        self.cursors = {}
        self.nonces = set()
        self.limits = {a: (HARD_MAXIMUM[a], None, None, None, None) for a in ASSET_IDS}
        self.version = None
        self.markets = None
        self.markets_next = None
        self.net = {a: 0 for a in ASSET_IDS}
        self.exchange_daily = {}
        self.reconciled = {}
        self.paused = set()
        self.snapshot_seq = 0
        self.expect = []
        self.r1x_wait = None
        self.r1x_block = None
        self.chain = None
        self.enrolled = {}
        self.seats = {}
        self.wallets = {}
        self.flags = {}
        self.fence = 0
        self.prepared_txids = set()
        self.move_rule = None
        self.indices = {}
        self.house_index = {}
        self.switches = {}
        self.scopes = {}
        self.stop_nonces = set()
        self.resume_nonces = set()
        self.held = []

    def balance_of(self, account, asset):
        return self.bal.get((account, asset), [0, 0, 0])

    def frozen(self, account):
        return any(acct == account and v[0] < 0 for (acct, _), v in self.bal.items())

    def move(self, account, asset, available=0, held=0, reserved=0):
        if available == held == reserved == 0:
            return
        d = self.pending.setdefault((account, asset), [0, 0, 0])
        d[0] += available
        d[1] += held
        d[2] += reserved

    def total(self, asset):
        ledger = lambda acct: acct in LEDGERS and acct not in self.users_1
        user = sum(sum(v) for (acct, a), v in self.bal.items() if a == asset and not ledger(acct))
        ledgers = sum(v[0] for (acct, a), v in self.bal.items() if a == asset and ledger(acct) and LEDGERS[acct][0] in ("01", "02"))
        return user + ledgers + self.fees[asset]

    def finish(self, checks, seq):
        if self.cause is not None:
            missing = sorted(self.pending)
            checks[f"the block of {self.cause} has a balance for every account and asset it moves (section 3)"] = not missing
            if self.move_rule and missing:
                checks[self.move_rule] = False
            for asset in ASSET_IDS:
                left = self.total(asset)
                right = self.base[asset] + self.inflow[asset] - self.outflow[asset] + self.adjusted[asset]
                checks[f"{asset}: U + S + H + F = B + I - O + J after {self.cause} (section 4)"] = left == right
        self.pending = {}
        self.cause = None
        self.move_rule = None
        self.last_key = None
        self.sums[seq] = {a: self.total(a) for a in ASSET_IDS}

    def format_1(self, record):
        body = record["body"]
        if record["kind"] == "account_opened" and isinstance(record["account"], str):
            self.users_1.add(record["account"])
        if record["kind"] == "balance" and isinstance(body, dict):
            self.bal[(record["account"], body["asset"])] = [int(body["available"]), 0, int(body["reserved"])]
        if record["kind"] == "fill" and isinstance(body, dict) and isinstance(body.get("fee"), int):
            self.fees["USDT"] += body["fee"]
        if record["kind"] == "snapshot":
            self.snapshot_seq = record["seq"]
        self.sums[record["seq"]] = {a: self.total(a) for a in ASSET_IDS}

    def flowed(self, checks, asset, amount, admitted):
        self.flow[asset] += abs(amount)
        if admitted:
            checks[f"a deposit or adjustment keeps {asset}'s gross flow within 2^125 (section 3)"] = self.flow[asset] <= ADMIT
        else:
            checks[f"a fact keeps {asset}'s gross flow within 2^126 (section 3)"] = self.flow[asset] <= AMOUNT

    def upgrade(self, checks, seq):
        self.base = {a: self.total(a) for a in ASSET_IDS}
        self.flow = {a: abs(self.base[a]) for a in ASSET_IDS}
        for a in ASSET_IDS:
            checks[f"the upgrade's B of {a} is within the 2^125 gross-flow cap (section 3)"] = self.flow[a] <= ADMIT
        self.sums[seq] = dict(self.base)

    def balance(self, checks, record):
        body, account = record["body"], record["account"]
        if self.r1x_block is not None:
            checks[ZS["r1x"]] = record.get("time") == self.r1x_block
        key = (account, body["asset"])
        order = (account in LEDGERS, account, body["asset"])
        checks["a balance block is by user accounts, then ledger accounts, each rising, then asset (section 3)"] = self.last_key is None or order > self.last_key
        self.last_key = order
        if LEDGERS.get(account, ("",))[0] == "03":
            checks["a fee-ledger balance is in an outcome's block (section 3, amended 2026-11-13)"] = self.cause == "outcome"
            checks["a fee-ledger balance is USDT, not negative, with held and reserved 0 and no book (section 3)"] = (
                body["asset"] == "USDT" and signed_value(body["available"]) >= 0 and body["held"] == "0" and body["reserved"] == "0" and body["book"] is None
            )
            self.bal[key] = [signed_value(body["available"]), 0, 0]
            return
        checks["a format-2 balance record is caused by the record before it, and moves what that record moves (section 4, money moves)"] = key in self.pending
        if self.cause in CUSTODY_KINDS or self.cause == "faucet_credit":
            checks["a custody record's balance block names no book (section 3)"] = body["book"] is None
        else:
            checks["a balance names its cause's book"] = body["book"] == self.pending_book
        old = self.balance_of(*key)
        expected = key in self.pending
        delta = self.pending.pop(key, [0, 0, 0])
        new = [old[i] + delta[i] for i in range(3)]
        checks["the balance is the one before plus its cause's move"] = [signed_value(body["available"]), int(body["held"]), int(body["reserved"])] == new
        if self.move_rule:
            checks[self.move_rule] = expected and [signed_value(body["available"]), int(body["held"]), int(body["reserved"])] == new
        if new[0] < 0 and delta[0] < 0:
            role = LEDGERS.get(account)
            if role is None:
                checks["a user goes below zero only through a removal, a paid-twice or a failure reversal (section 3)"] = self.cause in USER_MAY_GO_NEGATIVE
            elif role[0] == "02":
                checks[f"the {body['asset']} suspense never goes below zero (section 3)"] = False
            else:
                checks[f"the {body['asset']} house goes below zero only through a send, a failure, a removal or an adjustment (section 3)"] = self.cause in HOUSE_MAY_GO_NEGATIVE
        self.bal[key] = new

    def key(self, checks, kind, key):
        seen = self.keys.setdefault(kind, set())
        checks[f"a {kind} key is once per journal (section 4)"] = key not in seen
        seen.add(key)

    def record(self, checks, record, gen):
        kind, body, account = record["kind"], record["body"], record["account"]
        self.cause = kind
        self.move_rule = None
        self.pending_book = body.get("book") if isinstance(body, dict) else None
        self.r1x_block = None
        if self.r1x_wait is not None:
            want_id, want_attempt, want_time = self.r1x_wait
            self.r1x_wait = None
            checks[ZS["r1x"]] = (
                (kind == "withdrawal_completed" or (kind == "attempt_execution_failed" and gen.gas))
                and isinstance(body, dict)
                and body.get("id") == want_id
                and body.get("attempt") == want_attempt
                and record.get("time") == want_time
            )
            if checks[ZS["r1x"]]:
                self.r1x_block = want_time
        if self.expect:
            want = self.expect.pop(0)
            checks[f"a reopening of a withdrawal with a live paid-twice record writes {want[0]} next, in its transaction (section 4)"] = (
                kind == want[0] and all(body.get(k) == v for k, v in want[1].items())
            )
        method = getattr(self, "on_" + kind, None)
        if method:
            method(checks, record, body, account, gen)

    def on_chain(self, gen, seq):
        return self.chain is not None and self.chain(gen, seq) is not None

    def on_faucet_credit(self, checks, record, body, account, gen):
        for credit in body["credits"]:
            amount = int(credit["amount"])
            house = ledger_id("01", credit["asset"])
            checks[f"the {credit['asset']} house covers the faucet's credit (section 2, faucet_empty)"] = self.balance_of(house, credit["asset"])[0] >= amount
            self.move(account, credit["asset"], available=amount)
            self.move(house, credit["asset"], available=-amount)

    def markets_known(self, checks):
        checks["a version-2 batch has market limits in force (section 9)"] = self.markets is not None
        return self.markets is not None

    def within_markets(self, checks, body):
        if self.version == 2 and self.markets_known(checks):
            checks["an order or replacement of a version-2 batch is within the market limits in force (section 9)"] = market_failure(self.markets, body["lots"], body["price"]) is None

    def market_reason(self, checks, body, account):
        reason = body.get("reason")
        if reason in MARKET_REASONS and self.version == 2 and self.markets_known(checks):
            checks[f"{reason} names the first of section 9's checks that fails: frozen, zero_size, too_large, price_range, value_too_large"] = (
                not self.frozen(account) and market_failure(self.markets, body["lots"], body["price"]) == reason
            )

    def on_order_accepted(self, checks, record, body, account, gen):
        checks["an order is refused while its account is frozen (section 4, the freeze)"] = not self.frozen(account)
        self.enrolled_only(checks, "order_accepted", account, gen)
        if gen.mainnet:
            checks["no new order while any rail is closing (spec 1m section 9)"] = not any("closing" in f for f in self.flags.values())
        self.within_markets(checks, body)
        if body["side"] == "sell":
            self.move(account, "BTC", available=-body["lots"] * LOT, reserved=body["lots"] * LOT)
        else:
            checks["the oracle's money model covers this record (a buy's reserve is not modelled; the vectors hold none)"] = False

    def on_order_rejected(self, checks, record, body, account, gen):
        if body.get("reason") == "frozen":
            checks["frozen names an account with debt (section 4, the freeze)"] = self.frozen(account)
        self.market_reason(checks, body, account)

    def on_request_refused(self, checks, record, body, account, gen):
        if body.get("reason") == "frozen":
            checks["frozen names an account with debt (section 4, the freeze)"] = self.frozen(account)
            checks["a request refused frozen is a modify (section 4, the freeze)"] = body.get("request") == "modify"
        if body.get("request") == "modify":
            self.market_reason(checks, body, account)

    def on_order_replaced(self, checks, record, body, account, gen):
        checks["a modify that changes the price or raises the size is refused while frozen (section 4, the freeze)"] = not self.frozen(account)
        self.within_markets(checks, body)

    def on_snapshot(self, checks, record, body, account, gen):
        self.snapshot_seq = record["seq"]

    def on_deposit_address(self, checks, record, body, account, gen):
        rail, address = body["rail"], body["address"]
        self.key(checks, "deposit_address", (account, rail))
        self.enrolled_only(checks, "deposit_address", account, gen)
        if gen.mainnet:
            checks["a new deposit address only on an open rail: funding stop, closing and paused each stop address display (spec 1m section 5)"] = not self.flags_of(rail)
        network = network_of(rail)
        checks["a deposit address no other account and rail holds, and no house address on the network (section 4)"] = (
            self.address_owner.get((network, address)) in (None, (account, rail))
            and not any(network_of(r) == network and a == address for r, a, _ in self.house_addresses)
        )
        self.not_inventory(checks, rail, address, gen)
        if gen.zr:
            self.nonces.add(body["nonce"])
            if is_ethereum(rail):
                checks[ZR["deposit_index"]] = body["index"] == self.indices.get(network, 0) + 1
                self.indices[network] = max(self.indices.get(network, 0), body["index"] or 0)
            else:
                checks[ZR["deposit_index"]] = body["index"] is None
        self.addresses[(account, rail)] = address
        self.address_owner[(network, address)] = (account, rail)

    def not_inventory(self, checks, rail, address, gen):
        if gen.mainnet:
            checks["a deposit or house address is no owner wallet on its network unless that wallet was removed (spec 1m section 2)"] = not any(
                network_of(r) == network_of(rail) and a == address and w["state"] != "removed" for (r, a), w in self.wallets.items()
            )

    def on_house_address(self, checks, record, body, account, gen):
        if gen.mainnet:
            self.fresh(checks, body["nonce"])
            if is_ethereum(body["rail"]):
                checks["one house address per Ethereum network (spec 1m section 2)"] = all(a == body["address"] for r, a, _ in self.house_addresses if network_of(r) == network_of(body["rail"]))
        if gen.zr:
            checks[ZR["house_index"]] = body["index"] == (0 if is_ethereum(body["rail"]) else None)
            self.house_index[body["rail"]] = body["index"]
        self.key(checks, "house_address", (body["rail"], body["address"], body["asset"]))
        self.not_inventory(checks, body["rail"], body["address"], gen)
        self.house_addresses.add((body["rail"], body["address"], body["asset"]))

    def house_of(self, network):
        return next((a for r, a, _ in sorted(self.house_addresses) if network_of(r) == network), None)

    def house_pair(self, network):
        rails = {r for r, _, _ in self.house_addresses if network_of(r) == network}
        return {"USDT", "ETH"} <= {asset_of(r) for r in rails}

    def sender_of(self, w):
        return w.sender if w.house else self.house_of(network_of(w.rail))

    def sweepable(self, rail, source):
        credited = sum(d["amount"] for name, d in self.dispositions.items() if d["live"] and d["kind"] in ("credited", "suspense") and d["rail"] == rail and json.loads(name)["to"] == source)
        swept = 0
        for w in self.withdrawals.values():
            if w.kind == "sweep" and w.rail == rail and w.source == source:
                swept += w.amount if w.state in OPEN or w.live(w.completions) else 0
                swept += w.amount * len(w.live(w.paid_twice))
        return credited - swept

    def gas_check(self, checks, a, gas, network_fee):
        ok = a is not None and "gas_limit" in a and gas_fee(gas) == network_fee and int(gas["used"]) <= a["gas_limit"] and int(gas["effective_price"]) <= a["max_fee"] and network_fee <= a["network_fee"]
        checks[ZR["gas"]] = checks.get(ZR["gas"], True) and ok

    def final_gas(self, checks, w, body, gen):
        a = w.attempts.get(body["attempt"])
        if is_ethereum(w.rail):
            ok = body["gas"] is not None
            checks[ZR["gas"]] = ok
            if ok:
                self.gas_check(checks, a, body["gas"], int(body["network_fee"]))
        else:
            checks[ZR["bitcoin_gas"]] = body["gas"] is None and a is not None and int(body["network_fee"]) == a["network_fee"]
        checks[ZR["one_live"]] = not w.booked(body["attempt"])

    def kills(self, w, live):
        dead = [r for r in w.resolutions if r["outcome"] == "not_paid"] + w.executions
        return {canonical(w.authorized[e["attempt"]]["inputs_or_nonce"]) for e in dead if e["live"] == live and e["attempt"] in w.authorized}

    def consumed(self, network, sender):
        used = set()
        for o in self.withdrawals.values():
            if network_of(o.rail) != network or not is_ethereum(o.rail) or self.sender_of(o) != sender:
                continue
            for e in o.completions + o.paid_twice + o.resolutions + o.executions:
                if e["live"] and e["attempt"] in o.authorized:
                    used.add(o.authorized[e["attempt"]]["inputs_or_nonce"])
            ours = {a["txid"]: n for n, a in o.attempts.items()}
            for f in o.failures:
                if f["live"]:
                    used |= {o.authorized[ours[t]]["inputs_or_nonce"] for t in f.get("spent", ()) if t in ours and ours[t] in o.authorized}
        return used

    def house_request(self, checks, record, body, gen):
        self.key(checks, "house_operation", body["client_id"])
        rail = body["rail"]
        network = network_of(rail)
        checks[ZR["house_index"]] = self.house_pair(network) and all(self.house_index.get(r) == 0 for r, _, _ in self.house_addresses if network_of(r) == network)
        checks[ZR["paused"]] = "paused" not in self.flags_of(rail)

    def on_sweep_requested(self, checks, record, body, account, gen):
        self.house_request(checks, record, body, gen)
        rail, source, amount = body["rail"], body["source"], int(body["amount"])
        owner = self.address_owner.get((network_of(rail), source))
        checks[ZR["source"]] = owner is not None and owner[1] == rail
        checks[ZR["sweepable"]] = 1 <= amount <= self.sweepable(rail, source)
        house = self.house_of(network_of(rail))
        self.withdrawals[record["seq"]] = Withdrawal(account, {"rail": rail, "to": house, "amount": body["amount"], "fee": "0", "client_id": body["client_id"]}, "sweep", source, source)

    def on_top_up_requested(self, checks, record, body, account, gen):
        self.house_request(checks, record, body, gen)
        rail, destination, amount = body["rail"], body["destination"], int(body["amount"])
        network = network_of(rail)
        owner = self.address_owner.get((network, destination))
        sweep = self.withdrawals.get(body["sweep"])
        others = topped = spent = 0
        for w in self.withdrawals.values():
            live = w.amount * ((1 if w.state in OPEN else 0) + len(w.live(w.completions)) + len(w.live(w.paid_twice)))
            if w.kind == "top_up" and w.sweep == body["sweep"]:
                others += live
            served = self.withdrawals.get(w.sweep) if w.kind == "top_up" else None
            if served is not None and served.kind == "sweep" and served.source == destination:
                topped += live
            if w.kind == "sweep" and w.source == destination:
                spent += self.seat_spent(w)
        checks[ZR["top_up"]] = (
            owner is not None and asset_of(owner[1]) == "USDT" and network_of(owner[1]) == network
            and sweep is not None and sweep.kind == "sweep" and sweep.state in OPEN and sweep.source == destination
            and 1 <= amount and amount + others <= TOP_UP_CAP and amount + max(0, topped - spent) <= TOP_UP_CAP
        )
        house = self.house_of(network)
        self.withdrawals[record["seq"]] = Withdrawal(account, {"rail": rail, "to": destination, "amount": body["amount"], "fee": "0", "client_id": body["client_id"]}, "top_up", house, None, body["sweep"])

    def disposition(self, checks, record, body, account, gen):
        kind, rail, ident = record["kind"], body["rail"], body["identity"]
        name = canonical(ident)
        self.key(checks, "disposition", (name, body["occurrence"]))
        latest = self.dispositions.get(name)
        checks["a disposition's occurrence is one past the identity's last (section 4)"] = body["occurrence"] == (latest["occurrence"] + 1 if latest else 1)
        checks["a credit waits while the identity's last disposition is live (section 4, deposits)"] = latest is None or not latest["live"]
        amount = int(ident["amount"])
        if gen.mainnet and kind in ("deposit_credited", "deposit_suspense", "house_funded"):
            checks["a mainnet deposit is no output of a transaction a withdrawal_prepared of this journal carries: our own change is not a deposit (spec 1m section 2)"] = ident["txid"] not in self.prepared_txids
        if kind not in ("foreign_received", "deposit_quarantined"):
            checks["an amount of our asset is at most 2^126 (section 1; a foreign or quarantined transfer may claim up to 2^256 - 1)"] = amount <= AMOUNT
        asset = body.get("asset", asset_of(rail))
        entry = {"occurrence": body["occurrence"], "kind": DISPOSITIONS[kind], "account": account, "asset": asset, "amount": amount, "live": True, "credited_to": None, "reason": body.get("reason"), "rail": rail}
        addressed = "origin" in body and all(self.active_wallet(rail, a) for a in body["origin"] if a is not None)
        inventory = addressed and None not in body["origin"]
        entry["inventory_origin"] = inventory
        network, to = network_of(rail), ident["to"]
        owner = self.address_owner.get((network, to))
        if kind != "foreign_received":
            over_ceiling = amount > self.limits[asset][0]
            over_flow = not over_ceiling and self.flow[asset] + amount > ADMIT
            if kind == "deposit_quarantined" and asset != asset_of(rail):
                checks["a quarantined wrong_asset paid a deposit address of its rail (section 4)"] = owner is not None and owner[1] == rail
            elif kind == "deposit_quarantined":
                house_here = (rail, to, asset) in self.house_addresses
                house_elsewhere = any(network_of(r) == network and a == to for r, a, _ in self.house_addresses)
                checks["a quarantined transfer paid an address its rail takes: its own deposit or house address, or one nobody holds (section 4, the classification order)"] = (
                    house_here or (owner is not None and owner[1] == rail) or (owner is None and not house_elsewhere)
                )
            if kind == "deposit_quarantined":
                checks["a quarantine's reason holds: over_ceiling above its asset's ceiling, else over_flow past the gross-flow cap (section 3)"] = (body["reason"] == "over_ceiling" and over_ceiling) or (body["reason"] == "over_flow" and over_flow)
            else:
                checks["a transfer above its asset's ceiling or past the gross-flow cap is quarantined, not taken (section 3)"] = not (over_ceiling or over_flow)
        if kind == "deposit_credited":
            checks["a credit's address is bound to its account on its rail (section 4, deposits)"] = self.addresses.get((account, rail)) == to
            checks["a credit is at least its rail's minimum"] = rail in gen.rails and amount >= int(gen.rails[rail]["minimum"])
            checks["no credit on a paused asset's rails (section 4, reconciliation)"] = asset_of(rail) not in self.paused
            checks["a credit keeps the asset's net deposits within its net in force (section 3)"] = self.fits_net(asset, amount)
            self.enrolled_only(checks, "deposit_credited", account, gen)
            if gen.deposit_day:
                day = day_of(record["time"])
                checks[ZS["deposit_day"]] = self.fits_deposit_day(account, asset, day, amount)
                self.count_credit(account, asset, day, amount)
            if gen.mainnet:
                checks["a mainnet credit's every origin address is an active owner-inventory address of its rail at the credit's position (spec 1m section 2)"] = addressed
                checks["a mainnet deposit whose origin holds null, an input that pays from no address, is never credited (spec 1m section 2)"] = None not in body["origin"]
                checks["no credit on a paused or closing rail (spec 1m section 5)"] = not self.flags_of(rail) & {"paused", "closing"}
            self.net[asset] += amount
            self.move(account, asset, available=amount)
        elif kind == "deposit_suspense":
            reason = body["reason"]
            if reason == "below_minimum":
                checks["a below_minimum entry's address is bound and its amount below the minimum"] = owner is not None and owner[1] == rail and rail in gen.rails and amount < int(gen.rails[rail]["minimum"])
            elif reason == "over_limit":
                no_room = not self.fits_net(asset, amount) or (gen.deposit_day and owner is not None and not self.fits_deposit_day(owner[0], asset, day_of(record["time"]), amount))
                checks["an over_limit entry's address is bound, its amount at least the minimum, and it would take the asset's net deposits past its net in force (section 3)"] = (
                    owner is not None and owner[1] == rail and rail in gen.rails and amount >= int(gen.rails[rail]["minimum"]) and no_room
                )
                if gen.mainnet:
                    checks["a mainnet over_limit entry comes from an active owner-inventory origin; any other is unknown_origin (spec 1m section 2)"] = inventory
            elif reason == "unknown_origin":
                checks["an unknown_origin entry is a deposit to an account's address on its rail, at least the minimum, whose origin is not all active owner inventory at its position (spec 1m section 2)"] = (
                    owner is not None and owner[1] == rail and rail in gen.rails and amount >= int(gen.rails[rail]["minimum"]) and not inventory
                )
            elif reason == "rail_stopped":
                checks["a rail_stopped entry is a transfer every other rule would credit, seen while its rail is paused or closing (spec 1m section 5)"] = (
                    owner is not None and owner[1] == rail and rail in gen.rails and amount >= int(gen.rails[rail]["minimum"]) and inventory
                    and self.fits_net(asset, amount) and (not gen.deposit_day or self.fits_deposit_day(owner[0], asset, day_of(record["time"]), amount)) and bool(self.flags_of(rail) & {"paused", "closing"})
                )
            elif reason == "unassigned_address":
                checks["an unassigned_address entry's address is bound to no account and no house"] = owner is None and not any(network_of(r) == network and a == to for r, a, _ in self.house_addresses)
            else:
                checks["a wrong_asset entry is a transfer to a deposit address whose rail's asset it is not"] = owner is not None and asset_of(owner[1]) != asset
            self.move(account, asset, available=amount)
        elif kind == "house_funded":
            checks["house funding needs a house address for its rail, address and asset (section 4, deposits)"] = (rail, to, asset) in self.house_addresses
            self.move(account, asset, available=amount)
        if kind not in ("foreign_received", "deposit_quarantined"):
            self.inflow[asset] += amount
            self.flowed(checks, asset, amount, True)
        self.dispositions[name] = entry

    on_house_funded = on_foreign_received = on_deposit_quarantined = on_deposit_credited = on_deposit_suspense = disposition

    def on_deposit_removed(self, checks, record, body, account, gen):
        name = canonical(body["identity"])
        self.key(checks, "deposit_removed", (name, body["occurrence"]))
        entry = self.dispositions.get(name)
        ok = entry is not None and entry["live"] and entry["occurrence"] == body["occurrence"]
        checks["deposit_removed names the identity's live disposition (section 4, deposits)"] = ok
        if not ok:
            return
        if entry["kind"] == "credited":
            target = entry["account"]
        elif entry["kind"] == "suspense":
            target = entry["credited_to"] or entry["account"]
        elif entry["kind"] == "house":
            target = entry["account"]
        else:
            target = None
        checks["deposit_removed names the account the money is taken from (section 4)"] = account == target
        if entry["kind"] == "credited" or (entry["kind"] == "suspense" and entry["credited_to"]):
            self.net[entry["asset"]] -= entry["amount"]
        if target is not None:
            self.move(target, entry["asset"], available=-entry["amount"])
            self.inflow[entry["asset"]] -= entry["amount"]
            self.flowed(checks, entry["asset"], entry["amount"], False)
        entry["live"] = False

    def on_suspense_credited(self, checks, record, body, account, gen):
        name = canonical(body["identity"])
        self.key(checks, "suspense_credited", (name, body["occurrence"]))
        entry = self.dispositions.get(name)
        ok = entry is not None and entry["kind"] == "suspense" and entry["live"] and entry["occurrence"] == body["occurrence"] and entry["credited_to"] is None
        checks["suspense_credited names a live, uncredited suspense entry (section 4)"] = ok
        if not ok:
            return
        checks["a wrong_asset entry, or one of a gas asset, is never credited to an account (section 4)"] = entry["reason"] != "wrong_asset" and entry["asset"] in USER_ASSETS
        self.enrolled_only(checks, "suspense_credited", account, gen)
        if gen.mainnet:
            checks["an unknown_origin entry is never credited (spec 1m section 2)"] = entry["reason"] != "unknown_origin"
            checks["in a mainnet journal only an over_limit or rail_stopped entry whose origin was active owner inventory at its position is credited out (spec 1m section 2)"] = entry["reason"] in ("over_limit", "rail_stopped") and entry["inventory_origin"]
            checks["no credit on a paused rail (spec 1m section 5)"] = "paused" not in self.flags_of(entry["rail"])
            checks["a suspense entry with a bound seat is credited only to that seat (spec 1m section 2; plan 1zt, issue #334)"] = self.addresses.get((account, entry["rail"])) == json.loads(name)["to"]
            if entry["reason"] == "rail_stopped":
                checks["a rail_stopped entry is credited out only on a rail neither paused nor closing (spec 1m section 5)"] = not self.flags_of(entry["rail"]) & {"paused", "closing"}
        checks["a suspense_credited keeps the asset's net deposits within its net in force (section 3)"] = self.fits_net(entry["asset"], entry["amount"])
        if gen.deposit_day:
            day = day_of(record["time"])
            checks[ZS["credit_out"]] = self.fits_deposit_day(account, entry["asset"], day, entry["amount"])
            self.count_credit(account, entry["asset"], day, entry["amount"])
        self.net[entry["asset"]] += entry["amount"]
        self.move(entry["account"], entry["asset"], available=-entry["amount"])
        self.move(account, entry["asset"], available=entry["amount"])
        entry["credited_to"] = account

    def on_withdrawal_requested(self, checks, record, body, account, gen):
        rail = body["rail"]
        self.key(checks, "withdrawal_requested", (account, body["client_id"]))
        asset = asset_of(rail)
        amount = int(body["amount"]) + int(body["fee"])
        checks["a withdrawal request keeps its asset's gross flow within 2^125 (section 3)"] = self.flow[asset] + amount <= ADMIT
        checks["a withdrawal is refused while its account is frozen (section 4)"] = not self.frozen(account)
        checks["a withdrawal is at least its rail's minimum"] = rail in gen.rails and int(body["amount"]) >= int(gen.rails[rail]["minimum"])
        checks["a withdrawal request is at most the account's available in the asset (section 4)"] = amount <= self.balance_of(account, asset)[0]
        self.enrolled_only(checks, "withdrawal_requested", account, gen)
        if gen.mainnet:
            checks["a mainnet withdrawal goes only to an active owner-inventory address of its rail (spec 1m section 2)"] = self.active_wallet(rail, body["to"])
        if gen.mainnet:
            checks[ZS["r3"]] = rail not in self.rail_expired()
        day = day_of(record["time"])
        newest, everyone = self.exchange_daily.get(asset, (day, 0))
        checks["a withdrawal request is not on a UTC day before the asset's newest request's (section 4)"] = day >= newest
        kept_day, kept = self.daily.get((account, asset), (day, 0))
        self.daily[(account, asset)] = (day, (kept if kept_day == day else 0) + int(body["amount"]))
        self.exchange_daily[asset] = (day, (everyone if newest == day else 0) + int(body["amount"]))
        limit, exchange = (self.limits[asset][1], self.limits[asset][2]) if asset in self.limits else (None, None)
        checks["the account's withdrawals of the asset on the UTC day stay within the asset's day in force (section 4)"] = limit is not None and self.daily[(account, asset)][1] <= limit
        checks["the exchange's withdrawals of the asset on the UTC day stay within the asset's exchange_day in force (section 4)"] = exchange is None or self.exchange_daily[asset][1] <= exchange
        self.withdrawals[record["seq"]] = Withdrawal(account, body)
        self.move(account, asset, available=-amount, held=amount)

    def withdrawal(self, checks, body, account):
        w = self.withdrawals.get(body["id"])
        ok = w is not None and w.account == account
        checks["the record names a withdrawal of its account by its id (section 4)"] = ok
        if ok:
            w.touched += 1
        return w if ok else None

    def on_withdrawal_cancelled(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_cancelled", body["id"])
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        checks["withdrawal_cancelled only from requested (the state machine)"] = w.state == "requested"
        if gen.mainnet:
            checks["a mainnet withdrawal with an authorized attempt is never cancelled: it ends only through its attempts (spec 1m section 2)"] = not w.authorized
        w.state = "cancelled"
        if not w.house:
            total = w.amount + w.fee
            self.move(account, asset_of(w.rail), available=total, held=-total)

    def on_withdrawal_prepared(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_prepared", (body["id"], body["attempt"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        attempt = body["attempt"]
        newest = max(w.attempts) if w.attempts else 0
        recovery = False
        if gen.mainnet:
            terms = w.authorized.get(attempt)
            expired = (
                terms is not None
                and body["kind"] != "cancel"
                and not w.house
                and attempt in w.auth_high
                and self.attempt_age(w, attempt) > UNPREPARED_MAX
            )
            recovery = (expired and self.r1x_allowed(w, attempt)) or (
                terms is not None and terms["kind"] in ("send", "bump") and body["kind"] != "cancel" and self.r1x_from_ambiguous(w, attempt)
            )
            checks["a mainnet withdrawal_prepared is its withdrawal's newest authorized attempt (spec 1m section 2)"] = terms is not None and (attempt == max(w.authorized) or recovery)
            checks["withdrawal_prepared from requested (a send, attempt 1, or a cancel over an earlier authorized attempt), in_flight, or sending after a refused broadcast or as a cancel (the state machine, spec 1m section 2)"] = self.may_prepare(w, body["kind"], attempt, True) or recovery
            checks["while a rail is paused only a cancel is authorized or prepared (spec 1m section 5)"] = body["kind"] == "cancel" or "paused" not in self.flags_of(w.rail) or recovery
            houses = {a for r, a, _ in self.house_addresses if r == w.rail}
            problems = ["no authorization"] if terms is None else (["its kind is not its authorization's"] if terms["kind"] != body["kind"] else terms_problems(w.rail, body["tx"], terms, body["change"], houses, gen.zr))
            checks[f"a withdrawal_prepared's signed bytes carry exactly its authorization's terms (spec 1m section 2) ({'; '.join(problems) or 'ok'})"] = not problems
            if not w.house:
                checks["a mainnet withdrawal_prepared's destination is an active owner wallet at its time, except a cancel (spec 1m section 5)"] = body["kind"] == "cancel" or recovery or self.active_wallet(w.rail, w.to)
            parsed = parsed_tx(w.rail, body["tx"], None if gen.zr else 1)
            checks["a mainnet withdrawal_prepared's txid is computed from its tx: Bitcoin's double SHA-256 without witnesses, Ethereum's Keccak-256 (spec 1m section 2)"] = parsed is None or parsed["txid"] == body["txid"]
            if networks.is_bitcoin(network_of(w.rail)) and parsed is not None and terms is not None and terms["kind"] == body["kind"]:
                shape = bitcoin_shape_problem(bytes.fromhex(body["tx"]))
                checks[f"a pilot-rules Bitcoin withdrawal_prepared has the house wallet's signed shape (plan 1zs section 2.5) ({shape or 'ok'})"] = shape is None
            if is_ethereum(w.rail):
                checks["an Ethereum withdrawal_prepared's network_fee is its tx's gas limit times its max fee per gas (spec 1m section 2)"] = parsed is None or parsed["fee"] == int(body["network_fee"])
                if gen.zr and parsed is not None and terms is not None:
                    self.zr_terms(checks, w, body["kind"], terms, parsed, gen)
                if gen.zr and w.kind == "sweep" and body["kind"] == "cancel":
                    checks[ZR["seat_gate"]] = self.seat_eth(network_of(w.rail), w.source) >= int(body["network_fee"])
            self.fenced(checks, body["fence"])
            if terms is not None and body["kind"] != "cancel" and not w.house and attempt in w.auth_high:
                checks[ZS["age"]] = not expired or recovery
                if recovery:
                    checks[ZS["r1x"]] = True
                    self.r1x_wait = (body["id"], attempt, record["time"])
        else:
            checks["an attempt is one past the withdrawal's last prepared attempt"] = attempt == newest + 1
            checks["withdrawal_prepared from requested (a send, attempt 1), in_flight, or sending after a refused broadcast (the state machine)"] = self.may_prepare(w, body["kind"], attempt, False)
        checks["no attempt on a paused asset's rails (section 4, reconciliation)"] = asset_of(w.rail) not in self.paused or (gen.mainnet and body["kind"] == "cancel") or recovery
        w.attempts[attempt] = {"kind": body["kind"], "txid": body["txid"], "network_fee": int(body["network_fee"]), "sent": False, "recovery": recovery and gen.mainnet and expired}
        if gen.zr and is_ethereum(w.rail):
            parsed = parsed_tx(w.rail, body["tx"], None)
            if parsed is not None:
                w.attempts[attempt].update(gas_limit=parsed["gas"], max_fee=parsed["cap"])
        if gen.mainnet:
            self.prepared_txids.add(body["txid"])
        if w.state != "ambiguous":
            w.state = "sending"

    def seat_eth(self, network, seat):
        held = 0
        for w in self.withdrawals.values():
            if network_of(w.rail) != network:
                continue
            if w.kind == "top_up" and w.to == seat:
                held += w.amount * len(w.live(w.completions) + w.live(w.paid_twice))
            elif w.kind == "sweep" and w.source == seat:
                held -= self.seat_spent(w)
        return held

    def seat_spent(self, w):
        not_paid = [r for r in w.live(w.resolutions) if r["outcome"] == "not_paid"]
        return sum(e["network_fee"] for e in w.live(w.completions) + w.live(w.paid_twice) + w.live(w.executions) + not_paid + w.live(w.failures))

    def zr_terms(self, checks, w, kind, terms, parsed, gen):
        checks[ZR["chain"]] = parsed["chain"] == gen.chain_id(w.rail)
        token = gen.rails[w.rail]["token"]
        house = self.house_of(network_of(w.rail))
        if asset_of(w.rail) == "USDT" and kind != "cancel":
            checks[ZR["token"]] = parsed["to"] == token
        call = (parsed["to"], parsed["value"], parsed["data"])
        amount = int(terms["amount"])
        if kind == "cancel":
            want = (self.sender_of(w), 0, b"")
        elif w.kind == "sweep":
            want = (token, 0, transfer_call(house, amount))
        elif w.kind == "top_up":
            want = (w.to, amount, b"")
        else:
            want = (token, 0, transfer_call(terms["destination"], amount))
        if asset_of(w.rail) == "USDT" and kind != "cancel":
            call, want = call[1:], want[1:]
        if w.house:
            checks[ZR["pays"]] = checks.get(ZR["pays"], True) and call == want
        else:
            checks["an Ethereum withdrawal's transaction is the authorized token transfer of the amount to the destination, or a cancel's empty self-send (spec 1m section 2)"] = call == want
        checks[ZR["signer"]] = ethereum_signer(parsed) == self.sender_of(w)

    def on_withdrawal_sent(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_sent", (body["id"], body["attempt"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        unsent = [n for n, a in w.attempts.items() if not a["sent"]]
        checks["withdrawal_sent from sending, naming the newest prepared attempt not yet sent (the state machine)"] = w.state == "sending" and unsent and body["attempt"] == max(unsent)
        a = w.attempts.get(body["attempt"])
        checks["withdrawal_sent's txid is its attempt's"] = a is not None and a["txid"] == body["txid"]
        checks[ZS["r1x_sent"]] = not (a is not None and a.get("recovery", False))
        if a:
            a["sent"] = True
        w.state = "in_flight"

    def on_withdrawal_broadcast(self, checks, record, body, account, gen):
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        checks["a broadcast follows its attempt's withdrawal_prepared"] = body["attempt"] in w.attempts
        checks[ZS["r1x_broadcast"]] = not w.attempts.get(body["attempt"], {}).get("recovery", False)
        if gen.mainnet:
            results = w.broadcasts.get(body["attempt"], [])
            checks["a mainnet withdrawal_broadcast changes its attempt's result: one equal to the attempt's newest journaled result is refused (spec 1m; the writer answers it with that record)"] = not results or results[-1] != body["result"]
        if gen.mainnet and "paused" in self.flags_of(w.rail):
            checks["while a rail is paused a broadcast is a cancel's or the rebroadcast of an attempt already broadcast (spec 1m section 5)"] = (
                w.attempts.get(body["attempt"], {}).get("kind") == "cancel" or "broadcast" in w.broadcasts.get(body["attempt"], [])
            )
        w.broadcasts.setdefault(body["attempt"], []).append(body["result"])

    def fits_net(self, asset, amount):
        cap = self.limits[asset][3] if asset in self.limits else None
        return cap is None or self.net[asset] + amount <= cap

    def credited_on(self, account, asset, day):
        kept_day, kept = self.deposit_daily.get((account, asset), (None, 0))
        counted = day if kept_day is None else max(day, kept_day)
        return counted, (kept if kept_day == counted else 0)

    def deposit_day_cap(self, asset):
        return self.limits[asset][4] if asset in self.limits else None

    def fits_deposit_day(self, account, asset, day, amount):
        cap = self.deposit_day_cap(asset)
        counted, kept = self.credited_on(account, asset, day)
        return cap is None or kept + amount <= cap

    def count_credit(self, account, asset, day, amount):
        if asset not in ("BTC", "USDT"):
            return
        counted, kept = self.credited_on(account, asset, day)
        self.deposit_daily[(account, asset)] = (counted, kept + amount)

    def advance_time(self, record):
        at = instant(record["time"])
        for seq, w in list(self.aging.items()):
            waiting = [n for n in w.auth_high if n not in w.attempts]
            if not waiting:
                del self.aging[seq]
            if w.state not in OPEN_STATES:
                continue
            for n in waiting:
                w.auth_high[n] = max(w.auth_high[n], at)

    def attempt_age(self, w, attempt):
        return w.auth_high[attempt] - w.auth_time[attempt]

    def r1x_from_ambiguous(self, w, attempt):
        return w.state == "ambiguous" and not w.house and attempt not in w.attempts and attempt in self.live_attempts(w) and self.r1x_allowed(w, attempt, ambiguous=True)

    def r1x_allowed(self, w, attempt, ambiguous=False):
        if not ambiguous and "paused" not in self.flags_of(w.rail):
            return False
        if any(c["live"] for c in w.completions):
            return False
        if is_ethereum(w.rail) and not ambiguous:
            nonces = {w.authorized[n]["inputs_or_nonce"] for n in self.live_attempts(w)}
            if len(nonces) > 1:
                return False
        return True

    def expired(self, w):
        return [
            n for n, t in w.authorized.items()
            if t["kind"] in ("send", "bump") and n in w.auth_high
            and (
                (n not in w.attempts and self.attempt_age(w, n) > UNPREPARED_MAX)
                or w.attempts.get(n, {}).get("recovery", False)
            )
        ]

    def rail_expired(self):
        found = set()
        for w in self.withdrawals.values():
            if not w.house and w.state not in ("completed", "failed", "cancelled") and self.expired(w):
                found.add(w.rail)
        return found

    def settle(self, checks, w, account, sign, amount_from, nf):
        asset, coin = asset_of(w.rail), fee_coin(w.rail)
        self.net[asset] -= sign * amount_from
        self.outflow[asset] += sign * amount_from
        self.outflow[coin] += sign * nf
        self.flowed(checks, asset, amount_from, False)
        self.flowed(checks, coin, nf, False)
        self.move(ledger_id("01", coin), coin, available=-sign * nf)

    def principal(self, w):
        return 0 if w.house else w.amount

    def on_withdrawal_completed(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_completed", (body["id"], body["attempt"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        a = w.attempts.get(body["attempt"])
        checks["withdrawal_completed from sending or in_flight (the state machine)"] = w.state in ("sending", "in_flight") or (gen.mainnet and w.state == "ambiguous")
        for f in w.live(w.failures) if w.state == "ambiguous" else []:
            f["live"] = False
            f["ended_at"] = record["seq"]
        checks["withdrawal_completed names a prepared send or bump with its txid"] = a is not None and a["kind"] in ("send", "bump") and a["txid"] == body["txid"]
        if gen.gas:
            self.final_gas(checks, w, body, gen)
        else:
            checks["a completion's network_fee is its attempt's prepared network_fee (section 4, network fees)"] = a is not None and int(body["network_fee"]) == a["network_fee"]
        checks["no completion of an attempt a live paid-twice record names"] = not w.live(w.paid_twice, attempt=body["attempt"])
        if gen.mainnet:
            checks["no completion or paid-twice of an attempt a live resolution names (spec 1m section 4)"] = not w.live(w.resolutions, attempt=body["attempt"])
        checks["a completion's occurrence is one past its attempt's last completion or paid-twice"] = body["occurrence"] == max(w.occurrences(body["attempt"]), default=0) + 1
        w.completions.append({"attempt": body["attempt"], "occurrence": body["occurrence"], "live": True, "network_fee": int(body["network_fee"]), "started_at": record["seq"], "ended_at": None})
        w.state = "completed"
        if w.house:
            self.move_rule = ZR["principal"]
        else:
            total = w.amount + w.fee
            self.move(account, asset_of(w.rail), held=-total)
            self.fees[asset_of(w.rail)] += w.fee
        self.settle(checks, w, account, 1, self.principal(w), int(body["network_fee"]))

    def on_withdrawal_reopened(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_reopened", (body["id"], body["attempt"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        live = w.live(w.completions, attempt=body["attempt"], occurrence=body["occurrence"])
        failed = [r for r in w.live(w.resolutions, attempt=body["attempt"], occurrence=body["occurrence"]) if r["outcome"] == "not_paid"]
        failed += w.live(w.executions, attempt=body["attempt"], occurrence=body["occurrence"])
        if gen.mainnet:
            checks["withdrawal_reopened names a live completion from completed, a live resolution or a live failed execution (the state machine, plan 1zr check 9)"] = (w.state == "completed" and bool(live)) or bool(failed)
        if gen.gas:
            self.move_rule = ZR["reopen"]
        if not gen.mainnet:
            checks["withdrawal_reopened from completed, naming its live completion (the state machine)"] = w.state == "completed" and bool(live)
        if failed:
            entry = failed[0]
            checks["a not_paid resolution made from ambiguous is not reopened: its failure is reversed instead (plan 1zo)"] = "outcome" not in entry or entry["before"] != "ambiguous"
            entry["live"] = False
            entry["ended_at"] = record["seq"]
            if w.touched == entry["touched"] + 1:
                w.state = entry["before"]
            self.settle(checks, w, account, -1, 0, entry["network_fee"])
            return
        if not live:
            return
        live[0]["live"] = False
        live[0]["ended_at"] = record["seq"]
        w.state = live[0]["before"] if "outcome" in live[0] and w.touched == live[0]["touched"] + 1 and live[0]["before"] != "ambiguous" else "in_flight"
        if not w.house:
            total = w.amount + w.fee
            self.move(account, asset_of(w.rail), held=total)
            self.fees[asset_of(w.rail)] -= w.fee
        self.settle(checks, w, account, -1, self.principal(w), live[0]["network_fee"])
        others = sorted((p for p in w.live(w.paid_twice) if p["attempt"] != body["attempt"]), key=lambda p: p["attempt"])
        if others:
            p = others[0]
            completion = {"id": body["id"], "attempt": p["attempt"], "occurrence": max(w.occurrences(p["attempt"])) + 1, "txid": p["txid"], "block": p["block"], "network_fee": str(p["network_fee"])}
            if gen.gas:
                completion["gas"] = p["gas"]
            self.expect = [
                ("withdrawal_paid_twice_reversed", {"id": body["id"], "attempt": p["attempt"], "occurrence": p["occurrence"]}),
                ("withdrawal_completed", completion),
            ]

    def on_withdrawal_paid_twice(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_paid_twice", (body["id"], body["attempt"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        a = w.attempts.get(body["attempt"])
        completed = w.live(w.completions)
        checks["withdrawal_paid_twice after a live completion, naming another prepared send or bump with its txid"] = (
            bool(completed) and a is not None and a["kind"] in ("send", "bump") and a["txid"] == body["txid"] and completed[0]["attempt"] != body["attempt"]
        )
        checks["no second live paid-twice record for an attempt"] = not w.live(w.paid_twice, attempt=body["attempt"])
        if gen.mainnet:
            checks["no completion or paid-twice of an attempt a live resolution names (spec 1m section 4)"] = not w.live(w.resolutions, attempt=body["attempt"])
        checks["a paid-twice amount is its withdrawal's"] = int(body["amount"]) == w.amount
        if gen.gas:
            self.final_gas(checks, w, body, gen)
        else:
            checks["a paid-twice network_fee is its attempt's prepared network_fee (section 4, network fees)"] = a is not None and int(body["network_fee"]) == a["network_fee"]
        checks["a paid-twice occurrence is one past its attempt's last completion or paid-twice"] = body["occurrence"] == max(w.occurrences(body["attempt"]), default=0) + 1
        w.paid_twice.append({"attempt": body["attempt"], "occurrence": body["occurrence"], "live": True, "network_fee": int(body["network_fee"]), "txid": body["txid"], "block": body["block"], "gas": body.get("gas"), "started_at": record["seq"], "ended_at": None})
        if w.house:
            self.move_rule = ZR["principal"]
        else:
            self.move(account, asset_of(w.rail), available=-w.amount)
        self.settle(checks, w, account, 1, self.principal(w), int(body["network_fee"]))

    def on_withdrawal_paid_twice_reversed(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_paid_twice_reversed", (body["id"], body["attempt"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        live = w.live(w.paid_twice, attempt=body["attempt"], occurrence=body["occurrence"])
        checks["withdrawal_paid_twice_reversed names a live paid-twice record"] = bool(live)
        if not live:
            return
        live[0]["live"] = False
        live[0]["ended_at"] = record["seq"]
        if gen.gas:
            self.move_rule = ZR["reopen"]
        if not w.house:
            self.move(account, asset_of(w.rail), available=w.amount)
        self.settle(checks, w, account, -1, self.principal(w), live[0]["network_fee"])

    def killers(self, w):
        dead = [r for r in w.resolutions if r["outcome"] == "not_paid" and r["live"]] + [e for e in w.executions if e["live"]]
        found = {}
        for e in dead:
            if e["attempt"] not in w.authorized or e["attempt"] not in w.attempts:
                continue
            nonce = canonical(w.authorized[e["attempt"]]["inputs_or_nonce"])
            spender = {"block": e["block"], "gas": None, "txid": w.attempts[e["attempt"]]["txid"]}
            for n, t in w.authorized.items():
                if t["kind"] in ("send", "bump") and canonical(t["inputs_or_nonce"]) == nonce:
                    found[n] = spender
        return found

    def zr_failure(self, checks, w, body):
        live = self.live_attempts(w)
        sends = sorted(n for n in live if w.authorized[n]["kind"] in ("send", "bump"))
        killed = self.killers(w)
        named = {e["attempt"]: e["spenders"] for e in body["proof"]}
        checks["a mainnet failure's proof names every live authorized send and bump, prepared or not (spec 1m section 2; plan 1zr section 4)"] = sorted(n for n in named if n not in killed) == sends
        checks[ZR["killed"]] = all(named.get(n) == [spender] for n, spender in killed.items())
        unbooked = {a["txid"]: n for n, a in w.attempts.items() if not w.booked(n)}
        seen = {}
        once = True
        for spenders in named.values():
            for s in spenders:
                ours = s["txid"] in unbooked
                once &= (s["gas"] is not None) == ours
                once &= seen.setdefault(s["txid"], (s["block"], s["gas"])) == (s["block"], s["gas"])
                if ours and s["gas"] is not None:
                    self.gas_check(checks, w.attempts[unbooked[s["txid"]]], s["gas"], gas_fee(s["gas"]))
        once &= int(body["network_fee"]) == sum(gas_fee(g) for _, g in seen.values() if g is not None)
        checks[ZR["once"]] = once
        return set(seen)

    def on_withdrawal_failed(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_failed", (body["id"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        relates = not gen.mainnet or self.relates(w, body["proof"], gen.zr)
        ambiguous = w.state == "ambiguous"
        if gen.mainnet:
            checks["withdrawal_failed from sending or in_flight, or in a mainnet journal from requested once an attempt is authorized (the state machine, spec 1m section 2)"] = w.state in ("sending", "in_flight", "ambiguous") or (w.state == "requested" and bool(w.authorized))
            checks["from ambiguous only a failure whose proof relates to our own attempts is taken (plan 1zo)"] = relates or not ambiguous
        else:
            checks["withdrawal_failed from sending or in_flight (the state machine)"] = w.state in ("sending", "in_flight")
        spent_ours = set()
        if gen.gas:
            checks[ZR["spender_gas"]] = not proof_problems(body["proof"], is_ethereum(w.rail))
        if gen.gas and is_ethereum(w.rail):
            if checks[ZR["spender_gas"]]:
                spent_ours = self.zr_failure(checks, w, body)
        else:
            if gen.mainnet:
                live = self.live_attempts(w)
                sends = sorted(n for n in live if w.authorized[n]["kind"] in ("send", "bump"))
                checks["a mainnet failure's proof names every live authorized send and bump, prepared or not, and no dead one (spec 1m section 2)"] = [e["attempt"] for e in body["proof"]] == sends
                ours = {a["txid"]: a["network_fee"] for n, a in w.attempts.items() if n in live}
            else:
                sends = sorted(n for n, a in w.attempts.items() if a["kind"] in ("send", "bump"))
                checks["a failure's proof names every prepared send and bump"] = [e["attempt"] for e in body["proof"]] == sends
                ours = {a["txid"]: a["network_fee"] for a in w.attempts.values()}
            spent = {s["txid"] for e in body["proof"] for s in e["spenders"]}
            checks["a failure's network_fee is the prepared network_fee of our attempts among its spenders (section 4, network fees)"] = int(body["network_fee"]) == sum(ours[t] for t in spent if t in ours)
            spent_ours = spent
        checks["a failure's occurrence is one past the withdrawal's last"] = body["occurrence"] == len(w.failures) + 1
        for f in w.live(w.failures):
            f["live"] = False
            f["ended_at"] = record["seq"]
        booked = {s["txid"] for e in body["proof"] for s in e["spenders"] if s.get("gas") is not None}
        w.failures.append({"occurrence": body["occurrence"], "live": True, "network_fee": int(body["network_fee"]), "spent": spent_ours, "booked": booked, "started_at": record["seq"], "ended_at": None})
        w.failure_proofs[body["occurrence"]] = body["proof"]
        if not relates:
            w.state = "ambiguous"
            return
        w.state = "failed"
        if w.house:
            self.move_rule = ZR["principal"]
        else:
            total = w.amount + w.fee
            self.move(account, asset_of(w.rail), available=total, held=-total)
        self.pending.setdefault((ledger_id("01", fee_coin(w.rail)), fee_coin(w.rail)), [0, 0, 0])
        self.settle(checks, w, account, 1, 0, int(body["network_fee"]))

    def on_withdrawal_failure_reversed(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_failure_reversed", (body["id"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        live = w.live(w.failures, occurrence=body["occurrence"])
        checks["withdrawal_failure_reversed from failed, naming the live failure (the state machine)"] = w.state == "failed" and bool(live)
        if gen.mainnet:
            checks["a failure both operators made from an ambiguous one is not reversed by a custody report (plan 1zo)"] = not any(r["live"] and r["outcome"] == "not_paid" and r["before"] == "ambiguous" for r in w.resolutions)
        if not live or w.state != "failed":
            return
        live[0]["live"] = False
        live[0]["ended_at"] = record["seq"]
        w.state = "in_flight"
        if gen.gas:
            self.move_rule = ZR["reopen"]
        if not w.house:
            total = w.amount + w.fee
            self.move(account, asset_of(w.rail), available=-total, held=total)
        self.settle(checks, w, account, -1, 0, live[0]["network_fee"])

    def on_attempt_execution_failed(self, checks, record, body, account, gen):
        self.key(checks, "attempt_execution_failed", (body["id"], body["attempt"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        attempt = body["attempt"]
        a = w.attempts.get(attempt)
        ok = is_ethereum(w.rail) and w.state in ("sending", "in_flight", "ambiguous") and a is not None and a["kind"] in ("send", "bump") and a["txid"] == body["txid"] and attempt in self.live_attempts(w)
        checks[ZR["names"]] = ok
        checks[ZR["one_live"]] = not w.booked(attempt)
        checks[ZR["occurrence"]] = body["occurrence"] == max(w.occurrences(attempt), default=0) + 1
        self.gas_check(checks, a, body["gas"], int(body["network_fee"]))
        if not ok:
            return
        w.executions.append({"attempt": attempt, "occurrence": body["occurrence"], "live": True, "network_fee": int(body["network_fee"]), "block": body["block"], "before": w.state, "touched": w.touched, "started_at": record["seq"], "ended_at": None})
        if w.state != "ambiguous":
            w.state = "in_flight"
        self.move_rule = ZR["exec"]
        self.settle(checks, w, account, 1, 0, int(body["network_fee"]))

    def on_house_adjusted(self, checks, record, body, account, gen):
        checks["a nonce neither signed kind used before (section 4): a nonce is never seen twice"] = body["nonce"] not in self.nonces
        self.nonces.add(body["nonce"])
        amount = signed_value(body["amount"])
        checks["a house_adjusted is within its asset's ceiling in force (section 1)"] = abs(amount) <= self.limits[body["asset"]][0]
        self.adjusted[body["asset"]] += amount
        self.flowed(checks, body["asset"], amount, True)
        self.move(account, body["asset"], available=amount)

    def on_limits_changed(self, checks, record, body, account, gen):
        checks["a nonce neither signed kind used before (section 4): a nonce is never seen twice"] = body["nonce"] not in self.nonces
        self.nonces.add(body["nonce"])
        if gen.mainnet:
            pilot_caps_check(checks, body["limits"], gen)
        else:
            checks[ZS["four"]] = not five_keys(body["limits"])
        if limits_check(checks, body["limits"], list(gen.rails.values())):
            limits = limits_of(body["limits"])
            effective = self.markets_next if self.markets_next is not None else self.markets
            checks["a limits_changed differs from the limits in force or the effective next markets (sections 4 and 9)"] = limits != self.limits or body["markets"] != effective
            self.limits = limits
            self.markets_next = None if body["markets"] == self.markets else body["markets"]

    def on_custody_cursor(self, checks, record, body, account, gen):
        position = body["position"]
        self.key(checks, "custody_cursor", (body["rail"], body["feed"], canonical(position)))
        last = self.cursors.get((body["rail"], body["feed"]))
        checks["a cursor never goes back, and one height has one hash (section 4)"] = last is None or position["height"] > last["height"]
        self.cursors[(body["rail"], body["feed"])] = position

    def on_reconciliation(self, checks, record, body, account, gen):
        asset, cut = body["asset"], body["cut"]
        self.key(checks, "reconciliation", (asset, canonical(cut)))
        last = self.reconciled.get(asset, 0)
        checks["the cut is at or after the asset's last reconciliation, at or after the newest snapshot record, and before the record (section 4)"] = (
            self.on_chain(cut["gen"], cut["seq"]) and last <= cut["seq"] >= self.snapshot_seq and cut["seq"] < record["seq"]
        )
        checks["owed is U + S + H + F of the asset at the cut (section 4)"] = signed_value(body["owed"]) == self.sums.get(cut["seq"], {}).get(asset)
        checks["heights names every rail of the asset once, and no other"] = [x["rail"] for x in body["heights"]] == sorted(r for r in gen.rails if asset_of(r) == asset)
        outs_ok = True
        for o in body["final_unjournaled_out"]:
            w = self.withdrawals.get(o["id"])
            a = w.attempts.get(o["attempt"]) if w else None
            if a is None or not (asset_of(w.rail) == asset or fee_coin(w.rail) == asset):
                outs_ok = False
            elif gen.gas and is_ethereum(w.rail) and fee_coin(w.rail) == asset:
                outs_ok = outs_ok and int(o["amount"]) <= a["network_fee"]
            elif a["kind"] == "cancel" and (fee_coin(w.rail) != asset or int(o["amount"]) != a["network_fee"]):
                outs_ok = False
        checks["every out entry names a prepared attempt on the asset's rails or whose fee coin it is; a cancel's is its network fee, in the fee coin's record"] = outs_ok
        if gen.gas:
            houses = [o for o in body["final_unjournaled_out"] if o["id"] in self.withdrawals and self.withdrawals[o["id"]].house]
            checks[ZR["recon"]] = all(fee_coin(self.withdrawals[o["id"]].rail) == asset for o in houses)
            at_cut = lambda e: e["started_at"] <= cut["seq"] and (e["ended_at"] is None or cut["seq"] < e["ended_at"])
            def failure_booked(w, n):
                txid = w.attempts.get(n, {}).get("txid")
                return any(txid in f.get("booked", ()) and at_cut(f) for f in w.failures)
            checks["no out entry names an attempt whose gas a record live at the cut had booked (plan 1zr section 4)"] = not any(
                any(e["attempt"] == o["attempt"] and at_cut(e) for e in w.completions + w.paid_twice + w.resolutions + w.executions) or failure_booked(w, o["attempt"])
                for o in body["final_unjournaled_out"] for w in [self.withdrawals.get(o["id"])] if w is not None and fee_coin(w.rail) == asset
            )
        if gen.mainnet:
            checks["no out entry names an attempt a live resolution names: its outflow is booked (spec 1m section 4)"] = not any(
                any(r["attempt"] == o["attempt"] and r["started_at"] <= cut["seq"] and (r["ended_at"] is None or cut["seq"] < r["ended_at"]) for r in self.withdrawals[o["id"]].resolutions) for o in body["final_unjournaled_out"] if o["id"] in self.withdrawals
            )
        checks["every final_unjournaled_in amount is at most 2^126, since the holdings include it (section 4)"] = all(int(x["amount"]) <= AMOUNT for x in body["final_unjournaled_in"])
        total = int(body["holdings"]) + sum(int(o["amount"]) for o in body["final_unjournaled_out"]) - sum(int(x["amount"]) for x in body["final_unjournaled_in"]) - signed_value(body["owed"])
        checks["holdings + out - in - owed = difference (section 4)"] = total == signed_value(body["difference"])
        self.reconciled[asset] = record["seq"]
        if gen.mainnet and signed_value(body["difference"]) != 0:
            for rail in gen.rails:
                if asset_of(rail) == asset or fee_coin(rail) == asset:
                    self.flags.setdefault(rail, set()).add("paused")
        if signed_value(body["difference"]) < 0:
            self.paused.add(asset)
        else:
            self.paused.discard(asset)

    def tick(self, time):
        self.clock_high = instant(time) if self.clock_high is None else max(self.clock_high, instant(time))
        for w in self.wallets.values():
            if w["state"] in ("pending", "active"):
                w["high"] = max(w["high"], instant(time))
            if w["state"] == "pending" and w["active_at"] <= time:
                w["state"] = "active"

    def active_wallet(self, rail, address):
        return self.wallets.get((rail, address), {}).get("state") == "active"

    def flags_of(self, rail):
        return self.flags.get(rail, set())

    def fresh(self, checks, nonce):
        checks["a signed pilot record's nonce is new to the journal's one nonce set, which every signed kind shares (spec 1m section 2)"] = nonce not in self.nonces
        self.nonces.add(nonce)

    def enrolled_only(self, checks, kind, account, gen):
        if gen.mainnet:
            checks[f"{kind} names an enrolled account in a mainnet journal (spec 1m section 1)"] = account in self.enrolled

    def fenced(self, checks, fence):
        checks["a fence token never goes below one already journaled: a stale holder's attempt_authorized or withdrawal_prepared is refused (spec 1m section 1)"] = fence >= self.fence
        self.fence = max(self.fence, fence)

    def may_prepare(self, w, kind, attempt, mainnet):
        if w.state == "ambiguous":
            return mainnet and kind == "cancel"
        if w.state == "requested":
            return (kind == "send" and attempt == 1) or (mainnet and kind == "cancel" and attempt > 1)
        if w.state == "in_flight":
            return True
        if w.state == "sending":
            results = w.broadcasts.get(max(w.attempts), []) if w.attempts else []
            return (bool(results) and results[-1] == "refused") or (mainnet and kind == "cancel")
        return False

    def on_pilot_account_enrolled(self, checks, record, body, account, gen):
        self.fresh(checks, body["nonce"])
        checks["each seat has at most one account (spec 1m section 1)"] = body["seat"] not in self.seats
        checks["an account is enrolled once, for one seat (spec 1m section 1)"] = body["account"] not in self.enrolled
        self.seats.setdefault(body["seat"], body["account"])
        self.enrolled.setdefault(body["account"], body["seat"])

    def on_owner_wallet_added(self, checks, record, body, account, gen):
        self.fresh(checks, body["nonce"])
        rail, address = body["rail"], body["address"]
        network = network_of(rail)
        checks["an owner wallet is not one of our own addresses: no deposit or house address on its network (spec 1m section 2)"] = (
            (network, address) not in self.address_owner and not any(network_of(r) == network and a == address for r, a, _ in self.house_addresses)
        )
        checks["active_at is at least 24 hours after the record's time (spec 1m section 2)"] = instant(body["active_at"]) - instant(record["time"]) >= DAY
        state = self.wallets.get((rail, address), {}).get("state")
        checks["owner_wallet_added moves an address from none or removed to pending; an add while pending, active or suspended is refused (spec 1m section 2)"] = state in (None, "removed")
        self.wallets[(rail, address)] = {"state": "pending", "active_at": body["active_at"], "added": record["time"], "high": instant(record["time"]), "recovery": None}

    def on_owner_wallet_removed(self, checks, record, body, account, gen):
        self.fresh(checks, body["nonce"])
        w = self.wallets.get((body["rail"], body["address"]))
        checks["owner_wallet_removed moves a pending, active or suspended address to removed (spec 1m section 2)"] = w is not None and w["state"] in ("pending", "active", "suspended")
        if w is not None:
            w["state"] = "removed"

    def on_owner_wallet_confirmed(self, checks, record, body, account, gen):
        self.fresh(checks, body["nonce"])
        self.key(checks, "owner_wallet_confirmed", (body["rail"], body["address"], body["recovery"]))
        w = self.wallets.get((body["rail"], body["address"]))
        ok = w is not None and w["state"] == "suspended" and w["recovery"] == body["recovery"]
        checks["owner_wallet_confirmed names a suspended address and the recovery that suspended it (spec 1m section 2)"] = ok
        if ok:
            w["state"] = "active" if w["active_at"] <= record["time"] else "pending"
            w["high"] = instant(record["time"])
            w["recovery"] = None

    def on_region_loss_recovery(self, checks, record, body, account, gen):
        parent = self.chain(body.get("parent_gen"), body.get("parent_seq")) if gen.mainnet and self.chain else None
        if parent is None:
            return
        cut = instant(parent["time"])
        for w in self.wallets.values():
            if w["state"] in ("pending", "active", "suspended") and cut - instant(w["added"]) <= DAY:
                w["state"] = "suspended"
                w["recovery"] = record["gen"]
        for rail in gen.rails:
            self.flags.setdefault(rail, set()).add("paused")

    def on_rail_paused(self, checks, record, body, account, gen):
        self.fresh(checks, body["nonce"])
        self.flags.setdefault(body["rail"], set()).add("paused")

    def on_rail_resumed(self, checks, record, body, account, gen):
        self.fresh(checks, body["nonce"])
        flags = self.flags.setdefault(body["rail"], set())
        checks["rail_resumed names a paused rail and clears paused alone, never closing or funding stop (spec 1m section 5)"] = "paused" in flags
        flags.discard("paused")

    def on_rail_closing(self, checks, record, body, account, gen):
        self.fresh(checks, body["nonce"])
        self.key(checks, "rail_closing", body["rail"])
        self.flags.setdefault(body["rail"], set()).add("closing")

    def switch(self, checks, record, body, gen):
        kind = record["kind"]
        active = self.switches.get(kind)
        if body["on"]:
            checks[ZT["off"]] = active is None
            checks[ZT["stop_nonce"]] = body["nonce"] not in self.stop_nonces
            self.stop_nonces.add(body["nonce"])
            if active is None:
                self.switches[kind] = {"gen": record["gen"], "seq": record["seq"]}
                self.scopes[kind] = body.get(SWITCH_SCOPE[kind])
            return
        named = active is not None and body["stop"] == active
        checks[ZT["active"]] = named
        checks[ZT["resume_nonce"]] = body["nonce"] not in self.resume_nonces
        self.resume_nonces.add(body["nonce"])
        if kind == "market_halt" and gen.profile:
            checks[ZT["profile"]] = False
        if named:
            del self.switches[kind]

    def on_market_halt(self, checks, record, body, account, gen):
        self.switch(checks, record, body, gen)

    def on_deposits_stop(self, checks, record, body, account, gen):
        self.switch(checks, record, body, gen)

    def on_withdrawals_stop(self, checks, record, body, account, gen):
        self.switch(checks, record, body, gen)

    def on_funding_stop(self, checks, record, body, account, gen):
        flags = self.flags.setdefault(body["rail"], set())
        checks["funding_stop turns the rail's funding stop on when it is off and off when it is on (spec 1m section 5)"] = body["on"] != ("funding_stop" in flags)
        if body["on"]:
            flags.add("funding_stop")
        else:
            flags.discard("funding_stop")

    def relates(self, w, proof, zr=False):
        net = network_of(w.rail)
        dead = [r for r in w.resolutions if r["outcome"] == "not_paid"] + w.executions
        killers = {w.attempts[e["attempt"]]["txid"] for e in dead if zr and e["live"] and e["attempt"] in w.attempts}
        prepared = {}
        for other in self.withdrawals.values():
            if network_of(other.rail) != net:
                continue
            for n, a in other.attempts.items():
                prepared.setdefault(a["txid"], []).append((other, n, a["kind"]))
        held = lambda t: {canonical(o) for o in t} if isinstance(t, list) else {canonical(t)}
        for entry in proof:
            terms = w.authorized.get(entry["attempt"])
            if terms is None:
                return False
            mine = held(terms["inputs_or_nonce"])
            for spender in entry["spenders"]:
                if spender["txid"] in killers:
                    continue
                if not any(
                    not (o is w and kind in ("send", "bump")) and n in o.authorized and held(o.authorized[n]["inputs_or_nonce"]) & mine
                    for o, n, kind in prepared.get(spender["txid"], [])
                ):
                    return False
        return True

    def resolve_ambiguous(self, checks, record, body, account, w, attempt, a, gen):
        live = w.live(w.failures)
        named = bool(live) and any(e["attempt"] == attempt for e in w.failure_proofs[live[0]["occurrence"]])
        paid = body["outcome"] == "paid"
        if gen.mainnet:
            checks["an ambiguous withdrawal is refunded only by a failure that relates: cancel its live attempts (plan 1zzc: a pilot-rules journal refuses a not_paid of an ambiguous withdrawal)"] = paid
        gassed = "gas" in body
        prepared = a is not None and a["kind"] in ("send", "bump")
        checks["a resolution of an ambiguous withdrawal names an attempt its live failure's proof names, and a paid one a prepared send or bump (plan 1zo)"] = named and (not (paid or gassed) or prepared)
        checks["no second resolution while one of the attempt is live (spec 1m section 4)"] = not w.live(w.resolutions, attempt=attempt)
        checks["no resolution of an attempt a live paid-twice record names"] = not w.live(w.paid_twice, attempt=attempt)
        checks["a resolution's occurrence is one past its attempt's last completion, paid-twice or resolution (spec 1m section 4)"] = body["occurrence"] == max(w.occurrences(attempt), default=0) + 1
        if gassed:
            checks[ZR["one_live"]] = not w.booked(attempt)
            self.gas_check(checks, a, body["gas"], int(body["network_fee"]))
        if not named or ((paid or gassed) and not prepared):
            return
        if gassed:
            fee = int(body["network_fee"])
            charged = live[0]["network_fee"] != 0 and a["txid"] in live[0].get("booked", ())
            checks[ZR["receipt_once"]] = paid or not charged
        else:
            fee = a["network_fee"] if paid else 0
        entry = {"attempt": attempt, "occurrence": body["occurrence"], "live": True, "network_fee": fee, "outcome": body["outcome"], "before": "ambiguous", "touched": w.touched, "started_at": record["seq"], "ended_at": None}
        w.resolutions.append(entry)
        total = w.amount + w.fee
        if paid:
            live[0]["live"] = False
            live[0]["ended_at"] = record["seq"]
            entry["after"] = "completed"
            w.completions.append(entry)
            w.state = "completed"
            self.move(account, asset_of(w.rail), held=-total)
            self.fees[asset_of(w.rail)] += w.fee
            self.settle(checks, w, account, 1, w.amount, fee)
        else:
            entry["after"] = "failed"
            w.state = "failed"
            self.move(account, asset_of(w.rail), available=total, held=-total)
            self.settle(checks, w, account, 1, 0, live[0]["network_fee"] + fee)

    def live_attempts(self, w):
        if not is_ethereum(w.rail):
            return set(w.authorized)
        spent = self.kills(w, True)
        return {n for n, t in w.authorized.items() if canonical(t["inputs_or_nonce"]) not in spent}

    def reserved_attempts(self, w):
        if w.state == "cancelled":
            return set()
        if not is_ethereum(w.rail):
            return set() if w.state in ("completed", "failed") else set(w.authorized)
        dead = self.kills(w, True)
        if w.state in ("completed", "failed"):
            revived = self.kills(w, False)
            live = {n for n, t in w.authorized.items() if canonical(t["inputs_or_nonce"]) in revived and canonical(t["inputs_or_nonce"]) not in dead}
        else:
            live = {n for n, t in w.authorized.items() if canonical(t["inputs_or_nonce"]) not in dead}
        return live | {n for n, t in w.authorized.items() if canonical(t["inputs_or_nonce"]) in dead}

    def on_attempt_authorized(self, checks, record, body, account, gen):
        self.key(checks, "attempt_authorized", (body["id"], body["attempt"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        attempt, kind = body["attempt"], body["kind"]
        zr = gen is not None and gen.zr
        checks["an authorized attempt is one past the withdrawal's newest authorized attempt (spec 1m section 2)"] = attempt == max(w.authorized, default=0) + 1
        checks["attempt_authorized follows the withdrawal_prepared state machine: a send first from requested, any kind from in_flight, after a refused broadcast from sending, and a cancel from sending or over an earlier authorized attempt (spec 1m section 2)"] = self.may_prepare(w, kind, attempt, True)
        checks["while a rail is paused only a cancel is authorized or prepared (spec 1m section 5)"] = kind == "cancel" or "paused" not in self.flags_of(w.rail)
        if gen is not None and gen.mainnet and not w.house:
            checks[ZS["r2"]] = kind == "cancel" or not self.expired(w)
        bitcoin = not is_ethereum(w.rail)
        network = network_of(w.rail)
        if not bitcoin:
            checks["an Ethereum authorization has a journaled house address on its network (spec 1m section 4, nonces)"] = any(network_of(r) == network for r, _, _ in self.house_addresses)
        shaped = is_outpoints(body["inputs_or_nonce"]) if bitcoin else is_int(body["inputs_or_nonce"], 0, LIMIT)
        checks["inputs_or_nonce is the spent outpoints on a Bitcoin rail and the nonce on an Ethereum rail (spec 1m section 2)"] = shaped
        if w.house:
            if kind == "cancel":
                ok = body["amount"] == "0" and body["destination"] == w.sender
            else:
                ok = int(body["amount"]) == w.amount and body["destination"] == (self.house_of(network) if w.kind == "sweep" else w.to)
            checks[ZR["pays"]] = ok
            if w.kind == "sweep" and kind == "send":
                checks[ZR["waits"]] = not any(o.kind == "top_up" and o.sweep == body["id"] and o.state in OPEN for o in self.withdrawals.values())
        elif kind == "cancel":
            checks["an authorized cancel pays no one: amount 0, its destination a house address of the rail (spec 1m section 2)"] = (
                body["amount"] == "0" and (w.rail, body["destination"], asset_of(w.rail)) in self.house_addresses
            )
        else:
            checks["an authorized send or bump pays the withdrawal's amount to its address, active owner inventory at this position (spec 1m section 2)"] = (
                int(body["amount"]) == w.amount and body["destination"] == w.to and self.active_wallet(w.rail, w.to)
            )
        if w.authorized and shaped:
            live = [w.authorized[n] for n in sorted(self.live_attempts(w))]
            if bitcoin:
                mine = {(o["txid"], o["vout"]) for o in body["inputs_or_nonce"]}
                conflicts = all(isinstance(t["inputs_or_nonce"], list) and mine & {(o["txid"], o["vout"]) for o in t["inputs_or_nonce"]} for t in w.authorized.values())
            elif kind == "send":
                conflicts = not live and all(t["inputs_or_nonce"] != body["inputs_or_nonce"] for t in w.authorized.values())
            else:
                conflicts = any(t["inputs_or_nonce"] == body["inputs_or_nonce"] for t in live)
            checks["an authorized attempt conflicts with every live earlier attempt: on Bitcoin it shares an outpoint with each earlier attempt; on Ethereum a bump or cancel takes a live nonce, and a send comes only when no attempt is live, at a new nonce (spec 1m section 2)"] = conflicts
            if zr and not bitcoin and w.executions:
                checks[ZR["exec"]] = canonical(body["inputs_or_nonce"]) not in {canonical(w.authorized[e["attempt"]]["inputs_or_nonce"]) for e in w.executions if e["live"]}
        self.fenced(checks, body["fence"])
        if shaped and (bitcoin or any(network_of(r) == network for r, _, _ in self.house_addresses)):
            mine = {canonical(o) for o in body["inputs_or_nonce"]} if bitcoin else {canonical(body["inputs_or_nonce"])}
            sender = None if bitcoin else self.sender_of(w)
            taken, revived = set(), set()
            for other in self.withdrawals.values():
                if bitcoin:
                    same_scope = other.rail == w.rail
                elif zr:
                    same_scope = network_of(other.rail) == network and is_ethereum(other.rail) and self.sender_of(other) == sender
                else:
                    same_scope = network_of(other.rail) == network
                if other is w or not same_scope:
                    continue
                again = self.kills(other, False) - self.kills(other, True) if zr and not bitcoin else set()
                for n in self.reserved_attempts(other):
                    held = other.authorized[n]["inputs_or_nonce"]
                    held = {canonical(o) for o in held} if isinstance(held, list) else {canonical(held)}
                    if held & again:
                        revived |= held
                    else:
                        taken |= held
            if zr and not bitcoin:
                checks[ZR["per_sender"]] = not (mine & taken)
                checks[ZR["revived"]] = not (mine & revived)
                if kind == "send":
                    checks[ZR["above"]] = body["inputs_or_nonce"] > max(self.consumed(network, sender), default=-1)
            else:
                checks["an authorized attempt reserves no outpoint or nonce that a live or reserved attempt of another withdrawal on the network from the same sender holds (spec 1m section 4, nonces)"] = not (mine & taken)
        w.authorized[attempt] = body
        if gen is not None and gen.mainnet and is_str(record.get("time"), TIME):
            w.auth_time[attempt] = w.auth_high[attempt] = instant(record["time"])
            self.aging[body["id"]] = w

    def on_attempt_resolved(self, checks, record, body, account, gen):
        self.fresh(checks, body["nonce"])
        self.key(checks, "attempt_resolved", (body["id"], body["attempt"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        attempt = body["attempt"]
        a = w.attempts.get(attempt)
        if w.state == "ambiguous":
            self.resolve_ambiguous(checks, record, body, account, w, attempt, a, gen)
            return
        if gen.gas:
            checks["a Bitcoin withdrawal is resolved only while it is ambiguous; any other resolution names an operation on an Ethereum rail (plan 1zo; plan 1zr check 8)"] = is_ethereum(w.rail)
            checks[ZR["one_live"]] = not w.booked(attempt)
            if "gas" in body:
                self.gas_check(checks, a, body["gas"], int(body["network_fee"]))
        else:
            checks["only a USDT/ethereum send is resolved: an uncertain send is a status-1 receipt with odd evidence (spec 1m section 4)"] = w.rail == "USDT/ethereum"
        ok = w.state in ("sending", "in_flight") and a is not None and a["kind"] in ("send", "bump")
        checks["attempt_resolved names a prepared send or bump of a withdrawal still sending or in flight (spec 1m section 4)"] = ok
        terms = w.authorized.get(attempt)
        live = self.live_attempts(w)
        checks["the resolved attempt is live and every other live attempt of the withdrawal has its nonce, so a final receipt of it makes them all dead (spec 1m section 4)"] = (
            terms is not None and attempt in live and all(w.authorized[n]["inputs_or_nonce"] == terms["inputs_or_nonce"] for n in live)
        )
        checks["an attempt is resolved only while its rail is paused (spec 1m sections 4 and 5)"] = "paused" in self.flags_of(w.rail)
        checks["no second resolution while one of the attempt is live (spec 1m section 4)"] = not w.live(w.resolutions, attempt=attempt)
        checks["no resolution of an attempt a live paid-twice record names"] = not w.live(w.paid_twice, attempt=attempt)
        checks["a resolution's occurrence is one past its attempt's last completion, paid-twice or resolution (spec 1m section 4)"] = body["occurrence"] == max(w.occurrences(attempt), default=0) + 1
        if not ok:
            return
        fee = int(body["network_fee"]) if gen.gas and "gas" in body else a["network_fee"]
        entry = {"attempt": attempt, "occurrence": body["occurrence"], "live": True, "network_fee": fee, "outcome": body["outcome"], "before": w.state, "touched": w.touched, "started_at": record["seq"], "ended_at": None, "block": body["block"]}
        w.resolutions.append(entry)
        if w.house:
            self.move_rule = ZR["principal"]
        if body["outcome"] == "paid":
            entry["after"] = "completed"
            w.completions.append(entry)
            w.state = "completed"
            if not w.house:
                total = w.amount + w.fee
                self.move(account, asset_of(w.rail), held=-total)
                self.fees[asset_of(w.rail)] += w.fee
            self.settle(checks, w, account, 1, self.principal(w), fee)
        else:
            entry["after"] = "in_flight"
            w.state = "in_flight"
            self.settle(checks, w, account, 1, 0, fee)


def custody_checks(j, record, gen):
    kind, body, account = record["kind"], record["body"], record["account"]
    checks = {}
    if kind in PILOT_KINDS:
        checks[f"{kind} exists only in a mainnet journal or a rehearsal journal (spec 1m; plan 1zr section 3)"] = gen.mainnet
        if not gen.mainnet:
            return checks, False
    if kind in SWITCH_TAGS:
        checks[ZT["test"]] = gen.mainnet
        if not gen.mainnet:
            return checks, False
    if kind in ZR_KINDS:
        checks[ZR["test"]] = gen.zr
        if not gen.zr:
            return checks, False
        checks[ZR["stage"]] = gen.gas
        if not gen.gas:
            return checks, False
    resolved = j.replay.withdrawals.get(body.get("id")) if kind == "attempt_resolved" and isinstance(body, dict) and is_int(body.get("id"), 1, LIMIT) else None
    bitcoin_resolution = resolved is not None and not is_ethereum(resolved.rail)
    if gen.zr and kind in ZR_SCHEMAS and (gen.gas or kind not in GAS_KINDS) and not bitcoin_resolution:
        schema = ZR_SCHEMAS[kind]
    else:
        schema = MAINNET_SCHEMAS.get(kind, SCHEMAS[kind]) if gen.mainnet else SCHEMAS[kind]
    fields_ok = isinstance(body, dict) and set(body) == set(schema)
    checks[f"{kind} has exactly its fields (record format 2, section 4)"] = fields_ok
    if not fields_ok:
        return checks, False
    typed = True
    for field, ok in schema.items():
        good = bool(ok(body[field]))
        checks[f"{kind}.{field} has its type and grammar"] = good
        typed = typed and good
    if not typed:
        return checks, False
    rail = body.get("rail")
    if rail is not None:
        checks[f"{kind}.rail is one of the generation's rails (section 4)"] = rail in gen.rails
        if rail not in gen.rails:
            return checks, False
    if "identity" in body:
        problems = identity_problems(body["identity"], rail)
        checks[f"{kind}.identity's network is its rail's ({'; '.join(problems) or 'ok'})"] = not problems
    if kind in NULL_ACCOUNT:
        checks[f"{kind}'s account is null"] = account is None
    elif kind in HOUSE_ACCOUNT:
        checks[f"{kind}'s account is the house of its asset (section 3)"] = account == ledger_id("01", body["asset"])
    elif kind == "deposit_suspense":
        checks["deposit_suspense's account is the suspense of its asset (section 3)"] = account == ledger_id("02", body["asset"])
    elif kind == "deposit_removed":
        checks["deposit_removed's account is a user, a ledger or null"] = account is None or isinstance(account, str)
    elif kind in ("sweep_requested", "top_up_requested"):
        asset = "USDT" if kind == "sweep_requested" else "ETH"
        checks[f"{kind}'s account is the {asset} house (plan 1zr section 4)"] = account == ledger_id("01", asset)
        checks[ZR["rail"]] = asset_of(rail) == asset and is_ethereum(rail)
    elif gen.gas and kind in ATTEMPT_KINDS:
        checks[f"{kind}'s account is a user, or the house of a house operation (plan 1zr section 4)"] = isinstance(account, str) and LEDGERS.get(account, ("01",))[0] == "01"
    elif gen.zr and kind in ATTEMPT_KINDS and account in LEDGERS:
        checks[ZR["stage"]] = False
    else:
        checks[f"{kind}'s account is a user, not a ledger"] = isinstance(account, str) and account not in LEDGERS
    if kind in ("house_address", "house_funded"):
        checks[f"{kind}.asset is its rail's asset"] = body["asset"] == asset_of(rail)
    if kind in ("deposit_address", "withdrawal_requested"):
        checks[f"{kind} is on a user asset's rail, not a gas asset's"] = asset_of(rail) in USER_ASSETS
    if kind in ("deposit_credited", "house_funded"):
        checks[f"{kind}'s token is its rail's token"] = body["identity"]["token"] == gen.rails[rail]["token"]
    if kind == "deposit_suspense":
        token = body["identity"]["token"]
        if body["reason"] == "wrong_asset":
            others = [r for r in gen.rails.values() if network_of(r["rail"]) == network_of(rail) and r["rail"] != rail and r["token"] == token]
            checks["a wrong_asset entry's token is another rail's on the network, and its asset that rail's"] = len(others) == 1 and body["asset"] == asset_of(others[0]["rail"])
        else:
            checks["deposit_suspense's token is its rail's token and its asset the rail's"] = token == gen.rails[rail]["token"] and body["asset"] == asset_of(rail)
    if kind == "deposit_quarantined":
        token = body["identity"]["token"]
        own = token == gen.rails[rail]["token"] and body["asset"] == asset_of(rail)
        others = [r for r in gen.rails.values() if network_of(r["rail"]) == network_of(rail) and r["rail"] != rail and r["token"] == token]
        wrong = len(others) == 1 and body["asset"] == asset_of(others[0]["rail"])
        checks["a quarantine's token is its rail's and its asset the rail's, or another rail's token on the network and that rail's asset (section 4)"] = own or wrong
    if kind == "foreign_received":
        token = body["identity"]["token"]
        checks["a foreign entry's token is none of the network's rails'"] = all(r["token"] != token for r in gen.rails.values() if network_of(r["rail"]) == network_of(rail))
    if kind == "withdrawal_broadcast":
        checks["a broadcast reason is text only with refused"] = (body["reason"] is None) or body["result"] == "refused"
    if gen.mainnet and kind in ("deposit_address", "house_address", "owner_wallet_added", "owner_wallet_removed", "owner_wallet_confirmed"):
        checks["an address on a mainnet rail is canonical: in lower case, a bech32 P2WPKH or bech32m P2TR address with its network's part (bc on bitcoin, tb on bitcoin-testnet4, bcrt on bitcoin-regtest), or 0x and 40 lower-case hex other than the zero address and the journal's token contracts (spec 1m section 2, plan 1zs slice 15 part 2b rules 2 and 5)"] = canonical_address(rail, body["address"], gen.tokens)
    if gen.zr and kind in ("sweep_requested", "top_up_requested"):
        target = body["source"] if kind == "sweep_requested" else body["destination"]
        checks[f"{kind}'s address is canonical (plan 1zr section 4)"] = canonical_address(rail, target, gen.tokens)
    if kind in ("owner_wallet_added", "owner_wallet_removed", "owner_wallet_confirmed"):
        checks["an owner wallet is on a user asset's rail (spec 1m section 2)"] = asset_of(rail) in USER_ASSETS
    if kind == "owner_wallet_added":
        checks["an owner wallet's evidence is its address's signed message: canonical base64 of one consensus-encoded witness stack of at least one item (BIP-322 simple) for Bitcoin, 0x and 130 lower-case hex (EIP-191) for Ethereum (spec 1m section 2)"] = is_wallet_proof(rail, body["evidence"])
    if gen.mainnet and kind in ("deposit_credited", "deposit_suspense") and is_ethereum(rail):
        checks["an Ethereum deposit's origin is its one Transfer log's from, an address, never null (spec 1m section 2)"] = len(body["origin"]) == 1 and body["origin"][0] is not None
    if kind in SWITCH_TAGS:
        checks[ZT["scope"]] = body[SWITCH_SCOPE[kind]] == SCOPE_TAKEN[SWITCH_SCOPE[kind]]
        sigs = body["operators"]
        keys = [s["operator"] for s in sigs]
        checks[ZT["stop"]] = (body["stop"] is None) == body["on"]
        checks[ZT["signers"]] = (len(keys) == 1 and keys[0] in gen.operators) if body["on"] else keys == gen.operators
        unsigned = {k: v for k, v in body.items() if k != "operators"}
        message = SWITCH_TAGS[kind] + (gen.launch_hash or "").encode() + record["gen"].encode() + canonical(unsigned).encode()
        checks[ZT["verifies"]] = all(ed25519_rfc8032.verify(bytes.fromhex(s["operator"]), message, bytes.fromhex(s["signature"])) for s in sigs)
    if kind in ("house_adjusted", "limits_changed") or kind in PILOT_TAGS or (gen.mainnet and kind == "house_address") or (gen.zr and kind == "deposit_address"):
        sigs = body["operators"]
        if kind == "rail_paused":
            checks["a rail_paused by an operator carries that operator's one signature, and one by the service none (spec 1m section 5)"] = (len(sigs) == 1) == (body["cause"] == "operator")
            checks["a rail_paused's signer is one of the generation's operator keys (spec 1m section 5)"] = all(s["operator"] in gen.operators for s in sigs)
        else:
            checks["both of the generation's operator keys sign"] = sorted(s["operator"] for s in sigs) == gen.operators
        unsigned = {k: v for k, v in body.items() if k != "operators"}
        if gen.mainnet:
            seat = account.encode() if kind == "deposit_address" and isinstance(account, str) else b""
            message = dict(MAINNET_TAGS, **ZR_TAGS)[kind] + (gen.launch_hash or "").encode() + record["gen"].encode() + seat + canonical(unsigned).encode()
        else:
            tag = b"fbx-limits-changed-v1" if kind == "limits_changed" else b"fbx-house-adjusted-v1"
            message = tag + canonical(unsigned).encode()
        checks[f"each {kind} signature verifies against its operator key (Ed25519, RFC 8032)"] = all(
            ed25519_rfc8032.verify(bytes.fromhex(s["operator"]), message, bytes.fromhex(s["signature"])) for s in sigs
        )
        if kind == "deposit_address":
            checks[ZR["signed"]] = (
                sorted(s["operator"] for s in sigs) == gen.operators and body["nonce"] not in j.replay.nonces
                and all(ed25519_rfc8032.verify(bytes.fromhex(s["operator"]), message, bytes.fromhex(s["signature"])) for s in sigs)
            )
    if kind == "house_adjusted":
        amount = signed_value(body["amount"])
        checks["loss is negative, gain positive, seed only without rails"] = (
            (body["reason"] == "loss" and amount < 0) or (body["reason"] == "gain" and amount > 0) or (body["reason"] == "seed" and amount > 0 and not gen.rails)
        )
    if kind == "segment_confirmed":
        key_gen, first = body["segment"].split("/")
        first, last = int(first), body["last"]
        in_range = [j.active(key_gen, s) for s in range(first, last["seq"] + 1)]
        checks["the segment's last is in the key's generation, a format-2 one"] = last["gen"] == key_gen and key_gen in j.generations and j.generations[key_gen].fmt == 2
        checks["the range runs from the key's first record to last, every record of it on the active chain and before the confirmation"] = (
            first <= last["seq"] < record["seq"] and all(r is not None for r in in_range)
        )
        checks["the range holds an outcome"] = any(r is not None and r["kind"] == "outcome" for r in in_range)
        previous = j.confirmed_last
        checks["the key's first record is past the previous confirmation's last"] = previous is None or first > previous
        pending = [s for g, s in j.active_outcomes() if previous is None or s > previous]
        checks["the oldest unconfirmed outcome of a format-2 generation is in this segment"] = not pending or first <= pending[0] <= last["seq"]
        j.confirmed_last = last["seq"]
    return checks, True


LEDGER_KINDS = HOUSE_ACCOUNT | {"deposit_suspense", "deposit_removed", "balance"}


def key_checks(record, replay, fmt):
    kind, body, account = record["kind"], record["body"], record["account"]
    checks = {f"{kind} exists only in format 2": fmt == 2}
    fields = {"key_id"} | ({"permissions", "ip_ranges"} if kind != "key_revoked" else set()) | ({"operation_id"} if kind == "key_created" else set())
    checks[f"{kind} has exactly its fields"] = set(body) == fields
    if set(body) != fields:
        return checks
    def hex_id(v):
        return isinstance(v, str) and re.fullmatch(r"[0-9a-f]{32}", v) is not None
    checks["a key record names a user account"] = hex_id(account) and account not in LEDGERS
    for field in fields:
        v = body[field]
        if field in ("key_id", "operation_id"):
            valid = hex_id(v)
        elif field == "permissions":
            valid = isinstance(v, list) and all(isinstance(x, str) for x in v) and v in (["read"], ["read", "trade"], ["read", "withdraw"], ["read", "trade", "withdraw"])
        else:
            valid = isinstance(v, list) and all(isinstance(x, str) for x in v)
            if valid:
                try:
                    valid = all(str(ipaddress.ip_network(x, strict=True)) == x for x in v) and v == sorted(set(v))
                except ValueError:
                    valid = False
        checks[f"{kind}.{field} has its type and grammar"] = valid
    if not all(checks.values()):
        return checks
    if kind != "key_revoked":
        checks["withdraw permission requires an IP range"] = "withdraw" not in body["permissions"] or bool(body["ip_ranges"])
    key = body["key_id"]
    prior = replay.production_keys.get(key)
    if kind == "key_created":
        op = (account, body["operation_id"])
        checks["a key id is created once"] = prior is None
        checks["a creation operation id is used once per account; reuse conflicts"] = op not in replay.creation_ops
        if all(checks.values()):
            replay.creation_ops.add(op)
            replay.production_keys[key] = (account, body["permissions"], body["ip_ranges"], "created")
    else:
        checks["a key change names an existing key owned by the account"] = prior is not None and prior[0] == account
        checks["a revoked key cannot change scopes or be revoked again"] = prior is not None and prior[3] == "created"
        if all(checks.values()):
            replay.production_keys[key] = (account, body.get("permissions", prior[1]), body.get("ip_ranges", prior[2]), "revoked" if kind == "key_revoked" else "created")
    return checks


def account_opened_checks(record, fmt):
    account = record["account"]
    return {
        "an account opened under format 2 never starts with ff, the ledgers' prefix (section 3); a format-1 account's random id may": (
            isinstance(account, str) and (fmt != 2 or not account.startswith("ff"))
        ),
    }


def balance_checks(record, fmt):
    body, account = record["body"], record["account"]
    checks = {}
    if fmt == 1:
        checks["a balance names its asset by id and its book or null (sections 3 and 6)"] = body["asset"] in ("BTC", "USDT") and body["book"] in (None, "BTC-USDT")
        if body["asset"] == "BTC":
            checks["a BTC balance is whole lots of 10,000 satoshis"] = all(int(body[k]) % 10000 == 0 for k in ("available", "reserved"))
        return checks, True
    fields = isinstance(body, dict) and set(body) == {"asset", "available", "book", "held", "reserved"}
    checks["a format-2 balance has asset, available, book, held and reserved (record format 2, section 2)"] = fields
    if not fields:
        return checks, False
    typed = is_signed(body["available"]) and is_decimal(body["held"]) and is_decimal(body["reserved"]) and body["asset"] in ASSET_IDS and body["book"] in (None, "BTC-USDT")
    checks["available is a signed decimal string, held and reserved decimal strings, the asset format 2's and the book the one book or null"] = typed
    if not typed:
        return checks, False
    if body["asset"] == "BTC":
        checks["a BTC reserve is whole lots of 10,000 satoshis (format 2 lifts the rule for available and held only)"] = int(body["reserved"]) % 10000 == 0
    if account in LEDGERS:
        checks["a ledger balance is of its id's asset (section 3)"] = LEDGERS[account][1] == body["asset"]
        checks["a ledger balance has no book, nothing held or reserved"] = body["book"] is None and body["held"] == "0" and body["reserved"] == "0"
    else:
        checks["a user balance names a user asset, not a gas asset"] = body["asset"] in USER_ASSETS
    return checks, True


class Journal:
    def __init__(self, name, stage="final"):
        self.name = name
        self.stage = stage
        self.legacy = stage == "S1"
        self.hashes = {}
        self.records = {}
        self.orphaned = set()
        self.generations = {}
        self.launches = {}
        self.launch_hash = None
        self.confirmed_last = None
        self.tail = None
        self.replay = Replay()
        self.states = {}
        self.snapshot_encoding = 0

    def active(self, gen, seq):
        record = self.records.get((gen, seq))
        return None if record is None or (gen, seq) in self.orphaned else record

    def active_outcomes(self):
        return sorted(
            ((g, s) for (g, s), r in self.records.items()
             if r["kind"] == "outcome" and (g, s) not in self.orphaned and g in self.generations and self.generations[g].fmt == 2),
            key=lambda p: p[1],
        )


def upgrade_checks(j, record, body, fmt):
    checks = {}
    fields = isinstance(body, dict) and set(body) - {"faucet_assets"} == {"assets", "baseline", "fees", "from_format", "limits", "markets", "operators", "parent_gen", "parent_hash", "parent_seq", "rails", "rule_version"}
    checks["format_upgrade has exactly its fields (record format 2, section 4)"] = fields
    if not fields:
        return checks
    parent = j.generations.get(body["parent_gen"]) if isinstance(body["parent_gen"], str) else None
    checks[f"format_upgrade's {FAUCET_LISTED}"] = faucet_list_ok(body)
    checks["format_upgrade's account is null"] = record["account"] is None
    checks["format_upgrade is a format-2 record"] = fmt == 2
    checks["format_upgrade is refused while a format-1 account holds one of the twelve ledger ids (section 3)"] = not (j.replay.users_1 & LEDGERS.keys())
    checks["format_upgrade's from_format, parent_seq and rule_version are integers"] = all(type(body[k]) is int for k in ("from_format", "parent_seq", "rule_version"))
    checks["format_upgrade chains from the tail of its parent"] = (
        record["prev"] == body["parent_hash"] == j.hashes.get((body["parent_gen"], body["parent_seq"])) and (body["parent_gen"], body["parent_seq"]) == j.tail
    )
    checks["format_upgrade continues its parent's numbers"] = type(body["parent_seq"]) is int and record["seq"] == body["parent_seq"] + 1
    checks["from_format is its parent's format and below its own"] = parent is not None and type(body["from_format"]) is int and body["from_format"] == parent.fmt and body["from_format"] < record["fmt"]
    checks["format_upgrade lists format 2's four assets and rule version 2 (section 9)"] = body["assets"] == ASSETS_2 and type(body["rule_version"]) is int and body["rule_version"] == 2
    problems = rails_problems(body["rails"])
    checks[f"format_upgrade's rails are format 2's ({'; '.join(problems) or 'ok'})"] = not problems
    checks["a format_upgrade never moves a journal to mainnet rails: a mainnet journal is born at format 2 (spec 1m section 1)"] = not (
        isinstance(body["rails"], list) and any(isinstance(r, dict) and r.get("rail") in MAINNET_RAILS for r in body["rails"])
    )
    checks["format_upgrade carries two operator keys, 64 hex, sorted, distinct"] = is_operator_keys(body["operators"])
    checks["each of format_upgrade's operator keys is an Ed25519 point's canonical encoding (RFC 8032)"] = is_operator_keys(body["operators"]) and all(is_point(k) for k in body["operators"])
    checks[ZS["four"]] = not five_keys(body["limits"])
    if limits_check(checks, body["limits"], body["rails"] if isinstance(body["rails"], list) else []):
        j.replay.limits = limits_of(body["limits"])
    if markets_check(checks, body["markets"]):
        j.replay.markets_next = body["markets"]
    gas = {"ETH", "TRX"}
    grammar = all(
        isinstance(body[m], dict) and sorted(body[m]) == ASSET_IDS and all(is_decimal(body[m][a]) for a in ASSET_IDS)
        and all(body[m][a] == "0" for a in (gas if m == "baseline" else gas | {"BTC"}))
        for m in ("baseline", "fees")
    )
    checks["format_upgrade's baseline and fees hold the four assets, as section 4's amounts, gas assets 0 and fees only USDT (section 4, amended 2026-11-13)"] = grammar
    if grammar:
        checks["format_upgrade's baseline is U + F of each asset at its parent (section 4)"] = all(int(body["baseline"][a]) == j.replay.base[a] for a in ASSET_IDS)
        checks["format_upgrade's fees is F of each asset at its parent (section 3)"] = all(int(body["fees"][a]) == j.replay.fees[a] for a in ASSET_IDS)
    return checks


def journal_checks(j, record, item):
    checks = {
        "canonical form": canonical(record) == item["line"],
        "hash": hashlib.sha256(item["line"].encode()).hexdigest() == item["hash"],
        "integers within 2^53": all(abs(n) <= LIMIT for n in numbers(record)),
        "fields": set(record) == {"account", "body", "fmt", "gen", "kind", "prev", "seq", "time"},
        "record format 1 or 2": type(record.get("fmt")) is int and record.get("fmt") in (1, 2),
        "the record's time has the record grammar": is_str(record.get("time"), TIME),
    }
    if not checks["fields"] or not isinstance(record["body"], dict) or not checks["record format 1 or 2"]:
        return checks
    kind, body = record["kind"], record["body"]
    gen = j.generations.get(record["gen"])
    if kind in ("launch", "format_upgrade", "region_loss_recovery"):
        if kind == "region_loss_recovery":
            parent = j.generations.get(body.get("parent_gen"))
            gen = Generation(record["fmt"], list(parent.rails.values()) if parent else [], parent.operators if parent else [], parent.launch_hash if parent else None, parent.faucet if parent else None, parent.pilot_rules if parent else None, j.stage, parent.profile if parent else False)
            checks["a recovery keeps its parent's format (record format 2, section 1)"] = parent is not None and parent.fmt == record["fmt"]
            checks["a recovery's parent is on the active chain"] = j.active(body.get("parent_gen"), body.get("parent_seq")) is not None
            for (g, s) in list(j.records):
                if isinstance(body.get("parent_seq"), int) and s > body["parent_seq"]:
                    j.orphaned.add((g, s))
            restored = j.states.get((body.get("parent_gen"), body.get("parent_seq")))
            if restored is not None:
                j.replay = copy.deepcopy(restored[0])
                j.confirmed_last = restored[1]
                j.snapshot_encoding = restored[2]
        else:
            if kind == "launch":
                j.launch_hash = item["hash"]
            gen = Generation(record["fmt"], body.get("rails"), body.get("operators"), j.launch_hash, body.get("faucet_assets") if faucet_list_ok(body) else None, body.get("pilot_rules") if kind == "launch" else None, j.stage, kind == "launch" and body.get("certification_profile") is True)
        checks["a generation starts once"] = record["gen"] not in j.generations
        j.generations.setdefault(record["gen"], gen)
    if gen is None:
        checks["the record belongs to a generation the journal started"] = False
        return checks
    checks["the record's fmt is its generation's first record's (record format 2, section 1)"] = record["fmt"] == gen.fmt
    fmt = gen.fmt
    r = j.replay
    r.chain = j.active
    ticks = fmt == 2 and gen.mainnet and is_str(record.get("time"), TIME)
    if ticks and kind in PRE_TICK_KINDS:
        r.tick(record["time"])
        r.advance_time(record)
    if gen.mainnet and kind == "faucet_credit":
        checks["no faucet_credit in a mainnet journal (spec 1m section 1)"] = False
    if fmt == 1:
        r.format_1(record)
    if kind == "format_upgrade":
        r.upgrade(checks, j.tail[1] if j.tail else 0)
    elif fmt == 2 and kind != "balance":
        r.finish(checks, j.tail[1] if j.tail else 0)
    if kind == "launch":
        if fmt == 1:
            checks["the launch lists format 1's assets (record format 1, section 3)"] = body == {"assets": ASSETS_1, "rule_version": 1}
            r.version = 1
        else:
            optional = {"faucet_assets"} if j.legacy else {"faucet_assets", "pilot_rules", "certification_profile"}
            checks["a format-2 launch has assets, limits, markets, operators, rails and rule_version (record format 2, sections 2 and 9)"] = set(body) - optional == {"assets", "limits", "markets", "operators", "rails", "rule_version"}
            if "pilot_rules" in body and not j.legacy:
                checks[ZR["launch"]] = body["pilot_rules"] is True and rehearsal_rails(body.get("rails"))
            if gen.rehearsal:
                checks[ZR["faucet"]] = "faucet_assets" not in body
            if "certification_profile" in body:
                checks[ZT["profile_launch"]] = body["certification_profile"] is True and gen.mainnet
            checks[f"a format-2 launch's {FAUCET_LISTED}"] = faucet_list_ok(body)
            checks["a format-2 launch lists format 2's four assets and rule version 2 (section 9)"] = body.get("assets") == ASSETS_2 and type(body.get("rule_version")) is int and body.get("rule_version") == 2
            r.version = 2
            if markets_check(checks, body.get("markets")):
                r.markets = body["markets"]
            problems = rails_problems(body.get("rails"))
            checks[f"a format-2 launch's rails are format 2's ({'; '.join(problems) or 'ok'})"] = not problems
            mainnet_rails_check(checks, body.get("rails"))
            if gen.mainnet:
                pilot_caps_check(checks, body.get("limits"), gen, launch=True)
            else:
                checks[ZS["four"]] = not five_keys(body.get("limits"))
            checks["a format-2 launch carries two operator keys, 64 hex, sorted, distinct"] = is_operator_keys(body.get("operators"))
            checks["each of a format-2 launch's operator keys is an Ed25519 point's canonical encoding (RFC 8032)"] = is_operator_keys(body.get("operators")) and all(is_point(k) for k in body["operators"])
            if limits_check(checks, body.get("limits"), body.get("rails") if isinstance(body.get("rails"), list) else []):
                r.limits = limits_of(body["limits"])
    if kind == "format_upgrade":
        checks.update(upgrade_checks(j, record, body, fmt))
    if kind == "book_listed":
        checks["the listing has exactly section 5's values, with its launch's rule version (section 9)"] = body == dict(LISTING, rule_version=2 if fmt == 2 else 1)
        checks["the listing comes right after the launch"] = record["seq"] == 2 and j.launches.get(record["gen"]) == 1
    if kind == "launch":
        j.launches[record["gen"]] = record["seq"]
    if kind == "outcome":
        e = body.get("clock_error_ns")
        checks["an outcome carries its clock's error, 0 to 2^53 - 1 (Records 7)"] = type(e) is int and 0 <= e <= LIMIT
    if kind == "faucet_credit":
        paid = [c for c in FAUCET_CREDITS if gen.faucet is None or c["asset"] in gen.faucet]
        checks["the faucet credits 0.1 BTC in satoshis and 10,000 USDT, or under format 2 exactly the assets its terms' faucet_assets lists (record format 1, section 6; plan 1zb section 16)"] = bool(paid) and body.get("credits") == paid
    if kind == "seal":
        checks["a seal's commitment is one of the published fbx-seal-v3 vectors' C (record format 1, section 7)"] = body.get("commitment") in COMMITMENTS
        checks["a seal names the version of the batch it seals: the one open since the seal before, 1 until the first seal after an upgrade (section 9)"] = body.get("rule_version") == r.version
        if fmt == 2:
            r.version = 2
            if r.markets_next is not None:
                r.markets, r.markets_next = r.markets_next, None
    if kind in BOOK_KINDS:
        checks["a record about the book names it (record format 1, section 4)"] = body.get("book") == "BTC-USDT"
    if kind == "seal_skipped":
        reason = body.get("reason")
        checks[ZT["skip"]] = reason in SKIP_REASONS or (reason == "market_halted" and fmt == 2 and gen.mainnet and "market_halt" in r.switches)
    if kind in ("order_rejected", "request_refused") and body.get("reason") == "frozen":
        checks["the reject name frozen exists only in format 2 (record format 2, section 2)"] = fmt == 2
    if kind in ("order_rejected", "request_refused") and body.get("reason") in ("price_range", "value_too_large"):
        checks["the reject names price_range and value_too_large exist only in a version-2 batch (section 9)"] = fmt == 2 and r.version == 2
    if kind == "account_opened":
        checks.update(account_opened_checks(record, fmt))
    if fmt == 2 and record["account"] in LEDGERS and kind not in LEDGER_KINDS and not (gen.gas and kind in ZR_KINDS | ATTEMPT_KINDS):
        checks["a record names a ledger id only in a ledger's own kinds and balances (section 3)"] = False
    if kind in NO_BOOK and kind != "market_halt":
        checks["a record about no book has no book field"] = "book" not in body
    replayable = True
    if kind == "balance":
        more, replayable = balance_checks(record, fmt)
        checks.update(more)
        if fmt == 2 and replayable:
            r.balance(checks, record)
    if kind in KEY_KINDS:
        checks.update(key_checks(record, r, fmt))
    if kind in CUSTODY_KINDS:
        checks[f"{kind} exists only in format 2"] = fmt == 2
        if kind != "format_upgrade" and fmt == 2:
            more, replayable = custody_checks(j, record, gen)
            checks.update(more)
    if kind == "snapshot":
        allowed = (4, 5) if fmt == 2 else (1, 2, 3)
        encoding = body.get("format")
        checks["a snapshot names its format's encoding (3 or below under format 1, 4 or 5 under format 2) and covers the record before it, and is never older than one the chain holds (record format 2, section 6)"] = (
            encoding in allowed
            and (body.get("covers_gen"), body.get("covers_seq")) == (record["gen"], record["seq"] - 1)
            and not (fmt == 2 and encoding == 4 and j.snapshot_encoding == 5)
        )
        if fmt == 2 and encoding == 5:
            j.snapshot_encoding = 5
    if fmt == 2 and kind != "balance" and replayable:
        r.record(checks, record, gen)
    if ticks:
        r.tick(record["time"])
        r.advance_time(record)
    if kind == "region_loss_recovery":
        checks["recovery chains from its parent"] = record["prev"] == body.get("parent_hash") == j.hashes.get((body.get("parent_gen"), body.get("parent_seq")))
        checks["recovery continues the parent's numbers"] = isinstance(body.get("parent_seq"), int) and record["seq"] == body["parent_seq"] + 1
    elif kind == "format_upgrade":
        pass
    elif record["seq"] > 1:
        checks["chains from the record before"] = record["prev"] == j.hashes.get((record["gen"], record["seq"] - 1))
    else:
        checks["launch has a zero prev"] = record["prev"] == "0" * 64
    return checks


def run(journal, items):
    fails = 0
    for i, item in enumerate(items):
        record = json.loads(item["line"])
        checks = journal_checks(journal, record, item)
        journal.hashes[(record.get("gen"), record.get("seq"))] = item["hash"]
        journal.records[(record.get("gen"), record.get("seq"))] = record
        journal.tail = (record.get("gen"), record.get("seq"))
        journal.replay.chain = None
        journal.states[journal.tail] = (copy.deepcopy(journal.replay), journal.confirmed_last, journal.snapshot_encoding)
        for name, ok in checks.items():
            fails += not ok
            print(f"{'PASS' if ok else 'FAIL'} {journal.name} line {i + 1} ({record.get('kind')}): {name}")
    if journal.generations and any(g.fmt == 2 for g in journal.generations.values()):
        checks = {}
        journal.replay.finish(checks, journal.tail[1])
        checks["the journal does not end inside a reopening's transaction"] = not journal.replay.expect
        checks[ZS["r1x"]] = journal.replay.r1x_wait is None
        journal.replay.r1x_wait = None
        for name, ok in checks.items():
            fails += not ok
            print(f"{'PASS' if ok else 'FAIL'} {journal.name} end: {name}")
    return fails


def gas_ints(g):
    return None if g is None else {"effective_price": int(g["effective_price"]), "used": int(g["used"])}


def operation_value(wid, w, records, seqs, pos, micros):
    attempts = []
    for n, a in sorted(w.attempts.items()):
        body = next(r["body"] for r in records if r["kind"] == "withdrawal_prepared" and r["body"]["id"] == wid and r["body"]["attempt"] == n)
        attempts.append([n, {"kind": a["kind"], "tx": body["tx"], "txid": a["txid"], "network_fee": a["network_fee"], "change": body["change"], "expiry": None if body["expiry"] is None else micros(body["expiry"]), "sent": a["sent"]}])
    def settled(entries):
        out = []
        for e in entries:
            b = seqs[e["started_at"]]["body"]
            out.append({"attempt": e["attempt"], "occurrence": e["occurrence"], "txid": w.attempts[e["attempt"]]["txid"], "block": b["block"], "network_fee": e["network_fee"], "live": e["live"], "gas": gas_ints(b.get("gas"))})
        return sorted(out, key=lambda x: (x["attempt"], x["occurrence"]))
    def spender(s):
        return {"block": s["block"], "gas": gas_ints(s.get("gas")), "txid": s["txid"]} if is_ethereum(w.rail) else {"block": s["block"], "txid": s["txid"]}
    failures = [{"occurrence": f["occurrence"], "live": f["live"], "proof": [{"attempt": e["attempt"], "spenders": [spender(s) for s in e["spenders"]]} for e in w.failure_proofs[f["occurrence"]]], "network_fee": f["network_fee"]} for f in w.failures]
    resolutions = []
    for e in w.resolutions:
        b = seqs[e["started_at"]]["body"]
        resolutions.append({"attempt": e["attempt"], "occurrence": e["occurrence"], "outcome": e["outcome"], "block": b["block"], "network_fee": e["network_fee"], "before": e["before"], "started_at": pos(e["started_at"]), "ended_at": None if e["ended_at"] is None else pos(e["ended_at"]), "untouched": e["live"] and w.touched == e["touched"], "gas": gas_ints(b.get("gas"))})
    history = [{"attempt": r["body"]["attempt"], "result": r["body"]["result"], "reason": r["body"]["reason"]} for r in records if r["kind"] == "withdrawal_broadcast" and r["body"]["id"] == wid]
    return {
        "attempts": attempts, "broadcasts": history, "completions": settled(w.completions), "paid_twice": settled(w.paid_twice), "failures": failures,
        "newest_broadcast": [[n, values[-1]] for n, values in sorted(w.broadcasts.items())], "resolutions": sorted(resolutions, key=lambda x: (x["attempt"], x["occurrence"])),
    }


def replay_zr(journal, replay, records, seqs, pos, micros, position):
    house, users, executions = [], {}, []
    for wid, w in sorted(replay.withdrawals.items()):
        value = operation_value(wid, w, records, seqs, pos, micros)
        if w.house:
            house.append([wid, {"kind": w.kind, "client_id": w.client_id, "rail": w.rail, "address": w.source if w.kind == "sweep" else w.to, "amount": w.amount, "sweep": w.sweep, "state": w.state, **value}])
        else:
            users[wid] = value
        for e in w.executions:
            b = seqs[e["started_at"]]["body"]
            executions.append([wid, e["attempt"], e["occurrence"], {"txid": b["txid"], "block": b["block"], "gas": gas_ints(b["gas"]), "network_fee": e["network_fee"], "live": e["live"], "state_before": e["before"], "untouched": e["live"] and w.touched == e["touched"]}])
    networks = sorted({network_of(r) for r in journal.generations[position["gen"]].rails if is_ethereum(r)})
    indices = [[n, 1 + sum(1 for _, r in replay.addresses if network_of(r) == n)] for n in networks]
    senders = sorted({(network_of(w.rail), replay.sender_of(w)) for w in replay.withdrawals.values() if is_ethereum(w.rail) and replay.sender_of(w) is not None})
    nonces = [[n, s, max(replay.consumed(n, s))] for n, s in senders if replay.consumed(n, s)]
    return {"house_operations": house, "withdrawals": users, "executions": sorted(executions, key=lambda x: x[:3]), "indices": indices, "sender_nonces": nonces}


def without_gas(op):
    out = {k: v for k, v in op.items() if k not in ("completions", "paid_twice", "resolutions", "failures")}
    for key in ("completions", "paid_twice", "resolutions"):
        out[key] = [{k: v for k, v in e.items() if k != "gas"} for e in op[key]]
    out["failures"] = [dict(f, proof=[dict(e, spenders=[{k: v for k, v in s.items() if k != "gas"} for s in e["spenders"]]) for e in f["proof"]]) for f in op["failures"]]
    return out


def gas_view(ops):
    return {i: ([e.get("gas") for e in op["completions"]], [e.get("gas") for e in op["paid_twice"]], [e.get("gas") for e in op["resolutions"]], [[[s.get("gas") for s in e["spenders"]] for e in f["proof"]] for f in op["failures"]]) for i, op in ops}


def switch_state(replay):
    return {k: None if k not in replay.switches else {"position": replay.switches[k], SWITCH_SCOPE[k]: replay.scopes[k]} for k in SWITCHES}


def snapshot_pilot_checks(journal, state):
    position = state["position"]
    saved = journal.states.get((position["gen"], position["seq"]))
    if saved is None:
        return {"snapshot position exists in replay": False}
    replay = saved[0]
    records = sorted((r for (g, n), r in journal.records.items() if n <= position["seq"] and (g, n) not in journal.orphaned), key=lambda r: r["seq"])
    seqs = {r["seq"]: r for r in records}
    def pos(n):
        return {"gen": seqs[n]["gen"], "seq": n}
    def since_epoch(at):
        return (at - datetime.datetime(1970, 1, 1)) // datetime.timedelta(microseconds=1)
    def micros(t):
        return since_epoch(instant(t))
    wallets = []
    for (rail, addr), w in sorted(replay.wallets.items()):
        events = []
        for r in records:
            b = r["body"]
            if r["kind"] in ("owner_wallet_added", "owner_wallet_removed", "owner_wallet_confirmed") and (b["rail"], b["address"]) == (rail, addr):
                kind = r["kind"].removeprefix("owner_wallet_")
                events.append({"kind": kind, "position": pos(r["seq"]), "recovery": b.get("recovery")})
        wallets.append([rail, addr, {"state": w["state"], "active_at": micros(w["active_at"]), "added_time": micros(w["added"]), "time_high": since_epoch(w["high"]), "recovery": w["recovery"] if w["state"] == "suspended" else None, "events": events}])
    houses = []
    for r in records:
        if r["kind"] == "house_address":
            b = r["body"]
            houses.append([b["rail"], b["address"], b["asset"], pos(r["seq"])])
    flags = [[rail, {flag: flag in replay.flags_of(rail) for flag in ("paused", "closing", "funding_stop")}] for rail in sorted(journal.generations[position["gen"]].rails)]
    auths = []
    resolutions = {}
    broadcasts = {}
    for wid, w in sorted(replay.withdrawals.items()):
        live = replay.live_attempts(w) if w.state not in ("completed", "failed", "cancelled") else set()
        for n, a in sorted(w.authorized.items()):
            entry = next(r for r in records if r["kind"] == "attempt_authorized" and r["body"]["id"] == wid and r["body"]["attempt"] == n)
            auths.append([wid, n, {"kind": a["kind"], "destination": a["destination"], "amount": int(a["amount"]), "inputs_or_nonce": a["inputs_or_nonce"], "fence": a["fence"], "position": pos(entry["seq"]), "time": since_epoch(w.auth_time[n]), "time_high": since_epoch(w.auth_high[n]), "live": n in live}])
        if w.house:
            continue
        res = []
        for e in w.resolutions:
            original = seqs[e["started_at"]]
            res.append({"attempt": e["attempt"], "occurrence": e["occurrence"], "outcome": e["outcome"], "block": original["body"]["block"], "network_fee": e["network_fee"], "before": e["before"], "started_at": pos(e["started_at"]), "ended_at": None if e["ended_at"] is None else pos(e["ended_at"]), "untouched": e["live"] and w.touched == e["touched"]})
        resolutions[wid] = sorted(res, key=lambda x: (x["attempt"], x["occurrence"]))
        history = [{"attempt": r["body"]["attempt"], "result": r["body"]["result"], "reason": r["body"]["reason"]} for r in records if r["kind"] == "withdrawal_broadcast" and r["body"]["id"] == wid]
        broadcasts[wid] = (history, [[n, values[-1]] for n, values in sorted(w.broadcasts.items())])
    origins = []
    for identity, d in sorted(replay.dispositions.items()):
        original = next(r for r in reversed(records) if r["kind"] in DISPOSITIONS and canonical(r["body"]["identity"]) == identity and r["body"]["occurrence"] == d["occurrence"])
        body = original["body"]
        origins.append((identity, d["rail"], d["reason"], body.get("origin"), d["inventory_origin"] if "origin" in body else None))
    last_seal = max((r["seq"] for r in records if r["kind"] == "seal"), default=0)
    opened = sorted(r["account"] for r in records if r["kind"] == "account_opened" and r["seq"] > last_seal)
    p = state["pilot"]
    c = state["custody"]
    withdrawals = dict(c["withdrawals"])
    caps = [[a, int(replay.deposit_day_cap(a))] for a in ("BTC", "USDT") if replay.deposit_day_cap(a) is not None]
    deposit_day = (caps, [[account, asset, {"day": day}, amount] for (account, asset), (day, amount) in sorted(replay.deposit_daily.items()) if amount] if caps else [])
    expected_origins = [(identity, d["rail"], d["reason"], d["origin"], d["inventory_origin"]) for identity, d in c["dispositions"]]
    signed = lambda n: [n < 0, abs(n)]
    ledger_balances = [[a, signed(v[0])] for (a, asset), v in sorted(replay.bal.items()) if a in LEDGERS and LEDGERS[a][0] in ("01", "02") and v[0]]
    held = [[a, asset, v[1]] for (a, asset), v in sorted(replay.bal.items()) if a not in LEDGERS and v[1]]
    debt = [[a, asset, -v[0]] for (a, asset), v in sorted(replay.bal.items()) if a not in LEDGERS and v[0] < 0]
    balances_ok = True
    for account, data in state["book"]["engine"]["accounts"]:
        btc = replay.balance_of(account, "BTC")
        usdt = replay.balance_of(account, "USDT")
        balances_ok &= data["funds"] == {"btc_available": max(btc[0], 0), "btc_reserved": btc[2], "usdt_available": max(usdt[0], 0), "usdt_reserved": usdt[2]}
    withdrawal_values = {}
    for wid, w in replay.withdrawals.items():
        if w.house:
            continue
        request = seqs[wid]["body"]
        attempts = []
        for n, a in sorted(w.attempts.items()):
            body = next(r["body"] for r in records if r["kind"] == "withdrawal_prepared" and r["body"]["id"] == wid and r["body"]["attempt"] == n)
            attempts.append([n, {"kind": a["kind"], "tx": body["tx"], "txid": a["txid"], "network_fee": a["network_fee"], "change": body["change"], "expiry": None if body["expiry"] is None else micros(body["expiry"]), "sent": a["sent"]}])
        withdrawal_values[wid] = {"account": w.account, "rail": w.rail, "to": w.to, "amount": w.amount, "fee": w.fee, "client_id": request["client_id"], "state": w.state, "attempts": attempts}
    withdrawal_ok = set(withdrawal_values) == set(withdrawals) and all(all(withdrawals[k][field] == value for field, value in values.items()) for k, values in withdrawal_values.items())
    ungassed = {k: [{f: v for f, v in r.items() if f != "gas"} for r in w["resolutions"]] for k, w in withdrawals.items()}
    zr = {}
    if "house_operations" in p:
        values = replay_zr(journal, replay, records, seqs, pos, micros, position)
        zr = {
            "snapshot house operations match replay": [[i, without_gas(o)] for i, o in p["house_operations"]] == [[i, without_gas(o)] for i, o in values["house_operations"]],
            "snapshot executions match replay": p["executions"] == values["executions"],
            "snapshot indices match replay": p["indices"] == values["indices"],
            "snapshot sender nonces match replay": p["sender_nonces"] == values["sender_nonces"],
            "snapshot receipt gas matches replay": gas_view(c["withdrawals"] + p["house_operations"]) == gas_view(sorted(values["withdrawals"].items()) + values["house_operations"]),
        }
    return zr | {
        "snapshot position and hash match replay": journal.hashes.get((position["gen"], position["seq"])) == state["hash"],
        "snapshot opened accounts match replay": state["book"]["engine"]["opened_this_batch"] == opened,
        "snapshot launch hash matches replay": p["launch_hash"] == journal.launch_hash,
        "snapshot owner wallets match replay": p["owner_wallets"] == wallets,
        "snapshot enrolment matches replay": p["enrolled"] == sorted([[seat, account] for account, seat in replay.enrolled.items()]),
        "snapshot rail flags match replay": p["rail_flags"] == flags,
        "snapshot house records match replay": p["house_records"] == sorted(houses),
        "snapshot authorizations match replay": p["authorizations"] == auths,
        "snapshot fence matches replay": p["highest_fence"] == (replay.fence or None),
        "snapshot deposit_day and deposit_daily match replay": (p["deposit_day"], p["deposit_daily"]) == deposit_day,
        "snapshot limits match replay": state["limits"] == [[a, *replay.limits[a][:4]] for a in sorted(replay.limits)],
        "snapshot clock_high matches replay": p["clock_high"] == (None if replay.clock_high is None else since_epoch(replay.clock_high)),
        "snapshot kill switches match replay": p.get("kill_switches") == switch_state(replay),
        "snapshot switch nonces match replay": p.get("switch_nonces") == {"stop": sorted(replay.stop_nonces), "resume": sorted(replay.resume_nonces)},
        "snapshot held arrivals match replay": p.get("held") == replay.held,
        "snapshot certification profile matches replay": p.get("certification_profile") == journal.generations[position["gen"]].profile,
        "snapshot resolutions match replay": set(withdrawals) == set(resolutions) and all(ungassed[k] == v for k, v in resolutions.items()),
        "snapshot broadcasts match replay": set(withdrawals) == set(broadcasts) and all((withdrawals[k]["broadcasts"], withdrawals[k]["newest_broadcast"]) == v for k, v in broadcasts.items()),
        "snapshot origins match replay": expected_origins == origins,
        "snapshot ledger, hold and debt balances match replay": (c["ledgers"], c["held"], c["debt"]) == (ledger_balances, held, debt),
        "snapshot book account balances match replay": balances_ok,
        "snapshot withdrawals and prepared attempts match replay": withdrawal_ok,
        "snapshot nonces match replay": c["nonces"] == sorted(replay.nonces),
        "snapshot flow and net match replay": (c["flow"], c["net"]) == ([[a, v] for a, v in sorted(replay.flow.items()) if v], [[a, signed(v)] for a, v in sorted(replay.net.items()) if v]),
    }


def run_doc(doc, names, snapshot_states=(), stage="final", named_states=None):
    fails = 0
    keys = sorted(ed25519_rfc8032.secret_to_public(bytes.fromhex(s)).hex() for s in doc["operator_secrets"])
    for name, journal in zip(names, doc["journals"]):
        records = [json.loads(item["line"]) for item in journal["lines"]]
        starts = [r for r in records if r.get("kind") in ("launch", "format_upgrade") and isinstance(r.get("body"), dict) and r["body"].get("operators") is not None]
        named = starts[0]["body"]["operators"] if starts else None
        ok = named == keys
        fails += not ok
        print(f"{'PASS' if ok else 'FAIL'} {name}: its operator keys are the file's two test keys")
        replayed = Journal(name, stage)
        fails += run(replayed, journal["lines"])
        for label, state in list(snapshot_states) + (named_states or {}).get(name, []):
            checks = snapshot_pilot_checks(replayed, state)
            for check, valid in checks.items():
                fails += not valid
                print(f"{'PASS' if valid else 'FAIL'} {name} snapshot {label}: {check}")
    return fails


def check_format_1(path):
    return run(Journal("format 1"), json.loads(path.read_text()))


def check_format_2(path):
    doc = json.loads(path.read_text())
    return run_doc(doc, [f"journal {n}" for n in range(2, 2 + len(doc["journals"]))])


def check_faucet(path):
    faucet = json.loads(path.read_text())
    return run_doc(faucet, [f"faucet journal {n}" for n in range(1, 1 + len(faucet["journals"]))])


def check_mainnet(path):
    fails = 0
    mainnet = json.loads(path.read_text())
    fixtures = []
    if path == LINES_MAINNET:
        here = Path(__file__).resolve().parent
        for name in ("snapshot_encoding_4_mainnet_early_state.json", "snapshot_encoding_4_mainnet_state.json", "snapshot_encoding_4_mainnet_early_zr_state.json"):
            state = json.loads((here / name).read_text())
            encoded = snapshot_encoding_4.snapshot(state)
            if name == "snapshot_encoding_4_mainnet_state.json":
                lines = (here / "snapshot_encoding_4_mainnet.hex").read_text().splitlines()
                valid = lines == [encoded.hex(), "sha256 " + hashlib.sha256(encoded).hexdigest()]
                print(f"{'PASS' if valid else 'FAIL'} mainnet snapshot fixture: encoded bytes and digest match")
                fails += not valid
            fixtures.append((name, state))
    return fails + run_doc(mainnet, [f"mainnet journal {n}" for n in range(1, 1 + len(mainnet["journals"]))], fixtures, stage=MAINNET_FILE_STAGE)


def check_pilot_eth(path):
    fails = 0
    pilot_eth = json.loads(path.read_text())
    named = {}
    if path == LINES_PILOT_ETH:
        here = Path(__file__).resolve().parent
        name = "snapshot_encoding_4_rehearsal_state.json"
        state = json.loads((here / name).read_text())
        encoded = snapshot_encoding_4.snapshot(state)
        lines = (here / "snapshot_encoding_4_rehearsal.hex").read_text().splitlines()
        valid = lines == [encoded.hex(), "sha256 " + hashlib.sha256(encoded).hexdigest()]
        print(f"{'PASS' if valid else 'FAIL'} rehearsal snapshot fixture: encoded bytes and digest match")
        fails += not valid
        named["pilot-eth journal rehearsal_deposit_day"] = [(name, state)]
        for journal, fixture in (("mainnet_usdt", "house"), ("rehearsal_sepolia", "rehearsal_house")):
            name = f"snapshot_encoding_4_{fixture}_state.json"
            state = json.loads((here / name).read_text())
            encoded = snapshot_encoding_4.snapshot(state)
            lines = (here / f"snapshot_encoding_4_{fixture}.hex").read_text().splitlines()
            valid = lines == [encoded.hex(), "sha256 " + hashlib.sha256(encoded).hexdigest()]
            print(f"{'PASS' if valid else 'FAIL'} {fixture.replace('_', ' ')} snapshot fixture: encoded bytes and digest match")
            fails += not valid
            named[f"pilot-eth journal {journal}"] = [(name, state)]
    return fails + run_doc(pilot_eth, [f"pilot-eth journal {j['name']}" for j in pilot_eth["journals"]], named_states=named)


KILL_SWITCH_FIXTURES = (("kill_switches", "mainnet_switches"), ("kill_switches_rehearsal", "rehearsal_switches"), ("kill_switches_recovered", "mainnet_switches"))


def check_kill_switches(path):
    fails = 0
    doc = json.loads(path.read_text())
    named = {}
    if path == LINES_KILL_SWITCHES:
        here = Path(__file__).resolve().parent
        for fixture, journal in KILL_SWITCH_FIXTURES:
            name = f"snapshot_encoding_4_{fixture}_state.json"
            state = json.loads((here / name).read_text())
            encoded = snapshot_encoding_4.snapshot(state)
            lines = (here / f"snapshot_encoding_4_{fixture}.hex").read_text().splitlines()
            valid = lines == [encoded.hex(), "sha256 " + hashlib.sha256(encoded).hexdigest()]
            print(f"{'PASS' if valid else 'FAIL'} {fixture.replace('_', ' ')} snapshot fixture: encoded bytes and digest match")
            fails += not valid
            named.setdefault(f"kill-switch journal {journal}", []).append((name, state))
    return fails + run_doc(doc, [f"kill-switch journal {j['name']}" for j in doc["journals"]], named_states=named)


LINES_FORMAT_3 = TESTS / "record_lines_format3.json"
LINES_FORMAT_3_SHAPE = TESTS / "record_lines_format3_shape.json"
F3_DEC = re.compile(r"(0|[1-9][0-9]*)")
F3_TIME = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{6}Z")
F3_SERIES = re.compile(r"btc-([0-9]{4})([0-9]{2})([0-9]{2})-([01][0-9]|2[0-3])([0-5][0-9])-([1-9][0-9]{0,12})-c")
F3_HEX32 = re.compile(r"[0-9a-f]{32}")
F3_HEX64 = re.compile(r"[0-9a-f]{64}")
F3_CENTS_MAX = 10**14
F3_TICKS_MAX = 10**11
F3_STRIKE_MAX = 10**12
F3_LOTS_MAX = 8
F3_COVER_SATS = 100_000
F3_ETH_LISTING = {
    "base": "ETH", "book": "ETH-USDT", "collar_bps": 1000, "lot": "100000000000000", "max_lots": 20000, "max_open_per_account": 20,
    "max_price": 10_000_000, "max_value": "10000000000", "min_price": 1, "quote": "USDT", "rule_version": 2, "taker_fee": "4000", "tick": 10000,
}
F3_UPGRADE_KEYS = {"from_format", "parent_gen", "parent_hash", "parent_seq", "settlement_house"}
F3_ORDER_KEYS = {"book", "client_id", "cover", "effect", "limit_ticks", "lots", "mark_seq", "tif"}
F3_KEYS = {
    "option_sample": {"clock_healthy", "slot", "sources"},
    "option_listed": {"book", "cutoff", "expiry", "index_cents", "phase", "sample"},
    "option_mark": {"band_ticks", "book", "index_cents", "mark_ticks", "model_version", "sample", "volatility_ppm"},
    "option_order": F3_ORDER_KEYS,
    "option_reserve": {"book", "btc_sats", "long_lots", "order", "short_lots", "usdt_micros"},
    "option_skip_range": {"book", "first", "last", "reason"},
    "option_seal": {"book", "commitment", "mark_seq", "model_version", "reference_ticks", "scheduled"},
    "option_order_change": {"book", "cancel_all", "change", "order", "queued", "queued_at"},
    "option_outcome": {"batch", "book", "hold", "last_seq", "lots", "price_ticks"},
    "option_fill": {"batch", "book", "fee_micros", "lots", "order", "price_ticks"},
    "option_position": {"action", "book", "contracts", "lot", "order", "side"},
    "option_rotation": {"batch", "book", "rotation"},
    "option_cutoff": {"book", "cutoff", "last_seq"},
    "option_fixing": {"earlier_failures", "evaluated_at", "evidence", "expiry", "price_cents", "step", "valid_slots"},
    "option_settlement": {"book", "contracts", "fixing", "last_seq", "payout_micros"},
    "option_exercise": {"book", "contracts", "lot", "payout_micros", "side"},
    "option_conversion": {"book", "in_kind_sats", "long_lot", "long_ordinal", "lot", "ordinal", "sats", "usdt_micros"},
    "option_balance": {"asset", "available", "book", "order_reserved", "position_reserved"},
    "option_archived": {"book", "settlement"},
    "option_order_rejected": F3_ORDER_KEYS | {"reason"},
}
F3_NO_ACCOUNT = {"option_sample", "option_listed", "option_mark", "option_skip_range", "option_seal", "option_outcome", "option_cutoff", "option_fixing", "option_settlement", "option_archived"}
F3_SKIP = {"clock", "records", "outcome", "late", "restart", "market_halted"}
F3_REJECTION = {"capacity", "no_reference", "collar", "cutoff", "over_reserve", "stale_position", "self_trade", "uncovered", "invalid_order", "price_domain", "house_float"}
F3_CHANGE = {"cancel", "expire", "already_filled", "already_expired", "already_cancelled"}
F3_FAILURES = {"coverage", "gap", "anchor", "disabled", "deadline"}


def f3_time(value):
    if not isinstance(value, str) or F3_TIME.fullmatch(value) is None:
        return None
    try:
        return datetime.datetime.strptime(value, "%Y-%m-%dT%H:%M:%S.%fZ")
    except ValueError:
        return None


def f3_dec(value, high=2**128 - 1):
    if not isinstance(value, str) or F3_DEC.fullmatch(value) is None:
        return None
    number = int(value)
    return number if number <= high else None


def f3_int(value):
    return value if type(value) is int and 0 <= value <= LIMIT else None


def f3_series_expiry(value):
    match = F3_SERIES.fullmatch(value) if isinstance(value, str) else None
    if match is None or int(match.group(6)) > F3_STRIKE_MAX:
        return None
    year, month, day, hour, minute = (int(match.group(i)) for i in range(1, 6))
    try:
        return datetime.datetime(year, month, day, hour, minute)
    except ValueError:
        return None


def f3_quote_decimal(value):
    if not isinstance(value, str):
        return None
    whole, _, fraction = value.partition(".")
    ok = (
        whole.isascii() and whole.isdigit() and (whole == "0" or not whole.startswith("0"))
        and int(whole) <= 10**12 and (int(whole) < 10**12 or not fraction and "." not in value)
        and len(fraction) <= 12 and (fraction == "" or fraction.isascii() and fraction.isdigit())
        and ("." not in value or fraction != "" and not fraction.endswith("0"))
        and (whole != "0" or fraction != "")
    )
    return (len(whole), whole, fraction) if ok else None


def f3_sources_problems(sources, healthy, slot):
    problems = []
    if not isinstance(sources, list) or len(sources) != 2:
        return ["a sample has exactly two sources"]
    for source in sources:
        status = source.get("status") if isinstance(source, dict) else None
        if status == "quote":
            quote = {"ask", "ask_size_sats", "bid", "bid_size_sats", "provider_time", "received_time", "sequence", "status"}
            bid, ask = f3_quote_decimal(source.get("bid")), f3_quote_decimal(source.get("ask"))
            ok = (
                set(source) == quote and healthy is True and bid is not None and ask is not None and bid <= ask
                and (f3_dec(source["bid_size_sats"]) or 0) > 0 and (f3_dec(source["ask_size_sats"]) or 0) > 0
                and (source["sequence"] is None or f3_int(source["sequence"]) is not None)
                and f3_time(source["provider_time"]) is not None and f3_time(source["received_time"]) is not None
                and slot is not None and f3_time(source["provider_time"]) <= slot and f3_time(source["received_time"]) <= slot
            )
            if not ok:
                problems.append("a quote source is an ordered exact decimal pair within the price domain, with positive sizes, from a healthy clock and not after its slot")
        elif status == "missing":
            if set(source) != {"status"}:
                problems.append("a missing source has only its status")
        elif status in ("stale", "invalid", "out_of_domain"):
            if set(source) != {"status"} or healthy is not True:
                problems.append("a stale, invalid or out-of-domain source has only its status and needs a healthy clock")
        else:
            problems.append(f"a source's status is quote, missing, stale, invalid or out_of_domain, not {status!r}")
    return problems


def f3_option_problems(kind, body, seq, time, account):
    keys = F3_KEYS.get(kind)
    if keys is None:
        return [f"{kind} is not a format-3 option kind"]
    if not isinstance(body, dict) or set(body) != keys:
        return [f"{kind} has exactly its fields"]
    if (account is not None) != (kind not in F3_NO_ACCOUNT):
        return [f"{kind} has the account scope of its kind"]
    earlier = lambda n: f3_int(n) is not None and 1 <= n < seq
    group_end = lambda n: f3_int(n) is not None and n >= seq
    price = lambda n, high: n is not None and 1 <= n <= high
    book = f3_series_expiry(body["book"]) if "book" in body else None
    if "book" in body and book is None:
        return [f"{kind} names a series id: btc-date-time-strike-c with a whole-USDT strike up to 10^12"]
    lots = lambda key: f3_dec(body[key], F3_LOTS_MAX)
    problems = []

    def need(ok, what):
        if not ok:
            problems.append(what)

    if kind == "option_sample":
        slot = f3_time(body["slot"])
        need(type(body["clock_healthy"]) is bool and slot is not None and slot <= time and body["slot"].endswith(":30.000000Z"), "a sample's slot is a :30 instant not after the record")
        problems += f3_sources_problems(body["sources"], body["clock_healthy"], slot)
    elif kind == "option_listed":
        cutoff, expiry = f3_time(body["cutoff"]), f3_time(body["expiry"])
        need(expiry == book and cutoff is not None and cutoff < book and time < cutoff and body["phase"] == 0 and type(body["phase"]) is int, "a listing's expiry is its series', its cutoff earlier and later than the record, phase 0")
        need(price(f3_dec(body["index_cents"]), F3_CENTS_MAX) and earlier(body["sample"]), "a listing's index is in the domain and its sample earlier")
    elif kind == "option_mark":
        band = body["band_ticks"]
        low, high = (f3_dec(x) for x in band) if isinstance(band, list) and len(band) == 2 else (None, None)
        need(earlier(body["sample"]) and body["model_version"] == 1 and type(body["model_version"]) is int, "a mark names an earlier sample and model 1")
        need(price(f3_dec(body["index_cents"]), F3_CENTS_MAX) and f3_int(body["volatility_ppm"]) is not None and 300_000 <= body["volatility_ppm"] <= 2_000_000, "a mark's index and volatility are in the domain")
        mark = f3_dec(body["mark_ticks"])
        need(mark is not None and mark <= F3_TICKS_MAX and low is not None and high is not None and 0 < low <= high <= F3_TICKS_MAX, "a mark and its band are premium ticks within the domain")
    elif kind == "option_skip_range":
        first, last = f3_time(body["first"]), f3_time(body["last"])
        need(first is not None and last is not None and first <= last and last <= time and last < book and body["reason"] in F3_SKIP, "a skip range is ordered, not after the record, before expiry, with a named reason")
    elif kind in ("option_order", "option_order_rejected"):
        effect, cover = body["effect"], body["cover"]
        need(effect in ("open_long", "open_short", "close_long", "close_short") and body["tif"] in ("gtc", "ioc"), "an order names its effect and time in force")
        need(cover is None or cover == {"kind": "btc"}, "a cover is BTC")
        need((effect == "open_short") == (cover is not None), "only an opening short names a cover")
        need(f3_int(body["client_id"]) is not None and lots("lots") is not None and 1 <= lots("lots") <= F3_LOTS_MAX, "an order has 1 to 8 lots as a canonical string")
        if kind == "option_order":
            need(price(f3_dec(body["limit_ticks"]), F3_TICKS_MAX) and earlier(body["mark_seq"]), "an order's limit is a premium in the domain and its mark earlier")
        else:
            limit = body["limit_ticks"]
            need(limit is None or (f3_dec(limit) is not None and f3_dec(limit) <= F3_TICKS_MAX), "a refused limit is null or in the domain")
            need(body["mark_seq"] is None or earlier(body["mark_seq"]), "a refusal's mark is null or earlier")
            need(body["reason"] in F3_REJECTION and (limit is None) == (body["reason"] == "price_domain"), "a refusal names its reason, and a price_domain refusal carries no limit")
    elif kind == "option_reserve":
        need(earlier(body["order"]) and all(f3_dec(body[k]) is not None for k in ("btc_sats", "long_lots", "short_lots", "usdt_micros")), "a reserve names an earlier order and canonical amounts")
    elif kind == "option_seal":
        scheduled, mark_seq, ref = f3_time(body["scheduled"]), body["mark_seq"], body["reference_ticks"]
        need(isinstance(body["commitment"], str) and F3_HEX64.fullmatch(body["commitment"]) is not None, "a commitment is 64 hex digits")
        need(scheduled is not None and scheduled <= time and time < book and body["model_version"] == 1, "a seal is scheduled not after the record and before expiry, on model 1")
        need(mark_seq is None or earlier(mark_seq), "a seal's mark is null or earlier")
        need(ref is None or price(f3_dec(ref), F3_TICKS_MAX), "a seal's reference is a premium in the domain")
        need((ref is None) == (mark_seq is None), "a seal has a reference exactly when it has a mark")
    elif kind == "option_outcome":
        price_ticks, volume = body["price_ticks"], f3_dec(body["lots"])
        need(earlier(body["batch"]) and volume is not None and (volume > 0) == (price_ticks is not None), "an outcome trades exactly when it has a price")
        need(price_ticks is None or price(f3_dec(price_ticks), F3_TICKS_MAX), "an outcome's price is a premium in the domain")
        need(body["hold"] is None or price_ticks is None, "a held outcome has no price")
        need(group_end(body["last_seq"]), "an outcome's group ends at or after it")
    elif kind == "option_fill":
        need(earlier(body["batch"]) and earlier(body["order"]) and body["order"] < body["batch"], "a fill names an earlier batch and an order before it")
        need(lots("lots") is not None and 1 <= lots("lots") <= F3_LOTS_MAX and price(f3_dec(body["price_ticks"]), F3_TICKS_MAX) and f3_dec(body["fee_micros"]) is not None, "a fill's lots, price and fee are in the domain")
    elif kind == "option_position":
        action = body["action"]
        need(body["side"] in ("long", "short") and action in ("open", "close"), "a position names its side and action")
        need(earlier(body["order"]) and f3_dec(body["contracts"], F3_LOTS_MAX) is not None and 1 <= f3_dec(body["contracts"], F3_LOTS_MAX) <= F3_LOTS_MAX, "a position names an earlier order and 1 to 8 contracts")
        need((body["lot"] == seq) if action == "open" else earlier(body["lot"]), "an opening position's lot is its own record and a closing one's is earlier")
    elif kind == "option_rotation":
        need(earlier(body["batch"]) and f3_int(body["rotation"]) is not None and body["rotation"] > 0, "a rotation names an earlier batch and a positive number")
    elif kind == "option_cutoff":
        cutoff = f3_time(body["cutoff"])
        need(cutoff is not None and cutoff < book and cutoff <= time and group_end(body["last_seq"]), "a cutoff is before expiry and not after the record, its group ending at or after it")
    elif kind == "option_fixing":
        expiry, evaluated, step, failures = f3_time(body["expiry"]), f3_time(body["evaluated_at"]), body["step"], body["earlier_failures"]
        need(expiry is not None and evaluated is not None and evaluated <= time and body["expiry"].endswith(":00.000000Z") and body["evaluated_at"].endswith(":00.000000Z"), "a fixing's instants are whole minutes, the decision not after the record")
        timing = expiry is not None and evaluated is not None and (
            (step in (1, 2, 4) and evaluated == expiry) or (step == 6 and evaluated > expiry) or (step == 7 and evaluated >= expiry))
        need(timing, "a fixing's step and decision time agree")
        ladder = {0: {"coverage", "gap"}, 1: {"coverage", "gap"}, 2: {"disabled"}, 3: {"anchor"}, 4: {"disabled"}, 5: {"deadline"}}
        need(isinstance(failures, list) and type(step) is int and step - 1 == len(failures) and all(i in ladder and f in ladder[i] for i, f in enumerate(failures)), "a fixing lists the failures of exactly the rungs before its own")
        need(price(f3_dec(body["price_cents"]), F3_CENTS_MAX), "a fixing's price is in the domain")
        valid = body["valid_slots"]
        need(f3_int(valid) is not None and valid < 2**30 and (step not in (4, 7) or valid == 0), "a fixing's slot mask is below 2^30, and an anchor or last-resort rung has none")
        evidence = body["evidence"]
        need(isinstance(evidence, list) and evidence and all(f3_int(n) is not None for n in evidence) and earlier(evidence[0]) and earlier(evidence[-1]) and all(a < b for a, b in zip(evidence, evidence[1:])), "a fixing's evidence is rising and earlier")
    elif kind == "option_settlement":
        need(earlier(body["fixing"]) and group_end(body["last_seq"]), "a settlement names an earlier fixing and its group ends at or after it")
        need(f3_dec(body["contracts"]) is not None and f3_dec(body["payout_micros"]) is not None, "a settlement's amounts are canonical")
    elif kind == "option_exercise":
        need(earlier(body["lot"]) and body["side"] in ("long", "short"), "an exercise names an earlier lot")
        need(f3_dec(body["contracts"], F3_LOTS_MAX) is not None and 1 <= f3_dec(body["contracts"], F3_LOTS_MAX) <= F3_LOTS_MAX and f3_dec(body["payout_micros"]) is not None, "an exercise has 1 to 8 contracts")
    elif kind == "option_conversion":
        sats, kinds = f3_dec(body["sats"]), f3_dec(body["in_kind_sats"])
        need(earlier(body["lot"]) and earlier(body["long_lot"]) and body["lot"] != body["long_lot"], "a conversion pairs two distinct earlier lots")
        need(all(f3_int(body[k]) is not None and body[k] < F3_LOTS_MAX for k in ("ordinal", "long_ordinal")), "a conversion's ordinals are below 8")
        need(sats is not None and kinds is not None and sats + kinds <= F3_COVER_SATS and f3_dec(body["usdt_micros"]) is not None, "a conversion pays within the cover")
    elif kind == "option_balance":
        need(body["asset"] in ("BTC", "USDT") and all(f3_dec(body[k]) is not None for k in ("available", "order_reserved", "position_reserved")), "a balance names its asset and canonical amounts")
    elif kind == "option_archived":
        need(earlier(body["settlement"]), "an archive names an earlier settlement")
    elif kind == "option_order_change":
        change, queued, queued_at, cancel_all, order = body["change"], body["queued"], body["queued_at"], body["cancel_all"], body["order"]
        need(isinstance(change, dict) and set(change) == {"kind"} and change["kind"] in F3_CHANGE, "an order change is one of cancel, expire and the three terminal results")
        kind_name = change.get("kind") if isinstance(change, dict) else None
        need(type(queued) is bool and earlier(order), "a change names an earlier order")
        need(queued_at is None or (earlier(queued_at) and queued_at > order and queued is False), "a drained response names an earlier queue record after its order")
        need(cancel_all is None or (earlier(cancel_all) and cancel_all > order and queued_at is None and kind_name == "cancel"), "a cancel-all link names an earlier record and a cancel")
        need(queued is not True or kind_name == "cancel", "only a cancel is queued")
        need(kind_name != "expire" or queued_at is None, "an expiry is not a drained response")
    return problems


def f3_envelope_problems(record, item):
    problems = []
    if canonical(record) != item["line"]:
        problems.append("canonical form")
    if "hash" in item and hashlib.sha256(item["line"].encode()).hexdigest() != item["hash"]:
        problems.append("hash")
    if set(record) != {"account", "body", "fmt", "gen", "kind", "prev", "seq", "time"} or not isinstance(record["body"], dict):
        problems.append("fields")
        return problems
    if not all(abs(n) <= LIMIT for n in numbers(record)):
        problems.append("integers within 2^53")
    if type(record["fmt"]) is not int or record["fmt"] not in (2, 3):
        problems.append("record format 2 or 3")
    if f3_time(record["time"]) is None:
        problems.append("the record's time has the record grammar")
    if not (isinstance(record["gen"], str) and F3_HEX32.fullmatch(record["gen"])) or not (isinstance(record["prev"], str) and F3_HEX64.fullmatch(record["prev"])):
        problems.append("generation and previous hash are lowercase hex")
    if type(record["seq"]) is not int or record["seq"] < 1:
        problems.append("a sequence number from 1")
    if record["account"] is not None and not (isinstance(record["account"], str) and F3_HEX32.fullmatch(record["account"])):
        problems.append("an account is null or 32 hex digits")
    return problems


def f3_upgrade_problems(record):
    body = record["body"]
    problems = []
    if set(body) != F3_UPGRADE_KEYS:
        return ["a format-3 format_upgrade has exactly from_format, parent_gen, parent_hash, parent_seq and settlement_house: the one start record (plan 1zzk, rule 46)"]
    house = body["settlement_house"]
    if not (isinstance(house, str) and F3_HEX32.fullmatch(house)) or house.startswith("ff"):
        problems.append("the settlement house is a trading account, 32 hex digits outside the ff ledger range")
    if body["from_format"] != 2 or type(body["from_format"]) is not int or record["fmt"] != 3 or record["account"] is not None:
        problems.append("a format-3 format_upgrade is a format-3 record about no account, from format 2")
    if not (isinstance(body["parent_gen"], str) and F3_HEX32.fullmatch(body["parent_gen"]) and isinstance(body["parent_hash"], str) and F3_HEX64.fullmatch(body["parent_hash"]) and type(body["parent_seq"]) is int and body["parent_seq"] > 0):
        problems.append("the parent is a generation, a hash and a sequence number from 1")
    return problems


def f3_record_problems(record, item):
    problems = f3_envelope_problems(record, item)
    if problems and "fields" in problems:
        return problems
    kind, body, fmt = record["kind"], record["body"], record["fmt"]
    time = f3_time(record["time"])
    if kind == "format_upgrade":
        problems += f3_upgrade_problems(record)
    elif kind.startswith("option_"):
        if fmt != 3 or time is None:
            problems.append("an option kind is a format-3 record")
        else:
            problems += f3_option_problems(kind, body, record["seq"], time, record["account"])
    elif kind == "book_listed" and fmt == 3:
        if record["account"] is not None or body != F3_ETH_LISTING:
            problems.append("a format-3 listing is the ETH-USDT row of plan 1zzl's table, about no account (rule L2)")
    elif kind == "book_listed" and body.get("book") != "BTC-USDT":
        problems.append("a format-2 listing is BTC-USDT's")
    elif kind == "seal":
        book = body.get("book")
        want = {"BTC-USDT": 3 if fmt == 3 else 2, "ETH-USDT": 2}.get(book)
        if book == "ETH-USDT" and fmt != 3:
            problems.append("ETH-USDT exists only in record format 3")
        if want is None or body.get("rule_version") != want or type(body.get("rule_version")) is not int:
            problems.append("a seal names the rule version of its book: 3 for BTC-USDT in format 3 and accepted only there, 2 in format 2, 2 for ETH-USDT")
    elif kind == "snapshot" and fmt == 3 and body.get("format") != 6:
        problems.append("a format-3 snapshot names encoding 6")
    elif body.get("book") == "ETH-USDT" and fmt != 3:
        problems.append("ETH-USDT exists only in record format 3")
    return problems


def f3_journal_problems(items):
    problems = []
    generations, hashes, tail, listed = {}, {}, None, set()
    for n, item in enumerate(items, 1):
        try:
            record = json.loads(item["line"])
        except ValueError:
            return [f"line {n} is not JSON"]
        found = [f"line {n}: {p}" for p in f3_record_problems(record, item)]
        problems += found
        if found and any("fields" in p for p in found):
            return problems
        gen, kind, body, fmt = record["gen"], record["kind"], record["body"], record["fmt"]
        line_hash = hashlib.sha256(item["line"].encode()).hexdigest()
        if tail is None:
            if kind != "launch" or fmt != 2 or record["seq"] != 1 or record["prev"] != "0" * 64:
                problems.append(f"line {n}: a journal starts with a format-2 launch at 1 after the zero hash")
            generations[gen] = fmt
        elif gen != tail[0]:
            starts = kind == "format_upgrade" and gen not in generations
            parent_ok = starts and (body.get("parent_gen"), body.get("parent_seq"), body.get("parent_hash")) == tail and record["prev"] == tail[2] and record["seq"] == tail[1] + 1
            if not parent_ok or fmt != 3 or generations.get(tail[0]) != 2:
                problems.append(f"line {n}: a format-3 generation starts only with the one format_upgrade, chained from the tail of a format-2 generation")
            generations.setdefault(gen, fmt)
        else:
            if record["prev"] != tail[2] or record["seq"] != tail[1] + 1:
                problems.append(f"line {n}: a record chains from the tail")
            if kind in ("launch", "format_upgrade"):
                problems.append(f"line {n}: {kind} starts a generation, which is already running")
        if fmt != generations.get(gen):
            problems.append(f"line {n}: a record carries its generation's format")
        eth = body.get("book") == "ETH-USDT"
        if kind == "book_listed" and eth:
            if gen in listed:
                problems.append(f"line {n}: ETH-USDT is listed once in a generation (plan 1zzl, rule L3)")
            listed.add(gen)
        elif eth and gen not in listed:
            problems.append(f"line {n}: a record of ETH-USDT comes after its listing (plan 1zzl, rule L3)")
        tail = (gen, record["seq"], line_hash)
        hashes[(gen, record["seq"])] = line_hash
    return problems


def check_format_3(path):
    fails = 0
    doc = json.loads(path.read_text())
    label = path.name

    def report(ok, text):
        nonlocal fails
        fails += not ok
        print(f"{'PASS' if ok else 'FAIL'} {label}: {text}")

    if "lines" in doc:
        problems = f3_journal_problems(doc["lines"])
        report(not problems, f"its journal of {len(doc['lines'])} lines is valid: {'; '.join(problems[:3]) or 'ok'}")
    for journal in doc.get("journals", []):
        problems = f3_journal_problems(journal["lines"])
        report(bool(problems) != journal["valid"], f"journal {journal['name']!r} is {'accepted' if journal['valid'] else 'refused'} ({journal['rule']}): {'; '.join(problems[:2]) or 'no problem found'}")
    for key in ("accepted", "fixings", "wide_amounts"):
        for item in doc.get(key, []):
            record = json.loads(item["line"])
            problems = f3_record_problems(record, item)
            report(not problems, f"{key} {item.get('case', record['kind'])!r} is accepted: {'; '.join(problems[:2]) or 'ok'}")
    for item in doc.get("refused", []):
        record = json.loads(item["line"])
        problems = f3_record_problems(record, item)
        report(bool(problems), f"refused {item['case']!r} is refused: {'; '.join(problems[:1]) or 'ACCEPTED'}")
    if "seal_preimage" in doc:
        report(isinstance(doc["seal_preimage"], str) and doc["seal_preimage"].startswith(b"fbx-seal-v3".hex()), "the option book's seal preimage starts with the fbx-seal-v3 tag")
    return fails


def checks(args):
    lines, lines_2, lines_mainnet, lines_faucet, lines_pilot_eth, lines_kill_switches = [Path(a) for a in args] + [LINES, LINES_FORMAT_2, LINES_MAINNET, LINES_FAUCET, LINES_PILOT_ETH, LINES_KILL_SWITCHES][len(args):]
    return [(check_format_1, lines), (check_format_2, lines_2), (check_faucet, lines_faucet), (check_mainnet, lines_mainnet), (check_pilot_eth, lines_pilot_eth), (check_kill_switches, lines_kill_switches), (check_format_3, LINES_FORMAT_3), (check_format_3, LINES_FORMAT_3_SHAPE)]


def main():
    args = sys.argv[1:]
    if len(args) not in (0, 2, 3, 4, 5, 6):
        sys.exit("usage: journal_lines.py [FORMAT_1_LINES FORMAT_2_LINES [MAINNET_LINES [FAUCET_LINES [PILOT_ETH_LINES [KILL_SWITCH_LINES]]]]]")
    fails = 0
    for check, path in checks(args):
        fails += check(path)
    if fails:
        sys.exit(f"{fails} failed")

if __name__ == "__main__":
    main()
