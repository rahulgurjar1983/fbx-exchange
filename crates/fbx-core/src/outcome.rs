use std::collections::{BTreeMap, BTreeSet};

use crate::allocate::allocate;
use crate::error::ClearError;
use crate::price::{clearing_price, resting_improvement};
use crate::rotation::Rotation;
use crate::types::{AccountId, BatchId, Lots, Order, OrderId, Price, Side};

/// The price collar: a clearing price further than this from the reference holds the batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Collar {
    basis_points: u64,
}

impl Collar {
    /// The spec 1 collar, 10% either side of the reference.
    pub const TEN_PERCENT: Self = Self { basis_points: 1000 };

    /// A collar of `basis_points` hundredths of a percent either side of the reference.
    #[must_use]
    pub const fn from_basis_points(basis_points: u64) -> Self {
        Self { basis_points }
    }

    /// The collar's width either side of the reference, in hundredths of a percent.
    #[must_use]
    pub const fn basis_points(self) -> u64 {
        self.basis_points
    }

    /// The highest buy price and the lowest sell price an order may have at `reference`: the
    /// edges of the acceptance check in whole ticks, `⌊r × (10,000 + bp) / 10,000⌋` and
    /// `⌈r × (10,000 − bp) / 10,000⌉`. `None` for a collar over 100%, where the engine refuses
    /// every sell, and when a bound does not fit a price.
    #[must_use]
    pub fn accepted(self, reference: Price) -> Option<(Price, Price)> {
        let r = u128::from(reference.ticks());
        let bp = u128::from(self.basis_points);
        let up = r
            .checked_mul(10_000u128.checked_add(bp)?)?
            .checked_div(10_000)?;
        let down = r.checked_mul(10_000u128.checked_sub(bp)?)?.div_ceil(10_000);
        Some((
            Price::new(u64::try_from(up).ok()?),
            Price::new(u64::try_from(down).ok()?),
        ))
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

/// Which text of rule 9 step 2 prices a batch (spec 1 rule 9, rule version 1, 2 or 3).
///
/// The rule comes from the batch's rule version, which the journal records in its seal; the core
/// never picks it from the clock, a flag or a release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriceRule {
    /// Rule versions 1 and 2: when resting orders fill, the aggressive side's limit sets the price.
    AggressorLimit,
    /// Rule version 3: the aggressive side pays the best competing offer it beat.
    SecondPrice,
}

impl PriceRule {
    /// The rule a batch of `version` is priced by: rule version 3 is the second price, every other
    /// version the aggressor's limit.
    #[must_use]
    pub const fn for_version(version: u32) -> Self {
        if version == 3 {
            Self::SecondPrice
        } else {
            Self::AggressorLimit
        }
    }
}

/// The sealed state the core clears.
#[derive(Debug, Clone, Copy)]
pub struct Batch<'a> {
    /// Every open order at the seal, in any order.
    pub orders: &'a [Order],
    /// The batch being cleared. Orders from earlier batches are resting (passive).
    pub current: BatchId,
    /// The reference price frozen at the seal, or `None` if there was none.
    pub reference: Option<Price>,
    /// The rotation state at the seal.
    pub rotation: &'a Rotation,
    /// The collar around the reference.
    pub collar: Collar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
/// Why a batch ended in a hold instead of a clear.
pub enum HoldReason {
    /// The clearing price was outside the collar.
    Collar,
    /// There was no reference price at the seal.
    NoReference,
}

/// A batch that traded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clear {
    /// The one price every fill in the batch trades at.
    pub price: Price,
    /// The lots traded on each side.
    pub volume: Lots,
    /// The lots filled per order; an order that did not fill is absent.
    pub fills: BTreeMap<OrderId, Lots>,
    /// Accounts that won a tied lot in this clear (rule 11).
    ///
    /// An account is here if, in the final allocation of either side, it got a left-over lot
    /// while another account in the same price-and-batch group, with exactly the same
    /// remainder, did not. Allocations tried while choosing the price add nobody.
    pub tie_winners: BTreeSet<AccountId>,
    /// Ticks times lots of improvement that resting orders received (rule 9 step 2).
    pub resting_improvement: u128,
}

impl Clear {
    /// The lots filled for an order, zero if it did not fill.
    #[must_use]
    pub fn fill(&self, id: OrderId) -> Lots {
        self.fills.get(&id).copied().unwrap_or(Lots::new(0))
    }
}

