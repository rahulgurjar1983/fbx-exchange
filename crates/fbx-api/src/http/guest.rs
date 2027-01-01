use std::net::IpAddr;
use std::sync::{Arc, OnceLock};

use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::Response;
use fbx_core::AccountId;
use fbx_server::Request;
use serde_json::json;
use tokio_postgres::{Client, Transaction, error::SqlState};

use crate::keys::{KeyError, Keys, Scope};
use crate::signing;

use super::{
    ANSWER_WAIT, Answer, ApiError, AppState, Peer, STORE, SessionConfig, Shared, address_unit,
    bad_body, canonical, claim_faucet, csrf_ok, now_millis, unhex32, wide_unit,
};
use rand::RngExt;
use sha2::{Digest, Sha256};

const COOKIE: &str = "fbx_guest";
const HOST_COOKIE: &str = "__Host-fbx_guest";
const LOCKS: usize = 64;
const LAST_ORDER: &str = "SELECT line::jsonb ->> 'time' FROM journal \
    WHERE (line::jsonb ->> 'account') = $1 AND kind = 'order_accepted' \
    ORDER BY seq DESC LIMIT 1";
const ACCEPTED_ORDER: &str = "SELECT line::jsonb ->> 'time' FROM journal \
    WHERE seq = $1 AND (line::jsonb ->> 'account') = $2 AND kind = 'order_accepted'";
const IDLE: &str = "($2::bigint * interval '1 second')";

pub(super) struct Guests {
    locks: [tokio::sync::Mutex<()>; LOCKS],
    pub(super) worker: OnceLock<()>,
}

