mod money;
mod pilot;
mod zr;

pub use money::{AttemptTerms, BitcoinTermInput, BitcoinTermOutput, BitcoinTerms, EthereumTerms};
pub use pilot::{
    InputsOrNonce, KillSwitch, Outpoint, PilotBlock, PilotEvent, PilotKind, PilotSignature,
    PilotStop, SwitchRecord,
};
pub use zr::{GAS_FLOOR, INDEX_TOP, ZrEvent};

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use fbx_core::AccountId;
use fbx_core::engine::LOT_SATS;
use num_bigint::BigUint;
use serde_json::{Map, Value, json};
use std::net::IpAddr;

use crate::custody::{FORMAT_2_RAILS, Limits, MarketLimits, OperatorKey, is_address};
use crate::error::JournalError;
use crate::hash::parse_hex32;
use crate::kinds::{Asset, asset_id, decimal, fields, number, text};
use crate::position::{Generation, Position, UtcMicros};
use crate::record::{Body, canonical_text, format_time, hex, parse_hex128, parse_time};
use crate::segment::SegmentKey;

/// What a `house_adjusted`'s signed bytes start with.
pub const HOUSE_ADJUSTED_TAG: &str = "fbx-house-adjusted-v1";

/// What a `limits_changed`'s signed bytes start with: another tag than `house_adjusted`'s, so a
/// signature for one kind never verifies as the other.
pub const LIMITS_CHANGED_TAG: &str = "fbx-limits-changed-v1";

/// The most hex characters a prepared transaction's `tx` may hold (record format 2, section 4).
const MAX_TX_HEX: usize = 1 << 20;

/// The most code points an `evidence` or a broadcast `reason` may hold.
const MAX_TEXT: usize = 1024;

/// The longest network id.
const MAX_NETWORK: usize = 40;

/// A block a custody record watches (record format 2, section 4, "Block").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Block {
    /// The block's hash.
    pub hash: [u8; 32],
    /// Its height, from 0.
    pub height: u64,
}

/// A transfer on a network, as the custody backend names it (spec 3, "The `Custody`
/// interface"; record format 2, section 4, "Identity").
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Identity {
    /// What it moved, in the asset's smallest unit: up to 2^256 - 1, whatever a token claims.
    pub amount: BigUint,
    /// Its index within the transaction.
    pub k: u64,
    /// The network id: its record's rail's network.
    pub network: String,
    /// The address it paid.
    pub to: String,
    /// The token contract, or `None` for the network's own coin.
    pub token: Option<String>,
    /// The transaction's id.
    pub txid: [u8; 32],
}

/// One spender of an attempt's inputs, in a failure's proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Spender {
    /// The block the spender is in.
    pub block: Block,
    /// The spender's transaction id.
    pub txid: [u8; 32],
}

/// The spenders that make one attempt impossible (3a-2's `Dead {spenders}`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProofAttempt {
    /// The attempt.
    pub attempt: u64,
    /// Its spenders, by `txid` rising, at least one.
    pub spenders: Vec<Spender>,
}

/// One operator's signature on a `house_adjusted` (record format 2, section 4, "Operator
/// signatures").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OperatorSignature {
    /// The operator's key.
    pub operator: OperatorKey,
    /// The Ed25519 signature.
    pub signature: [u8; 64],
}

/// A final attempt the chain shows but the journal does not yet hold as final, in a
/// `reconciliation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FinalOut {
    /// What left the holdings for it.
    pub amount: u128,
    /// The attempt.
    pub attempt: u64,
    /// The withdrawal's id.
    pub id: u64,
}

/// A rail's height a `reconciliation` read its holdings at.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RailHeight {
    /// The block.
    pub block: Block,
    /// The rail.
    pub rail: String,
}

/// Why a deposit went to suspense.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SuspenseReason {
    /// Below the rail's minimum.
    BelowMinimum,
    /// To an address bound to no account and no house.
    UnassignedAddress,
    /// One of our assets sent to a deposit address of another asset's rail.
    WrongAsset,
    /// A credit that would take the asset's net deposits past its cap in force (section 3, "Net
    /// deposits").
    OverLimit,
    /// Origin is not all active inventory.
    UnknownOrigin,
    /// The rail is stopped.
    RailStopped,
}

/// Why an arrived transfer of one of our assets is quarantined (section 3, "Quarantine").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuarantineReason {
    /// Above its asset's sanity ceiling.
    OverCeiling,
    /// Its amount would take the asset's gross flow past 2^125.
    OverFlow,
}

/// What an attempt does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttemptKind {
    /// The first send.
    Send,
    /// A fee bump of an earlier attempt.
    Bump,
    /// A cancel of an earlier attempt, paying the house.
    Cancel,
}

/// What a broadcast returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BroadcastResult {
    /// The network took it.
    Broadcast,
    /// The network refused it.
    Refused,
    /// No answer that says either.
    Unknown,
}

/// Why the house was adjusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AdjustReason {
    /// A loss: a negative amount.
    Loss,
    /// A gain: a positive amount.
    Gain,
    /// The local environment's faucet backing, in a journal with no rails.
    Seed,
}

/// The feed a custody cursor follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Feed {
    /// Deposits to our addresses.
    Deposits,
}

/// A ledger account (record format 2, section 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ledger {
    /// The asset's house: what the exchange itself holds.
    House,
    /// The asset's suspense: deposits not yet credited to an account.
    Suspense,
    /// The asset's fee account (amended 2026-11-14).
    Fees,
}

const ASSETS_2: [Asset; 4] = [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt];

/// The account id of an asset's ledger: `ff`, the role (`01` house, `02` suspense), then the
/// asset id's ASCII as hex, right-aligned (record format 2, section 3).
#[must_use]
pub fn ledger_id(ledger: Ledger, asset: Asset) -> AccountId {
    let mut bytes = [0_u8; 16];
    bytes[0] = 0xff;
    bytes[1] = match ledger {
        Ledger::House => 1,
        Ledger::Suspense => 2,
        Ledger::Fees => 3,
    };
    let id = asset_id(asset).as_bytes();
    let at = bytes.len().saturating_sub(id.len());
    bytes[at..].copy_from_slice(id);
    AccountId::new(u128::from_be_bytes(bytes))
}

/// The ledger an account id names, if it is one of section 3's.
#[must_use]
pub fn ledger_of(account: AccountId) -> Option<(Ledger, Asset)> {
    [Ledger::House, Ledger::Suspense, Ledger::Fees]
        .into_iter()
        .flat_map(|l| ASSETS_2.map(|a| (l, a)))
        .find(|(l, a)| ledger_id(*l, *a) == account)
}

/// Whether an account id is in the ledger range, `ff` first.
///
/// Under record format 2 no account is opened in it. A format-1 account whose random id starts
/// with `ff` stays a user account, since only [`ledger_id`]'s ids are ledgers (section 3).
#[must_use]
pub fn is_ledger(account: AccountId) -> bool {
    account.get().to_be_bytes()[0] == 0xff
}

/// What a custody record of record format 2 says (section 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustodyEvent {
    /// A mainnet pilot record or amended body.
    Pilot(Box<PilotEvent>),
    /// An account's deposit address on a rail. Key: (account, rail).
    DepositAddress {
        /// The rail.
        rail: String,
        /// The address.
        address: String,
    },
    /// A house address on a rail. Key: (rail, address, asset).
    HouseAddress {
        /// The rail.
        rail: String,
        /// The address.
        address: String,
        /// The rail's asset.
        asset: Asset,
    },
    /// A transfer to a house address. Key: (identity, occurrence).
    HouseFunded {
        /// The rail.
        rail: String,
        /// The rail's asset.
        asset: Asset,
        /// The block the transfer is in.
        block: Block,
        /// The transfer.
        identity: Identity,
        /// Its occurrence, from 1.
        occurrence: u64,
    },
    /// A transfer of a token that is none of ours to one of our addresses.
    ForeignReceived {
        /// The rail.
        rail: String,
        /// The block the transfer is in.
        block: Block,
        /// The transfer.
        identity: Identity,
        /// Its occurrence, from 1.
        occurrence: u64,
    },
    /// A transfer of one of our assets the ledgers do not take: quarantined, moving no money.
    DepositQuarantined {
        /// The rail.
        rail: String,
        /// The rail's asset.
        asset: Asset,
        /// The block the transfer is in.
        block: Block,
        /// The transfer.
        identity: Identity,
        /// Its occurrence, from 1.
        occurrence: u64,
        /// Why it is quarantined.
        reason: QuarantineReason,
    },
    /// A deposit credited to the account whose address it paid.
    DepositCredited {
        /// The rail.
        rail: String,
        /// The block the transfer is in.
        block: Block,
        /// The transfer.
        identity: Identity,
        /// Its occurrence, from 1.
        occurrence: u64,
    },
    /// A deposit held in its asset's suspense.
    DepositSuspense {
        /// The rail.
        rail: String,
        /// The asset whose suspense holds it: the rail's, or the token's for `wrong_asset`.
        asset: Asset,
        /// The block the transfer is in.
        block: Block,
        /// The transfer.
        identity: Identity,
        /// Its occurrence, from 1.
        occurrence: u64,
        /// Why it is in suspense.
        reason: SuspenseReason,
    },
    /// A disposition whose block left the chain.
    DepositRemoved {
        /// The transfer.
        identity: Identity,
        /// Its occurrence.
        occurrence: u64,
    },
    /// A suspense entry credited to the account by an operator.
    SuspenseCredited {
        /// The transfer.
        identity: Identity,
        /// Its occurrence.
        occurrence: u64,
        /// The operator who credited it.
        operator: OperatorKey,
        /// Why.
        evidence: String,
    },
    /// A withdrawal asked for; its id is this record's sequence number. Key: (account,
    /// `client_id`).
    WithdrawalRequested {
        /// The rail.
        rail: String,
        /// Where to.
        to: String,
        /// How much, in the asset's smallest unit.
        amount: u128,
        /// The exchange's fee: 0 under record format 2.
        fee: u128,
        /// The account's own id for it.
        client_id: u64,
    },
    /// A withdrawal cancelled before any attempt.
    WithdrawalCancelled {
        /// The withdrawal.
        id: u64,
    },
    /// An attempt built and signed. Key: (id, attempt).
    WithdrawalPrepared {
        /// The withdrawal.
        id: u64,
        /// The attempt, from 1.
        attempt: u64,
        /// What it does.
        kind: AttemptKind,
        /// Core's change output index.
        change: Option<u64>,
        /// When it can no longer be mined, if the network has such a time.
        expiry: Option<UtcMicros>,
        /// The network fee, in the rail's fee coin.
        network_fee: u128,
        /// The signed transaction.
        tx: Vec<u8>,
        /// Its id.
        txid: [u8; 32],
    },
    /// An attempt marked the one in flight. Key: (id, attempt).
    WithdrawalSent {
        /// The withdrawal.
        id: u64,
        /// The attempt.
        attempt: u64,
        /// The attempt's transaction id.
        txid: [u8; 32],
    },
    /// One broadcast of an attempt.
    WithdrawalBroadcast {
        /// The withdrawal.
        id: u64,
        /// The attempt.
        attempt: u64,
        /// What the network said.
        result: BroadcastResult,
        /// Why it refused: only with `refused`.
        reason: Option<String>,
    },
    /// An attempt confirmed. Key: (id, attempt, occurrence).
    WithdrawalCompleted {
        /// The withdrawal.
        id: u64,
        /// The attempt.
        attempt: u64,
        /// Its occurrence, from 1.
        occurrence: u64,
        /// The block it is in.
        block: Block,
        /// The attempt's prepared network fee.
        network_fee: u128,
        /// The attempt's transaction id.
        txid: [u8; 32],
    },
    /// A completion whose block left the chain. Key: (id, attempt, occurrence).
    WithdrawalReopened {
        /// The withdrawal.
        id: u64,
        /// The attempt.
        attempt: u64,
        /// The completion's occurrence.
        occurrence: u64,
    },
    /// A second attempt of a completed withdrawal also confirmed. Key: (id, attempt,
    /// occurrence).
    WithdrawalPaidTwice {
        /// The withdrawal.
        id: u64,
        /// The attempt.
        attempt: u64,
        /// Its occurrence, from 1.
        occurrence: u64,
        /// The withdrawal's amount, paid again.
        amount: u128,
        /// The block it is in.
        block: Block,
        /// The attempt's prepared network fee.
        network_fee: u128,
        /// The attempt's transaction id.
        txid: [u8; 32],
    },
    /// A paid-twice record undone. Key: (id, attempt, occurrence).
    WithdrawalPaidTwiceReversed {
        /// The withdrawal.
        id: u64,
        /// The attempt.
        attempt: u64,
        /// The paid-twice record's occurrence.
        occurrence: u64,
    },
    /// Every attempt made impossible. Key: (id, occurrence).
    WithdrawalFailed {
        /// The withdrawal.
        id: u64,
        /// Its occurrence, from 1.
        occurrence: u64,
        /// The prepared network fee of our attempts among the spenders.
        network_fee: u128,
        /// The proof, by attempt rising.
        proof: Vec<ProofAttempt>,
    },
    /// A failure undone. Key: (id, occurrence).
    WithdrawalFailureReversed {
        /// The withdrawal.
        id: u64,
        /// The failure's occurrence.
        occurrence: u64,
    },
    /// The house moved by both operators. Key: nonce.
    HouseAdjusted {
        /// The asset.
        asset: Asset,
        /// The signed amount, at most 2^64 - 1 either way.
        amount: i128,
        /// Why.
        reason: AdjustReason,
        /// The value both operators signed before the write.
        nonce: u128,
        /// What shows it.
        evidence: String,
        /// The two signatures, by operator rising.
        operators: [OperatorSignature; 2],
    },
    /// The limits in force replaced by both operators. Key: nonce, one space with
    /// `house_adjusted`'s.
    LimitsChanged {
        /// The limits from this record on, boxed so the event stays small.
        limits: Box<Limits>,
        /// The value both operators signed before the write.
        nonce: u128,
        /// The two signatures, by operator rising.
        operators: [OperatorSignature; 2],
    },
    /// How far the custody service has read a rail's feed. Key: (rail, feed, position).
    CustodyCursor {
        /// The rail.
        rail: String,
        /// The feed.
        feed: Feed,
        /// The block read to.
        position: Block,
    },
    /// A production key created for its owner.
    KeyCreated {
        /// The permitted networks.
        ip_ranges: Vec<String>,
        /// The key identifier.
        key_id: [u8; 16],
        /// The creation operation identifier.
        operation_id: [u8; 16],
        /// The permissions granted to the key.
        permissions: Vec<String>,
    },
    /// A production key's scopes replaced.
    KeyScopesChanged {
        /// The permitted networks.
        ip_ranges: Vec<String>,
        /// The key identifier.
        key_id: [u8; 16],
        /// The permissions granted to the key.
        permissions: Vec<String>,
    },
    /// A production key revoked.
    KeyRevoked {
        /// The key identifier.
        key_id: [u8; 16],
    },
    /// The on-chain holdings of an asset against what the journal owes at a cut. Key: (asset,
    /// cut).
    Reconciliation {
        /// The asset.
        asset: Asset,
        /// The journal position the exchange cut at.
        cut: Position,
        /// The holdings, plus the final outs, less the final ins, less what is owed.
        difference: i128,
        /// What the chain holds at `heights`.
        holdings: u128,
        /// What the journal owes at `cut`.
        owed: i128,
        /// The rails' heights, by rail.
        heights: Vec<RailHeight>,
        /// Deposits the chain shows as final that the journal does not yet hold, by canonical
        /// JSON.
        final_unjournaled_in: Vec<Identity>,
        /// Final attempts the journal does not yet hold as final, by id then attempt.
        final_unjournaled_out: Vec<FinalOut>,
        /// Foreign transfers to our addresses, by canonical JSON.
        foreign: Vec<Identity>,
    },
}

