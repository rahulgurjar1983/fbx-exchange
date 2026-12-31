//! Snapshot encoding 4 (record format 2, section 6; the schema is `check/snapshot_encoding_4.md`):
//! the writer's whole state, record format 2's custody state included, as one CBOR object.
//!
//! The encoder works on a [`Value`] tree in the schema's JSON form, function for function as
//! `check/snapshot_encoding_4.py` does, so the two make the same bytes and refuse the same states
//! for the same reasons. The decoder reads CBOR back into that tree, encodes it again and refuses
//! bytes that are not exactly what it reads.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use num_bigint::{BigInt, Sign};

pub(crate) mod build;
mod state;
#[cfg(test)]
mod tests;

pub(crate) use state::{parts, state, state_5};

/// The encoding's number in `snapshot.format`.
pub(crate) const FORMAT: u32 = 4;

/// The pruned encoding's number in `snapshot.format`: encoding 4 with `book.batches` cut to K
/// (spec 001zz section 5, S2).
pub(crate) const FORMAT_5: u32 = 5;

const MAX53: i128 = (1 << 53) - 1;
const MAX64: i128 = 18_446_744_073_709_551_615;
const AMOUNT: i128 = 1 << 126;

const SIDE: &[&str] = &["buy", "sell"];
const TIF: &[&str] = &["gtc", "ioc"];
const REJECT: &[&str] = &[
    "no_reference",
    "collar",
    "too_large",
    "zero_size",
    "funds",
    "self_trade",
    "too_many_open",
    "unknown_account",
    "account_exists",
    "unknown_order",
    "already_filled",
    "already_cancelled",
    "already_expired",
    "changed_by_fill",
    "faucet_used",
    "outcome_pending",
    "frozen",
    "price_range",
    "value_too_large",
];
const GONE: &[&str] = &["filled", "cancelled", "expired"];
const HELD: &[&str] = &["BTC", "USDT"];
const ASSET_IDS: &[&str] = &["BTC", "ETH", "TRX", "USDT"];
const SCALES: &[i128] = &[8, 18, 6, 6];
const USER_ASSETS: &[&str] = &["BTC", "USDT"];
const MAINNET_RAILS: &[&str] = &["BTC/bitcoin", "ETH/ethereum", "USDT/ethereum"];
const RAILS: &[&str] = &[
    "BTC/bitcoin",
    "ETH/ethereum",
    "USDT/ethereum",
    "BTC/bitcoin-regtest",
    "BTC/bitcoin-testnet4",
    "ETH/ethereum-anvil",
    "ETH/ethereum-sepolia",
    "TRX/tron-nile",
    "TRX/tron-tre",
    "USDT/ethereum-anvil",
    "USDT/ethereum-sepolia",
    "USDT/tron-nile",
    "USDT/tron-tre",
];
const DISPOSITION: &[&str] = &["credited", "suspense", "house", "foreign", "quarantined"];
const STATES: &[&str] = &[
    "requested",
    "cancelled",
    "sending",
    "in_flight",
    "completed",
    "failed",
    "ambiguous",
];
/// The states a failed execution may find its operation in, its `state_before` (plan 1zr): an
/// `ambiguous` one too, which only a pilot-rules journal reaches (plan 1zzc). This constant is the
/// capability marker `deploy/aws/pilot-rollout.sh` looks for before it rolls a host holding a
/// pilot-rules journal, so a release without it is never a rollback target or a standby there.
pub(crate) const EXECUTION_STATES_BEFORE: &[&str] = &["sending", "in_flight", "ambiguous"];
const ATTEMPT_KIND: &[&str] = &["send", "bump", "cancel"];
const RESULT: &[&str] = &["broadcast", "refused", "unknown"];
const FEED: &[&str] = &["deposits"];

/// A value of the schema's JSON form: what `check/snapshot_encoding_4_state.json` holds. Byte
/// strings are lower-case hex text, as there; a map's keys are unordered, since the encoder writes
/// them in the schema's order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Value {
    Null,
    Bool(bool),
    Int(i128),
    Text(String),
    Array(Vec<Value>),
    Map(BTreeMap<String, Value>),
    /// A number no field takes: past `i128`, or not an integer.
    Other(String),
}

type Enc = Result<Vec<u8>, String>;

fn need(cond: bool, what: impl FnOnce() -> String) -> Result<(), String> {
    if cond { Ok(()) } else { Err(what()) }
}

