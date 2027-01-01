#![doc = "The timing table and the lease gap model (fbx-exchange spec 2)."]

use std::time::Duration;

use fbx_budget::{
    ACQUIRE_POLL, ADDRESS_BUCKETS_BEFORE_SWEEP, ADDRESS_BUCKETS_MAX, ADDRESS_SWEEP_EVERY,
    ADDRESS_WINDOW, ANSWER_WAIT, ARCHIVE_EVERY, BLOCKER_GRACE, BUCKET_ATTEMPT_MAX, CHRONY_EVERY,
    CHRONY_PROBE_FOR, CHRONY_READ_BOUND, CLOCK_BOUND, CONNECT_BOUND, CSRF_PREVIOUS_FOR,
    CUSTODY_PRICE_AGE, DECODE_BOUND, DEFAULT_LEASE, FEED_BODY_MAX, FEED_EVERY, FEED_FETCH_BOUND,
    HISTORY_PAGE_MAX, INSTALL_BOUND, INSTALL_LEASE, KRATOS_BOUND, LAST_CLEAR_AGE,
    LEASE_ACQUIRE_BOUND, LEASE_CONNECT_BOUND, LOOKUP_BOUND, MAX_LEASE, MAX_SEAL_INTERVAL,
    MIN_LEASE, MIN_SEAL_INTERVAL, Op, PATHS, QUOTE_AGE, QUOTE_AHEAD, READING_MAX_AGE,
    RECORDS_OUTAGE, RECOVERY_VERIFY_BOUND, REPLAY_CHUNK, REPLAY_CHUNK_BOUND, REQUEST_QUEUE,
    REQUESTS_PER_TURN, RESTORE_RENEW_EVERY, SAMPLE_EVERY, SESSION_BOUND, SIGN_IN_BOUND,
    SIGNED_REQUEST_WINDOW, SKIPS_PER_STEP, SNAPSHOT_BYTES_MAX, SNAPSHOT_EVERY, SNAPSHOT_RETRY,
    STATEMENT_BOUND, Step, TICK, TRUST_WAIT_LOG, Threshold, WEDGED, WRITER_TRANSACTION_BOUND,
    bucket_attempt, bucket_call, op_bound, threshold, worst_gap,
};

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn the_market_and_operational_timings_are_the_spec_values() {
    assert_eq!(MIN_SEAL_INTERVAL, ms(500), "rule 1");
    assert_eq!(MAX_SEAL_INTERVAL, ms(3_600_000), "rule 1");
    assert_eq!(RECORDS_OUTAGE, ms(5_000), "Records 3");
    assert_eq!(QUOTE_AGE, ms(10_000), "rule 3");
    assert_eq!(QUOTE_AHEAD, ms(1_000), "rule 3");
    assert_eq!(LAST_CLEAR_AGE, ms(600_000), "rule 3");
    assert_eq!(CUSTODY_PRICE_AGE, ms(300_000), "spec 1m section 3");
    assert_eq!(CLOCK_BOUND, ms(1), "Records 7");
    assert_eq!(ARCHIVE_EVERY, ms(250), "Records 3");
    assert_eq!(SAMPLE_EVERY, ms(60_000), "Records 7");
    assert_eq!(SNAPSHOT_EVERY, ms(3_600_000), "Records 6");
    assert_eq!(SNAPSHOT_RETRY, ms(60_000), "Records 6");
    assert_eq!(RECOVERY_VERIFY_BOUND, ms(1_200_000), "plan 1zp");
    assert_eq!(RESTORE_RENEW_EVERY, ms(1_000), "plan 1zp");
    assert_eq!(TICK, ms(50), "server loop");
    assert_eq!(WEDGED, ms(5_000), "server loop");
    assert_eq!(ANSWER_WAIT, ms(6_000), "rule 15");
    assert_eq!(SKIPS_PER_STEP, 1_000, "server loop");
    assert_eq!(REQUESTS_PER_TURN, 1, "server loop");
    assert_eq!(REQUEST_QUEUE, 1_024, "server loop");
    assert_eq!(HISTORY_PAGE_MAX, 1_000, "rule 15");
    assert_eq!(ADDRESS_WINDOW, ms(1_000), "rule 15 limits");
    assert_eq!(ADDRESS_SWEEP_EVERY, ms(1_000), "rule 15 limits");
    assert_eq!(ADDRESS_BUCKETS_BEFORE_SWEEP, 10_000, "rule 15 limits");
    assert_eq!(ADDRESS_BUCKETS_MAX, 100_000, "rule 15 limits");
    assert_eq!(SIGNED_REQUEST_WINDOW, ms(5_000), "rule 15");
}

