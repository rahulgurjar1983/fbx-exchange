import fcntl
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "check"))
import staging_stack as s

RAIL = f"BTC/bitcoin-{s.CHAIN}"
FEE_CAP = 5000
SHORT = 5000
FUND = 80000
FINAL = 6
FUNDER = "fbx-staging-funder"
results = []


def check(number, name, problems):
    results.append((number, name, problems))
    print(f"{'FAIL' if problems else 'PASS'} {number} {name}{': ' + '; '.join(problems) if problems else ''}", flush=True)


def house(env, extra=None):
    r = subprocess.run(["bash", str(s.STAGING / "house.sh"), s.CHAIN], env={**env, **(extra or {})}, capture_output=True,
                       text=True, timeout=1800, check=False)
    return r.returncode, r.stdout + r.stderr[-3000:]


def journal():
    out = s.docker("exec", f"{s.PROJECT}-postgres-1", "psql", "-U", "postgres", "-d", "journal", "-tAc", "SELECT line FROM journal ORDER BY seq")
    return [json.loads(l) for l in out.splitlines() if l.strip()]


def facts(state):
    lines = journal()
    addresses = [l for l in lines if l["kind"] == "house_address" and l["body"]["rail"] == RAIL]
    funded = [l for l in lines if l["kind"] == "house_funded" and l["body"]["rail"] == RAIL]
    ledger = addresses[0]["account"] if addresses else None
    balances = [l for l in lines if l["kind"] == "balance" and l["account"] == ledger]
    launch = (state / "launch").read_text().strip()
    wallet = f"fbx-staging-{launch[:16]}"
    for _ in range(s.LEASE_TRIES):
        if wallet in json.loads(s.cli("listwallets")):
            break
        time.sleep(1)
    else:
        raise s.Broken(f"the custody service did not load its wallet {wallet} within {s.LEASE_TRIES} tries")
    labels = json.loads(s.cli(f"-rpcwallet={wallet}", "listlabels"))
    labelled = json.loads(s.cli(f"-rpcwallet={wallet}", "getaddressesbylabel", "house")) if "house" in labels else {}
    return {"addresses": [a["body"]["address"] for a in addresses], "funded": [int(f["body"]["identity"]["amount"]) for f in funded],
            "balance": int(balances[-1]["body"]["available"]) if balances else 0, "labelled": sorted(labelled), "wallet": wallet}


def journaled_house(state):
    port = s.port("exchange", "9443")
    tls = state / "tls"
    r = subprocess.run(["curl", "-sS", "--fail", "--max-time", "30", "--cert", str(tls / "client.pem"), "--key", str(tls / "client.key"),
                        "--cacert", str(tls / "ca.pem"), f"https://localhost:{port}/internal/v1/rail_state?rail={RAIL.replace('/', '%2F')}"],
                       capture_output=True, text=True, timeout=60, check=False)
    if r.returncode != 0:
        raise s.Broken(f"GET rail_state exited {r.returncode}: {r.stderr[-300:]}")
    return (json.loads(r.stdout).get("house") or {}).get("address")


def house_pair(env, extra):
    runs = [subprocess.Popen(["bash", str(s.STAGING / "house.sh"), s.CHAIN], env={**env, **extra}, stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, text=True) for _ in range(2)]
    return [(r.wait(timeout=1800), r.stdout.read()) for r in runs]


def funder_sends():
    return sorted({t["txid"] for t in json.loads(s.cli(f"-rpcwallet={FUNDER}", "listtransactions", "*", "1000")) if t["category"] == "send"})


def pending(state):
    path = state / "house-funding"
    return path.read_text().strip() if path.is_file() else None


def mine_and_wait(state, funded):
    s.cli("generatetoaddress", str(FINAL), s.not_ours_address())
    for _ in range(s.LEASE_TRIES):
        if facts(state)["funded"] == funded:
            return []
        time.sleep(1)
    return [f"the custody service did not journal house_funded {funded} after {FINAL} blocks: {facts(state)['funded']}"]


def mine_and_wait_final(state):
    txid = pending(state)
    s.cli("generatetoaddress", str(FINAL), s.not_ours_address())
    for _ in range(s.LEASE_TRIES):
        if any(l["kind"] == "house_funded" and l["body"]["identity"]["txid"] == txid for l in journal()):
            return
        time.sleep(1)
    raise s.Broken(f"the custody service did not journal the house funding {txid} after {FINAL} blocks")


