//! Plan 1zzh V1, V15 and V18: the Money v0 launch-terms profile.

use fbx_journal::{Chain, Custody, Generation, Record, UtcMicros};
use serde_json::{Value, json};

const OPERATORS: [&str; 2] = [
    "792b2c4a97c91106cd7e61d38978e3a634b340d0cfdf97cd116f28f90ff06964",
    "e7854856b004a426f694186fd7f7f0595a0a32b0d6296c3f2de6dbf669d69683",
];
const TETHER: &str = "0xdac17f958d2ee523a2206206994597c13d831ec7";
const T0: u64 = 1_793_836_800_000_000;

fn rails() -> Value {
    json!([
        {"minimum": "10000", "rail": "BTC/bitcoin", "token": null},
        {"minimum": "0", "rail": "ETH/ethereum", "token": null},
        {"minimum": "1000000", "rail": "USDT/ethereum", "token": TETHER},
    ])
}

fn limits() -> Value {
    json!({
        "BTC": {"ceiling": "2100000000000000", "day": "50000", "deposit_day": "50000", "exchange_day": "50000", "net": "50000"},
        "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
        "TRX": {"ceiling": "1000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
        "USDT": {"ceiling": "1000000000000000000", "day": "20000000", "deposit_day": "20000000", "exchange_day": "20000000", "net": "20000000"},
    })
}

fn markets() -> Value {
    json!({"BTC-USDT": {"max_lots": 10000, "max_open": 200, "max_price": 10_000_000_000_u64, "max_value": "1000000000000", "min_price": 1}})
}

fn money_profile() -> Value {
    json!({"accounts": 1, "signer": "manual"})
}

fn terms(profile: Option<Value>) -> Value {
    let mut file = json!({
        "limits": limits(),
        "markets": markets(),
        "operators": [OPERATORS[0], OPERATORS[1]],
        "rails": rails(),
    });
    if let Some(profile) = profile {
        file["money_v0"] = profile;
    }
    file
}

fn money_terms() -> Value {
    terms(Some(money_profile()))
}

fn parse(file: &Value) -> Result<Custody, fbx_journal::JournalError> {
    Custody::from_launch_terms(file.to_string().as_bytes())
}

fn limits_with(asset: &str, limit: &str, value: &str) -> Value {
    let mut file = money_terms();
    file["limits"][asset][limit] = json!(value);
    file
}

fn one_above() -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
    vec![
        ("BTC", "deposit_day", "50000", "50001"),
        ("BTC", "day", "50000", "50001"),
        ("BTC", "exchange_day", "50000", "50001"),
        ("BTC", "net", "50000", "50001"),
        ("USDT", "deposit_day", "20000000", "20000001"),
        ("USDT", "day", "20000000", "20000001"),
        ("USDT", "exchange_day", "20000000", "20000001"),
        ("USDT", "net", "20000000", "20000001"),
    ]
}

#[test]
fn the_money_limits_are_50000_sat_and_20000000_micro_usdt() {
    parse(&money_terms()).expect("the money limits are taken at the cap");
    for (asset, limit, at, above) in one_above() {
        let taken = limits_with(asset, limit, at);
        parse(&taken).unwrap_or_else(|e| panic!("{asset} {limit} at {at} is refused: {e}"));
        let refused = parse(&limits_with(asset, limit, above))
            .expect_err("one unit above the cap is refused");
        assert!(
            refused.to_string().contains("cap is above its limit"),
            "{asset} {limit}: {refused}"
        );
    }
}

