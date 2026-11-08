use fbx_budget::Threshold;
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
    let mut passed_over = Vec::new();
    crate::writer::check(db, Threshold::Unit).await?;
    for named in db.snapshot_records().await? {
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
        db.renew().await?;
        match load(db, store, covers, named_digest).await? {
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
    db: &mut JournalDb,
    store: &SegmentStore,
    covers: Position,
    named: [u8; 32],
) -> Result<Result<(Position, Chain, Book), String>, WriterError> {
    crate::writer::check(db, Threshold::Unit).await?;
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
    crate::writer::check(db, Threshold::Unit).await?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding3::{Object, decode, reject_text};
    use fbx_core::engine::Reject;

    const STATE: &str = include_str!("../../../check/snapshot_encoding_3_state.json");
    const HEX: &str = include_str!("../../../check/snapshot_encoding_3.hex");

    fn published() -> (Vec<u8>, String) {
        let mut lines = HEX.lines();
        let hex = lines.next().expect("the bytes");
        let sha = lines
            .next()
            .and_then(|l| l.strip_prefix("sha256 "))
            .expect("the SHA-256");
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
            .collect();
        (bytes, sha.to_owned())
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn the_rust_encoder_makes_the_oracles_bytes_from_its_state() {
        let (bytes, sha) = published();
        let state: serde_json::Value = serde_json::from_str(STATE).expect("the state parses");
        let object: Object =
            serde_json::from_value(state).expect("the state is an encoding-3 object");
        let (head, book) = object
            .into_parts()
            .expect("the state is one the writer could make");
        let encoded = encode(head, &book).expect("encodes");
        assert_eq!(hex(&encoded), hex(&bytes));
        assert_eq!(hex(&digest(&encoded)), sha);
    }

    #[test]
    fn the_rust_decoder_reads_the_oracles_bytes_back_to_its_state() {
        let (bytes, _) = published();
        let state: serde_json::Value = serde_json::from_str(STATE).expect("the state parses");
        let object = decode(&bytes).expect("decodes");
        assert_eq!(serde_json::to_value(&object).expect("json"), state);
    }

    #[test]
    fn the_schema_names_every_reject_as_the_records_do() {
        for reject in [
            Reject::NoReference,
            Reject::Collar,
            Reject::TooLarge,
            Reject::ZeroSize,
            Reject::Funds,
            Reject::SelfTrade,
            Reject::TooManyOpen,
            Reject::UnknownAccount,
            Reject::AccountExists,
            Reject::UnknownOrder,
            Reject::AlreadyFilled,
            Reject::AlreadyCancelled,
            Reject::AlreadyExpired,
            Reject::ChangedByFill,
            Reject::FaucetUsed,
            Reject::OutcomePending,
        ] {
            assert_eq!(reject_text(reject), fbx_journal::reject_name(reject));
        }
    }
}
