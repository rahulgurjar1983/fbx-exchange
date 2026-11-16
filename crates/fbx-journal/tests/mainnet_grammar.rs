#![doc = "Tests for mainnet rail and address grammar."]

use fbx_journal::{
    Chain, Custody, Generation, OperatorKey, Rail, Record, UtcMicros, canonical_address,
};
use serde_json::Value;

const T0: u64 = 1_793_836_800_000_000;

fn rail(id: &str, minimum: u128, token: Option<&str>) -> Rail {
    Rail {
        id: id.to_owned(),
        minimum,
        token: token.map(str::to_owned),
    }
}

fn mainnet_custody() -> Custody {
    let keys = [
        OperatorKey::from_bytes([1; 32]),
        OperatorKey::from_bytes([3; 32]),
    ];
    let tether = "0xdac17f958d2ee523a2206206994597c13d831ec7";
    Custody::new(
        vec![
            rail("BTC/bitcoin", 10_000, None),
            rail("ETH/ethereum", 0, None),
            rail("USDT/ethereum", 1_000_000, Some(tether)),
        ],
        keys,
    )
    .expect("mainnet rails")
}

fn row(value: &Value, journal: usize, line: usize) -> Value {
    serde_json::from_str(
        value["journals"][journal]["lines"][line]["line"]
            .as_str()
            .expect("a line"),
    )
    .expect("record JSON")
}

#[test]
fn an_upgrade_cannot_name_mainnet_rails() {
    let (chain, _) = Chain::launch(Generation::new(1), UtcMicros::new(T0), 1).expect("launch");
    let error = chain
        .upgrade(
            Generation::new(2),
            UtcMicros::new(T0 + 1),
            mainnet_custody(),
        )
        .expect_err("the chain upgrades to mainnet");
    assert!(error.to_string().contains("mainnet rail"), "{error}");

    let mainnet: Value = serde_json::from_str(include_str!("record_lines_mainnet.json"))
        .expect("the mainnet fixture");
    let format2: Value = serde_json::from_str(include_str!("record_lines_format2.json"))
        .expect("the format-2 fixture");
    let mut upgrade = row(&format2, 0, 2);
    upgrade["body"]["rails"] = row(&mainnet, 0, 0)["body"]["rails"].clone();
    let error = Record::parse_line(&upgrade.to_string())
        .expect_err("the grammar takes an upgrade naming mainnet rails");
    assert!(error.to_string().contains("mainnet rail"), "{error}");
}

#[test]
fn mainnet_rails_accept_only_the_pinned_contract() {
    let keys = [
        OperatorKey::from_bytes([1; 32]),
        OperatorKey::from_bytes([3; 32]),
    ];
    let tether = "0xdac17f958d2ee523a2206206994597c13d831ec7";
    let btc = rail("BTC/bitcoin", 10_000, None);
    let eth = rail("ETH/ethereum", 0, None);
    let usdt = rail("USDT/ethereum", 1_000_000, Some(tether));
    Custody::new(vec![btc.clone(), eth, usdt], keys).expect("mainnet rails");
    Custody::new(
        vec![rail(
            "USDT/ethereum",
            1_000_000,
            Some("0x1111111111111111111111111111111111111111"),
        )],
        keys,
    )
    .expect_err("wrong contract");
    Custody::new(vec![rail("USDT/ethereum", 1_000_000, None)], keys).expect_err("missing contract");
    Custody::new(vec![btc, rail("BTC/bitcoin-regtest", 10_000, None)], keys)
        .expect_err("mixed networks");
    Custody::new(vec![rail("BTC/bitcoin-regtest", 10_000, None)], keys)
        .expect("test rail remains valid");
}

#[test]
fn bitcoin_addresses_require_the_right_witness_and_checksum() {
    for address in [
        "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4",
        "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqzk5jj0",
    ] {
        assert!(canonical_address("BTC/bitcoin", address), "{address}");
    }
    for address in [
        "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqh2y7hd",
        "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kemeawh",
        "tc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vq5zuyut",
        "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t5",
        "BC1QW508D6QEJXTDG4Y5R3ZARVARY0C5XW7KV8F3T4",
        "bc1zw508d6qejxtdg4y5r3zarvaryvaxxpcs",
        "bc1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqthqst8",
        "tb1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq0l98cr",
    ] {
        assert!(!canonical_address("BTC/bitcoin", address), "{address}");
    }
}

#[test]
fn ethereum_addresses_exclude_zero_and_tether() {
    for rail in ["ETH/ethereum", "USDT/ethereum"] {
        assert!(canonical_address(
            rail,
            "0x70997970c51812dc3a010c7d01b50e0d17dc79c8"
        ));
        for address in [
            "0x0000000000000000000000000000000000000000",
            "0xdac17f958d2ee523a2206206994597c13d831ec7",
            "0x70997970C51812dc3A010C7d01b50e0d17dc79C8",
            "0x1234",
            "0xgggggggggggggggggggggggggggggggggggggggg",
        ] {
            assert!(!canonical_address(rail, address), "{address}");
        }
    }
}
