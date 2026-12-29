use super::{
    Body, Duration, MINUTE_SEALS, MarketClock, Record, RecordFormat, aligned_band_traders, connect,
    journal_records, market_clock, place_market_order,
};

#[tokio::test]
async fn two_orders_enter_the_first_batch_even_two_seconds_apart() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = aligned_band_traders(&s, &clock, &feed, RecordFormat::One).await;
    let admin = connect(&s.parts.journal_admin).await;
    let sealed = |records: &[Record]| {
        records
            .iter()
            .filter(|r| matches!(r.body, Body::Seal { .. } | Body::SealSkipped { .. }))
            .count()
    };
    let before = sealed(&journal_records(&admin).await);
    place_market_order(&s, &clock, &keys[0], 1, "buy", 10_100_000, 1).await;
    clock.advance(Duration::from_secs(2));
    place_market_order(&s, &clock, &keys[1], 2, "sell", 10_100_000, 1).await;
    let after = sealed(&journal_records(&admin).await);
    assert_eq!(
        after, before,
        "both orders are accepted before the next seal"
    );
}
