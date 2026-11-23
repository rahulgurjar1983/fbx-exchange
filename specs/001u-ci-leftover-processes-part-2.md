# Spec 1u part 2: a cancelled job leaves nothing behind

Status: draft plan, review round 1 answered; part of #170. Evidence: `~/claude/fbx-next/design-review-2026-11-18/`.

## Why

Run 44641454477 was cancelled at 00:17:30Z in `cargo test` (ci.yml line 113). The worker's log
(`spec1u2-runner-worker-log.txt`) shows a starved worker: SIGINT to the shell at 00:19:37Z (2 min
7 s later), SIGTERM at 00:20:19Z, the shell's exit 143 at 00:20:33Z. The listener then killed the
worker at 00:22:27Z, before any `always()` step ran. `cargo` and `tee` lived on with parent pid 1.
The next job stopped 5 leftovers, then failed 61 s later: `could not list Docker's containers
within its time bound (exit 124)` (`pr170-proof-part2.txt`).

Runner 2.338.2 signals the step's shell pid only: SIGINT, SIGTERM 7.5 s later, then `Kill()` of
that pid 2.5 s after that ([ProcessInvoker.cs 443-465](https://github.com/actions/runner/blob/v2.338.2/src/Runner.Sdk/ProcessInvoker.cs#L443-L465), [829-870](https://github.com/actions/runner/blob/v2.338.2/src/Runner.Sdk/ProcessInvoker.cs#L829-L870); [ScriptHandler.cs 346](https://github.com/actions/runner/blob/v2.338.2/src/Runner.Worker/Handlers/ScriptHandler.cs#L346)).
A killed worker's own processes get only `Kill()` of its pid ([JobDispatcher.cs 484](https://github.com/actions/runner/blob/v2.338.2/src/Runner.Listener/JobDispatcher.cs#L484)). Excerpts: `spec1u2-spike-runner-source.txt`.

## Goal

From the worker's `Sending SIGINT` line, none of the step's session is left 6 s later, plus its
last polls: 3 s after INT, 2 s after TERM, 1 s after KILL, each wait ending with one 0.1 s poll and
one `pgrep`. The slowest of ten runs took 6.38 s on the dev box (`spec1u2-fix2-10runs.txt`). An INT
that lands before `setsid` has made the session is lost on the child, which still ignores INT
there. TERM then reaches it 3 s later, so that path ends in about 3.2 s (measured: 3.18 s). That covers
every workflow `run:` step, except two composite `uses:` steps (Design 2). Out of the goal, with part
1's next-job stopper as the backstop:
- the job's own clean-up step, which a starved worker may never reach;
- a worker killed before it sends SIGINT, whose step tree only that stopper ends;
- containers and Compose projects, which are Docker's children. `ci_cleanup.sh` removes them (this
  job's, else the next job's). A script's EXIT trap or Python `finally` that takes them down gets up
  to 3 s after INT. Only clean-up that survives TERM gets 2 s more; TERM ends Python, even inside
  `finally`;
- a process that calls `setsid` itself. It leaves the step's session, so it escapes.

## Design

1. `check/ci_step_shell.sh` fails hard without `setsid`, `pkill`, `pgrep` or an `env` with
   `--default-signal` (coreutils 8.31 or later; the runner has 9.4, `spec1u2-runner-tools.txt`). It
   sets its INT and TERM traps first, then runs `setsid env --default-signal=INT,QUIT bash -e <script>`
   in a new session, since `&` would make the step ignore INT and QUIT (`spec1u2-r1-sigign.txt`).
   On INT or TERM it signals the whole session, not just a group, because `timeout` makes its own
   group (`docker_smoke.sh` and `ci_cleanup.sh` use it). It sends INT, waits up to 3 s for the session
   to empty (`pgrep -s`, every 0.1 s), sends TERM, waits up to 2 s, sends KILL, and waits up to 1 s.
   Each signal goes to the session and to the child's pid. The session counts as empty only when
   `pgrep` exits 1 and the child's pid is gone, so a child that has not yet called `setsid` is
   waited for. Any other `pgrep` exit is reported once and counts as not empty, so the stop goes on
   to TERM and KILL. The deadlines read `/proc/uptime`, which the wall clock cannot move; the helper
   fails hard if it cannot read it. If any process is still there, it prints one line saying how many. It exits 130 after INT and 143
   after TERM. A signal during the stop changes nothing. INT first lets Python run `finally`.
   Otherwise it exits with the script's code and leaves background processes alone; the MinIO step
   needs that.
2. `ci.yml` sets `defaults: run: shell: bash --noprofile --norc check/ci_step_shell.sh {0}` for all
   30 `run:` steps (`grep -c '^ *run:'`). A shell must be on `PATH` or absolute ([WhichUtil.cs 13](https://github.com/actions/runner/blob/v2.338.2/src/Runner.Sdk/Util/WhichUtil.cs#L13)).
   Scripts still run under `bash -e`, as today. The exception is composite actions, which
   `defaults.run` does not reach. These are `dtolnay/rust-toolchain` (1 s and 3 s) and
   `taiki-e/install-action` (14 s), against 871 s for `cargo test` (`spec1u2-r1-composite-steps.txt`).
   They stay as they are, because they are short. `actions/checkout` is a Node step. `ci_jobs.py`
   fails on a `run:` step in a local composite action, which `defaults.run` would not reach either. It
   also fails on a workflow, job or step `env` that sets `FBX_CI_DOCKER_*`, since a large bound there
   would hide a Docker hang.
3. `check/ci_cleanup.sh` reads N from the stopper's `PASS: stopped N process(es)` line and fails
   without it. If N > 0, it waits once for Docker: `docker ps -q` must answer within
   `FBX_CI_DOCKER_SETTLE_S` (300 s), and the time it took is printed. Then every call keeps its
   normal bound. There is no retry. Lists and `rm` use `FBX_CI_DOCKER_BOUND_S` (60 s), and `compose
   down` uses its own `FBX_CI_DOCKER_DOWN_BOUND_S` (180 s).
4. Open 1 of spec 1u (the job-started hook) is out. The worker sat 8 min before `Set up job`
   (00:25:07Z-00:33:14Z), so a hook in the job gains under 3 min. Its environment is not shown to
   carry `RUNNER_TRACKING_ID`. If it is taken up, the coordinator runs on m93p-4:
   `u=$(systemctl list-units --plain --no-legend 'actions.runner.*' | awk '{print $1}'); h=~/.local/libexec/fbx-ci/leftover_stop.sh; install -D -m 0755 check/ci_leftover_stop.sh "$h"; echo "ACTIONS_RUNNER_HOOK_JOB_STARTED=$h" >> "$(systemctl show -p WorkingDirectory --value "$u")/.env"; sudo systemctl restart "$u"`

## Existing tools considered

The stand-in sends the runner's signals, at its timings, to `fake-cargo 2>&1 | tee log` (a child and
a grandchild), 3 runs each (`spec1u2-spike-summary.txt`; the helper as built: `spec1u2-r1-summary.txt`).

| Candidate | Left 15 s after the step ended | Step ends after cancel |
| --- | --- | --- |
| Today, `bash -e {0}`, or `shell: bash` | 5 | 12.5 s |
| `systemd-run --user --scope`; `--pipe --wait` | 5; 6, and the unit runs on | 12.5 s; 5.0 s |
| `timeout -k 5 0 bash -e {0}` (coreutils) | 0; 2 when a child ignores INT and TERM | 0.01 s; 5.0 s when the foreground does |
| The helper (round 1 spike; it signalled the group) | 0 in all cases; alive at the shell's exit: 0 | 0.02-0.19 s; 5.06 s if the script ignores TERM |

The helper keeps the exit codes (101 fails, 0 passes) and every log line written before the cancel.
`timeout` came closest, but it leaves a child that ignores INT and TERM. The other options were
rejected:
- `tini -g` and `dumb-init`: not on the runner, so they would add a package to a box whose set-up we
  do not own. `setsid` (util-linux) is already there.
- A cgroup kill: a scope moves the step out of the runner's cgroup, where part 1's stopper looks
  (`ci_leftover_stop.sh` 104-105, 145-146).
- A file instead of `tee` ([bleep #641](https://github.com/oyvindberg/bleep/pull/641)): it leaves the processes.
- Per-step `set -m`: copies in every step.
- `cancel-timeout-minutes`: not verified that github.com honours it.
- `nice` or `ionice`: the starvation was memory and swap, which they do not bound.
- Freeing memory: the largest holders are the owner's desktop apps.

## Done when

| # | Claim (check) | Wrong build |
| --- | --- | --- |
| 1 | SIGINT: every process of the step is gone before the helper's exit is seen, within 7 s, exit 130 (`ci_step_shell_selftest.py`) | `bash -e {0}`; TERM to the leader only |
| 2 | A grandchild that ignores INT and TERM is gone too (same) | `exec timeout -k 5 0 bash -e` |
| 3 | A `trap '' TERM` script over a 14 s child that ignores both: the helper exits within 7 s, nothing is left, and the next line never runs (same) | No bound on the wait (`spec1u2-r1-mutant.txt`) |
| 4 | Exit 101 in a pipefail pipeline is the step's, and the next line does not run; a pass gives 0 (same) | `wait \|\| true` |
| 5 | A `nohup … &` from a step that passes is alive after it (same) | KILL on every exit |
| 6 | A step's `trap … INT` is set; its child ignores neither INT nor QUIT (same) | No `env --default-signal` |
| 7 | No `setsid`, or an `env` without `--default-signal`: fails before the script runs (same) | No tool check |
| 7a | `timeout 60 sleep 60` in the body, signalled once `timeout` has its own group: nothing of the session is left after INT (same) | The group instead of the session |
| 7b | A called script whose EXIT trap needs 1 s finishes it (same) | The old `tail --pid` wait on the top shell |
| 7c | A Python `finally` writes its file (same) | TERM before INT |
| 7d | INT just after the fork, before `pg=$!` (a helper copy held there until released): nothing is left (same) | Traps after the fork |
| 7g | INT while the child is held before `setsid` (a helper copy): the helper waits, then nothing is left, exit 130 (same) | Empty means the session only |
| 7h | `pgrep` fails (a stub, exit 2) over a step that ignores INT and TERM: reported, KILL reached, nothing left (same) | Any `pgrep` failure means empty |
| 7e | INT, then TERM 0.1 s later: exit 130, nothing left (same) | A stop that a second signal restarts |
| 7f | When `pgrep` still sees a process after KILL (a stub), one line says how many (same) | A silent give-up |
| 8 | After `stopped 2`, a list answering in 2 s passes (bound 1, settle 6) and prints its time (`ci_cleanup_settle_selftest.sh`) | No settle wait |
| 9 | After `stopped 0`, that list fails at 1 s (same) | Settle always |
| 10 | After `stopped 2`, a Docker that hangs once fails at 6 s, exit 124 (same) | A retry |
| 11 | After `stopped 2`, a slow second list fails at its own 1 s bound (same) | Settle bound on every call |
| 12 | A stopper line with no count fails the clean-up (`ci_cleanup_selftest.sh`) | Count read as 0 |
| 13 | Every workflow sets the step shell. These fail: a step `shell:`, a `working-directory`, a job-level `defaults.run.shell` that differs, a `run:` step in a local composite action, and `FBX_CI_DOCKER_*` in a workflow, job or step `env` (`ci_jobs.py`) | A job without it; no composite or `env` rule |

On m93p-4 the coordinator repeats the cancel in `cargo test`. Take T from the worker log's `Sending
SIGINT` line, then check:
- at T+10 s, no process with that job's `RUNNER_TRACKING_ID` except MinIO (exe `minio`). MinIO is
  checked only after a clean-up `PASS` line (this job's or the next);
- the next job prints `stopped 0` (or only `minio`), and `removed N Compose project(s)` for the
  cancelled job's projects, or none are left;
- record the settle line's time, and the Runner log's `cancellation timeout N minutes` line;
- `Process exit successfully` or SIGTERM lines are information only.

## Open

1. 300 s is a guess. Replace it with the settle time measured in the repeat proof.
2. A starved worker is not fixed here. Measure the test step's peak memory and try fewer build jobs,
   as its own issue.
