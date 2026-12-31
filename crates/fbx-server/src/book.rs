use std::collections::{BTreeMap, BTreeSet, VecDeque};

use fbx_core::engine::{
    Answer, Engine, EngineConfig, Fills, Funds, OpenOrder, Place, QueuedRequest, Reject, Reply,
};
use fbx_core::{AccountId, BatchId, Lots, OrderId, Outcome, Price, PriceRule, Seq, Side, curves};
use fbx_journal::{
    Asset, BOOK, Block, Body, BroadcastResult, Chain, Commitment, Custody, CustodyBalance,
    CustodyEvent, Feed, Generation, Identity, Ledger, OperatorKey, Position, ProofAttempt,
    RULE_VERSION_2, RULE_VERSION_3, Record, RecordFormat, RecordedOutcome, SealedOrder,
    SealedState, SkipReason, UtcMicros, ledger_id, ledger_of,
};

use crate::error::{Reason, WriterError};
use crate::ledgers::{
    Cancel, ChainReading, Classified, Cut, Gas, Kind, Landing, Ledgers, NewDisposition, Outcomes,
    Settles, Step, faucet_credits, rail_asset, units, utc_day,
};
use crate::writer::{Markets, RULE_VERSION, Request};

pub(crate) mod options;

#[cfg(test)]
mod outcome_size_tests;
#[cfg(test)]
mod place_tests;
#[cfg(test)]
mod tests;

/// Why a custody `execution_failed` is refused on a paused rail (plan 1zr S6 build plan, row 3).
pub(crate) const EXECUTION_PAUSED: &str = "a failed execution waits while its rail is paused: only both operators end an uncertain attempt";

/// Why a recovery preparation alone is refused (plan 1zs R1x; plan 1zzc, recovery form (b)).
pub(crate) const RECOVERY_ALONE: &str = "a recovery preparation is taken only with its final completion or, on Ethereum, its final failed execution";

/// Why a custody call of recovery form (b) is refused unless its withdrawal is `ambiguous` (plan
/// 1zzc section 15): on R1x's expired, paused-rail path the failed execution waits, as
/// [`EXECUTION_PAUSED`] says. Replay's own path is not changed by it.
pub(crate) const RECOVERY_EXECUTED_AMBIGUOUS: &str =
    "a recovery with its failed execution is taken only from an ambiguous withdrawal";

/// Why a custody call of a recovery is refused when its final outcome names another attempt
/// than its preparation (plan 1zzc section 15): replay refuses such a transaction.
pub(crate) const RECOVERY_OTHER_ATTEMPT: &str =
    "a recovery's final outcome names another attempt than its preparation";

/// The withdrawal and attempt a pilot-rules `withdrawal_prepared` names, if `event` is one.
fn preparation_id(event: &CustodyEvent) -> Option<(u64, u64)> {
    let CustodyEvent::Pilot(pilot) = event else {
        return None;
    };
    let fbx_journal::PilotEvent::Prepared { base, .. } = pilot.as_ref() else {
        return None;
    };
    let CustodyEvent::WithdrawalPrepared { id, attempt, .. } = base.as_ref() else {
        return None;
    };
    Some((*id, *attempt))
}

/// Why the writer refuses a recovery call of a journaled preparation whose final outcome is not
/// that attempt's live one (plan 1zzc section 15).
pub(crate) const RECOVERY_REPEAT: &str = "a recovery of a journaled preparation answers only its live final outcome with the same fields";

/// What a recovery preparation is journaled with, in its transaction (plan 1zs R1x; plan
/// 1zzc, recovery form (b)).
#[derive(Debug, Clone, Copy)]
pub(crate) enum RecoveryFinal {
    /// The attempt's final completion, with its receipt gas on an Ethereum rail of a
    /// pilot-rules journal.
    Completion(Landing, Option<Gas>),
    /// The attempt's final failed execution, with its receipt gas.
    Execution(Landing, Gas),
}

/// The live writer's limits on a new order (spec 1zu), checked by [`Book::admit`] when a request
/// arrives and never on replay, so they never change what a journal replays to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Admission {
    /// The most open orders the book may hold: [`fbx_budget::BOOK_OPEN_MAX`].
    pub(crate) book_open_max: usize,
    /// The most open orders one account may hold, `FBX_ACCOUNT_OPEN_MAX`; `None` for no cap
    /// beyond the limit in force.
    pub(crate) account_open_max: Option<usize>,
    /// The most accepted places one account may have within `order_window`,
    /// `FBX_ACCOUNT_ORDER_MAX`; `None` for no budget.
    pub(crate) account_order_max: Option<usize>,
    /// The records within which an accepted place counts against `account_order_max`,
    /// `FBX_ORDER_WINDOW`.
    pub(crate) order_window: u64,
}

/// The final answer to a request that waited for an outcome (spec 1 rule 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Final {
    /// The sequence number of the record that queued the request.
    pub request: Seq,
    /// The account that made it.
    pub account: AccountId,
    /// The order it was about, after any replacement; a cancel-all queues one request per
    /// sealed order, all at one position.
    pub order: OrderId,
    /// Its final reply.
    pub reply: Reply,
    /// The record of that reply.
    pub position: Position,
}

impl Final {
    /// The final answer a record holds, if it is one: the record of a queued request applied
    /// after its outcome. Every field comes from the record, so the answers to any stretch of
    /// the journal can be rebuilt, for instance after a restart cut off their delivery.
    #[must_use]
    pub fn from_record(record: &Record) -> Option<Self> {
        let account = record.account?;
        let id = |order: u64| OrderId::new(u128::from(order));
        let (order, queued_at, reply) = match &record.body {
            Body::OrderCancelled {
                order,
                queued_at: Some(q),
            } => (*order, *q, Reply::Cancelled { order: id(*order) }),
            Body::OrderModified {
                order,
                queued_at: Some(q),
                ..
            } => (*order, *q, Reply::Modified { order: id(*order) }),
            Body::OrderReplaced {
                order,
                queued_at: Some(q),
                ..
            } => (
                *order,
                *q,
                Reply::Replaced {
                    old: id(*order),
                    new: id(record.position.seq()),
                },
            ),
            Body::RequestRefused {
                order,
                reason,
                queued_at: Some(q),
                ..
            } => (*order, *q, Reply::Rejected(*reason)),
            Body::Launch { .. }
            | Body::FormatUpgrade { .. }
            | Body::OptionsUpgrade { .. }
            | Body::SpotUpgrade { .. }
            | Body::Option(_)
            | Body::EthSpot(_)
            | Body::BookListed
            | Body::Custody(_)
            | Body::CustodyBalance(_)
            | Body::SegmentConfirmed { .. }
            | Body::ClockSample { .. }
            | Body::Seal { .. }
            | Body::SealSkipped { .. }
            | Body::RegionLossRecovery { .. }
            | Body::AccountOpened
            | Body::FaucetCredit { .. }
            | Body::OrderAccepted { .. }
            | Body::OrderRejected { .. }
            | Body::OrderCancelled { .. }
            | Body::OrderModified { .. }
            | Body::OrderReplaced { .. }
            | Body::CancelAll { .. }
            | Body::Balance { .. }
            | Body::OrderExpired { .. }
            | Body::FeeReleased { .. }
            | Body::RequestQueued { .. }
            | Body::RequestRefused { .. }
            | Body::Outcome { .. }
            | Body::Fill { .. }
            | Body::Rotation { .. }
            | Body::Snapshot { .. } => return None,
        };
        Some(Self {
            request: Seq::new(queued_at),
            account,
            order: id(order),
            reply,
            position: record.position,
        })
    }
}

/// An outcome transaction as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled {
    /// The outcome record.
    pub outcome: Position,
    /// The final answers to the queued requests, in writer order.
    pub answers: Vec<Final>,
}

/// One order resting in the book after an outcome, as the public depth view shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestingOrder {
    /// Buy or sell.
    pub side: Side,
    /// The order's limit.
    pub price: Price,
    /// Its remaining size.
    pub lots: Lots,
    /// The priority batch it joined, the seal sequence number.
    pub batch: u64,
}

/// The public resting book after one batch outcome, kept for rule 13's publication gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookView {
    /// The outcome record this state is after.
    pub outcome: Position,
    /// The batch's seal position.
    pub batch: Position,
    /// The outcome record's time.
    pub time: UtcMicros,
    /// The clearing price, if the batch traded.
    pub price: Option<Price>,
    /// The volume in lots, if the batch traded.
    pub volume: Option<Lots>,
    /// The resting orders after the outcome and its queued requests.
    pub resting: Vec<RestingOrder>,
}

/// One database transaction's records, built on a copy of the chain.
pub(crate) struct Tx {
    pub(crate) chain: Chain,
    pub(crate) time: UtcMicros,
    pub(crate) records: Vec<Record>,
}

impl Tx {
    pub(crate) const fn new(chain: Chain, time: UtcMicros) -> Self {
        Self {
            chain,
            time,
            records: Vec::new(),
        }
    }

    pub(crate) fn next(&self) -> Result<u64, WriterError> {
        self.chain
            .head()
            .position
            .seq()
            .checked_add(1)
            .ok_or_else(|| WriterError::unexpected("sequence numbers ran out"))
    }

    pub(crate) fn push(
        &mut self,
        account: Option<AccountId>,
        body: Body,
    ) -> Result<Position, WriterError> {
        let record = self.chain.append(self.time, account, body)?;
        let position = record.position;
        self.records.push(record);
        Ok(position)
    }

    pub(crate) fn first(&self) -> Option<Position> {
        self.records.first().map(|r| r.position)
    }
}

/// Where the schedule picks up after a start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    /// A new journal: the first scheduled time at or after the start.
    Fresh,
    /// The first scheduled time after this one, the last the journal shows sealed or skipped.
    After(UtcMicros),
    /// The first scheduled time at or after a region-loss recovery's time, when what happened
    /// before it is unknown and no seal is claimed skipped (spec 1 Records 3). Nothing before
    /// it may be scheduled.
    Recovered(UtcMicros),
    /// The first scheduled time at or after the launch's time, when nothing has been
    /// scheduled yet.
    Launched(UtcMicros),
}

/// An asset's U + S + H + F after each transaction a replay wrote again, by the sequence number
/// of its last record, with that record's generation.
pub(crate) type Sums = BTreeMap<u64, (Generation, i128)>;

/// The engine and what the writer keeps beside it. Every change goes through here and writes
/// its records into a [`Tx`]; the live writer and the replay share this code, so a replay
/// writes again exactly what the journal holds or refuses it.
#[derive(Debug)]
pub(crate) struct Book {
    pub(crate) engine: Engine,
    pub(crate) options: Option<options::Options>,
    /// The seal position of each batch the book has sealed, by batch id.
    pub(crate) batches: BTreeMap<u64, Position>,
    /// Whether the book has switched to encoding 5 and keeps only the batches K names (spec
    /// 001zz section 5, S2).
    pub(crate) pruned: bool,
    /// The sealed batch's seal, while its outcome is pending.
    pub(crate) sealed: Option<Position>,
    /// The sealed batch's frozen reference; after an outcome, the last one.
    pub(crate) reference: Option<Price>,
    /// Where each client order id was first answered, by account then client id.
    pub(crate) placed: BTreeMap<(AccountId, u64), Position>,
    /// The record sequence of each accepted place, by account then sequence, so the place
    /// budget counts only what was placed and never scans a history of refusals (plan 1zz R).
    pub(crate) accepted: BTreeSet<(AccountId, u64)>,
    pub(crate) last_clear: Option<(Price, UtcMicros)>,
    pub(crate) last_scheduled: Option<UtcMicros>,
    pub(crate) recovered_at: Option<UtcMicros>,
    pub(crate) launched_at: Option<UtcMicros>,
    /// Record format 2's custody state, from the format-2 launch or the upgrade on.
    pub(crate) ledgers: Option<Ledgers>,
    /// The open batch's rule version: 1, and 2 from a format-2 launch or the first seal after
    /// an upgrade on (record format 2, section 9).
    pub(crate) open_version: u32,
    /// How the sealed batch is priced, from its seal's rule version: the second price only for a
    /// batch sealed in a record-format-3 generation (spec 1 rule 9, rule version 3).
    pub(crate) sealed_rule: PriceRule,
    /// The record that last changed the open batch's rule version or market limits, in force or
    /// next; `None` while they are format 1's from the launch on.
    pub(crate) markets_at: Option<Position>,
    /// While a replay runs: each asset's U + S + H + F after each transaction, by the sequence
    /// number of its last record, kept from the later of the asset's last `reconciliation` and
    /// the newest snapshot record on, so a journaled cut is checked against it (record format 2,
    /// section 4). `None` outside a replay.
    pub(crate) sums: Option<BTreeMap<Asset, Sums>>,
    /// The `last` of the newest `segment_confirmed` and the oldest outcome of a format-2
    /// generation after it (record format 2, section 6).
    pub(crate) confirmed: Confirmed,
    /// The recent post-outcome resting books, oldest first, bounded to the last few outcomes.
    pub(crate) views: VecDeque<BookView>,
}

/// The most post-outcome book views kept in memory for the public depth view.
const BOOK_VIEWS_KEPT: usize = 64;

/// What `segment_confirmed`'s checks need from before a snapshot (record format 2, section 6).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Confirmed {
    /// The `last` of the newest `segment_confirmed`, if any.
    pub(crate) last: Option<Position>,
    /// The oldest outcome of a format-2 generation after it, if any.
    pub(crate) unconfirmed: Option<Position>,
}

fn claimed_deposit(
    claimed: &CustodyEvent,
    rail: &str,
    identity: &Identity,
    block: Block,
    new: &NewDisposition,
) -> bool {
    match (claimed, &new.kind) {
        (
            CustodyEvent::DepositCredited {
                rail: claimed_rail,
                block: claimed_block,
                identity: claimed_identity,
                occurrence,
            },
            Kind::Credited(..),
        ) => {
            claimed_rail == rail
                && *claimed_block == block
                && claimed_identity == identity
                && *occurrence == new.occurrence
        }
        (
            CustodyEvent::DepositSuspense {
                rail: claimed_rail,
                asset: claimed_asset,
                block: claimed_block,
                identity: claimed_identity,
                occurrence,
                reason,
            },
            Kind::Suspense(classified_reason, classified_asset),
        ) => {
            claimed_rail == rail
                && *claimed_block == block
                && claimed_identity == identity
                && *occurrence == new.occurrence
                && claimed_asset == classified_asset
                && reason == classified_reason
        }
        _ => false,
    }
}

fn deposit_event(
    kind: Kind,
    rail: String,
    block: Block,
    identity: &Identity,
    occurrence: u64,
) -> (Option<AccountId>, CustodyEvent) {
    match kind {
        Kind::Credited(account, _) => (
            Some(account),
            CustodyEvent::DepositCredited {
                rail,
                block,
                identity: identity.clone(),
                occurrence,
            },
        ),
        Kind::Suspense(reason, asset) => (
            Some(ledger_id(Ledger::Suspense, asset)),
            CustodyEvent::DepositSuspense {
                rail,
                asset,
                block,
                identity: identity.clone(),
                occurrence,
                reason,
            },
        ),
        Kind::House(asset) => (
            Some(ledger_id(Ledger::House, asset)),
            CustodyEvent::HouseFunded {
                rail,
                asset,
                block,
                identity: identity.clone(),
                occurrence,
            },
        ),
        Kind::Quarantined(reason, asset) => (
            None,
            CustodyEvent::DepositQuarantined {
                rail,
                asset,
                block,
                identity: identity.clone(),
                occurrence,
                reason,
            },
        ),
        Kind::Foreign => (
            None,
            CustodyEvent::ForeignReceived {
                rail,
                block,
                identity: identity.clone(),
                occurrence,
            },
        ),
    }
}

