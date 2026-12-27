use fbx_journal::{
    AMOUNT_BOUND, AdjustReason, Asset, AssetLimits, AttemptKind, Block, BroadcastResult,
    FORMAT_2_RAILS, Feed, Generation, Identity, Limits, MAX_JSON_INT, MarketLimits, OperatorKey,
    OperatorSignature, Position, ProofAttempt, Spender, UtcMicros, hard_maximum,
};
use num_bigint::BigUint;
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::Value;
use std::collections::BTreeMap;
use std::str::FromStr;

const MAX_TEXT: usize = 1024;
const MAX_NETWORK: usize = 40;
const MAX_TX_HEX: usize = 1 << 20;
const MAX_PENDING: usize = 1_000;
const TIME_FORMAT: &[time::format_description::BorrowedFormatItem<'_>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]Z"
);

fn lowercase_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2)
        || !text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| {
            text.get(i..i.checked_add(2)?)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
        })
        .collect()
}

fn hex_array<const N: usize>(text: &str) -> Option<[u8; N]> {
    lowercase_hex(text)?.try_into().ok()
}

fn fields(value: &Value, names: &[&str]) -> Result<(), String> {
    let map = value.as_object().ok_or("not an object")?;
    let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
    keys.sort_unstable();
    if keys != names {
        return Err("wrong fields".to_owned());
    }
    Ok(())
}

fn member<'a>(value: &'a Value, name: &'static str) -> Result<&'a Value, String> {
    value
        .get(name)
        .ok_or_else(|| format!("missing field {name}"))
}

fn text_value(value: &Value) -> Result<&str, String> {
    let text = value.as_str().ok_or("not text")?;
    if text_ok(text) {
        Ok(text)
    } else {
        Err("text that is not 1 to 1,024 code points without control characters".to_owned())
    }
}

fn text_ok(text: &str) -> bool {
    (1..=MAX_TEXT).contains(&text.chars().count()) && !text.chars().any(char::is_control)
}

fn address_ok(address: &str) -> bool {
    (20..=128).contains(&address.len()) && address.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn network_ok(network: &str) -> bool {
    !network.is_empty()
        && network.len() <= MAX_NETWORK
        && network.split('-').all(|part| {
            !part.is_empty() && part.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9'))
        })
}

fn canonical_decimal(text: &str) -> Option<u128> {
    if text.is_empty()
        || !text.bytes().all(|b| b.is_ascii_digit())
        || (text != "0" && text.starts_with('0'))
    {
        return None;
    }
    text.parse().ok()
}

fn units_value(value: &Value) -> Result<BigUint, String> {
    let text = value.as_str().ok_or("not a decimal string")?;
    if text.is_empty()
        || !text.bytes().all(|b| b.is_ascii_digit())
        || (text != "0" && text.starts_with('0'))
    {
        return Err("not a canonical decimal string".to_owned());
    }
    let amount: BigUint = text
        .parse()
        .map_err(|e: num_bigint::ParseBigIntError| e.to_string())?;
    if amount.bits() > 256 {
        return Err("an identity amount above 2^256 - 1".to_owned());
    }
    Ok(amount)
}

fn amount_value(value: &Value) -> Result<u128, String> {
    let text = value.as_str().ok_or("not a decimal string")?;
    let amount = canonical_decimal(text).ok_or("not a canonical decimal amount")?;
    if amount > AMOUNT_BOUND {
        return Err("an amount above 2^126".to_owned());
    }
    Ok(amount)
}

fn signed_value(value: &Value) -> Result<i128, String> {
    let text = value.as_str().ok_or("not a signed decimal string")?;
    let (negative, digits) = text.strip_prefix('-').map_or((false, text), |d| (true, d));
    let magnitude = canonical_decimal(digits).ok_or("not a canonical signed decimal amount")?;
    if negative && magnitude == 0 {
        return Err("a signed decimal \"-0\"".to_owned());
    }
    if magnitude > AMOUNT_BOUND {
        return Err("a signed amount beyond 2^126".to_owned());
    }
    let magnitude = i128::try_from(magnitude).map_err(|e| e.to_string())?;
    if negative {
        magnitude
            .checked_neg()
            .ok_or_else(|| "a signed amount beyond 2^126".to_owned())
    } else {
        Ok(magnitude)
    }
}

fn positive(value: &Value) -> Result<u64, String> {
    match value.as_u64() {
        Some(n) if (1..=MAX_JSON_INT).contains(&n) => Ok(n),
        _ => Err("a count from 1 to 2^53 - 1".to_owned()),
    }
}

fn block_value(value: &Value) -> Result<Block, String> {
    fields(value, &["hash", "height"])?;
    let hash = member(value, "hash")?
        .as_str()
        .and_then(hex_array::<32>)
        .ok_or("a hash that is not 64 lower-case hex digits")?;
    let height = member(value, "height")?
        .as_u64()
        .filter(|height| *height <= MAX_JSON_INT)
        .ok_or("a height that is not a whole number up to 2^53 - 1")?;
    Ok(Block { hash, height })
}

fn position_value(value: &Value) -> Result<Position, String> {
    fields(value, &["gen", "seq"])?;
    let generation = member(value, "gen")?
        .as_str()
        .and_then(hex_array::<16>)
        .map(u128::from_be_bytes)
        .ok_or("a gen that is not 32 lower-case hex digits")?;
    let seq = positive(member(value, "seq")?)?;
    Ok(Position::new(Generation::new(generation), seq))
}

fn identity_value(value: &Value) -> Result<Identity, String> {
    fields(value, &["amount", "k", "network", "to", "token", "txid"])?;
    let network = text_value(member(value, "network")?)?;
    if !network_ok(network) {
        return Err("not a network id".to_owned());
    }
    let to = member(value, "to")?.as_str().ok_or("not text")?;
    if !address_ok(to) {
        return Err("an address that is not 20 to 128 letters and digits".to_owned());
    }
    let token = match member(value, "token")? {
        Value::Null => None,
        Value::String(token) if address_ok(token) => Some(token.clone()),
        _ => return Err("a token that is not an address or null".to_owned()),
    };
    Ok(Identity {
        amount: units_value(member(value, "amount")?)?,
        k: member(value, "k")?
            .as_u64()
            .filter(|k| *k <= MAX_JSON_INT)
            .ok_or("a k that is not a whole number up to 2^53 - 1")?,
        network: network.to_owned(),
        to: to.to_owned(),
        token,
        txid: member(value, "txid")?
            .as_str()
            .and_then(hex_array::<32>)
            .ok_or("a txid that is not 64 lower-case hex digits")?,
    })
}

fn proof_value(value: &Value) -> Result<Vec<ProofAttempt>, String> {
    let list = value.as_array().ok_or("not a list")?;
    if list.is_empty() {
        return Err("a proof that is not empty".to_owned());
    }
    let mut attempts: Vec<ProofAttempt> = Vec::with_capacity(list.len());
    for item in list {
        fields(item, &["attempt", "spenders"])?;
        let attempt = positive(member(item, "attempt")?)?;
        if attempts.last().is_some_and(|p| p.attempt >= attempt) {
            return Err("a proof that is not by attempt rising, once each".to_owned());
        }
        let spenders_value = member(item, "spenders")?;
        let spenders = spenders_value.as_array().ok_or("not a list")?;
        if spenders.is_empty() {
            return Err("spenders that are not empty".to_owned());
        }
        let mut spent: Vec<Spender> = Vec::with_capacity(spenders.len());
        for spender in spenders {
            if fields(spender, &["block", "txid"]).is_err() {
                fields(spender, &["block", "gas", "txid"])?;
                match member(spender, "gas")? {
                    Value::Null => {}
                    gas => {
                        gas_value(gas)?;
                    }
                }
            }
            let txid = member(spender, "txid")?
                .as_str()
                .and_then(hex_array::<32>)
                .ok_or("a txid that is not 64 lower-case hex digits")?;
            if spent.last().is_some_and(|s| s.txid >= txid) {
                return Err("spenders that are not by txid rising, once each".to_owned());
            }
            spent.push(Spender {
                block: block_value(member(spender, "block")?)?,
                txid,
            });
        }
        attempts.push(ProofAttempt {
            attempt,
            spenders: spent,
        });
    }
    Ok(attempts)
}

/// A receipt's gas with plan 1zr's grammar: `used` at least `GAS_FLOOR`, `effective_price` at
/// least 1, each a canonical decimal string.
fn gas_value(value: &Value) -> Result<fbx_server::Gas, String> {
    fields(value, &["effective_price", "used"])?;
    let used = amount_value(member(value, "used")?)?;
    let price = amount_value(member(value, "effective_price")?)?;
    if used < fbx_journal::GAS_FLOOR || price == 0 {
        return Err("gas whose used is below 21,000 or whose price is 0".to_owned());
    }
    Ok(fbx_server::Gas { used, price })
}

/// Whether every spender of a proof carries `gas`, or none does: `Some(true)` for all.
fn spender_gas_kept(value: &Value) -> Result<bool, String> {
    let mut kept = None;
    for entry in value.as_array().into_iter().flatten() {
        for spender in entry["spenders"].as_array().into_iter().flatten() {
            let has = spender.get("gas").is_some();
            if kept.is_some_and(|k| k != has) {
                return Err("spenders that carry gas and spenders that do not".to_owned());
            }
            kept = Some(has);
        }
    }
    Ok(kept == Some(true))
}

fn operators_value(value: &Value) -> Result<[OperatorSignature; 2], String> {
    let list = value.as_array().ok_or("not a list")?;
    if list.len() != 2 {
        return Err("operator signatures that are not two".to_owned());
    }
    let parse = |item: &Value| -> Result<OperatorSignature, String> {
        fields(item, &["operator", "signature"])?;
        let key = member(item, "operator")?.as_str().ok_or("not text")?;
        let operator = OperatorKey::from_str(key).map_err(|e| e.to_string())?;
        let signature = member(item, "signature")?
            .as_str()
            .and_then(hex_array::<64>)
            .ok_or("a signature that is not 128 lower-case hex digits")?;
        Ok(OperatorSignature {
            operator,
            signature,
        })
    };
    let first = parse(&list[0])?;
    let second = parse(&list[1])?;
    if first.operator >= second.operator {
        return Err("operator signatures that are not by operator rising and differing".to_owned());
    }
    Ok([first, second])
}

fn time_value(value: &Value) -> Result<UtcMicros, String> {
    let text = value.as_str().ok_or("not text")?;
    let time = time::PrimitiveDateTime::parse(text, TIME_FORMAT)
        .map_err(|e| format!("time not as YYYY-MM-DDThh:mm:ss.ffffffZ: {e}"))?
        .assume_utc();
    let nanos = time.unix_timestamp_nanos();
    let micros = u64::try_from(nanos / 1000).map_err(|e| format!("time before 1970: {e}"))?;
    let t = UtcMicros::new(micros);
    if time
        .format(TIME_FORMAT)
        .map_err(|e| format!("time out of range: {e}"))?
        != text
    {
        return Err("time not as YYYY-MM-DDThh:mm:ss.ffffffZ".to_owned());
    }
    Ok(t)
}

pub(crate) fn time_text(time: UtcMicros) -> String {
    let nanos = i128::from(time.get())
        .checked_mul(1_000)
        .expect("a time in range");
    let stamp = time::OffsetDateTime::from_unix_timestamp_nanos(nanos).expect("a time in range");
    stamp.format(TIME_FORMAT).expect("a time in range")
}

fn bounded<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let items = Vec::<T>::deserialize(deserializer)?;
    if items.len() > MAX_PENDING {
        return Err(de::Error::custom("more than 1,000 entries"));
    }
    Ok(items)
}

