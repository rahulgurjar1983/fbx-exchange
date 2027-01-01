mod leaderboard_restart;
mod league_week;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::Value;

use super::{
    A, App, BackupSource, Client, FixedFeed, G1, HEALTHY, IDENTITY_X, Keys, ManualClock, MasterKey,
    Parts, Position, Price, Quote, Scope, Server, ServiceConfig, Sessions, Startup, archive_all,
    connect, custody_address_writer, fenced_keys, kratos_session, kratos_whoami, listen,
    now_micros, parts, session_config, time_text,
};

const ARCHIVED_WEEK: &str = "2020-01-06T00:00:00.000000Z";
const ROW_BOUND: u64 = 50_000;
const BLOCK_BOUND: u64 = 16_384;
const COOKIE: &str = "ory_kratos_session=read-journal";
static PLANS: PlanLog = PlanLog(Mutex::new(Vec::new()));

struct PlanLog(Mutex<Vec<Value>>);

impl PlanLog {
    fn take(&self) -> Vec<Value> {
        std::mem::take(&mut *self.0.lock().expect("the plan log"))
    }
}

impl log::Log for PlanLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.target() == "tokio_postgres::connection" && metadata.level() == log::Level::Info
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata())
            && let Some((_, json)) = record.args().to_string().split_once(" plan:\n")
        {
            self.0
                .lock()
                .expect("the plan log")
                .push(serde_json::from_str(json).expect("an auto_explain JSON plan"));
        }
    }

    fn flush(&self) {}
}

async fn explain_database(client: &Client) {
    let database: String = client
        .query_one("SELECT current_database()", &[])
        .await
        .expect("the test database")
        .get(0);
    let bound = fbx_budget::SESSION_BOUND.as_millis();
    client
        .batch_execute(&format!(
            "ALTER DATABASE {database} SET session_preload_libraries = 'auto_explain';
             ALTER DATABASE {database} SET auto_explain.log_min_duration = 0;
             ALTER DATABASE {database} SET auto_explain.log_level = 'notice';
             ALTER DATABASE {database} SET auto_explain.log_format = 'json';
             ALTER DATABASE {database} SET auto_explain.log_parameter_max_length = 0;
             ALTER DATABASE {database} SET auto_explain.log_analyze = on;
             ALTER DATABASE {database} SET auto_explain.log_buffers = on;
             ALTER DATABASE {database} SET auto_explain.log_timing = off;
             ALTER DATABASE {database} SET auto_explain.log_nested_statements = on;
             ALTER DATABASE {database} SET statement_timeout = '{bound}ms';
             ALTER DATABASE {database} SET lock_timeout = '{bound}ms'"
        ))
        .await
        .expect("capture the plans of every new connection to this test database");
}

async fn writer_with_address(p: &Parts) -> fbx_server::Writer {
    let mut writer = custody_address_writer(p).await;
    writer
        .request_address(A, "BTC/bitcoin-regtest")
        .expect("ask");
    writer
        .address(
            A,
            "BTC/bitcoin-regtest",
            "bcrt1qdepositaddressforaccountaaaaaaaaaa".to_owned(),
            now_micros(),
        )
        .await
        .expect("address");
    archive_all(&mut writer).await;
    writer
}

