use std::collections::BTreeMap;

use aws_sdk_s3::Client;
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::{ChecksumAlgorithm, ObjectLockMode};
use fbx_journal::{Generation, Position, Segment, SegmentKey, UtcMicros};

use fbx_budget::Op;

use crate::error::IoError;
use crate::trace::{Event, Trace};

/// What a [`SegmentStore::put`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Put {
    /// The object was created.
    Created,
    /// An object with these exact bytes was already at the key.
    AlreadyThere,
}

/// A write-once bucket of segments (spec 1 Records 3 and 5).
///
/// Every put is create-only (`If-None-Match: *`) with a SHA-256 checksum that S3 checks, so a
/// key is created once and no second writer can replace it.
#[derive(Debug, Clone)]
pub struct SegmentStore {
    client: Client,
    bucket: std::sync::Arc<str>,
    body_limit: Option<std::time::Duration>,
    trace: Option<Trace>,
    clock: fn() -> UtcMicros,
    retention: std::time::Duration,
    expiry: Option<std::time::Duration>,
    snapshot_bound: usize,
    compressed_bound: usize,
}

impl SegmentStore {
    /// A store over `bucket`.
    #[must_use]
    pub fn new(client: Client, bucket: &str) -> Self {
        Self {
            client,
            bucket: bucket.into(),
            body_limit: None,
            trace: None,
            clock: system_now,
            retention: fbx_budget::RECORD_RETENTION,
            expiry: None,
            snapshot_bound: fbx_budget::SNAPSHOT_BYTES_MAX,
            compressed_bound: fbx_budget::SNAPSHOT_COMPRESSED_BYTES_MAX,
        }
    }

    /// The most bytes this store reads from a snapshot's old key and from its compressed key
    /// (plan 1zz S1): `SNAPSHOT_BYTES_MAX` and `SNAPSHOT_COMPRESSED_BYTES_MAX`.
    #[must_use]
    pub const fn snapshot_read_bounds(&self) -> (usize, usize) {
        (self.snapshot_bound, self.compressed_bound)
    }

