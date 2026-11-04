use std::collections::{BTreeMap, BTreeSet};

use fbx_core::engine::{
    BTC_FAUCET_LOTS, Engine, EngineConfig, Fills, OpenOrder, Place, QueuedRequest, Reply,
    USDT_FAUCET_MICROS,
};
use fbx_core::{AccountId, BatchId, Lots, OrderId, Price, Seq, Side, curves};
use fbx_journal::{Asset, Body, Position, Record, RecordedOutcome};

use crate::error::WriterError;
use crate::writer::{RULE_VERSION, State, commitment};

/// Rebuilds the engine from the journal, checking every record against what the engine does:
/// requests are made again at their recorded positions, and outcomes are applied as recorded
/// (spec 1 Records 4).
pub(crate) fn replay(records: &[Record]) -> Result<(Engine, State), WriterError> {
    let mut r = Replay {
        engine: Engine::new(EngineConfig::spec1()),
        state: State::default(),
        expired: BTreeSet::new(),
    };
    let mut i = 0_usize;
    while let Some(record) = records.get(i) {
        let rest = records.get(i.saturating_add(1)..).unwrap_or_default();
        let used = if let Body::Outcome {
            batch,
            outcome,
            curves,
        } = &record.body
        {
            r.outcome(record.position, *batch, *outcome, curves, rest)?
        } else {
            r.record(record)?;
            0
        };
        i = i.saturating_add(used).saturating_add(1);
    }
    let end = records.last().map(|l| l.position);
    if let Some(order) = r.expired.first() {
        return Err(WriterError::replay(
            end.unwrap_or(Position::new(fbx_journal::Generation::new(0), 0)),
            format!("order {} expired with no record", order.get()),
        ));
    }
    if r.engine.queued_len() > 0 && !r.engine.is_sealed() {
        return Err(WriterError::replay(
            end.unwrap_or(Position::new(fbx_journal::Generation::new(0), 0)),
            "an outcome transaction ends with requests still queued",
        ));
    }
    Ok((r.engine, r.state))
}

struct Replay {
    engine: Engine,
    state: State,
    expired: BTreeSet<OrderId>,
}

fn id(order: u64) -> OrderId {
    OrderId::new(u128::from(order))
}

fn expect(at: Position, got: &Reply, want: &Reply) -> Result<(), WriterError> {
    if got == want {
        Ok(())
    } else {
        Err(WriterError::replay(
            at,
            format!("the engine answers {got:?}, the record says {want:?}"),
        ))
    }
}

impl Replay {
    fn record(&mut self, r: &Record) -> Result<(), WriterError> {
        let at = r.position;
        let seq = Seq::new(at.seq());
        let fail = |detail: String| WriterError::replay(at, detail);
        let account = || r.account.ok_or_else(|| fail("no account".into()));
        match &r.body {
            Body::Launch { .. }
            | Body::ClockSample { .. }
            | Body::SealSkipped { .. }
            | Body::RegionLossRecovery { .. } => {}
            Body::AccountOpened => self
                .engine
                .open_account(account()?, seq)
                .map_err(|e| fail(e.to_string()))?,
            Body::FaucetCredit {
                day,
                usdt_micros,
                btc_lots,
            } => {
                if u128::from(*usdt_micros) != USDT_FAUCET_MICROS
                    || btc_lots.get() != BTC_FAUCET_LOTS
                {
                    return Err(fail("a faucet credit of other amounts".into()));
                }
                self.engine
                    .faucet(account()?, *day)
                    .map_err(|e| fail(e.to_string()))?;
            }
            Body::Balance {
                asset,
                available,
                reserved,
            } => {
                let f = self.engine.funds(account()?);
                let held = match asset {
                    Asset::Usdt => (f.usdt_available, f.usdt_reserved),
                    Asset::Btc => (
                        u128::from(f.btc_available_lots),
                        u128::from(f.btc_reserved_lots),
                    ),
                };
                if held != (*available, *reserved) {
                    return Err(fail(format!(
                        "the engine holds {held:?}, the record {:?}",
                        (available, reserved)
                    )));
                }
            }
            Body::OrderAccepted { .. }
            | Body::OrderRejected { .. }
            | Body::OrderCancelled { .. }
            | Body::OrderModified { .. }
            | Body::OrderReplaced { .. }
            | Body::CancelAll { .. }
            | Body::RequestQueued { .. }
            | Body::RequestRefused { .. } => self.order(r)?,
            Body::Seal {
                scheduled,
                rule_version,
                reference,
                commitment: recorded,
            } => {
                if *rule_version != RULE_VERSION {
                    return Err(fail(format!("rule version {rule_version}")));
                }
                self.engine
                    .seal(BatchId::new(at.seq()), *reference)
                    .map_err(|e| fail(e.to_string()))?;
                self.state.batches.insert(at.seq(), at);
                let c = commitment(&self.engine, &self.state, at, *scheduled, *reference)?;
                if c != *recorded {
                    return Err(fail(format!("the sealed state gives C = {c}")));
                }
                self.state.sealed = Some(at);
                self.state.reference = *reference;
            }
            Body::OrderExpired { order } => {
                if !self.expired.remove(&id(*order)) {
                    return Err(fail(format!("order {order} did not expire")));
                }
            }
            Body::Fill { .. } | Body::Rotation { .. } | Body::Outcome { .. } => {
                return Err(fail("outside an outcome transaction".into()));
            }
        }
        Ok(())
    }