/// Python's `repr` of the value, for the messages the oracle writes.
fn repr(v: &Value) -> String {
    match v {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Int(n) => n.to_string(),
        Value::Other(s) => s.clone(),
        Value::Text(s) => quoted(s),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Map(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!("{}: {}", quoted(k), repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn quoted(s: &str) -> String {
    if s.contains('\'') && !s.contains('"') {
        format!("\"{s}\"")
    } else {
        format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

fn names(list: &[&str]) -> String {
    format!(
        "[{}]",
        list.iter()
            .map(|s| quoted(s))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn head(major: u8, n: u128) -> Enc {
    let top = major << 5;
    let mut out = Vec::new();
    if n < 24 {
        out.push(top | u8::try_from(n).map_err(|e| e.to_string())?);
        return Ok(out);
    }
    for (extra, bits, from) in [
        (24_u8, 8_u32, 15_usize),
        (25, 16, 14),
        (26, 32, 12),
        (27, 64, 8),
    ] {
        if n.checked_shr(bits) == Some(0) {
            out.push(top | extra);
            out.extend_from_slice(n.to_be_bytes().get(from..).unwrap_or_default());
            return Ok(out);
        }
    }
    Err(format!("{n} does not fit a CBOR head"))
}

fn len_head(major: u8, n: usize) -> Enc {
    head(major, u128::try_from(n).map_err(|e| e.to_string())?)
}

pub(crate) fn int(v: &Value) -> Option<i128> {
    match v {
        Value::Int(n) => Some(*n),
        Value::Null
        | Value::Bool(_)
        | Value::Text(_)
        | Value::Array(_)
        | Value::Map(_)
        | Value::Other(_) => None,
    }
}

fn uint(v: &Value, low: i128, high: i128, what: &str) -> Enc {
    match int(v) {
        Some(n) if low <= n && n <= high => head(0, n.unsigned_abs()),
        _ => Err(format!(
            "{what}: {} is not an integer from {low} to {high}",
            repr(v)
        )),
    }
}

fn plain(v: &Value) -> Enc {
    uint(v, 0, MAX64, "uint")
}

fn text_of(v: &Value, allowed: Option<&[&str]>, what: &str) -> Enc {
    let Value::Text(s) = v else {
        return Err(format!("{what}: {} is not ASCII text", repr(v)));
    };
    need(s.is_ascii(), || {
        format!("{what}: {} is not ASCII text", repr(v))
    })?;
    if let Some(allowed) = allowed {
        need(allowed.contains(&s.as_str()), || {
            format!("{what}: {} is not one of {}", repr(v), names(allowed))
        })?;
    }
    let mut out = len_head(3, s.len())?;
    out.extend_from_slice(s.as_bytes());
    Ok(out)
}

fn text(v: &Value) -> Enc {
    text_of(v, None, "text")
}

fn is_hex(s: &str) -> bool {
    s.bytes()
        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn unhex(s: &str) -> Vec<u8> {
    s.as_bytes()
        .chunks(2)
        .filter_map(|p| {
            std::str::from_utf8(p)
                .ok()
                .and_then(|p| u8::from_str_radix(p, 16).ok())
        })
        .collect()
}

fn hexbytes(v: &Value, n: usize, what: &str) -> Enc {
    match v {
        Value::Text(s) if s.len() == n.saturating_mul(2) && is_hex(s) => {
            let mut out = len_head(2, n)?;
            out.extend(unhex(s));
            Ok(out)
        }
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Text(_)
        | Value::Array(_)
        | Value::Map(_)
        | Value::Other(_) => Err(format!(
            "{what}: {} is not {} lower-case hex",
            repr(v),
            n.saturating_mul(2)
        )),
    }
}

fn boolean(v: &Value, what: &str) -> Enc {
    match v {
        Value::Bool(true) => Ok(vec![0xf5]),
        Value::Bool(false) => Ok(vec![0xf4]),
        Value::Null
        | Value::Int(_)
        | Value::Text(_)
        | Value::Array(_)
        | Value::Map(_)
        | Value::Other(_) => Err(format!("{what}: {} is not a bool", repr(v))),
    }
}

fn null_or(v: &Value, enc: impl FnOnce(&Value) -> Enc) -> Enc {
    if *v == Value::Null {
        Ok(vec![0xf6])
    } else {
        enc(v)
    }
}

pub(crate) fn items(v: &Value) -> Option<&Vec<Value>> {
    match v {
        Value::Array(items) => Some(items),
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Text(_)
        | Value::Map(_)
        | Value::Other(_) => None,
    }
}

fn array(v: &Value, mut enc: impl FnMut(&Value) -> Enc) -> Enc {
    let list = items(v).ok_or_else(|| format!("{} is not an array", repr(v)))?;
    let mut out = len_head(4, list.len())?;
    for item in list {
        out.extend(enc(item)?);
    }
    Ok(out)
}

type Field<'a> = (&'a str, &'a dyn Fn(&Value) -> Enc);

fn cmap(v: &Value, fields: &[Field<'_>], what: &str) -> Enc {
    let Value::Map(map) = v else {
        return Err(format!("{what}: {} is not a map", repr(v)));
    };
    let want: Vec<&str> = fields.iter().map(|(k, _)| *k).collect();
    let have: BTreeSet<&str> = map.keys().map(String::as_str).collect();
    need(have == want.iter().copied().collect(), || {
        format!(
            "{what}: keys {} are not {}",
            names(&have.iter().copied().collect::<Vec<_>>()),
            names(&want)
        )
    })?;
    let mut out = len_head(5, fields.len())?;
    for (k, enc) in fields {
        out.extend(text(&Value::Text((*k).to_owned()))?);
        out.extend(enc(map.get(*k).unwrap_or(&Value::Null))?);
    }
    Ok(out)
}

pub(crate) fn get<'a>(v: &'a Value, key: &str) -> &'a Value {
    match v {
        Value::Map(map) => map.get(key).unwrap_or(&Value::Null),
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Text(_)
        | Value::Array(_)
        | Value::Other(_) => &Value::Null,
    }
}

/// Orders values as Python orders the keys the schema sorts: integers by value, texts by code
/// point, arrays item by item.
pub(crate) fn order(a: &Value, b: &Value) -> std::cmp::Ordering {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x.cmp(y),
        (Value::Text(x), Value::Text(y)) => x.cmp(y),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        (Value::Array(x), Value::Array(y)) => x
            .iter()
            .zip(y)
            .map(|(p, q)| order(p, q))
            .find(|o| o.is_ne())
            .unwrap_or_else(|| x.len().cmp(&y.len())),
        _ => rank(a).cmp(&rank(b)),
    }
}

const fn rank(v: &Value) -> u8 {
    match v {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::Int(_) => 2,
        Value::Text(_) => 3,
        Value::Array(_) => 4,
        Value::Map(_) => 5,
        Value::Other(_) => 6,
    }
}

fn strictly_rising(keys: &[Value]) -> bool {
    keys.windows(2)
        .all(|w| order(&w[0], &w[1]) == std::cmp::Ordering::Less)
}

type Key<'a> = &'a dyn Fn(&Value) -> Enc;

fn pairs(v: &Value, keys: &[Key<'_>], value: &dyn Fn(&Value) -> Enc, what: &str) -> Enc {
    let list = items(v).ok_or_else(|| format!("{what}: {} is not an array of pairs", repr(v)))?;
    let mut seen = Vec::new();
    let mut out = len_head(4, list.len())?;
    for item in list {
        let parts = items(item)
            .filter(|p| p.len() == keys.len().saturating_add(1))
            .ok_or_else(|| format!("{what}: {} is not a pair", repr(item)))?;
        seen.push(Value::Array(parts[..keys.len()].to_vec()));
        out.extend(len_head(4, parts.len())?);
        for (enc, k) in keys.iter().zip(parts) {
            out.extend(enc(k)?);
        }
        out.extend(value(&parts[keys.len()])?);
    }
    need(strictly_rising(&seen), || {
        format!("{what}: keys are not sorted rising and unique")
    })?;
    Ok(out)
}

fn keyed_pairs(
    v: &Value,
    key: &dyn Fn(&Value) -> Enc,
    value: &dyn Fn(&Value, &Value) -> Enc,
    what: &str,
) -> Enc {
    let list = items(v).ok_or_else(|| format!("{what}: {} is not an array of pairs", repr(v)))?;
    for item in list {
        need(items(item).is_some_and(|p| p.len() == 2), || {
            format!("{what}: {} is not a pair", repr(item))
        })?;
    }
    let keys: Vec<Value> = list
        .iter()
        .filter_map(|i| items(i).and_then(|p| p.first()).cloned())
        .collect();
    need(strictly_rising(&keys), || {
        format!("{what}: keys are not sorted rising and unique")
    })?;
    let mut out = len_head(4, list.len())?;
    for item in list {
        let Some([k, x]) = items(item).map(Vec::as_slice) else {
            continue;
        };
        out.extend(len_head(4, 2)?);
        out.extend(key(k)?);
        out.extend(value(k, x)?);
    }
    Ok(out)
}

fn account(v: &Value) -> Enc {
    hexbytes(v, 16, "account")
}

fn generation(v: &Value) -> Enc {
    hexbytes(v, 16, "generation")
}

fn seq(v: &Value) -> Enc {
    uint(v, 1, MAX53, "seq")
}

fn order_id(v: &Value) -> Enc {
    uint(v, 1, MAX53, "order_id")
}

fn batch(v: &Value) -> Enc {
    uint(v, 1, MAX53, "batch")
}

fn price(v: &Value) -> Enc {
    uint(v, 0, MAX53, "price")
}

fn lots(v: &Value) -> Enc {
    uint(v, 0, MAX53, "lots")
}

fn sats(v: &Value) -> Enc {
    amount(v, "sats")
}

fn lot_sats(v: &Value) -> Enc {
    let whole = huge(v).is_some_and(|d| d.ends_with("0000"));
    need(whole || int(v).is_some_and(|n| n % 10_000 == 0), || {
        format!(
            "lot_sats: {} is not a whole number of lots (10,000 satoshis)",
            repr(v)
        )
    })?;
    amount(v, "lot_sats")
}

fn micros(v: &Value) -> Enc {
    amount(v, "micros")
}

fn time(v: &Value) -> Enc {
    uint(v, 0, MAX64, "time")
}

fn day(v: &Value) -> Enc {
    uint(v, 0, (1 << 32) - 1, "day")
}

fn client_id(v: &Value) -> Enc {
    uint(v, 0, MAX53, "client_id")
}

fn position(v: &Value) -> Enc {
    cmap(v, &[("gen", &generation), ("seq", &seq)], "position")
}

fn request(v: &Value) -> Enc {
    let kind = get(v, "kind");
    need(matches!(v, Value::Map(m) if m.contains_key("kind")), || {
        format!("request: {} has no kind", repr(v))
    })?;
    if *kind == Value::Text("cancel".to_owned()) {
        return cmap(v, &[("kind", &text)], "request");
    }
    need(*kind == Value::Text("modify".to_owned()), || {
        format!("request: kind {} is not cancel or modify", repr(kind))
    })?;
    cmap(
        v,
        &[
            ("kind", &text),
            ("price", &price),
            ("lots", &lots),
            ("expected", &lots),
        ],
        "request",
    )
}

fn rising_ids(v: &Value) -> Enc {
    need(
        items(v).is_some_and(|l| l.iter().all(|i| int(i).is_some()) && strictly_rising(l)),
        || format!("{} is not rising and unique", repr(v)),
    )?;
    array(v, order_id)
}

fn reply(v: &Value) -> Enc {
    let kind = match get(v, "kind") {
        Value::Text(k) => k.as_str(),
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Array(_)
        | Value::Map(_)
        | Value::Other(_) => "",
    };
    let reason = |r: &Value| text_of(r, Some(REJECT), "reject");
    let fields: Vec<Field<'_>> = match kind {
        "accepted" | "cancelled" | "modified" | "queued" => {
            vec![("kind", &text), ("order", &order_id)]
        }
        "rejected" => vec![("kind", &text), ("reason", &reason)],
        "replaced" => vec![("kind", &text), ("old", &order_id), ("new", &order_id)],
        "done" => vec![("kind", &text)],
        "cancel_all" => vec![
            ("kind", &text),
            ("cancelled", &rising_ids),
            ("queued", &rising_ids),
        ],
        _ => return Err(format!("reply: {} has no known kind", repr(v))),
    };
    cmap(v, &fields, "reply")
}

fn answer(v: &Value) -> Enc {
    cmap(
        v,
        &[("reply", &reply), ("batch", &|b: &Value| null_or(b, batch))],
        "answer",
    )
}

fn funds(v: &Value) -> Enc {
    cmap(
        v,
        &[
            ("btc_available", &sats),
            ("btc_reserved", &lot_sats),
            ("usdt_available", &micros),
            ("usdt_reserved", &micros),
        ],
        "funds",
    )
}

fn held(v: &Value) -> Enc {
    let asset = get(v, "asset");
    need(
        matches!(asset, Value::Text(a) if HELD.contains(&a.as_str())),
        || format!("held: {} has no known asset", repr(v)),
    )?;
    let amount_of: &dyn Fn(&Value) -> Enc = if *asset == Value::Text("BTC".to_owned()) {
        &lot_sats
    } else {
        &micros
    };
    cmap(v, &[("asset", &text), ("amount", amount_of)], "held")
}

fn open_order(v: &Value) -> Enc {
    cmap(
        v,
        &[
            ("id", &order_id),
            ("side", &|s: &Value| text_of(s, Some(SIDE), "side")),
            ("price", &price),
            ("lots", &lots),
            ("batch", &|b: &Value| null_or(b, batch)),
            ("seq", &seq),
            ("tif", &|t: &Value| text_of(t, Some(TIF), "tif")),
            ("sealed", &|b: &Value| boolean(b, "sealed")),
            ("held", &held),
            ("fee_reserved", &micros),
        ],
        "open_order",
    )
}

fn sealed_order(v: &Value) -> Enc {
    cmap(
        v,
        &[
            ("id", &order_id),
            ("account", &account),
            ("side", &|s: &Value| text_of(s, Some(SIDE), "side")),
            ("price", &price),
            ("lots", &lots),
            ("batch", &batch),
            ("seq", &seq),
        ],
        "order",
    )
}

fn account_state(v: &Value) -> Enc {
    cmap(
        v,
        &[
            ("funds", &funds),
            ("faucet_day", &|d: &Value| null_or(d, day)),
            ("answers", &|a: &Value| {
                pairs(a, &[&client_id], &answer, "answers")
            }),
        ],
        "account",
    )
}

fn gone_entry(v: &Value) -> Enc {
    let Some([a, g, b]) = items(v).map(Vec::as_slice) else {
        return Err(format!("gone: {} is not [account, gone, batch]", repr(v)));
    };
    let mut out = len_head(4, 3)?;
    out.extend(account(a)?);
    out.extend(text_of(g, Some(GONE), "gone")?);
    out.extend(null_or(b, batch)?);
    Ok(out)
}

fn by_id(v: &Value) -> Enc {
    let list = items(v).ok_or_else(|| format!("orders: {} is not an array", repr(v)))?;
    let ids: Vec<Value> = list.iter().map(|o| get(o, "id").clone()).collect();
    need(
        ids.iter().all(|i| int(i).is_some()) && strictly_rising(&ids),
        || "sealed orders are not by order id rising".to_owned(),
    )?;
    array(v, sealed_order)
}

fn sealed_batch(v: &Value) -> Enc {
    cmap(
        v,
        &[
            ("batch", &batch),
            ("reference", &|r: &Value| null_or(r, price)),
            ("orders", &by_id),
        ],
        "sealed",
    )
}

fn engine_queued(v: &Value) -> Enc {
    let Some([at, owner, id, change]) = items(v).map(Vec::as_slice) else {
        return Err(format!(
            "queued: {} is not [seq, account, order, request]",
            repr(v)
        ));
    };
    let mut out = len_head(4, 4)?;
    out.extend(seq(at)?);
    out.extend(account(owner)?);
    out.extend(order_id(id)?);
    out.extend(request(change)?);
    Ok(out)
}

fn engine_queue(v: &Value) -> Enc {
    let list = items(v).ok_or_else(|| format!("queued: {} is not an array", repr(v)))?;
    let seqs: Vec<Option<i128>> = list
        .iter()
        .map(|q| items(q).and_then(|q| q.first()).and_then(int))
        .collect();
    need(
        seqs.iter().all(Option::is_some) && seqs.windows(2).all(|w| w[0] <= w[1]),
        || "the engine queue's seq falls".to_owned(),
    )?;
    array(v, engine_queued)
}

fn live_entry(key: &Value, v: &Value) -> Enc {
    need(matches!(get(v, "open"), Value::Map(_)), || {
        format!("live: {} has no open order", repr(v))
    })?;
    let id = get(get(v, "open"), "id");
    need(id == key, || {
        format!("live: open.id {} is not its key {}", repr(id), repr(key))
    })?;
    cmap(v, &[("account", &account), ("open", &open_order)], "live")
}

fn batch_entry(key: &Value, v: &Value) -> Enc {
    need(matches!(v, Value::Map(_)) && get(v, "seq") == key, || {
        format!("batches: position {} is not at seq {}", repr(v), repr(key))
    })?;
    position(v)
}

fn opened(v: &Value) -> Enc {
    need(items(v).is_some_and(|l| strictly_rising(l)), || {
        "opened_this_batch is not rising".to_owned()
    })?;
    array(v, account)
}

fn engine(v: &Value) -> Enc {
    cmap(
        v,
        &[
            ("accounts", &|a: &Value| {
                pairs(a, &[&account], &account_state, "accounts")
            }),
            ("live", &|l: &Value| {
                keyed_pairs(l, &order_id, &live_entry, "live")
            }),
            ("gone", &|g: &Value| {
                pairs(g, &[&order_id], &gone_entry, "gone")
            }),
            ("rotation", &|r: &Value| {
                pairs(r, &[&account], &batch, "rotation")
            }),
            ("opened_this_batch", &opened),
            ("sealed", &|s: &Value| null_or(s, sealed_batch)),
            ("queued", &engine_queue),
            ("fee_account", &micros),
        ],
        "engine",
    )
}

fn last_clear(v: &Value) -> Enc {
    let Some([p, t]) = items(v).map(Vec::as_slice) else {
        return Err(format!("last_clear: {} is not [price, time]", repr(v)));
    };
    let mut out = len_head(4, 2)?;
    out.extend(price(p)?);
    out.extend(time(t)?);
    Ok(out)
}

fn book(v: &Value, format: u32) -> Enc {
    let keep = (format == FORMAT_5).then(|| kept_batches(get(v, "engine")));
    cmap(
        v,
        &[
            ("engine", &engine),
            ("batches", &|b: &Value| match &keep {
                None => keyed_pairs(b, &batch, &batch_entry, "batches"),
                Some(keep) => {
                    keyed_pairs(&projected_batches(b, keep), &batch, &batch_entry, "batches")
                }
            }),
            ("sealed", &|s: &Value| null_or(s, position)),
            ("reference", &|r: &Value| null_or(r, price)),
            ("placed", &|p: &Value| {
                pairs(p, &[&account, &client_id], &position, "placed")
            }),
            ("last_clear", &|c: &Value| null_or(c, last_clear)),
            ("last_scheduled", &|t: &Value| null_or(t, time)),
            ("recovered_at", &|t: &Value| null_or(t, time)),
            ("launched_at", &|t: &Value| null_or(t, time)),
        ],
        "book",
    )
}

fn fixed_int(v: &Value, expected: i128, what: &str) -> Enc {
    need(int(v) == Some(expected), || {
        format!("{what}: {} is not {expected}", repr(v))
    })?;
    plain(v)
}

fn fixed_text(v: &Value, expected: &str, what: &str) -> Enc {
    need(*v == Value::Text(expected.to_owned()), || {
        format!("{what}: {} is not {}", repr(v), quoted(expected))
    })?;
    text(v)
}

fn fixed_null(v: &Value, what: &str) -> Enc {
    need(*v == Value::Null, || {
        format!("{what}: {} is not None", repr(v))
    })?;
    Ok(vec![0xf6])
}

fn one_of(v: &Value, expected: &[i128], what: &str) -> Enc {
    need(int(v).is_some_and(|n| expected.contains(&n)), || {
        format!(
            "{what}: {} is not one of ({})",
            repr(v),
            expected
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;
    plain(v)
}

fn asset_list() -> Value {
    Value::Array(
        ASSET_IDS
            .iter()
            .zip(SCALES)
            .map(|(a, s)| {
                Value::Map(BTreeMap::from([
                    ("asset".to_owned(), Value::Text((*a).to_owned())),
                    ("scale".to_owned(), Value::Int(*s)),
                ]))
            })
            .collect(),
    )
}

fn assets(v: &Value) -> Enc {
    let want = asset_list();
    need(*v == want, || {
        format!("assets: {} is not {}", repr(v), repr(&want))
    })?;
    array(v, |a| {
        cmap(a, &[("asset", &text), ("scale", &plain)], "asset")
    })
}

fn terms(v: &Value) -> Enc {
    cmap(
        v,
        &[
            ("product", &|x: &Value| fixed_text(x, "spot", "product")),
            ("base", &|x: &Value| fixed_text(x, "BTC", "base")),
            ("quote", &|x: &Value| fixed_text(x, "USDT", "quote")),
            ("settlement", &|x: &Value| {
                fixed_text(x, "USDT", "settlement")
            }),
            ("tick", &|x: &Value| fixed_int(x, 10_000, "tick")),
            ("lot", &|x: &Value| fixed_int(x, 10_000, "lot")),
            ("max_lots", &|x: &Value| {
                fixed_int(x, 10_000_000, "max_lots")
            }),
            ("rule_version", &|x: &Value| {
                one_of(x, &[1, 2], "rule_version")
            }),
            ("expiry", &|x: &Value| fixed_null(x, "expiry")),
            ("strike", &|x: &Value| fixed_null(x, "strike")),
            ("option_type", &|x: &Value| fixed_null(x, "option_type")),
            ("exercise_style", &|x: &Value| {
                fixed_null(x, "exercise_style")
            }),
            ("settlement_style", &|x: &Value| {
                fixed_null(x, "settlement_style")
            }),
            ("instrument_id", &|x: &Value| fixed_null(x, "instrument_id")),
        ],
        "terms",
    )
}

/// The digits of an integer too large for `i128`, which the oracle's Python holds exactly.
fn huge(v: &Value) -> Option<&str> {
    match v {
        Value::Other(s) if !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) => Some(s),
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Text(_)
        | Value::Array(_)
        | Value::Map(_)
        | Value::Other(_) => None,
    }
}

fn amount(v: &Value, what: &str) -> Enc {
    if let Some(digits) = huge(v) {
        return Err(format!("{what}: {digits} is above 2^126"));
    }
    if let Some(n) = int(v).filter(|n| *n > MAX64) {
        need(n <= AMOUNT, || {
            format!("{what}: {} is above 2^126", repr(v))
        })?;
        let bytes = n.unsigned_abs().to_be_bytes();
        let start = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
        let magnitude = &bytes[start..];
        let mut out = head(6, 2)?;
        out.extend(len_head(2, magnitude.len())?);
        out.extend_from_slice(magnitude);
        return Ok(out);
    }
    uint(v, 0, MAX64, what)
}

fn any_amount(v: &Value) -> Enc {
    amount(v, "amount")
}

fn positive(v: &Value, what: &str) -> Enc {
    need(int(v).is_some_and(|n| n > 0) || huge(v).is_some(), || {
        format!("{what}: {} is not above 0", repr(v))
    })?;
    amount(v, what)
}

/// Whether Python's `v == 0` holds: an integer 0, `false`, or a number that reads as zero.
fn equals_zero(v: &Value) -> bool {
    match v {
        Value::Int(n) => *n == 0,
        Value::Bool(b) => !b,
        Value::Other(s) => s.parse::<f64>().is_ok_and(|f| f == 0.0),
        Value::Null | Value::Text(_) | Value::Array(_) | Value::Map(_) => false,
    }
}

fn signed(v: &Value, what: &str) -> Enc {
    let Some([negative, magnitude]) = items(v)
        .map(Vec::as_slice)
        .filter(|p| matches!(p.first(), Some(Value::Bool(_))))
    else {
        return Err(format!("{what}: {} is not [negative, magnitude]", repr(v)));
    };
    need(
        !(*negative == Value::Bool(true) && equals_zero(magnitude)),
        || format!("{what}: negative zero"),
    )?;
    let mut out = len_head(4, 2)?;
    out.extend(boolean(negative, what)?);
    out.extend(amount(magnitude, what)?);
    Ok(out)
}

fn nonzero_signed(v: &Value, what: &str) -> Enc {
    let encoded = signed(v, what)?;
    need(
        items(v).and_then(|p| p.get(1)) != Some(&Value::Int(0)),
        || format!("{what}: {} is a zero entry", repr(v)),
    )?;
    Ok(encoded)
}

pub(crate) fn signed_value(v: &Value) -> i128 {
    match items(v).map(Vec::as_slice) {
        Some([Value::Bool(true), Value::Int(n)]) => n.saturating_neg(),
        Some([_, Value::Int(n)]) => *n,
        _ => 0,
    }
}

fn asset(v: &Value) -> Enc {
    text_of(v, Some(ASSET_IDS), "asset")
}

fn user_asset(v: &Value) -> Enc {
    text_of(v, Some(USER_ASSETS), "user_asset")
}

fn rail(v: &Value) -> Enc {
    text_of(v, Some(RAILS), "rail")
}

fn is_address(s: &str) -> bool {
    (20..=128).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_alphanumeric())
}

fn address(v: &Value) -> Enc {
    need(matches!(v, Value::Text(s) if is_address(s)), || {
        format!("address: {} is not 20 to 128 letters and digits", repr(v))
    })?;
    text(v)
}

fn is_network(s: &str) -> bool {
    !s.is_empty()
        && s.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

/// The identity a disposition's key names, held to section 4's grammar; its key must be the
/// identity's canonical JSON.
pub(crate) fn identity_of(v: &Value) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let Value::Text(s) = v else {
        return Err(format!("identity: {} is not text", repr(v)));
    };
    let parsed: serde_json::Value =
        serde_json::from_str(s).map_err(|_e| format!("identity: {} is not JSON", repr(v)))?;
    let fields = ["amount", "k", "network", "to", "token", "txid"];
    let ident = match parsed {
        serde_json::Value::Object(m)
            if m.len() == fields.len() && fields.iter().all(|f| m.contains_key(*f)) =>
        {
            m
        }
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_)
        | serde_json::Value::Array(_)
        | serde_json::Value::Object(_) => {
            return Err(format!(
                "identity: {} does not have section 4's fields",
                repr(v)
            ));
        }
    };
    let canonical = serde_json::to_string(&ident).map_err(|e| e.to_string())?;
    need(canonical == *s, || {
        format!("identity: {} is not canonical JSON", repr(v))
    })?;
    let amount_ok = ident["amount"].as_str().is_some_and(|a| {
        (a == "0" || (a.starts_with(|c: char| ('1'..='9').contains(&c)) && a.bytes().all(|c| c.is_ascii_digit())))
            && a.len() <= 78
            && (a.len() < 78 || a <= "115792089237316195423570985008687907853269984665640564039457584007913129639935")
    });
    need(amount_ok, || {
        "identity: amount is not a decimal string up to 2^256 - 1".to_owned()
    })?;
    need(
        ident["k"].as_u64().is_some_and(|k| i128::from(k) <= MAX53),
        || "identity: k is not 0 to 2^53 - 1".to_owned(),
    )?;
    need(ident["network"].as_str().is_some_and(is_network), || {
        "identity: network is not a network id".to_owned()
    })?;
    need(ident["to"].as_str().is_some_and(is_address), || {
        "identity: to is not an address".to_owned()
    })?;
    need(
        ident["token"].is_null() || ident["token"].as_str().is_some_and(is_address),
        || "identity: token is not an address or null".to_owned(),
    )?;
    need(
        ident["txid"]
            .as_str()
            .is_some_and(|t| t.len() == 64 && is_hex(t)),
        || "identity: txid is not 64 hex".to_owned(),
    )?;
    Ok(ident)
}

fn identity(v: &Value) -> Enc {
    identity_of(v)?;
    match v {
        Value::Text(s) => {
            let mut out = len_head(3, s.len())?;
            out.extend_from_slice(s.as_bytes());
            Ok(out)
        }
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Array(_)
        | Value::Map(_)
        | Value::Other(_) => Err(format!("identity: {} is not text", repr(v))),
    }
}

fn block(v: &Value) -> Enc {
    cmap(
        v,
        &[
            ("hash", &|h: &Value| hexbytes(h, 32, "block hash")),
            ("height", &|n: &Value| uint(n, 0, MAX53, "height")),
        ],
        "block",
    )
}

fn txid(v: &Value) -> Enc {
    hexbytes(v, 32, "txid")
}

fn tx(v: &Value) -> Enc {
    match v {
        Value::Text(s) if s.len() % 2 == 0 && (2..=1 << 20).contains(&s.len()) && is_hex(s) => {
            let mut out = len_head(2, s.len() / 2)?;
            out.extend(unhex(s));
            Ok(out)
        }
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Text(_)
        | Value::Array(_)
        | Value::Map(_)
        | Value::Other(_) => {
            let shown: String = match v {
                Value::Text(s) => s.chars().take(40).collect(),
                other @ (Value::Null
                | Value::Bool(_)
                | Value::Int(_)
                | Value::Array(_)
                | Value::Map(_)
                | Value::Other(_)) => repr(other).chars().take(40).collect(),
            };
            Err(format!(
                "tx: {} is not 1 to 2^19 bytes of lower-case hex",
                quoted(&shown)
            ))
        }
    }
}

/// The ledger id of `role` (`01` house, `02` suspense) for the asset (section 3).
fn ledger_id(role: &str, asset: &str) -> String {
    let hex = asset.bytes().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    });
    format!("ff{role}{hex:0>28}")
}

/// The role and asset of a ledger id, or `None` for any other account.
pub(crate) fn ledger_of(id: &str) -> Option<(&'static str, &'static str)> {
    ["01", "02"].into_iter().find_map(|role| {
        ASSET_IDS
            .iter()
            .find(|a| ledger_id(role, a) == id)
            .map(|a| (role, *a))
    })
}

fn ledger(v: &Value) -> Enc {
    need(
        matches!(v, Value::Text(s) if ledger_of(s).is_some()),
        || format!("ledger: {} is not a house or suspense id", repr(v)),
    )?;
    account(v)
}

fn occurrence(v: &Value) -> Enc {
    uint(v, 1, MAX53, "occurrence")
}

fn attempt_number(v: &Value) -> Enc {
    uint(v, 1, MAX53, "attempt")
}

fn short_text(v: &Value, what: &str) -> Enc {
    match v {
        Value::Text(s)
            if (1..=1024).contains(&s.chars().count())
                && !s
                    .chars()
                    .any(|c| u32::from(c) < 32 || (127..160).contains(&u32::from(c))) =>
        {
            let mut out = len_head(3, s.len())?;
            out.extend_from_slice(s.as_bytes());
            Ok(out)
        }
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Text(_)
        | Value::Array(_)
        | Value::Map(_)
        | Value::Other(_) => Err(format!(
            "{what}: {} is not 1 to 1,024 code points without control characters",
            repr(v)
        )),
    }
}

fn rising(v: &Value, key: impl Fn(&Value) -> Value, what: &str) -> Result<(), String> {
    let list = items(v).ok_or_else(|| format!("{what}: {} is not an array", repr(v)))?;
    let keys: Vec<Value> = list.iter().map(key).collect();
    need(strictly_rising(&keys), || {
        format!("{what}: entries are not rising and unique")
    })
}

fn rails(v: &Value) -> Enc {
    let list = items(v).ok_or_else(|| format!("rails: {} is not an array", repr(v)))?;
    for r in list {
        need(matches!(get(r, "rail"), Value::Text(_)), || {
            format!("rails: {} has no rail", repr(r))
        })?;
    }
    rising(v, |r| get(r, "rail").clone(), "rails")?;
    let mainnet = |r: &Value| MAINNET_RAILS.contains(&text_str(get(r, "rail")));
    need(
        !list.iter().any(mainnet) || list.iter().all(mainnet),
        || "rails: mainnet and test rails cannot be mixed".to_owned(),
    )?;
    for r in list {
        if text_str(get(r, "rail")) == "USDT/ethereum" {
            need(
                text_str(get(r, "token")) == "0xdac17f958d2ee523a2206206994597c13d831ec7",
                || "rails: USDT/ethereum token is not Tether's pinned contract".to_owned(),
            )?;
        }
    }
    array(v, |r| {
        cmap(
            r,
            &[
                ("rail", &rail),
                ("minimum", &any_amount),
                ("token", &|t: &Value| null_or(t, address)),
            ],
            "rail",
        )
    })
}

fn operators(v: &Value) -> Enc {
    need(
        matches!(items(v).map(Vec::as_slice), Some([a, b]) if order(a, b) == std::cmp::Ordering::Less),
        || {
            format!(
                "operators: {} is not two keys rising and differing",
                repr(v)
            )
        },
    )?;
    array(v, |k| hexbytes(k, 32, "operator_key"))
}

fn limits(v: &Value) -> Enc {
    need(
        items(v).is_some_and(|l| {
            l.len() == 4 && l.iter().all(|e| items(e).is_some_and(|e| e.len() == 5))
        }),
        || {
            format!(
                "limits: {} is not four [asset, ceiling, day, exchange_day, net]",
                repr(v)
            )
        },
    )?;
    let named: Vec<Value> = items(v)
        .into_iter()
        .flatten()
        .filter_map(|e| items(e).and_then(|e| e.first()).cloned())
        .collect();
    need(
        named
            == ASSET_IDS
                .iter()
                .map(|a| Value::Text((*a).to_owned()))
                .collect::<Vec<_>>(),
        || "limits: not one entry per asset, by asset rising".to_owned(),
    )?;
    array(v, |e| {
        let Some([a, ceiling, rest @ ..]) = items(e).map(Vec::as_slice) else {
            return Err("limits: an entry is not an array".to_owned());
        };
        let mut out = len_head(4, 5)?;
        out.extend(asset(a)?);
        out.extend(amount(ceiling, "ceiling")?);
        for (x, w) in rest.iter().zip(["day", "exchange_day", "net"]) {
            out.extend(null_or(x, |d| amount(d, w))?);
        }
        Ok(out)
    })
}

fn markets(v: &Value) -> Enc {
    need(items(v).is_some_and(|l| l.len() == 1), || {
        format!("markets: {} is not one entry, BTC-USDT", repr(v))
    })?;
    array(v, |e| {
        let Some([book_id, max_lots, max_open, max_price, max_value, min_price]) =
            items(e).map(Vec::as_slice)
        else {
            return Err(format!(
                "markets: {} is not [book, max_lots, max_open, max_price, max_value, min_price]",
                repr(e)
            ));
        };
        need(
            matches!((int(min_price), int(max_price)), (Some(lo), Some(hi)) if lo <= hi),
            || {
                format!(
                    "markets: min_price {} is above max_price {}",
                    repr(min_price),
                    repr(max_price)
                )
            },
        )?;
        need(
            int(max_value).is_some_and(|n| (1..=100_000_000_000_000).contains(&n)),
            || {
                format!(
                    "markets: max_value {} is not from 1 to 10^14",
                    repr(max_value)
                )
            },
        )?;
        let mut out = len_head(4, 6)?;
        out.extend(text_of(book_id, Some(&["BTC-USDT"]), "book")?);
        out.extend(uint(max_lots, 1, 10_000_000, "max_lots")?);
        out.extend(uint(max_open, 1, 200, "max_open")?);
        out.extend(uint(max_price, 1, 10_000_000_000, "max_price")?);
        out.extend(amount(max_value, "max_value")?);
        out.extend(uint(min_price, 1, 10_000_000_000, "min_price")?);
        Ok(out)
    })
}

/// A failure's proof. Under plan 1zr's form an Ethereum spender carries its `gas` between
/// `block` and `txid`: a gas map, or null for a spender that is not one of our unbooked attempts.
fn proof(v: &Value, gassed: bool) -> Enc {
    need(items(v).is_some_and(|l| !l.is_empty()), || {
        "proof: not a non-empty array".to_owned()
    })?;
    rising(v, |e| get(e, "attempt").clone(), "proof")?;
    let spender_gas = |g: &Value| null_or(g, gas);
    let spenders = |s: &Value| {
        need(items(s).is_some_and(|l| !l.is_empty()), || {
            "proof: spenders is empty".to_owned()
        })?;
        rising(s, |x| get(x, "txid").clone(), "spenders")?;
        array(s, |x| {
            if gassed {
                cmap(
                    x,
                    &[("block", &block), ("gas", &spender_gas), ("txid", &txid)],
                    "spender",
                )
            } else {
                cmap(x, &[("block", &block), ("txid", &txid)], "spender")
            }
        })
    };
    array(v, |e| {
        cmap(
            e,
            &[("attempt", &attempt_number), ("spenders", &spenders)],
            "proof entry",
        )
    })
}

fn attempt(v: &Value) -> Enc {
    cmap(
        v,
        &[
            ("kind", &|k: &Value| {
                text_of(k, Some(ATTEMPT_KIND), "attempt_kind")
            }),
            ("tx", &tx),
            ("txid", &txid),
            ("network_fee", &any_amount),
            ("change", &|c: &Value| {
                null_or(c, |n| uint(n, 0, MAX53, "change"))
            }),
            ("expiry", &|t: &Value| null_or(t, time)),
            ("sent", &|b: &Value| boolean(b, "sent")),
        ],
        "attempt",
    )
}

fn broadcast(v: &Value) -> Enc {
    need(matches!(v, Value::Map(_)), || {
        format!("broadcast: {} is not a map", repr(v))
    })?;
    need(
        *get(v, "reason") == Value::Null || *get(v, "result") == Value::Text("refused".to_owned()),
        || "broadcast: a reason without refused".to_owned(),
    )?;
    cmap(
        v,
        &[
            ("attempt", &attempt_number),
            ("result", &|r: &Value| text_of(r, Some(RESULT), "result")),
            ("reason", &|r: &Value| {
                null_or(r, |x| short_text(x, "reason"))
            }),
        ],
        "broadcast",
    )
}

/// A receipt's gas (plan 1zr): `effective_price` and `used`, `used` at least 21,000 and
/// `effective_price` at least 1.
fn gas(v: &Value) -> Enc {
    let out = cmap(
        v,
        &[("effective_price", &any_amount), ("used", &any_amount)],
        "gas",
    )?;
    need(
        number(get(v, "used")) >= 21_000 && number(get(v, "effective_price")) >= 1,
        || "gas: used below 21,000 or effective_price below 1".to_owned(),
    )?;
    Ok(out)
}

/// A gas map's product, its used times its effective price; none past `i128`.
fn gas_fee(g: &Value) -> Option<i128> {
    int(get(g, "used"))?.checked_mul(int(get(g, "effective_price"))?)
}

/// A settlement's or resolution's `gas` in plan 1zr's form: a gas map on an Ethereum rail, null
/// on a Bitcoin rail.
fn rail_gas(g: &Value, ethereum: bool, what: &str) -> Enc {
    if ethereum {
        return gas(g);
    }
    need(*g == Value::Null, || {
        format!("{what}: a gas map on a Bitcoin rail")
    })?;
    Ok(vec![0xf6])
}

/// Completions or paid-twice records; `gassed` is the rail's family under plan 1zr's form, which
/// appends `gas`, and none before it.
fn settled(v: &Value, what: &str, gassed: Option<bool>) -> Enc {
    rising(
        v,
        |e| {
            Value::Array(vec![
                get(e, "attempt").clone(),
                get(e, "occurrence").clone(),
            ])
        },
        what,
    )?;
    let receipt = |g: &Value| rail_gas(g, gassed == Some(true), what);
    array(v, |e| {
        let mut fields: Vec<Field<'_>> = vec![
            ("attempt", &attempt_number),
            ("occurrence", &occurrence),
            ("txid", &txid),
            ("block", &block),
            ("network_fee", &any_amount),
            ("live", &|b: &Value| boolean(b, "live")),
        ];
        if gassed.is_some() {
            fields.push(("gas", &receipt));
        }
        cmap(e, &fields, what)
    })
}

fn failures(v: &Value, gassed: bool) -> Enc {
    rising(v, |e| get(e, "occurrence").clone(), "failures")?;
    let proven = |x: &Value| proof(x, gassed);
    array(v, |e| {
        cmap(
            e,
            &[
                ("occurrence", &occurrence),
                ("live", &|b: &Value| boolean(b, "live")),
                ("proof", &proven),
                ("network_fee", &any_amount),
            ],
            "failure",
        )
    })
}

fn newest_broadcast(v: &Value) -> Enc {
    pairs(
        v,
        &[&attempt_number],
        &|x| text_of(x, Some(RESULT), "newest broadcast result"),
        "newest broadcast",
    )
}

fn origin(v: &Value) -> Enc {
    let values = items(v)
        .filter(|x| !x.is_empty())
        .ok_or("origin: empty or not an array")?;
    let out = array(v, |x| null_or(x, address))?;
    need(
        values.iter().filter(|x| **x == Value::Null).count() <= 1
            && (!values.contains(&Value::Null) || values[0] == Value::Null),
        || "origin: null must be unique and first".to_owned(),
    )?;
    let addresses: Vec<Value> = values
        .iter()
        .filter(|x| **x != Value::Null)
        .cloned()
        .collect();
    need(strictly_rising(&addresses), || {
        "origin: addresses not sorted and unique".to_owned()
    })?;
    Ok(out)
}
fn optional_origin(v: &Value) -> Enc {
    null_or(v, origin)
}
fn optional_inventory_origin(v: &Value) -> Enc {
    null_or(v, |x| boolean(x, "inventory origin"))
}
fn disposition_reason(v: &Value) -> Enc {
    null_or(v, |x| {
        text_of(
            x,
            Some(&[
                "below_minimum",
                "over_limit",
                "unknown_origin",
                "rail_stopped",
                "unassigned_address",
                "wrong_asset",
                "over_ceiling",
                "over_flow",
            ]),
            "disposition reason",
        )
    })
}
fn resolutions(v: &Value, gassed: Option<bool>) -> Enc {
    let receipt = |g: &Value| rail_gas(g, gassed == Some(true), "resolution");
    let out = array(v, |e| {
        let mut fields: Vec<Field<'_>> = vec![
            ("attempt", &attempt_number),
            ("occurrence", &occurrence),
            ("outcome", &|x: &Value| {
                text_of(x, Some(&["paid", "not_paid"]), "resolution outcome")
            }),
            ("block", &block),
            ("network_fee", &any_amount),
            ("before", &|x: &Value| {
                text_of(
                    x,
                    Some(&["sending", "in_flight", "ambiguous"]),
                    "resolution before",
                )
            }),
            ("started_at", &position),
            ("ended_at", &|x: &Value| null_or(x, position)),
            ("untouched", &|x: &Value| boolean(x, "resolution untouched")),
        ];
        if gassed.is_some() {
            fields.push(("gas", &receipt));
        }
        cmap(e, &fields, "resolution")
    })?;
    rising(
        v,
        |e| {
            Value::Array(vec![
                get(e, "attempt").clone(),
                get(e, "occurrence").clone(),
            ])
        },
        "resolutions",
    )?;
    Ok(out)
}
fn wallet_event(v: &Value) -> Enc {
    let out = cmap(
        v,
        &[
            ("kind", &|x| {
                text_of(
                    x,
                    Some(&["added", "removed", "confirmed"]),
                    "wallet event kind",
                )
            }),
            ("position", &position),
            ("recovery", &|x| null_or(x, generation)),
        ],
        "wallet event",
    )?;
    need(
        (text_str(get(v, "kind")) == "confirmed") == (*get(v, "recovery") != Value::Null),
        || "wallet event: recovery only for a confirmation".to_owned(),
    )?;
    Ok(out)
}
fn wallet_events(v: &Value) -> Enc {
    let es = items(v)
        .filter(|x| !x.is_empty())
        .ok_or("wallet events: empty")?;
    let out = array(v, wallet_event)?;
    let positions: Vec<Value> = es
        .iter()
        .map(|e| get(get(e, "position"), "seq").clone())
        .collect();
    need(strictly_rising(&positions), || {
        "wallet events: positions not rising and unique".to_owned()
    })?;
    need(text_str(get(&es[0], "kind")) == "added", || {
        "wallet events: first is not added".to_owned()
    })?;
    Ok(out)
}
fn wallet(v: &Value) -> Enc {
    cmap(
        v,
        &[
            ("state", &|x| {
                text_of(
                    x,
                    Some(&["pending", "active", "suspended", "removed"]),
                    "wallet state",
                )
            }),
            ("active_at", &time),
            ("added_time", &time),
            ("time_high", &time),
            ("recovery", &|x| null_or(x, generation)),
            ("events", &wallet_events),
        ],
        "owner wallet",
    )
}
fn authorization_inputs(v: &Value) -> Enc {
    if matches!(v, Value::Int(_)) {
        return uint(v, 0, MAX53, "authorization nonce");
    }
    need(items(v).is_some_and(|x| !x.is_empty()), || {
        "authorization outpoints: empty or not an array".to_owned()
    })?;
    let out = array(v, |x| {
        cmap(
            x,
            &[
                ("txid", &txid),
                ("vout", &|n| uint(n, 0, u32::MAX.into(), "vout")),
            ],
            "outpoint",
        )
    })?;
    rising(
        v,
        |x| Value::Array(vec![get(x, "txid").clone(), get(x, "vout").clone()]),
        "authorization outpoints",
    )?;
    Ok(out)
}
fn authorization(v: &Value) -> Enc {
    cmap(
        v,
        &[
            ("kind", &|x| {
                text_of(x, Some(ATTEMPT_KIND), "authorization kind")
            }),
            ("destination", &address),
            ("amount", &any_amount),
            ("inputs_or_nonce", &authorization_inputs),
            ("fence", &|x| uint(x, 1, MAX53, "authorization fence")),
            ("position", &position),
            ("time", &time),
            ("time_high", &time),
            ("live", &|x| boolean(x, "authorization live")),
        ],
        "authorization",
    )
}
fn enrolled(v: &Value) -> Enc {
    let out = pairs(
        v,
        &[&|x| {
            text_of(
                x,
                Some(&["auditor", "maker", "retail-1", "retail-2"]),
                "seat",
            )
        }],
        &account,
        "enrolled",
    )?;
    let mut seen = BTreeSet::new();
    for e in list(v) {
        let (_, a) = pair(e);
        need(
            seen.insert(text_str(a)) && ledger_of(text_str(a)).is_none(),
            || "enrolled: account repeated or ledger".to_owned(),
        )?;
    }
    Ok(out)
}
fn pilot(v: &Value, zr: bool) -> Enc {
    let houses = |x: &Value| pairs(x, &[&seq], &house_operation, "house operations");
    let mut fields: Vec<Field<'_>> = vec![
        ("owner_wallets", &|x: &Value| {
            pairs(x, &[&rail, &address], &wallet, "owner_wallets")
        }),
        ("enrolled", &enrolled),
        ("rail_flags", &|x: &Value| {
            pairs(
                x,
                &[&rail],
                &|f| {
                    cmap(
                        f,
                        &[
                            ("paused", &|b| boolean(b, "rail paused")),
                            ("closing", &|b| boolean(b, "rail closing")),
                            ("funding_stop", &|b| boolean(b, "rail funding_stop")),
                        ],
                        "rail flags",
                    )
                },
                "rail flags",
            )
        }),
        ("house_records", &|x: &Value| {
            pairs(x, &[&rail, &address, &asset], &position, "house records")
        }),
        ("authorizations", &|x: &Value| {
            pairs(
                x,
                &[&seq, &attempt_number],
                &authorization,
                "authorizations",
            )
        }),
        ("highest_fence", &|x: &Value| {
            null_or(x, |n| uint(n, 1, MAX53, "highest fence"))
        }),
        ("launch_hash", &|x: &Value| hexbytes(x, 32, "launch hash")),
    ];
    if zr {
        fields.push(("house_operations", &houses));
        fields.push(("executions", &executions));
        fields.push(("indices", &indices));
        fields.push(("sender_nonces", &sender_nonces));
    }
    fields.push(("clock_high", &time));
    fields.push(("deposit_day", &deposit_day));
    fields.push(("deposit_daily", &deposit_daily));
    fields.push(("kill_switches", &kill_switches));
    fields.push(("switch_nonces", &switch_nonces));
    fields.push(("held", &held_arrivals));
    fields.push(("certification_profile", &|b: &Value| {
        boolean(b, "certification_profile")
    }));
    cmap(v, &fields, "pilot")
}

/// Plan 1zt's `kill_switches`: each switch null, or its active stop's `position` and scope:
/// `book`, only the listed book, for `market_halt`, and `rail`, only null, for the other two.
fn kill_switches(v: &Value) -> Enc {
    let listed = |b: &Value| {
        need(*b == Value::Text(fbx_journal::BOOK.to_owned()), || {
            format!(
                "kill_switches: market_halt's book {} is not the listed book",
                repr(b)
            )
        })?;
        text(b)
    };
    let every_rail = |r: &Value| {
        need(*r == Value::Null, || {
            format!(
                "kill_switches: a stop's rail {} is not null, every rail",
                repr(r)
            )
        })?;
        Ok(vec![0xf6])
    };
    let halt = |x: &Value| {
        null_or(x, |e| {
            cmap(
                e,
                &[("position", &position), ("book", &listed)],
                "kill_switches market_halt",
            )
        })
    };
    let deposits = |x: &Value| {
        null_or(x, |e| {
            cmap(
                e,
                &[("position", &position), ("rail", &every_rail)],
                "kill_switches deposits_stop",
            )
        })
    };
    let withdrawals = |x: &Value| {
        null_or(x, |e| {
            cmap(
                e,
                &[("position", &position), ("rail", &every_rail)],
                "kill_switches withdrawals_stop",
            )
        })
    };
    cmap(
        v,
        &[
            ("market_halt", &halt),
            ("deposits_stop", &deposits),
            ("withdrawals_stop", &withdrawals),
        ],
        "kill_switches",
    )
}

/// Plan 1zt's `switch_nonces`: the stop and resume domains, each rising and unique.
fn switch_nonces(v: &Value) -> Enc {
    let domain = |x: &Value| {
        rising(x, Clone::clone, "switch nonces")?;
        array(x, |n| hexbytes(n, 16, "switch nonce"))
    };
    cmap(
        v,
        &[("stop", &domain), ("resume", &domain)],
        "switch_nonces",
    )
}

/// Plan 1zt's `held`: arrays [`position`, `identity`, `occurrence`, `seat`], by position
/// rising, identities unique.
fn held_arrivals(v: &Value) -> Enc {
    let what = "held: not an array of [position, identity, occurrence, seat]";
    need(
        items(v).is_some_and(|l| l.iter().all(|x| items(x).is_some_and(|x| x.len() == 4))),
        || what.to_owned(),
    )?;
    let out = array(v, |x| {
        let Some([at, ident, number_of, seat]) = items(x).map(Vec::as_slice) else {
            return Err(what.to_owned());
        };
        let mut out = len_head(4, 4)?;
        out.extend(position(at)?);
        out.extend(identity(ident)?);
        out.extend(occurrence(number_of)?);
        out.extend(account(seat)?);
        Ok(out)
    })?;
    rising(
        v,
        |x| {
            list(x)
                .first()
                .map_or(Value::Null, |at| get(at, "seq").clone())
        },
        "held",
    )?;
    let identities: BTreeSet<&str> = list(v)
        .iter()
        .map(|x| list(x).get(1).map_or("", text_str))
        .collect();
    need(identities.len() == list(v).len(), || {
        "held: an identity is held twice".to_owned()
    })?;
    Ok(out)
}

/// What the checks report as they read list entries (failed executions, and an operation's
/// attempts, resolutions and proof entries): a start and every encode report to [`Unread`], which
/// notes nothing, and only the test that bounds the work counts.
pub(crate) trait Reads {
    /// `n` more list entries were read.
    fn read(&self, n: usize);
}

/// The reader of every start and encode: it notes nothing, so it compiles to nothing.
pub(crate) struct Unread;

impl Reads for Unread {
    fn read(&self, _: usize) {}
}

/// A failed execution's attempt, occurrence and map.
type Entry<'a> = (i128, i128, &'a Value);

/// A `pilot` map's failed executions by operation id, read once, so that each operation's check
/// reads only its own; every read is reported to `reads`.
struct Executions<'a, R> {
    by_op: BTreeMap<i128, Vec<Entry<'a>>>,
    reads: &'a R,
}

