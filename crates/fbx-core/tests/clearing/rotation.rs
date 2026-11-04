use std::collections::BTreeSet;

use fbx_core::{AccountId, BatchId, Order, clear};

use crate::common::{batch, fill, name_id, order, rotation_of, run, winners};

fn sells(spec: &[(&str, &str, u64)], buy_lots: u64) -> Vec<Order> {
    let mut book: Vec<Order> = spec
        .iter()
        .zip(0_u64..)
        .map(|(&(id, account, lots), seq)| order("S", lots, 100, 2, id, account, seq))
        .collect();
    let seq = u64::try_from(spec.len()).expect("small book");
    book.push(order("B", buy_lots, 100, 2, "buy", "X", seq));
    book
}

fn accounts(names: &[&str]) -> BTreeSet<AccountId> {
    names.iter().map(|n| AccountId::new(name_id(n))).collect()
}

#[test]
fn splitting_an_order_wins_the_account_nothing() {
    let rotation = rotation_of(&[("A", 0), ("B", 0), ("X", 0)]);
    let whole = run(
        &sells(&[("A1", "A", 2), ("B1", "B", 5)], 5),
        2,
        100,
        &rotation,
    );
    let split = run(
        &sells(&[("A1", "A", 1), ("A2", "A", 1), ("B1", "B", 5)], 5),
        2,
        100,
        &rotation,
    );
    assert_eq!(fill(&whole, "A1"), 1);
    assert_eq!(fill(&split, "A1") + fill(&split, "A2"), 1);
    assert_eq!((fill(&whole, "B1"), fill(&split, "B1")), (4, 4));
}

#[test]
fn three_tied_accounts_two_lots_the_first_two_in_rotation_win_and_record_the_batch() {
    let mut rotation = rotation_of(&[("A", 0), ("B", 0), ("C", 0), ("X", 0)]);
    let outcome = run(
        &sells(&[("A1", "A", 1), ("B1", "B", 1), ("C1", "C", 1)], 2),
        2,
        100,
        &rotation,
    );
    assert_eq!(
        (
            fill(&outcome, "A1"),
            fill(&outcome, "B1"),
            fill(&outcome, "C1")
        ),
        (1, 1, 0)
    );
    rotation.record_winners(&winners(&outcome), BatchId::new(7));
    assert_eq!(
        rotation,
        rotation_of(&[("A", 7), ("B", 7), ("C", 0), ("X", 0)])
    );
}

#[test]
fn one_tied_lot_rotates_a_b_a_over_three_batches() {
    let mut rotation = rotation_of(&[("A", 0), ("B", 1), ("X", 0)]);
    let mut seen = Vec::new();
    for id in [7_u64, 8, 9] {
        let outcome = run(
            &sells(&[("A1", "A", 1), ("B1", "B", 1)], 1),
            2,
            100,
            &rotation,
        );
        seen.push(if fill(&outcome, "A1") == 1 {
            "A1"
        } else {
            "B1"
        });
        rotation.record_winners(&winners(&outcome), BatchId::new(id));
    }
    assert_eq!(seen, ["A1", "B1", "A1"]);
}

#[test]
fn a_lot_won_on_a_larger_remainder_is_not_a_tie_and_changes_no_number() {
    let outcome = run(
        &sells(&[("A1", "A", 1), ("B1", "B", 4)], 2),
        2,
        100,
        &rotation_of(&[("A", 0), ("B", 0), ("X", 0)]),
    );
    assert!(winners(&outcome).is_empty());
}

#[test]
fn reversing_one_accounts_two_orders_changes_only_which_of_them_fills() {
    let rotation = rotation_of(&[("A", 0), ("B", 0), ("X", 0)]);
    let first = run(
        &sells(&[("A1", "A", 1), ("A2", "A", 1), ("B1", "B", 2)], 2),
        2,
        100,
        &rotation,
    );
    let swapped = run(
        &sells(&[("A2", "A", 1), ("A1", "A", 1), ("B1", "B", 2)], 2),
        2,
        100,
        &rotation,
    );
    assert_eq!(
        (fill(&first, "A1"), fill(&first, "A2"), fill(&first, "B1")),
        (1, 0, 1)
    );
    assert_eq!(
        (
            fill(&swapped, "A1"),
            fill(&swapped, "A2"),
            fill(&swapped, "B1")
        ),
        (0, 1, 1)
    );
}

#[test]
fn a_no_trade_names_no_winner() {
    let book = vec![
        order("S", 1, 101, 2, "s", "A", 1),
        order("B", 1, 100, 2, "b", "B", 2),
    ];
    let outcome = run(&book, 2, 100, &rotation_of(&[("A", 3), ("B", 5)]));
    assert!(winners(&outcome).is_empty());
}

#[test]
fn winners_are_exactly_the_accounts_that_beat_an_equal_remainder() {
    let outcome = run(
        &sells(&[("A1", "A", 1), ("B1", "B", 1), ("C1", "C", 1)], 2),
        2,
        100,
        &rotation_of(&[("A", 0), ("B", 0), ("C", 0), ("X", 0)]),
    );
    assert_eq!(winners(&outcome), accounts(&["A", "B"]));
}

#[test]
fn a_tied_account_with_no_rotation_number_is_an_error() {
    let book = sells(&[("A1", "A", 1), ("B1", "B", 1)], 1);
    let rotation = rotation_of(&[("A", 0), ("X", 0)]);
    let err = clear(&batch(&book, 2, 100, &rotation)).expect_err("B has no rotation number");
    assert!(err.is_missing_rotation());
    assert_eq!(err.account(), Some(AccountId::new(name_id("B"))));
}
