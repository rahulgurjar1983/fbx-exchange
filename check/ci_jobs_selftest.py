import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
CHECK = HERE / "ci_jobs.py"
PIN = "fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09"

SHELL = "bash --noprofile --norc check/ci_step_shell.sh {0}"

GOOD = f"""
on: push
defaults:
  run:
    shell: {SHELL}
jobs:
  check:
    runs-on: [self-hosted, dl380]
    timeout-minutes: 60
    steps:
      - uses: actions/checkout@{PIN}
      - run: check/ci_slot.sh
      - run: true
"""

SLOT = "      - run: check/ci_slot.sh\n"
NIGHT = "[self-hosted, dl380-night]"
LIGHT = "[self-hosted, fbx-light]"
FLEET = "[self-hosted, dl380]"
AUX = "[self-hosted, fbx-aux]"
PORTS = "    services:\n      postgres:\n        image: postgres:17.6@sha256:" + "b" * 64 + "\n        ports:\n          - {}\n    steps:\n"
OPTIONS = "    services:\n      postgres:\n        image: postgres:17.6@sha256:" + "b" * 64 + "\n        options: {}\n    steps:\n"
CONTAINER_OPTIONS = "    container:\n      image: alpine@sha256:" + "a" * 64 + "\n      options: {}\n    steps:\n"

PLANTS = {
    "a hosted runner": GOOD.replace("[self-hosted, dl380]", "ubuntu-24.04"),
    "the fleet without its label": GOOD.replace("[self-hosted, dl380]", "[self-hosted]"),
    "no runs-on": GOOD.replace("    runs-on: [self-hosted, dl380]\n", ""),
    "a pull request workflow on the m93p label": GOOD.replace("[self-hosted, dl380]", "[self-hosted, fbx-heavy]"),
    "setup-python": GOOD + f"      - uses: actions/setup-python@{PIN}\n",
    "setup-go": GOOD + f"      - uses: actions/setup-go@{PIN}\n",
    "actions/cache": GOOD + f"      - uses: actions/cache@{PIN}\n",
    "actions/cache/restore": GOOD + f"      - uses: actions/cache/restore@{PIN}\n",
    "Swatinem/rust-cache": GOOD + f"      - uses: Swatinem/rust-cache@{PIN}\n",
    "taiki-e/install-action, which downloads the cargo tools on every run": GOOD + f"      - uses: taiki-e/install-action@{PIN}\n",
    "taiki-e/install-action in other case": GOOD + f"      - uses: Taiki-E/Install-Action@{PIN}\n",
    "an action pinned to a tag": GOOD.replace(f"@{PIN}", "@v6"),
    "a second job on a hosted runner": GOOD + "  smoke:\n    runs-on: ubuntu-24.04\n    timeout-minutes: 10\n    steps:\n      - run: true\n",
    "a job with no time limit": GOOD.replace("    timeout-minutes: 60\n", ""),
    "a job with a time limit of zero": GOOD.replace("timeout-minutes: 60", "timeout-minutes: 0"),
    "a job with a time limit from an expression": GOOD.replace("timeout-minutes: 60", "timeout-minutes: ${{ 60 }}"),
    "a pull request workflow with no ci-gate": GOOD.replace("on: push", "on: pull_request"),
    "no jobs": "on: pull_request\n",
    "setup-python in other case": GOOD + f"      - uses: actions/Setup-Python@{PIN}\n",
    "rust-cache in other case": GOOD + f"      - uses: swatinem/rust-cache@{PIN}\n",
    "another cache action": GOOD + f"      - uses: mozilla-actions/sccache-action@{PIN}\n",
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
    "FBX_CI_DOCKER_SETTLE_S in the workflow env": GOOD.replace("jobs:\n", "env:\n  FBX_CI_DOCKER_SETTLE_S: '3000'\njobs:\n"),
    "FBX_CI_DOCKER_SETTLE_S in a job env": GOOD.replace("    steps:\n", "    env:\n      FBX_CI_DOCKER_SETTLE_S: '3000'\n    steps:\n"),
    "FBX_CI_DOCKER_SETTLE_S in a step env": GOOD + "      - run: check/ci_cleanup.sh\n        env:\n          FBX_CI_DOCKER_SETTLE_S: '3000'\n",
    "a job-level working directory": GOOD.replace("    steps:\n", "    defaults:\n      run:\n        working-directory: crates\n    steps:\n"),
    "a per-push job on the night runner's label": GOOD.replace("[self-hosted, dl380]", NIGHT),
    "a job with no slot step": GOOD.replace(SLOT, ""),
    "a job whose slot step is not its first run step": GOOD.replace(SLOT, "      - run: check/ci_cleanup.sh\n" + SLOT),
    "a job that sets up Rust before its slot": GOOD.replace(SLOT, f"      - uses: dtolnay/rust-toolchain@{PIN}\n" + SLOT),
    "a second job with no slot step": GOOD + f"  smoke:\n    runs-on: [self-hosted, dl380]\n    steps:\n      - uses: actions/checkout@{PIN}\n      - run: check/docker_smoke.sh\n",
    "the box-wide Cargo home set in a run step": GOOD + '      - run: echo "CARGO_HOME=$HOME/.cache/fbx-ci/cargo" >> "$GITHUB_ENV"\n',
    "the box-wide tool home read in a run step": GOOD + "      - run: ls ~/.cache/fbx-ci/downloads\n",
    "a second slot's tool home read in a run step": GOOD + "      - run: ls ~/.cache/fbx-ci-r2/downloads\n",
    "an agent slot's Cargo home in a job env": GOOD.replace("    steps:\n", "    env:\n      RUSTC_WRAPPER: /home/rahul/.cache/fbx-ci-a1/cargo/bin/sccache\n    steps:\n"),
    "RUSTUP_HOME in a job env": GOOD.replace("    steps:\n", "    env:\n      RUSTUP_HOME: /home/rahul/.cache/fbx-ci/rustup\n    steps:\n"),
    "RUSTUP_HOME in a step env": GOOD + "      - run: cargo test\n        env:\n          RUSTUP_HOME: /srv/rustup\n",
    "CARGO_HOME in the workflow env": GOOD.replace("jobs:\n", "env:\n  CARGO_HOME: /srv/cargo\njobs:\n"),
    "FBX_CI_TOOLS in a job env": GOOD.replace("    steps:\n", "    env:\n      FBX_CI_TOOLS: /srv/tools\n    steps:\n"),
    "FBX_CI_MINIO_DATA in a step env": GOOD + "      - run: check/ci_cleanup.sh\n        env:\n          FBX_CI_MINIO_DATA: /srv/minio\n",
    "a service on a fixed host port and address": GOOD.replace("    steps:\n", PORTS.format("127.0.0.1:55432:5432")),
    "a service on a fixed host port": GOOD.replace("    steps:\n", PORTS.format("55432:5432")),
    "a service on a fixed host port as a number pair": GOOD.replace("    steps:\n", PORTS.format("5432:5432")),
    "a job container on a fixed host port": GOOD.replace("    steps:\n", "    container:\n      image: alpine@sha256:" + "a" * 64 + "\n      ports:\n        - 8080:80\n    steps:\n"),
    "a fixed MinIO port in a run step": GOOD + '      - run: minio server "$d" --address 127.0.0.1:9100\n',
    "a fixed port on localhost in a run step": GOOD + "      - run: curl -sf http://localhost:9100/minio/health/live\n",
    "a fixed port in a job env": GOOD.replace("    steps:\n", "    env:\n      FBX_TEST_S3_ENDPOINT: http://127.0.0.1:9100\n    steps:\n"),
    "a fixed database port in the workflow env": GOOD.replace("jobs:\n", "env:\n  FBX_TEST_DATABASE_URL: postgres://postgres:fbxtest@127.0.0.1:55432/postgres\njobs:\n"),
    "a literal /dev/shm path in a run step": GOOD + "      - run: mkdir -p /dev/shm/minio-data\n",
    "a literal /dev/shm path in a step env": GOOD + "      - run: true\n        env:\n          FBX_MINIO: /dev/shm/minio-data\n",
    "a service on a fixed host port of a bracketed IPv6 address": GOOD.replace("    steps:\n", PORTS.format('"[::1]:55432:5432"')),
    "a service on a fixed host port of an IPv6 address with a protocol": GOOD.replace("    steps:\n", PORTS.format('"[::1]:55432:5432/tcp"')),
    "a service on a fixed host port written as a base-60 number": GOOD.replace("    steps:\n", PORTS.format("2222:22")),
    "a service on a fixed host port range": GOOD.replace("    steps:\n", PORTS.format('"55432-55433:5432"')),
    "a service port in long syntax with a published port": GOOD.replace("    steps:\n", PORTS.format("{target: 5432, published: 55432}")),
    "a service port that does not parse": GOOD.replace("    steps:\n", PORTS.format("postgres")),
    "a service port of an IPv6 address without brackets": GOOD.replace("    steps:\n", PORTS.format('"::1:55432:5432"')),
    "a service publishing a fixed port with --publish in options": GOOD.replace("    steps:\n", OPTIONS.format("--publish 55432:5432")),
    "a service publishing a fixed port with --publish= in options": GOOD.replace("    steps:\n", OPTIONS.format("--publish=55432:5432")),
    "a service publishing a fixed port with -p in options": GOOD.replace("    steps:\n", OPTIONS.format("--health-cmd pg_isready -p 127.0.0.1:55432:5432")),
    "a service publishing a fixed port with -p joined to its value in options": GOOD.replace("    steps:\n", OPTIONS.format("-p55432:5432")),
    "a service publishing a fixed IPv6 port in options": GOOD.replace("    steps:\n", OPTIONS.format("-p '[::1]:55432:5432'")),
    "a service on the host network": GOOD.replace("    steps:\n", OPTIONS.format("--network host")),
    "a service on the host network written with =": GOOD.replace("    steps:\n", OPTIONS.format("--net=host")),
    "a job container publishing a fixed port in options": GOOD.replace("    steps:\n", CONTAINER_OPTIONS.format("--publish 8080:80")),
    "a slot step that is never run": GOOD.replace(SLOT, SLOT + "        if: false\n"),
    "a slot step behind an expression that is false": GOOD.replace(SLOT, SLOT + "        if: ${{ false }}\n"),
    "a slot step whose failure is ignored": GOOD.replace(SLOT, SLOT + "        continue-on-error: true\n"),
    "a slot step with its own env": GOOD.replace(SLOT, SLOT + "        env:\n          HOME: /tmp\n"),
    "a slot step with a time limit of zero": GOOD.replace(SLOT, SLOT + "        timeout-minutes: 0\n"),
    "a slot step with a time limit that is not a number": GOOD.replace(SLOT, SLOT + "        timeout-minutes: ${{ inputs.limit }}\n"),
}

