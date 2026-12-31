use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::{Map, Value};

use crate::custody_kinds::ledger_of;
use crate::error::JournalError;
use crate::hash::parse_hex32;
use crate::record::format_time;
use crate::{BOOK, ETH_BOOK, UtcMicros};

const MAX_PRICE_USDT: u64 = 1_000_000_000_000;
pub(crate) const MAX_PRICE_CENTS: u128 = 100_000_000_000_000;
const MAX_PREMIUM_TICKS: u128 = 100_000_000_000;
const MAX_ACCOUNT_LOTS: u128 = 8;
pub(crate) const COVER_SATS: u128 = 100_000;

/// The immutable wire name of a spot or option book.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BookId {
    /// The BTC-USDT spot book.
    Spot,
    /// The ETH-USDT spot book.
    EthSpot,
    /// A BTC option series.
    Option(SeriesId),
}

impl FromStr for BookId {
    type Err = JournalError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            BOOK => Ok(Self::Spot),
            ETH_BOOK => Ok(Self::EthSpot),
            _ => s.parse().map(Self::Option),
        }
    }
}

impl fmt::Display for BookId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spot => f.write_str(BOOK),
            Self::EthSpot => f.write_str(ETH_BOOK),
            Self::Option(series) => fmt::Display::fmt(series, f),
        }
    }
}

/// The immutable name and expiry of a BTC option series.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeriesId {
    name: String,
    expiry: UtcMicros,
}

impl SeriesId {
    /// Names a daily call with a whole-USDT strike.
    ///
    /// # Errors
    ///
    /// Fails if the timestamp or strike is outside the series name's domain.
    pub fn call(expiry: UtcMicros, strike_usdt: u128) -> Result<Self, JournalError> {
        let date = format_time(expiry)?;
        let part = |start, end| {
            date.get(start..end)
                .ok_or_else(|| JournalError::new("invalid expiry", &date))
        };
        let book: Self = format!(
            "btc-{}{}{}-{}{}-{strike_usdt}-c",
            part(0, 4)?,
            part(5, 7)?,
            part(8, 10)?,
            part(11, 13)?,
            part(14, 16)?,
        )
        .parse()?;
        if book.expiry() != expiry {
            return Err(JournalError::new("expiry is not a UTC minute", date));
        }
        Ok(book)
    }

    /// The strike named in the series ID, in cents per BTC.
    #[must_use]
    pub fn strike_cents(&self) -> u128 {
        self.name
            .split('-')
            .nth(3)
            .and_then(|strike| strike.parse::<u128>().ok())
            .and_then(|strike| strike.checked_mul(100))
            .unwrap_or_default()
    }

    /// The canonical series name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.name
    }

    /// The UTC expiry named in the series ID.
    #[must_use]
    pub const fn expiry(&self) -> UtcMicros {
        self.expiry
    }
}

impl FromStr for SeriesId {
    type Err = JournalError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || JournalError::new("invalid option book", s);
        let mut parts = s.split('-');
        let (Some("btc"), Some(date), Some(clock), Some(strike), Some("c"), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(bad());
        };
        if date.len() != 8
            || clock.len() != 4
            || ![date, clock, strike]
                .iter()
                .all(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
            || strike.starts_with('0')
            || !strike
                .parse::<u64>()
                .is_ok_and(|amount| (1..=MAX_PRICE_USDT).contains(&amount))
        {
            return Err(bad());
        }
        let expiry = UtcMicros::parse(&format!(
            "{}-{}-{}T{}:{}:00.000000Z",
            &date[..4],
            &date[4..6],
            &date[6..],
            &clock[..2],
            &clock[2..]
        ))
        .map_err(|error| JournalError::new("invalid option book expiry", error))?;
        Ok(Self {
            name: s.to_owned(),
            expiry,
        })
    }
}

impl fmt::Display for SeriesId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

impl Serialize for SeriesId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SeriesId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(de::Error::custom)
    }
}

