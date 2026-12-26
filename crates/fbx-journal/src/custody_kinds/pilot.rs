use super::{
    AccountId, CustodyEvent, Generation, JournalError, Map, OperatorKey, OperatorSignature,
    Position, Value, address, addressed, amount_126, attempt_money, block, check_address,
    check_from_1, check_rail, check_signers, check_text, disposition, field, fields, from_1, hex,
    hex_bytes, json, ledger_of, list, parse_hex32, parse_hex128, parse_time, rising, signers, text,
};
use serde::{Deserialize, Serialize};

use super::money::{AttemptTerms, check_terms};

/// A typed mainnet pilot value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PilotSignature {
    /// The operator.
    pub operator: String,
    /// The signature.
    pub signature: String,
}

/// A typed mainnet pilot value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PilotBlock {
    /// The hash.
    pub hash: String,
    /// The height.
    pub height: u64,
}

/// A typed mainnet pilot value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outpoint {
    /// The txid.
    pub txid: String,
    /// The vout.
    pub vout: u32,
}

/// The active stop a kill switch's resume names (plan 1zt section 5.1, decision 2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PilotStop {
    /// The stop's generation.
    pub r#gen: String,
    /// The stop's sequence number.
    pub seq: u64,
}

/// One of the three kill switches of a pilot-rules journal (plan 1zt section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KillSwitch {
    /// `market_halt`: place, modify and clearing stop at a batch boundary.
    MarketHalt,
    /// `deposits_stop`: eligible bound-address arrivals are held without credit.
    DepositsStop,
    /// `withdrawals_stop`: new user requests and send or bump authorizations are refused.
    WithdrawalsStop,
}

impl KillSwitch {
    /// The three, in encoding 4's `kill_switches` order.
    pub const ALL: [Self; 3] = [Self::MarketHalt, Self::DepositsStop, Self::WithdrawalsStop];

    /// The record kind, which is also the switch's key in encoding 4's `kill_switches`.
    #[must_use]
    pub const fn kind(self) -> &'static str {
        match self {
            Self::MarketHalt => "market_halt",
            Self::DepositsStop => "deposits_stop",
            Self::WithdrawalsStop => "withdrawals_stop",
        }
    }
}

/// What a kill switch record says (plan 1zt section 5.1, decisions 2 and 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwitchRecord {
    /// The switch.
    pub switch: KillSwitch,
    /// True for a stop, false for a resume.
    pub on: bool,
    /// The active stop a resume names; `None` for a stop.
    pub stop: Option<Position>,
    /// The record's nonce, in the stop domain for a stop and the resume domain for a resume.
    pub nonce: u128,
}

/// Bitcoin outpoints or an Ethereum nonce in an authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum InputsOrNonce {
    /// A nonempty set of Bitcoin outpoints.
    Outpoints(Vec<Outpoint>),
    /// An Ethereum account nonce.
    Nonce(u64),
}

