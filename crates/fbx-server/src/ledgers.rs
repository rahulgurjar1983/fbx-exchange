use std::collections::{BTreeMap, BTreeSet};

use fbx_core::engine::Engine;
use fbx_journal::{AdjustReason, Asset, Credit, Custody, CustodyEvent, ledger_of};

use crate::error::WriterError;

const ASSETS: [Asset; 4] = [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt];

/// What record format 2 adds to the writer's state (sections 3 and 4): the generation's custody
/// terms, each asset's house, the users' holdings per asset, and the two sides of the
/// conservation equation that no balance shows: the baseline B and the adjustments J.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ledgers {
    terms: Custody,
    house: BTreeMap<Asset, i128>,
    users: BTreeMap<Asset, i128>,
    baseline: BTreeMap<Asset, i128>,
    adjusted: BTreeMap<Asset, i128>,
    nonces: BTreeSet<u128>,
}

fn add(a: i128, b: i128) -> Result<i128, WriterError> {
    a.checked_add(b)
        .ok_or_else(|| WriterError::unexpected("an amount out of range"))
}

fn signed(n: u128) -> Result<i128, WriterError> {
    i128::try_from(n).map_err(WriterError::unexpected)
}

impl Ledgers {
    /// Starts format 2 on the engine as it stands: the houses empty, and B each asset's user
    /// holdings and fee account, the money record format 1 made (section 4, the term B).
    ///
    /// Refused while an account holds one of section 3's ledger ids, which format 1 never
    /// reserved, or a holding beyond 2^64 - 1, which format 2's amounts cannot carry (Open item
    /// 8).
    pub(crate) fn start(terms: Custody, engine: &Engine) -> Result<Self, WriterError> {
        let state = engine.state();
        if let Some(account) = state.accounts.keys().find(|a| ledger_of(**a).is_some()) {
            return Err(WriterError::refused(format!(
                "account {:032x} holds a ledger id",
                account.get()
            )));
        }
        let mut users: BTreeMap<Asset, i128> = ASSETS.iter().map(|a| (*a, 0)).collect();
        for (id, account) in &state.accounts {
            let f = account.funds;
            if [f.usdt_available, f.usdt_reserved]
                .iter()
                .any(|n| *n > u128::from(u64::MAX))
            {
                return Err(WriterError::refused(format!(
                    "account {:032x} holds more USDT than record format 2 can write (2^64 - 1)",
                    id.get()
                )));
            }
            for (asset, held) in [
                (
                    Asset::Btc,
                    u128::from(f.btc_available).saturating_add(u128::from(f.btc_reserved)),
                ),
                (
                    Asset::Usdt,
                    f.usdt_available.saturating_add(f.usdt_reserved),
                ),
            ] {
                let total = users.entry(asset).or_insert(0);
                *total = add(*total, signed(held)?)?;
            }
        }
        let mut baseline = users.clone();
        let fees = baseline.entry(Asset::Usdt).or_insert(0);
        *fees = add(*fees, signed(state.fee_account)?)?;
        Ok(Self {
            terms,
            house: ASSETS.iter().map(|a| (*a, 0)).collect(),
            users,
            baseline,
            adjusted: ASSETS.iter().map(|a| (*a, 0)).collect(),
            nonces: BTreeSet::new(),
        })
    }

    /// The asset's house.
    pub(crate) fn house(&self, asset: Asset) -> i128 {
        self.house.get(&asset).copied().unwrap_or(0)
    }

    /// Whether the houses cover every credit.
    pub(crate) fn covers(&self, credits: &[Credit]) -> bool {
        credits
            .iter()
            .all(|c| self.house(c.asset) >= i128::from(c.amount))
    }

    /// Takes the credits from the houses.
    pub(crate) fn draw(&mut self, credits: &[Credit]) -> Result<(), WriterError> {
        for c in credits {
            let house = self.house.entry(c.asset).or_insert(0);
            *house = add(*house, i128::from(c.amount).saturating_neg())?;
        }
        Ok(())
    }

    /// Notes a change in the users' holdings of `asset`, from the balance records written.
    pub(crate) fn moved(&mut self, asset: Asset, by: i128) -> Result<(), WriterError> {
        let total = self.users.entry(asset).or_insert(0);
        *total = add(*total, by)?;
        Ok(())
    }

