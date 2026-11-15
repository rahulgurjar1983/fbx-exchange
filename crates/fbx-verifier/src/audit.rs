use std::collections::BTreeSet;

use aws_sdk_s3::Client as S3;
use aws_sdk_s3::primitives::DateTime;
use fbx_budget::{BACKUP_STALE_AFTER, BUCKET_ATTEMPT_MAX};
use fbx_journal::UtcMicros;
use tokio::sync::mpsc;

use crate::verifier::{Replacement, Verifier};

/// The most events one audit stream may hold ahead of the merge.
const CHANNEL: usize = 8;

/// One hourly audit's result (spec 1n section 2, Done when row 12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditReport {
    /// Whether both listings completed. A failed or incomplete listing makes this false.
    pub completed: bool,
    /// Everything the audit found, ordered by key and bucket.
    pub findings: Vec<Finding>,
}

/// One thing the audit found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// The bucket the finding is about.
    pub bucket: String,
    /// The object key, or empty when the finding is not about one key.
    pub key: String,
    /// What was found.
    pub kind: FindingKind,
}

/// The kinds of finding the audit makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindingKind {
    /// A delete marker is present.
    DeleteMarker,
    /// A key has more than one version.
    SecondVersion,
    /// A primary object over the stale bound is missing from the backup.
    MissingInBackup,
    /// A primary object over the stale bound differs from its backup copy.
    DiffersInBackup,
    /// A backup-only key in a replacement bucket.
    OrphanInReplacement,
    /// A listing page failed or did not complete, so the audit did not complete.
    ListingFailed(String),
    /// The trusted clock could not be read.
    ClockFault,
}

impl Verifier {
    /// The hourly audit: bounded, paged version listings of both buckets, merged by key.
    ///
    /// Every version and delete marker is checked. A primary object older than the stale bound
    /// that is missing from or differs in the backup is a finding, except pre-replacement objects
    /// while the replacement batch runs. A backup-only key is a finding only in a replacement
    /// bucket. `None` is a clock fault; either way `completed` is false when a listing fails.
    #[must_use]
    pub async fn audit(&self, now: Option<UtcMicros>) -> AuditReport {
        let Some(now) = now else {
            return AuditReport {
                completed: false,
                findings: vec![clock_fault()],
            };
        };
        let (primary_bucket, backup_bucket, config) = self.parts();
        let names = Names {
            primary: primary_bucket.name().to_owned(),
            backup: backup_bucket.name().to_owned(),
        };
        let mut streams = Streams {
            primary: Groups::new(stream(
                primary_bucket.client(),
                names.primary.clone(),
                config.audit_page,
            )),
            backup: Groups::new(stream(
                backup_bucket.client(),
                names.backup.clone(),
                config.audit_page,
            )),
            primary_markers: Vec::new(),
            backup_markers: Vec::new(),
            primary_pending: None,
            backup_pending: None,
            primary_done: false,
            backup_done: false,
            primary_error: None,
            backup_error: None,
        };
        let mut findings = Vec::new();
        let mut seen = BTreeSet::new();
        let completed = merge(
            &mut streams,
            &names,
            config.replacement.as_ref(),
            now,
            &mut findings,
            &mut seen,
        )
        .await;
        findings.sort_by(|a, b| {
            (a.key.as_str(), a.bucket.as_str()).cmp(&(b.key.as_str(), b.bucket.as_str()))
        });
        AuditReport {
            completed: completed && streams.primary_done && streams.backup_done,
            findings,
        }
    }
}

fn clock_fault() -> Finding {
    Finding {
        bucket: String::new(),
        key: String::new(),
        kind: FindingKind::ClockFault,
    }
}

#[derive(Debug, Clone)]
struct Names {
    primary: String,
    backup: String,
}

struct Streams {
    primary: Groups,
    backup: Groups,
    primary_markers: Vec<String>,
    backup_markers: Vec<String>,
    primary_pending: Option<Group>,
    backup_pending: Option<Group>,
    primary_done: bool,
    backup_done: bool,
    primary_error: Option<String>,
    backup_error: Option<String>,
}

impl Streams {
    async fn advance_primary(&mut self) {
        advance(
            &mut self.primary,
            &mut self.primary_markers,
            &mut self.primary_pending,
            &mut self.primary_done,
            &mut self.primary_error,
        )
        .await;
    }

    async fn advance_backup(&mut self) {
        advance(
            &mut self.backup,
            &mut self.backup_markers,
            &mut self.backup_pending,
            &mut self.backup_done,
            &mut self.backup_error,
        )
        .await;
    }

