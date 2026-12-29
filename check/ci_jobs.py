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
AUX_LABEL = "fbx-aux"
AUX_RUNS_ON = ["self-hosted", AUX_LABEL]
SELF_HOSTED_LABEL = "self-hosted"
AUX_FILES = ("fuzz-journal.yml",)
DEPLOY_GROUP = "deploy-pilot"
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
SAVE_ON_MAIN = "${{ github.ref == 'refs/heads/main' }}"
DIGEST = re.compile(r"@sha256:[0-9a-f]{64}")
STEP_SHELL = "bash --noprofile --norc check/ci_step_shell.sh {0}"
GATE = "ci-gate"
CHANGES = "changes"
DOCS = "docs"
ALWAYS = {CHANGES, DOCS, GATE}
DECIDED_IF = "${{{{ !contains(fromJSON(needs.changes.outputs.skip || '[]'), '{}') }}}}"
ALLS_GREEN = "re-actors/alls-green@b5b5b37504aa4183270bd3d855c52a67f212be35"
GATE_WITH = {
    "jobs": "${{ toJSON(needs) }}",
    "allowed-skips": "${{ join(fromJSON(needs.changes.outputs.skip || '[]'), ',') }}",
}
PYTHON_LINK = 'mkdir -p "$RUNNER_TEMP/python-link"\nln -sf /usr/bin/python3 "$RUNNER_TEMP/python-link/python"\necho "$RUNNER_TEMP/python-link" >> "$GITHUB_PATH"'
CHANGES_RUN = 'check/ci_changes.sh "$GITHUB_EVENT_NAME" "$BASE" "$HEAD"'
CHANGES_ENV = {"BASE": "${{ github.event.pull_request.base.sha }}", "HEAD": "${{ github.event.pull_request.head.sha }}"}
CHANGES_OUTPUTS = {"skip": "${{ steps.decide.outputs.skip }}"}
CHECKOUT = "actions/checkout"
CLASS_TABLE = Path("check") / "ci_classes.toml"
FULL_PATHS = [
    ".github/workflows/ci.yml", ".github/workflows/new.yml", "check/ci_changes.sh", "check/ci_classes.py", "check/ci_classes.toml",
    "check/ci_jobs.py", "check/ci_slot.sh", "check/ci_tools.sh", "check/new_helper.py", "Cargo.lock", "Cargo.toml", "rust-toolchain.toml",
    ".cargo/config.toml", "deny.toml", "Dockerfile", "deploy/compose.yaml", "crates/fbx-io/migrations/V99__next.sql",
    "crates/fbx-api/migrations/V99__next.sql", "crates/fbx-api/src/internal_tls.rs", "crates/fbx-api/src/retention.rs",
    "crates/fbx-budget/src/lib.rs", "new-top-level/file",
]
CRATE_JOBS = ["check", "docker-smoke", "page-walk", "fuzz-smoke"]
READ_JOURNAL_RUN = "python3 -I check/read_journal_routes.py"
READ_JOURNAL_IF = "${{ matrix.crate == 'fbx-api' }}"
READ_JOURNAL_PATHS = [
    "check/openapi_check.py", "check/read_journal_routes.py", "crates/fbx-api/tests/http.rs",
    "crates/fbx-api/tests/read_journal/journal.sql", "crates/fbx-api/tests/read_journal/mod.rs",
    "crates/fbx-api/tests/read_journal/routes.tsv",
]
PARTS_SCRIPT = "check/pilot_deploy.sh"
PART = re.compile(r"(?m)^part_([a-z]+)\(\) \{$")
HOSTED_FILE = "hosted-suite.yml"
HOSTED_RUNNER = "ubuntu-24.04"
HOSTED_JOB_MINUTES = 360
HOSTED_HOMES = {"FBX_CI_TOOLS": "/home/runner/.cache/fbx-ci", "CARGO_HOME": "/home/runner/.cargo", "RUSTUP_HOME": "/home/runner/.rustup"}
HOSTED_TRIGGERS = {"push": {"branches": ["gha/**"]}}
HOSTED_TOOLS = "/home/runner/.cache/fbx-ci"
HOSTED_CACHES = {"actions/cache", "swatinem/rust-cache"}
DOWNLOADERS = {"taiki-e/install-action"}
USAGE_FILE = "actions-usage.yml"
USAGE_ACTION = "gary-quinn/actions-usage"
USAGE_SHA = "7dcaa0fec3cfc5cac39959067ebc71fe778e9e37"
USAGE_VERSION = "v1.2.4"
USAGE_USES = f"{USAGE_ACTION}@{USAGE_SHA}"
ALLOWED_USES = frozenset({
    "actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09",
    "dtolnay/rust-toolchain@683b588c487a69d01f6c6ddf40f036ff682cc2c8",
    "actions/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9",
    "Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0",
    "re-actors/alls-green@b5b5b37504aa4183270bd3d855c52a67f212be35",
    "gary-quinn/actions-usage@7dcaa0fec3cfc5cac39959067ebc71fe778e9e37",
})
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
DEPLOY_HOSTED = ("deploy-pilot.yml", "hosted")
DEPLOY_HOSTED_GRANTS = {**DEPLOY_JOB_GRANTS["deploy-pilot.yml"], "id-token": "write"}
DEPLOY_HOSTED_IF = "github.ref == 'refs/heads/main' && vars.FBX_RELEASE_RUNNER == 'hosted' && ("
DEPLOY_HOSTED_ENVIRONMENT = {"name": "pilot", "deployment": False}
IDENTITY_JOBS = {
    ("pilot-images.yml", "images"): ("github.ref == 'refs/heads/main' && vars.FBX_PILOT_IMAGES == 'hosted'", {"contents": "read", "deployments": "read", "id-token": "write"}),
}
IDENTITY_ONLY = "only job images of pilot-images.yml and job hosted of deploy-pilot.yml may hold id-token: write"
CRATE_PATHS = [
    "crates/fbx-core/src/engine.rs", "crates/fbx-journal/src/record.rs", "crates/fbx-server/src/ledgers.rs",
    "crates/fbx-io/src/archive.rs", "crates/fbx-api/src/service.rs", "crates/fbx-api/src/http.rs", "crates/fbx-new/src/lib.rs",
]


