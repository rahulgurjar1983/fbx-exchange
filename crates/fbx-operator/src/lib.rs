#![doc = include_str!("../README.md")]

use std::fmt;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use fbx_core::AccountId;
use fbx_journal::{CustodyEvent, Generation, INDEX_TOP, OperatorKey, RecordHash};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// Why the tool refused, in words for the operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn refuse(text: impl Into<String>) -> Error {
    Error(text.into())
}

/// A refusal with these words, for the command line's own checks.
#[must_use]
pub fn refusal(text: impl Into<String>) -> Error {
    refuse(text)
}

/// The journal an operator signs for.
///
/// Its launch hash, the generation records are written in now, whether it is a mainnet journal,
/// and its two operator keys. An operator keeps one, read once from the operator listener and
/// checked against the launch ceremony's record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    /// The SHA-256 of the journal's `launch` line.
    pub launch_hash: RecordHash,
    /// The generation the next record is written in.
    pub generation: Generation,
    /// Whether the journal is a mainnet journal.
    pub mainnet: bool,
    /// The launch's two operator keys, rising.
    pub operators: [OperatorKey; 2],
}

impl Pin {
    /// Reads a pin from its JSON.
    ///
    /// # Errors
    ///
    /// Fails for anything but `launch_hash`, `generation`, `mainnet` and `operators` with their
    /// grammars.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let v: Value = serde_json::from_str(text).map_err(|e| refuse(format!("not a pin: {e}")))?;
        let text_of = |name: &str| {
            v.get(name)
                .and_then(Value::as_str)
                .ok_or_else(|| refuse(format!("a pin without {name}")))
        };
        let launch_hash = text_of("launch_hash")?
            .parse()
            .map_err(|e| refuse(format!("a pin's launch hash: {e}")))?;
        let generation = generation_of(text_of("generation")?)?;
        let mainnet = v
            .get("mainnet")
            .and_then(Value::as_bool)
            .ok_or_else(|| refuse("a pin without mainnet"))?;
        let keys: Vec<OperatorKey> = v
            .get("operators")
            .and_then(Value::as_array)
            .ok_or_else(|| refuse("a pin without operators"))?
            .iter()
            .map(|k| {
                k.as_str()
                    .ok_or_else(|| refuse("an operator key that is not text"))?
                    .parse()
                    .map_err(|e| refuse(format!("an operator key: {e}")))
            })
            .collect::<Result<_, _>>()?;
        let operators: [OperatorKey; 2] = keys
            .try_into()
            .map_err(|_keys: Vec<OperatorKey>| refuse("a pin names two operator keys"))?;
        Ok(Self {
            launch_hash,
            generation,
            mainnet,
            operators,
        })
    }

    /// The pin as JSON, as [`Self::parse`] reads it.
    #[must_use]
    pub fn to_json(&self) -> String {
        json!({
            "launch_hash": self.launch_hash.to_string(),
            "generation": format!("{:032x}", self.generation.get()),
            "mainnet": self.mainnet,
            "operators": self.operators.map(|k| k.to_string()),
        })
        .to_string()
    }
}

fn generation_of(text: &str) -> Result<Generation, Error> {
    if text.len() != 32 {
        return Err(refuse("a generation is 32 hex characters"));
    }
    u128::from_str_radix(text, 16)
        .map(Generation::new)
        .map_err(|e| refuse(format!("a generation: {e}")))
}

/// A record on its way to the journal: its kind, the journal and generation it is signed for,
/// and its body, `operators` holding the signatures collected so far.
///
/// A seat's `deposit_address` also names the seat's account, which the journal holds outside the
/// body and the signed bytes include.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The record kind.
    pub kind: String,
    /// The launch hash the signatures bind.
    pub launch_hash: RecordHash,
    /// The generation the signatures bind.
    pub generation: Generation,
    /// The record's body as the journal holds it.
    pub body: Value,
    /// The seat a `deposit_address` binds its address to; none for any other kind.
    pub account: Option<AccountId>,
}

