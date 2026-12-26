use std::time::Duration;

use fbx_journal::{Checkpoint, Position, Segment, SegmentKey, UtcMicros};
use tokio::time::Instant;

/// Where [`Archiver::step_until`] stopped: the segment its `stops` asked for, just put.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped {
    /// The segment's key.
    pub key: SegmentKey,
    /// Its last record.
    pub last: Position,
}

use crate::db::{Breach, JournalDb};
use crate::error::IoError;
use crate::reader::ArchiveReader;
use crate::rebuild::Built;
use crate::store::SegmentStore;

/// The writer's archive loop (spec 1 Records 3).
///
/// It defines segments under the lease and puts them in the primary bucket, in order, so the
/// acknowledged records are exactly the unbroken run of segments in the bucket.
#[derive(Debug, Clone)]
pub struct Archiver {
    acknowledged: Option<Checkpoint>,
    unchecked: bool,
    retry: Option<Retry>,
    defined_here: bool,
    pace: u32,
}

/// The range the next definition at `first` tries after an uncertain failure left no row, kept
/// across steps so a retry never grows with the head (plan 1j section 4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Retry {
    first: u64,
    last: u64,
    same: bool,
}

impl Archiver {
    /// Starts from the archive's tail (plan 1j section 4.1): the archiver puts every defined
    /// segment before it defines the next, so only the last one can be missing. It reads the
    /// last two defined segments, whatever the journal's age. Both present: the last is the
    /// acknowledged point. The last missing: it is in flight, the one before is acknowledged,
    /// and the next step puts it. Each present object must hold the bytes its rows give under
    /// an adequate compliance lock. A missing one is expired only by the rule of
    /// [`SegmentStore::expired_at`] at `now`, the trusted time the writer starts at, counted from
    /// its last record (plan 1j section 4.2). Before every statement and get it
    /// checks the lease `db` holds at a tenth of its length (fbx-exchange spec 2), so no gap
    /// between renewals holds more than one of them.
    ///
    /// It also refuses, before anything is put, a database behind the archive (the bucket holds
    /// a segment after the last defined one in its generation, and no recovery record has moved
    /// the journal to a new generation since, which leaves those segments orphaned) and a journal that has archived nothing while the
    /// bucket holds another journal's segments (plan 1zp). A bucket that cannot be listed at
    /// start leaves the second check to the first archive step, so a start still serves into a
    /// records outage.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_integrity_breach`] if a tail segment's key holds other bytes or
    /// an inadequate lock, or the one before the last is missing while the last is present;
    /// with [`IoError::is_chain_break`] if both are missing; with [`IoError::is_fenced`] if the
    /// lease is lost; and on a database or storage error.
    pub async fn reconcile(
        db: &mut JournalDb,
        store: &SegmentStore,
        now: UtcMicros,
    ) -> Result<Self, IoError> {
        unit(db).await?;
        if let Some(breach) = db.walk_mark().await?.breach {
            return Err(IoError::integrity_breach(format!(
                "a walk recorded a breach at segment {}: {}; every start refuses and no command \
                 clears it yet: follow \"A recorded archive breach\" in docs/pilot-runbook.md",
                breach.key, breach.why
            )));
        }
        unit(db).await?;
        let tail = db.tail_segments().await?;
        let mut held = Vec::with_capacity(tail.len());
        for key in &tail {
            held.push(Held::read(db, store, *key).await?);
        }
        let mut unchecked = false;
        let acknowledged = match held.as_slice() {
            [] => {
                match refuse_another_journal(db, store).await {
                    Err(e) if e.is_storage() => unchecked = true,
                    other => other?,
                }
                None
            }
            [only] => only.present.then(|| end(&only.segment)),
            [last, before, ..] => match (last.present, before.present) {
                (true, true) => Some(end(&last.segment)),
                (false, true) => Some(end(&before.segment)),
                (true, false) if before.expired(db, store, now).await? => Some(end(&last.segment)),
                (true, false) => {
                    return Err(IoError::integrity_breach(format!(
                        "segment {} is missing from the bucket while the last one, {}, is \
                         there; run check-archive",
                        before.segment.key(),
                        last.segment.key()
                    )));
                }
                (false, false) if before.expired(db, store, now).await? => {
                    return Err(IoError::expired(format!(
                        "segments {} and {}, the last two defined, are past the bucket's expiry \
                         (FBX_ARCHIVE_EXPIRY_DAYS): the journal was down longer than its bucket \
                         keeps objects; on certification the answer is the wipe (plan 1x)",
                        before.segment.key(),
                        last.segment.key()
                    )));
                }
                (false, false) => {
                    return Err(IoError::chain_break(format!(
                        "segments {} and {}, the last two defined, are both missing from the \
                         bucket: a wrong or lost bucket, a deletion, or a journal down past the \
                         bucket's expiry; run check-archive",
                        before.segment.key(),
                        last.segment.key()
                    )));
                }
            },
        };
        if let Some(last) = held.first().filter(|last| last.present) {
            refuse_a_database_behind(db, store, last.segment.key()).await?;
        }
        Ok(Self {
            acknowledged,
            unchecked,
            retry: None,
            defined_here: false,
            pace: u32::MAX,
        })
    }

