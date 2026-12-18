//! Plan 1zs slice 2: the age of an authorized but unprepared attempt, R1, R1x, R2 and R3.

use super::*;

fn minutes(n: u64) -> u64 {
    n.saturating_mul(60).saturating_mul(1_000_000)
}

fn after(time: UtcMicros, n: u64) -> UtcMicros {
    UtcMicros::new(time.get().saturating_add(minutes(n)))
}

/// The mainnet vectors' first `prefix` records written again on a fresh chain, then `planted`
/// appended at the times given, so the planted records' hashes follow the journal's own.
fn journal(prefix: usize, planted: &[(UtcMicros, Option<AccountId>, Body)]) -> Vec<Record> {
    let records = pilot_records();
    let launch = &records[0];
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &launch.body
    else {
        panic!("launch")
    };
    let (mut chain, first) = fbx_journal::Chain::launch_format_2(
        launch.position.generation(),
        launch.time,
        2,
        terms.clone(),
    )
    .expect("chain");
    let mut out = vec![first];
    for r in &records[1..prefix] {
        out.push(
            chain
                .append(r.time, r.account, r.body.clone())
                .expect("a vector record appends"),
        );
    }
    assert_eq!(out, records[..prefix], "the vectors append again unchanged");
    for (time, account, body) in planted {
        out.push(
            chain
                .append(*time, *account, body.clone())
                .expect("a planted record appends"),
        );
    }
    out
}

/// The vectors' Bitcoin send of withdrawal 27, authorized at `record_at(28)` and prepared at
/// `record_at(29)`, as the writer's own state holds it just after its authorization.
fn btc_send() -> (Ledgers, CustodyEvent, UtcMicros) {
    let auth = record_at(28);
    let prep = record_at(29);
    let time = auth.time;
    let mut l = pilot_ledgers();
    l.withdrawals.insert(
        27,
        Withdrawal {
            operation: Operation::Withdrawal,
            account: AccountId::new(0xa001),
            client_id: 1,
            rail: "BTC/bitcoin".to_owned(),
            asset: Asset::Btc,
            to: BTC_WALLET.to_owned(),
            amount: 20000,
            held: 20000,
            state: State::Requested,
            attempts: BTreeMap::new(),
            authorized: BTreeMap::new(),
            broadcasts: Vec::new(),
            completions: Vec::new(),
            paid_twice: Vec::new(),
            failures: Vec::new(),
            resolutions: Vec::new(),
            touched: 0,
            reopenings: BTreeMap::new(),
        },
    );
    l.key_state.wallets.insert(
        ("BTC/bitcoin".to_owned(), BTC_WALLET.to_owned()),
        InventoryWallet {
            state: WalletStatus::Active,
            added: time,
            active_at: time,
            recovery: None,
            events: Vec::new(),
        },
    );
    l.houses.insert(
        ("BTC/bitcoin".to_owned(), BTC_HOUSE.to_owned()),
        auth.position,
    );
    let Body::Custody(event) = &auth.body else {
        panic!("authorization")
    };
    l.inventory_transition(event, auth.position, time)
        .expect("authorization");
    let Body::Custody(prep_event) = &prep.body else {
        panic!("preparation")
    };
    (l, prep_event.clone(), time)
}

fn pause() -> Body {
    let (_, body) = zr::changed(&record_at(42), &[], |body| {
        body["rail"] = "BTC/bitcoin".into();
        body["cause"] = "node".into();
    });
    body
}

#[test]
fn a_preparation_61_minutes_after_its_authorization_is_refused() {
    let (l, prep, time) = btc_send();
    let refused = l
        .prepare_event_check(&prep, after(time, 61))
        .expect_err("R1 refuses a send prepared 61 minutes after its authorization");
    assert!(
        refused.to_string().contains("more than 60 minutes"),
        "{refused}"
    );
}

