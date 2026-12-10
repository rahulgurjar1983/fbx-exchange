# Plan 1zv: a pilot rollout is one command, the rehearsal is a CI job

Status: first revision, 2026-12-08. Class B (deploy tooling). Roll-forward only: no rollback, no wipe,
no sign-up opening is added. The p6, p8 and p9 rollouts were run by an agent from a hand-written
procedure with scripts kept outside the repo. This plan moves the mechanical parts into the repo.
Judgement left for a person: go or no-go.

## 1. Every step of the p9 procedure and its verdict

| Step | Verdict |
| --- | --- |
| P0 idle box (no Timeshift, io avg60 under 20, no foreign container) | PR 2: a precondition of the command |
| P1 live is the expected release | PR 2: live image digests against `deploy/aws/pilot-release` |
| P2 checkout clean and at the commit, main not moved, changed-path list, `migrations_additive.py` | PR 2 |
| P3 CI evidence | exists (`check/ci_release_evidence.sh`); PR 1 adds the rehearsal job to what it requires |
| P4 upgrade rehearsal | PR 1: `check/upgrade_rehearsal.py`, a FULL-class CI job |
| P5 owner agrees: roll forward, one tester may be signed in | stays manual: it is the go or no-go |
| B1 before-record (record, settings, follow, pgstate, sessions, snapshots, outside, alarms) | PR 2 |
| B2 backup and its checks | PR 2 |
| B3 W1 build and push, one retry for named BuildKit transients | PR 2 |
| B4 pre-pull, B5 snapshot-gap wait, warm loop and watcher | PR 2 |
| B6 W8 | exists; PR 2 runs it as a step |
| B7 checks after the restart and the before and after comparison | PR 2: stop conditions become exit codes |
| B7 public route checks | PR 2: from a tracked expectations file |
| B8 temporary-identity smoke; count unread feedback (marking it read stays the owner's step) | PR 2 (API-level smoke; the browser journey stays in the page jobs) |
| B9 snapshots at +15, +40, +70 min | PR 2: a resumable follow-up step |
| B10 rollout record file | PR 2: written by the command |
| G go back by hand | stays manual and unchanged: a documented one-way door, never scripted |

Dropped from `gate.py` (the agent's scaffolding, not a product check): the idle waits (a runner has
neighbours; P0 belongs to the live command); the Caddyfile render and route probes, the feedback,
faucet-abuse and browser steps (p9 features, owned by the page jobs and PR 2's route file); the V21
and V10 literals (replaced by "every earlier version kept, each new one applied once"); statement
timing capture; the whole REVERT phase (it rehearsed a rollback path); evidence and screenshot
files.

## 2. PR 1: the rehearsal

`check/upgrade_rehearsal.py <from> <to>` builds the exchange and front images of `from` and `to`
from git, starts a local pilot-shaped stack on `from`, makes four users, resting and crossing
orders, API keys and a fill history, runs `compose down` (volumes kept), starts `to` on the same
volumes and compares. Checks, each named: from serves; volumes kept; `to` image running, restarts
0; serves within `START_BOUND` of the process start (read from `fbx-budget`); migration histories
keep every earlier version once each in both databases; no table or column removed or retyped;
chain gaps, bad hashes, bad prev all 0 and no fewer rows; lease epoch plus 1; accounts, API keys,
Kratos identities and sessions equal; every user's session, open orders and balance equal; old keys
still read; a new order is accepted; `/v1/status` and `/v1/live` unchanged, `/v1/markets` loses no
field; uninvited sign-up refused as before and `FBX_OPEN_REGISTRATION` not true; only 8080 and 8081
listen, no `*_LISTEN` setting but `FBX_LISTEN`, nothing published on all interfaces; no
error, panic or fatal line.

Planted breaks (selftest, one at a time on recorded measurements, after a green control): a
destructive migration, a lost session, a lost open order, a changed balance, sign-up left open, a
public operator listener. The same six are planted for real on the rehearsal stack after its
control passes (`--plants`), and each must turn exactly its checks red.

Source of `from`: the tracked file `deploy/aws/pilot-release`, one 40-hex commit, today
`adb1249907fdad0ac01448ca0224188dac2c5695`. Why not a `pilot-*` tag: a tag is pushed outside review,
needs the API or a fetch to read, and a scheduled run could not tell a stale tag from a real one;
a file is reviewed, readable at any commit with `git show`, and needs no credential. PR 2's last
step opens the PR that moves it, and PR 2's first precondition fails when live is not what the
file says. The check also requires `from` to be an ancestor of `to`.

CI: job `upgrade-rehearsal` in class `scheduled`, inside `full`. A pull request never runs it
(`ci_classes.py decide` drops the `scheduled` jobs from `full` on a pull request); schedule and
`workflow_dispatch` do. Per-PR minutes added: 0. FULL run: one more job on a DL380, about 25
minutes with cold image layers (measured in the PR body), in parallel with the others.
`ci_release_evidence.py` already requires every job of class `full`, so a candidate without a green
rehearsal on it (or an ancestor with only docs and page paths changed) is refused by W1 and W8.

## 3. PR 2: one command

`pilot-rollout.sh <id> all <commit> <input>` runs journaled, resumable steps in the order above
and stops at the first failure with the journal showing where; a re-run skips finished steps.
Per-rollout variation (expected changed tasks, routes, migrations) is the reviewed input file.
Steps U1 to U12, C1, C2, F1 to F3 and their exit codes are in `docs/pilot-runbook.md`; W1 retries once, and
only for BuildKit's `context deadline exceeded` and `lease does not exist`. The last step opens a draft
`pilot-release` PR by `gh` and never merges.
Every stop condition and every step is proved in `check/pilot_rollout_selftest.py` against the
fake host, red first. `docs/pilot-runbook.md` says "run this command".

## 4. Build or buy (searched 2026-12-08)

- GitHub Actions environments with required reviewers plus OIDC to AWS, and SSM Run Command in
  place of ssh, are the standard way to deploy from CI without long-lived keys. They fit the later
  option below; they do not remove the rule that no credential reaches the DL380 runners.
- `terraform plan -detailed-exitcode` and `ansible --check` find infrastructure drift; W2 already
  uses the first. They do not rehearse a database upgrade on real volumes, so they do not replace
  the rehearsal. Search for a generic compose upgrade-rehearsal tool found only vendor procedures
  (clone volumes, run the new version, check health): the same shape as this check, none reusable.
- Hand-rolled: the rehearsal (our own journal, chain and sessions) and the live comparison.

## 5. Option for the owner, later: a `workflow_dispatch` deploy

It would need: an IAM role trusted by GitHub's OIDC provider for this repository and one
environment; a GitHub environment `pilot` with you as required reviewer, so every run waits for
your approval; SSM Run Command (agent on the host, a tag-scoped policy) in place of the ssh key;
the rollout running on a GitHub-hosted runner, not the DL380s; the config-dir inputs (known hosts,
tokens) moved to the host or to terraform output. Cost: the role and policy, an SSM path to
every step that uses ssh, and a second place the live procedure runs. Not decided here.

## 6. Follow-ups from p10 and p11

Class B (deploy tooling). Proved only in `check/pilot_rollout_selftest.py` against its fake host.

- #364: W1's one retry first waits for the box's io pressure avg60 to fall under the limit the
  box check uses (20). The build's own load is what the old check saw. The wait is `io_calm_wait_s`
  300, polled every `io_calm_every_s` 10, both at the top of `deploy/aws/pilot-rollout.sh`, with
  the env overrides `FBX_PILOT_IO_WAIT` and `FBX_PILOT_IO_EVERY`. When the bound ends and the
  pressure is still over, the box check refuses with its current message and exit code. Still one
  retry, still only for the two named transients. U2 to C2 stays inside `before_age_max_s` (7200):
  the longest path rises from 106 to 111 minutes.
- #365 part 1: `all <commit> <input> --wait` sleeps until F1, F2 and F3 are due (15, 40 and 70
  minutes after U7 began, the offsets `follow` already has), polling every `follow_every_s` 30
  (`FBX_PILOT_FOLLOW_EVERY`), then goes on to U12. It adds no time: the wait ends at the step's
  own due time, and a clock that stands before U7's start by more than the offset refuses. Without
  the flag the run exits 75 as before.
- #365 part 2 (the smoke marking its own feedback rows read) is left out. The only operator path,
  `deploy/aws/pilot-feedback.sh`, marks every new row as listed and cannot select the smoke's;
  marking selected rows needs a new privileged write script on the host. The issue stays open.
- #360: `facts.sh` takes the last `WATCH armed` line and only `FIRST markets 200` lines after it.

Review of #367: each follow-up is proved at its own offset on the fake clock; only `--wait` may
follow the input file, and only on `all` and F1 to F3, refused before the pin line; the two poll
overrides must be positive whole seconds, refused before any step; the journal writes `W1 retry`
when the retry starts and `W1 retry_refused` when the wait ends in refusal.

## 7. Open sign-up as a rollout input

Class B (deploy tooling). The owner decided on 2026-12-04 to open sign-up (`FBX_OPEN_REGISTRATION`,
limits in `crates/fbx-budget`). Today `pilot-play.sh <commit> invites_enforced=false` is run by hand
and `compare.py` fails a rollout that ends open. Sign-up becomes one reviewed key of the input file,
so no hand step remains. Proved only in `check/pilot_rollout_selftest.py` against the fake host and
the local fake of the sign-up endpoint; nothing is sent to the real pilot while building it.

Build or buy: no existing tool switches this one application setting; the Ansible variable and the
play already exist, so the rollout only passes it. Nothing new is hand-rolled but the probe.

- `sign_up` is optional in the input file: `"invited"` (the default, today's behaviour) or `"open"`.
  `input.py` refuses any other value, and `pin_roll` runs it before any step.
- `"open"`: W8 passes `invites_enforced=false` to the play. U7 expects the host's FACT
  `open_registration` to be `true` after the play; `"invited"` expects `false` or `unset`, so an
  open host is closed by the next default rollout and proved closed. U7 notes the change
  (`sign-up: closed -> open`) so it is a named change, not a surprise.
- Both sign-up probes start a registration flow and submit one uninvited `.invalid` address with a
  one-character password, which Kratos refuses, so neither can create an identity or send a mail
  even on a host in the wrong state. Each prints `PROVED sign-up open` or `PROVED sign-up closed`
  only on the exact answer, and U7 fails 27 without that line.
  Closed (`check/pilot_signup_closed.py`): 403 whose body is the proxy's refusal with
  `code` `invite`; any other 403 (a Kratos CSRF refusal has no `code`) or a Kratos 400 fails.
  Open (`check/pilot_signup_open.py`): 400 whose body is a Kratos flow object, not a proxy refusal:
  no `code` key, `id` equal to the flow the probe started, and the `password` node carrying a
  message of type `error`. The proxy's own 400s (`framing`, `body`) are `{"code","message"}` and
  fail, as do 403 `invite`, 200 and a flow object of another flow.
- What the open probe uses: the proxy counts before it forwards, so one probe takes one place of the
  per-network hourly registrations (`OPEN_REGISTRATIONS_PER_UNIT`, 5), one per-network and one
  per-address emailed code (`OPEN_EMAILS_PER_UNIT` 15, `OPEN_EMAILS_PER_ADDRESS` 5), and one day's
  registration and one day's email, which it gives back when Kratos does not answer 200
  (`Held::settle` in `crates/fbx-api/src/sign_up.rs`). Only the day counts are given back. U9's
  open smoke takes one more registration and two more emails (registration and the verification
  request), and keeps the day counts because it succeeds. So each U7 and U9 pair takes 2 of the
  5 hourly registrations of the operator's network: the third pair within an hour fails U9 with
  429 `signup_rate`. Wait an hour, or restart the stack (the hourly counts are in memory).
- Identities, key-store accounts and sessions keep today's rule: every one of the before-record must
  still be there; ones that appeared since are counted and never fail. A stranger's sign-up between
  the records is therefore not a loss; a missing before-record identity still is, open or not.
- U9's smoke, when open, does not add the temporary address to the invite list: it registers an
  address that is on no list, which proves open sign-up, then verifies, signs in and cleans up as it
  does today. Invited: unchanged.
- `pilot-play.sh` keeps refusing `invites_enforced=false` with custody keys. The rollout never passes
  custody keys, so U1 refuses `"open"` when the host's FACT `listen_settings` is not `none` (custody
  listeners set `FBX_*_LISTEN`), before anything changes; W8 with `"open"` refuses unless U1 ended.
- W8 given an input file goes through the same pin as `all` and every U, C and F step: the commit and
  the input's sha256. Another input than the pinned one exits 42 before the play runs and writes
  nothing to the journal, so U1's custody check always judged the input W8 plays. W8 without an input
  file keeps today's commit-only pin and plays invited.
- `pilot-rollout.sh <id> probe` also prints `PROBE sign-up open` or `closed` from the host's facts.
- The runbook says to set `sign_up` in the reviewed input file and lists what to watch in the first
  days: the sign-up, emailed-code, faucet and feedback day ceilings and SES sending statistics.
- Left out, issue #371: the orders comparison (`compare.py`, `OPEN_GTC_ORDERS`, exit 26) and the
  sessions comparison (exit 25) still fail when a stranger trades or logs out between the
  before-record and the after-record. The fix there allows an order or session change only when
  journal rows after the before-record or a Kratos logout explain it; it is needed before the second
  rollout with sign-up open.

## 8. Issue #380: the stack's networks, and closing a W8 recovered by hand

Class B (deploy tooling), written after rollout p12-20261211 lost the pilot for 2 min 20 s.

Why two networks were fixed: plan 1b gives the host's chrony `cmdallow` for the stack's `default`
and `clock` networks alone, so the exchange (in `net`'s namespace) can read chrony's error over UDP
323 and nothing else can. The other three networks had no address, and Docker took one from its
default pools (172.17.0.0/16 to 172.31.0.0/16 in /16s, then 192.168.0.0/16 in /20s; measured in
Debian 13's Docker 26.1.5). The pools rotate: after networks are removed, the next one is not the
lowest free range (measured: 18 networks made and removed, the next took 192.168.96.0/20). So
whether an auto network lands on 172.20.0.0/16 before `fbx_default` exists depends on the host's
history and Compose's order, and a failed `up` leaves its networks for every retry.

Plan, in four parts:

1. Every network of the host stacks gets a fixed /24 in 10.231.0.0/16, outside every default pool,
   the default VPC (172.31.0.0/16) and docker0, so no auto network anywhere on the host can take it
   first: `default` 10.231.0.0/24 and `clock` 10.231.1.0/24 (`compose.cert.yaml`, both the try
   host and the pilot), `identity-admin` .2, `identity-store` .3 and `mail-out` .4
   (`compose.pilot-identity.yaml`, pilot only). The local compose files keep Docker's pools: CI runs
   several projects of them on one daemon, and fixed ranges there would collide. chrony takes
   commands from the two new ranges and, for one release, from the old two, because the play
   restarts chrony early and the running stack keeps its old addresses until the play's own
   restart; the next release drops them.
2. `check/pilot_compose.py` 1.8 merges every file list the repo runs on a host (the unit, the
   custody drop-in, the terms overlay, both, the try host's unit) and fails when a network has no
   subnet, two overlap, one overlaps a default pool or the VPC, or chrony does not take commands
   from every network `net` reaches the host through.
3. `check/pilot_networks.py` (part `host`) runs the pilot stack's networks on a Debian 13 test host
   with its own Docker: Kratos's networks made first as on 2026-12-10, then ten `down`/`up`
   cycles; and the unit's next start after a failed `up` left the old networks.
4. The unit gets `ExecStartPre=-` that removes this project's networks only when the project has no
   container; Docker itself refuses to remove a network with a running endpoint, and the `-` keeps a
   refused removal from blocking a start.

Closing a W8 recovered by hand: W8 refuses to run again once its play reached `Restart the stack`
and failed (exit 44), so its log and outage record stay. `W8R <commit> <input> <file>` records what
was done (the file), checks the host runs W1's images and serves through the records window,
appends the outage to `w8-outage.txt` and journals `budget breached`. After W8R, U7 compares as
usual and exits 45 when only the play family fails: not a pass. `all` goes on after U7's 45 only
when W8R passed, so U8 to F3 run, and U12 writes the recovery into the record and the
`pilot-release` pull request.

Build or buy (searched 2026-12-11): the standard fixes are an explicit, non-overlapping subnet per
network or `default-address-pools` in `daemon.json`; Docker has no setting that orders Compose's
network creation. The first is taken: the host's daemon configuration stays Debian's default, and
the stack carries its own addresses.
