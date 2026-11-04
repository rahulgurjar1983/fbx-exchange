use fbx_core::engine::{QueuedRequest, Reject, TimeInForce};
use fbx_core::{HoldReason, Lots, Price, Side};
use serde_json::{Map, Value, json};

use crate::error::JournalError;
use crate::position::{Generation, Position};
use crate::record::{Body, parse_hex128};

/// An asset an account holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asset {
    /// Paper USDT, counted in micro-USDT.
    Usdt,
    /// Paper BTC, counted in lots.
    Btc,
}

/// Which kind of request against an order was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    /// A cancel.
    Cancel,
    /// A modify.
    Modify,
}

/// A batch's outcome as the journal records it (spec 1 Records 1, batch events).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedOutcome {
    /// The batch traded at one price.
    Clear {
        /// The clearing price.
        price: Price,
        /// The lots traded on each side.
        volume: Lots,
    },
    /// No buy and sell crossed.
    NoTrade,
    /// The batch was held.
    Hold(HoldReason),
}

const REJECTS: [(Reject, &str); 16] = [
    (Reject::NoReference, "no_reference"),
    (Reject::Collar, "collar"),
    (Reject::TooLarge, "too_large"),
    (Reject::ZeroSize, "zero_size"),
    (Reject::Funds, "funds"),
    (Reject::SelfTrade, "self_trade"),
    (Reject::TooManyOpen, "too_many_open"),
    (Reject::UnknownAccount, "unknown_account"),
    (Reject::AccountExists, "account_exists"),
    (Reject::UnknownOrder, "unknown_order"),
    (Reject::AlreadyFilled, "already_filled"),
    (Reject::AlreadyCancelled, "already_cancelled"),
    (Reject::AlreadyExpired, "already_expired"),
    (Reject::ChangedByFill, "changed_by_fill"),
    (Reject::FaucetUsed, "faucet_used"),
    (Reject::OutcomePending, "outcome_pending"),
];

pub(crate) const fn kind(body: &Body) -> Option<&'static str> {
    Some(match body {
        Body::AccountOpened => "account_opened",
        Body::FaucetCredit { .. } => "faucet_credit",
        Body::OrderAccepted { .. } => "order_accepted",
        Body::OrderRejected { .. } => "order_rejected",
        Body::CancelAll { .. } => "cancel_all",
        Body::Balance { .. } => "balance",
        Body::OrderCancelled { .. } => "order_cancelled",
        Body::OrderModified { .. } => "order_modified",
        Body::OrderReplaced { .. } => "order_replaced",
        Body::OrderExpired { .. } => "order_expired",
        Body::RequestQueued { .. } => "request_queued",
        Body::RequestRefused { .. } => "request_refused",
        Body::Outcome { .. } => "outcome",
        Body::Fill { .. } => "fill",
        _ => return None,
    })
}

pub(crate) fn to_value(body: &Body) -> Option<Value> {
    Some(match body {
        Body::AccountOpened => json!({}),
        Body::FaucetCredit {
            day,
            usdt_micros,
            btc_lots,
        } => json!({"day": day, "usdt_micros": usdt_micros, "btc_lots": btc_lots.get()}),
        Body::OrderAccepted { .. }
        | Body::OrderRejected { .. }
        | Body::OrderCancelled { .. }
        | Body::OrderModified { .. }
        | Body::OrderReplaced { .. }
        | Body::OrderExpired { .. }
        | Body::CancelAll { .. } => order_value(body)?,
        Body::Balance {
            asset,
            available,
            reserved,
        } => json!({
            "asset": match asset {
                Asset::Usdt => "usdt",
                Asset::Btc => "btc",
            },
            "available": available,
            "reserved": reserved,
        }),
        Body::RequestQueued { order, request } => match request {
            QueuedRequest::Cancel => json!({"order": order, "request": "cancel"}),
            QueuedRequest::Modify {
                price,
                lots,
                expected,
            } => json!({
                "order": order,
                "request": "modify",
                "price": price.ticks(),
                "lots": lots.get(),
                "expected": expected.get(),
            }),
        },
        Body::RequestRefused {
            order,
            request,
            reason,
            queued_at,
            reference,
        } => json!({
            "order": order,
            "request": match request {
                RequestKind::Cancel => "cancel",
                RequestKind::Modify => "modify",
            },
            "reason": reject_name(*reason),
            "queued_at": queued_at,
            "reference": reference.map(Price::ticks),
        }),
        Body::Outcome {
            batch,
            outcome,
            curves,
        } => {
            let (result, price, volume, reason) = match outcome {
                RecordedOutcome::Clear { price, volume } => {
                    ("clear", Some(price.ticks()), Some(volume.get()), None)
                }
                RecordedOutcome::NoTrade => ("no_trade", None, None, None),
                RecordedOutcome::Hold(HoldReason::Collar) => ("hold", None, None, Some("collar")),
                RecordedOutcome::Hold(HoldReason::NoReference) => {
                    ("hold", None, None, Some("no_reference"))
                }
            };
            let curves: Vec<Value> = curves
                .iter()
                .map(|(p, d, s)| json!([p.ticks(), d.get(), s.get()]))
                .collect();
            json!({
                "batch_gen": format!("{:032x}", batch.generation().get()),
                "batch_seq": batch.seq(),
                "result": result,
                "price": price,
                "volume": volume,
                "reason": reason,
                "curves": curves,
            })
        }
        Body::Fill { order, lots, price } => {
            json!({"order": order, "lots": lots.get(), "price": price.ticks()})
        }
        _ => return None,
    })
}