/// A mainnet pilot record body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "body",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum PilotKind {
    /// A `PilotAccountEnrolled` record.
    PilotAccountEnrolled {
        /// The account.
        account: String,
        /// The nonce.
        nonce: String,
        /// The operators.
        operators: Vec<PilotSignature>,
        /// The seat.
        seat: String,
    },
    /// A `OwnerWalletAdded` record.
    OwnerWalletAdded {
        /// The active at.
        active_at: String,
        /// The address.
        address: String,
        /// The evidence.
        evidence: String,
        /// The nonce.
        nonce: String,
        /// The operators.
        operators: Vec<PilotSignature>,
        /// The rail.
        rail: String,
    },
    /// A `OwnerWalletRemoved` record.
    OwnerWalletRemoved {
        /// The address.
        address: String,
        /// The nonce.
        nonce: String,
        /// The operators.
        operators: Vec<PilotSignature>,
        /// The rail.
        rail: String,
    },
    /// A `OwnerWalletConfirmed` record.
    OwnerWalletConfirmed {
        /// The address.
        address: String,
        /// The nonce.
        nonce: String,
        /// The operators.
        operators: Vec<PilotSignature>,
        /// The rail.
        rail: String,
        /// The recovery.
        recovery: String,
    },
    /// A `AttemptAuthorized` record.
    AttemptAuthorized {
        /// The amount.
        amount: String,
        /// The attempt.
        attempt: u64,
        /// The destination.
        destination: String,
        /// The fence.
        fence: u64,
        /// The id.
        id: u64,
        /// The inputs or nonce.
        inputs_or_nonce: InputsOrNonce,
        /// The kind.
        kind: String,
    },
    /// A `AttemptResolved` record.
    AttemptResolved {
        /// The attempt.
        attempt: u64,
        /// The block.
        block: PilotBlock,
        /// The evidence.
        evidence: String,
        /// The id.
        id: u64,
        /// The nonce.
        nonce: String,
        /// The occurrence.
        occurrence: u64,
        /// The operators.
        operators: Vec<PilotSignature>,
        /// The outcome.
        outcome: String,
    },
    /// A `RailPaused` record.
    RailPaused {
        /// The cause.
        cause: String,
        /// The nonce.
        nonce: String,
        /// The operators.
        operators: Vec<PilotSignature>,
        /// The rail.
        rail: String,
    },
    /// A `RailResumed` record.
    RailResumed {
        /// The nonce.
        nonce: String,
        /// The operators.
        operators: Vec<PilotSignature>,
        /// The rail.
        rail: String,
    },
    /// A `RailClosing` record.
    RailClosing {
        /// The nonce.
        nonce: String,
        /// The operators.
        operators: Vec<PilotSignature>,
        /// The rail.
        rail: String,
    },
    /// A `FundingStop` record.
    FundingStop {
        /// The on.
        on: bool,
        /// The rail.
        rail: String,
    },
    /// A `MarketHalt` record (plan 1zt).
    MarketHalt {
        /// The book it halts: in this format only the one listed book, the whole pilot.
        book: String,
        /// The nonce.
        nonce: String,
        /// True for a stop, false for a resume.
        on: bool,
        /// The operators.
        operators: Vec<PilotSignature>,
        /// The active stop a resume names.
        stop: Option<PilotStop>,
    },
    /// A `DepositsStop` record (plan 1zt).
    DepositsStop {
        /// The rail it stops: in this format only `None`, every rail.
        rail: Option<String>,
        /// The nonce.
        nonce: String,
        /// True for a stop, false for a resume.
        on: bool,
        /// The operators.
        operators: Vec<PilotSignature>,
        /// The active stop a resume names.
        stop: Option<PilotStop>,
    },
    /// A `WithdrawalsStop` record (plan 1zt).
    WithdrawalsStop {
        /// The rail it stops: in this format only `None`, every rail.
        rail: Option<String>,
        /// The nonce.
        nonce: String,
        /// True for a stop, false for a resume.
        on: bool,
        /// The operators.
        operators: Vec<PilotSignature>,
        /// The active stop a resume names.
        stop: Option<PilotStop>,
    },
}

/// A format-2 mainnet pilot body or a mainnet amendment of an existing body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PilotEvent {
    /// One of the ten new kinds.
    Kind(PilotKind),
    /// A mainnet deposit disposition with its origin.
    Deposit {
        /// The existing disposition body.
        base: Box<CustodyEvent>,
        /// The ordered origin addresses and optional null input.
        origin: Vec<Option<String>>,
    },
    /// A preparation with its lease fence.
    Prepared {
        /// The existing preparation body.
        base: Box<CustodyEvent>,
        /// The positive fence value.
        fence: u64,
    },
    /// A record of plan 1zr in its pilot-rules form.
    Zr(Box<super::zr::ZrEvent>),
    /// A house address signed by both operators.
    HouseAddress {
        /// The existing house address body.
        base: Box<CustodyEvent>,
        /// The signature nonce.
        nonce: u128,
        /// The two operator signatures.
        operators: [OperatorSignature; 2],
    },
    /// A Money v0 authorization carrying its complete unsigned transaction terms.
    Authorized {
        /// The old body's fields.
        base: Box<PilotKind>,
        /// The complete terms.
        terms: AttemptTerms,
    },
}

const KINDS: &[&str] = &[
    "pilot_account_enrolled",
    "owner_wallet_added",
    "owner_wallet_removed",
    "owner_wallet_confirmed",
    "attempt_authorized",
    "attempt_resolved",
    "rail_paused",
    "rail_resumed",
    "rail_closing",
    "funding_stop",
    "market_halt",
    "deposits_stop",
    "withdrawals_stop",
];

