//! The leaderboard of profit and loss on test money (plan 1zzj): a fold over the journal's
//! records, the ranking rules, the public names, and the small table that keeps the names.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::BuildHasher;

use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_postgres::Client;

use crate::keys::{KeyError, Keys};
use crate::leaderboard_execution::Execution;
use crate::league_activity::WeekActivity;

/// The fills an account needs before it is ranked.
pub const MIN_FILLS: u64 = 10;
const AGENT_MIN_FILLS: u64 = 1;
/// The distinct UTC days with a fill an account needs before it is ranked.
pub const MIN_DAYS: u64 = 2;
/// The ranked rows a board answers when no limit is asked for.
pub const DEFAULT_LIMIT: usize = 50;
/// The most rows a list may hold.
pub const MAX_LIMIT: usize = 200;
/// The most journal sequences the fold reads at a time.
pub const PAGE: i64 = 5_000;
/// The kinds of journal record the fold reads.
pub const KINDS: &[&str] = &[
    "account_opened",
    "faucet_credit",
    "balance",
    "fill",
    "order_accepted",
    "order_replaced",
    "order_modified",
    "order_cancelled",
    "order_expired",
    "cancel_all",
    "seal",
    "outcome",
    "deposit_credited",
    "deposit_suspense",
    "suspense_credited",
    "deposit_removed",
];

/// The ranking settings used by every period of a board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rules {
    /// The minimum number of UTC trading days.
    pub min_days: u64,
    /// The largest share of positive execution profit allowed from any two-party partner.
    pub pair_share_bps: u64,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            min_days: MIN_DAYS,
            pair_share_bps: 5_000,
        }
    }
}

const HOUR: i64 = 3_600_000_000;
const DAY: i64 = 24 * HOUR;
pub(crate) const WEEK: i64 = 7 * DAY;
const CHALLENGE_LIMIT: usize = 5;
pub(crate) const KEEP: i64 = 8 * DAY;
const SATS_PER_LOT: i128 = 10_000;
const FLOOR: i128 = 1_000_000;
const NAME_MIN: usize = 3;
const NAME_MAX: usize = 20;
const DEFAULT_PREFIX: &str = "trader-";
const BLOCKED: [&str; 14] = [
    "admin",
    "operator",
    "official",
    "moderator",
    "support",
    "fbx",
    "fbatchex",
    "fuck",
    "shit",
    "cunt",
    "nazi",
    "rape",
    "nigger",
    "faggot",
];
const TIME_FORMAT: &[time::format_description::BorrowedFormatItem<'_>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]Z"
);

/// The span a board counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    /// From each account's first claim.
    All,
    /// The last day.
    Day,
    /// From Monday at 00:00 UTC.
    Week,
}

impl Period {
    /// The period a query names.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "all" => Some(Self::All),
            "day" => Some(Self::Day),
            "week" => Some(Self::Week),
            _ => None,
        }
    }

    /// The name a query gives it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Day => "day",
            Self::Week => "week",
        }
    }

    fn cut(self, now: i64) -> Option<i64> {
        match self {
            Self::All => None,
            Self::Day => Some(hour_of(now.saturating_sub(DAY))),
            Self::Week => Some(week_start(now)),
        }
    }
}

/// The score a board is ordered by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    /// Return on the funds claimed.
    Return,
    /// Profit over the worst drawdown.
    Risk,
}

impl Sort {
    /// The sort a query names.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "return" => Some(Self::Return),
            "risk" => Some(Self::Risk),
            _ => None,
        }
    }

    /// The name a query gives it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Return => "return",
            Self::Risk => "risk",
        }
    }
}

/// What the identity database keeps about an account's place on the board.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profile {
    /// The name the account chose.
    pub name: Option<String>,
    /// Whether the account asked not to be listed.
    pub hidden: bool,
    /// Whether the account belongs to the operator.
    pub operator: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct AgentProfile {
    pub(crate) name: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) source: Option<String>,
    pub(crate) notes_removed_this_week: i64,
}

#[derive(Default)]
pub(crate) struct LeagueRows {
    pub(crate) humans: Vec<Row>,
    pub(crate) agents: Vec<Row>,
    pub(crate) combined: Vec<Row>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
struct Hour {
    pnl: Option<i128>,
    fills: u64,
    volume: u128,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Entry {
    held: [i128; 2],
    claimed: i128,
    unpriced: i128,
    first_claim: Option<i64>,
    fills: u64,
    volume: u128,
    fees: u128,
    days: BTreeSet<i64>,
    peak: i128,
    drawdown: i128,
    hours: BTreeMap<i64, Hour>,
    base: i128,
    dirty: bool,
    opened: Option<u64>,
}

fn worth(sats: i128, ticks: u64) -> i128 {
    sats.saturating_mul(i128::from(ticks)) / SATS_PER_LOT
}

fn hour_of(time: i64) -> i64 {
    time.div_euclid(HOUR).saturating_mul(HOUR)
}

pub(crate) fn week_start(now: i64) -> i64 {
    let day = now.div_euclid(DAY);
    let since_monday = day.saturating_add(3).rem_euclid(7);
    day.saturating_sub(since_monday).saturating_mul(DAY)
}

pub(crate) fn week_text(start: i64) -> Option<String> {
    time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(start).saturating_mul(1_000))
        .ok()?
        .format(TIME_FORMAT)
        .ok()
}

impl Entry {
    fn add_principal(&mut self, priced: i128, unpriced: i128, time: i64) {
        self.claimed = self.claimed.saturating_add(priced);
        self.unpriced = self.unpriced.saturating_add(unpriced);
        self.first_claim.get_or_insert(time);
        self.dirty = true;
    }

    fn add_fill(&mut self, time: i64, value: u128, fee: u128) {
        self.fills = self.fills.saturating_add(1);
        self.volume = self.volume.saturating_add(value);
        self.fees = self.fees.saturating_add(fee);
        self.days.insert(time.div_euclid(DAY));
        let hour = self.hours.entry(hour_of(time)).or_default();
        hour.fills = hour.fills.saturating_add(1);
        hour.volume = hour.volume.saturating_add(value);
    }

