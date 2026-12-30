#![doc = "Verification passes over the active chain, against `PostgreSQL` 17 and `MinIO` with Object Lock (spec 1n sections 2 and 3)."]

mod support;

#[path = "verifier/audit.rs"]
mod audit;

use fbx_journal::{
    Body, Chain, Custody, Generation, OperatorKey, Position, Rail, Record, RecordFormat,
    RecordHash, UtcMicros,
};
use fbx_verifier::{Checkpoint, Failure, PageRequest, Stop, Verdict, VersionProblem};
use support::{G1, G2, G3, Source, T0, config, g1, g1_at, head, now, recover, weak_config, world};

fn path(dir: &tempfile::TempDir) -> std::path::PathBuf {
    dir.path().join("checkpoint.json")
}

async fn ready() -> (support::World, Vec<fbx_journal::Record>, tempfile::TempDir) {
    let mut w = world().await;
    let records = g1(30);
    w.append_and_define(&records, &[(1, 10), (11, 20), (21, 30)])
        .await;
    for (first, last) in [(1, 10), (11, 20), (21, 30)] {
        w.upload(&records, first, last).await;
    }
    let dir = tempfile::tempdir().expect("a temporary directory");
    let pass = {
        let source = Source::new(&w.db);
        w.storage
            .verifier(config())
            .pass(&source, &path(&dir), Some(now()))
            .await
            .expect("a pass")
    };
    assert_eq!(pass.verdict, Verdict::Complete { advanced: true });
    (w, records, dir)
}

#[tokio::test]
async fn a_gap_stops_at_the_first_missing_segment_then_advances_when_it_is_filled() {
    let mut w = world().await;
    let records = g1(30);
    w.append_and_define(&records, &[(1, 10), (11, 20), (21, 30)])
        .await;
    w.upload(&records, 1, 10).await;
    w.upload(&records, 21, 30).await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let checkpoint = path(&dir);
    let verifier = w.storage.verifier(config());
    let source = Source::new(&w.db);
    let first = verifier
        .pass(&source, &checkpoint, Some(now()))
        .await
        .expect("a pass");
    assert!(first.run.is_none());
    assert!(first.verified_at.is_none());
    assert_eq!(
        first.verdict,
        Verdict::Stopped(Stop::Missing(support::cut(&records, 11, 20).key()))
    );
    let held = Checkpoint::read(&checkpoint).expect("the checkpoint after the launch segment");
    assert_eq!(held.last.last_seq, 10);
    assert_eq!(held.last.key, support::cut(&records, 1, 10).key());

    w.upload(&records, 11, 20).await;
    let second = verifier
        .pass(&source, &checkpoint, Some(now()))
        .await
        .expect("a pass");
    assert_eq!(second.verdict, Verdict::Complete { advanced: true });
    let run = second.run.expect("a run");
    assert_eq!(run.seq, 30);
    assert_eq!(run.hash, head(&records).hash);
    assert!(second.verified_at.is_some());
    let held = Checkpoint::read(&checkpoint).expect("the checkpoint at the head");
    assert_eq!(held.last.last_seq, 30);
}

#[tokio::test]
async fn corrupt_backup_bytes_stop_at_the_segment_and_leave_the_run_before_it() {
    let mut w = world().await;
    let records = g1(30);
    w.append_and_define(&records, &[(1, 10), (11, 20), (21, 30)])
        .await;
    w.upload(&records, 1, 10).await;
    let broken = support::cut(&records, 11, 20);
    let mut bytes = broken.bytes().to_vec();
    bytes[0] = b'!';
    w.storage.put_both(&broken.key().to_string(), &bytes).await;
    w.upload(&records, 21, 30).await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let checkpoint = path(&dir);
    let pass = {
        let source = Source::new(&w.db);
        w.storage
            .verifier(config())
            .pass(&source, &checkpoint, Some(now()))
            .await
            .expect("a pass")
    };
    assert_eq!(pass.verdict, Verdict::Stopped(Stop::Mismatch(broken.key())));
    assert!(pass.run.is_none());
    assert!(pass.verified_at.is_none());
    let held = Checkpoint::read(&checkpoint).expect("the checkpoint before the corrupt segment");
    assert_eq!(held.last.last_seq, 10);
}

