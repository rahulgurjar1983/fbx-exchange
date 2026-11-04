use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::hash::Checkpoint;
use crate::position::{Generation, Position, UtcMicros};
use crate::record::{Body, Record};
use crate::segment::{Segment, SegmentKey};

/// Why a walk ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// No later segment of the current generation exists.
    End,
    /// The segment holding the next position is missing, though later ones exist.
    Gap(Position),
    /// The segment holding the next position fails its checks or does not chain on.
    Mismatch(SegmentKey),
}

/// What a walk of the active chain found (spec 1 Records 3, "The active chain").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Walk {
    /// The records after the starting checkpoint, in chain order.
    pub records: Vec<Record>,
    /// The last record reached: the recovery point if this walk is a recovery's.
    pub end: Checkpoint,
    /// Why the walk ended.
    pub stop: Stop,
    /// Segments no record of the walk came from, in key order.
    pub unreached: Vec<SegmentKey>,
    /// Several recoveries branched at one point and none named all the others as orphaned, so
    /// the latest by its record's time was taken. An integrity breach to page on.
    pub ambiguous: bool,
}

struct Branch {
    generation: Generation,
    time: UtcMicros,
    orphaned: BTreeSet<Generation>,
}

/// Walks the active chain from `from` through `segments`, keyed as stored.
///
/// It reads records in sequence order. At a position where a later generation's recovery
/// record names it as parent with the matching hash, the walk moves to that generation; when
/// several do, it takes the one whose recovery record names every other's generation as
/// orphaned. It ends at the first missing or failing segment.
#[must_use]
pub fn walk(segments: &BTreeMap<SegmentKey, Vec<u8>>, from: Checkpoint) -> Walk {
    let mut parsed: HashMap<SegmentKey, Option<Vec<Record>>> = HashMap::new();
    let mut read = |key: SegmentKey| -> Option<Vec<Record>> {
        parsed
            .entry(key)
            .or_insert_with(|| {
                segments
                    .get(&key)
                    .and_then(|bytes| Segment::parse(&key, bytes).ok())
            })
            .clone()
    };
    let mut by_generation: BTreeMap<Generation, BTreeMap<u64, SegmentKey>> = BTreeMap::new();
    for key in segments.keys() {
        by_generation
            .entry(key.generation())
            .or_default()
            .insert(key.first(), *key);
    }
    let mut branches: HashMap<Checkpoint, Vec<Branch>> = HashMap::new();
    for firsts in by_generation.values() {
        let Some((_, key)) = firsts.first_key_value() else {
            continue;
        };
        let Some(first) = read(*key).and_then(|records| records.into_iter().next()) else {
            continue;
        };
        if let Body::RegionLossRecovery { parent, orphaned } = &first.body {
            let follows = parent.position.seq().checked_add(1) == Some(first.position.seq());
            if follows && first.prev == parent.hash {
                branches.entry(*parent).or_default().push(Branch {
                    generation: first.position.generation(),
                    time: first.time,
                    orphaned: orphaned.iter().map(|k| k.generation()).collect(),
                });
            }
        }
    }

    let mut walk = Walk {
        records: Vec::new(),
        end: from,
        stop: Stop::End,
        unreached: Vec::new(),
        ambiguous: false,
    };
    let mut reached: BTreeSet<SegmentKey> = BTreeSet::new();
    let mut generation = from.position.generation();
    'chain: loop {
        if let Some(candidates) = branches.get(&walk.end) {
            let (chosen, clear) = choose(candidates);
            generation = chosen;
            walk.ambiguous |= !clear;
        }
        let Some(next) = walk.end.position.seq().checked_add(1) else {
            break;
        };
        let firsts = by_generation.get(&generation);
        let Some(key) = firsts
            .and_then(|f| f.range(..=next).next_back())
            .map(|(_, k)| *k)
        else {
            walk.stop = gap_or_end(firsts, generation, next);
            break;
        };
        let Some(records) = read(key) else {
            walk.stop = Stop::Mismatch(key);
            break;
        };
        let start = records.iter().position(|r| r.position.seq() == next);
        let Some(start) = start else {
            walk.stop = gap_or_end(firsts, generation, next);
            break;
        };
        for record in &records[start..] {
            let Ok(hash) = record.hash() else {
                walk.stop = Stop::Mismatch(key);
                break 'chain;
            };
            if record.prev != walk.end.hash {
                walk.stop = Stop::Mismatch(key);
                break 'chain;
            }
            reached.insert(key);
            walk.end = Checkpoint::new(record.position, hash);
            walk.records.push(record.clone());
            if branches.contains_key(&walk.end) {
                continue 'chain;
            }
        }
    }
    walk.unreached = segments
        .keys()
        .filter(|k| !reached.contains(k))
        .copied()
        .collect();
    walk
}

fn gap_or_end(
    firsts: Option<&BTreeMap<u64, SegmentKey>>,
    generation: Generation,
    next: u64,
) -> Stop {
    if firsts.is_some_and(|f| f.range(next..).next().is_some()) {
        Stop::Gap(Position::new(generation, next))
    } else {
        Stop::End
    }
}

fn choose(candidates: &[Branch]) -> (Generation, bool) {
    let naming_all = candidates.iter().filter(|c| {
        candidates
            .iter()
            .all(|o| o.generation == c.generation || c.orphaned.contains(&o.generation))
    });
    let named: Vec<&Branch> = naming_all.collect();
    if let [only] = named.as_slice() {
        return (only.generation, true);
    }
    let latest = candidates
        .iter()
        .max_by_key(|c| (c.time, c.generation))
        .map_or(Generation::new(0), |c| c.generation);
    (latest, candidates.len() == 1)
}
