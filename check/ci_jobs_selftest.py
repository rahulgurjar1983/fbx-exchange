import subprocess
import sys
import tempfile
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
CHECK = HERE / "ci_jobs.py"
ROOT = HERE.parent
PIN = "fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09"
RUST_TOOLCHAIN_PIN = "683b588c487a69d01f6c6ddf40f036ff682cc2c8"
CACHE_PIN = "55cc8345863c7cc4c66a329aec7e433d2d1c52a9"
RUST_CACHE_PIN = "d1527c8f67ef9af357290475d4af4b0fab8f12e0"
UPLOAD_PIN = "cf430e030ddbb5b0abf93d22962f4752f3646cd9"
DOWNLOAD_PIN = "9000827ccba6bdab643e8b6fd33ac0654aef8333"
AUX_FILES = "['fuzz-journal.yml']"
ALLS_GREEN = "re-actors/alls-green@b5b5b37504aa4183270bd3d855c52a67f212be35"
USAGE_SHA = "7dcaa0fec3cfc5cac39959067ebc71fe778e9e37"
USAGE_USES = f"gary-quinn/actions-usage@{USAGE_SHA}"

SHELL = "bash --noprofile --norc check/ci_step_shell.sh {0}"
HOSTED = "ubuntu-24.04"
AUX = "[self-hosted, fbx-aux]"
FLEET = "[self-hosted, dl380]"
LIGHT = "[self-hosted, fbx-light]"
NIGHT = "[self-hosted, dl380-night]"
DEPLOY_LABEL = "fbx-deploy"
HOSTED_TOOLS = "/home/runner/.cache/fbx-ci"
HOSTED_ENV = f"env:\n  FBX_CI_TOOLS: {HOSTED_TOOLS}\n  CARGO_HOME: /home/runner/.cargo\n"

GOOD = f"""
on: push
permissions: {{}}
defaults:
  run:
    shell: {SHELL}
{HOSTED_ENV}jobs:
  check:
    runs-on: {HOSTED}
    timeout-minutes: 60
    steps:
      - uses: actions/checkout@{PIN}
        with:
          persist-credentials: false
      - run: true
"""


def top_env(*lines):
    return GOOD.replace(HOSTED_ENV, HOSTED_ENV + "".join(f"  {line}\n" for line in lines))


def job_env(*lines):
    return GOOD.replace("    steps:\n", "    env:\n" + "".join(f"      {line}\n" for line in lines) + "    steps:\n")


def step_env(*lines):
    return GOOD + "      - run: true\n        env:\n" + "".join(f"          {line}\n" for line in lines)


PORTS = "    services:\n      postgres:\n        image: postgres:17.6@sha256:" + "b" * 64 + "\n        ports:\n          - {}\n    steps:\n"
OPTIONS = "    services:\n      postgres:\n        image: postgres:17.6@sha256:" + "b" * 64 + "\n        options: {}\n    steps:\n"
CONTAINER_OPTIONS = "    container:\n      image: alpine@sha256:" + "a" * 64 + "\n      options: {}\n    steps:\n"

PLANTS = {
    "a self-hosted fleet label": GOOD.replace(HOSTED, FLEET),
    "a self-hosted aux label": GOOD.replace(HOSTED, AUX),
    "a self-hosted label alone": GOOD.replace(HOSTED, "[self-hosted]"),
    "the latest hosted image": GOOD.replace(HOSTED, "ubuntu-latest"),
    "no runs-on": GOOD.replace(f"    runs-on: {HOSTED}\n", ""),
    "the deploy label on a hosted job": GOOD.replace(HOSTED, DEPLOY_LABEL),
    "the aux label named in a step": GOOD + "      - run: echo fbx-aux\n",
    "self-hosted named in a step": GOOD + "      - run: echo self-hosted\n",
    "a job calling a workflow from another repo": GOOD + "  outside:\n    uses: someone/else/.github/workflows/deploy.yml@" + PIN + "\n",
    "a job on a runner group": GOOD.replace(f"    runs-on: {HOSTED}\n", "    runs-on:\n      group: deployers\n"),
    "a job whose runs-on is an empty list": GOOD.replace(HOSTED, "[]"),
    "a job whose runs-on comes from an expression": GOOD.replace(HOSTED, "${{ vars.RUNNER }}"),
    "a job whose runs-on label list holds an expression": GOOD.replace(HOSTED, "[self-hosted, '${{ vars.RUNNER }}']"),
    "a hosted job that runs the fleet slot step": GOOD + "      - run: check/ci_slot.sh\n",
    "a hosted job with a named slot step": GOOD + "      - name: slot\n        run: check/ci_slot.sh\n",
    "a hosted job with a slot step after another step": GOOD + "      - run: true\n      - run: check/ci_slot.sh\n",
    "setup-python": GOOD + f"      - uses: actions/setup-python@{PIN}\n",
    "setup-go": GOOD + f"      - uses: actions/setup-go@{PIN}\n",
    "setup-python in other case": GOOD + f"      - uses: actions/Setup-Python@{PIN}\n",
    "actions/cache at the checkout commit": GOOD + f"      - uses: actions/cache@{PIN}\n",
    "actions/cache/restore": GOOD + f"      - uses: actions/cache/restore@{PIN}\n",
    "actions/cache/save at the checkout commit": GOOD + f"      - uses: actions/cache/save@{PIN}\n",
    "Swatinem/rust-cache at the checkout commit": GOOD + f"      - uses: Swatinem/rust-cache@{PIN}\n",
    "rust-cache in other case": GOOD + f"      - uses: swatinem/rust-cache@{PIN}\n",
    "a rust-cache step that saves on every ref": GOOD + f"      - uses: Swatinem/rust-cache@{RUST_CACHE_PIN}\n        with:\n          key: x\n",
    "a rust-cache step that saves on pull requests too": GOOD + f"      - uses: Swatinem/rust-cache@{RUST_CACHE_PIN}\n        with:\n          key: x\n          save-if: true\n",
    "another cache action": GOOD + f"      - uses: mozilla-actions/sccache-action@{PIN}\n",
    "taiki-e/install-action, which downloads the cargo tools on every run": GOOD + f"      - uses: taiki-e/install-action@{PIN}\n",
    "taiki-e/install-action in other case": GOOD + f"      - uses: Taiki-E/Install-Action@{PIN}\n",
    "an action pinned to a tag": GOOD.replace(f"actions/checkout@{PIN}", "actions/checkout@v6"),
    "an action with no pinned ref": GOOD + "      - uses: someone/action\n",
    "an action outside the allow-list": GOOD + f"      - uses: someone/action@{PIN}\n",
    "a checkout at another commit": GOOD.replace(f"actions/checkout@{PIN}", "actions/checkout@" + "a" * 40),
    "an alls-green at another commit": GOOD + "      - uses: re-actors/alls-green@" + "a" * 40 + "\n",
    "the usage action in another workflow": GOOD + f"      - uses: {USAGE_USES}\n",
    "a docker image by tag": GOOD + "      - uses: docker://alpine:3.20\n",
    "a service image by tag": GOOD.replace("    steps:\n", "    services:\n      postgres:\n        image: postgres:17.6\n    steps:\n"),
    "a service with no image": GOOD.replace("    steps:\n", "    services:\n      postgres:\n        env: {}\n    steps:\n"),
    "a job container by tag": GOOD.replace("    steps:\n", "    container: alpine:3.20\n    steps:\n"),
    "a job container mapping by tag": GOOD.replace("    steps:\n", "    container:\n      image: alpine:3.20\n    steps:\n"),
    "no step shell for the workflow": GOOD.replace(f"defaults:\n  run:\n    shell: {SHELL}\n", ""),
    "another step shell for the workflow": GOOD.replace(SHELL, "bash -e {0}"),
    "a step with its own shell": GOOD + "      - run: true\n        shell: bash\n",
    "a step with a working directory": GOOD + "      - run: true\n        working-directory: crates\n",
    "a workflow default working directory": GOOD.replace(f"    shell: {SHELL}\n", f"    shell: {SHELL}\n    working-directory: crates\n"),
    "a job-level step shell that differs": GOOD.replace("    steps:\n", "    defaults:\n      run:\n        shell: bash -e {0}\n    steps:\n"),
    "a job-level working directory": GOOD.replace("    steps:\n", "    defaults:\n      run:\n        working-directory: crates\n    steps:\n"),
    "a job with no time limit": GOOD.replace("    timeout-minutes: 60\n", ""),
    "a job with a time limit of zero": GOOD.replace("timeout-minutes: 60", "timeout-minutes: 0"),
    "a job with a time limit from an expression": GOOD.replace("timeout-minutes: 60", "timeout-minutes: ${{ 60 }}"),
    "a hosted job over six hours": GOOD.replace("timeout-minutes: 60", "timeout-minutes: 361"),
    "a job that may fail": GOOD.replace("    timeout-minutes: 60\n", "    timeout-minutes: 60\n    continue-on-error: true\n"),
    "a step that may fail": GOOD + "      - run: true\n        continue-on-error: true\n",
    "FBX_CI_DOCKER_SETTLE_S in the workflow env": top_env("FBX_CI_DOCKER_SETTLE_S: '3000'"),
    "FBX_CI_DOCKER_SETTLE_S in a job env": job_env("FBX_CI_DOCKER_SETTLE_S: '3000'"),
    "FBX_CI_DOCKER_SETTLE_S in a step env": step_env("FBX_CI_DOCKER_SETTLE_S: '3000'"),
    "RUSTUP_HOME in a job env": job_env("RUSTUP_HOME: /srv/rustup"),
    "RUSTUP_HOME in a step env": step_env("RUSTUP_HOME: /srv/rustup"),
    "FBX_CI_TOOLS in a job env": job_env("FBX_CI_TOOLS: /srv/tools"),
    "CARGO_HOME in a job env": job_env("CARGO_HOME: /srv/cargo"),
    "FBX_CI_MINIO_DATA in a step env": step_env("FBX_CI_MINIO_DATA: /srv/minio"),
    "the box-wide tool home read in a run step": GOOD + "      - run: ls ~/.cache/fbx-ci/downloads\n",
    "a second slot's tool home read in a run step": GOOD + "      - run: ls ~/.cache/fbx-ci-r2/downloads\n",
    "the box-wide Cargo home set in a run step": GOOD + '      - run: echo "CARGO_HOME=$HOME/.cache/fbx-ci/cargo" >> "$GITHUB_ENV"\n',
    "an agent slot's Cargo home in a job env": job_env("RUSTC_WRAPPER: /home/rahul/.cache/fbx-ci-a1/cargo/bin/sccache"),
    "FBX_CI_TOOLS in the workflow env at another path": GOOD.replace(f"FBX_CI_TOOLS: {HOSTED_TOOLS}", "FBX_CI_TOOLS: /srv/tools"),
    "CARGO_HOME in the workflow env at another path": GOOD.replace("CARGO_HOME: /home/runner/.cargo", "CARGO_HOME: /srv/cargo"),
    "a tool step with no hosted tool home": GOOD.replace(f"  FBX_CI_TOOLS: {HOSTED_TOOLS}\n", "") + "      - run: check/ci_tools.sh\n",
    "a cargo tool step with no hosted Cargo home": GOOD.replace("  CARGO_HOME: /home/runner/.cargo\n", "") + "      - run: check/ci_cargo_tools.sh check/ci_cargo_tools.pins cargo-audit@0.22.2\n",
    "a literal /dev/shm path in a run step": GOOD + "      - run: mkdir -p /dev/shm/minio-data\n",
    "a literal /dev/shm path in a step env": step_env("FBX_MINIO: /dev/shm/minio-data"),
    "a fixed MinIO port in a run step": GOOD + '      - run: minio server "$d" --address 127.0.0.1:9100\n',
    "a fixed port on localhost in a run step": GOOD + "      - run: curl -sf http://localhost:9100/minio/health/live\n",
    "a fixed port in a job env": job_env("FBX_TEST_S3_ENDPOINT: http://127.0.0.1:9100"),
    "a fixed database port in the workflow env": top_env("FBX_TEST_DATABASE_URL: postgres://postgres:fbxtest@127.0.0.1:55432/postgres"),
    "a service on a fixed host port and address": GOOD.replace("    steps:\n", PORTS.format("127.0.0.1:55432:5432")),
    "a service on a fixed host port": GOOD.replace("    steps:\n", PORTS.format("55432:5432")),
    "a service on a fixed host port as a number pair": GOOD.replace("    steps:\n", PORTS.format("5432:5432")),
    "a service on a fixed host port of a bracketed IPv6 address": GOOD.replace("    steps:\n", PORTS.format('"[::1]:55432:5432"')),
    "a service on a fixed host port written as a base-60 number": GOOD.replace("    steps:\n", PORTS.format("2222:22")),
    "a service on a fixed host port range": GOOD.replace("    steps:\n", PORTS.format('"55432-55433:5432"')),
    "a service port in long syntax with a published port": GOOD.replace("    steps:\n", PORTS.format("{target: 5432, published: 55432}")),
    "a service port that does not parse": GOOD.replace("    steps:\n", PORTS.format("postgres")),
    "a service on the host network": GOOD.replace("    steps:\n", OPTIONS.format("--network host")),
    "a service on the host network written with =": GOOD.replace("    steps:\n", OPTIONS.format("--net=host")),
    "a service publishing a fixed port with --publish in options": GOOD.replace("    steps:\n", OPTIONS.format("--publish 55432:5432")),
    "a service publishing a fixed port with -p in options": GOOD.replace("    steps:\n", OPTIONS.format("--health-cmd pg_isready -p 127.0.0.1:55432:5432")),
    "a job container on a fixed host port": GOOD.replace("    steps:\n", "    container:\n      image: alpine@sha256:" + "a" * 64 + "\n      ports:\n        - 8080:80\n    steps:\n"),
    "a job container publishing a fixed port in options": GOOD.replace("    steps:\n", CONTAINER_OPTIONS.format("--publish 8080:80")),
    "no jobs": "on: push\n",
    "the cache restore action at the cache action's sha, which no workflow here needs": GOOD
    + f"      - uses: actions/cache/restore@{CACHE_PIN}\n        with:\n          path: /home/runner/work/_temp/corpus\n          key: x\n",
    "the cache save action at the cache action's sha, which no workflow here needs": GOOD
    + f"      - uses: actions/cache/save@{CACHE_PIN}\n        with:\n          path: /home/runner/work/_temp/corpus\n          key: x\n",
    "the artifact download action, which no workflow here needs": GOOD
    + f"      - uses: actions/download-artifact@{DOWNLOAD_PIN}\n        with:\n          name: x\n          path: /home/runner/work/_temp/corpus\n",
    "the artifact upload action, which no workflow here needs": GOOD
    + f"      - uses: actions/upload-artifact@{UPLOAD_PIN}\n        with:\n          name: x\n          path: /home/runner/work/_temp/corpus\n",
}