    /// The same store, reading at most `plain` bytes from a snapshot's old key and `compressed`
    /// from its compressed key, so a test can put an object past a bound without writing one of
    /// the budget's size.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub const fn with_snapshot_read_bounds(mut self, plain: usize, compressed: usize) -> Self {
        self.snapshot_bound = plain;
        self.compressed_bound = compressed;
        self
    }

    /// The same store over a bucket whose lifecycle expires objects `expiry` after creation
    /// (`FBX_ARCHIVE_EXPIRY_DAYS`, certification only): a missing segment past
    /// [`SegmentStore::expired_at`] is expired, not a breach (plan 1j section 4.2). Production
    /// sets none, and every missing segment is a breach.
    #[must_use]
    pub const fn with_expiry(mut self, expiry: std::time::Duration) -> Self {
        self.expiry = Some(expiry);
        self
    }

    /// Whether a segment put no later than `put_by` is past the bucket's expiry at `now`, a time
    /// on the trusted clock: `now` is at or after the first 00:00 UTC strictly after `put_by`
    /// plus the expiry, the lifecycle's rounding to the next midnight (plan 1j D5). The
    /// lifecycle counts from the put, so `put_by` must be the latest time the put can have been
    /// made. Never without an expiry.
    #[must_use]
    pub fn expired_at(&self, put_by: UtcMicros, now: UtcMicros) -> bool {
        let Some(expiry) = self.expiry else {
            return false;
        };
        let day = u64::try_from(fbx_budget::RETENTION_DAY.as_micros()).unwrap_or(u64::MAX);
        let after = u64::try_from(expiry.as_micros())
            .ok()
            .and_then(|e| put_by.get().checked_add(e));
        let midnight = after
            .and_then(|at| at.checked_div(day))
            .and_then(|days| days.checked_add(1))
            .and_then(|days| days.checked_mul(day));
        midnight.is_some_and(|midnight| now.get() >= midnight)
    }

    /// The same store, locking each put for `retention` instead of `RECORD_RETENTION` and
    /// confirming an existing object against it: the configured retention of a certification or
    /// local stack (spec 1n, "Retention per phase"). Production keeps `RECORD_RETENTION`.
    #[must_use]
    pub const fn with_retention(mut self, retention: std::time::Duration) -> Self {
        self.retention = retention;
        self
    }

    /// The same store, reading the time of each put from `clock` instead of the system clock.
    #[must_use]
    pub const fn with_clock(mut self, clock: fn() -> UtcMicros) -> Self {
        self.clock = clock;
        self
    }

    /// The bucket segments are written to and read from.
    #[must_use]
    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    /// Logs every put and get from now on to `trace`.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub fn traced(mut self, trace: Trace) -> Self {
        self.trace = Some(trace);
        self
    }

    fn log(&self, op: Op) {
        if let Some(trace) = &self.trace {
            trace.push(Event::Op(op));
        }
    }

    /// The same store, with every object's body read within `limit` or refused as a storage
    /// error. The client's own timeouts end when the headers arrive; this bounds a body that
    /// trickles in after them.
    #[must_use]
    pub const fn with_body_limit(mut self, limit: std::time::Duration) -> Self {
        self.body_limit = Some(limit);
        self
    }

    /// Creates the segment with compliance retention until the store's retention
    /// (`RECORD_RETENTION` unless [`SegmentStore::with_retention`] gives another) after the later
    /// of its last record and now, or confirms identical bytes retained at least until that
    /// retention after its last record.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_integrity_breach`] if the key holds other bytes or insufficient retention, and on any
    /// storage error.
    pub async fn put(&self, segment: &Segment) -> Result<Put, IoError> {
        self.log(Op::BucketPut);
        let records = Segment::parse(&segment.key(), segment.bytes())?;
        let last = records.last().ok_or(IoError::invalid("empty segment"))?;
        Box::pin(self.put_once(&segment.key().to_string(), segment.bytes(), last.time)).await
    }

    /// Creates a snapshot at the key its position gives (spec 1 Records 6), or confirms its
    /// bytes and compliance retention, with the retention rule of [`SegmentStore::put`]. `last`
    /// is the time of its last covered record.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_integrity_breach`] if the key holds other bytes or insufficient retention, and on any
    /// storage error.
    pub async fn put_snapshot(
        &self,
        position: Position,
        bytes: &[u8],
        last: UtcMicros,
    ) -> Result<Put, IoError> {
        self.log(Op::BucketPut);
        Box::pin(self.put_once(&snapshot_key(position), bytes, last)).await
    }

    /// Creates a compressed snapshot at its own key, [`compressed_snapshot_key`] (plan 1zz S1),
    /// or confirms its bytes and compliance retention, as [`SegmentStore::put_snapshot`] does at
    /// the old key. `bytes` are the compressed object; the journal names the digest of the bytes
    /// it decompresses to.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_integrity_breach`] if the key holds other bytes or insufficient retention, and on any
    /// storage error.
    pub async fn put_compressed_snapshot(
        &self,
        position: Position,
        bytes: &[u8],
        last: UtcMicros,
    ) -> Result<Put, IoError> {
        self.log(Op::BucketPut);
        Box::pin(self.put_once(&compressed_snapshot_key(position), bytes, last)).await
    }

    /// The snapshot at a position's old key, or `None` if there is none. At most
    /// [`SegmentStore::snapshot_read_bounds`]' first bound and one byte more are read.
    ///
    /// # Errors
    ///
    /// Fails on a storage error, and with [`IoError::is_past_read_bound`] for an object past
    /// the bound.
    pub async fn snapshot(&self, position: Position) -> Result<Option<Vec<u8>>, IoError> {
        self.log(Op::BucketGet);
        self.get_bounded(&snapshot_key(position), self.snapshot_bound)
            .await
    }

    /// The compressed snapshot at a position, as stored, or `None` if there is none (plan 1zz
    /// S1). At most [`SegmentStore::snapshot_read_bounds`]' second bound and one byte more are
    /// read.
    ///
    /// # Errors
    ///
    /// Fails on a storage error, and with [`IoError::is_past_read_bound`] for an object past
    /// the bound.
    pub async fn compressed_snapshot(
        &self,
        position: Position,
    ) -> Result<Option<Vec<u8>>, IoError> {
        self.log(Op::BucketGet);
        self.get_bounded(&compressed_snapshot_key(position), self.compressed_bound)
            .await
    }

    /// The positions of every snapshot in the bucket, in order, each once whether its old key,
    /// its compressed key or both hold it.
    ///
    /// # Errors
    ///
    /// Fails on a storage error.
    pub async fn snapshots(&self) -> Result<Vec<Position>, IoError> {
        let mut out = Vec::new();
        let mut pages = self
            .client
            .list_objects_v2()
            .bucket(self.bucket.as_ref())
            .prefix(SNAPSHOTS)
            .into_paginator()
            .send();
        while let Some(page) = pages.next().await {
            for object in page.map_err(IoError::storage)?.contents() {
                if let Some(position) = object.key().and_then(parse_snapshot_key) {
                    out.push(position);
                }
            }
        }
        out.sort_by_key(|p| (p.seq(), p.generation()));
        out.dedup();
        Ok(out)
    }

    async fn put_once(&self, key: &str, bytes: &[u8], last: UtcMicros) -> Result<Put, IoError> {
        let seconds = retention_deadline(last, self.retention)?;
        let requested = retention_deadline(last.max((self.clock)()), self.retention)?;
        let deadline = aws_sdk_s3::primitives::DateTime::from_secs(requested);
        let sent = self
            .client
            .put_object()
            .bucket(self.bucket.as_ref())
            .key(key)
            .if_none_match("*")
            .checksum_algorithm(ChecksumAlgorithm::Sha256)
            .object_lock_mode(ObjectLockMode::Compliance)
            .object_lock_retain_until_date(deadline)
            .body(ByteStream::from(bytes.to_vec()))
            .send()
            .await;
        match sent {
            Ok(_) => Ok(Put::Created),
            Err(e) if e.raw_response().map(|r| r.status().as_u16()) == Some(412) => {
                match Box::pin(self.get_with_retention(key)).await? {
                    Some((held, mode, until)) if held == bytes => {
                        if mode != Some(ObjectLockMode::Compliance)
                            || until.is_none_or(|date| date.secs() < seconds)
                        {
                            return Err(IoError::integrity_breach(format!(
                                "inadequate retention at key {key}"
                            )));
                        }
                        Ok(Put::AlreadyThere)
                    }
                    Some(_) => Err(IoError::integrity_breach(format!(
                        "another object is at key {key}"
                    ))),
                    None => Err(IoError::storage(e)),
                }
            }
            Err(e) => Err(IoError::storage(e)),
        }
    }

    pub(crate) async fn get_checked(&self, segment: &Segment) -> Result<Option<()>, IoError> {
        self.log(Op::BucketGet);
        let key = segment.key().to_string();
        let records = Segment::parse(&segment.key(), segment.bytes())?;
        let last = records.last().ok_or(IoError::invalid("empty segment"))?;
        let seconds = retention_deadline(last.time, self.retention)?;
        match Box::pin(self.get_with_retention(&key)).await? {
            Some((bytes, mode, until)) if bytes == segment.bytes() => {
                if mode != Some(ObjectLockMode::Compliance)
                    || until.is_none_or(|date| date.secs() < seconds)
                {
                    return Err(IoError::integrity_breach(format!(
                        "inadequate retention at key {key}"
                    )));
                }
                Ok(Some(()))
            }
            Some(_) => Err(IoError::integrity_breach(format!(
                "the object at {key} is not its defined segment"
            ))),
            None => Ok(None),
        }
    }

    /// The object at a segment key, or `None` if there is none.
    ///
    /// # Errors
    ///
    /// Fails on a storage error.
    pub async fn get(&self, key: SegmentKey) -> Result<Option<Vec<u8>>, IoError> {
        self.log(Op::BucketGet);
        self.get_key(&key.to_string()).await
    }

    async fn get_key(&self, key: &str) -> Result<Option<Vec<u8>>, IoError> {
        Ok(Box::pin(self.get_with_retention(key))
            .await?
            .map(|(bytes, _, _)| bytes))
    }

    async fn get_bounded(&self, key: &str, bound: usize) -> Result<Option<Vec<u8>>, IoError> {
        let got = self
            .client
            .get_object()
            .bucket(self.bucket.as_ref())
            .key(key)
            .send()
            .await;
        let object = match got {
            Ok(object) => object,
            Err(e) if e.raw_response().map(|r| r.status().as_u16()) == Some(404) => {
                return Ok(None);
            }
            Err(e) => return Err(IoError::storage(e)),
        };
        if object
            .content_length()
            .and_then(|n| usize::try_from(n).ok())
            .is_some_and(|n| n > bound)
        {
            return Err(IoError::past_read_bound(key, bound));
        }
        let mut body = object.body;
        let read = async {
            let mut out = Vec::new();
            while let Some(chunk) = body.try_next().await.map_err(IoError::storage)? {
                out.extend_from_slice(&chunk);
                if out.len() > bound {
                    return Err(IoError::past_read_bound(key, bound));
                }
            }
            Ok(out)
        };
        let bytes = match self.body_limit {
            Some(limit) => tokio::time::timeout(limit, read).await.map_err(|_e| {
                IoError::storage(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("the body of {key} took over {} ms", limit.as_millis()),
                ))
            })??,
            None => read.await?,
        };
        Ok(Some(bytes))
    }

    async fn get_with_retention(
        &self,
        key: &str,
    ) -> Result<
        Option<(
            Vec<u8>,
            Option<ObjectLockMode>,
            Option<aws_sdk_s3::primitives::DateTime>,
        )>,
        IoError,
    > {
        let got = self
            .client
            .get_object()
            .bucket(self.bucket.as_ref())
            .key(key)
            .send()
            .await;
        match got {
            Ok(object) => {
                let mode = object.object_lock_mode().cloned();
                let until = object.object_lock_retain_until_date().copied();
                let body = object.body.collect();
                let collected = match self.body_limit {
                    Some(limit) => tokio::time::timeout(limit, body).await.map_err(|_e| {
                        IoError::storage(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            format!("the body of {key} took over {} ms", limit.as_millis()),
                        ))
                    })?,
                    None => body.await,
                };
                Ok(Some((
                    collected.map_err(IoError::storage)?.into_bytes().to_vec(),
                    mode,
                    until,
                )))
            }
            Err(e) if e.raw_response().map(|r| r.status().as_u16()) == Some(404) => Ok(None),
            Err(e) => Err(IoError::storage(e)),
        }
    }

    /// Every object whose key is a segment key, with its bytes, ready for
    /// [`walk`](fbx_journal::walk).
    ///
    /// # Errors
    ///
    /// Fails on a storage error.
    pub async fn list(&self) -> Result<BTreeMap<SegmentKey, Vec<u8>>, IoError> {
        let mut out = BTreeMap::new();
        let mut pages = self
            .client
            .list_objects_v2()
            .bucket(self.bucket.as_ref())
            .into_paginator()
            .send();
        while let Some(page) = pages.next().await {
            for object in page.map_err(IoError::storage)?.contents() {
                let Some(key) = object.key().and_then(|k| k.parse::<SegmentKey>().ok()) else {
                    continue;
                };
                if let Some(bytes) = self.get(key).await? {
                    out.insert(key, bytes);
                }
            }
        }
        Ok(out)
    }
}