impl CustodyEvent {
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Pilot(event) => event.kind(),
            Self::DepositAddress { .. } => "deposit_address",
            Self::HouseAddress { .. } => "house_address",
            Self::HouseFunded { .. } => "house_funded",
            Self::ForeignReceived { .. } => "foreign_received",
            Self::DepositQuarantined { .. } => "deposit_quarantined",
            Self::DepositCredited { .. } => "deposit_credited",
            Self::DepositSuspense { .. } => "deposit_suspense",
            Self::DepositRemoved { .. } => "deposit_removed",
            Self::SuspenseCredited { .. } => "suspense_credited",
            Self::WithdrawalRequested { .. } => "withdrawal_requested",
            Self::WithdrawalCancelled { .. } => "withdrawal_cancelled",
            Self::WithdrawalPrepared { .. } => "withdrawal_prepared",
            Self::WithdrawalSent { .. } => "withdrawal_sent",
            Self::WithdrawalBroadcast { .. } => "withdrawal_broadcast",
            Self::WithdrawalCompleted { .. } => "withdrawal_completed",
            Self::WithdrawalReopened { .. } => "withdrawal_reopened",
            Self::WithdrawalPaidTwice { .. } => "withdrawal_paid_twice",
            Self::WithdrawalPaidTwiceReversed { .. } => "withdrawal_paid_twice_reversed",
            Self::WithdrawalFailed { .. } => "withdrawal_failed",
            Self::WithdrawalFailureReversed { .. } => "withdrawal_failure_reversed",
            Self::HouseAdjusted { .. } => "house_adjusted",
            Self::LimitsChanged { .. } => "limits_changed",
            Self::CustodyCursor { .. } => "custody_cursor",
            Self::KeyCreated { .. } => "key_created",
            Self::KeyScopesChanged { .. } => "key_scopes_changed",
            Self::KeyRevoked { .. } => "key_revoked",
            Self::Reconciliation { .. } => "reconciliation",
        }
    }

    /// The rails the record names: its `rail`, or a reconciliation's `heights`.
    #[must_use]
    pub fn rails(&self) -> Vec<&str> {
        match self {
            Self::Pilot(event) => event.rails(),
            Self::DepositAddress { rail, .. }
            | Self::HouseAddress { rail, .. }
            | Self::HouseFunded { rail, .. }
            | Self::ForeignReceived { rail, .. }
            | Self::DepositQuarantined { rail, .. }
            | Self::DepositCredited { rail, .. }
            | Self::DepositSuspense { rail, .. }
            | Self::WithdrawalRequested { rail, .. }
            | Self::CustodyCursor { rail, .. } => vec![rail.as_str()],
            Self::Reconciliation { heights, .. } => {
                heights.iter().map(|h| h.rail.as_str()).collect()
            }
            Self::DepositRemoved { .. }
            | Self::SuspenseCredited { .. }
            | Self::WithdrawalCancelled { .. }
            | Self::WithdrawalPrepared { .. }
            | Self::WithdrawalSent { .. }
            | Self::WithdrawalBroadcast { .. }
            | Self::WithdrawalCompleted { .. }
            | Self::WithdrawalReopened { .. }
            | Self::WithdrawalPaidTwice { .. }
            | Self::WithdrawalPaidTwiceReversed { .. }
            | Self::WithdrawalFailed { .. }
            | Self::WithdrawalFailureReversed { .. }
            | Self::HouseAdjusted { .. }
            | Self::LimitsChanged { .. }
            | Self::KeyCreated { .. }
            | Self::KeyScopesChanged { .. }
            | Self::KeyRevoked { .. } => Vec::new(),
        }
    }

    fn rail(&self) -> Option<&str> {
        match self {
            Self::Reconciliation { .. } => None,
            other @ (Self::Pilot(_)
            | Self::DepositAddress { .. }
            | Self::HouseAddress { .. }
            | Self::HouseFunded { .. }
            | Self::ForeignReceived { .. }
            | Self::DepositQuarantined { .. }
            | Self::DepositCredited { .. }
            | Self::DepositSuspense { .. }
            | Self::DepositRemoved { .. }
            | Self::SuspenseCredited { .. }
            | Self::WithdrawalRequested { .. }
            | Self::WithdrawalCancelled { .. }
            | Self::WithdrawalPrepared { .. }
            | Self::WithdrawalSent { .. }
            | Self::WithdrawalBroadcast { .. }
            | Self::WithdrawalCompleted { .. }
            | Self::WithdrawalReopened { .. }
            | Self::WithdrawalPaidTwice { .. }
            | Self::WithdrawalPaidTwiceReversed { .. }
            | Self::WithdrawalFailed { .. }
            | Self::WithdrawalFailureReversed { .. }
            | Self::HouseAdjusted { .. }
            | Self::LimitsChanged { .. }
            | Self::CustodyCursor { .. }
            | Self::KeyCreated { .. }
            | Self::KeyScopesChanged { .. }
            | Self::KeyRevoked { .. }) => other.rails().first().copied(),
        }
    }

    fn held_json(&self) -> Value {
        match self {
            Self::DepositSuspense {
                rail,
                asset,
                block,
                identity,
                occurrence,
                reason,
            } => held_value(
                rail,
                *asset,
                block,
                identity,
                *occurrence,
                suspense_name(*reason),
            ),
            Self::DepositQuarantined {
                rail,
                asset,
                block,
                identity,
                occurrence,
                reason,
            } => held_value(
                rail,
                *asset,
                block,
                identity,
                *occurrence,
                quarantine_name(*reason),
            ),
            Self::Pilot(_)
            | Self::DepositAddress { .. }
            | Self::HouseAddress { .. }
            | Self::HouseFunded { .. }
            | Self::ForeignReceived { .. }
            | Self::DepositCredited { .. }
            | Self::DepositRemoved { .. }
            | Self::SuspenseCredited { .. }
            | Self::WithdrawalRequested { .. }
            | Self::WithdrawalCancelled { .. }
            | Self::WithdrawalPrepared { .. }
            | Self::WithdrawalSent { .. }
            | Self::WithdrawalBroadcast { .. }
            | Self::WithdrawalCompleted { .. }
            | Self::WithdrawalReopened { .. }
            | Self::WithdrawalPaidTwice { .. }
            | Self::WithdrawalPaidTwiceReversed { .. }
            | Self::WithdrawalFailed { .. }
            | Self::WithdrawalFailureReversed { .. }
            | Self::HouseAdjusted { .. }
            | Self::LimitsChanged { .. }
            | Self::CustodyCursor { .. }
            | Self::KeyCreated { .. }
            | Self::KeyScopesChanged { .. }
            | Self::KeyRevoked { .. }
            | Self::Reconciliation { .. } => Value::Null,
        }
    }

    pub(crate) fn to_value(&self) -> Result<Value, JournalError> {
        Ok(match self {
            Self::Pilot(event) => event.value()?,
            Self::DepositAddress { rail, address } => json!({"address": address, "rail": rail}),
            Self::HouseAddress {
                rail,
                address,
                asset,
            } => json!({"address": address, "asset": asset_id(*asset), "rail": rail}),
            Self::HouseFunded {
                rail,
                asset,
                block,
                identity,
                occurrence,
            } => json!({
                "asset": asset_id(*asset),
                "block": block_value(block),
                "identity": identity_value(identity),
                "occurrence": occurrence,
                "rail": rail,
            }),
            Self::ForeignReceived {
                rail,
                block,
                identity,
                occurrence,
            }
            | Self::DepositCredited {
                rail,
                block,
                identity,
                occurrence,
            } => json!({
                "block": block_value(block),
                "identity": identity_value(identity),
                "occurrence": occurrence,
                "rail": rail,
            }),
            Self::DepositSuspense { .. } | Self::DepositQuarantined { .. } => self.held_json(),
            Self::DepositRemoved {
                identity,
                occurrence,
            } => json!({"identity": identity_value(identity), "occurrence": occurrence}),
            Self::SuspenseCredited {
                identity,
                occurrence,
                operator,
                evidence,
            } => json!({
                "evidence": evidence,
                "identity": identity_value(identity),
                "occurrence": occurrence,
                "operator": operator.to_string(),
            }),
            Self::WithdrawalRequested {
                rail,
                to,
                amount,
                fee,
                client_id,
            } => json!({
                "amount": amount.to_string(),
                "client_id": client_id,
                "fee": fee.to_string(),
                "rail": rail,
                "to": to,
            }),
            Self::HouseAdjusted { .. } | Self::LimitsChanged { .. } => self.signed_value()?,
            Self::CustodyCursor {
                rail,
                feed: Feed::Deposits,
                position,
            } => json!({"feed": "deposits", "position": block_value(position), "rail": rail}),
            Self::KeyCreated {
                ip_ranges,
                key_id,
                operation_id,
                permissions,
            } => {
                json!({"ip_ranges": ip_ranges, "key_id": hex(key_id), "operation_id": hex(operation_id), "permissions": permissions})
            }
            Self::KeyScopesChanged {
                ip_ranges,
                key_id,
                permissions,
            } => json!({"ip_ranges": ip_ranges, "key_id": hex(key_id), "permissions": permissions}),
            Self::KeyRevoked { key_id } => json!({"key_id": hex(key_id)}),
            Self::Reconciliation { .. } => reconciliation_value(self)?,
            Self::WithdrawalCancelled { .. }
            | Self::WithdrawalPrepared { .. }
            | Self::WithdrawalSent { .. }
            | Self::WithdrawalBroadcast { .. }
            | Self::WithdrawalCompleted { .. }
            | Self::WithdrawalReopened { .. }
            | Self::WithdrawalPaidTwice { .. }
            | Self::WithdrawalPaidTwiceReversed { .. }
            | Self::WithdrawalFailed { .. }
            | Self::WithdrawalFailureReversed { .. } => withdrawal_value(self)?,
        })
    }

    fn signed_value(&self) -> Result<Value, JournalError> {
        let operators = self.signatures()?;
        let mut value = self.unsigned_body()?;
        if let Some(map) = value.as_object_mut() {
            map.insert(
                "operators".to_owned(),
                operators
                    .iter()
                    .map(|s| {
                        json!({
                            "operator": s.operator.to_string(),
                            "signature": hex(&s.signature),
                        })
                    })
                    .collect(),
            );
        }
        Ok(value)
    }

    fn signatures(&self) -> Result<&[OperatorSignature; 2], JournalError> {
        match self {
            Self::HouseAdjusted { operators, .. } | Self::LimitsChanged { operators, .. } => {
                Ok(operators)
            }
            Self::Pilot(_)
            | Self::DepositAddress { .. }
            | Self::HouseAddress { .. }
            | Self::HouseFunded { .. }
            | Self::ForeignReceived { .. }
            | Self::DepositQuarantined { .. }
            | Self::DepositCredited { .. }
            | Self::DepositSuspense { .. }
            | Self::DepositRemoved { .. }
            | Self::SuspenseCredited { .. }
            | Self::WithdrawalRequested { .. }
            | Self::WithdrawalCancelled { .. }
            | Self::WithdrawalPrepared { .. }
            | Self::WithdrawalSent { .. }
            | Self::WithdrawalBroadcast { .. }
            | Self::WithdrawalCompleted { .. }
            | Self::WithdrawalReopened { .. }
            | Self::WithdrawalPaidTwice { .. }
            | Self::WithdrawalPaidTwiceReversed { .. }
            | Self::WithdrawalFailed { .. }
            | Self::WithdrawalFailureReversed { .. }
            | Self::CustodyCursor { .. }
            | Self::KeyCreated { .. }
            | Self::KeyScopesChanged { .. }
            | Self::KeyRevoked { .. }
            | Self::Reconciliation { .. } => Err(JournalError::new(
                "neither a house_adjusted nor a limits_changed",
                self.kind(),
            )),
        }
    }

    /// The body a `house_adjusted`'s or a `limits_changed`'s operators sign: every field but
    /// `operators` (record format 2, section 4, "Operator signatures").
    ///
    /// # Errors
    ///
    /// Fails if this is neither kind.
    pub fn unsigned_body(&self) -> Result<Value, JournalError> {
        match self {
            Self::HouseAdjusted {
                asset,
                amount,
                reason,
                nonce,
                evidence,
                ..
            } => Ok(json!({
                "amount": signed_text(*amount),
                "asset": asset_id(*asset),
                "evidence": evidence,
                "nonce": format!("{nonce:032x}"),
                "reason": adjust_name(*reason),
            })),
            Self::LimitsChanged { limits, nonce, .. } => Ok(json!({
                "limits": serde_json::to_value(limits.to_wire())
                    .map_err(|e| JournalError::new("cannot encode", e))?,
                "markets": serde_json::to_value(limits.markets().to_wire())
                    .map_err(|e| JournalError::new("cannot encode", e))?,
                "nonce": format!("{nonce:032x}"),
            })),
            Self::Pilot(_)
            | Self::DepositAddress { .. }
            | Self::HouseAddress { .. }
            | Self::HouseFunded { .. }
            | Self::ForeignReceived { .. }
            | Self::DepositQuarantined { .. }
            | Self::DepositCredited { .. }
            | Self::DepositSuspense { .. }
            | Self::DepositRemoved { .. }
            | Self::SuspenseCredited { .. }
            | Self::WithdrawalRequested { .. }
            | Self::WithdrawalCancelled { .. }
            | Self::WithdrawalPrepared { .. }
            | Self::WithdrawalSent { .. }
            | Self::WithdrawalBroadcast { .. }
            | Self::WithdrawalCompleted { .. }
            | Self::WithdrawalReopened { .. }
            | Self::WithdrawalPaidTwice { .. }
            | Self::WithdrawalPaidTwiceReversed { .. }
            | Self::WithdrawalFailed { .. }
            | Self::WithdrawalFailureReversed { .. }
            | Self::CustodyCursor { .. }
            | Self::KeyCreated { .. }
            | Self::KeyScopesChanged { .. }
            | Self::KeyRevoked { .. }
            | Self::Reconciliation { .. } => Err(JournalError::new(
                "neither a house_adjusted nor a limits_changed",
                self.kind(),
            )),
        }
    }

    /// The bytes a signed kind's operators sign: its kind's tag (`fbx-house-adjusted-v1` or
    /// `fbx-limits-changed-v1`), then the canonical JSON of its body without `operators` (record
    /// format 2, section 4).
    ///
    /// # Errors
    ///
    /// Fails if this is neither a `house_adjusted` nor a `limits_changed`.
    pub fn signed_message(&self) -> Result<Vec<u8>, JournalError> {
        let tag = if matches!(self, Self::LimitsChanged { .. }) {
            LIMITS_CHANGED_TAG
        } else {
            HOUSE_ADJUSTED_TAG
        };
        let mut message = tag.as_bytes().to_vec();
        message.extend_from_slice(canonical_text(&self.unsigned_body()?)?.as_bytes());
        Ok(message)
    }

    /// Checks a signed kind's two signatures against the generation's two operator keys: both
    /// keys sign, each key is its point's canonical encoding, and each signature verifies over
    /// the kind's own tag (Ed25519, RFC 8032, cofactorless as the RFC's reference code).
    ///
    /// # Errors
    ///
    /// Fails if this is neither a `house_adjusted` nor a `limits_changed`, if its operators are
    /// not exactly `keys`, or if a signature does not verify, naming the operator.
    pub fn verify_operators(&self, keys: &[OperatorKey; 2]) -> Result<(), JournalError> {
        let operators = self.signatures()?;
        if operators.map(|s| s.operator) != *keys {
            return Err(JournalError::new(
                "a signed record not signed by both of the generation's operator keys",
                operators[1].operator,
            ));
        }
        let message = self.signed_message()?;
        for s in operators {
            if !s.operator.is_point() {
                return Err(JournalError::new(
                    "an operator key that is not its point's canonical encoding (RFC 8032)",
                    s.operator,
                ));
            }
            let key = VerifyingKey::from_bytes(s.operator.as_bytes())
                .map_err(|e| JournalError::new("an operator key that is no Ed25519 key", e))?;
            key.verify(&message, &Signature::from_bytes(&s.signature))
                .map_err(|_e| {
                    JournalError::new("an operator signature that does not verify", s.operator)
                })?;
        }
        Ok(())
    }

    /// The nonce of a signed mainnet record, including a service-caused pause.
    ///
    /// # Errors
    ///
    /// Fails if the record is not a signed mainnet kind or its nonce is invalid.
    pub fn mainnet_nonce(&self) -> Result<u128, JournalError> {
        let value = self.to_value()?;
        parse_hex128(value.get("nonce").and_then(Value::as_str).ok_or_else(|| {
            JournalError::new("a signed mainnet record needs a nonce", self.kind())
        })?)
    }

    /// The bytes signed by mainnet operators, bound to launch and generation.
    ///
    /// # Errors
    ///
    /// Fails if the record is not a signed mainnet kind.
    pub fn mainnet_signed_message(
        &self,
        launch_hash: crate::RecordHash,
        generation: Generation,
    ) -> Result<Vec<u8>, JournalError> {
        self.signed_message_of(launch_hash, generation, None)
    }

    /// The bytes both operators sign for a pilot-rules `deposit_address`: a mainnet signed
    /// kind's, with the seat's account after the generation, so a signature binds the address to
    /// its account (plan 1zr section 4, "Both operators sign every seat address").
    ///
    /// # Errors
    ///
    /// Fails if the record is not a pilot-rules `deposit_address`.
    pub fn seat_signed_message(
        &self,
        launch_hash: crate::RecordHash,
        generation: Generation,
        account: AccountId,
    ) -> Result<Vec<u8>, JournalError> {
        self.signed_message_of(launch_hash, generation, Some(account))
    }

    fn signed_message_of(
        &self,
        launch_hash: crate::RecordHash,
        generation: Generation,
        account: Option<AccountId>,
    ) -> Result<Vec<u8>, JournalError> {
        let kind = self.kind();
        if (kind == "deposit_address") != account.is_some() {
            return Err(JournalError::new(
                "a seat address, and only a seat address, is signed with its account",
                kind,
            ));
        }
        if ![
            "pilot_account_enrolled",
            "owner_wallet_added",
            "owner_wallet_removed",
            "owner_wallet_confirmed",
            "attempt_resolved",
            "rail_paused",
            "rail_resumed",
            "rail_closing",
            "house_address",
            "house_adjusted",
            "limits_changed",
            "deposit_address",
            "market_halt",
            "deposits_stop",
            "withdrawals_stop",
        ]
        .contains(&kind)
        {
            return Err(JournalError::new("not a signed mainnet kind", kind));
        }
        let mut body = self.to_value()?;
        let fields = body
            .as_object_mut()
            .ok_or_else(|| JournalError::new("not a signed body", kind))?;
        fields
            .remove("operators")
            .ok_or_else(|| JournalError::new("missing operators", kind))?;
        self.mainnet_nonce()?;
        let tag = format!("fbx-{}-v1", kind.replace('_', "-"));
        let mut message = format!("{tag}{launch_hash}{:032x}", generation.get()).into_bytes();
        if let Some(account) = account {
            message.extend_from_slice(format!("{:032x}", account.get()).as_bytes());
        }
        message.extend_from_slice(canonical_text(&body)?.as_bytes());
        Ok(message)
    }

    /// Checks the mainnet signatures and the special pause signer rule.
    ///
    /// # Errors
    ///
    /// Fails if the signer set, cause, keys, or signature is invalid.
    pub fn verify_mainnet_operators(
        &self,
        keys: &[OperatorKey; 2],
        launch_hash: crate::RecordHash,
        generation: Generation,
    ) -> Result<(), JournalError> {
        let message = self.mainnet_signed_message(launch_hash, generation)?;
        self.verify_signed_by(keys, &message)
    }

    /// Checks both operators' signatures on a pilot-rules `deposit_address` over
    /// [`Self::seat_signed_message`].
    ///
    /// # Errors
    ///
    /// Fails if the record is no pilot-rules seat address, or its signer set, keys or signatures
    /// are invalid.
    pub fn verify_seat_operators(
        &self,
        keys: &[OperatorKey; 2],
        launch_hash: crate::RecordHash,
        generation: Generation,
        account: AccountId,
    ) -> Result<(), JournalError> {
        let message = self.seat_signed_message(launch_hash, generation, account)?;
        self.verify_signed_by(keys, &message)
    }

    fn verify_signed_by(
        &self,
        keys: &[OperatorKey; 2],
        message: &[u8],
    ) -> Result<(), JournalError> {
        let value = self.to_value()?;
        let signatures = value
            .get("operators")
            .and_then(Value::as_array)
            .ok_or_else(|| JournalError::new("missing signatures", self.kind()))?;
        let pause = self.kind() == "rail_paused";
        let switch = self.kill_switch().transpose()?;
        if let Some(switch) = switch {
            if signatures.len() != if switch.on { 1 } else { 2 } {
                return Err(JournalError::new(
                    "a stop carries one operator's signature and a resume both",
                    self.kind(),
                ));
            }
        } else if pause {
            let operator = match value.get("cause").and_then(Value::as_str) {
                Some("operator") => true,
                Some("node" | "provider" | "uncertain_send" | "usdt_check") => false,
                _ => return Err(JournalError::new("invalid pause cause", self.kind())),
            };
            if signatures.len() != usize::from(operator) {
                return Err(JournalError::new(
                    "pause cause and signer count differ",
                    self.kind(),
                ));
            }
        } else if signatures.len() != 2 {
            return Err(JournalError::new("both operators must sign", self.kind()));
        }
        let mut given = Vec::new();
        for signature in signatures {
            let f = fields(signature, &["operator", "signature"])?;
            let operator: OperatorKey = text(f, "operator")?.parse()?;
            let signature = hex_bytes::<64>(text(f, "signature")?)?;
            if !keys.contains(&operator) || !operator.is_point() {
                return Err(JournalError::new("unknown or invalid operator", operator));
            }
            let key = VerifyingKey::from_bytes(operator.as_bytes())
                .map_err(|e| JournalError::new("invalid operator", e))?;
            key.verify(message, &Signature::from_bytes(&signature))
                .map_err(|e| JournalError::new("invalid operator signature", e))?;
            given.push(operator);
        }
        let one = pause || switch.is_some_and(|s| s.on);
        if !one && given.as_slice() != keys {
            return Err(JournalError::new("both operators must sign", self.kind()));
        }
        Ok(())
    }

    /// What a kill switch record says: its switch, whether it stops or resumes, the stop a
    /// resume names and its nonce (plan 1zt section 5.1); `None` for any other record.
    ///
    /// # Errors
    ///
    /// Fails if the record's nonce or named stop is outside its grammar.
    #[must_use]
    pub fn kill_switch(&self) -> Option<Result<SwitchRecord, JournalError>> {
        if let Self::Pilot(event) = self {
            event.kill_switch()
        } else {
            None
        }
    }

    /// Parses the body of a record an operator signs in a mainnet journal (record format 2,
    /// "Pilot signatures"), `operators` included, as the journal holds it: one of the eight
    /// signed pilot kinds, the mainnet `house_address` or a pilot-rules seat `deposit_address`
    /// (plan 1zr section 4), whose account is outside the body.
    ///
    /// # Errors
    ///
    /// Fails for another kind, or a body its kind's grammar refuses.
    pub fn from_operator_body(kind: &str, body: &Value) -> Result<Self, JournalError> {
        const SIGNED: [&str; 10] = [
            "pilot_account_enrolled",
            "owner_wallet_added",
            "owner_wallet_removed",
            "owner_wallet_confirmed",
            "attempt_resolved",
            "rail_paused",
            "rail_resumed",
            "rail_closing",
            "house_address",
            "deposit_address",
        ];
        if !SIGNED.contains(&kind) {
            return Err(JournalError::new("not an operator-signed pilot kind", kind));
        }
        let event = Self::from_value(kind, body)
            .ok_or_else(|| JournalError::new("not a mainnet operator body", kind))??;
        if event.kind() != kind || !matches!(event, Self::Pilot(_)) {
            return Err(JournalError::new("not a mainnet operator body", kind));
        }
        Ok(event)
    }

    /// A record of plan 1zr in its pilot-rules form (plan 1zr section 4) from its kind and its
    /// body as the journal holds it: what the writer writes when it books a receipt's gas.
    ///
    /// # Errors
    ///
    /// Fails for a body that is not in a plan 1zr kind's pilot-rules form, or one its grammar
    /// refuses.
    pub fn pilot_rules(kind: &str, body: &Value) -> Result<Self, JournalError> {
        match PilotEvent::parse(kind, body) {
            Some(Ok(event @ PilotEvent::Zr(_))) => Ok(Self::Pilot(Box::new(event))),
            Some(Err(e)) => Err(e),
            Some(Ok(_)) | None => Err(JournalError::new("not a plan 1zr record", kind)),
        }
    }

    /// The record's body as the journal writes it, `operators` included.
    ///
    /// # Errors
    ///
    /// Fails if the event cannot be written as a body.
    pub fn body_value(&self) -> Result<Value, JournalError> {
        self.to_value()
    }

    /// A `house_adjusted` from its body as the journal writes it, `operators` included: the form
    /// [`CustodyEvent::body_value`] gives (record format 2, section 4). Only the grammar is
    /// checked here; the signatures are checked against a generation's keys when it is written.
    ///
    /// # Errors
    ///
    /// Fails for a body outside `house_adjusted`'s grammar.
    pub fn house_adjusted_from_body(body: &Value) -> Result<Self, JournalError> {
        house_and_feeds("house_adjusted", body)
    }

    pub(crate) fn from_value(kind: &str, value: &Value) -> Option<Result<Self, JournalError>> {
        if let Some(event) = PilotEvent::parse(kind, value) {
            return Some(event.map(|event| Self::Pilot(Box::new(event))));
        }
        if kind == "deposit_suspense"
            && matches!(
                value.get("reason").and_then(Value::as_str),
                Some("unknown_origin" | "rail_stopped")
            )
        {
            return Some(Err(JournalError::new(
                "mainnet suspense requires origin",
                kind,
            )));
        }
        let parse = match kind {
            "deposit_address" | "house_address" | "withdrawal_requested" => addressed,
            "house_funded"
            | "foreign_received"
            | "deposit_quarantined"
            | "deposit_credited"
            | "deposit_suspense" => disposition,
            "deposit_removed" | "suspense_credited" => after_disposition,
            "withdrawal_cancelled"
            | "withdrawal_sent"
            | "withdrawal_broadcast"
            | "withdrawal_reopened"
            | "withdrawal_paid_twice_reversed"
            | "withdrawal_failure_reversed" => attempt_step,
            "withdrawal_prepared"
            | "withdrawal_completed"
            | "withdrawal_paid_twice"
            | "withdrawal_failed" => attempt_money,
            "key_created" | "key_scopes_changed" | "key_revoked" => key_event,
            "house_adjusted" | "limits_changed" | "custody_cursor" | "reconciliation" => {
                house_and_feeds
            }
            _ => return None,
        };
        Some(parse(kind, value))
    }

    /// Checks what section 4 holds of the record alone: grammars, ranges, orders and the
    /// account it concerns.
    pub(crate) fn check(&self, account: Option<AccountId>) -> Result<(), JournalError> {
        if let Self::Pilot(event) = self {
            return event.check(account);
        }
        if matches!(
            self,
            Self::DepositSuspense {
                reason: SuspenseReason::UnknownOrigin | SuspenseReason::RailStopped,
                ..
            }
        ) {
            return Err(JournalError::new(
                "mainnet suspense requires origin",
                self.kind(),
            ));
        }
        self.check_account(account)?;
        for rail in self.rails() {
            check_rail(rail)?;
        }
        self.check_fields()?;
        self.check_amounts()?;
        self.check_identity()
    }

    fn check_amounts(&self) -> Result<(), JournalError> {
        let amounts: Vec<u128> = match self {
            Self::WithdrawalRequested { amount, fee, .. } => vec![*amount, *fee],
            Self::WithdrawalPrepared { network_fee, .. }
            | Self::WithdrawalCompleted { network_fee, .. }
            | Self::WithdrawalFailed { network_fee, .. } => vec![*network_fee],
            Self::WithdrawalPaidTwice {
                amount,
                network_fee,
                ..
            } => vec![*amount, *network_fee],
            Self::Reconciliation {
                holdings,
                final_unjournaled_in,
                final_unjournaled_out,
                foreign,
                ..
            } => {
                for identity in final_unjournaled_in.iter().chain(foreign) {
                    check_identity_grammar(identity)?;
                }
                [*holdings]
                    .into_iter()
                    .chain(final_unjournaled_out.iter().map(|o| o.amount))
                    .collect()
            }
            Self::Pilot(_)
            | Self::DepositAddress { .. }
            | Self::HouseAddress { .. }
            | Self::HouseFunded { .. }
            | Self::ForeignReceived { .. }
            | Self::DepositQuarantined { .. }
            | Self::DepositCredited { .. }
            | Self::DepositSuspense { .. }
            | Self::DepositRemoved { .. }
            | Self::SuspenseCredited { .. }
            | Self::WithdrawalCancelled { .. }
            | Self::WithdrawalSent { .. }
            | Self::WithdrawalBroadcast { .. }
            | Self::WithdrawalReopened { .. }
            | Self::WithdrawalPaidTwiceReversed { .. }
            | Self::WithdrawalFailureReversed { .. }
            | Self::HouseAdjusted { .. }
            | Self::LimitsChanged { .. }
            | Self::CustodyCursor { .. }
            | Self::KeyCreated { .. }
            | Self::KeyScopesChanged { .. }
            | Self::KeyRevoked { .. } => Vec::new(),
        };
        for amount in amounts {
            bounded(amount)?;
        }
        Ok(())
    }

    fn check_account(&self, account: Option<AccountId>) -> Result<(), JournalError> {
        let wanted = match self {
            Self::ForeignReceived { .. }
            | Self::DepositQuarantined { .. }
            | Self::LimitsChanged { .. }
            | Self::CustodyCursor { .. }
            | Self::Reconciliation { .. } => account.is_none(),
            Self::HouseAddress { asset, .. }
            | Self::HouseFunded { asset, .. }
            | Self::HouseAdjusted { asset, .. } => {
                account == Some(ledger_id(Ledger::House, *asset))
            }
            Self::DepositSuspense { asset, .. } => {
                account == Some(ledger_id(Ledger::Suspense, *asset))
            }
            Self::DepositRemoved { .. } => true,
            Self::Pilot(_)
            | Self::DepositAddress { .. }
            | Self::DepositCredited { .. }
            | Self::SuspenseCredited { .. }
            | Self::WithdrawalRequested { .. }
            | Self::KeyCreated { .. }
            | Self::KeyScopesChanged { .. }
            | Self::KeyRevoked { .. } => account.is_some_and(|a| ledger_of(a).is_none()),
            Self::WithdrawalCancelled { .. }
            | Self::WithdrawalPrepared { .. }
            | Self::WithdrawalSent { .. }
            | Self::WithdrawalBroadcast { .. }
            | Self::WithdrawalCompleted { .. }
            | Self::WithdrawalReopened { .. }
            | Self::WithdrawalPaidTwice { .. }
            | Self::WithdrawalPaidTwiceReversed { .. }
            | Self::WithdrawalFailed { .. }
            | Self::WithdrawalFailureReversed { .. } => zr::user_or_house(account),
        };
        if wanted {
            Ok(())
        } else {
            Err(JournalError::new(
                "a custody record concerning another account than section 4's",
                self.kind(),
            ))
        }
    }

    fn check_fields(&self) -> Result<(), JournalError> {
        match self {
            Self::DepositAddress { rail, address } => {
                check_address(address)?;
                check_user_asset(rail)
            }
            Self::HouseAddress {
                rail,
                address,
                asset,
            } => {
                check_address(address)?;
                check_rail_asset(rail, *asset)
            }
            Self::HouseFunded {
                rail,
                asset,
                occurrence,
                ..
            } => {
                check_from_1("occurrence", *occurrence)?;
                check_rail_asset(rail, *asset)
            }
            Self::DepositSuspense {
                rail,
                asset,
                occurrence,
                reason,
                ..
            } => {
                check_from_1("occurrence", *occurrence)?;
                if *reason == SuspenseReason::WrongAsset {
                    Ok(())
                } else {
                    check_rail_asset(rail, *asset)
                }
            }
            Self::ForeignReceived { occurrence, .. }
            | Self::DepositQuarantined { occurrence, .. }
            | Self::DepositCredited { occurrence, .. }
            | Self::DepositRemoved { occurrence, .. } => check_from_1("occurrence", *occurrence),
            Self::SuspenseCredited {
                occurrence,
                evidence,
                ..
            } => {
                check_from_1("occurrence", *occurrence)?;
                check_text(evidence)
            }
            Self::WithdrawalRequested { rail, to, fee, .. } => {
                check_address(to)?;
                if *fee != 0 {
                    return Err(JournalError::new("a withdrawal fee other than 0", fee));
                }
                check_user_asset(rail)
            }
            Self::HouseAdjusted { .. } => self.check_house_adjusted(),
            Self::LimitsChanged {
                limits, operators, ..
            } => {
                check_signers(operators)?;
                limits.check(&[])
            }
            Self::CustodyCursor { .. } | Self::KeyRevoked { .. } => Ok(()),
            Self::KeyCreated {
                ip_ranges,
                permissions,
                ..
            }
            | Self::KeyScopesChanged {
                ip_ranges,
                permissions,
                ..
            } => check_key_scopes(ip_ranges, permissions),
            Self::Reconciliation { .. } => self.check_reconciliation(),
            Self::Pilot(_)
            | Self::WithdrawalCancelled { .. }
            | Self::WithdrawalPrepared { .. }
            | Self::WithdrawalSent { .. }
            | Self::WithdrawalBroadcast { .. }
            | Self::WithdrawalCompleted { .. }
            | Self::WithdrawalReopened { .. }
            | Self::WithdrawalPaidTwice { .. }
            | Self::WithdrawalPaidTwiceReversed { .. }
            | Self::WithdrawalFailed { .. }
            | Self::WithdrawalFailureReversed { .. } => self.check_withdrawal_steps(),
        }
    }

    fn check_withdrawal_steps(&self) -> Result<(), JournalError> {
        match self {
            Self::WithdrawalCancelled { id } => check_from_1("id", *id),
            Self::WithdrawalPrepared {
                id, attempt, tx, ..
            } => {
                check_ids(*id, *attempt)?;
                let chars = tx.len().saturating_mul(2);
                if tx.is_empty() || chars > MAX_TX_HEX {
                    return Err(JournalError::new("a tx of 2 to 2^20 hex characters", chars));
                }
                Ok(())
            }
            Self::WithdrawalSent { id, attempt, .. } => check_ids(*id, *attempt),
            Self::WithdrawalBroadcast {
                id,
                attempt,
                result,
                reason,
            } => {
                check_ids(*id, *attempt)?;
                match (result, reason) {
                    (_, None) => Ok(()),
                    (BroadcastResult::Refused, Some(reason)) => check_text(reason),
                    (_, Some(_)) => Err(JournalError::new(
                        "a broadcast reason other than with refused",
                        result_name(*result),
                    )),
                }
            }
            Self::WithdrawalCompleted {
                id,
                attempt,
                occurrence,
                ..
            }
            | Self::WithdrawalReopened {
                id,
                attempt,
                occurrence,
            }
            | Self::WithdrawalPaidTwice {
                id,
                attempt,
                occurrence,
                ..
            }
            | Self::WithdrawalPaidTwiceReversed {
                id,
                attempt,
                occurrence,
            } => {
                check_ids(*id, *attempt)?;
                check_from_1("occurrence", *occurrence)
            }
            Self::WithdrawalFailed {
                id,
                occurrence,
                proof,
                ..
            } => {
                check_from_1("id", *id)?;
                check_from_1("occurrence", *occurrence)?;
                check_proof(proof)
            }
            Self::WithdrawalFailureReversed { id, occurrence } => {
                check_from_1("id", *id)?;
                check_from_1("occurrence", *occurrence)
            }
            Self::Pilot(_)
            | Self::DepositAddress { .. }
            | Self::HouseAddress { .. }
            | Self::HouseFunded { .. }
            | Self::ForeignReceived { .. }
            | Self::DepositQuarantined { .. }
            | Self::DepositCredited { .. }
            | Self::DepositSuspense { .. }
            | Self::DepositRemoved { .. }
            | Self::SuspenseCredited { .. }
            | Self::WithdrawalRequested { .. }
            | Self::HouseAdjusted { .. }
            | Self::LimitsChanged { .. }
            | Self::CustodyCursor { .. }
            | Self::KeyCreated { .. }
            | Self::KeyScopesChanged { .. }
            | Self::KeyRevoked { .. }
            | Self::Reconciliation { .. } => Ok(()),
        }
    }

    fn check_house_adjusted(&self) -> Result<(), JournalError> {
        let Self::HouseAdjusted {
            amount,
            reason,
            evidence,
            operators,
            ..
        } = self
        else {
            return Ok(());
        };
        check_text(evidence)?;
        check_signed(*amount)?;
        check_signers(operators)?;
        let signed_right = match reason {
            AdjustReason::Loss => *amount < 0,
            AdjustReason::Gain | AdjustReason::Seed => *amount > 0,
        };
        if !signed_right {
            return Err(JournalError::new(
                "a loss is negative, a gain or a seed positive",
                adjust_name(*reason),
            ));
        }
        Ok(())
    }

    fn check_reconciliation(&self) -> Result<(), JournalError> {
        let Self::Reconciliation {
            cut,
            difference,
            owed,
            heights,
            final_unjournaled_in,
            final_unjournaled_out,
            foreign,
            ..
        } = self
        else {
            return Ok(());
        };
        check_from_1("cut.seq", cut.seq())?;
        check_signed(*difference)?;
        check_signed(*owed)?;
        if !rising(heights.iter().map(|h| h.rail.as_str())) {
            return Err(JournalError::new(
                "heights not by rail, once each",
                "heights",
            ));
        }
        for list in [final_unjournaled_in, foreign] {
            for identity in list {
                check_identity_grammar(identity)?;
            }
            let texts = list
                .iter()
                .map(|i| canonical_text(&identity_value(i)))
                .collect::<Result<Vec<_>, _>>()?;
            if !rising(texts.iter()) {
                return Err(JournalError::new(
                    "identities not by canonical JSON, once each",
                    "reconciliation",
                ));
            }
        }
        for out in final_unjournaled_out {
            check_ids(out.id, out.attempt)?;
        }
        if !rising(final_unjournaled_out.iter().map(|o| (o.id, o.attempt))) {
            return Err(JournalError::new(
                "final_unjournaled_out not by id then attempt, once each",
                "reconciliation",
            ));
        }
        Ok(())
    }

    fn check_identity(&self) -> Result<(), JournalError> {
        let (Self::HouseFunded { identity, .. }
        | Self::ForeignReceived { identity, .. }
        | Self::DepositQuarantined { identity, .. }
        | Self::DepositCredited { identity, .. }
        | Self::DepositSuspense { identity, .. }
        | Self::DepositRemoved { identity, .. }
        | Self::SuspenseCredited { identity, .. }) = self
        else {
            return Ok(());
        };
        check_identity_grammar(identity)?;
        match self.rail() {
            Some(rail) if network(rail) != identity.network => Err(JournalError::new(
                "an identity's network is not its rail's",
                &identity.network,
            )),
            _ => Ok(()),
        }
    }
}

