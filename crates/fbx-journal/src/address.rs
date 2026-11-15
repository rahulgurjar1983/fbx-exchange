use sha3::{Digest, Keccak256};

/// Validates a withdrawal address for its network and returns its canonical form.
#[must_use]
pub fn withdrawal_address(network: &str, raw: &str) -> Option<String> {
    if !(20..=128).contains(&raw.len()) || !raw.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    if network.starts_with("bitcoin") {
        let expected = match network {
            "bitcoin" => bitcoin::Network::Bitcoin,
            "bitcoin-testnet4" => bitcoin::Network::Testnet4,
            "bitcoin-regtest" => bitcoin::Network::Regtest,
            _ => return None,
        };
        let address = raw
            .parse::<bitcoin::Address<bitcoin::address::NetworkUnchecked>>()
            .ok()?;
        return Some(address.require_network(expected).ok()?.to_string());
    }
    if network.starts_with("ethereum") {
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
