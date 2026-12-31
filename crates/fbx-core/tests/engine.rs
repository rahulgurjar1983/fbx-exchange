#![doc = "The writer's single sequence of requests, seals and outcomes (spec 1 rules 2 to 8, 11 and Records 4)."]

use fbx_core::engine::{
    Answer, Applied, BTC_FAUCET_SATS, Engine, EngineConfig, Fills, Funds, Held, LOT_SATS, Place,
    QueuedRequest, Reject, Reply, TimeInForce, USDT_FAUCET_MICROS,
};
use fbx_core::{AccountId, BatchId, Lots, OrderId, Outcome, Price, PriceRule, Seq, Side};

const A: AccountId = AccountId::new(1);
const B: AccountId = AccountId::new(2);
const REF: Option<Price> = Some(Price::new(10_000_000));
const FEE: u128 = 4_000;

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

    fn with(config: EngineConfig) -> Self {
        let mut w = Self::new();
        w.engine.set_config(config);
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
fn spot_ledger_preserves_reserves_and_fees_through_restore() {
    let mut w = Writer::new();
    let first = w.place(A, 1, Side::Buy, 10_000_000, 3);
    let buy = accepted(&first);
    let sell = accepted(&w.place(B, 1, Side::Sell, 10_000_000, 1));
    w.seal();
    let (queued_at, queued) = w.cancel(A, buy);
    assert_eq!(queued.reply, Reply::Queued { order: buy });
    assert_eq!(w.engine.ledger().funds(A).usdt_reserved, 30_004_000);
    assert_eq!(w.engine.ledger().funds(B).btc_reserved, 10_000);

    let state = w.engine.state();
    w.engine = Engine::from_state(w.engine.config(), state.clone());
    assert_eq!(w.engine.state(), state);
    assert_eq!(w.engine.ledger().fee_account(), 0);
    let applied = w.engine.outcome().expect("settle restored batch");
    assert!(matches!(applied.outcome, Outcome::Clear(_)));
    assert_eq!(applied.fees.get(&buy), Some(&FEE));
    assert_eq!(applied.fees.get(&sell), Some(&FEE));
    assert_eq!(w.engine.ledger().funds(A).usdt_reserved, 20_000_000);
    assert_eq!(w.engine.ledger().funds(B).btc_reserved, 0);
    assert_eq!(
        w.drain(),
        vec![(queued_at, Reply::Cancelled { order: buy })]
    );
    assert!(w.engine.open_orders(A).is_empty());
    assert!(w.engine.open_orders(B).is_empty());
    assert_eq!(w.place(A, 1, Side::Buy, 10_000_000, 3), first);
    assert_eq!(w.engine.faucet(A, 0), Err(Reject::FaucetUsed));
    assert_eq!(
        w.engine.ledger().funds(A),
        Funds {
            usdt_available: USDT_FAUCET_MICROS - 10_000_000 - FEE,
            btc_available: u128::from(BTC_FAUCET_SATS + LOT_SATS),
            ..Funds::default()
        },
    );
    assert_eq!(
        w.engine.ledger().funds(B),
        Funds {
            usdt_available: USDT_FAUCET_MICROS + 10_000_000 - FEE,
            btc_available: u128::from(BTC_FAUCET_SATS - LOT_SATS),
            ..Funds::default()
        },
    );
    assert_eq!(w.engine.ledger().fee_account(), 2 * FEE);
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
            usdt_available: USDT_FAUCET_MICROS - u128::from(p) * 10 - FEE,
            usdt_reserved: 0,
            btc_available: u128::from(BTC_FAUCET_SATS + 10 * LOT_SATS),
            btc_reserved: 0,
        }
    );
    assert_eq!(
        w.engine.funds(B),
        Funds {
            usdt_available: USDT_FAUCET_MICROS + u128::from(p) * 10 - FEE,
            usdt_reserved: 0,
            btc_available: u128::from(BTC_FAUCET_SATS - 10 * LOT_SATS),
            btc_reserved: 0,
        }
    );
    assert_eq!(
        w.engine.fee_account(),
        2 * FEE,
        "both orders were new, so both pay"
    );
}

