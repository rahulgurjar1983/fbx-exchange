use fbx_core::engine::{
    BTC_FAUCET_SATS, LOT_SATS, QueuedRequest, Reject, TimeInForce, USDT_FAUCET_MICROS,
};
use fbx_core::{HoldReason, Lots, Price, Side};
use serde_json::{Map, Value, json};

use crate::error::JournalError;
use crate::hash::parse_hex32;
use crate::position::{Generation, Position};
use crate::record::{Body, RecordFormat, hex, parse_hex128};

/// An asset an account holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Asset {
    /// Paper USDT, counted in micro-USDT.
    Usdt,
    /// Paper BTC, counted in satoshis.
    Btc,
    /// Testnet ether, counted in wei: record format 2's gas asset for Ethereum rails.
    Eth,
    /// Testnet TRX, counted in sun: record format 2's gas asset for Tron rails.
    Trx,
}

/// The one book record format 1 lists.
pub const BOOK: &str = "BTC-USDT";

/// The reject names an `order_rejected` record may carry (record format 1, section 4).
const PLACE_REJECTS: [Reject; 9] = [
    Reject::ZeroSize,
    Reject::TooLarge,
    Reject::NoReference,
    Reject::Collar,
    Reject::SelfTrade,
    Reject::TooManyOpen,
    Reject::UnknownAccount,
    Reject::Funds,
    Reject::OutcomePending,
];

/// The reject names a cancel's `request_refused` may carry.
const CANCEL_REJECTS: [Reject; 5] = [
    Reject::UnknownOrder,
    Reject::AlreadyFilled,
    Reject::AlreadyCancelled,
    Reject::AlreadyExpired,
    Reject::OutcomePending,
];

/// The reject names a modify's `request_refused` may carry: a cancel's, `changed_by_fill`,
/// and the place names a modify can meet.
const MODIFY_REJECTS: [Reject; 12] = [
    Reject::UnknownOrder,
    Reject::AlreadyFilled,
    Reject::AlreadyCancelled,
    Reject::AlreadyExpired,
    Reject::OutcomePending,
    Reject::ChangedByFill,
    Reject::ZeroSize,
    Reject::TooLarge,
    Reject::NoReference,
    Reject::Collar,
    Reject::SelfTrade,
    Reject::Funds,
];

/// The snapshot encodings a `snapshot` record may name (record format 1, section 2): 1 and 2
/// are passed over on a restart, 3 is the one this format's writer makes and reads.
pub const SNAPSHOT_FORMATS: std::ops::RangeInclusive<u32> = 1..=3;

/// Record format 2's snapshot encoding, which a `snapshot` record may name only under record
/// format 2 (record format 2, section 6).
pub const SNAPSHOT_FORMAT_2: u32 = 4;

/// Record format 2's pruned snapshot encoding, which keeps only the batches a live order, the
/// sealed batch and the orders it seals, and the rotation numbers name (spec 001zz section 5,
/// S2).
pub const SNAPSHOT_FORMAT_5: u32 = 5;

const SNAPSHOT_FORMAT_6: u32 = 6;

/// The snapshot encoding number accepted by the format-3 record reader.
#[must_use]
pub const fn option_snapshot_encoding() -> u32 {
    SNAPSHOT_FORMAT_6
}

/// Marks a release whose every reader takes a journal holding the switch (spec 001zz S2b).
///
/// Such a release reads, replays and writes encoding 5 (S2a) in slice 15's form. The pilot rollout
/// refuses to turn pruned snapshots on, or to roll a switched journal, onto a release without
/// this exact declaration in this file (`deploy/aws/pilot-rollout.sh`, `holds_switch_readers`);
/// `SNAPSHOT_FORMAT_5` is no such mark, since a release that refuses encoding 5 in replay holds it.
pub const SNAPSHOT_SWITCH_READERS: u32 = SNAPSHOT_FORMAT_5;

/// Whether `items` strictly rise, so an array in a line has one order (record format 1,
/// section 4, "Arrays").
fn rising<T: PartialOrd>(items: impl Iterator<Item = T>) -> bool {
    let mut last: Option<T> = None;
    for item in items {
        if last.as_ref().is_some_and(|l| *l >= item) {
            return false;
        }
        last = Some(item);
    }
    true
}