impl<'a, R: Reads> Executions<'a, R> {
    fn of(state: &'a Value, reads: &'a R) -> Self {
        let mut by_op: BTreeMap<i128, Vec<Entry<'a>>> = BTreeMap::new();
        if pilot_rules(state) {
            for x in list(get(get(state, "pilot"), "executions")) {
                reads.read(1);
                let f = list(x);
                by_op
                    .entry(number(&f[0]))
                    .or_default()
                    .push((number(&f[1]), number(&f[2]), &f[3]));
            }
        }
        Self { by_op, reads }
    }

    fn of_op(&self, id: i128) -> &[Entry<'a>] {
        let entries = self.by_op.get(&id).map_or(&[][..], Vec::as_slice);
        self.reads.read(entries.len());
        entries
    }

    /// Every failed execution with its operation's id, in the map's order: by id, attempt and
    /// occurrence.
    fn all(&self) -> impl Iterator<Item = (i128, &Entry<'a>)> {
        self.by_op.iter().flat_map(|(id, entries)| {
            self.reads.read(entries.len());
            entries.iter().map(move |entry| (*id, entry))
        })
    }
}

/// Each operation's send and bump authorizations, in order, read once from the `pilot` map.
fn authorized_sends(state: &Value) -> BTreeMap<i128, Vec<i128>> {
    let mut sends: BTreeMap<i128, Vec<i128>> = BTreeMap::new();
    for e in list(get(get(state, "pilot"), "authorizations")) {
        let (k, a) = pair(e);
        if ["send", "bump"].contains(&text_str(get(a, "kind"))) {
            sends.entry(number(&k[0])).or_default().push(number(&k[1]));
        }
    }
    sends
}

/// Whether a state's `pilot` map is in plan 1zr's form: every `pilot` map is, and its key set
/// requires all four of plan 1zr's keys (plan 1zs slice 15 part 3, row 51).
fn pilot_rules(state: &Value) -> bool {
    matches!(get(state, "pilot"), Value::Map(_))
}

/// The Ethereum-family networks, sorted, as the snapshot's rail table names them.
fn ethereum_networks() -> Vec<&'static str> {
    RAILS
        .iter()
        .map(|r| network_of(r))
        .filter(|n| fbx_journal::is_ethereum_network(n))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// A house operation (plan 1zr): a sweep or a top-up, with a mainnet withdrawal's attempt fields
/// in plan 1zr's form.
fn house_operation(v: &Value) -> Enc {
    let attempts = |a: &Value| pairs(a, &[&attempt_number], &attempt, "prepared attempts");
    let completions = |c: &Value| settled(c, "completions", Some(true));
    let paid_twice = |p: &Value| settled(p, "paid_twice", Some(true));
    let failed = |f: &Value| failures(f, true);
    let resolved = |r: &Value| resolutions(r, Some(true));
    let out = cmap(
        v,
        &[
            ("kind", &|k: &Value| {
                text_of(k, Some(&["sweep", "top_up"]), "house operation kind")
            }),
            ("client_id", &client_id),
            ("rail", &rail),
            ("address", &address),
            ("amount", &|a: &Value| positive(a, "house operation amount")),
            ("sweep", &|x: &Value| null_or(x, seq)),
            ("state", &|s: &Value| text_of(s, Some(STATES), "state")),
            ("attempts", &attempts),
            ("broadcasts", &|b: &Value| array(b, broadcast)),
            ("completions", &completions),
            ("paid_twice", &paid_twice),
            ("failures", &failed),
            ("newest_broadcast", &newest_broadcast),
            ("resolutions", &resolved),
        ],
        "house operation",
    )?;
    need(
        (text_str(get(v, "kind")) == "top_up") == (*get(v, "sweep") != Value::Null),
        || "house operation: a top-up names its sweep, a sweep names none".to_owned(),
    )?;
    let r = text_str(get(v, "rail"));
    let asset = if text_str(get(v, "kind")) == "sweep" {
        "USDT"
    } else {
        "ETH"
    };
    need(
        asset_of(r) == asset && fbx_journal::is_ethereum_network(network_of(r)),
        || "house operation: not on its asset's Ethereum rail".to_owned(),
    )?;
    Ok(out)
}

/// A failed execution (plan 1zr): [`id`, `attempt`, `occurrence`, map], its fee its gas product.
fn execution(v: &Value) -> Enc {
    let Some([id, attempt_no, occ, map]) = items(v).map(Vec::as_slice) else {
        return Err("execution: not [id, attempt, occurrence, map]".to_owned());
    };
    let mut out = len_head(4, 4)?;
    out.extend(seq(id)?);
    out.extend(attempt_number(attempt_no)?);
    out.extend(occurrence(occ)?);
    out.extend(cmap(
        map,
        &[
            ("txid", &txid),
            ("block", &block),
            ("gas", &gas),
            ("network_fee", &any_amount),
            ("live", &|b: &Value| boolean(b, "live")),
            ("state_before", &|x: &Value| {
                text_of(x, Some(EXECUTION_STATES_BEFORE), "execution state_before")
            }),
            ("untouched", &|b: &Value| boolean(b, "execution untouched")),
        ],
        "execution",
    )?);
    need(
        gas_fee(get(map, "gas")) == int(get(map, "network_fee")),
        || "execution: network_fee is not gas used times effective price".to_owned(),
    )?;
    Ok(out)
}

fn executions(v: &Value) -> Enc {
    need(items(v).is_some(), || "executions: not an array".to_owned())?;
    let out = array(v, execution)?;
    rising(
        v,
        |x| Value::Array(list(x).iter().take(3).cloned().collect()),
        "executions",
    )?;
    Ok(out)
}

fn indices(v: &Value) -> Enc {
    let networks = ethereum_networks();
    pairs(
        v,
        &[&|n| text_of(n, Some(&networks), "index network")],
        &|i| uint(i, 1, 1 << 31, "next index"),
        "indices",
    )
}

fn sender_nonces(v: &Value) -> Enc {
    let what = "sender_nonces: not an array of [network, address, nonce]";
    need(
        items(v).is_some_and(|l| l.iter().all(|x| items(x).is_some_and(|x| x.len() == 3))),
        || what.to_owned(),
    )?;
    rising(
        v,
        |x| Value::Array(list(x).iter().take(2).cloned().collect()),
        "sender_nonces",
    )?;
    let networks = ethereum_networks();
    array(v, |x| {
        let Some([network, sender, nonce]) = items(x).map(Vec::as_slice) else {
            return Err(what.to_owned());
        };
        let mut out = len_head(4, 3)?;
        out.extend(text_of(network, Some(&networks), "sender network")?);
        out.extend(address(sender)?);
        out.extend(uint(nonce, 0, MAX53, "consumed nonce")?);
        Ok(out)
    })
}

