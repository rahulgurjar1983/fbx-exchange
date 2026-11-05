use fbx_core::Price;
use fbx_journal::UtcMicros;

use crate::feed::Quote;

const CLEAR_FOR_MICROS: u64 = 10 * 60 * 1_000_000;
const QUOTE_FOR_MICROS: u64 = 10 * 1_000_000;
const QUOTE_AHEAD_MICROS: u64 = 1_000_000;

/// The reference price at `now` (spec 1 rule 3).
///
/// It is the last clearing price if that is under 10 minutes old; otherwise the feed's mid if
/// its own time is under 10 seconds old and no more than 1 second ahead of `now`; otherwise
/// there is none.
#[must_use]
pub fn reference(
    last_clear: Option<(Price, UtcMicros)>,
    quote: Option<Quote>,
    now: UtcMicros,
) -> Option<Price> {
    if let Some((price, at)) = last_clear
        && now.get().saturating_sub(at.get()) < CLEAR_FOR_MICROS
    {
        return Some(price);
    }
    let q = quote?;
    let fresh = now.get().saturating_sub(q.time.get()) < QUOTE_FOR_MICROS;
    let not_ahead = q.time.get().saturating_sub(now.get()) <= QUOTE_AHEAD_MICROS;
    (fresh && not_ahead).then_some(q.mid)
}
