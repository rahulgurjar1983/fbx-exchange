use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use fbx_io::{IoError, JournalDb};
use fbx_journal::UtcMicros;

/// What the clock reports about itself (spec 1 Records 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockHealth {
    /// The offset from UTC, in nanoseconds.
    pub offset_ns: i64,
    /// The clock's own error estimate, in nanoseconds.
    pub error_ns: u64,
    /// Whether it is synchronised at all.
    pub synced: bool,
}

impl ClockHealth {
    /// Whether the clock cannot be trusted: out of sync, or an error above 1 ms.
    #[must_use]
    pub const fn is_fault(&self) -> bool {
        !self.synced
            || Duration::from_nanos(self.error_ns).as_nanos() > fbx_budget::CLOCK_BOUND.as_nanos()
    }

    /// The error an outcome stamped from this reading records (Records 7): the reading's own
    /// bound, clamped to 2^53 - 1, or 2^53 - 1 when the clock is not synchronised and so has
    /// no bound.
    #[must_use]
    pub const fn outcome_error_ns(&self) -> u64 {
        if !self.synced || self.error_ns > fbx_journal::MAX_JSON_INT {
            fbx_journal::MAX_JSON_INT
        } else {
            self.error_ns
        }
    }
}

/// The service's two clocks: the synchronised one for times, a monotonic one for durations. A
/// clock is shared between tasks.
pub trait Clock: Send + Sync {
    /// The time now, from the synchronised clock.
    fn now(&self) -> UtcMicros;
    /// Time since an arbitrary start, never going back.
    fn monotonic(&self) -> Duration;
    /// The synchronised clock's report on itself.
    fn health(&self) -> ClockHealth;
    /// The time now and the clock's report on itself, taken together, so the health is the one
    /// that applies to that time.
    fn reading(&self) -> (UtcMicros, ClockHealth) {
        (self.now(), self.health())
    }
    /// Takes a new reading of the clock's health now, if the clock can, and answers whether it
    /// did. A seal checks before it decides, so the error is read before every seal (spec 1
    /// Records 7). A clock whose health is not read from outside takes none.
    fn check(&self) -> impl Future<Output = bool> + Send {
        std::future::ready(false)
    }
    /// Ready once [`Clock::monotonic`] has reached `at`: the service loop waits on it for its
    /// next scheduled step (spec 1s section 3), so the clock, not the runtime, says when it is.
    fn wake_at(&self, at: Duration) -> impl Future<Output = ()> + Send;
}

/// Checks the lease `db` holds at a tenth of its length, then takes a reading of `clock`.
///
/// The start does this once it holds the lease and before it trusts the clock (fbx-exchange
/// spec 2). Answers whether the clock took a reading.
///
/// # Errors
///
/// Fails if the lease check fails.
pub async fn check_trust<C: Clock>(db: &mut JournalDb, clock: &C) -> Result<bool, IoError> {
    db.check(fbx_budget::threshold(fbx_budget::Threshold::Unit, db.ttl()))
        .await?;
    Ok(clock.check().await)
}

impl<T: Clock + ?Sized> Clock for Arc<T> {
    fn now(&self) -> UtcMicros {
        (**self).now()
    }

    fn monotonic(&self) -> Duration {
        (**self).monotonic()
    }

    fn health(&self) -> ClockHealth {
        (**self).health()
    }

    fn reading(&self) -> (UtcMicros, ClockHealth) {
        (**self).reading()
    }

    fn check(&self) -> impl Future<Output = bool> + Send {
        (**self).check()
    }

    fn wake_at(&self, at: Duration) -> impl Future<Output = ()> + Send {
        (**self).wake_at(at)
    }
}

/// A clock moved by hand, for tests. Its wake-ups are woken by [`ManualClock::advance`].
#[derive(Debug)]
pub struct ManualClock {
    state: Mutex<(UtcMicros, Duration, ClockHealth)>,
    moved: tokio::sync::Notify,
}

