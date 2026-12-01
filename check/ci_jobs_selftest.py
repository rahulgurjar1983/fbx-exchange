import subprocess
import sys
import tempfile
from pathlib import Path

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
      - run: true
"""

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
    runs-on: [self-hosted, dl380]
    timeout-minutes: 30
    steps:
      - uses: actions/checkout@{PIN}
      - run: true
  file:
    runs-on: [self-hosted, dl380]
    timeout-minutes: 10
    permissions:
      contents: read
      issues: write
    steps:
      - uses: actions/checkout@{PIN}
      - run: python3 -I check/daily_audit.py file
"""

SCHEDULED_PLANTS = {
    "a scheduled workflow that also runs on push": SCHEDULED.replace("  workflow_dispatch:\n", "  workflow_dispatch:\n  push:\n"),
    "a scheduled workflow on the m93p label": SCHEDULED.replace("[self-hosted, dl380]", "[self-hosted, fbx-heavy]"),
    "a scheduled workflow on a hosted runner": SCHEDULED.replace("[self-hosted, dl380]", "ubuntu-24.04", 1),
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
    "a dispatch-only workflow on the DL380s": SCHEDULED.replace('  schedule:\n    - cron: "17 3 * * *"\n', ""),
    "the writer job runs the fuzz smoke": SCHEDULED.replace("      - run: python3 -I check/daily_audit.py file\n", "      - run: python3 -I check/fuzz_journal.py smoke\n"),
    "the writer job runs the fuzz run": SCHEDULED.replace("      - run: python3 -I check/daily_audit.py file\n", "      - run: python3 -I check/fuzz_journal.py run out.json\n"),
}

FUZZ_FILING = SCHEDULED.replace("      - run: python3 -I check/daily_audit.py file\n", "      - run: python3 -I check/fuzz_journal.py file\n")

ALLS_GREEN = "re-actors/alls-green@b5b5b37504aa4183270bd3d855c52a67f212be35"
GATE_JOBS = "${{ toJSON(needs) }}"
GATE_SKIPS = "${{ needs.changes.outputs.deploy == 'skip' && 'deploy-offline' || '' }}"
DECIDED_IF = "needs.changes.outputs.deploy != 'skip'"

GATED = f"""
on:
  pull_request:
  push:
    branches: [main]
permissions:
  contents: read
defaults:
  run:
    shell: {SHELL}
jobs:
  changes:
    runs-on: [self-hosted, dl380]
    timeout-minutes: 10
    outputs:
      deploy: ${{{{ steps.decide.outputs.deploy }}}}
    steps:
      - uses: actions/checkout@{PIN}
        with:
          fetch-depth: 0
          persist-credentials: false
      - name: decide
        id: decide
        env:
          BASE: ${{{{ github.event.pull_request.base.sha }}}}
          HEAD: ${{{{ github.event.pull_request.head.sha }}}}
        run: check/ci_changes.sh "$GITHUB_EVENT_NAME" "$BASE" "$HEAD"
  deploy-offline:
    needs: changes
    if: {DECIDED_IF}
    runs-on: [self-hosted, dl380]
    timeout-minutes: 80
    steps:
      - uses: actions/checkout@{PIN}
      - run: check/pilot_deploy.sh
  ci-gate:
    needs: [changes, check, deploy-offline]
    if: always()
    runs-on: [self-hosted, dl380]
    timeout-minutes: 5
    steps:
      - uses: actions/checkout@{PIN}
        with:
          persist-credentials: false
      - name: python for alls-green
        run: |
          mkdir -p "$RUNNER_TEMP/python-link"
          ln -sf /usr/bin/python3 "$RUNNER_TEMP/python-link/python"
          echo "$RUNNER_TEMP/python-link" >> "$GITHUB_PATH"
      - uses: {ALLS_GREEN}
        with:
          jobs: {GATE_JOBS}
          allowed-skips: {GATE_SKIPS}
  check:
    runs-on: [self-hosted, dl380]
    timeout-minutes: 65
    steps:
      - uses: actions/checkout@{PIN}
      - run: true
"""