GOOD_VARIANTS = {
    "a hosted job at the six hour limit": GOOD.replace("timeout-minutes: 60", "timeout-minutes: 360"),
    "the allow-listed cache actions at their shas": GOOD
    + f"      - uses: actions/cache@{CACHE_PIN}\n        with:\n          path: /home/runner/.cache/fbx-ci/downloads\n          key: x\n"
    + f"      - uses: Swatinem/rust-cache@{RUST_CACHE_PIN}\n        with:\n          key: x\n          save-if: ${{{{ github.ref == 'refs/heads/main' }}}}\n",
    "the hosted rustup home named at the top": GOOD.replace(HOSTED_ENV, HOSTED_ENV + "  RUSTUP_HOME: /home/runner/.rustup\n"),
    "a step reading the tool home from its variable": GOOD + '      - run: ls "$FBX_CI_TOOLS"\n',
    "a MinIO asked for port 0": GOOD + '      - run: minio server "$d" --address 127.0.0.1:0\n',
    "a service with a dynamic host port": GOOD.replace("    steps:\n", PORTS.format('"5432"')),
    "a service with a dynamic host port on an address": GOOD.replace("    steps:\n", PORTS.format('"127.0.0.1::5432"')),
    "a service with a dynamic host port on an IPv6 address": GOOD.replace("    steps:\n", PORTS.format('"[::1]::5432/tcp"')),
    "a service with a container port as a number": GOOD.replace("    steps:\n", PORTS.format("5432")),
    "a service with options that publish nothing": GOOD.replace("    steps:\n", OPTIONS.format("--health-cmd pg_isready --health-retries 30 --shm-size 256m")),
    "a docker action pinned by digest": GOOD + "      - uses: docker://alpine@sha256:" + "a" * 64 + "\n",
}

SCHEDULED = f"""
on:
  schedule:
    - cron: "17 3 * * *"
  workflow_dispatch:
permissions:
  contents: read
concurrency:
  group: daily-audit
  cancel-in-progress: false
defaults:
  run:
    shell: {SHELL}
{HOSTED_ENV}jobs:
  scan:
    runs-on: {HOSTED}
    timeout-minutes: 30
    steps:
      - uses: actions/checkout@{PIN}
      - run: true
  file:
    runs-on: {HOSTED}
    timeout-minutes: 10
    permissions:
      contents: read
      issues: write
    steps:
      - uses: actions/checkout@{PIN}
      - run: python3 -I check/daily_audit.py file
"""

DISPATCH_ONLY = SCHEDULED.replace('  schedule:\n    - cron: "17 3 * * *"\n', "")

SCHEDULED_PLANTS = {
    "a scheduled workflow that also runs on push": SCHEDULED.replace("  workflow_dispatch:\n", "  workflow_dispatch:\n  push:\n"),
    "a scheduled workflow on a self-hosted label": SCHEDULED.replace(HOSTED, "[self-hosted, fbx-heavy]", 1),
    "a scheduled filing job on a self-hosted label": SCHEDULED.replace(f"  file:\n    runs-on: {HOSTED}\n", f"  file:\n    runs-on: {NIGHT}\n"),
    "a scheduled job that runs the fleet slot step": SCHEDULED + "      - run: check/ci_slot.sh\n",
    "a scheduled workflow with no concurrency group": SCHEDULED.replace("concurrency:\n  group: daily-audit\n  cancel-in-progress: false\n", ""),
    "a scheduled job with no timeout": SCHEDULED.replace("    timeout-minutes: 30\n", ""),
    "a scheduled job with a timeout of zero": SCHEDULED.replace("timeout-minutes: 30", "timeout-minutes: 0"),
    "a scheduled workflow with no top permissions": SCHEDULED.replace("permissions:\n  contents: read\nconcurrency", "concurrency"),
    "a scheduled workflow with write at the top": SCHEDULED.replace("permissions:\n  contents: read\nconcurrency", "permissions:\n  contents: read\n  issues: write\nconcurrency"),
    "a scheduled job asking for contents: write": SCHEDULED.replace("      contents: read\n      issues: write\n", "      contents: write\n      issues: write\n"),
    "a scheduled job asking for pull requests": SCHEDULED.replace("      issues: write\n", "      issues: write\n      pull-requests: write\n"),
    "a scheduled job with write-all": SCHEDULED.replace("    permissions:\n      contents: read\n      issues: write\n", "    permissions: write-all\n"),
    "a schedule entry with a time zone": SCHEDULED.replace('    - cron: "17 3 * * *"\n', '    - cron: "17 3 * * *"\n      timezone: Asia/Kolkata\n'),
    "a schedule with no entries": SCHEDULED.replace('  schedule:\n    - cron: "17 3 * * *"\n', "  schedule: []\n"),
    "two filing jobs, each running only the filing line": SCHEDULED + SCHEDULED[SCHEDULED.index("  file:\n"):].replace("  file:\n", "  file-again:\n", 1),
    "two jobs with issues: write": SCHEDULED.replace("    timeout-minutes: 30\n", "    timeout-minutes: 30\n    permissions:\n      issues: write\n"),
    "the writer job also runs the clean-up": SCHEDULED + "      - run: check/ci_cleanup.sh\n",
    "the writer job runs more than the filing line": SCHEDULED.replace("      - run: python3 -I check/daily_audit.py file\n", "      - run: python3 -I check/daily_audit.py file && cargo test\n"),
    "the writer job uses another action": SCHEDULED + f"      - uses: taiki-e/install-action@{PIN}\n",
    "the writer job checks out an action by tag": SCHEDULED.replace("    steps:\n      - uses: actions/checkout@" + PIN + "\n      - run: python3", "    steps:\n      - uses: actions/checkout@v6\n      - run: python3"),
    "the writer job in a container": SCHEDULED.replace("    timeout-minutes: 10\n", "    timeout-minutes: 10\n    container: alpine@sha256:" + "a" * 64 + "\n"),
    "the writer job with a service": SCHEDULED.replace("    timeout-minutes: 10\n", "    timeout-minutes: 10\n    services:\n      db:\n        image: postgres@sha256:" + "b" * 64 + "\n"),
    "a dispatch-only workflow with no concurrency group": DISPATCH_ONLY.replace("concurrency:\n  group: daily-audit\n  cancel-in-progress: false\n", ""),
    "a dispatch-only workflow with write at the top": DISPATCH_ONLY.replace("permissions:\n  contents: read\nconcurrency", "permissions:\n  contents: read\n  issues: write\nconcurrency"),
    "a dispatch-only workflow on a self-hosted label": DISPATCH_ONLY.replace(HOSTED, "[self-hosted, fbx-light]", 1),
    "the writer job runs the fuzz smoke": SCHEDULED.replace("      - run: python3 -I check/daily_audit.py file\n", "      - run: python3 -I check/fuzz_journal.py smoke\n"),
    "the writer job runs the fuzz run": SCHEDULED.replace("      - run: python3 -I check/daily_audit.py file\n", "      - run: python3 -I check/fuzz_journal.py run out.json\n"),
}

SCHEDULED_READS_DEPLOYMENTS = SCHEDULED.replace("    timeout-minutes: 30\n", "    timeout-minutes: 30\n    permissions:\n      contents: read\n      deployments: read\n")
SCHEDULED_PLANTS["a scheduled job asking for deployments: write"] = SCHEDULED_READS_DEPLOYMENTS.replace("deployments: read", "deployments: write")
SCHEDULED_READS_ACTIONS = SCHEDULED.replace("    timeout-minutes: 30\n", "    timeout-minutes: 30\n    permissions:\n      actions: read\n      contents: read\n")
SCHEDULED_PLANTS["a scheduled job asking for actions: write"] = SCHEDULED_READS_ACTIONS.replace("actions: read", "actions: write")
SCHEDULED_PLANTS["a scheduled job asking for actions: read, which no workflow here needs"] = SCHEDULED_READS_ACTIONS
SCHEDULED_PLANTS["a scheduled filing job asking for actions: read as well"] = SCHEDULED.replace("      contents: read\n      issues: write\n", "      actions: read\n      contents: read\n      issues: write\n")
FUZZ_FILING = SCHEDULED.replace("      - run: python3 -I check/daily_audit.py file\n", "      - run: python3 -I check/fuzz_journal.py file\n")
FUZZ_AUX = (FUZZ_FILING.replace(HOSTED_ENV, "env:\n  FUZZ_NIGHTLY: nightly-2026-08-04\n")
            .replace(f"runs-on: {HOSTED}", f"runs-on: {AUX}")
            .replace(f"      - uses: actions/checkout@{PIN}\n      - run: true\n", f"      - uses: actions/checkout@{PIN}\n      - run: check/ci_slot.sh\n      - run: true\n"))

GATE_JOBS = "${{ toJSON(needs) }}"
GATE_SKIPS = "${{ join(fromJSON(needs.changes.outputs.skip || '[]'), ',') }}"
GATE_NEEDS = "needs: [changes, docs, check, deploy-records]"


def decided_if(job):
    return "${{ !contains(fromJSON(needs.changes.outputs.skip || '[]'), '" + job + "') }}"