def step_problems(steps, where, caches=HOSTED_CACHES, save_on_main=False):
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
        elif uses not in ALLOWED_USES:
            found.append(f"{where}: {uses} is not in the action allow-list")
        given = step.get("with") if isinstance(step.get("with"), dict) else {}
        if save_on_main and name == "swatinem/rust-cache" and given.get("save-if") != SAVE_ON_MAIN:
            found.append(f"{where}: {action} saves with save-if {given.get('save-if')!r}, not {SAVE_ON_MAIN!r}; pull requests restore main's cargo cache and write none, so the 10 GB cache is not evicted")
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


def workflow_env_problems(workflow, name):
    env = dict(env_of(workflow))
    found = []
    for key, want in HOSTED_HOMES.items():
        if env.get(key) == want:
            env.pop(key)
    found += env_problems({"env": env}, name)
    return found


def tool_home_problems(workflow, jobs, name):
    env = env_of(workflow)
    runs = [str(step.get("run", "")) for job in jobs.values() if isinstance(job, dict)
            for step in (job.get("steps") or []) if isinstance(step, dict)]
    found = []
    if any(re.search(r"check/ci_tools\.sh|check/ci_cargo_tools\.sh|check/ci_download\.sh", run) for run in runs):
        if env.get("FBX_CI_TOOLS") != HOSTED_TOOLS:
            found.append(f"{name}: env FBX_CI_TOOLS is {env.get('FBX_CI_TOOLS')!r}, not {HOSTED_TOOLS!r}, which the tool steps need on the hosted runner")
    if any("check/ci_cargo_tools.sh" in run for run in runs):
        want = HOSTED_HOMES["CARGO_HOME"]
        if env.get("CARGO_HOME") != want:
            found.append(f"{name}: env CARGO_HOME is {env.get('CARGO_HOME')!r}, not {want!r}, which check/ci_cargo_tools.sh needs on the hosted runner")
    return found


