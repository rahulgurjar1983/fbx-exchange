//! The leaderboard's number, its ranking rules and its names (plan 1zzj).

use std::collections::HashMap;

use fbx_api::leaderboard::{
    Board, MIN_DAYS, MIN_FILLS, NameFault, Period, Profile, Sort, check_name, default_name,
    parse_time, render,
};
use serde_json::{Value, json};

const A: &str = "00000000000000000000000000000001";
const B: &str = "00000000000000000000000000000002";
const X: &str = "000000000000000000000000000000a1";
const Y: &str = "000000000000000000000000000000a2";
const Z: &str = "000000000000000000000000000000a3";
const W: &str = "000000000000000000000000000000a4";
const O: &str = "000000000000000000000000000000a5";
const SALT: &[u8] = b"a salt for the tests";

fn rec(time: &str, kind: &str, account: &str, body: &Value) -> Value {
    json!({"kind": kind, "time": time, "account": account, "body": body, "seq": 1})
}

fn fold(board: &mut Board, record: &Value) {
    board.fold(record).expect("the record folds");
}

fn open(board: &mut Board, time: &str, account: &str) {
    fold(board, &rec(time, "account_opened", account, &json!({})));
}

fn reference(board: &mut Board, time: &str, ticks: u64) {
    fold(
        board,
        &rec(
            time,
            "order_accepted",
            B,
            &json!({"client_id": 1, "lots": 1, "price": ticks, "reference": ticks, "side": "buy", "tif": "gtc"}),
        ),
    );
}

fn claim(board: &mut Board, time: &str, account: &str, usdt: u64, sats: u64) {
    let mut credits = vec![json!({"asset": "USDT", "amount": usdt.to_string()})];
    if sats > 0 {
        credits.push(json!({"asset": "BTC", "amount": sats.to_string()}));
    }
    fold(
        board,
        &rec(
            time,
            "faucet_credit",
            account,
            &json!({"credits": credits, "day": 1}),
        ),
    );
}

fn balance(board: &mut Board, time: &str, account: &str, asset: &str, available: u64) {
    fold(
        board,
        &rec(
            time,
            "balance",
            account,
            &json!({"asset": asset, "available": available.to_string(), "book": null, "reserved": "0"}),
        ),
    );
}

fn fill(board: &mut Board, time: &str, account: &str, lots: u64, price: u64, fee: u64) {
    fold(
        board,
        &rec(
            time,
            "fill",
            account,
            &json!({"order": 7, "lots": lots, "price": price, "fee": fee}),
        ),
    );
}

fn none() -> HashMap<String, Profile> {
    HashMap::new()
}

fn listed<'a>(board: &'a Value, list: &str, name: &str) -> &'a Value {
    board[list]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == json!(name)))
        .unwrap_or_else(|| panic!("{name} is not in {list}: {board}"))
}

fn worked_example() -> Board {
    let mut board = Board::default();
    open(&mut board, "2026-12-20T00:00:00.000000Z", A);
    reference(&mut board, "2026-12-20T00:00:00.000000Z", 10_000_000);
    claim(
        &mut board,
        "2026-12-20T01:00:00.000000Z",
        A,
        10_000_000_000,
        1_000_000,
    );
    balance(
        &mut board,
        "2026-12-20T01:00:00.000000Z",
        A,
        "USDT",
        10_000_000_000,
    );
    balance(
        &mut board,
        "2026-12-20T01:00:00.000000Z",
        A,
        "BTC",
        1_000_000,
    );
    reference(&mut board, "2026-12-20T02:00:00.000000Z", 11_000_000);
    claim(
        &mut board,
        "2026-12-21T01:00:00.000000Z",
        A,
        10_000_000_000,
        1_000_000,
    );
    balance(
        &mut board,
        "2026-12-21T01:00:00.000000Z",
        A,
        "USDT",
        20_000_000_000,
    );
    balance(
        &mut board,
        "2026-12-21T01:00:00.000000Z",
        A,
        "BTC",
        2_000_000,
    );
    fill(
        &mut board,
        "2026-12-21T01:00:00.000000Z",
        A,
        5,
        11_000_000,
        110_000,
    );
    balance(
        &mut board,
        "2026-12-21T01:00:00.000000Z",
        A,
        "USDT",
        19_944_890_000,
    );
    balance(
        &mut board,
        "2026-12-21T01:00:00.000000Z",
        A,
        "BTC",
        2_050_000,
    );
    reference(&mut board, "2026-12-21T03:00:00.000000Z", 12_000_000);
    board
}