impl PilotEvent {
    pub(super) fn parse(kind: &str, value: &Value) -> Option<Result<Self, JournalError>> {
        if kind == "attempt_authorized" && value.get("terms").is_some() {
            return Some(Self::authorized(value));
        }
        if super::zr::ZrEvent::applies(kind, value) {
            return Some(super::zr::ZrEvent::parse(kind, value).map(|e| Self::Zr(Box::new(e))));
        }
        if KINDS.contains(&kind) {
            return Some(Self::new_kind(kind, value));
        }
        let amended = match kind {
            "deposit_credited" | "deposit_suspense" => value.get("origin").is_some(),
            "withdrawal_prepared" => value.get("fence").is_some(),
            "house_address" => value.get("nonce").is_some() || value.get("operators").is_some(),
            _ => false,
        };
        amended.then(|| Self::amendment(kind, value))
    }

    fn authorized(value: &Value) -> Result<Self, JournalError> {
        let raw = value
            .as_object()
            .ok_or_else(|| JournalError::new("not a pilot body", "attempt_authorized"))?;
        let given = raw
            .get("terms")
            .cloned()
            .ok_or_else(|| JournalError::new("missing complete terms", "attempt_authorized"))?;
        let terms: AttemptTerms = serde_json::from_value(given)
            .map_err(|e| JournalError::new("invalid authorization terms", e))?;
        let mut without_terms = raw.clone();
        without_terms.remove("terms");
        let Self::Kind(base) = Self::new_kind("attempt_authorized", &Value::Object(without_terms))?
        else {
            return Err(JournalError::new(
                "not an attempt_authorized",
                "attempt_authorized",
            ));
        };
        if let PilotKind::AttemptAuthorized {
            amount,
            destination,
            inputs_or_nonce,
            kind,
            ..
        } = &base
        {
            check_terms(kind, amount, destination, inputs_or_nonce, &terms)?;
        } else {
            return Err(JournalError::new(
                "not an attempt_authorized",
                "attempt_authorized",
            ));
        }
        Ok(Self::Authorized {
            base: Box::new(base),
            terms,
        })
    }

    fn new_kind(kind: &str, value: &Value) -> Result<Self, JournalError> {
        let wire = json!({"kind": kind, "body": value});
        let event: PilotKind =
            serde_json::from_value(wire).map_err(|e| JournalError::new("invalid pilot body", e))?;
        let f = value
            .as_object()
            .ok_or_else(|| JournalError::new("not a pilot body", kind))?;
        if let Some(rail) = f.get("rail").filter(|r| !r.is_null()) {
            check_rail(
                rail.as_str()
                    .ok_or_else(|| JournalError::new("invalid rail", kind))?,
            )?;
        }
        for name in ["address", "destination"] {
            if f.contains_key(name) {
                address(f, name)?;
            }
        }
        if f.contains_key("nonce") {
            parse_hex128(text(f, "nonce")?)?;
        }
        if f.contains_key("recovery") {
            parse_hex128(text(f, "recovery")?)?;
        }
        if f.contains_key("evidence") {
            check_text(text(f, "evidence")?)?;
        }
        if f.contains_key("active_at") {
            parse_time(text(f, "active_at")?)?;
        }
        for name in ["id", "attempt", "fence", "occurrence"] {
            if f.contains_key(name) {
                from_1(f, name)?;
            }
        }
        if f.contains_key("amount") {
            amount_126(f, "amount")?;
        }
        if f.contains_key("block") {
            block(field(f, "block")?)?;
        }
        if f.contains_key("operators") {
            if let Some(on) = KillSwitch::ALL
                .iter()
                .any(|s| s.kind() == kind)
                .then(|| f.get("on").and_then(Value::as_bool))
            {
                let signatures = list(f, "operators")?;
                if signatures.len() != if on == Some(true) { 1 } else { 2 } {
                    return Err(JournalError::new(
                        "a stop carries one operator's signature and a resume both",
                        signatures.len(),
                    ));
                }
                if signatures.len() == 2 {
                    check_signers(&signers(f)?)?;
                } else {
                    for signature in signatures {
                        let signature = fields(signature, &["operator", "signature"])?;
                        text(signature, "operator")?.parse::<OperatorKey>()?;
                        hex_bytes::<64>(text(signature, "signature")?)?;
                    }
                }
            } else if kind == "rail_paused" {
                let signatures = list(f, "operators")?;
                if signatures.len() > 1 {
                    return Err(JournalError::new(
                        "too many pause signatures",
                        signatures.len(),
                    ));
                }
                for signature in signatures {
                    let signature = fields(signature, &["operator", "signature"])?;
                    text(signature, "operator")?.parse::<OperatorKey>()?;
                    hex_bytes::<64>(text(signature, "signature")?)?;
                }
            } else {
                let signatures = signers(f)?;
                check_signers(&signatures)?;
            }
        }
        Self::check_specific(&event)?;
        Ok(Self::Kind(event))
    }