/// An account's or a ledger's holding of one asset under record format 2 (section 2): format
/// 1's `balance` with `held` and a signed `available`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CustodyBalance {
    /// Which asset.
    pub asset: Asset,
    /// Free, in the asset's smallest unit; negative is a debt.
    pub available: i128,
    /// Held by withdrawals.
    pub held: u128,
    /// Held by open orders.
    pub reserved: u128,
    /// Whether its cause names the book.
    pub book: bool,
}

impl CustodyBalance {
    pub(crate) fn to_value(self) -> Value {
        json!({
            "asset": asset_id(self.asset),
            "available": signed_text(self.available),
            "book": if self.book { Value::String(crate::kinds::BOOK.to_owned()) } else { Value::Null },
            "held": self.held.to_string(),
            "reserved": self.reserved.to_string(),
        })
    }

    pub(crate) fn from_value(value: &Value) -> Result<Self, JournalError> {
        let f = fields(value, &["asset", "available", "book", "held", "reserved"])?;
        Ok(Self {
            asset: asset_2(text(f, "asset")?)?,
            available: signed(f, "available")?,
            held: amount_126(f, "held")?,
            reserved: amount_126(f, "reserved")?,
            book: match f.get("book") {
                Some(Value::Null) => false,
                Some(Value::String(b)) if b == crate::kinds::BOOK => true,
                other => {
                    return Err(JournalError::new(
                        "a book that is not listed",
                        format!("{other:?}"),
                    ));
                }
            },
        })
    }

