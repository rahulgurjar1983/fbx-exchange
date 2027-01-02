use std::collections::BTreeMap;

use fbx_budget::{Op, Threshold};
use fbx_core::PriceRule;
use fbx_core::engine::Engine;
use fbx_io::{JournalDb, SegmentStore};
use fbx_journal::{
    Body, Chain, Checkpoint, ETH_BOOK, MAX_JSON_INT, Position, SNAPSHOT_FORMAT_2,
    SNAPSHOT_FORMAT_5, SNAPSHOT_FORMATS, option_snapshot_encoding,
};
use sha2::{Digest, Sha256};

use crate::book::Book;
use crate::book::options::Options;
use crate::encoding3;
use crate::encoding4;
use crate::error::WriterError;
use crate::replay::{StartReplay, Window, start_after};
use crate::restore4;

/// The snapshot encoding this writer makes and can check (record format 1, section 8).
pub const FORMAT: u32 = encoding3::FORMAT;

pub(crate) const OPTIONS_ENCODING: u32 = option_snapshot_encoding();

pub(crate) fn encode(head: Checkpoint, book: &Book) -> Result<Vec<u8>, WriterError> {
    require_legacy_book(book)?;
    encoding3::encode(head, book)
}

/// Encodes a record format 2 writer's state in encoding 4 (record format 2, section 6).
///
/// A pilot-rules journal's `pilot` map carries plan 1zr's house operations, failed executions,
/// indices and sender nonces, and every receipt's and spender's gas. Each authorization's `time` and
/// `time_high`, each owner wallet's `time_high` and the day's credits are written (plan 1zs
/// section 4, slice 15 part 1), so a restore rebuilds every clock-derived answer exactly.
pub(crate) fn encode_4(head: Checkpoint, book: &Book) -> Result<Vec<u8>, WriterError> {
    require_legacy_book(book)?;
    let state = encoding4::state(head, book).map_err(WriterError::unexpected)?;
    encoding4::encode_state(&state).map_err(WriterError::unexpected)
}

/// Encodes a record format 2 writer's state in encoding 5: encoding 4's state with
/// `book.batches` projected to K (spec 001zz section 5, S2). A writer writes it only once its
/// book is pruned; S2a never makes the switch itself.
pub(crate) fn encode_5(head: Checkpoint, book: &Book) -> Result<Vec<u8>, WriterError> {
    require_legacy_book(book)?;
    let state = encoding4::state_5(head, book).map_err(WriterError::unexpected)?;
    encoding4::encode_state_5(&state).map_err(WriterError::unexpected)
}

fn encode_4_in_options(head: Checkpoint, book: &Book) -> Result<Vec<u8>, WriterError> {
    let state = encoding4::state(head, book).map_err(WriterError::unexpected)?;
    encoding4::encode_state_in_options(&state).map_err(WriterError::unexpected)
}

fn encode_5_in_options(head: Checkpoint, book: &Book) -> Result<Vec<u8>, WriterError> {
    let state = encoding4::state_5(head, book).map_err(WriterError::unexpected)?;
    encoding4::encode_state_5_in_options(&state).map_err(WriterError::unexpected)
}

/// Encoding 6, the one snapshot of a format-3 generation (plan 1zzk, rule 48): canonical JSON of
/// the BTC/USDT spot projection, the option state when it differs from the opening state, and the
/// state of every other listed spot book by typed id.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EncodingSix {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    books: BTreeMap<String, String>,
    format: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    options: Option<Options>,
    spot: String,
    spot_format: u32,
}

/// What encoding 6's bytes hold once read: the spot state, the option state if the snapshot
/// holds any, and each other book's state bytes by typed id.
#[derive(Debug)]
pub(crate) struct Decoded6 {
    pub(crate) state: encoding4::Value,
    pub(crate) options: Option<Options>,
    pub(crate) books: BTreeMap<String, Vec<u8>>,
}

