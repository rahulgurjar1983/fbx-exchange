use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use ed25519_dalek::{Signer, SigningKey};
use fbx_io::JournalDb;
use fbx_journal::{
    AdjustReason, Asset, Body, Chain, Checkpoint, Custody, CustodyEvent, Generation, Ledger,
    Limits, MarketLimits, OperatorKey, OperatorSignature, Rail, Record, RecordFormat, UtcMicros,
    ledger_id,
};
use rand::RngExt;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use super::{
    Exchange, MadeKey, SYNCED, connect, exchange_on_records, exchange_with, internal_url, made_key,
    signed, verifier_setup,
};

const SETTING: &str = "FBX_LAUNCH_TERMS";
const REFUSED: i32 = 2;
const BTC_FAUCET: i128 = 10_000_000;
const USDT_FAUCET: i128 = 10_000_000_000;
const LIMITS_NONCE: u128 = 0x5a5a_0001;

fn now_micros() -> UtcMicros {
    UtcMicros::new(
        u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("after 1970")
                .as_micros(),
        )
        .expect("fits"),
    )
}

fn keys(seeds: [u8; 2]) -> [SigningKey; 2] {
    let mut keys = seeds.map(|b| SigningKey::from_bytes(&[b; 32]));
    keys.sort_by_key(|k| k.verifying_key().to_bytes());
    keys
}

fn operator_keys(keys: &[SigningKey; 2]) -> [OperatorKey; 2] {
    [0, 1].map(|i| OperatorKey::from_bytes(keys[i].verifying_key().to_bytes()))
}

fn operators_json(keys: &[SigningKey; 2]) -> Value {
    json!(operator_keys(keys).map(|k| k.to_string()))
}

fn regtest() -> Value {
    json!({"minimum": "10000", "rail": "BTC/bitcoin-regtest", "token": null})
}

fn regtest_rail() -> Rail {
    Rail {
        id: "BTC/bitcoin-regtest".to_owned(),
        minimum: 10_000,
        token: None,
    }
}

fn certification_limits() -> Value {
    json!({
        "BTC": {"ceiling": "2100000000000000", "day": "5000000", "exchange_day": null, "net": null},
        "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "exchange_day": null, "net": null},
        "TRX": {"ceiling": "1000000000000000000", "day": null, "exchange_day": null, "net": null},
        "USDT": {"ceiling": "1000000000000000000", "day": "5000000000", "exchange_day": null, "net": null},
    })
}

fn certification_markets() -> Value {
    json!({"BTC-USDT": {"max_lots": 10000, "max_open": 200, "max_price": 10_000_000_000_u64, "max_value": "1000000000000", "min_price": 1}})
}

fn pilot_limits() -> Value {
    json!({
        "BTC": {"ceiling": "2100000000000000", "day": "1800000", "exchange_day": "1800000", "net": "90000"},
        "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "exchange_day": null, "net": null},
        "TRX": {"ceiling": "1000000000000000000", "day": null, "exchange_day": null, "net": null},
        "USDT": {"ceiling": "1000000000000000000", "day": "1000000000", "exchange_day": "1000000000", "net": "50000000"},
    })
}

fn terms(keys: &[SigningKey; 2], rails: &[Value]) -> Value {
    json!({"operators": operators_json(keys), "rails": rails})
}

fn regtest_terms(keys: &[SigningKey; 2]) -> Value {
    terms(keys, &[regtest()])
}

fn custody(keys: &[SigningKey; 2]) -> Custody {
    Custody::new(vec![regtest_rail()], operator_keys(keys)).expect("regtest terms")
}

fn terms_file(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    let next = dir.join(format!(".{name}.next"));
    std::fs::write(&next, contents).expect("a terms file");
    std::fs::set_permissions(&next, std::fs::Permissions::from_mode(0o600))
        .expect("an owner-only file");
    std::fs::rename(&next, &path).expect("the terms file replaced whole");
    path
}

fn path_text(path: &Path) -> String {
    path.display().to_string()
}

fn overrides(settings: &[(String, String)]) -> Vec<(&str, &str)> {
    settings
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect()
}

struct Roles {
    settings: Vec<(String, String)>,
    custody: reqwest::Client,
    operator: reqwest::Client,
}

fn roles(dir: &Path) -> Roles {
    let setup = verifier_setup(dir);
    let settings = setup
        .settings
        .into_iter()
        .filter(|(k, _)| {
            !k.starts_with("FBX_VERIFIER_")
                && k != "FBX_BACKUP_POSITION"
                && k != "FBX_BACKUP_BUCKET"
        })
        .collect();
    Roles {
        settings,
        custody: setup.custody_client,
        operator: setup.operator_client,
    }
}

struct Launched {
    x: Exchange,
    roles: Roles,
    path: PathBuf,
    dir: tempfile::TempDir,
}

async fn launched_with(file: &str, extra: &[(&str, &str)]) -> Launched {
    let dir = tempfile::tempdir().expect("a directory");
    let path = terms_file(dir.path(), "terms.json", file);
    let roles = roles(dir.path());
    let mut settings = roles.settings.clone();
    settings.push((SETTING.to_owned(), path_text(&path)));
    let mut all = overrides(&settings);
    all.extend_from_slice(extra);
    let x = exchange_with(SYNCED, &all).await;
    Launched {
        x,
        roles,
        path,
        dir,
    }
}

async fn launched(file: &Value) -> Launched {
    let mut l = launched_with(&file.to_string(), &[]).await;
    l.x.serving().await;
    l
}

impl Launched {
    async fn journal(&mut self) -> Value {
        journal_of(&mut self.x, &self.roles.custody).await
    }

    async fn adjust(&mut self, body: String) -> (u16, Value) {
        let port = self.x.listening("FBX_OPERATOR_LISTEN").await.port();
        let response = self
            .roles
            .operator
            .post(internal_url(port, "/operator/v1/house_adjust"))
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .expect("the operator listener answers");
        let status = response.status().as_u16();
        (
            status,
            serde_json::from_str(&response.text().await.expect("an answer")).expect("JSON"),
        )
    }
}

async fn journal_of(x: &mut Exchange, custody: &reqwest::Client) -> Value {
    let port = x.listening("FBX_CUSTODY_LISTEN").await.port();
    let response = custody
        .get(internal_url(port, "/internal/v1/journal"))
        .send()
        .await
        .expect("the custody listener answers");
    assert_eq!(response.status().as_u16(), 200);
    serde_json::from_str(&response.text().await.expect("an answer")).expect("JSON")
}