GOOD_VARIANTS = {
    "a MinIO asked for port 0": GOOD + '      - run: minio server "$d" --address 127.0.0.1:0\n',
    "a service with a dynamic host port": GOOD.replace("    steps:\n", PORTS.format('"5432"')),
    "the slot's MinIO data named from its variable": GOOD + '      - run: ls "$FBX_CI_MINIO_DATA"\n',
    "a service with a dynamic host port on an address": GOOD.replace("    steps:\n", PORTS.format('"127.0.0.1::5432"')),
    "a service with a dynamic host port on an IPv6 address": GOOD.replace("    steps:\n", PORTS.format('"[::1]::5432/tcp"')),
    "a service with a container port as a number": GOOD.replace("    steps:\n", PORTS.format("5432")),
    "a service with options that publish nothing": GOOD.replace("    steps:\n", OPTIONS.format("--health-cmd pg_isready --health-retries 30 --shm-size 256m")),
    "a named slot step": GOOD.replace(SLOT, "      - name: this runner's slot\n        run: check/ci_slot.sh\n"),
    "a slot step with a positive time limit": GOOD.replace(SLOT, SLOT + "        timeout-minutes: 1\n"),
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
jobs:
  scan:
    runs-on: [self-hosted, fbx-aux]
    timeout-minutes: 30
    steps:
      - uses: actions/checkout@{PIN}
      - run: check/ci_slot.sh
      - run: true
  file:
    runs-on: [self-hosted, fbx-aux]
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
    "a scheduled workflow on the m93p label": SCHEDULED.replace(AUX, "[self-hosted, fbx-heavy]"),
    "a scheduled workflow on a hosted runner": SCHEDULED.replace(AUX, "ubuntu-24.04", 1),
    "a scheduled job on the night label no runner has yet": SCHEDULED.replace(AUX, NIGHT, 1),
    "a scheduled filing job on the night label no runner has yet": SCHEDULED.replace(f"  file:\n    runs-on: {AUX}\n", f"  file:\n    runs-on: {NIGHT}\n"),
    "a scheduled job with no slot step": SCHEDULED.replace(SLOT, ""),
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
    "the writer job uses another action": SCHEDULED + "      - uses: taiki-e/install-action@" + PIN + "\n",
    "the writer job checks out an action by tag": SCHEDULED.replace("    steps:\n      - uses: actions/checkout@" + PIN + "\n      - run: python3", "    steps:\n      - uses: actions/checkout@v6\n      - run: python3"),
    "the writer job in a container": SCHEDULED.replace("    timeout-minutes: 10\n", "    timeout-minutes: 10\n    container: alpine@sha256:" + "a" * 64 + "\n"),
    "the writer job with a service": SCHEDULED.replace("    timeout-minutes: 10\n", "    timeout-minutes: 10\n    services:\n      db:\n        image: postgres@sha256:" + "b" * 64 + "\n"),
    "a dispatch-only workflow with no concurrency group": DISPATCH_ONLY.replace("concurrency:\n  group: daily-audit\n  cancel-in-progress: false\n", ""),
    "a dispatch-only workflow with write at the top": DISPATCH_ONLY.replace("permissions:\n  contents: read\nconcurrency", "permissions:\n  contents: read\n  issues: write\nconcurrency"),
    "a dispatch-only workflow on the heavy fleet": DISPATCH_ONLY.replace(AUX, FLEET, 1),
    "the writer job runs the fuzz smoke": SCHEDULED.replace("      - run: python3 -I check/daily_audit.py file\n", "      - run: python3 -I check/fuzz_journal.py smoke\n"),
    "the writer job runs the fuzz run": SCHEDULED.replace("      - run: python3 -I check/daily_audit.py file\n", "      - run: python3 -I check/fuzz_journal.py run out.json\n"),
}

SCHEDULED_READS_DEPLOYMENTS = SCHEDULED.replace("    timeout-minutes: 30\n", "    timeout-minutes: 30\n    permissions:\n      contents: read\n      deployments: read\n")
SCHEDULED_PLANTS["a scheduled job asking for deployments: write"] = SCHEDULED_READS_DEPLOYMENTS.replace("deployments: read", "deployments: write")

FUZZ_FILING = SCHEDULED.replace("      - run: python3 -I check/daily_audit.py file\n", "      - run: python3 -I check/fuzz_journal.py file\n")

