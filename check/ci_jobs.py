import argparse
import re
import shlex
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ci_classes

try:
    import yaml
except ImportError:
    sys.exit("FAIL: PyYAML is required (pip install PyYAML==6.0.3)")

ROOT = Path(__file__).resolve().parent.parent
FLEET = ["self-hosted", "dl380"]
LIGHT = ["self-hosted", "fbx-light"]
AUX = ["self-hosted", "fbx-aux"]
DEPLOY_GROUP = "deploy-pilot"
AUX_JOBS = {"selftests", "deploy-records", "deploy-host", "deploy-node", "deploy-cert", "fuzz-smoke"}
CARGO_CAP = {"heavy": 6, "aux": 2}
LIGHT_USES = {"actions/checkout", "dtolnay/rust-toolchain", "re-actors/alls-green"}
HEAVY_RUN = re.compile(r"\b(?:cargo|docker|compose)\b|test_env|docker_smoke|pilot_|page_e2e|kratos|fuzz_journal|minio_lock_race|try_page")
SLOT_STEP = "check/ci_slot.sh"
SLOT_KEYS = {"CARGO_HOME", "RUSTUP_HOME", "FBX_CI_TOOLS", "FBX_CI_MINIO_DATA", "FBX_SLOT"}
SHARED = [
    (re.compile(r"/dev/shm/"), "names a literal /dev/shm/ path, which every slot on the server shares"),
    (re.compile(r"(?:127\.0\.0\.1|localhost|0\.0\.0\.0):(?!0(?![0-9]))[0-9]+"), "names a fixed TCP port, which a second slot on the server cannot bind"),
    (re.compile(r"\.cache/fbx-ci(?![A-Za-z0-9_])"), "names a slot's tool home under ~/.cache/fbx-ci, which only check/ci_slot.sh sets"),
]
PORT_NUMBERS = re.compile(r"[0-9]+(?:-[0-9]+)?")
PROTOCOL = re.compile(r"/(?:tcp|udp|sctp)$")
PUBLISH_FLAGS = {"-p", "--publish"}
HOST_NETWORK = {"--network=host", "--net=host"}
SCHEDULED_TRIGGERS = {"schedule", "workflow_dispatch"}
JOB_GRANTS = {("contents", "read"), ("issues", "write"), ("deployments", "read")}
HELD_GRANTS = {"contents": "read", "deployments": "read"}
FILING_RUNS = ("python3 -I check/daily_audit.py file", "python3 -I check/fuzz_journal.py file")
SHA = re.compile(r"[0-9a-f]{40}")
DIGEST = re.compile(r"@sha256:[0-9a-f]{64}")
STEP_SHELL = "bash --noprofile --norc check/ci_step_shell.sh {0}"
GATE = "ci-gate"
CHANGES = "changes"
DOCS = "docs"
ALWAYS = {CHANGES, DOCS, GATE}
PR_TYPES = ["opened", "synchronize", "reopened", "ready_for_review"]
DRAFT_ON = "${{ always() && github.event_name == 'pull_request' && github.event.pull_request.draft }}"
DRAFT_GUARD = "(github.event_name != 'pull_request' || !github.event.pull_request.draft)"
GATE_DRAFT_NOTE = "draft: heavy jobs not run; mark ready for the full run"
GATE_DRAFT_RUN = f'echo "{GATE_DRAFT_NOTE}" >> "$GITHUB_STEP_SUMMARY"\nexit 1'
ALLS_GREEN = "re-actors/alls-green@b5b5b37504aa4183270bd3d855c52a67f212be35"
PYTHON_LINK = 'mkdir -p "$RUNNER_TEMP/python-link"\nln -sf /usr/bin/python3 "$RUNNER_TEMP/python-link/python"\necho "$RUNNER_TEMP/python-link" >> "$GITHUB_PATH"'
CHANGES_RUN = 'check/ci_changes.sh "$GITHUB_EVENT_NAME" "$BASE" "$HEAD"'
CHANGES_ENV = {"BASE": "${{ github.event.pull_request.base.sha }}", "HEAD": "${{ github.event.pull_request.head.sha }}"}
CHANGES_OUTPUTS = {"skip": "${{ steps.decide.outputs.skip }}"}
CHECKOUT = "actions/checkout"


def decided_if(job_id, heavy):
    skip = "!contains(fromJSON(needs.changes.outputs.skip || '[]'), '" + job_id + "')"
    return "${{ " + (DRAFT_GUARD + " && " if heavy else "") + skip + " }}"


def gate_with(heavy):
    names = ",".join(sorted(heavy))
    allowed = ("${{ github.event_name == 'pull_request' && github.event.pull_request.draft && '"
               + names + "' || join(fromJSON(needs.changes.outputs.skip || '[]'), ',') }}")
    return {"jobs": "${{ toJSON(needs) }}", "allowed-skips": allowed}
