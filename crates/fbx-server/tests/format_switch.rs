#![doc = "The format switch: the first record format 3 generation of a format 2 journal, behind a setting (spec 1zzk section 12)."]

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use ed25519_dalek::{Signer, SigningKey};
use fbx_budget::MAX_LEASE;
use fbx_core::engine::{BTC_FAUCET_SATS, Place, Reply, TimeInForce, USDT_FAUCET_MICROS};
use fbx_core::{AccountId, Lots, Price, Side};
use fbx_io::{JournalDb, SegmentStore, install};
use fbx_journal::{
    AdjustReason, Asset, Body, Custody, CustodyEvent, Generation, OperatorKey, OperatorSignature,
    Position, Rail, Record, RecordFormat, RecordedOutcome, UtcMicros,
};
use fbx_server::{FormatSwitch, Request, SETTLEMENT_HOUSE, Writer};
use fbx_test_db::Dropped;
use rand::Rng;
use tokio_postgres::{Client, NoTls};

const BUYER: AccountId = AccountId::new(1);
const SELLER: AccountId = AccountId::new(2);
const SECOND: AccountId = AccountId::new(4);
const START: Generation = Generation::new(1);
const PILOT: Generation = Generation::new(2);
const OLD: Generation = Generation::new(0x0ddc_0ffe_e0dd_f00d_0ddc_0ffe_e0dd_f00d);

#[derive(Clone, Copy)]
struct Database {
    floor: Option<i32>,
    floor_readable: bool,
    grant: bool,
}

const READY: Database = Database {
    floor: Some(28),
    floor_readable: true,
    grant: true,
};

fn stamp(time: &str) -> UtcMicros {
    UtcMicros::parse(time).expect("UTC fixture time")
}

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
    async fn new(database: Database) -> Self {
        let tag: u64 = rand::rng().random();
        let db = format!("fbx_test_sw_{tag:016x}");
        let role = format!("fbx_writer_sw_{tag:016x}");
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
        let bucket = format!("fbx-switch-{tag:016x}");
        client
            .create_bucket()
            .bucket(&bucket)
            .object_lock_enabled_for_bucket(true)
            .send()
            .await
            .expect("create test bucket");
        if let Some(floor) = database.floor {
            admin
                .batch_execute(&format!(
                    "CREATE TABLE public.schema_floor (release integer PRIMARY KEY);
                     INSERT INTO public.schema_floor (release) VALUES ({floor})"
                ))
                .await
                .expect("a floor only in the disposable database");
            if database.floor_readable {
                admin
                    .batch_execute(&format!("GRANT SELECT ON public.schema_floor TO {role}"))
                    .await
                    .expect("floor read");
            }
        }
        if database.grant {
            admin
                .batch_execute(&format!(
                    "GRANT EXECUTE ON FUNCTION public.fbx_append_format_3_s1(bigint,text[]) TO {role}"
                ))
                .await
                .expect("append grant only in the disposable database");
        }
        Self {
            db: format!("{scheme}://{role}:{password}@{host}/{db}"),
            admin,
            bucket: SegmentStore::new(client, &bucket),
            _db: drop_db,
        }
    }

    async fn lease(&self) -> JournalDb {
        JournalDb::connect(&self.db, "switch", MAX_LEASE)
            .await
            .expect("writer lease")
    }

    async fn start(&self, generation: Generation, now: UtcMicros, switching: bool) -> Writer {
        let db = self.lease().await;
        let bucket = self.bucket.clone();
        if switching {
            Writer::start_switching_stamped(db, bucket, generation, now, 0, || None).await
        } else {
            Writer::start_stamped(db, bucket, generation, now, 0, || None).await
        }
        .expect("start")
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
}

const OPERATOR_SECRETS: [&str; 2] = [
    "14fccbaaa7255c078b5b5e2f9a5ec60c07203b626d43ca0f45b981142b9b00d8",
    "490f5dbe7691ae36109623d12506fbbd4582b1603ac948d012cd15dbac16104d",
];

