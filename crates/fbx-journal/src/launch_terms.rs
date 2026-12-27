//! Launch-terms files (spec 1z) and the Money v0 launch-terms profile (plan 1zzh V18).

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::custody::{
    Custody, DepositDay, LimitWire, Limits, MAINNET_RAILS, MarketLimits, MarketWire, Rail,
    RailWire, present,
};
use crate::error::JournalError;
use crate::kinds::{Asset, asset_id};

/// Money v0's launch cap for `BTC` in satoshis (plan 1zzh V15.1).
pub const MONEY_V0_BTC_LIMIT: u128 = 50_000;

/// Money v0's launch cap for `USDT` in micro-USDT (plan 1zzh V15.1).
pub const MONEY_V0_USDT_LIMIT: u128 = 20_000_000;

/// Why a Money v0 launch or its terms are refused; each failing condition names its reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoneyV0Refusal {
    /// The rails are not exactly the three mainnet rails.
    Rails,
    /// A limit is above its Money v0 cap.
    Caps,
    /// A limit is missing.
    MissingCaps,
    /// A later limits change raises a limit above the limits in force.
    Raise,
    /// The terms do not declare the manual signer.
    Signer,
    /// The terms or journal do not keep one account.
    Accounts,
    /// A mainnet launch does not carry the Money v0 profile.
    Outside,
    /// The terms list faucet assets.
    Faucet,
    /// A withdrawal cap is below its rail's minimum, so no withdrawal could pass it.
    Floor,
}

impl MoneyV0Refusal {
    /// The refusal's fixed reason, which every error names.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Rails => "a Money v0 launch's rails are not the three mainnet rails",
            Self::Caps => "a Money v0 launch's cap is above its limit",
            Self::MissingCaps => "a Money v0 launch's cap is missing",
            Self::Raise => "a Money v0 limits change raises a limit above the limits in force",
            Self::Signer => "a Money v0 launch's signer is not manual",
            Self::Accounts => "a Money v0 launch enrols one account only",
            Self::Outside => {
                "launches test journals only: a mainnet launch needs the Money v0 profile"
            }
            Self::Faucet => "a Money v0 launch carries no faucet",
            Self::Floor => "a Money v0 withdrawal cap is below its rail's minimum",
        }
    }
}

