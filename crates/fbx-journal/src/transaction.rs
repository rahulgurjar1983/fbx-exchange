use num_bigint::BigUint;
use sha2::{Digest, Sha256};
use sha3::Keccak256;

/// A Bitcoin input's transaction ID and output index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitcoinInput {
    /// The computed transaction ID in display order.
    pub txid: String,
    /// The output index.
    pub vout: u32,
}

/// A Bitcoin output's value in satoshis and its script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitcoinOutput {
    /// The output value or Ethereum call value.
    pub value: u64,
    /// The output script.
    pub script: Vec<u8>,
}

/// The transaction ID and terms carried by a Bitcoin transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitcoinTransaction {
    /// The computed transaction ID in display order.
    pub txid: String,
    /// The inputs in serialized order.
    pub inputs: Vec<BitcoinInput>,
    /// The outputs in serialized order.
    pub outputs: Vec<BitcoinOutput>,
}

/// The transaction ID and terms carried by an EIP-1559 transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EthereumTransaction {
    /// The computed transaction ID in display order.
    pub txid: String,
    /// The sender nonce.
    pub nonce: BigUint,
    /// The 20-byte destination.
    pub to: [u8; 20],
    /// The output value or Ethereum call value.
    pub value: BigUint,
    /// The call data.
    pub data: Vec<u8>,
    /// The gas limit.
    pub gas_limit: BigUint,
    /// The maximum fee per gas.
    pub max_fee_per_gas: BigUint,
    /// The maximum priority fee per gas.
    pub max_priority_fee_per_gas: BigUint,
    /// The gas limit multiplied by the maximum fee per gas.
    pub fee: BigUint,
    /// The chain id it is signed for (EIP-155).
    pub chain_id: BigUint,
    /// The address that signed it: secp256k1 public key recovery over its EIP-1559 signing
    /// hash, then the last 20 bytes of the key's Keccak-256 (plan 1zr check 5a). `None` when no
    /// key recovers.
    pub signer: Option<[u8; 20]>,
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::new();
    for b in bytes {
        write!(result, "{b:02x}").expect("writing to a string succeeds");
    }
    result
}

struct Cursor<'a> {
    raw: &'a [u8],
    pos: usize,
}
impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let bytes = self.raw.get(self.pos..end)?;
        self.pos = end;
        Some(bytes)
    }
    fn compact(&mut self) -> Option<usize> {
        let head = *self.take(1)?.first()?;
        let (n, min) = match head {
            0..=252 => return Some(usize::from(head)),
            253 => (2, 253),
            254 => (4, 65536),
            _ => (8, 4_294_967_296),
        };
        let mut buf = [0u8; 8];
        buf.get_mut(..n)?.copy_from_slice(self.take(n)?);
        let value = u64::from_le_bytes(buf);
        if value < min {
            return None;
        }
        usize::try_from(value).ok()
    }
}

/// Parse a whole legacy or BIP 144 Bitcoin transaction.
#[must_use]
pub fn bitcoin_transaction(raw: &[u8]) -> Option<BitcoinTransaction> {
    let mut c = Cursor { raw, pos: 0 };
    let version = c.take(4)?;
    let segwit = raw.get(4..6) == Some(&[0, 1]);
    if segwit {
        c.take(2)?;
    }
    let start = c.pos;
    let count = c.compact()?;
    if count == 0 || count > raw.len() {
        return None;
    }
    let mut inputs = Vec::new();
    for _ in 0..count {
        let mut hash = c.take(32)?.to_vec();
        hash.reverse();
        let vout = u32::from_le_bytes(c.take(4)?.try_into().ok()?);
        let len = c.compact()?;
        c.take(len)?;
        c.take(4)?;
        inputs.push(BitcoinInput {
            txid: hex(&hash),
            vout,
        });
    }
    let count = c.compact()?;
    if count == 0 || count > raw.len() {
        return None;
    }
    let mut outputs = Vec::new();
    let mut total = 0u64;
    for _ in 0..count {
        let value = u64::from_le_bytes(c.take(8)?.try_into().ok()?);
        total = total.checked_add(value)?;
        if total > 2_100_000_000_000_000 {
            return None;
        }
        let len = c.compact()?;
        outputs.push(BitcoinOutput {
            value,
            script: c.take(len)?.to_vec(),
        });
    }
    let witness_start = c.pos;
    if segwit {
        let mut any = false;
        for _ in &inputs {
            let count = c.compact()?;
            if count > raw.len() {
                return None;
            }
            any |= count != 0;
            for _ in 0..count {
                let len = c.compact()?;
                c.take(len)?;
            }
        }
        if !any {
            return None;
        }
    }
    let lock = c.take(4)?;
    if c.pos != raw.len() {
        return None;
    }
    let mut stripped = Vec::new();
    stripped.extend_from_slice(version);
    stripped.extend_from_slice(raw.get(start..witness_start)?);
    stripped.extend_from_slice(lock);
    let mut digest = Sha256::digest(Sha256::digest(&stripped)).to_vec();
    digest.reverse();
    Some(BitcoinTransaction {
        txid: hex(&digest),
        inputs,
        outputs,
    })
}

