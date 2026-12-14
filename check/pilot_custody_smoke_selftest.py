import copy
import json
import sys
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parent.parent
SMOKE = ROOT / "check" / "pilot_custody_smoke.py"
ANSWERS = ROOT / "check" / "fixtures" / "pilot_custody_smoke_answers.json"
results = []


def expect(problems, number, got, want):
    if want.startswith("PASS"):
        if got != want:
            problems.append(f"the recorded answers give {got!r}, not {want!r}")
    elif not (got == want or (want.endswith(":") and got.startswith(want)) or (want == f"FAIL {number}" and got.startswith(f"FAIL {number}:"))):
        problems.append(f"the break gives {got!r}, not {want!r}")


def periodic(start, end):
    return [(t, "lease held") for t in range(start, end, 60)]


def e1(s, a, passed, p):
    labels = a["getaddressesbylabel_house"]
    expect(p, "E.1", s.line("E.1", s.house(labels, a["rail_state"])), passed["E.1"])
    two = {**labels, a["deposit_address"]: {"purpose": "receive"}}
    expect(p, "E.1", s.line("E.1", s.house(two, a["rail_state"])), "FAIL E.1: 2 house addresses")
    other = copy.deepcopy(a["rail_state"])
    other["house"]["address"] = a["deposit_address"]
    expect(p, "E.1", s.line("E.1", s.house(labels, other)), "FAIL E.1")
    unset = dict(a["rail_state"], house=None)
    expect(p, "E.1", s.line("E.1", s.house(labels, unset)), "FAIL E.1: the running journal has no house address")


def e2(s, a, passed, p):
    expect(p, "E.2", s.line("E.2", s.deposit_ismine(a["getaddressinfo_deposit_custody"], a["deposit_address"])), passed["E.2"])
    expect(p, "E.2", s.line("E.2", s.deposit_ismine(a["getaddressinfo_deposit_other_wallet"], a["deposit_address"])), "FAIL E.2")


def e3(s, a, passed, p):
    deposit = a["gettransaction_deposit"]
    if s.sat(deposit["amount"]) != s.DEPOSIT_SAT:
        p.append(f"the recorded deposit is {s.sat(deposit['amount'])} sat, not {s.DEPOSIT_SAT}")
    records = s.deposit_records(a["deposits"], deposit["txid"])
    if records != [s.DEPOSIT_SAT]:
        p.append(f"the recorded deposits answer gives {records} for the deposit, not [{s.DEPOSIT_SAT}]")
    suspense = copy.deepcopy(a["deposits"])
    suspense["deposits"][0].update(state="suspense", reason="over_limit")
    if s.deposit_records(suspense, deposit["txid"]) != []:
        p.append("a suspense record counts as a credit")
    base = "130000"
    good = [{"at": 600 * c, "confirmations": c, "balance": base, "credits": 0, "amount": None} for c in range(6)]
    good += [{"at": 3600, "confirmations": 6, "balance": base, "credits": 0, "amount": None},
             {"at": 3720, "confirmations": 6, "balance": "150000", "credits": 1, "amount": s.DEPOSIT_SAT}]
    expect(p, "E.3", s.line("E.3", s.credit(good, 3600)), passed["E.3"])
    stopped = [dict(o, balance=base, credits=0, amount=None) for o in good] + [
        {"at": 3600 + s.CREDIT_AFTER_SIXTH_S + 1, "confirmations": 7, "balance": base, "credits": 0, "amount": None}]
    expect(p, "E.3", s.line("E.3", s.credit(stopped, 3600)), "FAIL E.3: not credited")
    early = copy.deepcopy(good)
    early[3].update(balance="150000", credits=1, amount=s.DEPOSIT_SAT)
    expect(p, "E.3", s.line("E.3", s.credit(early, 3600)), "FAIL E.3")
    late = copy.deepcopy(good)
    late[-1]["at"] = 3600 + s.CREDIT_AFTER_SIXTH_S + 1
    expect(p, "E.3", s.line("E.3", s.credit(late, 3600)), "FAIL E.3")
    short = copy.deepcopy(good)
    short[-1]["balance"] = "149000"
    expect(p, "E.3", s.line("E.3", s.credit(short, 3600)), "FAIL E.3: the balance rose 19000 sat at the credit, not 20000")
    nothing = copy.deepcopy(good)
    nothing[-1]["balance"] = base
    expect(p, "E.3", s.line("E.3", s.credit(nothing, 3600)), "FAIL E.3: the balance rose 0 sat at the credit, not 20000")
    wrong = copy.deepcopy(good)
    wrong[-1]["amount"] = 19000
    expect(p, "E.3", s.line("E.3", s.credit(wrong, 3600)), "FAIL E.3: the credited record is 19000 sat, not 20000")


