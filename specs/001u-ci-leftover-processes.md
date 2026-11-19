# Spec 1u: no CI step runs beside an earlier job's processes

Status: draft, from issue #170. No product code changes.

## Why

On 2026-11-19 a cancelled job's `cargo test` lived on in the runner service's cgroup, parent
pid 1, holding the old job's `RUNNER_TRACKING_ID`; the next job was lost with no steps. A job
cancelled mid-build left a `docker pull` running; the next clean-up "could not take
down the Compose project", with no reason: the output went to `/dev/null`.

## Rule

No step after checkout runs while an earlier job's process on this runner is alive.

## Design

`check/ci_cleanup.sh` (spec 1f; each job's first and last step) first calls
`check/ci_leftover_stop.sh`. It reads `/proc`: `pkill` cannot match an environment. A leftover is the user's,
in the script's cgroup, holds a `RUNNER_TRACKING_ID` set and not this job's, and is not the
script's ancestor (`Runner.Worker`, `Runner.Listener`). TERM, up to 10 s, KILL, up to 10 s; one
`PASS` line names each with its age. It fails if one survives, the id is unset, or a live
environment cannot be read. A job's steps share one id, so the last step spares its job. A cancelled job's `docker` clients stop too, before any Docker call.
Each refused Docker call prints its output and exit code.

## Existing tools considered

- The runner's orphan clean-up
  ([JobExtension.cs](https://github.com/actions/runner/blob/main/src/Runner.Worker/JobExtension.cs)):
  `FinalizeJob` kills the job's id only at that job's end; the listener kills a worker that
  outlasts the cancel timeout
  ([JobDispatcher.cs](https://github.com/actions/runner/blob/main/src/Runner.Listener/JobDispatcher.cs)),
  and nothing checks at the next start.
- `ACTIONS_RUNNER_HOOK_JOB_STARTED`
  ([docs](https://docs.github.com/en/actions/how-tos/manage-runners/self-hosted-runners/run-scripts)):
  runs before every step, set in each box's `.env`, outside this repo and its CI. Later, a
  box can point it at the script.
- systemd
  ([template](https://github.com/actions/runner/blob/main/src/Misc/layoutbin/actions.runner.service.template)):
  `KillMode=process`; it kills only when the unit stops.

## Done when

| # | Claim | Check | Wrong build that fails it |
| --- | --- | --- | --- |
| 1 | An earlier job's leftover stops | `check/ci_leftover_stop_selftest.sh`: a `setsid -f` stand-in, another id | No stopper |
| 2 | One ignoring TERM is killed | same: a stand-in shown to outlive TERM | TERM only |
| 3 | This job's processes and ancestors live | same: this id; a parent with another | Matching every id |
| 4 | A process with no id lives | same | Matching no id |
| 5 | Another cgroup's process lives | same: the match function, given another cgroup | No cgroup test |
| 6 | A missing tool or id fails | same: no `ps`; no id | A skip |
| 7 | A refused Docker call says why | `check/ci_cleanup_selftest.sh`: a stand-in `docker` refuses `down` | `/dev/null` |

## Open

1. On the runner: the next clean-up names a job cancelled in `cargo test`.
2. Whether the daemon ends a build or pull once its client stops needs Docker, not run here
   now. If not, the clean-up retries `down` within its 180 s bound.
