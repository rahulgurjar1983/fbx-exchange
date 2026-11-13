//! The writer's state in encoding 4's JSON form.

use fbx_journal::Checkpoint;

use super::build::{hex, int, map, position, text};
use super::{FORMAT, Value, asset_list, read};
use crate::book::Book;
use crate::encoding3;

/// The writer's whole state at `head` as an encoding-4 state: refused before record format 2.
pub(crate) fn state(head: Checkpoint, book: &Book) -> Result<Value, String> {
    let ledgers = book
        .ledgers
        .as_ref()
        .ok_or("encoding 4 holds a record format 2 state; this one is format 1's")?;
    let parts = ledgers.encoding_4()?;
    let bytes = encoding3::book_bytes(book)?;
    let mut at = 0_usize;
    let book_value = read(&bytes, &mut at, 0)?;
    let null_or = |p: Option<fbx_journal::Position>| p.map_or(Value::Null, position);
    Ok(map([
        ("format", int(FORMAT)),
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
        (
            "confirmed",
            map([
                ("last", null_or(book.confirmed.last)),
                ("unconfirmed", null_or(book.confirmed.unconfirmed)),
            ]),
        ),
    ]))
}
