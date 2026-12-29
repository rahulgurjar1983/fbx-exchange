#![doc = "The identity database's daily counters and its feedback table: a counter takes a place only below its ceiling, once per UTC day, feedback is stored whole and listed once, and feedback past 90 days is deleted on a connection of its own."]

use std::sync::Arc;

use fbx_api::keys::{Keys, MasterKey};
use fbx_api::sign_up::Count;
use fbx_api::support::{
    ExpiryFailed, FeedbackExpiry, NewFeedback, NewPageError, code_ok, expire_feedback,
    feedback_expiry,
};
use fbx_api::{ClockHealth, ManualClock};
use fbx_journal::UtcMicros;
use fbx_test_db::Dropped;
use tokio_postgres::{Client, NoTls};

const IDENTITY: &str = "0e0db065-4e6d-4b0a-a26e-2d9d9eac20ca";

async fn connect(url: &str) -> Client {
    let (client, connection) = tokio_postgres::connect(url, NoTls).await.expect("connect");
    tokio::spawn(connection);
    client
}

async fn database() -> (String, Dropped) {
    let base = std::env::var("FBX_TEST_DATABASE_URL").expect("test database URL");
    let root = connect(&base).await;
    let name = format!("fbx_support_{:016x}", rand::random::<u64>());
    root.batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .expect("database");
    let (prefix, _) = base.rsplit_once('/').expect("database URL");
    let url = format!("{prefix}/{name}");
    Keys::install(&mut connect(&url).await)
        .await
        .expect("migrations");
    (url, Dropped::new(&base, &name))
}

async fn keys(url: &str) -> Keys {
    Keys::new(connect(url).await, MasterKey::from_bytes([1; 32]))
}

#[tokio::test]
async fn a_daily_counter_takes_places_only_below_its_ceiling_and_a_given_back_place_is_free_again()
{
    let (url, _db) = database().await;
    let keys = keys(&url).await;
    assert!(
        keys.take_daily(Count::Registrations, 2)
            .await
            .expect("take")
    );
    assert!(
        keys.take_daily(Count::Registrations, 2)
            .await
            .expect("take")
    );
    assert!(
        !keys
            .take_daily(Count::Registrations, 2)
            .await
            .expect("take"),
        "a third place under a ceiling of two"
    );
    assert!(
        keys.take_daily(Count::Faucet, 2).await.expect("take"),
        "another count has its own places"
    );
    keys.give_back_daily(Count::Registrations)
        .await
        .expect("give back");
    assert!(
        keys.take_daily(Count::Registrations, 2)
            .await
            .expect("take")
    );
    assert!(
        !keys
            .take_daily(Count::Registrations, 2)
            .await
            .expect("take")
    );
}

#[tokio::test]
async fn a_daily_counter_starts_again_on_the_next_utc_day_and_never_goes_below_zero() {
    let (url, _db) = database().await;
    let keys = keys(&url).await;
    let admin = connect(&url).await;
    assert!(keys.take_daily(Count::Emails, 1).await.expect("take"));
    assert!(!keys.take_daily(Count::Emails, 1).await.expect("take"));
    admin
        .execute("UPDATE daily_count SET day = day - 1", &[])
        .await
        .expect("yesterday");
    assert!(
        keys.take_daily(Count::Emails, 1).await.expect("take"),
        "the next day's counter starts at zero"
    );
    for _ in 0..3 {
        keys.give_back_daily(Count::Emails)
            .await
            .expect("give back");
    }
    let held: i32 = admin
        .query_one("SELECT min(n) FROM daily_count WHERE kind = 'emails'", &[])
        .await
        .expect("a count")
        .get(0);
    assert_eq!(held, 0);
}

#[tokio::test]
async fn two_takes_at_once_never_go_over_the_ceiling() {
    let (url, _db) = database().await;
    let keys = std::sync::Arc::new(keys(&url).await);
    let mut tasks = Vec::new();
    for _ in 0..12 {
        let keys = std::sync::Arc::clone(&keys);
        tasks.push(tokio::spawn(async move {
            keys.take_daily(Count::Faucet, 5).await.expect("take")
        }));
    }
    let mut taken = 0;
    for task in tasks {
        if task.await.expect("task") {
            taken += 1;
        }
    }
    assert_eq!(taken, 5);
}

