#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

use std::time::Duration;

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// The shortest seal interval (spec 1 rule 1).
pub const MIN_SEAL_INTERVAL: Duration = ms(500);
/// The longest seal interval, an hour; every interval divides it, so seals fall on the hour (spec 1
/// rule 1).
pub const MAX_SEAL_INTERVAL: Duration = ms(3_600_000);
/// A records outage begins when the oldest record not in the primary bucket is older than this
/// (spec 1 Records 3).
pub const RECORDS_OUTAGE: Duration = ms(5_000);
/// A quote older than this is not a reference (spec 1 rule 3).
pub const QUOTE_AGE: Duration = ms(10_000);
/// A quote dated further ahead of the clock than this is not a reference (spec 1 rule 3).
pub const QUOTE_AHEAD: Duration = ms(1_000);
/// The last clearing price is the reference for this long after its outcome (spec 1 rule 3).
pub const LAST_CLEAR_AGE: Duration = ms(600_000);
/// The custody service's price counts an exchange price only while it is at most this old
/// (spec 1m section 3; spec 1o section 3, `reference_price`).
pub const CUSTODY_PRICE_AGE: Duration = ms(300_000);
/// The clock's error bound above which it is in a fault (spec 1 Records 7).
pub const CLOCK_BOUND: Duration = ms(1);
/// How often the writer puts records in the bucket (spec 1 Records 3).
pub const ARCHIVE_EVERY: Duration = ms(250);
/// How often the writer journals a clock sample when nothing changes (spec 1 Records 7).
pub const SAMPLE_EVERY: Duration = ms(60_000);
/// How often the writer snapshots: on the hour (spec 1 Records 6).
pub const SNAPSHOT_EVERY: Duration = ms(3_600_000);
/// How long after a failed snapshot the writer tries again (spec 1 Records 6).
pub const SNAPSHOT_RETRY: Duration = ms(60_000);
/// The background archive walk runs after every start and at each UTC hour (plan 1zp section 10).
pub const ARCHIVE_WALK_EVERY: Duration = ms(3_600_000);
/// How long after a walk that failed short of a breach (a database or bucket error) it tries
/// again (plan 1j section 4.2).
pub const ARCHIVE_WALK_RETRY: Duration = ms(60_000);
/// From the server's start to its first `/v1/markets` 200, after any uptime.
///
/// It holds the lease wait, the clock wait, the archive probe, the snapshot and up to an hour
/// of replay (plan 1j owner decision 2, approved 2026-11-28). A start from the launch, or over a
/// tail far past the snapshot interval, is a recovery and outside this bound: it replays through
/// a window, prints its progress each [`START_PROGRESS_ROWS`] records and writes a snapshot
/// once past [`START_SNAPSHOT_ROWS`] (plan 1zzp).
pub const START_BOUND: Duration = ms(60_000);
/// A start that replays more than this many records writes a snapshot before it serves.
///
/// The count runs from the launch or after the snapshot's record, so the next start replays a
/// short tail again (plan 1zzp). It is more than one replay window, and about four hours of the
/// pilot's records.
pub const START_SNAPSHOT_ROWS: u64 = 50_000;
/// A start prints a progress line each time its replay passes a multiple of this many records
/// (plan 1zzp).
pub const START_PROGRESS_ROWS: u64 = 20_000;
/// From a standby's take of the lease to an order accepted on its own listener (plan 1zg
/// section 5.5): the re-run checks, the archive probe, the snapshot and the replay after it.
///
/// A target, the failure bound of the measurement C4m; plan 1zg slice 4 asserts it through
/// Caddy (owner decision 4, open).
pub const TAKEOVER_BOUND: Duration = ms(25_000);
/// From the moment a start acquires the writer lease to the end of its steps after the take
/// (plan 1zg section 5.1).
///
/// One deadline for all of them: the standby listeners' stop, the launch record read and its
/// checks, the API journal and key store connections, the key store's schema install, the
/// archive checks asked again beside them and the clock trust check. Half the shortest lease,
/// so the writer's first renewal still comes inside the lease it took.
pub const TAKEOVER_CONNECT_BOUND: Duration = ms(7_500);
/// The server loop's step.
pub const TICK: Duration = ms(50);
/// A server loop step that has not ended after this is wedged.
pub const WEDGED: Duration = ms(5_000);
/// How long a request waits for its answer to be archived (spec 1 rule 15).
pub const ANSWER_WAIT: Duration = ms(6_000);
/// The wait a 503 asks for while this process does not serve for a moment (plan 1zg 5.4).
///
/// Its writer stopped or lost the lease (another takes it over), missed times are being
/// journaled, an account is being opened, or a part it needs did not answer; also Caddy's for an
/// exchange that did not answer, and the page's longest status poll.
pub const RETRY_AFTER: Duration = ms(2_000);
/// The wait a 503 asks for in a records outage or a clock fault: the outage's own threshold
/// (plan 1zg section 5.4).
pub const RETRY_AFTER_OUTAGE: Duration = RECORDS_OUTAGE;
/// The wait a 503 asks for while an operator holds a rail paused: the page's longest backoff
/// (plan 1zg section 5.4).
pub const RETRY_AFTER_HELD: Duration = ms(60_000);
/// How long a key creation waits for delivery (spec 1k section 3).
pub const KEY_DELIVERY_WAIT: Duration = ms(6_000);
/// How long a recovery that checks only the last checkpoint waits for its verification (plan 1zp).
pub const RECOVERY_VERIFY_BOUND: Duration = ms(1_200_000);
/// How often a restore renews its lease while a long step runs (plan 1zp).
pub const RESTORE_RENEW_EVERY: Duration = ms(1_000);
/// The most missed scheduled times one step journals.
pub const SKIPS_PER_STEP: usize = 1_000;
/// The most `seal_skipped` records one transaction journals, so a catch-up after a long outage
/// stays far inside `WRITER_TRANSACTION_BOUND` on a cold disk (plan 1zm slice 2).
pub const SKIPS_PER_TRANSACTION: usize = 50;
/// The most journal rows one statement of a start reads when it reads the records to replay
/// (plan 1zm slice 2).
pub const RECORDS_PAGE: usize = 500;
/// The most queued requests the server loop takes in one turn, after its due step: a seal waits
/// at most this many requests after its time is due (spec 1s section 3).
pub const REQUESTS_PER_TURN: usize = 1;
/// The requests the server loop's queue holds (spec 1s section 3).
pub const REQUEST_QUEUE: usize = 1_024;
/// The most entries one history page holds (spec 1 rule 15).
pub const HISTORY_PAGE_MAX: u64 = 1_000;
/// The most price levels a side of the public depth view shows (`GET /v1/book?depth=2`).
pub const BOOK_LEVELS_SHOWN: usize = 20;
/// One minute in microseconds: the `1m` public candle interval (`GET /v1/candles`).
pub const CANDLE_1M_MICROS: i64 = 60_000_000;
/// Five minutes in microseconds: the `5m` public candle interval.
pub const CANDLE_5M_MICROS: i64 = 300_000_000;
/// One hour in microseconds: the `1h` public candle interval.
pub const CANDLE_1H_MICROS: i64 = 3_600_000_000;
/// One day in microseconds: the `1d` public candle interval.
pub const CANDLE_1D_MICROS: i64 = 86_400_000_000;
/// How often a caught-up leaderboard refreshes (plan 1zzj).
pub const LEADERBOARD_REFRESH: Duration = ms(30_000);
/// The interval between leaderboard journal pages during catch-up (plan 1zzj).
pub const LEADERBOARD_PAGE_EVERY: Duration = ms(100);
/// The server timeout for a leaderboard database statement (plan 1zzj).
pub const LEADERBOARD_STATEMENT_BOUND: Duration = ms(750);
/// From starting the leaderboard worker with a current checkpoint to serving the caught-up board.
pub const LEADERBOARD_RESUME_BOUND: Duration = ms(10_000);
/// The window each address's request count covers (spec 1 rule 15 limits).
pub const ADDRESS_WINDOW: Duration = ms(1_000);
/// How often the address counts are swept once there are many (spec 1 rule 15 limits).
pub const ADDRESS_SWEEP_EVERY: Duration = ms(1_000);
/// The address counts are swept from this many on (spec 1 rule 15 limits).
pub const ADDRESS_BUCKETS_BEFORE_SWEEP: usize = 10_000;
/// The most address counts kept (spec 1 rule 15 limits).
pub const ADDRESS_BUCKETS_MAX: usize = 100_000;
/// A signed request's timestamp may be this far from the server's clock (spec 1 rule 15).
pub const SIGNED_REQUEST_WINDOW: Duration = ms(5_000);

