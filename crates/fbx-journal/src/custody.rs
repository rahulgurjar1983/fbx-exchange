use std::collections::BTreeMap;
use std::fmt;

use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

use crate::error::JournalError;
use crate::hash::parse_hex32;
use crate::kinds::{Asset, asset_id};
use crate::record::hex;

/// Mainnet rails allowed by the pilot.
pub const MAINNET_RAILS: [&str; 3] = ["BTC/bitcoin", "ETH/ethereum", "USDT/ethereum"];

/// The rail sets a rehearsal journal launches with: testnet4 and Sepolia, or the CI set of
/// regtest and anvil (plan 1zr section 3).
pub const REHEARSAL_RAILS: [[&str; 3]; 2] = [
    [
        "BTC/bitcoin-testnet4",
        "ETH/ethereum-sepolia",
        "USDT/ethereum-sepolia",
    ],
    [
        "BTC/bitcoin-regtest",
        "ETH/ethereum-anvil",
        "USDT/ethereum-anvil",
    ],
];

/// The pinned Ethereum mainnet Tether contract.
pub const TETHER_CONTRACT: &str = "0xdac17f958d2ee523a2206206994597c13d831ec7";

/// The rail ids record format 2 allows, sorted.
pub const FORMAT_2_RAILS: [&str; 13] = [
    "BTC/bitcoin",
    "BTC/bitcoin-regtest",
    "BTC/bitcoin-testnet4",
    "ETH/ethereum",
    "ETH/ethereum-anvil",
    "ETH/ethereum-sepolia",
    "TRX/tron-nile",
    "TRX/tron-tre",
    "USDT/ethereum",
    "USDT/ethereum-anvil",
    "USDT/ethereum-sepolia",
    "USDT/tron-nile",
    "USDT/tron-tre",
];

/// An operator's Ed25519 public key (RFC 8032: 32 bytes), as `launch` and `format_upgrade`
/// carry it (record format 2, section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OperatorKey([u8; 32]);

impl OperatorKey {
    /// The key from its 32 bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The key's 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl OperatorKey {
    /// Whether the key is an Ed25519 point written in its canonical encoding, as RFC 8032's
    /// decoding requires: a key that is not can never sign.
    #[must_use]
    pub fn is_point(&self) -> bool {
        VerifyingKey::from_bytes(&self.0)
            .is_ok_and(|key| key.to_edwards().compress().to_bytes() == self.0)
    }
}

impl fmt::Display for OperatorKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex(&self.0))
    }
}

impl std::str::FromStr for OperatorKey {
    type Err = JournalError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_hex32(s).map(Self)
    }
}

/// One rail of the journal (record format 2, section 2): its id, the smallest deposit or
/// withdrawal it takes in the asset's smallest unit, and its token contract, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rail {
    /// The rail id, `<asset>/<network>`.
    pub id: String,
    /// The rail's minimum.
    pub minimum: u128,
    /// The token contract: an address for a `USDT/*` rail, `None` for a network's own coin.
    pub token: Option<String>,
}

impl Rail {
    /// The rail's asset id.
    #[must_use]
    pub fn asset(&self) -> &str {
        self.id.split_once('/').map_or("", |(a, _)| a)
    }

    /// The rail's network id.
    #[must_use]
    pub fn network(&self) -> &str {
        self.id.split_once('/').map_or("", |(_, n)| n)
    }
}

/// An asset's hard maximum: section 1's sanity ceiling, about ten times the coin's supply. No
/// `limits` map may set a ceiling above it (record format 2, sections 1 and 2).
#[must_use]
pub const fn hard_maximum(asset: Asset) -> u128 {
    match asset {
        Asset::Btc => 2_100_000_000_000_000,
        Asset::Eth => 1_000_000_000_000_000_000_000_000_000,
        Asset::Trx | Asset::Usdt => 1_000_000_000_000_000_000,
    }
}

const ASSETS: [Asset; 4] = [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt];

/// The assets a faucet claim may pay (record format 1, section 6), by id rising.
const FAUCET_ASSETS: [Asset; 2] = [Asset::Btc, Asset::Usdt];

