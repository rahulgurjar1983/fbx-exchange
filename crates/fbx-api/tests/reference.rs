#![doc = "Spec 1 rule 3: the reference price is the last clearing price under 10 minutes old, else a fresh Coinbase mid, else none; a fetched quote replaces the held one only if it would pass those checks."]

use fbx_api::{Feed, FixedFeed, Quote, parse_book, reference};
use fbx_core::Price;
use fbx_journal::UtcMicros;

const NOW: u64 = 1_793_839_300_000_000;
const MINUTE: u64 = 60_000_000;
const SECOND: u64 = 1_000_000;

const fn at(micros: u64) -> UtcMicros {
    UtcMicros::new(micros)
}

const QUOTE_MID: u64 = 8_064_140;

const fn quote(time: u64) -> Quote {
    Quote {
        mid: Price::new(QUOTE_MID),
        time: at(time),
    }
}

#[test]
fn the_book_mid_is_rounded_down_to_the_tick_and_keeps_the_books_own_time() {
    let q = parse_book(include_bytes!("coinbase_book.json"))
        .expect("parses")
        .expect("a quote");
    assert_eq!(q.mid, Price::new(7_587_684));
    assert_eq!(q.time, at(1_794_025_080_342_233));
    let odd = br#"{"bids":[["100.00","1",1]],"asks":[["100.03","1",1]],"auction_mode":false,"time":"2026-11-05T00:00:00Z"}"#;
    assert_eq!(
        parse_book(odd).expect("parses").expect("a quote").mid,
        Price::new(10_001)
    );
    let long = br#"{"bids":[["100.001","1",1]],"asks":[["100.004","1",1]],"auction_mode":false,"time":"2026-11-05T00:00:00.5Z"}"#;
    let q = parse_book(long).expect("parses").expect("a quote");
    assert_eq!(q.mid, Price::new(10_000));
    assert_eq!(q.time.get() % SECOND, 500_000);
}

#[test]
fn a_book_in_an_auction_missing_a_side_crossed_or_at_zero_gives_no_quote() {
    for none in [
        &br#"{"bids":[],"asks":[["1.00","1",1]],"auction_mode":false,"time":"2026-11-05T00:00:00Z"}"#[..],
        br#"{"bids":[["1.00","1",1]],"asks":[],"auction_mode":false,"time":"2026-11-05T00:00:00Z"}"#,
        br#"{"bids":[["1.00","1",1]],"asks":[["1.01","1",1]],"auction_mode":true,"time":"2026-11-05T00:00:00Z"}"#,
        br#"{"bids":[["0","1",1]],"asks":[["0","1",1]],"auction_mode":false,"time":"2026-11-05T00:00:00Z"}"#,
        br#"{"bids":[["0","1",1]],"asks":[["200000.00","1",1]],"auction_mode":false,"time":"2026-11-05T00:00:00Z"}"#,
        br#"{"bids":[["100.02","1",1]],"asks":[["100.01","1",1]],"auction_mode":false,"time":"2026-11-05T00:00:00Z"}"#,
        br#"{"bids":[["0.001","1",1]],"asks":[["0.001","1",1]],"auction_mode":false,"time":"2026-11-05T00:00:00Z"}"#,
    ] {
        assert_eq!(
            parse_book(none),
            Ok(None),
            "{}",
            String::from_utf8_lossy(none)
        );
    }
}

#[test]
fn a_book_without_a_field_or_with_a_bad_number_or_time_is_unreadable() {
    for bad in [
        &br#"{"asks":[["1.00","1",1]],"auction_mode":false,"time":"2026-11-05T00:00:00Z"}"#[..],
        br#"{"bids":[["1.00","1",1]],"asks":[["1.00","1",1]],"auction_mode":false}"#,
        br#"{"bids":[["1.00","1",1]],"asks":[["1.00","1",1]],"time":"2026-11-05T00:00:00Z"}"#,
        br#"{"bids":[["-1.00","1",1]],"asks":[["1.00","1",1]],"auction_mode":false,"time":"2026-11-05T00:00:00Z"}"#,
        br#"{"bids":[["1e3","1",1]],"asks":[["1.00","1",1]],"auction_mode":false,"time":"2026-11-05T00:00:00Z"}"#,
        br#"{"bids":[["1.00","1",1]],"asks":[["1.00","1",1]],"auction_mode":false,"time":"yesterday"}"#,
        b"not json",
    ] {
        parse_book(bad).expect_err("unreadable");
    }
}

