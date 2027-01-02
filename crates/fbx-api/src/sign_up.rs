//! Open registration and its abuse limits (class B, 2026-12-04: anyone may sign up to the pilot).
//!
//! With `FBX_OPEN_REGISTRATION=true` the `/auth/` proxy lets any address register, and holds
//! four limits on what that costs: registrations per network in an hour; emailed verification
//! codes per address and per network in an hour (an email costs money and sender reputation);
//! and ceilings for the whole exchange in one UTC day: one for new registrations, one for the
//! codes strangers ask for, and one for the codes of signed-in testers' address changes. The
//! per-network and per-address limits are `governor` buckets in memory, as the sign-in limits
//! are (spec 1i); the daily ceilings live in the identity database, so a restart does not reset
//! them. A password sign-in counts as a code until Kratos has answered without sending one.

use std::collections::HashMap;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::http::StatusCode;
use governor::clock::Clock as _;
use rand::Rng;

use crate::http::{MonoClock, address_unit, wide_unit};
use crate::sign_in::{Keyed, admitted, bucket_admission, quota};

/// What a daily ceiling counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Count {
    /// New registrations.
    Registrations,
    /// Emailed verification codes of registrations and signed-out requests.
    Emails,
    /// Emailed verification codes of signed-in testers' address changes.
    TesterEmails,
    /// Faucet claims.
    Faucet,
    /// Feedback messages.
    Feedback,
}

impl Count {
    /// The name the identity database keeps this count under.
    #[must_use]
    pub const fn kind(self) -> &'static str {
        match self {
            Self::Registrations => "registrations",
            Self::Emails => "emails",
            Self::TesterEmails => "tester_emails",
            Self::Faucet => "faucet",
            Self::Feedback => "feedback",
        }
    }
}

/// What a store's answer is, or why it could not give one.
pub type Settled<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;

/// The counts of the current UTC day, kept where a restart does not reset them.
pub trait Ceilings: Send + Sync + std::fmt::Debug {
    /// Takes one place of `count` today if fewer than `ceiling` are taken; `false` when the day
    /// is full.
    fn take(&self, count: Count, ceiling: u32) -> Settled<'_, bool>;

    /// Gives back one place taken today, for a request that did not use it.
    fn give_back(&self, count: Count) -> Settled<'_, ()>;
}

/// The ceilings the faucet and the feedback endpoint hold for the whole exchange in one UTC day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Daily {
    /// Faucet claims paid in a day.
    pub faucet_claims: u32,
    /// Feedback messages stored in a day.
    pub feedback: u32,
}

impl Default for Daily {
    fn default() -> Self {
        Self {
            faucet_claims: fbx_budget::FAUCET_CLAIMS_PER_DAY,
            feedback: fbx_budget::FEEDBACK_PER_DAY,
        }
    }
}

/// The numbers open registration holds; [`OpenLimits::default`] takes them from `fbx-budget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenLimits {
    /// The window of the per-network and per-address limits.
    pub window: Duration,
    /// Registration submissions per address unit in the window.
    pub registrations_per_unit: u32,
    /// Registration submissions per wide unit (an IPv6 /48) in the window.
    pub registrations_per_wide: u32,
    /// Emailed codes per address in the window.
    pub emails_per_address: u32,
    /// Emailed codes per address unit in the window.
    pub emails_per_unit: u32,
    /// Emailed codes per wide unit in the window.
    pub emails_per_wide: u32,
    /// New registrations the whole exchange takes in a UTC day.
    pub registrations_per_day: u32,
    /// Emailed codes of registrations and signed-out requests in a UTC day.
    pub emails_per_day: u32,
    /// Emailed codes of signed-in testers' address changes in a UTC day.
    pub tester_emails_per_day: u32,
}

impl Default for OpenLimits {
    fn default() -> Self {
        Self {
            window: fbx_budget::OPEN_WINDOW,
            registrations_per_unit: fbx_budget::OPEN_REGISTRATIONS_PER_UNIT,
            registrations_per_wide: fbx_budget::OPEN_REGISTRATIONS_PER_WIDE,
            emails_per_address: fbx_budget::OPEN_EMAILS_PER_ADDRESS,
            emails_per_unit: fbx_budget::OPEN_EMAILS_PER_UNIT,
            emails_per_wide: fbx_budget::OPEN_EMAILS_PER_WIDE,
            registrations_per_day: fbx_budget::OPEN_REGISTRATIONS_PER_DAY,
            emails_per_day: fbx_budget::OPEN_EMAILS_PER_DAY,
            tester_emails_per_day: fbx_budget::OPEN_TESTER_EMAILS_PER_DAY,
        }
    }
}

