use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::primitives::DateTime;
use aws_sdk_s3::types::ObjectLockMode;
use fbx_budget::{BUCKET_ATTEMPT_MAX, RECORD_RETENTION, SEGMENT_BODY_MAX};
use fbx_journal::{
    Body, Checkpoint as JournalCheckpoint, Generation, Position, Record, RecordHash, Segment,
    SegmentKey, Stop as JournalStop, UtcMicros, walk,
};

use crate::checkpoint::{Checkpoint, SegmentEnd};
use crate::error::VerifierError;
use crate::source::{Definitions, PageRequest, SegmentDefinition, SegmentSource, SourceError};

/// The most segments one definition page may hold (spec 1n section 3).
const MAX_DEFINITION_PAGE: u32 = 100;
/// The most entries one audit listing page may hold (spec 1n section 2).
const MAX_AUDIT_PAGE: i32 = 1_000;
/// How many walks one pass may start before a generation that keeps changing is a failure.
const WALKS: usize = 3;

/// A bucket the verifier reads.
#[derive(Debug, Clone)]
pub struct Bucket {
    client: S3,
    name: String,
}

impl Bucket {
    /// A bucket over an S3 client.
    #[must_use]
    pub fn new(client: S3, name: impl Into<String>) -> Self {
        Self {
            client,
            name: name.into(),
        }
    }

    /// The bucket's name, the identity its checkpoint is bound to.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn client(&self) -> S3 {
        self.client.clone()
    }
}

/// A replacement of the backup bucket, for the audit's exception (spec 1n section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Replacement {
    /// When the replacement batch started.
    pub started_at: UtcMicros,
    /// Whether the batch is still running.
    pub running: bool,
}

/// How the verifier is set up.
#[derive(Debug, Clone)]
pub struct Config {
    /// The least retention each segment must have after its last record.
    pub retention: std::time::Duration,
    /// The most definitions one source page may hold, 1 to 100.
    pub page: u32,
    /// The most entries one audit listing page may hold, 1 to 1000.
    pub audit_page: i32,
    /// Maximum segment body size in bytes.
    pub segment_body_max: usize,
    /// The backup replacement, when the audit must apply its exception.
    pub replacement: Option<Replacement>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            retention: RECORD_RETENTION,
            page: MAX_DEFINITION_PAGE,
            audit_page: MAX_AUDIT_PAGE,
            segment_body_max: SEGMENT_BODY_MAX,
            replacement: None,
        }
    }
}

/// The verifier of spec 1n section 2: passes over the active chain and the hourly audit.
#[derive(Debug, Clone)]
pub struct Verifier {
    primary: Bucket,
    backup: Bucket,
    config: Config,
}

impl Verifier {
    /// A verifier over the two buckets.
    ///
    /// # Errors
    ///
    /// Fails unless the buckets are named and distinct, the pages are within their bounds and
    /// the retention is not zero.
    pub fn new(primary: Bucket, backup: Bucket, config: Config) -> Result<Self, VerifierError> {
        if primary.name.trim().is_empty() || backup.name.trim().is_empty() {
            return Err(VerifierError::config("both buckets need a name"));
        }
        if primary.name == backup.name {
            return Err(VerifierError::config(
                "the primary and backup buckets are the same",
            ));
        }
        if !(1..=MAX_DEFINITION_PAGE).contains(&config.page) {
            return Err(VerifierError::config("a definition page of 1 to 100"));
        }
        if !(1..=MAX_AUDIT_PAGE).contains(&config.audit_page) {
            return Err(VerifierError::config("an audit page of 1 to 1000"));
        }
        if config.segment_body_max == 0 || config.segment_body_max > SEGMENT_BODY_MAX {
            return Err(VerifierError::config("invalid segment body limit"));
        }
        if config.retention.is_zero() {
            return Err(VerifierError::config("a non-zero retention"));
        }
        Ok(Self {
            primary,
            backup,
            config,
        })
    }

    /// One verification pass: walk the source's active chain from the checkpoint, verify each
    /// backup segment and advance the checkpoint through the contiguous run.
    ///
    /// Every path that does not reach the source's head returns no run and no `verified_at`, and
    /// refreshes nothing. `now` is the trusted clock; `None` is a clock fault.
    ///
    /// # Errors
    ///
    /// Fails only when a checkpoint that had advanced cannot be written.
    pub async fn pass(
        &self,
        source: &impl SegmentSource,
        path: &Path,
        now: Option<UtcMicros>,
    ) -> Result<Pass, VerifierError> {
        let Some(now) = now else {
            return Ok(Pass::nobody(Verdict::Failed(Failure::Clock)));
        };
        let mut force_launch = false;
        for _ in 0..WALKS {
            match self.walk(source, path, now, force_launch).await? {
                Attempt::Finished(pass) => return Ok(*pass),
                Attempt::Restart => force_launch = true,
            }
        }
        Ok(Pass::nobody(Verdict::Failed(Failure::Source(
            SourceError::GenerationChanged,
        ))))
    }

