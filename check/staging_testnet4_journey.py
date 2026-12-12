import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from decimal import Decimal
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "check"))
sys.path.insert(0, str(ROOT / "check" / "page_e2e"))
import staging_page as sp
import staging_words as words

CHAIN = "testnet4"
PROJECT = "fbx-staging"
RAIL = f"BTC/bitcoin-{CHAIN}"
DEPLOY = ROOT / "deploy"
STAGING = DEPLOY / "staging"
FILES = [DEPLOY / "compose.yaml", DEPLOY / "compose.identity.yaml", STAGING / "compose.staging.yaml", ROOT / "check" / "staging_page.compose.yaml"]
FUNDER = "fbx-staging-funder"
FEE_CAP = 5000
DEPOSIT_SATS = 20000
WITHDRAW_BTC = "0.0001"
FUNDER_FEE_RATE = 2
CHAIN_WAIT_S = 4 * 3600
BROWSER_TIMEOUT_S = 9 * 3600
results = []


class Broken(Exception):
    pass


def check(number, name, problems):
    results.append((number, name, problems))
    print(f"{'FAIL' if problems else 'PASS'} {number} {name}{': ' + '; '.join(problems) if problems else ''}", flush=True)


def run(argv, timeout=600, env=None):
    r = subprocess.run(argv, capture_output=True, text=True, timeout=timeout, check=False, env=env)
    if r.returncode != 0:
        raise Broken(f"{' '.join(argv[:4])} exited {r.returncode}: {r.stderr.strip()[-600:]}")
    return r.stdout


def cli(*args):
    return run(["docker", "exec", f"{PROJECT}-bitcoind-1", "bitcoin-cli", f"-chain={CHAIN}", "-datadir=/data", "-rpcconnect=127.0.0.1",
                "-rpccookiefile=/run/bitcoin/rpc.cookie", *args]).strip()


def journal():
    out = run(["docker", "exec", f"{PROJECT}-postgres-1", "psql", "-U", "postgres", "-d", "journal", "-tAc", "SELECT line FROM journal ORDER BY seq"])
    return [json.loads(l) for l in out.splitlines() if l.strip()]


def house_balance():
    lines = journal()
    ledger = next((l["account"] for l in lines if l["kind"] == "house_address" and l["body"]["rail"] == RAIL), None)
    balances = [l for l in lines if l["kind"] == "balance" and l["account"] == ledger]
    return int(balances[-1]["body"]["available"]) if balances else 0


def funder_sats():
    return words.trusted_sats(cli(f"-rpcwallet={FUNDER}", "getbalances"))


def deadline():
    labels = json.loads(run(["docker", "volume", "inspect", "-f", "{{json .Labels}}", f"{PROJECT}-marker"]))
    return int(labels["fbx.staging.launched"]) + sp.s.limit_hours() * 3600


def stack_env(state, ask, final, house_ready):
    launch = (state / "launch").read_text().strip()
    image = run(["docker", "inspect", "-f", "{{.Config.Image}}", f"{PROJECT}-custody-1"]).strip()
    return {**os.environ, "FBX_STAGING_STATE": str(state), "FBX_SECRETS": str(state / "secrets"), "FBX_ENVIRONMENT": "local",
            "FBX_STAGING_CHAIN_VOLUME": f"{PROJECT}-{CHAIN}-chain", "FBX_TAG": PROJECT, "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()),
            "FBX_CUSTODY_LEAF_KEYS": sp.spki(state / "tls" / "client.pem"), "FBX_OPERATOR_LEAF_KEYS": sp.spki(state / "tls" / "operator.pem"),
            "FBX_CUSTODY_IMAGE": image, "FBX_STAGING_JOURNAL": launch, "FBX_STAGING_WALLET": f"fbx-staging-{launch[:16]}",
            "FBX_STAGING_NETWORK": f"bitcoin-{CHAIN}", "FBX_STAGING_FINAL": str(final), "FBX_STAGING_ASK": str(ask),
            "FBX_STAGING_HOUSE_READY": "1" if house_ready else "0", "FBX_STAGING_DEPOSIT_SATS": str(DEPOSIT_SATS),
            "FBX_STAGING_WITHDRAW_BTC": WITHDRAW_BTC, "FBX_STAGING_CHAIN_WAIT_S": str(CHAIN_WAIT_S), "FBX_STAGING_DEADLINE": str(deadline())}


