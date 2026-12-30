#![doc = "Records, the hash chain, segments and the active-chain walk (spec 1 Records 2, 3 and 5)."]

use std::collections::BTreeMap;

use fbx_core::{AccountId, Price};
use fbx_journal::{
    Body, Chain, Checkpoint, Custody, Generation, OperatorKey, Position, Rail, Record,
    RecordFormat, RecordHash, Segment, SegmentKey, SkipReason, Stop, UtcMicros, walk,
};
use serde::Deserialize;

const G1: Generation = Generation::new(0x6f1c_3e2a_9b8d_4f7e_0a1b_2c3d_4e5f_6071);
const G2: Generation = Generation::new(0xc0ff_ee00_1122_3344_5566_7788_99aa_bbcc);
const G3: Generation = Generation::new(0x0bad_cafe_0000_0000_0000_0000_0000_0003);
const T0: u64 = 1_793_836_800_000_000;

#[derive(Deserialize)]
struct Line {
    line: String,
    hash: String,
}

fn lines() -> Vec<Line> {
    serde_json::from_str(include_str!("record_lines.json")).expect("the record lines parse")
}

#[test]
fn every_published_line_parses_re_encodes_and_hashes_as_published() {
    let lines = lines();
    assert!(lines.len() >= 27);
    for l in &lines {
        let record = Record::parse_line(&l.line).expect("a canonical line parses");
        assert_eq!(record.to_line().expect("encodes"), l.line);
        assert_eq!(record.hash().expect("hashes").to_string(), l.hash);
    }
}

#[test]
fn the_writer_builds_the_published_lines() {
    let lines = lines();
    let (mut chain, launch) = Chain::launch(G1, UtcMicros::new(T0), 1).expect("launch");
    let seal = |chain: &mut Chain, t: u64, scheduled: u64, reference: Option<u64>, line: &str| {
        let published = Record::parse_line(line).expect("parses");
        let Body::Seal { commitment, .. } = published.body else {
            panic!("a seal line")
        };
        chain
            .append(
                UtcMicros::new(t),
                None,
                Body::Seal {
                    scheduled: UtcMicros::new(scheduled),
                    rule_version: 1,
                    reference: reference.map(Price::new),
                    commitment,
                },
            )
            .expect("append")
    };
    let mut built = vec![launch];
    built.push(
        chain
            .append(UtcMicros::new(T0), None, Body::BookListed)
            .expect("the listing"),
    );
    built.push(
        chain
            .append(
                UtcMicros::new(T0 + 250_113),
                None,
                Body::ClockSample {
                    offset_ns: -3500,
                    error_ns: 120_000,
                },
            )
            .expect("append"),
    );
    built.push(seal(
        &mut chain,
        T0 + 60_000_412,
        T0 + 60_000_000,
        Some(10_200_000),
        &lines[3].line,
    ));
    built.push(
        chain
            .append(
                UtcMicros::new(T0 + 120_000_097),
                None,
                Body::SealSkipped {
                    scheduled: UtcMicros::new(T0 + 120_000_000),
                    reason: SkipReason::Clock,
                },
            )
            .expect("append"),
    );
    let parent = chain.head();
    built.push(seal(
        &mut chain,
        T0 + 150_000_000,
        T0 + 180_000_000,
        None,
        &lines[5].line,
    ));
    let orphan: SegmentKey = format!("{:032x}/00000000000000000006", G1.get())
        .parse()
        .expect("a key");
    let (_, recovery) = Chain::recover(
        G2,
        parent,
        RecordFormat::One,
        vec![orphan],
        UtcMicros::new(T0 + 3_600_000_000),
        None,
    )
    .expect("recover");
    built.push(recovery);
    for (record, l) in built.iter().zip(&lines) {
        assert_eq!(record.to_line().expect("encodes"), l.line);
    }
}

#[test]
fn the_record_format_is_read_first_and_must_be_1_2_or_3() {
    let l = &lines()[2].line;
    assert!(
        l.contains(",\"fmt\":1,"),
        "the published lines are format 1"
    );
    let cases = [
        (l.replacen(",\"fmt\":1", "", 1), "missing"),
        (l.replacen("\"fmt\":1", "\"fmt\":0", 1), "0"),
        (l.replacen("\"fmt\":1", "\"fmt\":-1", 1), "-1"),
        (l.replacen("\"fmt\":1", "\"fmt\":1.0", 1), "1.0"),
        (l.replacen("\"fmt\":1", "\"fmt\":1.5", 1), "1.5"),
        (l.replacen("\"fmt\":1", "\"fmt\":\"1\"", 1), "\"1\""),
        (l.replacen("\"fmt\":1", "\"fmt\":true", 1), "true"),
        (l.replacen("\"fmt\":1", "\"fmt\":null", 1), "null"),
        (l.replacen("\"fmt\":1", "\"fmt\":4", 1), "4"),
        (l.replacen("\"fmt\":1", "\"fmt\":2.0", 1), "2.0"),
    ];
    for (line, value) in cases {
        let err = Record::parse_line(&line).expect_err(value).to_string();
        assert!(
            err.starts_with("record format") && err.contains(value),
            "{value}: {err}"
        );
    }
    let later = l.replacen("\"fmt\":1", "\"fmt\":4", 1).replacen(
        "\"kind\":\"clock_sample\"",
        "\"kind\":\"planned_upgrade\"",
        1,
    );
    let err = Record::parse_line(&later)
        .expect_err("a format-4 kind")
        .to_string();
    assert!(
        err.starts_with("record format") && err.contains('4'),
        "{err}"
    );
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("record_lines_format3.json")).expect("format-3 fixture");
    Record::parse_line(fixture["lines"][2]["line"].as_str().expect("upgrade"))
        .expect("format 3 is recognized");
}

#[test]
fn a_line_that_is_not_canonical_is_refused() {
    let l = &lines()[2].line;
    let spaced = l.replacen(':', ": ", 1);
    Record::parse_line(&spaced).expect_err("extra whitespace");
    let reordered = l
        .replacen("{\"account\":null,", "{", 1)
        .replacen('}', ",\"account\":null}", 1);
    Record::parse_line(&reordered).expect_err("keys out of order");
    let big = l.replace("120000", "9007199254740992");
    Record::parse_line(&big).expect_err("an integer above 2^53 - 1");
}

#[test]
fn the_launch_lists_format_1_s_assets_and_the_listing_its_one_book() {
    let lines = lines();
    let launch = &lines[0].line;
    let listed = &lines[1].line;
    assert!(matches!(
        Record::parse_line(listed).expect("the listing parses").body,
        Body::BookListed
    ));
    let assets = "[{\"asset\":\"BTC\",\"scale\":8},{\"asset\":\"USDT\",\"scale\":6}]";
    assert!(launch.contains(assets));
    for (what, other) in [
        (
            "BTC at scale 4",
            "[{\"asset\":\"BTC\",\"scale\":4},{\"asset\":\"USDT\",\"scale\":6}]",
        ),
        (
            "a third asset",
            "[{\"asset\":\"BTC\",\"scale\":8},{\"asset\":\"ETH\",\"scale\":18},{\"asset\":\"USDT\",\"scale\":6}]",
        ),
        ("no assets", "[]"),
    ] {
        Record::parse_line(&launch.replacen(assets, other, 1)).expect_err(what);
    }
    for (what, from, to) in [
        (
            "another book",
            "\"book\":\"BTC-USDT\"",
            "\"book\":\"ETH-USDT\"",
        ),
        (
            "another product",
            "\"product\":\"spot\"",
            "\"product\":\"future\"",
        ),
        ("another tick", "\"tick\":10000", "\"tick\":100"),
        ("lot 1", "\"lot\":10000", "\"lot\":1"),
        (
            "a string max",
            "\"max_lots\":10000000",
            "\"max_lots\":\"10000000\"",
        ),
        ("rule version 2", "\"rule_version\":1", "\"rule_version\":2"),
        ("a strike", "\"strike\":null", "\"strike\":1"),
        (
            "a multiplier",
            "\"max_lots\":10000000",
            "\"max_lots\":10000000,\"multiplier\":1",
        ),
        ("no expiry field", "\"expiry\":null,", ""),
    ] {
        let changed = listed.replacen(from, to, 1);
        assert_ne!(&changed, listed, "{what} changes the line");
        Record::parse_line(&changed).expect_err(what);
    }
}

