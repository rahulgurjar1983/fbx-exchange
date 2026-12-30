use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::Request;
use fbx_api::leaderboard::{PAGE, Rules};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::super::{
    A, App, AppConfig, B, BackupSource, Client, FixedFeed, G1, HEALTHY, JournalDb, ManualClock,
    Parts, Position, Price, Quote, ServiceConfig, Startup, TEST_CLOCK_ERROR_NS, UtcMicros, Writer,
    archive_all, config, connect, fenced_keys, now_micros, parts, time_text,
};

const PERIODS: [&str; 3] = ["all", "day", "week"];

async fn start_board(
    writer: &Parts,
    reads: &Parts,
    now: UtcMicros,
    seq: i64,
) -> (App, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::new(now, HEALTHY));
    let db = JournalDb::connect(&writer.journal_url, "leaderboard-restart", writer.lease)
        .await
        .expect("take the writer lease");
    let mut service = Writer::start(db, writer.store.clone(), G1, now, TEST_CLOCK_ERROR_NS)
        .await
        .expect("start or restart the writer");
    archive_all(&mut service).await;
    let mut app = App::start(
        service,
        Arc::clone(&clock),
        FixedFeed::new(Some(Quote {
            mid: Price::new(10_000_000),
            time: now,
        })),
        ServiceConfig {
            seal_interval: fbx_budget::MAX_SEAL_INTERVAL,
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
        Startup {
            keys: fenced_keys(writer, G1.get()).await,
            journal: connect(&writer.api_journal_url).await,
            config: AppConfig {
                peer_requests_per_second: 1_000,
                ..config()
            },
            backup: BackupSource::Primary,
        },
    )
    .await
    .expect("start the real API");
    app.configure_leaderboard(
        Rules::default(),
        reads.api_journal_url.clone(),
        reads.identity_admin.clone(),
    );
    app.set_read_watermark_for_test(Position::new(G1, u64::try_from(seq).expect("positive seq")));
    (app, clock)
}

async fn insert(journal: &Client, seq: i64, time: UtcMicros, kind: &str, body: &Value) {
    let generation = G1.get().to_be_bytes();
    let line = json!({
        "kind": kind,
        "account": format!("{:032x}", A.get()),
        "time": time_text(time),
        "body": body,
    });
    journal
        .execute(
            "INSERT INTO journal (seq, generation, line, hash, epoch)
             VALUES ($1, $2, $3, sha256($1::bigint::text::bytea), 1)",
            &[&seq, &generation.as_slice(), &line.to_string()],
        )
        .await
        .expect("append a board fixture record");
}

async fn read(router: &Router, period: &str) -> (Bytes, Value) {
    let mut request = Request::get(format!("/v1/leaderboard?period={period}"))
        .body(Body::empty())
        .expect("request");
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
    let response = router.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), 200);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let answer = serde_json::from_slice(&body).expect("leaderboard JSON");
    (body, answer)
}

async fn answers(router: &Router) -> Vec<Bytes> {
    let mut bodies = Vec::new();
    for period in PERIODS {
        let (body, answer) = read(router, period).await;
        assert_eq!(answer["warming"], false, "{period}: {answer}");
        bodies.push(body);
    }
    bodies
}

async fn seed(journal: &Client, now: UtcMicros, deposit: &Value) -> i64 {
    journal
        .batch_execute("ALTER TABLE journal SET UNLOGGED")
        .await
        .expect("the throwaway fixture needs no WAL");
    let start = UtcMicros::parse("2020-01-01T00:00:00.000000Z").expect("fixture start");
    insert(journal, 1, start, "account_opened", &json!({})).await;
    insert(
        journal,
        2,
        start,
        "faucet_credit",
        &json!({"credits": [{"asset": "USDT", "amount": "100000000"}]}),
    )
    .await;
    insert(journal, 3, start, "deposit_credited", deposit).await;
    journal
        .execute(include_str!("journal.sql"), &[&time_text(now)])
        .await
        .expect("bulk insert the sparse journal");
    journal
        .batch_execute("ANALYZE journal")
        .await
        .expect("statistics");
    journal
        .query_one("SELECT max(seq) FROM journal", &[])
        .await
        .expect("fixture tail")
        .get(0)
}

async fn observe_link_refresh(
    identity: &Client,
    clock: &ManualClock,
    router: &Router,
    resumed: &[Bytes],
    tail: i64,
) -> Vec<Bytes> {
    let wall = clock.now_utc();
    let refresh = || {
        clock.advance(fbx_budget::LEADERBOARD_REFRESH);
        clock.set_now(wall);
    };
    let mut poll = tokio::time::interval(fbx_budget::LEADERBOARD_PAGE_EVERY * 2);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    poll.tick().await;
    for _ in 0..8 {
        refresh();
        poll.tick().await;
        assert_eq!(answers(router).await.as_slice(), resumed);
    }
    identity
        .execute(
            "INSERT INTO competition_key_range (account, network)
             VALUES ($1, '192.0.2.0/24'), ($2, '192.0.2.0/24')",
            &[
                &A.get().to_be_bytes().as_slice(),
                &B.get().to_be_bytes().as_slice(),
            ],
        )
        .await
        .expect("link the two traders after the board is ready");
    refresh();

    let pages = u32::try_from(tail.unsigned_abs().div_ceil(PAGE.unsigned_abs()))
        .expect("fixture page count");
    let bound = fbx_budget::LEADERBOARD_PAGE_EVERY * pages + fbx_budget::LEADERBOARD_REFRESH;
    tokio::time::timeout(bound, async {
        loop {
            poll.tick().await;
            let board = answers(router).await;
            if board[0] != resumed[0] {
                refresh();
                poll.tick().await;
                assert_eq!(answers(router).await, board);
                return board;
            }
        }
    })
    .await
    .expect("the link rebuild should publish an updated board")
}

