use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::hash::Checkpoint;
use crate::kinds::{SNAPSHOT_FORMAT_2, SNAPSHOT_FORMAT_5};
use crate::position::{Generation, Position, UtcMicros};
use crate::record::{Body, Record, RecordFormat};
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
    /// A recovery of this generation names the walk's position as its parent, but no whole,
    /// sound segment ends there, so the branch cannot be the recovery point it claims: an
    /// integrity breach.
    BadBranch(Generation),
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
    /// The segments the walk read records from, in key order. From a walk that starts before
    /// launch, this is the manifest of active-chain objects.
    pub active: Vec<SegmentKey>,
    /// Segments no record of the walk came from, in key order. Only a walk that starts before
    /// launch makes these the orphans; a walk from a later checkpoint lists the segments before
    /// it too.
    pub unreached: Vec<SegmentKey>,
    /// Several recoveries branched at one point and none named all the others as orphaned, so
    /// the latest by its record's time was taken. An integrity breach to page on.
    pub ambiguous: bool,
    /// The latest snapshot encoding the walk accepted, or the one it started with; once it
    /// holds 5 an encoding-4 record is refused (spec 001zz section 5, S2).
    pub snapshot: Option<u32>,
}

struct Branch {
    generation: Generation,
    time: UtcMicros,
    orphaned: BTreeSet<Generation>,
    sound: Result<(), Stop>,
}

struct Store<'a> {
    segments: &'a BTreeMap<SegmentKey, Vec<u8>>,
    parsed: HashMap<SegmentKey, Option<Vec<Record>>>,
    first_unreadable: BTreeMap<Generation, SegmentKey>,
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
            first_unreadable: BTreeMap::new(),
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
                match end {
                    Some(end) if before.is_none_or(|(_, last)| end > last) => {
                        before = Some((key, end));
                    }
                    Some(_) => {}
                    None => {
                        self.first_unreadable.entry(key.generation()).or_insert(key);
                    }
                }
            }
        }
        overlaps
    }

    fn branches(
        &mut self,
        overlaps: &HashMap<SegmentKey, (SegmentKey, SegmentKey)>,
        trusted: Checkpoint,
    ) -> HashMap<Checkpoint, Vec<Branch>> {
        let mut branches: HashMap<Checkpoint, Vec<Branch>> = HashMap::new();
        for keys in self.keys_by_generation() {
            let Some(key) = keys.first() else {
                continue;
            };
            let (first, intact) = self.first_record(*key);
            let Some(first) = first else {
                continue;
            };
            let start = match &first.body {
                Body::RegionLossRecovery { parent, orphaned } => Some((
                    *parent,
                    orphaned
                        .iter()
                        .map(|k| k.generation())
                        .collect::<BTreeSet<_>>(),
                )),
                Body::FormatUpgrade { parent, .. }
                | Body::OptionsUpgrade { parent, .. }
                | Body::SpotUpgrade { parent } => Some((*parent, BTreeSet::new())),
                Body::Launch { .. }
                | Body::Option(_)
                | Body::EthSpot(_)
                | Body::BookListed
                | Body::Custody(_)
                | Body::CustodyBalance(_)
                | Body::SegmentConfirmed { .. }
                | Body::ClockSample { .. }
                | Body::Seal { .. }
                | Body::SealSkipped { .. }
                | Body::AccountOpened
                | Body::FaucetCredit { .. }
                | Body::OrderAccepted { .. }
                | Body::OrderRejected { .. }
                | Body::OrderCancelled { .. }
                | Body::OrderModified { .. }
                | Body::OrderReplaced { .. }
                | Body::CancelAll { .. }
                | Body::Balance { .. }
                | Body::OrderExpired { .. }
                | Body::FeeReleased { .. }
                | Body::RequestQueued { .. }
                | Body::RequestRefused { .. }
                | Body::Outcome { .. }
                | Body::Fill { .. }
                | Body::Rotation { .. }
                | Body::Snapshot { .. } => None,
            };
            if let Some((parent, orphaned)) = start {
                let parent = &parent;
                let follows = parent.position.seq().checked_add(1) == Some(first.position.seq());
                if follows && first.prev == parent.hash {
                    let generation = first.position.generation();
                    let sound = if intact {
                        self.may_branch_at(*parent, generation, trusted, overlaps)
                    } else {
                        Err(Stop::Mismatch(*key))
                    };
                    branches.entry(*parent).or_default().push(Branch {
                        generation,
                        time: first.time,
                        orphaned,
                        sound,
                    });
                }
            }
        }
        branches
    }
}