fn rlp(c: &mut Cursor<'_>) -> Option<(bool, Vec<u8>)> {
    let head = *c.take(1)?.first()?;
    if head < 128 {
        return Some((false, vec![head]));
    }
    let list = head >= 192;
    let base = if list { 192u8 } else { 128u8 };
    let offset = head.checked_sub(base)?;
    let size = if offset < 56 {
        usize::from(offset)
    } else {
        let width = usize::from(offset.checked_sub(55)?);
        let bytes = c.take(width)?;
        if bytes.first() == Some(&0) {
            return None;
        }
        let mut n = 0usize;
        for b in bytes {
            n = n.checked_mul(256)?.checked_add(usize::from(*b))?;
        }
        if n < 56 {
            return None;
        }
        n
    };
    let bytes = c.take(size)?.to_vec();
    if !list && size == 1 && bytes.first()? < &128 {
        return None;
    }
    Some((list, bytes))
}

/// Parse a whole canonical EIP-1559 type-2 transaction on Ethereum mainnet.
#[must_use]
pub fn ethereum_transaction(raw: &[u8]) -> Option<EthereumTransaction> {
    ethereum_transaction_on_any_chain(raw).filter(|t| t.chain_id == BigUint::from(1u8))
}

/// The RLP list head of a payload of `size` bytes.
fn rlp_list_head(size: usize) -> Vec<u8> {
    if let Ok(short @ 0..=55) = u8::try_from(size) {
        return vec![0xc0_u8.saturating_add(short)];
    }
    let bytes: Vec<u8> = size
        .to_be_bytes()
        .into_iter()
        .skip_while(|b| *b == 0)
        .collect();
    let width = u8::try_from(bytes.len()).unwrap_or(u8::MAX);
    let mut head = vec![0xf7_u8.saturating_add(width)];
    head.extend(bytes);
    head
}

/// The address whose key signed `digest` with signature (`parity`, `r`, `s`).
fn recover_signer(digest: [u8; 32], parity: &BigUint, r: &[u8], s: &[u8]) -> Option<[u8; 20]> {
    use bitcoin::secp256k1::ecdsa::{RecoverableSignature, RecoveryId};
    use bitcoin::secp256k1::{Message, Secp256k1};
    let mut compact = [0u8; 64];
    compact
        .get_mut(32_usize.checked_sub(r.len())?..32)?
        .copy_from_slice(r);
    compact
        .get_mut(64_usize.checked_sub(s.len())?..)?
        .copy_from_slice(s);
    let id = RecoveryId::from_i32(i32::from(u8::try_from(parity).ok()?)).ok()?;
    let signature = RecoverableSignature::from_compact(&compact, id).ok()?;
    let key = Secp256k1::verification_only()
        .recover_ecdsa(&Message::from_digest(digest), &signature)
        .ok()?;
    let point = key.serialize_uncompressed();
    Keccak256::digest(point.get(1..)?)
        .get(12..)?
        .try_into()
        .ok()
}