/// A custody service's random 128-bit holder identifier, as 32 lower-case hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Holder(pub u128);

impl<'de> Deserialize<'de> for Holder {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let bytes = hex_array::<16>(&text)
            .ok_or_else(|| de::Error::custom("expected 32 lower-case hexadecimal digits"))?;
        Ok(Self(u128::from_be_bytes(bytes)))
    }
}

/// A rail identifier accepted by record format 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rail(pub String);

impl<'de> Deserialize<'de> for Rail {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if !FORMAT_2_RAILS.contains(&text.as_str()) {
            return Err(de::Error::custom("invalid rail"));
        }
        Ok(Self(text))
    }
}

/// A record-format custody address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressText(pub String);

impl<'de> Deserialize<'de> for AddressText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if !address_ok(&text) {
            return Err(de::Error::custom("invalid address"));
        }
        Ok(Self(text))
    }
}

/// A block with its record field grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockText(pub Block);

impl<'de> Deserialize<'de> for BlockText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        block_value(&value).map(Self).map_err(de::Error::custom)
    }
}

/// A journal position with its record field grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PositionText(pub Position);

impl<'de> Deserialize<'de> for PositionText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        position_value(&value).map(Self).map_err(de::Error::custom)
    }
}

/// A generation, as 32 lower-case hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GenerationText(pub Generation);

impl<'de> Deserialize<'de> for GenerationText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        hex_array::<16>(&text)
            .map(|bytes| Self(Generation::new(u128::from_be_bytes(bytes))))
            .ok_or_else(|| de::Error::custom("expected 32 lower-case hexadecimal digits"))
    }
}

/// A canonical decimal query value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decimal(pub u64);

impl<'de> Deserialize<'de> for Decimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        canonical_decimal(&text)
            .and_then(|n| u64::try_from(n).ok())
            .map(Self)
            .ok_or_else(|| de::Error::custom("expected a canonical decimal"))
    }
}

/// A page limit: a canonical decimal that fits an `i64`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageLimit(pub i64);

impl<'de> Deserialize<'de> for PageLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        canonical_decimal(&text)
            .and_then(|n| i64::try_from(n).ok())
            .map(Self)
            .ok_or_else(|| de::Error::custom("expected a canonical decimal"))
    }
}

/// A trusted time, as YYYY-MM-DDThh:mm:ss.ffffffZ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeText(pub UtcMicros);

impl<'de> Deserialize<'de> for TimeText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        time_value(&value).map(Self).map_err(de::Error::custom)
    }
}

/// A transfer identity with its record field grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityText(pub Identity);

impl<'de> Deserialize<'de> for IdentityText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        identity_value(&value).map(Self).map_err(de::Error::custom)
    }
}

/// A failure proof with its record field grammar, and the proof as sent when its spenders carry
/// `gas` (plan 1zr section 6: a pilot-rules journal's Ethereum failure).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofText(pub Vec<ProofAttempt>, pub Option<Value>);

impl<'de> Deserialize<'de> for ProofText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let proof = proof_value(&value).map_err(de::Error::custom)?;
        let gas = spender_gas_kept(&value)
            .map_err(de::Error::custom)?
            .then_some(value);
        Ok(Self(proof, gas))
    }
}

/// A receipt's gas (plan 1zr section 4, "Gas").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GasText(pub fbx_server::Gas);

impl<'de> Deserialize<'de> for GasText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        gas_value(&value).map(Self).map_err(de::Error::custom)
    }
}

/// A house operation's `client_id`: an integer from 0 to 2^53 - 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientId(pub u64);

impl<'de> Deserialize<'de> for ClientId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Value::deserialize(deserializer)?
            .as_u64()
            .filter(|n| *n <= MAX_JSON_INT)
            .map(Self)
            .ok_or_else(|| de::Error::custom("a client_id from 0 to 2^53 - 1"))
    }
}

/// A fenced sweep request (plan 1zr section 6).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sweep {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The `USDT/*` Ethereum rail.
    pub rail: Rail,
    /// The seat address swept.
    pub source: AddressText,
    /// The amount, in micro-USDT.
    pub amount: Amount,
    /// The request's key in the house operations' one space.
    pub client_id: ClientId,
}

impl Sweep {
    /// The `sweep_requested` record of the request.
    ///
    /// # Errors
    /// Fails for a body the record grammar refuses.
    pub fn record(&self) -> Result<fbx_journal::CustodyEvent, String> {
        fbx_journal::CustodyEvent::pilot_rules(
            "sweep_requested",
            &serde_json::json!({
                "amount": self.amount.0.to_string(),
                "client_id": self.client_id.0,
                "rail": self.rail.0,
                "source": self.source.0,
            }),
        )
        .map_err(|e| e.to_string())
    }
}

/// A fenced top-up request (plan 1zr section 6).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopUp {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The `ETH/*` Ethereum rail.
    pub rail: Rail,
    /// The seat address topped up.
    pub destination: AddressText,
    /// The amount, in wei.
    pub amount: Amount,
    /// The request's key in the house operations' one space.
    pub client_id: ClientId,
    /// The id of the sweep it serves.
    pub sweep: Positive,
}

impl TopUp {
    /// The `top_up_requested` record of the request.
    ///
    /// # Errors
    /// Fails for a body the record grammar refuses.
    pub fn record(&self) -> Result<fbx_journal::CustodyEvent, String> {
        fbx_journal::CustodyEvent::pilot_rules(
            "top_up_requested",
            &serde_json::json!({
                "amount": self.amount.0.to_string(),
                "client_id": self.client_id.0,
                "destination": self.destination.0,
                "rail": self.rail.0,
                "sweep": self.sweep.0,
            }),
        )
        .map_err(|e| e.to_string())
    }
}