def journey(env, state):
    rc, out = s.script(env, "up")
    if rc != 0:
        check("1", "up_brings_the_regtest_stack_up", [f"up.sh exited {rc}: {out}"])
        return
    check("1", "up_brings_the_regtest_stack_up", [])
    with open(state / "house.lock", "a") as held:
        fcntl.flock(held, fcntl.LOCK_EX)
        rc, out = house(env, {"FBX_STAGING_HOUSE_FUND": str(SHORT)})
        f = facts(state)
    problems = []
    if rc != 2 or "another house.sh holds" not in out:
        problems.append(f"house.sh beside a held house lock exited {rc}: {out}")
    if f["addresses"] or f["labelled"]:
        problems.append(f"house.sh beside a held lock journaled {f['addresses']} and labelled {f['labelled']}")
    check("2", "house_refuses_while_another_house_run_holds_the_lock", problems)
    runs = house_pair(env, {"FBX_STAGING_HOUSE_FUND": str(SHORT)})
    f = facts(state)
    sends = funder_sends()
    problems = []
    if [rc for rc, _ in runs] != [2, 2]:
        problems.append(f"two house.sh at once exited {[rc for rc, _ in runs]}, not 2 and 2: {runs}")
    if len(f["labelled"]) != 1 or f["addresses"] != f["labelled"] or journaled_house(state) != f["labelled"][0]:
        problems.append(f"two house.sh at once left the journal's house addresses {f['addresses']}, the wallet's labels {f['labelled']} "
                        f"and rail_state's {journaled_house(state)}, not one address")
    if len(sends) != 1 or pending(state) != sends[0]:
        problems.append(f"two house.sh at once made the funder sends {sends}, and the state holds the pending funding {pending(state)}")
    check("3", "two_house_runs_at_once_post_one_house_address_and_send_once", problems)
    rc, out = house(env, {"FBX_STAGING_HOUSE_FUND": str(SHORT)})
    problems = []
    if rc != 2 or f"{sends[0] if sends else '?'} has 0 confirmations" not in out:
        problems.append(f"house.sh before the funding is final exited {rc}: {out}")
    if funder_sends() != sends:
        problems.append(f"house.sh before the funding is final sent again: {funder_sends()}, was {sends}")
    check("4", "house_again_before_the_funding_is_credited_sends_nothing", problems)
    problems = mine_and_wait(state, [SHORT])
    rc, out = house(env)
    f = facts(state)
    if rc != 2 or f"less than two withdrawal fees ({2 * FEE_CAP} sats" not in out:
        problems.append(f"house.sh with the house at {SHORT} sats exited {rc}: {out}")
    if f["balance"] != SHORT or len(funder_sends()) != 2 or pending(state) not in funder_sends() or pending(state) == sends[0]:
        problems.append(f"the house holds {f['balance']} sats, the funder sent {funder_sends()} and the pending funding is {pending(state)}")
    check("5", "house_below_two_withdrawal_fees_after_a_credited_funding_funds_once_more", problems)
    problems = mine_and_wait(state, [SHORT, FUND])
    rc, out = house(env)
    f = facts(state)
    want = SHORT + FUND
    if rc != 0 or f"holds {want} sats" not in out:
        problems.append(f"house.sh exited {rc}: {out}")
    if len(f["labelled"]) != 1 or f["addresses"] != f["labelled"]:
        problems.append(f"the journal's house addresses {f['addresses']} are not the custody wallet's one house label {f['labelled']}")
    if journaled_house(state) != (f["labelled"] or [None])[0]:
        problems.append(f"rail_state's house address {journaled_house(state)} is not the wallet's {f['labelled']}")
    if f["funded"] != [SHORT, FUND] or f["balance"] != want or pending(state) is not None:
        problems.append(f"the journal holds house_funded {f['funded']}, a house balance of {f['balance']} and the state the pending "
                        f"funding {pending(state)}, not {[SHORT, FUND]}, {want} and none")
    if not re.search(rf"house {re.escape((f['labelled'] or ['?'])[0])} on {re.escape(RAIL)}", out):
        problems.append(f"house.sh does not report the house address and rail: {out[-400:]}")
    check("6", "house_posts_the_wallets_house_address_and_funds_it_past_two_fees", problems)
    rc, out = house(env)
    g = facts(state)
    problems = [] if rc == 0 and g == f and len(funder_sends()) == 2 else [f"house.sh again exited {rc} and changed {f} to {g}: {out}"]
    check("7", "house_again_posts_and_funds_nothing_new", problems)


def main():
    for tool in ("docker", "curl", "bash", "systemctl"):
        if shutil.which(tool) is None:
            s.fail(f"{tool} is required")
    src = os.environ.get("FBX_CUSTODY_SRC", "")
    if not src or not (Path(src) / "crates" / "fbx-custody-service").is_dir():
        s.fail("FBX_CUSTODY_SRC must name a clean fbx-custody checkout: the stack runs the real custody service")
    if not (s.STAGING / "house.sh").is_file():
        s.fail("deploy/staging/house.sh is missing")
    if not os.environ.get("XDG_RUNTIME_DIR"):
        os.environ["XDG_RUNTIME_DIR"] = f"/run/user/{os.getuid()}"
    try:
        if s.anything_left() or s.exists("volume", s.MARKER) or s.exists("volume", s.CHAIN_VOLUME):
            s.fail(f"{s.PROJECT} has containers, volumes, a marker or a chain volume from an earlier run; remove them first")
    except s.Broken as e:
        s.fail(str(e))
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        state = tmp / s.PROJECT
        env = {k: v for k, v in os.environ.items() if k != "COMPOSE_PROJECT_NAME"}
        env.update({"FBX_STAGING_ROOT": str(tmp), "FBX_PORT": "", "FBX_MAIL_PORT": "", "FBX_STAGING_CUSTODY_PORT": "",
                    "FBX_STAGING_OPERATOR_PORT": "", "FBX_CUSTODY_SRC": src})
        try:
            journey(env, state)
        except s.Broken as e:
            check("0", "every_docker_call_answers", [str(e)])
        finally:
            problems = []
            if s.exists("volume", s.MARKER):
                rc, out = s.script(env, "wipe", "--abandon")
                if rc != 0:
                    problems.append(f"the final wipe.sh exited {rc}: {out}")
            if s.exists("volume", s.CHAIN_VOLUME):
                r = subprocess.run(["docker", "volume", "rm", s.CHAIN_VOLUME], capture_output=True, text=True, timeout=120, check=False)
                if r.returncode != 0:
                    problems.append(f"docker volume rm exited {r.returncode}: {r.stderr[-300:]}")
            if s.anything_left():
                problems.append(f"{s.PROJECT} still has {s.anything_left()}")
            check("8", "the_check_leaves_nothing_behind", problems)
    if any(problems for _, _, problems in results) or len(results) != 8:
        sys.exit(1)


if __name__ == "__main__":
    main()
