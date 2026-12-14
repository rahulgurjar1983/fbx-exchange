import argparse
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import time
from decimal import Decimal
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fbx_request
import pilot_custody_tls

ROOT = Path(__file__).resolve().parent.parent
CERT = ROOT / "deploy" / "pilot-cert"
DOMAIN = "pilot.fbatchex.com"
RAIL = "BTC/bitcoin-testnet4"
WALLET = "fbx-pilot-testnet4"
FUNDER = "fbx-smoke-funder"
EXCHANGE_GROUP = "sg-0907e29bfc5fb2cbf"
PRIVATE_IP = "172.31.33.120"
MAINNET_INSTANCE = "i-011bee10bcf21df2a"
DEPOSIT_SAT = 20000
WITHDRAW_SAT = 20000
FEE_CAP_SAT = 5000
CREDIT_AFTER_SIXTH_S = 3600
SEND_BOUND_S = 1800
SIGN_PAGE_BOUND_S = 600
EXCHANGE_LEASE_BOUND_S = 120
CUSTODY_LEASE_BOUND_S = 60
NODE_RECOVER_BOUND_S = 900
NODE_PAGE_BOUND_S = 600
RECONCILE_BOUND_S = 3600
POLL_S = 20
PREPARED_POLL_S = 1
WALLET_PAGE = 1000
DEPOSITS_PAGE = 100
PREPARED = "sending"
SIDES = ("before_broadcast", "after_broadcast")
ENDED = ("completed", "failed", "cancelled")
START = "sudo -n systemctl start fbx-custody"
LISTENERS = (9443, 9444)
NAMES = {
    "E.1": "house_address_is_shown_and_journaled",
    "E.2": "deposit_address_belongs_to_the_custody_wallet",
    "E.3": "deposit_is_credited_at_6_confirmations_not_before",
    "E.4": "withdrawal_reaches_completed_paying_exactly",
    "E.5": "exchange_restart_keeps_one_credit",
    "E.6": "custody_restart_during_a_withdrawal_pays_once",
    "E.7": "node_restart_pages_and_recovers",
    "E.8": "reconciliation_is_clean",
    "E.9": "network_bounds_match_the_plan",
    "E.10": "mainnet_instance_and_volumes_unchanged_and_node_syncing",
    "E.11": "smoke_runs_inside_the_caps",
}
PROBES = {
    "cert custody instance to 172.31.33.120:9443, custody leaf": "accepted",
    "internet to the exchange's public address:9443": "no connection",
    "internet to the exchange's public address:9444": "no connection",
    "operator through ssh -L to loopback 9444, operator leaf": "accepted",
    "cert custody instance to 172.31.33.120:9444, custody leaf": "no connection",
    "exchange host to the cert custody instance": "refused",
    "internet to the cert custody instance": "refused",
}


def sat(btc):
    return int((Decimal(str(btc)) * 100_000_000).to_integral_value())


def house(labelled, rail_state):
    if len(labelled) != 1:
        return [f"{len(labelled)} house addresses"]
    address = next(iter(labelled))
    journaled = (rail_state.get("house") or {}).get("address") if isinstance(rail_state, dict) else None
    if not journaled:
        return ["the running journal has no house address"]
    return [] if address == journaled else [f"the house address {address} is not the journaled {journaled}"]


def deposit_ismine(info, address):
    if info.get("address") != address or info.get("ismine") is not True:
        return [f"{address} is not the custody wallet's (ismine {info.get('ismine')})"]
    return []


def deposit_records(answer, txid):
    return [sat(d["amount"]) for d in answer.get("deposits", []) if d.get("txid") == txid and d.get("state") == "credited"]


def credit(observations, sixth_at):
    if not observations:
        return ["no observation"]
    base = observations[0]["balance"]
    problems = []
    for o in observations:
        if o["confirmations"] < 6 and (o["credits"] or o["balance"] != base):
            problems.append(f"credited or balance changed at {o['confirmations']} confirmations")
            break
    credited = [o for o in observations if o["credits"]]
    if not credited:
        return problems + ["not credited"]
    if max(o["credits"] for o in observations) != 1:
        problems.append(f"credited {max(o['credits'] for o in observations)} times")
    if sixth_at is None or credited[0]["at"] - sixth_at > CREDIT_AFTER_SIXTH_S:
        problems.append(f"credited {None if sixth_at is None else credited[0]['at'] - sixth_at} s after the 6th confirmation, not within {CREDIT_AFTER_SIXTH_S}")
    rose = int(credited[0]["balance"]) - int(base)
    if rose != DEPOSIT_SAT:
        problems.append(f"the balance rose {rose} sat at the credit, not {DEPOSIT_SAT}")
    if credited[0].get("amount") != DEPOSIT_SAT:
        problems.append(f"the credited record is {credited[0].get('amount')} sat, not {DEPOSIT_SAT}")
    return problems


