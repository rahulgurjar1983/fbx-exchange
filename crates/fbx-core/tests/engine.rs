#![doc = "The writer's single sequence of requests, seals and outcomes (spec 1 rules 2 to 8, 11 and Records 4)."]

use fbx_core::engine::{
    Engine, EngineConfig, Funds, Place, Reject, Reply, TimeInForce, USDT_FAUCET_MICROS,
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
    ) -> Reply {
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
    ) -> Reply {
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

    fn seal(&mut self) -> BatchId {
        let at = self.at();
        let batch = BatchId::new(at.get());
        self.engine.seal(batch, REF).expect("seal");
        batch
    }

    fn clear(&mut self) -> fbx_core::engine::Applied {
        self.engine.outcome().expect("outcome")
    }
}

fn accepted(reply: &Reply) -> OrderId {
    match reply {
        Reply::Accepted { order } => *order,
        other => panic!("expected accepted, got {other:?}"),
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
    let at = w.at();
    assert_eq!(w.engine.cancel(A, buy, at), Reply::Cancelled { order: buy });
    w.seal();
    assert!(w.engine.sealed_orders().is_empty());
}

#[test]
fn a_cancel_of_a_sealed_order_is_queued_and_applies_right_after_the_outcome() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 5));
    w.seal();
    let at = w.at();
    assert_eq!(w.engine.cancel(A, buy, at), Reply::Queued { order: buy });
    let applied = w.clear();
    assert_eq!(applied.outcome, Outcome::NoTrade);
    assert_eq!(applied.queued, vec![(at, Reply::Cancelled { order: buy })]);
    assert!(w.engine.open_orders(A).is_empty());
    assert_eq!(w.engine.funds(A).usdt_reserved, 0);
}

#[test]
fn a_queued_modify_after_a_partial_fill_is_rejected_and_the_order_stays_as_filled() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 10));
    accepted(&w.place(B, 1, Side::Sell, 10_000_000, 4));
    w.seal();
    let at = w.at();
    assert_eq!(
        w.engine.modify(
            A,
            buy,
            Price::new(10_000_000),
            Lots::new(8),
            Lots::new(10),
            at
        ),
        Reply::Queued { order: buy }
    );
    let applied = w.clear();
    assert!(matches!(applied.outcome, Outcome::Clear(_)));
    assert_eq!(
        applied.queued,
        vec![(at, Reply::Rejected(Reject::ChangedByFill))]
    );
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
    let first = w.at();
    let second = w.at();
    assert_eq!(
        w.engine.modify(
            A,
            buy,
            Price::new(10_900_000),
            Lots::new(3),
            Lots::new(5),
            first
        ),
        Reply::Queued { order: buy }
    );
    assert_eq!(
        w.engine.modify(
            A,
            buy,
            Price::new(10_900_000),
            Lots::new(9),
            Lots::new(5),
            second
        ),
        Reply::Queued { order: buy }
    );
    let applied = w.clear();
    assert!(
        matches!(applied.outcome, Outcome::Hold(_)),
        "{:?}",
        applied.outcome
    );
    assert_eq!(applied.expired, vec![ioc]);
    assert_eq!(
        applied.queued,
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
    let reply = w.engine.place(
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
    assert_eq!(reply, Reply::Rejected(Reject::NoReference));
    let at = w.at();
    w.engine.seal(BatchId::new(at.get()), None).expect("seal");
    assert!(matches!(w.clear().outcome, Outcome::Hold(_)));
}

#[test]
fn acceptance_checks_size_collar_funds_self_trade_and_open_order_count() {
    let mut w = Writer::new();
    assert_eq!(
        w.place(A, 1, Side::Buy, 10_000_000, 10_000_001),
        Reply::Rejected(Reject::TooLarge)
    );
    assert_eq!(
        w.place(A, 2, Side::Buy, 10_000_000, 0),
        Reply::Rejected(Reject::ZeroSize)
    );
    assert_eq!(
        w.place(A, 3, Side::Buy, 11_000_001, 1),
        Reply::Rejected(Reject::Collar)
    );
    assert_eq!(
        w.place(A, 4, Side::Sell, 8_999_999, 1),
        Reply::Rejected(Reject::Collar)
    );
    assert_eq!(
        w.place(A, 5, Side::Buy, 10_000_000, 1_001),
        Reply::Rejected(Reject::Funds),
        "10,000 USDT buys at most 1,000 lots at 10,000 USDT a BTC"
    );
    assert_eq!(
        w.place(A, 6, Side::Sell, 10_000_000, 1_001),
        Reply::Rejected(Reject::Funds),
        "0.1 BTC is 1,000 lots"
    );
    accepted(&w.place(A, 7, Side::Buy, 10_000_000, 1));
    assert_eq!(
        w.place(A, 8, Side::Sell, 9_999_999, 1),
        Reply::Rejected(Reject::SelfTrade)
    );
    accepted(&w.place(A, 9, Side::Sell, 10_000_001, 1));
    for i in 0..198 {
        accepted(&w.place(A, 100 + i, Side::Buy, 9_000_000, 1));
    }
    assert_eq!(
        w.place(A, 1_000, Side::Buy, 9_000_000, 1),
        Reply::Rejected(Reject::TooManyOpen)
    );
}

#[test]
fn a_fill_moves_both_assets_and_returns_the_unused_reserve() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_500_000, 10));
    accepted(&w.place(B, 1, Side::Sell, 10_000_000, 10));
    w.seal();
    let applied = w.clear();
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
    assert!(w.engine.open_orders(A).iter().all(|o| o.id != buy));
}