impl Request {
    /// Reads a request file.
    ///
    /// # Errors
    ///
    /// Fails for a file without `kind`, `launch_hash`, `generation` and `body`, or with an
    /// `account` that is not 32 hex characters.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let v: Value =
            serde_json::from_str(text).map_err(|e| refuse(format!("not a request: {e}")))?;
        plain(&v, "a request")?;
        let text_of = |name: &str| {
            v.get(name)
                .and_then(Value::as_str)
                .ok_or_else(|| refuse(format!("a request without {name}")))
        };
        Ok(Self {
            kind: text_of("kind")?.to_owned(),
            launch_hash: text_of("launch_hash")?
                .parse()
                .map_err(|e| refuse(format!("a request's launch hash: {e}")))?,
            generation: generation_of(text_of("generation")?)?,
            body: v
                .get("body")
                .cloned()
                .ok_or_else(|| refuse("a request without body"))?,
            account: v
                .get("account")
                .map(|a| {
                    a.as_str()
                        .ok_or_else(|| refuse("a request's account is not text"))
                        .and_then(account_of)
                })
                .transpose()?,
        })
    }

    /// The request file's JSON.
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut file = json!({
            "kind": self.kind,
            "launch_hash": self.launch_hash.to_string(),
            "generation": format!("{:032x}", self.generation.get()),
            "body": self.body,
        });
        if let (Some(account), Some(map)) = (self.account, file.as_object_mut()) {
            map.insert("account".to_owned(), Value::from(account_text(account)));
        }
        file.to_string()
    }

    fn signatures(&self) -> usize {
        self.body
            .get("operators")
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    }
}

const NUMBERS: [&str; 4] = ["attempt", "id", "occurrence", "height"];

fn account_text(account: AccountId) -> String {
    format!("{:032x}", account.get())
}

fn account_of(text: &str) -> Result<AccountId, Error> {
    if text.len() != 32 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(refuse(format!(
            "an account is 32 hex characters (lower case), not {text}"
        )));
    }
    u128::from_str_radix(text, 16)
        .map(AccountId::new)
        .map_err(|e| refuse(format!("an account: {e}")))
}

fn ethereum_rail(rail: &str) -> bool {
    matches!(rail.split_once('/'), Some((_, network)) if network == "ethereum" || network.starts_with("ethereum-"))
}

fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{600}'..='\u{605}'
                | '\u{61c}'
                | '\u{6dd}'
                | '\u{70f}'
                | '\u{8e2}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{110bd}'
                | '\u{110cd}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// Refuses a control character, a Unicode format character (a bidirectional control, a
/// zero-width character, a byte order mark) or a line separator in any text of `value`, so that
/// the plain words cannot read differently from the bytes signed.
fn plain(value: &Value, what: &str) -> Result<(), Error> {
    let check = |text: &str| match text.chars().find(|c| hidden(*c)) {
        Some(c) => Err(refuse(format!(
            "{what} holds a control or invisible character (U+{:04X}): refused",
            u32::from(c)
        ))),
        None => Ok(()),
    };
    match value {
        Value::String(text) => check(text),
        Value::Array(items) => items.iter().try_for_each(|item| plain(item, what)),
        Value::Object(map) => map.iter().try_for_each(|(name, item)| {
            check(name)?;
            plain(item, what)
        }),
        _ => Ok(()),
    }
}

/// The seat account of a `deposit_address` request, and none for any other kind.
fn seat_account(request: &Request) -> Result<Option<AccountId>, Error> {
    match (request.kind == "deposit_address", request.account) {
        (true, Some(account)) => Ok(Some(account)),
        (true, None) => Err(refuse("a seat address needs its account")),
        (false, None) => Ok(None),
        (false, Some(_)) => Err(refuse(format!(
            "only a seat address names an account, not {}",
            request.kind
        ))),
    }
}

fn pilot_rail(rail: &str) -> Result<(), Error> {
    match rail.split_once('/') {
        Some((
            _,
            "bitcoin" | "ethereum" | "bitcoin-testnet4" | "ethereum-sepolia" | "bitcoin-regtest"
            | "ethereum-anvil",
        )) => Ok(()),
        _ => Err(refuse(format!(
            "{rail} is not a mainnet or rehearsal rail of a pilot-rules journal"
        ))),
    }
}

