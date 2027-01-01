use std::sync::Arc;

use fbx_api::leaderboard::{Board, Rules};
use fbx_core::engine::{Place, Reply, TimeInForce};
use fbx_core::{AccountId, Lots, Side};
use serde_json::{Value, json};

use super::super::{
    A, App, B, BackupSource, Client, FixedFeed, G1, HEALTHY, JournalDb, ManualClock, Parts,
    Position, Price, Quote, Request, Scope, Server, ServiceConfig, Startup, TEST_CLOCK_ERROR_NS,
    UtcMicros, Writer, archive_all, config, connect, fenced_keys, hex, listen, parts,
};

const HOUSE_BUY: AccountId = AccountId::new(3);
const HOUSE_SELL: AccountId = AccountId::new(4);
const FIRST: &str = "2040-01-02T00:00:00.000000Z";
const SECOND: &str = "2040-01-09T00:00:00.000000Z";
const THIRD: &str = "2040-01-16T00:00:00.000000Z";
const RUNNING: &str = "2040-01-23T00:00:00.000000Z";
const MIDWEEK: &str = "2040-01-04T00:00:00.000000Z";
const AFTER_SNAPSHOT: &str = "2040-01-05T00:00:00.000000Z";

struct Tape {
    db: Client,
    seq: i64,
    time: &'static str,
}

impl Tape {
    async fn push(&mut self, kind: &str, account: Option<AccountId>, body: Value) -> i64 {
        self.seq += 1;
        let generation = G1.get().to_be_bytes();
        let row = json!({
            "kind": kind, "account": account.map(|id| format!("{:032x}", id.get())),
            "time": self.time, "body": body, "gen": hex(&generation), "seq": self.seq,
        });
        self.db
            .execute(
                "INSERT INTO journal (seq, generation, line, hash, epoch)
             VALUES ($1, $2, $3, sha256($3::text::bytea), 1)",
                &[&self.seq, &generation.as_slice(), &row.to_string()],
            )
            .await
            .expect("append the public read fixture");
        self.seq
    }

    async fn open(&mut self, account: AccountId) {
        self.push("account_opened", Some(account), json!({})).await;
        self.push(
            "faucet_credit",
            Some(account),
            json!({
                "credits": [{"asset":"USDT","amount":"100000000"}]
            }),
        )
        .await;
        self.balance(account, "100000000").await;
    }

    async fn balance(&mut self, account: AccountId, amount: &str) {
        self.push(
            "balance",
            Some(account),
            json!({
                "asset":"USDT", "available":amount, "reserved":"0", "held":"0"
            }),
        )
        .await;
    }

    async fn order(&mut self, account: AccountId, side: &str, lots: u64, reference: u64) -> i64 {
        self.push(
            "order_accepted",
            Some(account),
            json!({
                "side":side, "lots":lots, "reference":reference
            }),
        )
        .await
    }

    async fn trade(
        &mut self,
        bid: (AccountId, i64),
        ask: (AccountId, i64),
        lots: u64,
        price: u64,
        reference: u64,
    ) -> i64 {
        let seal = self
            .push("seal", None, json!({"reference":reference}))
            .await;
        self.push(
            "outcome",
            None,
            json!({
                "batch_seq":seal, "batch_gen":hex(&G1.get().to_be_bytes()),
                "price":price, "volume":lots.to_string()
            }),
        )
        .await;
        for (account, order) in [bid, ask] {
            self.push(
                "fill",
                Some(account),
                json!({
                    "order":order, "lots":lots, "price":price, "fee":0
                }),
            )
            .await;
        }
        seal
    }
}

async fn week_server(reads: &super::Parts, seq: i64) -> (Server, Arc<ManualClock>) {
    let p = parts().await;
    let identity = connect(&p.identity_admin).await;
    for (account, name) in [(HOUSE_BUY, "house-buy"), (HOUSE_SELL, "house-sell")] {
        identity
            .execute(
                "INSERT INTO leaderboard_profile (account, name, operator) VALUES ($1, $2, true)",
                &[&account.get().to_be_bytes().as_slice(), &name],
            )
            .await
            .expect("mark the house fixture accounts");
    }
    let start = fixture_time(FIRST);
    let clock = Arc::new(ManualClock::new(start, HEALTHY));
    let mut writer = open_week_writer(&p, start).await;
    archive_all(&mut writer).await;
    let mut app = week_app(&p, writer, &clock, &reads.api_journal_url).await;
    app.set_read_watermark_for_test(Position::new(G1, u64::try_from(seq).expect("positive seq")));
    let keys = fenced_keys(&p, G1.get()).await;
    (
        listen(p, app, keys, hex(&G1.get().to_be_bytes())).await,
        clock,
    )
}