fn faucet_asset(id: &str) -> Result<Asset, JournalError> {
    FAUCET_ASSETS
        .into_iter()
        .find(|a| asset_id(*a) == id)
        .ok_or_else(|| JournalError::new("a faucet asset other than BTC or USDT", id))
}

/// One asset's business limits (record format 2, section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetLimits {
    /// The most one arriving transfer, request or adjustment may be, in base units.
    pub ceiling: u128,
    /// The most one account may withdraw per UTC day: `None` for a gas asset.
    pub day: Option<u128>,
    /// The most every account together may withdraw per UTC day: `None` for no limit, and for a
    /// gas asset.
    pub exchange_day: Option<u128>,
    /// The cap on the asset's net deposits (section 3, "Net deposits"): `None` for no cap, and
    /// for a gas asset.
    pub net: Option<u128>,
}

/// The one book's market limits under rule version 2 (record format 2, section 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarketLimits {
    /// The largest order size, in lots: 1 to 10,000,000.
    pub max_lots: u64,
    /// The most open orders an account may hold in the book: 1 to 200.
    pub max_open: u32,
    /// The highest limit price, in ticks: `min_price` to 10,000,000,000.
    pub max_price: u64,
    /// The largest order value, price times size, in micro-USDT: 1 to 10^14.
    pub max_value: u128,
    /// The lowest limit price, in ticks: 1 to `max_price`.
    pub min_price: u64,
}

impl MarketLimits {
    /// Certification's and the pilot's values (decision 4): 1 BTC, 200 open orders, 0.01 to
    /// 100,000,000 USDT and 1,000,000 USDT.
    #[must_use]
    pub const fn certification() -> Self {
        Self {
            max_lots: 10_000,
            max_open: 200,
            max_price: 10_000_000_000,
            max_value: 1_000_000_000_000,
            min_price: 1,
        }
    }

    /// Checks the limits against section 9's hard maxima.
    ///
    /// # Errors
    ///
    /// Fails if a limit is 0 or above its hard maximum, or `min_price` is above `max_price`.
    pub fn check(&self) -> Result<(), JournalError> {
        let fits = (1..=10_000_000).contains(&self.max_lots)
            && (1..=200).contains(&self.max_open)
            && (1..=self.max_price).contains(&self.min_price)
            && self.max_price <= 10_000_000_000
            && (1..=100_000_000_000_000).contains(&self.max_value);
        if fits {
            Ok(())
        } else {
            Err(JournalError::new(
                "market limits outside section 9's bounds",
                format!("{self:?}"),
            ))
        }
    }

    pub(crate) fn to_wire(self) -> BTreeMap<String, MarketWire> {
        BTreeMap::from([(
            crate::kinds::BOOK.to_owned(),
            MarketWire {
                max_lots: self.max_lots,
                max_open: self.max_open,
                max_price: self.max_price,
                max_value: self.max_value.to_string(),
                min_price: self.min_price,
            },
        )])
    }

    pub(crate) fn from_wire(wire: &BTreeMap<String, MarketWire>) -> Result<Self, JournalError> {
        let (Some(entry), 1) = (wire.get(crate::kinds::BOOK), wire.len()) else {
            return Err(JournalError::new(
                "a markets map other than one entry, BTC-USDT",
                wire.len(),
            ));
        };
        let limits = Self {
            max_lots: entry.max_lots,
            max_open: entry.max_open,
            max_price: entry.max_price,
            max_value: parse_decimal(&entry.max_value)?,
            min_price: entry.min_price,
        };
        limits.check()?;
        Ok(limits)
    }
}

/// The business limits in force (record format 2, sections 2 and 9): one entry per asset, and
/// the market limits a `limits_changed` carries for the next batch to open.
///
/// `deposit_day` is plan 1zs's fifth limit key (plan 1zs section 3.2): the most one account may
/// have credited in an asset per UTC day. It exists only in a pilot-rules journal's `limits`,
/// between `day` and `exchange_day`. It is held here rather than in [`AssetLimits`] so that
/// struct keeps its four-key form until plan 1zs's slice 1: `None` writes the four-key form every
/// journal carries today, and `Some` writes the five-key pilot-rules form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    assets: [AssetLimits; 4],
    deposit_day: Option<[Option<u128>; 4]>,
    markets: MarketLimits,
}

