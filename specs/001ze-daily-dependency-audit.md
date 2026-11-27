# Plan 1ze: the daily dependency audit (suite 5)

Status: draft plan, 2026-11-27. Risk tier C: CI and check scripts only; no product code changes.
Source: `~/claude/fbx-next/dl380-usb/nightly-suites-proposal.md`, suite 5, with Codex rulings 6,
7 and 8 and the owner's build order of 2026-11-27. Measured on fbx-exchange `main` 3d7f2477 with
cargo-audit 0.22.2 and cargo-deny 0.20.2, the versions CI pins (`.github/workflows/ci.yml`,
the `taiki-e/install-action` step).

## 1. Goal

Once a day, on fresh advisory data, the two supply-chain steps CI already runs
(`cargo audit --deny warnings`, `cargo deny check`) run against `main` on the DL380 runner. A new
advisory opens one GitHub issue the same day. The run never blocks a pull request.

## 2. Rules (rulings 6, 7, 8)

1. One issue per advisory id. Found again: a comment on that issue, never a second issue. If
   that issue was closed by hand and the advisory is still found, it is reopened and commented on.
2. A failed advisory database fetch is its own failure and its own issue, never a pass.
3. A run that cannot finish (a missing tool, a wrong tool version, output it cannot read) fails
   hard and files its own issue.
4. Issue text carries the advisory id, crate, version, commit, the database commit and the tool
   versions, never raw tool output or logs.
5. `runs-on: [self-hosted, dl380]`, `timeout-minutes` on each job, one concurrency group, cron in
   UTC, also `workflow_dispatch`. Permissions: `contents: read`; `issues: write` on the filing job
   alone. No secret but the workflow's own token.
6. Both jobs run only for `refs/heads/main`: issues say "the default branch", so a hand run on
   another branch fails hard and files nothing (review round 1, finding 1).

## 3. Existing tools considered (searched 2026-11-27)

| Tool | What it does | Why not used |
|---|---|---|
| `rustsec/audit-check` v2.0.0 (69366f33) | `cargo audit` and one issue per new advisory on scheduled runs | Skips an advisory already named anywhere in an issue or PR title (`src/reporter.ts`, a search `in:title`): found again is silent, not a comment. Installs whatever cargo-audit it finds or the latest. No cargo-deny. No fetch-failure outcome. Last release 2024-09-23 |
| `actions-rust-lang/audit` v1.2.7 (72c09e02) | `cargo audit` and an issue per advisory with `createIssues` | Uses `actions/cache`, which `check/ci_jobs.py` refuses on this fleet. Builds cargo-audit 0.22.0 with `cargo +stable install`, not CI's 0.22.2. Found again edits the old issue's body instead of commenting, and ignores the update's HTTP status (`audit.py`, `create_issue`). Needs the `requests` package. No cargo-deny, no fetch-failure outcome |
| `EmbarkStudios/cargo-deny-action` v2.1.4 | `cargo deny` in a Docker image | Files no issues |

So the filing is hand-rolled: `check/daily_audit.py`, standard-library Python, talking to the
GitHub REST API with the workflow's token. The tools themselves stay the pinned ones CI installs.

## 4. Spike (real answers, cargo-audit 0.22.2 and cargo-deny 0.20.2)