ALLS_GREEN = "re-actors/alls-green@b5b5b37504aa4183270bd3d855c52a67f212be35"
GATE_JOBS = "${{ toJSON(needs) }}"
GATE_SKIP_LIST = "${{ join(fromJSON(needs.changes.outputs.skip || '[]'), ',') }}"
GATE_DRAFT_SKIPS = "check,deploy-records"
GATE_SKIPS = "${{ github.event_name == 'pull_request' && github.event.pull_request.draft && '" + GATE_DRAFT_SKIPS + "' || join(fromJSON(needs.changes.outputs.skip || '[]'), ',') }}"
MISSING_DECISION_SKIPS = "${{ github.event_name == 'pull_request' && github.event.pull_request.draft && '" + GATE_DRAFT_SKIPS + "' || join(fromJSON(needs.changes.outputs.skip || '[\"check\",\"deploy-records\"]'), ',') }}"
DRAFT_ON = "${{ always() && github.event_name == 'pull_request' && github.event.pull_request.draft }}"
DRAFT_NOTE = "draft: heavy jobs not run; mark ready for the full run"
PR_TYPES = ["opened", "synchronize", "reopened", "ready_for_review"]
PR_TYPES_YAML = "    types: [opened, synchronize, reopened, ready_for_review]\n"


def decided_if(job, heavy=False):
    skip = "!contains(fromJSON(needs.changes.outputs.skip || '[]'), '" + job + "')"
    if heavy:
        return "${{ (github.event_name != 'pull_request' || !github.event.pull_request.draft) && " + skip + " }}"
    return "${{ " + skip + " }}"


DECIDE = 'check/ci_changes.sh "$GITHUB_EVENT_NAME" "$BASE" "$HEAD"'
GATE_NEEDS = "needs: [changes, docs, check, deploy-records]"

GATED = f"""
on:
  pull_request:
{PR_TYPES_YAML}  push:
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
jobs:
  changes:
    runs-on: [self-hosted, fbx-light]
    timeout-minutes: 10
    outputs:
      skip: ${{{{ steps.decide.outputs.skip }}}}
    steps:
      - uses: actions/checkout@{PIN}
        with:
          fetch-depth: 0
          persist-credentials: false
      - run: check/ci_slot.sh
      - name: decide
        id: decide
        env:
          BASE: ${{{{ github.event.pull_request.base.sha }}}}
          HEAD: ${{{{ github.event.pull_request.head.sha }}}}
        run: {DECIDE}
  docs:
    runs-on: [self-hosted, fbx-light]
    timeout-minutes: 15
    steps:
      - uses: actions/checkout@{PIN}
      - run: check/ci_slot.sh
      - run: python3 check/repodocs.py check
  deploy-records:
    needs: changes
    if: {decided_if('deploy-records', True)}
    runs-on: [self-hosted, fbx-aux]
    timeout-minutes: 50
    env:
      CARGO_BUILD_JOBS: "2"
    steps:
      - uses: actions/checkout@{PIN}
      - run: check/ci_slot.sh
      - run: check/pilot_deploy.sh
  ci-gate:
    {GATE_NEEDS}
    if: always()
    runs-on: [self-hosted, fbx-light]
    timeout-minutes: 5
    steps:
      - uses: actions/checkout@{PIN}
        with:
          persist-credentials: false
      - run: check/ci_slot.sh
      - name: python for alls-green
        run: |
          mkdir -p "$RUNNER_TEMP/python-link"
          ln -sf /usr/bin/python3 "$RUNNER_TEMP/python-link/python"
          echo "$RUNNER_TEMP/python-link" >> "$GITHUB_PATH"
      - uses: {ALLS_GREEN}
        with:
          jobs: {GATE_JOBS}
          allowed-skips: {GATE_SKIPS}
      - name: a draft run leaves the heavy jobs out and does not pass the gate
        if: {DRAFT_ON}
        run: |
          echo "{DRAFT_NOTE}" >> "$GITHUB_STEP_SUMMARY"
          exit 1
  check:
    needs: changes
    if: {decided_if('check', True)}
    runs-on: [self-hosted, dl380]
    timeout-minutes: 45
    env:
      CARGO_BUILD_JOBS: "6"
    steps:
      - uses: actions/checkout@{PIN}
      - run: check/ci_slot.sh
      - run: true
"""

CHECK_IF = f"    needs: changes\n    if: {decided_if('check', True)}\n"
RECORDS_IF = f"    if: {decided_if('deploy-records', True)}\n"
LINK = "      - name: python for alls-green\n        run: |\n          mkdir -p \"$RUNNER_TEMP/python-link\"\n          ln -sf /usr/bin/python3 \"$RUNNER_TEMP/python-link/python\"\n          echo \"$RUNNER_TEMP/python-link\" >> \"$GITHUB_PATH\"\n"
DRAFT_STEP = "      - name: a draft run leaves the heavy jobs out and does not pass the gate\n        if: " + DRAFT_ON + "\n        run: |\n          echo \"" + DRAFT_NOTE + "\" >> \"$GITHUB_STEP_SUMMARY\"\n          exit 1\n"
DECIDE_STEP = "      - name: decide\n        id: decide\n        env:\n          BASE: ${{ github.event.pull_request.base.sha }}\n          HEAD: ${{ github.event.pull_request.head.sha }}\n        run: " + DECIDE + "\n"

