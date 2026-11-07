use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use fbx_core::Price;
use fbx_journal::UtcMicros;
use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// A price from the outside feed: the mid, rounded down to the tick, and the feed's own time
/// for it (spec 1 rule 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quote {
    /// The mid between bid and ask, in ticks, rounded down.
    pub mid: Price,
    /// The feed's timestamp for it.
    pub time: UtcMicros,
}

/// The latest quote a feed holds.
pub trait Feed {
    /// The latest quote, or `None` if there is none.
    fn latest(&self) -> Option<Quote>;
}

impl<T: Feed + ?Sized> Feed for Arc<T> {
    fn latest(&self) -> Option<Quote> {
        (**self).latest()
    }
}

/// A feed holding one quote, set by hand or offered by a fetcher.
#[derive(Debug, Default)]
pub struct FixedFeed {
    quote: Mutex<Option<Quote>>,
}

impl FixedFeed {
    /// Starts with `quote`.
    #[must_use]
    pub const fn new(quote: Option<Quote>) -> Self {
        Self {
            quote: Mutex::new(quote),
        }
    }

    /// Replaces the quote.
    pub fn set(&self, quote: Option<Quote>) {
        *self.quote.lock().unwrap_or_else(PoisonError::into_inner) = quote;
    }

    /// Holds `quote` in place of the current one only if it would pass the reference's checks
    /// at `now` (spec 1 rule 3), so a stale, early or unholdable fetch never displaces a good
    /// quote. Answers whether it was held.
    pub fn offer(&self, quote: Quote, now: UtcMicros) -> bool {
        let usable = crate::reference::usable(&quote, now);
        if usable {
            self.set(Some(quote));
        }
        usable
    }
}

impl Feed for FixedFeed {
    fn latest(&self) -> Option<Quote> {
        *self.quote.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Why the feed could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedError(String);

impl fmt::Display for FeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "feed: {}", self.0)
    }
}

impl std::error::Error for FeedError {}

#[derive(Deserialize)]
struct Book {
    bids: Vec<(String, serde_json::Value, serde_json::Value)>,
    asks: Vec<(String, serde_json::Value, serde_json::Value)>,
    auction_mode: bool,
    time: String,
}

const UNITS_PER_TICK: u128 = 1_000_000;
const DECIMALS: usize = 8;

/// Reads Coinbase's level-1 order book (`GET /products/BTC-USDT/book?level=1`) into a quote.
///
/// The quote is the mid of the best bid and ask in ticks of 0.01 USDT, rounded down, dated by the
/// book's own `time` to the microsecond, rounded down. The ticker is not used: its time is the
/// last trade's, which on a thin market is minutes old.
///
/// # Errors
///
/// Fails if a field is missing, the book is in an auction, a side is empty, a price is not a
/// plain decimal with at most 8 places, the bid or ask is zero, the bid is above the ask, the
/// mid rounds to zero, or the time is not RFC 3339.
pub fn parse_book(json: &[u8]) -> Result<Quote, FeedError> {
    let t: Book = serde_json::from_slice(json).map_err(|e| FeedError(e.to_string()))?;
    if t.auction_mode {
        return Err(FeedError("the book is in an auction".into()));
    }
    let (Some(best_bid), Some(best_ask)) = (t.bids.first(), t.asks.first()) else {
        return Err(FeedError("the book has an empty side".into()));
    };
    let (bid, ask) = (units(&best_bid.0)?, units(&best_ask.0)?);
    if bid == 0 || ask == 0 || bid > ask {
        return Err(FeedError(format!(
            "not a sane quote: bid {} ask {}",
            best_bid.0, best_ask.0
        )));
    }
    let total = bid
        .checked_add(ask)
        .ok_or_else(|| FeedError("prices overflow".into()))?;
    let ticks = total
        .checked_div(UNITS_PER_TICK.saturating_mul(2))
        .unwrap_or(0);
    let mid = u64::try_from(ticks).map_err(|e| FeedError(e.to_string()))?;
    if mid == 0 {
        return Err(FeedError("a mid of zero".into()));
    }
    let time = OffsetDateTime::parse(&t.time, &Rfc3339).map_err(|e| FeedError(e.to_string()))?;
    let micros = u128::try_from(time.unix_timestamp_nanos())
        .ok()
        .and_then(|n| n.checked_div(1_000))
        .and_then(|m| u64::try_from(m).ok())
        .ok_or_else(|| FeedError("a time before 1970".into()))?;
    Ok(Quote {
        mid: Price::new(mid),
        time: UtcMicros::new(micros),
    })
}

fn units(s: &str) -> Result<u128, FeedError> {
    let bad = || FeedError(format!("not a plain decimal: {s}"));
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    if whole.is_empty()
        || frac.len() > DECIMALS
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(bad());
    }
    let digits = format!("{whole}{frac:0<DECIMALS$}");
    digits.parse().map_err(|_e| bad())
}

/// Coinbase's level-1 order book for BTC-USDT.
pub const COINBASE_BOOK: &str = "https://api.exchange.coinbase.com/products/BTC-USDT/book?level=1";

const FETCH_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_BODY: usize = 64 * 1024;

/// Fetches Coinbase's level-1 book over verified TLS (spec 1 rule 3).
#[derive(Debug, Clone)]
pub struct Coinbase {
    client: reqwest::Client,
    url: reqwest::Url,
}

impl Coinbase {
    /// A client for `url` that trusts the system's certificate authorities.
    ///
    /// # Errors
    ///
    /// Fails if `url` is not an `https` address or the client cannot be built.
    pub fn new(url: &str) -> Result<Self, FeedError> {
        Self::build(url, reqwest::Client::builder())
    }

    /// A client for `url` that trusts only the certificate authorities in `pem`.
    ///
    /// # Errors
    ///
    /// Fails if `url` is not an `https` address, `pem` holds no certificate, or the client
    /// cannot be built.
    pub fn with_roots(url: &str, pem: &[u8]) -> Result<Self, FeedError> {
        let certs = reqwest::Certificate::from_pem_bundle(pem).map_err(fail)?;
        if certs.is_empty() {
            return Err(FeedError("no certificate in the bundle".to_owned()));
        }
        Self::build(url, reqwest::Client::builder().tls_certs_only(certs))
    }

    fn build(url: &str, builder: reqwest::ClientBuilder) -> Result<Self, FeedError> {
        let url = reqwest::Url::parse(url).map_err(fail)?;
        if url.scheme() != "https" {
            return Err(FeedError(format!("{url} is not https")));
        }
        let client = builder
            .https_only(true)
            .timeout(FETCH_TIMEOUT)
            .user_agent(concat!("fbx-exchange/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(fail)?;
        Ok(Self { client, url })
    }

    /// Fetches and reads the book once.
    ///
    /// # Errors
    ///
    /// Fails on a network or TLS error, a status other than 200, a body over 64 KiB, or a body
    /// [`parse_book`] refuses.
    pub async fn fetch(&self) -> Result<Quote, FeedError> {
        let response = self
            .client
            .get(self.url.clone())
            .send()
            .await
            .map_err(fail)?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(FeedError(format!("status {}", response.status())));
        }
        let mut response = response;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(fail)? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_BODY {
                return Err(FeedError("a book body over 64 KiB".to_owned()));
            }
        }
        parse_book(&body)
    }
}

fn fail(e: impl std::error::Error) -> FeedError {
    let mut text = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        text = format!("{text}: {c}");
        cause = c.source();
    }
    FeedError(text)
}