impl ManualClock {
    /// Starts at `now`, healthy as `health` says.
    #[must_use]
    pub const fn new(now: UtcMicros, health: ClockHealth) -> Self {
        Self {
            state: Mutex::new((now, Duration::ZERO, health)),
            moved: tokio::sync::Notify::const_new(),
        }
    }

    /// Moves both clocks forward by `by`, then wakes every wait for a time.
    ///
    /// # Panics
    ///
    /// Panics if the time would pass the end of `u64` microseconds.
    pub fn advance(&self, by: Duration) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let micros = u64::try_from(by.as_micros()).expect("a short step");
        s.0 = UtcMicros::new(s.0.get().checked_add(micros).expect("in range"));
        s.1 = s.1.checked_add(by).expect("in range");
        drop(s);
        self.moved.notify_waiters();
    }

    /// Sets the wall clock alone, as a clock step does; the monotonic clock does not move.
    pub fn set_now(&self, now: UtcMicros) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).0 = now;
    }

    /// Sets what the clock reports about itself.
    pub fn set_health(&self, health: ClockHealth) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).2 = health;
    }

    /// The time now.
    #[must_use]
    pub fn now_utc(&self) -> UtcMicros {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).0
    }
}

impl Clock for ManualClock {
    fn now(&self) -> UtcMicros {
        self.now_utc()
    }

    fn monotonic(&self) -> Duration {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).1
    }

    fn health(&self) -> ClockHealth {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).2
    }

    async fn wake_at(&self, at: Duration) {
        loop {
            let moved = self.moved.notified();
            let mut moved = std::pin::pin!(moved);
            moved.as_mut().enable();
            if self.monotonic() >= at {
                return;
            }
            moved.await;
        }
    }
}

const NO_BOUND: ClockHealth = ClockHealth {
    offset_ns: 0,
    error_ns: u64::MAX,
    synced: false,
};

#[derive(Debug)]
struct Fed {
    health: ClockHealth,
    read: Option<std::time::Instant>,
}

/// The machine's clock, with its health fed by the chrony reader (spec 1 Records 7).
///
/// A fed clock whose last reading is older than its limit, that has none, whose last read
/// failed, or whose last reading is unsynchronised reports a fault and claims no error bound.
#[derive(Debug)]
pub struct SystemClock {
    started: std::time::Instant,
    fed: Mutex<Fed>,
    max_age: Option<Duration>,
    chronyc: Option<String>,
    read_bound: Duration,
}

impl SystemClock {
    /// The system clock, always reporting `health`.
    #[must_use]
    pub fn with_health(health: ClockHealth) -> Self {
        Self {
            started: std::time::Instant::now(),
            fed: Mutex::new(Fed { health, read: None }),
            max_age: None,
            chronyc: None,
            read_bound: crate::CHRONY_READ_TIMEOUT,
        }
    }

    /// The system clock, in a fault until a reading comes and again once the last one is older
    /// than `max_age`. A clock in a fault for want of a fresh reading claims no error bound: it
    /// reports `u64::MAX`, so the journal shows the fault for what it is.
    #[must_use]
    pub fn fed(max_age: Duration) -> Self {
        Self {
            started: std::time::Instant::now(),
            fed: Mutex::new(Fed {
                health: NO_BOUND,
                read: None,
            }),
            max_age: Some(max_age),
            chronyc: None,
            read_bound: crate::CHRONY_READ_TIMEOUT,
        }
    }

    /// A fed clock, as [`SystemClock::fed`], that reads its health from `chronyc` whenever it
    /// is refreshed or checked.
    #[must_use]
    pub fn from_chronyc(chronyc: String, max_age: Duration) -> Self {
        Self {
            chronyc: Some(chronyc),
            ..Self::fed(max_age)
        }
    }

