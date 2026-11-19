# Spec 1u: no CI step runs beside an earlier job's processes

Status: draft, from issue #170. It changes no product code.

## Why

On 2026-11-19 a cancelled job's `cargo test` lived on with parent pid 1 in the runner service's
cgroup, 38 minutes after its job ended, holding the old job's `RUNNER_TRACKING_ID`. The next job
on `fbx-exchange-m93p-4` shared the box with it and was lost with no steps.

## Rule

No job step after checkout runs while a process of an earlier job of this runner is alive.

## Design

`check/ci_cleanup.sh` (spec 1f, first and last step of both jobs) first calls
`check/ci_leftover_stop.sh`, which reads `/proc`, never `pkill -f`. A leftover is the user's, in the script's own cgroup, holds a `RUNNER_TRACKING_ID` that is set and not this job's,
and is not the script's ancestor (step shell, `Runner.Worker`, `Runner.Listener`). It sends TERM,
waits up to 10 s, sends KILL, waits up to 10 s, and prints one `PASS` line with the count and each
name and age. It fails if one survives, if `RUNNER_TRACKING_ID` is unset, or if a live process's
environment is unreadable. Every step of a job carries one id, so the last step spares its own
job. Another runner has its own service cgroup.

## Existing tools considered

- The runner's orphan clean-up
  ([JobExtension.cs](https://github.com/actions/runner/blob/main/src/Runner.Worker/JobExtension.cs)):
  `FinalizeJob` kills processes holding the job's id, but only in that job's own end. After a
  cancel, the listener kills a worker that outlasts the cancel timeout
  ([JobDispatcher.cs](https://github.com/actions/runner/blob/main/src/Runner.Listener/JobDispatcher.cs),
  "kill running worker"), and no check runs at the next job's start.
- `ACTIONS_RUNNER_HOOK_JOB_STARTED`
  ([docs](https://docs.github.com/en/actions/how-tos/manage-runners/self-hosted-runners/run-scripts)):
  runs before every step, checkout too, set in each box's runner `.env`. Not now: it lives
  outside this repo and its CI; a box can later point it at the script.
- systemd
  ([service template](https://github.com/actions/runner/blob/main/src/Misc/layoutbin/actions.runner.service.template)):
  `KillMode=process`; it kills only when the unit stops.
- `pkill`/`pgrep`: cannot match an environment or a cgroup.

## Done when

| # | Claim | Check (`check/ci_leftover_stop_selftest.sh`) | Wrong build that fails it |
| --- | --- | --- | --- |
| 1 | An earlier job's leftover is stopped | a `setsid -f` stand-in with another id is gone | No stopper |
| 2 | One ignoring TERM is killed | a stand-in shown to outlive TERM is gone | TERM only |
| 3 | This job's processes and ancestors live | a stand-in with this id, a parent with another | Matching every id |
| 4 | A process with no id lives | a stand-in with none lives | Matching an unset id |
| 5 | Another cgroup's process lives | the match function on a real stand-in, given another cgroup | No cgroup test |
| 6 | A missing tool or id fails | no `ps` on `PATH`; no `RUNNER_TRACKING_ID` | A skip |
| 7 | The next job starts clean | on the runner: cancel a job in `cargo test`; the next clean-up names it | Not provable here |
