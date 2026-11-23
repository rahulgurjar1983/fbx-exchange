import base64
import hashlib
import os
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.parse
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "check" / "pilot_secret_paths.py"
DEBIAN = "debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2"
KEY_ID = "AKIA" + "Z" * 16
HOST_FILES = ["/etc/systemd/system/fbx-pilot.service", "/opt/fbx/host.env"]
HOST_OUTPUTS = {"docker inspect fbx-kratos-1": "/fixture/inspect", "docker logs fbx-kratos-1": "/fixture/logs",
                "docker compose config": "/fixture/compose-config", "journalctl -u fbx-pilot": "/fixture/journal"}
FAKE_HOST_TOOLS = {
    "docker": """#!/bin/bash
case "$1" in
  ps) echo fbx-kratos-1 ;;
  inspect) cat /fixture/inspect ;;
  logs) cat /fixture/logs ;;
  compose) cat /fixture/compose-config ;;
  *) exit 2 ;;
esac
""",
    "journalctl": "#!/bin/bash\ncat /fixture/journal\n",
}
FAKE_LOCAL = {
    "aws": """#!/usr/bin/env bash
case "$*" in
  "sts get-caller-identity --query Account --output text") echo 688090942172 ;;
  *) exit 2 ;;
esac
""",
    "terraform": """#!/usr/bin/env bash
case "$*" in
  *" state pull") cat "$FAKE_STATE" ;;
  *" output -raw exchange_public_ip") echo 192.0.2.10 ;;
  *" init "*) ;;
  *) exit 2 ;;
esac
""",
    "ssh": """#!/usr/bin/env bash
printf '%s\\n' "$*" >> "$FAKE_LOG"
exec docker exec -i "$FAKE_HOST" bash -s
""",
}
results = []


def fail(message):
    sys.exit(f"FAIL: {message}")


def docker(*args, check=True, stdin=None):
    r = subprocess.run(["docker", *args], capture_output=True, text=True, timeout=300, check=False, input=stdin)
    if check and r.returncode != 0:
        fail(f"docker {args[0]} exited {r.returncode}: {r.stderr[-500:]}")
    return r


def put(host, path, text):
    docker("exec", "-i", host, "bash", "-c", f"mkdir -p \"$(dirname {path})\"; cat > {path}", stdin=text)


class Fixture:
    def __init__(self, tmp, host):
        self.tmp, self.host = tmp, host
        self.home = tmp / "home"
        self.config = self.home / ".config" / "fbx"
        self.bin = tmp / "bin"
        self.config.mkdir(parents=True)
        self.bin.mkdir()
        for name, text in FAKE_LOCAL.items():
            (self.bin / name).write_text(text)
            (self.bin / name).chmod(0o755)
        self.raw = base64.b64encode(secrets.token_bytes(30)).decode()[:40]
        self.password = "B" + base64.b64encode(secrets.token_bytes(32)).decode().rstrip("=")[:40] + "/+="
        uri = f"smtp://{KEY_ID}:{urllib.parse.quote(self.password, safe='')}@email-smtp.us-east-1.amazonaws.com:587/"
        smtp = self.config / "pilot-ses-smtp.yml"
        smtp.write_text(f"courier:\n  smtp:\n    connection_uri: {uri}\n")
        smtp.chmod(0o600)
        (self.config / "pilot-ses-key.sha256").write_text(hashlib.sha256(self.raw.encode()).hexdigest() + "\n")
        self.gone = tmp / "made-by-mktemp"
        (self.config / "pilot-ses-key.dir").write_text(f"{self.gone}\n")
        (self.config / "pilot.tfvars").write_text('alert_email = "alerts@example.invalid"\n')
        (self.config / "try-host-operator-cidr").write_text("192.0.2.1/32\n")
        (self.config / "try-host-ssh.pub").write_text("ssh-ed25519 AAAA\n")
        (self.config / "pilot-exchange-known_hosts").write_text("192.0.2.10 ssh-ed25519 AAAA\n")
        (self.config / "pilot-ansible-20261123T000000Z.log").write_text("PLAY RECAP ok=40 changed=0\n")
        (self.home / ".bash_history").write_text("ls\n")
        self.state = tmp / "state.json"
        self.state.write_text('{"version": 4, "resources": []}\n')
        self.log = tmp / "ssh.log"

    def clean_host(self):
        docker("exec", self.host, "bash", "-c", "for p in /proc/[0-9]*; do grep -qa 'fbx-pl''ant' $p/cmdline 2>/dev/null && kill ${p#/proc/}; done; "
               "rm -rf /fixture /opt/fbx /etc/systemd/system/fbx-pilot.service")
        put(self.host, HOST_FILES[0], "[Service]\nExecStart=/usr/bin/docker compose up\n")
        put(self.host, HOST_FILES[1], "FBX_ENVIRONMENT=certification\n")
        docker("exec", self.host, "mkdir", "-p", "/opt/fbx/deploy")
        for path in HOST_OUTPUTS.values():
            put(self.host, path, "{}\n")

    def run(self):
        self.log.write_text("")
        env = {"PATH": f"{self.bin}:{os.environ['PATH']}", "HOME": str(self.home), "FAKE_STATE": str(self.state),
               "FAKE_HOST": self.host, "FAKE_LOG": str(self.log)}
        r = subprocess.run([sys.executable, "-I", str(CHECK)], env=env, capture_output=True, text=True, timeout=300, check=False)
        return r.returncode, r.stdout, r.stderr