/// Open registration: its limits and the store of its daily counts.
#[derive(Debug)]
pub struct Open {
    pub(crate) limits: OpenLimits,
    pub(crate) ceilings: Arc<dyn Ceilings>,
}

impl Open {
    /// Open registration with the default limits and `ceilings` for its daily counts.
    #[must_use]
    pub fn new(ceilings: Arc<dyn Ceilings>) -> Self {
        Self {
            limits: OpenLimits::default(),
            ceilings,
        }
    }

    /// The same, with other limits.
    #[must_use]
    pub fn with_limits(mut self, limits: OpenLimits) -> Self {
        self.limits = limits;
        self
    }
}

/// Why a submission is refused before it reaches Kratos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    Network,
    Address,
    EmailNetwork,
    RegistrationsPaused,
    EmailsPaused,
    SignIn,
    Unavailable,
}

impl Refusal {
    pub(crate) fn answer(self) -> Option<(StatusCode, &'static str, &'static str)> {
        let rate = StatusCode::TOO_MANY_REQUESTS;
        match self {
            Self::Network => Some((
                rate,
                "signup_rate",
                "too many sign-ups from your network; try again in an hour",
            )),
            Self::Address => Some((
                rate,
                "email_address_rate",
                "we have already sent several codes to that address; check your spam folder, or try again in an hour",
            )),
            Self::EmailNetwork => Some((
                rate,
                "email_network_rate",
                "too many codes were asked for from your network; try again in an hour",
            )),
            Self::RegistrationsPaused => Some((
                rate,
                "signup_paused",
                "sign-up is paused for today; try again tomorrow",
            )),
            Self::EmailsPaused => Some((
                rate,
                "email_paused",
                "emailed codes are paused for today; try again tomorrow",
            )),
            Self::SignIn => Some((
                rate,
                "sign_in_code_rate",
                "wrong email or password, or your email is not verified yet and we cannot send another code now; use the last code we sent, or try again later",
            )),
            Self::Unavailable => None,
        }
    }
}

pub(crate) struct State {
    limits: OpenLimits,
    ceilings: Arc<dyn Ceilings>,
    secret: [u8; 32],
    registrations: Pair,
    emails: Places<IpAddr>,
    wide_emails: Places<IpAddr>,
    addresses: Places<[u8; 32]>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

struct Pair {
    units: Keyed<IpAddr>,
    wides: Keyed<IpAddr>,
}

impl Pair {
    fn new(per_unit: u32, per_wide: u32, window: Duration, clock: &MonoClock) -> Self {
        Self {
            units: governor::RateLimiter::hashmap_with_clock(
                quota(per_unit, per_unit, window),
                clock.clone(),
            ),
            wides: governor::RateLimiter::hashmap_with_clock(
                quota(per_wide, per_wide, window),
                clock.clone(),
            ),
        }
    }