    async fn walk(
        &self,
        source: &impl SegmentSource,
        path: &Path,
        now: UtcMicros,
        force_launch: bool,
    ) -> Result<Attempt, VerifierError> {
        let saved = if force_launch {
            None
        } else {
            Checkpoint::read(path)
        };
        let mut state = WalkState::new(saved, self.config.page);
        let mut request = state.request();
        loop {
            let page = match source.page(request).await {
                Ok(page) => page,
                Err(SourceError::GenerationChanged) => {
                    if state.pinned.is_some() || state.saved.is_some() {
                        return Ok(Attempt::Restart);
                    }
                    let outcome = Outcome::Failed(Failure::Source(SourceError::GenerationChanged));
                    return Self::settle(path, &state, outcome, now);
                }
                Err(SourceError::Malformed(detail)) => {
                    if state.pinned.is_none() && state.saved.is_some() {
                        return Ok(Attempt::Restart);
                    }
                    return Self::settle(path, &state, Outcome::malformed(&detail), now);
                }
                Err(error @ SourceError::Unavailable(_)) => {
                    return Self::settle(
                        path,
                        &state,
                        Outcome::Failed(Failure::Source(error)),
                        now,
                    );
                }
            };
            match self.start_page(&page, &mut state).await {
                Start::Restart => return Ok(Attempt::Restart),
                Start::Finish(outcome) => return Self::settle(path, &state, outcome, now),
                Start::Ready => {}
            }
            match self.consume_page(&page, &mut state).await {
                Step::Next(next) => request = next,
                Step::Finish(outcome) => return Self::settle(path, &state, outcome, now),
            }
        }
    }

    async fn start_page(&self, page: &Definitions, state: &mut WalkState) -> Start {
        if let Some((generation, head)) = state.pinned {
            if page.generation != generation {
                return Start::Restart;
            }
            match page.head.position.seq().cmp(&head.position.seq()) {
                std::cmp::Ordering::Less => {
                    return Start::Finish(Outcome::Stopped(Stop::HeadBehind {
                        pinned: head,
                        answered: page.head,
                    }));
                }
                std::cmp::Ordering::Equal if page.head.hash != head.hash => {
                    return Start::Finish(Outcome::Stopped(Stop::HeadChanged {
                        pinned: head,
                        answered: page.head,
                    }));
                }
                _ => {}
            }
        } else {
            state.pinned = Some((page.generation, page.head));
        }
        if !state.first_page {
            return Start::Ready;
        }
        state.first_page = false;
        let Some(saved) = state.saved.clone() else {
            let Some(first) = page.segments.first() else {
                return Start::Finish(Outcome::malformed("the active chain has no launch segment"));
            };
            if page.head.position.seq() == 0 || first.first_seq != 1 {
                return Start::Finish(Outcome::malformed(
                    "the active chain does not start at launch",
                ));
            }
            state.expected_first = Some(1);
            return Start::Ready;
        };
        match self.bind_saved(&saved, page).await {
            Binding::Ready(held) => {
                state.expected_first = held.end.position.seq().checked_add(1);
                state.previous = Some(held);
                state.launch = Some(saved.launch);
                Start::Ready
            }
            Binding::Restart => Start::Restart,
            Binding::Stopped(stop) => Start::Finish(Outcome::Stopped(stop)),
            Binding::Failed(failure) => Start::Finish(Outcome::Failed(failure)),
        }
    }

    async fn consume_page(&self, page: &Definitions, state: &mut WalkState) -> Step {
        let Some((generation, head)) = state.pinned else {
            return Step::Finish(Outcome::malformed("no pinned head"));
        };
        let mut page_last = state
            .previous
            .as_ref()
            .map(|segment| segment.end.position.seq());
        for definition in &page.segments {
            if definition.last_seq < definition.first_seq
                || definition.last_seq > head.position.seq()
            {
                return Step::Finish(Outcome::malformed(
                    "a definition is not a segment on the pinned chain",
                ));
            }
            if state.expected_first != Some(definition.first_seq) {
                return Step::Finish(Outcome::malformed(
                    "the definitions do not rise through the chain",
                ));
            }
            match self
                .verify_segment(definition, state.previous.as_ref())
                .await
            {
                SegmentCheck::Verified((segment, found_launch)) => {
                    page_last = Some(definition.last_seq);
                    state.advance(
                        segment,
                        found_launch,
                        definition,
                        generation,
                        &self.backup.name,
                    );
                }
                SegmentCheck::Stopped(stop) => return Step::Finish(Outcome::Stopped(stop)),
                SegmentCheck::Failed(failure) => return Step::Finish(Outcome::Failed(failure)),
            }
        }
        let Some(last) = page_last else {
            return Step::Finish(Outcome::malformed("no segment precedes the page"));
        };
        if last > head.position.seq() {
            return Step::Finish(Outcome::malformed("the page passed the pinned head"));
        }
        if last == head.position.seq() {
            if page.head.position.seq() == head.position.seq() && page.next.is_some() {
                return Step::Finish(Outcome::malformed(
                    "a completed page still names a next segment",
                ));
            }
            let Some(previous) = &state.previous else {
                return Step::Finish(Outcome::malformed("the chain has no verified segment"));
            };
            return Step::Finish(Outcome::Run(VerifiedRun {
                bucket: self.backup.name.clone(),
                generation,
                seq: previous.end.position.seq(),
                hash: previous.end.hash,
            }));
        }
        if page.next != Some(last) {
            return Step::Finish(Outcome::malformed(
                "a partial page does not name its last segment",
            ));
        }
        Step::Next(PageRequest {
            generation: Some(generation),
            after: last,
            through: Some(head.position.seq()),
            limit: self.config.page,
        })
    }

