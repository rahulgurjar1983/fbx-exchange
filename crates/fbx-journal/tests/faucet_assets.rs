//! Plan 1zb section 16, slice FA: the launch terms may declare the faucet's assets in an optional
//! `faucet_assets`. Terms without it keep every existing line byte for byte; a list is carried by
//! the format-2 `launch` and the `format_upgrade`; a bad list is refused when the terms load.

use fbx_journal::{Asset, Body, Credit, Custody, Record};
use serde_json::{Value, json};

const FORMAT_2_LINES: &str = include_str!("record_lines_format2.json");
const MAINNET_LINES: &str = include_str!("record_lines_mainnet.json");
const FAUCET_LINES: &str = include_str!("record_lines_faucet.json");

fn journals(doc: &str) -> Vec<Vec<(String, String)>> {
    let doc: Value = serde_json::from_str(doc).expect("the vectors parse");
    doc["journals"]
        .as_array()
        .expect("journals")
        .iter()
        .map(|j| {
            j["lines"]
                .as_array()
                .expect("lines")
                .iter()
                .map(|l| {
                    (
                        l["line"].as_str().expect("a line").to_owned(),
                        l["hash"].as_str().expect("a hash").to_owned(),
                    )
                })
                .collect()
        })
        .collect()
}

fn terms_of(record: &Record) -> Option<&Custody> {
    if let Body::Launch {
        custody: Some(terms),
        ..
    } = &record.body
    {
        Some(terms)
    } else if let Body::FormatUpgrade { custody, .. } = &record.body {
        Some(custody)
    } else {
        None
    }
}

fn reencodes(line: &str, hash: &str) -> Record {
    let record = Record::parse_line(line).unwrap_or_else(|e| panic!("{e}: {line}"));
    assert_eq!(record.to_line().expect("encodes"), line, "byte for byte");
    assert_eq!(record.hash().expect("hashes").to_string(), hash, "{line}");
    record
}

fn faucet_line(journal: usize, line: usize) -> (Record, Value) {
    let (text, hash) = &journals(FAUCET_LINES)[journal][line];
    (
        reencodes(text, hash),
        serde_json::from_str(text).expect("JSON"),
    )
}

fn with_body(mut line: Value, field: &str, value: Value) -> String {
    line["body"][field] = value;
    serde_json::to_string(&line).expect("encodes")
}

fn terms_file(body: &Value) -> Value {
    json!({
        "limits": body["limits"],
        "markets": body["markets"],
        "operators": body["operators"],
        "rails": body["rails"],
    })
}

#[test]
fn terms_without_faucet_assets_keep_every_existing_line_byte_for_byte() {
    for doc in [FORMAT_2_LINES, MAINNET_LINES] {
        let mut starts = 0;
        for journal in journals(doc) {
            for (line, hash) in &journal {
                let record = reencodes(line, hash);
                if let Some(terms) = terms_of(&record) {
                    starts += 1;
                    assert_eq!(terms.faucet_assets(), None, "no list: {line}");
                    assert!(!line.contains("faucet_assets"), "{line}");
                }
            }
        }
        assert!(starts > 0, "every vector file has a generation's terms");
    }
}

#[test]
fn the_faucet_vector_lines_reencode_and_carry_their_lists() {
    let journals = journals(FAUCET_LINES);
    for journal in &journals {
        for (line, hash) in journal {
            reencodes(line, hash);
        }
    }
    let lists: Vec<Option<Vec<Asset>>> = journals
        .iter()
        .flat_map(|j| j.iter())
        .filter_map(|(line, _)| {
            let record = Record::parse_line(line).expect("a record");
            terms_of(&record).map(|t| t.faucet_assets().map(<[Asset]>::to_vec))
        })
        .collect();
    assert_eq!(
        lists,
        vec![
            Some(vec![Asset::Usdt]),
            Some(vec![]),
            Some(vec![Asset::Usdt])
        ],
        "a launch listing USDT, one listing nothing, an upgrade listing USDT"
    );
    let (claim, _) = faucet_line(0, 5);
    assert_eq!(
        claim.body,
        Body::FaucetCredit {
            day: 20_762,
            credits: vec![Credit {
                asset: Asset::Usdt,
                amount: 10_000_000_000,
            }],
        },
        "a claim on the USDT-only terms credits 10,000 USDT alone"
    );
}