/// How often chrony is read.
pub const CHRONY_EVERY: Duration = ms(200);
/// A chrony read that takes longer fails.
pub const CHRONY_READ_BOUND: Duration = ms(500);
/// A clock reading older than this is stale.
pub const READING_MAX_AGE: Duration = ms(1_500);
/// How long the start waits for a first chrony answer.
pub const CHRONY_PROBE_FOR: Duration = ms(10_000);
/// The longest decoding and checking one snapshot object may take (spec 1e).
pub const DECODE_BOUND: Duration = ms(2_000);
/// The most records the start replays between two lease checks (spec 1e).
pub const REPLAY_CHUNK: usize = 1_000;
/// The longest replaying one chunk may take (spec 1e).
pub const REPLAY_CHUNK_BOUND: Duration = ms(1_000);
/// How often the start logs that it is still waiting for a trusted clock.
pub const TRUST_WAIT_LOG: Duration = ms(10_000);
/// How often the reference feed is fetched.
pub const FEED_EVERY: Duration = ms(1_000);
/// A feed fetch that takes longer fails.
pub const FEED_FETCH_BOUND: Duration = ms(2_000);
/// The largest feed body read, in bytes.
pub const FEED_BODY_MAX: usize = 64 * 1024;
/// The largest `FBX_LAUNCH_TERMS` file read, in bytes (spec 1z section 2).
pub const LAUNCH_TERMS_MAX: usize = 64 * 1024;
/// The longest opening and checking, and then reading and decoding, an `FBX_LAUNCH_TERMS` file
/// may each take (spec 1z section 2).
pub const LAUNCH_TERMS_READ_BOUND: Duration = ms(1_000);
/// The largest segment body, in bytes.
pub const SEGMENT_BODY_MAX: usize = 4 * 1024 * 1024;
/// The most bytes a compressed snapshot object may decompress to (plan 1zz S1): a size, not a
/// time.
///
/// The pilot's object was 77.5 MB on 2026-12-11 and grows about 6.4 MB a day until plan 1zz S2
/// bounds it, so it reaches this in about 68 days; raising it is a reviewed change. A start reads
/// at most this and one byte more from an object, so a hostile one cannot exhaust memory.
pub const SNAPSHOT_BYTES_MAX: usize = 512 * 1024 * 1024;
/// The most bytes read from a compressed snapshot object (plan 1zz S1).
///
/// It is zstd's worst case for [`SNAPSHOT_BYTES_MAX`] bytes, `ZSTD_COMPRESSBOUND`, which adds a
/// 256th for a source of 128 KiB or more. A writer that stays under the ceiling never makes a larger object, so one
/// past this is passed over unread, and a start or a records check holds at most this and one
/// byte more of it.
pub const SNAPSHOT_COMPRESSED_BYTES_MAX: usize = SNAPSHOT_BYTES_MAX + SNAPSHOT_BYTES_MAX / 256;
/// The most open orders the live writer lets the book hold (spec 1zu).
///
/// An outcome's curve has at most one point per open order, so this bounds the largest record a
/// batch writes to an eighth of [`SEGMENT_BODY_MAX`].
pub const BOOK_OPEN_MAX: usize = 10_000;
/// The most requests the live writer lets wait for a sealed batch's outcome (spec 1zu section 12).
///
/// One account's most open orders, so its cancel-all of every sealed order fits an empty queue.
/// Each waiting request adds at most 3 records to the outcome's transaction, so the queue adds at
/// most 600.
pub const QUEUED_MAX: usize = 200;
/// The most accepted places one account may have within [`ORDER_WINDOW`] (plan 1zz R).
///
/// 2,000 a day unless the deployment lowers it: it bounds the order entries one account can
/// make the engine remember, at most 2,000 × 147 B of encoded snapshot.
pub const ACCOUNT_ORDER_MAX: usize = 2_000;
/// The records within which an account's accepted places count against
/// [`ACCOUNT_ORDER_MAX`] (plan 1zz R).
///
/// 345,600 rows, about a day at two seals a second.
pub const ORDER_WINDOW: u64 = 345_600;
/// The shortest lease the exchange runs with: the shortest for which every path's worst gap
/// fits, a bucket put being the longest step.
pub const MIN_LEASE: Duration = ms(15_000);
/// The lease when none is set.
pub const DEFAULT_LEASE: Duration = ms(15_000);
/// The longest lease the exchange runs with.
pub const MAX_LEASE: Duration = ms(3_600_000);
/// The client bound on each journal statement.
pub const STATEMENT_BOUND: Duration = ms(2_500);
/// The client bound on reading a committed segment back from the journal, rebuilding its bytes
/// from the rows (plan 1j section 4.2).
///
/// A segment body is at most [`SEGMENT_BODY_MAX`], so the rebuild is bounded work. The definition
/// that committed it rebuilt the same bytes inside [`STATEMENT_BOUND`]; a read-back runs later,
/// possibly under heavier load, and a range that committed must never be retried smaller, so it
/// gets twice that budget. The session reads under this bound too, raised from
/// [`WRITER_TRANSACTION_BOUND`], because the server ends a session whose transaction outlasts its
/// `transaction_timeout` and would otherwise stop the read before the client gives up on it. The
/// read writes nothing, so one that outlasts the lease cannot cause a double write
/// (fbx-exchange spec 2).
pub const SEGMENT_READ_BOUND: Duration = STATEMENT_BOUND.saturating_add(STATEMENT_BOUND);
/// The part of [`SEGMENT_READ_BOUND`] kept for putting a read-back's session setting back.
///
/// It is inside that bound, not added to it (plan 1j section 4.2): the read may use the bound
/// minus this, and the restoration gets whatever remains. A `SET` pair on a healthy session took
/// at most 0.798 ms over 8,000 tries on the CI host, so this is several hundred times that, and it
/// leaves the read 4.5 s, above the [`STATEMENT_BOUND`] a committed definition's rebuild fitted
/// inside.
pub const SEGMENT_RESTORE_RESERVE: Duration = ms(500);
/// The client bound on each API database read.
pub const LOOKUP_BOUND: Duration = ms(2_500);
/// The bound on one request through the `/auth/` proxy, all its calls to Kratos together; under
/// the answer wait, so a client is answered in time even when Kratos is silent.
pub const KRATOS_BOUND: Duration = ms(5_000);
/// The bound on signing a request in by a Kratos session: `whoami` and, for a first session,
/// opening its account, together.
pub const SIGN_IN_BOUND: Duration = ms(6_000);
/// The window of every before-sign-in limit: a token bucket refills its limit in it, and a
/// failure is counted for it (spec 1i).
pub const SIGN_IN_WINDOW: Duration = ms(60_000);

