#![doc = "The format-2 step: a record format 1 journal's first format 2 generation, funded in the same start, behind a setting (spec 1zzk section 13)."]

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use ed25519_dalek::{Signer, SigningKey};
use fbx_budget::MAX_LEASE;
use fbx_core::engine::{BTC_FAUCET_SATS, Place, Reject, Reply, TimeInForce, USDT_FAUCET_MICROS};
use fbx_core::{AccountId, Lots, Price, Side};
use fbx_io::{JournalDb, SegmentStore, install};
use fbx_journal::{
    AdjustReason, Asset, Body, Custody, CustodyEvent, Generation, Ledger, Limits, MarketLimits,
    OperatorKey, OperatorSignature, Position, Rail, Record, RecordFormat, RecordedOutcome,
    UtcMicros, ledger_id,
};
use fbx_server::{Format2Step, FormatStep, FormatSwitch, Request, Steps, Writer};
use fbx_test_db::Dropped;
use rand::Rng;
use tokio_postgres::{Client, NoTls};

const BUYER: AccountId = AccountId::new(1);
const SELLER: AccountId = AccountId::new(2);
const SECOND: AccountId = AccountId::new(4);
const NEWCOMER: AccountId = AccountId::new(5);
const LATECOMER: AccountId = AccountId::new(6);
const ACCOUNTS: [AccountId; 3] = [BUYER, SELLER, SECOND];
const START: Generation = Generation::new(1);
const PILOT: Generation = Generation::new(2);
const OLD: Generation = Generation::new(0x0ddc_0ffe_e0dd_f00d_0ddc_0ffe_e0dd_f00d);
const THIRD: Generation = Generation::new(0x7417_d000_0000_0000_0000_0000_0000_0003);
const DAY: u32 = 20825;

fn stamp(time: &str) -> UtcMicros {
    UtcMicros::parse(time).expect("UTC fixture time")
}

const FIRST: &str = "2027-01-07T06:58:00.000000Z";
const LATER: &str = "2027-01-07T06:59:00.000000Z";
const BATCH_ONE: &str = "2027-01-07T06:59:10.000000Z";
const BATCH_TWO: &str = "2027-01-07T06:59:20.000000Z";

async fn connect(url: &str) -> Client {
    let (client, runner) = tokio_postgres::connect(url, NoTls).await.expect("connect");
    tokio::spawn(runner);
    client
}

fn env(key: &str) -> String {
    std::env::var(key).expect(key)
}

struct Fixture {
    db: String,
    admin: Client,
    bucket: SegmentStore,
    _db: Dropped,
}

impl Fixture {
    async fn new() -> Self {
        let tag: u64 = rand::rng().random();
        let db = format!("fbx_test_f2_{tag:016x}");
        let role = format!("fbx_writer_f2_{tag:016x}");
        let password = format!("pw{tag:016x}");
        let root = env("FBX_TEST_DATABASE_URL");
        connect(&root)
            .await
            .batch_execute(&format!("CREATE DATABASE {db}"))
            .await
            .expect("create test database");
        let drop_db = Dropped::new(&root, &db);
        let (server, _) = root.rsplit_once('/').expect("database URL");
        let mut admin = connect(&format!("{server}/{db}")).await;
        install(&mut admin, &role, &password)
            .await
            .expect("install");
        let (scheme, tail) = server.split_once("://").expect("URL scheme");
        let (_, host) = tail.split_once('@').expect("credentials");
        let client = S3::from_conf(
            aws_sdk_s3::Config::builder()
                .behavior_version(BehaviorVersion::latest())
                .region(Region::new("us-east-1"))
                .endpoint_url(env("FBX_TEST_S3_ENDPOINT"))
                .credentials_provider(Credentials::new(
                    env("FBX_TEST_S3_ACCESS_KEY"),
                    env("FBX_TEST_S3_SECRET_KEY"),
                    None,
                    None,
                    "test",
                ))
                .force_path_style(true)
                .build(),
        );
        let bucket = format!("fbx-step-{tag:016x}");
        client
            .create_bucket()
            .bucket(&bucket)
            .object_lock_enabled_for_bucket(true)
            .send()
            .await
            .expect("create test bucket");
        admin
            .batch_execute(&format!(
                "CREATE TABLE public.schema_floor (release integer PRIMARY KEY);
                 INSERT INTO public.schema_floor (release) VALUES (28);
                 GRANT SELECT ON public.schema_floor TO {role};
                 GRANT EXECUTE ON FUNCTION public.fbx_append_format_3_s1(bigint,text[]) TO {role}"
            ))
            .await
            .expect("a simulated floor and grant, only in the disposable database");
        Self {
            db: format!("{scheme}://{role}:{password}@{host}/{db}"),
            admin,
            bucket: SegmentStore::new(client, &bucket),
            _db: drop_db,
        }
    }