CLASS_TABLE = Path("check") / "ci_classes.toml"
FULL_PATHS = [
    ".github/workflows/ci.yml", ".github/workflows/new.yml", "check/ci_changes.sh", "check/ci_classes.py", "check/ci_classes.toml",
    "check/ci_jobs.py", "check/ci_slot.sh", "check/ci_tools.sh", "check/new_helper.py", "Cargo.lock", "Cargo.toml", "rust-toolchain.toml",
    ".cargo/config.toml", "deny.toml", "Dockerfile", "deploy/compose.yaml", "crates/fbx-io/migrations/V99__next.sql",
    "crates/fbx-api/migrations/V99__next.sql", "crates/fbx-api/src/internal_tls.rs", "crates/fbx-api/src/retention.rs",
    "crates/fbx-budget/src/lib.rs", "new-top-level/file",
]
CRATE_JOBS = ["check", "docker-smoke", "page-main", "page-funds", "deploy-cert", "fuzz-smoke"]
HOSTED_FILE = "hosted-suite.yml"
HOSTED_RUNNER = "ubuntu-24.04"
HOSTED_TRIGGERS = {"push": {"branches": ["gha/**"]}}
HOSTED_TOOLS = "/home/runner/.cache/fbx-ci"
HOSTED_CACHES = {"actions/cache", "swatinem/rust-cache"}
DOWNLOADERS = {"taiki-e/install-action"}
USAGE_FILE = "actions-usage.yml"
USAGE_ACTION = "gary-quinn/actions-usage"
USAGE_SHA = "7dcaa0fec3cfc5cac39959067ebc71fe778e9e37"
USAGE_VERSION = "v1.2.4"
USAGE_USES = f"{USAGE_ACTION}@{USAGE_SHA}"
USAGE_WITH = {
    "mode": "issue",
    "repos": "${{ github.repository }}",
    "issue-title": "GitHub Actions usage, month to date",
    "issue-labels": "actions-usage",
}
USAGE_GRANTS = {"actions": "read", "issues": "write"}
USAGE_TOP_KEYS = {"name", "on", True, "permissions", "concurrency", "jobs"}
USAGE_JOB_KEYS = {"name", "runs-on", "timeout-minutes", "permissions", "steps"}
USAGE_STEP_KEYS = {"name", "uses", "with"}
USAGE_TIMEOUT_MAX = 15
USAGE_QUIET = (21 * 60, 2 * 60 + 30)
SECRETS = re.compile(r"\bsecrets\b")
DEPLOY_LABEL = "fbx-deploy"
DEPLOY_FILES = {"deploy-pilot.yml", "infra-pilot.yml"}
DEPLOY_REFUSED_TRIGGERS = {"pull_request", "pull_request_target", "merge_group", "workflow_call"}
DEPLOY_TOP_GRANTS = ({}, {"contents": "read"})
DEPLOY_JOB_GRANTS = {"deploy-pilot.yml": {"actions": "write", "checks": "read", "contents": "read", "deployments": "write", "issues": "write"}}
CRATE_PATHS = [
    "crates/fbx-core/src/engine.rs", "crates/fbx-journal/src/record.rs", "crates/fbx-server/src/ledgers.rs",
    "crates/fbx-io/src/archive.rs", "crates/fbx-api/src/service.rs", "crates/fbx-api/src/http.rs", "crates/fbx-new/src/lib.rs",
]


def step_problems(steps, where, caches=frozenset()):
    found = []
    for step in steps or []:
        uses = step.get("uses") if isinstance(step, dict) else None
        if uses is None:
            continue
        uses = str(uses)
        if uses.startswith("./"):
            continue
        if uses.startswith("docker://"):
            if not DIGEST.search(uses):
                found.append(f"{where}: {uses} is not pinned to an image digest")
            continue
        action, _, ref = uses.partition("@")
        name = action.lower()
        if name == USAGE_ACTION:
            found.append(f"{where}: {action} runs only in {USAGE_FILE}, in the shape check/ci_jobs.py reviews there")
        if name.rsplit("/", 1)[-1].startswith("setup-"):
            found.append(f"{where}: {action} is a setup action, which may refuse a runner that is not a GitHub image")
        if name in DOWNLOADERS:
            found.append(f"{where}: {action} downloads tools on every run; check/ci_cargo_tools.sh installs them from the slot's SHA-256 checked cache")
        if "cache" in name and name not in caches:
            found.append(f"{where}: {action} keeps state in a cache this repo does not use")
        if not SHA.fullmatch(ref):
            found.append(f"{where}: {action} is pinned to {ref!r}, not a full commit SHA")
    return found


def image_problems(image, where):
    if not isinstance(image, str) or not DIGEST.search(image):
        return [f"{where}: image {image!r} is not pinned to a digest"]
    return []


def knob_problems(owner, where):
    env = owner.get("env") if isinstance(owner, dict) else None
    if not isinstance(env, dict):
        return []
    return [f"{where}: env sets {key}, a clean-up bound only ci_cleanup.sh may set" for key in env if str(key).startswith("FBX_CI_DOCKER_")]


def env_of(owner):
    env = owner.get("env") if isinstance(owner, dict) else None
    return env if isinstance(env, dict) else {}


def shared_problems(text, where):
    return [f"{where}: {why}: {text.strip()[:120]!r}" for pattern, why in SHARED if pattern.search(str(text))]


def env_problems(owner, where):
    found = []
    for key, value in env_of(owner).items():
        if str(key) in SLOT_KEYS:
            found.append(f"{where}: env sets {key}, which only {SLOT_STEP} may set")
        found += shared_problems(value, f"{where} env {key}")
    return found


def host_port(mapping):
    text = PROTOCOL.sub("", mapping.strip())
    if text.startswith("["):
        address, bracket, rest = text[1:].partition("]")
        if not bracket or not address or not rest.startswith(":"):
            return None
        parts = rest[1:].split(":")
        if len(parts) != 2:
            return None
    else:
        parts = text.split(":")
        if len(parts) > 3:
            return None
        parts = parts[-2:]
    if not PORT_NUMBERS.fullmatch(parts[-1]):
        return None
    if len(parts) == 1:
        return ""
    if parts[0] and not PORT_NUMBERS.fullmatch(parts[0]):
        return None
    return parts[0]


def mapping_problem(port, where):
    if isinstance(port, bool) or not isinstance(port, (str, int)):
        return f"{where}: port {port!r} is not Docker's short syntax; give only the container port"
    host = host_port(str(port))
    if host is None:
        return f"{where}: port {port!r} does not parse as [address:][host port:]container port; give only the container port"
    if host:
        return f"{where}: maps the fixed host port {port!r}; give only the container port"
    return None