fn network_words(rail: &str) -> &'static str {
    match rail.split_once('/') {
        Some((_, "bitcoin")) => "Bitcoin mainnet",
        Some((_, "ethereum")) => "Ethereum mainnet",
        Some((_, "bitcoin-testnet4")) => "Bitcoin testnet4, a rehearsal",
        Some((_, "ethereum-sepolia")) => "Ethereum Sepolia, a rehearsal",
        Some((_, "bitcoin-regtest")) => "Bitcoin regtest, a rehearsal",
        Some((_, "ethereum-anvil")) => "Ethereum anvil, a rehearsal",
        _ => "not a pilot-rules network",
    }
}

/// Builds the unsigned body of a `kind` record for the journal `pin` names.
///
/// `fields` are `name=value` pairs (`block.hash` and `block.height` for a resolution's block);
/// `nonce` is the record's nonce. A `rail_paused` is an operator's pause. A `house_address` gets
/// its `index` from its rail (0 on an Ethereum-family rail, null on a Bitcoin-family rail). A
/// `deposit_address` takes the seat's `account`, kept beside the body, and an `index` on an
/// Ethereum-family rail only (from 1; null on a Bitcoin-family rail). The rails are those of a
/// pilot-rules journal: mainnet, the testnet4 and Sepolia rehearsal, and the regtest and anvil one.
///
/// # Errors
///
/// Fails for a pin that is not a pilot-rules journal, a rail of no such set, a text with a
/// control or invisible character, a number
/// field that is not a number, an index where the kind or rail takes none or the wrong one, a
/// seat address without its account, and a body its kind's grammar refuses.
pub fn draft(
    kind: &str,
    fields: &[(String, String)],
    pin: &Pin,
    nonce: u128,
) -> Result<Request, Error> {
    if !pin.mainnet {
        return Err(refuse("the pin is not a mainnet journal"));
    }
    let mut body = Map::new();
    let seat = kind == "deposit_address";
    let mut account = None;
    let mut index = None;
    for (name, value) in fields {
        plain(&Value::from(name.as_str()), "a field name")?;
        plain(&Value::from(value.as_str()), name)?;
        if name == "index" {
            index = Some(value.as_str());
            continue;
        }
        if seat && name == "account" {
            account = Some(account_of(value)?);
            continue;
        }
        let parsed = if NUMBERS.contains(&name.rsplit('.').next().unwrap_or(name)) {
            Value::from(
                value
                    .parse::<u64>()
                    .map_err(|e| refuse(format!("{name} is a number: {e}")))?,
            )
        } else {
            Value::from(value.clone())
        };
        match name.split_once('.') {
            Some((outer, inner)) => {
                let entry = body
                    .entry(outer.to_owned())
                    .or_insert_with(|| Value::Object(Map::new()));
                let Some(map) = entry.as_object_mut() else {
                    return Err(refuse(format!("{outer} is set twice")));
                };
                map.insert(inner.to_owned(), parsed);
            }
            None => {
                body.insert(name.clone(), parsed);
            }
        }
    }
    if kind == "rail_paused" {
        body.insert("cause".to_owned(), Value::from("operator"));
    }
    body.insert("nonce".to_owned(), Value::from(format!("{nonce:032x}")));
    body.insert("operators".to_owned(), Value::Array(Vec::new()));
    if let Some(rail) = body.get("rail").and_then(Value::as_str) {
        pilot_rail(rail)?;
    }
    if seat && account.is_none() {
        return Err(refuse("a seat address needs its account"));
    }
    if let Some(value) = address_index(kind, &body, index)? {
        body.insert("index".to_owned(), value);
    }
    let request = Request {
        kind: kind.to_owned(),
        launch_hash: pin.launch_hash,
        generation: pin.generation,
        body: Value::Object(body),
        account,
    };
    unsigned_event(&request)?;
    Ok(request)
}

