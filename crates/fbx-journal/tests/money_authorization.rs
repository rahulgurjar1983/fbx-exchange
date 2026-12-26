//! Plan 1zzh V19.1-2: a Money v0 authorization's complete terms.

use fbx_journal::{JournalError, Record};
use serde_json::{Value, json};

const TETHER: &str = "0xdac17f958d2ee523a2206206994597c13d831ec7";
const BTC_WALLET: &str = "bc1qjs22q3axflnc3p46jayf92vp7ejtr4mr0yyxme";
const BTC_HOUSE: &str = "bc1q7qjvwcn0ae943qldvawkmhaatfvtgxes7mym2g";
const USDT_WALLET: &str = "0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b";
const USDT_HOUSE: &str = "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266";
const TXID: &str = "276af67889ad6bca21a584cf9795bff67f58e383ab06bc2c06b1f58f6f068ad3";

fn template(index: usize) -> Value {
    let doc: Value =
        serde_json::from_str(include_str!("record_lines_mainnet.json")).expect("fixture");
    let line = doc["journals"][0]["lines"][index]["line"]
        .as_str()
        .expect("line");
    serde_json::from_str(line).expect("record JSON")
}

fn parse(body: Value, template: &Value) -> Result<Record, JournalError> {
    let mut line = template.clone();
    line["body"] = body;
    Record::parse_line(&line.to_string())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for byte in bytes {
        write!(out, "{byte:02x}").expect("writing to a string succeeds");
    }
    out
}

fn script(address: &str) -> String {
    let parsed = address
        .parse::<bitcoin::Address<bitcoin::address::NetworkUnchecked>>()
        .expect("an address");
    let address = parsed
        .require_network(bitcoin::Network::Bitcoin)
        .expect("a mainnet address");
    hex(address.script_pubkey().as_bytes())
}

fn transaction(input_values: &[u64], outputs: &[(u64, &str)]) -> bitcoin::Transaction {
    let txid = TXID.parse::<bitcoin::Txid>().expect("a txid");
    bitcoin::Transaction {
        version: bitcoin::transaction::Version::TWO,
        lock_time: bitcoin::absolute::LockTime::ZERO,
        input: input_values
            .iter()
            .map(|_| bitcoin::TxIn {
                previous_output: bitcoin::OutPoint { txid, vout: 0 },
                script_sig: bitcoin::ScriptBuf::new(),
                sequence: bitcoin::Sequence::ENABLE_RBF_NO_LOCKTIME,
                witness: bitcoin::Witness::from_slice(&[vec![1u8; 72], vec![2u8; 33]]),
            })
            .collect(),
        output: outputs
            .iter()
            .map(|(amount, address)| bitcoin::TxOut {
                value: bitcoin::Amount::from_sat(*amount),
                script_pubkey: bitcoin::ScriptBuf::from_bytes(
                    (0..script(address).len() / 2)
                        .map(|i| {
                            u8::from_str_radix(&script(address)[i * 2..i * 2 + 2], 16).expect("hex")
                        })
                        .collect(),
                ),
            })
            .collect(),
    }
}

fn bitcoin_terms(tx: &bitcoin::Transaction, values: &[&str], fee: &str) -> Value {
    json!({
        "bitcoin": {
            "fee": fee,
            "input_values": values,
            "inputs": tx.input.iter().map(|i| json!({
                "sequence": i.sequence.to_consensus_u32(),
                "txid": i.previous_output.txid.to_string(),
                "vout": i.previous_output.vout,
            })).collect::<Vec<_>>(),
            "lock_time": tx.lock_time.to_consensus_u32(),
            "outputs": tx.output.iter().map(|o| json!({
                "amount": o.value.to_sat().to_string(),
                "script": hex(o.script_pubkey.as_bytes()),
            })).collect::<Vec<_>>(),
            "version": 2,
        }
    })
}

