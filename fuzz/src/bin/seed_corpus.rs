//! Writes the seed corpus of plan 1zf from the crate's own encoder: the published record lines
//! re-encoded, segments cut from runs of them, and generated journals; and a libFuzzer
//! dictionary of the lines' keys and kinds and the format's boundary numbers and times.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use fbx_journal::{Record, Segment};
use fbx_journal_fuzz::{line_hash, plan_from_seed};
use serde_json::Value;

const FIXTURES: [&str; 3] = [
    include_str!("../../../crates/fbx-journal/tests/record_lines.json"),
    include_str!("../../../crates/fbx-journal/tests/record_lines_format2.json"),
    include_str!("../../../crates/fbx-journal/tests/record_lines_mainnet.json"),
];

const GENERATED: u64 = 64;

const BOUNDARIES: [&str; 14] = [
    "0",
    "1",
    "-1",
    "4294967295",
    "4294967296",
    "9007199254740991",
    "9007199254740992",
    "-9007199254740991",
    "18446744073709551615",
    "null",
    "true",
    "false",
    "\"1970-01-01T00:00:00.000000Z\"",
    "\"9999-12-31T23:59:59.999999Z\"",
];

fn words(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map {
                out.insert(format!("{}:", Value::String(key.clone())));
                if key == "kind" {
                    out.insert(inner.to_string());
                }
                words(inner, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|v| words(v, out)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn dictionary(lines: &BTreeSet<String>) -> String {
    let mut tokens: BTreeSet<String> = BOUNDARIES.iter().map(|t| (*t).to_owned()).collect();
    for line in lines {
        let value: Value = serde_json::from_str(line).expect("an encoded line is JSON");
        words(&value, &mut tokens);
    }
    tokens
        .iter()
        .map(|t| {
            let escaped: String = t
                .bytes()
                .map(|b| match b {
                    b'"' => "\\\"".to_owned(),
                    b'\\' => "\\\\".to_owned(),
                    0x20..=0x7e => char::from(b).to_string(),
                    other => format!("\\x{other:02X}"),
                })
                .collect();
            format!("\"{escaped}\"\n")
        })
        .collect()
}
const PLAN_BYTES: usize = 4096;

fn journals(text: &str) -> Vec<Vec<String>> {
    let doc: Value = serde_json::from_str(text).expect("a published fixture is JSON");
    let lines = |v: &Value| -> Vec<String> {
        v.as_array()
            .expect("a list of lines")
            .iter()
            .map(|l| l["line"].as_str().expect("a line").to_owned())
            .collect()
    };
    match &doc {
        Value::Array(_) => vec![lines(&doc)],
        _ => doc["journals"]
            .as_array()
            .expect("journals")
            .iter()
            .map(|j| lines(&j["lines"]))
            .collect(),
    }
}

fn runs(records: &[Record]) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < records.len() {
        let mut end = start + 1;
        while end < records.len() && Segment::cut(&records[start..=end]).is_ok() {
            end += 1;
        }
        if let Ok(segment) = Segment::cut(&records[start..end]) {
            out.push(segment);
        }
        start = end;
    }
    out
}

fn put(dir: &Path, bytes: &[u8], files: &mut BTreeMap<PathBuf, ()>) {
    let path = dir.join(line_hash(bytes).to_string());
    fs::write(&path, bytes).expect("the corpus directory is writable");
    files.insert(path, ());
}

fn main() {
    let out = PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("usage: seed_corpus <directory>"),
    );
    let dirs = ["record_line", "segment_bytes", "chain_replay"].map(|t| out.join(t));
    for dir in &dirs {
        fs::create_dir_all(dir).expect("the corpus directory can be made");
    }
    let mut files = [BTreeMap::new(), BTreeMap::new(), BTreeMap::new()];
    let mut lines = BTreeSet::new();
    for text in FIXTURES {
        for journal in journals(text) {
            let records: Vec<Record> = journal
                .iter()
                .map(|l| Record::parse_line(l).expect("a published line parses"))
                .collect();
            for record in &records {
                let line = record.to_line().expect("a published record encodes");
                put(&dirs[0], line.as_bytes(), &mut files[0]);
                lines.insert(line);
            }
            for segment in runs(&records) {
                put(&dirs[1], segment.bytes(), &mut files[1]);
            }
        }
    }
    for seed in 0..GENERATED {
        let (plan, bytes) = plan_from_seed(seed, PLAN_BYTES).expect("enough bytes for a plan");
        let journal = plan.write();
        put(&dirs[2], &bytes, &mut files[2]);
        for (bytes, records) in journal.segments.values() {
            put(&dirs[1], bytes, &mut files[1]);
            for record in records {
                let line = record.to_line().expect("a generated record encodes");
                put(&dirs[0], line.as_bytes(), &mut files[0]);
            }
        }
    }
    fs::write(out.join("journal.dict"), dictionary(&lines)).expect("the dictionary is written");
    for (dir, f) in dirs.iter().zip(&files) {
        println!("{} {}", dir.display(), f.len());
    }
}