/// The `index` a house or seat address carries: the tool sets a house address's (0 on an Ethereum-
/// family rail, null on a Bitcoin-family rail); a seat address's is null on a Bitcoin-family rail
/// and the operator's own, from 1, on an Ethereum-family rail (plan 1zr section 4, "Address
/// bindings"). Any other kind has none.
fn address_index(
    kind: &str,
    body: &Map<String, Value>,
    given: Option<&str>,
) -> Result<Option<Value>, Error> {
    let ethereum = body.get("rail").and_then(Value::as_str).map(ethereum_rail);
    match (kind, ethereum, given) {
        ("house_address", _, Some(_)) => Err(refuse("the tool sets a house address's index")),
        ("house_address", Some(ethereum), None) => Ok(Some(if ethereum {
            Value::from(0)
        } else {
            Value::Null
        })),
        ("deposit_address", Some(false), Some(_)) => {
            Err(refuse("a Bitcoin seat address has no index"))
        }
        ("deposit_address", Some(false), None) => Ok(Some(Value::Null)),
        ("deposit_address", Some(true), None) => {
            Err(refuse("an Ethereum seat address needs its index"))
        }
        ("deposit_address", Some(true), Some(text)) => {
            let index: u64 = text
                .parse()
                .map_err(|e| refuse(format!("index is a number: {e}")))?;
            if index == 0 {
                return Err(refuse(
                    "index 0 is the house's: a seat address's index is from 1",
                ));
            }
            if index > INDEX_TOP {
                return Err(refuse(format!("index is at most {INDEX_TOP}")));
            }
            Ok(Some(Value::from(index)))
        }
        ("deposit_address", None, _) => Err(refuse("a seat address needs its rail")),
        (_, _, Some(_)) => Err(refuse("only a house or seat address has an index")),
        _ => Ok(None),
    }
}

/// The journal event the request's body is.
///
/// # Errors
///
/// Fails for a kind an operator does not sign, or a body its grammar refuses.
pub fn event(request: &Request) -> Result<CustodyEvent, Error> {
    CustodyEvent::from_operator_body(&request.kind, &request.body)
        .map_err(|e| refuse(format!("{}: {e}", request.kind)))
}

/// The request's event with its signatures set aside: the grammar takes a signed kind only with
/// two signatures (a pause with at most one), so the message is built from the body with two
/// blank placeholders, which the message leaves out.
fn unsigned_event(request: &Request) -> Result<CustodyEvent, Error> {
    seat_account(request)?;
    let mut body = request.body.clone();
    let blank = |n: u8| json!({"operator": hex(&[[0_u8; 31].as_slice(), &[n]].concat()), "signature": hex(&[0_u8; 64])});
    let placeholders = if request.kind == "rail_paused" {
        Vec::new()
    } else {
        vec![blank(1), blank(2)]
    };
    body.as_object_mut()
        .ok_or_else(|| refuse("a body that is not an object"))?
        .insert("operators".to_owned(), Value::Array(placeholders));
    CustodyEvent::from_operator_body(&request.kind, &body)
        .map_err(|e| refuse(format!("{}: {e}", request.kind)))
}

/// How many operator signatures the record needs: one for an operator's pause, two otherwise.
///
/// # Errors
///
/// Fails for a kind an operator does not sign.
pub fn needed(request: &Request) -> Result<usize, Error> {
    unsigned_event(request)?;
    Ok(if request.kind == "rail_paused" { 1 } else { 2 })
}

/// The exact bytes each operator signs: the kind's tag, the launch hash, the generation and the
/// body without `operators` (record format 2, "Pilot signatures").
///
/// A seat address's bytes also name the seat's account after the generation (plan 1zr section 4,
/// "Both operators sign every seat address").
///
/// # Errors
///
/// Fails for a body the journal cannot sign.
pub fn message(request: &Request) -> Result<Vec<u8>, Error> {
    let event = unsigned_event(request)?;
    match seat_account(request)? {
        Some(account) => {
            event.seat_signed_message(request.launch_hash, request.generation, account)
        }
        None => event.mainnet_signed_message(request.launch_hash, request.generation),
    }
    .map_err(|e| refuse(format!("{}: {e}", request.kind)))
}