impl Book {
    pub(crate) fn new() -> Self {
        Self {
            engine: Engine::new(EngineConfig::spec1()),
            options: None,
            batches: BTreeMap::new(),
            pruned: false,
            sealed: None,
            reference: None,
            placed: BTreeMap::new(),
            accepted: BTreeSet::new(),
            last_clear: None,
            last_scheduled: None,
            recovered_at: None,
            launched_at: None,
            ledgers: None,
            open_version: RULE_VERSION,
            sealed_rule: PriceRule::AggressorLimit,
            markets_at: None,
            sums: None,
            confirmed: Confirmed::default(),
            views: VecDeque::new(),
        }
    }

    /// Starts record format 2's custody state at a format-2 launch, whose batches are all rule
    /// version 2, or at an upgrade, whose open batch stays version 1 until its seal (section 9).
    pub(crate) fn start_custody(
        &mut self,
        terms: Custody,
        launch: bool,
        at: Position,
    ) -> Result<(), WriterError> {
        crate::ledgers::check_pilot_launch(&terms, launch)?;
        let mut ledgers = Ledgers::start(terms, &self.engine)?;
        ledgers.listed = if launch { RULE_VERSION_2 } else { RULE_VERSION };
        if launch {
            self.open_version = RULE_VERSION_2;
            self.engine.set_config(ledgers.open_batch());
        }
        self.ledgers = Some(ledgers);
        self.markets_at = Some(at);
        Ok(())
    }

    pub(crate) fn set_pilot_launch_hash(&mut self, hash: fbx_journal::RecordHash) {
        if let Some(ledgers) = self.ledgers.as_mut() {
            ledgers.set_pilot_launch_hash(hash);
        }
    }

    /// Writes a kill switch record, or answers a stop of a switch already on with its active
    /// stop and writes nothing (plan 1zt section 5.1, decision 7). Writer and replay share it;
    /// a refusal changes nothing.
    pub(crate) fn kill_switch(
        &mut self,
        tx: &mut Tx,
        event: CustodyEvent,
    ) -> Result<crate::ledgers::Switched, WriterError> {
        let Some(ledgers) = self.ledgers.as_ref() else {
            return Err(WriterError::refused(crate::ledgers::SWITCH_IN_TEST));
        };
        let mut next = ledgers.clone();
        let mut probe = Tx::new(tx.chain.clone(), tx.time);
        let at = probe
            .push(None, Body::Custody(event.clone()))
            .map_err(WriterError::refused)?;
        let answer = next.kill_switch(&event, at, tx.time)?;
        if let crate::ledgers::Switched::Written(_) = answer {
            tx.push(None, Body::Custody(event))
                .map_err(WriterError::refused)?;
            self.ledgers = Some(next);
        }
        Ok(answer)
    }