#[test]
fn a_record_about_the_book_names_it_and_no_other() {
    let lines = lines();
    let find = |kind: &str| {
        lines
            .iter()
            .find(|l| l.line.contains(&format!("\"kind\":\"{kind}\"")))
            .expect("a line of that kind")
            .line
            .clone()
    };
    for kind in [
        "seal",
        "order_accepted",
        "fill",
        "outcome",
        "request_queued",
    ] {
        let l = find(kind);
        assert!(l.contains("\"book\":\"BTC-USDT\""), "{kind}");
        Record::parse_line(&l.replacen("\"book\":\"BTC-USDT\"", "\"book\":\"ETH-USDT\"", 1))
            .expect_err("an unlisted book");
        Record::parse_line(&l.replacen("\"book\":\"BTC-USDT\",", "", 1)).expect_err("no book");
        Record::parse_line(&l.replacen("\"book\":\"BTC-USDT\"", "\"book\":null", 1))
            .expect_err("a null book on a record about the book");
    }
    let all = find("cancel_all");
    Record::parse_line(&all.replacen("{\"cancelled\"", "{\"book\":\"BTC-USDT\",\"cancelled\"", 1))
        .expect_err("a book on an account-wide record");
    let balance = lines
        .iter()
        .find(|l| l.line.contains("\"kind\":\"balance\"") && l.line.contains("\"book\":null"))
        .expect("a balance with no book")
        .line
        .clone();
    assert!(matches!(
        Record::parse_line(&balance).expect("parses").body,
        Body::Balance { book: false, .. }
    ));
    Record::parse_line(&balance.replacen("\"book\":null", "\"book\":\"ETH-USDT\"", 1))
        .expect_err("a balance naming an unlisted book");
    Record::parse_line(&balance.replacen("\"asset\":\"BTC\"", "\"asset\":\"btc\"", 1))
        .expect_err("an asset named other than by its id");
}

#[test]
fn a_fee_release_gives_back_from_1_to_2_pow_53_less_1_and_names_no_asset() {
    let l = lines()
        .into_iter()
        .find(|l| l.line.contains("\"kind\":\"fee_released\""))
        .expect("a fee release line")
        .line;
    assert!(
        !l.contains("\"asset\""),
        "a fee release is in the book's settlement asset"
    );
    assert!(l.contains("\"book\":\"BTC-USDT\""));
    let at =
        |released: &str| l.replacen("\"released\":4000", &format!("\"released\":{released}"), 1);
    for taken in ["1", "9007199254740991"] {
        Record::parse_line(&at(taken)).expect(taken);
    }
    for refused in ["0", "9007199254740992", "\"4000\"", "-1"] {
        Record::parse_line(&at(refused)).expect_err(refused);
    }
    Record::parse_line(&l.replacen("\"book\":\"BTC-USDT\",", "", 1)).expect_err("no book");
}

#[test]
fn an_outcome_carries_its_clock_s_error_from_0_to_2_pow_53_less_1() {
    let l = lines()
        .into_iter()
        .find(|l| l.line.contains("\"clock_error_ns\":120000"))
        .expect("an outcome line")
        .line;
    let at = |e: &str| {
        l.replacen(
            "\"clock_error_ns\":120000",
            &format!("\"clock_error_ns\":{e}"),
            1,
        )
    };
    for taken in ["0", "1000000", "9007199254740991"] {
        Record::parse_line(&at(taken)).expect(taken);
    }
    for refused in ["-1", "9007199254740992", "\"120000\"", "null", "1.5"] {
        Record::parse_line(&at(refused)).expect_err(refused);
    }
    Record::parse_line(&l.replacen("\"clock_error_ns\":120000,", "", 1))
        .expect_err("no clock error");
}

#[test]
fn the_faucet_credits_exactly_format_1_s_amounts() {
    let l = lines()
        .into_iter()
        .find(|l| l.line.contains("\"kind\":\"faucet_credit\""))
        .expect("a faucet line")
        .line;
    Record::parse_line(&l).expect("the published credit parses");
    let good = "[{\"amount\":\"10000000\",\"asset\":\"BTC\"},{\"amount\":\"10000000000\",\"asset\":\"USDT\"}]";
    assert!(l.contains(good));
    for (what, credits) in [
        (
            "other amounts",
            "[{\"amount\":\"1000\",\"asset\":\"BTC\"},{\"amount\":\"10000000000\",\"asset\":\"USDT\"}]",
        ),
        (
            "an unknown asset",
            "[{\"amount\":\"10000000\",\"asset\":\"ETH\"},{\"amount\":\"10000000000\",\"asset\":\"USDT\"}]",
        ),
        (
            "an asset twice",
            "[{\"amount\":\"10000000\",\"asset\":\"BTC\"},{\"amount\":\"10000000\",\"asset\":\"BTC\"}]",
        ),
        ("an empty array", "[]"),
        (
            "assets out of order",
            "[{\"amount\":\"10000000000\",\"asset\":\"USDT\"},{\"amount\":\"10000000\",\"asset\":\"BTC\"}]",
        ),
        (
            "a number for an amount",
            "[{\"amount\":10000000,\"asset\":\"BTC\"},{\"amount\":\"10000000000\",\"asset\":\"USDT\"}]",
        ),
    ] {
        Record::parse_line(&l.replacen(good, credits, 1)).expect_err(what);
    }
}

#[test]
fn a_btc_balance_is_whole_lots_when_written_and_when_read() {
    use fbx_journal::Asset;
    let l = lines()
        .into_iter()
        .find(|l| l.line.contains("\"kind\":\"balance\"") && l.line.contains("\"asset\":\"BTC\""))
        .expect("a BTC balance line")
        .line;
    let record = Record::parse_line(&l).expect("a whole-lot balance parses");
    let part = l.replacen(
        "\"available\":\"10000000\"",
        "\"available\":\"10000001\"",
        1,
    );
    assert_ne!(part, l);
    Record::parse_line(&part).expect_err("a part lot is refused on replay");
    let written = Record {
        body: Body::Balance {
            asset: Asset::Btc,
            available: 15_000,
            reserved: 0,
            book: false,
        },
        ..record
    };
    written
        .to_line()
        .expect_err("and the writer will not write one");
}

#[test]
fn a_sequence_number_of_0_is_refused() {
    let l = &lines()[2].line;
    assert!(l.contains("\"seq\":3,"));
    let zero = l.replacen("\"seq\":3,", "\"seq\":0,", 1);
    let err = Record::parse_line(&zero).expect_err("seq 0").to_string();
    assert!(err.contains("seq"), "{err}");
}

#[test]
fn a_record_too_large_for_json_numbers_is_refused_when_written() {
    let (mut chain, _) = Chain::launch(G1, UtcMicros::new(T0), 1).expect("launch");
    let r = chain.append(
        UtcMicros::new(T0 + 1),
        None,
        Body::ClockSample {
            offset_ns: 0,
            error_ns: 1 << 53,
        },
    );
    r.expect_err("a number above 2^53 - 1 cannot be written");
}

#[test]
fn a_balance_beyond_json_numbers_round_trips_as_a_decimal_string() {
    let (mut chain, _) = Chain::launch(G1, UtcMicros::new(T0), 1).expect("launch");
    for amount in [1u128 << 53, u128::from(u64::MAX) + 1, u128::MAX] {
        let r = chain
            .append(
                UtcMicros::new(T0 + 1),
                Some(AccountId::new(1)),
                Body::Balance {
                    asset: fbx_journal::Asset::Usdt,
                    available: amount,
                    reserved: amount - 1,
                    book: true,
                },
            )
            .expect("any balance the engine holds can be written");
        let line = r.to_line().expect("encodes");
        assert!(line.contains(&format!("\"available\":\"{amount}\"")));
        assert_eq!(Record::parse_line(&line).expect("parses"), r);
    }
}

#[test]
fn an_outcome_whose_totals_pass_json_numbers_round_trips_as_decimal_strings() {
    use fbx_core::Lots;
    let (mut chain, launch) = Chain::launch(G1, UtcMicros::new(T0), 1).expect("launch");
    let big = Lots::new((1 << 53) + 7);
    let r = chain
        .append(
            UtcMicros::new(T0 + 1),
            None,
            Body::Outcome {
                batch: launch.position,
                outcome: fbx_journal::RecordedOutcome::Clear {
                    price: Price::new(10_000_000),
                    volume: big,
                },
                curves: vec![(Price::new(10_000_000), big, Lots::new(u64::MAX))],
                clock_error_ns: 0,
            },
        )
        .expect("any total the engine can reach can be written");
    let line = r.to_line().expect("encodes");
    assert!(line.contains("\"volume\":\"9007199254740999\""));
    assert!(line.contains("[10000000,\"9007199254740999\",\"18446744073709551615\"]"));
    assert_eq!(Record::parse_line(&line).expect("parses"), r);
}

