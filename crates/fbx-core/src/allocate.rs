use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use crate::error::ClearError;
use crate::rotation::Rotation;
use crate::types::{AccountId, BatchId, Lots, Order, OrderId, Price, Side};

#[derive(Debug, Default)]
pub(crate) struct Allocation {
    pub fills: BTreeMap<OrderId, Lots>,
    pub tie_winners: BTreeSet<AccountId>,
}

struct Share {
    account: AccountId,
    lots: u128,
    remainder: u128,
    rotation: BatchId,
}

fn priority(side: Side, a: &Order, b: &Order) -> Ordering {
    let by_price = match side {
        Side::Buy => b.price.cmp(&a.price),
        Side::Sell => a.price.cmp(&b.price),
    };
    by_price.then(a.batch.cmp(&b.batch))
}

pub(crate) fn total_lots<'a>(
    orders: impl IntoIterator<Item = &'a Order>,
) -> Result<u128, ClearError> {
    orders.into_iter().try_fold(0_u128, |sum, o| {
        sum.checked_add(u128::from(o.lots.get()))
            .ok_or(ClearError::overflow())
    })
}

pub(crate) fn to_lots(n: u128) -> Result<Lots, ClearError> {
    u64::try_from(n)
        .ok()
        .map(Lots::new)
        .ok_or(ClearError::overflow())
}

pub(crate) fn allocate(
    orders: &[Order],
    side: Side,
    price: Price,
    volume: Lots,
    rotation: &Rotation,
) -> Result<Allocation, ClearError> {
    let mut eligible: Vec<&Order> = orders
        .iter()
        .filter(|o| o.side == side && o.eligible(price))
        .collect();
    eligible.sort_by(|a, b| priority(side, a, b).then(a.id.cmp(&b.id)));
    let mut out = Allocation::default();
    let mut left = u128::from(volume.get());
    for group in eligible.chunk_by(|a, b| priority(side, a, b) == Ordering::Equal) {
        if left == 0 {
            break;
        }
        let total = total_lots(group.iter().copied())?;
        if total <= left {
            for o in group {
                out.fills.insert(o.id, o.lots);
            }
            left = left.checked_sub(total).ok_or(ClearError::overflow())?;
            continue;
        }
        share_partial_group(group, left, total, rotation, &mut out)?;
        break;
    }
    Ok(out)
}

fn share_partial_group(
    group: &[&Order],
    left: u128,
    total: u128,
    rotation: &Rotation,
    out: &mut Allocation,
) -> Result<(), ClearError> {
    let mut by_account: BTreeMap<AccountId, Vec<&Order>> = BTreeMap::new();
    for o in group {
        by_account.entry(o.account).or_default().push(o);
    }
    let mut shares = Vec::with_capacity(by_account.len());
    let mut given = 0_u128;
    for (account, own) in &by_account {
        let size = total_lots(own.iter().copied())?;
        let numerator = left.checked_mul(size).ok_or(ClearError::overflow())?;
        let lots = numerator.checked_div(total).ok_or(ClearError::overflow())?;
        let remainder = numerator.checked_rem(total).ok_or(ClearError::overflow())?;
        given = given.checked_add(lots).ok_or(ClearError::overflow())?;
        shares.push(Share {
            account: *account,
            lots,
            remainder,
            rotation: rotation.number(*account)?,
        });
    }
    let spare = usize::try_from(left.checked_sub(given).ok_or(ClearError::overflow())?)
        .ok()
        .ok_or(ClearError::overflow())?;
    shares.sort_by(|a, b| {
        b.remainder
            .cmp(&a.remainder)
            .then(a.rotation.cmp(&b.rotation))
            .then(a.account.cmp(&b.account))
    });
    let cut = spare.min(shares.len());
    let missed: Vec<u128> = shares.iter().skip(cut).map(|m| m.remainder).collect();
    for share in shares.iter_mut().take(cut) {
        share.lots = share.lots.checked_add(1).ok_or(ClearError::overflow())?;
        if missed.contains(&share.remainder) {
            out.tie_winners.insert(share.account);
        }
    }
    for share in &shares {
        let mut own = by_account[&share.account].clone();
        own.sort_by_key(|o| (o.seq, o.id));
        let mut n = share.lots;
        for o in own {
            let take = n.min(u128::from(o.lots.get()));
            if take > 0 {
                out.fills.insert(o.id, to_lots(take)?);
            }
            n = n.checked_sub(take).ok_or(ClearError::overflow())?;
        }
    }
    Ok(())
}
