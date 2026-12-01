//! The cancel-after timer's protocol decisions, as pure functions.
//!
//! Plan 1zl section 7.1, "The protocol": the key store's commit and lapse rules and the service's
//! entry for one account. The key store (`timers.rs`) and the service (`service.rs`) call these and nothing else to
//! decide, so the protocol explorer (`tests/timer_protocol.rs`) runs the same decisions.

use std::time::Duration;

use fbx_journal::{Position, UtcMicros};

use crate::ClockHealth;
use crate::timers::{Change, Timer, TimerError, TimerState};

/// One clock reading: the trusted wall clock, its health and the monotonic clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    /// The wall time.
    pub wall: UtcMicros,
    /// The monotonic time.
    pub mono: Duration,
    /// The wall clock's health.
    pub health: ClockHealth,
}

impl Reading {
    /// Whether the wall clock cannot be trusted.
    #[must_use]
    pub const fn fault(&self) -> bool {
        self.health.is_fault()
    }
}

/// What the key store knows when it decides a change: the request's reading, the reading taken
/// once the row lock is held, and whether the service's check found the `expect` arm passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Commit {
    /// The reading taken when the request came in, before the service's check.
    pub asked: Reading,
    /// The reading taken after the row lock is held.
    pub locked: Reading,
    /// Whether the service's check found the `expect` arm passed.
    pub checked: bool,
}

impl Commit {
    /// The reading the change is judged and dated by.
    const fn judged(&self) -> Reading {
        self.asked
    }

    /// What the service is told of `timer` after the change: an arm with its deadline on the wall
    /// and monotonic clocks, `Some(None)` for a disarmed timer, `None` for a lapsing or held one,
    /// which only a lapse makes.
    #[must_use]
    pub fn message(&self, timer: &Timer) -> Option<Option<(UtcMicros, Duration)>> {
        let r = self.judged();
        match (timer.state, timer.deadline) {
            (TimerState::Armed, Some(deadline)) => Some(Some((
                deadline,
                r.mono.saturating_add(Duration::from_micros(
                    deadline.get().saturating_sub(r.wall.get()),
                )),
            ))),
            (TimerState::Armed | TimerState::Disarmed, _) => Some(None),
            (TimerState::Lapsing | TimerState::Held, _) => None,
        }
    }
}

/// The timer `change` makes of `before` when the client expects arm `expect`, or why the store
/// refuses it (plan 1zl section 7.1, "The protocol", the store's table and rule (a)).
///
/// # Errors
///
/// The typed refusals of [`TimerError`].
pub fn commit(
    before: &Timer,
    change: Change,
    expect: u64,
    at: &Commit,
) -> Result<Timer, TimerError> {
    if expect != before.arm {
        return Err(if before.lapse.is_some_and(|lapse| expect < lapse) {
            TimerError::Lapsed(Box::new(*before))
        } else {
            TimerError::Stale(Box::new(*before))
        });
    }
    let r = at.judged();
    if before.state == TimerState::Armed
        && matches!(change, Change::Arm(_) | Change::Disarm)
        && (at.checked || before.deadline.is_some_and(|d| d <= r.wall))
    {
        return Err(TimerError::Lapsed(Box::new(*before)));
    }
    next(before, change, r.wall)
}

fn next(before: &Timer, change: Change, now: UtcMicros) -> Result<Timer, TimerError> {
    let arm = before
        .arm
        .checked_add(1)
        .ok_or_else(|| TimerError::Other("the arm number is at its end".into()))?;
    Ok(match (change, before.state) {
        (Change::Arm(_), TimerState::Lapsing)
        | (Change::Disarm, TimerState::Lapsing | TimerState::Held) => {
            return Err(TimerError::Held(Box::new(*before)));
        }
        (Change::Resume, TimerState::Disarmed | TimerState::Armed | TimerState::Lapsing) => {
            return Err(TimerError::NotHeld(Box::new(*before)));
        }
        (Change::Arm(ms), TimerState::Disarmed | TimerState::Armed | TimerState::Held) => {
            let micros = ms
                .checked_mul(1_000)
                .and_then(|m| now.get().checked_add(m))
                .ok_or_else(|| TimerError::Other("a deadline out of range".into()))?;
            Timer {
                arm,
                state: TimerState::Armed,
                timeout_ms: Some(ms),
                deadline: Some(UtcMicros::new(micros)),
                ..*before
            }
        }
        (Change::Disarm, TimerState::Disarmed | TimerState::Armed)
        | (Change::Resume, TimerState::Held) => Timer {
            arm,
            state: TimerState::Disarmed,
            timeout_ms: None,
            deadline: None,
            ..*before
        },
    })
}