DECIDE = 'check/ci_changes.sh "$GITHUB_EVENT_NAME" "$BASE" "$HEAD"'
DECIDE_STEP = "      - name: decide\n        id: decide\n        env:\n          BASE: ${{ github.event.pull_request.base.sha }}\n          HEAD: ${{ github.event.pull_request.head.sha }}\n        run: " + DECIDE + "\n"
LINK = "      - name: python for alls-green\n        run: |\n          mkdir -p \"$RUNNER_TEMP/python-link\"\n          ln -sf /usr/bin/python3 \"$RUNNER_TEMP/python-link/python\"\n          echo \"$RUNNER_TEMP/python-link\" >> \"$GITHUB_PATH\"\n"
CHECKOUT_GATE = f"      - uses: actions/checkout@{PIN}\n        with:\n          persist-credentials: false\n"
CHECKOUT_CHANGES = f"      - uses: actions/checkout@{PIN}\n        with:\n          fetch-depth: 0\n          persist-credentials: false\n"

GATED = f"""
on:
  pull_request:
  push:
    branches: [main]
  schedule:
    - cron: "17 23 * * *"
  workflow_dispatch:
permissions:
  contents: read
concurrency:
  group: ci-${{{{ github.event_name }}}}-${{{{ github.ref }}}}
  cancel-in-progress: ${{{{ github.event_name == 'pull_request' || github.event_name == 'push' }}}}
defaults:
  run:
    shell: {SHELL}
{HOSTED_ENV}jobs:
  changes:
    runs-on: {HOSTED}
    timeout-minutes: 10
    outputs:
      skip: ${{{{ steps.decide.outputs.skip }}}}
    steps:
{CHECKOUT_CHANGES}{DECIDE_STEP}  docs:
    runs-on: {HOSTED}
    timeout-minutes: 15
    steps:
{CHECKOUT_GATE}      - run: python3 check/repodocs.py check
  deploy-records:
    needs: changes
    if: {decided_if("deploy-records")}
    runs-on: {HOSTED}
    timeout-minutes: 50
    env:
      CARGO_BUILD_JOBS: "2"
    steps:
{CHECKOUT_GATE}      - run: check/pilot_deploy.sh
  ci-gate:
    {GATE_NEEDS}
    if: always()
    runs-on: {HOSTED}
    timeout-minutes: 5
    steps:
{CHECKOUT_GATE}{LINK}      - uses: {ALLS_GREEN}
        with:
          jobs: {GATE_JOBS}
          allowed-skips: {GATE_SKIPS}
  check:
    needs: changes
    if: {decided_if("check")}
    runs-on: {HOSTED}
    timeout-minutes: 45
    strategy:
      matrix:
        crate: [fbx-api]
    env:
      CARGO_BUILD_JOBS: "6"
    steps:
      - if: ${{{{ matrix.crate == 'fbx-api' }}}}
        run: python3 -I check/read_journal_routes.py
{CHECKOUT_GATE}      - run: true
"""

CHECK_IF = f"    needs: changes\n    if: {decided_if('check')}\n"
RECORDS_IF = f"    if: {decided_if('deploy-records')}\n"

GATED_PLANTS = {
    "ci-gate without a job it must wait for": GATED.replace(GATE_NEEDS, "needs: [changes, docs, deploy-records]"),
    "ci-gate without docs": GATED.replace(GATE_NEEDS, "needs: [changes, check, deploy-records]"),
    "ci-gate waiting on a job that does not exist": GATED.replace(GATE_NEEDS, "needs: [changes, docs, check, deploy-records, smoke]"),
    "ci-gate without if: always()": GATED.replace("    if: always()\n", ""),
    "ci-gate with if: success()": GATED.replace("if: always()", "if: success()"),
    "ci-gate with if: !cancelled()": GATED.replace("if: always()", "if: ${{ !cancelled() }}"),
    "ci-gate with a static allowed-skips": GATED.replace(GATE_SKIPS, "deploy-records"),
    "ci-gate allowing check to be skipped on every event": GATED.replace(GATE_SKIPS, "${{ join(fromJSON(needs.changes.outputs.skip || '[]'), ',') }},check"),
    "ci-gate allowing every job to be skipped when the decision is missing": GATED.replace(GATE_SKIPS, "${{ join(fromJSON(needs.changes.outputs.skip || '[\"check\",\"deploy-records\"]'), ',') }}"),
    "ci-gate allowing failures": GATED.replace(f"          allowed-skips: {GATE_SKIPS}\n", f"          allowed-skips: {GATE_SKIPS}\n          allowed-failures: check\n"),
    "ci-gate on alls-green by tag": GATED.replace(ALLS_GREEN, "re-actors/alls-green@v1.3.0"),
    "ci-gate on alls-green at another commit": GATED.replace(ALLS_GREEN, "re-actors/alls-green@" + "a" * 40),
    "ci-gate on another action": GATED.replace(ALLS_GREEN, "someone/all-green@b5b5b37504aa4183270bd3d855c52a67f212be35"),
    "ci-gate with jobs from a subset": GATED.replace(GATE_JOBS, "${{ toJSON(needs.check) }}"),
    "ci-gate with an extra step": GATED.replace("      - uses: " + ALLS_GREEN, "      - run: exit 0\n      - uses: " + ALLS_GREEN),
    "ci-gate without its checkout, so the step shell is missing": GATED.replace(CHECKOUT_GATE + LINK, LINK),
    "ci-gate without its python link": GATED.replace(LINK, ""),
    "ci-gate with its python link before its checkout": GATED.replace(CHECKOUT_GATE + LINK, LINK + CHECKOUT_GATE),
    "ci-gate with a run step in place of the python link": GATED.replace(LINK, "      - run: true\n"),
    "ci-gate with an extra slot step": GATED.replace(LINK, LINK + "      - run: check/ci_slot.sh\n"),
    "ci-gate with no gate step": GATED.replace(f"      - uses: {ALLS_GREEN}\n        with:\n          jobs: {GATE_JOBS}\n          allowed-skips: {GATE_SKIPS}\n", ""),
    "ci-gate whose alls-green step may fail": GATED.replace("      - uses: " + ALLS_GREEN, "      - continue-on-error: true\n        uses: " + ALLS_GREEN),
    "check with a push-only if": GATED.replace(CHECK_IF, "    needs: changes\n    if: github.event_name == 'push'\n"),
    "check with no if": GATED.replace(CHECK_IF, "    needs: changes\n"),
    "check with if: always(), so a failed decision still runs it and a skip is not the decision's": GATED.replace(CHECK_IF, "    needs: changes\n    if: always()\n"),
    "check skipped by another job's decision": GATED.replace(CHECK_IF, f"    needs: changes\n    if: {decided_if('deploy-records')}\n"),
    "check skipped on a missing decision": GATED.replace(CHECK_IF, "    needs: changes\n    if: ${{ contains(needs.changes.outputs.skip, 'run-check') }}\n"),
    "check without needs changes": GATED.replace(CHECK_IF, f"    if: {decided_if('check')}\n"),
    "deploy-records with if: always()": GATED.replace(RECORDS_IF, "    if: always()\n"),
    "deploy-records with no if": GATED.replace(RECORDS_IF, ""),
    "deploy-records without needs changes": GATED.replace("    needs: changes\n" + RECORDS_IF, RECORDS_IF),
    "docs skipped by the decision": GATED.replace("  docs:\n    runs-on:", f"  docs:\n    needs: changes\n    if: {decided_if('docs')}\n    runs-on:"),
    "docs waiting on the decision": GATED.replace("  docs:\n    runs-on:", "  docs:\n    needs: changes\n    runs-on:"),
    "no docs job": GATED.replace("  docs:\n", "  docs-renamed:\n").replace(GATE_NEEDS, "needs: [changes, docs-renamed, check, deploy-records]"),
    "a job that may fail": GATED.replace("  check:\n    needs:", "  check:\n    continue-on-error: true\n    needs:"),
    "a step that may fail": GATED.replace("      - run: true\n", "      - run: true\n        continue-on-error: true\n"),
    "changes with a shallow checkout": GATED.replace("          fetch-depth: 0\n", "          fetch-depth: 1\n"),
    "changes with no fetch depth": GATED.replace("          fetch-depth: 0\n", ""),
    "changes keeping the token in git": GATED.replace("          fetch-depth: 0\n          persist-credentials: false\n", "          fetch-depth: 0\n"),
    "changes running another command": GATED.replace("run: " + DECIDE, 'run: echo \'skip=["check","deploy-records"]\' >> "$GITHUB_OUTPUT"'),
    "changes answering after its decision": GATED.replace("run: " + DECIDE, "run: " + DECIDE + ' || echo \'skip=["check"]\' >> "$GITHUB_OUTPUT"'),
    "changes comparing with the last push": GATED.replace("github.event.pull_request.base.sha", "github.event.before"),
    "changes with no decision": GATED.replace(DECIDE_STEP, ""),
    "changes with its checkout after its decision": GATED.replace(CHECKOUT_CHANGES + DECIDE_STEP, DECIDE_STEP + CHECKOUT_CHANGES),
    "changes with an extra step": GATED.replace(DECIDE_STEP, "      - run: exit 0\n" + DECIDE_STEP),
    "changes with an if": GATED.replace("  changes:\n    runs-on:", "  changes:\n    if: github.event_name == 'pull_request'\n    runs-on:"),
    "changes with its output from another step": GATED.replace("steps.decide.outputs.skip", "steps.other.outputs.skip"),
    "changes with the old deploy output": GATED.replace("      skip: ${{ steps.decide.outputs.skip }}\n", "      deploy: ${{ steps.decide.outputs.deploy }}\n"),
    "no changes job": GATED.replace("  changes:\n", "  changes-renamed:\n"),
    "a gated workflow job with no time limit": GATED.replace("    timeout-minutes: 50\n", ""),
    "a gated workflow job asking for permissions": GATED.replace("    timeout-minutes: 45\n", "    timeout-minutes: 45\n    permissions:\n      contents: read\n"),
    "a gated scheduled workflow with no concurrency group": GATED.replace("concurrency:\n  group: ci-${{ github.event_name }}-${{ github.ref }}\n", "concurrency:\n"),
    "a gated scheduled workflow with write at the top": GATED.replace("permissions:\n  contents: read\nconcurrency", "permissions:\n  contents: write\nconcurrency"),
    "a gated scheduled workflow with a schedule entry in a time zone": GATED.replace('    - cron: "17 23 * * *"\n', '    - cron: "17 23 * * *"\n      timezone: Asia/Kolkata\n'),
    "a gated job on the self-hosted fleet label": GATED.replace(f"    if: {decided_if('check')}\n    runs-on: {HOSTED}", f"    if: {decided_if('check')}\n    runs-on: {FLEET}"),
    "a gated docs job on the self-hosted aux label": GATED.replace(f"  docs:\n    runs-on: {HOSTED}", f"  docs:\n    runs-on: {AUX}"),
    "a gated gate job on ubuntu-latest": GATED.replace(f"    if: always()\n    runs-on: {HOSTED}", "    if: always()\n    runs-on: ubuntu-latest"),
    "a gated deploy job on the deploy label": GATED.replace(f"    if: {decided_if('deploy-records')}\n    runs-on: {HOSTED}", f"    if: {decided_if('deploy-records')}\n    runs-on: {DEPLOY_LABEL}"),
    "a gated job running the fleet slot step": GATED.replace("      - run: true\n", "      - run: check/ci_slot.sh\n"),
}

