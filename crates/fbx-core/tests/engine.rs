#![doc = "The writer's single sequence of requests, seals and outcomes (spec 1 rules 2 to 8, 11 and Records 4)."]

use fbx_core::engine::{
    Answer, Applied, Engine, EngineConfig, Fills, Funds, Held, Place, QueuedRequest, Reject, Reply,
    TimeInForce, USDT_FAUCET_MICROS,
};
use fbx_core::{AccountId, BatchId, Lots, OrderId, Outcome, Price, Seq, Side};

const A: AccountId = AccountId::new(1);
const B: AccountId = AccountId::new(2);
const REF: Option<Price> = Some(Price::new(10_000_000));

struct Writer {
    engine: Engine,
    next: u64,
}

impl Writer {
    fn new() -> Self {
        let mut w = Self {
            engine: Engine::new(EngineConfig::spec1()),
            next: 1,
        };
        for account in [A, B] {
            let at = w.at();
            w.engine.open_account(account, at).expect("open");
            w.engine.faucet(account, 0).expect("faucet");
        }
        w
    }

    fn at(&mut self) -> Seq {
        let s = Seq::new(self.next);
        self.next += 1;
        s
    }

    fn place(
        &mut self,
        account: AccountId,
        client: u64,
        side: Side,
        price: u64,
        lots: u64,
    ) -> Answer {
        self.place_tif(
            account,
            client,
            side,
            price,
            lots,
            TimeInForce::GoodTillCancelled,
        )
    }

    fn place_tif(
        &mut self,
        account: AccountId,
        client: u64,
        side: Side,
        price: u64,
        lots: u64,
        tif: TimeInForce,
    ) -> Answer {
        let at = self.at();
        self.engine.place(
            Place {
                account,
                client_id: client,
                side,
                price: Price::new(price),
                lots: Lots::new(lots),
                tif,
            },
            at,
            REF,
        )
    }

    fn cancel(&mut self, account: AccountId, order: OrderId) -> (Seq, Answer) {
        let at = self.at();
        (at, self.engine.cancel(account, order, at))
    }

    fn modify(
        &mut self,
        account: AccountId,
        order: OrderId,
        price: u64,
        lots: u64,
        expected: u64,
    ) -> (Seq, Answer) {
        let at = self.at();
        let answer = self.engine.modify(
            account,
            order,
            Price::new(price),
            Lots::new(lots),
            Lots::new(expected),
            at,
            REF,
        );
        (at, answer)
    }

    fn seal(&mut self) -> BatchId {
        let at = self.at();
        let batch = BatchId::new(at.get());
        self.engine.seal(batch, REF).expect("seal");
        batch
    }

    fn clear(&mut self) -> (Applied, Vec<(Seq, Reply)>) {
        let applied = self.engine.outcome().expect("outcome");
        (applied, self.drain())
    }

    fn drain(&mut self) -> Vec<(Seq, Reply)> {
        let mut queued = Vec::new();
        loop {
            let at = self.at();
            let Some((request, answer)) = self.engine.apply_queued(at, REF) else {
                break;
            };
            queued.push((request, answer.reply));
        }
        queued
    }
}

fn accepted(answer: &Answer) -> OrderId {
    match answer.reply {
        Reply::Accepted { order } => order,
        ref other => panic!("expected accepted, got {other:?}"),
    }
}

#[test]
fn an_order_before_the_seal_joins_this_batch_and_one_after_joins_the_next() {
    let mut w = Writer::new();
    let before = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 5));
    let first = w.seal();
    let after = accepted(&w.place(A, 2, Side::Buy, 10_000_000, 5));
    let sealed = w.engine.sealed_orders();
    assert!(sealed.iter().any(|o| o.id == before && o.batch == first));
    assert!(!sealed.iter().any(|o| o.id == after));
    w.clear();
    let second = w.seal();
    assert!(
        w.engine
            .sealed_orders()
            .iter()
            .any(|o| o.id == after && o.batch == second)
    );
}

