import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_custody_tls as x

ROOT = Path(__file__).resolve().parent.parent
LAUNCH_TERMS = ROOT / "deploy" / "aws" / "launch-terms.sh"
LISTENER_SETTINGS = ("FBX_CUSTODY_LISTEN", "FBX_OPERATOR_LISTEN", "FBX_CUSTODY_LEAF_KEYS", "FBX_OPERATOR_LEAF_KEYS", *x.SETTINGS)
REFUSED_EXIT = 2


def operator_key(work, n):
    key = work / f"operator-{n}.key"
    x.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", str(key)])
    der = subprocess.run(["openssl", "pkey", "-in", str(key), "-pubout", "-outform", "DER"], capture_output=True, timeout=60, check=True).stdout
    return der[-32:].hex()


def seq_1(exchange):
    prefix = exchange.base.rsplit("/", 1)[0]
    r = x.run(["docker", "run", "--rm", "--network", "host", x.PG_IMAGE, "psql", f"{prefix}/{exchange.journal_db}", "-v", "ON_ERROR_STOP=1",
               "-tAc", "SELECT line FROM journal WHERE seq = 1"], timeout=120, check_rc=False)
    line = r.stdout.strip()
    return json.loads(line) if r.returncode == 0 and line else None


class Writer:
    def __init__(self, exe, work, name, feed_url, feed_ca, terms):
        self.exchange = x.Exchange(exe, work, name, feed_url, feed_ca, {"dir": work, "custody_keys": "", "operator_keys": ""})
        for setting in LISTENER_SETTINGS:
            self.exchange.env.pop(setting, None)
        self.terms = terms

    def env(self, terms):
        return {**self.exchange.env, "FBX_LAUNCH_TERMS": str(terms)} if terms else dict(self.exchange.env)

    def start(self, terms):
        proc, lines, errors = self.exchange.start(self.env(terms))
        deadline = time.monotonic() + x.START_BOUND_S
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                return None, f"exited {proc.returncode}: {''.join(errors)[-600:]}"
            if any(line.split()[:2] == ["listening", "FBX_LISTEN"] for line in list(lines) if line.strip()):
                launch = seq_1(self.exchange)
                if launch is not None:
                    return proc, launch
            time.sleep(0.2)
        proc.kill()
        proc.wait()
        return None, f"did not listen and launch in {x.START_BOUND_S} s: {''.join(errors)[-600:]}"

    def stop(self, proc):
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(timeout=x.START_BOUND_S)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
            return [f"the writer did not stop in {x.START_BOUND_S} s after SIGTERM"]
        return []

    def refused(self, terms):
        proc, _, errors = self.exchange.start(self.env(terms))
        try:
            proc.wait(timeout=x.START_BOUND_S)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
            return None, "it kept running"
        return proc.returncode, "".join(errors)


def format_2(launch, file):
    body = launch.get("body") or {}
    problems = []
    if launch.get("kind") != "launch" or launch.get("fmt") != 2:
        problems.append(f"seq 1 is a {launch.get('kind')} at record format {launch.get('fmt')}, not a format-2 launch")
    for field in ("operators", "rails", "limits", "markets", "faucet_assets"):
        if body.get(field) != file.get(field):
            problems.append(f"the launch's {field} are {body.get(field)}, not the file's {file.get(field)}")
    if body.get("faucet_assets") != ["USDT"]:
        problems.append(f"the launch's faucet pays {body.get('faucet_assets')}, not USDT alone (plan 1zb section 16.2, gap 5): the BTC house would back every claim")
    return problems


def format_1(launch):
    if launch.get("kind") != "launch" or launch.get("fmt") != 1 or set(launch.get("body") or {}) != {"assets", "rule_version"}:
        return [f"seq 1 is {json.dumps(launch)[:300]}, not a format-1 launch"]
    return []


def main():
    for tool in ("cargo", "docker", "openssl", "bash"):
        if shutil.which(tool) is None:
            x.fail(f"{tool} is required")
    for name in ("FBX_TEST_DATABASE_URL", "FBX_TEST_S3_ENDPOINT", "FBX_TEST_S3_ACCESS_KEY", "FBX_TEST_S3_SECRET_KEY"):
        x.need(name)
    if not LAUNCH_TERMS.is_file():
        x.check("L.1b", "launch_terms_sh_output_launches_an_empty_test_journal_at_format_2", [f"{LAUNCH_TERMS.relative_to(ROOT)} does not exist"])
        x.check("L.2c", "a_start_without_terms_stays_format_1_and_each_restart_keeps_its_format", ["no terms file to start with"])
    else:
        exe = x.exchange_binary()
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            os.chmod(work, 0o700)
            config = work / "config"
            config.mkdir(mode=0o700)
            keys = [operator_key(work, n) for n in range(2)]
            made = x.run(["bash", str(LAUNCH_TERMS), *keys], env={"PATH": os.environ["PATH"], "FBX_PILOT_CONFIG": str(config)}, check_rc=False)
            terms = config / "pilot-launch-terms.json"
            feed_url, feed_ca = x.feed(work)
            l1b, l2c = [], []
            if made.returncode != 0 or not terms.is_file():
                l1b.append(f"launch-terms.sh exited {made.returncode}: {(made.stdout + made.stderr)[-400:]}")
            else:
                file = json.loads(terms.read_text())
                two = Writer(exe, work, "format-2", feed_url, feed_ca, terms)
                proc, launch = two.start(terms)
                if proc is None:
                    l1b.append(f"the writer with launch-terms.sh's file {launch}")
                else:
                    l1b += format_2(launch, file)
                    l2c += two.stop(proc)
                    proc, again = two.start(terms)
                    if proc is None:
                        l2c.append(f"the format-2 writer's restart with its terms {again}")
                    else:
                        if again != launch:
                            l2c.append("after a restart with its terms seq 1 is not the format-2 launch it wrote")
                        l2c += two.stop(proc)
            one = Writer(exe, work, "format-1", feed_url, feed_ca, None)
            proc, launch = one.start(None)
            if proc is None:
                l2c.append(f"the writer with no terms {launch}")
            else:
                l2c += format_1(launch)
                l2c += one.stop(proc)
                proc, again = one.start(None)
                if proc is None:
                    l2c.append(f"the format-1 writer's restart {again}")
                else:
                    if again != launch:
                        l2c.append("after a restart without terms seq 1 is not the format-1 launch it wrote")
                    l2c += one.stop(proc)
                if terms.is_file():
                    rc, said = one.refused(terms)
                    if rc != REFUSED_EXIT or "launched at record format 1" not in (said or ""):
                        l2c.append(f"the format-1 journal started with terms exited {rc}, not {REFUSED_EXIT} naming record format 1: {(said or '')[-300:]}")
            x.check("L.1b", "launch_terms_sh_output_launches_an_empty_test_journal_at_format_2", l1b)
            x.check("L.2c", "a_start_without_terms_stays_format_1_and_each_restart_keeps_its_format", l2c)
            x.undo_all()
    failed = 0
    for number, name, problems in sorted(x.results):
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    if failed or len(x.results) != 2:
        sys.exit(1)


if __name__ == "__main__":
    main()