DOCS_STEPS = "      - run: python3 check/repodocs.py check\n"
TABLE = """[classes]
docs = []
rust = ["check"]
core = ["check"]
deploy = ["deploy-records"]
main = ["check"]
full = ["check", "deploy-records"]

[paths]
"specs" = "docs"
"README.md" = "docs"
"crates" = "core"
"crates/fbx-api/migrations" = "full"
"crates/fbx-io/migrations" = "full"
"crates/fbx-budget/src/lib.rs" = "full"
"crates/fbx-api/src/internal_tls.rs" = "full"
"crates/fbx-api/src/retention.rs" = "full"
"deploy/aws" = "deploy"
"""
DEPLOYMENTS_READ = "    timeout-minutes: 50\n    permissions:\n      contents: read\n      deployments: read\n"
TABLE_HELD = TABLE.replace('deploy = ["deploy-records"]', "deploy = []").replace("main = [", 'scheduled = ["deploy-records"]\nmain = [').replace('full = ["check", "deploy-records"]', 'full = ["check"]')
TABLE_DEEP = TABLE.replace('full = ["check", "deploy-records"]', 'deep = ["deploy-records"]\nfull = ["check"]')
GATED_HELD = GATED.replace("    timeout-minutes: 50\n", DEPLOYMENTS_READ)
GATED_HELD_PLANTS = {
    "a gated job outside the scheduled class reading deployments": (GATED_HELD, TABLE),
    "a scheduled-class gated job asking for deployments: write": (GATED_HELD.replace("deployments: read", "deployments: write"), TABLE_HELD),
    "a scheduled-class gated job asking for issues: write as well": (GATED_HELD.replace("deployments: read\n", "deployments: read\n      issues: write\n"), TABLE_HELD),
    "a gated job in the always set reading deployments": (GATED_HELD.replace(DEPLOYMENTS_READ, "    timeout-minutes: 50\n").replace(
        "    timeout-minutes: 10\n    outputs:", "    timeout-minutes: 10\n    permissions:\n      contents: read\n      deployments: read\n    outputs:"), TABLE_HELD),
}

TABLE_PLANTS = {
    "an empty class table": "",
    "a class table with no paths": TABLE[:TABLE.index("[paths]")],
    "a class table with no full class": TABLE.replace('full = ["check", "deploy-records"]\n', ""),
    "a class table with no main class": TABLE.replace('main = ["check"]\n', ""),
    "a class table whose main class runs nothing": TABLE.replace('main = ["check"]', "main = []"),
    "a full class missing a decided job": TABLE.replace('full = ["check", "deploy-records"]', 'full = ["check"]').replace('deploy = ["deploy-records"]', "deploy = []"),
    "a class naming a job the workflow does not have": TABLE.replace('deploy = ["deploy-records"]', 'deploy = ["deploy-records", "deploy-all"]').replace('full = ["check", "deploy-records"]', 'full = ["check", "deploy-records", "deploy-all"]'),
    "a full class not running a job another class runs": TABLE.replace('deploy = ["deploy-records"]', 'deploy = ["deploy-records", "fuzz-smoke"]'),
    "a scheduled-only job that a path class also runs, so a pull request would run it": TABLE.replace("main = [", 'scheduled = ["deploy-records"]\nmain = ['),
    "a job both full and deep": TABLE_DEEP.replace('full = ["check"]', 'full = ["check", "deploy-records"]'),
    "a job in neither full nor deep, so no push and no nightly run is said to start it": TABLE_DEEP.replace('deep = ["deploy-records"]\n', ""),
    "a deep job the workflow does not have": TABLE_DEEP.replace('deep = ["deploy-records"]', 'deep = ["deploy-records", "deploy-all"]'),
    "a path naming a class that does not exist": TABLE + '"fuzz" = "fuzzing"\n',
    "a glob in a path": TABLE + '"specs/*.md" = "docs"\n',
    "pathspec magic in a path": TABLE + '":(glob)specs" = "docs"\n',
    "a path leaving the tree": TABLE + '"../outside" = "docs"\n',
    "an absolute path": TABLE + '"/etc" = "docs"\n',
    "a path with a trailing slash": TABLE + '"docs/" = "docs"\n',
    "the workflow in a lower class": TABLE + '".github" = "docs"\n',
    "a workflow file in a lower class": TABLE + '".github/workflows/ci.yml" = "rust"\n',
    "the decision script in a lower class": TABLE + '"check/ci_changes.sh" = "docs"\n',
    "the class table itself in a lower class": TABLE + '"check/ci_classes.toml" = "docs"\n',
    "every check script in a lower class": TABLE + '"check" = "rust"\n',
    "Cargo.lock in a lower class, so cargo audit and deny would not run": TABLE + '"Cargo.lock" = "rust"\n',
    "a migration in a lower class": TABLE.replace('"crates/fbx-io/migrations" = "full"\n', '"crates/fbx-io/migrations" = "rust"\n'),
    "an fbx-api migration in a lower class": TABLE.replace('"crates/fbx-api/migrations" = "full"\n', ""),
    "a migration under a crate in the crate class": TABLE.replace('"crates/fbx-io/migrations" = "full"\n', ""),
    "fbx-budget's timings, which the deploy suites read, in the crate class": TABLE.replace('"crates/fbx-budget/src/lib.rs" = "full"\n', ""),
    "fbx-core in a class without the crate jobs": TABLE + '"crates/fbx-core" = "docs"\n',
    "fbx-journal's record formats in a class without the crate jobs": TABLE + '"crates/fbx-journal/src" = "docs"\n',
    "fbx-server's ledgers in a class without the crate jobs": TABLE + '"crates/fbx-server" = "deploy"\n',
    "fbx-io's archive in a class without the crate jobs": TABLE + '"crates/fbx-io/src" = "docs"\n',
    "fbx-api in a class without the crate jobs": TABLE + '"crates/fbx-api" = "deploy"\n',
    "fbx-api's custody lease in a class without the crate jobs": TABLE + '"crates/fbx-api/src/service.rs" = "docs"\n',
    "fbx-api's deposit and withdrawal routes in a class without the crate jobs": TABLE + '"crates/fbx-api/src/http.rs" = "deploy"\n',
    "the custody link in a lower class": TABLE.replace('"crates/fbx-api/src/internal_tls.rs" = "full"\n', ""),
    "a new crate in a class without the crate jobs": TABLE.replace('"crates" = "core"', '"crates" = "deploy"'),
    "the crate class without the crate jobs": TABLE.replace('core = ["check"]', "core = []"),
    "an unknown top-level path in a lower class": TABLE + '"new-top-level" = "docs"\n',
    "a class table that does not parse": TABLE + "[paths\n",
}

CRATE_JOBS = ["check", "docker-smoke", "page-walk", "fuzz-smoke"]
REAL_WORKFLOW = (ROOT / ".github" / "workflows" / "ci.yml").read_text()
REAL_TABLE = (HERE / "ci_classes.toml").read_text()


def without_crate_job(job):
    lines = REAL_TABLE.splitlines(keepends=True)
    out = []
    for line in lines:
        if line.startswith("core = ["):
            line = line.replace(f'"{job}", ', "").replace(f', "{job}"', "")
        out.append(line)
    return "".join(out)


CRATE_PLANTS = {f"the crate class without {job}, which a class A crate path needs": without_crate_job(job) for job in CRATE_JOBS}
CRATE_PLANTS["fbx-api, its custody lease among it, in the Rust class"] = REAL_TABLE + '"crates/fbx-api" = "rust"\n'

HOSTED_NAME = "hosted-suite"
HOSTED_ON = 'on:\n  push:\n    branches: ["gha/**"]\n'
HOSTED_WORKFLOW = f"""{HOSTED_ON}permissions:
  contents: read
concurrency:
  group: hosted-suite-${{{{ github.ref }}}}
  cancel-in-progress: true
defaults:
  run:
    shell: {SHELL}
env:
  FBX_CI_TOOLS: {HOSTED_TOOLS}
jobs:
  hosted-test:
    runs-on: {HOSTED}
    timeout-minutes: 90
    steps:
      - uses: actions/checkout@{PIN}
      - uses: actions/cache@{CACHE_PIN}
        with:
          path: /home/runner/.cache/fbx-ci/downloads
          key: x
      - run: check/ci_tools.sh
      - uses: Swatinem/rust-cache@{RUST_CACHE_PIN}
      - run: cargo +1.96.0 test -p fbx-io --locked
"""
ONLY_GHA = "may run only on push to branches ['gha/**']"
HOSTED_RUNNER = "not 'ubuntu-24.04'"

HOSTED_PLANTS = {
    "a hosted workflow that also runs on pull requests": (HOSTED_WORKFLOW.replace(HOSTED_ON, HOSTED_ON + "  pull_request:\n"), ONLY_GHA),
    "a hosted workflow that runs on pull_request_target": (HOSTED_WORKFLOW.replace(HOSTED_ON, HOSTED_ON + "  pull_request_target:\n"), ONLY_GHA),
    "a hosted workflow that also runs on a push to main": (HOSTED_WORKFLOW.replace('["gha/**"]', '["gha/**", main]'), ONLY_GHA),
    "a hosted workflow that runs on every push": (HOSTED_WORKFLOW.replace(HOSTED_ON, "on: push\n"), ONLY_GHA),
    "a hosted workflow that runs on a push to any branch but main": (HOSTED_WORKFLOW.replace('branches: ["gha/**"]', 'branches-ignore: [main]'), ONLY_GHA),
    "a hosted workflow that also runs on tags": (HOSTED_WORKFLOW.replace('    branches: ["gha/**"]\n', '    branches: ["gha/**"]\n    tags: ["v*"]\n'), ONLY_GHA),
    "a hosted workflow that can be started by hand": (HOSTED_WORKFLOW.replace(HOSTED_ON, HOSTED_ON + "  workflow_dispatch:\n"), ONLY_GHA),
    "a hosted workflow that is called by another": (HOSTED_WORKFLOW.replace(HOSTED_ON, HOSTED_ON + "  workflow_call:\n"), ONLY_GHA),
    "a hosted workflow with an action pinned to a tag": (HOSTED_WORKFLOW.replace(f"actions/cache@{CACHE_PIN}", "actions/cache@v6"), "actions/cache is pinned to 'v6', not a full commit SHA"),
    "a hosted workflow with a cache action pinned to a branch": (HOSTED_WORKFLOW.replace(f"Swatinem/rust-cache@{RUST_CACHE_PIN}", "Swatinem/rust-cache@v2"), "Swatinem/rust-cache is pinned to 'v2', not a full commit SHA"),
    "a hosted workflow with the cache action at another commit": (HOSTED_WORKFLOW.replace(f"actions/cache@{CACHE_PIN}", f"actions/cache@{PIN}"), "actions/cache@" + PIN + " is not in the action allow-list"),
    "a hosted workflow with contents: write": (HOSTED_WORKFLOW.replace("permissions:\n  contents: read\n", "permissions:\n  contents: write\n"), "top permissions are {'contents': 'write'}, not contents: read"),
    "a hosted workflow with write-all": (HOSTED_WORKFLOW.replace("permissions:\n  contents: read\n", "permissions: write-all\n"), "top permissions are 'write-all', not contents: read"),
    "a hosted workflow with no top permissions": (HOSTED_WORKFLOW.replace("permissions:\n  contents: read\n", ""), "top permissions are None, not contents: read"),
    "a hosted workflow with a second grant": (HOSTED_WORKFLOW.replace("permissions:\n  contents: read\n", "permissions:\n  contents: read\n  pull-requests: write\n"), "not contents: read"),
    "a hosted job asking for permissions": (HOSTED_WORKFLOW.replace("    timeout-minutes: 90\n", "    timeout-minutes: 90\n    permissions:\n      contents: read\n"), "a hosted job may not ask for permissions"),
    "a hosted job on the fleet's label, where it would run without its slot": (HOSTED_WORKFLOW.replace(f"runs-on: {HOSTED}", f"runs-on: {FLEET}"), HOSTED_RUNNER),
    "a hosted job on the latest image": (HOSTED_WORKFLOW.replace(f"runs-on: {HOSTED}", "runs-on: ubuntu-latest"), HOSTED_RUNNER),
    "a hosted job using another cache action": (HOSTED_WORKFLOW + f"      - uses: mozilla-actions/sccache-action@{PIN}\n", "keeps state in a cache this repo does not use"),
    "a hosted job using the cache restore action": (HOSTED_WORKFLOW + f"      - uses: actions/cache/restore@{PIN}\n", "keeps state in a cache this repo does not use"),
    "a hosted job using a setup action": (HOSTED_WORKFLOW + f"      - uses: actions/setup-python@{PIN}\n", "is a setup action"),
    "a hosted job using an action outside the allow-list": (HOSTED_WORKFLOW + f"      - uses: someone/action@{PIN}\n", "is not in the action allow-list"),
    "a hosted workflow naming another tool home": (HOSTED_WORKFLOW.replace(f"FBX_CI_TOOLS: {HOSTED_TOOLS}", "FBX_CI_TOOLS: /srv/tools"), f"env FBX_CI_TOOLS is '/srv/tools', not {HOSTED_TOOLS!r}"),
    "a hosted job setting the tool home": (HOSTED_WORKFLOW.replace("    timeout-minutes: 90\n", f"    timeout-minutes: 90\n    env:\n      FBX_CI_TOOLS: {HOSTED_TOOLS}\n"), "env sets FBX_CI_TOOLS, which only check/ci_slot.sh may set"),
    "a hosted workflow setting the Cargo home": (HOSTED_WORKFLOW.replace(f"  FBX_CI_TOOLS: {HOSTED_TOOLS}\n", f"  FBX_CI_TOOLS: {HOSTED_TOOLS}\n  CARGO_HOME: /srv/cargo\n"), "env sets CARGO_HOME, which only check/ci_slot.sh may set"),
    "a hosted job that may fail": (HOSTED_WORKFLOW.replace("    timeout-minutes: 90\n", "    timeout-minutes: 90\n    continue-on-error: true\n"), "continue-on-error lets a failed job count as passed"),
    "a hosted step that may fail": (HOSTED_WORKFLOW.replace("      - run: check/ci_tools.sh\n", "      - run: check/ci_tools.sh\n        continue-on-error: true\n"), "continue-on-error lets a failed step count as passed"),
    "a hosted job with no time limit": (HOSTED_WORKFLOW.replace("    timeout-minutes: 90\n", ""), "timeout-minutes is None, not a positive number"),
    "a hosted workflow with another step shell": (HOSTED_WORKFLOW.replace(SHELL, "bash -e {0}"), "defaults.run.shell is 'bash -e {0}'"),
    "a hosted workflow with a slot step": (HOSTED_WORKFLOW + "      - run: check/ci_slot.sh\n", "runs check/ci_slot.sh"),
}

