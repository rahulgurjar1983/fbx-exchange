use std::collections::{BTreeMap, BTreeSet, HashMap};

use fbx_core::engine::{BTC_FAUCET_SATS, Engine, EngineConfig, USDT_FAUCET_MICROS};
use fbx_core::{AccountId, Lots, Price};
use fbx_journal::{
    AdjustReason, Asset, AssetLimits, AttemptKind, Block, BroadcastResult, Credit, Custody,
    CustodyEvent, Feed, FinalOut, Generation, Identity, KillSwitch, Ledger, Limits, MAX_JSON_INT,
    MarketLimits, Opening, PerAsset, Position, ProofAttempt, QuarantineReason, Rail, RailHeight,
    RecordHash, SuspenseReason, UtcMicros, ledger_id, ledger_of,
};

use crate::error::{Reason, WriterError};

const ASSETS: [Asset; 4] = [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt];

/// A seat address's top-up cap: 10^16 wei, 0.01 ETH, outstanding per source address (plan 1zr
/// section 9, S3 review conditions).
const TOP_UP_CAP: u128 = 10_000_000_000_000_000;

/// A mainnet rail's flags (spec 1m section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RailFlag {
    /// Credits, addresses, new preparations and first broadcasts stop.
    Paused,
    /// Credits and addresses stop, and no new order is accepted.
    Closing,
    /// New addresses stop; credits are still taken.
    FundingStop,
}

/// The amount of `identity` as one of our assets' amounts, or `None` past 2^126: a token
/// transfer may claim up to 2^256 - 1, and only one of our assets within the bound enters a sum.
pub(crate) fn units(identity: &Identity) -> Option<u128> {
    u128::try_from(&identity.amount)
        .ok()
        .filter(|a| *a <= fbx_journal::AMOUNT_BOUND)
}

/// The most gross flow an asset admits: 2^125 (section 3, "Gross flow"). A deposit or adjustment
/// that would take G past it is refused. The room from 2^125 to 2^126, the most a format-2
/// amount holds, is kept for the facts that must be journaled whatever G is, which come with
/// withdrawals.
const ADMIT: u128 = 1 << 125;

/// What record format 2 adds to the writer's state (sections 3 and 4): the generation's custody
/// terms and the limits in force, each asset's house and suspense, the users' holdings per asset, the parts of the
/// conservation equation that no balance shows (the baseline B, the money in I and the
/// adjustments J), the deposit and house addresses, and every transfer's disposition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ledgers {
    terms: Box<Custody>,
    limits: Limits,
    markets: Option<MarketLimits>,
    house: BTreeMap<Asset, i128>,
    suspense: BTreeMap<Asset, i128>,
    users: BTreeMap<Asset, i128>,
    baseline: BTreeMap<Asset, i128>,
    inflow: BTreeMap<Asset, i128>,
    adjusted: BTreeMap<Asset, i128>,
    flow: BTreeMap<Asset, u128>,
    nonces: BTreeSet<u128>,
    key_state: Box<KeyState>,
    bindings: BTreeMap<(String, AccountId), (String, Position)>,
    owners: BTreeMap<(String, String), Owner>,
    houses: BTreeMap<(String, String), Position>,
    dispositions: HashMap<Identity, Disposition>,
    debt: BTreeMap<(AccountId, Asset), u128>,
    removals: HashMap<(Identity, u64), Position>,
    credits_out: HashMap<(Identity, u64), Position>,
    held: BTreeMap<(AccountId, Asset), u128>,
    withdrawals: BTreeMap<u64, Withdrawal>,
    /// Each authorization's `time` and high-water time, by (withdrawal, attempt): plan 1zs
    /// section 2.4. The high-water time stops moving once its attempt is prepared.
    auth_times: BTreeMap<(u64, u64), (UtcMicros, UtcMicros)>,
    client_ids: BTreeMap<(AccountId, u64), Position>,
    /// One `client_id` space for house operations, which name no user account (plan 1zr section
    /// 4, "House operation": its key is its `client_id`, one space with both kinds).
    house_client_ids: BTreeMap<u64, Position>,
    /// Each operation's journaled `attempt_execution_failed` records, by its id (plan 1zr
    /// section 4, check 7).
    executions: BTreeMap<u64, Vec<Execution>>,
    /// The receipt gas of each completion that carries it, by (operation, attempt, occurrence)
    /// (plan 1zr section 4, check 6).
    receipt_gas: BTreeMap<(u64, u64, u64), Gas>,
    /// The gas each spender of a plan 1zr failure carried, by (operation, occurrence) and then
    /// by the spender's txid: a gas map for our unbooked attempt, null for any other spender.
    gas_failures: BTreeMap<(u64, u64), SpenderGas>,
    /// The `indices` and `sender_nonces` an object in plan 1zr's form of the `pilot` map carries,
    /// from its read until the restore compares them with the journal's ([`Self::fill_from`]);
    /// `None` for the writer's own state.
    carried: Option<Box<Carried>>,
    daily: BTreeMap<(AccountId, Asset), (u64, u128)>,
    exchange_daily: BTreeMap<Asset, (u64, u128)>,
    /// Each account's newest UTC day and its `deposit_credited` sum in an asset (plan 1zs
    /// section 3.2): the later of the record's day and the day kept, for BTC and USDT.
    deposit_daily: BTreeMap<(AccountId, Asset), (u64, u128)>,
    net: BTreeMap<Asset, i128>,
    outflow: BTreeMap<Asset, i128>,
    cursors: HashMap<(String, Feed), (Block, Position)>,
    cuts: BTreeMap<Asset, Cut>,
    reconciled: BTreeMap<Asset, Reconciled>,
    /// The rule version of the journal's listing: 2 after a format-2 launch, 1 after an upgrade
    /// (section 9).
    pub(crate) listed: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct KeyState {
    seats: BTreeMap<String, AccountId>,
    enrolled: BTreeMap<AccountId, String>,
    wallets: BTreeMap<(String, String), InventoryWallet>,
    flags: BTreeMap<String, BTreeSet<RailFlag>>,
    pauses: BTreeMap<String, Vec<(String, Position)>>,
    /// Each owner wallet's high-water time (plan 1zs section 4, slice 15 part 1): the latest
    /// record time from its newest add or confirmation, taken while it is pending or active.
    wallet_high: BTreeMap<(String, String), UtcMicros>,
    /// The latest record time the journal holds (plan 1zs section 4, slice 15 part 1): every
    /// authorization's and owner wallet's high-water time is at most it.
    clock_high: Option<UtcMicros>,
    last_record_time: Option<UtcMicros>,
    highest_fence: u64,
    broadcast_positions: BTreeMap<(u64, u64), (BroadcastResult, Position)>,
    pilot_launch_hash: Option<RecordHash>,
    /// Each kill switch that is on, at its active stop (plan 1zt section 5.1, decision 5).
    switches: BTreeMap<KillSwitch, Position>,
    /// The stop domain: every stop's nonce (plan 1zt section 5.1, decision 6).
    stop_nonces: BTreeSet<u128>,
    /// The resume domain: every resume's nonce.
    resume_nonces: BTreeSet<u128>,
    keys: BTreeMap<[u8; 16], Key>,
    creations: BTreeMap<(AccountId, [u8; 16]), KeyCreation>,
}

/// What a kill switch record does (plan 1zt section 5.1, decision 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Switched {
    /// The record is written at this position.
    Written(Position),
    /// The switch is already on at this active stop: a reassertion writes nothing.
    Already(Position),
}

/// Why a kill switch is refused outside a pilot-rules journal (plan 1zt section 5.1, decision 1).
pub(crate) const SWITCH_IN_TEST: &str =
    "pilot records require a pilot-rules journal: a kill switch is refused in a test journal";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WalletStatus {
    Pending,
    Active,
    Suspended,
    Removed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WalletEventKind {
    Added,
    Removed,
    Confirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WalletEvent {
    kind: WalletEventKind,
    position: Position,
    recovery: Option<Generation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InventoryWallet {
    state: WalletStatus,
    added: UtcMicros,
    active_at: UtcMicros,
    recovery: Option<Generation>,
    events: Vec<WalletEvent>,
}

const INVENTORY_DELAY: u64 = 86_400_000_000;

/// How long after its `owner_wallet_added` an owner wallet becomes usable, in microseconds
/// (spec 1m section 2, "The delay").
pub const OWNER_WALLET_DELAY_MICROS: u64 = INVENTORY_DELAY;

type KeyCreation = ([u8; 16], Vec<String>, Vec<String>, Position);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    account: AccountId,
    permissions: Vec<String>,
    ip_ranges: Vec<String>,
    revoked: bool,
}

/// A cut (record format 2, section 5, `cut`): the journal's head when the call came, W, and what
/// the journal owed in the asset there, U + S + H + F.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cut {
    /// W, the head's position.
    pub at: Position,
    /// What the journal owed in the asset at W: below zero when a house's network fees or
    /// booked losses pass what the asset's other ledgers hold.
    pub owed: i128,
}

/// What the custody service read on chain for a `reconciliation` (record format 2, section 5,
/// `reconcile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainReading {
    /// Every rail of the asset with the block its holdings were read at, by rail.
    pub heights: Vec<RailHeight>,
    /// What the chain holds at `heights`.
    pub holdings: u128,
    /// Deposits the chain shows final that the journal does not yet hold, by canonical JSON.
    pub final_unjournaled_in: Vec<Identity>,
    /// Final attempts the journal does not yet hold as final, by id then attempt.
    pub final_unjournaled_out: Vec<FinalOut>,
    /// Foreign transfers to our addresses, by canonical JSON.
    pub foreign: Vec<Identity>,
}

/// An asset's latest `reconciliation`: where it is, its cut and difference, and whether a
/// `house_adjusted` of the asset came after it (section 6, information only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reconciled {
    at: Position,
    cut: Position,
    difference: i128,
    adjusted_since: bool,
}

/// What a journaled operation is (plan 1zr section 4): a user's withdrawal, or a house operation,
/// a sweep of a seat's USDT to the house or a gas top-up of a seat's ETH.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Operation {
    Withdrawal,
    /// A sweep, with the seat address that signs it and holds the tokens.
    Sweep {
        source: String,
    },
    /// A top-up, with the id of the sweep it serves.
    TopUp {
        sweep: u64,
    },
}

/// A journaled withdrawal and where its state machine stands (record format 2, section 4, "The
/// withdrawal state machine"), or a house operation and where its own stands (plan 1zr section
/// 4). A house operation's `account` is its house ledger, `held` is 0, and its `id` is the
/// sequence number of its `sweep_requested` or `top_up_requested`, so the two share one space.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Withdrawal {
    operation: Operation,
    account: AccountId,
    client_id: u64,
    rail: String,
    asset: Asset,
    to: String,
    amount: u128,
    held: u128,
    state: State,
    attempts: BTreeMap<u64, Attempt>,
    authorized: BTreeMap<u64, Authorization>,
    /// Every broadcast of every attempt, in journal order.
    broadcasts: Vec<(u64, BroadcastResult, Option<String>)>,
    completions: Vec<Outcome>,
    paid_twice: Vec<Outcome>,
    failures: Vec<Failure>,
    resolutions: Vec<Resolution>,
    touched: u64,
    /// How many records each journaled reopening wrote, by (attempt, occurrence).
    reopenings: BTreeMap<(u64, u64), u64>,
}

impl Withdrawal {
    fn is_house_operation(&self) -> bool {
        self.operation != Operation::Withdrawal
    }

    /// Whether the operation is still to end: requested, sending or in flight.
    fn is_open(&self) -> bool {
        matches!(
            self.state,
            State::Requested | State::Sending | State::InFlight
        )
    }

    /// What a house operation still holds against its source's sweepable amount and its sweep's
    /// cap: its amount once while it is open and once per live completion or paid-twice record
    /// (plan 1zr section 4, checks 1 and 2).
    fn live_amount(&self) -> u128 {
        let live = self
            .completions
            .iter()
            .chain(&self.paid_twice)
            .filter(|o| o.ended.is_none())
            .count();
        let times = u128::from(self.is_open()).saturating_add(u128::try_from(live).unwrap_or(0));
        self.amount.saturating_mul(times)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Authorization {
    kind: String,
    destination: String,
    amount: String,
    input: fbx_journal::InputsOrNonce,
    fence: u64,
    position: Position,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Resolution {
    attempt: u64,
    occurrence: u64,
    paid: bool,
    network_fee: u128,
    before: State,
    touched: u64,
    block: Block,
    position: Position,
    ended: Option<Position>,
}

fn resolution_overlaps(w: &Withdrawal, auth: &Authorization, live: bool) -> bool {
    w.resolutions.iter().any(|r| {
        !r.paid
            && (r.ended.is_none() == live)
            && w.authorized
                .get(&r.attempt)
                .is_some_and(|spent| resources_overlap(&spent.input, &auth.input))
    })
}

fn live_authorization(w: &Withdrawal, number: u64) -> bool {
    let Some(auth) = w.authorized.get(&number) else {
        return false;
    };
    if matches!(w.state, State::Cancelled(_)) {
        return false;
    }
    if bitcoin_rail(&w.rail) {
        return !matches!(w.state, State::Completed | State::Failed);
    }
    if resolution_overlaps(w, auth, true) {
        return false;
    }
    if matches!(w.state, State::Completed | State::Failed) {
        return resolution_overlaps(w, auth, false);
    }
    true
}

fn reserved_authorization(w: &Withdrawal, number: u64) -> bool {
    let Some(auth) = w.authorized.get(&number) else {
        return false;
    };
    live_authorization(w, number)
        || (ethereum_network(network(&w.rail)) && resolution_overlaps(w, auth, true))
}

/// A journaled failure: live until its reversal.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Failure {
    occurrence: u64,
    proof: Vec<ProofAttempt>,
    network_fee: u128,
    position: Position,
    ended: Option<Position>,
}

/// A journaled completion or paid-twice record of an attempt: live until a reopening or a
/// reversal ends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Outcome {
    attempt: u64,
    occurrence: u64,
    txid: [u8; 32],
    block: Block,
    network_fee: u128,
    position: Position,
    ended: Option<Position>,
}

/// Where an attempt landed on chain, as a completion or paid-twice call reports it (record
/// format 2, section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Landing {
    /// The attempt.
    pub attempt: u64,
    /// Its id.
    pub txid: [u8; 32],
    /// The block it is final in.
    pub block: Block,
    /// Its network fee, in the rail's fee coin.
    pub network_fee: u128,
}

/// A receipt's gas (plan 1zr section 4, "Gas"): its `gasUsed` and its `effectiveGasPrice` in
/// wei, whose product is the network fee the record books.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gas {
    /// The receipt's `gasUsed`.
    pub used: u128,
    /// The receipt's `effectiveGasPrice`, in wei.
    pub price: u128,
}

/// The gas each spender of a plan 1zr failure carried, by its txid: a gas map for our unbooked
/// attempt, null for any other spender.
pub(crate) type SpenderGas = BTreeMap<[u8; 32], Option<Gas>>;

/// The values an object in plan 1zr's form carries that the writer derives rather than keeps
/// (plan 1zs slice 15 part 3, 3.1): each Ethereum network's next seat index and each sender's
/// highest consumed nonce, as the object holds them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Carried {
    indices: crate::encoding4::Value,
    sender_nonces: crate::encoding4::Value,
}

/// A journaled `attempt_execution_failed` (plan 1zr section 4, check 7): the attempt was mined
/// and reverted, so its nonce is consumed and its gas paid; live until a reopening ends it. It
/// keeps the operation's state it replaced and the operation's touch count at it, so a reopening
/// with no later record of the operation returns to that state (check 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Execution {
    attempt: u64,
    occurrence: u64,
    txid: [u8; 32],
    block: Block,
    gas: Gas,
    network_fee: u128,
    before: State,
    touched: u64,
    position: Position,
    ended: Option<Position>,
}

/// The fields of a plan 1zr completion or failed execution: its operation, its occurrence, where
/// it landed with its network fee, and its receipt gas, `None` for a null `gas`.
pub(crate) struct Receipt {
    pub(crate) id: u64,
    pub(crate) occurrence: u64,
    pub(crate) landing: Landing,
    pub(crate) gas: Option<Gas>,
}

/// The fields of a plan 1zr `withdrawal_failed`: its operation, occurrence and network fee, its
/// proof without gas, and each distinct spender's gas, `None` for a null `gas`.
pub(crate) struct GasFailure {
    pub(crate) id: u64,
    pub(crate) occurrence: u64,
    pub(crate) network_fee: u128,
    pub(crate) proof: Vec<ProofAttempt>,
    pub(crate) gas: BTreeMap<[u8; 32], Option<Gas>>,
}

/// Why the writer refuses a failed execution that names an attempt already settled.
const LIVE_OUTCOME: &str = "a failed execution of an attempt with a live outcome";

/// Why the writer refuses a failure whose spenders' gas is not section 4's.
const SPENDER_GAS: &str = "a failure's spender gas is our unbooked attempt's, counted once";

/// Why the writer refuses a failure proof that omits an attempt a failed execution or a
/// `not_paid` resolution killed, or names it with another spender than that record's own
/// transaction in its block.
const KILLED: &str = "a failure proof names the attempts a failed execution killed, with its transaction, and those a not_paid resolution killed";

/// Why the writer refuses an authorization at a nonce a reopened failed execution or `not_paid`
/// resolution of another operation of the sender revived (plan 1zr check 9).
const REVIVED: &str = "a nonce is reserved per sender: a reopened failed execution re-reserves its nonce in every state";

/// The refusal of a resolution in record format 2's form where plan 1zr requires receipt gas: a
/// house operation's, which exists only in a pilot-rules journal.
const RESOLUTION_GAS_NEEDED: &str =
    "a house operation's resolution carries its receipt gas (plan 1zr check 8)";

/// The refusal of a resolution in record format 2's form on an Ethereum rail of a pilot-rules
/// journal (plan 1zr section 4, `attempt_resolved`).
pub(crate) const ETH_RESOLUTION_GAS_NEEDED: &str =
    "an Ethereum resolution of a pilot-rules journal carries its gas";

/// The refusal of a resolution with receipt gas on a Bitcoin rail: a Bitcoin resolution keeps
/// record format 2's form until the owner answers plan 1zr's open question 5.
const BITCOIN_RESOLUTION: &str =
    "a Bitcoin resolution carries no gas until plan 1zr's open question 5 is answered";

/// The refusal of a Bitcoin resolution of a withdrawal that is not `ambiguous` (plan 1zo; spec
/// 1m section 4 resolves only uncertain Ethereum sends).
const BITCOIN_NOT_AMBIGUOUS: &str = "a Bitcoin withdrawal is resolved only while it is ambiguous";

/// The refusal of a `not_paid` resolution with a receipt whose transaction's gas its ambiguous
/// failure already charged.
const RECEIPT_ONCE: &str = "a not_paid resolution books its receipt's gas once";

/// The refusal of both operators' `not_paid` of an `ambiguous` withdrawal in a pilot-rules
/// journal, in either form and on every rail (plan 1zzc): a signed send can still be mined, so the
/// hold returns only by a failure that relates, which a reversal can undo.
const NOT_PAID_AMBIGUOUS: &str =
    "an ambiguous withdrawal is refunded only by a failure that relates: cancel its live attempts";

/// The refusal of a paid-twice record in record format 2's form where plan 1zr requires receipt
/// gas.
pub(crate) const PAID_GAS_NEEDED: &str =
    "an Ethereum paid-twice record of a pilot-rules journal carries its gas";

/// The refusal of a Bitcoin failure whose spenders carry gas.
const BITCOIN_SPENDERS: &str =
    "a failure proof's spenders carry gas on an Ethereum rail and no gas on a Bitcoin rail";

/// Why the writer refuses a sweep's cancel its seat address cannot pay for.
const SEAT_SHORT: &str = "a sweep's cancel needs its seat to cover the cancel's own fee";

/// Why replay refuses a reconciliation entry carrying a house operation's principal.
const HOUSE_GAS_ONLY: &str = "reconciliation lists house operations' gas, never their principal";

/// The refusal of a completion in record format 2's form where plan 1zr requires receipt gas.
pub(crate) const GAS_NEEDED: &str =
    "an Ethereum completion of a pilot-rules journal carries its gas";

/// The refusal of a failure in record format 2's form where plan 1zr requires receipt gas.
pub(crate) const FAIL_GAS_NEEDED: &str =
    "an Ethereum failure of a pilot-rules journal carries each spender's gas";

/// What a completion, paid-twice, reopening or reversal call must write: nothing new (a repeat),
/// or a record of this occurrence under this account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcomes {
    Repeat(Position),
    New(AccountId, u64),
}

/// What a withdrawal outcome moves: the withdrawal's asset and amount, its account, and the
/// network fee in the rail's fee coin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Settles {
    pub(crate) account: AccountId,
    pub(crate) asset: Asset,
    pub(crate) amount: u128,
    pub(crate) coin: Asset,
    pub(crate) network_fee: u128,
}

/// A withdrawal's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Requested,
    /// Cancelled by the record at this position.
    Cancelled(Position),
    Sending,
    InFlight,
    Completed,
    Failed,
    /// A mainnet failure whose proof the writer could not relate to its own attempts: the hold
    /// stays until a proof that relates, a completion or both operators' resolution (plan 1zo).
    Ambiguous,
}

/// A journaled attempt: its `withdrawal_prepared` and what followed it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Attempt {
    kind: AttemptKind,
    tx: Vec<u8>,
    txid: [u8; 32],
    network_fee: u128,
    change: Option<u64>,
    expiry: Option<UtcMicros>,
    prepared: Position,
    sent: Option<Position>,
    broadcasts: Vec<(BroadcastResult, Option<String>)>,
}

/// Where a withdrawal's state machine stands, as the custody service reads it (record format 2,
/// section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WithdrawalState {
    /// Requested, with no attempt yet.
    Requested,
    /// Cancelled before any attempt.
    Cancelled,
    /// An attempt prepared and not yet sent.
    Sending,
    /// An attempt sent.
    InFlight,
    /// An attempt final on chain.
    Completed,
    /// Every attempt dead, the hold returned.
    Failed,
    /// Reported failed with a proof the writer could not relate to its own attempts: the hold
    /// stays until a proof that relates, a completion or both operators' resolution (plan 1zo).
    Ambiguous,
}

/// A rail's state for the custody service (spec 1o section 3, `rail_state`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RailState {
    /// Every cause of the rail's current pause, in journal order, with the record that set it:
    /// a `rail_paused` record's cause, `reconciliation` or `region_loss`. Empty when not paused.
    pub paused: Vec<(String, Position)>,
    /// Whether the rail is closing.
    pub closing: bool,
    /// Whether the rail is in funding stop.
    pub funding_stop: bool,
    /// The rail's first journaled house address and its record, if it has one.
    pub house: Option<(String, Position)>,
    /// The rail's owner inventory by address, each with its state's name.
    pub wallets: Vec<(String, &'static str)>,
}

/// The writer's cap usage for one account and asset on a UTC day (plan 1zb section 16.2, gap 4):
/// the sums the admission calculation already holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitsUsage {
    /// The asset's net deposits N, what `over_net` holds.
    pub net: i128,
    /// The account's withdrawals of the day, what `request_check` holds.
    pub daily: u128,
    /// Every account's withdrawals of the day, what `request_check` holds.
    pub exchange_daily: u128,
    /// The account's credits of the day, what `over_deposit_day` holds.
    pub credit: u128,
    /// The asset's `deposit_day` in force: `None` in the four-key form and for a gas asset.
    pub deposit_day: Option<u128>,
    /// The asset's house balance.
    pub house: i128,
    /// The asset's limits in force.
    pub limits: AssetLimits,
}

/// What the custody service watches on a rail (record format 2, section 5, `watch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    /// The latest occurrence of every transfer's disposition on the rail, by journal position.
    pub dispositions: Vec<DispositionView>,
    /// Every withdrawal on the rail, by id.
    pub withdrawals: Vec<WithdrawalView>,
}

/// Where a transfer went (record format 2, section 4, "Deposits").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposed {
    /// Credited to the account its address is bound to.
    Credited,
    /// Held in suspense, for this reason.
    Suspense(SuspenseReason),
    /// Counted as the house's.
    House,
    /// A token none of ours.
    Foreign,
    /// Quarantined, for this reason.
    Quarantined(QuarantineReason),
}

/// A transfer's latest journaled disposition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispositionView {
    /// The transfer.
    pub identity: Identity,
    /// Its occurrence.
    pub occurrence: u64,
    /// Where it went.
    pub kind: Disposed,
    /// The block it was journaled in.
    pub block: Block,
    /// Whether no `deposit_removed` has ended it.
    pub live: bool,
    /// The account a `suspense_credited` credited it out to, if one did.
    pub credited_to: Option<AccountId>,
}

/// What became of a transfer in an account's deposit list (spec 1o section 2, "Deposits").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepositState {
    /// Credited to the account, by its `deposit_credited` or by a `suspense_credited`.
    Credited,
    /// Held in suspense, for this reason.
    Suspense(SuspenseReason),
    /// Ended by a `deposit_removed`.
    Removed,
}

/// A transfer in an account's deposit list, at its latest occurrence (spec 1o section 2,
/// "Deposits").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepositView {
    /// The rail its record names.
    pub rail: String,
    /// The asset it moved: the rail's, or for a `wrong_asset` entry the other rail's.
    pub asset: Asset,
    /// The transfer.
    pub identity: Identity,
    /// The identity's canonical JSON, as the journal writes it: after the block's height, the
    /// key the list is ordered by.
    pub key: String,
    /// Its occurrence.
    pub occurrence: u64,
    /// How much, in the asset's smallest unit.
    pub amount: u128,
    /// What became of it.
    pub state: DepositState,
    /// The block it was journaled in.
    pub block: Block,
}

/// A completion or paid-twice record of an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutcomeView {
    /// Whether it is a paid-twice record rather than a completion.
    pub paid_twice: bool,
    /// The attempt.
    pub attempt: u64,
    /// Its occurrence.
    pub occurrence: u64,
    /// The attempt's id.
    pub txid: [u8; 32],
    /// The block it is final in.
    pub block: Block,
    /// Its network fee.
    pub network_fee: u128,
    /// Whether no reopening or reversal has ended it.
    pub live: bool,
    /// Its receipt gas when the record carries one, an Ethereum receipt of a pilot-rules journal
    /// (plan 1zr section 6); `None` otherwise, so every other outcome keeps its shape.
    pub gas: Option<Gas>,
}

/// A journaled failure of a withdrawal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureView {
    /// Its occurrence.
    pub occurrence: u64,
    /// Every send and bump with the spenders that killed it.
    pub proof: Vec<ProofAttempt>,
    /// The network fee of our attempts among the spenders.
    pub network_fee: u128,
    /// Whether no reversal has ended it.
    pub live: bool,
    /// In a pilot-rules journal on an Ethereum rail, each spender's gas by txid, `None` inside
    /// for a null `gas`; `None` otherwise (plan 1zr section 6).
    pub spender_gas: Option<BTreeMap<[u8; 32], Option<Gas>>>,
}

/// A journaled `attempt_execution_failed` of an operation (plan 1zr section 6, `watch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionView {
    /// The attempt it names.
    pub attempt: u64,
    /// Its occurrence.
    pub occurrence: u64,
    /// The attempt's txid.
    pub txid: [u8; 32],
    /// The block the attempt failed in.
    pub block: Block,
    /// Its receipt gas.
    pub gas: Gas,
    /// Its network fee.
    pub network_fee: u128,
    /// The record's journal position.
    pub position: Position,
    /// Whether no reopening has ended it.
    pub live: bool,
}

/// What a house operation is (plan 1zr section 4, "House operation").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationKind {
    /// A sweep from this seat address.
    Sweep {
        /// The seat address that signs it.
        source: String,
    },
    /// A top-up of the seat address of this sweep.
    TopUp {
        /// The sweep's id.
        sweep: u64,
    },
}

/// A journaled `attempt_resolved` of a withdrawal, as the custody service watches it (plan 1zo).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolutionView {
    /// The attempt it names.
    pub attempt: u64,
    /// Its occurrence.
    pub occurrence: u64,
    /// Whether both operators found the attempt paid.
    pub paid: bool,
    /// The record's journal position.
    pub position: Position,
    /// Whether no reopening has ended it.
    pub live: bool,
}

/// A journaled production key and its current scopes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyView {
    /// The key id.
    pub id: [u8; 16],
    /// The owning account.
    pub account: AccountId,
    /// The current permissions.
    pub permissions: Vec<String>,
    /// The current IP ranges.
    pub ip_ranges: Vec<String>,
    /// Whether the key is revoked.
    pub revoked: bool,
}

/// A journaled withdrawal with its attempts (record format 2, section 5, `withdrawals` and
/// `watch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithdrawalView {
    /// The `withdrawal_requested` record's sequence number.
    pub id: u64,
    /// The account that asked.
    pub account: AccountId,
    /// The account's own id for the request.
    pub client_id: u64,
    /// The rail it leaves on.
    pub rail: String,
    /// Where to.
    pub to: String,
    /// How much, in the asset's smallest unit.
    pub amount: u128,
    /// The exchange's fee: 0 under record format 2.
    pub fee: u128,
    /// Its state.
    pub state: WithdrawalState,
    /// Whether section 4's state machine takes a new attempt now.
    pub may_prepare: bool,
    /// Its journaled attempts, by attempt rising.
    pub attempts: Vec<AttemptView>,
    /// Its completions, then its paid-twice records, each in journal order.
    pub outcomes: Vec<OutcomeView>,
    /// Its failures, in journal order.
    pub failures: Vec<FailureView>,
    /// Its `attempt_resolved` records, in journal order (plan 1zo).
    pub resolutions: Vec<ResolutionView>,
    /// In a mainnet journal, every `attempt_authorized` of it, prepared or not, by attempt
    /// rising; `None` in a test journal, which has none (record format 2, section 5, `watch`).
    pub authorizations: Option<Vec<AuthorizationView>>,
    /// A house operation's kind; `None` for a withdrawal, which keeps its shape.
    pub kind: Option<OperationKind>,
    /// Its failed executions in journal order when it has any; `None` otherwise.
    pub executions: Option<Vec<ExecutionView>>,
}

/// A journaled `attempt_authorized` of a withdrawal, as the custody service watches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizationView {
    /// The attempt, from 1.
    pub attempt: u64,
    /// What it does: `send`, `bump` or `cancel`.
    pub kind: String,
    /// The address it pays.
    pub destination: String,
    /// The amount it pays, as the record's decimal string.
    pub amount: String,
    /// The outpoints or the nonce it spends.
    pub inputs_or_nonce: fbx_journal::InputsOrNonce,
    /// The custody lease token it was journaled under.
    pub fence: u64,
    /// The record's position.
    pub position: Position,
    /// Whether it could still be mined (record format 2, section 4, "Authorization").
    pub live: bool,
    /// The record's journal time; `None` when the writer keeps no time for it.
    pub time: Option<UtcMicros>,
    /// Its high-water time: the newest journal record time while it was an open withdrawal's
    /// unprepared send or bump, its preparation's included (plan 1zs section 2.4); `None` when
    /// the writer keeps no time for it.
    pub time_high: Option<UtcMicros>,
}

/// A journaled attempt, as the custody service needs it to relock and re-broadcast (3a-2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptView {
    /// The attempt, from 1.
    pub attempt: u64,
    /// What it does.
    pub kind: AttemptKind,
    /// The signed transaction.
    pub tx: Vec<u8>,
    /// Its id.
    pub txid: [u8; 32],
    /// The network fee, in the rail's fee coin.
    pub network_fee: u128,
    /// Core's change output index.
    pub change: Option<u64>,
    /// When it can no longer be mined, if the network has such a time.
    pub expiry: Option<UtcMicros>,
    /// Whether a `withdrawal_sent` names it.
    pub sent: bool,
    /// Every broadcast's result and reason, in journal order.
    pub broadcasts: Vec<(BroadcastResult, Option<String>)>,
}

/// What a write of a keyed withdrawal record must do: nothing new (a repeat of the journaled
/// record), or write it under this account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Repeat(Position),
    New(AccountId),
}

/// What a cancel must write: nothing new (a repeat of the journaled cancel), or a cancel that
/// returns this hold of this asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cancel {
    Repeat(Position),
    New(Asset, u128),
}

/// Refuses a resolution of an operation that is not sending or in flight on its form's rails:
/// with receipt gas any Ethereum rail (plan 1zr check 8), else USDT/ethereum (spec 1m); a
/// Bitcoin withdrawal is resolved only while it is ambiguous (plan 1zo).
fn resolvable(w: &Withdrawal, gassed: bool) -> Result<(), WriterError> {
    if bitcoin_rail(&w.rail) {
        return Err(WriterError::refused(BITCOIN_NOT_AMBIGUOUS));
    }
    let on_rail = if gassed {
        ethereum_network(network(&w.rail))
    } else {
        w.rail == "USDT/ethereum"
    };
    if !on_rail || !matches!(w.state, State::Sending | State::InFlight) {
        return Err(WriterError::refused(if gassed {
            "resolution requires a sending or in-flight operation on an Ethereum rail"
        } else {
            "resolution requires a sending or in-flight USDT/ethereum withdrawal"
        }));
    }
    Ok(())
}

/// Whether a live outcome has a call's fields.
fn same(o: &Outcome, f: Landing) -> bool {
    (o.txid, o.block, o.network_fee) == (f.txid, f.block, f.network_fee)
}

fn outcome(f: Landing, occurrence: u64, position: Position) -> Outcome {
    Outcome {
        attempt: f.attempt,
        occurrence,
        txid: f.txid,
        block: f.block,
        network_fee: f.network_fee,
        position,
        ended: None,
    }
}

/// Checks that `f` names a prepared send or bump of `w` with its `txid` and prepared
/// `network_fee` (section 4, "Network fees").
fn prepared_final(w: &Withdrawal, f: Landing) -> Result<(), WriterError> {
    let a = w
        .attempts
        .get(&f.attempt)
        .filter(|a| matches!(a.kind, AttemptKind::Send | AttemptKind::Bump))
        .ok_or_else(|| WriterError::refused("no prepared send or bump of that attempt"))?;
    if a.txid != f.txid {
        return Err(WriterError::refused("a txid other than the attempt's"));
    }
    if a.network_fee != f.network_fee {
        return Err(WriterError::refused(
            "a network_fee other than the attempt's prepared one",
        ));
    }
    Ok(())
}

/// Checks a receipt's gas against the prepared attempt it names (plan 1zr section 4, check 6):
/// gas used at most the attempt's gas limit, the effective price at most its max fee per gas, and
/// their product, checked, the record's network fee, so at most the attempt's prepared bound.
fn receipt_within(a: &Attempt, gas: Gas, network_fee: u128) -> Result<(), WriterError> {
    let parsed = fbx_journal::ethereum_transaction_on_any_chain(&a.tx)
        .ok_or_else(|| WriterError::refused("invalid Ethereum transaction"))?;
    if num_bigint::BigUint::from(gas.used) > parsed.gas_limit {
        return Err(WriterError::refused(
            "gas used above the attempt's gas limit",
        ));
    }
    if num_bigint::BigUint::from(gas.price) > parsed.max_fee_per_gas {
        return Err(WriterError::refused(
            "an effective price above the attempt's max fee per gas",
        ));
    }
    if gas.used.checked_mul(gas.price) != Some(network_fee) {
        return Err(WriterError::refused(
            "network_fee is not gas used times effective price",
        ));
    }
    if network_fee > a.network_fee {
        return Err(WriterError::refused(
            "a network fee above the attempt's prepared bound",
        ));
    }
    Ok(())
}

/// Checks that `f` names a prepared send or bump of `w` with its `txid`, and that its receipt
/// gas is within the attempt's terms ([`receipt_within`]).
fn receipt_final(w: &Withdrawal, f: Landing, gas: Gas) -> Result<(), WriterError> {
    let a = w
        .attempts
        .get(&f.attempt)
        .filter(|a| matches!(a.kind, AttemptKind::Send | AttemptKind::Bump))
        .ok_or_else(|| WriterError::refused("no prepared send or bump of that attempt"))?;
    if a.txid != f.txid {
        return Err(WriterError::refused("a txid other than the attempt's"));
    }
    receipt_within(a, gas, f.network_fee)
}

fn zr_missing(zr: &fbx_journal::ZrEvent, name: &str) -> WriterError {
    WriterError::refused(format!("a {} without its {name}", zr.kind()))
}

fn zr_number(
    zr: &fbx_journal::ZrEvent,
    value: &serde_json::Value,
    name: &str,
) -> Result<u64, WriterError> {
    value
        .get(name)
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| zr_missing(zr, name))
}

fn zr_decimal(
    zr: &fbx_journal::ZrEvent,
    value: &serde_json::Value,
    name: &str,
) -> Result<u128, WriterError> {
    value
        .get(name)
        .and_then(serde_json::Value::as_str)
        .and_then(|text| text.parse::<u128>().ok())
        .ok_or_else(|| zr_missing(zr, name))
}

fn zr_hash(
    zr: &fbx_journal::ZrEvent,
    value: &serde_json::Value,
    name: &str,
) -> Result<[u8; 32], WriterError> {
    hash_of(
        value
            .get(name)
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| zr_missing(zr, name))?,
    )
}

fn zr_block(zr: &fbx_journal::ZrEvent, value: &serde_json::Value) -> Result<Block, WriterError> {
    let block = value.get("block").ok_or_else(|| zr_missing(zr, "block"))?;
    Ok(Block {
        hash: zr_hash(zr, block, "hash")?,
        height: zr_number(zr, block, "height")?,
    })
}

/// A record's `gas`: `None` when it is null.
fn zr_gas(
    zr: &fbx_journal::ZrEvent,
    value: &serde_json::Value,
) -> Result<Option<Gas>, WriterError> {
    match value.get("gas") {
        Some(serde_json::Value::Null) => Ok(None),
        Some(gas) => Ok(Some(Gas {
            used: zr_decimal(zr, gas, "used")?,
            price: zr_decimal(zr, gas, "effective_price")?,
        })),
        None => Err(zr_missing(zr, "gas")),
    }
}

/// Reads a plan 1zr `withdrawal_completed` or `attempt_execution_failed`.
pub(crate) fn receipt_of(zr: &fbx_journal::ZrEvent) -> Result<Receipt, WriterError> {
    let body = zr.body();
    Ok(Receipt {
        id: zr_number(zr, body, "id")?,
        occurrence: zr_number(zr, body, "occurrence")?,
        landing: Landing {
            attempt: zr_number(zr, body, "attempt")?,
            txid: zr_hash(zr, body, "txid")?,
            block: zr_block(zr, body)?,
            network_fee: zr_decimal(zr, body, "network_fee")?,
        },
        gas: zr_gas(zr, body)?,
    })
}

/// The plan 1zr `withdrawal_completed` of `landing` at `occurrence`, with `gas`, null when `None`
/// (plan 1zr section 4): what a reopening writes for a second payment it completes in place.
pub(crate) fn zr_completion(
    id: u64,
    occurrence: u64,
    landing: Landing,
    gas: Option<Gas>,
) -> Result<CustodyEvent, WriterError> {
    let body = serde_json::json!({
        "attempt": landing.attempt,
        "block": {"hash": hex(&landing.block.hash), "height": landing.block.height},
        "gas": gas.map(|g| serde_json::json!({
            "effective_price": g.price.to_string(),
            "used": g.used.to_string(),
        })),
        "id": id,
        "network_fee": landing.network_fee.to_string(),
        "occurrence": occurrence,
        "txid": hex(&landing.txid),
    });
    CustodyEvent::pilot_rules("withdrawal_completed", &body).map_err(WriterError::refused)
}

/// The plan 1zr `withdrawal_paid_twice` of `landing` for `amount` at `occurrence`, with `gas`,
/// null when `None` (plan 1zr section 4).
pub(crate) fn zr_paid_twice(
    id: u64,
    occurrence: u64,
    landing: Landing,
    amount: u128,
    gas: Option<Gas>,
) -> Result<CustodyEvent, WriterError> {
    let mut body = zr_completion(id, occurrence, landing, gas)?
        .body_value()
        .map_err(WriterError::refused)?;
    body["amount"] = amount.to_string().into();
    CustodyEvent::pilot_rules("withdrawal_paid_twice", &body).map_err(WriterError::refused)
}

/// The plan 1zr `attempt_execution_failed` of `landing` at `occurrence` with its receipt `gas`
/// (plan 1zr section 4, "New kinds").
pub(crate) fn zr_execution(
    id: u64,
    occurrence: u64,
    landing: Landing,
    gas: Gas,
) -> Result<CustodyEvent, WriterError> {
    let body = zr_completion(id, occurrence, landing, Some(gas))?
        .body_value()
        .map_err(WriterError::refused)?;
    CustodyEvent::pilot_rules("attempt_execution_failed", &body).map_err(WriterError::refused)
}

/// The plan 1zr `withdrawal_failed` of operation `id` at `occurrence` with `proof`, whose
/// spenders carry their `gas`, and `network_fee` (plan 1zr section 4, "Changed kinds").
pub(crate) fn zr_failure(
    id: u64,
    occurrence: u64,
    proof: &serde_json::Value,
    network_fee: u128,
) -> Result<CustodyEvent, WriterError> {
    let body = serde_json::json!({
        "id": id,
        "network_fee": network_fee.to_string(),
        "occurrence": occurrence,
        "proof": proof,
    });
    CustodyEvent::pilot_rules("withdrawal_failed", &body).map_err(WriterError::refused)
}

/// Reads a plan 1zr `withdrawal_failed`: a spender `txid` named under several attempts carries
/// the same block and gas each time, and counts once.
pub(crate) fn gas_failure_of(zr: &fbx_journal::ZrEvent) -> Result<GasFailure, WriterError> {
    let body = zr.body();
    let mut seen: BTreeMap<[u8; 32], (Block, Option<Gas>)> = BTreeMap::new();
    let mut proof = Vec::new();
    for entry in body
        .get("proof")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| zr_missing(zr, "proof"))?
    {
        let mut spenders = Vec::new();
        for spender in entry
            .get("spenders")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| zr_missing(zr, "spenders"))?
        {
            let txid = zr_hash(zr, spender, "txid")?;
            let block = zr_block(zr, spender)?;
            let gas = zr_gas(zr, spender)?;
            if seen
                .insert(txid, (block, gas))
                .is_some_and(|before| before != (block, gas))
            {
                return Err(WriterError::refused(SPENDER_GAS));
            }
            spenders.push(fbx_journal::Spender { block, txid });
        }
        proof.push(ProofAttempt {
            attempt: zr_number(zr, entry, "attempt")?,
            spenders,
        });
    }
    Ok(GasFailure {
        id: zr_number(zr, body, "id")?,
        occurrence: zr_number(zr, body, "occurrence")?,
        network_fee: zr_decimal(zr, body, "network_fee")?,
        proof,
        gas: seen
            .into_iter()
            .map(|(txid, (_, gas))| (txid, gas))
            .collect(),
    })
}

/// The coin a rail pays its network fees in: the network's own.
pub(crate) fn fee_coin(rail: &str) -> Result<Asset, WriterError> {
    match fbx_journal::network_family(network(rail)) {
        Some(fbx_journal::NetworkFamily::Bitcoin(_)) => Ok(Asset::Btc),
        Some(fbx_journal::NetworkFamily::Ethereum { .. }) => Ok(Asset::Eth),
        None if network(rail).split('-').next() == Some("tron") => Ok(Asset::Trx),
        None => Err(WriterError::refused("a rail of no known network")),
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        write!(text, "{byte:02x}").expect("writing to a string succeeds");
        text
    })
}

fn bytes_of_hex(text: &str) -> Result<Vec<u8>, WriterError> {
    text.as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let chunk =
                std::str::from_utf8(pair).map_err(|_error| WriterError::refused("invalid hex"))?;
            u8::from_str_radix(chunk, 16).map_err(|_error| WriterError::refused("invalid hex"))
        })
        .collect()
}

/// Why the writer refuses a plan 1zr record before the slice that books it.
pub(crate) const ZR_LATER: &str = "a plan 1zr record waits for that plan's later slices";

/// The refusal of a pilot-rules `deposit_address` that is not signed by both operators.
pub(crate) const SEAT_SIGNED: &str =
    "a pilot-rules deposit address carries both operators' signatures";

/// The base preparation and fence of a mainnet `withdrawal_prepared` event.
fn mainnet_preparation(event: &CustodyEvent) -> Result<(&CustodyEvent, u64), WriterError> {
    let CustodyEvent::Pilot(pilot) = event else {
        return Err(WriterError::refused("mainnet preparation requires a fence"));
    };
    let fbx_journal::PilotEvent::Prepared { base, fence } = pilot.as_ref() else {
        return Err(WriterError::refused("not a preparation"));
    };
    Ok((base.as_ref(), *fence))
}

/// The chain id of an Ethereum network (plan 1zr section 3).
fn chain_id(network: &str) -> Option<u64> {
    match fbx_journal::network_family(network) {
        Some(fbx_journal::NetworkFamily::Ethereum { chain_id }) => Some(chain_id),
        Some(fbx_journal::NetworkFamily::Bitcoin(_)) | None => None,
    }
}

/// Whether a network is in the Ethereum family (plan 1zs slice 15 part 2b, rule 1).
fn ethereum_network(network: &str) -> bool {
    fbx_journal::is_ethereum_network(network)
}

/// Whether a rail's network is in the Bitcoin family (plan 1zs slice 15 part 2b, rule 1).
fn bitcoin_rail(rail: &str) -> bool {
    fbx_journal::bitcoin_network(network(rail)).is_some()
}

/// The plan 1zr record a custody event carries, if it carries one.
pub(crate) fn zr_of(event: &CustodyEvent) -> Option<&fbx_journal::ZrEvent> {
    let CustodyEvent::Pilot(pilot) = event else {
        return None;
    };
    let fbx_journal::PilotEvent::Zr(zr) = pilot.as_ref() else {
        return None;
    };
    Some(zr)
}

/// The rail, address and index of a plan 1zr `deposit_address` or `house_address`.
pub(crate) fn zr_address(
    zr: &fbx_journal::ZrEvent,
) -> Result<(String, String, Option<u64>), WriterError> {
    let body = zr.body();
    let text = |name: &str| {
        body.get(name)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| WriterError::refused(format!("a {} without its {name}", zr.kind())))
    };
    let index = match body.get("index") {
        Some(serde_json::Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .ok_or_else(|| WriterError::refused("an index that is not an integer"))?,
        ),
        None => return Err(WriterError::refused("a plan 1zr address without its index")),
    };
    Ok((text("rail")?, text("address")?, index))
}

/// Whether two authorizations spend one outpoint or nonce.
/// A resolution's block hash from its 64 hex characters.
fn hash_of(text: &str) -> Result<[u8; 32], WriterError> {
    let mut hash = [0; 32];
    if text.len() != 64 {
        return Err(WriterError::refused("invalid resolution block"));
    }
    for (byte, chunk) in hash.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
        let chunk = std::str::from_utf8(chunk)
            .map_err(|_error| WriterError::refused("invalid resolution block"))?;
        *byte = u8::from_str_radix(chunk, 16)
            .map_err(|_error| WriterError::refused("invalid resolution block"))?;
    }
    Ok(hash)
}

/// Ends an `ambiguous` withdrawal's live failure at `position`: a completion, a resolution or a
/// failure that relates took its place (plan 1zo).
fn end_ambiguity(w: &mut Withdrawal, position: Position) {
    if w.state == State::Ambiguous {
        for f in w.failures.iter_mut().filter(|f| f.ended.is_none()) {
            f.ended = Some(position);
        }
    }
}

fn resources_overlap(a: &fbx_journal::InputsOrNonce, b: &fbx_journal::InputsOrNonce) -> bool {
    use fbx_journal::InputsOrNonce;
    match (a, b) {
        (InputsOrNonce::Outpoints(a), InputsOrNonce::Outpoints(b)) => {
            a.iter().any(|x| b.contains(x))
        }
        (InputsOrNonce::Nonce(a), InputsOrNonce::Nonce(b)) => a == b,
        _ => false,
    }
}

/// Whether section 4's state machine takes an authorization of `kind` as `attempt` of `w`: from
/// `ambiguous` only a cancel, which moves nothing (plan 1zzc).
fn may_authorize(w: &Withdrawal, kind: &str, attempt: u64) -> bool {
    match w.state {
        State::Requested => (kind == "send" && attempt == 1) || (kind == "cancel" && attempt > 1),
        State::InFlight => true,
        State::Sending => kind == "cancel" || may_prepare(w),
        State::Ambiguous => kind == "cancel",
        State::Cancelled(_) | State::Completed | State::Failed => false,
    }
}

/// Whether section 4's state machine takes a new attempt of `w` now.
fn may_prepare(w: &Withdrawal) -> bool {
    match w.state {
        State::Requested | State::InFlight => true,
        State::Sending => w
            .attempts
            .values()
            .next_back()
            .and_then(|a| a.broadcasts.last())
            .is_some_and(|(result, _)| *result == BroadcastResult::Refused),
        State::Cancelled(_) | State::Completed | State::Failed | State::Ambiguous => false,
    }
}

fn view(id: u64, w: &Withdrawal, mainnet: bool) -> WithdrawalView {
    WithdrawalView {
        id,
        account: w.account,
        client_id: w.client_id,
        rail: w.rail.clone(),
        to: w.to.clone(),
        amount: w.amount,
        fee: w.held.saturating_sub(w.amount),
        state: match w.state {
            State::Requested => WithdrawalState::Requested,
            State::Cancelled(_) => WithdrawalState::Cancelled,
            State::Sending => WithdrawalState::Sending,
            State::InFlight => WithdrawalState::InFlight,
            State::Completed => WithdrawalState::Completed,
            State::Failed => WithdrawalState::Failed,
            State::Ambiguous => WithdrawalState::Ambiguous,
        },
        may_prepare: may_prepare(w),
        attempts: w
            .attempts
            .iter()
            .map(|(n, a)| AttemptView {
                attempt: *n,
                kind: a.kind,
                tx: a.tx.clone(),
                txid: a.txid,
                network_fee: a.network_fee,
                change: a.change,
                expiry: a.expiry,
                sent: a.sent.is_some(),
                broadcasts: a.broadcasts.clone(),
            })
            .collect(),
        outcomes: w
            .completions
            .iter()
            .map(|o| (false, o))
            .chain(w.paid_twice.iter().map(|o| (true, o)))
            .map(|(paid_twice, o)| OutcomeView {
                paid_twice,
                attempt: o.attempt,
                occurrence: o.occurrence,
                txid: o.txid,
                block: o.block,
                network_fee: o.network_fee,
                live: o.ended.is_none(),
                gas: None,
            })
            .collect(),
        failures: w
            .failures
            .iter()
            .map(|f| FailureView {
                occurrence: f.occurrence,
                proof: f.proof.clone(),
                network_fee: f.network_fee,
                live: f.ended.is_none(),
                spender_gas: None,
            })
            .collect(),
        resolutions: w
            .resolutions
            .iter()
            .map(|r| ResolutionView {
                attempt: r.attempt,
                occurrence: r.occurrence,
                paid: r.paid,
                position: r.position,
                live: r.ended.is_none(),
            })
            .collect(),
        authorizations: mainnet.then(|| {
            w.authorized
                .iter()
                .map(|(n, a)| AuthorizationView {
                    attempt: *n,
                    kind: a.kind.clone(),
                    destination: a.destination.clone(),
                    amount: a.amount.clone(),
                    inputs_or_nonce: a.input.clone(),
                    fence: a.fence,
                    position: a.position,
                    live: live_authorization(w, *n),
                    time: None,
                    time_high: None,
                })
                .collect()
        }),
        kind: None,
        executions: None,
    }
}

/// A day's sum as of `day`: the sum kept if it is that day's, else 0.
fn same_day(kept: Option<(u64, u128)>, day: u64) -> u128 {
    kept.filter(|(d, _)| *d == day).map_or(0, |(_, sum)| sum)
}

/// An asset's slot in a limits map, in the order [`Limits::deposit_days`] keeps them.
const fn asset_slot(asset: Asset) -> usize {
    match asset {
        Asset::Btc => 0,
        Asset::Eth => 1,
        Asset::Trx => 2,
        Asset::Usdt => 3,
    }
}

/// The UTC day of a record's time: the day a withdrawal request counts toward, and the day a
/// faucet claim is for.
#[must_use]
pub const fn utc_day(time: UtcMicros) -> u64 {
    time.get() / 86_400_000_000
}

/// Who an address on a network belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    User(AccountId),
    House,
}

/// Where a transfer's money went (record format 2, section 4, "Deposits").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// To the account its address is bound to, in the rail's asset.
    Credited(AccountId, Asset),
    /// To the asset's suspense, for the reason given.
    Suspense(SuspenseReason, Asset),
    /// To the asset's house.
    House(Asset),
    /// A token that is none of ours: no money moves.
    Foreign,
    /// One of our assets the ledgers do not take (section 3, "Quarantine"): no money moves.
    Quarantined(QuarantineReason, Asset),
}

/// A transfer's journaled disposition.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Disposition {
    rail: String,
    kind: Kind,
    occurrence: u64,
    block: Block,
    position: Position,
    live: bool,
    credited_to: Option<AccountId>,
    origin: Option<Vec<Option<String>>>,
    inventory_origin: Option<bool>,
}

/// A new disposition and what its record carries about the transfer's origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NewDisposition {
    pub(crate) kind: Kind,
    pub(crate) occurrence: u64,
    pub(crate) origin: Option<Vec<Option<String>>>,
    pub(crate) inventory_origin: Option<bool>,
}

/// What `credit` must write for a transfer: nothing new (a repeat of a live disposition in the
/// same block), or a disposition of this kind and occurrence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Classified {
    Repeat(Position),
    New(NewDisposition),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedOrigin {
    origin: Option<Vec<Option<String>>>,
    inventory: Option<bool>,
}

fn network(rail: &str) -> &str {
    rail.split_once('/').map_or("", |(_, n)| n)
}

fn origin_address(address: &str) -> bool {
    (20..=128).contains(&address.len()) && address.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn check_origin(rail: &str, origin: &[Option<String>]) -> Result<(), WriterError> {
    if origin.is_empty() {
        return Err(WriterError::refused("a deposit origin that names no input"));
    }
    if origin.iter().skip(1).any(Option::is_none) {
        return Err(WriterError::refused(
            "a deposit origin's null is its first input only",
        ));
    }
    let mut last: Option<&str> = None;
    for address in origin.iter().flatten() {
        if !origin_address(address) {
            return Err(WriterError::refused(
                "a deposit origin address that is not an address",
            ));
        }
        if last.is_some_and(|last| last >= address.as_str()) {
            return Err(WriterError::refused(
                "a deposit origin's addresses are sorted and unique",
            ));
        }
        last = Some(address);
    }
    if ethereum_network(network(rail)) && !(origin.len() == 1 && origin[0].is_some()) {
        return Err(WriterError::refused(
            "an Ethereum deposit's origin is its one Transfer log's from, an address, never null",
        ));
    }
    Ok(())
}

/// The asset a rail carries.
pub(crate) fn rail_asset(rail: &str) -> Option<Asset> {
    match rail.split_once('/').map_or("", |(a, _)| a) {
        "BTC" => Some(Asset::Btc),
        "ETH" => Some(Asset::Eth),
        "TRX" => Some(Asset::Trx),
        "USDT" => Some(Asset::Usdt),
        _ => None,
    }
}

fn add(a: i128, b: i128) -> Result<i128, WriterError> {
    a.checked_add(b)
        .ok_or_else(|| WriterError::unexpected("an amount out of range"))
}

fn signed(n: u128) -> Result<i128, WriterError> {
    i128::try_from(n).map_err(WriterError::unexpected)
}

/// What record format 1 hands record format 2 on the engine as it stands (sections 3 and 4): B per
/// asset, the users' available and reserved plus the fee account, and F, the fee account.
pub(crate) fn opening(engine: &Engine) -> Result<Opening, WriterError> {
    let state = engine.state();
    let mut btc: u128 = 0;
    let mut usdt: u128 = 0;
    let past = || WriterError::refused("format 1 holds more than an amount carries");
    for account in state.accounts.values() {
        let f = account.funds;
        btc = btc
            .checked_add(f.btc_available)
            .and_then(|n| n.checked_add(f.btc_reserved))
            .ok_or_else(past)?;
        usdt = usdt
            .checked_add(f.usdt_available)
            .and_then(|n| n.checked_add(f.usdt_reserved))
            .ok_or_else(past)?;
    }
    let fees = state.fee_account;
    Ok(Opening {
        baseline: PerAsset {
            btc,
            usdt: usdt.checked_add(fees).ok_or_else(past)?,
            ..PerAsset::default()
        },
        fees: PerAsset {
            usdt: fees,
            ..PerAsset::default()
        },
    })
}

/// Whether owner-wallet evidence has its rail's form: on Bitcoin a BIP-322 simple signature,
/// canonical base64 of one consensus-encoded witness stack (plan 1zs slice 15 part 2b, L3); on
/// Ethereum an EIP-191 signature, 0x and 130 lower-case hex digits.
fn inventory_proof(rail: &str, evidence: &str) -> bool {
    if bitcoin_rail(rail) {
        if !(4..=1024).contains(&evidence.len()) {
            return false;
        }
        let codec = base64::engine::general_purpose::STANDARD;
        return base64::Engine::decode(&codec, evidence).is_ok_and(|bytes| {
            base64::Engine::encode(&codec, &bytes) == evidence
                && fbx_journal::is_witness_stack(&bytes)
        });
    }
    ethereum_network(network(rail))
        && evidence.len() == 132
        && evidence.starts_with("0x")
        && evidence
            .bytes()
            .skip(2)
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn check_pilot_caps(limits: &Limits, exact: bool) -> Result<(), WriterError> {
    let Some(days) = limits.deposit_days() else {
        return Err(WriterError::refused(
            "a pilot-rules journal's limits carry deposit_day (plan 1zs section 3.2)",
        ));
    };
    let slot = |asset| match asset {
        Asset::Btc => 0,
        Asset::Eth => 1,
        Asset::Trx => 2,
        Asset::Usdt => 3,
    };
    for (asset, launch, maximum) in [
        (
            Asset::Btc,
            [180_000, 1_800_000, 1_800_000, 90_000],
            [270_000, 2_700_000, 2_700_000, 450_000],
        ),
        (
            Asset::Usdt,
            [100_000_000, 1_000_000_000, 1_000_000_000, 50_000_000],
            [100_000_000, 1_000_000_000, 1_000_000_000, 250_000_000],
        ),
    ] {
        let limits = limits.get(asset);
        let caps = [
            days[slot(asset)],
            limits.day,
            limits.exchange_day,
            limits.net,
        ];
        for (i, cap) in caps.iter().enumerate() {
            if cap.is_none_or(|value| value > maximum[i] || (exact && value != launch[i])) {
                return Err(WriterError::refused(
                    "mainnet pilot caps are missing or outside their allowed bounds",
                ));
            }
        }
    }
    Ok(())
}

/// Holds a pilot-rules journal, mainnet or rehearsal, to its launch caps (plan 1zr section 3,
/// plan 1zs slice 15 part 2b row 9): the Money v0 profile to its caps, every other to plan 1zs's
/// exact launch values.
pub(crate) fn check_pilot_launch(terms: &Custody, launch: bool) -> Result<(), WriterError> {
    if terms.is_pilot_rules() {
        if !launch {
            return Err(WriterError::refused(
                "a mainnet journal cannot upgrade from format 1",
            ));
        }
        if !terms.is_money_v0() {
            check_pilot_caps(terms.limits(), true)?;
        }
    }
    Ok(())
}

/// Holds a pilot-rules journal's `limits_changed` to its caps: the Money v0 profile to its two
/// caps, its rails' minimums and the limits in force, every other to plan 1zs's pilot bounds.
pub(super) fn check_pilot_limits_change(
    terms: &Custody,
    current: &Limits,
    limits: &Limits,
) -> Result<(), WriterError> {
    if terms.is_money_v0() {
        fbx_journal::check_money_v0_limits(limits).map_err(WriterError::refused)?;
        fbx_journal::check_money_v0_floor(terms.rails(), limits).map_err(WriterError::refused)?;
        fbx_journal::check_money_v0_lowering(current, limits).map_err(WriterError::refused)
    } else {
        check_pilot_caps(limits, false)
    }
}

impl Ledgers {
    /// Whether every pilot rule holds: a mainnet journal or a rehearsal journal (plan 1zr
    /// section 2).
    pub(crate) fn is_pilot_rules(&self) -> bool {
        self.terms.is_pilot_rules()
    }

    /// Whether an address is canonical on its rail, the journal's token contracts refused
    /// (plan 1zs slice 15 part 2b, rule 5).
    fn canonical_address(&self, rail: &str, address: &str) -> bool {
        let tokens: Vec<&str> = self
            .terms
            .rails()
            .iter()
            .filter_map(|r| r.token.as_deref())
            .collect();
        fbx_journal::canonical_address_with_tokens(rail, address, &tokens)
    }

    pub(crate) fn set_pilot_launch_hash(&mut self, hash: RecordHash) {
        if self.is_pilot_rules() {
            self.key_state.pilot_launch_hash = Some(hash);
        }
    }

    pub(crate) fn pilot_hash(&self) -> Result<RecordHash, WriterError> {
        if !self.is_pilot_rules() {
            return Err(WriterError::refused(
                "pilot records require a mainnet journal",
            ));
        }
        self.key_state
            .pilot_launch_hash
            .ok_or_else(|| WriterError::refused("mainnet launch hash is unavailable"))
    }

    /// Whether `rail` carries `flag`.
    pub(crate) fn flagged(&self, rail: &str, flag: RailFlag) -> bool {
        self.key_state
            .flags
            .get(rail)
            .is_some_and(|f| f.contains(&flag))
    }

    fn set_flag(&mut self, rail: &str, flag: RailFlag, on: bool) {
        let flags = self.key_state.flags.entry(rail.to_owned()).or_default();
        if on {
            flags.insert(flag);
        } else {
            flags.remove(&flag);
        }
    }

    /// Refuses an action by an account a mainnet journal has not enrolled (spec 1m section 1).
    pub(crate) fn require_enrolled(&self, account: AccountId) -> Result<(), WriterError> {
        if self.is_pilot_rules() && !self.key_state.enrolled.contains_key(&account) {
            return Err(WriterError::refused_as(
                Reason::NotEnrolled,
                "a mainnet action by an account that is not enrolled",
            ));
        }
        Ok(())
    }

    /// Checks a `deposit_credited` of `account` on `rail` (spec 1m section 5): the account is
    /// enrolled; a paused or closing rail refuses the credit, and a funding stop leaves it taken.
    pub(crate) fn credit_gate(&self, account: AccountId, rail: &str) -> Result<(), WriterError> {
        self.require_enrolled(account)?;
        if self.flagged(rail, RailFlag::Paused) {
            return Err(WriterError::refused("a deposit credited on a paused rail"));
        }
        if self.flagged(rail, RailFlag::Closing) {
            return Err(WriterError::refused("a deposit credited on a closing rail"));
        }
        Ok(())
    }

    /// Checks a `suspense_credited` of an entry on `rail` to `account` (spec 1m section 5): the
    /// account is enrolled; a paused rail refuses every entry, and a closing rail refuses a
    /// `rail_stopped` one.
    pub(crate) fn suspense_credit_gate(
        &self,
        account: AccountId,
        rail: &str,
        reason: SuspenseReason,
    ) -> Result<(), WriterError> {
        self.require_enrolled(account)?;
        let paused = self.flagged(rail, RailFlag::Paused);
        if paused {
            return Err(WriterError::refused("a suspense credited on a paused rail"));
        }
        if reason == SuspenseReason::RailStopped && self.flagged(rail, RailFlag::Closing) {
            return Err(WriterError::refused(
                "a rail_stopped entry credited out only on a rail neither paused nor closing",
            ));
        }
        Ok(())
    }

    /// Checks an order by `account` before the engine sees it (spec 1m sections 1 and 9; plan
    /// 1zn part 2): the account is enrolled, then no rail is closing.
    pub(crate) fn order_accepted_check(&self, account: AccountId) -> Result<(), WriterError> {
        self.require_enrolled(account)?;
        if self
            .key_state
            .flags
            .values()
            .any(|f| f.contains(&RailFlag::Closing))
        {
            return Err(WriterError::refused_as(
                Reason::Closing,
                "an order accepted while a rail is closing",
            ));
        }
        Ok(())
    }

    /// Checks the rail conditions of a `suspense_credited` of the disposition (spec 1m section
    /// 5); the enrolment of the crediting account is checked too. In a pilot-rules journal an
    /// entry that arrived at a seat's deposit address goes only to that seat (spec 1m section 2;
    /// plan 1zt, issue #334): bindings are never replaced, so the address names its seat.
    pub(crate) fn credit_out_gate(
        &self,
        identity: &Identity,
        occurrence: u64,
        account: AccountId,
    ) -> Result<(), WriterError> {
        self.require_enrolled(account)?;
        let Some(disposition) = self.dispositions.get(identity) else {
            return Ok(());
        };
        if disposition.occurrence != occurrence {
            return Ok(());
        }
        let Kind::Suspense(reason, _) = disposition.kind else {
            return Ok(());
        };
        if self.is_pilot_rules()
            && reason != SuspenseReason::UnassignedAddress
            && self.address_account(network(&disposition.rail), &identity.to) != Some(account)
        {
            return Err(WriterError::refused(
                "a suspense entry with a bound seat is credited only to that seat",
            ));
        }
        self.suspense_credit_gate(account, &disposition.rail, reason)
    }

    fn verify_signed(
        &self,
        event: &CustodyEvent,
        generation: Generation,
    ) -> Result<(), WriterError> {
        if self.is_pilot_rules() {
            event
                .verify_mainnet_operators(self.terms.operators(), self.pilot_hash()?, generation)
                .map_err(WriterError::refused)
        } else {
            event
                .verify_operators(self.terms.operators())
                .map_err(WriterError::refused)
        }
    }

    pub(crate) fn consume_pilot_signature(
        &mut self,
        event: &CustodyEvent,
        hash: RecordHash,
        generation: Generation,
    ) -> Result<(), WriterError> {
        if !self.is_pilot_rules() {
            return Err(WriterError::refused(
                "pilot records require a mainnet journal",
            ));
        }
        event
            .verify_mainnet_operators(self.terms.operators(), hash, generation)
            .map_err(WriterError::refused)?;
        self.consume_nonce(event)
    }

    /// Checks both operators' signatures on a pilot-rules `deposit_address` of `account`, bound
    /// to the account (plan 1zr section 4), and consumes its nonce from the signed kinds' set.
    pub(crate) fn consume_seat_signature(
        &mut self,
        event: &CustodyEvent,
        hash: RecordHash,
        generation: Generation,
        account: AccountId,
    ) -> Result<(), WriterError> {
        if !self.is_pilot_rules() {
            return Err(WriterError::refused(
                "pilot records require a mainnet journal",
            ));
        }
        event
            .verify_seat_operators(self.terms.operators(), hash, generation, account)
            .map_err(WriterError::refused)?;
        self.consume_nonce(event)
    }

    /// The active stop of `switch`, if it is on.
    pub(crate) fn switch_stop(&self, switch: KillSwitch) -> Option<Position> {
        self.key_state.switches.get(&switch).copied()
    }

    /// Books a kill switch record at `at` (plan 1zt section 5.1, decisions 3 to 7): its scope,
    /// signer and signature first; a stop of a switch already on answers its active stop and
    /// changes nothing; otherwise the transition and its nonce domain, both checked before
    /// anything changes.
    pub(crate) fn kill_switch(
        &mut self,
        event: &CustodyEvent,
        at: Position,
        time: UtcMicros,
    ) -> Result<Switched, WriterError> {
        if !self.is_pilot_rules() {
            return Err(WriterError::refused(SWITCH_IN_TEST));
        }
        let record = event
            .kill_switch()
            .ok_or_else(|| WriterError::refused("not a kill switch record"))?
            .map_err(WriterError::refused)?;
        event
            .verify_mainnet_operators(self.terms.operators(), self.pilot_hash()?, at.generation())
            .map_err(WriterError::refused)?;
        let active = self.switch_stop(record.switch);
        if record.on {
            if let Some(stop) = active {
                return Ok(Switched::Already(stop));
            }
            if self.key_state.stop_nonces.contains(&record.nonce) {
                return Err(WriterError::refused(
                    "a stop's nonce is new to the stop domain, which the three switches' stops share",
                ));
            }
        } else {
            if active.is_none() || active != record.stop {
                return Err(WriterError::refused(
                    "a resume names its own switch's active stop",
                ));
            }
            if self.key_state.resume_nonces.contains(&record.nonce) {
                return Err(WriterError::refused(
                    "a resume's nonce is new to the resume domain, which the three switches' resumes share",
                ));
            }
        }
        self.inventory_tick(time);
        let state = &mut *self.key_state;
        if record.on {
            state.stop_nonces.insert(record.nonce);
            state.switches.insert(record.switch, at);
        } else {
            state.resume_nonces.insert(record.nonce);
            state.switches.remove(&record.switch);
        }
        Ok(Switched::Written(at))
    }

    fn consume_nonce(&mut self, event: &CustodyEvent) -> Result<(), WriterError> {
        let nonce = event.mainnet_nonce().map_err(WriterError::refused)?;
        if !self.nonces.insert(nonce) {
            return Err(WriterError::refused(
                "a nonce already used by a signed kind",
            ));
        }
        Ok(())
    }
    pub(crate) fn inventory_tick(&mut self, time: UtcMicros) {
        if !self.is_pilot_rules() {
            return;
        }
        self.key_state.last_record_time = Some(time);
        self.key_state.clock_high = Some(self.key_state.clock_high.map_or(time, |h| h.max(time)));
        let KeyState {
            wallets,
            wallet_high,
            ..
        } = &mut *self.key_state;
        for (key, wallet) in wallets.iter_mut() {
            if matches!(wallet.state, WalletStatus::Pending | WalletStatus::Active) {
                let high = wallet_high.entry(key.clone()).or_insert(wallet.added);
                *high = (*high).max(time);
            }
            if wallet.state == WalletStatus::Pending && wallet.active_at <= time {
                wallet.state = WalletStatus::Active;
            }
        }
        for (id, w) in &self.withdrawals {
            if !w.is_open() {
                continue;
            }
            for (n, a) in &w.authorized {
                if (a.kind == "send" || a.kind == "bump")
                    && !w.attempts.contains_key(n)
                    && let Some((_, high)) = self.auth_times.get_mut(&(*id, *n))
                {
                    *high = (*high).max(time);
                }
            }
        }
    }

    /// An owner wallet's high-water time: the latest record time from its newest add or
    /// confirmation while it was pending or active (plan 1zs section 4, slice 15 part 1).
    fn wallet_high(&self, rail: &str, address: &str, w: &InventoryWallet) -> UtcMicros {
        self.key_state
            .wallet_high
            .get(&(rail.to_owned(), address.to_owned()))
            .copied()
            .unwrap_or(w.added)
    }

    pub(crate) fn active_wallet(&self, rail: &str, address: &str, time: UtcMicros) -> bool {
        self.key_state
            .wallets
            .get(&(rail.to_owned(), address.to_owned()))
            .is_some_and(|w| {
                w.state == WalletStatus::Active
                    || (w.state == WalletStatus::Pending && w.active_at <= time)
            })
    }

    fn inventory_conflict(&self, rail: &str, address: &str) -> bool {
        self.key_state.wallets.iter().any(|((r, a), w)| {
            network(r) == network(rail) && a == address && w.state != WalletStatus::Removed
        })
    }

    pub(crate) fn inventory_recovery(&mut self, cut: UtcMicros, generation: Generation) {
        for wallet in self.key_state.wallets.values_mut() {
            if wallet.state != WalletStatus::Removed
                && cut
                    .get()
                    .checked_sub(wallet.added.get())
                    .is_none_or(|elapsed| elapsed <= INVENTORY_DELAY)
            {
                wallet.state = WalletStatus::Suspended;
                wallet.recovery = Some(generation);
            }
        }
        if self.is_pilot_rules() {
            let rails: Vec<String> = self
                .terms
                .rails()
                .iter()
                .map(|rail| rail.id.clone())
                .collect();
            for rail in rails {
                self.set_flag(&rail, RailFlag::Paused, true);
            }
        }
    }

    fn pause_cause(&mut self, rail: &str, cause: &str, at: Position) {
        self.key_state
            .pauses
            .entry(rail.to_owned())
            .or_default()
            .push((cause.to_owned(), at));
    }

    /// Notes a `region_loss_recovery` at `at` as a cause of every mainnet rail's pause, which
    /// [`Self::inventory_recovery`] sets.
    pub(crate) fn region_loss_paused(&mut self, at: Position) {
        if self.is_pilot_rules() {
            let rails: Vec<String> = self
                .terms
                .rails()
                .iter()
                .map(|rail| rail.id.clone())
                .collect();
            for rail in rails {
                self.pause_cause(&rail, "region_loss", at);
            }
        }
    }

    /// The record of `cause` while it is live in the rail's current pause.
    pub(crate) fn live_pause(&self, rail: &str, cause: &str) -> Option<Position> {
        self.key_state
            .pauses
            .get(rail)?
            .iter()
            .find(|(live, _)| live == cause)
            .map(|(_, at)| *at)
    }

    /// The rail's flags, the causes of its pause, its first house address and its owner
    /// inventory (spec 1o section 3, `rail_state`).
    pub(crate) fn rail_state(&self, rail: &str) -> RailState {
        let house = self
            .houses
            .iter()
            .filter(|((r, _), _)| r == rail)
            .min_by_key(|(_, at)| at.seq())
            .map(|((_, address), at)| (address.clone(), *at));
        let wallets = self
            .key_state
            .wallets
            .iter()
            .filter(|((r, _), _)| r == rail)
            .map(|((_, address), w)| (address.clone(), state4::wallet_text(w.state)))
            .collect();
        RailState {
            paused: self.key_state.pauses.get(rail).cloned().unwrap_or_default(),
            closing: self.flagged(rail, RailFlag::Closing),
            funding_stop: self.flagged(rail, RailFlag::FundingStop),
            house,
            wallets,
        }
    }

    pub(crate) fn recover_inventory(&mut self, generation: Generation) -> Result<(), WriterError> {
        if self.is_pilot_rules() {
            let cut = self
                .key_state
                .last_record_time
                .ok_or_else(|| WriterError::refused("recovery parent time unavailable"))?;
            self.inventory_recovery(cut, generation);
        }
        Ok(())
    }

    fn add_inventory_wallet(
        &mut self,
        rail: &str,
        address: &str,
        active_at: &str,
        evidence: &str,
        time: UtcMicros,
    ) -> Result<(), WriterError> {
        self.rail(rail)?;
        if !matches!(rail_asset(rail), Some(Asset::Btc | Asset::Usdt))
            || !self.canonical_address(rail, address)
        {
            return Err(WriterError::refused("invalid inventory rail or address"));
        }
        if !inventory_proof(rail, evidence) {
            return Err(WriterError::refused("invalid owner wallet evidence"));
        }
        if self
            .owners
            .contains_key(&(network(rail).to_owned(), address.to_owned()))
        {
            return Err(WriterError::refused(
                "inventory address belongs to the exchange",
            ));
        }
        let active_at = UtcMicros::parse(active_at).map_err(WriterError::refused)?;
        let earliest = time
            .get()
            .checked_add(INVENTORY_DELAY)
            .ok_or_else(|| WriterError::refused("wallet activation time overflow"))?;
        if active_at.get() < earliest {
            return Err(WriterError::refused(
                "wallet activation is less than 24 hours after addition",
            ));
        }
        let key = (rail.to_owned(), address.to_owned());
        if self
            .key_state
            .wallets
            .get(&key)
            .is_some_and(|w| w.state != WalletStatus::Removed)
        {
            return Err(WriterError::refused("wallet already present"));
        }
        let events = self
            .key_state
            .wallets
            .get(&key)
            .map_or_else(Vec::new, |w| w.events.clone());
        self.key_state.wallet_high.insert(key.clone(), time);
        self.key_state.wallets.insert(
            key,
            InventoryWallet {
                state: WalletStatus::Pending,
                added: time,
                active_at,
                recovery: None,
                events,
            },
        );
        Ok(())
    }

    fn enrol_pilot_seat(&mut self, account: &str, seat: &str) -> Result<(), WriterError> {
        let account = u128::from_str_radix(account, 16)
            .map(AccountId::new)
            .map_err(WriterError::refused)?;
        if self.terms.is_money_v0() && !self.key_state.enrolled.is_empty() {
            return Err(WriterError::refused(
                fbx_journal::MoneyV0Refusal::Accounts.reason(),
            ));
        }
        if self.key_state.seats.contains_key(seat) || self.key_state.enrolled.contains_key(&account)
        {
            return Err(WriterError::refused("seat or account already enrolled"));
        }
        self.key_state.seats.insert(seat.to_owned(), account);
        self.key_state.enrolled.insert(account, seat.to_owned());
        Ok(())
    }

    fn remove_inventory_wallet(&mut self, rail: &str, address: &str) -> Result<(), WriterError> {
        self.rail(rail)?;
        if !self.canonical_address(rail, address) {
            return Err(WriterError::refused("invalid inventory address"));
        }
        let wallet = self
            .key_state
            .wallets
            .get_mut(&(rail.to_owned(), address.to_owned()))
            .ok_or_else(|| WriterError::refused("wallet not present"))?;
        if wallet.state == WalletStatus::Removed {
            return Err(WriterError::refused("wallet already removed"));
        }
        wallet.state = WalletStatus::Removed;
        wallet.recovery = None;
        Ok(())
    }

    fn confirm_inventory_wallet(
        &mut self,
        rail: &str,
        address: &str,
        recovery: &str,
        time: UtcMicros,
    ) -> Result<Generation, WriterError> {
        self.rail(rail)?;
        if !self.canonical_address(rail, address) {
            return Err(WriterError::refused("invalid inventory address"));
        }
        let recovery = u128::from_str_radix(recovery, 16)
            .map(Generation::new)
            .map_err(WriterError::refused)?;
        let wallet = self
            .key_state
            .wallets
            .get_mut(&(rail.to_owned(), address.to_owned()))
            .ok_or_else(|| WriterError::refused("wallet not present"))?;
        if wallet.state != WalletStatus::Suspended || wallet.recovery != Some(recovery) {
            return Err(WriterError::refused(
                "wallet confirmation names the wrong recovery",
            ));
        }
        wallet.state = if wallet.active_at <= time {
            WalletStatus::Active
        } else {
            WalletStatus::Pending
        };
        wallet.recovery = None;
        self.key_state
            .wallet_high
            .insert((rail.to_owned(), address.to_owned()), time);
        Ok(recovery)
    }

    fn wallet_event(
        &mut self,
        rail: &str,
        address: &str,
        kind: WalletEventKind,
        at: Position,
        recovery: Option<Generation>,
    ) {
        if let Some(wallet) = self
            .key_state
            .wallets
            .get_mut(&(rail.to_owned(), address.to_owned()))
        {
            wallet.events.push(WalletEvent {
                kind,
                position: at,
                recovery,
            });
        }
    }

    fn add_mainnet_house_address(
        &mut self,
        base: &CustodyEvent,
        at: Position,
    ) -> Result<(), WriterError> {
        let CustodyEvent::HouseAddress { rail, address, .. } = base else {
            return Err(WriterError::refused("not a house address"));
        };
        if !self.canonical_address(rail, address) {
            return Err(WriterError::refused("invalid mainnet house address"));
        }
        if self.check_house_address(rail, address)?.is_some() {
            return Err(WriterError::refused("house address already exists"));
        }
        if ethereum_network(network(rail))
            && self
                .houses
                .keys()
                .any(|(r, a)| network(r) == network(rail) && a != address)
        {
            return Err(WriterError::refused(
                "different house addresses on one Ethereum network",
            ));
        }
        self.add_house_address(rail, address, at);
        Ok(())
    }

    /// Books a pilot-rules `house_address` (plan 1zr section 4, "House pair"): index 0 on an
    /// Ethereum rail and null on a Bitcoin rail, then as a mainnet house address.
    pub(crate) fn add_zr_house_address(
        &mut self,
        zr: &fbx_journal::ZrEvent,
        at: Position,
    ) -> Result<(), WriterError> {
        let (rail, address, index) = zr_address(zr)?;
        if index != ethereum_network(network(&rail)).then_some(0) {
            return Err(WriterError::refused(
                "an Ethereum house address has index 0 on both rails",
            ));
        }
        let asset = rail_asset(&rail).ok_or_else(|| WriterError::refused("an unknown asset"))?;
        self.add_mainnet_house_address(
            &CustodyEvent::HouseAddress {
                rail,
                address,
                asset,
            },
            at,
        )
    }

    /// Books a plan 1zr record S3 takes, an indexed house address and a house operation, and
    /// refuses the rest here: a receipt's records are booked by the writer's receipt call, the
    /// others by later slices.
    fn zr_transition(
        &mut self,
        zr: &fbx_journal::ZrEvent,
        at: Position,
    ) -> Result<(), WriterError> {
        match zr.kind() {
            "house_address" => self.add_zr_house_address(zr, at),
            "sweep_requested" | "top_up_requested" => self.house_request(zr, at),
            "attempt_resolved" => {
                let body = zr.body();
                let outcome = body
                    .get("outcome")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| zr_missing(zr, "outcome"))?;
                let block = body.get("block").ok_or_else(|| zr_missing(zr, "block"))?;
                let block = fbx_journal::PilotBlock {
                    hash: block
                        .get("hash")
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| zr_missing(zr, "hash"))?
                        .to_owned(),
                    height: zr_number(zr, block, "height")?,
                };
                let gas = zr_gas(zr, body)?.ok_or_else(|| zr_missing(zr, "gas"))?;
                let network_fee = zr_decimal(zr, body, "network_fee")?;
                let id = zr_number(zr, body, "id")?;
                let attempt = zr_number(zr, body, "attempt")?;
                self.resolve(
                    id,
                    attempt,
                    zr_number(zr, body, "occurrence")?,
                    outcome,
                    &block,
                    Some((gas, network_fee)),
                    at,
                )
            }
            _ => Err(WriterError::refused(ZR_LATER)),
        }
    }

    /// Books a `sweep_requested` or a `top_up_requested` (plan 1zr section 4, checks 1 and 2):
    /// its `id` is the record's sequence number, its sender is the seat address for a sweep and
    /// the house for a top-up, and no money moves. A `client_id` another house operation used
    /// is refused, since answering a repeat is the request call's (S6).
    fn house_request(
        &mut self,
        zr: &fbx_journal::ZrEvent,
        at: Position,
    ) -> Result<(), WriterError> {
        self.house_pair(zr)?;
        let body = zr.body();
        let text = |name: &str| {
            body.get(name)
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| WriterError::refused(format!("a {} without its {name}", zr.kind())))
        };
        let rail = text("rail")?.to_owned();
        let amount: u128 = text("amount")?
            .parse()
            .map_err(|_e| WriterError::refused("a house operation's amount"))?;
        let client_id = body
            .get("client_id")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| WriterError::refused("a house operation without its client_id"))?;
        if self.flagged(&rail, RailFlag::Paused) {
            return Err(WriterError::refused(
                "a house operation is refused while its rail is paused",
            ));
        }
        if self.house_client_ids.contains_key(&client_id) {
            return Err(WriterError::refused(
                "a house operation's client_id a journaled one already holds",
            ));
        }
        let asset = rail_asset(&rail).ok_or_else(|| WriterError::refused("an unknown asset"))?;
        let (operation, to) = if zr.kind() == "sweep_requested" {
            self.sweep_terms(&rail, text("source")?, amount)?
        } else {
            let sweep = body
                .get("sweep")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| WriterError::refused("a top-up without its sweep"))?;
            self.top_up_terms(&rail, text("destination")?, sweep, amount)?
        };
        self.house_client_ids.insert(client_id, at);
        self.withdrawals.insert(
            at.seq(),
            Withdrawal {
                operation,
                account: ledger_id(Ledger::House, asset),
                client_id,
                rail,
                asset,
                to,
                amount,
                held: 0,
                state: State::Requested,
                attempts: BTreeMap::new(),
                authorized: BTreeMap::new(),
                broadcasts: Vec::new(),
                completions: Vec::new(),
                paid_twice: Vec::new(),
                failures: Vec::new(),
                resolutions: Vec::new(),
                touched: 0,
                reopenings: BTreeMap::new(),
            },
        );
        Ok(())
    }

    /// Checks a sweep's source and amount (plan 1zr section 4, check 1) and returns the sweep and
    /// where it pays: the network's house address.
    fn sweep_terms(
        &self,
        rail: &str,
        source: &str,
        amount: u128,
    ) -> Result<(Operation, String), WriterError> {
        if !self.bound_seat(rail, source) {
            return Err(WriterError::refused(
                "a sweep's source is a bound deposit address on its rail",
            ));
        }
        if amount > self.sweepable(rail, source) {
            return Err(WriterError::refused(
                "a sweep is at most its source's sweepable amount",
            ));
        }
        let house = self.house_of(network(rail)).ok_or_else(|| {
            WriterError::refused("a house operation waits for both house records")
        })?;
        Ok((
            Operation::Sweep {
                source: source.to_owned(),
            },
            house,
        ))
    }

    /// Checks a top-up's network, destination, sweep and amount (plan 1zr section 4, check 2, and
    /// section 9, S3 review conditions) and returns the top-up and where it pays: an open sweep's
    /// source, within its seat address's cap. A seat address's outstanding gas is every top-up of
    /// any sweep from it that is open or has a live completion or paid-twice record, less the
    /// gas its sweeps' live records paid ([`Self::seat_spent`]). The top-ups of the one sweep also stay within the cap, which is the
    /// form the line checker states, so every journal the writer books passes the checker.
    fn top_up_terms(
        &self,
        rail: &str,
        destination: &str,
        sweep: u64,
        amount: u128,
    ) -> Result<(Operation, String), WriterError> {
        let of_source = |operation: &Operation| matches!(operation, Operation::Sweep { source } if source == destination);
        let served = self
            .withdrawals
            .get(&sweep)
            .is_some_and(|s| of_source(&s.operation) && s.is_open());
        if let Some(served) = self.withdrawals.get(&sweep)
            && network(&served.rail) != network(rail)
        {
            return Err(WriterError::refused(
                "a top-up's network is its sweep's network",
            ));
        }
        let from_source = |id: &u64| {
            self.withdrawals
                .get(id)
                .is_some_and(|s| of_source(&s.operation))
        };
        let topped = self
            .withdrawals
            .values()
            .filter(|o| matches!(o.operation, Operation::TopUp { sweep } if from_source(&sweep)))
            .fold(0_u128, |sum, o| sum.saturating_add(o.live_amount()));
        let spent = self
            .withdrawals
            .iter()
            .filter(|(_, o)| of_source(&o.operation))
            .fold(0_u128, |sum, (id, o)| {
                sum.saturating_add(self.seat_spent(*id, o).unwrap_or(0))
            });
        let outstanding = topped.saturating_sub(spent);
        let of_sweep = self
            .withdrawals
            .values()
            .filter(|o| o.operation == Operation::TopUp { sweep })
            .fold(0_u128, |sum, o| sum.saturating_add(o.live_amount()));
        if !served
            || amount.saturating_add(outstanding) > TOP_UP_CAP
            || amount.saturating_add(of_sweep) > TOP_UP_CAP
        {
            return Err(WriterError::refused(
                "a top-up pays a seat address of its network within the cap",
            ));
        }
        Ok((Operation::TopUp { sweep }, destination.to_owned()))
    }

    /// The house address of `network`: the journal's one house address on it, which its two
    /// rails share (plan 1zr section 4, "House pair").
    fn house_of(&self, network: &str) -> Option<String> {
        self.houses
            .keys()
            .find(|(rail, _)| crate::ledgers::network(rail) == network)
            .map(|(_, address)| address.clone())
    }

    /// Whether `address` is a seat's deposit address on `rail`.
    fn bound_seat(&self, rail: &str, address: &str) -> bool {
        self.bindings
            .iter()
            .any(|((r, _), (bound, _))| r == rail && bound == address)
    }

    /// A seat address's sweepable amount (plan 1zr check 1): the live credits and suspense
    /// entries on `rail` to `source`, less every sweep from it that is open or has a live
    /// completion.
    fn sweepable(&self, rail: &str, source: &str) -> u128 {
        let credited = self
            .dispositions
            .iter()
            .filter(|(identity, d)| {
                d.live
                    && d.rail == rail
                    && matches!(d.kind, Kind::Credited(..) | Kind::Suspense(..))
                    && identity.to == source
            })
            .filter_map(|(identity, _)| units(identity))
            .fold(0_u128, u128::saturating_add);
        let swept = self
            .withdrawals
            .values()
            .filter(|w| {
                w.rail == rail
                    && matches!(&w.operation, Operation::Sweep { source: s } if s == source)
            })
            .fold(0_u128, |sum, w| sum.saturating_add(w.live_amount()));
        credited.saturating_sub(swept)
    }

    /// Checks a pilot-rules seat address's index (plan 1zr section 4, "Seat addresses"): on an
    /// Ethereum network one past the number of the network's bound seat addresses, so the
    /// indices run from 1 with no gap and no reuse; on a Bitcoin network null.
    pub(crate) fn check_seat_index(
        &self,
        rail: &str,
        index: Option<u64>,
    ) -> Result<(), WriterError> {
        if index != self.next_seat_index(rail) {
            return Err(WriterError::refused(
                "an Ethereum deposit address takes the network's next index from 1",
            ));
        }
        Ok(())
    }

    /// The index the next seat address on `rail` takes: one past the number of seat bindings on
    /// the rail's Ethereum network, `None` on a network outside the Ethereum family (plan 1zr
    /// section 4, "Address bindings"; section 6, `address_requests`).
    pub(crate) fn next_seat_index(&self, rail: &str) -> Option<u64> {
        let seat_network = network(rail);
        ethereum_network(seat_network).then(|| {
            let bound = self
                .bindings
                .keys()
                .filter(|(r, _)| network(r) == seat_network)
                .count();
            u64::try_from(bound).unwrap_or(u64::MAX).saturating_add(1)
        })
    }

    /// The journaled request a `sweep_requested` or `top_up_requested` repeats: its `client_id`
    /// names a journaled house operation of the same kind with the same rail, amount and source,
    /// or destination and sweep (plan 1zr section 4, "Repeats"). `None` for a new `client_id`.
    ///
    /// # Errors
    ///
    /// Refused when the `client_id` names a house operation with any other value.
    pub(crate) fn house_repeat(
        &self,
        zr: &fbx_journal::ZrEvent,
    ) -> Result<Option<Position>, WriterError> {
        let body = zr.body();
        let Some(client_id) = body.get("client_id").and_then(serde_json::Value::as_u64) else {
            return Ok(None);
        };
        let Some(at) = self.house_client_ids.get(&client_id) else {
            return Ok(None);
        };
        let text = |name: &str| body.get(name).and_then(serde_json::Value::as_str);
        let same = self.withdrawals.get(&at.seq()).is_some_and(|w| {
            text("rail") == Some(w.rail.as_str())
                && text("amount") == Some(w.amount.to_string().as_str())
                && match (zr.kind(), &w.operation) {
                    ("sweep_requested", Operation::Sweep { source }) => {
                        text("source") == Some(source.as_str())
                    }
                    ("top_up_requested", Operation::TopUp { sweep }) => {
                        text("destination") == Some(w.to.as_str())
                            && body.get("sweep").and_then(serde_json::Value::as_u64) == Some(*sweep)
                    }
                    _ => false,
                }
        });
        if same {
            Ok(Some(*at))
        } else {
            Err(WriterError::refused(
                "a house operation's client_id a journaled one already holds",
            ))
        }
    }

    /// The occurrence of `attempt`'s live failed execution of operation `id`, if it has one.
    pub(crate) fn execution_occurrence(
        &self,
        id: u64,
        attempt: u64,
    ) -> Result<Option<u64>, WriterError> {
        self.withdrawal(id)?;
        Ok(self.live_execution(id, attempt).map(|e| e.occurrence))
    }

    /// Whether operation `id`'s rail is paused (spec 1m section 5).
    pub(crate) fn operation_paused(&self, id: u64) -> Result<bool, WriterError> {
        Ok(self.flagged(&self.withdrawal(id)?.rail, RailFlag::Paused))
    }

    /// Whether operation `id` is `ambiguous` (plan 1zo).
    pub(crate) fn operation_ambiguous(&self, id: u64) -> Result<bool, WriterError> {
        Ok(self.withdrawal(id)?.state == State::Ambiguous)
    }

    /// Refuses a house operation until both house records of its network, the USDT rail's and
    /// the ETH rail's, are journaled (plan 1zr section 4, "House pair").
    pub(crate) fn house_pair(&self, zr: &fbx_journal::ZrEvent) -> Result<(), WriterError> {
        let rail = zr
            .body()
            .get("rail")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| WriterError::refused("a house operation without its rail"))?;
        let held: BTreeSet<Option<Asset>> = self
            .houses
            .keys()
            .filter(|(r, _)| network(r) == network(rail))
            .map(|(r, _)| rail_asset(r))
            .collect();
        if !held.contains(&Some(Asset::Usdt)) || !held.contains(&Some(Asset::Eth)) {
            return Err(WriterError::refused(
                "a house operation waits for both house records",
            ));
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the authorization checks are one ordered journey"
    )]
    fn authorize(
        &mut self,
        id: u64,
        attempt: u64,
        authorization: Authorization,
        terms: Option<&fbx_journal::AttemptTerms>,
        time: UtcMicros,
    ) -> Result<(), WriterError> {
        use fbx_journal::InputsOrNonce;
        let Authorization {
            kind,
            destination,
            amount,
            input,
            fence,
            ..
        } = &authorization;
        match (self.terms.is_money_v0(), terms) {
            (true, None) => {
                return Err(WriterError::refused(
                    "a Money v0 authorization holds the complete terms",
                ));
            }
            (false, Some(_)) => {
                return Err(WriterError::refused(
                    "complete authorization terms belong only to a Money v0 journal",
                ));
            }
            _ => {}
        }
        let w = self.withdrawal(id)?;
        let newest = w.authorized.keys().next_back().copied().unwrap_or(0);
        if newest.checked_add(1) != Some(attempt) {
            return Err(WriterError::refused(
                "authorization number is not contiguous",
            ));
        }
        if !may_authorize(w, kind, attempt) {
            return Err(WriterError::refused("authorization state"));
        }
        self.refuse_after_expiry(id, w, kind, time)?;
        if kind != "cancel" && self.flagged(&w.rail, RailFlag::Paused) {
            return Err(WriterError::refused("authorization on paused rail"));
        }
        let bitcoin = bitcoin_rail(&w.rail);
        match (bitcoin, input) {
            (true, InputsOrNonce::Outpoints(points)) if !points.is_empty() => {}
            (false, InputsOrNonce::Nonce(_))
                if self
                    .houses
                    .keys()
                    .any(|(rail, _)| network(rail) == network(&w.rail)) => {}
            _ => {
                return Err(WriterError::refused(
                    "authorization resource or house address",
                ));
            }
        }
        if w.is_house_operation() {
            self.house_authorization(id, w, kind, destination, amount)?;
        } else if kind == "cancel" {
            if amount != "0"
                || !self
                    .houses
                    .contains_key(&(w.rail.clone(), destination.to_owned()))
            {
                return Err(WriterError::refused(
                    "authorization cancel destination or amount",
                ));
            }
        } else if amount.parse::<u128>().ok() != Some(w.amount)
            || destination != &w.to
            || !self.active_wallet(&w.rail, destination, time)
        {
            return Err(WriterError::refused("authorization destination or amount"));
        }
        if let Some(terms) = terms {
            self.check_complete_terms(w, kind, destination, terms)?;
        }
        if !w.authorized.is_empty() {
            let conflicts = if bitcoin {
                w.authorized
                    .values()
                    .all(|old| resources_overlap(input, &old.input))
            } else if kind == "send" {
                !w.authorized.keys().any(|n| self.live(id, w, *n))
                    && w.authorized
                        .values()
                        .all(|old| !resources_overlap(input, &old.input))
            } else {
                w.authorized
                    .iter()
                    .any(|(n, old)| self.live(id, w, *n) && resources_overlap(input, &old.input))
            };
            if !conflicts {
                return Err(WriterError::refused("authorization does not conflict"));
            }
        }
        if *fence < self.key_state.highest_fence {
            return Err(WriterError::refused("stale fence"));
        }
        if let Some(revived) = self.reservation_elsewhere(id, w, input, bitcoin) {
            return Err(WriterError::refused(self.reserved_reason(bitcoin, revived)));
        }
        if let InputsOrNonce::Nonce(nonce) = input
            && !bitcoin
            && kind == "send"
            && self.is_pilot_rules()
            && self.consumed(w).is_some_and(|top| *nonce <= top)
        {
            return Err(WriterError::refused(
                "a send's nonce is above the sender's consumed nonces",
            ));
        }
        self.key_state.highest_fence = *fence;
        self.withdrawal_mut(id)?
            .authorized
            .insert(attempt, authorization);
        self.auth_times.insert((id, attempt), (time, time));
        Ok(())
    }

    /// Checks a Money v0 authorization's complete terms against the journal (plan 1zzh V19.1):
    /// a Bitcoin change output pays the rail's house address, and a USDT sender is the
    /// operation's sender on the pinned contract.
    fn check_complete_terms(
        &self,
        w: &Withdrawal,
        kind: &str,
        destination: &str,
        terms: &fbx_journal::AttemptTerms,
    ) -> Result<(), WriterError> {
        match terms {
            fbx_journal::AttemptTerms::Bitcoin(bitcoin) => {
                if !bitcoin_rail(&w.rail) {
                    return Err(WriterError::refused(
                        "a Bitcoin authorization's terms belong to a Bitcoin rail",
                    ));
                }
                if kind != "cancel" {
                    for output in &bitcoin.outputs {
                        let script = bytes_of_hex(&output.script)?;
                        let address =
                            fbx_journal::bitcoin_script_address_on(&script, network(&w.rail));
                        if address.as_deref() == Some(destination) {
                            continue;
                        }
                        let house = address.is_some_and(|address| {
                            self.houses.contains_key(&(w.rail.clone(), address.clone()))
                        });
                        if !house {
                            return Err(WriterError::refused(
                                "a Bitcoin authorization's change does not pay the rail's house",
                            ));
                        }
                    }
                }
            }
            fbx_journal::AttemptTerms::Ethereum(ethereum) => {
                if w.asset != Asset::Usdt || !ethereum_network(network(&w.rail)) {
                    return Err(WriterError::refused(
                        "a USDT authorization's terms belong to USDT/ethereum",
                    ));
                }
                if self.rail(&w.rail)?.token.as_deref() != Some(fbx_journal::TETHER_CONTRACT) {
                    return Err(WriterError::refused(
                        "a USDT authorization's rail is not the pinned contract's",
                    ));
                }
                if Some(ethereum.sender.as_str()) != self.sender(w) {
                    return Err(WriterError::refused(
                        "a USDT authorization's sender is not the operation's sender",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Checks a house operation's `attempt_authorized` terms (plan 1zr section 4, checks 3 and
    /// 4): a sweep's send or bump pays the house its amount, a top-up's pays the destination its
    /// amount, and a cancel names the operation's sender with nothing; a sweep's send is refused
    /// while a top-up of it is open.
    fn house_authorization(
        &self,
        id: u64,
        w: &Withdrawal,
        kind: &str,
        destination: &str,
        amount: &str,
    ) -> Result<(), WriterError> {
        let ours =
            || WriterError::refused("a house operation's transaction pays only our own address");
        if kind == "cancel" {
            return if amount == "0" && Some(destination) == self.sender(w) {
                Ok(())
            } else {
                Err(ours())
            };
        }
        let wanted = match &w.operation {
            Operation::Sweep { .. } => self.house_of(network(&w.rail)),
            Operation::TopUp { .. } | Operation::Withdrawal => Some(w.to.clone()),
        };
        if amount.parse::<u128>().ok() != Some(w.amount) || wanted.as_deref() != Some(destination) {
            return Err(ours());
        }
        if matches!(w.operation, Operation::Sweep { .. })
            && kind == "send"
            && self
                .withdrawals
                .values()
                .any(|o| o.operation == Operation::TopUp { sweep: id } && o.is_open())
        {
            return Err(WriterError::refused(
                "a sweep's send waits for its open top-up",
            ));
        }
        Ok(())
    }

    /// Why an authorization at a resource another operation reserves is refused: on Ethereum in a
    /// pilot-rules journal per sender, naming a nonce a reopening revived.
    fn reserved_reason(&self, bitcoin: bool, revived: bool) -> &'static str {
        match (!bitcoin && self.is_pilot_rules(), revived) {
            (true, true) => REVIVED,
            (true, false) => "a nonce is reserved per sender",
            (false, _) => "authorization resource reserved",
        }
    }

    /// The reservation another operation in the scope of `w` holds on `input`, if any: on
    /// Bitcoin the rail, on Ethereum the network and, in a pilot-rules journal, the sender (plan
    /// 1zr check 5). Returns whether every such reservation is of a nonce a reopened failed
    /// execution or `not_paid` resolution revived (check 9), which names its own refusal.
    fn reservation_elsewhere(
        &self,
        id: u64,
        w: &Withdrawal,
        input: &fbx_journal::InputsOrNonce,
        bitcoin: bool,
    ) -> Option<bool> {
        let pilot = self.is_pilot_rules();
        let mut found = None;
        for (other_id, other) in &self.withdrawals {
            let scope = if bitcoin {
                other.rail == w.rail
            } else {
                network(&other.rail) == network(&w.rail)
                    && (!pilot || self.sender(other) == self.sender(w))
            };
            if *other_id == id || !scope {
                continue;
            }
            for (n, old) in &other.authorized {
                if self.reserved(*other_id, other, *n) && resources_overlap(input, &old.input) {
                    let revived = !bitcoin && self.revived(*other_id, other, old);
                    found = Some(found.unwrap_or(true) && revived);
                }
            }
        }
        found
    }

    /// Whether attempt `number` of operation `id` holds its outpoints or nonce against other
    /// operations: it is live, or a live `not_paid` resolution on Ethereum consumed its nonce;
    /// never once a live failed execution consumed it.
    fn reserved(&self, id: u64, w: &Withdrawal, number: u64) -> bool {
        (self.live(id, w, number) || reserved_authorization(w, number))
            && !self.executed(id, w, number)
    }

    /// Whether `auth`'s nonce is one a reopened failed execution or `not_paid` resolution of
    /// operation `id` revived and no live one consumes (plan 1zr check 9).
    fn revived(&self, id: u64, w: &Withdrawal, auth: &Authorization) -> bool {
        let reopened =
            resolution_overlaps(w, auth, false) || self.execution_overlaps(id, w, auth, false);
        let consumed =
            resolution_overlaps(w, auth, true) || self.execution_overlaps(id, w, auth, true);
        reopened && !consumed
    }

    /// Whether a failed execution of operation `id`, live when `live` and reopened otherwise,
    /// consumed `auth`'s nonce.
    fn execution_overlaps(
        &self,
        id: u64,
        w: &Withdrawal,
        auth: &Authorization,
        live: bool,
    ) -> bool {
        self.executions.get(&id).is_some_and(|all| {
            all.iter().any(|e| {
                e.ended.is_none() == live
                    && w.authorized
                        .get(&e.attempt)
                        .is_some_and(|spent| resources_overlap(&spent.input, &auth.input))
            })
        })
    }

    #[expect(clippy::too_many_lines, reason = "the match lists every pilot kind")]
    pub(crate) fn inventory_transition(
        &mut self,
        event: &CustodyEvent,
        at: Position,
        time: UtcMicros,
    ) -> Result<(), WriterError> {
        use fbx_journal::{PilotEvent, PilotKind};
        if !self.is_pilot_rules() {
            return Err(WriterError::refused("pilot records require mainnet"));
        }
        let CustodyEvent::Pilot(pilot) = event else {
            return Err(WriterError::refused("not a pilot record"));
        };
        self.inventory_tick(time);
        match pilot.as_ref() {
            PilotEvent::Zr(zr) => self.zr_transition(zr, at),
            PilotEvent::Kind(PilotKind::AttemptAuthorized {
                id,
                attempt,
                kind,
                destination,
                amount,
                inputs_or_nonce,
                fence,
            }) => self.authorize(
                *id,
                *attempt,
                Authorization {
                    kind: kind.clone(),
                    destination: destination.clone(),
                    amount: amount.clone(),
                    input: inputs_or_nonce.clone(),
                    fence: *fence,
                    position: at,
                },
                None,
                time,
            ),
            PilotEvent::Authorized { base, terms } => {
                let PilotKind::AttemptAuthorized {
                    id,
                    attempt,
                    kind,
                    destination,
                    amount,
                    inputs_or_nonce,
                    fence,
                } = base.as_ref()
                else {
                    return Err(WriterError::refused("not an attempt_authorized"));
                };
                self.authorize(
                    *id,
                    *attempt,
                    Authorization {
                        kind: kind.clone(),
                        destination: destination.clone(),
                        amount: amount.clone(),
                        input: inputs_or_nonce.clone(),
                        fence: *fence,
                        position: at,
                    },
                    Some(terms),
                    time,
                )
            }
            PilotEvent::Kind(PilotKind::AttemptResolved {
                id,
                attempt,
                occurrence,
                outcome,
                block,
                ..
            }) => self.resolve(*id, *attempt, *occurrence, outcome, block, None, at),
            PilotEvent::Kind(PilotKind::PilotAccountEnrolled { account, seat, .. }) => {
                self.enrol_pilot_seat(account, seat)
            }
            PilotEvent::Kind(PilotKind::OwnerWalletAdded {
                rail,
                address,
                active_at,
                evidence,
                ..
            }) => {
                self.add_inventory_wallet(rail, address, active_at, evidence, time)?;
                self.wallet_event(rail, address, WalletEventKind::Added, at, None);
                Ok(())
            }
            PilotEvent::Kind(PilotKind::OwnerWalletRemoved { rail, address, .. }) => {
                self.remove_inventory_wallet(rail, address)?;
                self.wallet_event(rail, address, WalletEventKind::Removed, at, None);
                Ok(())
            }
            PilotEvent::Kind(PilotKind::OwnerWalletConfirmed {
                rail,
                address,
                recovery,
                ..
            }) => {
                let recovery = self.confirm_inventory_wallet(rail, address, recovery, time)?;
                self.wallet_event(
                    rail,
                    address,
                    WalletEventKind::Confirmed,
                    at,
                    Some(recovery),
                );
                Ok(())
            }
            PilotEvent::HouseAddress { .. } => Err(WriterError::refused(
                "a pilot-rules house address carries its index",
            )),
            PilotEvent::Kind(PilotKind::RailPaused { rail, cause, .. }) => {
                self.rail_flag_transition(rail, RailFlag::Paused, true)?;
                self.pause_cause(rail, cause, at);
                Ok(())
            }
            PilotEvent::Kind(PilotKind::RailResumed { rail, .. }) => {
                self.rail_flag_transition(rail, RailFlag::Paused, false)?;
                self.key_state.pauses.remove(rail);
                Ok(())
            }
            PilotEvent::Kind(PilotKind::RailClosing { rail, .. }) => {
                self.rail_flag_transition(rail, RailFlag::Closing, true)
            }
            PilotEvent::Kind(PilotKind::FundingStop { on, rail }) => {
                self.rail_flag_transition(rail, RailFlag::FundingStop, *on)
            }
            PilotEvent::Kind(
                PilotKind::MarketHalt { .. }
                | PilotKind::DepositsStop { .. }
                | PilotKind::WithdrawalsStop { .. },
            ) => Err(WriterError::refused(
                "a kill switch is booked by its own call, never as an inventory record",
            )),
            PilotEvent::Deposit { .. } | PilotEvent::Prepared { .. } => {
                Err(WriterError::refused("pilot transition is not implemented"))
            }
        }
    }

    fn rail_flag_transition(
        &mut self,
        rail: &str,
        flag: RailFlag,
        on: bool,
    ) -> Result<(), WriterError> {
        self.rail(rail)?;
        let current = self.flagged(rail, flag);
        match (flag, on) {
            (RailFlag::Paused, true) => {}
            (RailFlag::Paused, false) if current => {}
            (RailFlag::Paused, false) => {
                return Err(WriterError::refused(
                    "a rail_resumed of a rail that is not paused",
                ));
            }
            (RailFlag::Closing, true) if !current => {}
            (RailFlag::Closing, true) => {
                return Err(WriterError::refused(
                    "a rail_closing of a rail already closing",
                ));
            }
            (RailFlag::Closing, false) => {
                return Err(WriterError::refused("no record lifts a rail's closing"));
            }
            (RailFlag::FundingStop, on) if on != current => {}
            (RailFlag::FundingStop, _) => {
                return Err(WriterError::refused(
                    "a funding_stop that does not change the rail's flag",
                ));
            }
        }
        self.set_flag(rail, flag, on);
        Ok(())
    }

    pub(crate) fn keys(&self) -> Vec<KeyView> {
        self.key_state
            .keys
            .iter()
            .map(|(id, key)| KeyView {
                id: *id,
                account: key.account,
                permissions: key.permissions.clone(),
                ip_ranges: key.ip_ranges.clone(),
                revoked: key.revoked,
            })
            .collect()
    }

    pub(crate) fn key_event(
        &mut self,
        account: AccountId,
        event: &CustodyEvent,
        at: Position,
    ) -> Result<Option<Position>, WriterError> {
        match event {
            CustodyEvent::KeyCreated {
                key_id,
                operation_id,
                permissions,
                ip_ranges,
            } => {
                if let Some((old_id, old_permissions, old_ranges, position)) =
                    self.key_state.creations.get(&(account, *operation_id))
                {
                    if old_id == key_id && old_permissions == permissions && old_ranges == ip_ranges
                    {
                        return Ok(Some(*position));
                    }
                    return Err(WriterError::refused("a conflicting creation operation id"));
                }
                if self.key_state.keys.contains_key(key_id) {
                    return Err(WriterError::refused("a duplicate key id"));
                }
                self.key_state.keys.insert(
                    *key_id,
                    Key {
                        account,
                        permissions: permissions.clone(),
                        ip_ranges: ip_ranges.clone(),
                        revoked: false,
                    },
                );
                self.key_state.creations.insert(
                    (account, *operation_id),
                    (*key_id, permissions.clone(), ip_ranges.clone(), at),
                );
            }
            CustodyEvent::KeyScopesChanged {
                key_id,
                permissions,
                ip_ranges,
            } => {
                let key = self.key_owned(account, key_id)?;
                if key.revoked {
                    return Err(WriterError::refused("a scope change after revocation"));
                }
                key.permissions.clone_from(permissions);
                key.ip_ranges.clone_from(ip_ranges);
            }
            CustodyEvent::KeyRevoked { key_id } => {
                let key = self.key_owned(account, key_id)?;
                if key.revoked {
                    return Err(WriterError::refused("a second key revocation"));
                }
                key.revoked = true;
            }
            CustodyEvent::Pilot(_)
            | CustodyEvent::DepositAddress { .. }
            | CustodyEvent::HouseAddress { .. }
            | CustodyEvent::HouseFunded { .. }
            | CustodyEvent::ForeignReceived { .. }
            | CustodyEvent::DepositQuarantined { .. }
            | CustodyEvent::DepositCredited { .. }
            | CustodyEvent::DepositSuspense { .. }
            | CustodyEvent::DepositRemoved { .. }
            | CustodyEvent::SuspenseCredited { .. }
            | CustodyEvent::WithdrawalRequested { .. }
            | CustodyEvent::WithdrawalCancelled { .. }
            | CustodyEvent::WithdrawalPrepared { .. }
            | CustodyEvent::WithdrawalSent { .. }
            | CustodyEvent::WithdrawalBroadcast { .. }
            | CustodyEvent::WithdrawalCompleted { .. }
            | CustodyEvent::WithdrawalReopened { .. }
            | CustodyEvent::WithdrawalPaidTwice { .. }
            | CustodyEvent::WithdrawalPaidTwiceReversed { .. }
            | CustodyEvent::WithdrawalFailed { .. }
            | CustodyEvent::WithdrawalFailureReversed { .. }
            | CustodyEvent::HouseAdjusted { .. }
            | CustodyEvent::LimitsChanged { .. }
            | CustodyEvent::CustodyCursor { .. }
            | CustodyEvent::Reconciliation { .. } => {
                return Err(WriterError::refused("not a key record"));
            }
        }
        Ok(None)
    }

    fn key_owned(&mut self, account: AccountId, id: &[u8; 16]) -> Result<&mut Key, WriterError> {
        let key = self
            .key_state
            .keys
            .get_mut(id)
            .ok_or_else(|| WriterError::refused("an unknown key"))?;
        if key.account != account {
            return Err(WriterError::refused("another account's key"));
        }
        Ok(key)
    }

    /// Starts format 2 on the engine as it stands: the houses empty, and B each asset's user
    /// holdings and fee account, the money record format 1 made (section 4, the term B).
    ///
    /// Refused while an account holds one of section 3's ledger ids, which format 1 never
    /// reserved, or while an asset's B is past [`ADMIT`], where its gross flow would start.
    pub(crate) fn start(terms: Custody, engine: &Engine) -> Result<Self, WriterError> {
        let state = engine.state();
        if let Some(account) = state.accounts.keys().find(|a| ledger_of(**a).is_some()) {
            return Err(WriterError::refused(format!(
                "account {:032x} holds a ledger id",
                account.get()
            )));
        }
        let given = opening(engine)?;
        let mut baseline: BTreeMap<Asset, i128> = BTreeMap::new();
        for asset in ASSETS {
            baseline.insert(asset, signed(given.baseline.get(asset))?);
        }
        let mut users = baseline.clone();
        let fees = users.entry(Asset::Usdt).or_insert(0);
        *fees = add(*fees, signed(given.fees.usdt)?.saturating_neg())?;
        let flow: BTreeMap<Asset, u128> = baseline
            .iter()
            .map(|(asset, b)| (*asset, b.unsigned_abs()))
            .collect();
        if let Some((asset, _)) = flow.iter().find(|(_, g)| **g > ADMIT) {
            return Err(WriterError::refused(format!(
                "format 1 holds more {asset:?} than format 2 admits (2^125 in all)"
            )));
        }
        let zero = || ASSETS.iter().map(|a| (*a, 0)).collect();
        Ok(Self {
            limits: *terms.limits(),
            markets: None,
            terms: Box::new(terms),
            house: zero(),
            suspense: zero(),
            users,
            baseline,
            inflow: zero(),
            adjusted: zero(),
            flow,
            nonces: BTreeSet::new(),
            key_state: Box::default(),
            bindings: BTreeMap::new(),
            owners: BTreeMap::new(),
            houses: BTreeMap::new(),
            dispositions: HashMap::new(),
            debt: BTreeMap::new(),
            removals: HashMap::new(),
            credits_out: HashMap::new(),
            held: BTreeMap::new(),
            withdrawals: BTreeMap::new(),
            auth_times: BTreeMap::new(),
            client_ids: BTreeMap::new(),
            house_client_ids: BTreeMap::new(),
            executions: BTreeMap::new(),
            receipt_gas: BTreeMap::new(),
            gas_failures: BTreeMap::new(),
            carried: None,
            daily: BTreeMap::new(),
            exchange_daily: BTreeMap::new(),
            deposit_daily: BTreeMap::new(),
            net: BTreeMap::new(),
            outflow: BTreeMap::new(),
            cursors: HashMap::new(),
            cuts: BTreeMap::new(),
            reconciled: BTreeMap::new(),
            listed: 1,
        })
    }

    /// Every account a withdrawal hold or a debt names.
    pub(crate) fn custody_accounts(&self) -> BTreeSet<AccountId> {
        self.held
            .keys()
            .chain(self.debt.keys())
            .map(|(account, _)| *account)
            .collect()
    }

    /// B of the asset (section 4): U + F at the upgrade's parent, 0 after a format-2 launch.
    pub(crate) fn baseline(&self, asset: Asset) -> i128 {
        self.baseline.get(&asset).copied().unwrap_or(0)
    }

    /// The asset's house.
    pub(crate) fn house(&self, asset: Asset) -> i128 {
        self.house.get(&asset).copied().unwrap_or(0)
    }

    /// The assets the generation's terms let the faucet pay, if they list them (plan 1zb section
    /// 16, slice FA).
    pub(crate) fn faucet_assets(&self) -> Option<&[Asset]> {
        self.terms.faucet_assets()
    }

    /// Whether a `house_adjusted` or a `limits_changed` has used `nonce` (record format 2,
    /// section 4).
    pub(crate) fn nonce_used(&self, nonce: u128) -> bool {
        self.nonces.contains(&nonce)
    }

    /// Whether the terms list no asset for the faucet, which closes it (plan 1zb section 16,
    /// slice FA).
    pub(crate) fn faucet_closed(&self) -> bool {
        self.faucet_assets().is_some_and(<[Asset]>::is_empty)
    }

    /// Whether a faucet claim would be paid: the terms list an asset and the houses cover every
    /// credit of it (plan 1zb section 16, slice FA). An empty list closes the faucet.
    pub(crate) fn faucet_payable(&self) -> bool {
        let credits = faucet_credits(self.faucet_assets());
        !credits.is_empty() && self.covers(&credits)
    }

    /// Takes the generation's first record's terms, which a snapshot's limits in force and
    /// faucet list do not carry, keeping the limits in force these ledgers already hold
    /// (plan 1zb section 16, plan 1zzh V18.5).
    pub(crate) fn adopt_terms(&mut self, journal: &Custody) {
        *self.terms = journal.clone();
    }

    /// Whether the houses cover every credit.
    pub(crate) fn covers(&self, credits: &[Credit]) -> bool {
        credits
            .iter()
            .all(|c| self.house(c.asset) >= i128::from(c.amount))
    }

    /// Takes the credits from the houses.
    pub(crate) fn draw(&mut self, credits: &[Credit]) -> Result<(), WriterError> {
        for c in credits {
            let house = self.house.entry(c.asset).or_insert(0);
            *house = add(*house, i128::from(c.amount).saturating_neg())?;
        }
        Ok(())
    }

    /// Notes a change in the users' holdings of `asset`, from the balance records written.
    pub(crate) fn moved(&mut self, asset: Asset, by: i128) -> Result<(), WriterError> {
        let total = self.users.entry(asset).or_insert(0);
        *total = add(*total, by)?;
        Ok(())
    }

    /// Checks a `house_adjusted` against section 4 and the generation's terms, then moves the
    /// house by its amount. Nothing changes on a refusal.
    pub(crate) fn adjust(
        &mut self,
        event: &CustodyEvent,
        generation: Generation,
    ) -> Result<Asset, WriterError> {
        let CustodyEvent::HouseAdjusted {
            asset,
            amount,
            reason,
            nonce,
            ..
        } = event
        else {
            return Err(WriterError::refused("not a house_adjusted"));
        };
        self.verify_signed(event, generation)?;
        if self.nonces.contains(nonce) {
            return Err(WriterError::refused(
                "a nonce a house_adjusted or a limits_changed used before",
            ));
        }
        let allowed = match reason {
            AdjustReason::Loss => *amount < 0,
            AdjustReason::Gain => *amount > 0,
            AdjustReason::Seed => *amount > 0 && self.terms.rails().is_empty(),
        };
        if !allowed || amount.unsigned_abs() > self.ceiling(*asset) {
            return Err(WriterError::refused(
                "a loss is negative, a gain positive, and a seed positive and only without rails",
            ));
        }
        self.admit(*asset, amount.unsigned_abs())?;
        let house = add(self.house(*asset), *amount)?;
        let adjusted = add(self.adjusted.get(asset).copied().unwrap_or(0), *amount)?;
        self.house.insert(*asset, house);
        self.adjusted.insert(*asset, adjusted);
        self.nonces.insert(*nonce);
        self.flow_by(*asset, amount.unsigned_abs())?;
        if let Some(r) = self.reconciled.get_mut(asset) {
            r.adjusted_since = true;
        }
        Ok(*asset)
    }

    /// Checks a `limits_changed` against section 4 and the generation's terms, then puts its
    /// limits in force from the next record on. Nothing changes on a refusal.
    pub(crate) fn change_limits(
        &mut self,
        event: &CustodyEvent,
        generation: Generation,
    ) -> Result<(), WriterError> {
        let CustodyEvent::LimitsChanged { limits, nonce, .. } = event else {
            return Err(WriterError::refused("not a limits_changed"));
        };
        if limits.has_deposit_day() && !self.is_pilot_rules() {
            return Err(WriterError::refused(
                "a limits map with deposit_day exists only in a pilot-rules journal",
            ));
        }
        if self.limits.has_deposit_day() && !limits.has_deposit_day() {
            return Err(WriterError::refused(
                "a limits map cannot drop deposit_day once the journal has it",
            ));
        }
        self.verify_signed(event, generation)?;
        if self.nonces.contains(nonce) {
            return Err(WriterError::refused(
                "a nonce a house_adjusted or a limits_changed used before",
            ));
        }
        limits
            .check(self.terms.rails())
            .map_err(WriterError::refused)?;
        if self.is_pilot_rules() {
            check_pilot_limits_change(&self.terms, &self.limits, limits)?;
        }
        if **limits == self.limits {
            return Err(WriterError::refused(
                "a limits_changed equal to the limits in force and the next batch's markets",
            ));
        }
        self.limits = **limits;
        self.nonces.insert(*nonce);
        Ok(())
    }

    /// Opens a batch (record format 2, section 9): the market limits the next batch would open
    /// with come into force, and the engine's settings for them are returned.
    pub(crate) fn open_batch(&mut self) -> EngineConfig {
        self.markets = Some(self.limits.markets());
        self.config()
    }

    /// The engine's configuration under the market limits in force: rule version 1's while none
    /// are (section 9).
    pub(crate) fn config(&self) -> EngineConfig {
        self.markets
            .map_or_else(EngineConfig::spec1, |markets| EngineConfig {
                max_open_per_account: usize::try_from(markets.max_open).unwrap_or(usize::MAX),
                max_lots: Lots::new(markets.max_lots),
                min_price: Price::new(markets.min_price),
                max_price: Price::new(markets.max_price),
                max_value: markets.max_value,
                ..EngineConfig::spec1()
            })
    }

    /// The market limits in force: none before the first seal after an upgrade, whose open
    /// batch is rule version 1.
    pub(crate) const fn markets(&self) -> Option<MarketLimits> {
        self.markets
    }

    /// The market limits waiting for the next batch to open, if they differ from those in force.
    pub(crate) fn markets_next(&self) -> Option<MarketLimits> {
        let next = self.limits.markets();
        (self.markets != Some(next)).then_some(next)
    }

    fn ceiling(&self, asset: Asset) -> u128 {
        self.limits.get(asset).ceiling
    }

    /// The asset's net deposits N (section 3, "Net deposits").
    fn net(&self, asset: Asset) -> i128 {
        self.net.get(&asset).copied().unwrap_or(0)
    }

    /// Whether crediting `amount` of `asset` would take N past the asset's `net` in force; an
    /// amount past 2^126 always would.
    fn over_net(&self, asset: Asset, amount: Option<u128>) -> bool {
        match (self.limits.get(asset).net, amount) {
            (None, _) => false,
            (Some(cap), Some(a)) => i128::try_from(a)
                .ok()
                .and_then(|a| self.net(asset).checked_add(a))
                .is_none_or(|n| i128::try_from(cap).is_ok_and(|cap| n > cap)),
            (Some(_), None) => true,
        }
    }

    /// The asset's `deposit_day` in force (plan 1zs section 3.2): `None` in the four-key form and
    /// for a gas asset.
    fn deposit_day(&self, asset: Asset) -> Option<u128> {
        self.limits
            .deposit_days()
            .and_then(|days| days[asset_slot(asset)])
    }

    /// The UTC day a credit counts toward and the sum already there: the later of `day` and the
    /// day kept, with the kept sum when they are the same day. Days only move forward.
    fn deposit_day_sum(&self, account: AccountId, asset: Asset, day: u64) -> (u64, u128) {
        match self.deposit_daily.get(&(account, asset)) {
            Some(&(kept, sum)) if kept >= day => (kept, sum),
            _ => (day, 0),
        }
    }

    /// Whether crediting `amount` of `asset` to `account` would pass the `deposit_day` in force
    /// for the day the credit counts toward; an amount past 2^126 always would.
    fn over_deposit_day(
        &self,
        account: AccountId,
        asset: Asset,
        amount: Option<u128>,
        day: u64,
    ) -> bool {
        let Some(cap) = self.deposit_day(asset) else {
            return false;
        };
        let Some(amount) = amount else {
            return true;
        };
        let (_, sum) = self.deposit_day_sum(account, asset, day);
        sum.checked_add(amount).is_none_or(|sum| sum > cap)
    }

    /// Counts a credit of `amount` toward `account`'s day for `asset` while a `deposit_day` is in
    /// force; every pilot-rules journal launches with `deposit_day` in force (plan 1zs slice 15
    /// part 2a), so no credit precedes it.
    fn credited_today(
        &mut self,
        account: AccountId,
        asset: Asset,
        amount: u128,
        day: u64,
    ) -> Result<(), WriterError> {
        if !matches!(asset, Asset::Btc | Asset::Usdt) || self.deposit_day(asset).is_none() {
            return Ok(());
        }
        let (counted, sum) = self.deposit_day_sum(account, asset, day);
        let next = sum.checked_add(amount).ok_or_else(|| {
            WriterError::unexpected(format!("{asset:?}'s day's credited sum out of range"))
        })?;
        self.deposit_daily.insert((account, asset), (counted, next));
        Ok(())
    }

    fn net_by(&mut self, asset: Asset, by: i128) -> Result<(), WriterError> {
        let n = self.net.entry(asset).or_insert(0);
        *n = n.checked_add(by).ok_or_else(|| {
            WriterError::unexpected(format!("{asset:?}'s net deposits out of range"))
        })?;
        if *n == 0 {
            self.net.remove(&asset);
        }
        Ok(())
    }

    /// Checks section 4's equation for every asset: U + S + H + F = B + I - O + J. A hold
    /// stays in U; O is every live completion's and paid-twice record's amount and network fee.
    pub(crate) fn conserved(&self, fees: u128) -> Result<(), WriterError> {
        let of = |map: &BTreeMap<Asset, i128>, asset| map.get(&asset).copied().unwrap_or(0);
        for asset in ASSETS {
            let fee = if asset == Asset::Usdt {
                signed(fees)?
            } else {
                0
            };
            let held = add(
                add(
                    add(of(&self.users, asset), of(&self.suspense, asset))?,
                    self.house(asset),
                )?,
                fee,
            )?;
            let owed = add(
                add(
                    add(of(&self.baseline, asset), of(&self.inflow, asset))?,
                    of(&self.adjusted, asset),
                )?,
                of(&self.outflow, asset).saturating_neg(),
            )?;
            if held != owed {
                return Err(WriterError::unexpected(format!(
                    "{asset:?} is not conserved: users, suspense, house and fees hold {held}, B + I + J is {owed}"
                )));
            }
        }
        Ok(())
    }

    /// Checks that moving `amount` of `asset` into or out of its ledgers keeps the asset's
    /// gross flow G within [`ADMIT`]. G is the size of B plus every deposit and every house
    /// adjustment, losses too, each counted once with its sign removed. Each holding (an
    /// account's available plus reserved, the fee account, a house, a suspense) is money that
    /// came in or went out, and fills, fees, faucet claims and cancels only move it between
    /// holdings, so the holdings together, signs removed, come to at most G, and so does any sum
    /// of distinct holdings: none can carry an amount format 2 cannot write ("Number limits").
    pub(crate) fn admit(&self, asset: Asset, amount: u128) -> Result<(), WriterError> {
        let total = self
            .flow
            .get(&asset)
            .copied()
            .unwrap_or(0)
            .saturating_add(amount);
        if total > ADMIT {
            return Err(WriterError::refused(format!(
                "{asset:?}'s gross flow would pass what format 2 admits (2^125)"
            )));
        }
        Ok(())
    }

    fn flow_by(&mut self, asset: Asset, amount: u128) -> Result<(), WriterError> {
        let total = self.flow.entry(asset).or_insert(0);
        *total = total
            .checked_add(amount)
            .filter(|g| *g <= fbx_journal::AMOUNT_BOUND)
            .ok_or_else(|| {
                WriterError::unexpected(format!("{asset:?}'s gross flow passes 2^126"))
            })?;
        Ok(())
    }

    /// What `account` owes in `asset`: money a removed deposit took back that its free funds
    /// could not cover (section 3, "Debt").
    pub(crate) fn debt(&self, account: AccountId, asset: Asset) -> u128 {
        self.debt.get(&(account, asset)).copied().unwrap_or(0)
    }

    /// Whether `account` owes in any asset, and so is frozen (section 4, "The freeze").
    pub(crate) fn owes(&self, account: AccountId) -> bool {
        self.debt.keys().any(|(a, _)| *a == account)
    }

    /// Every account that owes a debt in some asset, once each, by id.
    pub(crate) fn debtors(&self) -> BTreeSet<AccountId> {
        self.debt.keys().map(|(account, _)| *account).collect()
    }

    /// Sets what `account` owes in `asset`; 0 clears it.
    pub(crate) fn set_debt(&mut self, account: AccountId, asset: Asset, amount: u128) {
        if amount == 0 {
            self.debt.remove(&(account, asset));
        } else {
            self.debt.insert((account, asset), amount);
        }
    }

    /// The position of the `deposit_removed` already journaled for `identity`'s `occurrence`, if
    /// any: a repeat answers it and writes nothing (section 4, "once per key").
    pub(crate) fn removed_at(&self, identity: &Identity, occurrence: u64) -> Option<Position> {
        self.removals.get(&(identity.clone(), occurrence)).copied()
    }

    /// Checks that `identity`'s disposition of `occurrence` is live and returns its kind and
    /// amount, so `deposit_removed` can reverse it (section 4, "Deposits"). Changes nothing.
    pub(crate) fn removal(
        &self,
        identity: &Identity,
        occurrence: u64,
    ) -> Result<(Kind, u128, Option<AccountId>), WriterError> {
        let d = self
            .dispositions
            .get(identity)
            .filter(|d| d.live && d.occurrence == occurrence)
            .ok_or_else(|| {
                WriterError::refused("no live disposition of that transfer and occurrence")
            })?;
        let amount = match d.kind {
            Kind::Foreign | Kind::Quarantined(..) => 0,
            Kind::Credited(..) | Kind::Suspense(..) | Kind::House(_) => units(identity)
                .ok_or_else(|| WriterError::unexpected("a live disposition past 2^126"))?,
        };
        Ok((d.kind, amount, d.credited_to))
    }

    /// The position of the `suspense_credited` already journaled for `identity`'s `occurrence`,
    /// if any: a repeat answers it and writes nothing.
    pub(crate) fn credited_out_at(&self, identity: &Identity, occurrence: u64) -> Option<Position> {
        self.credits_out
            .get(&(identity.clone(), occurrence))
            .copied()
    }

    /// Checks that `identity`'s disposition of `occurrence` is a live suspense entry no one has
    /// credited out yet, not a `wrong_asset` and not of a gas asset, and returns its asset and
    /// amount (section 4, "Deposits"). Changes nothing.
    pub(crate) fn credit_out_check(
        &self,
        identity: &Identity,
        occurrence: u64,
        account: AccountId,
        day: u64,
    ) -> Result<(Asset, u128), WriterError> {
        let d = self
            .dispositions
            .get(identity)
            .filter(|d| d.live && d.occurrence == occurrence)
            .ok_or_else(|| {
                WriterError::refused("no live disposition of that transfer and occurrence")
            })?;
        let Kind::Suspense(reason, asset) = d.kind else {
            return Err(WriterError::refused(
                "only a suspense entry is credited out",
            ));
        };
        if reason == SuspenseReason::WrongAsset {
            return Err(WriterError::refused(
                "a wrong_asset entry is never credited out",
            ));
        }
        if !matches!(asset, Asset::Btc | Asset::Usdt) {
            return Err(WriterError::refused(
                "a gas asset's entry is never credited to an account",
            ));
        }
        if d.credited_to.is_some() {
            return Err(WriterError::refused("the entry was credited out already"));
        }
        if self.is_pilot_rules() {
            if reason == SuspenseReason::UnknownOrigin {
                return Err(WriterError::refused(
                    "an unknown_origin entry is never credited",
                ));
            }
            if !matches!(
                reason,
                SuspenseReason::OverLimit | SuspenseReason::RailStopped
            ) || d.inventory_origin != Some(true)
            {
                return Err(WriterError::refused(
                    "in a mainnet journal only an over_limit or rail_stopped entry whose origin was active owner inventory at its position is credited out",
                ));
            }
        }
        let amount = units(identity)
            .ok_or_else(|| WriterError::unexpected("a suspense entry past 2^126"))?;
        if self.over_net(asset, Some(amount)) {
            return Err(WriterError::refused(
                "a credit out past the asset's net deposit cap",
            ));
        }
        if self.over_deposit_day(account, asset, Some(amount), day) {
            return Err(WriterError::refused(
                "a credit out past the receiving account's deposits for the UTC day",
            ));
        }
        Ok((asset, amount))
    }

    /// Books a credit out [`Self::credit_out_check`] checked: the entry leaves suspense for
    /// `account`, and its record answers any repeat.
    #[expect(
        clippy::too_many_arguments,
        reason = "the credit out folds the entry, its seat, its record and the day it counts on"
    )]
    pub(crate) fn credited_out(
        &mut self,
        identity: &Identity,
        occurrence: u64,
        account: AccountId,
        asset: Asset,
        amount: u128,
        position: Position,
        day: u64,
    ) -> Result<(), WriterError> {
        let less = i128::try_from(amount)
            .ok()
            .and_then(i128::checked_neg)
            .ok_or_else(|| WriterError::unexpected("a credit out of range"))?;
        let s = self.suspense.entry(asset).or_insert(0);
        *s = add(*s, less)?;
        self.net_by(asset, signed(amount)?)?;
        self.credited_today(account, asset, amount, day)?;
        if let Some(d) = self.dispositions.get_mut(identity) {
            d.credited_to = Some(account);
        }
        self.credits_out
            .insert((identity.clone(), occurrence), position);
        Ok(())
    }

    /// Books a removal [`Self::removal`] checked: the disposition is no longer live; suspense
    /// and house funding leave their ledgers; every removal of our asset leaves I and counts in
    /// G, a fact journaled while G stays within 2^126.
    pub(crate) fn removed(
        &mut self,
        identity: &Identity,
        occurrence: u64,
        kind: Kind,
        amount: u128,
        position: Position,
        credited_out: bool,
    ) -> Result<(), WriterError> {
        self.removals
            .insert((identity.clone(), occurrence), position);
        let less = i128::try_from(amount)
            .ok()
            .and_then(i128::checked_neg)
            .ok_or_else(|| WriterError::unexpected("a removal out of range"))?;
        let asset = match kind {
            Kind::Suspense(_, asset) => {
                if credited_out {
                    self.net_by(asset, less)?;
                } else {
                    let s = self.suspense.entry(asset).or_insert(0);
                    *s = add(*s, less)?;
                }
                Some(asset)
            }
            Kind::House(asset) => {
                let h = self.house.entry(asset).or_insert(0);
                *h = add(*h, less)?;
                Some(asset)
            }
            Kind::Credited(_, asset) => {
                self.net_by(asset, less)?;
                Some(asset)
            }
            Kind::Foreign | Kind::Quarantined(..) => None,
        };
        if let Some(asset) = asset {
            let i = self.inflow.entry(asset).or_insert(0);
            *i = add(*i, less)?;
            self.flow_by(asset, amount)?;
        }
        if let Some(d) = self.dispositions.get_mut(identity) {
            d.live = false;
        }
        Ok(())
    }

    /// What `account` holds for its withdrawals in `asset` (section 3, "Holds").
    pub(crate) fn held(&self, account: AccountId, asset: Asset) -> u128 {
        self.held.get(&(account, asset)).copied().unwrap_or(0)
    }

    /// The `withdrawal_requested` already journaled for the account's `client_id`, if any: a
    /// repeat answers it and writes nothing.
    pub(crate) fn requested_at(&self, account: AccountId, client_id: u64) -> Option<Position> {
        self.client_ids.get(&(account, client_id)).copied()
    }

    /// Checks a reuse of the account's `client_id` by the request call (spec 1o section 2,
    /// "Request"): the first request's position when its `rail`, `to` and `amount` are the same,
    /// a refusal when any differs, and `None` for a `client_id` the account has not used. A rule
    /// of the call, whatever the state is now; replay does not apply it. Changes nothing.
    pub(crate) fn reuse_check(
        &self,
        account: AccountId,
        client_id: u64,
        rail: &str,
        to: &str,
        amount: u128,
    ) -> Result<Option<Position>, WriterError> {
        let Some(first) = self.requested_at(account, client_id) else {
            return Ok(None);
        };
        let same = self
            .withdrawals
            .get(&first.seq())
            .is_some_and(|w| w.rail == rail && w.to == to && w.amount == amount);
        if same {
            Ok(Some(first))
        } else {
            Err(WriterError::refused_as(
                Reason::ClientId,
                "a client_id the account used with another rail, to or amount",
            ))
        }
    }

    /// Checks a withdrawal request of `amount` on the rail made on UTC `day` by an account
    /// whose free funds in the rail's asset are `available` (section 4): a `client_id` the
    /// journal can hold, the journal's rail of a user asset, an account that owes nothing, an
    /// amount from the rail's minimum to `available`, its completion keeping G within [`ADMIT`]
    /// (section 3, "Gross flow"), a day no earlier than the asset's newest request's, and the
    /// day's sums of the account's requests and of every account's, cancelled ones included,
    /// within the asset's `day` and `exchange_day` in force. Returns the asset; changes nothing.
    /// What `account` can still withdraw of `asset` on UTC `day` under the limits in force, as
    /// [`Self::request_check`] counts it: its own `day` less its requests of that day (a `null`
    /// `day` leaves nothing), and the exchange's `exchange_day` less every account's requests of
    /// that day, `None` when the exchange has none. Cancelled requests still count.
    pub(crate) fn day_left(
        &self,
        account: AccountId,
        asset: Asset,
        day: u64,
    ) -> (u128, Option<u128>) {
        let limits = self.limits.get(asset);
        let mine = same_day(self.daily.get(&(account, asset)).copied(), day);
        let all = same_day(self.exchange_daily.get(&asset).copied(), day);
        (
            limits.day.unwrap_or(0).saturating_sub(mine),
            limits.exchange_day.map(|cap| cap.saturating_sub(all)),
        )
    }

    /// The writer's cap usage for `account` and `asset` on UTC `day` (plan 1zb section 16.2, gap
    /// 4): the sums [`Self::request_check`] and [`Self::over_net`] hold, the house balance and the
    /// limits in force. Changes nothing.
    pub(crate) fn limits_usage(&self, account: AccountId, asset: Asset, day: u64) -> LimitsUsage {
        LimitsUsage {
            net: self.net(asset),
            daily: same_day(self.daily.get(&(account, asset)).copied(), day),
            exchange_daily: same_day(self.exchange_daily.get(&asset).copied(), day),
            credit: self.deposit_day_sum(account, asset, day).1,
            deposit_day: self.deposit_day(asset),
            house: self.house(asset),
            limits: self.limits.get(asset),
        }
    }

    pub(crate) fn request_check(
        &self,
        account: AccountId,
        rail: &str,
        amount: u128,
        client_id: u64,
        day: u64,
        available: u128,
    ) -> Result<Asset, WriterError> {
        self.require_enrolled(account)?;
        if client_id > MAX_JSON_INT {
            return Err(WriterError::refused("a client_id past 2^53 - 1"));
        }
        let minimum = self.rail(rail)?.minimum;
        let Some(asset @ (Asset::Btc | Asset::Usdt)) = rail_asset(rail) else {
            return Err(WriterError::refused(
                "a gas asset is never withdrawn by an account",
            ));
        };
        if self.owes(account) {
            return Err(WriterError::refused_as(
                Reason::Frozen,
                "frozen: the account owes a debt",
            ));
        }
        if amount < minimum {
            return Err(WriterError::refused("below the rail's minimum"));
        }
        if amount > available {
            return Err(WriterError::refused_as(
                Reason::Insufficient,
                "above the account's available",
            ));
        }
        self.admit(asset, amount)
            .map_err(|e| e.because(Reason::Limit))?;
        let (newest, everyone) = self.exchange_daily.get(&asset).copied().unwrap_or((day, 0));
        if day < newest {
            return Err(WriterError::refused_as(
                Reason::Clock,
                "a request on a UTC day before the asset's newest request's",
            ));
        }
        let limits = self.limits.get(asset);
        let sum = same_day(self.daily.get(&(account, asset)).copied(), day).saturating_add(amount);
        if sum > limits.day.unwrap_or(0) {
            return Err(WriterError::refused_as(
                Reason::Limit,
                "past the account's withdrawals of the asset for the UTC day",
            ));
        }
        let all = same_day(Some((newest, everyone)), day).saturating_add(amount);
        if limits.exchange_day.is_some_and(|cap| all > cap) {
            return Err(WriterError::refused_as(
                Reason::Limit,
                "past the exchange's withdrawals of the asset for the UTC day",
            ));
        }
        Ok(asset)
    }

    /// Books a request [`Self::request_check`] checked, journaled at `position`: its id is the
    /// position's sequence number, `amount` is held and counts toward the day.
    pub(crate) fn requested(
        &mut self,
        account: AccountId,
        event: &CustodyEvent,
        day: u64,
        position: Position,
    ) -> Result<(), WriterError> {
        let CustodyEvent::WithdrawalRequested {
            rail,
            to,
            amount,
            client_id,
            ..
        } = event
        else {
            return Err(WriterError::unexpected("not a withdrawal_requested"));
        };
        let (amount, client_id) = (*amount, *client_id);
        let asset = rail_asset(rail).ok_or_else(|| WriterError::unexpected("an unknown asset"))?;
        for sum in [
            self.daily.entry((account, asset)).or_insert((day, 0)),
            self.exchange_daily.entry(asset).or_insert((day, 0)),
        ] {
            let before = same_day(Some(*sum), day);
            *sum = (
                day,
                before
                    .checked_add(amount)
                    .ok_or_else(|| WriterError::unexpected("a day's sum out of range"))?,
            );
        }
        let held = self.held.entry((account, asset)).or_insert(0);
        *held = held
            .checked_add(amount)
            .ok_or_else(|| WriterError::unexpected("a hold out of range"))?;
        self.client_ids.insert((account, client_id), position);
        self.withdrawals.insert(
            position.seq(),
            Withdrawal {
                operation: Operation::Withdrawal,
                account,
                client_id,
                rail: rail.clone(),
                asset,
                to: to.clone(),
                amount,
                held: amount,
                state: State::Requested,
                attempts: BTreeMap::new(),
                authorized: BTreeMap::new(),
                broadcasts: Vec::new(),
                completions: Vec::new(),
                paid_twice: Vec::new(),
                failures: Vec::new(),
                resolutions: Vec::new(),
                touched: 0,
                reopenings: BTreeMap::new(),
            },
        );
        Ok(())
    }

    /// Checks a cancel by `account` of withdrawal `id` (section 4): the account's own
    /// withdrawal, still `requested`, or already cancelled, which a repeat answers. Changes
    /// nothing.
    pub(crate) fn cancel_check(&self, account: AccountId, id: u64) -> Result<Cancel, WriterError> {
        let w = self
            .withdrawals
            .get(&id)
            .filter(|w| w.account == account)
            .ok_or_else(|| {
                WriterError::refused_as(
                    Reason::NoWithdrawal,
                    "no withdrawal of the account with that id",
                )
            })?;
        match w.state {
            State::Requested if w.authorized.is_empty() => Ok(Cancel::New(w.asset, w.held)),
            State::Requested => Err(WriterError::refused("a cancel after an authorization")),
            State::Cancelled(first) => Ok(Cancel::Repeat(first)),
            State::Sending
            | State::InFlight
            | State::Completed
            | State::Failed
            | State::Ambiguous => Err(WriterError::refused_as(
                Reason::NotRequested,
                "a cancel of a withdrawal no longer requested",
            )),
        }
    }

    pub(crate) fn withdrawal_account(&self, id: u64) -> Result<AccountId, WriterError> {
        Ok(self.withdrawal(id)?.account)
    }

    pub(crate) fn check_fence(&self, fence: u64) -> Result<(), WriterError> {
        if fence < self.key_state.highest_fence {
            return Err(WriterError::refused("stale fence"));
        }
        Ok(())
    }

    /// The journaled `attempt_authorized` of the withdrawal's attempt, matched on its terms
    /// alone (spec 1o section 3, `authorize`): `None` when there is none, its position and
    /// fence when the terms are the same.
    ///
    /// # Errors
    ///
    /// Refuses other terms for a journaled `(id, attempt)`.
    pub(crate) fn authorized_repeat(
        &self,
        id: u64,
        attempt: u64,
        terms: (&str, &str, &str, &fbx_journal::InputsOrNonce),
    ) -> Result<Option<(Position, u64)>, WriterError> {
        let Some(first) = self
            .withdrawals
            .get(&id)
            .and_then(|w| w.authorized.get(&attempt))
        else {
            return Ok(None);
        };
        if (
            first.kind.as_str(),
            first.destination.as_str(),
            first.amount.as_str(),
            &first.input,
        ) == terms
        {
            Ok(Some((first.position, first.fence)))
        } else {
            Err(WriterError::refused(
                "other terms for a journaled authorization",
            ))
        }
    }

    fn withdrawal(&self, id: u64) -> Result<&Withdrawal, WriterError> {
        self.withdrawals
            .get(&id)
            .ok_or_else(|| WriterError::refused("no withdrawal with that id"))
    }

    fn withdrawal_mut(&mut self, id: u64) -> Result<&mut Withdrawal, WriterError> {
        let w = self
            .withdrawals
            .get_mut(&id)
            .ok_or_else(|| WriterError::unexpected("a step of no withdrawal"))?;
        w.touched = w
            .touched
            .checked_add(1)
            .ok_or_else(|| WriterError::unexpected("withdrawal touch count out of range"))?;
        Ok(w)
    }

    /// The position of the journaled `withdrawal_prepared` of `attempt` of withdrawal `id`, if
    /// the journal holds one.
    pub(crate) fn preparation_of(&self, id: u64, attempt: u64) -> Option<Position> {
        self.withdrawals
            .get(&id)?
            .attempts
            .get(&attempt)
            .map(|a| a.prepared)
    }

    /// Checks a `withdrawal_prepared` of withdrawal `id` (section 4): one past its last attempt,
    /// from `requested` only a `send` as attempt 1, from `in_flight` any kind, from `sending`
    /// only after the current attempt's newest broadcast was refused, and from `ambiguous` only
    /// a pilot-rules cancel or a recovery preparation (plan 1zzc). A repeat of a journaled
    /// (id, attempt) answers it. Changes nothing.
    pub(crate) fn prepare_check(
        &self,
        id: u64,
        attempt: u64,
        kind: AttemptKind,
    ) -> Result<Step, WriterError> {
        let at = self
            .key_state
            .last_record_time
            .unwrap_or_else(|| UtcMicros::new(0));
        let w = self.withdrawal(id)?;
        if let Some(a) = w.attempts.get(&attempt) {
            return Ok(Step::Repeat(a.prepared));
        }
        let mainnet_cancel = self.is_pilot_rules() && kind == AttemptKind::Cancel;
        let recovery = self.is_recovery_preparation(id, w, attempt, kind, at);
        if !recovery {
            if self.paused(w.asset) && !mainnet_cancel {
                return Err(WriterError::refused("an attempt on a paused asset's rail"));
            }
            if !mainnet_cancel && self.flagged(&w.rail, RailFlag::Paused) {
                return Err(WriterError::refused("an attempt on a paused rail"));
            }
        }
        let newest = w.attempts.keys().next_back().copied().unwrap_or(0);
        if (!self.is_pilot_rules() && newest.checked_add(1) != Some(attempt))
            || (self.is_pilot_rules()
                && !recovery
                && w.authorized.keys().next_back().copied() != Some(attempt))
        {
            return Err(WriterError::refused(
                "an attempt that is not one past the withdrawal's last",
            ));
        }
        let allowed = match w.state {
            State::Requested => {
                (kind == AttemptKind::Send && attempt == 1) || (mainnet_cancel && attempt > 1)
            }
            State::Sending => recovery || mainnet_cancel || may_prepare(w),
            State::InFlight => true,
            State::Ambiguous => recovery || mainnet_cancel,
            State::Cancelled(_) | State::Completed | State::Failed => false,
        };
        if !allowed {
            return Err(WriterError::refused(
                "an attempt the withdrawal's state does not take",
            ));
        }
        Ok(Step::New(w.account))
    }

    /// The longest an authorized send or bump may wait for its preparation, in microseconds.
    fn unprepared_max_micros() -> u64 {
        u64::try_from(fbx_budget::UNPREPARED_MAX.as_micros()).unwrap_or(u64::MAX)
    }

    /// Authorization `attempt`'s age at `at`: the later of its high-water time and `at`, less
    /// its own time. Never negative (plan 1zs section 2.4).
    fn attempt_age(&self, id: u64, attempt: u64, at: UtcMicros) -> u64 {
        let Some((time, high)) = self.auth_times.get(&(id, attempt)).copied() else {
            return 0;
        };
        high.max(at).get().saturating_sub(time.get())
    }

    /// Whether authorization `attempt` is an unprepared send or bump past its age (plan 1zs
    /// R1): the writer's `prepare_event_check` and replay both refuse its preparation.
    fn authorization_expired(&self, id: u64, w: &Withdrawal, attempt: u64, at: UtcMicros) -> bool {
        !w.is_house_operation()
            && w.authorized.get(&attempt).is_some_and(|a| {
                (a.kind == "send" || a.kind == "bump")
                    && ((!w.attempts.contains_key(&attempt)
                        && self.attempt_age(id, attempt, at) > Self::unprepared_max_micros())
                        || self.attempt_is_recovery(id, w, attempt))
            })
    }

    /// Whether the withdrawal has any authorization R1 expired (plan 1zs R2, R3).
    fn expired_attempt(&self, id: u64, w: &Withdrawal, at: UtcMicros) -> bool {
        w.authorized
            .keys()
            .any(|n| self.authorization_expired(id, w, *n, at))
    }

    /// R2 (plan 1zs): while a withdrawal has an attempt R1 expired, only a cancel is authorized.
    fn refuse_after_expiry(
        &self,
        id: u64,
        w: &Withdrawal,
        kind: &str,
        time: UtcMicros,
    ) -> Result<(), WriterError> {
        if !w.is_house_operation() && kind != "cancel" && self.expired_attempt(id, w, time) {
            return Err(WriterError::refused(
                "an authorized attempt after an expired attempt: only a cancel",
            ));
        }
        Ok(())
    }

    /// The live authorizations' distinct nonces on an Ethereum rail (plan 1zs R1x, two live
    /// nonces).
    fn live_nonces(&self, id: u64, w: &Withdrawal) -> BTreeSet<u64> {
        w.authorized
            .iter()
            .filter(|(n, _)| self.live(id, w, **n))
            .filter_map(|(_, a)| match &a.input {
                fbx_journal::InputsOrNonce::Nonce(nonce) => Some(*nonce),
                fbx_journal::InputsOrNonce::Outpoints(_) => None,
            })
            .collect()
    }

    /// Whether `attempt` is a preparation R1x takes (plan 1zs section 2.4): an expired one while
    /// the withdrawal's rail is paused and it has only one live nonce (always on Bitcoin), or,
    /// from `ambiguous` in a pilot-rules journal, any live authorized send or bump not yet
    /// prepared, whatever its age, the rail's flags and the other live nonces (plan 1zzc): its
    /// final completion or failed execution is then recorded as a prepared attempt's would be,
    /// and a failed execution leaves the withdrawal ambiguous until every other nonce is dead.
    /// In both the withdrawal has no live completion.
    fn recovery_allowed(&self, id: u64, w: &Withdrawal, attempt: u64, at: UtcMicros) -> bool {
        let expired = self.authorization_expired(id, w, attempt, at)
            && self.flagged(&w.rail, RailFlag::Paused);
        let ambiguous = w.state == State::Ambiguous
            && self.is_pilot_rules()
            && !w.attempts.contains_key(&attempt)
            && w.authorized
                .get(&attempt)
                .is_some_and(|a| a.kind == "send" || a.kind == "bump")
            && self.live(id, w, attempt);
        let one_nonce = bitcoin_rail(&w.rail) || self.live_nonces(id, w).len() <= 1;
        ((expired && one_nonce) || ambiguous)
            && !w.is_house_operation()
            && !w.completions.iter().any(|o| o.ended.is_none())
    }

    /// Whether `kind` is a recovery preparation of `attempt` (plan 1zs R1x): an R1x preparation
    /// when it is a send or bump that the withdrawal's age expired.
    fn is_recovery_preparation(
        &self,
        id: u64,
        w: &Withdrawal,
        attempt: u64,
        kind: AttemptKind,
        at: UtcMicros,
    ) -> bool {
        kind != AttemptKind::Cancel && self.recovery_allowed(id, w, attempt, at)
    }

    /// Whether `event` is a recovery preparation of its withdrawal at `time` (plan 1zs R1x).
    pub(crate) fn recovery_preparation(
        &self,
        event: &CustodyEvent,
        time: UtcMicros,
    ) -> Result<bool, WriterError> {
        if !self.is_pilot_rules() {
            return Ok(false);
        }
        let CustodyEvent::Pilot(pilot) = event else {
            return Ok(false);
        };
        let fbx_journal::PilotEvent::Prepared { base, .. } = pilot.as_ref() else {
            return Ok(false);
        };
        let CustodyEvent::WithdrawalPrepared {
            id, attempt, kind, ..
        } = base.as_ref()
        else {
            return Ok(false);
        };
        let w = self.withdrawal(*id)?;
        Ok(self.is_recovery_preparation(*id, w, *attempt, *kind, time))
    }

    /// Whether any open withdrawal on `rail` has an attempt R1 expired at `at` (plan 1zs R3).
    pub(crate) fn rail_expired(&self, rail: &str, at: UtcMicros) -> bool {
        self.withdrawals.iter().any(|(id, w)| {
            w.rail == rail
                && !w.is_house_operation()
                && w.is_open()
                && self.expired_attempt(*id, w, at)
        })
    }

    /// Whether `attempt` was prepared as a recovery preparation (plan 1zs section 2.4): its
    /// authorization's high-water time stopped past its age, so its bytes are never broadcast.
    fn attempt_is_recovery(&self, id: u64, w: &Withdrawal, attempt: u64) -> bool {
        !w.is_house_operation()
            && w.attempts.contains_key(&attempt)
            && w.authorized.get(&attempt).is_some_and(|a| {
                (a.kind == "send" || a.kind == "bump")
                    && self
                        .auth_times
                        .get(&(id, attempt))
                        .is_some_and(|(time, high)| {
                            high.get().saturating_sub(time.get()) > Self::unprepared_max_micros()
                        })
            })
    }

    /// Checks that a mainnet repeat of a journaled (id, attempt) preparation carries the first
    /// record's terms (section 4, "Preparation"); a repeat with different terms is refused.
    /// Changes nothing.
    pub(crate) fn prepare_repeat_check(&self, event: &CustodyEvent) -> Result<(), WriterError> {
        if !self.is_pilot_rules() {
            return Ok(());
        }
        let (base, _) = mainnet_preparation(event)?;
        let CustodyEvent::WithdrawalPrepared {
            id,
            attempt,
            kind,
            change,
            expiry,
            network_fee,
            tx,
            txid,
        } = base
        else {
            return Err(WriterError::refused("not a preparation"));
        };
        let w = self.withdrawal(*id)?;
        let first = w
            .attempts
            .get(attempt)
            .ok_or_else(|| WriterError::refused("no such preparation"))?;
        if first.kind != *kind
            || first.tx != *tx
            || first.txid != *txid
            || first.change != *change
            || first.network_fee != *network_fee
            || first.expiry != *expiry
        {
            return Err(WriterError::refused(
                "a repeat preparation with different terms",
            ));
        }
        Ok(())
    }

    /// Checks a mainnet `withdrawal_prepared`'s current fence, newest authorization, destination
    /// inventory and signed terms (section 4, "Preparation"). Changes nothing.
    pub(crate) fn prepare_event_check(
        &self,
        event: &CustodyEvent,
        time: UtcMicros,
    ) -> Result<(), WriterError> {
        if !self.is_pilot_rules() {
            return Ok(());
        }
        let (base, fence) = mainnet_preparation(event)?;
        self.check_fence(fence)?;
        let CustodyEvent::WithdrawalPrepared {
            id,
            attempt,
            kind,
            change,
            network_fee,
            tx,
            txid,
            ..
        } = base
        else {
            return Err(WriterError::refused("not a preparation"));
        };
        let w = self.withdrawal(*id)?;
        let auth = w
            .authorized
            .get(attempt)
            .ok_or_else(|| WriterError::refused("not newest authorization"))?;
        let kind_name = match kind {
            AttemptKind::Send => "send",
            AttemptKind::Bump => "bump",
            AttemptKind::Cancel => "cancel",
        };
        if auth.kind != kind_name {
            return Err(WriterError::refused("authorization kind differs"));
        }
        let expired = self.authorization_expired(*id, w, *attempt, time);
        let recovery = self.is_recovery_preparation(*id, w, *attempt, *kind, time);
        if expired && !recovery {
            return Err(WriterError::refused(
                "a send or bump prepared more than 60 minutes after its authorization",
            ));
        }
        if w.authorized.keys().next_back() != Some(attempt) && !recovery {
            return Err(WriterError::refused("not newest authorization"));
        }
        if *kind != AttemptKind::Cancel
            && !w.is_house_operation()
            && !expired
            && !recovery
            && !self.active_wallet(&w.rail, &w.to, time)
        {
            return Err(WriterError::refused(
                "preparation destination is not an active owner wallet",
            ));
        }
        if bitcoin_rail(&w.rail) {
            self.bitcoin_terms(w, auth, *kind, *change, tx, txid)
        } else {
            self.ethereum_terms(w, auth, *kind, *network_fee, tx, txid)?;
            if *kind == AttemptKind::Cancel
                && let Operation::Sweep { source } = &w.operation
            {
                self.seat_covers(&w.rail, source, *network_fee)?;
            }
            Ok(())
        }
    }

    /// Checks the signed bytes of an Ethereum preparation against its authorization's terms
    /// (section 4, "Preparation"): the chain id is the rail network's and the token the rail's
    /// (plan 1zr section 3), and its signer is the operation's sender (plan 1zr check 5a).
    /// Changes nothing.
    fn ethereum_terms(
        &self,
        w: &Withdrawal,
        auth: &Authorization,
        kind: AttemptKind,
        network_fee: u128,
        tx: &[u8],
        txid: &[u8; 32],
    ) -> Result<(), WriterError> {
        let amount = auth.amount.parse::<u128>().map_err(WriterError::refused)?;
        let parsed = fbx_journal::ethereum_transaction_on_any_chain(tx)
            .ok_or_else(|| WriterError::refused("invalid Ethereum transaction"))?;
        if chain_id(network(&w.rail)).map(num_bigint::BigUint::from)
            != Some(parsed.chain_id.clone())
        {
            return Err(WriterError::refused("the chain id is the rail network's"));
        }
        let sender = self
            .sender(w)
            .ok_or_else(|| WriterError::refused("authorization resource or house address"))?;
        if parsed
            .signer
            .map(|signer| format!("0x{}", hex(&signer)))
            .as_deref()
            != Some(sender)
        {
            return Err(WriterError::refused(
                "an Ethereum preparation's signer is the operation's sender",
            ));
        }
        let fbx_journal::InputsOrNonce::Nonce(nonce) = auth.input else {
            return Err(WriterError::refused("wrong authorization nonce"));
        };
        let destination = auth
            .destination
            .strip_prefix("0x")
            .ok_or_else(|| WriterError::refused("invalid destination"))?;
        let token = self
            .rail(&w.rail)?
            .token
            .as_deref()
            .and_then(|token| token.strip_prefix("0x"));
        let (to, value, data) = match (&w.operation, kind) {
            (_, AttemptKind::Cancel) => (destination.to_owned(), 0, String::new()),
            (Operation::TopUp { .. }, _) => (destination.to_owned(), amount, String::new()),
            (Operation::Withdrawal | Operation::Sweep { .. }, _) => {
                let token = token
                    .filter(|token| hex(&parsed.to) == *token)
                    .ok_or_else(|| WriterError::refused("the token is the rail's"))?;
                (
                    token.to_owned(),
                    0,
                    format!("a9059cbb{destination:0>64}{amount:064x}"),
                )
            }
        };
        let pays =
            hex(&parsed.to) == to && parsed.value == value.into() && hex(&parsed.data) == data;
        if !pays && w.is_house_operation() {
            return Err(WriterError::refused(
                "a house operation's transaction pays only our own address",
            ));
        }
        if !pays
            || parsed.nonce != nonce.into()
            || parsed.fee != network_fee.into()
            || parsed.txid != hex(txid)
        {
            return Err(WriterError::refused("Ethereum signed terms differ"));
        }
        Ok(())
    }

    /// The address that signs an operation's transactions: a sweep's source, the seat address
    /// it moves USDT from; else the first house address of its rail, or of its network (plan
    /// 1zr section 4, "House operation"). A pilot-rules network has one house address, on both
    /// its rails.
    fn sender<'a>(&'a self, w: &'a Withdrawal) -> Option<&'a str> {
        if let Operation::Sweep { source } = &w.operation {
            return Some(source.as_str());
        }
        let first = |on_rail: bool| {
            self.houses
                .iter()
                .filter(|((rail, _), _)| {
                    if on_rail {
                        *rail == w.rail
                    } else {
                        network(rail) == network(&w.rail)
                    }
                })
                .min_by_key(|(_, at)| at.seq())
                .map(|((_, address), _)| address.as_str())
        };
        first(true).or_else(|| first(false))
    }

    /// The highest nonce the sender of `w` consumed on its network by a live completion,
    /// paid-twice record, resolution, failed execution or failure spender that is one of our
    /// prepared attempts (plan 1zr check 5).
    fn consumed(&self, w: &Withdrawal) -> Option<u64> {
        let sender = self.sender(w);
        self.withdrawals
            .iter()
            .filter(|(_, o)| network(&o.rail) == network(&w.rail) && self.sender(o) == sender)
            .flat_map(|(id, o)| self.consumed_by(*id, o, &crate::encoding4::Unread))
            .max()
    }

    /// The nonces operation `id` consumed: those of its attempts with a live completion,
    /// paid-twice record, resolution or failed execution, or among a live failure's spenders.
    /// A spender is found in an index of the operation's attempts by txid, built once, where the
    /// lowest-numbered attempt with a txid wins, as a scan from the front finds it; each attempt
    /// indexed and each spender looked up is reported to `reads`.
    fn consumed_by<R: crate::encoding4::Reads>(
        &self,
        id: u64,
        o: &Withdrawal,
        reads: &R,
    ) -> Vec<u64> {
        let mut by_txid: BTreeMap<[u8; 32], u64> = BTreeMap::new();
        if o.failures.iter().any(|f| f.ended.is_none()) {
            reads.read(o.attempts.len());
            for (n, a) in &o.attempts {
                by_txid.entry(a.txid).or_insert(*n);
            }
        }
        let executed = self
            .executions
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|e| e.ended.is_none())
            .map(|e| e.attempt);
        let outcomes = o
            .completions
            .iter()
            .chain(&o.paid_twice)
            .filter(|e| e.ended.is_none())
            .map(|e| e.attempt);
        let resolutions = o
            .resolutions
            .iter()
            .filter(|r| r.ended.is_none())
            .map(|r| r.attempt);
        let spenders = o
            .failures
            .iter()
            .filter(|f| f.ended.is_none())
            .flat_map(|f| f.proof.iter().flat_map(|p| p.spenders.iter()))
            .filter_map(|s| {
                reads.read(1);
                by_txid.get(&s.txid).copied()
            });
        outcomes
            .chain(resolutions)
            .chain(executed)
            .chain(spenders)
            .filter_map(|n| match o.authorized.get(&n)?.input {
                fbx_journal::InputsOrNonce::Nonce(nonce) => Some(nonce),
                fbx_journal::InputsOrNonce::Outpoints(_) => None,
            })
            .collect()
    }

    /// Checks the signed bytes of a Bitcoin preparation (section 4, "Preparation"): one whole
    /// transaction with the house wallet's signed shape (plan 1zs section 2.5), spending exactly
    /// the authorized outpoints, paying the destination the amount (a cancel: only the
    /// destination), any change to a house address of the rail, and with the journaled txid.
    /// Changes nothing.
    fn bitcoin_terms(
        &self,
        w: &Withdrawal,
        auth: &Authorization,
        kind: AttemptKind,
        change: Option<u64>,
        tx: &[u8],
        txid: &[u8; 32],
    ) -> Result<(), WriterError> {
        let amount = auth.amount.parse::<u128>().map_err(WriterError::refused)?;
        let parsed = fbx_journal::bitcoin_transaction(tx)
            .ok_or_else(|| WriterError::refused("invalid Bitcoin transaction"))?;
        fbx_journal::bitcoin_shape(tx).map_err(WriterError::refused)?;
        let fbx_journal::InputsOrNonce::Outpoints(points) = &auth.input else {
            return Err(WriterError::refused("wrong authorization input"));
        };
        let mut inputs: Vec<_> = parsed
            .inputs
            .iter()
            .map(|i| (i.txid.clone(), i.vout))
            .collect();
        inputs.sort();
        let authorized: Vec<_> = points.iter().map(|i| (i.txid.clone(), i.vout)).collect();
        let paid: Vec<_> = parsed
            .outputs
            .iter()
            .enumerate()
            .filter(|(_, o)| {
                fbx_journal::bitcoin_script_address_on(&o.script, network(&w.rail)).as_deref()
                    == Some(auth.destination.as_str())
            })
            .map(|(i, _)| i)
            .collect();
        let valid_outputs = if kind == AttemptKind::Cancel {
            paid.len() == parsed.outputs.len() && change.is_none()
        } else {
            let others: Vec<_> = (0..parsed.outputs.len())
                .filter(|i| !paid.contains(i))
                .collect();
            let wanted: Vec<_> = change
                .map(|c| usize::try_from(c).map_err(WriterError::refused))
                .transpose()?
                .into_iter()
                .collect();
            paid.len() == 1
                && u128::from(parsed.outputs[paid[0]].value) == amount
                && others == wanted
                && wanted.first().is_none_or(|i| {
                    fbx_journal::bitcoin_script_address_on(
                        &parsed.outputs[*i].script,
                        network(&w.rail),
                    )
                    .is_some_and(|a| self.houses.contains_key(&(w.rail.clone(), a)))
                })
        };
        if inputs != authorized || !valid_outputs || parsed.txid != hex(txid) {
            return Err(WriterError::refused("Bitcoin signed terms differ"));
        }
        Ok(())
    }

    /// Books an attempt [`Self::prepare_check`] checked, journaled at `position`: the withdrawal
    /// is `sending`, except that one `ambiguous` stays so, its hold and live failure kept (plan
    /// 1zzc).
    pub(crate) fn prepared(
        &mut self,
        event: &CustodyEvent,
        position: Position,
    ) -> Result<(), WriterError> {
        let base = match event {
            CustodyEvent::WithdrawalPrepared { .. } => event,
            CustodyEvent::Pilot(pilot) => match pilot.as_ref() {
                fbx_journal::PilotEvent::Prepared { base, .. } => base.as_ref(),
                fbx_journal::PilotEvent::Kind(_)
                | fbx_journal::PilotEvent::Deposit { .. }
                | fbx_journal::PilotEvent::HouseAddress { .. }
                | fbx_journal::PilotEvent::Zr(_)
                | fbx_journal::PilotEvent::Authorized { .. } => {
                    return Err(WriterError::unexpected("not a withdrawal_prepared"));
                }
            },
            CustodyEvent::DepositAddress { .. }
            | CustodyEvent::HouseAddress { .. }
            | CustodyEvent::HouseFunded { .. }
            | CustodyEvent::ForeignReceived { .. }
            | CustodyEvent::DepositQuarantined { .. }
            | CustodyEvent::DepositCredited { .. }
            | CustodyEvent::DepositSuspense { .. }
            | CustodyEvent::DepositRemoved { .. }
            | CustodyEvent::SuspenseCredited { .. }
            | CustodyEvent::WithdrawalRequested { .. }
            | CustodyEvent::WithdrawalCancelled { .. }
            | CustodyEvent::WithdrawalSent { .. }
            | CustodyEvent::WithdrawalBroadcast { .. }
            | CustodyEvent::WithdrawalCompleted { .. }
            | CustodyEvent::WithdrawalReopened { .. }
            | CustodyEvent::WithdrawalPaidTwice { .. }
            | CustodyEvent::WithdrawalPaidTwiceReversed { .. }
            | CustodyEvent::WithdrawalFailed { .. }
            | CustodyEvent::WithdrawalFailureReversed { .. }
            | CustodyEvent::HouseAdjusted { .. }
            | CustodyEvent::LimitsChanged { .. }
            | CustodyEvent::CustodyCursor { .. }
            | CustodyEvent::KeyCreated { .. }
            | CustodyEvent::KeyScopesChanged { .. }
            | CustodyEvent::KeyRevoked { .. }
            | CustodyEvent::Reconciliation { .. } => {
                return Err(WriterError::unexpected("not a withdrawal_prepared"));
            }
        };
        let CustodyEvent::WithdrawalPrepared {
            id,
            attempt,
            kind,
            change,
            expiry,
            network_fee,
            tx,
            txid,
        } = base
        else {
            return Err(WriterError::unexpected("not a withdrawal_prepared"));
        };
        if let CustodyEvent::Pilot(pilot) = event
            && let fbx_journal::PilotEvent::Prepared { fence, .. } = pilot.as_ref()
        {
            self.check_fence(*fence)?;
            self.key_state.highest_fence = *fence;
        }
        let w = self.withdrawal_mut(*id)?;
        w.attempts.insert(
            *attempt,
            Attempt {
                kind: *kind,
                tx: tx.clone(),
                txid: *txid,
                network_fee: *network_fee,
                change: *change,
                expiry: *expiry,
                prepared: position,
                sent: None,
                broadcasts: Vec::new(),
            },
        );
        if w.state != State::Ambiguous {
            w.state = State::Sending;
        }
        Ok(())
    }

    /// Checks a `withdrawal_sent` (section 4): from `sending`, naming the newest prepared attempt
    /// not yet sent, with its `txid`. A repeat of a journaled (id, attempt) answers it. Changes
    /// nothing.
    pub(crate) fn sent_check(
        &self,
        id: u64,
        attempt: u64,
        txid: &[u8; 32],
    ) -> Result<Step, WriterError> {
        let w = self.withdrawal(id)?;
        if self.attempt_is_recovery(id, w, attempt) {
            return Err(WriterError::refused("a recovery preparation is never sent"));
        }
        if let Some(first) = w.attempts.get(&attempt).and_then(|a| a.sent) {
            return Ok(Step::Repeat(first));
        }
        let newest_unsent = w
            .attempts
            .iter()
            .rev()
            .find(|(_, a)| a.sent.is_none())
            .map(|(n, _)| *n);
        if w.state != State::Sending || newest_unsent != Some(attempt) {
            return Err(WriterError::refused(
                "a sent from sending naming the newest prepared attempt not yet sent",
            ));
        }
        if w.attempts.get(&attempt).is_none_or(|a| a.txid != *txid) {
            return Err(WriterError::refused(
                "a sent whose txid is not its attempt's",
            ));
        }
        Ok(Step::New(w.account))
    }

    /// Books a sent [`Self::sent_check`] checked, journaled at `position`.
    pub(crate) fn sent(
        &mut self,
        id: u64,
        attempt: u64,
        position: Position,
    ) -> Result<(), WriterError> {
        let w = self.withdrawal_mut(id)?;
        let a = w
            .attempts
            .get_mut(&attempt)
            .ok_or_else(|| WriterError::unexpected("a sent of no attempt"))?;
        a.sent = Some(position);
        w.state = State::InFlight;
        Ok(())
    }

    /// Checks a `withdrawal_broadcast` (section 4): after its attempt's `withdrawal_prepared`, in
    /// any state. A paused rail refuses a broadcast other than a cancel's or one for an attempt
    /// with an earlier `broadcast` result. Returns the withdrawal's account; changes nothing.
    pub(crate) fn broadcast_check(&self, id: u64, attempt: u64) -> Result<AccountId, WriterError> {
        let w = self.withdrawal(id)?;
        if self.attempt_is_recovery(id, w, attempt) {
            return Err(WriterError::refused(
                "a recovery preparation is never broadcast",
            ));
        }
        let Some(prepared) = w.attempts.get(&attempt) else {
            return Err(WriterError::refused(
                "a broadcast before its attempt's withdrawal_prepared",
            ));
        };
        let broadcast = prepared
            .broadcasts
            .iter()
            .any(|(result, _)| *result == BroadcastResult::Broadcast);
        if self.flagged(&w.rail, RailFlag::Paused)
            && prepared.kind != AttemptKind::Cancel
            && !broadcast
        {
            return Err(WriterError::refused(
                "a broadcast on a paused rail before one was broadcast",
            ));
        }
        Ok(w.account)
    }

    pub(crate) fn broadcast_retry(
        &self,
        id: u64,
        attempt: u64,
        result: BroadcastResult,
    ) -> Option<Position> {
        self.is_pilot_rules()
            .then(|| self.key_state.broadcast_positions.get(&(id, attempt)))
            .flatten()
            .filter(|(old, _)| *old == result)
            .map(|(_, position)| *position)
    }

    /// Books a broadcast [`Self::broadcast_check`] checked.
    pub(crate) fn broadcast(
        &mut self,
        id: u64,
        attempt: u64,
        result: BroadcastResult,
        reason: Option<String>,
        position: Position,
    ) -> Result<(), WriterError> {
        self.key_state
            .broadcast_positions
            .insert((id, attempt), (result, position));
        let w = self.withdrawal_mut(id)?;
        w.broadcasts.push((attempt, result, reason.clone()));
        w.attempts
            .get_mut(&attempt)
            .ok_or_else(|| WriterError::unexpected("a broadcast of no attempt"))?
            .broadcasts
            .push((result, reason));
        Ok(())
    }

    fn settles(w: &Withdrawal, network_fee: u128) -> Result<Settles, WriterError> {
        Ok(Settles {
            account: w.account,
            asset: w.asset,
            amount: if w.is_house_operation() { 0 } else { w.amount },
            coin: fee_coin(&w.rail)?,
            network_fee,
        })
    }

    /// Books both operators' `attempt_resolved` (record format 2, "Resolution"; plan 1zr check
    /// 8). In record format 2's form, `receipt` `None`, it names a USDT/ethereum withdrawal and
    /// books the attempt's prepared bound. In plan 1zr's form it carries the receipt's gas and
    /// network fee and names any operation on an Ethereum rail: the attempt must have no live
    /// completion, paid-twice record, resolution or failed execution, and the fee its gas within
    /// the attempt's terms; `paid` books as a completion and `not_paid` as a failed execution,
    /// each with that fee. The receipt's gas is kept, at the prepared bound too, so a snapshot
    /// carries it (plan 1zs slice 15 part 3, row 39). In a pilot-rules journal a `not_paid` of an
    /// `ambiguous` withdrawal is refused, so the writer and replay both refuse it (plan 1zzc).
    #[expect(
        clippy::too_many_arguments,
        reason = "a resolution's record fields, as its record carries them"
    )]
    fn resolve(
        &mut self,
        id: u64,
        attempt: u64,
        occurrence: u64,
        outcome: &str,
        block: &fbx_journal::PilotBlock,
        receipt: Option<(Gas, u128)>,
        position: Position,
    ) -> Result<(), WriterError> {
        let w = self.withdrawal(id)?;
        if w.is_house_operation() && receipt.is_none() {
            return Err(WriterError::refused(RESOLUTION_GAS_NEEDED));
        }
        if receipt.is_some() && !ethereum_network(network(&w.rail)) {
            return Err(WriterError::refused(BITCOIN_RESOLUTION));
        }
        if w.state == State::Ambiguous {
            if outcome == "not_paid" && self.is_pilot_rules() {
                return Err(WriterError::refused(NOT_PAID_AMBIGUOUS));
            }
            self.resolve_ambiguous(id, attempt, occurrence, outcome, block, receipt, position)?;
            if let Some((gas, _)) = receipt {
                self.note_receipt_gas(id, attempt, occurrence, gas);
            }
            return Ok(());
        }
        resolvable(w, receipt.is_some())?;
        let a = w
            .attempts
            .get(&attempt)
            .filter(|a| matches!(a.kind, AttemptKind::Send | AttemptKind::Bump))
            .ok_or_else(|| WriterError::refused("resolution requires a prepared send or bump"))?;
        let terms = w
            .authorized
            .get(&attempt)
            .ok_or_else(|| WriterError::refused("resolution has no authorization"))?;
        if !self.live(id, w, attempt)
            || w.authorized
                .iter()
                .any(|(n, t)| self.live(id, w, *n) && t.input != terms.input)
        {
            return Err(WriterError::refused("resolution requires one live nonce"));
        }
        if !self.flagged(&w.rail, RailFlag::Paused) {
            return Err(WriterError::refused("resolution requires a paused rail"));
        }
        if self.gas_booked(id, w, attempt) {
            return Err(WriterError::refused(
                "resolution of an attempt with a live outcome",
            ));
        }
        if occurrence != self.occurrence_after_executions(id, w, attempt)? {
            return Err(WriterError::refused("resolution occurrence is not next"));
        }
        let paid = match outcome {
            "paid" => true,
            "not_paid" => false,
            _ => return Err(WriterError::refused("invalid resolution outcome")),
        };
        let bound = a.network_fee;
        let network_fee = match receipt {
            Some((gas, fee)) => {
                receipt_within(a, gas, fee)?;
                fee
            }
            None => bound,
        };
        let hash = hash_of(&block.hash)?;
        let landing = Landing {
            attempt,
            txid: a.txid,
            block: Block {
                hash,
                height: block.height,
            },
            network_fee,
        };
        if let Some((gas, _)) = receipt {
            self.note_receipt_gas(id, attempt, occurrence, gas);
        }
        let w = self.withdrawal_mut(id)?;
        let before = w.state;
        let touched = w.touched;
        w.resolutions.push(Resolution {
            attempt,
            occurrence,
            paid,
            network_fee: landing.network_fee,
            before,
            touched,
            block: landing.block,
            position,
            ended: None,
        });
        if paid {
            w.completions
                .push(self::outcome(landing, occurrence, position));
            w.state = State::Completed;
        } else {
            w.state = State::InFlight;
        }
        let held = w.held;
        let mut settles = Self::settles(w, landing.network_fee)?;
        if paid {
            self.hold_by(settles.account, settles.asset, held, false)?;
        } else {
            settles.amount = 0;
        }
        self.settle(settles, 1)
    }

    /// Books both operators' `attempt_resolved` of an `ambiguous` withdrawal, on any rail,
    /// paused or not (plan 1zo): the attempt is one its live failure's proof names; `paid` needs
    /// a prepared send or bump and books it as a completion, `not_paid` makes the live failure
    /// the withdrawal's failure: the hold returns and the fee coin's house pays that failure's
    /// network fee, as a failure that relates would (the resolution's own fee is 0). Either
    /// ends the ambiguity. With a receipt (plan 1zr check 8, on an Ethereum rail) the attempt is
    /// a prepared send or bump whatever the outcome, the receipt's gas is within its terms and
    /// its occurrence counts failed executions: `paid` books the receipt's fee in place of the
    /// bound, and `not_paid` books it beside the failure's fee, once ([`Self::ambiguous_fee`]).
    #[expect(
        clippy::too_many_arguments,
        reason = "a resolution's record fields, as its record carries them"
    )]
    fn resolve_ambiguous(
        &mut self,
        id: u64,
        attempt: u64,
        occurrence: u64,
        outcome: &str,
        block: &fbx_journal::PilotBlock,
        receipt: Option<(Gas, u128)>,
        position: Position,
    ) -> Result<(), WriterError> {
        let w = self.withdrawal(id)?;
        let paid = match outcome {
            "paid" => true,
            "not_paid" => false,
            _ => return Err(WriterError::refused("invalid resolution outcome")),
        };
        if !w
            .failures
            .iter()
            .find(|f| f.ended.is_none())
            .is_some_and(|f| f.proof.iter().any(|e| e.attempt == attempt))
        {
            return Err(WriterError::refused(
                "resolution of an attempt the ambiguous failure does not name",
            ));
        }
        let prepared = w
            .attempts
            .get(&attempt)
            .filter(|a| matches!(a.kind, AttemptKind::Send | AttemptKind::Bump));
        if (paid || receipt.is_some()) && prepared.is_none() {
            return Err(WriterError::refused(
                "resolution requires a prepared send or bump",
            ));
        }
        if (self.gas_booked(id, w, attempt) && receipt.is_some())
            || w.resolutions
                .iter()
                .any(|r| r.attempt == attempt && r.ended.is_none())
            || w.paid_twice
                .iter()
                .any(|r| r.attempt == attempt && r.ended.is_none())
        {
            return Err(WriterError::refused(
                "resolution of an attempt with a live outcome",
            ));
        }
        let next = if receipt.is_some() {
            self.occurrence_after_executions(id, w, attempt)?
        } else {
            Self::next_occurrence(w, attempt)?
        };
        if occurrence != next {
            return Err(WriterError::refused("resolution occurrence is not next"));
        }
        let own = self.ambiguous_fee(id, w, prepared, paid, receipt)?;
        let block = Block {
            hash: hash_of(&block.hash)?,
            height: block.height,
        };
        let landing = Landing {
            attempt,
            txid: prepared.map_or([0; 32], |a| a.txid),
            block,
            network_fee: own,
        };
        let w = self.withdrawal_mut(id)?;
        let touched = w.touched;
        w.resolutions.push(Resolution {
            attempt,
            occurrence,
            paid,
            network_fee: landing.network_fee,
            before: State::Ambiguous,
            touched,
            block,
            position,
            ended: None,
        });
        let held = w.held;
        let failure_fee = w
            .failures
            .iter()
            .find(|f| f.ended.is_none())
            .map_or(0, |f| f.network_fee);
        let mut settles = Self::settles(
            w,
            if paid {
                landing.network_fee
            } else {
                failure_fee
                    .checked_add(landing.network_fee)
                    .ok_or_else(|| WriterError::refused("network fees out of range"))?
            },
        )?;
        if paid {
            end_ambiguity(w, position);
            w.completions
                .push(self::outcome(landing, occurrence, position));
            w.state = State::Completed;
        } else {
            w.state = State::Failed;
            settles.amount = 0;
        }
        self.hold_by(settles.account, settles.asset, held, false)?;
        self.settle(settles, 1)
    }

    /// The fee an ambiguous withdrawal's resolution books of its own: in record format 2's form
    /// the prepared bound when `paid` and nothing when not; with a receipt its gas, within the
    /// attempt's terms. A `not_paid` receipt is refused when the live failure, whose fee it books
    /// beside, already charged the attempt's own transaction's gas.
    fn ambiguous_fee(
        &self,
        id: u64,
        w: &Withdrawal,
        prepared: Option<&Attempt>,
        paid: bool,
        receipt: Option<(Gas, u128)>,
    ) -> Result<u128, WriterError> {
        let Some((gas, fee)) = receipt else {
            return Ok(if paid {
                prepared.map_or(0, |a| a.network_fee)
            } else {
                0
            });
        };
        let a = prepared
            .ok_or_else(|| WriterError::refused("resolution requires a prepared send or bump"))?;
        receipt_within(a, gas, fee)?;
        let charged = w
            .failures
            .iter()
            .find(|f| f.ended.is_none())
            .is_some_and(|f| {
                self.gas_failures.contains_key(&(id, f.occurrence))
                    && f.network_fee != 0
                    && f.proof
                        .iter()
                        .any(|e| e.spenders.iter().any(|s| s.txid == a.txid))
            });
        if !paid && charged {
            return Err(WriterError::refused(RECEIPT_ONCE));
        }
        Ok(fee)
    }

    /// The hold a resolution returned to the account: a `not_paid` resolution of an
    /// `ambiguous` withdrawal returns it (plan 1zo); every other resolution returns none.
    pub(crate) fn resolution_release(
        &self,
        id: u64,
        attempt: u64,
        occurrence: u64,
    ) -> Result<u128, WriterError> {
        let w = self.withdrawal(id)?;
        Ok(w.resolutions
            .iter()
            .find(|r| r.attempt == attempt && r.occurrence == occurrence)
            .filter(|r| !r.paid && r.before == State::Ambiguous)
            .map_or(0, |_| w.held))
    }

    pub(crate) fn resolution_settles(
        &self,
        id: u64,
        attempt: u64,
        occurrence: u64,
    ) -> Result<Settles, WriterError> {
        let w = self.withdrawal(id)?;
        let r = w
            .resolutions
            .iter()
            .find(|r| r.attempt == attempt && r.occurrence == occurrence)
            .ok_or_else(|| WriterError::unexpected("missing resolution"))?;
        let fee = if !r.paid && r.before == State::Ambiguous {
            w.failures
                .iter()
                .find(|f| f.ended.is_none())
                .map_or(0, |f| f.network_fee)
                .saturating_add(r.network_fee)
        } else {
            r.network_fee
        };
        let mut settles = Self::settles(w, fee)?;
        if !r.paid {
            settles.amount = 0;
        }
        Ok(settles)
    }

    fn next_occurrence(w: &Withdrawal, attempt: u64) -> Result<u64, WriterError> {
        w.completions
            .iter()
            .chain(&w.paid_twice)
            .filter(|o| o.attempt == attempt)
            .map(|o| o.occurrence)
            .chain(
                w.resolutions
                    .iter()
                    .filter(|r| !r.paid && r.attempt == attempt)
                    .map(|r| r.occurrence),
            )
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| WriterError::refused("occurrence out of range"))
    }

    /// Checks a `completed` call (sections 4 and 5), in the order section 5 gives: the attempt's
    /// live completion answers a call with its fields and refuses any other; another attempt's
    /// live completion refuses it; otherwise the withdrawal is `sending` or `in_flight` and the
    /// attempt a prepared send or bump with this `txid` and `network_fee`. A live paid-twice
    /// record always has another attempt's live completion beside it, which the first steps
    /// refuse, so section 4's rule against completing its attempt needs no check of its own.
    /// Changes nothing.
    pub(crate) fn complete_check(&self, id: u64, f: Landing) -> Result<Outcomes, WriterError> {
        self.completion_check(id, f, None)
    }

    /// Checks a plan 1zr completion with its receipt gas (plan 1zr section 4, check 6) as
    /// [`Self::complete_check`] does, but with the network fee the gas used times the effective
    /// price, within the attempt's gas limit and max fee per gas, in place of the prepared bound.
    /// Changes nothing.
    pub(crate) fn complete_gas_check(
        &self,
        id: u64,
        f: Landing,
        gas: Gas,
    ) -> Result<Outcomes, WriterError> {
        if !self.wants_gas(self.withdrawal(id)?) {
            return Err(WriterError::refused(
                "receipt gas only on an Ethereum rail of a pilot-rules journal",
            ));
        }
        self.completion_check(id, f, Some(gas))
    }

    fn completion_check(
        &self,
        id: u64,
        f: Landing,
        gas: Option<Gas>,
    ) -> Result<Outcomes, WriterError> {
        let w = self.withdrawal(id)?;
        if w.resolutions
            .iter()
            .any(|r| r.attempt == f.attempt && r.ended.is_none())
        {
            return Err(WriterError::refused(
                "a completion of a live resolved attempt",
            ));
        }
        if self.live_execution(id, f.attempt).is_some() {
            return Err(WriterError::refused(
                "a completion of an attempt whose failed execution is live",
            ));
        }
        if let Some(live) = w.completions.iter().find(|o| o.ended.is_none()) {
            let same_gas = self
                .receipt_gas
                .get(&(id, live.attempt, live.occurrence))
                .copied()
                == gas;
            return if live.attempt == f.attempt && same(live, f) && same_gas {
                Ok(Outcomes::Repeat(live.position))
            } else {
                Err(WriterError::refused(
                    "a completion while another is live: a repeat needs its fields, another attempt is a paid-twice",
                ))
            };
        }
        if !matches!(w.state, State::Sending | State::InFlight | State::Ambiguous) {
            return Err(WriterError::refused(
                "a completion from a state other than sending or in_flight",
            ));
        }
        match gas {
            Some(gas) => receipt_final(w, f, gas)?,
            None => prepared_final(w, f)?,
        }
        Ok(Outcomes::New(
            w.account,
            self.occurrence_after_executions(id, w, f.attempt)?,
        ))
    }

    /// Keeps the receipt gas of a completion [`Self::complete_gas_check`] checked.
    pub(crate) fn note_receipt_gas(&mut self, id: u64, attempt: u64, occurrence: u64, gas: Gas) {
        self.receipt_gas.insert((id, attempt, occurrence), gas);
    }

    /// The receipt gas a live or ended completion, paid-twice record or resolution of (attempt,
    /// occurrence) of operation `id` carried, if it carried any.
    pub(crate) fn receipt_gas_of(&self, id: u64, attempt: u64, occurrence: u64) -> Option<Gas> {
        self.receipt_gas.get(&(id, attempt, occurrence)).copied()
    }

    /// Keeps the gas each spender of a plan 1zr failure carried, by its txid.
    pub(crate) fn note_gas_failure(&mut self, id: u64, occurrence: u64, gas: SpenderGas) {
        self.gas_failures.insert((id, occurrence), gas);
    }

    /// The gas the spenders of failure `occurrence` of operation `id` carried, if its spenders
    /// carry gas.
    pub(crate) fn spender_gas_of(&self, id: u64, occurrence: u64) -> Option<&SpenderGas> {
        self.gas_failures.get(&(id, occurrence))
    }

    /// Whether an operation's outcomes carry receipt gas: on an Ethereum rail of a pilot-rules
    /// journal (plan 1zr section 4, check 6).
    fn wants_gas(&self, w: &Withdrawal) -> bool {
        self.is_pilot_rules() && ethereum_network(network(&w.rail))
    }

    /// Refuses, for `why`, a record in record format 2's form that plan 1zr requires with its
    /// receipt gas.
    pub(crate) fn refuse_without_gas(&self, id: u64, why: &'static str) -> Result<(), WriterError> {
        if self.wants_gas(self.withdrawal(id)?) {
            return Err(WriterError::refused(why));
        }
        Ok(())
    }

    /// The live failed execution of `attempt` of operation `id`, if it has one.
    fn live_execution(&self, id: u64, attempt: u64) -> Option<&Execution> {
        self.executions
            .get(&id)?
            .iter()
            .find(|e| e.attempt == attempt && e.ended.is_none())
    }

    /// Whether a live failed execution consumed the nonce of attempt `number` of `w`: every
    /// authorized attempt of the operation at that nonce is dead while it is live (plan 1zr
    /// check 7). Its nonce is then consumed, not reserved ([`Self::consumed`]).
    fn executed(&self, id: u64, w: &Withdrawal, number: u64) -> bool {
        let Some(auth) = w.authorized.get(&number) else {
            return false;
        };
        self.executions.get(&id).is_some_and(|all| {
            all.iter().any(|e| {
                e.ended.is_none()
                    && w.authorized
                        .get(&e.attempt)
                        .is_some_and(|spent| resources_overlap(&spent.input, &auth.input))
            })
        })
    }

    /// Whether attempt `number` of operation `id` could still be mined: [`live_authorization`],
    /// or, in a completed or failed operation on Ethereum, a nonce a reopened failed execution
    /// revived (plan 1zr check 9: in every state); and no live failed execution consumed its
    /// nonce.
    fn live(&self, id: u64, w: &Withdrawal, number: u64) -> bool {
        let revived = || {
            ethereum_network(network(&w.rail))
                && matches!(w.state, State::Completed | State::Failed)
                && w.authorized
                    .get(&number)
                    .is_some_and(|auth| self.revived(id, w, auth))
        };
        (live_authorization(w, number) || revived()) && !self.executed(id, w, number)
    }

    /// [`view`] of operation `id`, with an authorization a live failed execution killed shown
    /// dead.
    fn view_of(&self, id: u64, w: &Withdrawal) -> WithdrawalView {
        let mut v = view(id, w, self.is_pilot_rules());
        if let Some(list) = v.authorizations.as_mut() {
            for a in list {
                a.live = a.live && !self.executed(id, w, a.attempt);
                let times = self.auth_times.get(&(id, a.attempt)).copied();
                a.time = times.map(|(time, _)| time);
                a.time_high = times.map(|(_, high)| high);
            }
        }
        if self.is_pilot_rules() {
            v.kind = match &w.operation {
                Operation::Withdrawal => None,
                Operation::Sweep { source } => Some(OperationKind::Sweep {
                    source: source.clone(),
                }),
                Operation::TopUp { sweep } => Some(OperationKind::TopUp { sweep: *sweep }),
            };
            for o in &mut v.outcomes {
                o.gas = self
                    .receipt_gas
                    .get(&(id, o.attempt, o.occurrence))
                    .copied();
            }
            for f in &mut v.failures {
                f.spender_gas = self.gas_failures.get(&(id, f.occurrence)).cloned();
            }
            v.executions = self
                .executions
                .get(&id)
                .filter(|list| !list.is_empty())
                .map(|list| {
                    list.iter()
                        .map(|e| ExecutionView {
                            attempt: e.attempt,
                            occurrence: e.occurrence,
                            txid: e.txid,
                            block: e.block,
                            gas: e.gas,
                            network_fee: e.network_fee,
                            position: e.position,
                            live: e.ended.is_none(),
                        })
                        .collect()
                });
        }
        v
    }

    /// The next occurrence of an attempt's counter, which its failed executions share with its
    /// completions, paid-twice records and resolutions (plan 1zr section 4).
    fn occurrence_after_executions(
        &self,
        id: u64,
        w: &Withdrawal,
        attempt: u64,
    ) -> Result<u64, WriterError> {
        let executed = self
            .executions
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|e| e.attempt == attempt)
            .map(|e| e.occurrence)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| WriterError::refused("occurrence out of range"))?;
        Ok(Self::next_occurrence(w, attempt)?.max(executed))
    }

    /// Whether a live completion, paid-twice record, resolution or failed execution booked the
    /// gas of attempt `attempt` of operation `id`.
    fn gas_booked(&self, id: u64, w: &Withdrawal, attempt: u64) -> bool {
        w.completions
            .iter()
            .chain(&w.paid_twice)
            .any(|o| o.attempt == attempt && o.ended.is_none())
            || w.resolutions
                .iter()
                .any(|r| r.attempt == attempt && r.ended.is_none())
            || self.live_execution(id, attempt).is_some()
    }

    /// Checks an `attempt_execution_failed` (plan 1zr section 4, check 7): the attempt's live
    /// failed execution with the same `txid`, `block` and gas answers it, and refuses any other;
    /// otherwise the operation is on an Ethereum rail of a pilot-rules journal, the attempt has
    /// no live completion, paid-twice record or resolution, the operation is `sending`,
    /// `in_flight` or `ambiguous` (plan 1zzc), and the attempt is a live prepared send or bump
    /// with this `txid` whose receipt gas is within its terms. Changes nothing.
    pub(crate) fn execution_check(
        &self,
        id: u64,
        f: Landing,
        gas: Gas,
    ) -> Result<Outcomes, WriterError> {
        let w = self.withdrawal(id)?;
        if !self.wants_gas(w) {
            return Err(WriterError::refused(
                "a failed execution is booked only on an Ethereum rail of a pilot-rules journal",
            ));
        }
        if let Some(live) = self.live_execution(id, f.attempt) {
            return if (live.txid, live.block, live.gas, live.network_fee)
                == (f.txid, f.block, gas, f.network_fee)
            {
                Ok(Outcomes::Repeat(live.position))
            } else {
                Err(WriterError::refused(LIVE_OUTCOME))
            };
        }
        if self.gas_booked(id, w, f.attempt) {
            return Err(WriterError::refused(LIVE_OUTCOME));
        }
        if !matches!(w.state, State::Sending | State::InFlight | State::Ambiguous) {
            return Err(WriterError::refused(
                "a failed execution from a state other than sending, in_flight or ambiguous",
            ));
        }
        receipt_final(w, f, gas)?;
        if !self.live(id, w, f.attempt) {
            return Err(WriterError::refused(
                "a failed execution of an attempt that is not live",
            ));
        }
        Ok(Outcomes::New(
            w.account,
            self.occurrence_after_executions(id, w, f.attempt)?,
        ))
    }

    /// Books a failed execution [`Self::execution_check`] checked, journaled at `position`: the
    /// attempt's nonce is consumed and every attempt at it dead, the operation is `in_flight`
    /// unless it was `ambiguous`, which stays (plan 1zzc), a withdrawal's hold stays, and the fee
    /// coin's house pays the gas, once, into O and G.
    pub(crate) fn execution_failed(
        &mut self,
        id: u64,
        occurrence: u64,
        f: Landing,
        gas: Gas,
        position: Position,
    ) -> Result<Settles, WriterError> {
        let w = self.withdrawal_mut(id)?;
        let (before, touched) = (w.state, w.touched);
        if before != State::Ambiguous {
            w.state = State::InFlight;
        }
        let settles = Settles {
            amount: 0,
            ..Self::settles(w, f.network_fee)?
        };
        self.executions.entry(id).or_default().push(Execution {
            attempt: f.attempt,
            occurrence,
            txid: f.txid,
            block: f.block,
            gas,
            network_fee: f.network_fee,
            before,
            touched,
            position,
            ended: None,
        });
        self.settle(settles, 1)?;
        Ok(settles)
    }

    /// What a seat address holds in ETH as the journal records it (plan 1zr section 4 and the
    /// sweep-cancel sender gate): the amount of every live completion or paid-twice record of a
    /// top-up paying it, less the gas its sweeps' live records paid ([`Self::seat_spent`]), in
    /// checked arithmetic; `None` out of range. Every term is journal state, so full replay and
    /// the tail replayed after a restore compute it alike.
    fn seat_eth(&self, rail: &str, seat: &str) -> Option<i128> {
        self.withdrawals
            .iter()
            .filter(|(_, w)| network(&w.rail) == network(rail))
            .try_fold(0_i128, |sum, (id, w)| match &w.operation {
                Operation::TopUp { .. } if w.to == seat => {
                    let live = w
                        .completions
                        .iter()
                        .chain(&w.paid_twice)
                        .filter(|o| o.ended.is_none())
                        .count();
                    let paid = w.amount.checked_mul(u128::try_from(live).ok()?)?;
                    sum.checked_add(i128::try_from(paid).ok()?)
                }
                Operation::Sweep { source } if source == seat => {
                    let spent = self.seat_spent(*id, w)?;
                    sum.checked_sub(i128::try_from(spent).ok()?)
                }
                Operation::TopUp { .. } | Operation::Sweep { .. } | Operation::Withdrawal => {
                    Some(sum)
                }
            })
    }

    /// The gas a sweep's seat address paid, as the journal records it: the network fee of every
    /// live completion (a paid resolution among them), paid-twice record, failed execution,
    /// `not_paid` resolution and failure of sweep `id`, in checked arithmetic; `None` out of range.
    fn seat_spent(&self, id: u64, w: &Withdrawal) -> Option<u128> {
        let paid = w
            .completions
            .iter()
            .chain(&w.paid_twice)
            .filter(|o| o.ended.is_none())
            .map(|o| o.network_fee);
        let executed = self
            .executions
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|e| e.ended.is_none())
            .map(|e| e.network_fee);
        let not_paid = w
            .resolutions
            .iter()
            .filter(|r| !r.paid && r.ended.is_none())
            .map(|r| r.network_fee);
        let failed = w
            .failures
            .iter()
            .filter(|f| f.ended.is_none())
            .map(|f| f.network_fee);
        paid.chain(executed)
            .chain(not_paid)
            .chain(failed)
            .try_fold(0_u128, u128::checked_add)
    }

    /// Refuses a sweep's cancel whose seat address holds less ETH, as the journal records it
    /// ([`Self::seat_eth`]), than the cancel's own prepared fee: the seat signs and pays the
    /// cancel, so only its balance decides, never the house's.
    fn seat_covers(&self, rail: &str, seat: &str, fee: u128) -> Result<(), WriterError> {
        let held = self
            .seat_eth(rail, seat)
            .ok_or_else(|| WriterError::refused("a seat's ETH out of range"))?;
        if held < i128::try_from(fee).map_err(WriterError::refused)? {
            return Err(WriterError::refused(SEAT_SHORT));
        }
        Ok(())
    }

    /// The network fee a plan 1zr failure's spenders carry (plan 1zr section 4,
    /// `withdrawal_failed`): each distinct spender that is a prepared attempt of the operation
    /// whose gas no live record booked carries gas within that attempt's terms, every other
    /// spender none, and the record's network fee is the sum of the distinct products.
    fn spender_gas(
        &self,
        id: u64,
        w: &Withdrawal,
        gas: &BTreeMap<[u8; 32], Option<Gas>>,
        network_fee: u128,
    ) -> Result<(), WriterError> {
        let wrong = || WriterError::refused(SPENDER_GAS);
        let sum = gas.iter().try_fold(0_u128, |sum, (txid, given)| {
            let unbooked = w
                .attempts
                .iter()
                .find(|(n, a)| a.txid == *txid && !self.gas_booked(id, w, **n))
                .map(|(_, a)| a);
            match (unbooked, given) {
                (Some(a), Some(g)) => {
                    let fee = g.used.checked_mul(g.price).ok_or_else(wrong)?;
                    receipt_within(a, *g, fee)?;
                    sum.checked_add(fee).ok_or_else(wrong)
                }
                (None, None) => Ok(sum),
                (Some(_), None) | (None, Some(_)) => Err(wrong()),
            }
        })?;
        if sum != network_fee {
            return Err(wrong());
        }
        Ok(())
    }

    /// Books a completion [`Self::complete_check`] checked, journaled at `position`: the hold
    /// leaves the account, the network fee leaves the fee coin's house, and both leave the
    /// ledgers (O), count in G and, the amount, leave N.
    pub(crate) fn completed(
        &mut self,
        id: u64,
        occurrence: u64,
        f: Landing,
        position: Position,
    ) -> Result<Settles, WriterError> {
        let w = self.withdrawal_mut(id)?;
        end_ambiguity(w, position);
        w.completions.push(outcome(f, occurrence, position));
        w.state = State::Completed;
        let held = w.held;
        let settles = Self::settles(w, f.network_fee)?;
        self.hold_by(settles.account, settles.asset, held, false)?;
        self.settle(settles, 1)?;
        Ok(settles)
    }

    /// Checks a `paid_twice` call (sections 4 and 5), in section 5's order: the attempt's live
    /// paid-twice record answers a call with its fields and refuses any other; the attempt's
    /// live completion refuses it; otherwise another attempt has the live completion, the
    /// attempt is a prepared send or bump with this `txid` and `network_fee`, and `amount` is
    /// the withdrawal's. With a receipt's gas (plan 1zr section 4, check 6), on an Ethereum rail
    /// of a pilot-rules journal, the fee is the gas used times the effective price within the
    /// attempt's terms in place of the prepared bound, and an attempt whose failed execution is
    /// live is refused. A house operation's paid-twice record moves its gas only (its amount is
    /// still the operation's). Changes nothing.
    pub(crate) fn paid_twice_check(
        &self,
        id: u64,
        f: Landing,
        amount: u128,
    ) -> Result<Outcomes, WriterError> {
        self.paid_twice_gas_check(id, f, amount, None)
    }

    /// [`Self::paid_twice_check`] of a plan 1zr paid-twice record, whose `gas` is `None` when
    /// null. Changes nothing.
    pub(crate) fn paid_twice_gas_check(
        &self,
        id: u64,
        f: Landing,
        amount: u128,
        gas: Option<Gas>,
    ) -> Result<Outcomes, WriterError> {
        let w = self.withdrawal(id)?;
        if gas.is_some() && !self.wants_gas(w) {
            return Err(WriterError::refused(
                "receipt gas only on an Ethereum rail of a pilot-rules journal",
            ));
        }
        if w.resolutions
            .iter()
            .any(|r| r.attempt == f.attempt && r.ended.is_none())
        {
            return Err(WriterError::refused(
                "a paid-twice of a live resolved attempt",
            ));
        }
        if self.live_execution(id, f.attempt).is_some() {
            return Err(WriterError::refused(
                "a paid-twice of an attempt whose failed execution is live",
            ));
        }
        if let Some(live) = w
            .paid_twice
            .iter()
            .find(|o| o.attempt == f.attempt && o.ended.is_none())
        {
            let same_gas = self
                .receipt_gas
                .get(&(id, live.attempt, live.occurrence))
                .copied()
                == gas;
            return if same(live, f) && amount == w.amount && same_gas {
                Ok(Outcomes::Repeat(live.position))
            } else {
                Err(WriterError::refused(
                    "a paid-twice while the attempt's is live with other fields",
                ))
            };
        }
        let completed = w.completions.iter().find(|o| o.ended.is_none());
        if completed.is_none_or(|c| c.attempt == f.attempt) {
            return Err(WriterError::refused(
                "a paid-twice needs another attempt's live completion",
            ));
        }
        match gas {
            Some(gas) => receipt_final(w, f, gas)?,
            None => prepared_final(w, f)?,
        }
        if amount != w.amount {
            return Err(WriterError::refused(
                "a paid-twice whose amount is not its withdrawal's",
            ));
        }
        Ok(Outcomes::New(
            w.account,
            self.occurrence_after_executions(id, w, f.attempt)?,
        ))
    }

    /// Books a paid-twice record [`Self::paid_twice_check`] checked, journaled at `position`:
    /// the amount leaves the account a second time (the caller takes it from the engine, into
    /// debt), the network fee leaves the house, and both leave the ledgers.
    pub(crate) fn paid(
        &mut self,
        id: u64,
        occurrence: u64,
        f: Landing,
        position: Position,
    ) -> Result<Settles, WriterError> {
        let w = self.withdrawal_mut(id)?;
        w.paid_twice.push(outcome(f, occurrence, position));
        let settles = Self::settles(w, f.network_fee)?;
        self.settle(settles, 1)?;
        Ok(settles)
    }

    /// Checks a `reopened` call: a journaled reopening of (attempt, occurrence) answers it;
    /// otherwise the withdrawal is `completed` and the completion it names is live, or it names a
    /// live `not_paid` resolution or a live failed execution (plan 1zr check 9), in any state.
    /// Returns, for a new reopening of a completion, the live paid-twice record of the lowest
    /// other attempt, if any, which the reopening reverses and completes in the same
    /// transaction (section 4). Changes nothing.
    pub(crate) fn reopen_check(
        &self,
        id: u64,
        attempt: u64,
        occurrence: u64,
    ) -> Result<(Outcomes, Option<(u64, u64)>), WriterError> {
        let w = self.withdrawal(id)?;
        if let Some(e) = self
            .executions
            .get(&id)
            .into_iter()
            .flatten()
            .find(|e| e.attempt == attempt && e.occurrence == occurrence)
        {
            return Ok((
                e.ended
                    .map_or(Outcomes::New(w.account, occurrence), Outcomes::Repeat),
                None,
            ));
        }
        if let Some(r) = w
            .resolutions
            .iter()
            .find(|r| !r.paid && r.attempt == attempt && r.occurrence == occurrence)
        {
            if r.before == State::Ambiguous && r.ended.is_none() {
                return Err(WriterError::refused(
                    "a not_paid resolution of an ambiguous failure is not reopened",
                ));
            }
            return Ok((
                r.ended
                    .map_or(Outcomes::New(w.account, occurrence), Outcomes::Repeat),
                None,
            ));
        }
        let named = w
            .completions
            .iter()
            .find(|o| o.attempt == attempt && o.occurrence == occurrence);
        match named {
            Some(Outcome {
                ended: Some(at), ..
            }) => return Ok((Outcomes::Repeat(*at), None)),
            Some(_) if w.state == State::Completed => {}
            _ => {
                return Err(WriterError::refused(
                    "a reopening of no live completion of the withdrawal",
                ));
            }
        }
        let other = w
            .paid_twice
            .iter()
            .filter(|o| o.ended.is_none() && o.attempt != attempt)
            .min_by_key(|o| o.attempt)
            .map(|o| (o.attempt, o.occurrence));
        Ok((Outcomes::New(w.account, occurrence), other))
    }

    /// Books a reopening [`Self::reopen_check`] checked, journaled at `position`: the reverse of
    /// its completion. The withdrawal is `in_flight` again. Records how many records the call
    /// wrote: three when another attempt's live paid-twice record is reversed and completed too,
    /// which a not-paid resolution's or a failed execution's reopening never does
    /// ([`Self::reopen_check`]). A failed execution's reopening returns its gas once and revives
    /// its attempts and their nonce; the operation returns to the state the execution replaced
    /// only when no later record named it, and a withdrawal's hold stays where it is (plan 1zr
    /// check 9).
    pub(crate) fn reopened(
        &mut self,
        id: u64,
        attempt: u64,
        occurrence: u64,
        position: Position,
    ) -> Result<Settles, WriterError> {
        let executed = self.executions.get_mut(&id).and_then(|all| {
            all.iter_mut()
                .find(|e| e.attempt == attempt && e.occurrence == occurrence)
        });
        if let Some(e) = executed {
            e.ended = Some(position);
            let (before, touched, network_fee) = (e.before, e.touched, e.network_fee);
            let w = self.withdrawal_mut(id)?;
            if touched.checked_add(1) == Some(w.touched) {
                w.state = before;
            }
            w.reopenings.insert((attempt, occurrence), 1);
            let settles = Settles {
                amount: 0,
                ..Self::settles(w, network_fee)?
            };
            self.settle(settles, -1)?;
            return Ok(settles);
        }
        let w = self.withdrawal_mut(id)?;
        let resolution = w
            .resolutions
            .iter_mut()
            .find(|r| r.attempt == attempt && r.occurrence == occurrence);
        let (paid, before, untouched, network_fee) = if let Some(r) = resolution {
            r.ended = Some(position);
            (
                r.paid,
                r.before,
                r.before != State::Ambiguous && r.touched.checked_add(1) == Some(w.touched),
                r.network_fee,
            )
        } else {
            (true, State::InFlight, false, 0)
        };
        let records = if paid
            && w.paid_twice
                .iter()
                .any(|o| o.ended.is_none() && o.attempt != attempt)
        {
            3
        } else {
            1
        };
        let fee = if paid {
            let c = w
                .completions
                .iter_mut()
                .find(|o| o.attempt == attempt && o.occurrence == occurrence)
                .ok_or_else(|| WriterError::unexpected("a reopening of no completion"))?;
            c.ended = Some(position);
            c.network_fee
        } else {
            network_fee
        };
        if untouched {
            w.state = before;
        } else if paid {
            w.state = State::InFlight;
        }
        w.reopenings.insert((attempt, occurrence), records);
        let held = w.held;
        let mut settles = Self::settles(w, fee)?;
        if paid {
            self.hold_by(settles.account, settles.asset, held, true)?;
        } else {
            settles.amount = 0;
        }
        self.settle(settles, -1)?;
        Ok(settles)
    }

    /// Checks a `paid_twice_reversed` call: a journaled reversal of (attempt, occurrence)
    /// answers it; otherwise the paid-twice record it names is live. Changes nothing.
    pub(crate) fn unpay_check(
        &self,
        id: u64,
        attempt: u64,
        occurrence: u64,
    ) -> Result<Outcomes, WriterError> {
        let w = self.withdrawal(id)?;
        match w
            .paid_twice
            .iter()
            .find(|o| o.attempt == attempt && o.occurrence == occurrence)
        {
            Some(Outcome {
                ended: Some(at), ..
            }) => Ok(Outcomes::Repeat(*at)),
            Some(_) => Ok(Outcomes::New(w.account, occurrence)),
            None => Err(WriterError::refused(
                "a reversal of no paid-twice record of the withdrawal",
            )),
        }
    }

    /// Books a reversal [`Self::unpay_check`] checked, journaled at `position`: the reverse of
    /// its paid-twice record (the caller returns the amount to the account).
    pub(crate) fn unpaid(
        &mut self,
        id: u64,
        attempt: u64,
        occurrence: u64,
        position: Position,
    ) -> Result<Settles, WriterError> {
        let w = self.withdrawal_mut(id)?;
        let p = w
            .paid_twice
            .iter_mut()
            .find(|o| o.attempt == attempt && o.occurrence == occurrence)
            .ok_or_else(|| WriterError::unexpected("a reversal of no paid-twice record"))?;
        p.ended = Some(position);
        let network_fee = p.network_fee;
        let settles = Self::settles(w, network_fee)?;
        self.settle(settles, -1)?;
        Ok(settles)
    }

    /// The live paid-twice record's fields, for the completion a three-record reopening writes.
    pub(crate) fn paid_final(
        &self,
        id: u64,
        attempt: u64,
        occurrence: u64,
    ) -> Result<Landing, WriterError> {
        self.withdrawal(id)?
            .paid_twice
            .iter()
            .find(|o| o.attempt == attempt && o.occurrence == occurrence)
            .map(|o| Landing {
                attempt,
                txid: o.txid,
                block: o.block,
                network_fee: o.network_fee,
            })
            .ok_or_else(|| WriterError::unexpected("no such paid-twice record"))
    }

    /// The next occurrence of an attempt's counter, which its completions, paid-twice records,
    /// resolutions and failed executions share.
    pub(crate) fn occurrence(&self, id: u64, attempt: u64) -> Result<u64, WriterError> {
        self.occurrence_after_executions(id, self.withdrawal(id)?, attempt)
    }

    /// The live completion's occurrence of `attempt`, if it has one.
    pub(crate) fn completion_occurrence(
        &self,
        id: u64,
        attempt: u64,
    ) -> Result<Option<u64>, WriterError> {
        Ok(self
            .withdrawal(id)?
            .completions
            .iter()
            .find(|o| o.attempt == attempt && o.ended.is_none())
            .map(|o| o.occurrence))
    }

    /// The live paid-twice record's occurrence of `attempt`, if it has one.
    pub(crate) fn paid_twice_occurrence(
        &self,
        id: u64,
        attempt: u64,
    ) -> Result<Option<u64>, WriterError> {
        Ok(self
            .withdrawal(id)?
            .paid_twice
            .iter()
            .find(|o| o.attempt == attempt && o.ended.is_none())
            .map(|o| o.occurrence))
    }

    /// The live failure's occurrence of the withdrawal, if it has one.
    pub(crate) fn failure_occurrence(&self, id: u64) -> Result<Option<u64>, WriterError> {
        Ok(self
            .withdrawal(id)?
            .failures
            .iter()
            .find(|f| f.ended.is_none())
            .map(|f| f.occurrence))
    }

    /// How many records the journaled reopening of (attempt, occurrence) wrote, if any.
    pub(crate) fn reopened_records(&self, id: u64, attempt: u64, occurrence: u64) -> Option<u64> {
        self.withdrawals
            .get(&id)?
            .reopenings
            .get(&(attempt, occurrence))
            .copied()
    }

    fn hold_by(
        &mut self,
        account: AccountId,
        asset: Asset,
        amount: u128,
        back: bool,
    ) -> Result<(), WriterError> {
        let held = self.held.entry((account, asset)).or_insert(0);
        *held = if back {
            held.checked_add(amount)
        } else {
            held.checked_sub(amount)
        }
        .ok_or_else(|| WriterError::unexpected("a hold out of range"))?;
        if *held == 0 {
            self.held.remove(&(account, asset));
        }
        Ok(())
    }

    /// Moves an outcome's money by `sign` (1 for a completion or paid-twice record, -1 for its
    /// reversal): the fee coin's house pays the network fee, O counts the amount and the fee,
    /// G counts both once more, and N loses the amount.
    fn settle(&mut self, s: Settles, sign: i128) -> Result<(), WriterError> {
        let amount = signed(s.amount)?;
        let fee = signed(s.network_fee)?;
        let house = self.house.entry(s.coin).or_insert(0);
        *house = add(*house, fee.saturating_mul(sign).saturating_neg())?;
        for (asset, by) in [(s.asset, amount), (s.coin, fee)] {
            let o = self.outflow.entry(asset).or_insert(0);
            *o = add(*o, by.saturating_mul(sign))?;
        }
        self.flow_by(s.asset, s.amount)?;
        self.flow_by(s.coin, s.network_fee)?;
        self.net_by(s.asset, amount.saturating_mul(sign).saturating_neg())
    }

    /// The authorized sends and bumps of operation `id` a live failed execution or, with
    /// `resolved` and on an Ethereum rail, a live `not_paid` resolution killed, each with the
    /// spender a failure proof names for it: that record's own transaction in its block (plan
    /// 1zr section 4, `withdrawal_failed`). A failure in record format 2's form keeps 1c's rule
    /// for a resolution's dead attempts: its proof names none of them.
    fn killers(
        &self,
        id: u64,
        w: &Withdrawal,
        resolved: bool,
    ) -> BTreeMap<u64, fbx_journal::Spender> {
        let executed = self
            .executions
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|e| e.ended.is_none())
            .map(|e| (e.attempt, e.block, e.txid));
        let resolved = w
            .resolutions
            .iter()
            .filter(|r| {
                resolved && !r.paid && r.ended.is_none() && ethereum_network(network(&w.rail))
            })
            .filter_map(|r| {
                w.attempts
                    .get(&r.attempt)
                    .map(|a| (r.attempt, r.block, a.txid))
            });
        let mut killed = BTreeMap::new();
        for (attempt, block, txid) in executed.chain(resolved) {
            let Some(spent) = w.authorized.get(&attempt) else {
                continue;
            };
            for (n, a) in &w.authorized {
                if (a.kind == "send" || a.kind == "bump")
                    && resources_overlap(&a.input, &spent.input)
                {
                    killed.insert(*n, fbx_journal::Spender { block, txid });
                }
            }
        }
        killed
    }

    /// Whether every spender of every entry of `proof` is one of our own prepared attempts on
    /// the withdrawal's network that is not a send or bump of the withdrawal and whose
    /// authorized outpoints or nonce overlap the entry's attempt's (plan 1zo), or, for an attempt
    /// a live failed execution or `not_paid` resolution killed, that record's own transaction. A
    /// test journal's proofs always relate.
    fn relates(&self, id: u64, w: &Withdrawal, proof: &[ProofAttempt]) -> bool {
        if !self.is_pilot_rules() {
            return true;
        }
        let killed = self.killers(id, w, true);
        proof.iter().all(|entry| {
            if killed
                .get(&entry.attempt)
                .is_some_and(|spender| entry.spenders == [*spender])
            {
                return true;
            }
            let Some(mine) = w.authorized.get(&entry.attempt) else {
                return false;
            };
            entry.spenders.iter().all(|spender| {
                self.withdrawals.values().any(|other| {
                    network(&other.rail) == network(&w.rail)
                        && other.attempts.iter().any(|(n, a)| {
                            a.txid == spender.txid
                                && !(std::ptr::eq(other, w)
                                    && matches!(a.kind, AttemptKind::Send | AttemptKind::Bump))
                                && other
                                    .authorized
                                    .get(n)
                                    .is_some_and(|t| resources_overlap(&t.input, &mine.input))
                        })
                })
            })
        })
    }

    /// Checks a `failed` call (sections 4 and 5): the live failure answers a call with its proof
    /// and network fee and refuses any other, except that an `ambiguous` withdrawal takes a new
    /// proof that relates; otherwise the withdrawal is `sending` or `in_flight`, the proof names
    /// every prepared send and bump, and `network_fee` is the sum of the prepared network fees
    /// of our attempts among its spenders. Returns, for a new failure, whether its proof relates
    /// and so returns the hold (plan 1zo). Changes nothing.
    pub(crate) fn fail_check(
        &self,
        id: u64,
        proof: &[ProofAttempt],
        network_fee: u128,
    ) -> Result<(Outcomes, bool), WriterError> {
        self.failure_check(id, proof, network_fee, None)
    }

    /// Checks a plan 1zr failure whose spenders carry gas as [`Self::fail_check`] does, with its
    /// network fee the sum of its distinct spenders' gas ([`Self::spender_gas`]) in place of
    /// their prepared bounds. A failure in this form off an Ethereum rail is refused: a Bitcoin
    /// failure's spenders carry no gas. Changes nothing.
    pub(crate) fn fail_gas_check(
        &self,
        failure: &GasFailure,
    ) -> Result<(Outcomes, bool), WriterError> {
        if !self.wants_gas(self.withdrawal(failure.id)?) {
            return Err(WriterError::refused(BITCOIN_SPENDERS));
        }
        self.failure_check(
            failure.id,
            &failure.proof,
            failure.network_fee,
            Some(&failure.gas),
        )
    }

    fn failure_check(
        &self,
        id: u64,
        proof: &[ProofAttempt],
        network_fee: u128,
        gas: Option<&BTreeMap<[u8; 32], Option<Gas>>>,
    ) -> Result<(Outcomes, bool), WriterError> {
        let w = self.withdrawal(id)?;
        let relates = self.relates(id, w, proof);
        if let Some(live) = w.failures.iter().find(|f| f.ended.is_none()) {
            let same_gas = gas == self.gas_failures.get(&(id, live.occurrence));
            if live.proof == proof && live.network_fee == network_fee && same_gas {
                return Ok((Outcomes::Repeat(live.position), false));
            }
            if !(w.state == State::Ambiguous && relates) {
                return Err(WriterError::refused(
                    "a failure while another is live with other fields",
                ));
            }
        }
        if !(matches!(w.state, State::Sending | State::InFlight | State::Ambiguous)
            || (self.is_pilot_rules() && w.state == State::Requested && !w.authorized.is_empty()))
        {
            return Err(WriterError::refused(
                "a failure from a state other than sending or in_flight",
            ));
        }
        let paying: Vec<u64> = if self.is_pilot_rules() {
            w.authorized
                .iter()
                .filter(|(n, a)| self.live(id, w, **n) && (a.kind == "send" || a.kind == "bump"))
                .map(|(n, _)| *n)
                .collect()
        } else {
            w.attempts
                .iter()
                .filter(|(_, a)| matches!(a.kind, AttemptKind::Send | AttemptKind::Bump))
                .map(|(n, _)| *n)
                .collect()
        };
        let killed = self.killers(id, w, gas.is_some());
        for (n, spender) in &killed {
            if proof
                .iter()
                .find(|p| p.attempt == *n)
                .is_none_or(|p| p.spenders != [*spender])
            {
                return Err(WriterError::refused(KILLED));
            }
        }
        if !proof.windows(2).all(|p| p[0].attempt < p[1].attempt)
            || proof
                .iter()
                .map(|p| p.attempt)
                .filter(|n| !killed.contains_key(n))
                .collect::<Vec<_>>()
                != paying
        {
            return Err(WriterError::refused(
                "a proof that does not name every prepared send and bump",
            ));
        }
        if let Some(gas) = gas {
            self.spender_gas(id, w, gas, network_fee)?;
            let occurrence = u64::try_from(w.failures.len())
                .map_err(WriterError::unexpected)?
                .saturating_add(1);
            return Ok((Outcomes::New(w.account, occurrence), relates));
        }
        let spent: BTreeSet<[u8; 32]> = proof
            .iter()
            .flat_map(|p| p.spenders.iter().map(|s| s.txid))
            .collect();
        let mut our_fees = BTreeMap::new();
        for (n, a) in &w.attempts {
            if (!self.is_pilot_rules() || self.live(id, w, *n)) && spent.contains(&a.txid) {
                our_fees.insert(a.txid, a.network_fee);
            }
        }
        let ours = our_fees
            .into_values()
            .try_fold(0_u128, u128::checked_add)
            .ok_or_else(|| WriterError::refused("network fees out of range"))?;
        if ours != network_fee {
            return Err(WriterError::refused(
                "a network_fee other than our attempts' among the spenders",
            ));
        }
        let occurrence = u64::try_from(w.failures.len())
            .map_err(WriterError::unexpected)?
            .saturating_add(1);
        Ok((Outcomes::New(w.account, occurrence), relates))
    }

    /// Books a failure [`Self::fail_check`] checked, journaled at `position`. A failure from
    /// `ambiguous` ends the ambiguous one. When its proof relates, the hold leaves `held` (the
    /// caller returns it to the account's `available`), and the fee coin's house pays the
    /// network fee: returns the money the failure moves and the hold. When it does not, nothing
    /// moves, the withdrawal is `ambiguous`, and it returns `None` (plan 1zo).
    pub(crate) fn failed(
        &mut self,
        id: u64,
        occurrence: u64,
        proof: &[ProofAttempt],
        network_fee: u128,
        position: Position,
    ) -> Result<Option<(Settles, u128)>, WriterError> {
        let relates = self.relates(id, self.withdrawal(id)?, proof);
        let w = self.withdrawal_mut(id)?;
        for f in w.failures.iter_mut().filter(|f| f.ended.is_none()) {
            f.ended = Some(position);
        }
        w.failures.push(Failure {
            occurrence,
            proof: proof.to_vec(),
            network_fee,
            position,
            ended: None,
        });
        if !relates {
            w.state = State::Ambiguous;
            return Ok(None);
        }
        w.state = State::Failed;
        let held = w.held;
        let settles = Settles {
            amount: 0,
            ..Self::settles(w, network_fee)?
        };
        self.hold_by(settles.account, settles.asset, held, false)?;
        self.settle(settles, 1)?;
        Ok(Some((settles, held)))
    }

    /// Checks a `failure_reversed` call: a journaled reversal of the occurrence answers it;
    /// otherwise the withdrawal is `failed` and the failure it names is live. Changes nothing.
    pub(crate) fn unfail_check(&self, id: u64, occurrence: u64) -> Result<Outcomes, WriterError> {
        let w = self.withdrawal(id)?;
        if w.state == State::Failed
            && w.resolutions
                .iter()
                .any(|r| !r.paid && r.before == State::Ambiguous && r.ended.is_none())
        {
            return Err(WriterError::refused(
                "a failure both operators made from an ambiguous one is not reversed by a custody report",
            ));
        }
        match w.failures.iter().find(|f| f.occurrence == occurrence) {
            Some(Failure {
                ended: Some(at), ..
            }) => Ok(Outcomes::Repeat(*at)),
            Some(_) if w.state == State::Failed => Ok(Outcomes::New(w.account, occurrence)),
            _ => Err(WriterError::refused(
                "a reversal of no live failure of the withdrawal",
            )),
        }
    }

    /// Books a failure's reversal [`Self::unfail_check`] checked, journaled at `position`: the
    /// hold is held again (the caller takes it from the account, into debt if need be) and the
    /// network fee returns to the house. The withdrawal is `in_flight` again.
    pub(crate) fn unfailed(
        &mut self,
        id: u64,
        occurrence: u64,
        position: Position,
    ) -> Result<(Settles, u128), WriterError> {
        let w = self.withdrawal_mut(id)?;
        let f = w
            .failures
            .iter_mut()
            .find(|f| f.occurrence == occurrence)
            .ok_or_else(|| WriterError::unexpected("a reversal of no failure"))?;
        f.ended = Some(position);
        let network_fee = f.network_fee;
        w.state = State::InFlight;
        let held = w.held;
        let settles = Settles {
            amount: 0,
            ..Self::settles(w, network_fee)?
        };
        self.hold_by(settles.account, settles.asset, held, true)?;
        self.settle(settles, -1)?;
        Ok((settles, held))
    }

    /// Everything the custody service watches on the rail (section 5, `watch`): the latest
    /// disposition of every transfer on it, by journal position, and every withdrawal on it,
    /// by id, each with its liveness.
    pub(crate) fn watch(&self, rail: &str) -> Watch {
        let mut dispositions: Vec<(Position, DispositionView)> = self
            .dispositions
            .iter()
            .filter(|(_, d)| d.rail == rail)
            .map(|(identity, d)| {
                (
                    d.position,
                    DispositionView {
                        identity: identity.clone(),
                        occurrence: d.occurrence,
                        kind: match d.kind {
                            Kind::Credited(..) => Disposed::Credited,
                            Kind::Suspense(reason, _) => Disposed::Suspense(reason),
                            Kind::House(_) => Disposed::House,
                            Kind::Foreign => Disposed::Foreign,
                            Kind::Quarantined(reason, _) => Disposed::Quarantined(reason),
                        },
                        block: d.block,
                        live: d.live,
                        credited_to: d.credited_to,
                    },
                )
            })
            .collect();
        dispositions.sort_by_key(|(at, _)| at.seq());
        Watch {
            dispositions: dispositions.into_iter().map(|(_, d)| d).collect(),
            withdrawals: self
                .withdrawals
                .iter()
                .filter(|(_, w)| w.rail == rail)
                .map(|(id, w)| self.view_of(*id, w))
                .collect(),
        }
    }

    /// Every withdrawal on the rail in one of `states`, by id, as the custody service reads it.
    pub(crate) fn views(&self, rail: &str, states: &[WithdrawalState]) -> Vec<WithdrawalView> {
        self.withdrawals
            .iter()
            .filter(|(_, w)| w.rail == rail)
            .map(|(id, w)| self.view_of(*id, w))
            .filter(|v| states.contains(&v.state))
            .collect()
    }

    /// Every withdrawal of the account in any state, highest id first (spec 1o section 2,
    /// "Withdrawals").
    pub(crate) fn account_views(&self, account: AccountId) -> Vec<WithdrawalView> {
        self.withdrawals
            .iter()
            .rev()
            .filter(|(_, w)| w.account == account)
            .map(|(id, w)| self.view_of(*id, w))
            .collect()
    }

    /// The account's deposit list (spec 1o section 2, "Deposits"): the latest occurrence of
    /// every transfer that is the account's, by block height falling, then by the identity's
    /// canonical JSON rising.
    pub(crate) fn deposits(&self, account: AccountId) -> Vec<DepositView> {
        let mut list: Vec<DepositView> = self
            .dispositions
            .iter()
            .filter(|(identity, d)| self.deposit_owner(identity, d) == Some(account))
            .filter_map(|(identity, d)| {
                let (Kind::Credited(_, asset) | Kind::Suspense(_, asset)) = d.kind else {
                    return None;
                };
                let state = match d.kind {
                    _ if !d.live => DepositState::Removed,
                    Kind::Suspense(reason, _) if d.credited_to.is_none() => {
                        DepositState::Suspense(reason)
                    }
                    Kind::Credited(..)
                    | Kind::Suspense(..)
                    | Kind::House(_)
                    | Kind::Foreign
                    | Kind::Quarantined(..) => DepositState::Credited,
                };
                Some(DepositView {
                    rail: d.rail.clone(),
                    asset,
                    identity: identity.clone(),
                    key: state4::identity_json(identity).ok()?,
                    occurrence: d.occurrence,
                    amount: units(identity)?,
                    state,
                    block: d.block,
                })
            })
            .collect();
        list.sort_by(|a, b| {
            b.block
                .height
                .cmp(&a.block.height)
                .then_with(|| a.key.cmp(&b.key))
        });
        list
    }

    /// The account a transfer's latest disposition belongs to in the deposit list ("Whose"): a
    /// credit's account; a suspense entry's `credited_to` once it is credited out, and until
    /// then the account its `to` address is bound to; nobody for the house's, a foreign and a
    /// quarantined transfer.
    fn deposit_owner(&self, identity: &Identity, d: &Disposition) -> Option<AccountId> {
        match d.kind {
            Kind::Credited(account, _) => Some(account),
            Kind::Suspense(..) => d.credited_to.or_else(|| self.address_owner(identity, d)),
            Kind::House(_) | Kind::Foreign | Kind::Quarantined(..) => None,
        }
    }

    /// The account the transfer's `to` address is bound to on its network: for a live entry
    /// the account bound now, for a removed one the account bound before its removal, so a
    /// removed entry stays with whoever it belonged to when it was removed.
    fn address_owner(&self, identity: &Identity, d: &Disposition) -> Option<AccountId> {
        let Some(Owner::User(account)) = self
            .owners
            .get(&(identity.network.clone(), identity.to.clone()))
        else {
            return None;
        };
        if d.live {
            return Some(*account);
        }
        let removed = self.removals.get(&(identity.clone(), d.occurrence))?;
        self.bindings
            .iter()
            .any(|((rail, of), (address, at))| {
                of == account
                    && network(rail) == identity.network
                    && *address == identity.to
                    && at.seq() < removed.seq()
            })
            .then_some(*account)
    }

    /// Books a cancel [`Self::cancel_check`] checked, journaled at `position`: the hold
    /// returns.
    pub(crate) fn cancelled(&mut self, id: u64, position: Position) -> Result<(), WriterError> {
        let w = self
            .withdrawals
            .get_mut(&id)
            .ok_or_else(|| WriterError::unexpected("a cancel of no withdrawal"))?;
        w.state = State::Cancelled(position);
        let held = self.held.entry((w.account, w.asset)).or_insert(0);
        *held = held
            .checked_sub(w.held)
            .ok_or_else(|| WriterError::unexpected("a hold below zero"))?;
        if *held == 0 {
            self.held.remove(&(w.account, w.asset));
        }
        Ok(())
    }

    /// The asset's suspense.
    pub(crate) fn suspense(&self, asset: Asset) -> i128 {
        self.suspense.get(&asset).copied().unwrap_or(0)
    }

    /// The generation's rail with this id.
    pub(crate) fn rail(&self, id: &str) -> Result<&Rail, WriterError> {
        self.terms
            .rails()
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| WriterError::refused(format!("{id} is not one of the journal's rails")))
    }

    /// The address bound to the account on the rail, with the record that bound it.
    pub(crate) fn bound(&self, account: AccountId, rail: &str) -> Option<&(String, Position)> {
        self.bindings.get(&(rail.to_owned(), account))
    }

    /// The account the address is bound to on the network, if a user's.
    pub(crate) fn address_account(&self, network: &str, address: &str) -> Option<AccountId> {
        match self.owners.get(&(network.to_owned(), address.to_owned())) {
            Some(Owner::User(account)) => Some(*account),
            _ => None,
        }
    }

    /// Whether the transfer's latest journaled disposition is live.
    pub(crate) fn live_disposition(&self, identity: &Identity) -> bool {
        self.dispositions
            .get(identity)
            .is_some_and(|disposition| disposition.live)
    }

    /// Checks a `deposit_address` for the account on the rail (record format 2, section 4,
    /// "Keys"): the rail is the journal's and carries a user asset, and the address is
    /// nobody's yet on its network. A repeat of the bound address answers its first record.
    pub(crate) fn check_address(
        &self,
        account: AccountId,
        rail: &str,
        address: &str,
    ) -> Result<Option<Position>, WriterError> {
        self.rail(rail)?;
        self.require_enrolled(account)?;
        if self.is_pilot_rules()
            && (!self.canonical_address(rail, address) || self.inventory_conflict(rail, address))
        {
            return Err(WriterError::refused(
                "deposit address conflicts with inventory or is not canonical",
            ));
        }
        if !matches!(rail_asset(rail), Some(Asset::Btc | Asset::Usdt)) {
            return Err(WriterError::refused(
                "a gas asset's rail takes no deposit address",
            ));
        }
        if let Some((bound, position)) = self.bound(account, rail) {
            return if bound == address {
                Ok(Some(*position))
            } else {
                Err(WriterError::refused("a second address for (account, rail)"))
            };
        }
        if self.flagged(rail, RailFlag::Paused) {
            return Err(WriterError::refused(
                "a new deposit address on a paused rail",
            ));
        }
        if self.flagged(rail, RailFlag::Closing) {
            return Err(WriterError::refused(
                "a new deposit address on a closing rail",
            ));
        }
        if self.flagged(rail, RailFlag::FundingStop) {
            return Err(WriterError::refused(
                "a new deposit address on a rail under funding stop",
            ));
        }
        if self
            .owners
            .contains_key(&(network(rail).to_owned(), address.to_owned()))
        {
            return Err(WriterError::refused(
                "an address another account or the house holds on the network",
            ));
        }
        Ok(None)
    }

    /// Binds the address, after its `deposit_address` is written.
    pub(crate) fn bind(
        &mut self,
        account: AccountId,
        rail: &str,
        address: &str,
        position: Position,
    ) {
        self.bindings
            .insert((rail.to_owned(), account), (address.to_owned(), position));
        self.owners.insert(
            (network(rail).to_owned(), address.to_owned()),
            Owner::User(account),
        );
    }

    /// Checks a `house_address` (record format 2, section 4): the rail is the journal's and
    /// the address no account's. A repeat on the same rail answers its first record.
    pub(crate) fn check_house_address(
        &self,
        rail: &str,
        address: &str,
    ) -> Result<Option<Position>, WriterError> {
        self.rail(rail)?;
        if self.is_pilot_rules() && self.inventory_conflict(rail, address) {
            return Err(WriterError::refused(
                "house address conflicts with inventory",
            ));
        }
        if let Some(position) = self.houses.get(&(rail.to_owned(), address.to_owned())) {
            return Ok(Some(*position));
        }
        match self
            .owners
            .get(&(network(rail).to_owned(), address.to_owned()))
        {
            Some(Owner::User(_)) => Err(WriterError::refused("an address an account holds")),
            _ => Ok(None),
        }
    }

    /// Records a house address, after its `house_address` is written.
    pub(crate) fn add_house_address(&mut self, rail: &str, address: &str, position: Position) {
        self.houses
            .insert((rail.to_owned(), address.to_owned()), position);
        self.owners
            .insert((network(rail).to_owned(), address.to_owned()), Owner::House);
    }

    fn transfer_kind(
        &self,
        rail_id: &str,
        rail: &Rail,
        identity: &Identity,
        asset: Asset,
        inventory_origin: Option<bool>,
        day: u64,
    ) -> Result<Kind, WriterError> {
        let other = self.terms.rails().iter().find(|r| {
            r.id != rail.id && network(&r.id) == network(rail_id) && r.token == identity.token
        });
        if identity.token != rail.token {
            return match other {
                None => Ok(Kind::Foreign),
                Some(other) => {
                    let paid_ours = matches!(
                        self.owners.get(&(network(rail_id).to_owned(), identity.to.clone())),
                        Some(Owner::User(account))
                            if self.bound(*account, rail_id).is_some_and(|(a, _)| *a == identity.to)
                    );
                    if !paid_ours {
                        return Err(WriterError::refused(
                            "another rail's asset sent to an address that is not this rail's deposit address",
                        ));
                    }
                    let asset = rail_asset(&other.id)
                        .ok_or_else(|| WriterError::refused("an unknown asset"))?;
                    Ok(Kind::Suspense(SuspenseReason::WrongAsset, asset))
                }
            };
        }
        if self
            .houses
            .contains_key(&(rail_id.to_owned(), identity.to.clone()))
        {
            return Ok(Kind::House(asset));
        }
        match self
            .owners
            .get(&(network(rail_id).to_owned(), identity.to.clone()))
        {
            Some(Owner::User(account)) => match self.bound(*account, rail_id) {
                Some((address, _)) if *address == identity.to => {
                    Ok(if units(identity).is_some_and(|a| a < rail.minimum) {
                        Kind::Suspense(SuspenseReason::BelowMinimum, asset)
                    } else if inventory_origin == Some(false) {
                        Kind::Suspense(SuspenseReason::UnknownOrigin, asset)
                    } else if self.over_net(asset, units(identity))
                        || self.over_deposit_day(*account, asset, units(identity), day)
                    {
                        Kind::Suspense(SuspenseReason::OverLimit, asset)
                    } else if self.is_pilot_rules()
                        && (self.flagged(rail_id, RailFlag::Paused)
                            || self.flagged(rail_id, RailFlag::Closing))
                    {
                        Kind::Suspense(SuspenseReason::RailStopped, asset)
                    } else {
                        Kind::Credited(*account, asset)
                    })
                }
                _ => Err(WriterError::refused(
                    "a transfer to another rail's deposit address: wrong_asset is step 4b's",
                )),
            },
            Some(Owner::House) => Err(WriterError::refused(
                "a transfer to another rail's house address",
            )),
            None => Ok(Kind::Suspense(SuspenseReason::UnassignedAddress, asset)),
        }
    }

    /// Decides where a transfer on the rail went (record format 2, section 4, "Deposits"):
    /// to a house address, the house; to a bound address, the account at or above the rail's
    /// minimum and suspense below it; to an address bound to nobody, suspense; a token none of
    /// the network's rails carry, foreign. A live disposition of the same transfer in the same
    /// block is a repeat; in another block it is refused until a removal is journaled.
    pub(crate) fn classify(
        &self,
        rail_id: &str,
        identity: &Identity,
        block: Block,
        origin: Option<&[Option<String>]>,
        time: UtcMicros,
    ) -> Result<Classified, WriterError> {
        let rail = self.rail(rail_id)?;
        if identity.network != network(rail_id) {
            return Err(WriterError::refused(
                "an identity whose network is not its rail's",
            ));
        }
        if self.is_pilot_rules() {
            if let Some(origin) = origin {
                check_origin(rail_id, origin)?;
            }
        } else if origin.is_some() {
            return Err(WriterError::refused(
                "a test-journal deposit carries no origin",
            ));
        }
        if let Some(d) = self.dispositions.get(identity).filter(|d| d.live) {
            return if d.block == block {
                Ok(Classified::Repeat(d.position))
            } else {
                Err(WriterError::refused(
                    "a transfer with a live disposition in another block, until its removal",
                ))
            };
        }
        let occurrence = self
            .dispositions
            .get(identity)
            .map_or(1, |d| d.occurrence.saturating_add(1));
        let inventory_origin = origin.map(|origin| {
            origin.iter().all(Option::is_some)
                && origin
                    .iter()
                    .flatten()
                    .all(|address| self.active_wallet(rail_id, address, time))
        });
        let asset = rail_asset(rail_id).ok_or_else(|| WriterError::refused("an unknown asset"))?;
        let kind = self.transfer_kind(
            rail_id,
            rail,
            identity,
            asset,
            inventory_origin,
            utc_day(time),
        )?;
        let kind = match kind {
            Kind::Credited(_, asset) | Kind::Suspense(_, asset) | Kind::House(asset) => self
                .quarantine(asset, units(identity))
                .map_or(kind, |reason| Kind::Quarantined(reason, asset)),
            Kind::Foreign | Kind::Quarantined(..) => kind,
        };
        let recorded = self.disposition_origin(kind, origin, inventory_origin, &identity.txid)?;
        Ok(Classified::New(NewDisposition {
            kind,
            occurrence,
            origin: recorded.origin,
            inventory_origin: recorded.inventory,
        }))
    }

    fn prepared_txid(&self, txid: &[u8; 32]) -> bool {
        self.withdrawals
            .values()
            .any(|w| w.attempts.values().any(|a| a.txid == *txid))
    }

    fn disposition_origin(
        &self,
        kind: Kind,
        origin: Option<&[Option<String>]>,
        inventory_origin: Option<bool>,
        txid: &[u8; 32],
    ) -> Result<RecordedOrigin, WriterError> {
        let (origin, inventory_origin) = if self.is_pilot_rules()
            && matches!(kind, Kind::Credited(..) | Kind::Suspense(..))
        {
            let origin = origin.ok_or_else(|| {
                WriterError::refused("a mainnet deposit credited or in suspense carries its origin")
            })?;
            (Some(origin.to_vec()), inventory_origin)
        } else {
            (None, None)
        };
        if self.is_pilot_rules()
            && matches!(
                kind,
                Kind::Credited(..) | Kind::Suspense(..) | Kind::House(..)
            )
            && self.prepared_txid(txid)
        {
            return Err(WriterError::refused("our own change is not a deposit"));
        }
        Ok(RecordedOrigin {
            origin,
            inventory: inventory_origin,
        })
    }

    /// Why an arrived transfer of `amount` of `asset` is quarantined, if it is: above the
    /// asset's ceiling in force (an amount past 2^126 counts as above it), or else past the gross-flow
    /// cap (section 3, "Quarantine").
    pub(crate) fn quarantine(
        &self,
        asset: Asset,
        amount: Option<u128>,
    ) -> Option<QuarantineReason> {
        match amount {
            Some(a) if a <= self.ceiling(asset) => {
                let g = self.flow.get(&asset).copied().unwrap_or(0);
                (g.saturating_add(a) > ADMIT).then_some(QuarantineReason::OverFlow)
            }
            _ => Some(QuarantineReason::OverCeiling),
        }
    }

    /// Records a transfer's disposition, after its record is written, and moves the money it
    /// brings into the suspense or the house; a credit's money reaches the user through the
    /// engine and its balance record.
    pub(crate) fn dispose(
        &mut self,
        rail: &str,
        identity: Identity,
        new: NewDisposition,
        block: Block,
        position: Position,
        day: u64,
    ) -> Result<(), WriterError> {
        let NewDisposition {
            kind,
            occurrence,
            origin,
            inventory_origin,
        } = new;
        let amount = match kind {
            Kind::Foreign | Kind::Quarantined(..) => 0,
            Kind::Credited(..) | Kind::Suspense(..) | Kind::House(_) => units(&identity)
                .and_then(|a| i128::try_from(a).ok())
                .ok_or_else(|| WriterError::refused("an amount of our asset past 2^126"))?,
        };
        let asset = match kind {
            Kind::Credited(_, asset) | Kind::Suspense(_, asset) | Kind::House(asset) => Some(asset),
            Kind::Foreign | Kind::Quarantined(..) => None,
        };
        match kind {
            Kind::Suspense(_, asset) => {
                let s = self.suspense.entry(asset).or_insert(0);
                *s = add(*s, amount)?;
            }
            Kind::House(asset) => {
                let h = self.house.entry(asset).or_insert(0);
                *h = add(*h, amount)?;
            }
            Kind::Credited(account, asset) => {
                self.net_by(asset, amount)?;
                self.credited_today(account, asset, amount.unsigned_abs(), day)?;
            }
            Kind::Foreign | Kind::Quarantined(..) => {}
        }
        if let Some(asset) = asset {
            let i = self.inflow.entry(asset).or_insert(0);
            *i = add(*i, amount)?;
            self.flow_by(asset, amount.unsigned_abs())?;
        }
        self.dispositions.insert(
            identity,
            Disposition {
                rail: rail.to_owned(),
                kind,
                occurrence,
                block,
                position,
                live: true,
                credited_to: None,
                origin,
                inventory_origin,
            },
        );
        Ok(())
    }
}

impl Ledgers {
    /// Checks a `custody_cursor` (section 4): the rail is the journal's and the cursor is monotone
    /// per (rail, feed), one hash per height. The same block again answers the first record.
    pub(crate) fn cursor_check(
        &self,
        rail: &str,
        feed: Feed,
        position: Block,
    ) -> Result<Option<Position>, WriterError> {
        self.rail(rail)?;
        match self.cursors.get(&(rail.to_owned(), feed)) {
            Some((last, at)) if *last == position => Ok(Some(*at)),
            Some((last, _)) if position.height < last.height => {
                Err(WriterError::refused("a cursor below the rail's last"))
            }
            Some((last, _)) if position.height == last.height => Err(WriterError::refused(
                "a cursor at the rail's last height with another hash",
            )),
            _ => Ok(None),
        }
    }

    /// Books a cursor [`Self::cursor_check`] took, journaled at `at`.
    pub(crate) fn cursor_moved(&mut self, rail: &str, feed: Feed, position: Block, at: Position) {
        self.cursors.insert((rail.to_owned(), feed), (position, at));
    }

    /// What the journal owes in `asset`: U + S + H + F, which conservation holds equal to
    /// B + I - O + J.
    pub(crate) fn owed(&self, asset: Asset) -> Result<i128, WriterError> {
        let of = |map: &BTreeMap<Asset, i128>| map.get(&asset).copied().unwrap_or(0);
        add(
            add(
                add(of(&self.baseline), of(&self.inflow))?,
                of(&self.adjusted),
            )?,
            of(&self.outflow).saturating_neg(),
        )
    }

    /// Every feed's newest cursor on the rail, as the `cursors` read answers them.
    pub(crate) fn cursors(&self, rail: &str) -> Vec<(Feed, Block)> {
        self.cursors
            .iter()
            .filter(|((on, _), (_, _))| on.as_str() == rail)
            .map(|((_, feed), (position, _))| (*feed, *position))
            .collect()
    }

    /// The difference the asset's latest reconciliation recorded, if it named `cut`.
    pub(crate) fn reconciliation_difference(&self, asset: Asset, cut: Position) -> Option<i128> {
        self.reconciled
            .get(&asset)
            .filter(|r| r.cut == cut)
            .map(|r| r.difference)
    }

    /// Allocates the asset's cut at the head `at` and keeps it as the outstanding pair, replacing
    /// any before it (section 4).
    pub(crate) fn cut(&mut self, asset: Asset, at: Position) -> Result<Cut, WriterError> {
        let cut = Cut {
            at,
            owed: self.owed(asset)?,
        };
        self.cuts.insert(asset, cut);
        Ok(cut)
    }

    /// The generation's custody terms.
    pub(crate) fn terms(&self) -> &Custody {
        &self.terms
    }

    /// The asset limits in force, with the market limits waiting for the next batch.
    pub(crate) const fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Ends every outstanding cut, as a `snapshot` record does (section 4).
    pub(crate) fn end_cuts(&mut self) {
        self.cuts.clear();
    }

    /// Whether the asset's latest `reconciliation` showed a shortage (section 4, "Pause and
    /// page").
    pub(crate) fn paused(&self, asset: Asset) -> bool {
        self.reconciled
            .get(&asset)
            .is_some_and(|r| r.difference < 0)
    }

    /// The `reconciliation` the writer writes for `reading` against the asset's outstanding cut:
    /// `owed` from the pair, the difference computed. Refused `no_cut` with no pair outstanding,
    /// and for a cut other than the pair's or entries section 4 refuses.
    pub(crate) fn reconcile_check(
        &self,
        asset: Asset,
        cut: Position,
        reading: ChainReading,
    ) -> Result<CustodyEvent, WriterError> {
        let pair = self
            .cuts
            .get(&asset)
            .ok_or_else(|| WriterError::refused("no_cut: no cut is outstanding for the asset"))?;
        if pair.at != cut {
            return Err(WriterError::refused(
                "a cut other than the asset's outstanding one",
            ));
        }
        let difference = difference(&reading, pair.owed)?;
        let event = CustodyEvent::Reconciliation {
            asset,
            cut,
            difference,
            holdings: reading.holdings,
            owed: pair.owed,
            heights: reading.heights,
            final_unjournaled_in: reading.final_unjournaled_in,
            final_unjournaled_out: reading.final_unjournaled_out,
            foreign: reading.foreign,
        };
        self.entries_check(&event)?;
        Ok(event)
    }

    /// Checks a journaled `reconciliation` on replay, which holds no pair (section 4): `owed_at`
    /// is the sum replay kept at the cut, which it keeps only at a transaction's last record
    /// already replayed, from the later of the asset's last reconciliation and the newest
    /// snapshot on, so `None` refuses every cut section 4 refuses; `owed` must be that sum, and
    /// the equation and entries must hold.
    pub(crate) fn reconciliation_check(
        &self,
        event: &CustodyEvent,
        owed_at: Option<i128>,
    ) -> Result<Asset, WriterError> {
        let CustodyEvent::Reconciliation {
            asset,
            difference: written,
            holdings,
            owed,
            heights,
            final_unjournaled_in,
            final_unjournaled_out,
            foreign,
            ..
        } = event
        else {
            return Err(WriterError::unexpected("not a reconciliation"));
        };
        let Some(sum) = owed_at else {
            return Err(WriterError::refused(
                "a cut replay holds no sum at: not a transaction's last record from the later of the asset's last reconciliation and the newest snapshot on, before this record, on the chain",
            ));
        };
        if *owed != sum {
            return Err(WriterError::refused(
                "owed is not U + S + H + F of the asset at the cut",
            ));
        }
        let reading = ChainReading {
            heights: heights.clone(),
            holdings: *holdings,
            final_unjournaled_in: final_unjournaled_in.clone(),
            final_unjournaled_out: final_unjournaled_out.clone(),
            foreign: foreign.clone(),
        };
        if difference(&reading, *owed)? != *written {
            return Err(WriterError::refused(
                "holdings + out - in - owed is not the difference",
            ));
        }
        self.entries_check(event)?;
        Ok(*asset)
    }

    /// Checks a reconciliation's `heights` and `final_unjournaled_out` (section 4): every rail of
    /// the asset once and no other; every entry a prepared attempt of a withdrawal on a rail of
    /// the asset or whose fee coin it is, and a `cancel` only in the fee coin's record, with its
    /// prepared network fee.
    fn entries_check(&self, event: &CustodyEvent) -> Result<(), WriterError> {
        let CustodyEvent::Reconciliation {
            asset,
            heights,
            final_unjournaled_out,
            cut,
            ..
        } = event
        else {
            return Err(WriterError::unexpected("not a reconciliation"));
        };
        let mut rails: Vec<&str> = self
            .terms
            .rails()
            .iter()
            .filter(|r| rail_asset(&r.id) == Some(*asset))
            .map(|r| r.id.as_str())
            .collect();
        rails.sort_unstable();
        if heights.iter().map(|h| h.rail.as_str()).ne(rails) {
            return Err(WriterError::refused(
                "heights that do not name every rail of the asset once and no other",
            ));
        }
        for out in final_unjournaled_out {
            if self.withdrawals.get(&out.id).is_some_and(|w| {
                w.resolutions.iter().any(|r| {
                    r.attempt == out.attempt
                        && r.position.seq() <= cut.seq()
                        && r.ended.is_none_or(|end| cut.seq() < end.seq())
                })
            }) {
                return Err(WriterError::refused(
                    "an out entry names a resolved attempt at the cut",
                ));
            }
            let w = self.withdrawals.get(&out.id);
            let (w, a) = w
                .and_then(|w| w.attempts.get(&out.attempt).map(|a| (w, a)))
                .ok_or_else(|| WriterError::refused("an out entry naming no prepared attempt"))?;
            let coin = fee_coin(&w.rail)?;
            if w.asset != *asset && coin != *asset {
                return Err(WriterError::refused(
                    "an out entry of a rail neither of the asset nor paying its fees in it",
                ));
            }
            if w.is_house_operation() && (coin != *asset || out.amount > a.network_fee) {
                return Err(WriterError::refused(HOUSE_GAS_ONLY));
            }
            if self.booked_at(out.id, w, out.attempt, *cut) {
                return Err(WriterError::refused(
                    "an out entry names an attempt whose gas a record live at the cut booked",
                ));
            }
            if a.kind == AttemptKind::Cancel && (coin != *asset || a.network_fee != out.amount) {
                return Err(WriterError::refused(
                    "a cancel entry outside its fee coin's record or other than its network fee",
                ));
            }
        }
        Ok(())
    }

    /// Whether a record live at `cut` booked the gas of `attempt` of operation `id` (plan 1zr
    /// section 4, "What replay cannot check"): a failed execution of any operation, or a house
    /// operation's completion.
    fn booked_at(&self, id: u64, w: &Withdrawal, attempt: u64, cut: Position) -> bool {
        let live_at = |at: Position, ended: Option<Position>| {
            at.seq() <= cut.seq() && ended.is_none_or(|end| cut.seq() < end.seq())
        };
        (w.is_house_operation()
            && w.completions
                .iter()
                .any(|o| o.attempt == attempt && live_at(o.position, o.ended)))
            || self.executions.get(&id).is_some_and(|all| {
                all.iter()
                    .any(|e| e.attempt == attempt && live_at(e.position, e.ended))
            })
    }

    /// Books a `reconciliation` journaled at `at`: it names the asset's outstanding pair, which
    /// ends, and a negative difference pauses the asset until a later one shows none.
    pub(crate) fn reconciled(
        &mut self,
        asset: Asset,
        cut: Position,
        difference: i128,
        at: Position,
    ) {
        self.cuts.remove(&asset);
        self.reconciled.insert(
            asset,
            Reconciled {
                at,
                cut,
                difference,
                adjusted_since: false,
            },
        );
        if self.is_pilot_rules() && difference != 0 {
            let rails: Vec<String> = self
                .terms
                .rails()
                .iter()
                .filter(|rail| {
                    rail_asset(&rail.id) == Some(asset)
                        || fee_coin(&rail.id).is_ok_and(|coin| coin == asset)
                })
                .map(|rail| rail.id.clone())
                .collect();
            for rail in rails {
                self.set_flag(&rail, RailFlag::Paused, true);
                self.pause_cause(&rail, "reconciliation", at);
            }
        }
    }
}

/// The credits a faucet claim pays, given the terms' asset list: both of record format 1's
/// amounts, filtered to the listed assets; an empty list closes the faucet (plan 1zb section 16,
/// slice FA).
pub(crate) fn faucet_credits(listed: Option<&[Asset]>) -> Vec<Credit> {
    [
        Credit {
            asset: Asset::Btc,
            amount: BTC_FAUCET_SATS,
        },
        Credit {
            asset: Asset::Usdt,
            amount: u64::try_from(USDT_FAUCET_MICROS).unwrap_or(u64::MAX),
        },
    ]
    .into_iter()
    .filter(|c| listed.is_none_or(|l| l.contains(&c.asset)))
    .collect()
}

/// `holdings` + the outs - the ins - `owed`: a reconciliation's difference (section 4). Each term
/// is at most 2^126, and a positive term is added while the running total is not above 0 and a
/// negative one taken off while it is, so the total stays within 2^127 while terms of both signs
/// remain; past that, an overflow means the difference itself is out of range. An amount past
/// 2^126, or such a difference, is refused.
fn difference(reading: &ChainReading, owed: i128) -> Result<i128, WriterError> {
    let past = || WriterError::refused("a reconciliation amount past 2^126");
    let amount = |n: u128| {
        (n <= fbx_journal::AMOUNT_BOUND)
            .then(|| i128::try_from(n).ok())
            .flatten()
            .ok_or_else(past)
    };
    let mut plus = vec![amount(reading.holdings)?];
    for out in &reading.final_unjournaled_out {
        plus.push(amount(out.amount)?);
    }
    let mut minus = Vec::new();
    if owed < 0 {
        plus.push(amount(owed.unsigned_abs())?);
    } else {
        minus.push(amount(owed.unsigned_abs())?);
    }
    for identity in &reading.final_unjournaled_in {
        minus.push(amount(units(identity).ok_or_else(past)?)?);
    }
    let mut total: i128 = 0;
    loop {
        total = match (total > 0, plus.last(), minus.last()) {
            (false, Some(p), _) | (true, Some(p), None) => {
                let p = *p;
                plus.pop();
                total.checked_add(p).ok_or_else(past)?
            }
            (_, _, Some(m)) => {
                let m = *m;
                minus.pop();
                total.checked_sub(m).ok_or_else(past)?
            }
            (_, None, None) => return Ok(total),
        };
    }
}

mod history;
mod state4;

pub use state4::identity_json;

#[cfg(test)]
mod tests {
    use fbx_journal::{Body, OperatorKey, Record};

    use super::*;

    struct Free;

    impl crate::replay::Pace for Free {
        async fn pace(&mut self, _op: fbx_budget::Op) -> Result<(), WriterError> {
            Ok(())
        }
        fn journal(&mut self) -> Option<&mut fbx_io::JournalDb> {
            None
        }
    }

    #[test]
    fn the_utc_day_turns_at_midnight() {
        assert_eq!(
            crate::utc_day(UtcMicros::new(1_794_096_000_000_000)),
            20_765,
            "2026-11-08T00:00:00Z"
        );
        assert_eq!(
            crate::utc_day(UtcMicros::new(1_794_182_399_999_999)),
            20_765,
            "2026-11-08T23:59:59.999999Z"
        );
        assert_eq!(
            crate::utc_day(UtcMicros::new(1_794_182_400_000_000)),
            20_766,
            "2026-11-09T00:00:00Z"
        );
    }

    fn pilot_records() -> Vec<Record> {
        let doc: serde_json::Value = serde_json::from_str(include_str!(
            "../../fbx-journal/tests/record_lines_mainnet.json"
        ))
        .expect("fixture");
        doc["journals"][0]["lines"]
            .as_array()
            .expect("lines")
            .iter()
            .map(|line| Record::parse_line(line["line"].as_str().expect("line")).expect("record"))
            .collect()
    }

    fn pilot_eth_record(kind: &str) -> Record {
        let doc: serde_json::Value = serde_json::from_str(include_str!(
            "../../fbx-journal/tests/record_lines_pilot_eth.json"
        ))
        .expect("fixture");
        doc["journals"][0]["lines"]
            .as_array()
            .expect("lines")
            .iter()
            .map(|line| line["line"].as_str().expect("line"))
            .find(|line| line.contains(&format!("\"kind\":\"{kind}\"")))
            .map(|line| Record::parse_line(line).expect("a plan 1zr record parses"))
            .expect("the vectors hold the kind")
    }

    #[tokio::test]
    async fn pilot_kinds_are_refused_in_a_test_journal() {
        let doc: serde_json::Value = serde_json::from_str(include_str!(
            "../../fbx-journal/tests/record_lines_format2.json"
        ))
        .expect("fixture");
        let launch = Record::parse_line(
            doc["journals"][1]["lines"][0]["line"]
                .as_str()
                .expect("line"),
        )
        .expect("launch");
        let Body::Launch {
            custody: Some(terms),
            ..
        } = &launch.body
        else {
            panic!("a format-2 launch")
        };
        assert!(
            !terms.is_mainnet(),
            "the certification shape is a test journal"
        );
        for kind in [
            "sweep_requested",
            "top_up_requested",
            "attempt_execution_failed",
        ] {
            let (mut chain, first) = fbx_journal::Chain::launch_format_2(
                launch.position.generation(),
                launch.time,
                2,
                terms.clone(),
            )
            .expect("chain");
            let listed = chain
                .append(launch.time, None, Body::BookListed)
                .expect("listed");
            let pilot = pilot_eth_record(kind);
            let planted = chain
                .append(launch.time, pilot.account, pilot.body.clone())
                .expect("a plan 1zr record appends");
            let refused = crate::replay::replay(&[first, listed, planted], &mut Free)
                .await
                .expect_err("a plan 1zr kind in a test journal");
            assert!(
                refused.to_string().contains("pilot records require"),
                "{kind}: {refused}"
            );
        }
    }

    fn pilot_eth_journal(journal: usize) -> Vec<Record> {
        let doc: serde_json::Value = serde_json::from_str(include_str!(
            "../../fbx-journal/tests/record_lines_pilot_eth.json"
        ))
        .expect("fixture");
        doc["journals"][journal]["lines"]
            .as_array()
            .expect("lines")
            .iter()
            .map(|line| Record::parse_line(line["line"].as_str().expect("line")).expect("record"))
            .collect()
    }

    #[tokio::test]
    async fn the_writer_books_plan_1zr_records_in_mainnet_and_rehearsal_journals() {
        let mainnet = pilot_eth_journal(0);
        let first = mainnet
            .iter()
            .position(|r| {
                let line = r.to_line().expect("line");
                line.contains("\"gas\"") || line.contains("\"kind\":\"attempt_execution_failed\"")
            })
            .expect("a record of slice S4");
        assert!(
            mainnet[..first]
                .iter()
                .any(|r| r.to_line().expect("line").contains("\"index\"")),
            "the records before it hold slice S2's indexed addresses"
        );
        crate::replay::replay(&mainnet[..first], &mut Free)
            .await
            .expect("the records before the first gas record replay");
        let (_, booked) = crate::replay::replay(&mainnet[..first.saturating_add(2)], &mut Free)
            .await
            .expect("slice 13 books the first gas record with its house balance");
        assert_eq!(
            booked.ledgers.as_ref().expect("custody").house(Asset::Eth),
            999_370_000_000_000_000,
            "the ETH house paid the top-up's gas used times its effective price, not its bound"
        );
        assert!(
            mainnet.iter().any(|r| r
                .to_line()
                .expect("line")
                .contains("\"kind\":\"withdrawal_reopened\"")),
            "the vectors hold slice 14's reorged sweep"
        );
        let (_, whole) = crate::replay::replay(&mainnet, &mut Free)
            .await
            .expect("slice 14 books the vectors' reopening, resolution, failure, removal and reconciliation");
        let l = whole.ledgers.as_ref().expect("custody");
        assert_eq!(
            l.house(Asset::Eth),
            991_055_000_000_000_000,
            "the ETH house paid every receipt's gas once and got back the reorged completion's"
        );
        assert_eq!(
            l.house(Asset::Usdt),
            0,
            "no house operation moved principal"
        );
        let rehearsal = pilot_eth_journal(1);
        let (_, replayed) = crate::replay::replay(&rehearsal, &mut Free)
            .await
            .expect("the testnet4 and Sepolia rehearsal journal replays whole");
        let l = replayed.ledgers.as_ref().expect("custody");
        assert!(
            l.is_pilot_rules(),
            "a rehearsal journal keeps the pilot rules"
        );
        assert_eq!(
            l.house(Asset::Eth),
            997_870_000_000_000_000,
            "the line checker's ETH house after the top-up's and the sweep's gas"
        );
        assert_eq!(
            l.bindings
                .get(&("BTC/bitcoin-testnet4".to_owned(), AccountId::new(0xa001)))
                .map(|(address, _)| address.as_str()),
            Some("tb1qgrpwwpudufy6ed46ysxcgcy6njtc4juk2htzrw"),
            "the line checker's bound tb seat address"
        );
    }

    #[test]
    fn mainnet_launch_enforces_rails_and_caps() {
        let records = pilot_records();
        let Body::Launch {
            custody: Some(terms),
            ..
        } = &records[0].body
        else {
            panic!("launch")
        };
        check_pilot_launch(terms, true).expect("mainnet launch");
        check_pilot_launch(terms, false).expect_err("mainnet upgrade");
        let mut book = crate::book::Book::new();
        book.start_custody(terms.clone(), false, records[0].position)
            .expect_err("no mainnet upgrade");
        book.start_custody(terms.clone(), true, records[0].position)
            .expect("mainnet launch");
        let (chain, _) = fbx_journal::Chain::launch_format_2(
            records[0].position.generation(),
            records[0].time,
            2,
            terms.clone(),
        )
        .expect("chain");
        let mut tx = crate::book::Tx::new(chain, records[0].time);
        book.request(
            &mut tx,
            crate::writer::Request::Faucet(AccountId::new(1), 0),
            None,
        )
        .expect_err("no mainnet faucet");
        assert!(tx.records.is_empty(), "no faucet record");
        book.house_address(
            &mut tx,
            "BTC/bitcoin",
            "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4",
        )
        .expect_err("unsigned mainnet house address");
        assert!(tx.records.is_empty(), "no unsigned house address");
        book.request(
            &mut tx,
            crate::writer::Request::OpenAccount(AccountId::new(1)),
            None,
        )
        .expect("account opens on mainnet");
        let written = tx.records.len();
        let error = book
            .address(
                &mut tx,
                AccountId::new(1),
                "BTC/bitcoin",
                "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4",
            )
            .expect_err("address from an unenrolled account");
        assert!(error.to_string().contains("enrolled"), "{error}");
        assert_eq!(tx.records.len(), written, "no record for a refused address");

        let btc = terms.limits().get(Asset::Btc);
        let limits = terms.limits().with(
            Asset::Btc,
            fbx_journal::AssetLimits {
                day: Some(2_700_001),
                ..btc
            },
        );
        let changed = terms
            .clone()
            .with_limits(limits)
            .expect("valid format-2 limits");
        check_pilot_launch(&changed, true).expect_err("excess pilot cap");
        check_pilot_caps(changed.limits(), false).expect_err("subsequent caps bounded");
        let lower = terms.limits().with(
            Asset::Btc,
            fbx_journal::AssetLimits {
                day: Some(2_699_999),
                ..btc
            },
        );
        check_pilot_caps(&lower, false).expect("lower subsequent cap");
        check_pilot_launch(&terms.clone().with_limits(lower).expect("limits"), true)
            .expect_err("launch caps exact");

        let changed = terms
            .limits()
            .with(Asset::Btc, fbx_journal::AssetLimits { net: None, ..btc });
        check_pilot_launch(
            &terms.clone().with_limits(changed).expect("format-2 limits"),
            true,
        )
        .expect_err("missing pilot cap");
    }

    #[test]
    fn signed_kinds_share_nonce_space() {
        let records = pilot_records();
        let Body::Launch {
            custody: Some(terms),
            ..
        } = &records[0].body
        else {
            panic!("launch")
        };
        let hash = records[0].hash().expect("hash");
        let enrolled = records
            .iter()
            .find(|r| {
                r.to_line()
                    .expect("line")
                    .contains("\"kind\":\"pilot_account_enrolled\"")
            })
            .expect("enrolled");
        let pause = records
            .iter()
            .find(|r| {
                r.to_line()
                    .expect("line")
                    .contains("\"kind\":\"rail_paused\"")
            })
            .expect("pause");
        let Body::Custody(event) = &enrolled.body else {
            panic!("event")
        };
        let Body::Custody(pause_event) = &pause.body else {
            panic!("pause")
        };

        let engine = Engine::new(EngineConfig::spec1());
        let mut ledgers = Ledgers::start(terms.clone(), &engine).expect("ledgers");
        ledgers.set_pilot_launch_hash(hash);
        for kind in ["limits_changed", "house_adjusted"] {
            let record = records
                .iter()
                .find(|r| {
                    r.to_line()
                        .expect("line")
                        .contains(&format!("\"kind\":\"{kind}\""))
                })
                .expect("signed record");
            let Body::Custody(event) = &record.body else {
                panic!("event")
            };
            if kind == "limits_changed" {
                ledgers
                    .change_limits(event, record.position.generation())
                    .expect("signed mainnet limit change");
            } else {
                ledgers
                    .adjust(event, record.position.generation())
                    .expect("signed mainnet adjustment");
            }
        }
        ledgers
            .consume_pilot_signature(event, hash, enrolled.position.generation())
            .expect("signed enrollment");
        ledgers
            .consume_pilot_signature(pause_event, hash, pause.position.generation())
            .expect("service nonce consumed");
        ledgers
            .consume_pilot_signature(pause_event, hash, pause.position.generation())
            .expect_err("service nonce cannot recur");

        let source: serde_json::Value =
            serde_json::from_str(&enrolled.to_line().expect("line")).expect("json");
        let mut duplicate: serde_json::Value =
            serde_json::from_str(&pause.to_line().expect("line")).expect("json");
        duplicate["body"]["nonce"] = source["body"]["nonce"].clone();
        let duplicate = Record::parse_line(&duplicate.to_string()).expect("shape");
        let Body::Custody(event) = &duplicate.body else {
            panic!("event")
        };
        let error = ledgers
            .consume_pilot_signature(event, hash, duplicate.position.generation())
            .expect_err("nonce reused by service pause");
        assert!(error.to_string().contains("nonce"), "{error}");
    }

    fn inventory_fixture(kind: &str) -> (Record, CustodyEvent) {
        let record = pilot_records()
            .into_iter()
            .find(|r| {
                r.to_line()
                    .expect("line")
                    .contains(&format!("\"kind\":\"{kind}\""))
            })
            .expect("fixture");
        let Body::Custody(event) = &record.body else {
            panic!("custody")
        };
        (record.clone(), event.clone())
    }

    fn pilot_ledgers() -> Ledgers {
        let records = pilot_records();
        let Body::Launch {
            custody: Some(terms),
            ..
        } = &records[0].body
        else {
            panic!("launch")
        };
        let mut ledgers =
            Ledgers::start(terms.clone(), &Engine::new(EngineConfig::spec1())).expect("ledgers");
        ledgers.set_pilot_launch_hash(records[0].hash().expect("hash"));
        ledgers
    }

    fn money_ledgers() -> Ledgers {
        let file = serde_json::json!({
            "limits": {
                "BTC": {"ceiling": "2100000000000000", "day": "50000", "deposit_day": "50000", "exchange_day": "50000", "net": "50000"},
                "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
                "TRX": {"ceiling": "1000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
                "USDT": {"ceiling": "1000000000000000000", "day": "20000000", "deposit_day": "20000000", "exchange_day": "20000000", "net": "20000000"},
            },
            "markets": {"BTC-USDT": {"max_lots": 10000, "max_open": 200, "max_price": 10_000_000_000_u64, "max_value": "1000000000000", "min_price": 1}},
            "money_v0": {"accounts": 1, "signer": "manual"},
            "operators": [
                "792b2c4a97c91106cd7e61d38978e3a634b340d0cfdf97cd116f28f90ff06964",
                "e7854856b004a426f694186fd7f7f0595a0a32b0d6296c3f2de6dbf669d69683",
            ],
            "rails": [
                {"minimum": "10000", "rail": "BTC/bitcoin", "token": null},
                {"minimum": "0", "rail": "ETH/ethereum", "token": null},
                {"minimum": "1000000", "rail": "USDT/ethereum", "token": "0xdac17f958d2ee523a2206206994597c13d831ec7"},
            ],
        });
        let terms =
            Custody::from_launch_terms(file.to_string().as_bytes()).expect("Money v0 launch terms");
        let records = pilot_records();
        let mut ledgers =
            Ledgers::start(terms, &Engine::new(EngineConfig::spec1())).expect("ledgers");
        ledgers.set_pilot_launch_hash(records[0].hash().expect("hash"));
        ledgers
    }

    #[test]
    fn a_money_journal_enrols_one_account_only() {
        let (record, event) = inventory_fixture("pilot_account_enrolled");
        let mut ledgers = money_ledgers();
        ledgers
            .inventory_transition(&event, record.position, record.time)
            .expect("the one account enrols");
        let mut second = event.clone();
        let CustodyEvent::Pilot(pilot) = &mut second else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::PilotAccountEnrolled {
            account,
            seat,
            ..
        }) = pilot.as_mut()
        else {
            panic!("enrol")
        };
        *seat = "retail-2".to_owned();
        *account = "0000000000000000000000000000a002".to_owned();
        let refused = ledgers
            .inventory_transition(&second, record.position, record.time)
            .expect_err("a second account is refused");
        assert!(
            refused.to_string().contains("one account only"),
            "{refused}"
        );
    }

    #[test]
    fn the_restore_scan_refuses_a_money_limits_change_above_the_cap() {
        let mut ledgers = money_ledgers();
        let limits = *ledgers.terms().limits();
        let over = limits.with(
            Asset::Btc,
            AssetLimits {
                day: Some(50_001),
                ..limits.get(Asset::Btc)
            },
        );
        let blank = fbx_journal::OperatorSignature {
            operator: OperatorKey::from_bytes([0; 32]),
            signature: [0; 64],
        };
        let event = CustodyEvent::LimitsChanged {
            limits: Box::new(over),
            nonce: 1,
            operators: [blank, blank],
        };
        let records = pilot_records();
        let refused = ledgers
            .book_history(&records[0], &event)
            .expect_err("an over-cap Money limits_changed in the snapshot scan is refused");
        assert!(refused.contains("cap is above its limit"), "{refused}");
    }

    #[test]
    fn the_restore_scan_refuses_widening_a_narrowed_money_limit() {
        let mut ledgers = money_ledgers();
        let limits = *ledgers.terms().limits();
        let narrowed = limits.with(
            Asset::Btc,
            AssetLimits {
                day: Some(10_000),
                ..limits.get(Asset::Btc)
            },
        );
        let blank = fbx_journal::OperatorSignature {
            operator: OperatorKey::from_bytes([0; 32]),
            signature: [0; 64],
        };
        let records = pilot_records();
        let narrow = CustodyEvent::LimitsChanged {
            limits: Box::new(narrowed),
            nonce: 1,
            operators: [blank, blank],
        };
        ledgers
            .book_history(&records[0], &narrow)
            .expect("lowering BTC day to 10,000 sat is taken");
        let widen = CustodyEvent::LimitsChanged {
            limits: Box::new(limits),
            nonce: 2,
            operators: [blank, blank],
        };
        let refused = ledgers
            .book_history(&records[0], &widen)
            .expect_err("widening the narrowed Money cap in the snapshot scan is refused");
        assert!(refused.contains("above the limits in force"), "{refused}");
    }

    #[test]
    fn seats_and_accounts_enrol_once() {
        let (record, event) = inventory_fixture("pilot_account_enrolled");
        let mut ledgers = pilot_ledgers();
        ledgers
            .inventory_transition(&event, record.position, record.time)
            .expect("enrol");
        ledgers
            .inventory_transition(&event, record.position, record.time)
            .expect_err("seat and account already enrolled");
        let mut changed = event.clone();
        let CustodyEvent::Pilot(pilot) = &mut changed else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::PilotAccountEnrolled {
            seat,
            ..
        }) = pilot.as_mut()
        else {
            panic!("enrol")
        };
        *seat = "maker".to_owned();
        ledgers
            .inventory_transition(&changed, record.position, record.time)
            .expect_err("account already enrolled");
        let CustodyEvent::Pilot(pilot) = &mut changed else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::PilotAccountEnrolled {
            seat,
            account,
            ..
        }) = pilot.as_mut()
        else {
            panic!("enrol")
        };
        *seat = "retail-1".to_owned();
        *account = "0000000000000000000000000000a002".to_owned();
        ledgers
            .inventory_transition(&changed, record.position, record.time)
            .expect_err("seat already occupied");
    }

    #[test]
    fn wallet_activates_at_its_deadline() {
        let (record, event) = inventory_fixture("owner_wallet_added");
        let CustodyEvent::Pilot(pilot) = &event else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::OwnerWalletAdded {
            rail,
            address,
            active_at,
            ..
        }) = pilot.as_ref()
        else {
            panic!("wallet")
        };
        let active_at = UtcMicros::parse(active_at).expect("time");
        let before = UtcMicros::new(active_at.get().checked_sub(1).expect("before"));
        let mut ledgers = pilot_ledgers();
        ledgers
            .inventory_transition(&event, record.position, record.time)
            .expect("add");
        let wallet = ledgers
            .key_state
            .wallets
            .get(&(rail.to_owned(), address.to_owned()))
            .expect("the wallet");
        assert_eq!(
            wallet.state,
            WalletStatus::Pending,
            "a new wallet starts pending"
        );
        ledgers.inventory_tick(before);
        let wallet = ledgers
            .key_state
            .wallets
            .get(&(rail.to_owned(), address.to_owned()))
            .expect("the wallet");
        assert_eq!(wallet.state, WalletStatus::Pending, "before its deadline");
        assert!(!ledgers.active_wallet(rail, address, before));
        ledgers.inventory_tick(active_at);
        let wallet = ledgers
            .key_state
            .wallets
            .get(&(rail.to_owned(), address.to_owned()))
            .expect("the wallet");
        assert_eq!(
            wallet.state,
            WalletStatus::Active,
            "its deadline activates it"
        );
        assert!(ledgers.active_wallet(rail, address, active_at));
        ledgers
            .inventory_transition(&event, record.position, record.time)
            .expect_err("wallet already present");
    }

    #[test]
    fn wallet_and_exchange_addresses_cannot_overlap_on_a_network() {
        let record = pilot_records()
            .into_iter()
            .find(|r| {
                r.to_line()
                    .expect("line")
                    .contains("\"kind\":\"owner_wallet_added\"")
                    && r.to_line().expect("line").contains("USDT/ethereum")
            })
            .expect("ethereum wallet");
        let Body::Custody(event) = &record.body else {
            panic!("custody")
        };
        let CustodyEvent::Pilot(pilot) = event else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::OwnerWalletAdded {
            address, ..
        }) = pilot.as_ref()
        else {
            panic!("wallet")
        };
        let mut ledgers = pilot_ledgers();
        ledgers.add_house_address("ETH/ethereum", address, record.position);
        ledgers
            .inventory_transition(event, record.position, record.time)
            .expect_err("house on the same network");
        let mut ledgers = pilot_ledgers();
        ledgers.bind(AccountId::new(1), "USDT/ethereum", address, record.position);
        ledgers
            .inventory_transition(event, record.position, record.time)
            .expect_err("deposit on the same network");
        let mut ledgers = pilot_ledgers();
        ledgers
            .inventory_transition(event, record.position, record.time)
            .expect("wallet");
        ledgers
            .check_house_address("ETH/ethereum", address)
            .expect_err("wallet conflicts with house on ETH rail");
        ledgers
            .check_address(AccountId::new(1), "USDT/ethereum", address)
            .expect_err("wallet conflicts with deposit");
    }

    #[tokio::test]
    async fn recovery_suspends_recent_wallets_until_confirmed() {
        let (record, event) = inventory_fixture("owner_wallet_added");
        let CustodyEvent::Pilot(pilot) = &event else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::OwnerWalletAdded {
            rail,
            address,
            active_at,
            ..
        }) = pilot.as_ref()
        else {
            panic!("wallet")
        };
        let deadline = UtcMicros::parse(active_at).expect("deadline");
        let generation = Generation::new(5);
        let mut ledgers = pilot_ledgers();
        ledgers
            .inventory_transition(&event, record.position, record.time)
            .expect("add");
        ledgers.inventory_recovery(record.time, generation);
        assert!(!ledgers.active_wallet(rail, address, deadline));
        let (_, mut confirmation) = inventory_fixture("owner_wallet_confirmed");
        let CustodyEvent::Pilot(pilot) = &mut confirmation else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::OwnerWalletConfirmed {
            rail: r,
            address: a,
            recovery,
            ..
        }) = pilot.as_mut()
        else {
            panic!("confirm")
        };
        *r = rail.clone();
        *a = address.clone();
        *recovery = format!("{:032x}", 6);
        ledgers
            .inventory_transition(&confirmation, record.position, deadline)
            .expect_err("wrong recovery");
        let CustodyEvent::Pilot(pilot) = &mut confirmation else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::OwnerWalletConfirmed {
            recovery,
            ..
        }) = pilot.as_mut()
        else {
            panic!("confirm")
        };
        *recovery = format!("{:032x}", generation.get());
        ledgers
            .inventory_transition(&confirmation, record.position, deadline)
            .expect("confirm");
        assert!(ledgers.active_wallet(rail, address, deadline));
        replay_inventory_recovery(rail, address, deadline, confirmation).await;
    }

    fn operator_signatures(
        event: &CustodyEvent,
        launch: RecordHash,
        generation: Generation,
    ) -> Vec<fbx_journal::PilotSignature> {
        use ed25519_dalek::{Signer, SigningKey};
        use std::fmt::Write;
        let doc: serde_json::Value = serde_json::from_str(include_str!(
            "../../fbx-journal/tests/record_lines_mainnet.json"
        ))
        .expect("fixture");
        let message = event
            .mainnet_signed_message(launch, generation)
            .expect("signed message");
        let mut signatures = Vec::new();
        for secret in doc["operator_secrets"].as_array().expect("secrets") {
            let secret = secret.as_str().expect("secret");
            let mut bytes = [0_u8; 32];
            for (i, byte) in bytes.iter_mut().enumerate() {
                let start = i.checked_mul(2).expect("offset");
                *byte = u8::from_str_radix(
                    secret
                        .get(start..start.checked_add(2).expect("end"))
                        .expect("hex"),
                    16,
                )
                .expect("byte");
            }
            let key = SigningKey::from_bytes(&bytes);
            let signature =
                key.sign(&message)
                    .to_bytes()
                    .iter()
                    .fold(String::new(), |mut output, byte| {
                        write!(output, "{byte:02x}").expect("write");
                        output
                    });
            signatures.push(fbx_journal::PilotSignature {
                operator: OperatorKey::from_bytes(key.verifying_key().to_bytes()).to_string(),
                signature,
            });
        }
        signatures.sort_by(|a, b| a.operator.cmp(&b.operator));
        signatures
    }

    fn resign_confirmation(event: &mut CustodyEvent, launch: RecordHash, generation: Generation) {
        let signatures = operator_signatures(event, launch, generation);
        let CustodyEvent::Pilot(pilot) = event else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::OwnerWalletConfirmed {
            operators,
            ..
        }) = pilot.as_mut()
        else {
            panic!("confirmation")
        };
        *operators = signatures;
    }

    async fn replay_inventory_recovery(
        rail: &str,
        address: &str,
        deadline: UtcMicros,
        mut confirmation: CustodyEvent,
    ) {
        let records = pilot_records();
        let (chain, book) = crate::replay::replay(&records[..14], &mut Free)
            .await
            .expect("published enrollment and inventory prefix replays");
        let next_generation = Generation::new(99);
        let (_, recovery) = fbx_journal::Chain::recover(
            next_generation,
            chain.head(),
            fbx_journal::RecordFormat::Two,
            vec![],
            deadline,
            None,
        )
        .expect("recovery");
        let (mut chain, recovered) = crate::replay::replay_after(
            chain,
            book,
            &[recovery],
            &mut Free,
            [records[0].position.generation()].into_iter().collect(),
        )
        .await
        .expect("recovery replays");
        assert!(
            !recovered.owner_wallet_active(rail, address, deadline),
            "recent wallet suspended on replay"
        );
        let CustodyEvent::Pilot(pilot) = &mut confirmation else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::OwnerWalletConfirmed {
            recovery,
            ..
        }) = pilot.as_mut()
        else {
            panic!("confirmation")
        };
        *recovery = format!("{:032x}", next_generation.get());
        resign_confirmation(
            &mut confirmation,
            records[0].hash().expect("launch hash"),
            next_generation,
        );
        let before = chain.clone();
        let confirmation = chain
            .append(deadline, None, Body::Custody(confirmation))
            .expect("confirmation record");
        let (_, confirmed) = crate::replay::replay_after(
            before,
            recovered,
            &[confirmation],
            &mut Free,
            [records[0].position.generation(), next_generation]
                .into_iter()
                .collect(),
        )
        .await
        .expect("signed confirmation replays");
        assert!(
            confirmed.owner_wallet_active(rail, address, deadline),
            "confirmed wallet activates"
        );
    }

    const BTC_ADDRESS: &str = "bc1qgrpwwpudufy6ed46ysxcgcy6njtc4jukq3s3ca";
    const USDT_ADDRESS: &str = "0x9a58d281102771885551eaa6647100d934e3f8d7";
    const OTHER_USDT_ADDRESS: &str = "0x0000000000000000000000000000000000000002";
    const BTC_WALLET: &str = "bc1qjs22q3axflnc3p46jayf92vp7ejtr4mr0yyxme";
    const BTC_HOUSE: &str = "bc1q7qjvwcn0ae943qldvawkmhaatfvtgxes7mym2g";
    const USDT_WALLET: &str = "0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b";
    const USDT_STRANGER: &str = "0x3be124f372021865d8e1c19cc2c721baf7aa25ed";
    const TETHER: &str = "0xdac17f958d2ee523a2206206994597c13d831ec7";
    const WALLET_PROOF: &str = "0xababababababababababababababababababababababababababababababababababababababababababababababababababababababababababababababababab";

    fn record_at(index: usize) -> Record {
        pilot_records().into_iter().nth(index).expect("record")
    }

    fn apply_pilot(ledgers: &mut Ledgers, record: &Record) -> Result<(), WriterError> {
        let Body::Custody(event) = &record.body else {
            panic!("custody")
        };
        ledgers.inventory_transition(event, record.position, record.time)
    }

    fn enrol_a001(ledgers: &mut Ledgers) {
        let record = record_at(3);
        apply_pilot(ledgers, &record).expect("enrolment");
    }

    fn insert_withdrawal(
        ledgers: &mut Ledgers,
        id: u64,
        rail: &str,
        asset: Asset,
        kind: AttemptKind,
        broadcasts: &[BroadcastResult],
    ) {
        let at = Position::new(Generation::new(0), 0);
        let attempt = Attempt {
            kind,
            tx: Vec::new(),
            txid: [0; 32],
            network_fee: 0,
            change: None,
            expiry: None,
            prepared: at,
            sent: Some(at),
            broadcasts: broadcasts.iter().map(|result| (*result, None)).collect(),
        };
        ledgers.withdrawals.insert(
            id,
            Withdrawal {
                operation: Operation::Withdrawal,
                account: AccountId::new(0xa001),
                client_id: id,
                rail: rail.to_owned(),
                asset,
                to: String::new(),
                amount: 1,
                held: 1,
                state: State::InFlight,
                attempts: std::collections::BTreeMap::from([(1, attempt)]),
                authorized: BTreeMap::new(),
                broadcasts: Vec::new(),
                completions: Vec::new(),
                paid_twice: Vec::new(),
                failures: Vec::new(),
                reopenings: BTreeMap::new(),
                resolutions: Vec::new(),
                touched: 0,
            },
        );
    }

    fn authorization_fixture(rail: &str, asset: Asset, id: u64) -> Ledgers {
        let mut ledgers = pilot_ledgers();
        insert_withdrawal(&mut ledgers, id, rail, asset, AttemptKind::Send, &[]);
        let w = ledgers.withdrawals.get_mut(&id).expect("withdrawal");
        w.state = State::Requested;
        w.attempts.clear();
        let time = record_at(28).time;
        ledgers.key_state.wallets.insert(
            (rail.to_owned(), String::new()),
            InventoryWallet {
                state: WalletStatus::Active,
                added: time,
                active_at: time,
                recovery: None,
                events: Vec::new(),
            },
        );
        ledgers.houses.insert(
            (rail.to_owned(), "house".to_owned()),
            Position::new(Generation::new(0), 0),
        );
        ledgers
    }

    fn authorize(
        ledgers: &mut Ledgers,
        id: u64,
        attempt: u64,
        fence: u64,
        kind: &str,
        input: fbx_journal::InputsOrNonce,
    ) -> Result<(), WriterError> {
        let event = CustodyEvent::Pilot(Box::new(fbx_journal::PilotEvent::Kind(
            fbx_journal::PilotKind::AttemptAuthorized {
                amount: if kind == "cancel" { "0" } else { "1" }.to_owned(),
                attempt,
                destination: if kind == "cancel" { "house" } else { "" }.to_owned(),
                fence,
                id,
                inputs_or_nonce: input,
                kind: kind.to_owned(),
            },
        )));
        ledgers.inventory_transition(
            &event,
            Position::new(Generation::new(0), 1),
            record_at(28).time,
        )
    }

    fn resolution_fixture() -> Ledgers {
        let mut l = authorization_fixture("USDT/ethereum", Asset::Usdt, 1);
        authorize(
            &mut l,
            1,
            1,
            1,
            "send",
            fbx_journal::InputsOrNonce::Nonce(7),
        )
        .expect("authorization");
        let w = l.withdrawals.get_mut(&1).expect("withdrawal");
        w.state = State::Sending;
        w.attempts.insert(
            1,
            Attempt {
                kind: AttemptKind::Send,
                tx: Vec::new(),
                txid: [3; 32],
                network_fee: 2,
                change: None,
                expiry: None,
                prepared: Position::new(Generation::new(0), 2),
                sent: None,
                broadcasts: Vec::new(),
            },
        );
        l.held.insert((AccountId::new(0xa001), Asset::Usdt), 1);
        l.set_flag("USDT/ethereum", RailFlag::Paused, true);
        l
    }

    fn resolve_fixture(
        l: &mut Ledgers,
        outcome: &str,
        occurrence: u64,
        seq: u64,
    ) -> Result<(), WriterError> {
        let mut line: serde_json::Value =
            serde_json::from_str(&record_at(43).to_line().expect("line")).expect("json");
        let fields = line["body"].as_object_mut().expect("a body");
        fields.remove("gas");
        fields.remove("network_fee");
        let mut record =
            Record::parse_line(&line.to_string()).expect("record format 2's form parses");
        let Body::Custody(CustodyEvent::Pilot(pilot)) = &mut record.body else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::AttemptResolved {
            id,
            outcome: value,
            occurrence: n,
            ..
        }) = pilot.as_mut()
        else {
            panic!("resolution")
        };
        *id = 1;
        *value = outcome.to_owned();
        *n = occurrence;
        let Body::Custody(event) = &record.body else {
            panic!("custody")
        };
        l.inventory_transition(event, Position::new(Generation::new(0), seq), record.time)
    }

    fn withdrawal_prepared(
        id: u64,
        attempt: u64,
        kind: AttemptKind,
        txid: [u8; 32],
        network_fee: u128,
    ) -> CustodyEvent {
        CustodyEvent::WithdrawalPrepared {
            id,
            attempt,
            kind,
            change: None,
            expiry: None,
            network_fee,
            tx: Vec::new(),
            txid,
        }
    }

    fn proof(spenders: &[(u64, [u8; 32])]) -> Vec<ProofAttempt> {
        spenders
            .iter()
            .map(|(attempt, txid)| ProofAttempt {
                attempt: *attempt,
                spenders: vec![fbx_journal::Spender {
                    block: Block {
                        hash: [1; 32],
                        height: 1,
                    },
                    txid: *txid,
                }],
            })
            .collect()
    }

    fn live_send_and_bump() -> Ledgers {
        let mut l = authorization_fixture("USDT/ethereum", Asset::Usdt, 1);
        authorize(
            &mut l,
            1,
            1,
            1,
            "send",
            fbx_journal::InputsOrNonce::Nonce(7),
        )
        .expect("send");
        l.prepare_check(1, 1, AttemptKind::Send)
            .expect("preparing the send");
        l.prepared(
            &withdrawal_prepared(1, 1, AttemptKind::Send, [3; 32], 11),
            Position::new(Generation::new(0), 31),
        )
        .expect("prepared send");
        l.sent_check(1, 1, &[3; 32]).expect("sending the send");
        l.sent(1, 1, Position::new(Generation::new(0), 32))
            .expect("sent send");
        authorize(
            &mut l,
            1,
            2,
            1,
            "bump",
            fbx_journal::InputsOrNonce::Nonce(7),
        )
        .expect("bump");
        l.prepare_check(1, 2, AttemptKind::Bump)
            .expect("preparing the bump");
        l.prepared(
            &withdrawal_prepared(1, 2, AttemptKind::Bump, [4; 32], 13),
            Position::new(Generation::new(0), 33),
        )
        .expect("prepared bump");
        l
    }

    fn rlp_string(bytes: &[u8]) -> Vec<u8> {
        if bytes.len() == 1 && bytes[0] < 128 {
            return bytes.to_vec();
        }
        let mut out = if bytes.len() < 56 {
            vec![
                u8::try_from(bytes.len())
                    .expect("short string")
                    .checked_add(0x80)
                    .expect("short string header"),
            ]
        } else {
            let length = u32::try_from(bytes.len())
                .expect("string length")
                .to_be_bytes();
            let skip = length.iter().take_while(|byte| **byte == 0).count();
            let mut head = vec![
                u8::try_from(4_usize.checked_sub(skip).expect("length bytes"))
                    .expect("length bytes")
                    .checked_add(0xb7)
                    .expect("long string header"),
            ];
            head.extend_from_slice(&length[skip..]);
            head
        };
        out.extend_from_slice(bytes);
        out
    }

    fn rlp_list(items: &[Vec<u8>]) -> Vec<u8> {
        let payload: Vec<u8> = items.concat();
        let mut out = if payload.len() < 56 {
            vec![
                u8::try_from(payload.len())
                    .expect("short list")
                    .checked_add(0xc0)
                    .expect("short list header"),
            ]
        } else {
            let length = u32::try_from(payload.len())
                .expect("list length")
                .to_be_bytes();
            let skip = length.iter().take_while(|byte| **byte == 0).count();
            let mut head = vec![
                u8::try_from(4_usize.checked_sub(skip).expect("length bytes"))
                    .expect("length bytes")
                    .checked_add(0xf7)
                    .expect("long list header"),
            ];
            head.extend_from_slice(&length[skip..]);
            head
        };
        out.extend_from_slice(&payload);
        out
    }

    fn uint(value: u128) -> Vec<u8> {
        let bytes = value.to_be_bytes();
        let skip = bytes.iter().take_while(|byte| **byte == 0).count();
        rlp_string(&bytes[skip..])
    }

    #[tokio::test]
    async fn paid_resolution_books_and_reopens_like_completion() {
        let mut l = resolution_fixture();
        resolve_fixture(&mut l, "paid", 1, 3).expect("paid resolution");
        assert_eq!(l.withdrawals[&1].state, State::Completed);
        assert_eq!(l.held.get(&(AccountId::new(0xa001), Asset::Usdt)), None);
        assert_eq!(l.house.get(&Asset::Eth), Some(&-2));
        l.reopen_check(1, 1, 1).expect("reopen check");
        l.reopened(1, 1, 1, Position::new(Generation::new(0), 4))
            .expect("reopen");
        assert_eq!(l.withdrawals[&1].state, State::Sending);
        assert_eq!(l.held.get(&(AccountId::new(0xa001), Asset::Usdt)), Some(&1));
        assert_eq!(l.house.get(&Asset::Eth), Some(&0));
        assert_eq!(l.occurrence(1, 1).expect("occurrence"), 2);
        let records = pilot_records();
        crate::replay::replay(&records[..46], &mut Free)
            .await
            .expect("mainnet resolution and balance blocks replay");
    }

    #[test]
    fn not_paid_resolution_books_and_reverses_only_the_fee() {
        let mut l = resolution_fixture();
        resolve_fixture(&mut l, "not_paid", 1, 3).expect("not paid resolution");
        assert_eq!(l.withdrawals[&1].state, State::InFlight);
        assert_eq!(l.held.get(&(AccountId::new(0xa001), Asset::Usdt)), Some(&1));
        assert_eq!(l.house.get(&Asset::Eth), Some(&-2));
        l.fail_check(1, &[], 0)
            .expect("dead attempt needs no failure proof");
        let landing = Landing {
            attempt: 1,
            txid: [3; 32],
            block: Block {
                hash: [0; 32],
                height: 1,
            },
            network_fee: 2,
        };
        l.complete_check(1, landing)
            .expect_err("a live resolution forbids completion");
        let w = l.withdrawals.get_mut(&1).expect("withdrawal");
        w.completions.push(outcome(
            Landing {
                attempt: 2,
                ..landing
            },
            1,
            Position::new(Generation::new(0), 3),
        ));
        l.paid_twice_check(1, landing, 1)
            .expect_err("a live resolution forbids paid twice");
        l.withdrawals
            .get_mut(&1)
            .expect("withdrawal")
            .completions
            .clear();
        let heights = l
            .terms
            .rails()
            .iter()
            .filter(|rail| rail_asset(&rail.id) == Some(Asset::Usdt))
            .map(|rail| RailHeight {
                rail: rail.id.clone(),
                block: Block {
                    hash: [0; 32],
                    height: 1,
                },
            })
            .collect();
        let mut reconciliation = CustodyEvent::Reconciliation {
            asset: Asset::Usdt,
            cut: Position::new(Generation::new(0), 3),
            difference: 0,
            holdings: 0,
            owed: 0,
            heights,
            final_unjournaled_in: Vec::new(),
            final_unjournaled_out: vec![FinalOut {
                id: 1,
                attempt: 1,
                amount: 1,
            }],
            foreign: Vec::new(),
        };
        l.entries_check(&reconciliation)
            .expect_err("live resolution at cut");
        if let CustodyEvent::Reconciliation { cut, .. } = &mut reconciliation {
            *cut = Position::new(Generation::new(0), 2);
        }
        l.entries_check(&reconciliation)
            .expect("cut precedes resolution");
        l.reopen_check(1, 1, 1).expect("reopen check");
        l.reopened(1, 1, 1, Position::new(Generation::new(0), 4))
            .expect("reopen");
        assert_eq!(l.withdrawals[&1].state, State::Sending);
        assert_eq!(l.house.get(&Asset::Eth), Some(&0));
        assert_eq!(l.occurrence(1, 1).expect("occurrence"), 2);
        if let CustodyEvent::Reconciliation { cut, .. } = &mut reconciliation {
            *cut = Position::new(Generation::new(0), 3);
        }
        l.entries_check(&reconciliation)
            .expect_err("resolution was live at the earlier cut");
        if let CustodyEvent::Reconciliation { cut, .. } = &mut reconciliation {
            *cut = Position::new(Generation::new(0), 4);
        }
        l.entries_check(&reconciliation)
            .expect("resolution ended at the cut");
    }

    #[test]
    fn resolution_requires_pause_and_one_live_nonce() {
        let mut l = resolution_fixture();
        l.set_flag("USDT/ethereum", RailFlag::Paused, false);
        resolve_fixture(&mut l, "not_paid", 1, 3).expect_err("unpaused rail");
        l.set_flag("USDT/ethereum", RailFlag::Paused, true);
        let w = l.withdrawals.get_mut(&1).expect("withdrawal");
        let mut other = w.authorized[&1].clone();
        other.input = fbx_journal::InputsOrNonce::Nonce(8);
        w.authorized.insert(2, other);
        resolve_fixture(&mut l, "not_paid", 1, 3).expect_err("two live nonces");
    }

    #[test]
    fn a_resolution_takes_one_live_nonce_but_a_dead_attempt_still_uses_its_nonce() {
        let mut l = resolution_fixture();
        authorize(
            &mut l,
            1,
            2,
            1,
            "cancel",
            fbx_journal::InputsOrNonce::Nonce(7),
        )
        .expect("a cancel at the send's nonce");
        resolve_fixture(&mut l, "not_paid", 1, 3)
            .expect("a resolution with a second live attempt at its nonce");
        assert!(!live_authorization(&l.withdrawals[&1], 1));
        l.set_flag("USDT/ethereum", RailFlag::Paused, false);
        let error = authorize(
            &mut l,
            1,
            3,
            2,
            "send",
            fbx_journal::InputsOrNonce::Nonce(7),
        )
        .expect_err("a send at a dead attempt's nonce");
        assert!(error.to_string().contains("conflict"), "{error}");
    }

    #[test]
    fn reopened_resolution_revives_its_nonce() {
        let mut l = resolution_fixture();
        resolve_fixture(&mut l, "not_paid", 1, 3).expect("resolution");
        assert!(!live_authorization(&l.withdrawals[&1], 1));
        l.set_flag("USDT/ethereum", RailFlag::Paused, false);
        authorize(
            &mut l,
            1,
            2,
            2,
            "send",
            fbx_journal::InputsOrNonce::Nonce(8),
        )
        .expect("new nonce");
        l.reopened(1, 1, 1, Position::new(Generation::new(0), 4))
            .expect("reopen");
        assert_eq!(l.withdrawals[&1].state, State::InFlight);
        assert!(live_authorization(&l.withdrawals[&1], 1));
        l.set_flag("USDT/ethereum", RailFlag::Paused, true);
        resolve_fixture(&mut l, "not_paid", 2, 5).expect_err("revived nonce alongside new nonce");
    }

    fn another_withdrawal(l: &mut Ledgers, id: u64, rail: &str, asset: Asset) {
        insert_withdrawal(l, id, rail, asset, AttemptKind::Send, &[]);
        let w = l.withdrawals.get_mut(&id).expect("withdrawal");
        w.state = State::Requested;
        w.attempts.clear();
        let time = record_at(28).time;
        l.key_state.wallets.insert(
            (rail.to_owned(), String::new()),
            InventoryWallet {
                state: WalletStatus::Active,
                added: time,
                active_at: time,
                recovery: None,
                events: Vec::new(),
            },
        );
        l.houses.insert(
            (rail.to_owned(), "house".to_owned()),
            Position::new(Generation::new(0), 0),
        );
    }

    #[test]
    fn a_dead_not_paid_nonce_stays_reserved_for_another_withdrawal() {
        let mut l = resolution_fixture();
        resolve_fixture(&mut l, "not_paid", 1, 3).expect("a not-paid receipt");
        assert!(!live_authorization(&l.withdrawals[&1], 1));
        another_withdrawal(&mut l, 2, "ETH/ethereum", Asset::Eth);
        let error = authorize(
            &mut l,
            2,
            1,
            1,
            "send",
            fbx_journal::InputsOrNonce::Nonce(7),
        )
        .expect_err("a nonce a live not-paid receipt used");
        assert!(error.to_string().contains("reserved"), "{error}");
    }

    #[test]
    fn a_reopened_not_paid_attempt_is_live_after_a_failure() {
        let mut l = resolution_fixture();
        resolve_fixture(&mut l, "not_paid", 1, 3).expect("resolution");
        l.fail_check(1, &[], 0)
            .expect("a dead attempt needs no proof");
        l.failed(1, 1, &[], 0, Position::new(Generation::new(0), 4))
            .expect("failure");
        assert_eq!(l.withdrawals[&1].state, State::Failed);
        l.reopen_check(1, 1, 1).expect("reopen check");
        l.reopened(1, 1, 1, Position::new(Generation::new(0), 5))
            .expect("reopen");
        assert_eq!(l.withdrawals[&1].state, State::Failed);
        assert!(
            live_authorization(&l.withdrawals[&1], 1),
            "the reopened attempt is live after a failure"
        );
        another_withdrawal(&mut l, 2, "ETH/ethereum", Asset::Eth);
        let error = authorize(
            &mut l,
            2,
            1,
            1,
            "send",
            fbx_journal::InputsOrNonce::Nonce(7),
        )
        .expect_err("a revived nonce");
        assert!(error.to_string().contains("reserved"), "{error}");
    }

    #[test]
    fn a_reopened_not_paid_attempt_is_live_after_a_completion() {
        let mut l = resolution_fixture();
        resolve_fixture(&mut l, "not_paid", 1, 3).expect("resolution");
        let landing = Landing {
            attempt: 2,
            txid: [4; 32],
            block: Block {
                hash: [0; 32],
                height: 1,
            },
            network_fee: 2,
        };
        l.withdrawals
            .get_mut(&1)
            .expect("withdrawal")
            .attempts
            .insert(
                2,
                Attempt {
                    kind: AttemptKind::Send,
                    tx: Vec::new(),
                    txid: [4; 32],
                    network_fee: 2,
                    change: None,
                    expiry: None,
                    prepared: Position::new(Generation::new(0), 3),
                    sent: None,
                    broadcasts: Vec::new(),
                },
            );
        let Outcomes::New(_, occurrence) = l.complete_check(1, landing).expect("completion check")
        else {
            panic!("new")
        };
        l.completed(1, occurrence, landing, Position::new(Generation::new(0), 4))
            .expect("completion");
        assert_eq!(l.withdrawals[&1].state, State::Completed);
        l.reopen_check(1, 1, 1).expect("reopen check");
        l.reopened(1, 1, 1, Position::new(Generation::new(0), 5))
            .expect("reopen");
        assert_eq!(l.withdrawals[&1].state, State::Completed);
        assert!(
            live_authorization(&l.withdrawals[&1], 1),
            "the reopened attempt is live after a completion"
        );
        another_withdrawal(&mut l, 2, "ETH/ethereum", Asset::Eth);
        let error = authorize(
            &mut l,
            2,
            1,
            1,
            "send",
            fbx_journal::InputsOrNonce::Nonce(7),
        )
        .expect_err("a revived nonce");
        assert!(error.to_string().contains("reserved"), "{error}");
    }

    #[test]
    fn a_reopened_not_paid_resolution_counts_one_record_beside_a_live_paid_twice() {
        let mut l = resolution_fixture();
        l.withdrawals
            .get_mut(&1)
            .expect("withdrawal")
            .paid_twice
            .push(Outcome {
                attempt: 2,
                occurrence: 1,
                txid: [4; 32],
                block: Block {
                    hash: [0; 32],
                    height: 1,
                },
                network_fee: 2,
                position: Position::new(Generation::new(0), 3),
                ended: None,
            });
        resolve_fixture(&mut l, "not_paid", 1, 4).expect("resolution");
        let (outcome, other) = l.reopen_check(1, 1, 1).expect("reopen check");
        assert!(matches!(outcome, Outcomes::New(_, 1)), "a new reopening");
        assert_eq!(
            other, None,
            "a not-paid resolution's reopening reverses no paid-twice record"
        );
        l.reopened(1, 1, 1, Position::new(Generation::new(0), 5))
            .expect("reopen");
        assert_eq!(
            l.reopened_records(1, 1, 1),
            Some(1),
            "the reopening wrote one record, so a repeat answers one"
        );
        assert!(
            l.withdrawals[&1]
                .paid_twice
                .iter()
                .any(|o| o.attempt == 2 && o.ended.is_none()),
            "the other attempt's paid-twice record stays live"
        );
    }

    #[test]
    fn authorization_numbers_and_fences_never_go_backwards() {
        let mut l = authorization_fixture("USDT/ethereum", Asset::Usdt, 1);
        assert!(
            authorize(
                &mut l,
                1,
                2,
                2,
                "send",
                fbx_journal::InputsOrNonce::Nonce(1)
            )
            .is_err()
        );
        authorize(
            &mut l,
            1,
            1,
            2,
            "send",
            fbx_journal::InputsOrNonce::Nonce(1),
        )
        .expect("first");
        assert!(
            authorize(
                &mut l,
                1,
                2,
                1,
                "cancel",
                fbx_journal::InputsOrNonce::Nonce(1)
            )
            .is_err()
        );
        authorize(
            &mut l,
            1,
            2,
            2,
            "cancel",
            fbx_journal::InputsOrNonce::Nonce(1),
        )
        .expect("cancel");
    }

    #[test]
    fn bitcoin_replacements_conflict_with_every_live_attempt() {
        let mut l = authorization_fixture("BTC/bitcoin", Asset::Btc, 1);
        let input = |vout| {
            fbx_journal::InputsOrNonce::Outpoints(vec![fbx_journal::Outpoint {
                txid: "00".repeat(32),
                vout,
            }])
        };
        authorize(&mut l, 1, 1, 1, "send", input(0)).expect("first");
        assert!(authorize(&mut l, 1, 2, 1, "cancel", input(1)).is_err());
        authorize(&mut l, 1, 2, 1, "cancel", input(0)).expect("conflict");
    }

    #[test]
    fn ethereum_reservations_are_shared_across_rails() {
        let mut l = authorization_fixture("USDT/ethereum", Asset::Usdt, 1);
        authorize(
            &mut l,
            1,
            1,
            1,
            "send",
            fbx_journal::InputsOrNonce::Nonce(4),
        )
        .expect("first");
        insert_withdrawal(
            &mut l,
            2,
            "ETH/ethereum",
            Asset::Eth,
            AttemptKind::Send,
            &[],
        );
        let w = l.withdrawals.get_mut(&2).expect("withdrawal");
        w.state = State::Requested;
        w.attempts.clear();
        let time = record_at(28).time;
        l.key_state.wallets.insert(
            ("ETH/ethereum".to_owned(), String::new()),
            InventoryWallet {
                state: WalletStatus::Active,
                added: time,
                active_at: time,
                recovery: None,
                events: Vec::new(),
            },
        );
        assert!(
            authorize(
                &mut l,
                2,
                1,
                1,
                "send",
                fbx_journal::InputsOrNonce::Nonce(4)
            )
            .is_err()
        );
        authorize(
            &mut l,
            2,
            1,
            1,
            "send",
            fbx_journal::InputsOrNonce::Nonce(5),
        )
        .expect("new nonce");
    }

    #[test]
    fn preparation_matches_authorization_and_house_change() {
        let mut l = authorization_fixture("BTC/bitcoin", Asset::Btc, 27);
        let auth_record = record_at(28);
        let Body::Custody(CustodyEvent::Pilot(pilot)) = &auth_record.body else {
            panic!("authorization")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::AttemptAuthorized {
            kind,
            destination,
            amount,
            inputs_or_nonce,
            fence,
            ..
        }) = pilot.as_ref()
        else {
            panic!("authorization")
        };
        l.withdrawals
            .get_mut(&27)
            .expect("withdrawal")
            .authorized
            .insert(
                1,
                Authorization {
                    kind: kind.clone(),
                    destination: destination.clone(),
                    amount: amount.clone(),
                    input: inputs_or_nonce.clone(),
                    fence: *fence,
                    position: Position::new(Generation::new(0), 0),
                },
            );
        l.houses.insert(
            ("BTC/bitcoin".to_owned(), BTC_HOUSE.to_owned()),
            auth_record.position,
        );
        let prepared = record_at(29);
        let time = prepared.time;
        let Body::Custody(event) = &prepared.body else {
            panic!("preparation")
        };
        l.prepare_event_check(event, time).expect("vector terms");
        let mut changed_terms = event.clone();
        let CustodyEvent::Pilot(pilot) = &mut changed_terms else {
            panic!("preparation")
        };
        let fbx_journal::PilotEvent::Prepared { base, .. } = pilot.as_mut() else {
            panic!("preparation")
        };
        let CustodyEvent::WithdrawalPrepared { change, .. } = base.as_mut() else {
            panic!("preparation")
        };
        *change = None;
        l.prepare_event_check(&changed_terms, time)
            .expect_err("a change output other than the authorized change");
        l.withdrawals
            .get_mut(&27)
            .expect("withdrawal")
            .authorized
            .get_mut(&1)
            .expect("authorization")
            .amount = "20001".to_owned();
        l.prepare_event_check(event, time)
            .expect_err("an output amount other than the authorized amount");
        l.withdrawals
            .get_mut(&27)
            .expect("withdrawal")
            .authorized
            .get_mut(&1)
            .expect("authorization")
            .amount = amount.clone();
        let newest = l
            .withdrawals
            .get(&27)
            .expect("withdrawal")
            .authorized
            .get(&1)
            .expect("authorization")
            .clone();
        l.withdrawals
            .get_mut(&27)
            .expect("withdrawal")
            .authorized
            .insert(2, newest);
        l.prepare_event_check(event, time)
            .expect_err("a preparation of an attempt that is not the newest authorization");
        l.withdrawals
            .get_mut(&27)
            .expect("withdrawal")
            .authorized
            .remove(&2);
        l.key_state.highest_fence = fence.saturating_add(1);
        l.prepare_event_check(event, time)
            .expect_err("a fence below the journal's newest");
        l.key_state.highest_fence = *fence;
        l.houses
            .remove(&("BTC/bitcoin".to_owned(), BTC_HOUSE.to_owned()));
        l.prepare_event_check(event, time)
            .expect_err("a change output that does not pay the rail's house");
    }

    fn prepared_base_mut(event: &mut CustodyEvent) -> &mut CustodyEvent {
        let CustodyEvent::Pilot(pilot) = event else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Prepared { base, .. } = pilot.as_mut() else {
            panic!("prepared")
        };
        base.as_mut()
    }

    #[test]
    fn preparation_requires_an_active_owner_wallet_at_its_time() {
        let mut l = authorization_fixture("BTC/bitcoin", Asset::Btc, 27);
        let auth_record = record_at(28);
        let Body::Custody(CustodyEvent::Pilot(pilot)) = &auth_record.body else {
            panic!("authorization")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::AttemptAuthorized {
            kind,
            destination,
            amount,
            inputs_or_nonce,
            fence,
            ..
        }) = pilot.as_ref()
        else {
            panic!("authorization")
        };
        let withdrawal = l.withdrawals.get_mut(&27).expect("withdrawal");
        withdrawal.to = BTC_WALLET.to_owned();
        withdrawal.authorized.insert(
            1,
            Authorization {
                kind: kind.clone(),
                destination: destination.clone(),
                amount: amount.clone(),
                input: inputs_or_nonce.clone(),
                fence: *fence,
                position: auth_record.position,
            },
        );
        l.houses.insert(
            ("BTC/bitcoin".to_owned(), BTC_HOUSE.to_owned()),
            auth_record.position,
        );
        let prepared = record_at(29);
        let time = prepared.time;
        let Body::Custody(event) = &prepared.body else {
            panic!("preparation")
        };
        l.key_state.wallets.insert(
            ("BTC/bitcoin".to_owned(), BTC_WALLET.to_owned()),
            InventoryWallet {
                state: WalletStatus::Active,
                added: time,
                active_at: time,
                recovery: None,
                events: Vec::new(),
            },
        );
        l.prepare_event_check(event, time)
            .expect("an active destination wallet");
        let wallet = l
            .key_state
            .wallets
            .get_mut(&("BTC/bitcoin".to_owned(), BTC_WALLET.to_owned()))
            .expect("wallet");
        wallet.state = WalletStatus::Pending;
        wallet.active_at = UtcMicros::new(time.get().saturating_add(1));
        l.prepare_event_check(event, time)
            .expect_err("a destination wallet that is not active until later");
        l.key_state
            .wallets
            .get_mut(&("BTC/bitcoin".to_owned(), BTC_WALLET.to_owned()))
            .expect("wallet")
            .state = WalletStatus::Removed;
        l.prepare_event_check(event, time)
            .expect_err("a preparation after the destination wallet's removal");
        let mut cancel = event.clone();
        if let CustodyEvent::WithdrawalPrepared { kind, .. } = prepared_base_mut(&mut cancel) {
            *kind = AttemptKind::Cancel;
        }
        l.withdrawals
            .get_mut(&27)
            .expect("withdrawal")
            .authorized
            .get_mut(&1)
            .expect("authorization")
            .kind = "cancel".to_owned();
        let error = l
            .prepare_event_check(&cancel, time)
            .expect_err("a cancel whose signed terms differ");
        assert!(
            !error.to_string().contains("active owner wallet"),
            "a cancel is exempt from the destination inventory: {error}"
        );
        assert!(error.to_string().contains("signed terms"), "{error}");
    }

    #[tokio::test]
    async fn a_preparation_after_the_destination_wallet_s_removal_is_refused_live_and_on_replay() {
        let records = pilot_records();
        let generation = records[0].position.generation();
        let launch = records[0].hash().expect("launch hash");
        let (chain, book) = crate::replay::replay(&records[..29], &mut Free)
            .await
            .expect("the journal through the authorization replays");
        let mut removal = CustodyEvent::Pilot(Box::new(fbx_journal::PilotEvent::Kind(
            fbx_journal::PilotKind::OwnerWalletRemoved {
                address: BTC_WALLET.to_owned(),
                nonce: format!("{:032x}", 0x5eed_0001_u128),
                operators: Vec::new(),
                rail: "BTC/bitcoin".to_owned(),
            },
        )));
        let signatures = operator_signatures(&removal, launch, generation);
        let CustodyEvent::Pilot(pilot) = &mut removal else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::OwnerWalletRemoved {
            operators,
            ..
        }) = pilot.as_mut()
        else {
            panic!("removal")
        };
        *operators = signatures;
        let time = records[29].time;
        let before = chain.clone();
        let mut chain = chain;
        let removal = chain
            .append(time, None, Body::Custody(removal))
            .expect("removal record");
        let (mut chain, mut book) = crate::replay::replay_after(
            before,
            book,
            &[removal],
            &mut Free,
            [generation].into_iter().collect(),
        )
        .await
        .expect("the removal replays");
        let Body::Custody(event) = &records[29].body else {
            panic!("preparation")
        };
        let mut tx = crate::book::Tx::new(chain.clone(), time);
        let error = book
            .prepare(&mut tx, event)
            .expect_err("a live preparation after the destination wallet's removal");
        assert!(error.to_string().contains("active owner wallet"), "{error}");
        assert!(
            tx.records.is_empty(),
            "a refused preparation writes no record"
        );
        let replayed = chain
            .append(time, records[29].account, Body::Custody(event.clone()))
            .expect("preparation record");
        let error = crate::replay::replay_after(
            chain,
            book,
            &[replayed],
            &mut Free,
            [generation].into_iter().collect(),
        )
        .await
        .expect_err("a replayed preparation after the destination wallet's removal");
        assert!(error.to_string().contains("active owner wallet"), "{error}");
    }

    #[tokio::test]
    async fn a_repeat_preparation_answers_only_the_first_record_s_terms() {
        let records = pilot_records();
        let (chain, mut book) = crate::replay::replay(&records[..29], &mut Free)
            .await
            .expect("the journal through the authorization replays");
        let Body::Custody(event) = &records[29].body else {
            panic!("preparation")
        };
        let mut tx = crate::book::Tx::new(chain, records[29].time);
        let first = book.prepare(&mut tx, event).expect("the first preparation");
        let written = tx.records.len();
        assert_eq!(
            book.prepare(&mut tx, event)
                .expect("the first record's terms repeat"),
            first
        );
        assert_eq!(tx.records.len(), written, "a repeat writes no record");
        let mut other_kind = event.clone();
        if let CustodyEvent::WithdrawalPrepared { kind, .. } = prepared_base_mut(&mut other_kind) {
            *kind = AttemptKind::Bump;
        }
        let error = book
            .prepare(&mut tx, &other_kind)
            .expect_err("a repeat preparation with a different kind");
        assert!(error.to_string().contains("different terms"), "{error}");
        let mut other_tx = event.clone();
        if let CustodyEvent::WithdrawalPrepared { tx: bytes, .. } = prepared_base_mut(&mut other_tx)
        {
            bytes.push(0);
        }
        let error = book
            .prepare(&mut tx, &other_tx)
            .expect_err("a repeat preparation with different signed bytes");
        assert!(error.to_string().contains("different terms"), "{error}");
        assert_eq!(tx.records.len(), written, "a refusal writes no record");
    }

    #[test]
    fn broadcast_retry_returns_the_previous_result() {
        let mut l = pilot_ledgers();
        insert_withdrawal(&mut l, 1, "BTC/bitcoin", Asset::Btc, AttemptKind::Send, &[]);
        let at = Position::new(Generation::new(0), 5);
        l.broadcast(1, 1, BroadcastResult::Broadcast, None, at)
            .expect("broadcast");
        assert_eq!(
            l.broadcast_retry(1, 1, BroadcastResult::Broadcast),
            Some(at)
        );
        assert_eq!(l.broadcast_retry(1, 1, BroadcastResult::Refused), None);
    }

    #[tokio::test]
    async fn a_duplicate_broadcast_result_answers_the_first_record_and_writes_none() {
        let records = pilot_records();
        let generation = records[0].position.generation();
        let (chain, mut book) = crate::replay::replay(&records[..30], &mut Free)
            .await
            .expect("the journal through the preparation replays");
        let time = records[29].time;
        let mut tx = crate::book::Tx::new(chain, time);
        let first = book
            .broadcast(&mut tx, 27, 1, BroadcastResult::Broadcast, None)
            .expect("a broadcast");
        assert_eq!(tx.records.len(), 1, "the first broadcast writes one record");
        assert_eq!(
            book.broadcast(&mut tx, 27, 1, BroadcastResult::Broadcast, None)
                .expect("a duplicate result"),
            first
        );
        assert_eq!(tx.records.len(), 1, "a duplicate result writes no record");
        let written = tx.records[0].clone();
        let (chain, book) = crate::replay::replay(&records[..30], &mut Free)
            .await
            .expect("the journal replays again");
        let before = chain.clone();
        let mut chain = chain;
        let replayed = chain
            .append(written.time, written.account, written.body.clone())
            .expect("the broadcast record");
        assert_eq!(replayed, written, "the record appended again");
        crate::replay::replay_after(
            before,
            book,
            &[replayed],
            &mut Free,
            [generation].into_iter().collect(),
        )
        .await
        .expect("replay writes the same broadcast record");
    }

    #[tokio::test]
    async fn the_book_refuses_an_authorization_at_a_nonce_another_withdrawal_reserves() {
        let records = pilot_records();
        let generation = records[0].position.generation();
        let account = AccountId::new(0xa001);
        let to = "0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b";
        let (chain, mut book) = crate::replay::replay(&records[..39], &mut Free)
            .await
            .expect("the journal through the USDT authorization replays");
        let time = UtcMicros::new(records[38].time.get().saturating_add(60_000_000));
        let mut tx = crate::book::Tx::new(chain, time);
        let id = book
            .request_withdrawal(&mut tx, account, "USDT/ethereum", to, 1_000_000, 3)
            .expect("a second request")
            .seq();
        assert_eq!(
            tx.records.len(),
            2,
            "the request writes its record and the hold's balance"
        );
        let written = tx.records.clone();
        let authorization = CustodyEvent::Pilot(Box::new(fbx_journal::PilotEvent::Kind(
            fbx_journal::PilotKind::AttemptAuthorized {
                amount: "1000000".to_owned(),
                attempt: 1,
                destination: to.to_owned(),
                fence: 3,
                id,
                inputs_or_nonce: fbx_journal::InputsOrNonce::Nonce(0),
                kind: "send".to_owned(),
            },
        )));
        let error = book
            .pilot_inventory(&mut tx, authorization.clone())
            .expect_err("a nonce a live attempt of another withdrawal took");
        assert!(error.to_string().contains("reserved"), "{error}");
        assert_eq!(
            tx.records.len(),
            2,
            "a refused authorization writes no record"
        );
        let (chain, book) = crate::replay::replay(&records[..39], &mut Free)
            .await
            .expect("the journal replays again");
        let (mut chain, book) = crate::replay::replay_after(
            chain,
            book,
            &written,
            &mut Free,
            [generation].into_iter().collect(),
        )
        .await
        .expect("the second request replays");
        let before = chain.clone();
        let record = chain
            .append(time, Some(account), Body::Custody(authorization))
            .expect("the authorization record");
        let error = crate::replay::replay_after(
            before,
            book,
            &[record],
            &mut Free,
            [generation].into_iter().collect(),
        )
        .await
        .expect_err("a replayed authorization at a reserved nonce");
        assert!(error.to_string().contains("reserved"), "{error}");
    }

    #[test]
    fn safety_cancel_can_prepare_before_an_earlier_attempt() {
        let mut l = authorization_fixture("USDT/ethereum", Asset::Usdt, 1);
        authorize(
            &mut l,
            1,
            1,
            1,
            "send",
            fbx_journal::InputsOrNonce::Nonce(1),
        )
        .expect("send");
        authorize(
            &mut l,
            1,
            2,
            1,
            "cancel",
            fbx_journal::InputsOrNonce::Nonce(1),
        )
        .expect("cancel");
        l.prepare_check(1, 2, AttemptKind::Cancel)
            .expect("a safety cancel prepares before an earlier attempt");
    }

    #[test]
    fn a_safety_cancel_prepares_its_signed_terms_without_an_active_destination_wallet() {
        let mut l = authorization_fixture("USDT/ethereum", Asset::Usdt, 1);
        authorize(
            &mut l,
            1,
            1,
            1,
            "send",
            fbx_journal::InputsOrNonce::Nonce(7),
        )
        .expect("send");
        let house = zr::HOUSE;
        let time = record_at(28).time;
        l.houses.insert(
            ("USDT/ethereum".to_owned(), house.to_owned()),
            Position::new(Generation::new(0), 0),
        );
        let cancel = CustodyEvent::Pilot(Box::new(fbx_journal::PilotEvent::Kind(
            fbx_journal::PilotKind::AttemptAuthorized {
                amount: "0".to_owned(),
                attempt: 2,
                destination: house.to_owned(),
                fence: 1,
                id: 1,
                inputs_or_nonce: fbx_journal::InputsOrNonce::Nonce(7),
                kind: "cancel".to_owned(),
            },
        )));
        l.inventory_transition(&cancel, Position::new(Generation::new(0), 30), time)
            .expect("a safety cancel over an earlier attempt");
        l.key_state
            .wallets
            .remove(&("USDT/ethereum".to_owned(), String::new()));
        l.prepare_check(1, 2, AttemptKind::Cancel)
            .expect("the safety cancel's state");
        let signed = |key: &str| {
            let (tx, txid) = zr::signed_tx(key, 1, 7, house, &[]);
            let txid: [u8; 32] = zr::bytes_of(&format!("0x{txid}"))
                .try_into()
                .expect("a txid");
            CustodyEvent::Pilot(Box::new(fbx_journal::PilotEvent::Prepared {
                base: Box::new(CustodyEvent::WithdrawalPrepared {
                    id: 1,
                    attempt: 2,
                    kind: AttemptKind::Cancel,
                    change: None,
                    expiry: None,
                    network_fee: 2_400_000_000_000_000,
                    tx: zr::bytes_of(&format!("0x{tx}")),
                    txid,
                }),
                fence: 1,
            }))
        };
        let stranger = l
            .prepare_event_check(&signed(zr::SEAT_KEY), time)
            .expect_err("a safety cancel signed by a key that is not the house's");
        assert!(
            stranger
                .to_string()
                .contains("an Ethereum preparation's signer is the operation's sender"),
            "{stranger}"
        );
        let preparation = signed(zr::HOUSE_KEY);
        l.prepare_event_check(&preparation, time)
            .expect("a safety cancel with its signed terms and no active destination wallet");
        let mut send = preparation.clone();
        if let CustodyEvent::Pilot(pilot) = &mut send {
            let fbx_journal::PilotEvent::Prepared { base, .. } = pilot.as_mut() else {
                panic!("prepared")
            };
            let CustodyEvent::WithdrawalPrepared { kind, .. } = base.as_mut() else {
                panic!("preparation")
            };
            *kind = AttemptKind::Send;
        }
        l.withdrawals
            .get_mut(&1)
            .expect("withdrawal")
            .authorized
            .get_mut(&2)
            .expect("authorization")
            .kind = "send".to_owned();
        let error = l
            .prepare_event_check(&send, time)
            .expect_err("a send with no active destination wallet");
        assert!(error.to_string().contains("active owner wallet"), "{error}");
    }

    #[test]
    fn failure_proofs_name_every_live_send_and_bump_and_a_spender_the_writer_cannot_relate_is_ambiguous()
     {
        let mut l = live_send_and_bump();
        l.fail_check(1, &[], 0)
            .expect_err("a proof that omits both live attempts");
        l.fail_check(1, &proof(&[(1, [2; 32])]), 0)
            .expect_err("a proof that omits the bump");
        let ambiguous = |l: &Ledgers, p: &[ProofAttempt], fee: u128, what: &str| {
            let (_, releases) = l.fail_check(1, p, fee).expect(what);
            assert!(!releases, "{what}: the hold stays");
        };
        ambiguous(
            &l,
            &proof(&[(1, [2; 32]), (2, [2; 32])]),
            0,
            "a proof whose spenders the writer cannot relate to the attempts",
        );
        ambiguous(
            &l,
            &proof(&[(1, [3; 32]), (2, [4; 32])]),
            24,
            "a proof naming the send and the bump as their own spenders: a payment",
        );
        l.fail_check(1, &proof(&[(1, [3; 32]), (2, [4; 32])]), 11)
            .expect_err("a network fee below the sum");
        ambiguous(
            &l,
            &proof(&[(1, [2; 32]), (2, [4; 32])]),
            13,
            "only the bump's fee among the spenders",
        );
        l.fail_check(1, &proof(&[(1, [2; 32]), (2, [4; 32])]), 24)
            .expect_err("a network fee for an attempt whose transaction is not among the spenders");
        authorize(
            &mut l,
            1,
            3,
            1,
            "cancel",
            fbx_journal::InputsOrNonce::Nonce(7),
        )
        .expect("a cancel at the nonce");
        l.prepared(
            &withdrawal_prepared(1, 3, AttemptKind::Cancel, [5; 32], 7),
            Position::new(Generation::new(0), 34),
        )
        .expect("prepared cancel");
        let (_, releases) = l
            .fail_check(1, &proof(&[(1, [5; 32]), (2, [5; 32])]), 7)
            .expect("both attempts dead by our own cancel at their nonce");
        assert!(releases, "a proof that relates releases the hold");
        ambiguous(
            &l,
            &proof(&[(1, [5; 32]), (2, [4; 32])]),
            20,
            "the bump named as its own spender beside the cancel",
        );
    }

    #[test]
    fn a_dead_attempt_is_absent_from_a_failure_s_proof() {
        let mut l = resolution_fixture();
        resolve_fixture(&mut l, "not_paid", 1, 3).expect("not-paid resolution");
        l.fail_check(1, &proof(&[(1, [3; 32])]), 2)
            .expect_err("a proof naming an attempt its not-paid receipt killed");
        l.fail_check(1, &[], 0)
            .expect("a proof of the live attempts, none of which is dead");
    }

    #[test]
    fn a_failure_proof_out_of_attempt_order_is_refused() {
        let l = live_send_and_bump();
        l.fail_check(1, &proof(&[(2, [4; 32]), (1, [3; 32])]), 24)
            .expect_err("a proof that does not rise by attempt");
    }

    #[test]
    fn authorized_withdrawal_cannot_be_cancelled() {
        let mut l = authorization_fixture("USDT/ethereum", Asset::Usdt, 1);
        authorize(
            &mut l,
            1,
            1,
            1,
            "send",
            fbx_journal::InputsOrNonce::Nonce(1),
        )
        .expect("first");
        l.cancel_check(AccountId::new(0xa001), 1)
            .expect_err("authorized");
    }

    #[test]
    fn unenrolled_accounts_cannot_act() {
        let mut ledgers = pilot_ledgers();
        let unenrolled = AccountId::new(2);
        let enrolled = AccountId::new(0xa001);
        let minimum = ledgers.rail("USDT/ethereum").expect("rail").minimum;
        let credited_out = transfer(30_000, "bitcoin", BTC_ADDRESS, None, [1; 32]);
        let checks = [
            (
                "deposit_address",
                ledgers
                    .check_address(unenrolled, "BTC/bitcoin", BTC_ADDRESS)
                    .map(|_| ()),
            ),
            (
                "deposit_credited",
                ledgers.credit_gate(unenrolled, "BTC/bitcoin"),
            ),
            (
                "suspense_credited",
                ledgers.suspense_credit_gate(
                    unenrolled,
                    "BTC/bitcoin",
                    SuspenseReason::BelowMinimum,
                ),
            ),
            ("order_accepted", ledgers.order_accepted_check(unenrolled)),
            (
                "suspense_credited, credited out",
                ledgers.credit_out_gate(&credited_out, 1, unenrolled),
            ),
            (
                "withdrawal_requested",
                ledgers
                    .request_check(unenrolled, "USDT/ethereum", minimum, 0, 0, u128::MAX)
                    .map(|_| ()),
            ),
        ];
        for (kind, result) in checks {
            let error = result.expect_err(kind);
            assert!(error.to_string().contains("enrolled"), "{kind}: {error}");
            assert_eq!(error.reason(), Some(Reason::NotEnrolled), "{kind}: {error}");
        }
        enrol_a001(&mut ledgers);
        assert!(
            ledgers
                .check_address(enrolled, "BTC/bitcoin", BTC_ADDRESS)
                .expect("address")
                .is_none()
        );
        ledgers
            .credit_gate(enrolled, "BTC/bitcoin")
            .expect("credited");
        ledgers
            .suspense_credit_gate(enrolled, "BTC/bitcoin", SuspenseReason::BelowMinimum)
            .expect("suspense credited");
        ledgers
            .order_accepted_check(enrolled)
            .expect("order accepted");
        ledgers
            .credit_out_gate(&credited_out, 1, enrolled)
            .expect("credited out");
        ledgers
            .request_check(enrolled, "USDT/ethereum", minimum, 0, 0, u128::MAX)
            .expect("withdrawal requested");
        let error = ledgers
            .check_address(AccountId::new(0xa002), "BTC/bitcoin", BTC_ADDRESS)
            .expect_err("another unenrolled account");
        assert!(error.to_string().contains("enrolled"), "{error}");
        assert_eq!(error.reason(), Some(Reason::NotEnrolled), "{error}");
    }

    fn assert_refused(result: Result<(), WriterError>, needle: &str, what: &str) {
        let error = result.expect_err(what);
        assert!(error.to_string().contains(needle), "{what}: {error}");
    }

    fn funding_stop_blocks_only_addresses(ledgers: &mut Ledgers, account: AccountId) {
        let minimum = ledgers.rail("USDT/ethereum").expect("rail").minimum;
        apply_pilot(ledgers, &record_at(24)).expect("funding stop on");
        assert!(ledgers.flagged("USDT/ethereum", RailFlag::FundingStop));
        ledgers
            .credit_gate(account, "USDT/ethereum")
            .expect("funding stop leaves credits");
        ledgers
            .suspense_credit_gate(account, "USDT/ethereum", SuspenseReason::BelowMinimum)
            .expect("funding stop leaves suspense credits");
        ledgers
            .request_check(account, "USDT/ethereum", minimum, 0, 0, u128::MAX)
            .expect("funding stop leaves withdrawal requests");
        assert_refused(
            ledgers
                .check_address(account, "USDT/ethereum", USDT_ADDRESS)
                .map(|_| ()),
            "funding stop",
            "funding stop stops address display",
        );
        apply_pilot(ledgers, &record_at(25)).expect("funding stop off");
        assert!(!ledgers.flagged("USDT/ethereum", RailFlag::FundingStop));
        ledgers
            .check_address(account, "USDT/ethereum", USDT_ADDRESS)
            .expect("open rail takes an address");
    }

    fn pause_blocks_credits_addresses_and_prepares(ledgers: &mut Ledgers, account: AccountId) {
        let minimum = ledgers.rail("USDT/ethereum").expect("rail").minimum;
        apply_pilot(ledgers, &record_at(42)).expect("pause");
        assert!(ledgers.flagged("USDT/ethereum", RailFlag::Paused));
        assert_refused(
            ledgers.credit_gate(account, "USDT/ethereum"),
            "paused",
            "paused rail refuses credits",
        );
        assert_refused(
            ledgers.suspense_credit_gate(account, "USDT/ethereum", SuspenseReason::BelowMinimum),
            "paused",
            "paused rail refuses suspense credits",
        );
        assert_refused(
            ledgers.suspense_credit_gate(account, "USDT/ethereum", SuspenseReason::RailStopped),
            "paused",
            "paused rail refuses a rail_stopped entry",
        );
        assert_refused(
            ledgers
                .check_address(account, "USDT/ethereum", OTHER_USDT_ADDRESS)
                .map(|_| ()),
            "paused",
            "paused rail stops address display",
        );
        ledgers
            .request_check(account, "USDT/ethereum", minimum, 0, 0, u128::MAX)
            .expect("paused rail leaves withdrawal requests");
        ledgers
            .order_accepted_check(account)
            .expect("pause does not stop orders");
        insert_withdrawal(
            ledgers,
            1,
            "USDT/ethereum",
            Asset::Usdt,
            AttemptKind::Send,
            &[],
        );
        ledgers
            .withdrawals
            .get_mut(&1)
            .expect("withdrawal")
            .authorized
            .insert(
                2,
                Authorization {
                    kind: "cancel".to_owned(),
                    destination: String::new(),
                    amount: "0".to_owned(),
                    input: fbx_journal::InputsOrNonce::Nonce(1),
                    fence: 1,
                    position: Position::new(Generation::new(0), 0),
                },
            );
        assert_refused(
            ledgers.prepare_check(1, 2, AttemptKind::Send).map(|_| ()),
            "paused",
            "paused rail refuses a send",
        );
        ledgers
            .prepare_check(1, 2, AttemptKind::Cancel)
            .expect("paused rail takes a cancel");
    }

    fn pause_blocks_broadcasts_and_the_asset(ledgers: &mut Ledgers) {
        assert_refused(
            ledgers.broadcast_check(1, 1).map(|_| ()),
            "paused",
            "paused rail refuses a first broadcast",
        );
        insert_withdrawal(
            ledgers,
            2,
            "USDT/ethereum",
            Asset::Usdt,
            AttemptKind::Send,
            &[BroadcastResult::Broadcast],
        );
        ledgers
            .broadcast_check(2, 1)
            .expect("paused rail takes a rebroadcast");
        insert_withdrawal(
            ledgers,
            5,
            "USDT/ethereum",
            Asset::Usdt,
            AttemptKind::Send,
            &[BroadcastResult::Refused],
        );
        assert_refused(
            ledgers.broadcast_check(5, 1).map(|_| ()),
            "paused",
            "paused rail refuses a broadcast after only a refusal",
        );
        insert_withdrawal(
            ledgers,
            6,
            "USDT/ethereum",
            Asset::Usdt,
            AttemptKind::Send,
            &[BroadcastResult::Unknown],
        );
        assert_refused(
            ledgers.broadcast_check(6, 1).map(|_| ()),
            "paused",
            "paused rail refuses a broadcast after only an unknown result",
        );
        insert_withdrawal(
            ledgers,
            3,
            "USDT/ethereum",
            Asset::Usdt,
            AttemptKind::Cancel,
            &[],
        );
        ledgers
            .broadcast_check(3, 1)
            .expect("paused rail takes a cancel's broadcast");
        let at = Position::new(Generation::new(0), 0);
        ledgers.reconciled(Asset::Usdt, at, -1, at);
        assert_refused(
            ledgers.prepare_check(1, 2, AttemptKind::Send).map(|_| ()),
            "paused",
            "paused asset's rail refuses a send",
        );
        ledgers
            .prepare_check(1, 2, AttemptKind::Cancel)
            .expect("mainnet cancel despite the paused asset");
    }

    fn closing_blocks_orders_credits_and_addresses(ledgers: &mut Ledgers, account: AccountId) {
        apply_pilot(ledgers, &record_at(63)).expect("closing");
        assert!(ledgers.flagged("BTC/bitcoin", RailFlag::Closing));
        assert_refused(
            ledgers.order_accepted_check(account),
            "closing",
            "closing rail refuses orders",
        );
        assert_refused(
            ledgers.credit_gate(account, "BTC/bitcoin"),
            "closing",
            "closing rail refuses credits",
        );
        assert_refused(
            ledgers
                .check_address(account, "BTC/bitcoin", BTC_ADDRESS)
                .map(|_| ()),
            "closing",
            "closing rail stops address display",
        );
        ledgers
            .suspense_credit_gate(account, "BTC/bitcoin", SuspenseReason::BelowMinimum)
            .expect("closing rail takes other suspense");
        assert_refused(
            ledgers.suspense_credit_gate(account, "BTC/bitcoin", SuspenseReason::RailStopped),
            "rail_stopped",
            "closing rail refuses a rail_stopped entry",
        );
        ledgers
            .credit_gate(account, "ETH/ethereum")
            .expect("another rail's credits");
        ledgers
            .request_check(account, "BTC/bitcoin", 10_000, 1, 0, u128::MAX)
            .expect("closing rail leaves withdrawal requests");
        insert_withdrawal(
            ledgers,
            4,
            "BTC/bitcoin",
            Asset::Btc,
            AttemptKind::Send,
            &[],
        );
        ledgers
            .withdrawals
            .get_mut(&4)
            .expect("withdrawal")
            .authorized
            .insert(
                2,
                Authorization {
                    kind: "send".to_owned(),
                    destination: String::new(),
                    amount: "1".to_owned(),
                    input: fbx_journal::InputsOrNonce::Outpoints(vec![]),
                    fence: 1,
                    position: Position::new(Generation::new(0), 0),
                },
            );
        ledgers
            .prepare_check(4, 2, AttemptKind::Send)
            .expect("closing rail leaves preparations");
    }

    #[test]
    fn rail_flags_block_only_their_specified_operations() {
        let mut ledgers = pilot_ledgers();
        let account = AccountId::new(0xa001);
        enrol_a001(&mut ledgers);
        funding_stop_blocks_only_addresses(&mut ledgers, account);
        pause_blocks_credits_addresses_and_prepares(&mut ledgers, account);
        pause_blocks_broadcasts_and_the_asset(&mut ledgers);
        closing_blocks_orders_credits_and_addresses(&mut ledgers, account);
    }

    #[tokio::test]
    async fn resume_clears_only_pause() {
        let mut ledgers = pilot_ledgers();
        apply_pilot(&mut ledgers, &record_at(24)).expect("funding stop");
        apply_pilot(&mut ledgers, &record_at(42)).expect("pause");
        apply_pilot(&mut ledgers, &record_at(48)).expect("resume");
        assert!(!ledgers.flagged("USDT/ethereum", RailFlag::Paused));
        assert!(ledgers.flagged("USDT/ethereum", RailFlag::FundingStop));
        let error =
            apply_pilot(&mut ledgers, &record_at(48)).expect_err("resume of a rail not paused");
        assert!(error.to_string().contains("not paused"), "{error}");
        apply_pilot(&mut ledgers, &record_at(63)).expect("closing");
        let error = apply_pilot(&mut ledgers, &record_at(65))
            .expect_err("resume of a closing rail that is not paused");
        assert!(error.to_string().contains("not paused"), "{error}");
        assert!(ledgers.flagged("BTC/bitcoin", RailFlag::Closing));
        apply_pilot(&mut ledgers, &record_at(64)).expect("pause");
        apply_pilot(&mut ledgers, &record_at(65)).expect("resume");
        assert!(!ledgers.flagged("BTC/bitcoin", RailFlag::Paused));
        assert!(ledgers.flagged("BTC/bitcoin", RailFlag::Closing));
        let error =
            apply_pilot(&mut ledgers, &record_at(63)).expect_err("closing a rail already closing");
        assert!(error.to_string().contains("already"), "{error}");
        let error = apply_pilot(&mut ledgers, &record_at(24))
            .expect_err("funding stop that changes nothing");
        assert!(error.to_string().contains("does not change"), "{error}");
        apply_pilot(&mut ledgers, &record_at(25)).expect("funding stop off");
        assert!(!ledgers.flagged("USDT/ethereum", RailFlag::FundingStop));
        let error = apply_pilot(&mut ledgers, &record_at(25))
            .expect_err("funding stop off that changes nothing");
        assert!(error.to_string().contains("does not change"), "{error}");
        let (chain, mut book) = replay_flag_journal().await;
        let account = AccountId::new(0xa001);
        let at = record_at(65).time;
        let mut tx = crate::book::Tx::new(chain, at);
        let error = book
            .address(&mut tx, account, "BTC/bitcoin", BTC_ADDRESS)
            .expect_err("closing survives resume");
        assert!(error.to_string().contains("closing"), "{error}");
        assert!(tx.records.is_empty(), "no record for a refused address");
        let unsigned = book
            .address(&mut tx, account, "USDT/ethereum", USDT_ADDRESS)
            .expect_err("a pilot-rules seat address is written only signed");
        assert!(
            unsigned
                .to_string()
                .contains("a pilot-rules deposit address carries both operators' signatures"),
            "resume cleared the pause and funding stop is off, so only the missing signatures refuse: {unsigned}"
        );
    }

    async fn replay_flag_journal() -> (fbx_journal::Chain, crate::book::Book) {
        let records = pilot_records();
        let Body::Launch {
            custody: Some(terms),
            ..
        } = &records[0].body
        else {
            panic!("launch")
        };
        let (mut chain, launch) = fbx_journal::Chain::launch_format_2(
            records[0].position.generation(),
            records[0].time,
            2,
            terms.clone(),
        )
        .expect("chain");
        assert_eq!(launch, records[0]);
        let listed = chain
            .append(records[0].time, None, Body::BookListed)
            .expect("listed");
        assert_eq!(listed, records[1]);
        let mut journal = vec![launch, listed];
        for index in [2, 3, 24, 25, 42, 48] {
            let record = &records[index];
            journal.push(
                chain
                    .append(record.time, record.account, record.body.clone())
                    .expect("record"),
            );
        }
        let (recovered, recovery) = fbx_journal::Chain::recover(
            records[58].position.generation(),
            chain.head(),
            fbx_journal::RecordFormat::Two,
            Vec::new(),
            records[58].time,
            None,
        )
        .expect("recovery");
        journal.push(recovery);
        chain = recovered;
        for index in [60, 61, 62, 63, 64, 65] {
            let record = &records[index];
            journal.push(
                chain
                    .append(record.time, record.account, record.body.clone())
                    .expect("record"),
            );
        }
        crate::replay::replay(&journal, &mut Free)
            .await
            .expect("flag journal replays")
    }

    #[tokio::test]
    async fn reconciliation_and_recovery_pause_the_affected_rails() {
        let mut ledgers = pilot_ledgers();
        let at = Position::new(Generation::new(0), 0);
        ledgers.reconciled(Asset::Eth, at, -1, at);
        assert!(ledgers.flagged("ETH/ethereum", RailFlag::Paused));
        assert!(ledgers.flagged("USDT/ethereum", RailFlag::Paused));
        assert!(!ledgers.flagged("BTC/bitcoin", RailFlag::Paused));
        assert!(ledgers.paused(Asset::Eth));
        ledgers.reconciled(Asset::Eth, at, 1, at);
        assert!(ledgers.flagged("ETH/ethereum", RailFlag::Paused));
        assert!(ledgers.flagged("USDT/ethereum", RailFlag::Paused));
        assert!(!ledgers.paused(Asset::Eth));
        ledgers.reconciled(Asset::Btc, at, -1, at);
        assert!(ledgers.flagged("BTC/bitcoin", RailFlag::Paused));
        assert!(!ledgers.flagged("ETH/ethereum", RailFlag::FundingStop));
        ledgers.inventory_recovery(record_at(58).time, Generation::new(7));
        for rail in ["BTC/bitcoin", "ETH/ethereum", "USDT/ethereum"] {
            assert!(ledgers.flagged(rail, RailFlag::Paused), "{rail}");
        }
        let records = pilot_records();
        let Body::Launch {
            custody: Some(terms),
            ..
        } = &records[0].body
        else {
            panic!("launch")
        };
        let (mut chain, launch) = fbx_journal::Chain::launch_format_2(
            records[0].position.generation(),
            records[0].time,
            2,
            terms.clone(),
        )
        .expect("chain");
        let listed = chain
            .append(records[0].time, None, Body::BookListed)
            .expect("listed");
        let mut journal = vec![launch, listed];
        for index in [2, 3] {
            let record = &records[index];
            journal.push(
                chain
                    .append(record.time, record.account, record.body.clone())
                    .expect("record"),
            );
        }
        let (_, recovery) = fbx_journal::Chain::recover(
            records[58].position.generation(),
            chain.head(),
            fbx_journal::RecordFormat::Two,
            Vec::new(),
            records[58].time,
            None,
        )
        .expect("recovery");
        journal.push(recovery);
        let (chain, mut book) = crate::replay::replay(&journal, &mut Free)
            .await
            .expect("recovery journal replays");
        let account = AccountId::new(0xa001);
        let mut tx = crate::book::Tx::new(chain, records[58].time);
        for (rail, address) in [
            ("BTC/bitcoin", BTC_ADDRESS),
            ("USDT/ethereum", USDT_ADDRESS),
        ] {
            let error = book
                .address(&mut tx, account, rail, address)
                .expect_err("recovery pauses the rail");
            assert!(error.to_string().contains("paused"), "{rail}: {error}");
        }
    }

    fn deposit_fixture() -> (Ledgers, AccountId) {
        let mut ledgers = pilot_ledgers();
        let account = AccountId::new(0xa001);
        enrol_a001(&mut ledgers);
        for index in [7, 8, 9, 10, 11, 12] {
            apply_pilot(&mut ledgers, &record_at(index)).expect("inventory");
        }
        for (index, rail, address) in [
            (14, "BTC/bitcoin", BTC_ADDRESS),
            (15, "USDT/ethereum", USDT_ADDRESS),
        ] {
            let record = record_at(index);
            ledgers.bind(account, rail, address, record.position);
        }
        (ledgers, account)
    }

    fn origin(addresses: &[Option<&str>]) -> Vec<Option<String>> {
        addresses
            .iter()
            .map(|address| address.map(str::to_owned))
            .collect()
    }

    fn transfer(
        amount: u128,
        network: &str,
        to: &str,
        token: Option<&str>,
        txid: [u8; 32],
    ) -> Identity {
        Identity {
            amount: amount.into(),
            k: 0,
            network: network.to_owned(),
            to: to.to_owned(),
            token: token.map(str::to_owned),
            txid,
        }
    }

    fn vector_deposit(record: &Record) -> (Identity, Block) {
        let Body::Custody(CustodyEvent::Pilot(pilot)) = &record.body else {
            panic!("pilot deposit")
        };
        let fbx_journal::PilotEvent::Deposit { base, .. } = pilot.as_ref() else {
            panic!("deposit")
        };
        match base.as_ref() {
            CustodyEvent::DepositCredited {
                block, identity, ..
            }
            | CustodyEvent::DepositSuspense {
                block, identity, ..
            } => (identity.clone(), *block),
            _ => panic!("deposit"),
        }
    }

    fn classified(
        ledgers: &Ledgers,
        rail: &str,
        identity: &Identity,
        block: Block,
        addresses: &[Option<&str>],
        time: UtcMicros,
    ) -> NewDisposition {
        let origin = origin(addresses);
        match ledgers
            .classify(rail, identity, block, Some(&origin), time)
            .expect("classified")
        {
            Classified::New(plan) => plan,
            Classified::Repeat(_) => panic!("a fresh transfer"),
        }
    }

    #[test]
    fn unknown_origin_precedes_limit_and_rail_stop() {
        let (mut ledgers, _) = deposit_fixture();
        ledgers.net_by(Asset::Usdt, 45_000_000).expect("net room");
        apply_pilot(&mut ledgers, &record_at(42)).expect("pause");
        let paused = record_at(42).time;

        let (over, block) = vector_deposit(&record_at(20));
        let plan = classified(
            &ledgers,
            "USDT/ethereum",
            &over,
            block,
            &[Some(USDT_STRANGER)],
            paused,
        );
        assert_eq!(
            plan.kind,
            Kind::Suspense(SuspenseReason::UnknownOrigin, Asset::Usdt)
        );
        assert_eq!(plan.inventory_origin, Some(false));
        assert!(ledgers.over_net(Asset::Usdt, units(&over)));
        assert!(ledgers.flagged("USDT/ethereum", RailFlag::Paused));

        let small = transfer(
            1_000_000,
            "ethereum",
            USDT_ADDRESS,
            Some(TETHER),
            [0x11; 32],
        );
        let plan = classified(
            &ledgers,
            "USDT/ethereum",
            &small,
            block,
            &[Some(USDT_STRANGER)],
            paused,
        );
        assert_eq!(
            plan.kind,
            Kind::Suspense(SuspenseReason::UnknownOrigin, Asset::Usdt)
        );

        let below = transfer(999_999, "ethereum", USDT_ADDRESS, Some(TETHER), [0x12; 32]);
        let plan = classified(
            &ledgers,
            "USDT/ethereum",
            &below,
            block,
            &[Some(USDT_STRANGER)],
            paused,
        );
        assert_eq!(
            plan.kind,
            Kind::Suspense(SuspenseReason::BelowMinimum, Asset::Usdt)
        );

        ledgers.net_by(Asset::Btc, 45_000).expect("btc net room");
        let (bitcoin, bitcoin_block) = vector_deposit(&record_at(16));
        let plan = classified(
            &ledgers,
            "BTC/bitcoin",
            &bitcoin,
            bitcoin_block,
            &[None, Some(BTC_WALLET)],
            paused,
        );
        assert_eq!(
            plan.kind,
            Kind::Suspense(SuspenseReason::UnknownOrigin, Asset::Btc)
        );
        assert_eq!(plan.inventory_origin, Some(false));

        let ethereum = classified(
            &ledgers,
            "USDT/ethereum",
            &small,
            block,
            &[Some(USDT_WALLET)],
            paused,
        );
        assert_eq!(
            ethereum.kind,
            Kind::Suspense(SuspenseReason::RailStopped, Asset::Usdt)
        );
        assert_eq!(ethereum.inventory_origin, Some(true));

        for bad in [
            origin(&[None]),
            origin(&[Some(USDT_WALLET), Some(USDT_STRANGER)]),
        ] {
            let error = ledgers
                .classify("USDT/ethereum", &small, block, Some(&bad), paused)
                .expect_err("an Ethereum deposit's origin is one address");
            assert!(error.to_string().contains("Transfer log's from"), "{error}");
        }
        let error = ledgers
            .classify("USDT/ethereum", &small, block, None, paused)
            .expect_err("a mainnet deposit carries an origin");
        assert!(error.to_string().contains("origin"), "{error}");
    }

    #[test]
    fn rail_stopped_requires_an_inventory_origin() {
        let (mut ledgers, _) = deposit_fixture();
        let block = Block {
            hash: [0x21; 32],
            height: 26_403_750,
        };
        let deposit = transfer(
            1_000_000,
            "ethereum",
            USDT_ADDRESS,
            Some(TETHER),
            [0x22; 32],
        );
        let plan = classified(
            &ledgers,
            "USDT/ethereum",
            &deposit,
            block,
            &[Some(USDT_WALLET)],
            record_at(20).time,
        );
        assert_eq!(
            plan.kind,
            Kind::Credited(AccountId::new(0xa001), Asset::Usdt)
        );
        assert_eq!(plan.inventory_origin, Some(true));

        apply_pilot(&mut ledgers, &record_at(42)).expect("pause");
        let paused = record_at(42).time;
        let stopped = classified(
            &ledgers,
            "USDT/ethereum",
            &deposit,
            block,
            &[Some(USDT_WALLET)],
            paused,
        );
        assert_eq!(
            stopped.kind,
            Kind::Suspense(SuspenseReason::RailStopped, Asset::Usdt)
        );
        assert_eq!(stopped.inventory_origin, Some(true));

        let stranger = classified(
            &ledgers,
            "USDT/ethereum",
            &deposit,
            block,
            &[Some(USDT_STRANGER)],
            paused,
        );
        assert_eq!(
            stranger.kind,
            Kind::Suspense(SuspenseReason::UnknownOrigin, Asset::Usdt)
        );
        assert_eq!(stranger.inventory_origin, Some(false));

        ledgers.net_by(Asset::Usdt, 45_000_000).expect("net room");
        let big = transfer(
            10_000_000,
            "ethereum",
            USDT_ADDRESS,
            Some(TETHER),
            [0x23; 32],
        );
        let over = classified(
            &ledgers,
            "USDT/ethereum",
            &big,
            block,
            &[Some(USDT_WALLET)],
            paused,
        );
        assert_eq!(
            over.kind,
            Kind::Suspense(SuspenseReason::OverLimit, Asset::Usdt)
        );
        assert_eq!(over.inventory_origin, Some(true));

        apply_pilot(&mut ledgers, &record_at(48)).expect("resume");
        let resumed = classified(
            &ledgers,
            "USDT/ethereum",
            &deposit,
            block,
            &[Some(USDT_WALLET)],
            record_at(48).time,
        );
        assert_eq!(
            resumed.kind,
            Kind::Credited(AccountId::new(0xa001), Asset::Usdt)
        );

        closing_rail_suspends_inventory_only(&mut ledgers, &deposit, block);
    }

    fn closing_rail_suspends_inventory_only(
        ledgers: &mut Ledgers,
        deposit: &Identity,
        block: Block,
    ) {
        ledgers.set_flag("USDT/ethereum", RailFlag::Closing, true);
        let at = record_at(48).time;
        let closing = classified(
            ledgers,
            "USDT/ethereum",
            deposit,
            block,
            &[Some(USDT_WALLET)],
            at,
        );
        assert_eq!(
            closing.kind,
            Kind::Suspense(SuspenseReason::RailStopped, Asset::Usdt)
        );
        let closing_stranger = classified(
            ledgers,
            "USDT/ethereum",
            deposit,
            block,
            &[Some(USDT_STRANGER)],
            at,
        );
        assert_eq!(
            closing_stranger.kind,
            Kind::Suspense(SuspenseReason::UnknownOrigin, Asset::Usdt)
        );
    }

    #[test]
    fn suspense_credit_uses_the_original_inventory_verdict() {
        let (mut ledgers, _) = deposit_fixture();
        let block = Block {
            hash: [0x31; 32],
            height: 26_403_760,
        };
        historical_verdict_survives_removal(&mut ledgers, block);
        later_activation_does_not_make_a_stranger_inventory(&mut ledgers, block);
        only_over_limit_and_rail_stopped_are_credited_out(&mut ledgers, block);
    }

    fn historical_verdict_survives_removal(ledgers: &mut Ledgers, block: Block) {
        ledgers.net_by(Asset::Usdt, 45_000_000).expect("net room");
        let over = transfer(
            10_000_000,
            "ethereum",
            USDT_ADDRESS,
            Some(TETHER),
            [0x32; 32],
        );
        let plan = classified(
            ledgers,
            "USDT/ethereum",
            &over,
            block,
            &[Some(USDT_WALLET)],
            record_at(22).time,
        );
        assert_eq!(
            plan.kind,
            Kind::Suspense(SuspenseReason::OverLimit, Asset::Usdt)
        );
        assert_eq!(plan.inventory_origin, Some(true));
        book_disposition(ledgers, &over, plan.clone(), block, 22);

        apply_pilot(ledgers, &record_at(42)).expect("pause");
        let stopped = transfer(
            1_000_000,
            "ethereum",
            USDT_ADDRESS,
            Some(TETHER),
            [0x33; 32],
        );
        let stopped_plan = classified(
            ledgers,
            "USDT/ethereum",
            &stopped,
            block,
            &[Some(USDT_WALLET)],
            record_at(46).time,
        );
        assert_eq!(
            stopped_plan.kind,
            Kind::Suspense(SuspenseReason::RailStopped, Asset::Usdt)
        );
        assert_eq!(stopped_plan.inventory_origin, Some(true));
        book_disposition(ledgers, &stopped, stopped_plan.clone(), block, 46);

        apply_pilot(ledgers, &record_at(48)).expect("resume");
        ledgers.net_by(Asset::Usdt, -10_000_000).expect("net room");
        ledgers
            .remove_inventory_wallet("USDT/ethereum", USDT_WALLET)
            .expect("removed");
        assert!(!ledgers.active_wallet("USDT/ethereum", USDT_WALLET, record_at(48).time));
        ledgers
            .credit_out_check(&over, plan.occurrence, AccountId::new(0xa001), 0)
            .expect("the verdict at disposition survives the wallet's removal");
        ledgers
            .credit_out_check(&stopped, stopped_plan.occurrence, AccountId::new(0xa001), 0)
            .expect("the verdict survives the pause that ended");
    }

    fn later_activation_does_not_make_a_stranger_inventory(ledgers: &mut Ledgers, block: Block) {
        let stranger = transfer(
            10_000_000,
            "ethereum",
            USDT_ADDRESS,
            Some(TETHER),
            [0x34; 32],
        );
        let new = NewDisposition {
            kind: Kind::Suspense(SuspenseReason::OverLimit, Asset::Usdt),
            occurrence: 1,
            origin: Some(origin(&[Some(USDT_STRANGER)])),
            inventory_origin: Some(false),
        };
        book_disposition(ledgers, &stranger, new, block, 22);
        let added = "2026-11-22T04:00:00.000000Z";
        ledgers
            .add_inventory_wallet(
                "USDT/ethereum",
                USDT_STRANGER,
                added,
                WALLET_PROOF,
                record_at(57).time,
            )
            .expect("added");
        let active = UtcMicros::parse(added).expect("active");
        ledgers.inventory_tick(active);
        assert!(ledgers.active_wallet("USDT/ethereum", USDT_STRANGER, active));
        let error = ledgers
            .credit_out_check(&stranger, 1, AccountId::new(0xa001), 0)
            .expect_err("a stranger's entry stays a stranger's");
        assert!(
            error.to_string().contains("active owner inventory"),
            "{error}"
        );
    }

    fn only_over_limit_and_rail_stopped_are_credited_out(ledgers: &mut Ledgers, block: Block) {
        let unknown = transfer(
            5_000_000,
            "ethereum",
            USDT_ADDRESS,
            Some(TETHER),
            [0x35; 32],
        );
        let new = NewDisposition {
            kind: Kind::Suspense(SuspenseReason::UnknownOrigin, Asset::Usdt),
            occurrence: 1,
            origin: Some(origin(&[Some(USDT_WALLET)])),
            inventory_origin: Some(true),
        };
        book_disposition(ledgers, &unknown, new, block, 18);
        let error = ledgers
            .credit_out_check(&unknown, 1, AccountId::new(0xa001), 0)
            .expect_err("unknown origin is never credited");
        assert!(error.to_string().contains("never credited"), "{error}");

        for (amount, txid, reason, asset) in [
            (
                999_999,
                [0x36; 32],
                SuspenseReason::BelowMinimum,
                Asset::Usdt,
            ),
            (
                1_000_000,
                [0x37; 32],
                SuspenseReason::UnassignedAddress,
                Asset::Usdt,
            ),
            (
                1_000_000,
                [0x38; 32],
                SuspenseReason::WrongAsset,
                Asset::Btc,
            ),
        ] {
            let identity = transfer(amount, "ethereum", USDT_ADDRESS, Some(TETHER), txid);
            let new = NewDisposition {
                kind: Kind::Suspense(reason, asset),
                occurrence: 1,
                origin: Some(origin(&[Some(USDT_WALLET)])),
                inventory_origin: Some(true),
            };
            book_disposition(ledgers, &identity, new, block, 18);
            let error = ledgers
                .credit_out_check(&identity, 1, AccountId::new(0xa001), 0)
                .expect_err("only over_limit and rail_stopped are credited out");
            let needle = if reason == SuspenseReason::WrongAsset {
                "wrong_asset"
            } else {
                "active owner inventory"
            };
            assert!(error.to_string().contains(needle), "{reason:?}: {error}");
        }
    }

    fn book_disposition(
        ledgers: &mut Ledgers,
        identity: &Identity,
        new: NewDisposition,
        block: Block,
        at: usize,
    ) {
        ledgers
            .dispose(
                "USDT/ethereum",
                identity.clone(),
                new,
                block,
                record_at(at).position,
                utc_day(record_at(at).time),
            )
            .expect("booked");
    }

    #[test]
    fn our_prepared_change_is_not_a_deposit() {
        let (mut ledgers, _) = deposit_fixture();
        let prepared = record_at(29);
        let Body::Custody(event) = &prepared.body else {
            panic!("custody")
        };
        let CustodyEvent::Pilot(pilot) = event else {
            panic!("pilot")
        };
        let fbx_journal::PilotEvent::Prepared { base, .. } = pilot.as_ref() else {
            panic!("prepared")
        };
        let CustodyEvent::WithdrawalPrepared { id, txid, .. } = base.as_ref() else {
            panic!("withdrawal_prepared")
        };
        let txid = *txid;
        insert_withdrawal(
            &mut ledgers,
            *id,
            "BTC/bitcoin",
            Asset::Btc,
            AttemptKind::Send,
            &[],
        );
        ledgers
            .prepared(event, prepared.position)
            .expect("prepared");

        let block = Block {
            hash: [0x41; 32],
            height: 870_010,
        };
        let (credited, _) = vector_deposit(&record_at(16));
        let change = Identity { txid, ..credited };
        let error = ledgers
            .classify(
                "BTC/bitcoin",
                &change,
                block,
                Some(&origin(&[Some(BTC_WALLET)])),
                record_at(16).time,
            )
            .expect_err("our own change is not a deposit");
        assert!(error.to_string().contains("our own change"), "{error}");

        let suspense = transfer(5_000_000, "ethereum", USDT_ADDRESS, Some(TETHER), txid);
        let error = ledgers
            .classify(
                "USDT/ethereum",
                &suspense,
                block,
                Some(&origin(&[Some(USDT_STRANGER)])),
                record_at(18).time,
            )
            .expect_err("our own change is no suspense entry");
        assert!(error.to_string().contains("our own change"), "{error}");

        let house = transfer(10_000, "bitcoin", BTC_HOUSE, None, txid);
        let error = ledgers
            .classify("BTC/bitcoin", &house, block, None, record_at(16).time)
            .expect_err("our own change is no house funding");
        assert!(error.to_string().contains("our own change"), "{error}");

        let other = transfer(10_000, "bitcoin", BTC_ADDRESS, None, [0x99; 32]);
        let plan = classified(
            &ledgers,
            "BTC/bitcoin",
            &other,
            block,
            &[Some(BTC_WALLET)],
            record_at(16).time,
        );
        assert_eq!(
            plan.kind,
            Kind::Credited(AccountId::new(0xa001), Asset::Btc)
        );

        let error = ledgers
            .classify(
                "BTC/bitcoin",
                &change,
                block,
                Some(&origin(&[Some(BTC_WALLET)])),
                record_at(16).time,
            )
            .expect_err("still our own change");
        assert!(error.to_string().contains("our own change"), "{error}");
    }

    #[test]
    fn the_vectors_deposits_and_suspense_entries_replay() {
        let (mut ledgers, _) = deposit_fixture();
        for index in [16, 18, 20, 22] {
            let record = record_at(index);
            let Body::Custody(CustodyEvent::Pilot(pilot)) = &record.body else {
                panic!("record {index} is a pilot record")
            };
            let fbx_journal::PilotEvent::Deposit { base, origin } = pilot.as_ref() else {
                panic!("record {index} is a deposit")
            };
            let (rail, identity, block) = match base.as_ref() {
                CustodyEvent::DepositCredited {
                    rail,
                    block,
                    identity,
                    ..
                }
                | CustodyEvent::DepositSuspense {
                    rail,
                    block,
                    identity,
                    ..
                } => (rail.as_str(), identity, *block),
                _ => panic!("record {index} is a deposit"),
            };
            let Classified::New(new) = ledgers
                .classify(rail, identity, block, Some(origin.as_slice()), record.time)
                .expect("the vector's deposit classifies")
            else {
                panic!("record {index} is a fresh transfer")
            };
            let (kind, occurrence) = match base.as_ref() {
                CustodyEvent::DepositCredited { occurrence, .. } => (
                    Kind::Credited(AccountId::new(0xa001), rail_asset(rail).expect("asset")),
                    *occurrence,
                ),
                CustodyEvent::DepositSuspense {
                    asset,
                    occurrence,
                    reason,
                    ..
                } => (Kind::Suspense(*reason, *asset), *occurrence),
                _ => panic!("record {index} is a deposit"),
            };
            assert_eq!(new.kind, kind, "record {index}");
            assert_eq!(new.occurrence, occurrence, "record {index}");
            assert_eq!(
                new.origin.as_deref(),
                Some(origin.as_slice()),
                "record {index}"
            );
            assert_eq!(new.inventory_origin, Some(index != 18), "record {index}");
            ledgers
                .dispose(
                    rail,
                    identity.clone(),
                    new,
                    block,
                    record.position,
                    utc_day(record.time),
                )
                .expect("record {index} books");
        }
    }

    fn terms() -> Custody {
        Custody::new(
            Vec::<Rail>::new(),
            [
                OperatorKey::from_bytes([1; 32]),
                OperatorKey::from_bytes([3; 32]),
            ],
        )
        .expect("terms")
    }

    fn started() -> (Engine, Ledgers) {
        let mut engine = Engine::new(EngineConfig::spec1());
        engine
            .open_account(AccountId::new(7), fbx_core::Seq::new(1))
            .expect("open");
        engine.faucet(AccountId::new(7), 0).expect("faucet");
        let ledgers = Ledgers::start(terms(), &engine).expect("start");
        (engine, ledgers)
    }

    #[test]
    fn the_baseline_is_format_1_money_so_the_upgrade_conserves() {
        let (engine, ledgers) = started();
        ledgers
            .conserved(engine.fee_account())
            .expect("format 1's faucet money is the baseline");
    }

    #[test]
    fn a_satoshi_more_or_less_than_b_plus_j_is_not_conserved() {
        let (engine, mut ledgers) = started();
        for by in [1, -1] {
            let mut off = ledgers.clone();
            off.moved(Asset::Btc, by).expect("in range");
            off.conserved(engine.fee_account())
                .expect_err("one satoshi off");
        }
        let credit = [Credit {
            asset: Asset::Btc,
            amount: BTC_FAUCET_SATS,
        }];
        ledgers.draw(&credit).expect("in range");
        ledgers
            .conserved(engine.fee_account())
            .expect_err("a house drawn without a user credited");
        ledgers
            .moved(Asset::Btc, i128::from(BTC_FAUCET_SATS))
            .expect("in range");
        ledgers
            .conserved(engine.fee_account())
            .expect("the house's draw is the user's credit");
    }

    #[test]
    fn a_holding_beyond_2_64_stops_format_2_from_starting() {
        let (engine, _) = started();
        for reserved in [false, true] {
            let mut state = engine.state();
            let funds = &mut state
                .accounts
                .get_mut(&AccountId::new(7))
                .expect("the account")
                .funds;
            let beyond = (1 << 125) + 1;
            if reserved {
                funds.usdt_reserved = beyond;
            } else {
                funds.usdt_available = beyond;
            }
            let big = Engine::from_state(EngineConfig::spec1(), state);
            let refused =
                Ledgers::start(terms(), &big).expect_err("a holding format 2 cannot write");
            assert!(refused.is_refused(), "reserved {reserved}: {refused:?}");
        }
    }

    #[test]
    fn a_usdt_holding_whose_parts_fit_but_whose_sum_does_not_stops_format_2_from_starting() {
        let (engine, _) = started();
        let mut state = engine.state();
        let funds = &mut state
            .accounts
            .get_mut(&AccountId::new(7))
            .expect("the account")
            .funds;
        funds.usdt_available = 1 << 125;
        funds.usdt_reserved = 1;
        let big = Engine::from_state(EngineConfig::spec1(), state);
        let refused =
            Ledgers::start(terms(), &big).expect_err("available plus reserved past 2^125");
        assert!(refused.is_refused(), "{refused:?}");
    }

    #[test]
    fn a_baseline_past_2_125_stops_format_2_from_starting_so_its_gross_flow_starts_within_the_cap()
    {
        let (engine, _) = started();
        let mut state = engine.state();
        state
            .accounts
            .get_mut(&AccountId::new(7))
            .expect("the account")
            .funds
            .usdt_available = 1 << 125;
        let at = Engine::from_state(EngineConfig::spec1(), state.clone());
        Ledgers::start(terms(), &at).expect("a baseline of exactly 2^125");
        state
            .accounts
            .get_mut(&AccountId::new(7))
            .expect("the account")
            .funds
            .usdt_available = (1 << 125) + 1;
        let big = Engine::from_state(EngineConfig::spec1(), state);
        let refused = Ledgers::start(terms(), &big).expect_err("a baseline past 2^125");
        assert!(refused.is_refused(), "{refused:?}");
        let (engine, _) = started();
        let mut state = engine.state();
        state
            .accounts
            .get_mut(&AccountId::new(7))
            .expect("the account")
            .funds
            .usdt_available = 1 << 124;
        state.fee_account = (1 << 124) + 1;
        let summed = Engine::from_state(EngineConfig::spec1(), state);
        let refused = Ledgers::start(terms(), &summed)
            .expect_err("an account and the fees past 2^125 together");
        assert!(refused.is_refused(), "{refused:?}");
    }

    #[test]
    fn a_deposit_above_its_ceiling_or_past_the_gross_flow_cap_is_quarantined() {
        let (_, mut ledgers) = started();
        let ceiling = 2_100_000_000_000_000;
        assert_eq!(ledgers.quarantine(Asset::Btc, Some(ceiling)), None);
        assert_eq!(
            ledgers.quarantine(Asset::Btc, Some(ceiling + 1)),
            Some(fbx_journal::QuarantineReason::OverCeiling)
        );
        assert_eq!(
            ledgers.quarantine(Asset::Btc, None),
            Some(fbx_journal::QuarantineReason::OverCeiling)
        );
        ledgers.flow.insert(Asset::Btc, ADMIT - 10);
        assert_eq!(ledgers.quarantine(Asset::Btc, Some(10)), None);
        assert_eq!(
            ledgers.quarantine(Asset::Btc, Some(11)),
            Some(fbx_journal::QuarantineReason::OverFlow)
        );
        assert!(ledgers.admit(Asset::Btc, 11).is_err(), "a loss of 11 too");
    }

    #[test]
    fn a_withdrawal_request_that_would_take_the_gross_flow_past_2_125_is_refused() {
        let mut engine = Engine::new(EngineConfig::spec1());
        let account = AccountId::new(7);
        engine
            .open_account(account, fbx_core::Seq::new(1))
            .expect("open");
        let rail = "BTC/bitcoin-regtest";
        let terms = Custody::new(
            vec![Rail {
                id: rail.to_owned(),
                minimum: 10_000,
                token: None,
            }],
            [
                OperatorKey::from_bytes([1; 32]),
                OperatorKey::from_bytes([3; 32]),
            ],
        )
        .expect("terms");
        let mut ledgers = Ledgers::start(terms, &engine).expect("start");
        ledgers.flow.insert(Asset::Btc, ADMIT - 10_000);
        ledgers
            .request_check(account, rail, 10_000, 1, 0, 20_000)
            .expect("a completion would take G exactly to 2^125");
        let refused = ledgers
            .request_check(account, rail, 10_001, 1, 0, 20_000)
            .expect_err("a completion would take G past 2^125");
        assert!(refused.is_refused(), "{refused:?}");
    }

    /// An account with a BTC rail whose gross flow is one minimum request short of the bound.
    fn near_the_bound() -> (AccountId, &'static str, Ledgers) {
        let mut engine = Engine::new(EngineConfig::spec1());
        let account = AccountId::new(7);
        engine
            .open_account(account, fbx_core::Seq::new(1))
            .expect("open");
        let rail = "BTC/bitcoin-regtest";
        let terms = Custody::new(
            vec![Rail {
                id: rail.to_owned(),
                minimum: 10_000,
                token: None,
            }],
            [
                OperatorKey::from_bytes([1; 32]),
                OperatorKey::from_bytes([3; 32]),
            ],
        )
        .expect("terms");
        let mut ledgers = Ledgers::start(terms, &engine).expect("start");
        ledgers.flow.insert(Asset::Btc, ADMIT - 10_000);
        (account, rail, ledgers)
    }

    #[test]
    fn a_request_above_available_and_past_the_gross_flow_bound_is_refused_as_insufficient() {
        let (account, rail, ledgers) = near_the_bound();
        let refused = ledgers
            .request_check(account, rail, 20_001, 1, 0, 20_000)
            .expect_err("above available and past the bound");
        assert_eq!(
            refused.reason(),
            Some(Reason::Insufficient),
            "the funds are decided before the gross flow: {refused:?}"
        );
        let refused = ledgers
            .request_check(account, rail, 10_001, 1, 0, 20_000)
            .expect_err("within available and past the bound");
        assert_eq!(
            refused.reason(),
            Some(Reason::Limit),
            "the gross-flow bound on its own: {refused:?}"
        );
    }

    #[test]
    fn a_request_past_the_gross_flow_bound_on_an_earlier_utc_day_is_refused_as_a_limit() {
        let (account, rail, mut ledgers) = near_the_bound();
        ledgers.exchange_daily.insert(Asset::Btc, (2, 0));
        let refused = ledgers
            .request_check(account, rail, 10_001, 1, 1, 20_000)
            .expect_err("past the bound on the day before the newest request's");
        assert_eq!(
            refused.reason(),
            Some(Reason::Limit),
            "the gross flow is decided before the clock: {refused:?}"
        );
        let refused = ledgers
            .request_check(account, rail, 10_000, 1, 1, 20_000)
            .expect_err("within the bound on the day before the newest request's");
        assert_eq!(
            refused.reason(),
            Some(Reason::Clock),
            "the clock on its own: {refused:?}"
        );
    }

    #[test]
    fn an_account_holding_a_ledger_id_stops_format_2_from_starting() {
        let mut engine = Engine::new(EngineConfig::spec1());
        let house = fbx_journal::ledger_id(fbx_journal::Ledger::House, Asset::Btc);
        engine
            .open_account(house, fbx_core::Seq::new(1))
            .expect("format 1 takes any id");
        let refused = Ledgers::start(terms(), &engine).expect_err("a ledger id in use");
        assert!(refused.is_refused(), "{refused:?}");
    }

    #[test]
    fn an_empty_account_holding_a_fee_ledger_id_stops_format_2_and_another_ff_account_does_not() {
        for asset in [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt] {
            let mut engine = Engine::new(EngineConfig::spec1());
            let fees = fbx_journal::ledger_id(fbx_journal::Ledger::Fees, asset);
            engine
                .open_account(fees, fbx_core::Seq::new(1))
                .expect("format 1 takes any id");
            let refused = Ledgers::start(terms(), &engine).expect_err("a fee ledger id in use");
            assert!(refused.is_refused(), "{asset:?}: {refused:?}");
        }
        let mut engine = Engine::new(EngineConfig::spec1());
        engine
            .open_account(AccountId::new(u128::MAX), fbx_core::Seq::new(1))
            .expect("format 1 takes any id");
        Ledgers::start(terms(), &engine)
            .expect("an ff account outside the twelve ids stays a user");
    }

    const NO_NETWORK: &str = "BTC/dogecoin";

    /// A book whose one withdrawal, id 1 of `0xa001`, is on a rail of no known network, as
    /// `change` leaves it, and a transaction on a format-2 chain to write into.
    fn book_on_no_network(
        change: impl FnOnce(&mut Withdrawal),
    ) -> (crate::book::Book, crate::book::Tx) {
        let (engine, mut ledgers) = started();
        insert_withdrawal(
            &mut ledgers,
            1,
            NO_NETWORK,
            Asset::Btc,
            AttemptKind::Send,
            &[],
        );
        change(ledgers.withdrawals.get_mut(&1).expect("withdrawal"));
        let mut book = crate::book::Book::new();
        book.engine = engine;
        book.ledgers = Some(ledgers);
        let (chain, _) =
            fbx_journal::Chain::launch_format_2(Generation::new(1), UtcMicros::new(1), 2, terms())
                .expect("chain");
        (book, crate::book::Tx::new(chain, UtcMicros::new(2)))
    }

    fn no_network_landing(attempt: u64, txid: [u8; 32]) -> Landing {
        Landing {
            attempt,
            txid,
            block: Block {
                hash: [5; 32],
                height: 5,
            },
            network_fee: 0,
        }
    }

    fn no_network_outcome(attempt: u64, txid: [u8; 32]) -> Outcome {
        outcome(
            no_network_landing(attempt, txid),
            1,
            Position::new(Generation::new(0), 0),
        )
    }

    fn assert_not_a_refusal(result: Result<Position, WriterError>, what: &str) {
        let error = result.expect_err(what);
        assert!(!error.is_refused(), "{what}: {error}");
        assert!(
            error
                .to_string()
                .contains("refused after a change: a rail of no known network"),
            "{what}: {error}"
        );
    }

    #[test]
    fn a_refusal_after_a_completion_changed_the_ledgers_is_not_a_refusal() {
        let (mut book, mut tx) = book_on_no_network(|_| {});
        let result = book.complete(&mut tx, 1, no_network_landing(1, [0; 32]));
        assert_not_a_refusal(result, "a completion");
    }

    #[test]
    fn a_refusal_after_a_paid_twice_changed_the_ledgers_is_not_a_refusal() {
        let (mut book, mut tx) = book_on_no_network(|w| {
            let second = Attempt {
                txid: [2; 32],
                ..w.attempts.get(&1).expect("attempt 1").clone()
            };
            w.attempts.insert(2, second);
            w.completions.push(no_network_outcome(1, [0; 32]));
            w.state = State::Completed;
        });
        let result = book.pay_twice(&mut tx, 1, no_network_landing(2, [2; 32]), 1);
        assert_not_a_refusal(result, "a paid-twice");
    }

    #[test]
    fn a_refusal_after_a_reopening_changed_the_ledgers_is_not_a_refusal() {
        let (mut book, mut tx) = book_on_no_network(|w| {
            w.completions.push(no_network_outcome(1, [0; 32]));
            w.state = State::Completed;
        });
        let result = book.reopen(&mut tx, 1, 1, 1);
        assert_not_a_refusal(result, "a reopening");
    }

    #[test]
    fn a_refusal_after_a_paid_twice_reversal_changed_the_ledgers_is_not_a_refusal() {
        let (mut book, mut tx) = book_on_no_network(|w| {
            w.paid_twice.push(no_network_outcome(1, [0; 32]));
        });
        let result = book.unpay(&mut tx, 1, 1, 1);
        assert_not_a_refusal(result, "a paid-twice reversal");
    }

    #[test]
    fn a_refusal_after_a_failure_changed_the_ledgers_is_not_a_refusal() {
        let (mut book, mut tx) = book_on_no_network(|_| {});
        let result = book.fail(&mut tx, 1, &proof(&[(1, [3; 32])]), 0);
        assert_not_a_refusal(result, "a failure");
    }

    #[test]
    fn a_refusal_after_a_failure_reversal_changed_the_ledgers_is_not_a_refusal() {
        let (mut book, mut tx) = book_on_no_network(|w| {
            w.failures.push(Failure {
                occurrence: 1,
                proof: Vec::new(),
                network_fee: 0,
                position: Position::new(Generation::new(0), 0),
                ended: None,
            });
            w.state = State::Failed;
        });
        let result = book.unfail(&mut tx, 1, 1);
        assert_not_a_refusal(result, "a failure reversal");
    }

    const MONEY_USDT_HOUSE: &str = "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266";

    fn btc_script(address: &str) -> String {
        let parsed = address
            .parse::<bitcoin::Address<bitcoin::address::NetworkUnchecked>>()
            .expect("an address");
        let address = parsed
            .require_network(bitcoin::Network::Bitcoin)
            .expect("a mainnet address");
        hex(address.script_pubkey().as_bytes())
    }

    fn usdt_transfer(destination: &str, amount: u128) -> String {
        let destination = destination.strip_prefix("0x").expect("0x");
        format!("a9059cbb{destination:0>64}{amount:064x}")
    }

    fn money_body(index: usize, fields: &[(&str, serde_json::Value)]) -> serde_json::Value {
        let line: serde_json::Value =
            serde_json::from_str(&record_at(index).to_line().expect("line")).expect("json");
        let mut body = line["body"].clone();
        for (key, value) in fields {
            body[*key] = value.clone();
        }
        body
    }

    fn parse_money_authorization(
        index: usize,
        body: serde_json::Value,
    ) -> Result<Record, fbx_journal::JournalError> {
        let mut line: serde_json::Value =
            serde_json::from_str(&record_at(index).to_line().expect("line")).expect("json");
        line["body"] = body;
        Record::parse_line(&line.to_string())
    }

    fn withdrawal_fixture(
        mut ledgers: Ledgers,
        rail: &str,
        asset: Asset,
        id: u64,
        to: &str,
        amount: u128,
    ) -> Ledgers {
        ledgers.withdrawals.insert(
            id,
            Withdrawal {
                operation: Operation::Withdrawal,
                account: AccountId::new(0xa001),
                client_id: id,
                rail: rail.to_owned(),
                asset,
                to: to.to_owned(),
                amount,
                held: amount,
                state: State::Requested,
                attempts: BTreeMap::new(),
                authorized: BTreeMap::new(),
                broadcasts: Vec::new(),
                completions: Vec::new(),
                paid_twice: Vec::new(),
                failures: Vec::new(),
                reopenings: BTreeMap::new(),
                resolutions: Vec::new(),
                touched: 0,
            },
        );
        let time = record_at(28).time;
        ledgers.key_state.wallets.insert(
            (rail.to_owned(), to.to_owned()),
            InventoryWallet {
                state: WalletStatus::Active,
                added: time,
                active_at: time,
                recovery: None,
                events: Vec::new(),
            },
        );
        let at = Position::new(Generation::new(0), 0);
        ledgers
            .houses
            .insert(("BTC/bitcoin".to_owned(), BTC_HOUSE.to_owned()), at);
        ledgers.houses.insert(
            ("USDT/ethereum".to_owned(), MONEY_USDT_HOUSE.to_owned()),
            at,
        );
        ledgers
            .houses
            .insert(("ETH/ethereum".to_owned(), MONEY_USDT_HOUSE.to_owned()), at);
        ledgers
    }

    fn money_withdrawal(rail: &str, asset: Asset, id: u64, to: &str, amount: u128) -> Ledgers {
        withdrawal_fixture(money_ledgers(), rail, asset, id, to, amount)
    }

    fn btc_terms(
        input_values: &[&str],
        outputs: Vec<(&str, String)>,
        fee: &str,
        inputs_or_nonce: &serde_json::Value,
    ) -> serde_json::Value {
        let inputs: Vec<serde_json::Value> = inputs_or_nonce
            .as_array()
            .expect("outpoints")
            .iter()
            .map(|point| {
                serde_json::json!({
                    "sequence": 4_294_967_293_u64,
                    "txid": point["txid"],
                    "vout": point["vout"],
                })
            })
            .collect();
        serde_json::json!({
            "bitcoin": {
                "fee": fee,
                "input_values": input_values,
                "inputs": inputs,
                "lock_time": 0,
                "outputs": outputs
                    .into_iter()
                    .map(|(amount, script)| serde_json::json!({"amount": amount, "script": script}))
                    .collect::<Vec<_>>(),
                "version": 2,
            }
        })
    }

    fn usdt_terms(
        nonce: u64,
        to: &str,
        value: &str,
        data: &str,
        gas_limit: &str,
    ) -> serde_json::Value {
        serde_json::json!({
            "ethereum": {
                "chain_id": "1",
                "data": data,
                "gas_limit": gas_limit,
                "max_fee_per_gas": "20000000000",
                "max_priority_fee_per_gas": "1000000000",
                "nonce": nonce,
                "sender": MONEY_USDT_HOUSE,
                "to": to,
                "value": value,
            }
        })
    }

    #[test]
    fn a_money_v0_authorization_without_complete_terms_is_refused() {
        let mut ledgers = money_withdrawal("BTC/bitcoin", Asset::Btc, 27, BTC_WALLET, 20_000);
        let record = record_at(28);
        let Body::Custody(event) = &record.body else {
            panic!("custody")
        };
        let refused = ledgers
            .inventory_transition(event, record.position, record.time)
            .expect_err("a Money v0 authorization needs the complete terms");
        assert!(refused.to_string().contains("complete terms"), "{refused}");
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "the complete terms and the changed change output are checked in one journey"
    )]
    fn a_money_v0_authorization_terms_are_checked_by_the_writer() {
        let point = serde_json::json!([{"txid": "276af67889ad6bca21a584cf9795bff67f58e383ab06bc2c06b1f58f6f068ad3", "vout": 0}]);
        let terms = btc_terms(
            &["30000"],
            vec![
                ("20000", btc_script(BTC_WALLET)),
                ("8590", btc_script(BTC_HOUSE)),
            ],
            "1410",
            &point,
        );
        let body = money_body(28, &[("terms", terms)]);
        let record = parse_money_authorization(28, body.clone()).expect("the terms parse");
        let Body::Custody(event) = &record.body else {
            panic!("custody")
        };
        let mut ledgers = money_withdrawal("BTC/bitcoin", Asset::Btc, 27, BTC_WALLET, 20_000);
        ledgers
            .inventory_transition(event, record.position, record.time)
            .expect("the writer takes the complete terms on Money v0");
        let mut existing = withdrawal_fixture(
            pilot_ledgers(),
            "BTC/bitcoin",
            Asset::Btc,
            27,
            BTC_WALLET,
            20_000,
        );
        let refused = existing
            .inventory_transition(event, record.position, record.time)
            .expect_err("the complete terms are refused on an existing journal");
        assert!(refused.to_string().contains("Money v0"), "{refused}");
        let old = record_at(28);
        let Body::Custody(old_event) = &old.body else {
            panic!("custody")
        };
        let mut existing = withdrawal_fixture(
            pilot_ledgers(),
            "BTC/bitcoin",
            Asset::Btc,
            27,
            BTC_WALLET,
            20_000,
        );
        existing
            .inventory_transition(old_event, old.position, old.time)
            .expect("the old body replays unchanged");
        let other_script = btc_script("bc1qaszr7lea5eecl0xvr6vlyz926ujlg3raajzva3");
        let mut bad_body = body.clone();
        bad_body["terms"]["bitcoin"]["outputs"][1]["script"] = serde_json::json!(other_script);
        let bad_record = parse_money_authorization(28, bad_body).expect("the change shape parses");
        let Body::Custody(bad_event) = &bad_record.body else {
            panic!("custody")
        };
        let mut ledgers = money_withdrawal("BTC/bitcoin", Asset::Btc, 27, BTC_WALLET, 20_000);
        let refused = ledgers
            .inventory_transition(bad_event, bad_record.position, bad_record.time)
            .expect_err("a change not paying the rail's house is refused");
        assert!(
            refused
                .to_string()
                .contains("change does not pay the rail's house"),
            "{refused}"
        );
        let usdt = money_body(
            38,
            &[(
                "terms",
                usdt_terms(
                    0,
                    TETHER,
                    "0",
                    &usdt_transfer(USDT_WALLET, 10_000_000),
                    "90000",
                ),
            )],
        );
        let usdt_record = parse_money_authorization(38, usdt.clone()).expect("USDT terms parse");
        let Body::Custody(usdt_event) = &usdt_record.body else {
            panic!("custody")
        };
        let mut ledgers =
            money_withdrawal("USDT/ethereum", Asset::Usdt, 37, USDT_WALLET, 10_000_000);
        ledgers
            .inventory_transition(usdt_event, usdt_record.position, usdt_record.time)
            .expect("the USDT terms are taken");
        let mut wrong_sender = usdt;
        wrong_sender["terms"]["ethereum"]["sender"] = serde_json::json!(USDT_WALLET);
        let wrong_record =
            parse_money_authorization(38, wrong_sender).expect("the sender shape parses");
        let Body::Custody(wrong_event) = &wrong_record.body else {
            panic!("custody")
        };
        let mut ledgers =
            money_withdrawal("USDT/ethereum", Asset::Usdt, 37, USDT_WALLET, 10_000_000);
        let refused = ledgers
            .inventory_transition(wrong_event, wrong_record.position, wrong_record.time)
            .expect_err("a sender unlike the operation's sender is refused");
        assert!(
            refused
                .to_string()
                .contains("sender is not the operation's sender"),
            "{refused}"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "the Bitcoin and USDT cancel shapes are checked in one journey"
    )]
    fn a_money_v0_cancel_takes_only_the_v10_and_v12_writer_shapes() {
        let point = serde_json::json!([{"txid": "276af67889ad6bca21a584cf9795bff67f58e383ab06bc2c06b1f58f6f068ad3", "vout": 0}]);
        let send_body = money_body(
            28,
            &[(
                "terms",
                btc_terms(
                    &["30000"],
                    vec![
                        ("20000", btc_script(BTC_WALLET)),
                        ("8590", btc_script(BTC_HOUSE)),
                    ],
                    "1410",
                    &point,
                ),
            )],
        );
        let mut ledgers = money_withdrawal("BTC/bitcoin", Asset::Btc, 27, BTC_WALLET, 20_000);
        let send = parse_money_authorization(28, send_body).expect("send terms parse");
        let Body::Custody(send_event) = &send.body else {
            panic!("custody")
        };
        ledgers
            .inventory_transition(send_event, send.position, send.time)
            .expect("the send is authorized");
        let cancel_body = money_body(
            28,
            &[
                ("amount", serde_json::json!("0")),
                ("attempt", serde_json::json!(2)),
                ("destination", serde_json::json!(BTC_HOUSE)),
                ("kind", serde_json::json!("cancel")),
                (
                    "terms",
                    btc_terms(
                        &["30000"],
                        vec![("29500", btc_script(BTC_HOUSE))],
                        "500",
                        &point,
                    ),
                ),
            ],
        );
        let cancel =
            parse_money_authorization(28, cancel_body.clone()).expect("cancel terms parse");
        let Body::Custody(cancel_event) = &cancel.body else {
            panic!("custody")
        };
        ledgers
            .inventory_transition(cancel_event, cancel.position, cancel.time)
            .expect("a cancel spending the attempt back to the house is accepted");
        let mut disjoint = cancel_body;
        let other = serde_json::json!([{"txid": "22".repeat(32), "vout": 0}]);
        disjoint["inputs_or_nonce"] = other.clone();
        disjoint["terms"] = btc_terms(
            &["30000"],
            vec![("29500", btc_script(BTC_HOUSE))],
            "500",
            &other,
        );
        let disjoint_record =
            parse_money_authorization(28, disjoint).expect("the disjoint cancel shape parses");
        let Body::Custody(disjoint_event) = &disjoint_record.body else {
            panic!("custody")
        };
        let mut ledgers = money_withdrawal("BTC/bitcoin", Asset::Btc, 27, BTC_WALLET, 20_000);
        let send = parse_money_authorization(
            28,
            money_body(
                28,
                &[(
                    "terms",
                    btc_terms(
                        &["30000"],
                        vec![
                            ("20000", btc_script(BTC_WALLET)),
                            ("8590", btc_script(BTC_HOUSE)),
                        ],
                        "1410",
                        &serde_json::json!([{"txid": "276af67889ad6bca21a584cf9795bff67f58e383ab06bc2c06b1f58f6f068ad3", "vout": 0}]),
                    ),
                )],
            ),
        )
        .expect("send terms parse");
        let Body::Custody(send_event) = &send.body else {
            panic!("custody")
        };
        ledgers
            .inventory_transition(send_event, send.position, send.time)
            .expect("the send is authorized");
        let refused = ledgers
            .inventory_transition(
                disjoint_event,
                disjoint_record.position,
                disjoint_record.time,
            )
            .expect_err("a cancel spending none of the attempt's outpoints is refused");
        assert!(refused.to_string().contains("conflict"), "{refused}");
        let usdt_send_body = money_body(
            38,
            &[(
                "terms",
                usdt_terms(
                    0,
                    TETHER,
                    "0",
                    &usdt_transfer(USDT_WALLET, 10_000_000),
                    "90000",
                ),
            )],
        );
        let mut ledgers =
            money_withdrawal("USDT/ethereum", Asset::Usdt, 37, USDT_WALLET, 10_000_000);
        let send = parse_money_authorization(38, usdt_send_body).expect("USDT send terms parse");
        let Body::Custody(send_event) = &send.body else {
            panic!("custody")
        };
        ledgers
            .inventory_transition(send_event, send.position, send.time)
            .expect("the USDT send is authorized");
        let usdt_cancel_body = money_body(
            38,
            &[
                ("amount", serde_json::json!("0")),
                ("attempt", serde_json::json!(2)),
                ("destination", serde_json::json!(MONEY_USDT_HOUSE)),
                ("kind", serde_json::json!("cancel")),
                ("terms", usdt_terms(0, MONEY_USDT_HOUSE, "0", "", "21000")),
            ],
        );
        let cancel =
            parse_money_authorization(38, usdt_cancel_body.clone()).expect("USDT cancel parses");
        let Body::Custody(cancel_event) = &cancel.body else {
            panic!("custody")
        };
        ledgers
            .inventory_transition(cancel_event, cancel.position, cancel.time)
            .expect("an empty self-send at the live nonce is accepted");
        let mut other_nonce = usdt_cancel_body;
        other_nonce["inputs_or_nonce"] = serde_json::json!(1);
        other_nonce["terms"] = usdt_terms(1, MONEY_USDT_HOUSE, "0", "", "21000");
        let other_record =
            parse_money_authorization(38, other_nonce).expect("the other-nonce cancel parses");
        let Body::Custody(other_event) = &other_record.body else {
            panic!("custody")
        };
        let mut ledgers =
            money_withdrawal("USDT/ethereum", Asset::Usdt, 37, USDT_WALLET, 10_000_000);
        let send = parse_money_authorization(
            38,
            money_body(
                38,
                &[(
                    "terms",
                    usdt_terms(
                        0,
                        TETHER,
                        "0",
                        &usdt_transfer(USDT_WALLET, 10_000_000),
                        "90000",
                    ),
                )],
            ),
        )
        .expect("USDT send terms parse");
        let Body::Custody(send_event) = &send.body else {
            panic!("custody")
        };
        ledgers
            .inventory_transition(send_event, send.position, send.time)
            .expect("the USDT send is authorized");
        let refused = ledgers
            .inventory_transition(other_event, other_record.position, other_record.time)
            .expect_err("a cancel at another nonce is refused");
        assert!(refused.to_string().contains("conflict"), "{refused}");
    }

    mod bitcoin_shape;
    mod deposit_day;
    mod expiry;
    mod kill_switches;
    mod rehearsal;
    mod sweeps;
    mod zr;
}
