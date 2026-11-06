use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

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
    /// The largest error the writer trusts: 1 ms.
    pub const MAX_ERROR_NS: u64 = 1_000_000;

    /// Whether the clock cannot be trusted: out of sync, or an error above 1 ms.
    #[must_use]
    pub const fn is_fault(&self) -> bool {
        !self.synced || self.error_ns > Self::MAX_ERROR_NS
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
    /// How many good readings of its health the clock has taken, if it counts them. A seal
    /// needs one taken since the previous seal (spec 1 Records 7: the error is read before every
    /// seal); a clock that does not count, such as a test clock, is read on every call.
    fn readings(&self) -> Option<u64> {
        None
    }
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

    fn readings(&self) -> Option<u64> {
        (**self).readings()
    }
}

/// A clock moved by hand, for tests.
#[derive(Debug)]
pub struct ManualClock {
    state: Mutex<(UtcMicros, Duration, ClockHealth)>,
}

impl ManualClock {
    /// Starts at `now`, healthy as `health` says.
    #[must_use]
    pub const fn new(now: UtcMicros, health: ClockHealth) -> Self {
        Self {
            state: Mutex::new((now, Duration::ZERO, health)),
        }
    }

    /// Moves both clocks forward by `by`.
    ///
    /// # Panics
    ///
    /// Panics if the time would pass the end of `u64` microseconds.
    pub fn advance(&self, by: Duration) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let micros = u64::try_from(by.as_micros()).expect("a short step");
        s.0 = UtcMicros::new(s.0.get().checked_add(micros).expect("in range"));
        s.1 = s.1.checked_add(by).expect("in range");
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
    readings: u64,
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
}

impl SystemClock {
    /// The system clock, always reporting `health`.
    #[must_use]
    pub fn with_health(health: ClockHealth) -> Self {
        Self {
            started: std::time::Instant::now(),
            fed: Mutex::new(Fed {
                health,
                read: None,
                readings: 0,
            }),
            max_age: None,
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
                readings: 0,
            }),
            max_age: Some(max_age),
        }
    }

    /// Sets what the clock reports about itself, as read now.
    pub fn set_health(&self, health: ClockHealth) {
        self.set_health_as_of(health, std::time::Instant::now());
    }

    /// Sets what the clock reports about itself, from a read that began at `began`: the
    /// reading is as old as its read, however late the read finished.
    pub fn set_health_as_of(&self, health: ClockHealth, began: std::time::Instant) {
        let mut fed = self.fed.lock().unwrap_or_else(PoisonError::into_inner);
        fed.health = health;
        fed.read = Some(began);
        fed.readings = fed.readings.saturating_add(1);
    }

    /// Records a read that failed: the clock is in a fault at once, without waiting for the
    /// last good reading to go stale.
    pub fn set_failed(&self) {
        let mut fed = self.fed.lock().unwrap_or_else(PoisonError::into_inner);
        fed.health = NO_BOUND;
        fed.read = Some(std::time::Instant::now());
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
        let fed = self.fed.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(max) = self.max_age else {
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

    fn readings(&self) -> Option<u64> {
        self.max_age.map(|_| {
            self.fed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .readings
        })
    }
}
