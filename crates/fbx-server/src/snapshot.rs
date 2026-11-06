use std::time::Instant;

use fbx_io::{JournalDb, SegmentStore};
use fbx_journal::{Body, Chain, Checkpoint, Position, Record};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::book::Book;
use crate::error::WriterError;
use crate::replay::replay_after;
use crate::writer::RULE_VERSION;

/// The snapshot encoding this writer makes and can check.
pub(crate) const FORMAT: u32 = 2;

/// The writer's whole state at one journal position (spec 1 Records 6), encoded as CBOR (RFC
/// 8949). Maps are ordered, so the same state always gives the same bytes.
#[derive(Serialize, Deserialize)]
struct Snapshot<B> {
    format: u32,
    position: Position,
    hash: [u8; 32],
    rule_version: u32,
    book: B,
}

pub(crate) fn encode(head: Checkpoint, book: &Book) -> Result<Vec<u8>, WriterError> {
    let mut bytes = Vec::new();
    ciborium::into_writer(
        &Snapshot {
            format: FORMAT,
            position: head.position,
            hash: *head.hash.as_bytes(),
            rule_version: RULE_VERSION,
            book,
        },
        &mut bytes,
    )
    .map_err(WriterError::unexpected)?;
    Ok(bytes)
}

/// The SHA-256 a snapshot record names its bytes by.
pub(crate) fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// What a restart found: the snapshot it started from, if any, and the named snapshots it
/// passed over, newest first, with the reason.
pub(crate) struct Restored {
    pub(crate) from: Option<(Position, Chain, Book)>,
    pub(crate) passed_over: Vec<(Position, String)>,
}

/// Rebuilds the writer from the newest snapshot the journal names whose bytes match its
/// digest and whose position and hash lie on the journal, then writes the records after it
/// again (spec 1 Records 6, "Restart"). A named snapshot that does not fit is passed over and
/// reported, and an older one is tried; with none, the caller replays from the launch.
pub(crate) async fn restore(
    db: &mut JournalDb,
    store: &SegmentStore,
) -> Result<Restored, WriterError> {
    let every = db.ttl().checked_div(3).unwrap_or_default();
    let mut renewed = Instant::now();
    let mut passed_over = Vec::new();
    for named in db.snapshot_records().await? {
        if renewed.elapsed() >= every {
            renewed = Instant::now();
            db.renew().await?;
        }
        let Body::Snapshot {
            covers,
            digest: named_digest,
            format,
        } = named.body
        else {
            continue;
        };
        if format != FORMAT {
            passed_over.push((covers, format!("format {format} has no decoder here")));
            continue;
        }
        if covers.seq().checked_add(1) != Some(named.position.seq()) {
            passed_over.push((
                covers,
                "its record does not follow the record it covers".to_owned(),
            ));
            continue;
        }
        match load(&*db, store, covers, named_digest).await? {
            Ok(from) => {
                return Ok(Restored {
                    from: Some(from),
                    passed_over,
                });
            }
            Err(why) => passed_over.push((covers, why)),
        }
    }
    Ok(Restored {
        from: None,
        passed_over,
    })
}

async fn load(
    db: &JournalDb,
    store: &SegmentStore,
    covers: Position,
    named: [u8; 32],
) -> Result<Result<(Position, Chain, Book), String>, WriterError> {
    let Some(bytes) = store.snapshot(covers).await? else {
        return Ok(Err("the object is missing".to_owned()));
    };
    if digest(&bytes) != named {
        return Ok(Err("the object's digest is not the one named".to_owned()));
    }
    let snapshot: Snapshot<Book> = match ciborium::from_reader(bytes.as_slice()) {
        Ok(s) => s,
        Err(e) => return Ok(Err(format!("unreadable: {e}"))),
    };
    if snapshot.format != FORMAT || snapshot.rule_version != RULE_VERSION {
        return Ok(Err(format!(
            "format {} and rule version {}",
            snapshot.format, snapshot.rule_version
        )));
    }
    let records = db.records(covers.seq()).await?;
    let Some(first) = records.first().filter(|r| r.position == covers) else {
        return Ok(Err("its position is not in the journal".to_owned()));
    };
    let hash = first.hash()?;
    if snapshot.position != covers || snapshot.hash != *hash.as_bytes() {
        return Ok(Err("its position or hash is not the journal's".to_owned()));
    }
    let after: &[Record] = records.get(1..).unwrap_or_default();
    let (chain, book) = replay_after(
        Chain::resume(Checkpoint::new(covers, hash)),
        snapshot.book,
        after,
    )?;
    Ok(Ok((covers, chain, book)))
}

/// Every journal-named snapshot whose object is missing, unreadable or not the named bytes.
pub(crate) async fn check(
    db: &JournalDb,
    store: &SegmentStore,
) -> Result<Vec<(Position, String)>, WriterError> {
    let mut found = Vec::new();
    for named in db.snapshot_records().await?.into_iter().rev() {
        let Body::Snapshot {
            covers,
            digest: named_digest,
            format,
        } = named.body
        else {
            continue;
        };
        match store.snapshot(covers).await? {
            None => found.push((covers, "the object is missing".to_owned())),
            Some(bytes) if digest(&bytes) != named_digest => {
                found.push((
                    covers,
                    "the object's digest is not the one named".to_owned(),
                ));
            }
            Some(bytes) if format == FORMAT => {
                if let Err(e) = ciborium::from_reader::<Snapshot<Book>, _>(bytes.as_slice()) {
                    found.push((covers, format!("unreadable: {e}")));
                }
            }
            Some(_) => {}
        }
    }
    Ok(found)
}