GATED_PLANTS = {
    "ci-gate without a job it must wait for": GATED.replace(GATE_NEEDS, "needs: [changes, docs, deploy-records]"),
    "ci-gate without docs": GATED.replace(GATE_NEEDS, "needs: [changes, check, deploy-records]"),
    "ci-gate waiting on a job that does not exist": GATED.replace(GATE_NEEDS, "needs: [changes, docs, check, deploy-records, smoke]"),
    "ci-gate without if: always()": GATED.replace("    if: always()\n", ""),
    "ci-gate with if: success()": GATED.replace("if: always()", "if: success()"),
    "ci-gate with if: !cancelled()": GATED.replace("if: always()", "if: ${{ !cancelled() }}"),
    "ci-gate with a static allowed-skips": GATED.replace(GATE_SKIPS, "deploy-records"),
    "ci-gate allowing check to be skipped on every event": GATED.replace(GATE_SKIPS, "${{ join(fromJSON(needs.changes.outputs.skip || '[]'), ',') }},check"),
    "ci-gate allowing every job to be skipped when the decision is missing": GATED.replace(GATE_SKIPS, MISSING_DECISION_SKIPS),
    "ci-gate allowing failures": GATED.replace(f"          allowed-skips: {GATE_SKIPS}\n", f"          allowed-skips: {GATE_SKIPS}\n          allowed-failures: check\n"),
    "ci-gate on a draft allows every job to be skipped": GATED.replace(GATE_SKIPS, GATE_SKIP_LIST),
    "ci-gate on a draft allows only some of the heavy jobs to be skipped": GATED.replace(GATE_SKIPS, GATE_SKIPS.replace(GATE_DRAFT_SKIPS, "deploy-records")),
    "ci-gate on a draft forgets the note that the heavy jobs did not run": GATED.replace(DRAFT_STEP, ""),
    "the draft note without a failing exit, so a draft reports the gate green": GATED.replace(DRAFT_STEP, DRAFT_STEP.replace("          exit 1\n", "")),
    "the draft note with other words": GATED.replace(DRAFT_NOTE, "draft: heavy jobs ran"),
    "the draft note without its draft condition": GATED.replace("        if: " + DRAFT_ON + "\n", ""),
    "the draft note running on a ready pull request": GATED.replace("        if: " + DRAFT_ON + "\n", "        if: always()\n"),
    "a pull request trigger with no ready_for_review type": GATED.replace(PR_TYPES_YAML, "    types: [opened, synchronize, reopened]\n"),
    "a pull request trigger with no types": GATED.replace(PR_TYPES_YAML, ""),
    "ci-gate on alls-green by tag": GATED.replace(ALLS_GREEN, "re-actors/alls-green@v1.3.0"),
    "ci-gate on alls-green at another commit": GATED.replace(ALLS_GREEN, "re-actors/alls-green@" + "a" * 40),
    "ci-gate on another action": GATED.replace(ALLS_GREEN, "someone/all-green@b5b5b37504aa4183270bd3d855c52a67f212be35"),
    "ci-gate with jobs from a subset": GATED.replace(GATE_JOBS, "${{ toJSON(needs.check) }}"),
    "ci-gate with an extra step": GATED.replace("      - uses: " + ALLS_GREEN, "      - run: exit 0\n      - uses: " + ALLS_GREEN),
    "ci-gate without its checkout, so the step shell is missing": GATED.replace("      - uses: actions/checkout@" + PIN + "\n        with:\n          persist-credentials: false\n" + SLOT + LINK, SLOT + LINK),
    "ci-gate without its slot step": GATED.replace("          persist-credentials: false\n" + SLOT + LINK, "          persist-credentials: false\n" + LINK),
    "ci-gate with its slot step after the python link": GATED.replace(SLOT + LINK, LINK + SLOT),
    "ci-gate with a second slot step in place of the python link": GATED.replace(LINK, SLOT),
    "ci-gate with no gate step": GATED.replace("      - uses: " + ALLS_GREEN + "\n        with:\n          jobs: " + GATE_JOBS + "\n          allowed-skips: " + GATE_SKIPS + "\n", ""),
    "ci-gate whose alls-green step may fail": GATED.replace("      - uses: " + ALLS_GREEN, "      - continue-on-error: true\n        uses: " + ALLS_GREEN),
    "check with a push-only if": GATED.replace(CHECK_IF, "    needs: changes\n    if: github.event_name == 'push'\n"),
    "check with no if": GATED.replace(CHECK_IF, "    needs: changes\n"),
    "check with if: always(), so a failed decision still runs it and a skip is not the decision's": GATED.replace(CHECK_IF, "    needs: changes\n    if: always()\n"),
    "check skipped by another job's decision": GATED.replace(CHECK_IF, f"    needs: changes\n    if: {decided_if('deploy-records', True)}\n"),
    "check skipped on a missing decision": GATED.replace(CHECK_IF, "    needs: changes\n    if: ${{ contains(needs.changes.outputs.skip, 'run-check') }}\n"),
    "check without needs changes": GATED.replace(CHECK_IF, f"    if: {decided_if('check', True)}\n"),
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
    "changes without its slot step": GATED.replace("          persist-credentials: false\n" + SLOT + DECIDE_STEP, "          persist-credentials: false\n" + DECIDE_STEP),
    "changes with its slot step after its decision": GATED.replace(SLOT + DECIDE_STEP, DECIDE_STEP + SLOT),
    "changes with an extra step": GATED.replace(SLOT + DECIDE_STEP, SLOT + "      - run: exit 0\n" + DECIDE_STEP),
    "changes with an if": GATED.replace("  changes:\n    runs-on:", "  changes:\n    if: github.event_name == 'pull_request'\n    runs-on:"),
    "changes with its output from another step": GATED.replace("steps.decide.outputs.skip", "steps.other.outputs.skip"),
    "changes with the old deploy output": GATED.replace("      skip: ${{ steps.decide.outputs.skip }}\n", "      deploy: ${{ steps.decide.outputs.deploy }}\n"),
    "no changes job": GATED.replace("  changes:\n", "  changes-renamed:\n"),
    "a gated workflow job with no time limit": GATED.replace("    timeout-minutes: 50\n", ""),
    "a gated workflow job asking for permissions": GATED.replace("    timeout-minutes: 45\n", "    timeout-minutes: 45\n    permissions:\n      contents: read\n"),
    "a gated scheduled workflow with no concurrency group": GATED.replace("concurrency:\n  group: ci-${{ github.event_name }}-${{ github.ref }}\n", "concurrency:\n"),
    "a gated scheduled workflow with write at the top": GATED.replace("permissions:\n  contents: read\nconcurrency", "permissions:\n  contents: write\nconcurrency"),
    "a gated scheduled workflow with a schedule entry in a time zone": GATED.replace('    - cron: "17 23 * * *"\n', '    - cron: "17 23 * * *"\n      timezone: Asia/Kolkata\n'),
}

DOCS_STEPS = "      - run: python3 check/repodocs.py check\n"
LANE_PLANTS = {
    "deploy-records on the heavy fleet, where it holds a heavy runner for an offline suite": GATED.replace("    if: " + decided_if("deploy-records", True) + "\n    runs-on: " + AUX, "    if: " + decided_if("deploy-records", True) + "\n    runs-on: " + FLEET),
    "check on the aux lane, beside other jobs it would starve or be starved by": GATED.replace("    if: " + decided_if("check", True) + "\n    runs-on: " + FLEET, "    if: " + decided_if("check", True) + "\n    runs-on: " + AUX),
    "an aux job with no cargo cap": GATED.replace("    timeout-minutes: 50\n    env:\n      CARGO_BUILD_JOBS: \"2\"\n", "    timeout-minutes: 50\n"),
    "an aux job with a cargo cap above 2": GATED.replace('CARGO_BUILD_JOBS: "2"', 'CARGO_BUILD_JOBS: "8"'),
    "a heavy job with no cargo cap": GATED.replace("    timeout-minutes: 45\n    env:\n      CARGO_BUILD_JOBS: \"6\"\n", "    timeout-minutes: 45\n"),
    "a heavy job with a cargo cap above 6": GATED.replace('CARGO_BUILD_JOBS: "6"', 'CARGO_BUILD_JOBS: "16"'),
    "a heavy job with a cargo cap that is not a number": GATED.replace('CARGO_BUILD_JOBS: "6"', 'CARGO_BUILD_JOBS: "${{ inputs.jobs }}"'),
    "a scheduled workflow on the heavy fleet, where a 4 h fuzz run holds a heavy runner": SCHEDULED.replace(AUX, FLEET, 1),
}

LIGHT_PLANTS = {
    "changes on the heavy fleet, where it waits behind heavy jobs": GATED.replace("  changes:\n    runs-on: " + LIGHT, "  changes:\n    runs-on: " + FLEET),
    "docs on the heavy fleet": GATED.replace("  docs:\n    runs-on: " + LIGHT, "  docs:\n    runs-on: " + FLEET),
    "ci-gate on the heavy fleet": GATED.replace("    if: always()\n    runs-on: " + LIGHT, "    if: always()\n    runs-on: " + FLEET),
    "a light job also labelled for the heavy fleet": GATED.replace("  docs:\n    runs-on: " + LIGHT, "  docs:\n    runs-on: [self-hosted, fbx-light, dl380]"),
    "a light job on the light label alone, which the heavy runners could match": GATED.replace("  docs:\n    runs-on: " + LIGHT, "  docs:\n    runs-on: [fbx-light]"),
    "check on the light lane": GATED.replace("    if: " + decided_if("check", True) + "\n    runs-on: " + FLEET,
                                             "    if: " + decided_if("check", True) + "\n    runs-on: " + LIGHT),
    "deploy-records on the light lane": GATED.replace("    if: " + decided_if("deploy-records", True) + "\n    runs-on: " + AUX,
                                                       "    if: " + decided_if("deploy-records", True) + "\n    runs-on: " + LIGHT),
    "a light job that runs cargo": GATED.replace(DOCS_STEPS, DOCS_STEPS + "      - run: cargo test --workspace --locked\n"),
    "a light job that runs cargo through its toolchain name": GATED.replace(DOCS_STEPS, DOCS_STEPS + "      - run: cargo +1.96.0 clippy --workspace\n"),
    "a light job that runs docker": GATED.replace(DOCS_STEPS, DOCS_STEPS + "      - run: docker build -t x .\n"),
    "a light job that starts the test environment": GATED.replace(DOCS_STEPS, DOCS_STEPS + '      - run: env_out="$(check/test_env.sh)"\n'),
    "a light job that runs the Docker smoke": GATED.replace(DOCS_STEPS, DOCS_STEPS + "      - run: check/docker_smoke.sh\n"),
    "a light job that runs an offline deployment suite": GATED.replace(DOCS_STEPS, DOCS_STEPS + "      - run: check/pilot_deploy.sh\n"),
    "a light job that runs the browser suite": GATED.replace(DOCS_STEPS, DOCS_STEPS + "      - run: python3 -I check/page_e2e.py main-check\n"),
    "a light job with a service": GATED.replace("  docs:\n    runs-on: " + LIGHT + "\n    timeout-minutes: 15\n",
        "  docs:\n    runs-on: " + LIGHT + "\n    timeout-minutes: 15\n    services:\n      postgres:\n        image: postgres:17.6@sha256:" + "b" * 64 + "\n"),
    "a light job in a container": GATED.replace("  docs:\n    runs-on: " + LIGHT + "\n    timeout-minutes: 15\n",
        "  docs:\n    runs-on: " + LIGHT + "\n    timeout-minutes: 15\n    container: alpine@sha256:" + "a" * 64 + "\n"),
    "a light job installing cargo tools": GATED.replace(DOCS_STEPS, DOCS_STEPS + "      - uses: taiki-e/install-action@" + PIN + "\n"),
    "a light job using a docker action": GATED.replace(DOCS_STEPS, DOCS_STEPS + "      - uses: docker://alpine@sha256:" + "a" * 64 + "\n"),
    "a scheduled workflow on the light lane": SCHEDULED.replace(AUX, LIGHT, 1),
}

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
TABLE_HELD = TABLE.replace('deploy = ["deploy-records"]', "deploy = []").replace("main = [", 'scheduled = ["deploy-records"]\nmain = [')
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