/// The outcome of one batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The batch traded.
    Clear(Clear),
    /// No buy and sell crossed, so nothing traded.
    NoTrade,
    /// The batch was held and nothing traded.
    Hold(HoldReason),
}

fn validate(orders: &[Order]) -> Result<(), ClearError> {
    if u32::try_from(orders.len()).is_err() {
        return Err(ClearError::invalid_batch("2^32 or more orders"));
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

/// Clears one batch: sets the price, then fills orders on both sides.
///
/// The price takes the largest volume, then the most improvement for resting orders, then the
/// Xetra auction steps (rule 9). Fills go by price, then batch, then pro-rata by account
/// (rules 8 and 10).
///
/// # Examples
///
/// The rule 9 example, reference 100. A new buy and a new sell clear at the reference. Add one
/// resting sell lot from the same seller and the batch clears at the buyer's limit: the
/// seller gets the higher price on its new lots too, and its resting lot keeps 3 ticks of
/// improvement.
///
/// ```
/// use fbx_core::{
///     AccountId, Batch, BatchId, Collar, Lots, Order, OrderId, Outcome, Price, Rotation, Seq,
///     Side, clear,
/// };
///
/// let (buyer, seller) = (AccountId::new(1), AccountId::new(2));
/// let order = |id: u128, account, side, price, lots, batch| Order {
///     id: OrderId::new(id),
///     account,
///     side,
///     price: Price::new(price),
///     lots: Lots::new(lots),
///     batch: BatchId::new(batch),
///     seq: Seq::new(u64::try_from(id).unwrap()),
/// };
/// let mut rotation = Rotation::new();
/// rotation.open(buyer, BatchId::new(0));
/// rotation.open(seller, BatchId::new(0));
/// let run = |orders: &[Order]| {
///     let batch = Batch {
///         orders,
///         current: BatchId::new(2),
///         reference: Some(Price::new(100)),
///         rotation: &rotation,
///         collar: Collar::TEN_PERCENT,
///     };
///     match clear(&batch) {
///         Ok(Outcome::Clear(c)) => c,
///         other => panic!("expected a clear, got {other:?}"),
///     }
/// };
///
/// let buy = order(1, buyer, Side::Buy, 101, 5, 2);
/// let new_sell = order(2, seller, Side::Sell, 99, 5, 2);
/// let resting_sell = order(3, seller, Side::Sell, 98, 1, 1);
///
/// let without = run(&[buy, new_sell]);
/// assert_eq!(without.price, Price::new(100));
/// assert_eq!(without.fill(new_sell.id), Lots::new(5));
/// assert_eq!(without.resting_improvement, 0);
///
/// let with = run(&[buy, new_sell, resting_sell]);
/// assert_eq!(with.price, Price::new(101));
/// assert_eq!(with.volume, Lots::new(5));
/// assert_eq!(with.fill(buy.id), Lots::new(5));
/// assert_eq!(with.fill(resting_sell.id), Lots::new(1));
/// assert_eq!(with.fill(new_sell.id), Lots::new(4));
/// assert_eq!(with.resting_improvement, 3);
/// ```
///
/// # Errors
///
/// Returns a [`ClearError`] if the batch breaks an input limit, if a group shared pro-rata
/// (while choosing the price or allocating) holds an account with no rotation number, or if a
/// checked sum, product or conversion overflows. Input limits are checked first; the other
/// two can come before a collar hold is found.
///
/// # Panics
///
/// Panics only if the rule 9 step 5 range is empty, which cannot happen because `D − S`
/// never rises as the price rises.
pub fn clear(batch: &Batch<'_>) -> Result<Outcome, ClearError> {
    clear_under(batch, PriceRule::AggressorLimit)
}

/// Clears one batch as [`clear`] does, under the step 2 text of `rule`.
///
/// [`PriceRule::AggressorLimit`] is [`clear`] exactly. [`PriceRule::SecondPrice`] changes only
/// the price of a batch whose resting orders fill on one side; volume, fills and rotation are the
/// same.
///
/// # Errors
///
/// As [`clear`].
///
/// # Panics
///
/// As [`clear`].
pub fn clear_under(batch: &Batch<'_>, rule: PriceRule) -> Result<Outcome, ClearError> {
    validate(batch.orders)?;
    let Some(reference) = batch.reference else {
        return Ok(Outcome::Hold(HoldReason::NoReference));
    };
    let Some((price, volume)) =
        clearing_price(batch.orders, batch.current, reference, batch.rotation, rule)?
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