#[tokio::test]
async fn a_definition_mismatch_stops_the_pass_and_no_position_exists() {
    let mut w = world().await;
    let records = g1(10);
    w.append_and_define(&records, &[(1, 10)]).await;
    let forged = g1_at(support::T0 + 1, 10);
    let allowed = support::cut(&records, 1, 10);
    let wrong = support::cut(&forged, 1, 10);
    assert_eq!(wrong.key(), allowed.key());
    w.storage
        .put_both(&allowed.key().to_string(), wrong.bytes())
        .await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let checkpoint = path(&dir);
    let pass = {
        let source = Source::new(&w.db);
        w.storage
            .verifier(config())
            .pass(&source, &checkpoint, Some(now()))
            .await
            .expect("a pass")
    };
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Mismatch(allowed.key()))
    );
    assert!(!checkpoint.exists(), "no checkpoint before launch verifies");
    assert!(Checkpoint::read(&checkpoint).is_none());
}

#[tokio::test]
async fn no_position_exists_before_the_launch_segment_verifies() {
    let mut w = world().await;
    let records = g1(30);
    w.append_and_define(&records, &[(1, 10), (11, 20), (21, 30)])
        .await;
    w.upload(&records, 11, 20).await;
    w.upload(&records, 21, 30).await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let checkpoint = path(&dir);
    let pass = {
        let source = Source::new(&w.db);
        w.storage
            .verifier(config())
            .pass(&source, &checkpoint, Some(now()))
            .await
            .expect("a pass")
    };
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Missing(support::cut(&records, 1, 10).key()))
    );
    assert!(!checkpoint.exists());
}

#[tokio::test]
async fn weak_compliance_retention_stops_the_segment() {
    let mut w = world().await;
    let records = g1(10);
    w.append_and_define(&records, &[(1, 10)]).await;
    let segment = w.upload(&records, 1, 10).await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let pass = {
        let source = Source::new(&w.db);
        w.storage
            .verifier(weak_config())
            .pass(&source, &path(&dir), Some(now()))
            .await
            .expect("a pass")
    };
    match pass.verdict {
        Verdict::Stopped(Stop::Retention { bucket, key, .. }) => {
            assert_eq!(bucket, w.storage.primary);
            assert_eq!(key, segment.key());
        }
        other => panic!("expected weak retention, got {other:?}"),
    }
    assert!(pass.verified_at.is_none());
}

#[tokio::test]
async fn a_changed_primary_legal_hold_stops_an_idle_pass() {
    let (w, records, dir) = ready().await;
    let key = support::cut(&records, 21, 30).key();
    w.storage
        .s3
        .put_object_legal_hold()
        .bucket(&w.storage.primary)
        .key(key.to_string())
        .legal_hold(
            aws_sdk_s3::types::ObjectLockLegalHold::builder()
                .status(aws_sdk_s3::types::ObjectLockLegalHoldStatus::On)
                .build(),
        )
        .send()
        .await
        .expect("hold placed");
    let pass = w
        .storage
        .verifier(config())
        .pass(&Source::new(&w.db), &path(&dir), Some(now()))
        .await
        .expect("pass");
    assert!(matches!(
        pass.verdict,
        Verdict::Stopped(Stop::Retention { .. })
    ));
    assert!(pass.verified_at.is_none());
}

#[tokio::test]
async fn a_matching_hold_on_both_copies_does_not_stop_an_idle_pass() {
    let (w, records, dir) = ready().await;
    let key = support::cut(&records, 21, 30).key().to_string();
    for bucket in [&w.storage.primary, &w.storage.backup] {
        w.storage
            .s3
            .put_object_legal_hold()
            .bucket(bucket)
            .key(&key)
            .legal_hold(
                aws_sdk_s3::types::ObjectLockLegalHold::builder()
                    .status(aws_sdk_s3::types::ObjectLockLegalHoldStatus::On)
                    .build(),
            )
            .send()
            .await
            .expect("hold");
    }
    let pass = w
        .storage
        .verifier(config())
        .pass(&Source::new(&w.db), &path(&dir), Some(now()))
        .await
        .expect("pass");
    assert!(matches!(pass.verdict, Verdict::Complete { .. }));
    assert!(pass.verified_at.is_some());
}

#[tokio::test]
async fn a_backup_only_hold_stops_an_idle_pass() {
    let (w, records, dir) = ready().await;
    let key = support::cut(&records, 21, 30).key().to_string();
    w.storage
        .s3
        .put_object_legal_hold()
        .bucket(&w.storage.backup)
        .key(&key)
        .legal_hold(
            aws_sdk_s3::types::ObjectLockLegalHold::builder()
                .status(aws_sdk_s3::types::ObjectLockLegalHoldStatus::On)
                .build(),
        )
        .send()
        .await
        .expect("hold");
    let pass = w
        .storage
        .verifier(config())
        .pass(&Source::new(&w.db), &path(&dir), Some(now()))
        .await
        .expect("pass");
    assert!(matches!(
        pass.verdict,
        Verdict::Stopped(Stop::Retention { .. })
    ));
}

