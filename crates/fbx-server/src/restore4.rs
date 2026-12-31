//! Restoring a writer from an encoding-4 snapshot (record format 2, section 6): the object's
//! state, its custody keys filled in and checked against the journal's custody records read in
//! bounded pages, and the rest of section 6's restore checks by bounded reads.

use std::collections::{BTreeSet, VecDeque};

use fbx_budget::{Op, REPLAY_CHUNK, Threshold};
use fbx_core::AccountId;
use fbx_core::engine::{Engine, EngineConfig};
use fbx_io::JournalDb;
use fbx_journal::{
    Asset, Body, Checkpoint, Custody, CustodyEvent, Ledger, MarketLimits, Opening, Position,
    RULE_VERSION_2, RULE_VERSION_3, Record, ledger_id,
};

use crate::book::Book;
use crate::encoding4::{Value, parts};
use crate::error::WriterError;
use crate::ledgers::Ledgers;
use crate::writer::{RULE_VERSION, check};

/// Every custody kind of section 4's table, plan 1zr's three new kinds and plan 1zt's three kill
/// switches: the records a restore reads back and books as replay books them.
const CUSTODY_KINDS: [&str; 44] = [
    "key_created",
    "key_scopes_changed",
    "key_revoked",
    "deposit_address",
    "house_address",
    "house_funded",
    "foreign_received",
    "deposit_quarantined",
    "deposit_credited",
    "deposit_suspense",
    "deposit_removed",
    "suspense_credited",
    "withdrawal_requested",
    "withdrawal_cancelled",
    "withdrawal_prepared",
    "withdrawal_sent",
    "withdrawal_broadcast",
    "withdrawal_completed",
    "withdrawal_reopened",
    "withdrawal_paid_twice",
    "withdrawal_paid_twice_reversed",
    "withdrawal_failed",
    "withdrawal_failure_reversed",
    "house_adjusted",
    "limits_changed",
    "custody_cursor",
    "reconciliation",
    "pilot_account_enrolled",
    "owner_wallet_added",
    "owner_wallet_removed",
    "owner_wallet_confirmed",
    "attempt_authorized",
    "attempt_resolved",
    "rail_paused",
    "rail_resumed",
    "rail_closing",
    "funding_stop",
    "region_loss_recovery",
    "sweep_requested",
    "top_up_requested",
    "attempt_execution_failed",
    "market_halt",
    "deposits_stop",
    "withdrawals_stop",
];

type Restored = Result<Result<(Checkpoint, Book), String>, WriterError>;

/// Builds the writer an encoding-4 state holds and checks it against the journal up to the
/// position it covers. `Ok(Err(why))` passes the object over; `Err` (a lease, database or
/// storage failure) fails the start.
pub(crate) async fn restore(db: &mut JournalDb, v: &Value) -> Restored {
    restore_with_options(db, v, false).await
}

