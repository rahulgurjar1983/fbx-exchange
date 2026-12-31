use fbx_core::{Order, PriceRule, clear_under};

use crate::common::{batch, check_invariants, cleared, fill, opened_at_zero, order};

type Row = (&'static str, u64, u64, u64, &'static str, &'static str);

struct Case {
    name: &'static str,
    book: &'static [Row],
    reference: u64,
    old: u64,
    new: u64,
    volume: u64,
    fills: &'static [(&'static str, u64)],
}

const CASES: &[Case] = &[
    Case {
        name: "spec A less",
        book: &[("S", 5, 100, 1, "s", "s"), ("B", 10, 105, 2, "b", "b")],
        reference: 102,
        old: 105,
        new: 100,
        volume: 5,
        fills: &[("s", 5), ("b", 5)],
    },
    Case {
        name: "spec B equal ref102",
        book: &[("S", 10, 100, 1, "s", "s"), ("B", 10, 105, 2, "b", "b")],
        reference: 102,
        old: 105,
        new: 100,
        volume: 10,
        fills: &[("s", 10), ("b", 10)],
    },
    Case {
        name: "spec B equal ref98",
        book: &[("S", 10, 100, 1, "s", "s"), ("B", 10, 105, 2, "b", "b")],
        reference: 98,
        old: 105,
        new: 100,
        volume: 10,
        fills: &[("s", 10), ("b", 10)],
    },
    Case {
        name: "spec B equal ref110",
        book: &[("S", 10, 100, 1, "s", "s"), ("B", 10, 105, 2, "b", "b")],
        reference: 110,
        old: 105,
        new: 100,
        volume: 10,
        fills: &[("s", 10), ("b", 10)],
    },
    Case {
        name: "spec C more",
        book: &[("S", 10, 100, 1, "s", "s"), ("B", 5, 105, 2, "b", "b")],
        reference: 102,
        old: 105,
        new: 100,
        volume: 5,
        fills: &[("s", 5), ("b", 5)],
    },
    Case {
        name: "spec D levels",
        book: &[
            ("S", 4, 100, 1, "s1", "s1"),
            ("S", 4, 103, 1, "s2", "s2"),
            ("S", 4, 106, 1, "s3", "s3"),
            ("B", 10, 105, 2, "b", "b"),
        ],
        reference: 102,
        old: 105,
        new: 103,
        volume: 8,
        fills: &[("s1", 4), ("s2", 4), ("b", 8)],
    },
    Case {
        name: "spec E passive first",
        book: &[
            ("S", 5, 100, 1, "A", "A"),
            ("S", 5, 100, 2, "B", "B"),
            ("B", 6, 105, 2, "b", "b"),
        ],
        reference: 102,
        old: 105,
        new: 100,
        volume: 6,
        fills: &[("A", 5), ("B", 1), ("b", 6)],
    },
    Case {
        name: "spec F pro-rata",
        book: &[
            ("S", 6, 100, 2, "A", "A"),
            ("S", 3, 100, 2, "B", "B"),
            ("B", 4, 105, 2, "b", "b"),
        ],
        reference: 102,
        old: 100,
        new: 100,
        volume: 4,
        fills: &[("A", 3), ("B", 1), ("b", 4)],
    },
    Case {
        name: "spec G mixed ref102",
        book: &[
            ("B", 5, 102, 2, "b1", "b1"),
            ("B", 5, 100, 2, "b2", "b2"),
            ("S", 5, 101, 2, "s1", "s1"),
            ("S", 5, 99, 2, "s2", "s2"),
        ],
        reference: 102,
        old: 101,
        new: 101,
        volume: 5,
        fills: &[("b1", 5), ("s2", 5)],
    },
    Case {
        name: "spec G mixed ref98",
        book: &[
            ("B", 5, 102, 2, "b1", "b1"),
            ("B", 5, 100, 2, "b2", "b2"),
            ("S", 5, 101, 2, "s1", "s1"),
            ("S", 5, 99, 2, "s2", "s2"),
        ],
        reference: 98,
        old: 100,
        new: 100,
        volume: 5,
        fills: &[("b1", 5), ("s2", 5)],
    },
    Case {
        name: "spec H batch volume over one order",
        book: &[
            ("S", 10, 100, 1, "s", "s"),
            ("B", 5, 105, 2, "b1", "b1"),
            ("B", 5, 104, 2, "b2", "b2"),
        ],
        reference: 102,
        old: 104,
        new: 100,
        volume: 10,
        fills: &[("s", 10), ("b1", 5), ("b2", 5)],
    },
    Case {
        name: "spec I resting buy, aggressive sell",
        book: &[("B", 10, 100, 1, "b", "b"), ("S", 5, 95, 2, "s", "s")],
        reference: 102,
        old: 95,
        new: 100,
        volume: 5,
        fills: &[("b", 5), ("s", 5)],
    },
    Case {
        name: "spec J resting on both sides falls back to Xetra",
        book: &[
            ("B", 5, 99, 1, "rb", "rb"),
            ("S", 5, 101, 1, "rs", "rs"),
            ("B", 5, 101, 2, "ab", "ab"),
            ("S", 5, 99, 2, "as", "as"),
        ],
        reference: 100,
        old: 100,
        new: 100,
        volume: 5,
        fills: &[("ab", 5), ("as", 5)],
    },
    Case {
        name: "owner: sell 1@50,000 meets buys 1@50,000 and 1@50,500",
        book: &[
            ("S", 1, 50000, 1, "S", "S"),
            ("B", 1, 50000, 2, "X", "X"),
            ("B", 1, 50500, 2, "Y", "Y"),
        ],
        reference: 50250,
        old: 50500,
        new: 50000,
        volume: 1,
        fills: &[("S", 1), ("Y", 1)],
    },
    Case {
        name: "cliff: resting lot 1@98 plus new sell 49@99, buyer 50@101",
        book: &[
            ("S", 1, 9800, 1, "Xrest", "X"),
            ("S", 49, 9900, 2, "Xnew", "X"),
            ("B", 50, 10100, 2, "V", "V"),
        ],
        reference: 10000,
        old: 10100,
        new: 9900,
        volume: 50,
        fills: &[("Xrest", 1), ("Xnew", 49), ("V", 50)],
    },
    Case {
        name: "cliff: same batch without the resting lot",
        book: &[
            ("S", 50, 9900, 2, "Xnew", "X"),
            ("B", 50, 10100, 2, "V", "V"),
        ],
        reference: 10000,
        old: 10000,
        new: 10000,
        volume: 50,
        fills: &[("Xnew", 50), ("V", 50)],
    },
    Case {
        name: "newcomer bids 101 against quote 100.10",
        book: &[
            ("S", 10, 10010, 1, "M", "M"),
            ("B", 1, 10100, 2, "ret", "ret"),
        ],
        reference: 10000,
        old: 10100,
        new: 10010,
        volume: 1,
        fills: &[("M", 1), ("ret", 1)],
    },
    Case {
        name: "newcomer bids 110 against quote 100.10",
        book: &[
            ("S", 10, 10010, 1, "M", "M"),
            ("B", 1, 11000, 2, "ret", "ret"),
        ],
        reference: 10000,
        old: 11000,
        new: 10010,
        volume: 1,
        fills: &[("M", 1), ("ret", 1)],
    },
    Case {
        name: "two-account transfer: A rests sell 10@100, B buys 10@110",
        book: &[("S", 10, 10000, 1, "A", "A"), ("B", 10, 11000, 2, "B", "B")],
        reference: 10000,
        old: 11000,
        new: 10000,
        volume: 10,
        fills: &[("A", 10), ("B", 10)],
    },
    Case {
        name: "transfer with a shill: A2 also bids 10@109",
        book: &[
            ("S", 10, 10000, 1, "A", "A"),
            ("B", 10, 11000, 2, "B", "B"),
            ("B", 10, 10900, 2, "A2", "A2"),
        ],
        reference: 10000,
        old: 11000,
        new: 10900,
        volume: 10,
        fills: &[("A", 10), ("B", 10)],
    },
    Case {
        name: "lone sniper bids exactly the quote",
        book: &[
            ("S", 10, 10010, 1, "M", "M"),
            ("B", 10, 10010, 2, "s1", "s1"),
        ],
        reference: 10000,
        old: 10010,
        new: 10010,
        volume: 10,
        fills: &[("M", 10), ("s1", 10)],
    },
    Case {
        name: "three snipers bid exactly the quote",
        book: &[
            ("S", 10, 10010, 1, "M", "M"),
            ("B", 10, 10010, 2, "s1", "s1"),
            ("B", 10, 10010, 2, "s2", "s2"),
            ("B", 10, 10010, 2, "s3", "s3"),
        ],
        reference: 10000,
        old: 10010,
        new: 10010,
        volume: 10,
        fills: &[("M", 10), ("s1", 4), ("s2", 3), ("s3", 3)],
    },
    Case {
        name: "three snipers at their true value 101",
        book: &[
            ("S", 10, 10010, 1, "M", "M"),
            ("B", 10, 10100, 2, "s1", "s1"),
            ("B", 10, 10100, 2, "s2", "s2"),
            ("B", 10, 10100, 2, "s3", "s3"),
        ],
        reference: 10000,
        old: 10100,
        new: 10100,
        volume: 10,
        fills: &[("M", 10), ("s1", 4), ("s2", 3), ("s3", 3)],
    },
    Case {
        name: "two snipers at 101 and one at 100.50",
        book: &[
            ("S", 10, 10010, 1, "M", "M"),
            ("B", 10, 10100, 2, "s1", "s1"),
            ("B", 10, 10100, 2, "s2", "s2"),
            ("B", 10, 10050, 2, "s3", "s3"),
        ],
        reference: 10000,
        old: 10100,
        new: 10100,
        volume: 10,
        fills: &[("M", 10), ("s1", 5), ("s2", 5)],
    },
    Case {
        name: "one sniper 10@101 and one 10@100.50",
        book: &[
            ("S", 10, 10010, 1, "M", "M"),
            ("B", 10, 10100, 2, "s1", "s1"),
            ("B", 10, 10050, 2, "s2", "s2"),
        ],
        reference: 10000,
        old: 10100,
        new: 10050,
        volume: 10,
        fills: &[("M", 10), ("s1", 10)],
    },
    Case {
        name: "ladder alone: 9@110 plus 1@100.10",
        book: &[
            ("S", 10, 10010, 1, "M", "M"),
            ("B", 9, 11000, 2, "a1", "A"),
            ("B", 1, 10010, 2, "a2", "A"),
        ],
        reference: 10000,
        old: 10010,
        new: 10010,
        volume: 10,
        fills: &[("M", 10), ("a1", 9), ("a2", 1)],
    },
    Case {
        name: "ladder against an honest 10@100.90",
        book: &[
            ("S", 10, 10010, 1, "M", "M"),
            ("B", 9, 11000, 2, "a1", "A"),
            ("B", 1, 10010, 2, "a2", "A"),
            ("B", 10, 10090, 2, "b", "B"),
        ],
        reference: 10000,
        old: 10090,
        new: 10090,
        volume: 10,
        fills: &[("M", 10), ("a1", 9), ("b", 1)],
    },
    Case {
        name: "maker shill, newcomer present: M sells 10@100.10, M2 bids 1@100.90, newcomer bids 10@101",
        book: &[
            ("S", 10, 10010, 1, "M", "M"),
            ("B", 1, 10090, 2, "shill", "M2"),
            ("B", 10, 10100, 2, "new", "new"),
        ],
        reference: 10000,
        old: 10100,
        new: 10090,
        volume: 10,
        fills: &[("M", 10), ("new", 10)],
    },
    Case {
        name: "maker shill, newcomer absent",
        book: &[
            ("S", 10, 10010, 1, "M", "M"),
            ("B", 1, 10090, 2, "shill", "M2"),
        ],
        reference: 10000,
        old: 10090,
        new: 10010,
        volume: 1,
        fills: &[("M", 1), ("shill", 1)],
    },
    Case {
        name: "large taker: sell 5@100 rests, buy 10@105",
        book: &[("S", 5, 100, 1, "M", "M"), ("B", 10, 105, 2, "T", "T")],
        reference: 100,
        old: 105,
        new: 100,
        volume: 5,
        fills: &[("M", 5), ("T", 5)],
    },
    Case {
        name: "large taker splits in one account: 5@105 and 5@104",
        book: &[
            ("S", 5, 100, 1, "M", "M"),
            ("B", 5, 105, 2, "T1", "T"),
            ("B", 5, 104, 2, "T2", "T"),
        ],
        reference: 100,
        old: 105,
        new: 100,
        volume: 5,
        fills: &[("M", 5), ("T1", 5)],
    },
    Case {
        name: "large taker splits over two accounts: 5@105 and 5@104",
        book: &[
            ("S", 5, 100, 1, "M", "M"),
            ("B", 5, 105, 2, "T1", "T"),
            ("B", 5, 104, 2, "T2", "U"),
        ],
        reference: 100,
        old: 105,
        new: 104,
        volume: 5,
        fills: &[("M", 5), ("T1", 5)],
    },
    Case {
        name: "mirror: resting buy 5@100, new sells 5@95 and 5@96 (two accounts)",
        book: &[
            ("B", 5, 100, 1, "M", "M"),
            ("S", 5, 95, 2, "A", "A"),
            ("S", 5, 96, 2, "C", "C"),
        ],
        reference: 100,
        old: 95,
        new: 96,
        volume: 5,
        fills: &[("M", 5), ("A", 5)],
    },
];

