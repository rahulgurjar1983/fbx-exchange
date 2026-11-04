# Spec 3: custody, deposits, withdrawals and reconciliation

Status: draft for Rahul's review at milestone 2, after 32 Codex rounds, 2026-11-05. Rahul asked for the whole
exchange (specs 1 to 5) and a live smoke test with his own Bitcoin and USDT wallets, USDT on
both Ethereum and Tron, with at most US$100 on the exchange (2026-11-04). He reviews it at the
build plan's milestones.

## What this is

Real coins in and out: Bitcoin, and USDT on Ethereum (ERC-20) and on Tron (TRC-20). It adds
deposits, withdrawals, the keys that move coins, the client money ledger, the check of that
ledger against each chain, and what spec 1 left to it: making participants whole after a
region loss. It plugs into spec 1 through the deposit event spec 1 leaves for it and replaces
nothing spec 1 builds.

It runs in three settings, chosen by config:

- **Local and CI:** Bitcoin Core in regtest, anvil for Ethereum and Tron's TRE image, in
  Docker, with the same contracts and scripts as the real chains.
- **Certification:** Bitcoin signet, Ethereum Sepolia and Tron Nile. Coins have no value.
- **Live self-test:** the real chains, open only to Rahul's accounts, under the exposure limit
  in "Live self-test". Anyone else needs specs 2, 4 and 5, counsel and a licence.

## Assets and units

| Asset | Chain | Contract (mainnet) | Our unit |
| --- | --- | --- | --- |
| BTC | Bitcoin | none | satoshi |
| USDT | Ethereum, chain id 1 | `0xdAC17F958D2ee523a2206206994597C13D831ec7` | micro-USDT (6 decimals) |
| USDT | Tron mainnet | `TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t` | micro-USDT (6 decimals) |

- The network (Bitcoin network, Ethereum chain id, Tron genesis block) and the token contract
  are pinned per setting in config. The watcher, signer and co-signer refuse to start if a node
  or provider reports another network, or if the token contract's code hash differs from the
  pinned one.
- One USDT balance per account, whichever chain it came in on; each withdrawal names its chain
  and is paid only from that chain's holdings (Withdrawals 5).
- BTC balances move from lots to satoshis (1 lot = 10,000 satoshis); orders still use lots.
  This changes spec 1's units, in the same PR as the ledger.
- Gas coins (ETH, TRX) are house money that pays network fees, never client assets.
- In certification, USDT on Sepolia is our own deployment of Tether's verified mainnet
  `TetherToken` source, so its quirks are tested (its `transfer` returns no value). On Nile it
  is the USDT that Tron's Nile faucet hands out, pinned after checking it on Nile's explorer.

## Keys and signing

1. **Two of three keys move any client coin.** Each wallet has its own three secp256k1 keys; no
   key is ever a signer of two wallets. Each key is an AWS
   KMS asymmetric `ECC_SECG_P256K1` sign-only key, created as a multi-Region key with a replica
   in the backup region. KMS keys cannot be exported, so no private key is ever in a file, an
   environment variable or a log.
    - **Key A, the operating signer,** in the exchange's AWS account. Only `fbx-signer` may use
      it. It builds every transaction and signs it first.
    - **Key B, the policy co-signer,** in a second AWS account (the policy account). Only
      `fbx-cosigner` may use it. Its code, deployment, configuration and state are managed only
      from the policy account; nothing in the exchange's account can change them. **B always
      signs last**, so only B ever holds a transaction that can be broadcast, and B records it
      before anyone can use it (rule 4).
    - **Key C, recovery,** in a third AWS account, used only by a break-glass procedure that
      needs that account's root user and is journaled. With A or B it can move funds if one of
      them is lost.
   In every account, `ScheduleKeyDeletion`, `DisableKey` and key-policy changes are denied to
   every role but that account's break-glass role. In CI the three keys are local keys behind the
   same signer interface; KMS is tested nightly (Done when 3).
2. **How each chain enforces 2 of 3.**
    - **Bitcoin:** every address is P2WSH with the script
      `<32-byte tag> OP_DROP 2 <A> <B> <C> 3 OP_CHECKMULTISIG`.
    - **Ethereum:** the exchange's USDT sits in a 2-of-3 **Safe** (the audited Safe smart
      account, version 1.4.1, with no modules and no guard) with A, B and C as owners. Every Safe
      action, including changing owners, the threshold, modules or guards, needs two owners'
      signatures; no single owner can change how the wallet behaves. A Safe signature is over
      an EIP-712 message that names the Safe's address and the chain id, so it cannot be
      replayed on another wallet or chain, and over the Safe's own nonce. A signs the Safe
      transaction; B checks it, signs it, and submits it from B's own address, paying the gas.
      (BitGo's `WalletSimple` was dropped: any one of its signers can switch on an irreversible
      "safe mode".)
    - **Tron:** the exchange's USDT sits in a Tron account whose **owner** permission and its
      one **active** permission (id 2) both have threshold 2 with A, B and C at weight 1. The
      active permission's operations allow only `TransferContract` and
      `TriggerSmartContract`. Every transaction names `permission_id` 2 and carries A's and B's
      signatures. The account pays its own energy and bandwidth by burning its own TRX, so its
      TRX float is protected by the same 2 of 3. Tests show that a single key is refused under both the owner and the active
      permission, two keys are accepted under each, and the active permission refuses every
      other operation. B never co-signs a permission update (`AccountPermissionUpdateContract`);
      changing permissions is a break-glass action with C.
   **Single-key money.** Only B's own Ethereum address, which pays Ethereum gas, is moved by one
   key. Its ETH float is capped (Reconciliation 4) and watched, and it never holds client coins.