/// The journal answer of a regtest-rail journal launched by `launch` with certification's
/// limits.
fn regtest_answer(launch: &Record) -> Value {
    json!({
        "launch": launch.hash().expect("a hash").to_string(),
        "mainnet": false,
        "rails": [regtest()],
        "limits": certification_limits(),
        "markets": certification_markets(),
    })
}

/// The role settings and `FBX_LAUNCH_TERMS` naming `path`, as one list of overrides.
fn seeded_settings(roles: &Roles, path: &Path) -> Vec<(String, String)> {
    let mut settings = roles.settings.clone();
    settings.push((SETTING.to_owned(), path_text(path)));
    settings
}

async fn exit_of(x: &mut Exchange) -> (Option<i32>, String) {
    let exit = tokio::time::timeout(Duration::from_secs(30), x.child.wait())
        .await
        .expect("it exits within 30 s")
        .expect("an exit status");
    let mut stderr = String::new();
    x.child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr)
        .await
        .expect("stderr reads");
    (exit.code(), stderr)
}

async fn refused(x: &mut Exchange, says: &str) -> String {
    let (code, stderr) = exit_of(x).await;
    assert_eq!(code, Some(REFUSED), "exit 2: {stderr}");
    assert!(
        stderr.contains(SETTING) && stderr.contains(says),
        "the refusal names {SETTING} and says {says:?}: {stderr}"
    );
    stderr
}

async fn lease_epoch(x: &Exchange) -> i64 {
    connect(&x.journal_admin())
        .await
        .query_one("SELECT epoch FROM public.lease WHERE id = 1", &[])
        .await
        .expect("the lease row")
        .get(0)
}

async fn refused_before_the_lease(file: &str, says: &str) {
    let dir = tempfile::tempdir().expect("a directory");
    let path = terms_file(dir.path(), "terms.json", file);
    let path = path_text(&path);
    let mut x = exchange_with(SYNCED, &[(SETTING, path.as_str())]).await;
    refused(&mut x, says).await;
    assert_eq!(lease_epoch(&x).await, 0, "{file}: no lease is taken");
    assert!(x.records().await.is_empty(), "{file}: nothing is written");
}

fn format_2_chain(terms: Custody) -> (Chain, Vec<Record>) {
    let now = now_micros();
    let generation = Generation::new(rand::rng().random::<u128>() | 1);
    let (mut chain, launch) =
        Chain::launch_format_2(generation, now, fbx_journal::RULE_VERSION_2, terms)
            .expect("a format-2 launch");
    let listed = chain
        .append(now, None, Body::BookListed)
        .expect("the listing");
    (chain, vec![launch, listed])
}

fn format_1_records() -> Vec<Record> {
    let now = now_micros();
    let generation = Generation::new(rand::rng().random::<u128>() | 1);
    let (mut chain, launch) = Chain::launch(generation, now, 1).expect("a format-1 launch");
    let listed = chain
        .append(now, None, Body::BookListed)
        .expect("the listing");
    vec![launch, listed]
}

fn blank_signature() -> OperatorSignature {
    OperatorSignature {
        operator: OperatorKey::from_bytes([0; 32]),
        signature: [0; 64],
    }
}

fn signatures(keys: &[SigningKey; 2], message: &[u8]) -> [OperatorSignature; 2] {
    [0, 1].map(|i| OperatorSignature {
        operator: OperatorKey::from_bytes(keys[i].verifying_key().to_bytes()),
        signature: keys[i].sign(message).to_bytes(),
    })
}

fn house_adjust(
    keys: &[SigningKey; 2],
    (asset, id): (Asset, &str),
    amount: i128,
    (reason, name): (AdjustReason, &str),
    nonce: u128,
) -> String {
    let evidence = "a spec 1z test".to_owned();
    let event = CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason,
        nonce,
        evidence: evidence.clone(),
        operators: [blank_signature(), blank_signature()],
    };
    let message = event.signed_message().expect("a signed call");
    let operators: Vec<Value> = signatures(keys, &message)
        .iter()
        .map(|s| {
            json!({
                "operator": s.operator.to_string(),
                "signature": hex::encode(s.signature),
            })
        })
        .collect();
    json!({
        "asset": id,
        "amount": amount.to_string(),
        "reason": name,
        "evidence": evidence,
        "nonce": format!("{nonce:032x}"),
        "operators": operators,
    })
    .to_string()
}

fn limits_changed(keys: &[SigningKey; 2]) -> Body {
    let markets = MarketLimits {
        max_open: 50,
        ..MarketLimits::certification()
    };
    let limits = Box::new(Limits::certification().with_markets(markets));
    let nonce = LIMITS_NONCE;
    let unsigned = CustodyEvent::LimitsChanged {
        limits: limits.clone(),
        nonce,
        operators: [blank_signature(), blank_signature()],
    };
    let message = unsigned.signed_message().expect("a signed change");
    Body::Custody(CustodyEvent::LimitsChanged {
        limits,
        nonce,
        operators: signatures(keys, &message),
    })
}

fn launch_of(records: &[Record]) -> Option<Custody> {
    match records.first().map(|r| &r.body) {
        Some(Body::Launch {
            custody: Some(terms),
            ..
        }) => Some(terms.clone()),
        _ => None,
    }
}

fn no_launch_or_upgrade_after(records: &[Record], from: usize) {
    let written: Vec<String> = records[from..]
        .iter()
        .filter(|r| matches!(r.body, Body::Launch { .. } | Body::FormatUpgrade { .. }))
        .map(super::kind_at)
        .collect();
    assert!(
        written.is_empty(),
        "nothing launches or upgrades again: {written:?}"
    );
}

async fn stopped(x: &mut Exchange) {
    x.signal("TERM");
    x.exits_cleanly().await;
}

fn set(x: &mut Exchange, name: &str, value: &str) {
    x.settings.retain(|(k, _)| k != name);
    x.settings.push((name.to_owned(), value.to_owned()));
}

fn mkfifo(path: &Path) {
    assert!(
        std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .expect("mkfifo runs")
            .success(),
        "mkfifo {}",
        path.display()
    );
}

