use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::{Map, Value};

use crate::custody_kinds::ledger_of;
use crate::error::JournalError;
use crate::hash::parse_hex32;
use crate::record::{MAX_JSON_INT, format_time};
use crate::{BOOK, UtcMicros};

/// The immutable wire name of a spot or option book.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BookId {
    /// The BTC-USDT spot book.
    Spot,
    /// A BTC option series.
    Option(SeriesId),
}

impl FromStr for BookId {
    type Err = JournalError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == BOOK {
            Ok(Self::Spot)
        } else {
            s.parse().map(Self::Option)
        }
    }
}

impl fmt::Display for BookId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spot => f.write_str(BOOK),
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
        let (Some("btc"), Some(date), Some(clock), Some(strike), Some("c" | "p"), None) = (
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
                .is_ok_and(|amount| (1..=MAX_JSON_INT / 100).contains(&amount))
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

/// An observation or a typed gap. The four positions are Coinbase, OKX, Kraken and Bitstamp.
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
    /// The observation diverged from the other primary.
    Diverged,
}

/// How an opening short is covered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum OptionCover {
    /// BTC cover.
    Btc,
    /// Cash cover.
    Cash,
    /// An existing long in another series.
    Leg {
        /// The pledged book.
        book: SeriesId,
        /// The long lot's record number.
        long_lot: u64,
    },
}

/// A change to an accepted option order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum OptionOrderChange {
    /// Cancel its remaining amount.
    Cancel,
    /// Expire its remaining amount.
    Expire,
    /// Lower its remaining size.
    Reduce {
        /// The new number of contracts.
        #[serde(with = "amount")]
        lots: u128,
    },
    /// Replace its price and size.
    Replace {
        /// The new number of contracts.
        #[serde(with = "amount")]
        lots: u128,
        /// The new premium in ticks.
        #[serde(with = "amount")]
        limit_ticks: u128,
        /// The observation used to admit the replacement.
        mark_seq: u64,
    },
}

/// The position effect chosen on order entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionSide {
    /// Holder.
    Long,
    /// Writer.
    Short,
}

/// A change to a position, pledge or pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionLotAction {
    /// Add contracts.
    Open,
    /// Remove contracts.
    Close,
}

/// How long an option order lives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionTimeInForce {
    /// Good until cancelled.
    Gtc,
    /// Immediate or cancel at the eligible auction.
    Ioc,
}

/// An asset used by option balances.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The spot participation guard failed.
    Participation,
    /// The delayed fixing window ended.
    Deadline,
}

