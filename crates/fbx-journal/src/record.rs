use std::collections::BTreeMap;
use std::fmt::Write as _;

use fbx_core::engine::{QueuedRequest, Reject, TimeInForce};
use fbx_core::{AccountId, Lots, Price, Side};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::commitment::Commitment;
use crate::custody::{Custody, LimitWire, MAINNET_RAILS, MarketWire, Opening, PerAsset, RailWire};
use crate::custody_kinds::{
    CustodyBalance, CustodyEvent, is_ledger, ledger_of, segment_confirmed_from_value,
    segment_confirmed_value,
};
use crate::error::JournalError;
use crate::hash::{Checkpoint, RecordHash, parse_hex32};
use crate::kinds::{self, Asset, Credit, RecordedOutcome};
use crate::options::{BookId, OptionEvent};
use crate::position::{Generation, Position, UtcMicros};
use crate::segment::SegmentKey;
use crate::spot::{ETH_BOOK, EthSpotRecord};

/// The largest integer a record may hold, so every JSON reader reads it exactly.
pub const MAX_JSON_INT: u64 = (1 << 53) - 1;

/// Why a scheduled seal did not happen (spec 1 rule 4, Records 3 and 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The clock could not be trusted.
    Clock,
    /// Records could not be archived.
    Records,
    /// The previous batch had no outcome yet.
    Outcome,
    /// The writer's loop reached the time only after a later scheduled time had passed.
    Late,
    /// The writer was not running at the time.
    Restart,
    /// A pilot-rules journal's `market_halt` is on: record format 2 only (plan 1zt section 5.1,
    /// decision 8).
    MarketHalted,
}

impl SkipReason {
    const fn name(self) -> &'static str {
        match self {
            Self::Clock => "clock",
            Self::Records => "records",
            Self::Outcome => "outcome",
            Self::Late => "late",
            Self::Restart => "restart",
            Self::MarketHalted => "market_halted",
        }
    }

    fn parse(s: &str) -> Result<Self, JournalError> {
        match s {
            "clock" => Ok(Self::Clock),
            "records" => Ok(Self::Records),
            "outcome" => Ok(Self::Outcome),
            "late" => Ok(Self::Late),
            "restart" => Ok(Self::Restart),
            "market_halted" => Ok(Self::MarketHalted),
            other => Err(JournalError::new("unknown seal skip reason", other)),
        }
    }
}

