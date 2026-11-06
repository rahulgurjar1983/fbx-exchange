use std::time::Instant;

use fbx_journal::{Checkpoint, Position, Segment, SegmentKey};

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
    /// objects are present with the bytes their rows give.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_integrity_breach`] if a defined segment's key holds other
    /// bytes, and on a database or storage error.
    pub async fn reconcile(db: &JournalDb, store: &SegmentStore) -> Result<Self, IoError> {
        let mut walk = Walk::default();
        for key in db.segments().await? {
            walk.check(db, store, key).await?;
        }
        Ok(Self {
            acknowledged: walk.acknowledged,
        })
    }

    /// Reconciles as [`Archiver::reconcile`] does, renewing the lease `db` holds whenever a
    /// tenth of its length has passed, so a check of many segments does not lose it.
    ///
    /// # Errors
    ///
    /// As [`Archiver::reconcile`], and with [`IoError::is_fenced`] if the lease is lost.
    pub async fn reconcile_renewing(
        db: &mut JournalDb,
        store: &SegmentStore,
    ) -> Result<Self, IoError> {
        let every = db.ttl().checked_div(10).unwrap_or_default();
        let mut renewed = Instant::now();
        let mut walk = Walk::default();
        for key in db.segments().await? {
            walk.check(db, store, key).await?;
            if renewed.elapsed() >= every {
                renewed = Instant::now();
                db.renew().await?;
            }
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
    /// after the last defined one, one segment per generation, and returns the new acknowledged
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
        let done = self.acknowledged.map_or(0, |c| c.position.seq());
        for key in db.segments_from(done.saturating_add(1)).await? {
            let segment = defined(db, key.first()).await?;
            store.put(&segment).await?;
            self.acknowledged = Some(end(&segment));
            acked(segment.last());
        }
        let mut last_defined = db.last_defined().await?;
        let tail = db.tail().await?.map_or(0, |t| t.position.seq());
        while tail > last_defined {
            let first = last_defined.saturating_add(1);
            let last = db.generation_end(first).await?;
            let segment = db.define_segment(first, last).await?;
            store.put(&segment).await?;
            self.acknowledged = Some(end(&segment));
            acked(segment.last());
            last_defined = last;
        }
        Ok(self.acknowledged)
    }
}

#[derive(Default)]
struct Walk {
    acknowledged: Option<Checkpoint>,
    gap: bool,
}

impl Walk {
    async fn check(
        &mut self,
        db: &JournalDb,
        store: &SegmentStore,
        key: SegmentKey,
    ) -> Result<(), IoError> {
        let segment = defined(db, key.first()).await?;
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
