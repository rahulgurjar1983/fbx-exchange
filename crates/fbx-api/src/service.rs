use std::collections::VecDeque;
use std::time::Duration;

use fbx_core::Price;
use fbx_journal::{Position, SkipReason, UtcMicros};
use fbx_server::{Handled, Request, Writer, WriterError};

use crate::clock::Clock;
use crate::feed::Feed;
use crate::reference::reference;

const ARCHIVE_EVERY: Duration = Duration::from_millis(250);
const OUTAGE_AFTER: Duration = Duration::from_secs(5);
const SAMPLE_EVERY: Duration = Duration::from_mins(1);
const SNAPSHOT_RETRY: Duration = Duration::from_mins(1);
const HOUR_MICROS: u64 = 3_600_000_000;

/// The service's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceConfig {
    /// The seal interval (spec 1 rule 1): seals fall on its multiples of UTC time.
    pub seal_interval: Duration,
}

/// Why the service refused a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The clock cannot be trusted, so new orders and modifies are refused (spec 1 Records 7).
    Clock,
    /// Records cannot be archived, so every new request is refused (spec 1 Records 3).
    RecordsUnavailable,
    /// The request held a number the journal cannot record.
    Invalid,
    /// The writer failed and has stopped.
    Failed(String),
}

/// The writer driven on its own clock (spec 1 part 2, "The server loop").
///
/// It seals on the UTC schedule with the outcome right after, puts records in the bucket every
/// 250 ms, journals a clock sample every minute and on every change, refuses work in a clock
/// fault or a records outage, and snapshots every hour.
#[derive(Debug)]
pub struct Service<C, F> {
    writer: Writer,
    clock: C,
    feed: F,
    config: ServiceConfig,
    next_seal: u64,
    next_snapshot: u64,
    snapshot_retry: Option<Duration>,
    next_sample: Option<Duration>,
    fault: Option<bool>,
    last_archive: Option<Duration>,
    unarchived: VecDeque<(u64, Duration)>,
}

impl<C: Clock, F: Feed> Service<C, F> {
    /// Takes over a started writer. The first seal is the first scheduled time at or after now.
    ///
    /// # Panics
    ///
    /// Panics if the seal interval is zero or longer than `u64` microseconds.
    #[must_use]
    pub fn new(writer: Writer, clock: C, feed: F, config: ServiceConfig) -> Self {
        let interval = interval_micros(config);
        let now = clock.now().get();
        let mut unarchived = VecDeque::new();
        if !acknowledges(&writer, writer.head()) {
            unarchived.push_back((writer.head().seq(), clock.monotonic()));
        }
        Self {
            next_seal: ceil_multiple(now, interval),
            next_snapshot: next_multiple(now, HOUR_MICROS),
            snapshot_retry: None,
            writer,
            clock,
            feed,
            config,
            next_sample: None,
            fault: None,
            last_archive: None,
            unarchived,
        }
    }

    /// Does whatever is due now: the clock check, the seals due (each missed one journaled as
    /// skipped), a snapshot, and the archive step.
    ///
    /// # Errors
    ///
    /// Fails if the writer fails and stops; a bucket that cannot be reached is not an error
    /// here, it becomes a records outage.
    pub async fn step(&mut self) -> Result<(), WriterError> {
        let mut archive_now = false;
        self.check_clock().await?;
        if self.clock.now().get() >= self.next_seal {
            self.seal().await?;
            archive_now = true;
        }
        self.snapshot().await?;
        let due = self
            .last_archive
            .is_none_or(|at| self.clock.monotonic().saturating_sub(at) >= ARCHIVE_EVERY);
        if archive_now || due {
            self.archive().await?;
        }
        Ok(())
    }

    /// Makes one request at the current time against the current reference.
    ///
    /// # Errors
    ///
    /// Refuses every request in a records outage, new orders and modifies while the clock is in
    /// a fault (read now, not at the last step), numbers the journal cannot hold, and anything
    /// once the writer has stopped.
    pub async fn handle(&mut self, request: Request) -> Result<Handled, Refusal> {
        if self.outage() {
            return Err(Refusal::RecordsUnavailable);
        }
        if self.clock_fault() && matches!(request, Request::Place(_) | Request::Modify { .. }) {
            return Err(Refusal::Clock);
        }
        let reference = self.reference();
        match self
            .writer
            .handle(request, self.clock.now(), reference)
            .await
        {
            Ok(handled) => {
                self.wrote();
                Ok(handled)
            }
            Err(e) if e.is_input() => Err(Refusal::Invalid),
            Err(e) => Err(Refusal::Failed(e.to_string())),
        }
    }

    /// Whether the bucket has acknowledged `position`, so an answer that reflects it may go out
    /// (spec 1 Records 3).
    #[must_use]
    pub fn is_acknowledged(&self, position: Position) -> bool {
        acknowledges(&self.writer, position)
    }