/// Plan 1zs's `deposit_day`: pairs [`asset`, `amount`] for `BTC` and `USDT`.
fn deposit_day(v: &Value) -> Enc {
    pairs(
        v,
        &[&|a| text_of(a, Some(USER_ASSETS), "deposit_day asset")],
        &any_amount,
        "deposit_day",
    )
}

/// Plan 1zs's `deposit_daily`: arrays [`account`, `asset`, map `day`, `amount`], by account
/// then asset.
fn deposit_daily(v: &Value) -> Enc {
    let what = "deposit_daily: not an array of [account, asset, map day, amount]";
    need(
        items(v).is_some_and(|l| l.iter().all(|x| items(x).is_some_and(|x| x.len() == 4))),
        || what.to_owned(),
    )?;
    rising(
        v,
        |x| Value::Array(items(x).map_or_else(Vec::new, |e| e[..2].to_vec())),
        "deposit_daily",
    )?;
    array(v, |x| {
        let Some([holder, of, day_map, sum]) = items(x).map(Vec::as_slice) else {
            return Err(what.to_owned());
        };
        let mut out = len_head(4, 4)?;
        out.extend(account(holder)?);
        out.extend(text_of(of, Some(USER_ASSETS), "deposit_daily asset")?);
        out.extend(cmap(
            day_map,
            &[("day", &|d| uint(d, 0, MAX53, "deposit day"))],
            "deposit_daily entry",
        )?);
        out.extend(any_amount(sum)?);
        Ok(out)
    })
}

fn withdrawal(v: &Value, mainnet: bool, zr: bool) -> Enc {
    let ethereum = fbx_journal::is_ethereum_network(network_of(text_str(get(v, "rail"))));
    let gassed = zr.then_some(ethereum);
    let attempts = |a: &Value| {
        if mainnet {
            pairs(a, &[&attempt_number], &attempt, "prepared attempts")
        } else {
            array(a, attempt)
        }
    };
    let completions = |c: &Value| settled(c, "completions", gassed);
    let paid_twice = |p: &Value| settled(p, "paid_twice", gassed);
    let failed = |f: &Value| failures(f, zr && ethereum);
    let resolved = |r: &Value| resolutions(r, gassed);
    let mut fields: Vec<Field<'_>> = vec![
        ("account", &account),
        ("rail", &rail),
        ("to", &address),
        ("amount", &any_amount),
        ("fee", &any_amount),
        ("client_id", &client_id),
        ("state", &|s: &Value| text_of(s, Some(STATES), "state")),
        ("attempts", &attempts),
        ("broadcasts", &|b: &Value| array(b, broadcast)),
        ("completions", &completions),
        ("paid_twice", &paid_twice),
        ("failures", &failed),
    ];
    if mainnet {
        fields.push(("newest_broadcast", &newest_broadcast));
        fields.push(("resolutions", &resolved));
    }
    cmap(v, &fields, "withdrawal")
}

fn disposition(v: &Value, mainnet: bool) -> Enc {
    let mut fields: Vec<Field<'_>> = vec![
        ("occurrence", &occurrence),
        ("kind", &|k: &Value| {
            text_of(k, Some(DISPOSITION), "disposition")
        }),
        ("account", &|a: &Value| null_or(a, account)),
        ("asset", &|a: &Value| null_or(a, asset)),
        ("block", &block),
        ("live", &|b: &Value| boolean(b, "live")),
        ("credited_to", &|a: &Value| null_or(a, account)),
    ];
    if mainnet {
        fields.push(("rail", &rail));
        fields.push(("reason", &disposition_reason));
        fields.push(("origin", &optional_origin));
        fields.push(("inventory_origin", &optional_inventory_origin));
    }
    cmap(v, &fields, "disposition")
}

fn house_addresses(v: &Value) -> Enc {
    need(
        items(v).is_some_and(|l| l.iter().all(|x| items(x).is_some_and(|x| x.len() == 3))),
        || "house_addresses: not an array of [rail, address, asset]".to_owned(),
    )?;
    rising(v, Clone::clone, "house_addresses")?;
    array(v, |x| {
        let Some([r, a, s]) = items(x).map(Vec::as_slice) else {
            return Err("house_addresses: not an array of [rail, address, asset]".to_owned());
        };
        let mut out = len_head(4, 3)?;
        out.extend(rail(r)?);
        out.extend(address(a)?);
        out.extend(asset(s)?);
        Ok(out)
    })
}

fn nonces(v: &Value) -> Enc {
    rising(v, Clone::clone, "nonces")?;
    array(v, |n| hexbytes(n, 16, "nonce"))
}

fn paused(v: &Value) -> Enc {
    rising(v, Clone::clone, "paused")?;
    array(v, asset)
}

fn day_amount(what: &'static str) -> impl Fn(&Value) -> Enc {
    move |d| cmap(d, &[("day", &day), ("amount", &any_amount)], what)
}

fn feed(f: &Value) -> Enc {
    text_of(f, Some(FEED), "feed")
}

fn reconciled_entry(r: &Value) -> Enc {
    cmap(
        r,
        &[
            ("cut", &position),
            ("difference", &|d: &Value| signed(d, "signed")),
            ("adjusted_since", &|b: &Value| boolean(b, "adjusted_since")),
        ],
        "reconciled",
    )
}

fn positive_by(v: &Value, keys: &[Key<'_>], what: &str) -> Enc {
    pairs(v, keys, &|a: &Value| positive(a, what), what)
}

fn signed_by(v: &Value, keys: &[Key<'_>], what: &str) -> Enc {
    pairs(v, keys, &|s: &Value| nonzero_signed(s, what), what)
}

fn custody(v: &Value, mainnet: bool, zr: bool) -> Enc {
    cmap(
        v,
        &[
            ("ledgers", &|x: &Value| signed_by(x, &[&ledger], "ledgers")),
            ("held", &|x: &Value| {
                positive_by(x, &[&account, &user_asset], "held")
            }),
            ("debt", &|x: &Value| {
                positive_by(x, &[&account, &user_asset], "debt")
            }),
            ("fees", &|x: &Value| positive_by(x, &[&asset], "fees")),
            ("daily", &|x: &Value| {
                pairs(x, &[&account, &user_asset], &day_amount("daily"), "daily")
            }),
            ("exchange_daily", &|x: &Value| {
                pairs(
                    x,
                    &[&user_asset],
                    &day_amount("exchange_daily"),
                    "exchange_daily",
                )
            }),
            ("addresses", &|x: &Value| {
                pairs(x, &[&account, &rail], &address, "addresses")
            }),
            ("house_addresses", &house_addresses),
            ("dispositions", &|x: &Value| {
                pairs(
                    x,
                    &[&identity],
                    &|d| disposition(d, mainnet),
                    "dispositions",
                )
            }),
            ("withdrawals", &|x: &Value| {
                pairs(x, &[&seq], &|w| withdrawal(w, mainnet, zr), "withdrawals")
            }),
            ("client_ids", &|x: &Value| {
                pairs(x, &[&account, &client_id], &seq, "client_ids")
            }),
            ("cursors", &|x: &Value| {
                pairs(x, &[&rail, &feed], &block, "cursors")
            }),
            ("nonces", &nonces),
            ("reconciled", &|x: &Value| {
                pairs(x, &[&asset], &reconciled_entry, "reconciled")
            }),
            ("paused", &paused),
            ("baseline", &|x: &Value| {
                positive_by(x, &[&asset], "baseline")
            }),
            ("adjusted", &|x: &Value| signed_by(x, &[&asset], "adjusted")),
            ("flow", &|x: &Value| positive_by(x, &[&asset], "flow")),
            ("net", &|x: &Value| signed_by(x, &[&user_asset], "net")),
        ],
        "custody",
    )
}

fn confirmed(v: &Value) -> Enc {
    cmap(
        v,
        &[
            ("last", &|p: &Value| null_or(p, position)),
            ("unconfirmed", &|p: &Value| null_or(p, position)),
        ],
        "confirmed",
    )
}

fn key_entry(value: &Value) -> Enc {
    let permissions = get(value, "permissions");
    let scopes = list(permissions);
    need(
        matches!(scopes, [Value::Text(a)] if a == "read")
            || matches!(scopes, [Value::Text(a), Value::Text(b)] if a == "read" && (b == "trade" || b == "withdraw"))
            || matches!(scopes, [Value::Text(a), Value::Text(b), Value::Text(c)] if a == "read" && b == "trade" && c == "withdraw"),
        || "key permissions".to_owned(),
    )?;
    let ranges = get(value, "ip_ranges");
    let r = list(ranges);
    need(
        matches!(ranges, Value::Array(_))
            && strictly_rising(r)
            && r.iter()
                .all(|x| matches!(x, Value::Text(s) if fbx_journal::canonical_ip_range(s))),
        || "canonical key IP ranges".to_owned(),
    )?;
    need(
        !scopes.iter().any(|x| text_str(x) == "withdraw") || !r.is_empty(),
        || "withdraw permission requires an IP range".to_owned(),
    )?;
    cmap(
        value,
        &[
            ("account", &account),
            ("permissions", &|x| array(x, text)),
            ("ip_ranges", &|x| array(x, text)),
            ("state", &|x| {
                text_of(x, Some(&["created", "revoked"]), "state")
            }),
        ],
        "key",
    )
}

fn key_map(v: &Value) -> Enc {
    cmap(
        v,
        &[
            ("entries", &|x| {
                pairs(x, &[&|k| hexbytes(k, 16, "key id")], &key_entry, "keys")
            }),
            ("creation_operations", &|x| {
                let ops = items(x).ok_or("creation operations")?;
                need(strictly_rising(ops), || {
                    "creation operations sorted and unique".to_owned()
                })?;
                array(x, |op| {
                    let values = items(op)
                        .filter(|a| a.len() == 2)
                        .ok_or("creation operations")?;
                    let mut out = len_head(4, 2)?;
                    out.extend(account(&values[0])?);
                    out.extend(hexbytes(&values[1], 16, "operation id")?);
                    Ok(out)
                })
            }),
        ],
        "keys",
    )
}

/// Encodes a state, every check of the schema's types applied, as the oracle's `snapshot`.
fn snapshot(v: &Value, format: u32) -> Enc {
    let mainnet = matches!(v, Value::Map(m) if m.contains_key("pilot"));
    let zr = pilot_rules(v);
    let custody_field = |x: &Value| custody(x, mainnet, zr);
    let pilot_field = |x: &Value| pilot(x, zr);
    let book_field = |x: &Value| book(x, format);
    let format_field = |x: &Value| fixed_int(x, i128::from(format), "format");
    let mut fields: Vec<Field<'_>> = vec![
        ("format", &format_field),
        ("position", &position),
        ("hash", &|h: &Value| hexbytes(h, 32, "hash")),
        ("rule_version", &|x: &Value| {
            one_of(x, &[1, 2, 3], "rule_version")
        }),
        ("record_format", &|x: &Value| {
            fixed_int(x, 2, "record_format")
        }),
        ("assets", &assets),
        ("rails", &rails),
        ("operators", &operators),
        ("limits", &limits),
        ("markets", &|m: &Value| null_or(m, markets)),
        ("markets_next", &|m: &Value| null_or(m, markets)),
        ("terms", &terms),
        ("book", &book_field),
        ("custody", &custody_field),
        ("keys", &key_map),
        ("confirmed", &confirmed),
    ];
    if mainnet {
        fields.push(("pilot", &pilot_field));
    }
    cmap(v, &fields, "snapshot")
}

pub(crate) fn list(v: &Value) -> &[Value] {
    items(v).map_or(&[], Vec::as_slice)
}

pub(crate) fn text_str(v: &Value) -> &str {
    match v {
        Value::Text(s) => s,
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Array(_)
        | Value::Map(_)
        | Value::Other(_) => "",
    }
}

pub(crate) fn number(v: &Value) -> i128 {
    int(v).unwrap_or(0)
}

/// K(state): the batches a live order, the sealed batch and the orders it seals, and the
/// rotation numbers name (spec 001zz section 5, S2).
fn kept_batches(eng: &Value) -> BTreeSet<i128> {
    let mut keep = BTreeSet::new();
    for l in list(get(eng, "live")) {
        let open = get(list(l).get(1).unwrap_or(&Value::Null), "open");
        if let Some(b) = int(get(open, "batch")) {
            keep.insert(b);
        }
    }
    for r in list(get(eng, "rotation")) {
        if let Some(b) = list(r).get(1).and_then(int) {
            keep.insert(b);
        }
    }
    let sealed = get(eng, "sealed");
    if *sealed != Value::Null {
        if let Some(b) = int(get(sealed, "batch")) {
            keep.insert(b);
        }
        for o in list(get(sealed, "orders")) {
            if let Some(b) = int(get(o, "batch")) {
                keep.insert(b);
            }
        }
    }
    keep
}

/// Encoding 5's `batches`: the entries whose key is in K, as the oracle's `projected` writes
/// them. The keys that stay keep their order, so positions are never rewritten.
fn projected_batches(b: &Value, keep: &BTreeSet<i128>) -> Value {
    Value::Array(
        list(b)
            .iter()
            .filter(|p| {
                list(p)
                    .first()
                    .and_then(int)
                    .is_some_and(|k| keep.contains(&k))
            })
            .cloned()
            .collect(),
    )
}

/// Every batch the book names has a `batches` entry, looked up in a set of the keys built once.
/// Encoding 5 requires entries only for K's members (spec 001zz section 5, S2).
fn batches_named(bk: &Value, format: u32) -> Result<(), String> {
    let eng = get(bk, "engine");
    let known: BTreeSet<&Value> = list(get(bk, "batches"))
        .iter()
        .filter_map(|p| list(p).first())
        .collect();
    let named: Vec<Value> = if format == FORMAT_5 {
        kept_batches(eng).into_iter().map(Value::Int).collect()
    } else {
        let mut named: Vec<Value> = Vec::new();
        for l in list(get(eng, "live")) {
            named.push(get(get(list(l).get(1).unwrap_or(&Value::Null), "open"), "batch").clone());
        }
        for g in list(get(eng, "gone")) {
            named.push(
                list(list(g).get(1).unwrap_or(&Value::Null))
                    .get(2)
                    .cloned()
                    .unwrap_or(Value::Null),
            );
        }
        for r in list(get(eng, "rotation")) {
            named.push(list(r).get(1).cloned().unwrap_or(Value::Null));
        }
        for acc in list(get(eng, "accounts")) {
            for a in list(get(list(acc).get(1).unwrap_or(&Value::Null), "answers")) {
                named.push(get(list(a).get(1).unwrap_or(&Value::Null), "batch").clone());
            }
        }
        let sealed = get(eng, "sealed");
        if *sealed != Value::Null {
            named.push(get(sealed, "batch").clone());
            named.extend(
                list(get(sealed, "orders"))
                    .iter()
                    .map(|o| get(o, "batch").clone()),
            );
        }
        named
    };
    for b in &named {
        need(*b == Value::Null || known.contains(b), || {
            format!("batch {} has no batches entry", repr(b))
        })?;
    }
    Ok(())
}

/// The sealed batch agrees between the book and the engine and with its live orders; its position
/// is read from a map of the batch keys built once.
fn sealed_consistent(bk: &Value) -> Result<(), String> {
    let eng = get(bk, "engine");
    let sealed = get(eng, "sealed");
    need(
        (*get(bk, "sealed") == Value::Null) == (*sealed == Value::Null),
        || "book.sealed and engine.sealed disagree on whether a batch is sealed".to_owned(),
    )?;
    let live_sealed: BTreeMap<i128, &Value> = list(get(eng, "live"))
        .iter()
        .filter_map(|l| match list(l) {
            [k, o] if *get(get(o, "open"), "sealed") == Value::Bool(true) => Some((number(k), o)),
            _ => None,
        })
        .collect();
    if *sealed == Value::Null {
        need(live_sealed.is_empty(), || {
            "a live order is sealed but no batch is".to_owned()
        })?;
    } else {
        let mut positions: BTreeMap<&Value, Option<&Value>> = BTreeMap::new();
        for p in list(get(bk, "batches")) {
            if let Some(key) = list(p).first() {
                positions.entry(key).or_insert_with(|| list(p).get(1));
            }
        }
        let at = positions.get(get(sealed, "batch")).copied().flatten();
        need(Some(get(bk, "sealed")) == at, || {
            "book.sealed is not the sealed batch's position".to_owned()
        })?;
        need(get(bk, "reference") == get(sealed, "reference"), || {
            "book.reference is not the sealed batch's frozen reference".to_owned()
        })?;
        let ids: Vec<i128> = list(get(sealed, "orders"))
            .iter()
            .map(|o| number(get(o, "id")))
            .collect();
        need(
            ids == live_sealed.keys().copied().collect::<Vec<_>>(),
            || "the sealed orders are not the sealed live orders".to_owned(),
        )?;
        for o in list(get(sealed, "orders")) {
            let id = number(get(o, "id"));
            let lo = live_sealed.get(&id).copied().unwrap_or(&Value::Null);
            let open = get(lo, "open");
            let same = get(o, "account") == get(lo, "account")
                && ["side", "price", "lots", "batch", "seq"]
                    .iter()
                    .all(|k| get(o, k) == get(open, k));
            need(same, || {
                format!("sealed order {id} differs from its live order")
            })?;
        }
    }
    Ok(())
}

/// `placed` holds exactly the answered client order ids.
fn placed_consistent(bk: &Value) -> Result<(), String> {
    let eng = get(bk, "engine");
    let mut answered: Vec<(String, i128)> = list(get(eng, "accounts"))
        .iter()
        .flat_map(|acc| {
            let a = text_str(list(acc).first().unwrap_or(&Value::Null)).to_owned();
            list(get(list(acc).get(1).unwrap_or(&Value::Null), "answers"))
                .iter()
                .map(move |c| (a.clone(), number(list(c).first().unwrap_or(&Value::Null))))
                .collect::<Vec<_>>()
        })
        .collect();
    answered.sort();
    let mut placed: Vec<(String, i128)> = list(get(bk, "placed"))
        .iter()
        .map(|p| {
            (
                text_str(list(p).first().unwrap_or(&Value::Null)).to_owned(),
                number(list(p).get(1).unwrap_or(&Value::Null)),
            )
        })
        .collect();
    placed.sort();
    need(placed == answered, || {
        "placed does not match the answers".to_owned()
    })
}

/// The book's own rules, as encoding 3 holds them (the oracle's `consistent`).
fn consistent(state: &Value, format: u32) -> Result<(), String> {
    let bk = get(state, "book");
    batches_named(bk, format)?;
    sealed_consistent(bk)?;
    placed_consistent(bk)
}

fn asset_of(rail: &str) -> &str {
    rail.split_once('/').map_or("", |(a, _)| a)
}

fn network_of(rail: &str) -> &str {
    rail.split_once('/').map_or("", |(_, n)| n)
}

fn fee_coin(rail: &str) -> &'static str {
    match fbx_journal::network_family(network_of(rail)) {
        Some(fbx_journal::NetworkFamily::Bitcoin(_)) => "BTC",
        Some(fbx_journal::NetworkFamily::Ethereum { .. }) => "ETH",
        None => "TRX",
    }
}

fn minimum(asset: &str) -> i128 {
    match asset {
        "BTC" => 10_000,
        "USDT" => 1_000_000,
        _ => 0,
    }
}

fn hard_maximum(asset: &str) -> i128 {
    match asset {
        "BTC" => 2_100_000_000_000_000,
        "ETH" => 1_000_000_000_000_000_000_000_000_000,
        _ => 1_000_000_000_000_000_000,
    }
}

pub(crate) fn pair(entry: &Value) -> (&[Value], &Value) {
    match list(entry).split_last() {
        Some((value, keys)) => (keys, value),
        None => (&[], &Value::Null),
    }
}

pub(crate) fn key_text(entry: &Value, i: usize) -> &str {
    text_str(pair(entry).0.get(i).unwrap_or(&Value::Null))
}

/// Rule S1 of plan 1zs slice 15 part 2b: every mainnet snapshot carries the `pilot` map, a
/// rehearsal rail set's may, and no other rails' does.
fn pilot_presence_consistent(state: &Value) -> Result<(), String> {
    let rails_given = list(get(state, "rails"));
    let is_mainnet = rails_given
        .iter()
        .any(|r| MAINNET_RAILS.contains(&text_str(get(r, "rail"))));
    let has_pilot = matches!(state, Value::Map(map) if map.contains_key("pilot"));
    need(!is_mainnet || has_pilot, || {
        "pilot: present exactly for mainnet rails".to_owned()
    })?;
    let mut ids: Vec<&str> = rails_given
        .iter()
        .map(|r| text_str(get(r, "rail")))
        .collect();
    ids.sort_unstable();
    let rehearsal = fbx_journal::REHEARSAL_RAILS.iter().any(|set| {
        let mut set = set.to_vec();
        set.sort_unstable();
        ids == set
    });
    need(!has_pilot || is_mainnet || rehearsal, || {
        "pilot: only on mainnet or rehearsal rails".to_owned()
    })
}

