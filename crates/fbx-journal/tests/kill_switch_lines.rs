#![doc = "Plan 1zt slice 0: the lines of the three kill switches and the halted skip."]

use fbx_journal::{Generation, KillSwitch, OperatorKey, Record};
use serde_json::{Value, json};

fn doc() -> Value {
    serde_json::from_str(include_str!("record_lines_kill_switches.json")).expect("fixture")
}

fn journal(name: &str) -> Vec<Value> {
    doc()["journals"]
        .as_array()
        .expect("journals")
        .iter()
        .find(|j| j["name"] == name)
        .unwrap_or_else(|| panic!("no journal {name}"))["lines"]
        .as_array()
        .expect("lines")
        .clone()
}

fn record_named(journal_name: &str, seq: u64) -> Value {
    journal(journal_name)
        .iter()
        .map(|line| {
            serde_json::from_str::<Value>(line["line"].as_str().expect("line")).expect("JSON")
        })
        .find(|record| record["seq"] == seq)
        .unwrap_or_else(|| panic!("no record {seq}"))
}

fn refusal(record: &Value) -> String {
    let text = serde_json::to_string(record).expect("JSON");
    match Record::parse_line(&text) {
        Ok(r) => panic!("taken: {}", r.to_line().expect("line")),
        Err(e) => e.to_string(),
    }
}