fn now() -> i64 {
    parse_time("2026-12-21T12:00:00.000000Z").expect("a time")
}

fn the_board(board: &Board, period: Period, sort: Sort) -> Value {
    render(
        &board.rows(None, period, now()),
        &none(),
        SALT,
        period,
        sort,
        50,
    )
}

fn a_name() -> String {
    default_name(SALT, A)
}

#[test]
fn the_worked_example_with_two_claims_and_a_price_move_gives_the_documented_number() {
    let board = the_board(&worked_example(), Period::All, Sort::Return);
    let row = listed(&board, "unranked", &a_name());
    assert_eq!(row["pnl"], json!("304.890000"), "{board}");
    assert_eq!(row["return_percent"], json!("1.37"), "{board}");
    assert_eq!(row["fills"], json!(1), "{board}");
    assert_eq!(row["volume"], json!("55.000000"), "{board}");
    assert_eq!(row["fees"], json!("0.110000"), "{board}");
    assert_eq!(row["days"], json!(1), "{board}");
    assert_eq!(row["risk_score"], json!("1.379"), "{board}");
    assert_eq!(row["reason"], json!("needs_fills"), "{board}");
    assert_eq!(row["rank"], Value::Null, "{board}");
    assert_eq!(board["ranked"], json!([]), "{board}");
}

#[test]
fn a_claim_held_through_a_price_move_is_trading_result_and_a_never_traded_account_is_unranked() {
    let mut board = Board::default();
    reference(&mut board, "2026-12-20T00:00:00.000000Z", 10_000_000);
    open(&mut board, "2026-12-20T00:00:00.000000Z", A);
    claim(
        &mut board,
        "2026-12-20T01:00:00.000000Z",
        A,
        1_000_000_000,
        100_000,
    );
    balance(
        &mut board,
        "2026-12-20T01:00:00.000000Z",
        A,
        "USDT",
        1_000_000_000,
    );
    balance(&mut board, "2026-12-20T01:00:00.000000Z", A, "BTC", 100_000);
    reference(&mut board, "2026-12-20T02:00:00.000000Z", 11_000_000);
    let out = the_board(&board, Period::All, Sort::Return);
    let row = listed(&out, "unranked", &a_name());
    assert_eq!(row["pnl"], json!("10.000000"), "{out}");
    assert_eq!(row["reason"], json!("never_traded"), "{out}");
    assert_eq!(row["rank"], Value::Null, "{out}");
    assert_eq!(out["ranked"], json!([]), "{out}");
}

#[test]
fn a_claim_before_any_reference_is_valued_at_the_first_reference_after_it() {
    let mut board = Board::default();
    open(&mut board, "2026-12-20T00:00:00.000000Z", A);
    claim(
        &mut board,
        "2026-12-20T01:00:00.000000Z",
        A,
        1_000_000_000,
        100_000,
    );
    balance(
        &mut board,
        "2026-12-20T01:00:00.000000Z",
        A,
        "USDT",
        1_000_000_000,
    );
    balance(&mut board, "2026-12-20T01:00:00.000000Z", A, "BTC", 100_000);
    reference(&mut board, "2026-12-20T02:00:00.000000Z", 10_000_000);
    let out = the_board(&board, Period::All, Sort::Return);
    assert_eq!(
        listed(&out, "unranked", &a_name())["pnl"],
        json!("0.000000"),
        "{out}"
    );
}

#[test]
fn periods_count_pnl_since_the_period_start() {
    let board = worked_example();
    let day = the_board(&board, Period::Day, Sort::Return);
    let row = listed(&day, "unranked", &a_name());
    assert_eq!(row["pnl"], json!("204.890000"), "{day}");
    assert_eq!(row["return_percent"], json!("0.92"), "{day}");
    assert_eq!(row["fills"], json!(1), "{day}");
    assert_eq!(row["volume"], json!("55.000000"), "{day}");
    let week = the_board(&board, Period::Week, Sort::Return);
    assert_eq!(
        listed(&week, "unranked", &a_name())["pnl"],
        json!("204.890000"),
        "{week}"
    );
}