def e4(s, a, passed, p):
    tx = a["gettransaction_withdrawal"]
    states = [{"at": 60, "state": "pending"}, {"at": 900, "state": "completed"}]
    expect(p, "E.4", s.line("E.4", s.withdrawal(states, 0, tx, a["ismine"], a["destination"], [], ["OK"])), passed["E.4"])
    waiting = [{"at": t, "state": "pending"} for t in range(0, s.SEND_BOUND_S + 1, 300)]
    expect(p, "E.4", s.line("E.4", s.withdrawal(waiting, 0, None, a["ismine"], a["destination"], [], ["OK"])), "FAIL E.4: not sent in 30 min")
    page = [{"at": 300, "text": "page rail=BTC/bitcoin-testnet4 cause=node detail=withdrawal 7: sign: the wallet passphrase entered was incorrect (-14)"}]
    expect(p, "E.4", s.line("E.4", s.withdrawal(waiting, 0, None, a["ismine"], a["destination"], page, ["ALARM", "OK"])),
           "FAIL E.4: sign failure paged, not sent")
    expect(p, "E.4", s.line("E.4", s.withdrawal(waiting, 0, None, a["ismine"], a["destination"], page, ["OK"])), "FAIL E.4: not sent in 30 min")
    over = copy.deepcopy(tx)
    over["fee"] = -0.00005001
    expect(p, "E.4", s.line("E.4", s.withdrawal(states, 0, over, a["ismine"], a["destination"], [], ["OK"])), "FAIL E.4")
    stray = {k: (v if k == a["destination"] else False) for k, v in a["ismine"].items()}
    expect(p, "E.4", s.line("E.4", s.withdrawal(states, 0, tx, stray, a["destination"], [], ["OK"])), "FAIL E.4")


def e5(s, a, passed, p):
    lines = periodic(100, 1000) + [(1000, "lease lost"), (1040, "lease held")] + periodic(1100, 1400)
    expect(p, "E.5", s.line("E.5", s.restart_credit(lines, 990, 1)), passed["E.5"])
    expect(p, "E.5", s.line("E.5", s.restart_credit(lines, 990, 2)), "FAIL E.5: 2 credits")
    expect(p, "E.5", s.line("E.5", s.restart_credit(lines, 990, 0)), "FAIL E.5: 0 credits")
    slow = [(1000, "lease lost"), (1000 + s.EXCHANGE_LEASE_BOUND_S + 1, "lease held")]
    expect(p, "E.5", s.line("E.5", s.restart_credit(slow, 990, 1)), "FAIL E.5")
    late = periodic(100, 2000) + [(990 + s.EXCHANGE_LEASE_BOUND_S + 30, "lease lost"), (990 + s.EXCHANGE_LEASE_BOUND_S + 40, "lease held")]
    expect(p, "E.5", s.line("E.5", s.restart_credit(sorted(late), 990, 1)), "FAIL E.5")
    never = periodic(100, 2000)
    expect(p, "E.5", s.line("E.5", s.restart_credit(never, 990, 1)), "FAIL E.5")


class Host:
    def __init__(self, a, state="sending", answer="not_broadcast", fail_at=None, start_fails=False):
        b = a["broadcast_side"]
        self.txid, self.answers, self.answer = b["txid"], b, answer
        self.state, self.fail_at, self.start_fails, self.calls = state, fail_at, start_fails, []

    def cert(self, command):
        self.calls.append(command)
        if self.fail_at and self.fail_at in command:
            raise RuntimeError(f"ssh exited 255 at {self.fail_at}")
        if command == "sudo -n systemctl start fbx-custody" and self.start_fails:
            raise RuntimeError("systemctl start exited 1")
        if command.startswith("systemctl is-active"):
            return "inactive"
        for what, call in (("mempool", "getmempoolentry"), ("wallet", "gettransaction")):
            if call in command:
                rc, text = self.answers[self.answer][what] if isinstance(self.answer, str) else self.answer[what]
                return f"{rc}\n{text}"
        return ""

    def custody_get(self, target):
        self.calls.append(target)
        if self.fail_at == "withdrawals":
            raise ValueError("Expecting value: line 1 column 1 (char 0)")
        return {"withdrawals": [{"id": 7, "state": self.state, "attempts": [{"attempt": 1, "txid": self.txid}]}]}