#[tokio::test]
async fn uploaded_retention_is_derived_from_the_pinned_time() {
    let w = world().await;
    w.storage.put_primary("retention-test", b"test").await;
    let head = w
        .storage
        .s3
        .head_object()
        .bucket(&w.storage.primary)
        .key("retention-test")
        .send()
        .await
        .expect("head");
    let expected = support::T0
        .checked_add(60_000)
        .expect("time")
        .checked_div(1_000)
        .expect("millis")
        .checked_add(
            u64::try_from(
                fbx_budget::RECORD_RETENTION
                    .checked_sub(support::DAY)
                    .expect("duration")
                    .as_millis(),
            )
            .expect("millis"),
        )
        .expect("time");
    assert_eq!(
        head.object_lock_retain_until_date()
            .expect("retention")
            .to_millis()
            .expect("millis"),
        i64::try_from(expected).expect("time")
    );
}

#[tokio::test]
async fn a_second_version_in_the_backup_stops_the_pass() {
    let mut w = world().await;
    let records = g1(10);
    w.append_and_define(&records, &[(1, 10)]).await;
    let segment = w.upload(&records, 1, 10).await;
    w.storage
        .put(
            &w.storage.backup,
            &segment.key().to_string(),
            b"another version",
        )
        .await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let checkpoint = path(&dir);
    let pass = {
        let source = Source::new(&w.db);
        w.storage
            .verifier(config())
            .pass(&source, &checkpoint, Some(now()))
            .await
            .expect("a pass")
    };
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Versions {
            bucket: w.storage.backup.clone(),
            key: segment.key(),
            problem: VersionProblem::Second,
        })
    );
    assert!(!checkpoint.exists());
}

#[tokio::test]
async fn a_delete_marker_in_the_backup_stops_the_pass() {
    let mut w = world().await;
    let records = g1(10);
    w.append_and_define(&records, &[(1, 10)]).await;
    let segment = w.upload(&records, 1, 10).await;
    w.storage
        .delete_marker(&w.storage.backup, &segment.key().to_string())
        .await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let pass = {
        let source = Source::new(&w.db);
        w.storage
            .verifier(config())
            .pass(&source, &path(&dir), Some(now()))
            .await
            .expect("a pass")
    };
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Versions {
            bucket: w.storage.backup.clone(),
            key: segment.key(),
            problem: VersionProblem::DeleteMarker,
        })
    );
}

#[tokio::test]
async fn a_second_version_in_the_primary_stops_the_pass() {
    let mut w = world().await;
    let records = g1(10);
    w.append_and_define(&records, &[(1, 10)]).await;
    let segment = w.upload(&records, 1, 10).await;
    w.storage
        .put(
            &w.storage.primary,
            &segment.key().to_string(),
            b"another version",
        )
        .await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let pass = {
        let source = Source::new(&w.db);
        w.storage
            .verifier(config())
            .pass(&source, &path(&dir), Some(now()))
            .await
            .expect("a pass")
    };
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Versions {
            bucket: w.storage.primary.clone(),
            key: segment.key(),
            problem: VersionProblem::Second,
        })
    );
}

#[tokio::test]
async fn a_checkpoint_names_the_active_generation_while_its_last_segment_is_inherited() {
    let mut w = world().await;
    let first = g1(20);
    let second = recover(&first, G2, 20);
    let all: Vec<_> = first.iter().chain(second.iter()).cloned().collect();
    w.append(&first).await;
    w.append(&second).await;
    for (a, b) in [(1, 10), (11, 20), (21, 30), (31, 40)] {
        w.define(a, b).await;
    }
    w.upload(&all, 1, 10).await;
    w.upload(&all, 11, 20).await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let checkpoint = path(&dir);
    let pass = {
        let source = Source::new(&w.db);
        w.storage
            .verifier(config())
            .pass(&source, &checkpoint, Some(now()))
            .await
            .expect("a pass")
    };
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Missing(support::cut(&all, 21, 30).key()))
    );
    let held = Checkpoint::read(&checkpoint).expect("a checkpoint");
    assert_eq!(held.generation, G2);
    assert_eq!(held.last.key.generation(), G1);
    assert_eq!(held.last.last_seq, 20);
}

