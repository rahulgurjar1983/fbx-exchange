//! Record format 2, Done-when step 2: lines. Every kind of section 4 and the changed format-1
//! kinds parse, re-encode and hash exactly as their vectors, and every breach of section 4's
//! fields, types and grammars is refused.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use fbx_core::AccountId;
use fbx_journal::{
    AMOUNT_BOUND, Asset, Body, Checkpoint, CustodyEvent, Generation, Record, RecordFormat, Segment,
    SegmentKey, Stop, walk,
};
use serde_json::{Value, json};

const TWO_53: u64 = 1 << 53;
const USER: &str = "00000000000000000000000000000011";
const BTC_HOUSE: &str = "ff010000000000000000000000425443";
const BTC_SUSPENSE: &str = "ff020000000000000000000000425443";
const USDT_HOUSE: &str = "ff010000000000000000000055534454";
const CARRIED: &str = "ff3a00000000000000000000000000aa";
const SEGMENT: &str = "9b8a7c6d5e4f30211203f4e5d6c7b8a9";

#[derive(Clone)]
struct Line {
    line: String,
    hash: String,
}

fn journals() -> Vec<Vec<Line>> {
    static JOURNALS: OnceLock<Vec<Vec<Line>>> = OnceLock::new();
    JOURNALS.get_or_init(read_journals).clone()
}

fn read_journals() -> Vec<Vec<Line>> {
    let doc: Value = serde_json::from_str(include_str!("record_lines_format2.json"))
        .expect("the format-2 vectors parse");
    doc["journals"]
        .as_array()
        .expect("journals")
        .iter()
        .map(|j| {
            j["lines"]
                .as_array()
                .expect("lines")
                .iter()
                .map(|l| Line {
                    line: l["line"].as_str().expect("a line").to_owned(),
                    hash: l["hash"].as_str().expect("a hash").to_owned(),
                })
                .collect()
        })
        .collect()
}

fn value(line: &str) -> Value {
    serde_json::from_str(line).expect("JSON")
}

fn line_of(v: &Value) -> String {
    serde_json::to_string(v).expect("encodes")
}

fn planted(line: &str, change: impl FnOnce(&mut Value)) -> String {
    let mut v = value(line);
    change(&mut v);
    line_of(&v)
}

fn upgraded() -> Vec<String> {
    journals()
        .swap_remove(0)
        .into_iter()
        .map(|l| l.line)
        .collect()
}

fn launch_2() -> String {
    journals()[1][0].line.clone()
}

fn at(seq: usize) -> String {
    let line = upgraded()[seq - 1].clone();
    assert_eq!(value(&line)["seq"], json!(seq), "vector {seq}");
    line
}

fn set(seq: usize, pointer: &str, to: Value) -> String {
    planted(&at(seq), |v| {
        *v.pointer_mut(pointer).expect("a field") = to;
    })
}

fn kind_of(line: &str) -> String {
    value(line)["kind"].as_str().expect("a kind").to_owned()
}

#[test]
fn every_format_2_line_parses_re_encodes_and_hashes_as_published() {
    for journal in journals() {
        for l in journal {
            let record = Record::parse_line(&l.line)
                .unwrap_or_else(|e| panic!("{} refused: {e}", kind_of(&l.line)));
            assert_eq!(record.to_line().expect("encodes"), l.line);
            assert_eq!(record.hash().expect("hashes").to_string(), l.hash);
        }
    }
}

fn pointers(v: &Value, at: &str, out: &mut Vec<String>) {
    out.push(at.to_owned());
    match v {
        Value::Object(map) => {
            for (k, item) in map {
                pointers(item, &format!("{at}/{k}"), out);
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                pointers(item, &format!("{at}/{i}"), out);
            }
        }
        _ => {}
    }
}

fn object_at<'a>(v: &'a mut Value, p: &str) -> &'a mut serde_json::Map<String, Value> {
    v.pointer_mut(p)
        .and_then(Value::as_object_mut)
        .expect("an object")
}

fn breaches(line: &str) -> Vec<(String, String)> {
    let v = value(line);
    let mut all = Vec::new();
    pointers(&v["body"], "/body", &mut all);
    let mut out = Vec::new();
    for p in all {
        if let Some(map) = v.pointer(&p).and_then(Value::as_object) {
            out.push((
                format!("{p} with an extra field"),
                planted(line, |w| {
                    object_at(w, &p).insert("zz".to_owned(), json!(1));
                }),
            ));
            for k in map.keys() {
                out.push((
                    format!("{p} without {k}"),
                    planted(line, |w| {
                        object_at(w, &p).remove(k);
                    }),
                ));
            }
        }
        if p != "/body" {
            out.push((
                format!("{p} as a boolean"),
                planted(line, |w| {
                    *w.pointer_mut(&p).expect("a node") = json!(true);
                }),
            ));
        }
    }
    out
}