/// A fenced failed execution of an attempt (plan 1zr section 6).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionFailed {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The operation's id.
    pub id: Positive,
    /// The attempt.
    pub attempt: Positive,
    /// The attempt's txid.
    pub txid: Hash32,
    /// The block whose receipt has status 0.
    pub block: BlockText,
    /// The receipt's gas.
    pub gas: GasText,
}

/// The two operator signatures a signed call carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signatures(pub [OperatorSignature; 2]);

impl<'de> Deserialize<'de> for Signatures {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        operators_value(&value).map(Self).map_err(de::Error::custom)
    }
}

/// A positive call count: an id, an attempt or an occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Positive(pub u64);

impl<'de> Deserialize<'de> for Positive {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        positive(&value).map(Self).map_err(de::Error::custom)
    }
}

/// An unsigned base-unit amount in the record amount grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Amount(pub u128);

impl<'de> Deserialize<'de> for Amount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        amount_value(&value).map(Self).map_err(de::Error::custom)
    }
}

/// A signed base-unit amount in the record signed-amount grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignedAmount(pub i128);

impl<'de> Deserialize<'de> for SignedAmount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        signed_value(&value).map(Self).map_err(de::Error::custom)
    }
}

/// A 32-byte hash or transaction id, as 64 lower-case hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hash32(pub [u8; 32]);

impl<'de> Deserialize<'de> for Hash32 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        hex_array::<32>(&text)
            .map(Self)
            .ok_or_else(|| de::Error::custom("expected 64 lower-case hexadecimal digits"))
    }
}

/// A serialized transaction, as lower-case hexadecimal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tx(pub Vec<u8>);

impl<'de> Deserialize<'de> for Tx {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let bytes = lowercase_hex(&text)
            .ok_or_else(|| de::Error::custom("expected lower-case hexadecimal of even length"))?;
        let chars = bytes.len().saturating_mul(2);
        if bytes.is_empty() || chars > MAX_TX_HEX {
            return Err(de::Error::custom("a tx of 2 to 2^20 hex characters"));
        }
        Ok(Self(bytes))
    }
}

/// A nonce, as 32 lower-case hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nonce(pub u128);

impl<'de> Deserialize<'de> for Nonce {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        hex_array::<16>(&text)
            .map(u128::from_be_bytes)
            .map(Self)
            .ok_or_else(|| de::Error::custom("expected 32 lower-case hexadecimal digits"))
    }
}

/// An optional whole-number change, at most 2^53 - 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change(pub Option<u64>);

impl<'de> Deserialize<'de> for Change {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Value::deserialize(deserializer)? {
            Value::Null => Ok(Self(None)),
            value => value
                .as_u64()
                .filter(|index| *index <= MAX_JSON_INT)
                .map(|index| Self(Some(index)))
                .ok_or_else(|| {
                    de::Error::custom("a change that is not an integer up to 2^53 - 1 or null")
                }),
        }
    }
}

/// An optional record time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Expiry(pub Option<UtcMicros>);

impl<'de> Deserialize<'de> for Expiry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Value::deserialize(deserializer)? {
            Value::Null => Ok(Self(None)),
            value @ Value::String(_) => time_value(&value)
                .map(|time| Self(Some(time)))
                .map_err(de::Error::custom),
            _ => Err(de::Error::custom("an expiry that is not a time or null")),
        }
    }
}

/// An optional 1 to 1,024 code point text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason(pub Option<String>);

impl<'de> Deserialize<'de> for Reason {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Value::deserialize(deserializer)? {
            Value::Null => Ok(Self(None)),
            Value::String(text) if text_ok(&text) => Ok(Self(Some(text))),
            _ => Err(de::Error::custom(
                "a reason that is not 1 to 1,024 code points without control characters, or null",
            )),
        }
    }
}

/// A 1 to 1,024 code point text without control characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text(pub String);

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text_ok(&text) {
            Ok(Self(text))
        } else {
            Err(de::Error::custom(
                "text that is not 1 to 1,024 code points without control characters",
            ))
        }
    }
}

/// An attempt kind name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kind(pub AttemptKind);

impl<'de> Deserialize<'de> for Kind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        match text.as_str() {
            "send" => Ok(Self(AttemptKind::Send)),
            "bump" => Ok(Self(AttemptKind::Bump)),
            "cancel" => Ok(Self(AttemptKind::Cancel)),
            _ => Err(de::Error::custom("unknown attempt kind")),
        }
    }
}

/// A broadcast result name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome(pub BroadcastResult);

impl<'de> Deserialize<'de> for Outcome {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        match text.as_str() {
            "broadcast" => Ok(Self(BroadcastResult::Broadcast)),
            "refused" => Ok(Self(BroadcastResult::Refused)),
            "unknown" => Ok(Self(BroadcastResult::Unknown)),
            _ => Err(de::Error::custom("unknown broadcast result")),
        }
    }
}

/// A cursor feed name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeedName(pub Feed);

impl<'de> Deserialize<'de> for FeedName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        match text.as_str() {
            "deposits" => Ok(Self(Feed::Deposits)),
            _ => Err(de::Error::custom("unknown feed")),
        }
    }
}

/// An asset name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetName(pub Asset);

impl<'de> Deserialize<'de> for AssetName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        match text.as_str() {
            "BTC" => Ok(Self(Asset::Btc)),
            "ETH" => Ok(Self(Asset::Eth)),
            "TRX" => Ok(Self(Asset::Trx)),
            "USDT" => Ok(Self(Asset::Usdt)),
            _ => Err(de::Error::custom("unknown asset")),
        }
    }
}

/// A cause the custody service pauses a rail for: one of a `rail_paused` record's causes that
/// carries no operator signature (spec 1o section 3, `rail_pause`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseCause(pub String);

impl<'de> Deserialize<'de> for PauseCause {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if !["node", "provider", "uncertain_send", "usdt_check"].contains(&text.as_str()) {
            return Err(de::Error::custom(
                "not a cause the custody service pauses for",
            ));
        }
        Ok(Self(text))
    }
}

/// An operator's public key, as 64 lower-case hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperatorText(pub OperatorKey);

impl<'de> Deserialize<'de> for OperatorText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        OperatorKey::from_str(&text)
            .map(Self)
            .map_err(|e| de::Error::custom(e.to_string()))
    }
}

/// A house adjustment's reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdjustReasonText(pub AdjustReason);

impl<'de> Deserialize<'de> for AdjustReasonText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        match text.as_str() {
            "loss" => Ok(Self(AdjustReason::Loss)),
            "gain" => Ok(Self(AdjustReason::Gain)),
            "seed" => Ok(Self(AdjustReason::Seed)),
            _ => Err(de::Error::custom("unknown house adjustment reason")),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AssetLimitsWire {
    ceiling: Value,
    day: Value,
    #[serde(default, deserialize_with = "present")]
    deposit_day: Option<Value>,
    exchange_day: Value,
    net: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MarketWire {
    max_lots: Value,
    max_open: Value,
    max_price: Value,
    max_value: Value,
    min_price: Value,
}

fn optional_amount(value: &Value) -> Result<Option<u128>, String> {
    match value {
        Value::Null => Ok(None),
        _ => amount_value(value).map(Some),
    }
}

fn whole(value: &Value, what: &str) -> Result<u64, String> {
    value
        .as_u64()
        .ok_or_else(|| format!("{what} that is not a whole number"))
}

fn asset_limits(asset: Asset, wire: &AssetLimitsWire) -> Result<AssetLimits, String> {
    let ceiling = amount_value(&wire.ceiling)?;
    if ceiling == 0 || ceiling > hard_maximum(asset) {
        return Err("a ceiling outside 1 and its hard maximum".to_owned());
    }
    Ok(AssetLimits {
        ceiling,
        day: optional_amount(&wire.day)?,
        exchange_day: optional_amount(&wire.exchange_day)?,
        net: optional_amount(&wire.net)?,
    })
}

fn limits_value(value: &Value) -> Result<Limits, String> {
    let wire: BTreeMap<String, AssetLimitsWire> =
        serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
    let keys: Vec<&str> = wire.keys().map(String::as_str).collect();
    if keys != ["BTC", "ETH", "TRX", "USDT"] {
        return Err("a limits map other than one entry per asset".to_owned());
    }
    let mut limits = Limits::certification();
    let mut days = [None; 4];
    let mut any = false;
    let mut all = true;
    for (slot, (name, asset)) in [
        ("BTC", Asset::Btc),
        ("ETH", Asset::Eth),
        ("TRX", Asset::Trx),
        ("USDT", Asset::Usdt),
    ]
    .into_iter()
    .enumerate()
    {
        let entry = wire
            .get(name)
            .ok_or_else(|| format!("a limits map without {name}"))?;
        limits = limits.with(asset, asset_limits(asset, entry)?);
        match &entry.deposit_day {
            Some(value) => {
                any = true;
                days[slot] = optional_amount(value)?;
            }
            None => all = false,
        }
    }
    if any && !all {
        return Err("a limits map with deposit_day on some assets and not others".to_owned());
    }
    if all {
        limits = limits.with_deposit_day(days);
    }
    limits.check(&[]).map_err(|e| e.to_string())?;
    Ok(limits)
}

fn markets_value(value: &Value) -> Result<MarketLimits, String> {
    let wire: BTreeMap<String, MarketWire> =
        serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
    let keys: Vec<&str> = wire.keys().map(String::as_str).collect();
    if keys != ["BTC-USDT"] {
        return Err("a markets map other than one entry, BTC-USDT".to_owned());
    }
    let entry = wire
        .get("BTC-USDT")
        .ok_or("a markets map without BTC-USDT")?;
    let max_open = u32::try_from(whole(&entry.max_open, "max_open")?).map_err(|e| e.to_string())?;
    let markets = MarketLimits {
        max_lots: whole(&entry.max_lots, "max_lots")?,
        max_open,
        max_price: whole(&entry.max_price, "max_price")?,
        max_value: amount_value(&entry.max_value)?,
        min_price: whole(&entry.min_price, "min_price")?,
    };
    markets.check().map_err(|e| e.to_string())?;
    Ok(markets)
}

/// The business limits a limits change carries, in the record grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitsText(pub Limits);

impl<'de> Deserialize<'de> for LimitsText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        limits_value(&value).map(Self).map_err(de::Error::custom)
    }
}

