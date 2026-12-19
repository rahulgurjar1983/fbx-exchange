#![doc = "Tests for each network's address forms (plan 1zs slice 15 part 2b)."]

use fbx_journal::canonical_address_with_tokens;

fn canonical_address(rail: &str, address: &str) -> bool {
    canonical_address_with_tokens(rail, address, &[])
}

fn segwit(hrp: bech32::Hrp, version: u8, program: &[u8]) -> String {
    bech32::segwit::encode(
        hrp,
        bech32::Fe32::try_from(version).expect("a witness version"),
        program,
    )
    .expect("a segwit address")
}

fn mixed(address: &str) -> String {
    address
        .char_indices()
        .map(|(i, c)| {
            if i % 2 == 0 {
                c.to_ascii_uppercase()
            } else {
                c
            }
        })
        .collect()
}

const ETHEREUM: &str = "0x70997970c51812dc3a010c7d01b50e0d17dc79c8";
const TETHER: &str = "0xdac17f958d2ee523a2206206994597c13d831ec7";

#[test]
fn each_network_takes_only_its_own_bitcoin_form() {
    let networks = [
        (
            "bitcoin-testnet4",
            bech32::hrp::TB,
            "tb1qqurswpc8qurswpc8qurswpc8qurswpc86njw6a",
            "tb1ppyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyys0293yf",
        ),
        (
            "bitcoin-regtest",
            bech32::hrp::BCRT,
            "bcrt1qqurswpc8qurswpc8qurswpc8qurswpc8c6trd5",
            "bcrt1ppyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyyszn0h3n",
        ),
    ];
    for (network, hrp, v0_bech32m, v1_bech32) in networks {
        let rail = format!("BTC/{network}");
        let p2wpkh = segwit(hrp, 0, &[7; 20]);
        let p2tr = segwit(hrp, 1, &[9; 32]);
        for address in [&p2wpkh, &p2tr] {
            assert!(canonical_address(&rail, address), "{rail} {address}");
            for other in [
                "BTC/bitcoin",
                "BTC/bitcoin-testnet4",
                "BTC/bitcoin-regtest",
                "ETH/ethereum-sepolia",
                "USDT/ethereum-anvil",
            ] {
                if other != rail {
                    assert!(!canonical_address(other, address), "{other} {address}");
                }
            }
        }
        let refused = [
            ("P2PKH", "mipcBbFg9gMiCh81Kj8tqqdgoZub1ZJRfn".to_owned()),
            ("P2SH", "2N2JD6wb56AfK4tfmM6PwdVmoYk2dCKf4Br".to_owned()),
            ("upper-case P2WPKH", p2wpkh.to_ascii_uppercase()),
            ("upper-case P2TR", p2tr.to_ascii_uppercase()),
            ("mixed-case P2WPKH", mixed(&p2wpkh)),
            ("mixed-case P2TR", mixed(&p2tr)),
            ("P2WSH", segwit(hrp, 0, &[7; 32])),
            ("P2A", segwit(hrp, 1, &[0x4e, 0x73])),
            ("v1 with 20 bytes", segwit(hrp, 1, &[9; 20])),
            ("v2", segwit(hrp, 2, &[9; 32])),
            ("v16", segwit(hrp, 16, &[9; 2])),
            ("v0 with a bech32m checksum", v0_bech32m.to_owned()),
            ("v1 with a bech32 checksum", v1_bech32.to_owned()),
            ("mainnet P2WPKH", segwit(bech32::hrp::BC, 0, &[7; 20])),
            ("mainnet P2TR", segwit(bech32::hrp::BC, 1, &[9; 32])),
            ("an Ethereum address", ETHEREUM.to_owned()),
        ];
        for (form, address) in refused {
            assert!(
                !canonical_address(&rail, &address),
                "{rail} {form}: {address}"
            );
        }
    }
    for rail in ["ETH/ethereum-sepolia", "USDT/ethereum-anvil"] {
        assert!(canonical_address(rail, ETHEREUM), "{rail}");
        for address in [TETHER, "0x0000000000000000000000000000000000000000"] {
            assert!(!canonical_address(rail, address), "{rail} {address}");
        }
    }
    for rail in ["USDT/tron-nile", "BTC/bitcoin-signet"] {
        assert!(!canonical_address(rail, ETHEREUM), "{rail}");
        assert!(
            !canonical_address(rail, &segwit(bech32::hrp::TB, 0, &[7; 20])),
            "{rail}"
        );
    }
}

#[test]
fn the_tokenless_address_form_is_mainnet_only() {
    for (rail, address) in [
        ("BTC/bitcoin", segwit(bech32::hrp::BC, 0, &[7; 20])),
        ("ETH/ethereum", ETHEREUM.to_owned()),
        ("USDT/ethereum", ETHEREUM.to_owned()),
    ] {
        assert!(fbx_journal::canonical_address(rail, &address), "{rail}");
    }
    for (rail, address) in [
        ("BTC/bitcoin-testnet4", segwit(bech32::hrp::TB, 0, &[7; 20])),
        (
            "BTC/bitcoin-regtest",
            segwit(bech32::hrp::BCRT, 0, &[7; 20]),
        ),
        ("ETH/ethereum-sepolia", ETHEREUM.to_owned()),
        ("USDT/ethereum-anvil", ETHEREUM.to_owned()),
    ] {
        assert!(
            canonical_address_with_tokens(rail, &address, &[]),
            "{rail}: the network-and-token form takes it"
        );
        assert!(
            !fbx_journal::canonical_address(rail, &address),
            "{rail}: the tokenless form refuses every rail that is not mainnet's"
        );
    }
}
