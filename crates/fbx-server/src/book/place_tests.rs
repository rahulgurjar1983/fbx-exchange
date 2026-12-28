use fbx_core::engine::{Place, Reject, Reply, TimeInForce};
use fbx_core::{AccountId, Lots, Price, Seq, Side};
use fbx_journal::{Body, Record, UtcMicros};

use super::{Admission, Book, Tx};
use crate::error::Reason;
use crate::ledgers::Ledgers;
use crate::writer::Request;

const NOW: UtcMicros = UtcMicros::new(1_795_300_000_000_000);
const REFERENCE: Option<Price> = Some(Price::new(10_200_000));
const ENROLLED: AccountId = AccountId::new(0xa001);
const NOT_ENROLLED: AccountId = AccountId::new(0xa003);
const OPEN: usize = 63;

struct Free;

impl crate::replay::Pace for Free {
    async fn pace(&mut self, _op: fbx_budget::Op) -> Result<(), crate::error::WriterError> {
        Ok(())
    }

    fn journal(&mut self) -> Option<&mut fbx_io::JournalDb> {
        None
    }
}

/// The mainnet fixture's records: `a001` enrolled and holding 46 USDT, `a003` opened and not
/// enrolled; a rail closes at record 63.
fn records() -> Vec<Record> {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("the mainnet fixture");
    doc["journals"][0]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|line| Record::parse_line(line["line"].as_str().expect("line")).expect("a record"))
        .collect()
}

async fn mainnet(lines: usize) -> (Book, Tx) {
    let records = records();
    let (chain, book) = crate::replay::replay(&records[..lines], &mut Free)
        .await
        .expect("the mainnet fixture replays");
    assert!(book.ledgers.as_ref().is_some_and(Ledgers::is_pilot_rules));
    (book, Tx::new(chain, NOW))
}

fn buy(account: AccountId, client_id: u64, price: u64, lots: u64) -> Request {
    Request::Place(Place {
        account,
        client_id,
        side: Side::Buy,
        price: Price::new(price),
        lots: Lots::new(lots),
        tif: TimeInForce::GoodTillCancelled,
    })
}

