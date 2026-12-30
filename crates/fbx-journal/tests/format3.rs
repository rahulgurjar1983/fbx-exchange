#![doc = "The canonical lines, chain and seal commitments of record format 3."]

use fbx_core::{AccountId, BatchId, Lots, Order, OrderId, Price, Rotation, Seq, Side};
use fbx_journal::{
    Asset, Checkpoint, MAX_JSON_INT, Position, Record, SealedOrder, SealedState, Segment, Stop,
    UtcMicros, hard_maximum, walk,
};
use serde_json::Value;

const VECTORS: &str = include_str!("record_lines_format3.json");

fn vectors() -> Value {
    serde_json::from_str(VECTORS).expect("format-3 vectors")
}

#[test]
fn format_3_lines_round_trip_through_the_active_chain() {
    let fixture = vectors();
    let rows = fixture["lines"].as_array().expect("fixture rows");
    let records: Vec<_> = rows
        .iter()
        .map(|row| {
            let line = row["line"].as_str().expect("line");
            let record = Record::parse_line(line).unwrap_or_else(|error| panic!("{line}: {error}"));
            assert_eq!(record.to_line().expect("encoded line"), line);
            assert_eq!(record.hash().expect("record hash").to_string(), row["hash"]);
            record
        })
        .collect();
    let first = Segment::cut(&records[..2]).expect("format-2 segment");
    let second = Segment::cut(&records[2..]).expect("format-3 segment");
    let segments = [first, second].map(|segment| (segment.key(), segment.bytes().to_vec()));
    let start = Checkpoint::before_launch(records[0].position.generation());
    let walked = walk(&segments.into(), start, None);
    assert_eq!(walked.stop, Stop::End);
    assert_eq!(walked.records, records);
    assert_eq!(walked.snapshot, Some(6));
}

#[test]
fn format_3_fixes_at_the_domain_boundary_and_keeps_wide_balances() {
    let fixture = vectors();
    let rows = fixture["wide_amounts"]
        .as_array()
        .expect("wide amount rows");
    for row in rows {
        let line = row["line"].as_str().expect("line");
        let record = Record::parse_line(line).unwrap_or_else(|error| panic!("{line}: {error}"));
        assert_eq!(record.to_line().expect("encoded line"), line);
        assert_eq!(record.hash().expect("record hash").to_string(), row["hash"]);
    }

    let body = |at: usize| -> Value {
        let line: Value =
            serde_json::from_str(rows[at]["line"].as_str().expect("line")).expect("JSON line");
        line["body"].clone()
    };
    let fixing = 100_000_000_000_000_u128;
    let payout = 10 * (fixing - 10_000_000);
    assert_eq!(body(0)["price_cents"], fixing.to_string());
    assert_eq!(body(1)["payout_micros"], payout.to_string());
    assert_eq!(body(2)["payout_micros"], payout.to_string());
    assert_eq!(body(3)["payout_micros"], payout.to_string());
    let balance = body(5);
    let available = balance["available"].as_str().expect("balance units");
    assert_eq!(available, "9007199291726000");
    assert!(available.parse::<u64>().expect("wide balance") > MAX_JSON_INT);
}

#[test]
fn option_amounts_require_canonical_unsigned_decimal_strings() {
    let fixture = vectors();
    Record::parse_line(fixture["wide_amounts"][0]["line"].as_str().expect("fixing"))
        .expect("the fixing can anchor the wide amounts");
    let line = fixture["wide_amounts"][5]["line"]
        .as_str()
        .expect("balance");
    let original = r#""9007199291726000""#;
    let wide = line.replacen(original, &format!("\"{}\"", 1_u128 << 96), 1);
    let record = Record::parse_line(&wide).expect("a balance above u64");
    assert_eq!(record.to_line().expect("encode wide balance"), wide);
    for bad in [
        "0",
        "null",
        r#""""#,
        r#""01""#,
        r#""-0""#,
        r#""+1""#,
        r#""1.0""#,
        r#""1e2""#,
        r#""1 ""#,
        r#""340282366920938463463374607431768211456""#,
    ] {
        Record::parse_line(&line.replacen(original, bad, 1)).expect_err(bad);
    }
}

#[test]
fn format_3_accepts_s1_vectors_and_rejects_ambiguous_records() {
    let fixture = vectors();
    for key in ["accepted", "fixings"] {
        for row in fixture[key].as_array().expect("accepted vectors") {
            let line = row["line"].as_str().expect("line");
            let record = Record::parse_line(line).unwrap_or_else(|error| panic!("{line}: {error}"));
            assert_eq!(record.to_line().expect("encoded"), line);
            assert_eq!(record.hash().expect("record hash").to_string(), row["hash"]);
        }
    }
    for row in fixture["refused"].as_array().expect("refused vectors") {
        let line = row["line"].as_str().expect("line");
        let case = row["case"].as_str().expect("case");
        Record::parse_line(line).expect_err(case);
    }
}