#[test]
fn a_money_journal_with_a_test_rail_is_refused() {
    let mixed = {
        let mut file = money_terms();
        file["rails"][0]["rail"] = json!("BTC/bitcoin-testnet4");
        file
    };
    let refused = parse(&mixed).expect_err("a mainnet and test rail mix is refused");
    assert!(
        refused
            .to_string()
            .contains("mainnet and test rails cannot be mixed"),
        "{refused}"
    );
    let test_only = {
        let mut file = money_terms();
        file["rails"] = json!([
            {"minimum": "10000", "rail": "BTC/bitcoin-testnet4", "token": null},
            {"minimum": "0", "rail": "ETH/ethereum-sepolia", "token": null},
            {"minimum": "1000000", "rail": "USDT/ethereum-sepolia", "token": "0xad83cea67955006af9c6f4c478eeacaf4545271a"},
        ]);
        file
    };
    let refused = parse(&test_only).expect_err("a Money v0 launch on test rails is refused");
    assert!(
        refused.to_string().contains("three mainnet rails"),
        "{refused}"
    );
    let short = {
        let mut file = money_terms();
        file["rails"] = json!([
            {"minimum": "10000", "rail": "BTC/bitcoin", "token": null},
            {"minimum": "1000000", "rail": "USDT/ethereum", "token": TETHER},
        ]);
        file
    };
    let refused = parse(&short).expect_err("a Money v0 launch without the ETH gas rail is refused");
    assert!(
        refused.to_string().contains("three mainnet rails"),
        "{refused}"
    );
    let wrong_token = {
        let mut file = money_terms();
        file["rails"][2]["token"] = json!("0x1111111111111111111111111111111111111111");
        file
    };
    let refused =
        parse(&wrong_token).expect_err("a Money v0 USDT rail with another token is refused");
    assert!(refused.to_string().contains("pinned contract"), "{refused}");
}

#[test]
fn a_money_launch_with_a_cap_above_the_limit_is_refused() {
    parse(&money_terms()).expect("the money launch at every cap is taken");
    for (asset, limit, at, above) in one_above() {
        parse(&limits_with(asset, limit, at))
            .unwrap_or_else(|e| panic!("{asset} {limit} at the limit is refused: {e}"));
        let refused = parse(&limits_with(asset, limit, above))
            .expect_err("one unit above the limit is refused");
        let text = refused.to_string();
        assert!(
            text.contains("cap is above its limit"),
            "{asset} {limit}: {text}"
        );
        assert!(
            text.contains(&format!("{asset} {limit} {above} ")),
            "the refusal names {asset} {limit} and its value: {text}"
        );
    }
    let mut four_key = money_terms();
    for asset in ["BTC", "ETH", "TRX", "USDT"] {
        four_key["limits"][asset]
            .as_object_mut()
            .expect("limits")
            .remove("deposit_day");
    }
    let refused = parse(&four_key).expect_err("a money launch without deposit_day is refused");
    assert!(refused.to_string().contains("cap is missing"), "{refused}");
    assert!(refused.to_string().contains("BTC deposit_day"), "{refused}");
}

#[test]
fn a_money_launch_with_one_operator_key_is_refused() {
    let one = {
        let mut file = money_terms();
        file["operators"] = json!([OPERATORS[0]]);
        file
    };
    let refused = parse(&one).expect_err("one operator key is refused");
    assert!(
        refused
            .to_string()
            .contains("operator keys are not two, rising and differing"),
        "{refused}"
    );
    let equal = {
        let mut file = money_terms();
        file["operators"] = json!([OPERATORS[0], OPERATORS[0]]);
        file
    };
    let refused = parse(&equal).expect_err("two equal operator keys are refused");
    assert!(
        refused
            .to_string()
            .contains("operator keys are not two, rising and differing"),
        "{refused}"
    );
    let fallen = {
        let mut file = money_terms();
        file["operators"] = json!([OPERATORS[1], OPERATORS[0]]);
        file
    };
    let refused = parse(&fallen).expect_err("falling operator keys are refused");
    assert!(
        refused
            .to_string()
            .contains("operator keys are not two, rising and differing"),
        "{refused}"
    );
    let not_a_point = {
        let mut file = money_terms();
        file["operators"] = json!([
            "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
            OPERATORS[1],
        ]);
        file
    };
    let refused = parse(&not_a_point).expect_err("a non-canonical operator key is refused");
    assert!(
        refused.to_string().contains("no canonical Ed25519 point"),
        "{refused}"
    );
}