#[test]
fn a_missing_extra_or_wrongly_typed_field_is_refused_in_every_kind() {
    let lines = upgraded();
    let mut kinds = BTreeMap::new();
    for line in &lines[2..] {
        kinds.entry(kind_of(line)).or_insert_with(|| line.clone());
    }
    kinds.insert("launch".to_owned(), launch_2());
    kinds.insert("withdrawal_prepared without change".to_owned(), at(59));
    kinds.insert("withdrawal_broadcast refused".to_owned(), at(37));
    kinds.insert("balance of a ledger".to_owned(), at(5));
    let mut taken = Vec::new();
    for (kind, line) in &kinds {
        Record::parse_line(line).unwrap_or_else(|e| panic!("{kind}'s vector refused: {e}"));
        for (name, bad) in breaches(line) {
            if Record::parse_line(&bad).is_ok() {
                taken.push(format!("{kind}: {name}"));
            }
        }
    }
    assert!(taken.is_empty(), "taken: {taken:#?}");
}

fn limits_breaches() -> Vec<(&'static str, String)> {
    vec![
        (
            "a ceiling written 01",
            set(82, "/body/limits/BTC/ceiling", json!("01")),
        ),
        (
            "a ceiling of 0",
            set(82, "/body/limits/ETH/ceiling", json!("0")),
        ),
        (
            "a ceiling above its hard maximum",
            set(
                82,
                "/body/limits/USDT/ceiling",
                json!("1000000000000000001"),
            ),
        ),
        (
            "a day above its ceiling",
            set(82, "/body/limits/USDT/day", json!("1000000000001")),
        ),
        (
            "a null day for BTC",
            set(82, "/body/limits/BTC/day", Value::Null),
        ),
        ("a day for ETH", set(82, "/body/limits/ETH/day", json!("1"))),
        (
            "an ETH entry without its null day",
            planted(&at(82), |v| {
                object_at(v, "/body/limits/ETH").remove("day");
            }),
        ),
        (
            "a BTC entry without its net",
            planted(&at(82), |v| {
                object_at(v, "/body/limits/BTC").remove("net");
            }),
        ),
        (
            "a TRX entry without its exchange_day",
            planted(&at(82), |v| {
                object_at(v, "/body/limits/TRX").remove("exchange_day");
            }),
        ),
        ("a net for ETH", set(82, "/body/limits/ETH/net", json!("1"))),
        (
            "an exchange_day for TRX",
            set(82, "/body/limits/TRX/exchange_day", json!("1")),
        ),
        (
            "a net above its hard maximum",
            set(82, "/body/limits/USDT/net", json!("1000000000000000001")),
        ),
        (
            "an exchange_day written 02",
            set(82, "/body/limits/USDT/exchange_day", json!("02")),
        ),
        (
            "a BTC entry with a fifth field",
            planted(&at(82), |v| {
                object_at(v, "/body/limits/BTC").insert("hour".to_owned(), json!("1"));
            }),
        ),
        (
            "a limits map without TRX",
            planted(&at(82), |v| {
                object_at(v, "/body/limits").remove("TRX");
            }),
        ),
        (
            "a limits map with a fifth asset",
            planted(&at(82), |v| {
                object_at(v, "/body/limits")
                    .insert("XRP".to_owned(), json!({"ceiling": "1", "day": null}));
            }),
        ),
        (
            "a limits_changed with an account",
            set(82, "/account", json!(USER)),
        ),
    ]
}

fn scalar_breaches() -> Vec<(&'static str, String)> {
    let dashed = json!("bcrt1q-depositaddressforaccount11xxxxxxx");
    vec![
        (
            "an address of 19 characters",
            set(14, "/body/address", json!("a".repeat(19))),
        ),
        (
            "an address of 129 characters",
            set(14, "/body/address", json!("a".repeat(129))),
        ),
        (
            "an address with -",
            set(14, "/body/address", dashed.clone()),
        ),
        (
            "an identity's to with -",
            set(15, "/body/identity/to", dashed),
        ),
        (
            "a token address of 19 characters",
            set(
                25,
                "/body/identity/token",
                json!("0x".to_owned() + &"e".repeat(17)),
            ),
        ),
        (
            "a rail outside format 2's list",
            set(14, "/body/rail", json!("BTC/bitcoin-mainnet")),
        ),
        (
            "a tx of odd length",
            set(33, "/body/tx", json!("02000000a")),
        ),
        (
            "a tx over 2^20 characters",
            set(33, "/body/tx", json!("ab".repeat((1 << 19) + 1))),
        ),
        ("an empty tx", set(33, "/body/tx", json!(""))),
        (
            "a tx in upper case",
            set(33, "/body/tx", json!("02000000AB")),
        ),
        (
            "a block height of -1",
            set(15, "/body/block/height", json!(-1)),
        ),
        (
            "a block height of 2^53",
            set(15, "/body/block/height", json!(TWO_53)),
        ),
        (
            "a block hash of 63 hex",
            set(15, "/body/block/hash", json!("0".repeat(63))),
        ),
        ("an occurrence of 0", set(15, "/body/occurrence", json!(0))),
        (
            "an occurrence of 2^53",
            set(15, "/body/occurrence", json!(TWO_53)),
        ),
        ("an attempt of 0", set(35, "/body/attempt", json!(0))),
        (
            "an attempt of 2^53",
            set(35, "/body/attempt", json!(TWO_53)),
        ),
        ("an id of 0", set(31, "/body/id", json!(0))),
        ("an id of 2^53", set(31, "/body/id", json!(TWO_53))),
        (
            "a client_id of 2^53",
            set(27, "/body/client_id", json!(TWO_53)),
        ),
        ("a client_id of -1", set(27, "/body/client_id", json!(-1))),
        (
            "a withdrawal fee other than \"0\"",
            set(27, "/body/fee", json!("1")),
        ),
        (
            "an amount with a leading zero",
            set(27, "/body/amount", json!("030000")),
        ),
        (
            "an amount as a number",
            set(27, "/body/amount", json!(30_000)),
        ),
    ]
}