fn build(n: u64) -> (Chain, Vec<Record>) {
    let (mut chain, launch) = Chain::launch(G1, UtcMicros::new(T0), 1).expect("launch");
    let mut records = vec![launch];
    for i in 1..n {
        records.push(sample(&mut chain, i));
    }
    (chain, records)
}

fn sample(chain: &mut Chain, i: u64) -> Record {
    chain
        .append(
            UtcMicros::new(T0 + i * 1000),
            Some(AccountId::new(u128::from(i % 3))),
            Body::ClockSample {
                offset_ns: i64::try_from(i).expect("small"),
                error_ns: 100,
            },
        )
        .expect("append")
}

fn store(records: &[Record], size: usize) -> BTreeMap<SegmentKey, Vec<u8>> {
    records
        .chunks(size)
        .map(|c| {
            let s = Segment::cut(c).expect("cut");
            (s.key(), s.bytes().to_vec())
        })
        .collect()
}

fn seqs(records: &[Record]) -> Vec<(Generation, u64)> {
    records
        .iter()
        .map(|r| (r.position.generation(), r.position.seq()))
        .collect()
}

#[test]
fn records_chain_and_number_without_gaps() {
    let (_, records) = build(25);
    for (i, pair) in records.windows(2).enumerate() {
        assert_eq!(
            pair[1].prev,
            pair[0].hash().expect("hash"),
            "record {} chains",
            i + 2
        );
        assert_eq!(pair[1].position.seq(), pair[0].position.seq() + 1);
    }
}

#[test]
fn a_segment_round_trips_and_checks_itself() {
    let (_, records) = build(10);
    let s = Segment::cut(&records).expect("cut");
    assert_eq!(
        s.key().to_string(),
        format!("{:032x}/00000000000000000001", G1.get())
    );
    assert_eq!(s.first(), 1);
    assert_eq!(s.last(), 10);
    assert_eq!(s.end_hash(), records[9].hash().expect("hash"));
    assert_eq!(
        Segment::parse(&s.key(), s.bytes()).expect("parses"),
        records
    );
    let wrong_key: SegmentKey = format!("{:032x}/00000000000000000002", G1.get())
        .parse()
        .expect("key");
    Segment::parse(&wrong_key, s.bytes()).expect_err("key must match the first record");
    Segment::cut(&[records[0].clone(), records[2].clone()])
        .expect_err("records must be consecutive");
}

#[test]
fn a_walk_from_before_launch_reads_the_whole_chain() {
    let (_, records) = build(25);
    let w = walk(&store(&records, 10), Checkpoint::before_launch(G1), None);
    assert_eq!(seqs(&w.records), seqs(&records));
    assert_eq!(
        w.end,
        Checkpoint::new(records[24].position, records[24].hash().expect("hash"))
    );
    assert_eq!(w.stop, Stop::End);
    assert!(w.unreached.is_empty());
    assert!(!w.ambiguous);
}

#[test]
fn a_walk_from_a_checkpoint_reads_only_what_follows() {
    let (_, records) = build(25);
    let from = Checkpoint::new(records[9].position, records[9].hash().expect("hash"));
    let w = walk(&store(&records, 10), from, None);
    assert_eq!(seqs(&w.records), seqs(&records[10..]));
}

#[test]
fn a_walk_stops_at_a_missing_segment() {
    let (_, records) = build(30);
    let mut s = store(&records, 10);
    let middle: SegmentKey = format!("{:032x}/00000000000000000011", G1.get())
        .parse()
        .expect("key");
    s.remove(&middle).expect("present");
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    assert_eq!(w.end.position, Position::new(G1, 10));
    assert_eq!(w.stop, Stop::Gap(Position::new(G1, 11)));
    assert_eq!(
        w.unreached,
        vec![
            format!("{:032x}/00000000000000000021", G1.get())
                .parse()
                .expect("key")
        ]
    );
}

#[test]
fn a_changed_byte_stops_the_walk_before_its_segment_and_names_it() {
    let (_, records) = build(30);
    let mut s = store(&records, 10);
    let middle: SegmentKey = format!("{:032x}/00000000000000000011", G1.get())
        .parse()
        .expect("key");
    let bytes = s.get_mut(&middle).expect("present");
    let needle = b"\"error_ns\":100";
    let at = bytes
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("a value to change");
    bytes[at + needle.len() - 3] = b'9';
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    assert_eq!(w.end.position, Position::new(G1, 10));
    assert_eq!(w.stop, Stop::Mismatch(middle));
}

fn recovered(
    parent: &Record,
    generation: Generation,
    orphaned: Vec<SegmentKey>,
    at: u64,
    n: u64,
) -> Vec<Record> {
    let cp = Checkpoint::new(parent.position, parent.hash().expect("hash"));
    let (mut chain, first) = Chain::recover(
        generation,
        cp,
        RecordFormat::One,
        orphaned,
        UtcMicros::new(T0 + at),
        None,
    )
    .expect("recover");
    let mut out = vec![first];
    for i in 1..n {
        out.push(sample(&mut chain, 1000 + i));
    }
    out
}

#[test]
fn a_recovery_continues_numbering_and_the_walk_follows_it() {
    let (_, g1) = build(30);
    let orphan: SegmentKey = format!("{:032x}/00000000000000000021", G1.get())
        .parse()
        .expect("key");
    let g2 = recovered(&g1[9], G2, vec![orphan], 9_000_000, 15);
    assert_eq!(g2[0].position, Position::new(G2, 11));
    assert_eq!(g2[0].prev, g1[9].hash().expect("hash"));
    let mut s = store(&g1[..10], 10);
    s.extend(store(&g1[20..], 10));
    s.extend(store(&g2, 10));
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    let mut want = seqs(&g1[..10]);
    want.extend(seqs(&g2));
    assert_eq!(seqs(&w.records), want);
    assert_eq!(w.unreached, vec![orphan]);
}

#[test]
fn a_recovery_branching_inside_a_segment_stops_the_walk_there() {
    let (_, g1) = build(30);
    let g2 = recovered(&g1[14], G2, vec![], 9_000_000, 5);
    let mut s = store(&g1, 10);
    s.extend(store(&g2, 10));
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    assert_eq!(seqs(&w.records), seqs(&g1[..15]));
    assert_eq!(w.stop, Stop::BadBranch(G2));
}

#[test]
fn a_recovery_with_the_wrong_parent_hash_or_no_first_record_is_off_the_chain() {
    let (_, g1) = build(20);
    let mut bad = recovered(&g1[9], G2, vec![], 9_000_000, 5);
    let forged = Checkpoint::new(g1[9].position, g1[8].hash().expect("hash"));
    let (_, first) = Chain::recover(
        G2,
        forged,
        RecordFormat::One,
        vec![],
        UtcMicros::new(T0 + 9_000_000),
        None,
    )
    .expect("recover");
    bad[0] = first;
    let mut s = store(&g1, 10);
    s.extend(store(&bad[..1], 1));
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    assert_eq!(seqs(&w.records), seqs(&g1));

    let headless = recovered(&g1[9], G3, vec![], 9_000_000, 12);
    let mut s = store(&g1, 10);
    s.extend(store(&headless[10..], 10));
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    assert_eq!(seqs(&w.records), seqs(&g1));
}

#[test]
fn of_two_recoveries_at_one_point_the_one_naming_the_other_wins() {
    let (_, g1) = build(10);
    let g2 = recovered(&g1[9], G2, vec![], 9_000_000, 5);
    let g2_key: SegmentKey = format!("{:032x}/00000000000000000011", G2.get())
        .parse()
        .expect("key");
    let g3 = recovered(&g1[9], G3, vec![g2_key], 10_000_000, 5);
    let mut s = store(&g1, 10);
    s.extend(store(&g2, 10));
    s.extend(store(&g3, 10));
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    let mut want = seqs(&g1);
    want.extend(seqs(&g3));
    assert_eq!(seqs(&w.records), want);
    assert_eq!(w.unreached, vec![g2_key]);
    assert!(!w.ambiguous);
}

#[test]
fn of_two_recoveries_naming_neither_the_later_wins_and_the_walk_says_so() {
    let (_, g1) = build(10);
    let g2 = recovered(&g1[9], G2, vec![], 10_000_000, 5);
    let g3 = recovered(&g1[9], G3, vec![], 9_000_000, 5);
    let mut s = store(&g1, 10);
    s.extend(store(&g2, 10));
    s.extend(store(&g3, 10));
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    let mut want = seqs(&g1);
    want.extend(seqs(&g2));
    assert_eq!(seqs(&w.records), want);
    assert!(w.ambiguous);
}

