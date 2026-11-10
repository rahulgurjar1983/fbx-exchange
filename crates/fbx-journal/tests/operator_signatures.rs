//! Record format 2, section 4, "Operator signatures": a `house_adjusted` is taken only signed
//! by both of its generation's operator keys, each signature verifying under RFC 8032.

use fbx_journal::{Body, Custody, CustodyEvent, OperatorKey, OperatorSignature, Record};
use serde_json::Value;

fn lines() -> Vec<String> {
    let doc: Value = serde_json::from_str(include_str!("record_lines_format2.json"))
        .expect("the format-2 vectors parse");
    doc["journals"][0]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|l| l["line"].as_str().expect("a line").to_owned())
        .collect()
}

fn keys() -> [OperatorKey; 2] {
    match Record::parse_line(&lines()[2]).expect("the upgrade").body {
        Body::FormatUpgrade { custody, .. } => *custody.operators(),
        other => panic!("not the upgrade: {other:?}"),
    }
}

fn adjustment() -> CustodyEvent {
    match Record::parse_line(&lines()[3])
        .expect("a house_adjusted")
        .body
    {
        Body::Custody(event @ CustodyEvent::HouseAdjusted { .. }) => event,
        other => panic!("not a house_adjusted: {other:?}"),
    }
}

#[test]
fn the_published_adjustment_verifies_and_a_changed_one_does_not() {
    adjustment()
        .verify_operators(&keys())
        .expect("both operators signed the vector");
    let CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason,
        nonce,
        operators,
        ..
    } = adjustment()
    else {
        unreachable!("matched above")
    };
    let changed = CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason,
        nonce,
        evidence: "changed after signing".to_owned(),
        operators,
    };
    changed
        .verify_operators(&keys())
        .expect_err("a body changed after signing");
}

#[test]
fn a_key_that_is_not_the_canonical_encoding_of_its_point_signs_nothing() {
    let mut y_is_p_plus_1 = [0xff_u8; 32];
    y_is_p_plus_1[0] = 0xee;
    y_is_p_plus_1[31] = 0x7f;
    let mut negative_zero = y_is_p_plus_1;
    negative_zero[31] = 0xff;
    let mut identity = [0_u8; 32];
    identity[0] = 1;
    let mut signature = [0_u8; 64];
    signature[..32].copy_from_slice(&identity);
    let keys = [
        OperatorKey::from_bytes(y_is_p_plus_1),
        OperatorKey::from_bytes(negative_zero),
    ];
    let CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason,
        nonce,
        evidence,
        ..
    } = adjustment()
    else {
        unreachable!("matched above")
    };
    let forged = CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason,
        nonce,
        evidence,
        operators: keys.map(|operator| OperatorSignature {
            operator,
            signature,
        }),
    };
    forged
        .verify_operators(&keys)
        .expect_err("R = identity and S = 0 under a non-canonical identity key");
}

fn not_canonical() -> OperatorKey {
    let mut y_is_p_plus_1 = [0xff_u8; 32];
    y_is_p_plus_1[0] = 0xee;
    y_is_p_plus_1[31] = 0x7f;
    OperatorKey::from_bytes(y_is_p_plus_1)
}

#[test]
fn custody_terms_take_only_keys_that_are_canonical_ed25519_points() {
    let key = |b: u8| OperatorKey::from_bytes([b; 32]);
    Custody::new(vec![], [key(1), key(3)]).expect("two points");
    Custody::new(vec![], [key(1), key(2)]).expect_err("[2; 32] decodes to no point");
    Custody::new(vec![], [key(1), not_canonical()]).expect_err("y = p + 1 is not canonical");
    let upgrade = lines()[2].clone();
    let mut v: Value = serde_json::from_str(&upgrade).expect("JSON");
    v["body"]["operators"][1] = Value::String(not_canonical().to_string());
    let planted = serde_json::to_string(&v).expect("encodes");
    Record::parse_line(&upgrade).expect("the published upgrade");
    Record::parse_line(&planted).expect_err("an upgrade naming a key that can never sign");
}
