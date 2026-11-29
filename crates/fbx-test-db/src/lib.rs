#![doc = include_str!("../README.md")]

use std::time::Duration;

/// Drops a test's database when it goes out of scope.
#[derive(Debug)]
pub struct Dropped {
    server: String,
    name: String,
}

impl Dropped {
    /// A guard for the database `name` on the server a superuser reaches at `server`.
    #[must_use]
    pub fn new(server: &str, name: &str) -> Self {
        Self {
            server: server.to_owned(),
            name: name.to_owned(),
        }
    }

    fn drop_now(&self) -> Result<(), String> {
        let server = self.server.clone();
        let statement = format!(
            "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
            self.name.replace('"', "\"\"")
        );
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            runtime.block_on(async {
                let (client, connection) = tokio_postgres::connect(&server, tokio_postgres::NoTls)
                    .await
                    .map_err(|e| e.to_string())?;
                let driven = tokio::spawn(connection);
                let dropped = client
                    .batch_execute(&statement)
                    .await
                    .map_err(|e| e.to_string());
                drop(client);
                let _ = driven.await;
                dropped
            })
        })
        .join()
        .map_err(|_e| "the drop's thread panicked".to_owned())?
    }
}

impl Drop for Dropped {
    fn drop(&mut self) {
        if let Err(e) = self.drop_now() {
            if std::thread::panicking() {
                eprintln!("could not drop the test database {}: {e}", self.name);
            } else {
                panic!("could not drop the test database {}: {e}", self.name);
            }
        }
    }
}

/// Moves the lease clock of the database whose owner `admin_url` reaches forward by `by`.
///
/// The lease clock is `public.fbx_now()` (spec 1s section 1). The first call makes the one-row
/// table `public.fbx_test_lease_clock` and has `public.fbx_now()` read it; each call adds `by`
/// to it. The clock only moves forward, as a `Duration` is never negative.
///
/// # Panics
///
/// Panics if `by` does not fit `i64` milliseconds, or a statement fails.
pub async fn advance_lease_clock(admin_url: &str, by: Duration) {
    let ahead = i64::try_from(by.as_millis()).expect("a lease clock step in i64 milliseconds");
    let (mut client, connection) = tokio_postgres::connect(admin_url, tokio_postgres::NoTls)
        .await
        .expect("the database owner connects");
    let driven = tokio::spawn(connection);
    let tx = client.transaction().await.expect("begin");
    tx.batch_execute(
        "CREATE TABLE IF NOT EXISTS public.fbx_test_lease_clock (ahead_ms bigint NOT NULL); \
         INSERT INTO public.fbx_test_lease_clock (ahead_ms) \
         SELECT 0 WHERE NOT EXISTS (SELECT FROM public.fbx_test_lease_clock); \
         CREATE OR REPLACE FUNCTION public.fbx_now() RETURNS timestamptz \
         LANGUAGE sql VOLATILE AS $$ SELECT pg_catalog.clock_timestamp() \
         + (SELECT ahead_ms FROM public.fbx_test_lease_clock) * interval '1 millisecond' $$;",
    )
    .await
    .expect("the moved lease clock");
    tx.execute(
        "UPDATE public.fbx_test_lease_clock SET ahead_ms = ahead_ms + $1",
        &[&ahead],
    )
    .await
    .expect("the lease clock moves");
    tx.commit().await.expect("commit");
    drop(client);
    let _ = driven.await;
}

/// Holds the lease clock of the database whose owner `admin_url` reaches just inside the lease.
///
/// `public.fbx_now()` then reads one fixed time, a millisecond before the lease row expires, so
/// the lease cannot lapse however long the test takes, and a renewal keeps it live. A later
/// [`advance_lease_clock`] lets the clock run again.
///
/// # Panics
///
/// Panics if no lease row exists, or a statement fails.
pub async fn hold_lease_clock(admin_url: &str) {
    let (mut client, connection) = tokio_postgres::connect(admin_url, tokio_postgres::NoTls)
        .await
        .expect("the database owner connects");
    let driven = tokio::spawn(connection);
    let tx = client.transaction().await.expect("begin");
    tx.batch_execute(
        "CREATE TABLE public.fbx_test_lease_held AS \
         SELECT expires_at - interval '1 millisecond' AS at FROM public.lease WHERE id = 1; \
         CREATE OR REPLACE FUNCTION public.fbx_now() RETURNS timestamptz \
         LANGUAGE sql VOLATILE AS $$ SELECT at FROM public.fbx_test_lease_held $$;",
    )
    .await
    .expect("the held lease clock");
    let held = tx
        .query_one("SELECT count(*) FROM public.fbx_test_lease_held", &[])
        .await
        .expect("the held time is read");
    assert_eq!(
        held.get::<_, i64>(0),
        1,
        "one lease row to hold the clock inside"
    );
    tx.commit().await.expect("commit");
    drop(client);
    let _ = driven.await;
}