#[test]
fn the_last_clearing_price_wins_while_it_is_under_ten_minutes_old() {
    let clear = Some((Price::new(9_000_000), at(NOW - 10 * MINUTE + 1)));
    assert_eq!(
        reference(clear, Some(quote(NOW)), at(NOW)),
        Some(Price::new(9_000_000))
    );
    let stale = Some((Price::new(9_000_000), at(NOW - 10 * MINUTE)));
    assert_eq!(
        reference(stale, Some(quote(NOW)), at(NOW)),
        Some(Price::new(QUOTE_MID))
    );
}

#[test]
fn a_coinbase_mid_counts_only_under_ten_seconds_old_and_at_most_one_second_ahead() {
    assert_eq!(
        reference(None, Some(quote(NOW - 10 * SECOND + 1)), at(NOW)),
        Some(Price::new(QUOTE_MID))
    );
    assert_eq!(
        reference(None, Some(quote(NOW - 10 * SECOND)), at(NOW)),
        None
    );
    assert_eq!(
        reference(None, Some(quote(NOW + SECOND)), at(NOW)),
        Some(Price::new(QUOTE_MID))
    );
    assert_eq!(
        reference(None, Some(quote(NOW + SECOND + 1)), at(NOW)),
        None
    );
    assert_eq!(reference(None, None, at(NOW)), None);
}

#[test]
fn a_price_the_journal_cannot_hold_is_no_reference() {
    let huge = Some(Quote {
        mid: Price::new(1 << 53),
        time: at(NOW),
    });
    assert_eq!(reference(None, huge, at(NOW)), None);
    let clear = Some((Price::new(1 << 53), at(NOW)));
    assert_eq!(reference(clear, None, at(NOW)), None);
}

#[test]
fn a_clear_stamped_ahead_of_now_is_not_the_reference() {
    let clear = Some((Price::new(8_000_000), at(NOW + MINUTE)));
    assert_eq!(
        reference(clear, Some(quote(NOW)), at(NOW)),
        Some(Price::new(QUOTE_MID)),
        "a clear from the future is not fresh; the feed is used"
    );
    assert_eq!(reference(clear, None, at(NOW)), None);
}

#[test]
fn a_book_time_before_1970_is_refused_even_by_a_nanosecond() {
    let just_before = br#"{"bids":[["100.00","1",1]],"asks":[["100.02","1",1]],"auction_mode":false,"time":"1969-12-31T23:59:59.999999999Z"}"#;
    parse_book(just_before).expect_err("a time before 1970");
}

#[test]
fn a_fetched_quote_that_would_fail_the_checks_does_not_replace_a_good_one() {
    let feed = FixedFeed::new(None);
    let good = quote(NOW - SECOND);
    assert!(feed.offer(good, at(NOW)), "a fresh quote is held");
    for bad in [quote(NOW - 11 * SECOND), quote(NOW + 2 * SECOND)] {
        assert!(!feed.offer(bad, at(NOW)), "{bad:?}");
        assert_eq!(feed.latest(), Some(good), "the good quote is kept");
    }
    let unholdable = Quote {
        mid: Price::new(1 << 53),
        time: at(NOW),
    };
    assert!(!feed.offer(unholdable, at(NOW)));
    assert_eq!(feed.latest(), Some(good));
    let newer = quote(NOW);
    assert!(feed.offer(newer, at(NOW)));
    assert_eq!(feed.latest(), Some(newer));
}

#[test]
fn reference_at_names_the_time_its_price_is_from() {
    let clear = (Price::new(7_000_000), at(NOW - 9 * MINUTE));
    assert_eq!(
        fbx_api::reference_at(Some(clear), Some(quote(NOW - SECOND)), at(NOW)),
        Some(clear),
        "a clear under 10 minutes old, with the clear's time"
    );
    let old = (Price::new(7_000_000), at(NOW - 10 * MINUTE));
    assert_eq!(
        fbx_api::reference_at(Some(old), Some(quote(NOW - SECOND)), at(NOW)),
        Some((Price::new(QUOTE_MID), at(NOW - SECOND))),
        "a usable quote, with the quote's own time"
    );
    assert_eq!(
        fbx_api::reference_at(Some(old), Some(quote(NOW - 11 * SECOND)), at(NOW)),
        None,
        "neither counts"
    );
    for (last, q) in [
        (Some(clear), Some(quote(NOW - SECOND))),
        (Some(old), Some(quote(NOW - SECOND))),
        (Some(old), None),
    ] {
        assert_eq!(
            fbx_api::reference_at(last, q, at(NOW)).map(|(price, _)| price),
            reference(last, q, at(NOW)),
            "reference is reference_at's price"
        );
    }
}