/// Opens the stop point's FIFO for writing once the binary has opened it to wait there; the
/// binary goes on when the answer is dropped.
async fn paused(x: &mut Exchange, fifo: &Path) -> std::fs::File {
    for _ in 0..600 {
        match std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(fifo)
        {
            Ok(file) => return file,
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => {}
            Err(e) => panic!("the stop point {}: {e}", fifo.display()),
        }
        if let Some(report) = x.died().await {
            panic!("the binary never reached its stop point: {report}");
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls each tick until the binary waits at its stop point; 600 ticks are the failure bound"
        )]
        tokio::time::sleep(fbx_budget::TICK).await;
    }
    let report = x.killed().await;
    panic!("the binary never reached its stop point {report}");
}

fn pause_at(dir: &Path, point: &str) -> (PathBuf, String) {
    let fifo = dir.join(format!("{point}.fifo"));
    mkfifo(&fifo);
    let value = format!("{point}:{}", fifo.display());
    (fifo, value)
}

async fn competitor(x: &Exchange, records: &[Record]) {
    let mut db = JournalDb::connect(&x.journal_url, "competitor", fbx_budget::TICK * 20)
        .await
        .expect("the lease is free before the binary takes it");
    db.append(records).await.expect("the competing journal");
    db.release().await.expect("the competitor's lease released");
}

#[tokio::test]
async fn a_test_journal_launches_with_its_rails() {
    let k = keys([31, 32]);
    let mut l = launched(&regtest_terms(&k)).await;
    let records = l.x.records().await;
    assert_eq!(
        launch_of(&records),
        Some(custody(&k)),
        "the journal is launched at format 2 with the file's terms"
    );
    let answer = l.journal().await;
    assert_eq!(
        answer,
        json!({
            "launch": records[0].hash().expect("a hash").to_string(),
            "mainnet": false,
            "rails": [regtest()],
            "limits": certification_limits(),
            "markets": certification_markets(),
        }),
        "the journal answers its launch, its rail and certification's limits"
    );
}

#[tokio::test]
async fn the_pilot_file_launches_its_explicit_limits() {
    let k = keys([33, 34]);
    let file = json!({
        "limits": pilot_limits(),
        "markets": certification_markets(),
        "operators": operators_json(&k),
        "rails": [{"minimum": "10000", "rail": "BTC/bitcoin-testnet4", "token": null}],
    });
    let mut l = launched(&file).await;
    let answer = l.journal().await;
    assert_eq!(answer["mainnet"], false, "{answer}");
    assert_eq!(answer["rails"], file["rails"], "{answer}");
    assert_eq!(answer["limits"], file["limits"], "{answer}");
    assert_eq!(answer["markets"], file["markets"], "{answer}");
}

#[tokio::test]
async fn a_seeded_rails_journal_restarts_with_equal_terms() {
    let k = keys([35, 36]);
    let (_, seeded) = format_2_chain(custody(&k));
    let dir = tempfile::tempdir().expect("a directory");
    let ops = operator_keys(&k).map(|key| key.to_string());
    let reordered = format!(
        "{{ \"rails\" : [ {{ \"token\": null, \"rail\": \"BTC/bitcoin-regtest\", \"minimum\": \"10000\" }} ],\n  \"operators\": [\"{}\", \"{}\"] }}\n",
        ops[0], ops[1]
    );
    let explicit = json!({
        "markets": certification_markets(),
        "operators": ops,
        "limits": certification_limits(),
        "rails": [regtest()],
    })
    .to_string();
    let path = terms_file(dir.path(), "terms.json", &reordered);
    let roles = roles(dir.path());
    let settings = seeded_settings(&roles, &path);
    let (_, _, _, mut x) =
        Box::pin(exchange_on_records(&seeded, false, &overrides(&settings))).await;
    x.serving_after_a_killed_writer().await;
    no_launch_or_upgrade_after(&x.records().await, seeded.len());
    assert_eq!(
        journal_of(&mut x, &roles.custody).await,
        regtest_answer(&seeded[0]),
        "keys reordered, whitespace and defaults omitted: the journal's own terms"
    );
    stopped(&mut x).await;
    terms_file(dir.path(), "terms.json", &explicit);
    x.respawn();
    x.serving().await;
    let records = x.records().await;
    assert!(records.starts_with(&seeded), "the seeded journal is kept");
    no_launch_or_upgrade_after(&records, seeded.len());
    assert_eq!(
        journal_of(&mut x, &roles.custody).await,
        regtest_answer(&seeded[0]),
        "defaults written out: the journal's own terms"
    );
}

#[tokio::test]
async fn a_journal_whose_limits_changed_still_matches_its_launch() {
    let k = keys([37, 38]);
    let (mut chain, mut seeded) = format_2_chain(custody(&k));
    seeded.push(
        chain
            .append(now_micros(), None, limits_changed(&k))
            .expect("a signed limits change"),
    );
    let dir = tempfile::tempdir().expect("a directory");
    let path = terms_file(dir.path(), "terms.json", &regtest_terms(&k).to_string());
    let roles = roles(dir.path());
    let settings = seeded_settings(&roles, &path);
    let (_, _, _, mut x) =
        Box::pin(exchange_on_records(&seeded, false, &overrides(&settings))).await;
    x.serving_after_a_killed_writer().await;
    let records = x.records().await;
    assert!(records.starts_with(&seeded), "the seeded journal is kept");
    no_launch_or_upgrade_after(&records, seeded.len());
    assert_eq!(
        journal_of(&mut x, &roles.custody).await,
        regtest_answer(&seeded[0]),
        "the journal answers the limits it launched with, not the changed ones"
    );
}

