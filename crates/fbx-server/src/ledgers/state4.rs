//! Record format 2's custody state in snapshot encoding 4's JSON form (record format 2, section 6;
//! `check/snapshot_encoding_4.md`).

use std::collections::BTreeMap;

use fbx_core::AccountId;
use fbx_core::engine::Engine;
use fbx_journal::{
    Asset, AssetLimits, AttemptKind, Block, BroadcastResult, Custody, Feed, Generation, Identity,
    Ledger, Limits, MarketLimits, OperatorKey, Position, ProofAttempt, QuarantineReason, Rail,
    Spender, SuspenseReason, UtcMicros, ledger_id,
};

use super::{
    Attempt, Disposition, Failure, Kind, Ledgers, Outcome, Reconciled, State, Withdrawal, units,
};
use crate::encoding4::build::{amount, asset, block, hex, int, map, pairs, position, signed, text};
use crate::encoding4::{self, Value, get, list, number, order, pair, signed_value, text_str};

const ASSETS: [Asset; 4] = [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt];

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
        _ => String::new(),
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

fn settled(list: &[Outcome]) -> Result<Value, String> {
    let mut sorted: Vec<&Outcome> = list.iter().collect();
    sorted.sort_by_key(|o| (o.attempt, o.occurrence));
    sorted
        .into_iter()
        .map(|o| {
            Ok(map([
                ("attempt", int(o.attempt)),
                ("occurrence", int(o.occurrence)),
                ("txid", hex(&o.txid)),
                ("block", block(o.block)),
                ("network_fee", amount(o.network_fee)?),
                ("live", Value::Bool(o.ended.is_none())),
            ]))
        })
        .collect::<Result<_, String>>()
        .map(Value::Array)
}

