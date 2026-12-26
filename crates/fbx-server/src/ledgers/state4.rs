//! Record format 2's custody state in snapshot encoding 4's JSON form (record format 2, section 6;
//! `check/snapshot_encoding_4.md`).

use std::collections::{BTreeMap, BTreeSet};

use fbx_core::AccountId;
use fbx_core::engine::Engine;
use fbx_journal::{
    Asset, AssetLimits, AttemptKind, Block, BroadcastResult, Custody, Feed, Generation, Identity,
    InputsOrNonce, KillSwitch, Ledger, Limits, MarketLimits, OperatorKey, Outpoint, Position,
    ProofAttempt, QuarantineReason, Rail, RecordHash, Spender, SuspenseReason, UtcMicros,
    ledger_id,
};

use super::{
    Attempt, Authorization, Carried, Disposition, Execution, Failure, Gas, InventoryWallet, Kind,
    Ledgers, Operation, Outcome, RailFlag, Reconciled, Resolution, State, WalletEvent,
    WalletEventKind, WalletStatus, Withdrawal, units,
};
use crate::encoding4::build::{amount, asset, block, hex, int, map, pairs, position, signed, text};
use crate::encoding4::{self, Value, get, list, number, order, pair, signed_value, text_str};

const ASSETS: [Asset; 4] = [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt];

const fn suspense_text(r: SuspenseReason) -> &'static str {
    match r {
        SuspenseReason::BelowMinimum => "below_minimum",
        SuspenseReason::UnassignedAddress => "unassigned_address",
        SuspenseReason::WrongAsset => "wrong_asset",
        SuspenseReason::OverLimit => "over_limit",
        SuspenseReason::UnknownOrigin => "unknown_origin",
        SuspenseReason::RailStopped => "rail_stopped",
    }
}

const fn quarantine_text(r: QuarantineReason) -> &'static str {
    match r {
        QuarantineReason::OverCeiling => "over_ceiling",
        QuarantineReason::OverFlow => "over_flow",
    }
}

pub(super) const fn wallet_text(s: WalletStatus) -> &'static str {
    match s {
        WalletStatus::Pending => "pending",
        WalletStatus::Active => "active",
        WalletStatus::Suspended => "suspended",
        WalletStatus::Removed => "removed",
    }
}

const fn wallet_event_text(k: WalletEventKind) -> &'static str {
    match k {
        WalletEventKind::Added => "added",
        WalletEventKind::Removed => "removed",
        WalletEventKind::Confirmed => "confirmed",
    }
}

fn account(a: AccountId) -> Value {
    hex(&a.get().to_be_bytes())
}

fn ledger(l: Ledger, a: Asset) -> Value {
    account(ledger_id(l, a))
}

fn null_or<T>(v: Option<T>, f: impl FnOnce(T) -> Result<Value, String>) -> Result<Value, String> {
    v.map_or(Ok(Value::Null), f)
}

/// The identity's canonical JSON, as a record writes it (section 4, "Identity").
fn identity(i: &Identity) -> Result<Value, String> {
    identity_json(i).map(Value::Text)
}

/// The text of the identity's canonical JSON, as a record writes it (section 4, "Identity").
///
/// # Errors
/// Returns the serializer's message if the canonical JSON cannot be rendered.
pub fn identity_json(i: &Identity) -> Result<String, String> {
    let mut m = serde_json::Map::new();
    m.insert("amount".to_owned(), i.amount.to_string().into());
    m.insert("k".to_owned(), i.k.into());
    m.insert("network".to_owned(), i.network.clone().into());
    m.insert("to".to_owned(), i.to.clone().into());
    m.insert(
        "token".to_owned(),
        i.token
            .clone()
            .map_or(serde_json::Value::Null, serde_json::Value::String),
    );
    let hex_txid = match hex(&i.txid) {
        Value::Text(s) => s,
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Array(_)
        | Value::Map(_)
        | Value::Other(_) => String::new(),
    };
    m.insert("txid".to_owned(), hex_txid.into());
    serde_json::to_string(&m).map_err(|e| e.to_string())
}

/// A market's limits as `[book, max_lots, max_open, max_price, max_value, min_price]`.
fn market(m: MarketLimits) -> Result<Value, String> {
    Ok(Value::Array(vec![Value::Array(vec![
        text("BTC-USDT"),
        int(m.max_lots),
        int(m.max_open),
        int(m.max_price),
        amount(m.max_value)?,
        int(m.min_price),
    ])]))
}

const fn state_text(s: State) -> &'static str {
    match s {
        State::Requested => "requested",
        State::Cancelled(_) => "cancelled",
        State::Sending => "sending",
        State::InFlight => "in_flight",
        State::Completed => "completed",
        State::Failed => "failed",
        State::Ambiguous => "ambiguous",
    }
}

const fn kind_text(k: AttemptKind) -> &'static str {
    match k {
        AttemptKind::Send => "send",
        AttemptKind::Bump => "bump",
        AttemptKind::Cancel => "cancel",
    }
}

const fn result_text(r: BroadcastResult) -> &'static str {
    match r {
        BroadcastResult::Broadcast => "broadcast",
        BroadcastResult::Refused => "refused",
        BroadcastResult::Unknown => "unknown",
    }
}

/// The `gas` of an operation's outcome under plan 1zr's form, by its attempt and occurrence.
type GasOf<'a> = &'a dyn Fn(u64, u64) -> Built;

fn settled(list: &[Outcome], gas: Option<GasOf<'_>>) -> Result<Value, String> {
    let mut sorted: Vec<&Outcome> = list.iter().collect();
    sorted.sort_by_key(|o| (o.attempt, o.occurrence));
    sorted
        .into_iter()
        .map(|o| {
            let mut fields = vec![
                ("attempt", int(o.attempt)),
                ("occurrence", int(o.occurrence)),
                ("txid", hex(&o.txid)),
                ("block", block(o.block)),
                ("network_fee", amount(o.network_fee)?),
                ("live", Value::Bool(o.ended.is_none())),
            ];
            if let Some(gas) = gas {
                fields.push(("gas", gas(o.attempt, o.occurrence)?));
            }
            Ok(map(fields))
        })
        .collect::<Result<_, String>>()
        .map(Value::Array)
}

fn attempt_value(a: &Attempt) -> Result<Value, String> {
    Ok(map([
        ("kind", text(kind_text(a.kind))),
        ("tx", hex(&a.tx)),
        ("txid", hex(&a.txid)),
        ("network_fee", amount(a.network_fee)?),
        ("change", a.change.map_or(Value::Null, int)),
        ("expiry", a.expiry.map_or(Value::Null, |t| int(t.get()))),
        ("sent", Value::Bool(a.sent.is_some())),
    ]))
}

fn inputs_value(input: &InputsOrNonce) -> Value {
    match input {
        InputsOrNonce::Outpoints(points) => Value::Array(
            points
                .iter()
                .map(|p| map([("txid", text(&p.txid)), ("vout", int(p.vout))]))
                .collect(),
        ),
        InputsOrNonce::Nonce(n) => int(*n),
    }
}

/// A receipt's gas map (plan 1zr): its `effective_price` and `used`.
fn gas_value(g: Gas) -> Result<Value, String> {
    Ok(map([
        ("effective_price", amount(g.price)?),
        ("used", amount(g.used)?),
    ]))
}

/// An operation's fields; under plan 1zr's form (`zr`, the ledgers and the operation's id) each
/// outcome carries its gas and, on an Ethereum rail, each failure spender its own.
fn withdrawal(
    w: &Withdrawal,
    client_id: u64,
    mainnet: bool,
    zr: Option<(&Ledgers, u64)>,
) -> Result<Value, String> {
    let ethereum = super::ethereum_network(super::network(&w.rail));
    let receipt = |attempt: u64, occurrence: u64| -> Built {
        let Some((l, id)) = zr.filter(|_| ethereum) else {
            return Ok(Value::Null);
        };
        l.receipt_gas_of(id, attempt, occurrence)
            .ok_or_else(|| {
                format!("operation {id}'s outcome {attempt}/{occurrence} has no receipt gas")
            })
            .and_then(gas_value)
    };
    let spender = |occurrence: u64, txid: &[u8; 32]| -> Built {
        let Some((l, id)) = zr else {
            return Ok(Value::Null);
        };
        let gas = l
            .spender_gas_of(id, occurrence)
            .and_then(|m| m.get(txid))
            .ok_or_else(|| format!("operation {id}'s failure {occurrence} has no spender gas"))?;
        null_or(*gas, gas_value)
    };
    let receipt: GasOf<'_> = &receipt;
    let gas = zr.is_some().then_some(receipt);
    let spender: SpenderGasOf<'_> = &spender;
    let spenders = zr.filter(|_| ethereum).map(|_| spender);
    let resolutions = resolutions_value(w, gas)?;
    let (attempts, newest_broadcast) = if mainnet {
        let attempts = pairs(
            w.attempts
                .iter()
                .map(|(n, a)| Ok((vec![int(*n)], attempt_value(a)?)))
                .collect::<Result<Vec<_>, String>>()?,
        );
        let mut newest: BTreeMap<u64, BroadcastResult> = BTreeMap::new();
        for (attempt, result, _) in &w.broadcasts {
            newest.insert(*attempt, *result);
        }
        let newest = pairs(
            newest
                .into_iter()
                .map(|(attempt, result)| (vec![int(attempt)], text(result_text(result))))
                .collect(),
        );
        (attempts, newest)
    } else {
        (
            Value::Array(
                w.attempts
                    .values()
                    .map(attempt_value)
                    .collect::<Result<Vec<_>, String>>()?,
            ),
            Value::Null,
        )
    };
    let broadcasts = w
        .broadcasts
        .iter()
        .map(|(attempt, result, reason)| {
            map([
                ("attempt", int(*attempt)),
                ("result", text(result_text(*result))),
                ("reason", reason.as_deref().map_or(Value::Null, text)),
            ])
        })
        .collect();
    let failures = failures_value(w, spenders)?;
    let mut fields = vec![
        ("account", account(w.account)),
        ("rail", text(&w.rail)),
        ("to", text(&w.to)),
        ("amount", amount(w.amount)?),
        ("fee", amount(w.held.saturating_sub(w.amount))?),
        ("client_id", int(client_id)),
        ("state", text(state_text(w.state))),
        ("attempts", attempts),
        ("broadcasts", Value::Array(broadcasts)),
        ("completions", settled(&w.completions, gas)?),
        ("paid_twice", settled(&w.paid_twice, gas)?),
        ("failures", failures),
    ];
    if mainnet {
        fields.push(("newest_broadcast", newest_broadcast));
        fields.push(("resolutions", resolutions));
    }
    Ok(map(fields))
}

