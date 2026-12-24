import copy
import hashlib
import importlib.util
import json
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ENCODER = HERE / "snapshot_encoding_4.py"
STATE = json.loads((HERE / "snapshot_encoding_4_state.json").read_text())
MAINNET = json.loads((HERE / "snapshot_encoding_4_mainnet_early_state.json").read_text())
EXTENDED = json.loads((HERE / "snapshot_encoding_4_mainnet_state.json").read_text())
EDGE = json.loads((HERE / "snapshot_encoding_4_mainnet_edge_state.json").read_text())
SPEC = importlib.util.spec_from_file_location("snapshot_encoding_4", ENCODER)
ENC = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ENC)
A = "a1" * 16
B = "b2" * 16
C = "c3" * 16
BTC_HOUSE = "ff010000000000000000000000425443"


def dead_credit_past_2_126(s):
    entry = next(e for e in custody(s)["dispositions"] if e[1]["kind"] == "credited")
    entry[0] = json.dumps(dict(json.loads(entry[0]), amount=str(2**126 + 1)), sort_keys=True, separators=(",", ":"))
    entry[1]["live"] = False
    custody(s)["dispositions"].sort(key=lambda e: e[0])


def engine(s):
    return s["book"]["engine"]


def account(s, n):
    return engine(s)["accounts"][n][1]


def live(s, n):
    return engine(s)["live"][n][1]["open"]


def custody(s):
    return s["custody"]


def withdrawal(s, n):
    return custody(s)["withdrawals"][n][1]


def disposition(s, n):
    return custody(s)["dispositions"][n][1]


def failed_reversed_then_bumped(s):
    w = withdrawal(s, 3)
    spenders = w["failures"][0]["proof"][0]["spenders"]
    w["attempts"].insert(1, dict(w["attempts"][0], kind="bump", tx="02000000" + "66" * 60, txid="cd" * 32, network_fee=25000))
    w["attempts"][2]["txid"] = spenders[0]["txid"]
    w["failures"] = [
        {"occurrence": 1, "live": False, "proof": [{"attempt": 1, "spenders": spenders}], "network_fee": 30000},
        {"occurrence": 2, "live": True, "proof": [{"attempt": 1, "spenders": spenders}, {"attempt": 2, "spenders": spenders}], "network_fee": 30000},
    ]


def shrinking_proofs(s):
    failed_reversed_then_bumped(s)
    w = withdrawal(s, 3)
    first = copy.deepcopy(w["failures"][1]["proof"])
    w["failures"].insert(0, {"occurrence": 1, "live": False, "proof": first, "network_fee": 30000})
    w["failures"][1]["occurrence"] = 2
    w["failures"][2]["occurrence"] = 3


CARRIED = {
    "rule version 0": lambda s: s.update(rule_version=0),
    "a listing with rule version 3": lambda s: s["terms"].update(rule_version=3),
    "lot 1": lambda s: s["terms"].update(lot=1),
    "a strike": lambda s: s["terms"].update(strike=1),
    "an extra top-level key": lambda s: s.update(extra=1),
    "a missing book key": lambda s: s["book"].pop("launched_at"),
    "a 15-byte account": lambda s: engine(s)["accounts"][0].__setitem__(0, "a1" * 15),
    "an upper-case generation": lambda s: s["position"].update(gen=s["position"]["gen"].upper()),
    "a 31-byte hash": lambda s: s.update(hash="9d" * 31),
    "seq 0": lambda s: s["position"].update(seq=0),
    "seq 2^53": lambda s: s["position"].update(seq=2**53),
    "an order id of 0": lambda s: engine(s)["live"][0].__setitem__(0, 0),
    "a price of 2^53": lambda s: live(s, 0).update(price=2**53),
    "a negative balance": lambda s: account(s, 0)["funds"].update(btc_available=-1),
    "a balance of 2^64": lambda s: account(s, 0)["funds"].update(usdt_available=2**64),
    "a faucet day of 2^32": lambda s: account(s, 0).update(faucet_day=2**32),
    "a float lots": lambda s: live(s, 0).update(lots=1.0),
    "a bool lots": lambda s: live(s, 0).update(lots=True),
    "a string price": lambda s: live(s, 0).update(price="5990000"),
    "an unknown side": lambda s: live(s, 0).update(side="short"),
    "an unknown tif": lambda s: live(s, 0).update(tif="fok"),
    "an unknown reject": lambda s: account(s, 0)["answers"][3][1]["reply"].update(reason="nope"),
    "a faucet_empty reject, which no answer keeps": lambda s: account(s, 0)["answers"][3][1]["reply"].update(reason="faucet_empty"),
    "an unknown reply": lambda s: account(s, 0)["answers"][0][1].update(reply={"kind": "maybe"}),
    "an unknown gone state": lambda s: engine(s)["gone"][0][1].__setitem__(1, "lost"),
    "an unknown held asset": lambda s: live(s, 0)["held"].update(asset="ETH"),
    "an unknown request": lambda s: engine(s)["queued"][0].__setitem__(3, {"kind": "pause"}),
    "a modify without expected": lambda s: engine(s)["queued"][0][3].pop("expected"),
    "a cancel with a price": lambda s: engine(s)["queued"][1][3].update(price=1),
    "unsorted accounts": lambda s: engine(s)["accounts"].reverse(),
    "unsorted live orders": lambda s: engine(s)["live"].reverse(),
    "a repeated gone order": lambda s: engine(s)["gone"].append(copy.deepcopy(engine(s)["gone"][-1])),
    "unsorted placed second keys": lambda s: s["book"]["placed"].__setitem__(
        slice(0, 2), [s["book"]["placed"][1], s["book"]["placed"][0]]
    ),
    "unsorted opened accounts": lambda s: engine(s).update(opened_this_batch=[B, A]),
    "an unsorted cancel-all list": lambda s: account(s, 0)["answers"][0][1].update(
        reply={"kind": "cancel_all", "cancelled": [9, 3], "queued": []}
    ),
    "a pair with no value": lambda s: s["book"]["batches"].__setitem__(0, [15]),
    "a last clear with one item": lambda s: s["book"].update(last_clear=[5995000]),
    "a sealed batch with no orders key": lambda s: engine(s)["sealed"].pop("orders"),
    "queued requests stored on an open order": lambda s: live(s, 0).update(queued=[]),
    "sealed orders out of id order": lambda s: engine(s)["sealed"]["orders"].reverse(),
    "an engine queue whose seq falls": lambda s: engine(s)["queued"].reverse(),
    "10,001 satoshis reserved": lambda s: account(s, 1)["funds"].update(btc_reserved=10001),
    "a sell holding 10,001 satoshis": lambda s: live(s, 0)["held"].update(amount=10001),
    "a batch position whose seq is not its key": lambda s: s["book"]["batches"][0][1].update(seq=16),
    "a live order whose id is not its key": lambda s: live(s, 0).update(id=12),
    "an open order whose batch has no batches entry": lambda s: live(s, 2).update(batch=99),
    "a missing batches entry": lambda s: s["book"]["batches"].pop(0),
    "a book with no sealed batch while the engine has one": lambda s: s["book"].update(sealed=None),
    "a book sealed at another batch": lambda s: s["book"].update(sealed=copy.deepcopy(s["book"]["batches"][0][1])),
    "a book reference other than the frozen one": lambda s: s["book"].update(reference=5990000),
    "a placed entry missing": lambda s: s["book"]["placed"].pop(),
    "a placed entry with no answer": lambda s: s["book"]["placed"].append([B, 3, {"gen": s["position"]["gen"], "seq": 36}]),
    "a sealed order priced unlike its live order": lambda s: engine(s)["sealed"]["orders"][0].update(price=5900000),
    "a sealed order that is not live": lambda s: engine(s)["sealed"]["orders"].append(
        {"id": 40, "account": B, "side": "buy", "price": 1, "lots": 1, "batch": 32, "seq": 40}
    ),
    "a sealed live order left out of the batch": lambda s: engine(s)["sealed"]["orders"].pop(0),
    "a sealed live order with no sealed batch": lambda s: (engine(s).update(sealed=None), s["book"].update(sealed=None)),
}

