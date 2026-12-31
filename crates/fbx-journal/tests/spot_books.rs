#![doc = "Canonical format-3 spot book records and the rail-free upgrade."]

use fbx_journal::{BookId, Record};
use serde_json::Value;

fn order_line(book: &str, format: u64) -> String {
    format!(
        r#"{{"account":"00000000000000000000000000000001","body":{{"book":"{book}","client_id":7,"lots":1,"price":200000,"reference":200000,"side":"buy","tif":"gtc"}},"fmt":{format},"gen":"00000000000000000000000000000002","kind":"order_accepted","prev":"0000000000000000000000000000000000000000000000000000000000000000","seq":7,"time":"2026-12-31T00:00:00.000000Z"}}"#
    )
}

#[test]
fn a_format_3_eth_order_round_trips_with_its_typed_book() {
    let line = order_line("ETH-USDT", 3);
    let record = Record::parse_line(&line).expect("format-3 ETH order");
    assert_eq!(record.to_line().unwrap(), line);
    let eth: BookId = "ETH-USDT".parse().unwrap();
    assert_eq!(record.book_id(), Some(eth));
    let btc = Record::parse_line(&order_line("BTC-USDT", 3)).unwrap();
    assert_eq!(btc.book_id(), Some(BookId::Spot));
    assert_ne!(record.hash().unwrap(), btc.hash().unwrap());
}

#[test]
fn eth_cannot_be_smuggled_into_an_older_format_or_a_venue_record() {
    Record::parse_line(&order_line("ETH-USDT", 3)).unwrap();
    for line in [
        order_line("ETH-USDT", 1),
        order_line("ETH-USDT", 2),
        order_line("eth-usdt", 3),
        order_line("DOGE-USDT", 3),
        order_line("ETH-USDT", 3).replace("order_accepted", "account_opened"),
        order_line("ETH-USDT", 3).replace(r#""book":"ETH-USDT","#, ""),
        order_line("ETH-USDT", 3).replace(r#""lots":1"#, r#""lots":20001"#),
        order_line("ETH-USDT", 3).replace(
            r#""account":"00000000000000000000000000000001""#,
            r#""account":null"#,
        ),
    ] {
        Record::parse_line(&line).expect_err(&line);
    }
}

#[test]
fn eth_listing_and_rotation_have_explicit_scope() {
    let mut record: Value = serde_json::from_str(&order_line("ETH-USDT", 3)).unwrap();
    record["kind"] = "book_listed".into();
    record["account"] = Value::Null;
    record["body"] = serde_json::json!({
        "base": "ETH",
        "book": "ETH-USDT",
        "collar_bps": 1000,
        "lot": "100000000000000",
        "max_lots": 20000,
        "max_open_per_account": 20,
        "max_price": 10_000_000,
        "max_value": "10000000000",
        "min_price": 1,
        "quote": "USDT",
        "rule_version": 2,
        "taker_fee": "4000",
        "tick": 10000
    });
    let line = record.to_string();
    assert_eq!(Record::parse_line(&line).unwrap().to_line().unwrap(), line);
    Record::parse_line(&line.replace("100000000000000", "100000000000001")).unwrap_err();

    record["kind"] = "rotation".into();
    record["account"] = "00000000000000000000000000000001".into();
    record["body"] = serde_json::json!({"book": "ETH-USDT", "number": 6});
    let line = record.to_string();
    let parsed = Record::parse_line(&line).unwrap();
    assert_eq!(parsed.book_id().unwrap().to_string(), "ETH-USDT");
    assert_eq!(parsed.to_line().unwrap(), line);
}

#[test]
fn eth_is_listed_inside_the_one_format_3_generation_the_options_upgrade_starts() {
    use fbx_journal::{Body, Checkpoint, Segment, Stop, walk};

    let shape: Value =
        serde_json::from_str(include_str!("record_lines_format3_shape.json")).unwrap();
    let records: Vec<Record> = shape["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| Record::parse_line(row["line"].as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(records.len(), 4);
    assert!(matches!(records[2].body, Body::OptionsUpgrade { .. }));
    assert_eq!(records[3].book_id().unwrap().to_string(), "ETH-USDT");
    assert_eq!(
        records[2].position.generation(),
        records[3].position.generation()
    );

    let before = Segment::cut(&records[..2]).unwrap();
    let after = Segment::cut(&records[2..]).unwrap();
    let segments = [before, after].map(|s| (s.key(), s.bytes().to_vec()));
    let walked = walk(
        &segments.into(),
        Checkpoint::before_launch(records[0].position.generation()),
        None,
    );
    assert_eq!(walked.stop, Stop::End);
    assert_eq!(walked.records, records);
}

#[test]
fn one_format_3_faucet_claim_names_the_exact_three_asset_grants() {
    let mut record: Value = serde_json::from_str(&order_line("ETH-USDT", 3)).unwrap();
    record["kind"] = "faucet_credit".into();
    record["body"] = serde_json::json!({
        "credits": [
            {"amount": "10000000", "asset": "BTC"},
            {"amount": "1000000000000000000", "asset": "ETH"},
            {"amount": "10000000000", "asset": "USDT"}
        ],
        "day": 20_818
    });
    let line = record.to_string();
    let parsed = Record::parse_line(&line).expect("format-3 paper faucet");
    assert!(parsed.book_id().is_none());
    assert_eq!(parsed.to_line().unwrap(), line);
    for bad in [
        line.replace(r#""fmt":3"#, r#""fmt":2"#),
        line.replace("1000000000000000000", "1000000000000000001"),
        line.replace(r#""asset":"ETH""#, r#""asset":"TRX""#),
    ] {
        Record::parse_line(&bad).expect_err(&bad);
    }
}

#[test]
fn eth_outcomes_name_the_inclusive_end_of_the_auction_transaction() {
    let mut outcome: Value = serde_json::from_str(&order_line("ETH-USDT", 3)).unwrap();
    outcome["kind"] = "outcome".into();
    outcome["account"] = Value::Null;
    outcome["body"] = serde_json::json!({
        "batch_gen": "00000000000000000000000000000002",
        "batch_seq": 6,
        "book": "ETH-USDT",
        "clock_error_ns": 0,
        "curves": [],
        "last_seq": 8,
        "price": null,
        "reason": null,
        "result": "no_trade",
        "volume": null,
    });
    let line = outcome.to_string();
    let parsed = Record::parse_line(&line).expect("ETH outcome with transaction end");
    assert_eq!(parsed.to_line().unwrap(), line);
    for bad in [
        line.replace(r#""last_seq":8,"#, ""),
        line.replace(r#""last_seq":8"#, r#""last_seq":6"#),
        line.replace("ETH-USDT", "BTC-USDT"),
        order_line("ETH-USDT", 3).replace(r#""lots":1"#, r#""last_seq":8,"lots":1"#),
    ] {
        Record::parse_line(&bad).expect_err(&bad);
    }
}