impl Store<'_> {
    fn may_branch_at(
        &mut self,
        point: Checkpoint,
        child: Generation,
        trusted: Checkpoint,
        overlaps: &HashMap<SegmentKey, (SegmentKey, SegmentKey)>,
    ) -> Result<(), Stop> {
        let earlier: Vec<SegmentKey> = self
            .by_generation
            .get(&point.position.generation())
            .map(|f| {
                f.range(..=point.position.seq())
                    .rev()
                    .map(|(_, k)| *k)
                    .collect()
            })
            .unwrap_or_default();
        let mut covered = false;
        for key in earlier {
            let Some(last) = self.read(key).and_then(|r| r.last().cloned()) else {
                return Err(Stop::Mismatch(key));
            };
            if last.position.seq() >= point.position.seq() {
                covered = true;
                let ends_here =
                    last.position == point.position && last.hash().ok() == Some(point.hash);
                if !ends_here || overlaps.contains_key(&key) {
                    return Err(Stop::BadBranch(child));
                }
            }
        }
        if covered || point == trusted {
            Ok(())
        } else {
            Err(Stop::BadBranch(child))
        }
    }

    fn unreadable_at_or_before(&self, generation: Generation, seq: u64) -> Option<SegmentKey> {
        self.first_unreadable
            .get(&generation)
            .copied()
            .filter(|key| key.first() <= seq)
    }

    fn first_record(&mut self, key: SegmentKey) -> (Option<Record>, bool) {
        if let Some(records) = self.read(key) {
            return (records.into_iter().next(), true);
        }
        let first = self
            .segments
            .get(&key)
            .and_then(|bytes| bytes.split(|b| *b == b'\n').next())
            .and_then(|line| std::str::from_utf8(line).ok())
            .and_then(|line| Record::parse_line(line).ok());
        (first, false)
    }
}

/// The rails a generation's first record sets: a launch's or an upgrade's, none under record
/// format 1. A recovery keeps its parent's, so it sets none of its own.
fn rails_set_by(record: &Record) -> Option<Vec<String>> {
    match &record.body {
        Body::Launch { custody, .. } => Some(
            custody
                .iter()
                .flat_map(|c| c.rails().iter().map(|r| r.id.clone()))
                .collect(),
        ),
        Body::FormatUpgrade { custody, .. } => {
            Some(custody.rails().iter().map(|r| r.id.clone()).collect())
        }
        Body::Option(_)
        | Body::EthSpot(_)
        | Body::BookListed
        | Body::Custody(_)
        | Body::CustodyBalance(_)
        | Body::SegmentConfirmed { .. }
        | Body::ClockSample { .. }
        | Body::Seal { .. }
        | Body::SealSkipped { .. }
        | Body::RegionLossRecovery { .. }
        | Body::OptionsUpgrade { .. }
        | Body::SpotUpgrade { .. }
        | Body::AccountOpened
        | Body::FaucetCredit { .. }
        | Body::OrderAccepted { .. }
        | Body::OrderRejected { .. }
        | Body::OrderCancelled { .. }
        | Body::OrderModified { .. }
        | Body::OrderReplaced { .. }
        | Body::CancelAll { .. }
        | Body::Balance { .. }
        | Body::OrderExpired { .. }
        | Body::FeeReleased { .. }
        | Body::RequestQueued { .. }
        | Body::RequestRefused { .. }
        | Body::Outcome { .. }
        | Body::Fill { .. }
        | Body::Rotation { .. }
        | Body::Snapshot { .. } => None,
    }
}

/// Whether every rail a record names is one of its generation's (record format 2, section
/// 4). Rails not yet known, on a walk that starts inside a generation whose first record the
/// store lacks, hold nothing back; the replay that knows them checks.
fn on_its_rails(record: &Record, rails: Option<&[String]>) -> bool {
    rails.is_none_or(|known| {
        record
            .body
            .rails()
            .iter()
            .all(|r| known.iter().any(|k| k == r))
    })
}

/// Whether `record` may come next after `end`: it chains from it, starts a generation only where
/// one may start, carries its generation's format and names only its generation's rails.
fn follows(
    record: &Record,
    end: Checkpoint,
    format: Option<RecordFormat>,
    rails: Option<&[String]>,
    snapshot: Option<u32>,
) -> bool {
    record.prev == end.hash
        && !starts_wrongly(record, end)
        && in_format(record, format)
        && (!matches!(
            record.body,
            Body::OptionsUpgrade { .. } | Body::SpotUpgrade { .. } | Body::EthSpot(_)
        ) || rails.is_none_or(<[_]>::is_empty))
        && on_its_rails(record, rails)
        && !older_encoding_after_switch(record, snapshot)
}

/// Whether `record` names an encoding older than one the walk already accepted: once a chain
/// holds an encoding-5 record, an encoding-4 one is refused (spec 001zz section 5, S2).
fn older_encoding_after_switch(record: &Record, snapshot: Option<u32>) -> bool {
    matches!(
        &record.body,
        Body::Snapshot { format, .. }
            if snapshot == Some(SNAPSHOT_FORMAT_5) && *format == SNAPSHOT_FORMAT_2
    )
}

