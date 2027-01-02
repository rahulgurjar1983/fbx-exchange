//! The before-sign-in limits the `/auth/` proxy holds (spec 1i): per address unit and wide unit,
//! per identifier and per identity, with the TOTP lockout that ends an identity's sessions.
//!
//! Every table is in memory, bounded, and fails closed when full.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use governor::clock::Clock as _;
use governor::middleware::NoOpMiddleware;
use governor::state::keyed::HashMapStateStore;
use governor::{Quota, RateLimiter};
use serde_json::Value;
use std::num::NonZeroU32;

use crate::http::{MonoClock, address_unit, wide_unit};

/// The numbers the limits hold; [`Limits::default`] takes them from `fbx-budget`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Login submissions per address unit, a minute.
    pub login_per_unit: u32,
    /// Login submissions per wide unit (an IPv6 /48), a minute.
    pub login_per_wide: u32,
    /// Registration and verification submissions per address unit, a minute.
    pub join_per_unit: u32,
    /// Registration and verification submissions per wide unit, a minute.
    pub join_per_wide: u32,
    /// Failures plus submissions in flight one identifier or identity may hold in its minute.
    pub failures: u32,
    /// The keys the failure table holds.
    pub failure_keys: usize,
    /// The session cookies whose identities are remembered.
    pub remembered: usize,
    /// The session cookies remembered for one identity.
    pub remembered_per_identity: usize,
    /// The pending-lockout slots: identities still to have their sessions ended, and TOTP
    /// submissions in flight.
    pub pending: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            login_per_unit: fbx_budget::SIGN_IN_LOGINS_PER_UNIT,
            login_per_wide: fbx_budget::SIGN_IN_LOGINS_PER_WIDE,
            join_per_unit: fbx_budget::SIGN_IN_JOINS_PER_UNIT,
            join_per_wide: fbx_budget::SIGN_IN_JOINS_PER_WIDE,
            failures: fbx_budget::SIGN_IN_FAILURES,
            failure_keys: fbx_budget::SIGN_IN_FAILURE_KEYS,
            remembered: fbx_budget::SIGN_IN_REMEMBERED,
            remembered_per_identity: fbx_budget::SIGN_IN_REMEMBERED_PER_IDENTITY,
            pending: fbx_budget::SIGN_IN_PENDING,
        }
    }
}

/// What a login submission is, read from its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Login {
    /// A password step for this identifier.
    Password(String),
    /// A TOTP step, made with a session cookie.
    Totp,
}

/// Kratos's message for a wrong identifier or password (v26.2.0, spec 1i).
const WRONG_PASSWORD: u64 = 4_000_006;
/// Kratos's message for a wrong TOTP code (`ErrorValidationTOTPVerifierWrong`).
const WRONG_CODE: u64 = 4_000_008;

const PASSWORD_FIELDS: [&str; 4] = ["method", "identifier", "password", "csrf_token"];
const TOTP_FIELDS: [&str; 3] = ["method", "totp_code", "csrf_token"];

/// Reads a login body: exactly one method, and only that method's own fields, in lower case.
pub(crate) fn login_form(form: &Value) -> Result<Login, &'static str> {
    let fields = form
        .as_object()
        .ok_or("a login submission is a JSON object")?;
    let only = |own: &[&str]| fields.keys().all(|k| own.contains(&k.as_str()));
    match form["method"].as_str() {
        Some("password") if only(&PASSWORD_FIELDS) && form["password"].is_string() => {
            form["identifier"]
                .as_str()
                .map(|i| Login::Password(i.to_owned()))
                .ok_or("a password submission names its identifier")
        }
        Some("totp") if only(&TOTP_FIELDS) && form["totp_code"].is_string() => Ok(Login::Totp),
        _ => {
            Err("a login submission names password or totp as its method, with only its own fields")
        }
    }
}

