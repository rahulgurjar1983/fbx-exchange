//! The custody history a restore reads back from the journal (record format 2, section 6): each
//! custody record booked on scratch ledgers by the same functions the writer books it with, so the
//! keys, their positions and the history an encoding-4 object drops come out exactly as a replay
//! makes them.

use fbx_journal::{Block, CustodyEvent, Identity, Record, UtcMicros};

use super::{
    Classified, Kind, Landing, Ledgers, NewDisposition, WalletEventKind, WalletStatus, rail_asset,
    utc_day,
};
use crate::encoding4::Value;
use crate::error::WriterError;

/// A carried high-water time, the floor the custody-record scan gives it, and the records whose
/// latest time is its ceiling (plan 1zs section 4, slice 15 part 1).
pub(crate) struct MarkRange {
    /// What carries it, for the refusal.
    pub(crate) what: String,
    /// The snapshot's value.
    pub(crate) carried: UtcMicros,
    /// The scan's value, at most the true one.
    pub(crate) scanned: UtcMicros,
    /// The first record of its range.
    pub(crate) first: u64,
    /// The last record of its range.
    pub(crate) last: u64,
    /// Whether the true value is the ceiling itself, not only at most it.
    pub(crate) exact: bool,
}

impl MarkRange {
    /// Refuses the carried value outside `[scanned, ceiling]`, or other than `ceiling` when
    /// the true value is the ceiling.
    pub(crate) fn check(&self, ceiling: Option<UtcMicros>) -> Result<(), String> {
        let what = &self.what;
        if self.carried < self.scanned {
            return Err(format!(
                "its time_high of {what} is below what the journal's records give"
            ));
        }
        let Some(ceiling) = ceiling else {
            return Err(format!(
                "its time_high of {what} names no record of the journal"
            ));
        };
        if self.exact && self.carried != ceiling {
            return Err(format!(
                "its time_high of {what} is not the journal's latest record time since its add or confirmation"
            ));
        }
        if self.carried > ceiling {
            return Err(format!(
                "its time_high of {what} is above the journal's latest record time in its range"
            ));
        }
        Ok(())
    }
}

/// The rail, transfer, kind, occurrence and block of a disposition record, if `event` is one.
fn disposition(
    event: &CustodyEvent,
    account: Option<fbx_core::AccountId>,
) -> Option<(&str, &Identity, Option<Kind>, u64, Block)> {
    Some(match event {
        CustodyEvent::DepositCredited {
            rail,
            block,
            identity,
            occurrence,
        } => {
            let kind = account
                .zip(rail_asset(rail))
                .map(|(a, asset)| Kind::Credited(a, asset));
            (rail.as_str(), identity, kind, *occurrence, *block)
        }
        CustodyEvent::DepositSuspense {
            rail,
            asset,
            block,
            identity,
            occurrence,
            reason,
        } => (
            rail.as_str(),
            identity,
            Some(Kind::Suspense(*reason, *asset)),
            *occurrence,
            *block,
        ),
        CustodyEvent::HouseFunded {
            rail,
            asset,
            block,
            identity,
            occurrence,
        } => (
            rail.as_str(),
            identity,
            Some(Kind::House(*asset)),
            *occurrence,
            *block,
        ),
        CustodyEvent::DepositQuarantined {
            rail,
            asset,
            block,
            identity,
            occurrence,
            reason,
        } => (
            rail.as_str(),
            identity,
            Some(Kind::Quarantined(*reason, *asset)),
            *occurrence,
            *block,
        ),
        CustodyEvent::ForeignReceived {
            rail,
            block,
            identity,
            occurrence,
        } => (
            rail.as_str(),
            identity,
            Some(Kind::Foreign),
            *occurrence,
            *block,
        ),
        CustodyEvent::Pilot(_)
        | CustodyEvent::DepositAddress { .. }
        | CustodyEvent::HouseAddress { .. }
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
        | CustodyEvent::Reconciliation { .. } => return None,
    })
}