    #[expect(clippy::too_many_lines, reason = "the match lists every variant")]
    pub(crate) fn pilot_inventory(
        &mut self,
        tx: &mut Tx,
        event: CustodyEvent,
    ) -> Result<Position, WriterError> {
        use fbx_journal::{PilotEvent, PilotKind};
        let CustodyEvent::Pilot(pilot) = &event else {
            return Err(WriterError::refused("not a pilot inventory record"));
        };
        if let PilotEvent::Deposit { base, origin } = pilot.as_ref() {
            let (rail, block, identity) = match base.as_ref() {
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
                } => (rail.clone(), *block, identity.clone()),
                CustodyEvent::Pilot(_)
                | CustodyEvent::DepositAddress { .. }
                | CustodyEvent::HouseAddress { .. }
                | CustodyEvent::HouseFunded { .. }
                | CustodyEvent::ForeignReceived { .. }
                | CustodyEvent::DepositQuarantined { .. }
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
                | CustodyEvent::KeyCreated { .. }
                | CustodyEvent::KeyScopesChanged { .. }
                | CustodyEvent::KeyRevoked { .. }
                | CustodyEvent::Reconciliation { .. } => {
                    return Err(WriterError::refused(
                        "a pilot deposit that is not a deposit",
                    ));
                }
            };
            return self.credit_with(
                tx,
                &rail,
                identity,
                block,
                Some(base.as_ref()),
                Some(origin.as_slice()),
            );
        }
        let account = match pilot.as_ref() {
            PilotEvent::Kind(
                PilotKind::PilotAccountEnrolled { .. }
                | PilotKind::OwnerWalletAdded { .. }
                | PilotKind::OwnerWalletRemoved { .. }
                | PilotKind::OwnerWalletConfirmed { .. }
                | PilotKind::RailPaused { .. }
                | PilotKind::RailResumed { .. }
                | PilotKind::RailClosing { .. }
                | PilotKind::FundingStop { .. },
            ) => None,
            PilotEvent::Kind(
                PilotKind::MarketHalt { .. }
                | PilotKind::DepositsStop { .. }
                | PilotKind::WithdrawalsStop { .. },
            ) => {
                return Err(WriterError::refused(
                    "a kill switch is written by its own call, never as an inventory record",
                ));
            }
            PilotEvent::Kind(PilotKind::AttemptAuthorized { id, .. }) => {
                Some(self.custody()?.withdrawal_account(*id)?)
            }
            PilotEvent::Authorized { base, .. } => match base.as_ref() {
                PilotKind::AttemptAuthorized { id, .. } => {
                    Some(self.custody()?.withdrawal_account(*id)?)
                }
                PilotKind::PilotAccountEnrolled { .. }
                | PilotKind::OwnerWalletAdded { .. }
                | PilotKind::OwnerWalletRemoved { .. }
                | PilotKind::OwnerWalletConfirmed { .. }
                | PilotKind::AttemptResolved { .. }
                | PilotKind::RailPaused { .. }
                | PilotKind::RailResumed { .. }
                | PilotKind::RailClosing { .. }
                | PilotKind::FundingStop { .. }
                | PilotKind::MarketHalt { .. }
                | PilotKind::DepositsStop { .. }
                | PilotKind::WithdrawalsStop { .. } => {
                    return Err(WriterError::refused("not an attempt_authorized"));
                }
            },
            PilotEvent::Kind(PilotKind::AttemptResolved { id, .. }) => {
                self.custody()?
                    .refuse_without_gas(*id, crate::ledgers::ETH_RESOLUTION_GAS_NEEDED)?;
                Some(self.custody()?.withdrawal_account(*id)?)
            }
            PilotEvent::HouseAddress { base, .. } => match base.as_ref() {
                CustodyEvent::HouseAddress { asset, .. } => Some(ledger_id(Ledger::House, *asset)),
                CustodyEvent::Pilot(_)
                | CustodyEvent::DepositAddress { .. }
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
                | CustodyEvent::KeyCreated { .. }
                | CustodyEvent::KeyScopesChanged { .. }
                | CustodyEvent::KeyRevoked { .. }
                | CustodyEvent::Reconciliation { .. } => {
                    return Err(WriterError::refused("not a house address"));
                }
            },
            PilotEvent::Deposit { .. } | PilotEvent::Prepared { .. } => {
                return Err(WriterError::refused("pilot transition is not implemented"));
            }
            PilotEvent::Zr(_) if !self.custody()?.terms().is_pilot_rules() => {
                return Err(WriterError::refused(
                    "pilot records require a pilot-rules journal: a pilot-rules kind is refused in a test journal",
                ));
            }
            PilotEvent::Zr(zr) => match zr.kind() {
                "house_address" => {
                    let (rail, _, _) = crate::ledgers::zr_address(zr)?;
                    let asset = rail_asset(&rail)
                        .ok_or_else(|| WriterError::refused("an unknown asset"))?;
                    Some(ledger_id(Ledger::House, asset))
                }
                "deposit_address" => {
                    return Err(WriterError::refused(
                        "a seat address is written with its account by the signed address call",
                    ));
                }
                "sweep_requested" => Some(ledger_id(Ledger::House, Asset::Usdt)),
                "top_up_requested" => Some(ledger_id(Ledger::House, Asset::Eth)),
                "attempt_resolved" => {
                    let (id, _, _) = zr_resolution(zr)?;
                    Some(self.custody()?.withdrawal_account(id)?)
                }
                _ => return Err(WriterError::refused(crate::ledgers::ZR_LATER)),
            },
        };
        let resolution = match pilot.as_ref() {
            PilotEvent::Kind(PilotKind::AttemptResolved {
                id,
                attempt,
                occurrence,
                ..
            }) => Some((*id, *attempt, *occurrence)),
            PilotEvent::Zr(zr) if zr.kind() == "attempt_resolved" => Some(zr_resolution(zr)?),
            PilotEvent::Kind(_)
            | PilotEvent::Deposit { .. }
            | PilotEvent::Prepared { .. }
            | PilotEvent::HouseAddress { .. }
            | PilotEvent::Zr(_)
            | PilotEvent::Authorized { .. } => None,
        };
        let before = account.map(|account| self.funds([account]));
        let mut next = self
            .ledgers
            .clone()
            .ok_or_else(|| WriterError::refused("pilot record before custody"))?;
        let unsigned = match pilot.as_ref() {
            PilotEvent::Kind(
                PilotKind::FundingStop { .. } | PilotKind::AttemptAuthorized { .. },
            )
            | PilotEvent::Authorized { .. } => true,
            PilotEvent::Zr(zr) => matches!(zr.kind(), "sweep_requested" | "top_up_requested"),
            PilotEvent::Kind(_)
            | PilotEvent::Deposit { .. }
            | PilotEvent::Prepared { .. }
            | PilotEvent::HouseAddress { .. } => false,
        };
        if !unsigned {
            let hash = next.pilot_hash()?;
            next.consume_pilot_signature(&event, hash, tx.chain.head().position.generation())?;
        }
        let mut probe = Tx::new(tx.chain.clone(), tx.time);
        let at = probe
            .push(account, Body::Custody(event.clone()))
            .map_err(WriterError::refused)?;
        next.inventory_transition(&event, at, tx.time)?;
        tx.push(account, Body::Custody(event))
            .map_err(WriterError::refused)?;
        self.ledgers = Some(next);
        if let Some((id, attempt, occurrence)) = resolution {
            let settles = self
                .custody()
                .and_then(|l| l.resolution_settles(id, attempt, occurrence))
                .map_err(WriterError::after_change)?;
            let released = self
                .custody()
                .and_then(|l| l.resolution_release(id, attempt, occurrence))
                .map_err(WriterError::after_change)?;
            if released != 0 {
                credit_user(
                    &mut self.engine,
                    settles.account,
                    settles.asset,
                    released,
                    "a resolution's released hold",
                )?;
            }
            if (settles.amount != 0 || released != 0)
                && let Some(before) = before
            {
                self.balances(&before, tx, false)?;
            }
            if settles.amount != 0 || settles.network_fee != 0 {
                self.house_block(tx, settles)?;
            }
        }
        Ok(at)
    }

    pub(crate) fn note_record_time(&mut self, time: UtcMicros) {
        if let Some(ledgers) = self.ledgers.as_mut() {
            ledgers.inventory_tick(time);
        }
    }

    pub(crate) fn owner_wallet_active(&self, rail: &str, address: &str, time: UtcMicros) -> bool {
        self.ledgers
            .as_ref()
            .is_some_and(|ledgers| ledgers.active_wallet(rail, address, time))
    }

    /// Whether `event` is a recovery preparation of its withdrawal at `time` (plan 1zs R1x).
    pub(crate) fn recovery_preparation(
        &self,
        event: &CustodyEvent,
        time: UtcMicros,
    ) -> Result<bool, WriterError> {
        self.custody()?.recovery_preparation(event, time)
    }

    /// The open batch's rule version, the market limits in force, and those waiting for the
    /// next batch to open (record format 2, section 9).
    pub(crate) fn markets(&self) -> Markets {
        Markets {
            rule_version: self.open_version,
            in_force: self.ledgers.as_ref().and_then(Ledgers::markets),
            next: self.ledgers.as_ref().and_then(Ledgers::markets_next),
            at: self.markets_at,
            account_open_max: None,
        }
    }

    /// Checks section 4's conservation equation under record format 2.
    pub(crate) fn conserved(&self) -> Result<(), WriterError> {
        self.ledgers
            .as_ref()
            .map_or(Ok(()), |l| l.conserved(self.engine.ledger().fee_account()))
    }

    fn custody(&self) -> Result<&Ledgers, WriterError> {
        self.ledgers
            .as_ref()
            .ok_or_else(|| WriterError::refused("a custody record before record format 2"))
    }

    /// Refuses, typed [`Reason::Mainnet`], a request a mainnet journal does not take: the
    /// faucet, since a mainnet journal pays out no free money, and a modify, whose replacement
    /// is a new order that a queued modify would place after a rail closes (plan 1zn section 5).
    fn refuse_on_mainnet(&self) -> Result<(), WriterError> {
        if self.ledgers.as_ref().is_some_and(Ledgers::is_pilot_rules) {
            return Err(WriterError::refused_as(
                Reason::Mainnet,
                "a mainnet journal takes no faucet claim and no modify",
            ));
        }
        Ok(())
    }

    /// Writes `deposit_address` binding the address to the account on the rail (record format
    /// 2, section 4), or answers the first record of a repeat. A refusal changes nothing.
    pub(crate) fn address(
        &mut self,
        tx: &mut Tx,
        account: AccountId,
        rail: &str,
        address: &str,
    ) -> Result<Position, WriterError> {
        if !self.engine.has_account(account) {
            return Err(WriterError::refused("no such account"));
        }
        if let Some(first) = self.custody()?.check_address(account, rail, address)? {
            return Ok(first);
        }
        if self.custody()?.is_pilot_rules() {
            return Err(WriterError::refused(crate::ledgers::SEAT_SIGNED));
        }
        let position = tx
            .push(
                Some(account),
                Body::Custody(CustodyEvent::DepositAddress {
                    rail: rail.to_owned(),
                    address: address.to_owned(),
                }),
            )
            .map_err(WriterError::refused)?;
        if let Some(ledgers) = self.ledgers.as_mut() {
            ledgers.bind(account, rail, address, position);
        }
        Ok(position)
    }

    /// Writes a pilot-rules `deposit_address` (plan 1zr section 4, "Address bindings"): the
    /// account's address on the rail with its index and both operators' signatures, whose nonce
    /// joins the signed kinds' nonce set. A refusal changes nothing.
    pub(crate) fn signed_address(
        &mut self,
        tx: &mut Tx,
        account: AccountId,
        event: CustodyEvent,
    ) -> Result<Position, WriterError> {
        let zr = crate::ledgers::zr_of(&event)
            .filter(|zr| zr.kind() == "deposit_address")
            .ok_or_else(|| WriterError::refused("not a pilot-rules deposit address"))?;
        let (rail, address, index) = crate::ledgers::zr_address(zr)?;
        if !self.engine.has_account(account) {
            return Err(WriterError::refused("no such account"));
        }
        let mut next = self
            .ledgers
            .clone()
            .ok_or_else(|| WriterError::refused("a custody record before record format 2"))?;
        if !next.is_pilot_rules() {
            return Err(WriterError::refused(
                "pilot records require a pilot-rules journal: a pilot-rules kind is refused in a test journal",
            ));
        }
        if next.check_address(account, &rail, &address)?.is_some() {
            return Err(WriterError::refused(
                "a second deposit_address of a bound address",
            ));
        }
        next.check_seat_index(&rail, index)?;
        let hash = next.pilot_hash()?;
        next.consume_seat_signature(&event, hash, tx.chain.head().position.generation(), account)
            .map_err(|e| WriterError::refused(format!("{}: {e}", crate::ledgers::SEAT_SIGNED)))?;
        let position = tx
            .push(Some(account), Body::Custody(event))
            .map_err(WriterError::refused)?;
        next.bind(account, &rail, &address, position);
        self.ledgers = Some(next);
        Ok(position)
    }

    /// Writes `house_address` for the rail's asset, or answers the first record of a repeat.
    pub(crate) fn house_address(
        &mut self,
        tx: &mut Tx,
        rail: &str,
        address: &str,
    ) -> Result<Position, WriterError> {
        if self.custody()?.is_pilot_rules() {
            return Err(WriterError::refused(
                "mainnet house addresses require operator signatures",
            ));
        }
        if let Some(first) = self.custody()?.check_house_address(rail, address)? {
            return Ok(first);
        }
        let asset = rail_asset(rail).ok_or_else(|| WriterError::refused("an unknown asset"))?;
        let position = tx
            .push(
                Some(ledger_id(Ledger::House, asset)),
                Body::Custody(CustodyEvent::HouseAddress {
                    rail: rail.to_owned(),
                    address: address.to_owned(),
                    asset,
                }),
            )
            .map_err(WriterError::refused)?;
        if let Some(ledgers) = self.ledgers.as_mut() {
            ledgers.add_house_address(rail, address, position);
        }
        Ok(position)
    }

    /// Checks a credit's policy before it is written: no credit on a paused asset's rail, and
    /// none on a paused or closing rail (spec 1m section 5).
    fn credit_policy(&self, rail: &str, kind: Kind) -> Result<(), WriterError> {
        if matches!(kind, Kind::Credited(..))
            && rail_asset(rail).is_some_and(|a| self.custody().is_ok_and(|l| l.paused(a)))
        {
            return Err(WriterError::refused("a credit on a paused asset's rail"));
        }
        if let Kind::Credited(account, _) = kind {
            self.custody()?.credit_gate(account, rail)?;
        }
        Ok(())
    }

    /// Journals where a transfer on the rail went, with the balance it moves (record format 2,
    /// section 4, "Deposits"), or answers the first record of a repeat. A refusal changes
    /// nothing.
    pub(crate) fn credit(
        &mut self,
        tx: &mut Tx,
        rail: &str,
        identity: Identity,
        block: Block,
    ) -> Result<Position, WriterError> {
        self.credit_with(tx, rail, identity, block, None, None)
    }

    /// Journals a mainnet transfer's disposition with the transfer's `origin`, which the
    /// writer records on a `deposit_credited` or `deposit_suspense` (record format 2, section 4,
    /// "Origin"), or answers the live record of a repeat. A refusal changes nothing.
    pub(crate) fn credit_from(
        &mut self,
        tx: &mut Tx,
        rail: &str,
        identity: Identity,
        block: Block,
        origin: &[Option<String>],
    ) -> Result<Position, WriterError> {
        self.credit_with(tx, rail, identity, block, None, Some(origin))
    }

    fn credit_with(
        &mut self,
        tx: &mut Tx,
        rail: &str,
        identity: Identity,
        block: Block,
        claimed: Option<&CustodyEvent>,
        origin: Option<&[Option<String>]>,
    ) -> Result<Position, WriterError> {
        let new = match self
            .custody()?
            .classify(rail, &identity, block, origin, tx.time)?
        {
            Classified::Repeat(first) => return Ok(first),
            Classified::New(new) => new,
        };
        if new.origin.is_some()
            && claimed
                .is_some_and(|claimed| !claimed_deposit(claimed, rail, &identity, block, &new))
        {
            return Err(WriterError::refused(
                "a deposit record that does not carry its classified disposition",
            ));
        }
        self.credit_policy(rail, new.kind)?;
        let (account, plain) =
            deposit_event(new.kind, rail.to_owned(), block, &identity, new.occurrence);
        let event = match new.origin.as_ref() {
            Some(origin) => CustodyEvent::Pilot(Box::new(fbx_journal::PilotEvent::Deposit {
                base: Box::new(claimed.cloned().unwrap_or(plain)),
                origin: origin.clone(),
            })),
            None => plain,
        };
        let position = tx
            .push(account, Body::Custody(event))
            .map_err(WriterError::refused)?;
        if let Kind::Credited(user, asset) = new.kind {
            let before = self.funds([user]);
            let amount = units(&identity).ok_or_else(|| {
                WriterError::unexpected("a credit past 2^126 that admission took")
            })?;
            credit_user(&mut self.engine, user, asset, amount, "a deposit credit")?;
            self.balances(&before, tx, false)?;
        }
        let kind = new.kind;
        let ledgers = self
            .ledgers
            .as_mut()
            .ok_or_else(|| WriterError::unexpected("no custody state"))?;
        ledgers
            .dispose(rail, identity, new, block, position, utc_day(tx.time))
            .map_err(WriterError::after_change)?;
        match kind {
            Kind::Suspense(_, asset) => {
                tx.push(
                    Some(ledger_id(Ledger::Suspense, asset)),
                    house_balance(asset, ledgers.suspense(asset)),
                )?;
            }
            Kind::House(asset) => {
                tx.push(
                    Some(ledger_id(Ledger::House, asset)),
                    house_balance(asset, ledgers.house(asset)),
                )?;
            }
            Kind::Credited(..) | Kind::Foreign | Kind::Quarantined(..) => {}
        }
        Ok(position)
    }

    pub(crate) fn key_event(
        &mut self,
        tx: &mut Tx,
        account: AccountId,
        event: CustodyEvent,
    ) -> Result<Position, WriterError> {
        let mut next = self
            .ledgers
            .clone()
            .ok_or_else(|| WriterError::refused("a key record before record format 2"))?;
        let mut probe = Tx::new(tx.chain.clone(), tx.time);
        let at = probe
            .push(Some(account), Body::Custody(event.clone()))
            .map_err(WriterError::refused)?;
        if let Some(first) = next.key_event(account, &event, at)? {
            return Ok(first);
        }
        tx.push(Some(account), Body::Custody(event))
            .map_err(WriterError::refused)?;
        self.ledgers = Some(next);
        Ok(at)
    }

    /// Writes a `house_adjusted` and the house's balance (record format 2, section 4). A
    /// refusal changes nothing and writes nothing.
    pub(crate) fn adjust_house(
        &mut self,
        tx: &mut Tx,
        event: CustodyEvent,
    ) -> Result<(), WriterError> {
        let mut next = self
            .ledgers
            .clone()
            .ok_or_else(|| WriterError::refused("a house_adjusted before record format 2"))?;
        let asset = next.adjust(&event, tx.chain.head().position.generation())?;
        let house = Some(ledger_id(Ledger::House, asset));
        tx.push(house, Body::Custody(event))
            .map_err(WriterError::refused)?;
        tx.push(house, house_balance(asset, next.house(asset)))
            .map_err(WriterError::refused)?;
        self.ledgers = Some(next);
        Ok(())
    }

    /// Writes `limits_changed` alone in its transaction, once both operators' signatures, its
    /// nonce and its limits pass (record format 2, section 4).
    pub(crate) fn change_limits(
        &mut self,
        tx: &mut Tx,
        event: CustodyEvent,
    ) -> Result<(), WriterError> {
        let mut next = self
            .ledgers
            .clone()
            .ok_or_else(|| WriterError::refused("a limits_changed before record format 2"))?;
        next.change_limits(&event, tx.chain.head().position.generation())?;
        let at = tx
            .push(None, Body::Custody(event))
            .map_err(WriterError::refused)?;
        let before = self.markets();
        self.ledgers = Some(next);
        if self.markets() != before {
            self.markets_at = Some(at);
        }
        Ok(())
    }

    /// Writes `custody_cursor` (record format 2, section 4), or answers the first record of a
    /// repeat. A refusal changes nothing.
    pub(crate) fn cursor(
        &mut self,
        tx: &mut Tx,
        rail: &str,
        feed: Feed,
        position: Block,
    ) -> Result<Position, WriterError> {
        if let Some(first) = self.custody()?.cursor_check(rail, feed, position)? {
            return Ok(first);
        }
        let at = tx
            .push(
                None,
                Body::Custody(CustodyEvent::CustodyCursor {
                    rail: rail.to_owned(),
                    feed,
                    position,
                }),
            )
            .map_err(WriterError::refused)?;
        self.ledgers_mut()?.cursor_moved(rail, feed, position, at);
        Ok(at)
    }

    /// Allocates the asset's cut at the head `at` (record format 2, section 5, `cut`).
    pub(crate) fn cut(&mut self, asset: Asset, at: Position) -> Result<Cut, WriterError> {
        self.ledgers
            .as_mut()
            .ok_or_else(|| WriterError::refused("a cut before record format 2"))?
            .cut(asset, at)
    }

    /// Writes the `reconciliation` of `reading` against the asset's outstanding cut (record
    /// format 2, section 5, `reconcile`). A refusal changes nothing.
    pub(crate) fn reconcile(
        &mut self,
        tx: &mut Tx,
        asset: Asset,
        cut: Position,
        reading: ChainReading,
    ) -> Result<Position, WriterError> {
        let event = self.custody()?.reconcile_check(asset, cut, reading)?;
        self.write_reconciliation(tx, asset, event)
    }

    /// Writes a journaled `reconciliation` again, checking its cut against the sums the replay
    /// keeps, since a replay holds no outstanding pair (record format 2, section 4).
    pub(crate) fn reconcile_again(
        &mut self,
        tx: &mut Tx,
        event: &CustodyEvent,
    ) -> Result<(), WriterError> {
        let CustodyEvent::Reconciliation { asset, cut, .. } = event else {
            return Err(WriterError::unexpected("not a reconciliation"));
        };
        let owed_at = self
            .sums
            .as_ref()
            .and_then(|s| s.get(asset))
            .and_then(|s| s.get(&cut.seq()))
            .filter(|(generation, _)| *generation == cut.generation())
            .map(|(_, sum)| *sum);
        let asset = self.custody()?.reconciliation_check(event, owed_at)?;
        self.write_reconciliation(tx, asset, event.clone())
            .map(|_| ())
    }

    fn write_reconciliation(
        &mut self,
        tx: &mut Tx,
        asset: Asset,
        event: CustodyEvent,
    ) -> Result<Position, WriterError> {
        let CustodyEvent::Reconciliation {
            cut, difference, ..
        } = event
        else {
            return Err(WriterError::unexpected("not a reconciliation"));
        };
        let at = tx
            .push(None, Body::Custody(event))
            .map_err(WriterError::refused)?;
        self.ledgers_mut()?.reconciled(asset, cut, difference, at);
        if let Some(sums) = self.sums.as_mut() {
            sums.remove(&asset);
        }
        Ok(at)
    }

    /// A `snapshot` record ends every outstanding cut (record format 2, section 4); a replay
    /// keeps its sums only from it on.
    pub(crate) fn snapshotted(&mut self) {
        if let Some(ledgers) = self.ledgers.as_mut() {
            ledgers.end_cuts();
        }
        if self.sums.is_some() {
            self.sums = Some(BTreeMap::new());
        }
    }

    /// K(state): the batches a live order, the sealed batch and the orders it seals, and the
    /// rotation numbers name (spec 001zz section 5, S2).
    pub(crate) fn kept_batches(&self) -> BTreeSet<u64> {
        let mut keep = BTreeSet::new();
        for batch in self.engine.live_batches().flatten() {
            keep.insert(batch.get());
        }
        for (_, batch) in self.engine.rotation().entries() {
            keep.insert(batch.get());
        }
        if let Some(batch) = self.engine.sealed_batch() {
            keep.insert(batch.get());
        }
        for order in self.engine.sealed_orders() {
            keep.insert(order.batch.get());
        }
        keep
    }

    /// Switches the book to encoding 5: pruned from now on and keeping only K's batches.
    /// Applying the switch to a book that is already pruned changes nothing (spec 001zz
    /// section 5, S2).
    pub(crate) fn switch_pruned(&mut self) {
        self.switch_pruned_with(&mut || {});
    }

    /// [`Book::switch_pruned`], calling `halfway` once half of the batches outside K are gone.
    pub(crate) fn switch_pruned_with(&mut self, halfway: &mut (dyn FnMut() + Send)) {
        self.pruned = true;
        let keep = self.kept_batches();
        let gone: Vec<u64> = self
            .batches
            .keys()
            .copied()
            .filter(|b| !keep.contains(b))
            .collect();
        let half = gone.len() / 2;
        for (n, batch) in gone.into_iter().enumerate() {
            if n == half {
                halfway();
            }
            self.batches.remove(&batch);
        }
    }

    /// The batch entries the book holds.
    pub(crate) fn batches_held(&self) -> usize {
        self.batches.len()
    }

    /// After the switch, drops every batch K does not name.
    fn prune(&mut self) {
        if !self.pruned {
            return;
        }
        let keep = self.kept_batches();
        self.batches.retain(|b, _| keep.contains(b));
    }

    /// Keeps each asset's U + S + H + F at `at`, the last record of a transaction a replay wrote
    /// again; outside a replay, or before record format 2, it keeps nothing.
    pub(crate) fn note_sums(&mut self, at: Position) -> Result<(), WriterError> {
        let (Some(sums), Some(ledgers)) = (self.sums.as_mut(), self.ledgers.as_ref()) else {
            return Ok(());
        };
        for asset in [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt] {
            sums.entry(asset)
                .or_default()
                .insert(at.seq(), (at.generation(), ledgers.owed(asset)?));
        }
        Ok(())
    }

    /// The answer and record of a client order id already used.
    pub(crate) fn cached(&self, account: AccountId, client_id: u64) -> Option<(Answer, Position)> {
        let answer = self.engine.remembered(account, client_id)?.clone();
        let position = *self.placed.get(&(account, client_id))?;
        Some((answer, position))
    }

    pub(crate) fn open(&self, account: AccountId, order: OrderId) -> Option<OpenOrder> {
        self.engine
            .open_orders(account)
            .into_iter()
            .find(|o| o.id == order)
    }

    pub(crate) const fn last_clear(&self) -> Option<(Price, UtcMicros)> {
        self.last_clear
    }

    pub(crate) const fn last_scheduled(&self) -> Option<UtcMicros> {
        self.last_scheduled
    }

    pub(crate) fn check_scheduled(&self, scheduled: UtcMicros) -> Result<(), WriterError> {
        if self.last_scheduled.is_some_and(|last| scheduled <= last) {
            return Err(WriterError::out_of_order(
                "a scheduled time not after the last one",
            ));
        }
        if self.recovered_at.is_some_and(|at| scheduled < at) {
            return Err(WriterError::out_of_order(
                "a scheduled time before the region-loss recovery",
            ));
        }
        Ok(())
    }

    pub(crate) const fn resume(&self) -> Resume {
        match (self.recovered_at, self.last_scheduled, self.launched_at) {
            (Some(at), _, _) => Resume::Recovered(at),
            (None, None, Some(at)) => Resume::Launched(at),
            (None, Some(last), _) => Resume::After(last),
            (None, None, None) => Resume::Fresh,
        }
    }

    pub(crate) fn launched(&mut self, at: UtcMicros) {
        self.launched_at = Some(at);
        self.note_record_time(at);
    }

    pub(crate) fn recovered(
        &mut self,
        at: UtcMicros,
        position: fbx_journal::Position,
    ) -> Result<(), WriterError> {
        if let Some(ledgers) = self.ledgers.as_mut() {
            ledgers.recover_inventory(position.generation())?;
            ledgers.region_loss_paused(position);
        }
        self.recovered_at = Some(at);
        Ok(())
    }

    pub(crate) fn skipped(
        &mut self,
        tx: &mut Tx,
        scheduled: UtcMicros,
        reason: SkipReason,
    ) -> Result<(), WriterError> {
        if reason == SkipReason::MarketHalted
            && !self.ledgers.as_ref().is_some_and(|l| {
                l.is_pilot_rules() && l.switch_stop(fbx_journal::KillSwitch::MarketHalt).is_some()
            })
        {
            return Err(WriterError::refused(
                "a market_halted skip is taken only in a pilot-rules journal while market_halt is on",
            ));
        }
        tx.push(None, Body::SealSkipped { scheduled, reason })?;
        self.last_scheduled = Some(scheduled);
        self.recovered_at = None;
        Ok(())
    }

    pub(crate) const fn is_sealed(&self) -> bool {
        self.engine.is_sealed()
    }

    fn funds(&self, accounts: impl IntoIterator<Item = AccountId>) -> BTreeMap<AccountId, Holding> {
        accounts
            .into_iter()
            .map(|a| {
                (
                    a,
                    Holding {
                        funds: self.engine.ledger().funds(a),
                        owed: self.debts(a),
                        held: self.holds(a),
                    },
                )
            })
            .collect()
    }

    /// What the account holds for withdrawals in BTC and in USDT (record format 2, section 3,
    /// "Holds").
    fn holds(&self, account: AccountId) -> [u128; 2] {
        self.ledgers.as_ref().map_or([0, 0], |l| {
            [l.held(account, Asset::Btc), l.held(account, Asset::Usdt)]
        })
    }

    /// What the account owes in BTC and in USDT (record format 2, section 3, "Debt").
    fn debts(&self, account: AccountId) -> [u128; 2] {
        self.ledgers.as_ref().map_or([0, 0], |l| {
            [l.debt(account, Asset::Btc), l.debt(account, Asset::Usdt)]
        })
    }

    /// Pays the account's debts from its free funds, as every credit into `available` must
    /// first, and keeps its freeze in step with what it still owes.
    fn repay(&mut self, account: AccountId) -> Result<(), WriterError> {
        let Some(ledgers) = self.ledgers.as_mut() else {
            return Ok(());
        };
        for asset in [Asset::Btc, Asset::Usdt] {
            let owed = ledgers.debt(account, asset);
            if owed == 0 {
                continue;
            }
            let paid = take_user(&mut self.engine, account, asset, owed, "a repayment")?;
            ledgers.set_debt(account, asset, owed.saturating_sub(paid));
        }
        self.engine.set_frozen(account, ledgers.owes(account));
        Ok(())
    }

    /// Writes one balance record per changed asset of each account, by account, then BTC before
    /// USDT (asset ids rising). `book` says whether the cause names the book: a faucet claim and a
    /// cancel-all's immediate cancellations do not (record format 1, section 6). Under record
    /// format 2 each is that format's balance, with `held` (record format 2, section 2).
    fn balances(
        &mut self,
        before: &BTreeMap<AccountId, Holding>,
        tx: &mut Tx,
        book: bool,
    ) -> Result<(), WriterError> {
        for (account, old) in before {
            self.repay(*account)?;
            let new = Holding {
                funds: self.engine.ledger().funds(*account),
                owed: self.debts(*account),
                held: self.holds(*account),
            };
            for asset in [Asset::Btc, Asset::Usdt] {
                let (was, was_reserved, was_held) = old.side(asset)?;
                let (is, reserved, now_held) = new.side(asset)?;
                if (was, was_reserved, was_held) == (is, reserved, now_held) {
                    continue;
                }
                let body = balance(tx.chain.format(), asset, is, now_held, reserved, book)?;
                tx.push(Some(*account), body)?;
                if let Some(ledgers) = self.ledgers.as_mut() {
                    let by = held(is, now_held, reserved)?
                        .checked_sub(held(was, was_held, was_reserved)?)
                        .ok_or_else(|| WriterError::unexpected("a balance out of range"))?;
                    ledgers.moved(asset, by)?;
                }
            }
        }
        Ok(())
    }

    /// The writer's request call (spec 1o section 2, "Request"): the rules of the call that
    /// replay does not apply, then [`Self::request_withdrawal`]. A `client_id` the account used
    /// with the same `rail`, `to` and `amount` answers the first record and one used with other
    /// terms is refused, whatever the state is now; then a request on a paused asset is refused.
    /// A refusal changes nothing.
    pub(crate) fn ask_withdrawal(
        &mut self,
        tx: &mut Tx,
        account: AccountId,
        rail: &str,
        to: &str,
        amount: u128,
        client_id: u64,
    ) -> Result<Position, WriterError> {
        let ledgers = self.custody()?;
        if let Some(first) = ledgers.reuse_check(account, client_id, rail, to, amount)? {
            return Ok(first);
        }
        if rail_asset(rail).is_some_and(|a| ledgers.paused(a)) {
            return Err(WriterError::refused_as(
                Reason::Paused,
                "a request while withdrawals of the asset are paused",
            ));
        }
        self.request_withdrawal(tx, account, rail, to, amount, client_id)
    }

    /// Writes `withdrawal_requested` and the account's balance with the hold: `amount` moves
    /// from the account's `available` to its `held` (record format 2, sections 3 and 4). The id
    /// is the record's sequence number; a repeated `client_id` answers the first record and
    /// writes nothing. An account the engine does not hold has nothing available. A refusal
    /// changes nothing.
    pub(crate) fn request_withdrawal(
        &mut self,
        tx: &mut Tx,
        account: AccountId,
        rail: &str,
        to: &str,
        amount: u128,
        client_id: u64,
    ) -> Result<Position, WriterError> {
        if let Some(first) = self.custody()?.requested_at(account, client_id) {
            return Ok(first);
        }
        if self.custody()?.is_pilot_rules() && self.custody()?.rail_expired(rail, tx.time) {
            return Err(WriterError::refused_as(
                Reason::Limit,
                "a request on a rail with an expired attempt",
            ));
        }
        if ledger_of(account).is_some() {
            return Err(WriterError::refused("a withdrawal by no user's account"));
        }
        if self.custody()?.is_pilot_rules() && !self.custody()?.active_wallet(rail, to, tx.time) {
            return Err(WriterError::refused_as(
                Reason::NotOwnerWallet,
                "a withdrawal to an inactive owner wallet",
            ));
        }
        let known = self.engine.has_account(account);
        let available = match rail_asset(rail) {
            _ if !known => 0,
            Some(Asset::Btc) => self.engine.funds(account).btc_available,
            Some(Asset::Usdt) => self.engine.funds(account).usdt_available,
            Some(Asset::Eth | Asset::Trx) | None => 0,
        };
        let day = utc_day(tx.time);
        let asset = self
            .custody()?
            .request_check(account, rail, amount, client_id, day, available)?;
        if !known {
            return Err(WriterError::refused_as(
                Reason::Insufficient,
                "a withdrawal by an account that holds nothing yet",
            ));
        }
        let event = CustodyEvent::WithdrawalRequested {
            rail: rail.to_owned(),
            to: to.to_owned(),
            amount,
            fee: 0,
            client_id,
        };
        let position = tx
            .push(Some(account), Body::Custody(event.clone()))
            .map_err(WriterError::refused)?;
        let before = self.funds([account]);
        let taken = take_user(
            &mut self.engine,
            account,
            asset,
            amount,
            "a withdrawal hold",
        )?;
        if taken != amount {
            return Err(WriterError::unexpected(
                "a hold above the account's available",
            ));
        }
        self.ledgers
            .as_mut()
            .ok_or_else(|| WriterError::unexpected("no custody state"))?
            .requested(account, &event, day, position)?;
        self.balances(&before, tx, false)?;
        Ok(position)
    }

    /// Writes `withdrawal_prepared`, an attempt of a withdrawal, under the withdrawal's account
    /// (record format 2, section 4); a repeat of its (id, attempt) answers the first record and
    /// writes nothing. No money moves. A refusal changes nothing.
    pub(crate) fn prepare(
        &mut self,
        tx: &mut Tx,
        event: &CustodyEvent,
    ) -> Result<Position, WriterError> {
        if self.custody()?.recovery_preparation(event, tx.time)? {
            return Err(WriterError::refused(RECOVERY_ALONE));
        }
        self.prepare_inner(tx, event, None)
    }

    /// Writes a recovery preparation and its final completion together (plan 1zs R1x): an
    /// expired send or bump read from the chain while its rail is paused, journaled with the
    /// completion that ends the withdrawal, so no reader sees bytes that are not final.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, unless `event` is a recovery preparation R1x takes and
    /// `landing` is that attempt's completion.
    pub(crate) fn prepare_recovery(
        &mut self,
        tx: &mut Tx,
        event: &CustodyEvent,
        landing: Landing,
    ) -> Result<Position, WriterError> {
        if !self.custody()?.recovery_preparation(event, tx.time)? {
            return Err(WriterError::refused("not a recovery preparation"));
        }
        self.prepare_inner(tx, event, Some(RecoveryFinal::Completion(landing, None)))
    }

    /// Writes a recovery preparation and its final completion with its receipt gas together, as
    /// an ordinary Ethereum completion of a pilot-rules journal carries it (plan 1zs R1x; plan
    /// 1zzc, recovery form (a) on Ethereum): the hold leaves as paid and the ETH house pays the
    /// gas once.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, unless `event` is a recovery preparation R1x takes and
    /// `landing` with `gas` is that attempt's final completion.
    pub(crate) fn prepare_recovery_with_gas(
        &mut self,
        tx: &mut Tx,
        event: &CustodyEvent,
        landing: Landing,
        gas: Gas,
    ) -> Result<Position, WriterError> {
        if !self.custody()?.recovery_preparation(event, tx.time)? {
            return Err(WriterError::refused("not a recovery preparation"));
        }
        self.prepare_inner(
            tx,
            event,
            Some(RecoveryFinal::Completion(landing, Some(gas))),
        )
    }

    /// Writes a recovery preparation of an `ambiguous` Ethereum withdrawal's mined, reverted
    /// signature and its final failed execution together (plan 1zzc, recovery form (b)): the gas
    /// leaves the ETH house once and the withdrawal stays `ambiguous`, its nonce consumed.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, unless `event` is a recovery preparation R1x takes and
    /// `landing` with `gas` is that attempt's failed execution.
    pub(crate) fn prepare_recovery_executed(
        &mut self,
        tx: &mut Tx,
        event: &CustodyEvent,
        landing: Landing,
        gas: Gas,
    ) -> Result<Position, WriterError> {
        if !self.custody()?.recovery_preparation(event, tx.time)? {
            return Err(WriterError::refused("not a recovery preparation"));
        }
        self.prepare_inner(tx, event, Some(RecoveryFinal::Execution(landing, gas)))
    }

    /// Writes a custody call of a recovery and its final outcome `then` (plan 1zzc section 15):
    /// a call whose preparation the journal holds is answered by [`Self::recovery_repeat`],
    /// any other is written as [`Self::prepare_recovery`], [`Self::prepare_recovery_with_gas`]
    /// or [`Self::prepare_recovery_executed`] writes it, the last only for an `ambiguous`
    /// withdrawal. Replay calls those three, never this.
    ///
    /// # Errors
    ///
    /// Refused, writing nothing, on a test-rules journal, for a final outcome of another attempt
    /// than the preparation's ([`RECOVERY_OTHER_ATTEMPT`]), as those three refuse, for a failed
    /// execution of a withdrawal
    /// that is not `ambiguous` ([`RECOVERY_EXECUTED_AMBIGUOUS`]), and for a journaled
    /// preparation called with other terms or another final outcome.
    pub(crate) fn recover(
        &mut self,
        tx: &mut Tx,
        event: &CustodyEvent,
        then: RecoveryFinal,
    ) -> Result<Position, WriterError> {
        if !self.custody()?.terms().is_pilot_rules() {
            return Err(WriterError::refused(
                "pilot records require a pilot-rules journal: a pilot-rules kind is refused in a test journal",
            ));
        }
        let (RecoveryFinal::Completion(landing, _) | RecoveryFinal::Execution(landing, _)) = then;
        if preparation_id(event).is_some_and(|(_, attempt)| attempt != landing.attempt) {
            return Err(WriterError::refused(RECOVERY_OTHER_ATTEMPT));
        }
        if let Some(first) = self.recovery_repeat(event, then)? {
            return Ok(first);
        }
        match then {
            RecoveryFinal::Completion(landing, None) => self.prepare_recovery(tx, event, landing),
            RecoveryFinal::Completion(landing, Some(gas)) => {
                self.prepare_recovery_with_gas(tx, event, landing, gas)
            }
            RecoveryFinal::Execution(landing, gas) => {
                if let Some((id, _)) = preparation_id(event)
                    && !self.custody()?.operation_ambiguous(id)?
                {
                    return Err(WriterError::refused(RECOVERY_EXECUTED_AMBIGUOUS));
                }
                self.prepare_recovery_executed(tx, event, landing, gas)
            }
        }
    }

    /// The journaled preparation a repeated recovery call answers (plan 1zzc section 15): `None`
    /// when the journal holds no preparation of the call's attempt; its position when it holds
    /// one with the call's terms whose live completion, or live failed execution, is `then` with
    /// the same fields and gas. Changes nothing.
    ///
    /// # Errors
    ///
    /// Refuses a stale fence, other terms, and a final outcome that is not the attempt's live
    /// one.
    fn recovery_repeat(
        &self,
        event: &CustodyEvent,
        then: RecoveryFinal,
    ) -> Result<Option<Position>, WriterError> {
        let CustodyEvent::Pilot(pilot) = event else {
            return Ok(None);
        };
        let fbx_journal::PilotEvent::Prepared { base, fence } = pilot.as_ref() else {
            return Ok(None);
        };
        let CustodyEvent::WithdrawalPrepared { id, attempt, .. } = base.as_ref() else {
            return Ok(None);
        };
        let custody = self.custody()?;
        let Some(first) = custody.preparation_of(*id, *attempt) else {
            return Ok(None);
        };
        custody.check_fence(*fence)?;
        custody.prepare_repeat_check(event)?;
        let outcome = match then {
            RecoveryFinal::Completion(landing, None) => {
                custody.refuse_without_gas(*id, crate::ledgers::GAS_NEEDED)?;
                custody.complete_check(*id, landing)?
            }
            RecoveryFinal::Completion(landing, Some(gas)) => {
                custody.complete_gas_check(*id, landing, gas)?
            }
            RecoveryFinal::Execution(landing, gas) => custody.execution_check(*id, landing, gas)?,
        };
        match outcome {
            Outcomes::Repeat(_) => Ok(Some(first)),
            Outcomes::New(..) => Err(WriterError::refused(RECOVERY_REPEAT)),
        }
    }

    fn prepare_inner(
        &mut self,
        tx: &mut Tx,
        event: &CustodyEvent,
        then: Option<RecoveryFinal>,
    ) -> Result<Position, WriterError> {
        let base = match event {
            CustodyEvent::Pilot(pilot) => match pilot.as_ref() {
                fbx_journal::PilotEvent::Prepared { base, fence } => {
                    self.custody()?.check_fence(*fence)?;
                    base.as_ref()
                }
                fbx_journal::PilotEvent::Kind(_)
                | fbx_journal::PilotEvent::Deposit { .. }
                | fbx_journal::PilotEvent::HouseAddress { .. }
                | fbx_journal::PilotEvent::Zr(_)
                | fbx_journal::PilotEvent::Authorized { .. } => {
                    return Err(WriterError::refused("not a withdrawal_prepared"));
                }
            },
            _ if self.custody()?.is_pilot_rules() => {
                return Err(WriterError::refused("mainnet preparation requires a fence"));
            }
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
            | CustodyEvent::KeyCreated { .. }
            | CustodyEvent::KeyScopesChanged { .. }
            | CustodyEvent::KeyRevoked { .. }
            | CustodyEvent::Reconciliation { .. } => event,
        };
        let CustodyEvent::WithdrawalPrepared {
            id, attempt, kind, ..
        } = base
        else {
            return Err(WriterError::refused("not a withdrawal_prepared"));
        };
        let mut next = self.custody()?.clone();
        next.inventory_tick(tx.time);
        let account = match next.prepare_check(*id, *attempt, *kind)? {
            Step::Repeat(first) => {
                next.prepare_repeat_check(event)?;
                return Ok(first);
            }
            Step::New(account) => account,
        };
        next.prepare_event_check(event, tx.time)?;
        let position = tx
            .push(Some(account), Body::Custody(event.clone()))
            .map_err(WriterError::refused)?;
        next.prepared(event, position)?;
        let probed = match recovery_final(&next, *id, then)? {
            Some((account, last)) => {
                let mut probe = Tx::new(tx.chain.clone(), tx.time);
                probe
                    .push(Some(account), Body::Custody(last))
                    .map_err(WriterError::refused)?;
                probe.records
            }
            None => Vec::new(),
        };
        let at = tx.records.len();
        self.ledgers = Some(next);
        match then {
            None => {}
            Some(RecoveryFinal::Completion(landing, None)) => {
                self.complete(tx, *id, landing)
                    .map_err(WriterError::after_change)?;
            }
            Some(RecoveryFinal::Completion(landing, Some(gas))) => {
                self.complete_with_gas(tx, *id, landing, gas)
                    .map_err(WriterError::after_change)?;
            }
            Some(RecoveryFinal::Execution(landing, gas)) => {
                self.execute(tx, *id, landing, gas)
                    .map_err(WriterError::after_change)?;
            }
        }
        debug_assert_eq!(
            tx.records.get(at),
            probed.first(),
            "a recovery preparation journals the final record its probe built"
        );
        Ok(position)
    }

    /// Writes `withdrawal_sent` for the newest prepared attempt not yet sent (record format 2,
    /// section 4); a repeat answers the first record and writes nothing. A refusal changes
    /// nothing.
    pub(crate) fn send(
        &mut self,
        tx: &mut Tx,
        id: u64,
        attempt: u64,
        txid: [u8; 32],
    ) -> Result<Position, WriterError> {
        let account = match self.custody()?.sent_check(id, attempt, &txid)? {
            Step::Repeat(first) => return Ok(first),
            Step::New(account) => account,
        };
        let position = tx
            .push(
                Some(account),
                Body::Custody(CustodyEvent::WithdrawalSent { id, attempt, txid }),
            )
            .map_err(WriterError::refused)?;
        self.ledgers
            .as_mut()
            .ok_or_else(|| WriterError::unexpected("no custody state"))?
            .sent(id, attempt, position)?;
        Ok(position)
    }

    /// Writes `withdrawal_broadcast`, one record per broadcast of a prepared attempt on the test
    /// rails and per change of the newest result on mainnet (record format 2, section 4). A
    /// refusal changes nothing.
    pub(crate) fn broadcast(
        &mut self,
        tx: &mut Tx,
        id: u64,
        attempt: u64,
        result: BroadcastResult,
        reason: Option<String>,
    ) -> Result<Position, WriterError> {
        let account = self.custody()?.broadcast_check(id, attempt)?;
        if let Some(position) = self.custody()?.broadcast_retry(id, attempt, result) {
            return Ok(position);
        }
        let position = tx
            .push(
                Some(account),
                Body::Custody(CustodyEvent::WithdrawalBroadcast {
                    id,
                    attempt,
                    result,
                    reason: reason.clone(),
                }),
            )
            .map_err(WriterError::refused)?;
        self.ledgers
            .as_mut()
            .ok_or_else(|| WriterError::unexpected("no custody state"))?
            .broadcast(id, attempt, result, reason, position)?;
        Ok(position)
    }

    fn ledgers_mut(&mut self) -> Result<&mut Ledgers, WriterError> {
        self.ledgers
            .as_mut()
            .ok_or_else(|| WriterError::unexpected("no custody state"))
    }

    /// Writes the fee coin's house balance after an outcome moved its network fee.
    fn house_block(&mut self, tx: &mut Tx, s: Settles) -> Result<(), WriterError> {
        let house = self.ledgers_mut()?.house(s.coin);
        tx.push(
            Some(ledger_id(Ledger::House, s.coin)),
            house_balance(s.coin, house),
        )?;
        Ok(())
    }

    /// Writes `withdrawal_completed` for an attempt final on chain, with the account's balance
    /// (the hold gone) and the fee coin's house balance (record format 2, sections 4 and 5); a
    /// repeat answers its record. A refusal changes nothing.
    pub(crate) fn complete(
        &mut self,
        tx: &mut Tx,
        id: u64,
        landing: Landing,
    ) -> Result<Position, WriterError> {
        self.custody()?
            .refuse_without_gas(id, crate::ledgers::GAS_NEEDED)?;
        match self.custody()?.complete_check(id, landing)? {
            Outcomes::Repeat(first) => Ok(first),
            Outcomes::New(account, occurrence) => {
                let receipt =
                    self.null_gas(|| crate::ledgers::zr_completion(id, occurrence, landing, None))?;
                self.write_completion_as(tx, id, account, occurrence, landing, receipt)
            }
        }
    }

    /// Writes a completion and its balances; with a receipt, its plan 1zr record, whose network
    /// fee is the gas used times the effective price, or the prepared bound when its `gas` is
    /// null on a Bitcoin rail.
    fn write_completion_as(
        &mut self,
        tx: &mut Tx,
        id: u64,
        account: AccountId,
        occurrence: u64,
        landing: Landing,
        receipt: Option<(Option<Gas>, CustodyEvent)>,
    ) -> Result<Position, WriterError> {
        let (gas, event) = match receipt {
            Some((gas, event)) => (gas, event),
            None => (
                None,
                CustodyEvent::WithdrawalCompleted {
                    id,
                    attempt: landing.attempt,
                    occurrence,
                    block: landing.block,
                    network_fee: landing.network_fee,
                    txid: landing.txid,
                },
            ),
        };
        let position = tx
            .push(Some(account), Body::Custody(event))
            .map_err(WriterError::refused)?;
        let before = self.funds([account]);
        let ledgers = self.ledgers_mut()?;
        let settles = ledgers
            .completed(id, occurrence, landing, position)
            .map_err(WriterError::after_change)?;
        if let Some(gas) = gas {
            ledgers.note_receipt_gas(id, landing.attempt, occurrence, gas);
        }
        self.balances(&before, tx, false)?;
        self.house_block(tx, settles)?;
        Ok(position)
    }

    /// Writes a plan 1zr record a pilot-rules journal books from a receipt (plan 1zr section 4):
    /// a completion or paid-twice record with its actual gas, a failed execution, or a failure
    /// whose spenders carry gas. On a Bitcoin rail a completion or paid-twice record carries a
    /// null `gas` and books its prepared fee; on an Ethereum rail a null `gas` is refused. A
    /// repeat answers its record. A refusal changes nothing.
    pub(crate) fn receipt(
        &mut self,
        tx: &mut Tx,
        event: CustodyEvent,
    ) -> Result<Position, WriterError> {
        if !self.custody()?.terms().is_pilot_rules() {
            return Err(WriterError::refused(
                "pilot records require a pilot-rules journal: a pilot-rules kind is refused in a test journal",
            ));
        }
        let zr = crate::ledgers::zr_of(&event)
            .cloned()
            .ok_or_else(|| WriterError::refused("not a plan 1zr record"))?;
        let next = |journaled: u64, occurrence: u64| {
            if journaled == occurrence {
                Ok(())
            } else {
                Err(WriterError::refused("a receipt's occurrence is not next"))
            }
        };
        match zr.kind() {
            "withdrawal_completed" => {
                let r = crate::ledgers::receipt_of(&zr)?;
                let checked = if let Some(gas) = r.gas {
                    self.custody()?.complete_gas_check(r.id, r.landing, gas)?
                } else {
                    self.custody()?
                        .refuse_without_gas(r.id, crate::ledgers::GAS_NEEDED)?;
                    self.custody()?.complete_check(r.id, r.landing)?
                };
                match checked {
                    Outcomes::Repeat(first) => Ok(first),
                    Outcomes::New(account, occurrence) => {
                        next(r.occurrence, occurrence)?;
                        self.write_completion_as(
                            tx,
                            r.id,
                            account,
                            occurrence,
                            r.landing,
                            Some((r.gas, event)),
                        )
                    }
                }
            }
            "withdrawal_paid_twice" => self.paid_twice_receipt(tx, &zr, event),
            "attempt_execution_failed" => {
                let r = crate::ledgers::receipt_of(&zr)?;
                let gas = r
                    .gas
                    .ok_or_else(|| WriterError::refused("a failed execution carries its gas"))?;
                match self.custody()?.execution_check(r.id, r.landing, gas)? {
                    Outcomes::Repeat(first) => Ok(first),
                    Outcomes::New(account, occurrence) => {
                        next(r.occurrence, occurrence)?;
                        let position = tx
                            .push(Some(account), Body::Custody(event))
                            .map_err(WriterError::refused)?;
                        let settles = self
                            .ledgers_mut()?
                            .execution_failed(r.id, occurrence, r.landing, gas, position)
                            .map_err(WriterError::after_change)?;
                        self.house_block(tx, settles)?;
                        Ok(position)
                    }
                }
            }
            "withdrawal_failed" => {
                let failure = crate::ledgers::gas_failure_of(&zr)?;
                match self.custody()?.fail_gas_check(&failure)?.0 {
                    Outcomes::Repeat(first) => Ok(first),
                    Outcomes::New(account, occurrence) => {
                        next(failure.occurrence, occurrence)?;
                        self.write_failure(
                            tx,
                            failure.id,
                            account,
                            occurrence,
                            &failure.proof,
                            failure.network_fee,
                            Some((event, failure.gas.clone())),
                        )
                    }
                }
            }
            _ => Err(WriterError::refused(crate::ledgers::ZR_LATER)),
        }
    }

    /// Writes a custody `completed` with its receipt gas (plan 1zr section 6): the occurrence is
    /// the next, the record plan 1zr's form, and a repeat of the live completion answers it.
    pub(crate) fn complete_with_gas(
        &mut self,
        tx: &mut Tx,
        id: u64,
        landing: Landing,
        gas: Gas,
    ) -> Result<Position, WriterError> {
        match self.custody()?.complete_gas_check(id, landing, gas)? {
            Outcomes::Repeat(first) => Ok(first),
            Outcomes::New(_, occurrence) => {
                let event = crate::ledgers::zr_completion(id, occurrence, landing, Some(gas))?;
                self.receipt(tx, event)
            }
        }
    }

    /// Writes a custody `paid_twice` with its receipt gas (plan 1zr section 6); a repeat of the
    /// attempt's live paid-twice record answers it.
    pub(crate) fn pay_twice_with_gas(
        &mut self,
        tx: &mut Tx,
        id: u64,
        landing: Landing,
        amount: u128,
        gas: Gas,
    ) -> Result<Position, WriterError> {
        match self
            .custody()?
            .paid_twice_gas_check(id, landing, amount, Some(gas))?
        {
            Outcomes::Repeat(first) => Ok(first),
            Outcomes::New(_, occurrence) => {
                let event =
                    crate::ledgers::zr_paid_twice(id, occurrence, landing, amount, Some(gas))?;
                self.receipt(tx, event)
            }
        }
    }

    /// Writes a custody `execution_failed` (plan 1zr section 4, check 7; section 6): its network
    /// fee is the gas used times the effective price. Refused while the operation's rail is
    /// paused, where only both operators end an attempt (check 8). A repeat of the attempt's
    /// live failed execution answers it.
    pub(crate) fn execution_failed(
        &mut self,
        tx: &mut Tx,
        id: u64,
        attempt: u64,
        txid: [u8; 32],
        block: fbx_journal::Block,
        gas: Gas,
    ) -> Result<Position, WriterError> {
        if !self.custody()?.terms().is_pilot_rules() {
            return Err(WriterError::refused(
                "pilot records require a pilot-rules journal: a pilot-rules kind is refused in a test journal",
            ));
        }
        let network_fee = gas
            .used
            .checked_mul(gas.price)
            .ok_or_else(|| WriterError::refused("a failed execution's gas out of range"))?;
        let landing = Landing {
            attempt,
            txid,
            block,
            network_fee,
        };
        if let Outcomes::Repeat(first) = self.custody()?.execution_check(id, landing, gas)? {
            return Ok(first);
        }
        if self.custody()?.operation_paused(id)? && !self.custody()?.operation_ambiguous(id)? {
            return Err(WriterError::refused(EXECUTION_PAUSED));
        }
        self.execute(tx, id, landing, gas)
    }

    /// Writes a failed execution [`crate::ledgers::Ledgers::execution_check`] takes, in plan
    /// 1zr's form at its next occurrence; a repeat answers its record.
    fn execute(
        &mut self,
        tx: &mut Tx,
        id: u64,
        landing: Landing,
        gas: Gas,
    ) -> Result<Position, WriterError> {
        match self.custody()?.execution_check(id, landing, gas)? {
            Outcomes::Repeat(first) => Ok(first),
            Outcomes::New(_, occurrence) => {
                let event = crate::ledgers::zr_execution(id, occurrence, landing, gas)?;
                self.receipt(tx, event)
            }
        }
    }

    /// Writes a custody `failed` whose proof's spenders carry their gas (plan 1zr section 6, row
    /// 5 of its S6 build plan); a repeat of the live failure answers it.
    pub(crate) fn fail_with_gas(
        &mut self,
        tx: &mut Tx,
        id: u64,
        proof: &serde_json::Value,
        network_fee: u128,
    ) -> Result<Position, WriterError> {
        let draft = crate::ledgers::zr_failure(id, 1, proof, network_fee)?;
        let zr = crate::ledgers::zr_of(&draft)
            .ok_or_else(|| WriterError::refused("not a plan 1zr record"))?;
        let failure = crate::ledgers::gas_failure_of(zr)?;
        match self.custody()?.fail_gas_check(&failure)?.0 {
            Outcomes::Repeat(first) => Ok(first),
            Outcomes::New(_, occurrence) => {
                let event = crate::ledgers::zr_failure(id, occurrence, proof, network_fee)?;
                self.receipt(tx, event)
            }
        }
    }

    /// Writes a custody `sweep` or `top_up` (plan 1zr section 6): a journaled request with its
    /// `client_id` and the same values answers its record before any other check, and one with
    /// other values is refused; a new one is booked as [`Self::pilot_inventory`] books it.
    pub(crate) fn house_request(
        &mut self,
        tx: &mut Tx,
        event: CustodyEvent,
    ) -> Result<Position, WriterError> {
        let zr = crate::ledgers::zr_of(&event)
            .filter(|zr| matches!(zr.kind(), "sweep_requested" | "top_up_requested"))
            .ok_or_else(|| WriterError::refused("not a house operation request"))?;
        if !self.custody()?.terms().is_pilot_rules() {
            return Err(WriterError::refused(
                "pilot records require a pilot-rules journal: a pilot-rules kind is refused in a test journal",
            ));
        }
        if let Some(first) = self.custody()?.house_repeat(zr)? {
            return Ok(first);
        }
        self.pilot_inventory(tx, event)
    }

    /// Writes a plan 1zr `withdrawal_paid_twice` booked from a receipt ([`Self::receipt`]): with
    /// its gas on an Ethereum rail, `gas` null on a Bitcoin one. A repeat answers its record.
    fn paid_twice_receipt(
        &mut self,
        tx: &mut Tx,
        zr: &fbx_journal::ZrEvent,
        event: CustodyEvent,
    ) -> Result<Position, WriterError> {
        let r = crate::ledgers::receipt_of(zr)?;
        if r.gas.is_none() {
            self.custody()?
                .refuse_without_gas(r.id, crate::ledgers::PAID_GAS_NEEDED)?;
        }
        let amount = zr
            .body()
            .get("amount")
            .and_then(serde_json::Value::as_str)
            .and_then(|text| text.parse::<u128>().ok())
            .ok_or_else(|| WriterError::refused("a withdrawal_paid_twice without its amount"))?;
        match self
            .custody()?
            .paid_twice_gas_check(r.id, r.landing, amount, r.gas)?
        {
            Outcomes::Repeat(first) => Ok(first),
            Outcomes::New(account, occurrence) => {
                if r.occurrence != occurrence {
                    return Err(WriterError::refused("a receipt's occurrence is not next"));
                }
                self.write_paid_twice(
                    tx,
                    r.id,
                    account,
                    occurrence,
                    r.landing,
                    amount,
                    Some((r.gas, event)),
                )
            }
        }
    }

    /// Writes `withdrawal_paid_twice`: a second attempt final after the live completion. The
    /// amount leaves the account again, into debt if need be, and the house pays the network
    /// fee; a repeat answers its record. A refusal changes nothing.
    pub(crate) fn pay_twice(
        &mut self,
        tx: &mut Tx,
        id: u64,
        landing: Landing,
        amount: u128,
    ) -> Result<Position, WriterError> {
        self.custody()?
            .refuse_without_gas(id, crate::ledgers::PAID_GAS_NEEDED)?;
        let (account, occurrence) = match self.custody()?.paid_twice_check(id, landing, amount)? {
            Outcomes::Repeat(first) => return Ok(first),
            Outcomes::New(account, occurrence) => (account, occurrence),
        };
        let receipt =
            self.null_gas(|| crate::ledgers::zr_paid_twice(id, occurrence, landing, amount, None))?;
        self.write_paid_twice(tx, id, account, occurrence, landing, amount, receipt)
    }

    /// The plan 1zr form a pilot-rules journal writes for a Bitcoin receipt, whose `gas` is null
    /// (plan 1zr section 4); `None` in any other journal, which keeps record format 2's form. An
    /// Ethereum receipt never reaches here in a pilot-rules journal: its gas is required first.
    fn null_gas(
        &self,
        event: impl FnOnce() -> Result<CustodyEvent, WriterError>,
    ) -> Result<Option<(Option<Gas>, CustodyEvent)>, WriterError> {
        if self.custody()?.is_pilot_rules() {
            Ok(Some((None, event()?)))
        } else {
            Ok(None)
        }
    }

    /// Writes a paid-twice record and what it moves; with a receipt, its plan 1zr record. A house
    /// operation's moves no principal: only its gas leaves the ETH house (plan 1zr section 4).
    #[expect(
        clippy::too_many_arguments,
        reason = "a paid-twice record's fields, as the paid_twice call takes them"
    )]
    fn write_paid_twice(
        &mut self,
        tx: &mut Tx,
        id: u64,
        account: AccountId,
        occurrence: u64,
        landing: Landing,
        amount: u128,
        receipt: Option<(Option<Gas>, CustodyEvent)>,
    ) -> Result<Position, WriterError> {
        let (gas, event) = match receipt {
            Some((gas, event)) => (gas, event),
            None => (
                None,
                CustodyEvent::WithdrawalPaidTwice {
                    id,
                    attempt: landing.attempt,
                    occurrence,
                    amount,
                    block: landing.block,
                    network_fee: landing.network_fee,
                    txid: landing.txid,
                },
            ),
        };
        let position = tx
            .push(Some(account), Body::Custody(event))
            .map_err(WriterError::refused)?;
        let before = self.funds([account]);
        let ledgers = self.ledgers_mut()?;
        let settles = ledgers
            .paid(id, occurrence, landing, position)
            .map_err(WriterError::after_change)?;
        if let Some(gas) = gas {
            ledgers.note_receipt_gas(id, landing.attempt, occurrence, gas);
        }
        if settles.amount != 0 {
            let taken = take_user(
                &mut self.engine,
                account,
                settles.asset,
                settles.amount,
                "a paid-twice",
            )?;
            let ledgers = self.ledgers_mut()?;
            let owed = ledgers
                .debt(account, settles.asset)
                .saturating_add(settles.amount.saturating_sub(taken));
            ledgers.set_debt(account, settles.asset, owed);
        }
        self.balances(&before, tx, false)?;
        self.house_block(tx, settles)?;
        Ok(position)
    }

    /// Writes `withdrawal_reopened` for a live completion whose block left the chain, the
    /// reverse of its completion; while another attempt's paid-twice record is live it also
    /// writes that record's reversal and its completion, in that order, in the same transaction
    /// (record format 2, section 4). A repeat answers the reopening record. A refusal changes
    /// nothing.
    pub(crate) fn reopen(
        &mut self,
        tx: &mut Tx,
        id: u64,
        attempt: u64,
        occurrence: u64,
    ) -> Result<Position, WriterError> {
        let (account, other) = match self.custody()?.reopen_check(id, attempt, occurrence)? {
            (Outcomes::Repeat(first), _) => return Ok(first),
            (Outcomes::New(account, _), other) => (account, other),
        };
        let position = tx
            .push(
                Some(account),
                Body::Custody(CustodyEvent::WithdrawalReopened {
                    id,
                    attempt,
                    occurrence,
                }),
            )
            .map_err(WriterError::refused)?;
        let before = self.funds([account]);
        let settles = self
            .ledgers_mut()?
            .reopened(id, attempt, occurrence, position)
            .map_err(WriterError::after_change)?;
        if settles.amount != 0 {
            self.balances(&before, tx, false)?;
        }
        self.house_block(tx, settles)?;
        if let Some((paid, paid_occurrence)) = other {
            let landing = self
                .custody()
                .and_then(|l| l.paid_final(id, paid, paid_occurrence))
                .map_err(WriterError::after_change)?;
            self.write_reversal(tx, id, account, paid, paid_occurrence)
                .map_err(WriterError::after_change)?;
            let next = self
                .custody()
                .and_then(|l| l.occurrence(id, paid))
                .map_err(WriterError::after_change)?;
            let receipt = if self.custody()?.is_pilot_rules() {
                let gas = self.custody()?.receipt_gas_of(id, paid, paid_occurrence);
                let event = crate::ledgers::zr_completion(id, next, landing, gas)
                    .map_err(WriterError::after_change)?;
                Some((gas, event))
            } else {
                None
            };
            self.write_completion_as(tx, id, account, next, landing, receipt)
                .map_err(WriterError::after_change)?;
        }
        Ok(position)
    }

    /// Writes `withdrawal_paid_twice_reversed` for a live paid-twice record whose block left the
    /// chain, returning its amount (paying any debt first) and its network fee; a repeat answers
    /// the reversal. A refusal changes nothing.
    pub(crate) fn unpay(
        &mut self,
        tx: &mut Tx,
        id: u64,
        attempt: u64,
        occurrence: u64,
    ) -> Result<Position, WriterError> {
        match self.custody()?.unpay_check(id, attempt, occurrence)? {
            Outcomes::Repeat(first) => Ok(first),
            Outcomes::New(account, _) => self.write_reversal(tx, id, account, attempt, occurrence),
        }
    }

    fn write_reversal(
        &mut self,
        tx: &mut Tx,
        id: u64,
        account: AccountId,
        attempt: u64,
        occurrence: u64,
    ) -> Result<Position, WriterError> {
        let position = tx
            .push(
                Some(account),
                Body::Custody(CustodyEvent::WithdrawalPaidTwiceReversed {
                    id,
                    attempt,
                    occurrence,
                }),
            )
            .map_err(WriterError::refused)?;
        let before = self.funds([account]);
        let settles = self
            .ledgers_mut()?
            .unpaid(id, attempt, occurrence, position)
            .map_err(WriterError::after_change)?;
        if settles.amount != 0 {
            credit_user(
                &mut self.engine,
                account,
                settles.asset,
                settles.amount,
                "a paid-twice reversal",
            )?;
        }
        self.balances(&before, tx, false)?;
        self.house_block(tx, settles)?;
        Ok(position)
    }

    /// Writes `withdrawal_failed`: every attempt of the withdrawal is dead, so the hold returns to
    /// the account (paying any debt first) and the fee coin's house pays the network fee of our
    /// attempts among the spenders (record format 2, sections 4 and 5); a repeat answers the live
    /// failure. In a mainnet journal a proof the writer cannot relate to its own attempts is
    /// journaled alone and moves nothing: the withdrawal is `ambiguous` (plan 1zo). A refusal
    /// changes nothing.
    pub(crate) fn fail(
        &mut self,
        tx: &mut Tx,
        id: u64,
        proof: &[ProofAttempt],
        network_fee: u128,
    ) -> Result<Position, WriterError> {
        self.custody()?
            .refuse_without_gas(id, crate::ledgers::FAIL_GAS_NEEDED)?;
        let (account, occurrence) = match self.custody()?.fail_check(id, proof, network_fee)?.0 {
            Outcomes::Repeat(first) => return Ok(first),
            Outcomes::New(account, occurrence) => (account, occurrence),
        };
        self.write_failure(tx, id, account, occurrence, proof, network_fee, None)
    }

    /// Writes a failure and what it moves; with a receipt, its plan 1zr record and the gas each
    /// spender carries, by txid.
    #[expect(
        clippy::too_many_arguments,
        reason = "a failure's record fields, as the failed call takes them"
    )]
    fn write_failure(
        &mut self,
        tx: &mut Tx,
        id: u64,
        account: AccountId,
        occurrence: u64,
        proof: &[ProofAttempt],
        network_fee: u128,
        receipt: Option<(CustodyEvent, crate::ledgers::SpenderGas)>,
    ) -> Result<Position, WriterError> {
        let (event, gas) = match receipt {
            Some((event, gas)) => (event, Some(gas)),
            None => (
                CustodyEvent::WithdrawalFailed {
                    id,
                    occurrence,
                    network_fee,
                    proof: proof.to_vec(),
                },
                None,
            ),
        };
        let position = tx
            .push(Some(account), Body::Custody(event))
            .map_err(WriterError::refused)?;
        let before = self.funds([account]);
        let ledgers = self.ledgers_mut()?;
        if let Some(gas) = gas {
            ledgers.note_gas_failure(id, occurrence, gas);
        }
        let Some((settles, hold)) = ledgers
            .failed(id, occurrence, proof, network_fee, position)
            .map_err(WriterError::after_change)?
        else {
            return Ok(position);
        };
        if hold != 0 {
            credit_user(
                &mut self.engine,
                account,
                settles.asset,
                hold,
                "a failure's released hold",
            )?;
        }
        self.balances(&before, tx, false)?;
        self.house_block(tx, settles)?;
        Ok(position)
    }

    /// Writes `withdrawal_failure_reversed`: a block in the failure's proof left the chain, so
    /// the hold is taken again (into debt if need be) and the network fee returns to the house;
    /// a repeat answers the first reversal. A refusal changes nothing.
    pub(crate) fn unfail(
        &mut self,
        tx: &mut Tx,
        id: u64,
        occurrence: u64,
    ) -> Result<Position, WriterError> {
        let account = match self.custody()?.unfail_check(id, occurrence)? {
            Outcomes::Repeat(first) => return Ok(first),
            Outcomes::New(account, _) => account,
        };
        let position = tx
            .push(
                Some(account),
                Body::Custody(CustodyEvent::WithdrawalFailureReversed { id, occurrence }),
            )
            .map_err(WriterError::refused)?;
        let before = self.funds([account]);
        let (settles, hold) = self
            .ledgers_mut()?
            .unfailed(id, occurrence, position)
            .map_err(WriterError::after_change)?;
        if hold != 0 {
            let taken = take_user(
                &mut self.engine,
                account,
                settles.asset,
                hold,
                "a failure reversal's hold",
            )?;
            let ledgers = self.ledgers_mut()?;
            let owed = ledgers
                .debt(account, settles.asset)
                .saturating_add(hold.saturating_sub(taken));
            ledgers.set_debt(account, settles.asset, owed);
        }
        self.balances(&before, tx, false)?;
        self.house_block(tx, settles)?;
        Ok(position)
    }

    /// Writes `withdrawal_cancelled` for the account's withdrawal `id`, still `requested`, and
    /// the account's balance with the hold returned (record format 2, section 4); a repeat
    /// answers the first cancel and writes nothing. A refusal changes nothing.
    pub(crate) fn cancel_withdrawal(
        &mut self,
        tx: &mut Tx,
        account: AccountId,
        id: u64,
    ) -> Result<Position, WriterError> {
        let (asset, amount) = match self.custody()?.cancel_check(account, id)? {
            Cancel::Repeat(first) => return Ok(first),
            Cancel::New(asset, amount) => (asset, amount),
        };
        let position = tx
            .push(
                Some(account),
                Body::Custody(CustodyEvent::WithdrawalCancelled { id }),
            )
            .map_err(WriterError::refused)?;
        let before = self.funds([account]);
        credit_user(
            &mut self.engine,
            account,
            asset,
            amount,
            "a cancel's release",
        )?;
        self.ledgers
            .as_mut()
            .ok_or_else(|| WriterError::unexpected("no custody state"))?
            .cancelled(id, position)?;
        self.balances(&before, tx, false)?;
        Ok(position)
    }

    /// Writes `suspense_credited`: an operator moves a live, uncredited suspense entry of a user
    /// asset to `account`, as evidence shows the transfer was theirs (record format 2, section
    /// 4, "Deposits"). The credit pays the account's debt first; a repeat answers the first
    /// record and writes nothing.
    pub(crate) fn credit_out(
        &mut self,
        tx: &mut Tx,
        identity: &Identity,
        occurrence: u64,
        account: AccountId,
        operator: OperatorKey,
        evidence: String,
    ) -> Result<Position, WriterError> {
        if let Some(first) = self.custody()?.credited_out_at(identity, occurrence) {
            return Ok(first);
        }
        self.custody()?
            .credit_out_gate(identity, occurrence, account)?;
        let (asset, amount) =
            self.custody()?
                .credit_out_check(identity, occurrence, account, utc_day(tx.time))?;
        if ledger_of(account).is_some() || !self.engine.has_account(account) {
            return Err(WriterError::refused(
                "a suspense entry is credited only to a user's open account",
            ));
        }
        let position = tx
            .push(
                Some(account),
                Body::Custody(CustodyEvent::SuspenseCredited {
                    identity: identity.clone(),
                    occurrence,
                    operator,
                    evidence,
                }),
            )
            .map_err(WriterError::refused)?;
        let before = self.funds([account]);
        credit_user(&mut self.engine, account, asset, amount, "a credit out")?;
        self.balances(&before, tx, false)?;
        let ledgers = self
            .ledgers
            .as_mut()
            .ok_or_else(|| WriterError::unexpected("no custody state"))?;
        ledgers.credited_out(
            identity,
            occurrence,
            account,
            asset,
            amount,
            position,
            utc_day(tx.time),
        )?;
        tx.push(
            Some(ledger_id(Ledger::Suspense, asset)),
            house_balance(asset, ledgers.suspense(asset)),
        )?;
        Ok(position)
    }

    /// Writes `deposit_removed` for the transfer's live disposition of `occurrence` and reverses
    /// it (record format 2, section 4, "Deposits"): a credit is taken back from the account,
    /// into debt for what its free funds cannot cover; suspense and house funding leave their
    /// ledgers; a foreign or quarantined entry moves nothing.
    pub(crate) fn remove(
        &mut self,
        tx: &mut Tx,
        identity: &Identity,
        occurrence: u64,
    ) -> Result<Position, WriterError> {
        if let Some(first) = self.custody()?.removed_at(identity, occurrence) {
            return Ok(first);
        }
        let (kind, amount, credited_to) = self.custody()?.removal(identity, occurrence)?;
        let debtor = match (kind, credited_to) {
            (Kind::Credited(user, asset), _) | (Kind::Suspense(_, asset), Some(user)) => {
                Some((user, asset))
            }
            _ => None,
        };
        let account = match (kind, debtor) {
            (_, Some((user, _))) => Some(user),
            (Kind::Suspense(_, asset), None) => Some(ledger_id(Ledger::Suspense, asset)),
            (Kind::House(asset), None) => Some(ledger_id(Ledger::House, asset)),
            _ => None,
        };
        let position = tx
            .push(
                account,
                Body::Custody(CustodyEvent::DepositRemoved {
                    identity: identity.clone(),
                    occurrence,
                }),
            )
            .map_err(WriterError::refused)?;
        if let Some((user, asset)) = debtor {
            let before = self.funds([user]);
            let taken = take_user(&mut self.engine, user, asset, amount, "a removal")?;
            let ledgers = self
                .ledgers
                .as_mut()
                .ok_or_else(|| WriterError::unexpected("no custody state"))?;
            let owed = ledgers
                .debt(user, asset)
                .saturating_add(amount.saturating_sub(taken));
            ledgers.set_debt(user, asset, owed);
            self.balances(&before, tx, false)?;
        }
        let ledgers = self
            .ledgers
            .as_mut()
            .ok_or_else(|| WriterError::unexpected("no custody state"))?;
        ledgers.removed(
            identity,
            occurrence,
            kind,
            amount,
            position,
            credited_to.is_some(),
        )?;
        if amount == 0 || credited_to.is_some() {
            return Ok(position);
        }
        match kind {
            Kind::Suspense(_, asset) => {
                tx.push(
                    Some(ledger_id(Ledger::Suspense, asset)),
                    house_balance(asset, ledgers.suspense(asset)),
                )?;
            }
            Kind::House(asset) => {
                tx.push(
                    Some(ledger_id(Ledger::House, asset)),
                    house_balance(asset, ledgers.house(asset)),
                )?;
            }
            Kind::Credited(..) | Kind::Foreign | Kind::Quarantined(..) => {}
        }
        Ok(position)
    }

    /// Drops the account's accepted places before `low` from the index; they are outside every
    /// order window the exchange allows, so no count reads them again (plan 1zz R).
    fn prune_accepted(&mut self, account: AccountId, low: u64) {
        while let Some(&key) = self.accepted.range((account, 0)..(account, low)).next() {
            self.accepted.remove(&key);
        }
    }

    /// Refuses a new order the live writer does not take, writing nothing (spec 1zu sections 4
    /// and 10; plan 1zz R).
    ///
    /// A repeated client order id and a mainnet refusal are answered first, then an account the
    /// engine rejects for its state (not open, frozen, an outcome still draining), as they would
    /// be without the limits. Then typed [`Reason::TooManyOpen`] when the account holds
    /// `account_open_max` orders and that is below the limit in force, [`Reason::BookFull`] when
    /// the book holds `book_open_max`, and [`Reason::TooManyOrders`] when the account already has
    /// `account_order_max` accepted places among the last `order_window` records. Finally the
    /// reason the engine would answer the order itself with (funds and the rest), changed to none
    /// of `placed`, `answers` or the journal. `at` is the record the place would write. The
    /// account's accepted places older than the longest order window are dropped from the index
    /// first, so it never holds more than a window's worth for an account that places.
    pub(crate) fn admit(
        &mut self,
        place: &Place,
        limits: Admission,
        reference: Option<Price>,
        at: Seq,
    ) -> Result<Option<Reject>, WriterError> {
        self.prune_accepted(
            place.account,
            at.get().saturating_sub(fbx_budget::ORDER_WINDOW),
        );
        if self
            .engine
            .remembered(place.account, place.client_id)
            .is_some()
        {
            return Ok(None);
        }
        if let Some(ledgers) = self.ledgers.as_ref().filter(|l| l.is_pilot_rules()) {
            ledgers.order_accepted_check(place.account)?;
        }
        if !self.engine.has_account(place.account) {
            return Ok(Some(Reject::UnknownAccount));
        }
        if self.engine.queued_len() > 0 && !self.engine.is_sealed() {
            return Ok(Some(Reject::OutcomePending));
        }
        if !self.engine.takes_orders_from(place.account) {
            return Ok(Some(Reject::Frozen));
        }
        if let Some(max) = limits.account_open_max
            && max < self.engine.config().max_open_per_account
            && self.engine.open_count_of(place.account) >= max
        {
            return Err(WriterError::refused_as(
                Reason::TooManyOpen,
                "the account holds the most open orders the exchange takes from one account",
            ));
        }
        if self.engine.open_count() >= limits.book_open_max {
            return Err(WriterError::refused_as(
                Reason::BookFull,
                "the book holds the most open orders it takes",
            ));
        }
        if let Some(max) = limits.account_order_max {
            let low = at.get().saturating_sub(limits.order_window);
            let counted = self
                .accepted
                .range((place.account, low)..=(place.account, at.get()))
                .take(max)
                .count();
            if counted >= max {
                return Err(WriterError::refused_as(
                    Reason::TooManyOrders,
                    "the account has the most accepted orders the exchange takes in its window",
                ));
            }
        }
        if let Some(reject) = self.engine.refusal(place, reference, false) {
            return Ok(Some(reject));
        }
        Ok(None)
    }

    /// Refuses, typed [`Reason::QueueFull`] and writing nothing, a cancel, modify or cancel-all
    /// that would queue when the requests already waiting for the sealed batch's outcome and the
    /// ones it adds are more than `queued_max` (spec 1zu section 12). A cancel or modify adds one
    /// when its order is the account's and sealed; a cancel-all adds one for each of the
    /// account's sealed orders. The mainnet refusals of [`Book::request`] are answered first; a
    /// request that would not queue is left to the engine.
    pub(crate) fn admit_queued(
        &self,
        request: &Request,
        queued_max: usize,
    ) -> Result<(), WriterError> {
        let adds = match *request {
            Request::Modify { account, order, .. } => {
                self.refuse_on_mainnet()?;
                usize::from(self.open(account, order).is_some_and(|o| o.sealed))
            }
            Request::Cancel { account, order } => {
                if let Some(ledgers) = self.ledgers.as_ref() {
                    ledgers.require_enrolled(account)?;
                }
                usize::from(self.open(account, order).is_some_and(|o| o.sealed))
            }
            Request::CancelAll(account) => {
                if let Some(ledgers) = self.ledgers.as_ref() {
                    ledgers.require_enrolled(account)?;
                }
                self.engine
                    .open_orders(account)
                    .iter()
                    .filter(|o| o.sealed)
                    .count()
            }
            Request::OpenAccount(_) | Request::Faucet(..) | Request::Place(_) => 0,
        };
        if adds > 0 && self.engine.queued_len().saturating_add(adds) > queued_max {
            return Err(WriterError::refused_as(
                Reason::QueueFull,
                "the requests waiting for the sealed batch's outcome are the most the exchange lets wait",
            ));
        }
        Ok(())
    }

    /// Makes one request and writes its records, with the account's resulting balances.
    pub(crate) fn request(
        &mut self,
        tx: &mut Tx,
        request: Request,
        reference: Option<Price>,
    ) -> Result<Answer, WriterError> {
        if self
            .options
            .as_ref()
            .is_some_and(options::Options::settlement_due)
        {
            return Err(WriterError::refused("finish due option settlement first"));
        }
        match &request {
            Request::Faucet(..) | Request::Modify { .. } => self.refuse_on_mainnet()?,
            Request::Cancel { account, .. } | Request::CancelAll(account) => {
                if let Some(ledgers) = self.ledgers.as_ref() {
                    ledgers.require_enrolled(*account)?;
                }
            }
            Request::OpenAccount(_) | Request::Place(_) => {}
        }
        let seq = Seq::new(tx.next()?);
        match request {
            Request::OpenAccount(account) => Ok(match self.engine.open_account(account, seq) {
                Ok(()) => {
                    tx.push(Some(account), Body::AccountOpened)?;
                    if let Some(options) = self.options.as_mut() {
                        options.mark_account_opened(account);
                    }
                    done(Reply::Done)
                }
                Err(reason) => done(Reply::Rejected(reason)),
            }),
            Request::Faucet(account, day) => self.faucet(tx, account, day),
            Request::Place(place) => self.place(tx, place, seq, reference),
            Request::Cancel { account, order } => self.cancel(tx, account, order, seq),
            Request::Modify {
                account,
                order,
                price,
                lots,
                expected,
            } => {
                let before = self.funds([account]);
                let request = QueuedRequest::Modify {
                    price,
                    lots,
                    expected,
                };
                let answer = self
                    .engine
                    .modify(account, order, price, lots, expected, seq, reference);
                let id = number(order)?;
                let body = match answer.reply {
                    Reply::Modified { .. } => Body::OrderModified {
                        order: id,
                        lots,
                        queued_at: None,
                    },
                    Reply::Replaced { .. } => Body::OrderReplaced {
                        order: id,
                        price,
                        lots,
                        reference,
                        queued_at: None,
                    },
                    Reply::Queued { .. } => Body::RequestQueued { order: id, request },
                    Reply::Rejected(reason) => refused(id, request, reason, None, reference),
                    other @ (Reply::Accepted { .. }
                    | Reply::Cancelled { .. }
                    | Reply::Done
                    | Reply::CancelAll { .. }) => {
                        return Err(WriterError::unexpected(format!("{other:?}")));
                    }
                };
                tx.push(Some(account), body)?;
                self.balances(&before, tx, true)?;
                Ok(answer)
            }
            Request::CancelAll(account) => {
                let before = self.funds([account]);
                let answer = self.engine.cancel_all(account, seq);
                let Reply::CancelAll { cancelled, queued } = &answer.reply else {
                    return Err(WriterError::unexpected(format!("{:?}", answer.reply)));
                };
                let cancel_all = tx.push(
                    Some(account),
                    Body::CancelAll {
                        cancelled: numbers(cancelled)?,
                        queued: numbers(queued)?,
                    },
                )?;
                self.balances(&before, tx, false)?;
                if let Some(options) = self.options.as_mut() {
                    options.cancel_all(tx, self.engine.ledger_mut(), account, cancel_all.seq())?;
                }
                Ok(answer)
            }
        }
    }

    /// Credits the day's test assets. Under record format 2 they come from the houses: a
    /// claim the houses cannot cover is answered `faucet_empty`, asks the engine nothing and
    /// writes nothing, and a credit writes the houses' balances after the claimant's (record
    /// format 2, section 3). Terms whose `faucet_assets` lists some assets credit only those and
    /// need and touch only their houses; an empty list refuses every claim, typed
    /// [`Reason::FaucetClosed`] (plan 1zb section 16, slice FA).
    fn faucet(&mut self, tx: &mut Tx, account: AccountId, day: u32) -> Result<Answer, WriterError> {
        if self.ledgers.as_ref().is_some_and(Ledgers::is_pilot_rules) {
            return Err(WriterError::refused("the faucet is unavailable on mainnet"));
        }
        let listed = self.ledgers.as_ref().and_then(Ledgers::faucet_assets);
        let credits = faucet_credits(listed);
        if credits.is_empty() {
            return Err(WriterError::refused_as(
                Reason::FaucetClosed,
                "the journal's terms list no asset for the faucet",
            ));
        }
        if self.ledgers.as_ref().is_some_and(|l| !l.covers(&credits)) {
            return Ok(done(Reply::Rejected(Reject::FaucetEmpty)));
        }
        let paid = |asset: Asset| {
            credits
                .iter()
                .find(|c| c.asset == asset)
                .map_or(0, |c| c.amount)
        };
        let before = self.funds([account]);
        if let Err(reason) = self.engine.faucet_paying(
            account,
            day,
            paid(Asset::Btc),
            u128::from(paid(Asset::Usdt)),
        ) {
            return Ok(done(Reply::Rejected(reason)));
        }
        tx.push(
            Some(account),
            Body::FaucetCredit {
                day,
                credits: credits.clone(),
            },
        )?;
        self.balances(&before, tx, false)?;
        if let Some(ledgers) = self.ledgers.as_mut() {
            ledgers.draw(&credits)?;
            for c in &credits {
                tx.push(
                    Some(ledger_id(Ledger::House, c.asset)),
                    house_balance(c.asset, ledgers.house(c.asset)),
                )?;
            }
        }
        if let Some(options) = self.options.as_mut() {
            options.mark_funded(account);
        }
        Ok(done(Reply::Done))
    }

    fn place(
        &mut self,
        tx: &mut Tx,
        place: Place,
        seq: Seq,
        reference: Option<Price>,
    ) -> Result<Answer, WriterError> {
        if let Some(first) = self.engine.remembered(place.account, place.client_id) {
            return Ok(first.clone());
        }
        if let Some(ledgers) = self.ledgers.as_ref().filter(|l| l.is_pilot_rules()) {
            ledgers.order_accepted_check(place.account)?;
        }
        let before = self.funds([place.account]);
        let answer = self.engine.place(place, seq, reference);
        let accepted = matches!(&answer.reply, Reply::Accepted { .. });
        let body = match answer.reply {
            Reply::Accepted { .. } => Body::OrderAccepted {
                client_id: place.client_id,
                side: place.side,
                price: place.price,
                lots: place.lots,
                tif: place.tif,
                reference,
            },
            Reply::Rejected(reason) => Body::OrderRejected {
                client_id: place.client_id,
                side: place.side,
                price: place.price,
                lots: place.lots,
                tif: place.tif,
                reference,
                reason,
            },
            other @ (Reply::Cancelled { .. }
            | Reply::Modified { .. }
            | Reply::Replaced { .. }
            | Reply::Done
            | Reply::Queued { .. }
            | Reply::CancelAll { .. }) => {
                return Err(WriterError::unexpected(format!("{other:?}")));
            }
        };
        let position = tx.push(Some(place.account), body)?;
        if self
            .engine
            .remembered(place.account, place.client_id)
            .is_some()
        {
            self.placed
                .insert((place.account, place.client_id), position);
            if accepted {
                let seq = position.seq();
                self.accepted.insert((place.account, seq));
                self.prune_accepted(place.account, seq.saturating_sub(fbx_budget::ORDER_WINDOW));
            }
        }
        self.balances(&before, tx, true)?;
        Ok(answer)
    }

    fn cancel(
        &mut self,
        tx: &mut Tx,
        account: AccountId,
        order: OrderId,
        seq: Seq,
    ) -> Result<Answer, WriterError> {
        let before = self.funds([account]);
        let answer = self.engine.cancel(account, order, seq);
        let id = number(order)?;
        let body = match answer.reply {
            Reply::Cancelled { .. } => Body::OrderCancelled {
                order: id,
                queued_at: None,
            },
            Reply::Queued { .. } => Body::RequestQueued {
                order: id,
                request: QueuedRequest::Cancel,
            },
            Reply::Rejected(reason) => refused(id, QueuedRequest::Cancel, reason, None, None),
            other @ (Reply::Accepted { .. }
            | Reply::Modified { .. }
            | Reply::Replaced { .. }
            | Reply::Done
            | Reply::CancelAll { .. }) => {
                return Err(WriterError::unexpected(format!("{other:?}")));
            }
        };
        tx.push(Some(account), body)?;
        self.balances(&before, tx, true)?;
        Ok(answer)
    }

    /// Seals the open batch and writes the seal record with `C`.
    pub(crate) fn seal(
        &mut self,
        tx: &mut Tx,
        scheduled: UtcMicros,
        reference: Option<Price>,
    ) -> Result<Position, WriterError> {
        if self
            .options
            .as_ref()
            .is_some_and(|options| options.pending_seal() || options.draining())
        {
            return Err(WriterError::refused(
                "finish durable option work before sealing spot",
            ));
        }
        let batch = Position::new(tx.chain.head().position.generation(), tx.next()?);
        self.engine.seal(BatchId::new(batch.seq()), reference)?;
        self.batches.insert(batch.seq(), batch);
        let format3 = tx.chain.format() == RecordFormat::Three;
        let rule_version = if format3 {
            RULE_VERSION_3
        } else {
            self.open_version
        };
        let commitment = self.commitment(batch, scheduled, reference, rule_version)?;
        tx.push(
            None,
            Body::Seal {
                scheduled,
                rule_version,
                reference,
                commitment,
            },
        )?;
        self.sealed_rule = PriceRule::for_version(rule_version);
        self.open_next_batch(format3, batch);
        self.sealed = Some(batch);
        self.reference = reference;
        self.last_scheduled = Some(scheduled);
        self.recovered_at = None;
        Ok(batch)
    }

    fn open_next_batch(&mut self, format3: bool, sealed: Position) {
        let before = self.markets();
        if let Some(ledgers) = self.ledgers.as_mut() {
            self.open_version = if format3 {
                RULE_VERSION_3
            } else {
                RULE_VERSION_2
            };
            self.engine.set_config(ledgers.open_batch());
        }
        if self.markets() != before {
            self.markets_at = Some(sealed);
        }
    }

    fn commitment(
        &self,
        batch: Position,
        scheduled: UtcMicros,
        reference: Option<Price>,
        rule_version: u32,
    ) -> Result<Commitment, WriterError> {
        let orders = self
            .engine
            .sealed_orders()
            .into_iter()
            .map(|order| {
                let at = self
                    .batches
                    .get(&order.batch.get())
                    .copied()
                    .ok_or_else(|| {
                        WriterError::unexpected(format!("no seal for batch {}", order.batch.get()))
                    })?;
                Ok(SealedOrder { order, batch: at })
            })
            .collect::<Result<Vec<_>, WriterError>>()?;
        Ok(SealedState {
            book: BOOK,
            batch,
            scheduled,
            rule_version,
            reference,
            rotation: self.engine.rotation(),
            orders: &orders,
        }
        .commitment()?)
    }

    /// Clears the sealed batch, as the live writer does: the outcome to record and its fills.
    pub(crate) fn compute(&self) -> Result<(RecordedOutcome, Option<Fills>), WriterError> {
        let (_, outcome) = self.engine.compute_outcome_under(self.sealed_rule)?;
        Ok(match outcome {
            Outcome::Clear(c) => (
                RecordedOutcome::Clear {
                    price: c.price,
                    volume: c.volume,
                },
                Some(Fills {
                    price: c.price,
                    lots: c.fills,
                    tie_winners: c.tie_winners,
                }),
            ),
            Outcome::NoTrade => (RecordedOutcome::NoTrade, None),
            Outcome::Hold(reason) => (RecordedOutcome::Hold(reason), None),
        })
    }

    /// Writes the USDT fee ledger's balance at the end of a block whose cause changed the fee
    /// account from `before` (record format 2, section 3; amended 2026-11-14).
    fn fee_ledger(&self, tx: &mut Tx, before: u128) -> Result<(), WriterError> {
        let fees = self.engine.ledger().fee_account();
        if tx.chain.format() == RecordFormat::One || fees == before {
            return Ok(());
        }
        let available = i128::try_from(fees)
            .map_err(|_e| WriterError::unexpected("a fee account past 2^127"))?;
        tx.push(
            Some(ledger_id(Ledger::Fees, Asset::Usdt)),
            house_balance(Asset::Usdt, available),
        )?;
        Ok(())
    }

    /// Applies an outcome and writes its transaction: the outcome with its curves, fills,
    /// rotation changes, expiries and balances, then the queued requests in writer order
    /// (Records 4).
    #[expect(
        clippy::too_many_lines,
        reason = "one transaction in the record order Records 4 fixes"
    )]
    pub(crate) fn settle(
        &mut self,
        tx: &mut Tx,
        recorded: RecordedOutcome,
        fills: Option<&Fills>,
        clock_error_ns: u64,
    ) -> Result<Settled, WriterError> {
        let batch = self
            .sealed
            .ok_or_else(|| WriterError::unexpected("no batch is sealed"))?;
        let orders = self.engine.sealed_orders();
        let sealed: BTreeMap<OrderId, (AccountId, Side)> =
            orders.iter().map(|o| (o.id, (o.account, o.side))).collect();
        let owner = |id: &OrderId| {
            sealed.get(id).map(|(account, _)| *account).ok_or_else(|| {
                WriterError::unexpected(format!("order {} was not sealed", id.get()))
            })
        };
        let depth = match recorded {
            RecordedOutcome::Hold(_) => Vec::new(),
            RecordedOutcome::Clear { .. } | RecordedOutcome::NoTrade => curves(&orders)?,
        };
        match (recorded, fills) {
            (RecordedOutcome::Clear { price, volume }, Some(f)) => {
                let mut sides = (0_u64, 0_u64);
                for (id, lots) in &f.lots {
                    let total = match sealed.get(id) {
                        Some((_, Side::Buy)) => &mut sides.0,
                        Some((_, Side::Sell)) => &mut sides.1,
                        None => {
                            return Err(WriterError::unexpected("a fill of an order not sealed"));
                        }
                    };
                    *total = total
                        .checked_add(lots.get())
                        .ok_or_else(|| WriterError::unexpected("fills overflow"))?;
                }
                if f.price != price || sides != (volume.get(), volume.get()) {
                    return Err(WriterError::unexpected(
                        "the fills do not match the price and volume",
                    ));
                }
            }
            (RecordedOutcome::NoTrade | RecordedOutcome::Hold(_), None) => {}
            _ => {
                return Err(WriterError::unexpected(
                    "fills without a clear, or a clear without fills",
                ));
            }
        }
        let before = self.funds(sealed.values().map(|(account, _)| *account));
        let fees_before = self.engine.ledger().fee_account();
        let effects = self.engine.apply_outcome(fills)?;
        let outcome = tx.push(
            None,
            Body::Outcome {
                batch,
                outcome: recorded,
                curves: depth,
                clock_error_ns,
            },
        )?;
        if tx.chain.format() != RecordFormat::One && self.confirmed.unconfirmed.is_none() {
            self.confirmed.unconfirmed = Some(outcome);
        }
        if let Some(f) = fills {
            for (id, lots) in &f.lots {
                let fee = effects
                    .fees
                    .get(id)
                    .copied()
                    .ok_or_else(|| WriterError::unexpected("a fill with no fee"))?;
                tx.push(
                    Some(owner(id)?),
                    Body::Fill {
                        order: number(*id)?,
                        lots: *lots,
                        price: f.price,
                        fee: u64::try_from(fee).map_err(WriterError::unexpected)?,
                    },
                )?;
            }
            for account in &f.tie_winners {
                tx.push(
                    Some(*account),
                    Body::Rotation {
                        number: batch.seq(),
                    },
                )?;
            }
        }
        expiries_and_releases(tx, &effects, owner)?;
        self.balances(&before, tx, true)?;
        self.fee_ledger(tx, fees_before)?;
        self.sealed = None;
        if let RecordedOutcome::Clear { price, .. } = recorded {
            self.last_clear = Some((price, tx.time));
        }
        let reference = match recorded {
            RecordedOutcome::Clear { price, .. } => Some(price),
            RecordedOutcome::NoTrade | RecordedOutcome::Hold(_) => self.reference,
        };
        let answers = self.drain(tx, reference)?;
        if self.pruned {
            self.prune();
        }
        let mut resting: Vec<RestingOrder> = self
            .engine
            .live_orders()
            .filter_map(|live| {
                live.open.batch.map(|batch| RestingOrder {
                    side: live.open.side,
                    price: live.open.price,
                    lots: live.open.lots,
                    batch: batch.get(),
                })
            })
            .collect();
        resting.sort_by_key(|order| (order.side, order.price, order.lots, order.batch));
        let (price, volume) = match recorded {
            RecordedOutcome::Clear { price, volume } => (Some(price), Some(volume)),
            RecordedOutcome::NoTrade | RecordedOutcome::Hold(_) => (None, None),
        };
        self.views.push_back(BookView {
            outcome,
            batch,
            time: tx.time,
            price,
            volume,
            resting,
        });
        if self.views.len() > BOOK_VIEWS_KEPT {
            self.views.pop_front();
        }
        Ok(Settled { outcome, answers })
    }

    fn drain(&mut self, tx: &mut Tx, reference: Option<Price>) -> Result<Vec<Final>, WriterError> {
        let mut answers = Vec::new();
        while let Some((made, account, order, request)) = self.engine.next_queued() {
            let before = self.funds([account]);
            let (_, answer) = self
                .engine
                .apply_queued(Seq::new(tx.next()?), reference)
                .ok_or_else(|| WriterError::unexpected("a queued request did not apply"))?;
            let id = number(order)?;
            let queued_at = Some(made.get());
            let body = match (&answer.reply, request) {
                (Reply::Cancelled { .. }, _) => Body::OrderCancelled {
                    order: id,
                    queued_at,
                },
                (Reply::Modified { .. }, QueuedRequest::Modify { lots, .. }) => {
                    Body::OrderModified {
                        order: id,
                        lots,
                        queued_at,
                    }
                }
                (Reply::Replaced { .. }, QueuedRequest::Modify { price, lots, .. }) => {
                    Body::OrderReplaced {
                        order: id,
                        price,
                        lots,
                        reference,
                        queued_at,
                    }
                }
                (Reply::Rejected(reason), QueuedRequest::Cancel) => {
                    refused(id, request, *reason, queued_at, None)
                }
                (Reply::Rejected(reason), QueuedRequest::Modify { .. }) => {
                    refused(id, request, *reason, queued_at, reference)
                }
                (other, _) => return Err(WriterError::unexpected(format!("{other:?}"))),
            };
            tx.push(Some(account), body)?;
            let written = tx
                .records
                .last()
                .and_then(Final::from_record)
                .ok_or_else(|| WriterError::unexpected("a final answer that is not one"))?;
            if written.reply != answer.reply || written.request != made || written.order != order {
                return Err(WriterError::unexpected(
                    "a final answer its record does not hold",
                ));
            }
            self.balances(&before, tx, true)?;
            answers.push(written);
        }
        Ok(answers)
    }
}