#[test]
fn a_second_recovery_after_the_first_was_lost_starts_from_the_first_point() {
    let (_, g1) = build(10);
    let g2 = recovered(&g1[9], G2, vec![], 9_000_000, 15);
    let g3 = recovered(&g1[9], G3, vec![], 20_000_000, 5);
    let mut s = store(&g1, 10);
    s.extend(store(&g2[10..], 10));
    s.extend(store(&g3, 10));
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    let mut want = seqs(&g1);
    want.extend(seqs(&g3));
    assert_eq!(seqs(&w.records), want);
    assert!(
        !w.ambiguous,
        "a recovery whose first record is missing is not a candidate"
    );
}

#[test]
fn a_segment_from_another_chain_is_not_followed() {
    let (_, records) = build(30);
    let (mut other, launch) = Chain::launch(G1, UtcMicros::new(T0 + 1), 1).expect("launch");
    let mut forged = vec![launch];
    for i in 1..30 {
        forged.push(sample(&mut other, i + 7));
    }
    let mut s = store(&records, 10);
    let middle: SegmentKey = format!("{:032x}/00000000000000000011", G1.get())
        .parse()
        .expect("key");
    let replacement = store(&forged, 10).remove(&middle).expect("present");
    s.insert(middle, replacement);
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    assert_eq!(w.end.position, Position::new(G1, 10));
    assert_eq!(w.stop, Stop::Mismatch(middle));
}

fn key(generation: Generation, first: u64) -> SegmentKey {
    format!("{:032x}/{first:020}", generation.get())
        .parse()
        .expect("a key")
}

#[test]
fn a_recovery_whose_parent_segment_overlaps_another_is_not_followed() {
    let (_, g1) = build(20);
    let g2 = recovered(&g1[9], G2, vec![], 9_000_000, 5);
    let mut s = store(&g1, 10);
    let inner = Segment::cut(&g1[4..6]).expect("cut");
    s.insert(inner.key(), inner.bytes().to_vec());
    s.extend(store(&g2, 10));
    let from = Checkpoint::new(g1[9].position, g1[9].hash().expect("hash"));
    let w = walk(&s, from, None);
    assert_eq!(w.stop, Stop::Overlap(key(G1, 1), key(G1, 5)));
    assert!(w.records.is_empty());
}

#[test]
fn only_their_constructors_make_launch_and_recovery_records() {
    let (mut chain, _) = Chain::launch(G1, UtcMicros::new(T0), 1).expect("launch");
    chain
        .append(
            UtcMicros::new(T0 + 1),
            None,
            Body::Launch {
                rule_version: 1,
                custody: None,
            },
        )
        .expect_err("a second launch");
    let head = chain.head();
    chain
        .append(
            UtcMicros::new(T0 + 1),
            None,
            Body::RegionLossRecovery {
                parent: head,
                orphaned: vec![],
            },
        )
        .expect_err("a recovery appended to a running chain");
    Chain::recover(
        G1,
        head,
        RecordFormat::One,
        vec![],
        UtcMicros::new(T0 + 2),
        None,
    )
    .expect_err("a recovery must start a new generation");
}

#[test]
fn a_record_breaking_a_generation_rule_cannot_be_encoded_or_read() {
    let (_, g1) = build(10);
    let parent = Checkpoint::new(g1[9].position, g1[9].hash().expect("hash"));
    let good = recovered(&g1[9], G2, vec![], 9_000_000, 1).remove(0);
    let line = good.to_line().expect("a valid recovery encodes");
    let bad = [
        Record {
            position: Position::new(G1, 5),
            body: Body::Launch {
                rule_version: 1,
                custody: None,
            },
            ..g1[4].clone()
        },
        Record {
            position: Position::new(G1, 1),
            format: RecordFormat::One,
            prev: g1[0].prev,
            body: Body::Launch {
                rule_version: 1,
                custody: None,
            },
            time: g1[0].time,
            account: Some(AccountId::new(1)),
        },
        Record {
            position: Position::new(G2, 12),
            ..good.clone()
        },
        Record {
            prev: RecordHash::ZERO,
            ..good.clone()
        },
        Record {
            position: Position::new(G1, 11),
            body: Body::RegionLossRecovery {
                parent,
                orphaned: vec![],
            },
            ..good.clone()
        },
    ];
    for record in &bad {
        record
            .to_line()
            .expect_err("a broken launch or recovery record");
    }
    let swapped = line.replacen(
        &format!("{:032x}\",\"kind", G2.get()),
        &format!("{:032x}\",\"kind", G1.get()),
        1,
    );
    assert_ne!(swapped, line);
    Record::parse_line(&swapped).expect_err("a recovery in its parent's generation");
}

#[test]
fn overlapping_segments_stop_the_walk() {
    let (_, records) = build(20);
    let mut s = store(&records, 10);
    let inner = Segment::cut(&records[4..6]).expect("cut");
    s.insert(inner.key(), inner.bytes().to_vec());
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    assert_eq!(w.stop, Stop::Overlap(key(G1, 1), key(G1, 5)));
    assert!(w.records.is_empty());
    let from = Checkpoint::new(records[6].position, records[6].hash().expect("hash"));
    let w = walk(&s, from, None);
    assert_eq!(w.stop, Stop::Overlap(key(G1, 1), key(G1, 5)));
    assert_eq!(w.end, from);
}

#[test]
fn a_branch_at_the_starting_checkpoint_is_followed_and_earlier_segments_are_listed() {
    let (_, g1) = build(30);
    let g2 = recovered(&g1[19], G2, vec![], 9_000_000, 5);
    let mut s = store(&g1, 10);
    s.extend(store(&g2, 10));
    let from = Checkpoint::new(g1[19].position, g1[19].hash().expect("hash"));
    let w = walk(&s, from, None);
    assert_eq!(seqs(&w.records), seqs(&g2));
    assert_eq!(w.stop, Stop::End);
    assert_eq!(w.unreached, vec![key(G1, 1), key(G1, 11), key(G1, 21)]);
}

#[test]
fn a_branch_from_a_segment_of_another_history_is_not_followed() {
    let (_, g1) = build(20);
    let (mut other, launch) = Chain::launch(G1, UtcMicros::new(T0 + 1), 1).expect("launch");
    let mut forged = vec![launch];
    for i in 1..20 {
        forged.push(sample(&mut other, i + 7));
    }
    let g2 = recovered(&forged[19], G2, vec![], 9_000_000, 5);
    let mut s = store(&g1, 10);
    s.extend(store(&g2, 10));
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    assert_eq!(seqs(&w.records), seqs(&g1));
}

#[test]
fn a_recovery_naming_another_parent_is_refused_even_as_the_first_record_read() {
    let (_, g1) = build(10);
    let h5 = g1[4].hash().expect("hash");
    let impostor = Checkpoint::new(Position::new(G2, 5), h5);
    let (_, recovery) = Chain::recover(
        G1,
        impostor,
        RecordFormat::One,
        vec![],
        UtcMicros::new(T0 + 9_000_000),
        None,
    )
    .expect("recover");
    assert_eq!(recovery.position, Position::new(G1, 6));
    let mut s = store(&g1[..5], 5);
    s.extend(store(&[recovery], 1));
    let from = Checkpoint::new(g1[4].position, h5);
    let w = walk(&s, from, None);
    assert_eq!(w.stop, Stop::Mismatch(key(G1, 6)));
    assert!(w.records.is_empty());
}

#[test]
fn the_active_segments_alone_hold_the_whole_chain() {
    let (_, g1) = build(30);
    let g1_tail = key(G1, 21);
    let g2 = recovered(&g1[19], G2, vec![g1_tail], 9_000_000, 25);
    let mut s = store(&g1, 10);
    s.extend(store(&g2, 10));
    let full = walk(&s, Checkpoint::before_launch(G1), None);
    assert_eq!(full.unreached, vec![g1_tail]);
    let active: BTreeMap<SegmentKey, Vec<u8>> =
        full.active.iter().map(|k| (*k, s[k].clone())).collect();
    assert!(!active.contains_key(&g1_tail));
    let again = walk(&active, Checkpoint::before_launch(G1), None);
    assert_eq!(seqs(&again.records), seqs(&full.records));
    let g3 = recovered(
        full.records.last().expect("a record"),
        G3,
        vec![],
        20_000_000,
        5,
    );
    let mut later = active.clone();
    later.extend(store(&g3, 10));
    let after = walk(&later, Checkpoint::before_launch(G1), None);
    let mut want = seqs(&full.records);
    want.extend(seqs(&g3));
    assert_eq!(seqs(&after.records), want);
}