    fn settle(
        path: &Path,
        state: &WalkState,
        outcome: Outcome,
        now: UtcMicros,
    ) -> Result<Attempt, VerifierError> {
        match outcome {
            Outcome::Run(run) => {
                if state.advanced {
                    match &state.latest {
                        Some(checkpoint) => checkpoint.write(path)?,
                        None => {
                            return Err(VerifierError::checkpoint(
                                "the pass advanced without a checkpoint",
                            ));
                        }
                    }
                }
                Ok(Attempt::Finished(Box::new(Pass {
                    run: Some(run),
                    verified_at: Some(now),
                    verdict: Verdict::Complete {
                        advanced: state.advanced,
                    },
                })))
            }
            Outcome::Stopped(stop) => {
                Self::stopped(path, state.advanced, state.latest.clone(), stop)
            }
            Outcome::Failed(failure) => {
                Self::failed(path, state.advanced, state.latest.clone(), failure)
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the checkpoint's checks read as one piece"
    )]
    async fn bind_saved(&self, saved: &Checkpoint, page: &Definitions) -> Binding {
        if saved.bucket != self.backup.name || saved.generation != page.generation {
            return Binding::Restart;
        }
        let Some(rails) = saved.rails.clone() else {
            return Binding::Restart;
        };
        let held = JournalCheckpoint::new(
            Position::new(saved.last.key.generation(), saved.last.last_seq),
            saved.last.hash,
        );
        match page.head.position.seq().cmp(&saved.last.last_seq) {
            std::cmp::Ordering::Less => {
                return Binding::Stopped(Stop::HeadBehind {
                    pinned: held,
                    answered: page.head,
                });
            }
            std::cmp::Ordering::Equal if page.head.hash != saved.last.hash => {
                return Binding::Stopped(Stop::HeadChanged {
                    pinned: held,
                    answered: page.head,
                });
            }
            _ => {}
        }
        let launch_key = SegmentKey::new(saved.launch.position.generation(), 1);
        if let Err(problem) = self.versions_both(launch_key).await {
            return match problem {
                VersionStop::Missing => Binding::Restart,
                VersionStop::Stop(stop) => Binding::Stopped(stop),
                VersionStop::Failed(failure) => Binding::Failed(failure),
            };
        }
        let launch_bytes = match self
            .backup
            .get(launch_key, self.config.segment_body_max)
            .await
        {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Binding::Restart,
            Err(failure) => return Binding::Failed(failure),
        };
        match Segment::parse(&launch_key, &launch_bytes) {
            Ok(records) => {
                let Some(first) = records.first() else {
                    return Binding::Restart;
                };
                let hash = match first.hash() {
                    Ok(hash) => hash,
                    Err(_e) => return Binding::Restart,
                };
                if first.position != saved.launch.position || hash != saved.launch.hash {
                    return Binding::Restart;
                }
            }
            Err(_e) => return Binding::Restart,
        }
        if let Err(problem) = self.versions_both(saved.last.key).await {
            return match problem {
                VersionStop::Missing => Binding::Restart,
                VersionStop::Stop(stop) => Binding::Stopped(stop),
                VersionStop::Failed(failure) => Binding::Failed(failure),
            };
        }
        let bytes = match self
            .backup
            .get(saved.last.key, self.config.segment_body_max)
            .await
        {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Binding::Restart,
            Err(failure) => return Binding::Failed(failure),
        };
        let records = match Segment::parse(&saved.last.key, &bytes) {
            Ok(records) => records,
            Err(_e) => return Binding::Restart,
        };
        let Some(last) = records.last() else {
            return Binding::Restart;
        };
        let hash = match last.hash() {
            Ok(hash) => hash,
            Err(_e) => return Binding::Restart,
        };
        if last.position.seq() != saved.last.last_seq || hash != saved.last.hash {
            return Binding::Restart;
        }
        match self.retention_both(saved.last.key, last.time).await {
            Ok(Some(stop)) => return Binding::Stopped(stop),
            Ok(None) => {}
            Err(failure) => return Binding::Failed(failure),
        }
        Binding::Ready(Previous {
            key: saved.last.key,
            bytes,
            end: held,
            rails,
            snapshot: saved.snapshot,
        })
    }

    async fn verify_segment(
        &self,
        definition: &SegmentDefinition,
        previous: Option<&Previous>,
    ) -> SegmentCheck {
        let key = SegmentKey::new(definition.generation, definition.first_seq);
        match self.versions_both(key).await {
            Ok(()) => {}
            Err(VersionStop::Missing) => return SegmentCheck::Stopped(Stop::Missing(key)),
            Err(VersionStop::Stop(stop)) => return SegmentCheck::Stopped(stop),
            Err(VersionStop::Failed(failure)) => return SegmentCheck::Failed(failure),
        }
        let bytes = match self.backup.get(key, self.config.segment_body_max).await {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return SegmentCheck::Stopped(Stop::Missing(key)),
            Err(failure) => return SegmentCheck::Failed(failure),
        };
        let records = match Segment::parse(&key, &bytes) {
            Ok(records) => records,
            Err(_e) => return SegmentCheck::Stopped(Stop::Mismatch(key)),
        };
        let Some(last) = records.last() else {
            return SegmentCheck::Stopped(Stop::Mismatch(key));
        };
        let hash = match last.hash() {
            Ok(hash) => hash,
            Err(_e) => return SegmentCheck::Stopped(Stop::Mismatch(key)),
        };
        if last.position.seq() != definition.last_seq || hash != definition.end_hash {
            return SegmentCheck::Stopped(Stop::Mismatch(key));
        }
        let end = JournalCheckpoint::new(
            Position::new(definition.generation, definition.last_seq),
            definition.end_hash,
        );
        let mut segments = BTreeMap::new();
        let (from, held) = match previous {
            Some(held) => {
                segments.insert(held.key, held.bytes.clone());
                (held.end, held.snapshot)
            }
            None => (
                JournalCheckpoint::before_launch(definition.generation),
                None,
            ),
        };
        segments.insert(key, bytes.clone());
        let walked = walk(&segments, from, held);
        let count = definition
            .last_seq
            .checked_sub(definition.first_seq)
            .and_then(|span| span.checked_add(1))
            .and_then(|n| usize::try_from(n).ok());
        if walked.stop != JournalStop::End
            || walked.end != end
            || walked.ambiguous
            || count != Some(walked.records.len())
        {
            return SegmentCheck::Stopped(Stop::Mismatch(key));
        }
        let Some(rails) = verified_rails(previous, &walked.records) else {
            return SegmentCheck::Stopped(Stop::Mismatch(key));
        };
        let Some(first) = walked.records.first() else {
            return SegmentCheck::Stopped(Stop::Mismatch(key));
        };
        let launch_hash = match first.hash() {
            Ok(hash) => hash,
            Err(_e) => return SegmentCheck::Stopped(Stop::Mismatch(key)),
        };
        let found_launch = JournalCheckpoint::new(first.position, launch_hash);
        match self.retention_both(key, last.time).await {
            Ok(Some(stop)) => return SegmentCheck::Stopped(stop),
            Ok(None) => {}
            Err(failure) => return SegmentCheck::Failed(failure),
        }
        SegmentCheck::Verified((
            Previous {
                key,
                bytes,
                end,
                rails,
                snapshot: walked.snapshot,
            },
            found_launch,
        ))
    }

    async fn versions_both(&self, key: SegmentKey) -> Result<(), VersionStop> {
        match self.backup.versions(key).await {
            Ok(VersionState::One) => {}
            Ok(VersionState::Missing) => return Err(VersionStop::Missing),
            Ok(state @ (VersionState::Second | VersionState::DeleteMarker)) => {
                return Err(VersionStop::Stop(Stop::Versions {
                    bucket: self.backup.name.clone(),
                    key,
                    problem: state.problem(),
                }));
            }
            Err(failure) => return Err(VersionStop::Failed(failure)),
        }
        match self.primary.versions(key).await {
            Ok(VersionState::One) => Ok(()),
            Ok(
                state @ (VersionState::Missing | VersionState::Second | VersionState::DeleteMarker),
            ) => Err(VersionStop::Stop(Stop::Versions {
                bucket: self.primary.name.clone(),
                key,
                problem: state.problem(),
            })),
            Err(failure) => Err(VersionStop::Failed(failure)),
        }
    }

    async fn retention_both(
        &self,
        key: SegmentKey,
        last: UtcMicros,
    ) -> Result<Option<Stop>, Failure> {
        let primary = self.retention(&self.primary, key, last).await?;
        let backup = self.retention(&self.backup, key, last).await?;
        match (primary, backup) {
            (Err(stop), _) | (_, Err(stop)) => Ok(Some(stop)),
            (Ok(primary), Ok(backup)) if held(primary.as_ref()) != held(backup.as_ref()) => {
                Ok(Some(Stop::Retention {
                    bucket: self.backup.name.clone(),
                    key,
                    detail: format!("legal hold differs: primary {primary:?}, backup {backup:?}"),
                }))
            }
            _ => Ok(None),
        }
    }

    async fn retention(
        &self,
        bucket: &Bucket,
        key: SegmentKey,
        last: UtcMicros,
    ) -> Result<Result<Option<aws_sdk_s3::types::ObjectLockLegalHoldStatus>, Stop>, Failure> {
        let required = self
            .config
            .retention
            .as_micros()
            .checked_add(u128::from(last.get()))
            .and_then(|micros| u64::try_from(micros).ok())
            .map(|micros| micros.div_ceil(1_000))
            .and_then(|millis| i64::try_from(millis).ok());
        let Some(required) = required else {
            return Ok(Err(Stop::Retention {
                bucket: bucket.name.clone(),
                key,
                detail: "the required retention is out of range".to_owned(),
            }));
        };
        let text = key.to_string();
        let got = tokio::time::timeout(
            BUCKET_ATTEMPT_MAX,
            bucket
                .client
                .head_object()
                .bucket(&bucket.name)
                .key(&text)
                .send(),
        )
        .await
        .map_err(|_e| Failure::Storage(format!("reading the retention of {text} timed out")))?;
        let head = match got {
            Ok(head) => head,
            Err(e) if e.raw_response().map(|r| r.status().as_u16()) == Some(404) => {
                return Ok(Err(Stop::Missing(key)));
            }
            Err(e) => {
                return Err(Failure::Storage(format!(
                    "reading the retention of {text}: {e}"
                )));
            }
        };
        if head.object_lock_mode() != Some(&ObjectLockMode::Compliance) {
            return Ok(Err(Stop::Retention {
                bucket: bucket.name.clone(),
                key,
                detail: "no compliance retention".to_owned(),
            }));
        }
        let Some(until) = head.object_lock_retain_until_date() else {
            return Ok(Err(Stop::Retention {
                bucket: bucket.name.clone(),
                key,
                detail: "no retention date".to_owned(),
            }));
        };
        if until < &DateTime::from_millis(required) {
            return Ok(Err(Stop::Retention {
                bucket: bucket.name.clone(),
                key,
                detail: format!("retention ends before {required} ms after the epoch"),
            }));
        }
        Ok(Ok(head.object_lock_legal_hold_status().cloned()))
    }

    pub(crate) fn parts(&self) -> (&Bucket, &Bucket, &Config) {
        (&self.primary, &self.backup, &self.config)
    }

    fn stopped(
        path: &Path,
        advanced: bool,
        latest: Option<Checkpoint>,
        stop: Stop,
    ) -> Result<Attempt, VerifierError> {
        Self::persist(path, advanced, latest)?;
        Ok(Attempt::Finished(Box::new(Pass::nobody(Verdict::Stopped(
            stop,
        )))))
    }

    fn failed(
        path: &Path,
        advanced: bool,
        latest: Option<Checkpoint>,
        failure: Failure,
    ) -> Result<Attempt, VerifierError> {
        Self::persist(path, advanced, latest)?;
        Ok(Attempt::Finished(Box::new(Pass::nobody(Verdict::Failed(
            failure,
        )))))
    }

    fn persist(
        path: &Path,
        advanced: bool,
        latest: Option<Checkpoint>,
    ) -> Result<(), VerifierError> {
        if !advanced {
            return Ok(());
        }
        match latest {
            Some(checkpoint) => checkpoint.write(path),
            None => Err(VerifierError::checkpoint(
                "the pass advanced without a checkpoint",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VersionState {
    One,
    Missing,
    Second,
    DeleteMarker,
}

impl VersionState {
    fn problem(self) -> VersionProblem {
        match self {
            Self::One | Self::Missing => VersionProblem::Missing,
            Self::Second => VersionProblem::Second,
            Self::DeleteMarker => VersionProblem::DeleteMarker,
        }
    }
}

enum VersionStop {
    Missing,
    Stop(Stop),
    Failed(Failure),
}

enum Binding {
    Ready(Previous),
    Restart,
    Stopped(Stop),
    Failed(Failure),
}

enum SegmentCheck {
    Verified((Previous, JournalCheckpoint)),
    Stopped(Stop),
    Failed(Failure),
}

enum Attempt {
    Finished(Box<Pass>),
    Restart,
}

enum Start {
    Ready,
    Restart,
    Finish(Outcome),
}

enum Step {
    Next(PageRequest),
    Finish(Outcome),
}

enum Outcome {
    Run(VerifiedRun),
    Stopped(Stop),
    Failed(Failure),
}

impl Outcome {
    fn malformed(detail: &str) -> Self {
        Self::Failed(Failure::Source(SourceError::Malformed(detail.to_owned())))
    }
}

struct WalkState {
    saved: Option<Checkpoint>,
    pinned: Option<(Generation, JournalCheckpoint)>,
    previous: Option<Previous>,
    launch: Option<JournalCheckpoint>,
    expected_first: Option<u64>,
    latest: Option<Checkpoint>,
    advanced: bool,
    first_page: bool,
    page: u32,
}

impl WalkState {
    fn new(saved: Option<Checkpoint>, page: u32) -> Self {
        Self {
            saved,
            pinned: None,
            previous: None,
            launch: None,
            expected_first: None,
            latest: None,
            advanced: false,
            first_page: true,
            page,
        }
    }

    fn request(&self) -> PageRequest {
        match &self.saved {
            Some(checkpoint) => PageRequest {
                generation: Some(checkpoint.generation),
                after: checkpoint.last.last_seq,
                through: None,
                limit: self.page,
            },
            None => PageRequest {
                generation: None,
                after: 0,
                through: None,
                limit: self.page,
            },
        }
    }

    fn advance(
        &mut self,
        held: Previous,
        found_launch: JournalCheckpoint,
        definition: &SegmentDefinition,
        active: Generation,
        bucket: &str,
    ) {
        if self.launch.is_none() {
            self.launch = Some(found_launch);
        }
        self.advanced = true;
        self.expected_first = definition.last_seq.checked_add(1);
        if let Some(launch) = self.launch {
            self.latest = Some(Checkpoint {
                bucket: bucket.to_owned(),
                launch,
                generation: active,
                rails: Some(held.rails.clone()),
                snapshot: held.snapshot,
                last: SegmentEnd {
                    key: held.key,
                    last_seq: definition.last_seq,
                    hash: definition.end_hash,
                },
            });
        }
        self.previous = Some(held);
    }
}

fn verified_rails(previous: Option<&Previous>, records: &[Record]) -> Option<Vec<String>> {
    let mut rails = previous.map(|held| held.rails.clone()).unwrap_or_default();
    for record in records {
        match &record.body {
            Body::Launch { custody, .. } => {
                rails = custody
                    .iter()
                    .flat_map(|terms| terms.rails().iter().map(|rail| rail.id.clone()))
                    .collect();
            }
            Body::OptionsUpgrade { .. } | Body::SpotUpgrade { .. } | Body::EthSpot(_)
                if !rails.is_empty() =>
            {
                return None;
            }
            Body::FormatUpgrade { custody, .. } => {
                rails = custody.rails().iter().map(|rail| rail.id.clone()).collect();
            }
            _ => {
                if record
                    .body
                    .rails()
                    .iter()
                    .any(|rail| !rails.iter().any(|known| known == rail))
                {
                    return None;
                }
            }
        }
    }
    Some(rails)
}

#[derive(Clone)]
struct Previous {
    key: SegmentKey,
    bytes: Vec<u8>,
    end: JournalCheckpoint,
    rails: Vec<String>,
    snapshot: Option<u32>,
}

/// What a pass found (spec 1n sections 2 and 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pass {
    /// The position to submit, when the pass reached the source's head.
    pub run: Option<VerifiedRun>,
    /// The trusted time that run was verified at.
    pub verified_at: Option<UtcMicros>,
    /// How the pass ended.
    pub verdict: Verdict,
}

impl Pass {
    fn nobody(verdict: Verdict) -> Self {
        Self {
            run: None,
            verified_at: None,
            verdict,
        }
    }
}

/// A run the verifier verified through the source's head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRun {
    /// The backup bucket the run was verified in.
    pub bucket: String,
    /// The active chain's generation.
    pub generation: Generation,
    /// The sequence number of the last record of the run.
    pub seq: u64,
    /// The hash of the record at `seq`.
    pub hash: RecordHash,
}

/// How a pass ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The pass reached the source's head; `advanced` says whether the checkpoint moved.
    Complete {
        /// Whether the checkpoint advanced during this pass.
        advanced: bool,
    },
    /// A contiguous run was verified, then the chain stopped.
    Stopped(Stop),
    /// A read failed, so the pass and its time are unusable.
    Failed(Failure),
}

/// The first reason a walk stopped advancing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The backup has no copy of this segment: the first gap.
    Missing(SegmentKey),
    /// The copy's bytes, records, hashes or continuity do not match the definition.
    Mismatch(SegmentKey),
    /// A bucket holds a second version or a delete marker for a key read.
    Versions {
        /// The bucket with the unexpected versions.
        bucket: String,
        /// The key read.
        key: SegmentKey,
        /// What was unexpected.
        problem: VersionProblem,
    },
    /// A bucket's compliance retention or legal hold does not meet the requirement.
    Retention {
        /// The bucket with the weak retention or the differing hold.
        bucket: String,
        /// The key read.
        key: SegmentKey,
        /// What the check found.
        detail: String,
    },
    /// The source's head moved behind the head this walk pinned.
    HeadBehind {
        /// The pinned head.
        pinned: JournalCheckpoint,
        /// The head the source answered.
        answered: JournalCheckpoint,
    },
    /// The source's head changed at the pinned sequence number.
    HeadChanged {
        /// The pinned head.
        pinned: JournalCheckpoint,
        /// The head the source answered.
        answered: JournalCheckpoint,
    },
}

/// Why a key's versions are not exactly one live version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionProblem {
    /// There is no version of the key.
    Missing,
    /// There is more than one version of the key.
    Second,
    /// There is a delete marker for the key.
    DeleteMarker,
}

/// A read that failed, making the pass unusable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The source could not answer.
    Source(SourceError),
    /// A bucket read or listing failed.
    Storage(String),
    /// The trusted clock could not be read.
    Clock,
}

