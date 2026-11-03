use std::collections::BTreeMap;

use fbx_core::{Order, Outcome};
use itertools::Itertools;

use crate::common::{check_invariants, cleared, fill, opened_at_zero, order, run};

type Row = (&'static str, u64, u64, u64, &'static str);

const AB: &[Row] = &[("S", 10, 100, 1, "s"), ("B", 10, 105, 2, "b")];
const G: &[Row] = &[
    ("B", 5, 102, 2, "b1"),
    ("B", 5, 100, 2, "b2"),
    ("S", 5, 101, 2, "s1"),
    ("S", 5, 99, 2, "s2"),
];

struct Case {
    name: &'static str,
    book: &'static [Row],
    reference: u64,
    price: Option<u64>,
    volume: u64,
    fills: &'static [(&'static str, u64)],
}

const CASES: &[Case] = &[
    Case {
        name: "A less",
        book: &[("S", 5, 100, 1, "s"), ("B", 10, 105, 2, "b")],
        reference: 102,
        price: Some(105),
        volume: 5,
        fills: &[("s", 5), ("b", 5)],
    },
    Case {
        name: "B equal ref102",
        book: AB,
        reference: 102,
        price: Some(105),
        volume: 10,
        fills: &[("s", 10), ("b", 10)],
    },
    Case {
        name: "B equal ref98",
        book: AB,
        reference: 98,
        price: Some(105),
        volume: 10,
        fills: &[("s", 10), ("b", 10)],
    },
    Case {
        name: "B equal ref110",
        book: AB,
        reference: 110,
        price: Some(105),
        volume: 10,
        fills: &[("s", 10), ("b", 10)],
    },
    Case {
        name: "C more",
        book: &[("S", 10, 100, 1, "s"), ("B", 5, 105, 2, "b")],
        reference: 102,
        price: Some(105),
        volume: 5,
        fills: &[("s", 5), ("b", 5)],
    },
    Case {
        name: "D levels",
        book: &[
            ("S", 4, 100, 1, "s1"),
            ("S", 4, 103, 1, "s2"),
            ("S", 4, 106, 1, "s3"),
            ("B", 10, 105, 2, "b"),
        ],
        reference: 102,
        price: Some(105),
        volume: 8,
        fills: &[("s1", 4), ("s2", 4), ("b", 8)],
    },
    Case {
        name: "E passive first",
        book: &[
            ("S", 5, 100, 1, "A"),
            ("S", 5, 100, 2, "B"),
            ("B", 6, 105, 2, "b"),
        ],
        reference: 102,
        price: Some(105),
        volume: 6,
        fills: &[("A", 5), ("B", 1), ("b", 6)],
    },
    Case {
        name: "F pro-rata",
        book: &[
            ("S", 6, 100, 2, "A"),
            ("S", 3, 100, 2, "B"),
            ("B", 4, 105, 2, "b"),
        ],
        reference: 102,
        price: Some(100),
        volume: 4,
        fills: &[("A", 3), ("B", 1), ("b", 4)],
    },
    Case {
        name: "G mixed ref102",
        book: G,
        reference: 102,
        price: Some(101),
        volume: 5,
        fills: &[("b1", 5), ("s2", 5)],
    },
    Case {
        name: "G mixed ref98",
        book: G,
        reference: 98,
        price: Some(100),
        volume: 5,
        fills: &[("b1", 5), ("s2", 5)],
    },
    Case {
        name: "H batch volume over one order",
        book: &[
            ("S", 10, 100, 1, "s"),
            ("B", 5, 105, 2, "b1"),
            ("B", 5, 104, 2, "b2"),
        ],
        reference: 102,
        price: Some(104),
        volume: 10,
        fills: &[("s", 10), ("b1", 5), ("b2", 5)],
    },
    Case {
        name: "I resting buy, aggressive sell",
        book: &[("B", 10, 100, 1, "b"), ("S", 5, 95, 2, "s")],
        reference: 102,
        price: Some(95),
        volume: 5,
        fills: &[("b", 5), ("s", 5)],
    },
    Case {
        name: "J resting on both sides falls back to Xetra",
        book: &[
            ("B", 5, 99, 1, "rb"),
            ("S", 5, 101, 1, "rs"),
            ("B", 5, 101, 2, "ab"),
            ("S", 5, 99, 2, "as"),
        ],
        reference: 100,
        price: Some(100),
        volume: 5,
        fills: &[("ab", 5), ("as", 5)],
    },
    Case {
        name: "K unfilled resting order cannot flip the price",
        book: &[
            ("S", 5, 101, 1, "rs"),
            ("B", 1, 99, 1, "rb"),
            ("B", 5, 101, 2, "ab"),
            ("S", 5, 99, 2, "as"),
        ],
        reference: 100,
        price: Some(99),
        volume: 5,
        fills: &[("ab", 5), ("as", 5)],
    },
    Case {
        name: "K without the one-lot order",
        book: &[
            ("S", 5, 101, 1, "rs"),
            ("B", 5, 101, 2, "ab"),
            ("S", 5, 99, 2, "as"),
        ],
        reference: 100,
        price: Some(99),
        volume: 5,
        fills: &[("ab", 5), ("as", 5)],
    },
    Case {
        name: "limit protection",
        book: &[
            ("B", 1, 105, 2, "b"),
            ("S", 1, 100, 1, "s1"),
            ("S", 1, 110, 1, "s2"),
        ],
        reference: 102,
        price: Some(105),
        volume: 1,
        fills: &[("b", 1), ("s1", 1)],
    },
    Case {
        name: "Xetra 7 no cross",
        book: &[
            ("S", 80, 201, 2, "s1"),
            ("B", 80, 200, 2, "b1"),
            ("B", 80, 199, 2, "b2"),
        ],
        reference: 200,
        price: None,
        volume: 0,
        fills: &[],
    },
    Case {
        name: "Xetra 1",
        book: &[
            ("B", 200, 202, 2, "b1"),
            ("B", 200, 201, 2, "b2"),
            ("B", 300, 200, 2, "b3"),
            ("S", 100, 200, 2, "s1"),
            ("S", 200, 198, 2, "s2"),
            ("S", 400, 197, 2, "s3"),
        ],
        reference: 200,
        price: Some(200),
        volume: 700,
        fills: &[
            ("b1", 200),
            ("b2", 200),
            ("b3", 300),
            ("s1", 100),
            ("s2", 200),
            ("s3", 400),
        ],
    },
    Case {
        name: "Xetra 2a",
        book: &[
            ("B", 400, 202, 2, "b1"),
            ("B", 200, 201, 2, "b2"),
            ("S", 300, 199, 2, "s1"),
            ("S", 200, 198, 2, "s2"),
        ],
        reference: 200,
        price: Some(201),
        volume: 500,
        fills: &[("b1", 400), ("b2", 100), ("s1", 300), ("s2", 200)],
    },
    Case {
        name: "Xetra 3a",
        book: &[
            ("B", 300, 202, 2, "b1"),
            ("B", 200, 201, 2, "b2"),
            ("S", 400, 199, 2, "s1"),
            ("S", 200, 198, 2, "s2"),
        ],
        reference: 200,
        price: Some(199),
        volume: 500,
        fills: &[("b1", 300), ("b2", 200), ("s1", 300), ("s2", 200)],
    },
];