fn order_value(body: &Body) -> Option<Value> {
    Some(match body {
        Body::OrderAccepted {
            client_id,
            side,
            price,
            lots,
            tif,
            reference,
        } => json!({
            "client_id": client_id,
            "side": side_name(*side),
            "price": price.ticks(),
            "lots": lots.get(),
            "tif": tif_name(*tif),
            "reference": reference.map(Price::ticks),
        }),
        Body::OrderRejected {
            client_id,
            side,
            price,
            lots,
            tif,
            reference,
            reason,
        } => json!({
            "client_id": client_id,
            "side": side_name(*side),
            "price": price.ticks(),
            "lots": lots.get(),
            "tif": tif_name(*tif),
            "reference": reference.map(Price::ticks),
            "reason": reject_name(*reason),
        }),
        Body::OrderCancelled { order, queued_at } => {
            json!({"order": order, "queued_at": queued_at})
        }
        Body::OrderModified {
            order,
            lots,
            queued_at,
        } => json!({"order": order, "lots": lots.get(), "queued_at": queued_at}),
        Body::OrderReplaced {
            order,
            price,
            lots,
            reference,
            queued_at,
        } => json!({
            "order": order,
            "price": price.ticks(),
            "lots": lots.get(),
            "reference": reference.map(Price::ticks),
            "queued_at": queued_at,
        }),
        Body::CancelAll { cancelled, queued } => {
            json!({"cancelled": cancelled, "queued": queued})
        }
        Body::OrderExpired { order } => json!({"order": order}),
        _ => return None,
    })
}

pub(crate) fn from_value(kind: &str, value: &Value) -> Option<Result<Body, JournalError>> {
    let body = match kind {
        "account_opened" => fields(value, &[]).map(|_| Body::AccountOpened),
        "faucet_credit" => fields(value, &["btc_lots", "day", "usdt_micros"]).and_then(|f| {
            Ok(Body::FaucetCredit {
                day: u32::try_from(number(f, "day")?)
                    .map_err(|e| JournalError::new("day out of range", e))?,
                usdt_micros: number(f, "usdt_micros")?,
                btc_lots: Lots::new(number(f, "btc_lots")?),
            })
        }),
        "order_accepted" | "order_rejected" | "order_cancelled" | "order_modified"
        | "order_replaced" | "order_expired" | "cancel_all" => {
            return order_from_value(kind, value);
        }
        "balance" => fields(value, &["asset", "available", "reserved"]).and_then(|f| {
            Ok(Body::Balance {
                asset: match text(f, "asset")? {
                    "usdt" => Asset::Usdt,
                    "btc" => Asset::Btc,
                    other => return Err(JournalError::new("unknown asset", other)),
                },
                available: number(f, "available")?,
                reserved: number(f, "reserved")?,
            })
        }),
        "request_queued" => queued(value),
        "request_refused" => fields(
            value,
            &["order", "queued_at", "reason", "reference", "request"],
        )
        .and_then(|f| {
            Ok(Body::RequestRefused {
                order: number(f, "order")?,
                request: match text(f, "request")? {
                    "cancel" => RequestKind::Cancel,
                    "modify" => RequestKind::Modify,
                    other => return Err(JournalError::new("unknown request", other)),
                },
                reason: reject(text(f, "reason")?)?,
                queued_at: optional_number(f, "queued_at")?,
                reference: optional_number(f, "reference")?.map(Price::new),
            })
        }),
        "outcome" => outcome(value),
        "fill" => fields(value, &["lots", "order", "price"]).and_then(|f| {
            Ok(Body::Fill {
                order: number(f, "order")?,
                lots: Lots::new(number(f, "lots")?),
                price: Price::new(number(f, "price")?),
            })
        }),
        _ => return None,
    };
    Some(body)
}