PLANTS = {
    "a dead credit of our asset past 2^126": (dead_credit_past_2_126, "at most 2^126"),
    "two daily entries of 2^126 on one day, whose sum passes 2^127": (
        lambda s: custody(s).update(daily=[[A, "BTC", {"day": 20397, "amount": 2**126}], [B, "BTC", {"day": 20397, "amount": 2**126}], custody(s)["daily"][1]]),
        "and its sum 170141183460469231731687303715884105728",
    ),
    "a signed ledger entry of [true, false], which Python reads as negative zero": (lambda s: custody(s)["ledgers"][0].__setitem__(1, [True, False]), "ledgers: negative zero"),
    "a hold of 2^200": (lambda s: custody(s)["held"][0].__setitem__(2, 2**200), "held: 1606938044258990275541962092341162602522202993782792835301376 is above 2^126"),
    "a gross flow below the baseline, deposits and adjustments it covers": (lambda s: custody(s)["flow"][0].__setitem__(1, 1), "flow"),
    "a gross flow above 2^126": (lambda s: custody(s)["flow"][0].__setitem__(1, 2**126 + 1), "flow"),
    "format 3": (lambda s: s.update(format=3), "format"),
    "record format 1": (lambda s: s.update(record_format=1), "record_format"),
    "format 1's two assets": (lambda s: s.update(assets=[{"asset": "BTC", "scale": 8}, {"asset": "USDT", "scale": 6}]), "assets"),
    "ETH at scale 6": (lambda s: s["assets"][1].update(scale=6), "assets"),
    "a missing custody key": (lambda s: custody(s).pop("baseline"), "custody: keys"),
    "a missing confirmed key": (lambda s: s["confirmed"].pop("unconfirmed"), "confirmed: keys"),
    "a rail outside format 2's list": (lambda s: s["rails"][0].update(rail="BTC/bitcoin-mainnet"), "rail"),
    "rails out of order": (lambda s: s["rails"].reverse(), "rails: entries are not rising"),
    "a rail with another minimum": (lambda s: s["rails"][0].update(minimum=1), "minimum"),
    "a USDT rail with no token": (lambda s: s["rails"][2].update(token=None), "names a token only if"),
    "a gas rail with a token": (lambda s: s["rails"][1].update(token=s["rails"][2]["token"]), "names a token only if"),
    "one operator key": (lambda s: s.update(operators=s["operators"][:1]), "operators"),
    "operator keys out of order": (lambda s: s["operators"].reverse(), "operators"),
    "a 16-byte operator key": (lambda s: s["operators"].__setitem__(0, s["operators"][0][:32]), "operator_key"),
    "rule version 3": (lambda s: s.__setitem__("rule_version", 3), "rule_version"),
    "no markets": (lambda s: s.pop("markets"), "markets"),
    "no markets_next": (lambda s: s.pop("markets_next"), "markets_next"),
    "markets with a second book": (lambda s: s["markets"].append(["ETH-USDT", 1, 1, 1, 1, 1]), "markets"),
    "markets for another book": (lambda s: s["markets"][0].__setitem__(0, "ETH-USDT"), "book"),
    "a markets entry of five": (lambda s: s["markets"].__setitem__(0, s["markets"][0][:5]), "markets"),
    "max_lots 0": (lambda s: s["markets"][0].__setitem__(1, 0), "max_lots"),
    "max_lots 10,000,001": (lambda s: s["markets"][0].__setitem__(1, 10_000_001), "max_lots"),
    "max_open 0": (lambda s: s["markets"][0].__setitem__(2, 0), "max_open"),
    "max_open 201": (lambda s: s["markets"][0].__setitem__(2, 201), "max_open"),
    "max_price 10,000,000,001": (lambda s: s["markets"][0].__setitem__(3, 10_000_000_001), "max_price"),
    "max_value 0": (lambda s: s["markets"][0].__setitem__(4, 0), "max_value"),
    "max_value 10^14 + 1": (lambda s: s["markets"][0].__setitem__(4, 10**14 + 1), "max_value"),
    "min_price 0": (lambda s: s["markets"][0].__setitem__(5, 0), "min_price"),
    "min_price above max_price": (lambda s: s["markets"][0].__setitem__(5, 10_000_000_001), "min_price"),
    "a markets_next with max_open 201": (lambda s: s["markets_next"][0].__setitem__(2, 201), "max_open"),
    "a markets_next with min_price above max_price": (lambda s: s["markets_next"][0].__setitem__(5, 11_000_001), "min_price"),
    "a markets_next equal to markets": (lambda s: s.__setitem__("markets_next", copy.deepcopy(s["markets"])), "equal to markets"),
    "a version-2 state with no markets in force": (lambda s: s.__setitem__("markets", None), "no market limits in force"),
    "a version-1 state with markets in force": (lambda s: s.__setitem__("rule_version", 1), "has market limits in force"),
    "a version-1 state with no markets waiting": (lambda s: s.update(rule_version=1, markets=None, markets_next=None), "no market limits waiting"),
    "no limits": (lambda s: s.pop("limits"), "limits"),
    "three limits": (lambda s: s["limits"].pop(), "limits"),
    "limits out of order": (lambda s: s["limits"].reverse(), "limits"),
    "a ceiling above its hard maximum": (lambda s: s["limits"][3].__setitem__(1, 10**18 + 1), "hard maximum"),
    "a ceiling below a rail's minimum": (lambda s: s["limits"].__setitem__(3, ["USDT", 999999, 0, None, None]), "minimum"),
    "a limits entry of three": (lambda s: s["limits"].__setitem__(0, s["limits"][0][:3]), "limits"),
    "a net for ETH": (lambda s: s["limits"][1].__setitem__(4, 1), "net"),
    "an exchange_day for TRX": (lambda s: s["limits"][2].__setitem__(3, 1), "exchange_day"),
    "a net above its hard maximum": (lambda s: s["limits"][3].__setitem__(4, 10**18 + 1), "hard maximum"),
    "an exchange_day above its hard maximum": (lambda s: s["limits"][0].__setitem__(3, 2100000000000001), "hard maximum"),
    "a net entry of 0": (lambda s: custody(s)["net"][0].__setitem__(1, [False, 0]), "net"),
    "a net entry of a gas asset": (lambda s: custody(s)["net"].insert(1, ["ETH", [False, 1]]), "user_asset"),
    "net entries out of order": (lambda s: custody(s)["net"].reverse(), "net: keys are not sorted rising"),
    "an exchange_daily below an account's daily of its day": (lambda s: custody(s)["exchange_daily"][0][1].update(amount=64999), "exchange_daily"),
    "an exchange_daily on a day before an account's daily": (lambda s: custody(s)["exchange_daily"][0][1].update(day=20396), "exchange_daily"),
    "no exchange_daily": (lambda s: custody(s).pop("exchange_daily"), "exchange_daily"),
    "an exchange_daily above the accounts' daily of its day": (lambda s: custody(s)["exchange_daily"][0][1].update(amount=65001), "exchange_daily"),
    "an exchange_daily on a later day than every account's": (lambda s: custody(s)["exchange_daily"][0][1].update(day=20398, amount=10**6), "exchange_daily"),
    "no exchange_daily entry for an asset an account requested": (lambda s: custody(s)["exchange_daily"].pop(0), "exchange_daily"),
    "a ceiling of 0": (lambda s: s["limits"][2].__setitem__(1, 0), "ceiling"),
    "a day above its ceiling": (lambda s: s["limits"][0].__setitem__(2, 2100000000000001), "day"),
    "a null day for BTC": (lambda s: s["limits"][0].__setitem__(2, None), "day"),
    "a day for ETH": (lambda s: s["limits"][1].__setitem__(2, 0), "day"),
    "a negative zero": (lambda s: custody(s)["ledgers"][0][1].__setitem__(0, True) if custody(s)["ledgers"][0][1][1] == 0 else custody(s)["reconciled"][0][1].update(difference=[True, 0]), "negative zero"),
    "a signed that is not a pair": (lambda s: custody(s)["ledgers"][0].__setitem__(1, 5), "is not [negative, magnitude]"),
    "a ledger key that is no ledger": (lambda s: custody(s)["ledgers"][0].__setitem__(0, "ff03" + "0" * 22 + "425443"), "ledger"),
    "a negative suspense": (lambda s: [x for x in custody(s)["ledgers"] if x[0].startswith("ff02")][0].__setitem__(1, [True, 70000]), "suspense"),
    "a zero hold": (lambda s: custody(s)["held"][0].__setitem__(2, 0), "held"),
    "a hold on a gas asset": (lambda s: custody(s)["held"][0].__setitem__(1, "ETH"), "user_asset"),
    "a hold that is not the open withdrawals'": (lambda s: custody(s)["held"][0].__setitem__(2, 30001), "held is not the open withdrawals"),
    "a debt of an account with engine funds": (lambda s: custody(s)["debt"][0].__setitem__(0, A), "has debt in BTC but available"),
    "a ledger account with debt": (lambda s: custody(s)["debt"][0].__setitem__(0, BTC_HOUSE), "is a ledger id outside ledgers"),
    "a daily entry of a day of 2^32": (lambda s: custody(s)["daily"][0][2].update(day=2**32), "day"),
    "an address of 19 characters": (lambda s: custody(s)["addresses"][0].__setitem__(2, "a" * 19), "address"),
    "an address on a rail the snapshot does not list": (lambda s: custody(s)["addresses"][0].__setitem__(1, "BTC/bitcoin-testnet4"), "is not one of the snapshot's rails"),
    "house addresses out of order": (lambda s: custody(s)["house_addresses"].reverse(), "house_addresses: entries are not rising"),
    "an identity that is not canonical JSON": (lambda s: custody(s)["dispositions"][0].__setitem__(0, custody(s)["dispositions"][0][0].replace(",", ", ", 1)), "canonical JSON"),
    "an identity without txid": (lambda s: custody(s)["dispositions"][0].__setitem__(0, json.dumps({k: v for k, v in json.loads(custody(s)["dispositions"][0][0]).items() if k != "txid"}, sort_keys=True, separators=(",", ":"))), "section 4's fields"),
    "an unknown disposition kind": (lambda s: disposition(s, 0).update(kind="lost"), "disposition"),
    "a credited disposition naming a ledger": (lambda s: [d for _, d in custody(s)["dispositions"] if d["kind"] == "credited"][0].update(account=BTC_HOUSE), "a credited disposition names its user"),
    "a foreign disposition naming an asset": (lambda s: [d for _, d in custody(s)["dispositions"] if d["kind"] == "foreign"][0].update(asset="USDT"), "a foreign disposition names no account"),
    "credited_to on a credited entry": (lambda s: [d for _, d in custody(s)["dispositions"] if d["kind"] == "credited"][0].update(credited_to=B), "credited_to is set only"),
    "dispositions out of order": (lambda s: custody(s)["dispositions"].reverse(), "dispositions: keys are not sorted"),
    "an unknown withdrawal state": (lambda s: withdrawal(s, 0).update(state="lost"), "state"),
    "an unknown attempt kind": (lambda s: withdrawal(s, 0)["attempts"][0].update(kind="replace"), "attempt_kind"),
    "an attempt tx of odd length": (lambda s: withdrawal(s, 0)["attempts"][0].update(tx="020"), "tx"),
    "an attempt with a 31-byte txid": (lambda s: withdrawal(s, 0)["attempts"][0].update(txid="ab" * 31), "txid"),
    "an unknown broadcast result": (lambda s: withdrawal(s, 0)["broadcasts"][0].update(result="sent"), "result"),
    "a broadcast reason without refused": (lambda s: withdrawal(s, 0)["broadcasts"][0].update(reason="ok"), "a reason without refused"),
    "a broadcast of an attempt it does not have": (lambda s: withdrawal(s, 0)["broadcasts"][0].update(attempt=3), "a broadcast names attempt"),
    "a completion whose txid is not its attempt's": (lambda s: withdrawal(s, 0)["completions"][0].update(txid="ab" * 32), "txid or network fee is not its attempt's"),
    "a completion whose network fee is not its attempt's": (lambda s: withdrawal(s, 2)["completions"][0].update(network_fee=1001), "txid or network fee is not its attempt's"),
    "a live completion outside completed": (lambda s: withdrawal(s, 0)["completions"][0].update(live=True), "1 live completions in in_flight"),
    "completions out of order": (lambda s: withdrawal(s, 0)["completions"].append(dict(withdrawal(s, 0)["completions"][0], occurrence=1)), "completions: entries are not rising"),
    "a live failure outside failed": (lambda s: withdrawal(s, 3).update(state="in_flight"), "1 live failures in in_flight"),
    "a proof with no spenders": (lambda s: withdrawal(s, 3)["failures"][0]["proof"][0].update(spenders=[]), "spenders is empty"),
    "a requested withdrawal with attempts": (lambda s: withdrawal(s, 1).update(state="requested", attempts=copy.deepcopy(withdrawal(s, 2)["attempts"])), "with attempts"),
    "client_ids that miss a withdrawal": (lambda s: custody(s)["client_ids"].pop(), "client_ids is not"),
    "a cursor feed other than deposits": (lambda s: custody(s)["cursors"][0].__setitem__(1, "withdrawals"), "feed"),
    "nonces out of order": (lambda s: custody(s)["nonces"].reverse(), "nonces: entries are not rising"),
    "a 15-byte nonce": (lambda s: custody(s)["nonces"].__setitem__(0, "ab" * 15), "nonce"),
    "a paused asset with no negative difference": (lambda s: custody(s).update(paused=["BTC", "USDT"]), "paused"),
    "a negative difference not paused": (lambda s: custody(s).update(paused=[]), "paused"),
    "a baseline off by 1": (lambda s: custody(s)["baseline"][0].__setitem__(1, custody(s)["baseline"][0][1] + 1), "BTC: U + S + H + F"),
    "a house off by 1": (lambda s: [x for x in custody(s)["ledgers"] if x[0] == BTC_HOUSE][0].__setitem__(1, [False, [x for x in custody(s)["ledgers"] if x[0] == BTC_HOUSE][0][1][1] + 1]), "BTC: U + S + H + F"),
    "an ETH house off by 1": (lambda s: [x for x in custody(s)["ledgers"] if x[0].startswith("ff01") and x[0].endswith("455448")][0].__setitem__(1, [True, 30001]), "ETH: U + S + H + F"),
    "failure proofs that shrink from one failure to the next": (shrinking_proofs, "names fewer attempts than an earlier one's"),
    "a failure fee that is not its spenders'": (lambda s: withdrawal(s, 3)["failures"][0].update(network_fee=30001), "is not its spenders' prepared fees"),
    "a failure proof that leaves out a send": (lambda s: withdrawal(s, 3)["failures"][0]["proof"][0].update(attempt=2), "does not name every send and bump"),
    "a fee entry under format 2": (lambda s: (custody(s).update(fees=[["ETH", 1]]), custody(s)["adjusted"].insert(1, ["ETH", [False, 1]])), "every format-2 withdrawal fee is 0"),
    "a withdrawal fee of 1": (lambda s: withdrawal(s, 1).update(fee=1), "a fee other than 0"),
    "a live paid-twice record outside completed": (lambda s: withdrawal(s, 0)["paid_twice"].append({"attempt": 2, "occurrence": 1, "txid": withdrawal(s, 0)["attempts"][1]["txid"], "block": withdrawal(s, 0)["completions"][0]["block"], "network_fee": 2820, "live": True}), "a live paid-twice record outside completed"),
    "a reversed failure's proof naming an attempt out of its time": (lambda s: (withdrawal(s, 3)["attempts"].insert(1, dict(withdrawal(s, 3)["attempts"][0], kind="bump", txid="cd" * 32, network_fee=25000)), withdrawal(s, 3)["failures"].insert(0, {"occurrence": 1, "live": False, "proof": [{"attempt": 2, "spenders": withdrawal(s, 3)["failures"][0]["proof"][0]["spenders"]}], "network_fee": 30000}), withdrawal(s, 3)["failures"][1].update(occurrence=2, proof=[{"attempt": 1, "spenders": withdrawal(s, 3)["failures"][0]["proof"][0]["spenders"]}, {"attempt": 2, "spenders": withdrawal(s, 3)["failures"][0]["proof"][0]["spenders"]}])), "a reversed failure's proof is not the send and bump attempts of its time"),
    "a withdrawal id after the snapshot's position": (lambda s: custody(s)["withdrawals"][-1].__setitem__(0, 40) or custody(s)["client_ids"].__setitem__(-1, [C, 1, 40]), "is not before the snapshot's position"),
    "a cut after the snapshot's position": (lambda s: custody(s)["reconciled"][0][1]["cut"].update(seq=38), "cut is after the snapshot's position"),
    "an unconfirmed position after the snapshot's": (lambda s: s["confirmed"]["unconfirmed"].update(seq=38), "after the snapshot's position"),
    "a zero ledger entry": (lambda s: custody(s)["ledgers"].append(["ff020000000000000000000055534454", [False, 0]]), "zero entry"),
    "a zero fee entry": (lambda s: custody(s).update(fees=[["BTC", 0]]), "fees"),
    "a zero baseline entry": (lambda s: custody(s).update(baseline=[["BTC", 0]] + custody(s)["baseline"][1:]), "baseline"),
    "a zero adjusted entry": (lambda s: custody(s)["adjusted"].insert(1, ["ETH", [False, 0]]), "zero entry"),
    "a first attempt that is a cancel": (lambda s: withdrawal(s, 2)["attempts"][0].update(kind="cancel"), "its first attempt is not a send"),
    "a settled cancel attempt": (lambda s: (withdrawal(s, 0)["attempts"][1].update(kind="cancel"), withdrawal(s, 0)["completions"].append(dict(withdrawal(s, 0)["completions"][0], attempt=2, txid=withdrawal(s, 0)["attempts"][1]["txid"], network_fee=2820))), "a cancel attempt is settled"),
    "a completed withdrawal with no live completion": (lambda s: withdrawal(s, 2)["completions"][0].update(live=False), "0 live completions in completed"),
    "a failed withdrawal with no live failure": (lambda s: withdrawal(s, 3)["failures"][0].update(live=False), "0 live failures in failed"),
    "an occurrence that skips one": (lambda s: withdrawal(s, 2)["completions"][0].update(occurrence=2), "occurrences are not 1 to"),
    "a sending withdrawal whose newest attempt is sent": (lambda s: withdrawal(s, 2).update(state="sending") or withdrawal(s, 2)["completions"][0].update(live=False), "sending, but its newest attempt is sent"),
    "a dead deposit counted live": (lambda s: [d for _, d in custody(s)["dispositions"] if d["kind"] == "foreign"][0].update(live=True, kind="house", account="ff010000000000000000000055534454", asset="USDT"), "USDT: U + S + H + F"),
    "an unconfirmed position that is not a position": (lambda s: s["confirmed"].update(unconfirmed={"gen": "ab", "seq": 1}), "generation"),
}