async fn check_link_refresh_against_full_fold(
    writer: &Parts,
    reads: &Parts,
    identity: &Client,
    now: UtcMicros,
    tail: i64,
    linked: &[Bytes],
) {
    identity
        .execute("DELETE FROM public.leaderboard_checkpoint", &[])
        .await
        .expect("force a full fold with the new links");
    let (full, _) = start_board(writer, reads, now, tail).await;
    full.fold_leaderboard_for_test().await;
    assert_eq!(answers(&full.router()).await.as_slice(), linked);
    full.shutdown().await.expect("stop the linked full fold");
    identity
        .execute("DELETE FROM competition_key_range", &[])
        .await
        .expect("restore the original link evidence");
    eprintln!("link rebuild stayed ready and all three periods matched the full fold");
}

#[tokio::test]
async fn leaderboard_restart_resumes_and_rebuilds_to_identical_rows() {
    let writer = parts().await;
    let reads = parts().await;
    let journal = connect(&reads.journal_admin).await;
    let identity = connect(&reads.identity_admin).await;
    let now = now_micros();
    let deposit = json!({
        "rail": "BTC/bitcoin-regtest", "occurrence": 1, "identity": {"amount": "1000000"}
    });
    let prefix = seed(&journal, now, &deposit).await;
    let (first, _) = start_board(&writer, &reads, now, prefix).await;
    first.fold_leaderboard_for_test().await;
    first.shutdown().await.expect("stop the first API");
    let table: bool = identity
        .query_one(
            "SELECT to_regclass('public.leaderboard_checkpoint') IS NOT NULL",
            &[],
        )
        .await
        .expect("look for the cache")
        .get(0);
    let prefix_state: Option<Vec<u8>> = if table {
        identity
            .query_opt("SELECT state FROM public.leaderboard_checkpoint", &[])
            .await
            .expect("read the prefix checkpoint")
            .map(|row| row.get(0))
    } else {
        None
    };

    let tail = prefix + 1;
    insert(&journal, tail, now, "deposit_removed", &deposit).await;
    let (restarted, clock) = start_board(&writer, &reads, now, tail).await;
    let started = Instant::now();
    let router = restarted.router();
    let resumed = tokio::time::timeout(fbx_budget::LEADERBOARD_RESUME_BOUND, async {
        let mut poll = tokio::time::interval(fbx_budget::LEADERBOARD_PAGE_EVERY);
        loop {
            poll.tick().await;
            let (_, answer) = read(&router, "all").await;
            if answer["warming"] == false {
                assert_eq!(answer["watermark"]["seq"], tail);
                let excluded = answer["ranked"][0]["not_counted"]
                    .as_str()
                    .expect("the paired trader is ranked");
                assert_ne!(excluded, "0.000000");
                return answers(&router).await;
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "leaderboard restart did not serve all periods within {:?}",
            fbx_budget::LEADERBOARD_RESUME_BOUND
        )
    });
    eprintln!("leaderboard restart ready in {:?}", started.elapsed());
    let linked = observe_link_refresh(&identity, &clock, &router, &resumed, tail).await;
    restarted.shutdown().await.expect("stop the resumed API");
    check_link_refresh_against_full_fold(&writer, &reads, &identity, now, tail, &linked).await;

    assert_eq!(
        identity
            .execute("DELETE FROM public.leaderboard_checkpoint", &[])
            .await
            .expect("delete the cached fold"),
        1
    );
    let (missing, _) = start_board(&writer, &reads, now, tail).await;
    missing.fold_leaderboard_for_test().await;
    assert_eq!(answers(&missing.router()).await, resumed);
    missing.shutdown().await.expect("stop the rebuilt API");
    eprintln!("deleted checkpoint: full fold returned identical boards");

    let prefix_state = prefix_state.expect("the first fold saved a checkpoint");
    assert_eq!(
        identity
            .execute(
                "UPDATE public.leaderboard_checkpoint
                 SET generation = decode(repeat('ff', 16), 'hex'), state = $1",
                &[&prefix_state],
            )
            .await
            .expect("plant an otherwise usable checkpoint with a stale board"),
        1
    );
    let (wrong, _) = start_board(&writer, &reads, now, tail).await;
    wrong.fold_leaderboard_for_test().await;
    assert_eq!(answers(&wrong.router()).await, resumed);
    wrong.shutdown().await.expect("stop the rebuilt API");
    let generation: Vec<u8> = identity
        .query_one("SELECT generation FROM public.leaderboard_checkpoint", &[])
        .await
        .expect("the checkpoint was rewritten")
        .get(0);
    assert_eq!(generation, G1.get().to_be_bytes());
    eprintln!("wrong-generation checkpoint: full fold returned identical boards");
}
