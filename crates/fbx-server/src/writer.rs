use std::collections::BTreeMap;
use std::fmt;
use std::time::Instant;

use fbx_core::engine::{
    Answer, BTC_FAUCET_LOTS, Engine, EngineConfig, Funds, Place, QueuedRequest, Reject, Reply,
    USDT_FAUCET_MICROS,
};
use fbx_core::{AccountId, BatchId, Lots, OrderId, Outcome, Price, Seq, curves};
use fbx_io::{Archiver, JournalDb, SegmentStore};
use fbx_journal::{
    Asset, Body, Chain, Checkpoint, Commitment, Generation, MAX_JSON_INT, Position, Record,
    RecordedOutcome, SealedOrder, SealedState, UtcMicros,
};

use crate::error::WriterError;
use crate::replay::replay;

/// The version of the market rules this writer seals and clears under.
pub const RULE_VERSION: u32 = 1;

/// A request from an account, as the API hands it to the writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// Open an account.
    OpenAccount(AccountId),
    /// Claim the day's test assets.
    Faucet(AccountId, u32),
    /// Place an order.
    Place(Place),
    /// Cancel an order.
    Cancel {
        /// The account.
        account: AccountId,
        /// The order.
        order: OrderId,
    },
    /// Modify an order.
    Modify {
        /// The account.
        account: AccountId,
        /// The order.
        order: OrderId,
        /// The new limit.
        price: Price,
        /// The new size.
        lots: Lots,
        /// The size the request expects the order to have.
        expected: Lots,
    },
    /// Cancel every order of the account.
    CancelAll(AccountId),
}

/// A handled request: its answer and the journal position it depends on. The API replies only
/// once the archive has acknowledged that position (spec 1 Records 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handled {
    /// The last record written when the request was handled.
    pub position: Position,
    /// The answer.
    pub answer: Answer,
}

#[derive(Debug, Default)]
pub(crate) struct State {
    pub(crate) batches: BTreeMap<u64, Position>,
    pub(crate) sealed: Option<Position>,
    pub(crate) reference: Option<Price>,
}

struct Tx {
    chain: Chain,
    time: UtcMicros,
    records: Vec<Record>,
}

impl Tx {
    fn next(&self) -> Result<u64, WriterError> {
        self.chain
            .head()
            .position
            .seq()
            .checked_add(1)
            .ok_or_else(|| WriterError::unexpected("sequence numbers ran out"))
    }

    fn push(&mut self, account: Option<AccountId>, body: Body) -> Result<(), WriterError> {
        let record = self.chain.append(self.time, account, body)?;
        self.records.push(record);
        Ok(())
    }
}

/// The one writer: the engine, the journal database and the bucket in one sequence (spec 1
/// rule 4 and Records 3 and 4).
///
/// Every request, seal and outcome changes the engine and writes its records in one database
/// transaction. A restart replays the journal into the engine; a batch that has an outcome
/// record is applied as recorded, never cleared again. After any failure the writer stops.
pub struct Writer {
    db: JournalDb,
    store: SegmentStore,
    archiver: Archiver,
    chain: Chain,
    engine: Engine,
    state: State,
    renewed: Instant,
    stopped: bool,
}

impl fmt::Debug for Writer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Writer")
            .field("head", &self.chain.head())
            .field("sealed", &self.state.sealed)
            .field("stopped", &self.stopped)
            .finish_non_exhaustive()
    }
}

impl Writer {
    /// Starts under the lease `db` holds: launches the journal as `generation` if it is empty,
    /// else replays it. A sealed batch with no outcome record gets its outcome now.
    ///
    /// # Errors
    ///
    /// Fails if the journal does not replay as written, and on a database or storage error.
    pub async fn start(
        mut db: JournalDb,
        store: SegmentStore,
        generation: Generation,
        now: UtcMicros,
    ) -> Result<Self, WriterError> {
        db.renew().await?;
        let renewed = Instant::now();
        let records = db.records(1).await?;
        let (chain, engine, state) = if let Some(last) = records.last() {
            let (engine, state) = replay(&records)?;
            let head = Checkpoint::new(last.position, last.hash()?);
            (Chain::resume(head), engine, state)
        } else {
            let (chain, launch) = Chain::launch(generation, now, RULE_VERSION)?;
            db.append(std::slice::from_ref(&launch)).await?;
            (chain, Engine::new(EngineConfig::spec1()), State::default())
        };
        let archiver = Archiver::reconcile(&db, &store).await?;
        let mut writer = Self {
            db,
            store,
            archiver,
            chain,
            engine,
            state,
            renewed,
            stopped: false,
        };
        if writer.engine.is_sealed() {
            writer.outcome(now).await?;
        }
        Ok(writer)
    }

