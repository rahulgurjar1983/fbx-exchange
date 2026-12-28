import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from decimal import Decimal
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "check"))
import staging_house as h
import staging_stack as s

DEPLOY = ROOT / "deploy"
OVERLAY = ROOT / "check" / "staging_page.compose.yaml"
FILES = [DEPLOY / "compose.yaml", DEPLOY / "compose.identity.yaml", s.STAGING / "compose.staging.yaml",
         s.STAGING / "compose.staging-regtest.yaml", OVERLAY]
FUNDER = "fbx-staging-funder"
BROWSER_TIMEOUT_S = 3600
STEPS = ["signs_up_verifies_the_email_and_enrols_totp_on_the_page", "custody_staging_has_no_claim_faucet",
         "the_funds_view_shows_a_real_deposit_address",
         "a_real_deposit_counts_its_confirmations_and_is_credited_after_final",
         "over_cap_arrival_remains_visible_after_reload",
         "a_withdrawal_at_aal2_is_sent_confirmed_and_completed_with_its_txid"]
EVIDENCE = ("outcome.json", "over-cap.png", "over-cap-restart.png")
EXPECTED = {"the_funds_view_shows_a_real_deposit_address": ("the Funds view shows no deposit address for bitcoin-regtest; it says: ",
                                                             "BTC on bitcoin-regtest is not supported on this page.")}
results = []


def expected(name, problems):
    want = EXPECTED.get(name)
    if want is None:
        return problems
    if not problems:
        return [f"passed, but it is expected to fail with {want[0]!r}: remove the expectation from check/staging_page.py"]
    if len(problems) == 1 and problems[0].startswith(want[0]) and want[1] in problems[0]:
        return []
    return problems


def browser_exit(code):
    return [] if code == 0 else [f"the browser exited {code}, not 0, so it did not run every step to the end"]


def evidence_folder(argv):
    if len(argv) > 2:
        sys.exit("usage: staging_page.py [evidence folder]")
    if len(argv) == 2:
        return Path(argv[1])
    return Path(os.environ.get("FBX_STAGING_EVIDENCE", str(Path.home() / ".local" / "state" / "fbx-staging-page-evidence")))


def retain(evidence, ask, launch):
    sources = [ask / name for name in EVIDENCE if (ask / name).is_file()]
    if not sources:
        return None
    folder = evidence / (launch[:16] or "unknown")
    folder.mkdir(parents=True, exist_ok=True)
    for source in sources:
        shutil.copy2(source, folder / source.name)
    return folder


def browser_problems(path):
    text = Path(path).read_text()
    start = text.find("def over_cap_arrival(page):")
    end = text.find("\ndef deposit_journey(page):", start)
    if start < 0 or end < 0:
        return [f"{Path(path).name} has no over_cap_arrival step"]
    step = text[start:end]
    helper_at = text.find("def after_reload(page, txid, amount, before):")
    helper = text[helper_at:text.find("\ndef ", helper_at + 1)] if helper_at >= 0 else ""
    problems = []
    if 'page.goto("/#funds")' in step:
        problems.append("the over-cap step navigates to a fragment, which can be a same-document navigation")
    reload_at = step.find("page.reload()")
    if reload_at < 0:
        return problems + ["the over-cap step never reloads the page"]
    if step.find("after_reload(page", reload_at) < 0:
        problems.append("the over-cap step does not reread the row after the reload")
    for what, needle in (("the signed-in API reason", 'read(page, "/v1/deposits")'),
                         ("the available balance", 'read(page, "/v1/balance")')):
        if needle not in helper:
            problems.append(f"the over-cap step does not reread {what} after the reload")
    if '"over_limit"' not in helper:
        problems.append("the over-cap step does not compare the API reason with over_limit")
    restart_at = step.find('ask("restart")')
    if restart_at < 0:
        problems.append("the over-cap step does not restart the exchange")
    else:
        if step.find("after_reload(page", restart_at) < 0:
            problems.append("the over-cap step does not reread the row after the restart")
        if step.find("no_claim_faucet(page)", restart_at) < 0:
            problems.append("the over-cap step does not reread the faucet after the restart")
    return problems


