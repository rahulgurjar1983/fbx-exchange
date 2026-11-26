#![no_main]

use fbx_journal::{Generation, Segment, SegmentKey};
use libfuzzer_sys::fuzz_target;
use serde_json::Value;

fn key_of(data: &[u8]) -> SegmentKey {
    let first = data.split(|b| *b == b'\n').next().unwrap_or_default();
    let value: Option<Value> = serde_json::from_slice(first).ok();
    let generation = value
        .as_ref()
        .and_then(|v| v.get("gen"))
        .and_then(Value::as_str)
        .and_then(|g| u128::from_str_radix(g, 16).ok())
        .unwrap_or_default();
    let seq = value
        .as_ref()
        .and_then(|v| v.get("seq"))
        .and_then(Value::as_u64)
        .unwrap_or(1);
    SegmentKey::new(Generation::new(generation), seq)
}

fuzz_target!(|data: &[u8]| {
    let key = key_of(data);
    let Ok(records) = Segment::parse(&key, data) else {
        return;
    };
    let lines: Vec<&[u8]> = data
        .strip_suffix(b"\n")
        .expect("an accepted segment ends in a line break")
        .split(|b| *b == b'\n')
        .collect();
    assert_eq!(
        lines.len(),
        records.len() + 1,
        "one line per record, then the trailer"
    );
    let first = records.first().expect("an accepted segment holds a record");
    assert_eq!(
        key.generation(),
        first.position.generation(),
        "the key names the generation"
    );
    assert_eq!(
        key.first(),
        first.position.seq(),
        "the key names the first record"
    );
    for (i, (record, line)) in records.iter().zip(&lines).enumerate() {
        assert_eq!(
            record
                .to_line()
                .expect("an accepted record encodes")
                .as_bytes(),
            *line,
            "record {i} is its line"
        );
        if i > 0 {
            let before = &records[i - 1];
            assert_eq!(
                record.prev,
                fbx_journal_fuzz::line_hash(lines[i - 1]),
                "record {i} names the hash of the line before"
            );
            assert_eq!(
                record.position.generation(),
                before.position.generation(),
                "one generation"
            );
            assert_eq!(
                Some(record.position.seq()),
                before.position.seq().checked_add(1),
                "consecutive numbers"
            );
        }
    }
    let end = fbx_journal_fuzz::line_hash(lines[records.len() - 1]);
    let trailer: Value = serde_json::from_slice(lines[records.len()]).expect("the trailer is JSON");
    let last = records.last().expect("a record");
    assert_eq!(
        trailer["segment"]["end_hash"],
        Value::String(end.to_string()),
        "the trailer names the last line's hash"
    );
    assert_eq!(
        trailer["segment"]["first"],
        Value::from(first.position.seq()),
        "the trailer names the first number"
    );
    assert_eq!(
        trailer["segment"]["last"],
        Value::from(last.position.seq()),
        "the trailer names the last number"
    );
    assert_eq!(
        Segment::cut(&records)
            .expect("accepted records cut again")
            .bytes(),
        data,
        "an accepted segment re-cuts to its own bytes"
    );
});