/// The key management rate limit window (spec 1k).
pub const KEY_MANAGEMENT_WINDOW: Duration = ms(60_000);

/// The refill window for an account's withdrawal requests.
pub const WITHDRAWAL_WINDOW: Duration = ms(60_000);
/// Login submissions per address unit (an IPv4 address or IPv6 /64), a minute (spec 1i).
pub const SIGN_IN_LOGINS_PER_UNIT: u32 = 60;
/// Login submissions per IPv6 /48, a minute (spec 1i).
pub const SIGN_IN_LOGINS_PER_WIDE: u32 = 600;
/// Registration and verification submissions per address unit, a minute (spec 1i).
pub const SIGN_IN_JOINS_PER_UNIT: u32 = 10;
/// Registration and verification submissions per IPv6 /48, a minute (spec 1i).
pub const SIGN_IN_JOINS_PER_WIDE: u32 = 100;
/// Failures plus submissions in flight one identifier or identity may hold in its minute
/// (spec 1i).
pub const SIGN_IN_FAILURES: u32 = 5;
/// The keys the failure table holds; full, it refuses new ones (spec 1i).
pub const SIGN_IN_FAILURE_KEYS: usize = 100_000;
/// The session cookies whose identities the proxy remembers (spec 1i).
pub const SIGN_IN_REMEMBERED: usize = 100_000;
/// The session cookies remembered for one identity (spec 1i).
pub const SIGN_IN_REMEMBERED_PER_IDENTITY: usize = 8;
/// The pending-lockout slots: identities whose sessions are still to be ended, and TOTP
/// submissions in flight (spec 1i).
pub const SIGN_IN_PENDING: usize = 10_000;
/// The window of every open-registration and feedback limit: a token bucket refills its limit
/// in it.
pub const OPEN_WINDOW: Duration = ms(3_600_000);
/// Registration submissions per address unit in `OPEN_WINDOW`, with registration open.
pub const OPEN_REGISTRATIONS_PER_UNIT: u32 = 5;
/// Registration submissions per IPv6 /48 in `OPEN_WINDOW`, with registration open.
pub const OPEN_REGISTRATIONS_PER_WIDE: u32 = 20;
/// Emailed verification codes per email address in `OPEN_WINDOW`: a registration, each request
/// for a new code and each code a sign-in sends count one.
pub const OPEN_EMAILS_PER_ADDRESS: u32 = 5;
/// Emailed verification codes per address unit in `OPEN_WINDOW`.
pub const OPEN_EMAILS_PER_UNIT: u32 = 15;
/// Emailed verification codes per IPv6 /48 in `OPEN_WINDOW`.
pub const OPEN_EMAILS_PER_WIDE: u32 = 60;
/// New registrations the whole exchange takes in one UTC day, with registration open.
pub const OPEN_REGISTRATIONS_PER_DAY: u32 = 200;
/// Verification emails strangers ask for in one UTC day, with registration open: a registration,
/// each signed-out request for a new code and each code a sign-in sends count one.
pub const OPEN_EMAILS_PER_DAY: u32 = 1_000;
/// Verification emails signed-in testers ask for in one UTC day by changing their address, with
/// registration open.
pub const OPEN_TESTER_EMAILS_PER_DAY: u32 = 100;
/// New guests from one address unit in a UTC hour.
pub const GUESTS_PER_UNIT_HOUR: i32 = 3;
/// New guests from one address unit in a UTC day.
pub const GUESTS_PER_UNIT_DAY: i32 = 6;
/// New guests from an IPv6 /48 in a UTC hour.
pub const GUESTS_PER_WIDE_HOUR: i32 = 9;
/// New guests from an IPv6 /48 in a UTC day.
pub const GUESTS_PER_WIDE_DAY: i32 = 18;
/// New guests across the exchange in a UTC day.
pub const GUESTS_PER_DAY: i32 = 100;
/// The daily API guest admissions and initial grants per network unit.
pub const API_GUESTS_PER_UNIT_DAY: i32 = 24;
/// The daily API guest admissions and initial grants per wide IPv6 unit.
pub const API_GUESTS_PER_WIDE_DAY: i32 = 72;
/// The daily API guest admissions and initial grants per exchange.
pub const API_GUESTS_PER_DAY: i32 = 200;
/// The most resting orders an unupgraded guest can hold.
pub const GUEST_OPEN_ORDERS: usize = 4;
/// A guest that has not placed an accepted order in this long is closed.
pub const GUEST_IDLE: Duration = ms(604_800_000);
/// A browser guest's cookie ends this long after the guest was created, active or not.
pub const GUEST_COOKIE_LIFETIME: Duration = ms(2_592_000_000);
/// How often the exchange looks for idle guests or unfinished closures.
pub const GUEST_SWEEP_EVERY: Duration = ms(60_000);
/// The most accounts a guest expiry sweep attempts to close.
pub const GUEST_SWEEP_BATCH: i64 = 32;
/// Faucet claims the whole exchange pays in one UTC day, whatever the accounts.
pub const FAUCET_CLAIMS_PER_DAY: u32 = 500;
/// The window of the faucet's per-network limit.
pub const FAUCET_WINDOW: Duration = ms(86_400_000);
/// Faucet claims per address unit in `FAUCET_WINDOW`, whatever the accounts.
pub const FAUCET_PER_UNIT: u32 = 20;
/// Faucet claims per IPv6 /48 in `FAUCET_WINDOW`.
pub const FAUCET_PER_WIDE: u32 = 80;
/// Feedback messages one signed-in identity may send in `OPEN_WINDOW`.
pub const FEEDBACK_PER_IDENTITY: u32 = 10;
/// Feedback messages one address unit may send in `OPEN_WINDOW`.
pub const FEEDBACK_PER_UNIT: u32 = 20;
/// Feedback messages one IPv6 /48 may send in `OPEN_WINDOW`.
pub const FEEDBACK_PER_WIDE: u32 = 60;
/// Feedback messages the whole exchange stores in one UTC day.
pub const FEEDBACK_PER_DAY: u32 = 2_000;
/// How long feedback is kept after it is received, read or not (plan 1zw).
pub const FEEDBACK_RETENTION: Duration = ms(7_776_000_000);
/// How often the exchange deletes the feedback past `FEEDBACK_RETENTION` (plan 1zw).
pub const FEEDBACK_EXPIRY_EVERY: Duration = ms(3_600_000);
/// The most feedback rows one expiry statement deletes (plan 1zw).
pub const FEEDBACK_EXPIRY_BATCH: i64 = 500;
/// The server-side `lock_timeout` on the feedback expiry's own connection (plan 1zw).
///
/// Its `statement_timeout` is twice this, since `PostgreSQL` ends a lock wait as a statement
/// timeout when the two are equal.
pub const FEEDBACK_EXPIRY_BOUND: Duration = ms(2_000);
/// The client bound on each statement of the feedback expiry, over twice
/// [`FEEDBACK_EXPIRY_BOUND`] so the server ends a stalled statement first (plan 1zw).
pub const FEEDBACK_EXPIRY_WAIT: Duration = ms(5_000);
/// How often the exchange exports its OpenTelemetry metrics and traces when
/// `OTEL_EXPORTER_OTLP_ENDPOINT` is set.
pub const OTEL_EXPORT_EVERY: Duration = ms(60_000);
/// The bound on one OpenTelemetry export request.
pub const OTEL_EXPORT_BOUND: Duration = ms(5_000);
/// The most characters one feedback message holds.
pub const FEEDBACK_MAX_CHARS: usize = 2_000;
/// The most characters of a browser's name a feedback message keeps.
pub const FEEDBACK_AGENT_MAX_CHARS: usize = 300;
/// The most characters of a page view's name a feedback message holds.
pub const FEEDBACK_VIEW_MAX_CHARS: usize = 20;
/// A Kratos session's lifespan, which `deploy/kratos/kratos.yml` states; the proxy remembers a
/// session's identity this long.
pub const KRATOS_SESSION_LIFESPAN: Duration = ms(86_400_000);
/// How long the previous CSRF key is still taken after a rotation (spec 1 part 2, identity
/// item 4).
pub const CSRF_PREVIOUS_FOR: Duration = ms(86_400_000);
/// How long a new writer lets an old holder's session finish before ending it.
pub const BLOCKER_GRACE: Duration = ms(5_000);
/// How often a new writer asks for the lease while it waits: a stale blocker's sweep, and a
/// standby's next try while another holds the lease (plan 1zg section 5.1).
pub const ACQUIRE_POLL: Duration = ms(250);
/// The bound on connecting to the database.
pub const CONNECT_BOUND: Duration = ms(5_000);
/// The bound on connecting and taking the lease at start.
pub const LEASE_CONNECT_BOUND: Duration = ms(15_000);
/// The bound on installing the journal schema.
pub const INSTALL_BOUND: Duration = ms(15_000);
/// The lease the install holds.
pub const INSTALL_LEASE: Duration = ms(15_000);
/// The longest one bucket attempt may take, whatever the lease.
pub const BUCKET_ATTEMPT_MAX: Duration = ms(3_000);
/// The writer role's server-side `transaction_timeout`, a little under [`STATEMENT_BOUND`] so the
/// server ends a stalled writer transaction before the client gives up on it.
pub const WRITER_TRANSACTION_BOUND: Duration = ms(2_000);
/// A segment's confirmation commits within this of its stamp (record format 2, section 2;
/// spec 1 rule 13).
pub const CONFIRMED_WITHIN: Duration = ms(2_000);
/// Kept back from [`CONFIRMED_WITHIN`] for the append request's own transmission to the
/// database.
pub const COMMIT_MARGIN: Duration = ms(100);
/// A clock error above this makes a trade report's time uncertain (record format 2, section 4).
pub const UNCERTAIN_ABOVE: Duration = ms(1);
/// The server-side bound on the one transaction that takes the lease.
pub const LEASE_ACQUIRE_BOUND: Duration = ms(8_000);
/// The server-side statement, lock and transaction bound on the API's database sessions.
pub const SESSION_BOUND: Duration = ms(5_000);