/// Where a completion or paid-twice record's attempt landed.
fn landing(event: &CustodyEvent) -> Option<(u64, u64, Landing)> {
    match event {
        CustodyEvent::WithdrawalCompleted {
            id,
            attempt,
            occurrence,
            block,
            network_fee,
            txid,
            ..
        }
        | CustodyEvent::WithdrawalPaidTwice {
            id,
            attempt,
            occurrence,
            block,
            network_fee,
            txid,
            ..
        } => Some((
            *id,
            *occurrence,
            Landing {
                attempt: *attempt,
                txid: *txid,
                block: *block,
                network_fee: *network_fee,
            },
        )),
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
        | CustodyEvent::WithdrawalReopened { .. }
        | CustodyEvent::WithdrawalPaidTwiceReversed { .. }
        | CustodyEvent::WithdrawalFailed { .. }
        | CustodyEvent::WithdrawalFailureReversed { .. }
        | CustodyEvent::HouseAdjusted { .. }
        | CustodyEvent::LimitsChanged { .. }
        | CustodyEvent::CustodyCursor { .. }
        | CustodyEvent::KeyCreated { .. }
        | CustodyEvent::KeyScopesChanged { .. }
        | CustodyEvent::KeyRevoked { .. }
        | CustodyEvent::Reconciliation { .. } => None,
    }
}

impl Ledgers {
    /// Books the custody record `r` with its `event` on these ledgers' keys and history. Money it
    /// moves is booked too and means nothing here: scratch ledgers start from the generation's
    /// terms, not its money. `house_adjusted` and `limits_changed` add their nonce, and an
    /// adjustment its amount and `adjusted_since`; their signatures were checked when written and
    /// are checked again by any replay.
    #[expect(clippy::too_many_lines, reason = "the match lists every variant")]
    pub(crate) fn book_history(&mut self, r: &Record, event: &CustodyEvent) -> Result<(), String> {
        let at = r.position;
        let text = |e: WriterError| format!("at {at}: {e}");
        if let CustodyEvent::Pilot(pilot) = event {
            return self.book_pilot(r, pilot).map_err(text);
        }
        let account = || {
            r.account
                .ok_or_else(|| format!("a record of no account at {at}"))
        };
        if let Some((rail, identity, kind, occurrence, block)) = disposition(event, r.account) {
            let kind = kind.ok_or_else(|| format!("a credit of no account at {at}"))?;
            let new = NewDisposition {
                kind,
                occurrence,
                origin: None,
                inventory_origin: None,
            };
            return self
                .dispose(rail, identity.clone(), new, block, at, utc_day(r.time))
                .map_err(text);
        }
        if let Some((id, occurrence, f)) = landing(event) {
            return match event {
                CustodyEvent::WithdrawalCompleted { .. } => self.completed(id, occurrence, f, at),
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
                | CustodyEvent::Reconciliation { .. } => self.paid(id, occurrence, f, at),
            }
            .map(|_| ())
            .map_err(text);
        }
        match event {
            CustodyEvent::DepositAddress { rail, address } => {
                self.bind(account()?, rail, address, at);
            }
            CustodyEvent::HouseAddress { rail, address, .. } => {
                self.add_house_address(rail, address, at);
            }
            CustodyEvent::DepositRemoved {
                identity,
                occurrence,
            } => {
                let (kind, amount, to) = self.removal(identity, *occurrence).map_err(text)?;
                self.removed(identity, *occurrence, kind, amount, at, to.is_some())
                    .map_err(text)?;
            }
            CustodyEvent::SuspenseCredited {
                identity,
                occurrence,
                ..
            } => {
                let (asset, amount) = self
                    .credit_out_check(identity, *occurrence, account()?, utc_day(r.time))
                    .map_err(text)?;
                self.credited_out(
                    identity,
                    *occurrence,
                    account()?,
                    asset,
                    amount,
                    at,
                    utc_day(r.time),
                )
                .map_err(text)?;
            }
            CustodyEvent::Pilot(_)
            | CustodyEvent::HouseFunded { .. }
            | CustodyEvent::ForeignReceived { .. }
            | CustodyEvent::DepositQuarantined { .. }
            | CustodyEvent::DepositCredited { .. }
            | CustodyEvent::DepositSuspense { .. }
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
            | CustodyEvent::Reconciliation { .. } => self.book_other(r, event).map_err(text)?,
        }
        Ok(())
    }