#[tokio::test]
async fn feedback_is_stored_whole_with_its_account_and_listed_once_as_new() {
    let (url, _db) = database().await;
    let keys = keys(&url).await;
    let (account, _) = keys.account_for(IDENTITY).await.expect("an account");
    keys.add_feedback(&NewFeedback {
        identity: Some(IDENTITY),
        view: "account",
        agent: "Browser/1.0",
        message: "first line\nsecond line",
        may_reply: true,
    })
    .await
    .expect("stored");
    keys.add_feedback(&NewFeedback {
        identity: None,
        view: "sign-in",
        agent: "Other/2.0",
        message: "from a visitor",
        may_reply: false,
    })
    .await
    .expect("stored");
    let new = keys.feedback(true).await.expect("new feedback");
    assert_eq!(new.len(), 2);
    assert_eq!(new[0].message, "first line\nsecond line");
    assert_eq!(new[0].identity.as_deref(), Some(IDENTITY));
    assert_eq!(
        new[0].account.as_deref(),
        Some(format!("{:032x}", account.get()).as_str())
    );
    assert!(new[0].may_reply);
    assert_eq!(
        (new[0].view.as_str(), new[0].agent.as_str()),
        ("account", "Browser/1.0")
    );
    assert_eq!(new[1].identity, None);
    assert_eq!(new[1].account, None);
    assert!(!new[1].may_reply);
    assert!(new[0].received_at.ends_with('Z'), "{}", new[0].received_at);
    assert!(
        keys.feedback(true).await.expect("new feedback").is_empty(),
        "what was listed as new is not new again"
    );
    assert_eq!(
        keys.feedback(false).await.expect("all feedback").len(),
        2,
        "everything stays stored"
    );
}

async fn feedback_aged(admin: &Client, keys: &Keys, age: &str) -> i64 {
    let id = keys
        .add_feedback(&NewFeedback {
            identity: None,
            view: "account",
            agent: "Browser/1.0",
            message: "a message",
            may_reply: false,
        })
        .await
        .expect("stored");
    admin
        .execute(
            &format!("UPDATE feedback SET received_at = now() - interval '{age}' WHERE id = $1"),
            &[&id],
        )
        .await
        .expect("aged");
    id
}

async fn feedback_ids(admin: &Client) -> Vec<i64> {
    admin
        .query("SELECT id FROM feedback ORDER BY id", &[])
        .await
        .expect("ids")
        .iter()
        .map(|r| r.get(0))
        .collect()
}

async fn expiry(url: &str) -> FeedbackExpiry {
    FeedbackExpiry::connect(url)
        .await
        .expect("a connection of its own")
}

async fn expired(url: &str) -> u64 {
    expiry(url)
        .await
        .run(
            fbx_budget::FEEDBACK_RETENTION,
            fbx_budget::FEEDBACK_EXPIRY_BATCH,
        )
        .await
        .expect("expiry")
}

