use std::time::Duration;

use fbx_budget::{
    OPTION_EXPIRY_ANCHOR_AGE, OPTION_FIXING_DELAY, OPTION_QUOTE_AGE, OPTION_SAMPLE_PERIOD,
    OPTION_SINGLE_SOURCE_ANCHOR_AGE, OPTION_TERMINAL_ANCHOR_AGE,
};
use serde::{Deserialize, Serialize};

use crate::options::{COVER_SATS, MAX_PRICE_CENTS, positive_decimal};
use crate::{JournalError, OptionFixingFailure, OptionSource, UtcMicros};

const EXACT_USDT: u128 = 1_000_000_000_000;
const EXACT_CENT: u128 = EXACT_USDT / 100;
const WINDOW: usize = 30;
const COVERAGE: u32 = 27;
const GAP: usize = 2;

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

/// One immutable input row in the fixing evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpirySample {
    /// The sample's sequence on the selected generation's ancestry.
    pub record: u64,
    /// The UTC midpoint at which the quotes were selected.
    pub slot: UtcMicros,
    /// Coinbase and OKX observations in that order.
    pub sources: [OptionSource; 2],
}

impl ExpirySample {
    /// Checks that every quote in the sample is usable at its scheduled midpoint.
    ///
    /// # Errors
    ///
    /// Fails if a quote violates the price or time domain.
    pub fn check(&self) -> Result<(), JournalError> {
        self.mids().map(|_| ())
    }

    /// The usable dual-source index in cents.
    #[must_use]
    pub fn dual_index(&self) -> Option<u128> {
        dual(self.mids().ok()?)
    }

    fn mids(&self) -> Result<[Option<u128>; 2], JournalError> {
        let mid = |source: &OptionSource| {
            let OptionSource::Quote {
                bid,
                ask,
                bid_size_sats,
                ask_size_sats,
                provider_time,
                received_time,
                ..
            } = source
            else {
                return Ok(None);
            };
            let fresh = |time: UtcMicros| {
                self.slot
                    .get()
                    .checked_sub(time.get())
                    .is_some_and(|age| age <= micros(OPTION_QUOTE_AGE))
            };
            let value = exact_price(bid)
                .zip(exact_price(ask))
                .and_then(|(bid, ask)| (bid <= ask).then(|| bid.checked_add(ask)).flatten());
            if !fresh(*provider_time)
                || *received_time > self.slot
                || *bid_size_sats == 0
                || *ask_size_sats == 0
                || value.is_none()
            {
                return Err(JournalError::new("unusable fixing quote", self.record));
            }
            Ok(value)
        };
        Ok([mid(&self.sources[0])?, mid(&self.sources[1])?])
    }
}

fn exact_price(value: &str) -> Option<u128> {
    let (whole, fraction) = positive_decimal(value)?;
    let integral = whole.parse::<u128>().ok()?.checked_mul(EXACT_USDT)?;
    let fractional = if fraction.is_empty() {
        0
    } else {
        let places = 12_u32.checked_sub(u32::try_from(fraction.len()).ok()?)?;
        fraction
            .parse::<u128>()
            .ok()?
            .checked_mul(10_u128.checked_pow(places)?)?
    };
    integral.checked_add(fractional)
}

fn dual([first, second]: [Option<u128>; 2]) -> Option<u128> {
    let (first, second) = (first?, second?);
    if first.abs_diff(second).checked_mul(200)? > first.min(second) {
        return None;
    }
    let cents = first
        .checked_add(second)?
        .checked_div(EXACT_CENT.checked_mul(4)?)?;
    (1..=MAX_PRICE_CENTS).contains(&cents).then_some(cents)
}

#[derive(Debug, Clone, Copy)]
struct Anchor {
    record: u64,
    slot: u64,
    cents: u128,
}

impl Anchor {
    fn fresh(self, instant: u64, bound: Duration) -> bool {
        instant
            .checked_sub(self.slot)
            .is_some_and(|age| age <= micros(bound))
    }
}

#[derive(Debug, Clone, Copy)]
struct Slot {
    record: u64,
    at: u64,
    dual: Option<u128>,
    single: Option<u128>,
    anchor: Anchor,
}