/// Refuses a request that is not for the operator's own pinned journal: another launch hash,
/// another generation, a journal that is not a pilot-rules journal, or a rail of no pilot-rules
/// set.
///
/// # Errors
///
/// Names the field that differs.
pub fn check_pin(request: &Request, pin: &Pin) -> Result<(), Error> {
    if !pin.mainnet {
        return Err(refuse("the pin is not a mainnet journal"));
    }
    if request.launch_hash != pin.launch_hash {
        return Err(refuse(format!(
            "the request is for the journal launched as {}, but your pin's launch is {}",
            request.launch_hash, pin.launch_hash
        )));
    }
    if request.generation != pin.generation {
        return Err(refuse(format!(
            "the request is for generation {:032x}, but your pin's generation is {:032x}",
            request.generation.get(),
            pin.generation.get()
        )));
    }
    if let Some(rail) = request.body.get("rail").and_then(Value::as_str) {
        pilot_rail(rail)?;
    }
    Ok(())
}

/// The SHA-256 of the exact bytes an operator signs for the request, in lower-case hex: the
/// signing hash the operator reads before signing.
///
/// # Errors
///
/// Fails for a body the journal cannot sign.
pub fn signing_hash(request: &Request) -> Result<String, Error> {
    use fmt::Write as _;
    Ok(Sha256::digest(message(request)?)
        .iter()
        .fold(String::new(), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        }))
}

/// The last 6 characters of [`signing_hash`]: what the operator types to confirm a signature.
///
/// # Errors
///
/// Fails for a body the journal cannot sign.
pub fn confirmation(request: &Request) -> Result<String, Error> {
    let hash = signing_hash(request)?;
    Ok(hash[hash.len().saturating_sub(6)..].to_owned())
}

/// Adds `operator`'s signature to the request, replacing an earlier one by the same key, and
/// keeps the signatures by operator rising.
///
/// # Errors
///
/// Fails when the body has no `operators` list.
pub fn add_signature(
    request: &mut Request,
    operator: OperatorKey,
    signature: [u8; 64],
) -> Result<(), Error> {
    let list = request
        .body
        .get_mut("operators")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| refuse("a body without operators"))?;
    let key = operator.to_string();
    list.retain(|s| s.get("operator").and_then(Value::as_str) != Some(key.as_str()));
    list.push(json!({"operator": key, "signature": hex(&signature)}));
    list.sort_by(|a, b| {
        a.get("operator")
            .and_then(Value::as_str)
            .cmp(&b.get("operator").and_then(Value::as_str))
    });
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    use fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// Checks the pin, then has `agent` sign the request's message with `key`, one of the pinned
/// journal's operator keys, and adds the signature.
///
/// # Errors
///
/// Fails before the agent is asked for a request that is not for the pinned journal or a key
/// that is not one of its operators; fails when the agent cannot sign, or answers a signature that
/// does not verify against `key` for the exact bytes (nothing is added then).
pub fn sign(
    request: &mut Request,
    pin: &Pin,
    agent: &Agent,
    key: &OperatorKey,
) -> Result<(), Error> {
    check_pin(request, pin)?;
    if !pin.operators.contains(key) {
        return Err(refuse(format!(
            "{key} is not one of this journal's operator keys"
        )));
    }
    let bytes = message(request)?;
    let signature = agent.sign(key, &bytes)?;
    let verifies = VerifyingKey::from_bytes(key.as_bytes())
        .and_then(|public| public.verify(&bytes, &Signature::from_bytes(&signature)))
        .is_ok();
    if !verifies {
        return Err(refuse(format!(
            "the ssh-agent's signature does not verify against {key} for these exact bytes: nothing was added"
        )));
    }
    add_signature(request, *key, signature)
}

/// Checks a request before it is submitted: it is for the pinned journal, it carries exactly
/// the signatures its kind needs, and each verifies as the writer verifies it.
///
/// # Errors
///
/// Names what is missing or wrong.
pub fn verify(request: &Request, pin: &Pin) -> Result<(), Error> {
    check_pin(request, pin)?;
    let needed = needed(request)?;
    let has = request.signatures();
    if has != needed {
        let plural = if needed == 1 { "" } else { "s" };
        return Err(refuse(format!(
            "{} needs {needed} signature{plural}; it has {has}",
            request.kind
        )));
    }
    let event = event(request)?;
    match seat_account(request)? {
        Some(account) => {
            event.verify_seat_operators(&pin.operators, pin.launch_hash, pin.generation, account)
        }
        None => event.verify_mainnet_operators(&pin.operators, pin.launch_hash, pin.generation),
    }
    .map_err(|e| refuse(format!("{}: {e}", request.kind)))
}