def hosted_job_problems(job, where):
    found = []
    for step in job.get("steps") or []:
        if isinstance(step, dict) and "run" in step and SLOT_STEP in str(step["run"]):
            label = step.get("name") or step.get("run")
            found.append(f"{where} step {label!r}: runs {SLOT_STEP}, which needs the self-hosted fleet runner's slot")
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
            found.append(f"{name}: a scheduled workflow on {HOSTED_RUNNER!r} needs a schedule")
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
    if not isinstance(steps, list) or len(steps) != 3:
        return found + [f"{where}: steps are not exactly a checkout, the python link and {ALLS_GREEN}"]
    checkout, link, verdict = steps
    if not isinstance(checkout, dict) or str(checkout.get("uses", "")).partition("@")[0] != CHECKOUT or set(checkout) - {"uses", "with"} \
            or checkout.get("with") != {"persist-credentials": False}:
        found.append(f"{where}: its first step is not {CHECKOUT} with persist-credentials false, which the step shell {STEP_SHELL!r} needs: {checkout!r}")
    if not isinstance(link, dict) or not set(link) <= {"name", "run"} or str(link.get("run", "")).strip() != PYTHON_LINK:
        found.append(f"{where}: its second step is not the python link alls-green needs: {link!r}")
    if not isinstance(verdict, dict) or not set(verdict) <= {"name", "uses", "with"} or verdict.get("uses") != ALLS_GREEN:
        found.append(f"{where}: its third step is not {ALLS_GREEN} alone: {verdict!r}")
    elif verdict.get("with") != GATE_WITH:
        found.append(f"{where}: alls-green's inputs are {verdict.get('with')!r}, not {GATE_WITH!r}")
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
    if not isinstance(steps, list) or len(steps) != 2:
        return found + [f"{where}: steps are not exactly a full checkout and {CHANGES_RUN!r}"]
    checkout, decide = steps
    if not isinstance(checkout, dict) or str(checkout.get("uses", "")).partition("@")[0] != CHECKOUT or set(checkout) - {"uses", "with"} \
            or checkout.get("with") != {"fetch-depth": 0, "persist-credentials": False}:
        found.append(f"{where}: its first step is not {CHECKOUT} with fetch-depth 0 and persist-credentials false: {checkout!r}")
    if not isinstance(decide, dict) or set(decide) - {"name", "id", "env", "run"} or decide.get("id") != "decide" \
            or decide.get("env") != CHANGES_ENV or str(decide.get("run", "")).strip() != CHANGES_RUN:
        found.append(f"{where}: its second step is not id decide running {CHANGES_RUN!r} with {CHANGES_ENV!r}: {decide!r}")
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
        if condition != DECIDED_IF.format(job_id):
            found.append(f"{where}: if is {condition!r}, not {DECIDED_IF.format(job_id)!r}, so it could be skipped other than by the class decision")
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
    placed = ci_classes.every(classes)
    if decided != placed:
        found.append(f"{CLASS_TABLE}: the classes name {sorted(placed)}, not every decided job of the workflow {sorted(decided)}")
    if "mcp" in decided:
        got, entry = ci_classes.classify("mcp/src/fbatchex_mcp.py", paths)
        if classes[got] != ["mcp"]:
            found.append(f"{CLASS_TABLE}: the MCP server is class {got!r} by the entry {entry!r}, which runs {classes[got]}, expected only the MCP job")
    for path in FULL_PATHS:
        got, entry = ci_classes.classify(path, paths)
        missing = sorted(full - set(classes[got]))
        if missing:
            found.append(f"{CLASS_TABLE}: {path} is class {got!r} by the entry {entry!r}, which leaves out {missing} of the full class")
    for path in CRATE_PATHS:
        got, entry = ci_classes.classify(path, paths)
        missing = sorted((set(CRATE_JOBS) & decided) - set(classes[got]))
        if missing:
            found.append(f"{CLASS_TABLE}: {path} is class {got!r} by the entry {entry!r}, which leaves out {missing}, jobs that build, test or start the crates")
    if "check" in decided:
        for path in READ_JOURNAL_PATHS:
            got, _ = ci_classes.classify(path, paths)
            if "check" not in classes[got]:
                found.append(f"{CLASS_TABLE}: {path} must run the check job")
    return found