/// Whether records of this kind name the book in `book` (record format 1, section 4). A balance
/// carries its own `book`, which may be `null`.
pub(crate) fn names_the_book(kind: &str) -> bool {
    matches!(
        kind,
        "seal"
            | "seal_skipped"
            | "order_accepted"
            | "order_rejected"
            | "order_cancelled"
            | "order_modified"
            | "order_replaced"
            | "order_expired"
            | "request_queued"
            | "request_refused"
            | "outcome"
            | "fill"
            | "fee_released"
    )
}

/// One asset a faucet claim credits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Credit {
    /// The asset.
    pub asset: Asset,
    /// How much, in the asset's smallest unit (satoshis, micro-USDT).
    pub amount: u64,
}

pub(crate) const fn asset_id(asset: Asset) -> &'static str {
    match asset {
        Asset::Btc => "BTC",
        Asset::Eth => "ETH",
        Asset::Trx => "TRX",
        Asset::Usdt => "USDT",
    }
}

fn format_1_credits() -> Result<[Credit; 2], JournalError> {
    Ok([
        Credit {
            asset: Asset::Btc,
            amount: BTC_FAUCET_SATS,
        },
        Credit {
            asset: Asset::Usdt,
            amount: u64::try_from(USDT_FAUCET_MICROS)
                .map_err(|e| JournalError::new("the USDT credit out of range", e))?,
        },
    ])
}

/// Where record format 1 allows a reference (section 4): every accepted order carries one, and
/// neither a `no_reference` rejection nor a cancel's refusal does.
fn check_references(body: &Body) -> Result<(), JournalError> {
    match body {
        Body::OrderAccepted {
            reference: None, ..
        } => Err(JournalError::new(
            "an accepted order without a reference",
            "null",
        )),
        Body::OrderRejected {
            reason: Reject::NoReference,
            reference: Some(reference),
            ..
        }
        | Body::RequestRefused {
            request: QueuedRequest::Modify { .. },
            reason: Reject::NoReference,
            reference: Some(reference),
            ..
        } => Err(JournalError::new(
            "a no_reference rejection with a reference",
            reference.ticks(),
        )),
        Body::RequestRefused {
            request: QueuedRequest::Cancel,
            reference: Some(reference),
            ..
        } => Err(JournalError::new(
            "a cancel's refusal with a reference",
            reference.ticks(),
        )),
        Body::Launch { .. }
        | Body::FormatUpgrade { .. }
        | Body::OptionsUpgrade { .. }
        | Body::SpotUpgrade { .. }
        | Body::Option(_)
        | Body::EthSpot(_)
        | Body::BookListed
        | Body::Custody(_)
        | Body::CustodyBalance(_)
        | Body::SegmentConfirmed { .. }
        | Body::ClockSample { .. }
        | Body::Seal { .. }
        | Body::SealSkipped { .. }
        | Body::RegionLossRecovery { .. }
        | Body::AccountOpened
        | Body::FaucetCredit { .. }
        | Body::OrderAccepted { .. }
        | Body::OrderRejected { .. }
        | Body::OrderCancelled { .. }
        | Body::OrderModified { .. }
        | Body::OrderReplaced { .. }
        | Body::CancelAll { .. }
        | Body::Balance { .. }
        | Body::OrderExpired { .. }
        | Body::FeeReleased { .. }
        | Body::RequestQueued { .. }
        | Body::RequestRefused { .. }
        | Body::Outcome { .. }
        | Body::Fill { .. }
        | Body::Rotation { .. }
        | Body::Snapshot { .. } => Ok(()),
    }
}

/// Whether a claim's credits are record format 1's two or, under record format 2, one of them
/// alone, as terms whose `faucet_assets` lists one asset pay (plan 1zb section 16, slice FA).
/// Which applies follows the generation's terms, which replay checks when it runs the claim
/// again.
fn faucet_credits_allowed(credits: &[Credit], format: RecordFormat) -> Result<bool, JournalError> {
    let all = format_1_credits()?;
    if format == RecordFormat::Three {
        let [btc, usdt] = all;
        let eth = Credit {
            asset: Asset::Eth,
            amount: u64::try_from(fbx_core::engine::ETH_FAUCET_WEI)
                .map_err(|e| JournalError::new("the ETH credit out of range", e))?,
        };
        if credits == [btc, eth, usdt] {
            return Ok(true);
        }
    }
    Ok(match format {
        RecordFormat::One => credits[..] == all,
        RecordFormat::Two | RecordFormat::Three => {
            [&all[..], &all[..1], &all[1..]].contains(&credits)
        }
    })
}

