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

/// A shared log of [`Event`]s, in the order they happened.
#[derive(Debug, Clone, Default)]
pub struct Trace(Arc<Mutex<Vec<Event>>>);

impl Trace {
    #[cfg(feature = "test-util")]
    /// Every event so far.
    #[must_use]
    pub fn events(&self) -> Vec<Event> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(feature = "test-util")]
    /// Forgets every event so far.
    pub fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    #[cfg(feature = "test-util")]
    /// Logs an operation run outside this crate, such as a chrony read.
    pub fn op(&self, op: Op) {
        self.push(Event::Op(op));
    }

    pub(crate) fn push(&self, event: Event) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}