#[test]
fn rahuls_example_a_cancel_before_the_seal_removes_the_order_at_once() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 5));
    let (_, answer) = w.cancel(A, buy);
    assert_eq!(answer.reply, Reply::Cancelled { order: buy });
    assert_eq!(answer.batch, None, "the order was in the open batch");
    w.seal();
    assert!(w.engine.sealed_orders().is_empty());
}

#[test]
fn a_cancel_of_a_sealed_order_is_queued_and_applies_right_after_the_outcome() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 5));
    let batch = w.seal();
    let (at, answer) = w.cancel(A, buy);
    assert_eq!(answer.reply, Reply::Queued { order: buy });
    assert_eq!(
        answer.batch,
        Some(batch),
        "the reply names the sealed order's batch"
    );
    let open = w.engine.open_orders(A);
    assert_eq!(
        open[0].queued,
        vec![(at, QueuedRequest::Cancel)],
        "the order view shows the queued request"
    );
    let (applied, queued) = w.clear();
    assert_eq!(applied.outcome, Outcome::NoTrade);
    assert_eq!(queued, vec![(at, Reply::Cancelled { order: buy })]);
    assert!(w.engine.open_orders(A).is_empty());
    assert_eq!(w.engine.funds(A).usdt_reserved, 0);
}

#[test]
fn a_queued_modify_after_a_partial_fill_is_rejected_and_the_order_stays_as_filled() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 10));
    accepted(&w.place(B, 1, Side::Sell, 10_000_000, 4));
    w.seal();
    let (at, answer) = w.modify(A, buy, 10_000_000, 8, 10);
    assert_eq!(answer.reply, Reply::Queued { order: buy });
    let (applied, queued) = w.clear();
    assert!(matches!(applied.outcome, Outcome::Clear(_)));
    assert_eq!(queued, vec![(at, Reply::Rejected(Reject::ChangedByFill))]);
    let open = w.engine.open_orders(A);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].lots, Lots::new(6));
}

#[test]
fn a_repeated_client_order_id_places_one_order_and_returns_the_first_answer() {
    let mut w = Writer::new();
    let first = w.place(A, 7, Side::Buy, 10_000_000, 5);
    let again = w.place(A, 7, Side::Buy, 10_000_000, 5);
    assert_eq!(first, again);
    assert_eq!(w.engine.open_orders(A).len(), 1);
    let other_account = w.place(B, 7, Side::Sell, 10_100_000, 5);
    assert_ne!(other_account, first, "client ids are per account");
}

#[test]
fn a_collar_hold_leaves_orders_resting_and_queued_requests_apply_in_writer_order() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_900_000, 5));
    accepted(&w.place(B, 1, Side::Sell, 10_900_000, 5));
    let ioc = accepted(&w.place_tif(
        A,
        2,
        Side::Buy,
        9_500_000,
        1,
        TimeInForce::ImmediateOrCancel,
    ));
    let at = w.at();
    w.engine
        .seal(BatchId::new(at.get()), Some(Price::new(9_800_000)))
        .expect("seal with a lower reference");
    let (first, a1) = w.modify(A, buy, 10_900_000, 3, 5);
    let (second, a2) = w.modify(A, buy, 10_900_000, 9, 5);
    assert_eq!(
        (a1.reply, a2.reply),
        (Reply::Queued { order: buy }, Reply::Queued { order: buy })
    );
    let (applied, queued) = w.clear();
    assert!(
        matches!(applied.outcome, Outcome::Hold(_)),
        "{:?}",
        applied.outcome
    );
    assert_eq!(applied.expired, vec![ioc]);
    assert_eq!(
        queued,
        vec![
            (first, Reply::Modified { order: buy }),
            (second, Reply::Rejected(Reject::ChangedByFill)),
        ],
        "the second sees the first's result: 3 lots remain, not the 5 it expected"
    );
    assert_eq!(w.engine.open_orders(A)[0].lots, Lots::new(3));
}

