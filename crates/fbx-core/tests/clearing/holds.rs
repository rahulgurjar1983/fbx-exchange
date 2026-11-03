use fbx_core::{Batch, BatchId, Collar, HoldReason, Outcome, Price, clear};

use crate::common::{cleared, opened_at_zero, order, run};

#[test]
fn a_price_more_than_ten_percent_from_the_reference_is_held() {
    let book = vec![
        order("B", 5, 120, 2, "b", "b", 0),
        order("S", 5, 115, 2, "s", "s", 1),
    ];
    assert_eq!(
        run(&book, 2, 100, &opened_at_zero(&book)),
        Outcome::Hold(HoldReason::Collar)
    );
}

#[test]
fn a_price_exactly_ten_percent_from_the_reference_clears() {
    let book = vec![
        order("B", 5, 110, 2, "b", "b", 0),
        order("S", 5, 110, 2, "s", "s", 1),
    ];
    let outcome = run(&book, 2, 100, &opened_at_zero(&book));
    assert_eq!(cleared(&outcome).price.ticks(), 110);
}

#[test]
fn just_over_ten_percent_below_the_reference_is_held() {
    let book = vec![
        order("B", 5, 89, 2, "b", "b", 0),
        order("S", 5, 89, 2, "s", "s", 1),
    ];
    assert_eq!(
        run(&book, 2, 100, &opened_at_zero(&book)),
        Outcome::Hold(HoldReason::Collar)
    );
}

#[test]
fn no_reference_ends_the_batch_in_a_hold() {
    let book = vec![
        order("B", 5, 100, 2, "b", "b", 0),
        order("S", 5, 100, 2, "s", "s", 1),
    ];
    let rotation = opened_at_zero(&book);
    let outcome = clear(&Batch {
        orders: &book,
        current: BatchId::new(2),
        reference: None,
        rotation: &rotation,
        collar: Collar::TEN_PERCENT,
    })
    .expect("clear succeeds");
    assert_eq!(outcome, Outcome::Hold(HoldReason::NoReference));
}

#[test]
fn no_cross_is_a_no_trade_not_a_hold() {
    let book = vec![
        order("B", 5, 99, 2, "b", "b", 0),
        order("S", 5, 130, 2, "s", "s", 1),
    ];
    assert_eq!(run(&book, 2, 100, &opened_at_zero(&book)), Outcome::NoTrade);
}

#[test]
fn the_collar_is_measured_in_basis_points_of_the_reference() {
    let book = vec![
        order("B", 5, 102, 2, "b", "b", 0),
        order("S", 5, 102, 2, "s", "s", 1),
    ];
    let rotation = opened_at_zero(&book);
    let tight = Batch {
        orders: &book,
        current: BatchId::new(2),
        reference: Some(Price::new(100)),
        rotation: &rotation,
        collar: Collar::from_basis_points(100),
    };
    assert_eq!(
        clear(&tight).expect("clear succeeds"),
        Outcome::Hold(HoldReason::Collar)
    );
}
