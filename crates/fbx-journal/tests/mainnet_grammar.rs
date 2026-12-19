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

fn segwit(hrp: bech32::Hrp, version: u8, program: &[u8]) -> String {
    bech32::segwit::encode(
        hrp,
        bech32::Fe32::try_from(version).expect("a witness version"),
        program,
    )
    .expect("a segwit address")
}

#[test]
fn the_mainnet_address_rules_are_unchanged() {
    let bc = bech32::hrp::BC;
    let p2wpkh = segwit(bc, 0, &[7; 20]);
    let p2tr = segwit(bc, 1, &[9; 32]);
    for address in [&p2wpkh, &p2tr] {
        assert!(canonical_address("BTC/bitcoin", address), "{address}");
    }
    let mixed = |address: &str| {
        address
            .char_indices()
            .map(|(i, c)| {
                if i % 2 == 0 {
                    c.to_ascii_uppercase()
                } else {
                    c
                }
            })
            .collect::<String>()
    };
    let refused = [
        ("P2PKH", "1BoatSLRHtKNngkdXEeobR76b53LETtpyT".to_owned()),
        ("P2SH", "3J98t1WpEZ73CNmQviecrnyiWrnqRhWNLy".to_owned()),
        ("upper-case P2WPKH", p2wpkh.to_ascii_uppercase()),
        ("upper-case P2TR", p2tr.to_ascii_uppercase()),
        ("mixed-case P2WPKH", mixed(&p2wpkh)),
        ("mixed-case P2TR", mixed(&p2tr)),
        ("P2WSH", segwit(bc, 0, &[7; 32])),
        ("P2A", segwit(bc, 1, &[0x4e, 0x73])),
        ("v1 with 20 bytes", segwit(bc, 1, &[9; 20])),
        ("v2", segwit(bc, 2, &[9; 32])),
        ("v16", segwit(bc, 16, &[9; 2])),
        (
            "v0 with a bech32m checksum",
            "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kemeawh".to_owned(),
        ),
        (
            "v1 with a bech32 checksum",
            "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqh2y7hd".to_owned(),
        ),
        ("testnet P2WPKH", segwit(bech32::hrp::TB, 0, &[7; 20])),
        ("testnet P2TR", segwit(bech32::hrp::TB, 1, &[9; 32])),
        ("regtest P2WPKH", segwit(bech32::hrp::BCRT, 0, &[7; 20])),
        ("regtest P2TR", segwit(bech32::hrp::BCRT, 1, &[9; 32])),
    ];
    for (form, address) in refused {
        assert!(
            !canonical_address("BTC/bitcoin", &address),
            "{form}: {address}"
        );
    }
}

fn addresses(value: &Value, under: Option<&str>, out: &mut Vec<(bool, String)>) {
    match value {
        Value::Object(map) => {
            for (key, v) in map {
                addresses(v, Some(key), out);
            }
        }
        Value::Array(items) => {
            for v in items {
                addresses(v, under, out);
            }
        }
        Value::String(text) => {
            if let Ok(line @ Value::Object(_)) = serde_json::from_str::<Value>(text) {
                addresses(&line, under, out);
            } else if text.to_ascii_lowercase().starts_with("bc1") {
                out.push((true, text.clone()));
            } else if under != Some("token")
                && text.len() == 42
                && text.starts_with("0x")
                && text.bytes().skip(2).all(|b| b.is_ascii_hexdigit())
            {
                out.push((false, text.clone()));
            }
        }
        _ => {}
    }
}

fn prepared_bitcoin_scripts(value: &Value, out: &mut Vec<Vec<u8>>) {
    match value {
        Value::Object(map) => {
            if map.get("kind").and_then(Value::as_str) == Some("withdrawal_prepared") {
                let tx = map["body"]["tx"].as_str().expect("a preparation's tx");
                let raw: Vec<u8> = (0..tx.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&tx[i..i + 2], 16).expect("hex"))
                    .collect();
                if let Some(parsed) = fbx_journal::bitcoin_transaction(&raw) {
                    out.extend(parsed.outputs.into_iter().map(|o| o.script));
                }
            }
            for v in map.values() {
                prepared_bitcoin_scripts(v, out);
            }
        }
        Value::Array(items) => {
            for v in items {
                prepared_bitcoin_scripts(v, out);
            }
        }
        Value::String(text) => {
            if let Ok(line @ Value::Object(_)) = serde_json::from_str::<Value>(text) {
                prepared_bitcoin_scripts(&line, out);
            }
        }
        _ => {}
    }
}

#[test]
fn every_mainnet_vector_address_passes_through_the_new_predicate_unchanged() {
    let sources = [
        include_str!("record_lines_mainnet.json"),
        include_str!("../../../check/snapshot_encoding_4_mainnet_state.json"),
        include_str!("../../../check/snapshot_encoding_4_mainnet_early_state.json"),
        include_str!("../../../check/snapshot_encoding_4_mainnet_edge_state.json"),
    ];
    let mut found = Vec::new();
    let mut scripts = Vec::new();
    for source in sources {
        let value: Value = serde_json::from_str(source).expect("a fixture");
        addresses(&value, None, &mut found);
        prepared_bitcoin_scripts(&value, &mut scripts);
    }
    found.sort();
    found.dedup();
    for (bitcoin, address) in &found {
        let rails: &[&str] = if *bitcoin {
            &["BTC/bitcoin"]
        } else {
            &["ETH/ethereum", "USDT/ethereum"]
        };
        for rail in rails {
            assert!(canonical_address(rail, address), "{rail} {address}");
        }
    }
    for shape in ["bc1q", "bc1p"] {
        assert!(
            found.iter().any(|(_, a)| a.starts_with(shape)),
            "the vectors hold a {shape} address"
        );
    }
    assert!(
        found.iter().any(|(bitcoin, _)| !bitcoin),
        "an Ethereum address"
    );
    assert!(
        !scripts.is_empty(),
        "the vectors prepare Bitcoin transactions"
    );
    for script in &scripts {
        let text = fbx_journal::bitcoin_script_address(script)
            .unwrap_or_else(|| panic!("a supported output script {script:02x?}"));
        assert!(
            found.iter().any(|(bitcoin, a)| *bitcoin && *a == text),
            "{text} is a vector address"
        );
    }
}
