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

/// A proxy between a client and the test server that counts the rows the server returns in each
/// transaction (plan 1zm slice 2).
///
/// It reads the server's side of the protocol: each `DataRow` (`D`) message is a row, and a
/// `ReadyForQuery` (`Z`) message whose status is idle (`I`) ends the transaction, whether it was
/// one statement or an explicit block. A transaction is counted before its last bytes reach the
/// client, so the counts are complete once the client has its answers. Each connection through
/// it is counted on its own.
#[derive(Debug, Clone)]
pub struct RowCounter {
    url: String,
    ended: std::sync::Arc<std::sync::Mutex<Vec<u64>>>,
}

impl RowCounter {
    /// Starts a proxy to the server `url` names and answers the same URL through the proxy.
    ///
    /// # Panics
    ///
    /// Panics if `url` names no `@host:port/`, or the proxy cannot listen.
    pub async fn start(url: &str) -> Self {
        let (head, rest) = url.rsplit_once('@').expect("a URL with credentials");
        let (server, path) = rest.split_once('/').expect("a URL with a database");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("the proxy listens");
        let port = listener.local_addr().expect("an address").port();
        let ended = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let server = server.to_owned();
        let counts = std::sync::Arc::clone(&ended);
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let upstream = tokio::net::TcpStream::connect(&server)
                    .await
                    .expect("the proxy reaches the server");
                tokio::spawn(relay(client, upstream, std::sync::Arc::clone(&counts)));
            }
        });
        Self {
            url: format!("{head}@127.0.0.1:{port}/{path}"),
            ended,
        }
    }

    /// The server's URL through the proxy.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The rows each ended transaction returned, in the order they ended, and forgets them.
    ///
    /// # Panics
    ///
    /// Panics if a relay panicked while holding the counts.
    #[must_use]
    pub fn take(&self) -> Vec<u64> {
        std::mem::take(&mut *self.ended.lock().expect("the counts"))
    }
}

async fn relay(
    client: tokio::net::TcpStream,
    upstream: tokio::net::TcpStream,
    ended: std::sync::Arc<std::sync::Mutex<Vec<u64>>>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut client_read, mut client_write) = client.into_split();
    let (mut server_read, mut server_write) = upstream.into_split();
    let to_server = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut client_read, &mut server_write).await;
        let _ = server_write.shutdown().await;
    });
    let mut pending: Vec<u8> = Vec::new();
    let mut rows = 0_u64;
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let n = match server_read.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let Some(read) = buffer.get(..n) else { break };
        pending.extend_from_slice(read);
        let mut at = 0;
        while let Some(header) = pending.get(at..at + 5) {
            let kind = header[0];
            let length = u32::from_be_bytes([header[1], header[2], header[3], header[4]]);
            let end = at + 1 + usize::try_from(length).expect("a message length");
            let Some(message) = pending.get(at..end) else {
                break;
            };
            match kind {
                b'D' => rows += 1,
                b'Z' if message.get(5) == Some(&b'I') => {
                    ended.lock().expect("the counts").push(rows);
                    rows = 0;
                }
                _ => {}
            }
            at = end;
        }
        pending.drain(..at);
        if client_write.write_all(read).await.is_err() {
            break;
        }
    }
    let _ = client_write.shutdown().await;
    to_server.abort();
}

const OWN_FIRST_PORT: u16 = 20_000;

static OWN_NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

/// A loopback address and port for a test that must name a listen address it does not bind
/// itself (fbx-exchange issue #479), or a dead one that refuses connections.
///
/// The address is `127.(64 + pid / 65536).(pid / 256 % 256).(pid % 256)`: no other live
/// process is given it, and every program that binds loopback by name binds `127.0.0.1`.
/// The port is the next of this process's ports from 20000 up, below the kernel's ephemeral
/// range, so no bind to port 0 and no outgoing connection is ever given it. So nothing else
/// can hold this address and port, and nothing needs to hold it for the test between the
/// choice and the bind; only a fixed-port wildcard listener could, and that one fails every
/// run, not some.
///
/// # Panics
///
/// Panics if the process id does not fit 22 bits, the kernel's range cannot be read, or the
/// next port would reach it.
#[must_use]
pub fn own_loopback() -> std::net::SocketAddr {
    let pid = std::process::id();
    let [_, high, middle, low] = pid.to_be_bytes();
    assert!(pid < 1 << 22, "a process id of 22 bits (pid_max): {pid}");
    let address = std::net::Ipv4Addr::new(127, 64 | high, middle, low);
    let range = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
        .expect("the kernel's ephemeral port range");
    let ephemeral: u16 = range
        .split_whitespace()
        .next()
        .and_then(|first| first.parse().ok())
        .expect("the ephemeral range's first port");
    let next = OWN_NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let port = OWN_FIRST_PORT
        .checked_add(next)
        .filter(|port| *port < ephemeral)
        .unwrap_or_else(|| {
            panic!("own port {next} reaches the ephemeral range from {ephemeral}: {range}")
        });
    std::net::SocketAddr::new(address.into(), port)
}