    fn row(
        &self,
        account: &str,
        ticks: u64,
        cut: Option<i64>,
        excluded: i128,
        min_days: u64,
    ) -> Row {
        let pnl_all = self.pnl(ticks);
        let (pnl, period_fills, volume) = cut.map_or((pnl_all, self.fills, self.volume), |cut| {
            let start = self
                .hours
                .range(..cut)
                .rev()
                .find_map(|(_, hour)| hour.pnl)
                .unwrap_or(self.base);
            let (fills, volume) =
                self.hours
                    .range(cut..)
                    .fold((0u64, 0u128), |(fills, volume), (_, hour)| {
                        (
                            fills.saturating_add(hour.fills),
                            volume.saturating_add(hour.volume),
                        )
                    });
            (pnl_all.saturating_sub(start), fills, volume)
        });
        Row {
            account: account.to_owned(),
            pnl: pnl.saturating_sub(excluded),
            claimed: self.claimed,
            fills: self.fills,
            period_fills,
            volume,
            fees: self.fees,
            days: u64::try_from(self.days.len()).unwrap_or(u64::MAX),
            drawdown: self.drawdown,
            excluded,
            linked: false,
            guest: false,
            operator_since: None,
            agent: None,
            shares_network: false,
            min_days,
        }
    }

    fn pnl(&self, ticks: u64) -> i128 {
        self.held[0]
            .saturating_add(worth(self.held[1], ticks))
            .saturating_sub(self.claimed)
    }

    fn sample(&mut self, at: i64, ticks: u64) {
        let pnl = self.pnl(ticks);
        self.peak = self.peak.max(pnl);
        self.drawdown = self.drawdown.max(self.peak.saturating_sub(pnl));
        self.hours.entry(hour_of(at)).or_default().pnl = Some(pnl);
        while let Some((&oldest, _)) = self.hours.first_key_value() {
            if oldest >= at.saturating_sub(KEEP) {
                break;
            }
            if let Some(gone) = self.hours.remove(&oldest) {
                self.base = gone.pnl.unwrap_or(self.base);
            }
        }
    }
}

/// One account's standing, before names and ranks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Row {
    /// The account, as 32 hex digits. [`render`] omits it from the response.
    pub account: String,
    /// The profit and loss in the period, micro-USDT.
    pub pnl: i128,
    /// The value claimed from the faucet, micro-USDT.
    pub claimed: i128,
    /// The fills ever.
    pub fills: u64,
    /// The fills in the period.
    pub period_fills: u64,
    /// The volume in the period, micro-USDT.
    pub volume: u128,
    /// The fees ever, micro-USDT.
    pub fees: u128,
    /// The distinct UTC days with a fill.
    pub days: u64,
    /// The worst fall from the highest profit so far, micro-USDT.
    pub drawdown: i128,
    excluded: i128,
    linked: bool,
    guest: bool,
    #[serde(skip)]
    pub(crate) operator_since: Option<i64>,
    #[serde(skip)]
    agent: Option<AgentProfile>,
    #[serde(skip)]
    shares_network: bool,
    min_days: u64,
}

impl Row {
    fn reason(&self, period: Period) -> Option<&'static str> {
        if self.agent.is_some() {
            if self.linked {
                Some("shares a network")
            } else if self.claimed <= 0 {
                Some("no_claim")
            } else if self.period_fills < AGENT_MIN_FILLS {
                Some("needs_fills")
            } else {
                None
            }
        } else if self.guest {
            Some("guest")
        } else if self.linked {
            Some("shares a network with another account")
        } else if self.claimed <= 0 {
            Some("no_claim")
        } else if self.fills == 0 {
            Some("never_traded")
        } else if self.fills < MIN_FILLS {
            Some("needs_fills")
        } else if self.days < self.min_days {
            Some("needs_days")
        } else if period != Period::All && self.period_fills == 0 {
            Some("inactive")
        } else {
            None
        }
    }

    fn return_bp(&self) -> i128 {
        if self.claimed > 0 {
            self.pnl
                .saturating_mul(10_000)
                .checked_div(self.claimed)
                .unwrap_or(0)
        } else {
            0
        }
    }

    fn risk_milli(&self) -> i128 {
        let floor = (self.claimed / 100).max(FLOOR);
        self.pnl
            .saturating_mul(1_000)
            .checked_div(self.drawdown.max(floor))
            .unwrap_or(0)
    }
}

