import json
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_compose
import pilot_play

DROP_IN = "/etc/systemd/system/fbx-pilot.service.d/open-registration.conf"
OVERLAY = "compose.pilot-open-registration.yaml"
results = []


def check(number, name, problems):
    results.append((number, name, problems))


def play(host, **extra):
    base = {
        "phase": "certification",
        "images": {f"fbx-{s}": f"registry.example.test/fbx-{s}@{pilot_play.DIGEST}" for s in ("exchange", "minio", "chrony", "front", "postgres")},
        "primary_bucket": pilot_play.PRIMARY_BUCKET, "backup_bucket": "fbx-pilot-records-backup-688090942172-us-west-2-an",
        "test_bucket": pilot_play.TEST_BUCKET, "database_backup_bucket": "fbx-pilot-database-backup-688090942172-us-west-2-an", "primary_region": "us-east-1", "backup_region": "us-west-2",
        "aws_account_id": "688090942172", "pilot_domain": "pilot.example.test",
        "invites_file": pilot_play.INVITES, "smtp_file": pilot_play.SMTP,
    }
    args = ["exec", host.name, "ansible-playbook", "-i", "localhost,", "/repo/check/pilot_play/phase.yml", "-e", json.dumps(base)]
    for key, value in extra.items():
        args += ["-e", f"{key}={value}"]
    r = pilot_play.docker(*args, check=False, timeout=900)
    return r.returncode, r.stdout + r.stderr


def merged(open_registration):
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        deploy, secrets_dir, invites = tmp / "deploy", tmp / "secrets", tmp / "invites"
        for d in (deploy, invites, tmp / "docker"):
            d.mkdir()
        made = subprocess.run([str(pilot_compose.DEPLOY / "make-secrets.sh"), str(secrets_dir)], capture_output=True, text=True,
                              timeout=120, check=False)
        if made.returncode != 0:
            return None, f"make-secrets.sh exited {made.returncode}"
        for dest, src in pilot_compose.shipped().items():
            if src.is_file():
                shutil.copy(src, deploy / dest)
        args = ["docker", "compose", "-p", "fbx"]
        for f in pilot_compose.ORDER:
            args += ["-f", f]
        env = pilot_compose.host_env(secrets_dir, invites, "certification")
        if open_registration is not None:
            env["FBX_OPEN_REGISTRATION"] = open_registration
        r = subprocess.run([*args, "config", "--format", "json"], cwd=deploy, env=env,
                           capture_output=True, text=True, timeout=120, check=False)
        if r.returncode != 0:
            return None, r.stderr.strip()[-400:]
        return json.loads(r.stdout), None


def exchange_of(model):
    exchange = model["services"]["exchange"]
    env = exchange.get("environment") or {}
    return env, "/run/fbx-invites" in {v.get("target") for v in exchange.get("volumes") or []}


def host_env_of(host):
    r = pilot_play.sh(host.name, "cat /opt/fbx/host.env", check=False)
    return dict(l.partition("=")[::2] for l in r.stdout.splitlines() if "=" in l)


def switch(run, image):
    problems = []
    host = pilot_play.Host(run, image, "switch")
    host.controller(secrets.token_hex(20))
    rc, out = play(host, invites_enforced="false")
    if rc != 0:
        check("5.1b", "invites_enforced_false_opens_registration_and_true_closes_it", [f"the play with invites_enforced=false exited {rc}: {out[-600:]}"])
        return
    if host_env_of(host).get("FBX_OPEN_REGISTRATION") != "true":
        problems.append(f"invites_enforced=false did not write FBX_OPEN_REGISTRATION=true to host.env: {host_env_of(host).get('FBX_OPEN_REGISTRATION')}")
    if host.exists(DROP_IN):
        problems.append(f"invites_enforced=false wrote {DROP_IN}: the unit's own start must stay the only start, so no later file can undo or fork it")
    if host.exists(f"/opt/fbx/deploy/{OVERLAY}"):
        problems.append(f"the play left {OVERLAY} on the host: an overlay that copies the exchange's environment drifts from the unit's")
    if (pilot_compose.AWS / OVERLAY).exists():
        problems.append(f"{OVERLAY} is still in the repository")
    for want, label in (("true", "invites_enforced=false"), ("false", "invites_enforced=true")):
        model, error = merged(want)
        if error is not None:
            problems.append(f"the unit's own files do not merge with FBX_OPEN_REGISTRATION={want}: {error}")
            continue
        env, mounted = exchange_of(model)
        if env.get("FBX_OPEN_REGISTRATION") != want:
            problems.append(f"{label}: the exchange gets FBX_OPEN_REGISTRATION={env.get('FBX_OPEN_REGISTRATION')}, not {want}")
        if "FBX_REGISTRATION_INVITES" not in env or not mounted:
            problems.append(f"{label}: the exchange no longer reads and mounts the invite list, which must stay in both modes")
    model, error = merged(None)
    if error is None and exchange_of(model)[0].get("FBX_OPEN_REGISTRATION") != "false":
        problems.append("with no host setting the exchange does not default to FBX_OPEN_REGISTRATION=false")
    for case, extra in (("invites_enforced=true", {"invites_enforced": "true"}), ("no invites_enforced", {})):
        pilot_play.sh(host.name, f"mkdir -p $(dirname {DROP_IN}); printf '[Service]\\n' > {DROP_IN}", check=False)
        rc, out = play(host, **extra)
        if rc != 0:
            problems.append(f"the play with {case} exited {rc}: {out[-300:]}")
        if host.exists(DROP_IN):
            problems.append(f"the play with {case} left {DROP_IN}, which an older release wrote")
        if host_env_of(host).get("FBX_OPEN_REGISTRATION") != "false":
            problems.append(f"the play with {case} did not write FBX_OPEN_REGISTRATION=false to host.env")
    for typo in ("ture", "False ", "0", "no", ""):
        rc, out = play(host, invites_enforced=typo)
        if rc == 0:
            problems.append(f"the play accepted invites_enforced={typo!r}, which is neither true nor false")
        if host_env_of(host).get("FBX_OPEN_REGISTRATION") != "false":
            problems.append(f"the play with invites_enforced={typo!r} left FBX_OPEN_REGISTRATION={host_env_of(host).get('FBX_OPEN_REGISTRATION')}: a typo must never open registration")
    check("5.1b", "invites_enforced_false_opens_registration_and_true_closes_it", problems)


def main():
    if shutil.which("docker") is None:
        pilot_play.fail("docker is required")
    run = f"fbx-test-{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    image = None
    try:
        image = pilot_play.build_play_image(run)
        switch(run, image)
    finally:
        names = pilot_play.docker("ps", "-aq", "--filter", f"name=^{run}-", check=False).stdout.split()
        if names:
            pilot_play.docker("rm", "-f", "-v", *names, check=False, timeout=300)
        if image:
            pilot_play.docker("image", "rm", image, check=False)
    failed = 0
    for number, name, problems in results:
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    if failed or len(results) != 1:
        sys.exit(1)


if __name__ == "__main__":
    main()
