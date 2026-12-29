//! The leaderboard of profit and loss on test money (plan 1zzj): a fold over the journal's
//! records, the ranking rules, the public names, and the small table that keeps the names.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::BuildHasher;
use std::time::Duration;

use rand::Rng;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::keys::{KeyError, Keys};

/// The fills an account needs before it is ranked.
pub const MIN_FILLS: u64 = 10;
/// The distinct UTC days with a fill an account needs before it is ranked.
pub const MIN_DAYS: u64 = 2;
/// The ranked rows a board answers when no limit is asked for.
pub const DEFAULT_LIMIT: usize = 50;
/// The most rows a list may hold.
pub const MAX_LIMIT: usize = 200;
/// How long a folded board is served before the next read of the journal.
pub const REFRESH: Duration = fbx_budget::LEADERBOARD_REFRESH;
/// The records the fold reads, a page at a time.
pub const PAGE: i64 = 5_000;
/// The kinds of journal record the fold reads.
pub const KINDS: [&str; 5] = [
    "account_opened",
    "faucet_credit",
    "balance",
    "fill",
    "order_accepted",
];

const HOUR: i64 = 3_600_000_000;
const DAY: i64 = 24 * HOUR;
const KEEP: i64 = 8 * DAY;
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
    /// The last seven days.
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

    const fn span(self) -> Option<i64> {
        match self {
            Self::All => None,
            Self::Day => Some(DAY),
            Self::Week => Some(7 * DAY),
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
    /// Whether the account is the operator's bot.
    pub operator: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct Hour {
    pnl: Option<i128>,
    fills: u64,
    volume: u128,
}

#[derive(Debug, Default)]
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
}

fn worth(sats: i128, ticks: u64) -> i128 {
    sats.saturating_mul(i128::from(ticks)) / SATS_PER_LOT
}

fn hour_of(time: i64) -> i64 {
    time.div_euclid(HOUR).saturating_mul(HOUR)
}

impl Entry {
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
#[derive(Debug, Clone)]
pub struct Row {
    /// The account, as 32 hex digits. It never leaves [`render`].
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
}

impl Row {
    fn reason(&self, period: Period) -> Option<&'static str> {
        if self.claimed <= 0 {
            Some("no_claim")
        } else if self.fills == 0 {
            Some("never_traded")
        } else if self.fills < MIN_FILLS {
            Some("needs_fills")
        } else if self.days < MIN_DAYS {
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
#[derive(Debug, Default)]
pub struct Board {
    reference: Option<u64>,
    moved: bool,
    at: i64,
    started: bool,
    accounts: BTreeMap<String, Entry>,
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
            self.at = time;
            self.started = true;
        }
        let body = &record["body"];
        let account = record["account"].as_str();
        match (kind, account) {
            ("order_accepted", _) => {
                if let Some(ticks) = body["reference"].as_u64() {
                    self.refer(ticks);
                }
            }
            ("account_opened", Some(account)) => {
                self.accounts.entry(account.to_owned()).or_default();
            }
            ("faucet_credit", Some(account)) => self.claim(account, time, body)?,
            ("balance", Some(account)) => {
                let slot = asset_slot(body["asset"].as_str().unwrap_or_default());
                if let (Some(slot), Some(entry)) = (slot, self.accounts.get_mut(account)) {
                    entry.held[slot] = amount(body, "available")?
                        .saturating_add(amount(body, "reserved")?)
                        .saturating_add(amount(body, "held")?);
                    entry.dirty = true;
                }
            }
            ("fill", Some(account)) => {
                let lots = i128::from(body["lots"].as_u64().ok_or("a fill without lots")?);
                let price = body["price"].as_u64().ok_or("a fill without a price")?;
                let fee = body["fee"].as_u64().ok_or("a fill without a fee")?;
                let entry = self.accounts.entry(account.to_owned()).or_default();
                let value = u128::try_from(lots.saturating_mul(i128::from(price))).unwrap_or(0);
                entry.fills = entry.fills.saturating_add(1);
                entry.volume = entry.volume.saturating_add(value);
                entry.fees = entry.fees.saturating_add(u128::from(fee));
                entry.days.insert(time.div_euclid(DAY));
                let hour = entry.hours.entry(hour_of(time)).or_default();
                hour.fills = hour.fills.saturating_add(1);
                hour.volume = hour.volume.saturating_add(value);
            }
            _ => {}
        }
        Ok(())
    }

    fn refer(&mut self, ticks: u64) {
        if self.reference == Some(ticks) {
            return;
        }
        self.reference = Some(ticks);
        self.moved = true;
        for entry in self.accounts.values_mut() {
            if entry.unpriced != 0 {
                entry.claimed = entry.claimed.saturating_add(worth(entry.unpriced, ticks));
                entry.unpriced = 0;
                entry.dirty = true;
            }
        }
    }

    fn claim(&mut self, account: &str, time: i64, body: &Value) -> Result<(), String> {
        let reference = self.reference;
        let entry = self.accounts.entry(account.to_owned()).or_default();
        for credit in body["credits"]
            .as_array()
            .ok_or("a claim without credits")?
        {
            let sats = amount(credit, "amount")?;
            match asset_slot(credit["asset"].as_str().unwrap_or_default()) {
                Some(0) => entry.claimed = entry.claimed.saturating_add(sats),
                Some(_) => match reference {
                    Some(ticks) => entry.claimed = entry.claimed.saturating_add(worth(sats, ticks)),
                    None => entry.unpriced = entry.unpriced.saturating_add(sats),
                },
                None => {}
            }
        }
        entry.first_claim.get_or_insert(time);
        entry.dirty = true;
        Ok(())
    }

    fn settle(&mut self) {
        let Some(ticks) = self.reference else {
            return;
        };
        let moved = std::mem::take(&mut self.moved);
        let at = self.at;
        for entry in self.accounts.values_mut() {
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

    /// Each account's standing at `now` (microseconds since 1970), with BTC at `reference`
    /// ticks, or at the last one the fold saw.
    #[must_use]
    pub fn rows(&self, reference: Option<u64>, period: Period, now: i64) -> Vec<Row> {
        let ticks = reference.or(self.reference).unwrap_or(0);
        let cut = period.span().map(|span| hour_of(now.saturating_sub(span)));
        self.accounts
            .iter()
            .map(|(account, entry)| {
                let pnl_all = entry.pnl(ticks);
                let (pnl, period_fills, volume) =
                    cut.map_or((pnl_all, entry.fills, entry.volume), |cut| {
                        let start = entry
                            .hours
                            .range(..cut)
                            .rev()
                            .find_map(|(_, hour)| hour.pnl)
                            .unwrap_or(entry.base);
                        let (fills, volume) = entry.hours.range(cut..).fold(
                            (0u64, 0u128),
                            |(fills, volume), (_, hour)| {
                                (
                                    fills.saturating_add(hour.fills),
                                    volume.saturating_add(hour.volume),
                                )
                            },
                        );
                        (pnl_all.saturating_sub(start), fills, volume)
                    });
                Row {
                    account: account.clone(),
                    pnl,
                    claimed: entry.claimed,
                    fills: entry.fills,
                    period_fills,
                    volume,
                    fees: entry.fees,
                    days: u64::try_from(entry.days.len()).unwrap_or(u64::MAX),
                    drawdown: entry.drawdown,
                }
            })
            .collect()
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

fn fixed(value: i128, places: u32) -> String {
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
    let squeezed: String = lower.chars().filter(|c| *c != '-').collect();
    if BLOCKED.iter().any(|word| squeezed.contains(word)) {
        return Err(NameFault::Blocked);
    }
    Ok(())
}

struct Listed<'a> {
    row: &'a Row,
    name: String,
    reason: Option<&'static str>,
    operator: bool,
    hidden: bool,
    rank: Option<u64>,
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
            let profile = profiles.get(&row.account).cloned().unwrap_or_default();
            let reason = if profile.operator {
                Some("operator")
            } else {
                row.reason(period)
            };
            Listed {
                row,
                name: profile
                    .name
                    .unwrap_or_else(|| default_name(salt, &row.account)),
                reason,
                operator: profile.operator,
                hidden: profile.hidden,
                rank: None,
            }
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

fn row_json(l: &Listed<'_>) -> Value {
    json!({
        "rank": l.rank,
        "name": l.name,
        "pnl": micros(l.row.pnl),
        "return_percent": fixed(l.row.return_bp(), 2),
        "risk_score": fixed(l.row.risk_milli(), 3),
        "fills": l.row.period_fills,
        "volume": micros(i128::try_from(l.row.volume).unwrap_or(i128::MAX)),
        "fees": micros(i128::try_from(l.row.fees).unwrap_or(i128::MAX)),
        "days": l.row.days,
        "reason": l.reason,
        "operator": l.operator,
    })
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
        "rules": {"min_fills": MIN_FILLS, "min_days": MIN_DAYS},
        "ranked": ranked,
        "unranked": apart,
        "operator": operator,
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
    };
    let row = own.map_or(&empty, |l| l.row);
    json!({
        "period": period.name(),
        "sort": sort.name(),
        "name": profile.name.unwrap_or_else(|| default_name(salt, account)),
        "hidden": profile.hidden,
        "rank": rank,
        "ranked": rank.is_some(),
        "reason": reason.or_else(|| own.is_none().then_some("no_claim")),
        "pnl": micros(row.pnl),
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
        let mut fresh = [0u8; 32];
        rand::rng().fill_bytes(&mut fresh);
        let client = self.store().lock().await;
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
        let rows = self
            .store()
            .lock()
            .await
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
        let client = self.store().lock().await;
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
            Ok(_) => Ok(()),
            Err(e) if e.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) => {
                Err(Refusal::Taken)
            }
            Err(e) => Err(e.into()),
        }
    }
}

/// The board the API keeps between refreshes.
#[derive(Debug, Default)]
pub struct Cache {
    /// The fold.
    pub board: Board,
    /// The highest journal sequence folded.
    pub cursor: u64,
    /// When the journal was last read.
    pub refreshed: Option<std::time::Instant>,
    /// The salt of default names, empty until it is read.
    pub salt: Vec<u8>,
}