#[tokio::test]
async fn a_recovered_generation_still_matches_its_launch() {
    let k = keys([39, 40]);
    let (_, seeded) = format_2_chain(custody(&k));
    let dir = tempfile::tempdir().expect("a directory");
    let path = terms_file(dir.path(), "terms.json", &regtest_terms(&k).to_string());
    let roles = roles(dir.path());
    let settings = seeded_settings(&roles, &path);
    let (_, _, _, mut x) = Box::pin(exchange_on_records(
        &seeded,
        false,
        &overrides(&roles.settings),
    ))
    .await;
    x.serving_after_a_killed_writer().await;
    stopped(&mut x).await;
    let mut db = JournalDb::connect(&x.journal_url, "recovery", fbx_budget::TICK * 20)
        .await
        .expect("the stopped binary released its lease");
    let held = db.records(1).await.expect("the journal");
    let last = held.last().expect("a record");
    let parent = Checkpoint::new(last.position, last.hash().expect("a hash"));
    let generation = Generation::new(rand::rng().random::<u128>() | 1);
    let (_, recovery) = Chain::recover(
        generation,
        parent,
        RecordFormat::Two,
        Vec::new(),
        now_micros(),
        None,
    )
    .expect("a recovery record");
    db.append(std::slice::from_ref(&recovery))
        .await
        .expect("the recovery");
    db.release().await.expect("released");
    for (name, value) in &settings {
        set(&mut x, name, value);
    }
    x.respawn();
    x.serving_after_a_killed_writer().await;
    let records = x.records().await;
    let at = records
        .iter()
        .position(|r| *r == recovery)
        .expect("the recovery is kept");
    no_launch_or_upgrade_after(&records, at);
    assert_eq!(
        journal_of(&mut x, &roles.custody).await,
        regtest_answer(&seeded[0]),
        "the recovered generation answers its launch's terms"
    );
}

#[tokio::test]
async fn other_terms_on_a_launched_journal_are_refused() {
    let k = keys([41, 42]);
    let (_, seeded) = format_2_chain(custody(&k));
    let anvil = json!({"minimum": "0", "rail": "ETH/ethereum-anvil", "token": null});
    let mut lowered = certification_limits();
    lowered["BTC"]["day"] = json!("4000000");
    let others = [
        ("a second rail", terms(&k, &[regtest(), anvil])),
        ("other keys", regtest_terms(&keys([43, 44]))),
        (
            "other limits",
            json!({
                "limits": lowered,
                "markets": certification_markets(),
                "operators": operators_json(&k),
                "rails": [regtest()],
            }),
        ),
    ];
    let dir = tempfile::tempdir().expect("a directory");
    let path = terms_file(dir.path(), "terms.json", &others[0].1.to_string());
    let path = path_text(&path);
    let (_, _, _, mut x) = Box::pin(exchange_on_records(
        &seeded,
        false,
        &[(SETTING, path.as_str())],
    ))
    .await;
    for (i, (what, file)) in others.iter().enumerate() {
        if i > 0 {
            terms_file(dir.path(), "terms.json", &file.to_string());
            x.respawn();
        }
        refused(&mut x, "differs from the journal's launch").await;
        assert_eq!(
            x.records().await,
            seeded,
            "{what}: the journal is unchanged"
        );
    }
}

#[tokio::test]
async fn a_format_1_journal_is_not_upgraded_by_the_setting() {
    let k = keys([45, 46]);
    let seeded = format_1_records();
    let dir = tempfile::tempdir().expect("a directory");
    let path = terms_file(dir.path(), "terms.json", &regtest_terms(&k).to_string());
    let path = path_text(&path);
    let (_, _, _, mut x) = Box::pin(exchange_on_records(
        &seeded,
        false,
        &[(SETTING, path.as_str())],
    ))
    .await;
    refused(&mut x, "needs an empty journal").await;
    assert_eq!(x.records().await, seeded, "no format_upgrade is written");
}

#[tokio::test]
async fn a_missing_or_changed_file_on_restart_is_refused() {
    let k = keys([47, 48]);
    let mut l = launched(&regtest_terms(&k)).await;
    let before = l.x.records().await;
    stopped(&mut l.x).await;
    std::fs::remove_file(&l.path).expect("the file removed");
    l.x.respawn();
    refused(&mut l.x, &path_text(&l.path)).await;
    terms_file(
        l.dir.path(),
        "terms.json",
        &regtest_terms(&keys([49, 50])).to_string(),
    );
    l.x.respawn();
    refused(&mut l.x, "differs from the journal's launch").await;
    let after = l.x.records().await;
    assert!(after.starts_with(&before), "the journal is kept");
    no_launch_or_upgrade_after(&after, before.len());
}

#[tokio::test]
async fn every_mainnet_rail_is_refused() {
    let k = keys([51, 52]);
    for rail in [
        json!({"minimum": "10000", "rail": "BTC/bitcoin", "token": null}),
        json!({"minimum": "0", "rail": "ETH/ethereum", "token": null}),
        json!({"minimum": "1000000", "rail": "USDT/ethereum", "token": fbx_journal::TETHER_CONTRACT}),
    ] {
        refused_before_the_lease(
            &terms(&k, &[rail]).to_string(),
            "launches test journals only",
        )
        .await;
    }
}

#[tokio::test]
async fn a_mixed_mainnet_and_test_file_is_refused() {
    let k = keys([53, 54]);
    for rails in [
        vec![
            json!({"minimum": "10000", "rail": "BTC/bitcoin", "token": null}),
            regtest(),
        ],
        vec![
            regtest(),
            json!({"minimum": "0", "rail": "ETH/ethereum", "token": null}),
        ],
        vec![
            regtest(),
            json!({"minimum": "1000000", "rail": "USDT/ethereum", "token": fbx_journal::TETHER_CONTRACT}),
        ],
    ] {
        refused_before_the_lease(
            &terms(&k, &rails).to_string(),
            "mainnet and test rails cannot be mixed",
        )
        .await;
    }
}

async fn claim(l: &mut Launched, claimant: &Claimant, n: u64) -> (u16, Value) {
    let addr = l.x.addr().await;
    signed(addr, &claimant.key, n, ("POST", "/v1/faucet", "")).await
}

struct Claimant {
    key: MadeKey,
    account: fbx_core::AccountId,
}

async fn new_key(l: &Launched) -> Claimant {
    key_on(l, "new").await
}

async fn key_on(l: &Launched, account: &str) -> Claimant {
    let (key, out) = made_key(&l.x, &["create", "--account", account, "--scope", "trade"]).await;
    let line: Value = serde_json::from_slice(&out.stdout).expect("one JSON line");
    let account = u128::from_str_radix(line["account"].as_str().expect("an account"), 16)
        .expect("a hex account");
    Claimant {
        key,
        account: fbx_core::AccountId::new(account),
    }
}