def gate(found, count):
    return 0 if len(found) == count and not any(problems for _, _, problems in found) else 1


def check(number, name, problems):
    judged = expected(name, problems)
    results.append((number, name, judged))
    note = f" (expected on regtest: {problems[0]})" if problems and not judged else ""
    print(f"{'FAIL' if judged else 'PASS'} {number} {name}{': ' + '; '.join(judged) if judged else note}", flush=True)


def final_confirmations(src):
    found = re.findall(r"(?m)^pub const FINAL: u64 = ([0-9]+);$", (Path(src) / "crates" / "fbx-custody-service" / "src" / "pass.rs").read_text())
    if len(found) != 1:
        s.fail("the custody source holds no single FINAL")
    return int(found[0])


def spki(pem):
    public = subprocess.run(["openssl", "x509", "-in", str(pem), "-pubkey", "-noout"], capture_output=True, timeout=60, check=True).stdout
    der = subprocess.run(["openssl", "pkey", "-pubin", "-outform", "DER"], input=public, capture_output=True, timeout=60, check=True).stdout
    return hashlib.sha256(der).hexdigest()


def deposit_sats():
    found = re.findall(r"(?m)^DEPOSIT_SATS = ([0-9]+)$", (ROOT / "check" / "page_e2e" / "staging_browser.py").read_text())
    if len(found) != 1:
        s.fail("the staging browser holds no single DEPOSIT_SATS")
    return int(found[0])


def over_cap_sats(net, deposit):
    if not isinstance(net, str) or not net.isdigit() or int(net) < deposit:
        raise s.Broken("the launch terms' BTC net cap is below the normal deposit's sats, so the over-cap page step cannot run")
    return int(net) + 1


def compose_env(base, state, ask, final):
    launch = (state / "launch").read_text().strip()
    image = s.docker("inspect", "-f", "{{.Config.Image}}", f"{s.PROJECT}-custody-1").strip()
    net = (json.loads((state / "terms.json").read_text()).get("limits") or {}).get("BTC", {}).get("net")
    over = over_cap_sats(net, deposit_sats())
    return {**base, "FBX_STAGING_STATE": str(state), "FBX_SECRETS": str(state / "secrets"), "FBX_ENVIRONMENT": "local",
            "FBX_STAGING_CHAIN_VOLUME": s.CHAIN_VOLUME, "FBX_TAG": s.PROJECT, "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()),
            "FBX_CUSTODY_LEAF_KEYS": spki(state / "tls" / "client.pem"), "FBX_OPERATOR_LEAF_KEYS": spki(state / "tls" / "operator.pem"),
            "FBX_CUSTODY_IMAGE": image, "FBX_STAGING_JOURNAL": launch, "FBX_STAGING_WALLET": f"fbx-staging-{launch[:16]}",
            "FBX_STAGING_NETWORK": f"bitcoin-{s.CHAIN}", "FBX_STAGING_FINAL": str(final), "FBX_STAGING_ASK": str(ask),
            "FBX_STAGING_OVER_CAP_SATS": str(over)}