def published(options):
    tokens = shlex.split(options)
    found = []
    for i, token in enumerate(tokens):
        if token in PUBLISH_FLAGS:
            found.append(tokens[i + 1] if i + 1 < len(tokens) else "")
        elif token.startswith("--publish="):
            found.append(token.partition("=")[2])
        elif token.startswith("-p") and not token.startswith("--"):
            found.append(token[2:])
    return found


def host_network(options):
    tokens = shlex.split(options)
    pairs = zip(tokens, tokens[1:] + [""])
    return any(token in HOST_NETWORK or (token in ("--network", "--net") and value == "host") for token, value in pairs)


def port_problems(owner, where):
    if not isinstance(owner, dict):
        return []
    found = []
    ports = owner.get("ports")
    for port in ports if isinstance(ports, list) else ([] if ports is None else [ports]):
        problem = mapping_problem(port, where)
        if problem:
            found.append(problem)
    options = owner.get("options")
    if options is not None:
        try:
            publishes = published(str(options))
            on_host = host_network(str(options))
        except ValueError as e:
            return found + [f"{where}: options {options!r} do not parse as a shell line: {e}"]
        for value in publishes:
            problem = mapping_problem(value, f"{where} options")
            if problem:
                found.append(problem)
        if on_host:
            found.append(f"{where}: options put it on the host network, where every port it opens is fixed on the host")
    return found


def slot_problems(job, where):
    steps = [step for step in job.get("steps") or [] if isinstance(step, dict)]
    for step in steps:
        if "run" in step:
            if str(step["run"]).strip() != SLOT_STEP:
                return [f"{where}: its first run step is not {SLOT_STEP!r}, so it runs on the box-wide homes and MinIO data"]
            extra = sorted(set(step) - {"name", "run", "timeout-minutes"})
            if extra:
                return [f"{where}: its {SLOT_STEP!r} step also sets {extra!r}, so it may be skipped, fail softly or see another environment; it may set only name, run and a positive timeout-minutes"]
            limit = step.get("timeout-minutes", 1)
            if isinstance(limit, bool) or not isinstance(limit, int) or limit <= 0:
                return [f"{where}: its {SLOT_STEP!r} step has timeout-minutes {limit!r}, not a positive whole number"]
            return []
        if str(step.get("uses", "")).partition("@")[0] != "actions/checkout":
            return [f"{where}: {step.get('uses')} runs before {SLOT_STEP!r} sets the slot's homes"]
    return [f"{where}: no {SLOT_STEP!r} step"]


def run_defaults(owner):
    defaults = owner.get("defaults") if isinstance(owner, dict) else None
    run = defaults.get("run") if isinstance(defaults, dict) else None
    return run if isinstance(run, dict) else {}


def shell_problems(job, steps, where):
    found = []
    job_run = run_defaults(job)
    if "shell" in job_run and job_run["shell"] != STEP_SHELL:
        found.append(f"{where}: its defaults.run.shell {job_run['shell']!r} is not {STEP_SHELL!r}")
    if "working-directory" in job_run:
        found.append(f"{where}: defaults.run.working-directory moves {STEP_SHELL!r} off the checkout")
    for step in steps or []:
        if not isinstance(step, dict):
            continue
        label = step.get("name") or step.get("run") or step.get("uses")
        if "shell" in step:
            found.append(f"{where} step {label!r}: sets its own shell {step['shell']!r}, so a cancel would leave its processes")
        if "working-directory" in step:
            found.append(f"{where} step {label!r}: its working-directory moves {STEP_SHELL!r} off the checkout")
        found += knob_problems(step, f"{where} step {label!r}")
        found += env_problems(step, f"{where} step {label!r}")
        if "run" in step:
            found += shared_problems(step["run"], f"{where} step {label!r}")
    return found


def triggers(workflow):
    on = workflow.get("on", workflow.get(True)) if isinstance(workflow, dict) else None
    if isinstance(on, str):
        return {on: None}
    if isinstance(on, list):
        return {str(t): None for t in on}
    return on if isinstance(on, dict) else {}


def writer_problems(job, where):
    found = []
    for key in ("container", "services"):
        if key in job:
            found.append(f"{where}: the job that files issues has a {key}")
    for step in job.get("steps") or []:
        if not isinstance(step, dict):
            found.append(f"{where}: step {step!r} is not a mapping")
            continue
        uses = str(step.get("uses", ""))
        if "uses" in step and uses.partition("@")[0] != "actions/checkout":
            found.append(f"{where}: the job that files issues uses {uses}; only actions/checkout is allowed there")
        if "run" in step and str(step["run"]).strip() not in FILING_RUNS:
            found.append(f"{where}: the job that files issues runs {str(step['run']).strip()!r}; only one of {FILING_RUNS!r} is allowed there")
    return found


def scheduled_problems(workflow, on, name):
    found = []
    if "schedule" in on:
        entries = on.get("schedule")
        if not isinstance(entries, list) or not entries:
            found.append(f"{name}: a scheduled workflow on {FLEET!r} needs a schedule")
        else:
            for entry in entries:
                if not isinstance(entry, dict) or set(entry) != {"cron"} or not isinstance(entry["cron"], str):
                    found.append(f"{name}: schedule entry {entry!r} is not a cron line alone, which GitHub runs in UTC")
    if workflow.get("permissions") != {"contents": "read"}:
        found.append(f"{name}: top permissions are {workflow.get('permissions')!r}, not contents: read")
    concurrency = workflow.get("concurrency")
    group = concurrency.get("group") if isinstance(concurrency, dict) else concurrency
    if not isinstance(group, str) or not group:
        found.append(f"{name}: a scheduled workflow needs a concurrency group, so its runs queue")
    writers = []
    for job_id, job in (workflow.get("jobs") or {}).items():
        where = f"{name} job {job_id}"
        grants = job.get("permissions") if isinstance(job, dict) else None
        if grants is not None and (not isinstance(grants, dict) or not set(grants.items()) <= JOB_GRANTS):
            found.append(f"{where}: permissions {grants!r} ask for more than contents: read, deployments: read and issues: write")
        if isinstance(grants, dict) and grants.get("issues") == "write":
            writers.append(job_id)
            found += writer_problems(job, where)
    if len(writers) > 1:
        found.append(f"{name}: jobs {writers} all have issues: write; at most one job may file issues")
    return found