    /// Handles one request at `now`, checked against `reference`.
    ///
    /// # Errors
    ///
    /// Fails with [`WriterError::is_input`], changing nothing, if a number in the request is
    /// above 2^53 - 1; otherwise a failure stops the writer.
    pub async fn handle(
        &mut self,
        request: Request,
        now: UtcMicros,
        reference: Option<Price>,
    ) -> Result<Handled, WriterError> {
        self.running()?;
        in_range(&request, reference)?;
        let result = self.apply(request, now, reference).await;
        self.stop_on(result)
    }

    /// Seals the open batch for the `scheduled` time at `now`, with the frozen `reference`,
    /// and journals the commitment `C`. Returns the batch id.
    ///
    /// # Errors
    ///
    /// Fails if a batch is already sealed or the reference is above 2^53 - 1, changing nothing;
    /// otherwise a failure stops the writer.
    pub async fn seal(
        &mut self,
        scheduled: UtcMicros,
        now: UtcMicros,
        reference: Option<Price>,
    ) -> Result<Position, WriterError> {
        self.running()?;
        price_in_range(reference, "the reference")?;
        if self.engine.is_sealed() {
            return Err(WriterError::unexpected("a batch is already sealed"));
        }
        let result = self.seal_now(scheduled, now, reference).await;
        self.stop_on(result)
    }

    /// Clears the sealed batch and journals the outcome transaction: the outcome, fills,
    /// rotation changes, expiries, balances and then the queued requests (Records 4).
    ///
    /// # Errors
    ///
    /// Fails if no batch is sealed, changing nothing; otherwise a failure stops the writer.
    pub async fn outcome(&mut self, now: UtcMicros) -> Result<Position, WriterError> {
        self.running()?;
        if !self.engine.is_sealed() {
            return Err(WriterError::unexpected("no batch is sealed"));
        }
        let result = self.clear(now).await;
        self.stop_on(result)
    }

    /// Puts the records not yet in the bucket there and returns the last acknowledged one.
    ///
    /// # Errors
    ///
    /// A failure stops the writer.
    pub async fn archive(&mut self) -> Result<Option<Checkpoint>, WriterError> {
        self.running()?;
        let result = self
            .archiver
            .step(&mut self.db, &self.store)
            .await
            .map_err(WriterError::from);
        self.stop_on(result)
    }

    /// Extends the lease.
    ///
    /// # Errors
    ///
    /// A failure stops the writer.
    pub async fn renew(&mut self) -> Result<(), WriterError> {
        self.running()?;
        let result = self.renew_now().await;
        self.stop_on(result)
    }

    async fn renew_now(&mut self) -> Result<(), WriterError> {
        let started = Instant::now();
        self.db.renew().await?;
        self.renewed = started;
        Ok(())
    }

