//! The cancel-after protocol explorer (plan 1zl section 7.1, "The protocol", "Exhaustive
//! check"): every interleaving of the protocol's events for one account, breadth first, with
//! visited states hashed and no randomness. Every decision is the production code's
//! (`fbx_api::timer_protocol`); the channels, the timer task's record, the clock, the orders and
//! the journal are modelled here.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::hash::{BuildHasherDefault, Hasher};
use std::time::Duration;

use fbx_api::ClockHealth;
use fbx_api::timer_protocol::{Answer, Commit, Entry, Lapse, Reading, commit, lapse};
use fbx_api::timers::{Change, Timer, TimerError, TimerState};
use fbx_core::AccountId;
use fbx_journal::{Generation, Position, UtcMicros};

const SECOND: u64 = 1_000_000;
const EPOCH: u64 = 1_764_000_000 * SECOND;
const TIMEOUT_MS: u64 = 2_000;
const IN_FLIGHT: usize = 1;

fn reading(second: u64, trusted: bool) -> Reading {
    Reading {
        wall: UtcMicros::new(EPOCH + second * SECOND),
        mono: Duration::from_secs(second),
        health: ClockHealth {
            offset_ns: 0,
            error_ns: 0,
            synced: trusted,
        },
    }
}

fn account() -> AccountId {
    AccountId::new(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Row {
    arm: u64,
    state: u8,
    deadline: Option<u64>,
    lapse: Option<u64>,
}

impl Row {
    fn of(t: &Timer) -> Self {
        Self {
            arm: t.arm,
            state: match t.state {
                TimerState::Disarmed => 0,
                TimerState::Armed => 1,
                TimerState::Lapsing => 2,
                TimerState::Held => 3,
            },
            deadline: t.deadline.map(UtcMicros::get),
            lapse: t.lapse,
        }
    }

    fn timer(self) -> Timer {
        Timer {
            account: account(),
            arm: self.arm,
            state: match self.state {
                0 => TimerState::Disarmed,
                1 => TimerState::Armed,
                2 => TimerState::Lapsing,
                _ => TimerState::Held,
            },
            timeout_ms: self.deadline.map(|_| TIMEOUT_MS),
            deadline: self.deadline.map(UtcMicros::new),
            lapse: self.lapse,
            fence: None,
            epoch: None,
            cancel: None,
        }
    }

    fn lapsed_by_the_store(self, second: u64) -> bool {
        match self.state {
            1 => self
                .deadline
                .is_some_and(|d| d <= reading(second, true).wall.get()),
            2 | 3 => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Stage {
    Asked,
    Checked(bool),
    Sent(u64, Option<(UtcMicros, Duration)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Flight {
    arm: bool,
    expect: u64,
    asked: u64,
    asked_trusted: bool,
    stage: Stage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Said {
    Taken,
    Superseded(Row),
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Task {
    arm: u64,
    lapsed: bool,
    cancel: bool,
    told_failed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Left {
    seconds: u64,
    arms: u8,
    disarms: u8,
    places: u8,
    crashes: u8,
    takeovers: u8,
    losses: u8,
    failures: u8,
    outages: u8,
    faults: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Slots<T: Copy, const N: usize>([Option<T>; N]);

impl<T: Copy, const N: usize> Slots<T, N> {
    const fn new() -> Self {
        Self([None; N])
    }

    fn len(&self) -> usize {
        self.0.iter().take_while(|s| s.is_some()).count()
    }

    fn is_empty(&self) -> bool {
        self.0[0].is_none()
    }

    fn get(&self, i: usize) -> Option<&T> {
        self.0.get(i).and_then(Option::as_ref)
    }

    fn push(&mut self, t: T) {
        let at = self.len();
        assert!(at < N, "the model holds at most {N} here");
        self.0[at] = Some(t);
    }

    fn remove(&mut self, i: usize) -> T {
        let t = self.0[i].expect("a slot in use");
        self.0.copy_within(i + 1.., i);
        self.0[N - 1] = None;
        t
    }

    fn clear(&mut self) {
        self.0 = [None; N];
    }
}

impl<T: Copy, const N: usize> std::ops::Index<usize> for Slots<T, N> {
    type Output = T;

    fn index(&self, index: usize) -> &T {
        self.0[index].as_ref().expect("a slot in use")
    }
}

impl<T: Copy, const N: usize> std::ops::IndexMut<usize> for Slots<T, N> {
    fn index_mut(&mut self, index: usize) -> &mut T {
        self.0[index].as_mut().expect("a slot in use")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one fact of the modelled world"
)]
struct World {
    now: u64,
    row: Row,
    up: bool,
    entry: Option<Entry>,
    task: Option<Task>,
    answers: Slots<(u64, Said), 8>,
    flights: Slots<Flight, IN_FLIGHT>,
    outage: bool,
    store_down: bool,
    trusted: bool,
    early: bool,
    start_due_arm: Option<u64>,
    look: Option<Row>,
    resting: bool,
    owed: bool,
    cancels: u8,
    left: Left,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    AskArm,
    AskDisarm,
    Check(usize),
    Commit(usize),
    Deliver(usize),
    Lose(usize),
    Place,
    Tick,
    UntrustedTick,
    Step,
    TaskCall,
    StoreFails,
    StoreBack,
    Answer,
    LookReads,
    LookApplies,
    ClockFaults,
    ClockTrusted,
    OutageStarts,
    OutageEnds,
    Crash,
    Takeover,
    Start,
}

impl Event {
    const fn internal(self) -> bool {
        matches!(
            self,
            Self::Check(_)
                | Self::Commit(_)
                | Self::Deliver(_)
                | Self::Step
                | Self::UntrustedTick
                | Self::TaskCall
                | Self::Answer
                | Self::LookReads
                | Self::LookApplies
                | Self::OutageEnds
                | Self::Start
        )
    }
}

impl World {
    const fn first(left: Left) -> Self {
        Self {
            now: 0,
            row: Row {
                arm: 0,
                state: 0,
                deadline: None,
                lapse: None,
            },
            up: true,
            entry: None,
            task: None,
            answers: Slots::new(),
            flights: Slots::new(),
            outage: false,
            store_down: false,
            trusted: true,
            early: false,
            start_due_arm: None,
            look: None,
            resting: true,
            owed: false,
            cancels: 0,
            left,
        }
    }

    fn told_fired(&mut self, arm: u64) {
        if self.task.is_none_or(|t| t.arm < arm) {
            self.task = Some(Task {
                arm,
                lapsed: false,
                cancel: false,
                told_failed: false,
            });
        }
    }

    fn told_cancelled(&mut self, arm: u64) {
        match self.task {
            Some(ref mut t) if t.arm == arm => t.cancel = true,
            Some(t) if t.arm > arm => {}
            _ => {
                self.task = Some(Task {
                    arm,
                    lapsed: false,
                    cancel: true,
                    told_failed: false,
                });
            }
        }
    }

    fn held_at_a_reading(&mut self, r: Reading) -> bool {
        let Some(mut entry) = self.entry else {
            return false;
        };
        let fired = entry.fire(&r);
        let held = entry.held();
        self.entry = Some(entry);
        if fired {
            self.told_fired(entry.arm());
        }
        held
    }

    fn gone(&mut self) {
        self.up = false;
        self.entry = None;
        self.task = None;
        self.answers.clear();
        self.flights.clear();
        self.look = None;
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm for each event of the protocol"
    )]
    #[expect(
        clippy::many_single_char_names,
        reason = "w is the world, r its reading, f, t and m a change, timer and message"
    )]
    fn after(&self, event: Event) -> Option<Self> {
        let mut w = *self;
        let r = reading(w.now, w.trusted);
        match event {
            Event::AskArm | Event::AskDisarm => {
                let arm = event == Event::AskArm;
                let left = if arm {
                    &mut w.left.arms
                } else {
                    &mut w.left.disarms
                };
                if !w.up || !w.trusted || w.flights.len() >= IN_FLIGHT || *left == 0 {
                    return None;
                }
                *left -= 1;
                w.flights.push(Flight {
                    arm,
                    expect: w.row.arm,
                    asked: w.now,
                    asked_trusted: w.trusted,
                    stage: Stage::Asked,
                });
            }
            Event::Check(i) => {
                let f = *w.flights.get(i)?;
                if !w.up || f.stage != Stage::Asked {
                    return None;
                }
                let checked = Entry::checks(w.entry.as_ref(), f.expect)
                    && w.held_at_a_reading(reading(f.asked, f.asked_trusted));
                w.flights[i].stage = Stage::Checked(checked);
            }
            Event::Commit(i) => {
                let f = *w.flights.get(i)?;
                let Stage::Checked(checked) = f.stage else {
                    return None;
                };
                if !w.up {
                    return None;
                }
                if w.store_down {
                    w.flights.remove(i);
                    return Some(w);
                }
                let at = Commit {
                    asked: reading(f.asked, f.asked_trusted),
                    locked: r,
                    checked,
                };
                let change = if f.arm {
                    Change::Arm(TIMEOUT_MS)
                } else {
                    Change::Disarm
                };
                match commit(&w.row.timer(), change, f.expect, &at) {
                    Ok(t) => {
                        w.row = Row::of(&t);
                        match at.message(&t) {
                            Some(m) => w.flights[i].stage = Stage::Sent(t.arm, m),
                            None => {
                                w.flights.remove(i);
                            }
                        }
                    }
                    Err(_) => {
                        w.flights.remove(i);
                    }
                }
            }
            Event::Deliver(i) | Event::Lose(i) => {
                let f = *w.flights.get(i)?;
                let Stage::Sent(arm, m) = f.stage else {
                    return None;
                };
                if !w.up {
                    return None;
                }
                if event == Event::Lose(i) {
                    if w.left.losses == 0 {
                        return None;
                    }
                    w.left.losses -= 1;
                } else if let Some(entry) = Entry::changed(w.entry.as_ref(), arm, m) {
                    w.entry = Some(entry);
                }
                w.flights.remove(i);
            }
            Event::Place => {
                if !w.up || w.outage || w.left.places == 0 {
                    return None;
                }
                w.left.places -= 1;
                if !w.held_at_a_reading(r) {
                    w.resting = true;
                    if w.row.lapsed_by_the_store(w.now) {
                        w.owed = true;
                    }
                }
            }
            Event::Tick | Event::UntrustedTick => {
                let last = if event == Event::Tick {
                    w.left.seconds
                } else if !w.trusted
                    && w.entry.is_some_and(|e| {
                        !e.held()
                            && !e.due(&reading(w.now, false))
                            && e.due(&reading(w.now + TIMEOUT_MS / 1_000, false))
                    })
                {
                    w.now + 1
                } else {
                    return None;
                };
                if w.now >= last {
                    return None;
                }
                w.now += 1;
                let passed = w.row.state == 1
                    && w.row.deadline.is_some_and(|d| {
                        d > reading(self.now, true).wall.get()
                            && d <= reading(w.now, true).wall.get()
                    });
                if passed && w.resting {
                    w.owed = true;
                }
            }
            Event::Step => {
                if !w.up {
                    return None;
                }
                let mut entry = w.entry?;
                if entry.overdue(&r) {
                    entry = entry.failed_closed();
                }
                if entry.fire(&r) {
                    w.told_fired(entry.arm());
                }
                if entry.ready() && !w.outage {
                    w.resting = false;
                    w.owed = false;
                    w.cancels += 1;
                    entry.sent(true);
                    w.told_cancelled(entry.arm());
                }
                w.entry = Some(entry);
            }
            Event::StoreFails => {
                if w.store_down || w.left.failures == 0 {
                    return None;
                }
                w.left.failures -= 1;
                w.store_down = true;
            }
            Event::StoreBack => {
                if !w.store_down {
                    return None;
                }
                w.store_down = false;
                if let Some(ref mut task) = w.task {
                    task.told_failed = false;
                }
            }
            Event::TaskCall => {
                let task = w.task?;
                if !w.up || (task.lapsed && !task.cancel) {
                    return None;
                }
                if w.store_down {
                    if task.lapsed || task.told_failed {
                        return None;
                    }
                    w.task = Some(Task {
                        told_failed: true,
                        ..task
                    });
                    w.answers.push((task.arm, Said::Failed));
                } else if !task.lapsed {
                    let head = Position::new(Generation::new(1), 1);
                    match lapse(&w.row.timer(), task.arm, head, None).ok()? {
                        Lapse::Taken(t) | Lapse::Again(t) => {
                            if w.row.state == 1
                                && w.row
                                    .deadline
                                    .is_some_and(|d| d > reading(w.now, true).wall.get())
                                && w.start_due_arm != Some(task.arm)
                            {
                                w.early = true;
                            }
                            w.row = Row::of(&t);
                            w.task = Some(Task {
                                lapsed: true,
                                ..task
                            });
                            w.answers.push((task.arm, Said::Taken));
                        }
                        Lapse::Superseded(t) => {
                            w.task = None;
                            w.answers.push((task.arm, Said::Superseded(Row::of(&t))));
                        }
                    }
                } else {
                    if w.row.state == 2 && w.row.lapse == Some(task.arm + 1) {
                        w.row.state = 3;
                    }
                    w.task = None;
                }
            }
            Event::Answer => {
                if !w.up || w.answers.is_empty() {
                    return None;
                }
                let (arm, said) = w.answers.remove(0);
                let answer = match said {
                    Said::Taken => Answer::Taken,
                    Said::Superseded(row) => Answer::Superseded(row.timer()),
                    Said::Failed => Answer::Failed,
                };
                if let Some(entry) = w.entry {
                    w.entry = Some(entry.answered(arm, &answer, &r));
                }
            }
            Event::LookReads => {
                if !w.up
                    || w.store_down
                    || w.row.state != 1
                    || w.look.is_some()
                    || Entry::looked(w.entry.as_ref(), &w.row.timer(), &r).is_none()
                {
                    return None;
                }
                w.look = Some(w.row);
            }
            Event::LookApplies => {
                let row = w.look.take()?;
                if !w.up {
                    return None;
                }
                if let Some(entry) = Entry::looked(w.entry.as_ref(), &row.timer(), &r) {
                    w.entry = Some(entry);
                }
            }
            Event::ClockFaults => {
                if !w.trusted || w.left.faults == 0 {
                    return None;
                }
                w.left.faults -= 1;
                w.trusted = false;
            }
            Event::ClockTrusted => {
                if w.trusted {
                    return None;
                }
                w.trusted = true;
            }
            Event::OutageStarts => {
                if w.outage || w.left.outages == 0 {
                    return None;
                }
                w.left.outages -= 1;
                w.outage = true;
            }
            Event::OutageEnds => {
                if !w.outage {
                    return None;
                }
                w.outage = false;
            }
            Event::Crash | Event::Takeover => {
                let crash = event == Event::Crash;
                if !w.up || !crash && w.left.crashes > 0 {
                    return None;
                }
                let left = if crash {
                    &mut w.left.crashes
                } else {
                    &mut w.left.takeovers
                };
                if *left == 0 {
                    return None;
                }
                *left -= 1;
                w.gone();
            }
            Event::Start => {
                if w.up || w.store_down {
                    return None;
                }
                w.up = true;
                let margin =
                    u64::try_from(fbx_budget::TIMER_RESTART_MARGIN.as_micros()).expect("micros");
                w.start_due_arm = (w.row.state == 1
                    && (!w.trusted
                        || w.row.deadline.is_some_and(|d| {
                            d <= reading(w.now, true).wall.get().saturating_add(margin)
                        })))
                .then_some(w.row.arm);
                w.entry = Entry::loaded(
                    &w.row.timer(),
                    &r,
                    u64::try_from(fbx_budget::TIMER_RESTART_MARGIN.as_micros()).expect("micros"),
                    false,
                );
            }
        }
        (w != *self).then_some(w)
    }

    fn events(&self) -> Vec<Event> {
        let mut all = vec![Event::AskArm, Event::AskDisarm];
        for i in 0..self.flights.len() {
            all.extend([
                Event::Check(i),
                Event::Commit(i),
                Event::Deliver(i),
                Event::Lose(i),
            ]);
        }
        all.extend([
            Event::Place,
            Event::Tick,
            Event::UntrustedTick,
            Event::Step,
            Event::TaskCall,
            Event::StoreFails,
            Event::StoreBack,
            Event::Answer,
            Event::LookReads,
            Event::LookApplies,
            Event::ClockFaults,
            Event::ClockTrusted,
            Event::OutageStarts,
            Event::OutageEnds,
            Event::Crash,
            Event::Takeover,
            Event::Start,
        ]);
        all
    }

    fn settled(&self) -> bool {
        if self.store_down {
            return !(self.up && self.owed && self.entry.is_some_and(|e| e.held()));
        }
        let held_alone = self.up
            && self.entry.is_some_and(|e| e.held())
            && !self.row.lapsed_by_the_store(self.now);
        !self.owed && !held_alone
    }

    fn durable(&self) -> bool {
        !self.owed || matches!(self.row.state, 1 | 2) && self.row.lapsed_by_the_store(self.now)
    }
}

#[derive(Default)]
struct Fnv(u64);

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0_u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(word));
        }
    }

    fn write_u8(&mut self, i: u8) {
        self.write_u64(u64::from(i));
    }

    fn write_u32(&mut self, i: u32) {
        self.write_u64(u64::from(i));
    }

    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x0100_0000_01b3).rotate_left(29);
    }

    fn write_usize(&mut self, i: usize) {
        self.write_u64(u64::try_from(i).unwrap_or(u64::MAX));
    }
}

type Pinned = BuildHasherDefault<Fnv>;

const UNKNOWN: u8 = 0;
const WALKING: u8 = 1;
const CANCELS: u8 = 2;
const STRANDS: u8 = 3;

struct Explorer {
    seen: HashMap<World, u32, Pinned>,
    worlds: Vec<World>,
    parent: Vec<Option<(u32, Event)>>,
    live: Vec<u8>,
}

impl Explorer {
    fn index(&self, w: &World) -> usize {
        usize::try_from(self.seen[w]).expect("an index")
    }

    fn quiescent_cancels(&mut self, start: usize) -> bool {
        let mut stack = vec![(start, false)];
        while let Some((i, expanded)) = stack.pop() {
            if self.live[i] >= CANCELS {
                continue;
            }
            let next: Vec<usize> = {
                let w = &self.worlds[i];
                w.events()
                    .into_iter()
                    .filter(|e| e.internal())
                    .filter_map(|e| w.after(e))
                    .map(|n| self.index(&n))
                    .collect()
            };
            if expanded {
                let good = if next.is_empty() {
                    self.worlds[i].settled()
                } else {
                    next.iter().all(|&j| self.live[j] == CANCELS)
                };
                self.live[i] = if good { CANCELS } else { STRANDS };
                continue;
            }
            if self.live[i] == WALKING {
                self.live[i] = STRANDS;
                continue;
            }
            self.live[i] = WALKING;
            stack.push((i, true));
            for j in next {
                if self.live[j] == UNKNOWN {
                    stack.push((j, false));
                }
            }
        }
        self.live[start] == CANCELS
    }

    fn trace(&self, mut i: usize) -> Vec<(Event, World)> {
        let mut steps = Vec::new();
        while let Some((from, event)) = self.parent[i] {
            steps.push((event, self.worlds[i]));
            i = usize::try_from(from).expect("an index");
        }
        steps.reverse();
        steps
    }
}

fn kind(steps: &[(Event, World)], what: &str) -> String {
    let has = |f: &dyn Fn(Event) -> bool| steps.iter().any(|(e, _)| f(*e));
    let mut k = what.to_owned();
    for (name, there) in [
        ("lost message", has(&|e| matches!(e, Event::Lose(_)))),
        ("crash", has(&|e| e == Event::Crash)),
        ("takeover", has(&|e| e == Event::Takeover)),
        ("store down", has(&|e| e == Event::StoreFails)),
        ("clock untrusted", has(&|e| e == Event::ClockFaults)),
        ("records outage", has(&|e| e == Event::OutageStarts)),
        ("disarm", has(&|e| e == Event::AskDisarm)),
        (
            "a place refused held, then a re-arm committed",
            steps
                .iter()
                .position(|(e, w)| *e == Event::Place && w.entry.is_some_and(|d| d.held()))
                .is_some_and(|refused| {
                    (refused + 1..steps.len()).any(|c| {
                        matches!(steps[c].0, Event::Commit(_))
                            && steps[c - 1].1.flights.get(0).is_some_and(|f| f.arm)
                            && steps[c].1.row.arm > steps[c - 1].1.row.arm
                    })
                }),
        ),
        (
            "three arms",
            steps.iter().filter(|(e, _)| *e == Event::AskArm).count() >= 3,
        ),
    ] {
        if there {
            let _ = write!(k, ", {name}");
        }
    }
    k
}

fn shown(steps: &[(Event, World)]) -> String {
    let mut out = String::new();
    for (event, w) in steps {
        let _ = writeln!(
            out,
            "    {event:?} -> t={} row={:?} up={} entry={:?} task={:?} answers={:?} flights={:?} outage={} resting={} owed={} cancels={}",
            w.now,
            w.row,
            w.up,
            w.entry,
            w.task,
            w.answers,
            w.flights,
            w.outage,
            w.resting,
            w.owed,
            w.cancels
        );
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    OwedLapse,
    HeldAfterCancel,
    CancelAfterCrash,
    OwedAfterLostMessage,
    Superseded,
    CancelWhileStoreDown,
    LookAdoptsUntrusted,
    SupersededAdoptsUntrusted,
    FailClosedUntrusted,
    DisarmUntrusted,
}

const COMMON: [Class; 4] = [
    Class::OwedLapse,
    Class::HeldAfterCancel,
    Class::OwedAfterLostMessage,
    Class::Superseded,
];

fn moved(w: &World, event: Event, next: &World) -> Option<Class> {
    if w.trusted {
        return None;
    }
    match event {
        Event::LookApplies if next.entry != w.entry => Some(Class::LookAdoptsUntrusted),
        Event::Answer
            if next.entry != w.entry
                && matches!(w.answers.get(0), Some((_, Said::Superseded(_)))) =>
        {
            Some(Class::SupersededAdoptsUntrusted)
        }
        Event::Step if w.store_down && next.cancels > w.cancels => Some(Class::FailClosedUntrusted),
        Event::Commit(i) if w.flights.get(i).is_some_and(|f| !f.arm) => {
            Some(Class::DisarmUntrusted)
        }
        _ => None,
    }
}

fn state_classes(w: &World, bounds: Left, classes: &mut std::collections::BTreeSet<Class>) {
    for (class, there) in [
        (Class::OwedLapse, w.owed),
        (Class::HeldAfterCancel, w.cancels > 0 && w.row.state == 3),
        (
            Class::CancelAfterCrash,
            (w.left.crashes, w.left.takeovers) != (bounds.crashes, bounds.takeovers)
                && w.cancels > 0,
        ),
        (
            Class::OwedAfterLostMessage,
            w.left.losses < bounds.losses && w.owed,
        ),
        (
            Class::Superseded,
            w.answers
                .0
                .iter()
                .flatten()
                .any(|(_, said)| matches!(said, Said::Superseded(_))),
        ),
        (Class::CancelWhileStoreDown, w.store_down && w.cancels > 0),
    ] {
        if there {
            classes.insert(class);
        }
    }
}

fn explore(bounds: Left, needs: &[Class]) {
    let from = std::time::Instant::now();
    let first = World::first(bounds);
    let mut seen = HashMap::with_hasher(Pinned::default());
    seen.insert(first, 0);
    let mut x = Explorer {
        seen,
        worlds: vec![first],
        parent: vec![None],
        live: Vec::new(),
    };
    let mut classes = std::collections::BTreeSet::new();
    let mut i = 0;
    while i < x.worlds.len() {
        let w = x.worlds[i];
        for event in w.events() {
            let Some(next) = w.after(event) else {
                continue;
            };
            if let Some(class) = moved(&w, event, &next) {
                classes.insert(class);
            }
            let j = u32::try_from(x.worlds.len()).expect("states fit in u32");
            let std::collections::hash_map::Entry::Vacant(free) = x.seen.entry(next) else {
                continue;
            };
            free.insert(j);
            x.worlds.push(next);
            x.parent
                .push(Some((u32::try_from(i).expect("an index"), event)));
        }
        i += 1;
    }
    let searched = from.elapsed();
    x.live = vec![UNKNOWN; x.worlds.len()];
    for w in &x.worlds {
        state_classes(w, bounds, &mut classes);
    }
    let mut found: Vec<(String, usize)> = Vec::new();
    for i in 0..x.worlds.len() {
        let w = &x.worlds[i];
        let durable = w.durable();
        let bad = if w.early {
            Some("the store took a lapse of an arm whose deadline had not passed")
        } else if !durable {
            Some("owed but not durable in the store")
        } else if !x.quiescent_cancels(i) {
            Some(
                "once events stop: an owed cancel-all not journaled, or a hold the store did not take",
            )
        } else {
            None
        };
        if let Some(what) = bad {
            let k = kind(&x.trace(i), what);
            if !found.iter().any(|(seen, _)| *seen == k) {
                found.push((k, i));
            }
        }
    }
    let deepest = x.trace(x.worlds.len() - 1).len();
    eprintln!(
        "explored {} states, depth {deepest}, search {searched:?}, all checks {:?}; bounds {bounds:?}, {IN_FLIGHT} change in flight, timeout {TIMEOUT_MS} ms",
        x.worlds.len(),
        from.elapsed()
    );
    let mut report = String::new();
    for (k, i) in &found {
        let steps = x.trace(*i);
        let _ = writeln!(report, "COUNTEREXAMPLE ({k}), {} events:", steps.len());
        report.push_str(&shown(&steps));
    }
    assert!(found.is_empty(), "{report}");
    let missing: Vec<&Class> = needs.iter().filter(|c| !classes.contains(c)).collect();
    assert!(
        missing.is_empty(),
        "the search never reached the event classes it exists for: {missing:?}"
    );
}

#[test]
fn every_interleaving_of_two_arms_a_disarm_two_places_a_crash_a_takeover_a_lost_message_a_store_failure_and_a_records_outage_cancels_a_lapsed_deadline_s_orders()
 {
    explore(
        Left {
            seconds: 2,
            arms: 2,
            disarms: 1,
            places: 2,
            crashes: 1,
            takeovers: 1,
            losses: 1,
            failures: 1,
            outages: 1,
            faults: 0,
        },
        &[
            COMMON.as_slice(),
            &[Class::CancelAfterCrash, Class::CancelWhileStoreDown],
        ]
        .concat(),
    );
}

#[test]
fn every_interleaving_of_two_arms_a_place_a_lost_message_a_crash_a_store_failure_and_an_untrusted_wall_clock_never_takes_a_lapse_early_and_still_cancels()
 {
    explore(
        Left {
            seconds: 2,
            arms: 2,
            disarms: 0,
            places: 1,
            crashes: 1,
            takeovers: 0,
            losses: 1,
            failures: 1,
            outages: 0,
            faults: 1,
        },
        &[
            COMMON.as_slice(),
            &[
                Class::CancelAfterCrash,
                Class::CancelWhileStoreDown,
                Class::LookAdoptsUntrusted,
                Class::SupersededAdoptsUntrusted,
                Class::FailClosedUntrusted,
            ],
        ]
        .concat(),
    );
}

#[test]
fn every_interleaving_of_an_arm_a_disarm_a_place_a_lost_message_and_an_untrusted_wall_clock_cancels_and_refuses_the_disarm()
 {
    explore(
        Left {
            seconds: 2,
            arms: 1,
            disarms: 1,
            places: 1,
            crashes: 0,
            takeovers: 0,
            losses: 1,
            failures: 0,
            outages: 0,
            faults: 1,
        },
        &[
            Class::OwedLapse,
            Class::OwedAfterLostMessage,
            Class::LookAdoptsUntrusted,
            Class::DisarmUntrusted,
        ],
    );
}

#[test]
fn every_interleaving_of_three_arms_two_places_a_lost_message_a_crash_and_a_records_outage_cancels_a_lapsed_deadline_s_orders()
 {
    explore(
        Left {
            seconds: 4,
            arms: 3,
            disarms: 0,
            places: 2,
            crashes: 1,
            takeovers: 0,
            losses: 1,
            failures: 0,
            outages: 1,
            faults: 0,
        },
        &[COMMON.as_slice(), &[Class::CancelAfterCrash]].concat(),
    );
}

fn settles(start: &World) -> bool {
    let start = *start;
    let mut seen = HashMap::with_hasher(Pinned::default());
    seen.insert(start, 0);
    let mut x = Explorer {
        seen,
        worlds: vec![start],
        parent: vec![None],
        live: Vec::new(),
    };
    let mut i = 0;
    while i < x.worlds.len() {
        let w = x.worlds[i];
        for event in w.events().into_iter().filter(|e| e.internal()) {
            let Some(next) = w.after(event) else {
                continue;
            };
            let j = u32::try_from(x.worlds.len()).expect("states fit in u32");
            if let std::collections::hash_map::Entry::Vacant(free) = x.seen.entry(next) {
                free.insert(j);
                x.worlds.push(next);
                x.parent
                    .push(Some((u32::try_from(i).expect("an index"), event)));
            }
        }
        i += 1;
    }
    x.live = vec![UNKNOWN; x.worlds.len()];
    x.quiescent_cancels(0)
}

fn replay(name: &str, bounds: Left, walk: &[Event]) {
    let mut w = World::first(bounds);
    let mut steps = Vec::new();
    for &event in walk {
        match w.after(event) {
            Some(next) => {
                w = next;
                steps.push((event, w));
            }
            None => {
                eprintln!("{name}: {event:?} changes nothing here");
            }
        }
    }
    let durable = w.durable();
    let settled = settles(&w);
    assert!(
        !w.early && durable && settled,
        "{name}: a lapse taken before its deadline {}, durable in the store {durable}, cancelled once events stop {settled}:\n{}",
        w.early,
        shown(&steps)
    );
}

const WALKS: Left = Left {
    seconds: 4,
    arms: 3,
    disarms: 0,
    places: 2,
    crashes: 0,
    takeovers: 0,
    losses: 1,
    failures: 0,
    outages: 0,
    faults: 1,
};

#[test]
fn the_review_s_walk_a_rearm_checked_before_the_deadline_and_committed_after_a_place_was_refused_held_leaves_nothing_owed()
 {
    replay(
        "the #260 review's P1 walk",
        WALKS,
        &[
            Event::AskArm,
            Event::Check(0),
            Event::Commit(0),
            Event::Deliver(0),
            Event::Tick,
            Event::AskArm,
            Event::Check(0),
            Event::Tick,
            Event::Place,
            Event::Commit(0),
            Event::Deliver(0),
        ],
    );
}

#[test]
fn the_review_s_walk_a_change_whose_check_met_another_arm_after_a_lost_message_leaves_nothing_owed()
{
    replay(
        "the #260 review's P2 walk",
        WALKS,
        &[
            Event::AskArm,
            Event::Check(0),
            Event::Commit(0),
            Event::Deliver(0),
            Event::AskArm,
            Event::Check(0),
            Event::Commit(0),
            Event::Lose(0),
            Event::Tick,
            Event::AskArm,
            Event::Check(0),
            Event::Tick,
            Event::Place,
            Event::TaskCall,
            Event::Commit(0),
            Event::Deliver(0),
        ],
    );
}

#[test]
fn the_round_9_walk_a_superseded_lapse_answered_under_an_untrusted_clock_never_fires_the_new_arm_early()
 {
    replay(
        "the round 9 F1 walk",
        WALKS,
        &[
            Event::AskArm,
            Event::Check(0),
            Event::Commit(0),
            Event::Deliver(0),
            Event::Tick,
            Event::AskArm,
            Event::Check(0),
            Event::Commit(0),
            Event::Tick,
            Event::Place,
            Event::TaskCall,
            Event::ClockFaults,
            Event::Answer,
            Event::Step,
            Event::TaskCall,
            Event::Deliver(0),
        ],
    );
}

#[test]
fn a_change_the_service_found_passed_while_the_store_s_row_still_runs_is_refused_undecided_not_lapsed()
 {
    let row = Row {
        arm: 1,
        state: 1,
        deadline: Some(reading(3, true).wall.get()),
        lapse: None,
    }
    .timer();
    let at = Commit {
        asked: reading(1, true),
        locked: reading(1, true),
        checked: true,
    };
    let refused = commit(&row, Change::Arm(TIMEOUT_MS), 1, &at);
    assert!(
        matches!(refused, Err(TimerError::Undecided(_))),
        "a fire the store has not taken may still be superseded, so the change is not told the timer lapsed: {refused:?}"
    );
}