def e6(s, a, passed, p):
    if s.NAMES["E.6"] != "custody_restart_during_a_withdrawal_pays_once":
        p.append(f"E.6 is named {s.NAMES['E.6']}, not custody_restart_during_a_withdrawal_pays_once")
    b = a["broadcast_side"]
    tx = b["txid"]
    other = "ab" * 32
    timeout = [1, "error: timeout on transient error"]
    for views, want in (({tx: b["not_broadcast"]}, "before_broadcast"), ({tx: b["in_mempool"]}, "after_broadcast"), ({tx: b["mined"]}, "after_broadcast"),
                        ({tx: b["not_broadcast"], other: b["mined"]}, "after_broadcast"), ({}, "unknown"),
                        ({tx: {"mempool": timeout, "wallet": b["not_broadcast"]["wallet"]}}, "unknown"),
                        ({tx: {"mempool": b["not_broadcast"]["mempool"], "wallet": [18, "error code: -18\nerror message:\nRequested wallet does not exist"]}}, "unknown"),
                        ({tx: {"mempool": b["not_broadcast"]["mempool"]}}, "unknown"),
                        ({tx: {"mempool": timeout, "wallet": b["mined"]["wallet"]}}, "unknown"),
                        ({tx: b["mined"], other: {"mempool": timeout, "wallet": b["not_broadcast"]["wallet"]}}, "unknown")):
        got = s.broadcast_side(views)
        if got != want:
            p.append(f"the node answers {views} give the side {got!r}, not {want!r}")
    lines = periodic(1000, 1990) + [(2000, "lease standby"), (2020, "lease held")] + periodic(2080, 2400)

    def probe(side, state="sending", problems=(), restarted=1990):
        return {"side": side, "state": state, "restarted": restarted, "problems": list(problems)}

    for side in ("before_broadcast", "after_broadcast"):
        expect(p, "E.6", s.line("E.6", s.restart_send(lines, 1, probe(side)), tested=side), f"{passed['E.6']} (tested: {side})")
        expect(p, "E.6", s.line("E.6", s.restart_send(lines, 2, probe(side)), tested=side), "FAIL E.6: 2 sends")
    expect(p, "E.6", s.line("E.6", s.restart_send(lines, 1, probe("unknown")), tested="unknown"), "FAIL E.6: the broadcast side is unknown")
    expect(p, "E.6", s.line("E.6", s.restart_send(lines, 1, None)), "FAIL E.6: no restart during the withdrawal")
    for state in ("completed", "failed"):
        expect(p, "E.6", s.line("E.6", s.restart_send(lines, 1, probe("after_broadcast", state=state)), tested="after_broadcast"),
               f"FAIL E.6: the restart did not land during the withdrawal: it was {state} when fbx-custody stopped")
    late = periodic(1000, 2400) + [(1990 + s.CUSTODY_LEASE_BOUND_S + 5, "lease standby"), (1990 + s.CUSTODY_LEASE_BOUND_S + 10, "lease held")]
    expect(p, "E.6", s.line("E.6", s.restart_send(sorted(late), 1, probe("before_broadcast")), tested="before_broadcast"), "FAIL E.6")

    start = "sudo -n systemctl start fbx-custody"
    host = Host(a)
    got = s.restart_during(host, 7)
    if (got["side"], got["state"], got["problems"]) != ("before_broadcast", "sending", []) or got["restarted"] is None or host.calls[-1] != start:
        p.append(f"a clean probe gives {got}, calls {host.calls}")
    class Ticks:
        def __init__(self):
            self.n = 0

        def time(self):
            self.n += 1
            return self.n

    class Timed(Host):
        def cert(self, command):
            if command == start:
                self.started = s.time.time()
            return super().cert(command)

    real, s.time = s.time, Ticks()
    try:
        host = Timed(a)
        got = s.restart_during(host, 7)
    finally:
        s.time = real
    if got["restarted"] is None or got["restarted"] > host.started:
        p.append(f"the restart time {got['restarted']} is after the start call {host.started}: lease lines of the start would be missed")
    host = Host(a, state="completed", answer="mined")
    got = s.restart_during(host, 7)
    said = s.line("E.6", s.restart_send(lines, 1, dict(got, restarted=1990)), tested=got["side"])
    if said != "FAIL E.6: the restart did not land during the withdrawal: it was completed when fbx-custody stopped" or host.calls[-1] != start:
        p.append(f"a withdrawal completed before the stop gives {said!r}, calls {host.calls}")
    host = Host(a, answer={"mempool": timeout, "wallet": b["mined"]["wallet"]})
    got = s.restart_during(host, 7)
    if got["side"] != "unknown":
        p.append(f"a timeout beside a found wallet transaction gives the side {got['side']!r}, not 'unknown'")
    for fail_at in ("systemctl stop", "systemctl is-active", "withdrawals", "getmempoolentry", "gettransaction"):
        host = Host(a, fail_at=fail_at)
        try:
            got = s.restart_during(host, 7)
        except Exception as e:
            p.append(f"a probe failure at {fail_at} raised {type(e).__name__}: {e}")
            continue
        said = s.line("E.6", s.restart_send(lines, 1, dict(got, restarted=got["restarted"] and 1990)), tested=got["side"])
        if host.calls[-1] != start or got["restarted"] is None:
            p.append(f"a probe failure at {fail_at} left fbx-custody stopped: calls {host.calls}")
        if not said.startswith("FAIL E.6: the restart probe failed: "):
            p.append(f"a probe failure at {fail_at} gives {said!r}, not the probe's failure")
    host = Host(a, fail_at="getmempoolentry", start_fails=True)
    got = s.restart_during(host, 7)
    said = s.line("E.6", s.restart_send(lines, 1, got), tested=got["side"])
    if not (said.startswith("FAIL E.6: the restart probe failed: ") and "fbx-custody did not start again: systemctl start exited 1" in said):
        p.append(f"a probe failure and a failed start give {said!r}, not both failures, the probe's first")