    /// Every record in the journal, in order.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn records(&self) -> Result<Vec<Record>, WriterError> {
        Ok(self.db.records(1).await?)
    }

    /// The engine.
    #[must_use]
    pub const fn engine(&self) -> &Engine {
        &self.engine
    }

    fn running(&self) -> Result<(), WriterError> {
        if self.stopped {
            Err(WriterError::stopped())
        } else {
            Ok(())
        }
    }

    fn stop_on<T>(&mut self, result: Result<T, WriterError>) -> Result<T, WriterError> {
        if result.is_err() {
            self.stopped = true;
        }
        result
    }

    fn tx(&self, time: UtcMicros) -> Tx {
        Tx {
            chain: self.chain.clone(),
            time,
            records: Vec::new(),
        }
    }

    async fn commit(&mut self, tx: Tx) -> Result<Position, WriterError> {
        if !tx.records.is_empty() {
            if self.renewed.elapsed() >= self.db.ttl().checked_div(3).unwrap_or_default() {
                self.renew_now().await?;
            }
            self.db.append(&tx.records).await?;
            self.chain = tx.chain;
        }
        Ok(self.chain.head().position)
    }

    fn funds(&self, accounts: impl IntoIterator<Item = AccountId>) -> BTreeMap<AccountId, Funds> {
        accounts
            .into_iter()
            .map(|a| (a, self.engine.funds(a)))
            .collect()
    }

    fn balances(
        &self,
        before: &BTreeMap<AccountId, Funds>,
        tx: &mut Tx,
    ) -> Result<(), WriterError> {
        for (account, old) in before {
            let new = self.engine.funds(*account);
            if (new.usdt_available, new.usdt_reserved) != (old.usdt_available, old.usdt_reserved) {
                tx.push(
                    Some(*account),
                    Body::Balance {
                        asset: Asset::Usdt,
                        available: new.usdt_available,
                        reserved: new.usdt_reserved,
                    },
                )?;
            }
            if (new.btc_available_lots, new.btc_reserved_lots)
                != (old.btc_available_lots, old.btc_reserved_lots)
            {
                tx.push(
                    Some(*account),
                    Body::Balance {
                        asset: Asset::Btc,
                        available: u128::from(new.btc_available_lots),
                        reserved: u128::from(new.btc_reserved_lots),
                    },
                )?;
            }
        }
        Ok(())
    }

    async fn apply(
        &mut self,
        request: Request,
        now: UtcMicros,
        reference: Option<Price>,
    ) -> Result<Handled, WriterError> {
        let mut tx = self.tx(now);
        let seq = Seq::new(tx.next()?);
        let answer = match request {
            Request::OpenAccount(account) => match self.engine.open_account(account, seq) {
                Ok(()) => {
                    tx.push(Some(account), Body::AccountOpened)?;
                    done(Reply::Done)
                }
                Err(reason) => done(Reply::Rejected(reason)),
            },
            Request::Faucet(account, day) => self.faucet(&mut tx, account, day)?,
            Request::Place(place) => {
                if let Some(first) = self.engine.remembered(place.account, place.client_id) {
                    return Ok(Handled {
                        position: self.chain.head().position,
                        answer: first.clone(),
                    });
                }
                self.place(&mut tx, place, seq, reference)?
            }
            Request::Cancel { account, order } => self.cancel(&mut tx, account, order, seq)?,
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
                    ref other => return Err(WriterError::unexpected(format!("{other:?}"))),
                };
                tx.push(Some(account), body)?;
                self.balances(&before, &mut tx)?;
                answer
            }
            Request::CancelAll(account) => {
                let before = self.funds([account]);
                let answer = self.engine.cancel_all(account, seq);
                let Reply::CancelAll { cancelled, queued } = &answer.reply else {
                    return Err(WriterError::unexpected(format!("{:?}", answer.reply)));
                };
                tx.push(
                    Some(account),
                    Body::CancelAll {
                        cancelled: numbers(cancelled)?,
                        queued: numbers(queued)?,
                    },
                )?;
                self.balances(&before, &mut tx)?;
                answer
            }
        };
        let position = self.commit(tx).await?;
        Ok(Handled { position, answer })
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
            ref other => return Err(WriterError::unexpected(format!("{other:?}"))),
        };
        tx.push(Some(account), body)?;
        self.balances(&before, tx)?;
        Ok(answer)
    }

    fn faucet(&mut self, tx: &mut Tx, account: AccountId, day: u32) -> Result<Answer, WriterError> {
        let before = self.funds([account]);
        if let Err(reason) = self.engine.faucet(account, day) {
            return Ok(done(Reply::Rejected(reason)));
        }
        tx.push(
            Some(account),
            Body::FaucetCredit {
                day,
                usdt_micros: u64::try_from(USDT_FAUCET_MICROS).map_err(WriterError::unexpected)?,
                btc_lots: Lots::new(BTC_FAUCET_LOTS),
            },
        )?;
        self.balances(&before, tx)?;
        Ok(done(Reply::Done))
    }

    fn place(
        &mut self,
        tx: &mut Tx,
        place: Place,
        seq: Seq,
        reference: Option<Price>,
    ) -> Result<Answer, WriterError> {
        let before = self.funds([place.account]);
        let answer = self.engine.place(place, seq, reference);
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
            ref other => return Err(WriterError::unexpected(format!("{other:?}"))),
        };
        tx.push(Some(place.account), body)?;
        self.balances(&before, tx)?;
        Ok(answer)
    }

    async fn seal_now(
        &mut self,
        scheduled: UtcMicros,
        now: UtcMicros,
        reference: Option<Price>,
    ) -> Result<Position, WriterError> {
        let mut tx = self.tx(now);
        let batch = Position::new(self.chain.head().position.generation(), tx.next()?);
        self.engine.seal(BatchId::new(batch.seq()), reference)?;
        self.state.batches.insert(batch.seq(), batch);
        let commitment = commitment(&self.engine, &self.state, batch, scheduled, reference)?;
        tx.push(
            None,
            Body::Seal {
                scheduled,
                rule_version: RULE_VERSION,
                reference,
                commitment,
            },
        )?;
        self.state.sealed = Some(batch);
        self.state.reference = reference;
        self.commit(tx).await?;
        Ok(batch)
    }

    async fn clear(&mut self, now: UtcMicros) -> Result<Position, WriterError> {
        let batch = self
            .state
            .sealed
            .ok_or_else(|| WriterError::unexpected("the sealed batch has no seal record"))?;
        let orders = self.engine.sealed_orders();
        let owners: BTreeMap<OrderId, AccountId> =
            orders.iter().map(|o| (o.id, o.account)).collect();
        let owner = |id: &OrderId| {
            owners.get(id).copied().ok_or_else(|| {
                WriterError::unexpected(format!("order {} was not sealed", id.get()))
            })
        };
        let before = self.funds(owners.values().copied());
        let applied = self.engine.outcome()?;
        let mut tx = self.tx(now);
        let (recorded, depth) = match &applied.outcome {
            Outcome::Clear(c) => (
                RecordedOutcome::Clear {
                    price: c.price,
                    volume: c.volume,
                },
                curves(&orders)?,
            ),
            Outcome::NoTrade => (RecordedOutcome::NoTrade, curves(&orders)?),
            Outcome::Hold(reason) => (RecordedOutcome::Hold(*reason), Vec::new()),
        };
        tx.push(
            None,
            Body::Outcome {
                batch,
                outcome: recorded,
                curves: depth,
            },
        )?;
        if let Outcome::Clear(c) = &applied.outcome {
            for (id, lots) in &c.fills {
                tx.push(
                    Some(owner(id)?),
                    Body::Fill {
                        order: number(*id)?,
                        lots: *lots,
                        price: c.price,
                    },
                )?;
            }
            for account in &c.tie_winners {
                tx.push(
                    Some(*account),
                    Body::Rotation {
                        number: batch.seq(),
                    },
                )?;
            }
        }
        for id in &applied.expired {
            tx.push(
                Some(owner(id)?),
                Body::OrderExpired {
                    order: number(*id)?,
                },
            )?;
        }
        self.balances(&before, &mut tx)?;
        self.state.sealed = None;
        self.drain(&mut tx)?;
        self.commit(tx).await
    }

    fn drain(&mut self, tx: &mut Tx) -> Result<(), WriterError> {
        let reference = self.state.reference;
        while let Some((made, account, order, request)) = self.engine.next_queued() {
            let before = self.funds([account]);
            let (_, answer) = self
                .engine
                .apply_queued(Seq::new(tx.next()?), reference)
                .ok_or_else(|| WriterError::unexpected("a queued request did not apply"))?;
            let id = number(order)?;
            let queued_at = Some(made.get());
            let body = match (answer.reply, request) {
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
                    refused(id, request, reason, queued_at, None)
                }
                (Reply::Rejected(reason), QueuedRequest::Modify { .. }) => {
                    refused(id, request, reason, queued_at, reference)
                }
                (other, _) => return Err(WriterError::unexpected(format!("{other:?}"))),
            };
            tx.push(Some(account), body)?;
            self.balances(&before, tx)?;
        }
        Ok(())
    }
}