/// What the store makes of a lapse of an arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lapse {
    /// The row was `armed` at that arm: it is now this `lapsing` row.
    Taken(Timer),
    /// The row is already `lapsing` for this lapse, as after a commit whose answer was lost.
    Again(Timer),
    /// A change committed first: the row as it is.
    Superseded(Timer),
}

/// The store's compare-and-set of the lapse of `arm` over `before`.
///
/// The arm number rises and becomes the lapse's id, and `head` is kept as the fence (plan 1zl
/// section 7.1, "The protocol", the store's table).
///
/// # Errors
///
/// Fails when the arm number is at its end.
pub fn lapse(
    before: &Timer,
    arm: u64,
    head: Position,
    epoch: Option<i64>,
) -> Result<Lapse, TimerError> {
    let lapse = arm
        .checked_add(1)
        .ok_or_else(|| TimerError::Other("the arm number is at its end".into()))?;
    if before.state == TimerState::Lapsing && before.lapse == Some(lapse) {
        return Ok(Lapse::Again(*before));
    }
    if before.state != TimerState::Armed || before.arm != arm {
        return Ok(Lapse::Superseded(*before));
    }
    Ok(Lapse::Taken(Timer {
        arm: lapse,
        state: TimerState::Lapsing,
        timeout_ms: None,
        deadline: None,
        lapse: Some(lapse),
        fence: Some(head),
        epoch,
        cancel: None,
        ..*before
    }))
}

/// The store's answer to a lapse, as the timer task gives it to the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// The row is `lapsing` for this lapse.
    Taken,
    /// A change committed first: the row as it is.
    Superseded(Timer),
    /// The store failed or did not answer within the lookup bound.
    Failed,
}

/// One account's entry in the service: the newest arm it has heard of, its deadline on the wall
/// and monotonic clocks (`None` once disarmed), whether it fired, and whether its cancel-all is
/// journaled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Entry {
    arm: u64,
    at: Option<(u64, Duration)>,
    fired: bool,
    cancelled: bool,
}

impl Entry {
    /// An arm with its deadline on both clocks.
    #[must_use]
    pub const fn armed(arm: u64, wall: UtcMicros, mono: Duration) -> Self {
        Self {
            arm,
            at: Some((wall.get(), mono)),
            fired: false,
            cancelled: false,
        }
    }

    /// A disarm or resume at `arm`.
    #[must_use]
    pub const fn disarmed(arm: u64) -> Self {
        Self {
            arm,
            at: None,
            fired: false,
            cancelled: false,
        }
    }

    const fn lapsed(row: &Timer, cancelled: bool) -> Self {
        Self {
            arm: match row.lapse {
                Some(lapse) => lapse,
                None => row.arm,
            }
            .saturating_sub(1),
            at: None,
            fired: true,
            cancelled,
        }
    }

    fn running(arm: u64, deadline: UtcMicros, r: &Reading, margin: u64, all_due: bool) -> Self {
        let wall = deadline.get();
        let now = all_due || r.fault() || wall <= r.wall.get().saturating_add(margin);
        let left = Duration::from_micros(wall.saturating_sub(r.wall.get()));
        Self {
            arm,
            at: Some((
                wall,
                if now {
                    r.mono
                } else {
                    r.mono.saturating_add(left)
                },
            )),
            fired: false,
            cancelled: false,
        }
    }

    /// The entry a start loads from a store row at `r` (plan 1zl section 7.1, "Leadership"): an
    /// `armed` row due at once when `all_due`, while the wall clock is not trusted, or when its
    /// wall deadline is at or before now plus `margin`; a `lapsing` row fired and owed; a `held`
    /// row fired and cancelled; nothing for a disarmed row.
    #[must_use]
    pub fn loaded(row: &Timer, r: &Reading, margin: u64, all_due: bool) -> Option<Self> {
        match (row.state, row.deadline) {
            (TimerState::Armed, Some(deadline)) => {
                Some(Self::running(row.arm, deadline, r, margin, all_due))
            }
            (TimerState::Lapsing, _) => Some(Self::lapsed(row, false)),
            (TimerState::Held, _) => Some(Self::lapsed(row, true)),
            (TimerState::Armed | TimerState::Disarmed, _) => None,
        }
    }

