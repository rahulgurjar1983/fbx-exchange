//! The segment rebuild worker (plan 1zzb section 6): every step of rebuilding a segment that grows
//! with its size runs here, on tokio's blocking pool, never on the task that asked for it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use fbx_journal::{Body, Record, RecordFormat, Segment, UtcMicros};
use sha2::{Digest, Sha256};

use crate::error::IoError;
use crate::trace::{Off, Trace};

/// A rebuilt segment with what the archive path needs from its records.
///
/// The worker computes it from the same records the segment was cut from, so nothing after the
/// rebuild parses the body again (plan 1zzb section 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Built {
    segment: Segment,
    last_time: UtcMicros,
    sha256: [u8; 32],
    holds_outcome: bool,
    epoch: i64,
    body: bytes::Bytes,
}

impl Built {
    /// The segment.
    #[must_use]
    pub const fn segment(&self) -> &Segment {
        &self.segment
    }

    /// The segment, given up.
    #[must_use]
    pub fn into_segment(self) -> Segment {
        self.segment
    }

    /// The time of the segment's last record.
    #[must_use]
    pub const fn last_time(&self) -> UtcMicros {
        self.last_time
    }

    /// The SHA-256 of the segment's bytes.
    #[must_use]
    pub const fn sha256(&self) -> [u8; 32] {
        self.sha256
    }

    /// Whether the segment holds an outcome requiring its put to be confirmed before the
    /// next segment is defined.
    #[must_use]
    pub const fn holds_outcome(&self) -> bool {
        self.holds_outcome
    }

    /// The epoch of the session that asked for the rebuild.
    #[must_use]
    pub const fn epoch(&self) -> i64 {
        self.epoch
    }

    /// The segment's bytes as the bucket's request body takes them, copied by the worker so the
    /// put copies nothing.
    #[must_use]
    pub const fn body(&self) -> &bytes::Bytes {
        &self.body
    }

    /// Whether this result was built for the range `first` to `last` under `epoch`.
    pub(crate) const fn is_for(&self, first: u64, last: u64, epoch: i64) -> bool {
        self.segment.first() == first && self.segment.last() == last && self.epoch == epoch
    }
}

/// How a test slows or holds one rebuild, as a loaded host would.
#[cfg(feature = "test-util")]
#[derive(Debug, Clone, Default)]
pub struct RebuildPlant {
    /// Held once when the rebuild starts.
    pub fixed: std::time::Duration,
    /// Held for each record parsed.
    pub parse_each: std::time::Duration,
    /// Held for each record cut.
    pub cut_each: std::time::Duration,
    /// Held for each record scanned for an outcome.
    pub scan_each: std::time::Duration,
    /// Held this long at this record's index while parsing.
    pub hold_parse_at: Option<(usize, std::time::Duration)>,
    /// Finish only once the asking call's deadline has passed.
    pub until_deadline: bool,
    /// Wait at the start until this gate opens.
    pub gate: Option<RebuildGate>,
    /// Wait until this gate opens before anything else, as a worker queued in a full blocking
    /// pool waits to start.
    pub queued: Option<RebuildGate>,
    /// Tag the result with this epoch instead of the session's.
    pub epoch_tag: Option<i64>,
}

/// A gate a planted rebuild, or a planted pause before a definition is sent, waits on.
#[cfg(feature = "test-util")]
#[derive(Debug, Clone, Default)]
pub struct RebuildGate(Arc<(std::sync::Mutex<(bool, bool)>, std::sync::Condvar)>);

#[cfg(feature = "test-util")]
impl RebuildGate {
    /// Opens the gate.
    pub fn open(&self) {
        let (lock, ready) = &*self.0;
        lock.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .1 = true;
        ready.notify_all();
    }

    /// Whether something has reached the gate.
    #[must_use]
    pub fn reached(&self) -> bool {
        self.0
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0
    }

    /// Whether the gate is open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.0
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .1
    }

    /// Notes that something reached the gate.
    pub(crate) fn arrive(&self) {
        let (lock, ready) = &*self.0;
        lock.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0 = true;
        ready.notify_all();
    }

    /// Blocks the thread until the gate opens.
    fn wait(&self) {
        self.arrive();
        let (lock, ready) = &*self.0;
        let mut state = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !state.1 {
            state = ready
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

#[cfg(feature = "test-util")]
fn hold(d: std::time::Duration) {
    if !d.is_zero() {
        #[expect(
            clippy::disallowed_methods,
            reason = "a planted rebuild holds its thread, as CPU work under load would"
        )]
        std::thread::sleep(d);
    }
}

/// One rebuild in flight, held by its session's one slot from spawn until it is joined.
#[derive(Debug)]
pub(crate) struct Worker {
    pub(crate) handle: tokio::task::JoinHandle<Option<Result<Built, IoError>>>,
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicU64>,
}

impl Drop for Worker {
    /// A worker let go of with its session stops at its next record, or before it starts.
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Worker {
    /// Asks the worker to stop at its next record.
    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// The records the worker has parsed so far, read without waiting for it.
    pub(crate) fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }
}