#[tokio::test]
async fn a_generation_change_restarts_the_walk_from_launch() {
    let mut w = world().await;
    let first = g1(20);
    let second = recover(&first, G2, 20);
    let mut all: Vec<_> = first.iter().chain(second.iter()).cloned().collect();
    w.append(&first).await;
    w.append(&second).await;
    for (a, b) in [(1, 10), (11, 20), (21, 30), (31, 40)] {
        w.define(a, b).await;
    }
    w.upload(&all, 1, 10).await;
    w.upload(&all, 11, 20).await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let checkpoint = path(&dir);
    let verifier = w.storage.verifier(config());
    let source = Source::new(&w.db);
    let pass = verifier
        .pass(&source, &checkpoint, Some(now()))
        .await
        .expect("a pass");
    drop(source);
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Missing(support::cut(&all, 21, 30).key()))
    );
    let third = recover(&all, G3, 10);
    all.extend(third.iter().cloned());
    w.append(&third).await;
    w.define(41, 50).await;
    for (a, b) in [(21, 30), (31, 40), (41, 50)] {
        w.upload(&all, a, b).await;
    }
    let source = Source::new(&w.db);
    let pass = verifier
        .pass(&source, &checkpoint, Some(now()))
        .await
        .expect("a restarted pass");
    assert_eq!(pass.verdict, Verdict::Complete { advanced: true });
    let run = pass.run.expect("a run");
    assert_eq!(run.generation, G3);
    assert_eq!(run.seq, 50);
    assert_eq!(run.hash, head(&all).hash);
    let asked = source.asked();
    assert_eq!(asked[0].generation, Some(G2));
    assert_eq!(asked[0].after, 20);
    assert_eq!(asked[1].generation, None);
    assert_eq!(asked[1].after, 0);
}

#[tokio::test]
async fn a_restarted_verifier_resumes_at_the_checkpoint_and_submits_the_same_position_and_hash() {
    let mut w = world().await;
    let records = g1(30);
    w.append_and_define(&records[..20], &[(1, 10), (11, 20)])
        .await;
    w.upload(&records, 1, 10).await;
    w.upload(&records, 11, 20).await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let checkpoint = path(&dir);
    let first = {
        let source = Source::new(&w.db);
        w.storage
            .verifier(config())
            .pass(&source, &checkpoint, Some(now()))
            .await
            .expect("a pass")
    };
    assert_eq!(first.verdict, Verdict::Complete { advanced: true });
    let run = first.run.clone().expect("a run");
    assert_eq!(run.seq, 20);
    let asked = {
        let source = Source::new(&w.db);
        let second = w
            .storage
            .verifier(config())
            .pass(&source, &checkpoint, Some(now()))
            .await
            .expect("a second pass");
        assert_eq!(second.verdict, Verdict::Complete { advanced: false });
        assert_eq!(second.run.as_ref(), Some(&run));
        assert!(second.verified_at.is_some());
        source.asked()
    };
    assert_eq!(
        asked[0],
        PageRequest {
            generation: Some(G1),
            after: 20,
            through: None,
            limit: 100,
        }
    );

    w.append(&records[20..]).await;
    w.define(21, 30).await;
    w.upload(&records, 21, 30).await;
    let third = {
        let source = Source::new(&w.db);
        w.storage
            .verifier(config())
            .pass(&source, &checkpoint, Some(now()))
            .await
            .expect("a third pass")
    };
    assert_eq!(third.verdict, Verdict::Complete { advanced: true });
    assert_eq!(third.run.expect("a run").seq, 30);
}

#[tokio::test]
async fn a_clock_fault_fails_the_pass_and_refreshes_nothing() {
    let mut w = world().await;
    let records = g1(10);
    w.append_and_define(&records, &[(1, 10)]).await;
    w.upload(&records, 1, 10).await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let checkpoint = path(&dir);
    let verifier = w.storage.verifier(config());
    let source = Source::new(&w.db);
    let first = verifier
        .pass(&source, &checkpoint, Some(now()))
        .await
        .expect("a pass");
    assert_eq!(first.verdict, Verdict::Complete { advanced: true });
    let before = std::fs::read(&checkpoint).expect("a checkpoint file");
    let fault = verifier
        .pass(&source, &checkpoint, None)
        .await
        .expect("a clock fault is not an error");
    assert_eq!(fault.verdict, Verdict::Failed(Failure::Clock));
    assert!(fault.run.is_none());
    assert!(fault.verified_at.is_none());
    assert_eq!(
        std::fs::read(&checkpoint).expect("the checkpoint file"),
        before
    );
    let third = verifier
        .pass(&source, &checkpoint, Some(now()))
        .await
        .expect("a pass");
    assert_eq!(third.verdict, Verdict::Complete { advanced: false });
    assert!(third.verified_at.is_some());
}

