import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEPLOY = ROOT / "deploy"
STAGING = DEPLOY / "staging"
BASE = [DEPLOY / "compose.yaml", DEPLOY / "compose.identity.yaml", STAGING / "compose.staging.yaml"]
VARIANTS = {
    "testnet4": {"files": BASE, "project": "fbx-staging", "rail": "BTC/bitcoin-testnet4", "rpc": "http://127.0.0.1:48332",
                 "flags": ["-chain=testnet4", "-prune=30000", "-blockfilterindex=1", "-walletbroadcast=0"], "absent": ["-regtest"]},
    "regtest": {"files": [*BASE, STAGING / "compose.staging-regtest.yaml"], "project": "fbx-staging-check", "rail": "BTC/bitcoin-regtest",
                "rpc": "http://127.0.0.1:18443", "flags": ["-regtest", "-blockfilterindex=1", "-walletbroadcast=0"],
                "absent": ["-chain=testnet4", "-testnet4"]},
}
ORIGIN_FILE = STAGING / "compose.staging-origin.yaml"
ORIGIN = "https://staging.example.test"
LOOPBACK_RPC = ["-rpcbind=127.0.0.1", "-rpcallowip=127.0.0.1", "-listen=0"]
JOURNAL = "d" * 64
LISTENERS = {
    "FBX_LAUNCH_TERMS": "/run/fbx-terms/terms.json",
    "FBX_CUSTODY_LISTEN": "0.0.0.0:9443",
    "FBX_CUSTODY_LEAF_KEYS": "a" * 64,
    "FBX_OPERATOR_LISTEN": "0.0.0.0:9444",
    "FBX_OPERATOR_LEAF_KEYS": "b" * 64,
    "FBX_SEAL_INTERVAL_MS": "500",
}
results = []


def fail(message):
    sys.exit(f"FAIL: {message}")


def check(number, name, problems):
    results.append((number, name, problems))


def host_env(tmp, chain, project):
    return {
        "PATH": "/usr/bin:/bin:/usr/local/bin",
        "HOME": str(tmp),
        "DOCKER_CONFIG": str(tmp / "docker"),
        "FBX_SECRETS": str(tmp / "state" / "secrets"),
        "FBX_STAGING_STATE": str(tmp / "state"),
        "FBX_STAGING_CHAIN_VOLUME": f"{project}-{chain}-chain",
        "FBX_STAGING_JOURNAL": JOURNAL,
        "FBX_STAGING_WALLET": f"fbx-staging-{JOURNAL[:16]}",
        "FBX_CUSTODY_IMAGE": "fbx-custody:staging-check",
        "FBX_CUSTODY_LEAF_KEYS": LISTENERS["FBX_CUSTODY_LEAF_KEYS"],
        "FBX_OPERATOR_LEAF_KEYS": LISTENERS["FBX_OPERATOR_LEAF_KEYS"],
        "FBX_ENVIRONMENT": "local",
        "FBX_UID": "1234",
        "FBX_GID": "1234",
    }


def model(files, env):
    missing = [str(f) for f in files if not f.is_file()]
    if missing:
        return None, f"missing {missing}"
    args = ["docker", "compose"]
    for f in files:
        args += ["-f", str(f)]
    r = subprocess.run([*args, "config", "--format", "json"], cwd=DEPLOY, env=env, capture_output=True, text=True,
                       timeout=120, check=False)
    if r.returncode != 0:
        return None, r.stderr.strip()[-600:]
    return json.loads(r.stdout), None


def published(service):
    return [(p.get("host_ip", ""), str(p.get("published", "")), str(p.get("target"))) for p in service.get("ports") or []]


def project_is_staging(m, want):
    return [] if m.get("name") == want["project"] else [f"the merged project is named {m.get('name')!r}, not {want['project']!r}"]