mod utc {
    use super::{Deserialize, Deserializer, Serializer, UtcMicros, de, format_time};

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "Serde's field serializer takes the field by reference"
    )]
    pub(super) fn serialize<S: Serializer>(
        value: &UtcMicros,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format_time(*value).map_err(serde::ser::Error::custom)?)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<UtcMicros, D::Error> {
        UtcMicros::parse(&String::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}

mod amount {
    use super::{Deserialize, Deserializer, Serialize, Serializer, Value, de, fmt};
    use crate::kinds::decimal;

    struct Decimal(u128);

    impl Serialize for Decimal {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_str(&self.0)
        }
    }

    impl<'de> Deserialize<'de> for Decimal {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            decimal(&Value::String(String::deserialize(deserializer)?))
                .map(Self)
                .map_err(de::Error::custom)
        }
    }

    pub(super) fn serialize<S: Serializer>(
        value: &impl fmt::Display,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_str(value)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<u128, D::Error> {
        Decimal::deserialize(deserializer).map(|value| value.0)
    }

    pub(super) mod optional {
        use super::{Decimal, Deserialize, Deserializer, Serialize, Serializer};

        #[expect(
            clippy::ref_option,
            reason = "Serde's field serializer takes the field by reference"
        )]
        pub(in crate::options) fn serialize<S: Serializer>(
            value: &Option<u128>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            value.map(Decimal).serialize(serializer)
        }

        pub(in crate::options) fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<u128>, D::Error> {
            Option::<Decimal>::deserialize(deserializer).map(|value| value.map(|amount| amount.0))
        }
    }

    pub(super) mod band {
        use super::{Decimal, Deserialize, Deserializer, Serialize, Serializer};

        pub(in crate::options) fn serialize<S: Serializer>(
            value: &[u128; 2],
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            value.map(Decimal).serialize(serializer)
        }

        pub(in crate::options) fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<[u128; 2], D::Error> {
            <[Decimal; 2]>::deserialize(deserializer).map(|value| value.map(|amount| amount.0))
        }
    }
}

/// A usable primary observation or a typed gap, in Coinbase and OKX order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "status", deny_unknown_fields)]
pub enum OptionSource {
    /// A usable source observation.
    Quote {
        /// Best bid as an exact decimal in USDT per BTC.
        bid: String,
        /// Best ask as an exact decimal in USDT per BTC.
        ask: String,
        /// Bid size in satoshis.
        #[serde(with = "amount")]
        bid_size_sats: u128,
        /// Ask size in satoshis.
        #[serde(with = "amount")]
        ask_size_sats: u128,
        /// Time on the source.
        #[serde(with = "utc")]
        provider_time: UtcMicros,
        /// Time captured at the exchange.
        #[serde(with = "utc")]
        received_time: UtcMicros,
        /// Provider sequence if available.
        sequence: Option<u64>,
    },
    /// The slot has no observation.
    Missing,
    /// The observation is too old for this slot.
    Stale,
    /// The observation was malformed or ineligible.
    Invalid,
    /// The observation exceeded the accepted price domain.
    OutOfDomain,
}

/// How an opening short is covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum OptionCover {
    /// BTC cover.
    Btc,
}

/// A change to an accepted option order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum OptionOrderChange {
    /// Cancel its remaining amount.
    Cancel,
    /// Expire its remaining amount.
    Expire,
    /// The order already filled.
    AlreadyFilled,
    /// The order already expired.
    AlreadyExpired,
    /// The order was already cancelled.
    AlreadyCancelled,
}

/// The position effect chosen on order entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionEffect {
    /// Buy a new long lot.
    OpenLong,
    /// Sell a new short lot.
    OpenShort,
    /// Sell an existing long lot.
    CloseLong,
    /// Buy back an existing short lot.
    CloseShort,
}

/// The side of an option position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionSide {
    /// Holder.
    Long,
    /// Writer.
    Short,
}

/// A change to a position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionLotAction {
    /// Add contracts.
    Open,
    /// Remove contracts.
    Close,
}

/// How long an option order lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionTimeInForce {
    /// Good until cancelled.
    Gtc,
    /// Immediate or cancel at the eligible auction.
    Ioc,
}

/// An asset used by option balances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OptionAsset {
    /// Bitcoin, counted in satoshis.
    Btc,
    /// USDT, counted in micro-USDT.
    Usdt,
}

