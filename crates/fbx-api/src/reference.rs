use fbx_core::Price;
use fbx_journal::{MAX_JSON_INT, UtcMicros};

use crate::feed::Quote;

const CLEAR_FOR_MICROS: u64 = 10 * 60 * 1_000_000;
const QUOTE_FOR_MICROS: u64 = 10 * 1_000_000;
const QUOTE_AHEAD_MICROS: u64 = 1_000_000;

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
    let holdable = |p: Price| p.ticks() <= MAX_JSON_INT;
    if let Some((price, at)) = last_clear
        && now
            .get()
            .checked_sub(at.get())
            .is_some_and(|age| age < CLEAR_FOR_MICROS)
    {
        return holdable(price).then_some(price);
    }
    let q = quote?;
    usable(&q, now).then_some(q.mid)
}

pub(crate) fn usable(q: &Quote, now: UtcMicros) -> bool {
    let fresh = now.get().saturating_sub(q.time.get()) < QUOTE_FOR_MICROS;
    let not_ahead = q.time.get().saturating_sub(now.get()) <= QUOTE_AHEAD_MICROS;
    fresh && not_ahead && q.mid.ticks() <= MAX_JSON_INT
}
