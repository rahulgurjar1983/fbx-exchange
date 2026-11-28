import base64
import binascii
import errno
import fcntl
import grp
import hashlib
import json
import os
import pwd
import re
import stat
import subprocess
import sys

BACKUPS = "/root/fbx-rollout"
LOCK = "/root/fbx-rollout.lock"
TLS = "/etc/fbx-custody/tls"
XTLS = "/opt/fbx/state/secrets/tls"
MANIFEST = {
    "W4": {"cert": [["unit", "fbx-node-measure-testnet4.timer"], ["unit", "bitcoind-testnet4.service"], ["unit", "srv-bitcoin\\x2dtestnet4.mount"],
                    ["unit", "chrony.service"], ["unit", "amazon-cloudwatch-agent.service"],
                    ["file", "/etc/chrony/chrony.conf"], ["file", "/etc/ssh/sshd_config.d/10-fbx.conf"], ["file", "/etc/systemd/resolved.conf.d/10-fbx.conf"],
                    ["file", "/etc/systemd/system/srv-bitcoin\\x2dtestnet4.mount"],
                    ["file", "/etc/systemd/system/bitcoind-testnet4.service"], ["file", "/etc/systemd/system/fbx-node-measure-testnet4.service"],
                    ["file", "/etc/systemd/system/fbx-node-measure-testnet4.timer"], ["file", "/opt/fbx/verify.py"], ["file", "/opt/fbx/bitcoin_install.py"],
                    ["file", "/usr/local/lib/fbx/node_measure.py"], ["file", "/usr/local/lib/fbx/testnet4-wallet.sh"],
                    ["file", "/opt/aws/amazon-cloudwatch-agent/etc/fbx-node.json"]]},
    "W5": {"cert": [["secret", f"{TLS}/client.key"], ["file", f"{TLS}/client.pem"], ["file", f"{TLS}/server-ca.pem"]],
           "exchange": [["secret", f"{XTLS}/internal.key"], ["file", f"{XTLS}/internal.pem"], ["file", f"{XTLS}/custody-ca.pem"], ["file", f"{XTLS}/operator-ca.pem"]]},
    "W6": {"exchange": [["unit", "fbx-pilot.service"], ["file", "/opt/fbx/custody.env"], ["file", "/etc/systemd/system/fbx-pilot.service.d/custody-listeners.conf"],
                        ["file", "/opt/fbx/deploy/compose.pilot-custody.yaml"]]},
    "W10": {"cert": [["unit", "fbx-custody-health.timer"], ["unit", "fbx-custody-passphrase.timer"], ["unit", "fbx-custody.service"],
                     ["secret", f"{TLS}/client.key"], ["file", f"{TLS}/client.pem"], ["file", f"{TLS}/server-ca.pem"], ["file", "/etc/fbx-custody/service.env"],
                     ["file", "/etc/systemd/system/fbx-custody.service"], ["file", "/etc/systemd/system/fbx-custody-health.service"],
                     ["file", "/etc/systemd/system/fbx-custody-health.timer"], ["file", "/etc/systemd/system/fbx-custody-passphrase.service"],
                     ["file", "/etc/systemd/system/fbx-custody-passphrase.timer"], ["file", "/usr/local/lib/fbx/custody-passphrase"],
                     ["file", "/usr/local/lib/fbx/custody-health"], ["file", "/opt/aws/amazon-cloudwatch-agent/etc/fbx-custody.json"]]},
}
REPORTED = {
    "W4": [["apt-lists", "/var/lib/apt/lists"], ["package", "age"], ["package", "chrony"], ["package", "e2fsprogs"], ["package", "gnupg"], ["package", "iproute2"],
           ["package", "python3"], ["package", "unzip"], ["package", "util-linux"], ["package", "/var/cache/fbx/amazon-cloudwatch-agent.deb"],
           ["user", "bitcoin-testnet4"], ["unit", "systemd-timesyncd.service"], ["unit", "ssh.service"], ["unit", "systemd-resolved.service"],
           ["directory", "/etc/systemd/resolved.conf.d"], ["filesystem", "the data volume"],
           ["directory", "/srv/bitcoin-testnet4"], ["file", "/srv/bitcoin-testnet4/bitcoin.conf"], ["directory", "/var/log/fbx-node-testnet4"],
           ["directory", "/opt/fbx"], ["directory", "/opt/fbx/bitcoin-builders"], ["directory", "/usr/local/lib/fbx"], ["directory", "/var/cache/fbx"],
           ["directory", "/var/cache/fbx/bitcoin-30.2"], ["file", "/var/cache/fbx/bitcoin-30.2/bitcoin-30.2-x86_64-linux-gnu.tar.gz"],
           ["file", "/var/cache/fbx/bitcoin-30.2/SHA256SUMS"], ["file", "/var/cache/fbx/bitcoin-30.2/SHA256SUMS.asc"], ["tree", "/usr/local/bin/bitcoin*"],
           ["file", "/var/cache/fbx/amazon-cloudwatch-agent.deb"], ["tree", "/opt/aws/amazon-cloudwatch-agent/etc/amazon-cloudwatch-agent.d"],
           ["file", "/var/cache/fbx/awscli-exe-linux-x86_64-2.40.0.zip"],
           ["directory", "/var/cache/fbx/aws-cli-4a6d34150060a6bc30160ef1f66e536db64674797bbb582044f93bb9c6e299e7"], ["tree", "/usr/local/lib/fbx/aws-cli"]],
    "W10": [["package", "docker.io"], ["package", "python3"], ["unit", "docker.service"], ["user", "fbx-custody"], ["group", "cwagent"],
            ["directory", "/etc/fbx-custody"], ["directory", "/etc/fbx-custody/tls"], ["directory", "/usr/local/lib/fbx"], ["directory", "/var/cache/fbx"],
            ["directory", "/var/log/fbx-custody"], ["file", "/var/log/fbx-custody/service.log"], ["file", "/var/log/fbx-custody/health.jsonl"],
            ["file", "/var/log/fbx-custody/unlock.jsonl"], ["image", "the custody image, by digest"], ["directory", "/opt/aws/amazon-cloudwatch-agent/etc"],
            ["tree", "/opt/aws/amazon-cloudwatch-agent/etc/amazon-cloudwatch-agent.d"]],
}
UNDO = {"W4": "R4", "W5": "R5", "W6": "R6", "W10": "R10"}
STEPS = {"W4", "W5", "W6", "W7", "W8", "W9", "W10", "R10", "R7", "R6", "R5", "R4", "clean"}
EVENTS = {"begin": {"commit", "digest"}, "prior": {"host", "objects"}, "intent": {"makes"}, "result": {"host", "objects"}, "end": {"exit"},
          "disks": {"by_id"}, "key": {"host", "path", "key_sha256"}, "ca": {"made"}, "leaf": {"host", "role", "spki_sha256"}, "operator": {"key", "pem"},
          "inventory": {"launch"}, "fetched": {"backup_sha256", "evidence_sha256"}, "rollback": {"exit"}, "clean": {"exit"}, "restored": {"host", "verified", "removed"}}