#[tokio::test]
async fn an_idle_pass_rechecks_the_last_object_versions_before_refreshing_time() {
    let (w, records, dir) = ready().await;
    let last = support::cut(&records, 21, 30);
    w.storage
        .delete_marker(&w.storage.backup, &last.key().to_string())
        .await;
    let source = Source::new(&w.db);
    let pass = w
        .storage
        .verifier(config())
        .pass(&source, &path(&dir), Some(now()))
        .await
        .expect("a pass");
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Versions {
            bucket: w.storage.backup.clone(),
            key: last.key(),
            problem: VersionProblem::DeleteMarker,
        })
    );
    assert!(pass.verified_at.is_none());
    assert!(pass.run.is_none());
}

#[tokio::test]
async fn a_failed_source_stops_the_pass_and_keeps_the_verified_prefix() {
    let mut w = world().await;
    let records = g1(30);
    w.append_and_define(&records, &[(1, 10), (11, 20), (21, 30)])
        .await;
    for (a, b) in [(1, 10), (11, 20), (21, 30)] {
        w.upload(&records, a, b).await;
    }
    let mut bounded = config();
    bounded.page = 1;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let checkpoint = path(&dir);
    let source = Source::failing(&w.db, 2);
    let pass = w
        .storage
        .verifier(bounded)
        .pass(&source, &checkpoint, Some(now()))
        .await
        .expect("a pass");
    match pass.verdict {
        Verdict::Failed(Failure::Source(fbx_verifier::SourceError::Unavailable(_))) => {}
        other => panic!("expected an unavailable source, got {other:?}"),
    }
    assert!(pass.run.is_none());
    assert!(pass.verified_at.is_none());
    let held = Checkpoint::read(&checkpoint).expect("the verified prefix");
    assert_eq!(held.last.last_seq, 20);
    let asked = source.asked();
    assert_eq!(asked.len(), 3);
    assert_eq!(asked[0].limit, 1);
}

#[tokio::test]
async fn a_missing_checkpoint_file_walks_again_from_launch() {
    let (w, records, dir) = ready().await;
    let second = support::cut(&records, 11, 20);
    w.storage
        .delete_marker(&w.storage.backup, &second.key().to_string())
        .await;
    std::fs::remove_file(path(&dir)).expect("the checkpoint is gone");
    let source = Source::new(&w.db);
    let pass = w
        .storage
        .verifier(config())
        .pass(&source, &path(&dir), Some(now()))
        .await
        .expect("a pass");
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Versions {
            bucket: w.storage.backup.clone(),
            key: second.key(),
            problem: VersionProblem::DeleteMarker,
        })
    );
    assert!(pass.run.is_none());
}

#[tokio::test]
async fn an_unreadable_checkpoint_file_walks_again_from_launch() {
    let (w, records, dir) = ready().await;
    let second = support::cut(&records, 11, 20);
    w.storage
        .delete_marker(&w.storage.backup, &second.key().to_string())
        .await;
    let checkpoint = path(&dir);
    std::fs::remove_file(&checkpoint).expect("the checkpoint is gone");
    std::os::unix::fs::symlink(dir.path(), &checkpoint).expect("an unreadable file");
    let source = Source::new(&w.db);
    let pass = w
        .storage
        .verifier(config())
        .pass(&source, &checkpoint, Some(now()))
        .await
        .expect("a pass");
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Versions {
            bucket: w.storage.backup.clone(),
            key: second.key(),
            problem: VersionProblem::DeleteMarker,
        })
    );
}

#[tokio::test]
async fn a_checkpoint_for_another_bucket_walks_again_from_launch() {
    let (w, records, dir) = ready().await;
    let second = support::cut(&records, 11, 20);
    w.storage
        .delete_marker(&w.storage.backup, &second.key().to_string())
        .await;
    let checkpoint = path(&dir);
    let mut held = Checkpoint::read(&checkpoint).expect("a checkpoint");
    held.bucket = "another backup".to_owned();
    held.write(&checkpoint).expect("a written checkpoint");
    let source = Source::new(&w.db);
    let pass = w
        .storage
        .verifier(config())
        .pass(&source, &checkpoint, Some(now()))
        .await
        .expect("a pass");
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Versions {
            bucket: w.storage.backup.clone(),
            key: second.key(),
            problem: VersionProblem::DeleteMarker,
        })
    );
}

