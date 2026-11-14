#![doc = "The hourly audit's paged version listings of both buckets (spec 1n section 2, Done when row 12)."]

use std::time::Duration;

use crate::support::{self, config, later, now, storage};
use fbx_verifier::{Bucket, Config, Finding, FindingKind, Replacement, Verifier};

fn stale() -> fbx_journal::UtcMicros {
    later(Duration::from_secs(901))
}

fn verifier_with(support: &support::Storage, config: Config) -> Verifier {
    support.verifier(config)
}

#[tokio::test]
async fn a_matching_object_in_both_buckets_leaves_nothing_to_report() {
    let s = storage().await;
    s.put_both("alpha", b"the same bytes").await;
    let report = verifier_with(&s, config()).audit(Some(stale())).await;
    assert!(report.completed);
    assert!(report.findings.is_empty(), "{report:?}");
}

#[tokio::test]
async fn a_stale_primary_object_missing_from_the_backup_is_a_finding() {
    let s = storage().await;
    s.put_primary("alpha", b"only here").await;
    let verifier = verifier_with(&s, config());
    let fresh = verifier.audit(Some(now())).await;
    assert!(fresh.completed);
    assert!(fresh.findings.is_empty(), "{fresh:?}");
    let report = verifier.audit(Some(stale())).await;
    assert!(report.completed);
    assert_eq!(
        report.findings,
        vec![Finding {
            bucket: s.backup.clone(),
            key: "alpha".to_owned(),
            kind: FindingKind::MissingInBackup,
        }]
    );
}

#[tokio::test]
async fn a_stale_primary_object_that_differs_from_its_backup_copy_is_a_finding() {
    let s = storage().await;
    s.put_primary("beta", b"the primary copy").await;
    s.put(&s.backup, "beta", b"a different copy").await;
    let verifier = verifier_with(&s, config());
    let fresh = verifier.audit(Some(now())).await;
    assert!(fresh.completed);
    assert!(fresh.findings.is_empty(), "{fresh:?}");
    let report = verifier.audit(Some(stale())).await;
    assert!(report.completed);
    assert_eq!(
        report.findings,
        vec![Finding {
            bucket: s.backup.clone(),
            key: "beta".to_owned(),
            kind: FindingKind::DiffersInBackup,
        }]
    );
}

#[tokio::test]
async fn an_old_backup_orphan_is_not_a_finding_outside_a_replacement() {
    let s = storage().await;
    s.put(&s.backup, "old", b"left behind").await;
    let report = verifier_with(&s, config()).audit(Some(stale())).await;
    assert!(report.completed);
    assert!(report.findings.is_empty(), "{report:?}");
}

#[tokio::test]
async fn a_backup_orphan_in_a_replacement_bucket_is_a_finding() {
    let s = storage().await;
    s.put(&s.backup, "old", b"left behind").await;
    let replacement = Config {
        replacement: Some(Replacement {
            started_at: later(Duration::from_secs(1)),
            running: true,
        }),
        ..config()
    };
    let report = verifier_with(&s, replacement).audit(Some(stale())).await;
    assert!(report.completed);
    assert_eq!(
        report.findings,
        vec![Finding {
            bucket: s.backup.clone(),
            key: "old".to_owned(),
            kind: FindingKind::OrphanInReplacement,
        }]
    );
}

#[tokio::test]
async fn a_running_replacement_batch_exempts_an_object_from_before_it_starts() {
    let s = storage().await;
    s.put_primary("gamma", b"waiting for its copy").await;
    let replacement = Config {
        replacement: Some(Replacement {
            started_at: later(Duration::from_mins(1)),
            running: true,
        }),
        ..config()
    };
    let report = verifier_with(&s, replacement).audit(Some(stale())).await;
    assert!(report.completed);
    assert!(report.findings.is_empty(), "{report:?}");
}

