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

## 2a. The rollback rehearsal (U33 to U39)

`check/upgrade_rehearsal.py --rollback`, each release in its own `deploy/aws/pilot-settings.json`: the old release writes
an hourly snapshot; the new one is upgraded onto it; the old one comes back on its OWN snapshot over the new one's records
(U37), as after a failed rollout; the new one goes forward and writes a snapshot; the old one comes back on that (U35).
Between any two starts every kind of order is made: resting, IOC, partly filled, modified, replaced, cancelled, refused, and
on the new release a user signs up and claims from the faucet before the first rollback. Three rejected places (`funds`,
`collar`, `self_trade`), which only an older release journaled, are appended by hand. Each start must keep every user's open orders,
balance, history, first answer to a repeated `client_id` and reason for a gone order, be inside `START_BOUND` and never
restart (U33, U35, U37); U34 is the new snapshot's form, U36 the chain and a new order, U38 keys, sign-in and sign-up on
the old release, U39 every start's log. A replay re-encodes each snapshot record, so a changed encoder never starts. Each
start prints the record kinds it replays and the ones the pilot can write that it does not. `request_queued` is not one of
those: the server seals and settles in one step (`Service::seal`), so no request meets a sealed batch. Answers are compared
by the fields the older of the two releases gives: a field the newer one adds is no change, a missing or changed one is. The
failed snapshot line is the rollout's own (`deploy/aws/rollout/snapshots.py`).

The clock is set only on a GitHub-hosted runner with the exchange and the front stopped, forward, at most 2 h 10 min in
total, and set back when the run ends or fails. SIGTERM or SIGKILL leaves it ahead: harmless on a runner thrown away after
the job. Not covered: record format 2, the pilot's journal size, the rollout's play, its host and older compose files.

`upgrade-snapshots.yml` runs it alone on each push to `main`, from the release `pilot_release.py` names, read
before the first step of the clock. It takes the place of `--snapshots` (U17 to U22) and `--switch` (U23 to
U27), both deleted: the pilot's journal is record format 1 with compressed snapshots on, and
`crates/fbx-server/tests/writer.rs` keeps the switch fixtures. `--prune` (U28 to U32) stays for the pull
request that turns pruning on, which must add it to the workflow.

## 3. PR 2: one command

`pilot-rollout.sh <id> all <commit> <input>` runs journaled, resumable steps in the order above
and stops at the first failure with the journal showing where; a re-run skips finished steps.
Per-rollout variation (expected changed tasks, routes, migrations) is the reviewed input file.
Steps U1 to U12, C1, C2, F3 and their exit codes are in `docs/pilot-runbook.md`; W1 retries once, and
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
- Identities and key-store accounts keep today's rule: every one of the before-record must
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
- The runbook says to set `sign_up` in `deploy/aws/pilot-settings.json` and lists what to watch in the first
  days: the sign-up, emailed-code, faucet and feedback day ceilings and SES sending statistics.

### 7.1 What testers do themselves during a rollout (issues #371 and #619)

- **Orders (exit 26).** `record.sh` builds the open orders from journal rows alone, and an order's
  number is the row that accepted it. So U7 notes a change when rows after the before-record can
  explain it: each new order's row is past the before-record's head and not past the head after, and
  with no new order the open lots and the accounts only fall. Anything else fails. U2 reads the head
  (`pgstate.sh`) before the orders, so an order placed between the two reads is not taken for an old
  one. The chain family (exit 23) vouches for the rows: the last 1,000 before the head and all after.
- **Sessions (exit 25).** A logout or a password change keeps the session's row and ends it; five
  wrong codes delete all rows of one person. A lost table or a sign-out of everybody ends every
  session. So one session of the before-record that is still active clears both. With none left, U7
  fails when under half of the table's rows remain, new sessions not counted, or when three or more
  people had sessions with time left: one or two who log out within the hour are ordinary.
