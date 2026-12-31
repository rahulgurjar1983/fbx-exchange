use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use crate::engine::Reject;
use crate::{AccountId, Side};

/// An account's balances, in micro-USDT and satoshis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Funds {
    /// Free USDT.
    pub usdt_available: u128,
    /// USDT held in trading reserves.
    pub usdt_reserved: u128,
    /// Free BTC, in satoshis.
    pub btc_available: u128,
    /// BTC held in trading reserves, in satoshis.
    pub btc_reserved: u128,
}

#[derive(Debug, Clone, Copy)]
/// An asset held in the common trading ledger.
pub enum Asset {
    /// Satoshis.
    Btc,
    /// Micro-USDT.
    Usdt,
}

impl Asset {
    const fn balances(self, funds: &mut Funds) -> (&mut u128, &mut u128) {
        match self {
            Self::Btc => (&mut funds.btc_available, &mut funds.btc_reserved),
            Self::Usdt => (&mut funds.usdt_available, &mut funds.usdt_reserved),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LedgerAccount {
    pub(crate) funds: Funds,
    pub(crate) faucet_day: Option<u32>,
}

/// The writer's common BTC and USDT balances, faucet claims, custody freezes and USDT fees.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ledger {
    accounts: BTreeMap<AccountId, LedgerAccount>,
    fee_account: u128,
    frozen: BTreeSet<AccountId>,
}

impl Ledger {
    pub(crate) fn from_accounts(
        accounts: BTreeMap<AccountId, LedgerAccount>,
        fee_account: u128,
    ) -> Self {
        Self {
            accounts,
            fee_account,
            frozen: BTreeSet::new(),
        }
    }

    pub(crate) fn accounts(&self) -> impl Iterator<Item = (&AccountId, &LedgerAccount)> {
        self.accounts.iter()
    }

    pub(crate) fn open_account(&mut self, account: AccountId) -> Result<(), Reject> {
        let Entry::Vacant(entry) = self.accounts.entry(account) else {
            return Err(Reject::AccountExists);
        };
        entry.insert(LedgerAccount::default());
        Ok(())
    }

    /// Whether the account is open.
    #[must_use]
    pub fn has_account(&self, account: AccountId) -> bool {
        self.accounts.contains_key(&account)
    }

    /// The free and reserved balances of an account, zero for an unknown account.
    #[must_use]
    pub fn funds(&self, account: AccountId) -> Funds {
        self.accounts
            .get(&account)
            .map(|a| a.funds)
            .unwrap_or_default()
    }

    /// Every fee paid to the exchange, in micro-USDT.
    #[must_use]
    pub const fn fee_account(&self) -> u128 {
        self.fee_account
    }

    pub(crate) fn set_frozen(&mut self, account: AccountId, frozen: bool) {
        if frozen {
            self.frozen.insert(account);
        } else {
            self.frozen.remove(&account);
        }
    }

    pub(crate) fn is_frozen(&self, account: AccountId) -> bool {
        self.frozen.contains(&account)
    }

    pub(crate) fn faucet_paying(
        &mut self,
        account: AccountId,
        day: u32,
        btc: u64,
        usdt: u128,
    ) -> Result<(), Reject> {
        let a = self
            .accounts
            .get_mut(&account)
            .ok_or(Reject::UnknownAccount)?;
        if a.faucet_day.is_some_and(|d| d >= day) {
            return Err(Reject::FaucetUsed);
        }
        let usdt = a
            .funds
            .usdt_available
            .checked_add(usdt)
            .ok_or(Reject::Funds)?;
        let btc = a
            .funds
            .btc_available
            .checked_add(u128::from(btc))
            .ok_or(Reject::Funds)?;
        a.funds.usdt_available = usdt;
        a.funds.btc_available = btc;
        a.faucet_day = Some(day);
        Ok(())
    }

    fn funds_mut(&mut self, account: AccountId) -> Result<&mut Funds, Reject> {
        self.accounts
            .get_mut(&account)
            .map(|a| &mut a.funds)
            .ok_or(Reject::UnknownAccount)
    }

    pub(crate) fn restore_funds(&mut self, account: AccountId, funds: Funds) {
        if let Ok(current) = self.funds_mut(account) {
            *current = funds;
        }
    }

    /// Credits available funds from another side of a book transaction.
    ///
    /// # Errors
    ///
    /// Fails if the account is unknown or the credit would overflow.
    pub fn credit(&mut self, account: AccountId, asset: Asset, amount: u128) -> Result<(), Reject> {
        let (available, _) = asset.balances(self.funds_mut(account)?);
        *available = available.checked_add(amount).ok_or(Reject::Funds)?;
        Ok(())
    }

    /// Debits up to the amount requested from available funds.
    ///
    /// # Errors
    ///
    /// Fails if the account is unknown.
    pub fn take(&mut self, account: AccountId, asset: Asset, amount: u128) -> Result<u128, Reject> {
        let (available, _) = asset.balances(self.funds_mut(account)?);
        let taken = amount.min(*available);
        *available = available.saturating_sub(taken);
        Ok(taken)
    }

    pub(crate) fn check_reserve(
        &self,
        account: AccountId,
        asset: Asset,
        amount: Option<u128>,
    ) -> Result<(), Reject> {
        let a = self.accounts.get(&account).ok_or(Reject::UnknownAccount)?;
        let mut funds = a.funds;
        reserve(&mut funds, asset, amount.ok_or(Reject::Funds)?).ok_or(Reject::Funds)
    }

    /// Moves available funds to reserves owned by the calling book.
    ///
    /// # Errors
    ///
    /// Fails if the account is unknown or its available funds are insufficient.
    pub fn reserve(
        &mut self,
        account: AccountId,
        asset: Asset,
        amount: u128,
    ) -> Result<(), Reject> {
        reserve(self.funds_mut(account)?, asset, amount).ok_or(Reject::Funds)
    }

    /// Spends funds from a book's reserve, refunding part of that amount to available funds.
    ///
    /// Returns `None` when the account or funds cannot cover the operation.
    pub fn spend_reserved(
        &mut self,
        account: AccountId,
        asset: Asset,
        amount: u128,
        refund: u128,
    ) -> Option<()> {
        spend_reserved(self.funds_mut(account).ok()?, asset, amount, refund)
    }

    pub(crate) fn exchange_reserved(
        &mut self,
        account: AccountId,
        spent: Asset,
        amount: u128,
        refund: u128,
        received: u128,
    ) -> Option<()> {
        let funds = self.funds_mut(account).ok()?;
        let credited = match spent {
            Asset::Btc => Asset::Usdt,
            Asset::Usdt => Asset::Btc,
        };
        let (available, _) = credited.balances(funds);
        let free = available.checked_add(received)?;
        spend_reserved(funds, spent, amount, refund)?;
        let (available, _) = credited.balances(funds);
        *available = free;
        Some(())
    }

    /// Posts a fee from a buyer's reserve or a seller's available proceeds.
    ///
    /// Returns `None` when the account or funds cannot cover the operation.
    pub fn pay_fee(&mut self, account: AccountId, side: Side, fee: u128) -> Option<()> {
        let total = self.fee_account.checked_add(fee)?;
        let funds = self.funds_mut(account).ok()?;
        let source = match side {
            Side::Buy => &mut funds.usdt_reserved,
            Side::Sell => &mut funds.usdt_available,
        };
        *source = source.checked_sub(fee)?;
        self.fee_account = total;
        Some(())
    }
}

fn reserve(funds: &mut Funds, asset: Asset, amount: u128) -> Option<()> {
    let (available, reserved) = asset.balances(funds);
    let left = available.checked_sub(amount)?;
    let held = reserved.checked_add(amount)?;
    *available = left;
    *reserved = held;
    Some(())
}

fn spend_reserved(funds: &mut Funds, asset: Asset, amount: u128, refund: u128) -> Option<()> {
    let (available, reserved) = asset.balances(funds);
    let left = reserved.checked_sub(amount)?;
    let free = available.checked_add(refund)?;
    *reserved = left;
    *available = free;
    Some(())
}