#[test]
fn the_sealed_batch_is_priced_under_the_rule_it_is_given_and_by_default_under_the_aggressor_limit()
{
    let mut w = Writer::new();
    accepted(&w.place(B, 1, Side::Sell, 10_000_000, 10));
    w.seal();
    let (first, _) = w.clear();
    assert_eq!(first.outcome, Outcome::NoTrade);
    accepted(&w.place(A, 1, Side::Buy, 10_500_000, 10));
    w.seal();
    let price = |outcome: Outcome| match outcome {
        Outcome::Clear(c) => c.price.ticks(),
        other => panic!("a clear, got {other:?}"),
    };
    let (_, today) = w.engine.compute_outcome().expect("the default rule");
    let (_, aggressor) = w
        .engine
        .compute_outcome_under(PriceRule::AggressorLimit)
        .expect("version 1 and 2");
    let (_, second) = w
        .engine
        .compute_outcome_under(PriceRule::SecondPrice)
        .expect("version 3");
    assert_eq!(today, aggressor);
    assert_eq!(price(aggressor), 10_500_000);
    assert_eq!(price(second), 10_000_000);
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
        Held::Btc(6 * LOT_SATS),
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
fn a_claim_paying_usdt_alone_credits_usdt_and_uses_the_day_and_an_overflow_changes_nothing() {
    let mut w = Writer::new();
    let c = AccountId::new(3);
    let at = w.at();
    w.engine.open_account(c, at).expect("open");
    w.engine
        .faucet_paying(c, 0, 0, USDT_FAUCET_MICROS)
        .expect("a USDT-only claim");
    assert_eq!(
        w.engine.funds(c),
        Funds {
            usdt_available: USDT_FAUCET_MICROS,
            ..Funds::default()
        }
    );
    assert_eq!(
        w.engine.faucet_paying(c, 0, 0, USDT_FAUCET_MICROS),
        Err(Reject::FaucetUsed),
        "a claim of one asset uses the day"
    );
    let d = AccountId::new(4);
    let at = w.at();
    w.engine.open_account(d, at).expect("open");
    w.engine
        .credit_btc(d, u128::MAX)
        .expect("a full BTC balance");
    assert_eq!(
        w.engine
            .faucet_paying(d, 0, BTC_FAUCET_SATS, USDT_FAUCET_MICROS),
        Err(Reject::Funds),
        "the BTC credit would overflow"
    );
    assert_eq!(
        w.engine.funds(d),
        Funds {
            btc_available: u128::MAX,
            ..Funds::default()
        },
        "neither asset was credited"
    );
    w.engine
        .faucet_paying(d, 0, 0, USDT_FAUCET_MICROS)
        .expect("the failed claim did not use the day");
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
    let effects = replayed
        .engine
        .apply_outcome(Some(&recorded))
        .expect("apply");
    assert_eq!(effects.expired, applied.expired);
    assert_eq!(effects.fees, applied.fees);
    assert_eq!(effects.expired.len(), 1);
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
        replayed.engine.apply_outcome(None).expect("apply").expired,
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
    let mut btc = 0u128;
    for a in accounts {
        let f = engine.funds(*a);
        usdt += f.usdt_available + f.usdt_reserved;
        btc += f.btc_available + f.btc_reserved;
        let open = engine.open_orders(*a);
        let held_usdt: u128 = open
            .iter()
            .filter(|o| o.side == Side::Buy)
            .map(|o| u128::from(o.price.ticks()) * u128::from(o.lots.get()) + o.fee_reserved)
            .sum();
        let held_btc: u64 = open
            .iter()
            .filter(|o| o.side == Side::Sell)
            .map(|o| o.lots.get() * LOT_SATS)
            .sum();
        assert_eq!(
            f.usdt_reserved, held_usdt,
            "{a:?}'s USDT reserve is its open buys and their fee reserves"
        );
        assert!(
            open.iter()
                .all(|o| o.fee_reserved == 0
                    || (o.side == Side::Buy && (o.batch.is_none() || o.sealed))),
            "only a buy in the batch it joined holds a fee reserve"
        );
        assert!(
            open.iter()
                .filter(|o| o.side == Side::Buy && o.batch.is_none())
                .all(|o| o.fee_reserved == EngineConfig::spec1().taker_fee),
            "every buy in the open batch holds the whole fee"
        );
        assert_eq!(
            f.btc_reserved,
            u128::from(held_btc),
            "{a:?}'s BTC reserve is its open sells"
        );
    }
    let n = u128::try_from(accounts.len()).expect("small");
    assert_eq!(
        usdt + engine.fee_account(),
        USDT_FAUCET_MICROS * n,
        "USDT is conserved, counting the fee account"
    );
    assert_eq!(
        btc,
        u128::from(BTC_FAUCET_SATS) * u128::try_from(accounts.len()).expect("small"),
        "BTC is conserved"
    );
}

#[test]
fn random_sequences_conserve_assets_and_keep_reserves_equal_to_open_orders() {
    for seed in [1, 2, 3, 42, 4242] {
        random_run(seed, 3_000);
    }
}

fn places_agree(
    engine: &Engine,
    rng: &mut rand_chacha::ChaCha8Rng,
    n: usize,
    next: &mut u64,
    client: &mut u64,
) {
    use rand::Rng;
    for _ in 0..n {
        let account = if rng.random_bool(0.05) {
            AccountId::new(99)
        } else if rng.random_bool(0.5) {
            A
        } else {
            B
        };
        let lots = if rng.random_bool(0.05) {
            0
        } else {
            rng.random_range(1..=1_200)
        };
        let place = Place {
            account,
            client_id: *client,
            side: if rng.random_bool(0.5) {
                Side::Buy
            } else {
                Side::Sell
            },
            price: Price::new(rng.random_range(9_400_000..=10_600_000)),
            lots: Lots::new(lots),
            tif: TimeInForce::GoodTillCancelled,
        };
        *client = (*client).saturating_add(1);
        let reference = if rng.random_bool(0.9) { REF } else { None };
        let by_refusal = if !engine.has_account(account) {
            Some(Reject::UnknownAccount)
        } else if engine.queued_len() > 0 && !engine.is_sealed() {
            Some(Reject::OutcomePending)
        } else {
            engine.refusal(&place, reference, false)
        };
        let at = Seq::new(*next);
        *next = (*next).saturating_add(1);
        let mut probe = engine.clone();
        let by_place = match probe.place(place, at, reference).reply {
            Reply::Accepted { .. } => None,
            Reply::Rejected(reason) => Some(reason),
            other => panic!("a place answered {other:?}"),
        };
        assert_eq!(
            by_refusal,
            by_place,
            "{account:?} {} {} at {} reference {:?}",
            place.price.ticks(),
            place.lots.get(),
            at.get(),
            reference
        );
    }
}

#[test]
fn refusal_and_check_and_open_agree_on_every_generated_place() {
    use rand::SeedableRng;
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(0x1_00_20_00_0a_00_00_01);
    let accounts = [A, B];
    let mut engine = fresh(&accounts);
    let mut next = 10_000u64;
    let mut client = 10_000u64;

    places_agree(&engine, &mut rng, 4_000, &mut next, &mut client);

    let mut config = EngineConfig::spec1();
    config.max_lots = Lots::new(1_000);
    config.min_price = Price::new(9_500_000);
    config.max_price = Price::new(10_500_000);
    config.max_value = 10_000_000_000;
    config.max_open_per_account = 4;
    engine.set_config(config);
    places_agree(&engine, &mut rng, 4_000, &mut next, &mut client);

    let resting = Place {
        account: A,
        client_id: client,
        side: Side::Sell,
        price: Price::new(10_000_000),
        lots: Lots::new(1),
        tif: TimeInForce::GoodTillCancelled,
    };
    client = client.saturating_add(1);
    assert!(matches!(
        engine.place(resting, Seq::new(next), REF).reply,
        Reply::Accepted { .. }
    ));
    next = next.saturating_add(1);
    places_agree(&engine, &mut rng, 4_000, &mut next, &mut client);

    engine.set_frozen(B, true);
    places_agree(&engine, &mut rng, 3_000, &mut next, &mut client);
    engine.set_frozen(B, false);

    let sells = [
        (Side::Sell, 9_500_000u64, 1u64),
        (Side::Sell, 9_500_001, 1),
        (Side::Sell, 9_500_002, 1),
    ];
    for (side, price, lots) in sells {
        let place = Place {
            account: A,
            client_id: client,
            side,
            price: Price::new(price),
            lots: Lots::new(lots),
            tif: TimeInForce::GoodTillCancelled,
        };
        client = client.saturating_add(1);
        assert!(matches!(
            engine.place(place, Seq::new(next), REF).reply,
            Reply::Accepted { .. }
        ));
        next = next.saturating_add(1);
    }
    places_agree(&engine, &mut rng, 3_000, &mut next, &mut client);

    let order = match engine
        .place(
            Place {
                account: B,
                client_id: client,
                side: Side::Sell,
                price: Price::new(10_000_000),
                lots: Lots::new(1),
                tif: TimeInForce::GoodTillCancelled,
            },
            Seq::new(next),
            REF,
        )
        .reply
    {
        Reply::Accepted { order } => order,
        other => panic!("a resting order: {other:?}"),
    };
    client = client.saturating_add(1);
    next = next.saturating_add(1);
    engine
        .seal(BatchId::new(next), REF)
        .expect("the batch seals");
    next = next.saturating_add(1);
    engine.cancel(B, order, Seq::new(next));
    next = next.saturating_add(1);
    engine.outcome().expect("the outcome applies");
    assert!(!engine.is_sealed() && engine.queued_len() > 0, "draining");
    places_agree(&engine, &mut rng, 2_000, &mut next, &mut client);
    while engine.apply_queued(Seq::new(next), REF).is_some() {
        next = next.saturating_add(1);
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

fn usdt(w: &Writer, account: AccountId) -> (u128, u128) {
    let f = w.engine.funds(account);
    (f.usdt_available, f.usdt_reserved)
}

#[test]
fn spec1_sets_the_taker_fee_at_four_thousand_micro_usdt() {
    assert_eq!(EngineConfig::spec1().taker_fee, FEE);
}

#[test]
fn a_buy_reserves_the_fee_with_its_funds_and_is_refused_if_it_cannot_cover_both() {
    let mut w = Writer::new();
    let all_in = USDT_FAUCET_MICROS / 10_000_000;
    assert_eq!(
        w.place(
            A,
            1,
            Side::Buy,
            10_000_000,
            u64::try_from(all_in).expect("small")
        )
        .reply,
        Reply::Rejected(Reject::Funds),
        "1,000 lots take every micro-USDT, leaving none for the fee"
    );
    let buy = accepted(&w.place(A, 2, Side::Buy, 10_000_000, 999));
    assert_eq!(
        usdt(&w, A),
        (
            USDT_FAUCET_MICROS - 9_990_000_000 - FEE,
            9_990_000_000 + FEE
        )
    );
    let open = w.engine.open_orders(A);
    assert_eq!(open[0].id, buy);
    assert_eq!(open[0].fee_reserved, FEE);
    accepted(&w.place(B, 1, Side::Sell, 10_000_000, 1));
    assert_eq!(
        w.engine.open_orders(B)[0].fee_reserved,
        0,
        "a sell pays from its proceeds, so it reserves no fee"
    );
}

#[test]
fn a_passive_fill_pays_nothing_and_a_maker_split_into_many_orders_gains_nothing() {
    let mut w = Writer::new();
    for i in 0..100 {
        accepted(&w.place(B, 1 + i, Side::Sell, 10_000_000, 1));
    }
    w.seal();
    w.clear();
    assert_eq!(w.engine.fee_account(), 0, "no buyer, no fill, no fee");
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 100));
    w.seal();
    let (applied, _) = w.clear();
    assert_eq!(
        w.engine.fee_account(),
        FEE,
        "the one aggressive order pays once"
    );
    assert_eq!(applied.fees.get(&buy), Some(&FEE));
    assert_eq!(applied.fees.values().filter(|f| **f > 0).count(), 1);
    assert_eq!(
        applied.fees.len(),
        101,
        "every fill has a fee, 0 for the passive ones"
    );
    assert_eq!(
        usdt(&w, B).0,
        USDT_FAUCET_MICROS + 100 * 10_000_000,
        "the maker keeps all its proceeds"
    );
    assert_eq!(
        usdt(&w, A),
        (USDT_FAUCET_MICROS - 100 * 10_000_000 - FEE, 0)
    );
}

#[test]
fn an_unfilled_buy_gets_its_fee_reserve_back_after_a_clear_a_no_trade_a_hold_or_an_expiry() {
    let mut w = Writer::new();
    accepted(&w.place(B, 1, Side::Sell, 10_000_000, 1));
    accepted(&w.place(A, 1, Side::Buy, 10_000_000, 1));
    let rests = accepted(&w.place(A, 2, Side::Buy, 9_900_000, 1));
    w.seal();
    w.clear();
    let open = w.engine.open_orders(A);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, rests);
    assert_eq!(
        open[0].fee_reserved, 0,
        "a clear that leaves it unfilled releases the fee"
    );
    assert_eq!(
        usdt(&w, A).1,
        9_900_000,
        "only the principal stays reserved"
    );

    let mut w = Writer::new();
    accepted(&w.place(A, 1, Side::Buy, 9_900_000, 1));
    w.seal();
    assert_eq!(
        usdt(&w, A).1,
        9_900_000 + FEE,
        "sealed, it still holds the fee"
    );
    let (applied, _) = w.clear();
    assert!(matches!(applied.outcome, Outcome::NoTrade));
    assert_eq!(usdt(&w, A).1, 9_900_000, "a no-trade releases it");

    let mut w = Writer::new();
    accepted(&w.place(A, 1, Side::Buy, 10_000_000, 1));
    let at = w.at();
    w.engine.seal(BatchId::new(at.get()), None).expect("seal");
    assert_eq!(usdt(&w, A).1, 10_000_000 + FEE);
    let (applied, _) = w.clear();
    assert!(matches!(applied.outcome, Outcome::Hold(_)));
    assert_eq!(usdt(&w, A).1, 10_000_000, "a hold releases it");

    let mut w = Writer::new();
    accepted(&w.place_tif(
        A,
        1,
        Side::Buy,
        9_900_000,
        1,
        TimeInForce::ImmediateOrCancel,
    ));
    w.seal();
    assert_eq!(usdt(&w, A).1, 9_900_000 + FEE);
    w.clear();
    assert_eq!(
        usdt(&w, A),
        (USDT_FAUCET_MICROS, 0),
        "an IOC expiry releases all of it"
    );
    assert_eq!(w.engine.fee_account(), 0);
}

