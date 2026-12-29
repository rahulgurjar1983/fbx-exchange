//! Public names reserve common digit substitutions of staff names.

use fbx_api::leaderboard::{NameFault, check_name};

#[test]
fn digit_substitutions_do_not_pass_as_a_staff_public_name() {
    assert_eq!(check_name("0fficial"), Err(NameFault::Blocked));
    assert_eq!(check_name("5upp0rt-2"), Err(NameFault::Blocked));
    assert_eq!(check_name("DayTrader-7"), Ok(()));
}
