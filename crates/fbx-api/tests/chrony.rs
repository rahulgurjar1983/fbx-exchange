#![doc = "Reading chrony's tracking report into the clock's health (spec 1 Records 7): the offset, an error bound of |offset| + root dispersion + half the root delay, and sync, a leap second chrony announces counting as lost sync; a reading that goes stale, a failed read and an unsynchronised reading are faults that claim no error bound; a reading is as old as the read that took it; a clock fed by chronyc reads it on demand."]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fbx_api::{ChronyError, Clock, ClockHealth, SystemClock, parse_tracking, read_within_bound};

const UNSYNCED: &str = "00000000,,0,0.000000000,0.000000000,0.000000000,0.000000000,0.000,0.000,0.000,1.000000000,1.000000000,0.0,Not synchronised";
const DISPERSED: &str = "CB007125,203.0.113.37,2,1793842916.137732219,-0.002591309,-0.000243234,0.000243234,0.000,-22.693,1000000.000,0.007334699,13.497409821,2.0,Normal";
const HEALTHY: &str = "A9FEA97B,169.254.169.123,4,1793842916.137732219,0.000000412,0.000000150,0.000000900,-8.124,0.001,0.010,0.000022000,0.000106000,16.0,Normal";

#[test]
fn an_unsynchronised_chrony_is_a_fault() {
    let health = parse_tracking(UNSYNCED).expect("chrony 4.6.1's own line");
    assert!(!health.synced);
    assert!(health.is_fault());
    assert_eq!(health.error_ns, u64::MAX, "no bound is claimed");
}

#[test]
fn a_leap_second_chrony_announces_is_lost_sync() {
    for leap in ["Insert second", "Delete second"] {
        let health =
            parse_tracking(&HEALTHY.replace("Normal", leap)).expect("chrony's own leap status");
        assert!(!health.synced, "{leap}");
        assert!(health.is_fault(), "{leap}");
        assert_eq!(health.error_ns, u64::MAX, "{leap}: no bound is claimed");
    }
}

#[test]
fn the_offset_is_the_clock_minus_utc_and_the_error_bounds_it() {
    let health = parse_tracking(DISPERSED).expect("chrony 4.6.1's own line");
    assert_eq!(
        health,
        ClockHealth {
            offset_ns: 2_591_309,
            error_ns: 2_591_309 + 13_497_409_821 + 3_667_350,
            synced: true,
        }
    );
    assert!(health.is_fault(), "13.5 s of dispersion is far over 1 ms");
}

#[test]
fn a_clock_synced_to_a_near_source_is_healthy() {
    let health = parse_tracking(HEALTHY).expect("a tracking line");
    assert_eq!(
        health,
        ClockHealth {
            offset_ns: -412,
            error_ns: 412 + 106_000 + 11_000,
            synced: true,
        }
    );
    assert!(!health.is_fault());
}

#[test]
fn a_line_chrony_would_not_write_is_refused() {
    let short = HEALTHY.rsplit_once(',').expect("fields").0;
    let bad_number = HEALTHY.replace("0.000000412", "0.00000041x");
    let bad_leap = HEALTHY.replace("Normal", "Sometimes");
    let too_fine = HEALTHY.replace("0.000000412", "0.0000004121");
    for line in [short, &bad_number, &bad_leap, &too_fine, ""] {
        assert!(parse_tracking(line).is_err(), "{line:?}");
    }
    assert!(
        parse_tracking(&format!("{HEALTHY}\n")).is_ok(),
        "chronyc ends with a newline"
    );
}

#[test]
fn a_fed_clock_whose_last_reading_is_stale_is_in_a_fault() {
    let clock = SystemClock::fed(Duration::from_millis(200));
    assert!(clock.health().is_fault(), "no reading yet");
    let good = parse_tracking(HEALTHY).expect("a tracking line");
    clock.set_health(good);
    assert_eq!(clock.health(), good);
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the 200 ms reading age pass in real time so the last reading is stale"
    )]
    std::thread::sleep(Duration::from_millis(300));
    assert!(clock.health().is_fault());
}