impl Default for Guests {
    fn default() -> Self {
        Self {
            locks: std::array::from_fn(|_| tokio::sync::Mutex::new(())),
            worker: OnceLock::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StateOf {
    Active,
    Idle,
    Closing,
    Closed,
}

struct Guest {
    account: AccountId,
    state: StateOf,
}

fn account_from(bytes: Vec<u8>) -> Result<AccountId, KeyError> {
    let bytes = bytes
        .try_into()
        .map_err(|_bad| KeyError::Other("an account of the wrong length".into()))?;
    Ok(AccountId::new(u128::from_be_bytes(bytes)))
}

fn idle_seconds() -> i64 {
    i64::try_from(fbx_budget::GUEST_IDLE.as_secs()).unwrap_or(i64::MAX)
}

fn cookie_seconds() -> i64 {
    i64::try_from(fbx_budget::GUEST_COOKIE_LIFETIME.as_secs()).unwrap_or(i64::MAX)
}

struct Slot {
    kind: &'static str,
    subject: String,
    window: String,
}

enum Admission {
    Admitted {
        identity: String,
        account: AccountId,
        slots: Vec<Slot>,
    },
    Refused(&'static str),
}

async fn reserve_guest_slots(
    tx: &Transaction<'_>,
    client: IpAddr,
    unit: &str,
    api: bool,
) -> Result<Result<Vec<Slot>, &'static str>, KeyError> {
    let wide = wide_unit(client).map(|ip| ip.to_string());
    let mut limits = if api {
        vec![
            ("api_day", "", "day", fbx_budget::API_GUESTS_PER_DAY),
            (
                "api_unit_day",
                unit,
                "day",
                fbx_budget::API_GUESTS_PER_UNIT_DAY,
            ),
        ]
    } else {
        vec![
            ("day", "", "day", fbx_budget::GUESTS_PER_DAY),
            ("unit_hour", unit, "hour", fbx_budget::GUESTS_PER_UNIT_HOUR),
            ("unit_day", unit, "day", fbx_budget::GUESTS_PER_UNIT_DAY),
        ]
    };
    if let Some(wide) = wide.as_deref() {
        if api {
            limits.push((
                "api_wide_day",
                wide,
                "day",
                fbx_budget::API_GUESTS_PER_WIDE_DAY,
            ));
        } else {
            limits.extend([
                ("wide_hour", wide, "hour", fbx_budget::GUESTS_PER_WIDE_HOUR),
                ("wide_day", wide, "day", fbx_budget::GUESTS_PER_WIDE_DAY),
            ]);
        }
    }
    let mut slots = Vec::with_capacity(limits.len());
    for (kind, subject, window, ceiling) in limits {
        let taken = tx
            .query_opt(
                "INSERT INTO guest_quota (kind, subject, window_start, n) \
             VALUES ($1, $2, date_trunc($3, now(), 'UTC'), 1) \
             ON CONFLICT (kind, subject, window_start) DO UPDATE SET n = guest_quota.n + 1 \
             WHERE guest_quota.n < $4 RETURNING window_start::text",
                &[&kind, &subject, &window, &ceiling],
            )
            .await?;
        let Some(row) = taken else {
            return Ok(Err(kind));
        };
        slots.push(Slot {
            kind,
            subject: subject.to_owned(),
            window: row.get(0),
        });
    }
    Ok(Ok(slots))
}

impl Keys {
    async fn create_guest(
        &self,
        client: IpAddr,
        cookie: Option<&[u8]>,
    ) -> Result<Admission, KeyError> {
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        tx.execute(
            "DELETE FROM guest_quota WHERE window_start < date_trunc('day', now(), 'UTC')",
            &[],
        )
        .await?;
        let unit = address_unit(client).to_string();
        let api = cookie.is_none();
        let slots = match reserve_guest_slots(&tx, client, &unit, api).await? {
            Ok(slots) => slots,
            Err(kind) => {
                tx.rollback().await?;
                return Ok(Admission::Refused(kind));
            }
        };
        let raw = signing::hex(&rand::rng().random::<[u8; 16]>());
        let identity = format!(
            "{}-{}-{}-{}-{}",
            &raw[..8],
            &raw[8..12],
            &raw[12..16],
            &raw[16..20],
            &raw[20..]
        );
        let drawn = crate::keys::outside_ledgers(|| rand::rng().random());
        let account = drawn.to_be_bytes();
        tx.execute(
            "INSERT INTO account (identity, account, state) VALUES ($1, $2, 'opening')",
            &[&identity, &account.as_slice()],
        )
        .await?;
        tx.execute(
            "INSERT INTO guest_account (account, cookie_hash) VALUES ($1, $2)",
            &[&account.as_slice(), &cookie],
        )
        .await?;
        if api {
            tx.execute(
                "INSERT INTO api_guest (account) VALUES ($1)",
                &[&account.as_slice()],
            )
            .await?;
        }
        tx.execute(
            "INSERT INTO competition_network (identity, network) VALUES ($1, $2::text::inet)",
            &[&identity, &unit],
        )
        .await?;
        self.finish(tx).await?;
        Ok(Admission::Admitted {
            identity,
            account: AccountId::new(drawn),
            slots,
        })
    }

    async fn guest_release(&self, account: AccountId, slots: &[Slot]) -> Result<bool, KeyError> {
        let bytes = account.get().to_be_bytes();
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        let unfunded = tx
            .query_opt(
                "SELECT 1 FROM guest_account WHERE account = $1 AND state = 'active' \
                 AND NOT claim_reserved FOR UPDATE",
                &[&bytes.as_slice()],
            )
            .await?
            .is_some();
        if !unfunded {
            return Ok(false);
        }
        tx.execute(
            "DELETE FROM api_guest WHERE account = $1",
            &[&bytes.as_slice()],
        )
        .await?;
        tx.execute(
            "DELETE FROM guest_account WHERE account = $1",
            &[&bytes.as_slice()],
        )
        .await?;
        for slot in slots {
            tx.execute(
                "DELETE FROM guest_quota WHERE kind = $1 AND subject = $2 \
                 AND window_start = $3::text::timestamptz AND n <= 1",
                &[&slot.kind, &slot.subject, &slot.window],
            )
            .await?;
            tx.execute(
                "UPDATE guest_quota SET n = n - 1 WHERE kind = $1 AND subject = $2 \
                 AND window_start = $3::text::timestamptz AND n > 1",
                &[&slot.kind, &slot.subject, &slot.window],
            )
            .await?;
        }
        self.finish(tx).await?;
        Ok(true)
    }

    async fn guest_lookup(&self, cookie: bool, value: &[u8]) -> Result<Option<Guest>, KeyError> {
        let column = if cookie { "cookie_hash" } else { "account" };
        let lifetime = if cookie {
            " AND created_at > now() - ($3::bigint * interval '1 second')"
        } else {
            ""
        };
        let sql = format!(
            "SELECT account, state, activity_at <= now() - {IDLE} \
             FROM guest_account WHERE {column} = $1 AND state <> 'upgraded'{lifetime}"
        );
        let db = self.store().lock().await;
        let found = if cookie {
            db.query_opt(&sql, &[&value, &idle_seconds(), &cookie_seconds()])
                .await?
        } else {
            db.query_opt(&sql, &[&value, &idle_seconds()]).await?
        };
        found
            .map(|row| {
                let state = match (row.get::<_, &str>(1), row.get::<_, bool>(2)) {
                    ("active", false) => StateOf::Active,
                    ("active", true) => StateOf::Idle,
                    ("closing", _) => StateOf::Closing,
                    _ => StateOf::Closed,
                };
                Ok(Guest {
                    account: account_from(row.get(0))?,
                    state,
                })
            })
            .transpose()
    }

    async fn guest_claim(&self, account: AccountId, reserve: bool) -> Result<bool, KeyError> {
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        let changed = tx
            .execute(
                "UPDATE guest_account SET claim_reserved = $2 \
             WHERE account = $1 AND state = 'active' AND claim_reserved <> $2",
                &[&account.get().to_be_bytes().as_slice(), &reserve],
            )
            .await?
            == 1;
        self.finish(tx).await?;
        Ok(changed)
    }

    async fn guest_claimed(&self, account: AccountId) -> Result<bool, KeyError> {
        Ok(self
            .store()
            .lock()
            .await
            .query_one(
                "SELECT claim_reserved FROM guest_account WHERE account = $1",
                &[&account.get().to_be_bytes().as_slice()],
            )
            .await?
            .get(0))
    }

    async fn guest_candidates(&self) -> Result<Vec<AccountId>, KeyError> {
        let sql = format!(
            "SELECT account FROM guest_account WHERE state = 'closing' OR \
             (state = 'active' AND activity_at <= now() - {IDLE}) \
             ORDER BY activity_at, account LIMIT $1"
        );
        self.store()
            .lock()
            .await
            .query(&sql, &[&fbx_budget::GUEST_SWEEP_BATCH, &idle_seconds()])
            .await?
            .into_iter()
            .map(|row| account_from(row.get(0)))
            .collect()
    }

    async fn guest_activity(&self, account: AccountId, at: &str) -> Result<(), KeyError> {
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        tx.execute(
            "UPDATE guest_account SET activity_at = greatest(activity_at, $2::text::timestamptz) \
             WHERE account = $1 AND state = 'active'",
            &[&account.get().to_be_bytes().as_slice(), &at],
        )
        .await?;
        self.finish(tx).await
    }

    async fn guest_close_state(&self, account: AccountId, closed: bool) -> Result<(), KeyError> {
        let (from, to) = if closed {
            ("closing", "closed")
        } else {
            ("active", "closing")
        };
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        tx.execute(
            "UPDATE guest_account SET state = $3, cookie_hash = NULL WHERE account = $1 AND state = $2",
            &[&account.get().to_be_bytes().as_slice(), &from, &to],
        ).await?;
        if closed {
            tx.execute(
                "UPDATE api_key SET state = 'revoked' WHERE account = $1 AND state <> 'revoked'",
                &[&account.get().to_be_bytes().as_slice()],
            )
            .await?;
        }
        self.finish(tx).await
    }

    async fn guest_attach(&self, account: AccountId, identity: &str) -> Result<bool, KeyError> {
        let bytes = account.get().to_be_bytes();
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        let row = tx
            .query_opt(
                "SELECT a.identity FROM guest_account g JOIN account a USING (account) \
                 WHERE g.account = $1 AND g.state = 'active' \
                 AND (g.upgrade_identity IS NULL OR g.upgrade_identity = $2) FOR UPDATE OF g, a",
                &[&bytes.as_slice(), &identity],
            )
            .await?;
        let Some(row) = row else {
            return Ok(false);
        };
        let prior: &str = row.get(0);
        let saved = tx
            .execute(
                "UPDATE account SET identity = $2 WHERE account = $1",
                &[&bytes.as_slice(), &identity],
            )
            .await;
        if saved
            .as_ref()
            .is_err_and(|error| error.code() == Some(&SqlState::UNIQUE_VIOLATION))
        {
            return Ok(false);
        }
        saved?;
        tx.execute(
            "INSERT INTO competition_network (identity, network) \
             SELECT $2, network FROM competition_network WHERE identity = $1 ON CONFLICT DO NOTHING",
            &[&prior, &identity],
        ).await?;
        if prior != identity {
            tx.execute(
                "DELETE FROM competition_network WHERE identity = $1",
                &[&prior],
            )
            .await?;
        }
        tx.execute(
            "UPDATE guest_account SET upgrade_identity = $2 WHERE account = $1",
            &[&bytes.as_slice(), &identity],
        )
        .await?;
        self.finish(tx).await?;
        Ok(true)
    }

    async fn guest_for_upgrade(&self, identity: &str) -> Result<Option<AccountId>, KeyError> {
        self.store().lock().await.query_opt(
            "SELECT account FROM guest_account WHERE upgrade_identity = $1 AND state <> 'upgraded'",
            &[&identity],
        ).await?.map(|row| account_from(row.get(0))).transpose()
    }

    pub(super) async fn holds_full_account(&self, identity: &str) -> Result<bool, KeyError> {
        Ok(self
            .store()
            .lock()
            .await
            .query_opt(
                "SELECT 1 FROM account a WHERE a.identity = $1 AND NOT EXISTS (\
                 SELECT 1 FROM guest_account g WHERE g.account = a.account \
                 AND g.upgrade_identity = a.identity AND g.state <> 'upgraded')",
                &[&identity],
            )
            .await?
            .is_some())
    }

    pub(super) async fn guest_email_attached(&self, account: AccountId) -> Result<bool, KeyError> {
        Ok(self
            .store()
            .lock()
            .await
            .query_one(
                "SELECT upgrade_identity IS NOT NULL FROM guest_account WHERE account = $1",
                &[&account.get().to_be_bytes().as_slice()],
            )
            .await?
            .get(0))
    }

    async fn guest_promote(&self, account: AccountId, identity: &str) -> Result<bool, KeyError> {
        let bytes = account.get().to_be_bytes();
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        let promoted = tx
            .execute(
                "UPDATE guest_account SET state = 'upgraded', cookie_hash = NULL \
             WHERE account = $1 AND upgrade_identity = $2 AND state IN ('active', 'closed')",
                &[&bytes.as_slice(), &identity],
            )
            .await?
            == 1;
        if promoted {
            tx.execute(
                "UPDATE api_key SET state = 'revoked' WHERE account = $1",
                &[&bytes.as_slice()],
            )
            .await?;
        }
        self.finish(tx).await?;
        Ok(promoted)
    }

    pub(super) async fn guest_board_on(
        client: &Client,
    ) -> Result<std::collections::HashSet<String>, KeyError> {
        let rows = client
            .query(
                "SELECT encode(account, 'hex') FROM guest_account WHERE state <> 'upgraded'",
                &[],
            )
            .await?;
        Ok(rows.into_iter().map(|row| row.get(0)).collect())
    }
}

fn cookie_named<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|part| part.trim().split_once('='))
        .find_map(|(found, value)| (found == name).then_some(value))
}

pub(super) fn cookie(headers: &HeaderMap) -> Option<&str> {
    cookie_named(headers, HOST_COOKIE).or_else(|| cookie_named(headers, COOKIE))
}

fn old_cookie_only(headers: &HeaderMap) -> bool {
    cookie_named(headers, HOST_COOKIE).is_none() && cookie_named(headers, COOKIE).is_some()
}

pub(super) fn is_session(session: &str) -> bool {
    session
        .strip_prefix(COOKIE)
        .is_some_and(|rest| rest.starts_with(':'))
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn closed_session() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "session",
        "the guest account is closed or the session ended",
    )
}

