#![doc = "Tests for each network's output script addresses (plan 1zs slice 15 part 2b)."]

use fbx_journal::{
    bitcoin_script_address, bitcoin_script_address_on, canonical_address_with_tokens,
};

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

#[test]
fn a_script_reads_as_its_networks_address() {
    let p2wpkh = [&[0_u8, 20][..], &[7; 20]].concat();
    let p2tr = [&[0x51_u8, 32][..], &[9; 32]].concat();
    for (network, hrp) in [
        ("bitcoin", bech32::hrp::BC),
        ("bitcoin-testnet4", bech32::hrp::TB),
        ("bitcoin-regtest", bech32::hrp::BCRT),
    ] {
        let rail = format!("BTC/{network}");
        for (script, version, program) in [(&p2wpkh, 0, &[7_u8; 20][..]), (&p2tr, 1, &[9; 32])] {
            let address = bitcoin_script_address_on(script, network);
            assert_eq!(
                address,
                Some(segwit(hrp, version, program)),
                "{network} v{version}"
            );
            assert!(
                address.is_some_and(|a| canonical_address(&rail, &a)),
                "{rail} v{version}"
            );
        }
    }
    assert_eq!(
        bitcoin_script_address(&p2wpkh),
        bitcoin_script_address_on(&p2wpkh, "bitcoin")
    );
    let legacy_key_hash = [&[0x76_u8, 0xa9, 20][..], &[7; 20], &[0x88, 0xac]].concat();
    let legacy_script_hash = [&[0xa9_u8, 20][..], &[7; 20], &[0x87]].concat();
    let witness_script_hash = [&[0_u8, 32][..], &[7; 32]].concat();
    let anchor = vec![0x51_u8, 2, 0x4e, 0x73];
    for network in ["bitcoin", "bitcoin-testnet4", "bitcoin-regtest"] {
        for (form, script) in [
            ("P2PKH", &legacy_key_hash),
            ("P2SH", &legacy_script_hash),
            ("P2WSH", &witness_script_hash),
            ("P2A", &anchor),
        ] {
            assert_eq!(
                bitcoin_script_address_on(script, network),
                None,
                "{network} {form}"
            );
        }
    }
    for network in [
        "ethereum-sepolia",
        "ethereum-anvil",
        "tron-nile",
        "bitcoin-signet",
    ] {
        assert_eq!(
            bitcoin_script_address_on(&p2wpkh, network),
            None,
            "{network}"
        );
    }
}
