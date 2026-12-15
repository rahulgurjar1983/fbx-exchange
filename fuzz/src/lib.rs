//! Generated journals for the fuzz targets of plan 1zf: valid, correctly hashed chains built
//! with the crate's own writer, cut into segments as a writer stores them.

use std::collections::BTreeMap;

use arbitrary::{Arbitrary, Unstructured};
use fbx_core::engine::TimeInForce;
use fbx_core::{AccountId, Lots, Price, Side};
use fbx_journal::{
    Body, Chain, Checkpoint, Commitment, Generation, MAX_JSON_INT, Record, RecordHash, Segment,
    SegmentKey, SkipReason, UtcMicros,
};
use sha2::{Digest, Sha256};

/// The last microsecond a record time can name: 9999-12-31T23:59:59.999999Z.
pub const LAST_MICROS: u64 = 253_402_300_799_999_999;

/// [`MAX_JSON_INT`] as a signed number.
pub const MAX_JSON_I64: i64 = (1 << 53) - 1;

/// The most records one generated journal holds.
pub const MAX_RECORDS: usize = 24;

/// A number the format holds, drawn often from its edges: 0, 1, 2^53 - 1 and the latest time.
#[derive(Debug, Clone, Copy)]
pub struct N(pub u64);

const EDGES: [u64; 6] = [0, 1, 2, MAX_JSON_INT - 1, MAX_JSON_INT, LAST_MICROS];

impl<'a> Arbitrary<'a> for N {
    fn arbitrary(u: &mut Unstructured<'a>) -> arbitrary::Result<Self> {
        Ok(Self(match u8::arbitrary(u)? % 4 {
            0 => EDGES[usize::from(u8::arbitrary(u)?) % EDGES.len()],
            1 => u64::from(u8::arbitrary(u)?),
            _ => u64::arbitrary(u)?,
        }))
    }

    fn size_hint(_depth: usize) -> (usize, Option<usize>) {
        (1, Some(9))
    }
}

/// One step of a generated journal.
#[derive(Debug, Arbitrary)]
pub enum Step {
    /// A clock sample.
    Clock {
        /// Its offset.
        offset: i64,
        /// Its error.
        error: N,
    },
    /// A seal.
    Seal {
        /// Its scheduled time.
        scheduled: N,
        /// Its rule version.
        rule_version: u32,
        /// Its reference, if any.
        reference: Option<N>,
        /// Its commitment.
        commitment: [u8; 32],
    },
    /// A skipped seal.
    Skipped {
        /// Its scheduled time.
        scheduled: N,
        /// Its reason, by number.
        reason: u8,
    },
    /// An account opened.
    Opened,
    /// An order accepted.
    Accepted {
        /// The account's id for it.
        client_id: N,
        /// A buy, else a sell.
        buy: bool,
        /// Its price.
        price: N,
        /// Its size.
        lots: N,
        /// Immediate-or-cancel, else good till cancelled.
        ioc: bool,
        /// Its reference.
        reference: N,
    },
    /// An order cancelled.
    Cancelled {
        /// The order.
        order: N,
        /// The queued request, if any.
        queued_at: Option<N>,
    },
    /// An order expired.
    Expired {
        /// The order.
        order: N,
    },
    /// A fill.
    Fill {
        /// The order.
        order: N,
        /// Its lots.
        lots: N,
        /// Its price.
        price: N,
        /// Its fee.
        fee: N,
    },
    /// A rotation.
    Rotation {
        /// The new rotation number.
        number: N,
    },
    /// A snapshot record.
    Snapshot {
        /// The snapshot's digest.
        digest: [u8; 32],
        /// Its encoding, by number.
        format: u8,
    },
    /// The writer cuts a segment here.
    Cut,
    /// A region-loss recovery starts a new generation at the head.
    Recover {
        /// The new generation's id.
        generation: u128,
    },
}

/// What a generated journal is made of.
#[derive(Debug, Arbitrary)]
pub struct Plan {
    /// The first generation.
    pub generation: u128,
    /// The launch time.
    pub start: N,
    /// The launch's rule version.
    pub rule_version: u32,
    /// The steps after the launch, each with an account and a time step.
    pub steps: Vec<(Step, Option<u128>, u32)>,
}

/// A generated journal as stored.
#[derive(Debug)]
pub struct Journal {
    /// The first generation.
    pub first: Generation,
    /// Every record, in chain order.
    pub records: Vec<Record>,
    /// The stored segments and the records each holds.
    pub segments: BTreeMap<SegmentKey, (Vec<u8>, Vec<Record>)>,
    /// The last record's checkpoint.
    pub head: Checkpoint,
}

const fn json_int(n: N) -> u64 {
    n.0 % (MAX_JSON_INT + 1)
}

const fn time(n: N) -> u64 {
    n.0 % (LAST_MICROS + 1)
}

fn reason(n: u8) -> SkipReason {
    match n % 5 {
        0 => SkipReason::Clock,
        1 => SkipReason::Records,
        2 => SkipReason::Outcome,
        3 => SkipReason::Late,
        _ => SkipReason::Restart,
    }
}