#[test]
fn no_reference_rejects_new_orders_and_holds_the_seal() {
    let mut w = Writer::new();
    accepted(&w.place(A, 1, Side::Buy, 10_000_000, 5));
    let at = w.at();
    let answer = w.engine.place(
        Place {
            account: B,
            client_id: 1,
            side: Side::Sell,
            price: Price::new(10_000_000),
            lots: Lots::new(5),
            tif: TimeInForce::GoodTillCancelled,
        },
        at,
        None,
    );
    assert_eq!(answer.reply, Reply::Rejected(Reject::NoReference));
    let at = w.at();
    w.engine.seal(BatchId::new(at.get()), None).expect("seal");
    assert!(matches!(w.clear().0.outcome, Outcome::Hold(_)));
}

#[test]
fn acceptance_checks_size_collar_funds_self_trade_and_open_order_count() {
    let mut w = Writer::new();
    let rejected = |a: Answer| a.reply;
    assert_eq!(
        rejected(w.place(A, 1, Side::Buy, 10_000_000, 10_000_001)),
        Reply::Rejected(Reject::TooLarge)
    );
    assert_eq!(
        rejected(w.place(A, 2, Side::Buy, 10_000_000, 0)),
        Reply::Rejected(Reject::ZeroSize)
    );
    assert_eq!(
        rejected(w.place(A, 3, Side::Buy, 11_000_001, 1)),
        Reply::Rejected(Reject::Collar)
    );
    assert_eq!(
        rejected(w.place(A, 4, Side::Sell, 8_999_999, 1)),
        Reply::Rejected(Reject::Collar)
    );
    assert_eq!(
        rejected(w.place(A, 5, Side::Buy, 10_000_000, 1_001)),
        Reply::Rejected(Reject::Funds),
        "10,000 USDT buys at most 1,000 lots at 10,000 USDT a BTC"
    );
    assert_eq!(
        rejected(w.place(A, 6, Side::Sell, 10_000_000, 1_001)),
        Reply::Rejected(Reject::Funds),
        "0.1 BTC is 1,000 lots"
    );
    accepted(&w.place(A, 7, Side::Buy, 10_000_000, 1));
    assert_eq!(
        rejected(w.place(A, 8, Side::Sell, 9_999_999, 1)),
        Reply::Rejected(Reject::SelfTrade)
    );
    accepted(&w.place(A, 9, Side::Sell, 10_000_001, 1));
    for i in 0..198 {
        accepted(&w.place(A, 100 + i, Side::Buy, 9_000_000, 1));
    }
    assert_eq!(
        rejected(w.place(A, 1_000, Side::Buy, 9_000_000, 1)),
        Reply::Rejected(Reject::TooManyOpen)
    );
}

#[test]
fn a_fill_moves_both_assets_and_returns_the_unused_reserve() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_500_000, 10));
    accepted(&w.place(B, 1, Side::Sell, 10_000_000, 10));
    w.seal();
    let (applied, _) = w.clear();
    let Outcome::Clear(clear) = &applied.outcome else {
        panic!("a clear")
    };
    let p = clear.price.ticks();
    assert_eq!(clear.fill(buy), Lots::new(10));
    assert_eq!(
        w.engine.funds(A),
        Funds {
            usdt_available: USDT_FAUCET_MICROS - u128::from(p) * 10,
            usdt_reserved: 0,
            btc_available_lots: 1_000 + 10,
            btc_reserved_lots: 0,
        }
    );
    assert_eq!(
        w.engine.funds(B),
        Funds {
            usdt_available: USDT_FAUCET_MICROS + u128::from(p) * 10,
            usdt_reserved: 0,
            btc_available_lots: 1_000 - 10,
            btc_reserved_lots: 0,
        }
    );
}