/// What a record says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// The first record of the first generation. Under record format 1 its line carries format
    /// 1's asset list (section 3): BTC at scale 8 and USDT at scale 6. Under record format 2 it
    /// carries format 2's four assets and the generation's custody terms (section 2).
    Launch {
        /// The market rules' version at launch.
        rule_version: u32,
        /// The rails and operator keys: `Some` exactly for a format-2 launch.
        custody: Option<Custody>,
    },
    /// The first record of a new generation that moves the journal from record format 1 to
    /// record format 2, chained from the tail of its parent (record format 2, section 1).
    FormatUpgrade {
        /// The tail of the active chain the upgrade continues from.
        parent: Checkpoint,
        /// The parent's record format: 1.
        from_format: u64,
        /// The generation's rails and operator keys.
        custody: Custody,
        /// The market rules' version: 1.
        rule_version: u32,
        /// B and F per asset at the parent (sections 3 and 4).
        opening: Opening,
    },
    /// The format-3 generation inherits the format-2 terms from its parent.
    OptionsUpgrade {
        /// The cut from which the format-3 generation continues.
        parent: Checkpoint,
        /// The trading account that funds cash exercise.
        settlement_house: AccountId,
    },
    /// An option-specific record of format 3.
    Option(Box<OptionEvent>),
    /// A rail-free spot generation inheriting the terms of its format-2 parent.
    SpotUpgrade {
        /// The cut from which the format-3 generation continues.
        parent: Checkpoint,
    },
    /// An auction record of the format-3 ETH/USDT book.
    EthSpot(EthSpotRecord),
    /// The book the launch lists, right after the launch in the same transaction: under record
    /// format 1 always BTC-USDT with section 5's terms, which its line carries.
    BookListed,
    /// A custody record of record format 2 (section 4).
    Custody(CustodyEvent),
    /// A `balance` under record format 2 (section 2), with `held` and a signed `available`.
    CustodyBalance(CustodyBalance),
    /// A segment holding an outcome put to the archive (record format 2, section 4; rule 13).
    SegmentConfirmed {
        /// The segment's key.
        segment: SegmentKey,
        /// The segment's last record.
        last: Position,
        /// The error of the clock reading that stamped this record's time.
        clock_error_ns: u64,
    },
    /// A sample of the clock's offset and error (spec 1 Records 7).
    ClockSample {
        /// The offset from UTC in nanoseconds.
        offset_ns: i64,
        /// The clock's own error estimate in nanoseconds.
        error_ns: u64,
    },
    /// A seal; the batch id is this record's position (spec 1 rule 11).
    Seal {
        /// The scheduled seal time.
        scheduled: UtcMicros,
        /// The market rules' version.
        rule_version: u32,
        /// The frozen reference price, or `None` if there was none.
        reference: Option<Price>,
        /// The commitment `C` to the sealed state.
        commitment: Commitment,
    },
    /// A scheduled seal time that passed without a seal.
    SealSkipped {
        /// The scheduled seal time.
        scheduled: UtcMicros,
        /// Why it was skipped.
        reason: SkipReason,
    },
    /// The first record of a generation started by a primary-region recovery.
    RegionLossRecovery {
        /// The recovery point this generation continues from.
        parent: Checkpoint,
        /// Segments left off the active chain by this recovery.
        orphaned: Vec<SegmentKey>,
    },
    /// An account was opened; the record's account is the new one.
    AccountOpened,
    /// The day's test assets were credited (spec 1, Who uses it).
    FaucetCredit {
        /// The day, counted from 1970-01-01 in UTC.
        day: u32,
        /// What was credited, by asset id rising: exactly 10,000,000 satoshis of BTC and
        /// 10,000,000,000 micro-USDT under record format 1.
        credits: Vec<Credit>,
    },
    /// An order was accepted into the open batch; its id is this record's sequence number.
    OrderAccepted {
        /// The account's own id for it.
        client_id: u64,
        /// Buy or sell.
        side: Side,
        /// Its limit.
        price: Price,
        /// Its size.
        lots: Lots,
        /// How long it lives.
        tif: TimeInForce,
        /// The reference it was checked against.
        reference: Option<Price>,
    },
    /// An order was refused; the record holds the request, so a replay can repeat it.
    OrderRejected {
        /// The account's own id for it.
        client_id: u64,
        /// Buy or sell.
        side: Side,
        /// Its limit.
        price: Price,
        /// Its size.
        lots: Lots,
        /// How long it would have lived.
        tif: TimeInForce,
        /// The reference it was checked against.
        reference: Option<Price>,
        /// Why.
        reason: Reject,
    },
    /// An order was cancelled by its account.
    OrderCancelled {
        /// The order's id.
        order: u64,
        /// The position of the queued request this applies, or `None` for a request applied
        /// when it was made.
        queued_at: Option<u64>,
    },
    /// An order's size was lowered in place; it keeps its priority.
    OrderModified {
        /// The order's id.
        order: u64,
        /// Its new size.
        lots: Lots,
        /// The position of the queued request this applies, if it was queued.
        queued_at: Option<u64>,
    },
    /// An order was replaced by a new one whose id is this record's sequence number.
    OrderReplaced {
        /// The replaced order's id.
        order: u64,
        /// The new limit.
        price: Price,
        /// The new size.
        lots: Lots,
        /// The reference the new order was checked against.
        reference: Option<Price>,
        /// The position of the queued request this applies, if it was queued.
        queued_at: Option<u64>,
    },
    /// Cancel-all: the account's unsealed orders cancelled now, and cancels queued for its
    /// sealed ones, all at this record's position.
    CancelAll {
        /// Cancelled at once.
        cancelled: Vec<u64>,
        /// Queued until the outcome.
        queued: Vec<u64>,
    },
    /// An account's available and reserved amount of one asset after a change.
    Balance {
        /// Which asset.
        asset: Asset,
        /// Free: in micro-USDT, or in satoshis of BTC; written as a decimal string, since it can
        /// pass 2^53.
        available: u128,
        /// Held by open orders, in the same unit and form.
        reserved: u128,
        /// Whether its cause names the book (BTC-USDT); `false` (written `null`) after a faucet
        /// claim or a cancel-all's immediate cancellations (record format 1, section 6).
        book: bool,
    },
    /// An immediate-or-cancel order expired after its batch's outcome.
    OrderExpired {
        /// The order's id.
        order: u64,
    },
    /// A sealed order's fee reserve given back uncharged at its batch's outcome, in the book's
    /// settlement asset (micro-USDT), from 1 to 2^53 - 1; it names no asset (record format 1).
    FeeReleased {
        /// The order's id.
        order: u64,
        /// The micro-USDT given back.
        released: u64,
    },
    /// A request against a sealed order was queued until the outcome.
    RequestQueued {
        /// The order's id.
        order: u64,
        /// The request.
        request: QueuedRequest,
    },
    /// A cancel or modify was refused.
    RequestRefused {
        /// The order's id.
        order: u64,
        /// The request, with its inputs.
        request: QueuedRequest,
        /// Why.
        reason: Reject,
        /// The position of the queued request this answers, if it was queued.
        queued_at: Option<u64>,
        /// The reference it was checked against.
        reference: Option<Price>,
    },
    /// A batch's outcome, with the two public curves (spec 1 rule 13).
    Outcome {
        /// The batch's id: its seal record's position.
        batch: Position,
        /// What happened.
        outcome: RecordedOutcome,
        /// `D(p)` and `S(p)` at every candidate price.
        curves: Vec<(Price, Lots, Lots)>,
        /// The error bound of the clock reading that stamped this record's time, in nanoseconds,
        /// from 0 to 2^53 - 1; 2^53 - 1 when the clock had none (Records 7).
        clock_error_ns: u64,
    },
    /// An order filled; this record's position is the transaction id.
    Fill {
        /// The order's id.
        order: u64,
        /// The lots filled.
        lots: Lots,
        /// The batch's price.
        price: Price,
        /// The fee the order paid, in micro-USDT: 0 for a passive fill (spec 1 rule 7).
        fee: u64,
    },
    /// An account won a tied lot over an account with exactly the same remainder; written in
    /// the outcome transaction (spec 1 rule 11).
    Rotation {
        /// The account's new rotation number: the batch's sequence number.
        number: u64,
    },
    /// A snapshot of the writer's whole state was written to the bucket (spec 1 Records 6);
    /// this record, its own transaction, names it by digest so the chain vouches for its bytes.
    Snapshot {
        /// The last record the snapshot covers: the one just before this record.
        covers: Position,
        /// The SHA-256 of the snapshot's bytes.
        digest: [u8; 32],
        /// The snapshot encoding's version, so a replay knows which encoder made it.
        format: u32,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LaunchWire {
    assets: Vec<AssetScale>,
    rule_version: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Launch2Wire {
    assets: Vec<AssetScale>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    faucet_assets: Option<Vec<String>>,
    limits: BTreeMap<String, LimitWire>,
    markets: BTreeMap<String, MarketWire>,
    operators: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pilot_rules: Option<bool>,
    rails: Vec<RailWire>,
    rule_version: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpgradeWire {
    assets: Vec<AssetScale>,
    baseline: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    faucet_assets: Option<Vec<String>>,
    fees: BTreeMap<String, String>,
    from_format: u64,
    limits: BTreeMap<String, LimitWire>,
    markets: BTreeMap<String, MarketWire>,
    operators: Vec<String>,
    parent_gen: String,
    parent_hash: String,
    parent_seq: u64,
    rails: Vec<RailWire>,
    rule_version: u32,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct AssetScale {
    asset: String,
    scale: u32,
}

fn format_2_assets() -> Vec<AssetScale> {
    [("BTC", 8), ("ETH", 18), ("TRX", 6), ("USDT", 6)]
        .into_iter()
        .map(|(asset, scale)| AssetScale {
            asset: asset.to_owned(),
            scale,
        })
        .collect()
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

/// The body of a journal's one `book_listed` record (record format 1, section 5): format 1's
/// listing, with rule version 2 under record format 2 (section 9).
#[must_use]
pub fn listing(format: RecordFormat) -> Value {
    let mut value = format_1_listing();
    if format != RecordFormat::One {
        value["rule_version"] = RULE_VERSION_2.into();
    }
    value
}

/// The rule version of record format 2's batches (section 9): rule version 1 with its order
/// limits read from the journal.
pub const RULE_VERSION_2: u32 = 2;

/// The rule version of every batch sealed in a record-format-3 generation (spec 1 rule 9, rule
/// version 3): rule version 2 with the second-price step 2. No format-1 or format-2 `seal` names it.
pub const RULE_VERSION_3: u32 = 3;

/// The listing of record format 1's book, `BTC-USDT` (record format 1, section 5).
#[must_use]
pub fn format_1_listing() -> Value {
    serde_json::json!({
        "base": "BTC",
        "book": "BTC-USDT",
        "exercise_style": null,
        "expiry": null,
        "instrument_id": null,
        "lot": 10_000,
        "max_lots": 10_000_000,
        "option_type": null,
        "product": "spot",
        "quote": "USDT",
        "rule_version": 1,
        "settlement": "USDT",
        "settlement_style": null,
        "strike": null,
        "tick": 10_000,
    })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClockWire {
    error_ns: u64,
    offset_ns: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SealWire {
    commitment: String,
    reference: Option<u64>,
    rule_version: u32,
    scheduled: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkipWire {
    reason: String,
    scheduled: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryWire {
    orphaned: Vec<String>,
    parent_gen: String,
    parent_hash: String,
    parent_seq: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionsUpgradeWire {
    from_format: u64,
    parent_gen: String,
    parent_hash: String,
    parent_seq: u64,
    settlement_house: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SpotUpgradeWire {
    from_format: u64,
    parent_gen: String,
    parent_hash: String,
    parent_seq: u64,
    purpose: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordWire {
    account: Option<String>,
    body: Value,
    fmt: u64,
    #[serde(rename = "gen")]
    generation: String,
    kind: String,
    prev: String,
    seq: u64,
    time: String,
}

impl Body {
    /// The rails a record names (record format 2, section 4), which must be among its
    /// generation's.
    #[must_use]
    pub fn rails(&self) -> Vec<&str> {
        match self {
            Self::Custody(event) => event.rails(),
            Self::Launch { .. }
            | Self::FormatUpgrade { .. }
            | Self::OptionsUpgrade { .. }
            | Self::SpotUpgrade { .. }
            | Self::Option(_)
            | Self::EthSpot(_)
            | Self::BookListed
            | Self::CustodyBalance(_)
            | Self::SegmentConfirmed { .. }
            | Self::ClockSample { .. }
            | Self::Seal { .. }
            | Self::SealSkipped { .. }
            | Self::RegionLossRecovery { .. }
            | Self::AccountOpened
            | Self::FaucetCredit { .. }
            | Self::OrderAccepted { .. }
            | Self::OrderRejected { .. }
            | Self::OrderCancelled { .. }
            | Self::OrderModified { .. }
            | Self::OrderReplaced { .. }
            | Self::CancelAll { .. }
            | Self::Balance { .. }
            | Self::OrderExpired { .. }
            | Self::FeeReleased { .. }
            | Self::RequestQueued { .. }
            | Self::RequestRefused { .. }
            | Self::Outcome { .. }
            | Self::Fill { .. }
            | Self::Rotation { .. }
            | Self::Snapshot { .. } => Vec::new(),
        }
    }

    pub(crate) fn kind(&self) -> &'static str {
        if let Some(kind) = kinds::kind(self) {
            return kind;
        }
        match self {
            Self::Launch { .. } => "launch",
            Self::FormatUpgrade { .. } | Self::OptionsUpgrade { .. } | Self::SpotUpgrade { .. } => {
                "format_upgrade"
            }
            Self::Option(event) => event.kind(),
            Self::EthSpot(event) => event.body().kind(),
            Self::BookListed => "book_listed",
            Self::ClockSample { .. } => "clock_sample",
            Self::Seal { .. } => "seal",
            Self::SealSkipped { .. } => "seal_skipped",
            Self::RegionLossRecovery { .. } => "region_loss_recovery",
            Self::Custody(event) => event.kind(),
            Self::CustodyBalance(_) => "balance",
            Self::SegmentConfirmed { .. } => "segment_confirmed",
            Self::AccountOpened
            | Self::FaucetCredit { .. }
            | Self::OrderAccepted { .. }
            | Self::OrderRejected { .. }
            | Self::OrderCancelled { .. }
            | Self::OrderModified { .. }
            | Self::OrderReplaced { .. }
            | Self::CancelAll { .. }
            | Self::Balance { .. }
            | Self::OrderExpired { .. }
            | Self::FeeReleased { .. }
            | Self::RequestQueued { .. }
            | Self::RequestRefused { .. }
            | Self::Outcome { .. }
            | Self::Fill { .. }
            | Self::Rotation { .. }
            | Self::Snapshot { .. } => "unknown",
        }
    }

    fn to_value(&self, format: RecordFormat) -> Result<Value, JournalError> {
        let (body, book, end) = if let Self::EthSpot(event) = self {
            (event.body(), Some(ETH_BOOK), event.last_seq())
        } else {
            (
                self,
                kinds::names_the_book(self.kind()).then_some(kinds::BOOK),
                None,
            )
        };
        if book == Some(ETH_BOOK) && matches!(body, Self::BookListed) {
            return Ok(EthSpotRecord::listing());
        }
        let mut value = body.to_value_without_book(format)?;
        if let Some(book) = book {
            let fields = value
                .as_object_mut()
                .ok_or_else(|| JournalError::new("a body is not an object", self.kind()))?;
            fields.insert("book".to_owned(), Value::String(book.to_owned()));
            if let Some(end) = end {
                fields.insert("last_seq".to_owned(), end.into());
            }
        }
        Ok(value)
    }

    #[expect(clippy::too_many_lines, reason = "the match lists every variant")]
    fn to_value_without_book(&self, format: RecordFormat) -> Result<Value, JournalError> {
        if let Some(value) = kinds::to_value(self) {
            return Ok(value);
        }
        match self {
            Self::Launch {
                rule_version,
                custody: None,
            } => to_value(&LaunchWire {
                assets: format_1_assets(),
                rule_version: *rule_version,
            }),
            Self::Launch {
                rule_version,
                custody: Some(custody),
            } => {
                let (rails, operators, limits, markets, faucet_assets) = custody.to_wire();
                to_value(&Launch2Wire {
                    assets: format_2_assets(),
                    faucet_assets,
                    limits,
                    markets,
                    operators,
                    pilot_rules: custody.is_rehearsal().then_some(true),
                    rails,
                    rule_version: *rule_version,
                })
            }
            Self::FormatUpgrade {
                parent,
                from_format,
                custody,
                rule_version,
                opening,
            } => {
                let (rails, operators, limits, markets, faucet_assets) = custody.to_wire();
                to_value(&UpgradeWire {
                    assets: format_2_assets(),
                    baseline: opening.baseline.to_wire(),
                    faucet_assets,
                    fees: opening.fees.to_wire(),
                    from_format: *from_format,
                    limits,
                    markets,
                    operators,
                    parent_gen: format!("{:032x}", parent.position.generation().get()),
                    parent_hash: parent.hash.to_string(),
                    parent_seq: parent.position.seq(),
                    rails,
                    rule_version: *rule_version,
                })
            }
            Self::OptionsUpgrade {
                parent,
                settlement_house,
            } => to_value(&OptionsUpgradeWire {
                parent_gen: format!("{:032x}", parent.position.generation().get()),
                parent_hash: parent.hash.to_string(),
                parent_seq: parent.position.seq(),
                from_format: RecordFormat::Two.number(),
                settlement_house: format!("{:032x}", settlement_house.get()),
            }),
            Self::Option(event) => event.body_value(),
            Self::SpotUpgrade { parent } => to_value(&SpotUpgradeWire {
                from_format: RecordFormat::Two.number(),
                parent_gen: format!("{:032x}", parent.position.generation().get()),
                parent_hash: parent.hash.to_string(),
                parent_seq: parent.position.seq(),
                purpose: "spot_markets".to_owned(),
            }),
            Self::BookListed => Ok(listing(format)),
            Self::ClockSample {
                offset_ns,
                error_ns,
            } => to_value(&ClockWire {
                error_ns: *error_ns,
                offset_ns: *offset_ns,
            }),
            Self::Seal {
                scheduled,
                rule_version,
                reference,
                commitment,
            } => to_value(&SealWire {
                commitment: hex(commitment.as_bytes()),
                reference: reference.map(Price::ticks),
                rule_version: *rule_version,
                scheduled: format_time(*scheduled)?,
            }),
            Self::SealSkipped { scheduled, reason } => to_value(&SkipWire {
                reason: reason.name().to_owned(),
                scheduled: format_time(*scheduled)?,
            }),
            Self::RegionLossRecovery { parent, orphaned } => to_value(&RecoveryWire {
                orphaned: orphaned.iter().map(ToString::to_string).collect(),
                parent_gen: format!("{:032x}", parent.position.generation().get()),
                parent_hash: parent.hash.to_string(),
                parent_seq: parent.position.seq(),
            }),
            Self::Custody(event) => event.to_value(),
            Self::CustodyBalance(balance) => Ok(balance.to_value()),
            Self::SegmentConfirmed {
                segment,
                last,
                clock_error_ns,
            } => Ok(segment_confirmed_value(segment, *last, *clock_error_ns)),
            Self::EthSpot(_)
            | Self::AccountOpened
            | Self::FaucetCredit { .. }
            | Self::OrderAccepted { .. }
            | Self::OrderRejected { .. }
            | Self::OrderCancelled { .. }
            | Self::OrderModified { .. }
            | Self::OrderReplaced { .. }
            | Self::CancelAll { .. }
            | Self::Balance { .. }
            | Self::OrderExpired { .. }
            | Self::FeeReleased { .. }
            | Self::RequestQueued { .. }
            | Self::RequestRefused { .. }
            | Self::Outcome { .. }
            | Self::Fill { .. }
            | Self::Rotation { .. }
            | Self::Snapshot { .. } => {
                Err(JournalError::new("a kind with no encoding", self.kind()))
            }
        }
    }

    fn generation_start(
        kind: &str,
        value: &Value,
        format: RecordFormat,
    ) -> Option<Result<Self, JournalError>> {
        match kind {
            "launch" => Some(Self::launch_from_value(value.clone(), format)),
            "format_upgrade" if format == RecordFormat::Three => {
                Some(if value.get("purpose").is_some() {
                    Self::spot_upgrade_from_value(value.clone())
                } else {
                    Self::options_upgrade_from_value(value.clone())
                })
            }
            "format_upgrade" => Some(Self::upgrade_from_value(value.clone())),
            _ => None,
        }
    }

    fn launch_from_value(value: Value, format: RecordFormat) -> Result<Self, JournalError> {
        if value.get("certification_profile").is_some() {
            return Err(JournalError::new(
                "a certification profile launch, which Rust reads from plan 1zt slice 1",
                "certification_profile",
            ));
        }
        if format == RecordFormat::One {
            let w: LaunchWire = from_value(value)?;
            if w.assets != format_1_assets() {
                return Err(JournalError::new(
                    "a launch's asset list other than record format 1's",
                    "launch",
                ));
            }
            return Ok(Self::Launch {
                rule_version: w.rule_version,
                custody: None,
            });
        }
        let w: Launch2Wire = from_value(value)?;
        if w.assets != format_2_assets() {
            return Err(JournalError::new(
                "a format-2 launch's asset list other than record format 2's",
                "launch",
            ));
        }
        let custody = Custody::from_wire(
            w.rails,
            &w.operators,
            &w.limits,
            &w.markets,
            w.faucet_assets.as_deref(),
        )?;
        let custody = match w.pilot_rules {
            None => custody,
            Some(true) => custody.with_pilot_rules()?,
            Some(false) => {
                return Err(JournalError::new(
                    "pilot_rules is true when present",
                    "launch",
                ));
            }
        };
        custody.check_deposit_day_form()?;
        Ok(Self::Launch {
            rule_version: w.rule_version,
            custody: Some(custody),
        })
    }

    fn spot_upgrade_from_value(value: Value) -> Result<Self, JournalError> {
        let wire: SpotUpgradeWire = from_value(value)?;
        if wire.purpose != "spot_markets" || wire.from_format != RecordFormat::Two.number() {
            return Err(JournalError::new("wrong spot upgrade terms", wire.purpose));
        }
        Ok(Self::SpotUpgrade {
            parent: Checkpoint::new(
                Position::new(
                    Generation::new(parse_hex128(&wire.parent_gen)?),
                    wire.parent_seq,
                ),
                wire.parent_hash.parse()?,
            ),
        })
    }

    fn options_upgrade_from_value(value: Value) -> Result<Self, JournalError> {
        let wire: OptionsUpgradeWire = from_value(value)?;
        if wire.from_format != RecordFormat::Two.number() || wire.parent_seq == 0 {
            return Err(JournalError::new(
                "format 3 requires a format-2 parent",
                wire.parent_seq,
            ));
        }
        Ok(Self::OptionsUpgrade {
            settlement_house: AccountId::new(parse_hex128(&wire.settlement_house)?),
            parent: Checkpoint::new(
                Position::new(
                    Generation::new(parse_hex128(&wire.parent_gen)?),
                    wire.parent_seq,
                ),
                wire.parent_hash.parse()?,
            ),
        })
    }

    fn upgrade_from_value(value: Value) -> Result<Self, JournalError> {
        let w: UpgradeWire = from_value(value)?;
        if w.assets != format_2_assets() {
            return Err(JournalError::new(
                "an upgrade's asset list other than record format 2's",
                "format_upgrade",
            ));
        }
        let custody = Custody::from_wire(
            w.rails,
            &w.operators,
            &w.limits,
            &w.markets,
            w.faucet_assets.as_deref(),
        )?;
        if custody.limits().has_deposit_day() {
            return Err(JournalError::new(
                "a limits map with deposit_day exists only in a pilot-rules journal, and a format_upgrade is never one",
                "format_upgrade",
            ));
        }
        if custody
            .rails()
            .iter()
            .any(|rail| MAINNET_RAILS.contains(&rail.id.as_str()))
        {
            return Err(JournalError::new(
                "a format_upgrade names a mainnet rail",
                "format_upgrade",
            ));
        }
        Ok(Self::FormatUpgrade {
            parent: Checkpoint::new(
                Position::new(Generation::new(parse_hex128(&w.parent_gen)?), w.parent_seq),
                w.parent_hash.parse()?,
            ),
            from_format: w.from_format,
            custody,
            rule_version: w.rule_version,
            opening: Opening {
                baseline: PerAsset::from_wire(&w.baseline, "baseline", &[Asset::Eth, Asset::Trx])?,
                fees: PerAsset::from_wire(&w.fees, "fees", &[Asset::Btc, Asset::Eth, Asset::Trx])?,
            },
        })
    }

    fn from_value(
        kind: &str,
        mut value: Value,
        format: RecordFormat,
    ) -> Result<Self, JournalError> {
        if kind.starts_with("option_") {
            return OptionEvent::from_body(kind, value).map(|event| Self::Option(Box::new(event)));
        }
        if format == RecordFormat::Three
            && value.get("book").and_then(Value::as_str) == Some(ETH_BOOK)
        {
            return Self::eth_from_value(kind, value);
        }
        if kinds::names_the_book(kind) {
            let book = value
                .as_object_mut()
                .and_then(|m| m.remove("book"))
                .ok_or_else(|| {
                    JournalError::new("a record about the book does not name it", kind)
                })?;
            if book != Value::String(kinds::BOOK.to_owned()) {
                return Err(JournalError::new("a book that is not listed", book));
            }
        }
        Self::from_value_without_book(kind, value, format)
    }

    fn eth_from_value(kind: &str, mut value: Value) -> Result<Self, JournalError> {
        if kind == "book_listed" {
            if value != EthSpotRecord::listing() {
                return Err(JournalError::new(
                    "an ETH listing with different terms",
                    value,
                ));
            }
            return EthSpotRecord::new(Self::BookListed, None).map(Self::EthSpot);
        }
        let fields = value
            .as_object_mut()
            .ok_or_else(|| JournalError::new("a body is not an object", kind))?;
        fields.remove("book");
        let end = fields
            .remove("last_seq")
            .map(|end| {
                end.as_u64()
                    .ok_or_else(|| JournalError::new("wrong ETH transaction end", end))
            })
            .transpose()?;
        let body = Self::from_value_without_book(kind, value, RecordFormat::Three)?;
        EthSpotRecord::new(body, end).map(Self::EthSpot)
    }

    fn from_value_without_book(
        kind: &str,
        value: Value,
        format: RecordFormat,
    ) -> Result<Self, JournalError> {
        if format != RecordFormat::One && kind == "balance" {
            return CustodyBalance::from_value(&value).map(Self::CustodyBalance);
        }
        if kind == "segment_confirmed" {
            return segment_confirmed_from_value(&value);
        }
        if let Some(event) = CustodyEvent::from_value(kind, &value) {
            return event.map(Self::Custody);
        }
        if let Some(body) = kinds::from_value(kind, &value, format) {
            return body;
        }
        if let Some(body) = Self::generation_start(kind, &value, format) {
            return body;
        }
        Ok(match kind {
            "book_listed" => {
                if value != listing(format) {
                    return Err(JournalError::new(
                        "a listing other than record format 1's BTC-USDT, with its launch's rule version",
                        value,
                    ));
                }
                Self::BookListed
            }
            "clock_sample" => {
                let w: ClockWire = from_value(value)?;
                Self::ClockSample {
                    offset_ns: w.offset_ns,
                    error_ns: w.error_ns,
                }
            }
            "seal" => {
                let w: SealWire = from_value(value)?;
                Self::Seal {
                    scheduled: parse_time(&w.scheduled)?,
                    rule_version: w.rule_version,
                    reference: w.reference.map(Price::new),
                    commitment: Commitment::from_bytes(parse_hex32(&w.commitment)?),
                }
            }
            "seal_skipped" => {
                let w: SkipWire = from_value(value)?;
                let reason = SkipReason::parse(&w.reason)?;
                if reason == SkipReason::MarketHalted && format == RecordFormat::One {
                    return Err(JournalError::new(
                        "market_halted is a record format 2 skip reason",
                        w.reason,
                    ));
                }
                Self::SealSkipped {
                    scheduled: parse_time(&w.scheduled)?,
                    reason,
                }
            }
            "region_loss_recovery" => {
                let w: RecoveryWire = from_value(value)?;
                Self::RegionLossRecovery {
                    parent: Checkpoint::new(
                        Position::new(Generation::new(parse_hex128(&w.parent_gen)?), w.parent_seq),
                        w.parent_hash.parse()?,
                    ),
                    orphaned: w
                        .orphaned
                        .iter()
                        .map(|k| k.parse())
                        .collect::<Result<_, _>>()?,
                }
            }
            other => return Err(JournalError::new("unknown record kind", other)),
        })
    }
}

/// The record formats a line may carry in `fmt` (record format 1, section 1; record format 2,
/// section 1). Every record of a generation carries its first record's format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RecordFormat {
    /// Record format 1 (`specs/001a-record-format-1.md`).
    One,
    /// Record format 2 (`specs/001c-record-format-2.md`): custody.
    Two,
    /// Record format 3 (plans 1zzk and 1zzl): typed book IDs and additional books.
    Three,
}

impl RecordFormat {
    /// The number a line carries in `fmt`.
    #[must_use]
    pub const fn number(self) -> u64 {
        match self {
            Self::One => 1,
            Self::Two => 2,
            Self::Three => 3,
        }
    }

    fn from_number(n: u64) -> Option<Self> {
        match n {
            1 => Some(Self::One),
            2 => Some(Self::Two),
            3 => Some(Self::Three),
            _ => None,
        }
    }
}

/// Record format 1's number, which snapshot encoding 3 carries as its `record_format`.
pub const RECORD_FORMAT: u64 = 1;

/// One journal record (spec 1 Records 2).
///
/// On disk and in segments a record is one line of canonical JSON: keys sorted, no spaces,
/// integers only and none above [`MAX_JSON_INT`], ids and hashes as lowercase hex. Its hash
/// is the SHA-256 of that line, and the next record names it as `prev`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// Where the record sits in the journal.
    pub position: Position,
    /// The record format of its generation.
    pub format: RecordFormat,
    /// When the writer made it.
    pub time: UtcMicros,
    /// The account's pseudonymous id, if the record concerns one account.
    pub account: Option<AccountId>,
    /// The hash of the record before it.
    pub prev: RecordHash,
    /// What it says.
    pub body: Body,
}

impl Record {
    /// The record's canonical line, without a line break.
    ///
    /// # Errors
    ///
    /// Fails if a number is above [`MAX_JSON_INT`] or a time is out of range.
    pub fn to_line(&self) -> Result<String, JournalError> {
        self.check_generation_rules()?;
        self.check_format()?;
        let body = if let Body::EthSpot(event) = &self.body {
            event.body()
        } else {
            &self.body
        };
        kinds::check_kinds(body, self.format)?;
        self.check_custody()?;
        let wire = RecordWire {
            account: self.account.map(|a| format!("{:032x}", a.get())),
            body: self.body.to_value(self.format)?,
            fmt: self.format.number(),
            generation: format!("{:032x}", self.position.generation().get()),
            kind: self.body.kind().to_owned(),
            prev: self.prev.to_string(),
            seq: self.position.seq(),
            time: format_time(self.time)?,
        };
        let value = to_value(&wire)?;
        let mut out = String::new();
        canonical(&value, &mut out)?;
        Ok(out)
    }

    /// The typed identity when this record concerns a specific book.
    #[must_use]
    pub fn book_id(&self) -> Option<BookId> {
        if let Body::Option(event) = &self.body {
            return event.series().cloned().map(BookId::Option);
        }
        if matches!(&self.body, Body::EthSpot(_)) {
            return Some(BookId::EthSpot);
        }
        (kinds::names_the_book(self.body.kind())
            || matches!(&self.body, Body::CustodyBalance(balance) if balance.book)
            || matches!(self.body, Body::BookListed))
        .then_some(BookId::Spot)
    }

    fn check_custody(&self) -> Result<(), JournalError> {
        match &self.body {
            Body::Custody(event) => event.check(self.account),
            Body::Option(event) => event.check(self.account, self.position.seq(), self.time),
            Body::OptionsUpgrade {
                settlement_house, ..
            } if is_ledger(*settlement_house) => Err(JournalError::new(
                "a settlement house must be a trading account",
                self.position,
            )),
            Body::EthSpot(event) => {
                if self.account.is_some_and(is_ledger) {
                    return Err(JournalError::new(
                        "an ETH auction record needs a trading account",
                        self.position,
                    ));
                }
                event.check(self.account.is_some(), self.position.seq())
            }
            Body::FaucetCredit { credits, .. }
                if credits.iter().any(|credit| credit.asset == Asset::Eth)
                    && self.account.is_none_or(is_ledger) =>
            {
                Err(JournalError::new(
                    "a paper ETH claim needs a trading account",
                    self.position,
                ))
            }
            Body::CustodyBalance(balance) => balance.check(self.account),
            Body::SegmentConfirmed { last, .. } if self.account.is_some() || last.seq() == 0 => {
                Err(JournalError::new(
                    "a segment_confirmed concerns no account and names a record from 1",
                    self.position,
                ))
            }
            Body::AccountOpened
                if self.format != RecordFormat::One && self.account.is_some_and(is_ledger) =>
            {
                Err(JournalError::new(
                    "an account opened under record format 2 starting with ff, the ledgers' prefix",
                    self.position,
                ))
            }
            _ if self.format != RecordFormat::One && self.account.and_then(ledger_of).is_some() => {
                Err(JournalError::new(
                    "a ledger id on a record that is not its ledger's",
                    self.position,
                ))
            }
            Body::Launch { .. }
            | Body::FormatUpgrade { .. }
            | Body::OptionsUpgrade { .. }
            | Body::SpotUpgrade { .. }
            | Body::BookListed
            | Body::SegmentConfirmed { .. }
            | Body::ClockSample { .. }
            | Body::Seal { .. }
            | Body::SealSkipped { .. }
            | Body::RegionLossRecovery { .. }
            | Body::AccountOpened
            | Body::FaucetCredit { .. }
            | Body::OrderAccepted { .. }
            | Body::OrderRejected { .. }
            | Body::OrderCancelled { .. }
            | Body::OrderModified { .. }
            | Body::OrderReplaced { .. }
            | Body::CancelAll { .. }
            | Body::Balance { .. }
            | Body::OrderExpired { .. }
            | Body::FeeReleased { .. }
            | Body::RequestQueued { .. }
            | Body::RequestRefused { .. }
            | Body::Outcome { .. }
            | Body::Fill { .. }
            | Body::Rotation { .. }
            | Body::Snapshot { .. } => Ok(()),
        }
    }

    fn check_format(&self) -> Result<(), JournalError> {
        match (&self.body, self.format) {
            (
                Body::SpotUpgrade { .. } | Body::EthSpot(_),
                RecordFormat::One | RecordFormat::Two,
            ) => Err(JournalError::new(
                "an ETH book or spot upgrade requires record format 3",
                self.position,
            )),
            (
                Body::Option(_) | Body::OptionsUpgrade { .. },
                RecordFormat::One | RecordFormat::Two,
            ) => Err(JournalError::new(
                "an option kind requires record format 3",
                self.body.kind(),
            )),
            (Body::Launch { .. } | Body::FormatUpgrade { .. }, RecordFormat::Three) => {
                Err(JournalError::new(
                    "record format 3 starts from a format-2 generation",
                    self.position,
                ))
            }
            (
                Body::Custody(_) | Body::CustodyBalance(_) | Body::SegmentConfirmed { .. },
                RecordFormat::One,
            ) => Err(JournalError::new(
                "a format-2 kind in a format-1 record",
                self.body.kind(),
            )),
            (Body::Balance { .. }, RecordFormat::Two | RecordFormat::Three) => Err(
                JournalError::new("a format-1 balance in a format-2 record", self.position),
            ),
            (Body::Launch { custody: None, .. }, RecordFormat::Two) => Err(JournalError::new(
                "a format-2 launch carries rails and operator keys",
                self.position,
            )),
            (
                Body::Launch {
                    custody: Some(_), ..
                },
                RecordFormat::One,
            ) => Err(JournalError::new(
                "a format-1 launch carries no rails or operator keys",
                self.position,
            )),
            (Body::FormatUpgrade { .. }, RecordFormat::One) => Err(JournalError::new(
                "a format_upgrade is a format-2 record",
                self.position,
            )),
            (Body::FormatUpgrade { from_format, .. }, format)
                if *from_format == 0 || *from_format >= format.number() =>
            {
                Err(JournalError::new(
                    "an upgrade's from_format is not below its own format",
                    from_format,
                ))
            }
            (Body::FormatUpgrade { rule_version, .. }, _) if *rule_version != RULE_VERSION_2 => {
                Err(JournalError::new(
                    "an upgrade's rule version is not 2 (record format 2, section 9)",
                    rule_version,
                ))
            }
            (
                Body::Launch {
                    rule_version,
                    custody: Some(_),
                },
                _,
            ) if *rule_version != RULE_VERSION_2 => Err(JournalError::new(
                "a format-2 launch's rule version is not 2 (record format 2, section 9)",
                rule_version,
            )),
            _ => Ok(()),
        }
    }

    fn check_generation_rules(&self) -> Result<(), JournalError> {
        let starts = self.starts_generation();
        if starts && self.account.is_some() {
            return Err(JournalError::new(
                "a generation's first record concerns no account",
                self.position,
            ));
        }
        match &self.body {
            Body::Launch { .. } if self.position.seq() != 1 || self.prev != RecordHash::ZERO => {
                Err(JournalError::new(
                    "a launch record is number 1 and follows the zero hash",
                    self.position,
                ))
            }
            Body::RegionLossRecovery { parent, .. }
                if parent.position.generation() == self.position.generation()
                    || parent.position.seq().checked_add(1) != Some(self.position.seq())
                    || self.prev != parent.hash =>
            {
                Err(JournalError::new(
                    "a recovery record starts a new generation right after its parent and chains from it",
                    self.position,
                ))
            }
            Body::OptionsUpgrade { parent, .. } | Body::SpotUpgrade { parent }
                if parent.position.seq() == 0 =>
            {
                Err(JournalError::new(
                    "format 3 requires a format-2 parent",
                    self.position,
                ))
            }
            Body::FormatUpgrade { parent, .. }
            | Body::OptionsUpgrade { parent, .. }
            | Body::SpotUpgrade { parent }
                if parent.position.generation() == self.position.generation()
                    || parent.position.seq().checked_add(1) != Some(self.position.seq())
                    || self.prev != parent.hash =>
            {
                Err(JournalError::new(
                    "an upgrade record starts a new generation right after its parent and chains from it",
                    self.position,
                ))
            }
            Body::Launch { .. }
            | Body::FormatUpgrade { .. }
            | Body::OptionsUpgrade { .. }
            | Body::SpotUpgrade { .. }
            | Body::Option(_)
            | Body::EthSpot(_)
            | Body::BookListed
            | Body::Custody(_)
            | Body::CustodyBalance(_)
            | Body::SegmentConfirmed { .. }
            | Body::ClockSample { .. }
            | Body::Seal { .. }
            | Body::SealSkipped { .. }
            | Body::RegionLossRecovery { .. }
            | Body::AccountOpened
            | Body::FaucetCredit { .. }
            | Body::OrderAccepted { .. }
            | Body::OrderRejected { .. }
            | Body::OrderCancelled { .. }
            | Body::OrderModified { .. }
            | Body::OrderReplaced { .. }
            | Body::CancelAll { .. }
            | Body::Balance { .. }
            | Body::OrderExpired { .. }
            | Body::FeeReleased { .. }
            | Body::RequestQueued { .. }
            | Body::RequestRefused { .. }
            | Body::Outcome { .. }
            | Body::Fill { .. }
            | Body::Rotation { .. }
            | Body::Snapshot { .. } => Ok(()),
        }
    }

    pub(crate) const fn starts_generation(&self) -> bool {
        matches!(
            self.body,
            Body::Launch { .. }
                | Body::RegionLossRecovery { .. }
                | Body::FormatUpgrade { .. }
                | Body::OptionsUpgrade { .. }
                | Body::SpotUpgrade { .. }
        )
    }

    /// The SHA-256 of [`Record::to_line`].
    ///
    /// # Errors
    ///
    /// Fails as [`Record::to_line`] does.
    pub fn hash(&self) -> Result<RecordHash, JournalError> {
        Ok(RecordHash::from_bytes(
            Sha256::digest(self.to_line()?.as_bytes()).into(),
        ))
    }

    /// Reads a line, refusing any that is not exactly the canonical line of its record.
    ///
    /// # Errors
    ///
    /// Fails if the line is not valid, not canonical, or holds an unknown kind or field.
    pub fn parse_line(line: &str) -> Result<Self, JournalError> {
        let value: Value =
            serde_json::from_str(line).map_err(|e| JournalError::new("not JSON", e))?;
        let format = match value.get("fmt") {
            Some(Value::Number(n)) => match n.as_u64().and_then(RecordFormat::from_number) {
                Some(format) => format,
                None => {
                    return Err(JournalError::new(
                        "record format",
                        format!("{n} is not 1, 2 or 3"),
                    ));
                }
            },
            Some(other) => {
                return Err(JournalError::new(
                    "record format",
                    format!("{other} is not 1, 2 or 3"),
                ));
            }
            None => return Err(JournalError::new("record format", "missing")),
        };
        let mut again = String::new();
        canonical(&value, &mut again)?;
        if again != line {
            return Err(JournalError::new("not canonical", line));
        }
        let wire: RecordWire = from_value(value)?;
        if wire.seq == 0 {
            return Err(JournalError::new("a seq is from 1", line));
        }
        let record = Self {
            position: Position::new(Generation::new(parse_hex128(&wire.generation)?), wire.seq),
            format,
            time: parse_time(&wire.time)?,
            account: wire
                .account
                .as_deref()
                .map(parse_hex128)
                .transpose()?
                .map(AccountId::new),
            prev: wire.prev.parse()?,
            body: Body::from_value(&wire.kind, wire.body, format)?,
        };
        if record.to_line()? != line {
            return Err(JournalError::new("does not re-encode to itself", line));
        }
        Ok(record)
    }
}

fn to_value<T: Serialize>(t: &T) -> Result<Value, JournalError> {
    serde_json::to_value(t).map_err(|e| JournalError::new("cannot encode", e))
}

fn from_value<T: for<'de> Deserialize<'de>>(v: Value) -> Result<T, JournalError> {
    serde_json::from_value(v).map_err(|e| JournalError::new("wrong fields", e))
}

pub(crate) fn canonical_text(value: &Value) -> Result<String, JournalError> {
    let mut out = String::new();
    canonical(value, &mut out)?;
    Ok(out)
}

fn canonical(value: &Value, out: &mut String) -> Result<(), JournalError> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            let fits = n
                .as_u64()
                .map(|u| u <= MAX_JSON_INT)
                .or_else(|| n.as_i64().map(|i| i.unsigned_abs() <= MAX_JSON_INT));
            if fits != Some(true) {
                return Err(JournalError::new(
                    "a number a JSON reader may not read exactly",
                    n,
                ));
            }
            out.push_str(&n.to_string());
        }
        Value::String(s) => out.push_str(&Value::String(s.clone()).to_string()),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => object(map, out)?,
    }
    Ok(())
}

fn object(map: &Map<String, Value>, out: &mut String) -> Result<(), JournalError> {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    out.push('{');
    for (i, key) in keys.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&Value::String(key.clone()).to_string());
        out.push(':');
        canonical(&map[key], out)?;
    }
    out.push('}');
    Ok(())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

pub(crate) fn parse_hex128(s: &str) -> Result<u128, JournalError> {
    if s.len() != 32 || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(JournalError::new("not 32 lowercase hex digits", s));
    }
    u128::from_str_radix(s, 16).map_err(|e| JournalError::new("not hex", e))
}

const TIME_FORMAT: &[time::format_description::BorrowedFormatItem<'_>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]Z"
);

pub(crate) fn format_time(t: UtcMicros) -> Result<String, JournalError> {
    let nanos = i128::from(t.get())
        .checked_mul(1000)
        .ok_or(JournalError::new("time out of range", t.get()))?;
    time::OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .map_err(|e| JournalError::new("time out of range", e))?
        .format(TIME_FORMAT)
        .map_err(|e| JournalError::new("time out of range", e))
}

pub(crate) fn parse_time(s: &str) -> Result<UtcMicros, JournalError> {
    let dt = time::PrimitiveDateTime::parse(s, TIME_FORMAT)
        .map_err(|e| JournalError::new("time not as YYYY-MM-DDThh:mm:ss.ffffffZ", e))?
        .assume_utc();
    let micros = u64::try_from(dt.unix_timestamp_nanos() / 1000)
        .map_err(|e| JournalError::new("time before 1970", e))?;
    let t = UtcMicros::new(micros);
    if format_time(t)? != s {
        return Err(JournalError::new(
            "time not as YYYY-MM-DDThh:mm:ss.ffffffZ",
            s,
        ));
    }
    Ok(t)
}