#[test]
fn the_clock_feed_and_io_timings_are_the_spec_values() {
    assert_eq!(CHRONY_EVERY, ms(200));
    assert_eq!(CHRONY_READ_BOUND, ms(500));
    assert_eq!(READING_MAX_AGE, ms(1_500));
    assert_eq!(CHRONY_PROBE_FOR, ms(10_000));
    assert_eq!(TRUST_WAIT_LOG, ms(10_000));
    assert_eq!(FEED_EVERY, ms(1_000));
    assert_eq!(FEED_FETCH_BOUND, ms(2_000));
    assert_eq!(FEED_BODY_MAX, 64 * 1024);
    assert_eq!(SNAPSHOT_BYTES_MAX, 512 * 1024 * 1024, "plan 1zz S1");
    assert_eq!(MIN_LEASE, ms(15_000));
    assert_eq!(DEFAULT_LEASE, ms(15_000));
    assert_eq!(MAX_LEASE, ms(3_600_000));
    assert_eq!(STATEMENT_BOUND, ms(2_500));
    assert_eq!(LOOKUP_BOUND, ms(2_500));
    assert_eq!(KRATOS_BOUND, ms(5_000));
    assert_eq!(SIGN_IN_BOUND, ms(6_000));
    assert_eq!(
        CSRF_PREVIOUS_FOR,
        ms(86_400_000),
        "the old CSRF key holds a day"
    );
    assert!(
        KRATOS_BOUND < SIGN_IN_BOUND,
        "whoami fits inside a session sign-in"
    );
    assert!(
        KRATOS_BOUND < ANSWER_WAIT,
        "the proxy answers within the answer wait"
    );
    assert_eq!(BLOCKER_GRACE, ms(5_000));
    assert_eq!(ACQUIRE_POLL, ms(250));
    assert_eq!(CONNECT_BOUND, ms(5_000));
    assert_eq!(LEASE_CONNECT_BOUND, ms(15_000));
    assert_eq!(INSTALL_BOUND, ms(15_000));
    assert_eq!(INSTALL_LEASE, ms(15_000));
    assert_eq!(BUCKET_ATTEMPT_MAX, ms(3_000));
    assert_eq!(WRITER_TRANSACTION_BOUND, ms(2_000));
    assert_eq!(LEASE_ACQUIRE_BOUND, ms(8_000));
    assert_eq!(SESSION_BOUND, ms(5_000));
}

#[test]
fn a_bucket_attempt_is_the_lesser_of_3_s_and_an_eighth_and_a_call_a_quarter() {
    assert_eq!(bucket_attempt(ms(10_000)), ms(1_250));
    assert_eq!(bucket_attempt(ms(15_000)), ms(1_875));
    assert_eq!(bucket_attempt(ms(24_000)), ms(3_000));
    assert_eq!(bucket_attempt(ms(60_000)), ms(3_000));
    assert_eq!(bucket_call(ms(10_000)), ms(2_500));
    assert_eq!(bucket_call(ms(15_000)), ms(3_750));
    assert_eq!(bucket_call(ms(3_600_000)), ms(900_000));
}

#[test]
fn a_commit_checks_at_a_third_and_a_unit_at_a_tenth() {
    assert_eq!(threshold(Threshold::Commit, ms(15_000)), ms(5_000));
    assert_eq!(
        threshold(Threshold::Commit, ms(10_000)),
        Duration::new(3, 333_333_333)
    );
    assert_eq!(threshold(Threshold::Unit, ms(15_000)), ms(1_500));
    assert_eq!(threshold(Threshold::Unit, ms(10_000)), ms(1_000));
}

#[test]
fn a_statement_outlasts_the_writer_roles_own_bound() {
    assert!(STATEMENT_BOUND > WRITER_TRANSACTION_BOUND);
}

#[test]
fn a_get_is_a_call_and_its_body_read_and_a_put_a_call_and_the_get_after_a_412() {
    assert_eq!(op_bound(Op::Statement, ms(10_000)), STATEMENT_BOUND);
    assert_eq!(op_bound(Op::ChronyRead, ms(10_000)), CHRONY_READ_BOUND);
    assert_eq!(op_bound(Op::BucketGet, ms(10_000)), ms(3_750));
    assert_eq!(op_bound(Op::BucketPut, ms(10_000)), ms(6_250));
    assert_eq!(op_bound(Op::BucketGet, ms(40_000)), ms(13_000));
    assert_eq!(op_bound(Op::BucketPut, ms(40_000)), ms(23_000));
}

