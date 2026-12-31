use fbx_core::AccountId;

use crate::custody::{Custody, Opening};
use crate::error::JournalError;
use crate::hash::{Checkpoint, RecordHash};
use crate::kinds::{SNAPSHOT_FORMAT_2, SNAPSHOT_FORMAT_5};
use crate::position::{Generation, Position, UtcMicros};
use crate::record::{Body, Record, RecordFormat};
use crate::segment::SegmentKey;

/// The writer's end of the journal: it numbers and chains each new record.
///
/// It holds no records, only the head, so the caller decides where records go.
#[derive(Debug, Clone)]
pub struct Chain {
    head: Checkpoint,
    format: RecordFormat,
    snapshot: Option<u32>,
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
            format: RecordFormat::One,
            snapshot: None,
        };
        let record = chain.push(
            time,
            None,
            Body::Launch {
                rule_version,
                custody: None,
            },
        )?;
        Ok((chain, record))
    }

    /// Starts the first generation of a format-2 journal with its launch record at sequence
    /// number 1, carrying the generation's rails and operator keys (record format 2, section 1).
    ///
    /// # Errors
    ///
    /// Fails if the record cannot be encoded.
    pub fn launch_format_2(
        generation: Generation,
        time: UtcMicros,
        rule_version: u32,
        custody: Custody,
    ) -> Result<(Self, Record), JournalError> {
        let mut chain = Self {
            head: Checkpoint::before_launch(generation),
            format: RecordFormat::Two,
            snapshot: None,
        };
        let record = chain.push(
            time,
            None,
            Body::Launch {
                rule_version,
                custody: Some(custody),
            },
        )?;
        Ok((chain, record))
    }

    /// Moves a format-1 journal to record format 2: a new generation whose first record is the
    /// `format_upgrade`, chained from this chain's head (record format 2, section 1).
    ///
    /// # Errors
    ///
    /// Fails if this chain is not record format 1, if `generation` is this chain's, or if the
    /// record cannot be encoded or the sequence number would overflow.
    pub fn upgrade(
        &self,
        generation: Generation,
        time: UtcMicros,
        custody: Custody,
    ) -> Result<(Self, Record), JournalError> {
        self.upgrade_with(generation, time, custody, Opening::default())
    }

    /// As [`Chain::upgrade`], the record stating `opening`, B and F per asset at the parent
    /// (record format 2, sections 3 and 4).
    ///
    /// # Errors
    ///
    /// As [`Chain::upgrade`].
    pub fn upgrade_with(
        &self,
        generation: Generation,
        time: UtcMicros,
        custody: Custody,
        opening: Opening,
    ) -> Result<(Self, Record), JournalError> {
        if self.format != RecordFormat::One {
            return Err(JournalError::new(
                "only a format-1 journal upgrades to format 2",
                self.head.position,
            ));
        }
        if generation == self.head.position.generation() {
            return Err(JournalError::new(
                "an upgrade must start a new generation",
                self.head.position,
            ));
        }
        if custody
            .rails()
            .iter()
            .any(|rail| crate::MAINNET_RAILS.contains(&rail.id.as_str()))
        {
            return Err(JournalError::new(
                "a format_upgrade names a mainnet rail",
                self.head.position,
            ));
        }
        let parent = self.head;
        let mut chain = Self {
            head: Checkpoint::new(
                Position::new(generation, parent.position.seq()),
                parent.hash,
            ),
            format: RecordFormat::Two,
            snapshot: self.snapshot,
        };
        let record = chain.push(
            time,
            None,
            Body::FormatUpgrade {
                parent,
                from_format: RecordFormat::One.number(),
                custody,
                rule_version: crate::record::RULE_VERSION_2,
                opening,
            },
        )?;
        Ok((chain, record))
    }

    /// Builds the format-3 generation that will carry more spot books.
    ///
    /// The caller must verify rail-free faucet terms at the parent before using the generation.
    ///
    /// # Errors
    ///
    /// Fails unless the parent is format 2 and the new generation is distinct and encodable.
    pub fn upgrade_spot(
        &self,
        generation: Generation,
        time: UtcMicros,
    ) -> Result<(Self, Record), JournalError> {
        let parent = self.head;
        if self.format != RecordFormat::Two || parent.position.generation() == generation {
            return Err(JournalError::new(
                "a spot upgrade needs a new generation and a format-2 parent",
                parent.position,
            ));
        }
        let mut chain = Self {
            head: Checkpoint::new(
                Position::new(generation, parent.position.seq()),
                parent.hash,
            ),
            format: RecordFormat::Three,
            snapshot: self.snapshot,
        };
        let record = chain.push(time, None, Body::SpotUpgrade { parent })?;
        Ok((chain, record))
    }

    /// Starts format 3 from this format-2 head and pins the already opened settlement account.
    ///
    /// # Errors
    ///
    /// Fails if the generation does not change, the inherited terms do not allow the pilot,
    /// or the upgrade record cannot be encoded.
    pub fn upgrade_options(
        &self,
        generation: Generation,
        time: UtcMicros,
        terms: &Custody,
        settlement_house: AccountId,
    ) -> Result<(Self, Record), JournalError> {
        if self.format != RecordFormat::Two
            || generation == self.head.position.generation()
            || !terms.rails().is_empty()
            || !terms
                .faucet_assets()
                .is_some_and(|assets| assets.contains(&crate::Asset::Usdt))
            || settlement_house.get().to_be_bytes()[0] == 0xff
        {
            return Err(JournalError::new(
                "record format 3 requires a new generation, rail-free USDT faucet terms and a trading settlement account",
                self.head.position,
            ));
        }
        let parent = self.head;
        let mut chain = Self {
            head: Checkpoint::new(
                Position::new(generation, parent.position.seq()),
                parent.hash,
            ),
            format: RecordFormat::Three,
            snapshot: self.snapshot,
        };
        let record = chain.push(
            time,
            None,
            Body::OptionsUpgrade {
                parent,
                settlement_house,
            },
        )?;
        Ok((chain, record))
    }

    /// Starts a new generation after a primary-region recovery (spec 1 Records 3).
    ///
    /// Its first record is the recovery record, at the sequence number after `parent` and
    /// chained from `parent`'s hash, in `format`, the record format of `parent`'s generation.
    /// `snapshot` is the latest snapshot encoding the chain held at `parent`; a recovery cut
    /// before the switch passes `None`.
    ///
    /// # Errors
    ///
    /// Fails if the record cannot be encoded or the sequence number would overflow.
    pub fn recover(
        generation: Generation,
        parent: Checkpoint,
        format: RecordFormat,
        orphaned: Vec<SegmentKey>,
        time: UtcMicros,
        snapshot: Option<u32>,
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
            format,
            snapshot,
        };
        let record = chain.push(time, None, Body::RegionLossRecovery { parent, orphaned })?;
        Ok((chain, record))
    }

    /// Writes the next record and moves the head to it.
    ///
    /// # Errors
    ///
    /// Fails if `body` is a launch, recovery or upgrade, which only [`Chain::launch`],
    /// [`Chain::launch_format_2`], [`Chain::recover`] and [`Chain::upgrade`] write, if the record cannot be encoded, or if the sequence number
    /// would overflow; the head does not move.
    pub fn append(
        &mut self,
        time: UtcMicros,
        account: Option<AccountId>,
        body: Body,
    ) -> Result<Record, JournalError> {
        if matches!(
            body,
            Body::Launch { .. }
                | Body::RegionLossRecovery { .. }
                | Body::FormatUpgrade { .. }
                | Body::OptionsUpgrade { .. }
                | Body::SpotUpgrade { .. }
        ) {
            return Err(JournalError::new(
                "launch, recovery and upgrade records come only from their constructors",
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
        if let Body::Snapshot {
            format: encoding, ..
        } = &body
            && self.snapshot == Some(SNAPSHOT_FORMAT_5)
            && *encoding == SNAPSHOT_FORMAT_2
        {
            return Err(JournalError::new(
                "a snapshot encoding older than one already used",
                *encoding,
            ));
        }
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
            format: self.format,
            time,
            account,
            prev: self.head.hash,
            body,
        };
        let hash = record.hash()?;
        if let Body::Snapshot {
            format: encoding, ..
        } = &record.body
        {
            self.snapshot = Some(self.snapshot.map_or(*encoding, |seen| seen.max(*encoding)));
        }
        self.head = Checkpoint::new(record.position, hash);
        Ok(record)
    }

    /// Continues a journal whose last record is `head`, in its generation's record `format`,
    /// as a restarted writer does, holding the snapshot encoding `snapshot` the chain had at
    /// `head`.
    #[must_use]
    pub const fn resume(head: Checkpoint, format: RecordFormat, snapshot: Option<u32>) -> Self {
        Self {
            head,
            format,
            snapshot,
        }
    }

    /// The latest snapshot encoding this chain holds, or `None` before its first snapshot.
    #[must_use]
    pub const fn snapshot_encoding(&self) -> Option<u32> {
        self.snapshot
    }

    /// The record format the chain writes.
    #[must_use]
    pub const fn format(&self) -> RecordFormat {
        self.format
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