/// What one rebuild works from: the range, the session's epoch, the fetched lines, and for a
/// read-back the defined row the result must match.
#[derive(Debug)]
pub(crate) struct Job {
    pub(crate) first: u64,
    pub(crate) last: u64,
    pub(crate) epoch: i64,
    pub(crate) lines: Vec<tokio_postgres::Row>,
    pub(crate) row: Option<tokio_postgres::Row>,
    pub(crate) trace: Option<Trace>,
    #[cfg(feature = "test-util")]
    pub(crate) plant: Option<RebuildPlant>,
    #[cfg(feature = "test-util")]
    pub(crate) deadline: std::time::Instant,
}

/// Starts `job` on tokio's blocking pool.
pub(crate) fn spawn(job: Job) -> Worker {
    let cancel = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicU64::new(0));
    let (stop, count) = (Arc::clone(&cancel), Arc::clone(&done));
    let handle = tokio::task::spawn_blocking(move || {
        let trace = job.trace.clone();
        #[cfg(feature = "test-util")]
        if let Some(gate) = job.plant.as_ref().and_then(|plant| plant.queued.as_ref()) {
            gate.wait();
        }
        if stop.load(Ordering::Relaxed) {
            note(trace.as_ref(), Off::Skipped);
            return None;
        }
        let built = rebuild(&job, &stop, &count);
        note(trace.as_ref(), Off::End(built.is_some()));
        built
    });
    Worker {
        handle,
        cancel,
        done,
    }
}

fn note(trace: Option<&Trace>, op: Off) {
    if let Some(trace) = trace {
        trace.step(op);
    }
}

/// Whether `records` hold a publishable outcome, or `None` once `stopped` ends the scan.
fn holds_outcome(job: &Job, records: &[Record], stopped: &dyn Fn() -> bool) -> Option<bool> {
    let mut holds = false;
    for record in records {
        if stopped() {
            return None;
        }
        #[cfg(feature = "test-util")]
        if let Some(plant) = &job.plant {
            hold(plant.scan_each);
        }
        #[cfg(not(feature = "test-util"))]
        let _ = job;
        if (record.format != RecordFormat::One && matches!(record.body, Body::Outcome { .. }))
            || matches!(
                &record.body,
                Body::Option(event) if matches!(
                    **event,
                    fbx_journal::OptionEvent::Outcome { .. } | fbx_journal::OptionEvent::Settlement { .. }
                )
            )
            || matches!(&record.body, Body::EthSpot(event) if event.last_seq().is_some())
        {
            holds = true;
        }
    }
    Some(holds)
}

fn rebuild(job: &Job, cancel: &AtomicBool, done: &AtomicU64) -> Option<Result<Built, IoError>> {
    let stopped = || cancel.load(Ordering::Relaxed);
    let trace = job.trace.as_ref();
    note(trace, Off::Start);
    #[cfg(feature = "test-util")]
    if let Some(plant) = &job.plant {
        hold(plant.fixed);
        if let Some(gate) = &plant.gate {
            gate.wait();
        }
    }
    note(trace, Off::Parse);
    let mut records = Vec::with_capacity(job.lines.len());
    for (i, row) in job.lines.iter().enumerate() {
        if stopped() {
            return None;
        }
        #[cfg(feature = "test-util")]
        if let Some(plant) = &job.plant {
            hold(plant.parse_each);
            if let Some((at, d)) = plant.hold_parse_at
                && at == i
            {
                hold(d);
            }
        }
        #[cfg(not(feature = "test-util"))]
        let _ = i;
        match Record::parse_line(row.get(0)) {
            Ok(record) => records.push(record),
            Err(e) => return Some(Err(e.into())),
        }
        done.fetch_add(1, Ordering::Relaxed);
    }
    let complete = records.first().map(|r| r.position.seq()) == Some(job.first)
        && records.last().map(|r| r.position.seq()) == Some(job.last);
    if !complete {
        return Some(Err(IoError::chain_break(format!(
            "records {} to {} are not all present",
            job.first, job.last
        ))));
    }
    note(trace, Off::Cut);
    let segment = match Segment::cut_while(&records, &mut |_| {
        #[cfg(feature = "test-util")]
        if let Some(plant) = &job.plant {
            hold(plant.cut_each);
        }
        !stopped()
    }) {
        Ok(Some(segment)) => segment,
        Ok(None) => return None,
        Err(e) => return Some(Err(e.into())),
    };
    let segment = match &job.row {
        Some(row) => match crate::db::matches_row(job.first, segment, row) {
            Ok(segment) => segment,
            Err(e) => return Some(Err(e)),
        },
        None => segment,
    };
    note(trace, Off::Scan);
    let holds_outcome = holds_outcome(job, &records, &stopped)?;
    note(trace, Off::Sha);
    let sha256: [u8; 32] = Sha256::digest(segment.bytes()).into();
    #[cfg(feature = "test-util")]
    if job.plant.as_ref().is_some_and(|plant| plant.until_deadline) {
        while std::time::Instant::now() < job.deadline {
            hold(
                job.deadline
                    .saturating_duration_since(std::time::Instant::now()),
            );
        }
    }
    let body = bytes::Bytes::copy_from_slice(segment.bytes());
    let last_time = records.last()?.time;
    Some(Ok(Built {
        segment,
        last_time,
        sha256,
        holds_outcome,
        #[cfg(feature = "test-util")]
        epoch: job
            .plant
            .as_ref()
            .and_then(|plant| plant.epoch_tag)
            .unwrap_or(job.epoch),
        #[cfg(not(feature = "test-util"))]
        epoch: job.epoch,
        body,
    }))
}