fn single(mids: [Option<u128>; 2], at: u64, anchor: Anchor) -> Option<u128> {
    if !anchor.fresh(at, OPTION_SINGLE_SOURCE_ANCHOR_AGE) {
        return None;
    }
    let exact_anchor = anchor.cents.checked_mul(EXACT_CENT.checked_mul(2)?)?;
    let distance = |mid: &u128| mid.abs_diff(exact_anchor);
    let selected = mids.into_iter().flatten().min_by_key(distance)?;
    if distance(&selected).checked_mul(50)? > exact_anchor {
        return None;
    }
    let cents = selected.checked_div(EXACT_CENT.checked_mul(2)?)?;
    (1..=MAX_PRICE_CENTS).contains(&cents).then_some(cents)
}

fn slots(samples: &[ExpirySample]) -> Result<Vec<Slot>, JournalError> {
    let period = micros(OPTION_SAMPLE_PERIOD);
    let mut previous: Option<&ExpirySample> = None;
    let mut anchor = None;
    let mut slots = Vec::new();
    for sample in samples {
        let at = sample.slot.get();
        if at.checked_rem(period) != period.checked_div(2)
            || previous.is_some_and(|p| {
                p.slot.get().checked_add(period) != Some(at) || p.record >= sample.record
            })
        {
            return Err(JournalError::new(
                "missing or unordered fixing slot",
                sample.record,
            ));
        }
        let mids = sample.mids()?;
        let dual = dual(mids);
        if let Some(cents) = dual {
            anchor = Some(Anchor {
                record: sample.record,
                slot: at,
                cents,
            });
        }
        if let Some(anchor) = anchor {
            slots.push(Slot {
                record: sample.record,
                at,
                dual,
                single: dual.or_else(|| single(mids, at, anchor)),
                anchor,
            });
        }
        previous = Some(sample);
    }
    Ok(slots)
}

fn mean(
    window: &[Slot],
    price: impl Fn(&Slot) -> Option<u128>,
) -> Result<(u128, u32), OptionFixingFailure> {
    let mut sum = 0_u128;
    let mut valid = 0_u32;
    let mut gap = 0_usize;
    let mut longest = 0_usize;
    for (i, slot) in window.iter().enumerate() {
        if let Some(cents) = price(slot) {
            sum = sum.saturating_add(cents);
            valid |= 1_u32
                .checked_shl(u32::try_from(i).unwrap_or(u32::MAX))
                .unwrap_or(0);
            gap = 0;
        } else {
            gap = gap.saturating_add(1);
            longest = longest.max(gap);
        }
    }
    if valid.count_ones() < COVERAGE {
        return Err(OptionFixingFailure::Coverage);
    }
    if longest > GAP {
        return Err(OptionFixingFailure::Gap);
    }
    Ok((
        sum.checked_div(u128::from(valid.count_ones())).unwrap_or(0),
        valid,
    ))
}

/// The first winning evaluation of the S1 fixing ladder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionFix {
    /// The minute that won, irrespective of commit time.
    pub evaluated_at: UtcMicros,
    /// The winning ladder step.
    pub step: u8,
    /// The price in cents per BTC.
    pub price_cents: u128,
    /// The oldest slot of the winning window occupies bit zero.
    pub valid_slots: u32,
    /// The earlier ladder steps' failures in order.
    pub earlier_failures: Vec<OptionFixingFailure>,
    /// The listing, pre-window anchor and midpoint record numbers.
    pub evidence: Vec<u64>,
}