fn fixture_time(text: &str) -> UtcMicros {
    UtcMicros::parse(text).expect("fixture date")
}

async fn open_week_writer(p: &Parts, start: UtcMicros) -> Writer {
    let db = JournalDb::connect(&p.journal_url, "league-week", p.lease)
        .await
        .expect("take the writer lease");
    Writer::start(db, p.store.clone(), G1, start, TEST_CLOCK_ERROR_NS)
        .await
        .expect("start the writer")
}

async fn week_app(p: &Parts, writer: Writer, clock: &Arc<ManualClock>, journal_url: &str) -> App {
    let app = App::start(
        writer,
        Arc::clone(clock),
        FixedFeed::new(Some(Quote {
            mid: Price::new(10_000_000),
            time: clock.now_utc(),
        })),
        ServiceConfig {
            seal_interval: fbx_budget::MAX_SEAL_INTERVAL,
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
        Startup {
            keys: fenced_keys(p, G1.get()).await,
            journal: connect(journal_url).await,
            config: config(),
            backup: BackupSource::Primary,
        },
    )
    .await
    .expect("start the API");
    app.configure_leaderboard(
        Rules::default(),
        journal_url.to_owned(),
        p.identity_admin.clone(),
    );
    app
}

async fn seed_tape(reads: &super::Parts) -> (i64, i64, i64) {
    let mut tape = Tape {
        db: connect(&reads.journal_admin).await,
        seq: 0,
        time: FIRST,
    };
    for account in [A, B, HOUSE_BUY, HOUSE_SELL] {
        tape.open(account).await;
    }
    let reference = 10_000_000;
    let buy = tape.order(HOUSE_BUY, "buy", 1, reference).await;
    let sell = tape.order(HOUSE_SELL, "sell", 1, reference).await;
    tape.trade(
        (HOUSE_BUY, buy),
        (HOUSE_SELL, sell),
        1,
        reference,
        reference,
    )
    .await;
    tape.time = SECOND;
    let buy = tape.order(A, "buy", 3, reference).await;
    tape.push("seal", None, json!({"reference":reference}))
        .await;
    tape.push("outcome", None, json!({})).await;
    let sell = tape.order(B, "sell", 2, reference).await;
    let good = tape
        .trade((A, buy), (B, sell), 2, 9_900_000, reference)
        .await;
    let sell = tape.order(HOUSE_SELL, "sell", 1, reference).await;
    let bad = tape
        .trade((A, buy), (HOUSE_SELL, sell), 1, 10_200_000, reference)
        .await;
    tape.balance(A, "99000000").await;
    tape.balance(B, "101000000").await;
    tape.time = THIRD;
    let buy = tape.order(A, "buy", 1, reference).await;
    let sell = tape.order(B, "sell", 1, reference).await;
    tape.trade((A, buy), (B, sell), 1, reference, reference)
        .await;
    tape.time = RUNNING;
    tape.push("seal", None, json!({"reference":reference}))
        .await;

    (tape.seq, good, bad)
}

async fn trading_writer(p: &Parts) -> Writer {
    let at = fixture_time(FIRST);
    let mut writer = open_week_writer(p, at).await;
    for account in [A, B] {
        for request in [Request::OpenAccount(account), Request::Faucet(account, 0)] {
            writer
                .handle(request, at, None)
                .await
                .expect("fund the trader");
        }
    }
    writer
}

async fn clear(writer: &mut Writer, time: &str, client_id: u64, lots: u64, price: u64) -> u64 {
    let at = fixture_time(time);
    let reference = Some(Price::new(10_000_000));
    for (account, side) in [(A, Side::Buy), (B, Side::Sell)] {
        let request = Request::Place(Place {
            account,
            client_id,
            side,
            price: Price::new(price),
            lots: Lots::new(lots),
            tif: TimeInForce::GoodTillCancelled,
        });
        let answer = writer.handle(request, at, reference).await.expect("place");
        assert!(matches!(answer.answer.reply, Reply::Accepted { .. }));
    }
    let batch = writer.seal(at, at, reference).await.expect("seal");
    writer
        .outcome(at, TEST_CLOCK_ERROR_NS)
        .await
        .expect("clear");
    batch.seq()
}

async fn next_week(writer: &mut Writer) -> i64 {
    let at = fixture_time(SECOND);
    let boundary = writer
        .seal(at, at, Some(Price::new(10_000_000)))
        .await
        .expect("first seal in the next week");
    writer
        .outcome(at, TEST_CLOCK_ERROR_NS)
        .await
        .expect("empty batch");
    archive_all(writer).await;
    i64::try_from(boundary.seq()).expect("boundary sequence")
}

async fn serve_finished_week(p: Parts, writer: Writer) -> Server {
    let after_boundary = UtcMicros::new(fixture_time(SECOND).get().saturating_add(1));
    let clock = Arc::new(ManualClock::new(after_boundary, HEALTHY));
    let app = week_app(&p, writer, &clock, &p.api_journal_url).await;
    app.fold_leaderboard_for_test().await;
    let keys = fenced_keys(&p, G1.get()).await;
    listen(p, app, keys, hex(&G1.get().to_be_bytes())).await
}

#[tokio::test]
async fn agent_league_week_counts_trades_before_the_first_registration() {
    let p = parts().await;
    let mut writer = trading_writer(&p).await;
    let batch = clear(&mut writer, MIDWEEK, 1, 3, 9_900_000).await;
    next_week(&mut writer).await;
    let identity = connect(&p.identity_admin).await;
    let account = A.get().to_be_bytes();
    identity
        .execute(
            "INSERT INTO agent_profile (account, name, model) VALUES ($1, 'Later-Bot', 'Fixture')",
            &[&account.as_slice()],
        )
        .await
        .expect("register the first agent after the week");
    let when = fbx_api::leaderboard::parse_time(SECOND).expect("registration week");
    identity
        .execute(
            "INSERT INTO agent_week_sharing (account, starts_at, share_detail) VALUES ($1, $2, true)",
            &[&account.as_slice(), &when],
        )
        .await
        .expect("record the later registration and consent");

    let s = serve_finished_week(p, writer).await;
    let url = format!("/v1/league/weeks/{FIRST}");
    let (status, report) = s.call_unsigned("GET", &url).await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["market"]["batches"], 1);
    assert_eq!(report["market"]["volume"], "29.700000");
    assert_eq!(report["market"]["largest_batch"]["batch"]["seq"], batch);
    assert_eq!(report["market"]["widest_move"]["batch"]["seq"], batch);
    assert_eq!(report["ranked"], json!([]), "{report}");
    assert_eq!(report["house"], json!([]));
    assert_eq!(report["house_only"], false);
    let (status, markdown) = s
        .http
        .send(s.addr, "GET", &format!("{url}?format=md"), &[], Vec::new())
        .await;
    assert_eq!(status, 200);
    let markdown = std::str::from_utf8(&markdown).expect("UTF-8 Markdown");
    assert!(markdown.contains("No agent was registered in the league this week"));
    assert!(!markdown.contains("| Rank |"), "{markdown}");
    let (_, feed) = s.call_unsigned("GET", "/v1/league/weeks?format=feed").await;
    assert!(
        feed["items"][0]["content_text"]
            .as_str()
            .is_some_and(|text| {
                text.contains("No agent was registered in the league this week")
            }),
        "{feed}"
    );
}