fn scope_refusal() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "scope",
        "guest credentials are for test-money trading",
    )
}

fn claim_used() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "faucet_used",
        "the guest faucet was already claimed",
    )
}

impl AppState {
    pub(super) fn guests_enabled(&self) -> bool {
        self.config.faucet && !(self.band.rx.borrow().2).0
    }

    fn guest_lock(&self, account: AccountId) -> &tokio::sync::Mutex<()> {
        let slot = usize::from(account.get().to_le_bytes()[0])
            .checked_rem(LOCKS)
            .unwrap_or_default();
        &self.guests.locks[slot]
    }

    async fn guest_status(&self, account: AccountId) -> Result<Option<StateOf>, ApiError> {
        self.bounded(
            STORE,
            self.keys.guest_lookup(false, &account.get().to_be_bytes()),
        )
        .await
        .map(|guest| guest.map(|row| row.state))
    }

    async fn store_guest_activity(&self, account: AccountId) -> Result<(), ApiError> {
        let found = self
            .bounded(
                STORE,
                self.journal
                    .query_opt(LAST_ORDER, &[&format!("{:032x}", account.get())]),
            )
            .await?;
        if let Some(row) = found {
            self.bounded(STORE, self.keys.guest_activity(account, row.get(0)))
                .await?;
        }
        Ok(())
    }

