use fbx_core::engine::{EngineConfig, LOT_WEI};
use fbx_core::{Lots, Price};
use serde_json::{Value, json};

use crate::{Body, JournalError, RULE_VERSION_2};

/// The immutable journal name of ETH/USDT.
pub const ETH_BOOK: &str = "ETH-USDT";

/// A spot-auction record scoped to ETH/USDT in format 3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EthSpotRecord {
    body: Box<Body>,
    last_seq: Option<u64>,
}

impl EthSpotRecord {
    /// Names ETH/USDT on an auction record or listing. An outcome carries the inclusive
    /// end of its transaction in `last_seq`.
    ///
    /// # Errors
    ///
    /// Fails for kinds that do not belong to an ETH auction, or when only one of an outcome
    /// and its transaction end is supplied.
    pub fn new(body: Body, last_seq: Option<u64>) -> Result<Self, JournalError> {
        if !matches!(
            body,
            Body::BookListed
                | Body::Seal { .. }
                | Body::OrderAccepted { .. }
                | Body::OrderRejected { .. }
                | Body::OrderCancelled { .. }
                | Body::OrderModified { .. }
                | Body::OrderReplaced { .. }
                | Body::CancelAll { .. }
                | Body::OrderExpired { .. }
                | Body::FeeReleased { .. }
                | Body::RequestQueued { .. }
                | Body::RequestRefused { .. }
                | Body::Outcome { .. }
                | Body::Fill { .. }
                | Body::Rotation { .. }
        ) {
            return Err(JournalError::new(
                "a kind outside the ETH book",
                body.kind(),
            ));
        }
        if last_seq.is_some() != matches!(body, Body::Outcome { .. }) {
            return Err(JournalError::new(
                "only an ETH outcome carries its transaction end",
                body.kind(),
            ));
        }
        Ok(Self {
            body: Box::new(body),
            last_seq,
        })
    }

    /// The auction payload, with the book supplied by this wrapper.
    #[must_use]
    pub fn body(&self) -> &Body {
        &self.body
    }

    /// The inclusive transaction end for an ETH outcome.
    #[must_use]
    pub const fn last_seq(&self) -> Option<u64> {
        self.last_seq
    }

    pub(crate) fn listing() -> Value {
        let config = EngineConfig::eth_spot();
        json!({
            "base": "ETH",
            "book": ETH_BOOK,
            "collar_bps": config.collar.basis_points(),
            "lot": LOT_WEI.to_string(),
            "max_lots": config.max_lots.get(),
            "max_open_per_account": config.max_open_per_account,
            "max_price": config.max_price.ticks(),
            "max_value": config.max_value.to_string(),
            "min_price": config.min_price.ticks(),
            "quote": "USDT",
            "rule_version": RULE_VERSION_2,
            "taker_fee": config.taker_fee.to_string(),
            "tick": 10_000,
        })
    }

    pub(crate) fn check(&self, has_account: bool, seq: u64) -> Result<(), JournalError> {
        let body = self.body();
        let needs_account = !matches!(
            body,
            Body::BookListed | Body::Seal { .. } | Body::Outcome { .. }
        );
        if has_account != needs_account {
            return Err(JournalError::new(
                "wrong account scope for an ETH book record",
                body.kind(),
            ));
        }
        if self.last_seq.is_some_and(|last| last < seq) {
            return Err(JournalError::new(
                "an ETH outcome ends before it starts",
                seq,
            ));
        }
        let config = EngineConfig::eth_spot();
        if let Body::Seal { rule_version, .. } = body
            && *rule_version != RULE_VERSION_2
        {
            return Err(JournalError::new(
                "wrong ETH market rule version",
                rule_version,
            ));
        }
        if let Body::OrderAccepted { price, lots, .. } | Body::OrderReplaced { price, lots, .. } =
            body
        {
            check_order(&config, *price, *lots)?;
        }
        if let Body::OrderModified { lots, .. } = body
            && !allowed_lots(&config, *lots)
        {
            return Err(JournalError::new(
                "ETH order size outside the listing",
                lots.get(),
            ));
        }
        if let Body::Fill {
            price, lots, fee, ..
        } = body
        {
            check_order(&config, *price, *lots)?;
            if u128::from(*fee) > config.taker_fee {
                return Err(JournalError::new("ETH fill fee above the listing", fee));
            }
        }
        Ok(())
    }
}

fn allowed_lots(config: &EngineConfig, lots: Lots) -> bool {
    lots.get() != 0 && lots <= config.max_lots
}

fn check_order(config: &EngineConfig, price: Price, lots: Lots) -> Result<(), JournalError> {
    let value = u128::from(price.ticks()).checked_mul(u128::from(lots.get()));
    if !allowed_lots(config, lots)
        || !(config.min_price..=config.max_price).contains(&price)
        || value.is_none_or(|value| value > config.max_value)
    {
        return Err(JournalError::new(
            "ETH order outside the listing",
            format!("{} ticks and {} lots", price.ticks(), lots.get()),
        ));
    }
    Ok(())
}