#[tokio::test]
async fn the_replacement_exception_ends_when_the_batch_completes_or_the_object_is_newer() {
    let s = storage().await;
    s.put_primary("gamma", b"waiting for its copy").await;
    let finished = Config {
        replacement: Some(Replacement {
            started_at: later(Duration::from_mins(1)),
            running: false,
        }),
        ..config()
    };
    let report = verifier_with(&s, finished).audit(Some(stale())).await;
    assert!(report.completed);
    assert_eq!(
        report.findings,
        vec![Finding {
            bucket: s.backup.clone(),
            key: "gamma".to_owned(),
            kind: FindingKind::MissingInBackup,
        }]
    );
    let newer = Config {
        replacement: Some(Replacement {
            started_at: fbx_journal::UtcMicros::new(1),
            running: true,
        }),
        ..config()
    };
    let report = verifier_with(&s, newer).audit(Some(stale())).await;
    assert!(report.completed);
    assert_eq!(
        report.findings,
        vec![Finding {
            bucket: s.backup.clone(),
            key: "gamma".to_owned(),
            kind: FindingKind::MissingInBackup,
        }]
    );
}

#[tokio::test]
async fn a_second_version_in_either_bucket_is_a_finding() {
    let s = storage().await;
    s.put_primary("delta", b"the first").await;
    s.put_primary("delta", b"the second").await;
    s.put(&s.backup, "delta", b"the second").await;
    s.put(&s.backup, "epsilon", b"the first").await;
    s.put(&s.backup, "epsilon", b"the second").await;
    s.put_primary("epsilon", b"the second").await;
    let report = verifier_with(&s, config()).audit(Some(stale())).await;
    assert!(report.completed);
    assert_eq!(
        report.findings,
        vec![
            Finding {
                bucket: s.primary.clone(),
                key: "delta".to_owned(),
                kind: FindingKind::SecondVersion,
            },
            Finding {
                bucket: s.backup.clone(),
                key: "epsilon".to_owned(),
                kind: FindingKind::SecondVersion,
            },
        ]
    );
}

#[tokio::test]
async fn a_delete_marker_in_either_bucket_is_a_finding() {
    let s = storage().await;
    s.put_both("eta", b"one version").await;
    s.delete_marker(&s.backup, "eta").await;
    s.put_both("zeta", b"one version").await;
    s.delete_marker(&s.primary, "zeta").await;
    let report = verifier_with(&s, config()).audit(Some(stale())).await;
    assert!(report.completed);
    assert_eq!(
        report.findings,
        vec![
            Finding {
                bucket: s.backup.clone(),
                key: "eta".to_owned(),
                kind: FindingKind::DeleteMarker,
            },
            Finding {
                bucket: s.primary.clone(),
                key: "zeta".to_owned(),
                kind: FindingKind::DeleteMarker,
            },
        ]
    );
}

#[tokio::test]
async fn the_audit_pages_through_both_buckets_a_bounded_page_at_a_time() {
    let s = storage().await;
    for key in ["aaa", "mmm"] {
        s.put_both(key, b"matched").await;
    }
    s.put_primary("zzz", b"only in the primary").await;
    let report = verifier_with(&s, config()).audit(Some(stale())).await;
    assert!(report.completed);
    assert_eq!(
        report.findings,
        vec![Finding {
            bucket: s.backup.clone(),
            key: "zzz".to_owned(),
            kind: FindingKind::MissingInBackup,
        }]
    );
}

#[tokio::test]
async fn a_failed_listing_does_not_complete_the_audit() {
    let s = storage().await;
    let absent = format!("{}-absent", s.backup);
    let verifier = Verifier::new(
        Bucket::new(s.s3.clone(), s.primary.clone()),
        Bucket::new(s.s3.clone(), absent.clone()),
        config(),
    )
    .expect("a valid verifier");
    let report = verifier.audit(Some(stale())).await;
    assert!(!report.completed);
    assert!(
        report
            .findings
            .iter()
            .any(|finding| finding.bucket == absent
                && matches!(finding.kind, FindingKind::ListingFailed(_))),
        "{report:?}"
    );
}

#[tokio::test]
async fn a_clock_fault_fails_the_audit() {
    let s = storage().await;
    let report = verifier_with(&s, config()).audit(None).await;
    assert!(!report.completed);
    assert_eq!(
        report.findings,
        vec![Finding {
            bucket: String::new(),
            key: String::new(),
            kind: FindingKind::ClockFault,
        }]
    );
}