def cookie_on_tmpfs(m, env):
    volume = (m.get("volumes") or {}).get("bitcoin-rpc") or {}
    opts = volume.get("driver_opts") or {}
    problems = []
    if opts.get("type") != "tmpfs" or opts.get("device") != "tmpfs":
        problems.append(f"the RPC cookie volume is {volume}, not a tmpfs, so the cookie reaches the disk")
    words = set((opts.get("o") or "").split(","))
    for want in (f"uid={env['FBX_UID']}", f"gid={env['FBX_GID']}", "mode=0700"):
        if want not in words:
            problems.append(f"the RPC cookie tmpfs lacks {want}: {opts.get('o')!r}")
    for name in ("bitcoind", "custody"):
        mounts = [v for v in (m["services"].get(name) or {}).get("volumes") or [] if v.get("target") == "/run/bitcoin"]
        if len(mounts) != 1 or mounts[0].get("source") != "bitcoin-rpc":
            problems.append(f"{name} does not mount the cookie volume at /run/bitcoin")
    return problems


def node_runs_the_chain(m, want, env):
    services = m["services"]
    if "bitcoind" not in services:
        return ["the stack has no bitcoind service"]
    node = services["bitcoind"]
    command = node.get("command") or []
    problems = [f"bitcoind lacks {flag}" for flag in [*want["flags"], *LOOPBACK_RPC] if flag not in command]
    problems += [f"bitcoind runs with {flag}" for flag in want["absent"] if flag in command]
    test = " ".join((node.get("healthcheck") or {}).get("test") or [])
    if want["flags"][0] not in test:
        problems.append(f"bitcoind's health check does not ask the {want['flags'][0]} node: {test!r}")
    data = [v for v in node.get("volumes") or [] if v.get("target") == "/data"]
    volume = (m.get("volumes") or {}).get(data[0].get("source")) if len(data) == 1 and data[0].get("type") == "volume" else None
    if volume is None:
        problems.append("bitcoind keeps no named volume at /data")
    elif not volume.get("external") or volume.get("name") != env["FBX_STAGING_CHAIN_VOLUME"]:
        problems.append(f"the chain volume is {volume}, not the external volume {env['FBX_STAGING_CHAIN_VOLUME']}, so down -v would remove it")
    return problems


def custody_is_real_and_in_test_mode(m, want, env):
    services = m["services"]
    if "custody" not in services:
        return ["the stack has no custody service"]
    custody = services["custody"]
    e = custody.get("environment") or {}
    problems = []
    if custody.get("image") != env["FBX_CUSTODY_IMAGE"]:
        problems.append(f"custody runs {custody.get('image')!r}, not FBX_CUSTODY_IMAGE")
    if custody.get("network_mode") != "service:bitcoind":
        problems.append(f"custody's network is {custody.get('network_mode')!r}, not bitcoind's namespace, so 127.0.0.1 is not the node")
    for key, value in (("FBX_CUSTODY_RAILS", want["rail"]), ("FBX_BITCOIN_RPC_URL", want["rpc"]),
                       ("FBX_CUSTODY_INTERNAL_URL", "https://exchange:9443"), ("FBX_CUSTODY_JOURNAL", JOURNAL),
                       ("FBX_BITCOIN_WALLET", env["FBX_STAGING_WALLET"])):
        if e.get(key) != value:
            problems.append(f"custody {key} is {e.get(key)!r}, not {value!r}")
    for key in ("FBX_BITCOIN_PILOT", "FBX_BITCOIN_PASSPHRASE_FILE"):
        if key in e:
            problems.append(f"custody sets {key}: the staging stack runs the test mode")
    for name, service in services.items():
        words = " ".join(map(str, [*(service.get("entrypoint") or []), *(service.get("command") or [])]))
        if "custody_driver" in words:
            problems.append(f"{name} runs the page check's fake custody driver")
    return problems


