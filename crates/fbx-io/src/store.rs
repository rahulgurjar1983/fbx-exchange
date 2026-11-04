use std::collections::BTreeMap;

use aws_sdk_s3::Client;
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::ChecksumAlgorithm;
use fbx_journal::{Segment, SegmentKey};

use crate::error::IoError;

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
}

impl SegmentStore {
    /// A store over `bucket`.
    #[must_use]
    pub fn new(client: Client, bucket: &str) -> Self {
        Self {
            client,
            bucket: bucket.to_owned(),
        }
    }

    /// Creates the segment's object, or confirms an identical one is already there.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_integrity_breach`] if the key holds other bytes, and on any
    /// storage error.
    pub async fn put(&self, segment: &Segment) -> Result<Put, IoError> {
        let key = segment.key().to_string();
        let sent = self
            .client
            .put_object()
            .bucket(&self.bucket)
            .key(&key)
            .if_none_match("*")
            .checksum_algorithm(ChecksumAlgorithm::Sha256)
            .body(ByteStream::from(segment.bytes().to_vec()))
            .send()
            .await;
        match sent {
            Ok(_) => Ok(Put::Created),
            Err(e) if e.raw_response().map(|r| r.status().as_u16()) == Some(412) => {
                match self.get(segment.key()).await? {
                    Some(bytes) if bytes == segment.bytes() => Ok(Put::AlreadyThere),
                    Some(_) => Err(IoError::integrity_breach(format!(
                        "another object is at segment key {key}"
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
        let got = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key.to_string())
            .send()
            .await;
        match got {
            Ok(object) => Ok(Some(
                object
                    .body
                    .collect()
                    .await
                    .map_err(IoError::storage)?
                    .into_bytes()
                    .to_vec(),
            )),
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