    /// The last acknowledged record: the end of the unbroken run in the bucket.
    #[must_use]
    pub const fn acknowledged(&self) -> Option<Checkpoint> {
        self.acknowledged
    }

    /// Puts every defined segment not yet in the bucket, then defines and puts the records
    /// after the last defined one, bounded by generation and size, and returns the new
    /// acknowledged point. A put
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
        stops: &mut (dyn FnMut(&Built) -> bool + Send),
        acked: &mut (dyn FnMut(u64) + Send),
    ) -> Result<Option<Stopped>, IoError> {
        if self.unchecked {
            refuse_another_journal(db, store).await?;
            self.unchecked = false;
        }
        let done = self.acknowledged.map_or(0, |c| c.position.seq());
        unit(db).await?;
        for key in db.segments_from(done.saturating_add(1)).await? {
            unit(db).await?;
            let built = defined(db, key.first()).await?;
            unit(db).await?;
            store.put_built(&built).await?;
            let segment = built.segment();
            self.acknowledged = Some(end(segment));
            acked(segment.last());
            if stops(&built) {
                return Ok(Some(stopped(segment)));
            }
        }
        unit(db).await?;
        let mut last_defined = db.last_defined().await?;
        unit(db).await?;
        let tail = db.tail().await?.map_or(0, |t| t.position.seq());
        while tail > last_defined {
            let first = last_defined.saturating_add(1);
            unit(db).await?;
            let mut last = db
                .generation_end(first)
                .await?
                .min(first.saturating_add(u64::from(self.pace).saturating_sub(1)));
            let kept = self.retry.is_some_and(|r| r.first == first);
            if !self.defined_here && !kept {
                unit(db).await?;
                if let Some((tried, tried_last)) = db.definition_attempt().await?
                    && tried == first
                {
                    last = last.min(halved(first, tried_last));
                }
            }
            unit(db).await?;
            let built = Box::pin(define(
                db,
                (first, last),
                &mut self.retry,
                !self.defined_here,
                &mut self.pace,
            ))
            .await?;
            self.defined_here = true;
            unit(db).await?;
            store.put_built(&built).await?;
            let segment = built.segment();
            self.acknowledged = Some(end(segment));
            acked(segment.last());
            last_defined = segment.last();
            if stops(&built) {
                return Ok(Some(stopped(segment)));
            }
        }
        Ok(None)
    }
}

/// One page of the background walk (plan 1j section 4.2): where it got to, any breach it found
/// there, and how many segments it compared and found expired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkPage {
    from: Option<Checkpoint>,
    upto: Option<Checkpoint>,
    /// The end of the last segment compared clean or expired, or the mark it started from.
    pub through: Option<Checkpoint>,
    /// The first breach on this page; the walk stops at it.
    pub breach: Option<Breach>,
    /// Segments compared on this page, expired ones included.
    pub checked: u64,
    /// Segments missing past the bucket's expiry (certification only).
    pub expired: u64,
    /// Whether the walk has reached `upto`.
    pub done: bool,
}