pub(crate) async fn restore_with_options(db: &mut JournalDb, v: &Value, options: bool) -> Restored {
    let (head, mut book) = match parts(v) {
        Ok(p) => p,
        Err(why) => return Ok(Err(why)),
    };
    let through = head.position.seq();
    check(db, Threshold::Unit).await?;
    let Some(first) = first_record(db, through).await? else {
        return Ok(Err(
            "no format-2 launch or upgrade at or before it".to_owned()
        ));
    };
    let (terms, upgraded) = match &first.body {
        Body::Launch {
            custody: Some(c), ..
        } => (c.clone(), false),
        Body::FormatUpgrade { custody, .. } => (custody.clone(), true),
        Body::Launch { .. }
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
        | Body::Snapshot { .. } => {
            return Ok(Err("its generation starts with no custody terms".to_owned()));
        }
    };
    let Some(ledgers) = book.ledgers.as_mut() else {
        return Ok(Err("no custody state".to_owned()));
    };
    if let Err(why) = same_terms(&terms, ledgers.terms()) {
        return Ok(Err(why));
    }
    ledgers.adopt_terms(&terms);
    let listed = if upgraded {
        RULE_VERSION
    } else {
        RULE_VERSION_2
    };
    if ledgers.listed != listed {
        return Ok(Err(format!(
            "its listing's rule version {} is not {listed}, the generation's",
            ledgers.listed
        )));
    }
    let mut scratch = Ledgers::start(terms.clone(), &Engine::new(EngineConfig::spec1()))
        .map_err(|e| WriterError::unexpected(e.to_string()))?;
    scratch.set_pilot_launch_hash(first.hash()?);
    if let Err(why) = scan(db, first.position.seq(), through, &mut scratch).await? {
        return Ok(Err(why));
    }
    check(db, Threshold::Unit).await?;
    let Some(head_record) = db.record_at(through).await? else {
        return Ok(Err("no record at the position it covers".to_owned()));
    };
    scratch.inventory_tick(head_record.time);
    if let Err(why) = ledgers.fill_from(scratch) {
        return Ok(Err(why));
    }
    if let Err(why) = markets_at(db, &first, &terms, upgraded, through, &book, options).await? {
        return Ok(Err(why));
    }
    if let Err(why) = confirmed_at(db, first.position.seq(), through, &book).await? {
        return Ok(Err(why));
    }
    if let Err(why) = balances_at(db, through, &book).await? {
        return Ok(Err(why));
    }
    if let Err(why) = baseline_and_fees(db, &first, through, &book, options).await? {
        return Ok(Err(why));
    }
    Ok(Ok((head, book)))
}

/// The generation's first record at or before `through`: the newest `format_upgrade`, else the
/// format-2 launch. A recovery keeps its parent's format and terms, so this is the record whose
/// terms are in force.
async fn first_record(db: &mut JournalDb, through: u64) -> Result<Option<Record>, WriterError> {
    if let Some(upgrade) = db.newest_of_kind("format_upgrade", 0, through).await? {
        if !matches!(upgrade.body, Body::OptionsUpgrade { .. }) {
            return Ok(Some(upgrade));
        }
        check(db, Threshold::Unit).await?;
        if let Some(parent) = db
            .newest_of_kind(
                "format_upgrade",
                0,
                upgrade.position.seq().saturating_sub(1),
            )
            .await?
        {
            return Ok(Some(parent));
        }
    }
    Ok(db.oldest_of_kind("launch", 0, through).await?)
}

fn same_terms(journal: &Custody, object: &Custody) -> Result<(), String> {
    let mut a: Vec<_> = journal.rails().to_vec();
    let mut b: Vec<_> = object.rails().to_vec();
    a.sort_by(|x, y| x.id.cmp(&y.id));
    b.sort_by(|x, y| x.id.cmp(&y.id));
    if a != b {
        return Err("its rails are not the generation's first record's".to_owned());
    }
    if journal.operators() != object.operators() {
        return Err("its operators are not the generation's first record's".to_owned());
    }
    if journal.is_rehearsal() != object.is_rehearsal() {
        return Err(
            "its rehearsal flag, the pilot map on rehearsal rails, is not the generation's first record's"
                .to_owned(),
        );
    }
    Ok(())
}

/// One custody kind's records after the generation's first record, a page at a time.
struct Stream {
    kind: &'static str,
    page: VecDeque<Record>,
    after: u64,
    done: bool,
}