#[test]
fn a_recovery_naming_the_starting_checkpoint_is_followed_without_its_parent_object() {
    let (_, g1) = build(20);
    let g2 = recovered(&g1[9], G2, vec![], 9_000_000, 5);
    let mut s = store(&g1[10..], 10);
    s.extend(store(&g2, 10));
    let from = Checkpoint::new(g1[9].position, g1[9].hash().expect("hash"));
    let w = walk(&s, from, None);
    assert_eq!(seqs(&w.records), seqs(&g2));
}

#[test]
fn an_overlap_before_the_starting_checkpoint_does_not_stop_the_walk() {
    let (_, g1) = build(30);
    let mut s = store(&g1, 10);
    let inner = Segment::cut(&g1[4..6]).expect("cut");
    s.insert(inner.key(), inner.bytes().to_vec());
    let from = Checkpoint::new(g1[19].position, g1[19].hash().expect("hash"));
    let w = walk(&s, from, None);
    assert_eq!(seqs(&w.records), seqs(&g1[20..]));
    let at = Checkpoint::new(g1[5].position, g1[5].hash().expect("hash"));
    let w = walk(&s, at, None);
    assert_eq!(w.stop, Stop::Overlap(key(G1, 1), key(G1, 5)));
    assert_eq!(w.unreached, s.keys().copied().collect::<Vec<_>>());
}

#[test]
fn a_trusted_checkpoint_inside_a_present_segment_does_not_make_a_branch_there() {
    let (_, g1) = build(20);
    let g2 = recovered(&g1[4], G2, vec![], 9_000_000, 5);
    let mut s = store(&g1, 10);
    s.extend(store(&g2, 10));
    let from = Checkpoint::new(g1[4].position, g1[4].hash().expect("hash"));
    let from_inside = walk(&s, from, None);
    let full = walk(&s, Checkpoint::before_launch(G1), None);
    assert_eq!(seqs(&full.records), seqs(&g1[..5]));
    assert_eq!(full.stop, Stop::BadBranch(G2));
    assert!(from_inside.records.is_empty());
    assert_eq!(from_inside.stop, Stop::BadBranch(G2));
}

#[test]
fn a_corrupt_object_at_the_starting_checkpoint_is_not_trusted_away() {
    let (_, g1) = build(20);
    let g2 = recovered(&g1[9], G2, vec![], 9_000_000, 5);
    let mut s = store(&g1, 10);
    s.extend(store(&g2, 10));
    let first = key(G1, 1);
    let bytes = s.get_mut(&first).expect("present");
    let at = bytes.len() - 3;
    bytes[at] = b'x';
    let from = Checkpoint::new(g1[9].position, g1[9].hash().expect("hash"));
    let w = walk(&s, from, None);
    assert!(w.records.is_empty());
    assert_eq!(w.stop, Stop::Mismatch(first));
}

#[test]
fn a_corrupt_earlier_object_is_not_trusted_away() {
    let (_, g1) = build(20);
    let g2 = recovered(&g1[9], G2, vec![], 9_000_000, 5);
    let mut s = store(&g1[10..], 10);
    s.extend(store(&g2, 10));
    let mut bad = Segment::cut(&g1[..10]).expect("cut").bytes().to_vec();
    let at = bad.len() - 3;
    bad[at] = b'x';
    s.insert(key(G1, 1), bad);
    let inner = Segment::cut(&g1[4..6]).expect("cut");
    s.insert(inner.key(), inner.bytes().to_vec());
    let from = Checkpoint::new(g1[9].position, g1[9].hash().expect("hash"));
    let w = walk(&s, from, None);
    assert!(w.records.is_empty());
    assert_eq!(w.stop, Stop::Mismatch(key(G1, 1)));
}

#[test]
fn a_damaged_recovery_segment_stops_the_walk_instead_of_the_old_tail_running_on() {
    let (_, g1) = build(20);
    let g2 = recovered(&g1[9], G2, vec![key(G1, 11)], 9_000_000, 5);
    let mut s = store(&g1, 10);
    let mut bad = Segment::cut(&g2).expect("cut").bytes().to_vec();
    let at = bad.len() - 3;
    bad[at] = b'x';
    s.insert(key(G2, 11), bad);
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    assert_eq!(seqs(&w.records), seqs(&g1[..10]));
    assert_eq!(w.stop, Stop::Mismatch(key(G2, 11)));
}

#[test]
fn a_recovery_segment_with_bad_utf8_after_its_first_record_stops_the_walk() {
    let (_, g1) = build(20);
    let g2 = recovered(&g1[9], G2, vec![key(G1, 11)], 9_000_000, 5);
    let mut s = store(&g1, 10);
    let mut bad = Segment::cut(&g2).expect("cut").bytes().to_vec();
    let at = bad.len() - 3;
    bad[at] = 0xff;
    s.insert(key(G2, 11), bad);
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    assert_eq!(seqs(&w.records), seqs(&g1[..10]));
    assert_eq!(w.stop, Stop::Mismatch(key(G2, 11)));
}

#[test]
fn a_damaged_newer_recovery_is_not_passed_over_for_an_older_one() {
    let (_, g1) = build(10);
    let g2 = recovered(&g1[9], G2, vec![], 9_000_000, 5);
    let g3 = recovered(&g1[9], G3, vec![key(G2, 11)], 10_000_000, 5);
    let mut s = store(&g1, 10);
    s.extend(store(&g2, 10));
    let mut bad = Segment::cut(&g3).expect("cut").bytes().to_vec();
    let at = bad.len() - 3;
    bad[at] = b'x';
    s.insert(key(G3, 11), bad);
    let w = walk(&s, Checkpoint::before_launch(G1), None);
    assert_eq!(seqs(&w.records), seqs(&g1));
    assert_eq!(w.stop, Stop::Mismatch(key(G3, 11)));
}

#[test]
fn an_unreadable_earlier_object_is_not_hidden_by_a_later_segment() {
    let (_, g1) = build(20);
    let mut s = store(&g1[10..], 10);
    let mut bad = Segment::cut(&g1).expect("cut").bytes().to_vec();
    let at = bad.len() - 3;
    bad[at] = b'x';
    s.insert(key(G1, 1), bad);
    let from = Checkpoint::new(g1[9].position, g1[9].hash().expect("hash"));
    let w = walk(&s, from, None);
    assert!(w.records.is_empty());
    assert_eq!(w.stop, Stop::Mismatch(key(G1, 1)));
}

#[test]
fn a_full_walk_does_not_rescan_the_parsed_prefix_at_each_segment() {
    let (chain, records) = build(12_000);
    let archive = store(&records, 1);
    let started = std::time::Instant::now();
    let checked = walk(&archive, Checkpoint::before_launch(G1), None);
    let elapsed = started.elapsed();
    assert_eq!(checked.stop, Stop::End);
    assert_eq!(checked.end, chain.head());
    assert_eq!(checked.records.len(), records.len());
    assert_eq!(checked.active.len(), archive.len());
    assert!(
        elapsed < std::time::Duration::from_secs(25),
        "walk took {elapsed:?} for {} segments",
        archive.len()
    );
}

