//! Bringing a restored journal database level with the archive (plan 1zp section 3.7).
//!
//! The archive is the journal's truth: every acknowledged record is in a segment before its
//! reply. A database restored from a backup may end before the archive's newest segment, and an
//! empty one holds nothing. [`catch_up`] appends the rows of every archived segment past the
//! database's last defined one, through the same append and segment definition the writer uses,
//! so the rows hash exactly as archived and each new segment's bytes must equal the object. It
//! never deletes a row.

use std::time::Duration;

use fbx_journal::{Checkpoint, Generation, Position, Segment, SegmentKey, UtcMicros};

use crate::archive::Archiver;
use crate::db::{JournalDb, WalkMark};
use crate::error::IoError;
use crate::reader::ArchiveReader;
use crate::store::SegmentStore;

/// How a journal database stands against the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    /// The database's last defined segment, if any.
    pub last_defined: Option<SegmentKey>,
    /// The database's last record, if any.
    pub tail: Option<Position>,
    /// The archived segments of the same generation after the last defined one, in order.
    pub archived_after: Vec<SegmentKey>,
}

/// The checkpoint and archived head bounding a completed recovery verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    /// The previous audit's verified checkpoint, or genesis when no audit has run.
    pub from: Option<Checkpoint>,
    /// The database tail reconciled with the archive.
    pub head: Checkpoint,
    /// The number of segments compared after the checkpoint.
    pub segments: u64,
}

/// Verifies the archived suffix of a stopped, caught-up journal from its durable walk mark.
/// The full background audit starts separately. The mark's progress stays unchanged here.
///
/// # Errors
///
/// Refuses a missing or mismatched head, an invalid checkpoint, a suffix over `max_records`,
/// a recorded breach, and database or storage failures. A breach found by the walk is latched.
pub async fn verify(
    db: &mut JournalDb,
    reader: &ArchiveReader,
    store: &SegmentStore,
    now: UtcMicros,
    max_records: u64,
) -> Result<Verification, IoError> {
    let from = db.walk_mark().await?.through;
    let archiver = Archiver::reconcile(db, store, now).await?;
    let head = archiver
        .acknowledged()
        .ok_or_else(|| IoError::chain_break("recovery verification requires an archived head"))?;
    if db.tail().await? != Some(head) {
        return Err(IoError::chain_break(
            "the journal is not level with the archive",
        ));
    }
    if let Some(mark) = from {
        let row = db.record_at(mark.position.seq()).await?;
        if !matches!(row, Some(row) if row.position == mark.position && row.hash()? == mark.hash) {
            return Err(IoError::chain_break(
                "the verified checkpoint differs from the journal",
            ));
        }
    }
    let start = from.map_or(0, |mark| mark.position.seq());
    if head.position.seq().saturating_sub(start) > max_records {
        return Err(IoError::chain_break(format!(
            "the verified checkpoint at {start} is more than the {max_records}-record bound behind the archived head"
        )));
    }
    let mut through = from;
    let mut segments = 0_u64;
    loop {
        let page = Archiver::walk_page(reader, store, through, Some(head), now);
        tokio::pin!(page);
        let page = loop {
            match tokio::time::timeout(Duration::from_secs(1), &mut page).await {
                Ok(page) => break page?,
                Err(_elapsed) => db.renew().await?,
            }
        };
        if let Some(breach) = page.breach {
            let error = breach.to_error();
            db.note_walk(&WalkMark {
                through: from,
                breach: Some(breach),
            })
            .await?;
            return Err(error);
        }
        segments = segments.saturating_add(page.checked);
        through = page.through;
        if page.done {
            if through != Some(head) {
                return Err(IoError::chain_break(
                    "the recovery walk did not reach the archived head",
                ));
            }
            return Ok(Verification {
                from,
                head,
                segments,
            });
        }
    }
}

/// Compares the database with the archive.
///
/// It reads the database's last defined segment, its last record and the segments the bucket
/// holds after that segment in its generation. With no segment defined, `generation` names the
/// archive to read, from its first key.
///
/// # Errors
///
/// Fails when the database has no segment and no generation is named, and on a database or
/// storage error.
pub async fn compare(
    db: &JournalDb,
    store: &SegmentStore,
    generation: Option<Generation>,
) -> Result<Comparison, IoError> {
    let last_defined = db.tail_segments().await?.first().copied();
    let tail = db.tail().await?.map(|c| c.position);
    let archived_after = if let Some(last) = last_defined {
        store.all_after(last.generation(), Some(last)).await?
    } else {
        let generation = generation.ok_or_else(|| {
            IoError::chain_break(
                "this journal has no defined segment: name the archive's generation to rebuild \
                 it from",
            )
        })?;
        store.all_after(generation, None).await?
    };
    Ok(Comparison {
        last_defined,
        tail,
        archived_after,
    })
}

/// Appends every archived segment after the database's last defined one and defines it,
/// renewing the lease before each, and returns the keys it added.
///
/// Each object must parse as the segment at its key, start right after the database's last
/// record or agree with the rows the database already holds past its last defined segment, and
/// give back its own bytes once defined.
///
/// # Errors
///
/// Fails, appending nothing further, on an object that is not the next segment of this chain,
/// rows that disagree with it, a lost lease, and a database or storage error.
pub async fn catch_up(
    db: &mut JournalDb,
    store: &SegmentStore,
    generation: Option<Generation>,
) -> Result<Vec<SegmentKey>, IoError> {
    let comparison = compare(db, store, generation).await?;
    let mut added = Vec::with_capacity(comparison.archived_after.len());
    for key in comparison.archived_after {
        db.renew().await?;
        let bytes = store
            .get(key)
            .await?
            .ok_or_else(|| IoError::chain_break(format!("segment {key} was listed but is gone")))?;
        let records = Segment::parse(&key, &bytes)
            .map_err(|e| IoError::chain_break(format!("segment {key} does not parse: {e}")))?;
        let (Some(first), Some(last)) = (records.first(), records.last()) else {
            return Err(IoError::chain_break(format!("segment {key} is empty")));
        };
        let defined_through = db.last_defined().await?;
        if first.position.seq() != defined_through.saturating_add(1) {
            return Err(IoError::chain_break(format!(
                "segment {key} starts at {}, not right after the last defined record {}",
                first.position.seq(),
                defined_through
            )));
        }
        let held = db.tail().await?.map_or(0, |c| c.position.seq());
        let mut fresh = Vec::new();
        for record in &records {
            if record.position.seq() <= held {
                let row = db.record_at(record.position.seq()).await?;
                let same = match &row {
                    Some(row) => row.hash()? == record.hash()?,
                    None => false,
                };
                if !same {
                    return Err(IoError::chain_break(format!(
                        "the database's record {} differs from segment {key}'s",
                        record.position.seq()
                    )));
                }
            } else {
                fresh.push(record.clone());
            }
        }
        if !fresh.is_empty() {
            db.append(&fresh).await?;
        }
        let defined = db
            .define_segment(first.position.seq(), last.position.seq())
            .await?;
        if defined.bytes() != bytes.as_slice() {
            return Err(IoError::chain_break(format!(
                "segment {key} defined from the appended rows differs from the archived object"
            )));
        }
        added.push(key);
    }
    Ok(added)
}