    /// The same clock, holding each `chronyc` read to `bound` instead of `CHRONY_READ_BOUND`
    /// (spec 1d, section 3): the server keeps the budget's bound, and a test of what a read does
    /// sets a bound the box's load cannot reach.
    #[must_use]
    pub const fn read_bound(mut self, bound: Duration) -> Self {
        self.read_bound = bound;
        self
    }

    /// Reads `chronyc` once, if this clock has one, and sets the health from it: the reading as
    /// of the read's start, or a fault at once if the read failed.
    ///
    /// # Errors
    ///
    /// Gives back why the read failed, after setting the fault.
    pub async fn refresh(&self) -> Result<(), crate::ChronyError> {
        let Some(chronyc) = &self.chronyc else {
            return Ok(());
        };
        let began = std::time::Instant::now();
        match crate::chrony::read_chronyc_within(chronyc, self.read_bound).await {
            Ok(health) => {
                self.set_health_as_of(health, began);
                Ok(())
            }
            Err(e) => {
                self.set_failed_as_of(began);
                Err(e)
            }
        }
    }

    /// Sets what the clock reports about itself, as read now.
    pub fn set_health(&self, health: ClockHealth) {
        self.set_health_as_of(health, std::time::Instant::now());
    }

    /// Sets what the clock reports about itself, from a read that began at `began`: the
    /// reading is as old as its read, however late the read finished. A read that began before
    /// the one held now is older news and changes nothing.
    pub fn set_health_as_of(&self, health: ClockHealth, began: std::time::Instant) {
        let mut fed = self.fed.lock().unwrap_or_else(PoisonError::into_inner);
        if fed.read.is_none_or(|held| began >= held) {
            fed.health = health;
            fed.read = Some(began);
        }
    }

    /// Records a read that failed, begun now: the clock is in a fault at once, without waiting
    /// for the last good reading to go stale.
    pub fn set_failed(&self) {
        self.set_failed_as_of(std::time::Instant::now());
    }

    /// Records a read begun at `began` that failed. The clock is in a fault at once, claiming
    /// no error bound but keeping the last measured offset, unless a later read is held.
    pub fn set_failed_as_of(&self, began: std::time::Instant) {
        let mut fed = self.fed.lock().unwrap_or_else(PoisonError::into_inner);
        if fed.read.is_none_or(|held| began >= held) {
            fed.health = ClockHealth {
                offset_ns: fed.health.offset_ns,
                ..NO_BOUND
            };
            fed.read = Some(began);
        }
    }
}

/// The health a fed reading gives: its own, while it is fresh and synchronised; no bound
/// otherwise, keeping the last measured offset.
fn health_of(fed: &Fed, max_age: Option<Duration>) -> ClockHealth {
    let Some(max) = max_age else {
        return fed.health;
    };
    let fresh = fed.read.is_some_and(|at| at.elapsed() <= max);
    if fresh && fed.health.synced {
        fed.health
    } else {
        ClockHealth {
            offset_ns: fed.health.offset_ns,
            ..NO_BOUND
        }
    }
}

impl Clock for SystemClock {
    fn now(&self) -> UtcMicros {
        let micros = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX));
        UtcMicros::new(micros)
    }

    fn monotonic(&self) -> Duration {
        self.started.elapsed()
    }

    fn health(&self) -> ClockHealth {
        self.reading().1
    }

    fn reading(&self) -> (UtcMicros, ClockHealth) {
        let fed = self.fed.lock().unwrap_or_else(PoisonError::into_inner);
        let now = self.now();
        (now, health_of(&fed, self.max_age))
    }

    fn wake_at(&self, at: Duration) -> impl Future<Output = ()> + Send {
        let deadline = self.started.checked_add(at);
        async move {
            match deadline {
                Some(deadline) => {
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "`SystemClock::wake_at`: the service loop sleeps until its next scheduled time"
                    )]
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                }
                None => std::future::pending().await,
            }
        }
    }

    async fn check(&self) -> bool {
        if self.chronyc.is_none() {
            return false;
        }
        match self.refresh().await {
            Ok(()) | Err(_) => true,
        }
    }
}