impl Limits {
    /// Certification's limits: each ceiling at its hard maximum, spec 3's daily withdrawal
    /// limits of 0.05 BTC and 5,000 USDT per account, no exchange-wide day or net cap, and
    /// certification's market limits.
    #[must_use]
    pub const fn certification() -> Self {
        Self {
            markets: MarketLimits::certification(),
            deposit_day: None,
            assets: [
                AssetLimits {
                    ceiling: hard_maximum(Asset::Btc),
                    day: Some(5_000_000),
                    exchange_day: None,
                    net: None,
                },
                AssetLimits {
                    ceiling: hard_maximum(Asset::Eth),
                    day: None,
                    exchange_day: None,
                    net: None,
                },
                AssetLimits {
                    ceiling: hard_maximum(Asset::Trx),
                    day: None,
                    exchange_day: None,
                    net: None,
                },
                AssetLimits {
                    ceiling: hard_maximum(Asset::Usdt),
                    day: Some(5_000_000_000),
                    exchange_day: None,
                    net: None,
                },
            ],
        }
    }

    const fn index(asset: Asset) -> usize {
        match asset {
            Asset::Btc => 0,
            Asset::Eth => 1,
            Asset::Trx => 2,
            Asset::Usdt => 3,
        }
    }

    /// The limits of `asset`.
    #[must_use]
    pub const fn get(&self, asset: Asset) -> AssetLimits {
        self.assets[Self::index(asset)]
    }

    /// The `deposit_day` of each asset, in asset order, when this is a five-key pilot-rules
    /// limits map (plan 1zs section 3.2): a number for BTC and USDT, a null for a gas asset;
    /// `None` when the map carries the four-key form every journal has today.
    #[must_use]
    pub const fn deposit_days(&self) -> Option<[Option<u128>; 4]> {
        self.deposit_day
    }

    /// Whether this limits map carries plan 1zs's five-key form (a `deposit_day` on every
    /// asset). The writer refuses that form until plan 1zs's slice 1 books it.
    #[must_use]
    pub const fn has_deposit_day(&self) -> bool {
        self.deposit_day.is_some()
    }

    /// The market limits.
    #[must_use]
    pub const fn markets(&self) -> MarketLimits {
        self.markets
    }

    /// These limits with `markets` in place of theirs; [`Limits::check`] checks them.
    #[must_use]
    pub const fn with_markets(mut self, markets: MarketLimits) -> Self {
        self.markets = markets;
        self
    }

    /// These limits with `asset`'s replaced; [`Custody::with_limits`] checks them.
    #[must_use]
    pub const fn with(mut self, asset: Asset, limits: AssetLimits) -> Self {
        self.assets[Self::index(asset)] = limits;
        self
    }

    /// These limits with plan 1zs's `deposit_day` keys in the five-key form (plan 1zs section
    /// 3.2): `Some` for BTC and USDT, `Some(None)` (a null) for a gas asset.
    #[must_use]
    pub const fn with_deposit_day(mut self, days: [Option<u128>; 4]) -> Self {
        self.deposit_day = Some(days);
        self
    }