fn order_from_value(kind: &str, value: &Value) -> Option<Result<Body, JournalError>> {
    let body = match kind {
        "order_accepted" => fields(
            value,
            &["client_id", "lots", "price", "reference", "side", "tif"],
        )
        .and_then(|f| {
            Ok(Body::OrderAccepted {
                client_id: number(f, "client_id")?,
                side: side(text(f, "side")?)?,
                price: Price::new(number(f, "price")?),
                lots: Lots::new(number(f, "lots")?),
                tif: tif(text(f, "tif")?)?,
                reference: optional_number(f, "reference")?.map(Price::new),
            })
        }),
        "order_rejected" => fields(
            value,
            &[
                "client_id",
                "lots",
                "price",
                "reason",
                "reference",
                "side",
                "tif",
            ],
        )
        .and_then(|f| {
            Ok(Body::OrderRejected {
                client_id: number(f, "client_id")?,
                side: side(text(f, "side")?)?,
                price: Price::new(number(f, "price")?),
                lots: Lots::new(number(f, "lots")?),
                tif: tif(text(f, "tif")?)?,
                reference: optional_number(f, "reference")?.map(Price::new),
                reason: reject(text(f, "reason")?)?,
            })
        }),
        "order_cancelled" => fields(value, &["order", "queued_at"]).and_then(|f| {
            Ok(Body::OrderCancelled {
                order: number(f, "order")?,
                queued_at: optional_number(f, "queued_at")?,
            })
        }),
        "order_modified" => fields(value, &["lots", "order", "queued_at"]).and_then(|f| {
            Ok(Body::OrderModified {
                order: number(f, "order")?,
                lots: Lots::new(number(f, "lots")?),
                queued_at: optional_number(f, "queued_at")?,
            })
        }),
        "order_replaced" => fields(value, &["lots", "order", "price", "queued_at", "reference"])
            .and_then(|f| {
                Ok(Body::OrderReplaced {
                    order: number(f, "order")?,
                    price: Price::new(number(f, "price")?),
                    lots: Lots::new(number(f, "lots")?),
                    reference: optional_number(f, "reference")?.map(Price::new),
                    queued_at: optional_number(f, "queued_at")?,
                })
            }),
        "cancel_all" => fields(value, &["cancelled", "queued"]).and_then(|f| {
            Ok(Body::CancelAll {
                cancelled: numbers(f, "cancelled")?,
                queued: numbers(f, "queued")?,
            })
        }),
        "order_expired" => fields(value, &["order"]).and_then(|f| {
            Ok(Body::OrderExpired {
                order: number(f, "order")?,
            })
        }),
        _ => return None,
    };
    Some(body)
}

fn queued(value: &Value) -> Result<Body, JournalError> {
    let request = value
        .get("request")
        .and_then(Value::as_str)
        .ok_or(JournalError::new("missing field", "request"))?;
    match request {
        "cancel" => {
            let f = fields(value, &["order", "request"])?;
            Ok(Body::RequestQueued {
                order: number(f, "order")?,
                request: QueuedRequest::Cancel,
            })
        }
        "modify" => {
            let f = fields(value, &["expected", "lots", "order", "price", "request"])?;
            Ok(Body::RequestQueued {
                order: number(f, "order")?,
                request: QueuedRequest::Modify {
                    price: Price::new(number(f, "price")?),
                    lots: Lots::new(number(f, "lots")?),
                    expected: Lots::new(number(f, "expected")?),
                },
            })
        }
        other => Err(JournalError::new("unknown request", other)),
    }
}