    async fn idle_guest_has_order(&self, account: AccountId) -> Result<bool, ApiError> {
        self.store_guest_activity(account).await?;
        Ok(self.guest_status(account).await? == Some(StateOf::Active))
    }

    pub(super) async fn guest_auth(
        &self,
        account: AccountId,
        need: Scope,
        target: &str,
    ) -> Result<(), ApiError> {
        let Some(state) = self.guest_status(account).await? else {
            return Ok(());
        };
        if !self.guests_enabled()
            || need == Scope::Withdraw
            || matches!(
                target,
                "/v1/deposit-address" | "/v1/rails" | "/v1/deposits" | "/v1/withdrawals"
            )
        {
            return Err(scope_refusal());
        }
        if state == StateOf::Active
            || (state == StateOf::Idle && self.idle_guest_has_order(account).await?)
        {
            Ok(())
        } else {
            Err(closed_session())
        }
    }

    pub(super) async fn guest_session(
        &self,
        sessions: &SessionConfig,
        headers: &HeaderMap,
        token: &str,
        need: Scope,
    ) -> Result<(AccountId, String), ApiError> {
        if !self.guests_enabled() || unhex32(token).is_none() {
            return Err(closed_session());
        }
        let guest = self
            .bounded(STORE, self.keys.guest_lookup(true, &digest(token)))
            .await?
            .ok_or_else(closed_session)?;
        if !matches!(guest.state, StateOf::Active | StateOf::Idle) {
            return Err(closed_session());
        }
        let session = format!("{COOKIE}:{token}");
        if need != Scope::Read {
            csrf_ok(sessions, headers, &session, now_millis())?;
        }
        self.guest_auth(guest.account, need, "").await?;
        Ok((guest.account, session))
    }

