import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import jinja2
import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_compose as base

OVERLAY = "compose.pilot-custody.yaml"
ORDER = [*base.ORDER, OVERLAY]
PRIVATE_IP = "172.31.33.120"
CUSTODY_KEYS = "a" * 64
OPERATOR_KEYS = "b" * 64 + "," + "c" * 64
TLS = "/run/fbx-tls"
LISTENERS = {
    "FBX_CUSTODY_LISTEN": "0.0.0.0:9443",
    "FBX_CUSTODY_CA": f"{TLS}/custody-ca.pem",
    "FBX_CUSTODY_LEAF_KEYS": CUSTODY_KEYS,
    "FBX_OPERATOR_LISTEN": "0.0.0.0:9444",
    "FBX_OPERATOR_CA": f"{TLS}/operator-ca.pem",
    "FBX_OPERATOR_LEAF_KEYS": OPERATOR_KEYS,
    "FBX_INTERNAL_CERT": f"{TLS}/internal.pem",
    "FBX_INTERNAL_KEY": f"{TLS}/internal.key",
}
TERMS_OVERLAY = "compose.pilot-terms.yaml"
TERMS_WANT = {"services": {"exchange": {
    "environment": {"FBX_LAUNCH_TERMS": "/run/fbx-launch/terms.json"},
    "volumes": [{"type": "bind", "source": "${FBX_SECRETS:-./secrets}/launch-terms.json", "target": "/run/fbx-launch/terms.json",
                 "read_only": True, "bind": {"create_host_path": False}}]}}}
TERMS_WORD = "$FBX_TERMS_COMPOSE"
DROP_IN = "/etc/systemd/system/fbx-pilot.service.d/custody-listeners.conf"
CUSTODY_ENV = "/opt/fbx/custody.env"
CUSTODY_ENV_KEYS = ["FBX_PRIVATE_IP", "FBX_CUSTODY_LEAF_KEYS", "FBX_OPERATOR_LEAF_KEYS"]
results = []


def check(number, name, problems):
    results.append((number, name, problems))


def tasks(path=None):
    path = path or base.AWS / "ansible" / "pilot.yml"
    items = yaml.safe_load(path.read_text())
    found = []
    for t in items[0]["tasks"] if path.name == "pilot.yml" else items:
        name = t.get("ansible.builtin.import_tasks")
        found += tasks(path.parent / name) if name else [t]
    return found


def task(name):
    found = [t for t in tasks() if t.get("name") == name]
    return found[0] if len(found) == 1 else None


def custody_env():
    return {"FBX_PRIVATE_IP": PRIVATE_IP, "FBX_CUSTODY_LEAF_KEYS": CUSTODY_KEYS, "FBX_OPERATOR_LEAF_KEYS": OPERATOR_KEYS}


def model(deploy, env, files):
    args = ["docker", "compose", "-p", "fbx"]
    for name in files:
        args += ["-f", name]
    r = subprocess.run([*args, "config", "--format", "json"], cwd=deploy, env=env, capture_output=True, text=True,
                       timeout=120, check=False)
    if r.returncode != 0:
        return None, r.stderr.strip()[-600:]
    return json.loads(r.stdout), None


def mounts(service):
    return {v.get("target"): v for v in service.get("volumes") or []}


def keeps_plan_1x(six, seven, secrets):
    problems = []
    if sorted(six["services"]) != sorted(seven["services"]):
        problems.append(f"the services are {sorted(seven['services'])}, not plan 1x's {sorted(six['services'])}")
    for name, before in six["services"].items():
        after = seven["services"].get(name)
        if after is None:
            continue
        if name == "net":
            before = {k: v for k, v in before.items() if k != "ports"}
            after = {k: v for k, v in after.items() if k != "ports"}
        if name == "exchange":
            env_before, env_after = before.get("environment") or {}, after.get("environment") or {}
            for key, value in env_before.items():
                if env_after.get(key) != value:
                    problems.append(f"exchange {key} is {env_after.get(key)!r}, not plan 1x's {value!r}")
            for key in sorted(set(env_after) - set(env_before) - set(LISTENERS)):
                problems.append(f"exchange gains {key}, which plan 1zb section 5 does not add")
            for key, value in LISTENERS.items():
                if env_after.get(key) != value:
                    problems.append(f"exchange {key} is {env_after.get(key)!r}, not {value!r}")
            m_before, m_after = mounts(before), mounts(after)
            for target, mount in m_before.items():
                if m_after.get(target) != mount:
                    problems.append(f"exchange's mount at {target} is {m_after.get(target)}, not plan 1x's {mount}")
            extra = sorted(set(m_after) - set(m_before))
            if extra != [TLS]:
                problems.append(f"exchange gains the mounts {extra}, not {TLS} alone")
            tls = m_after.get(TLS) or {}
            if not tls.get("read_only") or tls.get("source") != str(secrets / "tls"):
                problems.append(f"exchange does not mount {secrets / 'tls'} read-only at {TLS}: {tls}")
            before = {k: v for k, v in before.items() if k not in ("environment", "volumes")}
            after = {k: v for k, v in after.items() if k not in ("environment", "volumes")}
        if before != after:
            changed = sorted(k for k in set(before) | set(after) if before.get(k) != after.get(k))
            problems.append(f"{name} differs from plan 1x's in {changed}")
    if six.get("networks") != seven.get("networks"):
        problems.append("the networks differ from plan 1x's")
    return problems


