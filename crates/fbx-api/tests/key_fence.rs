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

#[tokio::test]
async fn withdraw_keys_have_ip_ranges() {
    use fbx_api::keys::{KeyError, Permissions};
    let (url, _db) = database().await;
    let keys = Keys::new(connect(&url).await, MasterKey::from_bytes([1; 32]));
    let account = AccountId::new(1);
    let withdraw = Permissions::new(&["withdraw"]).expect("permissions");
    assert_eq!(
        keys.create(account, withdraw, &[]).await,
        Err(KeyError::WithdrawNeedsRange)
    );
    let range = "192.0.2.0/24".parse().expect("range");
    let (id, _) = keys
        .create(account, withdraw, &[range])
        .await
        .expect("create");
    assert_eq!(
        keys.change_permissions(id, account, withdraw, &[]).await,
        Err(KeyError::WithdrawNeedsRange)
    );
    assert_eq!(
        keys.find(id).await.expect("find").expect("key").ranges,
        vec![range]
    );
    let (read_id, _) = keys
        .create(account, Scope::Read, &[])
        .await
        .expect("read key");
    assert_eq!(
        keys.change_permissions(read_id, account, withdraw, &[])
            .await,
        Err(KeyError::WithdrawNeedsRange)
    );
}

#[tokio::test]
async fn only_the_owner_changes_a_keys_permissions() {
    use fbx_api::keys::Permissions;
    let (url, _db) = database().await;
    let keys = Keys::new(connect(&url).await, MasterKey::from_bytes([1; 32]));
    let owner = AccountId::new(1);
    let (id, _) = keys.create(owner, Scope::Read, &[]).await.expect("create");
    let trade = Permissions::new(&["trade"]).expect("permissions");
    assert!(
        !keys
            .change_permissions(id, AccountId::new(2), trade, &[])
            .await
            .expect("change")
    );
    assert_eq!(
        keys.find(id).await.expect("find").expect("key").permissions,
        Permissions::new(&["read"]).expect("read")
    );
    assert!(
        keys.change_permissions(id, owner, trade, &[])
            .await
            .expect("change")
    );
    assert_eq!(
        keys.find(id).await.expect("find").expect("key").permissions,
        trade
    );
}

#[tokio::test]
async fn a_revoked_keys_permissions_cannot_change() {
    use fbx_api::keys::Permissions;
    let (url, _db) = database().await;
    let keys = Keys::new(connect(&url).await, MasterKey::from_bytes([1; 32]));
    let account = AccountId::new(1);
    let (id, _) = keys
        .create(account, Scope::Read, &[])
        .await
        .expect("create");
    assert!(keys.revoke(id).await.expect("revoke"));
    assert!(
        !keys
            .change_permissions(
                id,
                account,
                Permissions::new(&["trade"]).expect("permissions"),
                &[]
            )
            .await
            .expect("change")
    );
    assert_eq!(
        keys.find(id).await.expect("find").expect("key").permissions,
        Permissions::new(&["read"]).expect("read")
    );
}

#[tokio::test]
async fn a_production_key_needs_an_operation_id() {
    let (url, _db) = database().await;
    let client = connect(&url).await;
    let keys = Keys::new(connect(&url).await, MasterKey::from_bytes([1; 32]));
    let (id, _) = keys
        .create(AccountId::new(1), Scope::Read, &[])
        .await
        .expect("create");
    let error = client
        .execute(
            "UPDATE api_key SET origin = 'production', creation_permissions = permissions, \
             creation_ranges = ranges WHERE id = $1",
            &[&id.as_slice()],
        )
        .await
        .expect_err("operation id required");
    assert_eq!(
        error.code(),
        Some(&tokio_postgres::error::SqlState::CHECK_VIOLATION)
    );
    client
        .execute(
            "UPDATE api_key SET origin = 'production', operation_id = $2, \
             creation_permissions = permissions, creation_ranges = ranges WHERE id = $1",
            &[&id.as_slice(), &[2_u8; 16].as_slice()],
        )
        .await
        .expect("operation id accepted");
}

#[test]
fn permissions_are_sorted_include_read_and_reject_unknown_names() {
    use fbx_api::keys::{KeyError, Permissions};
    let permissions = Permissions::new(&["withdraw", "trade", "withdraw"]).expect("permissions");
    assert_eq!(permissions.names(), &["read", "trade", "withdraw"]);
    assert_eq!(Permissions::new(&[]).expect("read").names(), &["read"]);
    assert_eq!(
        Permissions::new(&["admin"]),
        Err(KeyError::InvalidPermission("admin".into()))
    );
}

#[tokio::test]
async fn a_production_operation_binds_its_request_and_returns_the_secret_once() {
    use fbx_api::keys::{KeyError, KeyState, Permissions};
    let (url, _db) = database().await;
    let keys = Keys::with_fence(
        connect(&url).await,
        MasterKey::from_bytes([1; 32]),
        Fence {
            generation: 1,
            epoch: 1,
        },
    );
    keys.advance_fence().await.expect("fence");
    let account = AccountId::new(1);
    let read = Permissions::new(&["read"]).expect("permissions");
    let first = keys
        .create_production(account, [3; 16], read, &[])
        .await
        .expect("create");
    assert!(first.secret.is_some());
    assert_eq!(first.state, KeyState::Creating);
    let retry = keys
        .create_production(account, [3; 16], read, &[])
        .await
        .expect("retry");
    assert_eq!(retry.id, first.id);
    assert!(retry.secret.is_none());
    assert!(
        !keys
            .consume_delivery(first.id)
            .await
            .expect("still creating")
    );
    keys.activate(first.id).await.expect("activate");
    assert!(
        keys.consume_delivery(first.id)
            .await
            .expect("first delivery")
    );
    assert!(
        !keys
            .consume_delivery(first.id)
            .await
            .expect("second delivery")
    );
    let trade = Permissions::new(&["trade"]).expect("permissions");
    assert!(matches!(
        keys.create_production(account, [3; 16], trade, &[]).await,
        Err(KeyError::Conflict)
    ));
    assert_eq!(keys.list(account).await.expect("list").len(), 1);
}