#[test]
fn a_cancel_at_once_releases_the_fee_and_a_queued_cancel_keeps_it_until_the_outcome() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 1));
    assert_eq!(usdt(&w, A).1, 10_000_000 + FEE);
    w.cancel(A, buy);
    assert_eq!(usdt(&w, A), (USDT_FAUCET_MICROS, 0));

    let mut w = Writer::new();
    accepted(&w.place(A, 1, Side::Buy, 10_000_000, 1));
    accepted(&w.place(A, 2, Side::Buy, 9_900_000, 1));
    assert_eq!(usdt(&w, A).1, 19_900_000 + 2 * FEE);
    let at = w.at();
    w.engine.cancel_all(A, at);
    assert_eq!(
        usdt(&w, A),
        (USDT_FAUCET_MICROS, 0),
        "cancel-all releases both fees"
    );

    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 9_900_000, 1));
    w.seal();
    w.cancel(A, buy);
    assert_eq!(
        usdt(&w, A).1,
        9_900_000 + FEE,
        "queued: the fee stays reserved"
    );
    let (_, queued) = w.clear();
    assert!(matches!(queued[0].1, Reply::Cancelled { .. }));
    assert_eq!(
        usdt(&w, A),
        (USDT_FAUCET_MICROS, 0),
        "the unfilled order's cancel releases all"
    );

    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 1));
    accepted(&w.place(B, 1, Side::Sell, 10_000_000, 1));
    w.seal();
    let (_, answer) = w.cancel(A, buy);
    assert_eq!(answer.reply, Reply::Queued { order: buy });
    assert_eq!(
        usdt(&w, A).1,
        10_000_000 + FEE,
        "a sealed buy keeps its fee reserve"
    );
    w.clear();
    assert_eq!(w.engine.fee_account(), 2 * FEE, "it filled, so it paid");
    assert_eq!(usdt(&w, A), (USDT_FAUCET_MICROS - 10_000_000 - FEE, 0));
}