/// The journal's records folded into each account's standing.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Board {
    reference: Option<u64>,
    moved: bool,
    at: i64,
    started: bool,
    accounts: BTreeMap<String, Entry>,
    rules: Rules,
    groups: BTreeMap<String, Entry>,
    links: HashMap<String, String>,
    #[serde(skip)]
    guests: std::collections::HashSet<String>,
    opening_order: u64,
    first_reference: Option<u64>,
    #[serde(with = "deposit_entries")]
    deposits: Deposits,
    execution: Execution,
    closed_week: Option<(i64, Scores)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Scores {
    accounts: Vec<Row>,
    groups: HashMap<String, Row>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Deposit {
    slot: usize,
    principal: i128,
    reference: Option<u64>,
    user: bool,
}

type Deposits = HashMap<(String, u64), Deposit>;

mod deposit_entries {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::{Deposit, Deposits};

    pub(super) fn serialize<S: Serializer>(
        deposits: &Deposits,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(deposits)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Deposits, D::Error> {
        let entries = Vec::<((String, u64), Deposit)>::deserialize(deserializer)?;
        Ok(entries.into_iter().collect())
    }
}

/// The time of a journal record, in microseconds since 1970.
///
/// # Errors
///
/// Fails if the text is not `YYYY-MM-DDThh:mm:ss.ffffffZ`.
pub fn parse_time(text: &str) -> Result<i64, String> {
    let time = time::PrimitiveDateTime::parse(text, TIME_FORMAT)
        .map_err(|e| format!("a time that is not YYYY-MM-DDThh:mm:ss.ffffffZ: {e}"))?
        .assume_utc();
    i64::try_from(time.unix_timestamp_nanos() / 1_000)
        .map_err(|e| format!("a time out of range: {e}"))
}

fn amount(value: &Value, name: &str) -> Result<i128, String> {
    match value.get(name) {
        None | Some(Value::Null) => Ok(0),
        Some(Value::String(text)) => text
            .parse::<i128>()
            .map_err(|e| format!("{name} is not a number: {e}")),
        Some(other) => Err(format!("{name} is not text: {other}")),
    }
}

const fn asset_slot(asset: &str) -> Option<usize> {
    match asset.as_bytes() {
        b"USDT" => Some(0),
        b"BTC" => Some(1),
        _ => None,
    }
}

impl Board {
    /// A fresh fold with the given competition settings.
    #[must_use]
    pub fn with_rules(rules: Rules) -> Self {
        Self {
            rules,
            ..Self::default()
        }
    }

    /// Installs the linked-account map before folding the journal.
    pub fn set_links(&mut self, links: HashMap<String, String>) {
        self.links = links;
    }

    pub(crate) fn links(&self) -> &HashMap<String, String> {
        &self.links
    }

    pub(crate) const fn rules(&self) -> Rules {
        self.rules
    }

    /// Takes in one journal record: its line as JSON, with `kind`, `time`, `account` and `body`.
    /// Records must come in sequence order.
    ///
    /// # Errors
    ///
    /// Fails if a record the board reads has a field it cannot read.
    pub fn fold(&mut self, record: &Value) -> Result<(), String> {
        let kind = record["kind"].as_str().ok_or("a record without a kind")?;
        if !KINDS.contains(&kind) {
            return Ok(());
        }
        let time = parse_time(record["time"].as_str().ok_or("a record without a time")?)?;
        if !self.started || time != self.at {
            self.settle();
            self.close_week(time);
            self.at = time;
            self.started = true;
        }
        self.execution
            .fold(kind, record, hour_of(time), &self.links);
        let body = &record["body"];
        let account = record["account"].as_str();
        match (kind, account) {
            ("order_accepted", _) => {
                if let Some(ticks) = body["reference"].as_u64() {
                    self.refer(ticks);
                }
            }
            ("account_opened", Some(account)) => {
                self.opening_order = self.opening_order.saturating_add(1);
                self.accounts
                    .entry(account.to_owned())
                    .or_default()
                    .opened
                    .get_or_insert(self.opening_order);
                if let Some(group) = self.links.get(account) {
                    self.groups.entry(group.clone()).or_default();
                }
            }
            ("faucet_credit", Some(account)) => self.claim(account, time, body)?,
            ("balance", Some(account)) => self.balance(account, body)?,
            ("fill", Some(account)) => self.fill(account, time, body)?,
            (
                "deposit_credited" | "deposit_suspense" | "suspense_credited" | "deposit_removed",
                Some(account),
            ) => {
                self.deposit(kind, account, time, body)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn close_week(&mut self, time: i64) {
        if !self.started {
            return;
        }
        let start = week_start(self.at);
        let next = week_start(time);
        if next > start {
            let ticks = self.reference.unwrap_or(0);
            self.closed_week = Some((start, self.scores(ticks, Some(start), None)));
        }
    }

    pub(crate) fn archive_weeks(&mut self) {
        self.execution.archive_weeks();
    }

    pub(crate) fn week_before(&self, time: i64) -> Option<i64> {
        let start = week_start(self.at);
        (self.started && start < week_start(time)).then_some(start)
    }

    pub(crate) fn take_week_activity(&mut self) -> WeekActivity {
        self.execution.take_week(&self.links)
    }

    pub(crate) fn league_report(
        &self,
        start: i64,
        activity: &WeekActivity,
        profiles: &HashMap<String, Profile>,
        agents: &HashMap<String, AgentProfile>,
        salt: &[u8],
        shared: &HashSet<String>,
    ) -> Option<Value> {
        let (_, scores) = self
            .closed_week
            .as_ref()
            .filter(|(week, _)| *week == start)?;
        let house_rows: Vec<_> =
            listing(&scores.accounts, profiles, salt, Period::Week, Sort::Return)
                .into_iter()
                .filter(|row| row.operator && !row.hidden)
                .collect();
        let house_only = activity.house_only(house_rows.iter().map(|row| row.row.account.as_str()));
        let house: Vec<_> = house_rows
            .iter()
            .take(MAX_LIMIT)
            .map(|row| {
                let model = agents
                    .get(&row.row.account)
                    .and_then(|agent| agent.model.as_deref());
                report_row(row, model, Some(activity.detail(&row.row.account)))
            })
            .collect();
        let (_, league) = self.league_scores(scores.clone(), profiles, agents);
        let ranked: Vec<_> = listing(&league.agents, profiles, salt, Period::Week, Sort::Return)
            .iter()
            .filter(|row| row.rank.is_some())
            .take(MAX_LIMIT)
            .map(|row| {
                let model = row
                    .row
                    .agent
                    .as_ref()
                    .and_then(|agent| agent.model.as_deref());
                let detail = shared
                    .contains(&row.row.account)
                    .then(|| activity.detail(&row.row.account));
                report_row(row, model, detail)
            })
            .collect();
        Some(json!({
            "starts_at":week_text(start)?, "ranked":ranked, "house":house,
            "house_only":house_only, "market":activity.market()
        }))
    }

    fn refer(&mut self, ticks: u64) {
        if self.reference == Some(ticks) {
            return;
        }
        self.first_reference.get_or_insert(ticks);
        self.reference = Some(ticks);
        self.moved = true;
        for (account, entry) in &mut self.accounts {
            if entry.unpriced != 0 {
                let principal = worth(entry.unpriced, ticks);
                entry.claimed = entry.claimed.saturating_add(principal);
                entry.unpriced = 0;
                entry.dirty = true;
                if let Some(group) = self.links.get(account) {
                    self.groups
                        .entry(group.clone())
                        .or_default()
                        .add_principal(principal, 0, self.at);
                }
            }
        }
    }

    fn claim(&mut self, account: &str, time: i64, body: &Value) -> Result<(), String> {
        let mut amounts = [0i128; 2];
        for credit in body["credits"]
            .as_array()
            .ok_or("a claim without credits")?
        {
            if let Some(slot) = asset_slot(credit["asset"].as_str().unwrap_or_default()) {
                amounts[slot] = amounts[slot].saturating_add(amount(credit, "amount")?);
            }
        }
        let (priced, unpriced) = self.reference.map_or((amounts[0], amounts[1]), |ticks| {
            (amounts[0].saturating_add(worth(amounts[1], ticks)), 0)
        });
        self.principal(account, time, priced, unpriced);
        Ok(())
    }

    fn principal(&mut self, account: &str, time: i64, priced: i128, unpriced: i128) {
        self.accounts
            .entry(account.to_owned())
            .or_default()
            .add_principal(priced, unpriced, time);
        if let Some(group) = self.links.get(account) {
            self.groups
                .entry(group.clone())
                .or_default()
                .add_principal(priced, 0, time);
        }
    }

    fn balance(&mut self, account: &str, body: &Value) -> Result<(), String> {
        let slot = asset_slot(body["asset"].as_str().unwrap_or_default());
        if let (Some(slot), Some(entry)) = (slot, self.accounts.get_mut(account)) {
            let held = amount(body, "available")?
                .saturating_add(amount(body, "reserved")?)
                .saturating_add(amount(body, "held")?);
            let change = held.saturating_sub(entry.held[slot]);
            entry.held[slot] = held;
            entry.dirty = true;
            if let Some(group) = self.links.get(account) {
                let entry = self.groups.entry(group.clone()).or_default();
                entry.held[slot] = entry.held[slot].saturating_add(change);
                entry.dirty = true;
            }
        }
        Ok(())
    }

    fn fill(&mut self, account: &str, time: i64, body: &Value) -> Result<(), String> {
        let lots = u128::from(body["lots"].as_u64().ok_or("a fill without lots")?);
        let price = u128::from(body["price"].as_u64().ok_or("a fill without a price")?);
        let fee = u128::from(body["fee"].as_u64().ok_or("a fill without a fee")?);
        let value = lots.saturating_mul(price);
        self.accounts
            .entry(account.to_owned())
            .or_default()
            .add_fill(time, value, fee);
        if let Some(group) = self.links.get(account) {
            self.groups
                .entry(group.clone())
                .or_default()
                .add_fill(time, value, fee);
        }
        Ok(())
    }

    fn deposit(
        &mut self,
        kind: &str,
        account: &str,
        time: i64,
        body: &Value,
    ) -> Result<(), String> {
        let key = (
            body["identity"].to_string(),
            body["occurrence"]
                .as_u64()
                .ok_or("a deposit without an occurrence")?,
        );
        if matches!(kind, "deposit_credited" | "deposit_suspense") {
            let asset = body["rail"]
                .as_str()
                .and_then(|rail| rail.split_once('/'))
                .map_or("", |(asset, _)| asset);
            if let Some(slot) = asset_slot(asset) {
                let user = kind == "deposit_credited";
                let deposit = Deposit {
                    slot,
                    principal: amount(&body["identity"], "amount")?,
                    reference: self.reference,
                    user,
                };
                if user {
                    self.apply_deposit(account, time, &deposit, false);
                }
                self.deposits.insert(key, deposit);
            }
        } else if let Some(mut deposit) = self.deposits.remove(&key) {
            if kind == "suspense_credited" {
                deposit.user = true;
                deposit.reference = self.reference;
                self.apply_deposit(account, time, &deposit, false);
                self.deposits.insert(key, deposit);
            } else if deposit.user {
                self.apply_deposit(account, time, &deposit, true);
            }
        }
        Ok(())
    }

    fn apply_deposit(&mut self, account: &str, time: i64, deposit: &Deposit, remove: bool) {
        let value = if remove {
            deposit.principal.saturating_neg()
        } else {
            deposit.principal
        };
        let reference = if remove {
            deposit.reference.or(self.first_reference)
        } else {
            deposit.reference
        };
        let (priced, unpriced) = if deposit.slot == 0 {
            (value, 0)
        } else {
            reference.map_or((0, value), |ticks| (worth(value, ticks), 0))
        };
        self.principal(account, time, priced, unpriced);
    }

    fn settle(&mut self) {
        let Some(ticks) = self.reference else {
            return;
        };
        let moved = std::mem::take(&mut self.moved);
        let at = self.at;
        for entry in self.accounts.values_mut().chain(self.groups.values_mut()) {
            if entry.first_claim.is_some() && (entry.dirty || (moved && entry.held[1] != 0)) {
                entry.sample(at, ticks);
            }
            entry.dirty = false;
        }
    }

    /// The reference price the fold last saw, in ticks.
    #[must_use]
    pub const fn reference(&self) -> Option<u64> {
        self.reference
    }

    pub(crate) fn set_guests(&mut self, guests: std::collections::HashSet<String>) {
        self.guests = guests;
    }

    /// Each account's standing at `now` (microseconds since 1970), with BTC at `reference`
    /// ticks, or at the last one the fold saw.
    #[must_use]
    pub fn rows(&self, reference: Option<u64>, period: Period, now: i64) -> Vec<Row> {
        self.linked_rows(reference, period, now, &HashMap::new())
    }

    /// Scores each linked group as one portfolio, keeping its other rows apart.
    #[must_use]
    pub fn linked_rows(
        &self,
        reference: Option<u64>,
        period: Period,
        now: i64,
        profiles: &HashMap<String, Profile>,
    ) -> Vec<Row> {
        let ticks = reference.or(self.reference).unwrap_or(0);
        let cut = period.cut(now);
        let quiet_base = (period == Period::Week && cut.is_some_and(|start| self.at < start))
            .then_some(self.reference.unwrap_or(0));
        self.linked_scores(self.scores(ticks, cut, quiet_base), profiles, |_| false)
    }

    /// Scores from the last complete week, using the journal reference at its close.
    #[must_use]
    pub fn previous_week_rows(&self, now: i64, profiles: &HashMap<String, Profile>) -> Vec<Row> {
        self.previous_week_scores(now)
            .map_or_else(Vec::new, |scores| {
                self.linked_scores(scores, profiles, |_| false)
            })
    }

    fn previous_week_scores(&self, now: i64) -> Option<Scores> {
        let start = week_start(now).saturating_sub(WEEK);
        if self.started && week_start(self.at) == start {
            let ticks = self.reference.unwrap_or(0);
            return Some(self.scores(ticks, Some(start), None));
        }
        self.closed_week
            .as_ref()
            .filter(|(closed, _)| *closed == start)
            .map(|(_, scores)| scores.clone())
    }

    pub(crate) fn league_week(
        &self,
        reference: Option<u64>,
        now: i64,
        profiles: &HashMap<String, Profile>,
        agents: &HashMap<String, AgentProfile>,
    ) -> (Vec<Row>, LeagueRows, Vec<Row>) {
        let start = week_start(now);
        let ticks = reference.or(self.reference).unwrap_or(0);
        let quiet_base = (self.at < start).then_some(self.reference.unwrap_or(0));
        let scores = self.scores(ticks, Some(start), quiet_base);
        let last = self
            .previous_week_scores(now)
            .map_or_else(Vec::new, |scores| {
                self.league_scores(scores, profiles, agents).1.combined
            });
        let (human_board, league) = self.league_scores(scores, profiles, agents);
        (human_board, league, last)
    }

    fn league_scores(
        &self,
        scores: Scores,
        profiles: &HashMap<String, Profile>,
        agents: &HashMap<String, AgentProfile>,
    ) -> (Vec<Row>, LeagueRows) {
        let mut league = LeagueRows::default();
        let mut human_board = self.linked_scores(scores.clone(), profiles, |account| {
            agents.contains_key(account)
        });
        human_board.retain(|row| {
            !agents.contains_key(&row.account)
                || profiles
                    .get(&row.account)
                    .is_some_and(|profile| profile.operator)
        });
        league.humans = human_board
            .iter()
            .filter(|row| !row.guest)
            .cloned()
            .collect();
        let mut clusters = HashMap::<&str, usize>::new();
        let mut leaders = HashMap::<&str, (u64, &str)>::new();
        for mut row in scores.accounts {
            let Some(agent) = agents.get(&row.account) else {
                continue;
            };
            let profile = profiles.get(&row.account);
            if profile.is_some_and(|profile| profile.operator) {
                continue;
            }
            row.agent = Some(agent.clone());
            if let Some((account, cluster)) = self.links.get_key_value(&row.account) {
                let visible = !profile.is_some_and(|profile| profile.hidden);
                if visible {
                    let count = clusters.entry(cluster).or_default();
                    *count = count.saturating_add(1);
                }
                if visible && row.reason(Period::Week).is_none() {
                    let opened = self.accounts.get(account).and_then(|entry| entry.opened);
                    let candidate = (opened.unwrap_or(u64::MAX), account.as_str());
                    let leader = leaders.entry(cluster).or_insert(candidate);
                    *leader = (*leader).min(candidate);
                }
            }
            league.agents.push(row);
        }
        for row in &mut league.agents {
            if let Some(cluster) = self.links.get(&row.account) {
                row.shares_network = clusters
                    .get(cluster.as_str())
                    .is_some_and(|count| *count > 1);
                row.linked = row.reason(Period::Week).is_none()
                    && leaders
                        .get(cluster.as_str())
                        .is_some_and(|(_, account)| *account != row.account);
            }
        }
        league
            .combined
            .extend(league.humans.iter().chain(&league.agents).cloned());
        (human_board, league)
    }

    fn scores(&self, ticks: u64, cut: Option<i64>, quiet_base: Option<u64>) -> Scores {
        let score = |id: &str, entry: &Entry, group| {
            let excluded =
                self.execution
                    .excluded(id, group, cut, i128::from(self.rules.pair_share_bps));
            let mut row = entry.row(id, ticks, cut, excluded, self.rules.min_days);
            if let Some(base) = quiet_base {
                row.pnl = entry.pnl(ticks).saturating_sub(entry.pnl(base));
            }
            row
        };
        Scores {
            accounts: self
                .accounts
                .iter()
                .map(|(id, entry)| score(id, entry, false))
                .collect(),
            groups: self
                .groups
                .iter()
                .map(|(id, entry)| (id.clone(), score(id, entry, true)))
                .collect(),
        }
    }

    fn linked_scores(
        &self,
        mut scores: Scores,
        profiles: &HashMap<String, Profile>,
        agent: impl Fn(&str) -> bool,
    ) -> Vec<Row> {
        let mut first = HashMap::new();
        for row in &mut scores.accounts {
            let account = &row.account;
            row.guest = self.guests.contains(account);
            if !row.guest
                && !agent(account)
                && let Some(group) = self.links.get(account)
                && !profiles
                    .get(account)
                    .is_some_and(|profile| profile.operator)
            {
                let opened = self.accounts.get(account).and_then(|entry| entry.opened);
                let candidate = (opened.unwrap_or(u64::MAX), account.clone());
                let current = first.entry(group).or_insert_with(|| candidate.clone());
                if candidate < *current {
                    *current = candidate;
                }
            }
        }
        for row in &mut scores.accounts {
            if let Some(group) = self.links.get(&row.account) {
                if first
                    .get(group)
                    .is_some_and(|(_, owner)| *owner == row.account)
                    && let Some(mut joint) = scores.groups.remove(group)
                {
                    joint.account.clone_from(&row.account);
                    *row = joint;
                } else {
                    row.linked = true;
                }
            }
        }
        scores.accounts
    }
}

fn micros(value: i128) -> String {
    let sign = if value < 0 { "-" } else { "" };
    let magnitude = value.unsigned_abs();
    format!(
        "{sign}{}.{:06}",
        magnitude / 1_000_000,
        magnitude % 1_000_000
    )
}

pub(crate) fn fixed(value: i128, places: u32) -> String {
    let sign = if value < 0 { "-" } else { "" };
    let magnitude = value.unsigned_abs();
    let scale = 10u128.saturating_pow(places).max(1);
    format!(
        "{sign}{}.{:0width$}",
        magnitude.checked_div(scale).unwrap_or(0),
        magnitude.checked_rem(scale).unwrap_or(0),
        width = usize::try_from(places).unwrap_or(0)
    )
}

/// The public name an account has until it chooses one.
///
/// It is `trader-` and six hex digits of a hash over a random salt kept in the identity
/// database, so a visitor cannot link it to the account.
#[must_use]
pub fn default_name(salt: &[u8], account: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(salt);
    hash.update(account.as_bytes());
    let digest: [u8; 32] = hash.finalize().into();
    let [first, second, third, ..] = digest;
    let code = hex::encode([first, second, third]);
    format!("{DEFAULT_PREFIX}{code}")
}

/// Why a chosen name is not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameFault {
    /// Not 3 to 20 characters.
    Length,
    /// A character other than a letter, a digit or a dash.
    Characters,
    /// Starts like a name the exchange gives.
    Reserved,
    /// Holds a word the exchange does not allow.
    Blocked,
}

impl NameFault {
    /// What to tell the account.
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::Length => "a name is 3 to 20 characters",
            Self::Characters => "a name holds letters, digits and dashes only",
            Self::Reserved => "a name cannot start with trader-",
            Self::Blocked => "that name holds a word we do not allow",
        }
    }
}

/// Checks a name an account chose.
///
/// # Errors
///
/// Fails as [`NameFault`] says.
pub fn check_name(name: &str) -> Result<(), NameFault> {
    let length = name.chars().count();
    if !(NAME_MIN..=NAME_MAX).contains(&length) {
        return Err(NameFault::Length);
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(NameFault::Characters);
    }
    let lower = name.to_ascii_lowercase();
    if lower.starts_with(DEFAULT_PREFIX) {
        return Err(NameFault::Reserved);
    }
    if blocked_text(&lower) {
        return Err(NameFault::Blocked);
    }
    Ok(())
}

pub(crate) fn blocked_text(text: &str) -> bool {
    let squeezed: String = text
        .to_ascii_lowercase()
        .chars()
        .filter(|c| *c != '-')
        .collect();
    let substituted: String = squeezed
        .chars()
        .map(|c| match c {
            '0' => 'o',
            '1' => 'i',
            '3' => 'e',
            '4' => 'a',
            '5' => 's',
            '7' => 't',
            _ => c,
        })
        .collect();
    BLOCKED
        .iter()
        .any(|word| squeezed.contains(word) || substituted.contains(word))
}

struct Listed<'a> {
    row: &'a Row,
    name: String,
    reason: Option<&'static str>,
    operator: bool,
    hidden: bool,
    rank: Option<u64>,
}

impl<'a> Listed<'a> {
    fn new(row: &'a Row, profile: Profile, salt: &[u8], period: Period) -> Self {
        let operator = profile.operator && !row.guest;
        let reason = if operator {
            Some("operator")
        } else {
            row.reason(period)
        };
        Self {
            row,
            name: if let Some(agent) = &row.agent {
                agent
                    .name
                    .clone()
                    .unwrap_or_else(|| default_name(salt, &row.account))
            } else if row.guest {
                "guest".to_owned()
            } else {
                profile
                    .name
                    .unwrap_or_else(|| default_name(salt, &row.account))
            },
            reason,
            operator,
            hidden: profile.hidden,
            rank: None,
        }
    }
}

fn listing<'a, S: BuildHasher>(
    rows: &'a [Row],
    profiles: &HashMap<String, Profile, S>,
    salt: &[u8],
    period: Period,
    sort: Sort,
) -> Vec<Listed<'a>> {
    let mut listed: Vec<Listed<'a>> = rows
        .iter()
        .map(|row| {
            Listed::new(
                row,
                profiles.get(&row.account).cloned().unwrap_or_default(),
                salt,
                period,
            )
        })
        .collect();
    let key = |l: &Listed<'_>| {
        let score = match sort {
            Sort::Return => l.row.return_bp(),
            Sort::Risk => l.row.risk_milli(),
        };
        (
            std::cmp::Reverse(score),
            std::cmp::Reverse(l.row.pnl),
            std::cmp::Reverse(l.row.fills),
        )
    };
    listed.sort_by(|a, b| {
        (a.reason.is_some(), key(a), &a.name).cmp(&(b.reason.is_some(), key(b), &b.name))
    });
    let mut rank: u64 = 0;
    for l in &mut listed {
        if l.reason.is_none() && !l.hidden {
            rank = rank.saturating_add(1);
            l.rank = Some(rank);
        }
    }
    listed
}