/// Whether a place or a modify may carry a reject name only record format 2 has: `frozen`, for
/// accounts in debt (section 4, "The freeze"), and rule version 2's `price_range` and
/// `value_too_large` (section 9).
fn format_2_allowed(reason: Reject, format: RecordFormat) -> bool {
    matches!(
        reason,
        Reject::Frozen | Reject::PriceRange | Reject::ValueTooLarge
    ) && format != RecordFormat::One
}

/// The amounts record format 1 allows (section 6): a faucet claim credits exactly its two
/// amounts, and a BTC balance moves only in whole lots; record format 2 keeps them, lets a claim
/// credit one of the two (plan 1zb section 16, slice FA), and adds
/// `frozen`, `price_range` and `value_too_large` to the reasons a place or a modify may carry. The writer checks before it writes and
/// replay checks what it reads.
#[expect(clippy::too_many_lines, reason = "the match lists every variant")]
pub(crate) fn check_kinds(body: &Body, format: RecordFormat) -> Result<(), JournalError> {
    check_references(body)?;
    match body {
        Body::OrderRejected { reason, .. }
            if !PLACE_REJECTS.contains(reason) && !format_2_allowed(*reason, format) =>
        {
            Err(JournalError::new(
                "a reject name a place cannot carry",
                reject_name(*reason),
            ))
        }
        Body::RequestRefused {
            request: QueuedRequest::Cancel,
            reason,
            ..
        } if !CANCEL_REJECTS.contains(reason) => Err(JournalError::new(
            "a reject name a cancel cannot carry",
            reject_name(*reason),
        )),
        Body::RequestRefused {
            request: QueuedRequest::Modify { .. },
            reason,
            ..
        } if !MODIFY_REJECTS.contains(reason) && !format_2_allowed(*reason, format) => Err(
            JournalError::new("a reject name a modify cannot carry", reject_name(*reason)),
        ),
        Body::Outcome {
            outcome: RecordedOutcome::Clear { volume, .. },
            curves,
            ..
        } if volume.get() == 0 || curves.is_empty() => Err(JournalError::new(
            "a clear without a volume or a curve point",
            format!("{volume:?} {curves:?}"),
        )),
        Body::Outcome {
            outcome: RecordedOutcome::Hold(_),
            curves,
            ..
        } if !curves.is_empty() => Err(JournalError::new(
            "a hold with a curve point",
            format!("{curves:?}"),
        )),
        Body::Snapshot {
            format: encoding, ..
        } if !match format {
            RecordFormat::One => SNAPSHOT_FORMATS.contains(encoding),
            RecordFormat::Two => *encoding == SNAPSHOT_FORMAT_2 || *encoding == SNAPSHOT_FORMAT_5,
            RecordFormat::Three => *encoding == SNAPSHOT_FORMAT_6,
        } =>
        {
            Err(JournalError::new(
                "a snapshot encoding that never was",
                encoding,
            ))
        }
        Body::Outcome { curves, .. } if !rising(curves.iter().map(|(price, ..)| *price)) => Err(
            JournalError::new("curves not by price rising", format!("{curves:?}")),
        ),
        Body::CancelAll { cancelled, queued }
            if !rising(cancelled.iter()) || !rising(queued.iter()) =>
        {
            Err(JournalError::new(
                "cancelled or queued order ids not rising",
                format!("{cancelled:?} {queued:?}"),
            ))
        }
        Body::RegionLossRecovery { orphaned, .. } if !rising(orphaned.iter()) => Err(
            JournalError::new("orphaned segment keys not rising", format!("{orphaned:?}")),
        ),
        Body::FaucetCredit { credits, .. } if !faucet_credits_allowed(credits, format)? => {
            Err(JournalError::new(
                "a faucet credit other than format 1's or, under format 2, one of its two",
                format!("{credits:?}"),
            ))
        }
        Body::Balance {
            asset: asset @ (Asset::Eth | Asset::Trx),
            ..
        } => Err(JournalError::new(
            "a format-1 balance of a gas asset",
            asset_id(*asset),
        )),
        Body::Balance {
            asset: Asset::Btc,
            available,
            reserved,
            ..
        } if available.checked_rem(u128::from(LOT_SATS)) != Some(0)
            || reserved.checked_rem(u128::from(LOT_SATS)) != Some(0) =>
        {
            Err(JournalError::new(
                "a BTC balance that is not whole lots",
                format!("{available} available, {reserved} reserved"),
            ))
        }
        Body::Launch { .. }
        | Body::FormatUpgrade { .. }
        | Body::OptionsUpgrade { .. }
        | Body::SpotUpgrade { .. }
        | Body::Option(_)
        | Body::EthSpot(_)
        | Body::BookListed
        | Body::Custody(_)
        | Body::CustodyBalance(_)
        | Body::SegmentConfirmed { .. }
        | Body::ClockSample { .. }
        | Body::Seal { .. }
        | Body::SealSkipped { .. }
        | Body::RegionLossRecovery { .. }
        | Body::AccountOpened
        | Body::FaucetCredit { .. }
        | Body::OrderAccepted { .. }
        | Body::OrderRejected { .. }
        | Body::OrderCancelled { .. }
        | Body::OrderModified { .. }
        | Body::OrderReplaced { .. }
        | Body::CancelAll { .. }
        | Body::Balance { .. }
        | Body::OrderExpired { .. }
        | Body::FeeReleased { .. }
        | Body::RequestQueued { .. }
        | Body::RequestRefused { .. }
        | Body::Outcome { .. }
        | Body::Fill { .. }
        | Body::Rotation { .. }
        | Body::Snapshot { .. } => Ok(()),
    }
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

const REJECTS: [(Reject, &str); 19] = [
    (Reject::NoReference, "no_reference"),
    (Reject::Collar, "collar"),
    (Reject::TooLarge, "too_large"),
    (Reject::PriceRange, "price_range"),
    (Reject::ValueTooLarge, "value_too_large"),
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
    (Reject::Frozen, "frozen"),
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
        Body::FeeReleased { .. } => "fee_released",
        Body::RequestQueued { .. } => "request_queued",
        Body::RequestRefused { .. } => "request_refused",
        Body::Outcome { .. } => "outcome",
        Body::Fill { .. } => "fill",
        Body::Rotation { .. } => "rotation",
        Body::Snapshot { .. } => "snapshot",
        Body::Launch { .. }
        | Body::FormatUpgrade { .. }
        | Body::OptionsUpgrade { .. }
        | Body::SpotUpgrade { .. }
        | Body::Option(_)
        | Body::EthSpot(_)
        | Body::BookListed
        | Body::Custody(_)
        | Body::CustodyBalance(_)
        | Body::SegmentConfirmed { .. }
        | Body::ClockSample { .. }
        | Body::Seal { .. }
        | Body::SealSkipped { .. }
        | Body::RegionLossRecovery { .. } => return None,
    })
}