/// What the request does, in plain words, with the journal it is for and the signatures it has.
///
/// # Errors
///
/// Fails for a kind an operator does not sign.
pub fn describe(request: &Request) -> Result<String, Error> {
    let needed = needed(request)?;
    let b = &request.body;
    let field = |name: &str| -> String {
        match b.get(name) {
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
            None => String::from("?"),
        }
    };
    let rail = field("rail");
    let net = network_words(&rail);
    let what = match request.kind.as_str() {
        "pilot_account_enrolled" => format!(
            "This enrols the account {} as the seat {}.",
            field("account"),
            field("seat")
        ),
        "owner_wallet_added" => format!(
            "This adds {} to the owner's wallets on {rail} ({net}); withdrawals may go there from {}. Its ownership proof: {}.",
            field("address"),
            field("active_at"),
            field("evidence")
        ),
        "owner_wallet_removed" => format!(
            "This removes {} from the owner's wallets on {rail} ({net}) at once.",
            field("address")
        ),
        "owner_wallet_confirmed" => format!(
            "This confirms {} on {rail} ({net}) after the recovery {}.",
            field("address"),
            field("recovery")
        ),
        "house_address" => format!(
            "This makes {} a house address of {rail} ({net}) for {}, index {}: change and cancels go there.",
            field("address"),
            field("asset"),
            field("index")
        ),
        "deposit_address" => format!(
            "This binds {} on {rail} ({net}) to the seat account {} as its deposit address, index {}.",
            field("address"),
            request
                .account
                .map_or_else(|| String::from("?"), account_text),
            field("index")
        ),
        "rail_paused" => format!(
            "This pauses the rail {rail} ({net}): no deposit is credited and no new withdrawal leaves until both operators resume it."
        ),
        "rail_resumed" => format!(
            "This resumes the rail {rail} ({net}): deposits are credited and withdrawals leave again."
        ),
        "rail_closing" => format!("This closes the rail {rail} ({net}) for good."),
        "attempt_resolved" => format!(
            "This resolves attempt {} of withdrawal {} as {} ({}) (occurrence {}), read at block {} ({}). Evidence: {}.{}",
            field("attempt"),
            field("id"),
            if field("outcome") == "paid" {
                "paid"
            } else {
                "not paid"
            },
            field("outcome"),
            field("occurrence"),
            b.get("block")
                .and_then(|v| v.get("height"))
                .map_or_else(|| String::from("?"), ToString::to_string),
            b.get("block")
                .and_then(|v| v.get("hash"))
                .and_then(Value::as_str)
                .unwrap_or("?"),
            field("evidence"),
            if field("outcome") == "paid" {
                String::new()
            } else {
                format!(
                    " If withdrawal {} is ambiguous, the exchange refuses this: an ambiguous withdrawal is refunded only by a failure that relates: cancel its live attempts.",
                    field("id")
                )
            }
        ),
        other => format!("This writes a {other} record."),
    };
    let who = if needed == 1 {
        "one operator's signature"
    } else {
        "both operators' signatures"
    };
    Ok(format!(
        "{what} Journal launched as {}, generation {:032x}. It needs {who}; it has {}.",
        request.launch_hash,
        request.generation.get(),
        request.signatures()
    ))
}

fn ssh_string(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Error> {
    let len = u32::try_from(bytes.len()).map_err(|e| refuse(format!("too long: {e}")))?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn take_string<'a>(data: &mut &'a [u8]) -> Result<&'a [u8], Error> {
    let (len, rest) = data
        .split_first_chunk::<4>()
        .ok_or_else(|| refuse("a short agent answer"))?;
    let len = usize::try_from(u32::from_be_bytes(*len))
        .map_err(|e| refuse(format!("an agent answer: {e}")))?;
    if rest.len() < len {
        return Err(refuse("a short agent answer"));
    }
    let (value, rest) = rest.split_at(len);
    *data = rest;
    Ok(value)
}

