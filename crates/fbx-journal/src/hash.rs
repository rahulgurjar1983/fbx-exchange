use std::fmt;
use std::str::FromStr;

use crate::error::JournalError;
use crate::position::Position;

/// The SHA-256 hash of a record's line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RecordHash([u8; 32]);

impl RecordHash {
    /// The hash a launch record names as its previous one.
    pub const ZERO: Self = Self([0; 32]);

    /// Wraps 32 bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for RecordHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl FromStr for RecordHash {
    type Err = JournalError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_hex32(s).map(Self)
    }
}

pub(crate) fn parse_hex32(s: &str) -> Result<[u8; 32], JournalError> {
    if s.len() != 64 || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(JournalError::new("not 64 lowercase hex digits", s));
    }
    let mut out = [0; 32];
    for (byte, pair) in out.iter_mut().zip(s.as_bytes().chunks(2)) {
        let text = std::str::from_utf8(pair).map_err(|e| JournalError::new("not hex", e))?;
        *byte = u8::from_str_radix(text, 16).map_err(|e| JournalError::new("not hex", e))?;
    }
    Ok(out)
}

/// A journal position and the hash of the record there.
///
/// A walk starts from a checkpoint; recovery names its parent by one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Checkpoint {
    /// The position.
    pub position: Position,
    /// The hash of the record at that position.
    pub hash: RecordHash,
}

impl Checkpoint {
    /// Makes a checkpoint.
    #[must_use]
    pub const fn new(position: Position, hash: RecordHash) -> Self {
        Self { position, hash }
    }

    /// The point just before a generation's launch record: sequence number 0 and the zero
    /// hash. A walk from here reads the launch record first.
    #[must_use]
    pub const fn before_launch(generation: crate::position::Generation) -> Self {
        Self {
            position: Position::new(generation, 0),
            hash: RecordHash::ZERO,
        }
    }
}
