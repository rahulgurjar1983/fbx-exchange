use fbx_core::{Lots, Price, Side, curves};

use crate::common::order;

#[test]
fn the_curves_are_demand_and_supply_at_every_limit_price_in_the_batch() {
    let orders = [
        order("B", 10, 105, 2, "b1", "x", 1),
        order("B", 2, 100, 2, "b2", "y", 2),
        order("S", 4, 100, 1, "s1", "z", 3),
        order("S", 3, 99, 2, "s2", "w", 4),
    ];
    assert_eq!(orders[0].side, Side::Buy);
    let point = |p, d, s| (Price::new(p), Lots::new(d), Lots::new(s));
    assert_eq!(
        curves(&orders).expect("curves"),
        vec![point(99, 12, 3), point(100, 12, 7), point(105, 10, 7)]
    );
}

#[test]
fn a_batch_with_no_orders_has_no_curves() {
    assert_eq!(curves(&[]).expect("curves"), vec![]);
}

#[test]
fn one_sided_curves_show_zero_on_the_empty_side() {
    let orders = [order("S", 3, 99, 2, "s", "w", 1)];
    assert_eq!(
        curves(&orders).expect("curves"),
        vec![(Price::new(99), Lots::new(0), Lots::new(3))]
    );
}
