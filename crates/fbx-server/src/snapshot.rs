use fbx_budget::{Op, Threshold};
use fbx_io::{JournalDb, SegmentStore};
use fbx_journal::{
    Body, Chain, Checkpoint, MAX_JSON_INT, Position, Record, SNAPSHOT_FORMAT_2, SNAPSHOT_FORMATS,
};
use sha2::{Digest, Sha256};

use crate::book::Book;
use crate::encoding3;
use crate::encoding4;
use crate::error::WriterError;
use crate::replay::{Lease, replay_after};
use crate::restore4;

/// The snapshot encoding this writer makes and can check (record format 1, section 8).
pub const FORMAT: u32 = encoding3::FORMAT;

pub(crate) fn encode(head: Checkpoint, book: &Book) -> Result<Vec<u8>, WriterError> {
    encoding3::encode(head, book)
}

/// Encodes a record format 2 writer's state in encoding 4 (record format 2, section 6).
///
/// A journal that holds a house operation is refused until S5 writes section 5's `pilot` map:
/// no such journal can snapshot today, since a mainnet journal may not launch and a rehearsal
/// journal is refused, so the refusal cannot strand one.
pub(crate) fn encode_4(head: Checkpoint, book: &Book) -> Result<Vec<u8>, WriterError> {
    if book.holds_house_operation() {
        return Err(WriterError::refused(
            "a snapshot of a house operation waits for plan 1zr's later slices: its pilot map (S5)",
        ));
    }
    let state = encoding4::state(head, book).map_err(WriterError::unexpected)?;
    encoding4::encode_state(&state).map_err(WriterError::unexpected)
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
/// reported, and an older one is tried; with none, the caller replays from the launch. Each
/// snapshot record is read alone, newest first, when it is tried, so a start reads one record
/// per snapshot tried, not every snapshot the journal names (plan 1zm).
pub(crate) async fn restore(
    db: &mut JournalDb,
    store: &SegmentStore,
) -> Result<Restored, WriterError> {
    let mut passed_over = Vec::new();
    let mut through = MAX_JSON_INT;
    loop {
        crate::writer::check(db, Threshold::Unit).await?;
        let Some(named) = db.newest_of_kind("snapshot", 0, through).await? else {
            break;
        };
        through = named.position.seq().saturating_sub(1);
        let Body::Snapshot {
            covers,
            digest: named_digest,
            format,
        } = named.body
        else {
            continue;
        };
        if format != FORMAT && format != SNAPSHOT_FORMAT_2 {
            let why = if SNAPSHOT_FORMATS.contains(&format) {
                format!(
                    "encoding {format} is passed over: this writer decodes only encoding {FORMAT}"
                )
            } else {
                format!("format {format} has no decoder here")
            };
            passed_over.push((covers, why));
            continue;
        }
        if covers.seq().checked_add(1) != Some(named.position.seq())
            || covers.generation() != named.position.generation()
        {
            passed_over.push((
                covers,
                "its record does not follow the record it covers".to_owned(),
            ));
            continue;
        }
        db.renew().await?;
        match Box::pin(load(db, store, covers, named_digest, format)).await? {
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
    format: u32,
) -> Result<Result<(Position, Chain, Book), String>, WriterError> {
    crate::writer::check(db, Threshold::Unit).await?;
    let Some(bytes) = store.snapshot(covers).await? else {
        return Ok(Err("the object is missing".to_owned()));
    };
    crate::writer::check(db, Threshold::Unit).await?;
    db.note(Op::Decode);
    if digest(&bytes) != named {
        return Ok(Err("the object's digest is not the one named".to_owned()));
    }
    let restored = if format == SNAPSHOT_FORMAT_2 {
        match encoding4::decode(&bytes) {
            Ok(state) => restore4::restore(db, &state).await?,
            Err(why) => Err(why),
        }
    } else {
        encoding3::decode(&bytes).and_then(encoding3::Object::into_parts)
    };
    let (head, book) = match restored {
        Ok(parts) => parts,
        Err(why) => return Ok(Err(why)),
    };
    let records = crate::replay::tail_from(db, covers.seq()).await?;
    let Some(first) = records.first().filter(|r| r.position == covers) else {
        return Ok(Err("its position is not in the journal".to_owned()));
    };
    let hash = first.hash()?;
    if let Err(why) = placed(head, covers, hash) {
        return Ok(Err(why));
    }
    let after: &[Record] = records.get(1..).unwrap_or_default();
    crate::writer::check(db, Threshold::Unit).await?;
    let used = db.generations_through(covers.seq()).await?;
    let (chain, book) = replay_after(
        Chain::resume(head, first.format),
        book,
        after,
        &mut Lease(db),
        used,
    )
    .await?;
    Ok(Ok((covers, chain, book)))
}

/// Whether an object naming `head` is the snapshot of the record at `covers` whose hash is
/// `hash`: its position must be that record's, both generation and sequence number, and its
/// hash that record's.
fn placed(head: Checkpoint, covers: Position, hash: fbx_journal::RecordHash) -> Result<(), String> {
    if head.position != covers {
        return Err(format!(
            "its position {} is not the record's {covers}",
            head.position
        ));
    }
    if head.hash != hash {
        return Err("its hash is not the hash of the record it covers".to_owned());
    }
    Ok(())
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
                if let Err(why) = encoding3::decode(&bytes) {
                    found.push((covers, why));
                }
            }
            Some(bytes) if format == encoding4::FORMAT => {
                if let Err(why) = encoding4::decode(&bytes) {
                    found.push((covers, why));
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
    use crate::encoding3::{Object, decode};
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
        let bytes = hex
            .as_bytes()
            .chunks(2)
            .map(|pair| {
                u8::from_str_radix(std::str::from_utf8(pair).expect("ASCII"), 16).expect("hex")
            })
            .collect();
        (bytes, sha.to_owned())
    }

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write;
        bytes.iter().fold(String::new(), |mut s, b| {
            write!(s, "{b:02x}").expect("writing to a String cannot fail");
            s
        })
    }

    #[test]
    fn the_rust_encoder_makes_the_oracles_bytes_from_its_state() {
        let (bytes, sha) = published();
        let state: serde_json::Value = serde_json::from_str(STATE).expect("the state parses");
        let object: Object =
            serde_json::from_value(state).expect("the state is an encoding-3 object");
        let (head, book) = object.into_parts().expect("the parts");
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
    fn an_encoding_3_answer_rejected_by_a_format_2_name_is_refused() {
        for name in ["frozen", "price_range", "value_too_large", "faucet_empty"] {
            let why = refused(|v| {
                let accounts = field(field(field(v, "book"), "engine"), "accounts");
                let answer = item(item(field(item(item(accounts, 0), 1), "answers"), 3), 1);
                *field(field(answer, "reply"), "reason") = ciborium::Value::Text(name.to_owned());
            });
            assert!(why.contains(name), "{name}: {why}");
        }
    }

    #[test]
    fn an_encoding_3_amount_past_2_64_is_refused_by_its_range() {
        let past = ciborium::Value::Tag(
            2,
            Box::new(ciborium::Value::Bytes(vec![1, 0, 0, 0, 0, 0, 0, 0, 0])),
        );
        let funds = refused(|v| {
            let accounts = field(field(field(v, "book"), "engine"), "accounts");
            let ciborium::Value::Array(entry) = item(accounts, 0) else {
                panic!("an account pair")
            };
            *field(field(&mut entry[1], "funds"), "usdt_available") = past.clone();
        });
        assert!(funds.contains("over 2^64 - 1"), "{funds}");
        let fee = refused(|v| {
            *field(field(field(v, "book"), "engine"), "fee_account") = past.clone();
        });
        assert!(fee.contains("over 2^64 - 1"), "{fee}");
    }

    fn bytes_of_hex(text: &str) -> Vec<u8> {
        let hex = text.lines().next().expect("the bytes");
        hex.as_bytes()
            .chunks(2)
            .map(|pair| {
                u8::from_str_radix(std::str::from_utf8(pair).expect("ASCII"), 16).expect("hex")
            })
            .collect()
    }

    fn zeros_compressed(n: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let zeros = std::io::Read::take(std::io::repeat(0), u64::try_from(n).expect("fits"));
        zstd::stream::copy_encode(zeros, &mut out, 3).expect("zstd compresses");
        out
    }

    #[test]
    fn every_published_fixture_round_trips_through_zstd_under_the_ceiling() {
        for published in [
            include_str!("../../../check/snapshot_encoding_3.hex"),
            include_str!("../../../check/snapshot_encoding_4.hex"),
            include_str!("../../../check/snapshot_encoding_4_mainnet.hex"),
            include_str!("../../../check/snapshot_encoding_4_mainnet_edge.hex"),
            include_str!("../../../check/snapshot_encoding_4_pilot_eth.hex"),
        ] {
            let bytes = bytes_of_hex(published);
            let packed = zstd::encode_all(bytes.as_slice(), 3).expect("zstd compresses");
            assert_eq!(decompress(&packed).expect("it decompresses"), bytes);
        }
    }

    #[test]
    fn a_compressed_object_past_the_ceiling_or_unreadable_is_refused_by_name() {
        let ceiling = fbx_budget::SNAPSHOT_BYTES_MAX;
        assert_eq!(ceiling, 512 * 1024 * 1024, "plan 1zz S1: 512 MiB");
        assert_eq!(
            decompress(&zeros_compressed(ceiling))
                .expect("an object of exactly the ceiling")
                .len(),
            ceiling
        );
        let past = decompress(&zeros_compressed(ceiling + 1)).expect_err("one byte past it");
        assert!(
            past.contains("ceiling") && past.contains(&ceiling.to_string()),
            "{past}"
        );
        let garbage = decompress(b"not a zstd frame").expect_err("not zstd");
        assert!(garbage.contains("unreadable"), "{garbage}");
        let (bytes, _) = published();
        let packed = zstd::encode_all(bytes.as_slice(), 3).expect("zstd compresses");
        let cut = decompress(&packed[..packed.len() / 2]).expect_err("a cut frame");
        assert!(cut.contains("unreadable"), "{cut}");
    }

    #[test]
    fn an_object_fits_only_the_record_whose_position_and_hash_it_names() {
        let (bytes, _) = published();
        let (head, _) = decode(&bytes)
            .expect("decodes")
            .into_parts()
            .expect("the parts");
        placed(head, head.position, head.hash).expect("the record it covers");
        let lines: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../fbx-journal/tests/record_lines.json"))
                .expect("the published lines");
        let other_hash: RecordHash = lines[1]["hash"]
            .as_str()
            .expect("record B's hash")
            .parse()
            .expect("64 hex");
        assert_ne!(other_hash, head.hash);
        assert!(
            placed(head, head.position, other_hash)
                .expect_err("record B's hash, a record on the chain")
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
}
