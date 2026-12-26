import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ci_classes

try:
    import yaml
except ImportError:
    sys.exit("FAIL: PyYAML is required (pip install PyYAML==6.0.3)")

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = "check/pilot_deploy.sh"
WORKFLOW = ".github/workflows/ci.yml"
TABLE = "check/ci_classes.toml"
PART_FN = re.compile(r"^part_([a-z]+)\(\) \{$")
BRANCH = re.compile(r"^  ([a-z*]+)\) (.*) ;;$")
HEADER_OK = re.compile(r"^(set -|shopt -s |[a-z_]+=|  AWS_CONFIG_FILE=|for tool in |  command -v |done$)")
HEADER_SUBSTITUTION = {"root"}
GATE = "ci-gate"
DRAFT_GUARD = "(github.event_name != 'pull_request' || !github.event.pull_request.draft)"


def decided_if(job_id):
    return "${{ " + DRAFT_GUARD + " && !contains(fromJSON(needs.changes.outputs.skip || '[]'), '" + job_id + "') }}"


def ends_part(lines, number):
    after = [l for l in lines[number:] if l.strip()]
    return not after or bool(PART_FN.match(after[0])) or after[0].startswith("case ")


def script_problems(text):
    found = []
    lines = text.splitlines()
    parts = {}
    current = None
    header = []
    tail = []
    for number, line in enumerate(lines, 1):
        if current is None:
            m = PART_FN.match(line)
            if m:
                current = m.group(1)
                parts[current] = []
            elif parts:
                tail.append((number, line))
            else:
                header.append((number, line))
        elif line == "}" and ends_part(lines, number):
            current = None
        else:
            parts[current].append(line)
    if current is not None:
        found.append(f"{SCRIPT}: part_{current} is never closed")
    if len(parts) < 2:
        found.append(f"{SCRIPT}: has {sorted(parts)} as parts, not at least two")
    for name, body in parts.items():
        if not any(l.startswith("echo \"PASS") for l in body):
            found.append(f"{SCRIPT}: part {name} prints no PASS line")
    for number, line in header:
        if line.strip() and not line.startswith("#!") and not HEADER_OK.match(line):
            found.append(f"{SCRIPT}:{number}: runs outside every part: {line.strip()[:80]!r}")
        elif ("$(" in line or "`" in line) and not (line.startswith("  command -v ") or line.split("=", 1)[0] in HEADER_SUBSTITUTION):
            found.append(f"{SCRIPT}:{number}: a header line runs a command in both parts: {line.strip()[:80]!r}")
    body = [(n, l) for n, l in tail if l.strip()]
    if not body or body[0][1] != 'case "${1:-all}" in' or body[-1][1] != "esac":
        found.append(f"{SCRIPT}: after its parts it is not a lone case over \"${{1:-all}}\" ending in esac; lines outside every part: {[l.strip()[:60] for _, l in body[:3]]}")
        return found
    branches = {}
    for number, line in body[1:-1]:
        m = BRANCH.match(line)
        if not m:
            found.append(f"{SCRIPT}:{number}: runs outside every part: {line.strip()[:80]!r}")
        else:
            branches[m.group(1)] = m.group(2)
    for label in branches:
        if label not in parts and label not in ("all", "*"):
            found.append(f"{SCRIPT}: the case has a branch {label!r}, which is not a part, all or the refusal")
    for name in parts:
        if branches.get(name) != f"part_{name}":
            found.append(f"{SCRIPT}: the case does not run part {name} alone with `{name}) part_{name} ;;`")
    if branches.get("all") != "; ".join(f"part_{n}" for n in parts):
        found.append(f"{SCRIPT}: `all` does not run every part {sorted(parts)} in order, it runs {branches.get('all')!r}")
    if "exit 2" not in branches.get("*", ""):
        found.append(f"{SCRIPT}: an unknown part is not refused with exit 2")
    return found


def shared_steps(job):
    return [s for s in job.get("steps", []) if not (isinstance(s, dict) and SCRIPT in str(s.get("run", "")))]


def workflow_problems(parts, workflow_text, classes):
    found = []
    jobs = yaml.safe_load(workflow_text).get("jobs", {})
    owner = {}
    for job_id, job in jobs.items():
        for step in job.get("steps") or []:
            if not isinstance(step, dict) or SCRIPT not in str(step.get("run", "")):
                continue
            words = str(step["run"]).split()
            arg = words[1] if len(words) == 2 and words[0] == SCRIPT else None
            if arg not in parts:
                found.append(f"{WORKFLOW}: job {job_id} runs `{' '.join(words)}`, not exactly {SCRIPT} and one part of {sorted(parts)}")
            elif "if" in step or "continue-on-error" in step:
                found.append(f"{WORKFLOW}: job {job_id}'s step for part {arg} carries if or continue-on-error, so it may not run or may fail softly")
            else:
                owner.setdefault(arg, []).append((job_id, step))
    jobs_of = {}
    for part in parts:
        runners = owner.get(part, [])
        if len(runners) != 1:
            found.append(f"{WORKFLOW}: part {part} runs in {[j for j, _ in runners]}, not in exactly one job")
            continue
        jobs_of[part] = runners[0]
    ids = [j for j, _ in jobs_of.values()]
    if len(set(ids)) != len(ids):
        found.append(f"{WORKFLOW}: two parts run in one job {ids}, so the cap is not split")
    needs = jobs.get(GATE, {}).get("needs", [])
    for job_id in ids:
        if job_id not in needs:
            found.append(f"{WORKFLOW}: {GATE} does not wait for {job_id}")
        want = decided_if(job_id)
        if jobs[job_id].get("if") != want:
            found.append(f"{WORKFLOW}: job {job_id} is not decided by its own name in the change classes")
    if len(ids) >= 2:
        first = jobs[ids[0]]
        for job_id in ids[1:]:
            job = jobs[job_id]
            for key in ("runs-on", "timeout-minutes", "env", "needs"):
                if job.get(key) != first.get(key):
                    found.append(f"{WORKFLOW}: job {job_id} has a different {key} from {ids[0]}")
            if shared_steps(job) != shared_steps(first):
                found.append(f"{WORKFLOW}: job {job_id} has setup or cleanup steps that differ from {ids[0]}")
    for name, members in classes.items():
        held = [j for j in ids if j in members]
        if held and len(held) != len(ids):
            found.append(f"{TABLE}: class {name} runs {held} but not every part's job {ids}")
    return found


def problems(script_text, workflow_text, classes):
    found = script_problems(script_text)
    parts = {m.group(1) for l in script_text.splitlines() for m in [PART_FN.match(l)] if m}
    return found + workflow_problems(parts, workflow_text, classes)


def load_real(root):
    classes, _ = ci_classes.load(root / TABLE)
    return (root / SCRIPT).read_text(), (root / WORKFLOW).read_text(), classes


def main():
    script, workflow, classes = load_real(ROOT)
    found = problems(script, workflow, classes)
    for f in found:
        print(f"FAIL {f}")
    if found:
        sys.exit(f"{len(found)} failed")
    parts = sorted(m.group(1) for l in script.splitlines() for m in [PART_FN.match(l)] if m)
    print(f"PASS: check/pilot_deploy.sh holds every check inside its parts {parts}, `all` or no argument runs them all in order, and each part runs in its own CI job with the same runner, time limit, setup and cleanup steps, which ci-gate waits for, decided by its own name and in the same change classes")


if __name__ == "__main__":
    main()