    fn placed(&mut self, r: &Record) -> Result<(), WriterError> {
        let at = r.position;
        let (client_id, side, price, lots, tif, reference, want) = match &r.body {
            Body::OrderAccepted {
                client_id,
                side,
                price,
                lots,
                tif,
                reference,
            } => (
                client_id,
                side,
                price,
                lots,
                tif,
                reference,
                Reply::Accepted {
                    order: id(at.seq()),
                },
            ),
            Body::OrderRejected {
                client_id,
                side,
                price,
                lots,
                tif,
                reference,
                reason,
            } => (
                client_id,
                side,
                price,
                lots,
                tif,
                reference,
                Reply::Rejected(*reason),
            ),
            _ => return Err(WriterError::replay(at, "not a placement")),
        };
        let place = Place {
            account: r
                .account
                .ok_or_else(|| WriterError::replay(at, "no account"))?,
            client_id: *client_id,
            side: *side,
            price: *price,
            lots: *lots,
            tif: *tif,
        };
        let got = self
            .engine
            .place(place, Seq::new(at.seq()), *reference)
            .reply;
        expect(at, &got, &want)
    }

    fn order(&mut self, r: &Record) -> Result<(), WriterError> {
        let at = r.position;
        let seq = Seq::new(at.seq());
        let fail = |detail: String| WriterError::replay(at, detail);
        let account = || r.account.ok_or_else(|| fail("no account".into()));
        match &r.body {
            Body::OrderAccepted { .. } | Body::OrderRejected { .. } => self.placed(r)?,
            Body::OrderCancelled { order, queued_at } => {
                let want = Reply::Cancelled { order: id(*order) };
                if let Some(q) = queued_at {
                    self.queued(r, *q, &want)?;
                } else {
                    let got = self.engine.cancel(account()?, id(*order), seq).reply;
                    expect(at, &got, &want)?;
                }
            }
            Body::OrderModified {
                order,
                lots,
                queued_at,
            } => {
                let want = Reply::Modified { order: id(*order) };
                if let Some(q) = queued_at {
                    self.queued(r, *q, &want)?;
                } else {
                    let acc = account()?;
                    let open = self.open(at, acc, id(*order))?;
                    let got = self
                        .engine
                        .modify(acc, id(*order), open.price, *lots, open.lots, seq, None)
                        .reply;
                    expect(at, &got, &want)?;
                }
            }
            Body::OrderReplaced {
                order,
                price,
                lots,
                reference,
                queued_at,
            } => {
                let want = Reply::Replaced {
                    old: id(*order),
                    new: id(at.seq()),
                };
                if let Some(q) = queued_at {
                    self.queued(r, *q, &want)?;
                } else {
                    let acc = account()?;
                    let open = self.open(at, acc, id(*order))?;
                    let got = self
                        .engine
                        .modify(acc, id(*order), *price, *lots, open.lots, seq, *reference)
                        .reply;
                    expect(at, &got, &want)?;
                }
            }
            Body::CancelAll { cancelled, queued } => {
                let got = self.engine.cancel_all(account()?, seq).reply;
                let want = Reply::CancelAll {
                    cancelled: cancelled.iter().map(|o| id(*o)).collect(),
                    queued: queued.iter().map(|o| id(*o)).collect(),
                };
                expect(at, &got, &want)?;
            }
            Body::RequestQueued { order, request } => {
                let got = self.request(account()?, id(*order), *request, seq, None);
                expect(at, &got, &Reply::Queued { order: id(*order) })?;
            }
            Body::RequestRefused {
                order,
                request,
                reason,
                queued_at,
                reference,
            } => {
                let want = Reply::Rejected(*reason);
                if let Some(q) = queued_at {
                    self.queued(r, *q, &want)?;
                } else {
                    let got = self.request(account()?, id(*order), *request, seq, *reference);
                    expect(at, &got, &want)?;
                }
            }
            _ => return Err(fail("not a request on an order".into())),
        }
        Ok(())
    }