fn enum_and_text_breaches() -> Vec<(&'static str, String)> {
    vec![
        ("an unknown kind", set(14, "/kind", json!("deposit_lost"))),
        (
            "an unknown broadcast result",
            set(34, "/body/result", json!("lost")),
        ),
        (
            "an unknown suspense reason",
            set(20, "/body/reason", json!("dust")),
        ),
        (
            "an unknown adjustment reason",
            set(4, "/body/reason", json!("fee")),
        ),
        (
            "an unknown attempt kind",
            set(33, "/body/kind", json!("replace")),
        ),
        (
            "an unknown feed",
            set(67, "/body/feed", json!("withdrawals")),
        ),
        (
            "a reason text with broadcast",
            set(34, "/body/reason", json!("insufficient fee")),
        ),
        (
            "a reason text with unknown",
            set(38, "/body/reason", json!("timeout")),
        ),
        (
            "a refused broadcast's reason of 1,025 code points",
            set(37, "/body/reason", json!("a".repeat(1025))),
        ),
        (
            "an empty refused broadcast reason",
            set(37, "/body/reason", json!("")),
        ),
        (
            "evidence with a control character",
            set(22, "/body/evidence", json!("line\nbreak")),
        ),
        (
            "evidence of 1,025 code points",
            set(4, "/body/evidence", json!("é".repeat(1025))),
        ),
        (
            "an identity with k -1",
            set(15, "/body/identity/k", json!(-1)),
        ),
        (
            "an identity with a 63-hex txid",
            set(15, "/body/identity/txid", json!("8".repeat(63))),
        ),
        (
            "an identity with a network not its rail's",
            set(15, "/body/identity/network", json!("bitcoin-testnet4")),
        ),
        (
            "a suspense identity with a network not its rail's",
            set(20, "/body/identity/network", json!("ethereum-anvil")),
        ),
        (
            "an identity amount with a sign",
            set(15, "/body/identity/amount", json!("-50000")),
        ),
        (
            "a suspense_credited operator of 63 hex",
            set(22, "/body/operator", json!("7".repeat(63))),
        ),
        (
            "a nonce of 31 hex",
            set(4, "/body/nonce", json!("6".repeat(31))),
        ),
        (
            "a house_adjusted signature of 127 hex",
            set(4, "/body/operators/0/signature", json!("a".repeat(127))),
        ),
        (
            "a house_adjusted operator of 63 hex",
            set(4, "/body/operators/0/operator", json!("0".repeat(63))),
        ),
        (
            "an expiry that is not a journal time",
            set(33, "/body/expiry", json!("2026-11-05T00:10:01Z")),
        ),
        ("a change of -1", set(33, "/body/change", json!(-1))),
    ]
}

fn signed_and_balance_breaches() -> Vec<(&'static str, String)> {
    vec![
        (
            "a signed decimal \"-0\"",
            set(68, "/body/difference", json!("-0")),
        ),
        ("an owed of \"-0\"", set(68, "/body/owed", json!("-0"))),
        (
            "a signed decimal \"+1\"",
            set(4, "/body/amount", json!("+1")),
        ),
        (
            "a signed decimal \"-01\"",
            set(10, "/body/available", json!("-01")),
        ),
        (
            "a user balance naming ETH",
            set(10, "/body/asset", json!("ETH")),
        ),
        (
            "a user balance naming TRX",
            set(10, "/body/asset", json!("TRX")),
        ),
        (
            "a format-2 BTC reserve in part lots",
            set(10, "/body/reserved", json!("12345")),
        ),
        ("a ledger balance holding", set(5, "/body/held", json!("1"))),
        (
            "a ledger balance naming the book",
            set(5, "/body/book", json!("BTC-USDT")),
        ),
        (
            "a ledger balance of another asset than its id's",
            set(5, "/body/asset", json!("USDT")),
        ),
        (
            "a segment of 19 digits",
            set(
                80,
                "/body/segment",
                json!(format!("{SEGMENT}/0000000000000000078")),
            ),
        ),
        (
            "a segment of 21 digits",
            set(
                80,
                "/body/segment",
                json!(format!("{SEGMENT}/000000000000000000078")),
            ),
        ),
        (
            "a segment in upper-case hex",
            set(
                80,
                "/body/segment",
                json!(format!("{}/00000000000000000078", SEGMENT.to_uppercase())),
            ),
        ),
        (
            "a segment_confirmed last at seq 0",
            set(80, "/body/last/seq", json!(0)),
        ),
        (
            "a clock_error_ns of -1",
            set(80, "/body/clock_error_ns", json!(-1)),
        ),
        (
            "a clock_error_ns of 2^53",
            set(80, "/body/clock_error_ns", json!(TWO_53)),
        ),
        (
            "a reconciliation cut at seq 0",
            set(68, "/body/cut/seq", json!(0)),
        ),
    ]
}