/// Why a consecutive range of eligible option slots could not seal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The long lot is pledged.
    Pledged,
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
    },
    /// Close admission for a series.
    #[serde(rename = "option_cutoff")]
    Cutoff {
        /// Closed series.
        book: SeriesId,
        /// The scheduled cutoff.
        #[serde(with = "utc")]
        cutoff: UtcMicros,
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
        sources: Box<[OptionSource; 4]>,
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
        /// The requested limit premium ticks.
        #[serde(with = "amount")]
        limit_ticks: u128,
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
        /// Lot sequence number.
        lot: u64,
        /// Long or short.
        side: OptionSide,
        /// Number of contracts changed.
        #[serde(with = "amount")]
        contracts: u128,
        /// Direction of the change.
        action: OptionLotAction,
    },
    /// Lock or release a long as cover for a short.
    #[serde(rename = "option_pledge")]
    Pledge {
        /// Short series.
        book: SeriesId,
        /// Long series.
        cover_book: SeriesId,
        /// The long lot's sequence number.
        long_lot: u64,
        /// The short lot's sequence number.
        short_lot: u64,
        /// Number of pledged contracts.
        #[serde(with = "amount")]
        contracts: u128,
        /// Direction of the change.
        action: OptionLotAction,
    },
    /// Record a paired position across two series.
    #[serde(rename = "option_pair")]
    Pair {
        /// Short series.
        book: SeriesId,
        /// Long series.
        other_book: SeriesId,
        /// Long lot's sequence number.
        long_lot: u64,
        /// Short lot's sequence number.
        short_lot: u64,
        /// Number of paired contracts.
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
        /// Covered short lot's sequence number.
        lot: u64,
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
            Self::Pledge { .. } => "option_pledge",
            Self::Pair { .. } => "option_pair",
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
            | Self::Pledge { book, .. }
            | Self::Pair { book, .. }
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

    pub(crate) fn check(&self, account: Option<fbx_core::AccountId>) -> Result<(), JournalError> {
        let needs_account = matches!(
            self,
            Self::Order { .. }
                | Self::OrderRejected { .. }
                | Self::OrderChange { .. }
                | Self::Reserve { .. }
                | Self::Fill { .. }
                | Self::Rotation { .. }
                | Self::Position { .. }
                | Self::Pledge { .. }
                | Self::Pair { .. }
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
        self.check_body()
    }

    #[expect(clippy::too_many_lines, reason = "the match checks each option kind")]
    fn check_body(&self) -> Result<(), JournalError> {
        let valid = match self {
            Self::Listed {
                book,
                cutoff,
                expiry,
                phase,
                index_cents,
            } => book.expiry() == *expiry && cutoff < expiry && *phase < 20 && *index_cents > 0,
            Self::Cutoff { book, cutoff } => *cutoff < book.expiry(),
            Self::Sample { slot, sources } => sources.iter().all(|source| match source {
                OptionSource::Quote {
                    bid,
                    ask,
                    bid_size_sats,
                    ask_size_sats,
                    provider_time,
                    received_time,
                    ..
                } => {
                    ordered_quotes(bid, ask)
                        && *bid_size_sats > 0
                        && *ask_size_sats > 0
                        && provider_time <= slot
                        && received_time <= slot
                }
                OptionSource::Missing | OptionSource::Stale | OptionSource::Diverged => true,
            }),
            Self::Mark {
                sample,
                model_version,
                index_cents,
                volatility_ppm,
                band_ticks: [low, high],
                ..
            } => {
                *sample > 0
                    && *model_version > 0
                    && *index_cents > 0
                    && *volatility_ppm > 0
                    && *low > 0
                    && low <= high
            }
            Self::SkipRange {
                book, first, last, ..
            } => first <= last && *last < book.expiry(),
            Self::Order {
                book,
                effect,
                cover,
                lots,
                limit_ticks,
                mark_seq,
                ..
            } => {
                let covered = match cover {
                    Some(OptionCover::Leg {
                        book: long,
                        long_lot,
                    }) => compatible_pair(book, long) && *long_lot > 0,
                    Some(OptionCover::Btc) => book.as_str().ends_with("-c"),
                    Some(OptionCover::Cash) => book.as_str().ends_with("-p"),
                    None => true,
                };
                *lots > 0
                    && *limit_ticks > 0
                    && *mark_seq > 0
                    && (*effect == OptionEffect::OpenShort) == cover.is_some()
                    && covered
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
                *scheduled < book.expiry()
                    && *model_version > 0
                    && mark_seq.is_none_or(|number| number > 0)
                    && reference_ticks.is_none_or(|ticks| ticks > 0)
                    && (reference_ticks.is_none() || mark_seq.is_some())
            }
            Self::Outcome {
                batch,
                price_ticks,
                lots,
                hold,
                ..
            } => {
                *batch > 0
                    && (*lots > 0) == price_ticks.is_some()
                    && *price_ticks != Some(0)
                    && (hold.is_none() || price_ticks.is_none())
            }
            Self::Fill {
                batch,
                order,
                lots,
                price_ticks,
                ..
            } => *batch > 0 && *order > 0 && *lots > 0 && *price_ticks > 0,
            Self::Pledge {
                book,
                cover_book: other,
                long_lot,
                short_lot,
                contracts,
                ..
            }
            | Self::Pair {
                book,
                other_book: other,
                long_lot,
                short_lot,
                contracts,
                ..
            } => compatible_pair(book, other) && *long_lot > 0 && *short_lot > 0 && *contracts > 0,
            Self::Fixing {
                step,
                price_cents,
                evidence,
                valid_slots,
                earlier_failures,
                ..
            } => {
                (1..=7).contains(step)
                    && earlier_failures.len().checked_add(1) == Some(usize::from(*step))
                    && *price_cents > 0
                    && *valid_slots < (1 << 30)
                    && evidence.first().is_some_and(|first| *first > 0)
                    && evidence.windows(2).all(|pair| pair[0] < pair[1])
            }
            Self::OrderRejected { mark_seq, .. } => mark_seq.is_none_or(|number| number > 0),
            Self::OrderChange {
                order,
                queued,
                queued_at,
                change,
                ..
            } => {
                *order > 0
                    && queued_at.is_none_or(|seq| seq > 0 && !queued)
                    && match change {
                        OptionOrderChange::Cancel | OptionOrderChange::Expire => true,
                        OptionOrderChange::Reduce { lots } => *lots > 0,
                        OptionOrderChange::Replace {
                            lots,
                            limit_ticks,
                            mark_seq,
                        } => *lots > 0 && *limit_ticks > 0 && *mark_seq > 0,
                    }
            }
            Self::Reserve { order: seq, .. }
            | Self::Archived {
                settlement: seq, ..
            }
            | Self::Settlement { fixing: seq, .. }
            | Self::Conversion { lot: seq, .. } => *seq > 0,
            Self::Rotation {
                batch, rotation, ..
            } => *batch > 0 && *rotation > 0,
            Self::Position { lot, contracts, .. } | Self::Exercise { lot, contracts, .. } => {
                *lot > 0 && *contracts > 0
            }
            Self::Balance { .. } => true,
        };
        if !valid {
            return Err(JournalError::new("invalid option record body", self.kind()));
        }
        Ok(())
    }
}

fn compatible_pair(short: &SeriesId, long: &SeriesId) -> bool {
    short != long
        && short.expiry() == long.expiry()
        && short.as_str().as_bytes().last() == long.as_str().as_bytes().last()
}

fn positive_decimal(value: &str) -> Option<(&str, &str)> {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let valid = !whole.is_empty()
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
