#![no_main]

use fbx_journal::Record;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(line) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(record) = Record::parse_line(line) else {
        return;
    };
    let again = record.to_line().expect("an accepted record encodes again");
    assert_eq!(
        again, line,
        "an accepted line is the canonical line of its record"
    );
    assert_eq!(
        Record::parse_line(&again).expect("a re-encoded record is accepted"),
        record,
        "parse(encode(parse(x))) is parse(x)"
    );
    assert_eq!(
        record.hash().expect("an accepted record hashes"),
        fbx_journal_fuzz::line_hash(line.as_bytes()),
        "a record's hash is the SHA-256 of its line"
    );
});