const fn done(reply: Reply) -> Answer {
    Answer { reply, batch: None }
}

const fn refused(
    order: u64,
    request: QueuedRequest,
    reason: Reject,
    queued_at: Option<u64>,
    reference: Option<Price>,
) -> Body {
    Body::RequestRefused {
        order,
        request,
        reason,
        queued_at,
        reference,
    }
}

/// Writes an outcome's IOC expiries and fee releases together by order id, an order's expiry
/// before its release (record format 1, Records 4's order).
fn expiries_and_releases(
    tx: &mut Tx,
    effects: &fbx_core::engine::Effects,
    owner: impl Fn(&OrderId) -> Result<AccountId, WriterError>,
) -> Result<(), WriterError> {
    let touched: std::collections::BTreeSet<OrderId> = effects
        .expired
        .iter()
        .chain(effects.released.keys())
        .copied()
        .collect();
    for id in &touched {
        if effects.expired.contains(id) {
            tx.push(
                Some(owner(id)?),
                Body::OrderExpired {
                    order: number(*id)?,
                },
            )?;
        }
        if let Some(released) = effects.released.get(id) {
            tx.push(
                Some(owner(id)?),
                Body::FeeReleased {
                    order: number(*id)?,
                    released: u64::try_from(*released).map_err(WriterError::unexpected)?,
                },
            )?;
        }
    }
    Ok(())
}