fn engine_bodies(published: &[Record]) -> Vec<Body> {
    use fbx_core::engine::{QueuedRequest, Reject, TimeInForce};
    use fbx_core::{Lots, Side};
    use fbx_journal::{Asset, Credit};
    let seq = |i: usize| published[i].position.seq();
    let (buy, sell, batch, queued, replacement) =
        (seq(4), seq(7), published[8].position, seq(9), seq(16));
    let p = Price::new;
    let balance = |asset, available, reserved, book| Body::Balance {
        asset,
        available,
        reserved,
        book,
    };
    let mut bodies = vec![
        Body::AccountOpened,
        Body::FaucetCredit {
            day: 20_397,
            credits: vec![
                Credit {
                    asset: Asset::Btc,
                    amount: 10_000_000,
                },
                Credit {
                    asset: Asset::Usdt,
                    amount: 10_000_000_000,
                },
            ],
        },
        balance(Asset::Btc, 10_000_000, 0, false),
        balance(Asset::Usdt, 10_000_000_000, 0, false),
        Body::OrderAccepted {
            client_id: 7,
            side: Side::Buy,
            price: p(10_500_000),
            lots: Lots::new(10),
            tif: TimeInForce::GoodTillCancelled,
            reference: Some(p(10_200_000)),
        },
        balance(Asset::Usdt, 9_895_000_000, 105_000_000, true),
        Body::OrderRejected {
            client_id: 8,
            side: Side::Buy,
            price: p(12_000_000),
            lots: Lots::new(1),
            tif: TimeInForce::GoodTillCancelled,
            reference: Some(p(10_200_000)),
            reason: Reject::Collar,
        },
        Body::OrderAccepted {
            client_id: 1,
            side: Side::Sell,
            price: p(10_000_000),
            lots: Lots::new(4),
            tif: TimeInForce::ImmediateOrCancel,
            reference: Some(p(10_200_000)),
        },
        published[8].body.clone(),
        Body::RequestQueued {
            order: buy,
            request: QueuedRequest::Modify {
                price: p(10_500_000),
                lots: Lots::new(6),
                expected: Lots::new(10),
            },
        },
    ];
    bodies.extend(after_the_seal(buy, sell, batch, queued, replacement));
    bodies.push(Body::Snapshot {
        covers: published[published.len() - 4].position,
        digest: encoding_3_digest(),
        format: 3,
    });
    bodies.push(Body::FeeReleased {
        order: buy,
        released: 4_000,
    });
    bodies.push(Body::Snapshot {
        covers: published[published.len() - 2].position,
        digest: [0xab; 32],
        format: 2,
    });
    bodies
}

/// The SHA-256 `check/snapshot_encoding_3.hex` names for the fixed state's bytes.
fn encoding_3_digest() -> [u8; 32] {
    let hex = include_str!("../../../check/snapshot_encoding_3.hex");
    let sha = hex
        .lines()
        .find_map(|l| l.strip_prefix("sha256 "))
        .expect("the hex file names its SHA-256");
    sha.parse::<RecordHash>()
        .map(|h| *h.as_bytes())
        .expect("64 hex")
}

fn snapshot_line() -> String {
    lines()
        .into_iter()
        .map(|l| l.line)
        .find(|l| l.contains("\"kind\":\"snapshot\"") && l.contains("\"format\":3"))
        .expect("the encoding-3 snapshot vector")
}

#[test]
fn a_snapshot_records_format_is_1_2_or_3() {
    let line = snapshot_line();
    for taken in ["1", "2", "3"] {
        Record::parse_line(&line.replacen("\"format\":3", &format!("\"format\":{taken}"), 1))
            .unwrap_or_else(|e| panic!("format {taken} is taken: {e}"));
    }
    for refused in [
        "-1",
        "0",
        "4",
        "4294967295",
        "4294967296",
        "1.5",
        "3.0",
        "\"3\"",
        "null",
    ] {
        Record::parse_line(&line.replacen("\"format\":3", &format!("\"format\":{refused}"), 1))
            .expect_err(&format!("format {refused} is refused"));
    }
}

