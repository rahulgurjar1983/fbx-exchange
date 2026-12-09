use super::{
    AccountId, JournalError, Ledger, Map, PilotEvent, Value, address, addressed, amount_126,
    attempt_money, block, check_rail, check_signers, field, fields, from_1, ledger_id, ledger_of,
    parse_hex32, parse_hex128, signers, text,
};
use crate::kinds::Asset;

/// The greatest BIP 44 address index, the last non-hardened level (plan 1zr section 4).
pub const INDEX_TOP: u64 = (1 << 31) - 1;
/// The least gas a transaction uses (plan 1zr section 4, "Gas").
pub const GAS_FLOOR: u128 = 21_000;
/// The largest amount any record carries (record format 2, section 1).
const AMOUNT_TOP: u128 = 1 << 126;

const NEW_KINDS: [&str; 3] = [
    "sweep_requested",
    "top_up_requested",
    "attempt_execution_failed",
];

/// A record of plan 1zr: one of its three new kinds, or a kind it changes, in the pilot-rules
/// form. The body is held as journaled, after its grammar is checked, so it re-encodes exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZrEvent {
    kind: &'static str,
    body: Value,
}

impl ZrEvent {
    /// The record's kind.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        self.kind
    }

    /// The record's body, as journaled.
    #[must_use]
    pub const fn body(&self) -> &Value {
        &self.body
    }

    pub(super) fn applies(kind: &str, value: &Value) -> bool {
        let has = |name: &str| value.get(name).is_some();
        match kind {
            "sweep_requested" | "top_up_requested" | "attempt_execution_failed" => true,
            "deposit_address" | "house_address" => has("index"),
            "withdrawal_completed" | "withdrawal_paid_twice" => has("gas"),
            "attempt_resolved" => has("gas") || has("network_fee"),
            "withdrawal_failed" => {
                value
                    .get("proof")
                    .and_then(Value::as_array)
                    .is_some_and(|proof| {
                        proof.iter().any(|entry| {
                            entry
                                .get("spenders")
                                .and_then(Value::as_array)
                                .is_some_and(|s| {
                                    s.iter().any(|spender| spender.get("gas").is_some())
                                })
                        })
                    })
            }
            _ => false,
        }
    }

    pub(super) fn parse(kind: &str, value: &Value) -> Result<Self, JournalError> {
        let static_kind = static_kind(kind)?;
        if NEW_KINDS.contains(&static_kind) {
            new_kind(static_kind, value)?;
        } else {
            amended(static_kind, value)?;
        }
        Ok(Self {
            kind: static_kind,
            body: value.clone(),
        })
    }

    pub(super) fn rails(&self) -> Vec<&str> {
        self.body
            .get("rail")
            .and_then(Value::as_str)
            .into_iter()
            .collect()
    }

    pub(super) fn check(&self, account: Option<AccountId>) -> Result<(), JournalError> {
        let wanted = match self.kind {
            "sweep_requested" => account == Some(ledger_id(Ledger::House, Asset::Usdt)),
            "top_up_requested" => account == Some(ledger_id(Ledger::House, Asset::Eth)),
            "house_address" => true,
            "deposit_address" => account.is_some_and(|a| ledger_of(a).is_none()),
            _ => user_or_house(account),
        };
        if !wanted {
            return Err(JournalError::new(
                "a plan 1zr record concerning another account than its section 4 names",
                self.kind,
            ));
        }
        let checked = Self::parse(self.kind, &self.body)?;
        if self.kind == "house_address" || self.kind == "attempt_resolved" {
            let mut raw = self
                .body
                .as_object()
                .cloned()
                .ok_or_else(|| JournalError::new("not a plan 1zr body", self.kind))?;
            for name in ["index", "gas", "network_fee"] {
                raw.remove(name);
            }
            if let Some(base) = PilotEvent::parse(self.kind, &Value::Object(raw)) {
                base?.check(account)?;
            }
        }
        for rail in checked.rails() {
            check_rail(rail)?;
        }
        Ok(())
    }
}

