use fbx_journal::{Checkpoint, Generation, Position, RecordHash, UtcMicros};

/// A verifier's checkpoint of the backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupPosition {
    /// The backup bucket.
    pub bucket: String,
    /// The journal position and record hash.
    pub checkpoint: Checkpoint,
    /// The trusted time at which the run was verified.
    pub verified_at: UtcMicros,
}

/// The last accepted verifier checkpoint.
#[derive(Debug)]
pub struct VerifiedRun {
    bucket: String,
    held: Option<BackupPosition>,
}

impl VerifiedRun {
    /// Starts without a checkpoint for the configured backup bucket.
    #[must_use]
    pub const fn new(bucket: String) -> Self {
        Self { bucket, held: None }
    }

    /// Accepts a checkpoint only if the supplied journal lookup confirms its record.
    pub fn accept(
        &mut self,
        candidate: BackupPosition,
        active: Generation,
        now: Option<UtcMicros>,
        record_hash: impl FnOnce(u64) -> Option<RecordHash>,
    ) -> bool {
        self.discard_old_generation(active);
        let checkpoint = candidate.checkpoint;
        if candidate.bucket != self.bucket
            || checkpoint.position.generation() != active
            || now.is_none_or(|time| candidate.verified_at > time)
            || self.held.as_ref().is_some_and(|held| {
                checkpoint.position.seq() < held.checkpoint.position.seq()
                    || (checkpoint.position.seq() == held.checkpoint.position.seq()
                        && checkpoint.hash != held.checkpoint.hash)
            })
            || record_hash(checkpoint.position.seq()) != Some(checkpoint.hash)
        {
            return false;
        }
        self.held = Some(candidate);
        true
    }

    /// Returns the held checkpoint, discarding it after a generation change.
    pub fn position(&mut self, active: Generation) -> Option<&BackupPosition> {
        self.discard_old_generation(active);
        self.held.as_ref()
    }

    /// Checks a record against the current checkpoint and trusted time.
    pub fn inside(&mut self, record: Position, active: Generation, now: Option<UtcMicros>) -> bool {
        self.discard_old_generation(active);
        let Some(now) = now else {
            return false;
        };
        self.position(active).is_some_and(|held| {
            record.seq() <= held.checkpoint.position.seq()
                && now
                    .get()
                    .checked_sub(held.verified_at.get())
                    .is_some_and(|age| {
                        u128::from(age) <= fbx_budget::VERIFIED_RUN_MAX_AGE.as_micros()
                    })
        })
    }

    fn discard_old_generation(&mut self, active: Generation) {
        if self
            .held
            .as_ref()
            .is_some_and(|held| held.checkpoint.position.generation() != active)
        {
            self.held = None;
        }
    }
}