    fn book_pilot(
        &mut self,
        r: &Record,
        pilot: &fbx_journal::PilotEvent,
    ) -> Result<(), WriterError> {
        use fbx_journal::{PilotEvent, PilotKind};
        let at = r.position;
        match pilot {
            PilotEvent::Zr(zr) if matches!(zr.kind(), "deposit_address" | "house_address") => {
                let event = CustodyEvent::Pilot(Box::new(pilot.clone()));
                let hash = self.pilot_hash()?;
                if zr.kind() == "house_address" {
                    self.consume_pilot_signature(&event, hash, at.generation())?;
                    return self.add_zr_house_address(zr, at);
                }
                let account = r
                    .account
                    .ok_or_else(|| WriterError::refused("a deposit_address of no account"))?;
                let (rail, address, index) = crate::ledgers::zr_address(zr)?;
                if self.check_address(account, &rail, &address)?.is_some() {
                    return Err(WriterError::refused(
                        "a second deposit_address of a bound address",
                    ));
                }
                self.check_seat_index(&rail, index)?;
                self.consume_seat_signature(&event, hash, at.generation(), account)?;
                self.bind(account, &rail, &address, at);
                Ok(())
            }
            PilotEvent::Zr(zr) => self.book_receipt(r, pilot, zr),
            PilotEvent::Deposit { base, origin } => {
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
                match self.classify(&rail, &identity, block, Some(origin), r.time)? {
                    Classified::Repeat(_) => Ok(()),
                    Classified::New(new) => {
                        self.dispose(&rail, identity, new, block, at, utc_day(r.time))
                    }
                }
            }
            PilotEvent::Prepared { .. } => {
                self.prepared(&CustodyEvent::Pilot(Box::new(pilot.clone())), at)
            }
            PilotEvent::HouseAddress { .. } => Err(WriterError::refused(
                "a pilot-rules house address carries its index",
            )),
            PilotEvent::Kind(kind) => {
                let event = CustodyEvent::Pilot(Box::new(pilot.clone()));
                if !matches!(
                    kind,
                    PilotKind::FundingStop { .. } | PilotKind::AttemptAuthorized { .. }
                ) {
                    let hash = self.pilot_hash()?;
                    self.consume_pilot_signature(&event, hash, at.generation())?;
                }
                self.inventory_transition(&event, at, r.time)
            }
        }
    }

    /// Books a plan 1zr resolution, and a completion or paid-twice record whose `gas` is null
    /// (a Bitcoin receipt), as the writer books them; a record with receipt gas, and any other
    /// plan 1zr record but an address, is refused, as the writer writes no snapshot over one
    /// (plan 1zr section 9, S4 build choices).
    fn book_receipt(
        &mut self,
        r: &Record,
        pilot: &fbx_journal::PilotEvent,
        zr: &fbx_journal::ZrEvent,
    ) -> Result<(), WriterError> {
        let at = r.position;
        if zr.kind() == "attempt_resolved" {
            let event = CustodyEvent::Pilot(Box::new(pilot.clone()));
            let hash = self.pilot_hash()?;
            self.consume_pilot_signature(&event, hash, at.generation())?;
            return self.inventory_transition(&event, at, r.time);
        }
        if !matches!(zr.kind(), "withdrawal_completed" | "withdrawal_paid_twice") {
            return Err(WriterError::refused(crate::ledgers::ZR_LATER));
        }
        let receipt = crate::ledgers::receipt_of(zr)?;
        if receipt.gas.is_some() {
            return Err(WriterError::refused(crate::ledgers::ZR_LATER));
        }
        if zr.kind() == "withdrawal_completed" {
            self.completed(receipt.id, receipt.occurrence, receipt.landing, at)?;
        } else {
            self.paid(receipt.id, receipt.occurrence, receipt.landing, at)?;
        }
        Ok(())
    }

