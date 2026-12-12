import json
import re
from decimal import Decimal

PENDING = re.compile(r"Pending: [0-9.]+ BTC, ([0-9]+) confirmations?\. Not spendable yet\.")
CREDITED = re.compile(r"Credited: [0-9.]+ BTC, in block ([0-9]+)\.")
SENT = re.compile(r"Sent: transaction ([0-9a-f]{64}), (not yet confirmed|([0-9]+) confirmations?)\.")
COMPLETED = re.compile(r"Completed: transaction ([0-9a-f]{64}), in block ([0-9]+)\.")
WAITING = ("Requested: waiting to be sent.", "Being sent.")
ENDED = ("Failed", "Under review", "Cancelled")


def deposit_seen(text):
    if m := CREDITED.search(text):
        return ("credited", int(m.group(1)))
    if m := PENDING.search(text):
        return ("pending", int(m.group(1)))
    return None


def withdrawal_seen(text):
    if m := COMPLETED.search(text):
        return ("completed", m.group(1), int(m.group(2)))
    if m := SENT.search(text):
        return ("sent", m.group(1), int(m.group(3)) if m.group(3) else 0)
    if any(word in text for word in WAITING):
        return ("waiting",)
    for word in ENDED:
        if f". {word}" in text:
            return ("ended", word)
    return None


def counted(seen, final):
    if not seen:
        return ["the page never showed a pending count"]
    if any(not 0 <= n < final for n in seen):
        return [f"the page showed the counts {seen}, not all from 0 to {final - 1}"]
    if any(b <= a for a, b in zip(seen, seen[1:])):
        return [f"the page's count went {seen}, not rising"]
    return []


def sats(btc):
    return int(Decimal(btc) * 100_000_000)


def short_of_time(deadline, now, wait):
    spare = 3600
    if deadline - now >= wait + spare:
        return []
    return [f"the stack stops at {deadline} (Unix seconds), {deadline - now} s from now, less than this step's chain wait of {wait} s and "
            f"an hour to spare: stopped before it"]


def abort_note(deposit):
    return (f"the deposit {deposit['txid']} of {deposit['sats']} sats sits at the deposit address {deposit['address']} until the wipe: "
            f"that wallet holds them, so wipe.sh refuses unless it is given --sweep <address the coins go to>")


def fee_sats(gettransaction):
    fee = json.loads(gettransaction, parse_float=Decimal)["fee"]
    return int(-Decimal(fee) * 100_000_000)