#[test]
fn an_unfilled_aggressive_order_rests_keeping_its_batch_and_is_passive_next_time() {
    let mut w = Writer::new();
    let sell = accepted(&w.place(B, 1, Side::Sell, 10_000_000, 10));
    let first = w.seal();
    w.clear();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 4));
    w.seal();
    w.clear();
    let open = w.engine.open_orders(B);
    assert_eq!(open[0].id, sell);
    assert_eq!(open[0].batch, Some(first));
    assert_eq!(open[0].lots, Lots::new(6));
    assert_eq!(
        open[0].held,
        Held::Btc(Lots::new(6)),
        "the order view shows the funds it holds"
    );
    assert!(w.engine.open_orders(A).iter().all(|o| o.id != buy));
}

#[test]
fn lowering_size_keeps_priority_and_a_price_change_loses_it() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 10));
    let first = w.seal();
    w.clear();
    let (_, answer) = w.modify(A, buy, 10_000_000, 6, 10);
    assert_eq!(answer.reply, Reply::Modified { order: buy });
    assert_eq!(answer.batch, Some(first));
    let kept = w.engine.open_orders(A)[0].clone();
    assert_eq!(
        (kept.id, kept.batch, kept.lots),
        (buy, Some(first), Lots::new(6))
    );
    assert_eq!(kept.held, Held::Usdt(10_000_000 * 6));
    let (at, answer) = w.modify(A, buy, 10_100_000, 6, 6);
    let Reply::Replaced { old, new } = answer.reply else {
        panic!("a price change is a cancel and a new order, got {answer:?}")
    };
    assert_eq!(old, buy);
    let open = w.engine.open_orders(A);
    assert_eq!(open.len(), 1);
    assert_eq!((open[0].id, open[0].batch, open[0].seq), (new, None, at));
}

#[test]
fn a_modify_is_checked_against_the_reference_it_is_given() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 1));
    let at = w.at();
    let answer = w.engine.modify(
        A,
        buy,
        Price::new(10_900_000),
        Lots::new(1),
        Lots::new(1),
        at,
        Some(Price::new(9_000_000)),
    );
    assert_eq!(
        answer.reply,
        Reply::Rejected(Reject::Collar),
        "10.9 is above 9.0 plus 10%"
    );
    let at = w.at();
    let answer = w.engine.modify(
        A,
        buy,
        Price::new(10_900_000),
        Lots::new(1),
        Lots::new(1),
        at,
        None,
    );
    assert_eq!(answer.reply, Reply::Rejected(Reject::NoReference));
    let retry = w.engine.place(
        Place {
            account: A,
            client_id: 1,
            side: Side::Buy,
            price: Price::new(10_000_000),
            lots: Lots::new(1),
            tif: TimeInForce::GoodTillCancelled,
        },
        at,
        Some(Price::new(1)),
    );
    assert_eq!(retry.reply, Reply::Accepted { order: buy });
    let at = w.at();
    let answer = w.engine.modify(
        A,
        buy,
        Price::new(10_900_000),
        Lots::new(1),
        Lots::new(1),
        at,
        REF,
    );
    assert!(
        matches!(answer.reply, Reply::Replaced { .. }),
        "a retry's reference does not leak: {answer:?}"
    );
}

#[test]
fn a_queued_replacement_takes_the_position_it_is_applied_at() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 4));
    w.seal();
    let (request, _) = w.modify(A, buy, 10_100_000, 4, 4);
    let later = accepted(&w.place(A, 2, Side::Buy, 10_100_000, 1));
    let (_, queued) = w.clear();
    let [(at, Reply::Replaced { new, .. })] = queued.as_slice() else {
        panic!("one replacement, got {queued:?}")
    };
    assert_eq!(*at, request);
    let open = w.engine.open_orders(A);
    let replacement = open.iter().find(|o| o.id == *new).expect("open");
    let other = open.iter().find(|o| o.id == later).expect("open");
    assert!(
        replacement.seq > other.seq,
        "accepted after the outcome, so after the order placed meanwhile"
    );
}