#[test]
fn a_reordered_array_is_refused() {
    let find = |kind: &str| {
        lines()
            .into_iter()
            .map(|l| l.line)
            .find(|l| l.contains(&format!("\"kind\":\"{kind}\"")))
            .expect(kind)
    };
    let recovery = find("region_loss_recovery");
    let orphaned = recovery
        .split("\"orphaned\":[\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("one orphaned key")
        .to_owned();
    let (generation, first) = orphaned.split_once('/').expect("a segment key");
    let next = format!(
        "{generation}/{:020}",
        first.parse::<u64>().expect("digits") + 1
    );
    let cancel_all = find("cancel_all");
    let outcome = lines()
        .into_iter()
        .map(|l| l.line)
        .find(|l| l.contains("\"curves\":[[") && l.contains("],["))
        .expect("an outcome with two curve points");
    let points_start = outcome.find("\"curves\":[").expect("curves") + "\"curves\":".len();
    let points_end = outcome[points_start..].find("]]").expect("the array ends") + points_start + 2;
    let points: Vec<serde_json::Value> =
        serde_json::from_str(&outcome[points_start..points_end]).expect("points");
    let mut back = points.clone();
    back.swap(0, 1);
    let curves =
        |a: &[serde_json::Value]| format!("\"curves\":{}", serde_json::to_string(a).expect("json"));
    let cases: [(&str, String, &str, &str, String, String); 5] = [
        (
            "assets",
            find("launch"),
            "\"assets\":[",
            "]",
            "\"assets\":[{\"asset\":\"BTC\",\"scale\":8},{\"asset\":\"USDT\",\"scale\":6}]"
                .to_owned(),
            "\"assets\":[{\"asset\":\"USDT\",\"scale\":6},{\"asset\":\"BTC\",\"scale\":8}]"
                .to_owned(),
        ),
        (
            "curves",
            outcome.clone(),
            "\"curves\":[",
            "]]",
            curves(&points),
            curves(&back),
        ),
        (
            "orphaned",
            recovery.clone(),
            "\"orphaned\":[",
            "]",
            format!("\"orphaned\":[\"{orphaned}\",\"{next}\"]"),
            format!("\"orphaned\":[\"{next}\",\"{orphaned}\"]"),
        ),
        (
            "cancelled",
            cancel_all.clone(),
            "\"cancelled\":[",
            "]",
            "\"cancelled\":[20,21]".to_owned(),
            "\"cancelled\":[21,20]".to_owned(),
        ),
        (
            "queued",
            cancel_all.clone(),
            "\"queued\":[",
            "]",
            "\"queued\":[22,23]".to_owned(),
            "\"queued\":[23,22]".to_owned(),
        ),
    ];
    for (what, line, marker, close, rising, swapped) in cases {
        let start = line.find(marker).expect(marker);
        let end = line[start..].find(close).expect("the array ends") + start + close.len();
        let put = |a: &str| format!("{}{}{}", &line[..start], a, &line[end..]);
        Record::parse_line(&put(&rising))
            .unwrap_or_else(|e| panic!("{what} in order is taken: {e}"));
        Record::parse_line(&put(&swapped)).expect_err(&format!("{what} out of order is refused"));
    }
}

fn after_the_seal(
    buy: u64,
    sell: u64,
    batch: Position,
    queued: u64,
    replacement: u64,
) -> Vec<Body> {
    use fbx_core::engine::QueuedRequest;
    use fbx_core::engine::Reject;
    use fbx_core::{HoldReason, Lots};
    use fbx_journal::RecordedOutcome;
    let p = Price::new;
    let later = |n: u64| Position::new(batch.generation(), batch.seq() + n);
    vec![
        Body::Outcome {
            batch,
            outcome: RecordedOutcome::Clear {
                price: p(10_500_000),
                volume: Lots::new(4),
            },
            curves: vec![
                (p(10_000_000), Lots::new(10), Lots::new(4)),
                (p(10_500_000), Lots::new(10), Lots::new(4)),
            ],
            clock_error_ns: 120_000,
        },
        Body::Fill {
            order: buy,
            lots: Lots::new(4),
            price: p(10_500_000),
            fee: 4_000,
        },
        Body::Fill {
            order: sell,
            lots: Lots::new(4),
            price: p(10_500_000),
            fee: 4_000,
        },
        Body::Rotation {
            number: batch.seq(),
        },
        Body::RequestRefused {
            order: buy,
            request: QueuedRequest::Modify {
                price: p(10_500_000),
                lots: Lots::new(6),
                expected: Lots::new(10),
            },
            reason: Reject::ChangedByFill,
            queued_at: Some(queued),
            reference: Some(p(10_200_000)),
        },
        Body::OrderModified {
            order: buy,
            lots: Lots::new(5),
            queued_at: None,
        },
        Body::OrderReplaced {
            order: buy,
            price: p(10_400_000),
            lots: Lots::new(5),
            reference: Some(p(10_200_000)),
            queued_at: None,
        },
        Body::CancelAll {
            cancelled: vec![replacement],
            queued: vec![],
        },
        Body::OrderCancelled {
            order: sell,
            queued_at: None,
        },
        Body::OrderExpired { order: sell },
        Body::Outcome {
            batch: later(20),
            outcome: RecordedOutcome::Hold(HoldReason::Collar),
            curves: vec![],
            clock_error_ns: 2_000_000,
        },
        Body::Outcome {
            batch: later(40),
            outcome: RecordedOutcome::NoTrade,
            curves: vec![(p(9_900_000), Lots::new(0), Lots::new(3))],
            clock_error_ns: (1 << 53) - 1,
        },
    ]
}

#[test]
fn the_engine_record_kinds_encode_as_published() {
    let lines = lines();
    let published: Vec<Record> = lines[7..]
        .iter()
        .map(|l| Record::parse_line(&l.line).expect("parses"))
        .collect();
    let bodies = engine_bodies(&published);
    assert_eq!(bodies.len(), published.len());
    for (body, record) in bodies.into_iter().zip(&published) {
        let built = Record {
            body,
            ..record.clone()
        };
        assert_eq!(
            built.to_line().expect("encodes"),
            record.to_line().expect("encodes")
        );
    }
}

fn line_of(kind: &str) -> String {
    lines()
        .into_iter()
        .map(|l| l.line)
        .find(|l| l.contains(&format!("\"kind\":\"{kind}\"")))
        .unwrap_or_else(|| panic!("a {kind} line"))
}

const EVERY_REJECT: [&str; 16] = [
    "no_reference",
    "collar",
    "too_large",
    "zero_size",
    "funds",
    "self_trade",
    "too_many_open",
    "unknown_account",
    "account_exists",
    "unknown_order",
    "already_filled",
    "already_cancelled",
    "already_expired",
    "changed_by_fill",
    "faucet_used",
    "outcome_pending",
];

#[test]
fn each_reject_name_outside_its_records_list_is_refused() {
    let place = [
        "zero_size",
        "too_large",
        "no_reference",
        "collar",
        "self_trade",
        "too_many_open",
        "unknown_account",
        "funds",
        "outcome_pending",
    ];
    let cancel = [
        "unknown_order",
        "already_filled",
        "already_cancelled",
        "already_expired",
        "outcome_pending",
    ];
    let modify = [
        "unknown_order",
        "already_filled",
        "already_cancelled",
        "already_expired",
        "outcome_pending",
        "changed_by_fill",
        "zero_size",
        "too_large",
        "no_reference",
        "collar",
        "self_trade",
        "funds",
    ];
    let rejected = line_of("order_rejected");
    assert!(rejected.contains("\"reason\":\"collar\""));
    let refused_modify = line_of("request_refused");
    assert!(
        refused_modify.contains("\"reason\":\"changed_by_fill\"")
            && refused_modify.contains("\"request\":\"modify\"")
    );
    let refused_cancel = refused_modify
        .replacen("\"expected\":10,", "", 1)
        .replacen("\"lots\":6,", "", 1)
        .replacen("\"price\":10500000,", "", 1)
        .replacen("\"request\":\"modify\"", "\"request\":\"cancel\"", 1)
        .replacen(
            "\"reason\":\"changed_by_fill\"",
            "\"reason\":\"unknown_order\"",
            1,
        )
        .replacen("\"reference\":10200000", "\"reference\":null", 1);
    Record::parse_line(&refused_cancel).expect("a cancel's refusal parses");
    let cases: [(&str, &str, &str, &[&str]); 3] = [
        ("order_rejected", &rejected, "\"reason\":\"collar\"", &place),
        (
            "a modify's request_refused",
            &refused_modify,
            "\"reason\":\"changed_by_fill\"",
            &modify,
        ),
        (
            "a cancel's request_refused",
            &refused_cancel,
            "\"reason\":\"unknown_order\"",
            &cancel,
        ),
    ];
    for (what, line, marker, allowed) in cases {
        for name in EVERY_REJECT {
            let mut probe = line.replacen(marker, &format!("\"reason\":\"{name}\""), 1);
            if name == "no_reference" {
                probe = probe.replacen("\"reference\":10200000", "\"reference\":null", 1);
            }
            assert_eq!(
                Record::parse_line(&probe).is_ok(),
                allowed.contains(&name),
                "{what} with {name}"
            );
        }
    }
}

#[test]
fn an_outcomes_fields_agree() {
    let clear = line_of("outcome");
    assert!(clear.contains("\"result\":\"clear\"") && clear.contains("\"volume\":\"4\""));
    Record::parse_line(&clear).expect("the clear parses");
    for (what, from, to) in [
        (
            "a clear with volume 0",
            "\"volume\":\"4\"",
            "\"volume\":\"0\"",
        ),
        (
            "a clear with no curve point",
            "\"curves\":[[10000000,\"10\",\"4\"],[10500000,\"10\",\"4\"]]",
            "\"curves\":[]",
        ),
        (
            "a clear with no price",
            "\"price\":10500000",
            "\"price\":null",
        ),
        (
            "a clear with no volume",
            "\"volume\":\"4\"",
            "\"volume\":null",
        ),
        (
            "a clear with a reason",
            "\"reason\":null",
            "\"reason\":\"collar\"",
        ),
    ] {
        assert!(clear.contains(from), "{what}: the vector has {from}");
        Record::parse_line(&clear.replacen(from, to, 1)).expect_err(what);
    }
    let hold = lines()
        .into_iter()
        .map(|l| l.line)
        .find(|l| l.contains("\"result\":\"hold\""))
        .expect("a hold");
    assert!(hold.contains("\"curves\":[]"));
    for (what, from, to) in [
        (
            "a hold with a curve point",
            "\"curves\":[]",
            "\"curves\":[[9900000,\"0\",\"3\"]]",
        ),
        (
            "a hold with no reason",
            "\"reason\":\"collar\"",
            "\"reason\":null",
        ),
        ("a hold with a price", "\"price\":null", "\"price\":9900000"),
        (
            "a hold with a volume",
            "\"volume\":null",
            "\"volume\":\"1\"",
        ),
    ] {
        assert!(hold.contains(from), "{what}: the vector has {from}");
        Record::parse_line(&hold.replacen(from, to, 1)).expect_err(what);
    }
    let no_trade = lines()
        .into_iter()
        .map(|l| l.line)
        .find(|l| l.contains("\"result\":\"no_trade\""))
        .expect("a no_trade");
    assert!(no_trade.contains("\"curves\":[[9900000,\"0\",\"3\"]]"));
    Record::parse_line(&no_trade.replacen(
        "\"curves\":[[9900000,\"0\",\"3\"]]",
        "\"curves\":[]",
        1,
    ))
    .expect("a no_trade with no curve point parses without batch context");
    for (what, from, to) in [
        (
            "a no_trade with a price",
            "\"price\":null",
            "\"price\":9900000",
        ),
        (
            "a no_trade with a volume",
            "\"volume\":null",
            "\"volume\":\"1\"",
        ),
        (
            "a no_trade with a reason",
            "\"reason\":null",
            "\"reason\":\"collar\"",
        ),
    ] {
        assert!(no_trade.contains(from), "{what}: the vector has {from}");
        Record::parse_line(&no_trade.replacen(from, to, 1)).expect_err(what);
    }
}

fn invalid_body_is_not_written(body: &Body) {
    let (mut chain, mut record) = Chain::launch(G1, UtcMicros::new(T0), 1).expect("launch");
    record.body = body.clone();
    let line = record.to_line();
    let head = chain.head();
    let appended = chain.append(UtcMicros::new(T0), None, body.clone());
    assert!(line.is_err(), "invalid body encodes: {body:?}");
    assert!(appended.is_err(), "invalid body appended: {body:?}");
    assert_eq!(chain.head(), head);
}

#[test]
fn invalid_typed_reject_names_are_not_written() {
    use fbx_core::engine::{QueuedRequest, Reject};
    let mut place = Record::parse_line(&line_of("order_rejected"))
        .expect("place")
        .body;
    if let Body::OrderRejected { reason, .. } = &mut place {
        *reason = Reject::UnknownOrder;
    } else {
        panic!("order rejection")
    }
    invalid_body_is_not_written(&place);
    let mut modify = Record::parse_line(&line_of("request_refused"))
        .expect("modify")
        .body;
    if let Body::RequestRefused { reason, .. } = &mut modify {
        *reason = Reject::AccountExists;
    } else {
        panic!("request refusal")
    }
    invalid_body_is_not_written(&modify);
    if let Body::RequestRefused {
        request, reason, ..
    } = &mut modify
    {
        *request = QueuedRequest::Cancel;
        *reason = Reject::ChangedByFill;
    }
    invalid_body_is_not_written(&modify);
}

#[test]
fn invalid_typed_outcomes_are_not_written() {
    use fbx_core::{HoldReason, Lots};
    use fbx_journal::RecordedOutcome;
    let batch = Position::new(G1, 4);
    let point = (Price::new(10_000_000), Lots::new(1), Lots::new(1));
    for (outcome, curves) in [
        (
            RecordedOutcome::Clear {
                price: point.0,
                volume: Lots::new(0),
            },
            vec![point],
        ),
        (
            RecordedOutcome::Clear {
                price: point.0,
                volume: Lots::new(1),
            },
            vec![],
        ),
        (RecordedOutcome::Hold(HoldReason::Collar), vec![point]),
    ] {
        invalid_body_is_not_written(&Body::Outcome {
            batch,
            outcome,
            curves,
            clock_error_ns: 0,
        });
    }
}

#[test]
fn an_accepted_order_without_a_reference_is_not_written() {
    let mut body = Record::parse_line(&line_of("order_accepted"))
        .expect("accepted")
        .body;
    if let Body::OrderAccepted { reference, .. } = &mut body {
        *reference = None;
    } else {
        panic!("accepted order")
    }
    invalid_body_is_not_written(&body);
}

#[test]
fn a_no_reference_place_rejection_with_a_reference_is_not_written() {
    let mut body = Record::parse_line(&line_of("order_rejected"))
        .expect("rejected")
        .body;
    if let Body::OrderRejected { reason, .. } = &mut body {
        *reason = fbx_core::engine::Reject::NoReference;
    } else {
        panic!("order rejection")
    }
    invalid_body_is_not_written(&body);
}

#[test]
fn a_cancel_refusal_with_a_reference_is_not_written() {
    let mut body = Record::parse_line(&line_of("request_refused"))
        .expect("refused")
        .body;
    if let Body::RequestRefused {
        request, reason, ..
    } = &mut body
    {
        *request = fbx_core::engine::QueuedRequest::Cancel;
        *reason = fbx_core::engine::Reject::UnknownOrder;
    } else {
        panic!("request refusal")
    }
    invalid_body_is_not_written(&body);
}

#[test]
fn a_no_reference_modify_refusal_with_a_reference_is_not_written() {
    let mut body = Record::parse_line(&line_of("request_refused"))
        .expect("refused")
        .body;
    if let Body::RequestRefused { reason, .. } = &mut body {
        *reason = fbx_core::engine::Reject::NoReference;
    } else {
        panic!("request refusal")
    }
    invalid_body_is_not_written(&body);
}

#[test]
fn a_references_presence_follows_its_record() {
    let accepted = line_of("order_accepted");
    assert!(accepted.contains("\"reference\":10200000"));
    Record::parse_line(&accepted.replacen("\"reference\":10200000", "\"reference\":null", 1))
        .expect_err("an order_accepted with no reference");
    let rejected = line_of("order_rejected");
    assert!(
        rejected.contains("\"reason\":\"collar\"") && rejected.contains("\"reference\":10200000")
    );
    let no_reference = rejected.replacen("\"reason\":\"collar\"", "\"reason\":\"no_reference\"", 1);
    Record::parse_line(&no_reference).expect_err("a no_reference rejection with a reference");
    Record::parse_line(&no_reference.replacen("\"reference\":10200000", "\"reference\":null", 1))
        .expect("a no_reference rejection with null");
    let refused_modify = line_of("request_refused");
    let refused_cancel = refused_modify
        .replacen("\"expected\":10,", "", 1)
        .replacen("\"lots\":6,", "", 1)
        .replacen("\"price\":10500000,", "", 1)
        .replacen("\"request\":\"modify\"", "\"request\":\"cancel\"", 1)
        .replacen(
            "\"reason\":\"changed_by_fill\"",
            "\"reason\":\"unknown_order\"",
            1,
        );
    assert!(refused_cancel.contains("\"reference\":10200000"));
    Record::parse_line(&refused_cancel).expect_err("a cancel's refusal with a reference");
    Record::parse_line(&refused_cancel.replacen("\"reference\":10200000", "\"reference\":null", 1))
        .expect("a cancel's refusal with null");
    Record::parse_line(&refused_modify).expect("a modify's refusal keeps its reference");
    let no_reference_modify = refused_modify.replacen(
        "\"reason\":\"changed_by_fill\"",
        "\"reason\":\"no_reference\"",
        1,
    );
    Record::parse_line(&no_reference_modify)
        .expect_err("a no_reference modify refusal with a reference");
    Record::parse_line(&no_reference_modify.replacen(
        "\"reference\":10200000",
        "\"reference\":null",
        1,
    ))
    .expect("a no_reference modify refusal with null");
}

fn switch_custody() -> Custody {
    Custody::new(
        vec![Rail {
            id: "BTC/bitcoin-regtest".to_owned(),
            minimum: 10_000,
            token: None,
        }],
        [
            OperatorKey::from_bytes([1; 32]),
            OperatorKey::from_bytes([3; 32]),
        ],
    )
    .expect("custody terms")
}

fn snapshot_body(chain: &Chain, encoding: u32) -> Body {
    Body::Snapshot {
        covers: chain.head().position,
        digest: [7; 32],
        format: encoding,
    }
}

#[test]
fn a_resumed_chain_after_the_switch_refuses_an_encoding_4_record() {
    let (mut chain, _) = Chain::launch_format_2(G2, UtcMicros::new(T0), 2, switch_custody())
        .expect("a format-2 launch");
    chain
        .append(UtcMicros::new(T0 + 1), None, snapshot_body(&chain, 5))
        .expect("a switch record");
    let mut resumed = Chain::resume(chain.head(), RecordFormat::Two, Some(5));
    let older = resumed.append(UtcMicros::new(T0 + 2), None, snapshot_body(&resumed, 4));
    assert!(
        older.is_err(),
        "a resumed chain after the switch wrote an encoding-4 record"
    );
    let mut same = Chain::resume(chain.head(), RecordFormat::Two, Some(4));
    same.append(UtcMicros::new(T0 + 2), None, snapshot_body(&same, 4))
        .expect("an encoding 4 after an encoding 4");
}

#[test]
fn a_recovery_after_the_switch_refuses_an_encoding_4_record() {
    let (mut chain, _) = Chain::launch_format_2(G2, UtcMicros::new(T0), 2, switch_custody())
        .expect("a format-2 launch");
    chain
        .append(UtcMicros::new(T0 + 1), None, snapshot_body(&chain, 5))
        .expect("a switch record");
    let parent = chain.head();
    let (mut recovered, recovery) = Chain::recover(
        G3,
        parent,
        RecordFormat::Two,
        Vec::new(),
        UtcMicros::new(T0 + 2),
        Some(5),
    )
    .expect("a recovery");
    assert_eq!(recovery.format, RecordFormat::Two);
    let older = recovered.append(UtcMicros::new(T0 + 3), None, snapshot_body(&recovered, 4));
    assert!(
        older.is_err(),
        "a recovered chain after the switch wrote an encoding-4 record"
    );
}

#[test]
fn a_recovery_cut_before_the_switch_keeps_the_older_encoding() {
    let (mut chain, _) = Chain::launch_format_2(G2, UtcMicros::new(T0), 2, switch_custody())
        .expect("a format-2 launch");
    let parent = chain.head();
    chain
        .append(UtcMicros::new(T0 + 1), None, snapshot_body(&chain, 5))
        .expect("a switch record the recovery cuts off");
    let (mut recovered, _) = Chain::recover(
        G3,
        parent,
        RecordFormat::Two,
        Vec::new(),
        UtcMicros::new(T0 + 2),
        None,
    )
    .expect("a recovery before the switch");
    recovered
        .append(UtcMicros::new(T0 + 3), None, snapshot_body(&recovered, 4))
        .expect("an encoding 4 after a recovery cut before the switch");
}

#[test]
fn a_walk_from_a_checkpoint_after_the_switch_refuses_an_encoding_4_record() {
    let (mut chain, launch) = Chain::launch_format_2(G2, UtcMicros::new(T0), 2, switch_custody())
        .expect("a format-2 launch");
    let switch = chain
        .append(UtcMicros::new(T0 + 1), None, snapshot_body(&chain, 5))
        .expect("a switch record");
    let from = chain.head();
    let older = Record {
        position: Position::new(switch.position.generation(), switch.position.seq() + 1),
        format: RecordFormat::Two,
        time: UtcMicros::new(T0 + 2),
        account: None,
        prev: switch.hash().expect("a hash"),
        body: Body::Snapshot {
            covers: switch.position,
            digest: [9; 32],
            format: 4,
        },
    };
    let mut store = BTreeMap::new();
    for segment in [
        Segment::cut(&[launch, switch]).expect("a cut segment"),
        Segment::cut(std::slice::from_ref(&older)).expect("a cut segment"),
    ] {
        store.insert(segment.key(), segment.bytes().to_vec());
    }
    let w = walk(&store, from, Some(5));
    assert!(
        matches!(w.stop, Stop::Mismatch(_)),
        "a walk from a checkpoint after the switch: {:?}",
        w.stop
    );
}
