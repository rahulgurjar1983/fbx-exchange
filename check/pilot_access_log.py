import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_compose

ROOT = Path(__file__).resolve().parent.parent
DEPLOY = ROOT / "deploy"
AWS = DEPLOY / "aws"
DOMAIN = "pilot.localhost"
LOG_DIR = "/var/log/fbx-front"
LOG_FILE = f"{LOG_DIR}/access.log"
HOST_LOG_DIR = "/opt/fbx/caddy/log"
FRONT_UID = "65532"
BOUND_S = 90
FIELDS = {"level", "ts", "logger", "msg", "method", "path", "remote_ip", "user_agent", "tls_version", "status", "size",
          "bytes_read", "duration", "upstream_latency_ms", "upstream_duration_ms"}
AGENT = "fbx-check-agent/1"
ROLL = {"roll_size_mb": 20, "roll_keep": 30, "roll_keep_days": 30, "mode": "0640"}
results = []


def fail(message):
    sys.exit(f"FAIL: {message}")


def check(number, name, problems):
    results.append((number, name, problems))


def docker(*args, check=True, timeout=600):
    r = subprocess.run(["docker", *args], capture_output=True, text=True, timeout=timeout, check=False)
    if check and r.returncode != 0:
        fail(f"docker {args[0]} exited {r.returncode}: {r.stderr.strip()[-800:]}")
    return r


def caddy_image():
    found = re.findall(r"^COPY --from=(caddy:\S+) /usr/bin/caddy ", (DEPLOY / "front" / "Dockerfile").read_text(), re.M)
    if len(found) != 1 or "@sha256:" not in found[0]:
        fail(f"deploy/front/Dockerfile does not copy Caddy from one image pinned by digest: {found}")
    return found[0]


def render(dest):
    r = subprocess.run(["ansible", "all", "-i", "localhost,", "-c", "local", "-m", "ansible.builtin.template",
                        "-a", f"src={AWS / 'Caddyfile.pilot.j2'} dest={dest} mode=0644", "-e", f"pilot_domain={DOMAIN}"],
                       capture_output=True, text=True, timeout=300, check=False)
    if r.returncode != 0:
        fail(f"ansible could not render Caddyfile.pilot.j2: {(r.stdout + r.stderr)[-800:]}")


def planted():
    return {k: f"{k}-{secrets.token_hex(8)}" for k in ("cookie", "bearer", "query", "csrf", "body", "flow", "plain", "mail")}


def requests(p):
    https = f"https://{DOMAIN}:8443"
    secret_headers = ["-H", f"Cookie: ory_kratos_session={p['cookie']}", "-H", f"Authorization: Bearer {p['bearer']}",
                      "-H", f"X-CSRF-Token: {p['csrf']}"]
    return [
        ("/v1/markets", "GET", secret_headers + [f"{https}/v1/markets?token={p['query']}"]),
        ("/v1/orders", "POST", secret_headers + ["-X", "POST", "--data", f'{{"note":"{p["body"]}"}}', f"{https}/v1/orders"]),
        ("/v1/orders/{id}", "GET", [f"{https}/v1/orders/36341?token={p['query']}"]),
        ("/v1/orders/open", "GET", [f"{https}/v1/orders/open"]),
        ("/v1/keys/{id}/addresses", "DELETE", ["-X", "DELETE", f"{https}/v1/keys/k-{p['query']}/addresses"]),
        ("/v1/REDACTED/x", "GET", [f"{https}/v1/{p['mail']}%40example.test/x"]),
        ("/v1/REDACTED", "GET", [f"{https}/v1/{p['mail']}@example.test"]),
        ("/auth/self-service/login/browser", "GET", secret_headers + [f"{https}/auth/self-service/login/browser?flow={p['flow']}"]),
        ("/", "GET", secret_headers + [f"{https}/"]),
        ("/admin", "GET", [f"{https}/admin"]),
        ("/v1/markets", "GET", secret_headers + [f"http://{DOMAIN}:8000/v1/markets?token={p['plain']}"]),
    ]


def curl(name, args):
    r = docker("exec", name, "curl", "-sk", "--max-time", "10", "--resolve", f"{DOMAIN}:8443:127.0.0.1", "--resolve",
               f"{DOMAIN}:8000:127.0.0.1", "-A", AGENT, "-D", "-", "-o", "/dev/null", *args, check=False, timeout=60)
    head = r.stdout.replace("\r", "").splitlines()
    status = int(head[0].split()[1]) if head and head[0].startswith("HTTP/") else None
    headers = {line.split(":", 1)[0].strip().lower(): line.split(":", 1)[1].strip() for line in head[1:] if ":" in line}
    return status, headers