/// How often the verifier runs a pass over the backup (spec 1n section 2).
pub const VERIFIER_EVERY: Duration = ms(10_000);
/// How often the verifier lists every version in both buckets (spec 1n section 2).
pub const AUDIT_EVERY: Duration = ms(3_600_000);
/// A primary object older than this missing from or differing in backup is a finding
/// (spec 1n section 2).
pub const BACKUP_STALE_AFTER: Duration = ms(900_000);
/// The statement limit for one indexed rollout read of the live journal.
pub const HOST_ROLLOUT_JOURNAL_STATEMENT: Duration = ms(3_000);
/// The lock wait allowed to a rollout journal reader.
pub const HOST_ROLLOUT_JOURNAL_LOCK: Duration = ms(250);
/// The journal rows, counted back from the head, whose order events one rollout record replays.
pub const HOST_ROLLOUT_JOURNAL_ROWS: u32 = 24_000;
/// The most rows past the archive walk's proved prefix that a rollout record counts by key range.
pub const HOST_ROLLOUT_JOURNAL_TAIL_ROWS: u32 = 200_000;
/// The maximum sequence width of one rollout journal COPY.
pub const HOST_ROLLOUT_JOURNAL_COPY_ROWS: u32 = 2_048;
/// The maximum time rollout lock acquisition waits for a journal dump.
pub const HOST_ROLLOUT_DUMP_WAIT: Duration = ms(60_000);
/// The highest host IO pressure, in percent, at which a rollout admits a heavy host step.
///
/// The reading is `/proc/pressure/io` some avg10. A quiet pilot host reads under 6; the rollout's
/// own backup, upload and image pull held it at 20 to 37 while the writer's 2 s bound was at risk.
pub const HOST_ROLLOUT_IO_AVG10_MAX: u32 = 10;
/// The most time one host step of a rollout spends in all its waits for calm IO.
///
/// The waits include waiting for another heavy step to end. Past the cap the step stops before its
/// next heavy command, or is skipped when the exchange was already replaced.
pub const HOST_ROLLOUT_IO_WAIT: Duration = ms(120_000);
/// How often a waiting heavy step reads the host's IO pressure again.
pub const HOST_ROLLOUT_IO_POLL: Duration = ms(2_000);
/// The longest the last rollout step spends packing, uploading and checking old host backups; the
/// step stops there and leaves what it did not finish on the host.
pub const HOST_BACKUP_ARCHIVE_BOUND: Duration = ms(1_200_000);
/// The pilot's default retention after a segment's last record, seven years of 365 days
/// (spec 1n section 1).
pub const RECORD_RETENTION: Duration = ms(220_752_000_000);
/// A day for interpreting S3 default retention.
pub const RETENTION_DAY: Duration = ms(86_400_000);