def withdrawal(states, started, tx, ismine, destination, pages, alarm_states):
    done = [s for s in states if s["state"] == "completed" and s["at"] - started <= SEND_BOUND_S]
    if not done:
        signed_page = any(0 <= p["at"] - started <= SIGN_PAGE_BOUND_S and "sign" in p["text"] for p in pages if p["text"].startswith("page rail="))
        if tx is None and signed_page and "ALARM" in alarm_states:
            return ["sign failure paged, not sent"]
        return ["not sent in 30 min"]
    if tx is None:
        return ["completed with no wallet transaction"]
    problems = []
    outputs = tx["decoded"]["vout"]
    paid = sum(sat(o["value"]) for o in outputs if o["scriptPubKey"].get("address") == destination)
    if paid != WITHDRAW_SAT:
        problems.append(f"paid {paid} sat, not {WITHDRAW_SAT}")
    fee = -sat(tx.get("fee", 0))
    if fee > FEE_CAP_SAT or fee <= 0:
        problems.append(f"a fee of {fee} sat, not 1 to {FEE_CAP_SAT}")
    for o in outputs:
        address = o["scriptPubKey"].get("address")
        if address != destination and ismine.get(address) is not True:
            problems.append(f"an output to {address}, which is not the custody wallet's")
    return problems


def lease_back(lines, restarted, first, bound):
    gone = [t for t, text in lines if t >= restarted and text == first]
    if not gone:
        return [f"no '{first}' line after the restart"]
    if gone[0] - restarted > bound:
        return [f"'{first}' came {gone[0] - restarted} s after the restart, not within {bound}"]
    held = [t for t, text in lines if t >= gone[0] and text == "lease held"]
    if not held or held[0] - restarted > bound:
        return [f"no 'lease held' within {bound} s of the restart, after '{first}'"]
    return []


def restart_credit(lines, after, credits):
    problems = lease_back(lines, after, "lease lost", EXCHANGE_LEASE_BOUND_S)
    return problems + ([] if credits == 1 else [f"{credits} credits"])


def seen(answer):
    rc, text = answer
    if rc == 0:
        return True
    if rc == 5 and text.startswith("error code: -5\n"):
        return False
    return None


def broadcast_side(views):
    if not views:
        return "unknown"
    found = []
    for view in views.values():
        if set(view) != {"mempool", "wallet"}:
            return "unknown"
        found += [seen(view["mempool"]), seen(view["wallet"])]
    if None in found:
        return "unknown"
    return "after_broadcast" if True in found else "before_broadcast"


def restart_during(host, withdrawal_id):
    probe = {"side": "unknown", "state": None, "restarted": None, "problems": []}
    try:
        host.cert("sudo -n systemctl stop fbx-custody")
        unit = host.cert("systemctl is-active fbx-custody || true")
        if unit != "inactive":
            raise RuntimeError(f"fbx-custody is {unit!r} after the stop, not inactive")
        listed = host.custody_get(f"/internal/v1/withdrawals?rail={RAIL.replace('/', '%2F')}")
        mine = [w for w in listed.get("withdrawals", []) if w.get("id") == withdrawal_id]
        if len(mine) != 1:
            raise RuntimeError(f"the journal lists {len(mine)} withdrawals with the id {withdrawal_id}, not one")
        probe["state"] = mine[0].get("state")
        txids = [a["txid"] for a in mine[0].get("attempts", []) if re.fullmatch(r"[0-9a-f]{64}", str(a.get("txid")))]
        views = {}
        for txid in txids:
            views[txid] = {}
            for what, call in (("mempool", f"getmempoolentry {txid}"), ("wallet", f"-rpcwallet={WALLET} gettransaction {txid}")):
                said = host.cert(f"out=$(sudo -n -u bitcoin-testnet4 bitcoin-cli -testnet4 -rpccookiefile=/run/bitcoin-testnet4/rpc.cookie {call} 2>&1); "
                                 f"echo \"$?\"; printf '%s' \"$out\"")
                rc, _, text = said.partition("\n")
                views[txid][what] = (int(rc), text)
        probe["side"] = broadcast_side(views)
    except (RuntimeError, OSError, ValueError, KeyError, TypeError, AttributeError, subprocess.SubprocessError) as e:
        probe["problems"].append(f"the restart probe failed: {e}")
    finally:
        try:
            began = time.time()
            host.cert(START)
            probe["restarted"] = began
        except (RuntimeError, OSError, subprocess.SubprocessError) as e:
            probe["problems"].append(f"fbx-custody did not start again: {e}")
    return probe