/// Whether a Kratos answer is the failure a submission of this kind counts: its 400 carrying the
/// wrong-password or wrong-code message.
pub(crate) fn is_failure(status: u16, body: &[u8], login: &Login) -> bool {
    if status != 400 {
        return false;
    }
    let wanted = match login {
        Login::Password(_) => WRONG_PASSWORD,
        Login::Totp => WRONG_CODE,
    };
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    let ids = |messages: &Value| {
        messages
            .as_array()
            .is_some_and(|m| m.iter().any(|m| m["id"].as_u64() == Some(wanted)))
    };
    ids(&v["ui"]["messages"])
        || v["ui"]["nodes"]
            .as_array()
            .is_some_and(|nodes| nodes.iter().any(|n| ids(&n["messages"])))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Identifier([u8; 32]),
    Identity(String),
}

#[derive(Debug)]
struct Entry {
    failures: u32,
    in_flight: u32,
    expires: Duration,
}

pub(crate) type Keyed<K> =
    RateLimiter<K, HashMapStateStore<K>, MonoClock, NoOpMiddleware<Duration>>;

/// The address limits: `governor`'s GCRA buckets per address unit and per wide unit, each
/// holding its minute's limit and refilling it over the minute, as at most
/// `ADDRESS_BUCKETS_MAX` keys each.
#[derive(Debug)]
struct Buckets {
    units: Keyed<IpAddr>,
    wides: Keyed<IpAddr>,
}

#[derive(Debug)]
struct Remembered {
    identity: String,
    at: Duration,
    seq: u64,
}

#[derive(Debug, Default)]
struct State {
    failures: HashMap<Key, Entry>,
    remembered: HashMap<[u8; 32], Remembered>,
    order: BTreeMap<u64, [u8; 32]>,
    next: u64,
    per_identity: HashMap<String, VecDeque<[u8; 32]>>,
    reserved: usize,
    locked: HashSet<String>,
}

/// Why a submission is refused before it reaches Kratos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Over a limit: 429 `rate`.
    Rate,
    /// A TOTP step whose session cookie names no remembered identity: 401 `session`.
    Session,
}

/// A login submission admitted to Kratos: its slot in the tables until [`Tables::finish`].
#[derive(Debug)]
pub(crate) struct Ticket {
    key: Key,
    login: Login,
    identity: Option<String>,
}

impl Ticket {
    /// The identity a TOTP submission is for.
    pub(crate) fn identity(&self) -> Option<&str> {
        self.identity.as_deref()
    }
}

/// The limits' tables, shared by every request through one proxy.
#[derive(Debug)]
pub(crate) struct Tables {
    limits: Limits,
    secret: [u8; 32],
    clock: MonoClock,
    logins: Buckets,
    joins: Buckets,
    state: Mutex<State>,
}

pub(crate) fn quota(limit: u32, burst: u32, window: std::time::Duration) -> Quota {
    let limit = NonZeroU32::new(limit).unwrap_or(NonZeroU32::MIN);
    let burst = NonZeroU32::new(burst).unwrap_or(NonZeroU32::MIN);
    window
        .checked_div(limit.get())
        .and_then(Quota::with_period)
        .map_or_else(
            || Quota::per_minute(limit).allow_burst(burst),
            |q| q.allow_burst(burst),
        )
}

pub(crate) fn admitted<K: Clone + Eq + std::hash::Hash, C: governor::clock::Clock>(
    limiter: &RateLimiter<K, HashMapStateStore<K>, C, NoOpMiddleware<C::Instant>>,
    key: &K,
) -> bool {
    bucket_admission(limiter, key).is_ok()
}

pub(crate) fn bucket_admission<K: Clone + Eq + std::hash::Hash, C: governor::clock::Clock>(
    limiter: &RateLimiter<K, HashMapStateStore<K>, C, NoOpMiddleware<C::Instant>>,
    key: &K,
) -> Result<(), Option<governor::NotUntil<C::Instant>>> {
    if limiter.len() >= fbx_budget::ADDRESS_BUCKETS_MAX {
        limiter.retain_recent();
        if limiter.len() >= fbx_budget::ADDRESS_BUCKETS_MAX {
            return Err(None);
        }
    }
    limiter.check_key(key).map_err(Some)
}