/// A house's balance record: no book, nothing held or reserved (record format 2, section 3).
const fn house_balance(asset: Asset, available: i128) -> Body {
    Body::CustodyBalance(CustodyBalance {
        asset,
        available,
        held: 0,
        reserved: 0,
        book: false,
    })
}

/// A balance record as `format` writes it: format 1's, or format 2's with what is held.
fn balance(
    format: RecordFormat,
    asset: Asset,
    available: i128,
    held: u128,
    reserved: u128,
    book: bool,
) -> Result<Body, WriterError> {
    Ok(match format {
        RecordFormat::One => Body::Balance {
            asset,
            available: u128::try_from(available).map_err(WriterError::unexpected)?,
            reserved,
            book,
        },
        RecordFormat::Two | RecordFormat::Three => Body::CustodyBalance(CustodyBalance {
            asset,
            available,
            held,
            reserved,
            book,
        }),
    })
}

/// An account's signed position in one asset: its free funds less what it owes.
fn position(free: u128, owed: u128) -> Result<i128, WriterError> {
    i128::try_from(free)
        .ok()
        .zip(i128::try_from(owed).ok())
        .and_then(|(f, o)| f.checked_sub(o))
        .ok_or_else(|| WriterError::unexpected("a balance out of range"))
}

/// A position plus its hold and reserve: what the account holds in the asset, debt counted.
fn held(position: i128, hold: u128, reserved: u128) -> Result<i128, WriterError> {
    i128::try_from(hold)
        .ok()
        .zip(i128::try_from(reserved).ok())
        .and_then(|(h, r)| position.checked_add(h)?.checked_add(r))
        .ok_or_else(|| WriterError::unexpected("a balance out of range"))
}