    /// Checks a `house_adjusted` against section 4 and the generation's terms, then moves the
    /// house by its amount. Nothing changes on a refusal.
    pub(crate) fn adjust(&mut self, event: &CustodyEvent) -> Result<Asset, WriterError> {
        let CustodyEvent::HouseAdjusted {
            asset,
            amount,
            reason,
            nonce,
            ..
        } = event
        else {
            return Err(WriterError::refused("not a house_adjusted"));
        };
        event
            .verify_operators(self.terms.operators())
            .map_err(WriterError::refused)?;
        if self.nonces.contains(nonce) {
            return Err(WriterError::refused("a house_adjusted nonce used before"));
        }
        let allowed = match reason {
            AdjustReason::Loss => *amount < 0,
            AdjustReason::Gain => *amount > 0,
            AdjustReason::Seed => *amount > 0 && self.terms.rails().is_empty(),
        };
        if !allowed || amount.unsigned_abs() > u128::from(u64::MAX) {
            return Err(WriterError::refused(
                "a loss is negative, a gain positive, and a seed positive and only without rails",
            ));
        }
        let house = add(self.house(*asset), *amount)?;
        let adjusted = add(self.adjusted.get(asset).copied().unwrap_or(0), *amount)?;
        self.house.insert(*asset, house);
        self.adjusted.insert(*asset, adjusted);
        self.nonces.insert(*nonce);
        Ok(*asset)
    }

    /// Checks section 4's equation for every asset: U + S + H + F = B + I - O + J. No custody
    /// record moves money in or out yet, so S, I and O are 0.
    pub(crate) fn conserved(&self, fees: u128) -> Result<(), WriterError> {
        for asset in ASSETS {
            let fee = if asset == Asset::Usdt {
                signed(fees)?
            } else {
                0
            };
            let held = add(
                add(
                    self.users.get(&asset).copied().unwrap_or(0),
                    self.house(asset),
                )?,
                fee,
            )?;
            let owed = add(
                self.baseline.get(&asset).copied().unwrap_or(0),
                self.adjusted.get(&asset).copied().unwrap_or(0),
            )?;
            if held != owed {
                return Err(WriterError::unexpected(format!(
                    "{asset:?} is not conserved: users, house and fees hold {held}, B + J is {owed}"
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use fbx_core::AccountId;
    use fbx_core::engine::{BTC_FAUCET_SATS, EngineConfig};
    use fbx_journal::{OperatorKey, Rail};

    use super::*;

    fn terms() -> Custody {
        Custody::new(
            Vec::<Rail>::new(),
            [
                OperatorKey::from_bytes([1; 32]),
                OperatorKey::from_bytes([2; 32]),
            ],
        )
        .expect("terms")
    }

    fn started() -> (Engine, Ledgers) {
        let mut engine = Engine::new(EngineConfig::spec1());
        engine
            .open_account(AccountId::new(7), fbx_core::Seq::new(1))
            .expect("open");
        engine.faucet(AccountId::new(7), 0).expect("faucet");
        let ledgers = Ledgers::start(terms(), &engine).expect("start");
        (engine, ledgers)
    }

    #[test]
    fn the_baseline_is_format_1_money_so_the_upgrade_conserves() {
        let (engine, ledgers) = started();
        ledgers
            .conserved(engine.fee_account())
            .expect("format 1's faucet money is the baseline");
    }

    #[test]
    fn a_satoshi_more_or_less_than_b_plus_j_is_not_conserved() {
        let (engine, mut ledgers) = started();
        for by in [1, -1] {
            let mut off = ledgers.clone();
            off.moved(Asset::Btc, by).expect("in range");
            off.conserved(engine.fee_account())
                .expect_err("one satoshi off");
        }
        let credit = [Credit {
            asset: Asset::Btc,
            amount: BTC_FAUCET_SATS,
        }];
        ledgers.draw(&credit).expect("in range");
        ledgers
            .conserved(engine.fee_account())
            .expect_err("a house drawn without a user credited");
        ledgers
            .moved(Asset::Btc, i128::from(BTC_FAUCET_SATS))
            .expect("in range");
        ledgers
            .conserved(engine.fee_account())
            .expect("the house's draw is the user's credit");
    }

    #[test]
    fn a_holding_beyond_2_64_stops_format_2_from_starting() {
        let (engine, _) = started();
        for reserved in [false, true] {
            let mut state = engine.state();
            let funds = &mut state
                .accounts
                .get_mut(&AccountId::new(7))
                .expect("the account")
                .funds;
            let beyond = u128::from(u64::MAX).saturating_add(1);
            if reserved {
                funds.usdt_reserved = beyond;
            } else {
                funds.usdt_available = beyond;
            }
            let big = Engine::from_state(EngineConfig::spec1(), state);
            let refused =
                Ledgers::start(terms(), &big).expect_err("a holding format 2 cannot write");
            assert!(refused.is_refused(), "reserved {reserved}: {refused:?}");
        }
    }

    #[test]
    fn an_account_holding_a_ledger_id_stops_format_2_from_starting() {
        let mut engine = Engine::new(EngineConfig::spec1());
        let house = fbx_journal::ledger_id(fbx_journal::Ledger::House, Asset::Btc);
        engine
            .open_account(house, fbx_core::Seq::new(1))
            .expect("format 1 takes any id");
        let refused = Ledgers::start(terms(), &engine).expect_err("a ledger id in use");
        assert!(refused.is_refused(), "{refused:?}");
    }
}