impl WalkPage {
    /// The point before this page, or genesis when absent.
    #[must_use]
    pub const fn from(&self) -> Option<Checkpoint> {
        self.from
    }

    /// The acknowledged head selected at the start of this walk.
    #[must_use]
    pub const fn upto(&self) -> Option<Checkpoint> {
        self.upto
    }
}

impl Archiver {
    /// Compares one page of at most [`fbx_budget::REPLAY_CHUNK`] defined segments after `from`
    /// with the bucket, never past `upto`, the writer's acknowledged point when the walk began,
    /// so the segment in flight is never walked. It takes no lease and writes nothing: the
    /// writer records the page with [`JournalDb::note_walk`]. Each segment must start right
    /// after the one before it, `from` for the first, and its first record must chain to that
    /// one's end hash; a gap, a broken link, or rows that end or skip past before `upto` is a
    /// breach, so the walk is done only at `upto`. A segment whose rows no longer
    /// give its defined end, whose object holds other bytes or an inadequate lock, or that is
    /// missing before its expiry is a breach; one missing past [`SegmentStore::expired_at`] at
    /// `now`, a trusted time, counted from its last record, is counted as expired.
    ///
    /// # Errors
    ///
    /// Fails on a database or storage error that is not a breach; the walk retries later.
    pub async fn walk_page(
        reader: &ArchiveReader,
        store: &SegmentStore,
        from: Option<Checkpoint>,
        upto: Option<Checkpoint>,
        now: UtcMicros,
    ) -> Result<WalkPage, IoError> {
        let mut page = WalkPage {
            from,
            upto,
            through: from,
            breach: None,
            checked: 0,
            expired: 0,
            done: true,
        };
        let Some(point) = upto else {
            return Ok(page);
        };
        let upto = point.position.seq();
        let start = from.map_or(0, |c| c.position.seq());
        if start >= upto {
            return Ok(page);
        }
        let keys = reader.page(start.saturating_add(1)).await?;
        let full = keys.len() >= fbx_budget::REPLAY_CHUNK;
        let mut next = start.saturating_add(1);
        let mut prev = from.map(|c| c.hash);
        let mut generation = from.map_or(point.position.generation(), |c| c.position.generation());
        for key in keys {
            if key.first() != next {
                page.breach = Some(Breach {
                    key: SegmentKey::new(generation, next),
                    why: format!(
                        "no segment row starts at {next}, right after the walked point; the next \
                         row starts at {}",
                        key.first()
                    ),
                });
                return Ok(page);
            }
            let segment = match reader.segment(key.first()).await {
                Ok(Some(segment)) => segment,
                Ok(None) => {
                    return Err(IoError::chain_break(format!(
                        "segment {key} is listed but not defined"
                    )));
                }
                Err(e) if e.is_chain_break() => {
                    page.breach = Some(Breach {
                        key,
                        why: e.to_string(),
                    });
                    return Ok(page);
                }
                Err(e) => return Err(e),
            };
            if let Some(why) = unjoined(&segment, upto, prev)? {
                page.breach = Some(Breach { key, why });
                return Ok(page);
            }
            match object(reader, store, &segment, now).await? {
                Object::Clean => {}
                Object::Expired => page.expired = page.expired.saturating_add(1),
                Object::Breach(why) => {
                    page.breach = Some(Breach { key, why });
                    return Ok(page);
                }
            }
            page.checked = page.checked.saturating_add(1);
            page.through = Some(end(&segment));
            if segment.last() == upto {
                return Ok(page);
            }
            next = segment.last().saturating_add(1);
            prev = Some(segment.end_hash());
            generation = segment.key().generation();
        }
        if !full {
            page.breach = Some(Breach {
                key: SegmentKey::new(generation, next),
                why: format!(
                    "the segment rows end at {} before {upto}, the acknowledged point the walk \
                     began with",
                    next.saturating_sub(1)
                ),
            });
        }
        page.done = !full;
        Ok(page)
    }
}