CRATE_JOBS = ["check", "docker-smoke", "page-main", "page-funds", "deploy-cert", "fuzz-smoke"]
REAL_WORKFLOW = (HERE.parent / ".github" / "workflows" / "ci.yml").read_text()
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
HOSTED_TOOLS = "/home/runner/.cache/fbx-ci"
HOSTED_ON = 'on:\n  push:\n    branches: ["gha/**"]\n'
HOSTED = f"""{HOSTED_ON}permissions:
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
    runs-on: ubuntu-24.04
    timeout-minutes: 90
    steps:
      - uses: actions/checkout@{PIN}
      - uses: actions/cache@{PIN}
      - run: check/ci_tools.sh
      - uses: Swatinem/rust-cache@{PIN}
      - run: cargo +1.96.0 test -p fbx-io --locked
"""
ONLY_GHA = "may run only on push to branches ['gha/**']"
HOSTED_RUNNER = "not 'ubuntu-24.04'"

HOSTED_PLANTS = {
    "a hosted workflow that also runs on pull requests": (HOSTED.replace(HOSTED_ON, HOSTED_ON + "  pull_request:\n"), ONLY_GHA),
    "a hosted workflow that runs on pull_request_target": (HOSTED.replace(HOSTED_ON, HOSTED_ON + "  pull_request_target:\n"), ONLY_GHA),
    "a hosted workflow that also runs on a push to main": (HOSTED.replace('["gha/**"]', '["gha/**", main]'), ONLY_GHA),
    "a hosted workflow that runs on every push": (HOSTED.replace(HOSTED_ON, "on: push\n"), ONLY_GHA),
    "a hosted workflow that runs on a push to any branch but main": (HOSTED.replace('branches: ["gha/**"]', 'branches-ignore: [main]'), ONLY_GHA),
    "a hosted workflow that also runs on tags": (HOSTED.replace('    branches: ["gha/**"]\n', '    branches: ["gha/**"]\n    tags: ["v*"]\n'), ONLY_GHA),
    "a hosted workflow that can be started by hand": (HOSTED.replace(HOSTED_ON, HOSTED_ON + "  workflow_dispatch:\n"), ONLY_GHA),
    "a hosted workflow that is called by another": (HOSTED.replace(HOSTED_ON, HOSTED_ON + "  workflow_call:\n"), ONLY_GHA),
    "a hosted workflow with an action pinned to a tag": (HOSTED.replace(f"actions/cache@{PIN}", "actions/cache@v6"), "actions/cache is pinned to 'v6', not a full commit SHA"),
    "a hosted workflow with a cache action pinned to a branch": (HOSTED.replace(f"Swatinem/rust-cache@{PIN}", "Swatinem/rust-cache@v2"), "Swatinem/rust-cache is pinned to 'v2', not a full commit SHA"),
    "a hosted workflow with contents: write": (HOSTED.replace("permissions:\n  contents: read\n", "permissions:\n  contents: write\n"), "top permissions are {'contents': 'write'}, not contents: read"),
    "a hosted workflow with write-all": (HOSTED.replace("permissions:\n  contents: read\n", "permissions: write-all\n"), "top permissions are 'write-all', not contents: read"),
    "a hosted workflow with no top permissions": (HOSTED.replace("permissions:\n  contents: read\n", ""), "top permissions are None, not contents: read"),
    "a hosted workflow with a second grant": (HOSTED.replace("permissions:\n  contents: read\n", "permissions:\n  contents: read\n  pull-requests: write\n"), "not contents: read"),
    "a hosted job asking for permissions": (HOSTED.replace("    timeout-minutes: 90\n", "    timeout-minutes: 90\n    permissions:\n      contents: read\n"), "a hosted job may not ask for permissions"),
    "a hosted job on the fleet's label, where it would run without its slot": (HOSTED.replace("runs-on: ubuntu-24.04", "runs-on: [self-hosted, dl380]"), HOSTED_RUNNER),
    "a hosted job on the latest image": (HOSTED.replace("runs-on: ubuntu-24.04", "runs-on: ubuntu-latest"), HOSTED_RUNNER),
    "a hosted job using another cache action": (HOSTED + f"      - uses: mozilla-actions/sccache-action@{PIN}\n", "keeps state in a cache this repo does not use"),
    "a hosted job using the cache restore action": (HOSTED + f"      - uses: actions/cache/restore@{PIN}\n", "keeps state in a cache this repo does not use"),
    "a hosted job using a setup action": (HOSTED + f"      - uses: actions/setup-python@{PIN}\n", "is a setup action"),
    "a hosted workflow naming another tool home": (HOSTED.replace(f"FBX_CI_TOOLS: {HOSTED_TOOLS}", "FBX_CI_TOOLS: /srv/tools"), f"env FBX_CI_TOOLS is '/srv/tools', not {HOSTED_TOOLS!r}"),
    "a hosted job setting the tool home": (HOSTED.replace("    timeout-minutes: 90\n", f"    timeout-minutes: 90\n    env:\n      FBX_CI_TOOLS: {HOSTED_TOOLS}\n"), "env sets FBX_CI_TOOLS, which only check/ci_slot.sh may set"),
    "a hosted workflow setting the Cargo home": (HOSTED.replace(f"  FBX_CI_TOOLS: {HOSTED_TOOLS}\n", f"  FBX_CI_TOOLS: {HOSTED_TOOLS}\n  CARGO_HOME: /srv/cargo\n"), "env sets CARGO_HOME, which only check/ci_slot.sh may set"),
    "a hosted job that may fail": (HOSTED.replace("    timeout-minutes: 90\n", "    timeout-minutes: 90\n    continue-on-error: true\n"), "continue-on-error lets a failed job count as passed"),
    "a hosted step that may fail": (HOSTED.replace("      - run: check/ci_tools.sh\n", "      - run: check/ci_tools.sh\n        continue-on-error: true\n"), "continue-on-error lets a failed step count as passed"),
    "a hosted job with no time limit": (HOSTED.replace("    timeout-minutes: 90\n", ""), "timeout-minutes is None, not a positive number"),
    "a hosted workflow with another step shell": (HOSTED.replace(SHELL, "bash -e {0}"), "defaults.run.shell is 'bash -e {0}'"),
}