#[test]
fn a_mainnet_launch_outside_the_money_profile_is_refused() {
    let without = terms(None);
    let refused = parse(&without).expect_err("a mainnet launch without the profile is refused");
    assert!(
        refused.to_string().contains("Money v0 profile"),
        "{refused}"
    );
    let mut pilot_limits = limits();
    pilot_limits["BTC"]["day"] = json!("1800000");
    pilot_limits["BTC"]["deposit_day"] = json!("180000");
    pilot_limits["BTC"]["exchange_day"] = json!("1800000");
    pilot_limits["BTC"]["net"] = json!("90000");
    pilot_limits["USDT"]["day"] = json!("1000000000");
    pilot_limits["USDT"]["deposit_day"] = json!("100000000");
    pilot_limits["USDT"]["exchange_day"] = json!("1000000000");
    pilot_limits["USDT"]["net"] = json!("50000000");
    let mut old_pilot = terms(None);
    old_pilot["limits"] = pilot_limits;
    let refused = parse(&old_pilot).expect_err("the plan 1zs mainnet launch is refused");
    assert!(
        refused.to_string().contains("Money v0 profile"),
        "{refused}"
    );
}

#[test]
fn a_money_launch_without_the_manual_signer_is_refused() {
    parse(&money_terms()).expect("the manual signer control is taken");
    let wrong = {
        let mut file = money_terms();
        file["money_v0"]["signer"] = json!("server");
        file
    };
    let refused = parse(&wrong).expect_err("a server signer is refused");
    assert!(
        refused.to_string().contains("signer is not manual"),
        "{refused}"
    );
    let missing = {
        let mut file = money_terms();
        file["money_v0"]
            .as_object_mut()
            .expect("profile")
            .remove("signer");
        file
    };
    let refused = parse(&missing).expect_err("a profile without a signer is refused");
    assert!(
        refused.to_string().contains("missing field `signer`"),
        "{refused}"
    );
    let not_an_object = {
        let mut file = terms(None);
        file["money_v0"] = json!(true);
        file
    };
    let refused = parse(&not_an_object).expect_err("a boolean profile is refused");
    assert!(
        refused
            .to_string()
            .contains("expected the Money v0 profile object"),
        "{refused}"
    );
}

#[test]
fn a_rejected_signer_value_is_not_echoed() {
    parse(&money_terms()).expect("the manual signer control is taken");
    let secret = "a secret pasted where the signer belongs";
    let mut file = money_terms();
    file["money_v0"]["signer"] = json!(secret);
    let refused = parse(&file)
        .expect_err("a signer other than manual is refused")
        .to_string();
    assert!(
        refused.contains("signer is not manual"),
        "the refusal names the signer rule: {refused}"
    );
    assert!(
        !refused.contains(secret),
        "the rejected signer value is not printed: {refused}"
    );
}

#[test]
fn a_mainnet_custody_without_the_profile_declaration_is_refused() {
    let parsed = parse(&money_terms()).expect("the Money v0 terms");
    let direct = Custody::new(parsed.rails().to_vec(), *parsed.operators())
        .expect("the mainnet rails and keys")
        .with_limits(*parsed.limits())
        .expect("the Money v0 limits");
    assert!(
        !direct.is_money_v0(),
        "a directly built mainnet Custody without the profile is not Money v0"
    );
    let refused = direct
        .check_money_v0()
        .expect_err("the Money v0 profile must be declared");
    assert!(
        refused.to_string().contains("Money v0 profile"),
        "{refused}"
    );
}

#[test]
fn a_decoded_mainnet_launch_is_inferred_but_not_declared() {
    let declared = parse(&money_terms()).expect("the declared Money v0 terms");
    assert!(declared.is_money_v0(), "the launch-terms file is Money v0");
    let direct = Custody::new(declared.rails().to_vec(), *declared.operators())
        .expect("the mainnet rails and keys")
        .with_limits(*declared.limits())
        .expect("the Money v0 limits");
    let (_, launch) = Chain::launch_format_2(Generation::new(1), UtcMicros::new(T0), 2, direct)
        .expect("a mainnet launch record");
    let line = launch.to_line().expect("line");
    let parsed = Record::parse_line(&line).expect("the launch line parses");
    let fbx_journal::Body::Launch {
        custody: Some(decoded),
        ..
    } = &parsed.body
    else {
        panic!("a format-2 launch")
    };
    assert!(
        decoded.is_money_v0(),
        "replay infers Money v0 from the launch record"
    );
    let refused = decoded
        .check_money_v0()
        .expect_err("decoding a record does not declare the Money v0 profile");
    assert!(
        refused.to_string().contains("Money v0 profile"),
        "{refused}"
    );
}