- **What U7 no longer sees in the sessions:** a sign-out by us of one or two people, or of many when
  one stays; and lost rows when one session stays or half the rows do. Each costs a new sign-in, no
  money. One person who owns over half the rows and locks himself out can still stop a rollout.
- **A full day.** 429 `signup_paused` or `email_paused` on the open probe or the open smoke, and 429
  `feedback_paused` on any smoke, pass and name the part that was `NOT EXERCISED`; an invited pilot
  fails on the first two. Each such smoke is a line in `pilot-smoke-not-exercised` on the deploy
  runner until a whole smoke removes the file.
- **The feedback watch.** The last step of every `deploy-pilot` run (`pilot-feedback-watch.sh`) writes
  the count of unread rows that are not the smoke's to the runner's `feedback-unread.log`, or that it
  could not read it; the public log has no number. What has waited over 24 hours, a row or a smoke
  that is not whole, goes to the owner by the SNS topic `fbx-pilot-alerts`, at most once a day, with
  no text and no address. "Since" is when this box first saw a count above zero, or saw it fall
  (somebody read them): the host gives no age. A message that starts `rollout smoke` is not counted.

### 7.1a Added record format or rule version declarations (owner decision pending)

`auto_input.py` greps `pub const` lines whose names hold `FORMAT` or `RULE_VERSION` in the journal,
io, server and budget sources at both commits. Only new lines, with every old line present and
unchanged, give `NOTE record-format-added` and no stop, if no new line is in
`crates/fbx-server/src/writer.rs` or reuses an existing name, and no line of `writer.rs` that holds
`FORMAT` or `RULE_VERSION` changed. Any other difference is the blocking stop `record-format`.
Not checked by the tool: the value the live writer takes through other code (a default in another
file, a literal). The first start of a format-3 generation on the pilot, the activation, stays a
planned step and is not made automatic. `python3 -I check/auto_input_selftest.py` covers each case.

### 7.2 An automatic stack release applies the commit's sign-up setting (owner, 2026-12-29)

`auto_input.py` takes `sign_up` from `deploy/aws/pilot-settings.json` at the commit being rolled
out. Changing it to `open` or `invited` gives `AUTO stack` with one `NOTE sign-up` line. U1 and
W8 refuse open sign-up on a host with custody listeners. W8 applies the input's mode, U7 proves
the result and reports a change from the host's previous mode, and U9 runs the smoke in the
input's mode. `python3 -I check/auto_input_selftest.py` checks both directions of the setting
change. `python3 -I check/pilot_rollout_selftest.py` covers the play, proof, smoke and custody checks.

`record.sh` follows an order its owner changed: a modify sets the size, a replace ends the order and
opens one with the row's own number. Before, one such row stopped every later rollout at U2.

## 7a. Fast releases (owner, 2026-12-29)

The owner ordered: no daily backup window, releases first. Measured on rollout `auto-20261228-184156-5639f73e`:
33 minutes from its start to live, 49 more to close.

- **One ask to Terraform.** Every host call ran `terraform init` and `terraform output` first, about 22 s, to learn one address.
  U1 to C2 made 23 such calls, W1 five, the play eight, the smoke two. A rollout now asks once and keeps the outputs in
  `~/.config/fbx/pilot-outputs.json`; `pilot-tf.sh output` reads that file when `FBX_PILOT_OUTPUTS` names it.
- **No look at the box.** The Timeshift window, the Timeshift process, io pressure, containers and the horizon are
  gone with C1 and `idle`. They held eleven runs in the window and declined two rollouts for load, one 9 minutes in, and never found a fault of the exchange.
- **No wait that only watches.** U5 is gone: C2 names the rows the start replays. U7 goes on when the watcher has timed the new
  exchange, not 300 s later. An automatic release skips F3.
- **The before-record runs beside.** `record.sh` reads every order row, 75 s on the pilot. In an automatic release U2 runs beside
  U3, W1 and U4, and must have passed before U6.