fn trades(board: &mut Board, account: &str, count: u64, time: &str) {
    for _ in 0..count {
        fill(board, time, account, 1, 10_000_000, 0);
    }
}

fn ranking_fixture() -> Board {
    ranking_fixture_with(Board::default())
}

fn ranking_fixture_with(mut board: Board) -> Board {
    for account in [X, Y, Z, W, O] {
        open(&mut board, "2026-12-20T00:00:00.000000Z", account);
    }
    reference(&mut board, "2026-12-20T00:00:00.000000Z", 10_000_000);
    for account in [X, Y, Z, W, O] {
        claim(
            &mut board,
            "2026-12-20T01:00:00.000000Z",
            account,
            10_000_000_000,
            0,
        );
        balance(
            &mut board,
            "2026-12-20T01:00:00.000000Z",
            account,
            "USDT",
            10_000_000_000,
        );
    }
    for account in [X, Y, O] {
        trades(&mut board, account, 5, "2026-12-20T02:00:00.000000Z");
    }
    trades(&mut board, Z, 5, "2026-12-20T02:00:00.000000Z");
    trades(&mut board, W, MIN_FILLS, "2026-12-20T02:00:00.000000Z");
    balance(
        &mut board,
        "2026-12-20T03:00:00.000000Z",
        X,
        "USDT",
        9_000_000_000,
    );
    balance(
        &mut board,
        "2026-12-20T03:00:00.000000Z",
        Y,
        "USDT",
        10_200_000_000,
    );
    balance(
        &mut board,
        "2026-12-20T03:00:00.000000Z",
        O,
        "USDT",
        10_200_000_000,
    );
    balance(
        &mut board,
        "2026-12-20T03:00:00.000000Z",
        Z,
        "USDT",
        10_500_000_000,
    );
    balance(
        &mut board,
        "2026-12-20T03:00:00.000000Z",
        W,
        "USDT",
        10_500_000_000,
    );
    for account in [X, Y, O] {
        trades(
            &mut board,
            account,
            MIN_FILLS - 5,
            "2026-12-21T02:00:00.000000Z",
        );
    }
    trades(&mut board, Z, MIN_FILLS - 6, "2026-12-21T02:00:00.000000Z");
    for account in [X, Y, Z, W, O] {
        balance(
            &mut board,
            "2026-12-21T03:00:00.000000Z",
            account,
            "USDT",
            10_500_000_000,
        );
    }
    board
}

fn profiles() -> HashMap<String, Profile> {
    let named = |name: &str, operator: bool| Profile {
        name: Some(name.to_owned()),
        hidden: false,
        operator,
    };
    HashMap::from([
        (X.to_owned(), named("alpha", false)),
        (Y.to_owned(), named("bravo", false)),
        (Z.to_owned(), named("charlie", false)),
        (W.to_owned(), named("delta", false)),
        (O.to_owned(), named("the-house-bot", true)),
    ])
}

fn names(value: &Value, list: &str) -> Vec<String> {
    value[list]
        .as_array()
        .expect("a list")
        .iter()
        .map(|row| row["name"].as_str().expect("a name").to_owned())
        .collect()
}