fn operators(line: &str, pick: impl FnOnce(&Value, &Value) -> Value) -> String {
    planted(line, |v| {
        let (a, b) = (
            v["body"]["operators"][0].clone(),
            v["body"]["operators"][1].clone(),
        );
        v["body"]["operators"] = pick(&a, &b);
    })
}

fn swapped(seq: usize, field: &str, second: impl FnOnce(&mut Value)) -> String {
    planted(&at(seq), |v| {
        let first = v["body"][field][0].clone();
        let mut other = first.clone();
        second(&mut other);
        v["body"][field] = json!([other, first]);
    })
}

fn identity_pair(seq: usize) -> (Value, Value) {
    let one = value(&at(seq))["body"]["identity"].clone();
    let mut two = one.clone();
    two["k"] = json!(1);
    (one, two)
}

fn array_breaches() -> Vec<(&'static str, String)> {
    let launch = launch_2();
    let (in_one, in_two) = identity_pair(15);
    let (foreign_one, foreign_two) = identity_pair(25);
    vec![
        (
            "a launch with one operator",
            operators(&launch, |a, _| json!([a])),
        ),
        (
            "a launch with three operators",
            operators(&launch, |a, b| json!([a, b, "f".repeat(64)])),
        ),
        (
            "a launch with two equal operators",
            operators(&launch, |a, _| json!([a, a])),
        ),
        (
            "a launch with an unsorted pair",
            operators(&launch, |a, b| json!([b, a])),
        ),
        (
            "a launch with an operator key of 63 hex",
            operators(&launch, |_, b| json!(["0".repeat(63), b])),
        ),
        (
            "a house_adjusted with one operator",
            operators(&at(4), |a, _| json!([a])),
        ),
        (
            "a house_adjusted with three operators",
            operators(&at(4), |a, b| json!([a, b, b])),
        ),
        (
            "a house_adjusted with two equal operators",
            operators(&at(4), |a, _| json!([a, a])),
        ),
        (
            "a house_adjusted with an unsorted pair",
            operators(&at(4), |a, b| json!([b, a])),
        ),
        (
            "a proof out of attempt order",
            swapped(61, "proof", |p| p["attempt"] = json!(2)),
        ),
        (
            "a proof naming an attempt twice",
            swapped(61, "proof", |_| {}),
        ),
        (
            "a proof with empty spenders",
            set(61, "/body/proof/0/spenders", json!([])),
        ),
        ("an empty proof", set(61, "/body/proof", json!([]))),
        (
            "spenders out of txid order",
            planted(&at(61), |v| {
                let a = v["body"]["proof"][0]["spenders"][0].clone();
                let mut b = a.clone();
                b["txid"] = json!("0".repeat(64));
                v["body"]["proof"][0]["spenders"] = json!([a, b]);
            }),
        ),
        (
            "a reconciliation's final_unjournaled_out out of order",
            planted(&at(68), |v| {
                let out = v["body"]["final_unjournaled_out"].clone();
                v["body"]["final_unjournaled_out"] = json!([out[1], out[0]]);
            }),
        ),
        (
            "a reconciliation's final_unjournaled_in out of order",
            set(68, "/body/final_unjournaled_in", json!([in_two, in_one])),
        ),
        (
            "a reconciliation's foreign out of order",
            set(68, "/body/foreign", json!([foreign_two, foreign_one])),
        ),
        (
            "a reconciliation's heights out of order",
            swapped(68, "heights", |h| h["rail"] = json!("BTC/bitcoin-testnet4")),
        ),
        (
            "a reconciliation naming one rail twice in heights",
            swapped(68, "heights", |_| {}),
        ),
    ]
}