fn in_format(record: &Record, format: Option<RecordFormat>) -> bool {
    match &record.body {
        Body::Launch { .. } => true,
        Body::FormatUpgrade { .. } => format == Some(RecordFormat::One),
        Body::OptionsUpgrade { .. } | Body::SpotUpgrade { .. } => format == Some(RecordFormat::Two),
        Body::Option(_)
        | Body::EthSpot(_)
        | Body::BookListed
        | Body::Custody(_)
        | Body::CustodyBalance(_)
        | Body::SegmentConfirmed { .. }
        | Body::ClockSample { .. }
        | Body::Seal { .. }
        | Body::SealSkipped { .. }
        | Body::RegionLossRecovery { .. }
        | Body::AccountOpened
        | Body::FaucetCredit { .. }
        | Body::OrderAccepted { .. }
        | Body::OrderRejected { .. }
        | Body::OrderCancelled { .. }
        | Body::OrderModified { .. }
        | Body::OrderReplaced { .. }
        | Body::CancelAll { .. }
        | Body::Balance { .. }
        | Body::OrderExpired { .. }
        | Body::FeeReleased { .. }
        | Body::RequestQueued { .. }
        | Body::RequestRefused { .. }
        | Body::Outcome { .. }
        | Body::Fill { .. }
        | Body::Rotation { .. }
        | Body::Snapshot { .. } => format.is_none_or(|f| f == record.format),
    }
}

impl Store<'_> {
    /// The rails of the generation holding `at`, from its first record, or its recovery
    /// parent's, as far back as the store holds them.
    fn rails_at(&mut self, at: Position) -> Option<Vec<String>> {
        if at.seq() == 0 {
            return None;
        }
        let mut generation = at.generation();
        for _ in 0..self.by_generation.len() {
            let key = self
                .by_generation
                .get(&generation)?
                .first_key_value()
                .map(|(_, k)| *k)?;
            let first = self.read(key)?.into_iter().next()?;
            if let Some(rails) = rails_set_by(&first) {
                return Some(rails);
            }
            let (Body::RegionLossRecovery { parent, .. }
            | Body::OptionsUpgrade { parent, .. }
            | Body::SpotUpgrade { parent }) = first.body
            else {
                return None;
            };
            generation = parent.position.generation();
        }
        None
    }

    fn format_at(&mut self, at: Position) -> Option<RecordFormat> {
        if at.seq() == 0 {
            return None;
        }
        let key = self
            .by_generation
            .get(&at.generation())?
            .range(..=at.seq())
            .next_back()
            .map(|(_, k)| *k)?;
        self.read(key)?
            .iter()
            .find(|r| r.position == at)
            .map(|r| r.format)
    }
}

fn starts_wrongly(record: &Record, end: Checkpoint) -> bool {
    let launch_due = end.position.seq() == 0;
    match &record.body {
        Body::Launch { .. } => !launch_due,
        Body::RegionLossRecovery { parent, .. }
        | Body::FormatUpgrade { parent, .. }
        | Body::OptionsUpgrade { parent, .. }
        | Body::SpotUpgrade { parent } => {
            *parent != end || record.position.generation() == end.position.generation()
        }
        Body::Option(_)
        | Body::EthSpot(_)
        | Body::BookListed
        | Body::Custody(_)
        | Body::CustodyBalance(_)
        | Body::SegmentConfirmed { .. }
        | Body::ClockSample { .. }
        | Body::Seal { .. }
        | Body::SealSkipped { .. }
        | Body::AccountOpened
        | Body::FaucetCredit { .. }
        | Body::OrderAccepted { .. }
        | Body::OrderRejected { .. }
        | Body::OrderCancelled { .. }
        | Body::OrderModified { .. }
        | Body::OrderReplaced { .. }
        | Body::CancelAll { .. }
        | Body::Balance { .. }
        | Body::OrderExpired { .. }
        | Body::FeeReleased { .. }
        | Body::RequestQueued { .. }
        | Body::RequestRefused { .. }
        | Body::Outcome { .. }
        | Body::Fill { .. }
        | Body::Rotation { .. }
        | Body::Snapshot { .. } => launch_due,
    }
}