#[test]
fn a_preparation_59_minutes_after_is_taken_under_a_new_holders_token() {
    let (mut l, prep, time) = btc_send();
    let mut newer = prep.clone();
    let CustodyEvent::Pilot(pilot) = &mut newer else {
        panic!("pilot")
    };
    let fbx_journal::PilotEvent::Prepared { fence, .. } = pilot.as_mut() else {
        panic!("prepared")
    };
    *fence = 3;
    l.key_state.highest_fence = 3;
    l.prepare_event_check(&newer, after(time, 59))
        .expect("59 minutes is inside the age under the new holder's token");
    let mut stale = newer.clone();
    let CustodyEvent::Pilot(pilot) = &mut stale else {
        panic!("pilot")
    };
    let fbx_journal::PilotEvent::Prepared { fence, .. } = pilot.as_mut() else {
        panic!("prepared")
    };
    *fence = 2;
    let refused = l
        .prepare_event_check(&stale, after(time, 59))
        .expect_err("the old holder's token is stale");
    assert!(refused.to_string().contains("stale fence"), "{refused}");
}

#[test]
fn a_mined_expired_send_is_refused_while_the_rail_is_open() {
    let (mut l, prep, time) = btc_send();
    l.withdrawals.get_mut(&27).expect("withdrawal").state = State::InFlight;
    let refused = l
        .prepare_event_check(&prep, after(time, 61))
        .expect_err("R1x needs a paused rail, so an open rail still refuses the age");
    assert!(
        refused.to_string().contains("more than 60 minutes"),
        "{refused}"
    );
}

/// R1 to R3 apply to withdrawals only (plan 1zs section 0, "House operations"): a house
/// operation's every transaction pays only our own address, so its age decides nothing.
#[test]
fn an_expired_house_send_is_still_prepared() {
    let (mut l, prep, time) = btc_send();
    l.withdrawals.get_mut(&27).expect("withdrawal").operation = Operation::Sweep {
        source: BTC_WALLET.to_owned(),
    };
    l.prepare_event_check(&prep, after(time, 61))
        .expect("R1 does not expire a house operation's send");
}

#[test]
fn a_house_send_past_the_age_is_not_a_recovery_preparation() {
    let (mut l, prep, time) = btc_send();
    l.withdrawals.get_mut(&27).expect("withdrawal").operation = Operation::Sweep {
        source: BTC_WALLET.to_owned(),
    };
    l.inventory_tick(after(time, 90));
    l.prepare_check(27, 1, AttemptKind::Send)
        .expect("a house send prepares");
    l.prepared(&prep, Position::new(Generation::new(0), 40))
        .expect("the house send is journaled");
    let CustodyEvent::Pilot(pilot) = &prep else {
        panic!("pilot")
    };
    let fbx_journal::PilotEvent::Prepared { base, .. } = pilot.as_ref() else {
        panic!("prepared")
    };
    let CustodyEvent::WithdrawalPrepared { txid, .. } = base.as_ref() else {
        panic!("prepared")
    };
    l.sent_check(27, 1, txid)
        .expect("a house send past the age is not a recovery preparation");
}

/// A send in flight and a bump authorized but not prepared, so the bump can expire.
fn send_with_unprepared_bump() -> Ledgers {
    let mut l = live_send_and_bump();
    let w = l.withdrawals.get_mut(&1).expect("withdrawal");
    w.attempts.remove(&2);
    w.state = State::InFlight;
    l
}

#[test]
fn after_expiry_only_a_cancel_is_authorized() {
    let mut l = send_with_unprepared_bump();
    let time = record_at(28).time;
    l.inventory_tick(after(time, 61));
    let refused = authorize(
        &mut l,
        1,
        3,
        1,
        "bump",
        fbx_journal::InputsOrNonce::Nonce(7),
    )
    .expect_err("R2 refuses a bump after an expired attempt");
    assert!(refused.to_string().contains("only a cancel"), "{refused}");
    authorize(
        &mut l,
        1,
        3,
        1,
        "cancel",
        fbx_journal::InputsOrNonce::Nonce(7),
    )
    .expect("R2 takes a cancel");
}

#[test]
fn a_new_request_on_the_rail_waits_until_the_expired_withdrawal_ends() {
    let (mut l, _prep, time) = btc_send();
    let later = after(time, 61);
    assert!(
        !l.rail_expired("BTC/bitcoin", time),
        "an attempt inside its age does not block its rail"
    );
    assert!(
        l.rail_expired("BTC/bitcoin", later),
        "R3 blocks the rail while a withdrawal has an expired attempt"
    );
    assert!(
        !l.rail_expired("USDT/ethereum", later),
        "R3 is per rail, not per exchange"
    );
    l.withdrawals.get_mut(&27).expect("withdrawal").state = State::Failed;
    assert!(
        !l.rail_expired("BTC/bitcoin", later),
        "the rail's wait lifts when the expired withdrawal ends"
    );
}

