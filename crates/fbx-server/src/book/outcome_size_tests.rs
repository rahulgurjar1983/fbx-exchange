use fbx_core::{Lots, Order, Price};
use fbx_journal::{Body, Chain, Generation, Record, RecordedOutcome, Segment, UtcMicros};

const TIME: UtcMicros = UtcMicros::new(1_793_836_800_000_000);
const PRICE_TOP: u64 = fbx_journal::MAX_JSON_INT;
const WIDEST_CLOCK_ERROR: u64 = fbx_journal::MAX_JSON_INT;
const MARGIN: usize = 8;

/// An outcome record whose curves hold `points` points, each as wide as the book limit allows:
/// a price of 16 digits, and totals at the most `BOOK_OPEN_MAX` orders of the largest size can
/// make.
fn widest_outcome(points: usize) -> Record {
    let (mut chain, _) = Chain::launch(Generation::new(1), TIME, 1).expect("launch");
    let listed = chain.append(TIME, None, Body::BookListed).expect("listing");
    let total = Lots::new(
        u64::try_from(fbx_budget::BOOK_OPEN_MAX)
            .expect("a count")
            .checked_mul(Order::MAX_LOTS.get())
            .expect("the largest total"),
    );
    let curves = (0..points)
        .rev()
        .map(|back| {
            let back = u64::try_from(back).expect("a count");
            (
                Price::new(PRICE_TOP.checked_sub(back).expect("a price")),
                total,
                total,
            )
        })
        .collect();
    chain
        .append(
            TIME,
            None,
            Body::Outcome {
                batch: listed.position,
                outcome: RecordedOutcome::NoTrade,
                curves,
                clock_error_ns: WIDEST_CLOCK_ERROR,
            },
        )
        .expect("an outcome")
}

fn segment_bytes(record: &Record) -> usize {
    Segment::cut(std::slice::from_ref(record))
        .expect("a segment of one record")
        .bytes()
        .len()
}

#[test]
fn the_widest_outcome_the_book_limit_admits_fits_a_segment_with_margin() {
    let bytes = segment_bytes(&widest_outcome(fbx_budget::BOOK_OPEN_MAX));
    assert!(
        bytes * MARGIN <= fbx_budget::SEGMENT_BODY_MAX,
        "{bytes} bytes at the book limit of {} open orders, a segment holds {}",
        fbx_budget::BOOK_OPEN_MAX,
        fbx_budget::SEGMENT_BODY_MAX
    );
}

#[test]
fn an_outcome_of_a_book_many_times_the_limit_overflows_a_segment() {
    let bytes = segment_bytes(&widest_outcome(fbx_budget::BOOK_OPEN_MAX * (MARGIN + 1)));
    assert!(
        bytes > fbx_budget::SEGMENT_BODY_MAX,
        "{bytes} bytes fit a segment of {}",
        fbx_budget::SEGMENT_BODY_MAX
    );
}