fn withdrawal(w: &Withdrawal, client_id: u64) -> Result<Value, String> {
    let attempts = w
        .attempts
        .values()
        .map(|a| {
            Ok(map([
                ("kind", text(kind_text(a.kind))),
                ("tx", hex(&a.tx)),
                ("txid", hex(&a.txid)),
                ("network_fee", amount(a.network_fee)?),
                ("change", a.change.map_or(Value::Null, int)),
                ("expiry", a.expiry.map_or(Value::Null, |t| int(t.get()))),
                ("sent", Value::Bool(a.sent.is_some())),
            ]))
        })
        .collect::<Result<Vec<_>, String>>()?;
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
    let mut failures: Vec<_> = w.failures.iter().collect();
    failures.sort_by_key(|f| f.occurrence);
    let failures = failures
        .into_iter()
        .map(|f| {
            Ok(map([
                ("occurrence", int(f.occurrence)),
                ("live", Value::Bool(f.ended.is_none())),
                (
                    "proof",
                    Value::Array(
                        f.proof
                            .iter()
                            .map(|p| {
                                map([
                                    ("attempt", int(p.attempt)),
                                    (
                                        "spenders",
                                        Value::Array(
                                            p.spenders
                                                .iter()
                                                .map(|s| {
                                                    map([
                                                        ("block", block(s.block)),
                                                        ("txid", hex(&s.txid)),
                                                    ])
                                                })
                                                .collect(),
                                        ),
                                    ),
                                ])
                            })
                            .collect(),
                    ),
                ),
                ("network_fee", amount(f.network_fee)?),
            ]))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(map([
        ("account", account(w.account)),
        ("rail", text(&w.rail)),
        ("to", text(&w.to)),
        ("amount", amount(w.amount)?),
        ("fee", amount(w.held.saturating_sub(w.amount))?),
        ("client_id", int(client_id)),
        ("state", text(state_text(w.state))),
        ("attempts", Value::Array(attempts)),
        ("broadcasts", Value::Array(broadcasts)),
        ("completions", settled(&w.completions)?),
        ("paid_twice", settled(&w.paid_twice)?),
        ("failures", Value::Array(failures)),
    ]))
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

    pub(super) fn dispositions_value(&self) -> Built {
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
                    Ok((
                        vec![identity(i)?],
                        map([
                            ("occurrence", int(d.occurrence)),
                            ("kind", text(kind)),
                            ("account", holder),
                            ("asset", of),
                            ("block", block(d.block)),
                            ("live", Value::Bool(d.live)),
                            ("credited_to", d.credited_to.map_or(Value::Null, account)),
                        ]),
                    ))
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
                .map(|(id, w)| {
                    let client = client_of.get(id).copied().unwrap_or(0);
                    Ok((vec![int(*id)], withdrawal(w, client)?))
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

fn withdrawal_of(v: &Value) -> Result<Withdrawal, String> {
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
    for (n, a) in (1_u64..).zip(list(get(v, "attempts"))) {
        let expiry = get(a, "expiry");
        let change = get(a, "change");
        attempts.insert(
            n,
            Attempt {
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
            },
        );
    }
    let failures = list(get(v, "failures"))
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
        .collect::<Result<_, String>>()?;
    let amount = unsigned(get(v, "amount"))?;
    Ok(Withdrawal {
        account: account_of(get(v, "account"))?,
        client_id: u64_of(get(v, "client_id"))?,
        asset: super::rail_asset(&rail).ok_or("a withdrawal of no asset")?,
        rail,
        to: text_str(get(v, "to")).to_owned(),
        amount,
        held: amount
            .checked_add(unsigned(get(v, "fee"))?)
            .ok_or("a hold past 2^128")?,
        state: state_of(get(v, "state"))?,
        attempts,
        broadcasts,
        completions: outcomes_of(get(v, "completions"))?,
        paid_twice: outcomes_of(get(v, "paid_twice"))?,
        failures,
        reopenings: BTreeMap::new(),
    })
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

fn disposition_of(v: &Value) -> Result<Disposition, String> {
    let asset = || asset_of(get(v, "asset"));
    let kind = match text_str(get(v, "kind")) {
        "credited" => Kind::Credited(account_of(get(v, "account"))?, asset()?),
        "suspense" => Kind::Suspense(SuspenseReason::UnassignedAddress, asset()?),
        "house" => Kind::House(asset()?),
        "quarantined" => Kind::Quarantined(QuarantineReason::OverCeiling, asset()?),
        _ => Kind::Foreign,
    };
    let credited_to = get(v, "credited_to");
    Ok(Disposition {
        rail: String::new(),
        kind,
        occurrence: u64_of(get(v, "occurrence"))?,
        block: block_of(get(v, "block"))?,
        position: UNPLACED,
        live: *get(v, "live") == Value::Bool(true),
        credited_to: (*credited_to != Value::Null)
            .then(|| account_of(credited_to))
            .transpose()?,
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
        let limits = limits_of(get(v, "limits"), next)?;
        let terms = Custody::new(rails, operators)
            .and_then(|t| t.with_limits(limits))
            .map_err(|e| e.to_string())?;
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
        ledgers.restore_keys(c)?;
        ledgers.restore_key_map(get(v, "keys"))?;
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
    fn restore_keys(&mut self, c: &Value) -> Result<(), String> {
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
            let disposition = disposition_of(d)?;
            ledgers.dispositions.insert(identity, disposition);
        }
        for e in list(get(c, "withdrawals")) {
            let (keys, w) = pair(e);
            ledgers
                .withdrawals
                .insert(u64_of(&keys[0])?, withdrawal_of(w)?);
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
    /// plus holds less debt, I the live dispositions that move money in, O the live outcomes.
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
                _ => continue,
            };
            add(
                &mut inflow,
                asset,
                signed(units(identity).ok_or("a disposition past 2^126")?)?,
            )?;
        }
        let mut outflow = BTreeMap::new();
        for w in self.withdrawals.values() {
            let coin = super::fee_coin(&w.rail).map_err(|e| e.to_string())?;
            for o in w
                .completions
                .iter()
                .chain(&w.paid_twice)
                .filter(|o| o.ended.is_none())
            {
                add(&mut outflow, w.asset, signed(w.amount)?)?;
                add(&mut outflow, coin, signed(o.network_fee)?)?;
            }
            for f in w.failures.iter().filter(|f| f.ended.is_none()) {
                add(&mut outflow, coin, signed(f.network_fee)?)?;
            }
        }
        self.users = users;
        self.inflow = inflow;
        self.outflow = outflow;
        Ok(())
    }
}