REQUIRED = {"restored": {"host", "verified", "removed"}, "prior": {"host", "objects"}, "result": {"host", "objects"}, "end": {"exit"}, "rollback": {"exit"}, "intent": {"makes"}}
ROLLOUT = re.compile(r"[a-z0-9][a-z0-9-]{0,39}")
TIME = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z")
HEX = re.compile(r"[0-9a-f]{64}")
NAME = re.compile(r"[a-z_][a-z0-9_-]{0,31}")
MODE = re.compile(r"0[0-7]{3}")
WORD = re.compile(r"[a-z-]{1,40}")
TEXT = re.compile(r"[\x20-\x7e]{0,8192}")
ENABLED = {"enabled": 0, "enabled-runtime": 0, "alias": 0, "static": 0, "indirect": 0, "generated": 0, "transient": 0,
           "disabled": 1, "masked": 1, "masked-runtime": 1, "linked": 1, "linked-runtime": 1}
ACTIVE = {"active": 0, "reloading": 0, "inactive": 3, "failed": 3, "activating": 3, "deactivating": 3}


class Stop(Exception):
    pass


def sha(data):
    return hashlib.sha256(data).hexdigest()


def systemctl(*args):
    return subprocess.run(["systemctl", *args], capture_output=True, text=True, check=False)


