use serde::{Deserialize, Serialize};

use super::{AMOUNT_BOUND, InputsOrNonce};
use crate::custody::TETHER_CONTRACT;
use crate::error::JournalError;
use crate::kinds::decimal;
use crate::transaction::bitcoin_script_address;

const MAX_TERMS_INPUTS: usize = 1_000;
const MAX_TERMS_OUTPUTS: usize = 1_000;
const MAX_SCRIPT_HEX: usize = 200;
const MAX_DATA_HEX: usize = 131_072;
const MAX_MONEY: u128 = 2_100_000_000_000_000;
const MAX_LOCK_TIME: u32 = 500_000_000;
const RBF_SEQUENCE: u32 = 0xffff_fffd;
const GAS_FLOOR: u128 = 21_000;

/// A Money v0 authorization's complete unsigned transaction terms (plan 1zzh V19.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptTerms {
    /// A Bitcoin transaction's txid preimage, fee and input values.
    Bitcoin(BitcoinTerms),
    /// An Ethereum EIP-1559 transaction's fields.
    Ethereum(EthereumTerms),
}

/// A Money v0 Bitcoin authorization's complete terms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BitcoinTerms {
    /// The transaction version, 2.
    pub version: u32,
    /// The inputs in serialization order.
    pub inputs: Vec<BitcoinTermInput>,
    /// Each input's value as read from the node, in satoshis, in input order.
    pub input_values: Vec<String>,
    /// The outputs in serialization order.
    pub outputs: Vec<BitcoinTermOutput>,
    /// The lock time.
    pub lock_time: u32,
    /// The fee, in satoshis.
    pub fee: String,
}

/// A Bitcoin authorization's input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BitcoinTermInput {
    /// The previous transaction's id, in display order.
    pub txid: String,
    /// The previous output's index.
    pub vout: u32,
    /// The input's sequence.
    pub sequence: u32,
}

/// A Bitcoin authorization's output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BitcoinTermOutput {
    /// The output's amount, in satoshis.
    pub amount: String,
    /// The output's script, in lower-case hex.
    pub script: String,
}

/// A Money v0 Ethereum authorization's complete terms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EthereumTerms {
    /// The sender's mainnet canonical address.
    pub sender: String,
    /// The sender's nonce.
    pub nonce: u64,
    /// The gas limit.
    pub gas_limit: String,
    /// The maximum fee per gas, in wei.
    pub max_fee_per_gas: String,
    /// The maximum priority fee per gas, in wei.
    pub max_priority_fee_per_gas: String,
    /// The chain id, `"1"`.
    pub chain_id: String,
    /// The destination address.
    pub to: String,
    /// The call value, in wei.
    pub value: String,
    /// The call data, in lower-case hex.
    pub data: String,
}

fn amount(value: &str, name: &'static str) -> Result<u128, JournalError> {
    let parsed = decimal(&serde_json::Value::String(value.to_owned()))?;
    if parsed > AMOUNT_BOUND {
        return Err(JournalError::new("an amount above 2^126", name));
    }
    Ok(parsed)
}

fn hex_bytes(value: &str, max: usize, name: &'static str) -> Result<Vec<u8>, JournalError> {
    if value.len() > max {
        return Err(JournalError::new("a hex value above its bound", name));
    }
    super::hex_vec(value)
}

fn eth_address(address: &str) -> bool {
    address.len() == 42
        && address.starts_with("0x")
        && address
            .bytes()
            .skip(2)
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && !address.bytes().skip(2).all(|b| b == b'0')
}

fn usdt_mainnet_address(address: &str) -> bool {
    crate::custody::MAINNET_RAILS
        .iter()
        .any(|rail| rail.starts_with("USDT/") && crate::custody::canonical_address(rail, address))
}

