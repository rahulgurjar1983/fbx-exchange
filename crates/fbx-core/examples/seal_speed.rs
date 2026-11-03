use std::collections::BTreeMap;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use fbx_core::{
    AccountId, Batch, BatchId, Collar, Lots, Order, OrderId, Outcome, Price, Rotation, Seq, Side,
    clear,
};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;

const SEALS: u64 = 1_200;
const OPEN: usize = 10_000;
const MAKERS: u128 = 150;
const ACCOUNTS: u128 = 200;
const NEW_PER_SEAL: u64 = 500;
const CANCELS_PER_SEAL: usize = 250;
const TAKER_SHARE: f64 = 0.5;
const MID: u64 = 6_000_000;
const LIMIT: Duration = Duration::from_millis(10);

#[derive(Default)]
struct Quotes {
    buys: BTreeMap<Price, u32>,
    sells: BTreeMap<Price, u32>,
}

impl Quotes {
    fn side(&mut self, side: Side) -> &mut BTreeMap<Price, u32> {
        match side {
            Side::Buy => &mut self.buys,
            Side::Sell => &mut self.sells,
        }
    }

    fn crosses(&self, side: Side, price: Price) -> bool {
        match side {
            Side::Buy => self.sells.keys().next().is_some_and(|sell| *sell <= price),
            Side::Sell => self
                .buys
                .keys()
                .next_back()
                .is_some_and(|buy| *buy >= price),
        }
    }
}

struct Market {
    rng: ChaCha8Rng,
    book: Vec<Order>,
    quotes: BTreeMap<AccountId, Quotes>,
    next: u64,
}

impl Market {
    fn add(&mut self, o: Order) {
        *self
            .quotes
            .entry(o.account)
            .or_default()
            .side(o.side)
            .entry(o.price)
            .or_insert(0) += 1;
        self.book.push(o);
    }

    fn forget(&mut self, o: &Order) {
        let level = self.quotes.entry(o.account).or_default().side(o.side);
        let count = level.get_mut(&o.price).expect("a tracked quote");
        *count -= 1;
        if *count == 0 {
            level.remove(&o.price);
        }
    }

    fn new_order(&mut self, batch: u64, taker: bool) -> Order {
        let side = if self.rng.random_bool(0.5) {
            Side::Buy
        } else {
            Side::Sell
        };
        let price = if taker {
            let offset = self.rng.random_range(0..=15);
            match side {
                Side::Buy => MID + offset,
                Side::Sell => MID - offset,
            }
        } else {
            let offset = self.rng.random_range(1..=200);
            match side {
                Side::Buy => MID - offset,
                Side::Sell => MID + offset,
            }
        };
        let price = Price::new(price);
        let account = loop {
            let account = AccountId::new(if taker {
                self.rng.random_range(MAKERS..ACCOUNTS)
            } else {
                self.rng.random_range(0..MAKERS)
            });
            if !self
                .quotes
                .get(&account)
                .is_some_and(|q| q.crosses(side, price))
            {
                break account;
            }
        };
        let id = self.next;
        self.next += 1;
        Order {
            id: OrderId::new(u128::from(id)),
            account,
            side,
            price,
            lots: Lots::new(self.rng.random_range(1..=100)),
            batch: BatchId::new(batch),
            seq: Seq::new(id),
        }
    }
}

fn percentile(sorted: &[Duration], per_mille: usize) -> Duration {
    sorted[(sorted.len() * per_mille).div_ceil(1000).saturating_sub(1)]
}

fn main() -> ExitCode {
    let mut market = Market {
        rng: ChaCha8Rng::seed_from_u64(500),
        book: Vec::new(),
        quotes: BTreeMap::new(),
        next: 0,
    };
    for _ in 0..OPEN {
        let o = market.new_order(0, false);
        market.add(o);
    }
    let mut rotation = Rotation::new();
    for a in 0..ACCOUNTS {
        rotation.open(AccountId::new(a), BatchId::new(0));
    }
    let (mut times, mut shares, mut sizes) = (Vec::new(), Vec::new(), Vec::new());
    for seal in 1..=SEALS {
        for _ in 0..CANCELS_PER_SEAL {
            let index = market.rng.random_range(0..market.book.len());
            let gone = market.book.swap_remove(index);
            market.forget(&gone);
        }
        for _ in 0..NEW_PER_SEAL {
            let taker = market.rng.random_bool(TAKER_SHARE);
            let o = market.new_order(seal, taker);
            market.add(o);
        }
        sizes.push(market.book.len());
        let batch = Batch {
            orders: &market.book,
            current: BatchId::new(seal),
            reference: Some(Price::new(MID)),
            rotation: &rotation,
            collar: Collar::TEN_PERCENT,
        };
        let started = Instant::now();
        let outcome = clear(&batch).expect("the workload is a valid batch");
        times.push(started.elapsed());
        let Outcome::Clear(c) = outcome else {
            shares.push(0);
            continue;
        };
        shares.push(c.fills.len() * 1000 / market.book.len());
        rotation.record_winners(&c.tie_winners, BatchId::new(seal));
        let mut kept = Vec::with_capacity(market.book.len());
        for mut o in std::mem::take(&mut market.book) {
            let left = o.lots.get() - c.fill(o.id).get();
            if left == 0 {
                market.forget(&o);
            } else {
                o.lots = Lots::new(left);
                kept.push(o);
            }
        }
        market.book = kept;
    }
    times.sort();
    let in_band = shares.iter().filter(|&&s| (20..=100).contains(&s)).count();
    let (smallest, largest) = (
        sizes.iter().min().copied().unwrap_or(0),
        sizes.iter().max().copied().unwrap_or(0),
    );
    let p99 = percentile(&times, 990);
    println!(
        "seals {} | core compute p50 {:?} p99 {:?} p99.9 {:?} max {:?} | open orders at the seal {smallest}..{largest} | batches filling 2-10% of open orders: {in_band} of {}",
        times.len(),
        percentile(&times, 500),
        p99,
        percentile(&times, 999),
        times.last().copied().unwrap_or_default(),
        shares.len(),
    );
    let mut failed = false;
    if p99 > LIMIT {
        println!("FAIL: p99 core compute {p99:?} is over {LIMIT:?}");
        failed = true;
    }
    if in_band != shares.len() {
        println!("FAIL: every batch must fill 2-10% of open orders");
        failed = true;
    }
    if smallest < OPEN * 9 / 10 || largest > OPEN * 11 / 10 {
        println!("FAIL: open orders must stay within 10% of {OPEN}");
        failed = true;
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