/// Whether an account is a user or a house ledger: a record of a house operation names the
/// operation's house (plan 1zr section 4).
pub(super) fn user_or_house(account: Option<AccountId>) -> bool {
    account.is_some_and(|a| ledger_of(a).is_none_or(|(ledger, _)| ledger == Ledger::House))
}

fn static_kind(kind: &str) -> Result<&'static str, JournalError> {
    NEW_KINDS
        .iter()
        .chain(&[
            "deposit_address",
            "house_address",
            "withdrawal_completed",
            "withdrawal_paid_twice",
            "attempt_resolved",
            "withdrawal_failed",
        ])
        .find(|k| **k == kind)
        .copied()
        .ok_or_else(|| JournalError::new("not a plan 1zr kind", kind))
}

fn request(f: &Map<String, Value>, asset: Asset) -> Result<(), JournalError> {
    let rail = text(f, "rail")?;
    check_rail(rail)?;
    let (rail_asset, network) = rail
        .split_once('/')
        .ok_or_else(|| JournalError::new("invalid rail", rail))?;
    if rail_asset != crate::kinds::asset_id(asset) || network.split('-').next() != Some("ethereum")
    {
        return Err(JournalError::new(
            "a house operation's rail is an Ethereum rail of its asset",
            rail,
        ));
    }
    if amount_126(f, "amount")? == 0 {
        return Err(JournalError::new(
            "a house operation's amount is at least 1",
            rail,
        ));
    }
    let client_id = crate::kinds::number(f, "client_id")?;
    if client_id > crate::record::MAX_JSON_INT {
        return Err(JournalError::new("client_id too large", client_id));
    }
    Ok(())
}

fn index_grammar(index: Option<&Value>) -> Result<(), JournalError> {
    match index {
        Some(Value::Null) => Ok(()),
        Some(Value::Number(n)) if n.as_u64().is_some_and(|i| i <= INDEX_TOP) => Ok(()),
        _ => Err(JournalError::new(
            "index is null or an integer from 0 to 2^31 - 1",
            "index",
        )),
    }
}

/// Checks a gas map's grammar and returns its product, the network fee it books.
fn gas(value: &Value) -> Result<u128, JournalError> {
    let f = fields(value, &["effective_price", "used"])?;
    let price = crate::kinds::decimal(field(f, "effective_price")?)?;
    let used = crate::kinds::decimal(field(f, "used")?)?;
    if used < GAS_FLOOR || price == 0 {
        return Err(JournalError::new(
            "gas used below 21,000 or an effective price of 0",
            "gas",
        ));
    }
    used.checked_mul(price)
        .filter(|fee| *fee <= AMOUNT_TOP)
        .ok_or_else(|| JournalError::new("gas used times effective price above 2^126", "gas"))
}

fn new_kind(kind: &'static str, value: &Value) -> Result<(), JournalError> {
    let f = value
        .as_object()
        .ok_or_else(|| JournalError::new("not a plan 1zr body", kind))?;
    match kind {
        "sweep_requested" => {
            fields(value, &["amount", "client_id", "rail", "source"])?;
            request(f, Asset::Usdt)?;
            address(f, "source")?;
        }
        "top_up_requested" => {
            fields(
                value,
                &["amount", "client_id", "destination", "rail", "sweep"],
            )?;
            request(f, Asset::Eth)?;
            address(f, "destination")?;
            from_1(f, "sweep")?;
        }
        "attempt_execution_failed" => {
            fields(
                value,
                &[
                    "attempt",
                    "block",
                    "gas",
                    "id",
                    "network_fee",
                    "occurrence",
                    "txid",
                ],
            )?;
            for name in ["attempt", "id", "occurrence"] {
                from_1(f, name)?;
            }
            block(field(f, "block")?)?;
            parse_hex32(text(f, "txid")?)?;
            let fee = gas(field(f, "gas")?)?;
            if amount_126(f, "network_fee")? != fee {
                return Err(JournalError::new(
                    "a failed execution's network_fee is not its gas used times its effective price",
                    kind,
                ));
            }
        }
        _ => return Err(JournalError::new("not a plan 1zr kind", kind)),
    }
    Ok(())
}

