//! Record format 2's custody state in snapshot encoding 4's JSON form (record format 2, section 6;
//! `check/snapshot_encoding_4.md`).

use std::collections::BTreeMap;

use fbx_core::AccountId;
use fbx_journal::{
    Asset, AttemptKind, BroadcastResult, Feed, Identity, Ledger, MarketLimits, ledger_id,
};

use super::{Kind, Ledgers, Outcome, State, Withdrawal};
use crate::encoding4::build::{amount, asset, block, hex, int, map, pairs, position, signed, text};
use crate::encoding4::{Value, order};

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
    serde_json::to_string(&m)
        .map(Value::Text)
        .map_err(|e| e.to_string())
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
        })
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

    fn addresses_value(&self) -> (Value, Value) {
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

    fn dispositions_value(&self) -> Built {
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

    fn withdrawals_value(&self) -> Result<(Value, Value), String> {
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

    fn reconciliation_value(&self) -> (Value, Value, Value, Value) {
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