    fn open(
        &self,
        at: Position,
        account: AccountId,
        order: OrderId,
    ) -> Result<OpenOrder, WriterError> {
        self.engine
            .open_orders(account)
            .into_iter()
            .find(|o| o.id == order)
            .ok_or_else(|| WriterError::replay(at, format!("order {} is not open", order.get())))
    }

    fn request(
        &mut self,
        account: AccountId,
        order: OrderId,
        request: QueuedRequest,
        seq: Seq,
        reference: Option<Price>,
    ) -> Reply {
        match request {
            QueuedRequest::Cancel => self.engine.cancel(account, order, seq).reply,
            QueuedRequest::Modify {
                price,
                lots,
                expected,
            } => {
                self.engine
                    .modify(account, order, price, lots, expected, seq, reference)
                    .reply
            }
        }
    }

    fn queued(&mut self, r: &Record, queued_at: u64, want: &Reply) -> Result<(), WriterError> {
        let at = r.position;
        let next = self
            .engine
            .next_queued()
            .map(|(made, account, ..)| (made.get(), account));
        if next != r.account.map(|a| (queued_at, a)) {
            return Err(WriterError::replay(
                at,
                format!("the next queued request is {next:?}"),
            ));
        }
        let (_, answer) = self
            .engine
            .apply_queued(Seq::new(at.seq()), self.state.reference)
            .ok_or_else(|| WriterError::replay(at, "nothing to apply"))?;
        expect(at, &answer.reply, want)
    }

    fn outcome(
        &mut self,
        at: Position,
        batch: Position,
        outcome: RecordedOutcome,
        recorded: &[(Price, Lots, Lots)],
        rest: &[Record],
    ) -> Result<usize, WriterError> {
        let fail = |detail: String| WriterError::replay(at, detail);
        if let Some(order) = self.expired.first() {
            return Err(fail(format!(
                "order {} expired with no record",
                order.get()
            )));
        }
        if self.state.sealed != Some(batch) {
            return Err(fail(format!("batch {batch} is not the sealed batch")));
        }
        let orders = self.engine.sealed_orders();
        let depth = match outcome {
            RecordedOutcome::Hold(_) => Vec::new(),
            RecordedOutcome::Clear { .. } | RecordedOutcome::NoTrade => curves(&orders)?,
        };
        if depth != recorded {
            return Err(fail("the curves are not the sealed book's".into()));
        }
        let sealed: BTreeMap<OrderId, (AccountId, Side)> =
            orders.iter().map(|o| (o.id, (o.account, o.side))).collect();
        let mut lots = BTreeMap::new();
        let mut winners = BTreeSet::new();
        let mut used = 0_usize;
        let (mut bought, mut sold) = (0_u64, 0_u64);
        for r in rest {
            match &r.body {
                Body::Fill {
                    order,
                    lots: filled,
                    price,
                } => {
                    let RecordedOutcome::Clear { price: p, .. } = outcome else {
                        return Err(fail("a fill without a clear".into()));
                    };
                    let (owner, side) = sealed
                        .get(&id(*order))
                        .copied()
                        .ok_or_else(|| fail(format!("order {order} was not sealed")))?;
                    if *price != p || r.account != Some(owner) {
                        return Err(fail(format!("the fill of order {order} does not fit")));
                    }
                    if lots.insert(id(*order), *filled).is_some() {
                        return Err(fail(format!("order {order} filled twice")));
                    }
                    let total = if side == Side::Buy {
                        &mut bought
                    } else {
                        &mut sold
                    };
                    *total = total
                        .checked_add(filled.get())
                        .ok_or_else(|| fail("fills overflow".into()))?;
                }
                Body::Rotation { number } => {
                    let account = r
                        .account
                        .ok_or_else(|| fail("a rotation with no account".into()))?;
                    if *number != batch.seq() || !winners.insert(account) {
                        return Err(fail("a rotation that does not fit".into()));
                    }
                }
                _ => break,
            }
            used = used.saturating_add(1);
        }
        let fills = match outcome {
            RecordedOutcome::Clear { price, volume } => {
                if bought != volume.get() || sold != volume.get() {
                    return Err(fail("the fills do not add up to the volume".into()));
                }
                Some(Fills {
                    price,
                    lots,
                    tie_winners: winners,
                })
            }
            RecordedOutcome::NoTrade | RecordedOutcome::Hold(_) => {
                if used > 0 {
                    return Err(fail("fills or rotation without a clear".into()));
                }
                None
            }
        };
        self.expired = self
            .engine
            .apply_outcome(fills.as_ref())
            .map_err(|e| fail(e.to_string()))?
            .into_iter()
            .collect();
        self.state.sealed = None;
        Ok(used)
    }
}
