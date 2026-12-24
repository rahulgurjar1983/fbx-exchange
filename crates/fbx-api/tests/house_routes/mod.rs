use super::*;
use crate::house_journey::{
    self as hj, Custody, HOLDER, HOUSE, Ids, MAX_FEE, REHEARSAL, SEAT_B, SEAT_B_KEY, SWEEP_GAS,
    TOKEN,
};

/// After every record of the rehearsal journal (2026-11-21T03:00Z).
const AT: u64 = 1_795_230_000_000_000;
const USDT: &str = "USDT/ethereum-sepolia";
const ETH: &str = "ETH/ethereum-sepolia";
const BTC: &str = "BTC/bitcoin-testnet4";
const SEAT_A: &str = "0x70997970c51812dc3a010c7d01b50e0d17dc79c8";
const A001: AccountId = AccountId::new(0xa001);
const A002: AccountId = AccountId::new(0xa002);
const ETH_HOUSE: &str = "ff010000000000000000000000455448";
const OTHER_HOLDER: &str = "00000000000000000000000000000009";

struct InProcess<'a> {
    s: &'a Server,
    clock: &'a Arc<ManualClock>,
}

impl Custody for InProcess<'_> {
    async fn call(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
        let router = if path.starts_with("/operator/") {
            fbx_api::internal::operator_api(self.s.app.service_handle())
        } else {
            fbx_api::internal::custody_api(self.s.app.service_handle())
        };
        ticking(self.clock, internal_call(router, method, path, body)).await
    }

    async fn line_at(&self, seq: u64) -> Value {
        let row = connect(&self.s.parts.journal_admin)
            .await
            .query_one(
                "SELECT line FROM journal WHERE seq = $1",
                &[&i64::try_from(seq).expect("a seq")],
            )
            .await
            .expect("the record");
        serde_json::from_str(row.get(0)).expect("json")
    }

    async fn head(&self) -> u64 {
        let head: i64 = connect(&self.s.parts.journal_admin)
            .await
            .query_one(hj::HEAD_SQL, &[])
            .await
            .expect("the head")
            .get(0);
        u64::try_from(head).expect("a head")
    }
}

/// A rehearsal journal served in process from its first `through` records, after `prepare` has
/// run on its writer, with a custody lease of [`LEASE`].
async fn rehearsal_with(
    through: usize,
    prepare: impl FnOnce(&mut Writer),
) -> (Server, Arc<ManualClock>) {
    let p = parts().await;
    let records = hj::records(REHEARSAL, through);
    let mut db = JournalDb::connect(&p.journal_url, "fixture", p.lease)
        .await
        .expect("the lease is free");
    db.append(&records).await.expect("the rehearsal journal");
    db.release()
        .await
        .expect("the fixture gives its lease back");
    until_the_writer_lease_is_free(&p).await;
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start_from_launch(
        db,
        p.store.clone(),
        records[0].position.generation(),
        UtcMicros::new(AT),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay from the launch");
    prepare(&mut writer);
    Box::pin(serve_rehearsal(p, writer)).await
}

async fn serve_rehearsal(p: Parts, writer: Writer) -> (Server, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::new(UtcMicros::new(AT), HEALTHY));
    let s = Box::pin(serve_writer_with_service(
        p,
        Arc::clone(&clock),
        config(),
        writer,
        BackupSource::Verifier("backup".to_owned()),
        ServiceConfig {
            seal_interval: fbx_budget::MAX_SEAL_INTERVAL,
            custody_lease: LEASE,
        },
    ))
    .await;
    archived_to_the_head(&s, &clock).await;
    (s, clock)
}

async fn rehearsal(through: usize) -> (Server, Arc<ManualClock>) {
    Box::pin(rehearsal_with(through, |_| {})).await
}

/// Restarts the served writer on the same journal: from its newest snapshot when `snapshot`,
/// which it writes first, else by replay from the launch.
async fn restarted(s: Server, snapshot: bool) -> (Server, Arc<ManualClock>) {
    let Server { app, parts, .. } = s;
    drop(app);
    release_the_writer_lease(&parts).await;
    let db = JournalDb::connect(&parts.journal_url, "restart", parts.lease)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(
        db,
        parts.store.clone(),
        Generation::new(0x5106),
        UtcMicros::new(AT),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a restart");
    if snapshot {
        writer
            .snapshot(UtcMicros::new(AT))
            .await
            .expect("a snapshot");
        archive_all(&mut writer).await;
        drop(writer);
        release_the_writer_lease(&parts).await;
        let db = JournalDb::connect(&parts.journal_url, "restore", parts.lease)
            .await
            .expect("the lease is free");
        writer = Writer::start(
            db,
            parts.store.clone(),
            Generation::new(0x5107),
            UtcMicros::new(AT),
            TEST_CLOCK_ERROR_NS,
        )
        .await
        .expect("a restore");
        assert!(
            writer.restored_from().is_some(),
            "the writer restored from its snapshot"
        );
    }
    Box::pin(serve_rehearsal(parts, writer)).await
}

async fn lease(c: &InProcess<'_>, holder: &str) -> i64 {
    let (status, answer) = c
        .call(
            "POST",
            "/internal/v1/lease",
            Some(&json!({"holder": holder})),
        )
        .await;
    assert_eq!(status, 200, "{answer}");
    answer["token"].as_i64().expect("a token")
}

/// Takes the custody lease as [`HOLDER`] at a token of at least 2, the vectors' fence, by a
/// takeover from another holder.
async fn lease_at_fence_2(c: &InProcess<'_>) -> i64 {
    let first = lease(c, OTHER_HOLDER).await;
    c.clock.advance(LEASE);
    let token = lease(c, HOLDER).await;
    assert!(token > first && token >= 2, "{token}");
    token
}

fn leased(mut body: Value, token: i64) -> Value {
    body["holder"] = json!(HOLDER);
    body["token"] = json!(token);
    body
}

/// Sends `body` to `path` after renewing [`HOLDER`]'s custody lease, so a long journey's
/// manual clock never outruns it.
async fn post(c: &InProcess<'_>, path: &str, body: &Value) -> (u16, Value) {
    if body["holder"] == json!(HOLDER) {
        let (status, lease) = c
            .call(
                "POST",
                "/internal/v1/lease",
                Some(&json!({"holder": HOLDER})),
            )
            .await;
        assert_eq!(status, 200, "the holder renews its lease: {lease}");
    }
    c.call("POST", path, Some(body)).await
}

async fn refused(c: &InProcess<'_>, path: &str, body: &Value, reason: &str) {
    let head = c.head().await;
    let (status, answer) = post(c, path, body).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("refused")),
        "{path}: {answer}"
    );
    assert!(
        answer["reason"]
            .as_str()
            .is_some_and(|r| r.contains(reason)),
        "{path}: refused for {reason:?}: {answer}"
    );
    assert_eq!(c.head().await, head, "{path}: a refusal writes nothing");
}

async fn taken(c: &InProcess<'_>, path: &str, body: &Value) -> Value {
    let (status, answer) = post(c, path, body).await;
    assert_eq!(
        (status, answer["first"].as_bool()),
        (200, Some(true)),
        "{path}: {answer}"
    );
    answer
}

/// The ETH house's newest journaled `available`.
async fn eth_house(c: &InProcess<'_>) -> i128 {
    let row = connect(&c.s.parts.journal_admin)
        .await
        .query_one(
            "SELECT line FROM journal WHERE kind = 'balance' AND line LIKE $1 ORDER BY seq DESC LIMIT 1",
            &[&format!("%\"account\":\"{ETH_HOUSE}\"%\"asset\":\"ETH\"%")],
        )
        .await
        .expect("an ETH house balance");
    let line: Value = serde_json::from_str(row.get(0)).expect("json");
    line["body"]["available"]
        .as_str()
        .expect("available")
        .parse()
        .expect("a number")
}

fn with(mut body: Value, field: &str, value: Value) -> Value {
    body[field] = value;
    body
}

fn gas(used: u128, price: u128) -> Value {
    json!({"effective_price": price.to_string(), "used": used.to_string()})
}

fn block(byte: u8, height: u64) -> Value {
    json!({"hash": format!("{byte:02x}").repeat(32), "height": height})
}

async fn served_index(c: &InProcess<'_>, rail: &str) -> Value {
    let (status, answer) = c
        .call(
            "GET",
            &format!("/internal/v1/address_requests?rail={rail}"),
            None,
        )
        .await;
    assert_eq!(status, 200, "{answer}");
    answer["index"].clone()
}

async fn pin(c: &InProcess<'_>) -> fbx_operator::Pin {
    let (status, identity) = c.call("GET", "/operator/v1/identity", None).await;
    assert_eq!(status, 200, "{identity}");
    fbx_operator::Pin::parse(&identity.to_string()).expect("a pin")
}