def must(*args):
    r = systemctl(*args)
    if r.returncode != 0:
        raise Stop(f"systemctl {' '.join(args)} exited {r.returncode}: {(r.stderr or r.stdout).strip()[:300]}")


def unit_state(name):
    load = systemctl("show", "-p", "LoadState", "--value", name)
    if load.returncode != 0:
        raise Stop(f"systemctl show {name} exited {load.returncode}: {load.stderr.strip()}")
    exists = load.stdout.strip() not in ("not-found", "")
    enabled = "not-found"
    if exists:
        r = systemctl("is-enabled", name)
        enabled = r.stdout.strip()
        if ENABLED.get(enabled) != r.returncode:
            raise Stop(f"systemctl is-enabled {name} answered {enabled!r} with exit {r.returncode}, not a pair of fact 28; refused")
    r = systemctl("is-active", name)
    active = r.stdout.strip()
    if ACTIVE.get(active) != r.returncode and not (not exists and (active, r.returncode) == ("inactive", 4)):
        raise Stop(f"systemctl is-active {name} answered {active!r} with exit {r.returncode}, not a pair of fact 28; refused")
    return {"exists": exists, "enabled": enabled, "active": active}


def running(u):
    return u["active"] in ("active", "activating", "reloading")


def parent(path):
    if not path.startswith("/") or "//" in path or "/./" in path or "/../" in path or path.endswith("/"):
        raise Stop(f"{path} is not a plain absolute path")
    parts = path.strip("/").split("/")
    fd = os.open("/", os.O_RDONLY | os.O_DIRECTORY)
    for part in parts[:-1]:
        try:
            nfd = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
        except FileNotFoundError:
            os.close(fd)
            return None, parts[-1]
        except OSError as e:
            os.close(fd)
            if e.errno in (errno.ELOOP, errno.ENOTDIR):
                raise Stop(f"{path}: the component {part} is a symlink or not a directory; refused")
            raise
        os.close(fd)
        fd = nfd
    return fd, parts[-1]


def read_at(fd, name, path, data=False):
    try:
        st = os.stat(name, dir_fd=fd, follow_symlinks=False)
    except FileNotFoundError:
        return {"present": False}
    if not stat.S_ISREG(st.st_mode):
        raise Stop(f"{path} is not a regular file; the rollout journals regular files alone")
    ffd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW, dir_fd=fd)
    with os.fdopen(ffd, "rb") as f:
        body = f.read()
    out = {"present": True, "mode": f"{stat.S_IMODE(st.st_mode):04o}", "owner": pwd.getpwuid(st.st_uid).pw_name,
           "group": grp.getgrgid(st.st_gid).gr_name, "sha256": sha(body)}
    if data:
        out["data"] = body
    return out


def file_state(path, data=False):
    fd, name = parent(path)
    if fd is None:
        return {"present": False}
    try:
        return read_at(fd, name, path, data)
    finally:
        os.close(fd)


def unchanged(kind, path, seen, read):
    if not same(kind, seen, read):
        raise Stop(f"{path} changed after the rollback read it (then {shown(read)}, now {shown(seen)}); left as it is, stopped for the operator")


def backup_path(rollout, step, n, path):
    return os.path.join(BACKUPS, rollout, step, f"{n}-{sha(path.encode())[:16]}")