#[expect(
    clippy::too_many_lines,
    reason = "every Bitcoin term is checked in order"
)]
fn check_bitcoin(
    kind: &str,
    amount_text: &str,
    destination: &str,
    inputs: &InputsOrNonce,
    terms: &BitcoinTerms,
) -> Result<(), JournalError> {
    let InputsOrNonce::Outpoints(points) = inputs else {
        return Err(JournalError::new(
            "a Bitcoin authorization's inputs_or_nonce is outpoints",
            "inputs_or_nonce",
        ));
    };
    if terms.version != 2 {
        return Err(JournalError::new(
            "a Bitcoin authorization's version is not 2",
            terms.version,
        ));
    }
    if terms.lock_time >= MAX_LOCK_TIME {
        return Err(JournalError::new(
            "a Bitcoin authorization's lock time is 500,000,000 or above",
            terms.lock_time,
        ));
    }
    if terms.inputs.is_empty() || terms.inputs.len() > MAX_TERMS_INPUTS {
        return Err(JournalError::new(
            "a Bitcoin authorization's inputs are 1 to 1,000",
            terms.inputs.len(),
        ));
    }
    if terms.outputs.is_empty() || terms.outputs.len() > MAX_TERMS_OUTPUTS {
        return Err(JournalError::new(
            "a Bitcoin authorization's outputs are 1 to 1,000",
            terms.outputs.len(),
        ));
    }
    if terms.input_values.len() != terms.inputs.len() {
        return Err(JournalError::new(
            "a Bitcoin authorization's input values are not one per input",
            terms.input_values.len(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut term_inputs = Vec::new();
    for input in &terms.inputs {
        crate::hash::parse_hex32(&input.txid)?;
        if input.sequence != RBF_SEQUENCE {
            return Err(JournalError::new(
                "a Bitcoin authorization's input sequence is not 0xfffffffd",
                input.sequence,
            ));
        }
        if !seen.insert((input.txid.clone(), input.vout)) {
            return Err(JournalError::new(
                "a Bitcoin authorization's inputs are distinct",
                input.vout,
            ));
        }
        term_inputs.push((input.txid.clone(), input.vout));
    }
    term_inputs.sort();
    let mut body_points: Vec<(String, u32)> = points
        .iter()
        .map(|point| (point.txid.clone(), point.vout))
        .collect();
    body_points.sort();
    if term_inputs != body_points {
        return Err(JournalError::new(
            "a Bitcoin authorization's terms inputs differ from its inputs_or_nonce",
            term_inputs.len(),
        ));
    }
    let mut input_total: u128 = 0;
    for value in &terms.input_values {
        let value = amount(value, "input_values")?;
        if value > MAX_MONEY {
            return Err(JournalError::new(
                "a Bitcoin authorization's input value is above the supply",
                value,
            ));
        }
        input_total = input_total.checked_add(value).ok_or_else(|| {
            JournalError::new("a Bitcoin authorization's input values overflow", value)
        })?;
    }
    let mut output_total: u128 = 0;
    let mut outputs = Vec::new();
    let mut scripts = Vec::new();
    for output in &terms.outputs {
        let value = amount(&output.amount, "outputs")?;
        if value > MAX_MONEY {
            return Err(JournalError::new(
                "a Bitcoin authorization's output amount is above the supply",
                value,
            ));
        }
        output_total = output_total.checked_add(value).ok_or_else(|| {
            JournalError::new("a Bitcoin authorization's outputs overflow", value)
        })?;
        scripts.push(hex_bytes(&output.script, MAX_SCRIPT_HEX, "script")?);
        outputs.push(value);
    }
    if output_total > MAX_MONEY {
        return Err(JournalError::new(
            "a Bitcoin authorization's outputs are above the supply",
            output_total,
        ));
    }
    let fee = amount(&terms.fee, "fee")?;
    let Some(expected) = input_total.checked_sub(output_total) else {
        return Err(JournalError::new(
            "a Bitcoin authorization's fee is not the input values less the output amounts",
            terms.fee.as_str(),
        ));
    };
    if expected != fee {
        return Err(JournalError::new(
            "a Bitcoin authorization's fee is not the input values less the output amounts",
            terms.fee.as_str(),
        ));
    }
    let pays_destination = |script: &[u8]| {
        bitcoin_script_address(script).as_deref() == Some(destination)
    };
    if kind == "cancel" {
        if !scripts.iter().all(|script| pays_destination(script)) {
            return Err(JournalError::new(
                "a Bitcoin cancel's every output pays its destination",
                "outputs",
            ));
        }
    } else {
        let body_amount = amount(amount_text, "amount")?;
        let paying: Vec<usize> = scripts
            .iter()
            .enumerate()
            .filter(|(_, script)| pays_destination(script))
            .map(|(index, _)| index)
            .collect();
        let Some(only) = paying.first().copied() else {
            return Err(JournalError::new(
                "a Bitcoin authorization's transaction does not pay its destination its amount",
                "outputs",
            ));
        };
        if paying.len() != 1 || outputs.get(only).copied() != Some(body_amount) {
            return Err(JournalError::new(
                "a Bitcoin authorization's transaction does not pay its destination its amount",
                "outputs",
            ));
        }
    }
    Ok(())
}

fn check_ethereum(
    kind: &str,
    amount_text: &str,
    destination: &str,
    inputs: &InputsOrNonce,
    terms: &EthereumTerms,
) -> Result<(), JournalError> {
    let InputsOrNonce::Nonce(body_nonce) = inputs else {
        return Err(JournalError::new(
            "an Ethereum authorization's inputs_or_nonce is a nonce",
            "inputs_or_nonce",
        ));
    };
    if terms.nonce != *body_nonce {
        return Err(JournalError::new(
            "an Ethereum authorization's nonce differs from inputs_or_nonce",
            terms.nonce,
        ));
    }
    if terms.nonce > crate::record::MAX_JSON_INT {
        return Err(JournalError::new("nonce too large", terms.nonce));
    }
    if !usdt_mainnet_address(&terms.sender) {
        return Err(JournalError::new(
            "an Ethereum authorization's sender is not a mainnet canonical address",
            terms.sender.as_str(),
        ));
    }
    if !usdt_mainnet_address(destination) {
        return Err(JournalError::new(
            "an Ethereum authorization's destination is not a mainnet canonical address",
            destination,
        ));
    }
    let gas_limit = amount(&terms.gas_limit, "gas_limit")?;
    let max_fee = amount(&terms.max_fee_per_gas, "max_fee_per_gas")?;
    let priority = amount(&terms.max_priority_fee_per_gas, "max_priority_fee_per_gas")?;
    let chain = amount(&terms.chain_id, "chain_id")?;
    let value = amount(&terms.value, "value")?;
    if chain != 1 {
        return Err(JournalError::new(
            "a USDT authorization's chain id is not 1",
            terms.chain_id.as_str(),
        ));
    }
    if gas_limit < GAS_FLOOR {
        return Err(JournalError::new(
            "a USDT authorization's gas limit is below 21,000",
            terms.gas_limit.as_str(),
        ));
    }
    if priority > max_fee {
        return Err(JournalError::new(
            "a USDT authorization's priority fee is above its max fee per gas",
            terms.max_priority_fee_per_gas.as_str(),
        ));
    }
    if !eth_address(&terms.to) {
        return Err(JournalError::new(
            "a USDT authorization's to is not an Ethereum address",
            terms.to.as_str(),
        ));
    }
    hex_bytes(&terms.data, MAX_DATA_HEX, "data")?;
    if kind == "cancel" {
        if terms.to != destination || value != 0 || !terms.data.is_empty() || gas_limit != GAS_FLOOR
        {
            return Err(JournalError::new(
                "a USDT cancel's terms are an empty self-send to its destination at 21,000 gas",
                "terms",
            ));
        }
        return Ok(());
    }
    if terms.to != TETHER_CONTRACT {
        return Err(JournalError::new(
            "a USDT authorization's to is not the pinned contract",
            terms.to.as_str(),
        ));
    }
    if value != 0 {
        return Err(JournalError::new(
            "a USDT authorization's value is not 0",
            terms.value.as_str(),
        ));
    }
    let body_amount = amount(amount_text, "amount")?;
    let destination_bytes = destination.strip_prefix("0x").ok_or_else(|| {
        JournalError::new(
            "a USDT authorization's destination is not an Ethereum address",
            destination,
        )
    })?;
    let expected = format!("a9059cbb{destination_bytes:0>64}{body_amount:064x}");
    if terms.data != expected {
        return Err(JournalError::new(
            "a USDT authorization's data is not the transfer of its amount to its destination",
            terms.data.as_str(),
        ));
    }
    Ok(())
}

/// Checks a Money v0 authorization's complete terms against its record (plan 1zzh V19.1).
pub(crate) fn check_terms(
    kind: &str,
    amount_text: &str,
    destination: &str,
    inputs: &InputsOrNonce,
    terms: &AttemptTerms,
) -> Result<(), JournalError> {
    match terms {
        AttemptTerms::Bitcoin(bitcoin) => {
            check_bitcoin(kind, amount_text, destination, inputs, bitcoin)
        }
        AttemptTerms::Ethereum(ethereum) => {
            check_ethereum(kind, amount_text, destination, inputs, ethereum)
        }
    }
}