#[tokio::test]
async fn a_production_key_takes_only_ranges_the_journal_takes() {
    use fbx_api::keys::Permissions;
    let (url, _db) = database().await;
    let keys = Keys::with_fence(
        connect(&url).await,
        MasterKey::from_bytes([1; 32]),
        Fence {
            generation: 1,
            epoch: 1,
        },
    );
    keys.advance_fence().await.expect("fence");
    let withdraw = Permissions::new(&["read", "withdraw"]).expect("permissions");
    for range in ["192.0.2.1/24", "2001:db8::1/32"] {
        let net = range.parse().expect("a network");
        keys.create_production(AccountId::new(1), [4; 16], withdraw, &[net])
            .await
            .expect_err(range);
    }
    let rows: i64 = connect(&url)
        .await
        .query_one("SELECT count(*) FROM api_key", &[])
        .await
        .expect("a count")
        .get(0);
    assert_eq!(
        rows, 0,
        "nothing is stored for a range the journal would refuse"
    );
    let net = "192.0.2.0/24".parse().expect("a network");
    keys.create_production(AccountId::new(1), [5; 16], withdraw, &[net])
        .await
        .expect("a canonical range is taken");
}

#[tokio::test]
async fn an_admission_checks_the_state_permission_and_ranges_the_row_holds_now() {
    use fbx_api::keys::{Admission, Permissions};
    let (url, _db) = database().await;
    let keys = Keys::new(connect(&url).await, MasterKey::from_bytes([1; 32]));
    let account = AccountId::new(1);
    let (id, _) = keys
        .create(account, Scope::Trade, &[])
        .await
        .expect("create");
    keys.activate(id).await.expect("activate");
    let read = Permissions::new(&["read"]).expect("read");
    let outside = "198.51.100.1".parse().expect("address");
    let inside = "192.0.2.1".parse().expect("address");
    assert!(
        keys.change_permissions(id, account, read, &[])
            .await
            .expect("restrict")
    );
    assert_eq!(
        keys.admit(id, 1, Scope::Trade, outside)
            .await
            .expect("admit"),
        Admission::Permission
    );
    assert_eq!(
        keys.admit(id, 1, Scope::Read, outside)
            .await
            .expect("admit"),
        Admission::Refused
    );
    assert_eq!(
        keys.admit(id, 2, Scope::Read, outside)
            .await
            .expect("admit"),
        Admission::Admitted { open: true }
    );
    let range = "192.0.2.0/24".parse().expect("range");
    assert!(
        keys.change_permissions(id, account, read, &[range])
            .await
            .expect("restrict")
    );
    assert_eq!(
        keys.admit(id, 3, Scope::Read, outside)
            .await
            .expect("admit"),
        Admission::Address
    );
    assert_eq!(
        keys.admit(id, 4, Scope::Read, inside).await.expect("admit"),
        Admission::Admitted { open: false }
    );
    assert!(keys.revoke(id).await.expect("revoke"));
    assert_eq!(
        keys.admit(id, 5, Scope::Read, inside).await.expect("admit"),
        Admission::Refused
    );
}

#[tokio::test]
async fn a_restriction_committed_while_an_admission_waits_refuses_it() {
    use fbx_api::keys::{Admission, Permissions};
    let (url, _db) = database().await;
    let fence = Fence {
        generation: 1,
        epoch: 1,
    };
    let entered = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let hook = {
        let (entered, resume) = (Arc::clone(&entered), Arc::clone(&resume));
        Arc::new(
            move |point| -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
                let (entered, resume) = (Arc::clone(&entered), Arc::clone(&resume));
                Box::pin(async move {
                    if point == FencePoint::Admit {
                        entered.notify_one();
                        resume.notified().await;
                    }
                })
            },
        )
    };
    let waiting = Keys::with_fence_hook(
        connect(&url).await,
        MasterKey::from_bytes([1; 32]),
        fence,
        hook,
    );
    waiting.advance_fence().await.expect("fence");
    let current = Keys::with_fence(connect(&url).await, MasterKey::from_bytes([1; 32]), fence);
    let account = AccountId::new(1);
    let (id, _) = current
        .create(account, Scope::Trade, &[])
        .await
        .expect("create");
    current.activate(id).await.expect("activate");
    let admission = tokio::spawn(async move {
        waiting
            .admit(id, 1, Scope::Trade, "127.0.0.1".parse().expect("ip"))
            .await
    });
    entered.notified().await;
    assert!(
        current
            .change_permissions(id, account, Permissions::new(&["read"]).expect("read"), &[])
            .await
            .expect("restrict")
    );
    resume.notify_one();
    assert_eq!(
        admission.await.expect("task").expect("admit"),
        Admission::Permission
    );
}