def restart_send(lines, sends, probe):
    if probe is None:
        return ["no restart during the withdrawal"]
    if probe["problems"]:
        return list(probe["problems"])
    if probe["state"] in ENDED:
        return [f"the restart did not land during the withdrawal: it was {probe['state']} when fbx-custody stopped"]
    if probe["side"] not in SIDES:
        return ["the broadcast side is unknown"]
    problems = lease_back(lines, probe["restarted"], "lease standby", CUSTODY_LEASE_BOUND_S)
    return problems + ([] if sends == 1 else [f"{sends} sends"])


def node_restart(lines, after, alarm_states, health):
    pages = [t for t, text in lines if t >= after and text.startswith("page rail=") and " cause=node " in f"{text} "]
    if not pages:
        return ["no page"]
    if pages[0] - after > NODE_PAGE_BOUND_S:
        return [f"the node page came {pages[0] - after} s after the restart, not within {NODE_PAGE_BOUND_S}"]
    problems = [] if "ALARM" in alarm_states else ["the page alarm did not go to ALARM"]
    if not any(h["at"] >= after and h["at"] - after <= NODE_RECOVER_BOUND_S and h["healthy"] == 1 for h in health):
        problems.append(f"not healthy again within {NODE_RECOVER_BOUND_S} s")
    return problems


def last_transaction_at(transactions):
    return max(max(t.get("time", 0), t.get("blocktime", 0)) for t in transactions)


def reconciliation(record, last_at, start, end, deposits, withdrawals, fees):
    if not isinstance(record, dict) or not isinstance(record.get("at"), (int, float)) or not isinstance(record.get("differences"), list):
        return [f"the reconciliation record is not {{\"at\": <Unix seconds>, \"differences\": [...]}}: {str(record)[:120]}"]
    if record["at"] <= last_at:
        return [f"the reconciliation record was made at {record['at']}, not after the run's last transaction at {last_at}"]
    problems = [f"the reconciliation record shows {d}" for d in record["differences"]]
    if end - start != deposits - withdrawals - fees:
        problems.append(f"the wallet moved {end - start} sat, not deposits {deposits} - withdrawals {withdrawals} - fees {fees}")
    return problems


def reaches(rule):
    protocol = str(rule.get("IpProtocol"))
    if protocol == "-1":
        return True
    if protocol not in ("tcp", "6"):
        return False
    low, high = rule.get("FromPort"), rule.get("ToPort")
    if not isinstance(low, int) or not isinstance(high, int):
        return True
    return any(low <= port <= high for port in LISTENERS)


def network(probes, groups, cert_group):
    problems = [f"{k}: {probes.get(k)}, not {v}" for k, v in PROBES.items() if probes.get(k) != v]
    by_id = {g["GroupId"]: g for g in groups.get("SecurityGroups", [])}
    if set(by_id) != {EXCHANGE_GROUP, cert_group}:
        return problems + [f"described {sorted(by_id)}, not the exchange's and the cert custody group"]
    if by_id[cert_group].get("IpPermissions"):
        problems.append("the cert custody group has an ingress rule")
    internal = [p for p in by_id[EXCHANGE_GROUP].get("IpPermissions", []) if reaches(p)]
    if len(internal) != 1:
        problems.append(f"the exchange group has {len(internal)} rules reaching 9443 or 9444, not one")
    for p in internal:
        pairs = [u.get("GroupId") for u in p.get("UserIdGroupPairs", [])]
        if (p.get("IpProtocol"), p.get("FromPort"), p.get("ToPort")) != ("tcp", 9443, 9443) or pairs != [cert_group] \
                or p.get("IpRanges") or p.get("Ipv6Ranges") or p.get("PrefixListIds"):
            ranges = [r.get("CidrIp") for r in p.get("IpRanges", [])]
            problems.append(f"a rule {p.get('IpProtocol')} {p.get('FromPort')} from {ranges or pairs}, not tcp 9443 from the cert custody group alone")
    return problems


