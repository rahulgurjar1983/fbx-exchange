use std::process::ExitCode;
use std::time::{Duration, Instant};

use fbx_core::{
    AccountId, Batch, BatchId, Collar, Lots, Order, OrderId, Outcome, Price, Rotation, Seq, Side,
    clear,
};
use rand::seq::IndexedRandom;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;

const SEALS: u64 = 1_200;
const OPEN: u64 = 10_000;
const ACCOUNTS: u128 = 200;
const NEW_PER_SEAL: u64 = 500;
const CANCELS_PER_SEAL: usize = 250;
const MID: u64 = 6_000_000;
const LIMIT: Duration = Duration::from_millis(10);

struct Market {
    rng: ChaCha8Rng,
    book: Vec<Order>,
    next: u64,
}

impl Market {
    fn order(&mut self, batch: u64, aggressive: bool) -> Order {
        let side = if self.rng.random_bool(0.5) {
            Side::Buy
        } else {
            Side::Sell
        };
        let offset = if aggressive {
            self.rng.random_range(0..=15)
        } else {
            self.rng.random_range(1..=200)
        };
        let price = match (side, aggressive) {
            (Side::Buy, false) | (Side::Sell, true) => MID - offset,
            (Side::Sell, false) | (Side::Buy, true) => MID + offset,
        };
        let id = self.next;
        self.next += 1;
        Order {
            id: OrderId::new(u128::from(id)),
            account: AccountId::new(self.rng.random_range(0..ACCOUNTS)),
            side,
            price: Price::new(price),
            lots: Lots::new(self.rng.random_range(1..=100)),
            batch: BatchId::new(batch),
            seq: Seq::new(id),
        }
    }
}

fn percentile(sorted: &[Duration], pct: usize) -> Duration {
    let index = (sorted.len() * pct).div_ceil(100).saturating_sub(1);
    sorted[index]
}

fn main() -> ExitCode {
    let mut market = Market {
        rng: ChaCha8Rng::seed_from_u64(500),
        book: Vec::new(),
        next: 0,
    };
    for _ in 0..OPEN {
        let o = market.order(0, false);
        market.book.push(o);
    }
    let mut rotation = Rotation::new();
    for a in 0..ACCOUNTS {
        rotation.open(AccountId::new(a), BatchId::new(0));
    }
    let mut times = Vec::new();
    let mut shares = Vec::new();
    for seal in 1..=SEALS {
        for _ in 0..CANCELS_PER_SEAL {
            let index = market.rng.random_range(0..market.book.len());
            market.book.swap_remove(index);
        }
        for _ in 0..NEW_PER_SEAL {
            let aggressive = market.rng.random_bool(0.6);
            let o = market.order(seal, aggressive);
            market.book.push(o);
        }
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
        let filled = c.fills.len();
        shares.push(filled * 1000 / market.book.len());
        rotation.record_winners(&c.tie_winners, BatchId::new(seal));
        market.book.retain_mut(|o| {
            let left = o.lots.get() - c.fill(o.id).get();
            o.lots = Lots::new(left);
            left > 0
        });
        let refill = usize::try_from(OPEN)
            .expect("small")
            .saturating_sub(market.book.len());
        for _ in 0..refill {
            let o = market.order(seal, false);
            market.book.push(o);
        }
    }
    times.sort();
    let in_band = shares.iter().filter(|&&s| (20..=100).contains(&s)).count();
    let p99 = percentile(&times, 99);
    println!(
        "seals {} | core compute p50 {:?} p99 {:?} p99.9 {:?} max {:?} | batches filling 2-10% of open orders: {} of {} | sample fill shares (per mille): {:?}",
        times.len(),
        percentile(&times, 50),
        p99,
        times[(times.len() * 999).div_ceil(1000) - 1],
        times.last().copied().unwrap_or_default(),
        in_band,
        shares.len(),
        shares
            .choose_multiple(&mut market.rng, 8)
            .collect::<Vec<_>>(),
    );
    if p99 > LIMIT {
        println!("FAIL: p99 core compute {p99:?} is over {LIMIT:?}");
        return ExitCode::FAILURE;
    }
    if in_band != shares.len() {
        println!("FAIL: the workload must fill 2-10% of open orders in every batch");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