#[test]
fn lowering_a_buy_keeps_its_fee_reserve_and_a_refused_replacement_leaves_every_reserve() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 10));
    let (_, a) = w.modify(A, buy, 10_000_000, 4, 10);
    assert_eq!(a.reply, Reply::Modified { order: buy });
    assert_eq!(usdt(&w, A).1, 4 * 10_000_000 + FEE);
    let before = w.engine.funds(A);
    let (_, a) = w.modify(A, buy, 10_000_000, 1_000, 4);
    assert_eq!(a.reply, Reply::Rejected(Reject::Funds));
    assert_eq!(w.engine.funds(A), before);
    assert_eq!(w.engine.open_orders(A)[0].fee_reserved, FEE);
    let (_, a) = w.modify(A, buy, 10_100_000, 4, 4);
    let Reply::Replaced { new, .. } = a.reply else {
        panic!("replaced")
    };
    assert_eq!(
        usdt(&w, A).1,
        4 * 10_100_000 + FEE,
        "the replacement reserves its own fee"
    );
    assert_eq!(w.engine.open_orders(A)[0].id, new);
}

#[test]
fn a_sell_whose_proceeds_are_under_the_fee_pays_only_its_proceeds() {
    let reference = Some(Price::new(3_000));
    let mut engine = Engine::new(EngineConfig::spec1());
    for (account, at) in [(A, 1), (B, 2)] {
        engine.open_account(account, Seq::new(at)).expect("open");
        engine.faucet(account, 0).expect("faucet");
    }
    let place = |account, side| Place {
        account,
        client_id: 1,
        side,
        price: Price::new(3_000),
        lots: Lots::new(1),
        tif: TimeInForce::GoodTillCancelled,
    };
    accepted(&engine.place(place(B, Side::Sell), Seq::new(3), reference));
    accepted(&engine.place(place(A, Side::Buy), Seq::new(4), reference));
    engine.seal(BatchId::new(5), reference).expect("seal");
    let applied = engine.outcome().expect("outcome");
    assert_eq!(applied.fees.get(&OrderId::new(3)), Some(&3_000));
    assert_eq!(applied.fees.get(&OrderId::new(4)), Some(&FEE));
    assert_eq!(engine.funds(B).usdt_available, USDT_FAUCET_MICROS);
    assert_eq!(engine.fee_account(), 3_000 + FEE);
}

