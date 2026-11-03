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
    for _ in 0..BOOKS {
        let book = random_book(&mut rng);
        let rotation = random_rotation(&mut rng);
        check_invariants(&book, &run(&book, 2, 100, &rotation));
    }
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