def needs_of(job):
    needs = job.get("needs") if isinstance(job, dict) else None
    if isinstance(needs, str):
        return {needs}
    return {str(n) for n in needs} if isinstance(needs, list) else set()


def gate_problems(jobs, name):
    gate = jobs.get(GATE)
    where = f"{name} job {GATE}"
    if not isinstance(gate, dict):
        return [f"{name}: a pull request workflow needs a job {GATE!r}, the one required check"]
    found = []
    if gate.get("if") != "always()":
        found.append(f"{where}: if is {gate.get('if')!r}, not 'always()', so a failed, cancelled or skipped job could leave it skipped, which passes")
    others = set(jobs) - {GATE}
    if needs_of(gate) != others:
        found.append(f"{where}: needs {sorted(needs_of(gate))}, not every other job {sorted(others)}")
    steps = gate.get("steps")
    if not isinstance(steps, list) or len(steps) != 5:
        return found + [f"{where}: steps are not exactly a checkout, {SLOT_STEP!r}, the python link, {ALLS_GREEN} and the draft refusal"]
    checkout, slot, link, verdict, note = steps
    if not isinstance(checkout, dict) or str(checkout.get("uses", "")).partition("@")[0] != CHECKOUT or set(checkout) - {"uses", "with"} \
            or checkout.get("with") != {"persist-credentials": False}:
        found.append(f"{where}: its first step is not {CHECKOUT} with persist-credentials false, which the step shell {STEP_SHELL!r} needs: {checkout!r}")
    if not isinstance(slot, dict) or str(slot.get("run", "")).strip() != SLOT_STEP:
        found.append(f"{where}: its second step is not {SLOT_STEP!r}: {slot!r}")
    if not isinstance(link, dict) or not set(link) <= {"name", "run"} or str(link.get("run", "")).strip() != PYTHON_LINK:
        found.append(f"{where}: its third step is not the python link alls-green needs: {link!r}")
    want = gate_with(set(jobs) - ALWAYS)
    if not isinstance(verdict, dict) or not set(verdict) <= {"name", "uses", "with"} or verdict.get("uses") != ALLS_GREEN:
        found.append(f"{where}: its fourth step is not {ALLS_GREEN} alone: {verdict!r}")
    elif verdict.get("with") != want:
        found.append(f"{where}: alls-green's inputs are {verdict.get('with')!r}, not {want!r}, so a draft cannot report success for the light jobs alone")
    if not isinstance(note, dict) or not set(note) <= {"name", "if", "run"} or note.get("if") != DRAFT_ON \
            or str(note.get("run", "")).strip() != GATE_DRAFT_RUN:
        found.append(f"{where}: its fifth step is not the draft refusal that writes {GATE_DRAFT_NOTE!r} to the summary and exits non-zero only on a draft: {note!r}")
    return found


def changes_problems(jobs, name):
    job = jobs.get(CHANGES)
    where = f"{name} job {CHANGES}"
    if not isinstance(job, dict):
        return [f"{name}: a pull request workflow needs a job {CHANGES!r} that decides which jobs the changed paths need"]
    found = []
    for key in ("if", "needs"):
        if key in job:
            found.append(f"{where}: has {key}, so the decision could be skipped")
    if job.get("outputs") != CHANGES_OUTPUTS:
        found.append(f"{where}: outputs are {job.get('outputs')!r}, not {CHANGES_OUTPUTS!r}")
    steps = job.get("steps")
    if not isinstance(steps, list) or len(steps) != 3:
        return found + [f"{where}: steps are not exactly a full checkout, {SLOT_STEP!r} and {CHANGES_RUN!r}"]
    checkout, slot, decide = steps
    if not isinstance(checkout, dict) or str(checkout.get("uses", "")).partition("@")[0] != CHECKOUT or set(checkout) - {"uses", "with"} \
            or checkout.get("with") != {"fetch-depth": 0, "persist-credentials": False}:
        found.append(f"{where}: its first step is not {CHECKOUT} with fetch-depth 0 and persist-credentials false: {checkout!r}")
    if not isinstance(slot, dict) or str(slot.get("run", "")).strip() != SLOT_STEP:
        found.append(f"{where}: its second step is not {SLOT_STEP!r}: {slot!r}")
    if not isinstance(decide, dict) or set(decide) - {"name", "id", "env", "run"} or decide.get("id") != "decide" \
            or decide.get("env") != CHANGES_ENV or str(decide.get("run", "")).strip() != CHANGES_RUN:
        found.append(f"{where}: its third step is not id decide running {CHANGES_RUN!r} with {CHANGES_ENV!r}: {decide!r}")
    return found


def light_problems(job, where):
    found = []
    for key in ("container", "services"):
        if key in job:
            found.append(f"{where}: a light job has a {key}, which needs Docker")
    for step in job.get("steps") or []:
        if not isinstance(step, dict):
            continue
        label = step.get("name") or step.get("run") or step.get("uses")
        uses = str(step.get("uses", ""))
        if "uses" in step and (uses.startswith("docker://") or uses.partition("@")[0] not in LIGHT_USES):
            found.append(f"{where} step {label!r}: a light job uses {uses}; only {sorted(LIGHT_USES)} are allowed there")
        if "run" in step and HEAVY_RUN.search(str(step["run"])):
            found.append(f"{where} step {label!r}: a light job runs a heavy step (cargo, Docker, Compose, the test environment or a suite): {str(step['run']).strip()[:120]!r}")
    return found