def backup_dir(rollout, step):
    fd = os.open("/root", os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    for part in (os.path.basename(BACKUPS), rollout, step):
        try:
            os.mkdir(part, 0o700, dir_fd=fd)
        except FileExistsError:
            pass
        nfd = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
        os.fchmod(nfd, 0o700)
        os.fsync(fd)
        os.close(fd)
        fd = nfd
    return fd


def state_of(kind, path, data=False):
    return {"kind": kind, "path": path, **(unit_state(path) if kind == "unit" else file_state(path, data))}


def snapshot(rollout, step, host):
    out = []
    for n, (kind, path) in enumerate(MANIFEST[step][host]):
        seen = state_of(kind, path, data=True)
        body = seen.pop("data", None)
        if kind == "file" and body is not None:
            seen["content"] = base64.b64encode(body).decode()
        if kind == "secret" and body is not None:
            copy = backup_path(rollout, step, n, path)
            dfd = backup_dir(rollout, step)
            name = os.path.basename(copy)
            try:
                try:
                    cfd = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o400, dir_fd=dfd)
                except FileExistsError:
                    rfd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW, dir_fd=dfd)
                    with os.fdopen(rfd, "rb") as f:
                        if sha(f.read()) != seen["sha256"]:
                            raise Stop(f"{copy} holds another file than {path}; the journal cannot account for it; stopped for the operator")
                else:
                    with os.fdopen(cfd, "wb") as f:
                        f.write(body)
                        f.flush()
                        os.fsync(f.fileno())
                    os.fsync(dfd)
            finally:
                os.close(dfd)
            seen["backup"] = copy
        out.append(seen)
    print(json.dumps(out, sort_keys=True))


def result(step, host):
    print(json.dumps([state_of(kind, path) for kind, path in MANIFEST[step][host]], sort_keys=True))


def check_object(n, o, want, prior, rollout, step, index):
    kind, path = want
    if not isinstance(o, dict) or o.get("kind") != kind or o.get("path") != path:
        raise Stop(f"refused: line {n} of the journal names {o.get('kind') if isinstance(o, dict) else o!r} {o.get('path') if isinstance(o, dict) else ''}, not {kind} {path} of the fixed list")
    if kind == "unit":
        keys = {"kind", "path", "exists", "enabled", "active"}
        ok = set(o) == keys and isinstance(o["exists"], bool) and isinstance(o["enabled"], str) and WORD.fullmatch(o["enabled"]) \
            and isinstance(o["active"], str) and WORD.fullmatch(o["active"])
    elif o.get("present") is False:
        ok = set(o) == {"kind", "path", "present"}
    else:
        keys = {"kind", "path", "present", "mode", "owner", "group", "sha256"}
        if prior and kind == "file":
            keys.add("content")
        if prior and kind == "secret":
            keys.add("backup")
        ok = set(o) == keys and o["present"] is True and isinstance(o["mode"], str) and MODE.fullmatch(o["mode"]) and isinstance(o["owner"], str) \
            and NAME.fullmatch(o["owner"]) and isinstance(o["group"], str) and NAME.fullmatch(o["group"]) and isinstance(o["sha256"], str) and HEX.fullmatch(o["sha256"])
        if ok and "content" in o:
            try:
                ok = isinstance(o["content"], str) and sha(base64.b64decode(o["content"], validate=True)) == o["sha256"]
            except binascii.Error:
                ok = False
        if ok and "backup" in o:
            ok = o["backup"] == backup_path(rollout, step, index, path)
    if not ok:
        raise Stop(f"refused: line {n} of the journal holds a malformed or forged state for {path}")


