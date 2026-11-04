use fbx_io::{JournalDb, SegmentStore};
use fbx_journal::{Chain, Checkpoint, Position, Record};
use serde::{Deserialize, Serialize};

use crate::book::Book;
use crate::error::WriterError;
use crate::replay::replay_after;
use crate::writer::RULE_VERSION;

const FORMAT: u32 = 1;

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

/// Rebuilds the writer from the newest snapshot whose position and hash lie on the journal,
/// then writes the records after it again (spec 1 Records 6, "Restart"). Returns `None` when no
/// snapshot fits, and the caller replays from the launch.
pub(crate) async fn restore(
    db: &JournalDb,
    store: &SegmentStore,
) -> Result<Option<(Position, Chain, Book)>, WriterError> {
    for position in store.snapshots().await?.into_iter().rev() {
        let records = db.records(position.seq()).await?;
        let Some(first) = records.first().filter(|r| r.position == position) else {
            continue;
        };
        let bytes = store
            .snapshot(position)
            .await?
            .ok_or_else(|| WriterError::replay(position, "a listed snapshot is missing"))?;
        let snapshot: Snapshot<Book> = ciborium::from_reader(bytes.as_slice())
            .map_err(|e| WriterError::replay(position, format!("an unreadable snapshot: {e}")))?;
        let hash = first.hash()?;
        if snapshot.position != position || snapshot.hash != *hash.as_bytes() {
            continue;
        }
        if snapshot.format != FORMAT || snapshot.rule_version != RULE_VERSION {
            return Err(WriterError::replay(
                position,
                format!(
                    "a snapshot of format {} and rule version {}",
                    snapshot.format, snapshot.rule_version
                ),
            ));
        }
        let after: &[Record] = records.get(1..).unwrap_or_default();
        let (chain, book) = replay_after(
            Chain::resume(Checkpoint::new(position, hash)),
            snapshot.book,
            after,
        )?;
        return Ok(Some((position, chain, book)));
    }
    Ok(None)
}