#[test]
fn a_fee_set_in_the_config_is_reserved_and_charged_at_that_amount() {
    let config = EngineConfig {
        taker_fee: 6_000,
        ..EngineConfig::spec1()
    };
    let mut engine = Engine::new(config);
    for (account, at) in [(A, 1), (B, 2)] {
        engine.open_account(account, Seq::new(at)).expect("open");
        engine.faucet(account, 0).expect("faucet");
    }
    let place = |account, side| Place {
        account,
        client_id: 1,
        side,
        price: Price::new(10_000_000),
        lots: Lots::new(1),
        tif: TimeInForce::GoodTillCancelled,
    };
    accepted(&engine.place(place(A, Side::Buy), Seq::new(3), REF));
    assert_eq!(engine.open_orders(A)[0].fee_reserved, 6_000);
    accepted(&engine.place(place(B, Side::Sell), Seq::new(4), REF));
    engine.seal(BatchId::new(5), REF).expect("seal");
    engine.outcome().expect("outcome");
    assert_eq!(engine.fee_account(), 12_000);
}

#[test]
fn a_queued_replacement_is_a_new_aggressive_buy_that_reserves_its_own_fee() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 9_900_000, 1));
    w.seal();
    let (_, a) = w.modify(A, buy, 9_950_000, 1, 1);
    assert_eq!(a.reply, Reply::Queued { order: buy });
    let (_, queued) = w.clear();
    let Reply::Replaced { new, .. } = queued[0].1 else {
        panic!("replaced")
    };
    let open = w.engine.open_orders(A);
    assert_eq!(open[0].id, new);
    assert_eq!(open[0].fee_reserved, FEE);
    assert_eq!(usdt(&w, A).1, 9_950_000 + FEE);
}