/// Books every custody record from `first` through `through` on `scratch`, in journal order:
/// each kind read in pages of at most [`REPLAY_CHUNK`] through `journal_kind_seq`, the streams
/// merged by sequence number, a lease check before every statement and every chunk booked.
async fn scan(
    db: &mut JournalDb,
    first: u64,
    through: u64,
    scratch: &mut Ledgers,
) -> Result<Result<(), String>, WriterError> {
    let mut streams: Vec<Stream> = CUSTODY_KINDS
        .iter()
        .map(|kind| Stream {
            kind,
            page: VecDeque::new(),
            after: first,
            done: false,
        })
        .collect();
    let mut booked = 0_usize;
    loop {
        for s in streams.iter_mut().filter(|s| s.page.is_empty() && !s.done) {
            check(db, Threshold::Unit).await?;
            let page = db.kind_page(s.kind, s.after, through).await?;
            s.done = page.len() < REPLAY_CHUNK;
            if let Some(last) = page.last() {
                s.after = last.position.seq();
            }
            s.page = page.into();
        }
        let next = streams
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.page.front().map(|r| (r.position.seq(), i)))
            .min();
        let Some((_, i)) = next else {
            return Ok(Ok(()));
        };
        let Some(record) = streams.get_mut(i).and_then(|s| s.page.pop_front()) else {
            return Ok(Ok(()));
        };
        match &record.body {
            Body::RegionLossRecovery { parent, .. } => {
                check(db, Threshold::Unit).await?;
                let Some(at) = db.record_at(parent.position.seq()).await? else {
                    return Ok(Err(format!(
                        "the recovery at {} names a parent the journal does not hold",
                        record.position
                    )));
                };
                if at.position != parent.position {
                    return Ok(Err(format!(
                        "the recovery at {} names a parent the journal does not hold",
                        record.position
                    )));
                }
                scratch.inventory_recovery(at.time, record.position.generation());
                scratch.region_loss_paused(record.position);
            }
            Body::Custody(event) => {
                if let Err(why) = scratch.book_history(&record, event) {
                    return Ok(Err(why));
                }
            }
            Body::Launch { .. }
            | Body::FormatUpgrade { .. }
            | Body::OptionsUpgrade { .. }
            | Body::SpotUpgrade { .. }
            | Body::Option(_)
            | Body::EthSpot(_)
            | Body::BookListed
            | Body::CustodyBalance(_)
            | Body::SegmentConfirmed { .. }
            | Body::ClockSample { .. }
            | Body::Seal { .. }
            | Body::SealSkipped { .. }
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
            | Body::Snapshot { .. } => {
                return Ok(Err(format!(
                    "a custody kind's record at {} holds no custody event",
                    record.position
                )));
            }
        }
        scratch.inventory_tick(record.time);
        booked = booked.saturating_add(1);
        if booked.is_multiple_of(REPLAY_CHUNK) {
            check(db, Threshold::Unit).await?;
            db.note(Op::ReplayChunk);
        }
    }
}

fn markets_of(r: &Record) -> Option<(MarketLimits, &fbx_journal::Limits)> {
    match &r.body {
        Body::Custody(CustodyEvent::LimitsChanged { limits, .. }) => {
            Some((limits.markets(), limits))
        }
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
        | Body::Snapshot { .. } => None,
    }
}