def after_an_outcome(s):
    for _, entry in engine(s)["live"]:
        entry["open"]["sealed"] = False
    engine(s).update(sealed=None, queued=[])
    s["book"].update(sealed=None)


def part_lot(s):
    account(s, 0)["funds"]["btc_available"] += 1
    custody(s)["baseline"][0][1] += 1
    custody(s)["flow"][0][1] += 1


def past_2_64(s):
    account(s, 0)["funds"]["btc_available"] += 2**64
    custody(s)["baseline"][0][1] += 2**64
    custody(s)["flow"][0][1] += 2**64


def foreign_claiming_10_24(s):
    entry = custody(s)["dispositions"][2]
    assert entry[1]["kind"] == "foreign", entry
    entry[0] = json.dumps(dict(json.loads(entry[0]), amount=str(10**24)), sort_keys=True, separators=(",", ":"))
    custody(s)["dispositions"].sort(key=lambda e: e[0])


def quarantined(s):
    credited = next(e for e in custody(s)["dispositions"] if e[1]["kind"] == "credited")
    ident = dict(json.loads(credited[0]), amount=str(2**200), txid="9a" * 32)
    entry = dict(credited[1], kind="quarantined", account=None, asset="BTC", credited_to=None)
    custody(s)["dispositions"].append([json.dumps(ident, sort_keys=True, separators=(",", ":")), entry])
    custody(s)["dispositions"].sort(key=lambda e: e[0])


def no_money(s):
    eng = engine(s)
    eng.update(live=[], gone=[], sealed=None, queued=[], fee_account=0)
    for _, st in eng["accounts"]:
        st["funds"] = {"btc_available": 0, "btc_reserved": 0, "usdt_available": 0, "usdt_reserved": 0}
    s["book"].update(sealed=None)
    s["custody"].update({k: [] for k in s["custody"]})
    s["confirmed"].update(last=None, unconfirmed=None)


TAKEN = {
    "a quarantined transfer claiming 2^200, which counts in no ledger": quarantined,
    "a foreign transfer claiming 10^24 units": foreign_claiming_10_24,
    "a gross flow of 2^126": lambda s: custody(s)["flow"][0].__setitem__(1, 2**126),
    "a failure reversed, a bump prepared, and a second failure: the first proof names only the send of its time": failed_reversed_then_bumped,
    "a state after an outcome: no sealed batch, the last frozen reference kept": after_an_outcome,
    "1 satoshi more available, a part lot, with the baseline that conserves it and the flow that covers it": part_lot,
    "an account holding 2^64 satoshis more, with the baseline and gross flow that carry it": past_2_64,
    "a state with no money: no orders, zero funds and fees, an empty custody state and no baseline": no_money,
    "the open batch between an upgrade and its first seal: version 1, no markets in force, the upgrade's waiting": lambda s: s.update(rule_version=1, markets=None),
    "an answer rejected price_range (record format 2, section 9)": lambda s: account(s, 0)["answers"][3][1]["reply"].update(reason="price_range"),
    "an answer rejected value_too_large (record format 2, section 9)": lambda s: account(s, 0)["answers"][3][1]["reply"].update(reason="value_too_large"),
    "no markets waiting": lambda s: s.__setitem__("markets_next", None),
    "markets at each lower bound": lambda s: s.__setitem__("markets", [["BTC-USDT", 1, 1, 10_000_000_000, 1, 10_000_000_000]]),
    "markets at each upper bound": lambda s: s.__setitem__("markets", [["BTC-USDT", 10_000_000, 200, 10_000_000_000, 10**14, 1]]),
    "a USDT ceiling and day equal to its rail's minimum": lambda s: s["limits"].__setitem__(3, ["USDT", 1000000, 1000000, None, None]),
    "a day of 0 and every ceiling at its hard maximum": lambda s: s["limits"].__setitem__(3, ["USDT", 10**18, 0, None, None]),
    "a net and an exchange_day of 0, and a net at its hard maximum": lambda s: [s["limits"][3].__setitem__(3, 0), s["limits"][3].__setitem__(4, 0), s["limits"][0].__setitem__(4, 2100000000000000)],
}


def amount_bytes_problems():
    sys.path.insert(0, str(HERE))
    import snapshot_encoding_4 as e4
    found = []
    for value, want in [(2**64 - 1, "1bffffffffffffffff"), (2**64, "c249010000000000000000"), (2**126, "c25040000000000000000000000000000000")]:
        try:
            got = e4.amount(value).hex()
        except e4.Refused as refused:
            got = f"refused: {refused}"
        if got != want:
            found.append(f"the amount {value} encodes as {got}, not {want}")
    try:
        e4.amount(2**126 + 1)
        found.append("the amount 2^126 + 1 encodes")
    except e4.Refused:
        pass
    return found


def run(state, out):
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as f:
        json.dump(state, f)
    return subprocess.run([sys.executable, "-I", str(ENCODER), f.name, str(out)], capture_output=True, text=True)


def dump(directory):
    """Writes every case to `directory/cases.json` for the Rust decoder's test: each state with
    `taken`, the fragment its refusal must name (or null), and, for a taken state, the oracle's
    bytes in hex."""
    cases = []
    with tempfile.TemporaryDirectory() as work:
        out = Path(work) / "out.hex"
        named = {name: (plant, None) for name, plant in CARRIED.items()}
        named.update(PLANTS)
        for name, (plant, fragment) in named.items():
            state = copy.deepcopy(STATE)
            plant(state)
            cases.append({"name": name, "state": state, "taken": False, "fragment": fragment, "hex": None})
        for name, change in [("the fixed state", lambda s: None), *TAKEN.items()]:
            state = copy.deepcopy(STATE)
            change(state)
            r = run(state, out)
            if r.returncode != 0:
                print(f"FAIL: the encoder refused {name}: {r.stdout.strip()}")
                return 1
            cases.append({"name": name, "state": state, "taken": True, "fragment": None, "hex": out.read_text().splitlines()[0]})
    with tempfile.TemporaryDirectory() as work:
        failures = mainnet_tests(Path(work) / "out.hex", cases) + rehearsal_tests(Path(work) / "out.hex", cases) + kill_switch_tests(Path(work) / "out.hex", cases)
        cases.extend(zr_cases())
        if failures:
            for failure in failures:
                print(f"FAIL: {failure}")
            return 1
    (Path(directory) / "cases.json").write_text(json.dumps(cases))
    print(f"PASS: {len(cases)} cases written to {directory}/cases.json")
    return 0


PLANTS.update({
    "mixed mainnet and test rails": (lambda s: s["rails"].insert(0, {"rail": "BTC/bitcoin", "minimum": 10000, "token": None}), "mainnet and test rails cannot be mixed"),
    "wrong mainnet Tether contract": (lambda s: s.update(rails=[{"rail": "USDT/ethereum", "minimum": 1000000, "token": "0x" + "1" * 40}]), "Tether's pinned contract"),
    "missing mainnet pilot": (lambda s: s.update(rails=[{"rail": "BTC/bitcoin", "minimum": 10000, "token": None}]), "pilot: present exactly for mainnet rails"),
    "key unknown permission": (lambda s: s["keys"]["entries"][0][1].update(permissions=["read", "write"]), "key permissions"),
    "withdraw without range": (lambda s: s["keys"]["entries"][0][1].update(ip_ranges=[]), "withdraw permission requires an IP range"),
    "key noncanonical range": (lambda s: s["keys"]["entries"][0][1].update(ip_ranges=["192.0.2.1/24"]), "canonical key IP ranges"),
    "key bad state": (lambda s: s["keys"]["entries"][0][1].update(state="active"), "not one of"),
    "duplicate creation operation": (lambda s: s["keys"]["creation_operations"].append(s["keys"]["creation_operations"][-1]), "creation operations sorted and unique"),
    "house address asset differs from its rail": (lambda s: custody(s)["house_addresses"][0].__setitem__(2, "ETH"), "house addresses: asset differs from rail"),
})
TAKEN["empty keys"] = lambda s: s.update(keys={"entries": [], "creation_operations": []})


def read_cbor(data):
    def one(i):
        if i >= len(data):
            raise ValueError("CBOR length")
        b = data[i]
        i += 1
        major, extra = b >> 5, b & 31
        if major == 7 and extra in (20, 21, 22):
            return ({20: False, 21: True, 22: None}[extra], i)
        if extra < 24:
            n = extra
        elif extra in (24, 25, 26, 27):
            width = 1 << (extra - 24)
            if i + width > len(data):
                raise ValueError("CBOR length")
            n = int.from_bytes(data[i:i + width], "big")
            i += width
        else:
            raise ValueError("CBOR head")
        if major == 0:
            return n, i
        if major in (2, 3):
            if i + n > len(data):
                raise ValueError("CBOR length")
            part = data[i:i + n]
            return (part if major == 2 else part.decode("utf-8")), i + n
        if major == 4:
            items = []
            for _ in range(n):
                item, i = one(i)
                items.append(item)
            return items, i
        if major == 5:
            items = {}
            for _ in range(n):
                key, i = one(i)
                val, i = one(i)
                if key in items:
                    raise ValueError("CBOR duplicate key")
                items[key] = val
            return items, i
        if major == 6 and n == 2:
            val, i = one(i)
            if not isinstance(val, bytes):
                raise ValueError("CBOR bignum")
            return int.from_bytes(val, "big"), i
        raise ValueError("CBOR type")
    result, end = one(0)
    if end != len(data):
        raise ValueError("CBOR trailing bytes")
    return result


def raw_cbor(v):
    if v is None:
        return b"\xf6"
    if type(v) is bool:
        return b"\xf5" if v else b"\xf4"
    if type(v) is int:
        return ENC.amount(v)
    if isinstance(v, bytes):
        return ENC.head(2, len(v)) + v
    if isinstance(v, str):
        b = v.encode()
        return ENC.head(3, len(b)) + b
    if isinstance(v, list):
        return ENC.head(4, len(v)) + b"".join(raw_cbor(x) for x in v)
    return ENC.head(5, len(v)) + b"".join(raw_cbor(k) + raw_cbor(x) for k, x in v.items())


def json_value(v):
    if isinstance(v, bytes):
        return v.hex()
    if isinstance(v, list):
        return [json_value(x) for x in v]
    if isinstance(v, dict):
        return {k: json_value(x) for k, x in v.items()}
    return v


def decode_snapshot(data):
    state = json_value(read_cbor(data))
    encoded = ENC.snapshot(state)
    ENC.consistent(state)
    ENC.custody_consistent(state)
    ENC.limits_consistent(state)
    ENC.markets_consistent(state)
    ENC.need(encoded == data, "CBOR canonical order and shortest lengths")
    return state


ZR_FIXTURES = ("pilot_eth", "house", "rehearsal_house", "ambiguous")
SEAT_LESS = "0x" + "5c" * 20


def zr_state(fixture):
    return json.loads((HERE / f"snapshot_encoding_4_{fixture}_state.json").read_text())