GATED_PLANTS = {
    "ci-gate without a job it must wait for": GATED.replace("needs: [changes, check, deploy-offline]", "needs: [changes, deploy-offline]"),
    "ci-gate waiting on a job that does not exist": GATED.replace("needs: [changes, check, deploy-offline]", "needs: [changes, check, deploy-offline, smoke]"),
    "ci-gate without if: always()": GATED.replace("    if: always()\n", ""),
    "ci-gate with if: success()": GATED.replace("if: always()", "if: success()"),
    "ci-gate with if: !cancelled()": GATED.replace("if: always()", "if: ${{ !cancelled() }}"),
    "ci-gate with a static allowed-skips": GATED.replace(GATE_SKIPS, "deploy-offline"),
    "ci-gate allowing check to be skipped": GATED.replace("'deploy-offline' || ''", "'deploy-offline,check' || ''"),
    "ci-gate allowing failures": GATED.replace(f"          allowed-skips: {GATE_SKIPS}\n", f"          allowed-skips: {GATE_SKIPS}\n          allowed-failures: deploy-offline\n"),
    "ci-gate on alls-green by tag": GATED.replace(ALLS_GREEN, "re-actors/alls-green@v1.3.0"),
    "ci-gate on alls-green at another commit": GATED.replace(ALLS_GREEN, "re-actors/alls-green@" + "a" * 40),
    "ci-gate on another action": GATED.replace(ALLS_GREEN, "someone/all-green@b5b5b37504aa4183270bd3d855c52a67f212be35"),
    "ci-gate with jobs from a subset": GATED.replace(GATE_JOBS, "${{ toJSON(needs.check) }}"),
    "ci-gate with an extra step": GATED.replace("      - uses: " + ALLS_GREEN, "      - run: exit 0\n      - uses: " + ALLS_GREEN),
    "ci-gate without its checkout, so the step shell is missing": GATED.replace("      - uses: actions/checkout@" + PIN + "\n        with:\n          persist-credentials: false\n      - name: python", "      - name: python"),
    "ci-gate with no gate step": GATED.replace("      - uses: " + ALLS_GREEN + "\n        with:\n          jobs: " + GATE_JOBS + "\n          allowed-skips: " + GATE_SKIPS + "\n", ""),
    "ci-gate whose alls-green step may fail": GATED.replace("      - uses: " + ALLS_GREEN, "      - continue-on-error: true\n        uses: " + ALLS_GREEN),
    "check with a job-level if": GATED.replace("  check:\n    runs-on:", "  check:\n    if: github.event_name == 'push'\n    runs-on:"),
    "check skipped by the path decision": GATED.replace("  check:\n    runs-on:", f"  check:\n    needs: changes\n    if: {DECIDED_IF}\n    runs-on:"),
    "deploy-offline with if: always()": GATED.replace(f"    if: {DECIDED_IF}\n", "    if: always()\n"),
    "deploy-offline skipped on 'false' rather than 'skip'": GATED.replace(DECIDED_IF, "needs.changes.outputs.deploy == 'run'"),
    "deploy-offline without needs changes": GATED.replace("    needs: changes\n    if:", "    if:"),
    "deploy-offline with no if": GATED.replace(f"    if: {DECIDED_IF}\n", ""),
    "a job that may fail": GATED.replace("  check:\n    runs-on:", "  check:\n    continue-on-error: true\n    runs-on:"),
    "a step that may fail": GATED.replace("      - run: true\n", "      - run: true\n        continue-on-error: true\n"),
    "changes with a shallow checkout": GATED.replace("          fetch-depth: 0\n", "          fetch-depth: 1\n"),
    "changes with no fetch depth": GATED.replace("          fetch-depth: 0\n", ""),
    "changes keeping the token in git": GATED.replace("          fetch-depth: 0\n          persist-credentials: false\n", "          fetch-depth: 0\n"),
    "changes running another command": GATED.replace('run: check/ci_changes.sh "$GITHUB_EVENT_NAME" "$BASE" "$HEAD"', 'run: echo deploy=skip >> "$GITHUB_OUTPUT"'),
    "changes answering after its decision": GATED.replace('run: check/ci_changes.sh "$GITHUB_EVENT_NAME" "$BASE" "$HEAD"', 'run: check/ci_changes.sh "$GITHUB_EVENT_NAME" "$BASE" "$HEAD" || echo deploy=skip >> "$GITHUB_OUTPUT"'),
    "changes comparing with the last push": GATED.replace("github.event.pull_request.base.sha", "github.event.before"),
    "changes with an if": GATED.replace("  changes:\n    runs-on:", "  changes:\n    if: github.event_name == 'pull_request'\n    runs-on:"),
    "changes with its output from another step": GATED.replace("steps.decide.outputs.deploy", "steps.other.outputs.deploy"),
    "no changes job": GATED.replace("  changes:\n", "  changes-renamed:\n"),
    "a gated workflow job with no time limit": GATED.replace("    timeout-minutes: 80\n", ""),
}

