use std::collections::{BTreeMap, BTreeSet};

use fbx_core::engine::{Fills, Place, QueuedRequest};
use fbx_core::{AccountId, OrderId, Price};
use fbx_journal::{Body, Chain, Record, RecordedOutcome};

use crate::book::{Book, Tx};
use crate::error::WriterError;
use crate::snapshot;
use crate::writer::{RULE_VERSION, Request};

/// Rebuilds the writer from the journal by writing it again.
///
/// Each record that starts a transaction gives the request, seal or outcome that made it; the
/// writer's own code makes it again on a copy of the chain, and the records it writes must equal
/// the journal's, field for field and hash for hash. So the chain is checked from launch, no
/// record can be missing, extra or changed, and a recorded outcome is applied as recorded,
/// never cleared again (spec 1 Records 4).
pub(crate) fn replay(records: &[Record]) -> Result<(Chain, Book), WriterError> {
    let first = records
        .first()
        .ok_or_else(|| WriterError::unexpected("an empty journal has nothing to replay"))?;
    let Body::Launch { rule_version } = first.body else {
        return Err(WriterError::replay(
            first.position,
            "the journal does not start with its launch",
        ));
    };
    if rule_version != RULE_VERSION {
        return Err(WriterError::replay(
            first.position,
            format!("rule version {rule_version}"),
        ));
    }
    let (mut chain, launch) = Chain::launch(first.position.generation(), first.time, rule_version)?;
    let listed = chain.append(first.time, None, Body::BookListed)?;
    same(records, 0, &[launch, listed])?;
    let mut book = Book::new();
    book.launched(first.time);
    replay_after(chain, book, records.get(2..).unwrap_or_default())
}

/// Writes `records` again after the state `chain` and `book` hold, as [`replay`] does after
/// the launch; a restart from a snapshot (spec 1 Records 6) starts here.
pub(crate) fn replay_after(
    mut chain: Chain,
    mut book: Book,
    records: &[Record],
) -> Result<(Chain, Book), WriterError> {
    let mut i = 0_usize;
    while let Some(r) = records.get(i) {
        let rest = records.get(i.saturating_add(1)..).unwrap_or_default();
        let tx = again(&mut book, &chain, r, rest).map_err(|e| {
            if e.is_replay() {
                e
            } else {
                WriterError::replay(r.position, e)
            }
        })?;
        same(records, i, &tx.records)?;
        i = i.saturating_add(tx.records.len());
        chain = tx.chain;
    }
    Ok((chain, book))
}

fn same(journal: &[Record], at: usize, written: &[Record]) -> Result<(), WriterError> {
    let end = at.saturating_add(written.len());
    match journal.get(at..end) {
        Some(held) if !written.is_empty() && held == written => Ok(()),
        _ => {
            let first = journal.get(at).map(|r| r.position);
            let differ = written
                .iter()
                .zip(journal.get(at..).unwrap_or_default())
                .find(|(w, j)| w != j);
            let detail = match differ {
                Some((w, j)) => format!(
                    "at {} the journal holds {:?} but the writer writes {:?}",
                    j.position, j.body, w.body
                ),
                None if written.is_empty() => "the writer writes no record here".to_owned(),
                None => format!(
                    "the journal ends before the writer's {} records",
                    written.len()
                ),
            };
            Err(WriterError::replay(
                first.unwrap_or(fbx_journal::Position::new(
                    fbx_journal::Generation::new(0),
                    0,
                )),
                detail,
            ))
        }
    }
}

