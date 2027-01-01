//! Journal-side measurement of execution profit for identifiable two-party batches.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::league_activity::WeekActivity;

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Execution {
    orders: HashMap<u64, Order>,
    seal: Option<(u64, Option<u64>)>,
    previous_seal: u64,
    latest_seal: u64,
    activity: Option<WeekActivity>,
    batch: Option<Batch>,
    accounts: HashMap<String, Profit>,
    groups: HashMap<String, Profit>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Order {
    buy: bool,
    lots: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct Batch {
    reference: i128,
    hour: i64,
    complete: bool,
    filled: HashMap<String, Filled>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Filled {
    sides: u8,
    gain: i128,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Profit {
    all: Gains,
    hours: BTreeMap<i64, Gains>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Gains {
    total: i128,
    partners: HashMap<String, i128>,
}

impl Gains {
    fn add(&mut self, gain: i128, partner: Option<&str>) {
        self.total = self.total.saturating_add(gain);
        if let Some(partner) = partner {
            let amount = self.partners.entry(partner.to_owned()).or_default();
            *amount = amount.saturating_add(gain);
        }
    }
}

impl Profit {
    fn add(&mut self, hour: i64, gain: i128, partner: Option<&str>) {
        if gain == 0 {
            return;
        }
        self.all.add(gain, partner);
        self.hours.entry(hour).or_default().add(gain, partner);
        let oldest = hour.saturating_sub(super::leaderboard::KEEP);
        while self
            .hours
            .first_key_value()
            .is_some_and(|(&h, _)| h < oldest)
        {
            self.hours.pop_first();
        }
    }

    fn excluded(&self, cut: Option<i64>, share: i128) -> i128 {
        let Some(cut) = cut else {
            return exclude(self.all.total, self.all.partners.values(), share);
        };
        let mut window = Gains::default();
        for (_, gain) in self.hours.range(cut..) {
            window.total = window.total.saturating_add(gain.total);
            for (name, value) in &gain.partners {
                let amount = window.partners.entry(name.clone()).or_default();
                *amount = amount.saturating_add(*value);
            }
        }
        exclude(window.total, window.partners.values(), share)
    }
}

fn exclude<'a>(total: i128, partners: impl Iterator<Item = &'a i128>, share: i128) -> i128 {
    partners
        .copied()
        .filter(|&amount| amount.saturating_mul(10_000) > total.saturating_mul(share))
        .fold(0, i128::saturating_add)
}

impl Execution {
    pub(super) fn archive_weeks(&mut self) {
        self.activity.get_or_insert_with(WeekActivity::default);
    }

    pub(super) fn take_week(&mut self, links: &HashMap<String, String>) -> WeekActivity {
        self.finish(links);
        self.activity
            .as_mut()
            .map_or_else(WeekActivity::default, std::mem::take)
    }

    pub(super) fn fold(
        &mut self,
        kind: &str,
        record: &Value,
        hour: i64,
        links: &HashMap<String, String>,
    ) {
        if kind != "fill" {
            self.finish(links);
        }
        let body = &record["body"];
        let seq = record["seq"].as_u64();
        let order = body["order"].as_u64();
        if matches!(kind, "order_accepted" | "order_replaced")
            && let Some((activity, account)) =
                self.activity.as_mut().zip(record["account"].as_str())
        {
            activity.order(account);
        }
        match kind {
            "seal" => {
                self.seal = seq.map(|seq| (seq, body["reference"].as_u64()));
                self.previous_seal = self.latest_seal;
                self.latest_seal = seq.unwrap_or(self.latest_seal);
            }
            "outcome" => {
                if let Some((seq, reference)) = self.seal.take()
                    && body["batch_seq"].as_u64() == Some(seq)
                {
                    if let Some(activity) = &mut self.activity {
                        activity.outcome(seq, reference, body);
                    }
                    self.batch = reference.map(|reference| Batch {
                        reference: i128::from(reference),
                        hour,
                        complete: true,
                        filled: HashMap::new(),
                    });
                }
            }
            "order_accepted" => {
                if let (Some(seq), Some(side)) = (seq, body["side"].as_str()) {
                    self.orders.insert(
                        seq,
                        Order {
                            buy: side == "buy",
                            lots: body["lots"].as_u64().unwrap_or(u64::MAX),
                        },
                    );
                }
            }
            "order_replaced" => {
                if let (Some(seq), Some(old)) = (seq, order.and_then(|id| self.orders.remove(&id)))
                {
                    self.orders.insert(
                        seq,
                        Order {
                            lots: body["lots"].as_u64().unwrap_or(old.lots),
                            ..old
                        },
                    );
                }
            }
            "order_modified" => {
                if let Some(order) = order.and_then(|id| self.orders.get_mut(&id))
                    && let Some(lots) = body["lots"].as_u64()
                {
                    order.lots = lots;
                }
            }
            "order_cancelled" | "order_expired" => {
                if let Some(order) = order {
                    self.orders.remove(&order);
                }
            }
            "cancel_all" => {
                if let Some(orders) = body["cancelled"].as_array() {
                    for order in orders.iter().filter_map(Value::as_u64) {
                        self.orders.remove(&order);
                    }
                }
            }
            "fill" => self.fill(record),
            _ => {}
        }
    }

    fn fill(&mut self, record: &Value) {
        let body = &record["body"];
        let Some((id, lots)) = body["order"].as_u64().zip(body["lots"].as_u64()) else {
            return;
        };
        let order = self.orders.get_mut(&id).map(|order| {
            order.lots = order.lots.saturating_sub(lots);
            *order
        });
        if order.is_some_and(|order| order.lots == 0) {
            self.orders.remove(&id);
        }
        let filled = record["account"].as_str().zip(order);
        if let Some(activity) = &mut self.activity {
            activity.saw_fill();
            if let Some((account, order)) = filled {
                activity.fill(account, order.buy, id < self.previous_seal, lots);
            }
        }
        let Some(batch) = &mut self.batch else { return };
        let Some((account, order)) = filled else {
            batch.complete = false;
            return;
        };
        let Some(price) = body["price"].as_u64().map(i128::from) else {
            batch.complete = false;
            return;
        };
        let filled = batch.filled.entry(account.to_owned()).or_default();
        let margin = if order.buy {
            batch.reference.saturating_sub(price)
        } else {
            price.saturating_sub(batch.reference)
        };
        filled.sides |= if order.buy { 1 } else { 2 };
        filled.gain = filled
            .gain
            .saturating_add(margin.max(0).saturating_mul(i128::from(lots)));
    }

    fn finish(&mut self, links: &HashMap<String, String>) {
        if let Some(activity) = &mut self.activity {
            activity.finish();
        }
        let Some(batch) = self.batch.take() else {
            return;
        };
        let pair = if batch.complete && batch.filled.len() == 2 {
            let mut iter = batch.filled.iter();
            match (iter.next(), iter.next()) {
                (Some((left, a)), Some((right, b)))
                    if a.sides | b.sides == 3
                        && a.sides != b.sides
                        && a.sides != 3
                        && b.sides != 3 =>
                {
                    Some((left.as_str(), right.as_str()))
                }
                _ => None,
            }
        } else {
            None
        };
        for (account, fill) in &batch.filled {
            let partner = pair.map(|(left, right)| if left == account { right } else { left });
            let partner_group = partner.map(|other| links.get(other).map_or(other, String::as_str));
            let owner = links.get(account);
            self.accounts.entry(account.clone()).or_default().add(
                batch.hour,
                fill.gain,
                partner_group,
            );
            if let Some(group) = owner.filter(|group| partner_group != Some(group.as_str())) {
                self.groups.entry(group.clone()).or_default().add(
                    batch.hour,
                    fill.gain,
                    partner_group,
                );
            }
        }
    }

    pub(super) fn excluded(
        &self,
        account: &str,
        group: bool,
        cut: Option<i64>,
        share: i128,
    ) -> i128 {
        let entries = if group { &self.groups } else { &self.accounts };
        entries
            .get(account)
            .map_or(0, |profit| profit.excluded(cut, share))
    }
}