def read_journal_problems(jobs, name):
    if name != "ci.yml":
        return []
    check = jobs.get("check") or {}
    matrix = ((check.get("strategy") or {}).get("matrix") or {}).get("crate") or []
    steps = [step for step in check.get("steps") or [] if isinstance(step, dict) and step.get("run") == READ_JOURNAL_RUN]
    if "fbx-api" in matrix and len(steps) == 1 and steps[0].get("if") == READ_JOURNAL_IF:
        return []
    return [f"{name} job check: its fbx-api matrix entry must run {READ_JOURNAL_RUN!r}"]


def part_problems(jobs, name, root):
    script = root / PARTS_SCRIPT
    if not script.exists():
        return []
    runs = [(job_id, str(step.get("run", "")).strip()) for job_id, job in jobs.items() if isinstance(job, dict)
            for step in job.get("steps") or [] if isinstance(step, dict) and "if" not in step]
    found = []
    part_jobs = {}
    for part in PART.findall(script.read_text()):
        owners = [job_id for job_id, run in runs if run == f"{PARTS_SCRIPT} {part}"]
        if len(owners) != 1:
            found.append(f"{name}: {len(owners)} steps run exactly `{PARTS_SCRIPT} {part}`, not one, so a part of the script is lost or runs twice")
            continue
        job_id = owners[0]
        if job_id in part_jobs:
            found.append(f"{name} job {job_id}: runs the {part_jobs[job_id]} and {part} parts of {PARTS_SCRIPT}; each part needs its own job")
        part_jobs[job_id] = part
    return found


def pull_request_problems(jobs, name, root):
    return gate_problems(jobs, name) + changes_problems(jobs, name) + decided_problems(jobs, name) + class_table_problems(jobs, root) + part_problems(jobs, name, root) + read_journal_problems(jobs, name)


def soft_problems(job, where):
    found = []
    timeout = job.get("timeout-minutes") if isinstance(job, dict) else None
    if not isinstance(timeout, int) or isinstance(timeout, bool) or timeout <= 0:
        found.append(f"{where}: timeout-minutes is {timeout!r}, not a positive number")
    elif job.get("runs-on") == HOSTED_RUNNER and timeout > HOSTED_JOB_MINUTES:
        found.append(f"{where}: timeout-minutes is {timeout}, over the {HOSTED_JOB_MINUTES} min hosted job limit")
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
    for key, want in HOSTED_HOMES.items():
        if key != "FBX_CI_TOOLS" and env.get(key) == want:
            env.pop(key)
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
        found += hosted_job_problems(job, where)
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