fn outcome(value: &Value) -> Result<Body, JournalError> {
    let f = fields(
        value,
        &[
            "batch_gen",
            "batch_seq",
            "curves",
            "price",
            "reason",
            "result",
            "volume",
        ],
    )?;
    let price = optional_number(f, "price")?;
    let volume = optional_number(f, "volume")?;
    let reason = match f.get("reason") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        _ => return Err(JournalError::new("wrong field", "reason")),
    };
    let outcome = match (text(f, "result")?, price, volume, reason) {
        ("clear", Some(p), Some(v), None) => RecordedOutcome::Clear {
            price: Price::new(p),
            volume: Lots::new(v),
        },
        ("no_trade", None, None, None) => RecordedOutcome::NoTrade,
        ("hold", None, None, Some("collar")) => RecordedOutcome::Hold(HoldReason::Collar),
        ("hold", None, None, Some("no_reference")) => {
            RecordedOutcome::Hold(HoldReason::NoReference)
        }
        (other, ..) => return Err(JournalError::new("an outcome's fields do not fit", other)),
    };
    let curves = f
        .get("curves")
        .and_then(Value::as_array)
        .ok_or(JournalError::new("wrong field", "curves"))?
        .iter()
        .map(|point| {
            let p: Vec<u64> = point
                .as_array()
                .ok_or(JournalError::new("a curve point is not an array", point))?
                .iter()
                .map(|n| n.as_u64().ok_or(JournalError::new("not a number", n)))
                .collect::<Result<_, _>>()?;
            match p.as_slice() {
                [price, demand, supply] => {
                    Ok((Price::new(*price), Lots::new(*demand), Lots::new(*supply)))
                }
                _ => Err(JournalError::new(
                    "a curve point is not [price, D, S]",
                    point,
                )),
            }
        })
        .collect::<Result<_, _>>()?;
    Ok(Body::Outcome {
        batch: Position::new(
            Generation::new(parse_hex128(text(f, "batch_gen")?)?),
            number(f, "batch_seq")?,
        ),
        outcome,
        curves,
    })
}

fn fields<'a>(value: &'a Value, names: &[&str]) -> Result<&'a Map<String, Value>, JournalError> {
    let map = value
        .as_object()
        .ok_or(JournalError::new("a body is not an object", value))?;
    let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
    keys.sort_unstable();
    if keys != names {
        return Err(JournalError::new("wrong fields", value));
    }
    Ok(map)
}

fn number(f: &Map<String, Value>, name: &'static str) -> Result<u64, JournalError> {
    f.get(name)
        .and_then(Value::as_u64)
        .ok_or(JournalError::new("not a whole number", name))
}

fn numbers(f: &Map<String, Value>, name: &'static str) -> Result<Vec<u64>, JournalError> {
    f.get(name)
        .and_then(Value::as_array)
        .ok_or(JournalError::new("not a list", name))?
        .iter()
        .map(|n| {
            n.as_u64()
                .ok_or(JournalError::new("not a whole number", name))
        })
        .collect()
}

fn optional_number(
    f: &Map<String, Value>,
    name: &'static str,
) -> Result<Option<u64>, JournalError> {
    match f.get(name) {
        Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or(JournalError::new("not a whole number", name)),
        None => Err(JournalError::new("missing field", name)),
    }
}

fn text<'a>(f: &'a Map<String, Value>, name: &'static str) -> Result<&'a str, JournalError> {
    f.get(name)
        .and_then(Value::as_str)
        .ok_or(JournalError::new("not text", name))
}

const fn side_name(side: Side) -> &'static str {
    match side {
        Side::Buy => "buy",
        Side::Sell => "sell",
    }
}

fn side(s: &str) -> Result<Side, JournalError> {
    match s {
        "buy" => Ok(Side::Buy),
        "sell" => Ok(Side::Sell),
        other => Err(JournalError::new("unknown side", other)),
    }
}

const fn tif_name(tif: TimeInForce) -> &'static str {
    match tif {
        TimeInForce::GoodTillCancelled => "gtc",
        TimeInForce::ImmediateOrCancel => "ioc",
    }
}

fn tif(s: &str) -> Result<TimeInForce, JournalError> {
    match s {
        "gtc" => Ok(TimeInForce::GoodTillCancelled),
        "ioc" => Ok(TimeInForce::ImmediateOrCancel),
        other => Err(JournalError::new("unknown time in force", other)),
    }
}

fn reject_name(reason: Reject) -> &'static str {
    REJECTS
        .iter()
        .find(|(r, _)| *r == reason)
        .map_or("unknown", |(_, name)| name)
}

fn reject(s: &str) -> Result<Reject, JournalError> {
    REJECTS
        .iter()
        .find(|(_, name)| *name == s)
        .map(|(r, _)| *r)
        .ok_or(JournalError::new("unknown reason", s))
}