fn bitcoin_body(_tx: &bitcoin::Transaction, terms: Value) -> Value {
    let mut body = template(28)["body"].clone();
    body["destination"] = json!(BTC_WALLET);
    body["amount"] = json!("20000");
    body["inputs_or_nonce"] = json!([json!({"txid": TXID, "vout": 0})]);
    body["kind"] = json!("send");
    body["terms"] = terms;
    body
}

fn bitcoin_txid_from_terms(record: &Record) -> String {
    let line: Value = serde_json::from_str(&record.to_line().expect("line")).expect("JSON");
    let terms = &line["body"]["terms"]["bitcoin"];
    let mut raw = Vec::new();
    raw.extend_from_slice(
        &u32::try_from(terms["version"].as_u64().expect("version"))
            .expect("u32")
            .to_le_bytes(),
    );
    let inputs = terms["inputs"].as_array().expect("inputs");
    raw.push(u8::try_from(inputs.len()).expect("compact count"));
    for input in inputs {
        let txid = input["txid"].as_str().expect("txid");
        let mut bytes: Vec<u8> = (0..32)
            .map(|i| u8::from_str_radix(&txid[i * 2..i * 2 + 2], 16).expect("hex"))
            .collect();
        bytes.reverse();
        raw.extend_from_slice(&bytes);
        raw.extend_from_slice(
            &u32::try_from(input["vout"].as_u64().expect("vout"))
                .expect("u32")
                .to_le_bytes(),
        );
        raw.push(0);
        raw.extend_from_slice(
            &u32::try_from(input["sequence"].as_u64().expect("sequence"))
                .expect("u32")
                .to_le_bytes(),
        );
    }
    let outputs = terms["outputs"].as_array().expect("outputs");
    raw.push(u8::try_from(outputs.len()).expect("compact count"));
    for output in outputs {
        raw.extend_from_slice(
            &output["amount"]
                .as_str()
                .expect("amount")
                .parse::<u64>()
                .expect("sat")
                .to_le_bytes(),
        );
        let script = output["script"].as_str().expect("script");
        let bytes: Vec<u8> = (0..script.len() / 2)
            .map(|i| u8::from_str_radix(&script[i * 2..i * 2 + 2], 16).expect("hex"))
            .collect();
        raw.push(u8::try_from(bytes.len()).expect("compact script"));
        raw.extend_from_slice(&bytes);
    }
    raw.extend_from_slice(
        &u32::try_from(terms["lock_time"].as_u64().expect("lock time"))
            .expect("u32")
            .to_le_bytes(),
    );
    use sha2::{Digest as _, Sha256};
    let mut id = Sha256::digest(Sha256::digest(&raw)).to_vec();
    id.reverse();
    hex(&id)
}

fn usdt_transfer(destination: &str, amount: u128) -> String {
    let destination = destination.strip_prefix("0x").expect("0x");
    format!("a9059cbb{destination:0>64}{amount:064x}")
}

fn usdt_terms(nonce: u64, to: &str, value: &str, data: &str, gas_limit: &str) -> Value {
    json!({
        "ethereum": {
            "chain_id": "1",
            "data": data,
            "gas_limit": gas_limit,
            "max_fee_per_gas": "20000000000",
            "max_priority_fee_per_gas": "1000000000",
            "nonce": nonce,
            "sender": USDT_HOUSE,
            "to": to,
            "value": value,
        }
    })
}

fn usdt_body(terms: Value, kind: &str, destination: &str, amount: &str, nonce: u64) -> Value {
    let mut body = template(38)["body"].clone();
    body["amount"] = json!(amount);
    body["attempt"] = json!(1);
    body["destination"] = json!(destination);
    body["id"] = json!(37);
    body["inputs_or_nonce"] = json!(nonce);
    body["kind"] = json!(kind);
    body["terms"] = terms;
    body
}