#[tokio::test]
async fn a_checkpoint_for_another_launch_walks_again_from_launch() {
    let (w, records, dir) = ready().await;
    let second = support::cut(&records, 11, 20);
    w.storage
        .delete_marker(&w.storage.backup, &second.key().to_string())
        .await;
    let checkpoint = path(&dir);
    let mut held = Checkpoint::read(&checkpoint).expect("a checkpoint");
    held.launch.hash = RecordHash::ZERO;
    held.write(&checkpoint).expect("a written checkpoint");
    let source = Source::new(&w.db);
    let pass = w
        .storage
        .verifier(config())
        .pass(&source, &checkpoint, Some(now()))
        .await
        .expect("a pass");
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Versions {
            bucket: w.storage.backup.clone(),
            key: second.key(),
            problem: VersionProblem::DeleteMarker,
        })
    );
}

#[tokio::test]
async fn a_checkpoint_for_another_generation_walks_again_from_launch() {
    let (w, records, dir) = ready().await;
    let second = support::cut(&records, 11, 20);
    w.storage
        .delete_marker(&w.storage.backup, &second.key().to_string())
        .await;
    let checkpoint = path(&dir);
    let mut held = Checkpoint::read(&checkpoint).expect("a checkpoint");
    held.generation = Generation::new(0xdead);
    held.write(&checkpoint).expect("a written checkpoint");
    let source = Source::new(&w.db);
    let pass = w
        .storage
        .verifier(config())
        .pass(&source, &checkpoint, Some(now()))
        .await
        .expect("a pass");
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Versions {
            bucket: w.storage.backup.clone(),
            key: second.key(),
            problem: VersionProblem::DeleteMarker,
        })
    );
}

struct GrowingSource(tokio::sync::Mutex<fbx_io::JournalDb>);

impl fbx_verifier::SegmentSource for GrowingSource {
    async fn page(
        &self,
        request: PageRequest,
    ) -> Result<fbx_verifier::Definitions, fbx_verifier::SourceError> {
        let mut db = self.0.lock().await;
        if request.after == 10 {
            db.define_segment(21, 30)
                .await
                .expect("definition between pages");
        }
        fbx_verifier::SegmentSource::page(&Source::new(&db), request).await
    }
}

#[tokio::test]
async fn a_definition_added_between_pages_does_not_prevent_reaching_the_pinned_head() {
    let mut w = world().await;
    let records = g1(30);
    w.append_and_define(&records, &[(1, 10), (11, 20)]).await;
    for (first, last) in [(1, 10), (11, 20), (21, 30)] {
        w.upload(&records, first, last).await;
    }
    let mut bounded = config();
    bounded.page = 1;
    let dir = tempfile::tempdir().expect("temporary directory");
    let source = GrowingSource(tokio::sync::Mutex::new(w.db));
    let pass = w
        .storage
        .verifier(bounded)
        .pass(&source, &path(&dir), Some(now()))
        .await
        .expect("pass");
    assert_eq!(pass.verdict, Verdict::Complete { advanced: true });
    assert_eq!(pass.run.expect("run").seq, 20);
    assert!(pass.verified_at.is_some());
}