FLEET_HOSTED_PLANTS = {
    "a hosted workflow with a job on the fleet's label": ("ci", GOOD.replace(HOSTED, FLEET), HOSTED_RUNNER),
    "a hosted workflow with a job on the latest hosted image": ("ci", GOOD.replace(HOSTED, "ubuntu-latest"), HOSTED_RUNNER),
    "the hosted workflow's tool home in another workflow at another path": ("ci", GOOD.replace(f"FBX_CI_TOOLS: {HOSTED_TOOLS}", "FBX_CI_TOOLS: /srv/tools"), "env sets FBX_CI_TOOLS, which only check/ci_slot.sh may set"),
    "a job in another workflow on the aux label": ("ci", GOOD.replace(HOSTED, AUX), "not 'ubuntu-24.04'"),
}

USAGE_NAME = "actions-usage"
USAGE_REAL = ROOT / ".github" / "workflows" / f"{USAGE_NAME}.yml"
USAGE_ON = 'on:\n  schedule:\n    - cron: "41 7 * * 1"\n  workflow_dispatch:\n'
USAGE_GRANTS = "    permissions:\n      actions: read\n      issues: write\n"
USAGE_STEP = f"      - name: report\n        uses: {USAGE_USES}\n"
USAGE_WITH = "        with:\n          mode: issue\n          repos: ${{ github.repository }}\n          issue-title: GitHub Actions usage, month to date\n          issue-labels: actions-usage\n"
USAGE = f"""name: actions-usage
{USAGE_ON}permissions: {{}}
concurrency:
  group: actions-usage
  cancel-in-progress: false
jobs:
  actions-usage:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
{USAGE_GRANTS}    steps:
{USAGE_STEP}{USAGE_WITH}"""
USAGE_ONLY_STEP = f"is not allowed; the job runs only {USAGE_USES!r}"
USAGE_TRIGGERS = "it may run only on one weekly schedule and by hand"
USAGE_CRON = "is not one cron line at a weekly UTC time outside 21:00-02:30"
USAGE_EXACT = "are not exactly {'actions': 'read', 'issues': 'write'}"
USAGE_QUEUE = "not one group whose runs queue"
USAGE_INPUTS = "gary-quinn/actions-usage inputs are"
USAGE_JOB_KEYS = "it may set only name, runs-on, timeout-minutes, permissions and steps"
USAGE_SECRET = "a secret this third-party action may never see"
USAGE_ELSEWHERE = f"gary-quinn/actions-usage runs only in {USAGE_NAME}.yml"

USAGE_PLANTS = {
    "the usage action at another commit": (USAGE.replace(USAGE_SHA, "1" * 40), f"is pinned to {'1' * 40!r}, not the reviewed commit {USAGE_SHA}"),
    "the usage action pinned to its tag": (USAGE.replace(f"@{USAGE_SHA}", "@v1.2.4"), f"is pinned to 'v1.2.4', not the reviewed commit {USAGE_SHA}"),
    "the usage action on a branch": (USAGE.replace(f"@{USAGE_SHA}", "@main"), f"is pinned to 'main', not the reviewed commit {USAGE_SHA}"),
    "a checkout before the usage action": (USAGE.replace(USAGE_STEP, f"      - uses: actions/checkout@{PIN}\n" + USAGE_STEP), USAGE_ONLY_STEP),
    "a run step after the usage action": (USAGE + "      - run: env\n", USAGE_ONLY_STEP),
    "the usage action named twice": (USAGE + USAGE_STEP + USAGE_WITH, "runs 2 gary-quinn/actions-usage steps, not one"),
    "the usage job on the fleet's label": (USAGE.replace("runs-on: ubuntu-24.04", f"runs-on: {FLEET}"), HOSTED_RUNNER),
    "the usage job on the aux lane": (USAGE.replace("runs-on: ubuntu-24.04", f"runs-on: {AUX}"), HOSTED_RUNNER),
    "the usage job on the latest image": (USAGE.replace("runs-on: ubuntu-24.04", "runs-on: ubuntu-latest"), HOSTED_RUNNER),
    "the usage job with contents: write": (USAGE.replace(USAGE_GRANTS, USAGE_GRANTS + "      contents: write\n"), USAGE_EXACT),
    "the usage job with contents: read": (USAGE.replace(USAGE_GRANTS, USAGE_GRANTS + "      contents: read\n"), USAGE_EXACT),
    "the usage job with actions: write": (USAGE.replace("      actions: read\n", "      actions: write\n"), USAGE_EXACT),
    "the usage job with write-all": (USAGE.replace(USAGE_GRANTS, "    permissions: write-all\n"), USAGE_EXACT),
    "the usage job with no permissions of its own": (USAGE.replace(USAGE_GRANTS, ""), USAGE_EXACT),
    "the usage workflow granting contents: read at the top": (USAGE.replace("permissions: {}\n", "permissions:\n  contents: read\n"), "top permissions are {'contents': 'read'}, not {}"),
    "the usage workflow with no top permissions": (USAGE.replace("permissions: {}\n", ""), "top permissions are None, not {}"),
    "a secrets reference in the usage step": (USAGE.replace(USAGE_STEP, USAGE_STEP + "        env:\n          GH_TOKEN: ${{ secrets.FBX_TOKEN }}\n"), USAGE_SECRET),
    "a secrets reference as a usage input": (USAGE + "          token: ${{ secrets.GITHUB_TOKEN }}\n", USAGE_SECRET),
    "a second job in the usage workflow": (USAGE + "  other:\n    runs-on: ubuntu-24.04\n    timeout-minutes: 10\n    steps:\n      - run: true\n", "has jobs ['actions-usage', 'other'], not one job"),
    "the usage workflow on pull requests": (USAGE.replace(USAGE_ON, USAGE_ON + "  pull_request:\n"), USAGE_TRIGGERS),
    "the usage workflow on pull_request_target": (USAGE.replace(USAGE_ON, USAGE_ON + "  pull_request_target:\n"), USAGE_TRIGGERS),
    "the usage workflow on push": (USAGE.replace(USAGE_ON, USAGE_ON + "  push:\n"), USAGE_TRIGGERS),
    "the usage workflow started by hand with inputs": (USAGE.replace("  workflow_dispatch:\n", "  workflow_dispatch:\n    inputs:\n      since:\n        type: string\n"), USAGE_TRIGGERS),
    "the usage workflow at 22:15 UTC": (USAGE.replace('"41 7 * * 1"', '"15 22 * * 1"'), USAGE_CRON),
    "the usage workflow at 02:29 UTC": (USAGE.replace('"41 7 * * 1"', '"29 2 * * 1"'), USAGE_CRON),
    "the usage workflow every day": (USAGE.replace('"41 7 * * 1"', '"41 7 * * *"'), USAGE_CRON),
    "the usage workflow on two schedules": (USAGE.replace('    - cron: "41 7 * * 1"\n', '    - cron: "41 7 * * 1"\n    - cron: "41 7 * * 4"\n'), USAGE_CRON),
    "the usage workflow with no queue": (USAGE.replace("concurrency:\n  group: actions-usage\n  cancel-in-progress: false\n", ""), USAGE_QUEUE),
    "the usage workflow cancelling a running report": (USAGE.replace("cancel-in-progress: false", "cancel-in-progress: true"), USAGE_QUEUE),
    "the usage action in both modes": (USAGE.replace("mode: issue", "mode: both"), USAGE_INPUTS),
    "the usage action over the whole organisation": (USAGE + "          org: rahulgurjar1983\n", USAGE_INPUTS),
    "the usage action with no inputs": (USAGE.replace(USAGE_WITH, ""), USAGE_INPUTS),
    "the usage step that may fail": (USAGE.replace(USAGE_STEP, USAGE_STEP + "        continue-on-error: true\n"), "step sets ['continue-on-error']; it may set only name, uses and with"),
    "the usage job that may fail": (USAGE.replace("    timeout-minutes: 10\n", "    timeout-minutes: 10\n    continue-on-error: true\n"), "sets ['continue-on-error']; " + USAGE_JOB_KEYS),
    "the usage job with no time limit": (USAGE.replace("    timeout-minutes: 10\n", ""), "timeout-minutes is None, not a whole number from 1 to 15"),
    "the usage job with a long time limit": (USAGE.replace("    timeout-minutes: 10\n", "    timeout-minutes: 360\n"), "timeout-minutes is 360, not a whole number from 1 to 15"),
    "the usage job in a container": (USAGE.replace("    timeout-minutes: 10\n", "    timeout-minutes: 10\n    container: alpine@sha256:" + "a" * 64 + "\n"), USAGE_JOB_KEYS),
    "the usage job with env": (USAGE.replace("    timeout-minutes: 10\n", "    timeout-minutes: 10\n    env:\n      GH_DEBUG: api\n"), USAGE_JOB_KEYS),
    "the usage workflow with env": (USAGE.replace("jobs:\n", "env:\n  GH_DEBUG: api\njobs:\n"), "it may set only name, on, permissions, concurrency and jobs"),
}

USAGE_ELSEWHERE_PLANTS = {
    "the usage action in a fleet workflow": ("ci", GOOD + f"      - uses: {USAGE_USES}\n", USAGE_ELSEWHERE),
    "the usage action in the hosted suite": (HOSTED_NAME, HOSTED_WORKFLOW + f"      - uses: {USAGE_USES}\n", USAGE_ELSEWHERE),
    "the usage workflow copied under another name": ("actions-usage-copy", USAGE, USAGE_ELSEWHERE),
}

