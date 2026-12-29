//! Deposits and reversals affect cost basis on the test-money board.

use fbx_api::leaderboard::{Board, Period, parse_time};
use serde_json::json;

#[test]
fn a_deposit_increases_principal_and_its_removal_unwinds_the_original_valuation() {
    let mut board = Board::default();
    let account = "00000000000000000000000000000001";
    let start = "2026-12-19T00:00:00.000000Z";
    let deposit = "2026-12-20T00:00:00.000000Z";
    let remove = "2026-12-21T00:00:00.000000Z";
    let identity = json!({"amount":"10000","k":0,"network":"bitcoin-regtest","to":"fixture","token":null,"txid":"fixture"});
    let fold = |board: &mut Board, time, kind, body| {
        board
            .fold(&json!({"kind":kind, "time":time, "account":account, "body":body}))
            .expect("record");
    };
    fold(&mut board, start, "account_opened", json!({}));
    fold(
        &mut board,
        start,
        "order_accepted",
        json!({"reference":10_000_000}),
    );
    fold(
        &mut board,
        deposit,
        "deposit_credited",
        json!({"identity":identity, "occurrence":1, "rail":"BTC/bitcoin-regtest"}),
    );
    fold(
        &mut board,
        deposit,
        "balance",
        json!({"asset":"BTC","available":"10000","reserved":"0","held":"0"}),
    );
    let rows = board.rows(
        Some(12_000_000),
        Period::All,
        parse_time(deposit).expect("time"),
    );
    assert_eq!((rows[0].claimed, rows[0].pnl), (10_000_000, 2_000_000));
    fold(
        &mut board,
        remove,
        "order_accepted",
        json!({"reference":12_000_000}),
    );
    fold(
        &mut board,
        remove,
        "deposit_removed",
        json!({"identity":identity, "occurrence":1}),
    );
    fold(
        &mut board,
        remove,
        "balance",
        json!({"asset":"BTC","available":"0","reserved":"0","held":"0"}),
    );
    let rows = board.rows(
        Some(12_000_000),
        Period::All,
        parse_time(remove).expect("time"),
    );
    assert_eq!((rows[0].claimed, rows[0].pnl), (0, 0));
}