/// The market limits a limits change carries, in the record grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarketsText(pub MarketLimits);

impl<'de> Deserialize<'de> for MarketsText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        markets_value(&value).map(Self).map_err(de::Error::custom)
    }
}

/// One entry of a pending deposit report.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingDeposit {
    /// The full transfer identity.
    pub identity: IdentityText,
    /// The confirmations the rail shows.
    pub confirmations: u64,
}

/// One entry of a pending withdrawal report.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingWithdrawal {
    /// The withdrawal's id.
    pub id: Positive,
    /// The attempt.
    pub attempt: Positive,
    /// The confirmations the rail shows.
    pub confirmations: u64,
}

/// One rail's height in a reconciliation.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RailHeightText {
    /// The block.
    pub block: BlockText,
    /// The rail.
    pub rail: Rail,
}

/// One final attempt the chain shows but the journal does not hold.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalOutText {
    /// What left the holdings.
    pub amount: Amount,
    /// The attempt.
    pub attempt: Positive,
    /// The withdrawal's id.
    pub id: Positive,
}

/// A lease grant or renewal request.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    /// The requesting holder.
    pub holder: Holder,
}

/// A read restricted to one rail.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RailQuery {
    /// The requested rail.
    pub rail: Rail,
}

/// A read naming one asset.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetQuery {
    /// The requested asset.
    pub asset: AssetName,
}

/// A read of the writer's cap usage for one account and asset (plan 1zb section 16.2, gap 4).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsUsageQuery {
    /// The requested asset.
    pub asset: AssetName,
    /// The requested account.
    pub account: Holder,
}

/// A verifier's segment-definition page request (spec 1n section 3).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SegmentDefinitionsQuery {
    /// The walk's generation; when given, it must be the active one.
    pub generation: Option<GenerationText>,
    /// The segment end the page follows, 0 for the first page.
    pub after: Option<Decimal>,
    /// The segment end the page stops at.
    pub through: Option<Decimal>,
    /// A page of 1 to 100 segments; 100 when not given.
    pub limit: Option<PageLimit>,
}

/// A fenced address assignment.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Address {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The account identifier.
    pub account: Holder,
    /// The assigned rail.
    pub rail: Rail,
    /// The assigned address.
    pub address: AddressText,
}

/// A fenced credit of a transfer the custody service saw.
#[derive(Debug, Deserialize)]
#[serde(try_from = "CreditFields")]
pub struct Credit {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The credit's rail.
    pub rail: Rail,
    /// The transfer identity.
    pub identity: IdentityText,
    /// The block the transfer is in.
    pub block: BlockText,
    /// The addresses the transfer came from, a field of a mainnet journal's credit only (spec
    /// 1o section 3, "`credit`'s `origin`").
    pub origin: Option<Origin>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreditFields {
    holder: Holder,
    token: i64,
    rail: Rail,
    identity: IdentityText,
    block: BlockText,
    #[serde(default, deserialize_with = "present")]
    origin: Option<Origin>,
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

impl TryFrom<CreditFields> for Credit {
    type Error = String;

    fn try_from(fields: CreditFields) -> Result<Self, Self::Error> {
        let ethereum = fields
            .rail
            .0
            .split_once('/')
            .is_some_and(|(_, network)| fbx_journal::is_ethereum_network(network));
        if ethereum
            && fields
                .origin
                .as_ref()
                .is_some_and(|origin| !matches!(origin.0.as_slice(), [Some(_)]))
        {
            return Err("an Ethereum origin is one address".to_owned());
        }
        Ok(Self {
            holder: fields.holder,
            token: fields.token,
            rail: fields.rail,
            identity: fields.identity,
            block: fields.block,
            origin: fields.origin,
        })
    }
}

/// A deposit's origin with record format 2's grammar: at least one entry, `null` at most once
/// and first, then addresses, sorted and distinct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin(pub Vec<Option<String>>);

impl<'de> Deserialize<'de> for Origin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Value::Array(entries) = Value::deserialize(deserializer)? else {
            return Err(de::Error::custom("an origin that is not an array"));
        };
        let mut origin = Vec::with_capacity(entries.len());
        for (at, entry) in entries.into_iter().enumerate() {
            match entry {
                Value::Null if at == 0 => origin.push(None),
                Value::String(address) if address_ok(&address) => origin.push(Some(address)),
                _ => {
                    return Err(de::Error::custom(
                        "an origin entry that is not an address, or a null after the first",
                    ));
                }
            }
        }
        let addresses: Vec<&String> = origin.iter().flatten().collect();
        if origin.is_empty() || addresses.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(de::Error::custom(
                "an origin that is empty, or whose addresses are not sorted and distinct",
            ));
        }
        Ok(Self(origin))
    }
}

/// An authorization's outpoints or nonce, with record format 2's "Inputs or nonce" grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputsOrNonce(pub fbx_journal::InputsOrNonce);

impl<'de> Deserialize<'de> for InputsOrNonce {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Value::deserialize(deserializer)? {
            Value::Array(points) => {
                let mut outpoints = Vec::with_capacity(points.len());
                for point in &points {
                    fields(point, &["txid", "vout"]).map_err(de::Error::custom)?;
                    let txid = member(point, "txid")
                        .map_err(de::Error::custom)?
                        .as_str()
                        .filter(|txid| hex_array::<32>(txid).is_some())
                        .ok_or_else(|| {
                            de::Error::custom("an outpoint txid of 64 lower-case hex")
                        })?;
                    let vout = member(point, "vout")
                        .map_err(de::Error::custom)?
                        .as_u64()
                        .and_then(|vout| u32::try_from(vout).ok())
                        .ok_or_else(|| de::Error::custom("an outpoint vout from 0 to 2^32 - 1"))?;
                    outpoints.push(fbx_journal::Outpoint {
                        txid: txid.to_owned(),
                        vout,
                    });
                }
                if outpoints.is_empty()
                    || outpoints
                        .windows(2)
                        .any(|pair| (&pair[0].txid, pair[0].vout) >= (&pair[1].txid, pair[1].vout))
                {
                    return Err(de::Error::custom(
                        "outpoints that are empty, or not sorted and distinct",
                    ));
                }
                Ok(Self(fbx_journal::InputsOrNonce::Outpoints(outpoints)))
            }
            value => value
                .as_u64()
                .filter(|nonce| *nonce <= MAX_JSON_INT)
                .map(|nonce| Self(fbx_journal::InputsOrNonce::Nonce(nonce)))
                .ok_or_else(|| de::Error::custom("a nonce from 0 to 2^53 - 1, or outpoints")),
        }
    }
}

/// A fenced removal of a live disposition.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Removed {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The transfer identity.
    pub identity: IdentityText,
    /// The disposition occurrence.
    pub occurrence: Positive,
}

/// A display-only pending report for one rail.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pending {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The reported rail.
    pub rail: Rail,
    /// The rail's pending deposits, at most 1,000.
    #[serde(deserialize_with = "bounded")]
    pub deposits: Vec<PendingDeposit>,
    /// The rail's pending withdrawals, at most 1,000.
    #[serde(deserialize_with = "bounded")]
    pub attempts: Vec<PendingWithdrawal>,
}