    async fn lease(&self) -> JournalDb {
        JournalDb::connect(&self.db, "step", MAX_LEASE)
            .await
            .expect("writer lease")
    }

    async fn start_with(
        &self,
        generation: Generation,
        now: UtcMicros,
        steps: Steps,
    ) -> Result<Writer, fbx_server::WriterError> {
        let db = self.lease().await;
        Writer::start_with_steps_stamped(
            db,
            self.bucket.clone(),
            generation,
            now,
            0,
            || None,
            steps,
        )
        .await
    }

    async fn start(&self, generation: Generation, now: UtcMicros, steps: Steps) -> Writer {
        self.start_with(generation, now, steps)
            .await
            .expect("start")
    }

    async fn start_off(&self, generation: Generation, now: UtcMicros) -> Writer {
        Writer::start_stamped(
            self.lease().await,
            self.bucket.clone(),
            generation,
            now,
            0,
            || None,
        )
        .await
        .expect("start with the setting off")
    }

    async fn records(&self) -> Vec<Record> {
        self.admin
            .query("SELECT line FROM public.journal ORDER BY seq", &[])
            .await
            .expect("journal")
            .into_iter()
            .map(|row| Record::parse_line(row.get::<_, &str>(0)).expect("record"))
            .collect()
    }

    async fn expire_lease(&self) {
        self.admin
            .batch_execute("UPDATE public.lease SET expires_at = now() - interval '1 hour'")
            .await
            .expect("the dead process's lease runs out");
    }
}

const OPERATOR_SECRETS: [&str; 2] = [
    "14fccbaaa7255c078b5b5e2f9a5ec60c07203b626d43ca0f45b981142b9b00d8",
    "490f5dbe7691ae36109623d12506fbbd4582b1603ac948d012cd15dbac16104d",
];

const OTHER_SECRETS: [&str; 2] = [
    "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
    "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
];

fn keys_of(secrets: [&str; 2]) -> [SigningKey; 2] {
    let mut keys = secrets.map(|secret| {
        let bytes: Vec<u8> = (0..secret.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&secret[i..i + 2], 16).expect("hex"))
            .collect();
        SigningKey::from_bytes(&bytes.try_into().expect("32 bytes"))
    });
    keys.sort_by_key(|k| k.verifying_key().to_bytes());
    keys
}

fn operators() -> [SigningKey; 2] {
    keys_of(OPERATOR_SECRETS)
}

fn operator_key(key: &SigningKey) -> OperatorKey {
    OperatorKey::from_bytes(key.verifying_key().to_bytes())
}

fn seed_by(keys: &[SigningKey; 2], asset: Asset, amount: i128, nonce: u128) -> CustodyEvent {
    let evidence = "format-2 step: the faucet's float".to_owned();
    let blank = CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason: AdjustReason::Seed,
        nonce,
        evidence: evidence.clone(),
        operators: [OperatorSignature {
            operator: OperatorKey::from_bytes([0; 32]),
            signature: [0; 64],
        }; 2],
    };
    let message = blank.signed_message().expect("a house_adjusted");
    let mut signatures = keys.each_ref().map(|k| OperatorSignature {
        operator: operator_key(k),
        signature: k.sign(&message).to_bytes(),
    });
    signatures.sort_by_key(|s| s.operator);
    CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason: AdjustReason::Seed,
        nonce,
        evidence,
        operators: signatures,
    }
}