fn key_blob(key: &OperatorKey) -> Result<Vec<u8>, Error> {
    let mut blob = Vec::new();
    ssh_string(&mut blob, b"ssh-ed25519")?;
    ssh_string(&mut blob, key.as_bytes())?;
    Ok(blob)
}

/// The journal operator key of an OpenSSH `ssh-ed25519` public key line.
///
/// # Errors
///
/// Fails for any other key type, a FIDO key (`sk-ssh-ed25519`) included, whose signatures do
/// not verify as plain Ed25519.
pub fn operator_key(public_line: &str) -> Result<OperatorKey, Error> {
    let mut parts = public_line.split_whitespace();
    let kind = parts.next().unwrap_or_default();
    if kind != "ssh-ed25519" {
        return Err(refuse(format!(
            "an operator key is an ssh-ed25519 key, not {kind}"
        )));
    }
    let blob = base64::engine::general_purpose::STANDARD
        .decode(parts.next().unwrap_or_default())
        .map_err(|e| refuse(format!("a public key's base64: {e}")))?;
    let mut data = blob.as_slice();
    if take_string(&mut data)? != b"ssh-ed25519" {
        return Err(refuse("a public key blob of another type"));
    }
    let bytes: [u8; 32] = take_string(&mut data)?
        .try_into()
        .map_err(|_short: std::array::TryFromSliceError| refuse("an Ed25519 key is 32 bytes"))?;
    Ok(OperatorKey::from_bytes(bytes))
}

/// An `ssh-agent` reached on its socket (OpenSSH `PROTOCOL.agent`): the tool asks it to sign
/// and never sees a private key.
#[derive(Debug, Clone)]
pub struct Agent {
    socket: PathBuf,
}

const SIGN_REQUEST: u8 = 13;
const LONGEST_ANSWER: usize = 64 * 1024;
const SIGN_RESPONSE: u8 = 14;

impl Agent {
    /// The agent listening on `socket`.
    #[must_use]
    pub fn new(socket: &Path) -> Self {
        Self {
            socket: socket.to_path_buf(),
        }
    }

    /// The agent `SSH_AUTH_SOCK` names.
    ///
    /// # Errors
    ///
    /// Fails when `SSH_AUTH_SOCK` is not set.
    pub fn from_env() -> Result<Self, Error> {
        std::env::var_os("SSH_AUTH_SOCK")
            .map(|s| Self::new(Path::new(&s)))
            .ok_or_else(|| refuse("no ssh-agent: SSH_AUTH_SOCK is not set"))
    }

    /// Where the agent listens.
    #[must_use]
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Asks the agent for `key`'s Ed25519 signature over `data`.
    ///
    /// # Errors
    ///
    /// Fails when the agent cannot be reached or refuses (the key is not loaded).
    pub fn sign(&self, key: &OperatorKey, data: &[u8]) -> Result<[u8; 64], Error> {
        let mut stream = UnixStream::connect(&self.socket)
            .map_err(|e| refuse(format!("no ssh-agent at {}: {e}", self.socket.display())))?;
        let mut body = vec![SIGN_REQUEST];
        ssh_string(&mut body, &key_blob(key)?)?;
        ssh_string(&mut body, data)?;
        body.extend_from_slice(&0_u32.to_be_bytes());
        let mut frame = Vec::new();
        ssh_string(&mut frame, &body)?;
        stream
            .write_all(&frame)
            .map_err(|e| refuse(format!("writing to the ssh-agent: {e}")))?;
        let mut len = [0_u8; 4];
        stream
            .read_exact(&mut len)
            .map_err(|e| refuse(format!("reading the ssh-agent: {e}")))?;
        let len = usize::try_from(u32::from_be_bytes(len))
            .map_err(|e| refuse(format!("the ssh-agent's answer: {e}")))?;
        if len > LONGEST_ANSWER {
            return Err(refuse(format!(
                "the ssh-agent's answer is too long ({len} bytes) for a signature"
            )));
        }
        let mut answer = vec![0_u8; len];
        stream
            .read_exact(&mut answer)
            .map_err(|e| refuse(format!("reading the ssh-agent: {e}")))?;
        let Some((&SIGN_RESPONSE, mut rest)) = answer.split_first() else {
            return Err(refuse(format!(
                "the ssh-agent did not sign with {key}: is the key loaded (ssh-add)?"
            )));
        };
        let mut signature = take_string(&mut rest)?;
        if take_string(&mut signature)? != b"ssh-ed25519" {
            return Err(refuse("the ssh-agent signed with another algorithm"));
        }
        take_string(&mut signature)?
            .try_into()
            .map_err(|_short: std::array::TryFromSliceError| {
                refuse("the ssh-agent's signature is not 64 bytes")
            })
    }
}

