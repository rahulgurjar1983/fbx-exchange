#![doc = "The S1 fixing and covered-call settlement vectors."]

use fbx_journal::{OptionFixingFailure, OptionSource, UtcMicros, option_mark};
use fbx_verifier::{CoverPayment, ExpirySample, covered_call_payment, option_fixing};

const MINUTE: u64 = 60_000_000;
const E: u64 = 1_799_395_200_000_000;
const LISTING: u64 = 3;
const ANCHOR: u64 = 10_000_000;

fn quote(price: &str, slot: u64) -> OptionSource {
    OptionSource::Quote {
        bid: price.to_owned(),
        ask: price.to_owned(),
        bid_size_sats: 1,
        ask_size_sats: 1,
        provider_time: UtcMicros::new(slot),
        received_time: UtcMicros::new(slot),
        sequence: None,
    }
}

fn window(
    anchor_age: u64,
    later: u64,
    mut sources: impl FnMut(u64, u64) -> [OptionSource; 2],
) -> Vec<ExpirySample> {
    (0..(anchor_age + later))
        .map(|i| {
            let slot = E - anchor_age * MINUTE + MINUTE / 2 + i * MINUTE;
            ExpirySample {
                record: 2 + i * 2,
                slot: UtcMicros::new(slot),
                sources: if i == 0 {
                    [quote("100000", slot), quote("100000", slot)]
                } else {
                    sources(i, slot)
                },
            }
        })
        .collect()
}

#[test]
fn uses_each_s1_ladder_step_and_the_first_eligible_minute() {
    let missing = |_| [OptionSource::Missing, OptionSource::Missing];
    let dual = |slot| [quote("140000", slot), quote("140000", slot)];
    let expiry = UtcMicros::new(E);
    let deadline = UtcMicros::new(E + 360 * MINUTE);
    let cases = [
        (
            window(31, 0, |_, slot| dual(slot)),
            1,
            14_000_000,
            E,
            (1 << 30) - 1,
        ),
        (
            window(31, 0, |_, slot| {
                [quote("99700", slot), quote("100300", slot)]
            }),
            2,
            9_970_000,
            E,
            (1 << 30) - 1,
        ),
        (window(40, 0, |_, slot| missing(slot)), 4, ANCHOR, E, 0),
        (
            window(130, 360, |i, slot| {
                if i >= 130 + 332 {
                    dual(slot)
                } else {
                    missing(slot)
                }
            }),
            6,
            14_000_000,
            deadline.get(),
            (1 << 30) - 4,
        ),
        (
            window(130, 360, |_, slot| missing(slot)),
            7,
            ANCHOR,
            deadline.get(),
            0,
        ),
        (window(1441, 0, |_, slot| missing(slot)), 7, ANCHOR, E, 0),
    ];
    for (samples, step, price, evaluated_at, mask) in cases {
        let fixing = option_fixing(expiry, LISTING, &samples, deadline)
            .expect("evidence is valid")
            .expect("a due fixing");
        assert_eq!(fixing.step, step);
        assert_eq!(fixing.price_cents, u128::from(price));
        assert_eq!(fixing.evaluated_at.get(), evaluated_at);
        assert_eq!(fixing.valid_slots, mask);
        assert_eq!(fixing.earlier_failures.len(), usize::from(step - 1));
    }
}