def mainnet(rc, output):
    return [] if rc == 0 and any(line.startswith("PASS M.1") for line in output.splitlines()) else [f"M.1 exited {rc}: {output.strip()[-200:]}"]


def line(number, problems, tested=None):
    if problems:
        return f"FAIL {number}: {'; '.join(problems)}"
    return f"PASS {number} {NAMES[number]}" + (f" (tested: {tested})" if tested else "")


def all_deposits(read_page):
    first = read_page(None)
    deposits = list(first.get("deposits", []))
    watermark = first.get("watermark")
    following = first.get("next")
    while following:
        page = read_page(following)
        deposits.extend(page.get("deposits", []))
        watermark = page.get("watermark") or watermark
        following = page.get("next")
    return deposits, watermark


def wallet_transactions(list_page):
    rows = []
    skip = 0
    while True:
        page = list_page(skip)
        rows.extend(page)
        if len(page) < WALLET_PAGE:
            return rows
        skip += len(page)


def cap_guard(usage, deposits, sends, address, house=None):
    if not isinstance(usage, dict):
        return ["limits_usage did not answer"]
    if WITHDRAW_SAT != DEPOSIT_SAT:
        return [f"WITHDRAW_SAT {WITHDRAW_SAT} is not DEPOSIT_SAT {DEPOSIT_SAT}: withdrawals do not equal deposits"]
    try:
        position = usage["position"]
        limits = usage["limits"]
        net = int(usage["net"])
        daily = int(usage["withdrawals"]["account"])
        exchange = int(usage["withdrawals"]["exchange"])
        house_balance = int(usage["house"])
        asset = usage["asset"]
    except (KeyError, TypeError, ValueError) as e:
        return [f"limits_usage did not answer the fields the caps use: {type(e).__name__}: {e}"]
    if asset != "BTC":
        return [f"limits_usage answered for {asset!r}, not BTC"]
    problems = []
    watermark = (deposits or {}).get("watermark") or {}
    if position.get("generation") != watermark.get("gen") \
            or int(position.get("seq", -1)) < int(watermark.get("seq", 0)):
        problems.append(f"the position {position.get('seq')} is older than the journal's {watermark.get('seq')}")
    credited = {(d.get("txid"), d.get("k")) for d in (deposits or {}).get("deposits", []) if d.get("state") == "credited"}
    own = {(s.get("txid"), s.get("vout")) for s in sends if s.get("category") == "receive"}
    pending = 0
    for send in sends:
        if send.get("category") != "send":
            continue
        txid = send.get("txid")
        destination = send.get("address")
        vout = send.get("vout")
        if txid is not None and vout is not None and (txid, vout) in credited:
            continue
        if txid is not None and vout is not None and (txid, vout) in own:
            continue
        if destination == address:
            if not txid or vout is None or send.get("amount") is None:
                problems.append(f"a funder send {txid!r} to {address} cannot be matched")
            else:
                pending += abs(sat(send["amount"]))
        elif house is not None and destination == house:
            continue
        else:
            problems.append(f"an unmatched funder send {txid} to {destination} of {send.get('amount')} sat")
    need_n = 2 * DEPOSIT_SAT
    need_day = 2 * WITHDRAW_SAT
    if limits.get("net") is not None and net + pending + need_n > int(limits["net"]):
        problems.append(f"the net deposits {net} plus pending {pending} plus {need_n} pass the net cap {limits['net']}")
    day_limit = 0 if limits.get("day") is None else int(limits["day"])
    if daily + need_day > day_limit:
        problems.append(f"the day's withdrawals {daily} plus {need_day} pass the day cap {day_limit}")
    if limits.get("exchange_day") is not None and exchange + need_day > int(limits["exchange_day"]):
        problems.append(
            f"the exchange's withdrawals {exchange} plus {need_day} pass the exchange day cap {limits['exchange_day']}")
    need_house = 2 * FEE_CAP_SAT
    if house_balance < need_house:
        problems.append(f"the house holds {house_balance} sat, less than two withdrawal fees ({need_house})")
    return problems


