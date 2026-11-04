use fbx_core::{AccountId, BatchId, Lots, Order, OrderId, Price, Seq, Side, clear};

use crate::common::{batch, check_invariants, cleared, opened_at_zero, order};

fn big(id: u64, side: Side, lots: u64, account: u128) -> Order {
    Order {
        id: OrderId::new(u128::from(id)),
        account: AccountId::new(account),
        side,
        price: Price::new(100),
        lots: Lots::new(lots),
        batch: BatchId::new(2),
        seq: Seq::new(id),
    }
}

#[test]
fn an_order_is_at_most_1000_btc() {
    assert_eq!(Order::MAX_LOTS, Lots::new(10_000_000));
}

#[test]
fn an_order_above_1000_btc_is_refused() {
    let book = vec![big(0, Side::Buy, 10_000_001, 0), big(1, Side::Sell, 1, 1)];
    let rotation = opened_at_zero(&book);
    let err = clear(&batch(&book, 2, 100, &rotation)).expect_err("oversized order");
    assert!(err.is_invalid_batch());
}

#[test]
fn an_order_of_zero_lots_is_refused() {
    let book = vec![big(0, Side::Buy, 0, 0), big(1, Side::Sell, 1, 1)];
    let rotation = opened_at_zero(&book);
    assert!(
        clear(&batch(&book, 2, 100, &rotation))
            .expect_err("empty order")
            .is_invalid_batch()
    );
}

#[test]
fn two_orders_with_one_id_are_refused() {
    let book = vec![
        order("B", 2, 100, 2, "x", "a", 0),
        order("S", 1, 100, 2, "x", "b", 1),
    ];
    let rotation = opened_at_zero(&book);
    assert!(
        clear(&batch(&book, 2, 100, &rotation))
            .expect_err("duplicate id")
            .is_invalid_batch()
    );
}

#[test]
fn a_thousand_largest_orders_clear_without_overflow() {
    let max = Order::MAX_LOTS.get();
    let mut book: Vec<Order> = (0..1000)
        .map(|i| big(i, Side::Sell, max, u128::from(i % 7)))
        .collect();
    book.extend((1000..1501).map(|i| big(i, Side::Buy, max, 9 + u128::from(i % 5))));
    book.push(big(1501, Side::Buy, 3, 20));
    let rotation = opened_at_zero(&book);
    let outcome = clear(&batch(&book, 2, 100, &rotation)).expect("clears within limits");
    assert_eq!(cleared(&outcome).volume.get(), max * 501 + 3);
    check_invariants(&book, &outcome);
}