#[test]
fn a_fed_clock_with_no_fresh_reading_claims_no_error_bound() {
    let clock = SystemClock::fed(Duration::from_millis(200));
    assert_eq!(clock.health().error_ns, u64::MAX, "no reading yet");
    clock.set_health(parse_tracking(HEALTHY).expect("a tracking line"));
    #[expect(
        clippy::disallowed_methods,
        reason = "lets the 200 ms reading age pass in real time so the last reading is stale"
    )]
    std::thread::sleep(Duration::from_millis(300));
    let stale = clock.health();
    assert!(!stale.synced);
    assert_eq!(stale.error_ns, u64::MAX, "a stale reading is not a bound");
}

#[test]
fn a_failed_read_is_a_fault_at_once() {
    let clock = SystemClock::fed(Duration::from_mins(1));
    clock.set_health(parse_tracking(HEALTHY).expect("a tracking line"));
    assert!(!clock.health().is_fault());
    clock.set_failed();
    let failed = clock.health();
    assert!(failed.is_fault(), "a failed read does not wait to go stale");
    assert_eq!(failed.error_ns, u64::MAX);
}

#[test]
fn a_reading_is_as_old_as_the_read_that_took_it() {
    let clock = SystemClock::fed(Duration::from_millis(200));
    let began = Instant::now()
        .checked_sub(Duration::from_millis(250))
        .expect("the machine has been up 250 ms");
    clock.set_health_as_of(parse_tracking(HEALTHY).expect("a tracking line"), began);
    assert!(
        clock.health().is_fault(),
        "a read that began 250 ms ago is older than 200 ms, however late it finished"
    );
}

#[test]
fn an_unsynchronised_reading_claims_no_error_bound() {
    let clock = SystemClock::fed(Duration::from_mins(1));
    clock.set_health(ClockHealth {
        offset_ns: 0,
        error_ns: 0,
        synced: false,
    });
    assert_eq!(clock.health().error_ns, u64::MAX);
}

fn chronyc(dir: &Path, line: &str, exit: u8) -> PathBuf {
    std::fs::write(dir.join("tracking"), format!("{line}\n")).expect("a file");
    std::fs::write(dir.join("exit"), format!("{exit}\n")).expect("a file");
    let program = dir.join("chronyc");
    if !program.exists() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/chronyc");
        std::os::unix::fs::symlink(fixture, &program).expect("a link to the fixture");
    }
    program
}

#[tokio::test]
async fn a_clock_fed_by_chronyc_takes_a_reading_when_checked() {
    let dir = tempfile::tempdir().expect("a directory");
    let path = chronyc(dir.path(), HEALTHY, 0);
    let clock = SystemClock::from_chronyc(path.display().to_string(), Duration::from_mins(1))
        .read_bound(Duration::from_mins(1));
    assert!(clock.health().is_fault(), "no reading yet");
    assert!(clock.check().await, "a reading was taken");
    assert_eq!(
        clock.health(),
        parse_tracking(HEALTHY).expect("a tracking line")
    );
    chronyc(dir.path(), UNSYNCED, 0);
    assert!(clock.check().await);
    assert!(
        clock.health().is_fault(),
        "the check read chrony now, not a minute-old reading"
    );
}

#[tokio::test]
async fn a_chronyc_that_fails_when_checked_is_a_fault_at_once() {
    let dir = tempfile::tempdir().expect("a directory");
    let path = chronyc(dir.path(), HEALTHY, 0);
    let clock = SystemClock::from_chronyc(path.display().to_string(), Duration::from_mins(1))
        .read_bound(Duration::from_mins(1));
    assert!(clock.check().await);
    assert!(!clock.health().is_fault());
    chronyc(dir.path(), HEALTHY, 1);
    assert!(clock.check().await);
    let failed = clock.health();
    assert!(failed.is_fault(), "a failed read, well inside the minute");
    assert_eq!(failed.error_ns, u64::MAX);
}