fn orders(book: &[Row]) -> Vec<Order> {
    book.iter()
        .zip(0_u64..)
        .map(|(&(side, lots, price, batch, id), seq)| order(side, lots, price, batch, id, id, seq))
        .collect()
}

fn fills_by_name(book: &[Row], outcome: &Outcome) -> BTreeMap<&'static str, u64> {
    book.iter()
        .map(|&(_, _, _, _, id)| (id, fill(outcome, id)))
        .filter(|&(_, n)| n > 0)
        .collect()
}

#[test]
fn there_are_twenty_worked_books() {
    assert_eq!(CASES.len(), 20);
}

#[test]
fn every_worked_case_gives_its_price_volume_and_fills() {
    for case in CASES {
        let book = orders(case.book);
        let rotation = opened_at_zero(&book);
        let outcome = run(&book, 2, case.reference, &rotation);
        match case.price {
            None => assert!(
                matches!(outcome, Outcome::NoTrade),
                "{}: expected no-trade, got {outcome:?}",
                case.name
            ),
            Some(price) => {
                let c = cleared(&outcome);
                assert_eq!(
                    (c.price.ticks(), c.volume.get()),
                    (price, case.volume),
                    "{}",
                    case.name
                );
            }
        }
        let want: BTreeMap<&str, u64> = case.fills.iter().copied().collect();
        assert_eq!(fills_by_name(case.book, &outcome), want, "{}", case.name);
        check_invariants(&book, &outcome);
    }
}

#[test]
fn input_order_makes_no_difference_in_any_worked_case() {
    for case in CASES {
        let book = orders(case.book);
        let rotation = opened_at_zero(&book);
        let first = run(&book, 2, case.reference, &rotation);
        for perm in book.iter().copied().permutations(book.len()) {
            assert_eq!(
                run(&perm, 2, case.reference, &rotation),
                first,
                "{}",
                case.name
            );
        }
    }
}

#[test]
fn a_partly_filled_order_that_rests_fills_before_a_newer_order_at_the_same_price() {
    let first = vec![
        order("B", 10, 105, 1, "early", "early", 0),
        order("S", 4, 100, 1, "s1", "s1", 1),
    ];
    let one = run(&first, 1, 102, &opened_at_zero(&first));
    assert_eq!(fill(&one, "early"), 4);
    let second = vec![
        order("B", 10 - fill(&one, "early"), 105, 1, "early", "early", 0),
        order("B", 6, 105, 2, "late", "late", 2),
        order("S", 6, 100, 2, "s2", "s2", 3),
    ];
    let two = run(&second, 2, 102, &opened_at_zero(&second));
    let c = cleared(&two);
    assert_eq!((c.price.ticks(), c.volume.get()), (100, 6));
    assert_eq!((fill(&two, "early"), fill(&two, "late")), (6, 0));
}
