use std::collections::{BTreeMap, BTreeSet};

use fbx_core::{
    AccountId, Batch, BatchId, Clear, Collar, Lots, Order, OrderId, Outcome, Price, Rotation, Seq,
    Side, clear,
};

#[must_use]
pub fn name_id(name: &str) -> u128 {
    let mut bytes = [0_u8; 16];
    bytes[..name.len()].copy_from_slice(name.as_bytes());
    u128::from_be_bytes(bytes)
}

#[must_use]
pub fn side(code: &str) -> Side {
    match code {
        "B" => Side::Buy,
        "S" => Side::Sell,
        other => panic!("unknown side {other}"),
    }
}

#[must_use]
pub fn order(
    code: &str,
    lots: u64,
    price: u64,
    batch: u64,
    id: &str,
    account: &str,
    seq: u64,
) -> Order {
    Order {
        id: OrderId::new(name_id(id)),
        account: AccountId::new(name_id(account)),
        side: side(code),
        price: Price::new(price),
        lots: Lots::new(lots),
        batch: BatchId::new(batch),
        seq: Seq::new(seq),
    }
}

#[must_use]
pub fn opened_at_zero(orders: &[Order]) -> Rotation {
    let mut rotation = Rotation::new();
    for o in orders {
        rotation.open(o.account, BatchId::new(0));
    }
    rotation
}

#[must_use]
pub fn rotation_of(entries: &[(&str, u64)]) -> Rotation {
    let mut rotation = Rotation::new();
    for (account, batch) in entries {
        rotation.open(AccountId::new(name_id(account)), BatchId::new(*batch));
    }
    rotation
}

#[must_use]
pub fn batch<'a>(
    orders: &'a [Order],
    current: u64,
    reference: u64,
    rotation: &'a Rotation,
) -> Batch<'a> {
    Batch {
        orders,
        current: BatchId::new(current),
        reference: Some(Price::new(reference)),
        rotation,
        collar: Collar::TEN_PERCENT,
    }
}

#[must_use]
pub fn run(orders: &[Order], current: u64, reference: u64, rotation: &Rotation) -> Outcome {
    clear(&batch(orders, current, reference, rotation)).expect("clear succeeds")
}

#[must_use]
pub fn cleared(outcome: &Outcome) -> &Clear {
    match outcome {
        Outcome::Clear(c) => c,
        other => panic!("expected a clear, got {other:?}"),
    }
}

#[must_use]
pub fn fill(outcome: &Outcome, id: &str) -> u64 {
    match outcome {
        Outcome::Clear(c) => c.fill(OrderId::new(name_id(id))).get(),
        _ => 0,
    }
}

#[must_use]
pub fn winners(outcome: &Outcome) -> BTreeSet<AccountId> {
    match outcome {
        Outcome::Clear(c) => c.tie_winners.clone(),
        _ => BTreeSet::new(),
    }
}

pub fn check_invariants(orders: &[Order], outcome: &Outcome) {
    let Outcome::Clear(c) = outcome else {
        if matches!(outcome, Outcome::NoTrade) {
            let best_buy = orders
                .iter()
                .filter(|o| o.side == Side::Buy)
                .map(|o| o.price)
                .max();
            let best_sell = orders
                .iter()
                .filter(|o| o.side == Side::Sell)
                .map(|o| o.price)
                .min();
            if let (Some(buy), Some(sell)) = (best_buy, best_sell) {
                assert!(
                    buy < sell,
                    "no-trade although a buy at {buy:?} crosses a sell at {sell:?}"
                );
            }
        }
        return;
    };
    let p = c.price.ticks();
    let mut bought = 0_u64;
    let mut sold = 0_u64;
    let filled: BTreeMap<OrderId, u64> =
        orders.iter().map(|o| (o.id, c.fill(o.id).get())).collect();
    for o in orders {
        let f = filled[&o.id];
        assert!(f <= o.lots.get(), "fill above size for {o:?}");
        if f > 0 {
            match o.side {
                Side::Buy => assert!(o.price.ticks() >= p, "buy filled below its limit: {o:?}"),
                Side::Sell => assert!(o.price.ticks() <= p, "sell filled above its limit: {o:?}"),
            }
        }
        match o.side {
            Side::Buy => bought += f,
            Side::Sell => sold += f,
        }
    }
    assert_eq!(bought, c.volume.get(), "bought equals V");
    assert_eq!(sold, c.volume.get(), "sold equals V");
    for a in orders {
        for b in orders {
            if a.id == b.id || a.side != b.side {
                continue;
            }
            let better_price = match a.side {
                Side::Buy => a.price > b.price,
                Side::Sell => a.price < b.price,
            };
            let better = better_price || (a.price == b.price && a.batch < b.batch);
            if better && filled[&b.id] > 0 {
                assert_eq!(
                    filled[&a.id],
                    a.lots.get(),
                    "{a:?} outranks {b:?} but is not full"
                );
            }
        }
    }
}