#[tokio::test]
async fn a_chronyc_read_past_the_clocks_own_bound_is_a_fault() {
    let dir = tempfile::tempdir().expect("a directory");
    let path = chronyc(dir.path(), HEALTHY, 0);
    std::fs::write(dir.path().join("mode"), "slow\n").expect("a file");
    let clock = SystemClock::from_chronyc(path.display().to_string(), Duration::from_mins(1))
        .read_bound(Duration::from_millis(10));
    assert_eq!(
        clock.refresh().await,
        Err(ChronyError::Unavailable(
            "chronyc took over 10 ms".to_owned()
        )),
        "a 100 ms read is past this clock's own 10 ms bound however idle the box, and the refusal names that bound"
    );
    assert!(clock.health().is_fault());
}

#[tokio::test]
async fn a_clock_with_fixed_health_takes_no_reading_when_checked() {
    let clock = SystemClock::with_health(parse_tracking(HEALTHY).expect("a tracking line"));
    assert!(!clock.check().await);
}

#[test]
fn a_reading_from_an_older_read_does_not_replace_a_newer_one() {
    let clock = SystemClock::fed(Duration::from_mins(1));
    let now = Instant::now();
    let earlier = now
        .checked_sub(Duration::from_millis(200))
        .expect("the machine has been up 200 ms");
    clock.set_health_as_of(parse_tracking(UNSYNCED).expect("chrony's own line"), now);
    clock.set_health_as_of(parse_tracking(HEALTHY).expect("a tracking line"), earlier);
    assert!(
        clock.health().is_fault(),
        "a read that began earlier and finished later is older news"
    );
    clock.set_failed_as_of(earlier);
    clock.set_health_as_of(parse_tracking(HEALTHY).expect("a tracking line"), now);
    assert!(!clock.health().is_fault());
    clock.set_failed_as_of(earlier);
    assert!(
        !clock.health().is_fault(),
        "an older failed read does not undo a newer good one"
    );
}

#[test]
fn a_failed_read_keeps_the_last_measured_offset() {
    let clock = SystemClock::fed(Duration::from_mins(1));
    let good = parse_tracking(HEALTHY).expect("a tracking line");
    clock.set_health(good);
    clock.set_failed();
    let failed = clock.health();
    assert_eq!(
        (failed.offset_ns, failed.error_ns, failed.synced),
        (good.offset_ns, u64::MAX, false)
    );
}

#[tokio::test(start_paused = true)]
async fn a_read_inside_the_bound_is_a_reading_and_one_past_it_is_unavailable() {
    let healthy = parse_tracking(HEALTHY).expect("a tracking line");
    for millis in [0, 320, 499] {
        let health = read_within_bound(async move {
            #[expect(
                clippy::disallowed_methods,
                reason = "a chronyc read that takes `millis` on the paused tokio clock"
            )]
            tokio::time::sleep(Duration::from_millis(millis)).await;
            Ok(HEALTHY.to_owned())
        })
        .await
        .unwrap_or_else(|e| panic!("a {millis} ms read is inside the bound: {e}"));
        assert_eq!(health, healthy);
    }
    for millis in [501, 600, 30_000] {
        let late = read_within_bound(async move {
            #[expect(
                clippy::disallowed_methods,
                reason = "a chronyc read that takes `millis` on the paused tokio clock"
            )]
            tokio::time::sleep(Duration::from_millis(millis)).await;
            Ok(HEALTHY.to_owned())
        })
        .await
        .expect_err("a read past the bound is unavailable");
        assert!(
            matches!(late, ChronyError::Unavailable(_)),
            "{millis} ms: {late}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_read_that_fails_or_misreads_inside_the_bound_is_what_it_is() {
    let failed = read_within_bound(async {
        #[expect(
            clippy::disallowed_methods,
            reason = "a chronyc read that fails after 100 ms on the paused tokio clock"
        )]
        tokio::time::sleep(Duration::from_millis(100)).await;
        Err(ChronyError::Unavailable("chronyc exited with 1".to_owned()))
    })
    .await
    .expect_err("a failed read");
    assert_eq!(
        failed,
        ChronyError::Unavailable("chronyc exited with 1".to_owned())
    );
    let garbage = read_within_bound(async { Ok("not a tracking line".to_owned()) })
        .await
        .expect_err("a line chrony would not write");
    assert!(matches!(garbage, ChronyError::Broken(_)), "{garbage}");
}
