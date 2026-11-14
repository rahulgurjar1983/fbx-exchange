use std::fmt;

/// The random 128-bit id of a journal generation (spec 1 Records 2).
///
/// A generation starts at launch or at a primary-region recovery and is never reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct Generation(u128);

impl Generation {
    /// Wraps a raw generation id.
    #[must_use]
    pub const fn new(id: u128) -> Self {
        Self(id)
    }

    /// Returns the raw generation id.
    #[must_use]
    pub const fn get(self) -> u128 {
        self.0
    }
}

/// A journal position: a generation and a sequence number.
///
/// Batch ids and transaction ids are positions. Along the active chain the sequence number
/// alone orders positions, because a new generation continues its parent's numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Position {
    generation: Generation,
    seq: u64,
}

impl Position {
    /// The length of [`Position::to_bytes`].
    pub const LEN: usize = 24;

    /// Makes a position.
    #[must_use]
    pub const fn new(generation: Generation, seq: u64) -> Self {
        Self { generation, seq }
    }

    /// The generation.
    #[must_use]
    pub const fn generation(self) -> Generation {
        self.generation
    }

    /// The sequence number.
    #[must_use]
    pub const fn seq(self) -> u64 {
        self.seq
    }

    /// The 24-byte encoding: the generation, then the sequence number, both big-endian.
    #[must_use]
    pub fn to_bytes(self) -> [u8; Self::LEN] {
        let mut out = [0; Self::LEN];
        let (generation, seq) = out.split_at_mut(16);
        generation.copy_from_slice(&self.generation.0.to_be_bytes());
        seq.copy_from_slice(&self.seq.to_be_bytes());
        out
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}:{}", self.generation.0, self.seq)
    }
}

/// A UTC time in microseconds since 1970-01-01T00:00:00Z.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct UtcMicros(u64);

impl UtcMicros {
    /// Wraps a count of microseconds since the Unix epoch.
    #[must_use]
    pub const fn new(micros: u64) -> Self {
        Self(micros)
    }

    /// Parses the canonical record timestamp.
    ///
    /// # Errors
    ///
    /// Fails if the timestamp is not a canonical UTC record time.
    pub fn parse(value: &str) -> Result<Self, crate::JournalError> {
        crate::record::parse_time(value)
    }

    /// Returns the count of microseconds since the Unix epoch.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}
