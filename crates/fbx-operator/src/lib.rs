#![doc = include_str!("../README.md")]

use std::fmt;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use base64::Engine;
use fbx_journal::{CustodyEvent, Generation, OperatorKey, RecordHash};
use serde_json::{Map, Value, json};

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
}

impl Request {
    /// Reads a request file.
    ///
    /// # Errors
    ///
    /// Fails for a file without `kind`, `launch_hash`, `generation` and `body`.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let v: Value =
            serde_json::from_str(text).map_err(|e| refuse(format!("not a request: {e}")))?;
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
        })
    }

    /// The request file's JSON.
    #[must_use]
    pub fn to_json(&self) -> String {
        json!({
            "kind": self.kind,
            "launch_hash": self.launch_hash.to_string(),
            "generation": format!("{:032x}", self.generation.get()),
            "body": self.body,
        })
        .to_string()
    }

    fn signatures(&self) -> usize {
        self.body
            .get("operators")
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    }
}

const NUMBERS: [&str; 4] = ["attempt", "id", "occurrence", "height"];

fn mainnet_rail(rail: &str) -> Result<(), Error> {
    match rail.split_once('/') {
        Some((_, "bitcoin" | "ethereum")) => Ok(()),
        _ => Err(refuse(format!("{rail} is not a mainnet rail"))),
    }
}

fn network_words(rail: &str) -> &'static str {
    match rail.split_once('/') {
        Some((_, "bitcoin")) => "Bitcoin mainnet",
        Some((_, "ethereum")) => "Ethereum mainnet",
        _ => "not a mainnet network",
    }
}

/// Builds the unsigned body of a `kind` record for the journal `pin` names.
///
/// `fields` are `name=value` pairs (`block.hash` and `block.height` for a resolution's block);
/// `nonce` is the record's nonce. A `rail_paused` is an operator's pause.
///
/// # Errors
///
/// Fails for a pin that is not a mainnet journal, a rail that is not a mainnet rail, a number
/// field that is not a number, and a body its kind's grammar refuses.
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
    for (name, value) in fields {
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
        mainnet_rail(rail)?;
    }
    let request = Request {
        kind: kind.to_owned(),
        launch_hash: pin.launch_hash,
        generation: pin.generation,
        body: Value::Object(body),
    };
    unsigned_event(&request)?;
    Ok(request)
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
/// # Errors
///
/// Fails for a body the journal cannot sign.
pub fn message(request: &Request) -> Result<Vec<u8>, Error> {
    unsigned_event(request)?
        .mainnet_signed_message(request.launch_hash, request.generation)
        .map_err(|e| refuse(format!("{}: {e}", request.kind)))
}

/// Refuses a request that is not for the operator's own pinned journal: another launch hash,
/// another generation, a journal that is not mainnet, or a rail that is not a mainnet rail.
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
        mainnet_rail(rail)?;
    }
    Ok(())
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
/// that is not one of its operators; fails when the agent cannot sign.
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
    event(request)?
        .verify_mainnet_operators(&pin.operators, pin.launch_hash, pin.generation)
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
            "This makes {} a house address of {rail} ({net}) for {}: change and cancels go there.",
            field("address"),
            field("asset")
        ),
        "rail_paused" => format!(
            "This pauses the rail {rail} ({net}): no deposit is credited and no new withdrawal leaves until both operators resume it."
        ),
        "rail_resumed" => format!(
            "This resumes the rail {rail} ({net}): deposits are credited and withdrawals leave again."
        ),
        "rail_closing" => format!("This closes the rail {rail} ({net}) for good."),
        "attempt_resolved" => format!(
            "This resolves attempt {} of withdrawal {} as {} ({}) (occurrence {}), read at block {} ({}). Evidence: {}.",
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
            field("evidence")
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
        .add_root_certificate(
            reqwest::Certificate::from_pem(&read(&tls.ca)?)
                .map_err(|e| refuse(format!("the CA: {e}")))?,
        )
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

/// Checks the request with [`verify`] and posts it to its route on the operator listener at
/// `server`; returns the listener's answer.
///
/// # Errors
///
/// Fails before posting for a request [`verify`] refuses; fails when the listener refuses it.
pub async fn submit(
    request: &Request,
    pin: &Pin,
    server: &str,
    tls: &Tls,
) -> Result<String, Error> {
    verify(request, pin)?;
    https(server)?;
    let answer = client(tls)?
        .post(format!("{server}/operator/v1/pilot/{}", request.kind))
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