def decided_problems(jobs, name):
    found = []
    docs = jobs.get(DOCS)
    if not isinstance(docs, dict):
        found.append(f"{name}: a pull request workflow needs a job {DOCS!r} that runs on every event, the first result")
    elif "needs" in docs:
        found.append(f"{name} job {DOCS}: has needs, so a failed decision would skip it")
    for job_id, job in jobs.items():
        where = f"{name} job {job_id}"
        condition = job.get("if") if isinstance(job, dict) else None
        if job_id in ALWAYS:
            if job_id != GATE and condition is not None:
                found.append(f"{where}: has if {condition!r}; {sorted(ALWAYS - {GATE})} run on every event")
            continue
        heavy = job_id not in ALWAYS
        want = decided_if(job_id, heavy)
        if condition != want:
            by = "the class decision and the draft condition" if heavy else "the class decision"
            found.append(f"{where}: if is {condition!r}, not {want!r}, so it could be skipped other than by {by}")
        if CHANGES not in needs_of(job):
            found.append(f"{where}: does not need {CHANGES!r}, whose answer decides it")
    return found


def held_jobs(root):
    try:
        classes, _ = ci_classes.load(root / CLASS_TABLE)
    except ci_classes.TableError:
        return set()
    return set(classes.get(ci_classes.SCHEDULED, []))


def class_table_problems(jobs, root):
    try:
        classes, paths = ci_classes.load(root / CLASS_TABLE)
    except ci_classes.TableError as e:
        return [str(e)]
    found = []
    decided = set(jobs) - ALWAYS
    full = set(classes[ci_classes.FULL])
    if decided != full:
        found.append(f"{CLASS_TABLE}: class full runs {sorted(full)}, not every decided job of the workflow {sorted(decided)}")
    for path in FULL_PATHS:
        got, entry = ci_classes.classify(path, paths)
        if got != ci_classes.FULL:
            found.append(f"{CLASS_TABLE}: {path} is class {got!r} by the entry {entry!r}, not full")
    for path in CRATE_PATHS:
        got, entry = ci_classes.classify(path, paths)
        missing = sorted((set(CRATE_JOBS) & decided) - set(classes[got]))
        if missing:
            found.append(f"{CLASS_TABLE}: {path} is class {got!r} by the entry {entry!r}, which leaves out {missing}, jobs that build, test or start the crates")
    return found


def trigger_problems(workflow, name):
    pr = triggers(workflow).get("pull_request")
    if pr != {"types": PR_TYPES}:
        return [f"{name}: pull_request trigger is {pr!r}, not types {PR_TYPES!r}, so marking a draft ready may not start a run"]
    return []


def pull_request_problems(jobs, name, root):
    return gate_problems(jobs, name) + changes_problems(jobs, name) + decided_problems(jobs, name) + class_table_problems(jobs, root)


def soft_problems(job, where):
    found = []
    timeout = job.get("timeout-minutes") if isinstance(job, dict) else None
    if not isinstance(timeout, int) or isinstance(timeout, bool) or timeout <= 0:
        found.append(f"{where}: timeout-minutes is {timeout!r}, not a positive number")
    if "continue-on-error" in job:
        found.append(f"{where}: continue-on-error lets a failed job count as passed")
    for step in job.get("steps") or []:
        if isinstance(step, dict) and "continue-on-error" in step:
            found.append(f"{where} step {step.get('name') or step.get('run') or step.get('uses')!r}: continue-on-error lets a failed step count as passed")
    return found


def image_and_port_problems(job, where):
    found = []
    container = job.get("container")
    if container is not None:
        found += image_problems(container.get("image") if isinstance(container, dict) else container, f"{where} container")
        found += port_problems(container, f"{where} container")
    services = job.get("services") or {}
    for service, spec in (services.items() if isinstance(services, dict) else [("services", services)]):
        found += image_problems(spec.get("image") if isinstance(spec, dict) else None, f"{where} service {service}")
        found += port_problems(spec, f"{where} service {service}")
    return found


def hosted_problems(workflow, jobs, name):
    found = []
    top = run_defaults(workflow)
    if top.get("shell") != STEP_SHELL:
        found.append(f"{name}: defaults.run.shell is {top.get('shell')!r}, not {STEP_SHELL!r}, so a cancelled step would leave its processes")
    if "working-directory" in top:
        found.append(f"{name}: defaults.run.working-directory moves {STEP_SHELL!r} off the checkout")
    found += knob_problems(workflow, name)
    env = dict(env_of(workflow))
    tools = env.pop("FBX_CI_TOOLS", HOSTED_TOOLS)
    if tools != HOSTED_TOOLS:
        found.append(f"{name}: env FBX_CI_TOOLS is {tools!r}, not {HOSTED_TOOLS!r}, the hosted runner's tool home")
    found += env_problems({"env": env}, name)
    on = triggers(workflow)
    if on != HOSTED_TRIGGERS:
        found.append(f"{name}: runs on {on!r}; it may run only on push to branches {HOSTED_TRIGGERS['push']['branches']!r}, so it can never stand in for the required checks")
    if workflow.get("permissions") != {"contents": "read"}:
        found.append(f"{name}: top permissions are {workflow.get('permissions')!r}, not contents: read")
    for job_id, job in jobs.items():
        where = f"{name} job {job_id}"
        if not isinstance(job, dict):
            found.append(f"{where}: is not a mapping")
            continue
        found += soft_problems(job, where)
        if job.get("runs-on") != HOSTED_RUNNER:
            found.append(f"{where}: runs on {job.get('runs-on')!r}, not {HOSTED_RUNNER!r}")
        if "permissions" in job:
            found.append(f"{where}: a hosted job may not ask for permissions")
        found += image_and_port_problems(job, where)
        found += env_problems(job, where)
        found += step_problems(job.get("steps"), where, HOSTED_CACHES)
        found += knob_problems(job, where)
        found += shell_problems(job, job.get("steps"), where)
    return found