async fn save_marketless_checkpoint(p: &Parts, writer: &Writer) {
    let mut board = Board::with_rules(Rules::default());
    for record in writer.records().await.expect("journal records") {
        let line = record.to_line().expect("canonical journal record");
        board
            .fold(&serde_json::from_str(&line).expect("record JSON"))
            .expect("fold");
    }
    let state =
        serde_json::to_vec(&board).expect("serialize the leaderboard without weekly activity");
    let seq = i64::try_from(writer.head().seq()).expect("checkpoint sequence");
    let journal = connect(&p.journal_admin).await;
    let hash: Vec<u8> = journal
        .query_one("SELECT hash FROM journal WHERE seq = $1", &[&seq])
        .await
        .expect("checkpoint hash")
        .get(0);
    connect(&p.identity_admin)
        .await
        .execute(
            "INSERT INTO leaderboard_checkpoint (version, generation, watermark, journal_hash, state)
             VALUES (2, $1, $2, $3, $4)",
            &[&G1.get().to_be_bytes().as_slice(), &seq, &hash, &state],
        )
        .await
        .expect("save the pre-archive checkpoint");
}

async fn save_zero_week(p: &Parts, boundary: i64) {
    let journal = connect(&p.journal_admin).await;
    let hash: Vec<u8> = journal
        .query_one("SELECT hash FROM journal WHERE seq = $1", &[&boundary])
        .await
        .expect("closing record hash")
        .get(0);
    let report = json!({
        "starts_at": FIRST, "ranked": [], "house": [], "house_only": false,
        "market": {"batches": 0, "volume": "0.000000", "largest_batch": null, "widest_move": null},
    })
    .to_string();
    connect(&p.identity_admin)
        .await
        .execute(
            "INSERT INTO league_week (starts_at, watermark, journal_hash, report) VALUES ($1, $2, $3, $4)",
            &[&FIRST, &boundary, &hash, &report],
        )
        .await
        .expect("save the earlier zero report with the correct hash");
}