/// A valid one-lot buy, one the account cannot pay for, and one outside the collar.
fn orders(account: AccountId) -> [(&'static str, Request); 3] {
    [
        ("valid", buy(account, 101, 10_100_000, 1)),
        ("unpaid", buy(account, 102, 10_100_000, 1_000)),
        ("outside the collar", buy(account, 103, 13_000_000, 1)),
    ]
}

fn refused_writing_nothing(
    book: &mut Book,
    tx: &mut Tx,
    request: Request,
    reason: Reason,
    label: &str,
) {
    let written = tx.records.len();
    let error = book.request(tx, request, REFERENCE).expect_err(label);
    assert!(error.is_refused(), "{label}: {error}");
    assert_eq!(error.reason(), Some(reason), "{label}: {error}");
    assert_eq!(
        tx.records.len(),
        written,
        "{label}: a refusal writes nothing"
    );
}

#[tokio::test]
async fn an_account_not_enrolled_gets_no_order_record_on_a_mainnet_journal() {
    let (mut book, mut tx) = mainnet(OPEN).await;
    for (label, request) in orders(NOT_ENROLLED) {
        refused_writing_nothing(&mut book, &mut tx, request, Reason::NotEnrolled, label);
    }
    let [(_, valid), (_, unpaid), (_, collar)] = orders(ENROLLED);
    let accepted = book
        .request(&mut tx, valid, REFERENCE)
        .expect("an enrolled order");
    assert!(
        matches!(accepted.reply, Reply::Accepted { .. }),
        "{accepted:?}"
    );
    for (request, reason) in [(unpaid, Reject::Funds), (collar, Reject::Collar)] {
        let answer = book
            .request(&mut tx, request, REFERENCE)
            .expect("an enrolled order");
        assert_eq!(answer.reply, Reply::Rejected(reason));
    }
    let rejected = tx
        .records
        .iter()
        .filter(|r| matches!(r.body, Body::OrderRejected { .. }))
        .count();
    assert_eq!(
        rejected, 2,
        "an enrolled account's rejections are still journaled"
    );
    assert!(
        tx.records.iter().all(|r| r.account != Some(NOT_ENROLLED)),
        "no record names the account not enrolled"
    );
}

#[tokio::test]
async fn a_closing_rail_answers_closing_to_every_order_whatever_else_is_wrong() {
    let (mut book, mut tx) = mainnet(records().len()).await;
    for (label, request) in orders(ENROLLED) {
        refused_writing_nothing(&mut book, &mut tx, request, Reason::Closing, label);
    }
    let repeat = Request::Place(Place {
        account: ENROLLED,
        client_id: 1,
        side: Side::Sell,
        price: Price::new(10_200_000),
        lots: Lots::new(1),
        tif: TimeInForce::GoodTillCancelled,
    });
    let first = book
        .request(&mut tx, repeat, REFERENCE)
        .expect("a repeated client order id answers its first answer");
    assert_eq!(
        first.reply,
        Reply::Accepted {
            order: fbx_core::OrderId::new(56)
        },
        "the order accepted before the closing"
    );
    assert!(tx.records.is_empty(), "nothing is written");
}

fn place(account: AccountId, client_id: u64) -> Place {
    Place {
        account,
        client_id,
        side: Side::Buy,
        price: Price::new(10_100_000),
        lots: Lots::new(1),
        tif: TimeInForce::GoodTillCancelled,
    }
}

#[tokio::test]
async fn a_full_book_answers_not_enrolled_and_rail_closing_first() {
    let full = Admission {
        book_open_max: 0,
        account_open_max: None,
        account_order_max: None,
        order_window: fbx_budget::ORDER_WINDOW,
    };
    let reason = |book: &mut Book, place: Place| {
        book.admit(&place, full, REFERENCE, Seq::new(100))
            .expect_err("a full book takes no new order")
            .reason()
    };
    let (mut open, _) = mainnet(OPEN).await;
    assert_eq!(
        reason(&mut open, place(NOT_ENROLLED, 101)),
        Some(Reason::NotEnrolled)
    );
    assert_eq!(
        reason(&mut open, place(ENROLLED, 101)),
        Some(Reason::BookFull)
    );
    let (mut closing, _) = mainnet(records().len()).await;
    assert_eq!(
        reason(&mut closing, place(ENROLLED, 101)),
        Some(Reason::Closing)
    );
    let repeated = Place {
        account: ENROLLED,
        client_id: 1,
        side: Side::Sell,
        price: Price::new(10_200_000),
        lots: Lots::new(1),
        tif: TimeInForce::GoodTillCancelled,
    };
    closing
        .admit(&repeated, full, REFERENCE, Seq::new(100))
        .expect("a repeated client order id with the same order answers its first answer");
    let refused = closing
        .admit(&place(ENROLLED, 1), full, REFERENCE, Seq::new(100))
        .expect_err("a repeated client order id with another order is refused");
    assert_eq!(refused.reason(), Some(Reason::ClientId), "{refused}");
}

#[tokio::test]
async fn an_admission_drops_the_accounts_accepted_places_that_have_left_the_window() {
    let (mut book, _) = mainnet(OPEN).await;
    book.accepted.insert((ENROLLED, 100));
    book.accepted.insert((ENROLLED, 499_999));
    book.accepted.insert((NOT_ENROLLED, 100));
    let limits = Admission {
        book_open_max: fbx_budget::BOOK_OPEN_MAX,
        account_open_max: None,
        account_order_max: None,
        order_window: 1,
    };
    let answer = book
        .admit(&place(ENROLLED, 4242), limits, REFERENCE, Seq::new(500_000))
        .expect("an admitted place");
    assert_eq!(answer, None);
    assert!(
        !book.accepted.contains(&(ENROLLED, 100)),
        "the accepted place that left the window is gone"
    );
    assert!(
        book.accepted.contains(&(ENROLLED, 499_999)),
        "the accepted place inside the window stays"
    );
    assert!(
        book.accepted.contains(&(NOT_ENROLLED, 100)),
        "another account's index is not pruned by this admission"
    );
}

#[tokio::test]
async fn a_full_queue_answers_not_enrolled_and_mainnet_first() {
    let (mut open, mut tx) = mainnet(OPEN).await;
    open.seal(&mut tx, NOW, REFERENCE)
        .expect("the fixture's batch seals");
    let order = fbx_core::OrderId::new(56);
    let reason = |book: &Book, request: Request| {
        book.admit_queued(&request, 0)
            .expect_err("a full queue takes no request that would queue")
            .reason()
    };
    assert_eq!(
        reason(
            &open,
            Request::Cancel {
                account: NOT_ENROLLED,
                order,
            }
        ),
        Some(Reason::NotEnrolled)
    );
    assert_eq!(
        reason(&open, Request::CancelAll(NOT_ENROLLED)),
        Some(Reason::NotEnrolled)
    );
    assert_eq!(
        reason(
            &open,
            Request::Modify {
                account: ENROLLED,
                order,
                price: Price::new(10_200_000),
                lots: Lots::new(1),
                expected: Lots::new(1),
            }
        ),
        Some(Reason::Mainnet)
    );
    assert_eq!(
        reason(
            &open,
            Request::Cancel {
                account: ENROLLED,
                order,
            }
        ),
        Some(Reason::QueueFull),
        "the enrolled account's sealed order would queue"
    );
    assert_eq!(
        reason(&open, Request::CancelAll(ENROLLED)),
        Some(Reason::QueueFull)
    );
}
