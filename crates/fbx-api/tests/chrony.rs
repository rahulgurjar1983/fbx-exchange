#![doc = "Reading chrony's tracking report into the clock's health (spec 1 Records 7): the offset, an error bound of |offset| + root dispersion + half the root delay, and sync; a reading that goes stale is a fault."]

use std::time::Duration;

use fbx_api::{Clock, ClockHealth, SystemClock, parse_tracking};

const UNSYNCED: &str = "00000000,,0,0.000000000,0.000000000,0.000000000,0.000000000,0.000,0.000,0.000,1.000000000,1.000000000,0.0,Not synchronised";
const DISPERSED: &str = "77120625,119.18.6.37,2,1793842916.137732219,-0.002591309,-0.000243234,0.000243234,0.000,-22.693,1000000.000,0.007334699,13.497409821,2.0,Normal";
const HEALTHY: &str = "A9FEA97B,169.254.169.123,4,1793842916.137732219,0.000000412,0.000000150,0.000000900,-8.124,0.001,0.010,0.000022000,0.000106000,16.0,Normal";

#[test]
fn an_unsynchronised_chrony_is_a_fault() {
    let health = parse_tracking(UNSYNCED).expect("chrony 4.6.1's own line");
    assert!(!health.synced);
    assert!(health.is_fault());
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
    std::thread::sleep(Duration::from_millis(300));
    assert!(clock.health().is_fault());
}

#[test]
fn a_fed_clock_with_no_fresh_reading_claims_no_error_bound() {
    let clock = SystemClock::fed(Duration::from_millis(200));
    assert_eq!(clock.health().error_ns, u64::MAX, "no reading yet");
    clock.set_health(parse_tracking(HEALTHY).expect("a tracking line"));
    std::thread::sleep(Duration::from_millis(300));
    let stale = clock.health();
    assert!(!stale.synced);
    assert_eq!(stale.error_ns, u64::MAX, "a stale reading is not a bound");
}
