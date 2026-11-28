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
        "images": {f"fbx-{s}": f"registry.example.test/fbx-{s}@{pilot_play.DIGEST}" for s in ("exchange", "minio", "chrony", "front")},
        "primary_bucket": pilot_play.PRIMARY_BUCKET, "backup_bucket": "fbx-pilot-records-backup-688090942172-us-west-2-an",
        "test_bucket": pilot_play.TEST_BUCKET, "primary_region": "us-east-1", "backup_region": "us-west-2",
        "aws_account_id": "688090942172", "pilot_domain": "pilot.example.test",
        "invites_file": pilot_play.INVITES, "smtp_file": pilot_play.SMTP, "terms_file": pilot_play.TERMS_LOCAL,
    }
    args = ["exec", host.name, "ansible-playbook", "-i", "localhost,", "/repo/check/pilot_play/phase.yml", "-e", json.dumps(base)]
    for key, value in extra.items():
        args += ["-e", f"{key}={value}"]
    r = pilot_play.docker(*args, check=False, timeout=900)
    return r.returncode, r.stdout + r.stderr


def drop_in_files(text):
    lines = {}
    for line in text.splitlines():
        key, _, value = line.partition("=")
        if key in ("ExecStart", "ExecStop") and value:
            words = value.split()
            lines[key] = [words[i + 1] for i, w in enumerate(words) if w == "-f"]
    return lines, [l for l in text.splitlines() if l in ("ExecStart=", "ExecStop=")]


def merged(*lists):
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
        overlay = pilot_compose.AWS / OVERLAY
        if overlay.is_file():
            shutil.copy(overlay, deploy / OVERLAY)
        models = []
        for files in lists:
            args = ["docker", "compose", "-p", "fbx"]
            for f in files:
                args += ["-f", f]
            r = subprocess.run([*args, "config", "--format", "json"], cwd=deploy,
                               env=pilot_compose.host_env(secrets_dir, invites, "certification"),
                               capture_output=True, text=True, timeout=120, check=False)
            if r.returncode != 0:
                return None, r.stderr.strip()[-400:]
            models.append(json.loads(r.stdout))
        return models, None


def invites_of(m):
    exchange = m["services"]["exchange"]
    env = exchange.get("environment") or {}
    return "FBX_REGISTRATION_INVITES" in env, "/run/fbx-invites" in {v.get("target") for v in exchange.get("volumes") or []}, env


def switch(run, image):
    problems = []
    host = pilot_play.Host(run, image, "switch")
    host.controller(secrets.token_hex(20))
    rc, out = play(host, invites_enforced="false")
    if rc != 0:
        check("5.1b", "invites_enforced_false_opens_registration_and_true_closes_it", [f"the play with invites_enforced=false exited {rc}: {out[-600:]}"])
        return
    r = pilot_play.sh(host.name, f"cat {DROP_IN}", check=False)
    if r.returncode != 0:
        problems.append(f"invites_enforced=false wrote no {DROP_IN}")
    else:
        files, resets = drop_in_files(r.stdout)
        if resets != ["ExecStart=", "ExecStop="]:
            problems.append(f"the drop-in does not clear ExecStart and ExecStop first: {resets}")
        want = [f for f in pilot_compose.ORDER if f != "compose.invites.yaml"] + [OVERLAY]
        for key in ("ExecStart", "ExecStop"):
            if files.get(key) != want:
                problems.append(f"the drop-in's {key} merges {files.get(key)}, not {want}")
        for line in r.stdout.splitlines():
            key, _, value = line.partition("=")
            verb = {"ExecStart": "up", "ExecStop": "down"}.get(key)
            if verb and value and value.split()[value.split().index(verb) - 1] != pilot_play.TERMS_WORD:
                problems.append(f"the drop-in's {key} does not end its files with {pilot_play.TERMS_WORD}: {value}")
        models, error = merged(files.get("ExecStart") or want, pilot_compose.ORDER)
        if error is not None:
            problems.append(f"the drop-in's files do not merge: {error}")
        else:
            m, unit = models
            listed, mounted, env = invites_of(m)
            if listed or mounted:
                problems.append("with invites_enforced=false the exchange still reads or mounts the invite list")
            want_env = {k: v for k, v in (unit["services"]["exchange"].get("environment") or {}).items() if k != "FBX_REGISTRATION_INVITES"}
            if env != want_env:
                changed = sorted(k for k in set(env) | set(want_env) if env.get(k) != want_env.get(k))
                problems.append(f"with invites_enforced=false the exchange's environment differs from the unit's in more than the invite list: {changed}")
    if pilot_play.sh(host.name, f"cmp -s /repo/deploy/aws/{OVERLAY} /opt/fbx/deploy/{OVERLAY}", check=False).returncode != 0:
        problems.append(f"the play did not copy {OVERLAY} to /opt/fbx/deploy")
    models, error = merged(pilot_compose.ORDER)
    if error is not None or not all(invites_of(models[0])[:2]):
        problems.append(f"the unit's own six files do not read and mount the invite list: {error}")
    for case, extra in (("invites_enforced=true", {"invites_enforced": "true"}), ("no invites_enforced", {})):
        pilot_play.sh(host.name, f"mkdir -p $(dirname {DROP_IN}); printf '[Service]\\n' > {DROP_IN}", check=False)
        rc, out = play(host, **extra)
        if rc != 0:
            problems.append(f"the play with {case} exited {rc}: {out[-300:]}")
        if host.exists(DROP_IN):
            problems.append(f"the play with {case} left {DROP_IN}")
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