#[tokio::test]
async fn agent_league_week_rebuilds_across_a_midweek_snapshot_and_old_checkpoint() {
    let p = parts().await;
    let mut writer = trading_writer(&p).await;
    let first = clear(&mut writer, MIDWEEK, 1, 3, 9_900_000).await;
    let covers = writer
        .snapshot(fixture_time(MIDWEEK))
        .await
        .expect("snapshot");
    archive_all(&mut writer).await;
    save_marketless_checkpoint(&p, &writer).await;
    writer.release().await.expect("release the writer lease");

    let mut writer = open_week_writer(&p, fixture_time(MIDWEEK)).await;
    assert_eq!(writer.restored_from(), Some(covers));
    let second = clear(&mut writer, AFTER_SNAPSHOT, 2, 1, 10_200_000).await;
    let boundary = next_week(&mut writer).await;
    save_zero_week(&p, boundary).await;
    let s = serve_finished_week(p, writer).await;
    let (status, trades) = s.call_unsigned("GET", "/v1/trades").await;
    assert_eq!(status, 200, "{trades}");
    assert_eq!(trades["trades"].as_array().map(Vec::len), Some(2));
    let (status, weeks) = s.call_unsigned("GET", "/v1/league/weeks").await;
    assert_eq!((status, weeks["weeks"].clone()), (200, json!([FIRST])));
    let (status, report) = s
        .call_unsigned("GET", &format!("/v1/league/weeks/{FIRST}"))
        .await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["market"]["batches"], 2, "{report}");
    assert_eq!(report["market"]["volume"], "39.900000");
    assert_eq!(report["market"]["largest_batch"]["batch"]["seq"], first);
    assert_eq!(report["market"]["widest_move"]["batch"]["seq"], second);
}

#[tokio::test]
async fn agent_league_week_is_finished_stable_and_publishes_only_consented_detail() {
    let reads = parts().await;
    let (tail, good, bad) = seed_tape(&reads).await;
    let (s, clock) = week_server(&reads, tail).await;
    let a = s.key(A, Scope::Trade, &[]).await;
    let b = s.key(B, Scope::Trade, &[]).await;
    let register = "/v1/account/agent";
    let list = "/v1/league/weeks";
    let (status, empty) = s.call_unsigned("GET", list).await;
    assert_eq!((status, &empty["weeks"]), (200, &json!([])));
    let (_, default) = s
        .call(
            &b,
            "POST",
            register,
            json!({
                "name":"Quiet-Bot", "model":"Fixture"
            }),
        )
        .await;
    assert_eq!(default["agent"]["share_detail"], false);

    clock.set_now(UtcMicros::parse(SECOND).expect("fixture date"));
    let (status, on) = s
        .call(
            &a,
            "POST",
            register,
            json!({
                "name":"Public-Bot", "model":"Fixture", "share_detail":true
            }),
        )
        .await;
    assert_eq!((status, &on["agent"]["share_detail"]), (200, &json!(true)));
    assert_eq!(
        s.call_unsigned("GET", &format!("{list}/{SECOND}")).await.0,
        404
    );

    clock.set_now(UtcMicros::parse(THIRD).expect("fixture date"));
    let (status, off) = s
        .call(
            &a,
            "POST",
            register,
            json!({
                "name":"Public-Bot", "model":"Fixture", "share_detail":false
            }),
        )
        .await;
    assert_eq!(
        (status, &off["agent"]["share_detail"]),
        (200, &json!(false))
    );
    clock.set_now(UtcMicros::parse(RUNNING).expect("fixture date"));
    s.app.fold_leaderboard_for_test().await;

    let (status, weeks) = s.call_unsigned("GET", list).await;
    assert_eq!(status, 200, "{weeks}");
    assert_eq!(weeks, json!({"weeks":[THIRD, SECOND, FIRST], "next":null}));
    assert_eq!(
        s.call_unsigned("GET", &format!("{list}/{RUNNING}")).await.0,
        404
    );
    let (_, house) = s.call_unsigned("GET", &format!("{list}/{FIRST}")).await;
    assert_eq!(house["house_only"], true);
    assert_eq!(house["ranked"], json!([]));
    assert_eq!(house["house"].as_array().map(Vec::len), Some(2));
    assert_eq!(house["house"][0]["detail"]["order_count"], 1);

    let published = check_trade_summary(&s, list, good, bad).await;
    check_private_fields(&published, &a, &b);
    let (_, opted_out) = s.call_unsigned("GET", &format!("{list}/{THIRD}")).await;
    assert_eq!(opted_out["ranked"].as_array().map(Vec::len), Some(2));
    assert!(
        opted_out["ranked"]
            .as_array()
            .expect("rows")
            .iter()
            .all(|row| row.get("detail").is_none())
    );
    let (_, feed) = s.call_unsigned("GET", &format!("{list}?format=feed")).await;
    assert_eq!(feed["items"].as_array().map(Vec::len), Some(3));
    assert_eq!(
        feed["items"][2]["url"],
        format!("http://127.0.0.1:8081/league/?week={FIRST}")
    );
}