async fn start(p: Parts, journal: &Client) -> Server {
    let identity = connect(&p.identity_admin).await;
    journal
        .batch_execute("ALTER TABLE journal SET UNLOGGED")
        .await
        .expect("the throwaway fixture needs no WAL");
    explain_database(journal).await;
    explain_database(&identity).await;
    identity
        .execute(
            "INSERT INTO account (identity, account, state) VALUES ($1, decode($2, 'hex'), 'open')",
            &[&IDENTITY_X, &format!("{:032x}", A.get())],
        )
        .await
        .expect("an identity for the existing account");
    let writer = writer_with_address(&p).await;

    let sessions: Sessions = Arc::new(Mutex::new(HashMap::from([(
        COOKIE.to_owned(),
        kratos_session("read-journal", IDENTITY_X, "aal2", true, true),
    )])));
    let kratos = kratos_whoami(sessions).await;
    let mut config = session_config(&kratos, None);
    config.lookup_bound = fbx_budget::LOOKUP_BOUND;
    let now = now_micros();
    let clock = Arc::new(ManualClock::new(now, HEALTHY));
    let feed = Arc::new(FixedFeed::new(Some(Quote {
        mid: Price::new(10_000_000),
        time: now,
    })));
    let keys = Keys::new(identity, MasterKey::from_bytes([9; 32]));
    let mut app = App::start_with_recovery(
        writer,
        clock,
        feed,
        ServiceConfig {
            seal_interval: std::time::Duration::from_hours(1),
            custody_lease: fbx_budget::CUSTODY_LEASE,
        },
        Startup {
            keys: fenced_keys(&p, G1.get()).await,
            journal: connect(&p.api_journal_url).await,
            config,
            backup: BackupSource::Primary,
        },
        false,
    )
    .await
    .expect("start the real application before planting the read fixture");
    let head = app.journal_head().await.expect("the service loop started");
    assert!(
        head.seq() < 800,
        "the small writer must finish below the fixture"
    );

    let started = Instant::now();
    let inserted = journal
        .execute(include_str!("journal.sql"), &[&time_text(now)])
        .await
        .expect("bulk insert the sparse journal");
    journal
        .batch_execute("ANALYZE journal")
        .await
        .expect("fixture statistics");
    let shape = journal
        .query_one(
            "SELECT max(seq), count(*) FILTER (WHERE kind = 'outcome'), \
             count(*) FILTER (WHERE kind = 'fill') FROM journal",
            &[],
        )
        .await
        .expect("fixture shape");
    let (tail, outcomes, fills): (i64, i64, i64) = (shape.get(0), shape.get(1), shape.get(2));
    assert!(
        outcomes >= 1_000_000 && fills > 0 && fills < outcomes / 1_000,
        "fixture has {outcomes} outcomes and {fills} fills"
    );
    eprintln!(
        "large journal: inserted and analyzed {inserted} rows in {:?}",
        started.elapsed()
    );
    let identity = connect(&p.identity_admin).await;
    seed_agent_note(&identity, journal).await;
    seed_finished_week(&identity, journal, tail).await;
    drop(PLANS.take());
    app.set_read_watermark_for_test(Position::new(
        G1,
        u64::try_from(tail).expect("positive tail"),
    ));
    listen(p, app, keys, format!("{:032x}", G1.get())).await
}

async fn seed_agent_note(identity: &Client, journal: &Client) {
    identity.execute(
        "INSERT INTO agent_profile (account, name, model) VALUES ($1, 'Fixture-Agent', 'fixture')",
        &[&A.get().to_be_bytes().as_slice()],
    ).await.expect("an agent at the journal head");
    let order: i64 = journal.query_one(
        "SELECT max(seq) FROM journal WHERE kind = 'order_accepted' AND line::jsonb ->> 'account' = $1",
        &[&format!("{:032x}", A.get())],
    ).await.expect("the latest fixture order").get(0);
    identity.execute(
        "INSERT INTO agent_note (account, anchor, anchor_gen, order_note, note) VALUES ($1, $2, $3, true, 'Fixture note')",
        &[&A.get().to_be_bytes().as_slice(), &order, &format!("{:032x}", G1.get())],
    ).await.expect("an order note beside a sparse clear");
}

async fn seed_finished_week(identity: &Client, journal: &Client, tail: i64) {
    let hash: Vec<u8> = journal
        .query_one("SELECT hash FROM journal WHERE seq = $1", &[&tail])
        .await
        .expect("an acknowledged journal anchor")
        .get(0);
    let report = serde_json::json!({
        "starts_at":ARCHIVED_WEEK, "house_only":false, "house":[],
        "ranked":[{"rank":1,"name":"Fixture-Agent","model_claimed":"fixture","house":false,
            "pnl":"5.000000","fills":1,"volume":"10.000000"}],
        "market":{"batches":1,"volume":"10.000000","largest_batch":null,"widest_move":null}
    });
    identity
        .execute(
            "INSERT INTO league_week_archive (starts_at, watermark, journal_hash, report)
         VALUES ($1, $2, $3, $4)",
            &[&ARCHIVED_WEEK, &tail, &hash, &report.to_string()],
        )
        .await
        .expect("seed the saved report beside the large journal");
}