def start(run, tmp, image):
    caddyfile = tmp / "Caddyfile"
    render(caddyfile)
    logs = tmp / "log"
    logs.mkdir()
    os.chmod(logs, 0o777)
    name = f"{run}-front"
    script = ("caddy respond --listen 127.0.0.1:8080 --status 200 --body stub >/dev/null 2>&1 & "
              "exec caddy run --config /etc/caddy/Caddyfile --adapter caddyfile")
    docker("run", "-d", "--name", name, "--network", "none", "--user", f"{FRONT_UID}:{FRONT_UID}", "--cap-drop", "ALL", "--cap-add", "NET_BIND_SERVICE",
           "--security-opt", "no-new-privileges:true", "--read-only", "--tmpfs", f"/data:uid={FRONT_UID}",
           "--tmpfs", f"/config:uid={FRONT_UID}", "-e", "XDG_DATA_HOME=/data", "-e", "XDG_CONFIG_HOME=/config",
           "-v", f"{caddyfile}:/etc/caddy/Caddyfile:ro", "-v", f"{DEPLOY / 'front' / 'site'}:/srv/site:ro",
           "-v", f"{logs}:{LOG_DIR}", "--entrypoint", "sh", image, "-c", script)
    deadline = time.monotonic() + BOUND_S
    while curl(name, [f"https://{DOMAIN}:8443/"])[0] != 200:
        if time.monotonic() > deadline:
            fail(f"Caddy did not serve https://{DOMAIN} within {BOUND_S} s: {docker('logs', name, check=False).stderr[-1500:]}")
        time.sleep(1)
    docker("exec", name, "sh", "-c", f": > {LOG_FILE}")
    return name


def entries_of(name):
    text = docker("exec", name, "cat", LOG_FILE).stdout
    out = []
    for line in text.splitlines():
        try:
            out.append(json.loads(line))
        except json.JSONDecodeError:
            out.append({"unparsed": line})
    return text, out


def log_checks(name, p):
    sent = requests(p)
    answers = [curl(name, args) for _, _, args in sent]
    deadline = time.monotonic() + BOUND_S
    text, entries = entries_of(name)
    while len(entries) < len(sent) and time.monotonic() < deadline:
        time.sleep(1)
        text, entries = entries_of(name)
    problems = []
    if len(entries) != len(sent):
        problems.append(f"the log has {len(entries)} entries for {len(sent)} requests")
    for key, value in p.items():
        if value in text:
            problems.append(f"the log holds the planted {key} value")
    for word in ("example.test", "Cookie", "Authorization", "X-Csrf-Token", "token="):
        if word.lower() in text.lower():
            problems.append(f"the log holds {word!r}")
    for (path, method, args), entry, (status, _) in zip(sent, entries, answers):
        keys = set(entry)
        if keys != FIELDS:
            problems.append(f"{method} {path}: keys {sorted(keys)}, not {sorted(FIELDS)} (extra {sorted(keys - FIELDS)}, missing {sorted(FIELDS - keys)})")
            continue
        if entry["path"] != path or entry["method"] != method:
            problems.append(f"logged {entry['method']} {entry['path']}, not {method} {path}")
        if entry["status"] != status:
            problems.append(f"{path}: logged status {entry['status']}, answered {status}")
        if entry["user_agent"] != AGENT:
            problems.append(f"{path}: user_agent {entry['user_agent']!r}")
        if entry["remote_ip"] != "127.0.0.1":
            problems.append(f"{path}: remote_ip {entry['remote_ip']!r}")
        plain = args[-1].startswith("http://")
        if entry["tls_version"] != (None if plain else "tls1.3"):
            problems.append(f"{path}: tls_version {entry['tls_version']!r}")
        proxied = not plain and path.startswith(("/v1/", "/auth/"))
        for key in ("upstream_latency_ms", "upstream_duration_ms"):
            if proxied != isinstance(entry[key], (int, float)):
                problems.append(f"{path}: {key} is {entry[key]!r}, proxied={proxied}")
        if not isinstance(entry["duration"], (int, float)) or not isinstance(entry["size"], int):
            problems.append(f"{path}: duration {entry['duration']!r} or size {entry['size']!r} is not a number")
        if not re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?Z", str(entry["ts"])):
            problems.append(f"{path}: ts {entry['ts']!r} is not RFC 3339 UTC")
    check("L.1", "front_log_keeps_the_fixed_fields_and_no_secret", problems)

    problems = []
    for (path, _, args), (status, headers) in zip(sent, answers):
        if not args[-1].startswith("http://") and "alt-svc" in headers:
            problems.append(f"{path} answered alt-svc {headers['alt-svc']!r}")
    if not any(status == 200 for status, _ in answers):
        problems.append("no request was answered 200, so the headers prove nothing")
    check("L.3", "front_does_not_advertise_http3", problems)