FLEET_HOSTED_PLANTS = {
    "a self-hosted workflow with a job on a hosted runner label": ("ci", GOOD.replace(FLEET, "ubuntu-24.04"), "runs on 'ubuntu-24.04', not ['self-hosted', 'dl380']"),
    "a self-hosted workflow with a job on the latest hosted image": ("ci", GOOD.replace(FLEET, "ubuntu-latest"), "runs on 'ubuntu-latest', not ['self-hosted', 'dl380']"),
    "the hosted workflow copied under another name": ("hosted-suite-copy", HOSTED, "runs on 'ubuntu-24.04', not ['self-hosted', 'dl380']"),
    "the hosted workflow's cache actions in another workflow": ("ci", GOOD + f"      - uses: Swatinem/rust-cache@{PIN}\n", "Swatinem/rust-cache keeps state in a cache this repo does not use"),
    "the hosted workflow's tool home in another workflow": ("ci", GOOD.replace("jobs:\n", f"env:\n  FBX_CI_TOOLS: {HOSTED_TOOLS}\njobs:\n"), "env sets FBX_CI_TOOLS, which only check/ci_slot.sh may set"),
}

USAGE_NAME = "actions-usage"
USAGE_SHA = "7dcaa0fec3cfc5cac39959067ebc71fe778e9e37"
USAGE_USES = f"gary-quinn/actions-usage@{USAGE_SHA}"
USAGE_REAL = HERE.parent / ".github" / "workflows" / f"{USAGE_NAME}.yml"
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
    "the usage job on the fleet's label": (USAGE.replace("runs-on: ubuntu-24.04", "runs-on: [self-hosted, dl380]"), HOSTED_RUNNER),
    "the usage job on the aux lane": (USAGE.replace("runs-on: ubuntu-24.04", "runs-on: [self-hosted, fbx-aux]"), HOSTED_RUNNER),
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
    "the usage action in the hosted suite": (HOSTED_NAME, HOSTED + f"      - uses: {USAGE_USES}\n", USAGE_ELSEWHERE),
    "the usage workflow copied under another name": ("actions-usage-copy", USAGE, USAGE_ELSEWHERE),
}

DEPLOY_NAME = "deploy-pilot"
DEPLOY_REAL = HERE.parent / ".github" / "workflows" / f"{DEPLOY_NAME}.yml"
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
DEPLOY_MATCH = "could run on the deploy runner, whose only label is 'fbx-deploy'"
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
    "a fleet job asking for the deploy runner": ("ci", GOOD.replace(FLEET, "fbx-deploy"), DEPLOY_ONLY),
    "a fleet job asking for the fleet and the deploy runner": ("ci", GOOD.replace(FLEET, "[self-hosted, fbx-deploy]"), DEPLOY_ONLY),
    "the deploy label in a fleet workflow's env": ("ci", GOOD.replace("jobs:\n", "env:\n  RUNNER: fbx-deploy\njobs:\n"), DEPLOY_ONLY),
    "a job whose runs-on is an empty list": ("ci", GOOD.replace(FLEET, "[]"), DEPLOY_MATCH),
    "a job whose runs-on comes from an expression": ("ci", GOOD.replace(FLEET, "${{ vars.RUNNER }}"), DEPLOY_MATCH),
    "a job whose runs-on label list holds an expression": ("ci", GOOD.replace(FLEET, "[self-hosted, '${{ vars.RUNNER }}']"), DEPLOY_MATCH),
    "a job on a runner group": ("ci", GOOD.replace("    runs-on: [self-hosted, dl380]\n", "    runs-on:\n      group: deployers\n"), DEPLOY_MATCH),
    "a job calling a workflow from another repo": ("ci", GOOD + "  outside:\n    uses: someone/else/.github/workflows/deploy.yml@" + PIN + "\n", "a workflow outside this repo whose jobs could pick the deploy runner"),
    "the hosted suite on the deploy runner": (HOSTED_NAME, HOSTED.replace("runs-on: ubuntu-24.04", "runs-on: fbx-deploy"), DEPLOY_ONLY),
    "the usage report on the deploy runner": (USAGE_NAME, USAGE.replace("runs-on: ubuntu-24.04", "runs-on: fbx-deploy"), DEPLOY_ONLY),
    "the deploy workflow copied under another name": ("deploy-pilot-copy", DEPLOY, DEPLOY_ONLY),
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


def run_tree(workflow, composite, yaml_suffix, tmp, paths=None):
    root = Path(tmp) / "tree"
    if root.exists():
        import shutil
        shutil.rmtree(root)
    (root / ".github" / "workflows").mkdir(parents=True)
    (root / ".github" / "workflows" / f"ci.{yaml_suffix}").write_text(workflow)
    if paths is not None:
        (root / "check").mkdir()
        (root / "check" / "ci_classes.toml").write_text(paths)
    if composite is not None:
        (root / ".github" / "actions" / "tools").mkdir(parents=True)
        (root / ".github" / "actions" / "tools" / "action.yml").write_text(composite)
    return subprocess.run([sys.executable, "-I", str(CHECK), "--root", str(root)], capture_output=True, text=True)


def run(text, tmp, name):
    path = Path(tmp) / f"{name}.yml"
    path.write_text(text)
    return subprocess.run([sys.executable, "-I", str(CHECK), str(path)], capture_output=True, text=True)


def labels_of(job):
    runs = job.get("runs-on")
    return [str(label) for label in runs] if isinstance(runs, list) else [str(runs)]


def heavy_jobs(workflow):
    return [job_id for job_id, job in workflow["jobs"].items() if set(labels_of(job)) & {"dl380", "fbx-aux"}]


def light_jobs(workflow):
    return [job_id for job_id, job in workflow["jobs"].items() if labels_of(job) == ["self-hosted", "fbx-light"]]


def run_condition(text, event_name, draft, skip="[]"):
    expr = text.strip()
    if expr == "always()":
        return True
    if expr.startswith("${{") and expr.endswith("}}"):
        expr = expr[3:-2].strip()
    expr = expr.replace("always()", "True").replace("&&", " and ").replace("||", " or ")
    expr = re.sub(r"(?<![!<>=])!(?!=)", " not ", expr)
    expr = expr.replace("github.event_name", "_event")
    expr = expr.replace("github.event.pull_request.draft", "_draft")
    expr = expr.replace("needs.changes.outputs.skip", "_skip")
    expr = expr.replace("fromJSON(", "_fromJSON(").replace("contains(", "_contains(")
    expr = expr.replace("join(", "_join(").replace("toJSON(", "_toJSON(")
    scope = {
        "__builtins__": {},
        "_event": event_name,
        "_draft": draft,
        "_skip": skip,
        "_fromJSON": json.loads,
        "_toJSON": json.dumps,
        "_contains": lambda haystack, needle: needle in haystack,
        "_join": lambda items, sep: sep.join(items),
    }
    return eval(expr, scope)


def job_runs(job, event_name, draft, skip="[]"):
    condition = job.get("if")
    return True if condition is None else bool(run_condition(str(condition), event_name, draft, skip))


def outcome_draft_pull_request_skips_every_heavy_job(tmp):
    workflow = yaml.safe_load(REAL_WORKFLOW)
    problems = []
    for job_id in heavy_jobs(workflow):
        if job_runs(workflow["jobs"][job_id], "pull_request", True):
            problems.append(f"heavy job {job_id} runs on labels {labels_of(workflow['jobs'][job_id])}")
    for job_id in light_jobs(workflow):
        if not job_runs(workflow["jobs"][job_id], "pull_request", True):
            problems.append(f"light job {job_id} is skipped on a draft")
    return problems