#[test]
fn the_next_seal_waits_for_the_queue() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 1));
    w.seal();
    w.cancel(A, buy);
    w.engine.outcome().expect("outcome");
    let at = w.at();
    w.engine
        .seal(BatchId::new(at.get()), REF)
        .expect_err("the queued cancel applies first");
    let at = w.at();
    w.engine.apply_queued(at, REF).expect("one queued request");
    let at = w.at();
    w.engine
        .seal(BatchId::new(at.get()), REF)
        .expect("now it seals");
}

#[test]
fn cancel_all_cancels_unsealed_orders_now_and_queues_the_sealed_ones() {
    let mut w = Writer::new();
    let sealed = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 1));
    w.seal();
    let fresh = accepted(&w.place(A, 2, Side::Buy, 10_000_000, 1));
    let at = w.at();
    assert_eq!(
        w.engine.cancel_all(A, at).reply,
        Reply::CancelAll {
            cancelled: vec![fresh],
            queued: vec![sealed],
        }
    );
    accepted(&w.place(A, 3, Side::Buy, 10_000_000, 1));
    let (_, queued) = w.clear();
    assert_eq!(queued, vec![(at, Reply::Cancelled { order: sealed })]);
}

#[test]
fn a_request_against_a_gone_order_says_why() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 5));
    accepted(&w.place(B, 1, Side::Sell, 10_000_000, 5));
    let batch = w.seal();
    let (at, answer) = w.cancel(A, buy);
    assert_eq!(answer.reply, Reply::Queued { order: buy });
    let (_, queued) = w.clear();
    assert_eq!(queued, vec![(at, Reply::Rejected(Reject::AlreadyFilled))]);
    let (_, answer) = w.cancel(A, buy);
    assert_eq!(
        answer.batch,
        Some(batch),
        "a gone order's batch is still named"
    );
    let ioc = accepted(&w.place_tif(
        A,
        2,
        Side::Buy,
        9_500_000,
        1,
        TimeInForce::ImmediateOrCancel,
    ));
    w.seal();
    w.clear();
    assert_eq!(
        w.cancel(A, ioc).1.reply,
        Reply::Rejected(Reject::AlreadyExpired)
    );
    let gone = accepted(&w.place(A, 3, Side::Buy, 9_500_000, 1));
    w.cancel(A, gone);
    assert_eq!(
        w.cancel(A, gone).1.reply,
        Reply::Rejected(Reject::AlreadyCancelled)
    );
    assert_eq!(
        w.cancel(B, gone).1.reply,
        Reply::Rejected(Reject::UnknownOrder)
    );
}

#[test]
fn a_batch_cannot_seal_before_the_last_outcome() {
    let mut w = Writer::new();
    w.seal();
    let at = w.at();
    w.engine
        .seal(BatchId::new(at.get()), REF)
        .expect_err("the last batch has no outcome yet");
    w.engine.outcome().expect("the outcome");
    w.engine
        .outcome()
        .expect_err("one outcome per sealed batch");
}

#[test]
fn the_faucet_pays_once_per_day() {
    let mut w = Writer::new();
    assert_eq!(w.engine.faucet(A, 0), Err(Reject::FaucetUsed));
    w.engine.faucet(A, 1).expect("a new day");
    assert_eq!(w.engine.funds(A).usdt_available, 2 * USDT_FAUCET_MICROS);
}

#[test]
fn a_tied_lot_moves_its_winner_to_the_back_of_the_rotation() {
    let mut w = Writer::new();
    let c = AccountId::new(3);
    let at = w.at();
    w.engine.open_account(c, at).expect("open");
    w.engine.faucet(c, 0).expect("faucet");
    accepted(&w.place(A, 1, Side::Sell, 10_000_000, 1));
    accepted(&w.place(B, 1, Side::Sell, 10_000_000, 1));
    accepted(&w.place(c, 1, Side::Buy, 10_000_000, 1));
    let batch = w.seal();
    let Outcome::Clear(clear) = w.clear().0.outcome else {
        panic!("a clear")
    };
    assert_eq!(clear.tie_winners.len(), 1);
    let winner = *clear.tie_winners.iter().next().expect("a winner");
    assert_eq!(w.engine.rotation().get(winner), Some(batch));
}

