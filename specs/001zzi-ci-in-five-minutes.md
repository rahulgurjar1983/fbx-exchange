# 001zzi: release checks in five minutes

Owner's order, 2026-12-28: tests, checks and CI in 5 minutes at most; release speed and parallelism come first.

## Target

A pull request's required checks and `main`'s release checks each end within 5 minutes of the push,
queue included, at the 95th percentile. Measured from the run's `created_at` to its last job's end.

## Classes

`check/ci_classes.toml` places every job in one of three sets.

- `full`: the release checks. A push to `main`, a manual run and a pull request with an unknown path run them.
- `deep`: slow or narrow suites. A pull request runs one when it changes what the suite checks. The nightly run runs all.
- `scheduled`: the planted breaks of the upgrade rehearsal, nightly.

A red nightly run opens one issue (`nightly-report.yml`). It never blocks a deploy.

## What stays before every release

| Guard | Job |
|---|---|
| Matching, price rules, money conservation, migrations on PostgreSQL | `check` |
| Migrations additive and without long locks | `quick` |
| Journal format and replay | `check`, `selftests`, `fuzz-smoke` |
| The pilot's live release upgraded to the commit and rolled back | `upgrade-snapshots` |
| Sign-in and access control | `check`, `docker-smoke` (real Kratos), `page-walk` |
| Sign-up, test money, an order and its fill in a browser | `page-walk` |

## Slices

1. No disk step (145 GB disks, 108 GB free), no duplicate clippy and unit tests, the class split above, the deploy script in five parts.
2. Images built once per commit from a cached dependency layer; the browser suites in shards.
3. `fbx-api` and `fbx-server` tests in shards from one build.
4. The play, rollout and recovery suites in shards under 5 minutes.

## Limits

The Team plan runs 60 hosted jobs at once for the whole organisation. GitHub has no priority between runs, so
`main` waits when pull requests hold all 60. Fewer and shorter jobs per pull request are worth more than shards:
a push takes 14 jobs, not 25, and a crate change 11, not 18.

## Build or buy

GNU parallel, on the runner image, runs self-tests side by side. YAML anchors, in GitHub Actions since
2025-09-18, share the setup steps. Nothing new is hand-rolled but the nightly issue, because `workflow_run` with
`gh issue` needs no third-party action holding `issues: write`.