#[test]
fn the_engine_counts_btc_in_satoshis() {
    let mut w = Writer::new();
    assert_eq!(LOT_SATS, 10_000, "a lot is 0.0001 BTC");
    assert_eq!(
        w.engine.funds(A).btc_available,
        10_000_000,
        "the faucet's 0.1 BTC"
    );
    let sell = accepted(&w.place(B, 1, Side::Sell, 10_000_000, 1));
    assert_eq!(w.engine.funds(B).btc_available, 10_000_000 - 10_000);
    assert_eq!(w.engine.funds(B).btc_reserved, 10_000);
    let open = w.engine.open_orders(B);
    assert_eq!(
        open.iter().find(|o| o.id == sell).expect("open").held,
        Held::Btc(10_000)
    );
    accepted(&w.place(A, 1, Side::Buy, 10_000_000, 1));
    w.seal();
    w.clear();
    assert_eq!(
        w.engine.funds(A).btc_available,
        10_000_000 + 10_000,
        "a buy fill of 1 lot"
    );
    assert_eq!(
        w.engine.funds(B).btc_reserved,
        0,
        "the sell's reserve is spent"
    );
}

#[test]
fn the_largest_sell_needs_its_whole_size_in_satoshis() {
    let mut w = Writer::new();
    assert_eq!(
        w.place(A, 1, Side::Sell, 10_000_000, 10_000_000).reply,
        Reply::Rejected(Reject::Funds),
        "10,000,000 lots need 10^11 satoshis; the faucet gave 10^7"
    );
    assert_eq!(
        w.place(A, 2, Side::Sell, 10_000_000, 1_001).reply,
        Reply::Rejected(Reject::Funds),
        "1,001 lots need 10,010,000 satoshis"
    );
    accepted(&w.place(A, 3, Side::Sell, 10_000_000, 1_000));
    assert_eq!(w.engine.funds(A).btc_reserved, 10_000_000);
    assert_eq!(w.engine.funds(A).btc_available, 0);
}

#[test]
fn an_outcome_reports_each_fee_reserve_it_gives_back() {
    let mut w = Writer::new();
    let gtc = accepted(&w.place(A, 1, Side::Buy, 9_000_000, 2));
    let ioc = accepted(&w.place_tif(
        A,
        2,
        Side::Buy,
        9_000_000,
        1,
        TimeInForce::ImmediateOrCancel,
    ));
    let sell = accepted(&w.place(B, 1, Side::Sell, 11_000_000, 1));
    w.seal();
    let (applied, _) = w.clear();
    assert!(
        matches!(applied.outcome, Outcome::NoTrade),
        "{:?}",
        applied.outcome
    );
    assert_eq!(
        applied
            .released
            .iter()
            .map(|(o, r)| (*o, *r))
            .collect::<Vec<_>>(),
        vec![(gtc, FEE), (ioc, FEE)],
        "each unfilled buy gets its whole fee reserve back, by order id"
    );
    assert!(
        !applied.released.contains_key(&sell),
        "a sell holds no fee, so releases none"
    );
    assert_eq!(applied.expired, vec![ioc]);
    assert_eq!(
        w.engine.funds(A).usdt_reserved,
        9_000_000 * 2,
        "only the GTC buy's cost stays held"
    );
}

#[test]
fn a_deposit_credits_any_number_of_satoshis_or_micro_usdt_and_a_reserve_stays_whole_lots() {
    let mut engine = Engine::new(EngineConfig::spec1());
    let a = AccountId::new(41);
    engine.open_account(a, Seq::new(1)).expect("open");
    engine.credit_btc(a, 12_345).expect("a part-lot deposit");
    engine
        .credit_usdt(a, 1_000_001)
        .expect("a deposit of any micro-USDT");
    let funds = engine.funds(a);
    assert_eq!(
        (funds.btc_available, funds.usdt_available),
        (12_345, 1_000_001)
    );
    let sell = Place {
        account: a,
        client_id: 1,
        side: Side::Sell,
        price: Price::new(10_000_000),
        lots: Lots::new(1),
        tif: TimeInForce::GoodTillCancelled,
    };
    assert!(matches!(
        engine
            .place(sell, Seq::new(2), Some(Price::new(10_000_000)))
            .reply,
        Reply::Accepted { .. }
    ));
    let funds = engine.funds(a);
    assert_eq!(
        (funds.btc_available, funds.btc_reserved),
        (2_345, 10_000),
        "a sell of 1 lot still reserves 10,000 satoshis"
    );
    assert_eq!(
        engine.credit_btc(AccountId::new(42), 1),
        Err(Reject::UnknownAccount)
    );
    assert_eq!(
        engine.credit_btc(a, u128::MAX),
        Err(Reject::Funds),
        "a credit that would overflow is refused and changes nothing"
    );
    assert_eq!(engine.funds(a).btc_available, 2_345);
}