/// A fenced withdrawal preparation.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prepared {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The withdrawal's id.
    pub id: Positive,
    /// The attempt.
    pub attempt: Positive,
    /// The attempt's kind.
    pub kind: Kind,
    /// The serialized transaction.
    pub tx: Tx,
    /// The transaction id.
    pub txid: Hash32,
    /// The network fee.
    pub network_fee: Amount,
    /// The change output's value, when there is one.
    pub change: Change,
    /// The transaction's expiry, when there is one.
    pub expiry: Expiry,
}

/// A fenced broadcast result.
#[derive(Debug, Deserialize)]
#[serde(try_from = "BroadcastFields")]
pub struct Broadcast {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The withdrawal's id.
    pub id: Positive,
    /// The attempt.
    pub attempt: Positive,
    /// What the network answered.
    pub result: Outcome,
    /// The network's refusal reason, when it refused.
    pub reason: Reason,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BroadcastFields {
    holder: Holder,
    token: i64,
    id: Positive,
    attempt: Positive,
    result: Outcome,
    reason: Reason,
}

impl TryFrom<BroadcastFields> for Broadcast {
    type Error = String;

    fn try_from(fields: BroadcastFields) -> Result<Self, Self::Error> {
        if fields.reason.0.is_some() && !matches!(fields.result.0, BroadcastResult::Refused) {
            return Err("a reason only with a refused result".to_owned());
        }
        Ok(Self {
            holder: fields.holder,
            token: fields.token,
            id: fields.id,
            attempt: fields.attempt,
            result: fields.result,
            reason: fields.reason,
        })
    }
}

/// A fenced withdrawal sent record.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sent {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The withdrawal's id.
    pub id: Positive,
    /// The attempt.
    pub attempt: Positive,
    /// The transaction id.
    pub txid: Hash32,
}

/// Where a recovered attempt landed (plan 1zzc section 15, form (a)).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveredLanding {
    /// The attempt's transaction id.
    pub txid: Hash32,
    /// The block it is final in.
    pub block: BlockText,
    /// The network fee it paid.
    pub network_fee: Amount,
}

/// A fenced recovery preparation and its final completion (plan 1zzc section 15, form (a)).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recovered {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The withdrawal's id.
    pub id: Positive,
    /// The attempt.
    pub attempt: Positive,
    /// The attempt's kind.
    pub kind: Kind,
    /// The serialized transaction.
    pub tx: Tx,
    /// The transaction id.
    pub txid: Hash32,
    /// The network fee.
    pub network_fee: Amount,
    /// The change output's value, when there is one.
    pub change: Change,
    /// The transaction's expiry, when there is one.
    pub expiry: Expiry,
    /// Where it landed.
    pub landing: RecoveredLanding,
    /// The receipt's gas on an Ethereum rail; null or absent on a Bitcoin one.
    #[serde(default)]
    pub gas: Option<GasText>,
}

/// Where a recovered attempt was mined and reverted (plan 1zzc section 15, form (b)).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveredExecution {
    /// The attempt's transaction id.
    pub txid: Hash32,
    /// The block whose receipt has status 0.
    pub block: BlockText,
}

/// A fenced recovery preparation and its final failed execution (plan 1zzc section 15, form
/// (b)).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveredExecuted {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The withdrawal's id.
    pub id: Positive,
    /// The attempt.
    pub attempt: Positive,
    /// The attempt's kind.
    pub kind: Kind,
    /// The serialized transaction.
    pub tx: Tx,
    /// The transaction id.
    pub txid: Hash32,
    /// The network fee.
    pub network_fee: Amount,
    /// The change output's value, when there is one.
    pub change: Change,
    /// The transaction's expiry, when there is one.
    pub expiry: Expiry,
    /// Where it was mined and reverted.
    pub landing: RecoveredExecution,
    /// The receipt's gas.
    pub gas: GasText,
}

impl Recovered {
    /// The `withdrawal_prepared` the call carries, without its fence.
    #[must_use]
    pub fn preparation(&self) -> fbx_journal::CustodyEvent {
        fbx_journal::CustodyEvent::WithdrawalPrepared {
            id: self.id.0,
            attempt: self.attempt.0,
            kind: self.kind.0,
            change: self.change.0,
            expiry: self.expiry.0,
            network_fee: self.network_fee.0,
            tx: self.tx.0.clone(),
            txid: self.txid.0,
        }
    }
}

impl RecoveredExecuted {
    /// The `withdrawal_prepared` the call carries, without its fence.
    #[must_use]
    pub fn preparation(&self) -> fbx_journal::CustodyEvent {
        fbx_journal::CustodyEvent::WithdrawalPrepared {
            id: self.id.0,
            attempt: self.attempt.0,
            kind: self.kind.0,
            change: self.change.0,
            expiry: self.expiry.0,
            network_fee: self.network_fee.0,
            tx: self.tx.0.clone(),
            txid: self.txid.0,
        }
    }
}

/// A fenced completion of an attempt in a block.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Completed {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The withdrawal's id.
    pub id: Positive,
    /// The attempt.
    pub attempt: Positive,
    /// The transaction id.
    pub txid: Hash32,
    /// The block the attempt landed in.
    pub block: BlockText,
    /// The network fee.
    pub network_fee: Amount,
    /// The receipt's gas when the field is present, `Some(None)` for a null `gas`: a field of a
    /// pilot-rules journal's call only (plan 1zr section 6).
    #[serde(default, deserialize_with = "present")]
    pub gas: Option<Option<GasText>>,
}

/// A fenced reopening of a failed attempt.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reopened {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The withdrawal's id.
    pub id: Positive,
    /// The attempt.
    pub attempt: Positive,
    /// The completion occurrence being reopened.
    pub occurrence: Positive,
}

/// A fenced second payment of a withdrawal.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaidTwice {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The withdrawal's id.
    pub id: Positive,
    /// The attempt.
    pub attempt: Positive,
    /// The transaction id.
    pub txid: Hash32,
    /// The block the second payment landed in.
    pub block: BlockText,
    /// The amount the second payment moved.
    pub amount: Amount,
    /// The network fee.
    pub network_fee: Amount,
    /// The receipt's gas when the field is present, `Some(None)` for a null `gas`: a field of a
    /// pilot-rules journal's call only (plan 1zr section 6).
    #[serde(default, deserialize_with = "present")]
    pub gas: Option<Option<GasText>>,
}

/// A fenced reversal of a second payment.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaidTwiceReversed {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The withdrawal's id.
    pub id: Positive,
    /// The attempt.
    pub attempt: Positive,
    /// The second payment's occurrence.
    pub occurrence: Positive,
}

/// A fenced failure with its spenders' proof.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Failed {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The withdrawal's id.
    pub id: Positive,
    /// The proof the attempt can never land.
    pub proof: ProofText,
    /// The network fee.
    pub network_fee: Amount,
}

/// A fenced reversal of a failure.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FailureReversed {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The withdrawal's id.
    pub id: Positive,
    /// The failure occurrence.
    pub occurrence: Positive,
}

/// A fenced custody cursor advance.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The cursor's rail.
    pub rail: Rail,
    /// The feed the cursor follows.
    pub feed: FeedName,
    /// The newest block the feed saw.
    pub position: BlockText,
}

/// A fenced authorization of an attempt's exact terms (spec 1o section 3, `authorize`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Authorize {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The withdrawal's id.
    pub id: Positive,
    /// The attempt.
    pub attempt: Positive,
    /// The attempt's kind.
    pub kind: Kind,
    /// The address it pays.
    pub destination: AddressText,
    /// The amount it pays, in base units.
    pub amount: Amount,
    /// The outpoints or the nonce it spends.
    pub inputs_or_nonce: InputsOrNonce,
}

impl Authorize {
    /// The `attempt_authorized` record of these terms, journaled under `fence`.
    #[must_use]
    pub fn record(self, fence: u64) -> fbx_journal::PilotKind {
        fbx_journal::PilotKind::AttemptAuthorized {
            amount: self.amount.0.to_string(),
            attempt: self.attempt.0,
            destination: self.destination.0,
            fence,
            id: self.id.0,
            inputs_or_nonce: self.inputs_or_nonce.0,
            kind: attempt_name(self.kind.0).to_owned(),
        }
    }
}

/// A fenced pause of a rail for a cause (spec 1o section 3, `rail_pause`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RailPause {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The rail to pause.
    pub rail: Rail,
    /// Why.
    pub cause: PauseCause,
}

/// A fenced change of a rail's funding stop (spec 1o section 3, `funding_stop`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FundingStop {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The rail.
    pub rail: Rail,
    /// Whether the stop is on.
    pub on: bool,
}