def e7(s, a, passed, p):
    lines = [(3010, "page rail=BTC/bitcoin-testnet4 cause=node detail=getblockchaininfo: connection refused"), (3100, "lease held")]
    health = [{"at": 3060, "healthy": 0, "cause": "node"}, {"at": 3300, "healthy": 1, "cert_days": 360}]
    expect(p, "E.7", s.line("E.7", s.node_restart(lines, 3000, ["ALARM", "OK"], health)), passed["E.7"])
    expect(p, "E.7", s.line("E.7", s.node_restart([(3100, "lease held")], 3000, ["OK"], health)), "FAIL E.7: no page")
    expect(p, "E.7", s.line("E.7", s.node_restart(lines, 3000, ["ALARM"], health[:1])), "FAIL E.7")
    late = [(3000 + s.NODE_PAGE_BOUND_S + 1, "page rail=BTC/bitcoin-testnet4 cause=node detail=getblockchaininfo: connection refused")]
    expect(p, "E.7", s.line("E.7", s.node_restart(late, 3000, ["ALARM", "OK"], health)), "FAIL E.7")


def e8(s, a, passed, p):
    tx = a["gettransaction_withdrawal"]
    end = s.sat(a["getbalances"]["mine"]["trusted"])
    fee = -s.sat(tx["fee"])
    start = end - (s.DEPOSIT_SAT - s.WITHDRAW_SAT - fee)
    last = s.last_transaction_at([a["gettransaction_deposit"], tx])
    if last != tx["blocktime"]:
        p.append(f"the recorded transactions' last time is {last}, not the withdrawal's blocktime {tx['blocktime']}")
    clean = {"at": last + 60, "differences": []}
    expect(p, "E.8", s.line("E.8", s.reconciliation(clean, last, start, end, s.DEPOSIT_SAT, s.WITHDRAW_SAT, fee)), passed["E.8"])
    expect(p, "E.8", s.line("E.8", s.reconciliation(clean, last, start, end - 141, s.DEPOSIT_SAT, s.WITHDRAW_SAT, fee)), "FAIL E.8")
    shows = {"at": last + 60, "differences": [{"rail": "BTC/bitcoin-testnet4", "difference": "-141"}]}
    expect(p, "E.8", s.line("E.8", s.reconciliation(shows, last, start, end, s.DEPOSIT_SAT, s.WITHDRAW_SAT, fee)), "FAIL E.8")
    stale = {"at": last - 1, "differences": []}
    expect(p, "E.8", s.line("E.8", s.reconciliation(stale, last, start, end, s.DEPOSIT_SAT, s.WITHDRAW_SAT, fee)),
           f"FAIL E.8: the reconciliation record was made at {last - 1}, not after the run's last transaction at {last}")
    expect(p, "E.8", s.line("E.8", s.reconciliation([], last, start, end, s.DEPOSIT_SAT, s.WITHDRAW_SAT, fee)), "FAIL E.8")
    expect(p, "E.8", s.line("E.8", s.reconciliation({"differences": []}, last, start, end, s.DEPOSIT_SAT, s.WITHDRAW_SAT, fee)), "FAIL E.8")


