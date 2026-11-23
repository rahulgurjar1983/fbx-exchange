//! The test fixture `fbx-recover-at` (spec 1y section 3).
//!
//! A primary-region recovery at a cut a test picks, so fbx-custody's tests can ask "the exchange
//! came back at an earlier cut; does custody cope?". It is a test fixture, not a recovery
//! procedure, and it is built only with the `test-util` feature.

use std::collections::BTreeMap;

use fbx_journal::{Checkpoint, Generation, SegmentKey};

/// The stored segments a recovery at `cut` names as orphaned (spec 1y section 3, step 6).
#[must_use]
pub fn orphans(
    store: &BTreeMap<SegmentKey, Vec<u8>>,
    launch: Generation,
    cut: Checkpoint,
) -> Vec<SegmentKey> {
    let _ = (store, launch, cut);
    Vec::new()
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use fbx_journal::{
        Body, Chain, Checkpoint, Generation, Record, RecordFormat, Segment, SegmentKey, UtcMicros,
        walk,
    };

    use super::orphans;

    const G1: Generation = Generation::new(1);
    const G2: Generation = Generation::new(2);
    const G3: Generation = Generation::new(3);
    const G4: Generation = Generation::new(4);

    fn sample(chain: &mut Chain, at: u64) -> Record {
        chain
            .append(
                UtcMicros::new(at),
                None,
                Body::ClockSample {
                    offset_ns: 412,
                    error_ns: 900,
                },
            )
            .expect("a clock sample")
    }

    fn checkpoint(record: &Record) -> Checkpoint {
        Checkpoint::new(record.position, record.hash().expect("a hash"))
    }

    fn stored(store: &mut BTreeMap<SegmentKey, Vec<u8>>, records: &[Record]) -> SegmentKey {
        let segment = Segment::cut(records).expect("a segment");
        store.insert(segment.key(), segment.bytes().to_vec());
        segment.key()
    }

    fn launched(store: &mut BTreeMap<SegmentKey, Vec<u8>>) -> (Checkpoint, Checkpoint, SegmentKey) {
        let (mut chain, launch) = Chain::launch(G1, UtcMicros::new(1), 1).expect("a launch");
        let first = vec![launch, sample(&mut chain, 2), sample(&mut chain, 3)];
        stored(store, &first);
        let second = vec![
            sample(&mut chain, 4),
            sample(&mut chain, 5),
            sample(&mut chain, 6),
        ];
        let key = stored(store, &second);
        (
            checkpoint(first.last().expect("a record")),
            checkpoint(second.last().expect("a record")),
            key,
        )
    }

    fn recovered(
        store: &mut BTreeMap<SegmentKey, Vec<u8>>,
        generation: Generation,
        parent: Checkpoint,
        orphaned: Vec<SegmentKey>,
        records: u64,
    ) -> (SegmentKey, Checkpoint) {
        let at = parent.position.seq().saturating_mul(10);
        let (mut chain, recovery) = Chain::recover(
            generation,
            parent,
            RecordFormat::One,
            orphaned,
            UtcMicros::new(at),
        )
        .expect("a recovery");
        let mut segment = vec![recovery];
        for n in 1..records {
            segment.push(sample(&mut chain, at.saturating_add(n)));
        }
        let key = stored(store, &segment);
        (key, checkpoint(segment.last().expect("a record")))
    }

    #[test]
    fn orphans_span_generations() {
        let mut store = BTreeMap::new();
        let (cut, end_of_g1, g1_past_the_cut) = launched(&mut store);
        let (g2_segment, _) = recovered(&mut store, G2, end_of_g1, Vec::new(), 3);
        let walked = walk(&store, Checkpoint::before_launch(G1));
        assert!(
            walked.active.contains(&g2_segment) && !walked.ambiguous,
            "the store's walk crosses into generation 2: {walked:?}"
        );
        let found: BTreeSet<SegmentKey> = orphans(&store, G1, cut).into_iter().collect();
        assert_eq!(
            found,
            BTreeSet::from([g1_past_the_cut, g2_segment]),
            "a cut in generation 1 orphans the walk's segments past it in both generations"
        );
    }

    #[test]
    fn a_second_recovery_at_a_used_cut_walks_unambiguously() {
        let mut store = BTreeMap::new();
        let (cut, _, g1_past_the_cut) = launched(&mut store);
        let (older_branch, _) = recovered(&mut store, G2, cut, vec![g1_past_the_cut], 2);
        let (newer_branch, _) =
            recovered(&mut store, G3, cut, vec![g1_past_the_cut, older_branch], 1);
        let walked = walk(&store, Checkpoint::before_launch(G1));
        assert!(
            walked.active.contains(&newer_branch) && !walked.active.contains(&older_branch),
            "the walk takes generation 3 at the cut, which names generation 2: {walked:?}"
        );
        let found = orphans(&store, G1, cut);
        assert_eq!(
            found.iter().copied().collect::<BTreeSet<_>>(),
            BTreeSet::from([older_branch, newer_branch]),
            "both branches at the cut are orphaned, the one the walk no longer reaches too"
        );
        let mut with_it = store.clone();
        let (_, end) = recovered(&mut with_it, G4, cut, found, 2);
        let walked = walk(&with_it, Checkpoint::before_launch(G1));
        assert!(
            !walked.ambiguous && walked.end == end,
            "the new recovery names every branch at the cut, so the walk takes it: {walked:?}"
        );
        let mut without = store.clone();
        recovered(&mut without, G4, cut, vec![newer_branch], 2);
        assert!(
            walk(&without, Checkpoint::before_launch(G1)).ambiguous,
            "leaving out the older branch makes the walk ambiguous at the cut"
        );
    }
}