fn account_breaches() -> Vec<(&'static str, String)> {
    vec![
        (
            "a segment_confirmed naming an account",
            set(80, "/account", json!(USER)),
        ),
        (
            "a custody_cursor naming an account",
            set(67, "/account", json!(USER)),
        ),
        (
            "a reconciliation naming an account",
            set(68, "/account", json!(USER)),
        ),
        (
            "a foreign_received naming an account",
            set(25, "/account", json!(USER)),
        ),
        (
            "a deposit_address naming no account",
            set(14, "/account", Value::Null),
        ),
        (
            "a deposit_credited to a ledger",
            set(15, "/account", json!(BTC_HOUSE)),
        ),
        (
            "a withdrawal_requested from a ledger",
            set(27, "/account", json!(BTC_SUSPENSE)),
        ),
        (
            "a house_adjusted on a user",
            set(4, "/account", json!(USER)),
        ),
        (
            "a house_adjusted on another asset's house",
            set(4, "/account", json!(USDT_HOUSE)),
        ),
        (
            "a house_address on the suspense",
            set(17, "/account", json!(BTC_SUSPENSE)),
        ),
        ("a house_funded on a user", set(18, "/account", json!(USER))),
        (
            "a deposit_suspense on the house",
            set(20, "/account", json!(BTC_HOUSE)),
        ),
        (
            "a house_address whose asset is not its rail's",
            planted(&at(17), |v| {
                v["body"]["asset"] = json!("USDT");
                v["account"] = json!(USDT_HOUSE);
            }),
        ),
        (
            "a house_funded whose asset is not its rail's",
            planted(&at(18), |v| {
                v["body"]["asset"] = json!("USDT");
                v["account"] = json!(USDT_HOUSE);
            }),
        ),
        (
            "a deposit_address on a gas asset's rail",
            set(14, "/body/rail", json!("ETH/ethereum-anvil")),
        ),
        (
            "a withdrawal_requested on a gas asset's rail",
            set(27, "/body/rail", json!("ETH/ethereum-anvil")),
        ),
        (
            "a format-2 kind in a format-1 record",
            set(14, "/fmt", json!(1)),
        ),
        (
            "a format-2 balance in a format-1 record",
            set(10, "/fmt", json!(1)),
        ),
        (
            "a frozen rejection in a format-1 record",
            set(77, "/fmt", json!(1)),
        ),
        (
            "a price_range rejection in a format-1 record",
            set(91, "/fmt", json!(1)),
        ),
        (
            "a value_too_large rejection in a format-1 record",
            set(92, "/fmt", json!(1)),
        ),
    ]
}

const MARKET: &str = "/body/markets/BTC-USDT";

fn market(key: &str, to: Value) -> String {
    set(83, &format!("{MARKET}/{key}"), to)
}

fn markets_breaches() -> Vec<(&'static str, String)> {
    vec![
        ("max_lots 0", market("max_lots", json!(0))),
        ("max_lots 10,000,001", market("max_lots", json!(10_000_001))),
        ("max_open 0", market("max_open", json!(0))),
        ("max_open 201", market("max_open", json!(201))),
        ("min_price 0", market("min_price", json!(0))),
        (
            "min_price above max_price",
            market("min_price", json!(11_000_001)),
        ),
        (
            "max_price 10,000,000,001",
            market("max_price", json!(10_000_000_001_u64)),
        ),
        ("max_value 0", market("max_value", json!("0"))),
        ("max_value written 01", market("max_value", json!("01"))),
        (
            "max_value 10^14 + 1",
            market("max_value", json!("100000000000001")),
        ),
        (
            "an integer max_value",
            market("max_value", json!(500_000_000)),
        ),
        (
            "an entry without max_open",
            planted(&at(83), |v| {
                object_at(v, MARKET).remove("max_open");
            }),
        ),
        (
            "an entry with a sixth key",
            planted(&at(83), |v| {
                object_at(v, MARKET).insert("min_lots".to_owned(), json!(1));
            }),
        ),
        (
            "a second book",
            planted(&at(83), |v| {
                let entry = v["body"]["markets"]["BTC-USDT"].clone();
                object_at(v, "/body/markets").insert("ETH-USDT".to_owned(), entry);
            }),
        ),
        (
            "no BTC-USDT",
            planted(&at(83), |v| {
                let entry = v["body"]["markets"]["BTC-USDT"].clone();
                v["body"]["markets"] = json!({"ETH-USDT": entry});
            }),
        ),
        (
            "a limits_changed without markets",
            planted(&at(83), |v| {
                object_at(v, "/body").remove("markets");
            }),
        ),
    ]
}

#[test]
fn every_breach_of_section_4s_grammars_is_refused() {
    let bases = [
        4, 5, 10, 14, 15, 17, 18, 20, 22, 25, 27, 31, 33, 34, 35, 37, 38, 61, 67, 68, 77, 80, 82,
        83, 89, 90, 91, 92,
    ];
    for base in bases.map(at).into_iter().chain([launch_2()]) {
        Record::parse_line(&base)
            .unwrap_or_else(|e| panic!("the vector {} refused: {e}", kind_of(&base)));
    }
    let taken: Vec<_> = scalar_breaches()
        .into_iter()
        .chain(enum_and_text_breaches())
        .chain(signed_and_balance_breaches())
        .chain(array_breaches())
        .chain(account_breaches())
        .chain(limits_breaches())
        .chain(markets_breaches())
        .filter(|(_, line)| Record::parse_line(line).is_ok())
        .map(|(name, _)| name)
        .collect();
    assert!(taken.is_empty(), "taken: {taken:#?}");
}