def runner_label_problems(workflow, jobs, name):
    found = []
    if name not in DEPLOY_FILES:
        for text in texts(workflow):
            if DEPLOY_LABEL in text:
                found.append(f"{name}: names {text.strip()[:120]!r}; only {sorted(DEPLOY_FILES)} may name the deploy runner label {DEPLOY_LABEL!r}")
                break
    if name not in AUX_FILES:
        for text in texts(workflow):
            if AUX_LABEL in text:
                found.append(f"{name}: names {text.strip()[:120]!r}; only {list(AUX_FILES)} may name the self-hosted runner label {AUX_LABEL!r}")
                break
        for text in texts(workflow):
            if SELF_HOSTED_LABEL in text:
                found.append(f"{name}: names {text.strip()[:120]!r}; only {list(AUX_FILES)} may use the self-hosted runner label {AUX_LABEL!r}")
                break
    for job_id, job in jobs.items():
        if not isinstance(job, dict) or name in DEPLOY_FILES:
            continue
        want = AUX_RUNS_ON if name in AUX_FILES else HOSTED_RUNNER
        if "runs-on" not in job:
            uses = str(job.get("uses", ""))
            if uses and not uses.startswith("./"):
                found.append(f"{name} job {job_id}: calls {uses}, a workflow outside this repo whose jobs could pick the deploy runner")
            found.append(f"{name} job {job_id}: runs on {job.get('runs-on')!r}, not {want!r}")
            continue
        if job["runs-on"] != want:
            found.append(f"{name} job {job_id}: runs on {job['runs-on']!r}, not {want!r}")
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
        hosted = (name, job_id) == DEPLOY_HOSTED
        runner = HOSTED_RUNNER if hosted else DEPLOY_LABEL
        if job.get("runs-on") != runner:
            found.append(f"{where}: runs on {job.get('runs-on')!r}, not {runner!r} alone")
        if hosted and not " ".join(str(job.get("if", "")).split()).startswith(DEPLOY_HOSTED_IF):
            found.append(f"{where}: its if does not start with {DEPLOY_HOSTED_IF!r}, so it could ask for the release role from another ref or before the owner switched it on")
        if hosted and job.get("environment") != DEPLOY_HOSTED_ENVIRONMENT:
            found.append(f"{where}: environment is {job.get('environment')!r}, not {DEPLOY_HOSTED_ENVIRONMENT!r}, which the release role trusts")
        want = DEPLOY_HOSTED_GRANTS if hosted else DEPLOY_JOB_GRANTS.get(name)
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


def asks_for_identity(grants):
    return grants == "write-all" or isinstance(grants, dict) and grants.get("id-token", "none") != "none"


def identity_problems(workflow, jobs, name):
    found = []
    if asks_for_identity(workflow.get("permissions")):
        found.append(f"{name}: top permissions give every job an identity token AWS may trust; {IDENTITY_ONLY}")
    for job_id, job in jobs.items():
        where = f"{name} job {job_id}"
        if not isinstance(job, dict):
            continue
        held = IDENTITY_JOBS.get((name, job_id))
        if held is None:
            if asks_for_identity(job.get("permissions")) and (name, job_id) != DEPLOY_HOSTED:
                found.append(f"{where}: asks for an identity token AWS may trust; {IDENTITY_ONLY}")
            continue
        condition, grants = held
        if triggers(workflow) != {"push": {"branches": ["main"]}, "workflow_dispatch": None}:
            found.append(f"{where}: its workflow runs on {triggers(workflow)!r}, not on a push to main and a manual start alone")
        if " ".join(str(job.get("if", "")).split()) != condition:
            found.append(f"{where}: its if is {job.get('if')!r}, not {condition!r}")
        if job.get("permissions") != grants or workflow.get("permissions") != {}:
            found.append(f"{where}: permissions {job.get('permissions')!r} under {workflow.get('permissions')!r} are not exactly {grants!r} under {{}}")
    return found