fn orders_of(book: &[Row]) -> Vec<Order> {
    book.iter()
        .enumerate()
        .map(|(n, (side, lots, price, b, id, account))| {
            order(
                side,
                *lots,
                *price,
                *b,
                id,
                account,
                u64::try_from(n).expect("small"),
            )
        })
        .collect()
}

fn outcome(case: &Case, rule: PriceRule) -> fbx_core::Outcome {
    let orders = orders_of(case.book);
    let rotation = opened_at_zero(&orders);
    clear_under(&batch(&orders, 2, case.reference, &rotation), rule).expect("clear succeeds")
}

#[test]
fn every_case_prices_as_today_under_rule_versions_1_and_2() {
    for case in CASES {
        let won = outcome(case, PriceRule::AggressorLimit);
        let c = cleared(&won);
        assert_eq!(
            (c.price.ticks(), c.volume.get()),
            (case.old, case.volume),
            "{}",
            case.name
        );
        assert_eq!(
            fbx_core::clear(&batch(
                &orders_of(case.book),
                2,
                case.reference,
                &opened_at_zero(&orders_of(case.book))
            ))
            .expect("clear succeeds"),
            won,
            "{}: clear is the version-1-and-2 rule",
            case.name
        );
    }
}

#[test]
fn every_case_prices_at_the_second_price_under_rule_version_3_with_the_same_fills() {
    for case in CASES {
        let orders = orders_of(case.book);
        let won = outcome(case, PriceRule::SecondPrice);
        let c = cleared(&won);
        assert_eq!(
            (c.price.ticks(), c.volume.get()),
            (case.new, case.volume),
            "{}",
            case.name
        );
        for (id, lots) in case.fills {
            assert_eq!(fill(&won, id), *lots, "{} {id}", case.name);
        }
        let filled = c.fills.values().filter(|l| l.get() > 0).count();
        assert_eq!(
            filled,
            case.fills.len(),
            "{}: no other order fills",
            case.name
        );
        check_invariants(&orders, &won);
        let before = cleared(&outcome(case, PriceRule::AggressorLimit))
            .fills
            .clone();
        assert_eq!(
            c.fills, before,
            "{}: the same orders fill the same lots",
            case.name
        );
    }
}

#[test]
fn the_second_price_never_leaves_the_version_2_price_the_wrong_way() {
    for case in CASES {
        let orders = orders_of(case.book);
        let old = cleared(&outcome(case, PriceRule::AggressorLimit))
            .price
            .ticks();
        let new = cleared(&outcome(case, PriceRule::SecondPrice))
            .price
            .ticks();
        let resting_sells = orders
            .iter()
            .any(|o| o.side == fbx_core::Side::Sell && o.batch.get() < 2);
        if old != new {
            assert!(
                (resting_sells && new < old) || (!resting_sells && new > old),
                "{}: {old} to {new}",
                case.name
            );
        }
    }
}
