#![doc = "The timing table and the lease gap model (fbx-exchange spec 2)."]

use std::time::Duration;

use fbx_budget::{
    ACQUIRE_POLL, ADDRESS_BUCKETS_BEFORE_SWEEP, ADDRESS_BUCKETS_MAX, ADDRESS_SWEEP_EVERY,
    ADDRESS_WINDOW, ANSWER_WAIT, ARCHIVE_EVERY, BLOCKER_GRACE, BUCKET_ATTEMPT_MAX, CHRONY_EVERY,
    CHRONY_PROBE_FOR, CHRONY_READ_BOUND, CLOCK_BOUND, CONNECT_BOUND, DEFAULT_LEASE, FEED_BODY_MAX,
    FEED_EVERY, FEED_FETCH_BOUND, HISTORY_PAGE_MAX, INSTALL_BOUND, INSTALL_LEASE, LAST_CLEAR_AGE,
    LEASE_CONNECT_BOUND, LOOKUP_BOUND, MAX_LEASE, MIN_LEASE, Op, PATHS, QUOTE_AGE, QUOTE_AHEAD,
    READING_MAX_AGE, RECORDS_OUTAGE, SAMPLE_EVERY, SIGNED_REQUEST_WINDOW, SKIPS_PER_STEP,
    SNAPSHOT_EVERY, SNAPSHOT_RETRY, STATEMENT_BOUND, TICK, TRUST_WAIT_LOG, Threshold, WEDGED,
    bucket_attempt, bucket_call, op_bound, threshold, worst_gap,
};

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn the_market_and_operational_timings_are_the_spec_values() {
    assert_eq!(RECORDS_OUTAGE, ms(5_000), "Records 3");
    assert_eq!(QUOTE_AGE, ms(10_000), "rule 3");
    assert_eq!(QUOTE_AHEAD, ms(1_000), "rule 3");
    assert_eq!(LAST_CLEAR_AGE, ms(600_000), "rule 3");
    assert_eq!(CLOCK_BOUND, ms(1), "Records 7");
    assert_eq!(ARCHIVE_EVERY, ms(250), "Records 3");
    assert_eq!(SAMPLE_EVERY, ms(60_000), "Records 7");
    assert_eq!(SNAPSHOT_EVERY, ms(3_600_000), "Records 6");
    assert_eq!(SNAPSHOT_RETRY, ms(60_000), "Records 6");
    assert_eq!(TICK, ms(50), "server loop");
    assert_eq!(WEDGED, ms(5_000), "server loop");
    assert_eq!(ANSWER_WAIT, ms(6_000), "rule 15");
    assert_eq!(SKIPS_PER_STEP, 1_000, "server loop");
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
    assert_eq!(MIN_LEASE, ms(10_000));
    assert_eq!(DEFAULT_LEASE, ms(15_000));
    assert_eq!(MAX_LEASE, ms(3_600_000));
    assert_eq!(STATEMENT_BOUND, ms(2_500));
    assert_eq!(LOOKUP_BOUND, ms(2_500));
    assert_eq!(BLOCKER_GRACE, ms(5_000));
    assert_eq!(ACQUIRE_POLL, ms(250));
    assert_eq!(CONNECT_BOUND, ms(5_000));
    assert_eq!(LEASE_CONNECT_BOUND, ms(15_000));
    assert_eq!(INSTALL_BOUND, ms(15_000));
    assert_eq!(INSTALL_LEASE, ms(15_000));
    assert_eq!(BUCKET_ATTEMPT_MAX, ms(3_000));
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
fn each_operation_has_its_bound() {
    assert_eq!(op_bound(Op::Statement, ms(10_000)), STATEMENT_BOUND);
    assert_eq!(op_bound(Op::ChronyRead, ms(10_000)), CHRONY_READ_BOUND);
    assert_eq!(op_bound(Op::BucketCall, ms(10_000)), ms(2_500));
    assert_eq!(op_bound(Op::BucketCall, ms(20_000)), ms(5_000));
}

#[test]
fn the_worst_gap_is_the_threshold_the_longest_operation_and_the_renewal() {
    let lease = ms(10_000);
    assert_eq!(
        worst_gap(Threshold::Commit, &[Op::Statement, Op::ChronyRead], lease),
        Duration::new(3, 333_333_333) + ms(2_500) + ms(2_500)
    );
    assert_eq!(
        worst_gap(
            Threshold::Unit,
            &[Op::Statement, Op::BucketCall],
            ms(20_000)
        ),
        ms(2_000) + ms(5_000) + ms(2_500)
    );
    assert_eq!(
        worst_gap(Threshold::Unit, &[], lease),
        ms(1_000) + ms(2_500),
        "a path with no operation still renews"
    );
}

#[test]
fn a_gap_can_exceed_a_lease_so_the_check_below_is_not_vacuous() {
    assert!(worst_gap(Threshold::Commit, &[Op::BucketCall], ms(5_000)) > ms(5_000));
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
            !path.ops.is_empty(),
            "{} runs at least one operation",
            path.name
        );
    }
}

#[test]
fn every_path_fits_in_every_allowed_lease() {
    let mut lease = MIN_LEASE;
    while lease <= MAX_LEASE {
        for path in PATHS {
            let gap = worst_gap(path.threshold, path.ops, lease);
            assert!(
                gap < lease,
                "{}: a gap of {gap:?} outlasts a lease of {lease:?}",
                path.name
            );
        }
        lease += ms(1);
    }
}

#[test]
fn the_seal_path_at_the_floor_leaves_over_a_second() {
    let seal = PATHS
        .iter()
        .find(|p| p.name == "seal")
        .expect("the seal path");
    let gap = worst_gap(seal.threshold, seal.ops, MIN_LEASE);
    assert!(
        MIN_LEASE
            .checked_sub(gap)
            .is_some_and(|left| left > ms(1_000)),
        "{gap:?}"
    );
}