#[test]
fn the_cancel_then_a_failure_with_its_proof_ends_it_and_lifts_the_wait() {
    let (mut l, _prep, time) = btc_send();
    let later = after(time, 61);
    assert!(l.rail_expired("BTC/bitcoin", later));
    l.withdrawals.get_mut(&27).expect("withdrawal").state = State::Failed;
    assert!(
        !l.rail_expired("BTC/bitcoin", later),
        "a failure ends the withdrawal and lifts R3"
    );
}

#[test]
fn a_snapshot_is_written_once_an_expired_withdrawal_ends_and_cannot_reopen() {
    let (mut l, _prep, time) = btc_send();
    l.inventory_tick(after(time, 90));
    l.inventory_tick(after(time, 61));
    assert!(
        l.holds_expiry_clock(),
        "an open withdrawal's expired attempt holds the expiry clock across a step back"
    );
    l.withdrawals.get_mut(&27).expect("withdrawal").state = State::Failed;
    assert!(
        !l.holds_expiry_clock(),
        "a failed withdrawal with no live completion and no not-paid resolution never reopens"
    );
}

#[tokio::test]
async fn a_recovery_preparation_holds_the_clock_after_its_withdrawal_ends() {
    let time = record_at(29).time;
    let at = after(time, 61);
    let account = record_at(29).account;
    let records = journal(
        29,
        &[
            (time, None, pause()),
            (at, account, record_at(29).body.clone()),
            (at, account, record_at(32).body.clone()),
            (at, record_at(33).account, record_at(33).body.clone()),
            (at, record_at(34).account, record_at(34).body.clone()),
        ],
    );
    let (_, mut book) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("R1x takes the mined send and its completion together");
    let l = book.ledgers.as_mut().expect("the journal holds ledgers");
    let w = l.withdrawals.get_mut(&27).expect("withdrawal");
    w.state = State::Failed;
    w.completions.clear();
    w.resolutions.clear();
    assert!(
        !w.is_open() && !w.may_reopen(),
        "the withdrawal has ended and cannot reopen"
    );
    assert!(
        l.holds_expiry_clock(),
        "a restore could rebuild its recovery preparation as ordinary, and a broadcast of it is checked in any state"
    );
}

#[test]
fn a_recovery_preparation_from_in_flight_to_a_since_removed_wallet_is_taken() {
    let (mut l, prep, time) = btc_send();
    l.withdrawals.get_mut(&27).expect("withdrawal").state = State::InFlight;
    l.key_state
        .wallets
        .get_mut(&("BTC/bitcoin".to_owned(), BTC_WALLET.to_owned()))
        .expect("wallet")
        .state = WalletStatus::Removed;
    l.set_flag("BTC/bitcoin", RailFlag::Paused, true);
    let later = after(time, 61);
    l.inventory_tick(later);
    l.prepare_check(27, 1, AttemptKind::Send)
        .expect("the state machine takes a recovery preparation from in_flight");
    l.prepare_event_check(&prep, later)
        .expect("R1x checks the destination at its authorization, not now");
    l.prepared(&prep, Position::new(Generation::new(0), 40))
        .expect("the recovery preparation is journaled");
    assert!(
        l.rail_expired("BTC/bitcoin", later),
        "R3 stays until the withdrawal ends"
    );
}

#[test]
fn r1x_is_refused_with_two_live_nonces() {
    let mut l = send_with_unprepared_bump();
    let time = record_at(28).time;
    let live = l
        .withdrawals
        .get(&1)
        .expect("withdrawal")
        .authorized
        .get(&2)
        .expect("authorization")
        .clone();
    let mut other = live;
    other.input = fbx_journal::InputsOrNonce::Nonce(8);
    l.withdrawals
        .get_mut(&1)
        .expect("withdrawal")
        .authorized
        .insert(3, other);
    l.auth_times.insert((1, 3), (time, time));
    let later = after(time, 61);
    l.inventory_tick(later);
    l.set_flag("USDT/ethereum", RailFlag::Paused, true);
    let w = l.withdrawals.get(&1).expect("withdrawal");
    assert!(l.authorization_expired(1, w, 2, later));
    assert!(
        !l.recovery_allowed(1, w, 2, later),
        "R1x refuses two live nonces"
    );
}