- **After the release.** `late` reads the host 70 minutes or more after the restart: no restart, the new process's own
  snapshot, no failed one. A finding opens or updates one `deploy-plan` issue. Nothing waits for it.
- **A failed check after W8.** Once W8 records a pass, that commit is the running release. If a later step fails,
  the automatic rollout closes its id and drops its own host lock. The deployment records the running stack
  commit, while the run fails and opens a `deploy-plan` issue with the step and exit. The next release uses that
  commit as its starting point. If the lock drop cannot be confirmed, a `deploy-halt` issue names the lock.
  A failed W8 still halts. `python3 -I check/pilot_rollout_selftest.py` checks the lock and
  `python3 -I check/auto_deploy_selftest.py` checks the record, notice and next release.
- **Main may move.** A commit once chosen is deployed. While main's head still runs its checks, the newest older
  commit whose evidence is green goes first.
- **Images ahead.** The push that starts CI starts a run that pushes the images to the registry; W1 then finds them and builds nothing.

- **Image reuse.** The newest successful stack deployment supplies the prior images. For the front,
  `pilot-running-release.sh front` takes the newest successful page or stack deployment. The automatic
  rollout passes its live page commit to the image push. `auto_input.py --registry` compares a tag
  already published for the target with the stack's digest. When the target tag is absent, it checks
  whether the push can reuse the prior digest. An absent reuse tag means a build and an expected
  stack reload, even with the same inputs. U1 requires proof of the running stack and its rollback
  release. The push, release lookup and input selftests cover these cases.

- **Images from GitHub.** A home build of a changed engine took 12 to 40 minutes, and the upload is slow. `pilot-images.yml`
  builds the five images of each merge on a hosted runner and pushes them; a release pulls them. No key is stored: GitHub's
  identity token gives an hour in the role `fbx-pilot-images`. Bought, not built: GitHub OIDC with an IAM role, and BuildKit's
  S3 cache. Behind the variable `FBX_PILOT_IMAGES` until the role is applied.

- **Releases from GitHub.** The play is some 140 round trips; from Sydney each costs about 2 s. Job `hosted` runs the same scripts
  near the host, with a role for an hour and a tunnel (EC2 Instance Connect Endpoint: no open port, no agent, no charge) in place of
  the home address. Its inputs and records live in a private bucket. Rejected: SSM Session Manager (an agent and a wider host
  role), a security group rule for the runner's address (a public runner's address opens SSH). Behind `FBX_RELEASE_RUNNER`.

What stays: U1's proof of the running release, the backup, the journal and format rules, the host lock, one release at a time,
custody listeners off with open sign-up, W8's check that the exchange serves, U7's comparison and the smoke.

### 7a.1 Restart evidence for image reuse

`python3 -I check/rollout_play_truth.py from-rollout check/fixtures/rollout-play /tmp/fbx-rollout-play`
extracts `The stack's settings` and `Restart the stack` among the changed tasks. The captured
`check/fixtures/rollout-p14-w8/w8.log` also records both as changed. These are mixed changes and
record play tasks. The isolated outcomes below come from the selftest cases and the Compose commands.

| Release | Restart outcome | Offline check |
| --- | --- | --- |
| Page only | The page switch recreates the front alone. | `python3 -I check/pilot_rollout_selftest.py`, case G.1 records the front switch by digest. `rollout/host/page.sh` uses `up --no-deps` and checks the other container IDs. |
| Exchange image only | The stack handler reloads Compose. The exchange is recreated and the front keeps its digest. The front shares the exchange's network namespace, so the unchanged digest alone cannot prove the front stays running. | `bash check/push_images_selftest.sh` checks the exchange build and the reused front. `python3 -I check/auto_input_selftest.py` checks the settings task and stack handler. |
| Nothing changed | With all digests held and no page override, no restart handler runs. | `python3 -I check/auto_input_selftest.py` expects an empty changed-task list. |

