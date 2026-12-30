#![doc = "The canonical lines, chain and seal commitments of record format 3."]

use fbx_core::Rotation;
use fbx_journal::{
    Checkpoint, Generation, Position, Record, SealedState, Segment, Stop, UtcMicros, walk,
};
use serde_json::Value;

const VECTORS: &str = include_str!("record_lines_format3.json");

fn vectors() -> Value {
    serde_json::from_str(VECTORS).expect("format-3 vectors")
}

#[test]
fn format_3_lines_round_trip_through_the_active_chain() {
    let fixture = vectors();
    let rows = fixture["lines"].as_array().expect("fixture rows");
    let records: Vec<_> = rows
        .iter()
        .map(|row| {
            let line = row["line"].as_str().expect("line");
            let record = Record::parse_line(line).unwrap_or_else(|error| panic!("{line}: {error}"));
            assert_eq!(record.to_line().expect("encoded line"), line);
            assert_eq!(record.hash().expect("record hash").to_string(), row["hash"]);
            record
        })
        .collect();
    let first = Segment::cut(&records[..2]).expect("format-2 segment");
    let second = Segment::cut(&records[2..]).expect("format-3 segment");
    let segments = [first, second].map(|segment| (segment.key(), segment.bytes().to_vec()));
    let start = Checkpoint::before_launch(records[0].position.generation());
    let walked = walk(&segments.into(), start, None);
    assert_eq!(walked.stop, Stop::End);
    assert_eq!(walked.records, records);
    assert_eq!(walked.snapshot, Some(6));
}

#[test]
fn option_scope_and_expiry_are_checked_before_encoding() {
    let fixture = vectors();
    let line = fixture["lines"][3]["line"].as_str().expect("listing");
    Record::parse_line(line).expect("the listing");
    for (before, after) in [
        ("btc-20270108-0800-100000-c", "BTC-USDT"),
        ("btc-20270108-0800-100000-c", "btc-20270230-0800-100000-c"),
        ("btc-20270108-0800-100000-c", "btc-20270108-0800-0100000-c"),
        ("2027-01-08T08:00:00.000000Z", "2027-01-08T08:00Z"),
        ("2027-01-08T08:00:00.000000Z", "2027-01-09T08:00:00.000000Z"),
        (r#""fmt":3"#, r#""fmt":2"#),
    ] {
        let bad = line.replace(before, after);
        assert_ne!(bad, line);
        Record::parse_line(&bad).expect_err(after);
    }
}

#[test]
fn the_option_book_is_part_of_the_seal_preimage() {
    let fixture = vectors();
    let preimage = fixture["seal_preimage"].as_str().expect("preimage");
    let rotation = Rotation::default();
    let state = SealedState {
        book: "btc-20270108-0800-100000-c",
        batch: Position::new(Generation::new(3), 10),
        scheduled: UtcMicros::parse("2027-01-08T07:29:50.000000Z").expect("scheduled"),
        rule_version: 1,
        reference: None,
        rotation: &rotation,
        orders: &[],
    };
    let bytes = (0..preimage.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&preimage[at..at + 2], 16).expect("hex"))
        .collect::<Vec<_>>();
    assert_eq!(state.encode().expect("a typed option book"), bytes);
    let row: Value = serde_json::from_str(fixture["lines"][9]["line"].as_str().expect("seal"))
        .expect("the sealed record");
    assert_eq!(
        state.commitment().expect("commitment").to_string(),
        row["body"]["commitment"]
    );
}