/// Defines the segment of records `first` to `last`, or reuses the definition a lost reply
/// committed.
///
/// A definition's client-side bound covers rebuilding the segment's bytes as well as its one
/// statement (plan 1j section 4.2), so a call that fails as unanswered, at the transaction
/// timeout or on a lost connection may still have committed. While the session still answers,
/// it reads the durable definition first: present, that is the segment to put, so a range that
/// committed is never replaced by a smaller one. Absent, it retries the same range once and
/// then halves it, so a range whose rebuild outlasts the bound still makes bounded progress; a
/// chain break on such a retry means the earlier call committed and its row is visible now, so
/// it is read again and reused. A failure that ended the session cannot be read back here, and
/// it is reported as it came rather than as the read's lost connection, so the caller stops and
/// the next start's put loop finds the committed definition then. Every range is contiguous in
/// one generation and cut from the journal's rows. Nothing is acknowledged here; the caller puts
/// the segment first.
///
/// A query the server ends at its `transaction_timeout` stops the writer and loses `retry`, so a
/// session that has not yet defined a segment (`noting`) notes each range in the journal before
/// it tries it ([`JournalDb::note_definition_attempt`]), and so does every retry; the caller cuts
/// a session's first range to half of a noted attempt at the same first record. Each restart in
/// such a loop tries half the range of the one before, and a prefix that fits commits.
///
/// A range kept in `retry` stays there until a definition commits or a later uncertain failure
/// stores the range it tried, so a step that fails or is cancelled before then, in its lease
/// checks, its note or a definition the server refuses, leaves it for the next step; the range
/// just tried is stored before the read-back that follows an uncertain failure. The next range
/// to try is kept in `retry`, keyed by `first`, across steps: a later step at the
/// same first record resumes from it instead of the larger range the advancing head now allows,
/// so a range is never retried larger than the last one tried. The caller reads the last defined
/// segment before every step, so a range that committed moves `first` on and the kept range no
/// longer applies. Retrying within one step is bounded against the writer's acknowledgment
/// budget: once [`fbx_budget::RECORDS_OUTAGE`] has passed, the step stores the next range and
/// returns the failure, so a range that always outlasts the statement bound cannot spend every
/// step on the same attempts; each step tries a range no larger than the last, and a prefix that
/// fits commits. Halving can end a segment before an outcome in the original range; that outcome
/// is then in a later segment and is confirmed after that segment's put, as record format 2
/// requires. A definition failure on that later segment delays the outcome's publication, but
/// loses nothing: the row is read back on the next step and the walk still compares every
/// affected record.
///
/// # Errors
///
/// Fails as [`JournalDb::define_segment`] when the failure is not uncertain, and with the last
/// uncertain failure once a one-record range still does not commit or the acknowledgment budget
/// runs out.
///
/// The archiver's `pace` (plan 1zzb section 6) caps the records of every definition. A definition
/// whose own rebuild missed its deadline sets it to half the records it had parsed, one at least,
/// and ends the step, so the next step tries that many while the cancelled rebuild winds down; a
/// definition that waited for an earlier rebuild keeps the
/// range; a definition that commits in under half the statement bound raises it (`grown`).
async fn define(
    db: &mut JournalDb,
    (first, last): (u64, u64),
    retry: &mut Option<Retry>,
    noting: bool,
    pace: &mut u32,
) -> Result<Built, IoError> {
    let kept = retry.filter(|r| r.first == first);
    let mut uncertain_before = kept.is_some();
    let mut next = kept.map_or(
        Retry {
            first,
            last,
            same: true,
        },
        |r| Retry {
            last: r.last.min(last),
            ..r
        },
    );
    let budget = Instant::now().checked_add(fbx_budget::RECORDS_OUTAGE);
    loop {
        if noting || uncertain_before {
            unit(db).await?;
            db.note_definition_attempt(first, next.last).await?;
            unit(db).await?;
        }
        let asked = Instant::now();
        match Box::pin(db.define_built(first, next.last)).await {
            Ok(built) => {
                *retry = None;
                *pace = grown(*pace, asked.elapsed());
                return Ok(built);
            }
            Err(e) if e.is_waited() => return Err(e),
            Err(e) if let Some(done) = e.late_done() => {
                *pace = u32::try_from(done.checked_div(2).unwrap_or(0))
                    .unwrap_or(u32::MAX)
                    .max(1);
                return Err(e);
            }
            Err(e) if uncertain(&e) => {
                uncertain_before = true;
                *retry = Some(next);
                match Box::pin(db.segment_built(first)).await {
                    Ok(Some(built)) => {
                        *retry = None;
                        return Ok(built);
                    }
                    Ok(None) => {}
                    Err(read) if read.is_connection() => return Err(e),
                    Err(read) => return Err(read),
                }
                if next.same {
                    next.same = false;
                } else if next.last == first {
                    *retry = Some(next);
                    return Err(e);
                } else {
                    next.last = halved(first, next.last);
                }
                if budget.is_some_and(|budget| Instant::now() >= budget) {
                    *retry = Some(next);
                    return Err(e);
                }
            }
            Err(e) if uncertain_before && e.is_chain_break() => {
                if let Some(built) = Box::pin(db.segment_built(first)).await? {
                    *retry = None;
                    return Ok(built);
                }
                return Err(e);
            }
            Err(e) => return Err(e),
        }
    }
}

