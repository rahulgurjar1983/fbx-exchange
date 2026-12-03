use std::time::Duration;

use fbx_core::Price;
use fbx_journal::{MAX_JSON_INT, UtcMicros};

use crate::feed::Quote;

/// The reference price at `now` (spec 1 rule 3).
///
/// It is the last clearing price if that is under 10 minutes old; otherwise the feed's mid if
/// its own time is under 10 seconds old and no more than 1 second ahead of `now`; otherwise
/// there is none. A price above 2^53 − 1, which the journal cannot hold, is none.
#[must_use]
pub fn reference(
    last_clear: Option<(Price, UtcMicros)>,
    quote: Option<Quote>,
    now: UtcMicros,
) -> Option<Price> {
    reference_at(last_clear, quote, now).map(|(price, _)| price)
}

/// The reference price at `now`, as [`reference()`] finds it, with the time it is from: the last
/// clear's time, or the feed quote's own time.
#[must_use]
pub fn reference_at(
    last_clear: Option<(Price, UtcMicros)>,
    quote: Option<Quote>,
    now: UtcMicros,
) -> Option<(Price, UtcMicros)> {
    let holdable = |p: Price| p.ticks() <= MAX_JSON_INT;
    if let Some((price, at)) = last_clear
        && now
            .get()
            .checked_sub(at.get())
            .is_some_and(|age| Duration::from_micros(age) < fbx_budget::LAST_CLEAR_AGE)
    {
        return holdable(price).then_some((price, at));
    }
    let q = quote?;
    usable(&q, now).then_some((q.mid, q.time))
}

/// The custody service's price at `now` (spec 1o section 3, `reference_price`).
///
/// The highest of the last clearing price and the feed's mid, each counted only while it is at
/// most [`fbx_budget::CUSTODY_PRICE_AGE`] old and at most [`fbx_budget::QUOTE_AHEAD`] ahead of
/// `now`, with its age; none when neither counts. A price above 2^53 − 1 never counts.
pub(crate) fn custody_price(
    last_clear: Option<(Price, UtcMicros)>,
    quote: Option<Quote>,
    now: UtcMicros,
) -> Option<(Price, Duration)> {
    let counted = |(price, at): (Price, UtcMicros)| {
        let age = Duration::from_micros(now.get().saturating_sub(at.get()));
        let ahead = Duration::from_micros(at.get().saturating_sub(now.get()));
        (age <= fbx_budget::CUSTODY_PRICE_AGE
            && ahead <= fbx_budget::QUOTE_AHEAD
            && price.ticks() <= MAX_JSON_INT)
            .then_some((price, age))
    };
    let clear = last_clear.and_then(counted);
    let feed = quote.map(|q| (q.mid, q.time)).and_then(counted);
    [clear, feed]
        .into_iter()
        .flatten()
        .max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)))
}

pub(crate) fn usable(q: &Quote, now: UtcMicros) -> bool {
    let fresh =
        Duration::from_micros(now.get().saturating_sub(q.time.get())) < fbx_budget::QUOTE_AGE;
    let not_ahead =
        Duration::from_micros(q.time.get().saturating_sub(now.get())) <= fbx_budget::QUOTE_AHEAD;
    fresh && not_ahead && q.mid.ticks() > 0 && q.mid.ticks() <= MAX_JSON_INT
}
