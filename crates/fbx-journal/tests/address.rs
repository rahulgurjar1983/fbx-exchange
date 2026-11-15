#![doc = "Withdrawal address validation tests."]

use fbx_journal::withdrawal_address;

#[test]
fn eip55_vectors() {
    for raw in [
        "0x5AEDA56215b167893e80B4fE645BA6d5Bab767DE",
        "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359",
    ] {
        assert_eq!(
            withdrawal_address("ethereum-sepolia", raw),
            Some(raw.to_ascii_lowercase())
        );
    }
}

#[test]
fn ethereum_bad_checksum() {
    assert_eq!(
        withdrawal_address("ethereum", "0x5Aeda56215b167893e80B4fE645BA6d5Bab767De"),
        None
    );
}

#[test]
fn ethereum_single_case() {
    let lower = "0xde709f2102306220921060314715629080e2fb77";
    let upper = "0xDE709F2102306220921060314715629080E2FB77";
    assert_eq!(
        withdrawal_address("ethereum", lower),
        Some(lower.to_owned())
    );
    assert_eq!(
        withdrawal_address("ethereum", upper),
        Some(lower.to_owned())
    );
}

#[test]
fn ethereum_zero() {
    assert_eq!(
        withdrawal_address("ethereum", "0x0000000000000000000000000000000000000000"),
        None
    );
}

#[test]
fn bitcoin_networks() {
    let bc = bech32::segwit::encode_v0(bech32::Hrp::parse("bc").unwrap(), &[1; 20]).unwrap();
    let tb = bech32::segwit::encode_v0(bech32::Hrp::parse("tb").unwrap(), &[1; 20]).unwrap();
    assert_eq!(withdrawal_address("bitcoin", &bc), Some(bc.clone()));
    assert_eq!(
        withdrawal_address("bitcoin-testnet4", &tb),
        Some(tb.clone())
    );
    assert_eq!(withdrawal_address("bitcoin-testnet4", &bc), None);
    assert_eq!(withdrawal_address("bitcoin", &tb), None);
}

#[test]
fn bitcoin_wrong_witness_version() {
    let raw =
        bech32::encode::<bech32::Bech32m>(bech32::Hrp::parse("bc").unwrap(), &[0x88; 32]).unwrap();
    assert_eq!(withdrawal_address("bitcoin", &raw), None);
}

#[test]
fn bitcoin_wrong_checksum_variant() {
    assert_eq!(
        withdrawal_address(
            "bitcoin",
            "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqh2y7hd"
        ),
        None
    );
}

#[test]
fn tron_version_and_checksum() {
    let good = bs58::encode([&[0x41][..], &[1; 20]].concat())
        .with_check()
        .into_string();
    let wrong = bs58::encode([&[0x42][..], &[1; 20]].concat())
        .with_check()
        .into_string();
    let mut bad = good.clone();
    bad.pop();
    bad.push(if good.ends_with('1') { '2' } else { '1' });
    assert_eq!(withdrawal_address("tron", &good), Some(good));
    assert_eq!(withdrawal_address("tron", &wrong), None);
    assert_eq!(withdrawal_address("tron", &bad), None);
}

#[test]
fn bitcoin_legacy_networks() {
    for (network, addresses) in [
        (
            "bitcoin",
            [
                "1BoatSLRHtKNngkdXEeobR76b53LETtpyT",
                "3J98t1WpEZ73CNmQviecrnyiWrnqRhWNLy",
            ],
        ),
        (
            "bitcoin-testnet4",
            [
                "mipcBbFg9gMiCh81Kj8tqqdgoZub1ZJRfn",
                "2N2JD6wb56AfK4tfmM6PwdVmoYk2dCKf4Br",
            ],
        ),
        (
            "bitcoin-regtest",
            [
                "mipcBbFg9gMiCh81Kj8tqqdgoZub1ZJRfn",
                "2N2JD6wb56AfK4tfmM6PwdVmoYk2dCKf4Br",
            ],
        ),
    ] {
        for address in addresses {
            assert_eq!(
                withdrawal_address(network, address),
                Some(address.to_owned())
            );
            let wrong = if network == "bitcoin" {
                "bitcoin-testnet4"
            } else {
                "bitcoin"
            };
            assert_eq!(withdrawal_address(wrong, address), None);
        }
    }
    let regtest = bech32::segwit::encode_v0(bech32::Hrp::parse("bcrt").unwrap(), &[1; 20]).unwrap();
    assert_eq!(
        withdrawal_address("bitcoin-regtest", &regtest),
        Some(regtest.clone())
    );
    assert_eq!(withdrawal_address("bitcoin-testnet4", &regtest), None);
}