/// Interval between option index samples.
pub const OPTION_SAMPLE_PERIOD: Duration = ms(60_000);
/// Largest provider age at an option sample slot.
pub const OPTION_QUOTE_AGE: Duration = ms(10_000);
/// Oldest anchor for a single-source fallback.
pub const OPTION_SINGLE_SOURCE_ANCHOR_AGE: Duration = ms(3_600_000);
/// Oldest anchor for the last-good fixing at expiry.
pub const OPTION_EXPIRY_ANCHOR_AGE: Duration = ms(7_200_000);
/// Age after which the terminal fallback is due even before the delayed deadline.
pub const OPTION_TERMINAL_ANCHOR_AGE: Duration = ms(86_400_000);
/// Latest option fixing evaluation measured from expiry.
pub const OPTION_FIXING_DELAY: Duration = ms(21_600_000);
/// ACT/365 year used by option mark model version 1.
pub const OPTION_MODEL_YEAR: Duration = ms(31_536_000_000);
/// Schedule period for one S1 option seal group.
pub const OPTION_SEAL_PERIOD: Duration = ms(10_000);
/// Time before 08:00 UTC at which the option series freezes.
pub const OPTION_CUTOFF_BEFORE_EXPIRY: Duration = ms(1_800_000);
/// UTC offset within the day at which a daily option expires.
pub const OPTION_DAILY_EXPIRY: Duration = ms(28_800_000);
/// Minimum time before expiry that remains when a daily option is listed.
pub const OPTION_LISTING_LEAD: Duration = ms(3_600_000);
/// The minimum default retention expressed in S3 years.
pub const RECORD_RETENTION_YEARS: i32 = 7;
/// S3 Replication Time Control threshold in minutes.
pub const REPLICATION_TIME_MINUTES: i32 = 15;

