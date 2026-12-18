//! The test fixture `fbx-recover-at` (spec 1y section 3).
//!
//! A primary-region recovery at a cut a test picks, so fbx-custody's tests can ask "the exchange
//! came back at an earlier cut; does custody cope?". It is a test fixture, not a recovery
//! procedure, and it is built only with the `test-util` feature.

use std::collections::{BTreeMap, BTreeSet};

use fbx_journal::{Body, Checkpoint, Generation, Record, Segment, SegmentKey, walk};

/// The stored segments a recovery at `cut` names as orphaned (spec 1y section 3, step 6).
///
/// They are every stored segment the walk from `launch`'s first record reaches past `cut`, in any
/// generation, and every stored segment of every generation whose first record names `cut` as
/// its parent: the competing branches there, those an earlier recovery already orphaned too. The
/// walk takes a branch only when its first record names every other branch's generation, so a
/// sibling left out would make the walk ambiguous or take another branch.
#[must_use]
pub fn orphans(
    store: &BTreeMap<SegmentKey, Vec<u8>>,
    launch: Generation,
    cut: Checkpoint,
) -> Vec<SegmentKey> {
    let walked = walk(store, Checkpoint::before_launch(launch), None);
    let mut out: BTreeSet<SegmentKey> = walked
        .active
        .iter()
        .filter(|key| key.first() > cut.position.seq())
        .copied()
        .collect();
    let mut firsts: BTreeMap<Generation, SegmentKey> = BTreeMap::new();
    for key in store.keys() {
        firsts
            .entry(key.generation())
            .and_modify(|first| {
                if key.first() < first.first() {
                    *first = *key;
                }
            })
            .or_insert(*key);
    }
    for (generation, key) in firsts {
        let branches_at_the_cut = store
            .get(&key)
            .and_then(|bytes| first_record(key, bytes))
            .is_some_and(|record| {
                matches!(
                    record.body,
                    Body::RegionLossRecovery { parent, .. } | Body::FormatUpgrade { parent, .. }
                        if parent == cut
                )
            });
        if branches_at_the_cut {
            out.extend(store.keys().filter(|k| k.generation() == generation));
        }
    }
    out.into_iter().collect()
}

fn first_record(key: SegmentKey, bytes: &[u8]) -> Option<Record> {
    if let Ok(records) = Segment::parse(&key, bytes) {
        return records.into_iter().next();
    }
    let line = bytes.split(|b| *b == b'\n').next()?;
    Record::parse_line(std::str::from_utf8(line).ok()?).ok()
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
        format: RecordFormat,
        snapshot: Option<u32>,
    ) -> (SegmentKey, Checkpoint) {
        let at = parent.position.seq().saturating_mul(10);
        let (mut chain, recovery) = Chain::recover(
            generation,
            parent,
            format,
            orphaned,
            UtcMicros::new(at),
            snapshot,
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
        let (g2_segment, _) = recovered(
            &mut store,
            G2,
            end_of_g1,
            Vec::new(),
            3,
            RecordFormat::One,
            None,
        );
        let walked = walk(&store, Checkpoint::before_launch(G1), None);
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
        let (older_branch, _) = recovered(
            &mut store,
            G2,
            cut,
            vec![g1_past_the_cut],
            2,
            RecordFormat::One,
            None,
        );
        let (newer_branch, _) = recovered(
            &mut store,
            G3,
            cut,
            vec![g1_past_the_cut, older_branch],
            1,
            RecordFormat::One,
            None,
        );
        let walked = walk(&store, Checkpoint::before_launch(G1), None);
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
        let (_, end) = recovered(&mut with_it, G4, cut, found, 2, RecordFormat::One, None);
        let walked = walk(&with_it, Checkpoint::before_launch(G1), None);
        assert!(
            !walked.ambiguous && walked.end == end,
            "the new recovery names every branch at the cut, so the walk takes it: {walked:?}"
        );
        let mut without = store.clone();
        recovered(
            &mut without,
            G4,
            cut,
            vec![newer_branch],
            2,
            RecordFormat::One,
            None,
        );
        assert!(
            walk(&without, Checkpoint::before_launch(G1), None).ambiguous,
            "leaving out the older branch makes the walk ambiguous at the cut"
        );
    }

    const SWITCH_FIXTURE: &str = include_str!("../../../check/switch_fixture.json");

    fn switch_records() -> Vec<Record> {
        let doc: serde_json::Value =
            serde_json::from_str(SWITCH_FIXTURE).expect("the switch fixture parses");
        let records = doc["journal"]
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
        let Body::Snapshot { digest, format, .. } = &records[2].body else {
            panic!("the fixture's third record is the switch")
        };
        assert_eq!(*format, 5, "the fixture's switch is encoding 5");
        assert_eq!(
            hex::encode(digest),
            doc["sha256"].as_str().expect("the object's digest"),
            "the switch names the fixture object's digest"
        );
        records
    }

    #[test]
    fn recover_at_reads_a_journal_holding_the_switch() {
        let records = switch_records();
        let launch = records[0].position.generation();
        let mut store = BTreeMap::new();
        stored(&mut store, &records[..2]);
        let switched = stored(&mut store, &records[2..3]);
        let after = stored(&mut store, &records[3..]);
        let walked = walk(&store, Checkpoint::before_launch(launch), None);
        assert_eq!(
            walked.snapshot,
            Some(5),
            "the walk carries the switch's encoding"
        );
        assert!(
            walked
                .records
                .iter()
                .any(|r| matches!(r.body, Body::Snapshot { format: 5, .. })),
            "the switch record is on the walk: {:?}",
            walked.records
        );
        let head = checkpoint(walked.records.last().expect("a record"));
        let found = orphans(&store, launch, head);
        assert!(
            found.is_empty(),
            "a cut at the head names no segment as orphaned: {found:?}"
        );
        let before = checkpoint(&records[1]);
        assert_eq!(
            orphans(&store, launch, before),
            vec![switched, after],
            "a cut before the switch orphans every segment after it"
        );
        let at_switch = checkpoint(&records[2]);
        assert_eq!(
            orphans(&store, launch, at_switch),
            vec![after],
            "a cut at the switch keeps the segment that starts with it"
        );
        let mut recovered_store = store.clone();
        let (recovered_segment, end) = recovered(
            &mut recovered_store,
            G2,
            at_switch,
            vec![after],
            1,
            RecordFormat::Two,
            Some(5),
        );
        let walked = walk(&recovered_store, Checkpoint::before_launch(launch), Some(5));
        assert!(
            !walked.ambiguous && walked.end == end,
            "a recovery cut at the switch names the segment it replaces: {walked:?}"
        );
        assert_eq!(
            walked.snapshot,
            Some(5),
            "a recovery cut at the switch keeps the switch's encoding"
        );
        assert!(
            walked.active.contains(&switched)
                && walked.active.contains(&recovered_segment)
                && !walked.active.contains(&after),
            "the switch is the walk's, the recovery replaces the record after it: {walked:?}"
        );
    }
}