/// Why an earlier fixing step did not produce a price.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionFixingFailure {
    /// Insufficient eligible observations.
    Coverage,
    /// The eligible slots have too long a gap.
    Gap,
    /// No anchor of the required age.
    Anchor,
    /// The step is outside the S1 ladder.
    Disabled,
    /// The delayed fixing window ended.
    Deadline,
}

/// Why a consecutive range of eligible option slots could not seal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionSkipReason {
    /// Clock fault.
    Clock,
    /// Records unavailable.
    Records,
    /// Previous outcome outstanding.
    Outcome,
    /// Writer reached a later slot.
    Late,
    /// Writer stopped.
    Restart,
    /// Market halted.
    MarketHalted,
}

/// A reason an order or a change was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionOrderRejection {
    /// The series is at capacity.
    Capacity,
    /// No usable reference is available.
    NoReference,
    /// The order's premium is outside the band.
    Collar,
    /// The series has reached cutoff.
    Cutoff,
    /// The named funds or lots would be over-reserved.
    OverReserve,
    /// The named position is stale.
    StalePosition,
    /// The order could cross another order of the same account.
    SelfTrade,
    /// The short has no eligible cover.
    Uncovered,
    /// The requested lots or premium were zero.
    InvalidOrder,
    /// The requested premium is above the accepted domain.
    PriceDomain,
    /// The settlement house has insufficient float for the covered short.
    HouseFloat,
}

/// The reason an auction held its orders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionHold {
    /// No usable mark was frozen for this batch.
    NoReference,
    /// The candidate clearing price was outside the frozen band.
    Collar,
}