#[test]
fn a_money_launch_with_server_key_material_is_refused() {
    parse(&money_terms()).expect("the key-free control is taken");
    for (name, field) in [
        ("ethereum_seed", "ethereum_seed"),
        ("wallet_passphrase", "wallet_passphrase"),
        ("spending_key", "spending_key"),
    ] {
        let mut file = money_terms();
        file[field] = json!("a secret");
        let refused = parse(&file).expect_err(name);
        assert!(
            refused
                .to_string()
                .contains(&format!("unknown field `{name}`")),
            "{name}: {refused}"
        );
    }
    let mut inside = money_terms();
    inside["money_v0"]["spending_key"] = json!("a secret");
    let refused = parse(&inside).expect_err("a key field inside the profile");
    assert!(
        refused.to_string().contains("unknown field `spending_key`"),
        "{refused}"
    );
}

#[test]
fn an_upgrade_cannot_add_a_mainnet_rail() {
    let terms = parse(&money_terms()).expect("the Money v0 terms");
    let (chain, _) = Chain::launch(Generation::new(1), UtcMicros::new(T0), 1).expect("launch");
    let refused = chain
        .upgrade(Generation::new(2), UtcMicros::new(T0 + 1), terms)
        .expect_err("an upgrade to the Money v0 mainnet rails is refused");
    assert!(refused.to_string().contains("mainnet rail"), "{refused}");
}

#[test]
fn a_money_profile_with_other_than_one_account_is_refused() {
    parse(&money_terms()).expect("one account is taken");
    for accounts in [json!(0), json!(2), json!("1"), json!(1.0), json!(null)] {
        let mut file = money_terms();
        file["money_v0"]["accounts"] = accounts.clone();
        let refused = parse(&file).expect_err("accounts other than the number 1 is refused");
        assert!(
            refused.to_string().contains("enrols one account only"),
            "accounts {accounts}: {refused}"
        );
    }
    let mut missing = money_terms();
    missing["money_v0"]
        .as_object_mut()
        .expect("profile")
        .remove("accounts");
    let refused = parse(&missing).expect_err("a profile without accounts is refused");
    assert!(
        refused.to_string().contains("missing field `accounts`"),
        "{refused}"
    );
}

#[test]
fn a_rejected_money_profile_value_is_not_echoed() {
    parse(&money_terms()).expect("the profile control is taken");
    let secret = "a secret pasted into the Money v0 profile";
    let mut in_accounts = money_terms();
    in_accounts["money_v0"]["accounts"] = json!(secret);
    let mut as_profile = money_terms();
    as_profile["money_v0"] = json!(secret);
    let mut in_a_list = money_terms();
    in_a_list["money_v0"] = json!([secret]);
    for (what, file, reason) in [
        ("accounts", in_accounts, "enrols one account only"),
        (
            "the profile",
            as_profile,
            "expected the Money v0 profile object",
        ),
        ("a list", in_a_list, "expected the Money v0 profile object"),
    ] {
        let refused = parse(&file)
            .expect_err("a rejected profile value is refused")
            .to_string();
        assert!(refused.contains(reason), "{what}: {refused}");
        assert!(
            !refused.contains(secret),
            "{what}: the rejected value is not printed: {refused}"
        );
    }
}

#[test]
fn a_small_order_operator_key_is_refused() {
    for (weak, other) in [
        (
            "0000000000000000000000000000000000000000000000000000000000000000",
            1,
        ),
        (
            "0100000000000000000000000000000000000000000000000000000000000000",
            1,
        ),
        (
            "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            0,
        ),
    ] {
        let mut keys = [weak, OPERATORS[other]];
        keys.sort_unstable();
        let mut file = money_terms();
        file["operators"] = json!(keys);
        let refused = parse(&file).expect_err("a small-order operator key is refused");
        assert!(
            refused.to_string().contains("operator key of small order"),
            "{weak}: {refused}"
        );
    }
}

