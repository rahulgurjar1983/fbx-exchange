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
    use fbx_journal::RecordHash;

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

    fn value(bytes: &[u8]) -> ciborium::Value {
        ciborium::from_reader(bytes).expect("CBOR")
    }

    fn bytes_of(value: &ciborium::Value) -> Vec<u8> {
        let mut out = Vec::new();
        ciborium::into_writer(value, &mut out).expect("CBOR");
        out
    }

    fn field<'a>(value: &'a mut ciborium::Value, key: &str) -> &'a mut ciborium::Value {
        let ciborium::Value::Map(map) = value else {
            panic!("{key}: not a map")
        };
        &mut map
            .iter_mut()
            .find(|(k, _)| k.as_text() == Some(key))
            .unwrap_or_else(|| panic!("no {key}"))
            .1
    }

    fn item(value: &mut ciborium::Value, index: usize) -> &mut ciborium::Value {
        let ciborium::Value::Array(items) = value else {
            panic!("not an array")
        };
        &mut items[index]
    }

    fn int(n: u64) -> ciborium::Value {
        ciborium::Value::Integer(n.into())
    }

    fn refused(change: impl FnOnce(&mut ciborium::Value)) -> String {
        let (bytes, _) = published();
        let mut v = value(&bytes);
        change(&mut v);
        decode(&bytes_of(&v)).expect_err("the changed object is refused")
    }

    #[test]
    fn the_oracles_bytes_are_canonical_and_a_reordered_map_or_other_bytes_are_refused() {
        let (bytes, _) = published();
        assert_eq!(bytes_of(&value(&bytes)), bytes);
        decode(&bytes).expect("the oracle's bytes decode");
        let reordered = refused(|v| {
            let ciborium::Value::Map(map) = v else {
                panic!("a map")
            };
            map.swap(0, 1);
        });
        assert!(reordered.contains("canonical"), "{reordered}");
        let unreadable = decode(b"not an encoding-3 object").expect_err("refused");
        assert!(unreadable.contains("unreadable"), "{unreadable}");
    }

    #[test]
    fn an_object_whose_fixed_fields_are_not_the_journals_is_refused_by_name() {
        let assets = refused(|v| *field(item(field(v, "assets"), 0), "scale") = int(4));
        assert!(assets.contains("assets"), "{assets}");
        let terms = refused(|v| *field(field(v, "terms"), "lot") = int(1));
        assert!(terms.contains("terms"), "{terms}");
        let record_format = refused(|v| *field(v, "record_format") = int(2));
        assert!(record_format.contains("record format 2"), "{record_format}");
        let format = refused(|v| *field(v, "format") = int(0));
        assert!(format.contains("format 0"), "{format}");
        let rule_version = refused(|v| *field(v, "rule_version") = int(2));
        assert!(rule_version.contains("rule version 2"), "{rule_version}");
    }

    #[test]
    fn a_sealed_object_whose_copies_of_the_batch_disagree_is_refused_by_name() {
        let sealed = refused(|v| *field(field(v, "book"), "sealed") = ciborium::Value::Null);
        assert!(sealed.contains("sealed"), "{sealed}");
        let reference = refused(|v| *field(field(v, "book"), "reference") = int(5_996_001));
        assert!(reference.contains("reference"), "{reference}");
        let batch = refused(|v| {
            let orders = field(field(field(field(v, "book"), "engine"), "sealed"), "orders");
            *field(item(orders, 0), "batch") = int(999);
        });
        assert!(batch.contains("batch"), "{batch}");
        let placed = refused(|v| {
            let ciborium::Value::Array(placed) = field(field(v, "book"), "placed") else {
                panic!("an array")
            };
            placed.pop();
        });
        assert!(placed.contains("placed"), "{placed}");
    }

    #[test]
    fn an_object_fits_only_the_record_whose_position_and_hash_it_names() {
        let (bytes, _) = published();
        let (head, _) = decode(&bytes).expect("decodes").into_parts();
        placed(head, head.position, head.hash).expect("the record it covers");
        let other_hash = RecordHash::from_bytes([1; 32]);
        assert!(
            placed(head, head.position, other_hash)
                .expect_err("record B's hash")
                .contains("hash")
        );
        let other_generation = Position::new(
            fbx_journal::Generation::new(head.position.generation().get() ^ 1),
            head.position.seq(),
        );
        assert!(
            placed(head, other_generation, head.hash)
                .expect_err("another generation")
                .contains("position")
        );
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