#[test]
fn launch_terms_listing_usdt_load_into_the_launch_line() {
    let (launch, value) = faucet_line(0, 0);
    let listed = terms_of(&launch).expect("terms").clone();
    let mut file = terms_file(&value["body"]);
    let unlisted = Custody::from_launch_terms(file.to_string().as_bytes()).expect("no list");
    assert_eq!(unlisted.faucet_assets(), None, "absent stays absent");
    assert_ne!(unlisted, listed, "the list is part of the terms");
    file["faucet_assets"] = json!(["USDT"]);
    let loaded = Custody::from_launch_terms(file.to_string().as_bytes()).expect("a USDT list");
    assert_eq!(loaded, listed, "the file's list is the launch's");
    assert_eq!(
        unlisted.with_faucet_assets(vec![Asset::Usdt]).ok(),
        Some(listed.clone())
    );
    let mut written = launch.clone();
    written.body = Body::Launch {
        rule_version: 2,
        custody: Some(loaded),
    };
    assert_eq!(
        written.to_line().expect("encodes"),
        journals(FAUCET_LINES)[0][0].0,
        "the launch writes the list as the vector does"
    );
    file["faucet_assets"] = json!([]);
    let closed = Custody::from_launch_terms(file.to_string().as_bytes()).expect("an empty list");
    assert_eq!(closed.faucet_assets(), Some(&[][..]));
    file["faucet_assets"] = json!(["BTC", "USDT"]);
    let both = Custody::from_launch_terms(file.to_string().as_bytes()).expect("both assets");
    assert_eq!(both.faucet_assets(), Some(&[Asset::Btc, Asset::Usdt][..]));
}

#[test]
fn a_bad_faucet_list_is_refused_when_the_terms_load_and_in_a_line() {
    let (launch, value) = faucet_line(0, 0);
    let (_, upgrade) = faucet_line(2, 2);
    let mut file = terms_file(&value["body"]);
    let terms = terms_of(&launch).expect("terms").clone();
    for bad in [
        json!(["ETH"]),
        json!(["TRX"]),
        json!(["USDT", "USDT"]),
        json!(["USDT", "BTC"]),
        json!(["usdt"]),
        json!([1]),
        json!("USDT"),
        json!(null),
    ] {
        file["faucet_assets"] = bad.clone();
        assert!(
            Custody::from_launch_terms(file.to_string().as_bytes()).is_err(),
            "the file's list {bad} is refused"
        );
        for line in [&value, &upgrade] {
            let text = with_body(line.clone(), "faucet_assets", bad.clone());
            assert!(
                Record::parse_line(&text).is_err(),
                "a line with {bad}: {text}"
            );
        }
    }
    for bad in [
        vec![Asset::Eth],
        vec![Asset::Trx],
        vec![Asset::Usdt, Asset::Usdt],
        vec![Asset::Usdt, Asset::Btc],
    ] {
        assert!(
            terms.clone().with_faucet_assets(bad.clone()).is_err(),
            "{bad:?}"
        );
    }
}

#[test]
fn under_format_2_a_claim_may_credit_one_faucet_asset() {
    let (_, claim) = faucet_line(0, 5);
    let btc = json!({"amount": "10000000", "asset": "BTC"});
    let usdt = json!({"amount": "10000000000", "asset": "USDT"});
    for (credits, valid) in [
        (json!([usdt]), true),
        (json!([btc]), true),
        (json!([btc, usdt]), true),
        (json!([usdt, btc]), false),
        (json!([]), false),
        (json!([{"amount": "1", "asset": "USDT"}]), false),
    ] {
        let text = with_body(claim.clone(), "credits", credits.clone());
        assert_eq!(
            Record::parse_line(&text).is_ok(),
            valid,
            "format 2, {credits}"
        );
        let mut one = claim.clone();
        one["fmt"] = json!(1);
        let text = with_body(one, "credits", credits.clone());
        assert_eq!(
            Record::parse_line(&text).is_ok(),
            credits == json!([btc, usdt]),
            "format 1 keeps exactly its two credits, {credits}"
        );
    }
}
