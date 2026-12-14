use super::*;

/// Plan 1zs slice 0: the writer refuses a limits map with `deposit_day` until slice 1 books it.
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

/// Spec 1m section 2 and plan 1zt (issue #334): a suspense entry that arrived at a seat's
/// deposit address is credited out only to that seat.
const BOUND_SEAT: &str = "a suspense entry with a bound seat is credited only to that seat";

fn index_of(records: &[Record], kind: &str, also: &str) -> usize {
    records
        .iter()
        .position(|r| {
            let line = r.to_line().expect("line");
            line.contains(&format!("\"kind\":\"{kind}\"")) && line.contains(also)
        })
        .unwrap_or_else(|| panic!("the mainnet vectors hold a {kind} with {also}"))
}

fn with_account(record: &Record, account: Option<AccountId>) -> (Option<AccountId>, Body) {
    (account, record.body.clone())
}

#[tokio::test]
async fn over_limit_credit_out_needs_room_and_the_original_seat() {
    let records = pilot_records();
    let credit_out = index_of(&records, "suspense_credited", "over-limit deposit");
    let stopped_out = index_of(
        &records,
        "suspense_credited",
        "held while the rail was paused",
    );
    let seat = records[credit_out].account;
    let enrolled: serde_json::Value = serde_json::from_str(
        &records[index_of(&records, "pilot_account_enrolled", "\"seat\":\"retail-2\"")]
            .to_line()
            .expect("line"),
    )
    .expect("JSON");
    let other = Some(AccountId::new(
        u128::from_str_radix(enrolled["body"]["account"].as_str().expect("account"), 16)
            .expect("hex"),
    ));
    assert_ne!(seat, other, "two seats");
    crate::replay::replay(
        &records[..credit_out.checked_add(3).expect("index")],
        &mut Free,
    )
    .await
    .expect("the over_limit entry credited out to its own seat");
    let wrong = zr::mainnet_with(credit_out, &[with_account(&records[credit_out], other)]);
    let refused = crate::replay::replay(&wrong, &mut Free)
        .await
        .expect_err("an over_limit entry credited out to another seat");
    assert!(refused.to_string().contains(BOUND_SEAT), "{refused}");
    let wrong = zr::mainnet_with(stopped_out, &[with_account(&records[stopped_out], other)]);
    let refused = crate::replay::replay(&wrong, &mut Free)
        .await
        .expect_err("a rail_stopped entry credited out to another seat");
    assert!(refused.to_string().contains(BOUND_SEAT), "{refused}");
    let limits = index_of(&records, "limits_changed", "\"limits\"");
    let no_room = zr::changed(&records[limits], &[0, 1], |body| {
        body["limits"]["USDT"]["net"] = "36000000".into();
        body["nonce"] = "abababababababababababababababab".into();
    });
    let full = zr::mainnet_with(
        credit_out,
        &[no_room, with_account(&records[credit_out], seat)],
    );
    let refused = crate::replay::replay(&full, &mut Free)
        .await
        .expect_err("a credit out with no room in net");
    assert!(
        refused
            .to_string()
            .contains("a credit out past the asset's net deposit cap"),
        "{refused}"
    );
}
