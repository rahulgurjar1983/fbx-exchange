import base64
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import urllib.parse
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
AWS = ROOT / "deploy" / "aws"
UNIT_FILES = ["compose.yaml", "compose.identity.yaml", "compose.invites.yaml", "compose.cert.yaml", "compose.pilot.yaml",
              "compose.pilot-identity.yaml"]
KEPT = {"pilot-ses-smtp.yml", "pilot-ses-key.sha256", "pilot-ses-key.dir"}
TOKEN = re.compile(rb"(?<![A-Za-z0-9/+])[A-Za-z0-9/+]{40}(?![A-Za-z0-9/+])")
HOST_SCRIPT = r"""
set -eu
for tool in base64 docker journalctl; do command -v "$tool" >/dev/null || { echo "MISSING $tool" >&2; exit 3; }; done
out() { printf '\036%s\037' "$1"; base64 -w0; printf '\n'; }
for f in /etc/systemd/system/fbx-pilot.service /opt/fbx/host.env; do
  if [ -r "$f" ]; then out "$f" < "$f"; else printf '\036%s\037\n' "$f"; fi
done
for p in /proc/[0-9]*; do
  [ "${p#/proc/}" = "$$" ] && continue
  for part in cmdline environ; do
    if data="$(base64 -w0 < "$p/$part" 2>/dev/null)"; then printf '\036%s\037%s\n' "$p/$part" "$data"; fi
  done
done
for c in $(docker ps -a --format '{{.Names}}'); do
  docker inspect "$c" | out "docker inspect $c"
  docker logs "$c" 2>&1 | out "docker logs $c"
done
if [ -r /opt/fbx/host.env ] && [ -d /opt/fbx/deploy ]; then
  (cd /opt/fbx/deploy && set -a && . /opt/fbx/host.env && set +a && docker compose -p fbx FILES config 2>&1) | out "docker compose config"
fi
journalctl -u fbx-pilot --no-pager 2>&1 | out "journalctl -u fbx-pilot"
"""


CERT_HOST_SCAN = r"""
import json
import os
import re
import subprocess
import sys
from pathlib import Path

PRIVATE = re.compile(rb"[tx]prv[1-9A-HJ-NP-Za-km-z]{100,112}")
args = json.loads(sys.argv[1])
values = []
for name in args["values"]:
    value = Path(name).read_bytes().rstrip(b"\n")
    if len(value) < 16:
        print(f"FOUND {name} holds no value to look for")
        sys.exit(1)
    values.append(value)
groups = {}
found = 0


def run(*argv):
    r = subprocess.run(argv, capture_output=True, timeout=600, check=False)
    if r.returncode != 0:
        return None
    return r.stdout + r.stderr


def look(group, label, data):
    global found
    if data is None:
        groups.setdefault(group, None)
        return
    if any(v in data for v in values) or PRIVATE.search(data):
        found += 1
        print(f"FOUND {label}")
        groups[group] = False
    elif groups.get(group) is None:
        groups[group] = True


me = {str(os.getpid()), str(os.getppid())}
for p in Path("/proc").iterdir():
    if not p.name.isdigit() or p.name in me:
        continue
    for part in ("cmdline", "environ"):
        try:
            look(f"/proc/*/{part}", f"/proc/{p.name}/{part}", (p / part).read_bytes())
        except OSError:
            pass
names = run("docker", "ps", "-a", "--format", "{{.Names}}")
if names is None:
    groups["docker ps"] = None
for name in (names or b"").decode().split():
    look(f"docker inspect {name}", f"docker inspect {name}", run("docker", "inspect", name))
    look(f"docker logs {name}", f"docker logs {name}", run("docker", "logs", name))
look("journalctl", "journalctl", run("journalctl", "--no-pager", "-o", "cat"))
for name in args["files"]:
    path = Path(name)
    look(name, name, path.read_bytes() if path.is_file() else None)
for name in args["trees"]:
    top = Path(name)
    if not top.is_dir():
        groups[name] = None
        continue
    groups.setdefault(name, True)
    for path in sorted(top.rglob("*")):
        if path.is_file() and not path.is_symlink():
            try:
                look(name, str(path), path.read_bytes())
            except OSError:
                groups[name] = None
for group in args["required"]:
    groups.setdefault(group, None)
for group, clean in sorted(groups.items()):
    if clean is None:
        found += 1
        print(f"FOUND {group} could not be read")
    elif clean:
        print(f"PASS {group}")
sys.exit(1 if found else 0)
"""
CERT_HOST_REQUIRED = ["/proc/*/cmdline", "/proc/*/environ", "docker inspect fbx-custody", "docker logs fbx-custody", "journalctl",
                      "/var/log/fbx-custody/service.log", "/tmp", "/var/tmp"]