#[tokio::test]
async fn money_rules_on_a_rails_journal_answer_as_on_main() {
    let k = keys([55, 56]);
    let mut l = launched(&regtest_terms(&k)).await;
    let key = new_key(&l).await;
    let (status, answer) = claim(&mut l, &key, 1).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("faucet_empty")),
        "empty houses: {answer}"
    );
    let usdt = (Asset::Usdt, "USDT");
    let (status, answer) = l
        .adjust(house_adjust(
            &k,
            usdt,
            USDT_FAUCET,
            (AdjustReason::Seed, "seed"),
            1,
        ))
        .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("refused")),
        "{answer}"
    );
    assert!(
        answer["reason"]
            .as_str()
            .is_some_and(|r| r.contains("a seed positive and only without rails")),
        "a seed is refused with main's reason: {answer}"
    );
    let (status, answer) = l
        .adjust(house_adjust(
            &k,
            usdt,
            USDT_FAUCET,
            (AdjustReason::Gain, "gain"),
            2,
        ))
        .await;
    assert_eq!(status, 200, "a signed gain is taken: {answer}");
    let (status, answer) = claim(&mut l, &key, 2).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("faucet_empty")),
        "the BTC house is empty: {answer}"
    );
}

#[tokio::test]
async fn a_terms_file_listing_usdt_pays_usdt_from_its_house_alone() {
    let k = keys([81, 82]);
    let mut file = regtest_terms(&k);
    file["faucet_assets"] = json!(["USDT"]);
    let mut l = launched(&file).await;
    let key = new_key(&l).await;
    let (status, answer) = l
        .adjust(house_adjust(
            &k,
            (Asset::Usdt, "USDT"),
            USDT_FAUCET,
            (AdjustReason::Gain, "gain"),
            1,
        ))
        .await;
    assert_eq!(status, 200, "a signed gain is taken: {answer}");
    let (status, answer) = claim(&mut l, &key, 1).await;
    assert_eq!(
        status, 200,
        "the BTC house is empty and not needed: {answer}"
    );
    let records = l.x.records().await;
    assert_eq!(
        credited(&records, &key),
        vec![(Asset::Usdt, u64::try_from(USDT_FAUCET).expect("fits"))],
        "10,000 USDT alone"
    );
    assert_eq!(house(&records, Asset::Usdt), Some(0));
    assert_eq!(
        house(&records, Asset::Btc),
        None,
        "the BTC house is untouched"
    );
}

#[tokio::test]
async fn a_terms_file_listing_no_faucet_asset_answers_faucet_closed() {
    let k = keys([83, 84]);
    let mut file = regtest_terms(&k);
    file["faucet_assets"] = json!([]);
    let mut l = launched(&file).await;
    let key = new_key(&l).await;
    let before = l.x.records().await.len();
    let (status, answer) = claim(&mut l, &key, 1).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("faucet_closed")),
        "{answer}"
    );
    let records = l.x.records().await;
    assert!(
        records[before..]
            .iter()
            .all(|r| match (&r.body, r.account) {
                (Body::AccountOpened, account) => account == Some(key.account),
                (
                    Body::Seal { .. }
                    | Body::SealSkipped { .. }
                    | Body::Outcome { .. }
                    | Body::ClockSample { .. }
                    | Body::SegmentConfirmed { .. },
                    None,
                ) => true,
                _ => false,
            }),
        "the route opens the account and the refused claim writes no credit or balance; only the scheduled batch's own records may land beside it: {:?}",
        &records[before..]
    );
    assert_eq!(credited(&records, &key), vec![]);
}

fn house(records: &[Record], asset: Asset) -> Option<i128> {
    let account = ledger_id(Ledger::House, asset);
    records.iter().rev().find_map(|r| match &r.body {
        Body::CustodyBalance(b) if r.account == Some(account) && b.asset == asset => {
            Some(b.available)
        }
        _ => None,
    })
}

fn named(records: &[Record]) -> Vec<&Record> {
    records.iter().filter(|r| r.account.is_some()).collect()
}

fn credited(records: &[Record], claimant: &Claimant) -> Vec<(Asset, u64)> {
    let account = claimant.account;
    records
        .iter()
        .filter(|r| r.account == Some(account))
        .find_map(|r| match &r.body {
            Body::FaucetCredit { credits, .. } => {
                Some(credits.iter().map(|c| (c.asset, c.amount)).collect())
            }
            _ => None,
        })
        .unwrap_or_default()
}

async fn balance(l: &mut Launched, claimant: &Claimant, n: u64) -> Value {
    let addr = l.x.addr().await;
    let (status, mut answer) = signed(addr, &claimant.key, n, ("GET", "/v1/balance", "")).await;
    assert_eq!(status, 200, "{answer}");
    answer
        .as_object_mut()
        .expect("a balance object")
        .remove("watermark")
        .expect("the journal head the read saw");
    answer
}

#[tokio::test]
async fn a_funded_claim_on_a_rails_journal_credits_both_assets_as_on_main() {
    let k = keys([57, 58]);
    let mut l = launched(&regtest_terms(&k)).await;
    for (nonce, asset, amount) in [
        (1, (Asset::Btc, "BTC"), 2 * BTC_FAUCET),
        (2, (Asset::Usdt, "USDT"), 2 * USDT_FAUCET),
    ] {
        let (status, answer) = l
            .adjust(house_adjust(
                &k,
                asset,
                amount,
                (AdjustReason::Gain, "gain"),
                nonce,
            ))
            .await;
        assert_eq!(status, 200, "a signed gain is taken: {answer}");
    }
    let first = new_key(&l).await;
    let (status, answer) = claim(&mut l, &first, 1).await;
    assert_eq!(status, 200, "a funded claim is credited: {answer}");
    let records = l.x.records().await;
    let paid = [
        (Asset::Btc, u64::try_from(BTC_FAUCET).expect("fits")),
        (Asset::Usdt, u64::try_from(USDT_FAUCET).expect("fits")),
    ];
    assert_eq!(credited(&records, &first), paid, "0.1 BTC and 10,000 USDT");
    assert_eq!(
        house(&records, Asset::Btc),
        Some(BTC_FAUCET),
        "the BTC house paid"
    );
    assert_eq!(
        house(&records, Asset::Usdt),
        Some(USDT_FAUCET),
        "the USDT house paid"
    );
    let held = balance(&mut l, &first, 2).await;
    stopped(&mut l.x).await;
    l.x.respawn();
    l.x.serving().await;
    let replayed = l.x.records().await;
    assert!(replayed.starts_with(&records), "replay keeps every record");
    assert_eq!(
        balance(&mut l, &first, 3).await,
        held,
        "the same user balance after replay"
    );
    let second = new_key(&l).await;
    let (status, answer) = claim(&mut l, &second, 1).await;
    assert_eq!(
        status, 200,
        "the replayed houses still hold one claim: {answer}"
    );
    let records = l.x.records().await;
    assert_eq!(credited(&records, &second), paid);
    assert_eq!(
        house(&records, Asset::Btc),
        Some(0),
        "the BTC house is drained"
    );
    assert_eq!(
        house(&records, Asset::Usdt),
        Some(0),
        "the USDT house is drained"
    );
    let third = new_key(&l).await;
    let (status, answer) = claim(&mut l, &third, 1).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("faucet_empty")),
        "{answer}"
    );
}