/// The asset limits, the market limits in force and waiting, and the open batch's rule version
/// at `through`, from the newest `seal` after the generation's first record and the newest
/// `limits_changed` on either side of it (section 9), against the restored state.
async fn markets_at(
    db: &mut JournalDb,
    first: &Record,
    terms: &Custody,
    upgraded: bool,
    through: u64,
    book: &Book,
    options: bool,
) -> Result<Result<(), String>, WriterError> {
    let open_version = book.open_version;
    let start = first.position.seq();
    check(db, Threshold::Unit).await?;
    let options_at = if options {
        db.newest_of_kind("format_upgrade", 0, through)
            .await?
            .filter(|r| matches!(r.body, Body::OptionsUpgrade { .. }))
            .map(|r| r.position.seq())
    } else {
        None
    };
    check(db, Threshold::Unit).await?;
    let seal = db.newest_of_kind("seal", start, through).await?;
    check(db, Threshold::Unit).await?;
    let newest = db.newest_of_kind("limits_changed", start, through).await?;
    let base = terms.limits();
    let (in_force, version, after) = match &seal {
        None if upgraded => (None, RULE_VERSION, start),
        None => (Some(base.markets()), RULE_VERSION_2, start),
        Some(s) => {
            let below = s.position.seq().saturating_sub(1);
            check(db, Threshold::Unit).await?;
            let before = db.newest_of_kind("limits_changed", start, below).await?;
            let markets = before
                .as_ref()
                .and_then(markets_of)
                .map_or_else(|| base.markets(), |(m, _)| m);
            let version = if options_at.is_some_and(|at| s.position.seq() > at) {
                RULE_VERSION_3
            } else {
                RULE_VERSION_2
            };
            (Some(markets), version, s.position.seq())
        }
    };
    let latest = newest.as_ref().and_then(markets_of);
    let pending = latest
        .filter(|_| newest.as_ref().is_some_and(|n| n.position.seq() > after))
        .map(|(m, _)| m)
        .or_else(|| (in_force.is_none()).then(|| base.markets()));
    let waiting = pending.filter(|m| Some(*m) != in_force);
    let limits = latest.map_or(base, |(_, l)| l);
    let Some(ledgers) = book.ledgers.as_ref() else {
        return Ok(Err("no custody state".to_owned()));
    };
    if open_version != version {
        return Ok(Err(format!(
            "its rule_version {open_version} is not {version}, the open batch's at its position"
        )));
    }
    if ledgers.markets() != in_force || ledgers.markets_next() != waiting {
        return Ok(Err(
            "its markets or markets_next are not the market limits in force and waiting at its position"
                .to_owned(),
        ));
    }
    for asset in [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt] {
        if ledgers.limits().get(asset) != limits.get(asset) {
            return Ok(Err(format!(
                "its limits of {asset:?} are not the limits in force at its position"
            )));
        }
    }
    if ledgers.limits().deposit_days() != limits.deposit_days() {
        return Ok(Err(
            "its deposit_day is not the deposit_day in force at its position".to_owned(),
        ));
    }
    Ok(Ok(()))
}

/// `confirmed` at `through`: the `last` of the newest `segment_confirmed`, and the oldest
/// outcome after it (and after the generation's first record, so of a format-2 generation).
async fn confirmed_at(
    db: &mut JournalDb,
    start: u64,
    through: u64,
    book: &Book,
) -> Result<Result<(), String>, WriterError> {
    check(db, Threshold::Unit).await?;
    let last = match db.newest_of_kind("segment_confirmed", 0, through).await? {
        Some(r) => match r.body {
            Body::SegmentConfirmed { last, .. } => Some(last),
            Body::Launch { .. }
            | Body::FormatUpgrade { .. }
            | Body::OptionsUpgrade { .. }
            | Body::SpotUpgrade { .. }
            | Body::Option(_)
            | Body::EthSpot(_)
            | Body::BookListed
            | Body::Custody(_)
            | Body::CustodyBalance(_)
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
            | Body::Snapshot { .. } => {
                return Ok(Err("a segment_confirmed of another body".to_owned()));
            }
        },
        None => None,
    };
    let after = last.map_or(start, |p: Position| p.seq().max(start));
    check(db, Threshold::Unit).await?;
    let unconfirmed = db
        .oldest_of_kind("outcome", after, through)
        .await?
        .map(|r| r.position);
    if book.confirmed.last != last || book.confirmed.unconfirmed != unconfirmed {
        return Ok(Err(
            "its confirmed is not what the journal's segment_confirmed and outcome records give"
                .to_owned(),
        ));
    }
    Ok(Ok(()))
}

/// Every house and suspense entry, and the withdrawal hold and debt of every account the engine or
/// the custody state names, against the newest `balance` for it at `through` (one bounded read
/// each), so a hold or debt for an account the engine does not hold is checked too.
async fn balances_at(
    db: &mut JournalDb,
    through: u64,
    book: &Book,
) -> Result<Result<(), String>, WriterError> {
    let Some(ledgers) = book.ledgers.as_ref() else {
        return Ok(Err("no custody state".to_owned()));
    };
    for asset in [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt] {
        for (role, held) in [
            (Ledger::House, ledgers.house(asset)),
            (Ledger::Suspense, ledgers.suspense(asset)),
        ] {
            let journal = newest(db, ledger_id(role, asset), asset, through).await?;
            if journal.0 != held {
                return Ok(Err(format!(
                    "its {role:?} of {asset:?} is not the journal's last balance for it"
                )));
            }
        }
    }
    let mut accounts: BTreeSet<AccountId> = book.engine.state().accounts.keys().copied().collect();
    accounts.extend(ledgers.custody_accounts());
    for account in accounts {
        for asset in [Asset::Btc, Asset::Usdt] {
            let (available, hold) = newest(db, account, asset, through).await?;
            let debt = available.min(0).unsigned_abs();
            if hold != ledgers.held(account, asset) || debt != ledgers.debt(account, asset) {
                return Ok(Err(format!(
                    "the hold or debt of account {:032x} in {asset:?} is not the journal's last balance",
                    account.get()
                )));
            }
        }
    }
    Ok(Ok(()))
}