async fn locked_feedback(url: &str) -> Client {
    let holder = connect(url).await;
    holder
        .batch_execute("BEGIN; LOCK TABLE feedback IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("the feedback table is locked");
    holder
}

async fn waiting_on_feedback(admin: &Client) {
    for _ in 0..100 {
        let waiting: i64 = admin
            .query_one(
                "SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation \
                 WHERE c.relname = 'feedback' AND NOT l.granted",
                &[],
            )
            .await
            .expect("the locks")
            .get(0);
        if waiting > 0 {
            return;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls every 20 ms until the expiry waits on the feedback table's lock"
        )]
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the expiry never waited on the feedback table");
}

fn line_sink() -> (
    impl Fn(&str) + Send + Sync + 'static,
    tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    let (sent, lines) = tokio::sync::mpsc::unbounded_channel();
    (
        move |line: &str| {
            let _ = sent.send(line.to_owned());
        },
        lines,
    )
}

async fn next_line(lines: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> String {
    tokio::time::timeout(std::time::Duration::from_secs(20), lines.recv())
        .await
        .expect("an expiry line within 20 s")
        .expect("a line")
}

const HEALTHY: ClockHealth = ClockHealth {
    offset_ns: 0,
    error_ns: 1_000,
    synced: true,
};

#[test]
fn feedback_is_kept_for_ninety_days() {
    assert_eq!(
        fbx_budget::FEEDBACK_RETENTION,
        std::time::Duration::from_hours(90 * 24)
    );
}

#[tokio::test]
async fn feedback_older_than_ninety_days_is_gone_after_the_expiry_run_and_younger_stays() {
    let (url, _db) = database().await;
    let keys = keys(&url).await;
    let admin = connect(&url).await;
    let old = feedback_aged(&admin, &keys, "91 days").await;
    let young = feedback_aged(&admin, &keys, "89 days").await;
    let fresh = feedback_aged(&admin, &keys, "0 seconds").await;
    assert_eq!(expired(&url).await, 1);
    assert_eq!(feedback_ids(&admin).await, vec![young, fresh]);
    assert!(!feedback_ids(&admin).await.contains(&old));
}

#[tokio::test]
async fn feedback_just_past_ninety_days_is_gone_and_one_minute_younger_stays() {
    let (url, _db) = database().await;
    let keys = keys(&url).await;
    let admin = connect(&url).await;
    feedback_aged(&admin, &keys, "90 days").await;
    let younger = feedback_aged(&admin, &keys, "89 days 23 hours 59 minutes").await;
    expired(&url).await;
    assert_eq!(feedback_ids(&admin).await, vec![younger]);
}

#[tokio::test]
async fn feedback_that_was_listed_is_deleted_at_the_same_age_as_feedback_never_read() {
    let (url, _db) = database().await;
    let keys = keys(&url).await;
    let admin = connect(&url).await;
    feedback_aged(&admin, &keys, "100 days").await;
    keys.feedback(true).await.expect("listed");
    feedback_aged(&admin, &keys, "100 days").await;
    expired(&url).await;
    assert!(feedback_ids(&admin).await.is_empty());
}

#[tokio::test]
async fn an_expiry_statement_deletes_at_most_one_batch_and_a_backlog_goes_across_batches() {
    let (url, _db) = database().await;
    let keys = keys(&url).await;
    let admin = connect(&url).await;
    for _ in 0..25 {
        feedback_aged(&admin, &keys, "120 days").await;
    }
    let kept = feedback_aged(&admin, &keys, "1 day").await;
    let expiry = expiry(&url).await;
    let first = expiry
        .batch(fbx_budget::FEEDBACK_RETENTION, 10)
        .await
        .expect("a batch");
    assert_eq!(
        first, 10,
        "one statement deletes the bound, not the backlog"
    );
    assert_eq!(feedback_ids(&admin).await.len(), 16);
    let rest = expiry
        .run(fbx_budget::FEEDBACK_RETENTION, 10)
        .await
        .expect("the rest");
    assert_eq!(rest, 15);
    assert_eq!(feedback_ids(&admin).await, vec![kept]);
}

#[tokio::test]
async fn an_expiry_behind_a_locked_feedback_table_fails_within_its_bound_and_key_lookups_still_answer()
 {
    let (url, _db) = database().await;
    let keys = keys(&url).await;
    let admin = connect(&url).await;
    feedback_aged(&admin, &keys, "91 days").await;
    let holder = locked_feedback(&url).await;
    let run_url = url.clone();
    let run = tokio::spawn(async move {
        let began = std::time::Instant::now();
        let ran = expire_feedback(&run_url).await;
        (ran, began.elapsed())
    });
    waiting_on_feedback(&admin).await;
    let began = std::time::Instant::now();
    let found = keys.find([7; 16]).await;
    let took = began.elapsed();
    assert!(matches!(found, Ok(None)), "the lookup answers: {found:?}");
    assert!(
        took < fbx_budget::LOOKUP_BOUND,
        "a key lookup answers within its bound while the expiry waits on the lock: {took:?}"
    );
    let (ran, took) = run.await.expect("the run");
    assert_eq!(
        ran,
        Err(ExpiryFailed::Sqlstate("55P03".to_owned())),
        "the expiry gives up on the lock with its SQLSTATE"
    );
    assert!(
        took >= fbx_budget::FEEDBACK_EXPIRY_BOUND && took < fbx_budget::FEEDBACK_EXPIRY_WAIT,
        "the run fails at its lock bound, not later: {took:?}"
    );
    holder.batch_execute("ROLLBACK").await.expect("released");
    assert_eq!(feedback_ids(&admin).await.len(), 1, "nothing was deleted");
}

#[tokio::test]
async fn a_failed_expiry_run_is_logged_with_its_code_and_the_next_interval_deletes() {
    let (url, _db) = database().await;
    let keys = keys(&url).await;
    let admin = connect(&url).await;
    feedback_aged(&admin, &keys, "91 days").await;
    let young = feedback_aged(&admin, &keys, "1 day").await;
    let holder = locked_feedback(&url).await;
    let clock = Arc::new(ManualClock::new(UtcMicros::new(1), HEALTHY));
    let (report, mut lines) = line_sink();
    let task = tokio::spawn(feedback_expiry(url.clone(), Arc::clone(&clock), report));
    assert_eq!(
        next_line(&mut lines).await,
        "feedback expiry: failed: SQLSTATE 55P03",
        "a run at start that cannot take the lock says why, as a code"
    );
    holder.batch_execute("ROLLBACK").await.expect("released");
    clock.advance(
        fbx_budget::FEEDBACK_EXPIRY_EVERY
            .checked_sub(std::time::Duration::from_millis(1))
            .expect("a millisecond before the next run"),
    );
    let early = tokio::time::timeout(std::time::Duration::from_millis(500), lines.recv()).await;
    assert!(early.is_err(), "no run before the interval: {early:?}");
    assert_eq!(feedback_ids(&admin).await.len(), 2, "nothing deleted early");
    clock.advance(std::time::Duration::from_millis(1));
    assert_eq!(next_line(&mut lines).await, "feedback expiry: 1 deleted");
    assert_eq!(feedback_ids(&admin).await, vec![young]);
    assert!(!task.is_finished(), "the task goes on");
}

#[tokio::test]
async fn an_expiry_run_that_cannot_connect_is_logged_and_tried_again_at_the_next_interval() {
    let base = std::env::var("FBX_TEST_DATABASE_URL").expect("test database URL");
    let (prefix, _) = base.rsplit_once('/').expect("database URL");
    let missing = format!("{prefix}/fbx_missing_{:016x}", rand::random::<u64>());
    let clock = Arc::new(ManualClock::new(UtcMicros::new(1), HEALTHY));
    let (report, mut lines) = line_sink();
    let task = tokio::spawn(feedback_expiry(missing, Arc::clone(&clock), report));
    let refused = "feedback expiry: failed: SQLSTATE 3D000";
    assert_eq!(next_line(&mut lines).await, refused);
    clock.advance(fbx_budget::FEEDBACK_EXPIRY_EVERY);
    assert_eq!(next_line(&mut lines).await, refused, "tried again");
    assert!(!task.is_finished(), "the task goes on");
}

#[tokio::test]
async fn page_errors_are_stored_with_their_view_status_code_identity_and_message() {
    let (url, _db) = database().await;
    let keys = keys(&url).await;
    let admin = connect(&url).await;
    let first = keys
        .add_page_error(&NewPageError {
            identity: Some(IDENTITY),
            view: "trade",
            status: Some(503),
            code: Some("unavailable"),
            message: "TypeError: boom",
        })
        .await
        .expect("stored");
    let second = keys
        .add_page_error(&NewPageError {
            identity: None,
            view: "sign-in",
            status: None,
            code: None,
            message: "Error: bad",
        })
        .await
        .expect("stored");
    assert_eq!((first, second), (1, 2));
    let rows = admin
        .query(
            "SELECT view, status, code, identity, message FROM page_error ORDER BY id",
            &[],
        )
        .await
        .expect("rows");
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (
            rows[0].get::<_, String>(0),
            rows[0].get::<_, Option<i32>>(1),
            rows[0].get::<_, Option<String>>(2),
            rows[0].get::<_, Option<String>>(3),
            rows[0].get::<_, String>(4),
        ),
        (
            "trade".to_owned(),
            Some(503),
            Some("unavailable".to_owned()),
            Some(IDENTITY.to_owned()),
            "TypeError: boom".to_owned()
        )
    );
    assert_eq!(
        (
            rows[1].get::<_, String>(0),
            rows[1].get::<_, Option<i32>>(1),
            rows[1].get::<_, Option<String>>(2),
            rows[1].get::<_, Option<String>>(3),
            rows[1].get::<_, String>(4),
        ),
        (
            "sign-in".to_owned(),
            None,
            None,
            None,
            "Error: bad".to_owned()
        )
    );
}

#[test]
fn a_page_error_code_is_lower_case_letters_digits_and_underscore_at_most_64() {
    for good in ["unavailable", "book_full", "rate", "a1_2"] {
        assert!(code_ok(good), "{good}");
    }
    let long = "x".repeat(65);
    for bad in ["", "Rate", "book full", "a-b", long.as_str()] {
        assert!(!code_ok(bad), "{bad}");
    }
}
