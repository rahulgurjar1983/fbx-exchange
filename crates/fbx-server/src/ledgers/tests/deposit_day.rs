//! Plan 1zs slice 0: the writer refuses a limits map with `deposit_day` until slice 1 books it.

use super::*;

const LATER: &str = "a limits map with deposit_day waits for plan 1zs's slice 1";

fn with_deposit_day(record: &Record) -> Record {
    let mut value: serde_json::Value =
        serde_json::from_str(&record.to_line().expect("line")).expect("JSON");
    for asset in ["BTC", "ETH", "TRX", "USDT"] {
        let entry = &mut value["body"]["limits"][asset];
        entry["deposit_day"] = if asset == "BTC" || asset == "USDT" {
            entry["day"].clone()
        } else {
            serde_json::Value::Null
        };
    }
    Record::parse_line(&serde_json::to_string(&value).expect("JSON")).expect("a five-key record")
}

fn terms_of(record: &Record) -> &Custody {
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &record.body
    else {
        panic!("launch")
    };
    terms
}

#[test]
fn the_writer_refuses_a_launch_with_deposit_day_until_slice_1() {
    let records = pilot_records();
    check_pilot_launch(terms_of(&records[0]), true).expect("the four-key launch control");
    let five = with_deposit_day(&records[0]);
    let refused = check_pilot_launch(terms_of(&five), true)
        .expect_err("a launch with deposit_day waits for slice 1");
    assert!(refused.to_string().contains(LATER), "{refused}");
}

#[tokio::test]
async fn the_writer_refuses_a_limits_changed_with_deposit_day_until_slice_1() {
    let records = pilot_records();
    let at = records
        .iter()
        .position(|r| {
            r.to_line()
                .expect("line")
                .contains("\"kind\":\"limits_changed\"")
        })
        .expect("the mainnet vectors hold a limits_changed");
    crate::replay::replay(&records[..=at], &mut Free)
        .await
        .expect("the four-key limits_changed control");
    let mut planted = records[..at].to_vec();
    planted.push(with_deposit_day(&records[at]));
    let refused = crate::replay::replay(&planted, &mut Free)
        .await
        .expect_err("a limits_changed with deposit_day waits for slice 1");
    assert!(refused.to_string().contains(LATER), "{refused}");
}