    fn book_other(&mut self, r: &Record, event: &CustodyEvent) -> Result<(), WriterError> {
        let at = r.position;
        match event {
            CustodyEvent::KeyCreated { .. }
            | CustodyEvent::KeyScopesChanged { .. }
            | CustodyEvent::KeyRevoked { .. } => {
                let account = r
                    .account
                    .ok_or_else(|| WriterError::refused("a key record of no account"))?;
                if self.key_event(account, event, at)?.is_some() {
                    return Err(WriterError::refused("a reused creation operation id"));
                }
            }
            CustodyEvent::WithdrawalRequested { .. } => {
                let account = r
                    .account
                    .ok_or_else(|| WriterError::unexpected("a request of no account"))?;
                self.requested(account, event, utc_day(r.time), at)?;
            }
            CustodyEvent::WithdrawalCancelled { id } => self.cancelled(*id, at)?,
            CustodyEvent::WithdrawalPrepared { .. } => self.prepared(event, at)?,
            CustodyEvent::WithdrawalSent { id, attempt, .. } => self.sent(*id, *attempt, at)?,
            CustodyEvent::WithdrawalBroadcast {
                id,
                attempt,
                result,
                reason,
            } => self.broadcast(*id, *attempt, *result, reason.clone(), at)?,
            CustodyEvent::WithdrawalReopened {
                id,
                attempt,
                occurrence,
            } => {
                self.reopened(*id, *attempt, *occurrence, at)?;
            }
            CustodyEvent::WithdrawalPaidTwiceReversed {
                id,
                attempt,
                occurrence,
            } => {
                self.unpaid(*id, *attempt, *occurrence, at)?;
            }
            CustodyEvent::WithdrawalFailed {
                id,
                occurrence,
                proof,
                network_fee,
                ..
            } => {
                self.failed(*id, *occurrence, proof, *network_fee, at)?;
            }
            CustodyEvent::WithdrawalFailureReversed { id, occurrence } => {
                self.unfailed(*id, *occurrence, at)?;
            }
            CustodyEvent::CustodyCursor {
                rail,
                feed,
                position,
            } => self.cursor_moved(rail, *feed, *position, at),
            CustodyEvent::Reconciliation {
                asset,
                cut,
                difference,
                ..
            } => self.reconciled(*asset, *cut, *difference, at),
            CustodyEvent::HouseAdjusted {
                asset,
                amount,
                nonce,
                ..
            } => {
                self.nonces.insert(*nonce);
                let total = self.adjusted.entry(*asset).or_insert(0);
                *total = total
                    .checked_add(*amount)
                    .ok_or_else(|| WriterError::unexpected("adjustments past 2^127"))?;
                if let Some(rec) = self.reconciled.get_mut(asset) {
                    rec.adjusted_since = true;
                }
            }
            CustodyEvent::LimitsChanged { limits, nonce, .. } => {
                self.limits = **limits;
                self.nonces.insert(*nonce);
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
            | CustodyEvent::WithdrawalCompleted { .. }
            | CustodyEvent::WithdrawalPaidTwice { .. } => {}
        }
        Ok(())
    }

    /// Checks that `history`, these ledgers' keys as the journal books them, holds exactly what
    /// the object restored into `self` holds, and then takes from it what the object does not
    /// carry: every record's position, each disposition's rail and reason, and the removals and
    /// credits out of earlier occurrences. The error names the first part that differs.
    pub(crate) fn fill_from(&mut self, mut history: Self) -> Result<(), String> {
        history.take_marks(self)?;
        let ours = self.history_parts()?;
        let theirs = history.history_parts()?;
        if ours.len() != theirs.len() {
            return Err(
                "its custody history holds a different number of parts than the journal's"
                    .to_owned(),
            );
        }
        for ((name, mine), (_, journal)) in ours.iter().zip(&theirs) {
            if mine != journal {
                return Err(format!(
                    "its custody {name} differ from what the journal's records give"
                ));
            }
        }
        if self
            .adjusted
            .iter()
            .filter(|(_, v)| **v != 0)
            .collect::<Vec<_>>()
            != history
                .adjusted
                .iter()
                .filter(|(_, v)| **v != 0)
                .collect::<Vec<_>>()
        {
            return Err(
                "its adjusted differs from the journal's house_adjusted amounts".to_owned(),
            );
        }
        if self.key_value() != history.key_value() {
            return Err("its keys differ from what the journal records give".to_owned());
        }
        if self.deposit_daily_value()? != history.deposit_daily_value()? {
            return Err("its deposit_daily differs from the journal's credits".to_owned());
        }
        self.key_state = history.key_state;
        self.bindings = history.bindings;
        self.owners = history.owners;
        self.houses = history.houses;
        self.dispositions = history.dispositions;
        self.removals = history.removals;
        self.credits_out = history.credits_out;
        self.withdrawals = history.withdrawals;
        self.executions = history.executions;
        self.receipt_gas = history.receipt_gas;
        self.gas_failures = history.gas_failures;
        self.auth_times = history.auth_times;
        self.client_ids = history.client_ids;
        self.cursors = history.cursors;
        self.reconciled = history.reconciled;
        Ok(())
    }

    /// Takes the high-water times `object` carries (plan 1zs section 4, slice 15 part 1): each
    /// authorization's and each owner wallet's, refusing one whose `time` differs from what
    /// this history gives or whose `time_high` is below it, since the history's custody records
    /// are a subset of the records that moved it. A pending wallet whose taken `time_high`
    /// reaches its `active_at` is active, as replay has it.
    fn take_marks(&mut self, object: &Self) -> Result<(), String> {
        for (key, (time, high)) in &mut self.auth_times {
            let (carried, carried_high) = object
                .auth_times
                .get(key)
                .copied()
                .ok_or_else(|| format!("authorization {}/{} has no time", key.0, key.1))?;
            if carried != *time {
                return Err(format!(
                    "its time of authorization {}/{} is not the journal's",
                    key.0, key.1
                ));
            }
            if carried_high < *high {
                return Err(format!(
                    "its time_high of authorization {}/{} is below what the journal's records give",
                    key.0, key.1
                ));
            }
            *high = carried_high;
        }
        let state = &mut *self.key_state;
        for (key, wallet) in &mut state.wallets {
            let scanned = state.wallet_high.get(key).copied().unwrap_or(wallet.added);
            let carried = object
                .key_state
                .wallet_high
                .get(key)
                .copied()
                .ok_or_else(|| format!("owner wallet {} {} has no time_high", key.0, key.1))?;
            if carried < scanned {
                return Err(format!(
                    "its time_high of owner wallet {} {} is below what the journal's records give",
                    key.0, key.1
                ));
            }
            state.wallet_high.insert(key.clone(), carried);
            if wallet.state == WalletStatus::Pending && wallet.active_at <= carried {
                wallet.state = WalletStatus::Active;
            }
        }
        Ok(())
    }

    /// Each high-water time `object` carries that the journal bounds from above (plan 1zs
    /// section 4, slice 15 part 1), with this history's scanned floor: an authorization's from
    /// its record through its preparation, else through `through`, and an owner wallet's from
    /// its newest add or confirmation through `through`, exact for a pending or active wallet.
    pub(crate) fn mark_ranges(&self, object: &Self, through: u64) -> Vec<MarkRange> {
        let mut out = Vec::new();
        for (id, w) in &self.withdrawals {
            for (n, a) in &w.authorized {
                let (Some((_, scanned)), Some((_, carried))) = (
                    self.auth_times.get(&(*id, *n)),
                    object.auth_times.get(&(*id, *n)),
                ) else {
                    continue;
                };
                out.push(MarkRange {
                    what: format!("authorization {id}/{n}"),
                    carried: *carried,
                    scanned: *scanned,
                    first: a.position.seq(),
                    last: w.attempts.get(n).map_or(through, |p| p.prepared.seq()),
                    exact: false,
                });
            }
        }
        for (key, w) in &self.key_state.wallets {
            let (Some(carried), Some(start)) = (
                object.key_state.wallet_high.get(key),
                w.events
                    .iter()
                    .rev()
                    .find(|e| e.kind != WalletEventKind::Removed),
            ) else {
                continue;
            };
            let state = object
                .key_state
                .wallets
                .get(key)
                .map_or(w.state, |o| o.state);
            out.push(MarkRange {
                what: format!("owner wallet {} {}", key.0, key.1),
                carried: *carried,
                scanned: self
                    .key_state
                    .wallet_high
                    .get(key)
                    .copied()
                    .unwrap_or(w.added),
                first: start.position.seq(),
                last: through,
                exact: matches!(state, WalletStatus::Pending | WalletStatus::Active),
            });
        }
        out
    }

    /// The parts of encoding 4's custody map that hold keys rather than money.
    fn history_parts(&self) -> Result<Vec<(&'static str, Value)>, String> {
        let (addresses, houses) = self.addresses_value();
        let (withdrawals, client_ids) = self.withdrawals_value()?;
        let (cursors, nonces, reconciled, _) = self.reconciliation_value();
        let mut parts = vec![
            ("addresses", addresses),
            ("house addresses", houses),
            ("dispositions", self.dispositions_value()?),
            ("withdrawals", withdrawals),
            ("client ids", client_ids),
            ("cursors", cursors),
            ("nonces", nonces),
            ("reconciliations", reconciled),
        ];
        if self.is_pilot_rules() {
            parts.push(("owner wallets", self.owner_wallets_value()?));
            parts.push(("enrolled seats", self.enrolled_value()));
            parts.push(("rail flags", self.rail_flags_value()));
            parts.push(("house records", self.house_records_value()));
            parts.push(("authorizations", self.authorizations_value()?));
            parts.push(("highest fence", self.highest_fence_value()));
            parts.push(("launch hash", self.launch_hash_value()?));
        }
        Ok(parts)
    }
}