def validate(text, rollout):
    lines = []
    seen = {}
    for n, line in enumerate(text.split("\n"), 1):
        if line == "" and n == len(text.split("\n")):
            continue
        try:
            v = json.loads(line)
        except ValueError:
            raise Stop(f"refused: line {n} of the journal is not a whole record")
        if not isinstance(v, dict):
            raise Stop(f"refused: line {n} of the journal is not a whole record")
        event = v.get("event")
        if v.get("rollout") != rollout or v.get("step") not in STEPS or event not in EVENTS or not isinstance(v.get("time"), str) or not TIME.fullmatch(v["time"]):
            raise Stop(f"refused: line {n} of the journal is not a record of rollout {rollout} (rollout, step, event or time)")
        extra = set(v) - {"rollout", "step", "event", "time"}
        if not extra <= EVENTS[event] or not REQUIRED.get(event, set()) <= extra:
            raise Stop(f"refused: line {n} of the journal has the fields {sorted(extra)}, not those of a {event} line")
        for key in extra - {"objects", "makes"}:
            value = v[key]
            if key in ("exit",):
                if not isinstance(value, int) or isinstance(value, bool):
                    raise Stop(f"refused: line {n} of the journal holds a {key} that is not a number")
            elif key == "removed":
                if not isinstance(value, int) or isinstance(value, bool) or value < 0:
                    raise Stop(f"refused: line {n} of the journal holds a malformed {key}")
            elif key == "verified":
                if not isinstance(value, str) or not HEX.fullmatch(value):
                    raise Stop(f"refused: line {n} of the journal holds a malformed {key}")
            elif key == "made":
                if value is not True:
                    raise Stop(f"refused: line {n} of the journal holds a malformed {key}")
            elif not isinstance(value, str) or not TEXT.fullmatch(value) and key != "by_id":
                raise Stop(f"refused: line {n} of the journal holds a malformed {key}")
        if event in ("prior", "result"):
            step, host = v["step"], v["host"]
            if step not in MANIFEST or host not in MANIFEST[step]:
                raise Stop(f"refused: line {n} of the journal is a {event} line for {step} on the {host} host, which no step journals")
            want = MANIFEST[step][host]
            if not isinstance(v["objects"], list) or len(v["objects"]) != len(want):
                raise Stop(f"refused: line {n} of the journal does not hold the fixed list of {step} on the {host} host")
            for i, (o, w) in enumerate(zip(v["objects"], want)):
                check_object(n, o, w, event == "prior", rollout, step, i)
            if event == "prior":
                if (step, host) in seen:
                    raise Stop(f"refused: line {n} of the journal is a second prior line for {step} on the {host} host (the first is line {seen[(step, host)]})")
                seen[(step, host)] = n
        if event == "restored":
            w = next((s for s, r in UNDO.items() if r == v["step"]), None)
            if w is None or v["host"] not in MANIFEST[w]:
                raise Stop(f"refused: line {n} of the journal is a restored line for {v['step']} on the {v['host']} host, which no step journals")
        if event == "intent":
            if v["makes"] != [[h, k, p] for h, objects in MANIFEST.get(v["step"], {}).items() for k, p in objects]:
                raise Stop(f"refused: line {n} of the journal is an intent line that does not name {v['step']}'s fixed list")
        lines.append((n, v))
    return lines


def same(kind, now, then):
    if kind == "unit":
        return now["exists"] == then["exists"] and (not then["exists"] or now["enabled"] == then["enabled"]) and running(now) == running(then)
    if not then["present"]:
        return not now["present"]
    return now["present"] and all(now[k] == then[k] for k in ("sha256", "mode", "owner", "group"))


def view(o):
    if o["kind"] == "unit":
        return {"kind": o["kind"], "path": o["path"], "exists": o["exists"], **({"enabled": o["enabled"]} if o["exists"] else {}), "running": running(o)}
    keys = ("sha256", "mode", "owner", "group") if o["present"] else ()
    return {"kind": o["kind"], "path": o["path"], "present": o["present"], **{k: o[k] for k in keys}}


def proof(rollout, step, host, objects):
    return sha(json.dumps({"rollout": rollout, "step": step, "host": host, "objects": [view(o) for o in objects]}, sort_keys=True, separators=(",", ":")).encode())


def shown(o):
    if "exists" in o:
        return f"exists {o['exists']}, {o['enabled']}, {o['active']}" if o["exists"] else "absent"
    return f"{o['mode']} {o['owner']}:{o['group']} {o['sha256'][:12]}" if o["present"] else "absent"


def read_backup(rollout, step, index, o):
    fd, name = parent(backup_path(rollout, step, index, o["path"]))
    if fd is None:
        raise Stop(f"the backup of {o['path']} is gone; restore it by hand")
    try:
        bfd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW, dir_fd=fd)
    except OSError as e:
        raise Stop(f"the backup of {o['path']} cannot be read ({e})")
    finally:
        os.close(fd)
    with os.fdopen(bfd, "rb") as f:
        return f.read()


