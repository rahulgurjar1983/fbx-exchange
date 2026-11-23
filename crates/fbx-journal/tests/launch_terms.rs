//! Spec 1z section 2: a launch-terms file uses the launch record's own grammar for its terms.

use fbx_journal::{Body, Custody, Record};
use serde_json::{Value, json};

const FORMAT_2_LINES: &str = include_str!("record_lines_format2.json");

fn vector_launch() -> (Value, Custody) {
    let doc: Value = serde_json::from_str(FORMAT_2_LINES).expect("the vectors");
    let line = doc["journals"][1]["lines"][0]["line"]
        .as_str()
        .expect("the format-2 launch line");
    let record = Record::parse_line(line).expect("a record");
    let Body::Launch {
        custody: Some(terms),
        ..
    } = record.body
    else {
        panic!("the vector's first record is a format-2 launch: {line}");
    };
    let value: Value = serde_json::from_str(line).expect("a line");
    (value["body"].clone(), terms)
}

#[test]
fn launch_terms_use_the_launch_grammar() {
    let (body, terms) = vector_launch();
    let file = json!({
        "limits": body["limits"],
        "markets": body["markets"],
        "operators": body["operators"],
        "rails": body["rails"],
    });
    let decoded = Custody::from_launch_terms(file.to_string().as_bytes())
        .unwrap_or_else(|e| panic!("the vector launch's terms decode: {e}: {file}"));
    assert_eq!(decoded, terms, "the file form is the launch's own terms");
    let pretty = serde_json::to_string_pretty(&file).expect("a file");
    assert_eq!(
        Custody::from_launch_terms(pretty.as_bytes()).ok(),
        Some(terms),
        "whitespace is free"
    );
}
