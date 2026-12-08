#![doc = "The identity database's daily counters and its feedback table: a counter takes a place only below its ceiling, once per UTC day, and feedback is stored whole and listed once."]

use fbx_api::keys::{Keys, MasterKey};
use fbx_api::sign_up::Count;
use fbx_api::support::NewFeedback;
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

#[test]
fn feedback_is_kept_for_ninety_days() {
    assert_eq!(
        fbx_budget::FEEDBACK_RETENTION,
        std::time::Duration::from_secs(90 * 86_400)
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
    let deleted = keys
        .expire_feedback(
            fbx_budget::FEEDBACK_RETENTION,
            fbx_budget::FEEDBACK_EXPIRY_BATCH,
        )
        .await
        .expect("expiry");
    assert_eq!(deleted, 1);
    assert_eq!(feedback_ids(&admin).await, vec![young, fresh]);
    assert!(!feedback_ids(&admin).await.contains(&old));
}

#[tokio::test]
async fn feedback_exactly_ninety_days_old_is_gone_and_one_minute_younger_stays() {
    let (url, _db) = database().await;
    let keys = keys(&url).await;
    let admin = connect(&url).await;
    feedback_aged(&admin, &keys, "90 days").await;
    let younger = feedback_aged(&admin, &keys, "89 days 23 hours 59 minutes").await;
    keys.expire_feedback(
        fbx_budget::FEEDBACK_RETENTION,
        fbx_budget::FEEDBACK_EXPIRY_BATCH,
    )
    .await
    .expect("expiry");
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
    keys.expire_feedback(
        fbx_budget::FEEDBACK_RETENTION,
        fbx_budget::FEEDBACK_EXPIRY_BATCH,
    )
    .await
    .expect("expiry");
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
    let first = keys
        .expire_feedback_batch(fbx_budget::FEEDBACK_RETENTION, 10)
        .await
        .expect("a batch");
    assert_eq!(
        first, 10,
        "one statement deletes the bound, not the backlog"
    );
    assert_eq!(feedback_ids(&admin).await.len(), 16);
    let rest = keys
        .expire_feedback(fbx_budget::FEEDBACK_RETENTION, 10)
        .await
        .expect("the rest");
    assert_eq!(rest, 15);
    assert_eq!(feedback_ids(&admin).await, vec![kept]);
}
