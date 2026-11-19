# Spec 1u: no CI job runs beside an earlier job's processes

Status: draft, review round 1; part of #170.

## Why

On 2026-11-19 a cancelled job's `cargo test` lived on in the runner's cgroup, parent pid 1,
with the old job's `RUNNER_TRACKING_ID`. The next job ran 11 minutes, then was lost (`gh run
view 44547987109 -R rahulgurjar1983/fbx-exchange --attempt 1 --json jobs`: `check failure
14:52:24-15:03:14 steps=0`; cancelled jobs show `steps=0` too). A later clean-up refusal gave
no reason.

## Goal and gap

Goal (the issue's): a job on this runner never starts while an earlier job's process is alive.
Checkout and the `GITHUB_ENV` step still run first (Open 1); the stop then lands long before the
box starved.

## Design

`check/ci_cleanup.sh` (spec 1f) first calls `check/ci_leftover_stop.sh`,
which reads `/proc`. A leftover is the user's, in the script's cgroup, not its ancestor, and
holds a `RUNNER_TRACKING_ID` not this job's, or none with parent pid 1 and an executable under
`GITHUB_WORKSPACE` or a CI target under `FBX_CI_TOOLS` (tests run `fbx-exchange` with
`env_clear()`); so do descendants. Each is re-checked by start time before TERM and KILL, and
named only once gone. Docker calls run under `timeout -k 10`.

## Existing tools considered

- The runner's [orphan clean-up](https://github.com/actions/runner/blob/main/src/Runner.Worker/JobExtension.cs)
  runs only at that job's end, which a [killed](https://github.com/actions/runner/blob/main/src/Runner.Listener/JobDispatcher.cs)
  worker skips.
- [`ACTIONS_RUNNER_HOOK_JOB_STARTED`](https://docs.github.com/en/actions/how-tos/manage-runners/self-hosted-runners/run-scripts)
  runs once per job, after assignment and before it starts: Open 1.
- systemd: `systemctl show -p KillMode actions.runner.…m93p-4.service` gives `KillMode=process`:
  only the main process is killed, on stop too. `--ephemeral` with `KillMode=control-group`
  needs a token service: not now. `systemd-run --user --scope` works there (`Linger=yes`).

## Done when

`check/ci_leftover_stop_selftest.sh` (1-6), `check/ci_cleanup_selftest.sh` (7-8):

| # | Claim | Wrong build |
| --- | --- | --- |
| 1 | Another id's stand-in, one ignoring TERM, an `env -i` child stop | TERM only; no descendants |
| 2 | An `env -i` orphan from the workspace or a target stops; one from elsewhere lives | No exe rule |
| 3 | This id, a parent with another, a `systemd-run --user --scope` stand-in live | Any id; no cgroup |
| 4 | One dropping its id on TERM is not killed or named | No re-check |
| 5 | `ps` failing on a live leftover fails before any signal | `\|\| continue` |
| 6 | A missing tool or id fails; no environment printed | A skip |
| 7 | A refused Docker call shows its text and exit code; a hung one ends | `/dev/null`; no `-k` |
| 8 | A failed `sort` fails | Unchecked |

## Open

1. On m93p-4, set the hook to an installed copy of the script, and a CI step that fails unless
   it equals the repo's; then the next hook names a job cancelled in `cargo test`.
2. One `down`; a refusal fails with Docker's text. A `docker pull` seen at 17:39:58Z (comment
   7017907823) is not proven to be the cause. Check: the next refusal's text, on #170.