fn a_session_up_to_its_seal() -> Writer {
    let mut w = Writer::new();
    let c = AccountId::new(3);
    let at = w.at();
    w.engine.open_account(c, at).expect("open");
    w.engine.faucet(c, 0).expect("faucet");
    accepted(&w.place(A, 1, Side::Sell, 10_000_000, 1));
    accepted(&w.place(B, 1, Side::Sell, 10_000_000, 1));
    let buy = accepted(&w.place(c, 1, Side::Buy, 10_000_000, 1));
    accepted(&w.place_tif(
        c,
        2,
        Side::Buy,
        9_000_000,
        2,
        TimeInForce::ImmediateOrCancel,
    ));
    accepted(&w.place(c, 3, Side::Buy, 9_500_000, 2));
    w.seal();
    w.cancel(c, buy);
    w
}

#[test]
fn applying_a_recorded_clear_leaves_the_engine_as_computing_it_does() {
    let mut computed = a_session_up_to_its_seal();
    let mut replayed = a_session_up_to_its_seal();
    let applied = computed.engine.outcome().expect("outcome");
    let Outcome::Clear(clear) = &applied.outcome else {
        panic!("a clear")
    };
    assert_eq!(clear.tie_winners.len(), 1);
    let recorded = Fills {
        price: clear.price,
        lots: clear.fills.clone(),
        tie_winners: clear.tie_winners.clone(),
    };
    let expired = replayed
        .engine
        .apply_outcome(Some(&recorded))
        .expect("apply");
    assert_eq!(expired, applied.expired);
    assert_eq!(expired.len(), 1);
    assert_eq!(replayed.engine, computed.engine);
    assert_eq!(replayed.drain(), computed.drain());
    assert_eq!(replayed.engine, computed.engine);
}

#[test]
fn applying_a_recorded_hold_changes_only_what_a_computed_hold_does() {
    let mut computed = Writer::new();
    computed.engine.seal(BatchId::new(9), None).expect("seal");
    let mut replayed = Writer::new();
    replayed.engine.seal(BatchId::new(9), None).expect("seal");
    let applied = computed.engine.outcome().expect("outcome");
    assert!(matches!(applied.outcome, Outcome::Hold(_)));
    assert_eq!(
        replayed.engine.apply_outcome(None).expect("apply"),
        applied.expired
    );
    assert_eq!(replayed.engine, computed.engine);
}

#[test]
fn a_recorded_outcome_needs_a_sealed_batch() {
    let mut w = Writer::new();
    let e = w.engine.apply_outcome(None).expect_err("nothing sealed");
    assert!(e.is_nothing_sealed());
}

#[derive(Debug, Clone)]
enum Input {
    Place(Place, Seq),
    Cancel(AccountId, OrderId, Seq),
    Modify(AccountId, OrderId, Price, Lots, Lots, Seq),
    CancelAll(AccountId, Seq),
    Seal(BatchId),
    Outcome,
    ApplyQueued(Seq),
}

fn apply(engine: &mut Engine, input: &Input) -> String {
    match input {
        Input::Place(p, at) => format!("{:?}", engine.place(*p, *at, REF)),
        Input::Cancel(a, o, at) => format!("{:?}", engine.cancel(*a, *o, *at)),
        Input::Modify(account, order, price, lots, expected, at) => {
            format!(
                "{:?}",
                engine.modify(*account, *order, *price, *lots, *expected, *at, REF)
            )
        }
        Input::CancelAll(a, at) => format!("{:?}", engine.cancel_all(*a, *at)),
        Input::Seal(b) => format!("{:?}", engine.seal(*b, REF)),
        Input::Outcome => format!("{:?}", engine.outcome()),
        Input::ApplyQueued(at) => format!("{:?}", engine.apply_queued(*at, REF)),
    }
}

