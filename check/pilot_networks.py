import json
import secrets
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_compose
import pilot_play
from pilot_play import docker, fail, sh

ROOT = Path(__file__).resolve().parent.parent
DEPLOY = ROOT / "deploy"
AWS = DEPLOY / "aws"
UNIT = AWS / "fbx-pilot.service"
PROJECT = "fbx"
STUB = "fbx-net-stub:1"
FIRST = "kratos"
OLD_FIRST = "net"
OLD_FIXED = {"default": "172.20.0.0/24", "clock": "172.20.1.0/24"}
LEFTOVERS = ("identity-admin", "identity-store", "mail-out")
CYCLES = 10
STEP_S = 180
STUB_IMAGE = ("tar -chf - -C / usr/bin/sleep $(ldd /usr/bin/sleep | grep -o '/[^ ]*' | sed 's|^/||') "
              f"| docker import - {STUB} >/dev/null")
results = []


def check(number, name, problems):
    results.append((number, name, problems))


def stack_model():
    files = pilot_compose.shipped()
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        deploy, secret_dir, invites = tmp / "deploy", tmp / "state" / "secrets", tmp / "invites"
        deploy.mkdir()
        invites.mkdir()
        (tmp / "docker").mkdir()
        made = subprocess.run([str(DEPLOY / "make-secrets.sh"), str(secret_dir)], capture_output=True, text=True, timeout=120, check=False)
        if made.returncode != 0:
            fail(f"make-secrets.sh exited {made.returncode}: {made.stderr[-400:]}")
        for dest, src in files.items():
            if src.is_file():
                shutil.copy(src, deploy / dest)
        m, error = pilot_compose.model(deploy, pilot_compose.host_env(secret_dir, invites, "certification"),
                                       pilot_compose.unit_files().get("ExecStart"))
    if error is not None:
        fail(f"the unit's files do not merge: {error}")
    return m


def subnet_of(net):
    found = [c.get("subnet") for c in (net.get("ipam") or {}).get("config") or [] if c.get("subnet")]
    return found[0] if len(found) == 1 else None


def stub_of(m, fixed=None):
    services = {}
    for name, s in m["services"].items():
        svc = {"image": STUB, "pull_policy": "never", "entrypoint": ["/usr/bin/sleep", "infinity"], "stop_signal": "SIGKILL"}
        if s.get("network_mode"):
            svc["network_mode"] = s["network_mode"]
        else:
            svc["networks"] = {k: ({"aliases": v["aliases"]} if v and v.get("aliases") else {}) for k, v in (s.get("networks") or {}).items()}
        services[name] = svc
    nets = {}
    for key, net in m["networks"].items():
        nets[key] = {f: v for f, v in net.items() if f in ("name", "driver", "internal", "ipam")}
        if fixed is not None:
            nets[key].pop("ipam", None)
            if key in fixed:
                nets[key]["ipam"] = {"config": [{"subnet": fixed[key]}]}
    return {"name": PROJECT, "services": services, "networks": nets}


def test_host(run, image, label, stubs):
    host = pilot_play.Host(run, image, label)
    sh(host.name, STUB_IMAGE, timeout=STEP_S)
    for name, stub in stubs.items():
        docker("exec", "-i", host.name, "bash", "-c", f"cat > /tmp/{name}.json", stdin=json.dumps(stub))
    return host


def compose(host, stub, args):
    return sh(host.name, f"docker compose -p {PROJECT} -f /tmp/{stub}.json {args}", check=False, timeout=STEP_S)


def said(r):
    return (r.stdout + r.stderr).strip()[-400:]


def placed(host, m):
    r = sh(host.name, f"docker network ls -q --filter label=com.docker.compose.project={PROJECT} | xargs -r docker network inspect "
                      "-f '{{.Name}} {{range .IPAM.Config}}{{.Subnet}}{{end}}'", check=False)
    return dict(line.split(" ", 1) for line in r.stdout.splitlines() if " " in line)


def off_model(host, m, when):
    got = placed(host, m)
    problems = []
    for key, net in m["networks"].items():
        want = subnet_of(net)
        if net["name"] not in got:
            problems.append(f"{when}: {net['name']} is not there")
        elif want is not None and got[net["name"]] != want:
            problems.append(f"{when}: {net['name']} is {got[net['name']]}, not the stack's {want}")
    return problems


def start_pre():
    lines = []
    for line in UNIT.read_text().splitlines():
        key, _, value = line.partition("=")
        if key == "ExecStartPre":
            ignored = value.startswith("-")
            lines.append((ignored, shlex.split(value.lstrip("-").replace("$$", "$"))))
    return lines


def unit_start(host, stub):
    rcs = []
    for ignored, argv in start_pre():
        r = docker("exec", host.name, *argv, check=False, timeout=STEP_S)
        rcs.append((ignored, r.returncode, said(r)))
        if r.returncode != 0 and not ignored:
            return rcs, r
    return rcs, compose(host, stub, "up -d")


