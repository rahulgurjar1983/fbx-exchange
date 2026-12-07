# Plan 1zq: the operator path (gate G4)

Status: plan, 2026-12-04. Class A (custody records, money-moving overrides). Stacked on plan 1zo
(`feat/g3-ambiguous-withdrawal`, PR #318) because it submits 1zo's `attempt_resolved`. Updated 2026-12-07 for plan 1zr S2 (indexed house
addresses, signed seat addresses), which landed on main while this plan waited.

## Problem

A mainnet journal has ten pilot kinds (record format 2, "The mainnet pilot"). Eight are signed by
the operators, and `house_address` is signed too in a mainnet journal. The writer already checks
every one (`Writer::pilot_inventory`, `CustodyEvent::verify_mainnet_operators`), but the operator
listener routes only `house_address` (the test-journal form, which the writer refuses on
mainnet), `suspense_credit`, `house_adjust` and `limits_change` (`fbx-api/src/internal.rs`).

Since plan 1zr S2 (2026-12-05) a mainnet journal is a pilot-rules journal: its `house_address`
carries an `index` (0 on an Ethereum rail, null on a Bitcoin rail) inside the signed body, and a
seat's `deposit_address` is signed by both operators over bytes that include the seat's account
(`CustodyEvent::seat_signed_message`). The writer refuses a `house_address` without its index
(`a pilot-rules house address carries its index`).
Nothing builds, shows, signs or submits the other records, so an operator can neither enrol the
seats, add a wallet, resume a rail nor resolve an ambiguous withdrawal (spec 1p, "Not specified",
items 1 and 2).

## The records

The rule per kind is record format 2's "Pilot signatures" and spec 1m sections 2, 4 and 5;
`custody_kinds.rs:1050-1082` enforces it.

| Record | Route (operator listener) | Signed by | Signatures | What it changes |
| --- | --- | --- | --- | --- |
| `pilot_account_enrolled` | `POST /operator/v1/pilot/pilot_account_enrolled` | both operators | 2 | binds an account to a seat (`retail-1`, `retail-2`, `maker`, `auditor`) |
| `owner_wallet_added` | `.../pilot/owner_wallet_added` | both | 2 | an owner address becomes pending; active 24 h later |
| `owner_wallet_removed` | `.../pilot/owner_wallet_removed` | both | 2 | the address is removed at once; a live attempt to it gets a safety cancel |
| `owner_wallet_confirmed` | `.../pilot/owner_wallet_confirmed` | both | 2 | an address a recovery suspended is active again |
| `house_address` (mainnet form, with `index`) | `.../pilot/house_address` | both | 2 | the rail's house address: change and cancels go there; the tool sets `index` to 0 on an Ethereum rail and null on a Bitcoin rail, as the writer requires |
| `rail_paused`, cause `operator` | `.../pilot/rail_paused` | **either** operator | **1** | the rail is paused: no credits, no address display, no new prepares, bumps or first broadcasts |
| `rail_resumed` | `.../pilot/rail_resumed` | both | 2 | clears paused (not closing, not funding stop) |
| `rail_closing` | `.../pilot/rail_closing` | both | 2 | the rail closes for good |
| `attempt_resolved` | `.../pilot/attempt_resolved` | both | 2 | books an uncertain or ambiguous attempt paid or not paid (spec 1m s.4, plan 1zo) |
| `house_adjusted`, `limits_changed` | existing `house_adjust`, `limits_change` | both | 2 | unchanged here |
| `deposit_address` under pilot rules (plan 1zr S2, spec 001zs) | none on the operator listener: the custody client's `address` call carries it (plan 1zr section 6, slice S6, not built) | both | 2 | a seat's deposit address with its `index` (null on a Bitcoin rail, the network's next index from 1 on an Ethereum rail), `nonce` and `operators` (tag `fbx-deposit-address-v1`); the signed bytes include the seat's account, so a signature binds the address to one seat. The tool drafts, shows, signs and verifies it; it does not submit it |

Spec 001zs's manual flow also has both operators end an expired attempt's withdrawal with
`withdrawal_failed` after a final cancel; that record is the custody side's (the manual adapter,
G7b), not this tool's, and an operator's 60-minute expiry (001zs R1-R3) changes nothing here: the
tool signs records, never transactions.