fn version_2(max_lots: u64, max_open: usize, prices: (u64, u64), max_value: u128) -> EngineConfig {
    EngineConfig {
        max_lots: Lots::new(max_lots),
        max_open_per_account: max_open,
        min_price: Price::new(prices.0),
        max_price: Price::new(prices.1),
        max_value,
        ..EngineConfig::spec1()
    }
}

const TIGHT: (u64, u64) = (9_500_000, 10_500_000);

#[test]
fn version_2_checks_size_then_price_range_then_value_then_the_reference_and_open_orders() {
    let mut w = Writer::with(version_2(100, 2, TIGHT, 1_000_000_000));
    let rejected = |a: Answer| a.reply;
    assert_eq!(
        rejected(w.place(A, 1, Side::Buy, 10_000_000, 101)),
        Reply::Rejected(Reject::TooLarge)
    );
    for (client, price) in [(2, 9_499_999), (3, 10_500_001)] {
        assert_eq!(
            rejected(w.place(A, client, Side::Buy, price, 1)),
            Reply::Rejected(Reject::PriceRange),
            "{price}"
        );
    }
    assert_eq!(
        rejected(w.place(A, 4, Side::Buy, 10_000_001, 100)),
        Reply::Rejected(Reject::ValueTooLarge),
        "100 lots at 10,000,001 ticks is 1,000,000,100 micro-USDT"
    );
    assert_eq!(
        rejected(w.place(A, 5, Side::Buy, 20_000_000, 0)),
        Reply::Rejected(Reject::ZeroSize)
    );
    assert_eq!(
        rejected(w.place(A, 6, Side::Buy, 20_000_000, 101)),
        Reply::Rejected(Reject::TooLarge)
    );
    assert_eq!(
        rejected(w.place(A, 7, Side::Buy, 10_500_001, 100)),
        Reply::Rejected(Reject::PriceRange),
        "an out-of-range price over the value limit names the price"
    );
    let at = w.at();
    let no_reference = w.engine.place(
        Place {
            account: A,
            client_id: 8,
            side: Side::Buy,
            price: Price::new(10_000_001),
            lots: Lots::new(100),
            tif: TimeInForce::GoodTillCancelled,
        },
        at,
        None,
    );
    assert_eq!(
        no_reference.reply,
        Reply::Rejected(Reject::ValueTooLarge),
        "the value check comes before the reference"
    );
    let ninth = accepted(&w.place(A, 9, Side::Buy, 9_500_000, 1));
    accepted(&w.place(A, 10, Side::Buy, 10_000_000, 100));
    assert_eq!(
        rejected(w.place(A, 11, Side::Buy, 10_500_000, 1)),
        Reply::Rejected(Reject::TooManyOpen)
    );
    assert_eq!(
        rejected(w.place(A, 9, Side::Buy, 20_000_000, 101)),
        Reply::Accepted { order: ninth },
        "a repeated client order id gets its first answer before any limit"
    );
    assert_eq!(
        rejected(w.place(AccountId::new(99), 1, Side::Buy, 20_000_000, 101)),
        Reply::Rejected(Reject::UnknownAccount),
        "an unknown account is refused before any limit"
    );
    w.engine.set_frozen(B, true);
    assert_eq!(
        rejected(w.place(B, 1, Side::Buy, 20_000_000, 0)),
        Reply::Rejected(Reject::Frozen),
        "a frozen account is refused before every limit"
    );
}

#[test]
fn version_2_admits_each_limit_at_its_bound() {
    let mut w = Writer::with(version_2(100, 3, TIGHT, 1_000_000_000));
    accepted(&w.place(A, 1, Side::Buy, 9_500_000, 1));
    accepted(&w.place(A, 2, Side::Buy, 10_500_000, 1));
    accepted(&w.place(A, 3, Side::Buy, 10_000_000, 100));
}

