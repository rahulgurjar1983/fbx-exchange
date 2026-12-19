#![doc = "Plan 1zr slice S1: the pilot-rules lines of USDT on Ethereum."]

use fbx_journal::Record;
use serde_json::{Value, json};

fn doc() -> Value {
    serde_json::from_str(include_str!("record_lines_pilot_eth.json")).expect("fixture")
}

fn lines() -> Vec<(String, String)> {
    doc()["journals"]
        .as_array()
        .expect("journals")
        .iter()
        .flat_map(|journal| journal["lines"].as_array().expect("lines").clone())
        .map(|line| {
            (
                line["line"].as_str().expect("line").to_owned(),
                line["hash"].as_str().expect("hash").to_owned(),
            )
        })
        .collect()
}

fn record_of(kind: &str, journal: usize) -> Value {
    doc()["journals"][journal]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|line| {
            serde_json::from_str::<Value>(line["line"].as_str().expect("line")).expect("JSON")
        })
        .find(|record| record["kind"] == kind)
        .unwrap_or_else(|| panic!("no {kind}"))
}

fn round_trips(record: &Value) -> Result<String, String> {
    let text = serde_json::to_string(record).expect("JSON");
    let parsed = Record::parse_line(&text).map_err(|e| e.to_string())?;
    let again = parsed.to_line().map_err(|e| e.to_string())?;
    if again == text {
        Ok(again)
    } else {
        Err(format!("re-encoded as {again}"))
    }
}

#[test]
fn pilot_eth_lines_round_trip_exactly() {
    let mut kinds = std::collections::BTreeSet::new();
    for (line, hash) in lines() {
        let record = Record::parse_line(&line).unwrap_or_else(|e| panic!("{line}: {e}"));
        assert_eq!(record.to_line().expect("encode"), line);
        assert_eq!(record.hash().expect("hash").to_string(), hash);
        let value: Value = serde_json::from_str(&line).expect("JSON");
        kinds.insert(value["kind"].as_str().expect("kind").to_owned());
    }
    for kind in [
        "sweep_requested",
        "top_up_requested",
        "attempt_execution_failed",
        "deposit_address",
        "house_address",
        "withdrawal_completed",
        "attempt_resolved",
        "withdrawal_failed",
    ] {
        assert!(kinds.contains(kind), "no {kind} in the vectors");
    }
    let mut bitcoin = record_of("withdrawal_completed", 0);
    bitcoin["body"]["gas"] = Value::Null;
    round_trips(&bitcoin).expect("a completion whose gas is null keeps its null");
}

fn broken_lines() -> Vec<(&'static str, Value)> {
    vec![
        ("a sweep with an extra field", {
            let mut r = record_of("sweep_requested", 0);
            r["body"]["extra"] = json!(1);
            r
        }),
        ("a sweep of 0", {
            let mut r = record_of("sweep_requested", 0);
            r["body"]["amount"] = json!("0");
            r
        }),
        ("a sweep on the ETH rail", {
            let mut r = record_of("sweep_requested", 0);
            r["body"]["rail"] = json!("ETH/ethereum");
            r
        }),
        ("a top-up on the USDT rail", {
            let mut r = record_of("top_up_requested", 0);
            r["body"]["rail"] = json!("USDT/ethereum");
            r
        }),
        ("a failed execution whose fee is not its gas product", {
            let mut r = record_of("attempt_execution_failed", 0);
            r["body"]["network_fee"] = json!("1");
            r
        }),
        ("gas used below 21,000", {
            let mut r = record_of("attempt_execution_failed", 0);
            r["body"]["gas"]["used"] = json!("20999");
            r
        }),
        ("a completion whose fee is not its gas product", {
            let mut r = record_of("withdrawal_completed", 0);
            r["body"]["network_fee"] = json!("1");
            r
        }),
        ("a resolution without its network_fee", {
            let mut r = record_of("attempt_resolved", 0);
            r["body"]
                .as_object_mut()
                .expect("body")
                .remove("network_fee");
            r
        }),
        ("an index of 2^31", {
            let mut r = record_of("deposit_address", 0);
            r["body"]["index"] = json!(2_147_483_648_u64);
            r
        }),
        ("a seat address with one signature", {
            let mut r = record_of("deposit_address", 0);
            r["body"]["operators"]
                .as_array_mut()
                .expect("operators")
                .pop();
            r
        }),
        ("a seat address without its nonce", {
            let mut r = record_of("deposit_address", 0);
            r["body"].as_object_mut().expect("body").remove("nonce");
            r
        }),
        ("an Ethereum failure spender without gas", {
            let mut r = record_of("withdrawal_failed", 0);
            r["body"]["proof"][1]["spenders"][0]
                .as_object_mut()
                .expect("spender")
                .remove("gas");
            r
        }),
    ]
}