fn money_v0_caps(limits: &Limits, asset: Asset) -> [(&'static str, Option<u128>); 4] {
    let days = limits.deposit_days();
    let entry = limits.get(asset);
    let deposit_day = match (days, asset) {
        (Some(days), Asset::Btc) => days[0],
        (Some(days), Asset::Usdt) => days[3],
        _ => None,
    };
    [
        ("deposit_day", deposit_day),
        ("day", entry.day),
        ("exchange_day", entry.exchange_day),
        ("net", entry.net),
    ]
}

/// Checks the four limits of `BTC` and `USDT` against Money v0's caps (plan 1zzh V15.1).
///
/// # Errors
///
/// Fails naming the asset and limit when one is missing or one unit above its cap.
pub fn check_money_v0_limits(limits: &Limits) -> Result<(), JournalError> {
    for (asset, cap) in [
        (Asset::Btc, MONEY_V0_BTC_LIMIT),
        (Asset::Usdt, MONEY_V0_USDT_LIMIT),
    ] {
        for (name, value) in money_v0_caps(limits, asset) {
            match value {
                Some(value) if value <= cap => {}
                Some(value) => {
                    return Err(JournalError::new(
                        MoneyV0Refusal::Caps.reason(),
                        format!("{} {name} {value} is above {cap}", asset_id(asset)),
                    ));
                }
                None => {
                    return Err(JournalError::new(
                        MoneyV0Refusal::MissingCaps.reason(),
                        format!("{} {name} is missing", asset_id(asset)),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Checks a Money v0 `limits_changed` raises no cap above the limits in force (plan 1zzh V15.1).
///
/// # Errors
///
/// Fails naming the asset and limit when one is missing or above the limits in force.
pub fn check_money_v0_lowering(current: &Limits, next: &Limits) -> Result<(), JournalError> {
    for asset in [Asset::Btc, Asset::Usdt] {
        for ((name, old), (_, new)) in money_v0_caps(current, asset)
            .into_iter()
            .zip(money_v0_caps(next, asset))
        {
            match (old, new) {
                (Some(old), Some(new)) if new <= old => {}
                (Some(old), Some(new)) => {
                    return Err(JournalError::new(
                        MoneyV0Refusal::Raise.reason(),
                        format!(
                            "{} {name} {new} is above the limits in force {old}",
                            asset_id(asset)
                        ),
                    ));
                }
                _ => {
                    return Err(JournalError::new(
                        MoneyV0Refusal::MissingCaps.reason(),
                        format!("{} {name} is missing", asset_id(asset)),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Checks that `day` and `exchange_day` of `BTC` and `USDT` are each at least the asset's rail
/// minimum, so one withdrawal can always pass them (plan 1zzh V15.1).
///
/// # Errors
///
/// Fails naming the asset, limit and value when one is below its rail's minimum.
pub fn check_money_v0_floor(rails: &[Rail], limits: &Limits) -> Result<(), JournalError> {
    for asset in [Asset::Btc, Asset::Usdt] {
        let floor = rails
            .iter()
            .filter(|r| r.asset() == asset_id(asset))
            .map(|r| r.minimum)
            .max()
            .unwrap_or(0);
        let entry = limits.get(asset);
        for (name, value) in [("day", entry.day), ("exchange_day", entry.exchange_day)] {
            if let Some(value) = value
                && value < floor
            {
                return Err(JournalError::new(
                    MoneyV0Refusal::Floor.reason(),
                    format!("{} {name} {value} is below {floor}", asset_id(asset)),
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn check_money_v0_terms(terms: &Custody) -> Result<(), JournalError> {
    let ids: Vec<&str> = terms.rails().iter().map(|r| r.id.as_str()).collect();
    if ids.as_slice() != MAINNET_RAILS.as_slice() {
        return Err(JournalError::new(
            MoneyV0Refusal::Rails.reason(),
            ids.join(","),
        ));
    }
    if terms.faucet_assets().is_some() {
        return Err(JournalError::new(
            MoneyV0Refusal::Faucet.reason(),
            "faucet_assets",
        ));
    }
    check_money_v0_limits(terms.limits())?;
    check_money_v0_floor(terms.rails(), terms.limits())
}

impl Custody {
    /// Whether these terms fit the Money v0 profile (plan 1zzh V18.1): the three mainnet rails
    /// and the four capped limits of `BTC` and `USDT`, whether inferred from a launch record or
    /// declared in launch terms.
    #[must_use]
    pub fn is_money_v0(&self) -> bool {
        self.money_v0_profile() && check_money_v0_terms(self).is_ok()
    }

    /// Checks these terms against the Money v0 launch profile.
    ///
    /// # Errors
    ///
    /// Fails with [`MoneyV0Refusal`]'s reason for the first condition that does not hold,
    /// including a profile that was not declared in launch terms.
    pub fn check_money_v0(&self) -> Result<(), JournalError> {
        if !self.money_v0_declaration() {
            return Err(JournalError::new(
                MoneyV0Refusal::Outside.reason(),
                "the Money v0 profile is not declared",
            ));
        }
        check_money_v0_terms(self)
    }

    /// These terms as Money v0's, declaring `signer` manual and `accounts` one, refusing any
    /// that break the profile.
    ///
    /// # Errors
    ///
    /// As [`Custody::check_money_v0`], and for a signer other than `manual` or accounts other
    /// than one.
    pub fn with_money_v0(self, signer: &str, accounts: u64) -> Result<Self, JournalError> {
        if signer != "manual" {
            return Err(JournalError::new(MoneyV0Refusal::Signer.reason(), "signer"));
        }
        if accounts != 1 {
            return Err(JournalError::new(
                MoneyV0Refusal::Accounts.reason(),
                "accounts",
            ));
        }
        check_money_v0_terms(&self)?;
        Ok(self.declared_money_v0())
    }

    /// The terms a launch-terms file states (spec 1z section 2, plan 1zzh V18): `operators` and
    /// `rails` as a launch carries them, `limits` and `markets` both or neither, certification's
    /// when neither is given, `faucet_assets` if the faucet pays only some assets
    /// ([`Custody::with_faucet_assets`]), and `money_v0` on a Money v0 launch. Every field of a
    /// rail and a limit must be present, `null` where the launch writes `null`; unknown and
    /// repeated fields, a `null` in place of `limits` or `markets`, and anything after the JSON
    /// value are refused. Arrays are taken in their canonical order or refused, never sorted,
    /// and the terms are checked as a launch's are ([`Custody::new`], [`Custody::with_limits`]).
    /// A mainnet rail is accepted only under `money_v0`, whose `signer` is `manual` and whose
    /// `accounts` is 1; no field carries key material, and a rejected value under `money_v0` is
    /// named by its field, never printed.
    ///
    /// # Errors
    ///
    /// Fails, naming the cause, on a file outside that grammar, on a mainnet launch outside the
    /// Money v0 profile, or on terms a launch cannot carry.
    pub fn from_launch_terms(bytes: &[u8]) -> Result<Self, JournalError> {
        let file: TermsFile = serde_json::from_slice(bytes)
            .map_err(|e| JournalError::new("launch terms outside their grammar", e))?;
        let (limits, markets) = match (file.limits, file.markets) {
            (Some(limits), Some(markets)) => (limits.into_wire(), markets.into_wire()),
            (None, None) => (
                Limits::certification().to_wire(),
                MarketLimits::certification().to_wire(),
            ),
            (Some(_), None) | (None, Some(_)) => {
                return Err(JournalError::new(
                    "launch terms give limits and markets both or neither",
                    "limits, markets",
                ));
            }
        };
        let rails = file
            .rails
            .into_iter()
            .map(|r| RailWire {
                minimum: r.minimum,
                rail: r.rail,
                token: r.token,
            })
            .collect();
        let terms = Self::from_wire(
            rails,
            &file.operators,
            &limits,
            &markets,
            file.faucet_assets.as_deref(),
        )?;
        if let Some(profile) = file.money_v0 {
            let terms = terms.with_money_v0(
                profile.signer.as_str().unwrap_or_default(),
                profile.accounts.as_u64().unwrap_or_default(),
            )?;
            terms.check_deposit_day_form()?;
            return Ok(terms);
        }
        if terms
            .rails()
            .iter()
            .any(|r| MAINNET_RAILS.contains(&r.id.as_str()))
        {
            return Err(JournalError::new(
                MoneyV0Refusal::Outside.reason(),
                "a mainnet rail",
            ));
        }
        terms.check_deposit_day_form()?;
        Ok(terms)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TermsFile {
    operators: Vec<String>,
    rails: Vec<RailFile>,
    #[serde(default, deserialize_with = "present")]
    limits: Option<LimitsFile>,
    #[serde(default, deserialize_with = "present")]
    markets: Option<MarketsFile>,
    #[serde(default, deserialize_with = "present")]
    faucet_assets: Option<Vec<String>>,
    #[serde(default, deserialize_with = "money_profile")]
    money_v0: Option<MoneyV0File>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MoneyV0File {
    accounts: serde_json::Value,
    signer: serde_json::Value,
}

fn money_profile<'de, D>(deserializer: D) -> Result<Option<MoneyV0File>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserializer.deserialize_any(ProfileVisitor).map(Some)
}

struct ProfileVisitor;

impl<'de> serde::de::Visitor<'de> for ProfileVisitor {
    type Value = MoneyV0File;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the Money v0 profile object")
    }

    fn visit_map<A>(self, map: A) -> Result<MoneyV0File, A::Error>
    where
        A: serde::de::MapAccess<'de>,
    {
        MoneyV0File::deserialize(serde::de::value::MapAccessDeserializer::new(map))
    }

    fn visit_str<E>(self, v: &str) -> Result<MoneyV0File, E>
    where
        E: serde::de::Error,
    {
        let _ = v;
        Err(E::invalid_type(
            serde::de::Unexpected::Other("a string"),
            &self,
        ))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RailFile {
    minimum: String,
    rail: String,
    #[serde(deserialize_with = "nullable")]
    token: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitFile {
    ceiling: String,
    #[serde(deserialize_with = "nullable")]
    day: Option<String>,
    #[serde(default, deserialize_with = "present")]
    deposit_day: Option<DepositDay>,
    #[serde(deserialize_with = "nullable")]
    exchange_day: Option<String>,
    #[serde(deserialize_with = "nullable")]
    net: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsFile {
    #[serde(rename = "BTC")]
    btc: LimitFile,
    #[serde(rename = "ETH")]
    eth: LimitFile,
    #[serde(rename = "TRX")]
    trx: LimitFile,
    #[serde(rename = "USDT")]
    usdt: LimitFile,
}

impl LimitsFile {
    fn into_wire(self) -> BTreeMap<String, LimitWire> {
        [
            ("BTC", self.btc),
            ("ETH", self.eth),
            ("TRX", self.trx),
            ("USDT", self.usdt),
        ]
        .into_iter()
        .map(|(id, l)| {
            (
                id.to_owned(),
                LimitWire {
                    ceiling: l.ceiling,
                    day: l.day,
                    deposit_day: l.deposit_day,
                    exchange_day: l.exchange_day,
                    net: l.net,
                },
            )
        })
        .collect()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MarketsFile {
    #[serde(rename = "BTC-USDT")]
    book: MarketWire,
}

impl MarketsFile {
    fn into_wire(self) -> BTreeMap<String, MarketWire> {
        BTreeMap::from([(crate::kinds::BOOK.to_owned(), self.book)])
    }
}

fn nullable<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)
}