def workflow_problems(workflow, name, root=ROOT):
    jobs = workflow.get("jobs") if isinstance(workflow, dict) else None
    if not isinstance(jobs, dict) or not jobs:
        return [f"{name}: no jobs"]
    labels = runner_label_problems(workflow, jobs, name) + identity_problems(workflow, jobs, name)
    if "pull_request_target" in triggers(workflow):
        labels.append(f"{name}: runs on pull_request_target, which runs fork code with this repository's secrets and writes caches every main run restores; no workflow here may run on pull_request_target")
    if name == HOSTED_FILE:
        return labels + hosted_problems(workflow, jobs, name)
    if name == USAGE_FILE:
        return labels + usage_problems(workflow, jobs, name)
    if name in DEPLOY_FILES:
        return labels + deploy_problems(workflow, jobs, name)
    found = labels
    top = run_defaults(workflow)
    if top.get("shell") != STEP_SHELL:
        found.append(f"{name}: defaults.run.shell is {top.get('shell')!r}, not {STEP_SHELL!r}, so a cancelled step would leave its processes")
    if "working-directory" in top:
        found.append(f"{name}: defaults.run.working-directory moves {STEP_SHELL!r} off the checkout")
    found += knob_problems(workflow, name)
    if name in AUX_FILES:
        found += env_problems(workflow, name)
    else:
        found += workflow_env_problems(workflow, name)
        found += tool_home_problems(workflow, jobs, name)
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
    if "pull_request" in on or "pull_request_target" in on:
        found += pull_request_problems(jobs, name, root)
    for job_id, job in jobs.items():
        where = f"{name} job {job_id}"
        found += soft_problems(job, where)
        if name in AUX_FILES:
            grants = job.get("permissions")
            if not (scheduled and isinstance(grants, dict) and grants.get("issues") == "write"):
                found += slot_problems(job, where)
        else:
            found += hosted_job_problems(job, where)
        found += image_and_port_problems(job, where)
        found += env_problems(job, where)
        found += step_problems(job.get("steps"), where, HOSTED_CACHES, save_on_main=True)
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
        f"PASS: every job in {len(workflows)} workflow file(s) runs on {HOSTED_RUNNER!r} unless its workflow is one of {list(AUX_FILES)} ({AUX_RUNS_ON!r}, as on main until the journal fuzz has a durable store for its corpus and crash inputs) or one of {sorted(DEPLOY_FILES)} ({DEPLOY_LABEL!r} alone); every action is pinned by a 40-hex commit SHA and in the allow-list; each job has a time limit, no hosted job over {HOSTED_JOB_MINUTES} minutes and may not fail softly, each scheduled workflow has a schedule, a queue and least permissions, "
        f"a pull request one behind {GATE!r} with every job but {sorted(ALWAYS)} skipped only by the class decision of {CHANGES!r} over {CLASS_TABLE}, its classes naming every decided job, {len(FULL_PATHS)} paths running all of class full and {len(CRATE_PATHS)} class A crate paths running {CRATE_JOBS}, "
        f"every job that runs tool or cargo steps names the hosted tool homes, no hosted job runs {SLOT_STEP!r}, only {list(AUX_FILES)} run {SLOT_STEP!r} first, no step names a fixed port, a /dev/shm path or a slot's tool home, every workflow run step runs in {STEP_SHELL!r}, and no step there or in "
        f"{len(actions)} local action(s) uses a setup or cache action or an action outside the allow-list, and every step, service and job image is pinned; "
        f"{IDENTITY_ONLY}, each on main behind its own switch; "
        f"{HOSTED_FILE} alone runs on {HOSTED_RUNNER!r}, only on {HOSTED_TRIGGERS!r}, with contents: read and no job permissions, its tool home {HOSTED_TOOLS!r}, no slot step, and the cache actions pinned; "
        f"{USAGE_FILE} alone runs {USAGE_USES} ({USAGE_VERSION}), its one step in its one job, on {HOSTED_RUNNER!r}, weekly and by hand, with no top permissions, only {USAGE_GRANTS!r} on the job, no secret and only the inputs {USAGE_WITH!r}; "
        f"only {sorted(DEPLOY_FILES)} name the deploy runner label {DEPLOY_LABEL!r}, only {list(AUX_FILES)} use {AUX_RUNS_ON!r}, each of their jobs on its label alone and in the {DEPLOY_GROUP!r} queue, never for {sorted(DEPLOY_REFUSED_TRIGGERS)}, for a push only to main, with top permissions {{}} or contents: read, the deploy job holding exactly {DEPLOY_JOB_GRANTS['deploy-pilot.yml']!r}, "
        f"no other workflow could use a self-hosted label, and no workflow runs on pull_request_target"
    )


if __name__ == "__main__":
    main()