fn edges() -> Vec<(&'static str, String)> {
    let (one, two) = identity_pair(15);
    vec![
        ("a client_id of 0", set(27, "/body/client_id", json!(0))),
        (
            "an address of 20 characters",
            set(14, "/body/address", json!("A".repeat(20))),
        ),
        (
            "an address of 128 characters",
            set(14, "/body/address", json!("z9".repeat(64))),
        ),
        (
            "a tx of 2^20 characters",
            set(33, "/body/tx", json!("ab".repeat(1 << 19))),
        ),
        ("a tx of 2 characters", set(33, "/body/tx", json!("ab"))),
        (
            "a block height of 0",
            set(15, "/body/block/height", json!(0)),
        ),
        (
            "a block height of 2^53 - 1",
            set(15, "/body/block/height", json!(TWO_53 - 1)),
        ),
        (
            "an occurrence of 2^53 - 1",
            set(15, "/body/occurrence", json!(TWO_53 - 1)),
        ),
        (
            "an identity k of 2^53 - 1",
            set(15, "/body/identity/k", json!(TWO_53 - 1)),
        ),
        (
            "an amount of 2^64 - 1",
            set(27, "/body/amount", json!("18446744073709551615")),
        ),
        (
            "a signed available of -(2^64 - 1)",
            set(10, "/body/available", json!("-18446744073709551615")),
        ),
        (
            "a BTC available in part lots",
            set(10, "/body/available", json!("12345")),
        ),
        (
            "a refused broadcast's reason of 1,024 code points",
            set(37, "/body/reason", json!("é".repeat(1024))),
        ),
        (
            "an expiry at a journal time",
            set(33, "/body/expiry", json!("2026-11-05T00:20:00.000000Z")),
        ),
        ("a change of 0", set(33, "/body/change", json!(0))),
        (
            "a reconciliation with a negative difference",
            set(68, "/body/difference", json!("-7")),
        ),
        (
            "a reconciliation with a negative owed",
            set(68, "/body/owed", json!("-7")),
        ),
        (
            "identities by canonical JSON",
            set(68, "/body/final_unjournaled_in", json!([one, two])),
        ),
        (
            "a clock_error_ns of 0",
            set(80, "/body/clock_error_ns", json!(0)),
        ),
    ]
}

fn limits_edges() -> Vec<(&'static str, String)> {
    vec![
        ("a day of 0", set(82, "/body/limits/USDT/day", json!("0"))),
        (
            "a day equal to its ceiling",
            set(82, "/body/limits/USDT/day", json!("1000000000000")),
        ),
        (
            "a ceiling at its hard maximum",
            set(
                82,
                "/body/limits/USDT/ceiling",
                json!("1000000000000000000"),
            ),
        ),
        (
            "a ceiling equal to the largest minimum",
            set(
                82,
                "/body/limits/USDT",
                json!({"ceiling": "1000000", "day": "1000000", "exchange_day": null, "net": null}),
            ),
        ),
        (
            "a net at its hard maximum",
            set(82, "/body/limits/BTC/net", json!("2100000000000000")),
        ),
        (
            "an exchange_day and a net of 0",
            set(
                82,
                "/body/limits/USDT",
                json!({"ceiling": "1000000000000", "day": "0", "exchange_day": "0", "net": "0"}),
            ),
        ),
        (
            "no net and no exchange_day",
            set(
                82,
                "/body/limits/USDT",
                json!({"ceiling": "1000000000000", "day": "1000000000", "exchange_day": null, "net": null}),
            ),
        ),
    ]
}

#[test]
fn values_at_the_edges_of_section_4s_grammars_are_taken_and_re_encode() {
    for (name, line) in edges().into_iter().chain(limits_edges()) {
        let record = Record::parse_line(&line).unwrap_or_else(|e| panic!("{name} refused: {e}"));
        assert_eq!(record.to_line().expect("encodes"), line, "{name}");
    }
}