def outcome_ready_pull_request_runs_every_job(tmp):
    workflow = yaml.safe_load(REAL_WORKFLOW)
    return [f"job {job_id} is skipped on a ready pull request"
            for job_id, job in workflow["jobs"].items() if not job_runs(job, "pull_request", False)]


def outcome_marking_ready_starts_a_run(tmp):
    workflow = yaml.safe_load(REAL_WORKFLOW)
    on = workflow.get("on", workflow.get(True)) or {}
    trigger = on.get("pull_request")
    types = trigger.get("types") if isinstance(trigger, dict) else None
    if types != PR_TYPES:
        return [f"pull_request types are {types!r}, not {PR_TYPES!r}"]
    return []


def outcome_push_to_main_runs_every_job(tmp):
    workflow = yaml.safe_load(REAL_WORKFLOW)
    return [f"job {job_id} is skipped on a push to main"
            for job_id, job in workflow["jobs"].items() if not job_runs(job, "push", None)]


def outcome_gate_on_a_draft_says_the_heavy_jobs_did_not_run(tmp):
    workflow = yaml.safe_load(REAL_WORKFLOW)
    gate = (workflow.get("jobs") or {}).get("ci-gate") or {}
    steps = gate.get("steps") or []
    problems = []
    verdict = next((step for step in steps if isinstance(step, dict)
                    and str(step.get("uses", "")).partition("@")[0] == "re-actors/alls-green"), None)
    if verdict is None:
        problems.append("ci-gate has no alls-green step")
    else:
        allowed = (verdict.get("with") or {}).get("allowed-skips")
        if not isinstance(allowed, str):
            problems.append(f"ci-gate allowed-skips is {allowed!r}")
        else:
            heavy = sorted(heavy_jobs(workflow))
            draft_skips = sorted(name for name in str(run_condition(allowed, "pull_request", True)).split(",") if name)
            if draft_skips != heavy:
                problems.append(f"on a draft allowed-skips is {draft_skips}, not every heavy job {heavy}")
            ready_skips = str(run_condition(allowed, "pull_request", False))
            if ready_skips:
                problems.append(f"on a ready pull request allowed-skips is {ready_skips!r}, not empty")
    note = next((step for step in steps if isinstance(step, dict) and DRAFT_NOTE in str(step.get("run", ""))), None)
    if note is None:
        problems.append(f"ci-gate has no step saying {DRAFT_NOTE!r}")
    else:
        condition = note.get("if")
        if condition is None or not run_condition(str(condition), "pull_request", True):
            problems.append(f"the draft note does not run on a draft: {condition!r}")
        elif run_condition(str(condition), "pull_request", False) or run_condition(str(condition), "push", None):
            problems.append(f"the draft note also runs outside a draft: {condition!r}")
        text = str(note.get("run", ""))
        if "$GITHUB_STEP_SUMMARY" not in text:
            problems.append("the draft note is not written to the step summary")
        if not re.search(r"^\s*exit\s+[1-9][0-9]*\s*$", text, re.M):
            problems.append("the draft note does not fail the gate, so a draft's green result could stand as merge evidence before the ready run finishes")
    return problems


def outcome_layout_check_refuses_a_heavy_job_without_the_draft_condition(tmp):
    workflow = yaml.safe_load(REAL_WORKFLOW)
    for job_id in heavy_jobs(workflow):
        old = decided_if(job_id, True)
        if old in REAL_WORKFLOW:
            planted = REAL_WORKFLOW.replace(old, decided_if(job_id, False), 1)
            r = run_tree(planted, None, "yml", tmp, REAL_TABLE)
            if r.returncode == 0:
                return [f"a heavy job {job_id} without the draft condition is accepted"]
            if "draft" not in r.stdout:
                return [f"the refusal does not name the draft condition: {r.stdout[:200]}"]
            return []
    return ["no heavy job carries the draft condition to remove"]


OUTCOMES = [
    ("a_draft_pull_request_skips_every_heavy_job", outcome_draft_pull_request_skips_every_heavy_job),
    ("a_ready_pull_request_runs_every_job", outcome_ready_pull_request_runs_every_job),
    ("marking_ready_starts_a_run", outcome_marking_ready_starts_a_run),
    ("a_push_to_main_runs_every_job", outcome_push_to_main_runs_every_job),
    ("the_gate_on_a_draft_says_the_heavy_jobs_did_not_run", outcome_gate_on_a_draft_says_the_heavy_jobs_did_not_run),
    ("the_layout_check_refuses_a_heavy_job_without_the_draft_condition", outcome_layout_check_refuses_a_heavy_job_without_the_draft_condition),
]