/// The option-specific kind and body of a format-3 record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "snake_case",
    tag = "kind",
    content = "body",
    deny_unknown_fields
)]
pub enum OptionEvent {
    /// List an immutable option series.
    #[serde(rename = "option_listed")]
    Listed {
        /// Canonical series name.
        book: SeriesId,
        /// Admission cutoff.
        #[serde(with = "utc")]
        cutoff: UtcMicros,
        /// Expiry named in the series ID.
        #[serde(with = "utc")]
        expiry: UtcMicros,
        /// Phase on the shared seal grid.
        phase: u8,
        /// The listing index in cents per BTC.
        #[serde(with = "amount")]
        index_cents: u128,
        /// The dual-source sample that fixes the listing index.
        sample: u64,
    },
    /// Close admission for a series.
    #[serde(rename = "option_cutoff")]
    Cutoff {
        /// Closed series.
        book: SeriesId,
        /// The scheduled cutoff.
        #[serde(with = "utc")]
        cutoff: UtcMicros,
        /// Inclusive end of the cutoff and order expiry transaction.
        last_seq: u64,
    },
    /// Archive a settled series.
    #[serde(rename = "option_archived")]
    Archived {
        /// Archived series.
        book: SeriesId,
        /// The settlement record number.
        settlement: u64,
    },
    /// One immutable minute slot shared by all expiries.
    #[serde(rename = "option_sample")]
    Sample {
        /// Scheduled sample time.
        #[serde(with = "utc")]
        slot: UtcMicros,
        /// Source observations in fixed order.
        sources: Box<[OptionSource; 2]>,
        /// Whether the capture clock was healthy at the slot.
        clock_healthy: bool,
    },
    /// The rounded model mark and band used to admit or seal orders.
    #[serde(rename = "option_mark")]
    Mark {
        /// Series being valued.
        book: SeriesId,
        /// The immutable observations used by the model.
        sample: u64,
        /// The model version.
        model_version: u32,
        /// The dual index in cents per BTC.
        #[serde(with = "amount")]
        index_cents: u128,
        /// The volatility input in parts per million.
        volatility_ppm: u32,
        /// The rounded premium in ticks.
        #[serde(with = "amount")]
        mark_ticks: u128,
        /// The low and high auction band limits in ticks.
        #[serde(with = "amount::band")]
        band_ticks: [u128; 2],
    },
    /// Consecutive missed slots of one cause.
    #[serde(rename = "option_skip_range")]
    SkipRange {
        /// Series with work awaiting a seal.
        book: SeriesId,
        /// First skipped slot.
        #[serde(with = "utc")]
        first: UtcMicros,
        /// Last skipped slot.
        #[serde(with = "utc")]
        last: UtcMicros,
        /// Reason common to the range.
        reason: OptionSkipReason,
    },
    /// An accepted option order.
    #[serde(rename = "option_order")]
    Order {
        /// Order book.
        book: SeriesId,
        /// Client id in the book and account scope.
        client_id: u64,
        /// Position effect.
        effect: OptionEffect,
        /// Cover named by an opening short.
        cover: Option<OptionCover>,
        /// Number of contracts.
        #[serde(with = "amount")]
        lots: u128,
        /// Limit premium ticks.
        #[serde(with = "amount")]
        limit_ticks: u128,
        /// Order lifetime.
        tif: OptionTimeInForce,
        /// Reference evidence sequence number.
        mark_seq: u64,
    },
    /// A refused request in an option book.
    #[serde(rename = "option_order_rejected")]
    OrderRejected {
        /// Series where the request was made.
        book: SeriesId,
        /// Client id in the book and account scope.
        client_id: u64,
        /// The attempted position effect.
        effect: OptionEffect,
        /// The attempted cover.
        cover: Option<OptionCover>,
        /// The requested number of contracts.
        #[serde(with = "amount")]
        lots: u128,
        /// Requested premium ticks, absent for an out-of-domain premium.
        #[serde(with = "amount::optional")]
        limit_ticks: Option<u128>,
        /// The requested order lifetime.
        tif: OptionTimeInForce,
        /// The mark used to check admission when one was available.
        mark_seq: Option<u64>,
        /// Why the request was refused.
        reason: OptionOrderRejection,
    },
    /// A queued or applied order change.
    #[serde(rename = "option_order_change")]
    OrderChange {
        /// Order book.
        book: SeriesId,
        /// Accepted order's sequence number.
        order: u64,
        /// Whether the request is queued behind a seal.
        queued: bool,
        /// The queued request's sequence number when this record applies it.
        queued_at: Option<u64>,
        /// The initiating cross-book cancel-all, if this is an initial response to it.
        cancel_all: Option<u64>,
        /// Change to apply.
        change: OptionOrderChange,
    },
    /// The locks attributable to one order.
    #[serde(rename = "option_reserve")]
    Reserve {
        /// Order book.
        book: SeriesId,
        /// Accepted order's sequence number.
        order: u64,
        /// Long contracts locked.
        #[serde(with = "amount")]
        long_lots: u128,
        /// Short contracts locked.
        #[serde(with = "amount")]
        short_lots: u128,
        /// Satoshis reserved.
        #[serde(with = "amount")]
        btc_sats: u128,
        /// Micro-USDT reserved.
        #[serde(with = "amount")]
        usdt_micros: u128,
    },
    /// Seal the orders of one series.
    #[serde(rename = "option_seal")]
    Seal {
        /// Sealed series.
        book: SeriesId,
        /// Scheduled seal time.
        #[serde(with = "utc")]
        scheduled: UtcMicros,
        /// Version of the mark model.
        model_version: u32,
        /// Sequence of frozen reference evidence.
        mark_seq: Option<u64>,
        /// Frozen rounded reference premium.
        #[serde(with = "amount::optional")]
        reference_ticks: Option<u128>,
        /// Lowercase hex commitment to the sealed book.
        commitment: String,
    },
    /// The result for a sealed series.
    #[serde(rename = "option_outcome")]
    Outcome {
        /// Series clearing.
        book: SeriesId,
        /// Seal sequence number.
        batch: u64,
        /// Single price if cleared.
        #[serde(with = "amount::optional")]
        price_ticks: Option<u128>,
        /// Number of contracts cleared.
        #[serde(with = "amount")]
        lots: u128,
        /// The reason for a hold, or null after a clear or no trade.
        hold: Option<OptionHold>,
        /// Inclusive end of the outcome transaction.
        last_seq: u64,
    },
    /// One filled order in a series.
    #[serde(rename = "option_fill")]
    Fill {
        /// Filled series.
        book: SeriesId,
        /// Seal sequence number.
        batch: u64,
        /// Filled order sequence number.
        order: u64,
        /// Number of contracts filled.
        #[serde(with = "amount")]
        lots: u128,
        /// Premium per contract.
        #[serde(with = "amount")]
        price_ticks: u128,
        /// Fee paid in micro-USDT.
        #[serde(with = "amount")]
        fee_micros: u128,
    },
    /// Update an account's tie rotation in a series.
    #[serde(rename = "option_rotation")]
    Rotation {
        /// Series whose rotation changed.
        book: SeriesId,
        /// Seal sequence number.
        batch: u64,
        /// New rotation number.
        rotation: u64,
    },
    /// Open or close part of a lot.
    #[serde(rename = "option_position")]
    Position {
        /// Series of the lot.
        book: SeriesId,
        /// Opening position's record number.
        lot: u64,
        /// The accepted order that produced the position change.
        order: u64,
        /// Long or short.
        side: OptionSide,
        /// Number of contracts changed.
        #[serde(with = "amount")]
        contracts: u128,
        /// Direction of the change.
        action: OptionLotAction,
    },
    /// An account balance affected by the series.
    #[serde(rename = "option_balance")]
    Balance {
        /// Series causing the change.
        book: SeriesId,
        /// Balance asset.
        asset: OptionAsset,
        /// Available units of the asset.
        #[serde(with = "amount")]
        available: u128,
        /// Units reserved in orders for this series.
        #[serde(with = "amount")]
        order_reserved: u128,
        /// Units reserved in positions for this series.
        #[serde(with = "amount")]
        position_reserved: u128,
    },
    /// Fix a price for all the series of an expiry.
    #[serde(rename = "option_fixing")]
    Fixing {
        /// Expiry shared by the fixing.
        #[serde(with = "utc")]
        expiry: UtcMicros,
        /// Decisive UTC minute of the fixing ladder.
        #[serde(with = "utc")]
        evaluated_at: UtcMicros,
        /// Fix in cents per BTC.
        #[serde(with = "amount")]
        price_cents: u128,
        /// Successful ladder step.
        step: u8,
        /// Ordered evidence record numbers.
        evidence: Vec<u64>,
        /// Slot-validity bit mask.
        valid_slots: u32,
        /// Failures in ladder order.
        earlier_failures: Vec<OptionFixingFailure>,
    },
    /// The atomic settlement summary for a series.
    #[serde(rename = "option_settlement")]
    Settlement {
        /// Settled series.
        book: SeriesId,
        /// Fixing record number.
        fixing: u64,
        /// Micro-USDT per contract.
        #[serde(with = "amount")]
        payout_micros: u128,
        /// Total contracts on each side.
        #[serde(with = "amount")]
        contracts: u128,
        /// Inclusive end of the settlement transaction.
        last_seq: u64,
    },
    /// An exercise, assignment or worthless expiration.
    #[serde(rename = "option_exercise")]
    Exercise {
        /// Expiring series.
        book: SeriesId,
        /// Lot being closed.
        lot: u64,
        /// Long exercise or short assignment.
        side: OptionSide,
        /// Contracts closed.
        #[serde(with = "amount")]
        contracts: u128,
        /// Total value in micro-USDT.
        #[serde(with = "amount")]
        payout_micros: u128,
    },
    /// A BTC cover transfer and its cash and in-kind legs.
    #[serde(rename = "option_conversion")]
    Conversion {
        /// Settled series.
        book: SeriesId,
        /// Covered short lot's opening record number.
        lot: u64,
        /// Zero-based contract ordinal within the opening short.
        ordinal: u8,
        /// Surviving long lot's opening record number.
        long_lot: u64,
        /// Zero-based contract ordinal within the opening long.
        long_ordinal: u8,
        /// Satoshis transferred to the house.
        #[serde(with = "amount")]
        sats: u128,
        /// Micro-USDT paid by the house.
        #[serde(with = "amount")]
        usdt_micros: u128,
        /// Satoshis paid to the long.
        #[serde(with = "amount")]
        in_kind_sats: u128,
    },
}