fn held(status: Option<&aws_sdk_s3::types::ObjectLockLegalHoldStatus>) -> bool {
    status == Some(&aws_sdk_s3::types::ObjectLockLegalHoldStatus::On)
}

impl Bucket {
    async fn versions(&self, key: SegmentKey) -> Result<VersionState, Failure> {
        let text = key.to_string();
        let mut versions = 0u64;
        let mut marker = false;
        let mut key_marker: Option<String> = None;
        let mut version_marker: Option<String> = None;
        let mut markers = BTreeSet::new();
        loop {
            let mut request = self
                .client
                .list_object_versions()
                .bucket(&self.name)
                .prefix(&text)
                .max_keys(MAX_AUDIT_PAGE);
            if let Some(held) = &key_marker {
                request = request.key_marker(held);
            }
            if let Some(held) = &version_marker {
                request = request.version_id_marker(held);
            }
            let page = tokio::time::timeout(BUCKET_ATTEMPT_MAX, request.send())
                .await
                .map_err(|_e| {
                    Failure::Storage(format!("listing the versions of {text} timed out"))
                })?
                .map_err(|e| Failure::Storage(format!("listing the versions of {text}: {e}")))?;
            for version in page.versions() {
                if version.key() == Some(text.as_str()) {
                    versions = versions.saturating_add(1);
                }
            }
            for entry in page.delete_markers() {
                if entry.key() == Some(text.as_str()) {
                    marker = true;
                }
            }
            if page.is_truncated() == Some(false) {
                break;
            }
            if page.is_truncated() != Some(true) {
                return Err(Failure::Storage(format!(
                    "listing {text} lacks IsTruncated"
                )));
            }
            let next_key = page.next_key_marker().map(str::to_owned);
            let next_version = page.next_version_id_marker().map(str::to_owned);
            if next_key.is_none() || !markers.insert((next_key.clone(), next_version.clone())) {
                return Err(Failure::Storage(format!(
                    "a truncated listing of {text} has no next marker"
                )));
            }
            key_marker = next_key;
            version_marker = next_version;
        }
        Ok(if marker {
            VersionState::DeleteMarker
        } else if versions == 0 {
            VersionState::Missing
        } else if versions > 1 {
            VersionState::Second
        } else {
            VersionState::One
        })
    }

