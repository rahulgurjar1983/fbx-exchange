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
    /// Wei.
    Eth,
    /// Micro-USDT.
    Usdt,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct LedgerAccount {
    pub(crate) funds: Funds,
    pub(crate) faucet_day: Option<u32>,
    eth_available: u128,
    eth_reserved: u128,
}

impl LedgerAccount {
    pub(crate) fn from_legacy(funds: Funds, faucet_day: Option<u32>) -> Self {
        Self {
            funds,
            faucet_day,
            ..Self::default()
        }
    }

    pub(crate) const fn eth_balances(&self) -> (u128, u128) {
        (self.eth_available, self.eth_reserved)
    }

    const fn balances(&mut self, asset: Asset) -> (&mut u128, &mut u128) {
        match asset {
            Asset::Btc => (&mut self.funds.btc_available, &mut self.funds.btc_reserved),
            Asset::Eth => (&mut self.eth_available, &mut self.eth_reserved),
            Asset::Usdt => (
                &mut self.funds.usdt_available,
                &mut self.funds.usdt_reserved,
            ),
        }
    }
}

/// The writer's common spot balances, faucet claims, custody freezes and USDT fees.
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

    pub(crate) fn set_eth_funds(&mut self, account: AccountId, available: u128, reserved: u128) {
        if let Some(a) = self.accounts.get_mut(&account) {
            a.eth_available = available;
            a.eth_reserved = reserved;
        }
    }

    pub(crate) fn eth_funds(&self, account: AccountId) -> (u128, u128) {
        self.account(account)
            .map_or((0, 0), |a| (a.eth_available, a.eth_reserved))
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
        eth: u128,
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
        let eth = a.eth_available.checked_add(eth).ok_or(Reject::Funds)?;
        a.funds.usdt_available = usdt;
        a.funds.btc_available = btc;
        a.eth_available = eth;
        a.faucet_day = Some(day);
        Ok(())
    }

    pub(crate) fn account(&self, account: AccountId) -> Option<&LedgerAccount> {
        self.accounts.get(&account)
    }

    fn account_mut(&mut self, account: AccountId) -> Result<&mut LedgerAccount, Reject> {
        self.accounts
            .get_mut(&account)
            .ok_or(Reject::UnknownAccount)
    }

    pub(crate) fn restore_account(&mut self, account: AccountId, saved: LedgerAccount) {
        if let Ok(current) = self.account_mut(account) {
            *current = saved;
        }
    }

    /// Credits available funds from another side of a book transaction.
    ///
    /// # Errors
    ///
    /// Fails if the account is unknown or the credit would overflow.
    pub fn credit(&mut self, account: AccountId, asset: Asset, amount: u128) -> Result<(), Reject> {
        let (available, _) = self.account_mut(account)?.balances(asset);
        *available = available.checked_add(amount).ok_or(Reject::Funds)?;
        Ok(())
    }

    /// Debits up to the amount requested from available funds.
    ///
    /// # Errors
    ///
    /// Fails if the account is unknown.
    pub fn take(&mut self, account: AccountId, asset: Asset, amount: u128) -> Result<u128, Reject> {
        let (available, _) = self.account_mut(account)?.balances(asset);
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
        let mut trial = *self.account(account).ok_or(Reject::UnknownAccount)?;
        reserve(&mut trial, asset, amount.ok_or(Reject::Funds)?).ok_or(Reject::Funds)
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
        reserve(self.account_mut(account)?, asset, amount).ok_or(Reject::Funds)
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
        spend_reserved(self.account_mut(account).ok()?, asset, amount, refund)
    }

    pub(crate) fn exchange_reserved(
        &mut self,
        account: AccountId,
        spent: Asset,
        credited: Asset,
        amount: u128,
        refund: u128,
        received: u128,
    ) -> Option<()> {
        let funds = self.account_mut(account).ok()?;
        let (available, _) = funds.balances(credited);
        let free = available.checked_add(received)?;
        spend_reserved(funds, spent, amount, refund)?;
        let (available, _) = funds.balances(credited);
        *available = free;
        Some(())
    }

    /// Posts a fee from a buyer's reserve or a seller's available proceeds.
    ///
    /// Returns `None` when the account or funds cannot cover the operation.
    pub fn pay_fee(&mut self, account: AccountId, side: Side, fee: u128) -> Option<()> {
        let total = self.fee_account.checked_add(fee)?;
        let funds = &mut self.account_mut(account).ok()?.funds;
        let source = match side {
            Side::Buy => &mut funds.usdt_reserved,
            Side::Sell => &mut funds.usdt_available,
        };
        *source = source.checked_sub(fee)?;
        self.fee_account = total;
        Some(())
    }
}

fn reserve(funds: &mut LedgerAccount, asset: Asset, amount: u128) -> Option<()> {
    let (available, reserved) = funds.balances(asset);
    let left = available.checked_sub(amount)?;
    let held = reserved.checked_add(amount)?;
    *available = left;
    *reserved = held;
    Some(())
}

fn spend_reserved(
    funds: &mut LedgerAccount,
    asset: Asset,
    amount: u128,
    refund: u128,
) -> Option<()> {
    let (available, reserved) = funds.balances(asset);
    let left = reserved.checked_sub(amount)?;
    let free = available.checked_add(refund)?;
    *reserved = left;
    *available = free;
    Some(())
}