def texts(value):
    if isinstance(value, dict):
        for key, item in value.items():
            yield from texts(key)
            yield from texts(item)
    elif isinstance(value, list):
        for item in value:
            yield from texts(item)
    elif isinstance(value, str):
        yield value


def weekly_cron(entries):
    if not isinstance(entries, list) or len(entries) != 1:
        return False
    entry = entries[0]
    if not isinstance(entry, dict) or set(entry) != {"cron"} or not isinstance(entry["cron"], str):
        return False
    fields = entry["cron"].split()
    if len(fields) != 5 or fields[2:4] != ["*", "*"] or not all(f.isdigit() for f in (fields[0], fields[1], fields[4])):
        return False
    minute, hour, day = int(fields[0]), int(fields[1]), int(fields[4])
    at = hour * 60 + minute
    return minute < 60 and hour < 24 and day < 7 and USAGE_QUIET[1] <= at < USAGE_QUIET[0]


def usage_step_problems(steps, where):
    if not isinstance(steps, list) or not steps:
        return [f"{where}: no steps; the job runs only {USAGE_USES!r}"]
    found = []
    reports = 0
    for step in steps:
        if not isinstance(step, dict):
            found.append(f"{where}: step {step!r} is not a mapping")
            continue
        action, _, ref = str(step.get("uses", "")).partition("@")
        if action.lower() != USAGE_ACTION:
            label = step.get("name") or step.get("uses") or step.get("run")
            found.append(f"{where}: step {label!r} is not allowed; the job runs only {USAGE_USES!r}")
            continue
        reports += 1
        if ref != USAGE_SHA:
            found.append(f"{where}: {action} is pinned to {ref!r}, not the reviewed commit {USAGE_SHA} ({USAGE_VERSION})")
        extra = sorted(set(step) - USAGE_STEP_KEYS)
        if extra:
            found.append(f"{where}: the {USAGE_ACTION} step sets {extra!r}; it may set only name, uses and with")
        if step.get("with") != USAGE_WITH:
            found.append(f"{where}: the {USAGE_ACTION} inputs are {step.get('with')!r}, not {USAGE_WITH!r}")
    if reports != 1:
        found.append(f"{where}: runs {reports} {USAGE_ACTION} steps, not one")
    return found


def usage_problems(workflow, jobs, name):
    found = []
    extra = sorted(str(key) for key in set(workflow) - USAGE_TOP_KEYS)
    if extra:
        found.append(f"{name}: sets {extra!r}; it may set only name, on, permissions, concurrency and jobs")
    for text in texts(workflow):
        if SECRETS.search(text):
            found.append(f"{name}: names {text.strip()[:120]!r}, a secret this third-party action may never see")
    on = triggers(workflow)
    if set(on) != {"schedule", "workflow_dispatch"} or on.get("workflow_dispatch") not in (None, {}):
        found.append(f"{name}: runs on {on!r}; it may run only on one weekly schedule and by hand")
    if not weekly_cron(on.get("schedule")):
        found.append(f"{name}: schedule {on.get('schedule')!r} is not one cron line at a weekly UTC time outside 21:00-02:30")
    if workflow.get("permissions") != {}:
        found.append(f"{name}: top permissions are {workflow.get('permissions')!r}, not {{}}")
    concurrency = workflow.get("concurrency")
    group = concurrency.get("group") if isinstance(concurrency, dict) else None
    if not isinstance(group, str) or not group or concurrency.get("cancel-in-progress") is not False:
        found.append(f"{name}: concurrency is {concurrency!r}, not one group whose runs queue (cancel-in-progress false)")
    if len(jobs) != 1:
        found.append(f"{name}: has jobs {sorted(jobs)}, not one job")
    for job_id, job in jobs.items():
        where = f"{name} job {job_id}"
        if not isinstance(job, dict):
            found.append(f"{where}: is not a mapping")
            continue
        extra = sorted(set(job) - USAGE_JOB_KEYS)
        if extra:
            found.append(f"{where}: sets {extra!r}; it may set only name, runs-on, timeout-minutes, permissions and steps")
        if job.get("runs-on") != HOSTED_RUNNER:
            found.append(f"{where}: runs on {job.get('runs-on')!r}, not {HOSTED_RUNNER!r}")
        timeout = job.get("timeout-minutes")
        if isinstance(timeout, bool) or not isinstance(timeout, int) or not 1 <= timeout <= USAGE_TIMEOUT_MAX:
            found.append(f"{where}: timeout-minutes is {timeout!r}, not a whole number from 1 to {USAGE_TIMEOUT_MAX}")
        if job.get("permissions") != USAGE_GRANTS:
            found.append(f"{where}: permissions {job.get('permissions')!r} are not exactly {USAGE_GRANTS!r}")
        found += usage_step_problems(job.get("steps"), where)
    return found


def could_take_the_deploy_runner(runs_on):
    if isinstance(runs_on, dict):
        if "group" in runs_on:
            return "names a runner group, which could hold it"
        runs_on = runs_on.get("labels", [])
    labels = [runs_on] if isinstance(runs_on, str) else runs_on
    if not isinstance(labels, list):
        return f"names {runs_on!r}, which is not a label list"
    if any(not isinstance(label, str) or "${{" in label for label in labels):
        return "takes its labels from an expression, which could name it"
    if set(labels) <= {DEPLOY_LABEL}:
        return f"asks for no label but {DEPLOY_LABEL!r}"
    return None