impl OptionEvent {
    pub(crate) const fn kind(&self) -> &'static str {
        match self {
            Self::Listed { .. } => "option_listed",
            Self::Cutoff { .. } => "option_cutoff",
            Self::Archived { .. } => "option_archived",
            Self::Sample { .. } => "option_sample",
            Self::Mark { .. } => "option_mark",
            Self::SkipRange { .. } => "option_skip_range",
            Self::Order { .. } => "option_order",
            Self::OrderRejected { .. } => "option_order_rejected",
            Self::OrderChange { .. } => "option_order_change",
            Self::Reserve { .. } => "option_reserve",
            Self::Seal { .. } => "option_seal",
            Self::Outcome { .. } => "option_outcome",
            Self::Fill { .. } => "option_fill",
            Self::Rotation { .. } => "option_rotation",
            Self::Position { .. } => "option_position",
            Self::Balance { .. } => "option_balance",
            Self::Fixing { .. } => "option_fixing",
            Self::Settlement { .. } => "option_settlement",
            Self::Exercise { .. } => "option_exercise",
            Self::Conversion { .. } => "option_conversion",
        }
    }

    /// The series if this event belongs to a particular book.
    #[must_use]
    pub const fn series(&self) -> Option<&SeriesId> {
        match self {
            Self::Listed { book, .. }
            | Self::Cutoff { book, .. }
            | Self::Archived { book, .. }
            | Self::Mark { book, .. }
            | Self::SkipRange { book, .. }
            | Self::Order { book, .. }
            | Self::OrderRejected { book, .. }
            | Self::OrderChange { book, .. }
            | Self::Reserve { book, .. }
            | Self::Seal { book, .. }
            | Self::Outcome { book, .. }
            | Self::Fill { book, .. }
            | Self::Rotation { book, .. }
            | Self::Position { book, .. }
            | Self::Balance { book, .. }
            | Self::Settlement { book, .. }
            | Self::Exercise { book, .. }
            | Self::Conversion { book, .. } => Some(book),
            Self::Sample { .. } | Self::Fixing { .. } => None,
        }
    }
}

