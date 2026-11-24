import copy
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SMOKE = ROOT / "check" / "pilot_custody_smoke.py"
ANSWERS = ROOT / "check" / "fixtures" / "pilot_custody_smoke_answers.json"
results = []


def check(number, name, problems):
    results.append((number, name, problems))


def expect(problems, number, got, want):
    if want.startswith("PASS"):
        if got != want:
            problems.append(f"the recorded answers give {got!r}, not {want!r}")
    elif not (got == want or (want.endswith(":") and got.startswith(want)) or (want == f"FAIL {number}" and got.startswith(f"FAIL {number}:"))):
        problems.append(f"the break gives {got!r}, not {want!r}")


def main():
    if not SMOKE.is_file():
        sys.exit(f"FAIL: {SMOKE.relative_to(ROOT)} is missing")
    sys.path.insert(0, str(ROOT / "check"))
    import pilot_custody_smoke as s

    a = json.loads(ANSWERS.read_text())
    passed = {n: f"PASS {n} {name}" for n, name in s.NAMES.items()}

    p = []
    labels = a["getaddressesbylabel_house"]
    expect(p, "E.1", s.line("E.1", s.house(labels, a["house_address"])), passed["E.1"])
    two = {**labels, a["deposit_address"]: {"purpose": "receive"}}
    expect(p, "E.1", s.line("E.1", s.house(two, a["house_address"])), "FAIL E.1: 2 house addresses")
    expect(p, "E.1", s.line("E.1", s.house(labels, a["deposit_address"])), "FAIL E.1")
    check("E.1", s.NAMES["E.1"], p)

    p = []
    expect(p, "E.2", s.line("E.2", s.deposit_ismine(a["getaddressinfo_deposit_custody"], a["deposit_address"])), passed["E.2"])
    expect(p, "E.2", s.line("E.2", s.deposit_ismine(a["getaddressinfo_deposit_other_wallet"], a["deposit_address"])), "FAIL E.2")
    check("E.2", s.NAMES["E.2"], p)

    p = []
    deposit = a["gettransaction_deposit"]
    if s.sat(deposit["amount"]) != s.DEPOSIT_SAT:
        p.append(f"the recorded deposit is {s.sat(deposit['amount'])} sat, not {s.DEPOSIT_SAT}")
    base = "0.00000000"
    good = [{"at": 600 * c, "confirmations": c, "balance": base, "credits": 0} for c in range(6)]
    good += [{"at": 3600, "confirmations": 6, "balance": base, "credits": 0}, {"at": 3720, "confirmations": 6, "balance": "0.00020000", "credits": 1}]
    expect(p, "E.3", s.line("E.3", s.credit(good, 3600)), passed["E.3"])
    stopped = [dict(o, balance=base, credits=0) for o in good] + [{"at": 3600 + s.CREDIT_AFTER_SIXTH_S + 1, "confirmations": 7, "balance": base, "credits": 0}]
    expect(p, "E.3", s.line("E.3", s.credit(stopped, 3600)), "FAIL E.3: not credited")
    early = copy.deepcopy(good)
    early[3].update(balance="0.00020000", credits=1)
    expect(p, "E.3", s.line("E.3", s.credit(early, 3600)), "FAIL E.3")
    late = copy.deepcopy(good)
    late[-1]["at"] = 3600 + s.CREDIT_AFTER_SIXTH_S + 1
    expect(p, "E.3", s.line("E.3", s.credit(late, 3600)), "FAIL E.3")
    check("E.3", s.NAMES["E.3"], p)

    p = []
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
    stray = dict(a["ismine"])
    stray = {k: (v if k == a["destination"] else False) for k, v in stray.items()}
    expect(p, "E.4", s.line("E.4", s.withdrawal(states, 0, tx, stray, a["destination"], [], ["OK"])), "FAIL E.4")
    check("E.4", s.NAMES["E.4"], p)

    p = []
    lines = [(100, "lease held"), (1000, "lease lost"), (1040, "lease held")]
    expect(p, "E.5", s.line("E.5", s.restart_credit(lines, 990, 1)), passed["E.5"])
    expect(p, "E.5", s.line("E.5", s.restart_credit(lines, 990, 2)), "FAIL E.5: 2 credits")
    expect(p, "E.5", s.line("E.5", s.restart_credit(lines, 990, 0)), "FAIL E.5: 0 credits")
    expect(p, "E.5", s.line("E.5", s.restart_credit([(1000, "lease lost"), (1000 + s.EXCHANGE_LEASE_BOUND_S + 1, "lease held")], 990, 1)), "FAIL E.5")
    check("E.5", s.NAMES["E.5"], p)

    p = []
    lines = [(2000, "lease standby"), (2020, "lease held")]
    expect(p, "E.6", s.line("E.6", s.restart_send(lines, 1990, 1)), passed["E.6"])
    expect(p, "E.6", s.line("E.6", s.restart_send(lines, 1990, 2)), "FAIL E.6: 2 sends")
    check("E.6", s.NAMES["E.6"], p)

    p = []
    lines = [(3010, "page rail=BTC/bitcoin-testnet4 cause=node detail=getblockchaininfo: connection refused"), (3100, "lease held")]
    health = [{"at": 3060, "healthy": 0, "cause": "node"}, {"at": 3300, "healthy": 1, "cert_days": 360}]
    expect(p, "E.7", s.line("E.7", s.node_restart(lines, 3000, ["ALARM", "OK"], health)), passed["E.7"])
    expect(p, "E.7", s.line("E.7", s.node_restart([(3100, "lease held")], 3000, ["OK"], health)), "FAIL E.7: no page")
    expect(p, "E.7", s.line("E.7", s.node_restart(lines, 3000, ["ALARM"], health[:1])), "FAIL E.7")
    check("E.7", s.NAMES["E.7"], p)

    p = []
    end = s.sat(a["getbalances"]["mine"]["trusted"])
    fee = -s.sat(tx["fee"])
    start = end - (s.DEPOSIT_SAT - s.WITHDRAW_SAT - fee)
    expect(p, "E.8", s.line("E.8", s.reconciliation([], start, end, s.DEPOSIT_SAT, s.WITHDRAW_SAT, fee)), passed["E.8"])
    expect(p, "E.8", s.line("E.8", s.reconciliation([], start, end - 141, s.DEPOSIT_SAT, s.WITHDRAW_SAT, fee)), "FAIL E.8")
    expect(p, "E.8", s.line("E.8", s.reconciliation([{"rail": "BTC/bitcoin-testnet4", "difference": "-141"}], start, end, s.DEPOSIT_SAT,
                                                     s.WITHDRAW_SAT, fee)), "FAIL E.8")
    check("E.8", s.NAMES["E.8"], p)

    p = []
    groups, cert = a["describe_security_groups"], a["cert_group"]
    expect(p, "E.9", s.line("E.9", s.network(dict(s.PROBES), groups, cert)), passed["E.9"])
    opened = copy.deepcopy(groups)
    exchange = next(g for g in opened["SecurityGroups"] if g["GroupId"] == s.EXCHANGE_GROUP)
    exchange["IpPermissions"].append({"IpProtocol": "tcp", "FromPort": 9443, "ToPort": 9443, "IpRanges": [{"CidrIp": "192.0.2.1/32"}],
                                      "Ipv6Ranges": [], "PrefixListIds": [], "UserIdGroupPairs": []})
    expect(p, "E.9", s.line("E.9", s.network(dict(s.PROBES), opened, cert)), "FAIL E.9")
    reached = dict(s.PROBES)
    reached["internet to the exchange's public address:9443"] = "connected"
    expect(p, "E.9", s.line("E.9", s.network(reached, groups, cert)), "FAIL E.9")
    check("E.9", s.NAMES["E.9"], p)

    p = []
    expect(p, "E.10", s.line("E.10", s.mainnet(0, "PASS M.1 mainnet_node_never_targeted\n")), passed["E.10"])
    expect(p, "E.10", s.line("E.10", s.mainnet(1, "FAIL M.1: LaunchTime changed\n")), "FAIL E.10")
    check("E.10", s.NAMES["E.10"], p)

    failed = 0
    for number, name, problems in sorted(results, key=lambda r: int(r[0].split(".")[1])):
        if problems:
            failed += 1
            print(f"FAIL {number} {name} self-test: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name} self-test: the recorded answers pass and the break gives its red line")
    if failed or len(results) != len(s.NAMES):
        sys.exit(1)


if __name__ == "__main__":
    main()