fn broken_accounts() -> Vec<(&'static str, Value)> {
    vec![
        ("a sweep naming a user account", {
            let mut r = record_of("sweep_requested", 0);
            r["account"] = json!("0000000000000000000000000000a001");
            r
        }),
        ("a top-up naming the USDT house", {
            let mut r = record_of("top_up_requested", 0);
            r["account"] = json!("ff010000000000000000000055534454");
            r
        }),
        ("a failure proof naming one attempt twice", {
            let mut r = record_of("withdrawal_failed", 0);
            let first = r["body"]["proof"][0].clone();
            r["body"]["proof"][1] = first;
            r
        }),
        ("a failure proof with no spenders", {
            let mut r = record_of("withdrawal_failed", 0);
            r["body"]["proof"][1]["spenders"] = json!([]);
            r
        }),
        ("a signed seat address on the gas rail", {
            let mut r = record_of("deposit_address", 0);
            r["body"]["rail"] = json!("ETH/ethereum");
            r
        }),
        ("an attempt naming the USDT suspense", {
            let mut r = record_of("withdrawal_completed", 0);
            r["account"] = json!("ff020000000000000000000055534454");
            r
        }),
    ]
}

#[test]
fn pilot_rules_lines_refuse_a_broken_grammar() {
    for kind in [
        "sweep_requested",
        "top_up_requested",
        "attempt_execution_failed",
        "withdrawal_completed",
        "attempt_resolved",
        "deposit_address",
        "withdrawal_failed",
    ] {
        round_trips(&record_of(kind, 0)).unwrap_or_else(|e| panic!("the {kind} control: {e}"));
    }
    for (what, record) in broken_lines().into_iter().chain(broken_accounts()) {
        assert!(round_trips(&record).is_err(), "{what} is taken");
    }
}

#[test]
fn rehearsal_launch_takes_only_its_rail_sets() {
    let rehearsal = record_of("launch", 1);
    round_trips(&rehearsal).expect("the Sepolia rehearsal launch");
    let mut anvil = rehearsal.clone();
    anvil["body"]["rails"] = json!([
        {"minimum": "10000", "rail": "BTC/bitcoin-regtest", "token": null},
        {"minimum": "0", "rail": "ETH/ethereum-anvil", "token": null},
        {"minimum": "1000000", "rail": "USDT/ethereum-anvil", "token": "0x5fbdb2315678afecb367f032d93f642f64180aa3"},
    ]);
    round_trips(&anvil).expect("the CI rehearsal set");
    let mut refused = Vec::new();
    let mut mainnet = record_of("launch", 0);
    mainnet["body"]["pilot_rules"] = json!(true);
    refused.push(("pilot_rules on the mainnet rails", mainnet));
    let mut extra = rehearsal.clone();
    extra["body"]["rails"]
        .as_array_mut()
        .expect("rails")
        .push(json!({"minimum": "0", "rail": "TRX/tron-nile", "token": null}));
    refused.push(("pilot_rules on the Sepolia set and a Tron rail", extra));
    let mut short = rehearsal.clone();
    short["body"]["rails"]
        .as_array_mut()
        .expect("rails")
        .remove(0);
    refused.push(("pilot_rules without the Bitcoin rail", short));
    let mut mixed = anvil.clone();
    mixed["body"]["rails"][0]["rail"] = json!("BTC/bitcoin-testnet4");
    refused.push(("pilot_rules on testnet4 with anvil", mixed));
    let mut false_value = rehearsal.clone();
    false_value["body"]["pilot_rules"] = json!(false);
    refused.push(("pilot_rules false", false_value));
    let mut text_value = rehearsal.clone();
    text_value["body"]["pilot_rules"] = json!("true");
    refused.push(("pilot_rules as text", text_value));
    let mut faucet = rehearsal.clone();
    faucet["body"]["faucet_assets"] = json!(["USDT"]);
    refused.push(("a rehearsal launch with a faucet", faucet));
    for (what, record) in refused {
        assert!(round_trips(&record).is_err(), "{what} is taken");
    }
    let text = serde_json::to_string(&rehearsal).expect("JSON");
    let fbx_journal::Body::Launch {
        custody: Some(terms),
        ..
    } = Record::parse_line(&text).expect("rehearsal").body
    else {
        panic!("a format-2 launch")
    };
    assert!(
        terms
            .with_faucet_assets(vec![fbx_journal::Asset::Usdt])
            .is_err(),
        "a rehearsal journal's terms take a faucet"
    );
}

const SOME_NOT_ALL: &str = "a limits map with deposit_day on some assets and not others";
const DEPOSIT_DAY_RULE: &str =
    "a deposit day that is null for a gas asset, or for BTC and USDT absent, or above the ceiling";
const NOT_DECIMAL: &str = "not a decimal string";