    /// Whether records are out: the oldest record not in the bucket is more than 5 seconds old
    /// by the monotonic clock.
    #[must_use]
    pub fn outage(&self) -> bool {
        self.unarchived
            .front()
            .is_some_and(|(_, since)| self.clock.monotonic().saturating_sub(*since) > OUTAGE_AFTER)
    }

    /// Whether the clock is in a fault now.
    #[must_use]
    pub fn clock_fault(&self) -> bool {
        self.clock.health().is_fault()
    }

    /// The reference price now (spec 1 rule 3).
    #[must_use]
    pub fn reference(&self) -> Option<Price> {
        reference(
            self.writer.last_clear(),
            self.feed.latest(),
            self.clock.now(),
        )
    }

    /// The writer.
    #[must_use]
    pub const fn writer(&self) -> &Writer {
        &self.writer
    }

    /// The settings.
    #[must_use]
    pub const fn config(&self) -> ServiceConfig {
        self.config
    }

    async fn check_clock(&mut self) -> Result<(), WriterError> {
        let health = self.clock.health();
        let fault = health.is_fault();
        let changed = self.fault != Some(fault);
        let due = self
            .next_sample
            .is_none_or(|at| self.clock.monotonic() >= at);
        self.fault = Some(fault);
        if changed || due {
            self.writer
                .clock_sample(self.clock.now(), health.offset_ns, health.error_ns)
                .await?;
            self.wrote();
            self.next_sample = self.clock.monotonic().checked_add(SAMPLE_EVERY);
        }
        Ok(())
    }

    async fn seal(&mut self) -> Result<(), WriterError> {
        let interval = interval_micros(self.config);
        let now = self.clock.now();
        let latest = last_multiple(now.get(), interval);
        let mut missed = self.next_seal;
        while missed < latest {
            self.writer
                .seal_skipped(now, UtcMicros::new(missed), SkipReason::Late)
                .await?;
            self.wrote();
            missed = missed.saturating_add(interval);
        }
        self.next_seal = latest.saturating_add(interval);
        let scheduled = UtcMicros::new(latest);
        let skip = if self.clock_fault() {
            Some(SkipReason::Clock)
        } else if self.outage() {
            Some(SkipReason::Records)
        } else {
            None
        };
        if let Some(reason) = skip {
            self.writer.seal_skipped(now, scheduled, reason).await?;
            self.wrote();
            return Ok(());
        }
        let frozen = self.reference();
        self.writer.seal(scheduled, now, frozen).await?;
        self.writer.outcome(self.clock.now()).await?;
        self.wrote();
        Ok(())
    }

    async fn snapshot(&mut self) -> Result<(), WriterError> {
        let mono = self.clock.monotonic();
        let waiting = self.snapshot_retry.is_some_and(|at| mono < at);
        if self.clock.now().get() < self.next_snapshot || self.outage() || waiting {
            return Ok(());
        }
        match self.writer.snapshot(self.clock.now()).await {
            Ok(_) => {
                self.wrote();
                self.snapshot_retry = None;
                self.next_snapshot = next_multiple(self.clock.now().get(), HOUR_MICROS);
                Ok(())
            }
            Err(e) if self.writer.is_stopped() => Err(e),
            Err(_) => {
                self.snapshot_retry = mono.checked_add(SNAPSHOT_RETRY);
                Ok(())
            }
        }
    }

    async fn archive(&mut self) -> Result<(), WriterError> {
        self.last_archive = Some(self.clock.monotonic());
        let result = self.writer.archive().await;
        let done = self.writer.acknowledged().map_or(0, |c| c.position.seq());
        while self.unarchived.front().is_some_and(|(seq, _)| *seq <= done) {
            self.unarchived.pop_front();
        }
        match result {
            Err(e) if self.writer.is_stopped() => Err(e),
            Ok(_) | Err(_) => Ok(()),
        }
    }

    fn wrote(&mut self) {
        let head = self.writer.head().seq();
        if !acknowledges(&self.writer, self.writer.head())
            && self.unarchived.back().is_none_or(|(seq, _)| *seq < head)
        {
            self.unarchived.push_back((head, self.clock.monotonic()));
        }
    }
}

fn acknowledges(writer: &Writer, position: Position) -> bool {
    writer
        .acknowledged()
        .is_some_and(|c| c.position.seq() >= position.seq())
}

fn interval_micros(config: ServiceConfig) -> u64 {
    let micros = u64::try_from(config.seal_interval.as_micros()).expect("a seal interval in range");
    assert!(micros > 0, "a seal interval above zero");
    micros
}

fn last_multiple(now: u64, every: u64) -> u64 {
    now.checked_div(every)
        .and_then(|n| n.checked_mul(every))
        .unwrap_or(now)
}

fn next_multiple(now: u64, every: u64) -> u64 {
    last_multiple(now, every).saturating_add(every)
}

fn ceil_multiple(now: u64, every: u64) -> u64 {
    let last = last_multiple(now, every);
    if last == now {
        now
    } else {
        last.saturating_add(every)
    }
}
