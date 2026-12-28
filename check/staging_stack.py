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
import fbx_request

STAGING = ROOT / "deploy" / "staging"
CHAIN = "regtest"
PROJECT = "fbx-staging-check"
MARKER = f"{PROJECT}-marker"
CHAIN_VOLUME = f"{PROJECT}-{CHAIN}-chain"
TIMER = f"fbx-staging-stop-{PROJECT}.timer"
SATS = Decimal(100_000_000)
KEPT = ["terms.json", "operator-1.pem", "operator-2.pem", "tls/ca.pem", "tls/server.pem", "tls/client.pem",
        "tls/operator.pem", "secrets/master_key"]
LEASE_TRIES = 120
NOT_OURS = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
results = []
skips = []


class Broken(Exception):
    pass


def fail(message):
    sys.exit(f"FAIL: {message}")


def check(number, name, problems):
    results.append((number, name, problems))
    print(f"{'FAIL' if problems else 'PASS'} {number} {name}{': ' + '; '.join(problems) if problems else ''}", flush=True)


def skip(number, name, reason):
    skips.append((number, name, reason))
    print(f"SKIP {number} {name}: {reason}", flush=True)


def limit_hours():
    found = re.findall(r"(?m)^journal_limit_hours=([0-9]+)$", (STAGING / "lib.sh").read_text())
    if len(found) != 1:
        fail("deploy/staging/lib.sh holds no single journal_limit_hours")
    return int(found[0])


def script(env, name, *args, timeout=5400):
    r = subprocess.run(["bash", str(STAGING / f"{name}.sh"), CHAIN, *args], env=env, capture_output=True, text=True,
                       timeout=timeout, check=False)
    return r.returncode, r.stdout + r.stderr[-3000:]


def docker(*args, timeout=600):
    r = subprocess.run(["docker", *args], capture_output=True, text=True, timeout=timeout, check=False)
    if r.returncode != 0:
        raise Broken(f"docker {' '.join(args[:3])} exited {r.returncode}: {r.stderr.strip()[-400:]}")
    return r.stdout


def exists(kind, name):
    r = subprocess.run(["docker", kind, "inspect", name], capture_output=True, text=True, timeout=120, check=False)
    if r.returncode != 0 and "no such" not in r.stderr.lower():
        raise Broken(f"docker {kind} inspect {name} exited {r.returncode}: {r.stderr.strip()[-300:]}")
    return r.returncode == 0


def project_volumes():
    return sorted(docker("volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={PROJECT}").split())


def running():
    return sorted(docker("ps", "-q", "--filter", f"label=com.docker.compose.project={PROJECT}").split())


def anything_left():
    return docker("ps", "-aq", "--filter", f"label=com.docker.compose.project={PROJECT}").split() + project_volumes()


def cli(*args):
    return docker("exec", f"{PROJECT}-bitcoind-1", "bitcoin-cli", f"-{CHAIN}", "-datadir=/data", "-rpcconnect=127.0.0.1",
                  "-rpccookiefile=/run/bitcoin/rpc.cookie", *args).strip()


def hand_over(cli, wallet, txid):
    sent = json.loads(cli(f"-rpcwallet={wallet}", "gettransaction", txid))
    if sent["confirmations"] == 0:
        cli("sendrawtransaction", sent["hex"])


def not_ours_address():
    info = json.loads(cli("getdescriptorinfo", f"wpkh({NOT_OURS})"))
    return json.loads(cli("deriveaddresses", info["descriptor"]))[0]


def state_digests(state):
    found = {}
    for name in KEPT:
        path = state / name
        found[name] = hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else None
    launch = state / "launch"
    found["launch"] = launch.read_text().strip() if launch.is_file() else None
    return found


def marker_labels():
    if not exists("volume", MARKER):
        return None
    return json.loads(docker("volume", "inspect", "-f", "{{json .Labels}}", MARKER))


def timer_at():
    r = subprocess.run(["systemctl", "--user", "show", TIMER, "--timestamp=unix", "-p", "ActiveState", "-p", "TimersCalendar"],
                       capture_output=True, text=True, timeout=60, check=False)
    if r.returncode != 0:
        raise Broken(f"systemctl --user show {TIMER} exited {r.returncode}: {r.stderr[-300:]}")
    props = dict(line.split("=", 1) for line in r.stdout.splitlines() if "=" in line)
    if props.get("ActiveState") != "active":
        return None
    at = re.findall(r"next_elapse=@([0-9]+)", props.get("TimersCalendar", ""))
    return int(at[0]) if len(at) == 1 else None