fn count(node: &Value, field: &str) -> u64 {
    node[field].as_u64().unwrap_or(0)
}

fn scan(
    node: &Value,
    parent_limit: Option<u64>,
    journal_bitmap: bool,
    query: &str,
    problems: &mut Vec<String>,
) -> (bool, u64) {
    let kind = node["Node Type"].as_str().expect("a node type");
    let journal = node["Relation Name"] == "journal";
    let estimate = count(node, "Plan Rows");
    let bounded_seek = matches!(kind, "Index Scan" | "Index Only Scan")
        && (!node["Index Cond"].is_null() || node["Filter"].is_null());
    let estimated = if bounded_seek {
        estimate.min(parent_limit.unwrap_or(u64::MAX))
    } else {
        estimate
    };
    if journal && kind == "Seq Scan" {
        problems.push(format!(
            "journal Seq Scan estimates {estimated} rows in {query}"
        ));
    } else if (journal || (journal_bitmap && kind.starts_with("Bitmap"))) && estimated > ROW_BOUND {
        problems.push(format!("{kind} estimates {estimated} rows in {query}"));
    }

    let mut found = journal;
    let mut visited = if journal {
        (count(node, "Actual Rows")
            + count(node, "Rows Removed by Filter")
            + count(node, "Rows Removed by Index Recheck"))
            * count(node, "Actual Loops")
    } else {
        0
    };
    if let Some(children) = node["Plans"].as_array() {
        for child in children {
            let (child_reads, child_rows) = scan(
                child,
                (kind == "Limit").then_some(estimate),
                journal_bitmap || (journal && kind == "Bitmap Heap Scan"),
                query,
                problems,
            );
            found |= child_reads;
            visited += child_rows;
        }
    }
    (found, visited)
}

fn check_plans(
    plans: &[Value],
    require_journal: bool,
    per_statement: bool,
) -> Result<(usize, u64, u64), String> {
    let mut problems = Vec::new();
    let (mut statements, mut rows, mut blocks) = (0, 0, 0);
    for explained in plans {
        let node = &explained["Plan"];
        let query = explained["Query Text"].as_str().expect("the explained SQL");
        let (journal, visited) = scan(node, None, false, query, &mut problems);
        if journal {
            let touched = count(node, "Shared Hit Blocks") + count(node, "Shared Read Blocks");
            statements += 1;
            rows += visited;
            blocks += touched;
            if per_statement && (visited > ROW_BOUND || touched > BLOCK_BOUND) {
                problems.push(format!(
                    "one statement visited {visited} journal rows and touched {touched} shared blocks (bounds {ROW_BOUND} rows and {BLOCK_BOUND} blocks): {query}"
                ));
            }
        }
    }
    if require_journal && statements == 0 {
        problems.push("no journal statement ran".to_owned());
    }
    if !per_statement && (rows > ROW_BOUND || blocks > BLOCK_BOUND) {
        problems.push(format!(
            "{statements} statements visited {rows} journal rows and touched {blocks} shared blocks (bounds {ROW_BOUND} rows and {BLOCK_BOUND} blocks)"
        ));
    }
    if problems.is_empty() {
        Ok((statements, rows, blocks))
    } else {
        Err(problems.join("\n"))
    }
}

async fn paired_profit_not_counted(journal: &Client) -> String {
    let paired: i64 = journal
        .query_one(
            "SELECT count(*) FROM journal WHERE kind = 'fill' AND (line::jsonb ->> 'account') = $1",
            &[&format!("{:032x}", A.get())],
        )
        .await
        .expect("count the fixture's paired fills")
        .get(0);
    format!("0.{paired:06}")
}

