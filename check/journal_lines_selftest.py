import copy
import hashlib
import json
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
CHECK = HERE / "journal_lines.py"
TESTS = HERE.parent / "crates" / "fbx-journal" / "tests"
LINES = TESTS / "record_lines.json"
LINES_FORMAT_2 = TESTS / "record_lines_format2.json"
RFC_8032 = [
    (
        "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        "",
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
    ),
    (
        "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
        "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
        "72",
        "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
    ),
]


def canonical(v):
    return json.dumps(v, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def rechain(lines, start):
    records = [json.loads(item["line"]) for item in lines]
    out = [dict(item) for item in lines]
    for i in range(start, len(records)):
        r = records[i]
        if i > start and r["kind"] not in ("launch", "format_upgrade", "region_loss_recovery") and r["seq"] > 1:
            r["prev"] = out[i - 1]["hash"]
        line = canonical(r)
        out[i] = {"line": line, "hash": hashlib.sha256(line.encode()).hexdigest()}
    return out


def first(lines, kind, nth=0):
    found = [i for i, item in enumerate(lines) if json.loads(item["line"])["kind"] == kind]
    return found[nth]


def plant(doc, journal, kind, change, nth=0):
    doc = copy.deepcopy(doc)
    lines = doc["journals"][journal]["lines"]
    i = first(lines, kind, nth)
    record = json.loads(lines[i]["line"])
    change(record)
    lines[i] = {"line": canonical(record), "hash": ""}
    doc["journals"][journal]["lines"] = rechain(lines, i)
    return doc


def setter(path, value):
    def change(record):
        target = record
        for key in path[:-1]:
            target = target[key]
        target[path[-1]] = value
    return change


def deleter(path):
    def change(record):
        target = record
        for key in path[:-1]:
            target = target[key]
        del target[path[-1]]
    return change


def body(**fields):
    def change(record):
        record["body"].update(fields)
    return change


def skipping(doc):
    doc = copy.deepcopy(doc)
    lines = doc["journals"][0]["lines"]
    s = first(lines, "seal")
    records = [json.loads(item["line"]) for item in lines]
    seal, outcome, confirmation = records[s], records[s + 1], records[s + 2]
    early_seal = copy.deepcopy(seal)
    early_outcome = copy.deepcopy(outcome)
    early_outcome["seq"] = seal["seq"] + 1
    for r in (seal, outcome, confirmation):
        r["seq"] += 2
    outcome["body"]["batch_seq"] = seal["seq"]
    gen = seal["gen"]
    confirmation["body"]["segment"] = f"{gen}/{seal['seq']:020d}"
    confirmation["body"]["last"] = {"gen": gen, "seq": outcome["seq"]}
    records[s:] = [early_seal, early_outcome, seal, outcome, confirmation]
    lines[s:] = [{"line": canonical(r), "hash": ""} for r in records[s:]]
    doc["journals"][0]["lines"] = rechain(lines, s)
    return doc


def ed25519_problems():
    sys.path.insert(0, str(HERE))
    import ed25519_rfc8032 as ed
    found = []
    for n, (secret, public, message, signature) in enumerate(RFC_8032, 1):
        s, m, sig = bytes.fromhex(secret), bytes.fromhex(message), bytes.fromhex(signature)
        if ed.secret_to_public(s).hex() != public:
            found.append(f"RFC 8032 test {n}: the public key")
        if ed.sign(s, m) != sig:
            found.append(f"RFC 8032 test {n}: the signature")
        if not ed.verify(bytes.fromhex(public), m, sig):
            found.append(f"RFC 8032 test {n}: the signature does not verify")
        if ed.verify(bytes.fromhex(public), m + b"x", sig):
            found.append(f"RFC 8032 test {n}: a changed message verifies")
    return found


def refused(path_1, path_2, fragment):
    r = subprocess.run([sys.executable, "-I", str(CHECK), str(path_1), str(path_2)], capture_output=True, text=True)
    if "Traceback" in r.stderr:
        return f"the oracle crashed: {r.stderr.strip().splitlines()[-1]}"
    if r.returncode == 0:
        return "taken"
    if not any(line.startswith("FAIL") and fragment in line for line in r.stdout.splitlines()):
        named = [line for line in r.stdout.splitlines() if line.startswith("FAIL")][:2]
        return f"refused, but not by the check naming {fragment!r}: {named}"
    return None


def main():
    doc = json.loads(LINES_FORMAT_2.read_text())
    upgrade = doc["journals"][0]["lines"]
    custody_kinds = []
    for item in upgrade:
        r = json.loads(item["line"])
        if r["fmt"] == 2 and r["kind"] not in custody_kinds and r["kind"] not in (
            "format_upgrade", "balance", "account_opened", "faucet_credit", "order_accepted", "order_rejected", "seal", "outcome",
        ):
            custody_kinds.append(r["kind"])
    plants = {}
    for kind in custody_kinds:
        fields = sorted(json.loads(upgrade[first(upgrade, kind)]["line"])["body"])
        plants[f"{kind} without {fields[0]}"] = (0, kind, deleter(["body", fields[0]]), "has exactly its fields")
        plants[f"{kind} with an extra field"] = (0, kind, setter(["body", "extra"], 1), "has exactly its fields")
        for field in fields:
            plants[f"{kind} with {field} of the wrong type"] = (0, kind, setter(["body", field], [[]]), f"{kind}.{field} has its type and grammar")
    big = 2**53
    G = "has its type and grammar"
    plants.update({
        "a rail outside the journal's rails": (0, "deposit_address", body(rail="BTC/bitcoin-testnet4"), "is one of the generation's rails"),
        "an address of 19 characters": (0, "deposit_address", body(address="a" * 19), "deposit_address.address " + G),
        "an address of 129 characters": (0, "deposit_address", body(address="a" * 129), "deposit_address.address " + G),
        "an address with -": (0, "deposit_address", body(address="bcrt1q-deposit-address-xxxxxxx"), "deposit_address.address " + G),
        "a tx of odd length": (0, "withdrawal_prepared", body(tx="020"), "withdrawal_prepared.tx " + G),
        "a tx over 2^20 hex": (0, "withdrawal_prepared", body(tx="ab" * (2**19 + 1)), "withdrawal_prepared.tx " + G),
        "a block height of -1": (0, "deposit_credited", setter(["body", "block", "height"], -1), "deposit_credited.block " + G),
        "a block height of 2^53": (0, "deposit_credited", setter(["body", "block", "height"], big), "deposit_credited.block " + G),
        "an occurrence of 0": (0, "deposit_credited", body(occurrence=0), "deposit_credited.occurrence " + G),
        "an occurrence of 2^53": (0, "deposit_credited", body(occurrence=big), "deposit_credited.occurrence " + G),
        "an attempt of 0": (0, "withdrawal_sent", body(attempt=0), "withdrawal_sent.attempt " + G),
        "an attempt of 2^53": (0, "withdrawal_sent", body(attempt=big), "withdrawal_sent.attempt " + G),
        "an id of 0": (0, "withdrawal_cancelled", body(id=0), "withdrawal_cancelled.id " + G),
        "an id of 2^53": (0, "withdrawal_cancelled", body(id=big), "withdrawal_cancelled.id " + G),
        "a client_id of 2^53": (0, "withdrawal_requested", body(client_id=big), "withdrawal_requested.client_id " + G),
        "an unknown attempt kind": (0, "withdrawal_prepared", body(kind="replace"), "withdrawal_prepared.kind " + G),
        "an unknown broadcast result": (0, "withdrawal_broadcast", body(result="sent"), "withdrawal_broadcast.result " + G),
        "an unknown suspense reason": (0, "deposit_suspense", body(reason="late"), "deposit_suspense.reason " + G),
        "an unknown feed": (0, "custody_cursor", body(feed="withdrawals"), "custody_cursor.feed " + G),
        "a reason text with broadcast": (0, "withdrawal_broadcast", body(reason="ok"), "a broadcast reason is text only with refused"),
        "an identity with k -1": (0, "deposit_credited", setter(["body", "identity", "k"], -1), "deposit_credited.identity " + G),
        "an identity with a 63-hex txid": (0, "deposit_credited", setter(["body", "identity", "txid"], "a" * 63), "deposit_credited.identity " + G),
        "an identity whose network is not its rail's": (0, "deposit_credited", setter(["body", "identity", "network"], "bitcoin-testnet4"), "identity's network is its rail's"),
        "a launch with one operator key": (1, "launch", lambda r: r["body"].update(operators=r["body"]["operators"][:1]), "two operator keys, 64 hex, sorted, distinct"),
        "a launch with three operator keys": (1, "launch", lambda r: r["body"].update(operators=r["body"]["operators"] + ["c" * 64]), "two operator keys, 64 hex, sorted, distinct"),
        "a launch with two equal operator keys": (1, "launch", lambda r: r["body"].update(operators=[r["body"]["operators"][0]] * 2), "two operator keys, 64 hex, sorted, distinct"),
        "a launch with unsorted operator keys": (1, "launch", lambda r: r["body"].update(operators=r["body"]["operators"][::-1]), "two operator keys, 64 hex, sorted, distinct"),
        "an operator key of 63 hex": (0, "format_upgrade", lambda r: r["body"].update(operators=[r["body"]["operators"][0][:63], r["body"]["operators"][1]]), "two operator keys, 64 hex, sorted, distinct"),
        "house_adjusted with one operator": (0, "house_adjusted", lambda r: r["body"].update(operators=r["body"]["operators"][:1]), "house_adjusted.operators " + G),
        "house_adjusted with three operators": (0, "house_adjusted", lambda r: r["body"].update(operators=(r["body"]["operators"] * 2)[:3]), "house_adjusted.operators " + G),
        "house_adjusted with two equal operators": (0, "house_adjusted", lambda r: r["body"].update(operators=[r["body"]["operators"][0]] * 2), "house_adjusted.operators " + G),
        "house_adjusted with unsorted operators": (0, "house_adjusted", lambda r: r["body"].update(operators=r["body"]["operators"][::-1]), "house_adjusted.operators " + G),
        "house_adjusted with a wrong signature": (0, "house_adjusted", lambda r: r["body"]["operators"][0].update(signature=("0" if r["body"]["operators"][0]["signature"][0] != "0" else "1") + r["body"]["operators"][0]["signature"][1:]), "signature verifies"),
        "house_adjusted whose evidence was changed after signing": (0, "house_adjusted", body(evidence="changed after signing"), "signature verifies"),
        "house_adjusted signed by a key not the generation's": (0, "house_adjusted", lambda r: r["body"]["operators"][1].update(operator="e" * 64), "both of the generation's operator keys sign"),
        "house_adjusted gain with a negative amount": (0, "house_adjusted", body(amount="-5"), "loss is negative, gain positive"),
        "house_adjusted seed in a journal with rails": (0, "house_adjusted", body(reason="seed"), "loss is negative, gain positive"),
        "a reused house_adjusted nonce": (0, "house_adjusted", lambda r: None, "nonce is never seen twice", 1, lambda doc: reuse_nonce(doc)),
        "a proof out of attempt order": (0, "withdrawal_failed", lambda r: r["body"].update(proof=[dict(r["body"]["proof"][0], attempt=2), r["body"]["proof"][0]]), "withdrawal_failed.proof " + G),
        "a proof with empty spenders": (0, "withdrawal_failed", lambda r: r["body"]["proof"][0].update(spenders=[]), "withdrawal_failed.proof " + G),
        "a signed decimal -0": (0, "balance", body(available="-0"), "available is a signed decimal string"),
        "a signed decimal +1": (0, "balance", body(available="+1"), "available is a signed decimal string"),
        "a signed decimal -01": (0, "balance", body(available="-01"), "available is a signed decimal string"),
        "a reconciliation whose out entries are out of order": (0, "reconciliation", lambda r: r["body"].update(final_unjournaled_out=r["body"]["final_unjournaled_out"][::-1]), "reconciliation.final_unjournaled_out " + G),
        "a reconciliation whose equation is off by 1": (0, "reconciliation", body(difference="1"), "holdings + out - in - owed = difference"),
        "a reconciliation whose owed is not the sum at its cut": (0, "reconciliation", lambda r: r["body"].update(owed=str(int(r["body"]["owed"]) + 1), holdings=str(int(r["body"]["holdings"]) + 1)), "owed is U + S + H + F"),
        "a reconciliation whose cut is not before it": (0, "reconciliation", lambda r: r["body"]["cut"].update(seq=r["seq"]), "the cut is at or after"),
        "a reconciliation with a cancel entry that is not its network fee": (0, "reconciliation", lambda r: r["body"].update(final_unjournaled_out=[r["body"]["final_unjournaled_out"][0], dict(r["body"]["final_unjournaled_out"][1], amount="1501")], holdings=str(int(r["body"]["holdings"]) - 1)), "a cancel's is its network fee"),
        "a user balance naming ETH": (0, "balance", lambda r: r["body"].update(asset="ETH"), "a user balance names a user asset", 6),
        "a BTC reserve of 12,345 satoshis": (0, "balance", body(reserved="12345", book=None), "a BTC reserve is whole lots", 6),
        "a ledger balance with something held": (0, "balance", body(held="1"), "a ledger balance has no book, nothing held or reserved"),
        "a balance off its cause's move by 1 satoshi": (0, "balance", body(available="10050001"), "the balance is the one before plus its cause's move", 6),
        "a custody balance block naming a book": (0, "balance", body(book="BTC-USDT"), "a custody record's balance block names no book", 6),
        "a negative suspense balance": (0, "balance", body(available="-1"), "the balance is the one before plus its cause's move", 8),
        "a segment key of 19 digits": (0, "segment_confirmed", lambda r: r["body"].update(segment=r["body"]["segment"][:-1]), "segment_confirmed.segment " + G),
        "a segment key of 21 digits": (0, "segment_confirmed", lambda r: r["body"].update(segment=r["body"]["segment"] + "0"), "segment_confirmed.segment " + G),
        "a segment key in upper case": (0, "segment_confirmed", lambda r: r["body"].update(segment=r["body"]["segment"].upper()), "segment_confirmed.segment " + G),
        "a segment_confirmed whose last lacks gen": (0, "segment_confirmed", lambda r: r["body"]["last"].pop("gen"), "segment_confirmed.last " + G),
        "a segment_confirmed with clock_error_ns -1": (0, "segment_confirmed", body(clock_error_ns=-1), "segment_confirmed.clock_error_ns " + G),
        "a segment_confirmed with clock_error_ns 2^53": (0, "segment_confirmed", body(clock_error_ns=big), "segment_confirmed.clock_error_ns " + G),
        "a segment_confirmed with an account": (0, "segment_confirmed", setter(["account"], "00000000000000000000000000000011"), "segment_confirmed's account is null"),
        "a segment_confirmed whose range holds no outcome": (0, "segment_confirmed", lambda r: r["body"]["last"].update(seq=r["body"]["last"]["seq"] - 1), "the range holds an outcome"),
        "a segment_confirmed whose range reaches itself": (0, "segment_confirmed", lambda r: r["body"]["last"].update(seq=r["seq"]), "the range runs from the key's first record to last"),
        "a format-1 record in a format-2 generation": (0, "deposit_address", setter(["fmt"], 1), "the record's fmt is its generation's first record's"),
        "a format-2 record in a format-1 generation": (0, "book_listed", setter(["fmt"], 2), "the record's fmt is its generation's first record's"),
        "a record of format 3": (0, "deposit_address", setter(["fmt"], 3), "record format 1 or 2"),
        "a format_upgrade from format 2": (0, "format_upgrade", body(from_format=2), "from_format is its parent's format"),
        "a format_upgrade from format 0": (0, "format_upgrade", body(from_format=0), "from_format is its parent's format"),
        "a format_upgrade from format true": (0, "format_upgrade", body(from_format=True), "are integers"),
        "a format_upgrade with an account": (0, "format_upgrade", setter(["account"], "00000000000000000000000000000011"), "format_upgrade's account is null"),
        "a format_upgrade whose parent is not the tail": (0, "format_upgrade", body(parent_seq=1), "chains from the tail of its parent"),
        "a format_upgrade with format 1's assets": (0, "format_upgrade", body(assets=[{"asset": "BTC", "scale": 8}, {"asset": "USDT", "scale": 6}]), "lists format 2's four assets"),
        "a format_upgrade with rule version 2": (0, "format_upgrade", body(rule_version=2), "lists format 2's four assets and rule version 1"),
        "a format_upgrade with a rail outside format 2's list": (0, "format_upgrade", lambda r: r["body"]["rails"][0].update(rail="BTC/bitcoin-mainnet"), "rails are format 2's"),
        "a gas rail naming the USDT rail's token": (0, "format_upgrade", lambda r: r["body"]["rails"][1].update(token=r["body"]["rails"][2]["token"]), "names a token"),
        "a deposit_credited whose token is not its rail's": (0, "deposit_credited", setter(["body", "identity", "token"], "0x5FbDB2315678afecb367f032d93F642f64180aa3"), "token is its rail's token"),
        "a foreign entry whose token a rail on the network has": (0, "foreign_received", setter(["body", "identity", "token"], "0x5FbDB2315678afecb367f032d93F642f64180aa3"), "token is none of the network's rails'"),
        "a house_funded whose asset is not its rail's": (0, "house_funded", body(asset="USDT"), "account is the house of its asset"),
        "a deposit address on a gas asset's rail": (0, "deposit_address", body(rail="ETH/ethereum-anvil"), "on a user asset's rail"),
        "an account_opened with a ledger id": (0, "account_opened", setter(["account"], "ff010000000000000000000000425443"), "never starts with ff"),
        "a withdrawal fee other than 0": (0, "withdrawal_requested", body(fee="1"), "withdrawal_requested.fee " + G),
        "an expiry that is not a time": (0, "withdrawal_prepared", body(expiry="tomorrow"), "withdrawal_prepared.expiry " + G),
        "a second withdrawal with a client_id the account used": (0, "withdrawal_requested", body(client_id=1), "withdrawal_requested key is once", 1),
        "a credit to an address bound to another account": (0, "deposit_credited", setter(["account"], "00000000000000000000000000000022"), "bound to its account on its rail"),
        "a credit below its rail's minimum": (0, "deposit_credited", setter(["body", "identity", "amount"], "9999"), "at least its rail's minimum"),
        "a removal of an occurrence never journaled": (0, "deposit_removed", body(occurrence=2), "names the identity's live disposition"),
        "a disposition whose occurrence skips one": (0, "deposit_credited", body(occurrence=2), "one past the identity's last"),
        "withdrawal_sent naming a record that is no withdrawal": (0, "withdrawal_sent", body(id=3), "names a withdrawal of its account by its id"),
        "withdrawal_sent naming an attempt already sent": (0, "withdrawal_sent", body(attempt=1), "naming the newest prepared attempt not yet sent", 1),
        "a bump prepared from requested": (0, "withdrawal_prepared", body(kind="bump"), "withdrawal_prepared from requested"),
        "an attempt prepared out of order": (0, "withdrawal_prepared", body(attempt=3), "one past the withdrawal's last prepared attempt", 1),
        "a completion whose network fee is not its attempt's": (0, "withdrawal_completed", body(network_fee="1411"), "network_fee is its attempt's prepared network_fee"),
        "a failure whose network fee is not its spenders'": (0, "withdrawal_failed", body(network_fee="1000"), "the prepared network_fee of our attempts among its spenders"),
        "a reopening whose completion is not live": (0, "withdrawal_reopened", body(occurrence=2), "naming its live completion"),
        "a reopening's synthesized completion with the wrong occurrence": (0, "withdrawal_completed", body(occurrence=3), "a reopening of a withdrawal with a live paid-twice record writes", 1),
        "a paid-twice whose amount is not its withdrawal's": (0, "withdrawal_paid_twice", body(amount="29999"), "a paid-twice amount is its withdrawal's"),
        "a cancel naming a record that is no withdrawal": (0, "withdrawal_cancelled", body(id=1), "names a withdrawal of its account by its id"),
        "a frozen rejection of an account with no debt": (0, "order_rejected", setter(["account"], "00000000000000000000000000000011"), "frozen names an account with debt"),
        "a broadcast before its attempt is prepared": (0, "withdrawal_broadcast", body(attempt=5), "a broadcast follows its attempt's withdrawal_prepared"),
    })
    fmt1 = json.loads(LINES.read_text())
    rejected = [i for i, item in enumerate(fmt1) if json.loads(item["line"])["kind"] == "order_rejected"][0]
    fails = 0
    for problem in ed25519_problems():
        fails += 1
        print(f"FAIL {problem}")
    with tempfile.TemporaryDirectory() as tmp:
        good = subprocess.run([sys.executable, "-I", str(CHECK), str(LINES), str(LINES_FORMAT_2)], capture_output=True, text=True)
        if good.returncode != 0:
            fails += 1
            print(f"FAIL the published vectors are refused: {good.stdout[-2000:]}")
        frozen = copy.deepcopy(fmt1)
        record = json.loads(frozen[rejected]["line"])
        record["body"]["reason"] = "frozen"
        frozen[rejected] = {"line": canonical(record), "hash": ""}
        path_1 = Path(tmp) / "fmt1.json"
        path_1.write_text(json.dumps(rechain(frozen, rejected)))
        outcome = refused(path_1, LINES_FORMAT_2, "the reject name frozen exists only in format 2")
        if outcome:
            fails += 1
            print(f"FAIL a frozen rejection in a format-1 journal: {outcome}")
        path = Path(tmp) / "skip.json"
        path.write_text(json.dumps(skipping(doc)))
        outcome = refused(LINES, path, "the oldest unconfirmed outcome of a format-2 generation is in this segment")
        if outcome:
            fails += 1
            print(f"FAIL a segment_confirmed that skips an older unconfirmed outcome: {outcome}")
        for what, spec in plants.items():
            journal, kind, change, fragment = spec[:4]
            nth = spec[4] if len(spec) > 4 else 0
            planted = spec[5](doc) if len(spec) > 5 else plant(doc, journal, kind, change, nth)
            path = Path(tmp) / "fmt2.json"
            path.write_text(json.dumps(planted))
            outcome = refused(LINES, path, fragment)
            if outcome:
                fails += 1
                print(f"FAIL {what}: {outcome}")
    if fails:
        sys.exit(f"{fails} failed")
    print(f"PASS: RFC 8032's test vectors 1 and 2 sign and verify; the journal line oracle takes the published vectors and refuses {len(plants) + 2} planted journals, each by the check that names its breach")


def reuse_nonce(doc):
    doc = copy.deepcopy(doc)
    lines = doc["journals"][0]["lines"]
    a, b = first(lines, "house_adjusted"), first(lines, "house_adjusted", 1)
    secrets = [bytes.fromhex(s) for s in doc["operator_secrets"]]
    sys.path.insert(0, str(HERE))
    import ed25519_rfc8032 as ed
    record = json.loads(lines[b]["line"])
    record["body"]["nonce"] = json.loads(lines[a]["line"])["body"]["nonce"]
    unsigned = {k: v for k, v in record["body"].items() if k != "operators"}
    message = b"fbx-house-adjusted-v1" + canonical(unsigned).encode()
    keys = sorted((ed.secret_to_public(s).hex(), s) for s in secrets)
    record["body"]["operators"] = [{"operator": k, "signature": ed.sign(s, message).hex()} for k, s in keys]
    lines[b] = {"line": canonical(record), "hash": ""}
    doc["journals"][0]["lines"] = rechain(lines, b)
    return doc


if __name__ == "__main__":
    main()