/// The operator listener's TLS settings: the server's CA, and the operator's client leaf and key
/// (files, read by rustls, never printed).
#[derive(Debug, Clone)]
pub struct Tls {
    /// The CA that issued the listener's certificate, PEM.
    pub ca: PathBuf,
    /// The operator's client certificate, PEM.
    pub cert: PathBuf,
    /// The operator's client key, PEM.
    pub key: PathBuf,
}

fn https(server: &str) -> Result<(), Error> {
    if server.starts_with("https://") {
        Ok(())
    } else {
        Err(refuse(format!(
            "{server}: the operator listener is reached over https only"
        )))
    }
}

fn client(tls: &Tls) -> Result<reqwest::Client, Error> {
    let read =
        |p: &Path| std::fs::read(p).map_err(|e| refuse(format!("reading {}: {e}", p.display())));
    let mut identity = read(&tls.cert)?;
    identity.extend_from_slice(&read(&tls.key)?);
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only([reqwest::Certificate::from_pem(&read(&tls.ca)?)
            .map_err(|e| refuse(format!("the CA: {e}")))?])
        .identity(
            reqwest::Identity::from_pem(&identity)
                .map_err(|e| refuse(format!("the client certificate: {e}")))?,
        )
        .build()
        .map_err(|e| refuse(format!("a TLS client: {e}")))
}

/// Reads the journal's identity from the operator listener at `server`.
///
/// # Errors
///
/// Fails when the listener cannot be reached or answers anything but a pin.
pub async fn identity(server: &str, tls: &Tls) -> Result<Pin, Error> {
    https(server)?;
    let answer = client(tls)?
        .get(format!("{server}/operator/v1/identity"))
        .send()
        .await
        .map_err(|e| refuse(format!("the operator listener: {e}")))?;
    let status = answer.status();
    let text = answer
        .text()
        .await
        .map_err(|e| refuse(format!("the operator listener: {e}")))?;
    if !status.is_success() {
        return Err(refuse(format!(
            "the operator listener answered {status}: {text}"
        )));
    }
    Pin::parse(&text)
}

/// The path of the operator listener's route for the request's kind.
///
/// # Errors
///
/// Fails for a seat's `deposit_address`: the operator listener has no route for it, since the
/// custody client's `address` call carries it (plan 1zr section 6, slice S6).
pub fn route(request: &Request) -> Result<String, Error> {
    if request.kind == "deposit_address" {
        return Err(refuse(
            "a seat's deposit address is delivered by the custody client's address call (plan 1zr slice S6), not by the operator listener: keep the signed file for it",
        ));
    }
    Ok(format!("/operator/v1/pilot/{}", request.kind))
}

/// Checks the request with [`verify`] and posts it to its route on the operator listener at
/// `server`; returns the listener's answer.
///
/// # Errors
///
/// Fails before posting for a request [`verify`] refuses or [`route`] has no route for; fails when
/// the listener refuses it.
pub async fn submit(
    request: &Request,
    pin: &Pin,
    server: &str,
    tls: &Tls,
) -> Result<String, Error> {
    verify(request, pin)?;
    let path = route(request)?;
    https(server)?;
    let answer = client(tls)?
        .post(format!("{server}{path}"))
        .header("content-type", "application/json")
        .body(request.body.to_string())
        .send()
        .await
        .map_err(|e| refuse(format!("the operator listener: {e}")))?;
    let status = answer.status();
    let text = answer
        .text()
        .await
        .map_err(|e| refuse(format!("the operator listener: {e}")))?;
    if status.is_success() {
        Ok(text)
    } else {
        Err(refuse(format!(
            "the operator listener refused it ({status}): {text}"
        )))
    }
}