    async fn get(
        &self,
        key: SegmentKey,
        segment_body_max: usize,
    ) -> Result<Option<Vec<u8>>, Failure> {
        let text = key.to_string();
        let got = tokio::time::timeout(
            BUCKET_ATTEMPT_MAX,
            self.client
                .get_object()
                .bucket(&self.name)
                .key(&text)
                .send(),
        )
        .await
        .map_err(|_e| Failure::Storage(format!("getting {text} timed out")))?;
        match got {
            Ok(object) => {
                let read = async {
                    let mut stream = object.body;
                    let mut bytes = Vec::new();
                    while let Some(chunk) = stream.next().await {
                        let chunk = chunk.map_err(|e| {
                            Failure::Storage(format!("reading the body of {text}: {e}"))
                        })?;
                        if bytes
                            .len()
                            .checked_add(chunk.len())
                            .is_none_or(|len| len > segment_body_max)
                        {
                            return Err(Failure::Storage(format!(
                                "body of {text} exceeds the limit"
                            )));
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                    Ok(Some(bytes))
                };
                tokio::time::timeout(BUCKET_ATTEMPT_MAX, read)
                    .await
                    .map_err(|_e| {
                        Failure::Storage(format!("reading the body of {text} timed out"))
                    })?
            }
            Err(e) if e.raw_response().map(|r| r.status().as_u16()) == Some(404) => Ok(None),
            Err(e) => Err(Failure::Storage(format!("getting {text}: {e}"))),
        }
    }
}

#[cfg(test)]
pub(crate) mod bounded_tests {
    use super::*;
    use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    pub(crate) fn bucket(responses: Vec<Vec<u8>>, stall: bool) -> Bucket {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        std::thread::spawn(move || {
            for response in responses {
                let (mut socket, _) = listener.accept().expect("request");
                let mut request = [0; 8192];
                let _ = socket.read(&mut request);
                let _ = socket.write_all(&response);
                if stall {
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "a stalling bucket stand-in that holds each answer for two bucket attempts"
                    )]
                    std::thread::sleep(BUCKET_ATTEMPT_MAX.saturating_add(BUCKET_ATTEMPT_MAX));
                }
            }
        });
        let client = S3::from_conf(
            aws_sdk_s3::Config::builder()
                .behavior_version(BehaviorVersion::latest())
                .endpoint_url(format!("http://{address}"))
                .region(Region::new("us-east-1"))
                .credentials_provider(Credentials::new("test", "test", None, None, "test"))
                .force_path_style(true)
                .build(),
        );
        Bucket::new(client, "test-bucket")
    }