def zr_changes():
    """Plan 1zs slice 15 part 3's plants (3.4, merge A1): each changes one value of a fixture in plan
    1zr's form, and each is refused by the check its text names."""
    def op(s, kind, n=0):
        return [o for _, o in s["pilot"]["house_operations"] if o["kind"] == kind][n]
    def ops(s):
        return dict(s["pilot"]["house_operations"])
    def bitcoin(s):
        return next(w for _, w in s["custody"]["withdrawals"] if w["rail"].startswith("BTC/"))
    def live_completion(s):
        sweep = ops(s)[39]
        a = dict(sweep["attempts"])[1]
        sweep["completions"].append({"attempt": 1, "occurrence": 2, "txid": a["txid"], "block": {"hash": "5c" * 32, "height": 26404101}, "network_fee": 1500000000000000, "live": True, "gas": {"effective_price": 30000000000, "used": 50000}})
    def bitcoin_resolution(s):
        w = bitcoin(s)
        c = w["completions"][0]
        w["resolutions"].append({"attempt": 1, "occurrence": 1, "outcome": "paid", "block": c["block"], "network_fee": c["network_fee"], "before": "sending", "started_at": {"gen": s["position"]["gen"], "seq": 30}, "ended_at": None, "untouched": True, "gas": {"effective_price": 1, "used": 21000}})
    def execution_above(s):
        s["pilot"]["executions"][0][3].update(gas={"effective_price": 40000000000, "used": 70000}, network_fee=2800000000000000)
    def extra_sender(s):
        s["pilot"]["sender_nonces"].append(["ethereum", SEAT_LESS, 0])
        s["pilot"]["sender_nonces"].sort()
    def eth_whole(s):
        eth = next(l for l in s["custody"]["ledgers"] if l[0] == ENC.ledger_id("01", "ETH"))
        eth[1][1] += s["pilot"]["executions"][0][3]["network_fee"]
    def seat_paid(s):
        auth = next(a for a in s["pilot"]["authorizations"] if a[0] == 39)
        auth[2]["destination"] = ops(s)[39]["address"]
    return {
        "a top-up naming another top-up": ("rehearsal_house", lambda s: op(s, "top_up", 1).update(sweep=[i for i, o in s["pilot"]["house_operations"] if o["kind"] == "top_up"][0]), "a top-up's sweep is not a lower sweep on its network"),
        "a top-up on another network than its sweep": ("house", lambda s: op(s, "top_up").update(rail="ETH/ethereum-sepolia"), "a top-up's sweep is not a lower sweep on its network"),
        "a house operation whose address is not a seat address": ("house", lambda s: ops(s)[39].update(address=SEAT_LESS), "house operation: address is not a seat address of its network"),
        "a house operation whose address is the rail's token": ("house", lambda s: ops(s)[39].update(address=ENC.TETHER), "mainnet address"),
        "two house operations with one client_id": ("house", lambda s: op(s, "top_up").update(client_id=op(s, "sweep")["client_id"]), "house operations: a client_id repeated"),
        "an execution naming no operation": ("house", lambda s: s["pilot"]["executions"][0].__setitem__(0, 41), "executions: an execution names no operation the snapshot holds"),
        "an execution of a cancel attempt": ("house", lambda s: dict(ops(s)[39]["attempts"])[1].update(kind="cancel"), "executions: an execution names no prepared send or bump of its operation"),
        "a live execution beside a live completion of its attempt": ("house", live_completion, "executions: a live execution of an attempt with a live outcome"),
        "an execution fee above its attempt's bound": ("house", execution_above, "executions: an execution's network_fee is above its attempt's prepared network_fee"),
        "indices missing a network": ("house", lambda s: s["pilot"]["indices"].clear(), "indices: not one entry per Ethereum network of the rails"),
        "indices with an extra network": ("house", lambda s: s["pilot"]["indices"].append(["ethereum-sepolia", 1]), "indices: not one entry per Ethereum network of the rails"),
        "indices one off": ("house", lambda s: s["pilot"]["indices"][0].__setitem__(1, s["pilot"]["indices"][0][1] + 1), "indices: not one entry per Ethereum network of the rails"),
        "sender_nonces one off": ("house", lambda s: s["pilot"]["sender_nonces"][0].__setitem__(2, s["pilot"]["sender_nonces"][0][2] + 1), "sender_nonces: not each sender's highest nonce consumed"),
        "a sender_nonces entry for a sender with nothing consumed": ("house", extra_sender, "sender_nonces: not each sender's highest nonce consumed"),
        "a completion whose gas product is not its fee": ("house", lambda s: op(s, "top_up")["completions"][0].update(network_fee=op(s, "top_up")["completions"][0]["network_fee"] + 1), "its network fee not its gas product within the attempt's bound"),
        "an execution whose state_before is requested": ("ambiguous", lambda s: s["pilot"]["executions"][0][3].update(state_before="requested"), "execution state_before"),
        "an ambiguous withdrawal with no live failure": ("ambiguous", lambda s: [f.update(live=False) for _, w in s["custody"]["withdrawals"] for f in w["failures"] if w["state"] == "ambiguous"], "live failures in ambiguous"),
        "a gas map on a Bitcoin completion": ("pilot_eth", lambda s: bitcoin(s)["completions"][0].update(gas={"effective_price": 1, "used": 21000}), "completions: a gas map on a Bitcoin rail"),
        "a null gas on an Ethereum resolution": ("rehearsal_house", lambda s: next(o for o in [o for _, o in s["pilot"]["house_operations"]] if o["resolutions"])["resolutions"][0].update(gas=None), "gas: None is not a map"),
        "a gas map on a Bitcoin resolution": ("pilot_eth", bitcoin_resolution, "resolution: a gas map on a Bitcoin rail"),
        "a failure whose fee is not its spenders' distinct gas": ("rehearsal_house", lambda s: op(s, "top_up", 1)["failures"][0].update(network_fee=op(s, "top_up", 1)["failures"][0]["network_fee"] + 1), "a failure's network fee is not its spenders' distinct gas"),
        "the ETH house left whole after an execution": ("house", eth_whole, "ETH: U + S + H + F"),
        "a sweep's send paying a seat": ("house", seat_paid, "authorizations: a house operation's send or bump pays other than its house or its destination"),
    }


def zr_controls():
    """3.4's two controls, each a state the pilot-rules readers take: a Bitcoin resolution of an
    ambiguous withdrawal keeps record format 2's form with a null gas, and a seat's sweep holds a
    live nonce that the house's withdrawal also holds, since a nonce is reserved per sender."""
    made = zr_state("pilot_eth")
    w = next(w for _, w in made["custody"]["withdrawals"] if w["rail"].startswith("BTC/"))
    c = w["completions"][0]
    w["resolutions"].append({"attempt": 1, "occurrence": 1, "outcome": "paid", "block": c["block"], "network_fee": c["network_fee"], "before": "ambiguous", "started_at": {"gen": made["position"]["gen"], "seq": 30}, "ended_at": None, "untouched": True, "gas": None})
    return {"a Bitcoin ambiguous resolution with a null gas": made, "a seat's sweep and the house's withdrawal at one nonce": zr_state("nonce_control")}


def zr_cases():
    cases = []
    for name, (fixture, change, fragment) in zr_changes().items():
        state = zr_state(fixture)
        change(state)
        cases.append({"name": f"pilot-rules {name}", "state": state, "taken": False, "fragment": fragment, "hex": None})
    return cases


def zr_tests(out):
    failures = []
    for fixture in ZR_FIXTURES:
        r = run(zr_state(fixture), out)
        expected = (HERE / f"snapshot_encoding_4_{fixture}.hex").read_text()
        if r.returncode != 0 or out.read_text() != expected:
            failures.append(f"the {fixture} fixture does not encode to snapshot_encoding_4_{fixture}.hex: {r.stdout.strip()}")
            continue
        try:
            if decode_snapshot(bytes.fromhex(expected.splitlines()[0])) != zr_state(fixture):
                failures.append(f"the {fixture} fixture's round trip differs")
        except (ValueError, ENC.Refused) as e:
            failures.append(f"the {fixture} fixture's round trip: {e}")
    for name, (fixture, change, fragment) in zr_changes().items():
        state = zr_state(fixture)
        change(state)
        r = run(state, out)
        if r.returncode == 0 or fragment not in r.stdout:
            failures.append(f"plan 1zr plant {name}: {r.stdout.strip() or 'taken'}")
    for name, state in zr_controls().items():
        r = run(state, out)
        if r.returncode != 0:
            failures.append(f"plan 1zr control {name} is refused: {r.stdout.strip()}")
    return failures


