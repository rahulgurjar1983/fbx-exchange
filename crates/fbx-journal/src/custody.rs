use std::fmt;

use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

use crate::error::JournalError;
use crate::hash::parse_hex32;
use crate::record::hex;

/// The rail ids record format 2 allows (section 2): the certification testnets and their CI
/// stand-ins, sorted.
pub const FORMAT_2_RAILS: [&str; 10] = [
    "BTC/bitcoin-regtest",
    "BTC/bitcoin-testnet4",
    "ETH/ethereum-anvil",
    "ETH/ethereum-sepolia",
    "TRX/tron-nile",
    "TRX/tron-tre",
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

/// The custody terms a format-2 generation's first record carries: its rails and its two
/// operator keys (record format 2, section 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Custody {
    rails: Vec<Rail>,
    operators: [OperatorKey; 2],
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
        Ok(Self { rails, operators })
    }

    /// The rails, by id rising.
    #[must_use]
    pub fn rails(&self) -> &[Rail] {
        &self.rails
    }

    /// The two operator keys, rising.
    #[must_use]
    pub const fn operators(&self) -> &[OperatorKey; 2] {
        &self.operators
    }

    pub(crate) fn to_wire(&self) -> (Vec<RailWire>, Vec<String>) {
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
        )
    }

    pub(crate) fn from_wire(
        rails: Vec<RailWire>,
        operators: &[String],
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
        Self::new(rails, [a.parse()?, b.parse()?])
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RailWire {
    minimum: String,
    rail: String,
    token: Option<String>,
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