    pub(super) async fn guest_trade(
        &self,
        account: AccountId,
    ) -> Result<Option<tokio::sync::MutexGuard<'_, ()>>, ApiError> {
        if self.guest_status(account).await?.is_none() {
            return Ok(None);
        }
        let guard = tokio::time::timeout(self.config.lookup_bound, self.guest_lock(account).lock())
            .await
            .map_err(|_late| ApiError::unavailable("the guest account is busy"))?;
        self.gate()?;
        self.guest_auth(account, Scope::Trade, "").await?;
        Ok(Some(guard))
    }

    pub(super) async fn guest_claim_reserve(&self, account: AccountId) -> Result<(), ApiError> {
        if self
            .bounded(STORE, self.keys.guest_claim(account, true))
            .await?
        {
            Ok(())
        } else {
            Err(claim_used())
        }
    }

    pub(super) async fn guest_claim_available(&self, account: AccountId) -> Result<(), ApiError> {
        if self
            .bounded(STORE, self.keys.guest_claimed(account))
            .await?
        {
            return Err(claim_used());
        }
        Ok(())
    }

    pub(super) async fn guest_claim_return(&self, account: AccountId) {
        let _ = self
            .bounded(STORE, self.keys.guest_claim(account, false))
            .await;
    }

    pub(super) async fn guest_note_order(&self, account: AccountId, answer: &Answer) {
        if answer.status != StatusCode::OK || answer.body["reply"] != "accepted" {
            return;
        }
        let Ok(seq) = i64::try_from(answer.watermark.seq()) else {
            return;
        };
        let found = self
            .bounded(
                STORE,
                self.journal
                    .query_opt(ACCEPTED_ORDER, &[&seq, &format!("{:032x}", account.get())]),
            )
            .await;
        if let Ok(Some(row)) = found {
            let _ = self
                .bounded(STORE, self.keys.guest_activity(account, row.get(0)))
                .await;
        }
    }

    pub(super) async fn promote_guest(
        &self,
        identity: &str,
    ) -> Result<Option<AccountId>, ApiError> {
        let Some(account) = self
            .bounded(STORE, self.keys.guest_for_upgrade(identity))
            .await?
        else {
            return Ok(None);
        };
        if !self.guests_enabled() {
            return Err(scope_refusal());
        }
        let _guard =
            tokio::time::timeout(self.config.lookup_bound, self.guest_lock(account).lock())
                .await
                .map_err(|_late| ApiError::unavailable("the guest account is busy"))?;
        let Some(state) = self.guest_status(account).await? else {
            return Ok(Some(account));
        };
        self.gate()?;
        if matches!(state, StateOf::Idle | StateOf::Closing) {
            expire(self, account).await?;
        }
        if self
            .bounded(STORE, self.keys.guest_promote(account, identity))
            .await?
        {
            Ok(Some(account))
        } else {
            Err(ApiError::unavailable(
                "the guest account is finishing its closure",
            ))
        }
    }

    async fn cancel_closing_guest(&self, account: AccountId) -> Result<Answer, ApiError> {
        let answer = self.write(Request::CancelAll(account)).await?;
        if answer.status.is_success() && answer.body["queued"].as_array().is_some_and(Vec::is_empty)
        {
            self.bounded(STORE, self.keys.guest_close_state(account, true))
                .await?;
        }
        Ok(answer)
    }
}

