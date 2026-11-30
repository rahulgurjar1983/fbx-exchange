# Spec 1za: how testers get funds on a rails journal (plan stub)

Status: stub, 2026-11-23. It holds the problem, today's behaviour, the requirements from Codex's
review of plan 1z round 2 (`~/claude/fbx-next/design-review-2026-11-18/plan1z-review2.md`,
findings 1 to 6), and the options. There are no slices yet. Custody slices 2 to 4 do not wait on
it. Measured on fbx-exchange `origin/main` 8a996579. No cargo was run.

## 1. The problem

A test journal launched with a `BTC/bitcoin-testnet4` rail (plan 1z) has empty houses. Testers
need BTC and USDT to trade. USDT has no rail on that journal, so it can come from nowhere but the
exchange itself.

## 2. Today's behaviour, from the code

- **The faucet.** The route exists outside production (`crates/fbx-api/src/main.rs:459`;
  `crates/fbx-api/src/http.rs:2338-2339`). At format 2 a claim credits 0.1 BTC and 10,000 USDT
  together, in the engine (`crates/fbx-core/src/engine.rs:524-540`, amounts `:10`, `:13`) and from
  the houses (`crates/fbx-server/src/book.rs:1788-1820`). It is `faucet_empty` unless both houses
  cover it (`book.rs:1798-1800`; `crates/fbx-server/src/ledgers.rs:1895-1899`). Its replay re-runs
  the request (`crates/fbx-server/src/replay.rs:758`). It is refused on mainnet (`book.rs:1785-1787`).
- **House adjustments.** `house_adjusted` is signed by both operators and posted to
  `/operator/v1/house_adjust` (`crates/fbx-api/src/internal.rs:168`, `:921-940`).
  - `seed` is refused in a journal with any rail (`ledgers.rs:1945-1947`; 1c line 166).
  - `gain` is taken with rails (`ledgers.rs:1946`).
  - The signed body carries no launch identity on a test journal
    (`crates/fbx-journal/src/custody_kinds.rs:771`, `:801`).
- **A house-deposit path exists.** A test journal's `house_address` is unsigned (1c line 111; the
  mainnet form, signed, is line 137). It is posted to `/operator/v1/house_address`
  (`internal.rs:166`, `:883-897`). A transfer to a house address is disposed of as `house_funded`
  and credited to the house (`ledgers.rs:3991-3995`; `book.rs:275`; 1c line 112). Such funding
  counts in the per-asset inflow `I` (1c line 158), so reconciliation sees it as chain money. The
  custody service journals and checks its rail's one house address at start (3a-3 section 3, on
  `~/claude/fbx-custody-svc1`).
- **No operator-signed transfer from the house to an account exists.** The only operator credit to
  an account is `suspense_credited`, which credits a suspense entry: a real deposit that arrived
  unbound (`internal.rs:167`, `:899-919`; 1c line 154). `git grep -n "house_transfer\|transfer_to_account" -- crates` finds nothing.

## 3. Requirements (Codex plan 1z round 2, findings 1 to 6)

1. **Replay of history.** Any change to the faucet's rule has a journaled activation or rule-version
   boundary. Old semantics hold before it, and old funded rails journals replay through it, from
   launch and from a snapshot.
2. **Mainnet.** The `seed` prohibition stays on every mainnet journal, an unrailed asset included,
   both live and on replay.
3. **The engine.** A claim that credits fewer assets changes the engine atomically
   (`engine.rs:524`), not only the book's credit list. Engine balances, the balance blocks and
   conservation hold after a claim, a trade and a withdrawal.
4. **No unbacked railed asset.** A `gain` on a railed asset is either refused for the pilot or needs
   verified chain backing. Reconciliation and withdrawal behaviour after one is tested.
5. **Seeds and gains are bounded and bound.** Whether "one seed" is an operating rule or an
   enforced invariant is stated. A signature cannot be replayed onto another journal that uses the
   same keys (a launch-bound signing domain, or a key pair per journal).