| # | Command | Answer |
|---|---|---|
| S1 | `cargo audit --json --db <new dir> --file <lockfile with no packages>` | exit 0; clones the database; JSON `database.last-commit` is its commit. A fetch-only step |
| S2 | the same with `--url https://fetch-fails.invalid/advisory-db` | exit 1, empty stdout, stderr `error: couldn't fetch advisory database` |
| S3 | `cargo audit --json --deny warnings --no-fetch --db <that dir>` on a crate with `smallvec =1.6.0` and `ansi_term =0.12.1` | exit 1; `vulnerabilities.list` has RUSTSEC-2021-0003 (smallvec 1.6.0); `warnings.unmaintained` has RUSTSEC-2021-0139 (ansi_term 0.12.1) |
| S4 | `cargo deny --format json fetch db index` | exit 0, no output |
| S5 | the same with an unreachable `db-urls` | exit 1, a JSON `log` line, level `ERROR`, `failed to fetch database` |
| S6 | `cargo deny --format json --offline check` on S3's crate | exit 1; JSON lines on stderr; `diagnostic` lines with `code` `vulnerability` and `unmaintained`, `severity` `error`, `advisory.id` and `graphs[0].Krate` name and version; license warnings at `severity` `warning`; one `summary` line |
| S7 | S3 and S6 on this repo | both exit 0; no finding |

The recorded outputs are the fixtures under `check/fixtures/daily_audit/`. Local paths in them
are rewritten to `/work`; nothing else is changed, except where a case says so.

## 5. Design

`.github/workflows/daily-audit.yml`, two jobs on `[self-hosted, dl380]`:

- **`daily-audit`** (`contents: read`, 30 minutes). The CI tool homes, `check/ci_cleanup.sh`
  before and after, Rust 1.96.0, cargo-audit and cargo-deny by `taiki-e/install-action` at CI's
  versions. Then `python3 -I check/daily_audit.py scan <file>`:
  1. requires `cargo`, `cargo-audit`, `cargo-deny` and `git`, and the versions in
     `CARGO_AUDIT_VERSION` and `CARGO_DENY_VERSION`; else exit 2, nothing written;
  2. fetch: S1 into a new directory, then S4. A non-zero exit writes a `fetch_failed` outcome and
     no audit runs on old data;
  3. audit: S3 and S6. Findings are merged by advisory id across both tools. A finding with no
     advisory id (a yanked crate, a ban, a licence, a source) is keyed by its kind, crate and
     version. A tool that exits non-zero with no finding it can name, or whose output does not
     parse, is exit 2.
  The step puts the outcome in the job's output. `daily_audit.py verdict <file>` then fails the
  job on any finding or fetch failure, so the run shows red.
- **`daily-audit-file`** (`contents: read`, `issues: write`, 10 minutes, `needs: daily-audit`,
  runs unless cancelled). `python3 -I check/daily_audit.py file` reads the outcome. Each key has
  one title, `daily audit: <key>`. It lists every issue, open and closed (`state=all`, all pages).
  For an exact title it comments on the open issue; if there is only a closed one, it reopens the
  newest and comments; else it opens one. A closed issue whose key is not reported is left alone.
  Keys: each advisory id, `advisory-database-fetch-failed`, and `audit-run-failed` when the scan
  job left no outcome. Any refused GitHub call is exit 1 with its status. Only a `RUSTSEC-` id
  gets a rustsec.org link.
- Both jobs carry `if: github.ref == 'refs/heads/main'`, and `scan` and `file` fail hard on any
  other `GITHUB_REF`.

Cron `17 3 * * *` (UTC). Concurrency group `daily-audit`, not cancelled in progress: runs queue.
`check/ci_jobs.py` learns the second runner kind: a workflow whose only triggers are `schedule`
and `workflow_dispatch` runs on `[self-hosted, dl380]`, has `contents: read` at the top, a
concurrency group, `timeout-minutes` on every job, schedule entries of `cron` alone, and job
permissions that add at most `issues: write`. At most one job per scheduled workflow has
`issues: write`; its steps are only a pinned `actions/checkout` and the one run line
`python3 -I check/daily_audit.py file`, with no container or services. Push and pull-request
workflows run on the same label since 2026-11-27, when CI moved to the DL380s; the
scheduled-workflow rules above still apply only to scheduled workflows.

The workflow itself is not run by this plan; its first run is the scheduled one after merge,
once `dl380` is registered.

## 6. Checks