    fn take(&self, ip: IpAddr) -> bool {
        admitted(&self.units, &address_unit(ip))
            && wide_unit(ip).is_none_or(|wide| admitted(&self.wides, &wide))
    }
}

/// A `governor` bucket's rule with one thing `governor` lacks: a place can be given back.
struct Places<K> {
    full_at: Mutex<HashMap<K, Duration>>,
    every: Duration,
    window: Duration,
    clock: MonoClock,
}

impl<K: std::hash::Hash + Eq + Clone> Places<K> {
    fn new(limit: u32, window: Duration, clock: &MonoClock) -> Self {
        let limit = limit.max(1);
        let every = window.checked_div(limit).unwrap_or(window);
        Self {
            full_at: Mutex::new(HashMap::new()),
            every,
            window: every.saturating_mul(limit),
            clock: clock.clone(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<K, Duration>> {
        self.full_at.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self, key: &K) -> bool {
        let now = (self.clock.0)();
        let mut held = self.lock();
        if held.len() >= fbx_budget::ADDRESS_BUCKETS_MAX {
            held.retain(|_, full_at| *full_at > now);
            if held.len() >= fbx_budget::ADDRESS_BUCKETS_MAX {
                return false;
            }
        }
        let next = held
            .get(key)
            .map_or(now, |full_at| now.max(*full_at))
            .saturating_add(self.every);
        if next.saturating_sub(now) > self.window {
            return false;
        }
        held.insert(key.clone(), next);
        true
    }

    fn give_back(&self, key: &K) {
        let now = (self.clock.0)();
        let mut held = self.lock();
        if let Some(full_at) = held.get_mut(key) {
            *full_at = full_at.saturating_sub(self.every);
            if *full_at <= now {
                held.remove(key);
            }
        }
    }
}

/// The places a password sign-in holds until Kratos has said whether it emailed a code.
#[derive(Debug)]
pub(crate) struct SignInCode {
    client: IpAddr,
    address: [u8; 32],
    held: Held,
}

/// The daily places a submission holds until Kratos answers.
#[derive(Debug)]
pub(crate) struct Held {
    ceilings: Arc<dyn Ceilings>,
    counts: Vec<Count>,
    asked: Option<String>,
}

impl Held {
    /// The address a signed-out request named; it is mailed a code only if it has an account.
    pub(crate) fn asked(&self) -> Option<&str> {
        self.asked.as_deref()
    }

    pub(crate) async fn settle(self, used: bool) {
        if used {
            return;
        }
        for count in self.counts {
            if let Err(e) = self.ceilings.give_back(count).await {
                eprintln!(
                    "open registration: a place of the day's {} was not given back: {e}",
                    count.kind()
                );
            }
        }
    }
}

impl State {
    pub(crate) fn new(open: Open, clock: &MonoClock) -> Self {
        let mut secret = [0_u8; 32];
        rand::rng().fill_bytes(&mut secret);
        let l = open.limits;
        Self {
            registrations: Pair::new(
                l.registrations_per_unit,
                l.registrations_per_wide,
                l.window,
                clock,
            ),
            emails: Places::new(l.emails_per_unit, l.window, clock),
            wide_emails: Places::new(l.emails_per_wide, l.window, clock),
            addresses: Places::new(l.emails_per_address, l.window, clock),
            limits: l,
            ceilings: open.ceilings,
            secret,
        }
    }

    fn address(&self, email: &str) -> [u8; 32] {
        use hmac::Mac;
        crate::signing::csrf_mac(&self.secret, crate::competition::mailbox(email).as_bytes())
            .finalize()
            .into_bytes()
            .into()
    }

    fn emailing(&self, client: IpAddr, email: &str) -> Result<(), Refusal> {
        let address = self.address(email);
        if !self.addresses.take(&address) {
            return Err(Refusal::Address);
        }
        if !self.emails.take(&address_unit(client)) {
            self.addresses.give_back(&address);
            return Err(Refusal::EmailNetwork);
        }
        if wide_unit(client).is_some_and(|wide| !self.wide_emails.take(&wide)) {
            self.emails.give_back(&address_unit(client));
            self.addresses.give_back(&address);
            return Err(Refusal::EmailNetwork);
        }
        Ok(())
    }

    fn not_emailed(&self, client: IpAddr, address: &[u8; 32]) {
        self.addresses.give_back(address);
        self.emails.give_back(&address_unit(client));
        if let Some(wide) = wide_unit(client) {
            self.wide_emails.give_back(&wide);
        }
    }

    /// Takes the code a password sign-in may make Kratos email, whatever the address's account
    /// is; none when a limit is reached, so the caller must send Kratos nothing it could answer
    /// with a code.
    pub(crate) async fn sign_in(&self, client: IpAddr, email: &str) -> Option<SignInCode> {
        self.emailing(client, email).ok()?;
        let address = self.address(email);
        let mut held = self.held();
        let day = self.limits.emails_per_day;
        if self.day(&mut held, Count::Emails, day).await.is_err() {
            self.not_emailed(client, &address);
            return None;
        }
        Some(SignInCode {
            client,
            address,
            held,
        })
    }

    /// Gives back the places of a sign-in for which Kratos emailed no code; the caller settles
    /// the day's place, which this returns.
    pub(crate) fn sign_in_sent_nothing(&self, code: SignInCode) -> Held {
        self.not_emailed(code.client, &code.address);
        code.held
    }

    async fn day(&self, held: &mut Held, count: Count, ceiling: u32) -> Result<(), Refusal> {
        match self.ceilings.take(count, ceiling).await {
            Ok(true) => {
                held.counts.push(count);
                Ok(())
            }
            Ok(false) => Err(match count {
                Count::Registrations => Refusal::RegistrationsPaused,
                _ => Refusal::EmailsPaused,
            }),
            Err(e) => {
                eprintln!(
                    "open registration: the day's count of {} was not read: {e}",
                    count.kind()
                );
                Err(Refusal::Unavailable)
            }
        }
    }

    fn held(&self) -> Held {
        Held {
            ceilings: Arc::clone(&self.ceilings),
            counts: Vec::new(),
            asked: None,
        }
    }

    /// Takes a registration submission, with the code it will email to `email` if it names one.
    pub(crate) async fn registration(
        &self,
        client: IpAddr,
        email: Option<&str>,
    ) -> Result<Held, Refusal> {
        if !self.registrations.take(client) {
            return Err(Refusal::Network);
        }
        if let Some(email) = email {
            self.emailing(client, email)?;
        }
        let mut held = self.held();
        let taken = async {
            self.day(
                &mut held,
                Count::Registrations,
                self.limits.registrations_per_day,
            )
            .await?;
            if email.is_some() {
                self.day(&mut held, Count::Emails, self.limits.emails_per_day)
                    .await?;
            }
            Ok(())
        }
        .await;
        match taken {
            Ok(()) => Ok(held),
            Err(refusal) => {
                held.settle(false).await;
                Err(refusal)
            }
        }
    }

    /// Takes a signed-out request for a code to be emailed to `email`.
    pub(crate) async fn email(&self, client: IpAddr, email: &str) -> Result<Held, Refusal> {
        let day = self.limits.emails_per_day;
        let mut held = self.code(client, email, Count::Emails, day).await?;
        held.asked = Some(plain(email));
        Ok(held)
    }

    /// Takes a signed-in tester's change of address to `email`, which an emailed code confirms.
    pub(crate) async fn tester_email(&self, client: IpAddr, email: &str) -> Result<Held, Refusal> {
        let day = self.limits.tester_emails_per_day;
        self.code(client, email, Count::TesterEmails, day).await
    }

    async fn code(
        &self,
        client: IpAddr,
        email: &str,
        count: Count,
        ceiling: u32,
    ) -> Result<Held, Refusal> {
        self.emailing(client, email)?;
        let mut held = self.held();
        match self.day(&mut held, count, ceiling).await {
            Ok(()) => Ok(held),
            Err(refusal) => {
                held.settle(false).await;
                Err(refusal)
            }
        }
    }
}

/// An address as Kratos compares it: trimmed, each character in its one-character lower case.
pub(crate) fn plain(email: &str) -> String {
    email
        .trim()
        .chars()
        .filter_map(|c| c.to_lowercase().next())
        .collect()
}

fn bucket<K: std::hash::Hash + Eq + Clone>(
    limit: u32,
    window: Duration,
    clock: &MonoClock,
) -> Keyed<K> {
    governor::RateLimiter::hashmap_with_clock(quota(limit, limit, window), clock.clone())
}

fn hourly<K: std::hash::Hash + Eq + Clone>(limit: u32, clock: &MonoClock) -> Keyed<K> {
    bucket(limit, fbx_budget::OPEN_WINDOW, clock)
}

/// The limits on the public endpoints abuse reaches: feedback per signed-in identity and per network in `OPEN_WINDOW`, and faucet claims per network in `FAUCET_WINDOW`.
pub(crate) struct EndpointLimits {
    units: Keyed<IpAddr>,
    wides: Keyed<IpAddr>,
    identities: Keyed<String>,
    faucet_units: Keyed<IpAddr>,
    faucet_wides: Keyed<IpAddr>,
}

impl std::fmt::Debug for EndpointLimits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EndpointLimits").finish_non_exhaustive()
    }
}

impl EndpointLimits {
    pub(crate) fn new(clock: &MonoClock) -> Self {
        Self {
            units: hourly(fbx_budget::FEEDBACK_PER_UNIT, clock),
            wides: hourly(fbx_budget::FEEDBACK_PER_WIDE, clock),
            identities: hourly(fbx_budget::FEEDBACK_PER_IDENTITY, clock),
            faucet_units: bucket(
                fbx_budget::FAUCET_PER_UNIT,
                fbx_budget::FAUCET_WINDOW,
                clock,
            ),
            faucet_wides: bucket(
                fbx_budget::FAUCET_PER_WIDE,
                fbx_budget::FAUCET_WINDOW,
                clock,
            ),
        }
    }

    pub(crate) fn take(&self, client: IpAddr, identity: Option<&str>) -> bool {
        admitted(&self.units, &address_unit(client))
            && wide_unit(client).is_none_or(|wide| admitted(&self.wides, &wide))
            && identity.is_none_or(|id| admitted(&self.identities, &id.to_owned()))
    }
}

impl EndpointLimits {
    pub(crate) fn take_faucet(&self, client: IpAddr) -> Result<(), Option<Duration>> {
        let admission =
            bucket_admission(&self.faucet_units, &address_unit(client)).and_then(|()| {
                wide_unit(client).map_or(Ok(()), |wide| bucket_admission(&self.faucet_wides, &wide))
            });
        admission.map_err(|refused| {
            refused.map(|until| until.wait_time_from(self.faucet_units.clock().now()))
        })
    }
}