6. **Reconciliation scope for an asset with no rail.** It is stated and tested, in this plan and in
   3a-3 (section f reconciles "per asset", line 477 on the slice 1 branch): either it is never
   reconciled against a chain, or how it is reconciled.

## 4. Options

| Option | What | Code | Cost | Risk against section 3 |
|---|---|---|---|---|
| **(a) No code change** | The operators journal the rail's house address (custody's start needs it anyway). They send real testnet4 BTC to it, which is credited as `house_funded`. They sign one USDT `gain` (OpenSSL Ed25519; spiked in plan 1z's round 1: `pkeyutl -sign -rawin` gives 64 bytes). The faucet then pays both assets from backed or unrailed houses | none | S: an operating procedure, the signing step, testnet coins (0.1 tBTC per claim) | 1 to 3: none, no rule changes. 4: met if the runbook forbids a BTC `gain` (an operating rule, not enforced). 5: one fresh key pair per journal (plan 1z owner question 1) stops cross-journal replay; "one gain" is an operating rule. 6: USDT has no rail, so custody never reconciles it against a chain; 1c's internal equation still holds through `J`. To be confirmed in 3a-3 |
| (b) A versioned one-asset faucet | A rule version under which a claim credits only unrailed assets, atomically in the engine. `seed` is allowed for an unrailed asset on test journals only. Seeds are bound to the launch | engine, book, ledgers, replay, 1c, vectors | L, tier A, several review rounds | Meets 1 to 6 by construction, at the price of a rule version and a new signing domain |
| (c) No faucet on rails journals | Testers get USDT by a new operator-signed house-to-account transfer | a new record kind (about 22 edits each, gap map section 4), signatures, replay | M to L | Meets 4. Needs 1, 2, 5 and 6 for the new kind. Testers wait on the operators for each top-up |

**Recommended: (a).** It needs no code and keeps every rule as it is on main. Each risk is
closed by an operating rule that the pilot runbook states and the rehearsal checks:
- no BTC `gain`;
- one key pair per journal;
- the house funded by a real deposit.

Revisit (b) only if testers need more than the house can hold.

## 5. Owner questions, with defaults

1. Accept option (a)? Recommended default: yes.
2. How much testnet4 BTC to deposit to the house? Recommended default: 0.5 tBTC, five claims.
3. How large is the USDT `gain`? Recommended default: 100,000 USDT, ten claims.
4. Add "never a `gain` on a railed asset" to the pilot runbook? Recommended default: yes.

## 6. Measured on the live pilot (plan 1zb build 5, 2026-11-28)

- Option (a) takes 0.1 tBTC from the BTC house for every claim (`crates/fbx-core/src/engine.rs:13`),
  and `check/pilot_smoke.py` 5.5 claims twice a run. Pages found by a web search on 2026-11-28
  give 0.00001 to 0.01 tBTC per public faucet request. No faucet page was read, so this is
  **OPEN**. If it holds, option (a) cannot keep the faucet open.
- So the recommendation changes to **option (b)**, USDT only, with BTC by real deposits from public
  faucets. That is what the pilot tests. Until the owner chooses, a tester on the rails journal gets
  `faucet_empty`, and 1x runbook step 11's 5.5 cannot pass. Plan 1zb's W11 does not use the faucet.
- Owner question 1 is plan 1zb question 11.
- **The rule as built (overseer ruling 2026-11-29, second).** Not a rule version: the launch
  terms declare the faucet's assets in an optional `faucet_assets` list. Absent, a claim pays
  both assets as today, on any journal. `["USDT"]` pays USDT only and needs only the USDT house.
  `[]` refuses every claim with a typed reason. The terms are journaled in the launch, which is
  requirement 1's boundary. Old journals have no field, so they replay as they are. Plan 1zb
  16.2, gap 5, has the detail.
