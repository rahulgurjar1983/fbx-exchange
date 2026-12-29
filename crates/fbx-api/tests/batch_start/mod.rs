use super::{
    Body, Duration, MINUTE_SEALS, MarketClock, RecordFormat, band_traders, connect,
    journal_records, market_clock, place_market_order,
};

#[tokio::test]
async fn two_orders_enter_the_first_batch_even_two_seconds_apart() {
    let MarketClock { s, clock, .. } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let keys = band_traders(&s, &clock, RecordFormat::One).await;
    place_market_order(&s, &clock, &keys[0], 1, "buy", 10_100_000, 1).await;
    clock.advance(Duration::from_secs(2));
    place_market_order(&s, &clock, &keys[1], 2, "sell", 10_100_000, 1).await;

    let admin = connect(&s.parts.journal_admin).await;
    let seals = journal_records(&admin)
        .await
        .into_iter()
        .filter(|r| matches!(r.body, Body::Seal { .. } | Body::SealSkipped { .. }))
        .count();
    assert_eq!(seals, 0, "both orders are accepted before the first seal");
}