fn resolutions_value(w: &Withdrawal, gas: Option<GasOf<'_>>) -> Result<Value, String> {
    let mut sorted: Vec<_> = w.resolutions.iter().collect();
    sorted.sort_by_key(|r| (r.attempt, r.occurrence));
    Ok(Value::Array(
        sorted
            .into_iter()
            .map(|r| {
                let mut fields = vec![
                    ("attempt", int(r.attempt)),
                    ("occurrence", int(r.occurrence)),
                    ("outcome", text(if r.paid { "paid" } else { "not_paid" })),
                    ("block", block(r.block)),
                    ("network_fee", amount(r.network_fee)?),
                    ("before", text(state_text(r.before))),
                    ("started_at", position(r.position)),
                    ("ended_at", r.ended.map_or(Value::Null, position)),
                    (
                        "untouched",
                        Value::Bool(r.ended.is_none() && r.touched == w.touched),
                    ),
                ];
                if let Some(gas) = gas {
                    fields.push(("gas", gas(r.attempt, r.occurrence)?));
                }
                Ok(map(fields))
            })
            .collect::<Result<Vec<_>, String>>()?,
    ))
}

/// The `gas` a failure's spender carries under plan 1zr's form on an Ethereum rail, by the
/// failure's occurrence and the spender's txid.
type SpenderGasOf<'a> = &'a dyn Fn(u64, &[u8; 32]) -> Built;