/// One bucket attempt's bound: the lesser of [`BUCKET_ATTEMPT_MAX`] and an eighth of the lease.
#[must_use]
pub const fn bucket_attempt(lease: Duration) -> Duration {
    let eighth = div(lease, 8);
    if eighth.as_nanos() < BUCKET_ATTEMPT_MAX.as_nanos() {
        eighth
    } else {
        BUCKET_ATTEMPT_MAX
    }
}

/// One bucket call's bound, its retries included: a quarter of the lease.
#[must_use]
pub const fn bucket_call(lease: Duration) -> Duration {
    div(lease, 4)
}

/// A bucket get's bound: the call, then its body read, bounded by one attempt.
#[must_use]
pub const fn bucket_get(lease: Duration) -> Duration {
    bucket_call(lease).saturating_add(bucket_attempt(lease))
}

/// A bucket put's bound: the put call, then the get that checks the bytes after a 412.
#[must_use]
pub const fn bucket_put(lease: Duration) -> Duration {
    bucket_call(lease).saturating_add(bucket_get(lease))
}

/// When a lease check renews.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Threshold {
    /// Before a statement or chrony read on the request and seal paths, before the start's
    /// commit of a restored batch's outcome, and before the finals read: once a third of the lease
    /// has passed.
    Commit,
    /// Before every bucket call, every statement of the archive and the reconcile, and every
    /// other statement of the start: once a tenth has passed.
    Unit,
    /// Before a confirmation's clock read: always, so the read and the commit after it fit
    /// inside one fresh renewal and the commit lands within 2 s of its stamp (record format 2,
    /// section 2).
    Renewal,
}