`python3 -I check/daily_audit_selftest.py` (D rows) runs the real script on the recorded tool
outputs through a `cargo` stand-in that answers only the exact command lines of section 5, and a
local stand-in for the GitHub issues API. `python3 check/ci_jobs_selftest.py` (J rows).

| # | Claim | Red how (the wrong build that turns it red) |
|---|---|---|
| D1 | Recorded S3 and S6 output: two findings, RUSTSEC-2021-0003 smallvec 1.6.0 and RUSTSEC-2021-0139 ansi_term 0.12.1, each found by both tools; filing opens exactly two issues | No merge by id: four issues |
| D2 | Each issue body names the id, crate, version, commit, database commit and both tool versions, and no line of the tools' output (no advisory description, no stderr) | The body pastes the tool output |
| D3 | Filing the same outcome again adds one comment to each issue and opens none | Always open a new issue |
| D4 | An open issue with a different title that contains the id, and an open pull request with the exact title, are not reused. A closed issue with the exact title, found again, is reopened with one comment and no second issue; a closed one not found again is untouched | Substring match; pull requests counted; open issues listed only |
| D5 | The matching issue is on the second page of open issues: commented, not duplicated | First page only |
| D6 | cargo-audit's fetch fails (S2), or cargo-deny's (S5): the outcome is `fetch_failed`, no audit command runs, `verdict` exits 1, filing opens `daily audit: advisory-database-fetch-failed`, and a second run comments on it | A fetch error read as a clean audit |
| D7 | No `cargo-audit` on `PATH`, no `cargo-deny`, or a version not the pinned one: `scan` exits 2 naming it and writes nothing; filing with no outcome opens `daily audit: audit-run-failed` | Skip the missing tool |
| D8 | cargo-deny exits 1 with no finding it can name, or prints a line that is not JSON: `scan` exits 2 | Treat it as clean |
| D9 | Clean recorded output (S7): `verdict` exits 0 and filing opens nothing | Always file |
| D10 | GitHub refuses the create (403): `file` exits 1 and names the status | Ignore the status |
| D11 | The token is sent only in the `Authorization` header, never in a URL or body | Token in the query |
| D12 | The workflow installs the cargo-audit and cargo-deny versions `ci.yml` installs, only `daily-audit-file` has `issues: write`, and both jobs run only on `refs/heads/main` | Drifted pins; write on the scan job; no branch `if` |
| D13 | `scan` and `file` with `GITHUB_REF` another branch, or unset: exit non-zero, nothing written, no GitHub call | No branch check |
| D14 | A finding keyed by a non-RUSTSEC id (GHSA-...) names it with no rustsec.org link; a RUSTSEC id keeps its link | Link every id |
| J1 | A schedule-only workflow on `[self-hosted, dl380]` with section 5's settings passes | Fleet label only |
| J2 | A `pull_request` or `push` workflow, or a scheduled one, on the m93p label `fbx-heavy` fails (2026-11-27: CI moved to `dl380`) | Any label anywhere |
| J3 | A scheduled workflow without a concurrency group, a job without `timeout-minutes`, top permissions other than `contents: read`, a job asking for more than `issues: write`, or a schedule entry with a key besides `cron`, fails | No scheduled-workflow rules |
| J4 | Two jobs with `issues: write`, or the writer job running another command, another action, `ci_cleanup.sh`, a container or a service, fails | Any job may write |

Each D and J row's red output is in `~/claude/fbx-next/design-review-2026-11-18/suite-audit-red.txt`
(before the code) and `suite-audit-wrong-builds.txt` (one wrong build per row group).

## 7. Not done here

- The daily check that a scheduled run is missing (ruling 7) is its own plan, for all suites.
- No upgrade listing (ruling 6 dropped it).
- Registering the `dl380` runner, and the first live run.
- Limit: both jobs run on `dl380`. If that runner is offline, nothing runs and nothing is filed;
  GitHub-hosted runners are not available to this account (billing). The remedy is the
  proposal's missed-run check above, its own later item (review round 1, finding 3).
