import base64
import grp
import hashlib
import json
import os
import pwd
import stat
import subprocess
import sys

BACKUPS = "/root/fbx-rollout"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def systemctl(*args):
    return subprocess.run(["systemctl", *args], capture_output=True, text=True, check=False)


def unit_state(name):
    load = systemctl("show", "-p", "LoadState", "--value", name)
    if load.returncode != 0:
        raise SystemExit(f"systemctl show {name} exited {load.returncode}: {load.stderr.strip()}")
    exists = load.stdout.strip() not in ("not-found", "")
    enabled = systemctl("is-enabled", name).stdout.strip() if exists else "not-found"
    active = systemctl("is-active", name).stdout.strip()
    return {"exists": exists, "enabled": enabled, "active": active}


def file_state(path):
    try:
        st = os.lstat(path)
    except FileNotFoundError:
        return {"present": False}
    if not stat.S_ISREG(st.st_mode):
        raise SystemExit(f"{path} is not a regular file; the rollout journals regular files alone")
    data = open(path, "rb").read()
    return {"present": True, "mode": f"{stat.S_IMODE(st.st_mode):04o}", "owner": pwd.getpwuid(st.st_uid).pw_name,
            "group": grp.getgrgid(st.st_gid).gr_name, "sha256": sha(data), "data": data}


def snapshot(rollout, step, objects):
    out = []
    folder = os.path.join(BACKUPS, rollout, step)
    for n, (kind, path) in enumerate(objects):
        if kind == "unit":
            out.append({"kind": kind, "path": path, **unit_state(path)})
            continue
        seen = file_state(path)
        data = seen.pop("data", None)
        if kind == "file" and data is not None:
            seen["content"] = base64.b64encode(data).decode()
        if kind == "secret" and data is not None:
            os.makedirs(folder, mode=0o700, exist_ok=True)
            for d in (BACKUPS, os.path.join(BACKUPS, rollout), folder):
                os.chmod(d, 0o700)
            copy = os.path.join(folder, f"{n}-{sha(path.encode())[:16]}")
            if os.path.lexists(copy):
                if sha(open(copy, "rb").read()) != seen["sha256"]:
                    raise SystemExit(f"{copy} holds another file than {path}; the journal cannot account for it; stopped for the operator")
            else:
                fd = os.open(copy, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o400)
                with os.fdopen(fd, "wb") as f:
                    f.write(data)
                    f.flush()
                    os.fsync(f.fileno())
            seen["backup"] = copy
        out.append({"kind": kind, "path": path, **seen})
    print(json.dumps(out, sort_keys=True))


def write(path, data, prior):
    tmp = f"{path}.fbx-rollout"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "wb") as f:
        f.write(data)
        f.flush()
        os.fsync(f.fileno())
    os.chown(tmp, pwd.getpwnam(prior["owner"]).pw_uid, grp.getgrnam(prior["group"]).gr_gid)
    os.chmod(tmp, int(prior["mode"], 8))
    os.replace(tmp, path)


def same(now, prior):
    if not prior["present"]:
        return not now["present"]
    return now["present"] and all(now[k] == prior[k] for k in ("sha256", "mode", "owner", "group"))


def rollback(prior_objects):
    done, unclear = [], []
    units = [o for o in prior_objects if o["kind"] == "unit"]
    files = [o for o in prior_objects if o["kind"] != "unit"]
    for u in units:
        now = unit_state(u["path"])
        if not u["exists"] or u["active"] != "active":
            if now["active"] in ("active", "activating", "reloading"):
                systemctl("stop", u["path"])
                done.append(f"stopped {u['path']}")
        if not u["exists"] and now["exists"] and now["enabled"] == "enabled":
            systemctl("disable", u["path"])
            done.append(f"disabled {u['path']}")
    changed = False
    for o in files:
        now = file_state(o["path"])
        now.pop("data", None)
        if same(now, o):
            continue
        changed = True
        if not o["present"]:
            os.unlink(o["path"])
            done.append(f"removed {o['path']}")
        elif o["kind"] == "file":
            data = base64.b64decode(o["content"])
            if sha(data) != o["sha256"]:
                unclear.append(f"the journal's content for {o['path']} does not have its journaled SHA-256")
                continue
            write(o["path"], data, o)
            done.append(f"restored {o['path']}")
        else:
            try:
                data = open(o["backup"], "rb").read()
            except OSError as e:
                unclear.append(f"the backup {o['backup']} of {o['path']} cannot be read ({e})")
                continue
            if sha(data) != o["sha256"]:
                unclear.append(f"the backup {o['backup']} of {o['path']} does not have the journaled SHA-256")
                continue
            write(o["path"], data, o)
            done.append(f"restored {o['path']} from {o['backup']}")
    if units:
        r = systemctl("daemon-reload")
        if r.returncode != 0:
            unclear.append(f"systemctl daemon-reload exited {r.returncode}")
    for u in units:
        if not u["exists"]:
            continue
        now = unit_state(u["path"])
        if u["enabled"] == "enabled" and now["enabled"] != "enabled":
            systemctl("enable", u["path"])
            done.append(f"enabled {u['path']}")
        if u["enabled"] == "disabled" and now["enabled"] == "enabled":
            systemctl("disable", u["path"])
            done.append(f"disabled {u['path']}")
        if u["active"] == "active" and (changed or now["active"] != "active"):
            systemctl("restart", u["path"])
            done.append(f"restarted {u['path']}")
    for o in prior_objects:
        if o["kind"] == "unit":
            now = unit_state(o["path"])
            want = o if o["exists"] else {"exists": False, "enabled": "not-found", "active": "inactive"}
            if now["exists"] != want["exists"] or now["enabled"] != want["enabled"] or (now["active"] == "active") != (want["active"] == "active"):
                unclear.append(f"{o['path']} is {now}, not its journaled {want}")
        else:
            now = file_state(o["path"])
            now.pop("data", None)
            if not same(now, o):
                unclear.append(f"{o['path']} is not as journaled before the step")
    print(json.dumps({"done": done, "unclear": unclear}, sort_keys=True))
    if unclear:
        sys.exit(1)


def main(request):
    if os.geteuid() != 0:
        raise SystemExit("the rollout's host part runs as root")
    os.umask(0o077)
    if request["mode"] == "snapshot":
        snapshot(request["rollout"], request["step"], request["objects"])
    elif request["mode"] == "rollback":
        rollback(request["prior"])
    else:
        raise SystemExit(f"unknown mode {request['mode']}")