/// How long after the last renewal a check of `kind` renews.
#[must_use]
pub const fn threshold(kind: Threshold, lease: Duration) -> Duration {
    match kind {
        Threshold::Commit => div(lease, 3),
        Threshold::Unit => div(lease, 10),
        Threshold::Renewal => Duration::ZERO,
    }
}

/// A bounded operation that runs while the lease must hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// One journal statement.
    Statement,
    /// One bucket get, its body included.
    BucketGet,
    /// One page of a bucket listing.
    BucketList,
    /// One bucket put, the get after a 412 included.
    BucketPut,
    /// One chrony read.
    ChronyRead,
    /// Decoding and checking one snapshot object (spec 1e).
    Decode,
    /// Replaying one chunk of at most [`REPLAY_CHUNK`] records (spec 1e).
    ReplayChunk,
}

/// The longest `op` can take under `lease`.
#[must_use]
pub const fn op_bound(op: Op, lease: Duration) -> Duration {
    match op {
        Op::Statement => STATEMENT_BOUND,
        Op::BucketGet | Op::BucketList => bucket_get(lease),
        Op::BucketPut => bucket_put(lease),
        Op::ChronyRead => CHRONY_READ_BOUND,
        Op::Decode => DECODE_BOUND,
        Op::ReplayChunk => REPLAY_CHUNK_BOUND,
    }
}