def terms_overlay_alone():
    problems = []
    text = (base.AWS / OVERLAY).read_text()
    for word in ("FBX_LAUNCH_TERMS", "launch-terms", "fbx-launch"):
        if word in text:
            problems.append(f"{OVERLAY} still names {word}: the terms leave the custody overlay (plan 1zb section 16.2, gap 1)")
    path = base.AWS / TERMS_OVERLAY
    if not path.is_file():
        return [*problems, f"deploy/aws/{TERMS_OVERLAY} does not exist"]
    got = yaml.safe_load(path.read_text())
    if got != TERMS_WANT:
        problems.append(f"{TERMS_OVERLAY} holds {got}, not the setting and its long-syntax mount with create_host_path false alone: {TERMS_WANT}")
    files = base.shipped()
    if files.get(TERMS_OVERLAY) != path:
        problems.append(f"pilot.yml does not ship {TERMS_OVERLAY} from deploy/aws")
    return problems


def publishes(seven, six):
    problems = []
    want = sorted([("", "443", "8443"), ("", "80", "8000"), (PRIVATE_IP, "9443", "9443"), ("127.0.0.1", "9444", "9444")])
    got = sorted(base.published(seven["services"]["net"]))
    if got != want:
        problems.append(f"net publishes {got}, not 80 and 443, 9443 on {PRIVATE_IP} and 9444 on 127.0.0.1")
    for name, service in seven["services"].items():
        if name != "net" and base.published(service):
            problems.append(f"{name} publishes {base.published(service)}")
    if seven["services"]["exchange"].get("network_mode") != "service:net":
        problems.append("exchange does not share net's network namespace, so net's ports do not reach its listeners")
    if base.published(six["services"]["net"]) == got:
        problems.append("the overlay publishes nothing new")
    return problems


def refuses_without_settings(deploy, env):
    problems = []
    for key in CUSTODY_ENV_KEYS:
        partial = {k: v for k, v in env.items() if k != key}
        m, error = model(deploy, partial, ORDER)
        if m is not None:
            problems.append(f"the seven files merge without {key}")
        elif key not in (error or ""):
            problems.append(f"the merge without {key} fails without naming it: {error}")
    return problems


def unit_lines(content):
    lines = {}
    for line in content.splitlines():
        key, _, value = line.partition("=")
        lines.setdefault(key, []).append(value)
    return lines


def files_of(command):
    words = command.split()
    return [words[i + 1] for i, w in enumerate(words) if w == "-f"]


def terms_word_before(command, verb):
    words = command.split()
    return TERMS_WORD in words and words.index(TERMS_WORD) == len(words) - len(verb.split()) - 1


