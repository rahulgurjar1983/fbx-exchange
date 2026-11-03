use std::collections::BTreeMap;

use fbx_core::{AccountId, BatchId, Lots, Order, OrderId, Outcome, Price, Rotation, Seq, Side};
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;

use crate::common::{check_invariants, run};

const BOOKS: usize = 20_000;

fn random_book(rng: &mut ChaCha8Rng) -> Vec<Order> {
    let n = rng.random_range(2_u64..=8);
    (0..n)
        .map(|i| Order {
            id: OrderId::new(u128::from(i)),
            account: AccountId::new(rng.random_range(0_u128..4)),
            side: if rng.random_bool(0.5) {
                Side::Buy
            } else {
                Side::Sell
            },
            price: Price::new(rng.random_range(97..=103)),
            lots: Lots::new(rng.random_range(1..=6)),
            batch: BatchId::new(rng.random_range(1..=2)),
            seq: Seq::new(i),
        })
        .collect()
}

fn random_rotation(rng: &mut ChaCha8Rng) -> Rotation {
    let mut rotation = Rotation::new();
    for a in 0_u128..4 {
        rotation.open(AccountId::new(a), BatchId::new(rng.random_range(0..10)));
    }
    rotation
}

fn per_account(orders: &[Order], outcome: &Outcome) -> BTreeMap<AccountId, u64> {
    let mut totals = BTreeMap::new();
    if let Outcome::Clear(c) = outcome {
        for o in orders {
            *totals.entry(o.account).or_insert(0) += c.fill(o.id).get();
        }
    }
    totals
}

fn price_and_volume(outcome: &Outcome) -> Option<(Price, Lots)> {
    match outcome {
        Outcome::Clear(c) => Some((c.price, c.volume)),
        _ => None,
    }
}

#[test]
fn random_books_keep_limits_volume_and_priority() {
    let mut rng = ChaCha8Rng::seed_from_u64(17);
    let mut clears = 0_usize;
    for _ in 0..BOOKS {
        let book = random_book(&mut rng);
        let rotation = random_rotation(&mut rng);
        let outcome = run(&book, 2, 100, &rotation);
        clears += usize::from(matches!(outcome, Outcome::Clear(_)));
        check_invariants(&book, &outcome);
    }
    assert!(
        clears * 2 > BOOKS,
        "most random books clear: {clears} of {BOOKS}"
    );
}

fn resting_gain(outcome: &Outcome) -> u128 {
    match outcome {
        Outcome::Clear(c) => c.resting_improvement,
        _ => 0,
    }
}

#[test]
fn an_unfilled_resting_order_cannot_move_a_price_set_by_resting_improvement() {
    let mut rng = ChaCha8Rng::seed_from_u64(11);
    let mut checked = 0_usize;
    for _ in 0..40_000 {
        let book = random_book(&mut rng);
        let resting = |side| {
            book.iter()
                .filter(move |o: &&Order| o.batch == BatchId::new(1) && o.side == side)
                .map(|o| o.price)
        };
        if let (Some(buy), Some(sell)) = (resting(Side::Buy).max(), resting(Side::Sell).min())
            && buy >= sell
        {
            continue;
        }
        let rotation = opened_at_rotation(&book);
        let outcome = run(&book, 2, 100, &rotation);
        let Outcome::Clear(c) = &outcome else {
            continue;
        };
        for o in book
            .iter()
            .filter(|o| o.batch == BatchId::new(1) && c.fill(o.id).get() == 0)
        {
            let rest: Vec<Order> = book.iter().filter(|x| x.id != o.id).copied().collect();
            let without = run(&rest, 2, 100, &rotation);
            checked += 1;
            if price_and_volume(&without).map(|(p, _)| p) != Some(c.price) {
                assert!(
                    resting_gain(&outcome) == 0 && resting_gain(&without) == 0,
                    "removing unfilled resting order {o:?} moved a price set by resting improvement"
                );
            }
        }
    }
    assert!(
        checked > 10_000,
        "enough unfilled resting orders checked: {checked}"
    );
}

fn opened_at_rotation(book: &[Order]) -> Rotation {
    let mut rotation = Rotation::new();
    for o in book {
        rotation.open(o.account, BatchId::new(0));
    }
    rotation
}

#[test]
fn listing_order_in_memory_never_changes_the_outcome() {
    let mut rng = ChaCha8Rng::seed_from_u64(19);
    for _ in 0..BOOKS {
        let mut book = random_book(&mut rng);
        let rotation = random_rotation(&mut rng);
        let first = run(&book, 2, 100, &rotation);
        book.shuffle(&mut rng);
        assert_eq!(run(&book, 2, 100, &rotation), first);
    }
}

#[test]
fn arrival_order_within_a_batch_gives_no_account_more() {
    let mut rng = ChaCha8Rng::seed_from_u64(29);
    for _ in 0..BOOKS {
        let book = random_book(&mut rng);
        let rotation = random_rotation(&mut rng);
        let first = run(&book, 2, 100, &rotation);
        let mut seqs: Vec<Seq> = book.iter().map(|o| o.seq).collect();
        seqs.shuffle(&mut rng);
        let reordered: Vec<Order> = book
            .iter()
            .zip(seqs)
            .map(|(o, seq)| Order { seq, ..*o })
            .collect();
        let again = run(&reordered, 2, 100, &rotation);
        assert_eq!(price_and_volume(&again), price_and_volume(&first));
        assert_eq!(per_account(&reordered, &again), per_account(&book, &first));
    }
}

#[test]
fn the_rotation_state_never_changes_the_price() {
    let mut rng = ChaCha8Rng::seed_from_u64(17);
    let mut tried = 0_usize;
    for _ in 0..BOOKS {
        let book = random_book(&mut rng);
        let first = price_and_volume(&run(&book, 2, 100, &random_rotation(&mut rng)));
        for _ in 0..6 {
            assert_eq!(
                price_and_volume(&run(&book, 2, 100, &random_rotation(&mut rng))),
                first
            );
            tried += 1;
        }
    }
    assert_eq!(tried, BOOKS * 6);
}