def ready(path):
    fd, name = parent(path)
    if fd is None:
        raise Stop(f"the folder of {path} is gone")
    try:
        os.stat(f"{name}.fbx-rollout", dir_fd=fd, follow_symlinks=False)
    except FileNotFoundError:
        return fd, name
    os.close(fd)
    raise Stop(f"{path}.fbx-rollout exists (a planted or leftover file); refused, nothing written through it")


def write(path, data, prior, read):
    fd, name = ready(path)
    try:
        unchanged(prior["kind"], path, read_at(fd, name, path), read)
        tmp = f"{name}.fbx-rollout"
        try:
            tfd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=fd)
        except FileExistsError:
            raise Stop(f"{path}.fbx-rollout exists (a planted or leftover file); refused, nothing written through it")
        with os.fdopen(tfd, "wb") as f:
            f.write(data)
            f.flush()
            os.fchown(f.fileno(), pwd.getpwnam(prior["owner"]).pw_uid, grp.getgrnam(prior["group"]).gr_gid)
            os.fchmod(f.fileno(), int(prior["mode"], 8))
            os.fsync(f.fileno())
        os.replace(tmp, name, src_dir_fd=fd, dst_dir_fd=fd)
        os.fsync(fd)
    finally:
        os.close(fd)


def remove(kind, path, read):
    fd, name = parent(path)
    if fd is None:
        unchanged(kind, path, {"present": False}, read)
        return
    try:
        unchanged(kind, path, read_at(fd, name, path), read)
        os.unlink(name, dir_fd=fd)
        os.fsync(fd)
    finally:
        os.close(fd)


def drop_backups(rollout, steps, host, done):
    removed = 0
    for step in steps:
        for n, (kind, path) in enumerate(MANIFEST[step].get(host, [])):
            if kind != "secret":
                continue
            copy = backup_path(rollout, step, n, path)
            fd, name = parent(copy)
            if fd is None:
                continue
            try:
                os.unlink(name, dir_fd=fd)
                os.fsync(fd)
                done.append(f"removed the backup {copy}")
                removed += 1
            except FileNotFoundError:
                pass
            finally:
                os.close(fd)
        for folder in (os.path.join(BACKUPS, rollout, step), os.path.join(BACKUPS, rollout), BACKUPS):
            try:
                os.rmdir(folder)
            except FileNotFoundError:
                pass
            except OSError as e:
                if e.errno != errno.ENOTEMPTY:
                    raise
    return removed