    fn check_specific(event: &PilotKind) -> Result<(), JournalError> {
        match event {
            PilotKind::PilotAccountEnrolled { account, seat, .. } => {
                let account = AccountId::new(parse_hex128(account)?);
                if ledger_of(account).is_some()
                    || !["auditor", "maker", "retail-1", "retail-2"].contains(&seat.as_str())
                {
                    return Err(JournalError::new("invalid pilot seat or account", seat));
                }
            }
            PilotKind::AttemptAuthorized {
                inputs_or_nonce,
                kind,
                ..
            } => {
                if !["send", "bump", "cancel"].contains(&kind.as_str()) {
                    return Err(JournalError::new("invalid attempt kind", kind));
                }
                match inputs_or_nonce {
                    InputsOrNonce::Nonce(n) if *n > crate::record::MAX_JSON_INT => {
                        return Err(JournalError::new("nonce too large", n));
                    }
                    InputsOrNonce::Outpoints(points) => {
                        if points.is_empty() || !rising(points.iter().map(|p| (&p.txid, p.vout))) {
                            return Err(JournalError::new(
                                "outpoints not sorted and unique",
                                points.len(),
                            ));
                        }
                        for point in points {
                            parse_hex32(&point.txid)?;
                        }
                    }
                    InputsOrNonce::Nonce(_) => {}
                }
            }
            PilotKind::AttemptResolved { outcome, .. }
                if !["paid", "not_paid"].contains(&outcome.as_str()) =>
            {
                return Err(JournalError::new("invalid resolution outcome", outcome));
            }
            PilotKind::RailPaused { cause, .. }
                if ![
                    "node",
                    "operator",
                    "provider",
                    "uncertain_send",
                    "usdt_check",
                ]
                .contains(&cause.as_str()) =>
            {
                return Err(JournalError::new("invalid pause cause", cause));
            }
            PilotKind::MarketHalt { book, .. } if book != crate::kinds::BOOK => {
                return Err(JournalError::new(
                    "a kill switch covers the whole pilot: market_halt's book is the one listed book",
                    book,
                ));
            }
            PilotKind::DepositsStop {
                rail: Some(rail), ..
            }
            | PilotKind::WithdrawalsStop {
                rail: Some(rail), ..
            } => {
                return Err(JournalError::new(
                    "a kill switch covers the whole pilot: a deposits or withdrawals switch's rail is null, every rail",
                    rail,
                ));
            }
            PilotKind::MarketHalt { on, stop, .. }
            | PilotKind::DepositsStop { on, stop, .. }
            | PilotKind::WithdrawalsStop { on, stop, .. } => {
                if *on != stop.is_none() {
                    return Err(JournalError::new(
                        "a stop's stop is null and a resume's is a position",
                        on,
                    ));
                }
                if let Some(stop) = stop {
                    parse_hex128(&stop.r#gen)?;
                    check_from_1("stop seq", stop.seq)?;
                }
            }
            PilotKind::OwnerWalletAdded { .. }
            | PilotKind::OwnerWalletRemoved { .. }
            | PilotKind::OwnerWalletConfirmed { .. }
            | PilotKind::AttemptResolved { .. }
            | PilotKind::RailPaused { .. }
            | PilotKind::RailResumed { .. }
            | PilotKind::RailClosing { .. }
            | PilotKind::FundingStop { .. } => {}
        }
        Ok(())
    }

    /// The switch, direction, named stop and nonce of a kill switch record; `None` for any other
    /// record.
    pub(super) fn kill_switch(&self) -> Option<Result<SwitchRecord, JournalError>> {
        let (switch, nonce, on, stop) = match self {
            Self::Kind(PilotKind::MarketHalt {
                nonce, on, stop, ..
            }) => (KillSwitch::MarketHalt, nonce, on, stop),
            Self::Kind(PilotKind::DepositsStop {
                nonce, on, stop, ..
            }) => (KillSwitch::DepositsStop, nonce, on, stop),
            Self::Kind(PilotKind::WithdrawalsStop {
                nonce, on, stop, ..
            }) => (KillSwitch::WithdrawalsStop, nonce, on, stop),
            Self::Kind(_)
            | Self::Deposit { .. }
            | Self::Prepared { .. }
            | Self::Zr(_)
            | Self::HouseAddress { .. }
            | Self::Authorized { .. } => return None,
        };
        let read = || {
            let stop = stop
                .as_ref()
                .map(|s| {
                    Ok::<_, JournalError>(Position::new(
                        Generation::new(parse_hex128(&s.r#gen)?),
                        s.seq,
                    ))
                })
                .transpose()?;
            Ok(SwitchRecord {
                switch,
                on: *on,
                stop,
                nonce: parse_hex128(nonce)?,
            })
        };
        Some(read())
    }

    fn amendment(kind: &str, value: &Value) -> Result<Self, JournalError> {
        let mut raw = value
            .as_object()
            .cloned()
            .ok_or_else(|| JournalError::new("not an amended body", kind))?;
        let event = match kind {
            "deposit_credited" | "deposit_suspense" => {
                let origin: Vec<Option<String>> = serde_json::from_value(
                    raw.remove("origin")
                        .ok_or_else(|| JournalError::new("missing origin", kind))?,
                )
                .map_err(|e| JournalError::new("invalid origin", e))?;
                if origin.is_empty() || origin.iter().skip(1).any(Option::is_none) {
                    return Err(JournalError::new("invalid origin", kind));
                }
                let addresses = origin.iter().flatten().collect::<Vec<_>>();
                if !rising(addresses.iter()) {
                    return Err(JournalError::new("origin not sorted and unique", kind));
                }
                for address in addresses {
                    check_address(address)?;
                }
                let base = disposition(kind, &Value::Object(raw))?;
                Self::Deposit {
                    base: Box::new(base),
                    origin,
                }
            }
            "withdrawal_prepared" => {
                let fence = raw
                    .remove("fence")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| JournalError::new("invalid fence", kind))?;
                check_from_1("fence", fence)?;
                let base = attempt_money(kind, &Value::Object(raw))?;
                Self::Prepared {
                    base: Box::new(base),
                    fence,
                }
            }
            _ => {
                let nonce = raw
                    .remove("nonce")
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .ok_or_else(|| JournalError::new("invalid nonce", kind))?;
                let operators = raw
                    .remove("operators")
                    .ok_or_else(|| JournalError::new("missing operators", kind))?;
                let signed = Map::from_iter([("operators".to_owned(), operators)]);
                let operators = signers(&signed)?;
                check_signers(&operators)?;
                let base = addressed(kind, &Value::Object(raw))?;
                Self::HouseAddress {
                    base: Box::new(base),
                    nonce: parse_hex128(&nonce)?,
                    operators,
                }
            }
        };
        Ok(event)
    }

    pub(super) fn kind(&self) -> &'static str {
        match self {
            Self::Kind(event) => match event {
                PilotKind::PilotAccountEnrolled { .. } => "pilot_account_enrolled",
                PilotKind::OwnerWalletAdded { .. } => "owner_wallet_added",
                PilotKind::OwnerWalletRemoved { .. } => "owner_wallet_removed",
                PilotKind::OwnerWalletConfirmed { .. } => "owner_wallet_confirmed",
                PilotKind::AttemptAuthorized { .. } => "attempt_authorized",
                PilotKind::AttemptResolved { .. } => "attempt_resolved",
                PilotKind::RailPaused { .. } => "rail_paused",
                PilotKind::RailResumed { .. } => "rail_resumed",
                PilotKind::RailClosing { .. } => "rail_closing",
                PilotKind::FundingStop { .. } => "funding_stop",
                PilotKind::MarketHalt { .. } => "market_halt",
                PilotKind::DepositsStop { .. } => "deposits_stop",
                PilotKind::WithdrawalsStop { .. } => "withdrawals_stop",
            },
            Self::Zr(event) => event.kind(),
            Self::Deposit { base, .. }
            | Self::Prepared { base, .. }
            | Self::HouseAddress { base, .. } => base.kind(),
            Self::Authorized { .. } => "attempt_authorized",
        }
    }

    pub(super) fn rails(&self) -> Vec<&str> {
        match self {
            Self::Kind(
                PilotKind::OwnerWalletAdded { rail, .. }
                | PilotKind::OwnerWalletRemoved { rail, .. }
                | PilotKind::OwnerWalletConfirmed { rail, .. }
                | PilotKind::RailPaused { rail, .. }
                | PilotKind::RailResumed { rail, .. }
                | PilotKind::RailClosing { rail, .. }
                | PilotKind::FundingStop { rail, .. },
            ) => vec![rail],
            Self::Kind(_) | Self::Authorized { .. } => Vec::new(),
            Self::Zr(event) => event.rails(),
            Self::Deposit { base, .. }
            | Self::Prepared { base, .. }
            | Self::HouseAddress { base, .. } => base.rails(),
        }
    }

    pub(super) fn value(&self) -> Result<Value, JournalError> {
        match self {
            Self::Kind(event) => Ok(serde_json::to_value(event)
                .map_err(|e| JournalError::new("cannot encode pilot", e))?["body"]
                .clone()),
            Self::Zr(event) => Ok(event.body().clone()),
            Self::Deposit { base, origin } => {
                let mut body = base.to_value()?;
                body["origin"] = json!(origin);
                Ok(body)
            }
            Self::Prepared { base, fence } => {
                let mut body = base.to_value()?;
                body["fence"] = json!(fence);
                Ok(body)
            }
            Self::HouseAddress {
                base,
                nonce,
                operators,
            } => {
                let mut body = base.to_value()?;
                body["nonce"] = json!(format!("{nonce:032x}"));
                body["operators"] = json!(operators.iter().map(|s| json!({"operator": s.operator.to_string(), "signature": hex(&s.signature)})).collect::<Vec<_>>());
                Ok(body)
            }
            Self::Authorized { base, terms } => {
                let mut body = Self::Kind((**base).clone()).value()?;
                body["terms"] = serde_json::to_value(terms)
                    .map_err(|e| JournalError::new("cannot encode authorization terms", e))?;
                Ok(body)
            }
        }
    }

    pub(super) fn check(&self, account: Option<AccountId>) -> Result<(), JournalError> {
        match self {
            Self::Kind(event) => {
                let user = matches!(
                    event,
                    PilotKind::AttemptAuthorized { .. } | PilotKind::AttemptResolved { .. }
                );
                if if user {
                    !super::zr::user_or_house(account)
                } else {
                    account.is_some()
                } {
                    return Err(JournalError::new("wrong pilot record account", self.kind()));
                }
                Self::new_kind(self.kind(), &self.value()?)?;
                Ok(())
            }
            Self::Zr(event) => event.check(account),
            Self::Prepared { base, .. } => {
                if !super::zr::user_or_house(account) {
                    return Err(JournalError::new("wrong pilot record account", self.kind()));
                }
                for rail in base.rails() {
                    check_rail(rail)?;
                }
                base.check_fields()?;
                base.check_amounts()?;
                base.check_identity()?;
                Self::amendment(self.kind(), &self.value()?)?;
                Ok(())
            }
            Self::Deposit { base, .. } | Self::HouseAddress { base, .. } => {
                base.check_account(account)?;
                for rail in base.rails() {
                    check_rail(rail)?;
                }
                base.check_fields()?;
                base.check_amounts()?;
                base.check_identity()?;
                Self::amendment(self.kind(), &self.value()?)?;
                Ok(())
            }
            Self::Authorized { .. } => {
                if !super::zr::user_or_house(account) {
                    return Err(JournalError::new("wrong pilot record account", self.kind()));
                }
                Self::authorized(&self.value()?)?;
                Ok(())
            }
        }
    }
}
