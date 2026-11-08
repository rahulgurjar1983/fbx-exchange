#![doc = "The sealed-state commitment `C` against the published vectors (spec 1 rule 11)."]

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
    book: String,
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

fn state<'a>(s: &'a State, rotation: &'a Rotation, orders: &'a [SealedOrder]) -> SealedState<'a> {
    SealedState {
        book: &s.book,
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

type OrderChange = (&'static str, fn(&mut SealedOrder));

fn base_vector() -> Vector {
    vectors()
        .into_iter()
        .find(|v| v.state.orders.len() >= 2 && v.state.reference.is_some())
        .expect("a vector with two orders and a reference")
}

fn flip_side(o: &mut SealedOrder) {
    o.order.side = if o.order.side == Side::Buy {
        Side::Sell
    } else {
        Side::Buy
    };
}

fn flip_batch_generation(o: &mut SealedOrder) {
    o.batch = Position::new(
        Generation::new(o.batch.generation().get() ^ (1 << 127)),
        o.batch.seq(),
    );
}

fn move_to_another_holder(orders: &[SealedOrder]) -> Vec<SealedOrder> {
    let mut moved = orders.to_vec();
    let i = (0..moved.len())
        .find(|&i| {
            moved
                .iter()
                .filter(|o| o.order.account == moved[i].order.account)
                .count()
                > 1
        })
        .expect("an account with two orders");
    let other = moved
        .iter()
        .map(|o| o.order.account)
        .find(|a| *a != moved[i].order.account)
        .expect("a second holder");
    moved[i].order.account = other;
    moved
}

fn shift_batch_seq(o: &mut SealedOrder) {
    let seq = o.batch.seq() + 1;
    o.batch = Position::new(o.batch.generation(), seq);
    o.order.batch = BatchId::new(seq);
}

#[test]
fn every_vector_names_the_book_and_changing_it_changes_c() {
    for v in &vectors() {
        assert_eq!(v.state.book, "BTC-USDT", "{}", v.name);
        let rot = rotation(&v.state);
        let orders: Vec<SealedOrder> = v.state.orders.iter().map(sealed).collect();
        let base = state(&v.state, &rot, &orders);
        let c = base.commitment().expect("hashes");
        for other in ["ETH-USDT", "BTC-USDC", "BTC-USDT-2"] {
            let changed = SealedState {
                book: other,
                ..base
            };
            assert_ne!(
                changed.commitment().expect("hashes"),
                c,
                "{}: {other}",
                v.name
            );
        }
    }
}

#[test]
fn the_book_id_follows_the_tag_as_forty_bytes_padded_with_zeros() {
    let v = vectors().into_iter().next().expect("a vector");
    let rot = rotation(&v.state);
    let orders: Vec<SealedOrder> = v.state.orders.iter().map(sealed).collect();
    let encoded = state(&v.state, &rot, &orders).encode().expect("encodes");
    assert_eq!(&encoded[..11], b"fbx-seal-v3");
    let mut book = [0_u8; 40];
    book[..8].copy_from_slice(b"BTC-USDT");
    assert_eq!(&encoded[11..51], &book);
}

#[test]
fn a_book_id_outside_the_grammar_is_refused() {
    let v = vectors().into_iter().next().expect("a vector");
    let rot = rotation(&v.state);
    let orders: Vec<SealedOrder> = v.state.orders.iter().map(sealed).collect();
    let forty = "B".repeat(40);
    let forty_one = "B".repeat(41);
    for (book, fits) in [
        ("BTC-USDT", true),
        ("A1-B2-C3", true),
        ("0", true),
        (forty.as_str(), true),
        (forty_one.as_str(), false),
        ("", false),
        ("-", false),
        ("BTC-USDT\0", false),
        ("\0BTC-USDT", false),
        ("btc-usdt", false),
        ("BTC--USDT", false),
        ("-BTC-USDT", false),
        ("BTC-USDT-", false),
        ("BTC_USDT", false),
        ("BTC USDT", false),
        ("BTC\u{2013}USDT", false),
    ] {
        let st = SealedState {
            book,
            ..state(&v.state, &rot, &orders)
        };
        match st.commitment() {
            Ok(_) => assert!(fits, "{book:?} is outside the grammar"),
            Err(e) => assert!(!fits && e.is_bad_book(), "{book:?}: {e}"),
        }
    }
}

#[test]
fn moving_an_order_between_existing_holders_changes_c() {
    let v = base_vector();
    let rot = rotation(&v.state);
    let orders: Vec<SealedOrder> = v.state.orders.iter().map(sealed).collect();
    let moved = move_to_another_holder(&orders);
    let holders = |os: &[SealedOrder]| {
        os.iter()
            .map(|o| o.order.account)
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(
        holders(&orders),
        holders(&moved),
        "the holder set is unchanged"
    );
    assert_ne!(
        state(&v.state, &rot, &orders).commitment().expect("hashes"),
        state(&v.state, &rot, &moved).commitment().expect("hashes"),
    );
}

#[test]
fn every_order_field_changes_c() {
    let v = base_vector();
    let rot = rotation(&v.state);
    let orders: Vec<SealedOrder> = v.state.orders.iter().map(sealed).collect();
    let base = state(&v.state, &rot, &orders).commitment().expect("hashes");
    let changes: [OrderChange; 6] = [
        ("id upper half", |o| {
            o.order.id = OrderId::new(o.order.id.get() ^ (1 << 100));
        }),
        ("side", flip_side),
        ("price", |o| {
            o.order.price = Price::new(o.order.price.ticks() + 1);
        }),
        ("lots", |o| {
            o.order.lots = Lots::new(o.order.lots.get() + 1);
        }),
        ("batch generation", flip_batch_generation),
        ("batch sequence", shift_batch_seq),
    ];
    for (name, change) in changes {
        let mut edited = orders.clone();
        change(&mut edited[0]);
        let c = state(&v.state, &rot, &edited).commitment().expect("hashes");
        assert_ne!(c, base, "changing the order's {name} changes C");
    }
}

fn swap_first_two_seqs(orders: &[SealedOrder]) -> Vec<SealedOrder> {
    let mut swapped = orders.to_vec();
    let first = swapped[0].order.seq;
    swapped[0].order.seq = swapped[1].order.seq;
    swapped[1].order.seq = first;
    swapped
}

#[test]
fn every_state_field_changes_c() {
    let v = base_vector();
    let rot = rotation(&v.state);
    let orders: Vec<SealedOrder> = v.state.orders.iter().map(sealed).collect();
    let s = state(&v.state, &rot, &orders);
    let base = s.commitment().expect("hashes");

    let holder = orders[0].order.account;
    let number = rot.get(holder).expect("a holder's number");
    let mut other_rot = rot.clone();
    other_rot.open(holder, BatchId::new(number.get() + 1));
    let seq_swapped = swap_first_two_seqs(&orders);

    let changes = [
        (
            "batch seq",
            SealedState {
                batch: Position::new(s.batch.generation(), s.batch.seq() + 1),
                ..s
            },
        ),
        (
            "batch generation",
            SealedState {
                batch: Position::new(
                    Generation::new(s.batch.generation().get() ^ 1),
                    s.batch.seq(),
                ),
                ..s
            },
        ),
        (
            "scheduled time",
            SealedState {
                scheduled: UtcMicros::new(s.scheduled.get() + 1),
                ..s
            },
        ),
        (
            "rule version",
            SealedState {
                rule_version: s.rule_version + 1,
                ..s
            },
        ),
        (
            "reference absent",
            SealedState {
                reference: None,
                ..s
            },
        ),
        (
            "reference price",
            SealedState {
                reference: s.reference.map(|p| Price::new(p.ticks() + 1)),
                ..s
            },
        ),
        (
            "rotation number",
            SealedState {
                rotation: &other_rot,
                ..s
            },
        ),
        (
            "order dropped",
            SealedState {
                orders: &orders[1..],
                ..s
            },
        ),
        (
            "sequence order",
            SealedState {
                orders: &seq_swapped,
                ..s
            },
        ),
    ];
    for (name, changed) in changes {
        assert_ne!(
            changed.commitment().expect("hashes"),
            base,
            "changing the {name} changes C"
        );
    }
}

#[test]
fn the_vectors_pin_sequence_order_and_full_width_ids() {
    let vectors = vectors();
    assert!(vectors.iter().any(|v| {
        let mut by_seq = v.state.orders.clone();
        by_seq.sort_by_key(|o| o.seq);
        let mut by_id = v.state.orders.clone();
        by_id.sort_by_key(|o| o.id);
        by_seq.iter().map(|o| o.id).ne(by_id.iter().map(|o| o.id))
    }));
    assert!(vectors.iter().any(|v| {
        v.state
            .orders
            .iter()
            .any(|o| o.id >> 64 != 0 && o.account >> 64 != 0)
    }));
}