class Live:
    def __init__(self, origin, config):
        self.origin, self.config = origin, config
        self.key = config / "pilot-cert-smoke-withdraw.key"
        self.instance = self.out(["bash", str(CERT / "tf.sh"), "output", "-raw", "cert_custody_instance_id"])
        if self.instance == MAINNET_INSTANCE or not re.fullmatch(r"i-[0-9a-f]{17}", self.instance):
            raise RuntimeError(f"refused: the cert custody instance is {self.instance}")
        self.exchange_ip = self.out(["bash", str(ROOT / "deploy" / "aws" / "pilot-tf.sh"), "output", "-raw", "exchange_public_ip"])
        groups = self.aws("ec2", "describe-instances", "--instance-ids", self.instance, "--query", "Reservations[0].Instances[0].SecurityGroups")
        if [g.get("GroupName") for g in groups or []] != ["fbx-pilot-cert-custody"]:
            raise RuntimeError(f"the cert custody instance has the groups {groups}, not fbx-pilot-cert-custody alone")
        self.cert_group = groups[0]["GroupId"]

    def out(self, args, timeout=600, stdin=None):
        r = subprocess.run(args, capture_output=True, text=True, timeout=timeout, check=False, input=stdin)
        if r.returncode != 0:
            raise RuntimeError(f"{' '.join(args[:4])} exited {r.returncode}: {r.stderr.strip()[-300:]}")
        return r.stdout.strip()

    def cert(self, command):
        proxy = f"aws ssm start-session --region us-east-1 --target %h --document-name AWS-StartSSHSession --parameters portNumber=%p"
        return self.out(["ssh", "-o", f"UserKnownHostsFile={self.config / 'pilot-cert-known_hosts'}", "-o", "StrictHostKeyChecking=yes",
                         "-o", "BatchMode=yes", "-o", f"ProxyCommand={proxy}", "-i", str(self.config / "pilot-cert-ssh"),
                         f"ubuntu@{self.instance}", command])

    def exchange(self, command):
        return self.out(["ssh", "-o", f"UserKnownHostsFile={self.config / 'pilot-exchange-known_hosts'}", "-o", "StrictHostKeyChecking=yes",
                         "-o", "BatchMode=yes", "-i", str(self.config / "try-host-ssh"), f"admin@{self.exchange_ip}", command])

    def cli(self, wallet, *args):
        words = " ".join(f"'{a}'" for a in args)
        return json.loads(self.cert(f"sudo -n -u bitcoin-testnet4 bitcoin-cli -testnet4 -rpccookiefile=/run/bitcoin-testnet4/rpc.cookie "
                                    f"-rpcwallet={wallet} {words}") or "null")

    def api(self, method, target, body=None):
        raw = json.dumps(body).encode() if body is not None else b""
        status, answer = fbx_request.signed(self.origin, str(self.key), method, target, raw)
        if status != 200:
            raise RuntimeError(f"{method} {target} answered {status}: {answer}")
        return answer

    def aws(self, *args):
        return json.loads(self.out(["aws", "--region", "us-east-1", *args, "--output", "json"]) or "null")

    def service_lines(self, since):
        events = self.aws("logs", "filter-log-events", "--log-group-name", "fbx-pilot-cert-custody-service", "--start-time", str(int(since * 1000)))
        return [(e["timestamp"] / 1000, e["message"].strip()) for e in events.get("events", [])]

    def alarm_states(self, since):
        history = self.aws("cloudwatch", "describe-alarm-history", "--alarm-name", "fbx-pilot-cert-page", "--history-item-type", "StateUpdate",
                           "--start-date", time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(since)))
        return [json.loads(h["HistoryData"])["newState"]["stateValue"] for h in history.get("AlarmHistoryItems", [])]

    def health(self, since):
        lines = self.cert("sudo -n cat /var/log/fbx-custody/health.jsonl")
        return [h for h in map(json.loads, lines.splitlines()) if h.get("at", 0) >= since]

    def credits(self, txid):
        records = deposit_records(self.api("GET", "/v1/deposits"), txid)
        return len(records), (records[0] if len(records) == 1 else None)

    def custody_get(self, target):
        body = self.cert(f"curl -sS --fail-with-body --tlsv1.3 --cacert /etc/fbx-custody/tls/server-ca.pem "
                         f"--cert /etc/fbx-custody/tls/client.pem --key /etc/fbx-custody/tls/client.key 'https://{PRIVATE_IP}:9443{target}'")
        return json.loads(body)

    def deposit_and_watch(self, address, restart_at_confirmations=None):
        txid = self.cli(FUNDER, "-named", "sendtoaddress", f"address={address}", f"amount={Decimal(DEPOSIT_SAT) / 100_000_000}")
        observations, sixth_at, restarted = [], None, None
        deadline = time.time() + 6 * 3600
        while time.time() < deadline:
            confirmations = self.cli(FUNDER, "gettransaction", txid).get("confirmations", 0)
            now = time.time()
            if confirmations >= 6 and sixth_at is None:
                sixth_at = now
            if restart_at_confirmations and restarted is None and confirmations >= restart_at_confirmations:
                restarted = time.time()
                self.exchange("sudo -n systemctl restart fbx-pilot")
            balance = self.api("GET", "/v1/balance").get("btc_available")
            credits, amount = self.credits(txid)
            observations.append({"at": now, "confirmations": confirmations, "balance": balance, "credits": credits, "amount": amount})
            if sixth_at is not None and (observations[-1]["credits"] or now - sixth_at > CREDIT_AFTER_SIXTH_S):
                break
            time.sleep(POLL_S)
        return txid, observations, sixth_at, restarted

    def withdraw(self, destination, restart_after_prepared=False):
        started = time.time()
        made = self.api("POST", "/v1/withdrawals", {"asset": "BTC", "network": "bitcoin-testnet4", "to": destination,
                                                     "amount": str(Decimal(WITHDRAW_SAT) / 100_000_000)})
        states, probe, txid = [], None, None
        while time.time() - started <= SEND_BOUND_S:
            answer = self.api("GET", f"/v1/withdrawals/{made['id']}")
            states.append({"at": time.time(), "state": answer.get("state")})
            if restart_after_prepared and probe is None and answer.get("state") == PREPARED:
                probe = restart_during(self, made["id"])
            sent = [a for a in answer.get("attempts", []) if a.get("txid")]
            txid = sent[-1]["txid"] if sent else txid
            if answer.get("state") == "completed":
                break
            time.sleep(PREPARED_POLL_S if restart_after_prepared and probe is None else POLL_S)
        tx = self.cli(WALLET, "gettransaction", txid, "true", "true") if txid else None
        return started, states, tx, probe

    def reconciliation_after(self, last_at):
        deadline = time.time() + RECONCILE_BOUND_S
        while True:
            try:
                record = json.loads(Path(self.reconciliation).read_text())
            except (OSError, ValueError):
                record = None
            fresh = isinstance(record, dict) and isinstance(record.get("at"), (int, float)) and record["at"] > last_at
            if fresh or time.time() >= deadline:
                return record
            time.sleep(POLL_S)

    def operator_get(self, target):
        answer = self.operator_listener(target)
        if answer[0] != 200:
            raise RuntimeError(f"GET {target} on the operator listener answered {answer[0]}: {answer[2][:200]}")
        return json.loads(answer[2])

    def operator_listener(self, target):
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        tunnel = subprocess.Popen(["ssh", "-N", "-o", f"UserKnownHostsFile={self.config / 'pilot-exchange-known_hosts'}", "-o", "StrictHostKeyChecking=yes",
                                   "-o", "BatchMode=yes", "-o", "ExitOnForwardFailure=yes", "-i", str(self.config / "try-host-ssh"),
                                   "-L", f"127.0.0.1:{port}:127.0.0.1:9444", f"admin@{self.exchange_ip}"])
        try:
            deadline = time.time() + 30
            while time.time() < deadline:
                try:
                    socket.create_connection(("127.0.0.1", port), timeout=2).close()
                    break
                except OSError:
                    time.sleep(1)
            leaf = {"pem": self.config / "pilot-cert-operator.pem", "key": self.config / "pilot-cert-operator.key"}
            return pilot_custody_tls.ask(port, self.config / "pilot-cert-ca" / "server-ca.pem", leaf, path=target)
        finally:
            tunnel.kill()
            tunnel.wait()

    def operator_answer(self):
        return "refused" if self.operator_listener("/internal/v1/journal")[0] == "refused" else "accepted"

    def cap_usage(self, address, house=None):
        account = self.api("GET", "/v1/deposits?limit=1").get("account")
        usage = self.operator_get(f"/internal/v1/limits_usage?asset=BTC&account={account}")
        deposits, watermark = all_deposits(
            lambda before: self.api("GET", "/v1/deposits?limit=" + str(DEPOSITS_PAGE) + (f"&before={before}" if before else "")))
        sends = wallet_transactions(lambda skip: self.cli(FUNDER, "listtransactions", "*", str(WALLET_PAGE), str(skip)))
        head = self.api("GET", "/v1/deposits?limit=1").get("watermark") or watermark
        problems = cap_guard(usage, {"deposits": deposits, "watermark": head}, sends, address, house)
        latest = self.operator_get(f"/internal/v1/limits_usage?asset=BTC&account={account}")
        if isinstance(usage, dict) and isinstance(latest, dict):
            checked = usage.get("position") or {}
            moved = latest.get("position") or {}
            if (checked.get("generation"), str(checked.get("seq"))) != (moved.get("generation"), str(moved.get("seq"))):
                problems.append(f"the usage moved from {checked.get('seq')} to {moved.get('seq')} while the guard read the wallet")
        return problems

    def probes(self):
        seen = {}
        for port, name in ((9443, "internet to the exchange's public address:9443"), (9444, "internet to the exchange's public address:9444")):
            try:
                with socket.create_connection((self.exchange_ip, port), timeout=5):
                    seen[name] = "connected"
            except OSError:
                seen[name] = "no connection"
        code = self.cert(f"curl -s -o /dev/null -w '%{{http_code}}' --tlsv1.3 --cacert /etc/fbx-custody/tls/server-ca.pem "
                         f"--cert /etc/fbx-custody/tls/client.pem --key /etc/fbx-custody/tls/client.key https://{PRIVATE_IP}:9443/internal/v1/journal || true")
        seen["cert custody instance to 172.31.33.120:9443, custody leaf"] = "accepted" if code == "200" else f"answered {code}"
        seen["operator through ssh -L to loopback 9444, operator leaf"] = self.operator_answer()
        code = self.cert(f"curl -s -o /dev/null -w '%{{http_code}}' --connect-timeout 5 --tlsv1.3 --cacert /etc/fbx-custody/tls/server-ca.pem "
                         f"--cert /etc/fbx-custody/tls/client.pem --key /etc/fbx-custody/tls/client.key https://{PRIVATE_IP}:9444/internal/v1/journal || true")
        seen["cert custody instance to 172.31.33.120:9444, custody leaf"] = "no connection" if code == "000" else f"answered {code}"
        private = self.aws("ec2", "describe-instances", "--instance-ids", self.instance, "--query", "Reservations[0].Instances[0].[PrivateIpAddress,PublicIpAddress]")
        reach = self.exchange(f"timeout 5 bash -c '</dev/tcp/{private[0]}/22' && echo open || echo refused")
        seen["exchange host to the cert custody instance"] = "refused" if reach.endswith("refused") else "open"
        try:
            with socket.create_connection((private[1], 22), timeout=5):
                seen["internet to the cert custody instance"] = "open"
        except OSError:
            seen["internet to the cert custody instance"] = "refused"
        return seen


