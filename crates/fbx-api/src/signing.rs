//! Signed requests (spec 1 part 2, "Signing a request").

use std::collections::BTreeSet;
use std::fmt;
use std::fmt::Write as _;
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

const MAX_NONCE: u64 = (1 << 53) - 1;

/// The signing headers of a request, as sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Headers {
    /// `FBX-Key`: the key id, 32 lowercase hex.
    pub key: String,
    /// `FBX-Generation`: the newest generation the client knows, 32 lowercase hex.
    pub generation: String,
    /// `FBX-Timestamp`: Unix milliseconds, decimal.
    pub timestamp: String,
    /// `FBX-Nonce`: decimal, 1 to 2^53 − 1.
    pub nonce: String,
    /// `FBX-Signature`: 64 lowercase hex.
    pub signature: String,
}

/// A request whose signature checked out, before admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signed {
    /// The key id.
    pub key: [u8; 16],
    /// The nonce, which admission must find above the key's last one.
    pub nonce: u64,
}

/// Why a signed request was refused before admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignError {
    /// The target breaks the grammar (400 `target`).
    Target,
    /// A header is missing, repeated or malformed (401 `header`).
    Header,
    /// The request was signed for a generation that is not the newest (401 `generation`).
    Generation,
    /// The timestamp is more than 5 seconds from the server's clock (401 `timestamp`).
    Timestamp,
    /// The signature does not match (401 `signature`).
    Signature,
}

impl SignError {
    /// The published error code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Target => "target",
            Self::Header => "header",
            Self::Generation => "generation",
            Self::Timestamp => "timestamp",
            Self::Signature => "signature",
        }
    }
}

impl fmt::Display for SignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for SignError {}

/// The bytes that are signed: the generation, timestamp, nonce, method, target and the hex
/// SHA-256 of the body, joined by line feeds.
#[must_use]
pub fn message(
    generation: &str,
    timestamp: &str,
    nonce: &str,
    method: &str,
    target: &str,
    body: &[u8],
) -> Vec<u8> {
    [
        generation,
        timestamp,
        nonce,
        method,
        target,
        &hex(&Sha256::digest(body)),
    ]
    .join("\n")
    .into_bytes()
}

/// Signs a request as a client does.
#[must_use]
pub fn sign(
    secret: &[u8; 32],
    generation: &str,
    timestamp: u64,
    nonce: u64,
    method: &str,
    target: &str,
    body: &[u8],
) -> String {
    let m = message(
        generation,
        &timestamp.to_string(),
        &nonce.to_string(),
        method,
        target,
        body,
    );
    hex(&mac(secret, &m).finalize().into_bytes())
}

/// Checks a request's target, headers, generation, timestamp and signature, in that order,
/// against the key's `secret`, the newest `generation` and the server's clock `now_millis`.
///
/// # Errors
///
/// Returns the first refusal that applies.
pub fn verify(
    headers: &Headers,
    secret: &[u8; 32],
    generation: &str,
    method: &str,
    target: &str,
    body: &[u8],
    now_millis: u64,
) -> Result<Signed, SignError> {
    if !target_ok(target) {
        return Err(SignError::Target);
    }
    let key = precheck(headers, generation, now_millis)?;
    let nonce = nonce(&headers.nonce).ok_or(SignError::Header)?;
    let signature = hex32(&headers.signature).ok_or(SignError::Header)?;
    let m = message(
        &headers.generation,
        &headers.timestamp,
        &headers.nonce,
        method,
        target,
        body,
    );
    mac(secret, &m)
        .verify_slice(&signature)
        .map_err(|_e| SignError::Signature)?;
    Ok(Signed { key, nonce })
}

/// Checks the headers' form, the generation and the timestamp, in that order, before the key
/// is looked up, and returns the key id.
///
/// # Errors
///
/// Returns the first refusal that applies.
pub fn precheck(
    headers: &Headers,
    generation: &str,
    now_millis: u64,
) -> Result<[u8; 16], SignError> {
    let key = hex16(&headers.key).ok_or(SignError::Header)?;
    hex16(&headers.generation).ok_or(SignError::Header)?;
    let timestamp = decimal(&headers.timestamp).ok_or(SignError::Header)?;
    nonce(&headers.nonce).ok_or(SignError::Header)?;
    hex32(&headers.signature).ok_or(SignError::Header)?;
    if headers.generation != generation {
        return Err(SignError::Generation);
    }
    if Duration::from_millis(timestamp.abs_diff(now_millis)) > fbx_budget::SIGNED_REQUEST_WINDOW {
        return Err(SignError::Timestamp);
    }
    Ok(key)
}

fn nonce(s: &str) -> Option<u64> {
    decimal(s).filter(|n| (1..=MAX_NONCE).contains(n))
}

pub(crate) fn csrf_mac(key: &[u8; 32], session: &[u8]) -> Hmac<Sha256> {
    mac(key, session)
}

fn mac(secret: &[u8; 32], message: &[u8]) -> Hmac<Sha256> {
    let mut m =
        <Hmac<Sha256> as KeyInit>::new_from_slice(secret).expect("HMAC takes a key of any length");
    m.update(message);
    m
}

/// Whether `target` is in the grammar: `/v1/` and lowercase path bytes, then an optional
/// query of `key=value` pairs with no key twice and nothing percent-encoded.
#[must_use]
pub fn target_ok(target: &str) -> bool {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let path_ok = path.strip_prefix("/v1/").is_some_and(|rest| {
        rest.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"/_-".contains(&b))
            && !rest.split('/').any(|s| s == "." || s == "..")
    });
    if !path_ok {
        return false;
    }
    if !target.contains('?') {
        return true;
    }
    let mut keys = BTreeSet::new();
    query.split('&').all(|pair| {
        pair.split_once('=').is_some_and(|(k, v)| {
            !k.is_empty()
                && k.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                && keys.insert(k)
        })
    })
}

fn decimal(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0'))
    {
        return None;
    }
    s.parse().ok()
}

fn lower_hex(s: &str, len: usize) -> Option<Vec<u8>> {
    if s.len() != len.checked_mul(2)?
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    (0..len)
        .map(|i| {
            let at = i.checked_mul(2)?;
            u8::from_str_radix(s.get(at..at.checked_add(2)?)?, 16).ok()
        })
        .collect()
}

fn hex16(s: &str) -> Option<[u8; 16]> {
    lower_hex(s, 16)?.try_into().ok()
}

fn hex32(s: &str) -> Option<[u8; 32]> {
    lower_hex(s, 32)?.try_into().ok()
}

/// Lowercase hex of `bytes`.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}