/// Credits `amount` of a user asset to `account` in the engine. `what` names the move in the
/// error. A gas asset is never in a user's balance, so it stops the writer and moves nothing.
fn credit_user(
    engine: &mut Engine,
    account: AccountId,
    asset: Asset,
    amount: u128,
    what: &str,
) -> Result<(), WriterError> {
    match asset {
        Asset::Btc => engine.credit_btc(account, amount),
        Asset::Usdt => engine.credit_usdt(account, amount),
        Asset::Eth | Asset::Trx => {
            return Err(WriterError::unexpected(format!(
                "{what}: a gas asset in a user's balance"
            )));
        }
    }
    .map_err(|r| WriterError::unexpected(format!("{what} the engine refused: {r:?}")))
}

/// Takes up to `amount` of a user asset from `account`'s free funds in the engine and returns
/// what it took. `what` names the move in the error. A gas asset is never in a user's balance,
/// so it stops the writer and moves nothing.
fn take_user(
    engine: &mut Engine,
    account: AccountId,
    asset: Asset,
    amount: u128,
    what: &str,
) -> Result<u128, WriterError> {
    match asset {
        Asset::Btc => engine.take_btc(account, amount),
        Asset::Usdt => engine.take_usdt(account, amount),
        Asset::Eth | Asset::Trx => {
            return Err(WriterError::unexpected(format!(
                "{what}: a gas asset in a user's balance"
            )));
        }
    }
    .map_err(|r| WriterError::unexpected(format!("{what} the engine refused: {r:?}")))
}