def pilot_rules_tests(out):
    state = json.loads((HERE / "snapshot_encoding_4_pilot_eth_state.json").read_text())
    r = run(state, out)
    if r.returncode != 0 or out.read_text() != (HERE / "snapshot_encoding_4_pilot_eth.hex").read_text():
        return [f"pilot-rules fixture does not encode to snapshot_encoding_4_pilot_eth.hex: {r.stdout.strip()}"]
    failures = []
    def house(s):
        return s["pilot"]["house_operations"]
    plants = {
        "the pilot map with three of plan 1zr's four keys": (lambda s: s["pilot"].pop("sender_nonces"), "pilot: keys"),
        "a completion without its gas": (lambda s: s["custody"]["withdrawals"][1][1]["completions"][0].pop("gas"), "completions: keys"),
        "a resolution with a null gas": (lambda s: s["custody"]["withdrawals"][1][1]["resolutions"][0].update(gas=None), "gas: None is not a map"),
        "a house operation's completion without its gas": (lambda s: house(s)[0][1]["completions"][0].pop("gas"), "completions: keys"),
        "a top-up naming no sweep": (lambda s: house(s)[1][1].update(sweep=None), "a top-up names its sweep"),
        "a sweep on the ETH rail": (lambda s: house(s)[0][1].update(rail="ETH/ethereum"), "not on its asset's Ethereum rail"),
        "an execution whose network_fee is not its gas product": (lambda s: s["pilot"]["executions"][0][3].update(network_fee=1), "network_fee is not gas used times effective price"),
        "an execution without state_before": (lambda s: s["pilot"]["executions"][0][3].pop("state_before"), "execution: keys"),
        "an index 0 as the next index": (lambda s: s["pilot"]["indices"][0].__setitem__(1, 0), "next index"),
        "sender nonces out of order": (lambda s: s["pilot"]["sender_nonces"].reverse(), "sender_nonces"),
        "a failure spender without its gas": (lambda s: house(s)[1][1]["failures"][0]["proof"][0]["spenders"][0].pop("gas"), "spender: keys"),
        "gas used below 21,000": (lambda s: s["pilot"]["executions"][0][3]["gas"].update(used=20999), "gas: used below 21,000"),
        "a pilot-level time_high beside plan 1zs's two": (lambda s: s["pilot"].update(time_high=s["pilot"]["authorizations"][0][2]["time"]), "pilot: keys"),
        "plan 1zr's four without plan 1zs's deposit_day": (lambda s: s["pilot"].pop("deposit_day"), "pilot: keys"),
        "plan 1zr's four without plan 1zs's deposit_daily": (lambda s: s["pilot"].pop("deposit_daily"), "pilot: keys"),
        "plan 1zr's four and none of plan 1zs's two": (lambda s: [s["pilot"].pop(k) for k in ("deposit_day", "deposit_daily")], "pilot: keys"),
        "an authorization without its time": (lambda s: s["pilot"]["authorizations"][0][2].pop("time"), "authorization: keys"),
        "an authorization without its time_high": (lambda s: s["pilot"]["authorizations"][0][2].pop("time_high"), "authorization: keys"),
        "an authorization with time_high before time": (lambda s: s["pilot"]["authorizations"][1][2].update(time_high=s["pilot"]["authorizations"][1][2]["time"] - 1), "time_high: before its authorization's time"),
        "a deposit_day for ETH": (lambda s: s["pilot"]["deposit_day"].insert(1, ["ETH", 0]), "deposit_day asset"),
        "a deposit_day for BTC alone": (lambda s: s["pilot"]["deposit_day"].pop(), "deposit_day: not exactly BTC and USDT"),
        "a negative deposit_day": (lambda s: s["pilot"]["deposit_day"][0].__setitem__(1, -1), "amount"),
        "a deposit_daily with a zero amount": (lambda s: s["pilot"]["deposit_daily"][0].__setitem__(3, 0), "a zero amount"),
        "a deposit_daily out of order": (lambda s: s["pilot"]["deposit_daily"].insert(0, ["0000000000000000000000000000a002", "BTC", {"day": 1}, 1]), "deposit_daily"),
        "a deposit_daily for a ledger": (lambda s: s["pilot"]["deposit_daily"][0].__setitem__(0, ENC.ledger_id("02", "USDT")), "deposit_daily"),
        "a null time_high on an authorization": (lambda s: s["pilot"]["authorizations"][0][2].update(time_high=None), "time"),
    }
    def btc_failure(gas_key):
        def change(s):
            spender = {"block": {"hash": "77" * 32, "height": 870009}, "txid": "88" * 32}
            if gas_key:
                spender["gas"] = None
            dict(s["custody"]["withdrawals"])[27]["failures"].append({"occurrence": 1, "live": False, "proof": [{"attempt": 1, "spenders": [spender]}], "network_fee": 0})
        return change
    taken = copy.deepcopy(state)
    btc_failure(False)(taken)
    r = run(taken, out)
    if r.returncode != 0:
        failures.append(f"pilot-rules state with a Bitcoin failure proof in the 1c form is refused: {r.stdout.strip()}")
    plants["a Bitcoin failure spender carrying a gas key"] = (btc_failure(True), "spender: keys")
    for name, (change, fragment) in plants.items():
        changed = copy.deepcopy(state)
        change(changed)
        r = run(changed, out)
        if r.returncode == 0 or fragment not in r.stdout:
            failures.append(f"pilot-rules plant {name}: {r.stdout.strip()}")
    shared = json.loads((HERE / "snapshot_encoding_4_rehearsal_house_state.json").read_text())
    op = dict(shared["pilot"]["house_operations"])[69]
    attempts = dict(op["attempts"])
    attempts[2]["txid"] = attempts[3]["txid"]
    next(a for a in shared["pilot"]["authorizations"] if a[0] == 69 and a[1] == 2)[2]["inputs_or_nonce"] = 9
    next(e for e in shared["pilot"]["sender_nonces"] if e[1] == "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266")[2] = 9
    r = run(shared, out)
    if r.returncode != 0:
        failures.append(f"a spender txid two attempts share does not name the lower-numbered attempt: {r.stdout.strip()}")
    zs_only = json.loads((HERE / "snapshot_encoding_4_mainnet_state.json").read_text())
    zs_only["pilot"].update(deposit_day=copy.deepcopy(state["pilot"]["deposit_day"]), deposit_daily=[])
    r = run(zs_only, out)
    if r.returncode != 0:
        failures.append(f"the published mainnet state, with plan 1zs's group and plan 1zr's four, is refused: {r.stdout.strip()}")
    before_b = copy.deepcopy(zs_only)
    for k in ENC.PILOT_RULES_KEYS:
        before_b["pilot"].pop(k)
    r = run(before_b, out)
    if r.returncode == 0 or "pilot: keys" not in r.stdout:
        failures.append(f"plan 1zs's group without plan 1zr's four, the form before merge B, is not refused by pilot: keys: {r.stdout.strip()}")
    zs_only["pilot"]["deposit_daily"] = [["0000000000000000000000000000a001", "USDT", {"day": 20000}, 20000000]]
    r = run(zs_only, out)
    if r.returncode != 0:
        failures.append(f"plan 1zs's group with a day's credits is refused: {r.stdout.strip()}")
    five_key = copy.deepcopy(zs_only)
    launch = {"BTC": (1_800_000, 1_800_000, 90_000), "USDT": (1_000_000_000, 1_000_000_000, 50_000_000)}
    for entry in five_key["limits"]:
        if entry[0] in launch:
            entry[2:] = launch[entry[0]]
    r = run(five_key, out)
    if r.returncode != 0:
        failures.append(f"a five-key journal's launch caps are refused: {r.stdout.strip()}")
    for name, change in {
        "a five-key BTC net above its maximum": lambda s: next(e for e in s["limits"] if e[0] == "BTC").__setitem__(4, 450_001),
        "a five-key USDT deposit_day above its maximum": lambda s: s["pilot"]["deposit_day"][1].__setitem__(1, 100_000_001),
    }.items():
        changed = copy.deepcopy(five_key)
        change(changed)
        r = run(changed, out)
        if r.returncode == 0 or "pilot caps" not in r.stdout:
            failures.append(f"pilot caps plant {name}: {r.stdout.strip()}")
    published = json.loads((HERE / "snapshot_encoding_4_mainnet_state.json").read_text())
    def spec_1m(s):
        for k in ("deposit_day", "deposit_daily"):
            s["pilot"].pop(k)
        for _, _, a in s["pilot"]["authorizations"]:
            a.pop("time")
            a.pop("time_high")
        for _, _, w in s["pilot"]["owner_wallets"]:
            w.pop("time_high")
    def wallet(s, n):
        return s["pilot"]["owner_wallets"][n][2]
    four_key = {
        "spec 1m's pilot map without plan 1zs's group": (spec_1m, "pilot: keys"),
        "a wallet without its time_high": (lambda s: wallet(s, 1).pop("time_high"), "owner wallet: keys"),
        "an active wallet whose time_high is before its active_at": (lambda s: wallet(s, 1).update(time_high=wallet(s, 1)["active_at"] - 1), "an active wallet's time_high is before its active_at"),
        "a pending wallet whose time_high reaches its active_at": (lambda s: wallet(s, 1).update(state="pending", time_high=wallet(s, 1)["active_at"]), "a pending wallet's time_high reaches its active_at"),
        "a wallet whose time_high is before its added_time": (lambda s: wallet(s, 0).update(time_high=wallet(s, 0)["added_time"] - 1), "time_high before its added_time"),
        "a wallet's time_high above the journal's clock_high": (lambda s: wallet(s, 1).update(time_high=s["pilot"]["clock_high"] + 1), "above the journal's clock_high"),
        "an authorization's time_high above the journal's clock_high": (lambda s: s["pilot"]["authorizations"][0][2].update(time_high=s["pilot"]["clock_high"] + 1), "above the journal's clock_high"),
        "a null clock_high": (lambda s: s["pilot"].update(clock_high=None), "time: None is not"),
        "a pilot map without clock_high": (lambda s: s["pilot"].pop("clock_high"), "pilot: keys"),
        "spec 1m's pins with an empty deposit_day": (spec_1m_pins, "deposit_day: not exactly BTC and USDT"),
        "the launch caps with an empty deposit_day": (lambda s: s["pilot"].update(deposit_day=[], deposit_daily=[]), "deposit_day: not exactly BTC and USDT"),
    }
    taken_four = copy.deepcopy(published)
    taken_four["pilot"]["owner_wallets"][1][2].update(state="pending", time_high=taken_four["pilot"]["owner_wallets"][1][2]["active_at"] - 1)
    r = run(taken_four, out)
    if r.returncode != 0:
        failures.append(f"a pending wallet whose time_high is below its active_at is refused: {r.stdout.strip()}")
    for name, (change, fragment) in four_key.items():
        changed = copy.deepcopy(published)
        change(changed)
        r = run(changed, out)
        if r.returncode == 0 or fragment not in r.stdout:
            failures.append(f"four-key pilot plant {name}: {r.stdout.strip()}")
    return failures


SPEC_1M_PINS = {"BTC": [50_000, 40_000, 50_000], "USDT": [50_000_000, 50_000_000, 50_000_000]}


def spec_1m_pins(s):
    for entry in s["limits"]:
        if entry[0] in SPEC_1M_PINS:
            entry[2:] = SPEC_1M_PINS[entry[0]]
    s["pilot"].update(deposit_day=[], deposit_daily=[])


REHEARSAL = HERE / "snapshot_encoding_4_rehearsal_state.json"


def rehearsal_changes():
    def recode(part):
        def change(address):
            version, program = ENC.BECH32.decode(address[:address.rindex("1")], address)
            return ENC.BECH32.encode(part, version, program)
        return change
    def rail_of(s, asset):
        return next(r for r in s["rails"] if r["rail"].startswith(asset + "/"))
    def token(s):
        return rail_of(s, "USDT")["token"]
    def wallet(s, asset):
        return next(w for w in s["pilot"]["owner_wallets"] if w[0].startswith(asset + "/"))
    def house(s, address, asset):
        position = s["pilot"]["house_records"][0][3]
        entry = [rail_of(s, asset)["rail"], address, asset]
        s["custody"]["house_addresses"].append(entry)
        s["custody"]["house_addresses"].sort()
        s["pilot"]["house_records"].append(entry + [copy.deepcopy(position)])
        s["pilot"]["house_records"].sort(key=lambda h: h[:3])
    def btc_house(s, part):
        for entry in s["custody"]["house_addresses"] + s["pilot"]["house_records"]:
            if entry[0].startswith("BTC/"):
                entry[1] = recode(part)(entry[1])
    def seat(s, address):
        next(a for a in s["custody"]["addresses"] if a[1].startswith("USDT/"))[2] = address
    other = "0x" + "77" * 20
    return {
        "a mainnet owner wallet": (lambda s: wallet(s, "BTC").__setitem__(1, recode("bc")(wallet(s, "BTC")[1])), "mainnet address"),
        "a testnet4 owner wallet": (lambda s: wallet(s, "BTC").__setitem__(1, recode("tb")(wallet(s, "BTC")[1])), "mainnet address"),
        "a testnet4 house address": (lambda s: btc_house(s, "tb"), "mainnet address"),
        "the rail's token as a house address": (lambda s: house(s, token(s), "USDT"), "mainnet address"),
        "the rail's token as a seat address": (lambda s: seat(s, token(s)), "mainnet address"),
        "the rail's token as an owner wallet": (lambda s: wallet(s, "USDT").__setitem__(1, token(s)), "mainnet address"),
        "two owner wallets swapped": (lambda s: s["pilot"]["owner_wallets"].reverse(), "owner_wallets: keys are not sorted"),
        "two Ethereum house addresses on one network": (lambda s: (house(s, other, "ETH"), house(s, "0x" + "66" * 20, "USDT")), "Ethereum network has more than one house address"),
        "an ETH and a USDT house sharing one address": (lambda s: (house(s, other, "ETH"), house(s, other, "USDT")), None),
        "a pilot map beside a tron-nile rail": (lambda s: (s["rails"].append({"rail": "TRX/tron-nile", "minimum": 0, "token": None}), s["rails"].sort(key=lambda r: r["rail"])), "pilot: only on mainnet or rehearsal rails"),
    }


def rehearsal_tests(out, cases=None):
    state = json.loads(REHEARSAL.read_text())
    expected = (HERE / "snapshot_encoding_4_rehearsal.hex").read_text()
    r = run(state, out)
    if r.returncode != 0 or out.read_text() != expected:
        return [f"the rehearsal fixture does not encode to snapshot_encoding_4_rehearsal.hex: {r.stdout.strip()}"]
    failures = []
    try:
        if decode_snapshot(bytes.fromhex(expected.splitlines()[0])) != state:
            failures.append("rehearsal round trip differs")
    except (ValueError, ENC.Refused) as e:
        failures.append(f"rehearsal round trip: {e}")
    if not ({w[0] for w in state["pilot"]["owner_wallets"]} >= {"BTC/bitcoin-regtest", "USDT/ethereum-anvil"} and state["pilot"]["authorizations"] and state["pilot"]["deposit_daily"]):
        failures.append("the rehearsal fixture holds no wallet of each family, authorization or deposit_daily")
    for name, (change, fragment) in rehearsal_changes().items():
        changed = copy.deepcopy(state)
        change(changed)
        r = run(changed, out)
        if fragment is None:
            if r.returncode != 0:
                failures.append(f"rehearsal {name} is refused: {r.stdout.strip()}")
            elif cases is not None:
                cases.append({"name": "rehearsal " + name, "state": changed, "taken": True, "fragment": None, "hex": out.read_text().splitlines()[0]})
        elif r.returncode == 0 or fragment not in r.stdout:
            failures.append(f"rehearsal plant {name}: {r.stdout.strip() or 'taken'}")
        elif cases is not None:
            cases.append({"name": "rehearsal " + name, "state": changed, "taken": False, "fragment": fragment, "hex": None})
    return failures