/// One operation of a path and the threshold of the check just before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    /// When the check before the operation renews.
    pub threshold: Threshold,
    /// The operation.
    pub op: Op,
}

/// A path that runs under the lease, as the steps it can take, each operation checked first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Path {
    /// The path's name.
    pub name: &'static str,
    /// Every (threshold, operation) step the path can take.
    pub steps: &'static [Step],
}

const fn step(threshold: Threshold, op: Op) -> Step {
    Step { threshold, op }
}

const COMMIT: Step = step(Threshold::Commit, Op::Statement);
const CHRONY: Step = step(Threshold::Commit, Op::ChronyRead);
const UNIT: Step = step(Threshold::Unit, Op::Statement);
const GET: Step = step(Threshold::Unit, Op::BucketGet);
const LIST: Step = step(Threshold::Unit, Op::BucketList);
const PUT: Step = step(Threshold::Unit, Op::BucketPut);
const TRUST: Step = step(Threshold::Unit, Op::ChronyRead);
const STAMP: Step = step(Threshold::Renewal, Op::ChronyRead);
const DECODE: Step = step(Threshold::Unit, Op::Decode);
const REPLAY: Step = step(Threshold::Unit, Op::ReplayChunk);

/// Every path that runs under the writer's lease and can lead to a write.
///
/// A request can seal a passed time and archive its outcome first, so its steps include the
/// seal's and the archive's; a start that restores a sealed batch commits its outcome. Under
/// record format 2 an archive that puts a segment holding an outcome reads the clock and commits
/// the segment's confirmation, and a start confirms each waiting segment the same way, a page of
/// confirmations, a segment row and an outcome probe before each (record format 2, section 2). The writer's
/// read-only calls (the whole-journal read and the snapshot drill's checks) are not paths here:
/// their results go to no client and a takeover fences the next write, so a read that outlasts the
/// lease cannot cause a double write (fbx-exchange spec 2).
pub const PATHS: &[Path] = &[
    Path {
        name: "request",
        steps: &[COMMIT, CHRONY, UNIT, PUT, STAMP, COMMIT],
    },
    Path {
        name: "seal",
        steps: &[COMMIT, CHRONY],
    },
    Path {
        name: "snapshot",
        steps: &[UNIT, PUT, COMMIT],
    },
    Path {
        name: "finals",
        steps: &[COMMIT],
    },
    Path {
        name: "archive",
        steps: &[UNIT, PUT, STAMP, COMMIT],
    },
    Path {
        name: "reconcile",
        steps: &[UNIT, GET, LIST],
    },
    Path {
        name: "start",
        steps: &[
            UNIT, GET, DECODE, REPLAY, COMMIT, TRUST, UNIT, STAMP, COMMIT,
        ],
    },
];

/// The longest a lease must hold from a renewal's start on a path of `steps`.
///
/// The next check comes no earlier than the renewal's own return, which can take a statement's
/// bound, so each step waits the longer of its threshold and that; then its operation, then the
/// next renew statement.
#[must_use]
pub fn worst_gap(steps: &[Step], lease: Duration) -> Duration {
    steps
        .iter()
        .map(|s| {
            threshold(s.threshold, lease)
                .max(STATEMENT_BOUND)
                .saturating_add(op_bound(s.op, lease))
        })
        .max()
        .unwrap_or(STATEMENT_BOUND)
        .saturating_add(STATEMENT_BOUND)
}

const fn div(d: Duration, by: u32) -> Duration {
    match d.checked_div(by) {
        Some(q) => q,
        None => Duration::ZERO,
    }
}

/// Maximum age of a verified backup position.
pub const VERIFIED_RUN_MAX_AGE: Duration = Duration::from_mins(5);

/// The length of a custody service lease.
pub const CUSTODY_LEASE: Duration = Duration::from_secs(30);

/// The longest an authorized send or bump may wait for its preparation (plan 1zs R1).
pub const UNPREPARED_MAX: Duration = Duration::from_hours(1);

/// How long a custody service's pending report is shown.
pub const PENDING_REPORT_MAX_AGE: Duration = Duration::from_mins(5);
