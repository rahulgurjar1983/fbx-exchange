import hashlib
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
import fbx_request

STAGING = ROOT / "deploy" / "staging"
CHAIN = "regtest"
SATS = Decimal(100_000_000)
KEPT = ["terms.json", "operator-1.pem", "operator-2.pem", "tls/ca.pem", "tls/server.pem", "tls/client.pem",
        "tls/operator.pem", "secrets/master_key"]
LEASE_TRIES = 120
results = []


def fail(message):
    sys.exit(f"FAIL: {message}")


def check(number, name, problems):
    results.append((number, name, problems))
    print(f"{'FAIL' if problems else 'PASS'} {number} {name}{': ' + '; '.join(problems) if problems else ''}", flush=True)


def script(env, name, timeout=5400):
    r = subprocess.run(["bash", str(STAGING / f"{name}.sh"), CHAIN], env=env, capture_output=True, text=True,
                       timeout=timeout, check=False)
    return r.returncode, (r.stdout + r.stderr)[-3000:]


def docker(*args, timeout=600):
    return subprocess.run(["docker", *args], capture_output=True, text=True, timeout=timeout, check=False)


def state_digests(state):
    found = {}
    for name in KEPT:
        path = state / name
        found[name] = hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else None
    launch = state / "launch"
    found["launch"] = launch.read_text().strip() if launch.is_file() else None
    return found


def port(project, service, target):
    r = docker("port", f"{project}-{service}-1", target)
    if r.returncode != 0 or not r.stdout.strip():
        return None
    return r.stdout.splitlines()[0].rsplit(":", 1)[1]


def rails_equal_terms(project, state):
    problems = []
    terms = json.loads((state / "terms.json").read_text())
    r = docker("exec", f"{project}-exchange-1", "fbx-exchange", "key", "create", "--account", "new", "--scope", "read")
    if r.returncode != 0:
        return [f"key create exited {r.returncode}: {r.stderr[-400:]}"]
    key = Path(state) / "check-read-key.json"
    fd = os.open(key, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(r.stdout.strip().splitlines()[-1])
    page = port(project, "exchange", "8081")
    if page is None:
        return ["the exchange publishes no page port"]
    status, answer = fbx_request.signed(f"http://127.0.0.1:{page}", str(key), "GET", "/v1/rails")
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


def custody_holds_the_lease(project):
    name = f"{project}-custody-1"
    for _ in range(LEASE_TRIES):
        r = docker("logs", name)
        if r.returncode != 0:
            return [f"docker logs {name} exited {r.returncode}: {r.stderr[-300:]}"]
        if "lease held" in r.stdout.splitlines():
            pages = [l for l in r.stderr.splitlines() if l.startswith(f"page rail=BTC/bitcoin-{CHAIN} cause=node ")]
            return [f"custody met its node failing: {pages[:5]}"] if pages else []
        state = docker("inspect", "-f", "{{.State.Status}} {{.State.ExitCode}}", name).stdout.strip()
        if not state.startswith("running"):
            return [f"custody is {state}: {r.stderr[-800:]}"]
        time.sleep(1)
    return [f"custody printed no 'lease held' in {LEASE_TRIES} tries: {docker('logs', name).stderr[-800:]}"]


def volumes(project):
    r = docker("volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={project}")
    return sorted(r.stdout.split())


def journey(env, state, project, chain_volume):
    rc, out = script(env, "up")
    if rc != 0:
        check("1", "up_brings_the_regtest_stack_up", [f"up.sh exited {rc}: {out}"])
        return
    check("1", "up_brings_the_regtest_stack_up", [])
    first = state_digests(state)
    check("2", "rails_equal_the_terms", rails_equal_terms(project, state))
    check("3", "the_real_custody_service_holds_the_lease", custody_holds_the_lease(project))
    rc, out = script(env, "up")
    again = state_digests(state)
    problems = [f"the second up.sh exited {rc}: {out}"] if rc != 0 else []
    problems += [f"{k} changed from {first[k]} to {again[k]}" for k in first if first[k] != again[k] or first[k] is None]
    check("4", "up_twice_keeps_the_journal_terms_keys_and_tls", problems)
    rc, out = script(env, "wipe")
    problems = [f"wipe.sh exited {rc}: {out}"] if rc != 0 else []
    left = volumes(project)
    if left:
        problems.append(f"the project's volumes {left} are still there")
    if docker("volume", "inspect", chain_volume).returncode != 0:
        problems.append(f"the chain volume {chain_volume} is gone")
    if state.exists():
        problems.append(f"the state folder {state} is still there")
    rc, out = script(env, "up")
    if rc != 0:
        problems.append(f"up.sh after the wipe exited {rc}: {out}")
    elif state_digests(state)["launch"] in (None, first["launch"]):
        problems.append(f"the journal after the wipe has the launch {state_digests(state)['launch']}, not a new one")
    check("5", "wipe_removes_journal_identities_and_state_and_keeps_the_chain", problems)


def main():
    for tool in ("docker", "openssl", "curl", "git", "bash"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    src = os.environ.get("FBX_CUSTODY_SRC", "")
    if not src or not (Path(src) / "crates" / "fbx-custody-service").is_dir():
        fail("FBX_CUSTODY_SRC must name a clean fbx-custody checkout: the stack runs the real custody service")
    for name in ("up", "wipe"):
        if not (STAGING / f"{name}.sh").is_file():
            fail(f"deploy/staging/{name}.sh is missing")
    project = f"fbx-staging-check{os.getpid()}"
    chain_volume = f"{project}-{CHAIN}-chain"
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        state = tmp / project
        env = {**os.environ, "COMPOSE_PROJECT_NAME": project, "FBX_STAGING_ROOT": str(tmp), "FBX_TAG": project,
               "FBX_PORT": "", "FBX_MAIL_PORT": "", "FBX_STAGING_CUSTODY_PORT": "", "FBX_STAGING_OPERATOR_PORT": "",
               "FBX_CUSTODY_SRC": src}
        try:
            journey(env, state, project, chain_volume)
        finally:
            script(env, "wipe")
            docker("volume", "rm", chain_volume)
            images = docker("images", "--format", "{{.Repository}}:{{.Tag}}").stdout.split()
            gone = [i for i in images if i.endswith(f":{project}")]
            if gone:
                docker("image", "rm", *gone)
    if any(problems for _, _, problems in results) or len(results) != 5:
        sys.exit(1)


if __name__ == "__main__":
    main()