fn amended(kind: &'static str, value: &Value) -> Result<(), JournalError> {
    let f = value
        .as_object()
        .ok_or_else(|| JournalError::new("not a plan 1zr body", kind))?;
    match kind {
        "deposit_address" => {
            let mut raw = f.clone();
            let index = raw.remove("index");
            let nonce = raw.remove("nonce");
            let operators = raw.remove("operators");
            index_grammar(index.as_ref())?;
            let nonce = nonce.as_ref().and_then(Value::as_str).ok_or_else(|| {
                JournalError::new("a pilot-rules deposit address needs a nonce", kind)
            })?;
            parse_hex128(nonce)?;
            let signed = Map::from_iter([(
                "operators".to_owned(),
                operators.ok_or_else(|| {
                    JournalError::new("a pilot-rules deposit address needs both operators", kind)
                })?,
            )]);
            check_signers(&signers(&signed)?)?;
            let base = addressed(kind, &Value::Object(raw))?;
            base.check_fields()?;
        }
        "house_address" => {
            let mut raw = f.clone();
            index_grammar(raw.remove("index").as_ref())?;
            match PilotEvent::parse(kind, &Value::Object(raw)) {
                Some(Ok(PilotEvent::HouseAddress { .. })) => {}
                Some(Err(e)) => return Err(e),
                _ => {
                    return Err(JournalError::new(
                        "a pilot-rules house address is signed by both operators",
                        kind,
                    ));
                }
            }
        }
        "withdrawal_completed" | "withdrawal_paid_twice" => {
            let mut raw = f.clone();
            let given = raw
                .remove("gas")
                .ok_or_else(|| JournalError::new("missing gas", kind))?;
            if !given.is_null() {
                let fee = gas(&given)?;
                let stated = raw
                    .get("network_fee")
                    .ok_or_else(|| JournalError::new("missing network_fee", kind))?;
                if crate::kinds::decimal(stated)? != fee {
                    return Err(JournalError::new(
                        "network_fee is not gas used times effective price",
                        kind,
                    ));
                }
            }
            let base = attempt_money(kind, &Value::Object(raw))?;
            base.check_fields()?;
            base.check_amounts()?;
        }
        "attempt_resolved" => {
            let mut raw = f.clone();
            let given = raw
                .remove("gas")
                .ok_or_else(|| JournalError::new("missing gas", kind))?;
            let fee = gas(&given)?;
            let stated = raw
                .remove("network_fee")
                .ok_or_else(|| JournalError::new("missing network_fee", kind))?;
            if crate::kinds::decimal(&stated)? != fee {
                return Err(JournalError::new(
                    "network_fee is not gas used times effective price",
                    kind,
                ));
            }
            match PilotEvent::parse(kind, &Value::Object(raw)) {
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e),
                None => return Err(JournalError::new("not a resolution", kind)),
            }
        }
        "withdrawal_failed" => failed(kind, f)?,
        _ => return Err(JournalError::new("not a plan 1zr kind", kind)),
    }
    Ok(())
}

fn failed(kind: &'static str, f: &Map<String, Value>) -> Result<(), JournalError> {
    let mut raw = f.clone();
    let proof = raw
        .get_mut("proof")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| JournalError::new("invalid proof", kind))?;
    for entry in proof {
        let spenders = entry
            .get_mut("spenders")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| JournalError::new("invalid spenders", kind))?;
        for spender in spenders {
            let spender = spender
                .as_object_mut()
                .ok_or_else(|| JournalError::new("invalid spender", kind))?;
            let given = spender.remove("gas").ok_or_else(|| {
                JournalError::new("an Ethereum failure's every spender carries gas", kind)
            })?;
            if !given.is_null() {
                gas(&given)?;
            }
        }
    }
    let base = attempt_money(kind, &Value::Object(raw))?;
    base.check_fields()?;
    base.check_amounts()?;
    Ok(())
}