/// The rails follow section 2 and every rail the custody state names is one of them.
fn rails_consistent(state: &Value) -> Result<(), String> {
    let c = get(state, "custody");
    let rails_given = list(get(state, "rails"));
    for r in rails_given {
        let id = text_str(get(r, "rail"));
        need(number(get(r, "minimum")) == minimum(asset_of(id)), || {
            format!(
                "rails: {id} has minimum {}, not its asset's",
                repr(get(r, "minimum"))
            )
        })?;
        need(
            (*get(r, "token") != Value::Null) == (asset_of(id) == "USDT"),
            || format!("rails: {id} names a token only if it is a USDT rail"),
        )?;
    }
    let tokens: Vec<(String, String)> = rails_given
        .iter()
        .filter(|r| *get(r, "token") != Value::Null)
        .map(|r| {
            (
                network_of(text_str(get(r, "rail"))).to_owned(),
                text_str(get(r, "token")).to_owned(),
            )
        })
        .collect();
    need(
        tokens.len() == tokens.iter().collect::<BTreeSet<_>>().len(),
        || "rails: two rails on one network share a token".to_owned(),
    )?;
    let known: BTreeSet<&str> = rails_given
        .iter()
        .map(|r| text_str(get(r, "rail")))
        .collect();
    let mut named: Vec<&str> = list(get(c, "addresses"))
        .iter()
        .map(|k| key_text(k, 1))
        .collect();
    named.extend(
        list(get(c, "house_addresses"))
            .iter()
            .map(|h| text_str(list(h).first().unwrap_or(&Value::Null))),
    );
    named.extend(
        list(get(c, "withdrawals"))
            .iter()
            .map(|w| text_str(get(pair(w).1, "rail"))),
    );
    named.extend(list(get(c, "cursors")).iter().map(|k| key_text(k, 0)));
    for r in named {
        need(known.contains(r), || {
            format!("rail {r} is not one of the snapshot's rails")
        })?;
    }
    Ok(())
}

/// No user account is a ledger id; debt, suspense, fees and the pause follow section 3.
fn accounts_consistent(state: &Value) -> Result<(), String> {
    let c = get(state, "custody");
    let eng = get(get(state, "book"), "engine");
    let accounts = list(get(eng, "accounts"));
    let mut users: Vec<&str> = Vec::new();
    for key in ["held", "debt", "daily", "addresses", "client_ids"] {
        users.extend(list(get(c, key)).iter().map(|k| key_text(k, 0)));
    }
    users.extend(accounts.iter().map(|a| key_text(a, 0)));
    for a in users {
        need(ledger_of(a).is_none(), || {
            format!("account {a} is a ledger id outside ledgers")
        })?;
    }
    for d in list(get(c, "debt")) {
        let (a, asset_id) = (key_text(d, 0), key_text(d, 1));
        let funds = accounts
            .iter()
            .find(|e| key_text(e, 0) == a)
            .map_or(&Value::Null, |e| get(pair(e).1, "funds"));
        let key = if asset_id == "BTC" {
            "btc_available"
        } else {
            "usdt_available"
        };
        need(number(get(funds, key)) == 0, || {
            format!("account {a} has debt in {asset_id} but available in the engine")
        })?;
    }
    for l in list(get(c, "ledgers")) {
        let lid = key_text(l, 0);
        if ledger_of(lid).is_some_and(|(role, _)| role == "02") {
            let v = list(pair(l).1);
            need(
                v.first() != Some(&Value::Bool(true)) || v.get(1) == Some(&Value::Int(0)),
                || format!("suspense {lid} is negative"),
            )?;
        }
    }
    need(list(get(c, "fees")).is_empty(), || {
        "fees: not empty, but every format-2 withdrawal fee is 0".to_owned()
    })?;
    let mut want_paused: Vec<&str> = list(get(c, "reconciled"))
        .iter()
        .filter(|r| list(get(pair(r).1, "difference")).first() == Some(&Value::Bool(true)))
        .map(|r| key_text(r, 0))
        .collect();
    want_paused.sort_unstable();
    let have_paused: Vec<&str> = list(get(c, "paused")).iter().map(text_str).collect();
    need(have_paused == want_paused, || {
        format!(
            "paused {} is not the assets with a negative difference {}",
            names(&have_paused),
            names(&want_paused)
        )
    })?;
    Ok(())
}

/// Client ids name their withdrawals and every position is at or before the snapshot's.
fn positions_consistent(state: &Value) -> Result<(), String> {
    let c = get(state, "custody");
    let withdrawals = list(get(c, "withdrawals"));
    let mut ids: Vec<(String, i128, i128)> = withdrawals
        .iter()
        .map(|w| {
            let (k, v) = pair(w);
            (
                text_str(get(v, "account")).to_owned(),
                number(get(v, "client_id")),
                number(k.first().unwrap_or(&Value::Null)),
            )
        })
        .collect();
    ids.sort();
    let mut given: Vec<(String, i128, i128)> = list(get(c, "client_ids"))
        .iter()
        .map(|x| {
            let l = list(x);
            (
                text_str(l.first().unwrap_or(&Value::Null)).to_owned(),
                number(l.get(1).unwrap_or(&Value::Null)),
                number(l.get(2).unwrap_or(&Value::Null)),
            )
        })
        .collect();
    given.sort();
    need(given == ids, || {
        "client_ids is not each withdrawal's account and client id".to_owned()
    })?;
    let at = number(get(get(state, "position"), "seq"));
    for w in withdrawals {
        let i = number(pair(w).0.first().unwrap_or(&Value::Null));
        need(i < at, || {
            format!("withdrawal {i} is not before the snapshot's position {at}")
        })?;
    }
    for r in list(get(c, "reconciled")) {
        let a = key_text(r, 0);
        need(number(get(get(pair(r).1, "cut"), "seq")) <= at, || {
            format!("the {a} cut is after the snapshot's position")
        })?;
    }
    for key in ["last", "unconfirmed"] {
        let p = get(get(state, "confirmed"), key);
        need(*p == Value::Null || number(get(p, "seq")) <= at, || {
            "a confirmed position is after the snapshot's position".to_owned()
        })?;
    }
    Ok(())
}

/// The journal's token contracts as the snapshot names them: every rail's `token` (plan 1zs
/// slice 15 part 2b, rule 5; Tether's contract is refused by the predicate itself).
fn snapshot_tokens(state: &Value) -> Vec<&str> {
    list(get(state, "rails"))
        .iter()
        .map(|r| get(r, "token"))
        .filter(|t| **t != Value::Null)
        .map(text_str)
        .collect()
}

/// Whether a rail's network is in the Bitcoin family (plan 1zs slice 15 part 2b, rule 1).
fn bitcoin_rail(rail: &str) -> bool {
    fbx_journal::bitcoin_network(network_of(rail)).is_some()
}

fn pilot_consistent<R: Reads>(state: &Value, executions: &Executions<'_, R>) -> Result<(), String> {
    let p = get(state, "pilot");
    let c = get(state, "custody");
    let at = number(get(get(state, "position"), "seq"));
    let tokens = snapshot_tokens(state);
    let known: BTreeSet<&str> = list(get(state, "rails"))
        .iter()
        .map(|r| text_str(get(r, "rail")))
        .collect();
    need(
        list(get(p, "rail_flags"))
            .iter()
            .map(|r| key_text(r, 0))
            .eq(known.iter().copied()),
        || "rail flags: one entry for each rail".to_owned(),
    )?;
    need(
        list(get(p, "house_records"))
            .iter()
            .map(|r| &list(r)[..3])
            .eq(list(get(c, "house_addresses")).iter().map(list)),
        || "house records: exactly the house addresses".to_owned(),
    )?;
    let enrolled: Vec<&Value> = list(get(p, "enrolled")).iter().map(|e| pair(e).1).collect();
    let actors = list(get(c, "addresses"))
        .iter()
        .map(|e| &list(e)[0])
        .chain(
            list(get(c, "withdrawals"))
                .iter()
                .map(|e| get(pair(e).1, "account")),
        )
        .chain(
            list(get(c, "dispositions"))
                .iter()
                .map(|e| pair(e).1)
                .filter(|d| text_str(get(d, "kind")) == "credited")
                .map(|d| get(d, "account")),
        )
        .chain(
            list(get(get(get(state, "book"), "engine"), "live"))
                .iter()
                .map(|e| get(pair(e).1, "account")),
        );
    need(actors.into_iter().all(|a| enrolled.contains(&a)), || {
        "enrolled: an acting account is not enrolled".to_owned()
    })?;
    for h in list(get(p, "house_records")) {
        let fields = list(h);
        let rail = text_str(&fields[0]);
        need(asset_of(rail) == text_str(&fields[2]), || {
            "house records: asset differs from rail".to_owned()
        })?;
        need(
            fbx_journal::canonical_address_with_tokens(rail, text_str(&fields[1]), &tokens),
            || "mainnet address: invalid address".to_owned(),
        )?;
        need(number(get(&fields[3], "seq")) <= at, || {
            "house records: position after snapshot".to_owned()
        })?;
    }
    let eth: BTreeSet<(&str, &str)> = list(get(p, "house_records"))
        .iter()
        .filter(|h| fbx_journal::is_ethereum_network(network_of(key_text(h, 0))))
        .map(|h| (network_of(key_text(h, 0)), text_str(&list(h)[1])))
        .collect();
    need(
        eth.iter()
            .map(|(network, _)| network)
            .collect::<BTreeSet<_>>()
            .len()
            == eth.len(),
        || "house records: Ethereum network has more than one house address".to_owned(),
    )?;
    let own: BTreeSet<(&str, &str)> = list(get(c, "addresses"))
        .iter()
        .map(|e| (network_of(key_text(e, 1)), text_str(pair(e).1)))
        .chain(
            list(get(c, "house_addresses"))
                .iter()
                .map(|e| (network_of(key_text(e, 0)), key_text(e, 1))),
        )
        .collect();
    for e in list(get(c, "addresses")) {
        need(
            fbx_journal::canonical_address_with_tokens(
                key_text(e, 1),
                text_str(pair(e).1),
                &tokens,
            ),
            || "mainnet address: invalid address".to_owned(),
        )?;
    }
    owner_wallets_consistent(p, &known, &own, at, &tokens)?;
    authorizations_consistent(state, !eth.is_empty(), &tokens, executions)?;
    deposit_day_consistent(p)?;
    kill_switches_consistent(state)
}

/// Plan 1zt's group on the object alone (section 5.1, decision 9): each active stop's `seq` at
/// most the snapshot's and no two equal; as many stop nonces as resumes plus active stops; and
/// each held arrival a live, uncredited `rail_stopped` entry at an address bound to its seat.
fn kill_switches_consistent(state: &Value) -> Result<(), String> {
    let p = get(state, "pilot");
    let c = get(state, "custody");
    let at = number(get(get(state, "position"), "seq"));
    let active: Vec<i128> = fbx_journal::KillSwitch::ALL
        .iter()
        .map(|s| get(get(p, "kill_switches"), s.kind()))
        .filter(|v| **v != Value::Null)
        .map(|v| number(get(get(v, "position"), "seq")))
        .collect();
    need(active.iter().all(|n| *n <= at), || {
        "kill_switches: an active stop after the snapshot".to_owned()
    })?;
    need(
        active.iter().collect::<BTreeSet<_>>().len() == active.len(),
        || "kill_switches: two switches share one stop".to_owned(),
    )?;
    let nonces = get(p, "switch_nonces");
    need(
        list(get(nonces, "stop")).len()
            == list(get(nonces, "resume"))
                .len()
                .saturating_add(active.len()),
        || "switch_nonces: the stops are not the resumes plus the active stops".to_owned(),
    )?;
    let dispositions: BTreeMap<&str, &Value> = list(get(c, "dispositions"))
        .iter()
        .map(|e| (key_text(e, 0), pair(e).1))
        .collect();
    let bound: BTreeSet<(&str, &str, &str)> = list(get(c, "addresses"))
        .iter()
        .map(|e| (key_text(e, 0), key_text(e, 1), text_str(pair(e).1)))
        .collect();
    for h in list(get(p, "held")) {
        let [pos, ident, number_of, seat] = list(h) else {
            return Err("held: not an array of [position, identity, occurrence, seat]".to_owned());
        };
        need(number(get(pos, "seq")) <= at, || {
            "held: a disposition after the snapshot".to_owned()
        })?;
        let d = dispositions.get(text_str(ident)).copied();
        let entry = d.filter(|d| {
            get(d, "occurrence") == number_of
                && text_str(get(d, "kind")) == "suspense"
                && *get(d, "live") == Value::Bool(true)
                && *get(d, "credited_to") == Value::Null
                && text_str(get(d, "reason")) == "rail_stopped"
        });
        let Some(d) = entry else {
            return Err("held: not a live, uncredited rail_stopped suspense entry".to_owned());
        };
        let to = identity_of(ident)?
            .get("to")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .unwrap_or_default();
        need(
            bound.contains(&(text_str(seat), text_str(get(d, "rail")), to.as_str())),
            || "held: its seat is not the address's bound seat".to_owned(),
        )?;
    }
    Ok(())
}

/// Plan 1zs's group: `deposit_day` for exactly `BTC` and `USDT`, since every pilot-rules journal
/// launches with it (slice 15 part 2a); a day's entry is a user's and above 0; and each
/// authorization's `time_high` at least its `time`.
fn deposit_day_consistent(p: &Value) -> Result<(), String> {
    let assets: Vec<&str> = list(get(p, "deposit_day"))
        .iter()
        .map(|e| key_text(e, 0))
        .collect();
    need(assets == ["BTC", "USDT"], || {
        "deposit_day: not exactly BTC and USDT, by asset".to_owned()
    })?;
    let daily = list(get(p, "deposit_daily"));
    need(
        daily.iter().all(|e| ledger_of(key_text(e, 0)).is_none()),
        || "deposit_daily: an account is a ledger".to_owned(),
    )?;
    need(
        daily
            .iter()
            .all(|e| list(e).get(3).is_some_and(|n| !equals_zero(n))),
        || "deposit_daily: a zero amount has no entry".to_owned(),
    )?;
    need(
        list(get(p, "authorizations")).iter().all(|e| {
            let a = pair(e).1;
            number(get(a, "time")) <= number(get(a, "time_high"))
        }),
        || "time_high: before its authorization's time".to_owned(),
    )?;
    let clock = get(p, "clock_high");
    let marks: Vec<i128> = list(get(p, "authorizations"))
        .iter()
        .chain(list(get(p, "owner_wallets")))
        .map(|e| number(get(pair(e).1, "time_high")))
        .collect();
    need(marks.iter().all(|m| *m <= number(clock)), || {
        "time_high: above the journal's clock_high".to_owned()
    })
}

fn owner_wallets_consistent(
    p: &Value,
    known: &BTreeSet<&str>,
    own: &BTreeSet<(&str, &str)>,
    at: i128,
    tokens: &[&str],
) -> Result<(), String> {
    for e in list(get(p, "owner_wallets")) {
        let rail = key_text(e, 0);
        let addr = key_text(e, 1);
        let w = pair(e).1;
        need(
            known.contains(rail) && USER_ASSETS.contains(&asset_of(rail)),
            || "owner_wallets: unknown or non-user rail".to_owned(),
        )?;
        need(
            fbx_journal::canonical_address_with_tokens(rail, addr, tokens),
            || "mainnet address: invalid address".to_owned(),
        )?;
        need(
            number(get(w, "added_time"))
                .checked_add(86_400_000_000)
                .is_some_and(|t| number(get(w, "active_at")) >= t),
            || "owner_wallets: activation delay under 24 hours".to_owned(),
        )?;
        let state = text_str(get(w, "state"));
        need(
            (state == "suspended") == (*get(w, "recovery") != Value::Null),
            || "owner_wallets: recovery exactly when suspended".to_owned(),
        )?;
        need(
            state == "removed" || !own.contains(&(network_of(rail), addr)),
            || "owner_wallets: active inventory overlaps our addresses".to_owned(),
        )?;
        let events = list(get(w, "events"));
        need(
            events
                .iter()
                .all(|e| number(get(get(e, "position"), "seq")) <= at),
            || "owner_wallets: signed position after snapshot".to_owned(),
        )?;
        let mut present = false;
        for e in events {
            match text_str(get(e, "kind")) {
                "added" => {
                    need(!present, || {
                        "owner_wallets: add without a removal".to_owned()
                    })?;
                    present = true;
                }
                "removed" => {
                    need(present, || {
                        "owner_wallets: removal without an add".to_owned()
                    })?;
                    present = false;
                }
                _ => need(present, || {
                    "owner_wallets: confirmation without an add".to_owned()
                })?,
            }
        }
        need(present == (state != "removed"), || {
            "owner_wallets: state disagrees with signed events".to_owned()
        })?;
        let high = number(get(w, "time_high"));
        let active_at = number(get(w, "active_at"));
        need(high >= number(get(w, "added_time")), || {
            "owner_wallets: time_high before its added_time".to_owned()
        })?;
        need(state != "pending" || high < active_at, || {
            "owner_wallets: a pending wallet's time_high reaches its active_at".to_owned()
        })?;
        need(state != "active" || high >= active_at, || {
            "owner_wallets: an active wallet's time_high is before its active_at".to_owned()
        })?;
    }
    Ok(())
}

/// The operations a `pilot` map's authorizations may name: the user withdrawals, and under plan
/// 1zr's form the house operations, with each Ethereum network's house address, which sends a
/// user withdrawal and a top-up.
struct Operations<'a> {
    withdrawals: BTreeMap<i128, &'a Value>,
    house: BTreeMap<i128, &'a Value>,
    all: BTreeMap<i128, &'a Value>,
    houses: BTreeMap<&'a str, &'a str>,
}

impl<'a> Operations<'a> {
    fn of(state: &'a Value) -> Self {
        let p = get(state, "pilot");
        let by_id = |entries: &'a Value| -> BTreeMap<i128, &'a Value> {
            list(entries)
                .iter()
                .map(|e| (number(&pair(e).0[0]), pair(e).1))
                .collect()
        };
        let withdrawals = by_id(get(get(state, "custody"), "withdrawals"));
        let house = if pilot_rules(state) {
            by_id(get(p, "house_operations"))
        } else {
            BTreeMap::new()
        };
        let mut all = withdrawals.clone();
        all.extend(house.iter().map(|(k, v)| (*k, *v)));
        let houses = list(get(p, "house_records"))
            .iter()
            .filter(|h| fbx_journal::is_ethereum_network(network_of(key_text(h, 0))))
            .map(|h| (network_of(key_text(h, 0)), text_str(&list(h)[1])))
            .collect();
        Self {
            withdrawals,
            house,
            all,
            houses,
        }
    }

    /// The address an operation's Ethereum transactions are sent from: a sweep's source seat, else
    /// its network's house address.
    fn sender<'w>(&'w self, id: i128, w: &'w Value) -> Option<&'w str> {
        if self.house.contains_key(&id) && text_str(get(w, "kind")) == "sweep" {
            Some(text_str(get(w, "address")))
        } else {
            self.houses
                .get(network_of(text_str(get(w, "rail"))))
                .copied()
        }
    }
}

fn authorizations_consistent<R: Reads>(
    state: &Value,
    eth_house: bool,
    tokens: &[&str],
    executions: &Executions<'_, R>,
) -> Result<(), String> {
    let p = get(state, "pilot");
    let c = get(state, "custody");
    let at = number(get(get(state, "position"), "seq"));
    let ops = Operations::of(state);
    let zr = pilot_rules(state);
    if zr {
        house_operations_consistent(state, &ops.house, tokens)?;
        executions_consistent(executions, &ops.all)?;
    }
    let (auths, all_auths) = collect_authorizations(p, c, at, eth_house, &ops, tokens)?;
    authorization_history(p, &ops.all, &auths, all_auths)?;
    prepared_consistent(&ops, &auths, zr, executions)?;
    if zr {
        indices_consistent(state)?;
        sender_nonces_consistent(p, &ops, &auths, executions)?;
    }
    Ok(())
}