fn report_row(row: &Listed<'_>, model: Option<&str>, detail: Option<Value>) -> Value {
    let mut shown = json!({
        "rank":row.rank, "name":row.name, "model_claimed":model, "house":row.operator,
        "pnl":micros(row.row.pnl), "fills":row.row.period_fills,
        "volume":micros(i128::try_from(row.row.volume).unwrap_or(i128::MAX)),
    });
    if let Some(detail) = detail {
        shown["detail"] = detail;
    }
    shown
}

fn row_json(l: &Listed<'_>) -> Value {
    let mut shown = json!({
        "rank": l.rank,
        "name": l.name,
        "pnl": micros(l.row.pnl),
        "not_counted": micros(l.row.excluded),
        "return_percent": fixed(l.row.return_bp(), 2),
        "risk_score": fixed(l.row.risk_milli(), 3),
        "fills": l.row.period_fills,
        "volume": micros(i128::try_from(l.row.volume).unwrap_or(i128::MAX)),
        "fees": micros(i128::try_from(l.row.fees).unwrap_or(i128::MAX)),
        "days": l.row.days,
        "reason": l.reason,
        "operator": l.operator,
    });
    if let Some(agent) = &l.row.agent {
        shown["agent"] = json!(true);
        shown["model_claimed"] = json!(agent.model);
        shown["source"] = json!(agent.source);
        shown["shares_network"] = json!(l.row.shares_network);
        shown["notes_removed_this_week"] = json!(agent.notes_removed_this_week);
    }
    shown
}