/// A fenced custody cut.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cut {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The cut's asset.
    pub asset: AssetName,
}

/// A fenced reconciliation of an outstanding cut.
#[derive(Debug, Deserialize)]
#[serde(try_from = "ReconcileFields")]
pub struct Reconcile {
    /// The lease holder.
    pub holder: Holder,
    /// The persisted fencing token.
    pub token: i64,
    /// The reconciled asset.
    pub asset: AssetName,
    /// The cut the reconciliation is for.
    pub cut: PositionText,
    /// The rails' heights.
    pub heights: Vec<RailHeightText>,
    /// What the chain holds.
    pub holdings: Amount,
    /// Deposits the chain shows as final that the journal does not hold.
    pub final_unjournaled_in: Vec<IdentityText>,
    /// Attempts the chain shows as final that the journal does not hold.
    pub final_unjournaled_out: Vec<FinalOutText>,
    /// Transfer identities to accounts that are not ours.
    pub foreign: Vec<IdentityText>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReconcileFields {
    holder: Holder,
    token: i64,
    asset: AssetName,
    cut: PositionText,
    heights: Vec<RailHeightText>,
    holdings: Amount,
    final_unjournaled_in: Vec<IdentityText>,
    final_unjournaled_out: Vec<FinalOutText>,
    foreign: Vec<IdentityText>,
}

impl TryFrom<ReconcileFields> for Reconcile {
    type Error = String;

    fn try_from(fields: ReconcileFields) -> Result<Self, Self::Error> {
        if !rising(&fields.heights, |height| Ok(height.rail.0.clone()))? {
            return Err("heights that are not by rail, once each".to_owned());
        }
        if !rising(&fields.final_unjournaled_in, |identity| {
            fbx_server::identity_json(&identity.0)
        })? {
            return Err("final_unjournaled_in that is not by canonical identity JSON".to_owned());
        }
        if !rising(&fields.foreign, |identity| {
            fbx_server::identity_json(&identity.0)
        })? {
            return Err("foreign that is not by canonical identity JSON".to_owned());
        }
        if !fields
            .final_unjournaled_out
            .windows(2)
            .all(|pair| (pair[0].id.0, pair[0].attempt.0) < (pair[1].id.0, pair[1].attempt.0))
        {
            return Err(
                "final_unjournaled_out that is not by id then attempt, once each".to_owned(),
            );
        }
        Ok(Self {
            holder: fields.holder,
            token: fields.token,
            asset: fields.asset,
            cut: fields.cut,
            heights: fields.heights,
            holdings: fields.holdings,
            final_unjournaled_in: fields.final_unjournaled_in,
            final_unjournaled_out: fields.final_unjournaled_out,
            foreign: fields.foreign,
        })
    }
}

fn rising<T>(items: &[T], key: impl Fn(&T) -> Result<String, String>) -> Result<bool, String> {
    let keys = items.iter().map(key).collect::<Result<Vec<_>, _>>()?;
    Ok(keys.windows(2).all(|pair| pair[0] < pair[1]))
}

/// An operator's test-journal house address assignment.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HouseAddress {
    /// The assigned rail.
    pub rail: Rail,
    /// The assigned address.
    pub address: AddressText,
}

/// An operator's credit of a suspense account's transfer.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuspenseCredit {
    /// The transfer identity.
    pub identity: IdentityText,
    /// The suspense disposition occurrence.
    pub occurrence: Positive,
    /// The account to credit.
    pub account: Holder,
    /// The signing operator's key.
    pub operator: OperatorText,
    /// The operator's evidence.
    pub evidence: Text,
}

/// An operator's house adjustment.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HouseAdjust {
    /// The adjusted asset.
    pub asset: AssetName,
    /// The signed amount.
    pub amount: SignedAmount,
    /// Why the house was adjusted.
    pub reason: AdjustReasonText,
    /// The operator's evidence.
    pub evidence: Text,
    /// The nonce, used once.
    pub nonce: Nonce,
    /// The two operators' signatures.
    pub operators: Signatures,
}

/// An operator's limits change.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsChange {
    /// The business limits.
    pub limits: LimitsText,
    /// The market limits.
    pub markets: MarketsText,
    /// The nonce, used once.
    pub nonce: Nonce,
    /// The two operators' signatures.
    pub operators: Signatures,
}

/// A verifier's checkpoint submission.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedRunSubmission {
    /// The backup bucket the verifier read.
    pub bucket: Text,
    /// The active generation the checkpoint is on.
    pub generation: GenerationText,
    /// The journal sequence number of the checkpoint.
    pub seq: Positive,
    /// The checkpoint record's hash.
    pub hash: Hash32,
    /// The trusted time of the verification.
    pub verified_at: TimeText,
}

impl VerifiedRunSubmission {
    /// Builds the position whose acceptance the service decides.
    #[must_use]
    pub fn position(&self) -> crate::BackupPosition {
        crate::BackupPosition {
            bucket: self.bucket.0.clone(),
            checkpoint: fbx_journal::Checkpoint::new(
                Position::new(self.generation.0, self.seq.0),
                fbx_journal::RecordHash::from_bytes(self.hash.0),
            ),
            verified_at: self.verified_at.0,
        }
    }
}

/// A service reply, including the head the entire operation left for archive gating.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteAnswer<T> {
    /// The record the operation answers.
    pub position: Position,
    /// Whether this operation wrote that record.
    pub first: bool,
    /// The journal head after the operation completed.
    pub head: Position,
    /// Call-specific response fields.
    pub extras: T,
}

impl<T> WriteAnswer<T> {
    /// Makes a reply with an explicit record, first flag, call head and extras.
    #[must_use]
    pub const fn new(position: Position, first: bool, head: Position, extras: T) -> Self {
        Self {
            position,
            first,
            head,
            extras,
        }
    }
}

/// A credit's answer: the disposition the writer watched, its occurrence, and its reason when it
/// has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispositionAnswer {
    /// The disposition kind.
    pub kind: &'static str,
    /// Why the transfer went to suspense or quarantine.
    pub reason: Option<&'static str>,
    /// The disposition occurrence.
    pub occurrence: u64,
}

impl DispositionAnswer {
    /// Builds the answer from the disposition the writer watched.
    #[must_use]
    pub fn new(view: &fbx_server::DispositionView) -> Self {
        let (kind, reason) = match view.kind {
            fbx_server::Disposed::Credited => ("credited", None),
            fbx_server::Disposed::Suspense(reason) => ("suspense", Some(suspense_name(reason))),
            fbx_server::Disposed::House => ("house_funded", None),
            fbx_server::Disposed::Foreign => ("foreign", None),
            fbx_server::Disposed::Quarantined(reason) => {
                ("quarantined", Some(quarantine_name(reason)))
            }
        };
        Self {
            kind,
            reason,
            occurrence: view.occurrence,
        }
    }
}

/// A completion's or paid-twice record's answer: the live occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OccurrenceAnswer {
    /// The live occurrence of the record the call answered.
    pub occurrence: u64,
}

/// A reopening's answer: how many records the call wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordsAnswer {
    /// One, or three for the three-record form.
    pub records: u64,
}

/// An authorization's answer: the fence of the record the call answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FenceAnswer {
    /// The custody lease token the record was journaled under.
    pub fence: u64,
}

/// A reconciliation's answer: holdings + outs - ins - owed at the cut, and the record's time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DifferenceAnswer {
    /// The difference the reconciliation recorded, negative for a shortage.
    pub difference: i128,
    /// The journal time of the reconciliation record.
    pub time: UtcMicros,
}

const fn suspense_name(reason: fbx_journal::SuspenseReason) -> &'static str {
    match reason {
        fbx_journal::SuspenseReason::BelowMinimum => "below_minimum",
        fbx_journal::SuspenseReason::UnassignedAddress => "unassigned_address",
        fbx_journal::SuspenseReason::WrongAsset => "wrong_asset",
        fbx_journal::SuspenseReason::OverLimit => "over_limit",
        fbx_journal::SuspenseReason::UnknownOrigin => "unknown_origin",
        fbx_journal::SuspenseReason::RailStopped => "rail_stopped",
    }
}

const fn quarantine_name(reason: fbx_journal::QuarantineReason) -> &'static str {
    match reason {
        fbx_journal::QuarantineReason::OverCeiling => "over_ceiling",
        fbx_journal::QuarantineReason::OverFlow => "over_flow",
    }
}

const fn attempt_name(kind: AttemptKind) -> &'static str {
    match kind {
        AttemptKind::Send => "send",
        AttemptKind::Bump => "bump",
        AttemptKind::Cancel => "cancel",
    }
}