#[expect(clippy::too_many_lines, reason = "the match lists every variant")]
pub(crate) fn to_value(body: &Body) -> Option<Value> {
    Some(match body {
        Body::AccountOpened => json!({}),
        Body::FeeReleased { order, released } => json!({"order": order, "released": released}),
        Body::FaucetCredit { day, credits } => json!({
            "credits": credits
                .iter()
                .map(|c| json!({"amount": c.amount.to_string(), "asset": asset_id(c.asset)}))
                .collect::<Vec<_>>(),
            "day": day,
        }),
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
            book,
        } => json!({
            "asset": asset_id(*asset),
            "available": available.to_string(),
            "book": if *book { Value::String(BOOK.to_owned()) } else { Value::Null },
            "reserved": reserved.to_string(),
        }),
        Body::RequestQueued { order, request } => Value::Object(request_map(*order, *request)),
        Body::RequestRefused {
            order,
            request,
            reason,
            queued_at,
            reference,
        } => {
            let mut map = request_map(*order, *request);
            map.insert("reason".into(), json!(reject_name(*reason)));
            map.insert("queued_at".into(), json!(queued_at));
            map.insert("reference".into(), json!(reference.map(Price::ticks)));
            Value::Object(map)
        }
        Body::Rotation { number } => json!({"number": number}),
        Body::Snapshot {
            covers,
            digest,
            format,
        } => json!({
            "covers_gen": format!("{:032x}", covers.generation().get()),
            "covers_seq": covers.seq(),
            "digest": hex(digest),
            "format": format,
        }),
        Body::Outcome {
            batch,
            outcome,
            curves,
            clock_error_ns,
        } => {
            let (result, price, volume, reason) = match outcome {
                RecordedOutcome::Clear { price, volume } => (
                    "clear",
                    Some(price.ticks()),
                    Some(volume.get().to_string()),
                    None,
                ),
                RecordedOutcome::NoTrade => ("no_trade", None, None, None),
                RecordedOutcome::Hold(HoldReason::Collar) => ("hold", None, None, Some("collar")),
                RecordedOutcome::Hold(HoldReason::NoReference) => {
                    ("hold", None, None, Some("no_reference"))
                }
            };
            let curves: Vec<Value> = curves
                .iter()
                .map(|(p, d, s)| json!([p.ticks(), d.get().to_string(), s.get().to_string()]))
                .collect();
            json!({
                "batch_gen": format!("{:032x}", batch.generation().get()),
                "batch_seq": batch.seq(),
                "clock_error_ns": clock_error_ns,
                "result": result,
                "price": price,
                "volume": volume,
                "reason": reason,
                "curves": curves,
            })
        }
        Body::Fill {
            order,
            lots,
            price,
            fee,
        } => {
            json!({"order": order, "lots": lots.get(), "price": price.ticks(), "fee": fee})
        }
        Body::Launch { .. }
        | Body::FormatUpgrade { .. }
        | Body::OptionsUpgrade { .. }
        | Body::SpotUpgrade { .. }
        | Body::Option(_)
        | Body::EthSpot(_)
        | Body::BookListed
        | Body::Custody(_)
        | Body::CustodyBalance(_)
        | Body::SegmentConfirmed { .. }
        | Body::ClockSample { .. }
        | Body::Seal { .. }
        | Body::SealSkipped { .. }
        | Body::RegionLossRecovery { .. } => return None,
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
        Body::Launch { .. }
        | Body::FormatUpgrade { .. }
        | Body::OptionsUpgrade { .. }
        | Body::SpotUpgrade { .. }
        | Body::Option(_)
        | Body::EthSpot(_)
        | Body::BookListed
        | Body::Custody(_)
        | Body::CustodyBalance(_)
        | Body::SegmentConfirmed { .. }
        | Body::ClockSample { .. }
        | Body::Seal { .. }
        | Body::SealSkipped { .. }
        | Body::RegionLossRecovery { .. }
        | Body::AccountOpened
        | Body::FaucetCredit { .. }
        | Body::Balance { .. }
        | Body::FeeReleased { .. }
        | Body::RequestQueued { .. }
        | Body::RequestRefused { .. }
        | Body::Outcome { .. }
        | Body::Fill { .. }
        | Body::Rotation { .. }
        | Body::Snapshot { .. } => return None,
    })
}

