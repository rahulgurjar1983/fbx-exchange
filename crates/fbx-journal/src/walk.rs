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
    /// The segment holding the next position overlaps another segment of its generation,
    /// which a correct writer never makes: an integrity breach.
    Overlap(SegmentKey, SegmentKey),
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
    /// Segments the walk left part way, because a recovery branched inside them: each with the
    /// last sequence number on the chain. The records after it are off the chain.
    pub partial: Vec<(SegmentKey, u64)>,
    /// Several recoveries branched at one point and none named all the others as orphaned, so
    /// the latest by its record's time was taken. An integrity breach to page on.
    pub ambiguous: bool,
}

struct Branch {
    generation: Generation,
    time: UtcMicros,
    orphaned: BTreeSet<Generation>,
}

struct Store<'a> {
    segments: &'a BTreeMap<SegmentKey, Vec<u8>>,
    parsed: HashMap<SegmentKey, Option<Vec<Record>>>,
    by_generation: BTreeMap<Generation, BTreeMap<u64, SegmentKey>>,
}

impl<'a> Store<'a> {
    fn new(segments: &'a BTreeMap<SegmentKey, Vec<u8>>) -> Self {
        let mut by_generation: BTreeMap<Generation, BTreeMap<u64, SegmentKey>> = BTreeMap::new();
        for key in segments.keys() {
            by_generation
                .entry(key.generation())
                .or_default()
                .insert(key.first(), *key);
        }
        Self {
            segments,
            parsed: HashMap::new(),
            by_generation,
        }
    }

    fn read(&mut self, key: SegmentKey) -> Option<Vec<Record>> {
        let segments = self.segments;
        self.parsed
            .entry(key)
            .or_insert_with(|| {
                segments
                    .get(&key)
                    .and_then(|bytes| Segment::parse(&key, bytes).ok())
            })
            .clone()
    }

    fn keys_by_generation(&self) -> Vec<Vec<SegmentKey>> {
        self.by_generation
            .values()
            .map(|f| f.values().copied().collect())
            .collect()
    }

    fn overlaps(&mut self) -> HashMap<SegmentKey, (SegmentKey, SegmentKey)> {
        let mut overlaps = HashMap::new();
        for keys in self.keys_by_generation() {
            let mut before: Option<(SegmentKey, u64)> = None;
            for key in keys {
                if let Some((earlier, last)) = before
                    && key.first() <= last
                {
                    overlaps.insert(earlier, (earlier, key));
                    overlaps.insert(key, (earlier, key));
                }
                let end = self
                    .read(key)
                    .and_then(|r| r.last().map(|l| l.position.seq()));
                if let Some(end) = end
                    && before.is_none_or(|(_, last)| end > last)
                {
                    before = Some((key, end));
                }
            }
        }
        overlaps
    }

    fn branches(&mut self) -> HashMap<Checkpoint, Vec<Branch>> {
        let mut branches: HashMap<Checkpoint, Vec<Branch>> = HashMap::new();
        for keys in self.keys_by_generation() {
            let Some(key) = keys.first() else {
                continue;
            };
            let Some(first) = self.read(*key).and_then(|r| r.into_iter().next()) else {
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
        branches
    }
}

fn starts_wrongly(record: &Record, end: Checkpoint) -> bool {
    let launch_due = end.position.seq() == 0;
    match &record.body {
        Body::Launch { .. } => !launch_due,
        Body::RegionLossRecovery { parent, .. } => {
            *parent != end || record.position.generation() == end.position.generation()
        }
        _ => launch_due,
    }
}

/// Walks the active chain from `from` through `segments`, keyed as stored.
///
/// It reads records in sequence order. At a position where a later generation's recovery
/// record names it as parent with the matching hash, the walk moves to that generation; when
/// several do, it takes the one whose recovery record names every other's generation as
/// orphaned. It ends at the first missing, failing or overlapping segment.
#[must_use]
pub fn walk(segments: &BTreeMap<SegmentKey, Vec<u8>>, from: Checkpoint) -> Walk {
    let mut store = Store::new(segments);
    let overlaps = store.overlaps();
    let branches = store.branches();
    let mut walk = Walk {
        records: Vec::new(),
        end: from,
        stop: Stop::End,
        unreached: Vec::new(),
        partial: Vec::new(),
        ambiguous: false,
    };
    let mut reached: BTreeMap<SegmentKey, (u64, u64)> = BTreeMap::new();
    let mut generation = from.position.generation();
    if let Some(key) = store
        .by_generation
        .get(&generation)
        .and_then(|f| f.range(..=from.position.seq()).next_back())
        .map(|(_, k)| *k)
        && let Some(last) = store
            .read(key)
            .and_then(|r| r.last().map(|l| l.position.seq()))
        && last >= from.position.seq()
    {
        reached.insert(key, (from.position.seq(), last));
    }
    'chain: loop {
        if let Some(candidates) = branches.get(&walk.end) {
            let (chosen, clear) = choose(candidates);
            generation = chosen;
            walk.ambiguous |= !clear;
        }
        let Some(next) = walk.end.position.seq().checked_add(1) else {
            break;
        };
        let firsts = store.by_generation.get(&generation);
        let Some(key) = firsts
            .and_then(|f| f.range(..=next).next_back())
            .map(|(_, k)| *k)
        else {
            walk.stop = gap_or_end(firsts, generation, next);
            break;
        };
        if let Some((a, b)) = overlaps.get(&key) {
            walk.stop = Stop::Overlap(*a, *b);
            break;
        }
        let Some(records) = store.read(key) else {
            walk.stop = Stop::Mismatch(key);
            break;
        };
        let last_in_segment = records.last().map_or(0, |r| r.position.seq());
        let Some(start) = records.iter().position(|r| r.position.seq() == next) else {
            walk.stop = gap_or_end(store.by_generation.get(&generation), generation, next);
            break;
        };
        for record in &records[start..] {
            let hash = record.hash().ok();
            let Some(hash) =
                hash.filter(|_| record.prev == walk.end.hash && !starts_wrongly(record, walk.end))
            else {
                walk.stop = Stop::Mismatch(key);
                break 'chain;
            };
            reached.insert(key, (record.position.seq(), last_in_segment));
            walk.end = Checkpoint::new(record.position, hash);
            walk.records.push(record.clone());
            if branches.contains_key(&walk.end) {
                continue 'chain;
            }
        }
    }
    let behind: BTreeSet<SegmentKey> = segments
        .keys()
        .filter(|k| k.generation() == from.position.generation())
        .filter(|k| {
            store
                .read(**k)
                .and_then(|r| r.last().map(|l| l.position.seq()))
                .is_some_and(|last| last <= from.position.seq())
        })
        .copied()
        .collect();
    walk.unreached = segments
        .keys()
        .filter(|k| !reached.contains_key(k) && !behind.contains(k))
        .copied()
        .collect();
    walk.partial = reached
        .into_iter()
        .filter(|(_, (at, last))| at < last)
        .map(|(key, (at, _))| (key, at))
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