const fn broadcast_name(result: BroadcastResult) -> &'static str {
    match result {
        BroadcastResult::Broadcast => "broadcast",
        BroadcastResult::Refused => "refused",
        BroadcastResult::Unknown => "unknown",
    }
}

const fn state_name(state: fbx_server::WithdrawalState) -> &'static str {
    match state {
        fbx_server::WithdrawalState::Requested => "requested",
        fbx_server::WithdrawalState::Cancelled => "cancelled",
        fbx_server::WithdrawalState::Sending => "sending",
        fbx_server::WithdrawalState::InFlight => "in_flight",
        fbx_server::WithdrawalState::Completed => "completed",
        fbx_server::WithdrawalState::Failed => "failed",
        fbx_server::WithdrawalState::Ambiguous => "ambiguous",
    }
}

fn account_text(account: fbx_core::AccountId) -> String {
    format!("{:032x}", account.get())
}

fn block_json(block: Block) -> Value {
    serde_json::json!({
        "hash": crate::signing::hex(&block.hash),
        "height": block.height,
    })
}

/// A cut's answer: W, the head the pair was allocated at, and what the journal owed there. The
/// call writes no record, so there is no position and no first flag (spec 1c section 5, `cut`).
#[must_use]
pub fn cut_answer(cut: &fbx_server::Cut) -> Value {
    serde_json::json!({
        "cut": {
            "generation": format!("{:032x}", cut.at.generation().get()),
            "seq": cut.at.seq(),
        },
        "owed": cut.owed.to_string(),
    })
}

fn position_json(position: Position) -> Value {
    serde_json::json!({
        "generation": format!("{:032x}", position.generation().get()),
        "seq": position.seq(),
    })
}

/// A journal read's answer (spec 1o section 3, `journal`; spec 1z section 5).
///
/// It holds the hash of the record at `seq` 1, whether the journal is mainnet, the rails of the
/// terms in force, and the `limits` and `markets` of `terms`, the generation's custody terms,
/// `null` without them.
///
/// # Errors
///
/// Fails if the terms' limits cannot be written as JSON.
pub fn journal_answer(
    launch: fbx_journal::RecordHash,
    mainnet: bool,
    rails: &[fbx_journal::Rail],
    terms: Option<&fbx_journal::Custody>,
) -> Result<Value, fbx_journal::JournalError> {
    let (limits, markets) = terms
        .map(fbx_journal::Custody::limits_wire)
        .transpose()?
        .unwrap_or((Value::Null, Value::Null));
    Ok(serde_json::json!({
        "launch": launch.to_string(),
        "limits": limits,
        "mainnet": mainnet,
        "markets": markets,
        "rails": rails.iter().map(|rail| {
            serde_json::json!({
                "minimum": rail.minimum.to_string(),
                "rail": rail.id,
                "token": rail.token,
            })
        }).collect::<Vec<Value>>(),
    }))
}

/// A reference price read's answer (spec 1o section 3, `reference_price`).
///
/// The custody price in US dollars for one whole BTC, its ticks of 0.01 USDT written with two
/// decimal places, and its age in milliseconds rounded up to the next whole one.
#[must_use]
pub fn reference_price_answer(price: fbx_core::Price, age: std::time::Duration) -> Value {
    let ticks = price.ticks();
    let whole = ticks.checked_div(100).unwrap_or(0);
    let cents = ticks.checked_rem(100).unwrap_or(0);
    let part = u128::from(age.subsec_nanos().checked_rem(1_000_000).unwrap_or(0) != 0);
    let age_ms = age
        .as_millis()
        .checked_add(part)
        .and_then(|ms| u64::try_from(ms).ok())
        .unwrap_or(u64::MAX);
    serde_json::json!({"price": format!("{whole}.{cents:02}"), "age_ms": age_ms})
}

/// A rail state read's answer (spec 1o section 3, `rail_state`).
#[must_use]
pub fn rail_state_answer(state: &fbx_server::RailState) -> Value {
    serde_json::json!({
        "paused": state.paused.iter().map(|(cause, at)| {
            serde_json::json!({"cause": cause, "position": position_json(*at)})
        }).collect::<Vec<Value>>(),
        "closing": state.closing,
        "funding_stop": state.funding_stop,
        "house": state.house.as_ref().map_or(Value::Null, |(address, at)| {
            serde_json::json!({"address": address, "position": position_json(*at)})
        }),
        "wallets": state.wallets.iter().map(|(address, wallet)| {
            serde_json::json!({"address": address, "state": wallet})
        }).collect::<Vec<Value>>(),
    })
}

/// A limits-usage read's answer (plan 1zb section 16.2, gap 4): the sums the admission
/// calculation holds, the caps in force and the position they were read at.
#[must_use]
pub fn limits_usage_answer(
    usage: &fbx_server::LimitsUsage,
    position: Position,
    asset: Asset,
    account: fbx_core::AccountId,
    day: u64,
) -> Value {
    serde_json::json!({
        "position": position_json(position),
        "asset": asset_name(asset),
        "account": format!("{:032x}", account.get()),
        "day": day,
        "limits": {
            "ceiling": usage.limits.ceiling.to_string(),
            "day": usage.limits.day.map(|d| d.to_string()),
            "deposit_day": usage.deposit_day.map(|d| d.to_string()),
            "exchange_day": usage.limits.exchange_day.map(|d| d.to_string()),
            "net": usage.limits.net.map(|d| d.to_string()),
        },
        "net": usage.net.to_string(),
        "withdrawals": {
            "account": usage.daily.to_string(),
            "exchange": usage.exchange_daily.to_string(),
        },
        "deposits": {
            "account": usage.credit.to_string(),
        },
        "house": usage.house.to_string(),
    })
}

const fn asset_name(asset: Asset) -> &'static str {
    match asset {
        Asset::Btc => "BTC",
        Asset::Eth => "ETH",
        Asset::Trx => "TRX",
        Asset::Usdt => "USDT",
    }
}

/// A cursors read's answer: the newest journaled block of each feed on the rail (spec 1c section
/// 5, `cursors`).
#[must_use]
pub fn cursors_answer(cursors: &[(Feed, Block)]) -> Value {
    serde_json::json!({
        "cursors": cursors.iter().map(|(feed, position)| {
            serde_json::json!({
                "feed": feed_name(*feed),
                "position": block_json(*position),
            })
        }).collect::<Vec<Value>>(),
    })
}

const fn feed_name(feed: Feed) -> &'static str {
    match feed {
        Feed::Deposits => "deposits",
    }
}

fn identity_json(identity: &Identity) -> Value {
    serde_json::json!({
        "amount": identity.amount.to_string(),
        "k": identity.k,
        "network": identity.network,
        "to": identity.to,
        "token": identity.token,
        "txid": crate::signing::hex(&identity.txid),
    })
}

fn disposition_json(view: &fbx_server::DispositionView) -> Value {
    serde_json::json!({
        "identity": identity_json(&view.identity),
        "occurrence": view.occurrence,
        "kind": DispositionAnswer::new(view).kind,
        "block": block_json(view.block),
        "live": view.live,
        "credited_to": view.credited_to.map(account_text),
    })
}

fn attempts_json(view: &fbx_server::WithdrawalView) -> Value {
    Value::Array(
        view.attempts
            .iter()
            .map(|attempt| {
                serde_json::json!({
                    "attempt": attempt.attempt,
                    "kind": attempt_name(attempt.kind),
                    "tx": crate::signing::hex(&attempt.tx),
                    "txid": crate::signing::hex(&attempt.txid),
                    "network_fee": attempt.network_fee.to_string(),
                    "change": attempt.change,
                    "expiry": attempt.expiry.map(time_text),
                    "sent": attempt.sent,
                    "broadcasts": attempt.broadcasts.iter().map(|(result, reason)| {
                        serde_json::json!({
                            "result": broadcast_name(*result),
                            "reason": reason,
                        })
                    }).collect::<Vec<Value>>(),
                })
            })
            .collect(),
    )
}

fn gas_json(gas: Option<fbx_server::Gas>) -> Value {
    gas.map_or(Value::Null, |gas| {
        serde_json::json!({
            "effective_price": gas.price.to_string(),
            "used": gas.used.to_string(),
        })
    })
}

fn outcomes_json(view: &fbx_server::WithdrawalView) -> Value {
    Value::Array(
        view.outcomes
            .iter()
            .map(|outcome| {
                let mut json = serde_json::json!({
                    "paid_twice": outcome.paid_twice,
                    "attempt": outcome.attempt,
                    "occurrence": outcome.occurrence,
                    "txid": crate::signing::hex(&outcome.txid),
                    "block": block_json(outcome.block),
                    "network_fee": outcome.network_fee.to_string(),
                    "live": outcome.live,
                });
                if let Some(gas) = outcome.gas {
                    json["gas"] = gas_json(Some(gas));
                }
                json
            })
            .collect(),
    )
}