Each route takes the record's body exactly as it is journaled (`operators` included) and refuses a
body of another kind than its path, a `rail_paused` whose cause is not `operator` (the service's
causes come through the custody listener, unsigned), and everything the writer refuses: a wrong
signature count, an unknown key, a signature over another launch hash or generation (the message
binds both), a used nonce. A refusal writes nothing. `GET /operator/v1/identity` answers the
journal's launch hash, its current generation, whether it is mainnet, and the two operator keys,
so the tool can refuse a wrong journal before anyone signs.

**Stopping is easier than starting.** One operator key pauses a rail; resuming needs both. A
paused rail stops deposits being credited and stops new withdrawals leaving, together. The record
format has no one-key record that stops only deposits or only withdrawals, and none that halts
trading: stopping only withdrawals is `limits_changed` with `day` and `exchange_day` 0 (two keys),
and a market halt is gate G16 (today only stopping the writer stops trading, 1m s.5). Splitting the
pause would be a record-format change; this plan does not make one.

## The tool: `fbx-operator`

A small separate binary in a new crate `crates/fbx-operator`, depending on `fbx-journal` (so the
signed message is built by the same code the writer verifies with) and `reqwest` with rustls (the
version the workspace already uses). It is not a subcommand of `fbx-exchange`: the operator's
machine needs no server code and no server setting, and the binary holds nothing secret.

- The HTTPS client trusts **only** the CA in the pin file's `--ca`, not the system store or any
  built-in root (reqwest 0.13's `tls_certs_only`; its `add_root_certificate` merges with the
  platform verifier's roots).
- `fbx-operator identity --server URL --ca F --cert F --key F > journal.pin` reads
  `GET /operator/v1/identity` over the operator listener's mutual TLS (spec 1p: through the
  Session Manager forward) and writes the pin: launch hash, generation, network kind, operator
  keys. The operator compares the launch hash with the launch ceremony's record once.