#[test]
fn a_money_v0_btc_authorization_fixes_its_txid_and_refuses_a_wrong_fee_or_terms() {
    let tx = transaction(&[30_000], &[(20_000, BTC_WALLET), (8_590, BTC_HOUSE)]);
    let raw = bitcoin::consensus::serialize(&tx);
    let parsed = fbx_journal::bitcoin_transaction(&raw).expect("the transaction parses");
    let terms = bitcoin_terms(&tx, &["30000"], "1410");
    let body = bitcoin_body(&tx, terms);
    let record = parse(body.clone(), &template(28)).expect("the complete terms parse");
    assert_eq!(
        record.to_line().expect("line"),
        {
            let mut line = template(28);
            line["body"] = body.clone();
            line.to_string()
        },
        "the record round-trips"
    );
    assert_eq!(
        bitcoin_txid_from_terms(&record),
        parsed.txid,
        "the record's terms fix the transaction id"
    );
    let mut wrong_fee = body.clone();
    wrong_fee["terms"]["bitcoin"]["fee"] = json!("1411");
    let refused = parse(wrong_fee, &template(28))
        .expect_err("a fee unlike the input values less the outputs is refused");
    assert!(
        refused.to_string().contains("fee is not the input values"),
        "{refused}"
    );
    let mut wrong_input = body.clone();
    wrong_input["terms"]["bitcoin"]["inputs"][0]["vout"] = json!(1);
    let refused = parse(wrong_input, &template(28))
        .expect_err("terms inputs unlike inputs_or_nonce are refused");
    assert!(
        refused
            .to_string()
            .contains("inputs differ from its inputs_or_nonce"),
        "{refused}"
    );
    let mut wrong_amount = body.clone();
    wrong_amount["amount"] = json!("20001");
    let refused = parse(wrong_amount, &template(28))
        .expect_err("an amount unlike the transaction's output is refused");
    assert!(
        refused
            .to_string()
            .contains("does not pay its destination its amount"),
        "{refused}"
    );
    let mut wrong_destination = body.clone();
    wrong_destination["destination"] = json!(BTC_HOUSE);
    let refused = parse(wrong_destination, &template(28))
        .expect_err("a destination unlike the transaction's output is refused");
    assert!(
        refused
            .to_string()
            .contains("does not pay its destination its amount"),
        "{refused}"
    );
}

#[test]
fn a_money_v0_usdt_authorization_checks_the_pinned_contract_and_transfer_data() {
    let data = usdt_transfer(USDT_WALLET, 10_000_000);
    let body = usdt_body(
        usdt_terms(0, TETHER, "0", &data, "90000"),
        "send",
        USDT_WALLET,
        "10000000",
        0,
    );
    let record = parse(body.clone(), &template(38)).expect("the USDT terms parse");
    assert_eq!(
        record.to_line().expect("line"),
        {
            let mut line = template(38);
            line["body"] = body.clone();
            line.to_string()
        },
        "the USDT record round-trips"
    );
    let mut wrong_to = body.clone();
    wrong_to["terms"]["ethereum"]["to"] = json!(USDT_WALLET);
    let refused = parse(wrong_to, &template(38)).expect_err("another to is refused");
    assert!(refused.to_string().contains("pinned contract"), "{refused}");
    let mut wrong_data = body.clone();
    wrong_data["terms"]["ethereum"]["data"] = json!(usdt_transfer(USDT_WALLET, 10_000_001));
    let refused = parse(wrong_data, &template(38)).expect_err("other data is refused");
    assert!(
        refused.to_string().contains("data is not the transfer"),
        "{refused}"
    );
    let mut wrong_nonce = body.clone();
    wrong_nonce["terms"]["ethereum"]["nonce"] = json!(1);
    let refused = parse(wrong_nonce, &template(38)).expect_err("a nonce unlike the body's");
    assert!(
        refused
            .to_string()
            .contains("nonce differs from inputs_or_nonce"),
        "{refused}"
    );
    let mut wrong_priority = body;
    wrong_priority["terms"]["ethereum"]["max_priority_fee_per_gas"] = json!("20000000001");
    let refused = parse(wrong_priority, &template(38)).expect_err("a priority fee above max");
    assert!(
        refused
            .to_string()
            .contains("priority fee is above its max fee"),
        "{refused}"
    );
}