fn seed(asset: Asset, amount: i128, nonce: u128) -> CustodyEvent {
    seed_by(&operators(), asset, amount, nonce)
}

fn btc_claims(n: i128) -> i128 {
    n * i128::from(BTC_FAUCET_SATS)
}

fn usdt_claims(n: i128) -> i128 {
    n * i128::try_from(USDT_FAUCET_MICROS).expect("in range")
}

const PILOT_MARKETS: MarketLimits = MarketLimits {
    max_lots: 10_000_000,
    max_open: 200,
    max_price: 10_000_000_000,
    max_value: 100_000_000_000_000,
    min_price: 1,
};

fn terms_by(keys: &[SigningKey; 2], rails: Vec<Rail>, faucet: Option<Vec<Asset>>) -> Custody {
    let terms = Custody::new(rails, keys.each_ref().map(operator_key))
        .expect("terms")
        .with_limits(Limits::certification().with_markets(PILOT_MARKETS))
        .expect("limits");
    match faucet {
        Some(assets) => terms.with_faucet_assets(assets).expect("faucet"),
        None => terms,
    }
}

fn pilot_terms() -> Custody {
    terms_by(
        &operators(),
        Vec::new(),
        Some(vec![Asset::Btc, Asset::Usdt]),
    )
}

fn funding(claims: i128) -> Vec<CustodyEvent> {
    vec![
        seed(Asset::Btc, btc_claims(claims), 1),
        seed(Asset::Usdt, usdt_claims(claims), 2),
    ]
}

fn step_with(terms: Custody, funding: Vec<CustodyEvent>) -> Steps {
    Steps {
        format2: Some(Ok(Format2Step::new(terms, funding))),
        format3: false,
    }
}

fn step() -> Steps {
    step_with(pilot_terms(), funding(30))
}

fn refused_before(check: &'static str, reason: &str) -> Steps {
    Steps {
        format2: Some(Err((check, reason.to_owned()))),
        format3: false,
    }
}

const fn off() -> Steps {
    Steps {
        format2: None,
        format3: false,
    }
}

fn order(account: AccountId, client_id: u64, side: Side, price: u64, lots: u64) -> Request {
    Request::Place(Place {
        account,
        client_id,
        side,
        price: Price::new(price),
        lots: Lots::new(lots),
        tif: TimeInForce::GoodTillCancelled,
    })
}

const REFERENCE: Option<Price> = Some(Price::new(10_000_000));

async fn accepted(writer: &mut Writer, request: Request, now: UtcMicros) {
    let reply = writer
        .handle(request, now, REFERENCE)
        .await
        .expect("an order")
        .answer
        .reply;
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
}

async fn done(writer: &mut Writer, request: Request, now: UtcMicros) {
    assert_eq!(
        writer
            .handle(request, now, None)
            .await
            .expect("a request")
            .answer
            .reply,
        Reply::Done
    );
}

/// A record format 1 journal as the pilot's: three accounts funded by the format-1 faucet, a
/// resting offer, one batch sealed and, unless left pending, cleared and snapshotted.
async fn format_one(fixture: &Fixture, seal_left_pending: bool) {
    let start = stamp(FIRST);
    let mut writer = Writer::start(
        fixture.lease().await,
        fixture.bucket.clone(),
        START,
        start,
        0,
    )
    .await
    .expect("format one");
    for account in ACCOUNTS {
        done(&mut writer, Request::OpenAccount(account), start).await;
        done(&mut writer, Request::Faucet(account, DAY), start).await;
    }
    accepted(
        &mut writer,
        order(SELLER, 1, Side::Sell, 10_000_000, 1),
        start,
    )
    .await;
    writer.seal(start, start, REFERENCE).await.expect("seal");
    if !seal_left_pending {
        writer.outcome(start, 0).await.expect("it rests");
        writer.snapshot(start).await.expect("format-1 snapshot");
    }
    writer.release().await.expect("release the format 1 writer");
}

async fn stop(writer: Writer) {
    writer.release().await.expect("release");
}

fn upgrades(records: &[Record]) -> Vec<&Record> {
    records
        .iter()
        .filter(|r| matches!(r.body, Body::FormatUpgrade { .. }))
        .collect()
}