def main():
    fails = 0
    with tempfile.TemporaryDirectory() as tmp:
        good = run(GOOD, tmp, "good")
        if good.returncode != 0:
            fails += 1
            print(f"FAIL a fleet workflow is refused: {good.stdout}{good.stderr}")
        for i, (what, text) in enumerate(PLANTS.items()):
            r = run(text, tmp, f"plant{i}")
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
        pinned = "alpine@sha256:" + "a" * 64
        good_tree = run_tree(
            GOOD.replace("    steps:\n", f"    container: {pinned}\n    services:\n      postgres:\n        image: postgres:17.6@sha256:{'b' * 64}\n    steps:\n")
            + f"      - uses: docker://{pinned}\n      - uses: ./.github/actions/tools\n",
            COMPOSITE_GOOD,
            "yml",
            tmp,
        )
        if good_tree.returncode != 0:
            fails += 1
            print(f"FAIL a fleet tree with pinned images and a clean composite action is refused: {good_tree.stdout}{good_tree.stderr}")
        for i, (what, text) in enumerate(GOOD_VARIANTS.items()):
            r = run(text, tmp, f"variant{i}")
            if r.returncode != 0:
                fails += 1
                print(f"FAIL {what} is refused: {r.stdout}{r.stderr}")
        scheduled = run(SCHEDULED, tmp, "scheduled")
        if scheduled.returncode != 0:
            fails += 1
            print(f"FAIL a scheduled workflow on the DL380s is refused: {scheduled.stdout}{scheduled.stderr}")
        dispatch_only = run(DISPATCH_ONLY, tmp, "dispatch-only")
        if dispatch_only.returncode != 0:
            fails += 1
            print(f"FAIL a dispatch-only workflow on the DL380s is refused: {dispatch_only.stdout}{dispatch_only.stderr}")
        for i, (what, text) in enumerate(SCHEDULED_PLANTS.items()):
            r = run(text, tmp, f"scheduled{i}")
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
        fuzz = run(FUZZ_FILING, tmp, "fuzz-filing")
        if fuzz.returncode != 0:
            fails += 1
            print(f"FAIL a scheduled workflow whose writer job files fuzz crashes is refused: {fuzz.stdout}{fuzz.stderr}")
        hidden = run_tree(GOOD.replace("[self-hosted, dl380]", "ubuntu-24.04"), None, "yaml", tmp)
        if hidden.returncode == 0:
            fails += 1
            print("FAIL a hosted job in a .yaml workflow is taken")
        for what, text in COMPOSITE_PLANTS.items():
            r = run_tree(GOOD, text, "yml", tmp)
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
        gated = run_tree(GATED, None, "yml", tmp, TABLE)
        if gated.returncode != 0:
            fails += 1
            print(f"FAIL a gated pull request workflow with its class table is refused: {gated.stdout}{gated.stderr}")
        held = run_tree(GATED_HELD, None, "yml", tmp, TABLE_HELD)
        if held.returncode != 0:
            fails += 1
            print(f"FAIL a scheduled-class gated job reading contents and deployments is refused: {held.stdout}{held.stderr}")
        for what, (text, table) in GATED_HELD_PLANTS.items():
            r = run_tree(text, None, "yml", tmp, table)
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
        reads = run(SCHEDULED_READS_DEPLOYMENTS, tmp, "scheduled-deployments")
        if reads.returncode != 0:
            fails += 1
            print(f"FAIL a scheduled job reading contents and deployments is refused: {reads.stdout}{reads.stderr}")
        for what, text in GATED_PLANTS.items():
            r = run_tree(text, None, "yml", tmp, TABLE)
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
        for what, text in LANE_PLANTS.items():
            if text in (GATED, SCHEDULED):
                fails += 1
                print(f"FAIL the plant {what!r} changes nothing")
            r = run_tree(text, None, "yml", tmp, TABLE) if text.startswith(GATED[:20]) else run(text, tmp, "lane")
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
        for what, text in LIGHT_PLANTS.items():
            if text in (GATED, SCHEDULED):
                fails += 1
                print(f"FAIL the plant {what!r} changes nothing")
            r = run_tree(text, None, "yml", tmp, TABLE)
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
        for what, table in TABLE_PLANTS.items():
            r = run_tree(GATED, None, "yml", tmp, table)
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
        r = run_tree(GATED, None, "yml", tmp)
        if r.returncode == 0:
            fails += 1
            print("FAIL a gated workflow with no class table is taken")
        r = run_tree(REAL_WORKFLOW, None, "yml", tmp, REAL_TABLE)
        if r.returncode != 0:
            fails += 1
            print(f"FAIL the repo's workflow with its class table is refused: {r.stdout}{r.stderr}")
        for what, table in CRATE_PLANTS.items():
            if table == REAL_TABLE:
                fails += 1
                print(f"FAIL the plant {what!r} changes nothing")
                continue
            r = run_tree(REAL_WORKFLOW, None, "yml", tmp, table)
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
        hosted = run(HOSTED, tmp, HOSTED_NAME)
        if hosted.returncode != 0:
            fails += 1
            print(f"FAIL a hosted workflow on push to gha/** is refused: {hosted.stdout}{hosted.stderr}")
        for what, (text, why) in HOSTED_PLANTS.items():
            if text == HOSTED:
                fails += 1
                print(f"FAIL the plant {what!r} changes nothing")
                continue
            r = run(text, tmp, HOSTED_NAME)
            if r.returncode == 0 or why not in r.stdout:
                fails += 1
                print(f"FAIL {what} is not refused for {why!r}: exit {r.returncode}: {r.stdout}{r.stderr}")
        for what, (name, text, why) in FLEET_HOSTED_PLANTS.items():
            r = run(text, tmp, name)
            if r.returncode == 0 or why not in r.stdout:
                fails += 1
                print(f"FAIL {what} is not refused for {why!r}: exit {r.returncode}: {r.stdout}{r.stderr}")
        usage = run(USAGE, tmp, USAGE_NAME)
        if usage.returncode != 0:
            fails += 1
            print(f"FAIL the weekly usage report on a hosted runner is refused: {usage.stdout}{usage.stderr}")
        for what, (text, why) in USAGE_PLANTS.items():
            if text == USAGE:
                fails += 1
                print(f"FAIL the plant {what!r} changes nothing")
                continue
            r = run(text, tmp, USAGE_NAME)
            if r.returncode == 0 or why not in r.stdout:
                fails += 1
                print(f"FAIL {what} is not refused for {why!r}: exit {r.returncode}: {r.stdout}{r.stderr}")
        for what, (name, text, why) in USAGE_ELSEWHERE_PLANTS.items():
            r = run(text, tmp, name)
            if r.returncode == 0 or why not in r.stdout:
                fails += 1
                print(f"FAIL {what} is not refused for {why!r}: exit {r.returncode}: {r.stdout}{r.stderr}")
        deploy = run(DEPLOY, tmp, DEPLOY_NAME)
        if deploy.returncode != 0:
            fails += 1
            print(f"FAIL a deploy workflow on the deploy runner alone is refused: {deploy.stdout}{deploy.stderr}")
        infra = run(INFRA, tmp, "infra-pilot")
        if infra.returncode != 0:
            fails += 1
            print(f"FAIL an infra workflow on a push to main, contents: read at the top and the deploy queue for the workflow is refused: {infra.stdout}{infra.stderr}")
        for what, (text, why) in DEPLOY_PLANTS.items():
            if text == DEPLOY:
                fails += 1
                print(f"FAIL the plant {what!r} changes nothing")
                continue
            r = run(text, tmp, DEPLOY_NAME)
            if r.returncode == 0 or why not in r.stdout:
                fails += 1
                print(f"FAIL {what} is not refused for {why!r}: exit {r.returncode}: {r.stdout}{r.stderr}")
        for what, (name, text, why) in DEPLOY_ELSEWHERE_PLANTS.items():
            r = run(text, tmp, name)
            if r.returncode == 0 or why not in r.stdout:
                fails += 1
                print(f"FAIL {what} is not refused for {why!r}: exit {r.returncode}: {r.stdout}{r.stderr}")
        mine = subprocess.run([sys.executable, "-I", str(CHECK), str(DEPLOY_REAL)], capture_output=True, text=True)
        if mine.returncode != 0:
            fails += 1
            print(f"FAIL the repo's {DEPLOY_REAL.name} is missing or refused: {mine.stdout}{mine.stderr}")
        own = subprocess.run([sys.executable, "-I", str(CHECK), str(USAGE_REAL)], capture_output=True, text=True)
        if own.returncode != 0:
            fails += 1
            print(f"FAIL the repo's {USAGE_REAL.name} is missing or refused: {own.stdout}{own.stderr}")
        real = subprocess.run([sys.executable, "-I", str(CHECK), "--root", str(HERE.parent)], capture_output=True, text=True)
        if real.returncode != 0:
            fails += 1
            print(f"FAIL the repo's own tree is refused: {real.stdout}{real.stderr}")
        for name, outcome in OUTCOMES:
            problems = outcome(tmp)
            if problems:
                fails += len(problems)
                print(f"FAIL {name}: {'; '.join(problems)}")
    if fails:
        sys.exit(f"{fails} failed")
    total = len(PLANTS) + len(SCHEDULED_PLANTS) + len(COMPOSITE_PLANTS) + len(GATED_PLANTS) + len(LANE_PLANTS) + len(LIGHT_PLANTS) + len(TABLE_PLANTS) + len(CRATE_PLANTS) + 2
    print(f"PASS: the CI job check refuses {total} planted workflows, class tables and actions and passes two fleet trees, {len(GOOD_VARIANTS)} workflows that name only dynamic ports and slot paths, a gated pull request tree with its nightly FULL schedule and class table, the repo's own workflow and class table with every crate job in the crate class, a dispatch-only DL380 workflow and two scheduled DL380 workflows, one per filing command; "
          f"it passes a hosted workflow on push to gha/** and refuses {len(HOSTED_PLANTS)} hosted and {len(FLEET_HOSTED_PLANTS)} fleet plants each for its own reason; "
          f"it passes the weekly usage report on {USAGE_USES} and refuses {len(USAGE_PLANTS)} usage plants and {len(USAGE_ELSEWHERE_PLANTS)} uses of it elsewhere each for its own reason, and passes the repo's {USAGE_REAL.name} and the repo's own tree; "
          f"it passes a deploy workflow on the deploy runner alone and the repo's {DEPLOY_REAL.name}, and refuses {len(DEPLOY_PLANTS)} deploy plants and {len(DEPLOY_ELSEWHERE_PLANTS)} other workflows that name or could match the deploy runner, each for its own reason; "
          f"and it checks by outcome {', '.join(name for name, _ in OUTCOMES)}")


if __name__ == "__main__":
    main()