#[tokio::test]
async fn a_foreign_rail_in_a_later_segment_stops_the_pass() {
    use fbx_journal::{Body, Chain, Custody, Record, UtcMicros};
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_format2.json"
    ))
    .expect("fixture");
    let lines = fixture["journals"][0]["lines"].as_array().expect("lines");
    let upgrade = Record::parse_line(lines[2]["line"].as_str().expect("upgrade")).expect("record");
    let Body::FormatUpgrade { custody, .. } = upgrade.body else {
        panic!("upgrade")
    };
    let custody = Custody::new(vec![], *custody.operators()).expect("empty rails");
    let (mut chain, launch) =
        Chain::launch_format_2(G1, UtcMicros::new(support::T0), 2, custody).expect("launch");
    let foreign = lines
        .iter()
        .map(|line| Record::parse_line(line["line"].as_str().expect("line")).expect("record"))
        .find(|record| !record.body.rails().is_empty())
        .expect("rail record");
    let mut records = vec![launch];
    for i in 1..20_u64 {
        records.push(
            chain
                .append(
                    UtcMicros::new(support::T0.checked_add(i).expect("time")),
                    None,
                    Body::ClockSample {
                        offset_ns: 0,
                        error_ns: 0,
                    },
                )
                .expect("sample"),
        );
    }
    records.push(
        chain
            .append(
                UtcMicros::new(support::T0.checked_add(20).expect("time")),
                foreign.account,
                foreign.body,
            )
            .expect("foreign rail"),
    );
    let mut w = world().await;
    w.append_and_define(&records[..20], &[(1, 10), (11, 20)])
        .await;
    for (first, last) in [(1, 10), (11, 20), (21, 21)] {
        w.upload(&records, first, last).await;
    }
    let dir = tempfile::tempdir().expect("temporary directory");
    let initial = w
        .storage
        .verifier(config())
        .pass(&Source::new(&w.db), &path(&dir), Some(now()))
        .await
        .expect("initial pass");
    assert_eq!(initial.verdict, Verdict::Complete { advanced: true });
    w.append(&records[20..]).await;
    w.define(21, 21).await;
    let source = Source::new(&w.db);
    let pass = w
        .storage
        .verifier(config())
        .pass(&source, &path(&dir), Some(now()))
        .await
        .expect("pass");
    assert_eq!(source.asked()[0].after, 20);
    assert_eq!(source.asked()[0].generation, Some(G1));
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Mismatch(support::cut(&records, 21, 21).key()))
    );
    assert!(pass.verified_at.is_none());
}

fn switch_records() -> Vec<Record> {
    let custody = Custody::new(
        vec![Rail {
            id: "BTC/bitcoin-regtest".to_owned(),
            minimum: 10_000,
            token: None,
        }],
        [
            OperatorKey::from_bytes([1; 32]),
            OperatorKey::from_bytes([3; 32]),
        ],
    )
    .expect("custody terms");
    let (mut chain, launch) =
        Chain::launch_format_2(G1, UtcMicros::new(T0), 2, custody).expect("a format-2 launch");
    let listed = chain
        .append(UtcMicros::new(T0 + 1), None, Body::BookListed)
        .expect("a listing");
    let switch = chain
        .append(
            UtcMicros::new(T0 + 2),
            None,
            Body::Snapshot {
                covers: chain.head().position,
                digest: [7; 32],
                format: 5,
            },
        )
        .expect("a switch record");
    let older = Record {
        position: Position::new(switch.position.generation(), switch.position.seq() + 1),
        format: RecordFormat::Two,
        time: UtcMicros::new(T0 + 3),
        account: None,
        prev: switch.hash().expect("a hash"),
        body: Body::Snapshot {
            covers: switch.position,
            digest: [9; 32],
            format: 4,
        },
    };
    vec![launch, listed, switch, older]
}

#[tokio::test]
async fn a_walk_past_the_switch_refuses_an_encoding_4_record_in_a_later_segment() {
    let mut w = world().await;
    let records = switch_records();
    w.append_and_define(&records, &[(1, 3), (4, 4)]).await;
    w.upload(&records, 1, 3).await;
    let later = w.upload(&records, 4, 4).await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let pass = w
        .storage
        .verifier(config())
        .pass(&Source::new(&w.db), &path(&dir), Some(now()))
        .await
        .expect("a pass");
    assert_eq!(
        pass.verdict,
        Verdict::Stopped(Stop::Mismatch(later.key())),
        "a segment after the switch held an encoding-4 record"
    );
}

#[tokio::test]
async fn a_restart_at_the_switch_refuses_an_encoding_4_record_in_the_next_segment() {
    let mut w = world().await;
    let records = switch_records();
    w.append_and_define(&records, &[(1, 3), (4, 4)]).await;
    w.upload(&records, 1, 3).await;
    let later = support::cut(&records, 4, 4);
    let dir = tempfile::tempdir().expect("a temporary directory");
    let checkpoint = path(&dir);
    let verifier = w.storage.verifier(config());
    let first = verifier
        .pass(&Source::new(&w.db), &checkpoint, Some(now()))
        .await
        .expect("a pass");
    assert_eq!(first.verdict, Verdict::Stopped(Stop::Missing(later.key())));
    w.upload(&records, 4, 4).await;
    let second = verifier
        .pass(&Source::new(&w.db), &checkpoint, Some(now()))
        .await
        .expect("a pass");
    assert_eq!(
        second.verdict,
        Verdict::Stopped(Stop::Mismatch(later.key())),
        "a restart from the switch's checkpoint held an encoding-4 record"
    );
}