    fn emit_markers(
        &mut self,
        names: &Names,
        seen: &mut BTreeSet<(String, String)>,
        findings: &mut Vec<Finding>,
    ) {
        markers(&names.primary, &mut self.primary_markers, seen, findings);
        markers(&names.backup, &mut self.backup_markers, seen, findings);
    }

    fn failure(&self, names: &Names) -> Option<(String, String)> {
        self.primary_error
            .as_ref()
            .map(|detail| (names.primary.clone(), detail.clone()))
            .or_else(|| {
                self.backup_error
                    .as_ref()
                    .map(|detail| (names.backup.clone(), detail.clone()))
            })
    }

    fn finished(&self) -> bool {
        self.primary_pending.is_none()
            && self.backup_pending.is_none()
            && self.primary_done
            && self.backup_done
    }
}

async fn merge(
    streams: &mut Streams,
    names: &Names,
    replacement: Option<&Replacement>,
    now: UtcMicros,
    findings: &mut Vec<Finding>,
    seen: &mut BTreeSet<(String, String)>,
) -> bool {
    let mut completed = true;
    streams.advance_primary().await;
    streams.advance_backup().await;
    loop {
        streams.emit_markers(names, seen, findings);
        if let Some((bucket, detail)) = streams.failure(names) {
            findings.push(Finding {
                bucket,
                key: String::new(),
                kind: FindingKind::ListingFailed(detail),
            });
            completed = false;
            break;
        }
        if streams.finished() {
            break;
        }
        let order = match (&streams.primary_pending, &streams.backup_pending) {
            (Some(left), Some(right)) => left.key.cmp(&right.key),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => break,
        };
        match order {
            std::cmp::Ordering::Equal => {
                let left = streams.primary_pending.take();
                let right = streams.backup_pending.take();
                if let (Some(left), Some(right)) = (&left, &right) {
                    compare(left, right, names, replacement, now, findings);
                }
                streams.advance_primary().await;
                streams.advance_backup().await;
            }
            std::cmp::Ordering::Less => {
                if let Some(group) = streams.primary_pending.take() {
                    primary_only(&group, names, replacement, now, findings);
                }
                streams.advance_primary().await;
            }
            std::cmp::Ordering::Greater => {
                if let Some(group) = streams.backup_pending.take() {
                    backup_only(&group, names, replacement, findings);
                }
                streams.advance_backup().await;
            }
        }
    }
    streams.emit_markers(names, seen, findings);
    completed
}

fn markers(
    bucket: &str,
    found: &mut Vec<String>,
    seen: &mut BTreeSet<(String, String)>,
    findings: &mut Vec<Finding>,
) {
    for key in found.drain(..) {
        if seen.insert((bucket.to_owned(), key.clone())) {
            findings.push(Finding {
                bucket: bucket.to_owned(),
                key,
                kind: FindingKind::DeleteMarker,
            });
        }
    }
}

fn second(group: &Group, bucket: &str, findings: &mut Vec<Finding>) {
    if group.versions > 1 {
        findings.push(Finding {
            bucket: bucket.to_owned(),
            key: group.key.clone(),
            kind: FindingKind::SecondVersion,
        });
    }
}

fn compare(
    primary: &Group,
    backup: &Group,
    names: &Names,
    replacement: Option<&Replacement>,
    now: UtcMicros,
    findings: &mut Vec<Finding>,
) {
    second(primary, &names.primary, findings);
    second(backup, &names.backup, findings);
    let same =
        primary.latest.size == backup.latest.size && primary.latest.etag == backup.latest.etag;
    if !same
        && over_stale(now, &primary.latest.last_modified)
        && !exempt(replacement, &primary.latest.last_modified)
    {
        findings.push(Finding {
            bucket: names.backup.clone(),
            key: primary.key.clone(),
            kind: FindingKind::DiffersInBackup,
        });
    }
}

fn primary_only(
    group: &Group,
    names: &Names,
    replacement: Option<&Replacement>,
    now: UtcMicros,
    findings: &mut Vec<Finding>,
) {
    second(group, &names.primary, findings);
    if over_stale(now, &group.latest.last_modified)
        && !exempt(replacement, &group.latest.last_modified)
    {
        findings.push(Finding {
            bucket: names.backup.clone(),
            key: group.key.clone(),
            kind: FindingKind::MissingInBackup,
        });
    }
}

fn backup_only(
    group: &Group,
    names: &Names,
    replacement: Option<&Replacement>,
    findings: &mut Vec<Finding>,
) {
    second(group, &names.backup, findings);
    if replacement.is_some() {
        findings.push(Finding {
            bucket: names.backup.clone(),
            key: group.key.clone(),
            kind: FindingKind::OrphanInReplacement,
        });
    }
}

