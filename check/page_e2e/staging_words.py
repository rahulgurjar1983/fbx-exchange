import json
import re
from decimal import Decimal

PENDING = re.compile(r"Pending: [0-9.]+ BTC, ([0-9]+) confirmations?\. Not spendable yet\.")
CREDITED = re.compile(r"Credited: [0-9.]+ BTC, in block ([0-9]+)\.")
SENT = re.compile(r"Sent: transaction ([0-9a-f]{64}), (not yet confirmed|([0-9]+) confirmations?)\.")
COMPLETED = re.compile(r"Completed: transaction ([0-9a-f]{64}), in block ([0-9]+)\.")
WAITING = ("Requested: waiting to be sent.", "Being sent.")
ENDED = ("Failed", "Under review", "Cancelled")
CHAIN_WAIT_EXIT = 3


class ChainWait(Exception):
    pass


def chain_wait(step, what, wait, txid, address):
    return (f"the chain did not confirm {what} within the chain wait of {wait} s at the step {step}: the txid {txid} on the address "
            f"{address} is still unconfirmed; the run can be resumed from its evidence file, which holds the deposit and withdrawal "
            f"already sent, so it sends no second one")


def resume_plan(prior):
    deposit = prior.get("deposit") or {}
    withdrawal = prior.get("withdrawal") or {}
    return {"deposit_address": deposit.get("address"), "deposit_txid": deposit.get("txid"),
            "send_deposit": deposit.get("txid") is None, "withdrawal_id": withdrawal.get("id"),
            "request_withdrawal": withdrawal.get("id") is None}


def step_done(prior, name):
    return any(not s["problems"] for s in prior.get("steps") or [] if s["name"] == name)


def deposit_intent(address, sats, run, at):
    return {"address": address, "sats": int(sats), "run": run, "sent_at": int(at)}


def withdrawal_intent(to, sats, run, at):
    return {"to": to, "sats": int(sats), "run": run, "requested_at": int(at)}


def resolve_deposit(intent, txs):
    found = [t for t in txs if t.get("address") == intent.get("address") and int(t.get("sats", -1)) == int(intent.get("sats", -2))]
    if len(found) == 1:
        return found[0].get("txid"), None
    if not found:
        return None, (f"the deposit intent of {intent.get('sats')} sats to {intent.get('address')} is unresolved: no transaction to that "
                      f"address for that amount left the funder, so it is not sent again")
    return None, (f"the deposit intent of {intent.get('sats')} sats to {intent.get('address')} is ambiguous: {len(found)} transactions "
                  f"to that address for that amount left the funder, so it is not sent again")


def resolve_withdrawal(intent, lines):
    found = [l for l in lines if l.get("kind") == "withdrawal_requested"
             and (l.get("body") or {}).get("to") == intent.get("to")
             and int((l.get("body") or {}).get("amount", -1)) == int(intent.get("sats", -2))]
    if len(found) == 1:
        return int(found[0]["seq"]), None
    if not found:
        return None, (f"the withdrawal intent of {intent.get('sats')} sats to {intent.get('to')} is unresolved: the journal holds no "
                      f"withdrawal request to that address for that amount, so it is not requested again")
    return None, (f"the withdrawal intent of {intent.get('sats')} sats to {intent.get('to')} is ambiguous: {len(found)} requests are "
                  f"journaled, so it is not requested again")


def binding_problems(binding, run, account, address):
    if not binding:
        return []
    problems = []
    if binding.get("launch") != run:
        problems.append(f"the evidence is bound to the launch {binding.get('launch')}, not the running stack's {run}")
    if binding.get("account") is not None and account is not None and binding["account"] != account:
        problems.append(f"the evidence is bound to the account {binding.get('account')}, not the signed-in {account}")
    if binding.get("deposit_address") is not None and address is not None and binding["deposit_address"] != address:
        problems.append(f"the evidence is bound to the deposit address {binding.get('deposit_address')}, not the page's {address}")
    return problems


def house_before(prior, current):
    held = ((prior or {}).get("house") or {}).get("before")
    return held if held is not None else current


def reconcile(intent, run, deposit_txs, journal_lines):
    adopted, problems = {}, []
    deposit = (intent or {}).get("deposit") or {}
    if deposit and not deposit.get("txid"):
        if deposit.get("run") not in (None, run):
            problems.append(f"the deposit intent belongs to the run {deposit.get('run')}, not this stack's {run}, so nothing is sent")
        else:
            txid, message = resolve_deposit(deposit, deposit_txs)
            if txid:
                adopted["deposit"] = {**deposit, "txid": txid}
            else:
                problems.append(message)
    withdrawal = (intent or {}).get("withdrawal") or {}
    if withdrawal and not withdrawal.get("id"):
        if withdrawal.get("run") not in (None, run):
            problems.append(f"the withdrawal intent belongs to the run {withdrawal.get('run')}, not this stack's {run}, so it is not "
                            f"requested again")
        else:
            wid, message = resolve_withdrawal(withdrawal, journal_lines)
            if wid is not None:
                adopted["withdrawal"] = {**withdrawal, "id": wid}
            else:
                problems.append(message)
    return adopted, problems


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


def withdrawal_outcome(seen):
    end = seen[-1]
    if end[0] != "completed":
        return [f"the withdrawal ended as {end}, not completed"], None
    if end[2] <= 0:
        return [f"the completed withdrawal shows the block {end[2]}"], None
    sent = [s for s in seen if s[0] == "sent"]
    if not sent:
        return ["the page never showed the withdrawal's txid before it completed"], None
    txids = sorted({s[1] for s in sent})
    if txids != [end[1]]:
        return [f"the page showed the txids {txids}, not the completed {end[1]}"], None
    counts = [s[2] for s in sent]
    if any(b > a for a, b in zip(counts, counts[1:])):
        return [], None
    if len(sent) == 1:
        return [], "the page showed Completed with its block before a second confirmation count could be read"
    return [f"the withdrawal's count went {counts}, not rising"], None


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


def completed_withdrawals(lines, withdrawal):
    return [l for l in lines if l["kind"] == "withdrawal_completed" and l["body"].get("id") == withdrawal.get("id")
            and (withdrawal.get("txid") is None or l["body"].get("txid") == withdrawal.get("txid"))]


def abort_note(deposit):
    return (f"the deposit {deposit['txid']} of {deposit['sats']} sats sits at the deposit address {deposit['address']} until the wipe: "
            f"that wallet holds them, so wipe.sh refuses unless it is given --sweep <address the coins go to>")


def trusted_sats(getbalances):
    return int(json.loads(getbalances, parse_float=Decimal)["mine"]["trusted"] * 100_000_000)


def fee_sats(gettransaction):
    fee = json.loads(gettransaction, parse_float=Decimal)["fee"]
    return int(-Decimal(fee) * 100_000_000)
