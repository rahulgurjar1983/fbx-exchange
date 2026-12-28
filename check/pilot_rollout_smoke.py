import os
import secrets
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import kratos_flows as k
import pilot_smoke as ps


def say(*a):
    print(f"[{time.strftime('%H:%M:%S', time.gmtime())}Z]", *a, flush=True)


def need(ok, what):
    say(("PASS " if ok else "FAIL ") + what)
    if not ok:
        raise RuntimeError(what)


PAUSES = {"sign-up": ("signup_paused", "email_paused"), "verification": ("email_paused",), "signed-out feedback": ("feedback_paused",)}


class NotExercised(Exception):
    pass


def paused(mode, part, status, answer):
    code = answer.get("code") if status == 429 and isinstance(answer, dict) else None
    if code not in PAUSES[part] or (mode != "open" and part != "signed-out feedback"):
        return False
    say(f"NOT EXERCISED {part}: 429 {code}")
    return True


def mode_of(argv):
    if not 1 <= len(argv) <= 2 or not argv[0].startswith("https://") or (len(argv) == 2 and argv[1] not in ("invited", "open")):
        sys.exit("usage: pilot_rollout_smoke.py <https origin> [invited|open]")
    return argv[1] if len(argv) == 2 else "invited"


def invite_commands(mode, run):
    return [] if mode == "open" else [f"sudo -n /opt/fbx/deploy/pilot-smoke-invite.sh add {run}"]


def main():
    mode = mode_of(sys.argv[1:])
    origin = sys.argv[1].rstrip("/")
    config = Path(os.environ.get("FBX_PILOT_CONFIG", Path.home() / ".config" / "fbx"))
    pilot = ps.Pilot(origin, config)
    run = ps.run_id()
    address, _ = ps.addresses(run)
    password = secrets.token_urlsafe(18)
    since = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime())
    rc = 1
    try:
        for command in invite_commands(mode, run):
            pilot.ssh(command)
        status, answer = k.Client(origin).call("POST", "/v1/feedback", {"message": f"rollout smoke {run}", "may_reply": False, "view": "sign-in"})
        if not paused(mode, "signed-out feedback", status, answer):
            need(status == 200 and answer == {"received": True}, f"feedback sent signed out is received ({status})")
        c = k.Client(pilot.auth)
        status, answer = k.submit(c, "registration", k.start(c, "registration"), {"method": "password", "traits": {"email": address}, "password": password})
        if paused(mode, "sign-up", status, answer):
            raise NotExercised
        need(status == 200, f"the {'uninvited' if mode == 'open' else 'invited'} smoke address registers ({status})")
        key, _, code = pilot.code(address, since)
        need(code is not None, "the verification mail arrives")
        flow = k.start(c, "verification")
        status, answer = k.submit(c, "verification", flow, {"method": "code", "email": address})
        if paused(mode, "verification", status, answer):
            raise NotExercised
        _, _, code = pilot.code(address, since, seen={key})
        status, answer = k.submit(c, "verification", answer, {"method": "code", "code": code}) if code else (0, {})
        need(status == 200 and answer.get("state") == "passed_challenge", f"the address verifies with the SES code ({status})")
        c = k.Client(pilot.auth)
        k.submit(c, "login", k.start(c, "login"), {"method": "password", "identifier": address, "password": password})
        flow = k.start(c, "settings")
        secret = next((n["attributes"]["text"]["text"] for n in flow["ui"]["nodes"] if n["attributes"].get("id") == "totp_secret_key"), None)
        need(secret is not None, "the settings flow offers TOTP")
        step = k.step_after(0)
        k.submit(c, "settings", flow, {"method": "totp", "totp_code": k.totp(secret, step)})
        signed, status, who = ps.sign_in(pilot.auth, address, password, secret, step)
        need(status == 200 and who.get("authenticator_assurance_level") == "aal2", f"password and TOTP reach aal2 ({status})")
        status, session = ps.session_write(signed, origin, "GET", "/v1/session")
        need(status == 200 and bool(session.get("account")), f"the session opens an account ({status})")
        status, answer = ps.session_write(signed, origin, "POST", "/v1/feedback", {"message": f"rollout smoke {run} signed in", "may_reply": False, "view": "account"})
        need(status == 200 and answer == {"received": True}, f"feedback sent signed in is received ({status})")
        rc = 0
    except NotExercised:
        rc = 0
    except (RuntimeError, OSError, KeyError, TypeError) as e:
        say("FAIL", repr(e)[:300])
    finally:
        r = pilot.ssh(f"sudo -n /opt/fbx/deploy/pilot-smoke-cleanup.sh {run}", check=False)
        counted = pilot.ssh(f"sudo -n /opt/fbx/deploy/pilot-smoke-cleanup.sh --count {run}", check=False).stdout.split()
        gone = r.returncode == 0 and len(counted) > 3 and counted[0] == "0" and counted[3] == "0"
        say(("PASS" if gone else "FAIL"), "the run leaves no smoke identity and no smoke invite")
        if not gone:
            rc = 1
    say("RESULT", "PASS" if rc == 0 else "FAIL")
    sys.exit(rc)


if __name__ == "__main__":
    main()
