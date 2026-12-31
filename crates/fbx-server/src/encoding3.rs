//! Snapshot encoding 3 (record format 1, section 8; the schema is `check/snapshot_encoding_3.md`):
//! the writer's whole state as CBOR with definite lengths, every map in the schema's field
//! order, ids and hashes as byte strings, enums as text, and a map keyed by an id as an array of
//! `[key, value]` pairs by key rising. Under a human-readable serializer the same types take the
//! schema's JSON form, which is how the tests hold them against the fixed state file.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use fbx_core::engine::{
    Account, Answer, Engine, EngineConfig, EngineState, Funds, Gone, Held, LOT_SATS, Live,
    OpenOrder, QueuedRequest, Reject, Reply, Sealed, TimeInForce,
};
use fbx_core::{AccountId, BatchId, Lots, Order, OrderId, Price, PriceRule, Rotation, Seq, Side};
use fbx_journal::{
    Checkpoint, Generation, MAX_JSON_INT, Position, RECORD_FORMAT, RecordHash, UtcMicros,
};
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::book::Book;
use crate::error::WriterError;
use crate::writer::RULE_VERSION;

/// The encoding this module writes and reads.
pub(crate) const FORMAT: u32 = 3;

/// Encodes the writer's state at `head` (record format 1, section 8).
///
/// # Errors
///
/// Fails if the state is one the writer could not have made, or a number does not fit the
/// encoding.
pub(crate) fn encode(head: Checkpoint, book: &Book) -> Result<Vec<u8>, WriterError> {
    let object = Object::from_book(head, book).map_err(WriterError::unexpected)?;
    object.check().map_err(WriterError::unexpected)?;
    let mut bytes = Vec::new();
    ciborium::into_writer(&object, &mut bytes).map_err(WriterError::unexpected)?;
    Ok(bytes)
}

/// Reads an encoding-3 object: the bytes must decode, be exactly the bytes this encoder writes
/// for what they decode to, and pass every check of the schema. The error names the first
/// check failed, for the page.
pub(crate) fn decode(bytes: &[u8]) -> Result<Object, String> {
    let object: Object = ciborium::from_reader(bytes).map_err(|e| format!("unreadable: {e}"))?;
    let mut again = Vec::new();
    ciborium::into_writer(&object, &mut again).map_err(|e| format!("unreadable: {e}"))?;
    if again != bytes {
        return Err("not encoding 3's canonical bytes for the state it holds".to_owned());
    }
    object.check()?;
    Ok(object)
}

/// A value the schema writes as text: every value has one name, and the names are the
/// schema's.
trait Named: Copy + PartialEq + 'static {
    const WHAT: &'static str;
    const ALL: &'static [Self];
    /// The values encoding 4 adds, which its book (this encoding's map) reads and encoding 3
    /// refuses.
    const LATER: &'static [Self] = &[];

    fn text(self) -> &'static str;

    fn from_text(text: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .chain(Self::LATER)
            .copied()
            .find(|v| v.text() == text)
    }
}

impl Named for Reject {
    const WHAT: &'static str = "reject";
    const ALL: &'static [Self] = &[
        Self::NoReference,
        Self::Collar,
        Self::TooLarge,
        Self::ZeroSize,
        Self::Funds,
        Self::SelfTrade,
        Self::TooManyOpen,
        Self::UnknownAccount,
        Self::AccountExists,
        Self::UnknownOrder,
        Self::AlreadyFilled,
        Self::AlreadyCancelled,
        Self::AlreadyExpired,
        Self::ChangedByFill,
        Self::FaucetUsed,
        Self::OutcomePending,
    ];
    const LATER: &'static [Self] = &[Self::Frozen, Self::PriceRange, Self::ValueTooLarge];

    fn text(self) -> &'static str {
        match self {
            Self::NoReference => "no_reference",
            Self::Collar => "collar",
            Self::TooLarge => "too_large",
            Self::ZeroSize => "zero_size",
            Self::Funds => "funds",
            Self::SelfTrade => "self_trade",
            Self::TooManyOpen => "too_many_open",
            Self::UnknownAccount => "unknown_account",
            Self::AccountExists => "account_exists",
            Self::UnknownOrder => "unknown_order",
            Self::AlreadyFilled => "already_filled",
            Self::AlreadyCancelled => "already_cancelled",
            Self::AlreadyExpired => "already_expired",
            Self::ChangedByFill => "changed_by_fill",
            Self::FaucetUsed => "faucet_used",
            Self::OutcomePending => "outcome_pending",
            Self::Frozen => "frozen",
            Self::FaucetEmpty => "faucet_empty",
            Self::PriceRange => "price_range",
            Self::ValueTooLarge => "value_too_large",
        }
    }
}

impl Named for Side {
    const WHAT: &'static str = "side";
    const ALL: &'static [Self] = &[Self::Buy, Self::Sell];

    fn text(self) -> &'static str {
        match self {
            Self::Buy => "buy",
            Self::Sell => "sell",
        }
    }
}

impl Named for TimeInForce {
    const WHAT: &'static str = "tif";
    const ALL: &'static [Self] = &[Self::GoodTillCancelled, Self::ImmediateOrCancel];

    fn text(self) -> &'static str {
        match self {
            Self::GoodTillCancelled => "gtc",
            Self::ImmediateOrCancel => "ioc",
        }
    }
}