fn five_key_plants(record: &Value) -> Vec<(&'static str, Value, &'static str)> {
    let planted = |change: &dyn Fn(&mut Value)| {
        let mut r = record.clone();
        change(&mut r["body"]["limits"]);
        r
    };
    vec![
        (
            "a limits map with deposit_day on three assets of four",
            planted(&|l| {
                l["BTC"]
                    .as_object_mut()
                    .expect("asset")
                    .remove("deposit_day");
            }),
            SOME_NOT_ALL,
        ),
        (
            "a gas asset with a deposit_day",
            planted(&|l| l["ETH"]["deposit_day"] = json!("1")),
            DEPOSIT_DAY_RULE,
        ),
        (
            "a null deposit_day for USDT",
            planted(&|l| l["USDT"]["deposit_day"] = Value::Null),
            DEPOSIT_DAY_RULE,
        ),
        (
            "a deposit_day above its ceiling",
            planted(&|l| l["BTC"]["deposit_day"] = json!("2100000000000001")),
            DEPOSIT_DAY_RULE,
        ),
        (
            "a negative deposit_day",
            planted(&|l| l["BTC"]["deposit_day"] = json!("-1")),
            NOT_DECIMAL,
        ),
        (
            "a deposit_day with a leading zero",
            planted(&|l| l["BTC"]["deposit_day"] = json!("0180000")),
            NOT_DECIMAL,
        ),
        (
            "a deposit_day in exponent form",
            planted(&|l| l["BTC"]["deposit_day"] = json!("18e4")),
            NOT_DECIMAL,
        ),
        (
            "a deposit_day as a number",
            planted(&|l| l["BTC"]["deposit_day"] = json!(180_000)),
            "invalid type: integer",
        ),
    ]
}

#[test]
fn a_five_key_limits_map_is_read_and_written_exactly() {
    let launch = record_of("launch", 2);
    assert!(
        launch["body"]["limits"]["BTC"]["deposit_day"].is_string(),
        "the deposit_day journal launches with five keys"
    );
    let line = round_trips(&launch).expect("the five-key launch control");
    assert!(
        line.contains(r#""day":"1800000","deposit_day":"180000","exchange_day""#),
        "{line}"
    );
    assert!(
        line.contains(r#""deposit_day":null"#),
        "a gas asset's deposit_day is null: {line}"
    );
    let changed = record_of("limits_changed", 2);
    round_trips(&changed).expect("the five-key limits_changed control");
    for record in [&launch, &changed] {
        for (what, planted, refusal) in five_key_plants(record) {
            let text = serde_json::to_string(&planted).expect("JSON");
            let refused = Record::parse_line(&text).expect_err(what).to_string();
            assert!(refused.contains(refusal), "{what}: {refused}");
        }
    }
    let mainnet = record_of("launch", 0);
    assert!(
        mainnet["body"]["limits"]["BTC"]["deposit_day"].is_string(),
        "the mainnet vectors take five keys from plan 1zs's slice 15 part 2a"
    );
    round_trips(&mainnet).expect("the five-key mainnet launch control");
}

fn without_deposit_day(record: &Value) -> Value {
    let mut four = record.clone();
    for asset in ["BTC", "ETH", "TRX", "USDT"] {
        four["body"]["limits"][asset]
            .as_object_mut()
            .expect("asset")
            .remove("deposit_day");
    }
    four
}

#[test]
fn a_five_key_limits_map_exists_only_in_a_pilot_rules_journal() {
    let launch = record_of("launch", 2);
    round_trips(&launch).expect("the pilot-rules five-key control");
    let mut test_journal = without_deposit_day(&launch);
    test_journal["body"]
        .as_object_mut()
        .expect("body")
        .remove("pilot_rules");
    round_trips(&test_journal).expect("the four-key test journal launch control");
    let mut five_in_a_test_journal = launch.clone();
    five_in_a_test_journal["body"]
        .as_object_mut()
        .expect("body")
        .remove("pilot_rules");
    let refused = round_trips(&five_in_a_test_journal)
        .expect_err("a launch without pilot_rules takes deposit_day");
    assert!(
        refused.contains("exists only in a pilot-rules journal"),
        "{refused}"
    );
    let terms = |record: &Value| {
        serde_json::to_vec(&json!({
            "limits": record["body"]["limits"],
            "markets": record["body"]["markets"],
            "operators": record["body"]["operators"],
            "rails": record["body"]["rails"],
        }))
        .expect("terms")
    };
    fbx_journal::Custody::from_launch_terms(&terms(&test_journal))
        .expect("four-key launch terms control");
    let refused = fbx_journal::Custody::from_launch_terms(&terms(&five_in_a_test_journal))
        .expect_err("launch terms without pilot rules take deposit_day");
    assert!(
        refused
            .to_string()
            .contains("exists only in a pilot-rules journal"),
        "{refused}"
    );
}