pub(super) async fn sweep(st: Arc<AppState>) {
    let mut stop = st.stop.subscribe();
    let mut ended = st.ended.clone();
    let mut tick = tokio::time::interval(fbx_budget::GUEST_SWEEP_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    while !*stop.borrow() && ended.borrow().is_none() {
        tokio::select! {
            _ = stop.changed() => break,
            _ = ended.changed() => break,
            _ = tick.tick() => {
                if !st.guests_enabled() || st.gate().is_err() {
                    continue;
                }
                let Ok(accounts) = st.bounded(STORE, st.keys.guest_candidates()).await else {
                    continue;
                };
                for account in accounts {
                    let _guard = st.guest_lock(account).lock().await;
                    if let Err(error) = expire(&st, account).await {
                        eprintln!("fbx-exchange: guest expiry will retry: {}", error.code);
                    }
                }
            }
        }
    }
}

async fn expire(st: &AppState, account: AccountId) -> Result<(), ApiError> {
    match st.guest_status(account).await? {
        Some(StateOf::Idle) if !st.idle_guest_has_order(account).await? => {
            st.bounded(STORE, st.keys.guest_close_state(account, false))
                .await?;
        }
        Some(StateOf::Closing) => (),
        _ => return Ok(()),
    }
    st.cancel_closing_guest(account).await?;
    Ok(())
}

fn origin_ok(st: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok());
    if st
        .config
        .sessions
        .as_ref()
        .is_some_and(|config| origin == Some(config.origin.as_str()))
    {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "csrf",
            "guest creation requires the page's origin",
        ))
    }
}

fn refused_creation(api: bool) -> ApiError {
    let error = ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "guest_rate",
        if api {
            "too many API guests today; retry at midnight UTC or use the sign-up route"
        } else {
            "too many new guests from this network or exchange; try again later"
        },
    );
    if api {
        let tomorrow = time::OffsetDateTime::now_utc().date().next_day();
        error
            .with(
                "retry_at",
                json!(tomorrow.map(|day| format!("{day}T00:00:00Z"))),
            )
            .with("signup", json!("/#signup"))
    } else {
        error
    }
}