/// The account and the record of the final outcome `then` that a recovery preparation of
/// withdrawal `id` writes with it, checked on `next`, the ledgers with the preparation taken; none
/// for an ordinary preparation. A repeat is refused: a recovery preparation is journaled only
/// with a final outcome it writes in the same transaction (plan 1zs R1x).
fn recovery_final(
    next: &Ledgers,
    id: u64,
    then: Option<RecoveryFinal>,
) -> Result<Option<(AccountId, CustodyEvent)>, WriterError> {
    let checked = match then {
        None => return Ok(None),
        Some(RecoveryFinal::Completion(landing, None)) => {
            next.refuse_without_gas(id, crate::ledgers::GAS_NEEDED)?;
            next.complete_check(id, landing)?
        }
        Some(RecoveryFinal::Completion(landing, Some(gas))) => {
            next.complete_gas_check(id, landing, gas)?
        }
        Some(RecoveryFinal::Execution(landing, gas)) => next.execution_check(id, landing, gas)?,
    };
    let Outcomes::New(account, occurrence) = checked else {
        return Err(WriterError::refused(
            "a recovery preparation's final outcome is already journaled",
        ));
    };
    let event = match then {
        None => return Ok(None),
        Some(RecoveryFinal::Completion(landing, gas)) => {
            crate::ledgers::zr_completion(id, occurrence, landing, gas)?
        }
        Some(RecoveryFinal::Execution(landing, gas)) => {
            crate::ledgers::zr_execution(id, occurrence, landing, gas)?
        }
    };
    Ok(Some((account, event)))
}