def cert_host_scan(on_host, values, files=(), trees=()):
    spec = {"values": list(values), "files": ["/var/log/fbx-custody/service.log", *files], "trees": ["/tmp", "/var/tmp", *trees],
            "required": CERT_HOST_REQUIRED + list(files) + list(trees)}
    return on_host(["python3", "-I", "-", json.dumps(spec)], CERT_HOST_SCAN)


def fail(message):
    sys.exit(f"FAIL: {message}")


def wanted(config):
    held = yaml.safe_load((config / "pilot-ses-smtp.yml").read_text())
    uri = urllib.parse.urlsplit(held["courier"]["smtp"]["connection_uri"])
    key_id, password = urllib.parse.unquote(uri.username), urllib.parse.unquote(uri.password)
    digest = (config / "pilot-ses-key.sha256").read_text().strip()
    if not re.fullmatch(r"[0-9a-f]{64}", digest) or not key_id or not password:
        fail("the SMTP file or the key's SHA-256 file is not as ses-smtp-key.sh writes them")
    values = [v.encode() for v in {password, urllib.parse.quote(password, safe=""), urllib.parse.quote(password), key_id}]
    return values, digest


def holds(data, values, digest):
    if any(v in data for v in values):
        return True
    return any(hashlib.sha256(t).hexdigest() == digest for t in TOKEN.findall(data))


def tf(*args):
    r = subprocess.run(["bash", str(AWS / "pilot-tf.sh"), *args], capture_output=True, timeout=600, check=False)
    if r.returncode != 0:
        fail(f"pilot-tf.sh {' '.join(args)} exited {r.returncode}: {r.stderr.decode(errors='replace')[-400:]}")
    return r.stdout


def local_sources(config, home):
    yield "terraform state", tf("state", "pull")
    for path in sorted(p for p in config.rglob("*") if p.is_file() and p.name not in KEPT):
        if "pilot-records-terraform" in path.relative_to(config).parts:
            continue
        yield str(path), path.read_bytes()
    history = home / ".bash_history"
    yield str(history), history.read_bytes() if history.is_file() else b""


def host_sources(config):
    ip = tf("output", "-raw", "exchange_public_ip").decode().strip()
    script = HOST_SCRIPT.replace("FILES", " ".join(f"-f {f}" for f in UNIT_FILES))
    r = subprocess.run(["ssh", "-o", f"UserKnownHostsFile={config / 'pilot-exchange-known_hosts'}", "-o", "StrictHostKeyChecking=yes",
                        "-o", "BatchMode=yes", "-i", str(config / "try-host-ssh"), f"admin@{ip}", "sudo -n bash -s"],
                       input=script.encode(), capture_output=True, timeout=900, check=False)
    if r.returncode != 0:
        fail(f"reading the host's paths over ssh exited {r.returncode}: {r.stderr.decode(errors='replace')[-400:]}")
    for line in r.stdout.split(b"\n"):
        if not line.startswith(b"\x1e"):
            continue
        label, _, data = line[1:].partition(b"\x1f")
        yield label.decode(), base64.b64decode(data)


def main():
    for tool in ("ssh", "bash", "aws", "terraform"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    home = Path(os.environ["HOME"])
    config = Path(os.environ.get("FBX_PILOT_CONFIG", home / ".config" / "fbx"))
    values, digest = wanted(config)
    found = 0
    groups = {}
    for label, data in [*local_sources(config, home), *host_sources(config)]:
        group = re.sub(r"^/proc/\d+/", "/proc/*/", label)
        if holds(data, values, digest):
            found += 1
            print(f"FOUND {label}")
            groups[group] = False
        else:
            groups.setdefault(group, True)
    for group, clean in groups.items():
        if clean:
            print(f"PASS {group}")
    for group in ("/proc/*/cmdline", "/proc/*/environ", "docker compose config", "journalctl -u fbx-pilot"):
        if group not in groups:
            found += 1
            print(f"FOUND {group} could not be read")
    made = Path((config / "pilot-ses-key.dir").read_text().strip())
    if made.exists():
        found += 1
        print(f"FOUND {made}")
    else:
        print(f"PASS {made} is gone")
    sys.exit(1 if found else 0)


if __name__ == "__main__":
    main()
