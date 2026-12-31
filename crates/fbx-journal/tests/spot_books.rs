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
        "max_price": 10000000,
        "max_value": "10000000000",
        "min_price": 1,
        "quote": "USDT",
        "rule_version": 2,
        "taker_fee": "4000",
        "tick": 10000
    });
    let line = record.to_string();
    assert_eq!(Record::parse_line(&line).unwrap().to_line().unwrap(), line);
    assert!(Record::parse_line(&line.replace("100000000000000", "100000000000001")).is_err());

    record["kind"] = "rotation".into();
    record["account"] = "00000000000000000000000000000001".into();
    record["body"] = serde_json::json!({"book": "ETH-USDT", "number": 6});
    let line = record.to_string();
    let parsed = Record::parse_line(&line).unwrap();
    assert_eq!(parsed.book_id().unwrap().to_string(), "ETH-USDT");
    assert_eq!(parsed.to_line().unwrap(), line);
}

#[test]
fn spot_upgrade_follows_the_exact_format_2_parent_without_a_settlement_house() {
    use fbx_journal::{Chain, Checkpoint, Generation, RecordFormat, Segment, Stop, walk};

    let fixture: Value = serde_json::from_str(include_str!("record_lines_format3.json")).unwrap();
    let old: Vec<_> = fixture["lines"].as_array().unwrap()[..2]
        .iter()
        .map(|row| Record::parse_line(row["line"].as_str().unwrap()).unwrap())
        .collect();
    let parent = Checkpoint::new(old[1].position, old[1].hash().unwrap());
    let old_chain = Chain::resume(parent, RecordFormat::Two, None);
    let time = old[1].time;
    let generation = Generation::new(77);
    let (new_chain, upgrade) = old_chain.upgrade_spot(generation, time).unwrap();
    assert_eq!(old_chain.head(), parent);
    assert_eq!(new_chain.format(), RecordFormat::Three);
    assert_eq!(upgrade.prev, parent.hash);
    assert_eq!(upgrade.position.generation(), generation);
    assert!(
        old_chain
            .upgrade_spot(parent.position.generation(), time)
            .is_err()
    );
    assert!(new_chain.upgrade_spot(Generation::new(78), time).is_err());

    let line = upgrade.to_line().unwrap();
    assert!(line.contains(r#""purpose":"spot_markets""#));
    assert!(!line.contains("settlement_house"));
    assert_eq!(Record::parse_line(&line).unwrap(), upgrade);
    assert!(Record::parse_line(&line.replace("spot_markets", "options")).is_err());

    let before = Segment::cut(&old).unwrap();
    let after = Segment::cut(std::slice::from_ref(&upgrade)).unwrap();
    let segments = [before, after].map(|s| (s.key(), s.bytes().to_vec()));
    let walked = walk(
        &segments.into(),
        Checkpoint::before_launch(parent.position.generation()),
        None,
    );
    assert_eq!(walked.stop, Stop::End);
    assert_eq!(walked.records, [old, vec![upgrade]].concat());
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