pub(crate) fn from_value(
    kind: &str,
    value: &Value,
    format: RecordFormat,
) -> Option<Result<Body, JournalError>> {
    let body =
        match kind {
            "fee_released" => fields(value, &["order", "released"]).and_then(|f| {
                let released = number(f, "released")?;
                if released == 0 {
                    return Err(JournalError::new("a fee release of 0 is not written", kind));
                }
                Ok(Body::FeeReleased {
                    order: number(f, "order")?,
                    released,
                })
            }),
            "account_opened" => fields(value, &[]).map(|_| Body::AccountOpened),
            "faucet_credit" => fields(value, &["credits", "day"]).and_then(|f| {
                Ok(Body::FaucetCredit {
                    day: u32::try_from(number(f, "day")?)
                        .map_err(|e| JournalError::new("day out of range", e))?,
                    credits: credits(f, format)?,
                })
            }),
            "order_accepted" | "order_rejected" | "order_cancelled" | "order_modified"
            | "order_replaced" | "order_expired" | "cancel_all" => {
                return order_from_value(kind, value);
            }
            "balance" => fields(value, &["asset", "available", "book", "reserved"]).and_then(|f| {
                Ok(Body::Balance {
                    asset: match text(f, "asset")? {
                        "USDT" => Asset::Usdt,
                        "BTC" => Asset::Btc,
                        other => return Err(JournalError::new("unknown asset", other)),
                    },
                    available: amount(f, "available")?,
                    reserved: amount(f, "reserved")?,
                    book: match f.get("book") {
                        Some(Value::Null) => false,
                        Some(Value::String(b)) if b == BOOK => true,
                        other => {
                            return Err(JournalError::new(
                                "a book that is not listed",
                                format!("{other:?}"),
                            ));
                        }
                    },
                })
            }),
            "request_queued" => request(value, &[])
                .map(|(order, request, _)| Body::RequestQueued { order, request }),
            "request_refused" => request(value, &["queued_at", "reason", "reference"]).and_then(
                |(order, request, f)| {
                    Ok(Body::RequestRefused {
                        order,
                        request,
                        reason: reject(text(f, "reason")?)?,
                        queued_at: optional_number(f, "queued_at")?,
                        reference: optional_number(f, "reference")?.map(Price::new),
                    })
                },
            ),
            "snapshot" => fields(value, &["covers_gen", "covers_seq", "digest", "format"])
                .and_then(|f| {
                    Ok(Body::Snapshot {
                        covers: Position::new(
                            Generation::new(parse_hex128(text(f, "covers_gen")?)?),
                            number(f, "covers_seq")?,
                        ),
                        digest: parse_hex32(text(f, "digest")?)?,
                        format: u32::try_from(number(f, "format")?)
                            .map_err(|e| JournalError::new("format out of range", e))?,
                    })
                }),
            "rotation" => fields(value, &["number"]).and_then(|f| {
                Ok(Body::Rotation {
                    number: number(f, "number")?,
                })
            }),
            "outcome" => outcome(value),
            "fill" => fields(value, &["fee", "lots", "order", "price"]).and_then(|f| {
                Ok(Body::Fill {
                    order: number(f, "order")?,
                    lots: Lots::new(number(f, "lots")?),
                    price: Price::new(number(f, "price")?),
                    fee: number(f, "fee")?,
                })
            }),
            _ => return None,
        };
    Some(body.and_then(|b| check_kinds(&b, format).map(|()| b)))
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

fn request_map(order: u64, request: QueuedRequest) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("order".into(), json!(order));
    match request {
        QueuedRequest::Cancel => {
            map.insert("request".into(), json!("cancel"));
        }
        QueuedRequest::Modify {
            price,
            lots,
            expected,
        } => {
            map.insert("request".into(), json!("modify"));
            map.insert("price".into(), json!(price.ticks()));
            map.insert("lots".into(), json!(lots.get()));
            map.insert("expected".into(), json!(expected.get()));
        }
    }
    map
}

