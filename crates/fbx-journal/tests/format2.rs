//! Record format 2, Done-when step 1: the envelope and the move to format 2.

use std::collections::BTreeMap;

use fbx_core::AccountId;
use fbx_journal::{
    Asset, AssetLimits, Body, Chain, Checkpoint, Custody, Generation, Limits, MarketLimits,
    Opening, OperatorKey, Position, Rail, Record, RecordFormat, Segment, SegmentKey, Stop,
    UtcMicros, hard_maximum, walk,
};
use serde_json::Value;

struct Line {
    line: String,
    hash: String,
}

fn journals() -> Vec<Vec<Line>> {
    let doc: Value = serde_json::from_str(include_str!("record_lines_format2.json"))
        .expect("the format-2 vectors parse");
    doc["journals"]
        .as_array()
        .expect("journals")
        .iter()
        .map(|j| {
            j["lines"]
                .as_array()
                .expect("lines")
                .iter()
                .map(|l| Line {
                    line: l["line"].as_str().expect("a line").to_owned(),
                    hash: l["hash"].as_str().expect("a hash").to_owned(),
                })
                .collect()
        })
        .collect()
}

fn value(line: &str) -> Value {
    serde_json::from_str(line).expect("JSON")
}

fn line_of(v: &Value) -> String {
    serde_json::to_string(v).expect("encodes")
}

fn time_of(line: &str) -> UtcMicros {
    Record::parse_line(line).expect("parses").time
}

fn custody_of(line: &str) -> Custody {
    match Record::parse_line(line).expect("parses").body {
        Body::FormatUpgrade { custody, .. }
        | Body::Launch {
            custody: Some(custody),
            ..
        } => custody,
        other => panic!("no custody terms in {other:?}"),
    }
}

fn generation_of(line: &str) -> Generation {
    Record::parse_line(line)
        .expect("parses")
        .position
        .generation()
}

#[test]
fn the_envelope_lines_parse_re_encode_and_hash_as_published() {
    let journals = journals();
    let lines = journals[0][..3].iter().chain(journals[1][..2].iter());
    for l in lines {
        let record = Record::parse_line(&l.line).expect("a published line parses");
        assert_eq!(record.to_line().expect("encodes"), l.line);
        assert_eq!(record.hash().expect("hashes").to_string(), l.hash);
    }
    let upgrade = Record::parse_line(&journals[0][2].line).expect("parses");
    assert_eq!(upgrade.format, RecordFormat::Two);
    assert!(matches!(
        upgrade.body,
        Body::FormatUpgrade { from_format: 1, .. }
    ));
    let launch = Record::parse_line(&journals[0][0].line).expect("parses");
    assert_eq!(launch.format, RecordFormat::One);
    let launch_2 = Record::parse_line(&journals[1][0].line).expect("parses");
    assert_eq!(launch_2.format, RecordFormat::Two);
    assert!(matches!(
        launch_2.body,
        Body::Launch {
            custody: Some(_),
            ..
        }
    ));
}

#[test]
fn the_writer_builds_the_upgrade_and_the_format_2_launch_as_published() {
    let journals = journals();
    let j = &journals[0];
    let (mut chain, launch) =
        Chain::launch(generation_of(&j[0].line), time_of(&j[0].line), 1).expect("launch");
    let listing = chain
        .append(time_of(&j[1].line), None, Body::BookListed)
        .expect("listing");
    let (upgraded, upgrade) = chain
        .upgrade(
            generation_of(&j[2].line),
            time_of(&j[2].line),
            custody_of(&j[2].line),
        )
        .expect("upgrade");
    let built: Vec<String> = [launch, listing, upgrade]
        .iter()
        .map(|r| r.to_line().expect("encodes"))
        .collect();
    let published: Vec<&str> = j[..3].iter().map(|l| l.line.as_str()).collect();
    assert_eq!(built, published);
    assert_eq!(upgraded.format(), RecordFormat::Two);
    assert_eq!(upgraded.head().hash.to_string(), j[2].hash);

    let k = &journals[1];
    let (mut chain, launch) = Chain::launch_format_2(
        generation_of(&k[0].line),
        time_of(&k[0].line),
        2,
        custody_of(&k[0].line),
    )
    .expect("a format-2 launch");
    let listing = chain
        .append(time_of(&k[1].line), None, Body::BookListed)
        .expect("listing");
    assert_eq!(launch.to_line().expect("encodes"), k[0].line);
    assert_eq!(listing.to_line().expect("encodes"), k[1].line);
    assert_eq!(chain.format(), RecordFormat::Two);
}