#[tokio::test]
async fn a_claim_on_an_ff_account_is_refused_ledger_id_and_the_houses_pay_nothing() {
    let k = keys([79, 80]);
    let mut l = launched(&regtest_terms(&k)).await;
    for (nonce, asset, amount) in [
        (1, (Asset::Btc, "BTC"), BTC_FAUCET),
        (2, (Asset::Usdt, "USDT"), USDT_FAUCET),
    ] {
        let (status, answer) = l
            .adjust(house_adjust(
                &k,
                asset,
                amount,
                (AdjustReason::Gain, "gain"),
                nonce,
            ))
            .await;
        assert_eq!(status, 200, "a signed gain is taken: {answer}");
    }
    let before = l.x.records().await;
    let ff = key_on(&l, "ff000000000000000000000000000001").await;
    assert!(
        fbx_journal::is_ledger(ff.account),
        "the key's account starts with ff"
    );
    let (status, answer) = claim(&mut l, &ff, 1).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("ledger_id")),
        "{answer}"
    );
    let after = l.x.records().await;
    assert_eq!(
        named(&after),
        named(&before),
        "the refusal writes no record that names an account"
    );
    assert!(
        after.iter().all(|r| r.account != Some(ff.account)),
        "no record names the ff account"
    );
    for asset in [Asset::Btc, Asset::Usdt] {
        assert_eq!(
            house(&after, asset),
            house(&before, asset),
            "the {asset:?} house pays nothing"
        );
    }
    let user = new_key(&l).await;
    assert!(
        !fbx_journal::is_ledger(user.account),
        "a new account is outside ff"
    );
    let (status, answer) = claim(&mut l, &user, 1).await;
    assert_eq!(status, 200, "the houses still hold one claim: {answer}");
}

#[tokio::test]
async fn invalid_rail_ids_are_refused() {
    let k = keys([59, 60]);
    let rail = |id: &str| json!({"minimum": "10000", "rail": id, "token": null});
    let testnet4 = rail("BTC/bitcoin-testnet4");
    let ops = operator_keys(&k).map(|key| key.to_string());
    let cases = [
        terms(&k, &[rail("btc/bitcoin-testnet4")]),
        terms(&k, &[rail("BTC/testnet4")]),
        terms(&k, &[rail("BTC/bitcoin-testnet3")]),
        terms(&k, &[testnet4.clone(), regtest()]),
        json!({"operators": [ops[1], ops[0]], "rails": [testnet4]}),
    ];
    for file in cases {
        refused_before_the_lease(&file.to_string(), "").await;
    }
}

#[tokio::test]
async fn the_file_grammar_is_strict() {
    let k = keys([61, 62]);
    let ops = operator_keys(&k).map(|key| key.to_string());
    let ops = format!("[\"{}\", \"{}\"]", ops[0], ops[1]);
    let rail = r#"{"minimum": "10000", "rail": "BTC/bitcoin-regtest", "token": null}"#;
    let limits = certification_limits().to_string();
    let markets = certification_markets().to_string();
    let btc =
        r#"{"ceiling": "2100000000000000", "day": "5000000", "exchange_day": null, "net": null}"#;
    let cases = [
        format!(r#"{{"operators": {ops}, "rails": [{rail}], "rails": [{rail}]}}"#),
        format!(
            r#"{{"limits": {}, "markets": {markets}, "operators": {ops}, "rails": [{rail}]}}"#,
            limits.replacen('{', &format!("{{\"BTC\": {btc}, "), 1)
        ),
        format!(
            r#"{{"operators": {ops}, "rails": [{{"minimum": "10000", "rail": "BTC/bitcoin-regtest", "rail": "BTC/bitcoin-regtest", "token": null}}]}}"#
        ),
        format!(
            r#"{{"operators": {ops}, "rails": [{{"minimum": "10000", "rail": "BTC/bitcoin-regtest", "token": null, "extra": 1}}]}}"#
        ),
        format!(r#"{{"limits": {limits}, "operators": {ops}, "rails": [{rail}]}}"#),
        format!(
            r#"{{"limits": {}, "markets": {markets}, "operators": {ops}, "rails": [{rail}]}}"#,
            limits.replacen(r#""day":"5000000","#, "", 1)
        ),
        format!(
            r#"{{"operators": {ops}, "rails": [{{"minimum": "010000", "rail": "BTC/bitcoin-regtest", "token": null}}]}}"#
        ),
        format!(r#"{{"operators": {ops}, "rails": [{rail}]}} {{}}"#),
        format!(
            r#"{{"operators": {ops}, "rails": [{{"minimum": "10000", "rail": "BTC/bitcoin-regtest"}}]}}"#
        ),
    ];
    for file in &cases {
        refused_before_the_lease(file, "").await;
    }
}

#[tokio::test]
async fn the_file_is_read_once_owner_only_and_bounded() {
    let k = keys([63, 64]);
    let good = regtest_terms(&k).to_string();
    let dir = tempfile::tempdir().expect("a directory");
    let target = terms_file(dir.path(), "target.json", &good);
    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&target, &link).expect("a symlink");
    let open = dir.path().join("open.json");
    std::fs::write(&open, &good).expect("a file");
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o644)).expect("0644");
    let large = terms_file(
        dir.path(),
        "large.json",
        &format!("{good}{}", " ".repeat(fbx_budget::LAUNCH_TERMS_MAX)),
    );
    for (path, says) in [
        (link, "a symbolic link"),
        (open, "group or other"),
        (large, "larger than"),
    ] {
        let path = path_text(&path);
        let mut x = exchange_with(SYNCED, &[(SETTING, path.as_str())]).await;
        refused(&mut x, says).await;
        assert_eq!(lease_epoch(&x).await, 0, "{says}: no lease is taken");
    }
    let (fifo, pause) = pause_at(dir.path(), "terms_read");
    let shrinking = terms_file(dir.path(), "shrinking.json", &good);
    let shrinking_path = path_text(&shrinking);
    let mut x = exchange_with(
        SYNCED,
        &[
            (SETTING, shrinking_path.as_str()),
            ("FBX_TEST_PAUSE", pause.as_str()),
        ],
    )
    .await;
    let resume = paused(&mut x, &fifo).await;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&shrinking)
        .expect("the file opens")
        .set_len(10)
        .expect("the file shrinks");
    drop(resume);
    refused(&mut x, "changed while it was read").await;
    let replaced = terms_file(dir.path(), "replaced.json", &good);
    let replaced_path = path_text(&replaced);
    let mut x = exchange_with(
        SYNCED,
        &[
            (SETTING, replaced_path.as_str()),
            ("FBX_TEST_PAUSE", pause.as_str()),
        ],
    )
    .await;
    let resume = paused(&mut x, &fifo).await;
    terms_file(
        dir.path(),
        "replaced.json",
        &regtest_terms(&keys([65, 66])).to_string(),
    );
    drop(resume);
    x.serving().await;
    assert_eq!(
        launch_of(&x.records().await),
        Some(custody(&k)),
        "the bytes of the descriptor opened are the ones launched"
    );
}