def smoke(live):
    out = []
    start_balance = sat(live.cli(WALLET, "getbalances")["mine"]["trusted"])
    rail_state = live.custody_get(f"/internal/v1/rail_state?rail={RAIL.replace('/', '%2F')}")
    out.append(line("E.1", house(live.cli(WALLET, "getaddressesbylabel", "house"), rail_state)))
    address = live.api("GET", f"/v1/deposit-address?rail={RAIL}").get("address")
    out.append(line("E.2", deposit_ismine(live.cli(WALLET, "getaddressinfo", address), address)))
    guard = live.cap_usage(address, (rail_state.get("house") or {}).get("address"))
    out.append(line("E.11", guard))
    if guard:
        return out
    txid, observations, sixth_at, _ = live.deposit_and_watch(address)
    out.append(line("E.3", credit(observations, sixth_at)))
    destination = live.cli(FUNDER, "getnewaddress")
    started, states, tx, _ = live.withdraw(destination)
    ismine = {o["scriptPubKey"].get("address"): live.cli(WALLET, "getaddressinfo", o["scriptPubKey"]["address"]).get("ismine")
              for o in (tx or {}).get("decoded", {}).get("vout", [])}
    pages = [{"at": t, "text": text} for t, text in live.service_lines(started) if text.startswith("page rail=")]
    out.append(line("E.4", withdrawal(states, started, tx, ismine, destination, pages, live.alarm_states(started))))
    txid2, _, _, restarted = live.deposit_and_watch(address, restart_at_confirmations=3)
    out.append(line("E.5", restart_credit(live.service_lines(restarted), restarted, live.credits(txid2)[0]) if restarted else ["no restart"]))
    destination2 = live.cli(FUNDER, "getnewaddress")
    _, states2, tx2, probe = live.withdraw(destination2, restart_after_prepared=True)
    sends = len([t for t in live.cli(WALLET, "listtransactions", "*", "1000") if t.get("address") == destination2 and t.get("category") == "send"])
    lines6 = live.service_lines(probe["restarted"]) if probe and probe["restarted"] else []
    out.append(line("E.6", restart_send(lines6, sends, probe), tested=probe and probe["side"]))
    restarted = time.time()
    live.cert("sudo -n systemctl restart bitcoind-testnet4")
    deadline = time.time() + NODE_RECOVER_BOUND_S
    while time.time() < deadline and not any(h["healthy"] == 1 and h["at"] > restarted + 60 for h in live.health(restarted)):
        time.sleep(POLL_S)
    out.append(line("E.7", node_restart(live.service_lines(restarted), restarted, live.alarm_states(restarted), live.health(restarted))))
    run_txs = [live.cli(WALLET, "gettransaction", t) for t in (txid, txid2)] + [t for t in (tx, tx2) if t]
    fees = sum(-sat(t.get("fee", 0)) for t in (tx, tx2) if t)
    last_at = last_transaction_at(run_txs)
    record = live.reconciliation_after(last_at)
    end_balance = sat(live.cli(WALLET, "getbalances")["mine"]["trusted"])
    out.append(line("E.8", reconciliation(record, last_at, start_balance, end_balance, 2 * DEPOSIT_SAT, 2 * WITHDRAW_SAT, fees)))
    groups = live.aws("ec2", "describe-security-groups", "--group-ids", EXCHANGE_GROUP, live.cert_group)
    out.append(line("E.9", network(live.probes(), groups, live.cert_group)))
    m1 = subprocess.run([sys.executable, "-I", str(ROOT / "check" / "mainnet_node_readonly.py"), "--since", os.environ.get("FBX_W0_TIME", "")],
                        capture_output=True, text=True, timeout=600, check=False)
    out.append(line("E.10", mainnet(m1.returncode, m1.stdout + m1.stderr)))
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("origin")
    parser.add_argument("--reconciliation", required=True,
                        help="3a-3 slice 4's reconciliation record for the run, as {\"at\": <Unix seconds>, \"differences\": [...]}, written after the run's last transaction")
    args = parser.parse_args()
    for tool in ("ssh", "aws", "terraform", "bash"):
        if shutil.which(tool) is None:
            sys.exit(f"FAIL: {tool} is required")
    if args.origin.rstrip("/") != f"https://{DOMAIN}":
        sys.exit(f"FAIL: the smoke runs against https://{DOMAIN} alone, not {args.origin}")
    if not os.environ.get("FBX_W0_TIME"):
        sys.exit("FAIL: FBX_W0_TIME must be the rollout's W0 time, for M.1")
    config = Path(os.environ.get("FBX_PILOT_CONFIG", Path.home() / ".config" / "fbx"))
    try:
        live = Live(args.origin.rstrip("/"), config)
        live.reconciliation = args.reconciliation
        lines = smoke(live)
    except RuntimeError as e:
        sys.exit(f"FAIL: {e}")
    for text in lines:
        print(text, flush=True)
    sys.exit(0 if len(lines) == len(NAMES) and all(t.startswith("PASS") for t in lines) else 1)


if __name__ == "__main__":
    main()