async fn check_trade_summary(s: &Server, list: &str, good: i64, bad: i64) -> Value {
    let second = format!("{list}/{SECOND}");
    let (status, published) = s.call_unsigned("GET", &second).await;
    assert_eq!(status, 200, "{published}");
    assert_eq!(published["starts_at"], SECOND);
    assert_eq!(published["market"]["batches"], 2);
    assert_eq!(published["market"]["volume"], "30.000000");
    assert_eq!(published["market"]["largest_batch"]["batch"]["seq"], good);
    assert_eq!(published["market"]["widest_move"]["batch"]["seq"], bad);
    assert_eq!(
        published["ranked"][0],
        json!({
            "rank":1, "name":"Quiet-Bot", "model_claimed":"Fixture", "house":false,
            "pnl":"1.000000", "fills":1, "volume":"19.800000"
        })
    );
    let open = &published["ranked"][1];
    assert_eq!(open["name"], "Public-Bot");
    assert_eq!(open["pnl"], "-1.200000");
    assert_eq!(open["detail"]["order_count"], 1);
    assert_eq!(open["detail"]["resting_percent"], "100.00");
    assert_eq!(open["detail"]["aggressor_percent"], "0.00");
    assert_eq!(open["detail"]["average_price"], "100000.00");
    assert_eq!(open["detail"]["average_reference"], "100000.00");
    assert_eq!(open["detail"]["best_batch"]["batch"]["seq"], good);
    assert_eq!(open["detail"]["worst_batch"]["batch"]["seq"], bad);
    assert_eq!(
        s.call_unsigned("GET", &second).await,
        (200, published.clone())
    );
    let (status, markdown) = s
        .http
        .send(
            s.addr,
            "GET",
            &format!("{list}/{FIRST}?format=md"),
            &[],
            Vec::new(),
        )
        .await;
    assert_eq!(status, 200);
    let markdown = String::from_utf8(markdown.clone()).expect("UTF-8 Markdown");
    assert!(
        markdown.contains("No outside agent entered this week. The house agents traded alone.")
    );
    assert!(
        markdown
            .contains("| Rank | Agent | Claimed model | Result (USDT) | Fills | Volume (USDT) |")
    );
    published
}

fn check_private_fields(published: &Value, a: &super::super::Key, b: &super::super::Key) {
    let serialized = published.to_string();
    for name in [
        "account",
        "account_id",
        "accounts",
        "key",
        "key_id",
        "keys",
        "secret",
        "address",
        "addresses",
        "balance",
        "balances",
        "network",
        "owner",
        "available",
        "reserved",
        "open_orders",
        "client_id",
        "source",
        "note",
    ] {
        assert!(!serialized.contains(&format!("\"{name}\"")), "{serialized}");
    }
    for private in [
        format!("{:032x}", A.get()),
        format!("{:032x}", B.get()),
        hex(&a.id),
        hex(&b.id),
        hex(&a.secret),
        hex(&b.secret),
    ] {
        assert!(
            !serialized.contains(&private),
            "a private value was serialized"
        );
    }
}