def compose(env, *args, timeout=1800, popen=False):
    argv = ["docker", "compose", "-p", s.PROJECT, "--project-directory", str(DEPLOY)]
    for f in FILES:
        argv += ["-f", str(f)]
    if popen:
        return subprocess.Popen([*argv, *args], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    r = subprocess.run([*argv, *args], env=env, capture_output=True, text=True, timeout=timeout, check=False)
    if r.returncode != 0:
        raise s.Broken(f"docker compose {' '.join(args[:3])} exited {r.returncode}: {r.stderr[-800:]}")
    return r.stdout


def answer(ask, n, body):
    part = ask / f"answer-{n}.json.part"
    part.write_text(json.dumps(body))
    part.replace(ask / f"answer-{n}.json")


def serve(ask, n, sink, env):
    request = json.loads((ask / f"ask-{n}.json").read_text())
    try:
        if request["do"] == "restart":
            compose(env, "restart", "exchange")
            answer(ask, n, {"ok": True})
        elif request["do"] == "send":
            amount = str(Decimal(int(request["sats"])) / 100_000_000)
            txid = s.cli(f"-rpcwallet={FUNDER}", "-named", "sendtoaddress", f"address={request['to']}", f"amount={amount}", "fee_rate=2")
            s.hand_over(s.cli, FUNDER, txid)
            answer(ask, n, {"txid": txid})
        elif request["do"] == "mine":
            s.cli("generatetoaddress", str(int(request["blocks"])), sink)
            answer(ask, n, {"height": int(s.cli("getblockcount"))})
        elif request["do"] == "address":
            answer(ask, n, {"address": s.cli(f"-rpcwallet={FUNDER}", "getnewaddress", "withdrawal", "bech32")})
        else:
            answer(ask, n, {"error": f"no such ask {request['do']!r}"})
    except s.Broken as e:
        answer(ask, n, {"error": str(e)})


def house_balance(state):
    return h.facts(state)["balance"]


def journey(env, state, ask, final):
    rc, out = s.script(env, "up")
    if rc != 0:
        check("1", "up_and_house_bring_the_regtest_stack_up_with_a_funded_house", [f"up.sh exited {rc}: {out}"])
        return
    for _ in range(3):
        rc, out = h.house(env)
        if rc != 2 or "run house.sh again after" not in out:
            break
        h.mine_and_wait_final(state)
    if rc != 0:
        check("1", "up_and_house_bring_the_regtest_stack_up_with_a_funded_house", [f"house.sh exited {rc}: {out}"])
        return
    check("1", "up_and_house_bring_the_regtest_stack_up_with_a_funded_house", [])
    before = house_balance(state)
    cenv = compose_env(env, state, ask, final)
    compose(cenv, "up", "-d", "--no-deps", "--quiet-pull", "page-origin")
    compose(cenv, "build", "page-test")
    sink = s.not_ours_address()
    run = compose(cenv, "run", "--rm", "--no-deps", "-T", "page-test", popen=True)
    served, started = 0, time.monotonic()
    while run.poll() is None:
        if time.monotonic() - started > BROWSER_TIMEOUT_S:
            run.kill()
            break
        while (ask / f"ask-{served}.json").is_file():
            serve(ask, served, sink, cenv)
            served += 1
        time.sleep(0.5)
    print(run.stdout.read()[-6000:], flush=True)
    check(str(len(STEPS) + 2), "the_browser_runs_every_step_to_the_end", browser_exit(run.returncode))
    outcome_file = ask / "outcome.json"
    outcome = json.loads(outcome_file.read_text()) if outcome_file.is_file() else {"steps": []}
    steps = {step["name"]: step["problems"] for step in outcome["steps"]}
    for n, name in enumerate(STEPS, start=2):
        check(str(n), name, steps.get(name, ["the browser never reached this step"]))
    problems = []
    withdrawal = outcome.get("withdrawal") or {}
    lines = h.journal()
    completed = [l for l in lines if l["kind"] == "withdrawal_completed"]
    if not withdrawal.get("txid") or len(completed) != 1:
        problems.append(f"no single completed withdrawal to account for: {len(completed)} withdrawal_completed records")
    else:
        fee = int(completed[0]["body"]["network_fee"])
        after = house_balance(state)
        if not 0 < fee <= h.FEE_CAP:
            problems.append(f"the network fee {fee} is outside 1 to the fee cap {h.FEE_CAP}")
        if before - after != fee:
            problems.append(f"the house went from {before} to {after} sats, not down by the network fee {fee}")
        launch = (state / "launch").read_text().strip()
        chain_fee = -Decimal(json.loads(s.cli(f"-rpcwallet=fbx-staging-{launch[:16]}", "gettransaction", withdrawal["txid"]), parse_float=Decimal)["fee"])
        if int(chain_fee * 100_000_000) != fee:
            problems.append(f"the transaction paid {chain_fee} BTC in fees on chain, not the journaled {fee} sats")
    check(str(len(STEPS) + 3), "the_house_pays_the_withdrawals_network_fee_exactly", problems)


def main():
    evidence = evidence_folder(sys.argv)
    for tool in ("docker", "curl", "bash", "openssl", "systemctl"):
        if shutil.which(tool) is None:
            s.fail(f"{tool} is required")
    src = os.environ.get("FBX_CUSTODY_SRC", "")
    if not src or not (Path(src) / "crates" / "fbx-custody-service").is_dir():
        s.fail("FBX_CUSTODY_SRC must name a clean fbx-custody checkout: the stack runs the real custody service")
    for path in (s.STAGING / "house.sh", ROOT / "check" / "page_e2e" / "staging_browser.py", OVERLAY):
        if not path.is_file():
            s.fail(f"{path} is missing")
    final = final_confirmations(src)
    if not os.environ.get("XDG_RUNTIME_DIR"):
        os.environ["XDG_RUNTIME_DIR"] = f"/run/user/{os.getuid()}"
    try:
        if s.anything_left() or s.exists("volume", s.MARKER) or s.exists("volume", s.CHAIN_VOLUME):
            s.fail(f"{s.PROJECT} has containers, volumes, a marker or a chain volume from an earlier run; remove them first")
    except s.Broken as e:
        s.fail(str(e))
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        state, ask = tmp / s.PROJECT, tmp / "ask"
        ask.mkdir()
        env = {k: v for k, v in os.environ.items() if k != "COMPOSE_PROJECT_NAME"}
        env.update({"FBX_STAGING_ROOT": str(tmp), "FBX_PORT": "", "FBX_MAIL_PORT": "", "FBX_STAGING_CUSTODY_PORT": "",
                    "FBX_STAGING_OPERATOR_PORT": "", "FBX_CUSTODY_SRC": src})
        try:
            journey(env, state, ask, final)
        except s.Broken as e:
            check("0", "every_docker_call_answers", [str(e)])
        finally:
            launch = (state / "launch").read_text().strip() if (state / "launch").is_file() else ""
            kept = retain(evidence, ask, launch)
            if kept is not None:
                print(f"the screenshot and its outcome are kept in {kept}", flush=True)
            problems = []
            if s.exists("volume", s.MARKER):
                rc, out = s.script(env, "wipe", "--abandon")
                if rc != 0:
                    problems.append(f"the final wipe.sh exited {rc}: {out}")
            if s.exists("volume", s.CHAIN_VOLUME):
                r = subprocess.run(["docker", "volume", "rm", s.CHAIN_VOLUME], capture_output=True, text=True, timeout=120, check=False)
                if r.returncode != 0:
                    problems.append(f"docker volume rm exited {r.returncode}: {r.stderr[-300:]}")
            images = [i for i in s.docker("images", "--format", "{{.Repository}}:{{.Tag}}").split() if i == f"fbx-page-test:{s.PROJECT}"]
            if images:
                r = subprocess.run(["docker", "image", "rm", *images], capture_output=True, text=True, timeout=600, check=False)
                if r.returncode != 0:
                    problems.append(f"docker image rm exited {r.returncode}: {r.stderr[-300:]}")
            if s.anything_left():
                problems.append(f"{s.PROJECT} still has {s.anything_left()}")
            check(str(len(STEPS) + 4), "the_check_leaves_nothing_behind", problems)
    sys.exit(gate(results, len(STEPS) + 4))


if __name__ == "__main__":
    main()