/// The public board: the ranked rows, the rows listed apart, and the operator's. No account,
/// key or address is in it.
#[must_use]
pub fn render<S: BuildHasher>(
    rows: &[Row],
    profiles: &HashMap<String, Profile, S>,
    salt: &[u8],
    period: Period,
    sort: Sort,
    limit: usize,
) -> Value {
    let limit = limit.clamp(1, MAX_LIMIT);
    let listed = listing(rows, profiles, salt, period, sort);
    let visible = || listed.iter().filter(|l| !l.hidden);
    let ranked: Vec<Value> = visible()
        .filter(|l| l.rank.is_some())
        .take(limit)
        .map(row_json)
        .collect();
    let apart: Vec<Value> = visible()
        .filter(|l| l.rank.is_none() && !l.operator)
        .take(limit)
        .map(row_json)
        .collect();
    let operator: Vec<Value> = visible()
        .filter(|l| l.operator)
        .take(limit)
        .map(row_json)
        .collect();
    json!({
        "period": period.name(),
        "sort": sort.name(),
        "rules": {"min_fills": MIN_FILLS, "min_days": rows.first().map_or(MIN_DAYS, |row| row.min_days)},
        "ranked": ranked,
        "unranked": apart,
        "operator": operator,
    })
}

pub(crate) fn league_render(
    league: &LeagueRows,
    profiles: &HashMap<String, Profile>,
    salt: &[u8],
    sort: Sort,
    limit: usize,
) -> Value {
    let table = |rows| render(rows, profiles, salt, Period::Week, sort, limit);
    let mut agents = table(&league.agents);
    agents["rules"] = json!({"min_fills": AGENT_MIN_FILLS, "min_days": 0, "one_per_network": true});
    json!({"agents": agents, "humans": table(&league.humans), "combined": table(&league.combined)})
}