def e9(s, a, passed, p):
    groups, cert = a["describe_security_groups"], a["cert_group"]
    expect(p, "E.9", s.line("E.9", s.network(dict(s.PROBES), groups, cert)), passed["E.9"])
    for rule in ({"IpProtocol": "tcp", "FromPort": 9443, "ToPort": 9443, "IpRanges": [{"CidrIp": "192.0.2.1/32"}], "UserIdGroupPairs": []},
                 {"IpProtocol": "tcp", "FromPort": 9000, "ToPort": 9999, "IpRanges": [], "UserIdGroupPairs": [{"GroupId": "sg-0aaaaaaaaaaaaaaaa"}]},
                 {"IpProtocol": "6", "FromPort": 9444, "ToPort": 10000, "IpRanges": [{"CidrIp": "10.0.0.0/8"}], "UserIdGroupPairs": []},
                 {"IpProtocol": "-1", "IpRanges": [], "UserIdGroupPairs": [{"GroupId": "sg-0aaaaaaaaaaaaaaaa"}]}):
        opened = copy.deepcopy(groups)
        exchange = next(g for g in opened["SecurityGroups"] if g["GroupId"] == s.EXCHANGE_GROUP)
        exchange["IpPermissions"].append({"Ipv6Ranges": [], "PrefixListIds": [], **rule})
        got = s.line("E.9", s.network(dict(s.PROBES), opened, cert))
        if not got.startswith("FAIL E.9: the exchange group has 2 rules reaching 9443 or 9444, not one"):
            p.append(f"the added rule {rule} gives {got!r}, not 'FAIL E.9: the exchange group has 2 rules reaching 9443 or 9444, not one'")
    reached = dict(s.PROBES)
    reached["internet to the exchange's public address:9443"] = "connected"
    expect(p, "E.9", s.line("E.9", s.network(reached, groups, cert)), "FAIL E.9")


def e10(s, a, passed, p):
    if s.NAMES["E.10"] != "mainnet_instance_and_volumes_unchanged_and_node_syncing" or "untouched" in s.NAMES["E.10"]:
        p.append(f"E.10 is named {s.NAMES['E.10']}, not mainnet_instance_and_volumes_unchanged_and_node_syncing")
    expect(p, "E.10", s.line("E.10", s.mainnet(0, "PASS M.1 mainnet_instance_and_volumes_unchanged_and_node_syncing: AWS shows the instance and both volumes unchanged\n")), passed["E.10"])
    expect(p, "E.10", s.line("E.10", s.mainnet(1, "FAIL M.1: LaunchTime changed\n")), "FAIL E.10")


class Reading:
    def __init__(self, usage, deposits, sends, after=None, late=None, later=None):
        self.usage = usage
        self.deposits = deposits
        self.sends = sends
        self.gen = usage["position"]["generation"]
        self.before = int(usage["position"]["seq"])
        self.after = after
        self.late = late
        self.later = later
        self.reads = 0
        self.read = False

    def watermark(self, limit):
        if self.read and limit == 1 and self.late is not None:
            seq = self.late
        else:
            seq = self.after if self.read and self.after is not None else self.before
        return {"gen": self.gen, "seq": seq}

    def api(self, method, target, body=None):
        query = parse_qs(urlsplit(target).query)
        limit = int(query.get("limit", ["50"])[0])
        offset = int(query.get("before", ["0"])[0])
        page = self.deposits[offset:offset + limit]
        following = offset + len(page)
        return {"account": self.usage["account"], "deposits": page,
                "next": str(following) if following < len(self.deposits) else None, "watermark": self.watermark(limit)}

    def operator_get(self, target):
        self.read = True
        self.reads += 1
        if self.reads > 1 and self.later is not None:
            return {**self.usage, "position": {**self.usage["position"], "seq": self.later}}
        return self.usage

    def cli(self, wallet, *args):
        count = int(args[2])
        skip = int(args[3]) if len(args) > 3 else 0
        return self.sends[skip:skip + count]