    pub(crate) fn response(body: &[u8]) -> Vec<u8> {
        let mut result = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        result.extend_from_slice(body);
        result
    }

    fn key() -> SegmentKey {
        SegmentKey::new(Generation::new(1), 1)
    }

    #[tokio::test]
    async fn configured_body_limit_is_enforced() {
        let bytes = vec![b'x'; 17];
        let bucket = bucket(vec![response(&bytes)], false);
        assert!(matches!(
            bucket.get(key(), 16).await,
            Err(Failure::Storage(_))
        ));
    }

    #[tokio::test]
    async fn an_oversized_object_fails_the_body_read() {
        let bytes = vec![b'x'; SEGMENT_BODY_MAX.checked_add(1).expect("size")];
        let bucket = bucket(vec![response(&bytes)], false);
        assert!(matches!(
            bucket.get(key(), SEGMENT_BODY_MAX).await,
            Err(Failure::Storage(_))
        ));
    }

    #[tokio::test]
    async fn an_object_just_under_the_limit_is_read() {
        let bytes = vec![b'x'; fbx_budget::SEGMENT_BODY_MAX.checked_sub(1).expect("size")];
        let bucket = bucket(vec![response(&bytes)], false);
        assert_eq!(
            bucket.get(key(), SEGMENT_BODY_MAX).await.expect("read"),
            Some(bytes)
        );
    }