def rollback(rollout, step, host, journal):
    done = []
    try:
        records = validate(journal, rollout)
        priors = [v for _, v in records if v["event"] == "prior" and v["step"] == step and v["host"] == host]
        if not priors:
            return {"done": ["no prior state journaled on this host; it wrote nothing here"], "unclear": []}
        prior = priors[0]["objects"]
        results = [v["objects"] for _, v in records if v["event"] == "result" and v["step"] == step and v["host"] == host]
        owed = any(v["event"] == "rollback" and v["step"] == UNDO[step] and v["exit"] != 0 for _, v in records)
        now = [state_of(o["kind"], o["path"]) for o in prior]
        put_back, unclear = [], []
        for i, (o, n) in enumerate(zip(prior, now)):
            if same(o["kind"], n, o):
                continue
            if any(same(o["kind"], n, r[i]) for r in results):
                put_back.append(i)
            else:
                said = "no result line (a crash inside the step)" if not results else "not as the step left it"
                unclear.append(f"{o['path']} is {shown(n)}: neither as before {step} ({shown(o)}) nor as {step} left it ({said}); left as it is")
        bodies = {}
        for i in put_back:
            o = prior[i]
            if o["kind"] == "unit":
                continue
            try:
                if o["present"]:
                    body = base64.b64decode(o["content"]) if o["kind"] == "file" else read_backup(rollout, step, i, o)
                    if sha(body) != o["sha256"]:
                        raise Stop(f"the saved bytes of {o['path']} do not have the journaled SHA-256")
                    bodies[i] = body
                    fd, _ = ready(o["path"])
                    os.close(fd)
            except Stop as e:
                unclear.append(str(e))
        if unclear:
            return {"done": done, "unclear": unclear + [f"stopped for the operator before any change to {step} on this host"]}
        units = [i for i, o in enumerate(prior) if o["kind"] == "unit"]
        for i in units:
            if i not in put_back:
                continue
            o, n = prior[i], now[i]
            unchanged("unit", o["path"], unit_state(o["path"]), n)
            if running(n) and not running(o):
                must("stop", o["path"])
                done.append(f"stopped {o['path']}")
            if n["exists"] and n["enabled"] == "enabled" and (not o["exists"] or o["enabled"] != "enabled"):
                must("disable", o["path"])
                done.append(f"disabled {o['path']}")
        changed = False
        for i in put_back:
            o = prior[i]
            if o["kind"] == "unit":
                continue
            changed = True
            if not o["present"]:
                remove(o["kind"], o["path"], now[i])
                done.append(f"removed {o['path']}")
            else:
                write(o["path"], bodies[i], o, now[i])
                done.append(f"restored {o['path']}")
        if units:
            must("daemon-reload")
        for i in units:
            o = prior[i]
            if not o["exists"]:
                continue
            n = unit_state(o["path"])
            if o["enabled"] == "enabled" and n["enabled"] != "enabled":
                must("enable", o["path"])
                done.append(f"enabled {o['path']}")
            if running(o) and (changed or owed or not running(n)):
                must("restart", o["path"])
                done.append(f"restarted {o['path']}")
        finals = [state_of(o["kind"], o["path"]) for o in prior]
        left = [f"{o['path']} is {shown(n)}, not as journaled before {step} ({shown(o)})" for o, n in zip(prior, finals) if not same(o["kind"], n, o)]
        if left:
            return {"done": done, "unclear": left}
        removed = drop_backups(rollout, [step], host, done)
        return {"done": done, "unclear": [], "verified": proof(rollout, step, host, finals), "removed": removed}
    except Stop as e:
        return {"done": done, "unclear": [str(e), f"{step} on this host is not restored"]}


def lock():
    fd = os.open("/root", os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        lfd = os.open(os.path.basename(LOCK), os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600, dir_fd=fd)
    except OSError as e:
        raise SystemExit(f"refused: {LOCK} cannot be opened without following a link ({e}); nothing read or changed")
    finally:
        os.close(fd)
    st = os.fstat(lfd)
    if not stat.S_ISREG(st.st_mode) or st.st_uid != 0 or stat.S_IMODE(st.st_mode) & 0o077:
        raise SystemExit(f"refused: {LOCK} is not a regular file of root's alone; nothing read or changed")
    try:
        fcntl.flock(lfd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        raise SystemExit(f"refused: another rollout's host call holds {LOCK}; nothing read or changed")
    return lfd


def main(request):
    if os.geteuid() != 0:
        raise SystemExit("the rollout's host part runs as root")
    os.umask(0o077)
    lock()
    mode, rollout, host = request.get("mode"), request.get("rollout"), request.get("host")
    if not isinstance(rollout, str) or not ROLLOUT.fullmatch(rollout) or host not in ("cert", "exchange"):
        raise SystemExit("refused: the request names no well-formed rollout id and host")
    if mode == "clean":
        done = []
        drop_backups(rollout, [s for s in MANIFEST if host in MANIFEST[s]], host, done)
        print(json.dumps({"done": done, "unclear": []}, sort_keys=True))
        return
    step = request.get("step")
    if step not in MANIFEST or host not in MANIFEST[step]:
        raise SystemExit(f"refused: {step} journals nothing on the {host} host")
    try:
        if mode == "snapshot":
            snapshot(rollout, step, host)
            return
        if mode == "result":
            result(step, host)
            return
    except Stop as e:
        raise SystemExit(str(e))
    if mode != "rollback":
        raise SystemExit(f"unknown mode {mode}")
    answer = rollback(rollout, step, host, request.get("journal", ""))
    print(json.dumps(answer, sort_keys=True))
    if answer["unclear"]:
        sys.exit(1)