/// The operation, attempt and occurrence a plan 1zr `attempt_resolved` names.
fn zr_resolution(zr: &fbx_journal::ZrEvent) -> Result<(u64, u64, u64), WriterError> {
    let field = |name: &str| {
        zr.body()
            .get(name)
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| WriterError::refused(format!("an attempt_resolved without its {name}")))
    };
    Ok((field("id")?, field("attempt")?, field("occurrence")?))
}

/// An account's funds in the engine, what it owes and what it holds for withdrawals, BTC then
/// USDT.
struct Holding {
    funds: Funds,
    owed: [u128; 2],
    held: [u128; 2],
}

impl Holding {
    /// The signed position, the reserve and the hold of a user asset; a gas asset is never in a
    /// user's balance, so it stops the writer.
    fn side(&self, asset: Asset) -> Result<(i128, u128, u128), WriterError> {
        let (i, free, reserved) = match asset {
            Asset::Btc => (0, self.funds.btc_available, self.funds.btc_reserved),
            Asset::Usdt => (1, self.funds.usdt_available, self.funds.usdt_reserved),
            Asset::Eth | Asset::Trx => {
                return Err(WriterError::unexpected(
                    "a balance: a gas asset in a user's balance",
                ));
            }
        };
        Ok((position(free, self.owed[i])?, reserved, self.held[i]))
    }
}

fn number(order: OrderId) -> Result<u64, WriterError> {
    u64::try_from(order.get()).map_err(WriterError::unexpected)
}

fn numbers(orders: &[OrderId]) -> Result<Vec<u64>, WriterError> {
    orders.iter().map(|o| number(*o)).collect()
}