def mainnet_tests(out, cases=None):
    failures = []
    def json_state(value):
        if isinstance(value, bytes):
            return value.hex()
        if isinstance(value, list):
            return [json_state(x) for x in value]
        if isinstance(value, dict):
            return {k: json_state(v) for k, v in value.items()}
        return value
    def taken(name, state):
        result = run(state, out)
        if cases is not None and result.returncode == 0:
            cases.append({"name": "mainnet " + name, "state": copy.deepcopy(state), "taken": True, "fragment": None, "hex": out.read_text().splitlines()[0], "needs": "13"})
        return result
    def planted(name, state, fragment):
        if cases is not None:
            cases.append({"name": "mainnet " + name, "state": json_state(state), "taken": False, "fragment": fragment, "hex": None, "needs": "13"})
    r = taken("extended fixture", EXTENDED)
    expected = (HERE / "snapshot_encoding_4_mainnet.hex").read_text()
    if r.returncode != 0 or out.read_text() != expected:
        return [f"mainnet fixture: {r.stdout.strip()}"]
    data = bytes.fromhex(expected.splitlines()[0])
    try:
        if decode_snapshot(data) != EXTENDED:
            failures.append("mainnet round trip differs")
    except (ValueError, ENC.Refused) as e:
        failures.append(f"mainnet round trip: {e}")
    extended_data = data
    edge_expected = (HERE / "snapshot_encoding_4_mainnet_edge.hex").read_text()
    r = taken("edge fixture", EDGE)
    if r.returncode != 0 or out.read_text() != edge_expected:
        failures.append(f"edge fixture: {r.stdout.strip()}")
    else:
        try:
            if decode_snapshot(bytes.fromhex(edge_expected.splitlines()[0])) != EDGE:
                failures.append("edge fixture round trip differs")
            if not any(r["ended_at"] is not None for _, w in EDGE["custody"]["withdrawals"] for r in w["resolutions"]):
                failures.append("edge fixture has no ended resolution")
            if not any(d["origin"] is not None and None in d["origin"] for _, d in EDGE["custody"]["dispositions"]):
                failures.append("edge fixture has no null origin")
        except (ValueError, ENC.Refused) as e:
            failures.append(f"edge fixture round trip: {e}")
    r = taken("early fixture", MAINNET)
    if r.returncode != 0:
        return failures + [f"early mainnet fixture: {r.stdout.strip()}"]
    data = bytes.fromhex(out.read_text().splitlines()[0])
    for flag in ("paused", "closing", "funding_stop"):
        changed = copy.deepcopy(MAINNET)
        changed["pilot"]["rail_flags"][0][1][flag] = True
        r = taken(f"flag {flag}", changed)
        if r.returncode != 0:
            failures.append(f"set {flag} refused: {r.stdout.strip()}")
        elif decode_snapshot(bytes.fromhex(out.read_text().splitlines()[0])) != changed:
            failures.append(f"set {flag} round trip differs")
    plants = {
        "missing wallet field": (lambda p: p["owner_wallets"][0][2].pop("state"), "owner wallet: keys"),
        "missing owner wallets": (lambda p: p.pop("owner_wallets"), "pilot: keys"),
        "wallet pair length": (lambda p: p["owner_wallets"][0].pop(), "owner_wallets:"),
        "wallet order": (lambda p: p["owner_wallets"].reverse(), "owner_wallets: keys are not sorted"),
        "wallet state": (lambda p: p["owner_wallets"][0][2].update(state="lost"), "wallet state"),
        "wallet recovery length": (lambda p: p["owner_wallets"][0][2].update(recovery=b"x"), "generation"),
        "wallet time": (lambda p: p["owner_wallets"][0][2].update(active_at="tomorrow"), "time"),
        "wallet event missing": (lambda p: p["owner_wallets"][0][2]["events"][0].pop("position"), "wallet event: keys"),
        "wallet event kind": (lambda p: p["owner_wallets"][0][2]["events"][0].update(kind="other"), "wallet event kind"),
        "wallet event position length": (lambda p: p["owner_wallets"][0][2]["events"][0]["position"].update(gen=b"x"), "generation"),
        "wallet address": (lambda p: p["owner_wallets"][0].__setitem__(1, "invalid"), "address"),
        "missing enrolled": (lambda p: p.pop("enrolled"), "pilot: keys"),
        "enrolled order": (lambda p: p["enrolled"].reverse(), "enrolled: keys are not sorted"),
        "enrolled seat": (lambda p: p["enrolled"][0].__setitem__(0, "guest"), "seat"),
        "enrolled account length": (lambda p: p["enrolled"][0].__setitem__(1, b"x"), "account"),
        "enrolled pair length": (lambda p: p["enrolled"][0].pop(), "enrolled:"),
        "missing flags": (lambda p: p.pop("rail_flags"), "pilot: keys"),
        "flags order": (lambda p: p["rail_flags"].reverse(), "rail flags: keys are not sorted"),
        "flags pair length": (lambda p: p["rail_flags"][0].pop(), "rail flags:"),
        "missing paused": (lambda p: p["rail_flags"][0][1].pop("paused"), "rail flags: keys"),
        "bad paused": (lambda p: p["rail_flags"][0][1].update(paused=1), "rail paused"),
        "missing closing": (lambda p: p["rail_flags"][0][1].pop("closing"), "rail flags: keys"),
        "bad closing": (lambda p: p["rail_flags"][0][1].update(closing=1), "rail closing"),
        "missing funding stop": (lambda p: p["rail_flags"][0][1].pop("funding_stop"), "rail flags: keys"),
        "bad funding stop": (lambda p: p["rail_flags"][0][1].update(funding_stop=1), "rail funding_stop"),
        "missing house records": (lambda p: p.pop("house_records"), "pilot: keys"),
        "house order": (lambda p: p["house_records"].reverse(), "house records: keys are not sorted"),
        "house pair length": (lambda p: p["house_records"][0].pop(), "house records:"),
        "house position length": (lambda p: p["house_records"][0][3].update(gen=b"x"), "generation"),
        "house address": (lambda p: p["house_records"][0].__setitem__(1, "invalid"), "address"),
        "missing authorizations": (lambda p: p.pop("authorizations"), "pilot: keys"),
        "authorization duplicate": (lambda p: p["authorizations"].append(copy.deepcopy(p["authorizations"][0])), "authorizations: keys are not sorted"),
        "authorization pair length": (lambda p: p["authorizations"][0].pop(), "authorizations:"),
        "authorization id": (lambda p: p["authorizations"][0].__setitem__(0, 0), "seq"),
        "authorization attempt": (lambda p: p["authorizations"][0].__setitem__(1, 0), "attempt"),
        "authorization missing kind": (lambda p: p["authorizations"][0][2].pop("kind"), "authorization: keys"),
        "authorization kind": (lambda p: p["authorizations"][0][2].update(kind="sweep"), "authorization kind"),
        "authorization destination": (lambda p: p["authorizations"][0][2].update(destination="invalid"), "address"),
        "authorization amount": (lambda p: p["authorizations"][0][2].update(amount="20"), "amount"),
        "authorization inputs": (lambda p: p["authorizations"][0][2].update(inputs_or_nonce=[]), "authorization outpoints"),
        "authorization outpoint length": (lambda p: p["authorizations"][0][2]["inputs_or_nonce"][0].update(txid=b"x"), "txid"),
        "authorization vout": (lambda p: p["authorizations"][0][2]["inputs_or_nonce"][0].update(vout=2**32), "vout"),
        "authorization fence": (lambda p: p["authorizations"][0][2].update(fence=0), "authorization fence"),
        "authorization position": (lambda p: p["authorizations"][0][2]["position"].update(gen=b"x"), "generation"),
        "authorization live": (lambda p: p["authorizations"][0][2].update(live=1), "authorization live"),
        "missing highest fence": (lambda p: p.pop("highest_fence"), "pilot: keys"),
        "highest fence": (lambda p: p.update(highest_fence=0), "highest fence"),
        "authorization above highest": (lambda p: p.update(highest_fence=1), "fence exceeds highest fence"),
    }
    for key in ("state", "active_at", "added_time", "recovery", "events"):
        plants[f"missing wallet {key}"] = (lambda p, key=key: p["owner_wallets"][0][2].pop(key), "owner wallet: keys")
    for key in ("kind", "position", "recovery"):
        plants[f"missing wallet event {key}"] = (lambda p, key=key: p["owner_wallets"][0][2]["events"][0].pop(key), "wallet event: keys")
    for key in ("kind", "destination", "amount", "inputs_or_nonce", "fence", "position", "live"):
        plants[f"missing authorization {key}"] = (lambda p, key=key: p["authorizations"][0][2].pop(key), "authorization: keys")
    for name, (plant, check) in plants.items():
        raw = read_cbor(data)
        plant(raw["pilot"])
        planted(name, raw, check)
        try:
            decode_snapshot(raw_cbor(raw))
            failures.append(f"mainnet bytes: {name} accepted")
        except (ValueError, ENC.Refused) as e:
            if check not in str(e):
                failures.append(f"mainnet bytes: {name} refused by {e}, expected {check}")
    pins = read_cbor(data)
    spec_1m_pins(pins)
    planted("pins with an empty deposit_day", pins, "deposit_day: not exactly BTC and USDT")
    try:
        decode_snapshot(raw_cbor(pins))
        failures.append("mainnet bytes: spec 1m's pins with an empty deposit_day accepted")
    except (ValueError, ENC.Refused) as e:
        if "deposit_day: not exactly BTC and USDT" not in str(e):
            failures.append(f"mainnet bytes: spec 1m's pins with an empty deposit_day refused by {e}")
    new_plants = {
        "missing resolution": (lambda s: s["custody"]["withdrawals"][1][1].pop("resolutions"), "withdrawal: keys"),
        "duplicate resolution": (lambda s: s["custody"]["withdrawals"][1][1]["resolutions"].append(copy.deepcopy(s["custody"]["withdrawals"][1][1]["resolutions"][0])), "resolutions: entries are not rising"),
        "resolution outcome": (lambda s: s["custody"]["withdrawals"][1][1]["resolutions"][0].update(outcome="unknown"), "resolution outcome"),
        "resolution occurrence": (lambda s: s["custody"]["withdrawals"][1][1]["resolutions"][0].update(occurrence=0), "occurrence"),
        "resolution attempt": (lambda s: s["custody"]["withdrawals"][1][1]["resolutions"][0].update(attempt=0), "attempt"),
        "resolution block length": (lambda s: s["custody"]["withdrawals"][1][1]["resolutions"][0]["block"].update(hash=b"x"), "block hash"),
        "resolution fee": (lambda s: s["custody"]["withdrawals"][1][1]["resolutions"][0].update(network_fee="bad"), "amount"),
        "resolution before": (lambda s: s["custody"]["withdrawals"][1][1]["resolutions"][0].update(before="requested"), "resolution before"),
        "resolution start length": (lambda s: s["custody"]["withdrawals"][1][1]["resolutions"][0]["started_at"].update(gen=b"x"), "generation"),
        "resolution end length": (lambda s: s["custody"]["withdrawals"][1][1]["resolutions"][0].update(ended_at={"gen":b"x", "seq":45}), "generation"),
        "resolution untouched": (lambda s: s["custody"]["withdrawals"][1][1]["resolutions"][0].update(untouched=1), "resolution untouched"),
        "resolution end order": (lambda s: s["custody"]["withdrawals"][1][1]["resolutions"][0].update(ended_at={"gen": bytes.fromhex(EXTENDED["position"]["gen"]), "seq":43}), "resolution positions"),
        "missing newest broadcast": (lambda s: s["custody"]["withdrawals"][0][1].pop("newest_broadcast"), "withdrawal: keys"),
        "broadcast pair length": (lambda s: s["custody"]["withdrawals"][0][1]["newest_broadcast"][0].pop(), "newest broadcast"),
        "broadcast newest result": (lambda s: s["custody"]["withdrawals"][0][1]["newest_broadcast"][0].__setitem__(1, "pending"), "newest broadcast result"),
        "broadcast wrong newest": (lambda s: s["custody"]["withdrawals"][0][1]["newest_broadcast"][0].__setitem__(1, "unknown"), "newest broadcast does not match"),
        "duplicate newest broadcast": (lambda s: s["custody"]["withdrawals"][0][1]["newest_broadcast"].append(copy.deepcopy(s["custody"]["withdrawals"][0][1]["newest_broadcast"][0])), "newest broadcast: keys are not sorted"),
        "missing launch hash": (lambda s: s["pilot"].pop("launch_hash"), "pilot: keys"),
        "launch hash length": (lambda s: s["pilot"].update(launch_hash=b"x"), "launch hash"),
    }
    for key in ("attempt", "occurrence", "outcome", "block", "network_fee", "before", "started_at", "ended_at", "untouched"):
        new_plants[f"missing resolution {key}"] = (lambda s, key=key: s["custody"]["withdrawals"][1][1]["resolutions"][0].pop(key), "resolution: keys")
    for key in ("rail", "reason", "origin", "inventory_origin"):
        new_plants[f"missing disposition {key}"] = (lambda s, key=key: s["custody"]["dispositions"][0][1].pop(key), "disposition: keys")
    def suspense(s, reason):
        return next(d for _, d in s["custody"]["dispositions"] if d["reason"] == reason)
    new_plants.update({
        "disposition rail": (lambda s: suspense(s, "rail_stopped").update(rail="BAD"), "rail:"),
        "disposition reason": (lambda s: suspense(s, "rail_stopped").update(reason="bad"), "disposition reason"),
        "disposition origin length": (lambda s: suspense(s, "rail_stopped").update(origin=[]), "origin: empty"),
        "disposition origin address": (lambda s: suspense(s, "rail_stopped").update(origin=["bad"]), "address:"),
        "disposition origin order": (lambda s: suspense(s, "rail_stopped").update(origin=["0x" + "f" * 40, "0x" + "1" * 40]), "origin: addresses not sorted"),
        "disposition verdict": (lambda s: suspense(s, "rail_stopped").update(inventory_origin=1), "inventory origin"),
        "disposition null origin": (lambda s: suspense(s, "rail_stopped").update(origin=[None]), "Ethereum origin"),
        "disposition false verdict": (lambda s: suspense(s, "rail_stopped").update(inventory_origin=False), "requires inventory origin"),
    })
    for name, (plant, check) in new_plants.items():
        raw = read_cbor(extended_data)
        plant(raw)
        planted(name, raw, check)
        try:
            decode_snapshot(raw_cbor(raw))
            failures.append(f"group 3 bytes: {name} accepted")
        except (ValueError, ENC.Refused) as e:
            if check not in str(e):
                failures.append(f"group 3 bytes: {name} refused by {e}, expected {check}")
    for name, target in [("resolution", lambda x: x["custody"]["withdrawals"][1][1]["resolutions"]), ("disposition", lambda x: x["custody"]["dispositions"][0])]:
        raw = read_cbor(extended_data)
        container = target(raw)
        index = 0 if name == "resolution" else 1
        container[index] = dict(reversed(list(container[index].items())))
        try:
            decode_snapshot(raw_cbor(raw))
            failures.append(f"reordered {name} bytes accepted")
        except ENC.Refused as e:
            if "CBOR canonical order" not in str(e):
                failures.append(f"reordered {name} bytes refused by {e}")
    reopened = copy.deepcopy(EXTENDED)
    reopened["position"]["seq"] = 49
    rw = reopened["custody"]["withdrawals"][1][1]
    rw["state"] = "in_flight"
    rw["completions"][0]["live"] = False
    rw["resolutions"][0].update(ended_at={"gen": reopened["position"]["gen"], "seq": 49}, untouched=False)
    reopened["pilot"]["authorizations"][1][2]["live"] = True
    reopened["pilot"]["sender_nonces"] = []
    reopened["custody"]["held"] = [[rw["account"], "USDT", rw["amount"]]]
    reopened["custody"]["ledgers"] = [x for x in reopened["custody"]["ledgers"] if not x[0].endswith("455448")]
    next(x for x in reopened["custody"]["net"] if x[0] == "USDT")[1][1] += rw["amount"]
    next(x for x in reopened["custody"]["flow"] if x[0] == "USDT")[1] += rw["amount"]
    next(x for x in reopened["custody"]["flow"] if x[0] == "ETH")[1] *= 2
    r = taken("ended resolution", reopened)
    if r.returncode != 0:
        failures.append(f"ended resolution refused: {r.stdout.strip()}")
    elif decode_snapshot(bytes.fromhex(out.read_text().splitlines()[0])) != reopened:
        failures.append("ended resolution round trip differs")
    not_paid = copy.deepcopy(EXTENDED)
    nw = not_paid["custody"]["withdrawals"][1][1]
    nw["state"] = "in_flight"
    nw["completions"] = []
    nw["resolutions"][0]["outcome"] = "not_paid"
    not_paid["custody"]["held"] = [[nw["account"], "USDT", nw["amount"]]]
    next(x for x in not_paid["custody"]["net"] if x[0] == "USDT")[1][1] += nw["amount"]
    next(x for x in not_paid["custody"]["flow"] if x[0] == "USDT")[1] -= nw["amount"]
    r = taken("not-paid resolution", not_paid)
    if r.returncode != 0:
        failures.append(f"not-paid resolution refused: {r.stdout.strip()}")
    elif decode_snapshot(bytes.fromhex(out.read_text().splitlines()[0])) != not_paid:
        failures.append("not-paid resolution round trip differs")
    resolved_again = copy.deepcopy(EXTENDED)
    aw = resolved_again["custody"]["withdrawals"][1][1]
    old = copy.deepcopy(aw["resolutions"][0])
    old.update(outcome="not_paid", started_at={"gen": resolved_again["position"]["gen"], "seq": 42}, ended_at={"gen": resolved_again["position"]["gen"], "seq": 43}, untouched=False)
    aw["resolutions"][0]["occurrence"] = 2
    aw["resolutions"].insert(0, old)
    aw["completions"][0]["occurrence"] = 2
    next(x for x in resolved_again["custody"]["flow"] if x[0] == "ETH")[1] *= 3
    r = taken("repeated resolution", resolved_again)
    if r.returncode != 0:
        failures.append(f"resolved, reopened and resolved again refused: {r.stdout.strip()}")
    elif decode_snapshot(bytes.fromhex(out.read_text().splitlines()[0])) != resolved_again:
        failures.append("repeated resolution round trip differs")
    null_origin = copy.deepcopy(EXTENDED)
    null_origin["position"]["seq"] = 49
    name, entry = next((n, d) for n, d in null_origin["custody"]["dispositions"] if d["rail"] == "BTC/bitcoin")
    ident = json.loads(name)
    ident.update(amount="10000", txid="44" * 32)
    entry = copy.deepcopy(entry)
    entry.update(kind="suspense", account="ff020000000000000000000000425443", reason="unknown_origin", origin=[None], inventory_origin=False)
    null_origin["custody"]["dispositions"].append([json.dumps(ident, sort_keys=True, separators=(",", ":")), entry])
    null_origin["custody"]["dispositions"].sort(key=lambda x: x[0])
    null_origin["custody"]["ledgers"].append(["ff020000000000000000000000425443", [False, 10000]])
    null_origin["custody"]["ledgers"].sort()
    next(x for x in null_origin["custody"]["flow"] if x[0] == "BTC")[1] += 10000
    r = taken("null origin", null_origin)
    if r.returncode != 0:
        failures.append(f"null origin refused: {r.stdout.strip()}")
    elif decode_snapshot(bytes.fromhex(out.read_text().splitlines()[0])) != null_origin:
        failures.append("null origin round trip differs")
    else:
        raw = read_cbor(bytes.fromhex(out.read_text().splitlines()[0]))
        unknown = next(d for _, d in raw["custody"]["dispositions"] if d["rail"] == "BTC/bitcoin" and d["reason"] == "unknown_origin")
        unknown["origin"] = [None, None]
        planted("duplicate null origin", raw, "null must be unique")
        try:
            decode_snapshot(raw_cbor(raw))
            failures.append("duplicate null origin accepted")
        except ENC.Refused as e:
            if "null must be unique" not in str(e):
                failures.append(f"duplicate null origin refused by {e}")
    try:
        decode_snapshot(data[:-1])
        failures.append("truncated mainnet bytes accepted")
    except ValueError as e:
        if "CBOR length" not in str(e):
            failures.append(f"truncated bytes refused by {e}")
    reordered = read_cbor(data)
    reordered["pilot"] = dict(reversed(list(reordered["pilot"].items())))
    try:
        decode_snapshot(raw_cbor(reordered))
        failures.append("reordered pilot map bytes accepted")
    except ENC.Refused as e:
        if "CBOR canonical order" not in str(e):
            failures.append(f"reordered pilot map refused by {e}")
    for name, path in [
        ("wallet", ["owner_wallets", 0, 2]),
        ("wallet event", ["owner_wallets", 0, 2, "events", 0]),
        ("rail flags", ["rail_flags", 0, 1]),
        ("authorization", ["authorizations", 0, 2]),
        ("outpoint", ["authorizations", 0, 2, "inputs_or_nonce", 0]),
    ]:
        reordered = read_cbor(data)
        parent = reordered["pilot"]
        for key in path[:-1]:
            parent = parent[key]
        parent[path[-1]] = dict(reversed(list(parent[path[-1]].items())))
        try:
            decode_snapshot(raw_cbor(reordered))
            failures.append(f"reordered {name} bytes accepted")
        except ENC.Refused as e:
            if "CBOR canonical order" not in str(e):
                failures.append(f"reordered {name} refused by {e}")
    gap = copy.deepcopy(MAINNET)
    w = gap["custody"]["withdrawals"][0][1]
    first = gap["pilot"]["authorizations"][0][2]
    second = copy.deepcopy(first)
    second.update(kind="cancel", destination=gap["custody"]["house_addresses"][0][1], amount=0, position={"gen": gap["position"]["gen"], "seq": 30})
    gap["position"]["seq"] = 31
    gap["pilot"]["authorizations"].append([27, 2, second])
    w["state"] = "sending"
    _, program = ENC.BECH32.decode("bc", second["destination"])
    script = bytes([0, len(program)]) + bytes(program)
    outpoint = second["inputs_or_nonce"][0]
    transaction = bytes.fromhex("0200000001") + bytes.fromhex(outpoint["txid"])[::-1] + outpoint["vout"].to_bytes(4, "little") + bytes.fromhex("00fdffffff01") + (28000).to_bytes(8, "little") + bytes([len(script)]) + script + bytes(4)
    tx_hash = hashlib.sha256(hashlib.sha256(transaction).digest()).digest()[::-1].hex()
    w["attempts"] = [[2, {"kind": "cancel", "tx": transaction.hex(), "txid": tx_hash, "network_fee": 2000, "change": None, "expiry": None, "sent": False}]]
    r = taken("gapped prepared attempts", gap)
    if r.returncode != 0:
        failures.append(f"unprepared authorization followed by prepared cancel refused: {r.stdout.strip()}")
    else:
        try:
            if decode_snapshot(bytes.fromhex(out.read_text().splitlines()[0])) != gap:
                failures.append("gapped prepared attempts round trip differs")
        except (ValueError, ENC.Refused) as e:
            failures.append(f"gapped prepared attempts round trip: {e}")
    failed = copy.deepcopy(MAINNET)
    failed["position"]["seq"] = 31
    failed["pilot"]["authorizations"][0][2]["live"] = False
    w = failed["custody"]["withdrawals"][0][1]
    w["state"] = "failed"
    w["failures"] = [{"occurrence": 1, "live": True, "proof": [{"attempt": 1, "spenders": [{"block": {"hash": "22" * 32, "height": 870002}, "txid": "33" * 32}]}], "network_fee": 0}]
    failed["custody"]["held"] = []
    next(a for key, a in failed["book"]["engine"]["accounts"] if key == w["account"])["funds"]["btc_available"] = 30000
    r = taken("unprepared attempt failure", failed)
    if r.returncode != 0:
        failures.append(f"failure of an unprepared authorized attempt refused: {r.stdout.strip()}")
    else:
        try:
            if decode_snapshot(bytes.fromhex(out.read_text().splitlines()[0])) != failed:
                failures.append("failure of unprepared attempt round trip differs")
        except (ValueError, ENC.Refused) as e:
            failures.append(f"failure of unprepared attempt round trip: {e}")
    ethereum = copy.deepcopy(MAINNET)
    ethereum["position"]["seq"] = 32
    btc_w = ethereum["custody"]["withdrawals"][0][1]
    acct = btc_w["account"]
    dest = next(a for r, a, _ in ethereum["pilot"]["owner_wallets"] if r == "USDT/ethereum")
    ew = {"account": acct, "rail": "USDT/ethereum", "to": dest, "amount": 1000000, "fee": 0, "client_id": 2, "state": "requested", "attempts": [], "broadcasts": [], "completions": [], "paid_twice": [], "failures": [], "newest_broadcast": [], "resolutions": []}
    ethereum["custody"]["withdrawals"].append([30, ew])
    ethereum["custody"]["client_ids"].append([acct, 2, 30])
    ethereum["custody"]["held"].append([acct, "USDT", 1000000])
    day = ethereum["custody"]["daily"][0][2]["day"]
    ethereum["custody"]["daily"].append([acct, "USDT", {"day": day, "amount": 1000000}])
    ethereum["custody"]["exchange_daily"].append(["USDT", {"day": day, "amount": 1000000}])
    next(a for key, a in ethereum["book"]["engine"]["accounts"] if key == acct)["funds"]["usdt_available"] -= 1000000
    ethereum["pilot"]["authorizations"].append([30, 1, {"kind": "send", "destination": dest, "amount": 1000000, "inputs_or_nonce": 7, "fence": 3, "position": {"gen": ethereum["position"]["gen"], "seq": 31}, "time": ethereum["pilot"]["owner_wallets"][0][2]["time_high"], "time_high": ethereum["pilot"]["owner_wallets"][0][2]["time_high"], "live": True}])
    ethereum["pilot"]["highest_fence"] = 3
    r = taken("Ethereum authorization", ethereum)
    if r.returncode != 0:
        failures.append(f"Ethereum authorization refused: {r.stdout.strip()}")
    else:
        eth_data = bytes.fromhex(out.read_text().splitlines()[0])
        try:
            if decode_snapshot(eth_data) != ethereum:
                failures.append("Ethereum authorization round trip differs")
        except (ValueError, ENC.Refused) as e:
            failures.append(f"Ethereum authorization round trip: {e}")
        raw = read_cbor(eth_data)
        raw["pilot"]["authorizations"][1][2]["inputs_or_nonce"] = []
        planted("Ethereum authorization outpoints", raw, "authorization outpoints")
        try:
            decode_snapshot(raw_cbor(raw))
            failures.append("Ethereum authorization with outpoints accepted")
        except ENC.Refused as e:
            if "authorization outpoints" not in str(e):
                failures.append(f"Ethereum authorization outpoints refused by {e}")
    return failures


