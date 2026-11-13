//! Builds the schema's JSON-form values from the writer's state.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use fbx_journal::{Asset, Block, Position};

use super::{Value, order};

/// A text value.
pub(crate) fn text(s: &str) -> Value {
    Value::Text(s.to_owned())
}

/// An integer value.
pub(crate) fn int(n: impl Into<i128>) -> Value {
    Value::Int(n.into())
}

/// An amount: every amount the writer holds is at most 2^126, so it fits.
pub(crate) fn amount(n: u128) -> Result<Value, String> {
    i128::try_from(n)
        .map(Value::Int)
        .map_err(|_e| format!("an amount {n} past 2^127"))
}

/// Bytes as lower-case hex text.
pub(crate) fn hex(bytes: &[u8]) -> Value {
    let mut s = String::with_capacity(bytes.len().saturating_mul(2));
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    Value::Text(s)
}

/// A map of the given fields.
pub(crate) fn map(fields: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Map(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect::<BTreeMap<_, _>>(),
    )
}

/// `signed`: `[negative, magnitude]`.
pub(crate) fn signed(n: i128) -> Value {
    Value::Array(vec![Value::Bool(n < 0), Value::Int(n.saturating_abs())])
}

/// A position.
pub(crate) fn position(p: Position) -> Value {
    map([
        ("gen", hex(&p.generation().get().to_be_bytes())),
        ("seq", int(p.seq())),
    ])
}

/// A block.
pub(crate) fn block(b: Block) -> Value {
    map([("hash", hex(&b.hash)), ("height", int(b.height))])
}

/// An asset's id text.
pub(crate) const fn asset(a: Asset) -> &'static str {
    match a {
        Asset::Btc => "BTC",
        Asset::Eth => "ETH",
        Asset::Trx => "TRX",
        Asset::Usdt => "USDT",
    }
}

/// Pairs of keys and a value, sorted by their keys as the schema sorts them.
pub(crate) fn pairs(mut entries: Vec<(Vec<Value>, Value)>) -> Value {
    entries.sort_by(|a, b| order(&Value::Array(a.0.clone()), &Value::Array(b.0.clone())));
    Value::Array(
        entries
            .into_iter()
            .map(|(mut keys, value)| {
                keys.push(value);
                Value::Array(keys)
            })
            .collect(),
    )
}
