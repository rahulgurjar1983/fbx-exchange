//! The writer's state in encoding 4's JSON form.

use fbx_core::engine::EngineConfig;
use fbx_journal::{Checkpoint, Generation, Position, RecordHash};

use super::build::{hex, int, map, position, text};
use super::{FORMAT, FORMAT_5, Value, asset_list, book as book_bytes, get, number, read, text_str};
use crate::book::{Book, Confirmed};
use crate::encoding3;
use crate::ledgers::Ledgers;

/// The writer's whole state at `head` as an encoding-4 state: refused before record format 2.
pub(crate) fn state(head: Checkpoint, book: &Book) -> Result<Value, String> {
    state_as(head, book, FORMAT)
}

/// [`state`] in encoding 5, whose encoder projects `book.batches` to K.
pub(crate) fn state_5(head: Checkpoint, book: &Book) -> Result<Value, String> {
    state_as(head, book, FORMAT_5)
}

fn state_as(head: Checkpoint, book: &Book, format: u32) -> Result<Value, String> {
    let ledgers = book
        .ledgers
        .as_ref()
        .ok_or("encoding 4 holds a record format 2 state; this one is format 1's")?;
    let parts = ledgers.encoding_4()?;
    let bytes = if format == FORMAT_5 {
        encoding3::book_bytes_kept(book, &book.kept_batches())?
    } else {
        encoding3::book_bytes(book)?
    };
    let mut at = 0_usize;
    let book_value = read(&bytes, &mut at, 0)?;
    let null_or = |p: Option<fbx_journal::Position>| p.map_or(Value::Null, position);
    Ok(map([
        ("format", int(format)),
        ("position", position(head.position)),
        ("hash", hex(head.hash.as_bytes())),
        ("rule_version", int(book.open_version)),
        ("record_format", int(2_u8)),
        ("assets", asset_list()),
        ("rails", parts.rails),
        ("operators", parts.operators),
        ("limits", parts.limits),
        ("markets", parts.markets),
        ("markets_next", parts.markets_next),
        (
            "terms",
            map([
                ("product", text("spot")),
                ("base", text("BTC")),
                ("quote", text("USDT")),
                ("settlement", text("USDT")),
                ("tick", int(10_000_u16)),
                ("lot", int(10_000_u16)),
                ("max_lots", int(10_000_000_u32)),
                ("rule_version", int(parts.listed)),
                ("expiry", Value::Null),
                ("strike", Value::Null),
                ("option_type", Value::Null),
                ("exercise_style", Value::Null),
                ("settlement_style", Value::Null),
                ("instrument_id", Value::Null),
            ]),
        ),
        ("book", book_value),
        ("custody", parts.custody),
        ("keys", parts.keys),
        (
            "confirmed",
            map([
                ("last", null_or(book.confirmed.last)),
                ("unconfirmed", null_or(book.confirmed.unconfirmed)),
            ]),
        ),
    ]
    .into_iter()
    .chain(parts.pilot.map(|pilot| ("pilot", pilot)))))
}

fn bytes<const N: usize>(v: &Value, what: &str) -> Result<[u8; N], String> {
    let s = text_str(v);
    let raw: Vec<u8> = (0..s.len())
        .step_by(2)
        .map(|i| {
            s.get(i..i.saturating_add(2))
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or_else(|| format!("{what}: not hex"))
        })
        .collect::<Result<_, _>>()?;
    raw.try_into()
        .map_err(|_e| format!("{what}: not {N} bytes"))
}

fn position_of(v: &Value) -> Result<Option<Position>, String> {
    if *v == Value::Null {
        return Ok(None);
    }
    let seq = u64::try_from(number(get(v, "seq"))).map_err(|_e| "a negative seq")?;
    let generation = u128::from_be_bytes(bytes::<16>(get(v, "gen"), "generation")?);
    Ok(Some(Position::new(Generation::new(generation), seq)))
}

/// A writer's state from an encoding-4 state the decoder took: the head it covers and the book,
/// its ledgers as [`Ledgers::from_encoding_4`] makes them (record format 2, section 6).
pub(crate) fn parts(v: &Value) -> Result<(Checkpoint, Book), String> {
    let at = position_of(get(v, "position"))?.ok_or("no position")?;
    let head = Checkpoint::new(
        at,
        RecordHash::from_bytes(bytes::<32>(get(v, "hash"), "hash")?),
    );
    let mut book =
        encoding3::book_from_bytes(&book_bytes(get(v, "book"), FORMAT)?, EngineConfig::spec1())?;
    book.pruned = number(get(v, "format")) == i128::from(FORMAT_5);
    let ledgers = Ledgers::from_encoding_4(v, &book.engine)?;
    book.engine.set_config(ledgers.config());
    for account in ledgers.debtors() {
        book.engine.set_frozen(account, true);
    }
    book.ledgers = Some(ledgers);
    book.open_version =
        u32::try_from(number(get(v, "rule_version"))).map_err(|_e| "a rule version")?;
    book.markets_at = Some(at);
    let confirmed = get(v, "confirmed");
    book.confirmed = Confirmed {
        last: position_of(get(confirmed, "last"))?,
        unconfirmed: position_of(get(confirmed, "unconfirmed"))?,
    };
    Ok((head, book))
}