#[test]
fn a_money_v0_cancel_authorization_takes_only_the_v10_and_v12_shapes() {
    let tx = transaction(&[30_000], &[(29_500, BTC_HOUSE)]);
    let terms = bitcoin_terms(&tx, &["30000"], "500");
    let mut body = bitcoin_body(&tx, terms);
    body["amount"] = json!("0");
    body["destination"] = json!(BTC_HOUSE);
    body["kind"] = json!("cancel");
    parse(body.clone(), &template(28)).expect("a cancel paying the house parses");
    let mut other_output = body.clone();
    let bad = transaction(&[30_000], &[(29_000, BTC_WALLET)]);
    other_output["terms"] = bitcoin_terms(&bad, &["30000"], "1000");
    let refused = parse(other_output, &template(28))
        .expect_err("a cancel output not paying the house is refused");
    assert!(
        refused
            .to_string()
            .contains("every output pays its destination"),
        "{refused}"
    );
    let mut wrong_version = body.clone();
    wrong_version["terms"]["bitcoin"]["version"] = json!(1);
    let refused = parse(wrong_version, &template(28)).expect_err("version 1 is refused");
    assert!(
        refused.to_string().contains("version is not 2"),
        "{refused}"
    );
    let mut wrong_sequence = body.clone();
    wrong_sequence["terms"]["bitcoin"]["inputs"][0]["sequence"] = json!(4_294_967_295_u64);
    let refused = parse(wrong_sequence, &template(28)).expect_err("another sequence");
    assert!(
        refused.to_string().contains("sequence is not 0xfffffffd"),
        "{refused}"
    );
    let mut wrong_lock = body;
    wrong_lock["terms"]["bitcoin"]["lock_time"] = json!(500_000_000);
    let refused = parse(wrong_lock, &template(28)).expect_err("a time lock");
    assert!(
        refused
            .to_string()
            .contains("lock time is 500,000,000 or above"),
        "{refused}"
    );
    let cancel = usdt_body(
        usdt_terms(7, USDT_HOUSE, "0", "", "21000"),
        "cancel",
        USDT_HOUSE,
        "0",
        7,
    );
    parse(cancel.clone(), &template(38)).expect("an empty self-send at the nonce parses");
    let mut wrong_gas = cancel.clone();
    wrong_gas["terms"]["ethereum"]["gas_limit"] = json!("21001");
    let refused = parse(wrong_gas, &template(38)).expect_err("gas limit 21,001 is refused");
    assert!(refused.to_string().contains("empty self-send"), "{refused}");
    let mut wrong_value = cancel.clone();
    wrong_value["terms"]["ethereum"]["value"] = json!("1");
    let refused = parse(wrong_value, &template(38)).expect_err("a cancel value is refused");
    assert!(refused.to_string().contains("empty self-send"), "{refused}");
    let mut wrong_data = cancel.clone();
    wrong_data["terms"]["ethereum"]["data"] = json!("00");
    let refused = parse(wrong_data, &template(38)).expect_err("cancel data is refused");
    assert!(refused.to_string().contains("empty self-send"), "{refused}");
    let mut wrong_to = cancel.clone();
    wrong_to["terms"]["ethereum"]["to"] = json!(USDT_WALLET);
    let refused = parse(wrong_to, &template(38)).expect_err("a cancel to another address");
    assert!(refused.to_string().contains("empty self-send"), "{refused}");
    let mut wrong_chain = cancel;
    wrong_chain["terms"]["ethereum"]["chain_id"] = json!("5");
    let refused = parse(wrong_chain, &template(38)).expect_err("another chain id");
    assert!(
        refused.to_string().contains("chain id is not 1"),
        "{refused}"
    );
}
