#![doc = "Key fence transaction ordering."]

use fbx_api::keys::Scope;
use fbx_api::keys::{Fence, FencePoint, Keys, MasterKey};
use fbx_core::AccountId;
use fbx_test_db::Dropped;
use std::sync::Arc;
use tokio::sync::Notify;
use tokio_postgres::{Client, NoTls};

async fn connect(url: &str) -> Client {
    let (client, connection) = tokio_postgres::connect(url, NoTls).await.expect("connect");
    tokio::spawn(connection);
    client
}

async fn database() -> (String, Dropped) {
    let base = std::env::var("FBX_TEST_DATABASE_URL").expect("test database URL");
    let root = connect(&base).await;
    let name = format!("fbx_fence_{:016x}", rand::random::<u64>());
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

#[tokio::test]
async fn mutation_paused_before_fence_fails_after_advance_and_new_holder_succeeds() {
    let (url, _db) = database().await;
    let old = Fence {
        generation: 1,
        epoch: 1,
    };
    let new = Fence {
        generation: 1,
        epoch: 2,
    };
    let entered = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let hook = {
        let (entered, resume) = (Arc::clone(&entered), Arc::clone(&resume));
        Arc::new(
            move |point| -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
                let (entered, resume) = (Arc::clone(&entered), Arc::clone(&resume));
                Box::pin(async move {
                    if point == FencePoint::Before {
                        entered.notify_one();
                        resume.notified().await;
                    }
                })
            },
        )
    };
    let stale = Keys::with_fence_hook(
        connect(&url).await,
        MasterKey::from_bytes([1; 32]),
        old,
        hook,
    );
    stale.advance_fence().await.expect("initial fence");
    let current = Keys::with_fence(connect(&url).await, MasterKey::from_bytes([1; 32]), new);
    let mutation =
        tokio::spawn(async move { stale.create(AccountId::new(1), Scope::Read, &[]).await });
    entered.notified().await;
    current.advance_fence().await.expect("advance");
    resume.notify_one();
    assert!(
        mutation
            .await
            .expect("task")
            .expect_err("stale")
            .is_stopped()
    );
    assert!(
        current
            .list(AccountId::new(1))
            .await
            .expect("list")
            .is_empty()
    );
    current
        .create(AccountId::new(1), Scope::Read, &[])
        .await
        .expect("new holder");
    assert_eq!(
        current.list(AccountId::new(1)).await.expect("list").len(),
        1
    );
}

#[tokio::test]
async fn mutation_holding_fence_lock_commits_before_advance() {
    let (url, _db) = database().await;
    let old = Fence {
        generation: 1,
        epoch: 1,
    };
    let new = Fence {
        generation: 1,
        epoch: 2,
    };
    let entered = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let hook = {
        let (entered, resume) = (Arc::clone(&entered), Arc::clone(&resume));
        Arc::new(
            move |point| -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
                let (entered, resume) = (Arc::clone(&entered), Arc::clone(&resume));
                Box::pin(async move {
                    if point == FencePoint::Locked {
                        entered.notify_one();
                        resume.notified().await;
                    }
                })
            },
        )
    };
    let holder = Keys::with_fence_hook(
        connect(&url).await,
        MasterKey::from_bytes([1; 32]),
        old,
        hook,
    );
    holder.advance_fence().await.expect("initial fence");
    let current = Keys::with_fence(connect(&url).await, MasterKey::from_bytes([1; 32]), new);
    let mutation =
        tokio::spawn(async move { holder.create(AccountId::new(1), Scope::Read, &[]).await });
    entered.notified().await;
    let advance = tokio::spawn(async move {
        current.advance_fence().await.expect("advance");
        current
    });
    let observer = connect(&url).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let row = observer.query_one(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() \
                 AND query LIKE 'UPDATE key_fence SET%' AND wait_event_type = 'Lock')",
                &[],
            ).await.expect("observe advance");
            if row.get::<_, bool>(0) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("advance waits for fence lock");
    assert!(!advance.is_finished());
    resume.notify_one();
    mutation.await.expect("task").expect("commit");
    let current = advance.await.expect("task");
    assert_eq!(
        current.list(AccountId::new(1)).await.expect("list").len(),
        1
    );
}

#[tokio::test]
async fn a_fence_never_moves_back_to_an_older_lease() {
    let (url, _db) = database().await;
    let master = || MasterKey::from_bytes([7; 32]);
    let newer = Keys::with_fence(
        connect(&url).await,
        master(),
        Fence {
            generation: 1,
            epoch: 5,
        },
    );
    newer
        .advance_fence()
        .await
        .expect("the newer lease takes the fence");
    let older = Keys::with_fence(
        connect(&url).await,
        master(),
        Fence {
            generation: 1,
            epoch: 4,
        },
    );
    let refused = older
        .advance_fence()
        .await
        .expect_err("an older lease cannot take the fence back");
    assert!(refused.is_stopped(), "{refused}");
    newer
        .advance_fence()
        .await
        .expect("the holder advancing again is a no-op");
    let row = connect(&url)
        .await
        .query_one("SELECT epoch FROM key_fence", &[])
        .await
        .expect("the fence");
    assert_eq!(
        row.get::<_, i64>(0),
        5,
        "the fence stays at the newer lease"
    );
}
