import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "check"))
import staging_stack as s

RAIL = f"BTC/bitcoin-{s.CHAIN}"
FEE_CAP = 5000
SHORT = 5000
FUND = 80000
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
    labelled = json.loads(s.cli(f"-rpcwallet={wallet}", "getaddressesbylabel", "house"))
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


def journey(env, state):
    rc, out = s.script(env, "up")
    if rc != 0:
        check("1", "up_brings_the_regtest_stack_up", [f"up.sh exited {rc}: {out}"])
        return
    check("1", "up_brings_the_regtest_stack_up", [])
    rc, out = house(env, {"FBX_STAGING_HOUSE_FUND": str(SHORT)})
    f = facts(state)
    problems = []
    if rc != 2 or f"less than two withdrawal fees ({2 * FEE_CAP} sats" not in out:
        problems.append(f"house.sh with {SHORT} sats exited {rc}: {out}")
    if f["funded"] != [SHORT] or f["balance"] != SHORT:
        problems.append(f"the journal holds house_funded {f['funded']} and a house balance of {f['balance']}, not {SHORT}")
    check("2", "house_refuses_the_journey_below_two_withdrawal_fees_after_a_real_funding", problems)
    rc, out = house(env)
    f = facts(state)
    problems = []
    want = SHORT + FUND
    if rc != 0 or f"holds {want} sats" not in out:
        problems.append(f"house.sh exited {rc}: {out}")
    if len(f["labelled"]) != 1 or f["addresses"] != f["labelled"]:
        problems.append(f"the journal's house addresses {f['addresses']} are not the custody wallet's one house label {f['labelled']}")
    if journaled_house(state) != (f["labelled"] or [None])[0]:
        problems.append(f"rail_state's house address {journaled_house(state)} is not the wallet's {f['labelled']}")
    if f["funded"] != [SHORT, FUND] or f["balance"] != want:
        problems.append(f"the journal holds house_funded {f['funded']} and a house balance of {f['balance']}, not {[SHORT, FUND]} and {want}")
    if not re.search(rf"house {re.escape((f['labelled'] or ['?'])[0])} on {re.escape(RAIL)}", out):
        problems.append(f"house.sh does not report the house address and rail: {out[-400:]}")
    check("3", "house_posts_the_wallets_house_address_and_funds_it_past_two_fees", problems)
    rc, out = house(env)
    g = facts(state)
    problems = [] if rc == 0 and g == f else [f"house.sh again exited {rc} and changed {f} to {g}: {out}"]
    check("4", "house_again_posts_and_funds_nothing_new", problems)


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
            check("5", "the_check_leaves_nothing_behind", problems)
    if any(problems for _, _, problems in results) or len(results) != 5:
        sys.exit(1)


if __name__ == "__main__":
    main()