#[test]
fn checked_amounts_cover_series_and_exchange_bounds() {
    let fixture = vectors();
    let fixing_line = fixture["wide_amounts"][0]["line"].as_str().expect("fixing");
    let record = Record::parse_line(fixing_line).expect("the domain boundary");
    let fbx_journal::Body::Option(event) = record.body else {
        panic!("option fixing");
    };
    let fbx_journal::OptionEvent::Fixing {
        price_cents: fixing,
        ..
    } = *event
    else {
        panic!("fixing kind");
    };
    let strike = 100_000;
    let account_lots = 8_u128;
    let participants = 32_u128;
    let short_lots = 32_u128;
    let btc_supply = hard_maximum(Asset::Btc);
    let usdt_supply = hard_maximum(Asset::Usdt);
    let payout = fixing.checked_sub(strike).unwrap().checked_mul(10).unwrap();
    assert_eq!(payout, 999_999_999_000_000);
    let numerator = payout.checked_mul(10_000).unwrap();
    let total_sats = numerator.div_ceil(fixing);
    assert!(total_sats <= 100_000);
    for cash in [0, 1, payout / 2, payout] {
        let house_sats = if cash == payout {
            total_sats
        } else {
            cash.checked_mul(10_000).unwrap() / fixing
        };
        let in_kind = total_sats.checked_sub(house_sats).unwrap();
        assert_eq!(house_sats.checked_add(in_kind), Some(total_sats));
    }
    let bounded_lots = account_lots.checked_mul(participants).unwrap();
    for lots in [account_lots, short_lots, bounded_lots] {
        let payouts = payout.checked_mul(lots).unwrap();
        let numerators = numerator.checked_mul(lots).unwrap();
        let fees = lots.checked_mul(4_000).unwrap();
        let premiums = lots.checked_mul(100_000_000_000 * 10_000).unwrap();
        let cover = lots.checked_mul(100_000).unwrap();
        let float = fixing.checked_mul(30).unwrap().checked_mul(lots).unwrap();
        for bound in [
            btc_supply.checked_add(cover).unwrap(),
            usdt_supply.checked_add(payouts).unwrap(),
            usdt_supply
                .checked_add(premiums)
                .unwrap()
                .checked_add(fees)
                .unwrap(),
            float,
            numerators,
        ] {
            assert!(bound <= u128::MAX / 1_000_000);
        }
    }
}

#[test]
fn option_scope_and_expiry_are_checked_before_encoding() {
    let fixture = vectors();
    let line = fixture["lines"][4]["line"].as_str().expect("listing");
    Record::parse_line(line).expect("the listing");
    for (before, after) in [
        ("btc-20270108-0800-100000-c", "BTC-USDT"),
        ("btc-20270108-0800-100000-c", "btc-20270230-0800-100000-c"),
        ("btc-20270108-0800-100000-c", "btc-20270108-0800-0100000-c"),
        ("2027-01-08T08:00:00.000000Z", "2027-01-08T08:00Z"),
        ("2027-01-08T08:00:00.000000Z", "2027-01-09T08:00:00.000000Z"),
        (r#""fmt":3"#, r#""fmt":2"#),
    ] {
        let bad = line.replace(before, after);
        assert_ne!(bad, line);
        Record::parse_line(&bad).expect_err(after);
    }
}

#[test]
fn the_option_book_is_part_of_the_seal_preimage() {
    let fixture = vectors();
    let preimage = fixture["seal_preimage"].as_str().expect("preimage");
    let upgrade = fixture["lines"][2]["line"].as_str().expect("upgrade");
    let generation = Record::parse_line(upgrade)
        .expect("upgrade")
        .position
        .generation();
    let rotation: Rotation = [(1, 1), (2, 2)]
        .map(|(account, number)| (AccountId::new(account), BatchId::new(number)))
        .into_iter()
        .collect();
    let cohort = Position::new(generation, 5);
    let orders = [(7, 1, Side::Sell), (10, 2, Side::Buy)].map(|(seq, account, side)| SealedOrder {
        batch: cohort,
        order: Order {
            id: OrderId::new(u128::from(seq)),
            account: AccountId::new(account),
            side,
            price: Price::new(21),
            lots: Lots::new(1),
            batch: BatchId::new(cohort.seq()),
            seq: Seq::new(seq),
        },
    });
    let state = SealedState {
        book: "btc-20270108-0800-100000-c",
        batch: Position::new(generation, 12),
        scheduled: UtcMicros::parse("2027-01-08T07:29:50.000000Z").expect("scheduled"),
        rule_version: 1,
        reference: Some(Price::new(21)),
        rotation: &rotation,
        orders: &orders,
    };
    let bytes = (0..preimage.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&preimage[at..at + 2], 16).expect("hex"))
        .collect::<Vec<_>>();
    assert_eq!(state.encode().expect("a typed option book"), bytes);
    let row: Value = serde_json::from_str(fixture["lines"][11]["line"].as_str().expect("seal"))
        .expect("the sealed record");
    assert_eq!(
        state.commitment().expect("commitment").to_string(),
        row["body"]["commitment"]
    );
}