The stack unit uses `ExecReload` to run `docker compose up -d --no-build --remove-orphans`.
[Docker's `compose up` reference](https://docs.docker.com/reference/cli/docker/compose/up/) describes
recreation on image or configuration changes. The fixtures do not give container-by-container restart
timestamps for these three releases.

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

## 9. Issue #384: a records snapshot that failed and recovered, and closing p12 and p13

Class B (deploy tooling), written after rollout p13-20261211 stopped at F2. Proved only in
`check/pilot_rollout_selftest.py` against its fake host; nothing is sent to the real pilot while
building it.

What happened: at 07:00:04Z the exchange logged `records snapshot failed: storage: request has timed
out ... after 3.75s` and at 07:02:02Z `records snapshot works again`, with a snapshot stamped
07:02:00. F2 took its evidence at 07:01:15Z, between the two, and refused, correctly. F2 can only
refuse, so F3 and U12 never ran and `deploy/aws/pilot-release` stayed behind a release that is live.
The first try on the hour failed in three of the last four hours, before and after the release, so
this is not caused by p13 (the cause is issue #384 part 1, not this section).

Plan:

1. `deploy/aws/rollout/host/snapshots.sh` prints every log line of the running exchange that names
   a snapshot, not the last five, so no failure since the start can fall out of the evidence.
2. `deploy/aws/rollout/snapshots.py <evidence> <epoch before W8>` judges an F step's evidence: no
   `records snapshot failed` line, exit 0. A breach, exit 46, only when all of these hold: every
   line naming a failed snapshot has the exchange's form `<time> fbx-exchange: records snapshot
   failed: <error>`; the last snapshot status line is `<time> fbx-exchange: records snapshot works
   again`, at or after the last failure; the newest snapshot in the journal is stamped after the last
   failure; and it is from the new process (its epoch is above the lease epoch of the before-record).
   Anything else with a failed line exits 1: a failure with no recovery after it, a recovery without
   a newer snapshot, a newer snapshot from the old process, or a line it cannot read.
3. F1 to F3 refuse a restart first (exit 1, as today), then run the judge. On 46 the step journals
   `<step> breach` (number of failures, first and last failure, recovery, newest snapshot and its
   epoch), keeps the judge's words in `snapshots-<minutes>-verdict.txt` and exits 46: never a pass.
   F3's check that the newest snapshot is from the new process still applies on a pass. A rerun of an
   F step keeps the earlier evidence as `snapshots-<minutes>-<time>.txt` before it takes new evidence.
4. `all` goes on after a 46 from F1, F2 or F3 only when that step journaled `breach`; a resumed run
   skips an F step whose last end is 46 with a breach. After U12 it ends with `CLOSED all: ...
   with a breach ...; not a pass` and exit 46, never `PASS all`, when any F step journaled a breach.
5. U12 refuses (exit 1, no record, no pull request) unless F1, F2 and F3 each ended 0, or ended 46
   with a breach journaled. Its record names every breach with the judge's words, and the
   `pilot-release` pull request body says the snapshot failed, recovered and was recorded as a
   breach, not a pass.
6. Closing a rollout that a later one superseded: `superseded <commit> <input> <what was done>
   <later id> <later input>`. For a W8 whose restart failed (the case W8R closes) when the host has
   since moved to a later release, so W8R's check that the host runs this rollout's images can no
   longer hold. It refuses unless: W8 reached `Restart the stack` and failed and `recovered.py`
   passes; no W8R and no U12 ended 0; the file is not empty; the later rollout's journal is pinned
   to another commit and to the later input's sha256; the later input's `from` is this rollout's
   commit; the later rollout's U1 ended 0 (it proved the host ran this commit's images and
   `pilot-release` at its commit named this one); and the later rollout's W8 ended 0 or W8R
   recorded. It copies the file to `w8-recovery.txt`, adds `OUTAGE /v1/live budget breached ...
   (superseded by <later id>)` to `w8-outage.txt`, journals `superseded closed` with
   `"budget":"breached"`, writes the record file saying U7 to F3 and U12 of this rollout did not
   run and which later step proved what, and exits 47: closed, not a pass. `all` on that rollout
   refuses afterwards. It changes nothing on the host and opens no pull request.

Why 46 and 47: the codes in use are 21 to 34, 42 to 45 and 75 (`docs/pilot-runbook.md`).

Closing p13-20261211 (stopped at F2, exit 1): from a checkout of the commit that carries this
section, at least ten minutes past an hour so the hourly try is over, run the same `all` command
with p13's commit and input. U1 to F1 are skipped as finished; F2 and F3 take new evidence (F2's
first file is kept) and end 0 or 46; U12 writes the record and opens the draft pull request that
moves `deploy/aws/pilot-release` from 8103059d to 6795c492. Check L.12 ties p13's input to the
release: it now passes while the pointer names either the input's `from` or the commit p13
rolled out (`6795c4921d2b365fda53ed36d54bd0cf5b59b7b5`), and fails on any other, so the pointer
moves without breaking the tie and the next rollout's input replaces L.12.

Closing p12-20261211 (W8 failed at the restart, recovered by hand at 20:27:45Z, pointer moved by
hand in #381): W8R would refuse, because the host now runs p13's images. Run `superseded` with
p12's commit and input, a file with the hand recovery's commands and times, and p13's id and input.

Review of #384 (Codex terra, read-only): an F step counts as passed only when its last end is 0,
so a rerun that refuses after an earlier pass stops `all` and U12; the judge reads the restart and
the newest snapshot only from the evidence's lines before `SNAPSHOT_LOG_LINES:`, ends the log
section at the last `EXCH_LOG_LINES` line followed by `DONE`, and refuses status lines that are not
in time order; `superseded` refuses a later rollout pinned before this W8 ended; L.12 also requires
p13's input to keep its reviewed `from`, 8103059d.

Build or buy (searched 2026-12-11): deployment tools with post-deploy verification (Argo Rollouts
analysis runs, Spinnaker canary analysis, Flagger) have pass, fail and inconclusive results; none
journals an operator's step-by-step rollout or reads this exchange's log lines. The judge is ours;
the pattern (a third outcome that is neither pass nor silent retry) is theirs.

## 10. One follow-up instead of three (issue #612, slice 5)

Class B. F1 (+15 minutes) and F2 (+40) are gone; sections 1, 6 and 9 describe them as they were.
Each read the same facts as F3: the whole log since the exchange started and its restart count.

1. F3 asks once at its start, then from 2 minutes after the first hour since U7 began, and passes at
   the first reading that shows a snapshot from the new process, no failed one and no restart. A
   restart stops it at once. With `--wait` a failed snapshot has until the bound to be followed by a
   newer one, a breach (46). The bound stays 70 minutes after U7 began.
2. The `idle` horizon ends with the play: the closed window starts at 9:03 in Sydney, not 7:53.
3. `pilot-rollout.sh <id> late` reads the host once more, 70 minutes or more after U7 began, for
   the last stack rollout. `auto-deploy.sh` asks for it and opens one `deploy-halt` for a restart, an
   exchange that does not run, a failed snapshot with no newer one after 20 minutes, or three runs
   in a row over 20 minutes with no readable answer; before that it prints `WAIT` and deploys
   nothing. It also reads the older release just before a newer stack rollout begins. A snapshot that worked again
   is a breach in the record and in one issue that stops nothing. It also compares the exchange's
   start time with F3's, so a container made again with a restart count of 0 is seen.
4. The price: a restart is found later. F1 and F2 saw one by +15 or +40; now F3 sees it at up to
   +62, and one after F3 passed waits for the late reading.
