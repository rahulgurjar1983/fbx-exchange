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
    /// The reading the change is judged and dated by: the one taken under the row lock, so no
    /// reading from before the service's check can be stale (rule (a)).
    const fn judged(&self) -> Reading {
        self.locked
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
    if matches!(change, Change::Arm(_) | Change::Disarm) && (at.asked.fault() || at.locked.fault())
    {
        return Err(TimerError::Clock);
    }
    let r = at.judged();
    if before.state == TimerState::Armed && matches!(change, Change::Arm(_) | Change::Disarm) {
        if before.deadline.is_some_and(|d| d <= r.wall) {
            return Err(TimerError::Lapsed(Box::new(*before)));
        }
        if at.checked {
            return Err(TimerError::Undecided(Box::new(*before)));
        }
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

/// Where the store stands on an entry's fire (rule (b)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Agreed {
    Asked,
    Taken,
    Failed,
}

/// One account's entry in the service.
///
/// The newest arm it has heard of, its deadline on the wall and monotonic clocks (`None` once
/// disarmed), whether it fired and when, where the store stands on the fire, and whether its
/// cancel-all is journaled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Entry {
    arm: u64,
    at: Option<(u64, Duration)>,
    fired: bool,
    fired_at: Duration,
    agreed: Agreed,
    cancelled: bool,
    adopted: bool,
}

impl Entry {
    /// An arm with its deadline on both clocks.
    #[must_use]
    pub const fn armed(arm: u64, wall: UtcMicros, mono: Duration) -> Self {
        Self {
            arm,
            at: Some((wall.get(), mono)),
            fired: false,
            fired_at: Duration::ZERO,
            agreed: Agreed::Asked,
            cancelled: false,
            adopted: false,
        }
    }

    /// A disarm or resume at `arm`.
    #[must_use]
    pub const fn disarmed(arm: u64) -> Self {
        Self {
            arm,
            at: None,
            fired: false,
            fired_at: Duration::ZERO,
            agreed: Agreed::Asked,
            cancelled: false,
            adopted: false,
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
            fired_at: Duration::ZERO,
            agreed: Agreed::Taken,
            cancelled,
            adopted: false,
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
            fired_at: Duration::ZERO,
            agreed: Agreed::Asked,
            cancelled: false,
            adopted: false,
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
    /// beside the entry `current`: the entry to put in its place, or `None` to keep it. An
    /// `armed` row newer than the entry is taken: the store committed it, so it superseded
    /// whatever the entry holds.
    #[must_use]
    pub fn looked(current: Option<&Self>, row: &Timer, r: &Reading) -> Option<Self> {
        match (row.state, row.deadline) {
            (TimerState::Armed, Some(_)) if current.is_none_or(|c| c.arm < row.arm) => {
                Self::taken(row, r)
            }
            _ => None,
        }
    }

    /// The entry the service takes from a store row while it runs (the look, or a superseded
    /// lapse): as a start loads it, except that an `armed` row read while the wall clock is not
    /// trusted is not due at once. Its deadline is then the monotonic reading plus the row's
    /// timeout, which is at or after the true deadline, since the row was committed at or before
    /// now: a client told "armed" is never fired early, and the arm's own message, with its exact
    /// deadlines, still replaces it (plan 1zl section 7.1, "Clock").
    fn taken(row: &Timer, r: &Reading) -> Option<Self> {
        match (row.state, row.deadline, row.timeout_ms) {
            (TimerState::Armed, Some(deadline), Some(ms)) if r.fault() => Some(Self {
                at: Some((
                    deadline.get(),
                    r.mono.saturating_add(Duration::from_millis(ms)),
                )),
                adopted: true,
                ..Self::running(row.arm, deadline, r, 0, false)
            }),
            (TimerState::Armed, Some(deadline), _) => Some(Self {
                adopted: true,
                ..Self::running(row.arm, deadline, r, 0, false)
            }),
            (TimerState::Disarmed, _, _) => Some(Self::disarmed(row.arm)),
            _ => Self::loaded(row, r, 0, false),
        }
    }

    /// What a committed change's message, arm `arm` with deadline `at` (`None` for a disarm or a
    /// resume), makes of the entry `current`: the entry to put in its place, or `None` to keep
    /// it. A strictly newer arm replaces an entry; the same arm replaces one taken from the store
    /// that has not fired, since the message's deadlines are exact.
    #[must_use]
    pub fn changed(
        current: Option<&Self>,
        arm: u64,
        at: Option<(UtcMicros, Duration)>,
    ) -> Option<Self> {
        if current.is_some_and(|d| d.arm > arm || d.arm == arm && (!d.adopted || d.fired)) {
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
    /// `TIMER_WITNESS_BOUND` since the arm (plan 1zl section 7.1, "Clock"). An entry taken from
    /// the store has no arm reading to drift from, so only its two deadlines count.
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
        if self.adopted {
            return false;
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
            self.fired_at = r.mono;
            self.agreed = Agreed::Asked;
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

    /// Whether the cancel-all is to be journaled at this step: fired, not yet journaled, and the
    /// store took the lapse or failed or was silent (rule (b)).
    #[must_use]
    pub fn ready(&self) -> bool {
        self.fired && !self.cancelled && self.agreed != Agreed::Asked
    }

    /// Takes the end of a cancel-all try: `true` once journaled or refused for good, `false` to
    /// try it again at a later step.
    pub const fn sent(&mut self, done: bool) {
        self.cancelled = done;
    }

    /// Whether the store has not answered the lapse for `LOOKUP_BOUND` since the fire, so the
    /// step fails closed (rule (b)).
    #[must_use]
    pub fn overdue(&self, r: &Reading) -> bool {
        self.fired
            && !self.cancelled
            && self.agreed == Agreed::Asked
            && r.mono.saturating_sub(self.fired_at) >= fbx_budget::LOOKUP_BOUND
    }

    /// The entry after the store's answer `answer` to the lapse of arm `arm`, at `r` (rule (b)):
    /// taken, the cancel-all is due; failed, it is due anyway (fail closed); superseded, the
    /// entry becomes the row as a start loads it, so a hold the store did not agree to ends and
    /// nothing more is cancelled. An answer about another arm changes nothing.
    #[must_use]
    pub fn answered(&self, arm: u64, answer: &Answer, r: &Reading) -> Self {
        if arm != self.arm || !self.fired {
            return *self;
        }
        match answer {
            Answer::Taken => Self {
                agreed: Agreed::Taken,
                ..*self
            },
            Answer::Failed if self.agreed == Agreed::Asked => self.failed_closed(),
            Answer::Failed => *self,
            Answer::Superseded(row) => {
                Self::taken(row, r).unwrap_or_else(|| Self::disarmed(row.arm))
            }
        }
    }

    /// The entry once the store failed or was silent: its cancel-all is due (fail closed).
    #[must_use]
    pub const fn failed_closed(&self) -> Self {
        Self {
            agreed: Agreed::Failed,
            ..*self
        }
    }
}