    pub(crate) fn check(&self, account: Option<AccountId>) -> Result<(), JournalError> {
        check_signed(self.available)?;
        bounded(self.held)?;
        bounded(self.reserved)?;
        if self.asset == Asset::Btc && !self.reserved.is_multiple_of(u128::from(LOT_SATS)) {
            return Err(JournalError::new(
                "a BTC reserve that is not whole lots",
                self.reserved,
            ));
        }
        let Some(account) = account else {
            return Err(JournalError::new("a balance of no account", "balance"));
        };
        match ledger_of(account) {
            None if matches!(self.asset, Asset::Btc | Asset::Usdt) => return Ok(()),
            None => {
                return Err(JournalError::new(
                    "a user balance of a gas asset",
                    asset_id(self.asset),
                ));
            }
            Some((_, asset)) if asset == self.asset => {}
            Some(_) => {
                return Err(JournalError::new(
                    "a ledger balance of another asset than its id's",
                    format!("{:032x}", account.get()),
                ));
            }
        }
        if self.book || self.held != 0 || self.reserved != 0 {
            return Err(JournalError::new(
                "a ledger balance with a book, a hold or a reserve",
                format!("{:032x}", account.get()),
            ));
        }
        Ok(())
    }
}

/// A `segment_confirmed`'s body (record format 2, section 4).
pub(crate) fn segment_confirmed_value(
    segment: &SegmentKey,
    last: Position,
    clock_error_ns: u64,
) -> Value {
    json!({
        "clock_error_ns": clock_error_ns,
        "last": position_value(last),
        "segment": segment.to_string(),
    })
}