impl Named for Gone {
    const WHAT: &'static str = "gone";
    const ALL: &'static [Self] = &[Self::Filled, Self::Cancelled, Self::Expired];

    fn text(self) -> &'static str {
        match self {
            Self::Filled => "filled",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }
}

/// The asset an open order's reserve is held in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeldAsset {
    Btc,
    Usdt,
    Eth,
}

impl Named for HeldAsset {
    const WHAT: &'static str = "held_asset";
    const ALL: &'static [Self] = &[Self::Btc, Self::Usdt];
    const LATER: &'static [Self] = &[Self::Eth];

    fn text(self) -> &'static str {
        match self {
            Self::Btc => "BTC",
            Self::Usdt => "USDT",
            Self::Eth => "ETH",
        }
    }
}

/// A named value on the wire: its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Text<T: Named>(T);

impl<T: Named> Serialize for Text<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0.text())
    }
}

impl<'de, T: Named> Deserialize<'de> for Text<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V<T>(std::marker::PhantomData<T>);
        impl<T: Named> Visitor<'_> for V<T> {
            type Value = Text<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, "a {} name", T::WHAT)
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Text<T>, E> {
                T::from_text(v)
                    .map(Text)
                    .ok_or_else(|| E::custom(format!("{v:?} is not a {} name", T::WHAT)))
            }
        }
        deserializer.deserialize_str(V(std::marker::PhantomData))
    }
}

/// `N` bytes: a CBOR byte string, or lower-case hex under a human-readable serializer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Bytes<const N: usize>([u8; N]);

impl<const N: usize> Serialize for Bytes<N> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.serialize_str(&hex(&self.0))
        } else {
            serializer.serialize_bytes(&self.0)
        }
    }
}

impl<'de, const N: usize> Deserialize<'de> for Bytes<N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V<const N: usize>;
        impl<const N: usize> Visitor<'_> for V<N> {
            type Value = Bytes<N>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, "{N} bytes")
            }

            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Bytes<N>, E> {
                <[u8; N]>::try_from(v)
                    .map(Bytes)
                    .map_err(|_e| E::invalid_length(v.len(), &self))
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Bytes<N>, E> {
                let digits = v.as_bytes();
                if digits.len() != N.saturating_mul(2)
                    || !digits
                        .iter()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                {
                    return Err(E::custom(format!(
                        "not {} lower-case hex digits",
                        N.saturating_mul(2)
                    )));
                }
                let mut out = [0; N];
                for (byte, pair) in out.iter_mut().zip(digits.chunks(2)) {
                    let text = std::str::from_utf8(pair).map_err(E::custom)?;
                    *byte = u8::from_str_radix(text, 16).map_err(E::custom)?;
                }
                Ok(Bytes(out))
            }
        }
        if deserializer.is_human_readable() {
            deserializer.deserialize_str(V)
        } else {
            deserializer.deserialize_bytes(V)
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    use fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        write!(s, "{b:02x}").expect("writing to a String cannot fail");
        s
    })
}

/// A field the schema sets aside: always null.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Null;

impl Serialize for Null {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_none()
    }
}

impl<'de> Deserialize<'de> for Null {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = Null;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("null")
            }

            fn visit_none<E: de::Error>(self) -> Result<Null, E> {
                Ok(Null)
            }

            fn visit_unit<E: de::Error>(self) -> Result<Null, E> {
                Ok(Null)
            }
        }
        deserializer.deserialize_option(V)
    }
}

type Id16 = Bytes<16>;