def containers():
    ids = docker("ps", "-aq", "--no-trunc", "--filter", f"label=com.docker.compose.project={PROJECT}").split()
    return sorted(ids)


def port(service, target):
    out = docker("port", f"{PROJECT}-{service}-1", target).strip()
    if not out:
        raise Broken(f"{service} publishes no port for {target}")
    return out.splitlines()[0].rsplit(":", 1)[1]


def rails_equal_terms(state):
    problems = []
    terms = json.loads((state / "terms.json").read_text())
    line = docker("exec", f"{PROJECT}-exchange-1", "fbx-exchange", "key", "create", "--account", "new", "--scope", "read")
    key = Path(state) / "check-read-key.json"
    fd = os.open(key, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(line.strip().splitlines()[-1])
    status, answer = fbx_request.signed(f"http://127.0.0.1:{port('exchange', '8081')}", str(key), "GET", "/v1/rails")
    key.unlink()
    if status != 200:
        return [f"/v1/rails answered {status}: {answer}"]
    served = sorted((f"{r['asset']}/{r['network']}", Decimal(r["minimum"]) * SATS) for r in answer["rails"])
    wanted = sorted((t["rail"], Decimal(t["minimum"])) for t in terms["rails"])
    if served != wanted:
        problems.append(f"/v1/rails serves {served}, not the terms' {wanted}")
    if [t["rail"] for t in terms["rails"]] != [f"BTC/bitcoin-{CHAIN}"]:
        problems.append(f"the terms' rails are {[t['rail'] for t in terms['rails']]}, not BTC/bitcoin-{CHAIN} alone")
    return problems


def custody_holds_the_lease():
    name = f"{PROJECT}-custody-1"
    for _ in range(LEASE_TRIES):
        r = subprocess.run(["docker", "logs", name], capture_output=True, text=True, timeout=120, check=False)
        if r.returncode != 0:
            return [f"docker logs {name} exited {r.returncode}: {r.stderr[-300:]}"]
        if "lease held" in r.stdout.splitlines():
            pages = [l for l in r.stderr.splitlines() if l.startswith(f"page rail=BTC/bitcoin-{CHAIN} cause=node ")]
            return [f"custody met its node failing: {pages[:5]}"] if pages else []
        state = docker("inspect", "-f", "{{.State.Status}} {{.State.ExitCode}}", name).strip()
        if not state.startswith("running"):
            return [f"custody is {state}: {r.stderr[-800:]}"]
        time.sleep(1)
    return [f"custody printed no 'lease held' in {LEASE_TRIES} tries"]


def cookie_on_tmpfs():
    name = f"{PROJECT}-bitcoind-1"
    problems = []
    mounts = [l.split() for l in docker("exec", name, "cat", "/proc/mounts").splitlines()]
    at = [m for m in mounts if len(m) > 2 and m[1] == "/run/bitcoin"]
    if len(at) != 1 or at[0][2] != "tmpfs":
        problems.append(f"/run/bitcoin is mounted as {at}, not one tmpfs")
    mode = docker("exec", name, "stat", "-c", "%a %u", "/run/bitcoin", "/run/bitcoin/rpc.cookie").split("\n")
    want = [f"700 {os.getuid()}", f"600 {os.getuid()}"]
    if [m.strip() for m in mode if m.strip()] != want:
        problems.append(f"/run/bitcoin and its cookie have modes and owners {mode}, not {want}")
    return problems


def container_id(service):
    return docker("inspect", "-f", "{{.Id}}", f"{PROJECT}-{service}-1").strip()


def split_http(stdout):
    head, _, body = stdout.partition("\r\n\r\n")
    if not _:
        head, _, body = stdout.partition("\n\n")
    lines = head.splitlines()
    status = next((line.split()[1] for line in lines if line.startswith("HTTP/")), "")
    return status, lines, body


def http_headers(url, auth=None, tries=120):
    for _ in range(tries):
        argv = ["curl", "-sS", "--max-time", "10", "-D", "-",
                "-H", "Host: staging.example.test", "-H", "X-Forwarded-Proto: https"]
        if auth is not None:
            argv += ["-u", auth]
        r = subprocess.run([*argv, url], capture_output=True, text=True, timeout=30, check=False)
        status, lines, body = split_http(r.stdout)
        if status:
            return status, lines, body
        time.sleep(1)
    return "", [], ""


def http_post(url, data, tries=120):
    for _ in range(tries):
        r = subprocess.run(["curl", "-sS", "--max-time", "10", "-D", "-", "-X", "POST", "-H", "Content-Type: application/json",
                            "-H", "Host: staging.example.test", "-H", "X-Forwarded-Proto: https", "--data", data, url],
                           capture_output=True, text=True, timeout=30, check=False)
        status, lines, body = split_http(r.stdout)
        if status:
            return status, lines, body
        time.sleep(1)
    return "", [], ""


def http_code(url, auth=None, tries=120):
    status, _, _ = http_headers(url, auth, tries)
    return status


def cookie_problems(lines):
    cookies = [line for line in lines if line.lower().startswith("set-cookie:")]
    if not cookies:
        return ["the sign-up flow start set no cookie, so its Secure and HttpOnly flags were not shown"]
    problems = []
    for line in cookies:
        low = line.lower()
        missing = [flag for flag in ("secure", "httponly") if flag not in low]
        if missing:
            problems.append(f"a cookie is set without {' and '.join(missing)}: {line}")
    return problems


def origin_case(env, state, first):
    origin = "https://staging.example.test"
    services = ("bitcoind", "custody", "exchange", "kratos", "mailpit")
    before = {name: container_id(name) for name in services}
    rc, out = script({**env, "FBX_STAGING_ORIGIN": origin}, "up")
    problems = [f"up.sh with a public origin exited {rc}: {out}"] if rc != 0 else []
    if rc == 0:
        again = state_digests(state)
        problems += [f"{k} changed from {first[k]} to {again[k]}" for k in first if first[k] != again[k]]
        config = (state / "kratos.yml").read_text() if (state / "kratos.yml").is_file() else ""
        for want in (f"base_url: {origin}/auth/", f"default_browser_return_url: {origin}/", f"ui_url: {origin}/signup"):
            if want not in config:
                problems.append(f"the rendered Kratos config has no {want!r}")
        if "http://127.0.0.1:8080" in config:
            problems.append("the rendered Kratos config still has a loopback URL")
        page = docker("inspect", "-f", "{{range .Config.Env}}{{println .}}{{end}}", f"{PROJECT}-exchange-1")
        if f"FBX_PAGE_ORIGIN={origin}" not in page:
            problems.append("the exchange does not run with FBX_PAGE_ORIGIN set to the public origin")
        for name in ("bitcoind", "custody"):
            if container_id(name) != before[name]:
                problems.append(f"the origin change restarted {name}")
        for name in ("exchange", "kratos", "mailpit"):
            if container_id(name) == before[name]:
                problems.append(f"the origin change did not restart {name}")
        exchange_port = port("exchange", "8081")
        flow = f"http://127.0.0.1:{exchange_port}/auth/self-service/registration/browser"
        status, lines, body = http_headers(flow)
        location = next((line.split(":", 1)[1].strip() for line in lines if line.lower().startswith("location:")), "")
        action = ""
        if status == "200":
            try:
                action = ((json.loads(body).get("ui") or {}).get("action") or "")
            except (json.JSONDecodeError, ValueError):
                action = ""
        if status == "200" and action.startswith(f"{origin}/"):
            pass
        elif status == "303" and location.startswith(f"{origin}/"):
            pass
        else:
            logs = subprocess.run(["docker", "logs", "--tail", "20", f"{PROJECT}-kratos-1"], capture_output=True, text=True,
                                  timeout=60, check=False)
            problems.append(f"the sign-up flow start answered {status} with the action {action!r} and the location {location!r}, "
                            f"not a URL under {origin}: {(logs.stdout + logs.stderr)[-600:]}")
        problems += cookie_problems(lines)
        csrf = next((line for line in lines if line.lower().startswith("set-cookie:") and "csrf" in line.lower()), "")
        if not csrf:
            problems.append("the sign-up flow start set no CSRF cookie")
        elif not all(flag in csrf.lower() for flag in ("httponly", "secure", "samesite=lax")):
            problems.append(f"the CSRF cookie is not HttpOnly, Secure and SameSite=Lax: {csrf}")
        foreign = f"{flow}?return_to=https%3A%2F%2Fevil.example.com%2F"
        refused_status, _, refused_body = http_headers(foreign)
        if refused_status != "400" or "self_service_flow_return_to_forbidden" not in refused_body:
            problems.append(f"a foreign return_to answered {refused_status} with {refused_body[:300]!r}, not 400 "
                            f"self_service_flow_return_to_forbidden")
        flow_id = ""
        if status == "200":
            try:
                flow_id = json.loads(body).get("id") or ""
            except (json.JSONDecodeError, ValueError):
                flow_id = ""
        if not flow_id:
            held = re.search(r"[?&]flow=([0-9a-zA-Z_-]+)", location or action)
            flow_id = held.group(1) if held else ""
        if not flow_id:
            problems.append("the sign-up flow start named no flow id, so the CSRF refusal was not proven")
        else:
            post_status, _, post_body = http_post(f"{flow.removesuffix('/browser')}?flow={flow_id}",
                                                  '{"method":"password","traits":{"email":"nobody@example.test"},"password":"a-long-enough-password-9431"}')
            if post_status != "403" or "security_csrf_violation" not in post_body:
                problems.append(f"a POST without the CSRF token answered {post_status} with {post_body[:300]!r}, not 403 "
                                f"security_csrf_violation")
        mailbox_port = port("mailpit", "8025")
        mailbox = f"http://127.0.0.1:{mailbox_port}/api/v1/messages"
        plain = http_code(mailbox)
        password = (state / "mail-auth").read_text().split(":", 1)[1].strip()
        with_password = http_code(mailbox, f"fbx:{password}")
        if plain != "401" or with_password != "200":
            problems.append(f"the mailbox answers {plain} without the password and {with_password} with it, not 401 and 200")
        if password in out:
            problems.append("up.sh printed the mailbox password")
    check("12", "a_public_origin_reaches_the_identity_flow_and_locks_the_mailbox_while_the_journal_stays", problems)


def journey(env, state, limit):
    old = int(time.time()) - limit * 3600 - 60
    docker("volume", "create", "--label", f"fbx.staging.owner={PROJECT}", "--label", f"fbx.staging.chain={CHAIN}",
           "--label", f"fbx.staging.launched={old}", MARKER)
    rc, out = script(env, "up")
    docker("volume", "rm", MARKER)
    left = anything_left()
    check("1", "up_refuses_a_journal_older_than_the_limit",
          [] if rc == 2 and "older than" in out and not left else [f"up.sh exited {rc} with {left} made: {out}"])
    before = int(time.time())
    rc, out = script(env, "up")
    if rc != 0:
        check("2", "up_brings_the_regtest_stack_up_with_its_marker_and_stop_timer", [f"up.sh exited {rc}: {out}"])
        return
    labels = marker_labels() or {}
    problems = []
    launched = int(labels.get("fbx.staging.launched", "0"))
    if labels.get("fbx.staging.owner") != PROJECT or labels.get("fbx.staging.chain") != CHAIN or not before <= launched <= time.time():
        problems.append(f"the marker's labels are {labels}")
    deadline = launched + limit * 3600
    if f"deadline {deadline}" not in out:
        problems.append(f"up.sh does not print the deadline {deadline}: {out[-600:]}")
    if timer_at() != deadline:
        problems.append(f"the stop timer {TIMER} fires at {timer_at()}, not at the deadline {deadline}")
    check("2", "up_brings_the_regtest_stack_up_with_its_marker_and_stop_timer", problems)
    first = state_digests(state)
    made = containers()
    check("3", "rails_equal_the_terms", rails_equal_terms(state))
    check("4", "the_real_custody_service_holds_the_lease", custody_holds_the_lease())
    check("5", "the_rpc_cookie_is_on_an_owner_only_tmpfs", cookie_on_tmpfs())
    rc, out = script(env, "up")
    again = state_digests(state)
    problems = [f"the second up.sh exited {rc}: {out}"] if rc != 0 else []
    problems += [f"{k} changed from {first[k]} to {again[k]}" for k in first if first[k] != again[k] or first[k] is None]
    if (marker_labels() or {}).get("fbx.staging.launched") != str(launched) or timer_at() != deadline:
        problems.append("the second up changed the marker or the stop timer")
    if containers() != made:
        problems.append(f"the second up made or replaced containers: {len(set(containers()) - set(made))} new")
    check("6", "up_twice_keeps_the_journal_terms_keys_tls_marker_timer_and_every_container", problems)
    origin_case(env, state, first)
    wallet = f"fbx-staging-{again['launch'][:16]}"
    sink = not_ours_address()
    cli("generatetoaddress", "1", cli(f"-rpcwallet={wallet}", "getnewaddress", "check", "bech32"))
    cli("generatetoaddress", "100", sink)
    rc, out = script(env, "wipe")
    problems = []
    if rc != 2 or wallet not in out or "holds" not in out or not state.exists() or not project_volumes():
        problems.append(f"wipe.sh with a funded wallet exited {rc}, state {'kept' if state.exists() else 'gone'}: {out}")
    rc, out = script(env, "wipe", "--sweep", sink)
    txids = re.findall(r"\b[0-9a-f]{64}\b", out)
    if rc != 0 or not txids:
        problems.append(f"wipe.sh --sweep exited {rc} with txids {txids}: {out}")
    check("8", "wipe_refuses_a_funded_wallet_and_sweeps_it_with_a_txid", problems)
    problems = []
    if project_volumes():
        problems.append(f"the project's volumes {project_volumes()} are still there")
    if not exists("volume", CHAIN_VOLUME):
        problems.append(f"the chain volume {CHAIN_VOLUME} is gone")
    if state.exists() or exists("volume", MARKER) or timer_at() is not None:
        problems.append("the state folder, the marker or the stop timer is still there")
    if f"{CHAIN_VOLUME} kept" not in out:
        problems.append(f"wipe.sh does not report the chain volume it kept: {out[-400:]}")
    rc, out = script(env, "up")
    if rc != 0:
        problems.append(f"up.sh after the wipe exited {rc}: {out}")
    elif state_digests(state)["launch"] in (None, first["launch"]):
        problems.append(f"the journal after the wipe has the launch {state_digests(state)['launch']}, not a new one")
    check("9", "wipe_removes_journal_identities_state_marker_and_timer_and_keeps_the_chain", problems)
    rc, out = script(env, "stop")
    problems = [] if rc == 0 and not running() else [f"stop.sh exited {rc} with {len(running())} containers running: {out}"]
    rc, out = script(env, "up")
    if rc != 2 or "stopped" not in out or running():
        problems.append(f"up.sh after stop.sh exited {rc} with {len(running())} containers running: {out}")
    check("10", "a_stopped_journal_stays_stopped_and_up_says_why", problems)


def main():
    for tool in ("docker", "openssl", "curl", "git", "bash", "systemctl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    src = os.environ.get("FBX_CUSTODY_SRC", "")
    if not src or not (Path(src) / "crates" / "fbx-custody-service").is_dir():
        fail("FBX_CUSTODY_SRC must name a clean fbx-custody checkout: the stack runs the real custody service")
    for name in ("up", "wipe", "stop"):
        if not (STAGING / f"{name}.sh").is_file():
            fail(f"deploy/staging/{name}.sh is missing")
    limit = limit_hours()
    if not os.environ.get("XDG_RUNTIME_DIR"):
        runtime = Path(f"/run/user/{os.getuid()}")
        if not runtime.is_dir() or runtime.stat().st_uid != os.getuid():
            fail(f"XDG_RUNTIME_DIR is unset and {runtime} is not this user's: the stop timer's user manager cannot be read")
        os.environ["XDG_RUNTIME_DIR"] = str(runtime)
    try:
        if anything_left() or exists("volume", MARKER) or exists("volume", CHAIN_VOLUME):
            fail(f"{PROJECT} has containers, volumes, a marker or a chain volume from an earlier run; remove them first")
    except Broken as e:
        fail(str(e))
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        state = tmp / PROJECT
        env = {k: v for k, v in os.environ.items() if k != "COMPOSE_PROJECT_NAME"}
        env.update({"FBX_STAGING_ROOT": str(tmp), "FBX_TAG": PROJECT, "FBX_STAGING_FREE_PORTS": "1",
                    "FBX_PORT": "", "FBX_MAIL_PORT": "",
                    "FBX_STAGING_CUSTODY_PORT": "", "FBX_STAGING_OPERATOR_PORT": "", "FBX_CUSTODY_SRC": src})
        try:
            journey(env, state, limit)
        except Broken as e:
            check("0", "every_docker_call_answers", [str(e)])
        finally:
            problems = []
            if exists("volume", MARKER):
                rc, out = script(env, "wipe", "--abandon")
                if rc != 0:
                    problems.append(f"the final wipe.sh exited {rc}: {out}")
            for args in (("volume", "rm", CHAIN_VOLUME),):
                if exists("volume", CHAIN_VOLUME):
                    r = subprocess.run(["docker", *args], capture_output=True, text=True, timeout=120, check=False)
                    if r.returncode != 0:
                        problems.append(f"docker {' '.join(args)} exited {r.returncode}: {r.stderr[-300:]}")
            images = [i for i in docker("images", "--format", "{{.Repository}}:{{.Tag}}").split() if i.endswith(f":{PROJECT}")]
            if images:
                r = subprocess.run(["docker", "image", "rm", *images], capture_output=True, text=True, timeout=600, check=False)
                if r.returncode != 0:
                    problems.append(f"docker image rm exited {r.returncode}: {r.stderr[-300:]}")
            if anything_left():
                problems.append(f"{PROJECT} still has {anything_left()}")
            check("11", "the_check_leaves_nothing_behind", problems)
    print(f"{len(skips)} skipped", flush=True)
    if any(problems for _, _, problems in results) or len(results) + len(skips) != 11:
        sys.exit(1)


if __name__ == "__main__":
    main()