#[test]
fn two_live_nonces_need_two_cancels() {
    let mut l = live_send_and_bump();
    let time = record_at(28).time;
    let live = l
        .withdrawals
        .get(&1)
        .expect("withdrawal")
        .authorized
        .get(&2)
        .expect("authorization")
        .clone();
    let mut other = live;
    other.input = fbx_journal::InputsOrNonce::Nonce(8);
    l.withdrawals
        .get_mut(&1)
        .expect("withdrawal")
        .authorized
        .insert(3, other);
    l.auth_times.insert((1, 3), (time, time));
    l.key_state.highest_fence = 2;
    authorize(
        &mut l,
        1,
        4,
        2,
        "cancel",
        fbx_journal::InputsOrNonce::Nonce(7),
    )
    .expect("a cancel at the first live nonce");
    authorize(
        &mut l,
        1,
        5,
        2,
        "cancel",
        fbx_journal::InputsOrNonce::Nonce(8),
    )
    .expect("a cancel at the second live nonce");
}

#[test]
fn expiry_survives_a_clock_step_back() {
    let (mut l, prep, time) = btc_send();
    l.inventory_tick(after(time, 90));
    let refused = l
        .prepare_event_check(&prep, after(time, 1))
        .expect_err("a high-water time past the age keeps the attempt expired");
    assert!(
        refused.to_string().contains("more than 60 minutes"),
        "{refused}"
    );
}

#[test]
fn a_negative_age_is_zero() {
    let (l, prep, time) = btc_send();
    let before = UtcMicros::new(time.get().saturating_sub(minutes(30)));
    l.prepare_event_check(&prep, before)
        .expect("an age before the authorization is zero, not negative");
}

/// A journal database holding `records`, as a writer's lease reaches it: its own database on
/// the test server, dropped when the guard goes.
pub(super) async fn journal_db(records: &[Record]) -> (fbx_io::JournalDb, fbx_test_db::Dropped) {
    let base = std::env::var("FBX_TEST_DATABASE_URL")
        .expect("FBX_TEST_DATABASE_URL must name a PostgreSQL 17 superuser URL");
    let tag: u64 = rand::random();
    let name = format!("fbx_test_{tag:016x}");
    let (root, connection) = tokio_postgres::connect(&base, tokio_postgres::NoTls)
        .await
        .expect("PostgreSQL accepts the connection");
    tokio::spawn(connection);
    root.batch_execute(&format!("CREATE DATABASE {name}"))
        .await
        .expect("a test database");
    let dropped = fbx_test_db::Dropped::new(&base, &name);
    let (prefix, _) = base.rsplit_once('/').expect("a URL with a database");
    let admin_url = format!("{prefix}/{name}");
    let (mut admin, connection) = tokio_postgres::connect(&admin_url, tokio_postgres::NoTls)
        .await
        .expect("the database owner connects");
    tokio::spawn(connection);
    let role = format!("fbx_writer_{tag:016x}");
    let password = format!("pw{tag:016x}");
    fbx_io::install(&mut admin, &role, &password)
        .await
        .expect("install");
    fbx_test_db::freeze_lease_clock(&admin_url).await;
    let (scheme, rest) = admin_url.split_once("://").expect("a URL");
    let (_, host) = rest.split_once('@').expect("credentials");
    let mut db = fbx_io::JournalDb::connect(
        &format!("{scheme}://{role}:{password}@{host}"),
        "restore",
        fbx_budget::DEFAULT_LEASE,
    )
    .await
    .expect("the lease is free");
    db.append(records)
        .await
        .expect("the journal takes its records");
    (db, dropped)
}

fn clock_sample() -> Body {
    Body::ClockSample {
        offset_ns: 0,
        error_ns: 1,
    }
}