#[test]
fn a_record_format_other_than_1_2_or_3_is_refused_by_name_before_its_body() {
    let j = journals();
    let upgrade = &j[0][2].line;
    for (from, to) in [
        (r#""fmt":2"#, r#""fmt":4"#),
        (r#""fmt":2"#, r#""fmt":"2""#),
        (r#""fmt":2"#, r#""fmt":2.0"#),
    ] {
        let bad = upgrade.replacen(from, to, 1);
        let err = Record::parse_line(&bad).expect_err("refused");
        assert!(err.to_string().contains("record format"), "{err}");
    }
    let unknown_body = j[0][2]
        .line
        .replacen(r#""kind":"format_upgrade""#, r#""kind":"halt""#, 1);
    let err = Record::parse_line(&unknown_body.replacen(r#""fmt":2"#, r#""fmt":4"#, 1))
        .expect_err("refused");
    assert!(err.to_string().contains("record format"), "{err}");
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("record_lines_format3.json")).expect("format-3 fixture");
    Record::parse_line(fixture["lines"][2]["line"].as_str().expect("upgrade"))
        .expect("format 3 is recognized");
}

fn planted(line: &str, change: impl FnOnce(&mut Value)) -> String {
    let mut v = value(line);
    change(&mut v);
    line_of(&v)
}

#[test]
fn a_format_upgrade_that_breaks_section_1_or_2_is_refused() {
    let j = journals();
    let up = &j[0][2].line;
    let operators = value(up)["body"]["operators"].clone();
    let cases: Vec<(&str, String)> = vec![
        ("with fmt 1", planted(up, |v| v["fmt"] = 1.into())),
        (
            "from format 2 under fmt 2",
            planted(up, |v| v["body"]["from_format"] = 2.into()),
        ),
        (
            "from format 0",
            planted(up, |v| v["body"]["from_format"] = 0.into()),
        ),
        (
            "with rule version 1",
            planted(up, |v| v["body"]["rule_version"] = 1.into()),
        ),
        (
            "with rule version 3",
            planted(up, |v| v["body"]["rule_version"] = 3.into()),
        ),
        (
            "with format 1's assets",
            planted(up, |v| {
                v["body"]["assets"] = serde_json::json!([{"asset": "BTC", "scale": 8}, {"asset": "USDT", "scale": 6}]);
            }),
        ),
        (
            "with a rail outside section 2's list",
            planted(up, |v| {
                v["body"]["rails"][0]["rail"] = "BTC/bitcoin-mainnet".into();
            }),
        ),
        (
            "with a gas rail naming the USDT rail's token",
            planted(up, |v| {
                let token = v["body"]["rails"][2]["token"].clone();
                v["body"]["rails"][1]["token"] = token;
            }),
        ),
        (
            "with one operator key",
            planted(up, |v| {
                v["body"]["operators"] = serde_json::json!([operators[0]]);
            }),
        ),
        (
            "with two equal operator keys",
            planted(up, |v| {
                v["body"]["operators"] = serde_json::json!([operators[0], operators[0]]);
            }),
        ),
        (
            "with unsorted operator keys",
            planted(up, |v| {
                v["body"]["operators"] = serde_json::json!([operators[1], operators[0]]);
            }),
        ),
        (
            "with an operator key of 63 hex",
            planted(up, |v| {
                let short = &operators[0].as_str().expect("hex")[..63];
                v["body"]["operators"] = serde_json::json!([short, operators[1]]);
            }),
        ),
        (
            "with an account",
            planted(up, |v| {
                v["account"] = "00000000000000000000000000000011".into();
            }),
        ),
        (
            "not chained from its parent",
            planted(up, |v| v["prev"] = "0".repeat(64).into()),
        ),
        (
            "in its parent's generation",
            planted(up, |v| v["gen"] = v["body"]["parent_gen"].clone()),
        ),
        (
            "not the record after its parent",
            planted(up, |v| v["seq"] = 4.into()),
        ),
    ];
    for (what, line) in cases {
        assert!(
            Record::parse_line(&line).is_err(),
            "an upgrade {what} is taken"
        );
    }
}

#[test]
fn a_format_upgrade_whose_limits_break_section_2_is_refused() {
    let j = journals();
    let up = &j[0][2].line;
    let cases: Vec<(&str, String)> = vec![
        (
            "without limits",
            planted(up, |v| {
                v["body"].as_object_mut().expect("a body").remove("limits");
            }),
        ),
        (
            "with a ceiling of 0",
            planted(up, |v| v["body"]["limits"]["ETH"]["ceiling"] = "0".into()),
        ),
        (
            "with a ceiling below a rail's minimum",
            planted(up, |v| {
                v["body"]["limits"]["USDT"] = serde_json::json!({"ceiling": "999999", "day": "0"});
            }),
        ),
        (
            "with a ceiling above its hard maximum",
            planted(up, |v| {
                v["body"]["limits"]["BTC"]["ceiling"] = "2100000000000001".into();
            }),
        ),
        (
            "with a day above its ceiling",
            planted(up, |v| {
                v["body"]["limits"]["BTC"]["day"] = "2100000000000001".into();
            }),
        ),
        (
            "with a null day for USDT",
            planted(up, |v| v["body"]["limits"]["USDT"]["day"] = Value::Null),
        ),
        (
            "with a day for TRX",
            planted(up, |v| v["body"]["limits"]["TRX"]["day"] = "0".into()),
        ),
    ];
    for (what, line) in cases {
        assert!(
            Record::parse_line(&line).is_err(),
            "an upgrade {what} is taken"
        );
    }
}

#[test]
fn an_upgrade_and_a_launch_carry_the_certification_limits_and_take_them_at_their_edges() {
    let j = journals();
    let up = &j[0][2].line;
    assert_eq!(custody_of(up).limits(), &Limits::certification());
    assert_eq!(custody_of(&j[1][0].line).limits(), &Limits::certification());
    for (what, line) in [
        (
            "a USDT ceiling equal to its rails' minimum",
            planted(up, |v| {
                v["body"]["limits"]["USDT"] = serde_json::json!({"ceiling": "1000000", "day": "1000000", "exchange_day": null, "net": null});
            }),
        ),
        (
            "a day of 0",
            planted(up, |v| v["body"]["limits"]["BTC"]["day"] = "0".into()),
        ),
        (
            "a day equal to its ceiling",
            planted(up, |v| {
                v["body"]["limits"]["BTC"]["day"] = "2100000000000000".into();
            }),
        ),
        (
            "a launch's ceiling of 1 for a gas asset",
            planted(&j[1][0].line, |v| {
                v["body"]["limits"]["TRX"]["ceiling"] = "1".into();
            }),
        ),
    ] {
        let record = Record::parse_line(&line).unwrap_or_else(|e| panic!("{what} refused: {e}"));
        assert_eq!(record.to_line().expect("encodes"), line, "{what}");
    }
    let mut launch = value(&j[1][0].line);
    launch["body"]["limits"]["USDT"]["ceiling"] = "999999".into();
    Record::parse_line(&line_of(&launch)).expect_err("a launch's ceiling below a rail's minimum");
}

#[test]
fn pilot_caps_follow_section_2() {
    let key = |b: u8| OperatorKey::from_bytes([b; 32]);
    let custody = Custody::new(Vec::new(), [key(1), key(3)]).expect("custody terms");
    let caps = |asset, exchange_day, net| {
        let base = Limits::certification().get(asset);
        Limits::certification().with(
            asset,
            AssetLimits {
                exchange_day,
                net,
                ..base
            },
        )
    };
    let pilot = Limits::certification()
        .with(
            Asset::Btc,
            AssetLimits {
                ceiling: 2_100_000_000_000_000,
                day: Some(50_000),
                exchange_day: Some(50_000),
                net: Some(50_000),
            },
        )
        .with(
            Asset::Usdt,
            AssetLimits {
                ceiling: 10_u128.pow(18),
                day: Some(50_000_000),
                exchange_day: Some(50_000_000),
                net: Some(50_000_000),
            },
        );
    for (what, limits) in [
        ("the pilot's values", pilot),
        (
            "a net at the hard maximum",
            caps(Asset::Btc, None, Some(2_100_000_000_000_000)),
        ),
        ("an exchange_day of 0", caps(Asset::Usdt, Some(0), None)),
        ("a net of 0", caps(Asset::Usdt, None, Some(0))),
    ] {
        let changed = custody
            .clone()
            .with_limits(limits)
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(changed.limits(), &limits, "{what}");
    }
    for (what, limits) in [
        ("a net for ETH", caps(Asset::Eth, None, Some(1))),
        ("an exchange_day for TRX", caps(Asset::Trx, Some(1), None)),
        (
            "a net above the hard maximum",
            caps(Asset::Btc, None, Some(2_100_000_000_000_001)),
        ),
        (
            "an exchange_day above the hard maximum",
            caps(Asset::Usdt, Some(10_u128.pow(18) + 1), None),
        ),
    ] {
        custody.clone().with_limits(limits).expect_err(what);
    }
    assert_eq!(Limits::certification().get(Asset::Btc).net, None);
    assert_eq!(Limits::certification().get(Asset::Usdt).exchange_day, None);
}

#[test]
fn custody_limits_follow_section_2() {
    let key = |b: u8| OperatorKey::from_bytes([b; 32]);
    let rails = vec![Rail {
        id: "USDT/ethereum-anvil".to_owned(),
        minimum: 1_000_000,
        token: Some("0x5FbDB2315678afecb367f032d93F642f64180aa3".to_owned()),
    }];
    let custody = Custody::new(rails, [key(1), key(3)]).expect("custody terms");
    assert_eq!(custody.limits(), &Limits::certification());
    let set = |asset, ceiling, day| {
        Limits::certification().with(
            asset,
            AssetLimits {
                ceiling,
                day,
                exchange_day: None,
                net: None,
            },
        )
    };
    let usdt = 10_u128.pow(18);
    for (what, limits) in [
        (
            "a ceiling at the rail minimum",
            set(Asset::Usdt, 1_000_000, Some(1_000_000)),
        ),
        ("a day of 0", set(Asset::Usdt, usdt, Some(0))),
        ("a gas ceiling of 1", set(Asset::Eth, 1, None)),
    ] {
        let changed = custody
            .clone()
            .with_limits(limits)
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(changed.limits(), &limits, "{what}");
    }
    for (what, limits) in [
        (
            "a ceiling below the rail minimum",
            set(Asset::Usdt, 999_999, Some(0)),
        ),
        (
            "a ceiling above the hard maximum",
            set(Asset::Usdt, usdt + 1, Some(0)),
        ),
        (
            "a day above the ceiling",
            set(Asset::Usdt, 10_u128.pow(12), Some(10_u128.pow(12) + 1)),
        ),
        (
            "a user asset with no day",
            set(Asset::Btc, 2_100_000_000_000_000, None),
        ),
        (
            "a gas asset with a day",
            set(Asset::Trx, 10_u128.pow(18), Some(0)),
        ),
        ("a gas ceiling of 0", set(Asset::Eth, 0, None)),
    ] {
        custody.clone().with_limits(limits).expect_err(what);
    }
}

#[test]
fn certifications_limits_are_spec_3s_with_each_ceiling_at_its_hard_maximum() {
    let usdt = 10_u128.pow(18);
    assert_eq!(
        Limits::certification().get(Asset::Btc),
        AssetLimits {
            ceiling: 2_100_000_000_000_000,
            day: Some(5_000_000),
            exchange_day: None,
            net: None,
        }
    );
    assert_eq!(
        Limits::certification().get(Asset::Usdt),
        AssetLimits {
            ceiling: usdt,
            day: Some(5_000_000_000),
            exchange_day: None,
            net: None,
        }
    );
    assert_eq!(
        Limits::certification().get(Asset::Eth),
        AssetLimits {
            ceiling: 10_u128.pow(27),
            day: None,
            exchange_day: None,
            net: None,
        }
    );
    assert_eq!(
        Limits::certification().get(Asset::Trx),
        AssetLimits {
            ceiling: usdt,
            day: None,
            exchange_day: None,
            net: None,
        }
    );
    for asset in [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt] {
        assert_eq!(
            hard_maximum(asset),
            Limits::certification().get(asset).ceiling
        );
    }
}

#[test]
fn a_launch_carries_rails_and_operators_exactly_under_format_2() {
    let j = journals();
    let launch_1 = &j[0][0].line;
    let launch_2 = &j[1][0].line;
    let launch_2_body = value(launch_2)["body"].clone();
    assert!(
        Record::parse_line(&planted(launch_1, |v| v["fmt"] = 2.into())).is_err(),
        "a format-2 launch with format 1's body is taken"
    );
    assert!(
        Record::parse_line(&planted(launch_1, |v| v["body"] = launch_2_body.clone())).is_err(),
        "a format-1 launch with rails and operators is taken"
    );
    assert!(
        Record::parse_line(&planted(launch_2, |v| {
            v["body"]["rails"] = serde_json::json!([]);
        }))
        .is_ok(),
        "a format-2 launch with no rails (the local environment) is refused"
    );
}

#[test]
fn an_upgrade_or_a_launch_comes_only_from_its_constructor_and_upgrades_only_a_format_1_chain() {
    let j = journals();
    let custody = custody_of(&j[0][2].line);
    let (mut chain, _) = Chain::launch(Generation::new(1), UtcMicros::new(1), 1).expect("launch");
    let head = chain.head();
    chain
        .append(
            UtcMicros::new(2),
            None,
            Body::FormatUpgrade {
                parent: head,
                from_format: 1,
                custody: custody.clone(),
                rule_version: 1,
                opening: Opening::default(),
            },
        )
        .expect_err("an upgrade appended as an ordinary record");
    chain
        .upgrade(Generation::new(1), UtcMicros::new(2), custody.clone())
        .expect_err("an upgrade in its parent's generation");
    let (upgraded, _) = chain
        .upgrade(Generation::new(2), UtcMicros::new(2), custody.clone())
        .expect("upgrades");
    upgraded
        .upgrade(Generation::new(3), UtcMicros::new(3), custody)
        .expect_err("a format-2 chain upgrades again");
}

#[test]
fn custody_terms_follow_section_2() {
    let key = |b: u8| OperatorKey::from_bytes([b; 32]);
    let btc = |minimum| Rail {
        id: "BTC/bitcoin-regtest".to_owned(),
        minimum,
        token: None,
    };
    Custody::new(vec![btc(10_000)], [key(1), key(3)]).expect("one BTC rail");
    Custody::new(vec![], [key(1), key(3)]).expect("no rails: the local environment");
    Custody::new(vec![btc(1)], [key(1), key(3)]).expect_err("a BTC minimum other than 10,000");
    Custody::new(vec![btc(10_000)], [key(3), key(1)]).expect_err("operator keys falling");
    Custody::new(vec![btc(10_000)], [key(1), key(1)]).expect_err("equal operator keys");
    Custody::new(
        vec![Rail {
            id: "USDT/ethereum-anvil".to_owned(),
            minimum: 1_000_000,
            token: None,
        }],
        [key(1), key(3)],
    )
    .expect_err("a USDT rail with no token");
    Custody::new(vec![btc(10_000), btc(10_000)], [key(1), key(3)]).expect_err("a rail twice");
}

fn store(records: &[Record]) -> BTreeMap<SegmentKey, Vec<u8>> {
    let mut runs: Vec<Vec<Record>> = Vec::new();
    for r in records {
        let starts = matches!(
            r.body,
            Body::Launch { .. } | Body::FormatUpgrade { .. } | Body::RegionLossRecovery { .. }
        );
        match runs.last_mut() {
            Some(run)
                if !starts
                    && run.last().map(|l| l.position.generation())
                        == Some(r.position.generation()) =>
            {
                run.push(r.clone());
            }
            _ => runs.push(vec![r.clone()]),
        }
    }
    runs.iter()
        .map(|rs| {
            let s = Segment::cut(rs).expect("cut");
            (s.key(), s.bytes().to_vec())
        })
        .collect()
}

fn sample(chain: &mut Chain, i: u64) -> Record {
    chain
        .append(
            UtcMicros::new(1000 + i),
            Some(AccountId::new(1)),
            Body::ClockSample {
                offset_ns: 1,
                error_ns: 100,
            },
        )
        .expect("append")
}

#[test]
fn the_walk_follows_an_upgrade_into_its_generation_and_refuses_a_record_of_another_format() {
    let custody = custody_of(&journals()[0][2].line);
    let g1 = Generation::new(0x11);
    let g2 = Generation::new(0x22);
    let (mut chain, launch) = Chain::launch(g1, UtcMicros::new(1), 1).expect("launch");
    let mut records = vec![launch, sample(&mut chain, 1), sample(&mut chain, 2)];
    let (mut upgraded, upgrade) = chain
        .upgrade(g2, UtcMicros::new(10), custody)
        .expect("upgrade");
    records.push(upgrade);
    records.push(sample(&mut upgraded, 3));
    records.push(sample(&mut upgraded, 4));
    let w = walk(&store(&records), Checkpoint::before_launch(g1), None);
    assert_eq!(w.stop, Stop::End);
    assert_eq!(w.records, records);
    assert!(w.records[3..].iter().all(|r| r.format == RecordFormat::Two));

    let mut format_1_in_2 = records.clone();
    let mut odd = Chain::resume(
        format_1_in_2[4].clone().position_checkpoint(),
        RecordFormat::One,
        None,
    );
    format_1_in_2[5] = sample(&mut odd, 4);
    let w = walk(&store(&format_1_in_2), Checkpoint::before_launch(g1), None);
    assert!(matches!(w.stop, Stop::Mismatch(_)), "{:?}", w.stop);
    assert_eq!(w.records.len(), 5);
}

trait CheckpointOf {
    fn position_checkpoint(self) -> Checkpoint;
}

impl CheckpointOf for Record {
    fn position_checkpoint(self) -> Checkpoint {
        let hash = self.hash().expect("hashes");
        Checkpoint::new(self.position, hash)
    }
}

#[test]
fn a_recovery_after_the_upgrade_keeps_format_2() {
    let custody = custody_of(&journals()[0][2].line);
    let g1 = Generation::new(0x11);
    let g2 = Generation::new(0x22);
    let g3 = Generation::new(0x33);
    let (mut chain, launch) = Chain::launch(g1, UtcMicros::new(1), 1).expect("launch");
    let mut records = vec![launch, sample(&mut chain, 1)];
    let (mut upgraded, upgrade) = chain
        .upgrade(g2, UtcMicros::new(10), custody)
        .expect("upgrade");
    records.push(upgrade);
    records.push(sample(&mut upgraded, 2));
    let parent = upgraded.head();
    let (_, recovery) = Chain::recover(
        g3,
        parent,
        RecordFormat::Two,
        vec![],
        UtcMicros::new(20),
        None,
    )
    .expect("recover");
    assert_eq!(recovery.format, RecordFormat::Two);
    let mut kept = records.clone();
    kept.push(recovery);
    let w = walk(&store(&kept), Checkpoint::before_launch(g1), None);
    assert_eq!(w.stop, Stop::End);
    assert_eq!(w.records.len(), 5);

    let (_, recovery_1) = Chain::recover(
        g3,
        parent,
        RecordFormat::One,
        vec![],
        UtcMicros::new(20),
        None,
    )
    .expect("recover");
    let mut wrong = records;
    wrong.push(recovery_1);
    let w = walk(&store(&wrong), Checkpoint::before_launch(g1), None);
    assert!(
        matches!(w.stop, Stop::Mismatch(_)),
        "a format-1 recovery after the upgrade: {:?}",
        w.stop
    );
}

#[test]
fn a_walk_from_a_format_2_checkpoint_refuses_a_format_1_record_after_it() {
    let custody = custody_of(&journals()[0][2].line);
    let g1 = Generation::new(0x11);
    let g2 = Generation::new(0x22);
    let (mut chain, launch) = Chain::launch(g1, UtcMicros::new(1), 1).expect("launch");
    let mut records = vec![launch, sample(&mut chain, 1)];
    let (mut upgraded, upgrade) = chain
        .upgrade(g2, UtcMicros::new(10), custody)
        .expect("upgrade");
    records.push(upgrade);
    records.push(sample(&mut upgraded, 2));
    let from = records[3].clone().position_checkpoint();
    let mut odd = Chain::resume(from, RecordFormat::One, None);
    records.push(sample(&mut odd, 3));
    let w = walk(&store(&records), from, None);
    assert!(matches!(w.stop, Stop::Mismatch(_)), "{:?}", w.stop);
    assert!(w.records.is_empty(), "{:?}", w.records);
}

fn forged_upgrade(parent: Checkpoint, generation: Generation, custody: Custody) -> Record {
    Record {
        position: fbx_journal::Position::new(generation, parent.position.seq() + 1),
        format: RecordFormat::Two,
        time: UtcMicros::new(50),
        account: None,
        prev: parent.hash,
        body: Body::FormatUpgrade {
            parent,
            from_format: 1,
            custody,
            rule_version: 2,
            opening: Opening::default(),
        },
    }
}

#[test]
fn the_walk_refuses_an_upgrade_from_a_format_2_tail_or_into_a_used_generation() {
    let custody = custody_of(&journals()[0][2].line);
    let g1 = Generation::new(0x11);
    let g2 = Generation::new(0x22);
    let g3 = Generation::new(0x33);
    let (mut chain, launch) = Chain::launch(g1, UtcMicros::new(1), 1).expect("launch");
    let mut records = vec![launch, sample(&mut chain, 1)];
    let (mut upgraded, upgrade) = chain
        .upgrade(g2, UtcMicros::new(10), custody.clone())
        .expect("upgrade");
    records.push(upgrade);
    records.push(sample(&mut upgraded, 2));
    let mut twice = records.clone();
    twice.push(forged_upgrade(upgraded.head(), g3, custody.clone()));
    let w = walk(&store(&twice), Checkpoint::before_launch(g1), None);
    assert_eq!(
        w.records.len(),
        4,
        "the walk stops before an upgrade from format 2"
    );
    assert_ne!(w.stop, Stop::End);

    let (mut chain, launch) = Chain::launch(g1, UtcMicros::new(1), 1).expect("launch");
    let mut records = vec![launch, sample(&mut chain, 1)];
    let (recovered, recovery) = Chain::recover(
        g3,
        chain.head(),
        RecordFormat::One,
        vec![],
        UtcMicros::new(5),
        None,
    )
    .expect("recover");
    records.push(recovery);
    let (_, back) = recovered
        .upgrade(g1, UtcMicros::new(10), custody)
        .expect("an upgrade naming the launch's generation");
    records.push(back);
    let w = walk(&store(&records), Checkpoint::before_launch(g1), None);
    assert_eq!(
        w.records.len(),
        3,
        "the walk does not follow an upgrade into a used generation"
    );
    assert_eq!(
        w.unreached.len(),
        1,
        "the upgrade's segment is left unreached"
    );
}

#[test]
fn a_walk_from_a_trusted_checkpoint_without_its_segment_holds_the_format_it_is_given() {
    let custody = custody_of(&journals()[0][2].line);
    let g1 = Generation::new(0x11);
    let g2 = Generation::new(0x22);
    let (mut chain, launch) = Chain::launch(g1, UtcMicros::new(1), 1).expect("launch");
    let _ = (launch, sample(&mut chain, 1));
    let trusted = chain.head();
    let (mut upgraded, upgrade) = chain
        .upgrade(g2, UtcMicros::new(10), custody)
        .expect("upgrade");
    let after = vec![upgrade, sample(&mut upgraded, 2)];
    let only_after = store(&after);
    let w = fbx_journal::walk_from(&only_after, trusted, RecordFormat::One, None);
    assert_eq!(w.stop, Stop::End, "a format-1 checkpoint takes its upgrade");
    assert_eq!(w.records, after);

    let from_2 = upgraded.head();
    let mut odd = Chain::resume(from_2, RecordFormat::One, None);
    let mixed = vec![sample(&mut odd, 3)];
    let w = fbx_journal::walk_from(&store(&mixed), from_2, RecordFormat::Two, None);
    assert!(matches!(w.stop, Stop::Mismatch(_)), "{:?}", w.stop);
    assert!(w.records.is_empty());
}

#[test]
fn an_upgrade_and_a_launch_carry_rule_version_2_and_certifications_markets_and_take_each_bound() {
    let j = journals();
    let up = &j[0][2].line;
    let launch = &j[1][0].line;
    assert_eq!(
        custody_of(up).limits().markets(),
        MarketLimits::certification()
    );
    assert_eq!(
        custody_of(launch).limits().markets(),
        MarketLimits::certification()
    );
    assert_eq!(
        MarketLimits::certification(),
        MarketLimits {
            max_lots: 10_000,
            max_open: 200,
            max_price: 10_000_000_000,
            max_value: 1_000_000_000_000,
            min_price: 1,
        },
        "1 BTC, 200 orders, 0.01 to 100,000,000 USDT and 1,000,000 USDT (section 9)"
    );
    for line in [up, launch] {
        assert!(
            matches!(
                Record::parse_line(line).expect("parses").body,
                Body::FormatUpgrade {
                    rule_version: 2,
                    ..
                } | Body::Launch {
                    rule_version: 2,
                    ..
                }
            ),
            "rule version 2: {line}"
        );
    }
    let mut old = value(launch);
    old["body"]["rule_version"] = 1.into();
    Record::parse_line(&line_of(&old)).expect_err("a format-2 launch with rule version 1");
    for (what, markets) in [
        (
            "at each lower bound",
            serde_json::json!({"BTC-USDT": {"max_lots": 1, "max_open": 1, "max_price": 10_000_000_000_u64, "max_value": "1", "min_price": 10_000_000_000_u64}}),
        ),
        (
            "at each upper bound",
            serde_json::json!({"BTC-USDT": {"max_lots": 10_000_000, "max_open": 200, "max_price": 10_000_000_000_u64, "max_value": "100000000000000", "min_price": 1}}),
        ),
    ] {
        for base in [up, launch] {
            let line = planted(base, |v| v["body"]["markets"] = markets.clone());
            let record =
                Record::parse_line(&line).unwrap_or_else(|e| panic!("markets {what} refused: {e}"));
            assert_eq!(record.to_line().expect("encodes"), line, "{what}");
        }
    }
    for (what, change) in [
        ("without markets", None),
        ("with max_lots 0", Some(("max_lots", serde_json::json!(0)))),
        (
            "with max_open 201",
            Some(("max_open", serde_json::json!(201))),
        ),
    ] {
        for base in [up, launch] {
            let line = planted(base, |v| match &change {
                None => {
                    v["body"].as_object_mut().expect("a body").remove("markets");
                }
                Some((key, to)) => v["body"]["markets"]["BTC-USDT"][*key] = to.clone(),
            });
            assert!(Record::parse_line(&line).is_err(), "{what} is taken");
        }
    }
}

fn test_custody() -> Custody {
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

fn snapshot_of(chain: &Chain, format: u32) -> Body {
    Body::Snapshot {
        covers: chain.head().position,
        digest: [7; 32],
        format,
    }
}

#[test]
fn a_snapshot_record_names_encoding_4_or_5_only_under_format_2() {
    let terms = test_custody();
    let (two, _) = Chain::launch_format_2(Generation::new(2), UtcMicros::new(1), 2, terms)
        .expect("a format-2 launch");
    for (format, taken) in [
        (1, false),
        (2, false),
        (3, false),
        (4, true),
        (5, true),
        (0, false),
        (6, false),
    ] {
        assert_eq!(
            two.clone()
                .append(UtcMicros::new(2), None, snapshot_of(&two, format))
                .is_ok(),
            taken,
            "snapshot.format {format} under format 2"
        );
    }
    let (one, _) = Chain::launch(Generation::new(1), UtcMicros::new(1), 1).expect("launch");
    for (format, taken) in [(3, true), (4, false), (5, false)] {
        assert_eq!(
            one.clone()
                .append(UtcMicros::new(2), None, snapshot_of(&one, format))
                .is_ok(),
            taken,
            "snapshot.format {format} under format 1"
        );
    }
}

#[test]
fn a_journal_holding_the_switch_parses_in_fbx_journal() {
    let generation = Generation::new(2);
    let (mut chain, launch) =
        Chain::launch_format_2(generation, UtcMicros::new(1), 2, test_custody())
            .expect("a format-2 launch");
    let mut records = vec![launch];
    records.push(sample(&mut chain, 1));
    let switch = chain
        .append(UtcMicros::new(3), None, snapshot_of(&chain, 5))
        .expect("a switch record");
    records.push(switch.clone());
    let w = walk(
        &store(&records),
        Checkpoint::before_launch(generation),
        None,
    );
    assert_eq!(w.stop, Stop::End);
    assert_eq!(w.records, records);
    assert!(
        matches!(w.records[2].body, Body::Snapshot { format: 5, .. }),
        "{:?}",
        w.records[2].body
    );
    let line = switch.to_line().expect("encodes");
    assert!(
        matches!(
            Record::parse_line(&line)
                .expect("a switch line parses")
                .body,
            Body::Snapshot { format: 5, .. }
        ),
        "{line}"
    );

    let (mut control, launch) =
        Chain::launch_format_2(generation, UtcMicros::new(1), 2, test_custody())
            .expect("a format-2 launch");
    let mut controls = vec![launch];
    controls.push(sample(&mut control, 1));
    let four = control
        .append(UtcMicros::new(3), None, snapshot_of(&control, 4))
        .expect("an encoding-4 control");
    controls.push(four);
    let w = walk(
        &store(&controls),
        Checkpoint::before_launch(generation),
        None,
    );
    assert_eq!(w.stop, Stop::End);
    assert_eq!(w.records, controls);
}

#[test]
fn an_encoding_4_record_after_an_encoding_5_one_is_refused() {
    let generation = Generation::new(2);
    let (mut chain, launch) =
        Chain::launch_format_2(generation, UtcMicros::new(1), 2, test_custody())
            .expect("a format-2 launch");
    let switch = chain
        .append(UtcMicros::new(2), None, snapshot_of(&chain, 5))
        .expect("a switch record");
    let older = chain
        .append(UtcMicros::new(3), None, snapshot_of(&chain, 4))
        .expect_err("an encoding-4 record after the switch");
    assert!(older.to_string().contains("older than"), "{older}");

    let four = Record {
        position: Position::new(switch.position.generation(), switch.position.seq() + 1),
        format: RecordFormat::Two,
        time: UtcMicros::new(3),
        account: None,
        prev: switch.hash().expect("hashes"),
        body: Body::Snapshot {
            covers: switch.position,
            digest: [9; 32],
            format: 4,
        },
    };
    let records = vec![launch, switch, four];
    let w = walk(
        &store(&records),
        Checkpoint::before_launch(generation),
        None,
    );
    assert!(matches!(w.stop, Stop::Mismatch(_)), "{:?}", w.stop);
    assert_eq!(w.records.len(), 2);
}

#[test]
fn an_upgrades_baseline_and_fees_hold_the_four_assets_with_gas_assets_at_zero() {
    let j = journals();
    let up = &j[0][2].line;
    let funded = planted(up, |v| {
        v["body"]["baseline"]["USDT"] = "5000".into();
        v["body"]["fees"]["USDT"] = "3000".into();
        v["body"]["baseline"]["BTC"] = "70000".into();
    });
    for line in [up, &funded] {
        let record = Record::parse_line(line).expect("an upgrade with its baseline and fees");
        assert_eq!(
            &record.to_line().expect("a line"),
            line,
            "it re-encodes as written"
        );
    }
    let past = "85070591730234615865843651857942052865";
    let cases: Vec<(&str, String)> = vec![
        (
            "with no baseline",
            planted(up, |v| {
                v["body"]
                    .as_object_mut()
                    .expect("a body")
                    .remove("baseline");
            }),
        ),
        (
            "with no fees",
            planted(up, |v| {
                v["body"].as_object_mut().expect("a body").remove("fees");
            }),
        ),
        (
            "with a baseline missing BTC",
            planted(up, |v| {
                v["body"]["baseline"]
                    .as_object_mut()
                    .expect("a map")
                    .remove("BTC");
            }),
        ),
        (
            "with a baseline naming a fifth asset",
            planted(up, |v| {
                v["body"]["baseline"]["DOGE"] = "0".into();
            }),
        ),
        (
            "with a baseline amount as a number",
            planted(up, |v| {
                v["body"]["baseline"]["USDT"] = 5.into();
            }),
        ),
        (
            "with a baseline amount with a leading zero",
            planted(up, |v| {
                v["body"]["baseline"]["USDT"] = "05".into();
            }),
        ),
        (
            "with a baseline amount past 2^126",
            planted(up, |v| {
                v["body"]["baseline"]["USDT"] = past.into();
            }),
        ),
        (
            "with ETH in the baseline",
            planted(up, |v| {
                v["body"]["baseline"]["ETH"] = "1".into();
            }),
        ),
        (
            "with TRX in the baseline",
            planted(up, |v| {
                v["body"]["baseline"]["TRX"] = "1".into();
            }),
        ),
        (
            "with a BTC fee",
            planted(up, |v| {
                v["body"]["fees"]["BTC"] = "1".into();
            }),
        ),
    ];
    for (what, line) in cases {
        assert!(
            Record::parse_line(&line).is_err(),
            "an upgrade {what} is taken"
        );
    }
}

#[test]
fn a_format_upgrade_with_deposit_day_is_refused() {
    let j = journals();
    let up = &j[0][2].line;
    Record::parse_line(up).expect("the four-key upgrade control");
    let five = planted(up, |v| {
        for asset in ["BTC", "ETH", "TRX", "USDT"] {
            let user = asset == "BTC" || asset == "USDT";
            v["body"]["limits"][asset]["deposit_day"] = if user {
                v["body"]["limits"][asset]["day"].clone()
            } else {
                Value::Null
            };
        }
    });
    let refused = Record::parse_line(&five).expect_err("a format_upgrade takes no deposit_day");
    assert!(
        refused
            .to_string()
            .contains("exists only in a pilot-rules journal"),
        "{refused}"
    );
}

#[test]
fn a_format_upgrade_to_mainnet_rails_with_deposit_day_is_refused_for_its_deposit_day() {
    let j = journals();
    let up = &j[0][2].line;
    let mainnet = planted(up, |v| {
        v["body"]["rails"] = serde_json::json!([
            {"minimum": "10000", "rail": "BTC/bitcoin", "token": null},
            {"minimum": "0", "rail": "ETH/ethereum", "token": null},
            {"minimum": "1000000", "rail": "USDT/ethereum", "token": "0xdac17f958d2ee523a2206206994597c13d831ec7"},
        ]);
    });
    let control = Record::parse_line(&mainnet).expect_err("the four-key mainnet upgrade control");
    assert!(
        control.to_string().contains("names a mainnet rail"),
        "{control}"
    );
    let five = planted(&mainnet, |v| {
        for asset in ["BTC", "ETH", "TRX", "USDT"] {
            let user = asset == "BTC" || asset == "USDT";
            v["body"]["limits"][asset]["deposit_day"] = if user {
                v["body"]["limits"][asset]["day"].clone()
            } else {
                Value::Null
            };
        }
    });
    let refused = Record::parse_line(&five).expect_err("a format_upgrade takes no deposit_day");
    assert!(
        refused
            .to_string()
            .contains("exists only in a pilot-rules journal"),
        "{refused}"
    );
}
