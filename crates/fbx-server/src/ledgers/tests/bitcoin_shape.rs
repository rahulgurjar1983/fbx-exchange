//! Plan 1zs section 2.5 (issue #503): a pilot-rules Bitcoin preparation must have the house
//! wallet's signed shape. Each test takes the mainnet vectors' Bitcoin preparation (record 29) as
//! its control, taken by the writer's preparation check and by replay, then plants one rule's
//! breach in its bytes, with the txid re-derived; the writer's check and replay both refuse the
//! plant, naming the rule. Each test is named for the plant it refuses.

use bitcoin::hashes::Hash as _;
use num_bigint::BigUint;

use super::*;

/// The house wallet's witness shape (plan 1zs section 2.5), consensus-encoded: a strict-DER
/// low-S `SIGHASH_ALL` signature and a 33-byte compressed key, the line checker's generator's for
/// the mainnet vectors' Bitcoin coin. It does not verify; the exchange checks only the shape.
pub(super) const HOUSE_WITNESS: &str = "024730440220333a7ab6cfffd4271ec066fabdd8a7c84845db37cc165f6d9e6ceb51bfb3706c02203a97cc10983de926b7630c21b84faf76ffa011ad9317c3ef197762dfc0e69dd601210295736ee7021548ebf327f90115500e4b7c58919daf4de779213ee60bf3bdaebd";

const SEGWIT: &str = "a Bitcoin preparation is in segwit serialization";
const SCRIPT_SIG: &str = "every input of a Bitcoin preparation has an empty scriptSig";
const VERSION: &str = "a Bitcoin preparation is version 2";
const SEQUENCE: &str = "every input of a Bitcoin preparation has sequence 0xfffffffd";
const LOCK_TIME: &str = "a Bitcoin preparation's lock time is below 500,000,000";
const WITNESS: &str = "every input's witness is exactly a signature and a public key";
const DER: &str = "every input's signature is strict DER (BIP 66)";
const RANGE: &str = "every input's signature has r below the curve order and a low s, neither zero";
const SIGHASH: &str = "every input's signature ends in sighash byte 0x01 (SIGHASH_ALL)";
const KEY: &str = "every input's public key is a 33-byte compressed point";

/// The index of the mainnet vectors' Bitcoin preparation.
const PREPARED: usize = 29;

/// The secp256k1 group order.
const ORDER: &[u8] = b"FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141";

/// The mainnet vectors' Bitcoin preparation, decoded.
fn vector_tx() -> bitcoin::Transaction {
    let mut body = record_at(PREPARED).body;
    let Body::Custody(event) = &mut body else {
        panic!("a custody record")
    };
    let CustodyEvent::WithdrawalPrepared { tx, .. } = prepared_base_mut(event) else {
        panic!("a preparation")
    };
    bitcoin::consensus::deserialize(tx).expect("the vector's preparation decodes")
}

/// Record 29's body with `tx` as its signed bytes and `tx`'s txid as its txid.
fn planted(tx: &bitcoin::Transaction) -> Body {
    let mut body = record_at(PREPARED).body;
    let Body::Custody(event) = &mut body else {
        panic!("a custody record")
    };
    let CustodyEvent::WithdrawalPrepared {
        tx: bytes, txid, ..
    } = prepared_base_mut(event)
    else {
        panic!("a preparation")
    };
    *bytes = bitcoin::consensus::serialize(tx);
    let mut id = tx.compute_txid().to_byte_array();
    id.reverse();
    *txid = id;
    body
}

/// What the writer's preparation check and replay answer for record 29 carrying `tx`: the
/// writer's check on the ledgers replay reached just before it, then replay of the vectors with
/// the plant in its place.
async fn answers(tx: &bitcoin::Transaction) -> (Result<(), String>, Result<(), String>) {
    let records = pilot_records();
    let (mut chain, book) = crate::replay::replay(&records[..PREPARED], &mut Free)
        .await
        .expect("the vectors before their Bitcoin preparation");
    let prepared = &records[PREPARED];
    let body = planted(tx);
    let Body::Custody(event) = &body else {
        panic!("a custody record")
    };
    let live = book
        .ledgers
        .as_ref()
        .expect("custody")
        .prepare_event_check(event, prepared.time)
        .map_err(|e| e.to_string());
    let record = chain
        .append(prepared.time, prepared.account, body)
        .expect("the preparation appends");
    let mut journal = records[..PREPARED].to_vec();
    journal.push(record);
    let replayed = crate::replay::replay(&journal, &mut Free)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string());
    (live, replayed)
}

