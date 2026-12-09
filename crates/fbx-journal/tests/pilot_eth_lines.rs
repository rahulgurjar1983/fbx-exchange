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