pub(crate) fn segment_confirmed_from_value(value: &Value) -> Result<Body, JournalError> {
    let f = fields(value, &["clock_error_ns", "last", "segment"])?;
    let segment: SegmentKey = text(f, "segment")?.parse()?;
    Ok(Body::SegmentConfirmed {
        segment,
        last: position(field(f, "last")?)?,
        clock_error_ns: number(f, "clock_error_ns")?,
    })
}

fn field<'a>(f: &'a Map<String, Value>, name: &'static str) -> Result<&'a Value, JournalError> {
    f.get(name).ok_or(JournalError::new("missing field", name))
}

fn rising<T: PartialOrd>(items: impl Iterator<Item = T>) -> bool {
    let mut last: Option<T> = None;
    for item in items {
        if last.as_ref().is_some_and(|l| *l >= item) {
            return false;
        }
        last = Some(item);
    }
    true
}

fn check_from_1(name: &'static str, n: u64) -> Result<(), JournalError> {
    if n == 0 {
        return Err(JournalError::new("a count from 1 at 0", name));
    }
    Ok(())
}

fn check_ids(id: u64, attempt: u64) -> Result<(), JournalError> {
    check_from_1("id", id)?;
    check_from_1("attempt", attempt)
}

fn check_rail(rail: &str) -> Result<(), JournalError> {
    if FORMAT_2_RAILS.contains(&rail) && network(rail).len() <= MAX_NETWORK {
        Ok(())
    } else {
        Err(JournalError::new(
            "a rail outside record format 2's list",
            rail,
        ))
    }
}