#[tokio::test]
async fn a_fifo_with_no_writer_is_refused_within_its_bound() {
    let dir = tempfile::tempdir().expect("a directory");
    let fifo = dir.path().join("terms.fifo");
    mkfifo(&fifo);
    let fifo = path_text(&fifo);
    let mut x = exchange_with(SYNCED, &[(SETTING, fifo.as_str())]).await;
    let exit = tokio::time::timeout(fbx_budget::ANSWER_WAIT, x.child.wait())
        .await
        .expect("a FIFO with no writer is refused within the answer wait")
        .expect("an exit status");
    let mut stderr = String::new();
    x.child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr)
        .await
        .expect("stderr reads");
    assert_eq!(exit.code(), Some(REFUSED), "{stderr}");
    assert!(
        stderr.contains(SETTING) && stderr.contains("not a regular file"),
        "{stderr}"
    );
}

#[tokio::test]
async fn a_competing_launch_before_the_lease_is_judged_under_it() {
    let k = keys([67, 68]);
    let dir = tempfile::tempdir().expect("a directory");
    let path = terms_file(dir.path(), "terms.json", &regtest_terms(&k).to_string());
    let path = path_text(&path);
    let (fifo, pause) = pause_at(dir.path(), "pre_lease");
    let mut x = exchange_with(
        SYNCED,
        &[(SETTING, path.as_str()), ("FBX_TEST_PAUSE", pause.as_str())],
    )
    .await;
    let resume = paused(&mut x, &fifo).await;
    let (_, other) = format_2_chain(custody(&keys([69, 70])));
    competitor(&x, &other).await;
    drop(resume);
    refused(&mut x, "differs from the journal's launch").await;
    assert_eq!(x.records().await, other, "the binary writes nothing");
}

#[tokio::test]
async fn a_competing_upgrade_before_the_lease_is_judged_under_it() {
    let k = keys([71, 72]);
    let dir = tempfile::tempdir().expect("a directory");
    let path = terms_file(dir.path(), "terms.json", &regtest_terms(&k).to_string());
    let path = path_text(&path);
    let (fifo, pause) = pause_at(dir.path(), "pre_lease");
    let mut x = exchange_with(
        SYNCED,
        &[(SETTING, path.as_str()), ("FBX_TEST_PAUSE", pause.as_str())],
    )
    .await;
    let resume = paused(&mut x, &fifo).await;
    let now = now_micros();
    let generation = Generation::new(rand::rng().random::<u128>() | 1);
    let (mut chain, launch) = Chain::launch(generation, now, 1).expect("a format-1 launch");
    let listed = chain
        .append(now, None, Body::BookListed)
        .expect("the listing");
    let upgraded = Generation::new(generation.get() ^ 2);
    let (_, upgrade) = chain
        .upgrade(upgraded, now, custody(&k))
        .expect("an upgrade");
    let other = vec![launch, listed, upgrade];
    competitor(&x, &other).await;
    drop(resume);
    refused(&mut x, "needs an empty journal").await;
    assert_eq!(x.records().await, other, "the binary writes nothing");
}

#[tokio::test]
async fn a_read_held_past_its_bound_ends_the_process_with_exit_2() {
    let k = keys([73, 74]);
    let dir = tempfile::tempdir().expect("a directory");
    let path = terms_file(dir.path(), "terms.json", &regtest_terms(&k).to_string());
    let path = path_text(&path);
    let (fifo, pause) = pause_at(dir.path(), "terms_blocked");
    let mut x = exchange_with(
        SYNCED,
        &[(SETTING, path.as_str()), ("FBX_TEST_PAUSE", pause.as_str())],
    )
    .await;
    let held = paused(&mut x, &fifo).await;
    let exit = tokio::time::timeout(
        fbx_budget::LAUNCH_TERMS_READ_BOUND + fbx_budget::ANSWER_WAIT,
        x.child.wait(),
    )
    .await
    .expect("a read held past its bound ends the process, whatever the read still does")
    .expect("an exit status");
    drop(held);
    let mut stderr = String::new();
    x.child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr)
        .await
        .expect("stderr reads");
    assert_eq!(exit.code(), Some(REFUSED), "{stderr}");
    assert!(
        stderr.contains(SETTING) && stderr.contains("was not read within"),
        "{stderr}"
    );
    assert_eq!(lease_epoch(&x).await, 0, "no lease is taken");
}

#[tokio::test]
async fn test_terms_on_a_mainnet_journal_are_refused_before_the_backup_check() {
    let k = keys([75, 76]);
    let dir = tempfile::tempdir().expect("a directory");
    let path = terms_file(dir.path(), "terms.json", &regtest_terms(&k).to_string());
    let path = path_text(&path);
    let (before, journal_admin, keys_url, mut x) = Box::pin(super::exchange_on_fixture(
        (super::MAINNET_LINES, 0, 28),
        true,
        &[(SETTING, path.as_str())],
    ))
    .await;
    assert!(
        x.settings
            .iter()
            .any(|(name, value)| name == "FBX_BACKUP_POSITION" && value == "primary"),
        "no verifier: the backup check alone would refuse this start"
    );
    let stderr = refused(&mut x, "differs from the journal's launch").await;
    assert!(
        !stderr.contains("FBX_BACKUP_POSITION"),
        "the launch terms are judged first: {stderr}"
    );
    super::left_as_it_was(before, &journal_admin, &keys_url).await;
}