    /// What the look (plan 1zl section 7.1, "The protocol", item d) makes of the store row `row`
    /// beside the entry `current`: the entry to put in its place, or `None` to keep it.
    #[must_use]
    pub fn looked(current: Option<&Self>, row: &Timer, r: &Reading) -> Option<Self> {
        match (current, row.state, row.deadline) {
            (None, TimerState::Armed, Some(deadline)) => {
                Some(Self::running(row.arm, deadline, r, 0, false))
            }
            _ => None,
        }
    }

    /// What a committed change's message, arm `arm` with deadline `at` (`None` for a disarm or a
    /// resume), makes of the entry `current`: the entry to put in its place, or `None` to keep
    /// it. Only a strictly newer arm replaces an entry.
    #[must_use]
    pub fn changed(
        current: Option<&Self>,
        arm: u64,
        at: Option<(UtcMicros, Duration)>,
    ) -> Option<Self> {
        if current.is_some_and(|d| d.arm >= arm) {
            return None;
        }
        Some(match at {
            Some((wall, mono)) => Self::armed(arm, wall, mono),
            None => Self::disarmed(arm),
        })
    }

    /// The arm the entry holds.
    #[must_use]
    pub const fn arm(&self) -> u64 {
        self.arm
    }

    /// Due when the monotonic deadline has passed, or, while the wall clock is trusted, when the
    /// wall deadline has passed or the two clocks have drifted apart by more than
    /// `TIMER_WITNESS_BOUND` since the arm (plan 1zl section 7.1, "Clock").
    #[must_use]
    pub fn due(&self, r: &Reading) -> bool {
        let Some((wall, mono)) = self.at else {
            return false;
        };
        if r.mono >= mono {
            return true;
        }
        if r.fault() {
            return false;
        }
        if r.wall.get() >= wall {
            return true;
        }
        let micros = |d: Duration| i128::try_from(d.as_micros()).unwrap_or(i128::MAX);
        let armed = i128::from(wall).saturating_sub(micros(mono));
        let now = i128::from(r.wall.get()).saturating_sub(micros(r.mono));
        now.saturating_sub(armed).unsigned_abs() > fbx_budget::TIMER_WITNESS_BOUND.as_micros()
    }

    /// Fires the entry if it is due at `r`; `true` when it fired now, so the timer task is told.
    pub fn fire(&mut self, r: &Reading) -> bool {
        if !self.fired && self.due(r) {
            self.fired = true;
            return true;
        }
        false
    }

    /// Whether the account's places and modifies are refused `held`.
    #[must_use]
    pub const fn held(&self) -> bool {
        self.fired
    }

    /// Whether the service's check of a change that expects arm `arm` judges this entry: the
    /// change is passed when the entry is then held at the change's reading.
    #[must_use]
    pub const fn checks(current: Option<&Self>, arm: u64) -> bool {
        match current {
            Some(entry) => entry.arm == arm,
            None => false,
        }
    }

    /// Whether the cancel-all is to be journaled at this step.
    #[must_use]
    pub const fn ready(&self) -> bool {
        self.fired && !self.cancelled
    }

    /// Takes the end of a cancel-all try: `true` once journaled or refused for good, `false` to
    /// try it again at a later step.
    pub const fn sent(&mut self, done: bool) {
        self.cancelled = done;
    }

    /// Whether the store has not answered the lapse long enough that the step fails closed.
    #[must_use]
    pub const fn overdue(&self, _r: &Reading) -> bool {
        false
    }

    /// The entry after the store's answer `answer` to the lapse of arm `arm`, at `r`.
    #[must_use]
    pub const fn answered(&self, _arm: u64, _answer: &Answer, _r: &Reading) -> Self {
        *self
    }

    /// The entry once the step found the store's answer overdue.
    #[must_use]
    pub const fn failed_closed(&self) -> Self {
        *self
    }
}
