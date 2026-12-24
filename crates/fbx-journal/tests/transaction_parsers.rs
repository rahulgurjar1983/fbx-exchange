#![doc = "Transaction parser tests."]

use fbx_journal::{BitcoinShape, bitcoin_shape, bitcoin_transaction, ethereum_transaction};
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
    assert_eq!(
        parsed.inputs[0].txid,
        "276af67889ad6bca21a584cf9795bff67f58e383ab06bc2c06b1f58f6f068ad3"
    );
    assert_eq!(
        parsed.outputs[0].script,
        [
            0x00, 0x14, 0x94, 0x14, 0xa0, 0x47, 0xa6, 0x4f, 0xe7, 0x88, 0x86, 0xba, 0x97, 0x48,
            0x92, 0xa9, 0x81, 0xf6, 0x64, 0xb1, 0xd7, 0x63
        ]
    );
    assert_eq!(
        parsed.outputs[1].script,
        [
            0x00, 0x14, 0xf0, 0x24, 0xc7, 0x62, 0x6f, 0xee, 0x4b, 0x58, 0x83, 0xed, 0x67, 0x5d,
            0x6d, 0xdf, 0xbd, 0x5a, 0x58, 0xb4, 0x1b, 0x30
        ]
    );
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
    let mut boundary = tx.clone();
    boundary[49..57].copy_from_slice(&(2_100_000_000_000_000u64 - 8590).to_le_bytes());
    assert!(bitcoin_transaction(&boundary).is_some());
    let mut trailing = tx.clone();
    trailing.push(0);
    assert!(bitcoin_transaction(&trailing).is_none());
    assert!(bitcoin_transaction(&tx[..tx.len() - 1]).is_none());
}

#[test]
fn ethereum_txid_and_fee_match_signed_bytes() {
    let (tx, expected) = fixture(1);
    let parsed = ethereum_transaction(&tx).unwrap();
    assert_eq!(parsed.txid, expected);
    assert_eq!(parsed.fee, BigUint::from(2_400_000_000_000_000u64));
    assert_eq!(parsed.nonce, BigUint::from(0u8));
    assert_eq!(
        parsed.to,
        [
            0xda, 0xc1, 0x7f, 0x95, 0x8d, 0x2e, 0xe5, 0x23, 0xa2, 0x20, 0x62, 0x06, 0x99, 0x45,
            0x97, 0xc1, 0x3d, 0x83, 0x1e, 0xc7
        ]
    );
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
    let mut leading_zero = tx.clone();
    leading_zero.splice(4..5, [0x82, 0x00, 0x01]);
    leading_zero[2] += 2;
    assert!(ethereum_transaction(&leading_zero).is_none());
    let mut chain = tx.clone();
    chain[3] = 2;
    assert!(ethereum_transaction(&chain).is_none());
    let mut gas = tx.clone();
    gas[17] = 0x51;
    gas[18] = 0xff;
    assert!(ethereum_transaction(&gas).is_none());
    let mut gas_boundary = tx.clone();
    gas_boundary[17..19].copy_from_slice(&[0x52, 0x08]);
    assert!(ethereum_transaction(&gas_boundary).is_some());
    let mut equal_tip = tx.clone();
    equal_tip.splice(5..10, [0x85, 0x09, 0x50, 0x2f, 0x90, 0x00]);
    equal_tip[2] += 1;
    assert!(ethereum_transaction(&equal_tip).is_some());
    let mut tip = tx.clone();
    tip.splice(5..10, [0x85, 0xff, 0xff, 0xff, 0xff, 0xff]);
    tip[2] += 1;
    assert!(ethereum_transaction(&tip).is_none());
    let mut access = tx.clone();
    access[111] = 0x80;
    assert!(ethereum_transaction(&access).is_none());
    let mut nonempty_access = tx.clone();
    nonempty_access.splice(111..112, [0xc1, 0x80]);
    nonempty_access[2] += 1;
    assert!(ethereum_transaction(&nonempty_access).is_none());
    let mut parity = tx.clone();
    parity[112] = 2;
    assert!(ethereum_transaction(&parity).is_none());
    let mut zero_r = tx.clone();
    zero_r[113] = 0x80;
    zero_r.drain(114..146);
    zero_r[2] -= 32;
    assert!(ethereum_transaction(&zero_r).is_none());
    let mut high_s = tx.clone();
    let half_order = [
        0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0x5d, 0x57, 0x6e, 0x73, 0x57, 0xa4, 0x50, 0x1d, 0xdf, 0xe9, 0x2f, 0x46, 0x68, 0x1b,
        0x20, 0xa0,
    ];
    high_s[147..179].copy_from_slice(&half_order);
    assert!(ethereum_transaction(&high_s).is_some());
    high_s[178] += 1;
    assert!(ethereum_transaction(&high_s).is_none());
    let mut trailing = tx;
    trailing.push(0);
    assert!(ethereum_transaction(&trailing).is_none());
}

