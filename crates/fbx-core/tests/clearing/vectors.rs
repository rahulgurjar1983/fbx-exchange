use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::Command;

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

const HASH_SEEDS: [&str; 3] = ["0", "1", "4242"];

fn generate(user: &str, hash_seed: &str) -> String {
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "vectors-{}-{user}-{hash_seed}.json",
        std::process::id()
    ));
    if out.exists() {
        std::fs::remove_file(&out).expect("an old vectors file can be removed");
    }
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../check/gen_vectors.py");
    let status = Command::new("python3")
        .arg(script)
        .arg("--out")
        .arg(&out)
        .env("PYTHONHASHSEED", hash_seed)
        .status()
        .expect("python3 runs");
    assert!(
        status.success(),
        "{script} --out {} failed: {status}",
        out.display()
    );
    let text = std::fs::read_to_string(&out).expect("the generator wrote its vectors");
    std::fs::remove_file(&out).expect("the vectors file can be removed after reading");
    text
}

fn load() -> Vec<Vector> {
    serde_json::from_str(&generate("rust", HASH_SEEDS[0])).expect("the vectors parse")
}

#[test]
fn the_python_vectors_do_not_depend_on_the_process() {
    let first = generate("process", HASH_SEEDS[0]);
    for hash_seed in &HASH_SEEDS[1..] {
        assert!(
            generate("process", hash_seed) == first,
            "PYTHONHASHSEED={hash_seed} changed the vectors"
        );
    }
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