def deploy_label_problems(workflow, jobs, name):
    if name in DEPLOY_FILES:
        return []
    found = []
    for text in texts(workflow):
        if DEPLOY_LABEL in text:
            found.append(f"{name}: names {text.strip()[:120]!r}; only {sorted(DEPLOY_FILES)} may name the deploy runner label {DEPLOY_LABEL!r}")
            break
    for job_id, job in jobs.items():
        if not isinstance(job, dict):
            continue
        if "runs-on" not in job:
            uses = str(job.get("uses", ""))
            if uses and not uses.startswith("./"):
                found.append(f"{name} job {job_id}: calls {uses}, a workflow outside this repo whose jobs could pick the deploy runner")
            continue
        why = could_take_the_deploy_runner(job["runs-on"])
        if why:
            found.append(f"{name} job {job_id}: could run on the deploy runner, whose only label is {DEPLOY_LABEL!r}: its runs-on {why}")
    return found


def deploy_problems(workflow, jobs, name):
    found = []
    top = run_defaults(workflow)
    if top.get("shell") != STEP_SHELL:
        found.append(f"{name}: defaults.run.shell is {top.get('shell')!r}, not {STEP_SHELL!r}, so a cancelled step would leave its processes")
    if "working-directory" in top:
        found.append(f"{name}: defaults.run.working-directory moves {STEP_SHELL!r} off the checkout")
    found += knob_problems(workflow, name)
    found += env_problems(workflow, name)
    on = triggers(workflow)
    refused = sorted(set(on) & DEPLOY_REFUSED_TRIGGERS)
    if refused:
        found.append(f"{name}: runs on {refused}; a workflow holding deploy credentials never runs for a pull request, a merge queue or another workflow's call")
    if "push" in on:
        push = on.get("push") if isinstance(on.get("push"), dict) else {}
        if push.get("branches") != ["main"] or set(push) - {"branches", "paths"}:
            found.append(f"{name}: runs on push {on.get('push')!r}; a workflow holding deploy credentials runs for a push only to main (branches: [main], paths allowed)")
    if workflow.get("permissions") not in DEPLOY_TOP_GRANTS:
        found.append(f"{name}: top permissions are {workflow.get('permissions')!r}, not {{}} or contents: read; its jobs ask for what they need")
    top_lane = workflow.get("concurrency")
    for job_id, job in jobs.items():
        where = f"{name} job {job_id}"
        if not isinstance(job, dict):
            found.append(f"{where}: is not a mapping")
            continue
        found += soft_problems(job, where)
        if job.get("runs-on") != DEPLOY_LABEL:
            found.append(f"{where}: runs on {job.get('runs-on')!r}, not {DEPLOY_LABEL!r} alone")
        want = DEPLOY_JOB_GRANTS.get(name)
        if want is not None and job.get("permissions") != want:
            found.append(f"{where}: permissions {job.get('permissions')!r} are not exactly {want!r}")
        lane = job.get("concurrency", top_lane)
        if not isinstance(lane, dict) or lane.get("group") != DEPLOY_GROUP or lane.get("cancel-in-progress") is not False:
            found.append(f"{where}: concurrency is {lane!r}, not group {DEPLOY_GROUP!r} with cancel-in-progress: false (the job's own or the workflow's), so a rollout and an apply could overlap")
        found += image_and_port_problems(job, where)
        found += env_problems(job, where)
        found += step_problems(job.get("steps"), where)
        found += knob_problems(job, where)
        found += shell_problems(job, job.get("steps"), where)
    return found


def workflow_problems(workflow, name, root=ROOT):
    jobs = workflow.get("jobs") if isinstance(workflow, dict) else None
    if not isinstance(jobs, dict) or not jobs:
        return [f"{name}: no jobs"]
    labels = deploy_label_problems(workflow, jobs, name)
    if name == HOSTED_FILE:
        return labels + hosted_problems(workflow, jobs, name)
    if name == USAGE_FILE:
        return labels + usage_problems(workflow, jobs, name)
    if name in DEPLOY_FILES:
        return deploy_problems(workflow, jobs, name)
    found = labels
    top = run_defaults(workflow)
    if top.get("shell") != STEP_SHELL:
        found.append(f"{name}: defaults.run.shell is {top.get('shell')!r}, not {STEP_SHELL!r}, so a cancelled step would leave its processes")
    if "working-directory" in top:
        found.append(f"{name}: defaults.run.working-directory moves {STEP_SHELL!r} off the checkout")
    found += knob_problems(workflow, name)
    found += env_problems(workflow, name)
    on = triggers(workflow)
    scheduled = bool(on) and set(on) <= SCHEDULED_TRIGGERS
    gated_full = "schedule" in on and "pull_request" in on
    if "schedule" in on and not scheduled and not gated_full:
        found.append(f"{name}: a scheduled workflow also runs on {sorted(set(on) - SCHEDULED_TRIGGERS)!r}; it may run only on {sorted(SCHEDULED_TRIGGERS)!r}, or be the gated pull request workflow")
    if scheduled or gated_full:
        found += scheduled_problems(workflow, on, name)
    if gated_full:
        held = held_jobs(root)
        for job_id, job in jobs.items():
            if isinstance(job, dict) and "permissions" in job and not (job_id in held and job_id not in ALWAYS and job["permissions"] == HELD_GRANTS):
                found.append(f"{name} job {job_id}: the gated workflow also runs on pull requests, so only a job of the scheduled class, which no pull request "
                             f"starts, may ask for permissions, and only for {HELD_GRANTS!r}")
    if "pull_request" in on:
        found += trigger_problems(workflow, name)
    if "pull_request" in on or "pull_request_target" in on:
        found += pull_request_problems(jobs, name, root)
    gated = "pull_request" in on or "pull_request_target" in on
    for job_id, job in jobs.items():
        where = f"{name} job {job_id}"
        found += soft_problems(job, where)
        if gated and job_id in ALWAYS:
            lane = LIGHT
        elif (gated and job_id in AUX_JOBS) or scheduled:
            lane = AUX
        else:
            lane = FLEET
        if job.get("runs-on") != lane:
            found.append(f"{where}: runs on {job.get('runs-on')!r}, not {lane!r}")
        if lane == LIGHT:
            found += light_problems(job, where)
        elif gated:
            cap = CARGO_CAP["aux" if lane == AUX else "heavy"]
            jobs_set = env_of(job).get("CARGO_BUILD_JOBS")
            if not (isinstance(jobs_set, str) and jobs_set.isdigit() and 1 <= int(jobs_set) <= cap):
                found.append(f"{where}: env CARGO_BUILD_JOBS is {jobs_set!r}, not a whole number from 1 to {cap}, so its builds could take the threads the other jobs on its server need")
        found += image_and_port_problems(job, where)
        found += env_problems(job, where)
        grants = job.get("permissions")
        if not (scheduled and isinstance(grants, dict) and grants.get("issues") == "write"):
            found += slot_problems(job, where)
        found += step_problems(job.get("steps"), where)
        found += knob_problems(job, where)
        found += shell_problems(job, job.get("steps"), where)
    return found


