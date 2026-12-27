import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CERT = ROOT / "deploy" / "pilot-cert"
AWS = ROOT / "deploy" / "aws"
SCRIPT = CERT / "rollout.sh"
ROLLOUT = "pf1"
CERT_HOST = "session-manager-plugin"
STUB = "#!/bin/sh\necho \"$(basename \"$0\") $*\" >> \"$PREFLIGHT_LOG\"\nexit 1\n"
TOOLS = re.compile(r"for tool in ([a-z0-9 _-]+); do command -v")
OWN = ["bash", "cat", "chmod", "cp", "dirname", "mkdir", "mv", "paste", "rm", "sed", "tail", "touch", "tr"]


def tools_of(path, line_has=""):
    found = []
    for line in path.read_text().splitlines():
        m = TOOLS.search(line)
        if m and line_has in line:
            found += m.group(1).split()
    if not found:
        sys.exit(f"FAIL PF.1: {path.relative_to(ROOT)} has no 'for tool in ...; do command -v' line{' with ' + line_has if line_has else ''}")
    return found


def needs():
    restore = [line for line in (CERT / "testnet4-wallet.sh").read_text().splitlines() if "bitcoind" in line and TOOLS.search(line)]
    if len(restore) != 1:
        sys.exit("FAIL PF.1: deploy/pilot-cert/testnet4-wallet.sh has no single tool line naming bitcoind (restore's)")
    play = tools_of(CERT / "play.sh")
    steps = {
        "W4": play + [CERT_HOST],
        "W5": tools_of(CERT / "cert-ca.sh") + [CERT_HOST],
        "W6": tools_of(AWS / "pilot-play.sh") + tools_of(CERT / "cert-ca.sh") + [CERT_HOST],
        "W7": [CERT_HOST],
        "W8": TOOLS.search(restore[0]).group(1).split(),
        "W9": tools_of(CERT / "tf.sh"),
        "W10": play + [CERT_HOST],
    }
    return {step: sorted(set(tools)) for step, tools in steps.items()}


def args_of(step):
    commit = "0" * 40
    return {"W4": [commit], "W6": [commit], "W10": [commit, "sha256:" + "a" * 64]}.get(step, [])


def path_dir(base, missing, wanted):
    d = base / "path"
    d.mkdir(parents=True)
    for folder in ("/usr/bin", "/bin"):
        for entry in os.scandir(folder):
            target = d / entry.name
            if entry.name not in missing and not os.path.lexists(target):
                target.symlink_to(entry.path)
    for name in wanted:
        target = d / name
        if name in missing:
            if target.is_symlink() or target.exists():
                target.unlink()
            continue
        if not target.exists():
            target.write_text(STUB)
            target.chmod(0o755)
    return d


def run(tmp, path, args):
    log = tmp / "log"
    log.write_text("")
    env = {"PATH": str(path), "HOME": str(tmp), "FBX_PILOT_CONFIG": str(tmp / "config"), "PREFLIGHT_LOG": str(log), "LANG": "C.UTF-8"}
    r = subprocess.run(["/bin/bash", str(SCRIPT), ROLLOUT, *args], env=env, capture_output=True, text=True, timeout=120, check=False)
    return r.returncode, r.stdout + r.stderr, log.read_text()


def main():
    steps = needs()
    problems = []
    every = sorted(set().union(*steps.values()))
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        for step, tools in steps.items():
            for tool in tools:
                rc, said, called = run(tmp, path_dir(tmp / step / tool, {tool}, every), [step, *args_of(step)])
                if rc != 1 or tool not in said or step not in said:
                    problems.append(f"{step} with no {tool} on PATH exited {rc} without naming {tool} and {step}: {said[-300:]}")
                if called:
                    problems.append(f"{step} with no {tool} called {called.split()[0]} before it refused")
            if len(tools) > 1:
                pair = set(tools[:2])
                rc, said, called = run(tmp, path_dir(tmp / step / "pair", pair, every), [step, *args_of(step)])
                if rc != 1 or not all(t in said for t in pair):
                    problems.append(f"{step} with neither {' nor '.join(sorted(pair))} named only some of them: {said[-300:]}")
        full = path_dir(tmp / "preflight" / "all", set(), every)
        rc, said, called = run(tmp, full, ["preflight"])
        if rc != 0 or "PASS preflight" not in said or called:
            problems.append(f"preflight with every tool on PATH exited {rc}, called {called.split()[:1]}: {said[-300:]}")
        text = SCRIPT.read_text()
        for tool in OWN:
            if not re.search(rf"(^|[\s;(|]){re.escape(tool)}\s", text, re.M):
                problems.append(f"rollout.sh does not call {tool}, so this check's list of its own tools is wrong")
        for tool in ("bitcoind", "age", CERT_HOST, "ansible-playbook", "terraform", *OWN):
            rc, said, called = run(tmp, path_dir(tmp / "preflight" / tool, {tool}, every), ["preflight"])
            if rc != 1 or tool not in said or called:
                problems.append(f"preflight with no {tool} exited {rc} without naming it, or called a tool: {said[-300:]}")
    if problems:
        print("FAIL PF.1 each_step_names_every_missing_build_machine_tool_before_any_call: " + "; ".join(problems))
        sys.exit(1)
    print(f"PASS PF.1 each_step_names_every_missing_build_machine_tool_before_any_call: for W4-W10 each tool its callees require ({', '.join(f'{s} {len(t)}' for s, t in steps.items())} tools, read from their own 'command -v' lines) and {CERT_HOST} for the steps that reach the cert instance, missing alone or with another, stops the step with exit 1 naming every missing tool before any call; 'preflight' checks them all at once, rollout.sh's own {', '.join(OWN)} among them, and passes only with all present")


if __name__ == "__main__":
    main()