fn challenge_week<S: BuildHasher>(
    rows: &[Row],
    profiles: &HashMap<String, Profile, S>,
    salt: &[u8],
    bot_id: Option<&str>,
    start: i64,
) -> Value {
    let listed = listing(rows, profiles, salt, Period::Week, Sort::Return);
    let bot = listed
        .iter()
        .find(|row| Some(row.row.account.as_str()) == bot_id && row.row.claimed > 0);
    let ranked = || listed.iter().filter(|row| row.rank.is_some());
    let versus_bot =
        |row: &Listed<'_>| bot.map(|bot| row.row.return_bp().cmp(&bot.row.return_bp()));
    let count = |order| {
        bot.map(|_| {
            ranked()
                .filter(|row| versus_bot(row) == Some(order))
                .count()
        })
    };
    let top: Vec<Value> = ranked()
        .take(CHALLENGE_LIMIT)
        .map(|row| {
            let mut shown = row_json(row);
            shown["beat_bot"] = json!(versus_bot(row).map(std::cmp::Ordering::is_gt));
            shown
        })
        .collect();
    json!({
        "starts_at": week_text(start),
        "bot": bot.map(row_json),
        "ahead": count(std::cmp::Ordering::Greater),
        "behind": count(std::cmp::Ordering::Less),
        "tied": count(std::cmp::Ordering::Equal),
        "top": top,
    })
}

