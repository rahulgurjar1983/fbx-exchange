use std::collections::{BTreeMap, BTreeSet};

use crate::allocate::allocate;
use crate::error::ClearError;
use crate::price::{clearing_price, resting_improvement};
use crate::rotation::Rotation;
use crate::types::{AccountId, BatchId, Lots, Order, OrderId, Price, Side};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Collar {
    basis_points: u64,
}

impl Collar {
    pub const TEN_PERCENT: Self = Self { basis_points: 1000 };

    #[must_use]
    pub const fn from_basis_points(basis_points: u64) -> Self {
        Self { basis_points }
    }

    fn exceeded(self, price: Price, reference: Price) -> Result<bool, ClearError> {
        let distance = u128::from(price.ticks().abs_diff(reference.ticks()))
            .checked_mul(10_000)
            .ok_or(ClearError::overflow())?;
        let allowed = u128::from(self.basis_points)
            .checked_mul(u128::from(reference.ticks()))
            .ok_or(ClearError::overflow())?;
        Ok(distance > allowed)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Batch<'a> {
    pub orders: &'a [Order],
    pub current: BatchId,
    pub reference: Option<Price>,
    pub rotation: &'a Rotation,
    pub collar: Collar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldReason {
    Collar,
    NoReference,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clear {
    pub price: Price,
    pub volume: Lots,
    pub fills: BTreeMap<OrderId, Lots>,
    pub tie_winners: BTreeSet<AccountId>,
    pub resting_improvement: u128,
}

impl Clear {
    #[must_use]
    pub fn fill(&self, id: OrderId) -> Lots {
        self.fills.get(&id).copied().unwrap_or(Lots::new(0))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Clear(Clear),
    NoTrade,
    Hold(HoldReason),
}

fn validate(orders: &[Order]) -> Result<(), ClearError> {
    if u32::try_from(orders.len()).is_err() {
        return Err(ClearError::invalid_batch("more than 2^32 orders"));
    }
    let mut ids = BTreeSet::new();
    for o in orders {
        if o.lots.get() == 0 {
            return Err(ClearError::invalid_batch("an order has zero lots"));
        }
        if o.lots > Order::MAX_LOTS {
            return Err(ClearError::invalid_batch("an order is above 1,000 BTC"));
        }
        if !ids.insert(o.id) {
            return Err(ClearError::invalid_batch("two orders share an id"));
        }
    }
    Ok(())
}

pub fn clear(batch: &Batch<'_>) -> Result<Outcome, ClearError> {
    validate(batch.orders)?;
    let Some(reference) = batch.reference else {
        return Ok(Outcome::Hold(HoldReason::NoReference));
    };
    let Some((price, volume)) =
        clearing_price(batch.orders, batch.current, reference, batch.rotation)?
    else {
        return Ok(Outcome::NoTrade);
    };
    if batch.collar.exceeded(price, reference)? {
        return Ok(Outcome::Hold(HoldReason::Collar));
    }
    let improvement =
        resting_improvement(batch.orders, batch.current, price, volume, batch.rotation)?;
    let mut buys = allocate(batch.orders, Side::Buy, price, volume, batch.rotation)?;
    let sells = allocate(batch.orders, Side::Sell, price, volume, batch.rotation)?;
    buys.fills.extend(sells.fills);
    buys.tie_winners.extend(sells.tie_winners);
    Ok(Outcome::Clear(Clear {
        price,
        volume,
        fills: buys.fills,
        tie_winners: buys.tie_winners,
        resting_improvement: improvement,
    }))
}
