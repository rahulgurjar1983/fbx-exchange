#![doc = "Mainnet pilot record shapes."]

use fbx_journal::Record;
use serde_json::{Value, json};

const PILOT: [&str; 10] = [
    "pilot_account_enrolled",
    "owner_wallet_added",
    "owner_wallet_removed",
    "owner_wallet_confirmed",
    "attempt_authorized",
    "attempt_resolved",
    "rail_paused",
    "rail_resumed",
    "rail_closing",
    "funding_stop",
];
const AMENDED: [&str; 4] = [
    "deposit_credited",
    "deposit_suspense",
    "withdrawal_prepared",
    "house_address",
];

fn lines() -> Vec<Value> {
    let doc: Value =
        serde_json::from_str(include_str!("record_lines_mainnet.json")).expect("fixture");
    doc["journals"]
        .as_array()
        .expect("journals")
        .iter()
        .flat_map(|journal| journal["lines"].as_array().expect("lines"))
        .map(|line| {
            serde_json::from_str(line["line"].as_str().expect("line")).expect("record JSON")
        })
        .collect()
}

fn encoded(record: &Value) -> String {
    serde_json::to_string(record).expect("JSON")
}

fn assert_round_trip(kinds: &[&str]) {
    let mut seen = std::collections::BTreeSet::new();
    for value in lines() {
        let kind = value["kind"].as_str().expect("kind");
        if kinds.contains(&kind) {
            let text = encoded(&value);
            let record = Record::parse_line(&text).unwrap_or_else(|e| panic!("{kind}: {e}"));
            assert_eq!(record.to_line().expect("encode"), text, "{kind}");
            seen.insert(kind.to_owned());
        }
    }
    for kind in kinds {
        assert!(seen.contains(*kind), "missing {kind} fixture");
    }
}

#[test]
fn pilot_kinds_round_trip_the_mainnet_lines() {
    assert_round_trip(&PILOT);
}

#[test]
fn mainnet_amended_bodies_round_trip() {
    assert_round_trip(&AMENDED);
}

#[test]
fn pilot_fields_reject_invalid_shapes() {
    for value in lines().into_iter().filter(|v| {
        PILOT.contains(&v["kind"].as_str().expect("kind"))
            || AMENDED.contains(&v["kind"].as_str().expect("kind"))
    }) {
        let kind = value["kind"].as_str().expect("kind");
        let body = value["body"].as_object().expect("body");
        for key in body.keys() {
            if (["deposit_credited", "deposit_suspense"].contains(&kind) && key == "origin")
                || (kind == "withdrawal_prepared" && key == "fence")
            {
                continue;
            }
            if kind == "house_address" && key == "index" {
                let mut old = value.clone();
                old["body"].as_object_mut().expect("body").remove(key);
                Record::parse_line(&encoded(&old)).expect(
                    "a house address without index is spec 1m's form: the grammar reads it, the writer refuses it",
                );
                continue;
            }
            let mut bad = value.clone();
            bad["body"].as_object_mut().expect("body").remove(key);
            assert!(
                Record::parse_line(&encoded(&bad)).is_err(),
                "{kind} missing {key}"
            );
        }
        let mut bad = value.clone();
        bad["body"]["extra"] = json!(true);
        assert!(
            Record::parse_line(&encoded(&bad)).is_err(),
            "{kind} extra field"
        );
    }
    for (kind, key, bad) in [
        ("attempt_authorized", "fence", json!(0)),
        ("attempt_authorized", "inputs_or_nonce", json!([])),
        ("attempt_resolved", "outcome", json!("unknown")),
        ("pilot_account_enrolled", "seat", json!("guest")),
        ("rail_paused", "cause", json!("unknown")),
        ("funding_stop", "on", json!(1)),
        ("deposit_credited", "origin", json!([])),
        ("withdrawal_prepared", "fence", json!(0)),
    ] {
        let mut value = lines()
            .into_iter()
            .find(|v| v["kind"] == kind)
            .expect("kind fixture");
        value["body"][key] = bad;
        assert!(
            Record::parse_line(&encoded(&value)).is_err(),
            "{kind} invalid {key}"
        );
    }
    let mut authorization = lines()
        .into_iter()
        .find(|v| v["kind"] == "attempt_authorized")
        .expect("authorization");
    let outpoint = authorization["body"]["inputs_or_nonce"][0].clone();
    authorization["body"]["inputs_or_nonce"] = json!([outpoint, outpoint]);
    assert!(
        Record::parse_line(&encoded(&authorization)).is_err(),
        "duplicate outpoint"
    );
    authorization["body"]["inputs_or_nonce"] =
        json!([{ "txid": "00".repeat(32), "vout": 4_294_967_296_u64 }]);
    assert!(
        Record::parse_line(&encoded(&authorization)).is_err(),
        "oversized vout"
    );
    let mut signed = lines()
        .into_iter()
        .find(|v| v["kind"] == "owner_wallet_added")
        .expect("wallet");
    signed["body"]["operators"][0]["extra"] = json!(true);
    assert!(
        Record::parse_line(&encoded(&signed)).is_err(),
        "extra signature field"
    );
    let mut deposit = lines()
        .into_iter()
        .find(|v| v["kind"] == "deposit_credited")
        .expect("deposit");
    deposit["body"]["origin"] = json!([null, null]);
    assert!(
        Record::parse_line(&encoded(&deposit)).is_err(),
        "duplicate null origin"
    );
    deposit["body"]["origin"] = json!([null]);
    Record::parse_line(&encoded(&deposit)).expect("a null origin is structurally valid");
}

#[test]
fn format_one_rejects_pilot_kinds() {
    for mut value in lines()
        .into_iter()
        .filter(|v| PILOT.contains(&v["kind"].as_str().expect("kind")))
    {
        let kind = value["kind"].as_str().expect("kind").to_owned();
        Record::parse_line(&encoded(&value))
            .unwrap_or_else(|e| panic!("{kind}'s format-2 line is refused: {e}"));
        value["fmt"] = json!(1);
        let error =
            Record::parse_line(&encoded(&value)).expect_err(&format!("format 1 accepts {kind}"));
        assert!(
            error
                .to_string()
                .contains("a format-2 kind in a format-1 record"),
            "{kind}: the refusal names the format rule: {error}"
        );
    }
}