def kratos_first_and_cycles(run, image, m, stub):
    problems = []
    host = test_host(run, image, "order", {"stack": stub})
    r = compose(host, "stack", f"up -d --no-deps {FIRST}")
    if r.returncode != 0:
        problems.append(f"{FIRST} alone did not come up: {said(r)}")
    first = placed(host, m)
    r = compose(host, "stack", "up -d")
    if r.returncode != 0:
        problems.append(f"with {FIRST}'s networks made first ({first}), as Docker did on 2026-12-10, the stack's up failed: {said(r)}")
    else:
        problems += off_model(host, m, f"after {FIRST}'s networks were made first")
    failed = []
    began = time.monotonic()
    for n in range(1, CYCLES + 1):
        compose(host, "stack", "down")
        r = compose(host, "stack", "up -d")
        if r.returncode != 0:
            failed.append((n, said(r)))
        else:
            problems += off_model(host, m, f"cycle {n}")
    print(f"NOTE N.1 {CYCLES - len(failed)} of {CYCLES} down and up cycles came up in {time.monotonic() - began:.0f} s")
    if failed:
        problems.append(f"the stack's up failed in cycles {[n for n, _ in failed]} of {CYCLES}: {failed[0][1]}")
    check("N.1", "the_stack_comes_up_when_kratoss_networks_are_made_first_and_in_every_down_and_up_cycle", problems)


def retry_clears_a_failed_up(run, image, m, stub):
    problems = []
    host = test_host(run, image, "retry", {"stack": stub, "old": stub_of(m, OLD_FIXED)})
    version = sh(host.name, "docker compose version --short").stdout.strip()
    for key in LEFTOVERS:
        net = m["networks"][key]
        sh(host.name, f"docker network create {'--internal ' if net.get('internal') else ''}--label com.docker.compose.project={PROJECT} "
                      f"--label com.docker.compose.network={key} --label com.docker.compose.version={version} {net['name']} >/dev/null")
    left = placed(host, m)
    rcs, r = unit_start(host, "stack")
    if r.returncode != 0:
        problems.append(f"after a failed up left {left}, the unit's next start (ExecStartPre {rcs}, then up) failed: {said(r)}")
    else:
        problems += off_model(host, m, f"the unit's next start after a failed up left {left}")
    before = (placed(host, m), sh(host.name, "docker ps -q | sort").stdout)
    rcs, _ = unit_start(host, "stack")
    after = (placed(host, m), sh(host.name, "docker ps -q | sort").stdout)
    if after != before:
        problems.append(f"a start while the stack runs changed its networks or containers: {before} -> {after} ({rcs})")
    admin = m["networks"]["identity-admin"]["name"]
    sh(host.name, f"docker run -d --name foreign --network {admin} {STUB} /usr/bin/sleep infinity >/dev/null")
    compose(host, "stack", "down")
    for ignored, argv in start_pre():
        r = docker("exec", host.name, *argv, check=False, timeout=STEP_S)
        if r.returncode != 0 and not ignored:
            problems.append(f"ExecStartPre {argv} fails the start when another container still uses {admin}: {said(r)}")
    if admin not in placed(host, m):
        problems.append(f"ExecStartPre removed {admin}, which a running container still uses")
    if sh(host.name, "docker inspect -f '{{.State.Running}}' foreign", check=False).stdout.strip() != "true":
        problems.append("the container on the stack's network stopped")
    sh(host.name, "docker rm -f foreign >/dev/null; " f"docker compose -p {PROJECT} -f /tmp/stack.json down >/dev/null 2>&1; true", check=False)
    for args in (f"up -d --no-deps {OLD_FIRST}", "up -d"):
        r = compose(host, "old", args)
        if r.returncode != 0:
            problems.append(f"the old layout's stack did not come up for the transition ({args}): {said(r)}")
    old = placed(host, m)
    r = compose(host, "stack", "down")
    if r.returncode != 0:
        problems.append(f"the unit's down with the new files did not stop the stack in the old layout {old}: {said(r)}")
    rcs, r = unit_start(host, "stack")
    if r.returncode != 0:
        problems.append(f"the first start with the new files after the old layout {old} failed: {said(r)}")
    else:
        problems += off_model(host, m, f"the first restart from the old layout {old}")
    check("N.2", "the_units_next_start_clears_a_failed_ups_networks_never_one_in_use_and_moves_the_old_layout", problems)


CHECKS = (kratos_first_and_cycles, retry_clears_a_failed_up)


def main():
    for tool in ("docker", "openssl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    run = f"fbx-test-{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    m = stack_model()
    stub = stub_of(m)
    image = None
    try:
        image = pilot_play.build_play_image(run)
        for test in CHECKS:
            test(run, image, m, stub)
    finally:
        names = docker("ps", "-aq", "--filter", f"name=^{run}-", check=False).stdout.split()
        if names:
            docker("rm", "-f", "-v", *names, check=False, timeout=300)
        if image:
            docker("image", "rm", image, check=False)
    failed = 0
    for number, name, problems in sorted(results):
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    if failed or len(results) != len(CHECKS):
        sys.exit(1)


if __name__ == "__main__":
    main()