#[tokio::test]
async fn every_read_stays_bounded_on_a_large_journal() {
    log::set_logger(&PLANS).expect("capture PostgreSQL notices");
    log::set_max_level(log::LevelFilter::Info);
    let parts = parts().await;
    let journal = connect(&parts.journal_admin).await;
    let s = start(parts, &journal).await;
    let key = s.key(A, Scope::Read, &[]).await;
    let not_counted = paired_profit_not_counted(&journal).await;
    let mut problems = Vec::new();
    let mut seen: Vec<Value> = Vec::new();

    for line in include_str!("routes.tsv").lines() {
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        let &[path, auth, query, reads, nonempty] = fields.as_slice() else {
            panic!("invalid route case: {line}");
        };
        let base = path.replace("{week}", ARCHIVED_WEEK);
        let target = if query == "-" {
            base
        } else {
            format!("{base}?{}", query.replace("{gen}", &s.generation))
        };
        if path == "/v1/leaderboard" {
            s.app.fold_leaderboard_for_test().await;
        }
        let background = PLANS.take();
        seen.extend(background.iter().cloned());
        let answer = async {
            match auth {
                "public" => {
                    let (status, body) = s.http.send(s.addr, "GET", &target, &[], Vec::new()).await;
                    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
                }
                "key" => s.call(&key, "GET", &target, Value::Null).await,
                "cookie" => {
                    let (status, body, _) = s
                        .with_cookie(COOKIE, "GET", &target, &[], &Value::Null)
                        .await;
                    (status, body)
                }
                _ => panic!("invalid authentication in {line}"),
            }
        };
        let started = Instant::now();
        let result = tokio::time::timeout(fbx_budget::SESSION_BOUND, answer).await;
        let elapsed = started.elapsed();
        let leaderboard = path.starts_with("/v1/leaderboard");
        let mut plans = PLANS.take();
        seen.extend(plans.iter().cloned());
        if leaderboard {
            plans = seen.clone();
        }
        let plan_result = check_plans(&plans, reads == "journal", leaderboard);

        match result {
            Ok((200, body)) => {
                if nonempty != "-" && body[nonempty].as_array().is_none_or(Vec::is_empty) {
                    problems.push(format!("GET {target} returned no {nonempty}: {body}"));
                }
                if path == "/v1/agents/notes" && body["notes"][0]["filled"] != true {
                    problems.push(format!(
                        "GET {target} did not find the annotated fill: {body}"
                    ));
                }
                if path == "/v1/leaderboard" && !body["challenge"]["last_week"]["top"].is_array() {
                    problems.push(format!("GET {target} returned no last week: {body}"));
                }
                if path == "/v1/ticker"
                    && (body["day"]["batches"] != 12
                        || body["day"]["volume_lots"] != "12"
                        || body["day"]["volume_microusdt"] != "120000000"
                        || body["day"]["previous_price"] != 10_000_000)
                {
                    problems.push(format!(
                        "GET {target} did not count the rolling day and its prior close: {body}"
                    ));
                }
                if path == "/v1/leaderboard/me" && body["not_counted"] != not_counted.as_str() {
                    problems.push(format!(
                        "GET {target} did not exclude the paired fills: {body}"
                    ));
                }
                eprintln!("GET {target}: HTTP 200 in {elapsed:?}");
            }
            Ok((status, body)) => problems.push(format!(
                "GET {target}: HTTP {status} in {elapsed:?}: {body}"
            )),
            Err(_) => problems.push(format!(
                "GET {target} exceeded the server statement timeout"
            )),
        }
        match plan_result {
            Ok((statements, rows, blocks)) => eprintln!(
                "GET {target}: {statements} journal statements, {rows} rows, {blocks} shared blocks"
            ),
            Err(err) => problems.push(format!("GET {target}: {err}")),
        }
    }
    s.app.shutdown().await.expect("release the fixture writer");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