impl OptionEvent {
    pub(crate) fn from_body(kind: &str, body: Value) -> Result<Self, JournalError> {
        let value = Value::Object(Map::from_iter([
            ("kind".to_owned(), Value::String(kind.to_owned())),
            ("body".to_owned(), body),
        ]));
        serde_json::from_value(value)
            .map_err(|error| JournalError::new("option record body", error))
    }

    pub(crate) fn body_value(&self) -> Result<Value, JournalError> {
        let mut value = serde_json::to_value(self)
            .map_err(|error| JournalError::new("option record body", error))?;
        value
            .as_object_mut()
            .and_then(|object| object.remove("body"))
            .ok_or_else(|| JournalError::new("missing option record body", self.kind()))
    }

    pub(crate) fn check(
        &self,
        account: Option<fbx_core::AccountId>,
        sequence: u64,
        time: UtcMicros,
    ) -> Result<(), JournalError> {
        let needs_account = matches!(
            self,
            Self::Order { .. }
                | Self::OrderRejected { .. }
                | Self::OrderChange { .. }
                | Self::Reserve { .. }
                | Self::Fill { .. }
                | Self::Rotation { .. }
                | Self::Position { .. }
                | Self::Balance { .. }
                | Self::Exercise { .. }
                | Self::Conversion { .. }
        );
        let ledger_account = account.and_then(ledger_of).is_some();
        if account.is_some() != needs_account
            || ledger_account && !matches!(self, Self::Balance { .. })
        {
            return Err(JournalError::new(
                "invalid account for option kind",
                self.kind(),
            ));
        }
        if !self.valid_body(sequence, time)? {
            return Err(JournalError::new("invalid option record body", self.kind()));
        }
        Ok(())
    }