- `fbx-operator draft <kind> --pin journal.pin [fields] --out request.json` builds the unsigned
  body with a fresh random nonce and writes it with the pin's launch hash and generation. A
  `house_address` gets its `index` from its rail (the operator sets none: a given one is refused).
  A `deposit_address` takes `account` (the seat, 32 hex), `rail`, `address` and, on an Ethereum
  rail, `index`; the account is kept beside the body in the request file, since the journal
  holds it outside the body, and is part of the signed bytes. A Bitcoin rail takes no `index`
  (null), an Ethereum rail needs one from 1 to 2^31 - 1 (0 is the house's).
- `fbx-operator show request.json` prints the record in plain words, for example "This resumes
  the rail BTC/bitcoin (Bitcoin mainnet) in the journal launched as 3f2a…, generation 4b8c…. It
  needs both operators' signatures; it has 1."
- `fbx-operator sign request.json --pin journal.pin --public-key op1.pub` refuses a request whose
  launch hash, generation or network differs from the operator's own pin, or a rail that is not a
  pilot-rules rail, before it asks for a signature. It then prints the plain words and the
  **signing hash** (the SHA-256 of the exact bytes the key will sign) and asks the operator to
  type the hash's last 6 characters; `--yes-i-read-it LAST6` gives them for a script. No
  confirmation, or a wrong one, means no request to the agent and no change to the file. Only then
  it asks the operator's **ssh-agent** (`SSH_AUTH_SOCK`) to sign the exact message. The tool
  checks the agent's answer against the public key and the exact bytes before it adds the
  signature or writes the file; a signature that does not verify (a wrong key loaded under the
  name, a foreign or damaged answer) is refused in plain words. A second operator runs the same
  command on their own machine on the file the first one sends (after `show`); signatures are
  kept by operator key, rising.
- **Rail sets.** A pilot-rules journal is a mainnet journal or a rehearsal journal (plan 1zr
  section 3), and its pin says `mainnet: true` either way. The tool takes the rails of every
  such set: `BTC/bitcoin`, `ETH/ethereum`, `USDT/ethereum`; `BTC/bitcoin-testnet4`,
  `ETH/ethereum-sepolia`, `USDT/ethereum-sepolia`; and the CI set `BTC/bitcoin-regtest`,
  `ETH/ethereum-anvil`, `USDT/ethereum-anvil`. A `house_address` index is 0 on every
  Ethereum-family rail (network `ethereum` or `ethereum-<name>`) and null on every Bitcoin-family
  rail. The journal itself still refuses a rail its launch does not name. Today the writer refuses
  to start a rehearsal journal (`ledgers.rs`, "waits for plan 1zr's later slices", snapshot S5), so
  the tool's tests for those rails run against the journal crate's rehearsal vectors, not a
  writer.
- **Text the operator reads.** A request's text fields (evidence above all) may hold no control
  character, no Unicode format character (bidirectional controls U+202A-202E, U+2066-2069,
  U+200E/F, U+061C, zero-width characters, the byte order mark) and no line or paragraph
  separator: `draft` and every read of a request file refuse them, so the plain words cannot be
  made to read differently from the bytes signed.
- `fbx-operator submit request.json --server … --pin journal.pin` checks the signature count the
  kind needs and verifies every signature against the pin's keys first, then posts. A
  `deposit_address` is verified the same way (the signed bytes with its account) but is never
  posted: the operator listener has no route for it, and the tool says so before any network
  call, dry run included.
- `fbx-operator pause --rail R --pin … --public-key … --server …` drafts, signs and submits a
  one-key pause in one command.
- `fbx-operator key op1.pub` prints the 64-hex operator key of an OpenSSH Ed25519 public key.
- Every command takes `--dry-run`: it prints what it would do and writes, signs and sends
  nothing (no file, no agent request, no network call).
- The tool never reads a private key: signing goes through the agent, so the key can be a
  passphrase-protected file loaded with `ssh-add`, or a card the agent fronts (an OpenPGP card's
  Ed25519 key through `gpg-agent`'s ssh support). It prints and logs no secret; the TLS client key
  is read by rustls only.

**One kind of operator key.** Plan 1zp (recovery, `feat/g14-recovery`) has its approvers sign with
`ssh-keygen -Y sign -n fbx-recovery` and lists their keys in `deploy/recovery/allowed_signers`, an
OpenSSH Ed25519 key per approver. The operator keys here are the same keys: an `ssh-ed25519`
public key's 32 bytes are the journal's operator key, and the agent's signature for an
`ssh-ed25519` key is a plain Ed25519 signature over the bytes it is given, which is exactly what
the journal verifies. So one key per device serves both: `ssh-keygen -Y sign` for recovery
approvals, the agent for journal records. A FIDO security key (`ed25519-sk`) does **not** work
for journal records: its signature covers the authenticator's data, not the message, so it does
not verify as a plain Ed25519 signature; supporting it would be a record-format change.

Spike (2026-12-04, OpenSSH 9.6p1): a throwaway `ssh-keygen -t ed25519` key loaded into a fresh
`ssh-agent`; a sign request over a pilot message returned `ssh-ed25519` and 64 bytes that RFC
8032's reference code (`check/ed25519_rfc8032.py`) verifies for the message and refuses for a
changed one; `ssh-keygen -Y sign -n fbx-recovery` with the same key succeeded. A key built from
the mainnet vectors' operator secret, loaded with `ssh-add`, shows the vectors' operator key
`e785…9683`.

Build or buy (searched 2026-12-04): `ssh-agent-client-rs` 1.1.4 and `ssh-key` 0.6.7 are the
existing Rust clients. `ssh-key` needs `signature` 2 and `ed25519-dalek` 2, where the workspace
has `signature` 3 and `ed25519-dalek` 3, and `deny.toml` refuses a second version of a crate. The
agent's sign request is one message each way (OpenSSH's `PROTOCOL.agent`, draft-miller-ssh-agent,
messages 13 and 14), so the client is written here, in about sixty lines, with the real
`ssh-agent` in its tests. The signing itself stays OpenSSH's.

## The owner's keys (runbook section)

Not done by agents; no key is created by this change.

1. On his first device: `ssh-keygen -t ed25519 -C fbx-operator-1 -f ~/.ssh/fbx-operator-1`, with
   a passphrase. On his second device, the same with `fbx-operator-2`. Each private key stays on
   its device; one encrypted copy of each (the passphrase-protected file on a USB stick) is kept
   offline, the two copies in different places.
2. He sends only the two `.pub` lines. `fbx-operator key fbx-operator-1.pub` prints each as the 64
   hex characters the launch terms name; the same `.pub` lines go into
   `deploy/recovery/allowed_signers` for recovery approvals.
3. To sign: `ssh-add -c -t 600 ~/.ssh/fbx-operator-1` (the agent asks the passphrase, asks again
   for each use and forgets the key after 10 minutes), sign, then `ssh-add -d
   ~/.ssh/fbx-operator-1`. After any exchange restart, read the journal identity again and
   compare it with the pin; run `show` on every request file from the other key holder before
   `sign`.
4. A lost key cannot be replaced in a running journal: the launch names both keys, so a new
   journal is needed (1m s.6). That is why each has an offline copy.
5. The operator listener's TLS client leaf (spec 1p) is a separate credential on the same
   device, issued by the operator CA.

**What G5 needs from this:** the launch terms' `operators` are the two hex keys of step 2;
`fbx-operator key` is the conversion; the launch renderer (1p 9e/9g, PR #247 parked) takes them
as given and the pin's `identity` read checks them after launch.

## Tests, each red before its code

In `crates/fbx-operator/tests` (real `ssh-keygen` and `ssh-agent`; a missing tool fails the test,
never skips) and `crates/fbx-api/tests/http.rs` (the operator routes over the mainnet vector
journal, whose operator keys are loaded into a real agent from the vector secrets):

1. each record kind in the table, drafted and signed by the tool through the agent, is taken by
   the writer through its route, and a replay from the launch reads the same;
2. a two-key kind with one signature is refused by `submit` before it posts, and by the route;
3. a request for another generation or launch hash, or a test rail, is refused by `sign` before
   the agent is asked (the test runs with no agent at all);
4. a one-key pause is taken with only one operator's key in the agent; a resume with that one key
   is refused;
5. `--dry-run` of each command leaves no file, sends no request (no listener) and asks no agent;
6. a `rail_paused` with a service cause is refused on the operator route;
7. (plan 1zr S2 forms) the mainnet vectors' `house_address` and seat `deposit_address` records,
   drafted from their own fields and nonce and signed by the tool through the agent, equal the
   vectors' bodies and signatures byte for byte (Ed25519 is deterministic and the vectors'
   signatures come from the checker's independent Python side); every route test's
   `house_address` carries its index; a tool-signed seat address of another seat is taken by the
   writer's replay, and the same signatures recorded for a different account are refused;
8. a seat address with one signature, with a stranger key's signature, or checked for another
   account than the one signed is refused by `verify`; `sign` refuses a key that is not the
   journal's before the agent is asked; `draft` refuses an index on a Bitcoin rail, none or 0 on an
   Ethereum rail, and any index on a house address; `submit` of a seat address names the missing
   route and reaches no server; the plain words show the seat's account and the index.

9. (review 2, 2026-12-07) `draft`, `sign` and `verify` take every rail of the three sets, the
   tool reproduces the rehearsal vectors' signed records byte for byte (house index 0 on
   `ETH/ethereum-sepolia`, null on `BTC/bitcoin-testnet4`), and a rail of no set is refused;
10. the command line's `sign` shows the plain words and the signing hash and signs only after the
    last 6 characters (typed, or `--yes-i-read-it`); none, a wrong one or an empty input leaves the
    file as it was and asks no agent;
11. a stand-in agent that answers with a signature of another key or of other bytes is refused,
    and the file is not written;
12. a listener whose certificate chains to a CA other than the pinned one is refused even when
    that CA is the system store (the child process runs with `SSL_CERT_FILE` naming it), and the
    same listener pinned to its own CA is read;
13. control, bidirectional and other format characters in any text field are refused by `draft`
    and by every read of a request file, `show` included;
14. a journal with a generation change (a `region_loss_recovery` record) and tool-signed pilot
    records right after it is taken by the writer, by a replay from the launch and by a restore
    from a snapshot taken after the recovery plus its tail, all three answering the same. Every
    generation opens with a marker record (`launch`, `format_upgrade` or the recovery record, made
    only by their constructors in `chain.rs`), so the writer's head generation and the replay's
    record generation are the same number; the test pins that.

Wrong builds: the route skips the signature count; `sign` skips the pin check; dry-run posts; the
seat's message leaves out the account; `draft` takes the house index from the operator; `submit`
posts a seat address; `sign` skips the confirmation; the agent's signature is not verified
locally; the client trusts the built-in roots; the house index is null on a Sepolia rail.

## Not built until plan 1zr S6

The delivery of a seat's signed `deposit_address`: the writer takes it only through the custody
client's `address` call with `index`, `nonce` and both signatures (plan 1zr section 6), which S6
builds, and `Writer` has no public call for it before then (it is read back by replay only). The
tool signs it now so the owner can do the four signing sessions; the file waits for S6. This
plan adds no operator route for it, because the plan's own call is the custody listener's.

## Not proven here

The Session Manager path to the listener, a hardware card behind `gpg-agent`, and a second
operator who is a different person (both keys are the owner's: key separation, not two-person
control, 1m s.6).

## Review

Codex review 1 (2026-12-04, `design-review-2026-11-18/g4-codex1.txt`): no P1. Three P2s.
- A signed record could leave mutual TLS over a plain `http://` server or a redirect: fixed, the
  tool refuses any server that is not `https://` before it reads a file or connects, and follows
  no redirect (test `a_server_that_is_not_https_is_refused_before_anything_is_read_or_sent`).
- The plain words left out signed fields (a resolution's block hash, a wallet's proof, a house
  address's asset): fixed, every signed field but the nonce is shown
  (`the_plain_words_show_every_field_an_operator_signs`).
- A hostile agent could announce a 4 GiB answer or never answer: the answer is bounded at 64 KiB
  (`an_agent_answer_longer_than_any_signature_is_refused_without_reading_it`). A time limit is
  not added: a hardware card's PIN prompt has no fixed length, the agent is the operator's own
  process on his own device, a stuck one shows as a command that waits (Ctrl-C ends it), and
  either key alone can pause from the other device.

Independent review 2 (2026-12-07): no blocker; seven conditions, all done in this plan: rehearsal
rails and the Ethereum-family house index, a typed confirmation before `sign` asks the agent,
local verification of the agent's signature, a client that trusts only the pinned CA, refusal of
control and format characters, the generation test (item 14: no divergence; the test passes
before and after, it records the agreement), and the runbook lines (`ssh-add -c -t 600`, re-read
the identity after a restart, `show` before `sign`).

Build or buy for the character check (searched 2026-12-07): `alint-rules`' `no_bidi_controls` is
internal to a linter, `rtl-flip-detect` and `unicop` cover the nine bidirectional controls or a
source-code scan, none the format category or a line separator; the standard library has
`char::is_control` only. The check is a `matches!` over the Unicode format ranges (UAX #9, UTS
#39), about twenty lines, with its tests.