#[test]
fn a_money_launch_carrying_a_faucet_list_is_refused() {
    parse(&money_terms()).expect("the faucet-free control is taken");
    for assets in [json!(["BTC", "USDT"]), json!([])] {
        let mut file = money_terms();
        file["faucet_assets"] = assets.clone();
        let refused = parse(&file).expect_err("a Money v0 launch with a faucet list is refused");
        assert!(
            refused
                .to_string()
                .contains("Money v0 launch carries no faucet"),
            "faucet_assets {assets}: {refused}"
        );
    }
}

#[test]
fn a_money_withdrawal_cap_below_its_rail_minimum_is_refused() {
    for (asset, limit, floor, below) in [
        ("BTC", "day", "10000", "9999"),
        ("BTC", "exchange_day", "10000", "9999"),
        ("USDT", "day", "1000000", "999999"),
        ("USDT", "exchange_day", "1000000", "999999"),
    ] {
        parse(&limits_with(asset, limit, floor))
            .unwrap_or_else(|e| panic!("{asset} {limit} at its rail's minimum is refused: {e}"));
        let refused = parse(&limits_with(asset, limit, below))
            .expect_err("a withdrawal cap below its rail's minimum is refused");
        let text = refused.to_string();
        assert!(
            text.contains("below its rail's minimum"),
            "{asset} {limit}: {text}"
        );
        assert!(
            text.contains(&format!("{asset} {limit} {below} ")),
            "{asset} {limit}: {text}"
        );
    }
}

#[test]
fn each_money_profile_field_altered_alone_is_refused() {
    parse(&money_terms()).expect("the unaltered profile is taken");
    for asset in ["BTC", "USDT"] {
        for limit in ["exchange_day", "net"] {
            let mut file = money_terms();
            file["limits"][asset][limit] = json!(null);
            let refused = parse(&file).expect_err("a missing Money v0 cap is refused");
            assert!(
                refused
                    .to_string()
                    .contains(&format!("cap is missing: {asset} {limit} is missing")),
                "{asset} {limit}: {refused}"
            );
        }
    }
    let mut no_limits = money_terms();
    let fields = no_limits.as_object_mut().expect("terms");
    fields.remove("limits");
    fields.remove("markets");
    let refused = parse(&no_limits).expect_err("certification's limits are not Money v0's");
    assert!(
        refused.to_string().contains("a Money v0 launch's cap"),
        "{refused}"
    );
    let mut one_rail = money_terms();
    one_rail["rails"] = json!([{"minimum": "10000", "rail": "BTC/bitcoin", "token": null}]);
    let refused = parse(&one_rail).expect_err("one mainnet rail is refused");
    assert!(
        refused.to_string().contains("three mainnet rails"),
        "{refused}"
    );
    let mut null_profile = money_terms();
    null_profile["money_v0"] = json!(null);
    let refused = parse(&null_profile).expect_err("a null profile is refused");
    assert!(
        refused.to_string().contains("invalid type: null"),
        "{refused}"
    );
    let mut empty = money_terms();
    empty["money_v0"] = json!({});
    let refused = parse(&empty).expect_err("an empty profile is refused");
    assert!(
        refused.to_string().contains("missing field `accounts`"),
        "{refused}"
    );
    let text = money_terms().to_string();
    let profile = r#""money_v0":{"accounts":1,"signer":"manual"}"#;
    assert!(text.contains(profile), "{text}");
    let repeated = text.replace(
        profile,
        r#""money_v0":{"accounts":1,"accounts":1,"signer":"manual"}"#,
    );
    let refused = Custody::from_launch_terms(repeated.as_bytes())
        .expect_err("a repeated profile field is refused");
    assert!(
        refused.to_string().contains("duplicate field `accounts`"),
        "{refused}"
    );
}
