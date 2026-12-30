use std::collections::BTreeSet;
use std::fmt;

use fbx_core::{AccountId, Order, Price, Rotation, Side};
use sha2::{Digest, Sha256};

use crate::error::CommitError;
use crate::options::SeriesId;
use crate::position::{Position, UtcMicros};

/// The domain tag that starts every encoded sealed state.
pub const SEAL_TAG: &[u8] = b"fbx-seal-v3";

/// The bytes the book id takes after the tag: ASCII, padded with zero bytes (record format 1,
/// section 7).
pub const BOOK_BYTES: usize = 40;

/// An open order at the seal, with the full position of its batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SealedOrder {
    /// The order as the core clears it.
    pub order: Order,
    /// The position of the order's batch; its sequence number equals `order.batch`.
    pub batch: Position,
}

/// Everything a batch is sealed with (spec 1 rule 11, "Commitment and audit").
#[derive(Debug, Clone, Copy)]
pub struct SealedState<'a> {
    /// The id of the book the batch belongs to.
    pub book: &'a str,
    /// The batch being sealed.
    pub batch: Position,
    /// The scheduled seal time.
    pub scheduled: UtcMicros,
    /// The version of the market rules the batch clears under.
    pub rule_version: u32,
    /// The reference price frozen at the seal, or `None` if there was none.
    pub reference: Option<Price>,
    /// The rotation state at the seal.
    pub rotation: &'a Rotation,
    /// Every open order at the seal, in any order.
    pub orders: &'a [SealedOrder],
}

/// The commitment `C`: SHA-256 of the encoded sealed state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Commitment([u8; 32]);

impl Commitment {
    /// Wraps 32 bytes, as read back from a seal record.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The 32 bytes of the hash.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for Commitment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl SealedState<'_> {
    /// Encodes the sealed state as the README's table sets out.
    ///
    /// # Errors
    ///
    /// Fails if the book id is outside its grammar (record format 1, section 3: 1 to
    /// [`BOOK_BYTES`] characters of `A-Z`, `0-9` and single hyphens, neither first nor last, or a
    /// canonical option series ID),
    /// if an account with an open order has no rotation number, if an order's batch number is
    /// not its batch position's sequence number, or if there are 2^32 or more orders.
    pub fn encode(&self) -> Result<Vec<u8>, CommitError> {
        let book = self.book.as_bytes();
        if !book_id_well_formed(book) && self.book.parse::<SeriesId>().is_err() {
            return Err(CommitError::bad_book());
        }
        let mut orders: Vec<&SealedOrder> = self.orders.iter().collect();
        orders.sort_by_key(|o| (o.order.seq, o.order.id));
        if let Some(o) = orders.iter().find(|o| o.order.batch.get() != o.batch.seq()) {
            return Err(CommitError::batch_mismatch(o.order.id));
        }
        let holders: BTreeSet<AccountId> = orders.iter().map(|o| o.order.account).collect();
        let mut out = Vec::with_capacity(
            SEAL_TAG
                .len()
                .saturating_add(BOOK_BYTES)
                .saturating_add(orders.len().saturating_mul(73)),
        );
        out.extend_from_slice(SEAL_TAG);
        out.extend_from_slice(book);
        out.resize(SEAL_TAG.len().saturating_add(BOOK_BYTES), 0);
        out.extend_from_slice(&self.batch.to_bytes());
        out.extend_from_slice(&self.scheduled.get().to_be_bytes());
        out.extend_from_slice(&self.rule_version.to_be_bytes());
        let (flag, ticks) = self.reference.map_or((0, 0), |price| (1, price.ticks()));
        out.push(flag);
        out.extend_from_slice(&ticks.to_be_bytes());
        out.extend_from_slice(&count(holders.len())?);
        for account in holders {
            let number = self
                .rotation
                .get(account)
                .ok_or(CommitError::missing_rotation(account))?;
            out.extend_from_slice(&account.get().to_be_bytes());
            out.extend_from_slice(&number.get().to_be_bytes());
        }
        out.extend_from_slice(&count(orders.len())?);
        for o in orders {
            out.extend_from_slice(&o.order.id.get().to_be_bytes());
            out.extend_from_slice(&o.order.account.get().to_be_bytes());
            out.push(match o.order.side {
                Side::Buy => 0,
                Side::Sell => 1,
            });
            out.extend_from_slice(&o.order.price.ticks().to_be_bytes());
            out.extend_from_slice(&o.order.lots.get().to_be_bytes());
            out.extend_from_slice(&o.batch.to_bytes());
        }
        Ok(out)
    }

    /// Computes `C = SHA-256(encode())`.
    ///
    /// # Errors
    ///
    /// Fails as [`SealedState::encode`] does.
    pub fn commitment(&self) -> Result<Commitment, CommitError> {
        Ok(Commitment(Sha256::digest(self.encode()?).into()))
    }
}

/// Whether `id` matches `^[A-Z0-9]+(-[A-Z0-9]+)*$` and is 1 to [`BOOK_BYTES`] bytes long.
fn book_id_well_formed(id: &[u8]) -> bool {
    (1..=BOOK_BYTES).contains(&id.len())
        && id.split(|b| *b == b'-').all(|part| {
            !part.is_empty()
                && part
                    .iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        })
}

fn count(n: usize) -> Result<[u8; 4], CommitError> {
    u32::try_from(n)
        .ok()
        .map(u32::to_be_bytes)
        .ok_or(CommitError::too_many())
}
