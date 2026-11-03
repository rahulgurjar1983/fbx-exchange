use std::collections::{BTreeMap, BTreeSet};

use fbx_core::{AccountId, BatchId, Lots, Order, OrderId, Outcome, Price, Rotation, Seq};
use serde::Deserialize;

use crate::common::{batch, side};

#[derive(Deserialize)]
struct Vector {
    orders: Vec<(String, u64, u64, u64, u128, u128, u64)>,
    reference: u64,
    rotation: BTreeMap<u128, u64>,
    price: Option<u64>,
    volume: u64,
    fills: BTreeMap<u128, u64>,
    winners: Vec<u128>,
}

fn load() -> Vec<Vector> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../check/vectors.json");
    let text = std::fs::read_to_string(path).expect("check/vectors.json is readable");
    serde_json::from_str(&text).expect("check/vectors.json parses")
}

#[test]
fn every_python_vector_gives_the_same_outcome_in_rust() {
    let vectors = load();
    assert_eq!(vectors.len(), 2500);
    let mut ties = 0_usize;
    for (n, v) in vectors.iter().enumerate() {
        let orders: Vec<Order> = v
            .orders
            .iter()
            .map(|(s, lots, price, b, id, account, seq)| Order {
                id: OrderId::new(*id),
                account: AccountId::new(*account),
                side: side(s),
                price: Price::new(*price),
                lots: Lots::new(*lots),
                batch: BatchId::new(*b),
                seq: Seq::new(*seq),
            })
            .collect();
        let mut rotation = Rotation::new();
        for (account, b) in &v.rotation {
            rotation.open(AccountId::new(*account), BatchId::new(*b));
        }
        let outcome =
            fbx_core::clear(&batch(&orders, 2, v.reference, &rotation)).expect("clear succeeds");
        match (&outcome, v.price) {
            (Outcome::NoTrade, None) => assert_eq!(v.volume, 0, "vector {n}"),
            (Outcome::Clear(c), Some(price)) => {
                assert_eq!(
                    (c.price.ticks(), c.volume.get()),
                    (price, v.volume),
                    "vector {n}"
                );
                let fills: BTreeMap<u128, u64> = c
                    .fills
                    .iter()
                    .map(|(id, lots)| (id.get(), lots.get()))
                    .filter(|&(_, l)| l > 0)
                    .collect();
                assert_eq!(fills, v.fills, "vector {n}");
                let won: BTreeSet<u128> = c.tie_winners.iter().map(|a| a.get()).collect();
                assert_eq!(won, v.winners.iter().copied().collect(), "vector {n}");
                ties += usize::from(!won.is_empty());
            }
            (other, want) => panic!("vector {n}: got {other:?}, python says price {want:?}"),
        }
    }
    assert!(ties >= 100, "vectors exercise ties: {ties}");
}
