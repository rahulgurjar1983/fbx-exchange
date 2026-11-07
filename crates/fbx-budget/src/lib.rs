#![doc = include_str!("../README.md")]
#![deny(clippy::arithmetic_side_effects)]

use std::time::Duration;

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// A records outage begins when the oldest record not in the primary bucket is older than this
/// (spec 1 Records 3).
pub const RECORDS_OUTAGE: Duration = ms(5_000);
/// A quote older than this is not a reference (spec 1 rule 3).
pub const QUOTE_AGE: Duration = ms(10_000);
/// A quote dated further ahead of the clock than this is not a reference (spec 1 rule 3).
pub const QUOTE_AHEAD: Duration = ms(1_000);
/// The last clearing price is the reference for this long after its outcome (spec 1 rule 3).
pub const LAST_CLEAR_AGE: Duration = ms(600_000);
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
/// The server loop's step.
pub const TICK: Duration = ms(50);
/// A server loop step that has not ended after this is wedged.
pub const WEDGED: Duration = ms(5_000);
/// How long a request waits for its answer to be archived (spec 1 rule 15).
pub const ANSWER_WAIT: Duration = ms(6_000);
/// The most missed scheduled times one step journals.
pub const SKIPS_PER_STEP: usize = 1_000;
/// The most entries one history page holds (spec 1 rule 15).
pub const HISTORY_PAGE_MAX: u64 = 1_000;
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
/// How often the start logs that it is still waiting for a trusted clock.
pub const TRUST_WAIT_LOG: Duration = ms(10_000);
/// How often the reference feed is fetched.
pub const FEED_EVERY: Duration = ms(1_000);
/// A feed fetch that takes longer fails.
pub const FEED_FETCH_BOUND: Duration = ms(2_000);
/// The largest feed body read, in bytes.
pub const FEED_BODY_MAX: usize = 64 * 1024;
/// The shortest lease the exchange runs with.
pub const MIN_LEASE: Duration = ms(10_000);
/// The lease when none is set.
pub const DEFAULT_LEASE: Duration = ms(15_000);
/// The longest lease the exchange runs with.
pub const MAX_LEASE: Duration = ms(3_600_000);
/// The client bound on each journal statement.
pub const STATEMENT_BOUND: Duration = ms(2_500);
/// The client bound on each API database read.
pub const LOOKUP_BOUND: Duration = ms(2_500);
/// How long a new writer lets an old holder's session finish before ending it.
pub const BLOCKER_GRACE: Duration = ms(5_000);
/// How often a new writer asks for the lease while it waits.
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

/// When a lease check renews.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Threshold {
    /// Before a commit, and on the paths built of commits: once a third of the lease has passed.
    Commit,
    /// Before each step of the archive, the reconcile and the start: once a tenth has passed.
    Unit,
}

/// How long after the last renewal a check of `kind` renews.
#[must_use]
pub const fn threshold(kind: Threshold, lease: Duration) -> Duration {
    match kind {
        Threshold::Commit => div(lease, 3),
        Threshold::Unit => div(lease, 10),
    }
}

/// A bounded operation that runs while the lease must hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// One journal statement.
    Statement,
    /// One bucket call.
    BucketCall,
    /// One chrony read.
    ChronyRead,
}

/// The longest `op` can take under `lease`.
#[must_use]
pub const fn op_bound(op: Op, lease: Duration) -> Duration {
    match op {
        Op::Statement => STATEMENT_BOUND,
        Op::BucketCall => bucket_call(lease),
        Op::ChronyRead => CHRONY_READ_BOUND,
    }
}

/// A path that runs under the lease, with a check of `threshold` before each of its operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Path {
    /// The path's name.
    pub name: &'static str,
    /// When its checks renew.
    pub threshold: Threshold,
    /// The kinds of operation it runs.
    pub ops: &'static [Op],
}

/// Every path that runs under the writer's lease.
pub const PATHS: &[Path] = &[
    Path {
        name: "request",
        threshold: Threshold::Commit,
        ops: &[Op::Statement, Op::ChronyRead],
    },
    Path {
        name: "seal",
        threshold: Threshold::Commit,
        ops: &[Op::Statement, Op::ChronyRead],
    },
    Path {
        name: "snapshot",
        threshold: Threshold::Commit,
        ops: &[Op::BucketCall, Op::Statement],
    },
    Path {
        name: "finals",
        threshold: Threshold::Commit,
        ops: &[Op::Statement],
    },
    Path {
        name: "archive",
        threshold: Threshold::Unit,
        ops: &[Op::Statement, Op::BucketCall],
    },
    Path {
        name: "reconcile",
        threshold: Threshold::Unit,
        ops: &[Op::Statement, Op::BucketCall],
    },
    Path {
        name: "start",
        threshold: Threshold::Unit,
        ops: &[Op::Statement, Op::BucketCall],
    },
];

/// The longest a lease must hold between two renewals on a path of `ops` checked at `kind`:
/// the threshold, the longest operation, then the renew statement.
#[must_use]
pub fn worst_gap(kind: Threshold, ops: &[Op], lease: Duration) -> Duration {
    let longest = ops
        .iter()
        .map(|op| op_bound(*op, lease))
        .max()
        .unwrap_or(Duration::ZERO);
    threshold(kind, lease)
        .saturating_add(longest)
        .saturating_add(STATEMENT_BOUND)
}

const fn div(d: Duration, by: u32) -> Duration {
    match d.checked_div(by) {
        Some(q) => q,
        None => Duration::ZERO,
    }
}