#[test]
fn ranking_needs_fills_and_days_and_sorts_by_return_or_by_risk() {
    const { assert!(MIN_FILLS >= 2 && MIN_DAYS >= 2) };
    let board = ranking_fixture();
    let rows = board.rows(None, Period::All, now());
    let by_return = render(&rows, &profiles(), SALT, Period::All, Sort::Return, 50);
    assert_eq!(
        names(&by_return, "ranked"),
        ["alpha", "bravo"],
        "{by_return}"
    );
    assert_eq!(listed(&by_return, "ranked", "alpha")["rank"], json!(1));
    assert_eq!(listed(&by_return, "ranked", "bravo")["rank"], json!(2));
    assert_eq!(
        listed(&by_return, "ranked", "alpha")["return_percent"],
        json!("5.00")
    );
    let by_risk = render(&rows, &profiles(), SALT, Period::All, Sort::Risk, 50);
    assert_eq!(names(&by_risk, "ranked"), ["bravo", "alpha"], "{by_risk}");
    assert_eq!(
        listed(&by_risk, "ranked", "bravo")["risk_score"],
        json!("5.000")
    );
    assert_eq!(
        listed(&by_risk, "ranked", "alpha")["risk_score"],
        json!("0.500")
    );
    assert_eq!(
        listed(&by_return, "unranked", "charlie")["reason"],
        json!("needs_fills")
    );
    assert_eq!(
        listed(&by_return, "unranked", "delta")["reason"],
        json!("needs_days")
    );
    let operator = &by_return["operator"];
    assert_eq!(operator.as_array().map(Vec::len), Some(1), "{by_return}");
    assert_eq!(operator[0]["name"], json!("the-house-bot"));
    assert_eq!(operator[0]["operator"], json!(true));
    assert_eq!(operator[0]["rank"], Value::Null);
}

#[test]
fn the_limit_cuts_the_ranked_list_and_a_hidden_account_is_not_listed() {
    let board = ranking_fixture();
    let rows = board.rows(None, Period::All, now());
    let one = render(&rows, &profiles(), SALT, Period::All, Sort::Return, 1);
    assert_eq!(names(&one, "ranked"), ["alpha"], "{one}");
    let mut hidden = profiles();
    hidden.get_mut(X).expect("alpha").hidden = true;
    let out = render(&rows, &hidden, SALT, Period::All, Sort::Return, 50);
    assert_eq!(names(&out, "ranked"), ["bravo"], "{out}");
    assert!(!out.to_string().contains("alpha"), "{out}");
    assert_eq!(listed(&out, "ranked", "bravo")["rank"], json!(1));
}

#[test]
fn names_are_checked_and_the_default_name_cannot_be_linked_to_the_account() {
    for good in [
        "abc",
        "Alpha-1",
        "a-b-c-d-e-f-g-h-i-j",
        "ABCDEFGHIJ1234567890",
    ] {
        assert_eq!(check_name(good), Ok(()), "{good}");
    }
    assert_eq!(check_name("ab"), Err(NameFault::Length));
    assert_eq!(check_name("abcdefghij1234567890x"), Err(NameFault::Length));
    assert_eq!(check_name("white space"), Err(NameFault::Characters));
    assert_eq!(check_name("na\u{ef}ve"), Err(NameFault::Characters));
    assert_eq!(check_name("a_b"), Err(NameFault::Characters));
    assert_eq!(check_name("trader-1a2b3c"), Err(NameFault::Reserved));
    assert_eq!(check_name("TRADER-1a2b3c"), Err(NameFault::Reserved));
    assert_eq!(check_name("fbx-admin"), Err(NameFault::Blocked));
    assert_eq!(check_name("Official-FBX"), Err(NameFault::Blocked));
    let name = default_name(SALT, A);
    assert!(name.starts_with("trader-"), "{name}");
    assert_eq!(name.len(), "trader-".len() + 6, "{name}");
    assert_eq!(
        name,
        default_name(SALT, A),
        "the same account keeps its name"
    );
    assert_ne!(
        name,
        default_name(b"another salt", A),
        "the salt changes it"
    );
    assert_ne!(
        name,
        default_name(SALT, B),
        "another account has another one"
    );
    assert!(!name.contains(&A[A.len() - 6..]), "{name}");
}

#[test]
fn no_identifier_leaves_the_board() {
    let board = ranking_fixture();
    let rows = board.rows(None, Period::All, now());
    for sort in [Sort::Return, Sort::Risk] {
        let out = render(&rows, &HashMap::new(), SALT, Period::All, sort, 50).to_string();
        for account in [X, Y, Z, W, O, A, B] {
            assert!(!out.contains(account), "{account} is in {out}");
            assert!(
                !out.contains(&account[account.len() - 6..]),
                "its tail is in {out}"
            );
        }
        assert!(!out.contains("account"), "{out}");
        assert!(!out.contains('@'), "{out}");
    }
}

#[test]
fn a_record_the_fold_cannot_read_is_refused() {
    let mut board = Board::default();
    assert!(board.fold(&json!({"kind": "fill", "body": {}})).is_err());
    assert!(
        board
            .fold(&rec("not a time", "account_opened", A, &json!({})))
            .is_err()
    );
}

