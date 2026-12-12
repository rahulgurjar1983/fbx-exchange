import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "page_e2e"))
import staging_words as w

TXID = "ab" * 32
TB1 = "tb1qutpnl7fg7fjg0ars0lk2tzmmka395qpsqqsmpy"


def main():
    problems = []
    cases = [
        (w.deposit_seen("Pending: 0.0002 BTC, 1 confirmation. Not spendable yet. Transaction " + TXID), ("pending", 1)),
        (w.deposit_seen("Pending: 0.0002 BTC, 3 confirmations. Not spendable yet. Transaction " + TXID), ("pending", 3)),
        (w.deposit_seen("Credited: 0.0002 BTC, in block 123456. Transaction " + TXID), ("credited", 123456)),
        (w.deposit_seen("Received, not credited"), None),
        (w.deposit_seen("Pending: 0.0002 BTC, 0 confirmations. Not spendable yet. Transaction " + TXID), ("pending", 0)),
        (w.withdrawal_seen(f"Withdrawal 1: 0.0001 BTC to {TB1}. Sent: transaction {TXID}, not yet confirmed."), ("sent", TXID, 0)),
        (w.withdrawal_seen(f"Withdrawal 1: 0.0001 BTC to {TB1}. Sent: transaction {TXID}, 1 confirmation."), ("sent", TXID, 1)),
        (w.withdrawal_seen(f"Withdrawal 1: 0.0001 BTC to {TB1}. Sent: transaction {TXID}, 4 confirmations."), ("sent", TXID, 4)),
        (w.withdrawal_seen(f"Withdrawal 1: 0.0001 BTC to {TB1}. Completed: transaction {TXID}, in block 9."), ("completed", TXID, 9)),
        (w.withdrawal_seen(f"Withdrawal 1: 0.0001 BTC to {TB1}. Requested: waiting to be sent."), ("waiting",)),
        (w.withdrawal_seen(f"Withdrawal 1: 0.0001 BTC to {TB1}. Being sent."), ("waiting",)),
        (w.withdrawal_seen(f"Withdrawal 1: 0.0001 BTC to {TB1}. Failed. The held amount is back in your available balance."), ("ended", "Failed")),
        (w.withdrawal_seen(f"Withdrawal 1: 0.0001 BTC to {TB1}. Under review: custody reported this withdrawal as failed"), ("ended", "Under review")),
    ]
    for got, want in cases:
        if got != want:
            problems.append(f"read {got}, not {want}")
    if w.counted([1, 2, 4, 5], 6) != []:
        problems.append("a rising count below final with a skipped block was refused")
    if w.counted([0, 1, 2, 3, 4, 5], 6) != []:
        problems.append("a count that starts at 0 confirmations, the deposit still in the mempool, was refused")
    for seen in ([], [2, 1], [1, 1], [1, 6], [-1, 1]):
        if not w.counted(seen, 6):
            problems.append(f"the count {seen} was accepted")
    if w.short_of_time(deadline=100_000, now=80_000, wait=14_400) != []:
        problems.append("a step with its whole chain wait and an hour to spare was refused")
    late = w.short_of_time(deadline=100_000, now=84_000, wait=14_400)
    if not late or "stops at" not in late[0]:
        problems.append(f"a step that cannot finish an hour before the stop was allowed: {late}")
    one = [("sent", TXID, 0), ("completed", TXID, 9)]
    found, reason = w.withdrawal_outcome(one)
    if found or not reason or "Completed" not in reason or "block" not in reason:
        problems.append(f"a withdrawal that completed before a second count was read was not accepted with its reason: {found} {reason}")
    rose = [("sent", TXID, 0), ("sent", TXID, 1), ("completed", TXID, 9)]
    if w.withdrawal_outcome(rose) != ([], None):
        problems.append(f"a withdrawal whose count rose was not accepted: {w.withdrawal_outcome(rose)}")
    for seen in ([("sent", TXID, 4), ("sent", TXID, 3), ("completed", TXID, 9)],
                 [("sent", TXID, 1), ("sent", TXID, 3), ("sent", TXID, 2), ("completed", TXID, 9)],
                 [("completed", TXID, 9)],
                 [("sent", TXID, 1), ("ended", "Failed")],
                 [("sent", TXID, 1), ("completed", "ab" * 31 + "cd", 9)]):
        if not w.withdrawal_outcome(seen)[0]:
            problems.append(f"the withdrawal states {seen} were accepted")
    wait = w.chain_wait("the deposit", "the deposit", 14_400, TXID, TB1)
    for part in ("did not confirm", "14400", TXID, TB1, "resume"):
        if part not in wait:
            problems.append(f"the chain-wait message does not say {part!r}: {wait}")
    if w.CHAIN_WAIT_EXIT in (0, 1):
        problems.append(f"running out of chain wait exits {w.CHAIN_WAIT_EXIT}, not a code of its own apart from success and failure")
    for prior, send, request in ([{}, True, True],
                                 [{"deposit": {"address": TB1, "txid": TXID}}, False, True],
                                 [{"withdrawal": {"id": 129266}}, True, False],
                                 [{"deposit": {"address": TB1, "txid": TXID}, "withdrawal": {"id": 129266}}, False, False]):
        plan = w.resume_plan(prior)
        if plan["send_deposit"] != send or plan["request_withdrawal"] != request:
            problems.append(f"a resumed run with {prior} would send a deposit {plan['send_deposit']} or request a withdrawal "
                            f"{plan['request_withdrawal']}, not {send} and {request}")
    if not w.step_done({"steps": [{"name": "a", "problems": []}]}, "a"):
        problems.append("a step that passed was not read as done")
    if w.step_done({"steps": [{"name": "a", "problems": ["x"]}]}, "a"):
        problems.append("a step that failed was read as done")
    run = "launch-1"
    deposit = w.deposit_intent(TB1, 20000, run, 1000)
    sent = [{"address": TB1, "sats": 20000, "txid": TXID, "time": 1001}]
    adopted, trouble = w.reconcile({"deposit": deposit}, run, sent, [])
    if trouble or adopted.get("deposit", {}).get("txid") != TXID or w.resume_plan(adopted)["send_deposit"]:
        problems.append(f"a crash after the deposit was sent and before it was recorded was not adopted from the funder's transaction: "
                        f"{adopted} {trouble}")
    adopted, trouble = w.reconcile({"deposit": deposit}, run, [], [])
    if not trouble or adopted:
        problems.append(f"a deposit intent with no transaction to its address and amount was not left unresolved: {adopted} {trouble}")
    withdrawal = w.withdrawal_intent(TB1, 10000, run, 2000)
    requests = [{"kind": "withdrawal_requested", "seq": 77, "body": {"to": TB1, "amount": "10000", "rail": "BTC/bitcoin-testnet4"}}]
    adopted, trouble = w.reconcile({"withdrawal": withdrawal}, run, [], requests)
    if trouble or adopted.get("withdrawal", {}).get("id") != 77 or w.resume_plan(adopted)["request_withdrawal"]:
        problems.append(f"a crash after the withdrawal was confirmed and before it was recorded was not adopted from the journal: "
                        f"{adopted} {trouble}")
    adopted, trouble = w.reconcile({"withdrawal": withdrawal}, run, [], [])
    if not trouble or adopted:
        problems.append(f"a withdrawal intent with no journaled request was not left unresolved: {adopted} {trouble}")
    adopted, trouble = w.reconcile({"deposit": deposit}, "another-launch", sent, [])
    if not trouble or adopted:
        problems.append(f"an intent of another run was reconciled into this stack: {adopted} {trouble}")
    bound = {"launch": "launch-1", "account": "a001", "deposit_address": TB1}
    if w.binding_problems(bound, "launch-1", "a001", TB1) != []:
        problems.append(f"a resume bound to this launch, account and deposit address was refused: "
                        f"{w.binding_problems(bound, 'launch-1', 'a001', TB1)}")
    if w.binding_problems(None, "launch-1", "a001", TB1) != []:
        problems.append("a new evidence folder with no binding was refused")
    for other, field in (("another-launch", "launch"), ("a002", "account"), ("tb1qother", "deposit_address")):
        changed = {**bound, field: other}
        if not w.binding_problems(changed, "launch-1", "a001", TB1):
            problems.append(f"a resume bound to another {field} was accepted: {changed}")
    if w.house_before({"house": {"before": 80000}}, 79000) != 80000:
        problems.append(f"the house balance of 80000 sats captured before the withdrawal was not used on resume: "
                        f"{w.house_before({'house': {'before': 80000}}, 79000)}")
    if w.house_before({}, 79000) != 79000:
        problems.append(f"a first run did not capture the house balance now: {w.house_before({}, 79000)}")
    journal = [{"kind": "withdrawal_completed", "body": {"id": 5, "txid": "aa" * 32, "network_fee": "552"}},
               {"kind": "withdrawal_completed", "body": {"id": 129266, "txid": TXID, "network_fee": "552"}},
               {"kind": "withdrawal_requested", "body": {"id": 129266}}]
    mine = w.completed_withdrawals(journal, {"id": 129266, "txid": TXID})
    if len(mine) != 1 or mine[0]["body"]["id"] != 129266:
        problems.append(f"the completed withdrawal was not scoped to this run's own: {mine}")
    if w.completed_withdrawals(journal, {"id": 7, "txid": TXID}) != []:
        problems.append("a completed withdrawal of another run or the owner's was taken as this run's")
    note = w.abort_note({"address": TB1, "txid": TXID, "sats": 20000})
    if TB1 not in note or "--sweep" not in note or "sits" not in note:
        problems.append(f"the note on an aborted journey does not say where the coins are and that the wipe needs --sweep: {note}")
    for raw, want in (('{"mine":{"trusted":0.00020000}}', 20000), ('{"mine":{"trusted":0.00079448}}', 79448),
                      ('{"mine":{"trusted":0}}', 0), ('{"mine":{"trusted":0.1}}', 10000000)):
        if w.trusted_sats(raw) != want:
            problems.append(f"a getbalances trusted balance of {raw} was not read as {want} satoshis, but {w.trusted_sats(raw)}")
    if w.fee_sats('{"amount": -0.00010000, "fee": -0.00000552, "confirmations": 6}') != 552:
        problems.append("a gettransaction fee of -0.00000552 BTC was not read as 552 sats")
    if w.sats("0.00020000") != 20000 or w.sats("0.0001") != 10000:
        problems.append("BTC text was not read as whole satoshis")
    if problems:
        print("FAIL T.1 the_journey_reads_the_funds_screens_words: " + "; ".join(problems), file=sys.stderr)
        sys.exit(1)
    print("PASS T.1 the_journey_reads_the_funds_screens_words: pending counts, credits, sent and completed withdrawals with their txids, "
          "and the end states are read from the page's own words; a deposit's count must rise and stay below final, and a withdrawal's "
          "count must rise or the evidence must say the page completed before a second count could be read")


if __name__ == "__main__":
    main()
