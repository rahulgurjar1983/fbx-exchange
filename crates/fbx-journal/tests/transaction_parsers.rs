#![doc = "Transaction parser tests."]

use fbx_journal::{bitcoin_transaction, ethereum_transaction};
use num_bigint::BigUint;
use serde_json::Value;

fn fixture(index: usize) -> (Vec<u8>, String) {
    let root: Value = serde_json::from_str(include_str!("record_lines_mainnet.json")).unwrap();
    let bodies: Vec<Value> = root["journals"][0]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| {
            let record: Value = serde_json::from_str(entry["line"].as_str().unwrap()).unwrap();
            (record["kind"] == "withdrawal_prepared").then(|| record["body"].clone())
        })
        .collect();
    let body = &bodies[index];
    let hex = body["tx"].as_str().unwrap();
    let bytes = hex
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    (bytes, body["txid"].as_str().unwrap().to_owned())
}

#[test]
fn bitcoin_txid_excludes_witness() {
    let (mut tx, expected) = fixture(0);
    let parsed = bitcoin_transaction(&tx).unwrap();
    assert_eq!(parsed.txid, expected);
    assert_eq!(parsed.inputs.len(), 1);
    assert_eq!(parsed.inputs[0].vout, 0);
    let mut legacy = tx.clone();
    legacy.drain(111..legacy.len() - 4);
    legacy.drain(4..6);
    assert_eq!(bitcoin_transaction(&legacy).unwrap().txid, expected);
    assert_eq!(
        parsed.outputs.iter().map(|o| o.value).collect::<Vec<_>>(),
        [20000, 8590]
    );
    let last = tx.len() - 5;
    tx[last] ^= 1;
    assert_eq!(bitcoin_transaction(&tx).unwrap().txid, expected);
}

#[test]
fn bitcoin_rejects_nonminimal_or_invalid_transactions() {
    let (tx, _) = fixture(0);
    let mut nonminimal = tx.clone();
    nonminimal.splice(6..7, [0xfd, 1, 0]);
    assert!(bitcoin_transaction(&nonminimal).is_none());
    let mut empty_witness = tx.clone();
    empty_witness.splice(111..empty_witness.len() - 4, [0]);
    assert!(bitcoin_transaction(&empty_witness).is_none());
    let mut excessive = tx.clone();
    excessive[49..57].copy_from_slice(&2_100_000_000_000_001u64.to_le_bytes());
    assert!(bitcoin_transaction(&excessive).is_none());
    let mut sum = tx.clone();
    sum[49..57].copy_from_slice(&2_100_000_000_000_000u64.to_le_bytes());
    assert!(bitcoin_transaction(&sum).is_none());
    assert!(bitcoin_transaction(&tx[..tx.len() - 1]).is_none());
}

#[test]
fn ethereum_txid_and_fee_match_signed_bytes() {
    let (tx, expected) = fixture(1);
    let parsed = ethereum_transaction(&tx).unwrap();
    assert_eq!(parsed.txid, expected);
    assert_eq!(parsed.fee, BigUint::from(2_400_000_000_000_000u64));
    assert_eq!(parsed.nonce, BigUint::from(0u8));
    assert_eq!(parsed.data.len(), 68);
    assert_eq!(&parsed.data[..4], &[0xa9, 0x05, 0x9c, 0xbb]);
    assert_eq!(parsed.value, BigUint::from(0u8));
    assert_eq!(parsed.gas_limit, BigUint::from(60000u32));
}

#[test]
fn ethereum_rejects_noncanonical_type_two_transactions() {
    let (tx, _) = fixture(1);
    let mut nonminimal = tx.clone();
    nonminimal.splice(3..4, [0x81, 1]);
    nonminimal[2] += 1;
    assert!(ethereum_transaction(&nonminimal).is_none());
    let mut chain = tx.clone();
    chain[3] = 2;
    assert!(ethereum_transaction(&chain).is_none());
    let mut gas = tx.clone();
    gas[17] = 0x51;
    gas[18] = 0xff;
    assert!(ethereum_transaction(&gas).is_none());
    let mut tip = tx.clone();
    tip.splice(5..10, [0x85, 0xff, 0xff, 0xff, 0xff, 0xff]);
    tip[2] += 1;
    assert!(ethereum_transaction(&tip).is_none());
    let mut access = tx.clone();
    access[111] = 0x80;
    assert!(ethereum_transaction(&access).is_none());
    let mut parity = tx.clone();
    parity[112] = 2;
    assert!(ethereum_transaction(&parity).is_none());
    let mut zero_r = tx.clone();
    zero_r[113] = 0x80;
    zero_r.drain(114..146);
    zero_r[2] -= 32;
    assert!(ethereum_transaction(&zero_r).is_none());
    let mut high_s = tx.clone();
    high_s[147..179].fill(0xff);
    assert!(ethereum_transaction(&high_s).is_none());
    let mut trailing = tx;
    trailing.push(0);
    assert!(ethereum_transaction(&trailing).is_none());
}
