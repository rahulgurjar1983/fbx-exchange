use fbx_journal::{Checkpoint, Position, Segment, SegmentKey};

/// Where [`Archiver::step_until`] stopped: the segment its `stops` asked for, just put.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped {
    /// The segment's key.
    pub key: SegmentKey,
    /// Its last record.
    pub last: Position,
}

use crate::db::JournalDb;
use crate::error::IoError;
use crate::store::SegmentStore;

/// The writer's archive loop (spec 1 Records 3).
///
/// It defines segments under the lease and puts them in the primary bucket, in order, so the
/// acknowledged records are exactly the unbroken run of segments in the bucket.
#[derive(Debug, Clone)]
pub struct Archiver {
    acknowledged: Option<Checkpoint>,
}

impl Archiver {
    /// Starts from what the bucket already holds: the unbroken run of defined segments whose
    /// objects are present with the bytes their rows give. Before every statement and get it
    /// checks the lease `db` holds at a tenth of its length (fbx-exchange spec 2), so no gap
    /// between renewals holds more than one of them.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_integrity_breach`] if a defined segment's key holds other
    /// bytes, with [`IoError::is_fenced`] if the lease is lost, and on a database or storage
    /// error.
    pub async fn reconcile(db: &mut JournalDb, store: &SegmentStore) -> Result<Self, IoError> {
        let mut walk = Walk::default();
        unit(db).await?;
        for key in db.segments().await? {
            walk.check(db, store, key).await?;
        }
        Ok(Self {
            acknowledged: walk.acknowledged,
        })
    }

    /// The last acknowledged record: the end of the unbroken run in the bucket.
    #[must_use]
    pub const fn acknowledged(&self) -> Option<Checkpoint> {
        self.acknowledged
    }

    /// Puts every defined segment not yet in the bucket, then defines and puts the records
    /// after the last defined one, bounded by generation and size, and returns the new acknowledged
    /// point. A put
    /// that fails is retried with the same bytes on the next step; no later segment is put
    /// before it.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_fenced`] if the lease is lost, with
    /// [`IoError::is_integrity_breach`] if a key holds other bytes, and on a database or
    /// storage error.
    pub async fn step(
        &mut self,
        db: &mut JournalDb,
        store: &SegmentStore,
    ) -> Result<Option<Checkpoint>, IoError> {
        self.step_noting(db, store, &mut |_| {}).await
    }

    /// [`Archiver::step`], calling `acked` with the last sequence each put brings into the
    /// unbroken run, as soon as that put succeeds.
    ///
    /// # Errors
    ///
    /// As [`Archiver::step`].
    pub async fn step_noting(
        &mut self,
        db: &mut JournalDb,
        store: &SegmentStore,
        acked: &mut (dyn FnMut(u64) + Send),
    ) -> Result<Option<Checkpoint>, IoError> {
        self.step_until(db, store, &mut |_| false, acked).await?;
        Ok(self.acknowledged)
    }

    /// [`Archiver::step_noting`], returning at once after the put of a segment for which
    /// `stops` is true, before another segment is defined (record format 2, section 2: a
    /// segment holding an outcome is confirmed before the next one is defined).
    ///
    /// # Errors
    ///
    /// As [`Archiver::step`].
    pub async fn step_until(
        &mut self,
        db: &mut JournalDb,
        store: &SegmentStore,
        stops: &mut (dyn FnMut(&Segment) -> bool + Send),
        acked: &mut (dyn FnMut(u64) + Send),
    ) -> Result<Option<Stopped>, IoError> {
        let done = self.acknowledged.map_or(0, |c| c.position.seq());
        unit(db).await?;
        for key in db.segments_from(done.saturating_add(1)).await? {
            unit(db).await?;
            let segment = defined(db, key.first()).await?;
            unit(db).await?;
            store.put(&segment).await?;
            self.acknowledged = Some(end(&segment));
            acked(segment.last());
            if stops(&segment) {
                return Ok(Some(stopped(&segment)));
            }
        }
        unit(db).await?;
        let mut last_defined = db.last_defined().await?;
        unit(db).await?;
        let tail = db.tail().await?.map_or(0, |t| t.position.seq());
        while tail > last_defined {
            let first = last_defined.saturating_add(1);
            unit(db).await?;
            let last = db.generation_end(first).await?;
            unit(db).await?;
            let segment = db.define_segment(first, last).await?;
            unit(db).await?;
            store.put(&segment).await?;
            self.acknowledged = Some(end(&segment));
            acked(segment.last());
            last_defined = last;
            if stops(&segment) {
                return Ok(Some(stopped(&segment)));
            }
        }
        Ok(None)
    }
}

fn stopped(segment: &Segment) -> Stopped {
    Stopped {
        key: segment.key(),
        last: end(segment).position,
    }
}

async fn unit(db: &mut JournalDb) -> Result<bool, IoError> {
    let at = fbx_budget::threshold(fbx_budget::Threshold::Unit, db.ttl());
    db.check(at).await
}

#[derive(Default)]
struct Walk {
    acknowledged: Option<Checkpoint>,
    gap: bool,
}

impl Walk {
    async fn check(
        &mut self,
        db: &mut JournalDb,
        store: &SegmentStore,
        key: SegmentKey,
    ) -> Result<(), IoError> {
        unit(db).await?;
        let segment = defined(db, key.first()).await?;
        unit(db).await?;
        match store.get(key).await? {
            Some(bytes) if bytes == segment.bytes() => {
                if !self.gap {
                    self.acknowledged = Some(end(&segment));
                }
                Ok(())
            }
            Some(_) => Err(IoError::integrity_breach(format!(
                "the object at {key} is not its defined segment"
            ))),
            None => {
                self.gap = true;
                Ok(())
            }
        }
    }
}

async fn defined(db: &JournalDb, first: u64) -> Result<Segment, IoError> {
    db.segment(first)
        .await?
        .ok_or_else(|| IoError::chain_break(format!("segment {first} is listed but not defined")))
}

fn end(segment: &Segment) -> Checkpoint {
    Checkpoint::new(
        Position::new(segment.key().generation(), segment.last()),
        segment.end_hash(),
    )
}
