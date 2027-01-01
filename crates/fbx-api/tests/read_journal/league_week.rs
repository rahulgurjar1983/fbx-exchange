use std::sync::Arc;

use fbx_core::AccountId;
use serde_json::{Value, json};

use super::super::{
    A, App, B, BackupSource, Client, FixedFeed, G1, HEALTHY, JournalDb, ManualClock, Position,
    Price, Quote, Scope, Server, ServiceConfig, Startup, TEST_CLOCK_ERROR_NS, UtcMicros, Writer,
    archive_all, config, connect, fenced_keys, hex, listen, parts,
};

const HOUSE_BUY: AccountId = AccountId::new(3);
const HOUSE_SELL: AccountId = AccountId::new(4);
const FIRST: &str = "2040-01-02T00:00:00.000000Z";
const SECOND: &str = "2040-01-09T00:00:00.000000Z";
const THIRD: &str = "2040-01-16T00:00:00.000000Z";
const RUNNING: &str = "2040-01-23T00:00:00.000000Z";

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
        buy: (AccountId, i64),
        sell: (AccountId, i64),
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
        for (account, order) in [buy, sell] {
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
    let start = UtcMicros::parse(FIRST).expect("fixture date");
    let clock = Arc::new(ManualClock::new(start, HEALTHY));
    let db = JournalDb::connect(&p.journal_url, "league-week", p.lease)
        .await
        .expect("take the writer lease");
    let mut writer = Writer::start(db, p.store.clone(), G1, start, TEST_CLOCK_ERROR_NS)
        .await
        .expect("start the writer");
    archive_all(&mut writer).await;
    let mut app = App::start(
        writer,
        Arc::clone(&clock),
        FixedFeed::new(Some(Quote {
            mid: Price::new(10_000_000),
            time: start,
        })),
        ServiceConfig {
            seal_interval: fbx_budget::MAX_SEAL_INTERVAL,
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
        Startup {
            keys: fenced_keys(&p, G1.get()).await,
            journal: connect(&reads.api_journal_url).await,
            config: config(),
            backup: BackupSource::Primary,
        },
    )
    .await
    .expect("start the API");
    app.configure_leaderboard(
        fbx_api::leaderboard::Rules::default(),
        reads.api_journal_url.clone(),
        p.identity_admin.clone(),
    );
    app.set_read_watermark_for_test(Position::new(G1, u64::try_from(seq).expect("positive seq")));
    let keys = fenced_keys(&p, G1.get()).await;
    (
        listen(p, app, keys, hex(&G1.get().to_be_bytes())).await,
        clock,
    )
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
    let markdown = String::from_utf8(markdown.to_vec()).expect("UTF-8 Markdown");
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
