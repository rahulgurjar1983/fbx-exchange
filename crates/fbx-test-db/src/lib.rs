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

const LEASE_CLOCK: &str = "CREATE TABLE IF NOT EXISTS public.fbx_test_lease_clock \
     (ahead_ms bigint NOT NULL, frozen_at timestamptz); \
     INSERT INTO public.fbx_test_lease_clock (ahead_ms) \
     SELECT 0 WHERE NOT EXISTS (SELECT FROM public.fbx_test_lease_clock); \
     CREATE OR REPLACE FUNCTION public.fbx_now() RETURNS timestamptz \
     LANGUAGE sql VOLATILE AS $$ SELECT coalesce(frozen_at, pg_catalog.clock_timestamp()) \
     + ahead_ms * interval '1 millisecond' FROM public.fbx_test_lease_clock $$;";

async fn lease_clock(
    admin_url: &str,
    then: &str,
    params: &[&(dyn tokio_postgres::types::ToSql + Sync)],
) {
    let (mut client, connection) = tokio_postgres::connect(admin_url, tokio_postgres::NoTls)
        .await
        .expect("the database owner connects");
    let driven = tokio::spawn(connection);
    let tx = client.transaction().await.expect("begin");
    tx.batch_execute(LEASE_CLOCK)
        .await
        .expect("the test lease clock");
    tx.execute(then, params)
        .await
        .expect("the lease clock is set");
    tx.commit().await.expect("commit");
    drop(client);
    let _ = driven.await;
}

/// Moves the lease clock of the database whose owner `admin_url` reaches forward by `by`.
///
/// The lease clock is `public.fbx_now()` (spec 1s section 1). The first call makes the one-row
/// table `public.fbx_test_lease_clock` and has `public.fbx_now()` read it; each call adds `by`
/// to it. The clock only moves forward, as a `Duration` is never negative. On a clock that
/// [`freeze_lease_clock`] stopped, this is the only way time passes.
///
/// # Panics
///
/// Panics if `by` does not fit `i64` milliseconds, or a statement fails.
pub async fn advance_lease_clock(admin_url: &str, by: Duration) {
    let ahead = i64::try_from(by.as_millis()).expect("a lease clock step in i64 milliseconds");
    lease_clock(
        admin_url,
        "UPDATE public.fbx_test_lease_clock SET ahead_ms = ahead_ms + $1",
        &[&ahead],
    )
    .await;
}

/// Stops the lease clock of the database whose owner `admin_url` reaches at the time of the
/// call.
///
/// `public.fbx_now()` then reads that one time, so no lease lapses and no lease is taken over
/// however long a test takes, until [`advance_lease_clock`] moves the clock on by a set step.
/// A test whose subject is a lapse, a renewal or a takeover drives the clock with those steps.
///
/// # Panics
///
/// Panics if a statement fails.
pub async fn freeze_lease_clock(admin_url: &str) {
    lease_clock(
        admin_url,
        "UPDATE public.fbx_test_lease_clock \
         SET frozen_at = coalesce(frozen_at, pg_catalog.clock_timestamp())",
        &[],
    )
    .await;
}

/// Holds the lease clock of the database whose owner `admin_url` reaches just inside the lease.
///
/// The clock is frozen (see [`freeze_lease_clock`]) at one time, a millisecond before the lease
/// row expires, so the lease cannot lapse however long the test takes, and a renewal keeps it
/// live. A later [`advance_lease_clock`] moves it on from the held time.
///
/// # Panics
///
/// Panics if no lease row has a finite expiry, or a statement fails.
pub async fn hold_lease_clock(admin_url: &str) {
    lease_clock(
        admin_url,
        "UPDATE public.fbx_test_lease_clock SET ahead_ms = 0, frozen_at = \
         (SELECT expires_at - interval '1 millisecond' FROM public.lease WHERE id = 1 \
          AND expires_at > '-infinity' AND expires_at < 'infinity')",
        &[],
    )
    .await;
    let (client, connection) = tokio_postgres::connect(admin_url, tokio_postgres::NoTls)
        .await
        .expect("the database owner connects");
    let driven = tokio::spawn(connection);
    let held = client
        .query_one(
            "SELECT count(*) FROM public.fbx_test_lease_clock WHERE frozen_at IS NOT NULL",
            &[],
        )
        .await
        .expect("the held time is read");
    assert_eq!(
        held.get::<_, i64>(0),
        1,
        "one lease row to hold the clock inside"
    );
    drop(client);
    let _ = driven.await;
}

/// The journal rows every session of the database `admin_url` reaches has read so far (plan 1zm).
///
/// The count is the rows its sequential scans of `public.journal` returned (`seq_tup_read`) plus
/// the entries its scans of the journal's indexes returned (`idx_tup_read`), from Postgres's
/// cumulative statistics.
///
/// A session's counters reach the statistics when it ends, before it leaves
/// `pg_stat_activity`, so this first ends every other client session of the database and waits
/// for each to exit (`pg_terminate_backend` with a timeout), then checks none is left. Call it
/// before and after the path under test and take the difference.
///
/// # Panics
///
/// Panics if a statement fails or a session is still there after the wait.
pub async fn journal_rows_read(admin_url: &str) -> i64 {
    let (client, connection) = tokio_postgres::connect(admin_url, tokio_postgres::NoTls)
        .await
        .expect("the database owner connects");
    let driven = tokio::spawn(connection);
    let others = "FROM pg_catalog.pg_stat_activity WHERE datname = pg_catalog.current_database() \
                  AND backend_type = 'client backend' AND pid <> pg_catalog.pg_backend_pid()";
    client
        .query(
            &format!("SELECT pg_catalog.pg_terminate_backend(pid, 60000) {others}"),
            &[],
        )
        .await
        .expect("the other sessions are ended");
    let left: i64 = client
        .query_one(&format!("SELECT count(*) {others}"), &[])
        .await
        .expect("the sessions are counted")
        .get(0);
    assert_eq!(left, 0, "every other session of the database has exited");
    let read: i64 = client
        .query_one(
            "SELECT (coalesce((SELECT seq_tup_read FROM pg_catalog.pg_stat_user_tables \
                               WHERE relid = 'public.journal'::regclass), 0) \
                   + coalesce((SELECT sum(idx_tup_read) FROM pg_catalog.pg_stat_user_indexes \
                               WHERE relid = 'public.journal'::regclass), 0))::bigint",
            &[],
        )
        .await
        .expect("the journal's read counters")
        .get(0);
    drop(client);
    let _ = driven.await;
    read
}