fn network(rail: &str) -> &str {
    rail.split_once('/').map_or("", |(_, n)| n)
}

fn rail_asset(rail: &str) -> &str {
    rail.split_once('/').map_or("", |(a, _)| a)
}

fn check_rail_asset(rail: &str, asset: Asset) -> Result<(), JournalError> {
    if rail_asset(rail) == asset_id(asset) {
        Ok(())
    } else {
        Err(JournalError::new("an asset that is not its rail's", rail))
    }
}

fn check_user_asset(rail: &str) -> Result<(), JournalError> {
    if matches!(rail_asset(rail), "BTC" | "USDT") {
        Ok(())
    } else {
        Err(JournalError::new("a gas asset's rail", rail))
    }
}

fn check_address(address: &str) -> Result<(), JournalError> {
    if is_address(address) {
        Ok(())
    } else {
        Err(JournalError::new(
            "an address that is not 20 to 128 letters and digits",
            address,
        ))
    }
}

fn check_text(s: &str) -> Result<(), JournalError> {
    let count = s.chars().count();
    if (1..=MAX_TEXT).contains(&count) && !s.chars().any(char::is_control) {
        Ok(())
    } else {
        Err(JournalError::new(
            "text that is not 1 to 1,024 code points without control characters",
            count,
        ))
    }
}

fn check_network(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_NETWORK
        && s.split('-').all(|part| {
            !part.is_empty() && part.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9'))
        })
}

fn check_identity_grammar(identity: &Identity) -> Result<(), JournalError> {
    if identity.amount.bits() > 256 {
        return Err(JournalError::new(
            "an identity amount above 2^256 - 1",
            identity.amount.to_string(),
        ));
    }
    check_address(&identity.to)?;
    if let Some(token) = &identity.token {
        check_address(token)?;
    }
    if !check_network(&identity.network) {
        return Err(JournalError::new("not a network id", &identity.network));
    }
    Ok(())
}

fn check_signed(n: i128) -> Result<(), JournalError> {
    if n.unsigned_abs() <= AMOUNT_BOUND {
        Ok(())
    } else {
        Err(JournalError::new("a signed amount beyond 2^126", n))
    }
}

fn check_proof(proof: &[ProofAttempt]) -> Result<(), JournalError> {
    if proof.is_empty() || !rising(proof.iter().map(|p| p.attempt)) {
        return Err(JournalError::new(
            "a proof that is not by attempt rising, once each, and not empty",
            proof.len(),
        ));
    }
    for p in proof {
        check_from_1("attempt", p.attempt)?;
        if p.spenders.is_empty() || !rising(p.spenders.iter().map(|s| s.txid)) {
            return Err(JournalError::new(
                "spenders that are not by txid rising, once each, and not empty",
                p.attempt,
            ));
        }
    }
    Ok(())
}

fn signed_text(n: i128) -> String {
    if n < 0 {
        format!("-{}", n.unsigned_abs())
    } else {
        n.to_string()
    }
}

fn signed(f: &Map<String, Value>, name: &'static str) -> Result<i128, JournalError> {
    let value = field(f, name)?;
    let s = value
        .as_str()
        .ok_or(JournalError::new("not a signed decimal string", name))?;
    let (negative, digits) = s.strip_prefix('-').map_or((false, s), |d| (true, d));
    let magnitude = bounded(decimal(&Value::String(digits.to_owned()))?)?;
    if negative && magnitude == 0 {
        return Err(JournalError::new("a signed decimal \"-0\"", name));
    }
    let n = i128::try_from(magnitude).map_err(|e| JournalError::new("an amount above 2^126", e))?;
    Ok(if negative { n.saturating_neg() } else { n })
}

/// The most an amount of one of our assets holds under record format 2: 2^126 base units
/// (section 1, Open item 8).
pub const AMOUNT_BOUND: u128 = 1 << 126;

fn bounded(n: u128) -> Result<u128, JournalError> {
    if n <= AMOUNT_BOUND {
        Ok(n)
    } else {
        Err(JournalError::new("an amount above 2^126", n))
    }
}

fn amount_126(f: &Map<String, Value>, name: &'static str) -> Result<u128, JournalError> {
    bounded(decimal(field(f, name)?)?)
}

fn units(f: &Map<String, Value>, name: &'static str) -> Result<BigUint, JournalError> {
    let s = field(f, name)?
        .as_str()
        .ok_or(JournalError::new("not a decimal string", name))?;
    let canonical =
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'));
    if !canonical {
        return Err(JournalError::new("not a canonical decimal string", s));
    }
    let n: BigUint = s
        .parse()
        .map_err(|e| JournalError::new("not a decimal string", e))?;
    if n.bits() > 256 {
        return Err(JournalError::new("an identity amount above 2^256 - 1", s));
    }
    Ok(n)
}

fn from_1(f: &Map<String, Value>, name: &'static str) -> Result<u64, JournalError> {
    let n = number(f, name)?;
    check_from_1(name, n)?;
    Ok(n)
}

fn asset_2(s: &str) -> Result<Asset, JournalError> {
    ASSETS_2
        .into_iter()
        .find(|a| asset_id(*a) == s)
        .ok_or(JournalError::new("an asset outside record format 2's", s))
}

fn rail_id(f: &Map<String, Value>) -> Result<String, JournalError> {
    let rail = text(f, "rail")?;
    check_rail(rail)?;
    Ok(rail.to_owned())
}

fn address(f: &Map<String, Value>, name: &'static str) -> Result<String, JournalError> {
    let a = text(f, name)?;
    check_address(a)?;
    Ok(a.to_owned())
}

fn hex_bytes<const N: usize>(s: &str) -> Result<[u8; N], JournalError> {
    let v = hex_vec(s)?;
    <[u8; N]>::try_from(v.as_slice()).map_err(|e| JournalError::new("hex of the wrong length", e))
}

fn hex_vec(s: &str) -> Result<Vec<u8>, JournalError> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(JournalError::new("not lowercase hex of even length", s));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            s.get(i..i.saturating_add(2))
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or(JournalError::new("not hex", s))
        })
        .collect()
}

fn hash_64(f: &Map<String, Value>, name: &'static str) -> Result<[u8; 32], JournalError> {
    parse_hex32(text(f, name)?)
}

fn block(value: &Value) -> Result<Block, JournalError> {
    let f = fields(value, &["hash", "height"])?;
    Ok(Block {
        hash: hash_64(f, "hash")?,
        height: number(f, "height")?,
    })
}

fn block_value(b: &Block) -> Value {
    json!({"hash": hex(&b.hash), "height": b.height})
}

fn position(value: &Value) -> Result<Position, JournalError> {
    let f = fields(value, &["gen", "seq"])?;
    Ok(Position::new(
        Generation::new(parse_hex128(text(f, "gen")?)?),
        from_1(f, "seq")?,
    ))
}

fn position_value(p: Position) -> Value {
    json!({"gen": format!("{:032x}", p.generation().get()), "seq": p.seq()})
}

fn identity(value: &Value) -> Result<Identity, JournalError> {
    let f = fields(value, &["amount", "k", "network", "to", "token", "txid"])?;
    let identity = Identity {
        amount: units(f, "amount")?,
        k: number(f, "k")?,
        network: text(f, "network")?.to_owned(),
        to: text(f, "to")?.to_owned(),
        token: match field(f, "token")? {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            other @ (Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_)) => {
                return Err(JournalError::new(
                    "a token that is not an address or null",
                    other,
                ));
            }
        },
        txid: hash_64(f, "txid")?,
    };
    check_identity_grammar(&identity)?;
    Ok(identity)
}

pub(crate) fn identity_value(i: &Identity) -> Value {
    json!({
        "amount": i.amount.to_string(),
        "k": i.k,
        "network": i.network,
        "to": i.to,
        "token": i.token,
        "txid": hex(&i.txid),
    })
}

fn proof_value(p: &ProofAttempt) -> Value {
    json!({
        "attempt": p.attempt,
        "spenders": p
            .spenders
            .iter()
            .map(|s| json!({"block": block_value(&s.block), "txid": hex(&s.txid)}))
            .collect::<Vec<_>>(),
    })
}

fn list<'a>(f: &'a Map<String, Value>, name: &'static str) -> Result<&'a Vec<Value>, JournalError> {
    f.get(name)
        .and_then(Value::as_array)
        .ok_or(JournalError::new("not a list", name))
}

fn held_value(
    rail: &str,
    asset: Asset,
    block: &Block,
    identity: &Identity,
    occurrence: u64,
    reason: &str,
) -> Value {
    json!({
        "asset": asset_id(asset),
        "block": block_value(block),
        "identity": identity_value(identity),
        "occurrence": occurrence,
        "rail": rail,
        "reason": reason,
    })
}

const fn quarantine_name(r: QuarantineReason) -> &'static str {
    match r {
        QuarantineReason::OverCeiling => "over_ceiling",
        QuarantineReason::OverFlow => "over_flow",
    }
}

const fn suspense_name(r: SuspenseReason) -> &'static str {
    match r {
        SuspenseReason::BelowMinimum => "below_minimum",
        SuspenseReason::UnassignedAddress => "unassigned_address",
        SuspenseReason::WrongAsset => "wrong_asset",
        SuspenseReason::OverLimit => "over_limit",
        SuspenseReason::UnknownOrigin => "unknown_origin",
        SuspenseReason::RailStopped => "rail_stopped",
    }
}