SEAT_A = "0000000000000000000000000000a001"
SEAT_B = "0000000000000000000000000000a002"


def held_state():
    """The published mainnet state at record 48 with its live rail_stopped entry held for its bound
    seat: plan 1zt's held grammar on an object, which no record makes until slice 2."""
    s = copy.deepcopy(EXTENDED)
    ident = next(i for i, d in s["custody"]["dispositions"] if d["reason"] == "rail_stopped")
    s["pilot"]["held"] = [[{"gen": s["position"]["gen"], "seq": 40}, ident, 1, SEAT_A]]
    return s


def kill_switch_changes():
    """Plan 1zt's four pilot keys: (fixture, change, fragment); a fragment of None is a state the
    oracle takes."""
    def p(s):
        return s["pilot"]
    def ident(s, reason):
        return next(i for i, d in s["custody"]["dispositions"] if d["reason"] == reason)
    def credited(s):
        return next(i for i, d in s["custody"]["dispositions"] if d["kind"] == "credited")
    counted = "switch_nonces: the stops are not the resumes plus the active stops"
    changes = {
        "the kill-switch fixture with a resumed halt": ("kill_switches", lambda s: (p(s)["kill_switches"].update(market_halt=None), p(s)["switch_nonces"]["resume"].append("ff" * 16)), None),
        "a pilot map without kill_switches": ("kill_switches", lambda s: p(s).pop("kill_switches"), "pilot: keys"),
        "a pilot map without switch_nonces": ("kill_switches", lambda s: p(s).pop("switch_nonces"), "pilot: keys"),
        "a pilot map without held": ("kill_switches", lambda s: p(s).pop("held"), "pilot: keys"),
        "a pilot map without certification_profile": ("kill_switches", lambda s: p(s).pop("certification_profile"), "pilot: keys"),
        "a pilot map with a fifth switch key": ("kill_switches", lambda s: p(s).update(kill_switch=None), "pilot: keys"),
        "kill_switches without withdrawals_stop": ("kill_switches", lambda s: p(s)["kill_switches"].pop("withdrawals_stop"), "kill_switches: keys"),
        "switch_nonces without resume": ("kill_switches", lambda s: p(s)["switch_nonces"].pop("resume"), "switch_nonces: keys"),
        "an active stop after the snapshot": ("kill_switches", lambda s: p(s)["kill_switches"]["market_halt"]["position"].update(seq=s["position"]["seq"] + 1), "kill_switches: an active stop after the snapshot"),
        "two switches at one stop": ("kill_switches", lambda s: p(s)["kill_switches"]["deposits_stop"].update(position=copy.deepcopy(p(s)["kill_switches"]["market_halt"]["position"])), "kill_switches: two switches share one stop"),
        "an omitted active stop": ("kill_switches", lambda s: p(s)["kill_switches"].update(deposits_stop=None), counted),
        "an omitted stop nonce": ("kill_switches", lambda s: p(s)["switch_nonces"]["stop"].pop(), counted),
        "an extra resume nonce": ("kill_switches", lambda s: p(s)["switch_nonces"]["resume"].append("ff" * 16), counted),
        "stop nonces out of order": ("kill_switches", lambda s: p(s)["switch_nonces"]["stop"].reverse(), "switch nonces: entries are not rising and unique"),
        "a repeated resume nonce": ("kill_switches", lambda s: p(s)["switch_nonces"]["resume"].append(p(s)["switch_nonces"]["resume"][0]), "switch nonces: entries are not rising and unique"),
        "a switch nonce of 15 bytes": ("kill_switches", lambda s: p(s)["switch_nonces"]["stop"].__setitem__(0, "00" * 15), "switch nonce"),
        "a null certification_profile": ("kill_switches", lambda s: p(s).update(certification_profile=None), "certification_profile"),
        "a kill switch at seq 0": ("kill_switches", lambda s: p(s)["kill_switches"]["market_halt"]["position"].update(seq=0), "seq"),
        "a kill switch that is not a map": ("kill_switches", lambda s: p(s)["kill_switches"].update(market_halt=5), "kill_switches market_halt"),
        "a kill switch whose position is not a position": ("kill_switches", lambda s: p(s)["kill_switches"]["market_halt"].update(position=5), "position"),
        "a market halt of another book": ("kill_switches", lambda s: p(s)["kill_switches"]["market_halt"].update(book="ETH-USDT"), "kill_switches: market_halt's book"),
        "a market halt without its book": ("kill_switches", lambda s: p(s)["kill_switches"]["market_halt"].pop("book"), "kill_switches market_halt: keys"),
        "a deposits stop of one rail": ("kill_switches", lambda s: p(s)["kill_switches"]["deposits_stop"].update(rail="BTC/bitcoin"), "kill_switches: a stop's rail"),
        "a withdrawals stop with a book": ("kill_switches", lambda s: p(s)["kill_switches"]["withdrawals_stop"].update(book="BTC-USDT"), "kill_switches withdrawals_stop: keys"),
        "the rehearsal kill-switch fixture as a certification profile": ("kill_switches_rehearsal", lambda s: p(s).update(certification_profile=True), None),
        "a held arrival for its bound seat": ("held", lambda s: None, None),
        "a held arrival for another seat": ("held", lambda s: p(s)["held"][0].__setitem__(3, SEAT_B), "held: its seat is not the address's bound seat"),
        "a held over_limit entry": ("held", lambda s: p(s)["held"][0].__setitem__(1, ident(s, "over_limit")), "held: not a live, uncredited rail_stopped suspense entry"),
        "a held credit": ("held", lambda s: p(s)["held"][0].__setitem__(1, credited(s)), "held: not a live, uncredited rail_stopped suspense entry"),
        "a held arrival at another occurrence": ("held", lambda s: p(s)["held"][0].__setitem__(2, 2), "held: not a live, uncredited rail_stopped suspense entry"),
        "a held arrival credited out": ("held", lambda s: dict(s["custody"]["dispositions"])[p(s)["held"][0][1]].update(credited_to=SEAT_A), "held: not a live, uncredited rail_stopped suspense entry"),
        "a held arrival after the snapshot": ("held", lambda s: p(s)["held"][0][0].update(seq=s["position"]["seq"] + 1), "held: a disposition after the snapshot"),
        "an identity held twice": ("held", lambda s: p(s)["held"].append([{"gen": s["position"]["gen"], "seq": 41}] + p(s)["held"][0][1:]), "held: an identity is held twice"),
        "held arrivals out of order": ("held", lambda s: p(s)["held"].insert(0, [{"gen": s["position"]["gen"], "seq": 41}, ident(s, "over_limit"), 1, SEAT_A]), "held: entries are not rising and unique"),
        "a held entry of three": ("held", lambda s: p(s)["held"][0].pop(), "held: not an array of [position, identity, occurrence, seat]"),
        "a held identity that is not canonical": ("held", lambda s: p(s)["held"][0].__setitem__(1, " " + p(s)["held"][0][1]), "identity"),
    }
    return changes


