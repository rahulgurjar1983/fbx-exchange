use fbx_core::engine::Engine;
use fbx_journal::{Asset, Custody, CustodyEvent, Generation};
use serde_json::Value;

use crate::ledgers::{Ledgers, check_pilot_launch};

/// The step file's name in the exchange's data directory, `FBX_DATA_DIR` (spec 1zzk rule 63).
pub const STEP_FILE: &str = "format2-step.json";

/// What the format-2 step writes: the rail-free terms of the new generation and the
/// operator-signed `house_adjusted` records that fund its faucet's houses (spec 1zzk rule 63).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Format2Step {
    terms: Custody,
    funding: Vec<CustodyEvent>,
}

impl Format2Step {
    /// The step of `terms` and `funding`, in the order the records are written.
    #[must_use]
    pub const fn new(terms: Custody, funding: Vec<CustodyEvent>) -> Self {
        Self { terms, funding }
    }

    /// Reads a step file: one JSON object of exactly `terms`, in `FBX_LAUNCH_TERMS`'s grammar
    /// ([`Custody::from_launch_terms`]), and `funding`, a non-empty list of `house_adjusted`
    /// bodies as the journal writes them (spec 1zzk rule 63). Signatures are checked when the
    /// step runs, against the terms' operator keys.
    ///
    /// # Errors
    ///
    /// Says what is wrong when the bytes are not that object.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let value: Value =
            serde_json::from_slice(bytes).map_err(|e| format!("the file is not JSON: {e}"))?;
        let Some(map) = value.as_object() else {
            return Err("the file is not one JSON object".to_owned());
        };
        let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
        keys.sort_unstable();
        if keys != ["funding", "terms"] {
            return Err(format!(
                "the file holds the keys {keys:?}; it holds exactly funding and terms"
            ));
        }
        let terms = serde_json::to_vec(&map["terms"])
            .map_err(|e| format!("terms: {e}"))
            .and_then(|bytes| {
                Custody::from_launch_terms(&bytes).map_err(|e| format!("terms: {e}"))
            })?;
        let Some(bodies) = map["funding"].as_array().filter(|list| !list.is_empty()) else {
            return Err("funding is not a non-empty list of house_adjusted bodies".to_owned());
        };
        let funding = bodies
            .iter()
            .zip(1_usize..)
            .map(|(body, n)| {
                CustodyEvent::house_adjusted_from_body(body)
                    .map_err(|e| format!("funding record {n}: {e}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { terms, funding })
    }

    /// The new generation's terms.
    #[must_use]
    pub const fn terms(&self) -> &Custody {
        &self.terms
    }

    /// The funding records, in the order they are written.
    #[must_use]
    pub fn funding(&self) -> &[CustodyEvent] {
        &self.funding
    }
}

/// What a start may do beyond replaying: the format-2 step (spec 1zzk section 13) and the
/// format switch (section 12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Steps {
    /// The format-2 step when `FBX_FORMAT2_STEP` is on: the step file read, or the check that
    /// failed before the writer (`mode` or `step-file`) and why. `None` when the setting is off.
    pub format2: Option<Result<Format2Step, (&'static str, String)>>,
    /// The format switch, `FBX_FORMAT3_SWITCH`.
    pub format3: bool,
}

/// What a start did about the format-2 step (spec 1zzk section 13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatStep {
    /// The start was not asked to step.
    Off,
    /// A check failed before any write; the start went on in record format `on`.
    Refused {
        /// The failed check: `mode`, `step-file`, `terms`, `funding` or `new-journal`.
        check: &'static str,
        /// Why it failed.
        reason: String,
        /// The record format the start went on in: 1, or 2 on a format-2 head.
        on: u8,
    },
    /// The start appended the `format_upgrade`, the `funded` funding records and a snapshot.
    Stepped {
        /// The funding records written.
        funded: usize,
    },
    /// The head generation was already record format 2; the start wrote the `funded` funding
    /// records whose nonce the journal had not used.
    AlreadyFormat2 {
        /// The funding records written.
        funded: usize,
    },
    /// The head generation was already record format 3; the start wrote nothing for the step.
    AlreadyFormat3,
}

impl FormatStep {
    /// The one start line the outcome earns, or `None` when nothing was asked.
    #[must_use]
    pub fn line(&self) -> Option<String> {
        match self {
            Self::Off => None,
            Self::Refused { check, reason, on } => Some(format!(
                "format-2 step refused: {check}: {reason}; starting on record format {on}"
            )),
            Self::Stepped { funded } => Some(format!(
                "format-2 step: record format 2 started, {funded} house funding records applied, snapshot written"
            )),
            Self::AlreadyFormat2 { funded } => Some(format!(
                "format-2 step: the head generation is already record format 2, {funded} new house funding records applied"
            )),
            Self::AlreadyFormat3 => {
                Some("format-2 step: the head generation is already record format 3".to_owned())
            }
        }
    }
}

pub(crate) fn refused(check: &'static str, reason: impl Into<String>, on: u8) -> FormatStep {
    FormatStep::Refused {
        check,
        reason: reason.into(),
        on,
    }
}

/// The preflight on a format-1 head, before any write (spec 1zzk rule 65): rail-free BTC and
/// USDT faucet terms of a test journal, then each funding record applied, in memory, to the
/// ledgers the upgrade would open, by the code the operator route runs, and houses that then
/// cover one faucet claim.
pub(crate) fn preflight(
    step: &Format2Step,
    engine: &Engine,
    generation: Generation,
) -> Result<(), (&'static str, String)> {
    let terms = step.terms();
    if !terms.rails().is_empty() {
        return Err((
            "terms",
            "the terms name a rail; the step is for a faucet-only test exchange".to_owned(),
        ));
    }
    if terms.faucet_assets() != Some(&[Asset::Btc, Asset::Usdt][..]) {
        return Err((
            "terms",
            "the terms' faucet does not pay BTC and USDT".to_owned(),
        ));
    }
    if terms.is_pilot_rules() || terms.is_mainnet() || terms.is_money_v0() {
        return Err((
            "terms",
            "the terms are a mainnet or Money v0 journal's".to_owned(),
        ));
    }
    check_pilot_launch(terms, false)
        .map_err(|e| ("terms", format!("the upgrade would be refused: {e}")))?;
    let mut trial = Ledgers::start(terms.clone(), engine)
        .map_err(|e| ("terms", format!("the upgrade would be refused: {e}")))?;
    fund(&mut trial, step.funding(), generation)?;
    if !trial.faucet_payable() {
        return Err((
            "funding",
            "the funded houses cannot cover one faucet claim".to_owned(),
        ));
    }
    Ok(())
}

/// Applies `funding` to `ledgers` as the writer would, naming the first record refused.
pub(crate) fn fund(
    ledgers: &mut Ledgers,
    funding: &[CustodyEvent],
    generation: Generation,
) -> Result<(), (&'static str, String)> {
    for (event, n) in funding.iter().zip(1_usize..) {
        ledgers
            .adjust(event, generation)
            .map_err(|e| ("funding", format!("funding record {n} is refused: {e}")))?;
    }
    Ok(())
}