fn micros(at: &DateTime) -> u64 {
    at.to_millis()
        .ok()
        .and_then(|millis| u64::try_from(millis).ok())
        .and_then(|millis| millis.checked_mul(1_000))
        .unwrap_or(0)
}

fn over_stale(now: UtcMicros, modified: &DateTime) -> bool {
    let age = now.get().saturating_sub(micros(modified));
    u64::try_from(BACKUP_STALE_AFTER.as_micros()).is_ok_and(|bound| age > bound)
}

fn exempt(replacement: Option<&Replacement>, modified: &DateTime) -> bool {
    match replacement {
        Some(replacement) if replacement.running => micros(modified) < replacement.started_at.get(),
        _ => false,
    }
}

async fn advance(
    groups: &mut Groups,
    markers: &mut Vec<String>,
    pending: &mut Option<Group>,
    done: &mut bool,
    error: &mut Option<String>,
) {
    match groups.next_group(markers).await {
        Ok(Some(group)) => *pending = Some(group),
        Ok(None) => *done = true,
        Err(detail) => *error = Some(detail),
    }
}

#[derive(Debug, Clone)]
struct Version {
    key: String,
    size: i64,
    etag: String,
    last_modified: DateTime,
}

struct Group {
    key: String,
    versions: u64,
    latest: Version,
}

enum Event {
    Version(Version),
    Marker(String),
    Done,
    Failed(String),
}

struct Groups {
    rx: mpsc::Receiver<Event>,
    ahead: Option<Version>,
    done: bool,
}

impl Groups {
    fn new(rx: mpsc::Receiver<Event>) -> Self {
        Self {
            rx,
            ahead: None,
            done: false,
        }
    }

    async fn next_group(&mut self, markers: &mut Vec<String>) -> Result<Option<Group>, String> {
        let Some(first) = self.next_version(markers).await? else {
            return Ok(None);
        };
        let mut group = Group {
            key: first.key.clone(),
            versions: 1,
            latest: first,
        };
        loop {
            let Some(version) = self.next_version(markers).await? else {
                return Ok(Some(group));
            };
            if version.key != group.key {
                self.ahead = Some(version);
                return Ok(Some(group));
            }
            group.versions = group.versions.saturating_add(1);
            if version.last_modified > group.latest.last_modified {
                group.latest = version;
            }
        }
    }

    async fn next_version(&mut self, markers: &mut Vec<String>) -> Result<Option<Version>, String> {
        if let Some(version) = self.ahead.take() {
            return Ok(Some(version));
        }
        if self.done {
            return Ok(None);
        }
        loop {
            match self.rx.recv().await {
                Some(Event::Version(version)) => return Ok(Some(version)),
                Some(Event::Marker(key)) => markers.push(key),
                Some(Event::Done) => {
                    self.done = true;
                    return Ok(None);
                }
                Some(Event::Failed(detail)) => return Err(detail),
                None if self.done => return Ok(None),
                None => {
                    return Err("the listing ended without a completion marker".to_owned());
                }
            }
        }
    }
}

fn stream(client: S3, bucket: String, page: i32) -> mpsc::Receiver<Event> {
    let (tx, rx) = mpsc::channel(CHANNEL);
    tokio::spawn(async move {
        let mut key_marker: Option<String> = None;
        let mut version_marker: Option<String> = None;
        let mut markers = BTreeSet::new();
        loop {
            let mut request = client.list_object_versions().bucket(&bucket).max_keys(page);
            if let Some(held) = &key_marker {
                request = request.key_marker(held);
            }
            if let Some(held) = &version_marker {
                request = request.version_id_marker(held);
            }
            let listed = match tokio::time::timeout(BUCKET_ATTEMPT_MAX, request.send()).await {
                Ok(Ok(listed)) => listed,
                result => {
                    let _ = tx
                        .send(Event::Failed(format!(
                            "listing the versions of {bucket}: {result:?}"
                        )))
                        .await;
                    return;
                }
            };
            for version in listed.versions() {
                let (Some(key), Some(size), Some(etag), Some(last_modified)) = (
                    version.key(),
                    version.size(),
                    version.e_tag(),
                    version.last_modified(),
                ) else {
                    let _ = tx
                        .send(Event::Failed(
                            "a listed version lacks its key, size, ETag or time".to_owned(),
                        ))
                        .await;
                    return;
                };
                let event = Event::Version(Version {
                    key: key.to_owned(),
                    size,
                    etag: etag.to_owned(),
                    last_modified: *last_modified,
                });
                if tx.send(event).await.is_err() {
                    return;
                }
            }
            for marker in listed.delete_markers() {
                let Some(key) = marker.key() else {
                    let _ = tx
                        .send(Event::Failed(
                            "a listed delete marker lacks its key".to_owned(),
                        ))
                        .await;
                    return;
                };
                if tx.send(Event::Marker(key.to_owned())).await.is_err() {
                    return;
                }
            }
            if listed.is_truncated() == Some(false) {
                break;
            }
            if listed.is_truncated() != Some(true) {
                let _ = tx
                    .send(Event::Failed("listing lacks IsTruncated".to_owned()))
                    .await;
                return;
            }
            let next_key = listed.next_key_marker().map(str::to_owned);
            let next_version = listed.next_version_id_marker().map(str::to_owned);
            if next_key.is_none() || !markers.insert((next_key.clone(), next_version.clone())) {
                let _ = tx
                    .send(Event::Failed(
                        "a truncated listing page has no next marker".to_owned(),
                    ))
                    .await;
                return;
            }
            key_marker = next_key;
            version_marker = next_version;
        }
        let _ = tx.send(Event::Done).await;
    });
    rx
}