    #[tokio::test]
    async fn a_cycle_of_version_markers_fails() {
        let a = b"<ListVersionsResult><IsTruncated>true</IsTruncated><NextKeyMarker>a</NextKeyMarker><NextVersionIdMarker>v</NextVersionIdMarker></ListVersionsResult>";
        let b = b"<ListVersionsResult><IsTruncated>true</IsTruncated><NextKeyMarker>a</NextKeyMarker></ListVersionsResult>";
        let bucket = bucket(vec![response(a), response(b), response(a)], false);
        assert!(
            matches!(bucket.versions(key()).await, Err(Failure::Storage(detail)) if detail.contains("marker"))
        );
    }

    #[test]
    fn absent_and_off_holds_match() {
        use aws_sdk_s3::types::ObjectLockLegalHoldStatus::{Off, On};
        assert_eq!(held(None), held(Some(&Off)));
        assert_ne!(held(None), held(Some(&On)));
    }

    #[tokio::test]
    async fn a_stalled_version_request_fails() {
        let bucket = bucket(vec![vec![]], true);
        assert!(
            matches!(bucket.versions(key()).await, Err(Failure::Storage(detail)) if detail.contains("timed out"))
        );
    }

    #[tokio::test]
    async fn a_stalled_request_fails() {
        let bucket = bucket(vec![vec![]], true);
        assert!(
            matches!(bucket.get(key(), SEGMENT_BODY_MAX).await, Err(Failure::Storage(detail)) if detail.contains("timed out"))
        );
    }