def action_problems(action, name):
    runs = action.get("runs") if isinstance(action, dict) else None
    if not isinstance(runs, dict):
        return [f"{name}: no runs"]
    found = step_problems(runs.get("steps"), name)
    for step in runs.get("steps") or []:
        if isinstance(step, dict) and "run" in step:
            found.append(f"{name}: a run step in a local action, which defaults.run and {STEP_SHELL!r} do not reach")
    return found


class Yaml12Loader(yaml.SafeLoader):
    pass


Yaml12Loader.yaml_implicit_resolvers = {
    first: [(tag, regexp) for tag, regexp in resolvers if tag != "tag:yaml.org,2002:int"]
    for first, resolvers in yaml.SafeLoader.yaml_implicit_resolvers.items()
}
Yaml12Loader.add_implicit_resolver(
    "tag:yaml.org,2002:int",
    re.compile(r"^(?:[-+]?[0-9]+|0o[0-7]+|0x[0-9a-fA-F]+)$"),
    list("-+0123456789"),
)


def load(path):
    try:
        return yaml.load(path.read_text(), Loader=Yaml12Loader), None
    except (OSError, yaml.YAMLError) as e:
        return None, f"{path}: unreadable: {e}"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("files", nargs="*", type=Path)
    args = parser.parse_args()
    if args.files:
        workflows, actions = args.files, []
    else:
        github = args.root / ".github"
        workflows = sorted(p for p in (github / "workflows").glob("*") if p.suffix in (".yml", ".yaml"))
        actions = sorted(p for p in (github / "actions").rglob("action.*") if p.suffix in (".yml", ".yaml"))
    if not workflows:
        sys.exit("FAIL: no workflow files")
    fails = []
    for path in workflows:
        data, error = load(path)
        fails += [error] if error else workflow_problems(data, path.name, args.root)
    for path in actions:
        data, error = load(path)
        fails += [error] if error else action_problems(data, str(path.relative_to(args.root)))
    for f in fails:
        print(f"FAIL {f}")
    if fails:
        sys.exit(f"{len(fails)} failed")
    print(
        f"PASS: every job in {len(workflows)} workflow file(s) runs on {FLEET!r}, but {sorted(ALWAYS)} of a pull request workflow on {LIGHT!r} with no heavy step, its {sorted(AUX_JOBS)} and every scheduled or dispatch-only job on {AUX!r}, each gated job's cargo capped at {CARGO_CAP}, with a time limit and may not fail softly, a scheduled one with a schedule, a dispatch-only one without, each with a queue and least permissions, "
        f"a pull request one behind {GATE!r} with every job but {sorted(ALWAYS)} skipped only by the class decision of {CHANGES!r} over {CLASS_TABLE}, its class full running every decided job, {len(FULL_PATHS)} paths full and {len(CRATE_PATHS)} class A crate paths running {CRATE_JOBS}, "
        f"every job but a scheduled filing job sets its slot with {SLOT_STEP!r} first, no step names a fixed port, a /dev/shm path or a slot's tool home, every workflow run step runs in {STEP_SHELL!r}, and no step there or in "
        f"{len(actions)} local action(s) uses a setup or cache action or an unpinned action, and every step, service and job image is pinned; "
        f"{HOSTED_FILE} alone runs on {HOSTED_RUNNER!r}, only on {HOSTED_TRIGGERS!r}, with contents: read and no job permissions, its tool home {HOSTED_TOOLS!r}, no slot step, and of the cache actions only {sorted(HOSTED_CACHES)}, pinned like every other action; "
        f"{USAGE_FILE} alone runs {USAGE_USES} ({USAGE_VERSION}), its one step in its one job, on {HOSTED_RUNNER!r}, weekly and by hand, with no top permissions, only {USAGE_GRANTS!r} on the job, no secret and only the inputs {USAGE_WITH!r}; "
        f"only {sorted(DEPLOY_FILES)} name the deploy runner label {DEPLOY_LABEL!r}, each of their jobs on it alone and in the {DEPLOY_GROUP!r} queue, never for {sorted(DEPLOY_REFUSED_TRIGGERS)}, for a push only to main, with top permissions {{}} or contents: read, the deploy job holding exactly {DEPLOY_JOB_GRANTS['deploy-pilot.yml']!r}, "
        f"and no other job could run on a runner whose only label it is"
    )


if __name__ == "__main__":
    main()