fn fresh(accounts: &[AccountId]) -> Engine {
    let mut engine = Engine::new(EngineConfig::spec1());
    for (i, a) in accounts.iter().enumerate() {
        engine
            .open_account(*a, Seq::new(u64::try_from(i).expect("small") + 1))
            .expect("open");
        engine.faucet(*a, 0).expect("faucet");
    }
    engine
}

fn random_run(seed: u64, steps: usize) -> (Engine, Vec<AccountId>, Vec<Input>, Vec<String>) {
    use rand::{Rng, SeedableRng};
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(seed);
    let accounts: Vec<AccountId> = (1..=4).map(AccountId::new).collect();
    let mut engine = fresh(&accounts);
    let mut next = 100u64;
    let mut at = || {
        let s = Seq::new(next);
        next += 1;
        s
    };
    let mut inputs = Vec::new();
    let mut answers = Vec::new();
    for step in 0..steps {
        let account = accounts[rng.random_range(0..accounts.len())];
        let mine = engine.open_orders(account);
        let draining = engine.queued_len() > 0 && !engine.is_sealed();
        let input = match rng.random_range(0..10) {
            _ if draining && rng.random_bool(0.9) => Input::ApplyQueued(at()),
            0..=4 => Input::Place(
                Place {
                    account,
                    client_id: u64::try_from(step % 50).expect("small"),
                    side: if rng.random_bool(0.5) {
                        Side::Buy
                    } else {
                        Side::Sell
                    },
                    price: Price::new(rng.random_range(9_500_000..=10_500_000)),
                    lots: Lots::new(rng.random_range(1..=40)),
                    tif: if rng.random_bool(0.2) {
                        TimeInForce::ImmediateOrCancel
                    } else {
                        TimeInForce::GoodTillCancelled
                    },
                },
                at(),
            ),
            5 if !mine.is_empty() => {
                Input::Cancel(account, mine[rng.random_range(0..mine.len())].id, at())
            }
            6 if !mine.is_empty() => {
                let o = mine[rng.random_range(0..mine.len())].clone();
                let price = if rng.random_bool(0.5) {
                    o.price
                } else {
                    Price::new(rng.random_range(9_500_000..=10_500_000))
                };
                Input::Modify(
                    account,
                    o.id,
                    price,
                    Lots::new(rng.random_range(1..=o.lots.get())),
                    o.lots,
                    at(),
                )
            }
            7 => Input::CancelAll(account, at()),
            _ if engine.queued_len() > 0 && !engine.is_sealed() => Input::ApplyQueued(at()),
            _ if !engine.is_sealed() => Input::Seal(BatchId::new(at().get())),
            _ => Input::Outcome,
        };
        answers.push(apply(&mut engine, &input));
        inputs.push(input);
        check(&engine, &accounts);
    }
    (engine, accounts, inputs, answers)
}

fn check(engine: &Engine, accounts: &[AccountId]) {
    let mut usdt = 0u128;
    let mut btc = 0u64;
    for a in accounts {
        let f = engine.funds(*a);
        usdt += f.usdt_available + f.usdt_reserved;
        btc += f.btc_available_lots + f.btc_reserved_lots;
        let open = engine.open_orders(*a);
        let held_usdt: u128 = open
            .iter()
            .filter(|o| o.side == Side::Buy)
            .map(|o| u128::from(o.price.ticks()) * u128::from(o.lots.get()))
            .sum();
        let held_btc: u64 = open
            .iter()
            .filter(|o| o.side == Side::Sell)
            .map(|o| o.lots.get())
            .sum();
        assert_eq!(
            f.usdt_reserved, held_usdt,
            "{a:?}'s USDT reserve is its open buys"
        );
        assert_eq!(
            f.btc_reserved_lots, held_btc,
            "{a:?}'s BTC reserve is its open sells"
        );
    }
    let n = u128::try_from(accounts.len()).expect("small");
    assert_eq!(usdt, USDT_FAUCET_MICROS * n, "USDT is conserved");
    assert_eq!(
        btc,
        1_000 * u64::try_from(accounts.len()).expect("small"),
        "BTC is conserved"
    );
}

