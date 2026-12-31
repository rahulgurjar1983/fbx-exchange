use ed25519_dalek::{Signer as _, SigningKey};
use fbx_journal::{Chain, RecordFormat};
use serde_json::{Value, json};

use super::*;

/// Plan 1zs slice 1: a five-key mainnet journal replays its `deposit_day` cap, and slice 15
/// writes its snapshot with `deposit_day` and `deposit_daily`.
const OUTSIDE: &str = "outside their allowed bounds";

/// Plan 1zs section 4, slice 15 part 2a: a pilot-rules journal is never four-key.
const FOUR_KEY: &str = "a pilot-rules journal's limits carry deposit_day";

/// Spec 1m section 2 and plan 1zt (issue #334): a suspense entry that arrived at a seat's
/// deposit address is credited out only to that seat.
const BOUND_SEAT: &str = "a suspense entry with a bound seat is credited only to that seat";

fn pilot_record_at(index: usize) -> Record {
    pilot_records().into_iter().nth(index).expect("record")
}

fn record_json(record: &Record) -> Value {
    serde_json::from_str(&record.to_line().expect("line")).expect("json")
}

fn operator_secrets() -> Vec<[u8; 32]> {
    let doc: Value = serde_json::from_str(include_str!(
        "../../../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("fixture");
    doc["operator_secrets"]
        .as_array()
        .expect("secrets")
        .iter()
        .map(|secret| {
            let text = secret.as_str().expect("hex");
            let mut bytes = [0_u8; 32];
            for (i, byte) in bytes.iter_mut().enumerate() {
                let at = i.checked_mul(2).expect("offset");
                *byte = u8::from_str_radix(
                    text.get(at..at.checked_add(2).expect("end")).expect("hex"),
                    16,
                )
                .expect("byte");
            }
            bytes
        })
        .collect()
}

/// Signs every signed body again against `launch`, as a journal rebuilt from another launch
/// must be.
fn resign(value: &mut Value, secrets: &[[u8; 32]], launch: RecordHash, generation: Generation) {
    if value["body"]
        .get("operators")
        .is_none_or(|operators| operators.as_array().is_none_or(Vec::is_empty))
    {
        return;
    }
    let parsed = Record::parse_line(&value.to_string()).expect("the record parses");
    let Body::Custody(event) = &parsed.body else {
        panic!("custody")
    };
    let message = if value["kind"] == "deposit_address" {
        event
            .seat_signed_message(launch, generation, parsed.account.expect("account"))
            .expect("a seat message")
    } else {
        event
            .mainnet_signed_message(launch, generation)
            .expect("a signed message")
    };
    let mut operators: Vec<Value> = secrets
        .iter()
        .map(|secret| {
            let key = SigningKey::from_bytes(secret);
            json!({
                "operator": hex(key.verifying_key().as_bytes()),
                "signature": hex(&key.sign(&message).to_bytes()),
            })
        })
        .collect();
    operators.sort_by_key(|o| o["operator"].as_str().expect("key").to_owned());
    value["body"]["operators"] = Value::Array(operators);
}

/// The 3.3 launch values and maxima, in the five-key form: `net_btc` and `net_usdt` choose the
/// `net` cap, `btc_day` and `usdt_day` the `deposit_day` cap.
fn five_key_limits(net_btc: u128, net_usdt: u128, btc_day: u128, usdt_day: u128) -> Limits {
    let records = pilot_records();
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &records[0].body
    else {
        panic!("launch")
    };
    let btc = terms.limits().get(Asset::Btc);
    let usdt = terms.limits().get(Asset::Usdt);
    terms
        .limits()
        .with(
            Asset::Btc,
            AssetLimits {
                day: Some(1_800_000),
                exchange_day: Some(1_800_000),
                net: Some(net_btc),
                ..btc
            },
        )
        .with(
            Asset::Usdt,
            AssetLimits {
                day: Some(1_000_000_000),
                exchange_day: Some(1_000_000_000),
                net: Some(net_usdt),
                ..usdt
            },
        )
        .with_deposit_day([Some(btc_day), None, None, Some(usdt_day)])
}

/// The fixture launch's terms in spec 1m's four-key form, with its 50,000 pins.
fn four_key_terms() -> Custody {
    let mut value = record_json(&pilot_record_at(0));
    value["body"]["limits"] = json!({
        "BTC": {"ceiling": "2100000000000000", "day": "50000", "exchange_day": "50000", "net": "50000"},
        "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "exchange_day": null, "net": null},
        "TRX": {"ceiling": "1000000000000000000", "day": null, "exchange_day": null, "net": null},
        "USDT": {"ceiling": "1000000000000000000", "day": "50000000", "exchange_day": "50000000", "net": "50000000"},
    });
    let launch = Record::parse_line(&value.to_string()).expect("a four-key launch parses");
    let Body::Launch {
        custody: Some(terms),
        ..
    } = launch.body
    else {
        panic!("launch")
    };
    terms
}

fn five_key_terms(net_btc: u128, net_usdt: u128, btc_day: u128, usdt_day: u128) -> Custody {
    let records = pilot_records();
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &records[0].body
    else {
        panic!("launch")
    };
    terms
        .clone()
        .with_limits(five_key_limits(net_btc, net_usdt, btc_day, usdt_day))
        .expect("five-key terms")
}

fn limits_json(net_btc: &str, net_usdt: &str, btc_day: &str, usdt_day: &str) -> Value {
    json!({
        "BTC": {"ceiling": "2100000000000000", "day": "1800000", "deposit_day": btc_day, "exchange_day": "1800000", "net": net_btc},
        "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
        "TRX": {"ceiling": "1000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
        "USDT": {"ceiling": "1000000000000000000", "day": "1000000000", "deposit_day": usdt_day, "exchange_day": "1000000000", "net": net_usdt},
    })
}

fn txid(byte: u8) -> String {
    format!("{byte:02x}").repeat(32)
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the plants name a record's optional account"
)]
fn a001() -> Option<AccountId> {
    Some(AccountId::new(0xa001))
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the plants name a record's optional account"
)]
fn suspense(asset: Asset) -> Option<AccountId> {
    Some(ledger_id(Ledger::Suspense, asset))
}

fn deposit_at(template: usize, amount: &str, txid: &str) -> Value {
    let mut value = record_json(&pilot_record_at(template));
    value["body"]["identity"]["amount"] = amount.into();
    value["body"]["identity"]["txid"] = txid.into();
    value
}

fn btc_suspense(amount: &str, txid: &str) -> Value {
    let mut value = deposit_at(16, amount, txid);
    value["kind"] = "deposit_suspense".into();
    value["body"]["asset"] = "BTC".into();
    value["body"]["reason"] = "over_limit".into();
    value
}

fn balance_at(template: usize, asset: &str, available: &str) -> Value {
    let mut value = record_json(&pilot_record_at(template));
    value["body"]["asset"] = asset.into();
    value["body"]["available"] = available.into();
    value
}

fn limits_change(limits: Value, nonce: &str) -> Value {
    let mut value = record_json(&pilot_record_at(13));
    value["body"]["limits"] = limits;
    value["body"]["nonce"] = nonce.into();
    value
}

/// A journal launched with `terms`, its vectors' first `prefix` records written again against
/// that launch (signed records signed again), then `plants` appended at their own times.
fn journal(
    terms: &Custody,
    prefix: usize,
    change: &Value,
    plants: &[(UtcMicros, Option<AccountId>, Value)],
) -> Vec<Record> {
    let records = pilot_records();
    let (mut chain, launch) = Chain::launch_format_2(
        records[0].position.generation(),
        records[0].time,
        2,
        terms.clone(),
    )
    .expect("chain");
    let launch_hash = launch.hash().expect("hash");
    let generation = launch.position.generation();
    let secrets = operator_secrets();
    let mut out = vec![launch];
    for r in &records[1..prefix] {
        let mut value = record_json(r);
        if value["kind"] == "limits_changed" {
            value["body"]["limits"] = change.clone();
        }
        resign(&mut value, &secrets, launch_hash, generation);
        let parsed = Record::parse_line(&value.to_string()).expect("record");
        out.push(
            chain
                .append(parsed.time, parsed.account, parsed.body.clone())
                .expect("append"),
        );
    }
    for (time, account, value) in plants {
        let mut value = value.clone();
        value["account"] = (*account).map_or(Value::Null, |a| json!(format!("{:032x}", a.get())));
        resign(&mut value, &secrets, launch_hash, generation);
        let parsed = Record::parse_line(&value.to_string()).expect("plant");
        out.push(
            chain
                .append(*time, *account, parsed.body.clone())
                .expect("plant append"),
        );
    }
    out
}

fn five_key_journal(
    prefix: usize,
    change: &Value,
    plants: &[(UtcMicros, Option<AccountId>, Value)],
) -> Vec<Record> {
    journal(
        &five_key_terms(90_000, 50_000_000, 180_000, 100_000_000),
        prefix,
        change,
        plants,
    )
}

fn change() -> Value {
    limits_json("450000", "250000000", "180000", "100000000")
}

fn four_key_limits() -> Value {
    json!({
        "BTC": {"ceiling": "2100000000000000", "day": "50000", "exchange_day": "40000", "net": "50000"},
        "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "exchange_day": null, "net": null},
        "TRX": {"ceiling": "1000000000000000000", "day": null, "exchange_day": null, "net": null},
        "USDT": {"ceiling": "1000000000000000000", "day": "50000000", "exchange_day": "50000000", "net": "50000000"},
    })
}

/// The mainnet vectors' own four-key values in the five-key form, so their receipts and
/// withdrawals replay as they do in the fixture.
fn fixture_change() -> Value {
    json!({
        "BTC": {"ceiling": "2100000000000000", "day": "50000", "deposit_day": "180000", "exchange_day": "40000", "net": "50000"},
        "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
        "TRX": {"ceiling": "1000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
        "USDT": {"ceiling": "1000000000000000000", "day": "50000000", "deposit_day": "100000000", "exchange_day": "50000000", "net": "50000000"},
    })
}

fn removal_of(deposit: &Value) -> Value {
    let doc: Value = serde_json::from_str(include_str!(
        "../../../../fbx-journal/tests/record_lines_pilot_eth.json"
    ))
    .expect("fixture");
    let mut value = doc["journals"]
        .as_array()
        .expect("journals")
        .iter()
        .flat_map(|journal| journal["lines"].as_array().expect("lines"))
        .map(|line| {
            serde_json::from_str::<Value>(line["line"].as_str().expect("line")).expect("json")
        })
        .find(|value| value["kind"] == "deposit_removed")
        .expect("a removal");
    value["body"]["identity"] = deposit["body"]["identity"].clone();
    value
}

#[test]
fn the_pilot_caps_table_takes_the_launch_values_and_their_maxima() {
    check_pilot_caps(
        &five_key_limits(90_000, 50_000_000, 180_000, 100_000_000),
        true,
    )
    .expect("the 3.3 launch values");
    check_pilot_caps(
        &five_key_limits(450_000, 250_000_000, 270_000, 100_000_000),
        false,
    )
    .expect("the 3.3 maxima");
    for above in [
        five_key_limits(450_001, 250_000_000, 180_000, 100_000_000),
        five_key_limits(90_000, 250_000_001, 180_000, 100_000_000),
        five_key_limits(90_000, 50_000_000, 270_001, 100_000_000),
        five_key_limits(90_000, 50_000_000, 180_000, 100_000_001),
    ] {
        check_pilot_caps(&above, false).expect_err("a cap above the maximum");
    }
}

#[tokio::test]
async fn a_mainnet_launch_with_the_new_caps_is_taken_and_one_above_is_refused() {
    let taken = five_key_journal(2, &change(), &[]);
    crate::replay::replay(&taken, &mut Free)
        .await
        .expect("a mainnet launch with the 3.3 values");
    let above = journal(
        &five_key_terms(450_001, 250_000_001, 270_001, 100_000_001),
        2,
        &change(),
        &[],
    );
    let refused = crate::replay::replay(&above, &mut Free)
        .await
        .expect_err("one cap above the maximum");
    assert!(refused.to_string().contains(OUTSIDE), "{refused}");
}

#[tokio::test]
async fn a_second_usdt_credit_past_100_in_a_utc_day_goes_to_over_limit() {
    let t = pilot_record_at(15).time;
    let plants = vec![
        (t, a001(), deposit_at(20, "100000000", &txid(1))),
        (t, a001(), balance_at(21, "USDT", "100000000")),
        (
            t,
            suspense(Asset::Usdt),
            deposit_at(22, "5000000", &txid(2)),
        ),
        (t, suspense(Asset::Usdt), balance_at(19, "USDT", "5000000")),
        (
            t,
            suspense(Asset::Usdt),
            deposit_at(18, "5000000", &txid(3)),
        ),
        (t, suspense(Asset::Usdt), balance_at(19, "USDT", "10000000")),
    ];
    let records = five_key_journal(16, &change(), &plants);
    crate::replay::replay(&records, &mut Free)
        .await
        .expect("the second credit is over_limit and an unknown origin stays unknown_origin");
}

#[tokio::test]
async fn the_day_rolls_over_at_utc_midnight_by_record_time() {
    let base = pilot_record_at(15).time;
    let midnight = UtcMicros::new(
        utc_day(base)
            .saturating_add(1)
            .saturating_mul(86_400_000_000),
    );
    let before = UtcMicros::new(midnight.get().saturating_sub(1));
    let plants = vec![
        (before, a001(), deposit_at(20, "100000000", &txid(4))),
        (before, a001(), balance_at(21, "USDT", "100000000")),
        (midnight, a001(), deposit_at(20, "5000000", &txid(5))),
        (midnight, a001(), balance_at(21, "USDT", "105000000")),
    ];
    let records = five_key_journal(16, &change(), &plants);
    crate::replay::replay(&records, &mut Free)
        .await
        .expect("a credit after UTC midnight starts the day at 0");
}

#[tokio::test]
async fn a_limits_changed_above_the_maximum_is_refused() {
    let records = five_key_journal(
        16,
        &limits_json("450001", "250000000", "180000", "100000000"),
        &[],
    );
    let refused = crate::replay::replay(&records, &mut Free)
        .await
        .expect_err("a limits_changed above the maximum");
    assert!(refused.to_string().contains(OUTSIDE), "{refused}");
}

#[tokio::test]
async fn a_btc_reset_lowers_and_restores_deposit_day() {
    let t = pilot_record_at(15).time;
    let at =
        |seconds: u64| UtcMicros::new(t.get().saturating_add(seconds.saturating_mul(60_000_000)));
    let plants = vec![
        (t, a001(), deposit_at(16, "100000", &txid(6))),
        (t, a001(), balance_at(17, "BTC", "100000")),
        (
            at(600),
            None,
            limits_change(
                limits_json("450000", "250000000", "90000", "100000000"),
                "0f0000000000000000000000000000a1",
            ),
        ),
        (
            at(1200),
            suspense(Asset::Btc),
            btc_suspense("20000", &txid(7)),
        ),
        (
            at(1200),
            suspense(Asset::Btc),
            balance_at(19, "BTC", "20000"),
        ),
        (
            at(1800),
            None,
            limits_change(
                limits_json("450000", "250000000", "180000", "100000000"),
                "0f0000000000000000000000000000a2",
            ),
        ),
        (at(2400), a001(), deposit_at(16, "20000", &txid(8))),
        (at(2400), a001(), balance_at(17, "BTC", "120000")),
    ];
    let records = five_key_journal(16, &change(), &plants);
    crate::replay::replay(&records, &mut Free)
        .await
        .expect("a lowered deposit_day refuses the next credit and a restore takes it");
}

/// The `deposit_day` a snapshot's pilot map carries.
fn written_deposit_day(object: &crate::encoding4::Value) -> crate::encoding4::Value {
    crate::encoding4::get(crate::encoding4::get(object, "pilot"), "deposit_day").clone()
}

/// The five-key launch's `deposit_day`: 0.0018 BTC and 100 USDT.
fn launch_deposit_day() -> crate::encoding4::Value {
    use crate::encoding4::Value;
    Value::Array(vec![
        Value::Array(vec![Value::Text("BTC".to_owned()), Value::Int(180_000)]),
        Value::Array(vec![
            Value::Text("USDT".to_owned()),
            Value::Int(100_000_000),
        ]),
    ])
}

#[test]
fn a_five_key_snapshot_is_written() {
    let terms = five_key_terms(90_000, 50_000_000, 180_000, 100_000_000);
    let position = pilot_record_at(0).position;
    let mut book = crate::book::Book::new();
    book.start_custody(terms, true, position)
        .expect("the five-key launch is taken");
    book.set_pilot_launch_hash(pilot_record_at(0).hash().expect("hash"));
    book.note_record_time(pilot_record_at(0).time);
    let written = crate::snapshot::encode_4(
        fbx_journal::Checkpoint::new(position, pilot_record_at(0).hash().expect("hash")),
        &book,
    )
    .expect("a five-key snapshot is written");
    let object = crate::encoding4::decode(&written).expect("it decodes");
    assert_eq!(written_deposit_day(&object), launch_deposit_day());
}

#[test]
fn a_five_key_encoding_5_snapshot_is_written() {
    let terms = five_key_terms(90_000, 50_000_000, 180_000, 100_000_000);
    let position = pilot_record_at(0).position;
    let mut book = crate::book::Book::new();
    book.start_custody(terms, true, position)
        .expect("the five-key launch is taken");
    book.set_pilot_launch_hash(pilot_record_at(0).hash().expect("hash"));
    book.note_record_time(pilot_record_at(0).time);
    book.switch_pruned();
    let written = crate::snapshot::encode_5(
        fbx_journal::Checkpoint::new(position, pilot_record_at(0).hash().expect("hash")),
        &book,
    )
    .expect("a five-key encoding-5 snapshot is written");
    let object = crate::encoding4::decode_5(&written).expect("it decodes");
    assert_eq!(written_deposit_day(&object), launch_deposit_day());
}

/// The writer restored from the encoding-4 snapshot of `records` at `cut`, and the cut's own
/// replayed book.
async fn restored_at(
    records: &[Record],
    cut: usize,
    what: &str,
) -> (
    fbx_journal::Checkpoint,
    crate::book::Book,
    crate::book::Book,
) {
    let (cut_chain, cut_book) = crate::replay::replay(&records[..cut], &mut Free)
        .await
        .expect("the cut replays again");
    let object = crate::encoding4::decode(
        &crate::snapshot::encode_4(cut_chain.head(), &cut_book)
            .expect("the five-key cut is written"),
    )
    .expect("it decodes");
    let (mut db, _dropped) = super::expiry::journal_db(records).await;
    let (head, book) = crate::restore4::restore(&mut db, &object)
        .await
        .expect("the journal database answers")
        .unwrap_or_else(|why| panic!("{what}: the snapshot is restored: {why}"));
    (head, book, cut_book)
}

#[tokio::test]
async fn a_snapshot_restore_keeps_deposit_daily() {
    let t = pilot_record_at(15).time;
    let first = vec![
        (t, a001(), deposit_at(20, "100000000", &txid(1))),
        (t, a001(), balance_at(21, "USDT", "100000000")),
    ];
    let over = vec![
        (
            t,
            suspense(Asset::Usdt),
            deposit_at(22, "5000000", &txid(2)),
        ),
        (t, suspense(Asset::Usdt), balance_at(19, "USDT", "5000000")),
    ];
    let credited = vec![
        (t, a001(), deposit_at(20, "5000000", &txid(2))),
        (t, a001(), balance_at(21, "USDT", "105000000")),
    ];
    let cut = 18;
    for (what, plants, taken) in [
        ("the second credit sent to over_limit", over, true),
        (
            "the second credit credited past deposit_day",
            credited,
            false,
        ),
    ] {
        let records = five_key_journal(16, &change(), &[first.clone(), plants].concat());
        let full = crate::replay::replay(&records, &mut Free).await;
        assert_eq!(full.is_ok(), taken, "{what}: full replay");
        let (_, at_cut) = crate::replay::replay(&records[..cut], &mut Free)
            .await
            .expect("the journal replays to the cut after the first credit");
        let daily = at_cut
            .ledgers
            .as_ref()
            .expect("the cut holds ledgers")
            .deposit_daily
            .clone();
        assert_eq!(
            daily.values().map(|(_, sum)| *sum).collect::<Vec<_>>(),
            vec![100_000_000],
            "the cut holds the day's first credit"
        );
        let (head, book, cut_book) = Box::pin(restored_at(&records, cut, what)).await;
        assert_eq!(
            book.ledgers
                .as_ref()
                .expect("the restored book holds ledgers")
                .deposit_daily,
            daily,
            "{what}: the restore keeps the day's credits"
        );
        assert_eq!(
            book.ledgers
                .as_ref()
                .expect("the restored book holds ledgers")
                .limits()
                .deposit_days(),
            cut_book
                .ledgers
                .as_ref()
                .expect("the cut holds ledgers")
                .limits()
                .deposit_days(),
            "{what}: the restore keeps the deposit_day in force"
        );
        let used = records[..cut]
            .iter()
            .map(|r| r.position.generation())
            .collect();
        let resumed = crate::replay::replay_after(
            Chain::resume(head, RecordFormat::Two, None),
            book,
            &records[cut..],
            &mut Free,
            used,
        )
        .await;
        match (full, resumed) {
            (Ok((_, replayed)), Ok((chain, book))) => assert_eq!(
                crate::encoding4::state(chain.head(), &book).expect("the restored state"),
                crate::encoding4::state(chain.head(), &replayed).expect("the replayed state"),
                "{what}"
            ),
            (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string(), "{what}"),
            (a, b) => panic!(
                "{what}: full replay {:?}, restore and tail {:?}",
                a.err(),
                b.err()
            ),
        }
    }
}

/// Plan 1zs section 4, slice 15 part 2a: every pilot-rules journal launches with `deposit_day`, so
/// a four-key mainnet launch is refused, when it is checked and when it is replayed.
#[tokio::test]
async fn a_four_key_pilot_rules_launch_is_refused() {
    let terms = four_key_terms();
    let refused = check_pilot_launch(&terms, true).expect_err("a four-key mainnet launch");
    assert!(refused.to_string().contains(FOUR_KEY), "{refused}");
    let records = journal(&terms, 16, &four_key_limits(), &[]);
    let refused = crate::replay::replay(&records, &mut Free)
        .await
        .expect_err("a four-key mainnet journal does not replay");
    assert!(refused.to_string().contains(FOUR_KEY), "{refused}");
}

#[tokio::test]
async fn a_five_key_journal_refuses_a_four_key_limits_changed() {
    let records = five_key_journal(16, &four_key_limits(), &[]);
    let refused = crate::replay::replay(&records, &mut Free)
        .await
        .expect_err("a five-key journal dropping to the four-key form");
    assert!(
        refused.to_string().contains("cannot drop deposit_day"),
        "{refused}"
    );
}

#[tokio::test]
async fn a_five_key_limits_change_is_refused_outside_pilot_rules() {
    let doc: Value = serde_json::from_str(include_str!(
        "../../../../fbx-journal/tests/record_lines_format2.json"
    ))
    .expect("fixture");
    let launch = Record::parse_line(
        doc["journals"][1]["lines"][0]["line"]
            .as_str()
            .expect("line"),
    )
    .expect("launch");
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &launch.body
    else {
        panic!("a format-2 launch")
    };
    assert!(!terms.is_pilot_rules(), "the certification shape");
    let mut value = record_json(&pilot_record_at(13));
    value["body"]["limits"] = limits_json("50000", "50000000", "180000", "100000000");
    value["body"]["nonce"] = "0f0000000000000000000000000000b1".into();
    let parsed = Record::parse_line(&value.to_string()).expect("the five-key change parses");
    let (mut chain, first) =
        Chain::launch_format_2(launch.position.generation(), launch.time, 2, terms.clone())
            .expect("chain");
    let listed = chain
        .append(first.time, None, Body::BookListed)
        .expect("listed");
    let changed = chain
        .append(parsed.time, None, parsed.body)
        .expect("the change appends");
    let refused = crate::replay::replay(&[first, listed, changed], &mut Free)
        .await
        .expect_err("a five-key limits change outside pilot rules");
    assert!(
        refused
            .to_string()
            .contains("exists only in a pilot-rules journal"),
        "{refused}"
    );
}

#[tokio::test]
async fn a_credit_out_counts_toward_the_receiving_accounts_day() {
    let t = pilot_record_at(54).time;
    let at =
        |seconds: u64| UtcMicros::new(t.get().saturating_add(seconds.saturating_mul(60_000_000)));
    let plants = vec![
        (
            at(60),
            None,
            limits_change(
                limits_json("450000", "250000000", "180000", "100000000"),
                "0f0000000000000000000000000000a3",
            ),
        ),
        (
            at(60),
            suspense(Asset::Usdt),
            deposit_at(22, "50000000", &txid(9)),
        ),
        (
            at(60),
            suspense(Asset::Usdt),
            balance_at(19, "USDT", "55000000"),
        ),
    ];
    let records = five_key_journal(55, &fixture_change(), &plants);
    crate::replay::replay(&records, &mut Free).await.expect(
        "the two credit outs count toward the day, so a third 50 USDT credit is over_limit",
    );
}

#[tokio::test]
async fn a_clock_step_back_over_midnight_adds_to_the_newer_day() {
    let base = pilot_record_at(15).time;
    let midnight = UtcMicros::new(
        utc_day(base)
            .saturating_add(1)
            .saturating_mul(86_400_000_000),
    );
    let before = UtcMicros::new(midnight.get().saturating_sub(1));
    let plants = vec![
        (midnight, a001(), deposit_at(20, "100000000", &txid(10))),
        (midnight, a001(), balance_at(21, "USDT", "100000000")),
        (
            before,
            suspense(Asset::Usdt),
            deposit_at(22, "5000000", &txid(11)),
        ),
        (
            before,
            suspense(Asset::Usdt),
            balance_at(19, "USDT", "5000000"),
        ),
    ];
    let records = five_key_journal(16, &change(), &plants);
    let (_, book) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("an earlier record adds to the newer day, so the 5 USDT is over_limit");
    let usage = book
        .ledgers
        .as_ref()
        .expect("the journal holds ledgers")
        .limits_usage(AccountId::new(0xa001), Asset::Usdt, utc_day(before));
    assert_eq!(usage.credit, 100_000_000);
    assert_eq!(usage.deposit_day, Some(100_000_000));
}

#[tokio::test]
async fn a_removed_credit_gives_no_deposit_day_room_back() {
    let base = pilot_record_at(15).time;
    let at = |seconds: u64| {
        UtcMicros::new(
            base.get()
                .saturating_add(seconds.saturating_mul(60_000_000)),
        )
    };
    let deposit = deposit_at(20, "100000000", &txid(12));
    let removal = removal_of(&deposit);
    let plants = vec![
        (at(0), a001(), deposit),
        (at(0), a001(), balance_at(21, "USDT", "100000000")),
        (at(60), a001(), removal),
        (at(60), a001(), balance_at(21, "USDT", "0")),
        (
            at(120),
            suspense(Asset::Usdt),
            deposit_at(22, "5000000", &txid(13)),
        ),
        (
            at(120),
            suspense(Asset::Usdt),
            balance_at(19, "USDT", "5000000"),
        ),
    ];
    let records = five_key_journal(16, &change(), &plants);
    crate::replay::replay(&records, &mut Free)
        .await
        .expect("a removed credit leaves the day's sum, so the next credit is over_limit");
}

fn index_of(records: &[Record], kind: &str, also: &str) -> usize {
    records
        .iter()
        .position(|r| {
            let line = r.to_line().expect("line");
            line.contains(&format!("\"kind\":\"{kind}\"")) && line.contains(also)
        })
        .unwrap_or_else(|| panic!("the mainnet vectors hold a {kind} with {also}"))
}

fn with_account(record: &Record, account: Option<AccountId>) -> (Option<AccountId>, Body) {
    (account, record.body.clone())
}

#[tokio::test]
async fn over_limit_credit_out_needs_room_and_the_original_seat() {
    let records = pilot_records();
    let credit_out = index_of(&records, "suspense_credited", "over-limit deposit");
    let stopped_out = index_of(
        &records,
        "suspense_credited",
        "held while the rail was paused",
    );
    let seat = records[credit_out].account;
    let enrolled: serde_json::Value = serde_json::from_str(
        &records[index_of(&records, "pilot_account_enrolled", "\"seat\":\"retail-2\"")]
            .to_line()
            .expect("line"),
    )
    .expect("JSON");
    let other = Some(AccountId::new(
        u128::from_str_radix(enrolled["body"]["account"].as_str().expect("account"), 16)
            .expect("hex"),
    ));
    assert_ne!(seat, other, "two seats");
    crate::replay::replay(
        &records[..credit_out.checked_add(3).expect("index")],
        &mut Free,
    )
    .await
    .expect("the over_limit entry credited out to its own seat");
    let wrong = zr::mainnet_with(credit_out, &[with_account(&records[credit_out], other)]);
    let refused = crate::replay::replay(&wrong, &mut Free)
        .await
        .expect_err("an over_limit entry credited out to another seat");
    assert!(refused.to_string().contains(BOUND_SEAT), "{refused}");
    let wrong = zr::mainnet_with(stopped_out, &[with_account(&records[stopped_out], other)]);
    let refused = crate::replay::replay(&wrong, &mut Free)
        .await
        .expect_err("a rail_stopped entry credited out to another seat");
    assert!(refused.to_string().contains(BOUND_SEAT), "{refused}");
    let limits = index_of(&records, "limits_changed", "\"limits\"");
    let no_room = zr::changed(&records[limits], &[0, 1], |body| {
        body["limits"]["USDT"]["net"] = "36000000".into();
        body["nonce"] = "abababababababababababababababab".into();
    });
    let full = zr::mainnet_with(
        credit_out,
        &[no_room, with_account(&records[credit_out], seat)],
    );
    let refused = crate::replay::replay(&full, &mut Free)
        .await
        .expect_err("a credit out with no room in net");
    assert!(
        refused
            .to_string()
            .contains("a credit out past the asset's net deposit cap"),
        "{refused}"
    );
    let mut no_day = record_json(&records[limits]);
    for asset in ["BTC", "ETH", "TRX", "USDT"] {
        no_day["body"]["limits"][asset]["deposit_day"] = if asset == "BTC" || asset == "USDT" {
            "0".into()
        } else {
            Value::Null
        };
    }
    no_day["body"]["limits"]["USDT"]["net"] = "50000000".into();
    no_day["body"]["nonce"] = "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd".into();
    let time = records[credit_out.checked_sub(1).expect("prior")].time;
    let full = journal(
        &five_key_terms(90_000, 50_000_000, 180_000, 100_000_000),
        credit_out,
        &fixture_change(),
        &[
            (time, None, no_day),
            (time, seat, record_json(&records[credit_out])),
        ],
    );
    let refused = crate::replay::replay(&full, &mut Free)
        .await
        .expect_err("a credit out with no room in the receiving account's day");
    assert!(
        refused
            .to_string()
            .contains("a credit out past the receiving account's deposits for the UTC day"),
        "{refused}"
    );
}

/// The rehearsal journal's first `prefix` records appended again on a fresh chain from its own
/// launch, then `plants`, each a record line whose body and account replace a vector record's.
fn rehearsal_rebuilt(records: &[Record], prefix: usize, plants: &[Value]) -> Vec<Record> {
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &records[0].body
    else {
        panic!("a format-2 launch")
    };
    let (mut chain, launch) = Chain::launch_format_2(
        records[0].position.generation(),
        records[0].time,
        2,
        terms.clone(),
    )
    .expect("chain");
    assert_eq!(launch, records[0], "the launch is written again as it was");
    let mut out = vec![launch];
    for r in &records[1..prefix] {
        out.push(
            chain
                .append(r.time, r.account, r.body.clone())
                .expect("append"),
        );
    }
    assert_eq!(
        out,
        records[..prefix],
        "the prefix is written again as it was"
    );
    for value in plants {
        let parsed = Record::parse_line(&value.to_string()).expect("plant");
        out.push(
            chain
                .append(parsed.time, parsed.account, parsed.body.clone())
                .expect("plant append"),
        );
    }
    out
}

/// The vector's `over_limit` record at `index` written as a credit to `account`, with that
/// account's balance record at `available`.
fn credited_instead(
    records: &[Record],
    index: usize,
    account: AccountId,
    asset: &str,
    available: &str,
) -> Vec<Value> {
    let mut credit = record_json(&records[index]);
    credit["kind"] = "deposit_credited".into();
    credit["account"] = format!("{:032x}", account.get()).into();
    let body = credit["body"].as_object_mut().expect("a body");
    body.remove("asset");
    body.remove("reason");
    let mut balance = record_json(&records[index.checked_add(1).expect("an index")]);
    balance["account"] = credit["account"].clone();
    balance["body"]["asset"] = asset.into();
    balance["body"]["available"] = available.into();
    vec![credit, balance]
}

#[tokio::test]
async fn a_rehearsal_journal_enforces_deposit_day() {
    let records = super::pilot_eth_journal(2);
    let (_, book) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("the regtest and anvil rehearsal journal replays whole with its balances");
    let l = book.ledgers.as_ref().expect("custody");
    assert!(
        l.is_pilot_rules(),
        "a rehearsal journal keeps the pilot rules"
    );
    let (a, b) = (AccountId::new(0xa001), AccountId::new(0xa002));
    let funds = |account| book.engine.funds(account);
    assert_eq!(
        (
            funds(a).btc_available,
            funds(a).usdt_available,
            funds(b).usdt_available
        ),
        (80_000, 65_000_000, 30_000_000),
        "the line checker's seat balances"
    );
    assert_eq!(
        (
            l.house(Asset::Btc),
            l.suspense(Asset::Btc),
            l.suspense(Asset::Usdt)
        ),
        (-1_410, 10_000, 10_000_000),
        "the line checker's house and suspense"
    );
    assert_eq!(
        l.deposit_daily,
        BTreeMap::from([
            ((a, Asset::Btc), (20_779, 100_000)),
            ((a, Asset::Usdt), (20_779, 5_000_000)),
            ((b, Asset::Usdt), (20_778, 30_000_000)),
        ]),
        "the line checker's deposit_daily"
    );
    let over_a_1 = index_of(&records, "deposit_suspense", "\"amount\":\"5000000\"");
    let over_a_2 = index_of(&records, "deposit_suspense", "\"amount\":\"10000000\"");
    let btc_over = index_of(&records, "deposit_suspense", "BTC/bitcoin-regtest");
    for (what, index, asset, available) in [
        ("the 5 USDT arrival credited", over_a_1, "USDT", "105000000"),
        (
            "the 10 USDT arrival after the removal credited",
            over_a_2,
            "USDT",
            "70000000",
        ),
        (
            "the 10,000-satoshi arrival credited",
            btc_over,
            "BTC",
            "110000",
        ),
    ] {
        let planted = rehearsal_rebuilt(
            &records,
            index,
            &credited_instead(&records, index, a, asset, available),
        );
        let refused = crate::replay::replay(&planted, &mut Free)
            .await
            .expect_err(what);
        assert!(
            refused
                .to_string()
                .contains("a deposit record that does not carry its classified disposition"),
            "{what}: {refused}"
        );
    }
}