def exchange_has_terms_and_listeners(m):
    exchange = m["services"]["exchange"]
    e = exchange.get("environment") or {}
    problems = [f"exchange {k} is {e.get(k)!r}, not {v!r}" for k, v in LISTENERS.items() if e.get(k) != v]
    for key in ("FBX_CUSTODY_CA", "FBX_OPERATOR_CA", "FBX_INTERNAL_CERT", "FBX_INTERNAL_KEY", "FBX_LAUNCH_TERMS"):
        target = e.get(key)
        mounts = [v for v in exchange.get("volumes") or [] if v.get("target") == target]
        if not target or len(mounts) != 1 or not mounts[0].get("read_only"):
            problems.append(f"exchange does not mount {key} ({target}) read-only")
    targets = {p[2] for p in published(exchange)}
    for port in ("9443", "9444"):
        if port not in targets:
            problems.append(f"exchange does not publish its listener {port}")
    return problems


def nothing_published_off_loopback(m):
    problems = []
    for name, service in m["services"].items():
        for host_ip, port, target in published(service):
            if host_ip != "127.0.0.1":
                problems.append(f"{name} publishes {target} on {host_ip or 'every address'}:{port}")
    return problems


def node_and_custody_hardened(m, env):
    problems = []
    for name in ("bitcoind", "custody"):
        service = m["services"].get(name)
        if service is None:
            problems.append(f"the stack has no {name} service")
            continue
        if service.get("cap_drop") != ["ALL"]:
            problems.append(f"{name} keeps capabilities: {service.get('cap_drop')}")
        if "no-new-privileges:true" not in (service.get("security_opt") or []):
            problems.append(f"{name} may gain privileges")
        if not service.get("read_only"):
            problems.append(f"{name}'s root file system is writable")
        if service.get("user") != f"{env['FBX_UID']}:{env['FBX_GID']}":
            problems.append(f"{name} runs as {service.get('user')!r}, not the state's owner FBX_UID:FBX_GID")
    return problems


def exchange_reads_the_fixture_clock(m):
    exchange = m["services"]["exchange"]
    e = exchange.get("environment") or {}
    target = e.get("FBX_CHRONYC")
    mounts = [v for v in exchange.get("volumes") or [] if v.get("target") == target]
    if target != "/run/fbx-fixture/chronyc" or len(mounts) != 1 or not mounts[0].get("read_only") \
            or Path(mounts[0].get("source", "")).resolve() != (ROOT / "check" / "fixtures" / "trusted-chronyc").resolve():
        return [f"exchange FBX_CHRONYC is {target!r} with the mounts {mounts}, not check/fixtures/trusted-chronyc read-only at "
                "/run/fbx-fixture/chronyc: on server 1 no internet time source is within the exchange's 1 ms clock bound, so it never launches"]
    return []


def page_origin_and_mailbox(m, origin, env):
    services = m["services"]
    problems = []
    wanted = "http://127.0.0.1:8080" if origin is None else origin
    got = (services["exchange"].get("environment") or {}).get("FBX_PAGE_ORIGIN")
    if got != wanted:
        problems.append(f"exchange FBX_PAGE_ORIGIN is {got!r}, not {wanted!r}")
    mailpit = services.get("mailpit") or {}
    environment = mailpit.get("environment") or {}
    mounts = [v for v in mailpit.get("volumes") or [] if v.get("target") == "/run/fbx-mail-auth"]
    if origin is None:
        if "MP_UI_AUTH_FILE" in environment:
            problems.append(f"mailpit asks for a password file without a public origin: {environment.get('MP_UI_AUTH_FILE')!r}")
        if mailpit.get("user") != "65534:65534":
            problems.append(f"mailpit runs as {mailpit.get('user')!r} without a public origin")
        if mounts:
            problems.append("mailpit mounts a password file without a public origin")
    else:
        if environment.get("MP_UI_AUTH_FILE") != "/run/fbx-mail-auth":
            problems.append(f"mailpit MP_UI_AUTH_FILE is {environment.get('MP_UI_AUTH_FILE')!r}, not '/run/fbx-mail-auth'")
        if mailpit.get("user") != f"{env['FBX_UID']}:{env['FBX_GID']}":
            problems.append(f"mailpit runs as {mailpit.get('user')!r}, not the state's owner, so it cannot read the password file")
        source = Path(env["FBX_STAGING_STATE"]) / "mail-auth"
        if len(mounts) != 1 or mounts[0].get("type") != "bind" or Path(mounts[0].get("source", "")).resolve() != source.resolve() \
                or not mounts[0].get("read_only"):
            problems.append(f"mailpit does not mount {source} read-only at /run/fbx-mail-auth: {mounts}")
    kratos = [v for v in (services.get("kratos") or {}).get("volumes") or [] if v.get("target") == "/etc/kratos/kratos.yml"]
    if origin is None:
        if kratos:
            problems.append("kratos takes a rendered config without a public origin")
    else:
        wanted_file = Path(env["FBX_KRATOS_CONFIG_FILE"]).resolve()
        if len(kratos) != 1 or Path(kratos[0].get("source", "")).resolve() != wanted_file or not kratos[0].get("read_only"):
            problems.append(f"kratos does not mount {wanted_file} read-only at /etc/kratos/kratos.yml: {kratos}")
    return problems