fn operators() -> [SigningKey; 2] {
    let mut keys = OPERATOR_SECRETS.map(|secret| {
        let bytes: Vec<u8> = (0..secret.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&secret[i..i + 2], 16).expect("hex"))
            .collect();
        SigningKey::from_bytes(&bytes.try_into().expect("32 bytes"))
    });
    keys.sort_by_key(|k| k.verifying_key().to_bytes());
    keys
}

fn operator_key(key: &SigningKey) -> OperatorKey {
    OperatorKey::from_bytes(key.verifying_key().to_bytes())
}

fn seed(asset: Asset, amount: i128, nonce: u128) -> CustodyEvent {
    let blank = CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason: AdjustReason::Seed,
        nonce,
        evidence: "the house's test funds".to_owned(),
        operators: [OperatorSignature {
            operator: OperatorKey::from_bytes([0; 32]),
            signature: [0; 64],
        }; 2],
    };
    let message = blank.signed_message().expect("a house_adjusted");
    let mut signatures = operators().each_ref().map(|k| OperatorSignature {
        operator: operator_key(k),
        signature: k.sign(&message).to_bytes(),
    });
    signatures.sort_by_key(|s| s.operator);
    CustodyEvent::HouseAdjusted {
        asset,
        amount,
        reason: AdjustReason::Seed,
        nonce,
        evidence: "the house's test funds".to_owned(),
        operators: signatures,
    }
}

fn terms() -> Custody {
    Custody::new(Vec::new(), operators().each_ref().map(operator_key))
        .expect("rail-free terms")
        .with_faucet_assets(vec![Asset::Btc, Asset::Usdt])
        .expect("faucet")
}

fn terms_with_a_rail() -> Custody {
    Custody::new(
        vec![Rail {
            id: "BTC/bitcoin-regtest".to_owned(),
            minimum: 10_000,
            token: None,
        }],
        operators().each_ref().map(operator_key),
    )
    .expect("a regtest rail")
    .with_faucet_assets(vec![Asset::Btc, Asset::Usdt])
    .expect("faucet")
}