/// Walks the active chain from `from` through `segments`, keyed as stored.
///
/// `snapshot` is the latest snapshot encoding the chain wrote before `from`, or `None` before
/// its first snapshot; the walk refuses an encoding older than it. A caller walking from before
/// launch passes `None`; one continuing a chain that may have switched must pass what it held.
/// For a caller that verifies one segment at a time, the segment holding `from` may be the only
/// one it still holds, so the state cannot be read from `segments`.
///
/// It reads records in sequence order. At a position where a later generation's recovery or
/// upgrade record names it as parent with the matching hash, the walk moves to that generation;
/// when several do, it takes the one whose first record names every other's generation as
/// orphaned. Every record of a generation carries its first record's format, and a recovery its
/// parent's; a record that does not ends the walk as a mismatch. It ends at the first missing,
/// failing or overlapping segment.
#[must_use]
pub fn walk(
    segments: &BTreeMap<SegmentKey, Vec<u8>>,
    from: Checkpoint,
    snapshot: Option<u32>,
) -> Walk {
    walk_with(segments, from, None, snapshot)
}

/// Walks as [`walk`] does from a checkpoint whose record is of `format`.
///
/// For a caller that trusts a checkpoint whose own segment may be missing: [`walk`] reads the
/// format from that record and, without it, cannot hold the first records after the checkpoint
/// to it.
#[must_use]
pub fn walk_from(
    segments: &BTreeMap<SegmentKey, Vec<u8>>,
    from: Checkpoint,
    format: RecordFormat,
    snapshot: Option<u32>,
) -> Walk {
    walk_with(segments, from, Some(format), snapshot)
}

#[expect(
    clippy::too_many_lines,
    reason = "the chain loop and its branch handling read as one piece"
)]
fn walk_with(
    segments: &BTreeMap<SegmentKey, Vec<u8>>,
    from: Checkpoint,
    known: Option<RecordFormat>,
    held: Option<u32>,
) -> Walk {
    let mut store = Store::new(segments);
    let overlaps = store.overlaps();
    let branches = store.branches(&overlaps, from);
    let mut walk = Walk {
        records: Vec::new(),
        end: from,
        stop: Stop::End,
        active: Vec::new(),
        unreached: Vec::new(),
        ambiguous: false,
        snapshot: held,
    };
    let mut reached: BTreeSet<SegmentKey> = BTreeSet::new();
    let mut generation = from.position.generation();
    let mut format = known.or_else(|| store.format_at(from.position));
    let mut rails = store.rails_at(from.position);
    let mut snapshot = held;
    let before: Vec<SegmentKey> = store
        .by_generation
        .get(&generation)
        .filter(|_| from.position.seq() > 0)
        .map(|f| f.range(..=from.position.seq()).map(|(_, k)| *k).collect())
        .unwrap_or_default();
    let start = before
        .into_iter()
        .filter(|k| {
            store
                .read(*k)
                .and_then(|r| r.last().map(|l| l.position.seq()))
                .is_some_and(|last| last >= from.position.seq())
        })
        .find_map(|k| overlaps.get(&k).copied());
    if let Some((a, b)) = start {
        walk.stop = Stop::Overlap(a, b);
    }
    'chain: while start.is_none() {
        if let Some(candidates) = branches.get(&walk.end) {
            let all: Vec<&Branch> = candidates.iter().collect();
            let (chosen, clear) = choose(&all);
            walk.ambiguous |= !clear;
            if let Some(Err(stop)) = candidates
                .iter()
                .find(|c| c.generation == chosen)
                .map(|c| c.sound.clone())
            {
                walk.stop = stop;
                break;
            }
            generation = chosen;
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
        if let Some(unreadable) = store.unreadable_at_or_before(generation, next) {
            walk.stop = Stop::Mismatch(unreadable);
            break;
        }
        let Some(records) = store.read(key) else {
            walk.stop = Stop::Mismatch(key);
            break;
        };
        let Some(start) = records.iter().position(|r| r.position.seq() == next) else {
            walk.stop = gap_or_end(store.by_generation.get(&generation), generation, next);
            break;
        };
        for record in &records[start..] {
            let hash = record.hash().ok();
            let Some(hash) =
                hash.filter(|_| follows(record, walk.end, format, rails.as_deref(), snapshot))
            else {
                walk.stop = Stop::Mismatch(key);
                break 'chain;
            };
            format = Some(record.format);
            rails = rails_set_by(record).or(rails);
            if let Body::Snapshot {
                format: encoding, ..
            } = &record.body
            {
                snapshot = Some(snapshot.map_or(*encoding, |seen| seen.max(*encoding)));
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
    walk.active = reached.into_iter().collect();
    walk.snapshot = snapshot;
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

fn choose(candidates: &[&Branch]) -> (Generation, bool) {
    let named: Vec<&&Branch> = candidates
        .iter()
        .filter(|c| {
            candidates
                .iter()
                .all(|o| o.generation == c.generation || c.orphaned.contains(&o.generation))
        })
        .collect();
    if let [only] = named.as_slice() {
        return (only.generation, true);
    }
    let latest = candidates
        .iter()
        .max_by_key(|c| (c.time, c.generation))
        .map_or(Generation::new(0), |c| c.generation);
    (latest, candidates.len() == 1)
}