fn seat(
    pin: &fbx_operator::Pin,
    account: AccountId,
    rail: &str,
    address: &str,
    index: Option<&str>,
    nonce: u128,
) -> Value {
    let account = format!("{:032x}", account.get());
    let mut fields = vec![
        ("account", account.as_str()),
        ("rail", rail),
        ("address", address),
    ];
    fields.extend(index.map(|i| ("index", i)));
    hj::operator_body(pin, "deposit_address", &fields, nonce, &hj::operators())
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one journey: two seats queued, each signature plant, two calls at one index, the read again and the repeat"
)]
async fn a_stale_index_is_refused_and_read_again() {
    let (s, clock) = Box::pin(rehearsal_with(11, |w| {
        for (account, rail) in [(A001, BTC), (A001, USDT), (A002, USDT)] {
            w.request_address(account, rail).expect("a request");
        }
    }))
    .await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease(&c, HOLDER).await;
    let pin = pin(&c).await;
    assert_eq!(
        served_index(&c, USDT).await,
        json!(1),
        "the network's first seat index"
    );
    assert_eq!(
        served_index(&c, BTC).await,
        Value::Null,
        "a Bitcoin rail has no index"
    );
    let btc = leased(
        seat(
            &pin,
            A001,
            BTC,
            "tb1qgrpwwpudufy6ed46ysxcgcy6njtc4juk2htzrw",
            None,
            0x5101,
        ),
        token,
    );
    taken(&c, "/internal/v1/address", &btc).await;
    assert_eq!(
        served_index(&c, USDT).await,
        json!(1),
        "a Bitcoin seat takes no Ethereum index"
    );
    let stale_b = |nonce| leased(seat(&pin, A002, USDT, SEAT_B, Some("1"), nonce), token);
    let mut one = stale_b(0x5102);
    one["operators"] = json!([one["operators"][0].clone()]);
    let (status, answer) = post(&c, "/internal/v1/address", &one).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (400, Some("malformed")),
        "one signature: {answer}"
    );
    let stranger = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
    let keys = hj::operators();
    let account = format!("{:032x}", A002.get());
    let fields = [
        ("account", account.as_str()),
        ("rail", USDT),
        ("address", SEAT_B),
        ("index", "1"),
    ];
    let mixed = leased(
        hj::operator_body(
            &pin,
            "deposit_address",
            &fields,
            0x5103,
            &[keys[0].clone(), stranger],
        ),
        token,
    );
    refused(&c, "/internal/v1/address", &mixed, "signature").await;
    let for_a = with(
        stale_b(0x5104),
        "account",
        json!(format!("{:032x}", A001.get())),
    );
    refused(&c, "/internal/v1/address", &for_a, "signature").await;
    refused(&c, "/internal/v1/address", &stale_b(0x5101), "nonce").await;
    let a = leased(seat(&pin, A001, USDT, SEAT_A, Some("1"), 0x5105), token);
    let b = stale_b(0x5106);
    let ((status_a, answer_a), (status_b, answer_b)) = ticking(&clock, async {
        let custody = || fbx_api::internal::custody_api(s.app.service_handle());
        tokio::join!(
            internal_call(custody(), "POST", "/internal/v1/address", Some(&a)),
            internal_call(custody(), "POST", "/internal/v1/address", Some(&b)),
        )
    })
    .await;
    let mut statuses = [status_a, status_b];
    statuses.sort_unstable();
    assert_eq!(
        statuses,
        [200, 409],
        "one of two at index 1 is taken: {answer_a} {answer_b}"
    );
    let (loser, account, address) = if status_a == 200 {
        (answer_b, A002, SEAT_B)
    } else {
        (answer_a, A001, SEAT_A)
    };
    assert!(
        loser["reason"].as_str().is_some_and(
            |r| r.contains("an Ethereum deposit address takes the network's next index from 1")
        ),
        "the other is refused by the index check: {loser}"
    );
    assert_eq!(
        served_index(&c, USDT).await,
        json!(2),
        "the caller reads again"
    );
    let again = leased(seat(&pin, account, USDT, address, Some("2"), 0x5107), token);
    let bound = taken(&c, "/internal/v1/address", &again).await;
    let written = c
        .line_at(bound["position"]["seq"].as_u64().expect("a seq"))
        .await;
    assert_eq!(written["body"]["index"], json!(2), "{written}");
    let head = c.head().await;
    let (status, repeat) = post(&c, "/internal/v1/address", &again).await;
    assert_eq!(
        (status, repeat["first"].as_bool(), &repeat["position"]),
        (200, Some(false), &bound["position"]),
        "the same body answers its record: {repeat}"
    );
    assert_eq!(c.head().await, head, "a repeat writes nothing");
    let resigned = leased(seat(&pin, account, USDT, address, Some("2"), 0x5108), token);
    refused(&c, "/internal/v1/address", &resigned, "").await;
    let gas_rail = leased(seat(&pin, A001, USDT, SEAT_A, Some("3"), 0x5109), token);
    let (status, answer) = post(
        &c,
        "/internal/v1/address",
        &with(gas_rail, "rail", json!(ETH)),
    )
    .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (400, Some("malformed")),
        "the ETH rail takes no deposit address by the record's grammar: {answer}"
    );
}

/// Sends two calls at once and answers both.
async fn together(c: &InProcess<'_>, path: &str, one: &Value, other: &Value) -> [(u16, Value); 2] {
    let (first, second) = ticking(c.clock, async {
        let custody = || fbx_api::internal::custody_api(c.s.app.service_handle());
        tokio::join!(
            internal_call(custody(), "POST", path, Some(one)),
            internal_call(custody(), "POST", path, Some(other)),
        )
    })
    .await;
    [first, second]
}

async fn requests_with(c: &InProcess<'_>, client_id: u64) -> usize {
    let rows = connect(&c.s.parts.journal_admin)
        .await
        .query(
            "SELECT line FROM journal WHERE kind IN ('sweep_requested', 'top_up_requested')",
            &[],
        )
        .await
        .expect("the requests");
    rows.iter()
        .map(|row| serde_json::from_str::<Value>(row.get(0)).expect("json"))
        .filter(|line| line["body"]["client_id"] == json!(client_id))
        .count()
}

async fn answers_first(c: &InProcess<'_>, path: &str, body: &Value, at: &Value, what: &str) {
    let head = c.head().await;
    let (status, answer) = post(c, path, body).await;
    assert_eq!(
        (status, answer["first"].as_bool(), &answer["position"]),
        (200, Some(false), at),
        "{what}: {answer}"
    );
    assert_eq!(c.head().await, head, "{what}: nothing is written");
}