#[test]
fn random_sequences_conserve_assets_and_keep_reserves_equal_to_open_orders() {
    for seed in [1, 2, 3, 42, 4242] {
        random_run(seed, 3_000);
    }
}

#[test]
fn replaying_the_recorded_inputs_rebuilds_the_same_engine_at_every_point() {
    for seed in [7, 8] {
        let (_, accounts, inputs, answers) = random_run(seed, 2_000);
        let mut replayed = fresh(&accounts);
        let mut original = fresh(&accounts);
        for (i, input) in inputs.iter().enumerate() {
            assert_eq!(apply(&mut replayed, input), answers[i], "answer {i}");
            apply(&mut original, input);
            if i % 97 == 0 || original.is_sealed() {
                assert_eq!(replayed, original, "state after input {i}");
            }
        }
        assert_eq!(replayed, original);
    }
}

#[test]
fn a_queued_cancel_after_a_queued_replacement_cancels_the_replacement() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 4));
    w.seal();
    let (first, _) = w.modify(A, buy, 10_100_000, 4, 4);
    let (second, answer) = w.cancel(A, buy);
    assert_eq!(answer.reply, Reply::Queued { order: buy });
    let (_, queued) = w.clear();
    let [
        (f, Reply::Replaced { new, .. }),
        (s, Reply::Cancelled { order }),
    ] = queued.as_slice()
    else {
        panic!("a replacement then its cancel, got {queued:?}")
    };
    assert_eq!((*f, *s), (first, second));
    assert_eq!(
        order, new,
        "the cancel follows the order to its replacement"
    );
    assert!(w.engine.open_orders(A).is_empty());
}

#[test]
fn nothing_runs_between_an_outcome_and_its_queued_requests() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 4));
    w.seal();
    let (first, _) = w.modify(A, buy, 10_000_000, 2, 4);
    w.engine.outcome().expect("outcome");
    assert_eq!(
        w.cancel(A, buy).1.reply,
        Reply::Rejected(Reject::OutcomePending)
    );
    let at = w.at();
    assert_eq!(
        w.engine.cancel_all(A, at).reply,
        Reply::Rejected(Reject::OutcomePending)
    );
    assert_eq!(
        w.place(B, 9, Side::Buy, 10_000_000, 1).reply,
        Reply::Rejected(Reject::OutcomePending),
        "not even a request on another order"
    );
    let at = w.at();
    assert_eq!(
        w.engine.apply_queued(at, REF).map(|(s, a)| (s, a.reply)),
        Some((first, Reply::Modified { order: buy }))
    );
    assert_eq!(
        w.cancel(A, buy).1.reply,
        Reply::Cancelled { order: buy },
        "after the queue, as usual"
    );
}

#[test]
fn a_placement_refused_during_the_drain_is_remembered_for_its_client_id() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 4));
    w.seal();
    w.cancel(A, buy);
    w.engine.outcome().expect("outcome");
    let refused = w.place(B, 5, Side::Buy, 10_000_000, 1);
    assert_eq!(refused.reply, Reply::Rejected(Reject::OutcomePending));
    let at = w.at();
    w.engine.apply_queued(at, REF).expect("the queued cancel");
    assert_eq!(
        w.place(B, 5, Side::Buy, 10_000_000, 1),
        refused,
        "a repeat returns the first answer"
    );
    assert!(w.engine.open_orders(B).is_empty());
}