def e11(s, a, passed, p):
    usage, deposits, sends = a["limits_usage"], a["deposits"], a["funder_transactions"]
    address = a["deposit_address"]
    house = a["rail_state"]["house"]["address"]
    if s.WITHDRAW_SAT != s.DEPOSIT_SAT:
        p.append(f"WITHDRAW_SAT is {s.WITHDRAW_SAT} sat, not DEPOSIT_SAT {s.DEPOSIT_SAT}: withdrawals do not equal deposits")
    expect(p, "E.11", s.line("E.11", s.cap_guard(usage, deposits, sends, address, house)), passed["E.11"])
    expect(p, "E.11", s.line("E.11", s.cap_guard(None, deposits, sends, address, house)), "FAIL E.11:")
    stale = copy.deepcopy(usage)
    stale["position"]["seq"] = deposits["watermark"]["seq"] - 1
    expect(p, "E.11", s.line("E.11", s.cap_guard(stale, deposits, sends, address, house)), "FAIL E.11:")
    older = copy.deepcopy(usage)
    older["position"]["generation"] = "00000000000000000000000000000002"
    expect(p, "E.11", s.line("E.11", s.cap_guard(older, deposits, sends, address, house)), "FAIL E.11:")
    unmatched = sends + [{"category": "send", "address": "bcrt1qunassignedaddressfornobodyaaaaaaaa",
                          "amount": "0.00020000", "txid": "cc" * 32, "confirmations": 0}]
    expect(p, "E.11", s.line("E.11", s.cap_guard(usage, deposits, unmatched, address, house)), "FAIL E.11:")
    small = sends + [{"category": "send", "address": "bcrt1qunassignedaddressfornobodyaaaaaaaa",
                      "amount": "0.00015000", "txid": "ee" * 32, "confirmations": 0}]
    expect(p, "E.11", s.line("E.11", s.cap_guard(usage, deposits, small, address, house)), "FAIL E.11:")
    funded = sends + [{"category": "send", "address": house, "amount": "0.00080000", "txid": "ff" * 32, "confirmations": 6}]
    expect(p, "E.11", s.line("E.11", s.cap_guard(usage, deposits, funded, address, house)), passed["E.11"])
    expect(p, "E.11", s.line("E.11", s.cap_guard(usage, deposits, funded, address, None)), "FAIL E.11:")
    over_net = copy.deepcopy(usage)
    over_net["net"] = "10001"
    expect(p, "E.11", s.line("E.11", s.cap_guard(over_net, deposits, sends, address, house)), "FAIL E.11:")
    uncredited = sends + [{"category": "send", "address": address, "amount": "0.00020000",
                           "txid": "dd" * 32, "confirmations": 0}]
    expect(p, "E.11", s.line("E.11", s.cap_guard(usage, deposits, uncredited, address, house)), "FAIL E.11:")
    pending = copy.deepcopy(usage)
    pending["withdrawals"]["account"] = str(s.DEPOSIT_SAT)
    expect(p, "E.11", s.line("E.11", s.cap_guard(pending, deposits, sends, address, house)), "FAIL E.11:")
    exchange = copy.deepcopy(usage)
    exchange["withdrawals"]["exchange"] = "10001"
    expect(p, "E.11", s.line("E.11", s.cap_guard(exchange, deposits, sends, address, house)), "FAIL E.11:")
    low = copy.deepcopy(usage)
    low["house"] = str(2 * s.FEE_CAP_SAT - 1)
    expect(p, "E.11", s.line("E.11", s.cap_guard(low, deposits, sends, address, house)), "FAIL E.11:")
    no_day = copy.deepcopy(usage)
    no_day["limits"]["day"] = None
    expect(p, "E.11", s.line("E.11", s.cap_guard(no_day, deposits, sends, address, house)), "FAIL E.11:")

    credited = [{"txid": f"{n:064x}", "state": "credited", "amount": "0.00020000"} for n in range(150)]
    credited[-1]["txid"] = "dd" * 32
    credited[-1]["k"] = 3
    one = [{"category": "send", "address": address, "amount": "0.00020000", "txid": "dd" * 32, "vout": 3, "confirmations": 6}]
    expect(p, "E.11", s.line("E.11", s.Live.cap_usage(Reading(usage, credited, one), address, house)), passed["E.11"])
    received = [{"category": "receive", "address": "bcrt1qreceiveonly", "amount": "0.00001000", "txid": f"{n:064x}",
                 "confirmations": 6} for n in range(s.WALLET_PAGE)]
    old = {"category": "send", "address": address, "amount": "0.00020000", "txid": "ab" * 32, "confirmations": 0}
    expect(p, "E.11", s.line("E.11", s.Live.cap_usage(Reading(usage, [], received + [old]), address, house)), "FAIL E.11:")
    seq = int(usage["position"]["seq"])
    expect(p, "E.11", s.line("E.11", s.Live.cap_usage(Reading(usage, [], [], after=seq + 1), address, house)), "FAIL E.11:")
    expect(p, "E.11", s.line("E.11", s.Live.cap_usage(Reading(usage, [], [], after=seq), address, house)), passed["E.11"])

    tx = a["deposits"]["deposits"][0]["txid"]
    credited_send = {"category": "send", "address": address, "amount": "0.00020000", "txid": tx, "vout": 1, "confirmations": 6}
    second = {"category": "send", "address": address, "amount": "0.00020000", "txid": tx, "vout": 0, "confirmations": 0}
    change = {"category": "send", "address": "bcrt1qfunderchange", "amount": "-0.00009000", "txid": tx, "vout": 2, "confirmations": 0}
    back = {"category": "receive", "address": "bcrt1qfunderchange", "amount": "0.00009000", "txid": tx, "vout": 2, "confirmations": 0}
    expect(p, "E.11", s.line("E.11", s.cap_guard(usage, deposits, [credited_send, second, change, back], address, house)),
           "FAIL E.11: the net deposits 0 plus pending 20000 plus 40000 pass the net cap 50000")
    elsewhere = {"category": "send", "address": "bcrt1qunassignedaddressfornobodyaaaaaaaa",
                 "amount": "0.00020000", "txid": tx, "vout": 0, "confirmations": 0}
    expect(p, "E.11", s.line("E.11", s.cap_guard(usage, deposits, [credited_send, elsewhere], address, house)),
           f"FAIL E.11: an unmatched funder send {tx} to {elsewhere['address']} of 0.00020000 sat")
    expect(p, "E.11", s.line("E.11", s.Live.cap_usage(Reading(usage, [], [], late=seq + 1), address, house)), "FAIL E.11:")
    expect(p, "E.11", s.line("E.11", s.Live.cap_usage(Reading(usage, [], [], later=seq + 1), address, house)), "FAIL E.11:")


def main():
    if not SMOKE.is_file():
        sys.exit(f"FAIL: {SMOKE.relative_to(ROOT)} is missing")
    sys.path.insert(0, str(ROOT / "check"))
    import pilot_custody_smoke as s

    a = json.loads(ANSWERS.read_text())
    passed = {n: f"PASS {n} {name}" for n, name in s.NAMES.items()}
    for number, family in (("E.1", e1), ("E.2", e2), ("E.3", e3), ("E.4", e4), ("E.5", e5), ("E.6", e6), ("E.7", e7), ("E.8", e8),
                           ("E.9", e9), ("E.10", e10), ("E.11", e11)):
        p = []
        try:
            family(s, a, passed, p)
        except (AttributeError, KeyError, TypeError, ValueError) as e:
            p.append(f"a judge could not take the answers: {type(e).__name__}: {e}")
        results.append((number, s.NAMES[number], p))

    failed = 0
    for number, name, problems in results:
        if problems:
            failed += 1
            print(f"FAIL {number} {name} self-test: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name} self-test: the recorded answers pass and the break gives its red line")
    if failed or len(results) != len(s.NAMES):
        sys.exit(1)


if __name__ == "__main__":
    main()
