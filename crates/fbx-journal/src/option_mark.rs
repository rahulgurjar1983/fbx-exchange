use fbx_budget::{OPTION_MODEL_YEAR, OPTION_SAMPLE_PERIOD, OPTION_TERMINAL_ANCHOR_AGE};
use puremp::{Float, Int, RoundingMode};

use crate::options::MAX_PRICE_CENTS;
use crate::{ExpirySample, UtcMicros};

const PRECISION: u64 = 128;
const NEAREST: RoundingMode = RoundingMode::Nearest;
const PPM: u64 = 1_000_000;

/// Option mark and collar under model version 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionMark {
    /// The annual volatility in parts per million.
    pub volatility_ppm: u32,
    /// The rounded call mark in premium ticks.
    pub mark_ticks: u128,
    /// The clamped mark for selecting the auction's candidate.
    pub reference_ticks: u128,
    /// Inclusive low and high clearing ticks.
    pub band_ticks: [u128; 2],
}

fn number(n: u128) -> Float {
    Float::from_int(&Int::from_u128(n), PRECISION, NEAREST)
}

fn nearest_down(value: &Float) -> Option<u128> {
    let whole = value.to_int(RoundingMode::TowardNegative)?.to_u128()?;
    let half = number(1).div(&number(2), PRECISION, NEAREST);
    let boundary = number(whole).add(&half, PRECISION, NEAREST);
    whole.checked_add(u128::from(*value > boundary))
}

fn volatility(slot: UtcMicros, samples: &[ExpirySample]) -> Option<u32> {
    let minute = u64::try_from(OPTION_SAMPLE_PERIOD.as_micros()).ok()?;
    let day = u64::try_from(OPTION_TERMINAL_ANCHOR_AGE.as_micros()).ok()?;
    let first = slot.get().saturating_sub(day);
    let first = samples.partition_point(|sample| sample.slot.get() < first);
    let end = samples.partition_point(|sample| sample.slot > slot);
    let indices: Vec<_> = samples
        .get(first..end)?
        .iter()
        .map(ExpirySample::dual_index)
        .collect();
    let pairs: Vec<_> = indices
        .windows(2)
        .zip(samples[first..end].windows(2))
        .filter_map(|(index, adjacent)| {
            (adjacent[0].slot.get().checked_add(minute) == Some(adjacent[1].slot.get()))
                .then_some(index[0].zip(index[1]))
                .flatten()
        })
        .collect();
    if pairs.len() < 720 {
        return Some(700_000);
    }
    let mut sum = number(0);
    for (past, index) in &pairs {
        let ret = number(*index)
            .div(&number(*past), PRECISION, NEAREST)
            .ln(PRECISION, NEAREST);
        sum = sum.add(&ret.mul(&ret, PRECISION, NEAREST), PRECISION, NEAREST);
    }
    let count = u128::try_from(pairs.len()).ok()?;
    let minutes_per_year = OPTION_MODEL_YEAR
        .as_micros()
        .checked_div(u128::from(minute))?;
    let annualized = sum
        .div(&number(count), PRECISION, NEAREST)
        .mul(&number(minutes_per_year), PRECISION, NEAREST)
        .sqrt(PRECISION, NEAREST);
    let ppm = nearest_down(&annualized.mul(&number(u128::from(PPM)), PRECISION, NEAREST))?;
    u32::try_from(ppm.clamp(300_000, 2_000_000)).ok()
}

/// Prices a version 1 call with the index at its sample midpoint.
///
/// The history includes the current sample and is ordered by midpoint. Returns `None` for
/// a price outside the option domain or an expiry that has already arrived.
#[must_use]
pub fn option_mark(
    expiry: UtcMicros,
    slot: UtcMicros,
    strike: u128,
    index: u128,
    history: &[ExpirySample],
) -> Option<OptionMark> {
    if !(1..=MAX_PRICE_CENTS).contains(&strike) || !(1..=MAX_PRICE_CENTS).contains(&index) {
        return None;
    }
    let left = expiry
        .get()
        .checked_sub(slot.get())
        .filter(|left| *left > 0)?;
    let volatility_ppm = volatility(slot, history)?;
    let spot_price = number(index);
    let strike_price = number(strike);
    let two = number(2);
    let root_two = two.sqrt(PRECISION, NEAREST);
    let time_to_expiry =
        number(u128::from(left)).div(&number(OPTION_MODEL_YEAR.as_micros()), PRECISION, NEAREST);
    let annual_volatility =
        number(u128::from(volatility_ppm)).div(&number(u128::from(PPM)), PRECISION, NEAREST);
    let total_volatility =
        annual_volatility.mul(&time_to_expiry.sqrt(PRECISION, NEAREST), PRECISION, NEAREST);
    let scaled_log_moneyness = spot_price
        .div(&strike_price, PRECISION, NEAREST)
        .ln(PRECISION, NEAREST)
        .div(&total_volatility, PRECISION, NEAREST);
    let half_total_volatility = total_volatility.div(&two, PRECISION, NEAREST);
    let cdf = |z: &Float| {
        let normal = z
            .neg()
            .div(&root_two, PRECISION, NEAREST)
            .checked_erfc(PRECISION, NEAREST)
            .ok()?;
        Some(normal.div(&two, PRECISION, NEAREST))
    };
    let n1 = cdf(&scaled_log_moneyness.add(&half_total_volatility, PRECISION, NEAREST))?;
    let n2 = cdf(&scaled_log_moneyness.sub(&half_total_volatility, PRECISION, NEAREST))?;
    let value = spot_price.mul(&n1, PRECISION, NEAREST).sub(
        &strike_price.mul(&n2, PRECISION, NEAREST),
        PRECISION,
        NEAREST,
    );
    let tick = number(1_000);
    let max = index.div_ceil(1_000);
    let mark_ticks = if value <= number(0) {
        0
    } else {
        nearest_down(&value.div(&tick, PRECISION, NEAREST))?.min(max)
    };
    let reference_ticks = mark_ticks.max(1);
    let width = reference_ticks.div_ceil(4).max(5);
    let band_ticks = [
        reference_ticks.saturating_sub(width).max(1),
        reference_ticks.checked_add(width)?.min(max),
    ];
    Some(OptionMark {
        volatility_ppm,
        mark_ticks,
        reference_ticks,
        band_ticks,
    })
}