/// Asserts the writer's check and replay both take record 29 carrying `tx`.
async fn taken(tx: &bitcoin::Transaction, what: &str) {
    let (live, replayed) = answers(tx).await;
    assert_eq!(live, Ok(()), "the writer's check takes {what}");
    assert_eq!(replayed, Ok(()), "replay takes {what}");
}

/// Asserts the writer's check and replay both refuse record 29 carrying `tx`, naming `rule`.
async fn refused(tx: &bitcoin::Transaction, what: &str, rule: &str) {
    let (live, replayed) = answers(tx).await;
    for (who, answer) in [("the writer's check", live), ("replay", replayed)] {
        match answer {
            Ok(()) => panic!("{who} takes {what}"),
            Err(e) => assert!(e.contains(rule), "{who} refuses {what} naming {rule}: {e}"),
        }
    }
}

/// The vector's preparation with input 0's witness `items`.
fn with_witness(items: &[Vec<u8>]) -> bitcoin::Transaction {
    let mut tx = vector_tx();
    tx.input[0].witness = bitcoin::Witness::from_slice(items);
    tx
}

/// Input 0's signature and key in the vector's preparation.
fn signature_and_key() -> (Vec<u8>, Vec<u8>) {
    let tx = vector_tx();
    let witness = &tx.input[0].witness;
    (
        witness.nth(0).expect("a signature").to_vec(),
        witness.nth(1).expect("a key").to_vec(),
    )
}

/// The vector's signature's `r` and `s`, as DER writes them.
fn r_and_s() -> (Vec<u8>, Vec<u8>) {
    let (signature, _) = signature_and_key();
    let r_len = usize::from(signature[3]);
    let s_len = usize::from(signature[5 + r_len]);
    (
        signature[4..4 + r_len].to_vec(),
        signature[6 + r_len..(6 + r_len).saturating_add(s_len)].to_vec(),
    )
}

/// A DER signature of the integers `r` and `s`, written as given, then `sighash`.
fn der(r: &[u8], s: &[u8], sighash: u8) -> Vec<u8> {
    let mut body = vec![0x02, u8::try_from(r.len()).expect("short")];
    body.extend_from_slice(r);
    body.extend([0x02, u8::try_from(s.len()).expect("short")]);
    body.extend_from_slice(s);
    let mut signature = vec![0x30, u8::try_from(body.len()).expect("short")];
    signature.extend(body);
    signature.push(sighash);
    signature
}

#[tokio::test]
async fn a_bitcoin_preparation_in_legacy_serialization_is_refused() {
    taken(&vector_tx(), "the vector's preparation").await;
    let mut legacy = vector_tx();
    legacy.input[0].witness = bitcoin::Witness::new();
    refused(&legacy, "legacy serialization", SEGWIT).await;
}

#[tokio::test]
async fn a_bitcoin_preparation_with_a_script_sig_is_refused() {
    taken(&vector_tx(), "the vector's preparation").await;
    let mut nested = vector_tx();
    let mut push = vec![0x16, 0x00, 0x14];
    push.extend([0x5a; 20]);
    nested.input[0].script_sig = bitcoin::ScriptBuf::from_bytes(push);
    refused(&nested, "a nested-segwit scriptSig", SCRIPT_SIG).await;
}

#[tokio::test]
async fn a_bitcoin_preparation_of_version_1_is_refused() {
    taken(&vector_tx(), "the vector's preparation").await;
    let mut one = vector_tx();
    one.version = bitcoin::transaction::Version::ONE;
    refused(&one, "version 1", VERSION).await;
}