#[cfg(test)]
mod incomplete_tests {
    use super::*;
    use crate::Config;
    use crate::verifier::bounded_tests::{bucket, response};

    async fn incomplete(pages: Vec<Vec<u8>>, detail: &str) {
        let primary = bucket(pages, false);
        let backup = bucket(
            vec![response(
                b"<ListVersionsResult><IsTruncated>false</IsTruncated></ListVersionsResult>",
            )],
            false,
        );
        let backup = crate::Bucket::new(backup.client(), "backup-bucket");
        let verifier = Verifier::new(primary, backup, Config::default()).expect("verifier");
        let report = verifier.audit(Some(UtcMicros::new(1))).await;
        assert!(!report.completed);
        assert!(report.findings.iter().any(|f| f.bucket == "test-bucket"
            && matches!(&f.kind, FindingKind::ListingFailed(found) if found == detail)));
    }

    #[tokio::test]
    async fn a_later_truncated_page_without_a_marker_does_not_complete_the_audit() {
        incomplete(vec![response(b"<ListVersionsResult><IsTruncated>true</IsTruncated><NextKeyMarker>a</NextKeyMarker></ListVersionsResult>"), response(b"<ListVersionsResult><IsTruncated>true</IsTruncated></ListVersionsResult>"), response(b"<ListVersionsResult><IsTruncated>false</IsTruncated></ListVersionsResult>")], "a truncated listing page has no next marker").await;
    }

    #[tokio::test]
    async fn a_page_missing_is_truncated_does_not_complete_the_audit() {
        incomplete(
            vec![response(b"<ListVersionsResult></ListVersionsResult>")],
            "listing lacks IsTruncated",
        )
        .await;
    }
    #[tokio::test]
    async fn a_stalled_audit_request_fails() {
        let primary = bucket(vec![vec![]], true);
        let backup = bucket(
            vec![response(
                b"<ListVersionsResult><IsTruncated>false</IsTruncated></ListVersionsResult>",
            )],
            false,
        );
        let backup = crate::Bucket::new(backup.client(), "backup-bucket");
        let verifier = Verifier::new(primary, backup, Config::default()).expect("verifier");
        let report = verifier.audit(Some(UtcMicros::new(1))).await;
        assert!(!report.completed);
        assert!(report.findings.iter().any(|f| f.bucket == "test-bucket" && matches!(&f.kind, FindingKind::ListingFailed(detail) if detail.contains("listing the versions"))));
    }

    #[tokio::test]
    async fn complete_listings_complete_the_audit() {
        let page =
            response(b"<ListVersionsResult><IsTruncated>false</IsTruncated></ListVersionsResult>");
        let primary = bucket(vec![page.clone()], false);
        let backup = bucket(vec![page], false);
        let backup = crate::Bucket::new(backup.client(), "backup-bucket");
        let verifier = Verifier::new(primary, backup, Config::default()).expect("verifier");
        assert!(verifier.audit(Some(UtcMicros::new(1))).await.completed);
    }

    #[tokio::test]
    async fn a_cycle_of_audit_markers_fails() {
        let a = b"<ListVersionsResult><IsTruncated>true</IsTruncated><NextKeyMarker>a</NextKeyMarker><NextVersionIdMarker>v</NextVersionIdMarker></ListVersionsResult>";
        let b = b"<ListVersionsResult><IsTruncated>true</IsTruncated><NextKeyMarker>a</NextKeyMarker></ListVersionsResult>";
        incomplete(
            vec![response(a), response(b), response(a)],
            "a truncated listing page has no next marker",
        )
        .await;
    }
}