/// Plan 1zs slice 15 part 3 (3.2): each house operation's id is below the snapshot's position and
/// no withdrawal's, its client id unique among house operations, a top-up's sweep a lower sweep
/// on its network, and its address a canonical seat address of its network and no token.
fn house_operations_consistent(
    state: &Value,
    house: &BTreeMap<i128, &Value>,
    tokens: &[&str],
) -> Result<(), String> {
    let c = get(state, "custody");
    let at = number(get(get(state, "position"), "seq"));
    let known: BTreeSet<&str> = list(get(state, "rails"))
        .iter()
        .map(|r| text_str(get(r, "rail")))
        .collect();
    let seats: BTreeSet<(&str, &str)> = list(get(c, "addresses"))
        .iter()
        .map(|e| (network_of(key_text(e, 1)), text_str(pair(e).1)))
        .collect();
    let withdrawals: BTreeSet<i128> = list(get(c, "withdrawals"))
        .iter()
        .map(|e| number(&pair(e).0[0]))
        .collect();
    let clients: Vec<&Value> = house.values().map(|o| get(o, "client_id")).collect();
    need(
        clients.len() == clients.iter().collect::<BTreeSet<_>>().len(),
        || "house operations: a client_id repeated".to_owned(),
    )?;
    for (i, o) in house {
        need(!withdrawals.contains(i), || {
            "house operations: an id is also a withdrawal's".to_owned()
        })?;
        need(*i <= at, || {
            format!("house operation {i} is after the snapshot's position {at}")
        })?;
        let r = text_str(get(o, "rail"));
        if text_str(get(o, "kind")) == "top_up" {
            let swept = int(get(o, "sweep")).and_then(|s| house.get(&s).map(|w| (s, *w)));
            need(
                swept.is_some_and(|(s, w)| {
                    text_str(get(w, "kind")) == "sweep"
                        && s < *i
                        && network_of(text_str(get(w, "rail"))) == network_of(r)
                }),
                || {
                    "house operation: a top-up's sweep is not a lower sweep on its network"
                        .to_owned()
                },
            )?;
        }
        need(known.contains(r), || {
            format!("rail {r} is not one of the snapshot's rails")
        })?;
        let addr = text_str(get(o, "address"));
        need(
            fbx_journal::canonical_address_with_tokens(r, addr, tokens),
            || "mainnet address: invalid address".to_owned(),
        )?;
        need(seats.contains(&(network_of(r), addr)), || {
            "house operation: address is not a seat address of its network".to_owned()
        })?;
    }
    Ok(())
}

/// Plan 1zs slice 15 part 3 (3.2): each failed execution names an operation on an Ethereum rail
/// and a prepared send or bump of it with its txid, its fee at most the attempt's bound; an ended
/// one is not untouched, and a live one is its attempt's only live outcome.
fn executions_consistent<R: Reads>(
    executions: &Executions<'_, R>,
    operations: &BTreeMap<i128, &Value>,
) -> Result<(), String> {
    let mut live_seen = BTreeSet::new();
    let mut indexed: BTreeMap<i128, OperationIndex<'_>> = BTreeMap::new();
    for (xid, &(attempt_no, _, body)) in executions.all() {
        let op = operations
            .get(&xid)
            .ok_or("executions: an execution names no operation the snapshot holds")?;
        need(
            fbx_journal::is_ethereum_network(network_of(text_str(get(op, "rail")))),
            || "executions: an execution of an operation off Ethereum".to_owned(),
        )?;
        let index = indexed.entry(xid).or_insert_with(|| OperationIndex::of(op));
        let prepared = index
            .attempts
            .get(&attempt_no)
            .copied()
            .filter(|item| {
                ["send", "bump"].contains(&text_str(get(item, "kind")))
                    && get(item, "txid") == get(body, "txid")
            })
            .ok_or("executions: an execution names no prepared send or bump of its operation")?;
        need(
            number(get(body, "network_fee")) <= number(get(prepared, "network_fee")),
            || {
                "executions: an execution's network_fee is above its attempt's prepared network_fee"
                    .to_owned()
            },
        )?;
        need(
            live(body) || *get(body, "untouched") == Value::Bool(false),
            || "executions: an ended execution cannot be untouched".to_owned(),
        )?;
        if live(body) {
            let booked = index.booked.contains(&attempt_no);
            need(!booked && live_seen.insert((xid, attempt_no)), || {
                "executions: a live execution of an attempt with a live outcome".to_owned()
            })?;
        }
    }
    Ok(())
}

/// One operation's prepared attempts by number, and the attempts a live completion, paid-twice
/// record or resolution books, read once for all of its executions.
struct OperationIndex<'a> {
    attempts: BTreeMap<i128, &'a Value>,
    booked: BTreeSet<i128>,
}

impl<'a> OperationIndex<'a> {
    fn of(op: &'a Value) -> Self {
        let mut attempts = BTreeMap::new();
        for item in list(get(op, "attempts")) {
            attempts
                .entry(number(&pair(item).0[0]))
                .or_insert(pair(item).1);
        }
        let booked = list(get(op, "completions"))
            .iter()
            .chain(list(get(op, "paid_twice")))
            .filter(|item| live(item))
            .map(|item| number(get(item, "attempt")))
            .chain(
                list(get(op, "resolutions"))
                    .iter()
                    .filter(|item| *get(item, "ended_at") == Value::Null)
                    .map(|item| number(get(item, "attempt"))),
            )
            .collect();
        Self { attempts, booked }
    }
}

/// Plan 1zs slice 15 part 3 (3.1): `indices` holds one entry per Ethereum-family network of the
/// rails, each one past the seat addresses on that network's rails.
fn indices_consistent(state: &Value) -> Result<(), String> {
    let c = get(state, "custody");
    let networks: BTreeSet<&str> = list(get(state, "rails"))
        .iter()
        .map(|r| network_of(text_str(get(r, "rail"))))
        .filter(|n| fbx_journal::is_ethereum_network(n))
        .collect();
    let want: Vec<Value> = networks
        .iter()
        .map(|n| {
            let seats = list(get(c, "addresses"))
                .iter()
                .filter(|e| network_of(key_text(e, 1)) == *n)
                .count();
            Value::Array(vec![
                Value::Text((*n).to_owned()),
                Value::Int(i128::try_from(seats).unwrap_or(i128::MAX).saturating_add(1)),
            ])
        })
        .collect();
    need(
        list(get(get(state, "pilot"), "indices")) == want.as_slice(),
        || {
            "indices: not one entry per Ethereum network of the rails, each one past its seat addresses"
            .to_owned()
        },
    )
}

/// Plan 1zs slice 15 part 3 (3.1): `sender_nonces` holds each sender's highest nonce consumed by
/// a live completion, paid-twice record, resolution or failed execution, or by one of our
/// attempts among a live failure's spenders, and no sender that consumed none. A spender whose
/// txid two attempts of the operation share is the lower-numbered attempt, as in the writer.
fn sender_nonces_consistent<R: Reads>(
    p: &Value,
    ops: &Operations<'_>,
    auths: &Authorizations<'_>,
    executions: &Executions<'_, R>,
) -> Result<(), String> {
    let mut used: BTreeMap<(String, String), i128> = BTreeMap::new();
    for (i, w) in &ops.all {
        let r = text_str(get(w, "rail"));
        if !fbx_journal::is_ethereum_network(network_of(r)) {
            continue;
        }
        let mut named: Vec<i128> = list(get(w, "completions"))
            .iter()
            .chain(list(get(w, "paid_twice")))
            .filter(|e| live(e))
            .map(|e| number(get(e, "attempt")))
            .collect();
        named.extend(
            list(get(w, "resolutions"))
                .iter()
                .filter(|e| *get(e, "ended_at") == Value::Null)
                .map(|e| number(get(e, "attempt"))),
        );
        named.extend(
            executions
                .of_op(*i)
                .iter()
                .filter(|(_, _, body)| live(body))
                .map(|(n, _, _)| *n),
        );
        let mut ours: BTreeMap<&str, i128> = BTreeMap::new();
        for a in list(get(w, "attempts")) {
            ours.entry(text_str(get(pair(a).1, "txid")))
                .or_insert_with(|| number(&pair(a).0[0]));
        }
        for f in list(get(w, "failures")).iter().filter(|f| live(f)) {
            for e in list(get(f, "proof")) {
                for s in list(get(e, "spenders")) {
                    if let Some(n) = ours.get(text_str(get(s, "txid"))) {
                        named.push(*n);
                    }
                }
            }
        }
        for n in named {
            if let Some(a) = auths.get(i).and_then(|x| x.get(&n)) {
                let key = (
                    network_of(r).to_owned(),
                    ops.sender(*i, w).unwrap_or("").to_owned(),
                );
                let nonce = number(get(a, "inputs_or_nonce"));
                let top = used.get(&key).copied().unwrap_or(-1).max(nonce);
                used.insert(key, top);
            }
        }
    }
    let want: Vec<Value> = used
        .into_iter()
        .map(|((network, sender), nonce)| {
            Value::Array(vec![
                Value::Text(network),
                Value::Text(sender),
                Value::Int(nonce),
            ])
        })
        .collect();
    need(list(get(p, "sender_nonces")) == want.as_slice(), || {
        "sender_nonces: not each sender's highest nonce consumed by a live final record".to_owned()
    })
}

/// An authorization's terms: a user withdrawal's send or bump pays its terms and its cancel zero to
/// a house address; under plan 1zr's form a sweep's send or bump pays its network's house, a
/// top-up's its destination, and a house operation's cancel zero to its sender.
fn authorization_terms(
    c: &Value,
    ops: &Operations<'_>,
    wid: i128,
    withdrawal: &Value,
    authorization: &Value,
) -> Result<(), String> {
    let rail = text_str(get(withdrawal, "rail"));
    let destination = text_str(get(authorization, "destination"));
    let house = ops.house.contains_key(&wid);
    if house && text_str(get(authorization, "kind")) == "cancel" {
        need(
            number(get(authorization, "amount")) == 0
                && ops.sender(wid, withdrawal) == Some(destination),
            || "authorizations: a house operation's cancel must pay zero to its sender".to_owned(),
        )?;
    } else if house {
        let to = if text_str(get(withdrawal, "kind")) == "sweep" {
            ops.houses.get(network_of(rail)).copied()
        } else {
            Some(text_str(get(withdrawal, "address")))
        };
        need(
            get(authorization, "amount") == get(withdrawal, "amount") && to == Some(destination),
            || {
                "authorizations: a house operation's send or bump pays other than its house or its destination"
                    .to_owned()
            },
        )?;
    } else if text_str(get(authorization, "kind")) == "cancel" {
        need(
            number(get(authorization, "amount")) == 0
                && list(get(c, "house_addresses")).iter().any(|h| {
                    key_text(h, 0) == rail
                        && key_text(h, 1) == text_str(get(authorization, "destination"))
                        && text_str(pair(h).1) == asset_of(rail)
                }),
            || "authorizations: cancel must pay zero to a house address".to_owned(),
        )?;
    } else {
        need(
            get(authorization, "amount") == get(withdrawal, "amount")
                && get(authorization, "destination") == get(withdrawal, "to"),
            || "authorizations: send or bump terms differ from withdrawal".to_owned(),
        )?;
    }
    Ok(())
}

type Authorizations<'a> = BTreeMap<i128, BTreeMap<i128, &'a Value>>;

fn collect_authorizations<'a>(
    p: &'a Value,
    c: &Value,
    at: i128,
    eth_house: bool,
    ops: &Operations<'_>,
    tokens: &[&str],
) -> Result<(Authorizations<'a>, Vec<(i128, i128)>), String> {
    let mut auths: Authorizations<'a> = BTreeMap::new();
    let mut reservations: BTreeMap<(String, String, String), i128> = BTreeMap::new();
    let mut all_auths = Vec::new();
    for e in list(get(p, "authorizations")) {
        let (keys, authorization) = pair(e);
        let wid = number(&keys[0]);
        let attempt_no = number(&keys[1]);
        let withdrawal = ops
            .all
            .get(&wid)
            .ok_or("authorizations: unknown withdrawal")?;
        let ws = text_str(get(withdrawal, "state"));
        need(
            !live(authorization) || !["completed", "failed", "cancelled"].contains(&ws),
            || "authorizations: ended withdrawal has a live attempt".to_owned(),
        )?;
        let pos = number(get(get(authorization, "position"), "seq"));
        need(pos > wid && pos <= at, || {
            "authorizations: position outside withdrawal and snapshot".to_owned()
        })?;
        let fence = number(get(authorization, "fence"));
        need(
            *get(p, "highest_fence") != Value::Null && fence <= number(get(p, "highest_fence")),
            || "authorizations: fence exceeds highest fence".to_owned(),
        )?;
        let rail = text_str(get(withdrawal, "rail"));
        need(
            fbx_journal::canonical_address_with_tokens(
                rail,
                text_str(get(authorization, "destination")),
                tokens,
            ),
            || "mainnet address: invalid address".to_owned(),
        )?;
        let bitcoin = bitcoin_rail(rail);
        let resources = get(authorization, "inputs_or_nonce");
        need(
            if bitcoin {
                matches!(resources, Value::Array(_))
            } else {
                matches!(resources, Value::Int(_))
            },
            || "authorizations: inputs or nonce does not match network".to_owned(),
        )?;
        if !bitcoin {
            need(eth_house, || {
                "authorizations: Ethereum house address missing".to_owned()
            })?;
        }
        authorization_terms(c, ops, wid, withdrawal, authorization)?;
        auths
            .entry(wid)
            .or_default()
            .insert(attempt_no, authorization);
        all_auths.push((pos, fence));
        if live(authorization) && !["completed", "failed", "cancelled"].contains(&ws) {
            let rs: Vec<String> = if bitcoin {
                list(resources)
                    .iter()
                    .map(|x| format!("{}:{}", text_str(get(x, "txid")), number(get(x, "vout"))))
                    .collect()
            } else {
                vec![number(resources).to_string()]
            };
            let sender = if bitcoin {
                String::new()
            } else {
                ops.sender(wid, withdrawal).unwrap_or("").to_owned()
            };
            for resource in rs {
                let key = (network_of(rail).to_owned(), sender.clone(), resource);
                need(reservations.get(&key).is_none_or(|v| *v == wid), || {
                    "authorizations: live resource reserved by another withdrawal".to_owned()
                })?;
                reservations.insert(key, wid);
            }
        }
    }
    Ok((auths, all_auths))
}

fn authorization_history(
    p: &Value,
    withdrawals: &BTreeMap<i128, &Value>,
    auths: &Authorizations<'_>,
    mut all_auths: Vec<(i128, i128)>,
) -> Result<(), String> {
    for (wid, entries) in auths {
        need(
            entries
                .keys()
                .copied()
                .eq(1..=i128::try_from(entries.len()).unwrap_or(0)),
            || "authorizations: attempt numbers are not contiguous".to_owned(),
        )?;
        need(text_str(get(entries[&1], "kind")) == "send", || {
            "authorizations: first attempt is not send".to_owned()
        })?;
        let positions: Vec<i128> = entries
            .values()
            .map(|a| number(get(get(a, "position"), "seq")))
            .collect();
        need(positions.windows(2).all(|x| x[0] < x[1]), || {
            "authorizations: positions not rising".to_owned()
        })?;
        let fences: Vec<i128> = entries.values().map(|a| number(get(a, "fence"))).collect();
        need(fences.windows(2).all(|x| x[0] <= x[1]), || {
            "authorizations: fence fell".to_owned()
        })?;
        if bitcoin_rail(text_str(get(withdrawals[wid], "rail"))) {
            let mut earlier: Vec<BTreeSet<(String, i128)>> = Vec::new();
            for a in entries.values() {
                let points: BTreeSet<_> = list(get(a, "inputs_or_nonce"))
                    .iter()
                    .map(|x| (text_str(get(x, "txid")).to_owned(), number(get(x, "vout"))))
                    .collect();
                need(
                    earlier.iter().all(|other| !points.is_disjoint(other)),
                    || {
                        "authorizations: Bitcoin attempt does not conflict with earlier attempt"
                            .to_owned()
                    },
                )?;
                earlier.push(points);
            }
        }
        need(
            text_str(get(withdrawals[wid], "state")) != "cancelled",
            || "authorizations: cancelled withdrawal has an authorization".to_owned(),
        )?;
    }
    all_auths.sort_unstable();
    need(
        all_auths.is_empty() == (*get(p, "highest_fence") == Value::Null),
        || "highest fence: null exactly before the first fenced record".to_owned(),
    )?;
    need(
        all_auths
            .windows(2)
            .all(|x| x[0].0 < x[1].0 && x[0].1 <= x[1].1),
        || "authorizations: positions or fences not ordered globally".to_owned(),
    )?;
    Ok(())
}

fn prepared_consistent<R: Reads>(
    ops: &Operations<'_>,
    auths: &Authorizations<'_>,
    zr: bool,
    executions: &Executions<'_, R>,
) -> Result<(), String> {
    for (wid, w) in ops.withdrawals.iter().chain(&ops.house) {
        let entries = auths.get(wid);
        for e in list(get(w, "attempts")) {
            let (k, a) = pair(e);
            need(
                entries
                    .and_then(|x| x.get(&number(&k[0])))
                    .is_some_and(|x| get(a, "kind") == get(x, "kind")),
                || "prepared attempts: no matching authorization and kind".to_owned(),
            )?;
        }
        let ws = text_str(get(w, "state"));
        if ws == "requested" {
            need(list(get(w, "attempts")).is_empty(), || {
                "prepared attempts: requested has a prepared attempt".to_owned()
            })?;
        }
        if !["completed", "failed", "cancelled"].contains(&ws) {
            let bitcoin = bitcoin_rail(text_str(get(w, "rail")));
            let mut dead = BTreeSet::new();
            if !bitcoin {
                for r in list(get(w, "resolutions")) {
                    let a = entries
                        .and_then(|x| x.get(&number(get(r, "attempt"))))
                        .ok_or("resolutions: attempt has no authorization")?;
                    if text_str(get(r, "outcome")) == "not_paid"
                        && *get(r, "ended_at") == Value::Null
                    {
                        dead.insert(number(get(a, "inputs_or_nonce")));
                    }
                }
                for (n, _, body) in executions.of_op(*wid).iter().filter(|_| zr) {
                    if live(body) {
                        let a = entries
                            .and_then(|e| e.get(n))
                            .ok_or("executions: attempt has no authorization")?;
                        dead.insert(number(get(a, "inputs_or_nonce")));
                    }
                }
            }
            for a in entries.into_iter().flat_map(|x| x.values()) {
                need(
                    live(a) == (bitcoin || !dead.contains(&number(get(a, "inputs_or_nonce")))),
                    || "authorizations: live flag differs from live resolutions".to_owned(),
                )?;
            }
        }
    }
    Ok(())
}

/// The custody state's rules (the oracle's `custody_consistent`).
fn custody_consistent<R: Reads>(state: &Value, reads: &R) -> Result<(), String> {
    let executions = Executions::of(state, reads);
    pilot_presence_consistent(state)?;
    if matches!(state, Value::Map(map) if map.contains_key("pilot")) {
        pilot_consistent(state, &executions)?;
    }
    for house in list(get(get(state, "custody"), "house_addresses")) {
        let fields = list(house);
        need(
            asset_of(text_str(&fields[0])) == text_str(&fields[2]),
            || "house addresses: asset differs from rail".to_owned(),
        )?;
    }
    rails_consistent(state)?;
    accounts_consistent(state)?;
    positions_consistent(state)?;
    let c = get(state, "custody");
    let withdrawals = list(get(c, "withdrawals"));
    let mut holds: BTreeMap<(String, String), BigInt> = BTreeMap::new();
    let sends = authorized_sends(state);
    for w in withdrawals {
        withdrawal_consistent(w, &mut holds, state, &executions, &sends)?;
    }
    if pilot_rules(state) {
        for h in list(get(get(state, "pilot"), "house_operations")) {
            let (keys, w) = pair(h);
            let id = number(keys.first().unwrap_or(&Value::Null));
            operation_consistent(id, w, state, &executions, &sends)?;
        }
    }
    let given_held: BTreeMap<(String, String), BigInt> = list(get(c, "held"))
        .iter()
        .map(|h| {
            (
                (key_text(h, 0).to_owned(), key_text(h, 1).to_owned()),
                big(number(pair(h).1)),
            )
        })
        .collect();
    need(given_held == holds, || {
        "held is not the open withdrawals' amount plus fee per account and asset".to_owned()
    })?;
    for d in list(get(c, "dispositions")) {
        disposition_consistent(d, state)?;
    }
    conserved(state, &executions)
}

