#![doc = "Mainnet operator signatures."]

use ed25519_dalek::{Signer, SigningKey};
use fbx_journal::{Body, CustodyEvent, Generation, OperatorKey, Record};
use serde_json::Value;

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, byte| {
        write!(out, "{byte:02x}").expect("write");
        out
    })
}

fn vectors() -> Vec<Record> {
    let doc: Value =
        serde_json::from_str(include_str!("record_lines_mainnet.json")).expect("fixture");
    doc["journals"][0]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|line| Record::parse_line(line["line"].as_str().expect("line")).expect("record"))
        .collect()
}

fn signed(record: &Record) -> Option<&CustodyEvent> {
    let Body::Custody(event) = &record.body else {
        return None;
    };
    let value: Value = serde_json::from_str(&record.to_line().expect("line")).expect("json");
    value["body"].get("operators").map(|_| event)
}

fn setup() -> (Vec<Record>, [OperatorKey; 2]) {
    let records = vectors();
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &records[0].body
    else {
        panic!("launch")
    };
    let keys = *terms.operators();
    (records, keys)
}

#[test]
fn pilot_signatures_bind_kind_launch_and_generation() {
    let (records, keys) = setup();
    let launch = records[0].hash().expect("hash");
    let mut kinds = std::collections::BTreeSet::new();
    for record in &records {
        if let Some(event) = signed(record) {
            let value: Value =
                serde_json::from_str(&record.to_line().expect("line")).expect("json");
            let verify = |launch, generation| match record.account {
                Some(account) if value["kind"] == "deposit_address" => {
                    event.verify_seat_operators(&keys, launch, generation, account)
                }
                _ => event.verify_mainnet_operators(&keys, launch, generation),
            };
            verify(launch, record.position.generation()).expect("published signature");
            if value["body"]["operators"]
                .as_array()
                .is_some_and(|operators| !operators.is_empty())
            {
                kinds.insert(value["kind"].as_str().expect("a kind").to_owned());
                verify(fbx_journal::RecordHash::ZERO, record.position.generation())
                    .expect_err("launch bound");
                verify(launch, Generation::new(0)).expect_err("generation bound");
                if value["kind"] == "deposit_address" {
                    let account = record.account.expect("a seat");
                    event
                        .verify_seat_operators(
                            &keys,
                            launch,
                            record.position.generation(),
                            fbx_core::AccountId::new(account.get().wrapping_add(1)),
                        )
                        .expect_err("account bound");
                    event
                        .verify_mainnet_operators(&keys, launch, record.position.generation())
                        .expect_err("a seat address is verified only with its account");
                }
            }
        }
    }
    assert_eq!(
        kinds,
        std::collections::BTreeSet::from(
            [
                "pilot_account_enrolled",
                "owner_wallet_added",
                "owner_wallet_removed",
                "owner_wallet_confirmed",
                "attempt_resolved",
                "rail_paused",
                "rail_resumed",
                "rail_closing",
                "house_address",
                "house_adjusted",
                "limits_changed",
                "deposit_address",
            ]
            .map(str::to_owned)
        ),
        "the signed kinds the fixture carries"
    );
    let resumed = records
        .iter()
        .find(|r| {
            r.to_line()
                .expect("line")
                .contains("\"kind\":\"rail_resumed\"")
        })
        .expect("resume");
    let mut changed: Value = serde_json::from_str(&resumed.to_line().expect("line")).expect("json");
    changed["kind"] = Value::String("rail_closing".to_owned());
    let changed = Record::parse_line(&changed.to_string()).expect("same shape");
    signed(&changed)
        .expect("signed")
        .verify_mainnet_operators(&keys, launch, changed.position.generation())
        .expect_err("kind bound");
}

#[test]
fn rail_pause_checks_its_cause_and_signers() {
    let (records, keys) = setup();
    let launch = records[0].hash().expect("hash");
    let pause = records
        .iter()
        .find(|r| {
            r.to_line()
                .expect("line")
                .contains("\"kind\":\"rail_paused\"")
        })
        .expect("pause");
    signed(pause)
        .expect("signed body")
        .verify_mainnet_operators(&keys, launch, pause.position.generation())
        .expect("service pause");
    let mut value: Value = serde_json::from_str(&pause.to_line().expect("line")).expect("json");
    value["body"]["cause"] = Value::String("operator".to_owned());
    let changed = Record::parse_line(&value.to_string()).expect("shape");
    signed(&changed)
        .expect("body")
        .verify_mainnet_operators(&keys, launch, changed.position.generation())
        .expect_err("operator pause requires a signature");
    let doc: Value =
        serde_json::from_str(include_str!("record_lines_mainnet.json")).expect("fixture");
    let secret = doc["operator_secrets"][0].as_str().expect("secret");
    let mut bytes = [0_u8; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        let offset = i.checked_mul(2).expect("offset");
        *byte = u8::from_str_radix(
            secret
                .get(offset..offset.checked_add(2).expect("end"))
                .expect("hex"),
            16,
        )
        .expect("byte");
    }
    let signing = SigningKey::from_bytes(&bytes);
    let message = signed(&changed)
        .expect("body")
        .mainnet_signed_message(launch, changed.position.generation())
        .expect("message");
    let signature = hex(&signing.sign(&message).to_bytes());
    let operator = OperatorKey::from_bytes(signing.verifying_key().to_bytes());
    value["body"]["operators"] =
        serde_json::json!([{ "operator": operator.to_string(), "signature": signature }]);
    let operator_pause = Record::parse_line(&value.to_string()).expect("operator pause");
    signed(&operator_pause)
        .expect("body")
        .verify_mainnet_operators(&keys, launch, operator_pause.position.generation())
        .expect("one operator signature");
    let outsider = SigningKey::from_bytes(&[42; 32]);
    value["body"]["operators"] = serde_json::json!([{ "operator": OperatorKey::from_bytes(outsider.verifying_key().to_bytes()).to_string(), "signature": hex(&outsider.sign(&message).to_bytes()) }]);
    let outsider_pause = Record::parse_line(&value.to_string()).expect("shape");
    signed(&outsider_pause)
        .expect("body")
        .verify_mainnet_operators(&keys, launch, outsider_pause.position.generation())
        .expect_err("unknown operator");
    value["body"]["cause"] = Value::String("node".to_owned());
    let service_pause = Record::parse_line(&value.to_string()).expect("service pause shape");
    signed(&service_pause)
        .expect("body")
        .verify_mainnet_operators(&keys, launch, service_pause.position.generation())
        .expect_err("service cannot carry signature");
}
