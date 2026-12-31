use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::Command;

use fbx_core::{
    AccountId, BatchId, Lots, Order, OrderId, Outcome, Price, PriceRule, Rotation, Seq, clear_under,
};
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
    generate_version(user, hash_seed, 2)
}

fn generate_version(user: &str, hash_seed: &str, version: u8) -> String {
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "vectors-{}-{user}-{hash_seed}-v{version}.json",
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
        .arg("--version")
        .arg(version.to_string())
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

fn load_version(user: &str, version: u8) -> Vec<Vector> {
    serde_json::from_str(&generate_version(user, HASH_SEEDS[0], version))
        .expect("the vectors parse")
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

fn orders_and_rotation(v: &Vector) -> (Vec<Order>, Rotation) {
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
    (orders, rotation)
}

#[test]
fn every_python_rule_version_3_vector_gives_the_same_outcome_in_rust() {
    let vectors = load_version("second-price", 3);
    let old = load_version("second-price-old", 2);
    assert_eq!(vectors.len(), 2500);
    let mut moved = 0_usize;
    for (n, (v, o)) in vectors.iter().zip(&old).enumerate() {
        let (orders, rotation) = orders_and_rotation(v);
        let outcome = clear_under(
            &batch(&orders, 2, v.reference, &rotation),
            PriceRule::SecondPrice,
        )
        .expect("clear succeeds");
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
                assert_eq!(
                    fills, o.fills,
                    "vector {n}: the same lots fill under version 2"
                );
                let won: BTreeSet<u128> = c.tie_winners.iter().map(|a| a.get()).collect();
                assert_eq!(won, v.winners.iter().copied().collect(), "vector {n}");
                moved += usize::from(Some(c.price.ticks()) != o.price);
            }
            (other, want) => panic!("vector {n}: got {other:?}, python says price {want:?}"),
        }
    }
    assert!(moved >= 100, "vectors exercise the second price: {moved}");
}

#[test]
fn rule_versions_1_and_2_price_every_python_vector_as_before_through_clear_under() {
    for (n, v) in load_version("through-clear-under", 2).iter().enumerate() {
        let (orders, rotation) = orders_and_rotation(v);
        let b = batch(&orders, 2, v.reference, &rotation);
        assert_eq!(
            clear_under(&b, PriceRule::AggressorLimit).expect("clear succeeds"),
            fbx_core::clear(&b).expect("clear succeeds"),
            "vector {n}"
        );
    }
}
