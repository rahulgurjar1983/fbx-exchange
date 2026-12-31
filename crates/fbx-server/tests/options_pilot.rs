#![doc = "Covered calls on the same leased writer and accounts as spot."]

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use ed25519_dalek::{Signer, SigningKey};
use fbx_budget::{MAX_LEASE, OPTION_SAMPLE_PERIOD};
use fbx_core::engine::{BTC_FAUCET_SATS, Place, Reply, TimeInForce, USDT_FAUCET_MICROS};
use fbx_core::{AccountId, Lots, Price, Side};
use fbx_io::{JournalDb, SegmentStore, install};
use fbx_journal::{
    AdjustReason, Asset, Body, Chain, Custody, CustodyEvent, Generation, OperatorKey,
    OperatorSignature, OptionCover, OptionEffect, OptionEvent, OptionOrderChange, OptionSource,
    OptionTimeInForce, Record, RecordFormat, RecordedOutcome, UtcMicros,
};
use fbx_server::{OptionPlace, OptionReply, Request, Writer, replay_from_launch};
use fbx_test_db::Dropped;
use rand::Rng;
use tokio_postgres::{Client, NoTls};

const HOUSE: AccountId = AccountId::new(3);
const BUYER: AccountId = AccountId::new(1);
const SELLER: AccountId = AccountId::new(2);
const START: Generation = Generation::new(1);
const PILOT: Generation = Generation::new(2);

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
    async fn new() -> Self {
        let tag: u64 = rand::rng().random();
        let db = format!("fbx_test_s1_{tag:016x}");
        let role = format!("fbx_writer_s1_{tag:016x}");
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
        let bucket = format!("fbx-options-{tag:016x}");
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
             GRANT EXECUTE ON FUNCTION public.fbx_append_format_3_s1(bigint,text[]) TO {role}"
            ))
            .await
            .expect("enable only in the disposable database");
        Self {
            db: format!("{scheme}://{role}:{password}@{host}/{db}"),
            admin,
            bucket: SegmentStore::new(client, &bucket),
            _db: drop_db,
        }
    }

    async fn lease(&self) -> JournalDb {
        JournalDb::connect(&self.db, "options", MAX_LEASE)
            .await
            .expect("writer lease")
    }

    async fn restart(&self, writer: Writer, now: UtcMicros) -> Writer {
        writer.release().await.expect("release writer");
        Writer::start(self.lease().await, self.bucket.clone(), PILOT, now, 0)
            .await
            .expect("restore writer")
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

fn sell(account: AccountId, client_id: u64, lots: u64) -> Request {
    Request::Place(Place {
        account,
        client_id,
        side: Side::Sell,
        price: Price::new(10_000_000),
        lots: Lots::new(lots),
        tif: TimeInForce::GoodTillCancelled,
    })
}

fn quote(slot: UtcMicros, price: &str) -> OptionSource {
    OptionSource::Quote {
        bid: price.to_owned(),
        ask: price.to_owned(),
        bid_size_sats: 10,
        ask_size_sats: 10,
        provider_time: slot,
        received_time: slot,
        sequence: None,
    }
}

async fn funded_series(fixture: &Fixture, accounts: &[AccountId]) -> (Writer, UtcMicros) {
    let start = stamp("2027-01-07T06:58:00.000000Z");
    let terms = terms();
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
    for account in accounts.iter().copied() {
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
    writer
        .snapshot(start)
        .await
        .expect("format-2 parent snapshot");
    writer.release().await.expect("release legacy writer");
    let mut db = fixture.lease().await;
    let head = db.tail().await.expect("head lookup").expect("format two");
    let parent = Chain::resume(head, RecordFormat::Two, None);
    let (_, upgrade) = parent
        .upgrade_options(PILOT, start, &terms, HOUSE)
        .expect("make fixture upgrade");
    db.append(&[upgrade]).await.expect("append fixture upgrade");
    db.release().await.expect("release fixture lease");
    let mut writer = Writer::start(
        fixture.lease().await,
        fixture.bucket.clone(),
        PILOT,
        start,
        0,
    )
    .await
    .expect("read options generation");
    for account in accounts.iter().copied() {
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
    writer = fixture.restart(writer, start).await;
    let slot = stamp("2027-01-07T06:58:30.000000Z");
    writer
        .option_sample(
            slot,
            slot,
            true,
            [quote(slot, "100000"), quote(slot, "100000")],
        )
        .await
        .expect("list");
    writer = fixture.restart(writer, slot).await;
    (writer, slot)
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the scenario walks the durable boundaries in order"
)]
async fn a_funded_pilot_shares_cover_cancels_restarts_and_pays_once() {
    let fixture = Fixture::new().await;
    let (mut writer, slot) = funded_series(&fixture, &[HOUSE, BUYER, SELLER]).await;
    let book: fbx_journal::SeriesId = "btc-20270107-0800-100000-c".parse().expect("series");
    let place = |account, client_id, effect, cover, lots| OptionPlace {
        book: book.clone(),
        account,
        client_id,
        effect,
        cover,
        lots,
        limit_ticks: 30,
        tif: OptionTimeInForce::Gtc,
    };
    let reference = Some(Price::new(10_000_000));
    let spot_answer = writer
        .handle(sell(SELLER, 1, 995), slot, reference)
        .await
        .expect("spot offer");
    assert!(matches!(spot_answer.answer.reply, Reply::Accepted { .. }));
    assert!(matches!(
        writer
            .option_place(
                place(
                    SELLER,
                    1,
                    OptionEffect::OpenShort,
                    Some(OptionCover::Btc),
                    1
                ),
                slot
            )
            .await
            .expect("option refusal")
            .reply,
        OptionReply::Rejected(_)
    ));
    writer
        .handle(Request::CancelAll(SELLER), slot, reference)
        .await
        .expect("release spot");
    let remembered = writer
        .option_place(
            place(
                SELLER,
                1,
                OptionEffect::OpenShort,
                Some(OptionCover::Btc),
                1,
            ),
            slot,
        )
        .await
        .expect("return refused answer after spot releases funds");
    assert_eq!(
        remembered.reply,
        OptionReply::Rejected(fbx_journal::OptionOrderRejection::OverReserve)
    );
    let asked = place(
        SELLER,
        2,
        OptionEffect::OpenShort,
        Some(OptionCover::Btc),
        2,
    );
    let accepted = writer
        .option_place(asked.clone(), slot)
        .await
        .expect("opening cover");
    assert_eq!(accepted.reply, OptionReply::Accepted);
    assert_eq!(writer.engine().ledger().funds(SELLER).btc_reserved, 200_000);
    let committed = writer.head();
    writer = fixture.restart(writer, slot).await;
    assert_eq!(
        writer
            .option_place(asked, slot)
            .await
            .expect("recover the original answer"),
        accepted
    );
    assert_eq!(writer.head(), committed);
    let spot_answer = writer
        .handle(sell(SELLER, 2, 995), slot, reference)
        .await
        .expect("spot refusal");
    assert!(!matches!(spot_answer.answer.reply, Reply::Accepted { .. }));
    writer
        .option_place(place(BUYER, 1, OptionEffect::OpenLong, None, 1), slot)
        .await
        .expect("opening buy");
    let owned = writer.option_orders(SELLER);
    assert_eq!(owned.len(), 1);
    assert_eq!(owned[0].remaining, 2);
    let head = writer.head();
    assert!(
        writer
            .option_cancel(BUYER, owned[0].order, slot)
            .await
            .expect_err("foreign cancel")
            .is_refused()
    );
    assert_eq!(writer.head(), head);
    let seal = stamp("2027-01-07T06:58:40.000000Z");
    writer
        .snapshot(slot)
        .await
        .expect("snapshot with two option orders");
    assert!(matches!(
        writer
            .handle(sell(SELLER, 3, 1), slot, reference)
            .await
            .expect("spot remainder before cancel-all")
            .answer
            .reply,
        Reply::Accepted { .. }
    ));
    assert!(
        writer
            .option_seal(seal, seal)
            .await
            .expect_err("spot has dispatch priority")
            .is_refused()
    );
    writer
        .seal(seal, seal, reference)
        .await
        .expect("take spot seal first");
    writer
        .outcome(seal, 0)
        .await
        .expect("complete older spot work");
    writer
        .option_seal(seal, seal)
        .await
        .expect("seal options after spot");
    writer
        .handle(Request::CancelAll(SELLER), seal, reference)
        .await
        .expect("cross-book queued cancel");
    let cutoff = stamp("2027-01-07T07:30:00.000000Z");
    writer = fixture.restart(writer, cutoff).await;
    let records = fixture.records().await;
    assert!(records.iter().any(|record| matches!(&record.body, Body::Option(event) if matches!(event.as_ref(), OptionEvent::OrderChange { change: OptionOrderChange::Cancel, queued_at: Some(_), .. }))));
    assert_eq!(writer.engine().ledger().funds(SELLER).btc_reserved, 100_000);
    assert!(writer.engine().open_orders(SELLER).is_empty());
    assert_eq!(writer.engine().ledger().fee_account(), 8_000);
    assert!(writer.restored_from().is_some());
    assert!(writer.option_view().expect("series").last_outcome.is_none());

    writer
        .option_cutoff(cutoff)
        .await
        .expect("freeze covered positions");
    writer = fixture.restart(writer, cutoff).await;
    let expiry = stamp("2027-01-07T08:00:00.000000Z");
    let minute = u64::try_from(OPTION_SAMPLE_PERIOD.as_micros()).expect("minute");
    for at in
        (cutoff.get() + minute / 2..expiry.get()).step_by(usize::try_from(minute).expect("minute"))
    {
        let midpoint = UtcMicros::new(at);
        let price = "140000";
        writer
            .option_sample(
                midpoint,
                expiry,
                true,
                [quote(midpoint, price), quote(midpoint, price)],
            )
            .await
            .expect("recover immutable evidence");
    }
    writer
        .snapshot(expiry)
        .await
        .expect("snapshot with evidence");
    writer = fixture.restart(writer, expiry).await;
    let later = stamp("2027-01-07T08:02:00.000000Z");
    let fix = writer
        .option_fix(later)
        .await
        .expect("fixing commit")
        .expect("due fixing");
    writer = fixture.restart(writer, later).await;
    assert_eq!(writer.option_fix(later).await.expect("fixing retry"), None);
    let settle = writer
        .option_settle(later)
        .await
        .expect("settlement commit");
    assert!(
        writer
            .option_settle(later)
            .await
            .expect_err("duplicate settlement")
            .is_refused()
    );
    let accounts = [HOUSE, SELLER, BUYER];
    let funds = accounts.map(|account| writer.engine().ledger().funds(account));
    assert_eq!(funds[0].btc_available, 10_028_572);
    assert_eq!(funds[0].usdt_available, 9_960_000_000);
    assert_eq!(funds[1].btc_available, 9_971_428);
    assert_eq!(funds[1].btc_reserved, 0);
    assert_eq!(funds[1].usdt_available, 10_000_296_000);
    assert_eq!(funds[2].usdt_available, 10_039_696_000);
    assert_eq!(
        funds.iter().map(|f| f.btc_available).sum::<u128>(),
        30_000_000
    );
    assert_eq!(
        funds.iter().map(|f| f.usdt_available).sum::<u128>() + 8_000,
        30_000_000_000
    );

    let view = writer.option_view().expect("pending series");
    assert_eq!(view.settlement, None);
    assert!(view.settlement_pending);
    assert_eq!(
        writer
            .option_archive(later)
            .await
            .expect("wait for archive"),
        None
    );
    writer = fixture.restart(writer, later).await;
    assert_eq!(
        accounts.map(|account| writer.engine().ledger().funds(account)),
        funds
    );
    let records = fixture.records().await;
    assert!(
        matches!(&records[usize::try_from(fix.seq() - 1).expect("fix index")].body,
        Body::Option(event) if matches!(event.as_ref(), OptionEvent::Fixing { evaluated_at, price_cents: 14_000_000, step: 1, .. } if *evaluated_at == expiry))
    );
    let replay = fbx_verifier::replay_options(&records).expect("independent expiry replay");
    let mut changed = records.clone();
    let transfer = changed
        .iter_mut()
        .find_map(|record| {
            if let Body::Option(event) = &mut record.body
                && let OptionEvent::Conversion { sats, .. } = event.as_mut()
            {
                return Some(sats);
            }
            None
        })
        .expect("covered cash conversion");
    *transfer -= 1;
    rehash(&mut changed);
    assert!(
        fbx_verifier::replay_options(&changed)
            .expect_err("rounding down is invalid")
            .to_string()
            .contains("ordered exercise")
    );
    let mut changed = records.clone();
    let evaluation = changed
        .iter_mut()
        .find_map(|row| {
            if let Body::Option(event) = &mut row.body
                && let OptionEvent::Fixing {
                    evaluated_at,
                    step,
                    earlier_failures,
                    ..
                } = event.as_mut()
            {
                *step = 6;
                *earlier_failures = vec![
                    fbx_journal::OptionFixingFailure::Coverage,
                    fbx_journal::OptionFixingFailure::Coverage,
                    fbx_journal::OptionFixingFailure::Disabled,
                    fbx_journal::OptionFixingFailure::Anchor,
                    fbx_journal::OptionFixingFailure::Disabled,
                ];
                return Some(evaluated_at);
            }
            None
        })
        .expect("fixing");
    *evaluation = UtcMicros::new(expiry.get() + minute);
    rehash(&mut changed);
    assert!(
        fbx_verifier::replay_options(&changed)
            .expect_err("restart cannot move the fixing window")
            .to_string()
            .contains("first eligible window")
    );
    let last = records
        .iter()
        .find_map(|row| match &row.body {
            Body::Option(event) => match event.as_ref() {
                OptionEvent::Settlement { last_seq, .. } => Some(*last_seq),
                _ => None,
            },
            _ => None,
        })
        .expect("settlement endpoint");
    let prefix = usize::try_from(last - 1).expect("partial group");
    assert!(
        fbx_verifier::replay_options(&records[..prefix])
            .expect_err("partial publication is invalid")
            .to_string()
            .contains("incomplete option group")
    );

    let mut changed = records.clone();
    let reserved = changed.iter().position(|row| matches!(
        &row.body, Body::Option(event) if matches!(event.as_ref(), OptionEvent::Reserve { btc_sats: 200_000, .. })
    )).expect("opening hold");
    let Body::Option(hold) = &mut changed[reserved].body else {
        unreachable!()
    };
    let OptionEvent::Reserve { btc_sats, .. } = hold.as_mut() else {
        unreachable!()
    };
    *btc_sats = 0;
    rehash(&mut changed);
    assert!(
        fbx_verifier::replay_options(&changed)
            .expect_err("reserve after fill permits an unfunded order")
            .to_string()
            .contains("reserved at admission")
    );
    assert_eq!(replay.settlement, Some(settle));
    assert_eq!(replay.published, None);
    let mut reader = JournalDb::connect_read_only(&fixture.db)
        .await
        .expect("read-only journal");
    let full = replay_from_launch(&mut reader)
        .await
        .expect("full writer replay");
    assert_eq!(full.records, writer.head().seq());
    assert_eq!(full.generations, 2);

    let first = records
        .iter()
        .find(|row| row.format == RecordFormat::Three)
        .expect("format-3 generation")
        .position
        .seq();
    writer
        .release()
        .await
        .expect("release before archive lag fixture");
    let mut db = fixture.lease().await;
    for (from, through) in [(1, first - 1), (first, last - 1)] {
        let segment = db
            .define_segment(from, through)
            .await
            .expect("disposable segment boundary");
        fixture
            .bucket
            .put(&segment)
            .await
            .expect("archive only the prefix");
    }
    db.release().await.expect("release archive fixture lease");
    writer = Writer::start_stamped(
        fixture.lease().await,
        fixture.bucket.clone(),
        PILOT,
        later,
        0,
        move || Some((later, 0)),
    )
    .await
    .expect("restore after prefix-only upload");
    assert_eq!(
        writer
            .confirmed()
            .0
            .expect("partial segment confirmed")
            .seq(),
        last - 1
    );
    let view = writer.option_view().expect("settlement still pending");
    assert!(view.last_outcome.is_some());
    assert_eq!(view.settlement, None);
    assert!(view.settlement_pending);
    assert_eq!(
        writer
            .option_archive(later)
            .await
            .expect("wait for the final row"),
        None
    );
    writer
        .archive()
        .await
        .expect("confirm archive through the full settlement");
    let view = writer.option_view().expect("confirmed option series");
    assert_eq!(view.settlement, Some(settle));
    assert!(!view.settlement_pending);
    assert!(view.last_outcome.is_some());
    let archived = writer
        .option_archive(later)
        .await
        .expect("archive series")
        .expect("confirmed settlement");
    writer
        .snapshot(later)
        .await
        .expect("snapshot after archival");
    writer = fixture.restart(writer, later).await;
    assert!(writer.option_view().is_none());
    assert!(writer.restored_from().is_some());
    assert_eq!(
        writer.option_archive(later).await.expect("archive retry"),
        None
    );
    let records = fixture.records().await;
    let verified = fbx_verifier::replay_options(&records).expect("archive independently replayed");
    assert_eq!(verified.published, Some(settle));
    assert!(
        matches!(&records[usize::try_from(archived.seq() - 1).expect("archive index")].body,
        Body::Option(event) if matches!(event.as_ref(), OptionEvent::Archived { settlement, .. } if *settlement == settle.seq()))
    );
}

fn rehash(records: &mut [Record]) {
    let mut previous = fbx_journal::RecordHash::ZERO;
    for row in records {
        row.prev = previous;
        previous = row
            .hash()
            .expect("wrong-build records remain valid on the wire");
    }
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the scenario proves both cash recipients and queued answers"
)]
async fn scarce_cash_goes_to_the_earlier_opening_and_full_and_expired_cancels_are_final() {
    const SECOND: AccountId = AccountId::new(4);
    let fixture = Fixture::new().await;
    let (mut writer, slot) = funded_series(&fixture, &[HOUSE, BUYER, SELLER, SECOND]).await;
    let book: fbx_journal::SeriesId = "btc-20270107-0800-100000-c".parse().expect("series");
    let asks = [
        (
            SELLER,
            1,
            OptionEffect::OpenShort,
            2,
            30,
            OptionTimeInForce::Gtc,
        ),
        (
            BUYER,
            1,
            OptionEffect::OpenLong,
            1,
            30,
            OptionTimeInForce::Gtc,
        ),
        (
            SECOND,
            1,
            OptionEffect::OpenLong,
            1,
            30,
            OptionTimeInForce::Gtc,
        ),
        (
            SECOND,
            2,
            OptionEffect::OpenLong,
            1,
            29,
            OptionTimeInForce::Ioc,
        ),
    ];
    let mut ids = Vec::new();
    for (account, client_id, effect, lots, limit_ticks, tif) in asks {
        let answer = writer
            .option_place(
                OptionPlace {
                    book: book.clone(),
                    account,
                    client_id,
                    effect,
                    cover: (effect == OptionEffect::OpenShort).then_some(OptionCover::Btc),
                    lots,
                    limit_ticks,
                    tif,
                },
                slot,
            )
            .await
            .expect("accepted place");
        assert_eq!(answer.reply, OptionReply::Accepted);
        ids.push(answer.position.seq());
    }
    let seal = stamp("2027-01-07T06:58:40.000000Z");
    writer
        .option_seal(seal, seal)
        .await
        .expect("seal four orders");
    for (owner, order) in [(SELLER, ids[0]), (SECOND, ids[3])] {
        assert_eq!(
            writer
                .option_cancel(owner, order, seal)
                .await
                .expect("queue cancel")
                .reply,
            OptionReply::Queued
        );
    }
    writer = fixture.restart(writer, seal).await;
    let records = fixture.records().await;
    let answers: Vec<_> = records
        .iter()
        .filter_map(|row| match &row.body {
            Body::Option(event) => match event.as_ref() {
                OptionEvent::OrderChange {
                    change,
                    queued_at: Some(_),
                    ..
                } => Some(*change),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        answers,
        [
            OptionOrderChange::AlreadyFilled,
            OptionOrderChange::AlreadyExpired
        ]
    );
    assert_eq!(writer.engine().ledger().funds(SELLER).btc_reserved, 200_000);
    assert_eq!(writer.engine().ledger().fee_account(), 12_000);

    let close = |client_id| OptionPlace {
        book: book.clone(),
        account: SECOND,
        client_id,
        effect: OptionEffect::CloseLong,
        cover: None,
        lots: 1,
        limit_ticks: 30,
        tif: OptionTimeInForce::Gtc,
    };
    let close_order = writer
        .option_place(close(3), seal)
        .await
        .expect("lock owned contract");
    assert_eq!(close_order.reply, OptionReply::Accepted);
    assert_eq!(
        writer
            .option_place(close(4), seal)
            .await
            .expect("refuse double lock")
            .reply,
        OptionReply::Rejected(fbx_journal::OptionOrderRejection::StalePosition)
    );
    writer = fixture.restart(writer, seal).await;
    assert_eq!(
        writer.option_orders(SECOND)[0].order,
        close_order.position.seq()
    );
    assert_eq!(
        writer
            .option_cancel(SECOND, close_order.position.seq(), seal)
            .await
            .expect("release close lock")
            .reply,
        OptionReply::Change(OptionOrderChange::Cancel)
    );
    let cutoff = stamp("2027-01-07T07:30:00.000000Z");
    writer
        .option_cutoff(cutoff)
        .await
        .expect("freeze delivery positions");
    let expiry = stamp("2027-01-07T08:00:00.000000Z");
    let minute = u64::try_from(OPTION_SAMPLE_PERIOD.as_micros()).expect("minute");
    for at in (slot.get() + minute..expiry.get()).step_by(usize::try_from(minute).expect("minute"))
    {
        let midpoint = UtcMicros::new(at);
        let price = if midpoint < cutoff {
            "100000"
        } else {
            "10100000"
        };
        writer
            .option_sample(
                midpoint,
                expiry,
                true,
                [quote(midpoint, price), quote(midpoint, price)],
            )
            .await
            .expect("option expiry slot");
    }
    writer
        .option_fix(expiry)
        .await
        .expect("fixing")
        .expect("due");
    writer.option_settle(expiry).await.expect("settlement");
    let ledger = writer.engine().ledger();
    assert_eq!(ledger.funds(HOUSE).usdt_available, 0);
    assert_eq!(ledger.funds(HOUSE).btc_available, 10_099_010);
    assert_eq!(ledger.funds(BUYER).usdt_available, 19_999_696_000);
    assert_eq!(ledger.funds(BUYER).btc_available, 10_000_000);
    assert_eq!(ledger.funds(SECOND).usdt_available, 9_999_696_000);
    assert_eq!(ledger.funds(SECOND).btc_available, 10_099_010);
    assert_eq!(ledger.funds(SELLER).btc_available, 9_801_980);
    let mut records = fixture.records().await;
    fbx_verifier::replay_options(&records).expect("real cash rationing replays");
    let mut long_lots = Vec::new();
    for row in &records {
        if let Body::Option(event) = &row.body
            && let OptionEvent::Conversion { long_lot, .. } = event.as_ref()
        {
            long_lots.push(*long_lot);
        }
    }
    long_lots.reverse();
    let mut swapped = long_lots.into_iter();
    for row in &mut records {
        if let Body::Option(event) = &mut row.body
            && let OptionEvent::Conversion { long_lot, .. } = event.as_mut()
        {
            *long_lot = swapped.next().expect("paired long");
        }
    }
    rehash(&mut records);
    assert!(
        fbx_verifier::replay_options(&records)
            .expect_err("cash must go to the earliest long")
            .to_string()
            .contains("ordered exercise")
    );
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the scenario funds the house and reconciles both expiry outcomes"
)]
async fn cash_split_and_at_strike_release_reconcile_real_ledger_balances() {
    for (price, split) in [("20000000000", true), ("100000", false)] {
        let fixture = Fixture::new().await;
        let (mut writer, slot) = funded_series(&fixture, &[HOUSE, BUYER, SELLER]).await;
        let reference = Some(Price::new(10_000_000));
        let first = stamp("2027-01-07T06:58:31.000000Z");
        let second = stamp("2027-01-07T06:58:32.000000Z");
        if split {
            let bid = Request::Place(Place {
                account: HOUSE,
                client_id: 1,
                side: Side::Buy,
                price: Price::new(10_000_000),
                lots: Lots::new(15),
                tif: TimeInForce::GoodTillCancelled,
            });
            assert!(matches!(
                writer
                    .handle(bid, slot, reference)
                    .await
                    .expect("house bid")
                    .answer
                    .reply,
                Reply::Accepted { .. }
            ));
            writer
                .seal(first, first, reference)
                .await
                .expect("age the house bid");
            writer
                .outcome(first, 0)
                .await
                .expect("release arriving fee");
            assert!(matches!(
                writer
                    .handle(sell(SELLER, 1, 15), first, reference)
                    .await
                    .expect("funding sale")
                    .answer
                    .reply,
                Reply::Accepted { .. }
            ));
            writer
                .seal(second, second, reference)
                .await
                .expect("spot funding seal");
            writer
                .outcome(second, 0)
                .await
                .expect("complete cash spend");
            assert_eq!(
                writer.engine().ledger().funds(HOUSE).usdt_available,
                9_850_000_000
            );
        }

        let book: fbx_journal::SeriesId = "btc-20270107-0800-100000-c".parse().expect("series");
        for (account, effect, cover) in [
            (SELLER, OptionEffect::OpenShort, Some(OptionCover::Btc)),
            (BUYER, OptionEffect::OpenLong, None),
        ] {
            assert_eq!(
                writer
                    .option_place(
                        OptionPlace {
                            book: book.clone(),
                            account,
                            client_id: 1,
                            effect,
                            cover,
                            lots: 1,
                            limit_ticks: 30,
                            tif: OptionTimeInForce::Gtc,
                        },
                        second
                    )
                    .await
                    .expect("reserve option order")
                    .reply,
                OptionReply::Accepted
            );
        }
        let seal = stamp("2027-01-07T06:58:40.000000Z");
        writer.option_seal(seal, seal).await.expect("option seal");
        writer.option_complete(seal).await.expect("covered fill");
        let accounts = [HOUSE, SELLER, BUYER];
        let before = accounts.map(|owner| writer.engine().ledger().funds(owner));
        let fees = writer.engine().ledger().fee_account();
        let cutoff = stamp("2027-01-07T07:30:00.000000Z");
        writer.option_cutoff(cutoff).await.expect("freeze");
        let expiry = stamp("2027-01-07T08:00:00.000000Z");
        let minute = u64::try_from(OPTION_SAMPLE_PERIOD.as_micros()).expect("minute");
        for at in
            (slot.get() + minute..expiry.get()).step_by(usize::try_from(minute).expect("minute"))
        {
            let midpoint = UtcMicros::new(at);
            let quote_price = if midpoint < cutoff { "100000" } else { price };
            writer
                .option_sample(
                    midpoint,
                    expiry,
                    true,
                    [quote(midpoint, quote_price), quote(midpoint, quote_price)],
                )
                .await
                .expect("expiry evidence");
        }
        writer
            .option_fix(expiry)
            .await
            .expect("fixing")
            .expect("due");
        writer
            .option_settle(expiry)
            .await
            .expect("covered settlement");
        writer
            .snapshot(expiry)
            .await
            .expect("snapshot after cash and cover posting");
        writer = fixture.restart(writer, expiry).await;
        let after = accounts.map(|owner| writer.engine().ledger().funds(owner));
        assert_eq!(writer.engine().ledger().fee_account(), fees);
        assert_eq!(after[1].btc_reserved, 0);
        if split {
            assert_eq!(after[0].btc_available - before[0].btc_available, 49);
            assert_eq!(after[0].usdt_available, 0);
            assert_eq!(after[2].btc_available - before[2].btc_available, 99_951);
            assert_eq!(
                after[2].usdt_available - before[2].usdt_available,
                9_850_000_000
            );
            assert_eq!(after[1].btc_available, before[1].btc_available);
        } else {
            assert_eq!(after[1].btc_available - before[1].btc_available, 100_000);
            assert_eq!(after[0], before[0]);
            assert_eq!(after[2], before[2]);
        }
        assert_eq!(
            after.iter().map(|funds| funds.btc_available).sum::<u128>(),
            30_000_000
        );
        assert_eq!(
            after.iter().map(|funds| funds.usdt_available).sum::<u128>() + fees,
            30_000_000_000
        );
        assert!(
            fbx_verifier::replay_options(&fixture.records().await)
                .expect("replay actual expiry economics")
                .settlement
                .is_some()
        );
    }
}

#[tokio::test]
async fn a_spot_batch_sealed_in_a_format_3_generation_names_rule_version_3_and_clears_at_the_second_price()
 {
    let fixture = Fixture::new().await;
    let (mut writer, slot) = funded_series(&fixture, &[HOUSE, BUYER, SELLER]).await;
    let reference = Some(Price::new(10_000_000));
    let first = stamp("2027-01-07T06:58:40.000000Z");
    let second = stamp("2027-01-07T06:58:50.000000Z");
    assert!(matches!(
        writer
            .handle(sell(SELLER, 90, 1), slot, reference)
            .await
            .expect("a resting offer")
            .answer
            .reply,
        Reply::Accepted { .. }
    ));
    writer
        .seal(first, first, reference)
        .await
        .expect("the first spot seal of the generation");
    writer.outcome(first, 0).await.expect("no trade, it rests");
    let bid = Request::Place(Place {
        account: BUYER,
        client_id: 90,
        side: Side::Buy,
        price: Price::new(10_500_000),
        lots: Lots::new(1),
        tif: TimeInForce::GoodTillCancelled,
    });
    assert!(matches!(
        writer
            .handle(bid, first, reference)
            .await
            .expect("a newcomer's bid")
            .answer
            .reply,
        Reply::Accepted { .. }
    ));
    writer
        .seal(second, second, reference)
        .await
        .expect("the second spot seal");
    writer
        .snapshot(second)
        .await
        .expect("a snapshot with a sealed batch");
    writer = fixture.restart(writer, second).await;
    assert!(writer.restored_from().is_some());
    assert!(
        !writer.engine().is_sealed(),
        "the restored writer cleared the sealed batch at start-up"
    );
    writer = fixture.restart(writer, second).await;
    let records = fixture.records().await;
    let upgraded = records
        .iter()
        .position(|row| matches!(row.body, Body::OptionsUpgrade { .. }))
        .expect("the format-3 generation starts");
    let versions: Vec<u32> = records[upgraded..]
        .iter()
        .filter_map(|row| match row.body {
            Body::Seal { rule_version, .. } => Some(rule_version),
            _ => None,
        })
        .collect();
    assert_eq!(
        versions,
        vec![3, 3],
        "every spot seal of a format-3 generation"
    );
    let prices: Vec<u64> = records[upgraded..]
        .iter()
        .filter_map(|row| match row.body {
            Body::Outcome {
                outcome: RecordedOutcome::Clear { price, .. },
                ..
            } => Some(price.ticks()),
            _ => None,
        })
        .collect();
    assert_eq!(
        prices,
        vec![10_000_000],
        "the newcomer pays the resting offer it beat, not its own limit of 10,500,000"
    );
    drop(writer);
}

#[tokio::test]
async fn a_format_3_generation_with_no_series_appends_no_option_records_at_a_restart() {
    let fixture = Fixture::new().await;
    let start = stamp("2027-01-07T06:58:00.000000Z");
    let terms = terms();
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
    assert_eq!(
        writer
            .handle(Request::OpenAccount(HOUSE), start, None)
            .await
            .expect("open the settlement account")
            .answer
            .reply,
        Reply::Done
    );
    writer
        .snapshot(start)
        .await
        .expect("format-2 parent snapshot");
    writer.release().await.expect("release legacy writer");
    let mut db = fixture.lease().await;
    let head = db.tail().await.expect("head lookup").expect("format two");
    let parent = Chain::resume(head, RecordFormat::Two, None);
    let (_, upgrade) = parent
        .upgrade_options(PILOT, start, &terms, HOUSE)
        .expect("make the upgrade");
    db.append(&[upgrade]).await.expect("append the upgrade");
    db.release().await.expect("release fixture lease");
    let mut writer = Writer::start(
        fixture.lease().await,
        fixture.bucket.clone(),
        PILOT,
        start,
        0,
    )
    .await
    .expect("start the format-3 generation");
    let option_records = || async {
        fixture
            .records()
            .await
            .iter()
            .filter(|row| matches!(row.body, Body::Option(_)))
            .count()
    };
    assert_eq!(
        option_records().await,
        0,
        "the switch writes no option record"
    );
    for minutes in [10, 70, 24 * 60] {
        let later = UtcMicros::new(start.get().saturating_add(minutes * 60 * 1_000_000));
        writer = fixture.restart(writer, later).await;
        assert_eq!(
            option_records().await,
            0,
            "a start {minutes} minutes after the switch appends no option record while no series is listed"
        );
    }
    drop(writer);
}