const fn attempt_kind_name(k: AttemptKind) -> &'static str {
    match k {
        AttemptKind::Send => "send",
        AttemptKind::Bump => "bump",
        AttemptKind::Cancel => "cancel",
    }
}

const fn result_name(r: BroadcastResult) -> &'static str {
    match r {
        BroadcastResult::Broadcast => "broadcast",
        BroadcastResult::Refused => "refused",
        BroadcastResult::Unknown => "unknown",
    }
}

const fn adjust_name(r: AdjustReason) -> &'static str {
    match r {
        AdjustReason::Loss => "loss",
        AdjustReason::Gain => "gain",
        AdjustReason::Seed => "seed",
    }
}

fn named<T: Copy>(
    s: &str,
    all: &[T],
    name: fn(T) -> &'static str,
    what: &'static str,
) -> Result<T, JournalError> {
    all.iter()
        .copied()
        .find(|t| name(*t) == s)
        .ok_or(JournalError::new(what, s))
}

fn withdrawal_value(event: &CustodyEvent) -> Result<Value, JournalError> {
    Ok(match event {
        CustodyEvent::WithdrawalCancelled { id } => json!({"id": id}),
        CustodyEvent::WithdrawalPrepared { .. } => prepared_value(event)?,
        CustodyEvent::WithdrawalSent { id, attempt, txid } => {
            json!({"attempt": attempt, "id": id, "txid": hex(txid)})
        }
        CustodyEvent::WithdrawalBroadcast {
            id,
            attempt,
            result,
            reason,
        } => json!({
            "attempt": attempt,
            "id": id,
            "reason": reason,
            "result": result_name(*result),
        }),
        CustodyEvent::WithdrawalCompleted {
            id,
            attempt,
            occurrence,
            block,
            network_fee,
            txid,
        } => json!({
            "attempt": attempt,
            "block": block_value(block),
            "id": id,
            "network_fee": network_fee.to_string(),
            "occurrence": occurrence,
            "txid": hex(txid),
        }),
        CustodyEvent::WithdrawalReopened {
            id,
            attempt,
            occurrence,
        }
        | CustodyEvent::WithdrawalPaidTwiceReversed {
            id,
            attempt,
            occurrence,
        } => json!({"attempt": attempt, "id": id, "occurrence": occurrence}),
        CustodyEvent::WithdrawalPaidTwice {
            id,
            attempt,
            occurrence,
            amount,
            block,
            network_fee,
            txid,
        } => json!({
            "amount": amount.to_string(),
            "attempt": attempt,
            "block": block_value(block),
            "id": id,
            "network_fee": network_fee.to_string(),
            "occurrence": occurrence,
            "txid": hex(txid),
        }),
        CustodyEvent::WithdrawalFailed {
            id,
            occurrence,
            network_fee,
            proof,
        } => json!({
            "id": id,
            "network_fee": network_fee.to_string(),
            "occurrence": occurrence,
            "proof": proof.iter().map(proof_value).collect::<Vec<_>>(),
        }),
        CustodyEvent::WithdrawalFailureReversed { id, occurrence } => {
            json!({"id": id, "occurrence": occurrence})
        }
        CustodyEvent::Pilot(_)
        | CustodyEvent::DepositAddress { .. }
        | CustodyEvent::HouseAddress { .. }
        | CustodyEvent::HouseFunded { .. }
        | CustodyEvent::ForeignReceived { .. }
        | CustodyEvent::DepositQuarantined { .. }
        | CustodyEvent::DepositCredited { .. }
        | CustodyEvent::DepositSuspense { .. }
        | CustodyEvent::DepositRemoved { .. }
        | CustodyEvent::SuspenseCredited { .. }
        | CustodyEvent::WithdrawalRequested { .. }
        | CustodyEvent::HouseAdjusted { .. }
        | CustodyEvent::LimitsChanged { .. }
        | CustodyEvent::CustodyCursor { .. }
        | CustodyEvent::KeyCreated { .. }
        | CustodyEvent::KeyScopesChanged { .. }
        | CustodyEvent::KeyRevoked { .. }
        | CustodyEvent::Reconciliation { .. } => {
            return Err(JournalError::new("not a withdrawal record", event.kind()));
        }
    })
}

fn prepared_value(event: &CustodyEvent) -> Result<Value, JournalError> {
    let CustodyEvent::WithdrawalPrepared {
        id,
        attempt,
        kind,
        change,
        expiry,
        network_fee,
        tx,
        txid,
    } = event
    else {
        return Err(JournalError::new("not a withdrawal_prepared", event.kind()));
    };
    Ok(json!({
        "attempt": attempt,
        "change": change,
        "expiry": expiry.map(format_time).transpose()?,
        "id": id,
        "kind": attempt_kind_name(*kind),
        "network_fee": network_fee.to_string(),
        "tx": hex(tx),
        "txid": hex(txid),
    }))
}

fn reconciliation_value(event: &CustodyEvent) -> Result<Value, JournalError> {
    let CustodyEvent::Reconciliation {
        asset,
        cut,
        difference,
        holdings,
        owed,
        heights,
        final_unjournaled_in,
        final_unjournaled_out,
        foreign,
    } = event
    else {
        return Err(JournalError::new("not a reconciliation", event.kind()));
    };
    Ok(json!({
        "asset": asset_id(*asset),
        "cut": position_value(*cut),
        "difference": signed_text(*difference),
        "final_unjournaled_in": final_unjournaled_in.iter().map(identity_value).collect::<Vec<_>>(),
        "final_unjournaled_out": final_unjournaled_out
            .iter()
            .map(|o| json!({"amount": o.amount.to_string(), "attempt": o.attempt, "id": o.id}))
            .collect::<Vec<_>>(),
        "foreign": foreign.iter().map(identity_value).collect::<Vec<_>>(),
        "heights": heights
            .iter()
            .map(|h| json!({"block": block_value(&h.block), "rail": h.rail}))
            .collect::<Vec<_>>(),
        "holdings": holdings.to_string(),
        "owed": signed_text(*owed),
    }))
}

fn addressed(kind: &str, value: &Value) -> Result<CustodyEvent, JournalError> {
    Ok(match kind {
        "deposit_address" => {
            let f = fields(value, &["address", "rail"])?;
            CustodyEvent::DepositAddress {
                rail: rail_id(f)?,
                address: address(f, "address")?,
            }
        }
        "house_address" => {
            let f = fields(value, &["address", "asset", "rail"])?;
            CustodyEvent::HouseAddress {
                rail: rail_id(f)?,
                address: address(f, "address")?,
                asset: asset_2(text(f, "asset")?)?,
            }
        }
        _ => {
            let f = fields(value, &["amount", "client_id", "fee", "rail", "to"])?;
            CustodyEvent::WithdrawalRequested {
                rail: rail_id(f)?,
                to: address(f, "to")?,
                amount: amount_126(f, "amount")?,
                fee: amount_126(f, "fee")?,
                client_id: number(f, "client_id")?,
            }
        }
    })
}

fn disposition(kind: &str, value: &Value) -> Result<CustodyEvent, JournalError> {
    let names: &[&str] = match kind {
        "house_funded" => &["asset", "block", "identity", "occurrence", "rail"],
        "deposit_suspense" | "deposit_quarantined" => {
            &["asset", "block", "identity", "occurrence", "rail", "reason"]
        }
        _ => &["block", "identity", "occurrence", "rail"],
    };
    let f = fields(value, names)?;
    let rail = rail_id(f)?;
    let block = block(field(f, "block")?)?;
    let identity = identity(field(f, "identity")?)?;
    let occurrence = from_1(f, "occurrence")?;
    Ok(match kind {
        "house_funded" => CustodyEvent::HouseFunded {
            rail,
            asset: asset_2(text(f, "asset")?)?,
            block,
            identity,
            occurrence,
        },
        "deposit_suspense" => CustodyEvent::DepositSuspense {
            rail,
            asset: asset_2(text(f, "asset")?)?,
            block,
            identity,
            occurrence,
            reason: named(
                text(f, "reason")?,
                &[
                    SuspenseReason::BelowMinimum,
                    SuspenseReason::UnassignedAddress,
                    SuspenseReason::WrongAsset,
                    SuspenseReason::OverLimit,
                    SuspenseReason::UnknownOrigin,
                    SuspenseReason::RailStopped,
                ],
                suspense_name,
                "unknown suspense reason",
            )?,
        },
        "deposit_quarantined" => CustodyEvent::DepositQuarantined {
            rail,
            asset: asset_2(text(f, "asset")?)?,
            block,
            identity,
            occurrence,
            reason: named(
                text(f, "reason")?,
                &[QuarantineReason::OverCeiling, QuarantineReason::OverFlow],
                quarantine_name,
                "unknown quarantine reason",
            )?,
        },
        "foreign_received" => CustodyEvent::ForeignReceived {
            rail,
            block,
            identity,
            occurrence,
        },
        _ => CustodyEvent::DepositCredited {
            rail,
            block,
            identity,
            occurrence,
        },
    })
}

fn after_disposition(kind: &str, value: &Value) -> Result<CustodyEvent, JournalError> {
    if kind == "deposit_removed" {
        let f = fields(value, &["identity", "occurrence"])?;
        return Ok(CustodyEvent::DepositRemoved {
            identity: identity(field(f, "identity")?)?,
            occurrence: from_1(f, "occurrence")?,
        });
    }
    let f = fields(value, &["evidence", "identity", "occurrence", "operator"])?;
    Ok(CustodyEvent::SuspenseCredited {
        identity: identity(field(f, "identity")?)?,
        occurrence: from_1(f, "occurrence")?,
        operator: text(f, "operator")?.parse()?,
        evidence: text(f, "evidence")?.to_owned(),
    })
}

fn attempt_step(kind: &str, value: &Value) -> Result<CustodyEvent, JournalError> {
    Ok(match kind {
        "withdrawal_cancelled" => {
            let f = fields(value, &["id"])?;
            CustodyEvent::WithdrawalCancelled {
                id: from_1(f, "id")?,
            }
        }
        "withdrawal_sent" => {
            let f = fields(value, &["attempt", "id", "txid"])?;
            CustodyEvent::WithdrawalSent {
                id: from_1(f, "id")?,
                attempt: from_1(f, "attempt")?,
                txid: hash_64(f, "txid")?,
            }
        }
        "withdrawal_broadcast" => {
            let f = fields(value, &["attempt", "id", "reason", "result"])?;
            CustodyEvent::WithdrawalBroadcast {
                id: from_1(f, "id")?,
                attempt: from_1(f, "attempt")?,
                result: named(
                    text(f, "result")?,
                    &[
                        BroadcastResult::Broadcast,
                        BroadcastResult::Refused,
                        BroadcastResult::Unknown,
                    ],
                    result_name,
                    "unknown broadcast result",
                )?,
                reason: match field(f, "reason")? {
                    Value::Null => None,
                    Value::String(s) => Some(s.clone()),
                    other @ (Value::Bool(_)
                    | Value::Number(_)
                    | Value::Array(_)
                    | Value::Object(_)) => {
                        return Err(JournalError::new(
                            "a reason that is not text or null",
                            other,
                        ));
                    }
                },
            }
        }
        "withdrawal_failure_reversed" => {
            let f = fields(value, &["id", "occurrence"])?;
            CustodyEvent::WithdrawalFailureReversed {
                id: from_1(f, "id")?,
                occurrence: from_1(f, "occurrence")?,
            }
        }
        _ => {
            let f = fields(value, &["attempt", "id", "occurrence"])?;
            let (id, attempt, occurrence) = (
                from_1(f, "id")?,
                from_1(f, "attempt")?,
                from_1(f, "occurrence")?,
            );
            if kind == "withdrawal_reopened" {
                CustodyEvent::WithdrawalReopened {
                    id,
                    attempt,
                    occurrence,
                }
            } else {
                CustodyEvent::WithdrawalPaidTwiceReversed {
                    id,
                    attempt,
                    occurrence,
                }
            }
        }
    })
}