/// The commitment `C` for the batch the engine has just sealed (spec 1 rule 11).
pub(crate) fn commitment(
    engine: &Engine,
    state: &State,
    batch: Position,
    scheduled: UtcMicros,
    reference: Option<Price>,
) -> Result<Commitment, WriterError> {
    let orders = engine
        .sealed_orders()
        .into_iter()
        .map(|order| {
            let at = state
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
        batch,
        scheduled,
        rule_version: RULE_VERSION,
        reference,
        rotation: engine.rotation(),
        orders: &orders,
    }
    .commitment()?)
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

pub(crate) fn number(order: OrderId) -> Result<u64, WriterError> {
    u64::try_from(order.get()).map_err(WriterError::unexpected)
}

fn numbers(orders: &[OrderId]) -> Result<Vec<u64>, WriterError> {
    orders.iter().map(|o| number(*o)).collect()
}

fn check(n: u64, what: &'static str) -> Result<(), WriterError> {
    if n > MAX_JSON_INT {
        Err(WriterError::input(what))
    } else {
        Ok(())
    }
}

fn price_in_range(price: Option<Price>, what: &'static str) -> Result<(), WriterError> {
    price.map_or(Ok(()), |p| check(p.ticks(), what))
}

fn in_range(request: &Request, reference: Option<Price>) -> Result<(), WriterError> {
    price_in_range(reference, "the reference")?;
    let order_in_range = |order: OrderId| {
        u64::try_from(order.get())
            .map_err(|_e| WriterError::input("the order id"))
            .and_then(|n| check(n, "the order id"))
    };
    match request {
        Request::OpenAccount(_) | Request::Faucet(..) | Request::CancelAll(_) => Ok(()),
        Request::Place(p) => {
            check(p.client_id, "the client order id")?;
            check(p.price.ticks(), "the price")?;
            check(p.lots.get(), "the size")
        }
        Request::Cancel { order, .. } => order_in_range(*order),
        Request::Modify {
            order,
            price,
            lots,
            expected,
            ..
        } => {
            order_in_range(*order)?;
            check(price.ticks(), "the price")?;
            check(lots.get(), "the size")?;
            check(expected.get(), "the expected size")
        }
    }
}