#[tokio::test]
async fn an_upgraded_journal_answers_its_upgrade_terms_also_after_a_recovery() {
    let k = keys([77, 78]);
    let lowered = fbx_journal::AssetLimits {
        day: Some(4_000_000),
        ..Limits::certification().get(Asset::Btc)
    };
    let upgrade_terms = custody(&k)
        .with_limits(Limits::certification().with(Asset::Btc, lowered))
        .expect("lowered limits");
    let now = now_micros();
    let generation = Generation::new(rand::rng().random::<u128>() | 1);
    let (mut chain, launch) = Chain::launch(generation, now, 1).expect("a format-1 launch");
    let listed = chain
        .append(now, None, Body::BookListed)
        .expect("the listing");
    let (_, upgrade) = chain
        .upgrade(Generation::new(generation.get() ^ 2), now, upgrade_terms)
        .expect("an upgrade");
    let seeded = vec![launch, listed, upgrade];
    let dir = tempfile::tempdir().expect("a directory");
    let roles = roles(dir.path());
    let (_, _, _, mut x) = Box::pin(exchange_on_records(
        &seeded,
        false,
        &overrides(&roles.settings),
    ))
    .await;
    x.serving_after_a_killed_writer().await;
    let mut limits = certification_limits();
    limits["BTC"]["day"] = json!("4000000");
    let expected = json!({
        "launch": seeded[0].hash().expect("a hash").to_string(),
        "mainnet": false,
        "rails": [regtest()],
        "limits": limits,
        "markets": certification_markets(),
    });
    assert_eq!(
        journal_of(&mut x, &roles.custody).await,
        expected,
        "an upgraded journal answers its upgrade's terms"
    );
    stopped(&mut x).await;
    let mut db = JournalDb::connect(&x.journal_url, "recovery", fbx_budget::TICK * 20)
        .await
        .expect("the stopped binary released its lease");
    let held = db.records(1).await.expect("the journal");
    let last = held.last().expect("a record");
    let parent = Checkpoint::new(last.position, last.hash().expect("a hash"));
    let (_, recovery) = Chain::recover(
        Generation::new(rand::rng().random::<u128>() | 1),
        parent,
        RecordFormat::Two,
        Vec::new(),
        now_micros(),
        None,
    )
    .expect("a recovery record");
    db.append(std::slice::from_ref(&recovery))
        .await
        .expect("the recovery");
    db.release().await.expect("released");
    x.respawn();
    x.serving_after_a_killed_writer().await;
    assert!(
        x.records().await.contains(&recovery),
        "the recovery is kept"
    );
    assert_eq!(
        journal_of(&mut x, &roles.custody).await,
        expected,
        "the recovered generation answers its upgrade's terms"
    );
}

fn money_file(keys: &[SigningKey; 2]) -> Value {
    json!({
        "limits": {
            "BTC": {"ceiling": "2100000000000000", "day": "50000", "deposit_day": "50000", "exchange_day": "50000", "net": "50000"},
            "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
            "TRX": {"ceiling": "1000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
            "USDT": {"ceiling": "1000000000000000000", "day": "20000000", "deposit_day": "20000000", "exchange_day": "20000000", "net": "20000000"},
        },
        "markets": certification_markets(),
        "money_v0": {"accounts": 1, "signer": "manual"},
        "operators": operators_json(keys),
        "rails": [
            {"minimum": "10000", "rail": "BTC/bitcoin", "token": null},
            {"minimum": "0", "rail": "ETH/ethereum", "token": null},
            {"minimum": "1000000", "rail": "USDT/ethereum", "token": fbx_journal::TETHER_CONTRACT},
        ],
    })
}

async fn refused_at_start(x: &mut Exchange) -> String {
    let exit = tokio::time::timeout(Duration::from_secs(10), x.child.wait())
        .await
        .expect("the binary refuses at start rather than serving")
        .expect("an exit status");
    assert!(!exit.success(), "the start is refused");
    let mut stderr = String::new();
    x.child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr)
        .await
        .expect("stderr reads");
    stderr
}

#[tokio::test]
async fn a_money_v0_launch_without_a_data_dir_refuses_before_the_lease() {
    let k = keys([85, 86]);
    let file = money_file(&k).to_string();
    let mut l = launched_with(
        &file,
        &[
            ("FBX_BACKUP_POSITION", "verifier"),
            ("FBX_BACKUP_BUCKET", "backup"),
        ],
    )
    .await;
    assert!(
        !l.x.settings
            .iter()
            .any(|(name, _)| name == "FBX_DATA_DIR"),
        "the start names no data directory"
    );
    let stderr = refused_at_start(&mut l.x).await;
    assert!(
        stderr.contains("FBX_DATA_DIR") && stderr.contains("pilot-rules"),
        "{stderr}"
    );
    assert_eq!(lease_epoch(&l.x).await, 0, "no lease is taken");
    assert!(l.x.records().await.is_empty(), "nothing is written");
}

#[tokio::test]
async fn a_money_v0_launch_with_primary_backup_refuses_before_it_writes() {
    let k = keys([87, 88]);
    let data = tempfile::tempdir().expect("a directory");
    let data_dir = data.path().display().to_string();
    let file = money_file(&k).to_string();
    let mut l = launched_with(
        &file,
        &[
            ("FBX_BACKUP_POSITION", "primary"),
            ("FBX_DATA_DIR", data_dir.as_str()),
        ],
    )
    .await;
    assert!(
        l.x.settings
            .iter()
            .any(|(name, value)| name == "FBX_BACKUP_POSITION" && value == "primary"),
        "the start names the primary backup position"
    );
    let stderr = refused_at_start(&mut l.x).await;
    assert!(
        stderr.contains("FBX_BACKUP_POSITION") && stderr.contains("mainnet"),
        "{stderr}"
    );
    assert_eq!(lease_epoch(&l.x).await, 0, "no lease is taken");
    assert!(l.x.records().await.is_empty(), "no launch is written");
}