/// Plan 1zs section 2.5, B0: the house wallet's shape check takes the mainnet vectors' Bitcoin
/// preparation and reads nothing but one whole transaction, so a trailing or a missing byte is
/// refused by its own rule even where no earlier parse ran.
#[test]
fn the_house_wallet_shape_check_reads_only_one_whole_transaction() {
    let (tx, _) = fixture(0);
    assert_eq!(bitcoin_shape(&tx), Ok(()));
    let mut trailing = tx.clone();
    trailing.push(0);
    assert_eq!(bitcoin_shape(&trailing), Err(BitcoinShape::Whole));
    assert_eq!(bitcoin_shape(&tx[..tx.len() - 1]), Err(BitcoinShape::Whole));
    assert_eq!(
        BitcoinShape::Whole.rule(),
        "a Bitcoin preparation is one whole consensus-encoded transaction"
    );
}

/// A DER signature of the integers `r` and `s`, written as given, then `inside` within the
/// sequence after them, then `flag`.
fn der(r: &[u8], s: &[u8], inside: &[u8], flag: &[u8]) -> Vec<u8> {
    let mut body = vec![0x02, u8::try_from(r.len()).unwrap()];
    body.extend_from_slice(r);
    body.extend([0x02, u8::try_from(s.len()).unwrap()]);
    body.extend_from_slice(s);
    body.extend_from_slice(inside);
    let mut signature = vec![0x30, u8::try_from(body.len()).unwrap()];
    signature.extend(body);
    signature.extend_from_slice(flag);
    signature
}

/// The mainnet vectors' Bitcoin preparation with input 0's signature `signature`.
fn signed_with(signature: Vec<u8>) -> Vec<u8> {
    let (raw, _) = fixture(0);
    let mut tx = bitcoin::consensus::deserialize::<bitcoin::Transaction>(&raw).unwrap();
    let key = tx.input[0].witness.nth(1).unwrap().to_vec();
    tx.input[0].witness = bitcoin::Witness::from_slice(&[signature, key]);
    bitcoin::consensus::serialize(&tx)
}

/// Plan 1zs section 2.5, review round 1: each signature boundary of B7 and B8 is taken or refused
/// by its own rule, the same rows as the line checker's selftest, and a segwit marker with no input
/// is B0.
#[test]
fn the_house_wallet_shape_takes_and_refuses_each_signature_boundary() {
    let (raw, _) = fixture(0);
    let tx = bitcoin::consensus::deserialize::<bitcoin::Transaction>(&raw).unwrap();
    let vector = tx.input[0].witness.nth(0).unwrap().to_vec();
    let r_len = usize::from(vector[3]);
    let r = vector[4..4 + r_len].to_vec();
    let s = vector[6 + r_len..vector.len() - 1].to_vec();
    assert!(
        r[0] < 0x80 && s[0] < 0x80,
        "the vector's r and s need no padding"
    );
    let mut high_r = vec![0x00, 0x80];
    high_r.extend([0x11; 31]);
    let mut negative = vec![0x80];
    negative.extend([0x11; 31]);
    let mut padded_s = vec![0x00];
    padded_s.extend(&s);
    let half = BigUint::parse_bytes(
        b"7FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF5D576E7357A4501DDFE92F46681B20A0",
        16,
    )
    .unwrap();
    let above_half = (&half + BigUint::from(1_u8)).to_bytes_be();
    let half = half.to_bytes_be();
    let mut long = der(&r, &s, &[], &[0x01]);
    long[1] += 1;
    let rows: Vec<(&str, Vec<u8>, Result<(), BitcoinShape>)> = vec![
        (
            "a 72-byte signature, r at least 2^255 with its pad",
            der(&high_r, &s, &[], &[0x01]),
            Ok(()),
        ),
        ("s exactly n/2", der(&r, &half, &[], &[0x01]), Ok(())),
        (
            "the 9-byte r = 1, s = 1",
            der(&[1], &[1], &[], &[0x01]),
            Ok(()),
        ),
        (
            "a negative r",
            der(&negative, &s, &[], &[0x01]),
            Err(BitcoinShape::Der),
        ),
        (
            "a negative s",
            der(&r, &negative, &[], &[0x01]),
            Err(BitcoinShape::Der),
        ),
        (
            "a zero-length r",
            der(&[], &s, &[], &[0x01]),
            Err(BitcoinShape::Der),
        ),
        (
            "a sequence length one too long",
            long,
            Err(BitcoinShape::Der),
        ),
        (
            "s with excess zero padding",
            der(&r, &padded_s, &[], &[0x01]),
            Err(BitcoinShape::Der),
        ),
        (
            "a byte inside the sequence after s",
            der(&r, &s, &[0x00], &[0x01]),
            Err(BitcoinShape::Der),
        ),
        (
            "no flag byte",
            der(&r, &s, &[], &[]),
            Err(BitcoinShape::Der),
        ),
        (
            "s = n/2 + 1",
            der(&r, &above_half, &[], &[0x01]),
            Err(BitcoinShape::Range),
        ),
        (
            "r = 0",
            der(&[0], &s, &[], &[0x01]),
            Err(BitcoinShape::Range),
        ),
        (
            "s = 0",
            der(&r, &[0], &[], &[0x01]),
            Err(BitcoinShape::Range),
        ),
    ];
    assert_eq!(rows[0].1.len(), 72, "the padded-r signature is 72 bytes");
    for (what, signature, want) in rows {
        assert_eq!(bitcoin_shape(&signed_with(signature)), want, "{what}");
    }
    assert_eq!(
        bitcoin_shape(&[2, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]),
        Err(BitcoinShape::Whole),
        "a segwit marker with no input"
    );
}