def roll_checks(name):
    problems = []
    mode = docker("exec", name, "stat", "-c", "%a %u", LOG_FILE, check=False).stdout.split()
    if mode != ["640", FRONT_UID]:
        problems.append(f"{LOG_FILE} is {mode}, not 640 owned by {FRONT_UID}")
    adapted = docker("exec", name, "caddy", "adapt", "--config", "/etc/caddy/Caddyfile", "--adapter", "caddyfile", check=False)
    try:
        logs = json.loads(adapted.stdout).get("logging", {}).get("logs", {})
    except json.JSONDecodeError:
        logs = {}
    writers = [v.get("writer", {}) for k, v in logs.items() if k != "default"]
    if not writers:
        problems.append(f"the adapted config has no access log writer: {adapted.stderr[-400:]}")
    for writer in writers:
        if writer.get("filename") != LOG_FILE:
            problems.append(f"a writer goes to {writer.get('filename')}, not {LOG_FILE}")
        for key, want in ROLL.items():
            if writer.get(key) != want:
                problems.append(f"the writer's {key} is {writer.get(key)!r}, not {want!r}")
    check("L.2", "front_log_file_is_0640_and_rolls_within_its_bound", problems)


def host_checks(tmp):
    problems = []
    deploy, secrets_dir, invites = tmp / "model", tmp / "model-state" / "secrets", tmp / "model-invites"
    deploy.mkdir()
    invites.mkdir()
    (tmp / "model-state" / "docker").mkdir(parents=True)
    made = subprocess.run([str(DEPLOY / "make-secrets.sh"), str(secrets_dir)], capture_output=True, text=True,
                          timeout=120, check=False)
    if made.returncode != 0:
        fail(f"make-secrets.sh exited {made.returncode}")
    for dest, src in pilot_compose.shipped().items():
        if src.is_file():
            shutil.copy(src, deploy / dest)
    m, error = pilot_compose.model(deploy, pilot_compose.host_env(secrets_dir, invites, "certification"))
    if error is not None:
        fail(f"the pilot's compose files do not merge: {error}")
    mounts = [v for v in m["services"]["front"].get("volumes") or [] if v.get("target") == LOG_DIR]
    if len(mounts) != 1 or mounts[0].get("source") != HOST_LOG_DIR or mounts[0].get("read_only"):
        problems.append(f"front mounts {mounts} at {LOG_DIR}, not {HOST_LOG_DIR} read-write")
    play = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())
    dirs = [i for t in play[0]["tasks"] if t.get("name") == "Caddy's directories" for i in t.get("loop", [])]
    want = {"path": HOST_LOG_DIR, "owner": FRONT_UID, "mode": "0750"}
    if want not in dirs:
        problems.append(f"pilot.yml's Caddy's directories are {dirs}, without {want}")
    check("L.4", "the_host_keeps_the_front_log_outside_the_container", problems)


def main():
    for tool in ("docker", "ansible", "openssl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    run = f"fbx-test-{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    image = caddy_image()
    if docker("image", "inspect", image, check=False).returncode != 0:
        docker("pull", image)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        os.chmod(tmp, 0o755)
        try:
            host_checks(tmp)
            name = start(run, tmp, image)
            log_checks(name, planted())
            roll_checks(name)
        finally:
            names = docker("ps", "-aq", "--filter", f"name=^{run}-", check=False).stdout.split()
            if names:
                docker("rm", "-f", "-v", *names, check=False)
    failed = 0
    for number, name, problems in sorted(results):
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    if failed or len(results) != 4:
        sys.exit(1)


if __name__ == "__main__":
    main()