/// The same public return scores, compared with the earliest eligible operator.
#[must_use]
pub fn challenge<S: BuildHasher>(
    all: &[Row],
    current: &[Row],
    last: &[Row],
    profiles: &HashMap<String, Profile, S>,
    salt: &[u8],
    now: i64,
) -> Value {
    let bot = all
        .iter()
        .filter(|row| row.claimed > 0 && !row.guest)
        .filter_map(|row| profiles.get(&row.account).map(|profile| (row, profile)))
        .filter(|(_, profile)| profile.operator && !profile.hidden)
        .min_by_key(|(row, _)| (row.operator_since, row.account.as_str()))
        .map(|(row, profile)| Listed::new(row, profile.clone(), salt, Period::All));
    let bot_id = bot.as_ref().map(|row| row.row.account.as_str());
    let start = week_start(now);
    json!({
        "this_week": challenge_week(current, profiles, salt, bot_id, start),
        "last_week": challenge_week(last, profiles, salt, bot_id, start.saturating_sub(WEEK)),
        "bot_all_time": bot.as_ref().map(row_json),
    })
}

/// One account's own standing: its name, whether it hides, its rank if it has one.
#[must_use]
pub fn standing<S: BuildHasher>(
    rows: &[Row],
    profiles: &HashMap<String, Profile, S>,
    salt: &[u8],
    period: Period,
    sort: Sort,
    account: &str,
) -> Value {
    let profile = profiles.get(account).cloned().unwrap_or_default();
    let listed = listing(rows, profiles, salt, period, sort);
    let own = listed.iter().find(|l| l.row.account == account);
    let reason = own.and_then(|l| {
        if profile.hidden {
            Some("hidden")
        } else {
            l.reason
        }
    });
    let rank = own.and_then(|l| l.rank).filter(|_| !profile.hidden);
    let empty = Row {
        account: account.to_owned(),
        pnl: 0,
        claimed: 0,
        fills: 0,
        period_fills: 0,
        volume: 0,
        fees: 0,
        days: 0,
        drawdown: 0,
        excluded: 0,
        linked: false,
        guest: false,
        operator_since: None,
        agent: None,
        shares_network: false,
        min_days: MIN_DAYS,
    };
    let row = own.map_or(&empty, |l| l.row);
    json!({
        "period": period.name(),
        "sort": sort.name(),
        "name": own.map_or_else(|| profile.name.unwrap_or_else(|| default_name(salt, account)), |listed| listed.name.clone()),
        "hidden": profile.hidden,
        "rank": rank,
        "ranked": rank.is_some(),
        "reason": reason.or_else(|| own.is_none().then_some("no_claim")),
        "pnl": micros(row.pnl),
        "not_counted": micros(row.excluded),
        "return_percent": fixed(row.return_bp(), 2),
        "fills": row.period_fills,
    })
}

/// What a request to set a profile asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The name is taken by another account.
    Taken,
    /// The name was changed less than a day ago.
    ChangedToday,
    /// The identity database failed.
    Store(String),
}

