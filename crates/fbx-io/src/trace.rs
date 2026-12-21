//! A log of the lease checks and the bounded operations a writer's path runs, for tests that
//! hold each path to the gap model in `fbx-budget` (fbx-exchange spec 2).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use fbx_budget::Op;

/// One entry of a [`Trace`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A lease check: the threshold it renews at, and whether it renewed.
    Check {
        /// The time since the last renewal at which it renews.
        threshold: Duration,
        /// Whether it renewed.
        renewed: bool,
    },
    /// A bounded operation.
    Op(Op),
}

/// A step of a segment rebuild (plan 1zzb), as [`Trace::rebuild_steps`] lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Off {
    /// The rebuild started.
    Start,
    /// It began parsing the records' lines.
    Parse,
    /// It began cutting the segment.
    Cut,
    /// It began scanning for an outcome.
    Scan,
    /// It began hashing the segment's bytes.
    Sha,
    /// It ended: with a result, or with none because it was cancelled.
    End(bool),
    /// It never started: it was cancelled while it waited to start.
    Skipped,
}

/// A shared log of [`Event`]s, in the order they happened, and of the segment rebuild steps,
/// each with the task it ran on, kept apart so a path's events do not depend on task ids.
#[derive(Debug, Clone, Default)]
pub struct Trace(Arc<Logs>);

type Logs = (Mutex<Vec<Event>>, Mutex<Vec<Step>>);

/// One segment rebuild step and the task it ran on, if any.
pub type Step = (Off, Option<tokio::task::Id>);

impl Trace {
    #[cfg(feature = "test-util")]
    /// Every event so far.
    #[must_use]
    pub fn events(&self) -> Vec<Event> {
        self.0
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(feature = "test-util")]
    /// Forgets every event so far.
    pub fn clear(&self) {
        self.0
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.0
            .1
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    #[cfg(feature = "test-util")]
    /// Logs an operation run outside this crate, such as a chrony read.
    pub fn op(&self, op: Op) {
        self.push(Event::Op(op));
    }

    #[cfg(feature = "test-util")]
    /// Every segment rebuild step so far, with the id of the task it ran on, if any.
    #[must_use]
    pub fn rebuild_steps(&self) -> Vec<Step> {
        self.0
            .1
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn step(&self, op: Off) {
        self.0
            .1
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((op, tokio::task::try_id()));
    }

    pub(crate) fn push(&self, event: Event) {
        self.0
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}