/// One operation's lists indexed once for the checks that look into them: its prepared attempts by
/// number (the first entry of a number, as a search from the front finds it; a mainnet operation's
/// only), its completions by attempt and occurrence in list order, the attempts with a live
/// paid-twice record, and per attempt its live completions and live resolutions. Every entry read
/// and every lookup is reported to `reads`.
struct OperationLists<'a, R> {
    attempts: BTreeMap<i128, &'a Value>,
    completions: BTreeMap<(i128, &'a Value), Vec<&'a Value>>,
    paid_twice: BTreeSet<i128>,
    live_completions: BTreeMap<i128, usize>,
    live_completions_at: BTreeMap<(i128, &'a Value), usize>,
    live_resolutions: BTreeMap<i128, usize>,
    reads: &'a R,
}

impl<'a, R: Reads> OperationLists<'a, R> {
    fn of(w: &'a Value, mainnet: bool, reads: &'a R) -> Self {
        let mut lists = Self {
            attempts: BTreeMap::new(),
            completions: BTreeMap::new(),
            paid_twice: BTreeSet::new(),
            live_completions: BTreeMap::new(),
            live_completions_at: BTreeMap::new(),
            live_resolutions: BTreeMap::new(),
            reads,
        };
        if mainnet {
            for a in list(get(w, "attempts")) {
                reads.read(1);
                lists
                    .attempts
                    .entry(number(&pair(a).0[0]))
                    .or_insert(pair(a).1);
            }
        }
        for e in list(get(w, "completions")) {
            reads.read(1);
            let key = (number(get(e, "attempt")), get(e, "occurrence"));
            lists.completions.entry(key).or_default().push(e);
            if live(e) {
                let n = lists.live_completions.entry(key.0).or_insert(0);
                *n = n.saturating_add(1);
                let n = lists.live_completions_at.entry(key).or_insert(0);
                *n = n.saturating_add(1);
            }
        }
        for e in list(get(w, "paid_twice")) {
            reads.read(1);
            if live(e) {
                lists.paid_twice.insert(number(get(e, "attempt")));
            }
        }
        for r in list(get(w, "resolutions")) {
            reads.read(1);
            if *get(r, "ended_at") == Value::Null {
                let n = lists
                    .live_resolutions
                    .entry(number(get(r, "attempt")))
                    .or_insert(0);
                *n = n.saturating_add(1);
            }
        }
        lists
    }

    /// The prepared attempt numbered `n`, as a search of a mainnet operation's attempts finds it.
    fn attempt(&self, n: i128) -> Option<&'a Value> {
        self.reads.read(1);
        self.attempts.get(&n).copied()
    }

    /// The completions of attempt `n` at `occurrence`, in list order.
    fn completions_at(&self, n: i128, occurrence: &Value) -> Vec<&'a Value> {
        self.reads.read(1);
        self.completions
            .get(&(n, occurrence))
            .cloned()
            .unwrap_or_default()
    }

    /// Whether attempt `n` has a live paid-twice record.
    fn live_paid_twice(&self, n: i128) -> bool {
        self.reads.read(1);
        self.paid_twice.contains(&n)
    }

    /// Whether attempt `n` has a live completion at an occurrence other than `occurrence`.
    fn another_live_completion(&self, n: i128, occurrence: &Value) -> bool {
        self.reads.read(1);
        let all = self.live_completions.get(&n).copied().unwrap_or(0);
        let here = self
            .live_completions_at
            .get(&(n, occurrence))
            .copied()
            .unwrap_or(0);
        all > here
    }

    /// How many live resolutions attempt `n` has.
    fn live_resolutions(&self, n: i128) -> usize {
        self.reads.read(1);
        self.live_resolutions.get(&n).copied().unwrap_or(0)
    }
}

/// A withdrawal's attempts and the broadcasts and settlements naming them.
fn attempts_consistent<R: Reads>(
    id: i128,
    w: &Value,
    state: &str,
    mainnet: bool,
    at: i128,
    zr: bool,
    lists: &OperationLists<'_, R>,
) -> Result<(), String> {
    let attempts = list(get(w, "attempts"));
    let count = attempts.len();
    let attempt_at = |e: &Value| {
        if mainnet {
            return lists.attempt(number(get(e, "attempt")));
        }
        usize::try_from(number(get(e, "attempt")))
            .ok()
            .and_then(|a| a.checked_sub(1))
            .and_then(|a| attempts.get(a))
    };
    if ["requested", "cancelled"].contains(&state) {
        need(count == 0, || {
            format!("withdrawal {id} is {state} with attempts")
        })?;
    }
    for b in list(get(w, "broadcasts")) {
        need(attempt_at(b).is_some(), || {
            format!(
                "withdrawal {id}: a broadcast names attempt {} it does not have",
                repr(get(b, "attempt"))
            )
        })?;
    }
    if mainnet {
        mainnet_attempts_consistent(id, w, at, zr, lists)?;
    }
    let settlements: Vec<&Value> = list(get(w, "completions"))
        .iter()
        .chain(list(get(w, "paid_twice")))
        .collect();
    for e in &settlements {
        let a = attempt_at(e).ok_or_else(|| {
            format!(
                "withdrawal {id}: a settlement names attempt {} it does not have",
                repr(get(e, "attempt"))
            )
        })?;
        if zr && *get(e, "gas") != Value::Null {
            let fee = number(get(e, "network_fee"));
            need(
                get(a, "txid") == get(e, "txid")
                    && gas_fee(get(e, "gas")) == Some(fee)
                    && fee <= number(get(a, "network_fee")),
                || {
                    format!(
                        "withdrawal {id}: a settlement's txid is not its attempt's, or its network fee not its gas product within the attempt's bound"
                    )
                },
            )?;
        } else {
            need(
                get(a, "txid") == get(e, "txid") && get(a, "network_fee") == get(e, "network_fee"),
                || {
                    format!(
                        "withdrawal {id}: a settlement's txid or network fee is not its attempt's"
                    )
                },
            )?;
        }
    }
    if let Some(first) = attempts.first().filter(|_| !mainnet) {
        need(text_str(get(first, "kind")) == "send", || {
            format!("withdrawal {id}: its first attempt is not a send")
        })?;
    }
    if state == "sending" {
        need(
            attempts.last().is_some_and(|a| {
                *get(if mainnet { pair(a).1 } else { a }, "sent") == Value::Bool(false)
            }),
            || format!("withdrawal {id}: sending, but its newest attempt is sent"),
        )?;
    }
    for e in &settlements {
        let kind = attempt_at(e).map_or("", |a| text_str(get(a, "kind")));
        need(["send", "bump"].contains(&kind), || {
            format!("withdrawal {id}: a cancel attempt is settled")
        })?;
    }
    Ok(())
}

/// A resolution's fee: under plan 1zr's form its gas product within its attempt's bound, else
/// (spec 1m) its prepared attempt's fee.
fn resolution_fee_consistent(
    id: i128,
    r: &Value,
    prepared: Option<&Value>,
    zr: bool,
) -> Result<(), String> {
    if zr && *get(r, "gas") != Value::Null {
        let fee = number(get(r, "network_fee"));
        need(
            gas_fee(get(r, "gas")) == Some(fee)
                && prepared.is_some_and(|a| fee <= number(get(a, "network_fee"))),
            || {
                format!(
                    "withdrawal {id}: a resolution's network fee is not its gas product within its attempt's bound"
                )
            },
        )
    } else {
        need(
            prepared.is_some_and(|a| get(r, "network_fee") == get(a, "network_fee")),
            || format!("withdrawal {id}: resolution fee differs from prepared attempt"),
        )
    }
}

fn mainnet_attempts_consistent<R: Reads>(
    id: i128,
    w: &Value,
    at: i128,
    zr: bool,
    lists: &OperationLists<'_, R>,
) -> Result<(), String> {
    let attempts = list(get(w, "attempts"));
    let attempt_at = |e: &Value| lists.attempt(number(get(e, "attempt")));
    let mut newest = BTreeMap::new();
    for b in list(get(w, "broadcasts")) {
        let n = number(get(b, "attempt"));
        need(newest.get(&n) != Some(&get(b, "result")), || {
            format!("withdrawal {id}: broadcast result did not change")
        })?;
        newest.insert(n, get(b, "result"));
    }
    need(
        list(get(w, "newest_broadcast"))
            .iter()
            .map(|e| (number(&pair(e).0[0]), pair(e).1))
            .eq(newest.iter().map(|(n, v)| (*n, *v))),
        || format!("withdrawal {id}: newest broadcast does not match broadcast history"),
    )?;
    for r in list(get(w, "resolutions")) {
        let n = number(get(r, "attempt"));
        let a = attempt_at(r);
        let rail_ok = if zr {
            fbx_journal::is_ethereum_network(network_of(text_str(get(w, "rail"))))
        } else {
            text_str(get(w, "rail")) == "USDT/ethereum"
        };
        let ambiguous = text_str(get(r, "before")) == "ambiguous";
        if ambiguous && text_str(get(r, "outcome")) == "not_paid" {
            need(number(get(r, "network_fee")) == 0, || {
                format!(
                    "withdrawal {id}: a not_paid resolution of an ambiguous failure books a fee"
                )
            })?;
        } else {
            need(
                (rail_ok || ambiguous)
                    && a.is_some_and(|a| ["send", "bump"].contains(&text_str(get(a, "kind")))),
                || format!("withdrawal {id}: resolution requires a prepared Ethereum send or bump"),
            )?;
            resolution_fee_consistent(id, r, a, zr)?;
        }
        let start = number(get(get(r, "started_at"), "seq"));
        let end = get(r, "ended_at");
        need(
            id < start
                && start <= at
                && (*end == Value::Null
                    || (start < number(get(end, "seq")) && number(get(end, "seq")) <= at)),
            || format!("withdrawal {id}: resolution positions outside snapshot or out of order"),
        )?;
        need(
            *end == Value::Null || *get(r, "untouched") == Value::Bool(false),
            || format!("withdrawal {id}: ended resolution cannot be untouched"),
        )?;
        let matches = lists.completions_at(n, get(r, "occurrence"));
        if text_str(get(r, "outcome")) == "paid" {
            need(
                matches.len() == 1
                    && get(matches[0], "block") == get(r, "block")
                    && live(matches[0]) == (*end == Value::Null),
                || format!("withdrawal {id}: paid resolution must match its completion"),
            )?;
        } else {
            need(matches.is_empty(), || {
                format!("withdrawal {id}: not-paid resolution overlaps a completion")
            })?;
        }
        if *end == Value::Null {
            need(!lists.live_paid_twice(n), || {
                format!("withdrawal {id}: live resolution overlaps a live paid-twice record")
            })?;
            need(
                !lists.another_live_completion(n, get(r, "occurrence")),
                || format!("withdrawal {id}: live resolution overlaps another live completion"),
            )?;
        }
    }
    for a in attempts {
        let n = number(&pair(a).0[0]);
        need(lists.live_resolutions(n) <= 1, || {
            format!("withdrawal {id}: multiple live resolutions for an attempt")
        })?;
    }
    Ok(())
}

