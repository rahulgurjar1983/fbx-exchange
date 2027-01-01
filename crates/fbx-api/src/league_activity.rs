use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::leaderboard::fixed;

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct WeekActivity {
    accounts: HashMap<String, Activity>,
    market: Market,
    clearing: Option<Clear>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Activity {
    orders: u64,
    aggressor: u64,
    resting: u64,
    lots: u128,
    value: u128,
    references: u128,
    referenced_lots: u128,
    best: Option<BatchSide>,
    worst: Option<BatchSide>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Market {
    batches: u64,
    volume: u128,
    largest: Option<Trade>,
    widest: Option<Trade>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Clear {
    trade: Trade,
    seen_fill: bool,
    accounts: HashMap<String, [u64; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Trade {
    generation: String,
    seq: u64,
    lots: u64,
    price: u64,
    reference: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BatchSide {
    trade: Trade,
    buy: bool,
    gain: i128,
}

impl Trade {
    fn json(&self) -> Value {
        json!({
            "batch": {"gen":self.generation, "seq":self.seq},
            "lots":self.lots, "price":fixed(i128::from(self.price), 2),
            "reference":self.reference.map(|price| fixed(i128::from(price), 2)),
        })
    }
}

impl BatchSide {
    fn json(&self) -> Value {
        let mut shown = self.trade.json();
        shown["side"] = json!(if self.buy { "buy" } else { "sell" });
        shown
    }

    fn tie(&self) -> (u64, bool) {
        (self.trade.seq, !self.buy)
    }
}

impl Activity {
    fn batch(&mut self, trade: &Trade, buy: bool, lots: u64) {
        let Some(reference) = trade.reference else {
            return;
        };
        let margin = if buy {
            i128::from(reference).saturating_sub(i128::from(trade.price))
        } else {
            i128::from(trade.price).saturating_sub(i128::from(reference))
        };
        let mut side = BatchSide {
            trade: trade.clone(),
            buy,
            gain: margin.saturating_mul(i128::from(lots)),
        };
        side.trade.lots = lots;
        if self.best.as_ref().is_none_or(|best| {
            side.gain > best.gain || (side.gain == best.gain && side.tie() < best.tie())
        }) {
            self.best = Some(side.clone());
        }
        if self.worst.as_ref().is_none_or(|worst| {
            side.gain < worst.gain || (side.gain == worst.gain && side.tie() < worst.tie())
        }) {
            self.worst = Some(side);
        }
    }

    fn json(&self) -> Value {
        let fills = u128::from(self.aggressor).saturating_add(u128::from(self.resting));
        let share = |n: u64| {
            let n = u128::from(n).saturating_mul(10_000);
            n.checked_div(fills)
                .map(|bp| fixed(i128::try_from(bp).unwrap_or_default(), 2))
        };
        let average = |total: u128, lots: u128| {
            total
                .checked_div(lots)
                .map(|price| fixed(i128::try_from(price).unwrap_or(i128::MAX), 2))
        };
        json!({
            "order_count":self.orders,
            "aggressor_percent":share(self.aggressor), "resting_percent":share(self.resting),
            "average_price":average(self.value, self.lots),
            "average_reference":average(self.references, self.referenced_lots),
            "best_batch":self.best.as_ref().map(BatchSide::json),
            "worst_batch":self.worst.as_ref().map(BatchSide::json),
        })
    }
}

impl WeekActivity {
    pub(crate) fn order(&mut self, account: &str) {
        let account = self.accounts.entry(account.to_owned()).or_default();
        account.orders = account.orders.saturating_add(1);
    }

    pub(crate) fn outcome(&mut self, seq: u64, reference: Option<u64>, body: &Value) {
        self.clearing = (|| {
            let generation = body["batch_gen"].as_str()?.to_owned();
            let price = body["price"].as_u64()?;
            let lots = body["volume"].as_str()?.parse().ok()?;
            Some(Clear {
                trade: Trade {
                    generation,
                    seq,
                    lots,
                    price,
                    reference,
                },
                seen_fill: false,
                accounts: HashMap::new(),
            })
        })();
    }

    pub(crate) fn saw_fill(&mut self) {
        if let Some(clear) = &mut self.clearing {
            clear.seen_fill = true;
        }
    }

    pub(crate) fn fill(&mut self, account: &str, buy: bool, resting: bool, lots: u64) {
        let Some(clear) = &mut self.clearing else {
            return;
        };
        let size = u128::from(lots);
        let account_total = self.accounts.entry(account.to_owned()).or_default();
        let count = if resting {
            &mut account_total.resting
        } else {
            &mut account_total.aggressor
        };
        *count = count.saturating_add(1);
        account_total.lots = account_total.lots.saturating_add(size);
        account_total.value = account_total
            .value
            .saturating_add(size.saturating_mul(u128::from(clear.trade.price)));
        if let Some(reference) = clear.trade.reference {
            account_total.references = account_total
                .references
                .saturating_add(size.saturating_mul(u128::from(reference)));
            account_total.referenced_lots = account_total.referenced_lots.saturating_add(size);
        }
        let size = &mut clear.accounts.entry(account.to_owned()).or_default()[usize::from(!buy)];
        *size = size.saturating_add(lots);
    }

    pub(crate) fn finish(&mut self) {
        let Some(clear) = self.clearing.take().filter(|clear| clear.seen_fill) else {
            return;
        };
        for (account, [buy, sell]) in clear.accounts {
            if let Some(activity) = self.accounts.get_mut(&account) {
                if buy > 0 {
                    activity.batch(&clear.trade, true, buy);
                }
                if sell > 0 {
                    activity.batch(&clear.trade, false, sell);
                }
            }
        }
        let trade = clear.trade;
        let market = &mut self.market;
        market.batches = market.batches.saturating_add(1);
        market.volume = market
            .volume
            .saturating_add(u128::from(trade.lots).saturating_mul(u128::from(trade.price)));
        if market
            .largest
            .as_ref()
            .is_none_or(|largest| trade.lots > largest.lots)
        {
            market.largest = Some(trade.clone());
        }
        if let Some(reference) = trade.reference
            && market
                .widest
                .as_ref()
                .and_then(|widest| widest.reference.map(|base| widest.price.abs_diff(base)))
                .is_none_or(|widest| trade.price.abs_diff(reference) > widest)
        {
            market.widest = Some(trade);
        }
    }

    pub(crate) fn detail(&self, account: &str) -> Value {
        self.accounts
            .get(account)
            .map_or_else(|| Activity::default().json(), Activity::json)
    }

    pub(crate) fn house_only<'a>(&self, house: impl Iterator<Item = &'a str>) -> bool {
        let house_value = house
            .filter_map(|id| self.accounts.get(id))
            .map(|activity| activity.value)
            .fold(0, u128::saturating_add);
        self.market.batches > 0 && self.market.volume.checked_mul(2) == Some(house_value)
    }

    pub(crate) fn market(&self) -> Value {
        json!({
            "batches":self.market.batches,
            "volume":fixed(i128::try_from(self.market.volume).unwrap_or(i128::MAX), 6),
            "largest_batch":self.market.largest.as_ref().map(Trade::json),
            "widest_move":self.market.widest.as_ref().map(Trade::json)
        })
    }
}