#[test]
fn amounts_reach_2_126_and_identity_amounts_2_256_minus_1_and_no_further() {
    for (name, line) in [
        (
            "an amount of 2^126",
            set(
                27,
                "/body/amount",
                json!("85070591730234615865843651857942052864"),
            ),
        ),
        (
            "a signed available of -2^126",
            set(
                10,
                "/body/available",
                json!("-85070591730234615865843651857942052864"),
            ),
        ),
        (
            "a held of 2^126",
            set(
                10,
                "/body/held",
                json!("85070591730234615865843651857942052864"),
            ),
        ),
        (
            "an identity amount of 2^256 - 1",
            set(
                15,
                "/body/identity/amount",
                json!(
                    "115792089237316195423570985008687907853269984665640564039457584007913129639935"
                ),
            ),
        ),
    ] {
        let record = Record::parse_line(&line).unwrap_or_else(|e| panic!("{name} refused: {e}"));
        assert_eq!(record.to_line().expect("encodes"), line, "{name}");
    }
    for (name, line) in [
        (
            "an amount above 2^126",
            set(
                27,
                "/body/amount",
                json!("85070591730234615865843651857942052865"),
            ),
        ),
        (
            "a signed available below -2^126",
            set(
                10,
                "/body/available",
                json!("-85070591730234615865843651857942052865"),
            ),
        ),
        (
            "a held above 2^126",
            set(
                10,
                "/body/held",
                json!("85070591730234615865843651857942052865"),
            ),
        ),
        (
            "an identity amount of 2^256",
            set(
                15,
                "/body/identity/amount",
                json!(
                    "115792089237316195423570985008687907853269984665640564039457584007913129639936"
                ),
            ),
        ),
    ] {
        assert!(Record::parse_line(&line).is_err(), "{name} taken");
    }
}

#[test]
fn a_record_built_past_the_bounds_is_not_written_so_the_writer_never_makes_what_replay_refuses() {
    let past = AMOUNT_BOUND + 1;
    let built = |seq: usize, change: &dyn Fn(&mut Body)| {
        let mut record = Record::parse_line(&at(seq)).expect("the vector parses");
        record.to_line().expect("the vector writes");
        change(&mut record.body);
        record
    };
    let cases: Vec<(&str, Record)> = vec![
        (
            "a balance holding past 2^126",
            built(10, &|b| {
                if let Body::CustodyBalance(balance) = b {
                    balance.held = past;
                }
            }),
        ),
        (
            "a balance reserving past 2^126",
            built(10, &|b| {
                if let Body::CustodyBalance(balance) = b {
                    balance.reserved = past - past % 10_000 + 10_000;
                }
            }),
        ),
        (
            "an identity amount of 2^256",
            built(15, &|b| {
                if let Body::Custody(CustodyEvent::DepositCredited { identity, .. }) = b {
                    identity.amount = num_bigint::BigUint::from(1u8) << 256u32;
                }
            }),
        ),
        (
            "a withdrawal of past 2^126",
            built(27, &|b| {
                if let Body::Custody(CustodyEvent::WithdrawalRequested { amount, .. }) = b {
                    *amount = past;
                }
            }),
        ),
        (
            "a reconciliation holding past 2^126",
            built(68, &|b| {
                if let Body::Custody(CustodyEvent::Reconciliation { holdings, .. }) = b {
                    *holdings = past;
                }
            }),
        ),
    ];
    let written: Vec<_> = cases
        .into_iter()
        .filter(|(_, record)| record.to_line().is_ok())
        .map(|(name, _)| name)
        .collect();
    assert!(written.is_empty(), "written: {written:#?}");
}

fn store(records: &[Record]) -> BTreeMap<SegmentKey, Vec<u8>> {
    let mut runs: Vec<Vec<Record>> = Vec::new();
    for r in records {
        let starts = matches!(
            r.body,
            Body::Launch { .. } | Body::FormatUpgrade { .. } | Body::RegionLossRecovery { .. }
        );
        match runs.last_mut() {
            Some(run)
                if !starts
                    && run.last().map(|l| l.position.generation())
                        == Some(r.position.generation()) =>
            {
                run.push(r.clone());
            }
            _ => runs.push(vec![r.clone()]),
        }
    }
    runs.iter()
        .map(|rs| {
            let s = Segment::cut(rs).expect("cut");
            (s.key(), s.bytes().to_vec())
        })
        .collect()
}

fn rechained(lines: &[String]) -> Vec<Record> {
    let mut out: Vec<Record> = Vec::new();
    for line in lines {
        let mut v = value(line);
        if let Some(prev) = out.last() {
            v["prev"] = json!(prev.hash().expect("hashes").to_string());
        }
        out.push(Record::parse_line(&line_of(&v)).expect("a rechained line parses"));
    }
    out
}

fn launch_generation(lines: &[String]) -> Generation {
    Record::parse_line(&lines[0])
        .expect("parses")
        .position
        .generation()
}

fn on_testnet4(v: &mut Value) {
    v["body"]["rail"] = json!("BTC/bitcoin-testnet4");
    if v["body"].get("identity").is_some() {
        v["body"]["identity"]["network"] = json!("bitcoin-testnet4");
    }
}