async fn create(st: &Arc<AppState>, token: Option<&str>, ip: IpAddr) -> Result<Response, ApiError> {
    let (payable, closed) = {
        let band = st.band.rx.borrow();
        ((band.2).1, (band.2).3)
    };
    if !st.guests_enabled() || (!payable && closed) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "faucet_closed",
            "the guest faucet is closed",
        ));
    }
    if !payable {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "faucet_empty",
            fbx_core::engine::Reject::FaucetEmpty.to_string(),
        ));
    }
    st.gate()?;
    let hashed = token.map(digest);
    let admission = st
        .bounded(
            STORE,
            st.keys
                .create_guest(ip, hashed.as_ref().map(<[u8; 32]>::as_slice)),
        )
        .await?;
    let (identity, guest, slots) = match admission {
        Admission::Admitted {
            identity,
            account,
            slots,
        } => (identity, account, slots),
        Admission::Refused(cap) => {
            if matches!(cap, "api_day" | "day") {
                eprintln!(
                    "{}",
                    json!({
                        "kind": "guest_cap",
                        "route": if token.is_none() { "/v1/guest" } else { "/v1/guest/browser" },
                        "cap": cap,
                    })
                );
            }
            return Err(refused_creation(token.is_none()));
        }
    };
    let claim = async {
        let opening = std::sync::atomic::AtomicBool::new(false);
        let wait = st
            .config
            .sessions
            .as_ref()
            .map_or(ANSWER_WAIT, |sessions| sessions.open_wait);
        let account = st.account_of(&identity, &opening, wait).await?;
        claim_faucet(st, account, ip, token.is_none())
            .await
            .map(|paid| (account, paid))
            .map_err(|error| {
                if error.code == "faucet_rate" {
                    error.with("signup", json!("/#signup"))
                } else {
                    error
                }
            })
    }
    .await;
    if !matches!(&claim, Ok((_, paid)) if paid.status().is_success())
        && !st
            .bounded(STORE, st.keys.guest_claimed(guest))
            .await
            .unwrap_or(true)
    {
        let _ = st
            .bounded(STORE, st.keys.guest_release(guest, &slots))
            .await;
    }
    let (account, paid) = claim?;
    if !paid.status().is_success() {
        return Ok(paid);
    }
    if let Some(token) = token {
        let mut answer = st.keys_answer(json!({"guest": true}));
        set_cookie(st, &mut answer, token)?;
        Ok(answer)
    } else {
        let (id, secret) = st
            .bounded(STORE, st.keys.create_active(account, Scope::Trade, &[]))
            .await?;
        Ok(st.keys_answer(json!({"id": signing::hex(&id), "secret": signing::hex(&secret)})))
    }
}

fn guest_client(st: &AppState, headers: &HeaderMap, peer: IpAddr) -> Result<IpAddr, ApiError> {
    let ip = st.client(headers, canonical(peer))?;
    if !st.take_peer(ip) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate",
            "too many requests from this network",
        ));
    }
    Ok(ip)
}

fn secure(st: &AppState) -> bool {
    !st.config
        .sessions
        .as_ref()
        .is_some_and(|s| s.origin.starts_with("http://"))
}

fn push_cookie(
    answer: &mut Response,
    name: &str,
    token: &str,
    secure: bool,
) -> Result<(), ApiError> {
    let secure = if secure { "; Secure" } else { "" };
    let age = if token.is_empty() { "; Max-Age=0" } else { "" };
    let value = header::HeaderValue::from_str(&format!(
        "{name}={token}; Path=/; HttpOnly; SameSite=Lax{secure}{age}"
    ))
    .map_err(|_bad| ApiError::unavailable("the guest session could not be set"))?;
    answer.headers_mut().append(header::SET_COOKIE, value);
    Ok(())
}

pub(super) fn set_cookie(
    st: &AppState,
    answer: &mut Response,
    token: &str,
) -> Result<(), ApiError> {
    if secure(st) {
        push_cookie(answer, HOST_COOKIE, token, true)?;
        if token.is_empty() {
            push_cookie(answer, COOKIE, "", true)?;
        }
        Ok(())
    } else {
        push_cookie(answer, COOKIE, token, false)
    }
}

