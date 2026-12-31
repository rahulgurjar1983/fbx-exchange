#![doc = "The one start record of record format 3, the ETH listing inside it, and their vectors."]

use fbx_journal::{Checkpoint, Record, Segment, Stop, walk};
use serde_json::Value;

fn vectors() -> Value {
    serde_json::from_str(include_str!("record_lines_format3_shape.json")).expect("shape vectors")
}

fn parse_all(rows: &Value) -> Vec<Record> {
    rows.as_array()
        .expect("rows")
        .iter()
        .map(|row| {
            let line = row["line"].as_str().expect("line");
            let record = Record::parse_line(line).unwrap_or_else(|error| panic!("{line}: {error}"));
            assert_eq!(record.to_line().expect("encoded line"), line);
            assert_eq!(record.hash().expect("hash").to_string(), row["hash"]);
            record
        })
        .collect()
}

#[test]
fn the_shape_lines_are_canonical_and_hash_as_published() {
    let fixture = vectors();
    let records = parse_all(&fixture["lines"]);
    assert_eq!(records.len(), 4);
    assert_eq!(
        records[3].hash().expect("hash").to_string(),
        "56535fee4f389a8ea66f61a4a7760a39ea44389dc592327e08a8bd82e5b3d5e9"
    );
}

#[test]
fn the_retired_start_record_and_every_altered_listing_are_refused() {
    let fixture = vectors();
    let refused = fixture["refused"].as_array().expect("refused rows");
    assert!(refused.len() >= 6);
    for row in refused {
        let case = row["case"].as_str().expect("case");
        Record::parse_line(row["line"].as_str().expect("line")).expect_err(case);
    }
}

#[test]
fn every_valid_journal_walks_to_its_end_in_one_format_3_generation() {
    let fixture = vectors();
    let mut walked_any = 0;
    for journal in fixture["journals"].as_array().expect("journals") {
        if journal["valid"] != Value::Bool(true) {
            continue;
        }
        let name = journal["name"].as_str().expect("name");
        let records = parse_all(&journal["lines"]);
        let mut segments = Vec::new();
        let mut from = 0;
        for at in 1..=records.len() {
            if at == records.len()
                || records[at].position.generation() != records[from].position.generation()
            {
                let segment = Segment::cut(&records[from..at]).expect(name);
                segments.push((segment.key(), segment.bytes().to_vec()));
                from = at;
            }
        }
        let walked = walk(
            &segments.into_iter().collect(),
            Checkpoint::before_launch(records[0].position.generation()),
            None,
        );
        assert_eq!(walked.stop, Stop::End, "{name}");
        assert_eq!(walked.records, records, "{name}");
        walked_any += 1;
    }
    assert_eq!(walked_any, 3);
}
