//! The board measures execution against the sealed reference only in identifiable two-party batches.

use fbx_api::leaderboard::{Board, Period, Sort, default_name, parse_time, render};
use serde_json::{Value, json};
use std::collections::HashMap;

#[test]
fn repeated_two_party_profit_is_removed_but_the_three_party_batch_counts() {
    let mut board = Board::default();
    let time = "2026-12-20T00:00:00.000000Z";
    let a = "00000000000000000000000000000001";
    let b = "00000000000000000000000000000002";
    let c = "00000000000000000000000000000003";
    let mut fold = |seq, kind, account, body| {
        board
            .fold(&json!({"seq":seq, "kind":kind, "time":time, "account":account, "body":body}))
            .expect("record");
    };
    fold(1, "account_opened", Some(a), json!({}));
    fold(
        2,
        "faucet_credit",
        Some(a),
        json!({"credits":[{"asset":"USDT", "amount":"100000000"}]}),
    );
    for (seq, account, side) in [(3, a, "sell"), (4, b, "buy"), (5, c, "buy")] {
        fold(
            seq,
            "order_accepted",
            Some(account),
            json!({"reference":11_000_000, "side":side}),
        );
    }
    fold(6, "seal", None, json!({"reference":10_000_000}));
    fold(7, "outcome", None, json!({"batch_seq":6}));
    fold(
        8,
        "fill",
        Some(a),
        json!({"order":3, "lots":2, "price":12_000_000, "fee":0}),
    );
    fold(
        9,
        "fill",
        Some(b),
        json!({"order":4, "lots":2, "price":12_000_000, "fee":0}),
    );
    fold(10, "seal", None, json!({"reference":10_000_000}));
    fold(11, "outcome", None, json!({"batch_seq":10}));
    fold(
        12,
        "fill",
        Some(a),
        json!({"order":3, "lots":2, "price":10_100_000, "fee":0}),
    );
    fold(
        13,
        "fill",
        Some(b),
        json!({"order":4, "lots":1, "price":10_100_000, "fee":0}),
    );
    fold(
        14,
        "fill",
        Some(c),
        json!({"order":5, "lots":1, "price":10_100_000, "fee":0}),
    );
    fold(
        15,
        "balance",
        Some(a),
        json!({"asset":"USDT", "available":"104200000", "reserved":"0"}),
    );
    let now = parse_time(time).expect("time");
    let salt = b"two-party test";
    let result = render(
        &board.rows(None, Period::All, now),
        &HashMap::new(),
        salt,
        Period::All,
        Sort::Return,
        50,
    );
    let name = default_name(salt, a);
    let row = result["unranked"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["name"] == name)
        .expect("seller");
    assert_eq!(row["not_counted"], json!("4.000000"), "{result}");
    assert_eq!(row["pnl"], json!("0.200000"), "{result}");
    assert_eq!(row["rank"], Value::Null);
}