/// Each attempt's completion and paid-twice occurrences are 1 to n; a mainnet attempt's count its
/// not-paid resolutions too, and under plan 1zr's form its failed executions.
fn settled_consistent(
    id: i128,
    w: &Value,
    mainnet: bool,
    executions: &[Entry<'_>],
) -> Result<(), String> {
    let mut per_attempt: BTreeMap<i128, Vec<i128>> = BTreeMap::new();
    for e in list(get(w, "completions"))
        .iter()
        .chain(list(get(w, "paid_twice")))
    {
        per_attempt
            .entry(number(get(e, "attempt")))
            .or_default()
            .push(number(get(e, "occurrence")));
    }
    if mainnet {
        for e in list(get(w, "resolutions"))
            .iter()
            .filter(|e| text_str(get(e, "outcome")) == "not_paid")
        {
            per_attempt
                .entry(number(get(e, "attempt")))
                .or_default()
                .push(number(get(e, "occurrence")));
        }
        for (n, occ, _) in executions {
            per_attempt.entry(*n).or_default().push(*occ);
        }
    }
    for (a, mut occ) in per_attempt {
        occ.sort_unstable();
        let len = occ.len();
        need(
            occ.iter().copied().eq(1..=i128::try_from(len).unwrap_or(0)),
            || {
                if mainnet {
                    format!(
                        "withdrawal {id}: attempt {a} settlement and resolution occurrences not contiguous"
                    )
                } else {
                    format!("withdrawal {id}: attempt {a}'s occurrences are not 1 to {len}")
                }
            },
        )?;
    }
    Ok(())
}

/// Which completions, paid-twice records and failures are live, by the state.
fn liveness_consistent(id: i128, w: &Value, state: &str) -> Result<(), String> {
    let failures = list(get(w, "failures"));
    need(
        failures
            .iter()
            .map(|e| number(get(e, "occurrence")))
            .eq(1..=i128::try_from(failures.len()).unwrap_or(0)),
        || format!("withdrawal {id}: failure occurrences are not 1 to n"),
    )?;
    let live_c: Vec<&Value> = list(get(w, "completions"))
        .iter()
        .filter(|e| *get(e, "live") == Value::Bool(true))
        .collect();
    need(live_c.len() == usize::from(state == "completed"), || {
        format!(
            "withdrawal {id}: {} live completions in {state}",
            live_c.len()
        )
    })?;
    let live_p: Vec<i128> = list(get(w, "paid_twice"))
        .iter()
        .filter(|e| *get(e, "live") == Value::Bool(true))
        .map(|e| number(get(e, "attempt")))
        .collect();
    need(
        live_p.len() == live_p.iter().collect::<BTreeSet<_>>().len()
            && live_p.iter().all(|a| {
                live_c
                    .first()
                    .is_none_or(|c| *a != number(get(c, "attempt")))
            }),
        || {
            format!(
                "withdrawal {id}: a live paid-twice record on the completed attempt, or two on one attempt"
            )
        },
    )?;
    need(live_p.is_empty() || state == "completed", || {
        format!("withdrawal {id}: a live paid-twice record outside completed")
    })?;
    need(number(get(w, "fee")) == 0, || {
        format!("withdrawal {id}: a fee other than 0 (format 2)")
    })?;
    let live_f = failures
        .iter()
        .filter(|e| *get(e, "live") == Value::Bool(true))
        .count();
    need(
        live_f == usize::from(state == "failed" || state == "ambiguous"),
        || format!("withdrawal {id}: {live_f} live failures in {state}"),
    )?;
    Ok(())
}

/// Plan 1zs slice 15 part 3 (3.2): an Ethereum failure's spenders carry one gas per txid, each
/// non-null one of our prepared attempts within its bound, and the failure's fee is the sum of
/// the distinct spenders' gas.
fn spender_gas_consistent(
    id: i128,
    failure: &Value,
    ours: &BTreeMap<&str, i128>,
) -> Result<(), String> {
    let mut gases: BTreeMap<&str, &Value> = BTreeMap::new();
    for entry in list(get(failure, "proof")) {
        for spender in list(get(entry, "spenders")) {
            let txid = text_str(get(spender, "txid"));
            let gas_map = get(spender, "gas");
            need(*gases.entry(txid).or_insert(gas_map) == gas_map, || {
                format!("withdrawal {id}: a spender's gas differs between its proof entries")
            })?;
            need(
                *gas_map == Value::Null
                    || ours
                        .get(txid)
                        .is_some_and(|bound| gas_fee(gas_map).is_some_and(|fee| fee <= *bound)),
                || {
                    format!(
                        "withdrawal {id}: a spender's gas names none of our prepared attempts, or exceeds its bound"
                    )
                },
            )?;
        }
    }
    let distinct = gases
        .values()
        .filter(|known| ***known != Value::Null)
        .map(|known| gas_fee(known).map_or_else(|| BigInt::from(u128::MAX), big))
        .sum::<BigInt>();
    need(big(number(get(failure, "network_fee"))) == distinct, || {
        format!("withdrawal {id}: a failure's network fee is not its spenders' distinct gas")
    })?;
    Ok(())
}

/// Each failure's proof names the send and bump attempts of its time and its fee is theirs.
fn failures_consistent<R: Reads>(
    id: i128,
    w: &Value,
    state: &Value,
    mainnet: bool,
    authorized: &[i128],
    reads: &R,
) -> Result<(), String> {
    let attempts = list(get(w, "attempts"));
    let failures = list(get(w, "failures"));
    let sends: Vec<i128> = attempts
        .iter()
        .map(|a| {
            if mainnet {
                (pair(a).1, number(&pair(a).0[0]))
            } else {
                (a, 0)
            }
        })
        .zip(1_i128..)
        .map(|((a, n), i)| (a, if mainnet { n } else { i }))
        .filter(|(a, _)| ["send", "bump"].contains(&text_str(get(a, "kind"))))
        .map(|(_, n)| n)
        .collect();
    let sends: Vec<i128> = if mainnet { authorized.to_vec() } else { sends };
    reads.read(sends.len());
    let authorized_sends: BTreeSet<i128> = sends.iter().copied().collect();
    let ours: BTreeMap<&str, i128> = attempts
        .iter()
        .map(|a| if mainnet { pair(a).1 } else { a })
        .map(|a| (text_str(get(a, "txid")), number(get(a, "network_fee"))))
        .collect();
    let lengths: Vec<usize> = failures
        .iter()
        .map(|e| list(get(e, "proof")).len())
        .collect();
    need(mainnet || lengths.windows(2).all(|w| w[0] <= w[1]), || {
        format!(
            "withdrawal {id}: a later failure's proof names fewer attempts than an earlier one's"
        )
    })?;
    for e in failures {
        let proof = list(get(e, "proof"));
        let named: Vec<i128> = proof.iter().map(|p| number(get(p, "attempt"))).collect();
        if mainnet {
            need(
                named.iter().all(|n| {
                    reads.read(1);
                    authorized_sends.contains(n)
                }),
                || format!("withdrawal {id}: a failure's proof names an unauthorized send or bump"),
            )?;
        } else if *get(e, "live") == Value::Bool(true) {
            need(named == sends, || {
                format!(
                    "withdrawal {id}: the live failure's proof does not name every send and bump"
                )
            })?;
        } else {
            need(sends.starts_with(&named), || {
                format!(
                    "withdrawal {id}: a reversed failure's proof is not the send and bump attempts of its time"
                )
            })?;
        }
        let spent: BTreeSet<&str> = proof
            .iter()
            .flat_map(|p| {
                list(get(p, "spenders"))
                    .iter()
                    .map(|s| text_str(get(s, "txid")))
            })
            .collect();
        if pilot_rules(state)
            && fbx_journal::is_ethereum_network(network_of(text_str(get(w, "rail"))))
        {
            spender_gas_consistent(id, e, &ours)?;
            continue;
        }
        let fee = sum(spent.iter().filter_map(|x| ours.get(x).copied()));
        need(
            if mainnet {
                big(number(get(e, "network_fee"))) <= fee
            } else {
                big(number(get(e, "network_fee"))) == fee
            },
            || {
                if mainnet {
                    format!(
                        "withdrawal {id}: a failure's network fee exceeds its spenders' prepared fees"
                    )
                } else {
                    format!(
                        "withdrawal {id}: a failure's network fee is not its spenders' prepared fees"
                    )
                }
            },
        )?;
    }
    Ok(())
}

fn withdrawal_consistent<R: Reads>(
    entry: &Value,
    holds: &mut BTreeMap<(String, String), BigInt>,
    snapshot: &Value,
    executions: &Executions<'_, R>,
    sends: &BTreeMap<i128, Vec<i128>>,
) -> Result<(), String> {
    let (keys, w) = pair(entry);
    let id = number(keys.first().unwrap_or(&Value::Null));
    let state = text_str(get(w, "state"));
    if ["requested", "sending", "in_flight", "ambiguous"].contains(&state) {
        let key = (
            text_str(get(w, "account")).to_owned(),
            asset_of(text_str(get(w, "rail"))).to_owned(),
        );
        let held = holds.remove(&key).unwrap_or_default();
        let more = sum([number(get(w, "amount")), number(get(w, "fee"))]);
        holds.insert(key, [held, more].into_iter().sum());
    }
    operation_consistent(id, w, snapshot, executions, sends)
}

/// A withdrawal's or, under plan 1zr's form, a house operation's attempts, settlements,
/// liveness and failures; a house operation holds nothing and has no fee.
fn operation_consistent<R: Reads>(
    id: i128,
    w: &Value,
    snapshot: &Value,
    executions: &Executions<'_, R>,
    sends: &BTreeMap<i128, Vec<i128>>,
) -> Result<(), String> {
    let state = text_str(get(w, "state"));
    let mainnet = matches!(snapshot, Value::Map(m) if m.contains_key("pilot"));
    let zr = pilot_rules(snapshot);
    let lists = OperationLists::of(w, mainnet, executions.reads);
    attempts_consistent(
        id,
        w,
        state,
        mainnet,
        number(get(get(snapshot, "position"), "seq")),
        zr,
        &lists,
    )?;
    settled_consistent(id, w, mainnet, executions.of_op(id))?;
    liveness_consistent(id, w, state)?;
    failures_consistent(
        id,
        w,
        snapshot,
        mainnet,
        sends.get(&id).map_or(&[][..], Vec::as_slice),
        executions.reads,
    )
}

fn disposition_consistent(entry: &Value, state: &Value) -> Result<(), String> {
    let (k, d) = pair(entry);
    let ident = identity_of(k.first().unwrap_or(&Value::Null))?;
    let kind = text_str(get(d, "kind"));
    if matches!(state, Value::Map(map) if map.contains_key("pilot")) {
        mainnet_disposition_consistent(d, state, &ident, kind)?;
    }
    let claimed = ident["amount"].as_str().unwrap_or("");
    let within = claimed.len() < 39 && claimed.parse::<i128>().is_ok_and(|n| n <= AMOUNT);
    need(["foreign", "quarantined"].contains(&kind) || within, || {
        "a disposition of our asset, live or not, is at most 2^126; only a foreign or quarantined one may claim up to 2^256 - 1".to_owned()
    })?;
    let account = get(d, "account");
    let asset = get(d, "asset");
    match kind {
        "credited" => need(
            matches!(account, Value::Text(a) if ledger_of(a).is_none())
                && matches!(asset, Value::Text(s) if USER_ASSETS.contains(&s.as_str())),
            || "a credited disposition names its user and a user asset".to_owned(),
        )?,
        "suspense" => need(
            *asset != Value::Null && *account == Value::Text(ledger_id("02", text_str(asset))),
            || "a suspense disposition names its asset's suspense".to_owned(),
        )?,
        "house" => need(
            *asset != Value::Null && *account == Value::Text(ledger_id("01", text_str(asset))),
            || "a house disposition names its asset's house".to_owned(),
        )?,
        "quarantined" => need(*account == Value::Null && *asset != Value::Null, || {
            "a quarantined disposition names its asset and no account".to_owned()
        })?,
        _ => need(*account == Value::Null && *asset == Value::Null, || {
            "a foreign disposition names no account or asset".to_owned()
        })?,
    }
    need(
        *get(d, "credited_to") == Value::Null || kind == "suspense",
        || "credited_to is set only for a suspense entry".to_owned(),
    )
}

fn mainnet_disposition_consistent(
    d: &Value,
    state: &Value,
    ident: &serde_json::Map<String, serde_json::Value>,
    kind: &str,
) -> Result<(), String> {
    let rail = text_str(get(d, "rail"));
    need(
        list(get(state, "rails"))
            .iter()
            .any(|r| text_str(get(r, "rail")) == rail)
            && ident["network"].as_str() == Some(network_of(rail)),
        || "disposition: rail does not match identity network".to_owned(),
    )?;
    let origin = get(d, "origin");
    let verdict = get(d, "inventory_origin");
    let inventory = *verdict == Value::Bool(true);
    need(
        (*origin == Value::Null) == (*verdict == Value::Null),
        || "disposition: origin verdict must accompany origin".to_owned(),
    )?;
    if *origin != Value::Null {
        need(["credited", "suspense"].contains(&kind), || {
            "disposition: origin only for credit or suspense".to_owned()
        })?;
        need(
            bitcoin_rail(rail) || (list(origin).len() == 1 && list(origin)[0] != Value::Null),
            || "disposition: Ethereum origin must be one address".to_owned(),
        )?;
        need(!list(origin).contains(&Value::Null) || !inventory, || {
            "disposition: null origin cannot be inventory".to_owned()
        })?;
    }
    if ["credited", "suspense"].contains(&kind) {
        need(*origin != Value::Null, || {
            "disposition: credit or suspense missing origin".to_owned()
        })?;
    }
    let reason = get(d, "reason");
    if kind == "credited" {
        need(*reason == Value::Null && inventory, || {
            "disposition: credited requires inventory origin and no reason".to_owned()
        })?;
    } else if kind == "suspense" {
        let r = text_str(reason);
        need(
            [
                "below_minimum",
                "over_limit",
                "unknown_origin",
                "rail_stopped",
                "unassigned_address",
                "wrong_asset",
            ]
            .contains(&r),
            || "disposition: suspense reason".to_owned(),
        )?;
        if ["over_limit", "rail_stopped"].contains(&r) {
            need(inventory, || {
                "disposition: over-limit or rail-stopped requires inventory origin".to_owned()
            })?;
        }
        if r == "unknown_origin" {
            need(!inventory, || {
                "disposition: unknown origin cannot be inventory".to_owned()
            })?;
        }
        need(
            *get(d, "credited_to") == Value::Null
                || (["over_limit", "rail_stopped"].contains(&r) && inventory),
            || "disposition: suspense origin is not creditable".to_owned(),
        )?;
    } else if kind == "quarantined" {
        need(
            ["over_ceiling", "over_flow"].contains(&text_str(reason)),
            || "disposition: quarantine reason".to_owned(),
        )?;
    } else {
        need(*reason == Value::Null, || {
            "disposition: reason only for suspense or quarantine".to_owned()
        })?;
    }
    Ok(())
}

fn total(entries: &Value, asset: &str) -> i128 {
    list(entries)
        .iter()
        .find(|e| key_text(e, 0) == asset)
        .map_or(0, |e| number(pair(e).1))
}

fn big(n: i128) -> BigInt {
    BigInt::from(n)
}

fn negated(n: BigInt) -> BigInt {
    let (sign, magnitude) = n.into_parts();
    let flipped = match sign {
        Sign::Minus => Sign::Plus,
        Sign::Plus => Sign::Minus,
        Sign::NoSign => Sign::NoSign,
    };
    BigInt::from_biguint(flipped, magnitude)
}

/// A sum as the oracle's Python makes it, with no bound, so a hostile state reaches the check
/// that names its breach.
fn sum(values: impl IntoIterator<Item = i128>) -> BigInt {
    values.into_iter().map(BigInt::from).sum()
}

fn live(v: &Value) -> bool {
    *get(v, "live") == Value::Bool(true)
}

/// U of section 4's equation: the engine's available and reserved, plus the holds, less debt.
fn users(state: &Value, a: &str) -> BigInt {
    let c = get(state, "custody");
    let eng = get(get(state, "book"), "engine");
    let keys = match a {
        "BTC" => ["btc_available", "btc_reserved"],
        "USDT" => ["usdt_available", "usdt_reserved"],
        _ => return BigInt::default(),
    };
    let engine = sum(list(get(eng, "accounts")).iter().flat_map(|acc| {
        let f = get(pair(acc).1, "funds");
        keys.map(|k| number(get(f, k)))
    }));
    let of_asset = |key: &str| {
        sum(list(get(c, key))
            .iter()
            .filter(|e| key_text(e, 1) == a)
            .map(|e| number(pair(e).1)))
    };
    [engine, of_asset("held"), negated(of_asset("debt"))]
        .into_iter()
        .sum()
}

/// I: the live credited, suspense and house dispositions of the asset.
fn inflow(c: &Value, a: &str) -> Result<BigInt, String> {
    let mut amounts: Vec<BigInt> = Vec::new();
    for d in list(get(c, "dispositions")) {
        let (k, v) = pair(d);
        let kind = text_str(get(v, "kind"));
        if live(v) && !["foreign", "quarantined"].contains(&kind) && text_str(get(v, "asset")) == a
        {
            let ident = identity_of(k.first().unwrap_or(&Value::Null))?;
            let amount: BigInt = ident["amount"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| "identity: amount is not a decimal string".to_owned())?;
            amounts.push(amount);
        }
    }
    Ok(amounts.into_iter().sum())
}

/// O: the live completions' and paid-twice records' amounts, and every live outcome's network
/// fee in the rail's fee coin. Under plan 1zr's form a house operation adds its outcomes' fees and
/// never its amount, and every live failed execution adds its fee.
fn outflow<R: Reads>(state: &Value, a: &str, executions: &Executions<'_, R>) -> BigInt {
    let ops = Operations::of(state);
    let mut total: Vec<i128> = Vec::new();
    for (id, w) in ops.withdrawals.iter().chain(&ops.house) {
        let r = text_str(get(w, "rail"));
        let principal = !ops.house.contains_key(id);
        for e in list(get(w, "completions"))
            .iter()
            .chain(list(get(w, "paid_twice")))
        {
            if live(e) && asset_of(r) == a && principal {
                total.push(number(get(w, "amount")));
            }
            if live(e) && fee_coin(r) == a {
                total.push(number(get(e, "network_fee")));
            }
        }
        for e in list(get(w, "failures")) {
            if live(e) && fee_coin(r) == a && text_str(get(w, "state")) != "ambiguous" {
                total.push(number(get(e, "network_fee")));
            }
        }
        if fee_coin(r) == a && matches!(w, Value::Map(map) if map.contains_key("resolutions")) {
            for e in list(get(w, "resolutions")) {
                if text_str(get(e, "outcome")) == "not_paid" && *get(e, "ended_at") == Value::Null {
                    total.push(number(get(e, "network_fee")));
                }
            }
        }
    }
    for (id, &(_, _, body)) in executions.all() {
        let rail = ops.all.get(&id).map_or("", |w| text_str(get(w, "rail")));
        if live(body) && fee_coin(rail) == a {
            total.push(number(get(body, "network_fee")));
        }
    }
    sum(total)
}

/// Section 4's equation and the gross flow, per asset, on this state.
fn conserved<R: Reads>(state: &Value, executions: &Executions<'_, R>) -> Result<(), String> {
    let c = get(state, "custody");
    let eng = get(get(state, "book"), "engine");
    for a in ASSET_IDS {
        let ledgers = sum(list(get(c, "ledgers"))
            .iter()
            .filter(|l| ledger_of(key_text(l, 0)).is_some_and(|(_, s)| s == *a))
            .map(|l| signed_value(pair(l).1)));
        let engine_fees = if *a == "USDT" {
            number(get(eng, "fee_account"))
        } else {
            0
        };
        let fees = sum([total(get(c, "fees"), a), engine_fees]);
        let base = big(total(get(c, "baseline"), a));
        let adjusted = big(list(get(c, "adjusted"))
            .iter()
            .find(|e| key_text(e, 0) == *a)
            .map_or(0, |e| signed_value(pair(e).1)));
        let (inflow, outflow) = (inflow(c, a)?, outflow(state, a, executions));
        let left: BigInt = [users(state, a), ledgers, fees].into_iter().sum();
        let right: BigInt = [
            base.clone(),
            inflow.clone(),
            negated(outflow.clone()),
            adjusted.clone(),
        ]
        .into_iter()
        .sum();
        need(left == right, || {
            format!("{a}: U + S + H + F = {left} is not B + I - O + J = {right}")
        })?;
        let covered: BigInt = [
            base,
            inflow,
            outflow,
            BigInt::from(adjusted.magnitude().clone()),
        ]
        .into_iter()
        .sum();
        let flow = big(total(get(c, "flow"), a));
        need(flow >= covered, || {
            format!(
                "{a}: flow {flow} is below B + I + O + |J| = {covered}, which it counts at least"
            )
        })?;
    }
    Ok(())
}

/// The limits' rules (the oracle's `limits_consistent`).
fn limits_consistent(state: &Value) -> Result<(), String> {
    for e in list(get(state, "limits")) {
        let [a, ceiling, day, exchange_day, net] = list(e) else {
            continue;
        };
        let asset_id = text_str(a);
        let ceiling = number(ceiling);
        let floor = list(get(state, "rails"))
            .iter()
            .filter(|r| asset_of(text_str(get(r, "rail"))) == asset_id)
            .map(|r| number(get(r, "minimum")))
            .max()
            .unwrap_or(0);
        need(1 <= ceiling, || {
            format!("limits: {asset_id}'s ceiling {ceiling} is below 1")
        })?;
        need(ceiling <= hard_maximum(asset_id), || {
            format!("limits: {asset_id}'s ceiling {ceiling} is above its hard maximum")
        })?;
        need(ceiling >= floor, || {
            format!("limits: {asset_id}'s ceiling {ceiling} is below its rails' minimum {floor}")
        })?;
        if USER_ASSETS.contains(&asset_id) {
            need(*day != Value::Null && number(day) <= ceiling, || {
                format!(
                    "limits: {asset_id}'s day {} is not at most its ceiling",
                    repr(day)
                )
            })?;
            for (name, cap) in [("exchange_day", exchange_day), ("net", net)] {
                need(
                    *cap == Value::Null || number(cap) <= hard_maximum(asset_id),
                    || {
                        format!(
                            "limits: {asset_id}'s {name} {} is above its hard maximum",
                            repr(cap)
                        )
                    },
                )?;
            }
            if matches!(state, Value::Map(map) if map.contains_key("pilot")) {
                let deposit_day = list(get(get(state, "pilot"), "deposit_day"))
                    .iter()
                    .find(|e| key_text(e, 0) == asset_id)
                    .map(|e| pair(e).1);
                let caps = if asset_id == "BTC" {
                    [2_700_000, 2_700_000, 450_000]
                } else {
                    [1_000_000_000, 1_000_000_000, 250_000_000]
                };
                let top = if asset_id == "BTC" {
                    270_000
                } else {
                    100_000_000
                };
                need(
                    [day, exchange_day, net]
                        .iter()
                        .zip(caps)
                        .all(|(v, cap)| **v != Value::Null && number(v) <= cap)
                        && deposit_day.is_none_or(|d| number(d) <= top),
                    || format!("limits: {asset_id} pilot caps"),
                )?;
            }
        } else {
            need(*day == Value::Null, || {
                format!("limits: {asset_id} is a gas asset with a day")
            })?;
            need(*exchange_day == Value::Null && *net == Value::Null, || {
                format!("limits: {asset_id} is a gas asset with an exchange_day or a net")
            })?;
        }
    }
    exchange_daily_consistent(state)
}

fn exchange_daily_consistent(state: &Value) -> Result<(), String> {
    let c = get(state, "custody");
    let daily = list(get(c, "daily"));
    let kept: BTreeMap<&str, &Value> = list(get(c, "exchange_daily"))
        .iter()
        .map(|e| (key_text(e, 0), pair(e).1))
        .collect();
    let with_daily: BTreeSet<&str> = daily.iter().map(|d| key_text(d, 1)).collect();
    need(
        kept.keys().copied().collect::<BTreeSet<_>>() == with_daily,
        || {
            format!(
                "exchange_daily: {} is not exactly the assets with a daily entry",
                names(&kept.keys().copied().collect::<Vec<_>>())
            )
        },
    )?;
    for (asset_id, entry) in kept {
        let days: Vec<&Value> = daily
            .iter()
            .filter(|d| key_text(d, 1) == asset_id)
            .map(|d| pair(d).1)
            .collect();
        let latest = days
            .iter()
            .map(|d| number(get(d, "day")))
            .max()
            .unwrap_or(0);
        let same = sum(days
            .iter()
            .filter(|d| number(get(d, "day")) == latest)
            .map(|d| number(get(d, "amount"))));
        need(
            number(get(entry, "day")) == latest && big(number(get(entry, "amount"))) == same,
            || {
                format!(
                    "exchange_daily: {asset_id}'s {} is not the accounts' latest day {latest} and its sum {same}",
                    repr(entry)
                )
            },
        )?;
    }
    Ok(())
}

/// The market limits' rules (the oracle's `markets_consistent`).
fn markets_consistent(state: &Value) -> Result<(), String> {
    let now = get(state, "markets");
    let upcoming = get(state, "markets_next");
    if number(get(state, "rule_version")) >= 2 {
        need(*now != Value::Null, || {
            "markets: a version-2 open batch has no market limits in force".to_owned()
        })?;
    } else {
        need(*now == Value::Null, || {
            "markets: a version-1 open batch, between an upgrade and its first seal, has market limits in force".to_owned()
        })?;
        need(*upcoming != Value::Null, || {
            "markets_next: a version-1 open batch after an upgrade has no market limits waiting"
                .to_owned()
        })?;
    }
    need(*upcoming == Value::Null || upcoming != now, || {
        "markets_next: equal to markets, which clears it (section 9)".to_owned()
    })
}

/// Encodes a state, refusing one that breaks any rule of the schema, as the oracle does: the
/// types first, then the book's, the custody state's, the limits' and the market limits' rules.
pub(crate) fn encode_state(v: &Value) -> Enc {
    refuse_rule_version_3(v)?;
    encode_state_as(v, FORMAT, &Unread)
}

/// [`encode_state`] for the spot state inside an encoding-6 object, whose open batch may be rule
/// version 3 (record format 2, section 9, rule version 3).
pub(crate) fn encode_state_in_options(v: &Value) -> Enc {
    encode_state_as(v, FORMAT, &Unread)
}

/// [`encode_state_5`] for the spot state inside an encoding-6 object.
pub(crate) fn encode_state_5_in_options(v: &Value) -> Enc {
    encode_state_as(v, FORMAT_5, &Unread)
}

fn refuse_rule_version_3(v: &Value) -> Result<(), String> {
    need(number(get(v, "rule_version")) != 3, || {
        "rule_version: 3 is a record-format-3 batch's, found outside encoding 6".to_owned()
    })
}

/// [`encode_state`] in encoding 5: the same rules, with `book.batches` projected to K.
pub(crate) fn encode_state_5(v: &Value) -> Enc {
    refuse_rule_version_3(v)?;
    encode_state_as(v, FORMAT_5, &Unread)
}

fn encode_state_as<R: Reads>(v: &Value, format: u32, reads: &R) -> Enc {
    let bytes = snapshot(v, format)?;
    consistent(v, format)?;
    custody_consistent(v, reads)?;
    limits_consistent(v)?;
    markets_consistent(v)?;
    Ok(bytes)
}

/// Reads an encoding-4 object back into its state: the bytes must be CBOR of the schema's
/// shapes, exactly the bytes [`encode_state`] makes of what they hold, and the state must pass
/// every rule. The error names the first check failed, for the page.
pub(crate) fn decode(bytes: &[u8]) -> Result<Value, String> {
    decode_as(bytes, FORMAT, false)
}

/// [`decode`] for the spot state inside an encoding-6 object, whose open batch may be rule
/// version 3 (record format 2, section 9, rule version 3). Read directly, encodings 4 and 5
/// refuse it.
pub(crate) fn decode_in_options(bytes: &[u8]) -> Result<Value, String> {
    decode_as(bytes, FORMAT, true)
}

/// [`decode_5`] for the spot state inside an encoding-6 object.
pub(crate) fn decode_5_in_options(bytes: &[u8]) -> Result<Value, String> {
    decode_as(bytes, FORMAT_5, true)
}

/// [`decode`] in encoding 5: bytes holding a batch outside K are refused, since the projection
/// they would name is not what they hold.
pub(crate) fn decode_5(bytes: &[u8]) -> Result<Value, String> {
    decode_as(bytes, FORMAT_5, false)
}

fn decode_as(bytes: &[u8], format: u32, in_options: bool) -> Result<Value, String> {
    let mut at = 0_usize;
    let v = read(bytes, &mut at, 0)?;
    need(at == bytes.len(), || {
        "unreadable: bytes after the object".to_owned()
    })?;
    let again = snapshot(&v, format)?;
    need(again == bytes, || {
        format!("not encoding {format}'s canonical bytes for the state it holds")
    })?;
    encode_state_as(&v, format, &Unread)?;
    need(in_options || number(get(&v, "rule_version")) != 3, || {
        "rule_version: 3 is a record-format-3 batch's, found outside encoding 6".to_owned()
    })?;
    Ok(v)
}

fn byte(bytes: &[u8], at: &mut usize) -> Result<u8, String> {
    let b = *bytes.get(*at).ok_or("unreadable: the bytes end early")?;
    *at = at.checked_add(1).ok_or("unreadable: past the end")?;
    Ok(b)
}

/// The next `len` bytes, the cursor moved past them.
fn take<'a>(bytes: &'a [u8], at: &mut usize, len: u128) -> Result<&'a [u8], String> {
    let end = usize::try_from(len)
        .ok()
        .and_then(|len| at.checked_add(len))
        .ok_or("unreadable: a length past the bytes")?;
    let out = bytes
        .get(*at..end)
        .ok_or("unreadable: a length past the bytes")?;
    *at = end;
    Ok(out)
}

fn argument(bytes: &[u8], at: &mut usize, info: u8) -> Result<u128, String> {
    let width = match info {
        0..=23 => return Ok(u128::from(info)),
        24 => 1,
        25 => 2,
        26 => 4,
        27 => 8,
        _ => return Err("unreadable: an indefinite length or a reserved head".to_owned()),
    };
    Ok(take(bytes, at, width)?
        .iter()
        .fold(0_u128, |n, b| (n << 8) | u128::from(*b)))
}

fn count(n: u128) -> Result<usize, String> {
    usize::try_from(n).map_err(|_e| "unreadable: a count past the bytes".to_owned())
}

fn read(bytes: &[u8], at: &mut usize, depth: u8) -> Result<Value, String> {
    need(depth < 32, || "unreadable: nested too deep".to_owned())?;
    let deeper = depth.saturating_add(1);
    let initial = byte(bytes, at)?;
    let (major, info) = (initial >> 5, initial & 0x1f);
    if major == 7 {
        return match info {
            20 => Ok(Value::Bool(false)),
            21 => Ok(Value::Bool(true)),
            22 => Ok(Value::Null),
            _ => Err("unreadable: a float or simple value".to_owned()),
        };
    }
    let n = argument(bytes, at, info)?;
    match major {
        0 => Ok(i128::try_from(n).map_or_else(|_e| Value::Other(n.to_string()), Value::Int)),
        2 => {
            let mut hex = String::new();
            for b in take(bytes, at, n)? {
                let _ = write!(hex, "{b:02x}");
            }
            Ok(Value::Text(hex))
        }
        3 => std::str::from_utf8(take(bytes, at, n)?)
            .map(|s| Value::Text(s.to_owned()))
            .map_err(|_e| "unreadable: text that is not UTF-8".to_owned()),
        4 => {
            let mut out = Vec::new();
            for _ in 0..count(n)? {
                out.push(read(bytes, at, deeper)?);
            }
            Ok(Value::Array(out))
        }
        5 => {
            let mut out = BTreeMap::new();
            for _ in 0..count(n)? {
                let Value::Text(k) = read(bytes, at, deeper)? else {
                    return Err("unreadable: a map key that is not text".to_owned());
                };
                let v = read(bytes, at, deeper)?;
                need(out.insert(k, v).is_none(), || {
                    "unreadable: a map key twice".to_owned()
                })?;
            }
            Ok(Value::Map(out))
        }
        6 if n == 2 => {
            let initial = byte(bytes, at)?;
            need(initial >> 5 == 2, || {
                "unreadable: a bignum that is not a byte string".to_owned()
            })?;
            let len = argument(bytes, at, initial & 0x1f)?;
            need(len <= 16, || "unreadable: a bignum past 2^128".to_owned())?;
            let n = take(bytes, at, len)?
                .iter()
                .fold(0_u128, |n, b| (n << 8) | u128::from(*b));
            Ok(i128::try_from(n).map_or_else(|_e| Value::Other(n.to_string()), Value::Int))
        }
        _ => Err(format!("unreadable: major type {major}")),
    }
}
