use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use fbx_journal::{Checkpoint as JournalCheckpoint, Generation, Position, RecordHash, SegmentKey};
use serde::{Deserialize, Serialize};

use crate::error::VerifierError;

/// The end of a segment the verifier has checked against its definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentEnd {
    /// The segment's key: its record generation and first sequence number.
    pub key: SegmentKey,
    /// The last record's sequence number.
    pub last_seq: u64,
    /// The hash of the record at `last_seq`.
    pub hash: RecordHash,
}

/// The verifier's checkpoint file (spec 1n section 2).
///
/// It is bound to the backup bucket's identity, the launch record's hash and the active
/// generation. A missing, unreadable or mismatched file makes the verifier walk again from
/// launch; there is no checkpoint until the segment holding launch has been verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    /// The backup bucket this checkpoint was made against.
    pub bucket: String,
    /// The launch record: sequence number 1 and its hash.
    pub launch: JournalCheckpoint,
    /// The active generation when the checkpoint was written.
    pub generation: Generation,
    /// The rails in force at the last verified segment.
    pub rails: Option<Vec<String>>,
    /// The latest snapshot encoding the verified chain held.
    pub snapshot: Option<u32>,
    /// The last verified segment's end.
    pub last: SegmentEnd,
}

impl Checkpoint {
    /// Reads a checkpoint, or `None` if the file is missing, unreadable or not a checkpoint.
    #[must_use]
    pub fn read(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        let stored: Stored = serde_json::from_slice(&bytes).ok()?;
        Self::from_stored(stored)
    }

    /// Writes the checkpoint: a file written beside `path`, its own bytes synced, then renamed
    /// over `path`, then its directory synced.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be encoded, created, written, synced, renamed or its directory
    /// cannot be synced.
    pub fn write(&self, path: &Path) -> Result<(), VerifierError> {
        let bytes = serde_json::to_vec(&self.to_stored()).map_err(VerifierError::checkpoint)?;
        let temp = temp_path(path);
        let mut file = File::create(&temp).map_err(VerifierError::checkpoint)?;
        file.write_all(&bytes).map_err(VerifierError::checkpoint)?;
        file.sync_all().map_err(VerifierError::checkpoint)?;
        drop(file);
        std::fs::rename(&temp, path).map_err(VerifierError::checkpoint)?;
        let directory = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        File::open(directory)
            .map_err(VerifierError::checkpoint)?
            .sync_all()
            .map_err(VerifierError::checkpoint)
    }

    fn to_stored(&self) -> Stored {
        Stored {
            rails: self.rails.clone(),
            snapshot: self.snapshot,
            bucket: self.bucket.clone(),
            launch_generation: hex128(self.launch.position.generation()),
            launch_hash: self.launch.hash.to_string(),
            generation: hex128(self.generation),
            last_generation: hex128(self.last.key.generation()),
            last_first: self.last.key.first(),
            last_seq: self.last.last_seq,
            last_hash: self.last.hash.to_string(),
        }
    }

    fn from_stored(stored: Stored) -> Option<Self> {
        if stored.bucket.is_empty() || stored.last_first == 0 || stored.last_seq < stored.last_first
        {
            return None;
        }
        let launch_generation = parse_generation(&stored.launch_generation)?;
        let launch_hash = RecordHash::from_str(&stored.launch_hash).ok()?;
        let generation = parse_generation(&stored.generation)?;
        let last_generation = parse_generation(&stored.last_generation)?;
        let last_hash = RecordHash::from_str(&stored.last_hash).ok()?;
        Some(Self {
            rails: stored.rails,
            snapshot: stored.snapshot,
            bucket: stored.bucket,
            launch: JournalCheckpoint::new(Position::new(launch_generation, 1), launch_hash),
            generation,
            last: SegmentEnd {
                key: SegmentKey::new(last_generation, stored.last_first),
                last_seq: stored.last_seq,
                hash: last_hash,
            },
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    #[serde(default)]
    rails: Option<Vec<String>>,
    #[serde(default)]
    snapshot: Option<u32>,
    bucket: String,
    launch_generation: String,
    launch_hash: String,
    generation: String,
    last_generation: String,
    last_first: u64,
    last_seq: u64,
    last_hash: String,
}

fn hex128(generation: Generation) -> String {
    format!("{:032x}", generation.get())
}

fn parse_generation(text: &str) -> Option<Generation> {
    if text.len() != 32 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    u128::from_str_radix(text, 16).ok().map(Generation::new)
}

fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".tmp");
    PathBuf::from(name)
}