PATHS = ".cargo\n.github/workflows/ci.yml\ncheck\ncrates\ndeploy\nCargo.toml\n"
PATH_PLANTS = {
    "an empty path list": "",
    "a path list of blank lines": "\n\n",
    "a path list without the workflow file": PATHS.replace(".github/workflows/ci.yml\n", ""),
    "a path list without crates": PATHS.replace("crates\n", ""),
    "a path list without check": PATHS.replace("check\n", ""),
    "a path list without deploy": PATHS.replace("deploy\n", ""),
    "a path list without .cargo, whose config the exchange build reads": PATHS.replace(".cargo\n", ""),
    "a path list with a glob": PATHS + "docs/*.md\n",
    "a path list with pathspec magic": PATHS + ":(glob)specs\n",
    "a path list naming a path that does not exist": PATHS + "deploy-typo\n",
    "a path list leaving the tree": PATHS + "../outside\n",
    "a path list with an absolute path": PATHS + "/etc\n",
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
}


def run_tree(workflow, composite, yaml_suffix, tmp, paths=None):
    root = Path(tmp) / "tree"
    if root.exists():
        import shutil
        shutil.rmtree(root)
    (root / ".github" / "workflows").mkdir(parents=True)
    (root / ".github" / "workflows" / f"ci.{yaml_suffix}").write_text(workflow)
    if paths is not None:
        for d in ("check", "crates", "deploy"):
            (root / d).mkdir()
        (root / "Cargo.toml").write_text("")
        (root / "check" / "ci_deploy_paths.txt").write_text(paths)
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
        scheduled = run(SCHEDULED, tmp, "scheduled")
        if scheduled.returncode != 0:
            fails += 1
            print(f"FAIL a scheduled workflow on the DL380s is refused: {scheduled.stdout}{scheduled.stderr}")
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
        gated = run_tree(GATED, None, "yml", tmp, PATHS)
        if gated.returncode != 0:
            fails += 1
            print(f"FAIL a gated pull request workflow with its path list is refused: {gated.stdout}{gated.stderr}")
        for what, text in GATED_PLANTS.items():
            r = run_tree(text, None, "yml", tmp, PATHS)
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
        for what, paths in PATH_PLANTS.items():
            r = run_tree(GATED, None, "yml", tmp, paths)
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
        r = run_tree(GATED, None, "yml", tmp)
        if r.returncode == 0:
            fails += 1
            print("FAIL a gated workflow with no path list is taken")
    if fails:
        sys.exit(f"{fails} failed")
    total = len(PLANTS) + len(SCHEDULED_PLANTS) + len(COMPOSITE_PLANTS) + len(GATED_PLANTS) + len(PATH_PLANTS) + 2
    print(f"PASS: the CI job check refuses {total} planted workflows, path lists and actions and passes two fleet trees, a gated pull request tree and two scheduled DL380 workflows, one per filing command")


if __name__ == "__main__":
    main()
