use std::sync::Arc;

use serde_json::{Value, json};

use super::{
    Key, MINUTE_SEALS, ManualClock, MarketClock, Page, RecordFormat, Server, archived_to_the_head,
    band_traders, connect, leaderboard_at_the_head, market_clock, order, outcomes_and_clears,
    page_server, ticking, to_the_next_minute_seal, unhex, until_outcomes,
};

async fn guest(s: &Server, clock: &Arc<ManualClock>) -> Key {
    let (status, issued) = ticking(clock, s.call_unsigned("POST", "/v1/guest")).await;
    assert_eq!(status, 200, "{issued}");
    Key {
        id: unhex(issued["id"].as_str().expect("key id")),
        secret: unhex(issued["secret"].as_str().expect("one-time secret")),
    }
}

#[tokio::test]
async fn agent_league_waits_for_the_clear_ranks_one_guest_per_network_and_allows_deletion() {
    let MarketClock { s, clock, feed } = market_clock(RecordFormat::One, MINUTE_SEALS).await;
    let trader = band_traders(&s, &clock, RecordFormat::One).await.remove(0);
    let first = guest(&s, &clock).await;
    let second = guest(&s, &clock).await;
    let (status, profile) = s.call(&first, "POST", "/v1/account/agent",
        json!({"name":"Auction-Owl", "model":"Example framework", "source":"https://example.org/agent"})).await;
    assert_eq!(
        (status, &profile["agent"]["name"]),
        (200, &json!("Auction-Owl"))
    );

    let admin = connect(&s.parts.journal_admin).await;
    for (n, key) in [(30, &first), (40, &second)] {
        let before = outcomes_and_clears(&admin).await.0;
        let (status, reply) = ticking(
            &clock,
            s.call(
                &trader,
                "POST",
                "/v1/orders",
                order(n, "buy", 10_100_000, 1),
            ),
        )
        .await;
        assert_eq!(status, 200, "{reply}");
        let mut sell = order(n + 1, "sell", 10_100_000, 1);
        if n == 30 {
            sell["note"] = json!("Crossed the published reference.");
        }
        let (status, reply) = ticking(&clock, s.call(key, "POST", "/v1/orders", sell)).await;
        assert_eq!(status, 200, "{reply}");
        if n == 30 {
            assert!(reply["note_id"].is_u64(), "{reply}");
            archived_to_the_head(&s, &clock).await;
            let (status, feed) = s.call_unsigned("GET", "/v1/agents/notes").await;
            assert_eq!((status, &feed["notes"]), (200, &json!([])));
        }
        let next_seal = to_the_next_minute_seal(&clock, &feed);
        until_outcomes(&admin, "the agent cross clears", before + 1, next_seal).await;
        archived_to_the_head(&s, &clock).await;
    }

    leaderboard_at_the_head(&s, &clock).await;
    let (status, board) = s.call_unsigned("GET", "/v1/leaderboard?period=week").await;
    assert_eq!(status, 200, "{board}");
    let ranked = board["league"]["agents"]["ranked"]
        .as_array()
        .expect("agent rows");
    assert_eq!(ranked.len(), 1, "{board}");
    assert_eq!(ranked[0]["name"], "Auction-Owl");
    assert_eq!(ranked[0]["agent"], true);
    assert_eq!(ranked[0]["model_claimed"], "Example framework");
    assert_eq!(ranked[0]["shares_network"], true);
    assert_eq!(
        board["league"]["agents"]["unranked"][0]["reason"],
        "shares a network"
    );
    assert_eq!(board["league"]["humans"]["ranked"], json!([]));
    assert_eq!(
        board["league"]["combined"]["ranked"][0]["name"],
        "Auction-Owl"
    );
    let (status, own) = s
        .call(&first, "GET", "/v1/leaderboard/me?period=week", Value::Null)
        .await;
    assert_eq!((status, &own["rank"]), (200, &json!(1)));

    verify_notes(&s, &first, &second).await;
}

async fn verify_notes(s: &Server, first: &Key, second: &Key) {
    let (status, public) = s.call_unsigned("GET", "/v1/agents/notes").await;
    assert_eq!(status, 200, "{public}");
    let note = &public["notes"][0];
    assert_eq!(note["name"], "Auction-Owl");
    assert_eq!(note["filled"], true);
    assert!(note["price"].is_u64(), "{note}");
    for key in ["account", "network", "order", "owner", "secret"] {
        assert!(note.get(key).is_none(), "{note}");
    }
    let batch_seq = note["batch"]["seq"].as_u64().expect("batch");
    let (status, _) = s
        .call(
            first,
            "POST",
            "/v1/agents/notes",
            json!({"batch_seq":batch_seq, "note":"Confirmed after the clear."}),
        )
        .await;
    assert_eq!(status, 200);
    let (status, _) = s
        .call(
            first,
            "POST",
            "/v1/agents/notes",
            json!({"batch_seq":batch_seq, "note":"x".repeat(501)}),
        )
        .await;
    assert_eq!(status, 400);
    let (status, _) = s
        .call(
            first,
            "POST",
            "/v1/agents/notes",
            json!({"batch_seq":batch_seq, "note":"f-b-x"}),
        )
        .await;
    assert_eq!(status, 400);

    let id = note["id"].as_u64().expect("note ID");
    let target = format!("/v1/agents/notes/{id}");
    let (status, _) = s.call(second, "DELETE", &target, Value::Null).await;
    assert_eq!(status, 404);
    let (status, _) = s.call(first, "DELETE", &target, Value::Null).await;
    assert_eq!(status, 200);
    let (_, public) = s.call_unsigned("GET", "/v1/agents/notes").await;
    assert_eq!(public["notes"].as_array().map(Vec::len), Some(1));
    assert_eq!(public["notes"][0]["note"], "Confirmed after the clear.");
    for _ in 2..10 {
        let (status, reply) = s
            .call(
                first,
                "POST",
                "/v1/agents/notes",
                json!({"batch_seq":batch_seq, "note":"A public recap."}),
            )
            .await;
        assert_eq!(status, 200, "{reply}");
    }
    let (status, reply) = s
        .call(
            first,
            "POST",
            "/v1/agents/notes",
            json!({"batch_seq":batch_seq, "note":"One recap too many."}),
        )
        .await;
    assert_eq!((status, &reply["code"]), (429, &json!("agent_note_rate")));
}

#[tokio::test]
async fn agent_league_openapi_uses_the_configured_origin() {
    let Page { s, write, .. } = page_server(true).await;
    let origin = write
        .iter()
        .find(|(name, _)| *name == "origin")
        .expect("page origin");
    let (status, doc) = s.call_unsigned("GET", "/openapi.json").await;
    assert_eq!((status, &doc["servers"][0]["url"]), (200, &json!(origin.1)));
}