fn terms_without_a_faucet() -> Custody {
    Custody::new(Vec::new(), operators().each_ref().map(operator_key)).expect("rail-free terms")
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

const FIRST: &str = "2027-01-07T06:58:00.000000Z";
const LATER: &str = "2027-01-07T06:59:00.000000Z";

async fn format_two(fixture: &Fixture, terms: &Custody, seal_left_pending: bool) {
    let start = stamp(FIRST);
    let mut writer = Writer::start_format_2(
        fixture.lease().await,
        fixture.bucket.clone(),
        START,
        start,
        0,
        terms.clone(),
    )
    .await
    .expect("format two");
    let accounts = [BUYER, SELLER, SECOND];
    for account in accounts {
        assert_eq!(
            writer
                .handle(Request::OpenAccount(account), start, None)
                .await
                .expect("open")
                .answer
                .reply,
            Reply::Done
        );
    }
    if terms.faucet_assets().is_some() && terms.rails().is_empty() {
        let claims = i128::try_from(accounts.len()).expect("a few accounts");
        writer
            .adjust_house(
                seed(Asset::Btc, claims * i128::from(BTC_FAUCET_SATS), 1),
                start,
            )
            .await
            .expect("seed the BTC house");
        writer
            .adjust_house(
                seed(
                    Asset::Usdt,
                    claims * i128::try_from(USDT_FAUCET_MICROS).expect("in range"),
                    2,
                ),
                start,
            )
            .await
            .expect("seed the USDT house");
        for account in accounts {
            assert_eq!(
                writer
                    .handle(Request::Faucet(account, 20825), start, None)
                    .await
                    .expect("claim")
                    .answer
                    .reply,
                Reply::Done
            );
        }
        let reference = Some(Price::new(10_000_000));
        assert!(matches!(
            writer
                .handle(
                    order(SELLER, 1, Side::Sell, 10_000_000, 1),
                    start,
                    reference
                )
                .await
                .expect("a resting offer")
                .answer
                .reply,
            Reply::Accepted { .. }
        ));
        writer.seal(start, start, reference).await.expect("seal");
        if !seal_left_pending {
            writer.outcome(start, 0).await.expect("it rests");
        }
    }
    if !seal_left_pending {
        writer.snapshot(start).await.expect("format-2 snapshot");
    }
    writer.release().await.expect("release the format 2 writer");
}

async fn stop(writer: Writer) {
    writer.release().await.expect("release");
}

fn upgrades(records: &[Record]) -> Vec<&Record> {
    records
        .iter()
        .filter(|r| matches!(r.body, Body::OptionsUpgrade { .. }))
        .collect()
}

fn refusal(writer: &Writer) -> (&'static str, String) {
    match writer.format_switch() {
        FormatSwitch::Refused { check, reason } => (check, reason.clone()),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

async fn refused_leaves_format_two(database: Database, terms: &Custody, check: &str, said: &str) {
    let fixture = Fixture::new(database).await;
    format_two(&fixture, terms, false).await;
    let before = fixture.records().await;
    let writer = fixture.start(PILOT, stamp(LATER), true).await;
    let (named, reason) = refusal(&writer);
    assert_eq!(named, check, "{reason}");
    assert!(reason.contains(said), "{reason}");
    let line = writer.format_switch().line().expect("a line");
    assert_eq!(
        line,
        format!("format switch refused: {check}: {reason}; starting on record format 2")
    );
    stop(writer).await;
    assert_eq!(
        fixture.records().await,
        before,
        "a refusal writes nothing, not even the snapshot"
    );
    let head = fixture.records().await.pop().expect("a head");
    assert_eq!(head.format, RecordFormat::Two);
}

#[tokio::test]
async fn a_switch_refused_for_terms_with_a_rail_leaves_the_format_2_head_and_names_the_check() {
    refused_leaves_format_two(READY, &terms_with_a_rail(), "terms", "rail").await;
}

#[tokio::test]
async fn a_switch_refused_for_terms_without_the_usdt_faucet_names_the_check() {
    refused_leaves_format_two(READY, &terms_without_a_faucet(), "terms", "USDT faucet").await;
}

#[tokio::test]
async fn a_switch_refused_for_a_missing_floor_names_the_check() {
    let database = Database {
        floor: None,
        ..READY
    };
    refused_leaves_format_two(database, &terms(), "reader-floor", "no schema_floor").await;
}

#[tokio::test]
async fn a_switch_refused_for_a_floor_at_27_names_the_check() {
    let database = Database {
        floor: Some(27),
        ..READY
    };
    refused_leaves_format_two(database, &terms(), "reader-floor", "not above").await;
}

#[tokio::test]
async fn a_switch_refused_for_a_floor_the_writer_cannot_read_names_the_check() {
    let database = Database {
        floor_readable: false,
        ..READY
    };
    refused_leaves_format_two(database, &terms(), "reader-floor", "cannot read").await;
}

#[tokio::test]
async fn a_switch_refused_for_a_missing_append_grant_names_the_check() {
    let database = Database {
        grant: false,
        ..READY
    };
    refused_leaves_format_two(database, &terms(), "append-grant", "fbx_append_format_3_s1").await;
}

#[tokio::test]
async fn a_start_with_the_setting_off_is_a_format_2_start_that_writes_nothing() {
    let fixture = Fixture::new(READY).await;
    format_two(&fixture, &terms(), false).await;
    let before = fixture.records().await;
    let writer = fixture.start(PILOT, stamp(LATER), false).await;
    assert_eq!(writer.format_switch(), &FormatSwitch::Off);
    assert_eq!(writer.format_switch().line(), None);
    assert!(writer.restored_from().is_some());
    stop(writer).await;
    assert_eq!(fixture.records().await, before);
}

#[tokio::test]
async fn a_pending_seal_is_settled_by_the_start_before_the_switch_and_keeps_rule_version_2() {
    let fixture = Fixture::new(READY).await;
    format_two(&fixture, &terms(), true).await;
    let writer = fixture.start(PILOT, stamp(LATER), true).await;
    assert_eq!(writer.format_switch(), &FormatSwitch::Switched);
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
        .position(|r| matches!(r.body, Body::OptionsUpgrade { .. }))
        .expect("the upgrade");
    assert!(seal < outcome && outcome < upgrade, "drained first");
    assert!(matches!(
        records[seal].body,
        Body::Seal {
            rule_version: 2,
            ..
        }
    ));
}

#[tokio::test]
async fn the_switch_writes_the_house_account_then_the_upgrade_alone_then_an_encoding_6_snapshot() {
    let fixture = Fixture::new(READY).await;
    format_two(&fixture, &terms(), false).await;
    let before = fixture.records().await;
    let old = before.last().expect("head").position.generation();
    let funds: Vec<_> = {
        let w = fixture.start(PILOT, stamp(LATER), false).await;
        let held =
            [BUYER, SELLER, SECOND].map(|a| (w.engine().funds(a), w.engine().open_orders(a)));
        stop(w).await;
        held.into_iter().collect()
    };
    let switched = fixture.start(OLD, stamp(LATER), true).await;
    assert_eq!(switched.format_switch(), &FormatSwitch::Switched);
    assert_eq!(
        switched.format_switch().line().as_deref(),
        Some("format switch: record format 3 started, settlement house opened, snapshot written")
    );
    let after: Vec<_> = [BUYER, SELLER, SECOND]
        .map(|a| (switched.engine().funds(a), switched.engine().open_orders(a)))
        .into_iter()
        .collect();
    assert_eq!(
        after, funds,
        "balances and open orders, with priority, carry over"
    );
    assert_eq!(switched.head().generation(), OLD);
    assert_ne!(
        switched.head().generation(),
        old,
        "the generation id changed"
    );
    stop(switched).await;
    let records = fixture.records().await;
    assert_eq!(records[..before.len()], before[..]);
    let new = &records[before.len()..];
    assert!(matches!(new[0].body, Body::AccountOpened));
    assert_eq!(new[0].account, Some(SETTLEMENT_HOUSE));
    assert_eq!(new[0].format, RecordFormat::Two);
    let Body::OptionsUpgrade {
        settlement_house, ..
    } = new[1].body
    else {
        panic!("the second new record is the upgrade: {:?}", new[1].body)
    };
    assert_eq!(settlement_house, SETTLEMENT_HOUSE);
    assert_eq!(new[1].format, RecordFormat::Three);
    assert_eq!(new[1].position.generation(), OLD);
    assert_eq!(upgrades(&records).len(), 1);
    let Body::Snapshot { format, covers, .. } = new[2].body else {
        panic!("the third new record is the snapshot: {:?}", new[2].body)
    };
    assert_eq!(format, 6);
    assert_eq!(covers, new[1].position);
    assert_eq!(new.len(), 3, "nothing else: no option record");
}

#[tokio::test]
async fn after_the_switch_a_restart_uses_the_snapshot_and_the_first_seal_is_second_price() {
    let fixture = Fixture::new(READY).await;
    format_two(&fixture, &terms(), false).await;
    stop(fixture.start(OLD, stamp(LATER), true).await).await;
    let at = upgrades(&fixture.records().await)[0].position;
    let mut writer = fixture.start(PILOT, stamp(LATER), false).await;
    assert_eq!(
        writer.restored_from(),
        Some(at),
        "a restart restores encoding 6"
    );
    let reference = Some(Price::new(10_000_000));
    for (account, id, price) in [(BUYER, 2, 10_500_000), (SECOND, 3, 10_200_000)] {
        assert!(matches!(
            writer
                .handle(
                    order(account, id, Side::Buy, price, 1),
                    stamp(LATER),
                    reference
                )
                .await
                .expect("a competing bid")
                .answer
                .reply,
            Reply::Accepted { .. }
        ));
    }
    let sealed = stamp("2027-01-07T06:59:10.000000Z");
    writer.seal(sealed, sealed, reference).await.expect("seal");
    writer.outcome(sealed, 0).await.expect("outcome");
    stop(writer).await;
    let records = fixture.records().await;
    let upgrade = records
        .iter()
        .position(|r| matches!(r.body, Body::OptionsUpgrade { .. }))
        .expect("upgrade");
    let versions: Vec<u32> = records[upgrade..]
        .iter()
        .filter_map(|r| match r.body {
            Body::Seal { rule_version, .. } => Some(rule_version),
            _ => None,
        })
        .collect();
    assert_eq!(versions, vec![3]);
    let prices: Vec<u64> = records[upgrade..]
        .iter()
        .filter_map(|r| match r.body {
            Body::Outcome {
                outcome: RecordedOutcome::Clear { price, .. },
                ..
            } => Some(price.ticks()),
            _ => None,
        })
        .collect();
    assert_eq!(
        prices,
        vec![10_200_000],
        "the winner pays the best rival bid it beat, above the resting offer and below its own limit"
    );
    fbx_verifier::replay_options(&records).expect("the verifier accepts the switched chain");
}

#[tokio::test]
async fn the_old_generation_id_is_not_the_new_head_generation() {
    let fixture = Fixture::new(READY).await;
    format_two(&fixture, &terms(), false).await;
    let old = fixture
        .records()
        .await
        .last()
        .expect("head")
        .position
        .generation();
    let switched = fixture.start(OLD, stamp(LATER), true).await;
    let new = switched.head().generation();
    stop(switched).await;
    assert_ne!(format!("{:032x}", old.get()), format!("{:032x}", new.get()));
}

#[tokio::test]
async fn a_process_that_dies_between_the_append_and_the_snapshot_restarts_on_format_3_by_replay() {
    let fixture = Fixture::new(READY).await;
    format_two(&fixture, &terms(), false).await;
    let before = fixture.records().await;
    let last = before.last().expect("head").position;
    let planted = Position::new(OLD, last.seq() + 2);
    fixture
        .bucket
        .put_snapshot(planted, b"another snapshot", stamp(LATER))
        .await
        .expect("plant bytes where the switch's snapshot goes");
    let db = fixture.lease().await;
    let died =
        Writer::start_switching_stamped(db, fixture.bucket.clone(), OLD, stamp(LATER), 0, || None)
            .await;
    assert!(
        died.is_err(),
        "the snapshot put breaches and the start ends"
    );
    drop(died);
    fixture
        .admin
        .batch_execute("UPDATE public.lease SET expires_at = now() - interval '1 hour'")
        .await
        .expect("the dead process's lease runs out");
    let records = fixture.records().await;
    assert_eq!(upgrades(&records).len(), 1, "the upgrade was appended");
    assert_eq!(
        records.last().expect("head").format,
        RecordFormat::Three,
        "and no snapshot record followed"
    );
    let writer = fixture.start(PILOT, stamp(LATER), false).await;
    assert_eq!(writer.head().generation(), OLD, "format 3 by replay");
    assert!(
        writer
            .restored_from()
            .is_some_and(|at| at.seq() <= last.seq()),
        "from the format 2 snapshot, through the upgrade"
    );
    stop(writer).await;
    assert_eq!(fixture.records().await, records);
}

#[tokio::test]
async fn the_setting_on_with_a_format_3_head_does_nothing_and_off_starts_it_as_it_is() {
    let fixture = Fixture::new(READY).await;
    format_two(&fixture, &terms(), false).await;
    stop(fixture.start(OLD, stamp(LATER), true).await).await;
    let before = fixture.records().await;
    let again = fixture.start(PILOT, stamp(LATER), true).await;
    assert_eq!(again.format_switch(), &FormatSwitch::AlreadyFormat3);
    assert_eq!(again.head().generation(), OLD);
    stop(again).await;
    assert_eq!(fixture.records().await, before, "idempotent: no record");
    let off = fixture.start(PILOT, stamp(LATER), false).await;
    assert_eq!(off.format_switch(), &FormatSwitch::Off);
    assert_eq!(
        off.head().generation(),
        OLD,
        "the setting is not a way back"
    );
    stop(off).await;
    assert_eq!(fixture.records().await, before);
}
