use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::JournalError;
use crate::hash::RecordHash;
use crate::position::Generation;
use crate::record::{Record, parse_hex128};

/// A segment's object key: its generation and first sequence number, as
/// `<32 hex digits>/<20 decimal digits>`, so keys sort in journal order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SegmentKey {
    generation: Generation,
    first: u64,
}

impl SegmentKey {
    /// Makes a key.
    #[must_use]
    pub const fn new(generation: Generation, first: u64) -> Self {
        Self { generation, first }
    }

    /// The generation.
    #[must_use]
    pub const fn generation(self) -> Generation {
        self.generation
    }

    /// The first sequence number.
    #[must_use]
    pub const fn first(self) -> u64 {
        self.first
    }
}

impl fmt::Display for SegmentKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}/{:020}", self.generation.get(), self.first)
    }
}

impl FromStr for SegmentKey {
    type Err = JournalError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (generation, first) = s
            .split_once('/')
            .ok_or(JournalError::new("not a segment key", s))?;
        if first.len() != 20 || !first.bytes().all(|b| b.is_ascii_digit()) {
            return Err(JournalError::new("not a segment key", s));
        }
        Ok(Self {
            generation: Generation::new(parse_hex128(generation)?),
            first: first
                .parse()
                .map_err(|e| JournalError::new("not a segment key", e))?,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Trailer {
    segment: TrailerBody,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct TrailerBody {
    end_hash: String,
    first: u64,
    #[serde(rename = "gen")]
    generation: String,
    last: u64,
}

/// A run of consecutive records of one generation, as stored in the buckets (spec 1 Records 3
/// and 5).
///
/// Its bytes are each record's line, then a trailer line naming the generation, the first and
/// last sequence numbers and the hash at its end, each followed by a line break. The bytes
/// depend only on the records, so any writer cutting the same records makes the same object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    key: SegmentKey,
    last: u64,
    end_hash: RecordHash,
    bytes: Vec<u8>,
}

impl Segment {
    /// Cuts a segment from records of one generation with consecutive sequence numbers, each
    /// naming the one before as `prev`.
    ///
    /// # Errors
    ///
    /// Fails if `records` is empty, mixes generations, skips a number or breaks the chain.
    pub fn cut(records: &[Record]) -> Result<Self, JournalError> {
        Self::cut_while(records, &mut |_| true)?.ok_or(JournalError::new(
            "a segment cut was stopped",
            "no stop was asked",
        ))
    }

    /// [`Segment::cut`], asking `keep_going` before each record, with that record's index; the
    /// cut stops with `None` at the first record it refuses, so a caller can end a cut of many
    /// records part way, as a cancelled rebuild does.
    ///
    /// # Errors
    ///
    /// As [`Segment::cut`].
    pub fn cut_while(
        records: &[Record],
        keep_going: &mut dyn FnMut(usize) -> bool,
    ) -> Result<Option<Self>, JournalError> {
        let first = records
            .first()
            .ok_or(JournalError::new("an empty segment", "no records"))?;
        let mut bytes = Vec::new();
        let mut end_hash = first.prev;
        let mut expected = first.position;
        for (i, record) in records.iter().enumerate() {
            if !keep_going(i) {
                return Ok(None);
            }
            if i > 0 && record.starts_generation() {
                return Err(JournalError::new(
                    "a launch or recovery record is not first in its segment",
                    record.position,
                ));
            }
            if record.position != expected {
                return Err(JournalError::new(
                    "records not consecutive",
                    record.position,
                ));
            }
            if record.prev != end_hash {
                return Err(JournalError::new("records do not chain", record.position));
            }
            let line = record.to_line()?;
            end_hash = record.hash()?;
            bytes.extend_from_slice(line.as_bytes());
            bytes.push(b'\n');
            expected = crate::position::Position::new(
                expected.generation(),
                expected
                    .seq()
                    .checked_add(1)
                    .ok_or(JournalError::new("sequence number overflow", expected))?,
            );
        }
        let key = SegmentKey::new(first.position.generation(), first.position.seq());
        let last = expected.seq().saturating_sub(1);
        let trailer = trailer(key, last, end_hash)?;
        bytes.extend_from_slice(trailer.as_bytes());
        bytes.push(b'\n');
        Ok(Some(Self {
            key,
            last,
            end_hash,
            bytes,
        }))
    }

    /// Reads a stored segment and checks it: the key matches its first record, the records are
    /// consecutive, one generation, and chained inside the segment, and the trailer matches.
    /// The first record's link to the segment before is the walk's to check.
    ///
    /// # Errors
    ///
    /// Fails on any line or check that does not hold.
    pub fn parse(key: &SegmentKey, bytes: &[u8]) -> Result<Vec<Record>, JournalError> {
        let text = std::str::from_utf8(bytes).map_err(|e| JournalError::new("not UTF-8", e))?;
        let body = text
            .strip_suffix('\n')
            .ok_or(JournalError::new("no final line break", key))?;
        let mut lines: Vec<&str> = body.split('\n').collect();
        let trailer_line = lines
            .pop()
            .ok_or(JournalError::new("an empty segment", key))?;
        let records = lines
            .into_iter()
            .map(Record::parse_line)
            .collect::<Result<Vec<_>, _>>()?;
        let segment = Self::cut(&records)?;
        if segment.key != *key {
            return Err(JournalError::new(
                "key does not match the first record",
                key,
            ));
        }
        if segment.bytes != bytes {
            return Err(JournalError::new(
                "trailer does not match the records",
                trailer_line,
            ));
        }
        Ok(records)
    }

    /// The object key.
    #[must_use]
    pub const fn key(&self) -> SegmentKey {
        self.key
    }

    /// The first sequence number.
    #[must_use]
    pub const fn first(&self) -> u64 {
        self.key.first
    }

    /// The last sequence number.
    #[must_use]
    pub const fn last(&self) -> u64 {
        self.last
    }

    /// The hash of the last record.
    #[must_use]
    pub const fn end_hash(&self) -> RecordHash {
        self.end_hash
    }

    /// The bytes to store.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

fn trailer(key: SegmentKey, last: u64, end_hash: RecordHash) -> Result<String, JournalError> {
    let t = Trailer {
        segment: TrailerBody {
            end_hash: end_hash.to_string(),
            first: key.first,
            generation: format!("{:032x}", key.generation.get()),
            last,
        },
    };
    serde_json::to_string(&t).map_err(|e| JournalError::new("cannot encode", e))
}