    #[tokio::test]
    async fn a_stalled_object_body_fails_the_body_read() {
        let bucket = bucket(
            vec![b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nx".to_vec()],
            true,
        );
        assert!(
            matches!(bucket.get(key(), SEGMENT_BODY_MAX).await, Err(Failure::Storage(detail)) if detail.contains("timed out"))
        );
    }

    #[tokio::test]
    async fn a_later_truncated_page_without_a_marker_fails_version_listing() {
        let first = b"<ListVersionsResult><IsTruncated>true</IsTruncated><NextKeyMarker>a</NextKeyMarker></ListVersionsResult>";
        let second = b"<ListVersionsResult><IsTruncated>true</IsTruncated></ListVersionsResult>";
        let bucket = bucket(
            vec![
                response(first),
                response(second),
                response(
                    b"<ListVersionsResult><IsTruncated>false</IsTruncated></ListVersionsResult>",
                ),
            ],
            false,
        );
        assert!(matches!(
            bucket.versions(key()).await,
            Err(Failure::Storage(_))
        ));
    }

    #[tokio::test]
    async fn missing_is_truncated_fails_version_listing() {
        let bucket = bucket(
            vec![response(b"<ListVersionsResult></ListVersionsResult>")],
            false,
        );
        assert!(matches!(
            bucket.versions(key()).await,
            Err(Failure::Storage(_))
        ));
    }
}
