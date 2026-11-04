use fbx_core::AccountId;

use crate::error::JournalError;
use crate::hash::{Checkpoint, RecordHash};
use crate::position::{Generation, Position, UtcMicros};
use crate::record::{Body, Record};
use crate::segment::SegmentKey;

/// The writer's end of the journal: it numbers and chains each new record.
///
/// It holds no records, only the head, so the caller decides where records go.
#[derive(Debug, Clone)]
pub struct Chain {
    head: Checkpoint,
}

impl Chain {
    /// Starts the first generation with its launch record at sequence number 1.
    ///
    /// # Errors
    ///
    /// Fails if the record cannot be encoded.
    pub fn launch(
        generation: Generation,
        time: UtcMicros,
        rule_version: u32,
    ) -> Result<(Self, Record), JournalError> {
        let mut chain = Self {
            head: Checkpoint::before_launch(generation),
        };
        let record = chain.push(time, None, Body::Launch { rule_version })?;
        Ok((chain, record))
    }

    /// Starts a new generation after a primary-region recovery (spec 1 Records 3).
    ///
    /// Its first record is the recovery record, at the sequence number after `parent` and
    /// chained from `parent`'s hash.
    ///
    /// # Errors
    ///
    /// Fails if the record cannot be encoded or the sequence number would overflow.
    pub fn recover(
        generation: Generation,
        parent: Checkpoint,
        orphaned: Vec<SegmentKey>,
        time: UtcMicros,
    ) -> Result<(Self, Record), JournalError> {
        if generation == parent.position.generation() {
            return Err(JournalError::new(
                "a recovery must start a new generation",
                parent.position,
            ));
        }
        let mut chain = Self {
            head: Checkpoint::new(
                Position::new(generation, parent.position.seq()),
                parent.hash,
            ),
        };
        let record = chain.push(time, None, Body::RegionLossRecovery { parent, orphaned })?;
        Ok((chain, record))
    }

    /// Writes the next record and moves the head to it.
    ///
    /// # Errors
    ///
    /// Fails if `body` is a launch or recovery, which only [`Chain::launch`] and
    /// [`Chain::recover`] write, if the record cannot be encoded, or if the sequence number
    /// would overflow; the head does not move.
    pub fn append(
        &mut self,
        time: UtcMicros,
        account: Option<AccountId>,
        body: Body,
    ) -> Result<Record, JournalError> {
        if matches!(body, Body::Launch { .. } | Body::RegionLossRecovery { .. }) {
            return Err(JournalError::new(
                "launch and recovery records come only from their constructors",
                self.head.position,
            ));
        }
        self.push(time, account, body)
    }

    fn push(
        &mut self,
        time: UtcMicros,
        account: Option<AccountId>,
        body: Body,
    ) -> Result<Record, JournalError> {
        let seq = self
            .head
            .position
            .seq()
            .checked_add(1)
            .ok_or(JournalError::new(
                "sequence number overflow",
                self.head.position,
            ))?;
        let record = Record {
            position: Position::new(self.head.position.generation(), seq),
            time,
            account,
            prev: self.head.hash,
            body,
        };
        let hash = record.hash()?;
        self.head = Checkpoint::new(record.position, hash);
        Ok(record)
    }

    /// Continues a journal whose last record is `head`, as a restarted writer does.
    #[must_use]
    pub const fn resume(head: Checkpoint) -> Self {
        Self { head }
    }

    /// The last record written: its position and hash.
    #[must_use]
    pub const fn head(&self) -> Checkpoint {
        self.head
    }

    /// The hash the next record will name as its previous one.
    #[must_use]
    pub const fn prev(&self) -> RecordHash {
        self.head.hash
    }
}