#[test]
fn the_walk_takes_the_whole_upgraded_journal_and_refuses_a_rail_outside_its_rails() {
    let lines = upgraded();
    let records = rechained(&lines);
    let from = Checkpoint::before_launch(launch_generation(&lines));
    let w = walk(&store(&records), from, None);
    assert_eq!(w.stop, Stop::End);
    assert_eq!(w.records, records);

    let mut cases: Vec<(&str, Vec<String>)> = Vec::new();
    for (seq, name) in [
        (14, "a deposit_address"),
        (15, "a deposit_credited"),
        (27, "a withdrawal_requested"),
        (67, "a custody_cursor"),
    ] {
        let mut outside = lines.clone();
        outside[seq - 1] = planted(&lines[seq - 1], on_testnet4);
        cases.push((name, outside));
    }
    let mut heights = lines.clone();
    heights[67] = planted(&lines[67], |v| {
        let one = v["body"]["heights"][0].clone();
        let mut two = one.clone();
        two["rail"] = json!("BTC/bitcoin-testnet4");
        v["body"]["heights"] = json!([one, two]);
    });
    cases.push(("a reconciliation's height", heights));
    for (name, outside) in cases {
        let w = walk(&store(&rechained(&outside)), from, None);
        assert!(
            matches!(w.stop, Stop::Mismatch(_)),
            "{name} on a rail outside the journal's rails: {:?}",
            w.stop
        );
    }
}

#[test]
fn only_section_3s_ids_are_ledgers_and_a_format_1_account_starting_ff_stays_a_user() {
    let refused = [
        (
            "a format-2 account_opened starting ff",
            set(8, "/account", json!(CARRIED)),
        ),
        (
            "a format-2 account_opened of a ledger id",
            set(8, "/account", json!(BTC_HOUSE)),
        ),
        (
            "an order_accepted on a ledger id",
            set(73, "/account", json!(BTC_HOUSE)),
        ),
        (
            "an order_rejected on a ledger id",
            set(77, "/account", json!(BTC_SUSPENSE)),
        ),
        (
            "a faucet_credit to a ledger id",
            set(9, "/account", json!(BTC_HOUSE)),
        ),
    ];
    let taken: Vec<_> = refused
        .iter()
        .filter(|(_, line)| Record::parse_line(line).is_ok())
        .map(|(name, _)| *name)
        .collect();
    assert!(taken.is_empty(), "taken: {taken:#?}");
    for (name, line) in [
        (
            "a carried user's deposit_address",
            set(14, "/account", json!(CARRIED)),
        ),
        (
            "a carried user's withdrawal_requested",
            set(27, "/account", json!(CARRIED)),
        ),
        (
            "a carried user's BTC balance",
            set(10, "/account", json!(CARRIED)),
        ),
        (
            "a carried user's order_accepted",
            set(73, "/account", json!(CARRIED)),
        ),
    ] {
        Record::parse_line(&line).unwrap_or_else(|e| panic!("{name} refused: {e}"));
    }
}

#[test]
fn a_format_1_balance_of_a_gas_asset_is_refused_when_written() {
    let launch = Record::parse_line(&upgraded()[0]).expect("the format-1 launch");
    let balance = |asset| Record {
        position: launch.position,
        format: RecordFormat::One,
        time: launch.time,
        account: Some(AccountId::new(0x11)),
        prev: launch.prev,
        body: Body::Balance {
            asset,
            available: 0,
            reserved: 0,
            book: false,
        },
    };
    balance(Asset::Btc)
        .to_line()
        .expect("the same balance of BTC is written");
    for asset in [Asset::Eth, Asset::Trx] {
        balance(asset)
            .to_line()
            .expect_err("a format-1 balance of a gas asset is not written");
    }
}

#[test]
fn key_records_require_canonical_scopes_and_networks() {
    let line = upgraded()
        .into_iter()
        .find(|line| kind_of(line) == "key_created")
        .expect("a key creation vector");
    Record::parse_line(&line).expect("the canonical key creation parses");
    for (field, bad) in [
        ("permissions", json!(["trade"])),
        ("permissions", json!(["trade", "read"])),
        ("permissions", json!(["read", "read"])),
        ("permissions", json!(["read", "unknown"])),
        ("permissions", json!(["read", "withdraw"])),
        ("ip_ranges", json!(["192.0.2.1/24"])),
        ("ip_ranges", json!(["2001:0db8::/32"])),
        ("ip_ranges", json!(["192.0.2.0/24", "192.0.2.0/24"])),
    ] {
        let bad_line = planted(&line, |v| {
            v["body"][field] = bad;
            if field == "permissions" {
                v["body"]["ip_ranges"] = json!([]);
            }
        });
        assert!(Record::parse_line(&bad_line).is_err(), "{bad_line}");
    }
}

#[test]
fn an_ipv4_mapped_key_range_is_canonical_only_in_dotted_form_as_the_oracle_writes_it() {
    let line = upgraded()
        .into_iter()
        .find(|line| kind_of(line) == "key_created")
        .expect("a key creation vector");
    let with = |range: &str| {
        planted(&line, |v| {
            v["body"]["ip_ranges"] = json!([range]);
        })
    };
    Record::parse_line(&with("::ffff:1.2.3.4/128")).expect("the dotted form is canonical");
    Record::parse_line(&with("::ffff:102:304/128")).expect_err("the hex form is not canonical");
    assert!(fbx_journal::canonical_ip_range("::ffff:1.2.3.4/128"));
    assert!(!fbx_journal::canonical_ip_range("::ffff:102:304/128"));
}