    #[expect(clippy::too_many_lines, reason = "the match checks each option kind")]
    fn valid_body(&self, sequence: u64, time: UtcMicros) -> Result<bool, JournalError> {
        let earlier = |number| (1..sequence).contains(&number);
        let group_end = |last| last >= sequence;
        Ok(match self {
            Self::Listed {
                book,
                cutoff,
                expiry,
                phase,
                index_cents,
                sample,
            } => {
                book.expiry() == *expiry
                    && cutoff < expiry
                    && time < *cutoff
                    && *phase == 0
                    && index_price(*index_cents)
                    && earlier(*sample)
            }
            Self::Cutoff {
                book,
                cutoff,
                last_seq,
            } => *cutoff < book.expiry() && *cutoff <= time && group_end(*last_seq),
            Self::Sample {
                slot,
                sources,
                clock_healthy,
            } => {
                *slot <= time
                    && format_time(*slot)?.ends_with(":30.000000Z")
                    && sources.iter().all(|source| match source {
                        OptionSource::Quote {
                            bid,
                            ask,
                            bid_size_sats,
                            ask_size_sats,
                            provider_time,
                            received_time,
                            ..
                        } => {
                            *clock_healthy
                                && ordered_quotes(bid, ask)
                                && *bid_size_sats > 0
                                && *ask_size_sats > 0
                                && provider_time <= slot
                                && received_time <= slot
                        }
                        OptionSource::Missing => true,
                        OptionSource::Invalid | OptionSource::Stale | OptionSource::OutOfDomain => {
                            *clock_healthy
                        }
                    })
            }
            Self::Mark {
                sample,
                model_version,
                index_cents,
                volatility_ppm,
                mark_ticks,
                band_ticks: [low, high],
                ..
            } => {
                earlier(*sample)
                    && *model_version == 1
                    && index_price(*index_cents)
                    && (300_000..=2_000_000).contains(volatility_ppm)
                    && *mark_ticks <= MAX_PREMIUM_TICKS
                    && *low > 0
                    && low <= high
                    && *high <= MAX_PREMIUM_TICKS
            }
            Self::SkipRange {
                book, first, last, ..
            } => first <= last && *last <= time && *last < book.expiry(),
            Self::Order {
                effect,
                cover,
                lots,
                limit_ticks,
                mark_seq,
                ..
            } => {
                (1..=MAX_ACCOUNT_LOTS).contains(lots)
                    && premium_price(*limit_ticks)
                    && earlier(*mark_seq)
                    && (*effect == OptionEffect::OpenShort) == cover.is_some()
            }
            Self::Seal {
                book,
                scheduled,
                model_version,
                mark_seq,
                reference_ticks,
                commitment,
            } => {
                parse_hex32(commitment)?;
                *scheduled <= time
                    && time < book.expiry()
                    && *model_version == 1
                    && mark_seq.is_none_or(earlier)
                    && reference_ticks.is_none_or(premium_price)
                    && reference_ticks.is_some() == mark_seq.is_some()
            }
            Self::Outcome {
                batch,
                price_ticks,
                lots,
                hold,
                last_seq,
                ..
            } => {
                earlier(*batch)
                    && (*lots > 0) == price_ticks.is_some()
                    && price_ticks.is_none_or(premium_price)
                    && (hold.is_none() || price_ticks.is_none())
                    && group_end(*last_seq)
            }
            Self::Fill {
                batch,
                order,
                lots,
                price_ticks,
                ..
            } => {
                earlier(*batch)
                    && earlier(*order)
                    && *order < *batch
                    && (1..=MAX_ACCOUNT_LOTS).contains(lots)
                    && premium_price(*price_ticks)
            }
            Self::Fixing {
                expiry,
                evaluated_at,
                step,
                price_cents,
                evidence,
                valid_slots,
                earlier_failures,
            } => {
                *evaluated_at <= time
                    && format_time(*expiry)?.ends_with(":00.000000Z")
                    && format_time(*evaluated_at)?.ends_with(":00.000000Z")
                    && fixing_time(*step, *expiry, *evaluated_at)
                    && valid_failures(*step, earlier_failures)
                    && index_price(*price_cents)
                    && *valid_slots < (1 << 30)
                    && (!matches!(step, 4 | 7) || *valid_slots == 0)
                    && evidence.first().is_some_and(|first| earlier(*first))
                    && evidence.last().is_some_and(|last| earlier(*last))
                    && evidence.windows(2).all(|pair| pair[0] < pair[1])
            }
            Self::OrderRejected {
                mark_seq,
                limit_ticks,
                reason,
                ..
            } => {
                mark_seq.is_none_or(earlier)
                    && limit_ticks.is_none_or(|limit| limit <= MAX_PREMIUM_TICKS)
                    && (limit_ticks.is_none() == (*reason == OptionOrderRejection::PriceDomain))
            }
            Self::OrderChange {
                order,
                queued,
                queued_at,
                cancel_all,
                change,
                ..
            } => {
                earlier(*order)
                    && queued_at.is_none_or(|seq| earlier(seq) && seq > *order && !queued)
                    && cancel_all.is_none_or(|seq| {
                        earlier(seq)
                            && seq > *order
                            && queued_at.is_none()
                            && *change == OptionOrderChange::Cancel
                    })
                    && (!queued || *change == OptionOrderChange::Cancel)
                    && (*change != OptionOrderChange::Expire || queued_at.is_none())
            }
            Self::Settlement {
                fixing, last_seq, ..
            } => earlier(*fixing) && group_end(*last_seq),
            Self::Reserve { order, .. } => earlier(*order),
            Self::Archived { settlement, .. } => earlier(*settlement),
            Self::Conversion {
                lot,
                ordinal,
                long_lot,
                long_ordinal,
                sats,
                in_kind_sats,
                ..
            } => {
                earlier(*lot)
                    && earlier(*long_lot)
                    && lot != long_lot
                    && u128::from(*ordinal) < MAX_ACCOUNT_LOTS
                    && u128::from(*long_ordinal) < MAX_ACCOUNT_LOTS
                    && sats
                        .checked_add(*in_kind_sats)
                        .is_some_and(|total| total <= COVER_SATS)
            }
            Self::Rotation {
                batch, rotation, ..
            } => earlier(*batch) && *rotation > 0,
            Self::Position {
                lot,
                order,
                contracts,
                action,
                ..
            } => {
                earlier(*order)
                    && (1..=MAX_ACCOUNT_LOTS).contains(contracts)
                    && match action {
                        OptionLotAction::Open => *lot == sequence,
                        OptionLotAction::Close => earlier(*lot),
                    }
            }
            Self::Exercise { lot, contracts, .. } => {
                earlier(*lot) && (1..=MAX_ACCOUNT_LOTS).contains(contracts)
            }
            Self::Balance { .. } => true,
        })
    }
}