pub(super) async fn start_guest(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !body.is_empty() {
        return st.error(bad_body("guest creation takes no body"));
    }
    if headers.contains_key(header::ORIGIN)
        || headers.contains_key(header::COOKIE)
        || headers.contains_key("sec-fetch-site")
    {
        return st.error(ApiError::new(
            StatusCode::FORBIDDEN,
            "csrf",
            "use browser guest creation from the page",
        ));
    }
    let ip = match guest_client(&st, &headers, peer.ip()) {
        Ok(ip) => ip,
        Err(e) => return st.error(e),
    };
    match create(&st, None, ip).await {
        Ok(answer) => answer,
        Err(error) => st.error(error),
    }
}

async fn resume_guest(
    st: &AppState,
    sessions: &SessionConfig,
    headers: &HeaderMap,
    token: &str,
) -> Result<Response, ApiError> {
    match st
        .guest_session(sessions, headers, token, Scope::Read)
        .await
    {
        Ok(_) => {
            let mut answer = st.keys_answer(json!({"guest": true}));
            if secure(st) && old_cookie_only(headers) {
                set_cookie(st, &mut answer, token)?;
                push_cookie(&mut answer, COOKIE, "", true)?;
            }
            Ok(answer)
        }
        Err(error) if error.status == StatusCode::UNAUTHORIZED => {
            let mut answer = st.error(error);
            set_cookie(st, &mut answer, "")?;
            Ok(answer)
        }
        Err(error) => Err(error),
    }
}

pub(super) async fn start_guest_browser(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !body.is_empty() {
        return st.error(bad_body("guest creation takes no body"));
    }
    let start = async {
        origin_ok(&st, &headers)?;
        let ip = guest_client(&st, &headers, peer.ip())?;
        let sessions = st.config.sessions.as_ref().ok_or_else(closed_session)?;
        if let Some(token) = cookie(&headers) {
            return resume_guest(&st, sessions, &headers, token).await;
        }
        if st.session(sessions, &headers).await.is_ok() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "state",
                "this browser is already signed in",
            ));
        }
        let token = signing::hex(&rand::rng().random::<[u8; 32]>());
        create(&st, Some(&token), ip).await
    };
    match start.await {
        Ok(answer) => answer,
        Err(error) => st.error(error),
    }
}

pub(super) async fn close_guest(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let close = async {
        if !body.is_empty() {
            return Err(bad_body("guest closure takes no body"));
        }
        let account = st
            .auth(&method, &uri, &headers, &body, peer, Scope::Trade)
            .await?;
        let Some(_guard) = st.guest_trade(account).await? else {
            return Err(scope_refusal());
        };
        st.gate()?;
        st.bounded(STORE, st.keys.guest_close_state(account, false))
            .await?;
        let answer = st.cancel_closing_guest(account).await;
        let mut response = match answer {
            Ok(answer) if answer.status.is_success() => st.answer(answer),
            _ => st.keys_answer(json!({"state": "closing"})),
        };
        if cookie(&headers).is_some() {
            set_cookie(&st, &mut response, "")?;
        }
        Ok(response)
    };
    match close.await {
        Ok(answer) => answer,
        Err(error) => st.error(error),
    }
}

pub(super) async fn upgrade_guest(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let upgrade = async {
        if !body.is_empty() {
            return Err(bad_body("guest upgrades take no body"));
        }
        let sessions = st.config.sessions.as_ref().ok_or_else(closed_session)?;
        if headers.contains_key("fbx-key") {
            return Err(scope_refusal());
        }
        cookie(&headers).ok_or_else(closed_session)?;
        let (account, session) = st.signed_in(sessions, &headers, peer, Scope::Trade).await?;
        if !is_session(&session) {
            return Err(closed_session());
        }
        let verified = st.kratos_session(sessions, &headers, false).await?;
        let Some(_guard) = st.guest_trade(account).await? else {
            return Err(closed_session());
        };
        if !st
            .bounded(STORE, st.keys.guest_attach(account, &verified.1))
            .await?
        {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "state",
                "this identity already has an exchange account",
            ));
        }
        let mut answer = st.keys_answer(json!({"guest": !verified.2}));
        if verified.2 {
            if !st
                .bounded(STORE, st.keys.guest_promote(account, &verified.1))
                .await?
            {
                return Err(closed_session());
            }
            set_cookie(&st, &mut answer, "")?;
        }
        Ok(answer)
    };
    match upgrade.await {
        Ok(answer) => answer,
        Err(error) => st.error(error),
    }
}