fn refusal(writer: &Writer) -> (&'static str, String, u8) {
    match writer.format_step() {
        FormatStep::Refused { check, reason, on } => (check, reason.clone(), *on),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

async fn refused_leaves_format_one(steps: Steps, check: &str, said: &str) {
    let fixture = Fixture::new().await;
    format_one(&fixture, false).await;
    let before = fixture.records().await;
    let writer = fixture.start(PILOT, stamp(LATER), steps).await;
    let (named, reason, on) = refusal(&writer);
    assert_eq!(named, check, "{reason}");
    assert!(reason.contains(said), "{reason}");
    assert_eq!(on, 1);
    assert_eq!(
        writer.format_step().line().expect("a line"),
        format!("format-2 step refused: {check}: {reason}; starting on record format 1")
    );
    stop(writer).await;
    assert_eq!(
        fixture.records().await,
        before,
        "a refusal writes nothing, not even a snapshot"
    );
    assert_eq!(
        fixture.records().await.pop().expect("a head").format,
        RecordFormat::One
    );
}

#[tokio::test]
async fn a_start_with_the_setting_off_is_todays_format_1_start_and_writes_nothing() {
    let fixture = Fixture::new().await;
    format_one(&fixture, false).await;
    let before = fixture.records().await;
    let writer = fixture.start_off(PILOT, stamp(LATER)).await;
    assert_eq!(writer.format_step(), &FormatStep::Off);
    assert_eq!(writer.format_step().line(), None);
    stop(writer).await;
    assert_eq!(fixture.records().await, before);
    let writer = fixture.start(PILOT, stamp(LATER), off()).await;
    assert_eq!(writer.format_step(), &FormatStep::Off);
    assert_eq!(writer.format_switch(), &FormatSwitch::Off);
    stop(writer).await;
    assert_eq!(fixture.records().await, before);
}

#[tokio::test]
async fn a_step_refused_for_terms_with_a_rail_names_the_check_and_keeps_format_1() {
    let terms = terms_by(
        &operators(),
        vec![Rail {
            id: "BTC/bitcoin-regtest".to_owned(),
            minimum: 10_000,
            token: None,
        }],
        Some(vec![Asset::Btc, Asset::Usdt]),
    );
    refused_leaves_format_one(step_with(terms, funding(1)), "terms", "rail").await;
}

#[tokio::test]
async fn a_step_refused_for_terms_whose_faucet_is_not_btc_and_usdt_names_the_check() {
    for faucet in [None, Some(vec![Asset::Usdt]), Some(Vec::new())] {
        let terms = terms_by(&operators(), Vec::new(), faucet);
        refused_leaves_format_one(step_with(terms, funding(1)), "terms", "BTC and USDT").await;
    }
}

#[tokio::test]
async fn a_step_refused_before_the_writer_for_the_mode_or_the_file_names_that_check() {
    refused_leaves_format_one(
        refused_before("step-file", "no file at /var/lib/fbx/format2-step.json"),
        "step-file",
        "no file at",
    )
    .await;
    refused_leaves_format_one(
        refused_before("mode", "the exchange runs in production"),
        "mode",
        "production",
    )
    .await;
}

#[tokio::test]
async fn a_step_refused_for_funding_signed_by_other_keys_names_the_funding_check() {
    let other = keys_of(OTHER_SECRETS);
    let records = vec![
        seed_by(&other, Asset::Btc, btc_claims(1), 1),
        seed_by(&other, Asset::Usdt, usdt_claims(1), 2),
    ];
    refused_leaves_format_one(
        step_with(pilot_terms(), records),
        "funding",
        "funding record",
    )
    .await;
}

#[tokio::test]
async fn a_step_refused_for_a_repeated_nonce_names_the_funding_check() {
    let records = vec![
        seed(Asset::Btc, btc_claims(1), 7),
        seed(Asset::Usdt, usdt_claims(1), 7),
    ];
    refused_leaves_format_one(
        step_with(pilot_terms(), records),
        "funding",
        "funding record",
    )
    .await;
}

#[tokio::test]
async fn a_step_refused_when_the_funding_cannot_cover_one_claim_names_the_funding_check() {
    let records = vec![seed(Asset::Btc, btc_claims(5), 1)];
    refused_leaves_format_one(step_with(pilot_terms(), records), "funding", "cannot cover").await;
}

#[tokio::test]
async fn the_step_appends_the_upgrade_alone_then_the_funding_then_a_snapshot() {
    let fixture = Fixture::new().await;
    format_one(&fixture, false).await;
    let before = fixture.records().await;
    let old = before.last().expect("head").position.generation();
    let held: Vec<_> = {
        let w = fixture.start_off(PILOT, stamp(LATER)).await;
        let held = ACCOUNTS.map(|a| (w.engine().funds(a), w.engine().open_orders(a)));
        stop(w).await;
        held.into_iter().collect()
    };
    let stepped = fixture.start(OLD, stamp(LATER), step()).await;
    assert_eq!(stepped.format_step(), &FormatStep::Stepped { funded: 2 });
    assert_eq!(
        stepped.format_step().line().as_deref(),
        Some(
            "format-2 step: record format 2 started, 2 house funding records applied, snapshot written"
        )
    );
    let after: Vec<_> = ACCOUNTS
        .map(|a| (stepped.engine().funds(a), stepped.engine().open_orders(a)))
        .into_iter()
        .collect();
    assert_eq!(
        after, held,
        "balances and open orders, with priority, carry over"
    );
    assert_eq!(stepped.head().generation(), OLD);
    assert_ne!(
        stepped.head().generation(),
        old,
        "the generation id changed"
    );
    stop(stepped).await;
    let records = fixture.records().await;
    assert_eq!(records[..before.len()], before[..]);
    let new = &records[before.len()..];
    let Body::FormatUpgrade {
        from_format,
        rule_version,
        custody,
        ..
    } = &new[0].body
    else {
        panic!("the first new record is the upgrade: {:?}", new[0].body)
    };
    assert_eq!((*from_format, *rule_version), (1, 2));
    assert_eq!(custody, &pilot_terms());
    assert_eq!(new[0].format, RecordFormat::Two);
    assert_eq!(new[0].position.generation(), OLD);
    assert_eq!(upgrades(&records).len(), 1);
    for (at, asset, amount) in [
        (1, Asset::Btc, btc_claims(30)),
        (3, Asset::Usdt, usdt_claims(30)),
    ] {
        let house = Some(ledger_id(Ledger::House, asset));
        assert!(
            matches!(&new[at].body, Body::Custody(CustodyEvent::HouseAdjusted { amount: a, reason: AdjustReason::Seed, .. }) if *a == amount),
            "{:?}",
            new[at].body
        );
        assert_eq!(new[at].account, house);
        assert!(
            matches!(&new[at + 1].body, Body::CustodyBalance(b) if b.asset == asset && b.available == amount),
            "{:?}",
            new[at + 1].body
        );
    }
    let Body::Snapshot { covers, .. } = new[5].body else {
        panic!("the sixth new record is the snapshot: {:?}", new[5].body)
    };
    assert_eq!(covers, new[4].position);
    assert_eq!(new.len(), 6, "nothing else");
    fbx_verifier::replay_options(&records).expect("the verifier accepts the format 1 to 2 chain");
}

async fn two_batches(writer: &mut Writer) {
    let one = stamp(BATCH_ONE);
    accepted(writer, order(BUYER, 2, Side::Buy, 10_500_000, 1), one).await;
    accepted(writer, order(SELLER, 3, Side::Sell, 10_100_000, 1), one).await;
    writer.seal(one, one, REFERENCE).await.expect("seal one");
    writer.outcome(one, 0).await.expect("outcome one");
    let two = stamp(BATCH_TWO);
    accepted(writer, order(SECOND, 4, Side::Buy, 10_300_000, 1), two).await;
    writer.seal(two, two, REFERENCE).await.expect("seal two");
    writer.outcome(two, 0).await.expect("outcome two");
}

fn versions_and_prices(records: &[Record], from: usize) -> (Vec<u32>, Vec<u64>) {
    let versions = records[from..]
        .iter()
        .filter_map(|r| match r.body {
            Body::Seal { rule_version, .. } => Some(rule_version),
            _ => None,
        })
        .collect();
    let prices = records[from..]
        .iter()
        .filter_map(|r| match r.body {
            Body::Outcome {
                outcome: RecordedOutcome::Clear { price, .. },
                ..
            } => Some(price.ticks()),
            _ => None,
        })
        .collect();
    (versions, prices)
}

#[tokio::test]
async fn after_the_step_a_restart_uses_the_snapshot_and_rule_version_2_prices_as_version_1() {
    let control = Fixture::new().await;
    format_one(&control, false).await;
    let from = control.records().await.len();
    let mut writer = control.start_off(PILOT, stamp(LATER)).await;
    two_batches(&mut writer).await;
    stop(writer).await;
    let (control_versions, control_prices) = versions_and_prices(&control.records().await, from);
    assert_eq!(control_versions, vec![1, 1]);
    assert_eq!(control_prices.len(), 2, "both batches clear");

    let fixture = Fixture::new().await;
    format_one(&fixture, false).await;
    stop(fixture.start(OLD, stamp(LATER), step()).await).await;
    let records = fixture.records().await;
    let Body::Snapshot { covers, .. } = records.last().expect("head").body else {
        panic!("the step ends on its snapshot")
    };
    let from = records.len();
    let mut writer = fixture.start_off(PILOT, stamp(LATER)).await;
    assert_eq!(
        writer.restored_from(),
        Some(covers),
        "a restart restores the step's snapshot"
    );
    assert_eq!(writer.head().generation(), OLD);
    two_batches(&mut writer).await;
    stop(writer).await;
    let records = fixture.records().await;
    let (versions, prices) = versions_and_prices(&records, from);
    assert_eq!(
        versions,
        vec![1, 2],
        "the batch open at the upgrade seals at version 1, the next at version 2"
    );
    assert_eq!(
        prices, control_prices,
        "version 2 prices each batch as version 1 did"
    );
    fbx_verifier::replay_options(&records).expect("the verifier accepts the chain");
}

#[tokio::test]
async fn a_pending_seal_is_settled_by_the_start_before_the_step_and_keeps_rule_version_1() {
    let fixture = Fixture::new().await;
    format_one(&fixture, true).await;
    let writer = fixture.start(OLD, stamp(LATER), step()).await;
    assert_eq!(writer.format_step(), &FormatStep::Stepped { funded: 2 });
    stop(writer).await;
    let records = fixture.records().await;
    let seal = records
        .iter()
        .position(|r| matches!(r.body, Body::Seal { .. }))
        .expect("the pending seal");
    let outcome = records
        .iter()
        .position(|r| matches!(r.body, Body::Outcome { .. }))
        .expect("the start's outcome");
    let upgrade = records
        .iter()
        .position(|r| matches!(r.body, Body::FormatUpgrade { .. }))
        .expect("the upgrade");
    assert!(seal < outcome && outcome < upgrade, "drained first");
    assert!(matches!(
        records[seal].body,
        Body::Seal {
            rule_version: 1,
            ..
        }
    ));
}

#[tokio::test]
async fn a_process_that_dies_between_the_append_and_the_snapshot_restarts_on_format_2_by_replay() {
    let fixture = Fixture::new().await;
    format_one(&fixture, false).await;
    let before = fixture.records().await;
    let last = before.last().expect("head").position;
    let planted = Position::new(OLD, last.seq() + 5);
    fixture
        .bucket
        .put_snapshot(planted, b"another snapshot", stamp(LATER))
        .await
        .expect("plant bytes where the step's snapshot goes");
    let died = fixture.start_with(OLD, stamp(LATER), step()).await;
    assert!(
        died.is_err(),
        "the snapshot put breaches and the start ends"
    );
    drop(died);
    fixture.expire_lease().await;
    let records = fixture.records().await;
    assert_eq!(upgrades(&records).len(), 1, "the upgrade was appended");
    let head = records.last().expect("head");
    assert_eq!(head.format, RecordFormat::Two);
    assert!(
        matches!(head.body, Body::CustodyBalance(_)),
        "the funding landed and no snapshot record followed: {:?}",
        head.body
    );
    let writer = fixture.start(PILOT, stamp(LATER), step()).await;
    assert_eq!(writer.head().generation(), OLD, "format 2 by replay");
    assert_eq!(
        writer.format_step(),
        &FormatStep::AlreadyFormat2 { funded: 0 },
        "every funding nonce is used, so nothing is written twice"
    );
    assert_eq!(
        writer.format_step().line().as_deref(),
        Some(
            "format-2 step: the head generation is already record format 2, 0 new house funding records applied"
        )
    );
    assert!(
        writer
            .restored_from()
            .is_some_and(|at| at.seq() <= last.seq()),
        "from the format 1 snapshot, through the upgrade"
    );
    stop(writer).await;
    assert_eq!(fixture.records().await, records);
    let off = fixture.start_off(PILOT, stamp(LATER)).await;
    assert_eq!(off.head().generation(), OLD);
    stop(off).await;
    assert_eq!(fixture.records().await, records);
}

async fn claim(writer: &mut Writer, account: AccountId) -> Reply {
    writer
        .handle(Request::Faucet(account, DAY), stamp(LATER), None)
        .await
        .expect("a claim")
        .answer
        .reply
}

#[tokio::test]
async fn the_faucet_answers_faucet_empty_once_the_houses_run_out_and_pays_again_after_a_top_up() {
    let fixture = Fixture::new().await;
    format_one(&fixture, false).await;
    let mut writer = fixture
        .start(OLD, stamp(LATER), step_with(pilot_terms(), funding(1)))
        .await;
    assert_eq!(writer.format_step(), &FormatStep::Stepped { funded: 2 });
    for account in [NEWCOMER, LATECOMER] {
        done(&mut writer, Request::OpenAccount(account), stamp(LATER)).await;
    }
    assert_eq!(
        claim(&mut writer, NEWCOMER).await,
        Reply::Done,
        "funded from the first request"
    );
    let before = fixture.records().await;
    assert_eq!(
        claim(&mut writer, LATECOMER).await,
        Reply::Rejected(Reject::FaucetEmpty),
        "the houses held one claim"
    );
    assert!(!writer.faucet_payable());
    assert_eq!(
        fixture.records().await,
        before,
        "an empty faucet writes nothing"
    );
    stop(writer).await;
    let mut topped = funding(1);
    topped.extend([
        seed(Asset::Btc, btc_claims(1), 3),
        seed(Asset::Usdt, usdt_claims(1), 4),
    ]);
    let mut writer = fixture
        .start(PILOT, stamp(LATER), step_with(pilot_terms(), topped))
        .await;
    assert_eq!(
        writer.format_step(),
        &FormatStep::AlreadyFormat2 { funded: 2 },
        "only the two new nonces are applied"
    );
    let records = fixture.records().await;
    let new = &records[before.len()..];
    assert_eq!(
        new.len(),
        4,
        "two adjustments and their house balances, no snapshot"
    );
    assert!(writer.faucet_payable());
    assert_eq!(claim(&mut writer, LATECOMER).await, Reply::Done);
    stop(writer).await;
}

#[tokio::test]
async fn a_file_with_other_terms_on_a_format_2_head_is_refused_and_starts_on_format_2() {
    let fixture = Fixture::new().await;
    format_one(&fixture, false).await;
    stop(fixture.start(OLD, stamp(LATER), step()).await).await;
    let before = fixture.records().await;
    let other = keys_of(OTHER_SECRETS);
    let terms = terms_by(&other, Vec::new(), Some(vec![Asset::Btc, Asset::Usdt]));
    let records = vec![
        seed_by(&other, Asset::Btc, btc_claims(1), 11),
        seed_by(&other, Asset::Usdt, usdt_claims(1), 12),
    ];
    let writer = fixture
        .start(PILOT, stamp(LATER), step_with(terms, records))
        .await;
    let (check, reason, on) = refusal(&writer);
    assert_eq!((check, on), ("terms", 2), "{reason}");
    assert!(reason.contains("not the journal's"), "{reason}");
    assert_eq!(writer.head().generation(), OLD);
    stop(writer).await;
    assert_eq!(fixture.records().await, before);
}

#[tokio::test]
async fn the_step_file_parses_into_the_terms_and_the_signed_funding() {
    let records = funding(30);
    let bodies: Vec<serde_json::Value> = records
        .iter()
        .map(|r| r.body_value().expect("a body"))
        .collect();
    let mut operators: Vec<String> = operators()
        .iter()
        .map(|k| operator_key(k).to_string())
        .collect();
    operators.sort();
    let file = serde_json::json!({
        "funding": bodies,
        "terms": {
            "faucet_assets": ["BTC", "USDT"],
            "limits": {
                "BTC": {"ceiling": "2100000000000000", "day": "5000000", "exchange_day": null, "net": null},
                "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "exchange_day": null, "net": null},
                "TRX": {"ceiling": "1000000000000000000", "day": null, "exchange_day": null, "net": null},
                "USDT": {"ceiling": "1000000000000000000", "day": "5000000000", "exchange_day": null, "net": null}
            },
            "markets": {"BTC-USDT": {"max_lots": 10_000_000, "max_open": 200, "max_price": 10_000_000_000_u64, "max_value": "100000000000000", "min_price": 1}},
            "operators": operators,
            "rails": []
        }
    });
    let parsed = Format2Step::parse(file.to_string().as_bytes()).expect("the file parses");
    assert_eq!(parsed, Format2Step::new(pilot_terms(), records));
    let mut extra = file.clone();
    extra["more"] = serde_json::json!(1);
    assert!(
        Format2Step::parse(extra.to_string().as_bytes()).is_err(),
        "an unknown key is refused"
    );
    let mut unsigned = file.clone();
    unsigned["funding"][0]
        .as_object_mut()
        .expect("a body")
        .remove("operators");
    assert!(
        Format2Step::parse(unsigned.to_string().as_bytes()).is_err(),
        "an unsigned body is refused"
    );
    assert!(Format2Step::parse(b"{}").is_err(), "both keys are needed");
    Format2Step::parse(b"not json").expect_err("bytes that are not JSON are refused");
}

#[tokio::test]
async fn the_full_path_format_1_to_2_to_3_ends_with_a_seal_at_rule_version_3() {
    let fixture = Fixture::new().await;
    format_one(&fixture, false).await;
    let stepped = fixture.start(OLD, stamp(LATER), step()).await;
    assert_eq!(stepped.format_step(), &FormatStep::Stepped { funded: 2 });
    stop(stepped).await;
    fbx_verifier::replay_options(&fixture.records().await).expect("the format 1 to 2 chain");
    let switched = fixture
        .start(
            THIRD,
            stamp(LATER),
            Steps {
                format2: None,
                format3: true,
            },
        )
        .await;
    assert_eq!(switched.format_switch(), &FormatSwitch::Switched);
    assert_eq!(switched.head().generation(), THIRD);
    stop(switched).await;
    let again = fixture.start(PILOT, stamp(LATER), step()).await;
    assert_eq!(
        again.format_step(),
        &FormatStep::AlreadyFormat3,
        "a format 3 head is left alone"
    );
    stop(again).await;
    let from = fixture.records().await.len();
    let mut writer = fixture.start_off(PILOT, stamp(LATER)).await;
    let one = stamp(BATCH_ONE);
    accepted(&mut writer, order(BUYER, 2, Side::Buy, 10_500_000, 1), one).await;
    writer.seal(one, one, REFERENCE).await.expect("seal");
    writer.outcome(one, 0).await.expect("outcome");
    stop(writer).await;
    let records = fixture.records().await;
    let (versions, prices) = versions_and_prices(&records, from);
    assert_eq!(versions, vec![3]);
    assert_eq!(prices.len(), 1, "the resting offer fills");
    let formats: Vec<u64> = records
        .iter()
        .filter(|r| {
            matches!(
                r.body,
                Body::Launch { .. } | Body::FormatUpgrade { .. } | Body::OptionsUpgrade { .. }
            )
        })
        .map(|r| r.format.number())
        .collect();
    assert_eq!(formats, vec![1, 2, 3]);
    fbx_verifier::replay_options(&records)
        .expect("the verifier accepts the format 1 to 2 to 3 chain");
}