def compose(env, *args, popen=False, timeout=1800):
    argv = ["docker", "compose", "-p", PROJECT, "--project-directory", str(DEPLOY)]
    for f in FILES:
        argv += ["-f", str(f)]
    if popen:
        return subprocess.Popen([*argv, *args], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    return run([*argv, *args], timeout=timeout, env=env)


def serve(ask, n):
    request = json.loads((ask / f"ask-{n}.json").read_text())
    try:
        if request["do"] == "send":
            amount = str(Decimal(int(request["sats"])) / 100_000_000)
            txid = cli(f"-rpcwallet={FUNDER}", "-named", "sendtoaddress", f"address={request['to']}", f"amount={amount}", f"fee_rate={FUNDER_FEE_RATE}")
            answer = {"txid": txid}
        elif request["do"] == "address":
            answer = {"address": cli(f"-rpcwallet={FUNDER}", "getnewaddress", "withdrawal", "bech32")}
        else:
            answer = {"error": f"no such ask {request['do']!r}"}
    except Broken as e:
        answer = {"error": str(e)}
    sp.answer(ask, n, answer)


def house_step(state):
    r = subprocess.run(["bash", str(STAGING / "house.sh"), CHAIN], capture_output=True, text=True, timeout=1800, check=False)
    out = (r.stdout + r.stderr).strip()
    problems = [] if r.returncode == 0 else [f"house.sh exited {r.returncode}: {out[-800:]}"]
    if r.returncode == 0 and funder_sats() < DEPOSIT_SATS + FEE_CAP:
        address = cli(f"-rpcwallet={FUNDER}", "getnewaddress", "funder", "bech32")
        problems.append(f"the funder {FUNDER} holds {funder_sats()} sats, less than the deposit and its fee ({DEPOSIT_SATS + FEE_CAP}); send "
                        f"testnet4 coins to {address}")
    check("1", "the_house_is_funded_past_two_withdrawal_fees", problems)
    return not problems


def journey(state, ask, evidence, final):
    house_ready = house_step(state)
    before = house_balance() if house_ready else None
    resume = json.loads((evidence / "evidence.json").read_text()) if (evidence / "evidence.json").is_file() else {}
    session = state / "journey-session.json"
    env = stack_env(state, ask, final, house_ready)
    env["FBX_STAGING_RESUME"] = json.dumps(resume)
    if session.is_file():
        (ask / "session.json").write_bytes(session.read_bytes())
        os.chmod(ask / "session.json", 0o600)
    compose(env, "up", "-d", "--no-deps", "--quiet-pull", "page-origin")
    compose(env, "build", "page-test")
    passed = [a for k in ("FBX_STAGING_HOUSE_READY", "FBX_STAGING_DEPOSIT_SATS", "FBX_STAGING_WITHDRAW_BTC", "FBX_STAGING_CHAIN_WAIT_S", "FBX_STAGING_DEADLINE",
                           "FBX_STAGING_RESUME") for a in ("-e", k)]
    browser = compose(env, "run", "--rm", "--no-deps", "-T", *passed, "--entrypoint", "python3", "page-test", "-I", "-u",
                      "/test/staging_testnet4_browser.py", popen=True)
    served, started = 0, time.monotonic()
    while browser.poll() is None:
        if time.monotonic() - started > BROWSER_TIMEOUT_S:
            browser.kill()
            browser.wait()
            break
        while (ask / f"ask-{served}.json").is_file():
            serve(ask, served)
            served += 1
        time.sleep(1)
    log = browser.stdout.read()
    (evidence / "browser.log").write_text(log)
    print(log[-6000:], flush=True)
    for shot in sorted((ask / "shots").glob("*.png")) if (ask / "shots").is_dir() else []:
        shutil.copy2(shot, evidence / shot.name)
    if (ask / "session.json").is_file():
        shutil.copyfile(ask / "session.json", session)
        os.chmod(session, 0o600)
    outcome = json.loads((ask / "outcome.json").read_text()) if (ask / "outcome.json").is_file() else {"steps": []}
    wait = outcome.get("chain_wait")
    steps = {s["name"]: s["problems"] for s in outcome["steps"]}
    names = ["signs_up_verifies_the_email_and_enrols_totp_on_the_page", "the_funds_view_shows_a_testnet4_address_and_its_qr_code",
             "a_real_deposit_counts_its_confirmations_on_the_page_and_is_credited",
             "a_withdrawal_from_the_page_shows_its_txid_counts_confirmations_and_completes"]
    for n, name in enumerate(names, start=2):
        check(str(n), name, steps.get(name, ["the browser never reached this step"]))
    check(str(len(names) + 2), "the_browser_runs_every_step_to_the_end", [] if wait else sp.browser_exit(browser.returncode))
    if wait:
        outcome["results"] = [{"number": n, "name": name, "problems": p} for n, name, p in results]
        (evidence / "evidence.json").write_text(json.dumps(outcome, indent=1, sort_keys=True) + "\n")
        compose(env, "rm", "-sf", "page-origin")
        print(wait["message"], flush=True)
        print(f"resume: run this journey again with the same evidence folder {evidence}; it holds the deposit and withdrawal already sent, "
              f"so it sends no second one", flush=True)
        sys.exit(words.CHAIN_WAIT_EXIT)
    problems = []
    withdrawal = outcome.get("withdrawal") or {}
    completed = words.completed_withdrawals(journal(), withdrawal)
    if not withdrawal.get("txid") or len(completed) != 1 or before is None:
        problems.append(f"no single completed withdrawal of this run's number {withdrawal.get('id')} to account for: "
                        f"{len(completed)} withdrawal_completed records")
    else:
        fee = int(completed[0]["body"]["network_fee"])
        after = house_balance()
        launch = (state / "launch").read_text().strip()
        chain_fee = Decimal(words.fee_sats(cli(f"-rpcwallet=fbx-staging-{launch[:16]}", "gettransaction", withdrawal["txid"]))) / 100_000_000
        outcome["house"] = {"before": before, "after": after, "network_fee": fee, "chain_fee_btc": str(chain_fee)}
        if not 0 < fee <= FEE_CAP:
            problems.append(f"the network fee {fee} is outside 1 to the fee cap {FEE_CAP}")
        if before - after != fee:
            problems.append(f"the house went from {before} to {after} sats, not down by the network fee {fee}")
        if int(chain_fee * 100_000_000) != fee:
            problems.append(f"the transaction paid {chain_fee} BTC in fees on chain, not the journaled {fee} sats")
    check(str(len(names) + 3), "the_house_pays_the_withdrawals_network_fee_exactly", problems)
    outcome["results"] = [{"number": n, "name": name, "problems": p} for n, name, p in results]
    (evidence / "evidence.json").write_text(json.dumps(outcome, indent=1, sort_keys=True) + "\n")
    compose(env, "rm", "-sf", "page-origin")
    return len(names) + 3


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: staging_testnet4_journey.py <evidence folder>")
    evidence = Path(sys.argv[1])
    for tool in ("docker", "bash", "openssl"):
        if shutil.which(tool) is None:
            sys.exit(f"FAIL: {tool} is required")
    src = os.environ.get("FBX_CUSTODY_SRC", "")
    if not src or not (Path(src) / "crates" / "fbx-custody-service").is_dir():
        sys.exit("FAIL: FBX_CUSTODY_SRC must name the fbx-custody checkout the stack's custody image was built from")
    state = Path(os.environ.get("FBX_STAGING_ROOT", str(Path.home() / ".local" / "state"))) / PROJECT
    if not (state / "launch").is_file():
        sys.exit(f"FAIL: {state} holds no launch: run deploy/staging/up.sh {CHAIN} first")
    if (state / "stopped").is_file():
        sys.exit(f"FAIL: the stack was stopped: {(state / 'stopped').read_text().strip()}")
    final = sp.final_confirmations(src)
    evidence.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        ask = Path(tmp)
        try:
            count = journey(state, ask, evidence, final)
        except Broken as e:
            check("0", "every_docker_call_answers", [str(e)])
            count = -1
    sys.exit(sp.gate(results, count))


if __name__ == "__main__":
    main()