def main():
    if shutil.which("docker") is None:
        fail("docker is required")
    r = subprocess.run(["docker", "compose", "version"], capture_output=True, text=True, timeout=60, check=False)
    if r.returncode != 0:
        fail("docker compose is required")
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        (tmp / "docker").mkdir()
        (tmp / "state").mkdir()
        made = subprocess.run([str(DEPLOY / "make-secrets.sh"), str(tmp / "state" / "secrets")], capture_output=True,
                              text=True, timeout=120, check=False)
        if made.returncode != 0:
            fail(f"make-secrets.sh exited {made.returncode}: {made.stderr[-400:]}")
        for n, (chain, want) in enumerate(VARIANTS.items(), start=1):
            env = host_env(tmp, chain, want["project"])
            m, error = model(want["files"], env)
            names = [("1", "project_is_the_fixed_staging_name"), ("2", "node_runs_the_chain_with_its_filter_index_and_keeps_it_on_an_external_volume"),
                     ("3", "custody_is_the_real_service_in_test_mode_in_the_nodes_namespace"),
                     ("4", "exchange_has_the_terms_both_listeners_and_the_pilots_seal_interval"),
                     ("5", "nothing_is_published_off_loopback"), ("6", "node_and_custody_are_hardened"),
                     ("7", "the_rpc_cookie_lives_on_an_owner_only_tmpfs"), ("8", "exchange_reads_the_fixture_clock_as_every_stack_off_aws"),
                     ("9", "the_default_origin_is_loopback_and_the_mailbox_needs_no_password")]
            if error is not None:
                for number, name in names:
                    check(f"{n}.{number}", f"{chain}_{name}", [f"the {chain} files do not merge: {error}"])
                continue
            found = [project_is_staging(m, want), node_runs_the_chain(m, want, env), custody_is_real_and_in_test_mode(m, want, env),
                     exchange_has_terms_and_listeners(m), nothing_published_off_loopback(m), node_and_custody_hardened(m, env),
                     cookie_on_tmpfs(m, env), exchange_reads_the_fixture_clock(m), page_origin_and_mailbox(m, None, env)]
            for (number, name), problems in zip(names, found):
                check(f"{n}.{number}", f"{chain}_{name}", problems)
            origin_env = {**host_env(tmp, chain, want["project"]), "FBX_PAGE_ORIGIN": ORIGIN,
                          "FBX_KRATOS_CONFIG_FILE": str(tmp / "origin-kratos.yml")}
            (tmp / "origin-kratos.yml").write_text("")
            origin_model, origin_error = model([*want["files"], ORIGIN_FILE], origin_env)
            check(f"{n}.10", f"{chain}_a_public_origin_reaches_the_page_and_locks_the_mailbox",
                  [f"the public origin files do not merge: {origin_error}"] if origin_error is not None
                  else page_origin_and_mailbox(origin_model, ORIGIN, origin_env))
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