/// The pace after a definition of `pace` records committed in `took` (plan 1zzb section 6, issue
/// 526).
///
/// Under a third of the statement bound it doubles. Under half it rises to the records predicted
/// to commit in half the bound, one more at least: a definition costs a fixed part plus a part per
/// record, so one of `n` records more than `pace` takes at most `took` times `n / pace`, which
/// keeps either rise under the bound. From half the bound up it stays, so a late definition, which
/// halves the records it parsed, is followed by growth back to half the bound and no further.
fn grown(pace: u32, took: Duration) -> u32 {
    let bound = fbx_budget::STATEMENT_BOUND;
    if took < bound.checked_div(3).unwrap_or_default() {
        return pace.saturating_mul(2);
    }
    let half = bound.checked_div(2).unwrap_or_default();
    if took >= half {
        return pace;
    }
    let fits = u128::from(pace)
        .saturating_mul(half.as_nanos())
        .checked_div(took.as_nanos())
        .unwrap_or(0);
    u32::try_from(fits)
        .unwrap_or(u32::MAX)
        .max(pace.saturating_add(1))
}

/// The range from `first` half as long as the one ending at `last`, one record at least.
fn halved(first: u64, last: u64) -> u64 {
    first.saturating_add(last.saturating_sub(first).checked_div(2).unwrap_or(0))
}