def plants(f):
    encoded = urllib.parse.quote(f.password, safe="")
    values = {"the SMTP password": f.password, "the URL-encoded password": encoded, "the access key id": KEY_ID,
              "the raw secret access key": f.raw}
    kinds = list(values)
    cases = []
    local = [("terraform state", lambda v: f.state.write_text('{"version": 4, "resources": [{"x": "%s"}]}\n' % v)),
             (str(f.config / "pilot-ansible-20261123T000000Z.log"),
              lambda v: (f.config / "pilot-ansible-20261123T000000Z.log").write_text(f"TASK ok {v}\n")),
             (str(f.config / "notes.txt"), lambda v: (f.config / "notes.txt").write_text(f"{v}\n")),
             (str(f.home / ".bash_history"), lambda v: (f.home / ".bash_history").write_text(f"export X={v}\n"))]
    host = [(path, (lambda p: lambda v: put(f.host, p, f"X={v}\n"))(path)) for path in HOST_FILES]
    host += [(label, (lambda p: lambda v: put(f.host, p, f'{{"Env": ["X={v}"]}}\n'))(path)) for label, path in HOST_OUTPUTS.items()]
    host += [("/proc/*/cmdline", lambda v: docker("exec", "-d", f.host, "bash", "-c", 'exec -a "fbx-plant-$1" sleep 600', "--", v)),
             ("/proc/*/environ", lambda v: docker("exec", "-d", "-e", f"PLANT={v}", f.host, "bash", "-c", "exec -a fbx-plant sleep 600"))]
    for i, (where, plant) in enumerate(local + host):
        kind = kinds[i % len(kinds)]
        cases.append((where, kind, values[kind], plant))
    return cases


def names(path, where):
    if "*" not in where:
        return path == where
    head, tail = where.split("*")
    return path.startswith(head) and path.endswith(tail) and path[len(head):-len(tail)].isdigit()


def main():
    for tool in ("docker", "bash"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    problems = []
    name = f"fbx-test-secret-paths-{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    docker("run", "-d", "--name", name, "--entrypoint", "sleep", DEBIAN, "infinity")
    try:
        for tool, text in FAKE_HOST_TOOLS.items():
            put(name, f"/usr/local/bin/{tool}", text)
            docker("exec", name, "chmod", "755", f"/usr/local/bin/{tool}")
        with tempfile.TemporaryDirectory() as tmp:
            f = Fixture(Path(tmp), name)
            if not CHECK.is_file():
                problems.append(f"{CHECK.relative_to(ROOT)} does not exist")
            else:
                f.clean_host()
                rc, out, err = f.run()
                lines = out.splitlines()
                if rc != 0 or not lines or any(not l.startswith("PASS ") for l in lines):
                    problems.append(f"a clean build machine and host did not give only PASS lines and exit 0: {rc} {out[-600:]} {err[-400:]}")
                for want in ["terraform state", str(f.home / ".bash_history"), *HOST_FILES, *HOST_OUTPUTS, "/proc/*/cmdline",
                             "/proc/*/environ", f"{f.gone} is gone"]:
                    if f"PASS {want}" not in lines:
                        problems.append(f"the clean run has no line PASS {want}")
                said = out + err + f.log.read_text()
                for secret in (f.password, urllib.parse.quote(f.password, safe=""), f.raw, KEY_ID):
                    if secret in said:
                        problems.append("the check printed or sent to the host a value it looks for")
                for where, kind, value, plant in plants(f):
                    f.clean_host()
                    snapshot = {p: p.read_bytes() for p in (f.state, f.home / ".bash_history", f.config / "pilot-ansible-20261123T000000Z.log")}
                    plant(value)
                    rc, out, err = f.run()
                    found = [l for l in out.splitlines() if l.startswith("FOUND ")]
                    if rc == 0 or len(found) != 1 or not names(found[0][len("FOUND "):], where):
                        problems.append(f"{kind} planted in {where}: exit {rc}, lines {found or out.splitlines()[-3:]}")
                    if value in out + err:
                        problems.append(f"{kind} planted in {where} was printed")
                    for p, text in snapshot.items():
                        p.write_bytes(text)
                    (f.config / "notes.txt").unlink(missing_ok=True)
                f.clean_host()
                f.gone.mkdir()
                rc, out, _ = f.run()
                if rc == 0 or f"FOUND {f.gone}" not in out.splitlines():
                    problems.append(f"the key script's directory still there: exit {rc}, {out.splitlines()[-2:]}")
                f.gone.rmdir()
                shutil.move(f.bin / "ssh", f.tmp / "ssh")
                rc, out, err = f.run()
                if rc == 0:
                    problems.append("with no ssh the check exited 0")
    finally:
        docker("rm", "-f", "-v", name, check=False)
    if problems:
        print(f"FAIL 5.0d secret_paths_check_finds_each_planted_value_and_prints_none: {'; '.join(problems)}")
        sys.exit(1)
    print("PASS 5.0d secret_paths_check_finds_each_planted_value_and_prints_none")


if __name__ == "__main__":
    main()