fn snapshot_hex(bytes: &[u8]) -> String {
    let encoding4::Value::Text(hex) = encoding4::build::hex(bytes) else {
        unreachable!("hex encoding is text");
    };
    hex
}

fn snapshot_unhex(text: &str, what: &str) -> Result<Vec<u8>, String> {
    let bytes = (0..text.len())
        .step_by(2)
        .map(|start| {
            text.get(start..start.saturating_add(2))
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or_else(|| format!("invalid encoding 6 {what} bytes"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if snapshot_hex(&bytes) != text {
        return Err(format!("noncanonical encoding 6 {what} bytes"));
    }
    Ok(bytes)
}

pub(crate) fn encode_6(head: Checkpoint, book: &Book) -> Result<Vec<u8>, WriterError> {
    let options = match book.options.as_ref() {
        Some(options) => {
            options
                .check(book.engine.ledger())
                .map_err(WriterError::unexpected)?;
            (!options.is_opening()).then(|| options.clone())
        }
        None => None,
    };
    if book.engine.eth_unlisted_funds() {
        return Err(WriterError::unexpected(
            "paper ETH is held while the ETH book is not listed",
        ));
    }
    let (spot, spot_format) = if book.pruned {
        (encode_5_in_options(head, book)?, SNAPSHOT_FORMAT_5)
    } else {
        (encode_4_in_options(head, book)?, SNAPSHOT_FORMAT_2)
    };
    let mut books = BTreeMap::new();
    if let Some((state, funds)) = book.engine.eth_state() {
        let bytes = encoding3::spot_book_bytes(state, funds).map_err(WriterError::unexpected)?;
        books.insert(ETH_BOOK.to_owned(), snapshot_hex(&bytes));
    }
    let envelope = EncodingSix {
        books,
        format: OPTIONS_ENCODING,
        options,
        spot: snapshot_hex(&spot),
        spot_format,
    };
    let sorted = serde_json::to_value(envelope).map_err(WriterError::unexpected)?;
    serde_json::to_vec(&sorted).map_err(WriterError::unexpected)
}

pub(crate) fn decode_6(bytes: &[u8]) -> Result<Decoded6, String> {
    let envelope: EncodingSix = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let sorted = serde_json::to_value(&envelope).map_err(|error| error.to_string())?;
    if envelope.format != OPTIONS_ENCODING
        || serde_json::to_vec(&sorted).map_err(|error| error.to_string())? != bytes
    {
        return Err("noncanonical encoding 6".to_owned());
    }
    if envelope.options.as_ref().is_some_and(Options::is_opening) {
        return Err(
            "encoding 6 holds option state equal to the opening state, which has no member"
                .to_owned(),
        );
    }
    let spot = snapshot_unhex(&envelope.spot, "spot")?;
    let state = match envelope.spot_format {
        SNAPSHOT_FORMAT_2 => encoding4::decode_in_options(&spot)?,
        SNAPSHOT_FORMAT_5 => encoding4::decode_5_in_options(&spot)?,
        _ => return Err("invalid encoding 6 spot format".to_owned()),
    };
    let mut books = BTreeMap::new();
    for (id, hex) in &envelope.books {
        if id != ETH_BOOK {
            return Err(format!("encoding 6 holds a book that is not listed: {id}"));
        }
        books.insert(id.clone(), snapshot_unhex(hex, "book")?);
    }
    Ok(Decoded6 {
        state,
        options: envelope.options,
        books,
    })
}

/// Lists in `engine` every spot book other than BTC/USDT that encoding 6 holds.
///
/// # Errors
///
/// Fails, listing no further book, if a book is not one the exchange lists or its state is not
/// the canonical bytes of a state the writer could have made.
pub(crate) fn restore_books(
    engine: &mut Engine,
    books: &BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    for (id, bytes) in books {
        if id != ETH_BOOK {
            return Err(format!("encoding 6 holds a book that is not listed: {id}"));
        }
        let (state, funds) = encoding3::spot_book_from_bytes(bytes)?;
        engine.restore_eth(state, funds)?;
    }
    Ok(())
}

fn require_legacy_book(book: &Book) -> Result<(), WriterError> {
    if book
        .engine
        .market(fbx_core::engine::SpotMarket::EthUsdt)
        .is_some()
    {
        return Err(WriterError::unexpected(
            "the ETH book requires snapshot encoding 6",
        ));
    }
    Ok(())
}

/// The zstd level a compressed snapshot is written at (plan 1zz S1b): 16.7 times smaller than
/// the pilot's object of 2026-12-11 in 0.31 s on a t3.small (RIG-RUN C, libzstd 1.5.7).
const LEVEL: i32 = 3;

/// The object a compressed snapshot stores: `bytes` as one zstd frame at [`LEVEL`]. The same
/// bytes always give the same object, so a retried put finds its own bytes.
pub(crate) fn compress(bytes: &[u8]) -> Result<Vec<u8>, WriterError> {
    zstd::bulk::compress(bytes, LEVEL)
        .map_err(|e| WriterError::unexpected(format!("the snapshot did not compress: {e}")))
}

/// What one snapshot of a grown state took, step by step (plan 1zz S1b).
#[derive(Debug, Clone, Copy)]
pub struct SnapshotTimings {
    /// The encoding-4 bytes' length.
    pub encoded_bytes: usize,
    /// The compressed object's length.
    pub compressed_bytes: usize,
    /// Encoding and checking the state and taking its digest, as the writer's snapshot does.
    pub encode: std::time::Duration,
    /// Compressing the bytes, as the writer's snapshot does next.
    pub compress: std::time::Duration,
    /// Decompressing the object under the ceiling, as a start does.
    pub decompress: std::time::Duration,
    /// Decoding the bytes and restoring a book from them, as a start does next.
    pub decode: std::time::Duration,
}

/// Times one hourly snapshot of a grown record format 2 state, for `examples/snapshot_speed.rs`
/// (plan 1zz S1b): encoding 4, the encoding of a journal launched with custody terms.
///
/// The state is the encoding-4 one `state` holds, with `batches` more batch entries after its
/// own, two sequence numbers apart, and `finished` filled orders naming the newest of them.
///
/// # Errors
///
/// Fails if `state` is not encoding-4 bytes, if the grown state does not encode, or if the
/// object does not decompress under the ceiling to the bytes encoded.
pub fn snapshot_timings(
    state: &[u8],
    batches: u64,
    finished: u64,
) -> Result<SnapshotTimings, String> {
    let value = encoding4::decode(state)?;
    let (head, mut book) = encoding4::parts(&value)?;
    grow(head, &mut book, batches, finished)?;
    timed(
        &|| encode_4(head, &book).map_err(|e| e.to_string()),
        &|bytes| encoding4::parts(&encoding4::decode(bytes)?).map(|_parts| ()),
    )
}

/// Times one encoding-5 snapshot of a grown record format 2 state, for `examples/snapshot_speed.rs`.
///
/// It is the switch (spec 001zz section 5, S2b), encoding 5 of a book not yet pruned, or with
/// `pruned` a snapshot after it, of a book holding K's batches alone.
///
/// The state is grown as [`snapshot_timings`] grows its state.
///
/// # Errors
///
/// Fails if `state` is not encoding-4 bytes, if the grown state does not encode, or if the
/// object does not decompress under the ceiling to the bytes encoded.
pub fn snapshot_timings_5(
    state: &[u8],
    batches: u64,
    finished: u64,
    pruned: bool,
) -> Result<SnapshotTimings, String> {
    let value = encoding4::decode(state)?;
    let (head, mut book) = encoding4::parts(&value)?;
    grow(head, &mut book, batches, finished)?;
    if pruned {
        book.switch_pruned();
    }
    timed(
        &|| encode_5(head, &book).map_err(|e| e.to_string()),
        &|bytes| encoding4::decode_5(bytes).map(|_v| ()),
    )
}

/// Times one hourly snapshot of a grown record format 1 state, for `examples/snapshot_speed.rs`
/// (plan 1zz S1b): encoding 3, the encoding of a journal launched without custody terms, as the
/// pilot's is.
///
/// The state is the encoding-3 one `state` holds, grown as [`snapshot_timings`] grows its state.
///
/// # Errors
///
/// Fails if `state` is not encoding-3 bytes, if the grown state does not encode, or if the
/// object does not decompress under the ceiling to the bytes encoded.
pub fn snapshot_timings_3(
    state: &[u8],
    batches: u64,
    finished: u64,
) -> Result<SnapshotTimings, String> {
    let (head, mut book) = encoding3::decode(state)?.into_parts()?;
    grow(head, &mut book, batches, finished)?;
    timed(
        &|| encode(head, &book).map_err(|e| e.to_string()),
        &|bytes| encoding3::decode(bytes)?.into_parts().map(|_parts| ()),
    )
}

/// Adds `batches` batch entries after the book's own, two sequence numbers apart, and `finished`
/// filled orders naming the newest of them.
fn grow(head: Checkpoint, book: &mut Book, batches: u64, finished: u64) -> Result<(), String> {
    let generation = head.position.generation();
    let first = book
        .batches
        .keys()
        .next_back()
        .copied()
        .unwrap_or_default()
        .saturating_add(2);
    let mut newest = first;
    for n in 0..batches {
        newest = n.saturating_mul(2).saturating_add(first);
        book.batches
            .insert(newest, Position::new(generation, newest));
    }
    let mut st = book.engine.state();
    let account = *st
        .accounts
        .keys()
        .next()
        .ok_or_else(|| "the state holds no account".to_owned())?;
    let after = st.gone.keys().next_back().map_or(0, |id| id.get());
    for i in 0..finished {
        st.gone.insert(
            fbx_core::OrderId::new(after.saturating_add(u128::from(i)).saturating_add(1)),
            (
                account,
                fbx_core::engine::Gone::Filled,
                Some(fbx_core::BatchId::new(newest)),
            ),
        );
    }
    book.engine = fbx_core::engine::Engine::from_state(book.engine.config(), st);
    Ok(())
}

/// Times `encode` with the digest, the compression, the decompression under the ceiling, and
/// `decode`, as the writer's snapshot and a start do them.
fn timed(
    encode: &dyn Fn() -> Result<Vec<u8>, String>,
    decode: &dyn Fn(&[u8]) -> Result<(), String>,
) -> Result<SnapshotTimings, String> {
    let clock = std::time::Instant::now();
    let bytes = encode()?;
    let named = digest(&bytes);
    let encoded = clock.elapsed();
    let clock = std::time::Instant::now();
    let packed = compress(&bytes).map_err(|e| e.to_string())?;
    let compressed = clock.elapsed();
    let clock = std::time::Instant::now();
    let back = decompress(&packed)?;
    let decompressed = clock.elapsed();
    if digest(&back) != named {
        return Err("the object decompressed to other bytes".to_owned());
    }
    let clock = std::time::Instant::now();
    decode(&back)?;
    let decoded = clock.elapsed();
    Ok(SnapshotTimings {
        encoded_bytes: bytes.len(),
        compressed_bytes: packed.len(),
        encode: encoded,
        compress: compressed,
        decompress: decompressed,
        decode: decoded,
    })
}

/// The SHA-256 a snapshot record names its bytes by.
pub(crate) fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// The bytes a compressed snapshot object holds (plan 1zz S1): a zstd stream read until its
/// end or until more than [`fbx_budget::SNAPSHOT_BYTES_MAX`] bytes came out, whichever is first.
/// An object that is not a whole zstd stream is unreadable, and one that holds more than the
/// ceiling is refused naming it; at most the ceiling and one byte more are ever held.
pub(crate) fn decompress(packed: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let ceiling = fbx_budget::SNAPSHOT_BYTES_MAX;
    let most = u64::try_from(ceiling)
        .ok()
        .and_then(|c| c.checked_add(1))
        .ok_or_else(|| "the ceiling does not fit a read limit".to_owned())?;
    let decoder = zstd::stream::read::Decoder::with_buffer(packed)
        .map_err(|e| format!("unreadable as zstd: {e}"))?;
    let mut out = Vec::new();
    decoder
        .take(most)
        .read_to_end(&mut out)
        .map_err(|e| format!("unreadable as zstd: {e}"))?;
    if out.len() > ceiling {
        return Err(format!(
            "it decompresses past the ceiling of {ceiling} bytes (SNAPSHOT_BYTES_MAX)"
        ));
    }
    Ok(out)
}

/// The bytes the journal names, from a compressed object: decompressed under the ceiling, then
/// checked against the named digest.
fn unpacked(packed: &[u8], named: [u8; 32]) -> Result<Vec<u8>, String> {
    let bytes = decompress(packed)?;
    if digest(&bytes) != named {
        return Err("the object's digest is not the one named".to_owned());
    }
    Ok(bytes)
}

/// A snapshot read, with an object past its read bound turned into the reason to pass it over;
/// any other storage error stays an error.
fn within(
    read: Result<Option<Vec<u8>>, fbx_io::IoError>,
) -> Result<Result<Option<Vec<u8>>, String>, fbx_io::IoError> {
    match read {
        Ok(found) => Ok(Ok(found)),
        Err(e) if e.is_past_read_bound() => Ok(Err(e.to_string())),
        Err(e) => Err(e),
    }
}

/// Why a position's compressed object was passed over, naming its key.
fn compressed_passed_over(covers: Position, why: &str) -> String {
    format!("{}: {why}", fbx_io::compressed_snapshot_key(covers))
}

/// What a restart found: the snapshot it started from, if any, and the named snapshots it
/// passed over, newest first, with the reason.
pub(crate) struct Restored {
    pub(crate) from: Option<(Position, Chain, Book, StartReplay)>,
    pub(crate) passed_over: Vec<(Position, String)>,
}

/// Rebuilds the writer from the newest snapshot the journal names whose bytes match its
/// digest and whose position and hash lie on the journal, then writes the records after it
/// again (spec 1 Records 6, "Restart"). A named snapshot that does not fit is passed over and
/// reported, and an older one is tried; with none, the caller replays from the launch. At each
/// position the compressed object is tried first and then the old key (plan 1zz S1): a
/// compressed object that is unreadable, past the ceiling or not the named bytes is reported by
/// its key and the old key at the same position is tried. Each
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
        if format != FORMAT
            && format != SNAPSHOT_FORMAT_2
            && format != SNAPSHOT_FORMAT_5
            && format != OPTIONS_ENCODING
        {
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
        match Box::pin(load(
            db,
            store,
            covers,
            named_digest,
            format,
            &mut passed_over,
        ))
        .await?
        {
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

/// The named bytes of the snapshot at `covers`: its compressed object's if that is usable, else
/// its old key's, each read after a lease check and decompressed or checked after another.
async fn named_bytes(
    db: &mut JournalDb,
    store: &SegmentStore,
    covers: Position,
    named: [u8; 32],
    passed_over: &mut Vec<(Position, String)>,
) -> Result<Result<Vec<u8>, String>, WriterError> {
    crate::writer::check(db, Threshold::Unit).await?;
    match within(store.compressed_snapshot(covers).await)? {
        Ok(Some(packed)) => {
            crate::writer::check(db, Threshold::Unit).await?;
            db.note(Op::Decode);
            match unpacked(&packed, named) {
                Ok(bytes) => return Ok(Ok(bytes)),
                Err(why) => passed_over.push((covers, compressed_passed_over(covers, &why))),
            }
        }
        Ok(None) => {}
        Err(why) => passed_over.push((covers, compressed_passed_over(covers, &why))),
    }
    crate::writer::check(db, Threshold::Unit).await?;
    let bytes = match within(store.snapshot(covers).await)? {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(Err("the object is missing".to_owned())),
        Err(why) => return Ok(Err(why)),
    };
    crate::writer::check(db, Threshold::Unit).await?;
    db.note(Op::Decode);
    if digest(&bytes) != named {
        return Ok(Err("the object's digest is not the one named".to_owned()));
    }
    Ok(Ok(bytes))
}

async fn load(
    db: &mut JournalDb,
    store: &SegmentStore,
    covers: Position,
    named: [u8; 32],
    format: u32,
    passed_over: &mut Vec<(Position, String)>,
) -> Result<Result<(Position, Chain, Book, StartReplay), String>, WriterError> {
    let bytes = match Box::pin(named_bytes(db, store, covers, named, passed_over)).await? {
        Ok(bytes) => bytes,
        Err(why) => return Ok(Err(why)),
    };
    let restored = if format == SNAPSHOT_FORMAT_2 {
        match encoding4::decode(&bytes) {
            Ok(state) => restore4::restore(db, &state).await?,
            Err(why) => Err(why),
        }
    } else if format == SNAPSHOT_FORMAT_5 {
        match encoding4::decode_5(&bytes) {
            Ok(state) => restore4::restore(db, &state).await?,
            Err(why) => Err(why),
        }
    } else if format == OPTIONS_ENCODING {
        match decode_6(&bytes) {
            Ok(decoded) => match restore4::restore_with_options(db, &decoded.state, true).await? {
                Ok((head, mut book)) => {
                    crate::writer::check(db, Threshold::Unit).await?;
                    let upgraded = db
                        .newest_of_kind("format_upgrade", 0, head.position.seq())
                        .await?;
                    let Some((house, upgraded_at, time)) = upgraded.and_then(|record| {
                        if let Body::OptionsUpgrade {
                            settlement_house, ..
                        } = record.body
                        {
                            Some((settlement_house, record.position.seq(), record.time))
                        } else {
                            None
                        }
                    }) else {
                        return Ok(Err(
                            "encoding 6 has no format-3 upgrade in its chain".to_owned()
                        ));
                    };
                    let options = decoded.options.unwrap_or_else(|| {
                        let mut options = Options::new(house, time);
                        if let Some(last) = book.confirmed.last {
                            options.confirm(last);
                        }
                        options
                    });
                    if house != options.house() || options.confirmed() != book.confirmed.last {
                        return Ok(Err(
                            "encoding 6 house or confirmation differs from its chain".to_owned(),
                        ));
                    }
                    if let Err(why) = options.restore(&mut book.engine) {
                        return Ok(Err(why));
                    }
                    if let Err(why) = restore_books(&mut book.engine, &decoded.books) {
                        return Ok(Err(why));
                    }
                    book.sealed_rule = match book.sealed {
                        Some(sealed) if sealed.seq() > upgraded_at => PriceRule::SecondPrice,
                        _ => PriceRule::AggressorLimit,
                    };
                    book.options = Some(options);
                    Ok((head, book))
                }
                Err(why) => Err(why),
            },
            Err(why) => Err(why),
        }
    } else {
        encoding3::decode(&bytes).and_then(encoding3::Object::into_parts)
    };
    let (head, book) = match restored {
        Ok(parts) => parts,
        Err(why) => return Ok(Err(why)),
    };
    let mut tail = Window::leased(covers.seq());
    tail.fill(db).await?;
    let Some(first) = tail.front().filter(|r| r.position == covers) else {
        return Ok(Err("its position is not in the journal".to_owned()));
    };
    let hash = first.hash()?;
    let first_format = first.format;
    if let Err(why) = placed(head, covers, hash) {
        return Ok(Err(why));
    }
    tail.skip_front();
    crate::writer::check(db, Threshold::Unit).await?;
    let used = db.generations_through(covers.seq()).await?;
    let (chain, book, read) = start_after(
        db,
        tail,
        Chain::resume(head, first_format, Some(format)),
        book,
        used,
    )
    .await?;
    Ok(Ok((covers, chain, book, read)))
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

/// Why bytes the journal names do not decode in their encoding, if they do not; an encoding this
/// writer has no decoder for passes on its digest alone.
fn undecodable(format: u32, bytes: &[u8]) -> Option<String> {
    if format == FORMAT {
        encoding3::decode(bytes).err()
    } else if format == encoding4::FORMAT {
        encoding4::decode(bytes).err()
    } else if format == encoding4::FORMAT_5 {
        encoding4::decode_5(bytes).err()
    } else if format == OPTIONS_ENCODING {
        decode_6(bytes).err()
    } else {
        None
    }
}

/// Every journal-named snapshot whose object is missing, unreadable or not the named bytes. A
/// position's compressed object, if any, is read first and reported by its key when it is
/// unusable (plan 1zz S1); the old key is then read as a start would read it.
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
        match within(store.compressed_snapshot(covers).await)? {
            Ok(Some(packed)) => match unpacked(&packed, named_digest) {
                Ok(bytes) => {
                    if let Some(why) = undecodable(format, &bytes) {
                        found.push((covers, compressed_passed_over(covers, &why)));
                    }
                    continue;
                }
                Err(why) => found.push((covers, compressed_passed_over(covers, &why))),
            },
            Ok(None) => {}
            Err(why) => found.push((covers, compressed_passed_over(covers, &why))),
        }
        match within(store.snapshot(covers).await)? {
            Err(why) => found.push((covers, why)),
            Ok(None) => found.push((covers, "the object is missing".to_owned())),
            Ok(Some(bytes)) if digest(&bytes) != named_digest => {
                found.push((
                    covers,
                    "the object's digest is not the one named".to_owned(),
                ));
            }
            Ok(Some(bytes)) => {
                if let Some(why) = undecodable(format, &bytes) {
                    found.push((covers, why));
                }
            }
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
    fn the_compressed_read_bound_is_zstds_worst_case_for_the_ceiling() {
        assert_eq!(
            fbx_budget::SNAPSHOT_COMPRESSED_BYTES_MAX,
            zstd::zstd_safe::compress_bound(fbx_budget::SNAPSHOT_BYTES_MAX)
        );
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
    const SIX: &str = include_str!("../../../check/snapshot_encoding_6.json");
    const FOUR: &str = include_str!("../../../check/snapshot_encoding_4.hex");

    fn six_cases() -> Vec<(String, Vec<u8>, String)> {
        let doc: serde_json::Value = serde_json::from_str(SIX).expect("the vectors parse");
        doc["cases"]
            .as_array()
            .expect("cases")
            .iter()
            .map(|case| {
                (
                    case["name"].as_str().expect("name").to_owned(),
                    bytes_of_hex(case["hex"].as_str().expect("hex")),
                    case["sha256"].as_str().expect("sha256").to_owned(),
                )
            })
            .collect()
    }

    fn spot_book() -> (Checkpoint, Book) {
        let state = encoding4::decode(&bytes_of_hex(FOUR)).expect("the oracle's bytes");
        encoding4::parts(&state).expect("the parts")
    }

    fn house() -> fbx_core::AccountId {
        fbx_core::AccountId::new(u128::from_be_bytes([0xa1; 16]))
    }

    #[test]
    fn encoding_6_of_a_generation_with_only_btc_and_no_option_state_has_neither_member() {
        let (name, bytes, sha) = six_cases().remove(0);
        let (head, book) = spot_book();
        assert!(book.options.is_none());
        let encoded = encode_6(head, &book).expect(&name);
        assert_eq!(encoded, bytes);
        assert_eq!(hex(&digest(&encoded)), sha);
        let text = String::from_utf8(encoded).expect("JSON");
        assert!(
            !text.contains("options") && !text.contains("books"),
            "{text}"
        );
    }

    #[test]
    fn encoding_6_holds_a_listed_eth_book_by_its_typed_id() {
        let (name, bytes, sha) = six_cases().remove(1);
        let (head, mut book) = spot_book();
        assert!(book.engine.enable_eth_spot());
        let encoded = encode_6(head, &book).expect(&name);
        assert_eq!(encoded, bytes);
        assert_eq!(hex(&digest(&encoded)), sha);
        assert!(
            String::from_utf8(encoded)
                .expect("JSON")
                .contains(r#""books":{"ETH-USDT":""#)
        );
    }

    #[test]
    fn restoring_each_pinned_encoding_6_and_encoding_it_again_gives_the_same_bytes() {
        let cases = six_cases();
        assert_eq!(cases.len(), 3);
        for (name, bytes, sha) in cases {
            assert_eq!(hex(&digest(&bytes)), sha, "{name}");
            let decoded = decode_6(&bytes).unwrap_or_else(|why| panic!("{name}: {why}"));
            let (head, mut book) = encoding4::parts(&decoded.state).expect("the parts");
            restore_books(&mut book.engine, &decoded.books)
                .unwrap_or_else(|why| panic!("{name}: {why}"));
            assert_eq!(encode_6(head, &book).expect(&name), bytes, "{name}");
        }
    }

    #[test]
    fn option_state_that_differs_from_the_opening_state_is_written_and_read_back() {
        let (head, mut book) = spot_book();
        let upgraded = fbx_journal::UtcMicros::new(1_793_836_800_000_000);
        book.options = Some(Options::new(house(), upgraded));
        let opening = encode_6(head, &book).expect("an opening state");
        assert_eq!(
            opening,
            six_cases().remove(0).1,
            "the opening state has one byte form"
        );
        let mut funded = Options::new(house(), upgraded);
        funded.mark_funded(house());
        book.options = Some(funded.clone());
        let bytes = encode_6(head, &book).expect("a funded house");
        assert_ne!(bytes, opening);
        assert!(
            String::from_utf8(bytes.clone())
                .expect("JSON")
                .contains(r#""options":{"#)
        );
        let decoded = decode_6(&bytes).expect("reads back");
        assert_eq!(decoded.options, Some(funded));
        assert!(decoded.books.is_empty());
    }

    #[test]
    fn encoding_6_refuses_a_second_byte_form_or_an_unlisted_book() {
        let (_, bytes, _) = six_cases().remove(1);
        let text = String::from_utf8(bytes.clone()).expect("JSON");
        let upgraded = fbx_journal::UtcMicros::new(1_793_836_800_000_000);
        let opening = serde_json::to_value(Options::new(house(), upgraded))
            .expect("JSON")
            .to_string();
        let with_opening = text.replacen(
            r#""format":6"#,
            &format!(r#""format":6,"options":{opening}"#),
            1,
        );
        decode_6(with_opening.as_bytes())
            .expect_err("an options member equal to the opening state");
        decode_6(text.replace("ETH-USDT", "SOL-USDT").as_bytes())
            .expect_err("a book that is not listed");
        decode_6(text.replacen(",\"spot_format\":4", "", 1).as_bytes())
            .expect_err("a missing member");
        let mut loose = bytes;
        loose.insert(0, b' ');
        decode_6(&loose).expect_err("bytes that are not the canonical form");
        let decoded = decode_6(text.as_bytes()).expect("the pinned bytes");
        let (_, mut book) = spot_book();
        let mut tampered = decoded.books.clone();
        tampered.get_mut("ETH-USDT").expect("ETH").pop();
        restore_books(&mut book.engine, &tampered).expect_err("state bytes that are cut short");
        assert!(
            book.engine
                .market(fbx_core::engine::SpotMarket::EthUsdt)
                .is_none()
        );
    }
}
