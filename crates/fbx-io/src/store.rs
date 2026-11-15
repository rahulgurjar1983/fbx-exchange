use std::collections::BTreeMap;

use aws_sdk_s3::Client;
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::ChecksumAlgorithm;
use fbx_journal::{Generation, Position, Segment, SegmentKey};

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
    bucket: String,
    body_limit: Option<std::time::Duration>,
    trace: Option<Trace>,
}

impl SegmentStore {
    /// A store over `bucket`.
    #[must_use]
    pub fn new(client: Client, bucket: &str) -> Self {
        Self {
            client,
            bucket: bucket.to_owned(),
            body_limit: None,
            trace: None,
        }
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

    /// Creates the segment's object, or confirms an identical one is already there.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_integrity_breach`] if the key holds other bytes, and on any
    /// storage error.
    pub async fn put(&self, segment: &Segment) -> Result<Put, IoError> {
        self.log(Op::BucketPut);
        self.put_once(&segment.key().to_string(), segment.bytes())
            .await
    }

    /// Creates a snapshot's object at the key its position gives (spec 1 Records 6), or
    /// confirms identical bytes are already there.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_integrity_breach`] if the key holds other bytes, and on any
    /// storage error.
    pub async fn put_snapshot(&self, position: Position, bytes: &[u8]) -> Result<Put, IoError> {
        self.log(Op::BucketPut);
        self.put_once(&snapshot_key(position), bytes).await
    }

    /// The snapshot at a position, or `None` if there is none.
    ///
    /// # Errors
    ///
    /// Fails on a storage error.
    pub async fn snapshot(&self, position: Position) -> Result<Option<Vec<u8>>, IoError> {
        self.log(Op::BucketGet);
        self.get_key(&snapshot_key(position)).await
    }

    /// The positions of every snapshot in the bucket, in order.
    ///
    /// # Errors
    ///
    /// Fails on a storage error.
    pub async fn snapshots(&self) -> Result<Vec<Position>, IoError> {
        let mut out = Vec::new();
        let mut pages = self
            .client
            .list_objects_v2()
            .bucket(&self.bucket)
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
        Ok(out)
    }

    async fn put_once(&self, key: &str, bytes: &[u8]) -> Result<Put, IoError> {
        let sent = self
            .client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .if_none_match("*")
            .checksum_algorithm(ChecksumAlgorithm::Sha256)
            .body(ByteStream::from(bytes.to_vec()))
            .send()
            .await;
        match sent {
            Ok(_) => Ok(Put::Created),
            Err(e) if e.raw_response().map(|r| r.status().as_u16()) == Some(412) => {
                match self.get_key(key).await? {
                    Some(held) if held == bytes => Ok(Put::AlreadyThere),
                    Some(_) => Err(IoError::integrity_breach(format!(
                        "another object is at key {key}"
                    ))),
                    None => Err(IoError::storage(e)),
                }
            }
            Err(e) => Err(IoError::storage(e)),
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
        let got = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await;
        match got {
            Ok(object) => {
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
                Ok(Some(
                    collected.map_err(IoError::storage)?.into_bytes().to_vec(),
                ))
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
            .bucket(&self.bucket)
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

const SNAPSHOTS: &str = "snapshots/";

fn snapshot_key(position: Position) -> String {
    format!(
        "{SNAPSHOTS}{:032x}/{:020}",
        position.generation().get(),
        position.seq()
    )
}

fn parse_snapshot_key(key: &str) -> Option<Position> {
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