/// Whether a failed definition may have committed anyway: the answer was lost, the session
/// outlasted its bound, or the connection went away after the statement was sent.
fn uncertain(e: &IoError) -> bool {
    e.is_storage() || e.is_transaction_timeout() || e.is_connection()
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

struct Held {
    segment: Segment,
    present: bool,
}

impl Held {
    async fn read(
        db: &mut JournalDb,
        store: &SegmentStore,
        key: SegmentKey,
    ) -> Result<Self, IoError> {
        unit(db).await?;
        let segment = defined(db, key.first()).await?.into_segment();
        unit(db).await?;
        let present = store.get_checked(&segment).await?.is_some();
        Ok(Self { segment, present })
    }

    async fn expired(
        &self,
        db: &mut JournalDb,
        store: &SegmentStore,
        now: UtcMicros,
    ) -> Result<bool, IoError> {
        unit(db).await?;
        let next = db.next_defined_at(self.segment.key().first()).await?;
        expired(&self.segment, next, store, now)
    }
}

/// Whether a missing segment is past the bucket's expiry at `now`, counted from the earliest time
/// its put can have been made: its last record's time, which any put of it follows. `next` is when
/// the next segment was defined, the latest the put can have been made (the archiver defines it
/// only after this one's put); a segment with no next segment is never expired.
fn expired(
    segment: &Segment,
    next: Option<UtcMicros>,
    store: &SegmentStore,
    now: UtcMicros,
) -> Result<bool, IoError> {
    if next.is_none() {
        return Ok(false);
    }
    Ok(store.expired_at(last_time(segment)?, now))
}

enum Object {
    Clean,
    Expired,
    Breach(String),
}

async fn object(
    reader: &ArchiveReader,
    store: &SegmentStore,
    segment: &Segment,
    now: UtcMicros,
) -> Result<Object, IoError> {
    match store.get_checked(segment).await {
        Ok(Some(())) => Ok(Object::Clean),
        Ok(None) => {
            let next = reader.next_defined_at(segment.key().first()).await?;
            if expired(segment, next, store, now)? {
                Ok(Object::Expired)
            } else {
                Ok(Object::Breach(
                    "the object is missing from the bucket before its expiry".to_owned(),
                ))
            }
        }
        Err(e) if e.is_integrity_breach() => Ok(Object::Breach(e.to_string())),
        Err(e) => Err(e),
    }
}

fn unjoined(
    segment: &Segment,
    upto: u64,
    prev: Option<fbx_journal::RecordHash>,
) -> Result<Option<String>, IoError> {
    if segment.last() > upto {
        return Ok(Some(format!(
            "no segment row ends at {upto}, the acknowledged point the walk began with; this one \
             ends at {}",
            segment.last()
        )));
    }
    let first = first_prev(segment)?;
    Ok(prev
        .filter(|prev| *prev != first)
        .map(|_| "its first record does not chain to the end of the segment before it".to_owned()))
}

fn first_prev(segment: &Segment) -> Result<fbx_journal::RecordHash, IoError> {
    Segment::parse(&segment.key(), segment.bytes())?
        .first()
        .map(|r| r.prev)
        .ok_or(IoError::invalid("empty segment"))
}

fn last_time(segment: &Segment) -> Result<fbx_journal::UtcMicros, IoError> {
    Segment::parse(&segment.key(), segment.bytes())?
        .last()
        .map(|r| r.time)
        .ok_or(IoError::invalid("empty segment"))
}

async fn defined(db: &mut JournalDb, first: u64) -> Result<Built, IoError> {
    Box::pin(db.segment_built(first))
        .await?
        .ok_or_else(|| IoError::chain_break(format!("segment {first} is listed but not defined")))
}

fn end(segment: &Segment) -> Checkpoint {
    Checkpoint::new(
        Position::new(segment.key().generation(), segment.last()),
        segment.end_hash(),
    )
}

async fn refuse_a_database_behind(
    db: &mut JournalDb,
    store: &SegmentStore,
    last: SegmentKey,
) -> Result<(), IoError> {
    unit(db).await?;
    if let Some(next) = store.after(last).await? {
        unit(db).await?;
        if db
            .tail()
            .await?
            .is_some_and(|tail| tail.position.generation() != last.generation())
        {
            return Ok(());
        }
        return Err(IoError::chain_break(format!(
            "the bucket holds segment {next} after {last}, this database's last defined segment: \
             the database is behind the archive (restored from a backup?), and a start would \
             write a different record at the same position; run fbx-exchange restore catch-up \
             (docs/pilot-runbook.md, Recovery)"
        )));
    }
    Ok(())
}

async fn refuse_another_journal(db: &mut JournalDb, store: &SegmentStore) -> Result<(), IoError> {
    unit(db).await?;
    let found: Vec<String> = store
        .generations()
        .await?
        .into_iter()
        .filter(|generation| !store.beside().contains(generation))
        .map(|generation| format!("{:032x}", generation.get()))
        .collect();
    if found.is_empty() {
        return Ok(());
    }
    Err(IoError::chain_break(format!(
        "this journal has archived nothing, but the bucket holds segments of generation {}: \
         empty volumes started against a used bucket would launch a second journal beside it; \
         restore the database (docs/pilot-runbook.md, Recovery), or, to launch a new journal \
         beside those on purpose (certification only), name each in FBX_LAUNCH_BESIDE",
        found.join(", ")
    )))
}