RESTORED_LATER = {
    "a held arrival for its bound seat": "plan 1zt slice 2",
    "the rehearsal kill-switch fixture as a certification profile": "plan 1zt slice 1",
}


def kill_switch_state(fixture):
    if fixture == "held":
        return held_state()
    return json.loads((HERE / f"snapshot_encoding_4_{fixture}_state.json").read_text())


def kill_switch_tests(out, cases=None):
    failures = []
    for fixture in ("kill_switches", "kill_switches_rehearsal", "kill_switches_recovered"):
        state = kill_switch_state(fixture)
        expected = (HERE / f"snapshot_encoding_4_{fixture}.hex").read_text()
        r = run(state, out)
        if r.returncode != 0 or out.read_text() != expected:
            failures.append(f"the {fixture} fixture does not encode to snapshot_encoding_4_{fixture}.hex: {r.stdout.strip()}")
            continue
        try:
            if decode_snapshot(bytes.fromhex(expected.splitlines()[0])) != state:
                failures.append(f"the {fixture} round trip differs")
        except (ValueError, ENC.Refused) as e:
            failures.append(f"the {fixture} round trip: {e}")
        if cases is not None:
            cases.append({"name": f"kill switch {fixture} fixture", "state": state, "taken": True, "fragment": None, "hex": expected.splitlines()[0]})
    switches = kill_switch_state("kill_switches")["pilot"]["kill_switches"]
    if not all(switches.values()):
        failures.append("the kill-switch fixture does not hold all three switches on")
    for name, (fixture, change, fragment) in kill_switch_changes().items():
        state = kill_switch_state(fixture)
        change(state)
        r = run(state, out)
        if fragment is None:
            if r.returncode != 0:
                failures.append(f"kill switch {name} is refused: {r.stdout.strip()}")
                continue
            try:
                if decode_snapshot(bytes.fromhex(out.read_text().splitlines()[0])) != state:
                    failures.append(f"kill switch {name}: round trip differs")
            except (ValueError, ENC.Refused) as e:
                failures.append(f"kill switch {name}: round trip: {e}")
            if cases is not None:
                case = {"name": "kill switch " + name, "state": state, "taken": True, "fragment": None, "hex": out.read_text().splitlines()[0]}
                if name in RESTORED_LATER:
                    case["restore_later"] = RESTORED_LATER[name]
                cases.append(case)
        elif r.returncode == 0 or fragment not in r.stdout:
            failures.append(f"kill switch plant {name}: {r.stdout.strip() or 'taken'}")
        elif cases is not None:
            cases.append({"name": "kill switch " + name, "state": state, "taken": False, "fragment": fragment, "hex": None})
    return failures


def main():
    if len(sys.argv) == 3 and sys.argv[1] == "--dump":
        return dump(sys.argv[2])
    failures = amount_bytes_problems()
    with tempfile.TemporaryDirectory() as work:
        out = Path(work) / "out.hex"
        failures.extend(mainnet_tests(out))
        failures.extend(pilot_rules_tests(out))
        failures.extend(zr_tests(out))
        failures.extend(rehearsal_tests(out))
        failures.extend(kill_switch_tests(out))
        r = run(STATE, out)
        if r.returncode != 0 or out.read_text() != (HERE / "snapshot_encoding_4.hex").read_text():
            failures.append(f"the fixed state does not encode to the committed snapshot_encoding_4.hex: {r.stdout.strip()}")
        else:
            try:
                if decode_snapshot(bytes.fromhex(out.read_text().splitlines()[0])) != STATE:
                    failures.append("test-journal round trip differs")
            except (ValueError, ENC.Refused) as e:
                failures.append(f"test-journal round trip: {e}")
        cases = {name: (plant, None) for name, plant in CARRIED.items()}
        cases.update(PLANTS)
        for name, (plant, fragment) in cases.items():
            state = copy.deepcopy(STATE)
            plant(state)
            r = run(state, Path(work) / "planted.hex")
            if "Traceback" in r.stderr:
                failures.append(f"the encoder crashed on a state with {name}: {r.stderr.strip().splitlines()[-1]}")
            elif r.returncode == 0 or not r.stdout.startswith("FAIL:"):
                failures.append(f"the encoder took a state with {name}")
            elif fragment is not None and fragment not in r.stdout:
                failures.append(f"the encoder refused a state with {name}, but not for it: {r.stdout.strip()}")
        for name, change in TAKEN.items():
            state = copy.deepcopy(STATE)
            change(state)
            r = run(state, Path(work) / "taken.hex")
            if r.returncode != 0:
                failures.append(f"the encoder refused {name}: {r.stdout.strip()} {r.stderr.strip()[-200:]}")
    for f in failures:
        print(f"FAIL: {f}")
    if failures:
        return 1
    print(f"PASS: test and mainnet snapshots round trip; mainnet byte plants refused; {len(CARRIED) + len(PLANTS)} planted states refused ({len(PLANTS)} by the rule they break); {len(TAKEN)} other valid states taken")
    return 0


if __name__ == "__main__":
    sys.exit(main())