def unit_merges_seven():
    problems = []
    files = base.shipped()
    if OVERLAY not in files:
        problems.append(f"pilot.yml does not ship {OVERLAY}")
    elif files[OVERLAY] != base.AWS / OVERLAY or not files[OVERLAY].is_file():
        problems.append(f"pilot.yml ships {OVERLAY} from {files[OVERLAY]}, not deploy/aws/{OVERLAY}")
    drop = task("The custody overlay in the stack's unit")
    if drop is None:
        return [*problems, "pilot.yml has no single task named \"The custody overlay in the stack's unit\""]
    copy = drop.get("ansible.builtin.copy") or {}
    if copy.get("dest") != DROP_IN:
        problems.append(f"the drop-in goes to {copy.get('dest')}, not {DROP_IN}")
    play_vars = yaml.safe_load((base.AWS / "ansible" / "pilot.yml").read_text())[0].get("vars") or {}
    scope = dict(play_vars)
    for key, value in (drop.get("vars") or {}).items():
        scope[key] = jinja2.Template(value, undefined=jinja2.StrictUndefined).render(**scope) if isinstance(value, str) else value
    content = jinja2.Template(copy.get("content", ""), undefined=jinja2.StrictUndefined).render(**scope)
    lines = unit_lines(content)
    for key, verb in (("ExecStart", "up -d --no-build --remove-orphans"), ("ExecStop", "down")):
        values = lines.get(key, [])
        if len(values) != 2 or values[0] != "":
            problems.append(f"the drop-in does not reset {key} and set it once: {values}")
            continue
        if files_of(values[1]) != ORDER:
            problems.append(f"{key} merges {files_of(values[1])}, not {ORDER}")
        if not values[1].startswith("/usr/bin/docker compose -p fbx ") or not values[1].endswith(f" {verb}"):
            problems.append(f"{key} is {values[1]!r}, not docker compose -p fbx ... {verb}")
        if not terms_word_before(values[1], verb):
            problems.append(f"{key} is {values[1]!r}: it does not end its files with {TERMS_WORD}, so a host with launch terms would lose them under W6")
    if lines.get("EnvironmentFile") != [CUSTODY_ENV]:
        problems.append(f"the drop-in reads EnvironmentFile {lines.get('EnvironmentFile')}, not {CUSTODY_ENV}")
    if drop.get("when") != "custody_listeners is defined" or drop.get("notify") != "Restart the stack":
        problems.append("the drop-in is not written when custody_listeners is defined, or does not restart the stack")
    absent = task("No custody overlay without custody_listeners")
    if absent is None or (absent.get("ansible.builtin.file") or {}).get("path") != DROP_IN \
            or (absent.get("ansible.builtin.file") or {}).get("state") != "absent" \
            or absent.get("when") != "custody_listeners is not defined":
        problems.append("the play does not remove the drop-in when custody_listeners is not defined (rollback R6)")
    env_task = task("The custody listeners' settings")
    if env_task is None:
        problems.append("pilot.yml has no single task named \"The custody listeners' settings\"")
    else:
        body = (env_task.get("ansible.builtin.copy") or {})
        rendered = jinja2.Template(body.get("content", ""), undefined=jinja2.StrictUndefined).render(
            custody_listeners={"private_ip": PRIVATE_IP, "custody_leaf_keys": CUSTODY_KEYS, "operator_leaf_keys": OPERATOR_KEYS})
        got = dict(line.split("=", 1) for line in rendered.splitlines() if line)
        if body.get("dest") != CUSTODY_ENV or got != custody_env():
            problems.append(f"{CUSTODY_ENV} holds {got}, not {custody_env()}")
    order = [t.get("name") for t in tasks()]
    gate = task("The custody listeners' settings are well formed")
    if gate is None:
        problems.append("pilot.yml has no task \"The custody listeners' settings are well formed\"")
    else:
        that = " ".join(gate.get("ansible.builtin.assert", {}).get("that") or [])
        for needed in ("invites_enforced", "private_ip", "custody_leaf_keys", "operator_leaf_keys"):
            if needed not in that:
                problems.append(f"the custody settings' gate does not test {needed}")
        names = ["The custody listeners' settings are well formed", "The custody listeners' settings",
                 "The custody overlay in the stack's unit"]
        if all(n in order for n in names) and [order.index(n) for n in names] != sorted(order.index(n) for n in names):
            problems.append(f"the play does not run {names} in that order")
        if "The stack runs at boot" in order and any(n in order and order.index(n) > order.index("The stack runs at boot") for n in names):
            problems.append("the custody tasks run after the stack is started")
    drops = ["The custody overlay in the stack's unit", "No custody overlay without custody_listeners"]
    for later in ("The secrets, made on the host once", "The launch terms, 0400 to the fbx user"):
        if later not in order:
            problems.append(f"the play has no task {later!r}")
        elif any(n not in order or order.index(n) > order.index(later) for n in drops):
            problems.append(f"the play writes or removes the custody drop-in after {later!r}, so a forced restart in between starts the terms' journal from the old drop-in")
    return problems


def main():
    for tool in ("docker",):
        if shutil.which(tool) is None:
            base.fail(f"{tool} is required")
    r = subprocess.run(["docker", "compose", "version"], capture_output=True, text=True, timeout=60, check=False)
    if r.returncode != 0:
        base.fail("docker compose is required")
    check("K.3", "the_unit_merges_the_seven_files_in_order", unit_merges_seven())
    files = base.shipped()
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        deploy, secrets, invites = tmp / "deploy", tmp / "state" / "secrets", tmp / "invites"
        deploy.mkdir()
        invites.mkdir()
        (tmp / "docker").mkdir()
        made = subprocess.run([str(base.DEPLOY / "make-secrets.sh"), str(secrets)], capture_output=True, text=True,
                              timeout=120, check=False)
        if made.returncode != 0:
            base.fail(f"make-secrets.sh exited {made.returncode}: {made.stderr[-400:]}")
        for dest, src in files.items():
            if src.is_file():
                shutil.copy(src, deploy / dest)
        env = {**base.host_env(secrets, invites, "certification"), **custody_env()}
        six, error = model(deploy, env, base.ORDER)
        seven, error7 = (None, f"the play does not ship {OVERLAY}") if not (deploy / OVERLAY).is_file() else model(deploy, env, ORDER)
        if six is None or seven is None:
            for number, name in (("L.3", "the_custody_overlay_adds_only_the_listeners"),
                                 ("K.2", "net_publishes_9443_on_the_private_address_and_9444_on_loopback_only")):
                check(number, name, [f"the files do not merge: {error or error7}"])
        else:
            check("L.3", "the_custody_overlay_adds_only_the_listeners",
                  keeps_plan_1x(six, seven, secrets) + refuses_without_settings(deploy, env) + terms_overlay_alone())
            check("K.2", "net_publishes_9443_on_the_private_address_and_9444_on_loopback_only", publishes(seven, six))
    failed = 0
    for number, name, problems in sorted(results):
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    if failed:
        sys.exit(1)


if __name__ == "__main__":
    main()