#[test]
fn common_holdings_and_claims_leave_one_ranked_row_and_hide_it_without_promotion() {
    let mut board = Board::default();
    let links = HashMap::from([(X.to_owned(), X.to_owned()), (Y.to_owned(), X.to_owned())]);
    board.set_links(links);
    let mut board = ranking_fixture_with(board);
    let paid = "2026-12-21T04:00:00.000000Z";
    balance(&mut board, paid, X, "USDT", 10_700_000_000);
    balance(&mut board, paid, Y, "USDT", 10_300_000_000);
    let rows = board.linked_rows(None, Period::All, now(), &profiles());
    let out = render(&rows, &profiles(), SALT, Period::All, Sort::Return, 50);
    assert_eq!(names(&out, "ranked"), ["alpha"], "{out}");
    assert_eq!(listed(&out, "ranked", "alpha")["pnl"], json!("1000.000000"));
    assert_eq!(
        listed(&out, "ranked", "alpha")["return_percent"],
        json!("5.00")
    );
    assert_eq!(
        listed(&out, "unranked", "bravo")["reason"],
        json!("shares a network with another account")
    );
    assert!(!out.to_string().contains(X));
    let mut profile = profiles();
    profile.get_mut(X).expect("alpha").hidden = true;
    let hidden = render(&rows, &profile, SALT, Period::All, Sort::Return, 50);
    assert!(names(&hidden, "ranked").is_empty(), "{hidden}");
}

#[test]
fn the_challenge_closes_at_monday_midnight_and_keeps_last_weeks_scores() {
    let mut board = ranking_fixture();
    let profiles = profiles();
    let sunday = "2026-12-27T23:59:59.999999Z";
    let monday = "2026-12-28T00:00:00.000000Z";
    for account in [X, Y, O] {
        trades(&mut board, account, 1, sunday);
    }
    for (account, available) in [(X, 10_900_000_000), (Y, 10_100_000_000)] {
        balance(&mut board, sunday, account, "USDT", available);
    }

    let before = parse_time(sunday).expect("Sunday");
    let current = board.linked_rows(None, Period::Week, before, &profiles);
    assert_eq!(
        names(
            &render(&current, &profiles, SALT, Period::Week, Sort::Return, 1),
            "ranked"
        ),
        ["alpha"]
    );

    trades(&mut board, Y, 1, monday);
    balance(&mut board, monday, Y, "USDT", 10_300_000_000);
    let now = parse_time(monday).expect("Monday");
    let current = board.linked_rows(None, Period::Week, now, &profiles);
    let all = board.linked_rows(None, Period::All, now, &profiles);
    let last = board.previous_week_rows(now, &profiles);
    let challenge = fbx_api::leaderboard::challenge(&all, &current, &last, &profiles, SALT, now);

    assert_eq!(
        challenge["this_week"]["starts_at"],
        json!("2026-12-28T00:00:00.000000Z")
    );
    assert_eq!(names(&challenge["this_week"], "top"), ["bravo"]);
    assert_eq!(
        challenge["this_week"]["top"][0]["return_percent"],
        json!("2.00")
    );
    assert_eq!(
        challenge["this_week"]["bot"]["return_percent"],
        json!("0.00")
    );
    assert_eq!(challenge["bot_all_time"]["return_percent"], json!("5.00"));
    assert_eq!(names(&challenge["last_week"], "top"), ["alpha", "bravo"]);
    assert_eq!(challenge["last_week"]["ahead"], json!(1));
    assert_eq!(challenge["last_week"]["behind"], json!(1));
    assert_eq!(challenge["last_week"]["top"][0]["beat_bot"], json!(true));
    assert_eq!(challenge["last_week"]["top"][1]["beat_bot"], json!(false));

    let mut profiles = profiles;
    profiles.get_mut(X).expect("alpha").hidden = true;
    let challenge = fbx_api::leaderboard::challenge(&all, &current, &last, &profiles, SALT, now);
    assert_eq!(names(&challenge["last_week"], "top"), ["bravo"]);
    assert_eq!(challenge["last_week"]["ahead"], json!(0));
}