fn attempt_money(kind: &str, value: &Value) -> Result<CustodyEvent, JournalError> {
    Ok(match kind {
        "withdrawal_prepared" => {
            let f = fields(
                value,
                &[
                    "attempt",
                    "change",
                    "expiry",
                    "id",
                    "kind",
                    "network_fee",
                    "tx",
                    "txid",
                ],
            )?;
            CustodyEvent::WithdrawalPrepared {
                id: from_1(f, "id")?,
                attempt: from_1(f, "attempt")?,
                kind: named(
                    text(f, "kind")?,
                    &[AttemptKind::Send, AttemptKind::Bump, AttemptKind::Cancel],
                    attempt_kind_name,
                    "unknown attempt kind",
                )?,
                change: match field(f, "change")? {
                    Value::Null => None,
                    Value::Bool(_)
                    | Value::Number(_)
                    | Value::String(_)
                    | Value::Array(_)
                    | Value::Object(_) => Some(number(f, "change")?),
                },
                expiry: match field(f, "expiry")? {
                    Value::Null => None,
                    Value::Bool(_)
                    | Value::Number(_)
                    | Value::String(_)
                    | Value::Array(_)
                    | Value::Object(_) => Some(parse_time(text(f, "expiry")?)?),
                },
                network_fee: amount_126(f, "network_fee")?,
                tx: hex_vec(text(f, "tx")?)?,
                txid: hash_64(f, "txid")?,
            }
        }
        "withdrawal_completed" => {
            let f = fields(
                value,
                &[
                    "attempt",
                    "block",
                    "id",
                    "network_fee",
                    "occurrence",
                    "txid",
                ],
            )?;
            CustodyEvent::WithdrawalCompleted {
                id: from_1(f, "id")?,
                attempt: from_1(f, "attempt")?,
                occurrence: from_1(f, "occurrence")?,
                block: block(field(f, "block")?)?,
                network_fee: amount_126(f, "network_fee")?,
                txid: hash_64(f, "txid")?,
            }
        }
        "withdrawal_paid_twice" => {
            let f = fields(
                value,
                &[
                    "amount",
                    "attempt",
                    "block",
                    "id",
                    "network_fee",
                    "occurrence",
                    "txid",
                ],
            )?;
            CustodyEvent::WithdrawalPaidTwice {
                id: from_1(f, "id")?,
                attempt: from_1(f, "attempt")?,
                occurrence: from_1(f, "occurrence")?,
                amount: amount_126(f, "amount")?,
                block: block(field(f, "block")?)?,
                network_fee: amount_126(f, "network_fee")?,
                txid: hash_64(f, "txid")?,
            }
        }
        _ => failed(value)?,
    })
}

fn check_signers(operators: &[OperatorSignature; 2]) -> Result<(), JournalError> {
    if operators[0].operator >= operators[1].operator {
        return Err(JournalError::new(
            "operator signatures are not two, by operator rising and differing",
            operators[1].operator,
        ));
    }
    Ok(())
}

fn signers(f: &Map<String, Value>) -> Result<[OperatorSignature; 2], JournalError> {
    let signatures = list(f, "operators")?
        .iter()
        .map(|s| {
            let s = fields(s, &["operator", "signature"])?;
            Ok(OperatorSignature {
                operator: text(s, "operator")?.parse()?,
                signature: hex_bytes::<64>(text(s, "signature")?)?,
            })
        })
        .collect::<Result<Vec<_>, JournalError>>()?;
    let [a, b] = signatures.as_slice() else {
        return Err(JournalError::new(
            "operator signatures are not two",
            signatures.len(),
        ));
    };
    Ok([*a, *b])
}

fn house_and_feeds(kind: &str, value: &Value) -> Result<CustodyEvent, JournalError> {
    Ok(match kind {
        "house_adjusted" => {
            let f = fields(
                value,
                &[
                    "amount",
                    "asset",
                    "evidence",
                    "nonce",
                    "operators",
                    "reason",
                ],
            )?;
            CustodyEvent::HouseAdjusted {
                asset: asset_2(text(f, "asset")?)?,
                amount: signed(f, "amount")?,
                reason: named(
                    text(f, "reason")?,
                    &[AdjustReason::Loss, AdjustReason::Gain, AdjustReason::Seed],
                    adjust_name,
                    "unknown adjustment reason",
                )?,
                nonce: parse_hex128(text(f, "nonce")?)?,
                evidence: text(f, "evidence")?.to_owned(),
                operators: signers(f)?,
            }
        }
        "limits_changed" => {
            let f = fields(value, &["limits", "markets", "nonce", "operators"])?;
            let wire = serde_json::from_value(field(f, "limits")?.clone())
                .map_err(|e| JournalError::new("a limits map of other fields", e))?;
            let markets = serde_json::from_value(field(f, "markets")?.clone())
                .map_err(|e| JournalError::new("a markets map of other fields", e))?;
            CustodyEvent::LimitsChanged {
                limits: Box::new(
                    Limits::from_wire(&wire)?.with_markets(MarketLimits::from_wire(&markets)?),
                ),
                nonce: parse_hex128(text(f, "nonce")?)?,
                operators: signers(f)?,
            }
        }
        "custody_cursor" => {
            let f = fields(value, &["feed", "position", "rail"])?;
            if text(f, "feed")? != "deposits" {
                return Err(JournalError::new("unknown feed", text(f, "feed")?));
            }
            CustodyEvent::CustodyCursor {
                rail: rail_id(f)?,
                feed: Feed::Deposits,
                position: block(field(f, "position")?)?,
            }
        }
        _ => reconciliation(value)?,
    })
}

fn failed(value: &Value) -> Result<CustodyEvent, JournalError> {
    let f = fields(value, &["id", "network_fee", "occurrence", "proof"])?;
    Ok(CustodyEvent::WithdrawalFailed {
        id: from_1(f, "id")?,
        occurrence: from_1(f, "occurrence")?,
        network_fee: amount_126(f, "network_fee")?,
        proof: list(f, "proof")?
            .iter()
            .map(|p| {
                let p = fields(p, &["attempt", "spenders"])?;
                Ok(ProofAttempt {
                    attempt: from_1(p, "attempt")?,
                    spenders: list(p, "spenders")?
                        .iter()
                        .map(|s| {
                            let s = fields(s, &["block", "txid"])?;
                            Ok(Spender {
                                block: block(field(s, "block")?)?,
                                txid: hash_64(s, "txid")?,
                            })
                        })
                        .collect::<Result<_, JournalError>>()?,
                })
            })
            .collect::<Result<_, JournalError>>()?,
    })
}

fn reconciliation(value: &Value) -> Result<CustodyEvent, JournalError> {
    let f = fields(
        value,
        &[
            "asset",
            "cut",
            "difference",
            "final_unjournaled_in",
            "final_unjournaled_out",
            "foreign",
            "heights",
            "holdings",
            "owed",
        ],
    )?;
    Ok(CustodyEvent::Reconciliation {
        asset: asset_2(text(f, "asset")?)?,
        cut: position(field(f, "cut")?)?,
        difference: signed(f, "difference")?,
        holdings: amount_126(f, "holdings")?,
        owed: signed(f, "owed")?,
        heights: list(f, "heights")?
            .iter()
            .map(|h| {
                let h = fields(h, &["block", "rail"])?;
                Ok(RailHeight {
                    block: block(field(h, "block")?)?,
                    rail: rail_id(h)?,
                })
            })
            .collect::<Result<_, JournalError>>()?,
        final_unjournaled_in: list(f, "final_unjournaled_in")?
            .iter()
            .map(identity)
            .collect::<Result<_, _>>()?,
        final_unjournaled_out: list(f, "final_unjournaled_out")?
            .iter()
            .map(|o| {
                let o = fields(o, &["amount", "attempt", "id"])?;
                Ok(FinalOut {
                    amount: amount_126(o, "amount")?,
                    attempt: from_1(o, "attempt")?,
                    id: from_1(o, "id")?,
                })
            })
            .collect::<Result<_, JournalError>>()?,
        foreign: list(f, "foreign")?
            .iter()
            .map(identity)
            .collect::<Result<_, _>>()?,
    })
}

fn key_event(kind: &str, value: &Value) -> Result<CustodyEvent, JournalError> {
    let names: &[&str] = match kind {
        "key_created" => &["ip_ranges", "key_id", "operation_id", "permissions"],
        "key_scopes_changed" => &["ip_ranges", "key_id", "permissions"],
        _ => &["key_id"],
    };
    let f = fields(value, names)?;
    let key_id = hex_bytes::<16>(text(f, "key_id")?)?;
    if kind == "key_revoked" {
        return Ok(CustodyEvent::KeyRevoked { key_id });
    }
    let strings = |name| -> Result<Vec<String>, JournalError> {
        list(f, name)?
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| JournalError::new("a key scope is not text", name))
            })
            .collect()
    };
    let ip_ranges = strings("ip_ranges")?;
    let permissions = strings("permissions")?;
    if kind == "key_created" {
        Ok(CustodyEvent::KeyCreated {
            ip_ranges,
            key_id,
            operation_id: hex_bytes::<16>(text(f, "operation_id")?)?,
            permissions,
        })
    } else {
        Ok(CustodyEvent::KeyScopesChanged {
            ip_ranges,
            key_id,
            permissions,
        })
    }
}

fn check_key_scopes(ranges: &[String], permissions: &[String]) -> Result<(), JournalError> {
    let valid_permissions = permissions.first().is_some_and(|p| p == "read")
        && permissions.windows(2).all(|w| w[0] < w[1])
        && permissions
            .iter()
            .all(|p| matches!(p.as_str(), "read" | "trade" | "withdraw"));
    let valid_ranges =
        ranges.windows(2).all(|w| w[0] < w[1]) && ranges.iter().all(|s| canonical_ip_range(s));
    if valid_permissions
        && valid_ranges
        && (!permissions.iter().any(|p| p == "withdraw") || !ranges.is_empty())
    {
        Ok(())
    } else {
        Err(JournalError::new("invalid key scopes or networks", "key"))
    }
}

/// Whether `s` is a key's IP range in canonical form (spec 1k section 1).
///
/// An IPv4 or IPv6 network in CIDR notation with host bits zero, written exactly as the
/// address and prefix format: an IPv4-mapped IPv6 address in dotted form, as the line oracle's
/// `ipaddress` writes it.
#[must_use]
pub fn canonical_ip_range(s: &str) -> bool {
    let Some((address, prefix)) = s.split_once('/') else {
        return false;
    };
    let Ok(ip) = address.parse::<IpAddr>() else {
        return false;
    };
    let Ok(bits) = prefix.parse::<u32>() else {
        return false;
    };
    let host_zero = match ip {
        IpAddr::V4(ip) if bits <= 32 => u32::from(ip).checked_shl(bits).unwrap_or(0) == 0,
        IpAddr::V6(ip) if bits <= 128 => u128::from(ip).checked_shl(bits).unwrap_or(0) == 0,
        IpAddr::V4(_) | IpAddr::V6(_) => false,
    };
    host_zero && s == format!("{ip}/{bits}")
}
