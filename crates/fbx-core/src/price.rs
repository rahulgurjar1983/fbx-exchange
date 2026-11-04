use std::collections::{BTreeMap, BTreeSet};

use crate::allocate::{allocate, to_lots};
use crate::error::ClearError;
use crate::rotation::Rotation;
use crate::types::{BatchId, Lots, Order, Price, Side};

struct Row {
    price: Price,
    volume: u128,
    surplus: i128,
}

fn signed(n: u128) -> Result<i128, ClearError> {
    i128::try_from(n).ok().ok_or(ClearError::overflow())
}

fn level_totals(orders: &[Order], side: Side) -> Result<BTreeMap<Price, u128>, ClearError> {
    let mut levels: BTreeMap<Price, u128> = BTreeMap::new();
    for o in orders.iter().filter(|o| o.side == side) {
        let level = levels.entry(o.price).or_insert(0);
        *level = level
            .checked_add(u128::from(o.lots.get()))
            .ok_or(ClearError::overflow())?;
    }
    Ok(levels)
}

fn depth(orders: &[Order]) -> Result<Vec<(Price, u128, u128)>, ClearError> {
    let buys = level_totals(orders, Side::Buy)?;
    let sells = level_totals(orders, Side::Sell)?;
    let candidates: BTreeSet<Price> = buys.keys().chain(sells.keys()).copied().collect();
    let mut demand = Vec::with_capacity(candidates.len());
    let mut sum = 0_u128;
    let mut levels = buys.iter().rev().peekable();
    for price in candidates.iter().rev() {
        while let Some((_, lots)) = levels.next_if(|(p, _)| *p >= price) {
            sum = sum.checked_add(*lots).ok_or(ClearError::overflow())?;
        }
        demand.push(sum);
    }
    demand.reverse();
    let mut points = Vec::with_capacity(candidates.len());
    let mut supply = 0_u128;
    let mut levels = sells.iter().peekable();
    for (price, demand) in candidates.iter().zip(demand) {
        while let Some((_, lots)) = levels.next_if(|(p, _)| *p <= price) {
            supply = supply.checked_add(*lots).ok_or(ClearError::overflow())?;
        }
        points.push((*price, demand, supply));
    }
    Ok(points)
}

fn rows(orders: &[Order]) -> Result<Vec<Row>, ClearError> {
    depth(orders)?
        .into_iter()
        .map(|(price, demand, supply)| {
            Ok(Row {
                price,
                volume: demand.min(supply),
                surplus: signed(demand)?
                    .checked_sub(signed(supply)?)
                    .ok_or(ClearError::overflow())?,
            })
        })
        .collect()
}

/// The two public curves of a batch (rules 9 and 13).
///
/// At every limit price in the batch, in rising order: `D(p)`, the total size of buys with
/// limit at or above `p`, and `S(p)`, the total size of sells with limit at or below `p`.
///
/// # Errors
///
/// Fails if a total overflows.
pub fn curves(orders: &[Order]) -> Result<Vec<(Price, Lots, Lots)>, ClearError> {
    depth(orders)?
        .into_iter()
        .map(|(price, demand, supply)| Ok((price, to_lots(demand)?, to_lots(supply)?)))
        .collect()
}

pub(crate) fn resting_improvement(
    orders: &[Order],
    current: BatchId,
    price: Price,
    volume: Lots,
    rotation: &Rotation,
) -> Result<u128, ClearError> {
    let buys = allocate(orders, Side::Buy, price, volume, rotation)?;
    let sells = allocate(orders, Side::Sell, price, volume, rotation)?;
    let mut total = 0_u128;
    for o in orders.iter().filter(|o| o.batch < current) {
        let fills = match o.side {
            Side::Buy => &buys.fills,
            Side::Sell => &sells.fills,
        };
        let Some(filled) = fills.get(&o.id) else {
            continue;
        };
        let per_lot = o.price.ticks().abs_diff(price.ticks());
        let gain = u128::from(per_lot)
            .checked_mul(u128::from(filled.get()))
            .ok_or(ClearError::overflow())?;
        total = total.checked_add(gain).ok_or(ClearError::overflow())?;
    }
    Ok(total)
}

pub(crate) fn clearing_price(
    orders: &[Order],
    current: BatchId,
    reference: Price,
    rotation: &Rotation,
) -> Result<Option<(Price, Lots)>, ClearError> {
    let rows = rows(orders)?;
    let vmax = rows.iter().map(|r| r.volume).max().unwrap_or(0);
    if vmax == 0 {
        return Ok(None);
    }
    let volume = to_lots(vmax)?;
    let mut rows: Vec<Row> = rows.into_iter().filter(|r| r.volume == vmax).collect();
    let gains = rows
        .iter()
        .map(|r| resting_improvement(orders, current, r.price, volume, rotation))
        .collect::<Result<Vec<u128>, ClearError>>()?;
    let best = gains.iter().copied().max().unwrap_or(0);
    if best > 0 {
        rows = rows
            .into_iter()
            .zip(gains)
            .filter_map(|(r, g)| (g == best).then_some(r))
            .collect();
        if let [only] = rows.as_slice() {
            return Ok(Some((only.price, volume)));
        }
    }
    let least = rows
        .iter()
        .map(|r| r.surplus.unsigned_abs())
        .min()
        .unwrap_or(0);
    rows.retain(|r| r.surplus.unsigned_abs() == least);
    let lowest = rows.iter().map(|r| r.price).min();
    let highest = rows.iter().map(|r| r.price).max();
    let (Some(lowest), Some(highest)) = (lowest, highest) else {
        return Ok(None);
    };
    if rows.iter().all(|r| r.surplus > 0) {
        return Ok(Some((highest, volume)));
    }
    if rows.iter().all(|r| r.surplus < 0) {
        return Ok(Some((lowest, volume)));
    }
    let buy_side = rows.iter().filter(|r| r.surplus > 0).map(|r| r.price).max();
    let sell_side = rows.iter().filter(|r| r.surplus < 0).map(|r| r.price).min();
    let (lo, hi) = match (buy_side, sell_side) {
        (Some(lo), Some(hi)) => (lo, hi),
        _ => (lowest, highest),
    };
    assert!(lo <= hi, "rule 9 step 5 range is empty: {lo:?} > {hi:?}");
    Ok(Some((reference.clamp(lo, hi), volume)))
}
