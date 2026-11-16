#![doc = "Verified backup position acceptance and freshness."]

use fbx_api::{BackupPosition, VerifiedRun};
use fbx_journal::{Checkpoint, Generation, Position, RecordHash, UtcMicros};

fn position(
    bucket: &str,
    generation: Generation,
    seq: u64,
    hash: RecordHash,
    at: u64,
) -> BackupPosition {
    BackupPosition {
        bucket: bucket.to_owned(),
        checkpoint: Checkpoint::new(Position::new(generation, seq), hash),
        verified_at: UtcMicros::new(at),
    }
}

#[test]
fn holder_refuses_checkpoints_outside_the_active_chain_and_bucket() {
    let generation = Generation::new(1);
    let other = Generation::new(2);
    let hash = RecordHash::from_bytes([1; 32]);
    let bad_hash = RecordHash::from_bytes([2; 32]);
    let mut holder = VerifiedRun::new("backup".to_owned());
    let first = position("backup", generation, 10, hash, 100);
    let accept = |holder: &mut VerifiedRun, candidate: BackupPosition, now| {
        holder.accept(candidate, generation, now, |seq| {
            (seq == 9 || seq == 10).then_some(hash)
        })
    };
    assert!(accept(
        &mut holder,
        first.clone(),
        Some(UtcMicros::new(100))
    ));
    for candidate in [
        position("other", generation, 10, hash, 100),
        position("backup", other, 10, hash, 100),
        position("backup", generation, 10, bad_hash, 100),
        position("backup", generation, 9, hash, 100),
        position("backup", generation, 10, hash, 101),
    ] {
        assert!(!accept(&mut holder, candidate, Some(UtcMicros::new(100))));
        assert_eq!(holder.position(generation), Some(&first));
    }
    assert!(!accept(&mut holder, first.clone(), None));
    assert_eq!(holder.position(other), None);
    assert_eq!(holder.position(generation), None);
}

#[test]
fn inside_requires_a_current_position_and_trusted_time() {
    let generation = Generation::new(1);
    let hash = RecordHash::from_bytes([1; 32]);
    let mut holder = VerifiedRun::new("backup".to_owned());
    let now = 400_000_000;
    let checkpoint = position("backup", generation, 10, hash, now);
    assert!(
        holder.accept(checkpoint, generation, Some(UtcMicros::new(now)), |_| Some(
            hash
        ))
    );
    assert!(holder.inside(
        Position::new(generation, 10),
        generation,
        Some(UtcMicros::new(now))
    ));
    assert!(!holder.inside(
        Position::new(generation, 11),
        generation,
        Some(UtcMicros::new(now))
    ));
    assert!(!holder.inside(Position::new(generation, 10), generation, None));
    assert!(!holder.inside(
        Position::new(generation, 10),
        generation,
        Some(UtcMicros::new(now - 1))
    ));
    assert!(holder.inside(
        Position::new(generation, 10),
        generation,
        Some(UtcMicros::new(now + 300_000_000))
    ));
    assert!(!holder.inside(
        Position::new(generation, 10),
        generation,
        Some(UtcMicros::new(now + 300_000_001))
    ));
    assert!(!holder.inside(
        Position::new(generation, 10),
        Generation::new(2),
        Some(UtcMicros::new(now))
    ));
}