fn system_now() -> UtcMicros {
    let micros = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_micros()).unwrap_or(u64::MAX)
        });
    UtcMicros::new(micros)
}

fn retention_deadline(last: UtcMicros, retention: std::time::Duration) -> Result<i64, IoError> {
    let micros = last
        .get()
        .checked_add(u64::try_from(retention.as_micros()).map_err(IoError::storage)?)
        .ok_or(IoError::invalid("retention deadline overflow"))?;
    let seconds = micros
        .checked_add(999_999)
        .ok_or(IoError::invalid("retention deadline overflow"))?
        / 1_000_000;
    let seconds = i64::try_from(seconds).map_err(IoError::storage)?;
    Ok(seconds)
}

const SNAPSHOTS: &str = "snapshots/";

fn snapshot_key(position: Position) -> String {
    format!(
        "{SNAPSHOTS}{:032x}/{:020}",
        position.generation().get(),
        position.seq()
    )
}

const COMPRESSED: &str = ".z";

/// The key of a position's compressed snapshot: `snapshots/<generation>/<seq>.z` (plan 1zz S1).
#[must_use]
pub fn compressed_snapshot_key(position: Position) -> String {
    format!("{}{COMPRESSED}", snapshot_key(position))
}

fn parse_snapshot_key(key: &str) -> Option<Position> {
    let key = key.strip_suffix(COMPRESSED).unwrap_or(key);
    let (generation, seq) = key.strip_prefix(SNAPSHOTS)?.split_once('/')?;
    if generation.len() != 32 || seq.len() != 20 {
        return None;
    }
    let position = Position::new(
        Generation::new(u128::from_str_radix(generation, 16).ok()?),
        seq.parse().ok()?,
    );
    (snapshot_key(position) == key).then_some(position)
}