#[test]
fn cover_rounds_once_and_cash_is_allocated_in_surviving_long_order() {
    let full = covered_call_payment(10_000_000, 14_000_000, 40_000_000).expect("covered");
    assert_eq!(
        full,
        CoverPayment {
            payout_micros: 40_000_000,
            long_cash: 40_000_000,
            long_sats: 0,
            house_sats: 28_572,
            release_sats: 71_428,
        }
    );
    let split =
        covered_call_payment(10_000_000, 2_000_000_000_000, 9_850_000_000).expect("covered");
    assert_eq!(
        split,
        CoverPayment {
            payout_micros: 19_999_900_000_000,
            long_cash: 9_850_000_000,
            long_sats: 99_951,
            house_sats: 49,
            release_sats: 0,
        }
    );
    let earlier = covered_call_payment(10_000_000, 1_010_000_000, 10_000_000_000).expect("covered");
    let later = covered_call_payment(
        10_000_000,
        1_010_000_000,
        10_000_000_000 - earlier.long_cash,
    )
    .expect("covered");
    assert_eq!(
        (earlier.long_cash, earlier.house_sats, earlier.release_sats),
        (10_000_000_000, 99_010, 990)
    );
    assert_eq!(
        (later.long_cash, later.long_sats, later.release_sats),
        (0, 99_010, 990)
    );
    let at_strike = covered_call_payment(10_000_000, 10_000_000, 0).expect("covered");
    assert_eq!(
        at_strike,
        CoverPayment {
            payout_micros: 0,
            long_cash: 0,
            long_sats: 0,
            house_sats: 0,
            release_sats: 100_000,
        }
    );
    assert!(covered_call_payment(100_000, 100_000_000_000_001, 0).is_none());
}

#[test]
fn version_one_mark_matches_mpfr_on_both_sides_of_a_rounding_boundary() {
    let expiry = UtcMicros::new(E);
    let slot = UtcMicros::new(E - 1_830_000_000);
    for (index, ticks, band) in [
        (10_000_000, 21, [15, 27]),
        (10_000_451, 21, [15, 27]),
        (10_000_452, 22, [16, 28]),
    ] {
        let mark = option_mark(expiry, slot, 10_000_000, index, &[]).expect("mark");
        assert_eq!(mark.volatility_ppm, 700_000);
        assert_eq!(mark.mark_ticks, ticks);
        assert_eq!(mark.band_ticks, band);
    }
}

#[test]
fn fixing_checks_quote_age_gaps_and_the_exact_price_domain() {
    let slot = E - MINUTE / 2;
    let mut last_usable = quote("1000000000000", slot);
    let OptionSource::Quote { provider_time, .. } = &mut last_usable else {
        unreachable!()
    };
    *provider_time = UtcMicros::new(slot - 10_000_000);
    let sample = ExpirySample {
        record: 1,
        slot: UtcMicros::new(slot),
        sources: [last_usable.clone(), quote("1000000000000", slot)],
    };
    assert_eq!(sample.dual_index(), Some(100_000_000_000_000));
    let mut too_old = sample.clone();
    let OptionSource::Quote { provider_time, .. } = &mut too_old.sources[0] else {
        unreachable!()
    };
    *provider_time = UtcMicros::new(slot - 10_000_001);
    assert!(too_old.check().is_err());
    let mut too_large = sample.clone();
    too_large.sources[0] = quote("1000000000000.01", slot);
    assert!(too_large.check().is_err());
    let mut too_late = sample;
    let OptionSource::Quote { received_time, .. } = &mut too_late.sources[0] else {
        unreachable!()
    };
    *received_time = UtcMicros::new(slot + 1);
    assert!(too_late.check().is_err());

    let expiry = UtcMicros::new(E);
    let samples = window(31, 0, |i, slot| {
        if (10..13).contains(&i) {
            [quote("100000", slot), OptionSource::OutOfDomain]
        } else {
            [quote("100000", slot), quote("100000", slot)]
        }
    });
    let fixed = option_fixing(expiry, LISTING, &samples, expiry)
        .expect("valid slots")
        .expect("fix");
    assert_eq!(fixed.step, 2);
    assert_eq!(fixed.earlier_failures, [OptionFixingFailure::Gap]);

    for (age, step) in [(60, 2), (70, 4), (120, 4)] {
        let samples = window(age, 0, |_, slot| {
            [quote("100000", slot), OptionSource::Missing]
        });
        let fixing = option_fixing(expiry, LISTING, &samples, expiry)
            .expect("valid slots")
            .expect("fix");
        assert_eq!(fixing.step, step);
    }
    let stale = window(121, 0, |_, _| {
        [OptionSource::Missing, OptionSource::Missing]
    });
    assert!(
        option_fixing(expiry, LISTING, &stale, expiry)
            .expect("valid gaps")
            .is_none()
    );
}