#[tokio::test]
async fn a_repeated_house_request_answers_its_record_through_races_restarts_and_reorgs() {
    let (s, clock) = Box::pin(rehearsal(34)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease(&c, HOLDER).await;
    let (path, first) = hj::call_at(REHEARSAL, 19, &Ids::default(), token);
    let at19 = json!({"generation": hj::line(REHEARSAL, 19)["gen"], "seq": 19});
    answers_first(&c, path, &first, &at19, "a journaled sweep's client id").await;
    let sweep = |client_id: u64, amount: &str| {
        leased(
            json!({"rail": USDT, "source": SEAT_A, "amount": amount, "client_id": client_id}),
            token,
        )
    };
    let same = sweep(101, "1000000");
    let [(s1, a1), (s2, a2)] = together(&c, "/internal/v1/sweep", &same, &same).await;
    assert_eq!((s1, s2), (200, 200), "{a1} {a2}");
    assert_eq!(a1["position"], a2["position"], "both answer one record");
    assert_eq!(
        [a1["first"].as_bool(), a2["first"].as_bool()]
            .iter()
            .filter(|f| **f == Some(true))
            .count(),
        1,
        "one call wrote it: {a1} {a2}"
    );
    assert_eq!(requests_with(&c, 101).await, 1);
    let [(s3, a3), (s4, a4)] =
        together(&c, "/internal/v1/sweep", &sweep(102, "1"), &sweep(102, "2")).await;
    let mut statuses = [s3, s4];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 409], "{a3} {a4}");
    assert_eq!(requests_with(&c, 102).await, 1);
    hj::collides(&c, "/internal/v1/sweep", &same, "amount", json!("2")).await;
    let sweep_id = a1["position"]["seq"].as_u64().expect("a seq");
    let top_up = leased(
        json!({"rail": ETH, "destination": SEAT_A, "amount": "1", "client_id": 101, "sweep": sweep_id}),
        token,
    );
    refused(&c, "/internal/v1/top_up", &top_up, "client_id").await;
    let at101 = a1["position"].clone();
    let (s, clock) = Box::pin(restarted(s, false)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease(&c, HOLDER).await;
    answers_first(
        &c,
        "/internal/v1/sweep",
        &with(same.clone(), "token", json!(token)),
        &at101,
        "after a restart",
    )
    .await;
    let (s, clock) = Box::pin(restarted(s, true)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease(&c, HOLDER).await;
    answers_first(
        &c,
        "/internal/v1/sweep",
        &with(same.clone(), "token", json!(token)),
        &at101,
        "after a restore",
    )
    .await;
    answers_first(
        &c,
        path,
        &with(first.clone(), "token", json!(token)),
        &at19,
        "a vector request after a restore",
    )
    .await;
    taken(
        &c,
        "/internal/v1/reopened",
        &leased(json!({"id": 19, "attempt": 1, "occurrence": 1}), token),
    )
    .await;
    answers_first(
        &c,
        path,
        &with(first, "token", json!(token)),
        &at19,
        "after its completion is reopened",
    )
    .await;
    assert_eq!(requests_with(&c, 1).await, 1);
    assert_eq!(requests_with(&c, 101).await, 1);
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "three journeys: the failed executions to a second payment, a failed execution in sending, a reopened resolution"
)]
async fn a_failed_execution_a_reopening_and_a_second_payment_carry_their_gas() {
    let (s, clock) = Box::pin(rehearsal(81)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease_at_fence_2(&c).await;
    let mut ids = Ids::default();
    hj::drive(&c, REHEARSAL, 82, 92, &mut ids, token).await;
    let (tx, txid) = hj::signed_tx(
        SEAT_B_KEY,
        2,
        TOKEN,
        0,
        &hj::transfer_data(HOUSE, 5_000_000),
        SWEEP_GAS,
    );
    let bound = (SWEEP_GAS * MAX_FEE).to_string();
    for (path, body) in [
        (
            "/internal/v1/authorize",
            json!({"id": 68, "attempt": 2, "kind": "send", "destination": HOUSE, "amount": "5000000", "inputs_or_nonce": 2}),
        ),
        (
            "/internal/v1/prepared",
            json!({"id": 68, "attempt": 2, "kind": "send", "tx": tx, "txid": txid, "network_fee": bound, "change": null, "expiry": null}),
        ),
        (
            "/internal/v1/broadcast",
            json!({"id": 68, "attempt": 2, "result": "broadcast", "reason": null}),
        ),
        (
            "/internal/v1/sent",
            json!({"id": 68, "attempt": 2, "txid": txid}),
        ),
    ] {
        taken(&c, path, &leased(body, token)).await;
    }
    let before = eth_house(&c).await;
    let completion = leased(
        json!({"id": 68, "attempt": 2, "txid": txid, "block": block(0x21, 26_404_320), "network_fee": (50_000 * 30_000_000_000_u128).to_string(), "gas": gas(50_000, 30_000_000_000)}),
        token,
    );
    taken(&c, "/internal/v1/completed", &completion).await;
    assert_eq!(
        eth_house(&c).await,
        before - 1_500_000_000_000_000,
        "the completion books its gas"
    );
    taken(
        &c,
        "/internal/v1/reopened",
        &leased(json!({"id": 68, "attempt": 1, "occurrence": 2}), token),
    )
    .await;
    let first_txid = hj::line(REHEARSAL, 85)["body"]["txid"].clone();
    let paid = |used: u128, price: u128, fee: u128| {
        leased(
            json!({"id": 68, "attempt": 1, "txid": first_txid, "block": block(0x22, 26_404_321), "amount": "5000000", "network_fee": fee.to_string(), "gas": gas(used, price)}),
            token,
        )
    };
    refused(
        &c,
        "/internal/v1/paid_twice",
        &paid(SWEEP_GAS + 1, 1, SWEEP_GAS + 1),
        "",
    )
    .await;
    refused(
        &c,
        "/internal/v1/paid_twice",
        &paid(46_000, MAX_FEE + 1, 46_000 * (MAX_FEE + 1)),
        "",
    )
    .await;
    refused(
        &c,
        "/internal/v1/paid_twice",
        &paid(46_000, MAX_FEE, 46_000 * MAX_FEE + 1),
        "",
    )
    .await;
    let before = eth_house(&c).await;
    let control = paid(SWEEP_GAS, MAX_FEE, SWEEP_GAS * MAX_FEE);
    let answer = taken(&c, "/internal/v1/paid_twice", &control).await;
    assert_eq!(
        eth_house(&c).await,
        before - i128::try_from(SWEEP_GAS * MAX_FEE).expect("fee"),
        "a second payment books its gas only"
    );
    answers_first(
        &c,
        "/internal/v1/paid_twice",
        &control,
        &answer["position"],
        "a repeated second payment",
    )
    .await;

    let (s, clock) = Box::pin(rehearsal(86)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease(&c, HOLDER).await;
    let (_, watch) = c
        .call("GET", &format!("/internal/v1/watch?rail={USDT}"), None)
        .await;
    let state = watch["withdrawals"]
        .as_array()
        .expect("withdrawals")
        .iter()
        .find(|w| w["id"] == json!(68))
        .map(|w| w["state"].clone());
    assert_eq!(state, Some(json!("sending")), "the sweep has not been sent");
    let (path, body) = hj::call_at(REHEARSAL, 88, &Ids::default(), token);
    taken(&c, path, &body).await;

    let (s, clock) = Box::pin(rehearsal(63)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease(&c, HOLDER).await;
    taken(
        &c,
        "/internal/v1/rail_pause",
        &leased(json!({"rail": USDT, "cause": "uncertain_send"}), token),
    )
    .await;
    let pin = pin(&c).await;
    let before = eth_house(&c).await;
    let resolution = hj::operator_body(
        &pin,
        "attempt_resolved",
        &[
            ("id", "59"),
            ("attempt", "1"),
            ("occurrence", "1"),
            ("outcome", "not_paid"),
            ("block.hash", &"31".repeat(32)),
            ("block.height", "26404200"),
            ("gas.used", "50000"),
            ("gas.effective_price", "25000000000"),
            ("network_fee", "1250000000000000"),
            ("evidence", "receipt status 0 on both providers"),
        ],
        0x5201,
        &hj::operators(),
    );
    let (status, answer) = post(&c, "/operator/v1/pilot/attempt_resolved", &resolution).await;
    assert_eq!(status, 200, "both operators resolve it not paid: {answer}");
    assert_eq!(eth_house(&c).await, before - 1_250_000_000_000_000);
    taken(
        &c,
        "/internal/v1/reopened",
        &leased(json!({"id": 59, "attempt": 1, "occurrence": 1}), token),
    )
    .await;
    assert_eq!(
        eth_house(&c).await,
        before,
        "a reorg of a live not_paid resolution returns its gas once"
    );
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "four journeys, one per receipt route, each with its control and plants"
)]
async fn custody_gas_is_bounded_by_each_attempts_prepared_terms() {
    let top_up_gas: u128 = 21_000;
    let (s, clock) = Box::pin(rehearsal(24)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease_at_fence_2(&c).await;
    let (path, completion) = hj::call_at(REHEARSAL, 25, &Ids::default(), token);
    let at = |used: u128, price: u128, fee: u128| {
        with(
            with(completion.clone(), "gas", gas(used, price)),
            "network_fee",
            json!(fee.to_string()),
        )
    };
    refused(&c, path, &at(top_up_gas + 1, 1, top_up_gas + 1), "").await;
    refused(
        &c,
        path,
        &at(top_up_gas, MAX_FEE + 1, top_up_gas * (MAX_FEE + 1)),
        "",
    )
    .await;
    refused(
        &c,
        path,
        &at(top_up_gas, MAX_FEE, top_up_gas * MAX_FEE - 1),
        "",
    )
    .await;
    refused(
        &c,
        path,
        &with(completion.clone(), "gas", Value::Null),
        "carries its gas",
    )
    .await;
    let before = eth_house(&c).await;
    taken(&c, path, &at(top_up_gas, MAX_FEE, top_up_gas * MAX_FEE)).await;
    assert_eq!(
        eth_house(&c).await,
        before - i128::try_from(top_up_gas * MAX_FEE).expect("fee")
    );

    let (s, clock) = Box::pin(rehearsal(45)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease_at_fence_2(&c).await;
    let (path, failed_execution) = hj::call_at(REHEARSAL, 46, &Ids::default(), token);
    refused(
        &c,
        path,
        &with(failed_execution.clone(), "gas", gas(SWEEP_GAS + 1, 1)),
        "",
    )
    .await;
    refused(
        &c,
        path,
        &with(failed_execution.clone(), "gas", gas(SWEEP_GAS, MAX_FEE + 1)),
        "",
    )
    .await;
    let before = eth_house(&c).await;
    taken(
        &c,
        path,
        &with(failed_execution, "gas", gas(SWEEP_GAS, MAX_FEE)),
    )
    .await;
    assert_eq!(
        eth_house(&c).await,
        before - i128::try_from(SWEEP_GAS * MAX_FEE).expect("fee")
    );

    let (s, clock) = Box::pin(rehearsal(81)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease_at_fence_2(&c).await;
    let (path, failure) = hj::call_at(REHEARSAL, 82, &Ids::default(), token);
    let spender_gas = |body: &Value, entry: usize, value: Value| {
        let mut changed = body.clone();
        changed["proof"][entry]["spenders"][0]["gas"] = value;
        changed
    };
    let fee: u128 = 1_155_000_000_000_000;
    let both = |value: Value| spender_gas(&spender_gas(&failure, 0, value.clone()), 1, value);
    refused(&c, path, &both(gas(21_001, 55_000_000_000)), "").await;
    refused(
        &c,
        path,
        &spender_gas(&failure, 1, gas(21_000, 54_000_000_000)),
        "",
    )
    .await;
    refused(
        &c,
        path,
        &with(failure.clone(), "network_fee", json!((2 * fee).to_string())),
        "",
    )
    .await;
    refused(
        &c,
        path,
        &with(failure.clone(), "network_fee", json!((fee + 1).to_string())),
        "",
    )
    .await;
    let before = eth_house(&c).await;
    taken(&c, path, &failure).await;
    assert_eq!(
        eth_house(&c).await,
        before - i128::try_from(fee).expect("fee"),
        "a spender shared by two attempts is charged once"
    );
    let head = c.head().await;
    let (status, repeat) = post(&c, path, &failure).await;
    assert_eq!(
        (status, repeat["first"].as_bool()),
        (200, Some(false)),
        "the same failure answers its record: {repeat}"
    );
    assert_eq!(c.head().await, head, "a repeat writes nothing");
    refused(&c, path, &both(Value::Null), "").await;
    refused(&c, path, &both(gas(21_001, 55_000_000_000)), "").await;
    refused(&c, path, &both(gas(20_000 + 1_000, 55_000_000_000 - 1)), "").await;

    let (s, clock) = Box::pin(rehearsal(89)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease_at_fence_2(&c).await;
    let executed = hj::line(REHEARSAL, 88)["body"].clone();
    let killed = |value: Value| {
        leased(
            json!({"id": 68, "network_fee": "0", "proof": [{"attempt": 1, "spenders": [{"block": executed["block"], "gas": value, "txid": executed["txid"]}]}]}),
            token,
        )
    };
    refused(
        &c,
        "/internal/v1/failed",
        &killed(executed["gas"].clone()),
        "",
    )
    .await;
    let before = eth_house(&c).await;
    taken(&c, "/internal/v1/failed", &killed(Value::Null)).await;
    assert_eq!(
        eth_house(&c).await,
        before,
        "an already booked spender's gas is not booked again"
    );
}

/// Plan 1zzc item 3 (the reversal of the refused `execution_failed` in
/// `custody_reports_confirmations_but_never_ends_an_uncertain_attempt`): at the ambiguous and
/// paused cell, custody's report that the send was mined and reverted is taken; the ETH house
/// pays its gas once, the hold stays, and its reopening returns the gas.
#[tokio::test]
async fn custody_reports_a_failed_execution_of_an_ambiguous_withdrawal_on_a_paused_rail() {
    let (s, clock) = Box::pin(rehearsal(53)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease_at_fence_2(&c).await;
    let stranger = "5a".repeat(32);
    let proof = json!([{"attempt": 1, "spenders": [{"block": block(0x41, 26_404_050), "gas": null, "txid": stranger}]}]);
    taken(
        &c,
        "/internal/v1/failed",
        &leased(json!({"id": 36, "network_fee": "0", "proof": proof}), token),
    )
    .await;
    taken(
        &c,
        "/internal/v1/rail_pause",
        &leased(json!({"rail": USDT, "cause": "uncertain_send"}), token),
    )
    .await;
    let first = hj::line(REHEARSAL, 54)["body"].clone();
    let before = eth_house(&c).await;
    taken(
        &c,
        "/internal/v1/execution_failed",
        &leased(json!({"id": 36, "attempt": 1, "txid": first["txid"], "block": first["block"], "gas": first["gas"]}), token),
    )
    .await;
    let gas_fee = before - eth_house(&c).await;
    assert!(gas_fee > 0, "the ETH house pays the reverted send's gas");
    refused(
        &c,
        "/internal/v1/failed",
        &leased(json!({"id": 36, "network_fee": "0", "proof": [{"attempt": 1, "spenders": [{"block": block(0x43, 26_404_052), "gas": null, "txid": "6b".repeat(32)}]}]}), token),
        "",
    )
    .await;
    taken(
        &c,
        "/internal/v1/reopened",
        &leased(json!({"id": 36, "attempt": 1, "occurrence": 1}), token),
    )
    .await;
    assert_eq!(eth_house(&c).await, before, "the gas came back once");
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "each route at the ambiguous and paused cell, and the relating failure on a copy"
)]
async fn custody_reports_confirmations_but_never_ends_an_uncertain_attempt() {
    let stranger = "5a".repeat(32);
    for relating in [false, true] {
        let (s, clock) = Box::pin(rehearsal(53)).await;
        let c = InProcess {
            s: &s,
            clock: &clock,
        };
        let token = lease_at_fence_2(&c).await;
        let house_key = "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
        let wallet = "0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b";
        let (tx, txid, attempt2, fee2) = if relating {
            let (tx, txid) = hj::signed_tx(house_key, 1, HOUSE, 0, &[], 21_000);
            let fee = 21_000 * MAX_FEE;
            (
                tx,
                txid,
                json!({"id": 36, "attempt": 2, "kind": "cancel", "destination": HOUSE, "amount": "0", "inputs_or_nonce": 1}),
                fee,
            )
        } else {
            let bump_gas = 70_000;
            let (tx, txid) = hj::signed_tx(
                house_key,
                1,
                TOKEN,
                0,
                &hj::transfer_data(wallet, 5_000_000),
                bump_gas,
            );
            (
                tx,
                txid,
                json!({"id": 36, "attempt": 2, "kind": "bump", "destination": wallet, "amount": "5000000", "inputs_or_nonce": 1}),
                bump_gas * MAX_FEE,
            )
        };
        let kind = attempt2["kind"].clone();
        taken(&c, "/internal/v1/authorize", &leased(attempt2, token)).await;
        taken(
            &c,
            "/internal/v1/prepared",
            &leased(json!({"id": 36, "attempt": 2, "kind": kind, "tx": tx, "txid": txid, "network_fee": fee2.to_string(), "change": null, "expiry": null}), token),
        )
        .await;
        let ambiguous = |spender: &str| {
            let entry = |attempt: u64| json!({"attempt": attempt, "spenders": [{"block": block(0x41, 26_404_050), "gas": null, "txid": spender}]});
            let proof = if relating {
                json!([entry(1)])
            } else {
                json!([entry(1), entry(2)])
            };
            leased(json!({"id": 36, "network_fee": "0", "proof": proof}), token)
        };
        taken(&c, "/internal/v1/failed", &ambiguous(&stranger)).await;
        taken(
            &c,
            "/internal/v1/rail_pause",
            &leased(json!({"rail": USDT, "cause": "uncertain_send"}), token),
        )
        .await;
        let first = hj::line(REHEARSAL, 54)["body"].clone();
        let (path, completion) = hj::call_at(REHEARSAL, 54, &Ids::default(), token);
        refused(&c, "/internal/v1/paid_twice", &leased(json!({"id": 36, "attempt": 1, "txid": first["txid"], "block": first["block"], "amount": "5000000", "network_fee": first["network_fee"], "gas": first["gas"]}), token), "").await;
        refused(
            &c,
            "/internal/v1/reopened",
            &leased(json!({"id": 36, "attempt": 1, "occurrence": 1}), token),
            "",
        )
        .await;
        refused(&c, "/internal/v1/failed", &ambiguous(&"6b".repeat(32)), "").await;
        if relating {
            let held_before = eth_house(&c).await;
            let relates = leased(
                json!({"id": 36, "network_fee": (21_000 * 30_000_000_000_u128).to_string(), "proof": [
                    {"attempt": 1, "spenders": [{"block": block(0x42, 26_404_051), "gas": gas(21_000, 30_000_000_000), "txid": txid}]},
                ]}),
                token,
            );
            let answer = taken(&c, "/internal/v1/failed", &relates).await;
            assert_eq!(
                eth_house(&c).await,
                held_before - 630_000_000_000_000,
                "the failure books its spender's gas"
            );
            let balance =
                user_balance_after(&c, answer["position"]["seq"].as_u64().expect("a seq")).await;
            assert_eq!(
                (balance["held"].as_str(), balance["available"].as_str()),
                (Some("0"), Some("23000000")),
                "the hold kept since the ambiguous report is released once: {balance}"
            );
            continue;
        }
        refused(&c, path, &with(completion.clone(), "txid", json!(txid)), "").await;
        refused(
            &c,
            path,
            &with(completion.clone(), "txid", json!("7c".repeat(32))),
            "",
        )
        .await;
        let before = eth_house(&c).await;
        let answer = taken(&c, path, &completion).await;
        let fee: i128 = first["network_fee"]
            .as_str()
            .expect("fee")
            .parse()
            .expect("a number");
        assert_eq!(
            eth_house(&c).await,
            before - fee,
            "the completion books its gas"
        );
        let balance =
            user_balance_after(&c, answer["position"]["seq"].as_u64().expect("a seq")).await;
        assert_eq!(
            balance["held"],
            json!("0"),
            "the hold leaves with the payment: {balance}"
        );
        let (_, state) = c
            .call("GET", &format!("/internal/v1/rail_state?rail={USDT}"), None)
            .await;
        assert_eq!(
            state["paused"][0]["cause"],
            json!("uncertain_send"),
            "a completion lifts no pause: {state}"
        );
        taken(
            &c,
            "/internal/v1/reopened",
            &leased(json!({"id": 36, "attempt": 1, "occurrence": 1}), token),
        )
        .await;
        let (_, watch) = c
            .call("GET", &format!("/internal/v1/watch?rail={USDT}"), None)
            .await;
        let state = watch["withdrawals"]
            .as_array()
            .expect("withdrawals")
            .iter()
            .find(|w| w["id"] == json!(36))
            .map(|w| w["state"].clone());
        assert_ne!(
            state,
            Some(json!("ambiguous")),
            "a reopening never returns to ambiguous: {state:?}"
        );
    }
}

/// The body of seat A's first USDT `balance` record after `seq`.
async fn user_balance_after(c: &InProcess<'_>, seq: u64) -> Value {
    for at in seq + 1..=seq + 4 {
        let line = c.line_at(at).await;
        if line["kind"] == json!("balance")
            && line["account"] == json!(format!("{:032x}", A001.get()))
        {
            return line["body"].clone();
        }
    }
    panic!("no balance of seat A follows record {seq}")
}

async fn read(c: &InProcess<'_>, path: String) -> Value {
    let (status, answer) = c.call("GET", &path, None).await;
    assert_eq!(status, 200, "{path}: {answer}");
    answer
}

/// Plan 1zr S6 build plan row 4 and section 6: `gas` is a field of a pilot-rules journal's call
/// only; present on a test journal's `completed` or `paid_twice`, even null, it is 400 before the
/// lease is checked.
#[tokio::test]
async fn a_gas_field_is_malformed_on_a_test_journals_receipts() {
    let (s, clock, ids) = matrix_test_journal(LEASE).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    for (path, id) in [
        ("/internal/v1/completed", ids.w1),
        ("/internal/v1/paid_twice", ids.w2),
    ] {
        for value in [Value::Null, gas(21_000, 1)] {
            let mut body = json!({
                "holder": OTHER_HOLDER, "token": 1, "id": id, "attempt": 1, "txid": "11".repeat(32),
                "block": block(0x11, 1), "network_fee": "21000", "gas": value,
            });
            if path.ends_with("paid_twice") {
                body["amount"] = json!("1");
            }
            let head = c.head().await;
            let (status, answer) = c.call("POST", path, Some(&body)).await;
            assert_eq!(
                (status, answer["code"].as_str()),
                (400, Some("malformed")),
                "{path} with gas {value}: {answer}"
            );
            assert_eq!(c.head().await, head, "{path}: nothing is written");
        }
    }
}

fn of_id(list: &Value, id: u64) -> Value {
    list.as_array()
        .expect("a list")
        .iter()
        .find(|w| w["id"] == json!(id))
        .cloned()
        .unwrap_or_else(|| panic!("no entry {id} in {list}"))
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the rehearsal journal read, then restored, then a test journal read"
)]
async fn watch_lists_house_operations_and_failed_executions() {
    let p = parts().await;
    let records = hj::records(REHEARSAL, 98);
    let mut db = JournalDb::connect(&p.journal_url, "fixture", p.lease)
        .await
        .expect("the lease is free");
    db.append(&records).await.expect("the rehearsal journal");
    db.release()
        .await
        .expect("the fixture gives its lease back");
    until_the_writer_lease_is_free(&p).await;
    let db = JournalDb::connect(&p.journal_url, "http", p.lease)
        .await
        .expect("the lease is free");
    let writer = Writer::start_from_launch(
        db,
        p.store.clone(),
        records[0].position.generation(),
        UtcMicros::new(AT),
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a replay");
    let (s, clock) = Box::pin(serve_rehearsal(p, writer)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let usdt = read(&c, format!("/internal/v1/watch?rail={USDT}")).await;
    let eth = read(&c, format!("/internal/v1/watch?rail={ETH}")).await;
    let sweep = of_id(&usdt["withdrawals"], 19);
    assert_eq!(
        (&sweep["kind"], &sweep["source"]),
        (&json!("sweep"), &json!(SEAT_A)),
        "{sweep}"
    );
    assert_eq!(
        sweep["outcomes"][0]["gas"],
        hj::line(REHEARSAL, 31)["body"]["gas"],
        "{sweep}"
    );
    let top_up = of_id(&eth["withdrawals"], 20);
    assert_eq!(
        (&top_up["kind"], &top_up["sweep"]),
        (&json!("top_up"), &json!(19)),
        "{top_up}"
    );
    let withdrawal = of_id(&usdt["withdrawals"], 36);
    assert!(
        withdrawal.get("kind").is_none() && withdrawal.get("executions").is_none(),
        "a withdrawal keeps its shape: {withdrawal}"
    );
    let executions = of_id(&usdt["withdrawals"], 68)["executions"].clone();
    let expect = |seq: u64, live: bool| {
        let body = hj::line(REHEARSAL, seq)["body"].clone();
        json!({
            "attempt": body["attempt"], "occurrence": body["occurrence"], "txid": body["txid"],
            "block": body["block"], "gas": body["gas"], "network_fee": body["network_fee"],
            "position": {"generation": hj::line(REHEARSAL, seq)["gen"], "seq": seq}, "live": live,
        })
    };
    assert_eq!(
        executions,
        json!([expect(88, false), expect(92, true)]),
        "the reopened failed execution is not live"
    );
    let failure = of_id(&eth["withdrawals"], 69)["failures"][0].clone();
    assert_eq!(
        failure["proof"],
        hj::line(REHEARSAL, 82)["body"]["proof"],
        "spenders carry their gas: {failure}"
    );
    for rail in [USDT, ETH] {
        let open = read(&c, format!("/internal/v1/withdrawals?rail={rail}")).await;
        let house = hj::records(REHEARSAL, 98)
            .iter()
            .filter(|r| {
                let line: Value =
                    serde_json::from_str(&r.to_line().expect("a line")).expect("json");
                matches!(
                    line["kind"].as_str(),
                    Some("sweep_requested" | "top_up_requested")
                )
            })
            .map(|r| r.position.seq())
            .collect::<Vec<u64>>();
        for entry in open["withdrawals"].as_array().expect("withdrawals") {
            let id = entry["id"].as_u64().expect("an id");
            assert_eq!(
                entry["kind"].is_string(),
                house.contains(&id),
                "{rail}: a house operation has its kind, a withdrawal none: {entry}"
            );
        }
    }
    let answers = (usdt, eth);
    let (s, clock) = Box::pin(restarted(s, true)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let again = (
        c.call("GET", &format!("/internal/v1/watch?rail={USDT}"), None)
            .await
            .1,
        c.call("GET", &format!("/internal/v1/watch?rail={ETH}"), None)
            .await
            .1,
    );
    assert_eq!(
        again, answers,
        "a restore from the snapshot answers as replay does"
    );

    let (s, _, ids) = matrix_test_journal(LEASE).await;
    let (_, test) = custody_get(&s, &format!("/internal/v1/watch?rail={MATRIX_RAIL}")).await;
    for entry in test["withdrawals"].as_array().expect("withdrawals") {
        assert!(
            entry.get("kind").is_none() && entry.get("executions").is_none(),
            "a test journal's watch keeps its shape: {entry}"
        );
    }
    let _ = ids;
}

const RECOVERED: &str = "/internal/v1/recovered";
const RECOVERED_EXECUTED: &str = "/internal/v1/recovered_executed";

/// Anvil's account 0's secret key, the rehearsal's Ethereum house, which signs withdrawals.
const HOUSE_KEY: &str = "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";

/// The gas limit of withdrawal 36's bump.
const BUMP_GAS: u128 = 70_000;

/// The gas the mined bump's receipt reports: its gas used and effective price.
const MINED: (u128, u128) = (52_000, 30_000_000_000);

/// Where the mined bump landed.
const MINED_AT: (u8, u64) = (0x51, 26_404_060);

fn hex_bytes(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
        .collect()
}

/// The `withdrawal_prepared` fields of withdrawal 36's bump at its send's nonce, signed by the
/// house and never prepared: the five USDT to the owner's wallet at a gas limit of 70,000.
fn w36_bump() -> Value {
    let (tx, txid) = hj::signed_tx(
        HOUSE_KEY,
        1,
        TOKEN,
        0,
        &hj::transfer_data(PILOT_OWNER_WALLET, 5_000_000),
        BUMP_GAS,
    );
    json!({
        "id": 36, "attempt": 2, "kind": "bump", "tx": tx, "txid": txid,
        "network_fee": (BUMP_GAS * MAX_FEE).to_string(), "change": null, "expiry": null,
    })
}

/// The bump's preparation as the writer's own call takes it, at `fence`.
fn w36_bump_event(fence: u64) -> CustodyEvent {
    let bump = w36_bump();
    CustodyEvent::Pilot(Box::new(PilotEvent::Prepared {
        base: Box::new(CustodyEvent::WithdrawalPrepared {
            id: 36,
            attempt: 2,
            kind: AttemptKind::Bump,
            change: None,
            expiry: None,
            network_fee: BUMP_GAS * MAX_FEE,
            tx: hex_bytes(bump["tx"].as_str().expect("tx")),
            txid: unhex::<32>(bump["txid"].as_str().expect("txid")),
        }),
        fence,
    }))
}

fn mined_fee() -> u128 {
    MINED.0 * MINED.1
}

/// A builder of one route's call at a token, with a receipt's gas.
type RecoveryCall = fn(i64, Value) -> Value;

/// A `recovered` call of the bump: its preparation, final in the mined block, with `gas`.
fn recovered_call(token: i64, gas_value: Value) -> Value {
    let mut body = leased(w36_bump(), token);
    body["landing"] = json!({
        "txid": body["txid"], "block": block(MINED_AT.0, MINED_AT.1),
        "network_fee": mined_fee().to_string(),
    });
    body["gas"] = gas_value;
    body
}

/// A `recovered_executed` call of the bump: its preparation, mined and reverted in the mined
/// block, with `gas`.
fn recovered_executed_call(token: i64, gas_value: Value) -> Value {
    let mut body = leased(w36_bump(), token);
    body["landing"] = json!({"txid": body["txid"], "block": block(MINED_AT.0, MINED_AT.1)});
    body["gas"] = gas_value;
    body
}

fn mined_gas() -> Value {
    gas(MINED.0, MINED.1)
}

/// Withdrawal 36's bump at its send's nonce, authorized and never prepared.
async fn w36_bump_authorized(c: &InProcess<'_>, token: i64) {
    taken(
        c,
        "/internal/v1/authorize",
        &leased(
            json!({"id": 36, "attempt": 2, "kind": "bump", "destination": PILOT_OWNER_WALLET, "amount": "5000000", "inputs_or_nonce": 1}),
            token,
        ),
    )
    .await;
}

/// A failure naming both of withdrawal 36's attempts, spent by a stranger no attempt relates to.
async fn w36_failed_by_a_stranger(c: &InProcess<'_>, token: i64) {
    let entry = |attempt: u64| json!({"attempt": attempt, "spenders": [{"block": block(0x41, 26_404_050), "gas": null, "txid": "5a".repeat(32)}]});
    taken(
        c,
        "/internal/v1/failed",
        &leased(
            json!({"id": 36, "network_fee": "0", "proof": [entry(1), entry(2)]}),
            token,
        ),
    )
    .await;
    assert_eq!(w36_state(c).await, json!("ambiguous"));
}

/// The rehearsal journal through record 53, withdrawal 36's send in flight, served; its bump
/// authorized and never prepared, then the stranger's failure, which makes it ambiguous.
/// Answers the server and the custody lease's token.
async fn w36_ambiguous() -> (Server, Arc<ManualClock>, i64) {
    let (s, clock) = Box::pin(rehearsal(53)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease_at_fence_2(&c).await;
    w36_bump_authorized(&c, token).await;
    w36_failed_by_a_stranger(&c, token).await;
    (s, clock, token)
}

async fn w36_state(c: &InProcess<'_>) -> Value {
    let watch = read(c, format!("/internal/v1/watch?rail={USDT}")).await;
    of_id(&watch["withdrawals"], 36)["state"].clone()
}

/// The records the journal holds after `seq`, each as its kind, account and body, but those the
/// service's own schedule writes.
async fn records_after(admin: &str, seq: u64) -> Vec<Value> {
    connect(admin)
        .await
        .query(
            "SELECT line FROM journal WHERE seq > $1 AND kind NOT IN ('clock_sample', 'seal', \
             'seal_skipped', 'outcome', 'snapshot', 'segment_confirmed') ORDER BY seq",
            &[&i64::try_from(seq).expect("a seq")],
        )
        .await
        .expect("the records")
        .iter()
        .map(|row| {
            let line: Value = serde_json::from_str(row.get(0)).expect("json");
            json!({"kind": line["kind"], "account": line["account"], "body": line["body"]})
        })
        .collect()
}

/// The two recovery forms, as the writer's own functions write them.
#[derive(Debug, Clone, Copy)]
enum Form {
    /// Form (a): `Writer::recovery_prepared_with_gas`.
    Completed,
    /// Form (b): `Writer::recovery_executed`.
    Executed,
}

/// What the writer journals when its own function is called where the route was: withdrawal 36
/// made ambiguous through the routes on a journal of its own, the served writer stopped, a writer
/// started on the same journal, and the bump's recovery in `form` written by it directly at the
/// fence `token`. Answers the records it wrote, as [`records_after`] reads them.
async fn writer_journals(form: Form, token: i64) -> Vec<Value> {
    let (s, clock, own) = Box::pin(w36_ambiguous()).await;
    assert_eq!(own, token, "both journeys hold the same fence");
    let now = clock.now_utc();
    let Server { app, parts, .. } = s;
    drop(app);
    release_the_writer_lease(&parts).await;
    let db = JournalDb::connect(&parts.journal_url, "direct", parts.lease)
        .await
        .expect("the lease is free");
    let mut writer = Writer::start(
        db,
        parts.store.clone(),
        Generation::new(0x5108),
        now,
        TEST_CLOCK_ERROR_NS,
    )
    .await
    .expect("a restart");
    let head: i64 = connect(&parts.journal_admin)
        .await
        .query_one(hj::HEAD_SQL, &[])
        .await
        .expect("the head")
        .get(0);
    let event = w36_bump_event(u64::try_from(token).expect("a fence"));
    let bump = w36_bump();
    let txid = unhex::<32>(bump["txid"].as_str().expect("txid"));
    let landing = Landing {
        attempt: 2,
        txid,
        block: Block {
            hash: [MINED_AT.0; 32],
            height: MINED_AT.1,
        },
        network_fee: mined_fee(),
    };
    let gas = fbx_server::Gas {
        used: MINED.0,
        price: MINED.1,
    };
    let written = match form {
        Form::Completed => {
            writer
                .recovery_prepared_with_gas(event, landing, gas, now)
                .await
        }
        Form::Executed => writer.recovery_executed(event, landing, gas, now).await,
    };
    written.expect("the writer's own recovery");
    records_after(&parts.journal_admin, u64::try_from(head).expect("a head")).await
}

/// Plan 1zzc section 15, E1: form (a) on Ethereum through `recovered` journals what
/// `Writer::recovery_prepared_with_gas` journals; the hold leaves once and the ETH house pays the
/// receipt's gas once. Without gas it is refused.
#[tokio::test]
async fn a_recovered_ethereum_bump_journals_what_the_writer_journals_and_completes_once_with_its_gas()
 {
    let (s, clock, token) = Box::pin(w36_ambiguous()).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    refused(
        &c,
        RECOVERED,
        &recovered_call(token, Value::Null),
        "carries its gas",
    )
    .await;
    let before = eth_house(&c).await;
    let head = c.head().await;
    let answer = taken(&c, RECOVERED, &recovered_call(token, mined_gas())).await;
    let at = answer["position"]["seq"].as_u64().expect("a seq");
    let written = records_after(&s.parts.journal_admin, head).await;
    let prepared = c.line_at(at).await;
    assert_eq!(
        (&prepared["kind"], &prepared["body"]),
        (
            &json!("withdrawal_prepared"),
            &with(w36_bump(), "fence", json!(token))
        ),
        "the answer names the preparation, the call's, fenced by its token: {answer}"
    );
    assert_eq!(
        (&written[1]["kind"], &written[1]["body"]["gas"]),
        (&json!("withdrawal_completed"), &mined_gas()),
        "its final completion carries the receipt's gas"
    );
    assert_eq!(
        answer["occurrence"], written[1]["body"]["occurrence"],
        "the answer names the live completion: {answer}"
    );
    assert_eq!(
        written,
        Box::pin(writer_journals(Form::Completed, token)).await,
        "the route journals what the writer's own function journals"
    );
    assert_eq!(
        eth_house(&c).await,
        before - i128::try_from(mined_fee()).expect("fee"),
        "the ETH house pays the receipt's gas once"
    );
    let balance = user_balance_after(&c, at).await;
    assert_eq!(
        (balance["held"].as_str(), balance["available"].as_str()),
        (Some("0"), Some("18000000")),
        "the hold leaves as paid: {balance}"
    );
    assert_eq!(w36_state(&c).await, json!("completed"));
}

/// Plan 1zzc section 15, E2: form (b) through `recovered_executed` journals what
/// `Writer::recovery_executed` journals; the ETH house pays the gas once, the hold stays and the
/// withdrawal stays ambiguous. Gas above the bump's terms is refused.
#[tokio::test]
async fn a_recovered_reverted_ethereum_bump_journals_what_the_writer_journals_and_stays_ambiguous()
{
    let (s, clock, token) = Box::pin(w36_ambiguous()).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    refused(
        &c,
        RECOVERED_EXECUTED,
        &recovered_executed_call(token, gas(BUMP_GAS + 1, MINED.1)),
        "gas used above",
    )
    .await;
    let before = eth_house(&c).await;
    let head = c.head().await;
    let answer = taken(
        &c,
        RECOVERED_EXECUTED,
        &recovered_executed_call(token, mined_gas()),
    )
    .await;
    let written = records_after(&s.parts.journal_admin, head).await;
    let prepared = c
        .line_at(answer["position"]["seq"].as_u64().expect("a seq"))
        .await;
    assert_eq!(
        (&prepared["kind"], &prepared["body"]),
        (
            &json!("withdrawal_prepared"),
            &with(w36_bump(), "fence", json!(token))
        ),
        "the answer names the preparation, the call's, fenced by its token: {answer}"
    );
    assert_eq!(
        written
            .iter()
            .map(|r| r["kind"].clone())
            .collect::<Vec<_>>(),
        ["withdrawal_prepared", "attempt_execution_failed", "balance"],
        "the preparation, its failed execution and one balance"
    );
    assert_eq!(
        written[2]["account"],
        json!(ETH_HOUSE),
        "the one balance is the ETH house's: the hold stays"
    );
    assert_eq!(
        (
            &written[1]["body"]["gas"],
            &written[1]["body"]["network_fee"]
        ),
        (&mined_gas(), &json!(mined_fee().to_string())),
        "the failed execution books the receipt's gas"
    );
    assert_eq!(
        answer["occurrence"], written[1]["body"]["occurrence"],
        "the answer names the live failed execution: {answer}"
    );
    assert_eq!(
        written,
        Box::pin(writer_journals(Form::Executed, token)).await,
        "the route journals what the writer's own function journals"
    );
    assert_eq!(
        eth_house(&c).await,
        before - i128::try_from(mined_fee()).expect("fee"),
        "the ETH house pays the gas once"
    );
    assert_eq!(
        w36_state(&c).await,
        json!("ambiguous"),
        "a reverted send ends nothing"
    );
}

/// Plan 1zzc section 15, E3: on each route a repeat answers the recovery's preparation with
/// `first` false and writes nothing; a call with another landing, gas or terms is refused; after
/// a replay from the launch and after a snapshot restore the watch is the same and the repeat
/// still answers.
#[tokio::test]
async fn a_repeated_recovery_answers_its_record_through_a_replay_and_a_restore_and_another_is_refused()
 {
    let calls: [(&str, RecoveryCall); 2] = [
        (RECOVERED, recovered_call),
        (RECOVERED_EXECUTED, recovered_executed_call),
    ];
    for (path, call) in calls {
        let (s, clock, token) = Box::pin(w36_ambiguous()).await;
        let c = InProcess {
            s: &s,
            clock: &clock,
        };
        let body = call(token, mined_gas());
        let answer = taken(&c, path, &body).await;
        let at = answer["position"].clone();
        let (status, again) = post(&c, path, &body).await;
        assert_eq!(
            (status, &again["occurrence"]),
            (200, &answer["occurrence"]),
            "{path}: the repeat names the same occurrence: {again}"
        );
        answers_first(&c, path, &body, &at, "a repeat").await;
        let mut elsewhere = body.clone();
        elsewhere["landing"]["block"] = block(0x52, MINED_AT.1 + 1);
        refused(&c, path, &elsewhere, "").await;
        refused(&c, path, &call(token, gas(MINED.0 + 1, MINED.1)), "").await;
        refused(
            &c,
            path,
            &with(
                body.clone(),
                "network_fee",
                json!((BUMP_GAS * MAX_FEE - 1).to_string()),
            ),
            "different terms",
        )
        .await;
        let watch = read(&c, format!("/internal/v1/watch?rail={USDT}")).await;
        let (s, clock) = Box::pin(restarted(s, false)).await;
        let c = InProcess {
            s: &s,
            clock: &clock,
        };
        assert_eq!(
            read(&c, format!("/internal/v1/watch?rail={USDT}")).await,
            watch,
            "{path}: a replay from the launch gives the same watch"
        );
        let token = lease(&c, HOLDER).await;
        answers_first(
            &c,
            path,
            &with(body.clone(), "token", json!(token)),
            &at,
            "after a replay",
        )
        .await;
        let (s, clock) = Box::pin(restarted(s, true)).await;
        let c = InProcess {
            s: &s,
            clock: &clock,
        };
        assert_eq!(
            read(&c, format!("/internal/v1/watch?rail={USDT}")).await,
            watch,
            "{path}: a snapshot restore gives the same watch"
        );
        let token = lease(&c, HOLDER).await;
        answers_first(
            &c,
            path,
            &with(body, "token", json!(token)),
            &at,
            "after a restore",
        )
        .await;
    }
}

/// Plan 1zzc section 15, E4: a recovery on a stale lease, of an unknown withdrawal or attempt,
/// of a withdrawal that is not ambiguous, as a cancel, with terms the authorization does not
/// hold or a landing that is not the attempt's, or malformed, is refused and writes nothing.
#[tokio::test]
async fn a_recovery_is_refused_on_a_stale_lease_an_unknown_withdrawal_or_attempt_or_a_wrong_state_and_writes_nothing()
 {
    let (s, clock) = Box::pin(rehearsal(53)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease_at_fence_2(&c).await;
    w36_bump_authorized(&c, token).await;
    refused(
        &c,
        RECOVERED,
        &recovered_call(token, mined_gas()),
        "not a recovery preparation",
    )
    .await;
    refused(
        &c,
        RECOVERED_EXECUTED,
        &recovered_executed_call(token, mined_gas()),
        "only from an ambiguous withdrawal",
    )
    .await;
    w36_failed_by_a_stranger(&c, token).await;
    for (path, body) in [
        (RECOVERED, recovered_call(token, mined_gas())),
        (
            RECOVERED_EXECUTED,
            recovered_executed_call(token, mined_gas()),
        ),
    ] {
        let head = c.head().await;
        let (status, answer) = post(&c, path, &with(body.clone(), "token", json!(token + 5))).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (409, Some("lease")),
            "{path}: a stale token: {answer}"
        );
        assert_eq!(c.head().await, head, "{path}: a stale token writes nothing");
        refused(
            &c,
            path,
            &with(body.clone(), "id", json!(999)),
            "no withdrawal with that id",
        )
        .await;
        refused(
            &c,
            path,
            &with(body.clone(), "attempt", json!(3)),
            "not a recovery preparation",
        )
        .await;
        refused(
            &c,
            path,
            &with(body.clone(), "kind", json!("cancel")),
            "not a recovery preparation",
        )
        .await;
        let (tx, txid) = hj::signed_tx(
            HOUSE_KEY,
            1,
            TOKEN,
            0,
            &hj::transfer_data(PILOT_OWNER_WALLET, 4_000_000),
            BUMP_GAS,
        );
        let mut other_terms = with(with(body.clone(), "tx", json!(tx)), "txid", json!(txid));
        other_terms["landing"]["txid"] = json!(txid);
        refused(&c, path, &other_terms, "").await;
        let mut elsewhere = body.clone();
        elsewhere["landing"]["txid"] = json!("7c".repeat(32));
        refused(&c, path, &elsewhere, "a txid other than the attempt's").await;
        for name in ["landing", "gas", "tx"] {
            let mut missing = body.clone();
            missing.as_object_mut().expect("a body").remove(name);
            if path == RECOVERED && name == "gas" {
                continue;
            }
            let head = c.head().await;
            let (status, answer) = post(&c, path, &missing).await;
            assert_eq!(
                (status, answer["code"].as_str()),
                (400, Some("malformed")),
                "{path} without {name}: {answer}"
            );
            assert_eq!(c.head().await, head, "{path}: nothing is written");
        }
        let head = c.head().await;
        let (status, answer) = post(&c, path, &with(body, "extra", json!(1))).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (400, Some("malformed")),
            "{path} with an unknown field: {answer}"
        );
        assert_eq!(c.head().await, head, "{path}: nothing is written");
    }
    assert_eq!(w36_state(&c).await, json!("ambiguous"));
}

/// Plan 1zzc section 15, E5: on a test journal both routes are fenced as `execution_failed` is,
/// and with a live lease the writer refuses them as calls of a pilot-rules journal, even for an
/// attempt the test journal prepared; nothing is written.
#[tokio::test]
async fn a_recovery_on_a_test_journal_is_refused_after_its_lease_and_writes_nothing() {
    let (s, clock, ids) = matrix_test_journal(LEASE).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease(&c, OTHER_HOLDER).await;
    let calls: [(&str, RecoveryCall); 2] = [
        (RECOVERED, recovered_call),
        (RECOVERED_EXECUTED, recovered_executed_call),
    ];
    for (path, call) in calls {
        for attempt in [1, 2] {
            let mut body = call(token, mined_gas());
            body["holder"] = json!(OTHER_HOLDER);
            body["id"] = json!(ids.w1);
            body["attempt"] = json!(attempt);
            let head = c.head().await;
            let (status, answer) = c.call("POST", path, Some(&body)).await;
            assert_eq!(
                (status, answer["code"].as_str()),
                (409, Some("refused")),
                "{path}, attempt {attempt}: {answer}"
            );
            assert!(
                answer["reason"]
                    .as_str()
                    .is_some_and(|r| r.contains("pilot-rules journal")),
                "{path}, attempt {attempt}: refused as a pilot-rules call: {answer}"
            );
            assert_eq!(c.head().await, head, "{path}: nothing is written");
        }
    }
}

/// Plan 1zzc section 15, E8 (issue #489): on R1x's own path, an unprepared bump past its age on
/// a paused rail of a withdrawal in flight, form (b) is refused with its own reason and writes
/// nothing, while form (a) of the same bump is taken.
#[tokio::test]
async fn a_recovered_failed_execution_outside_ambiguous_is_refused_on_a_paused_rail_and_writes_nothing()
 {
    let (s, clock) = Box::pin(rehearsal(53)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease_at_fence_2(&c).await;
    w36_bump_authorized(&c, token).await;
    taken(
        &c,
        "/internal/v1/rail_pause",
        &leased(json!({"rail": USDT, "cause": "uncertain_send"}), token),
    )
    .await;
    clock.advance(fbx_budget::UNPREPARED_MAX * 2);
    let token = lease(&c, HOLDER).await;
    assert_eq!(w36_state(&c).await, json!("in_flight"));
    let before = eth_house(&c).await;
    refused(
        &c,
        RECOVERED_EXECUTED,
        &recovered_executed_call(token, mined_gas()),
        "a recovery with its failed execution is taken only from an ambiguous withdrawal",
    )
    .await;
    assert_eq!(eth_house(&c).await, before, "no gas is booked");
    assert_eq!(w36_state(&c).await, json!("in_flight"));
    taken(&c, RECOVERED, &recovered_call(token, mined_gas())).await;
    assert_eq!(
        w36_state(&c).await,
        json!("completed"),
        "R1x's own form, the completion, is taken on that path"
    );
}

/// Plan 1zzc section 15, E9 (issue #489, the Ethereum sequence): a signed, never-prepared bump
/// of an ambiguous withdrawal is mined and reverts; `recovered_executed` books its gas once and
/// keeps the hold through a replay, then the failure that names the execution returns the hold
/// once, and a snapshot restore keeps that.
#[tokio::test]
async fn an_unprepared_ethereum_bump_mined_and_reverted_while_ambiguous_ends_once_through_its_recovery_and_a_restart()
 {
    let (s, clock, token) = Box::pin(w36_ambiguous()).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let before = eth_house(&c).await;
    let answer = taken(
        &c,
        RECOVERED_EXECUTED,
        &recovered_executed_call(token, mined_gas()),
    )
    .await;
    let at = answer["position"].clone();
    let paid = before - i128::try_from(mined_fee()).expect("fee");
    assert_eq!(eth_house(&c).await, paid, "the gas is booked once");
    let (s, clock) = Box::pin(restarted(s, false)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    assert_eq!(
        (w36_state(&c).await, eth_house(&c).await),
        (json!("ambiguous"), paid),
        "a replay keeps the hold and books the gas once"
    );
    let token = lease(&c, HOLDER).await;
    answers_first(
        &c,
        RECOVERED_EXECUTED,
        &recovered_executed_call(token, mined_gas()),
        &at,
        "the recovery after a replay",
    )
    .await;
    let bump = w36_bump();
    let killer = json!({"block": block(MINED_AT.0, MINED_AT.1), "gas": null, "txid": bump["txid"]});
    let relates = leased(
        json!({"id": 36, "network_fee": "0", "proof": [
            {"attempt": 1, "spenders": [killer.clone()]},
            {"attempt": 2, "spenders": [killer]},
        ]}),
        token,
    );
    let failure = taken(&c, "/internal/v1/failed", &relates).await;
    let balance = user_balance_after(&c, failure["position"]["seq"].as_u64().expect("a seq")).await;
    assert_eq!(
        (balance["held"].as_str(), balance["available"].as_str()),
        (Some("0"), Some("23000000")),
        "the hold returns once: {balance}"
    );
    assert_eq!(eth_house(&c).await, paid, "the failure books no gas again");
    answers_first(
        &c,
        "/internal/v1/failed",
        &relates,
        &failure["position"],
        "the failure again",
    )
    .await;
    answers_first(
        &c,
        RECOVERED_EXECUTED,
        &recovered_executed_call(token, mined_gas()),
        &at,
        "the recovery after the failure that relates, answered before the ambiguous check",
    )
    .await;
    let watch = read(&c, format!("/internal/v1/watch?rail={USDT}")).await;
    let (s, clock) = Box::pin(restarted(s, true)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    assert_eq!(
        read(&c, format!("/internal/v1/watch?rail={USDT}")).await,
        watch,
        "a snapshot restore gives the same watch"
    );
    assert_eq!(
        w36_state(&c).await,
        json!("failed"),
        "after a restore the withdrawal is failed once"
    );
    let key = s.key(A001, Scope::Read, &[]).await;
    let (status, balance) = ticking(&clock, s.call(&key, "GET", "/v1/balance", Value::Null)).await;
    assert_eq!(status, 200, "{balance}");
    assert_eq!(
        (
            balance["usdt_held"].as_str(),
            balance["usdt_available"].as_str()
        ),
        (Some("0"), Some("23000000")),
        "the restored writer serves the hold returned once: {balance}"
    );
}

/// Plan 1zzc section 15, PR E review round 1 (P3-3): a `recovered` call of an attempt prepared and
/// completed through the ordinary routes, with its preparation's terms and its live completion's
/// fields and gas, answers that preparation with `first` false and writes nothing.
#[tokio::test]
async fn a_recovery_call_of_an_attempt_prepared_and_completed_by_the_ordinary_routes_answers_its_preparation()
 {
    let (s, clock) = Box::pin(rehearsal(56)).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let token = lease_at_fence_2(&c).await;
    let prepared = hj::line(REHEARSAL, 39)["body"].clone();
    let completed = hj::line(REHEARSAL, 54)["body"].clone();
    let mut body = leased(prepared.clone(), token);
    body.as_object_mut().expect("a body").remove("fence");
    body["landing"] = json!({
        "txid": completed["txid"], "block": completed["block"], "network_fee": completed["network_fee"],
    });
    body["gas"] = completed["gas"].clone();
    let at = json!({"generation": hj::line(REHEARSAL, 39)["gen"], "seq": 39});
    answers_first(
        &c,
        RECOVERED,
        &body,
        &at,
        "an ordinary preparation and its live completion",
    )
    .await;
}

/// Plan 1zzc section 15, PR E review round 1 (Codex P2): each refusal of a `recovered` call that
/// reaches the writer's preparation (no gas on Ethereum, gas above the bump's terms, a landing that
/// is not the bump's txid) leaves the journal's head and the watch as they were. What the
/// listener cannot show, the ledgers' clock, is pinned by the fbx-server tests.
#[tokio::test]
async fn the_refusals_that_reach_a_recoverys_preparation_leave_the_head_and_the_watch_as_they_were()
{
    let (s, clock, token) = Box::pin(w36_ambiguous()).await;
    let c = InProcess {
        s: &s,
        clock: &clock,
    };
    let watch = read(&c, format!("/internal/v1/watch?rail={USDT}")).await;
    let mut elsewhere = recovered_call(token, mined_gas());
    elsewhere["landing"]["txid"] = json!("7c".repeat(32));
    for (what, body, why) in [
        (
            "no gas on Ethereum",
            recovered_call(token, Value::Null),
            "carries its gas",
        ),
        (
            "gas above the bump's terms",
            recovered_call(token, gas(BUMP_GAS + 1, MINED.1)),
            "gas used above",
        ),
        (
            "a landing that is not the bump's txid",
            elsewhere,
            "a txid other than the attempt's",
        ),
    ] {
        refused(&c, RECOVERED, &body, why).await;
        assert_eq!(
            read(&c, format!("/internal/v1/watch?rail={USDT}")).await,
            watch,
            "{what}: the watch is as it was"
        );
    }
}