fn again(book: &mut Book, chain: &Chain, r: &Record, rest: &[Record]) -> Result<Tx, WriterError> {
    let mut tx = Tx::new(chain.clone(), r.time);
    match &r.body {
        Body::Launch { .. } | Body::BookListed => {
            return Err(WriterError::replay(
                r.position,
                "a launch or a listing anywhere but the journal's first two records",
            ));
        }
        Body::RegionLossRecovery { parent, orphaned } => {
            if *parent != chain.head() {
                return Err(WriterError::replay(
                    r.position,
                    "a recovery not from the head",
                ));
            }
            let (recovered, record) =
                Chain::recover(r.position.generation(), *parent, orphaned.clone(), r.time)?;
            tx = Tx::new(recovered, r.time);
            tx.records.push(record);
            book.recovered(r.time);
        }
        Body::Snapshot { covers, format, .. } if (1..snapshot::FORMAT).contains(format) => {
            if *covers != chain.head().position {
                return Err(WriterError::replay(
                    r.position,
                    "a snapshot record that does not follow the record it covers",
                ));
            }
            tx.push(None, r.body.clone())?;
        }
        Body::Snapshot { format, .. } => {
            if *format != snapshot::FORMAT {
                return Err(WriterError::replay(
                    r.position,
                    format!("no encoder for snapshot format {format}"),
                ));
            }
            let head = chain.head();
            let digest = snapshot::digest(&snapshot::encode(head, book)?);
            tx.push(
                None,
                Body::Snapshot {
                    covers: head.position,
                    digest,
                    format: snapshot::FORMAT,
                },
            )?;
        }
        Body::ClockSample { .. } => {
            tx.push(r.account, r.body.clone())?;
        }
        Body::SealSkipped { scheduled, reason } => {
            book.check_scheduled(*scheduled)
                .map_err(|_e| WriterError::replay(r.position, "a scheduled time that goes back"))?;
            book.skipped(&mut tx, *scheduled, *reason)?;
        }
        Body::Seal {
            scheduled,
            reference,
            ..
        } => {
            book.check_scheduled(*scheduled)
                .map_err(|_e| WriterError::replay(r.position, "a scheduled time that goes back"))?;
            book.seal(&mut tx, *scheduled, *reference)?;
        }
        Body::Outcome {
            outcome,
            clock_error_ns,
            ..
        } => {
            book.settle(
                &mut tx,
                *outcome,
                recorded_fills(*outcome, rest).as_ref(),
                *clock_error_ns,
            )?;
        }
        _ => {
            let (request, reference) = request_of(book, r)?;
            book.request(&mut tx, request, reference)?;
        }
    }
    Ok(tx)
}

fn recorded_fills(outcome: RecordedOutcome, rest: &[Record]) -> Option<Fills> {
    let RecordedOutcome::Clear { price, .. } = outcome else {
        return None;
    };
    let mut lots = BTreeMap::new();
    let mut tie_winners = BTreeSet::new();
    for r in rest {
        match (&r.body, r.account) {
            (Body::Fill { order, lots: l, .. }, _) => {
                lots.insert(id(*order), *l);
            }
            (Body::Rotation { .. }, Some(account)) => {
                tie_winners.insert(account);
            }
            _ => break,
        }
    }
    Some(Fills {
        price,
        lots,
        tie_winners,
    })
}

fn id(order: u64) -> OrderId {
    OrderId::new(u128::from(order))
}

fn from_queued(account: AccountId, order: u64, request: QueuedRequest) -> Request {
    match request {
        QueuedRequest::Cancel => Request::Cancel {
            account,
            order: id(order),
        },
        QueuedRequest::Modify {
            price,
            lots,
            expected,
        } => Request::Modify {
            account,
            order: id(order),
            price,
            lots,
            expected,
        },
    }
}

/// The request that wrote `r` first in its transaction, and the reference it was checked
/// against.
fn request_of(book: &Book, r: &Record) -> Result<(Request, Option<Price>), WriterError> {
    let fail = |detail: &str| WriterError::replay(r.position, detail);
    let account = r
        .account
        .ok_or_else(|| fail("a request record with no account"))?;
    let open = |order: u64| {
        book.open(account, id(order))
            .ok_or_else(|| fail("a change to an order that is not open"))
    };
    Ok(match &r.body {
        Body::AccountOpened => (Request::OpenAccount(account), None),
        Body::FaucetCredit { day, .. } => (Request::Faucet(account, *day), None),
        Body::OrderAccepted {
            client_id,
            side,
            price,
            lots,
            tif,
            reference,
        }
        | Body::OrderRejected {
            client_id,
            side,
            price,
            lots,
            tif,
            reference,
            ..
        } => (
            Request::Place(Place {
                account,
                client_id: *client_id,
                side: *side,
                price: *price,
                lots: *lots,
                tif: *tif,
            }),
            *reference,
        ),
        Body::OrderCancelled {
            order,
            queued_at: None,
        } => (from_queued(account, *order, QueuedRequest::Cancel), None),
        Body::OrderModified {
            order,
            lots,
            queued_at: None,
        } => {
            let o = open(*order)?;
            (
                from_queued(
                    account,
                    *order,
                    QueuedRequest::Modify {
                        price: o.price,
                        lots: *lots,
                        expected: o.lots,
                    },
                ),
                None,
            )
        }
        Body::OrderReplaced {
            order,
            price,
            lots,
            reference,
            queued_at: None,
        } => {
            let o = open(*order)?;
            (
                from_queued(
                    account,
                    *order,
                    QueuedRequest::Modify {
                        price: *price,
                        lots: *lots,
                        expected: o.lots,
                    },
                ),
                *reference,
            )
        }
        Body::CancelAll { .. } => (Request::CancelAll(account), None),
        Body::RequestQueued { order, request } => (from_queued(account, *order, *request), None),
        Body::RequestRefused {
            order,
            request,
            queued_at: None,
            reference,
            ..
        } => (from_queued(account, *order, *request), *reference),
        _ => return Err(fail("a record the writer writes only inside a transaction")),
    })
}