DEPLOY_NAME = "deploy-pilot"
DEPLOY_REAL = ROOT / ".github" / "workflows" / f"{DEPLOY_NAME}.yml"
INFRA_REAL = ROOT / ".github" / "workflows" / "infra-pilot.yml"
SNAPSHOT_REAL = ROOT / ".github" / "workflows" / "upgrade-snapshots.yml"
FUZZ_REAL = ROOT / ".github" / "workflows" / "fuzz-journal.yml"
DEPLOY_ON = 'on:\n  schedule:\n    - cron: "*/15 * * * *"\n  workflow_dispatch:\n'
DEPLOY = f"""name: deploy-pilot
{DEPLOY_ON}permissions: {{}}
defaults:
  run:
    shell: {SHELL}
jobs:
  deploy:
    runs-on: fbx-deploy
    concurrency:
      group: deploy-pilot
      cancel-in-progress: false
    timeout-minutes: 600
    permissions:
      actions: write
      checks: read
      contents: read
      deployments: write
      issues: write
    steps:
      - uses: actions/checkout@{PIN}
      - run: deploy/aws/auto-deploy.sh
"""
DEPLOY_GRANTS = "are not exactly {'actions': 'write', 'checks': 'read', 'contents': 'read', 'deployments': 'write', 'issues': 'write'}"
INFRA = (DEPLOY.replace("name: deploy-pilot", "name: infra-pilot").replace(DEPLOY_ON, 'on:\n  push:\n    branches: [main]\n    paths:\n      - deploy/aws/terraform/**\n  schedule:\n    - cron: "37 4 * * *"\n')
         .replace("permissions: {}\n", "permissions:\n  contents: read\nconcurrency:\n  group: deploy-pilot\n  cancel-in-progress: false\n")
         .replace("    concurrency:\n      group: deploy-pilot\n      cancel-in-progress: false\n", ""))
DEPLOY_ONLY = "only ['deploy-pilot.yml', 'infra-pilot.yml'] may name the deploy runner label 'fbx-deploy'"
DEPLOY_MATCH = "not 'ubuntu-24.04'"
DEPLOY_ALONE = "not 'fbx-deploy' alone"
DEPLOY_TRIGGERS = "a workflow holding deploy credentials never runs for a pull request, a merge queue or another workflow's call"
DEPLOY_PUSH = "runs for a push only to main"
DEPLOY_LANE = "not group 'deploy-pilot' with cancel-in-progress: false"

DEPLOY_PLANTS = {
    "the deploy job without checks: read, which the evidence gate needs for job annotations": (DEPLOY.replace("      checks: read\n", ""), DEPLOY_GRANTS),
    "the deploy job with checks: write": (DEPLOY.replace("      checks: read\n", "      checks: write\n"), DEPLOY_GRANTS),
    "the deploy job with contents: write": (DEPLOY.replace("      contents: read\n", "      contents: write\n"), DEPLOY_GRANTS),
    "the deploy job with pull-requests: write too": (DEPLOY.replace("      issues: write\n", "      issues: write\n      pull-requests: write\n"), DEPLOY_GRANTS),
    "the deploy job with write-all": (DEPLOY.replace("    permissions:\n      actions: write\n      checks: read\n      contents: read\n      deployments: write\n      issues: write\n", "    permissions: write-all\n"), DEPLOY_GRANTS),
    "the deploy job asking for self-hosted too, which the deploy runner does not carry": (DEPLOY.replace("runs-on: fbx-deploy", "runs-on: [self-hosted, fbx-deploy]"), DEPLOY_ALONE),
    "the deploy job on the fleet": (DEPLOY.replace("runs-on: fbx-deploy", f"runs-on: {FLEET}"), DEPLOY_ALONE),
    "the deploy job on a hosted runner": (DEPLOY.replace("runs-on: fbx-deploy", "runs-on: ubuntu-24.04"), DEPLOY_ALONE),
    "the deploy workflow on pull requests": (DEPLOY.replace(DEPLOY_ON, DEPLOY_ON + "  pull_request:\n"), DEPLOY_TRIGGERS),
    "the deploy workflow on pull_request_target": (DEPLOY.replace(DEPLOY_ON, DEPLOY_ON + "  pull_request_target:\n"), DEPLOY_TRIGGERS),
    "the deploy workflow on every push": (DEPLOY.replace(DEPLOY_ON, DEPLOY_ON + "  push:\n"), DEPLOY_PUSH),
    "the deploy workflow on a push to another branch": (DEPLOY.replace(DEPLOY_ON, DEPLOY_ON + "  push:\n    branches: [main, release]\n"), DEPLOY_PUSH),
    "the deploy workflow on a pushed tag": (DEPLOY.replace(DEPLOY_ON, DEPLOY_ON + "  push:\n    branches: [main]\n    tags: [v1]\n"), DEPLOY_PUSH),
    "the deploy workflow in a merge queue": (DEPLOY.replace(DEPLOY_ON, DEPLOY_ON + "  merge_group:\n"), DEPLOY_TRIGGERS),
    "the deploy job outside the deploy queue": (DEPLOY.replace("      group: deploy-pilot\n", "      group: other\n"), DEPLOY_LANE),
    "the deploy job that cancels a running deploy": (DEPLOY.replace("      cancel-in-progress: false\n", "      cancel-in-progress: true\n"), DEPLOY_LANE),
    "the deploy job with no queue": (DEPLOY.replace("    concurrency:\n      group: deploy-pilot\n      cancel-in-progress: false\n", ""), DEPLOY_LANE),
    "the deploy workflow called by another": (DEPLOY.replace(DEPLOY_ON, DEPLOY_ON + "  workflow_call:\n"), DEPLOY_TRIGGERS),
    "the deploy workflow granting contents: write at the top": (DEPLOY.replace("permissions: {}\n", "permissions:\n  contents: write\n"), "top permissions are {'contents': 'write'}, not {} or contents: read"),
    "the deploy workflow with no top permissions": (DEPLOY.replace("permissions: {}\n", ""), "top permissions are None, not {} or contents: read"),
    "the deploy job with an action pinned to a tag": (DEPLOY.replace(f"actions/checkout@{PIN}", "actions/checkout@v6"), "actions/checkout is pinned to 'v6', not a full commit SHA"),
    "the deploy job with no time limit": (DEPLOY.replace("    timeout-minutes: 600\n", ""), "timeout-minutes is None, not a positive number"),
    "the deploy job that may fail": (DEPLOY.replace("    timeout-minutes: 600\n", "    timeout-minutes: 600\n    continue-on-error: true\n"), "continue-on-error lets a failed job count as passed"),
    "the deploy workflow with another step shell": (DEPLOY.replace(SHELL, "bash -e {0}"), "defaults.run.shell is 'bash -e {0}'"),
}

DEPLOY_ELSEWHERE_PLANTS = {
    "a hosted job asking for the deploy runner": ("ci", GOOD.replace(HOSTED, "fbx-deploy"), DEPLOY_ONLY),
    "a hosted job asking for the fleet and the deploy runner": ("ci", GOOD.replace(HOSTED, "[self-hosted, fbx-deploy]"), DEPLOY_ONLY),
    "the deploy label in a hosted workflow's env": ("ci", GOOD.replace(f"  FBX_CI_TOOLS: {HOSTED_TOOLS}\n", f"  RUNNER: fbx-deploy\n  FBX_CI_TOOLS: {HOSTED_TOOLS}\n"), DEPLOY_ONLY),
    "a hosted job whose runs-on is an empty list": ("ci", GOOD.replace(HOSTED, "[]"), DEPLOY_MATCH),
    "a hosted job whose runs-on comes from an expression": ("ci", GOOD.replace(HOSTED, "${{ vars.RUNNER }}"), DEPLOY_MATCH),
    "a hosted job whose runs-on label list holds an expression": ("ci", GOOD.replace(HOSTED, "[self-hosted, '${{ vars.RUNNER }}']"), DEPLOY_MATCH),
    "a hosted job on a runner group": ("ci", GOOD.replace(f"    runs-on: {HOSTED}\n", "    runs-on:\n      group: deployers\n"), DEPLOY_MATCH),
    "a job calling a workflow from another repo": ("ci", GOOD + "  outside:\n    uses: someone/else/.github/workflows/deploy.yml@" + PIN + "\n", "a workflow outside this repo whose jobs could pick the deploy runner"),
    "the hosted suite on the deploy runner": (HOSTED_NAME, HOSTED_WORKFLOW.replace(f"runs-on: {HOSTED}", "runs-on: fbx-deploy"), DEPLOY_ONLY),
    "the usage report on the deploy runner": (USAGE_NAME, USAGE.replace("runs-on: ubuntu-24.04", "runs-on: fbx-deploy"), DEPLOY_ONLY),
    "the deploy workflow copied under another name": ("deploy-pilot-copy", DEPLOY, DEPLOY_ONLY),
}

IDENTITY = f"""name: pilot-images
on:
  push:
    branches: [main]
  workflow_dispatch:
permissions: {{}}
defaults:
  run:
    shell: {SHELL}
jobs:
  images:
    if: github.ref == 'refs/heads/main' && vars.FBX_PILOT_IMAGES == 'hosted'
    runs-on: ubuntu-24.04
    timeout-minutes: 45
    permissions:
      contents: read
      deployments: read
      id-token: write
    steps:
      - uses: actions/checkout@{PIN}
      - run: deploy/aws/pilot-images.sh "$GITHUB_SHA"
"""
IDENTITY_ONLY = "only job images of pilot-images.yml and job hosted of deploy-pilot.yml may hold id-token: write"
DEPLOY_HOSTED = DEPLOY + DEPLOY[DEPLOY.index("  deploy:\n"):].replace("  deploy:\n", """  hosted:
    if: >-
      github.ref == 'refs/heads/main' && vars.FBX_RELEASE_RUNNER == 'hosted' && (github.event_name != 'workflow_run'
      || github.event.workflow_run.conclusion == 'success')
    environment:
      name: pilot
      deployment: false
""").replace("runs-on: fbx-deploy", "runs-on: ubuntu-24.04").replace("timeout-minutes: 600", "timeout-minutes: 58").replace("      issues: write\n", "      id-token: write\n      issues: write\n").replace("auto-deploy.sh", "release-runner.sh run")
IDENTITY_PLANTS = {
    "the images job under another name": ("pilot-images", IDENTITY.replace("  images:\n", "  other:\n"), IDENTITY_ONLY),
    "the images workflow under another name": ("pilot-images-copy", IDENTITY, IDENTITY_ONLY),
    "a second job of the images workflow with an identity token": ("pilot-images", IDENTITY + IDENTITY[IDENTITY.index("  images:\n"):].replace("  images:\n", "  second:\n"), IDENTITY_ONLY),
    "an identity token for every job of the images workflow": ("pilot-images", IDENTITY.replace("permissions: {}\n", "permissions:\n  id-token: write\n"), IDENTITY_ONLY),
    "write-all in a hosted workflow": ("ci", GOOD.replace("jobs:\n", "permissions: write-all\njobs:\n", 1), IDENTITY_ONLY),
    "the images job on pull requests": ("pilot-images", IDENTITY.replace("  push:\n    branches: [main]\n", "  push:\n    branches: [main]\n  pull_request:\n"), "not on a push to main and a manual start alone"),
    "the images job on every branch": ("pilot-images", IDENTITY.replace("  push:\n    branches: [main]\n", "  push:\n"), "not on a push to main and a manual start alone"),
    "the images job on a push to main alone, without a manual start": ("pilot-images", IDENTITY.replace("  workflow_dispatch:\n", ""), "not on a push to main and a manual start alone"),
    "the images job with a manual start configured by inputs": ("pilot-images", IDENTITY.replace("  workflow_dispatch:\n", "  workflow_dispatch:\n    inputs:\n      ref:\n        type: string\n"), "not on a push to main and a manual start alone"),
    "the images job on a schedule too": ("pilot-images", IDENTITY.replace("  workflow_dispatch:\n", "  workflow_dispatch:\n  schedule:\n    - cron: '0 0 * * *'\n"), "not on a push to main and a manual start alone"),
    "the images job without its switch": ("pilot-images", IDENTITY.replace(" && vars.FBX_PILOT_IMAGES == 'hosted'", ""), "its if is"),
    "the images job with contents: write": ("pilot-images", IDENTITY.replace("      contents: read\n", "      contents: write\n"), "are not exactly"),
    "the images job without deployments: read": ("pilot-images", IDENTITY.replace("      deployments: read\n", ""), "are not exactly"),
    "the images job with deployments: write": ("pilot-images", IDENTITY.replace("      deployments: read\n", "      deployments: write\n"), "are not exactly"),
    "the images job on the home runner": ("pilot-images", IDENTITY.replace("runs-on: ubuntu-24.04", "runs-on: fbx-deploy"), DEPLOY_ONLY),
    "a third deploy job with an identity token": (DEPLOY_NAME, DEPLOY_HOSTED + DEPLOY_HOSTED[DEPLOY_HOSTED.index("  hosted:\n"):].replace("  hosted:\n", "  third:\n"), IDENTITY_ONLY),
    "the hosted release job in the infra workflow": ("infra-pilot", DEPLOY_HOSTED, IDENTITY_ONLY),
    "the hosted release job on the home runner": (DEPLOY_NAME, DEPLOY_HOSTED.replace("runs-on: ubuntu-24.04", "runs-on: fbx-deploy"), "not 'ubuntu-24.04' alone"),
    "the hosted release job without its switch": (DEPLOY_NAME, DEPLOY_HOSTED.replace(" && vars.FBX_RELEASE_RUNNER == 'hosted'", ""), "its if does not start with"),
    "the hosted release job for every ref": (DEPLOY_NAME, DEPLOY_HOSTED.replace("github.ref == 'refs/heads/main' && vars", "vars"), "its if does not start with"),
    "the hosted release job in another environment": (DEPLOY_NAME, DEPLOY_HOSTED.replace("name: pilot\n      deployment", "name: other\n      deployment"), "which the release role trusts"),
    "the hosted release job with contents: write": (DEPLOY_NAME, DEPLOY_HOSTED.replace("      contents: read\n      deployments: write\n      id-token", "      contents: write\n      deployments: write\n      id-token"), "are not exactly"),
    "the hosted release job outside the deploy queue": (DEPLOY_NAME, DEPLOY + DEPLOY_HOSTED[len(DEPLOY):].replace("      group: deploy-pilot\n", "      group: other\n"), DEPLOY_LANE),
    "the deploy job with an identity token": (DEPLOY_NAME, DEPLOY.replace("      issues: write\n", "      issues: write\n      id-token: write\n"), IDENTITY_ONLY),
    "the infra job with an identity token": ("infra-pilot", INFRA.replace("      issues: write\n", "      issues: write\n      id-token: write\n"), IDENTITY_ONLY),
}