/// A house operation's kind and the field that names its counterpart; a withdrawal keeps its
/// shape.
fn kind_json(json: &mut Value, view: &fbx_server::WithdrawalView) {
    match &view.kind {
        Some(fbx_server::OperationKind::Sweep { source }) => {
            json["kind"] = "sweep".into();
            json["source"] = source.clone().into();
        }
        Some(fbx_server::OperationKind::TopUp { sweep }) => {
            json["kind"] = "top_up".into();
            json["sweep"] = (*sweep).into();
        }
        None => {}
    }
}

fn executions_json(executions: &[fbx_server::ExecutionView]) -> Value {
    Value::Array(
        executions
            .iter()
            .map(|execution| {
                serde_json::json!({
                    "attempt": execution.attempt,
                    "occurrence": execution.occurrence,
                    "txid": crate::signing::hex(&execution.txid),
                    "block": block_json(execution.block),
                    "gas": gas_json(Some(execution.gas)),
                    "network_fee": execution.network_fee.to_string(),
                    "position": position_json(execution.position),
                    "live": execution.live,
                })
            })
            .collect(),
    )
}

fn failures_json(view: &fbx_server::WithdrawalView) -> Value {
    Value::Array(
        view.failures
            .iter()
            .map(|failure| {
                serde_json::json!({
                    "occurrence": failure.occurrence,
                    "proof": failure.proof.iter().map(|attempt| {
                        serde_json::json!({
                            "attempt": attempt.attempt,
                            "spenders": attempt.spenders.iter().map(|spender| {
                                let mut json = serde_json::json!({
                                    "block": block_json(spender.block),
                                    "txid": crate::signing::hex(&spender.txid),
                                });
                                if let Some(gas) = &failure.spender_gas {
                                    json["gas"] = gas_json(gas.get(&spender.txid).copied().flatten());
                                }
                                json
                            }).collect::<Vec<Value>>(),
                        })
                    }).collect::<Vec<Value>>(),
                    "network_fee": failure.network_fee.to_string(),
                    "live": failure.live,
                })
            })
            .collect(),
    )
}

fn resolutions_json(view: &fbx_server::WithdrawalView) -> Value {
    Value::Array(
        view.resolutions
            .iter()
            .map(|resolution| {
                serde_json::json!({
                    "attempt": resolution.attempt,
                    "occurrence": resolution.occurrence,
                    "decision": if resolution.paid { "paid" } else { "not_paid" },
                    "position": position_json(resolution.position),
                    "two_key": true,
                    "live": resolution.live,
                })
            })
            .collect(),
    )
}

fn authorizations_json(authorizations: &[fbx_server::AuthorizationView]) -> Value {
    Value::Array(
        authorizations
            .iter()
            .map(|authorization| {
                let mut json = serde_json::json!({
                    "attempt": authorization.attempt,
                    "kind": authorization.kind,
                    "destination": authorization.destination,
                    "amount": authorization.amount,
                    "inputs_or_nonce": authorization.inputs_or_nonce,
                    "fence": authorization.fence,
                    "position": position_json(authorization.position),
                    "live": authorization.live,
                });
                if let Some(time) = authorization.time {
                    json["time"] = Value::String(time_text(time));
                }
                if let Some(time_high) = authorization.time_high {
                    json["time_high"] = Value::String(time_text(time_high));
                }
                json
            })
            .collect(),
    )
}

/// A watch read's answer: every disposition the rail saw, latest occurrence first by journal
/// position, and every withdrawal on it (spec 1c section 5, `watch`).
///
/// In a mainnet journal each withdrawal also carries its authorizations, and one both operators
/// resolved carries its resolutions (plan 1zo).
#[must_use]
pub fn watch_answer(watch: &fbx_server::Watch) -> Value {
    serde_json::json!({
        "dispositions": watch.dispositions.iter().map(disposition_json).collect::<Vec<Value>>(),
        "withdrawals": watch.withdrawals.iter().map(|view| {
            let mut withdrawal = serde_json::json!({
                "id": view.id,
                "state": state_name(view.state),
                "attempts": attempts_json(view),
                "outcomes": outcomes_json(view),
                "failures": failures_json(view),
            });
            if !view.resolutions.is_empty() {
                withdrawal["resolutions"] = resolutions_json(view);
            }
            if let Some(authorizations) = &view.authorizations {
                withdrawal["authorizations"] = authorizations_json(authorizations);
            }
            kind_json(&mut withdrawal, view);
            if let Some(executions) = &view.executions {
                withdrawal["executions"] = executions_json(executions);
            }
            withdrawal
        }).collect::<Vec<Value>>(),
    })
}

/// A withdrawals read's answer: every withdrawal the state machine takes a new attempt of, with
/// its terms and its journaled attempts (spec 1c section 5, `withdrawals`).
#[must_use]
pub fn withdrawals_answer(views: &[fbx_server::WithdrawalView]) -> Value {
    serde_json::json!({
        "withdrawals": views.iter().map(|view| {
            let mut withdrawal = serde_json::json!({
                "id": view.id,
                "account": account_text(view.account),
                "to": view.to,
                "amount": view.amount.to_string(),
                "fee": view.fee.to_string(),
                "state": state_name(view.state),
                "may_prepare": view.may_prepare,
                "attempts": attempts_json(view),
                "outcomes": outcomes_json(view),
                "failures": failures_json(view),
            });
            kind_json(&mut withdrawal, view);
            withdrawal
        }).collect::<Vec<Value>>(),
    })
}

/// A verified-run read's answer: the backup position the service holds and the trusted time it
/// read it at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VerifiedRunAnswer {
    /// The backup bucket.
    pub bucket: String,
    /// The active generation, as 32 lower-case hexadecimal digits.
    pub generation: String,
    /// The journal sequence number of the verified checkpoint.
    pub seq: u64,
    /// The checkpoint record's hash, as 64 lower-case hexadecimal digits.
    pub hash: String,
    /// The trusted time of the verification, as YYYY-MM-DDThh:mm:ss.ffffffZ.
    pub verified_at: String,
}

impl VerifiedRunAnswer {
    /// Builds the answer from the position and time the service read at this use.
    #[must_use]
    pub fn new(run: &crate::BackupPosition) -> Self {
        Self {
            bucket: run.bucket.clone(),
            generation: format!("{:032x}", run.checkpoint.position.generation().get()),
            seq: run.checkpoint.position.seq(),
            hash: run.checkpoint.hash.to_string(),
            verified_at: time_text(run.verified_at),
        }
    }
}

/// A segment-definition page's answer: the active generation, the head the walk keeps, the
/// page's segments with their original generations, and the next cursor (spec 1n section 3).
#[must_use]
pub fn segment_definitions_answer(page: &fbx_io::SegmentDefinitions) -> Value {
    serde_json::json!({
        "generation": format!("{:032x}", page.generation.get()),
        "head": {
            "seq": page.head.position.seq(),
            "hash": page.head.hash.to_string(),
        },
        "segments": page.segments.iter().map(|segment| {
            serde_json::json!({
                "generation": format!("{:032x}", segment.generation.get()),
                "first_seq": segment.first_seq,
                "last_seq": segment.last_seq,
                "end_hash": segment.end_hash.to_string(),
            })
        }).collect::<Vec<Value>>(),
        "next": page.next,
    })
}

/// Maps a custody service failure to its internal HTTP status and JSON answer.
#[must_use]
pub fn error_answer(error: &crate::CustodyError) -> (u16, serde_json::Value) {
    match error {
        crate::CustodyError::Held => (409, serde_json::json!({"code": "held"})),
        crate::CustodyError::Lease => (409, serde_json::json!({"code": "lease"})),
        crate::CustodyError::Backup => (
            crate::unavailable::Unavailable::STATUS.as_u16(),
            crate::unavailable::Unavailable::Backup.body(),
        ),
        crate::CustodyError::Clock => (
            crate::unavailable::Unavailable::STATUS.as_u16(),
            crate::unavailable::Unavailable::Clock.body(),
        ),
        crate::CustodyError::Generation => (409, serde_json::json!({"code": "generation"})),
        crate::CustodyError::Malformed => (400, serde_json::json!({"code": "malformed"})),
        crate::CustodyError::Refused(reason) => (
            409,
            serde_json::json!({"code": "refused", "reason": reason}),
        ),
        crate::CustodyError::Failed(_) => (
            crate::unavailable::Unavailable::STATUS.as_u16(),
            crate::unavailable::Unavailable::Unavailable.body(),
        ),
    }
}