    /// Checks the limits against section 2 and the journal's `rails`.
    ///
    /// # Errors
    ///
    /// Fails if a ceiling is 0, below the minimum of one of its asset's rails or above its hard
    /// maximum, if `BTC` or `USDT` has no day or one above its ceiling, or an exchange day or a
    /// net cap above its hard maximum, if `ETH` or `TRX` has a day, an exchange day or a net
    /// cap, or if the market limits break section 9 ([`MarketLimits::check`]).
    pub fn check(&self, rails: &[Rail]) -> Result<(), JournalError> {
        self.markets.check()?;
        for asset in ASSETS {
            let AssetLimits {
                ceiling,
                day,
                exchange_day,
                net,
            } = self.get(asset);
            let id = asset_id(asset);
            let minimum = rails
                .iter()
                .filter(|r| r.asset() == id)
                .map(|r| r.minimum)
                .max()
                .unwrap_or(0);
            if ceiling == 0 || ceiling < minimum || ceiling > hard_maximum(asset) {
                return Err(JournalError::new(
                    "a ceiling outside 1, its rails' minimums and its hard maximum",
                    id,
                ));
            }
            let fits = match (asset, day) {
                (Asset::Btc | Asset::Usdt, Some(d)) => d <= ceiling,
                (Asset::Eth | Asset::Trx, None) => true,
                _ => false,
            };
            if !fits {
                return Err(JournalError::new(
                    "a day that is not at most the ceiling for BTC and USDT and null for gas",
                    id,
                ));
            }
            let capped = |cap: Option<u128>| match asset {
                Asset::Btc | Asset::Usdt => cap.is_none_or(|c| c <= hard_maximum(asset)),
                Asset::Eth | Asset::Trx => cap.is_none(),
            };
            if !capped(exchange_day) || !capped(net) {
                return Err(JournalError::new(
                    "an exchange day or net cap above the hard maximum, or one for a gas asset",
                    id,
                ));
            }
            if let Some(days) = self.deposit_day {
                let day = days[Self::index(asset)];
                let fits = match asset {
                    Asset::Btc | Asset::Usdt => day.is_some_and(|d| d <= ceiling),
                    Asset::Eth | Asset::Trx => day.is_none(),
                };
                if !fits {
                    return Err(JournalError::new(
                        "a deposit day that is null for a gas asset, or for BTC and USDT absent, or above the ceiling (plan 1zs section 3.2)",
                        id,
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn to_wire(self) -> BTreeMap<String, LimitWire> {
        ASSETS
            .iter()
            .map(|a| {
                let l = self.get(*a);
                (
                    asset_id(*a).to_owned(),
                    LimitWire {
                        ceiling: l.ceiling.to_string(),
                        day: l.day.map(|d| d.to_string()),
                        deposit_day: self
                            .deposit_day
                            .map(|days| DepositDay(days[Self::index(*a)].map(|n| n.to_string()))),
                        exchange_day: l.exchange_day.map(|d| d.to_string()),
                        net: l.net.map(|d| d.to_string()),
                    },
                )
            })
            .collect()
    }

    pub(crate) fn from_wire(wire: &BTreeMap<String, LimitWire>) -> Result<Self, JournalError> {
        if wire.len() != ASSETS.len() {
            return Err(JournalError::new(
                "a limits map other than one entry per asset",
                wire.len(),
            ));
        }
        let mut limits = Self::certification();
        let mut any_deposit_day = false;
        let mut all_deposit_day = true;
        let mut days = [None; 4];
        for asset in ASSETS {
            let entry = wire.get(asset_id(asset)).ok_or_else(|| {
                JournalError::new("a limits map without an asset", asset_id(asset))
            })?;
            match &entry.deposit_day {
                Some(day) => {
                    any_deposit_day = true;
                    days[Self::index(asset)] = day.0.as_deref().map(parse_decimal).transpose()?;
                }
                None => all_deposit_day = false,
            }
            limits = limits.with(
                asset,
                AssetLimits {
                    ceiling: parse_decimal(&entry.ceiling)?,
                    day: entry.day.as_deref().map(parse_decimal).transpose()?,
                    exchange_day: entry
                        .exchange_day
                        .as_deref()
                        .map(parse_decimal)
                        .transpose()?,
                    net: entry.net.as_deref().map(parse_decimal).transpose()?,
                },
            );
        }
        if any_deposit_day && !all_deposit_day {
            return Err(JournalError::new(
                "a limits map with deposit_day on some assets and not others (plan 1zs section 3.2)",
                "deposit_day",
            ));
        }
        if all_deposit_day {
            limits = limits.with_deposit_day(days);
        }
        Ok(limits)
    }
}

/// The custody terms a format-2 generation's first record carries (record format 2, section 2).
///
/// They hold its rails, its two operator keys, its limits and, when the terms list them, the
/// assets the faucet pays (plan 1zb section 16, slice FA).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Custody {
    rails: Vec<Rail>,
    operators: [OperatorKey; 2],
    limits: Limits,
    faucet: Option<Vec<Asset>>,
    pilot_rules: bool,
}

impl Custody {
    /// Checks the terms against section 2.
    ///
    /// # Errors
    ///
    /// Fails if a rail id is not one of [`FORMAT_2_RAILS`], the rails are not by id rising and
    /// unique, a minimum is not its asset's, a `USDT` rail has no token or another rail has one,
    /// two rails on one network share a token, or the operator keys are not two, rising and
    /// differing canonical Ed25519 points.
    pub fn new(rails: Vec<Rail>, operators: [OperatorKey; 2]) -> Result<Self, JournalError> {
        if let Some(key) = operators.iter().find(|k| !k.is_point()) {
            return Err(JournalError::new(
                "an operator key that is no canonical Ed25519 point",
                key,
            ));
        }
        if operators[0] >= operators[1] {
            return Err(JournalError::new(
                "operator keys are not two, rising and differing",
                operators[1],
            ));
        }
        if rails.windows(2).any(|w| w[0].id >= w[1].id) {
            return Err(JournalError::new(
                "rails are not by id rising and unique",
                rails.len(),
            ));
        }
        let mainnet = rails.iter().any(|r| MAINNET_RAILS.contains(&r.id.as_str()));
        if mainnet
            && rails
                .iter()
                .any(|r| !MAINNET_RAILS.contains(&r.id.as_str()))
        {
            return Err(JournalError::new(
                "mainnet and test rails cannot be mixed",
                rails.len(),
            ));
        }
        let mut tokens: Vec<(&str, &str)> = Vec::new();
        for rail in &rails {
            if !FORMAT_2_RAILS.contains(&rail.id.as_str()) {
                return Err(JournalError::new(
                    "a rail outside record format 2's list",
                    &rail.id,
                ));
            }
            let minimum = match rail.asset() {
                "BTC" => 10_000,
                "USDT" => 1_000_000,
                _ => 0,
            };
            if rail.minimum != minimum {
                return Err(JournalError::new(
                    "a rail's minimum is not its asset's",
                    &rail.id,
                ));
            }
            if rail.id == "USDT/ethereum" && rail.token.as_deref() != Some(TETHER_CONTRACT) {
                return Err(JournalError::new(
                    "USDT/ethereum requires Tether's pinned contract",
                    &rail.id,
                ));
            }
            match (rail.asset(), &rail.token) {
                ("USDT", Some(token)) if is_address(token) => {
                    if tokens.contains(&(rail.network(), token.as_str())) {
                        return Err(JournalError::new(
                            "two rails on one network share a token",
                            &rail.id,
                        ));
                    }
                    tokens.push((rail.network(), token.as_str()));
                }
                ("USDT", _) => {
                    return Err(JournalError::new(
                        "a USDT rail names no token address",
                        &rail.id,
                    ));
                }
                (_, Some(_)) => {
                    return Err(JournalError::new(
                        "a rail of a network's own coin names a token",
                        &rail.id,
                    ));
                }
                (_, None) => {}
            }
        }
        Ok(Self {
            rails,
            operators,
            limits: Limits::certification(),
            faucet: None,
            pilot_rules: false,
        })
    }

    /// These terms as a rehearsal journal's: `pilot_rules` on a rehearsal rail set, with no
    /// faucet (plan 1zr section 3).
    ///
    /// # Errors
    ///
    /// Fails unless the rails are exactly one of [`REHEARSAL_RAILS`] and the faucet pays nothing.
    pub fn with_pilot_rules(self) -> Result<Self, JournalError> {
        let ids: Vec<&str> = self.rails.iter().map(|r| r.id.as_str()).collect();
        if !REHEARSAL_RAILS.iter().any(|set| ids == set) {
            return Err(JournalError::new(
                "pilot_rules launches only the rehearsal rail sets",
                ids.join(","),
            ));
        }
        if self.faucet.is_some() {
            return Err(JournalError::new(
                "a rehearsal launch carries no faucet",
                "faucet_assets",
            ));
        }
        Ok(Self {
            pilot_rules: true,
            ..self
        })
    }

    /// Checks that a `deposit_day` key exists only in a pilot-rules journal's limits (plan 1zs
    /// section 3.2): a mainnet journal or a rehearsal journal.
    ///
    /// # Errors
    ///
    /// Fails when these terms are not pilot-rules terms and their limits carry `deposit_day`.
    pub fn check_deposit_day_form(&self) -> Result<(), JournalError> {
        if self.limits.has_deposit_day() && !self.is_pilot_rules() {
            return Err(JournalError::new(
                "a limits map with deposit_day exists only in a pilot-rules journal",
                "limits",
            ));
        }
        Ok(())
    }

    /// Whether these are a rehearsal journal's terms (plan 1zr section 3).
    #[must_use]
    pub const fn is_rehearsal(&self) -> bool {
        self.pilot_rules
    }

    /// Whether every pilot rule holds: a mainnet journal or a rehearsal journal (plan 1zr
    /// section 2).
    #[must_use]
    pub fn is_pilot_rules(&self) -> bool {
        self.pilot_rules || self.is_mainnet()
    }

    /// These terms with the faucet paying exactly `assets`, at record format 1's amounts: an
    /// empty list closes the faucet (plan 1zb section 16, slice FA). Terms without a list pay
    /// both assets.
    ///
    /// # Errors
    ///
    /// Fails if an asset is not `BTC` or `USDT`, or the list is not by id rising and unique.
    pub fn with_faucet_assets(self, assets: Vec<Asset>) -> Result<Self, JournalError> {
        if self.pilot_rules {
            return Err(JournalError::new(
                "a rehearsal launch carries no faucet",
                "faucet_assets",
            ));
        }
        if let Some(other) = assets.iter().find(|a| !FAUCET_ASSETS.contains(a)) {
            return Err(JournalError::new(
                "a faucet asset other than BTC or USDT",
                asset_id(*other),
            ));
        }
        if assets.windows(2).any(|w| asset_id(w[0]) >= asset_id(w[1])) {
            return Err(JournalError::new(
                "faucet assets are not by id rising and unique",
                assets.len(),
            ));
        }
        Ok(Self {
            faucet: Some(assets),
            ..self
        })
    }

    /// The assets the faucet pays, if the terms list them: `None` pays both of record format 1's
    /// (plan 1zb section 16, slice FA).
    #[must_use]
    pub fn faucet_assets(&self) -> Option<&[Asset]> {
        self.faucet.as_deref()
    }

    /// These terms with `limits` in place of certification's.
    ///
    /// # Errors
    ///
    /// Fails if `limits` breaks section 2 against these terms' rails ([`Limits::check`]).
    pub fn with_limits(self, limits: Limits) -> Result<Self, JournalError> {
        limits.check(&self.rails)?;
        Ok(Self { limits, ..self })
    }

    /// The limits these terms launch or upgrade with.
    #[must_use]
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The rails, by id rising.
    #[must_use]
    pub fn rails(&self) -> &[Rail] {
        &self.rails
    }

    /// Whether these are a mainnet journal's terms: their rails include a mainnet rail (spec 1m
    /// section 1, "One kind per journal").
    #[must_use]
    pub fn is_mainnet(&self) -> bool {
        self.rails
            .iter()
            .any(|rail| MAINNET_RAILS.contains(&rail.id.as_str()))
    }

    /// The two operator keys, rising.
    #[must_use]
    pub const fn operators(&self) -> &[OperatorKey; 2] {
        &self.operators
    }

    pub(crate) fn to_wire(&self) -> TermsWire {
        (
            self.rails
                .iter()
                .map(|r| RailWire {
                    minimum: r.minimum.to_string(),
                    rail: r.id.clone(),
                    token: r.token.clone(),
                })
                .collect(),
            self.operators.iter().map(ToString::to_string).collect(),
            self.limits.to_wire(),
            self.limits.markets.to_wire(),
            self.faucet
                .as_ref()
                .map(|f| f.iter().map(|a| asset_id(*a).to_owned()).collect()),
        )
    }

    pub(crate) fn from_wire(
        rails: Vec<RailWire>,
        operators: &[String],
        limits: &BTreeMap<String, LimitWire>,
        markets: &BTreeMap<String, MarketWire>,
        faucet: Option<&[String]>,
    ) -> Result<Self, JournalError> {
        let [a, b] = operators else {
            return Err(JournalError::new(
                "operator keys are not two, rising and differing",
                operators.len(),
            ));
        };
        let rails = rails
            .into_iter()
            .map(|r| {
                Ok(Rail {
                    minimum: parse_decimal(&r.minimum)?,
                    id: r.rail,
                    token: r.token,
                })
            })
            .collect::<Result<Vec<_>, JournalError>>()?;
        let terms = Self::new(rails, [a.parse()?, b.parse()?])?.with_limits(
            Limits::from_wire(limits)?.with_markets(MarketLimits::from_wire(markets)?),
        )?;
        match faucet {
            None => Ok(terms),
            Some(ids) => terms.with_faucet_assets(
                ids.iter()
                    .map(|id| faucet_asset(id))
                    .collect::<Result<_, _>>()?,
            ),
        }
    }

    /// The terms a launch-terms file states (spec 1z section 2): `operators` and `rails` as a
    /// launch carries them, `limits` and `markets` both or neither, certification's when
    /// neither is given, and `faucet_assets` if the faucet pays only some assets
    /// ([`Custody::with_faucet_assets`]). Every field of a rail and a limit must be present, `null` where the
    /// launch writes `null`; unknown and repeated fields, a `null` in place of `limits` or
    /// `markets`, and anything after the JSON value are refused. Arrays are taken in their
    /// canonical order or refused, never sorted, and the terms are checked as a launch's are
    /// ([`Custody::new`], [`Custody::with_limits`]).
    ///
    /// # Errors
    ///
    /// Fails, naming the cause, on a file outside that grammar or terms a launch cannot carry.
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
        terms.check_deposit_day_form()?;
        Ok(terms)
    }

    /// The `limits` and `markets` fields these terms launch with, in the launch record's wire
    /// form (record format 2, section 2).
    ///
    /// # Errors
    ///
    /// Fails if the wire form cannot be written as JSON.
    pub fn limits_wire(&self) -> Result<(serde_json::Value, serde_json::Value), JournalError> {
        let json = |e: serde_json::Error| JournalError::new("limits as JSON", e);
        Ok((
            serde_json::to_value(self.limits.to_wire()).map_err(json)?,
            serde_json::to_value(self.limits.markets.to_wire()).map_err(json)?,
        ))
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

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

fn nullable<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct DepositDay(Option<String>);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LimitWire {
    ceiling: String,
    day: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    deposit_day: Option<DepositDay>,
    exchange_day: Option<String>,
    net: Option<String>,
}

pub(crate) type TermsWire = (
    Vec<RailWire>,
    Vec<String>,
    BTreeMap<String, LimitWire>,
    BTreeMap<String, MarketWire>,
    Option<Vec<String>>,
);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MarketWire {
    max_lots: u64,
    max_open: u32,
    max_price: u64,
    max_value: String,
    min_price: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RailWire {
    minimum: String,
    rail: String,
    token: Option<String>,
}

/// Whether an address has the canonical grammar of a mainnet rail.
///
/// The mainnet form of [`canonical_address_with_tokens`]: on the three [`MAINNET_RAILS`] the
/// journal's token set is Tether's contract alone, which this refuses; every other rail is
/// refused, so no caller can skip a rehearsal journal's tokens (plan 1zs slice 15 part 2b, L1).
#[must_use]
pub fn canonical_address(rail: &str, address: &str) -> bool {
    MAINNET_RAILS.contains(&rail) && canonical_address_with_tokens(rail, address, &[])
}

/// Whether an address has the canonical grammar of its rail's network, the journal's token
/// contracts `tokens` refused.
///
/// Plan 1zs slice 15 part 2b, rules 2, 3 and 5: on a Bitcoin-family network a lower-case
/// P2WPKH or P2TR address of that network, on an Ethereum-family network 0x and 40 lower-case
/// hex digits other than the zero address, Tether's contract and `tokens`; on any other network
/// nothing.
#[must_use]
pub fn canonical_address_with_tokens(rail: &str, address: &str, tokens: &[&str]) -> bool {
    let network = rail.split_once('/').map_or("", |(_, network)| network);
    match crate::address::network_family(network) {
        Some(crate::address::NetworkFamily::Bitcoin(network)) => address
            .parse::<bitcoin::Address<bitcoin::address::NetworkUnchecked>>()
            .ok()
            .and_then(|parsed| parsed.require_network(network).ok())
            .is_some_and(|parsed| {
                matches!(
                    parsed.address_type(),
                    Some(bitcoin::AddressType::P2wpkh | bitcoin::AddressType::P2tr)
                ) && parsed.to_string() == address
            }),
        Some(crate::address::NetworkFamily::Ethereum { .. }) => {
            address.len() == 42
                && address.starts_with("0x")
                && address
                    .bytes()
                    .skip(2)
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && address != "0x0000000000000000000000000000000000000000"
                && address != TETHER_CONTRACT
                && !tokens.contains(&address)
        }
        None => false,
    }
}

pub(crate) fn is_address(s: &str) -> bool {
    (20..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn parse_decimal(s: &str) -> Result<u128, JournalError> {
    let canonical =
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'));
    if !canonical {
        return Err(JournalError::new("not a decimal string", s));
    }
    let value: u128 = s
        .parse()
        .map_err(|e| JournalError::new("not a decimal string", e))?;
    if value > crate::custody_kinds::AMOUNT_BOUND {
        return Err(JournalError::new("an amount above 2^126", s));
    }
    Ok(value)
}

/// An amount of each of record format 2's four assets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PerAsset {
    /// Satoshis.
    pub btc: u128,
    /// Wei.
    pub eth: u128,
    /// Sun.
    pub trx: u128,
    /// Micro-USDT.
    pub usdt: u128,
}

impl PerAsset {
    /// The amount of `asset`.
    #[must_use]
    pub const fn get(&self, asset: Asset) -> u128 {
        match asset {
            Asset::Btc => self.btc,
            Asset::Eth => self.eth,
            Asset::Trx => self.trx,
            Asset::Usdt => self.usdt,
        }
    }

    pub(crate) fn to_wire(self) -> BTreeMap<String, String> {
        [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt]
            .into_iter()
            .map(|a| (asset_id(a).to_owned(), self.get(a).to_string()))
            .collect()
    }

    /// Reads exactly the four assets' decimal strings of section 4's amount grammar, refusing
    /// any of `zero` not `"0"`.
    pub(crate) fn from_wire(
        wire: &BTreeMap<String, String>,
        what: &'static str,
        zero: &[Asset],
    ) -> Result<Self, JournalError> {
        let keys: Vec<&str> = wire.keys().map(String::as_str).collect();
        if keys != ["BTC", "ETH", "TRX", "USDT"] {
            return Err(JournalError::new(
                "baseline and fees hold the four assets, each once",
                what,
            ));
        }
        let amount = |asset: Asset| -> Result<u128, JournalError> {
            let text = wire.get(asset_id(asset)).map_or("", String::as_str);
            let n: u128 = text
                .parse()
                .map_err(|e| JournalError::new("not a decimal amount", e))?;
            if n.to_string() != text || n > crate::custody_kinds::AMOUNT_BOUND {
                return Err(JournalError::new(
                    "not a canonical amount up to 2^126",
                    what,
                ));
            }
            if zero.contains(&asset) && n != 0 {
                return Err(JournalError::new(
                    "baseline and fees hold no gas asset, and fees no BTC",
                    what,
                ));
            }
            Ok(n)
        };
        Ok(Self {
            btc: amount(Asset::Btc)?,
            eth: amount(Asset::Eth)?,
            trx: amount(Asset::Trx)?,
            usdt: amount(Asset::Usdt)?,
        })
    }
}

/// What record format 1 hands record format 2 at an upgrade (sections 3 and 4): B per asset, the
/// users' money and the fee account at the parent, and F, the fee account there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Opening {
    /// B(A).
    pub baseline: PerAsset,
    /// F(A).
    pub fees: PerAsset,
}