COMPOSITE_GOOD = f"""
runs:
  using: composite
  steps:
    - uses: actions/checkout@{PIN}
"""

COMPOSITE_PLANTS = {
    "a composite action using setup-python": COMPOSITE_GOOD + f"    - uses: actions/setup-python@{PIN}\n",
    "a composite action using a cache": COMPOSITE_GOOD + f"    - uses: actions/cache@{PIN}\n",
    "a composite action with a run step": COMPOSITE_GOOD + "    - run: true\n      shell: bash\n",
    "a composite action using the usage action": COMPOSITE_GOOD + f"    - uses: {USAGE_USES}\n",
}

RULE_TESTS = (
    "a_job_on_a_self_hosted_label_is_refused",
    "the_deploy_and_fuzz_workflows_keep_their_labels",
    "an_action_not_pinned_by_sha_is_refused",
    "an_action_outside_the_allow_list_is_refused",
    "a_hosted_job_over_six_hours_is_refused",
    "the_journal_fuzz_keeps_the_aux_lane_and_its_slot_as_on_main",
    "pull_request_target_is_refused_in_every_workflow",
    "the_upgrade_check_runs_on_a_hosted_runner_on_push",
)

UPGRADE_CHECK = {
    "on": {"push": {"branches": ["main"]}, "workflow_dispatch": None},
    "concurrency": {"group": "upgrade-snapshots-${{ github.sha }}", "cancel-in-progress": False},
    "jobs": ["upgrade-snapshots"],
    "name": None,
    "if": "github.ref == 'refs/heads/main'",
    "runs-on": "ubuntu-24.04",
    "timeout-minutes": 40,
    "permissions": {"contents": "read", "deployments": "read"},
}

TARGET_REFUSED = "no workflow here may run on pull_request_target"
TARGET = "  pull_request_target:\n"


def run_tree(workflow, composite, yaml_suffix, tmp, paths=None, extra=None):
    root = Path(tmp) / "tree"
    if root.exists():
        import shutil
        shutil.rmtree(root)
    (root / ".github" / "workflows").mkdir(parents=True)
    (root / ".github" / "workflows" / f"ci.{yaml_suffix}").write_text(workflow)
    if paths is not None:
        (root / "check").mkdir()
        (root / "check" / "ci_classes.toml").write_text(paths)
    for name, text in (extra or {}).items():
        (root / name).write_text(text)
    if composite is not None:
        (root / ".github" / "actions" / "tools").mkdir(parents=True)
        (root / ".github" / "actions" / "tools" / "action.yml").write_text(composite)
    return subprocess.run([sys.executable, "-I", str(CHECK), "--root", str(root)], capture_output=True, text=True)


def run(text, tmp, name):
    path = Path(tmp) / f"{name}.yml"
    path.write_text(text)
    return subprocess.run([sys.executable, "-I", str(CHECK), str(path)], capture_output=True, text=True)