const SWITCH_FIXTURE: &str = include_str!("../../../check/switch_fixture.json");

struct SwitchFixture {
    records: Vec<Record>,
    object: Vec<u8>,
}

fn switch_fixture() -> SwitchFixture {
    let value: serde_json::Value =
        serde_json::from_str(SWITCH_FIXTURE).expect("the switch fixture parses");
    let records = value["journal"]
        .as_array()
        .expect("the fixture's journal")
        .iter()
        .map(|item| {
            let text = item["line"].as_str().expect("a record line");
            let record = Record::parse_line(text).expect("the fixture's record parses");
            assert_eq!(
                record.hash().expect("a record hash").to_string(),
                item["hash"].as_str().expect("a record hash"),
                "the fixture's line hashes to its published hash"
            );
            record
        })
        .collect::<Vec<_>>();
    let object =
        hex::decode(value["object"].as_str().expect("the object's hex")).expect("the object's hex");
    let digest = hex::decode(value["sha256"].as_str().expect("the object's digest"))
        .expect("the object's digest");
    let digest = <[u8; 32]>::try_from(digest.as_slice()).expect("a SHA-256");
    let Body::Snapshot {
        covers,
        digest: named,
        format,
    } = &records[2].body
    else {
        panic!("the fixture's third record is the switch")
    };
    assert_eq!(*format, 5, "the fixture's switch is encoding 5");
    assert_eq!(
        *covers, records[1].position,
        "the switch covers the listing"
    );
    assert_eq!(
        *named, digest,
        "the switch names the fixture object's digest"
    );
    SwitchFixture { records, object }
}

fn snapshot_key(at: Position) -> String {
    format!("snapshots/{:032x}/{:020}", at.generation().get(), at.seq())
}

#[tokio::test]
async fn the_verifier_walks_a_journal_holding_the_switch() {
    let mut w = world().await;
    let fixture = switch_fixture();
    let records = &fixture.records;
    let Body::Snapshot { covers, .. } = &records[2].body else {
        panic!("a switch record")
    };
    w.storage
        .put_both(&snapshot_key(*covers), &fixture.object)
        .await;
    w.append_and_define(records, &[(1, 2), (3, 4)]).await;
    w.upload(records, 1, 2).await;
    w.upload(records, 3, 4).await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let checkpoint = path(&dir);
    let pass = {
        let source = Source::new(&w.db);
        w.storage
            .verifier(config())
            .pass(&source, &checkpoint, Some(now()))
            .await
            .expect("a pass")
    };
    assert_eq!(
        pass.verdict,
        Verdict::Complete { advanced: true },
        "the verifier walked a journal holding the switch"
    );
    let held = Checkpoint::read(&checkpoint).expect("the checkpoint at the head");
    assert_eq!(
        held.snapshot,
        Some(5),
        "the checkpoint carries the encoding the chain held"
    );
}

#[tokio::test]
async fn the_verifier_walks_from_format_2_into_format_3_and_resumes() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_format3.json"
    ))
    .expect("format-3 fixture");
    let lines: Vec<_> = fixture["lines"]
        .as_array()
        .expect("fixture lines")
        .iter()
        .map(|row| row["line"].as_str().expect("line").to_owned())
        .collect();
    let records: Vec<_> = lines
        .iter()
        .map(|line| Record::parse_line(line).expect("a readable journal line"))
        .collect();
    let mut w = world().await;
    w.append_and_define(&records[..2], &[(1, 2)]).await;
    w.upload(&records, 1, 2).await;
    w.append_format_3_fixture(&lines[2..]).await;
    let last = head(&records);
    w.define(3, 8).await;
    w.define(9, last.position.seq()).await;
    w.upload(&records, 3, 8).await;
    w.upload(&records, 9, last.position.seq()).await;
    let dir = tempfile::tempdir().expect("checkpoint directory");
    let verifier = w.storage.verifier(config());
    let source = Source::new(&w.db);
    let at = records.last().expect("last record").time;
    for advanced in [true, false] {
        let pass = verifier
            .pass(&source, &path(&dir), Some(at))
            .await
            .expect("verify");
        assert_eq!(pass.verdict, Verdict::Complete { advanced });
        assert_eq!(pass.run.expect("verified head").hash, last.hash);
    }
}