impl Buckets {
    fn new(per_unit: u32, per_wide: u32, clock: &MonoClock) -> Self {
        Self {
            units: RateLimiter::hashmap_with_clock(
                quota(per_unit, per_unit, fbx_budget::SIGN_IN_WINDOW),
                clock.clone(),
            ),
            wides: RateLimiter::hashmap_with_clock(
                quota(per_wide, per_wide, fbx_budget::SIGN_IN_WINDOW),
                clock.clone(),
            ),
        }
    }

    fn take(&self, _held: &MutexGuard<'_, State>, ip: IpAddr) -> bool {
        admitted(&self.units, &address_unit(ip))
            && wide_unit(ip).is_none_or(|wide| admitted(&self.wides, &wide))
    }
}

impl Tables {
    /// Holds `limits` on `clock`, the monotonic time of the clock the service runs on.
    pub(crate) fn new(limits: Limits, secret: [u8; 32], clock: MonoClock) -> Self {
        Self {
            logins: Buckets::new(limits.login_per_unit, limits.login_per_wide, &clock),
            joins: Buckets::new(limits.join_per_unit, limits.join_per_wide, &clock),
            limits,
            secret,
            clock,
            state: Mutex::new(State::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hash(&self, bytes: &[u8]) -> [u8; 32] {
        use hmac::Mac;
        crate::signing::csrf_mac(&self.secret, bytes)
            .finalize()
            .into_bytes()
            .into()
    }

    /// Takes a registration or verification submission from `client`, or refuses it.
    pub(crate) fn join(&self, client: IpAddr) -> bool {
        let held = self.lock();
        self.joins.take(&held, client)
    }

    /// Admits a login submission from `client`, with the session cookie it carries, or refuses
    /// it; an admitted one holds its slots until [`Tables::finish`].
    pub(crate) fn admit(
        &self,
        login: Login,
        client: IpAddr,
        cookie: Option<&str>,
    ) -> Result<Ticket, Refusal> {
        let now = self.clock.now();
        let mut st = self.lock();
        if !self.logins.take(&st, client) {
            return Err(Refusal::Rate);
        }
        let (key, identity) = match &login {
            Login::Password(identifier) => (
                Key::Identifier(self.hash(identifier.to_lowercase().as_bytes())),
                None,
            ),
            Login::Totp => {
                let found = cookie.and_then(|c| {
                    st.remembered
                        .get(&self.hash(c.as_bytes()))
                        .filter(|r| now.saturating_sub(r.at) < fbx_budget::KRATOS_SESSION_LIFESPAN)
                        .map(|r| r.identity.clone())
                });
                let identity = found.ok_or(Refusal::Session)?;
                (Key::Identity(identity.clone()), Some(identity))
            }
        };
        if let Some(id) = &identity
            && (st.locked.contains(id)
                || st.reserved.saturating_add(st.locked.len()) >= self.limits.pending)
        {
            return Err(Refusal::Rate);
        }
        if !self.admit_key(&mut st, &key, now) {
            return Err(Refusal::Rate);
        }
        if identity.is_some() {
            st.reserved = st.reserved.saturating_add(1);
        }
        Ok(Ticket {
            key,
            login,
            identity,
        })
    }

    fn admit_key(&self, st: &mut State, key: &Key, now: Duration) -> bool {
        if let Some(e) = st.failures.get_mut(key) {
            if now >= e.expires {
                e.failures = 0;
            }
            if e.failures.saturating_add(e.in_flight) >= self.limits.failures {
                return false;
            }
            e.in_flight = e.in_flight.saturating_add(1);
            return true;
        }
        if st.failures.len() >= self.limits.failure_keys {
            st.failures
                .retain(|_, e| e.in_flight > 0 || (e.failures > 0 && now < e.expires));
            if st.failures.len() >= self.limits.failure_keys {
                return false;
            }
        }
        st.failures.insert(
            key.clone(),
            Entry {
                failures: 0,
                in_flight: 1,
                expires: now,
            },
        );
        true
    }

    /// Ends an admitted submission: counts a failure if it `failed`, and says whether that
    /// failure locked its identity out.
    pub(crate) fn finish(&self, ticket: &Ticket, failed: bool) -> bool {
        let now = self.clock.now();
        let mut st = self.lock();
        let mut failures = 0;
        if let Some(e) = st.failures.get_mut(&ticket.key) {
            e.in_flight = e.in_flight.saturating_sub(1);
            if now >= e.expires {
                e.failures = 0;
            }
            if failed {
                e.failures = e.failures.saturating_add(1);
                e.expires = now.checked_add(fbx_budget::SIGN_IN_WINDOW).unwrap_or(now);
            }
            failures = e.failures;
            if e.failures == 0 && e.in_flight == 0 {
                st.failures.remove(&ticket.key);
            }
        }
        let Some(identity) = &ticket.identity else {
            return false;
        };
        st.reserved = st.reserved.saturating_sub(1);
        let locks = failed && failures >= self.limits.failures && !st.locked.contains(identity);
        if locks {
            st.locked.insert(identity.clone());
        }
        locks
    }

    /// Ends `identity`'s lockout, once Kratos has ended its sessions.
    pub(crate) fn unlock(&self, identity: &str) {
        self.lock().locked.remove(identity);
    }

    /// Remembers the identity behind a session cookie, for that session's TOTP step.
    pub(crate) fn remember(&self, cookie: &str, identity: &str) {
        let now = self.clock.now();
        let hash = self.hash(cookie.as_bytes());
        let mut st = self.lock();
        let st = &mut *st;
        forget(st, &hash);
        while let Some(oldest) = st.order.first_key_value().map(|(_, h)| *h) {
            let stale = st
                .remembered
                .get(&oldest)
                .is_none_or(|r| now.saturating_sub(r.at) >= fbx_budget::KRATOS_SESSION_LIFESPAN);
            if !stale && st.remembered.len() < self.limits.remembered {
                break;
            }
            forget(st, &oldest);
        }
        while st
            .per_identity
            .get(identity)
            .is_some_and(|mine| mine.len() >= self.limits.remembered_per_identity)
        {
            let old = st
                .per_identity
                .get_mut(identity)
                .and_then(VecDeque::pop_front);
            match old {
                Some(old) => forget(st, &old),
                None => break,
            }
        }
        let seq = st.next;
        st.next = st.next.saturating_add(1);
        st.per_identity
            .entry(identity.to_owned())
            .or_default()
            .push_back(hash);
        st.order.insert(seq, hash);
        st.remembered.insert(
            hash,
            Remembered {
                identity: identity.to_owned(),
                at: now,
                seq,
            },
        );
    }

    /// The kind of submission a ticket was admitted for.
    pub(crate) fn login(ticket: &Ticket) -> &Login {
        &ticket.login
    }
}

fn forget(st: &mut State, hash: &[u8; 32]) {
    if let Some(r) = st.remembered.remove(hash) {
        st.order.remove(&r.seq);
        if let Some(mine) = st.per_identity.get_mut(&r.identity) {
            mine.retain(|h| h != hash);
            if mine.is_empty() {
                st.per_identity.remove(&r.identity);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_eviction_order_holds_no_more_than_the_remembered_cookies() {
        let started = tokio::time::Instant::now();
        let tables = Tables::new(
            Limits {
                remembered_per_identity: 2,
                ..Limits::default()
            },
            [3; 32],
            MonoClock(std::sync::Arc::new(move || started.elapsed())),
        );
        tables.remember("first", "00000000-0000-4000-8000-000000000001");
        for n in 0..50 {
            tables.remember(&format!("c{n}"), "00000000-0000-4000-8000-000000000002");
        }
        let st = tables.lock();
        assert_eq!(
            st.remembered.len(),
            3,
            "one of the first identity's, two of the second's"
        );
        assert!(
            st.order.len() <= st.remembered.len(),
            "the eviction order keeps {} entries for {} remembered cookies",
            st.order.len(),
            st.remembered.len()
        );
    }
}