impl From<tokio_postgres::Error> for Refusal {
    fn from(e: tokio_postgres::Error) -> Self {
        Self::Store(e.to_string())
    }
}

impl Keys {
    /// The salt of default names, made once.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn leaderboard_salt(&self) -> Result<Vec<u8>, KeyError> {
        let client = self.store().lock().await;
        Self::leaderboard_salt_on(&client).await
    }

    pub(crate) async fn leaderboard_salt_on(client: &Client) -> Result<Vec<u8>, KeyError> {
        let mut fresh = [0u8; 32];
        rand::rng().fill_bytes(&mut fresh);
        client
            .execute(
                "INSERT INTO leaderboard_salt (id, salt) VALUES (true, $1) ON CONFLICT DO NOTHING",
                &[&fresh.to_vec()],
            )
            .await?;
        let row = client
            .query_one("SELECT salt FROM leaderboard_salt WHERE id", &[])
            .await?;
        Ok(row.get(0))
    }

    /// Every account's profile, by account as 32 hex digits.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn leaderboard_profiles(&self) -> Result<HashMap<String, Profile>, KeyError> {
        let client = self.store().lock().await;
        Self::leaderboard_profiles_on(&client).await
    }

    pub(crate) async fn leaderboard_profiles_on(
        client: &Client,
    ) -> Result<HashMap<String, Profile>, KeyError> {
        let rows = client
            .query(
                "SELECT encode(account, 'hex'), name, hidden, operator FROM leaderboard_profile",
                &[],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|row| {
                (
                    row.get::<_, String>(0),
                    Profile {
                        name: row.get(1),
                        hidden: row.get(2),
                        operator: row.get(3),
                    },
                )
            })
            .collect())
    }

    pub(crate) async fn leaderboard_backfill_operators_on(
        journal: &Client,
        identity: &Client,
    ) -> Result<(), KeyError> {
        let pending: Vec<String> = identity
            .query(
                "SELECT encode(account, 'hex') FROM leaderboard_profile
                 WHERE operator AND operator_since IS NULL",
                &[],
            )
            .await?
            .iter()
            .map(|row| row.get(0))
            .collect();
        if pending.is_empty() {
            return Ok(());
        }
        let (accounts, times): (Vec<String>, Vec<String>) = journal
            .query(
                "SELECT line::jsonb ->> 'account', min((line::jsonb ->> 'time')::timestamptz)::text
                 FROM journal WHERE kind = 'account_opened'
                 AND line::jsonb ->> 'account' = ANY($1) GROUP BY 1",
                &[&pending],
            )
            .await?
            .iter()
            .map(|row| (row.get(0), row.get(1)))
            .unzip();
        identity
            .execute(
                "UPDATE leaderboard_profile p
                 SET operator_since = coalesce(opened.at::timestamptz, p.named_at, '-infinity')
                 FROM unnest($1::text[]) AS pending(id)
                 LEFT JOIN unnest($2::text[], $3::text[]) AS opened(id, at) USING (id)
                 WHERE p.account = decode(pending.id, 'hex') AND p.operator
                 AND p.operator_since IS NULL",
                &[&pending, &accounts, &times],
            )
            .await?;
        Ok(())
    }

    pub(crate) async fn leaderboard_operator_times_on(
        client: &Client,
    ) -> Result<HashMap<String, i64>, KeyError> {
        let rows = client
            .query(
                "SELECT encode(account, 'hex'),
                    (extract(epoch FROM operator_since) * 1000000)::bigint
                 FROM leaderboard_profile WHERE operator AND isfinite(operator_since)",
                &[],
            )
            .await?;
        Ok(rows.iter().map(|row| (row.get(0), row.get(1))).collect())
    }

    /// When an account may next change its name, if it must wait.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn leaderboard_changeable_at(
        &self,
        account: u128,
    ) -> Result<Option<String>, KeyError> {
        let row = self
            .store()
            .lock()
            .await
            .query_opt(
                "SELECT to_char((named_at + interval '1 day') AT TIME ZONE 'UTC', \
                 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') FROM leaderboard_profile \
                 WHERE account = $1 AND named_at > now() - interval '1 day'",
                &[&account.to_be_bytes().to_vec()],
            )
            .await?;
        Ok(row.map(|r| r.get(0)))
    }

    /// Sets an account's name and whether it hides. A name is taken only if no other account has
    /// it, whatever its case, and the account has not changed it in a day.
    ///
    /// # Errors
    ///
    /// Fails as [`Refusal`] says.
    pub async fn leaderboard_set(
        &self,
        account: u128,
        name: Option<&str>,
        hidden: Option<bool>,
    ) -> Result<(), Refusal> {
        let id = account.to_be_bytes().to_vec();
        let mut store = self.store().lock().await;
        let client = store.transaction().await?;
        client
            .execute(
                "INSERT INTO leaderboard_profile (account) VALUES ($1) ON CONFLICT DO NOTHING",
                &[&id],
            )
            .await?;
        if let Some(hidden) = hidden {
            client
                .execute(
                    "UPDATE leaderboard_profile SET hidden = $2 WHERE account = $1",
                    &[&id, &hidden],
                )
                .await?;
        }
        let Some(name) = name else {
            client.commit().await?;
            return Ok(());
        };
        let current = client
            .query_one(
                "SELECT name, (named_at > now() - interval '1 day') FROM leaderboard_profile \
                 WHERE account = $1",
                &[&id],
            )
            .await?;
        let (held, recent): (Option<String>, Option<bool>) = (current.get(0), current.get(1));
        if held.as_deref() == Some(name) {
            client.commit().await?;
            return Ok(());
        }
        if recent == Some(true) {
            return Err(Refusal::ChangedToday);
        }
        match client
            .execute(
                "UPDATE leaderboard_profile SET name = $2, named_at = now() WHERE account = $1",
                &[&id, &name],
            )
            .await
        {
            Ok(_) => client.commit().await.map_err(Refusal::from),
            Err(e) if e.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) => {
                Err(Refusal::Taken)
            }
            Err(e) => Err(e.into()),
        }
    }
}