#[test]
fn lowering_size_keeps_priority_and_a_price_change_loses_it() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 10));
    let first = w.seal();
    w.clear();
    let at = w.at();
    assert_eq!(
        w.engine.modify(
            A,
            buy,
            Price::new(10_000_000),
            Lots::new(6),
            Lots::new(10),
            at
        ),
        Reply::Modified { order: buy }
    );
    let kept = w.engine.open_orders(A)[0].clone();
    assert_eq!(
        (kept.id, kept.batch, kept.lots),
        (buy, Some(first), Lots::new(6))
    );
    let at = w.at();
    let reply = w.engine.modify(
        A,
        buy,
        Price::new(10_100_000),
        Lots::new(6),
        Lots::new(6),
        at,
    );
    let Reply::Replaced { old, new } = reply else {
        panic!("a price change is a cancel and a new order, got {reply:?}")
    };
    assert_eq!(old, buy);
    let open = w.engine.open_orders(A);
    assert_eq!(open.len(), 1);
    assert_eq!((open[0].id, open[0].batch), (new, None));
}

#[test]
fn cancel_all_cancels_unsealed_orders_now_and_queues_the_sealed_ones() {
    let mut w = Writer::new();
    let sealed = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 1));
    w.seal();
    let fresh = accepted(&w.place(A, 2, Side::Buy, 10_000_000, 1));
    let at = w.at();
    assert_eq!(
        w.engine.cancel_all(A, at),
        Reply::CancelAll {
            cancelled: vec![fresh],
            queued: vec![sealed],
        }
    );
    accepted(&w.place(A, 3, Side::Buy, 10_000_000, 1));
    let applied = w.clear();
    assert_eq!(
        applied.queued,
        vec![(at, Reply::Cancelled { order: sealed })]
    );
}

#[test]
fn a_request_against_a_gone_order_says_why() {
    let mut w = Writer::new();
    let buy = accepted(&w.place(A, 1, Side::Buy, 10_000_000, 5));
    accepted(&w.place(B, 1, Side::Sell, 10_000_000, 5));
    w.seal();
    let at = w.at();
    assert_eq!(w.engine.cancel(A, buy, at), Reply::Queued { order: buy });
    let applied = w.clear();
    assert_eq!(
        applied.queued,
        vec![(at, Reply::Rejected(Reject::AlreadyFilled))]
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
    let at = w.at();
    assert_eq!(
        w.engine.cancel(A, ioc, at),
        Reply::Rejected(Reject::AlreadyExpired)
    );
    let gone = accepted(&w.place(A, 3, Side::Buy, 9_500_000, 1));
    let at = w.at();
    w.engine.cancel(A, gone, at);
    let at = w.at();
    assert_eq!(
        w.engine.cancel(A, gone, at),
        Reply::Rejected(Reject::AlreadyCancelled)
    );
    let at = w.at();
    assert_eq!(
        w.engine.cancel(B, gone, at),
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
    let Outcome::Clear(clear) = w.clear().outcome else {
        panic!("a clear")
    };
    assert_eq!(clear.tie_winners.len(), 1);
    let winner = *clear.tie_winners.iter().next().expect("a winner");
    assert_eq!(w.engine.rotation().get(winner), Some(batch));
}

fn random_run(seed: u64, steps: usize) -> (Engine, Vec<AccountId>) {
    use rand::{Rng, SeedableRng};
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(seed);
    let mut engine = Engine::new(EngineConfig::spec1());
    let accounts: Vec<AccountId> = (1..=4).map(AccountId::new).collect();
    let mut next = 1u64;
    let mut at = || {
        let s = Seq::new(next);
        next += 1;
        s
    };
    for a in &accounts {
        engine.open_account(*a, at()).expect("open");
        engine.faucet(*a, 0).expect("faucet");
    }
    let mut sealed = false;
    for step in 0..steps {
        let account = accounts[rng.random_range(0..accounts.len())];
        let mine: Vec<OrderId> = engine.open_orders(account).iter().map(|o| o.id).collect();
        match rng.random_range(0..10) {
            0..=4 => {
                let side = if rng.random_bool(0.5) {
                    Side::Buy
                } else {
                    Side::Sell
                };
                let tif = if rng.random_bool(0.2) {
                    TimeInForce::ImmediateOrCancel
                } else {
                    TimeInForce::GoodTillCancelled
                };
                engine.place(
                    Place {
                        account,
                        client_id: u64::try_from(step).expect("small"),
                        side,
                        price: Price::new(rng.random_range(9_500_000..=10_500_000)),
                        lots: Lots::new(rng.random_range(1..=40)),
                        tif,
                    },
                    at(),
                    REF,
                );
            }
            5 if !mine.is_empty() => {
                engine.cancel(account, mine[rng.random_range(0..mine.len())], at());
            }
            6 if !mine.is_empty() => {
                let o = engine.open_orders(account)[rng.random_range(0..mine.len())].clone();
                let lots = Lots::new(rng.random_range(1..=o.lots.get().max(1)));
                let price = if rng.random_bool(0.5) {
                    o.price
                } else {
                    Price::new(rng.random_range(9_500_000..=10_500_000))
                };
                engine.modify(account, o.id, price, lots, o.lots, at());
            }
            7 => {
                engine.cancel_all(account, at());
            }
            _ => {
                if sealed {
                    engine.outcome().expect("outcome");
                } else {
                    let s = at();
                    engine.seal(BatchId::new(s.get()), REF).expect("seal");
                }
                sealed = !sealed;
            }
        }
        check(&engine, &accounts);
    }
    (engine, accounts)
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
fn the_same_inputs_give_the_same_state() {
    let (a, accounts) = random_run(7, 3_000);
    let (b, _) = random_run(7, 3_000);
    for account in accounts {
        assert_eq!(a.funds(account), b.funds(account));
        assert_eq!(a.open_orders(account), b.open_orders(account));
        assert_eq!(a.rotation().get(account), b.rotation().get(account));
    }
}