/// Parse a whole canonical EIP-1559 type-2 transaction signed for any chain, and recover its
/// signer (plan 1zr sections 3 and 4, check 5a).
#[must_use]
pub fn ethereum_transaction_on_any_chain(raw: &[u8]) -> Option<EthereumTransaction> {
    let mut c = Cursor { raw, pos: 0 };
    if c.take(1)? != [2] {
        return None;
    }
    let (list, payload) = rlp(&mut c)?;
    if !list || c.pos != raw.len() {
        return None;
    }
    let mut fields = Cursor {
        raw: &payload,
        pos: 0,
    };
    let mut items = Vec::new();
    let mut ends = Vec::new();
    while fields.pos < payload.len() {
        items.push(rlp(&mut fields)?);
        ends.push(fields.pos);
    }
    if items.len() != 12 {
        return None;
    }
    for i in [0, 1, 2, 3, 4, 6, 9, 10, 11] {
        let (list, bytes) = items.get(i)?;
        if *list || bytes.len() > 32 || bytes.first() == Some(&0) {
            return None;
        }
    }
    let number = |i: usize| Some(BigUint::from_bytes_be(&items.get(i)?.1));
    let chain = number(0)?;
    let nonce = number(1)?;
    let tip = number(2)?;
    let cap = number(3)?;
    let gas = number(4)?;
    let value = number(6)?;
    let parity = number(9)?;
    let r = number(10)?;
    let s = number(11)?;
    let order = BigUint::parse_bytes(
        b"FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141",
        16,
    )?;
    let half_order = BigUint::parse_bytes(
        b"7FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF5D576E7357A4501DDFE92F46681B20A0",
        16,
    )?;
    if parity > BigUint::from(1u8)
        || r == BigUint::from(0u8)
        || r >= order
        || s == BigUint::from(0u8)
        || s > half_order
        || tip > cap
        || gas < BigUint::from(21000u32)
    {
        return None;
    }
    let (to_list, to_bytes) = items.get(5)?;
    let (data_list, data) = items.get(7)?;
    let (access_list, access) = items.get(8)?;
    if *to_list || *data_list || !*access_list || !access.is_empty() {
        return None;
    }
    let to = to_bytes.as_slice().try_into().ok()?;
    let fee = std::ops::Mul::mul(&gas, &cap);
    let unsigned = payload.get(..*ends.get(8)?)?;
    let mut signing = vec![2_u8];
    signing.extend(rlp_list_head(unsigned.len()));
    signing.extend_from_slice(unsigned);
    let digest: [u8; 32] = Keccak256::digest(&signing).into();
    let signer = recover_signer(digest, &parity, &items.get(10)?.1, &items.get(11)?.1);
    Some(EthereumTransaction {
        txid: hex(&Keccak256::digest(raw)),
        nonce,
        to,
        value,
        data: data.clone(),
        gas_limit: gas,
        max_fee_per_gas: cap,
        max_priority_fee_per_gas: tip,
        fee,
        chain_id: chain,
        signer,
    })
}

/// Whether `bytes` are one consensus-encoded witness stack of at least one item, every byte
/// used: the form of a BIP-322 "simple" signature (plan 1zs slice 15 part 2b, L3). An empty
/// stack signs nothing.
#[must_use]
pub fn is_witness_stack(bytes: &[u8]) -> bool {
    bitcoin::consensus::deserialize::<bitcoin::Witness>(bytes).is_ok_and(|w| !w.is_empty())
}

/// Returns the mainnet witness address represented by a supported output script.
///
/// It takes no network, so it writes only the mainnet form; every other network goes through
/// [`bitcoin_script_address_on`] (plan 1zs slice 15 part 2b, L1).
#[must_use]
pub fn bitcoin_script_address(script: &[u8]) -> Option<String> {
    bitcoin_script_address_on(script, "bitcoin")
}

/// Returns the address a P2WPKH or P2TR output script has on a Bitcoin-family network.
///
/// Plan 1zs slice 15 part 2b, rule 4; any other script or network has none.
#[must_use]
pub fn bitcoin_script_address_on(script: &[u8], network: &str) -> Option<String> {
    let network = crate::address::bitcoin_network(network)?;
    let address =
        bitcoin::Address::from_script(bitcoin::Script::from_bytes(script), network).ok()?;
    matches!(
        address.address_type(),
        Some(bitcoin::AddressType::P2wpkh | bitcoin::AddressType::P2tr)
    )
    .then(|| address.to_string())
}