fn failures_value(w: &Withdrawal, spenders: Option<SpenderGasOf<'_>>) -> Result<Value, String> {
    let mut failures: Vec<_> = w.failures.iter().collect();
    failures.sort_by_key(|f| f.occurrence);
    Ok(Value::Array(
        failures
            .into_iter()
            .map(|f| {
                let proof = f
                    .proof
                    .iter()
                    .map(|p| {
                        let named = p
                            .spenders
                            .iter()
                            .map(|s| {
                                let mut fields =
                                    vec![("block", block(s.block)), ("txid", hex(&s.txid))];
                                if let Some(gas) = spenders {
                                    fields.push(("gas", gas(f.occurrence, &s.txid)?));
                                }
                                Ok(map(fields))
                            })
                            .collect::<Result<Vec<_>, String>>()?;
                        Ok(map([
                            ("attempt", int(p.attempt)),
                            ("spenders", Value::Array(named)),
                        ]))
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                Ok(map([
                    ("occurrence", int(f.occurrence)),
                    ("live", Value::Bool(f.ended.is_none())),
                    ("proof", Value::Array(proof)),
                    ("network_fee", amount(f.network_fee)?),
                ]))
            })
            .collect::<Result<Vec<_>, String>>()?,
    ))
}

/// What encoding 4 holds of record format 2's custody state.
pub(crate) struct Parts {
    pub(crate) listed: u32,
    pub(crate) rails: Value,
    pub(crate) operators: Value,
    pub(crate) limits: Value,
    pub(crate) markets: Value,
    pub(crate) markets_next: Value,
    pub(crate) custody: Value,
    pub(crate) keys: Value,
    pub(crate) pilot: Option<Value>,
}

type Built = Result<Value, String>;

fn by_account(m: &BTreeMap<(AccountId, Asset), u128>) -> Built {
    Ok(pairs(
        m.iter()
            .filter(|(_, v)| **v > 0)
            .map(|((acc, a), v)| Ok((vec![account(*acc), text(asset(*a))], amount(*v)?)))
            .collect::<Result<_, String>>()?,
    ))
}

fn day_amount((day, sum): (u64, u128)) -> Built {
    Ok(map([("day", int(day)), ("amount", amount(sum)?)]))
}

fn positive(m: &BTreeMap<Asset, i128>) -> Built {
    Ok(pairs(
        m.iter()
            .filter(|(_, v)| **v > 0)
            .map(|(a, v)| Ok((vec![text(asset(*a))], amount(v.unsigned_abs())?)))
            .collect::<Result<_, String>>()?,
    ))
}

fn nonzero(m: &BTreeMap<Asset, i128>) -> Value {
    pairs(
        m.iter()
            .filter(|(_, v)| **v != 0)
            .map(|(a, v)| (vec![text(asset(*a))], signed(*v)))
            .collect(),
    )
}

/// An authorization's `time` and high-water time (plan 1zs section 2.4).
fn authorization_times(a: &Value) -> Result<(UtcMicros, UtcMicros), String> {
    Ok((
        UtcMicros::new(u64_of(get(a, "time"))?),
        UtcMicros::new(u64_of(get(a, "time_high"))?),
    ))
}

impl Ledgers {
    /// The custody state and the generation's terms in encoding 4's JSON form.
    pub(crate) fn encoding_4(&self) -> Result<Parts, String> {
        Ok(Parts {
            listed: self.listed,
            rails: self.rails_value()?,
            operators: self.operators_value(),
            limits: self.limits_value()?,
            markets: null_or(self.markets, market)?,
            markets_next: null_or(self.markets_next(), market)?,
            custody: self.custody_value()?,
            keys: self.key_value(),
            pilot: self
                .terms
                .is_pilot_rules()
                .then(|| self.pilot_value())
                .transpose()?,
        })
    }

    pub(super) fn key_value(&self) -> Value {
        map([
            (
                "entries",
                pairs(
                    self.key_state
                        .keys
                        .iter()
                        .map(|(id, key)| {
                            (
                                vec![hex(id)],
                                map([
                                    ("account", account(key.account)),
                                    (
                                        "permissions",
                                        Value::Array(
                                            key.permissions.iter().map(|s| text(s)).collect(),
                                        ),
                                    ),
                                    (
                                        "ip_ranges",
                                        Value::Array(
                                            key.ip_ranges.iter().map(|s| text(s)).collect(),
                                        ),
                                    ),
                                    (
                                        "state",
                                        text(if key.revoked { "revoked" } else { "created" }),
                                    ),
                                ]),
                            )
                        })
                        .collect(),
                ),
            ),
            (
                "creation_operations",
                Value::Array(
                    self.key_state
                        .creations
                        .keys()
                        .map(|(a, op)| Value::Array(vec![account(*a), hex(op)]))
                        .collect(),
                ),
            ),
        ])
    }

    fn restore_key_map(&mut self, v: &Value) -> Result<(), String> {
        for e in list(get(v, "entries")) {
            let (id, k) = pair(e);
            self.key_state.keys.insert(
                bytes::<16>(&id[0], "key id")?,
                super::Key {
                    account: account_of(get(k, "account"))?,
                    permissions: list(get(k, "permissions"))
                        .iter()
                        .map(|x| text_str(x).to_owned())
                        .collect(),
                    ip_ranges: list(get(k, "ip_ranges"))
                        .iter()
                        .map(|x| text_str(x).to_owned())
                        .collect(),
                    revoked: text_str(get(k, "state")) == "revoked",
                },
            );
        }
        for op in list(get(v, "creation_operations")) {
            let op = list(op);
            self.key_state.creations.insert(
                (account_of(&op[0])?, bytes::<16>(&op[1], "operation id")?),
                ([0; 16], Vec::new(), Vec::new(), UNPLACED),
            );
        }
        Ok(())
    }

    fn restore_pilot(&mut self, p: &Value) -> Result<(), String> {
        if !self.terms.is_pilot_rules() {
            return Ok(());
        }
        for e in list(get(p, "owner_wallets")) {
            let (keys, w) = pair(e);
            let recovery = get(w, "recovery");
            let events = list(get(w, "events"))
                .iter()
                .map(|e| {
                    let recovery = get(e, "recovery");
                    Ok(WalletEvent {
                        kind: wallet_event_of(get(e, "kind"))?,
                        position: position_of(get(e, "position"))?,
                        recovery: (*recovery != Value::Null)
                            .then(|| generation_of(recovery))
                            .transpose()?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            let key = (text_str(&keys[0]).to_owned(), text_str(&keys[1]).to_owned());
            self.key_state
                .wallet_high
                .insert(key.clone(), UtcMicros::new(u64_of(get(w, "time_high"))?));
            self.key_state.wallets.insert(
                key,
                InventoryWallet {
                    state: wallet_state_of(get(w, "state"))?,
                    active_at: UtcMicros::new(u64_of(get(w, "active_at"))?),
                    added: UtcMicros::new(u64_of(get(w, "added_time"))?),
                    recovery: (*recovery != Value::Null)
                        .then(|| generation_of(recovery))
                        .transpose()?,
                    events,
                },
            );
        }
        for e in list(get(p, "enrolled")) {
            let (keys, account) = pair(e);
            let account = account_of(account)?;
            self.key_state
                .seats
                .insert(text_str(&keys[0]).to_owned(), account);
            self.key_state
                .enrolled
                .insert(account, text_str(&keys[0]).to_owned());
        }
        for e in list(get(p, "rail_flags")) {
            let (keys, f) = pair(e);
            let mut flags = BTreeSet::new();
            for (name, flag) in [
                ("paused", RailFlag::Paused),
                ("closing", RailFlag::Closing),
                ("funding_stop", RailFlag::FundingStop),
            ] {
                if *get(f, name) == Value::Bool(true) {
                    flags.insert(flag);
                }
            }
            self.key_state
                .flags
                .insert(text_str(&keys[0]).to_owned(), flags);
        }
        for h in list(get(p, "house_records")) {
            let [rail, address, _, at] = list(h) else {
                return Err("house_records: an entry of four".to_owned());
            };
            self.houses.insert(
                (text_str(rail).to_owned(), text_str(address).to_owned()),
                position_of(at)?,
            );
        }
        if !matches!(p, Value::Map(m) if m.contains_key("house_operations")) {
            return Err("its pilot map lacks plan 1zr's group".to_owned());
        }
        self.restore_house_operations(p)?;
        self.restore_authorizations(p)?;
        self.restore_executions(p)?;
        self.carried = Some(Box::new(Carried {
            indices: get(p, "indices").clone(),
            sender_nonces: get(p, "sender_nonces").clone(),
        }));
        let clock = get(p, "clock_high");
        self.key_state.clock_high = (*clock != Value::Null)
            .then(|| u64_of(clock).map(UtcMicros::new))
            .transpose()?;
        self.restore_deposit_day(p)?;
        self.restore_kill_switches(p)?;
        let fence = get(p, "highest_fence");
        self.key_state.highest_fence = (*fence != Value::Null)
            .then(|| u64_of(fence))
            .transpose()?
            .unwrap_or(0);
        self.key_state.pilot_launch_hash = Some(RecordHash::from_bytes(bytes::<32>(
            get(p, "launch_hash"),
            "launch hash",
        )?));
        Ok(())
    }

    /// Plan 1zr's house operations (plan 1zs slice 15 part 3, row 37): each into the operations
    /// with its client id and receipt gas, a sweep paying its network's house address.
    fn restore_house_operations(&mut self, p: &Value) -> Result<(), String> {
        for e in list(get(p, "house_operations")) {
            let (keys, h) = pair(e);
            let id = u64_of(&keys[0])?;
            let rail = text_str(get(h, "rail"));
            let asset = super::rail_asset(rail).ok_or("a house operation of no asset")?;
            let address = text_str(get(h, "address")).to_owned();
            let (operation, to) = if text_str(get(h, "kind")) == "sweep" {
                let house = self
                    .house_of(super::network(rail))
                    .ok_or("a sweep on a network with no house address")?;
                (Operation::Sweep { source: address }, house)
            } else {
                (
                    Operation::TopUp {
                        sweep: u64_of(get(h, "sweep"))?,
                    },
                    address,
                )
            };
            let client_id = u64_of(get(h, "client_id"))?;
            self.house_client_ids
                .insert(client_id, Position::new(Generation::new(0), id));
            self.restore_receipt_gas(id, h)?;
            self.withdrawals.insert(
                id,
                Withdrawal {
                    operation,
                    account: ledger_id(Ledger::House, asset),
                    client_id,
                    to,
                    ..operation_of(h, true)?
                },
            );
        }
        Ok(())
    }

    /// Plan 1zr's failed executions, each with its operation's touch count when untouched and
    /// another count when not, so the object's `untouched` is given back.
    fn restore_executions(&mut self, p: &Value) -> Result<(), String> {
        for e in list(get(p, "executions")) {
            let [id, attempt, occurrence, x] = list(e) else {
                return Err("executions: an entry of four".to_owned());
            };
            let id = u64_of(id)?;
            let touched = self
                .withdrawals
                .get(&id)
                .ok_or_else(|| format!("an execution of operation {id}"))?
                .touched;
            let ended = (*get(x, "live") != Value::Bool(true)).then_some(UNPLACED);
            self.executions.entry(id).or_default().push(Execution {
                attempt: u64_of(attempt)?,
                occurrence: u64_of(occurrence)?,
                txid: bytes::<32>(get(x, "txid"), "txid")?,
                block: block_of(get(x, "block"))?,
                gas: gas_of(get(x, "gas"))?.ok_or("an execution without its gas")?,
                network_fee: unsigned(get(x, "network_fee"))?,
                before: state_of(get(x, "state_before"))?,
                touched: if *get(x, "untouched") == Value::Bool(true) {
                    touched
                } else {
                    touched.wrapping_add(1)
                },
                position: UNPLACED,
                ended,
            });
        }
        Ok(())
    }

    /// The gas of operation `id`'s completions, paid-twice records and resolutions that carry a
    /// gas map, into the receipt gas (plan 1zs slice 15 part 3, row 36), and the gas of each
    /// failure's spenders where its spenders carry `gas`, by txid (row 36b).
    fn restore_receipt_gas(&mut self, id: u64, w: &Value) -> Result<(), String> {
        for f in list(get(w, "failures")) {
            let mut gas = BTreeMap::new();
            for e in list(get(f, "proof")) {
                for s in list(get(e, "spenders")) {
                    if matches!(s, Value::Map(m) if m.contains_key("gas")) {
                        gas.insert(bytes::<32>(get(s, "txid"), "txid")?, gas_of(get(s, "gas"))?);
                    }
                }
            }
            if !gas.is_empty() {
                self.gas_failures
                    .insert((id, u64_of(get(f, "occurrence"))?), gas);
            }
        }
        for e in list(get(w, "completions"))
            .iter()
            .chain(list(get(w, "paid_twice")))
            .chain(list(get(w, "resolutions")))
        {
            if let Some(gas) = gas_of(get(e, "gas"))? {
                self.receipt_gas.insert(
                    (
                        id,
                        u64_of(get(e, "attempt"))?,
                        u64_of(get(e, "occurrence"))?,
                    ),
                    gas,
                );
            }
        }
        Ok(())
    }

    /// Each authorization, with its `time` and `time_high`.
    fn restore_authorizations(&mut self, p: &Value) -> Result<(), String> {
        for e in list(get(p, "authorizations")) {
            let (keys, a) = pair(e);
            let id = u64_of(&keys[0])?;
            let n = u64_of(&keys[1])?;
            let w = self
                .withdrawals
                .get_mut(&id)
                .ok_or_else(|| format!("an authorization of withdrawal {id}"))?;
            w.authorized.insert(
                n,
                Authorization {
                    kind: text_str(get(a, "kind")).to_owned(),
                    destination: text_str(get(a, "destination")).to_owned(),
                    amount: number(get(a, "amount")).to_string(),
                    input: input_of(get(a, "inputs_or_nonce"))?,
                    fence: u64_of(get(a, "fence"))?,
                    position: position_of(get(a, "position"))?,
                },
            );
            self.auth_times.insert((id, n), authorization_times(a)?);
        }
        Ok(())
    }

    /// Plan 1zt's switches and nonce domains. A held arrival and a certification profile are
    /// refused: no record makes either before plan 1zt slices 2 and 1.
    fn restore_kill_switches(&mut self, p: &Value) -> Result<(), String> {
        for s in KillSwitch::ALL {
            let at = get(get(p, "kill_switches"), s.kind());
            if *at != Value::Null {
                self.key_state
                    .switches
                    .insert(s, position_of(get(at, "position"))?);
            }
        }
        let nonces = get(p, "switch_nonces");
        for (name, set) in [
            ("stop", &mut self.key_state.stop_nonces),
            ("resume", &mut self.key_state.resume_nonces),
        ] {
            for n in list(get(nonces, name)) {
                set.insert(u128::from_be_bytes(bytes::<16>(n, "switch nonce")?));
            }
        }
        if !list(get(p, "held")).is_empty() {
            return Err(
                "held: a held arrival, which no record makes before plan 1zt slice 2".to_owned(),
            );
        }
        if *get(p, "certification_profile") != Value::Bool(false) {
            return Err(
                "certification_profile: a certification profile, which Rust reads from plan 1zt slice 1"
                    .to_owned(),
            );
        }
        Ok(())
    }

    /// The limits' `deposit_day` and each account's day of credits, from plan 1zs's group.
    fn restore_deposit_day(&mut self, p: &Value) -> Result<(), String> {
        let days = deposit_days_of(p)?;
        if days.iter().any(Option::is_some) {
            self.limits = self.limits.with_deposit_day(days);
        }
        for e in list(get(p, "deposit_daily")) {
            let [account, asset, day, sum] = list(e) else {
                return Err("deposit_daily: an entry of four".to_owned());
            };
            self.deposit_daily.insert(
                (account_of(account)?, asset_of(asset)?),
                (u64_of(get(day, "day"))?, unsigned(sum)?),
            );
        }
        Ok(())
    }

    fn rails_value(&self) -> Built {
        let mut rails: Vec<_> = self.terms.rails().iter().collect();
        rails.sort_by(|a, b| a.id.cmp(&b.id));
        rails
            .into_iter()
            .map(|r| {
                Ok(map([
                    ("rail", text(&r.id)),
                    ("minimum", amount(r.minimum)?),
                    ("token", r.token.as_deref().map_or(Value::Null, text)),
                ]))
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Value::Array)
    }

    fn operators_value(&self) -> Value {
        let mut keys: Vec<Value> = self
            .terms
            .operators()
            .iter()
            .map(|k| hex(k.as_bytes()))
            .collect();
        keys.sort_by(order);
        Value::Array(keys)
    }

    fn limits_value(&self) -> Built {
        ASSETS
            .iter()
            .map(|a| {
                let l = self.limits.get(*a);
                Ok(Value::Array(vec![
                    text(asset(*a)),
                    amount(l.ceiling)?,
                    null_or(l.day, amount)?,
                    null_or(l.exchange_day, amount)?,
                    null_or(l.net, amount)?,
                ]))
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Value::Array)
    }

    fn ledgers_value(&self) -> Value {
        let mut ledgers = Vec::new();
        for a in ASSETS {
            for (l, value) in [
                (Ledger::House, self.house(a)),
                (Ledger::Suspense, self.suspense(a)),
            ] {
                if value != 0 {
                    ledgers.push((vec![ledger(l, a)], signed(value)));
                }
            }
        }
        pairs(ledgers)
    }

    pub(super) fn addresses_value(&self) -> (Value, Value) {
        let addresses = pairs(
            self.bindings
                .iter()
                .map(|((rail, acc), (address, _))| (vec![account(*acc), text(rail)], text(address)))
                .collect(),
        );
        let mut houses: Vec<Value> = self
            .houses
            .keys()
            .map(|(rail, address)| {
                let of = super::rail_asset(rail).map_or("", asset);
                Value::Array(vec![text(rail), text(address), text(of)])
            })
            .collect();
        houses.sort_by(order);
        (addresses, Value::Array(houses))
    }

    pub(super) fn owner_wallets_value(&self) -> Built {
        Ok(pairs(
            self.key_state
                .wallets
                .iter()
                .map(|((rail, address), w)| {
                    Ok((
                        vec![text(rail), text(address)],
                        map([
                            ("state", text(wallet_text(w.state))),
                            ("active_at", int(w.active_at.get())),
                            ("added_time", int(w.added.get())),
                            ("time_high", int(self.wallet_high(rail, address, w).get())),
                            (
                                "recovery",
                                w.recovery
                                    .map_or(Value::Null, |g| hex(&g.get().to_be_bytes())),
                            ),
                            (
                                "events",
                                Value::Array(
                                    w.events
                                        .iter()
                                        .map(|e| {
                                            map([
                                                ("kind", text(wallet_event_text(e.kind))),
                                                ("position", position(e.position)),
                                                (
                                                    "recovery",
                                                    e.recovery.map_or(Value::Null, |g| {
                                                        hex(&g.get().to_be_bytes())
                                                    }),
                                                ),
                                            ])
                                        })
                                        .collect(),
                                ),
                            ),
                        ]),
                    ))
                })
                .collect::<Result<_, String>>()?,
        ))
    }

    pub(super) fn enrolled_value(&self) -> Value {
        pairs(
            self.key_state
                .seats
                .iter()
                .map(|(seat, id)| (vec![text(seat)], account(*id)))
                .collect(),
        )
    }

    pub(super) fn rail_flags_value(&self) -> Value {
        pairs(
            self.terms
                .rails()
                .iter()
                .map(|r| {
                    (
                        vec![text(&r.id)],
                        map([
                            ("paused", Value::Bool(self.flagged(&r.id, RailFlag::Paused))),
                            (
                                "closing",
                                Value::Bool(self.flagged(&r.id, RailFlag::Closing)),
                            ),
                            (
                                "funding_stop",
                                Value::Bool(self.flagged(&r.id, RailFlag::FundingStop)),
                            ),
                        ]),
                    )
                })
                .collect(),
        )
    }

    pub(super) fn house_records_value(&self) -> Value {
        Value::Array(
            self.houses
                .iter()
                .map(|((rail, address), at)| {
                    let of = super::rail_asset(rail).map_or("", asset);
                    Value::Array(vec![text(rail), text(address), text(of), position(*at)])
                })
                .collect(),
        )
    }

    pub(super) fn authorizations_value(&self) -> Built {
        let mut entries = Vec::new();
        for (id, w) in &self.withdrawals {
            let dead: BTreeSet<u64> = self
                .executions
                .get(id)
                .into_iter()
                .flatten()
                .filter(|e| e.ended.is_none())
                .filter_map(|e| match w.authorized.get(&e.attempt)?.input {
                    InputsOrNonce::Nonce(n) => Some(n),
                    InputsOrNonce::Outpoints(_) => None,
                })
                .collect();
            for (n, a) in &w.authorized {
                let killed =
                    matches!(a.input, InputsOrNonce::Nonce(nonce) if dead.contains(&nonce));
                let (time, high) = self
                    .auth_times
                    .get(&(*id, *n))
                    .copied()
                    .ok_or_else(|| format!("authorization {id}/{n} has no time"))?;
                entries.push((
                    vec![int(*id), int(*n)],
                    map([
                        ("kind", text(&a.kind)),
                        ("destination", text(&a.destination)),
                        (
                            "amount",
                            amount(
                                a.amount
                                    .parse::<u128>()
                                    .map_err(|_e| format!("authorization amount {}", a.amount))?,
                            )?,
                        ),
                        ("inputs_or_nonce", inputs_value(&a.input)),
                        ("fence", int(a.fence)),
                        ("position", position(a.position)),
                        ("time", int(time.get())),
                        ("time_high", int(high.get())),
                        (
                            "live",
                            Value::Bool(
                                !matches!(
                                    w.state,
                                    State::Completed | State::Failed | State::Cancelled(_)
                                ) && super::live_authorization(w, *n)
                                    && !killed,
                            ),
                        ),
                    ]),
                ));
            }
        }
        Ok(pairs(entries))
    }

    pub(super) fn highest_fence_value(&self) -> Value {
        if self.withdrawals.values().any(|w| !w.authorized.is_empty()) {
            int(self.key_state.highest_fence)
        } else {
            Value::Null
        }
    }

    pub(super) fn launch_hash_value(&self) -> Built {
        self.key_state
            .pilot_launch_hash
            .map(|h| hex(h.as_bytes()))
            .ok_or_else(|| "a mainnet state has no launch hash".to_owned())
    }

    fn pilot_value(&self) -> Built {
        Ok(map([
            ("owner_wallets", self.owner_wallets_value()?),
            ("enrolled", self.enrolled_value()),
            ("rail_flags", self.rail_flags_value()),
            ("house_records", self.house_records_value()),
            ("authorizations", self.authorizations_value()?),
            ("highest_fence", self.highest_fence_value()),
            ("launch_hash", self.launch_hash_value()?),
            ("house_operations", self.house_operations_value()?),
            ("executions", self.executions_value()?),
            ("indices", self.indices_value()?),
            ("sender_nonces", self.sender_nonces_value()),
            (
                "clock_high",
                self.key_state
                    .clock_high
                    .map_or(Value::Null, |t| int(t.get())),
            ),
            ("deposit_day", self.deposit_day_value()?),
            ("deposit_daily", self.deposit_daily_value()?),
            ("kill_switches", self.kill_switches_value()),
            ("switch_nonces", self.switch_nonces_value()),
            ("held", Value::Array(Vec::new())),
            ("certification_profile", Value::Bool(false)),
        ]))
    }

    /// Plan 1zt's `kill_switches`: each switch's active stop with its scope, the whole pilot
    /// (the one listed book, or every rail), or null when it is off.
    pub(super) fn kill_switches_value(&self) -> Value {
        map(KillSwitch::ALL.map(|s| {
            let scope = if s == KillSwitch::MarketHalt {
                ("book", text(fbx_journal::BOOK))
            } else {
                ("rail", Value::Null)
            };
            (
                s.kind(),
                self.key_state
                    .switches
                    .get(&s)
                    .map_or(Value::Null, |at| map([("position", position(*at)), scope])),
            )
        }))
    }

    /// Plan 1zt's `switch_nonces`: the stop domain and the resume domain, each rising.
    pub(super) fn switch_nonces_value(&self) -> Value {
        let domain = |set: &BTreeSet<u128>| {
            Value::Array(set.iter().map(|n| hex(&n.to_be_bytes())).collect())
        };
        map([
            ("stop", domain(&self.key_state.stop_nonces)),
            ("resume", domain(&self.key_state.resume_nonces)),
        ])
    }

    /// Plan 1zs's `deposit_day` in force: `BTC` and `USDT`, since every pilot-rules journal
    /// launches with it (slice 15 part 2a).
    fn deposit_day_value(&self) -> Built {
        let days = self
            .limits
            .deposit_days()
            .ok_or("a pilot-rules journal's limits carry deposit_day (plan 1zs section 3.2)")?;
        Ok(pairs(
            [(Asset::Btc, days[0]), (Asset::Usdt, days[3])]
                .into_iter()
                .map(|(a, cap)| {
                    let cap = cap.ok_or_else(|| format!("no deposit_day for {a:?}"))?;
                    Ok((vec![text(asset(a))], amount(cap)?))
                })
                .collect::<Result<_, String>>()?,
        ))
    }

    /// Plan 1zs's `deposit_daily`: each account's credits on the day of its newest credit, by
    /// account then asset as the schema sorts them (`Asset`'s own order puts `USDT` first).
    pub(super) fn deposit_daily_value(&self) -> Built {
        let mut entries = self
            .deposit_daily
            .iter()
            .filter(|(_, (_, sum))| *sum > 0)
            .map(|((acc, a), (day, sum))| {
                Ok(vec![
                    account(*acc),
                    text(asset(*a)),
                    map([("day", int(*day))]),
                    amount(*sum)?,
                ])
            })
            .collect::<Result<Vec<_>, String>>()?;
        entries.sort_by(|x, y| {
            order(
                &Value::Array(x.iter().take(2).cloned().collect()),
                &Value::Array(y.iter().take(2).cloned().collect()),
            )
        });
        Ok(Value::Array(
            entries.into_iter().map(Value::Array).collect(),
        ))
    }

    pub(super) fn dispositions_value(&self) -> Built {
        let mainnet = self.terms.is_pilot_rules();
        Ok(pairs(
            self.dispositions
                .iter()
                .map(|(i, d)| {
                    let (kind, holder, of) = match d.kind {
                        Kind::Credited(acc, a) => ("credited", account(acc), text(asset(a))),
                        Kind::Suspense(_, a) => {
                            ("suspense", ledger(Ledger::Suspense, a), text(asset(a)))
                        }
                        Kind::House(a) => ("house", ledger(Ledger::House, a), text(asset(a))),
                        Kind::Foreign => ("foreign", Value::Null, Value::Null),
                        Kind::Quarantined(_, a) => ("quarantined", Value::Null, text(asset(a))),
                    };
                    let mut fields = vec![
                        ("occurrence", int(d.occurrence)),
                        ("kind", text(kind)),
                        ("account", holder),
                        ("asset", of),
                        ("block", block(d.block)),
                        ("live", Value::Bool(d.live)),
                        ("credited_to", d.credited_to.map_or(Value::Null, account)),
                    ];
                    if mainnet {
                        let reason = match d.kind {
                            Kind::Suspense(r, _) => text(suspense_text(r)),
                            Kind::Quarantined(r, _) => text(quarantine_text(r)),
                            Kind::Credited(..) | Kind::House(_) | Kind::Foreign => Value::Null,
                        };
                        let origin = d.origin.as_ref().map_or(Value::Null, |origin| {
                            Value::Array(
                                origin
                                    .iter()
                                    .map(|a| a.as_deref().map_or(Value::Null, text))
                                    .collect(),
                            )
                        });
                        fields.push(("rail", text(&d.rail)));
                        fields.push(("reason", reason));
                        fields.push(("origin", origin));
                        fields.push((
                            "inventory_origin",
                            d.inventory_origin.map_or(Value::Null, Value::Bool),
                        ));
                    }
                    Ok((vec![identity(i)?], map(fields)))
                })
                .collect::<Result<_, String>>()?,
        ))
    }

    pub(super) fn withdrawals_value(&self) -> Result<(Value, Value), String> {
        let client_of: BTreeMap<u64, u64> = self
            .client_ids
            .iter()
            .map(|((_, client), at)| (at.seq(), *client))
            .collect();
        let withdrawals = pairs(
            self.withdrawals
                .iter()
                .filter(|(_, w)| !w.is_house_operation())
                .map(|(id, w)| {
                    let client = client_of.get(id).copied().unwrap_or(0);
                    Ok((
                        vec![int(*id)],
                        withdrawal(w, client, self.terms.is_pilot_rules(), self.zr(*id))?,
                    ))
                })
                .collect::<Result<_, String>>()?,
        );
        let client_ids = pairs(
            self.client_ids
                .iter()
                .map(|((acc, client), at)| (vec![account(*acc), int(*client)], int(at.seq())))
                .collect(),
        );
        Ok((withdrawals, client_ids))
    }

    /// The ledgers and an operation's id for its plan 1zr form under pilot rules.
    fn zr(&self, id: u64) -> Option<(&Self, u64)> {
        self.terms.is_pilot_rules().then_some((self, id))
    }

    /// Plan 1zr's `house_operations`: each house operation by its id, with its kind, client id,
    /// rail, address (a sweep's source, a top-up's destination), amount, sweep and state, and a
    /// mainnet withdrawal's attempt fields.
    pub(super) fn house_operations_value(&self) -> Built {
        Ok(pairs(
            self.withdrawals
                .iter()
                .filter(|(_, w)| w.is_house_operation())
                .map(|(id, w)| {
                    let Value::Map(mut fields) = withdrawal(w, w.client_id, true, self.zr(*id))?
                    else {
                        return Err("a house operation's fields".to_owned());
                    };
                    for key in ["account", "to", "fee"] {
                        fields.remove(key);
                    }
                    let (kind, address, sweep) = match &w.operation {
                        Operation::Sweep { source } => ("sweep", source.as_str(), Value::Null),
                        Operation::TopUp { sweep } => ("top_up", w.to.as_str(), int(*sweep)),
                        Operation::Withdrawal => return Err("a user withdrawal".to_owned()),
                    };
                    fields.insert("kind".to_owned(), text(kind));
                    fields.insert("address".to_owned(), text(address));
                    fields.insert("sweep".to_owned(), sweep);
                    Ok((vec![int(*id)], Value::Map(fields)))
                })
                .collect::<Result<_, String>>()?,
        ))
    }

    /// Plan 1zr's `executions`: each failed execution as [`id`, `attempt`, `occurrence`, map],
    /// rising by the three; `untouched` when live and no later record named the operation.
    pub(super) fn executions_value(&self) -> Built {
        let mut entries = Vec::new();
        for (id, executed) in &self.executions {
            let touched = self.withdrawals.get(id).map(|w| w.touched);
            for e in executed {
                entries.push((
                    (*id, e.attempt, e.occurrence),
                    map([
                        ("txid", hex(&e.txid)),
                        ("block", block(e.block)),
                        ("gas", gas_value(e.gas)?),
                        ("network_fee", amount(e.network_fee)?),
                        ("live", Value::Bool(e.ended.is_none())),
                        ("state_before", text(state_text(e.before))),
                        (
                            "untouched",
                            Value::Bool(e.ended.is_none() && Some(e.touched) == touched),
                        ),
                    ]),
                ));
            }
        }
        entries.sort_by_key(|(key, _)| *key);
        Ok(Value::Array(
            entries
                .into_iter()
                .map(|((id, attempt, occurrence), fields)| {
                    Value::Array(vec![int(id), int(attempt), int(occurrence), fields])
                })
                .collect(),
        ))
    }

    /// Plan 1zr's `indices`, as the writer derives them (plan 1zs slice 15 part 3, 3.1): each
    /// Ethereum network of the rails, with one past the number of seat addresses on its rails.
    pub(super) fn indices_value(&self) -> Built {
        let networks: BTreeSet<&str> = self
            .terms
            .rails()
            .iter()
            .map(|r| super::network(&r.id))
            .filter(|n| super::ethereum_network(n))
            .collect();
        Ok(pairs(
            networks
                .into_iter()
                .map(|n| {
                    let seats = self
                        .bindings
                        .keys()
                        .filter(|(rail, _)| super::network(rail) == n)
                        .count();
                    let next = u64::try_from(seats)
                        .map_err(|_e| "seats past 2^64".to_owned())?
                        .saturating_add(1);
                    Ok((vec![text(n)], int(next)))
                })
                .collect::<Result<_, String>>()?,
        ))
    }

    /// Plan 1zr's `sender_nonces`, as the writer derives them (plan 1zs slice 15 part 3, 3.1):
    /// each Ethereum network and sender that consumed a nonce, with the highest it consumed.
    pub(super) fn sender_nonces_value(&self) -> Value {
        self.sender_nonces_value_as(&crate::encoding4::Unread)
    }

    /// [`Self::sender_nonces_value`], each entry read reported to `reads`.
    pub(super) fn sender_nonces_value_as<R: crate::encoding4::Reads>(&self, reads: &R) -> Value {
        let mut highest: BTreeMap<(&str, &str), u64> = BTreeMap::new();
        for (id, w) in &self.withdrawals {
            let on = super::network(&w.rail);
            if !super::ethereum_network(on) {
                continue;
            }
            let Some(sender) = self.sender(w) else {
                continue;
            };
            if let Some(nonce) = self.consumed_by(*id, w, reads).into_iter().max() {
                let top = highest.entry((on, sender)).or_insert(nonce);
                *top = (*top).max(nonce);
            }
        }
        let mut entries: Vec<Value> = highest
            .into_iter()
            .map(|((on, sender), nonce)| Value::Array(vec![text(on), text(sender), int(nonce)]))
            .collect();
        entries.sort_by(|x, y| {
            order(
                &Value::Array(list(x).iter().take(2).cloned().collect()),
                &Value::Array(list(y).iter().take(2).cloned().collect()),
            )
        });
        Value::Array(entries)
    }

    /// The receipt gas kept, as [`id`, `attempt`, `occurrence`, gas map] rising by the three.
    pub(super) fn receipt_gas_value(&self) -> Built {
        self.receipt_gas
            .iter()
            .map(|((id, attempt, occurrence), gas)| {
                Ok(Value::Array(vec![
                    int(*id),
                    int(*attempt),
                    int(*occurrence),
                    gas_value(*gas)?,
                ]))
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Value::Array)
    }

    /// The spender gas kept, as [`id`, `occurrence`, txid, gas map or null] rising by the three.
    pub(super) fn spender_gas_value(&self) -> Built {
        let mut entries = Vec::new();
        for ((id, occurrence), spenders) in &self.gas_failures {
            for (txid, gas) in spenders {
                entries.push(Value::Array(vec![
                    int(*id),
                    int(*occurrence),
                    hex(txid),
                    null_or(*gas, gas_value)?,
                ]));
            }
        }
        Ok(Value::Array(entries))
    }

    pub(super) fn reconciliation_value(&self) -> (Value, Value, Value, Value) {
        let cursors = pairs(
            self.cursors
                .iter()
                .map(|((rail, feed), (b, _))| {
                    let feed = match feed {
                        Feed::Deposits => "deposits",
                    };
                    (vec![text(rail), text(feed)], block(*b))
                })
                .collect(),
        );
        let nonces = Value::Array(self.nonces.iter().map(|n| hex(&n.to_be_bytes())).collect());
        let reconciled = pairs(
            self.reconciled
                .iter()
                .map(|(a, r)| {
                    (
                        vec![text(asset(*a))],
                        map([
                            ("cut", position(r.cut)),
                            ("difference", signed(r.difference)),
                            ("adjusted_since", Value::Bool(r.adjusted_since)),
                        ]),
                    )
                })
                .collect(),
        );
        let mut paused: Vec<&str> = ASSETS
            .iter()
            .filter(|a| self.paused(**a))
            .map(|a| asset(*a))
            .collect();
        paused.sort_unstable();
        let paused = Value::Array(paused.into_iter().map(text).collect());
        (cursors, nonces, reconciled, paused)
    }

    fn custody_value(&self) -> Built {
        let daily = pairs(
            self.daily
                .iter()
                .map(|((acc, a), d)| Ok((vec![account(*acc), text(asset(*a))], day_amount(*d)?)))
                .collect::<Result<_, String>>()?,
        );
        let exchange_daily = pairs(
            self.exchange_daily
                .iter()
                .map(|(a, d)| Ok((vec![text(asset(*a))], day_amount(*d)?)))
                .collect::<Result<_, String>>()?,
        );
        let flow = pairs(
            self.flow
                .iter()
                .filter(|(_, v)| **v > 0)
                .map(|(a, v)| Ok((vec![text(asset(*a))], amount(*v)?)))
                .collect::<Result<_, String>>()?,
        );
        let (addresses, houses) = self.addresses_value();
        let (withdrawals, client_ids) = self.withdrawals_value()?;
        let (cursors, nonces, reconciled, paused) = self.reconciliation_value();
        Ok(map([
            ("ledgers", self.ledgers_value()),
            ("held", by_account(&self.held)?),
            ("debt", by_account(&self.debt)?),
            ("fees", Value::Array(Vec::new())),
            ("daily", daily),
            ("exchange_daily", exchange_daily),
            ("addresses", addresses),
            ("house_addresses", houses),
            ("dispositions", self.dispositions_value()?),
            ("withdrawals", withdrawals),
            ("client_ids", client_ids),
            ("cursors", cursors),
            ("nonces", nonces),
            ("reconciled", reconciled),
            ("paused", paused),
            ("baseline", positive(&self.baseline)?),
            ("adjusted", nonzero(&self.adjusted)),
            ("flow", flow),
            ("net", nonzero(&self.net)),
        ]))
    }
}

/// Where a restored entry's record is, until the restore's read of the journal fills it in.
pub(crate) const UNPLACED: Position = Position::new(Generation::new(0), 0);

fn bytes<const N: usize>(v: &Value, what: &str) -> Result<[u8; N], String> {
    let s = text_str(v);
    let raw: Vec<u8> = (0..s.len())
        .step_by(2)
        .map(|i| {
            s.get(i..i.saturating_add(2))
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or_else(|| format!("{what}: not hex"))
        })
        .collect::<Result<_, _>>()?;
    raw.try_into()
        .map_err(|_e| format!("{what}: not {N} bytes"))
}

fn account_of(v: &Value) -> Result<AccountId, String> {
    Ok(AccountId::new(u128::from_be_bytes(bytes::<16>(
        v, "account",
    )?)))
}

fn asset_of(v: &Value) -> Result<Asset, String> {
    match text_str(v) {
        "BTC" => Ok(Asset::Btc),
        "ETH" => Ok(Asset::Eth),
        "TRX" => Ok(Asset::Trx),
        "USDT" => Ok(Asset::Usdt),
        other => Err(format!("asset {other}")),
    }
}

fn unsigned(v: &Value) -> Result<u128, String> {
    u128::try_from(number(v)).map_err(|_e| "a negative amount".to_owned())
}

fn u64_of(v: &Value) -> Result<u64, String> {
    u64::try_from(number(v)).map_err(|_e| "a number past 2^64".to_owned())
}

fn block_of(v: &Value) -> Result<Block, String> {
    Ok(Block {
        hash: bytes::<32>(get(v, "hash"), "block hash")?,
        height: u64_of(get(v, "height"))?,
    })
}

fn position_of(v: &Value) -> Result<Position, String> {
    Ok(Position::new(
        Generation::new(u128::from_be_bytes(bytes::<16>(
            get(v, "gen"),
            "generation",
        )?)),
        u64_of(get(v, "seq"))?,
    ))
}

fn generation_of(v: &Value) -> Result<Generation, String> {
    Ok(Generation::new(u128::from_be_bytes(bytes::<16>(
        v,
        "generation",
    )?)))
}

fn input_of(v: &Value) -> Result<InputsOrNonce, String> {
    if let Value::Int(_) = v {
        return Ok(InputsOrNonce::Nonce(u64_of(v)?));
    }
    Ok(InputsOrNonce::Outpoints(
        list(v)
            .iter()
            .map(|o| {
                Ok(Outpoint {
                    txid: text_str(get(o, "txid")).to_owned(),
                    vout: u32::try_from(number(get(o, "vout")))
                        .map_err(|_e| "a vout past 2^32".to_owned())?,
                })
            })
            .collect::<Result<_, String>>()?,
    ))
}

fn wallet_state_of(v: &Value) -> Result<WalletStatus, String> {
    match text_str(v) {
        "pending" => Ok(WalletStatus::Pending),
        "active" => Ok(WalletStatus::Active),
        "suspended" => Ok(WalletStatus::Suspended),
        "removed" => Ok(WalletStatus::Removed),
        other => Err(format!("a wallet state {other}")),
    }
}

fn wallet_event_of(v: &Value) -> Result<WalletEventKind, String> {
    match text_str(v) {
        "added" => Ok(WalletEventKind::Added),
        "removed" => Ok(WalletEventKind::Removed),
        "confirmed" => Ok(WalletEventKind::Confirmed),
        other => Err(format!("a wallet event {other}")),
    }
}

fn identity_from(v: &Value) -> Result<Identity, String> {
    let m = encoding4::identity_of(v)?;
    let txid = bytes::<32>(
        &Value::Text(m["txid"].as_str().unwrap_or("").to_owned()),
        "txid",
    )?;
    Ok(Identity {
        amount: m["amount"]
            .as_str()
            .and_then(|a| a.parse().ok())
            .ok_or("identity amount")?,
        k: m["k"].as_u64().ok_or("identity k")?,
        network: m["network"].as_str().unwrap_or("").to_owned(),
        to: m["to"].as_str().unwrap_or("").to_owned(),
        token: m["token"].as_str().map(str::to_owned),
        txid,
    })
}

fn market_of(v: &Value) -> Result<Option<MarketLimits>, String> {
    let Some(entry) = list(v).first() else {
        return Ok(None);
    };
    let [_, max_lots, max_open, max_price, max_value, min_price] = list(entry) else {
        return Err("markets: an entry of six".to_owned());
    };
    Ok(Some(MarketLimits {
        max_lots: u64_of(max_lots)?,
        max_open: u32::try_from(number(max_open)).map_err(|_e| "max_open")?,
        max_price: u64_of(max_price)?,
        max_value: unsigned(max_value)?,
        min_price: u64_of(min_price)?,
    }))
}

fn limits_of(v: &Value, waiting: MarketLimits) -> Result<Limits, String> {
    let mut limits = Limits::certification().with_markets(waiting);
    for entry in list(v) {
        let [a, ceiling, day, exchange, net] = list(entry) else {
            return Err("limits: an entry of five".to_owned());
        };
        let maybe = |x: &Value| -> Result<Option<u128>, String> {
            if *x == Value::Null {
                Ok(None)
            } else {
                unsigned(x).map(Some)
            }
        };
        limits = limits.with(
            asset_of(a)?,
            AssetLimits {
                ceiling: unsigned(ceiling)?,
                day: maybe(day)?,
                exchange_day: maybe(exchange)?,
                net: maybe(net)?,
            },
        );
    }
    Ok(limits)
}

fn deposit_days_of(p: &Value) -> Result<[Option<u128>; 4], String> {
    let mut days = [None; 4];
    for e in list(get(p, "deposit_day")) {
        let (keys, cap) = pair(e);
        let slot = match asset_of(&keys[0])? {
            Asset::Btc => 0,
            Asset::Usdt => 3,
            Asset::Eth | Asset::Trx => return Err("deposit_day: a gas asset".to_owned()),
        };
        days[slot] = Some(unsigned(cap)?);
    }
    Ok(days)
}

fn attempt_kind(v: &Value) -> Result<AttemptKind, String> {
    match text_str(v) {
        "send" => Ok(AttemptKind::Send),
        "bump" => Ok(AttemptKind::Bump),
        "cancel" => Ok(AttemptKind::Cancel),
        other => Err(format!("attempt kind {other}")),
    }
}

fn result_of(v: &Value) -> Result<BroadcastResult, String> {
    match text_str(v) {
        "broadcast" => Ok(BroadcastResult::Broadcast),
        "refused" => Ok(BroadcastResult::Refused),
        "unknown" => Ok(BroadcastResult::Unknown),
        other => Err(format!("result {other}")),
    }
}

fn state_of(v: &Value) -> Result<State, String> {
    Ok(match text_str(v) {
        "requested" => State::Requested,
        "cancelled" => State::Cancelled(UNPLACED),
        "sending" => State::Sending,
        "in_flight" => State::InFlight,
        "completed" => State::Completed,
        "failed" => State::Failed,
        "ambiguous" => State::Ambiguous,
        other => return Err(format!("state {other}")),
    })
}

fn live_end(e: &Value) -> Option<Position> {
    (*get(e, "live") != Value::Bool(true)).then_some(UNPLACED)
}

fn outcomes_of(v: &Value) -> Result<Vec<Outcome>, String> {
    list(v)
        .iter()
        .map(|e| {
            Ok(Outcome {
                attempt: u64_of(get(e, "attempt"))?,
                occurrence: u64_of(get(e, "occurrence"))?,
                txid: bytes::<32>(get(e, "txid"), "txid")?,
                block: block_of(get(e, "block"))?,
                network_fee: unsigned(get(e, "network_fee"))?,
                position: UNPLACED,
                ended: live_end(e),
            })
        })
        .collect()
}

fn attempt_of(
    a: &Value,
    broadcasts: &[(u64, BroadcastResult, Option<String>)],
    n: u64,
) -> Result<Attempt, String> {
    let expiry = get(a, "expiry");
    let change = get(a, "change");
    Ok(Attempt {
        kind: attempt_kind(get(a, "kind"))?,
        tx: hex_bytes(get(a, "tx"))?,
        txid: bytes::<32>(get(a, "txid"), "txid")?,
        network_fee: unsigned(get(a, "network_fee"))?,
        change: (*change != Value::Null)
            .then(|| u64_of(change))
            .transpose()?,
        expiry: (*expiry != Value::Null)
            .then(|| u64_of(expiry).map(UtcMicros::new))
            .transpose()?,
        prepared: UNPLACED,
        sent: (*get(a, "sent") == Value::Bool(true)).then_some(UNPLACED),
        broadcasts: broadcasts
            .iter()
            .filter(|(at, ..)| *at == n)
            .map(|(_, r, reason)| (*r, reason.clone()))
            .collect(),
    })
}

fn before_of(v: &Value) -> Result<State, String> {
    match text_str(v) {
        "sending" => Ok(State::Sending),
        "in_flight" => Ok(State::InFlight),
        "ambiguous" => Ok(State::Ambiguous),
        other => Err(format!("a resolution's before state {other}")),
    }
}

fn withdrawal_of(v: &Value, mainnet: bool) -> Result<Withdrawal, String> {
    let operation = operation_of(v, mainnet)?;
    Ok(Withdrawal {
        account: account_of(get(v, "account"))?,
        client_id: u64_of(get(v, "client_id"))?,
        to: text_str(get(v, "to")).to_owned(),
        held: operation
            .amount
            .checked_add(unsigned(get(v, "fee"))?)
            .ok_or("a hold past 2^128")?,
        ..operation
    })
}

/// What a user withdrawal and a house operation share: the rail, amount, state and attempt
/// fields; the account, client id and destination empty and nothing held.
fn operation_of(v: &Value, mainnet: bool) -> Result<Withdrawal, String> {
    let rail = text_str(get(v, "rail")).to_owned();
    let broadcasts: Vec<(u64, BroadcastResult, Option<String>)> = list(get(v, "broadcasts"))
        .iter()
        .map(|b| {
            let reason = get(b, "reason");
            Ok((
                u64_of(get(b, "attempt"))?,
                result_of(get(b, "result"))?,
                (*reason != Value::Null).then(|| text_str(reason).to_owned()),
            ))
        })
        .collect::<Result<_, String>>()?;
    let mut attempts = BTreeMap::new();
    if mainnet {
        for e in list(get(v, "attempts")) {
            let (keys, a) = pair(e);
            let n = u64_of(&keys[0])?;
            attempts.insert(n, attempt_of(a, &broadcasts, n)?);
        }
    } else {
        for (n, a) in (1_u64..).zip(list(get(v, "attempts"))) {
            attempts.insert(n, attempt_of(a, &broadcasts, n)?);
        }
    }
    let failures = failures_of(v)?;
    let (resolutions, touched) = if mainnet {
        resolutions_of(v)?
    } else {
        (Vec::new(), 0)
    };
    Ok(Withdrawal {
        operation: Operation::Withdrawal,
        account: AccountId::new(0),
        client_id: 0,
        asset: super::rail_asset(&rail).ok_or("a withdrawal of no asset")?,
        rail,
        to: String::new(),
        amount: unsigned(get(v, "amount"))?,
        held: 0,
        state: state_of(get(v, "state"))?,
        attempts,
        authorized: BTreeMap::new(),
        broadcasts,
        completions: outcomes_of(get(v, "completions"))?,
        paid_twice: outcomes_of(get(v, "paid_twice"))?,
        failures,
        reopenings: BTreeMap::new(),
        resolutions,
        touched,
    })
}

fn failures_of(v: &Value) -> Result<Vec<Failure>, String> {
    list(get(v, "failures"))
        .iter()
        .map(|f| {
            Ok(Failure {
                occurrence: u64_of(get(f, "occurrence"))?,
                proof: list(get(f, "proof"))
                    .iter()
                    .map(|p| {
                        Ok(ProofAttempt {
                            attempt: u64_of(get(p, "attempt"))?,
                            spenders: list(get(p, "spenders"))
                                .iter()
                                .map(|s| {
                                    Ok(Spender {
                                        block: block_of(get(s, "block"))?,
                                        txid: bytes::<32>(get(s, "txid"), "txid")?,
                                    })
                                })
                                .collect::<Result<_, String>>()?,
                        })
                    })
                    .collect::<Result<_, String>>()?,
                network_fee: unsigned(get(f, "network_fee"))?,
                position: UNPLACED,
                ended: live_end(f),
            })
        })
        .collect()
}

fn resolutions_of(v: &Value) -> Result<(Vec<Resolution>, u64), String> {
    let mut parsed = list(get(v, "resolutions"))
        .iter()
        .map(|r| {
            let ended = get(r, "ended_at");
            Ok((
                Resolution {
                    attempt: u64_of(get(r, "attempt"))?,
                    occurrence: u64_of(get(r, "occurrence"))?,
                    paid: text_str(get(r, "outcome")) == "paid",
                    network_fee: unsigned(get(r, "network_fee"))?,
                    before: before_of(get(r, "before"))?,
                    touched: 0,
                    block: block_of(get(r, "block"))?,
                    position: position_of(get(r, "started_at"))?,
                    ended: (*ended != Value::Null)
                        .then(|| position_of(ended))
                        .transpose()?,
                },
                *get(r, "untouched") == Value::Bool(true),
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let touched = u64::from(parsed.iter().any(|(r, _)| r.ended.is_none()));
    for (r, untouched) in &mut parsed {
        r.touched = match (r.ended, *untouched) {
            (None, true) => touched,
            (None, false) => touched.saturating_sub(1),
            (Some(_), _) => 0,
        };
    }
    Ok((parsed.into_iter().map(|(r, _)| r).collect(), touched))
}

/// A gas map's `used` and `effective_price`; `None` for a null or absent `gas`.
fn gas_of(v: &Value) -> Result<Option<Gas>, String> {
    if *v == Value::Null {
        return Ok(None);
    }
    Ok(Some(Gas {
        used: unsigned(get(v, "used"))?,
        price: unsigned(get(v, "effective_price"))?,
    }))
}

fn hex_bytes(v: &Value) -> Result<Vec<u8>, String> {
    let s = text_str(v);
    (0..s.len())
        .step_by(2)
        .map(|i| {
            s.get(i..i.saturating_add(2))
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or_else(|| "tx: not hex".to_owned())
        })
        .collect()
}

fn suspense_of(v: &Value) -> Result<SuspenseReason, String> {
    match text_str(v) {
        "below_minimum" => Ok(SuspenseReason::BelowMinimum),
        "unassigned_address" => Ok(SuspenseReason::UnassignedAddress),
        "wrong_asset" => Ok(SuspenseReason::WrongAsset),
        "over_limit" => Ok(SuspenseReason::OverLimit),
        "unknown_origin" => Ok(SuspenseReason::UnknownOrigin),
        "rail_stopped" => Ok(SuspenseReason::RailStopped),
        other => Err(format!("a suspense reason {other}")),
    }
}

fn quarantine_of(v: &Value) -> Result<QuarantineReason, String> {
    match text_str(v) {
        "over_ceiling" => Ok(QuarantineReason::OverCeiling),
        "over_flow" => Ok(QuarantineReason::OverFlow),
        other => Err(format!("a quarantine reason {other}")),
    }
}

fn disposition_of(v: &Value, mainnet: bool) -> Result<Disposition, String> {
    let asset = || asset_of(get(v, "asset"));
    let kind = match text_str(get(v, "kind")) {
        "credited" => Kind::Credited(account_of(get(v, "account"))?, asset()?),
        "suspense" => Kind::Suspense(
            if mainnet {
                suspense_of(get(v, "reason"))?
            } else {
                SuspenseReason::UnassignedAddress
            },
            asset()?,
        ),
        "house" => Kind::House(asset()?),
        "quarantined" => Kind::Quarantined(
            if mainnet {
                quarantine_of(get(v, "reason"))?
            } else {
                QuarantineReason::OverCeiling
            },
            asset()?,
        ),
        _ => Kind::Foreign,
    };
    let credited_to = get(v, "credited_to");
    let (rail, origin, inventory_origin) = if mainnet {
        let origin = get(v, "origin");
        let inventory = get(v, "inventory_origin");
        (
            text_str(get(v, "rail")).to_owned(),
            (*origin != Value::Null).then(|| {
                list(origin)
                    .iter()
                    .map(|a| (*a != Value::Null).then(|| text_str(a).to_owned()))
                    .collect()
            }),
            (*inventory != Value::Null).then(|| *inventory == Value::Bool(true)),
        )
    } else {
        (String::new(), None, None)
    };
    Ok(Disposition {
        rail,
        kind,
        occurrence: u64_of(get(v, "occurrence"))?,
        block: block_of(get(v, "block"))?,
        position: UNPLACED,
        live: *get(v, "live") == Value::Bool(true),
        credited_to: (*credited_to != Value::Null)
            .then(|| account_of(credited_to))
            .transpose()?,
        origin,
        inventory_origin,
    })
}

fn signed_map(v: &Value) -> Result<BTreeMap<Asset, i128>, String> {
    list(v)
        .iter()
        .map(|e| Ok((asset_of(&pair(e).0[0])?, signed_value(pair(e).1))))
        .collect()
}

fn amount_map(v: &Value) -> Result<BTreeMap<Asset, i128>, String> {
    list(v)
        .iter()
        .map(|e| Ok((asset_of(&pair(e).0[0])?, number(pair(e).1))))
        .collect()
}

fn by_account_of(v: &Value) -> Result<BTreeMap<(AccountId, Asset), u128>, String> {
    list(v)
        .iter()
        .map(|e| {
            let (keys, value) = pair(e);
            Ok((
                (account_of(&keys[0])?, asset_of(&keys[1])?),
                unsigned(value)?,
            ))
        })
        .collect()
}

impl Ledgers {
    /// Ledgers as an encoding-4 object holds them: every record position [`UNPLACED`], each
    /// disposition's rail empty and every reason a placeholder, the removals and credits out of
    /// earlier occurrences absent. The restore's read of the journal fills these in and checks
    /// the rest against it (record format 2, section 6).
    pub(crate) fn from_encoding_4(v: &Value, engine: &Engine) -> Result<Self, String> {
        let c = get(v, "custody");
        let rails = list(get(v, "rails"))
            .iter()
            .map(|r| {
                Ok(Rail {
                    id: text_str(get(r, "rail")).to_owned(),
                    minimum: unsigned(get(r, "minimum"))?,
                    token: (*get(r, "token") != Value::Null)
                        .then(|| text_str(get(r, "token")).to_owned()),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let keys = list(get(v, "operators"))
            .iter()
            .map(|k| bytes::<32>(k, "operator").map(OperatorKey::from_bytes))
            .collect::<Result<Vec<_>, String>>()?;
        let operators: [OperatorKey; 2] = keys.try_into().map_err(|_e| "two operators")?;
        let markets = market_of(get(v, "markets"))?;
        let next = market_of(get(v, "markets_next"))?
            .or(markets)
            .unwrap_or_else(MarketLimits::certification);
        let pilot = matches!(v, Value::Map(m) if m.contains_key("pilot"));
        let mut limits = limits_of(get(v, "limits"), next)?;
        if pilot {
            let days = deposit_days_of(get(v, "pilot"))?;
            if days.iter().any(Option::is_some) {
                limits = limits.with_deposit_day(days);
            }
        }
        let terms = Custody::new(rails, operators)
            .and_then(|t| t.with_limits(limits))
            .and_then(|t| {
                if pilot && !t.is_pilot_rules() {
                    t.with_pilot_rules()
                } else {
                    Ok(t)
                }
            })
            .map_err(|e| e.to_string())?;
        let mainnet = terms.is_pilot_rules();
        let mut ledgers = Self::start(terms, engine).map_err(|e| e.to_string())?;
        ledgers.limits = limits;
        ledgers.markets = markets;
        ledgers.listed = u32::try_from(number(get(get(v, "terms"), "rule_version")))
            .map_err(|_e| "rule version")?;
        for e in list(get(c, "ledgers")) {
            let (keys, value) = pair(e);
            let (role, asset) = encoding4::ledger_of(text_str(&keys[0])).ok_or("a ledger id")?;
            let asset = asset_of(&Value::Text(asset.to_owned()))?;
            let map = if role == "01" {
                &mut ledgers.house
            } else {
                &mut ledgers.suspense
            };
            map.insert(asset, signed_value(value));
        }
        ledgers.held = by_account_of(get(c, "held"))?;
        ledgers.debt = by_account_of(get(c, "debt"))?;
        ledgers.daily = list(get(c, "daily"))
            .iter()
            .map(|e| {
                let (keys, d) = pair(e);
                Ok((
                    (account_of(&keys[0])?, asset_of(&keys[1])?),
                    (u64_of(get(d, "day"))?, unsigned(get(d, "amount"))?),
                ))
            })
            .collect::<Result<_, String>>()?;
        ledgers.exchange_daily = list(get(c, "exchange_daily"))
            .iter()
            .map(|e| {
                let (keys, d) = pair(e);
                Ok((
                    asset_of(&keys[0])?,
                    (u64_of(get(d, "day"))?, unsigned(get(d, "amount"))?),
                ))
            })
            .collect::<Result<_, String>>()?;
        ledgers.restore_keys(c, mainnet)?;
        ledgers.restore_key_map(get(v, "keys"))?;
        ledgers.restore_pilot(get(v, "pilot"))?;
        ledgers.baseline = amount_map(get(c, "baseline"))?;
        ledgers.adjusted = signed_map(get(c, "adjusted"))?;
        ledgers.flow = amount_map(get(c, "flow"))?
            .into_iter()
            .map(|(a, n)| (a, n.unsigned_abs()))
            .collect();
        ledgers.net = signed_map(get(c, "net"))?;
        ledgers.rebuild_sums(engine)?;
        Ok(ledgers)
    }

    /// The custody keys an encoding-4 object holds: addresses, dispositions, withdrawals, client
    /// ids, cursors, nonces and reconciliations, every position [`UNPLACED`].
    fn restore_keys(&mut self, c: &Value, mainnet: bool) -> Result<(), String> {
        let ledgers = self;
        for e in list(get(c, "addresses")) {
            let (keys, address) = pair(e);
            ledgers.bind(
                account_of(&keys[0])?,
                text_str(&keys[1]),
                text_str(address),
                UNPLACED,
            );
        }
        for h in list(get(c, "house_addresses")) {
            let [rail, address, _] = list(h) else {
                return Err("house_addresses: an entry of three".to_owned());
            };
            ledgers.add_house_address(text_str(rail), text_str(address), UNPLACED);
        }
        for e in list(get(c, "dispositions")) {
            let (keys, d) = pair(e);
            let identity = identity_from(&keys[0])?;
            let disposition = disposition_of(d, mainnet)?;
            ledgers.dispositions.insert(identity, disposition);
        }
        for e in list(get(c, "withdrawals")) {
            let (keys, w) = pair(e);
            let id = u64_of(&keys[0])?;
            ledgers.restore_receipt_gas(id, w)?;
            ledgers.withdrawals.insert(id, withdrawal_of(w, mainnet)?);
        }
        for e in list(get(c, "client_ids")) {
            let (keys, id) = pair(e);
            ledgers.client_ids.insert(
                (account_of(&keys[0])?, u64_of(&keys[1])?),
                Position::new(Generation::new(0), u64_of(id)?),
            );
        }
        for e in list(get(c, "cursors")) {
            let (keys, b) = pair(e);
            ledgers.cursors.insert(
                (text_str(&keys[0]).to_owned(), Feed::Deposits),
                (block_of(b)?, UNPLACED),
            );
        }
        ledgers.nonces = list(get(c, "nonces"))
            .iter()
            .map(|n| bytes::<16>(n, "nonce").map(u128::from_be_bytes))
            .collect::<Result<_, String>>()?;
        for e in list(get(c, "reconciled")) {
            let (keys, r) = pair(e);
            ledgers.reconciled.insert(
                asset_of(&keys[0])?,
                Reconciled {
                    at: UNPLACED,
                    cut: position_of(get(r, "cut"))?,
                    difference: signed_value(get(r, "difference")),
                    adjusted_since: *get(r, "adjusted_since") == Value::Bool(true),
                },
            );
        }
        Ok(())
    }

    /// U, I and O of section 4's equation, from what the ledgers hold: U the engine's accounts
    /// plus holds less debt, I the live dispositions that move money in, O the live outcomes,
    /// a house operation's gas but never its amount, and each live failed execution's gas.
    fn rebuild_sums(&mut self, engine: &Engine) -> Result<(), String> {
        let state = engine.state();
        let mut users: BTreeMap<Asset, i128> = BTreeMap::new();
        let add = |m: &mut BTreeMap<Asset, i128>, a: Asset, n: i128| -> Result<(), String> {
            let e = m.entry(a).or_insert(0);
            *e = e.checked_add(n).ok_or("a sum past 2^127")?;
            Ok(())
        };
        let signed = |n: u128| i128::try_from(n).map_err(|_e| "an amount past 2^127".to_owned());
        for account in state.accounts.values() {
            let f = account.funds;
            add(&mut users, Asset::Btc, signed(f.btc_available)?)?;
            add(&mut users, Asset::Btc, signed(f.btc_reserved)?)?;
            add(&mut users, Asset::Usdt, signed(f.usdt_available)?)?;
            add(&mut users, Asset::Usdt, signed(f.usdt_reserved)?)?;
        }
        for ((_, a), n) in &self.held {
            add(&mut users, *a, signed(*n)?)?;
        }
        for ((_, a), n) in &self.debt {
            add(&mut users, *a, signed(*n)?.saturating_neg())?;
        }
        let mut inflow = BTreeMap::new();
        for (identity, d) in &self.dispositions {
            let asset = match d.kind {
                Kind::Credited(_, a) | Kind::Suspense(_, a) | Kind::House(a) if d.live => a,
                Kind::Credited(..)
                | Kind::Suspense(..)
                | Kind::House(_)
                | Kind::Foreign
                | Kind::Quarantined(..) => continue,
            };
            add(
                &mut inflow,
                asset,
                signed(units(identity).ok_or("a disposition past 2^126")?)?,
            )?;
        }
        let mut outflow = BTreeMap::new();
        for (id, w) in &self.withdrawals {
            let coin = super::fee_coin(&w.rail).map_err(|e| e.to_string())?;
            for o in w
                .completions
                .iter()
                .chain(&w.paid_twice)
                .filter(|o| o.ended.is_none())
            {
                if !w.is_house_operation() {
                    add(&mut outflow, w.asset, signed(w.amount)?)?;
                }
                add(&mut outflow, coin, signed(o.network_fee)?)?;
            }
            for e in self
                .executions
                .get(id)
                .into_iter()
                .flatten()
                .filter(|e| e.ended.is_none())
            {
                add(&mut outflow, coin, signed(e.network_fee)?)?;
            }
            for f in w
                .failures
                .iter()
                .filter(|f| f.ended.is_none() && w.state != State::Ambiguous)
            {
                add(&mut outflow, coin, signed(f.network_fee)?)?;
            }
            for r in w
                .resolutions
                .iter()
                .filter(|r| !r.paid && r.ended.is_none())
            {
                add(&mut outflow, coin, signed(r.network_fee)?)?;
            }
        }
        self.users = users;
        self.inflow = inflow;
        self.outflow = outflow;
        Ok(())
    }
}
