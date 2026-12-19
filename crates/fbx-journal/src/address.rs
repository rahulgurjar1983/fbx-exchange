use sha3::{Digest, Keccak256};

/// The family of a pilot-capable network (plan 1zs slice 15 part 2b, rule 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkFamily {
    /// Bitcoin mainnet, testnet4 or regtest, as the `bitcoin` crate names it.
    Bitcoin(bitcoin::Network),
    /// Ethereum mainnet, Sepolia or anvil.
    Ethereum {
        /// The network's chain id.
        chain_id: u64,
    },
}

/// The family of one of the six pilot-capable networks.
///
/// Any other network, Tron's among them, is in neither family.
#[must_use]
pub fn network_family(network: &str) -> Option<NetworkFamily> {
    match network {
        "bitcoin" => Some(NetworkFamily::Bitcoin(bitcoin::Network::Bitcoin)),
        "bitcoin-testnet4" => Some(NetworkFamily::Bitcoin(bitcoin::Network::Testnet4)),
        "bitcoin-regtest" => Some(NetworkFamily::Bitcoin(bitcoin::Network::Regtest)),
        "ethereum" => Some(NetworkFamily::Ethereum { chain_id: 1 }),
        "ethereum-sepolia" => Some(NetworkFamily::Ethereum {
            chain_id: 11_155_111,
        }),
        "ethereum-anvil" => Some(NetworkFamily::Ethereum { chain_id: 31_337 }),
        _ => None,
    }
}

/// The `bitcoin` crate's network of a Bitcoin-family network.
#[must_use]
pub fn bitcoin_network(network: &str) -> Option<bitcoin::Network> {
    match network_family(network) {
        Some(NetworkFamily::Bitcoin(network)) => Some(network),
        Some(NetworkFamily::Ethereum { .. }) | None => None,
    }
}

/// Whether a network is in the Ethereum family.
#[must_use]
pub fn is_ethereum_network(network: &str) -> bool {
    matches!(
        network_family(network),
        Some(NetworkFamily::Ethereum { .. })
    )
}

/// Validates a withdrawal address for its network and returns its canonical form.
#[must_use]
pub fn withdrawal_address(network: &str, raw: &str) -> Option<String> {
    if !(20..=128).contains(&raw.len()) || !raw.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    if let Some(expected) = bitcoin_network(network) {
        let address = raw
            .parse::<bitcoin::Address<bitcoin::address::NetworkUnchecked>>()
            .ok()?;
        return Some(address.require_network(expected).ok()?.to_string());
    }
    if is_ethereum_network(network) {
        let hex = raw.strip_prefix("0x")?;
        if hex.len() != 40 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let lower = hex.to_ascii_lowercase();
        if lower.bytes().all(|b| b == b'0') {
            return None;
        }
        if hex.bytes().any(|b| b.is_ascii_lowercase())
            && hex.bytes().any(|b| b.is_ascii_uppercase())
        {
            let hash = Keccak256::digest(lower.as_bytes());
            for (i, byte) in hex.bytes().enumerate() {
                let nibble = if i % 2 == 0 {
                    hash[i / 2] >> 4
                } else {
                    hash[i / 2] & 15
                };
                if byte.is_ascii_alphabetic() && byte.is_ascii_uppercase() != (nibble >= 8) {
                    return None;
                }
            }
        }
        return Some(format!("0x{lower}"));
    }
    if network.starts_with("tron") {
        let bytes = bs58::decode(raw).with_check(None).into_vec().ok()?;
        if bytes.len() == 21 && bytes.first() == Some(&0x41) {
            return Some(raw.to_owned());
        }
    }
    None
}