def main():
    fails = 0
    passes = 0
    with tempfile.TemporaryDirectory() as tmp:
        good = run(GOOD, tmp, "good")
        if good.returncode != 0:
            fails += 1
            print(f"FAIL a hosted workflow is refused: {good.stdout}{good.stderr}")
        else:
            passes += 1
        for i, (what, text) in enumerate(PLANTS.items()):
            r = run(text, tmp, f"plant{i}")
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
            else:
                passes += 1
        for i, (what, text) in enumerate(GOOD_VARIANTS.items()):
            r = run(text, tmp, f"variant{i}")
            if r.returncode != 0:
                fails += 1
                print(f"FAIL {what} is refused: {r.stdout}{r.stderr}")
            else:
                passes += 1
        scheduled = run(SCHEDULED, tmp, "scheduled")
        if scheduled.returncode != 0:
            fails += 1
            print(f"FAIL a scheduled workflow on a hosted runner is refused: {scheduled.stdout}{scheduled.stderr}")
        else:
            passes += 1
        dispatch_only = run(DISPATCH_ONLY, tmp, "dispatch-only")
        if dispatch_only.returncode != 0:
            fails += 1
            print(f"FAIL a dispatch-only workflow on a hosted runner is refused: {dispatch_only.stdout}{dispatch_only.stderr}")
        else:
            passes += 1
        for i, (what, text) in enumerate(SCHEDULED_PLANTS.items()):
            r = run(text, tmp, f"scheduled{i}")
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
            else:
                passes += 1
        reads = run(SCHEDULED_READS_DEPLOYMENTS, tmp, "scheduled-deployments")
        if reads.returncode != 0:
            fails += 1
            print(f"FAIL a scheduled job reading contents and deployments is refused: {reads.stdout}{reads.stderr}")
        else:
            passes += 1
        fuzz = run(FUZZ_FILING, tmp, "fuzz-filing")
        if fuzz.returncode != 0:
            fails += 1
            print(f"FAIL a scheduled workflow whose writer job files fuzz crashes is refused: {fuzz.stdout}{fuzz.stderr}")
        else:
            passes += 1
        gated = run_tree(GATED, None, "yml", tmp, TABLE)
        if gated.returncode != 0:
            fails += 1
            print(f"FAIL a gated pull request workflow with its class table is refused: {gated.stdout}{gated.stderr}")
        else:
            passes += 1
        held = run_tree(GATED_HELD, None, "yml", tmp, TABLE_HELD)
        if held.returncode != 0:
            fails += 1
            print(f"FAIL a scheduled-class gated job reading contents and deployments is refused: {held.stdout}{held.stderr}")
        else:
            passes += 1
        deep = run_tree(GATED, None, "yml", tmp, TABLE_DEEP)
        if deep.returncode != 0:
            fails += 1
            print(f"FAIL a deep job, which only a path class or the nightly run starts, is refused: {deep.stdout}{deep.stderr}")
        else:
            passes += 1
        parts = ROOT / "check" / "pilot_deploy.sh"
        for what, text, taken in (("each part of the deploy script in one step", REAL_WORKFLOW, True),
                                  ("a part no job runs", REAL_WORKFLOW.replace("check/pilot_deploy.sh play\n", "true\n"), False),
                                  ("a part two jobs run", REAL_WORKFLOW.replace("check/pilot_deploy.sh play\n", "check/pilot_deploy.sh host\n"), False),
                                  ("two parts in one job", REAL_WORKFLOW.replace("        run: check/pilot_deploy.sh play\n", "        run: true\n").replace(
                                      "        run: check/pilot_deploy.sh host\n", "        run: check/pilot_deploy.sh host\n      - run: check/pilot_deploy.sh play\n"), False),
                                  ("a part whose failure is swallowed", REAL_WORKFLOW.replace("check/pilot_deploy.sh play\n", "check/pilot_deploy.sh play || true\n"), False)):
            r = run_tree(text, None, "yml", tmp, REAL_TABLE, extra={"check/pilot_deploy.sh": parts.read_text()})
            if (r.returncode == 0) != taken:
                fails += 1
                print(f"FAIL {what}: exit {r.returncode}, want {'taken' if taken else 'refused'}: {r.stdout}{r.stderr}")
            else:
                passes += 1
        for what, (text, table) in GATED_HELD_PLANTS.items():
            r = run_tree(text, None, "yml", tmp, table)
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
            else:
                passes += 1
        for what, text in GATED_PLANTS.items():
            r = run_tree(text, None, "yml", tmp, TABLE)
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
            else:
                passes += 1
        for what, table in TABLE_PLANTS.items():
            r = run_tree(GATED, None, "yml", tmp, table)
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
            else:
                passes += 1
        r = run_tree(GATED, None, "yml", tmp)
        if r.returncode == 0:
            fails += 1
            print("FAIL a gated workflow with no class table is taken")
        else:
            passes += 1
        r = run_tree(REAL_WORKFLOW, None, "yml", tmp, REAL_TABLE)
        if r.returncode != 0:
            fails += 1
            print(f"FAIL the repo's workflow with its class table is refused: {r.stdout}{r.stderr}")
        else:
            passes += 1
        missing_read_check = REAL_WORKFLOW.replace("run: python3 -I check/read_journal_routes.py", "run: true")
        r = run_tree(missing_read_check, None, "yml", tmp, REAL_TABLE)
        if r.returncode == 0 or "must run 'python3 -I check/read_journal_routes.py'" not in (r.stdout + r.stderr):
            fails += 1
            print(f"FAIL removing the large-journal route check was not refused: {r.stdout}{r.stderr}")
        else:
            passes += 1
        for what, table in CRATE_PLANTS.items():
            if table == REAL_TABLE:
                fails += 1
                print(f"FAIL the plant {what!r} changes nothing")
                continue
            r = run_tree(REAL_WORKFLOW, None, "yml", tmp, table)
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
            else:
                passes += 1
        hosted = run(HOSTED_WORKFLOW, tmp, HOSTED_NAME)
        if hosted.returncode != 0:
            fails += 1
            print(f"FAIL a hosted workflow on push to gha/** is refused: {hosted.stdout}{hosted.stderr}")
        else:
            passes += 1
        for what, (text, why) in HOSTED_PLANTS.items():
            if text == HOSTED_WORKFLOW:
                fails += 1
                print(f"FAIL the plant {what!r} changes nothing")
                continue
            r = run(text, tmp, HOSTED_NAME)
            if r.returncode == 0 or why not in r.stdout:
                fails += 1
                print(f"FAIL {what} is not refused for {why!r}: exit {r.returncode}: {r.stdout}{r.stderr}")
            else:
                passes += 1
        for what, (name, text, why) in FLEET_HOSTED_PLANTS.items():
            r = run(text, tmp, name)
            if r.returncode == 0 or why not in r.stdout:
                fails += 1
                print(f"FAIL {what} is not refused for {why!r}: exit {r.returncode}: {r.stdout}{r.stderr}")
            else:
                passes += 1
        usage = run(USAGE, tmp, USAGE_NAME)
        if usage.returncode != 0:
            fails += 1
            print(f"FAIL the weekly usage report on a hosted runner is refused: {usage.stdout}{usage.stderr}")
        else:
            passes += 1
        for what, (text, why) in USAGE_PLANTS.items():
            if text == USAGE:
                fails += 1
                print(f"FAIL the plant {what!r} changes nothing")
                continue
            r = run(text, tmp, USAGE_NAME)
            if r.returncode == 0 or why not in r.stdout:
                fails += 1
                print(f"FAIL {what} is not refused for {why!r}: exit {r.returncode}: {r.stdout}{r.stderr}")
            else:
                passes += 1
        for what, (name, text, why) in USAGE_ELSEWHERE_PLANTS.items():
            r = run(text, tmp, name)
            if r.returncode == 0 or why not in r.stdout:
                fails += 1
                print(f"FAIL {what} is not refused for {why!r}: exit {r.returncode}: {r.stdout}{r.stderr}")
            else:
                passes += 1
        deploy = run(DEPLOY, tmp, DEPLOY_NAME)
        if deploy.returncode != 0:
            fails += 1
            print(f"FAIL a deploy workflow on the deploy runner alone is refused: {deploy.stdout}{deploy.stderr}")
        else:
            passes += 1
        infra = run(INFRA, tmp, "infra-pilot")
        if infra.returncode != 0:
            fails += 1
            print(f"FAIL an infra workflow on a push to main, contents: read at the top and the deploy queue for the workflow is refused: {infra.stdout}{infra.stderr}")
        else:
            passes += 1
        for what, (text, why) in DEPLOY_PLANTS.items():
            if text == DEPLOY:
                fails += 1
                print(f"FAIL the plant {what!r} changes nothing")
                continue
            r = run(text, tmp, DEPLOY_NAME)
            if r.returncode == 0 or why not in r.stdout:
                fails += 1
                print(f"FAIL {what} is not refused for {why!r}: exit {r.returncode}: {r.stdout}{r.stderr}")
            else:
                passes += 1
        images = run(IDENTITY, tmp, "pilot-images")
        if images.returncode != 0:
            fails += 1
            print(f"FAIL the images job, on main behind its switch with contents: read, deployments: read and id-token: write, is refused: {images.stdout}{images.stderr}")
        else:
            passes += 1
        hosted = run(DEPLOY_HOSTED, tmp, DEPLOY_NAME)
        if hosted.returncode != 0:
            fails += 1
            print(f"FAIL the hosted release job, on main behind its switch in environment pilot, is refused: {hosted.stdout}{hosted.stderr}")
        else:
            passes += 1
        for what, (name, text, why) in [*DEPLOY_ELSEWHERE_PLANTS.items(), *IDENTITY_PLANTS.items()]:
            r = run(text, tmp, name)
            if r.returncode == 0 or why not in r.stdout:
                fails += 1
                print(f"FAIL {what} is not refused for {why!r}: exit {r.returncode}: {r.stdout}{r.stderr}")
            else:
                passes += 1
        for what, text in COMPOSITE_PLANTS.items():
            r = run_tree(GOOD, text, "yml", tmp)
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
            else:
                passes += 1

        r = run(GOOD.replace(HOSTED, AUX), tmp, "ci")
        if r.returncode == 0 or HOSTED_RUNNER not in r.stdout:
            fails += 1
            print(f"FAIL {RULE_TESTS[0]} is not refused for a self-hosted label: exit {r.returncode}: {r.stdout}{r.stderr}")
        else:
            passes += 1

        kept = []
        for name, path in (("deploy-pilot", DEPLOY_REAL), ("infra-pilot", INFRA_REAL), ("fuzz-journal", FUZZ_REAL)):
            r = run(path.read_text(), tmp, name)
            kept.append(r.returncode == 0)
        copy = FUZZ_REAL.read_text()
        r = run(copy, tmp, "fuzz-journal-copy")
        why = f"only {AUX_FILES} may name the self-hosted runner label 'fbx-aux'"
        if r.returncode == 0 or why not in r.stdout or not all(kept):
            fails += 1
            print(f"FAIL {RULE_TESTS[1]} did not keep deploy and fuzz on their labels and refuse a copy: kept {kept}, exit {r.returncode}: {r.stdout}{r.stderr}")
        else:
            passes += 1

        tagged = GOOD.replace(f"actions/checkout@{PIN}", "actions/checkout@v6")
        r = run(tagged, tmp, "ci")
        lines = [line for line in r.stdout.splitlines() if line.startswith("FAIL ")]
        why = "actions/checkout is pinned to 'v6', not a full commit SHA"
        if r.returncode == 0 or why not in r.stdout or len(lines) != 1:
            fails += 1
            print(f"FAIL {RULE_TESTS[2]} is not refused for its pin alone: exit {r.returncode}: {r.stdout}{r.stderr}")
        else:
            passes += 1

        extra = GOOD + f"      - uses: someone/action@{PIN}\n"
        r = run(extra, tmp, "ci")
        why = "is not in the action allow-list"
        other = GOOD.replace(f"actions/checkout@{PIN}", "actions/checkout@" + "b" * 40)
        r2 = run(other, tmp, "ci")
        if r.returncode == 0 or why not in r.stdout or r2.returncode == 0 or why not in r2.stdout:
            fails += 1
            print(f"FAIL {RULE_TESTS[3]} is not refused for an action outside the allow-list: exit {r.returncode}: {r.stdout}{r.stderr}; exit {r2.returncode}: {r2.stdout}{r2.stderr}")
        else:
            passes += 1

        long = GOOD.replace("timeout-minutes: 60", "timeout-minutes: 361")
        r = run(long, tmp, "ci")
        lines = [line for line in r.stdout.splitlines() if line.startswith("FAIL ")]
        why = "timeout-minutes is 361, over the 360 min hosted job limit"
        if r.returncode == 0 or why not in r.stdout or len(lines) != 1:
            fails += 1
            print(f"FAIL {RULE_TESTS[4]} is not refused for its timeout alone: exit {r.returncode}: {r.stdout}{r.stderr}")
        else:
            passes += 1

        aux = run(FUZZ_AUX, tmp, "fuzz-journal")
        hosted = run(FUZZ_FILING, tmp, "fuzz-journal")
        unslotted = run(FUZZ_AUX.replace("      - run: check/ci_slot.sh\n", ""), tmp, "fuzz-journal")
        elsewhere = run(FUZZ_AUX, tmp, "daily-audit")
        lane = f"runs on {HOSTED!r}, not ['self-hosted', 'fbx-aux']"
        named = f"only {AUX_FILES} may name the self-hosted runner label 'fbx-aux'"
        if aux.returncode != 0 or hosted.returncode == 0 or lane not in hosted.stdout \
                or unslotted.returncode == 0 or "check/ci_slot.sh" not in unslotted.stdout \
                or elsewhere.returncode == 0 or named not in elsewhere.stdout:
            fails += 1
            print(f"FAIL {RULE_TESTS[5]}: aux exit {aux.returncode}: {aux.stdout}{aux.stderr}; hosted exit {hosted.returncode}: {hosted.stdout}; "
                  f"no slot exit {unslotted.returncode}: {unslotted.stdout}; daily-audit on aux exit {elsewhere.returncode}: {elsewhere.stdout}")
        else:
            passes += 1

        targeted = {
            "a push workflow": run(GOOD.replace("on: push\n", "on: [push, pull_request_target]\n"), tmp, "ci"),
            "the daily audit": run(SCHEDULED.replace("  workflow_dispatch:\n", "  workflow_dispatch:\n" + TARGET, 1), tmp, "daily-audit"),
            "the journal fuzz on its aux lane": run(FUZZ_AUX.replace("  workflow_dispatch:\n", "  workflow_dispatch:\n" + TARGET, 1), tmp, "fuzz-journal"),
            "the builders' hosted suite": run(HOSTED_WORKFLOW.replace(HOSTED_ON, HOSTED_ON + TARGET), tmp, HOSTED_NAME),
            "the usage report": run(USAGE.replace(USAGE_ON, USAGE_ON + TARGET), tmp, USAGE_NAME),
            "the deploy workflow": run(DEPLOY.replace(DEPLOY_ON, DEPLOY_ON + TARGET), tmp, DEPLOY_NAME),
        }
        gated_target = run_tree(GATED.replace("  pull_request:\n", "  pull_request:\n" + TARGET, 1), None, "yml", tmp, TABLE)
        gated_lines = [line for line in gated_target.stdout.splitlines() if line.startswith("FAIL ")]
        taken = [f"{what}: exit {r.returncode}: {r.stdout}{r.stderr}" for what, r in targeted.items() if r.returncode == 0 or TARGET_REFUSED not in r.stdout]
        if taken or gated_target.returncode == 0 or len(gated_lines) != 1 or TARGET_REFUSED not in gated_lines[0]:
            fails += 1
            print(f"FAIL {RULE_TESTS[6]}: {taken}; the gated pull request workflow with pull_request_target added: exit {gated_target.returncode}: {gated_target.stdout}{gated_target.stderr}")
        else:
            passes += 1

        text = SNAPSHOT_REAL.read_text()
        workflow = yaml.safe_load(text)
        job = workflow["jobs"].get("upgrade-snapshots") or {}
        shape = {"on": workflow.get(True), "concurrency": workflow.get("concurrency"), "jobs": list(workflow["jobs"]),
                 **{key: job.get(key) for key in ("name", "if", "runs-on", "timeout-minutes", "permissions")}}
        hosted = run(text, tmp, "upgrade-snapshots")
        fleet = run(text.replace(f"runs-on: {HOSTED}", f"runs-on: {AUX}"), tmp, "upgrade-snapshots")
        if shape != UPGRADE_CHECK or hosted.returncode != 0 or fleet.returncode == 0 or f"only {AUX_FILES} may name" not in fleet.stdout:
            fails += 1
            print(f"FAIL {RULE_TESTS[7]}: {({k: v for k, v in shape.items() if v != UPGRADE_CHECK[k]})} differ from the shape the gate counts on; hosted exit {hosted.returncode}: "
                  f"{hosted.stdout[-300:]}; on the aux label exit {fleet.returncode}: {fleet.stdout[-300:]}")
        else:
            passes += 1

        mine = subprocess.run([sys.executable, "-I", str(CHECK), str(DEPLOY_REAL)], capture_output=True, text=True)
        if mine.returncode != 0:
            fails += 1
            print(f"FAIL the repo's {DEPLOY_REAL.name} is missing or refused: {mine.stdout}{mine.stderr}")
        else:
            passes += 1
        own = subprocess.run([sys.executable, "-I", str(CHECK), str(USAGE_REAL)], capture_output=True, text=True)
        if own.returncode != 0:
            fails += 1
            print(f"FAIL the repo's {USAGE_REAL.name} is missing or refused: {own.stdout}{own.stderr}")
        else:
            passes += 1
        workflow = yaml.safe_load(REAL_WORKFLOW)
        check = workflow["jobs"]["check"]
        crates = sorted(p.name for p in (ROOT / "crates").iterdir() if p.is_dir())
        matrix = ((check.get("strategy") or {}).get("matrix") or {}).get("crate")
        if check.get("timeout-minutes", 0) > 240 or not isinstance(matrix, list) or sorted(c for leg in matrix for c in str(leg).split()) != sorted([*crates, "workspace"]):
            fails += 1
            print(f"FAIL the check job is not split by crate under 240 minutes: timeout {check.get('timeout-minutes')}, matrix {matrix}")
        else:
            passes += 1
        over = sorted(f"{job}={env['CARGO_BUILD_JOBS']}" for job, spec in workflow["jobs"].items()
                      for env in [spec.get("env") or {}] if env.get("CARGO_BUILD_JOBS") not in (None, 4, "4")
                      and spec.get("runs-on") == "ubuntu-24.04")
        if over:
            fails += 1
            print(f"FAIL a hosted job sets CARGO_BUILD_JOBS away from 4 on a 4-core runner: {over}")
        else:
            passes += 1
        real = subprocess.run([sys.executable, "-I", str(CHECK), "--root", str(ROOT)], capture_output=True, text=True)
        if real.returncode != 0:
            fails += 1
            print(f"FAIL the repo's own tree is refused: {real.stdout}{real.stderr}")
        else:
            passes += 1
    if fails:
        sys.exit(f"{fails} failed, {passes} passed")
    print(f"PASS: the CI job check refuses every planted break and holds the hosted layout rule: {passes} checks passed, including {', '.join(RULE_TESTS)}")


if __name__ == "__main__":
    main()