const fn step(threshold: Threshold, op: Op) -> Step {
    Step { threshold, op }
}

#[test]
fn the_worst_gap_waits_the_longer_of_the_threshold_and_the_last_renewal_then_the_operation_and_the_next_renewal()
 {
    let lease = ms(10_000);
    assert_eq!(
        worst_gap(
            &[
                step(Threshold::Commit, Op::Statement),
                step(Threshold::Commit, Op::ChronyRead)
            ],
            lease
        ),
        Duration::new(3, 333_333_333) + ms(2_500) + ms(2_500),
        "a third outlasts the renewal's own 2.5 s"
    );
    assert_eq!(
        worst_gap(
            &[
                step(Threshold::Unit, Op::BucketPut),
                step(Threshold::Commit, Op::Statement)
            ],
            lease
        ),
        ms(2_500) + ms(6_250) + ms(2_500),
        "a tenth is shorter than the renewal it follows, which can take 2.5 s to return"
    );
    assert_eq!(
        worst_gap(&[], lease),
        ms(5_000),
        "a path with no operation still waits out one renewal and sends the next"
    );
}

#[test]
fn a_snapshot_put_at_the_commit_third_would_outlast_the_floor_lease() {
    assert!(worst_gap(&[step(Threshold::Commit, Op::BucketPut)], MIN_LEASE) > MIN_LEASE);
}

#[test]
fn the_lease_held_paths_are_all_modelled() {
    let names: Vec<&str> = PATHS.iter().map(|p| p.name).collect();
    assert_eq!(
        names,
        [
            "request",
            "seal",
            "snapshot",
            "finals",
            "archive",
            "reconcile",
            "start",
        ]
    );
    for path in PATHS {
        assert!(
            !path.steps.is_empty(),
            "{} runs at least one operation",
            path.name
        );
    }
}

#[test]
fn every_bucket_call_is_checked_at_the_unit_threshold() {
    for path in PATHS {
        for s in path.steps {
            if matches!(s.op, Op::BucketGet | Op::BucketPut) {
                assert_eq!(s.threshold, Threshold::Unit, "{}: {s:?}", path.name);
            }
        }
    }
}

#[test]
fn every_path_fits_in_every_allowed_lease() {
    let mut lease = MIN_LEASE;
    while lease <= MAX_LEASE {
        for path in PATHS {
            let gap = worst_gap(path.steps, lease);
            assert!(
                gap < lease,
                "{}: a gap of {gap:?} outlasts a lease of {lease:?}",
                path.name
            );
        }
        lease += ms(1);
    }
}

fn gap(name: &str) -> Duration {
    let path = PATHS.iter().find(|p| p.name == name).expect("the path");
    worst_gap(path.steps, MIN_LEASE)
}

#[test]
fn the_start_pages_its_decode_and_replay_at_the_unit_threshold() {
    assert_eq!(DECODE_BOUND, ms(2_000), "spec 1e");
    assert_eq!(REPLAY_CHUNK_BOUND, ms(1_000), "spec 1e");
    assert_eq!(REPLAY_CHUNK, 1_000, "spec 1e");
    assert_eq!(op_bound(Op::Decode, MIN_LEASE), DECODE_BOUND);
    assert_eq!(op_bound(Op::ReplayChunk, MIN_LEASE), REPLAY_CHUNK_BOUND);
    let start = PATHS
        .iter()
        .find(|p| p.name == "start")
        .expect("the start path");
    for op in [Op::Decode, Op::ReplayChunk] {
        assert!(
            start
                .steps
                .iter()
                .any(|s| s.op == op && s.threshold == Threshold::Unit),
            "the start checks at a tenth before {op:?}"
        );
    }
    assert!(
        !PATHS.iter().filter(|p| p.name != "start").any(|p| p
            .steps
            .iter()
            .any(|s| matches!(s.op, Op::Decode | Op::ReplayChunk))),
        "only the start decodes and replays"
    );
    assert_eq!(
        gap("start"),
        ms(10_625),
        "the bucket get, not the decode or a chunk, still sets the start's floor gap"
    );
}

#[test]
fn at_the_15_s_floor_the_archive_gap_is_14_375_s_and_the_seal_gap_10_s() {
    assert_eq!(gap("archive"), ms(14_375));
    assert_eq!(gap("snapshot"), ms(14_375));
    assert_eq!(gap("seal"), ms(10_000));
}

#[test]
fn a_10_s_lease_would_not_hold_a_put_after_a_renewal() {
    let archive = PATHS
        .iter()
        .find(|p| p.name == "archive")
        .expect("the archive path");
    assert!(worst_gap(archive.steps, ms(10_000)) > ms(10_000));
}

