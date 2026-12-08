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