/// A gone order's entry: its account, how it went, and its batch.
type GoneWire = (Id16, Text<Gone>, Option<u64>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pos {
    #[serde(rename = "gen")]
    generation: Id16,
    seq: u64,
}

impl Pos {
    fn of(position: Position) -> Self {
        Self {
            generation: Bytes(position.generation().get().to_be_bytes()),
            seq: position.seq(),
        }
    }

    fn position(self) -> Position {
        Position::new(
            Generation::new(u128::from_be_bytes(self.generation.0)),
            self.seq,
        )
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AssetScale {
    asset: String,
    scale: u32,
}

fn format_1_assets() -> Vec<AssetScale> {
    vec![
        AssetScale {
            asset: "BTC".to_owned(),
            scale: 8,
        },
        AssetScale {
            asset: "USDT".to_owned(),
            scale: 6,
        },
    ]
}

/// `book_listed`'s terms from `product` to `rule_version` and the set-aside fields, in record
/// format 1's section 5 order, without `book`.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Terms {
    product: String,
    base: String,
    quote: String,
    settlement: String,
    tick: u64,
    lot: u64,
    max_lots: u64,
    rule_version: u32,
    expiry: Null,
    strike: Null,
    option_type: Null,
    exercise_style: Null,
    settlement_style: Null,
    instrument_id: Null,
}

impl Terms {
    fn format_1() -> Self {
        Self {
            product: "spot".to_owned(),
            base: "BTC".to_owned(),
            quote: "USDT".to_owned(),
            settlement: "USDT".to_owned(),
            tick: 10_000,
            lot: 10_000,
            max_lots: 10_000_000,
            rule_version: RULE_VERSION,
            expiry: Null,
            strike: Null,
            option_type: Null,
            exercise_style: Null,
            settlement_style: Null,
            instrument_id: Null,
        }
    }
}

/// The encoding-3 object: the writer's whole state at one journal position.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Object {
    format: u32,
    position: Pos,
    hash: Bytes<32>,
    rule_version: u32,
    record_format: u64,
    assets: Vec<AssetScale>,
    terms: Terms,
    book: BookWire,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BookWire {
    engine: EngineWire,
    batches: Vec<(u64, Pos)>,
    sealed: Option<Pos>,
    reference: Option<u64>,
    placed: Vec<(Id16, u64, Pos)>,
    last_clear: Option<(u64, u64)>,
    last_scheduled: Option<u64>,
    recovered_at: Option<u64>,
    launched_at: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EngineWire {
    accounts: Vec<(Id16, AccountWire)>,
    live: Vec<(u64, LiveWire)>,
    gone: Vec<(u64, GoneWire)>,
    rotation: Vec<(Id16, u64)>,
    opened_this_batch: Vec<Id16>,
    sealed: Option<SealedWire>,
    queued: Vec<(u64, Id16, u64, RequestWire)>,
    fee_account: u128,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountWire {
    funds: FundsWire,
    faucet_day: Option<u32>,
    answers: Vec<(u64, AnswerWire)>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FundsWire {
    btc_available: u128,
    btc_reserved: u128,
    usdt_available: u128,
    usdt_reserved: u128,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerWire {
    reply: ReplyWire,
    batch: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ReplyWire {
    Accepted {
        order: u64,
    },
    Rejected {
        reason: Text<Reject>,
    },
    Cancelled {
        order: u64,
    },
    Modified {
        order: u64,
    },
    Replaced {
        old: u64,
        new: u64,
    },
    Done,
    Queued {
        order: u64,
    },
    CancelAll {
        cancelled: Vec<u64>,
        queued: Vec<u64>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LiveWire {
    account: Id16,
    open: OpenWire,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenWire {
    id: u64,
    side: Text<Side>,
    price: u64,
    lots: u64,
    batch: Option<u64>,
    seq: u64,
    tif: Text<TimeInForce>,
    sealed: bool,
    held: HeldWire,
    fee_reserved: u128,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeldWire {
    asset: Text<HeldAsset>,
    amount: u128,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SealedWire {
    batch: u64,
    reference: Option<u64>,
    orders: Vec<OrderWire>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderWire {
    id: u64,
    account: Id16,
    side: Text<Side>,
    price: u64,
    lots: u64,
    batch: u64,
    seq: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum RequestWire {
    Cancel,
    Modify {
        price: u64,
        lots: u64,
        expected: u64,
    },
}

fn small(what: &str, value: u128) -> Result<u64, String> {
    u64::try_from(value).map_err(|_e| format!("{what} {value} is over 2^64 - 1"))
}

fn order_id(id: OrderId) -> Result<u64, String> {
    small("order id", id.get())
}

fn account(id: AccountId) -> Id16 {
    Bytes(id.get().to_be_bytes())
}

fn account_id(id: Id16) -> AccountId {
    AccountId::new(u128::from_be_bytes(id.0))
}

fn micros(t: UtcMicros) -> u64 {
    t.get()
}

impl Object {
    /// The object for `book` at `head`.
    fn from_book(head: Checkpoint, book: &Book) -> Result<Self, String> {
        Ok(Self {
            format: FORMAT,
            position: Pos::of(head.position),
            hash: Bytes(*head.hash.as_bytes()),
            rule_version: RULE_VERSION,
            record_format: RECORD_FORMAT,
            assets: format_1_assets(),
            terms: Terms::format_1(),
            book: BookWire::from_book(book, None)?,
        })
    }

    /// The journal position and hash the object covers, and the book it holds, under rule
    /// version 1's configuration.
    pub(crate) fn into_parts(self) -> Result<(Checkpoint, Book), String> {
        let head = Checkpoint::new(
            self.position.position(),
            RecordHash::from_bytes(self.hash.0),
        );
        Ok((head, self.book.into_book(EngineConfig::spec1())?))
    }

    /// Every check of the schema's "Consistency" and of record format 1's section 8 that needs
    /// no journal: the fixed fields, every bound, every order, and that the object is one the
    /// writer could have made.
    pub(crate) fn check(&self) -> Result<(), String> {
        if self.format != FORMAT {
            return Err(format!("its own format {} is not {FORMAT}", self.format));
        }
        if self.rule_version != RULE_VERSION {
            return Err(format!("rule version {}", self.rule_version));
        }
        if self.record_format != RECORD_FORMAT {
            return Err(format!(
                "record format {} is not the journal's {RECORD_FORMAT}",
                self.record_format
            ));
        }
        if self.assets != format_1_assets() {
            return Err("its assets are not the journal's".to_owned());
        }
        if self.terms != Terms::format_1() {
            return Err("its terms are not the journal's".to_owned());
        }
        seq("position.seq", self.position.seq)?;
        for (_, account) in &self.book.engine.accounts {
            for (_, answer) in &account.answers {
                if let ReplyWire::Rejected { reason } = &answer.reply
                    && Reject::LATER.contains(&reason.0)
                {
                    return Err(format!(
                        "an answer's reject {} is not one of encoding 3's",
                        reason.0.text()
                    ));
                }
            }
        }
        self.book.check()
    }
}

fn seq(what: &str, n: u64) -> Result<(), String> {
    if (1..=MAX_JSON_INT).contains(&n) {
        Ok(())
    } else {
        Err(format!("{what} {n} is not from 1 to 2^53 - 1"))
    }
}

fn count(what: &str, n: u64) -> Result<(), String> {
    if n <= MAX_JSON_INT {
        Ok(())
    } else {
        Err(format!("{what} {n} is over 2^53 - 1"))
    }
}

fn sats(what: &str, n: u128) -> Result<(), String> {
    if n.checked_rem(u128::from(LOT_SATS)) == Some(0) {
        Ok(())
    } else {
        Err(format!(
            "{what} {n} is not whole lots of {LOT_SATS} satoshis"
        ))
    }
}

fn rising<T: PartialOrd>(what: &str, keys: impl Iterator<Item = T>) -> Result<(), String> {
    let mut last: Option<T> = None;
    for key in keys {
        if last.as_ref().is_some_and(|l| *l >= key) {
            return Err(format!("{what} is not by key rising and unique"));
        }
        last = Some(key);
    }
    Ok(())
}

/// A listed spot book other than BTC/USDT as encoding 6 holds it: its auction state in encoding
/// 3's engine shape, carrying only remembered answers in its accounts and no fees, and the
/// paper balances of its base asset, `(account, available, reserved)` by account rising.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SpotBookWire {
    engine: EngineWire,
    funds: Vec<(Id16, u128, u128)>,
}

impl SpotBookWire {
    fn check(&self) -> Result<(), String> {
        self.engine.check()?;
        if self.engine.fee_account != 0 {
            return Err("a spot book holds no fees: they are the exchange's".to_owned());
        }
        for (_, account) in &self.engine.accounts {
            let f = &account.funds;
            if f.btc_available != 0
                || f.btc_reserved != 0
                || f.usdt_available != 0
                || f.usdt_reserved != 0
                || account.faucet_day.is_some()
            {
                return Err("a spot book's account holds only its answers".to_owned());
            }
        }
        rising("funds", self.funds.iter().map(|(a, _, _)| *a))?;
        Ok(())
    }
}

/// The bytes encoding 6 holds for a listed spot book: the CBOR of its state, in the shape of
/// [`SpotBookWire`].
///
/// # Errors
///
/// Fails if a number does not fit the encoding or the state is one the writer could not have
/// made.
pub(crate) fn spot_book_bytes(
    state: EngineState,
    funds: Vec<(AccountId, u128, u128)>,
) -> Result<Vec<u8>, String> {
    let wire = SpotBookWire {
        engine: EngineWire::from_state(state)?,
        funds: funds
            .into_iter()
            .map(|(id, available, reserved)| (account(id), available, reserved))
            .collect(),
    };
    wire.check()?;
    let mut bytes = Vec::new();
    ciborium::into_writer(&wire, &mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

/// Reads [`spot_book_bytes`]: the bytes must decode, be exactly the bytes the encoder writes
/// for what they decode to, and pass every check.
///
/// # Errors
///
/// Names the first check failed.
pub(crate) fn spot_book_from_bytes(
    bytes: &[u8],
) -> Result<(EngineState, Vec<(AccountId, u128, u128)>), String> {
    let wire: SpotBookWire =
        ciborium::from_reader(bytes).map_err(|e| format!("unreadable: {e}"))?;
    let mut again = Vec::new();
    ciborium::into_writer(&wire, &mut again).map_err(|e| format!("unreadable: {e}"))?;
    if again != bytes {
        return Err("not the canonical bytes for the book state they hold".to_owned());
    }
    wire.check()?;
    let funds = wire
        .funds
        .iter()
        .map(|(id, available, reserved)| (account_id(*id), *available, *reserved))
        .collect();
    Ok((wire.engine.into_state()?, funds))
}

/// The book's map as encoding 3 writes it, which encoding 4 holds as its `book` (record format
/// 2, section 6).
pub(crate) fn book_bytes(book: &Book) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    ciborium::into_writer(&BookWire::from_book(book, None)?, &mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

/// [`book_bytes`] with `book.batches` cut to `keep`, without copying the batches outside it:
/// the book encoding 5 holds (spec 001zz section 5, S2).
pub(crate) fn book_bytes_kept(book: &Book, keep: &BTreeSet<u64>) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    ciborium::into_writer(&BookWire::from_book(book, Some(keep))?, &mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

/// The book encoding 4 holds as its `book`, read from the bytes of that map, its engine under
/// `config` (record format 2, section 6).
pub(crate) fn book_from_bytes(bytes: &[u8], config: EngineConfig) -> Result<Book, String> {
    let wire: BookWire = ciborium::from_reader(bytes).map_err(|e| format!("unreadable: {e}"))?;
    wire.into_book(config)
}

impl BookWire {
    fn into_book(self, config: EngineConfig) -> Result<Book, String> {
        let state = self.engine.into_state()?;
        if state
            .live
            .values()
            .any(|live| matches!(live.open.held, Held::Eth(_)))
        {
            return Err("an ETH reserve requires snapshot encoding 6".to_owned());
        }
        let latest = self.placed.iter().map(|(_, _, p)| p.position().seq()).max();
        let accepted = self
            .placed
            .iter()
            .filter(|(a, c, _)| {
                state
                    .accounts
                    .get(&account_id(*a))
                    .and_then(|account| account.answers.get(c))
                    .is_some_and(|answer| matches!(answer.reply, Reply::Accepted { .. }))
            })
            .map(|(a, _, p)| (account_id(*a), p.position().seq()))
            .filter(|(_, seq)| {
                latest.is_none_or(|l| *seq > l.saturating_sub(fbx_budget::ORDER_WINDOW))
            })
            .collect();
        Ok(Book {
            engine: Engine::from_state(config, state),
            options: None,
            batches: self
                .batches
                .into_iter()
                .map(|(b, p)| (b, p.position()))
                .collect(),
            pruned: false,
            sealed: self.sealed.map(Pos::position),
            reference: self.reference.map(Price::new),
            placed: self
                .placed
                .into_iter()
                .map(|(a, c, p)| ((account_id(a), c), p.position()))
                .collect(),
            accepted,
            last_clear: self
                .last_clear
                .map(|(p, t)| (Price::new(p), UtcMicros::new(t))),
            last_scheduled: self.last_scheduled.map(UtcMicros::new),
            recovered_at: self.recovered_at.map(UtcMicros::new),
            launched_at: self.launched_at.map(UtcMicros::new),
            ledgers: None,
            open_version: RULE_VERSION,
            sealed_rule: PriceRule::AggressorLimit,
            markets_at: None,
            sums: None,
            confirmed: crate::book::Confirmed::default(),
            views: std::collections::VecDeque::new(),
        })
    }

    fn from_book(book: &Book, keep: Option<&BTreeSet<u64>>) -> Result<Self, String> {
        let batches = match keep {
            None => book
                .batches
                .iter()
                .map(|(b, p)| (*b, Pos::of(*p)))
                .collect(),
            Some(keep) => keep
                .iter()
                .filter_map(|b| book.batches.get(b).map(|p| (*b, Pos::of(*p))))
                .collect(),
        };
        let mut engine = book.engine.state();
        if let Some(options) = &book.options {
            options.project_spot(&mut engine)?;
        }
        Ok(Self {
            engine: EngineWire::from_state(engine)?,
            batches,
            sealed: book.sealed.map(Pos::of),
            reference: book.reference.map(Price::ticks),
            placed: book
                .placed
                .iter()
                .map(|((a, c), p)| (account(*a), *c, Pos::of(*p)))
                .collect(),
            last_clear: book.last_clear.map(|(p, t)| (p.ticks(), micros(t))),
            last_scheduled: book.last_scheduled.map(micros),
            recovered_at: book.recovered_at.map(micros),
            launched_at: book.launched_at.map(micros),
        })
    }

    fn check(&self) -> Result<(), String> {
        let e = &self.engine;
        e.check()?;
        rising("batches", self.batches.iter().map(|(b, _)| *b))?;
        for (b, p) in &self.batches {
            seq("batches key", *b)?;
            if p.seq != *b {
                return Err(format!("batches entry {b} is at seq {}", p.seq));
            }
        }
        let known: BTreeSet<u64> = self.batches.iter().map(|(b, _)| *b).collect();
        let mut named: Vec<(&str, u64)> = Vec::new();
        for (_, l) in &e.live {
            if let Some(b) = l.open.batch {
                named.push(("a live order's batch", b));
            }
        }
        for (_, (_, _, b)) in &e.gone {
            if let Some(b) = b {
                named.push(("a gone order's batch", *b));
            }
        }
        for (_, b) in &e.rotation {
            named.push(("a rotation number", *b));
        }
        for (_, a) in &e.accounts {
            for (_, answer) in &a.answers {
                if let Some(b) = answer.batch {
                    named.push(("an answer's batch", b));
                }
            }
        }
        if let Some(s) = &e.sealed {
            named.push(("the sealed batch", s.batch));
            for o in &s.orders {
                named.push(("a sealed order's batch", o.batch));
            }
        }
        for (what, b) in named {
            if !known.contains(&b) {
                return Err(format!("{what} {b} has no batches entry"));
            }
        }
        if self.sealed.is_some() != e.sealed.is_some() {
            return Err(
                "book.sealed and the engine disagree on whether a batch is sealed".to_owned(),
            );
        }
        if let (Some(at), Some(s)) = (self.sealed, &e.sealed) {
            let seal = self
                .batches
                .iter()
                .find(|(b, _)| *b == s.batch)
                .map(|(_, p)| *p);
            if seal != Some(at) {
                return Err("book.sealed is not the sealed batch's position".to_owned());
            }
            if self.reference != s.reference {
                return Err("book.reference is not the sealed batch's frozen reference".to_owned());
            }
        }
        if let Some(r) = self.reference {
            count("reference", r)?;
        }
        rising("placed", self.placed.iter().map(|(a, c, _)| (*a, *c)))?;
        let answered: BTreeSet<(Id16, u64)> = e
            .accounts
            .iter()
            .flat_map(|(a, acc)| acc.answers.iter().map(move |(c, _)| (*a, *c)))
            .collect();
        let placed: BTreeSet<(Id16, u64)> = self.placed.iter().map(|(a, c, _)| (*a, *c)).collect();
        if placed != answered {
            return Err("placed does not match the engine's answers".to_owned());
        }
        for (_, _, p) in &self.placed {
            seq("placed seq", p.seq)?;
        }
        if let Some((p, _)) = self.last_clear {
            count("last_clear price", p)?;
        }
        Ok(())
    }
}

impl EngineWire {
    fn from_state(state: EngineState) -> Result<Self, String> {
        let EngineState {
            accounts,
            live,
            gone,
            rotation,
            opened_this_batch,
            sealed,
            queued,
            fee_account,
        } = state;
        Ok(Self {
            accounts: accounts
                .into_iter()
                .map(|(a, acc)| Ok((account(a), AccountWire::from_account(acc)?)))
                .collect::<Result<_, String>>()?,
            live: live
                .into_iter()
                .map(|(id, l)| {
                    Ok((
                        order_id(id)?,
                        LiveWire {
                            account: account(l.account),
                            open: OpenWire::from_open(&l.open)?,
                        },
                    ))
                })
                .collect::<Result<_, String>>()?,
            gone: gone
                .into_iter()
                .map(|(id, (a, g, b))| {
                    Ok((order_id(id)?, (account(a), Text(g), b.map(BatchId::get))))
                })
                .collect::<Result<_, String>>()?,
            rotation: rotation
                .entries()
                .map(|(a, b)| (account(a), b.get()))
                .collect(),
            opened_this_batch: opened_this_batch.into_iter().map(account).collect(),
            sealed: sealed
                .map(|s| {
                    Ok::<_, String>(SealedWire {
                        batch: s.batch.get(),
                        reference: s.reference.map(Price::ticks),
                        orders: s
                            .orders
                            .into_iter()
                            .map(OrderWire::from_order)
                            .collect::<Result<_, String>>()?,
                    })
                })
                .transpose()?,
            queued: queued
                .into_iter()
                .map(|(s, a, o, r)| Ok((s.get(), account(a), order_id(o)?, RequestWire::from(r))))
                .collect::<Result<_, String>>()?,
            fee_account,
        })
    }

    fn into_state(self) -> Result<EngineState, String> {
        let queued: Vec<(Seq, AccountId, OrderId, QueuedRequest)> = self
            .queued
            .into_iter()
            .map(|(s, a, o, r)| (Seq::new(s), account_id(a), OrderId::new(o.into()), r.into()))
            .collect();
        Ok(EngineState {
            accounts: self
                .accounts
                .into_iter()
                .map(|(a, acc)| (account_id(a), acc.into_account()))
                .collect(),
            live: self
                .live
                .into_iter()
                .map(|(id, l)| {
                    Ok((
                        OrderId::new(id.into()),
                        Live {
                            account: account_id(l.account),
                            open: l.open.into_open()?,
                        },
                    ))
                })
                .collect::<Result<_, String>>()?,
            gone: self
                .gone
                .into_iter()
                .map(|(id, (a, g, b))| {
                    (
                        OrderId::new(id.into()),
                        (account_id(a), g.0, b.map(BatchId::new)),
                    )
                })
                .collect(),
            rotation: self
                .rotation
                .into_iter()
                .map(|(a, b)| (account_id(a), BatchId::new(b)))
                .collect::<Rotation>(),
            opened_this_batch: self.opened_this_batch.into_iter().map(account_id).collect(),
            sealed: self.sealed.map(|s| Sealed {
                batch: BatchId::new(s.batch),
                reference: s.reference.map(Price::new),
                orders: s.orders.into_iter().map(OrderWire::into_order).collect(),
            }),
            queued,
            fee_account: self.fee_account,
        })
    }

    fn check(&self) -> Result<(), String> {
        small("fee_account", self.fee_account)?;
        rising("accounts", self.accounts.iter().map(|(a, _)| *a))?;
        for (_, a) in &self.accounts {
            a.check()?;
        }
        rising("live", self.live.iter().map(|(id, _)| *id))?;
        for (id, l) in &self.live {
            seq("live key", *id)?;
            if l.open.id != *id {
                return Err(format!("live order {} is under key {id}", l.open.id));
            }
            l.open.check()?;
        }
        rising("gone", self.gone.iter().map(|(id, _)| *id))?;
        for (id, (_, _, b)) in &self.gone {
            seq("gone key", *id)?;
            if let Some(b) = b {
                seq("a gone order's batch", *b)?;
            }
        }
        rising("rotation", self.rotation.iter().map(|(a, _)| *a))?;
        for (_, b) in &self.rotation {
            seq("a rotation number", *b)?;
        }
        rising("opened_this_batch", self.opened_this_batch.iter().copied())?;
        if let Some(s) = &self.sealed {
            seq("the sealed batch", s.batch)?;
            if let Some(r) = s.reference {
                count("the frozen reference", r)?;
            }
            rising("the sealed orders", s.orders.iter().map(|o| o.id))?;
            for o in &s.orders {
                o.check()?;
            }
            let sealed_live: Vec<&LiveWire> = self
                .live
                .iter()
                .filter(|(_, l)| l.open.sealed)
                .map(|(_, l)| l)
                .collect();
            if s.orders.len() != sealed_live.len() {
                return Err("the sealed orders are not the sealed live orders".to_owned());
            }
            for (o, l) in s.orders.iter().zip(&sealed_live) {
                let differs = if o.id != l.open.id {
                    "id"
                } else if o.account != l.account {
                    "account"
                } else if o.side != l.open.side {
                    "side"
                } else if o.price != l.open.price {
                    "price"
                } else if o.lots != l.open.lots {
                    "lots"
                } else if Some(o.batch) != l.open.batch {
                    "batch"
                } else if o.seq != l.open.seq {
                    "seq"
                } else {
                    continue;
                };
                return Err(format!(
                    "sealed order {}'s {differs} is not its live order's",
                    o.id
                ));
            }
        } else if self.live.iter().any(|(_, l)| l.open.sealed) {
            return Err("a live order is sealed but no batch is".to_owned());
        }
        let mut last = 0_u64;
        for (s, _, o, r) in &self.queued {
            seq("a queued request's seq", *s)?;
            seq("a queued request's order", *o)?;
            if *s < last {
                return Err("the engine queue's seq falls".to_owned());
            }
            last = *s;
            r.check()?;
        }
        Ok(())
    }
}

impl AccountWire {
    fn from_account(a: Account) -> Result<Self, String> {
        Ok(Self {
            funds: FundsWire {
                btc_available: a.funds.btc_available,
                btc_reserved: a.funds.btc_reserved,
                usdt_available: a.funds.usdt_available,
                usdt_reserved: a.funds.usdt_reserved,
            },
            faucet_day: a.faucet_day,
            answers: a
                .answers
                .into_iter()
                .map(|(c, answer)| Ok((c, AnswerWire::from_answer(answer)?)))
                .collect::<Result<_, String>>()?,
        })
    }

    fn into_account(self) -> Account {
        Account {
            funds: Funds {
                usdt_available: self.funds.usdt_available,
                usdt_reserved: self.funds.usdt_reserved,
                btc_available: self.funds.btc_available,
                btc_reserved: self.funds.btc_reserved,
            },
            faucet_day: self.faucet_day,
            answers: self
                .answers
                .into_iter()
                .map(|(c, a)| (c, a.into_answer()))
                .collect::<BTreeMap<_, _>>(),
        }
    }

    fn check(&self) -> Result<(), String> {
        let f = &self.funds;
        for (what, n) in [
            ("btc_available", f.btc_available),
            ("btc_reserved", f.btc_reserved),
            ("usdt_available", f.usdt_available),
            ("usdt_reserved", f.usdt_reserved),
        ] {
            small(what, n)?;
        }
        sats("btc_available", f.btc_available)?;
        sats("btc_reserved", f.btc_reserved)?;
        rising("answers", self.answers.iter().map(|(c, _)| *c))?;
        for (c, a) in &self.answers {
            count("client_id", *c)?;
            a.check()?;
        }
        Ok(())
    }
}

impl AnswerWire {
    fn from_answer(a: Answer) -> Result<Self, String> {
        Ok(Self {
            reply: ReplyWire::from_reply(a.reply)?,
            batch: a.batch.map(BatchId::get),
        })
    }

    fn into_answer(self) -> Answer {
        Answer {
            reply: self.reply.into_reply(),
            batch: self.batch.map(BatchId::new),
        }
    }

    fn check(&self) -> Result<(), String> {
        if let Some(b) = self.batch {
            seq("an answer's batch", b)?;
        }
        self.reply.check()
    }
}

impl ReplyWire {
    fn from_reply(r: Reply) -> Result<Self, String> {
        Ok(match r {
            Reply::Accepted { order } => Self::Accepted {
                order: order_id(order)?,
            },
            Reply::Rejected(reason) => Self::Rejected {
                reason: Text(reason),
            },
            Reply::Cancelled { order } => Self::Cancelled {
                order: order_id(order)?,
            },
            Reply::Modified { order } => Self::Modified {
                order: order_id(order)?,
            },
            Reply::Replaced { old, new } => Self::Replaced {
                old: order_id(old)?,
                new: order_id(new)?,
            },
            Reply::Done => Self::Done,
            Reply::Queued { order } => Self::Queued {
                order: order_id(order)?,
            },
            Reply::CancelAll { cancelled, queued } => Self::CancelAll {
                cancelled: cancelled
                    .into_iter()
                    .map(order_id)
                    .collect::<Result<_, String>>()?,
                queued: queued
                    .into_iter()
                    .map(order_id)
                    .collect::<Result<_, String>>()?,
            },
        })
    }

    fn into_reply(self) -> Reply {
        let id = |o: u64| OrderId::new(o.into());
        match self {
            Self::Accepted { order } => Reply::Accepted { order: id(order) },
            Self::Rejected { reason } => Reply::Rejected(reason.0),
            Self::Cancelled { order } => Reply::Cancelled { order: id(order) },
            Self::Modified { order } => Reply::Modified { order: id(order) },
            Self::Replaced { old, new } => Reply::Replaced {
                old: id(old),
                new: id(new),
            },
            Self::Done => Reply::Done,
            Self::Queued { order } => Reply::Queued { order: id(order) },
            Self::CancelAll { cancelled, queued } => Reply::CancelAll {
                cancelled: cancelled.into_iter().map(id).collect(),
                queued: queued.into_iter().map(id).collect(),
            },
        }
    }

    fn check(&self) -> Result<(), String> {
        match self {
            Self::Accepted { order }
            | Self::Cancelled { order }
            | Self::Modified { order }
            | Self::Queued { order } => seq("a reply's order", *order),
            Self::Replaced { old, new } => {
                seq("a reply's old order", *old)?;
                seq("a reply's new order", *new)
            }
            Self::Rejected { .. } | Self::Done => Ok(()),
            Self::CancelAll { cancelled, queued } => {
                rising("a cancel-all's cancelled orders", cancelled.iter())?;
                rising("a cancel-all's queued orders", queued.iter())?;
                for o in cancelled.iter().chain(queued) {
                    seq("a cancel-all's order", *o)?;
                }
                Ok(())
            }
        }
    }
}

impl OpenWire {
    fn from_open(o: &OpenOrder) -> Result<Self, String> {
        let (asset, amount) = match o.held {
            Held::Usdt(micros) => (HeldAsset::Usdt, micros),
            Held::Btc(sats) => (HeldAsset::Btc, u128::from(sats)),
            Held::Eth(wei) => (HeldAsset::Eth, wei),
        };
        Ok(Self {
            id: order_id(o.id)?,
            side: Text(o.side),
            price: o.price.ticks(),
            lots: o.lots.get(),
            batch: o.batch.map(BatchId::get),
            seq: o.seq.get(),
            tif: Text(o.tif),
            sealed: o.sealed,
            held: HeldWire {
                asset: Text(asset),
                amount,
            },
            fee_reserved: o.fee_reserved,
        })
    }

    fn into_open(self) -> Result<OpenOrder, String> {
        Ok(OpenOrder {
            id: OrderId::new(self.id.into()),
            side: self.side.0,
            price: Price::new(self.price),
            lots: Lots::new(self.lots),
            batch: self.batch.map(BatchId::new),
            seq: Seq::new(self.seq),
            tif: self.tif.0,
            sealed: self.sealed,
            held: match self.held.asset.0 {
                HeldAsset::Usdt => Held::Usdt(self.held.amount),
                HeldAsset::Btc => Held::Btc(small("a held reserve", self.held.amount)?),
                HeldAsset::Eth => Held::Eth(self.held.amount),
            },
            fee_reserved: self.fee_reserved,
            queued: Vec::new(),
        })
    }

    fn check(&self) -> Result<(), String> {
        seq("an open order's id", self.id)?;
        count("an open order's price", self.price)?;
        count("an open order's lots", self.lots)?;
        if let Some(b) = self.batch {
            seq("an open order's batch", b)?;
        }
        seq("an open order's seq", self.seq)?;
        small("a held amount", self.held.amount)?;
        small("a fee reserve", self.fee_reserved)?;
        if self.held.asset.0 == HeldAsset::Btc {
            sats("a held reserve", self.held.amount)?;
        }
        Ok(())
    }
}

impl OrderWire {
    fn from_order(o: Order) -> Result<Self, String> {
        Ok(Self {
            id: order_id(o.id)?,
            account: account(o.account),
            side: Text(o.side),
            price: o.price.ticks(),
            lots: o.lots.get(),
            batch: o.batch.get(),
            seq: o.seq.get(),
        })
    }

    fn into_order(self) -> Order {
        Order {
            id: OrderId::new(self.id.into()),
            account: account_id(self.account),
            side: self.side.0,
            price: Price::new(self.price),
            lots: Lots::new(self.lots),
            batch: BatchId::new(self.batch),
            seq: Seq::new(self.seq),
        }
    }

    fn check(&self) -> Result<(), String> {
        seq("a sealed order's id", self.id)?;
        count("a sealed order's price", self.price)?;
        count("a sealed order's lots", self.lots)?;
        seq("a sealed order's batch", self.batch)?;
        seq("a sealed order's seq", self.seq)
    }
}

impl From<QueuedRequest> for RequestWire {
    fn from(r: QueuedRequest) -> Self {
        match r {
            QueuedRequest::Cancel => Self::Cancel,
            QueuedRequest::Modify {
                price,
                lots,
                expected,
            } => Self::Modify {
                price: price.ticks(),
                lots: lots.get(),
                expected: expected.get(),
            },
        }
    }
}

impl From<RequestWire> for QueuedRequest {
    fn from(r: RequestWire) -> Self {
        match r {
            RequestWire::Cancel => Self::Cancel,
            RequestWire::Modify {
                price,
                lots,
                expected,
            } => Self::Modify {
                price: Price::new(price),
                lots: Lots::new(lots),
                expected: Lots::new(expected),
            },
        }
    }
}

impl RequestWire {
    fn check(&self) -> Result<(), String> {
        match self {
            Self::Cancel => Ok(()),
            Self::Modify {
                price,
                lots,
                expected,
            } => {
                count("a modify's price", *price)?;
                count("a modify's lots", *lots)?;
                count("a modify's expected", *expected)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_name_round_trips<T: Named + fmt::Debug>() {
        let mut seen = Vec::new();
        for v in T::ALL {
            let text = v.text();
            assert!(!text.is_empty(), "{v:?} has no name");
            assert_eq!(T::from_text(text), Some(*v), "{v:?} does not round-trip");
            assert!(!seen.contains(&text), "{v:?}'s name {text} is used twice");
            seen.push(text);
        }
    }

    #[test]
    fn every_enum_value_has_one_name_that_round_trips() {
        every_name_round_trips::<Reject>();
        every_name_round_trips::<Side>();
        every_name_round_trips::<TimeInForce>();
        every_name_round_trips::<Gone>();
        every_name_round_trips::<HeldAsset>();
    }

    #[test]
    fn the_schema_names_every_reject_as_the_records_do() {
        for reject in Reject::ALL {
            assert_eq!(
                reject.text(),
                fbx_journal::reject_name(*reject),
                "{reject:?}"
            );
        }
        assert_eq!(Reject::ALL.len(), 16);
    }
}