#[test]
fn a_lowered_limit_leaves_resting_orders_a_cut_passes_and_a_replacement_is_checked_but_never_too_many_open()
 {
    let mut w = Writer::new();
    let first = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 200));
    let second = accepted(&w.place(A, 2, Side::Buy, 10_000_000, 200));
    w.engine.set_config(version_2(100, 1, TIGHT, 1_000_000_000));
    assert_eq!(w.engine.open_orders(A).len(), 2, "both orders rest");
    let (_, cut) = w.modify(A, first, 10_000_000, 150, 200);
    assert_eq!(
        cut.reply,
        Reply::Modified { order: first },
        "a size cut meets no limit, even above max_lots"
    );
    let funds = w.engine.funds(A);
    let before = w.engine.open_orders(A);
    for (price, lots, why) in [
        (10_000_001, 101, Reject::TooLarge),
        (10_500_001, 1, Reject::PriceRange),
        (10_000_001, 100, Reject::ValueTooLarge),
    ] {
        let (_, refused) = w.modify(A, second, price, lots, 200);
        assert_eq!(refused.reply, Reply::Rejected(why), "{price} {lots}");
        assert_eq!(
            w.engine.open_orders(A),
            before,
            "the original stays as it was"
        );
        assert_eq!(w.engine.funds(A), funds, "with its reserve");
    }
    let (_, replaced) = w.modify(A, second, 10_000_001, 50, 200);
    assert!(
        matches!(replaced.reply, Reply::Replaced { old, .. } if old == second),
        "a replacement swaps one order for one, so it is never too_many_open: {replaced:?}"
    );
    assert_eq!(
        w.place(A, 3, Side::Buy, 10_000_000, 1).reply,
        Reply::Rejected(Reject::TooManyOpen),
        "an account above a lowered max_open places nothing new"
    );
}

#[test]
fn version_1_keeps_its_constants() {
    let mut w = Writer::new();
    w.engine.credit_usdt(A, 1_000_000_000_000).expect("credit");
    accepted(&w.place(A, 1, Side::Buy, 10_000_000, 10_001));
    assert_eq!(
        w.place(A, 2, Side::Buy, 10_000_000, 10_000_001).reply,
        Reply::Rejected(Reject::TooLarge)
    );
    accepted(&w.place(A, 3, Side::Buy, 9_000_001, 1));
}

#[test]
fn a_modify_of_an_order_a_fill_changed_is_changed_by_fill_before_any_limit() {
    let mut w = Writer::with(version_2(100, 200, TIGHT, 1_000_000_000));
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 10));
    accepted(&w.place(B, 1, Side::Sell, 10_000_000, 4));
    w.seal();
    let (at, answer) = w.modify(A, buy, 10_500_001, 101, 10);
    assert_eq!(answer.reply, Reply::Queued { order: buy });
    let (_, queued) = w.clear();
    assert_eq!(queued, vec![(at, Reply::Rejected(Reject::ChangedByFill))]);
}

#[test]
fn the_collars_accepted_prices_are_the_engines_own_edges() {
    let mut client = 1_000;
    for basis_points in [1_000, 333, 1, 10_000, 15_000] {
        let collar = fbx_core::Collar::from_basis_points(basis_points);
        let mut w = Writer::with(EngineConfig {
            collar,
            ..EngineConfig::spec1()
        });
        for reference in [10_000_000, 5_946_003, 7, 1] {
            let mut verdict = |side: Side, price: u64| {
                client += 1;
                let at = w.at();
                w.engine
                    .place(
                        Place {
                            account: if side == Side::Buy { A } else { B },
                            client_id: client,
                            side,
                            price: Price::new(price),
                            lots: Lots::new(1),
                            tif: TimeInForce::ImmediateOrCancel,
                        },
                        at,
                        Some(Price::new(reference)),
                    )
                    .reply
            };
            let edges = collar.accepted(Price::new(reference));
            let case = format!("a {basis_points} bp collar at {reference} ticks: {edges:?}");
            if let Some((buy_max, sell_min)) = edges {
                assert!(
                    matches!(verdict(Side::Buy, buy_max.ticks()), Reply::Accepted { .. }),
                    "{case}: a buy at the edge"
                );
                assert_eq!(
                    verdict(Side::Buy, buy_max.ticks() + 1),
                    Reply::Rejected(Reject::Collar),
                    "{case}: a buy a tick over"
                );
                assert!(
                    matches!(
                        verdict(Side::Sell, sell_min.ticks().max(1)),
                        Reply::Accepted { .. }
                    ),
                    "{case}: a sell at the edge"
                );
                if sell_min.ticks() > 1 {
                    assert_eq!(
                        verdict(Side::Sell, sell_min.ticks() - 1),
                        Reply::Rejected(Reject::Collar),
                        "{case}: a sell a tick under"
                    );
                }
            } else {
                assert!(
                    basis_points > 10_000,
                    "{case}: no edges for a collar of at most 100%"
                );
                assert_eq!(
                    verdict(Side::Sell, 1),
                    Reply::Rejected(Reject::Collar),
                    "{case}: the engine refuses every sell"
                );
                assert_eq!(
                    verdict(Side::Sell, reference),
                    Reply::Rejected(Reject::Collar),
                    "{case}: even at the reference"
                );
            }
        }
    }
}