fn body(step: &Step) -> Option<Body> {
    Some(match step {
        Step::Clock { offset, error } => Body::ClockSample {
            offset_ns: (*offset).clamp(-MAX_JSON_I64, MAX_JSON_I64),
            error_ns: json_int(*error),
        },
        Step::Seal {
            scheduled,
            rule_version,
            reference,
            commitment,
        } => Body::Seal {
            scheduled: UtcMicros::new(time(*scheduled)),
            rule_version: *rule_version,
            reference: reference.map(|r| Price::new(json_int(r))),
            commitment: Commitment::from_bytes(*commitment),
        },
        Step::Skipped {
            scheduled,
            reason: r,
        } => Body::SealSkipped {
            scheduled: UtcMicros::new(time(*scheduled)),
            reason: reason(*r),
        },
        Step::Opened => Body::AccountOpened,
        Step::Accepted {
            client_id,
            buy,
            price,
            lots,
            ioc,
            reference,
        } => Body::OrderAccepted {
            client_id: json_int(*client_id),
            side: if *buy { Side::Buy } else { Side::Sell },
            price: Price::new(json_int(*price)),
            lots: Lots::new(json_int(*lots)),
            tif: if *ioc {
                TimeInForce::ImmediateOrCancel
            } else {
                TimeInForce::GoodTillCancelled
            },
            reference: Some(Price::new(json_int(*reference))),
        },
        Step::Cancelled { order, queued_at } => Body::OrderCancelled {
            order: json_int(*order),
            queued_at: queued_at.map(json_int),
        },
        Step::Expired { order } => Body::OrderExpired {
            order: json_int(*order),
        },
        Step::Fill {
            order,
            lots,
            price,
            fee,
        } => Body::Fill {
            order: json_int(*order),
            lots: Lots::new(json_int(*lots)),
            price: Price::new(json_int(*price)),
            fee: json_int(*fee),
        },
        Step::Rotation { number } => Body::Rotation {
            number: json_int(*number),
        },
        Step::Snapshot { digest, format } => Body::Snapshot {
            covers: fbx_journal::Position::new(Generation::new(0), 0),
            digest: *digest,
            format: 1 + u32::from(*format % 3),
        },
        Step::Cut | Step::Recover { .. } => return None,
    })
}

fn cut(run: &mut Vec<Record>, segments: &mut BTreeMap<SegmentKey, (Vec<u8>, Vec<Record>)>) {
    if run.is_empty() {
        return;
    }
    let segment = Segment::cut(run).expect("the writer's own records cut into a segment");
    segments.insert(
        segment.key(),
        (segment.bytes().to_vec(), std::mem::take(run)),
    );
}

impl Plan {
    /// Writes the journal the plan describes with the crate's own writer.
    ///
    /// # Panics
    ///
    /// When the writer refuses a record the plan keeps inside the record format's ranges: a
    /// finding.
    #[must_use]
    pub fn write(&self) -> Journal {
        let first = Generation::new(self.generation);
        let mut now = time(self.start);
        let (mut chain, launch) = Chain::launch(first, UtcMicros::new(now), self.rule_version)
            .expect("a launch in range is written");
        let mut generations = vec![first];
        let mut records = vec![launch.clone()];
        let mut run = vec![launch];
        let mut segments = BTreeMap::new();
        for (step, account, delta) in &self.steps {
            if records.len() >= MAX_RECORDS {
                break;
            }
            now = now.saturating_add(u64::from(*delta)).min(LAST_MICROS);
            let at = UtcMicros::new(now);
            match step {
                Step::Cut => cut(&mut run, &mut segments),
                Step::Recover { generation } => {
                    let mut id = *generation;
                    while generations.contains(&Generation::new(id)) {
                        id = id.wrapping_add(1);
                    }
                    cut(&mut run, &mut segments);
                    let (next, record) = Chain::recover(
                        Generation::new(id),
                        chain.head(),
                        chain.format(),
                        Vec::new(),
                        at,
                        chain.snapshot_encoding(),
                    )
                    .expect("a recovery at the head is written");
                    generations.push(Generation::new(id));
                    chain = next;
                    records.push(record.clone());
                    run.push(record);
                }
                other => {
                    let mut body = body(other).expect("a record step");
                    if let Body::Snapshot { covers, .. } = &mut body {
                        *covers = chain.head().position;
                    }
                    let account = match body {
                        Body::Seal { .. }
                        | Body::SealSkipped { .. }
                        | Body::ClockSample { .. }
                        | Body::Snapshot { .. } => None,
                        _ => account.map(AccountId::new),
                    };
                    let record = chain
                        .append(at, account, body)
                        .expect("a record inside the format's ranges is written");
                    records.push(record.clone());
                    run.push(record);
                }
            }
        }
        cut(&mut run, &mut segments);
        let head = chain.head();
        Journal {
            first,
            records,
            segments,
            head,
        }
    }
}

/// The SHA-256 of a line, as a record hash.
#[must_use]
pub fn line_hash(line: &[u8]) -> RecordHash {
    RecordHash::from_bytes(Sha256::digest(line).into())
}

/// A plan from a fixed stream of bytes: the SHA-256 chain of `seed`.
///
/// # Errors
///
/// When the bytes run out before a plan is read.
pub fn plan_from_seed(seed: u64, len: usize) -> arbitrary::Result<(Plan, Vec<u8>)> {
    let bytes = seed_bytes(seed, len);
    let plan = Plan::arbitrary_take_rest(Unstructured::new(&bytes))?;
    Ok((plan, bytes))
}

/// `len` bytes of the SHA-256 chain of `seed`.
#[must_use]
pub fn seed_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut block: [u8; 32] = Sha256::digest(seed.to_be_bytes()).into();
    while out.len() < len {
        out.extend_from_slice(&block);
        block = Sha256::digest(block).into();
    }
    out.truncate(len);
    out
}