fn parses(record: &Value) -> Record {
    let text = serde_json::to_string(record).expect("JSON");
    let parsed = Record::parse_line(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
    assert_eq!(parsed.to_line().expect("encode"), text);
    parsed
}

fn operators() -> [OperatorKey; 2] {
    let launch: Value = serde_json::from_str(
        journal("mainnet_switches")[0]["line"]
            .as_str()
            .expect("line"),
    )
    .expect("JSON");
    let keys: Vec<OperatorKey> = launch["body"]["operators"]
        .as_array()
        .expect("operators")
        .iter()
        .map(|k| k.as_str().expect("key").parse().expect("a key"))
        .collect();
    [keys[0], keys[1]]
}

#[test]
fn kill_switch_lines_round_trip_exactly_and_name_their_switch() {
    let mut kinds = std::collections::BTreeSet::new();
    for j in doc()["journals"].as_array().expect("journals") {
        if j["name"] == "rehearsal_profile" {
            let launch = j["lines"][0]["line"].as_str().expect("line");
            let refused = Record::parse_line(launch).expect_err("a profile launch");
            assert!(
                refused.to_string().contains(
                    "a certification profile launch, which Rust reads from plan 1zt slice 1"
                ),
                "the profile's launch is refused by its own reason: {refused}"
            );
            continue;
        }
        for line in j["lines"].as_array().expect("lines") {
            let text = line["line"].as_str().expect("line");
            let record = Record::parse_line(text).unwrap_or_else(|e| panic!("{text}: {e}"));
            assert_eq!(record.to_line().expect("encode"), text);
            assert_eq!(
                record.hash().expect("hash").to_string(),
                line["hash"].as_str().expect("hash")
            );
            let value: Value = serde_json::from_str(text).expect("JSON");
            kinds.insert(value["kind"].as_str().expect("kind").to_owned());
            if let fbx_journal::Body::Custody(event) = &record.body
                && let Some(switch) = event.kill_switch()
            {
                let switch = switch.expect("a switch record reads");
                assert_eq!(switch.switch.kind(), value["kind"].as_str().expect("kind"));
                assert_eq!(switch.on, value["body"]["on"] == json!(true));
                assert_eq!(switch.stop.is_none(), switch.on);
            }
        }
    }
    for kind in [
        "market_halt",
        "deposits_stop",
        "withdrawals_stop",
        "seal_skipped",
    ] {
        assert!(kinds.contains(kind), "the vectors hold a {kind}");
    }
    assert_eq!(
        KillSwitch::ALL.map(KillSwitch::kind),
        ["market_halt", "deposits_stop", "withdrawals_stop"]
    );
}

#[test]
fn each_switch_signature_binds_its_tag_the_launch_and_the_generation() {
    let lines = journal("mainnet_switches");
    let launch = Record::parse_line(lines[0]["line"].as_str().expect("line")).expect("launch");
    let hash = launch.hash().expect("hash");
    let keys = operators();
    let mut checked = 0_u32;
    for line in &lines {
        let record = Record::parse_line(line["line"].as_str().expect("line")).expect("record");
        let fbx_journal::Body::Custody(event) = &record.body else {
            continue;
        };
        if event.kill_switch().is_none() {
            continue;
        }
        let generation = record.position.generation();
        event
            .verify_mainnet_operators(&keys, hash, generation)
            .expect("the vector's signature verifies");
        let other = Generation::new(generation.get() ^ 1);
        let stale = event
            .verify_mainnet_operators(&keys, hash, other)
            .expect_err("a signature over another generation");
        assert!(
            stale.to_string().contains("invalid operator signature"),
            "{stale}"
        );
        let mut other_hash = hash.to_string();
        other_hash.replace_range(
            0..1,
            if other_hash.starts_with('0') {
                "1"
            } else {
                "0"
            },
        );
        let foreign = event
            .verify_mainnet_operators(&keys, other_hash.parse().expect("a hash"), generation)
            .expect_err("a signature for another journal's launch");
        assert!(
            foreign.to_string().contains("invalid operator signature"),
            "{foreign}"
        );
        checked = checked.checked_add(1).expect("a count");
    }
    assert!(checked >= 8, "{checked} switch records checked");
    let stop = record_named("mainnet_switches", 6);
    let mut as_halt = stop.clone();
    as_halt["kind"] = json!("market_halt");
    as_halt["body"]
        .as_object_mut()
        .expect("body")
        .remove("rail");
    as_halt["body"]["book"] = json!("BTC-USDT");
    let halt = parses(&as_halt);
    let fbx_journal::Body::Custody(event) = &halt.body else {
        panic!("custody")
    };
    let refused = event
        .verify_mainnet_operators(&keys, hash, halt.position.generation())
        .expect_err("a deposits stop's signature read as a market halt's");
    assert!(
        refused.to_string().contains("invalid operator signature"),
        "{refused}"
    );
}

#[test]
fn a_stop_carries_one_signature_and_a_resume_two_rising_and_its_stop_shape() {
    let stop = record_named("mainnet_switches", 3);
    let resume = record_named("mainnet_switches", 4);
    parses(&stop);
    parses(&resume);
    let mut two = stop.clone();
    two["body"]["operators"] = resume["body"]["operators"].clone();
    assert!(refusal(&two).contains("a stop carries one operator's signature and a resume both"));
    let mut one = resume.clone();
    one["body"]["operators"] = stop["body"]["operators"].clone();
    assert!(refusal(&one).contains("a stop carries one operator's signature and a resume both"));
    let mut twice = resume.clone();
    let first = resume["body"]["operators"][0].clone();
    twice["body"]["operators"] = json!([first, first]);
    assert!(refusal(&twice).contains("by operator rising and differing"));
    let mut falling = resume.clone();
    falling["body"]["operators"] = json!([
        resume["body"]["operators"][1],
        resume["body"]["operators"][0]
    ]);
    assert!(refusal(&falling).contains("by operator rising and differing"));
    let mut stop_with_stop = stop.clone();
    stop_with_stop["body"]["stop"] = resume["body"]["stop"].clone();
    assert!(
        refusal(&stop_with_stop).contains("a stop's stop is null and a resume's is a position")
    );
    let mut resume_without = resume.clone();
    resume_without["body"]["stop"] = Value::Null;
    assert!(
        refusal(&resume_without).contains("a stop's stop is null and a resume's is a position")
    );
    let mut seq_zero = resume.clone();
    seq_zero["body"]["stop"]["seq"] = json!(0);
    assert!(refusal(&seq_zero).contains("stop seq"));
    let mut upper = resume.clone();
    upper["body"]["stop"]["gen"] = json!("A".repeat(32));
    assert!(refusal(&upper).contains("not 32 lowercase hex digits"));
    let mut missing = stop.clone();
    missing["body"]
        .as_object_mut()
        .expect("body")
        .remove("stop");
    assert!(refusal(&missing).contains("does not re-encode to itself"));
    let mut extra = stop.clone();
    extra["body"]["rail"] = json!("BTC/bitcoin");
    assert!(refusal(&extra).contains("invalid pilot body"));
    let mut nonce = stop;
    nonce["body"]["nonce"] = json!("0".repeat(31));
    assert!(refusal(&nonce).contains("not 32 lowercase hex digits"));
}

#[test]
fn market_halted_is_a_record_format_2_skip_reason() {
    let skip = journal("rehearsal_switches")
        .iter()
        .map(|line| {
            serde_json::from_str::<Value>(line["line"].as_str().expect("line")).expect("JSON")
        })
        .find(|record| record["kind"] == "seal_skipped")
        .expect("a halted skip");
    assert_eq!(skip["body"]["reason"], "market_halted");
    parses(&skip);
    let mut format_1 = skip;
    format_1["fmt"] = json!(1);
    assert!(refusal(&format_1).contains("market_halted is a record format 2 skip reason"));
    let mut unknown = format_1;
    unknown["fmt"] = json!(2);
    unknown["body"]["reason"] = json!("halted");
    assert!(refusal(&unknown).contains("unknown seal skip reason"));
}

#[test]
fn a_switch_names_the_whole_pilot_as_its_scope_and_signs_it() {
    let halt = record_named("mainnet_switches", 3);
    let stop = record_named("mainnet_switches", 6);
    assert_eq!(halt["body"]["book"], "BTC-USDT");
    assert_eq!(stop["body"]["rail"], Value::Null);
    let mut other_book = halt.clone();
    other_book["body"]["book"] = json!("ETH-USDT");
    assert!(refusal(&other_book).contains("market_halt's book is the one listed book"));
    let mut no_book = halt.clone();
    no_book["body"]["book"] = Value::Null;
    assert!(refusal(&no_book).contains("invalid pilot body"));
    let mut without_book = halt;
    without_book["body"]
        .as_object_mut()
        .expect("body")
        .remove("book");
    assert!(refusal(&without_book).contains("invalid pilot body"));
    let mut one_rail = stop.clone();
    one_rail["body"]["rail"] = json!("BTC/bitcoin");
    assert!(
        refusal(&one_rail).contains("a deposits or withdrawals switch's rail is null, every rail")
    );
    let mut no_rail_id = stop.clone();
    no_rail_id["body"]["rail"] = json!("nowhere");
    assert!(refusal(&no_rail_id).contains("rail"));
    let mut without_rail = stop.clone();
    without_rail["body"]
        .as_object_mut()
        .expect("body")
        .remove("rail");
    assert!(refusal(&without_rail).contains("does not re-encode to itself"));
    let mut with_book = stop.clone();
    with_book["body"]["book"] = json!("BTC-USDT");
    assert!(refusal(&with_book).contains("invalid pilot body"));
    let record = parses(&stop);
    let fbx_journal::Body::Custody(event) = &record.body else {
        panic!("custody")
    };
    let launch = Record::parse_line(
        journal("mainnet_switches")[0]["line"]
            .as_str()
            .expect("line"),
    )
    .expect("launch");
    let message = String::from_utf8(
        event
            .mainnet_signed_message(launch.hash().expect("hash"), record.position.generation())
            .expect("signed bytes"),
    )
    .expect("ASCII");
    assert!(
        message.starts_with("fbx-deposits-stop-v1") && message.contains(r#""rail":null"#),
        "the signed bytes carry the scope: {message}"
    );
}