/// B of each asset against the generation's first record (the upgrade's `baseline`, 0 after a
/// format-2 launch), and F against the newest fee-ledger `balance` at or before `through`, else
/// the upgrade's `fees`, else 0 (section 6). The equation holds on the object already, so these
/// catch a B or F that it balances by another wrong number the journal does not check.
async fn baseline_and_fees(
    db: &mut JournalDb,
    first: &Record,
    through: u64,
    book: &Book,
    options: bool,
) -> Result<Result<(), String>, WriterError> {
    let Some(ledgers) = book.ledgers.as_ref() else {
        return Ok(Err("no custody state".to_owned()));
    };
    let opening = match &first.body {
        Body::FormatUpgrade { opening, .. } => *opening,
        Body::Launch { .. }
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
        | Body::Snapshot { .. } => Opening::default(),
    };
    for asset in [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt] {
        if i128::try_from(opening.baseline.get(asset)).ok() != Some(ledgers.baseline(asset)) {
            return Ok(Err(format!(
                "its baseline of {asset:?} is not the generation's format_upgrade's"
            )));
        }
    }
    check(db, Threshold::Unit).await?;
    let fees = ledger_id(Ledger::Fees, Asset::Usdt);
    let balance = db.newest_balance(fees, "USDT", through).await?;
    let journal = match balance.as_ref() {
        Some(Record {
            body: Body::CustodyBalance(b),
            ..
        }) => u128::try_from(b.available).ok(),
        Some(_) => None,
        None => Some(opening.fees.get(Asset::Usdt)),
    };
    let journal = if options {
        let after = balance.as_ref().map_or(0, |record| record.position.seq());
        check(db, Threshold::Unit).await?;
        let option_balance = db
            .newest_option_balance(fees, "USDT", after, through)
            .await?;
        if let Some(record) = option_balance
            && let Body::Option(event) = record.body
            && let fbx_journal::OptionEvent::Balance { available, .. } = *event
        {
            Some(available)
        } else {
            journal
        }
    } else {
        journal
    };
    if journal != Some(book.engine.fee_account()) {
        return Ok(Err(
            "its fee account of Usdt is not the journal's newest fee-ledger balance, the upgrade's fees or 0"
                .to_owned(),
        ));
    }
    Ok(Ok(()))
}

/// The available and held of the newest `balance` of `account` in `asset` at or before
/// `through`: (0, 0) when there is none; a format-1 balance has no hold and no debt.
async fn newest(
    db: &mut JournalDb,
    account: AccountId,
    asset: Asset,
    through: u64,
) -> Result<(i128, u128), WriterError> {
    check(db, Threshold::Unit).await?;
    let name = match asset {
        Asset::Btc => "BTC",
        Asset::Eth => "ETH",
        Asset::Trx => "TRX",
        Asset::Usdt => "USDT",
    };
    Ok(match db.newest_balance(account, name, through).await? {
        Some(r) => match r.body {
            Body::CustodyBalance(b) => (b.available, b.held),
            Body::Launch { .. }
            | Body::FormatUpgrade { .. }
            | Body::OptionsUpgrade { .. }
            | Body::SpotUpgrade { .. }
            | Body::Option(_)
            | Body::EthSpot(_)
            | Body::BookListed
            | Body::Custody(_)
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
            | Body::Snapshot { .. } => (0, 0),
        },
        None => (0, 0),
    })
}