/// Calculates the first due fixing from immutable slots, even on a late restart.
///
/// The samples begin with the listing sample or an earlier anchor and include every midpoint
/// through the last available one. A missing tail remains pending until the writer records it.
///
/// # Errors
///
/// Fails for malformed or nonconsecutive evidence.
pub fn option_fixing(
    expiry: UtcMicros,
    listing: u64,
    samples: &[ExpirySample],
    now: UtcMicros,
) -> Result<Option<OptionFix>, JournalError> {
    use OptionFixingFailure::{Anchor, Deadline, Disabled};

    let period = micros(OPTION_SAMPLE_PERIOD);
    let initial = expiry.get();
    let last = initial
        .saturating_add(micros(OPTION_FIXING_DELAY))
        .min(now.get());
    let slots = slots(samples)?;
    let window_after = slots.partition_point(|slot| slot.at < initial);
    let Some(start) = window_after.checked_sub(WINDOW) else {
        return Ok(None);
    };
    let before = start.checked_sub(1).and_then(|i| slots.get(i));
    let mut earlier_failures = Vec::new();
    for (index, window) in slots[start..].windows(WINDOW).enumerate() {
        let Some(slot) = window.last() else {
            break;
        };
        let evaluation = slot.at.saturating_add(period / 2);
        if evaluation > last {
            break;
        }
        let mut decision = None;
        if index == 0 {
            match mean(window, |slot| slot.dual) {
                Ok(pair) => decision = Some((1, pair)),
                Err(reason) => {
                    earlier_failures.push(reason);
                    match mean(window, |slot| slot.single) {
                        Ok(pair) => decision = Some((2, pair)),
                        Err(reason) => {
                            earlier_failures.extend([reason, Disabled]);
                            if slot.anchor.fresh(evaluation, OPTION_EXPIRY_ANCHOR_AGE) {
                                decision = Some((4, (slot.anchor.cents, 0)));
                            } else {
                                earlier_failures.extend([Anchor, Disabled]);
                            }
                        }
                    }
                }
            }
        } else if let Ok(pair) = mean(window, |slot| slot.dual) {
            decision = Some((6, pair));
        }
        if decision.is_none()
            && (!slot.anchor.fresh(evaluation, OPTION_TERMINAL_ANCHOR_AGE)
                || evaluation == initial.saturating_add(micros(OPTION_FIXING_DELAY)))
        {
            earlier_failures.push(Deadline);
            decision = Some((7, (slot.anchor.cents, 0)));
        }
        if let Some((step, (price_cents, valid_slots))) = decision {
            let mut evidence = vec![listing];
            evidence.extend(before.map(|slot| slot.anchor.record));
            evidence.extend(
                slots[start..]
                    .iter()
                    .take_while(|slot| slot.at < evaluation)
                    .map(|slot| slot.record),
            );
            evidence.sort_unstable();
            evidence.dedup();
            return Ok(Some(OptionFix {
                evaluated_at: UtcMicros::new(evaluation),
                step,
                price_cents,
                valid_slots,
                earlier_failures,
                evidence,
            }));
        }
    }
    Ok(None)
}

/// The cash and BTC legs for one paired long and covered short contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverPayment {
    /// The obligation in micro-USDT at the fixing.
    pub payout_micros: u128,
    /// Micro-USDT transferred from the settlement house to the holder.
    pub long_cash: u128,
    /// Satoshis transferred from cover to the holder.
    pub long_sats: u128,
    /// Satoshis transferred from cover to the settlement house.
    pub house_sats: u128,
    /// Satoshis released to the short from cover.
    pub release_sats: u128,
}

/// Calculates one covered call payment given the cash still available in allocation order.
///
/// Returns `None` for a strike or fixing outside the S1 arithmetic domain.
#[must_use]
pub fn covered_call_payment(
    strike_cents: u128,
    fixing_cents: u128,
    cash_available: u128,
) -> Option<CoverPayment> {
    let domain = 1..=MAX_PRICE_CENTS;
    if !domain.contains(&strike_cents) || !domain.contains(&fixing_cents) {
        return None;
    }
    let payout_micros = fixing_cents.saturating_sub(strike_cents).checked_mul(10)?;
    let total_sats = payout_micros.checked_mul(10_000)?.div_ceil(fixing_cents);
    let long_cash = cash_available.min(payout_micros);
    let house_sats = if long_cash == payout_micros {
        total_sats
    } else {
        long_cash.checked_mul(10_000)?.checked_div(fixing_cents)?
    };
    Some(CoverPayment {
        payout_micros,
        long_cash,
        long_sats: total_sats.checked_sub(house_sats)?,
        house_sats,
        release_sats: COVER_SATS.checked_sub(total_sats)?,
    })
}
