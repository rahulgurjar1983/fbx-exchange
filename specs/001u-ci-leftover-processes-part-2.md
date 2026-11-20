# Spec 1u part 2: a cancelled job leaves nothing behind

Status: draft plan, review round 1; part of #170. Evidence: `~/claude/fbx-next/design-review-2026-11-18/`.

## Why

Run 44641454477 was cancelled in `cargo test` (ci.yml line 113). `cargo` and `tee` lived on with
parent pid 1, the job was ended by force 4 min 58 s later, and its clean-up step never ran. The
next job stopped 5 leftovers, then failed 61 s later: `could not list Docker's containers within
its time bound (exit 124)`; 72 s after that, `docker ps -a` took 33 s (`pr170-proof-part2.txt`).

Runner 2.338.2 (`pr170-proof-next-job.log` line 1; excerpts: `spec1u2-spike-runner-source.txt`) sends
SIGINT to the step's shell pid only, then SIGTERM after 7.5 s, then kills that one pid after 2.5 s
([ProcessInvoker.cs 443-465](https://github.com/actions/runner/blob/v2.338.2/src/Runner.Sdk/ProcessInvoker.cs#L443-L465), [829-870](https://github.com/actions/runner/blob/v2.338.2/src/Runner.Sdk/ProcessInvoker.cs#L829-L870); [ScriptHandler.cs 346](https://github.com/actions/runner/blob/v2.338.2/src/Runner.Worker/Handlers/ScriptHandler.cs#L346)).
`bash -e` waits through SIGINT and dies on SIGTERM; nothing signals `cargo`. The step ends 5 s
later, when the runner gives up on the open pipe ([485-505](https://github.com/actions/runner/blob/v2.338.2/src/Runner.Sdk/ProcessInvoker.cs#L485-L505)); the worker is killed 15 s before the cancel timeout ([JobDispatcher.cs 1285](https://github.com/actions/runner/blob/v2.338.2/src/Runner.Listener/JobDispatcher.cs#L1285)).

## Goal

A cancel in any `run:` step leaves none of that step's processes and ends the step within a
second, so the job's own clean-up runs. A Docker list right after a stop gets one stated longer bound.

## Design

1. `check/ci_step_shell.sh` runs the script as `setsid bash -e <script>`, a new session. On INT or
   TERM it sends TERM to that process group, waits at most 5 s for the script's shell (`timeout 5
   tail --pid`), sends KILL to the group, and exits 130 or 143. Otherwise it exits with the
   script's code and leaves background processes alone (the MinIO step needs that).
2. `ci.yml` sets `defaults: run: shell: bash --noprofile --norc check/ci_step_shell.sh {0}` for all
   30 `run:` steps (`grep -c '^ *run:'`). A shell must be on `PATH` or absolute ([WhichUtil.cs 13](https://github.com/actions/runner/blob/v2.338.2/src/Runner.Sdk/Util/WhichUtil.cs#L13)),
   so `bash` is the command; scripts still run under `bash -e`, as today (`shell: /usr/bin/bash -e
   {0}` in the job log). The 5 `uses:` steps are short Node steps: out.
3. `check/ci_cleanup.sh` reads N from the stopper's `PASS: stopped N process(es)` line, and fails
   without it. If N > 0, the first Docker list gets `FBX_CI_DOCKER_SETTLE_S` (300 s), says so, and
   fails at that bound, with no retry. 300 s is 5 times the 60 s bound that failed. A wrong build
   retries (hiding a real hang), uses the long bound every time, or reads a missing count as 0.
4. Open 1 of spec 1u (the job-started hook) is out. The worker sat 8 min before `Set up job`
   (00:25:07Z-00:33:14Z), and a hook runs inside the job, so it would gain under 3 min. Its
   environment is not shown to carry `RUNNER_TRACKING_ID`. If taken up, the coordinator runs on m93p-4:
   `u=$(systemctl list-units --plain --no-legend 'actions.runner.*' | awk '{print $1}'); h=~/.local/libexec/fbx-ci/leftover_stop.sh; install -D -m 0755 check/ci_leftover_stop.sh "$h"; echo "ACTIONS_RUNNER_HOOK_JOB_STARTED=$h" >> "$(systemctl show -p WorkingDirectory --value "$u")/.env"; sudo systemctl restart "$u"`

## Existing tools considered

The spike's stand-in sends the runner's signals at its timings to a step running `fake-cargo 2>&1 | tee log`
(a child, a grandchild), 3 runs each (`spec1u2-spike-summary.txt`; raw: `spec1u2-spike-*.txt`).

| Candidate | Left 15 s after the step ended | Step ends after cancel |
| --- | --- | --- |
| Today, `bash -e {0}`, or `shell: bash` | 5 | 12.5 s |
| `systemd-run --user --scope` | 5 | 12.5 s |
| `systemd-run --user --pipe --wait` | 6, the unit runs on | 5.0 s |
| `timeout -k 5 0 bash -e {0}` (coreutils) | 0; 2 when a child ignores INT and TERM | 0.01 s; 5.0 s when the foreground does |
| The helper (`spec1u2-step-shell.sh`) | 0, in all three | 0.01-0.03 s |

Each still fails a failing pipeline (exit 101) and passes a passing one; with the helper the log
kept every line written before the cancel (50 of 50). `timeout` came closest, but none kills a child
that ignores INT and TERM and outlives the shell, so the helper is hand-made from `setsid`, a group
`kill`, `timeout` and `tail --pid`. Not tried: `tini -g`, `dumb-init` (they forward like `timeout`,
and add a runner package). Rejected: a file for `tee` ([bleep #641](https://github.com/oyvindberg/bleep/pull/641))
leaves the processes; per-step `set -m` traps are copies; the [cancellation docs](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-cancellation)
name no setting that signals the whole tree.

## Done when

New `check/ci_step_shell_selftest.py` (1-5: a stand-in cancel, pidfd waits), `check/ci_cleanup_settle_selftest.sh`
(6-8), `check/ci_jobs.py` (9). Old self-tests' stub stoppers print the real `PASS: stopped 0` line; no claim changes.

| # | Claim | Wrong build |
| --- | --- | --- |
| 1 | SIGINT to the shell: none of the step's processes is left 1 s later | `bash -e {0}`; TERM to the leader only |
| 2 | A grandchild that ignores INT and TERM is gone too | `timeout -k 5 0 bash -e {0}` |
| 3 | A foreground child that ignores both is gone before the runner's 10 s KILL | No bound on the wait |
| 4 | Exit 101 in a pipefail pipeline is the step's, the next line does not run; a pass gives 0 | `wait \|\| true` |
| 5 | A `nohup … &` from a step that passes is alive after it | KILL on every exit |
| 6 | After `stopped 2`, a list answering in 2 s passes (bound 1, settle 6) | No settle bound |
| 7 | After `stopped 0` it fails at 1 s; after `stopped 2`, a list that hangs once fails at 6 s, exit 124 | Long bound always; a retry |
| 8 | A stopper line with no count fails the clean-up | Count read as 0 |
| 9 | Every workflow sets the step shell and no step sets its own `shell:` | A job without it |

On m93p-4 the coordinator repeats the cancel in `cargo test`. Look for: no process with that job's
`RUNNER_TRACKING_ID` at +10 s and +150 s; step 17 `cancelled`, the clean-up step passed, and the
job ended within 60 s (`gh run view --json jobs`); `Sending SIGINT` then `Process exit
successfully` and no SIGTERM in `_diag/Worker_*.log`; and `stopped 0` from the next job's stopper.

## Open

1. In the spike today's step ends 12.5 s after the cancel; on the runner it had not ended after 5 min.
   That worker's log was not read; the repeat proof reads it.
2. The runner's bash and coreutils versions are not measured (the spike used bash 5.2.21, coreutils 9.4).
