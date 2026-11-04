//! The sealed-state commitment `C` against the published vectors (spec 1 rule 11).

use fbx_core::{AccountId, BatchId, Lots, Order, OrderId, Price, Rotation, Seq, Side};
use fbx_journal::{CommitError, Generation, Position, SealedOrder, SealedState, UtcMicros};
use serde::Deserialize;

#[derive(Deserialize)]
struct Vector {
    name: String,
    state: State,
    encoding: String,
    commitment: String,
}

#[derive(Deserialize)]
struct State {
    batch: Pos,
    scheduled_us: u64,
    rule_version: u32,
    reference: Option<u64>,
    rotation: std::collections::BTreeMap<String, u64>,
    orders: Vec<VOrder>,
}

#[derive(Deserialize, Clone, Copy)]
struct Pos {
    #[serde(deserialize_with = "hex128")]
    generation: u128,
    seq: u64,
}

#[derive(Deserialize, Clone)]
struct VOrder {
    #[serde(deserialize_with = "hex128")]
    id: u128,
    #[serde(deserialize_with = "hex128")]
    account: u128,
    side: String,
    price: u64,
    lots: u64,
    batch: Pos,
    seq: u64,
}

fn hex128<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u128, D::Error> {
    let s = String::deserialize(d)?;
    u128::from_str_radix(&s, 16).map_err(serde::de::Error::custom)
}

fn vectors() -> Vec<Vector> {
    serde_json::from_str(include_str!("seal_commitment.json")).expect("the vectors parse")
}

fn position(p: Pos) -> Position {
    Position::new(Generation::new(p.generation), p.seq)
}

fn sealed(o: &VOrder) -> SealedOrder {
    SealedOrder {
        order: Order {
            id: OrderId::new(o.id),
            account: AccountId::new(o.account),
            side: if o.side == "buy" {
                Side::Buy
            } else {
                Side::Sell
            },
            price: Price::new(o.price),
            lots: Lots::new(o.lots),
            batch: BatchId::new(o.batch.seq),
            seq: Seq::new(o.seq),
        },
        batch: position(o.batch),
    }
}

fn rotation(s: &State) -> Rotation {
    let mut r = Rotation::new();
    for (account, number) in &s.rotation {
        r.open(
            AccountId::new(u128::from_str_radix(account, 16).expect("hex account")),
            BatchId::new(*number),
        );
    }
    r
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        write!(s, "{b:02x}").expect("writing to a String cannot fail");
        s
    })
}

fn state<'a>(s: &State, rotation: &'a Rotation, orders: &'a [SealedOrder]) -> SealedState<'a> {
    SealedState {
        batch: position(s.batch),
        scheduled: UtcMicros::new(s.scheduled_us),
        rule_version: s.rule_version,
        reference: s.reference.map(Price::new),
        rotation,
        orders,
    }
}

#[test]
fn every_vector_encodes_and_hashes_as_published() {
    let vectors = vectors();
    assert!(vectors.len() >= 4, "the published vectors are all there");
    for v in &vectors {
        let rot = rotation(&v.state);
        let orders: Vec<SealedOrder> = v.state.orders.iter().map(sealed).collect();
        let st = state(&v.state, &rot, &orders);
        assert_eq!(
            hex(&st.encode().expect("encodes")),
            v.encoding,
            "{}: encoding",
            v.name
        );
        assert_eq!(
            st.commitment().expect("hashes").to_string(),
            v.commitment,
            "{}: C",
            v.name
        );
    }
}

#[test]
fn listing_order_in_memory_does_not_change_c() {
    for v in &vectors() {
        let rot = rotation(&v.state);
        let mut orders: Vec<SealedOrder> = v.state.orders.iter().map(sealed).collect();
        let forward = state(&v.state, &rot, &orders).commitment().expect("hashes");
        orders.reverse();
        let backward = state(&v.state, &rot, &orders).commitment().expect("hashes");
        assert_eq!(forward, backward, "{}", v.name);
    }
}

#[test]
fn an_account_with_an_open_order_needs_a_rotation_number() {
    let v = vectors()
        .into_iter()
        .find(|v| !v.state.orders.is_empty())
        .expect("a vector with orders");
    let orders: Vec<SealedOrder> = v.state.orders.iter().map(sealed).collect();
    let empty = Rotation::new();
    let err = state(&v.state, &empty, &orders)
        .commitment()
        .expect_err("no rotation number");
    assert_eq!(err, CommitError::missing_rotation(orders[0].order.account));
}

#[test]
fn an_order_batch_must_match_its_position() {
    let v = vectors()
        .into_iter()
        .find(|v| !v.state.orders.is_empty())
        .expect("a vector with orders");
    let rot = rotation(&v.state);
    let mut orders: Vec<SealedOrder> = v.state.orders.iter().map(sealed).collect();
    let wrong = BatchId::new(orders[0].batch.seq().wrapping_add(1));
    orders[0].order.batch = wrong;
    let err = state(&v.state, &rot, &orders)
        .commitment()
        .expect_err("batch mismatch");
    assert_eq!(err, CommitError::batch_mismatch(orders[0].order.id));
}

#[test]
fn one_vector_spans_two_generations() {
    assert!(vectors().iter().any(|v| {
        v.state
            .orders
            .iter()
            .any(|o| o.batch.generation != v.state.batch.generation)
    }));
}