fn request<'a>(
    value: &'a Value,
    extra: &[&str],
) -> Result<(u64, QueuedRequest, &'a Map<String, Value>), JournalError> {
    let kind = value
        .get("request")
        .and_then(Value::as_str)
        .ok_or(JournalError::new("missing field", "request"))?;
    let own: &[&str] = match kind {
        "cancel" => &["order", "request"],
        "modify" => &["expected", "lots", "order", "price", "request"],
        other => return Err(JournalError::new("unknown request", other)),
    };
    let mut names: Vec<&str> = own.iter().chain(extra).copied().collect();
    names.sort_unstable();
    let f = fields(value, &names)?;
    let request = match kind {
        "cancel" => QueuedRequest::Cancel,
        _ => QueuedRequest::Modify {
            price: Price::new(number(f, "price")?),
            lots: Lots::new(number(f, "lots")?),
            expected: Lots::new(number(f, "expected")?),
        },
    };
    Ok((number(f, "order")?, request, f))
}

fn outcome(value: &Value) -> Result<Body, JournalError> {
    let f = fields(
        value,
        &[
            "batch_gen",
            "batch_seq",
            "clock_error_ns",
            "curves",
            "price",
            "reason",
            "result",
            "volume",
        ],
    )?;
    let price = optional_number(f, "price")?;
    let volume = match f.get("volume") {
        Some(Value::Null) => None,
        Some(v) => Some(lots(v)?),
        None => return Err(JournalError::new("missing field", "volume")),
    };
    let reason = match f.get("reason") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        _ => return Err(JournalError::new("wrong field", "reason")),
    };
    let outcome = match (text(f, "result")?, price, volume, reason) {
        ("clear", Some(p), Some(v), None) => RecordedOutcome::Clear {
            price: Price::new(p),
            volume: v,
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
        .map(|point| match point.as_array().map(Vec::as_slice) {
            Some([price, demand, supply]) => Ok((
                Price::new(
                    price
                        .as_u64()
                        .ok_or(JournalError::new("not a number", price))?,
                ),
                lots(demand)?,
                lots(supply)?,
            )),
            _ => Err(JournalError::new(
                "a curve point is not [price, D, S]",
                point,
            )),
        })
        .collect::<Result<_, _>>()?;
    Ok(Body::Outcome {
        batch: Position::new(
            Generation::new(parse_hex128(text(f, "batch_gen")?)?),
            number(f, "batch_seq")?,
        ),
        outcome,
        curves,
        clock_error_ns: number(f, "clock_error_ns")?,
    })
}

pub(crate) fn fields<'a>(
    value: &'a Value,
    names: &[&str],
) -> Result<&'a Map<String, Value>, JournalError> {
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