fn index_price(price: u128) -> bool {
    (1..=MAX_PRICE_CENTS).contains(&price)
}

fn premium_price(price: u128) -> bool {
    (1..=MAX_PREMIUM_TICKS).contains(&price)
}

fn fixing_time(step: u8, expiry: UtcMicros, evaluated: UtcMicros) -> bool {
    match step {
        1 | 2 | 4 => evaluated == expiry,
        6 => evaluated > expiry,
        7 => evaluated >= expiry,
        _ => false,
    }
}

fn valid_failures(step: u8, failures: &[OptionFixingFailure]) -> bool {
    use OptionFixingFailure::{Anchor, Coverage, Deadline, Disabled, Gap};

    usize::from(step).checked_sub(1) == Some(failures.len())
        && failures.iter().enumerate().all(|(index, reason)| {
            matches!(
                (index, reason),
                (0 | 1, Coverage | Gap) | (2 | 4, Disabled) | (3, Anchor) | (5, Deadline)
            )
        })
}

pub(crate) fn positive_decimal(value: &str) -> Option<(&str, &str)> {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let valid = !whole.is_empty()
        && fraction.len() <= 12
        && whole.parse::<u64>().is_ok_and(|amount| {
            amount < MAX_PRICE_USDT || amount == MAX_PRICE_USDT && fraction.is_empty()
        })
        && (whole == "0" || !whole.starts_with('0'))
        && whole.bytes().all(|byte| byte.is_ascii_digit())
        && fraction.bytes().all(|byte| byte.is_ascii_digit())
        && (!value.contains('.') || !fraction.is_empty() && !fraction.ends_with('0'))
        && (whole != "0" || !fraction.is_empty());
    valid.then_some((whole, fraction))
}

fn ordered_quotes(bid: &str, ask: &str) -> bool {
    let (Some((bid_whole, bid_fraction)), Some((ask_whole, ask_fraction))) =
        (positive_decimal(bid), positive_decimal(ask))
    else {
        return false;
    };
    (bid_whole.len(), bid_whole, bid_fraction) <= (ask_whole.len(), ask_whole, ask_fraction)
}