#[tokio::test]
async fn a_bitcoin_preparation_with_a_final_sequence_is_refused() {
    taken(&vector_tx(), "the vector's preparation").await;
    let mut final_sequence = vector_tx();
    final_sequence.input[0].sequence = bitcoin::Sequence::MAX;
    refused(&final_sequence, "sequence 0xffffffff", SEQUENCE).await;
}

#[tokio::test]
async fn a_bitcoin_preparation_locked_at_a_time_is_refused() {
    taken(&vector_tx(), "the vector's preparation").await;
    let mut height = vector_tx();
    height.lock_time = bitcoin::absolute::LockTime::from_consensus(499_999_999);
    taken(&height, "lock time 499,999,999, a height").await;
    let mut time = vector_tx();
    time.lock_time = bitcoin::absolute::LockTime::from_consensus(500_000_000);
    refused(&time, "lock time 500,000,000, a time", LOCK_TIME).await;
}

#[tokio::test]
async fn a_bitcoin_preparation_whose_witness_is_not_a_signature_and_a_key_is_refused() {
    taken(&vector_tx(), "the vector's preparation").await;
    let (signature, key) = signature_and_key();
    refused(
        &with_witness(std::slice::from_ref(&signature)),
        "a witness of one item",
        WITNESS,
    )
    .await;
    refused(
        &with_witness(&[signature, key.clone(), key]),
        "a witness of three items",
        WITNESS,
    )
    .await;
}

#[tokio::test]
async fn a_bitcoin_preparation_with_a_signature_not_in_strict_der_is_refused() {
    taken(&vector_tx(), "the vector's preparation").await;
    let (_, key) = signature_and_key();
    let (r, s) = r_and_s();
    assert!(r[0] < 0x80, "the vector's r needs no padding");
    let mut padded = vec![0x00];
    padded.extend(r);
    refused(
        &with_witness(&[der(&padded, &s, 0x01), key]),
        "an r with excess zero padding",
        DER,
    )
    .await;
}

#[tokio::test]
async fn a_bitcoin_preparation_with_a_high_s_or_a_zero_r_is_refused() {
    taken(&vector_tx(), "the vector's preparation").await;
    let (_, key) = signature_and_key();
    let (r, s) = r_and_s();
    let order = BigUint::parse_bytes(ORDER, 16).expect("the order");
    let mut high = vec![0x00];
    high.extend((order - BigUint::from_bytes_be(&s)).to_bytes_be());
    refused(
        &with_witness(&[der(&r, &high, 0x01), key.clone()]),
        "a high-S signature",
        RANGE,
    )
    .await;
    refused(
        &with_witness(&[der(&[0x00], &s, 0x01), key]),
        "a zero r",
        RANGE,
    )
    .await;
}

#[tokio::test]
async fn a_bitcoin_preparation_signed_other_than_sighash_all_is_refused() {
    taken(&vector_tx(), "the vector's preparation").await;
    let (_, key) = signature_and_key();
    let (r, s) = r_and_s();
    for (sighash, what) in [
        (0x02, "SIGHASH_NONE"),
        (0x03, "SIGHASH_SINGLE"),
        (0x81, "SIGHASH_ALL|ANYONECANPAY"),
    ] {
        refused(
            &with_witness(&[der(&r, &s, sighash), key.clone()]),
            what,
            SIGHASH,
        )
        .await;
    }
}

#[tokio::test]
async fn a_bitcoin_preparation_whose_key_is_not_a_compressed_point_is_refused() {
    taken(&vector_tx(), "the vector's preparation").await;
    let (signature, key) = signature_and_key();
    let uncompressed = bitcoin::secp256k1::PublicKey::from_slice(&key)
        .expect("the vector's key is a point")
        .serialize_uncompressed()
        .to_vec();
    refused(
        &with_witness(&[signature.clone(), uncompressed]),
        "a 65-byte key",
        KEY,
    )
    .await;
    let off_curve: Vec<u8> = std::iter::once(0x02).chain([0; 31]).chain([5]).collect();
    refused(
        &with_witness(&[signature, off_curve]),
        "a 33-byte key whose x is on no point",
        KEY,
    )
    .await;
}