3. **The co-signer's own trust anchors.** B does not trust the exchange's account. Its
   configuration, held in the policy account, holds:
    - the operators' public keys (passkeys on hardware security keys), registered in person by
      Rahul, not through the exchange;
    - each client's withdrawal key: a passkey the client registers, which B trusts only after an
      operator approves the binding of that passkey to that account with their hardware key;
    - the limits: per withdrawal, per account per day, per exchange per day, per asset, and the
      live self-test's exposure limit;
    - in the live self-test, a fixed list of destination addresses (Rahul's wallets), entered
      by Rahul in the policy account.
   **B's decision log.** One B instance runs at a time, holding a lease with an epoch (a
   conditional write in the policy account's database, as spec 1's writer lease). Every
   decision (signed, refused, and each fully signed transaction with its id and family) is a
   numbered, hash-chained entry in B's own log, built with this crate's journal format and
   written to a write-once bucket in the policy account with Object Lock and S3 Replication
   (Replication Time Control) to the backup region. B releases a transaction only after its
   entry's replication status reads `COMPLETED`. A crash between KMS signing and that point
   leaves a signature only in memory, which is lost and never released. B's limits, idempotency
   and last signed position are rebuilt from the readable log together with the `attempt
   prepared` records in the retained verified run: every attempt inside a limit's current
   window, settled or not, and every unsettled one, each counted as signed unless its family
   died unpaid, once per family (a replacement is not charged twice). Separately, every
   retained prepared record, whenever made and however its family ended, rebuilds its client
   withdrawal id's binding: an id stays bound to its one intent and family for the life of the
   account, so a repeat gets the first answer, never a new family. A closing-marker gap decision
   is the one exception, reconciled as Keys 3 says.

   **Every signed transaction may still be broadcast.** A signature cannot be recalled, and an
   old B paused with complete bytes in memory, or with a log entry still waiting to replicate,
   can release them at any later time. So safety never rests on stopping an old B. It rests on
   these:
    - B signs a member only of a family whose conflict set (Bitcoin inputs, the Safe nonce, or
      on Tron the family's attempts and expiries) is already reserved in the exchange's journal and lies in the backup's
      verified run (rule 4). On Bitcoin and Ethereum every member of a family conflicts with
      every other, so whatever an old B releases, at most one member is ever included; on Tron,
      which has no nonce, members are made only one after another and each is dead 75 seconds
      after B's decision, and after a recovery Tron stays closed until every late one is dead
      (Losing a region 1). The client's reservation is held until the family settles
      (Withdrawals 4);
    - a decision B could make is visible without B: its `attempt prepared` record is in the
      exchange's verified backup run. So a new B counts every prepared attempt in the retained
      run, and every entry it can read from the old log, that has not settled or died
      (Withdrawals 4) as if it had been signed, against the limits and bound to its client
      withdrawal id, until the chain or a late log entry shows otherwise. The one exception is
      a decision in the closing-marker gap (Keys 3): its record is past the recovery cut, so it
      stays unknown until its late log entry or its chain transaction is seen, and its exposure
      is the bounded residual reconciled there;
    - fencing (below) stops an old B from making new decisions; it is not relied on for ones
      already made.

   **B's signing lease.** B may call KMS to sign only while it holds a **signing lease**: a
   record in the policy account's database, renewed every 10 seconds for 30 seconds, whose
   expiry B tracks on its own monotonic clock from the moment it asked for the lease. B starts
   a signature only with at least 10 seconds of lease left, and gives up any KMS call that has
   not returned in 5 seconds (the signature is then never released). A B that cannot renew
   stops signing.

   **One decision at a time.** A B instance works on exactly one signing decision at a time:
   the lease check, the policy checks, the KMS call and the log entry for one decision all
   complete (or are abandoned) before the next decision starts, under one lock in one worker.
   So a paused or cut-off B holds at most one decision in flight. B also signs only while its
   own clock is synchronised (chrony through the Amazon Time Sync Service, error under 1 ms,
   as spec 1 Records 7); with no trusted clock it signs nothing.

   **What the lease cannot do, and what bounds it.** KMS cannot check a fencing token, so the
   lease alone cannot stop an old B that pauses after its checks and signs after a promotion.
   Two things bound it:
    - **An external fence.** Promotion terminates the old B's compute (its ECS task, and the
      instance under it) and waits until AWS reports it stopped. A process on a stopped task can
      never resume, however long it paused, so with this confirmed the old B makes no late
      decision at all.
    - **When that cannot be confirmed** (the old B's region is unreachable), B's own rules
      bound it. B works one decision at a time, so a paused instance holds at most one. B signs
      only records in the backup's verified run, and that run is cut off by a closing marker
      (Losing a region 1). The one gap is a segment that finishes replicating between the
      operator's listing and the marker write, seen by an old B that listed in that moment and
      then paused. A family in such a segment is past the recovery cut, so the restored chain
      may reuse its inputs or Safe nonce. The worst case is one payment out: a withdrawal
      within B's per-withdrawal limit, or a suspense return within B's suspense-return cap
      (Keys 6), so at most the larger of the two (both US$40 in the live self-test). A gap
      suspense return can be repeated by the restored chain, since the deposit is still in
      suspense there; that repeat is this same one payment. No further promotion is made while an
      earlier old instance is unconfirmed, so it stays one; until then withdrawals wait.
   It cannot pass silently: the spend shows as an input or Safe nonce use that the restored
   journal does not explain (Reconciliation 3), custody pauses, and an operator matches it to
   the old B's log and the client, and records the debit. It needs a region loss, a B stalled
   in exactly that moment whose task cannot be stopped, and a replication finishing then. A
   custody provider would remove it (build plan, M2 decision).

   **Fencing and promotion.** Promoting the standby B is an operator action in the policy
   account that first bumps the signing lease's epoch, so the old B cannot renew, then revokes
   every session of the old B's role (IAM's "revoke active sessions", which works while a region
   is down) and removes its `kms:Sign` and log-write rights. The revocation is a second wall;
   the lease is what bounds the old B in time. The new
   B writes its log under a new generation, like the exchange journal, so it never shares a key
   with the old one. It rebuilds its state from the replicated old log and from every unsettled
   `attempt prepared` record (above), keeps reading the old
   generation's prefix in both regions, and folds in any entry that arrives late (into its
   limits and idempotency records). A transaction on chain that no known entry explains (for
   example, an Ethereum nonce of B's used by an unknown transaction) is a break that pauses
   custody until a late entry explains it (Reconciliation 3). A drill pauses an old B holding
   complete bytes, and one with an entry waiting to replicate, promotes the standby, then
   resumes the old one: no withdrawal is paid twice, and the late entry is folded in.

4. **What the co-signer checks.** B signs a transaction only when all of these hold:
    - **It is durable.** The `attempt prepared` record (Withdrawals 4) and every record it
      depends on lie inside the verified, unbroken run of the backup-region bucket. B reads the
      backup bucket itself, walks the chain from its own last verified checkpoint with the same
      rules as spec 1's active-chain walk, and signs nothing past the first gap or past a
      closing marker for that generation (Losing a region 1). S3 listings are strongly
      consistent, so a walk whose listing starts after the marker is written sees it. The
      moment between the operator's listing and the marker write is the gap of Keys 3. So
      anything B has signed lies on the chain that a primary-region recovery restores, with its
      dependencies, except the one gap decision of Keys 3: a B paused after listing in that
      moment can complete it, while a B that lists after the marker cannot sign past it.
    - **The client asked for it.** The withdrawal carries the client's passkey signature over the
      account, asset, chain, amount, destination and client withdrawal id, made with a passkey B
      trusts for that account (Keys 3). B binds each client withdrawal id to that one signed
      intent and one family, the first time it sees it. The same signing request again gets the
      same stored answer; a new member of the same family (a fee bump, an Ethereum replacement,
      a new Tron member, Withdrawals 4) is signed only under that family's conflict and expiry
      rules; any other use of the id is refused.
    - **It is allowed.** The destination is in B's fixed list (live self-test), or its allowlist
      record binds it to that account and carries an operator's signature that B verifies against
      its own operator keys and is at least 24 hours old by B's own clock. Above the
      large-withdrawal threshold, two different operators' signatures are needed on the
      withdrawal itself.
    - **It is exact.** B decodes the whole transaction itself and checks every field that can
      move value, not only the payment it expects:
        - Bitcoin: every input is a reserved input of the family; one output pays exactly the
          recorded amount to the destination; every other output pays one of the exchange's own
          scripts; the fee is under the fee cap; and B computes each input's BIP-143 digest
          itself with exactly `SIGHASH_ALL` (no `ANYONECANPAY`, `NONE` or `SINGLE`), appends that
          flag to its signature, and refuses any request for another flag, so its signature
          commits to every input and output it checked;
        - Ethereum: the Safe transaction's `operation` is 0 (`CALL`, never `DELEGATECALL`);
          `safeTxGas`, `baseGas` and `gasPrice` are 0 and `gasToken` and `refundReceiver` are the
          zero address, so there is no refund and a failing inner call reverts the whole
          transaction (Safe 1.4.1's GS013 rule); `to`, `value` and the whole `data` equal the
          one form allowed for its type (rule 6), for a withdrawal `to` = the pinned USDT
          contract, `value` = 0 and `data` = exactly `transfer(destination, amount)`; B checks
          the EIP-712 hash itself from these fields, with the Safe's address, the chain id and
          the reserved Safe nonce; no batching contract is ever a `to`;
        - Tron: one `TriggerSmartContract` from the Tron account, to the pinned USDT contract,
          with `call_value` 0 and `data` exactly `transfer(destination, amount)`, `permission_id`
          2, a fee limit under the cap, an `expiration` no more than 60 seconds after its own
          `timestamp`, a `timestamp` within 5 seconds of the time of its `attempt prepared`
          record, and that record's time within 10 seconds of B's own clock when B decides. So a
          forged, future-dated record is refused, and a Tron transaction B signs expires at most
          75 seconds after B's decision, which happens while B still holds its signing lease.
      Other transaction types are checked by their own exact form (rule 6).
    - **It is within limits,** by B's own totals.
    - **It does not equivocate.** B has signed no other transaction in a different family that
      spends the same inputs or Safe nonce. On Bitcoin and Ethereum every transaction it signs
      in one family conflicts with the others. On Tron, which has no conflict on chain, B signs
      a new member only when both providers' solidified history shows the previous member dead
      (Withdrawals 4), and at most 3 members per family (Withdrawals 4).
   **Releasing.** When the checks hold, B adds its signature, which completes the transaction,
   records the complete transaction and its id in its state (above), and only then hands it to
   `fbx-signer` and broadcasts it itself. So every transaction that can reach a chain is in B's
   durable record, whatever a compromised A does.

   **What B bounds.** Someone who takes over `fbx-signer`, the writer or the whole exchange
   account can forge journal records, including balances, which B cannot check. They still
   cannot pay a destination that an operator did not bind to an account, cannot withdraw for an
   account without that account's passkey, and cannot exceed B's per-account and per-exchange
   daily limits. The most such an attacker can take is what accounts they control, with passkeys
   and destinations operators approved, can withdraw within B's limits; B's limits for an
   account are lower in its first 30 days by B's clock. Taking over A's and B's accounts together
   takes the hot holdings, which are therefore capped, and a cold tier comes with spec 5.
5. **Signatures.** KMS signs a 32-byte digest and returns DER. The signer turns it into `(r, s)`,
   moves `s` to the low half of the curve (Bitcoin's and Ethereum's rule), and for Ethereum and
   Tron finds the recovery id by checking which one recovers the key's public key. The digest is
   the BIP-143 signature hash for Bitcoin, the Keccak-256 hash for Ethereum and the SHA-256 of
   the raw transaction for Tron. Ethereum signing uses `alloy-signer-aws`. KMS throttling is
   retried with backoff and changes no state; a signer that cannot sign for 5 minutes pages.
6. **Every transaction type and who allows it.** B checks each by its own rule:
    | Type | Allowed when |
    | --- | --- |
    | withdrawal | rule 4 |
    | suspense return | an operator's signed approval names the deposit and a destination the sender's account has proven (Withdrawals 1); B checks the amount: the whole deposit for USDT (the house pays the gas), the deposit less the network fee for BTC; and the amount is at most B's own suspense-return cap, set no higher than the per-withdrawal limit (both US$40 in the live self-test), so the Keys 3 residual has one bound. A larger deposit, planned or not, is never returned by B: two operators return it with A and C through `fbx-recovery`, a journaled ceremony |
| cancel (Bitcoin) | a replacement in a family that spends exactly the family's reserved inputs, every output to the exchange's own scripts, a fee above the open member's by at least the BIP-125 increment and under the fee cap (payment members stay under 80% of it, Withdrawals 8), signed with `SIGHASH_ALL`; allowed when the withdrawal's cancellation is journaled and durable (Withdrawals 4). Whichever member is final settles the family: the payment as paid, the cancel as failed |
    | Bitcoin consolidation | every output goes to the exchange's own scripts |
    | gas top-up (Ethereum) | wallet ETH to B's gas address, within B's daily gas limit |
    | migration | to the new wallet named in an approval signed by two operators' hardware keys (rule 8); on Ethereum a `CALL` of USDT `transfer(new Safe, amount)` or a plain ETH transfer to the new Safe |
    | cancel (Ethereum) | a Safe transaction `to` the Safe itself, `value` 0, empty `data`, at a family's reserved Safe nonce |
    | flush (Ethereum) | a call of one of our BitGo forwarders' `flushTokens(USDT)` from B's gas address (its fee address), `value` 0, nothing else in the calldata |
    | flush (Tron) | a `TriggerSmartContract` from the Tron account to one of our `TronForwarder`s, `data` exactly `flush(USDT)`, `call_value` 0, `permission_id` 2 |
7. **Signers are fenced.** `fbx-signer` holds a lease row with an epoch, as spec 1's writer does
   (Records 3), and checks it in every transaction that reserves inputs or Safe nonces. One
   signer runs per chain at a time. On a region loss its role is fenced with the writer's.
8. **A compromised key.** Signs of one: an outgoing transaction outside every family
   (Reconciliation 3), a KMS use not made by its own service (CloudTrail alarms in each
   account), or B refusing requests it should never see. Then:
    1. custody pauses, and the break-glass roles disable the suspect key in **every region it
       exists in**: the primary and each multi-Region replica are separate keys with their own
       state, policies and grants, so each one is disabled and its grants revoked, and a signing
       request to each is then made and must be refused;
    2. three new keys are made and a new wallet on each chain (new Safe, new Tron
       account with new permissions, new Bitcoin scripts), checked as in Addresses 2;
    3. the two keys still trusted, never the suspect one, move every coin to the new wallet:
        - **A suspect or lost: B and C.** B checks as usual for a **migration** transaction,
          which B allows only to the new wallet named in an approval signed by two operators'
          hardware keys; C signs through `fbx-recovery`;
        - **C suspect or lost: A and B**, with the same migration check by B;
        - **B suspect or lost: A and C**, through `fbx-recovery`, a break-glass service in C's
          account. It has its own copy of the operator keys, allows only migration to the new
          wallet with the same two-operator approval, and keeps its own write-once, replicated,
          conditionally written log of every transaction it signs, as B does;
       in two stages for Ethereum and Tron: forwarders flush to the old wallet (their fixed
       parent), then the old wallet pays the new one;
    4. accounts get new deposit addresses; old ones are no longer shown. Coins that still reach
       an old address are moved the same two-stage way by the two trusted keys, which are kept
       only for that, and credited as usual;
    5. reconciliation must be clean on both old and new wallets before custody resumes.
   A KMS replica holds the same key material, so it is never a replacement for a compromised
   key. A **key rotation drill** runs monthly in certification, rotating after the loss or
   compromise of each of A, B and C in turn; it checks that signing with the suspect key's
   replica is refused, and moves funds end to end.

## Addresses

1. **One deposit address per account per chain.**
    - **Bitcoin:** the P2WSH script above with tag = SHA-256 of `"fbx-deposit-v1"`, the setting's
      salt and the account id. The salt is set at launch and journaled, so every address can be
      rebuilt from the journal. Deposit outputs are spent directly as withdrawal inputs; no
      sweep is needed.
    - **Ethereum:** a `ForwarderV4` created through `ForwarderFactoryV4`
      (`BitGo/eth-multisig-v4`) with the Safe as parent, B's gas address as fee address, and the
      account's tag as salt. We use BitGo's own mainnet factory and implementation if their
      deployed code matches the pinned build; otherwise we deploy our own.
    - **Tron:** BitGo's forwarder cannot be used: its `flushTokens` reverts when a token's
      `transfer` returns `false`, and Tron's USDT returns `false` even when a transfer succeeds
      (OpenZeppelin's notes on TVM differences). So Tron uses our own minimal pair, under 60
      lines, independently audited, and proven against the real Tron USDT contract on mainnet
      with a tiny deposit and flush before any Tron address is shown:
        - `TronForwarderFactory.create(bytes32 salt)` deploys a minimal proxy (EIP-1167) of the
          pinned `TronForwarder` with CREATE2, calls its `init(parent)` with the factory's fixed
          parent (the Tron account), and emits `ForwarderCreated(address forwarder, address
          parent, bytes32 salt)`. Anyone may call it; the parent is not a parameter;
        - `TronForwarder.flush(address token)` may be called only by the parent. It calls the
          token's `transfer(parent, balance)`, ignores the returned value, and requires that
          its own `balanceOf` is then zero and the parent's rose by exactly that balance.
          `init` runs once. It has no fee address and holds no TRX;
        - the address is TRON's CREATE2: the last 20 bytes of `keccak256(0x41 ‖ factory ‖ salt ‖
          keccak256(init code))`, shown in Tron's base58check form, with `0x41` where Ethereum
          has `0xff`.
   The PR that adds the forwarders records, per network, the source commit, compiler and
   settings, runtime code hashes, factory and implementation addresses, and the address formula
   (Ethereum: CREATE2 from BitGo's factory with salt `keccak256(abi.encodePacked(parent,
   feeAddress, salt))` and the init code of the pinned `CloneFactory` clone; Tron: as above),
   and a test re-derives every address from them. Each account's forwarder is deployed when its
   address is issued, not on first use.
2. **Shown only when safe.** An address is shown to an account only after:
    - the account's creation record is in the verified run of the backup bucket, so a region
      loss cannot lose who the address belongs to;
    - on Ethereum, the forwarder is deployed and final, the `ForwarderCreated` event of its
      deployment names the computed address, the Safe as parent and B's gas address as fee
      address, and the forwarder's own `parentAddress()` and code hash, read from both providers,
      are what we pinned;
    - on Tron, the forwarder is deployed and final, its `ForwarderCreated` event names the
      computed address and the Tron account as parent, and its `parent()` and code hash, read
      from both providers, are what we pinned;
    - on each network, a funded deploy and flush of a test forwarder has passed (Done when 4,
      and Live self-test 3 on mainnet).

## Watching the chains

1. **Bitcoin.** Our own Bitcoin Core node, pruned to keep at least the last 8 weeks of blocks.
   The watcher reads every block after its cursor with `getblock` and matches outputs against
   the journal's set of our scripts in our own code; Core's wallet is not used. The UTXO set we
   own is kept in the journal. The watcher also matches every input of every block against our
   outputs, so every spend of our coins is seen. Its completeness check is `scantxoutset` over
   all our scripts, which reads Core's full UTXO set and reports the tip T it read at; it works
   on a pruned node. The reconciler pins T's hash and compares at T, not at h: the expected set
   is the journal's set at the final block h, plus our outputs created in blocks h+1 to T, less
   our outputs spent in them. The watcher has already read those blocks (as "seen"), and the
   outputs being spent are ours, so their scripts and amounts are in the journal; no undo data
   is needed. If the tip moves during the scan, it is repeated. After a node or watcher loss the watcher resumes from its
   journaled cursor; if any block after the cursor has been pruned, custody stays paused until a
   full resync lets the watcher scan every block from the cursor again. Because only our keys
   can spend our outputs, a deposit we missed and that was later spent means a key was misused,
   and the input scan finds it.
2. **Ethereum and Tron.** Two independent RPC providers per chain, each pinned to the network.
   The watcher reads in ranges of at most 1,000 blocks (smaller if a provider caps results, and
   a range that hits a cap is split), up to the final block (rule 4), and journals a cursor per
   range. A range counts only when both providers return the same block hashes and the same
   full set of `Transfer` logs from the pinned contract to or from our addresses. For each
   transaction in it, the watcher reads the receipt from both and needs status success.
3. **Completeness.** Two providers can both omit the same thing, so the watcher's results are
   also checked in ways that do not depend on their log filters:
    - **outgoing on Ethereum:** every outflow from the Safe consumes one Safe nonce, and the
      Safe's nonce is a public counter. Every Safe nonce from 0 up to the Safe's nonce at the
      reconciliation's final block (from both providers, at that block's hash) must map to
      exactly one executed Safe transaction in a final block (its `ExecutionSuccess` event and
      Safe transaction hash), and that hash must be a member of a family, with decoded effects
      that match it. A member is known from B's or `fbx-recovery`'s log, or, when that log is
      unreachable, from the family's `attempt prepared` record, whose bytes fix the Safe
      transaction hash (Losing a region 3); a member known only that way settles its family
      like any other, and B's entry, when it arrives, is checked against it. Several logged members may share
      a Safe nonce (a replacement), as long as they are one family. A consumed Safe nonce no
      logged member matches, or one Safe nonce logged for two families, is a break. Forwarders
      pay only their parent: a `flushTokens` call is internal whoever sends it (Deposits 2), and
      B's own address is checked the same way for its gas spending. So an outflow cannot hide
      behind a missed inflow, unless both providers report a false Safe nonce. Against that, a
      third provider run by a different operator is read once a day for the Safe's nonce and
      every inventoried balance at a final block, and any difference is a break; spec 4 replaces
      it with our own node;
    - **outgoing on Tron:** the Tron account's transaction lists from both providers must match
      B's record. Tron has no nonce to count, so an outflow and an equal inflow that both
      providers omit would offset in the USDT balance, and an incoming TRX transfer could hide
      its fee. **Until spec 4's own Tron node checks every block, nothing independent detects
      that.** This is a stated residual risk: it needs two of the three keys (an outflow needs A
      and B, or a key with C) and both providers omitting the same two transactions; the most it
      can take is the Tron hot holdings, which the live self-test's limit caps at US$100 in all.
      Rahul accepts it in writing with the operating limit (Live self-test 1); outside users
      wait for spec 4;
    - forwarders can only pay their parent;
    - **incoming:** for every address in the inventory (rule 6), the native balance and the
      pinned token's `balanceOf` at the final block, from both providers, must equal what the
      journal's events give. With every outgoing movement accounted for, a missing deposit shows
      as a balance higher than the journal's;
    - **native coins:** ETH and TRX arrivals are not tracked one by one (on Ethereum a
      forwarder passes ETH straight on to the Safe in an internal call that logs nothing). The
      reconciler computes each address's expected native balance from the last reconciled
      balance and the journal's known movements in the range: our own transactions' gas from
      their receipts, top-ups, and returns. Any amount above that is journaled as one
      **unattributed native receipt** into suspense, with an alert; any amount below it is a
      break (Reconciliation 3);
   a difference is a break (Reconciliation 2).
4. **Final.**
    - Bitcoin: 3 confirmations on mainnet, 1 on signet and regtest (config);
    - Ethereum: the watcher takes the lower of the two providers' `finalized` heights, and both
      providers must return the same block hash at that height; blocks are final up to it;
    - Tron: the same with the solidified block, with receipts read from the solidity node API.
   Each range's blocks must also link by parent hash, from the previous cursor's block to the
   checkpoint, on both providers. Different hashes at one height, a broken link, or a
   checkpoint that stops advancing for 10 minutes pauses that chain (rule 5).
5. **Disagreement** between the providers, a provider more than 10 minutes behind, a gap, or a
   failed completeness check pauses crediting and withdrawals on that chain and pages.
6. **Inventory.** The journal keeps the list of every address the exchange controls, on every
   chain and in every state: the wallets, every forwarder, B's gas address, the Tron account,
   every Bitcoin script, and retired ones after a key rotation. Reconciliation reads every one.
   **Other tokens** are found from the chain's transfer events, not by asking each token: on
   Ethereum, `eth_getLogs` for the ERC-20 `Transfer` topic with `to` = each inventoried address,
   from both providers, over every final range; on Tron, the same event query over its event
   API. Any token other than the pinned USDT found this way is an **unsupported asset**: it is
   listed in the report, kept in suspense, never moved without an operator's approval, and, in
   the live self-test, makes exposure unknown and stops the test (Live self-test 1). A token that
   moves without emitting `Transfer` cannot be found this way; that limit is stated in the
   report and Rahul accepts it with the operating limit.

## Deposits

1. **A deposit's identity** is `(chain, transaction id, output index)` on Bitcoin. On Ethereum
   and Tron it is `(chain, transaction hash, contract, from, to, amount, k)`, where k counts
   earlier transfers with the same five values in the same receipt; the log's position in the
   block or the receipt is recorded but is not part of the identity, since it can change when
   the transaction is included again. Each inclusion of a transaction is journaled as an
   **inclusion version** (block hash and the full decoded receipt). When a block leaves the
   chain, every effect of the inclusions it held is undone in one journal transaction (a seen
   deposit is dropped; a final one is reversed, Deposits 3) before any new inclusion of the same
   transaction is applied. A re-inclusion whose receipt yields the same identities brings them
   back; one that yields others creates those.

   **Inclusion and disposition are kept apart.** An identity's inclusion says whether it is on
   the chain and final; its **disposition** says how it is accounted for: credited to an
   account, held in suspense (with a reason), credited out of suspense by an operator, or
   returned (a journaled return transaction). A final identity has exactly one current
   disposition, and an identity that is not final has none in the ledger. When a final
   inclusion is removed, its current disposition is undone in the same journal transaction: a
   credit is reversed (Deposits 3), a suspense entry is removed, an operator's credit out of
   suspense is reversed from that account; a return already paid cannot be undone, so the
   house bears it and the on-call is paged. When the identity is final again, it gets its
   disposition afresh by the rules below, and an operator's earlier decision is not applied
   again without a new operator action.
2. **Credit.** A final deposit of a supported asset at an account's address, from a transaction
   whose receipt shows success, is credited to that account's available balance. On Ethereum and
   Tron it is a `Transfer` log from the pinned USDT contract with `to` = the forwarder. A
   `Transfer` from one of our inventoried forwarders to its parent wallet is internal, from the
   chain's evidence alone: it moves holdings between our addresses and creates no liability.
   `flushTokens` can be called only by the forwarder's parent or its fee address, so on
   Ethereum a flush comes from B (the fee address) or from the Safe (a Safe transaction, which
   is a family member with its own Safe nonce); on Tron from the Tron account. A flush that no
   flush record matches is also an alert. Another token, or USDT sent straight to the wallet
   from outside, goes to suspense as its own deposit identity; ETH and TRX arrivals go to
   suspense as unattributed native receipts (Watching 3). The credit record goes through spec 1's writer like any record.
3. **A reversal** debits the account, which may go negative, freezes it and pages. A negative
   balance is the only negative balance spec 3 allows.
4. **Not credited.** A deposit under the minimum (config; default 10,000 satoshis or 1 USDT),
   over an account's or the exchange's limit, from a listed address (Withdrawals 6), or that
   needs a sender check (Withdrawals 7) goes to suspense with a journaled reason. Only an
   operator moves it out, by a recorded action: credit, return (Keys 6), or keep as dust.
5. **Flushes (Ethereum and Tron).** A forwarder holding USDT is flushed when its balance reaches
   the flush threshold (config) or a withdrawal needs it. The house pays the gas. A flush moves
   coins between our own addresses and changes no client balance.

## Withdrawals

1. **Allowlisted addresses.** An account adds a withdrawal address with its second factor and
   proves control of it by signing a challenge (BIP-322 for Bitcoin, EIP-191 for Ethereum,
   Tron's `signMessageV2` for Tron). An operator then approves it with their hardware key
   (Keys 3). It can be used 24 hours after that (B's own clock, Keys 4) in production; in the
   live self-test only B's fixed list applies. Each address is screened (rule 6) when added and
   before each withdrawal.
2. **Request.** A withdrawal names asset, chain, allowlisted address and amount, needs the
   second factor, and reserves amount plus the published fee for that chain. A repeat of the
   same client withdrawal id returns the first answer.
3. **Limits and approval.** Per withdrawal, per account per day and per exchange per day, per
   asset (config, and the same limits in B's configuration). Above the large-withdrawal
   threshold a second operator, not the first, approves with their own hardware key. Both
   approvals are journaled.
4. **Families and attempts.** A withdrawal moves `requested → approved → in flight → final`, or
   ends `rejected`, `cancelled` (by the account, before anything is signed) or `failed`. In
   flight it has one **transaction family**. On Bitcoin and Ethereum every transaction in a
   family conflicts with every other, so at most one can ever be included. On Tron members are
   made one after another, each only once the previous one is dead, which holds unless Tron's
   solidified history is replaced (the duplicate-payment residual, below).
    - **Bitcoin:** a family spends one fixed set of inputs. A fee bump is a replace-by-fee
      transaction spending the same inputs.
    - **Ethereum:** a family uses one Safe nonce; its members (different gas prices, or a
      cancelling zero-value Safe transaction to the Safe itself) reuse it, so at most one
      executes. A Safe transaction has no expiry: a signed member stays valid until its Safe
      nonce is used. B's outer transaction for a member uses one nonce of B's own address.
    - **Tron:** Tron has no account nonce. A family is a series of transactions, each with an
      expiry 60 seconds after it is built. A new member is made only when both providers agree
      on an unbroken solidified history up to a block whose time is past the previous member's
      expiry, and that history does not contain it. B signs at most 3 members of one Tron
      family, counted in its own totals; after the third dies the withdrawal fails.
   Each attempt runs these steps:
    1. `fbx-signer`, under its lease, reserves the family's inputs or Safe nonce in a journal
       record, builds the transaction, signs it with A and journals `attempt prepared` with the
       bytes and family id;
    2. `fbx-cosigner` checks it (Keys 4), including that the record is durable in the backup
       region, adds B's signature, records the complete transaction in its own state, and
       broadcasts it (Keys 4, "Releasing");
    3. the signer journals `attempt released` with the transaction id B returns, and watches the
       chain; B rebroadcasts the same bytes if they leave the mempool.
   A member is final when its block is final (Watching 4) and its effect is exactly the one its
   type intends:
    - a **payment** member: on Bitcoin, the transaction's outputs; on Ethereum and Tron, a
      successful receipt whose only `Transfer` logs from the pinned contract are the one from
      the wallet to the destination for the amount. It settles the withdrawal as paid;
    - a **cancelling** member (Ethereum: a zero-value Safe transaction to the Safe itself at the
      family's Safe nonce; Bitcoin: a replace-by-fee that pays the same inputs back to our own
      scripts): its `ExecutionSuccess` (Ethereum) or outputs (Bitcoin) and no token movement. It
      makes every payment member dead, ends the withdrawal as `failed`, returns the client's
      reservation (Ledger 2, "withdrawal failed or cancelled") and posts the gas as a house
      network fee. A final member whose effect differs is a break (Reconciliation
   3). A member is **dead** when it can never be included or has been included and failed:
    - on Bitcoin, another final transaction spends one of its inputs;
    - on Ethereum, its Safe nonce is used by another final Safe transaction. B signs only with
      `safeTxGas` and `gasPrice` at 0 (Keys 4), so in Safe 1.4.1 a failing inner call reverts
      the whole transaction: the Safe nonce is not used up and the signed member stays valid;
      the gas the failed outer transaction burned is posted (Ledger 2). A final
      `ExecutionFailure` event, which those settings rule out, is a break;
      To end a family whose members failed, B and A sign a cancelling zero-value Safe
      transaction at that nonce, which makes every other member dead once it is final;
    - on Bitcoin, a payment that waits an hour at its 80% fee limit (rule 8), or a
      withdrawal an operator cancels, is ended by journaling the cancellation (durable before
      B acts, Keys 4) and signing a cancelling member (Keys 6, "cancel (Bitcoin)"): a fee bump
      that spends the same inputs back to our own scripts. Until one is final the payment may
      still win; whichever is final settles the family;
    - on Tron, it is final with a failed receipt (a revert, or out of energy), or the rule above
      for an expired member holds.
   An expiry alone does not make a member dead. Two kinds of new member:
    - a **replacement** that conflicts with every open member (a Bitcoin fee bump spending the
      same inputs; an Ethereum Safe transaction at the same Safe nonce) may be made while earlier members are still open. Every member is kept and watched,
      and whichever becomes final settles the family; the rest become dead by it;
    - any other new member (on Tron, which has no conflicting replacement; or after a failure)
      is made only when every earlier member is dead.
   The client's reservation is held throughout. A family's reservations are released only when one member is final (it settles
   the withdrawal; the house pays any fee above the published fee), or the withdrawal fails with
   every member dead. B fills any nonce of its own address that is left unused with a zero-value
   transaction to itself.
   **A settled family can come back.** Finality (Watching 4) is a depth, not a guarantee, so a
   member's inclusion is journaled as an inclusion version like a deposit's. If the block of a
   member that settled its family leaves the chain, in the same journal transaction that undoes
   the block's effects: the settlement and its fee postings are reversed, the family reopens,
   the client's reservation is taken again (the account may go negative, which freezes it and
   pages, as a deposit reversal does, Deposits 3), the family's conflict set (Bitcoin inputs,
   the Safe nonce, Tron attempts) is reserved again, and that chain's withdrawals pause and
   page. Every signed member is watched again, and whichever is final next settles the family
   afresh: the same payment coming back settles it as paid, an earlier payment that becomes
   valid again after a cancelling member left settles it as paid, and a cancel as failed. A
   reorganization this deep is a break (Reconciliation 3); withdrawals on that chain resume
   only when an operator has checked it.
   On Tron the members do not conflict on chain: a new member is made only once the earlier one
   has expired absent from solidified history. A reorganization that replaces solidified Tron
   blocks, a failure of Tron's consensus, could include both. The watcher sees every successful
   member (it watches all of them, by transaction id), so this is caught, not silent: the first
   final member settles the family, and each further one is a **duplicate payment**, debited
   from the client who received it (Ledger 2, "duplicate Tron payment"; the account may go
   negative, which freezes it and pages). If the client never repays, an operator writes the
   amount off to the house with a second, balanced posting. **The family's accounting follows
   its final members.** Whenever any member's inclusion changes, the same journal transaction
   reverses the family's current classification (its settlement, every duplicate debit and
   every write-off) and posts the new one from the members final now: the earliest final
   paying member (by block order) settles the family, each other final paying member is a
   duplicate debited from the client, and a write-off is posted again only for a duplicate
   that is still one. Each final member's own network fee (TRX burnt, gas, or the Bitcoin
   fee) is posted to the house with its inclusion and reversed with it, whatever the member's
   class, so reclassifying moves no fee. With no final member the family is open again, as
   above. B signs at most 3 members of one Tron
   family; after the third dies the withdrawal fails and an operator decides. So at most 2
   duplicates per family, each within B's per-withdrawal limit (US$80 per family in the live
   self-test). Rahul accepts this in writing with the operating limit (Live self-test 1).
5. **Paid from the named chain.** A withdrawal is accepted only if that chain's free holdings
   (holdings less open families and reserved withdrawals on it) cover it; otherwise it is
   rejected with "not enough USDT on this chain, try the other one". Moving USDT between chains
   is an operator task outside this spec.
6. **Address screening.** Every address added or withdrawn to, and every deposit's input
   addresses on Bitcoin and `from` address on Ethereum and Tron, is checked against the U.S.
   Treasury OFAC SDN list's digital currency addresses, refreshed daily from Treasury's
   published file. A match blocks the withdrawal or puts the deposit in suspense, and pages. If
   the list cannot be refreshed for 48 hours, withdrawals pause. This is address screening only,
   not a full sanctions programme; screening people and a screening provider are spec 2.
7. **Self-hosted addresses (EU Regulation 2023/1113).** As an engineering target, not a legal
   opinion:
    - outgoing (Art. 14): the originator's information comes from identity checks (spec 2);
      above EUR 1,000, the signed challenge (rule 1) is the evidence that the client owns or
      controls the address;
    - incoming (Art. 16(2)): for each deposit the exchange records the transfer's identification
      (chain and transaction id), the beneficiary (our client, from spec 2), and the originator's
      name and address or account as the client declares them, with the client's statement that
      the sending address is self-hosted. A deposit without that declaration waits in suspense.
      Above EUR 1,000, it is credited only if every sending address (on Bitcoin, the address of
      every input) was proven by the same challenge; otherwise it waits in suspense. A chain
      cannot prove an address is self-hosted; the declaration and the challenge are the evidence
      we keep.
   Whether this meets the regulation is counsel's assessment for the chosen jurisdiction, before
   spec 5; spec 3 does not claim it does. Transfers from or to
   another provider, where the travel rule's data exchange applies, are refused until spec 5
   picks a protocol.
8. **Fees and stuck transactions.**
    - Bitcoin: fee rate from the node's `estimatesmartfee` for 3 blocks, capped by config. A
      payment member may use at most 80% of the cap, which normally leaves a cancelling member
      room to outbid it by BIP-125's increment within the cap. If the rate needed is above a payment's 80%, the
      withdrawal waits, shown as "network fee too high", and pages after an hour. If even the
      full cap cannot cancel it, the family stays open and watched, Bitcoin withdrawals wait,
      and an operator decides (a raised cap is a two-operator config change). Change below 1,000 satoshis is added to the fee. Inputs whose own
      spending cost is over half their value are not used.
    - Ethereum: EIP-1559 fees from both providers' `eth_feeHistory`, the higher one, capped.
      Above the cap, the same wait.
    - Tron: the fee limit per transaction is config; energy is paid by burning TRX.
   A bump comes after 6 blocks on Bitcoin, 10 minutes on Ethereum.
9. **Pause.** One operator action pauses all withdrawals, or one chain's, and is journaled.
   A reconciliation break, a provider disagreement, a stale screening list, a clock fault (spec 1
   Records 7) or a records outage (spec 1 Records 3) pauses them on its own. Families already
   in flight are still watched and settled during a pause.

## The ledger

1. **Double entry.** Every money movement is a journal record that moves an exact amount between
   ledger accounts, so each asset's entries sum to zero. Ledger accounts:
    - **holdings, per asset and chain** (USDT on Ethereum, USDT on Tron, BTC, ETH, TRX): what
      the inventoried addresses on that chain hold, as of the last final block processed;
    - per asset, not per chain: client **available**, **reserved** (open orders), **withdrawal
      pending**; **house** (fees earned, network fees paid); **suspense**. A client's USDT is
      one balance; which chain pays it out is decided only at withdrawal;
    - per chain, outside the ledger: **liquidity reservations**, the amount of each open
      withdrawal held against that chain's holdings (Withdrawals 5).
   A deposit seen but not final is shown to its account and is not in the ledger. So a USDT
   deposit on Tron posts to USDT-on-Tron holdings and the client's asset-level balance; an
   Ethereum withdrawal of it later posts from the same asset-level balance to USDT-on-Ethereum
   holdings. Each asset's identity (rule 3) sums holdings over its chains.
2. **Postings.** The ledger is asset = liabilities + equity, per asset:
   holdings (asset) = client available + reserved + withdrawal pending + suspense (liabilities)
   + house (equity). Holdings move only by final chain events. Each row's changes keep both
   sides equal (x amount, f published fee, n network fee):
    | Event | Holdings | Client | Suspense | House | Check |
    | --- | --- | --- | --- | --- | --- |
    | deposit credited (final) | +x | available +x | | | +x = +x |
    | deposit to suspense (final) | +x | | +x | | +x = +x |
    | suspense credited to a client | | available +x | −x | | 0 = 0 |
    | suspense return final, BTC (fee n inside x) | −x | | −x | | −x = −x |
    | suspense return final, USDT (gas n paid by the house) | USDT −x; gas −n | | USDT −x | gas −n | USDT: −x = −x; gas: −n = −n |
    | withdrawal request | | available −(x+f), pending +(x+f) | | | 0 = 0 |
    | withdrawal final, BTC fee n | −(x+n) | pending −(x+f) | | +f −n | −x−n = −x−f+f−n |
    | withdrawal final, ETH or TRX gas n | USDT −x; gas −n | pending −(x+f) in USDT | | USDT +f; gas −n | USDT: −x = −x−f+f; gas: −n = −n |
    | withdrawal failed or cancelled | | pending −(x+f), available +(x+f) | | | 0 = 0 |
    | flush, forwarder deploy, top-up, filler, failed call (gas n) | gas −n | | | gas −n | −n = −n |
    | Bitcoin consolidation, fee n | −n | | | −n | −n = −n |
    | reversal of a credited deposit | −x | available −x | | | −x = −x |
    | duplicate Tron payment, TRX fee n (its block's removal reverses it) | USDT −x; TRX −n | available −x in USDT | | TRX −n | USDT: −x = −x; TRX: −n = −n |
    | duplicate written off by an operator | | available +x | | −x | 0 = +x −x |
    | trade (spec 1 has no trading fee) | | buyer and seller available, both assets, net 0 | | | 0 = 0 |

   Spec 3's worked examples (Done when 1) give numbers for every row.
3. **The identity checked.** Per asset, over its chains:
   `holdings = client available + reserved + withdrawal pending + house + suspense`.
   Per chain: holdings in the ledger equal what the chain shows for every inventoried address
   at the reconciliation's final block (Bitcoin: `scantxoutset`; USDT: `balanceOf` of every
   address; ETH and TRX: the native balance of every address, the Safe and forwarders
   included).
4. **Client money is kept apart.** Client accounts move only to another client (a trade), to
   withdrawal pending and back, or to house by a published fee.
5. **No negative client balance** except a reversal (Deposits 3).

## Reconciliation

1. **The cut.** The watcher works through each chain in ranges of final blocks, and writes all
   of a range's final events together with the record "final through block h" in one database
   transaction. So at any journal position W, each chain's final events are exactly those up to
   the h of its latest such record. Every 10 minutes the reconciler picks a W, takes each
   chain's h at W, and checks Ledger 3 for the ledger at W against each chain at its own h.
   Signer events (reservations, attempts) move no holdings, so they do not affect the cut. The
   report names W and every h, and is a journal record; a daily report is signed and stored with
   the records.
2. **A break** (any difference) pauses that asset's withdrawals, pages and is journaled.
   Withdrawals resume when a later run is clean and an operator records the cause.
3. **Unknown outgoing transactions.** Any transaction from our addresses that is not a member of
   a journaled family, a flush or a top-up is a break that pauses all custody and pages: it
   means a key was misused.
4. **Gas floats.** B's ETH gas address and the Tron account's TRX each have a minimum and a
   maximum in config (live
   self-test: the minimum is the measured mainnet cost of 5 withdrawals and 5 flushes at the
   fee cap; the maximum is twice that). Under the minimum, the on-call is paged; under half of
   it, that chain's flushes and withdrawals pause.

## Losing a region

Spec 3 changes the order of spec 1's failover (Records 3): custody's first step below (fence
and wait) comes **before** spec 1's step 1 chooses the recovery point, so there is one cut, made
after the fence. The PR that adds custody amends spec 1's runbook in the same change, and the
custody recovery drill runs the combined runbook with delayed replication. Custody's steps,
each a journaled operator action, run before custody resumes:

1. fence `fbx-signer` with the writer, and fence B (Keys 3, "Fencing and promotion"), which
   needs no answer from B and works if B's region is down; then wait until the old B's signing
   lease has run out: 30 seconds after the epoch bump, plus 10 seconds for clock rate and the
   KMS call bound (Keys 3, "B's signing lease"). Then the operator writes a **closing marker**
   for the old generation into the backup bucket: a create-only object naming the generation,
   the end of the backup's verified run as listed just before it is written, and the time it
   is written by the operator host's synchronised clock (error under 1 ms, as spec 1 Records
   7). Only then is
   the recovery point chosen, and it is exactly that end: a segment of the old generation
   that replicates later is orphaned and listed in the recovery record. A B that lists the
   bucket after the marker walks no further than it (Keys 4, "It is durable"), and a B whose
   task is confirmed stopped decides nothing more. So every family B can sign is inside the run
   the recovery keeps, with its reservation, except in the gap of Keys 3 ("What the lease
   cannot do"). By chain:
    - on Bitcoin and Ethereum the restored chain keeps every retained family's inputs or Safe
      nonce reserved until the family settles or dies (Withdrawals 4), so at most one member
      of it is ever included, and the client withdrawal id stays bound to it. A family in the
      gap is not retained: the client may resubmit, the restored chain may pay it from other
      inputs or another Safe nonce, and the late payment and the new one can both be paid.
      That is the residual of Keys 3: at most one extra payment, within B's per-withdrawal
      limit. The late payment's input or Safe nonce use is unexplained and pauses custody; the
      house funds it until the operator records the debit against the client. Rahul accepts it
      in writing with the operating limit (Live self-test 1);
    - on Tron there is no nonce. Each prepared Tron attempt holds its transaction, and so its
      `expiration`, which Tron itself enforces. After a recovery, Tron withdrawals stay closed
      until both providers' solidified history has passed the later of: the latest
      `expiration` of every prepared Tron attempt on the restored chain that has not settled;
      and the closing marker's time plus 86 seconds. The second covers an honest attempt in the
      gap, whose record is no later than the marker (it replicated before the marker was
      written), since B signs a Tron transaction only within 10 seconds of its record's time and
      it expires 75 seconds after (Keys 4); the extra second covers the clocks' error. A prepared record whose time is later than the recovery time is a
      break (Reconciliation 3) and keeps Tron closed until an operator decides. Only a
      compromised A, writing a future-dated record into the gap for a paused B, could pass
      this, and that is inside the Keys 3 residual. Any late Tron transaction is then either on the chain,
      found in the rescan of step 2 and the transaction lists, or dead. Only then are open
      Tron withdrawals rebuilt and reopened. A B (the
   standby, if B's region is lost) resumes only after rebuilding from every old-log entry it
   can read and the `attempt prepared` records in the retained run, settled ones inside a
   limit window included, as B's decision log rule says; it does not wait for an unreadable log, folds late entries in as they
   arrive, and treats a gap decision as Keys 3 says. It signs only for records of the new
   generation's chain;
2. for each chain, rescan from the cursor at the recovery point to the final block now, and
   re-journal every deposit identity's history;
3. rebuild every open family from its `attempt prepared` records alone, without needing B's
   log, which may be unreachable or late: the prepared record names the family's conflict set
   (Bitcoin inputs; the Safe nonce; on Tron the transaction and its expiry) and holds A's signed
   bytes. On Bitcoin the transaction id is fixed by those bytes (the id leaves out the
   witness); on Ethereum the Safe transaction hash is fixed by them; on Tron the transaction id
   is. So the watcher can see any member of the family that reaches the chain, whoever
   broadcasts it. Reservations and limit charges are kept until each family is settled or
   provably dead (Withdrawals 4); B's log, when it is reachable, only adds detail;
4. run reconciliation, including `scantxoutset` and `balanceOf` for every address; custody
   resumes only when it is clean. A chain transaction from our addresses outside every family is
   handled as Reconciliation 3.

**Making participants whole** (spec 1 leaves this to spec 3). After a recovery:

- every deposit is credited again from the chain, so no coin received is lost;
- every withdrawal B signed before the fence is on the restored chain, together with every
  record before it, because the backup's verified run has no gaps; so the credits and trades it
  depended on are restored with it, and it is not paid twice or paid from a balance that no
  longer exists. The exception is the residual of Keys 3: one late payment from a family in
  the closing-marker gap, within the larger of B's per-withdrawal limit and suspense-return cap, detected and recovered as Losing a
  region 1 describes;
- orders, cancels, trades and balance changes in the lost tail are void (spec 1). The journal
  cannot list them, because they are lost; the recovery report gives the range of void
  positions. Participants hold the evidence: every reply carries its watermark (spec 1 rule 15),
  and spec 3 adds an Ed25519 signature by the exchange over each reply's body and watermark, a
  change to spec 1's API made in the same PR, so a reply can be proven. A participant can submit void replies for 90 days. For
  each verified void fill, the exchange pays from house money the participant's loss, measured
  as the difference between the void fill's price and the first clearing price after recovery
  when that is against them, times the void fill's size. Each claim and payment is a journal
  record. The measure is for Rahul to confirm at review, and house money for it is set aside
  before outside users.

A **custody recovery drill** runs weekly in certification, in an isolated copy of the
deployment. It makes the primary region unreachable while its writer and signer keep running,
with a replication gap in the backup, one family prepared and waiting for B, one signed but not
broadcast, and one broadcast. It then runs the failover and these steps, and checks: the old
writer and signer are refused; the old B's task is confirmed stopped, so B's last signed
position is on the restored chain; the signed family is broadcast once and settles, and no
reservation is released early; the rebuilt signer makes one new withdrawal per chain;
reconciliation is clean. A second variant leaves the old B's task unconfirmed with one decision
in the closing-marker gap, and checks that the one late payment is caught and settled as Keys 3
says and that no second promotion is allowed meanwhile.

## Live self-test

1. A config switch `live_self_test`, allowed only with the mainnet chains. With it on:
    - only accounts on an allowlist can sign up, deposit, trade or withdraw; the server refuses
      to start with an empty allowlist;
    - **exposure** is the value of what every inventoried address holds (Watching 6), read from
      the chains, plus incoming transfers seen but not final, each counted once; USDT at US$1,
      BTC at the reference price plus 10%, ETH and TRX at their Coinbase price plus 10%,
      If an unsupported asset is found (Watching 6), exposure is **unknown**: the live test
      stops (no deposits, no trading; withdrawals of Rahul's own coins still allowed) until the
      asset is valued from a public price, or judged worthless and recorded so by Rahul, and
      its disposition (return, keep in suspense) is recorded; the test resumes only if exposure
      with that value is under the limit. If a price is more than 10 minutes old, deposits stop
      until it is fresh;
    - every deposit is planned: before sending, Rahul opens a deposit slot for an asset, chain and
      amount; the server reserves that amount's value (plus 10%) against the limit and refuses
      the slot if exposure plus open slots plus the US$5 kept for the gas of returns would pass
      **US$100**. A deposit address is shown only
      with an open slot;
    - a deposit that arrives without a matching slot, or that pushes exposure over US$100, is a
      **breach**: deposits stop, the on-call is paged, and the coins wait in suspense until an
      operator returns them to an address of Rahul's that has passed the ownership challenge,
      or, if the sender is unknown, holds them and asks Rahul. Anyone can send to an address
      once it is on the chain;
    - exposure is revalued every minute. If a price rise takes it over US$95, deposits stop and
      Rahul is asked to withdraw enough to bring it under US$90;
    - so the limit is a **monitored operating limit**: kept by planning, detection, return and
      withdrawal, with exceptions no exchange can prevent (a stranger's transfer, a price jump
      between checks). Rahul accepts it in writing in this form before the test, together with
      the three residual risks stated in Watching 3 (Tron omissions until spec 4's own node),
      Keys 3 (one late payment from an old co-signer that pauses in the closing-marker gap
      while its region is unreachable), and Withdrawals 4 (a duplicate Tron payment if Tron's
      solidified blocks are ever replaced);
    - each deposit or withdrawal is at most US$40.
2. Rahul supplies his own wallet addresses for B's fixed list and the allowlist, and signs the
   ownership challenges from his own wallets. Nothing here needs his private keys and no step
   asks for them.
3. **Before the smoke test:**
    - **budget:** a mainnet cost estimate from current fees for every setup step (contract
      deployments, Tron permission setup, forwarder deployments, the gas float minimums) and
      for the smoke test itself. If setup plus floats plus the smallest useful deposits do not
      fit under US$100, the test stops and Rahul is asked to change the limit;
    - the weekly custody recovery drill and Done when 2 to 4 green within the last 7 days;
    - contracts and permissions set up on mainnet and checked against the pinned code hashes;
      every single key refused on Tron;
    - one tiny deposit and flush per chain;
    - gas floats at their minimum;
    - counsel's view on running the test where Rahul is, or Rahul's written decision to run it
      without that view.
4. **The smoke test**, run by Rahul with Claude watching:
    1. deposit BTC, USDT on Ethereum and USDT on Tron, the smallest amounts first;
    2. trade between his two accounts;
    3. withdraw each asset to his wallets;
    4. a clean reconciliation report after each step, and a final report matching every
       transfer to its chain transaction.

## Out of scope

A cold tier with offline keys (with the hot holdings capped, it comes before outside users, in
spec 5); a custody provider under contract (`prod-requirements.md` asks for one; this spec
offers KMS-held keys with 2-of-3 signing and an independent co-signer instead, and marks the row
for Rahul and counsel to decide before go-live); people screening and a screening provider (spec
2); lightning; other tokens or chains; fiat; moving USDT between chains; transfers with other
providers that need travel-rule data.

## Done when

1. **Ledger:** property tests (pinned seeds) over 10,000 random event sequences show every
   asset's entries balance, Ledger 3 holds after every event, client balances move only by
   trades, deposits, withdrawals and published fees, and each deposit identity holds at most
   one credit through random inclusions, removals, re-inclusions with other content, and
   restarts. A worked example with numbers for every row of Ledger 2 shows both sides of
   Ledger 3.
2. **Local chains in CI,** on every PR, against regtest, anvil and TRE, with no mock of a chain
   or of the signers' checks:
    - a deposit on each chain is credited once, only when final, through watcher restarts;
    - reorganizations (regtest `invalidateblock`, anvil snapshots) drop a seen deposit, reverse a
      credited one, and credit once a deposit that comes back in another block, including one
      whose log index in the block changed;
    - a withdrawal on each chain reaches final and Ledger 3 holds;
    - a reorganization deeper than finality removes a settled payment, and in another run a
      settled cancel: the settlement and fees are reversed, the reservation and conflict set are
      taken again, the chain pauses, and the family settles afresh on whichever member is final
      next, including the payment winning after its cancel left;
    - a replaced Tron history that includes all three members of a family (two expired absent,
      then a retry that paid): all are seen, the first settles the family, the other two are
      duplicate payments debited from the client, Ledger 3 holds through the write-off, through a
      later removal of a duplicate's block, and through removal of the settling member's block
      while a duplicate stays final (before and after its write-off), which reclassifies the
      survivor as the settlement with no second charge; with nonzero TRX fees throughout,
      every final member's fee is posted once and removed with its block, the chain pauses, and B refuses a fourth
      member;
    - a signer killed after each step of Withdrawals 4 restarts with no second payment; a Bitcoin
      fee bump and an Ethereum replacement each settle on whichever member is included; a Tron
      member is replaced only after the solidified chain passes its expiry without it, and not
      while solidification lags;
    - two withdrawals at once never share an input or Safe nonce; an unused nonce of B's is
      filled;
    - an A that broadcasts on its own gets nothing usable: B signs last; a region loss with
      `attempt released` lost still finds the transaction in B's record;
    - a B signature for one wallet does not execute on a second wallet with other keys, and no
      key is a signer of two wallets;
    - a credited deposit followed by its flush leaves Ledger 3 holding and creates no suspense;
    - a lost reply from B, a Bitcoin fee bump and a new Tron member are each signed under the
      same client withdrawal id; any other reuse is refused;
    - a Safe transaction signed by B and C, sent from any address, is counted by the Safe nonce
      check; one owner alone cannot change the Safe's owners, threshold, modules or guard;
    - a key rotation moves every coin to new keys and wallets, and a late deposit to an old
      address is swept and credited;
    - a flush by B as fee address and one by the Safe as parent are both internal, not
      suspense; an unrecorded one alerts; a flush call from any other address is refused by
      the forwarder;
    - a Safe transaction with `operation` 1, a nonzero `safeTxGas`, `gasPrice` or refund
      receiver, extra calldata, or another `to` is refused by B; a failing inner USDT call
      reverts and leaves the Safe nonce unused;
    - a deposit in suspense whose block is replaced is removed from suspense; one credited out
      of suspense by an operator is reversed from that account; when it comes back it returns to
      suspense and needs a new operator decision;
    - an old B cut off from its lease, running normally, starts no signature with under 10
      seconds of lease left and abandons a KMS call after 5 seconds, so it makes no signature
      more than 30 seconds after its last renewal, even with its sessions still valid (a B that
      pauses inside a decision is the separate case below);
    - a reverted Safe call and an out-of-energy Tron call: the gas is posted and the reservation
      held; the Safe member stays valid until its nonce is used, and a cancelling transaction
      ends the family; a Tron member expired but not yet proven absent is not treated as dead;
    - a Bitcoin output created and spent between the final block and the scan's tip, and a tip
      that moves during the scan, both reconcile;
    - an ETH transfer straight to the Safe and an unknown token at a forwarder are found by
      the inventory and kept in suspense;
    - B crashing between signing and replication releases nothing; B's region lost: the
      standby is promoted, the old B refused, and B's limits and idempotency rebuilt from its
      readable log and the retained prepared records, including with the log unavailable and a
      settled withdrawal that had used up a daily limit: the standby still refuses the next;
      and a retry of a client withdrawal id whose family settled days earlier, with the log
      unavailable, gets the first answer;
    - rotation after A, B or C is lost: the two trusted keys (B with A or C; or A with C through
      `fbx-recovery`) migrate to the new wallet only with two operators' approval, and
      forwarders move in two stages;
    - an old B paused at each step, including holding complete bytes and with an entry
      waiting to replicate: with its task confirmed stopped, it never resumes; with its region
      unreachable and the task unconfirmed, on resuming it completes at most its one in-flight
      decision, which pays a retained family once or is the Keys 3 gap residual, starts no
      other decision, and its late entry is folded in; the region loss of the exchange and of
      B together recovers;
    - a Bitcoin fee bump and an Ethereum replacement are made while the first member is open,
      and the family settles on whichever is final; a Tron member waits for the earlier one's
      death;
    - after each of A, B and C is disabled, the other two (never the disabled one) migrate the
      funds;
    - a Tron deposit, a trade and an Ethereum withdrawal of the same USDT, and a direct ETH
      transfer to the Safe, post as Ledger 1 says and reconcile;
    - an unknown token sent to a forwarder is found by its `Transfer` event, put in suspense,
      and stops the live self-test until it is valued and disposed of;
    - an A transaction, a consumed nonce no logged member matches, and one nonce logged for two
      families are each breaks; an Ethereum family whose original wins and one whose
      replacement wins both reconcile;
    - providers with different hashes at the same final height, or a broken parent link, pause
      the chain;
    - a segment of the old generation that reaches the backup after the closing marker is never
      signed for by a B that lists after the marker, and is listed as orphaned; one that
      replicates between the operator's listing and the marker, seen by a B that then pauses,
      gives at most the one late payment of Keys 3, caught by the input or Safe nonce check;
      a gap suspense return at B's cap is that one payment, and the restored chain's repeat of
      it is counted as the same;
    - promotion stops the old B's task and waits for it; a B paused at any step on a stopped
      task never signs; with the old region unreachable, a second promotion is refused until
      the first old instance is confirmed stopped;
    - two withdrawals whose sum passes a limit, the first signed by an old B whose log entry is
      delayed past promotion: the new B counts the first from its prepared record and refuses
      the second;
    - a region loss with B's log unreachable: families are rebuilt from prepared records alone,
      and a member an old B broadcasts later is seen and settles its family;
    - an old B paused after its lease check and resumed after promotion signs only a family on
      the restored chain, counted as signed and paid once, or one in the closing-marker gap,
      which is the Keys 3 residual;
    - the Tron forwarder flushes the real USDT contract's `false`-returning transfer and refuses
      a flush whose balances do not move by the amount;
    - with B's log unreachable throughout a recovery, an old B's payment that becomes final is
      settled from its prepared record;
    - a cancelling Safe transaction ends its family as failed, returns the reservation and posts
      the gas;
    - a late migration, consolidation or top-up signed by a paused old B pays only our own
      addresses and reconciles; a late withdrawal or suspense return pays only its own
      reservation, except the Keys 3 residual; B refuses a suspense return above its cap, and an
      over-limit deposit is returned through the two-operator `fbx-recovery` ceremony;
    - the daily third-provider read catches a Safe nonce or balance both main providers got
      wrong;
    - the Tron forwarder: only the parent can flush; its address equals Tron's CREATE2 formula
      and its event; `init` cannot run twice;
    - ETH sent to a forwarder is passed to the Safe and, with a gas payment in the same range,
      reconciles as one unattributed native receipt;
    - a compromised A that changes a Bitcoin output after B signs gets an invalid transaction,
      since B signed with `SIGHASH_ALL`; B refuses a request for any other flag;
    - after a recovery, Tron withdrawals stay closed until the solidified history passes both
      the latest `expiration` among the restored chain's unsettled Tron attempts and the
      closing marker's time plus 86 seconds, including with a recovery point much older than
      an honest attempt in the gap; a future-dated prepared record is a break; a late
      transaction is then found on chain or dead, and a resubmitted withdrawal is paid once;
    - a disabled key's replica in the other region also refuses to sign;
    - a B instance given several requests at once makes one decision at a time;
    - a Bitcoin cancellation of an open payment, including one whose payment member is at its
      80% fee limit: it spends exactly the reserved inputs to our own scripts within the cap;
      the family settles as paid if the payment confirms first and as failed if the cancel
      does;
    - a forged, future-dated Tron prepared record is refused by B's clock check; B with an
      unsynchronised clock signs nothing;
    - B refuses: a destination not bound to the account by an operator key in its own
      configuration, an approval under 24 hours old, a withdrawal without the account's passkey
      signature (including a forged withdrawal to an already approved address), a repeated
      client withdrawal id, an amount or change output that differs from the record, a limit
      breach, a record past a gap in the backup bucket, a permission update, and a second family
      for the same inputs or Safe nonce;
    - on TRE, a single key is refused under the owner and the active permission, two keys are
      accepted under each, and the active permission refuses other operations;
    - a deposit from a listed address goes to suspense; a withdrawal to one is refused;
    - on anvil, each BitGo forwarder's computed address equals its `ForwarderCreated` event,
      its `parentAddress()` is the Safe, and `flushTokens(USDT)` from B moves the USDT to the
      Safe; on TRE, each `TronForwarder`'s address equals Tron's CREATE2 formula and its event,
      its `parent()` is the Tron account, and `flush(USDT)` from the Tron account moves the USDT
      to it;
    - two providers that disagree on a log, one that lags, both omitting the same deposit
      (caught by `balanceOf`), and an outgoing transaction missing from both (caught by the
      nonce and transaction-list counts) each pause crediting and withdrawals; a successful
      Ethereum call that moved a different amount than intended is a break, not a settlement;
    - a reconciliation between a range's events and its checkpoint is impossible, because both
      are one transaction; a crash between them leaves neither;
    - the `scantxoutset` tip set, walked back to the final block, equals the journal's set, with
      outputs created and spent after the final block;
    - a deposit whose block is replaced, and whose transaction comes back with its log at
      another position, keeps one credit; one that comes back with a different amount is
      reversed and the new amount credited only when final;
    - a transfer out of our addresses outside every family pauses custody;
    - a records outage and a clock fault pause withdrawals while families in flight still settle;
    - a region loss after address issuance, after a credit, after a trade, after a credit then a
      trade then a withdrawal request, and after `attempt prepared`, `attempt released` and the
      broadcast, each recovers with no coin lost or paid twice; a withdrawal B signed from the
      retained run comes back with the credit and trades before it; the report gives the void
      range, and a submitted void fill reply is verified and paid once;
    - a B that lists the backup after the closing marker signs nothing for an old-generation
      segment past it; a segment that lands between the operator's listing and the marker,
      seen by a B that then pauses with its task unconfirmed, gives at most the one Keys 3
      payment, which reconciliation catches and the operator settles.
3. **KMS nightly:** with short-lived OIDC credentials, A, B and C sign one transaction per chain
   in certification; each signature verifies; the replica keys in the backup region do the same.
4. **Certification weekly:** a round trip per chain on signet, Sepolia and Nile (deposit from a
   funded test wallet, credit, flush, withdrawal back, final), and a clean reconciliation
   report. The custody recovery drill weekly; the key rotation drill monthly.
5. **Live self-test:** Live self-test 3 holds, then Rahul's smoke test (4) passes with every
   reconciliation clean, every deposit inside an open slot, and every exposure check under
   US$100, or any exception handled by Live self-test 1.

Each item has its command and expected result in the README's Verify table.