#[test]
fn the_start_path_holds_the_outcome_a_restored_sealed_book_owes() {
    let start = PATHS
        .iter()
        .find(|p| p.name == "start")
        .expect("the start path");
    assert!(
        start
            .steps
            .contains(&step(Threshold::Commit, Op::Statement)),
        "{start:?}"
    );
}

#[test]
fn the_start_path_holds_the_trust_read_after_the_lease_is_taken() {
    let start = PATHS
        .iter()
        .find(|p| p.name == "start")
        .expect("the start path");
    assert!(
        start.steps.contains(&step(Threshold::Unit, Op::ChronyRead)),
        "{start:?}"
    );
}

#[test]
fn a_503_asks_for_the_plan_1zg_waits_in_whole_seconds() {
    assert_eq!(fbx_budget::RETRY_AFTER, ms(2_000));
    assert_eq!(fbx_budget::RETRY_AFTER_OUTAGE, fbx_budget::RECORDS_OUTAGE);
    assert_eq!(fbx_budget::RETRY_AFTER_HELD, ms(60_000));
    for wait in [
        fbx_budget::RETRY_AFTER,
        fbx_budget::RETRY_AFTER_OUTAGE,
        fbx_budget::RETRY_AFTER_HELD,
    ] {
        assert_eq!(wait.subsec_nanos(), 0, "Retry-After is whole seconds");
        assert!(wait.as_secs() >= 1, "Retry-After asks for a wait");
    }
}

#[test]
fn a_start_serves_within_60_s_which_holds_a_lease_wait_and_an_hour_of_replay_chunks() {
    assert_eq!(
        fbx_budget::START_BOUND,
        ms(60_000),
        "plan 1j decision 2, approved 2026-11-28"
    );
    assert!(
        fbx_budget::START_BOUND > LEASE_CONNECT_BOUND.saturating_add(REPLAY_CHUNK_BOUND),
        "the start bound holds the lease wait and a replay chunk"
    );
}

#[test]
fn a_takeover_accepts_an_order_within_25_s_of_the_take_and_a_crash_within_60_s() {
    assert_eq!(
        fbx_budget::TAKEOVER_BOUND,
        ms(25_000),
        "plan 1zg section 5.5: a target, recorded against C4m"
    );
    assert!(fbx_budget::TAKEOVER_BOUND < fbx_budget::START_BOUND);
    assert!(
        fbx_budget::MIN_LEASE
            .saturating_add(fbx_budget::ACQUIRE_POLL)
            .saturating_add(fbx_budget::TAKEOVER_BOUND)
            .saturating_add(fbx_budget::RETRY_AFTER)
            < ms(60_000),
        "a crashed writer's lease, the standby's poll, the takeover and a client's retry fit the owner's 60 s (plan 1zg 5.1)"
    );
}

#[test]
fn the_connections_after_a_take_fit_in_the_lease_taken() {
    assert_eq!(
        fbx_budget::TAKEOVER_CONNECT_BOUND,
        ms(7_500),
        "plan 1zg section 5.1: half the shortest lease"
    );
    assert!(
        fbx_budget::TAKEOVER_CONNECT_BOUND
            .saturating_add(fbx_budget::CHRONY_READ_BOUND)
            .saturating_add(fbx_budget::STATEMENT_BOUND)
            .saturating_add(fbx_budget::STATEMENT_BOUND)
            < fbx_budget::MIN_LEASE,
        "the connections after the take, the trust read and the writer's first statement and renewal fit in the lease taken"
    );
    assert!(fbx_budget::TAKEOVER_CONNECT_BOUND < fbx_budget::TAKEOVER_BOUND);
}

#[test]
fn a_rollout_heavy_step_waits_for_idle_io_above_a_quiet_host_and_below_the_measured_stall() {
    let bound = std::hint::black_box(fbx_budget::HOST_ROLLOUT_IO_AVG10_MAX);
    assert!(
        bound > 6 && bound < 20,
        "a quiet host reads under 6 and the release that stalled the writer read 20 to 37"
    );
    assert!(
        fbx_budget::HOST_ROLLOUT_IO_POLL < fbx_budget::HOST_ROLLOUT_IO_WAIT,
        "a wait spans at least one poll"
    );
    assert!(
        fbx_budget::HOST_ROLLOUT_IO_WAIT < fbx_budget::HOST_BACKUP_ARCHIVE_BOUND,
        "the guard never holds a step longer than the archive's own time limit"
    );
}