fn credits(f: &Map<String, Value>, format: RecordFormat) -> Result<Vec<Credit>, JournalError> {
    f.get("credits")
        .and_then(Value::as_array)
        .ok_or(JournalError::new("not a list", "credits"))?
        .iter()
        .map(|c| {
            let c = fields(c, &["amount", "asset"])?;
            Ok(Credit {
                asset: match text(c, "asset")? {
                    "BTC" => Asset::Btc,
                    "ETH" if format == RecordFormat::Three => Asset::Eth,
                    "USDT" => Asset::Usdt,
                    other => return Err(JournalError::new("unknown asset", other)),
                },
                amount: u64::try_from(amount(c, "amount")?)
                    .map_err(|e| JournalError::new("a credit out of range", e))?,
            })
        })
        .collect()
}

pub(crate) fn number(f: &Map<String, Value>, name: &'static str) -> Result<u64, JournalError> {
    f.get(name)
        .and_then(Value::as_u64)
        .ok_or(JournalError::new("not a whole number", name))
}

fn amount(f: &Map<String, Value>, name: &'static str) -> Result<u128, JournalError> {
    decimal(
        f.get(name)
            .ok_or(JournalError::new("missing field", name))?,
    )
}

fn lots(value: &Value) -> Result<Lots, JournalError> {
    u64::try_from(decimal(value)?)
        .map(Lots::new)
        .map_err(|e| JournalError::new("lots out of range", e))
}

pub(crate) fn decimal(value: &Value) -> Result<u128, JournalError> {
    let s = value
        .as_str()
        .ok_or(JournalError::new("not a decimal string", value))?;
    let n: u128 = s
        .parse()
        .map_err(|e| JournalError::new("not a decimal amount", e))?;
    if n.to_string() != s {
        return Err(JournalError::new("not a canonical decimal amount", s));
    }
    Ok(n)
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

pub(crate) fn text<'a>(
    f: &'a Map<String, Value>,
    name: &'static str,
) -> Result<&'a str, JournalError> {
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

/// The published name of a refusal reason, as the journal records it.
#[must_use]
pub fn reject_name(reason: Reject) -> &'static str {
    match reason {
        Reject::NoReference => "no_reference",
        Reject::Collar => "collar",
        Reject::TooLarge => "too_large",
        Reject::PriceRange => "price_range",
        Reject::ValueTooLarge => "value_too_large",
        Reject::ZeroSize => "zero_size",
        Reject::Funds => "funds",
        Reject::SelfTrade => "self_trade",
        Reject::TooManyOpen => "too_many_open",
        Reject::UnknownAccount => "unknown_account",
        Reject::AccountExists => "account_exists",
        Reject::UnknownOrder => "unknown_order",
        Reject::AlreadyFilled => "already_filled",
        Reject::AlreadyCancelled => "already_cancelled",
        Reject::AlreadyExpired => "already_expired",
        Reject::ChangedByFill => "changed_by_fill",
        Reject::FaucetUsed => "faucet_used",
        Reject::OutcomePending => "outcome_pending",
        Reject::Frozen => "frozen",
        Reject::FaucetEmpty => "faucet_empty",
    }
}

fn reject(s: &str) -> Result<Reject, JournalError> {
    REJECTS
        .iter()
        .find(|(_, name)| *name == s)
        .map(|(r, _)| *r)
        .ok_or(JournalError::new("unknown reason", s))
}