/// The authorization times the replayed or restored `book` holds.
fn auth_times(book: &crate::book::Book) -> BTreeMap<(u64, u64), (UtcMicros, UtcMicros)> {
    book.ledgers
        .as_ref()
        .expect("the book holds ledgers")
        .auth_times
        .clone()
}

/// The cut's encoding-4 and encoding-5 objects, decoded as a restore reads them, written by the
/// writer's own encoders.
async fn written_objects(records: &[Record]) -> [(&'static str, crate::encoding4::Value); 2] {
    let (chain, book) = crate::replay::replay(records, &mut Free)
        .await
        .expect("the journal replays to the snapshot's cut");
    let (_, mut pruned) = crate::replay::replay(records, &mut Free)
        .await
        .expect("the journal replays to the snapshot's cut again");
    pruned.switch_pruned();
    [
        (
            "encoding 4",
            crate::encoding4::decode(
                &crate::snapshot::encode_4(chain.head(), &book).expect("encoding 4 is written"),
            )
            .expect("encoding 4 decodes"),
        ),
        (
            "encoding 5",
            crate::encoding4::decode_5(
                &crate::snapshot::encode_5(chain.head(), &pruned).expect("encoding 5 is written"),
            )
            .expect("encoding 5 decodes"),
        ),
    ]
}

#[tokio::test]
async fn a_restore_computes_the_same_age() {
    let time = record_at(28).time;
    let prepared = (
        after(time, 61),
        record_at(29).account,
        record_at(29).body.clone(),
    );
    let stepped = journal(
        29,
        &[
            (after(time, 61), None, clock_sample()),
            (after(time, 30), None, clock_sample()),
        ],
    );
    let (chain, book) = crate::replay::replay(&stepped, &mut Free)
        .await
        .expect("the journal replays across the step back");
    let (_, mut pruned) = crate::replay::replay(&stepped, &mut Free)
        .await
        .expect("the journal replays across the step back again");
    pruned.switch_pruned();
    for (what, refused) in [
        (
            "encoding 4",
            crate::snapshot::encode_4(chain.head(), &book).err(),
        ),
        (
            "encoding 5",
            crate::snapshot::encode_5(chain.head(), &pruned).err(),
        ),
    ] {
        let refused =
            refused.unwrap_or_else(|| panic!("{what}: a cut after a step back is written"));
        assert!(
            refused
                .to_string()
                .contains("waits for plan 1zs's slice 15"),
            "{what}: {refused}"
        );
    }
    let records = journal(29, &[(after(time, 30), None, clock_sample()), prepared]);
    let cut = 30;
    let refused = crate::replay::replay(&records, &mut Free)
        .await
        .expect_err("full replay refuses a preparation 61 minutes after its authorization");
    assert!(
        refused.to_string().contains("more than 60 minutes"),
        "{refused}"
    );
    let (_, replayed) = crate::replay::replay(&records[..cut], &mut Free)
        .await
        .expect("the journal replays to the snapshot's cut");
    let objects = written_objects(&records[..cut]).await;
    let (mut db, _dropped) = journal_db(&records).await;
    for (what, object) in objects {
        let (head, restored) = crate::restore4::restore(&mut db, &object)
            .await
            .expect("the journal database answers")
            .unwrap_or_else(|why| panic!("{what}: a written snapshot is restored: {why}"));
        assert_eq!(
            auth_times(&restored),
            auth_times(&replayed),
            "{what}: a restore rebuilds each authorization's time and high-water time exactly"
        );
        let used = records[..cut]
            .iter()
            .map(|r| r.position.generation())
            .collect();
        let refused = crate::replay::replay_after(
            fbx_journal::Chain::resume(head, fbx_journal::RecordFormat::Two, None),
            restored,
            &records[cut..],
            &mut Free,
            used,
        )
        .await
        .expect_err("a restored writer refuses what full replay refuses");
        assert!(
            refused.to_string().contains("more than 60 minutes"),
            "{what}: {refused}"
        );
    }
}

#[tokio::test]
async fn a_closed_withdrawal_that_may_reopen_keeps_its_unprepared_bumps_clock() {
    let sent = record_at(31).time;
    let (account, bump) = zr::changed(&record_at(28), &[], |body| {
        body["attempt"] = 2.into();
        body["kind"] = "bump".into();
    });
    let completed = after(sent, 11);
    let records = journal(
        32,
        &[
            (after(sent, 1), account, bump),
            (after(sent, 101), None, clock_sample()),
            (completed, record_at(32).account, record_at(32).body.clone()),
            (completed, record_at(33).account, record_at(33).body.clone()),
            (completed, record_at(34).account, record_at(34).body.clone()),
            (after(sent, 201), None, clock_sample()),
        ],
    );
    let (chain, book) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("a bump is authorized in flight, and attempt 1 completes after a step back");
    let w = book
        .ledgers
        .as_ref()
        .expect("the journal holds ledgers")
        .withdrawals
        .get(&27)
        .expect("withdrawal");
    assert!(
        !w.is_open() && w.may_reopen() && !w.attempts.contains_key(&2),
        "the completed withdrawal may reopen and holds the unprepared bump"
    );
    let (_, mut pruned) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("the journal replays again");
    pruned.switch_pruned();
    let unguarded = [
        (
            "encoding 4",
            crate::encoding4::decode(
                &crate::encoding4::encode_state(
                    &crate::encoding4::state(chain.head(), &book).expect("the cut's state"),
                )
                .expect("the cut's state encodes"),
            )
            .expect("encoding 4 decodes"),
        ),
        (
            "encoding 5",
            crate::encoding4::decode_5(
                &crate::encoding4::encode_state_5(
                    &crate::encoding4::state_5(chain.head(), &pruned).expect("the cut's state"),
                )
                .expect("the cut's state encodes"),
            )
            .expect("encoding 5 decodes"),
        ),
    ];
    let (mut db, _dropped) = journal_db(&records).await;
    for (what, object) in unguarded {
        match crate::restore4::restore(&mut db, &object)
            .await
            .expect("the journal database answers")
        {
            Err(why) => assert!(why.contains("time_high"), "{what}: {why}"),
            Ok((_, restored)) => assert_eq!(
                auth_times(&restored),
                auth_times(&book),
                "{what}: a restore took a snapshot whose authorization times it rebuilt differently"
            ),
        }
    }
    for (what, refused) in [
        (
            "encoding 4",
            crate::snapshot::encode_4(chain.head(), &book).err(),
        ),
        (
            "encoding 5",
            crate::snapshot::encode_5(chain.head(), &pruned).err(),
        ),
    ] {
        let refused = refused.unwrap_or_else(|| {
            panic!("{what}: a closed withdrawal that may reopen with an unprepared bump is written")
        });
        assert!(
            refused
                .to_string()
                .contains("waits for plan 1zs's slice 15"),
            "{what}: {refused}"
        );
    }
}

#[tokio::test]
async fn a_snapshot_is_written_while_an_unprepared_authorizations_clock_is_the_covered_records() {
    let time = record_at(28).time;
    let records = journal(29, &[(after(time, 30), None, clock_sample())]);
    let written = written_objects(&records).await;
    assert_eq!(written.len(), 2, "both encodings write the cut");
}

#[tokio::test]
async fn a_restore_passes_over_a_snapshot_whose_custody_records_show_a_step_back() {
    let time = record_at(28).time;
    let (_, usdt_pause) = zr::changed(&record_at(42), &[], |body| {
        body["rail"] = "USDT/ethereum".into();
        body["cause"] = "node".into();
    });
    let records = journal(
        29,
        &[
            (after(time, 61), None, usdt_pause),
            (after(time, 30), None, clock_sample()),
        ],
    );
    let (chain, book) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("the journal replays across the step back");
    crate::snapshot::encode_4(chain.head(), &book)
        .expect_err("the writer refuses a cut after a step back");
    let unguarded = crate::encoding4::decode(
        &crate::encoding4::encode_state(
            &crate::encoding4::state(chain.head(), &book).expect("the cut's state"),
        )
        .expect("the cut's state encodes"),
    )
    .expect("the object decodes");
    let (mut db, _dropped) = journal_db(&records).await;
    let Err(why) = crate::restore4::restore(&mut db, &unguarded)
        .await
        .expect("the journal database answers")
    else {
        panic!("a restore took a snapshot the writer refuses")
    };
    assert!(why.contains("time_high"), "{why}");
}

#[tokio::test]
async fn a_mined_expired_send_is_prepared_from_chain_bytes_while_paused_and_completed() {
    let time = record_at(29).time;
    let at = after(time, 61);
    let account = record_at(29).account;
    let records = journal(
        29,
        &[
            (time, None, pause()),
            (at, account, record_at(29).body.clone()),
            (at, account, record_at(32).body.clone()),
            (at, record_at(33).account, record_at(33).body.clone()),
            (at, record_at(34).account, record_at(34).body.clone()),
        ],
    );
    crate::replay::replay(&records, &mut Free)
        .await
        .expect("R1x takes the mined send and its completion together");
}

#[tokio::test]
async fn an_encoding_5_snapshot_waits_for_slice_15_while_an_authorization_is_unprepared() {
    let time = record_at(28).time;
    let records = journal(
        29,
        &[
            (after(time, 61), None, clock_sample()),
            (after(time, 30), None, clock_sample()),
        ],
    );
    let (chain, mut book) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("the journal replays to its unprepared authorization, after a step back");
    book.switch_pruned();
    let refused = crate::snapshot::encode_5(chain.head(), &book)
        .expect_err("an unprepared authorization's high-water time waits for slice 15's encoding");
    assert!(
        refused.to_string().contains(
            "a snapshot of an unprepared send or bump or a recovery preparation waits for plan 1zs's slice 15"
        ),
        "{refused}"
    );
}

#[tokio::test]
async fn a_snapshot_waits_for_slice_15_after_a_recovery_preparation() {
    let time = record_at(29).time;
    let at = after(time, 61);
    let account = record_at(29).account;
    let records = journal(
        29,
        &[
            (time, None, pause()),
            (at, account, record_at(29).body.clone()),
            (at, account, record_at(32).body.clone()),
            (at, record_at(33).account, record_at(33).body.clone()),
            (at, record_at(34).account, record_at(34).body.clone()),
        ],
    );
    let (chain, book) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("R1x takes the mined send and its completion together");
    let refused = crate::snapshot::encode_4(chain.head(), &book)
        .expect_err("a recovery preparation's high-water time waits for slice 15's encoding");
    assert!(
        refused
            .to_string()
            .contains("waits for plan 1zs's slice 15"),
        "{refused}"
    );
}

#[tokio::test]
async fn a_recovery_preparation_without_its_final_completion_in_the_same_transaction_is_refused() {
    let time = record_at(29).time;
    let records = journal(
        29,
        &[
            (time, None, pause()),
            (
                after(time, 61),
                record_at(29).account,
                record_at(29).body.clone(),
            ),
        ],
    );
    let refused = crate::replay::replay(&records, &mut Free)
        .await
        .expect_err("R1x refuses a recovery preparation without its completion");
    assert!(
        refused
            .to_string()
            .contains("only with its final completion"),
        "{refused}"
    );
}

#[test]
fn a_recovery_preparation_is_never_broadcast_after_resume_and_keeps_r3() {
    let (mut l, prep, time) = btc_send();
    let later = after(time, 61);
    l.set_flag("BTC/bitcoin", RailFlag::Paused, true);
    l.inventory_tick(later);
    l.prepare_check(27, 1, AttemptKind::Send)
        .expect("the state machine takes an expired send while paused");
    l.prepare_event_check(&prep, later)
        .expect("R1x takes the expired send while paused");
    l.prepared(&prep, Position::new(Generation::new(0), 40))
        .expect("the recovery preparation is journaled");
    l.set_flag("BTC/bitcoin", RailFlag::Paused, false);
    assert!(
        l.rail_expired("BTC/bitcoin", later),
        "R3 stays while the recovery preparation's withdrawal is open"
    );
    let refused = l
        .broadcast_check(27, 1)
        .expect_err("a recovery preparation is never broadcast, even after resume");
    assert!(refused.to_string().contains("never broadcast"), "{refused}");
    l.withdrawals.get_mut(&27).expect("withdrawal").state = State::Completed;
    assert!(
        !l.rail_expired("BTC/bitcoin", later),
        "R3 lifts when the withdrawal ends"
    );
}
