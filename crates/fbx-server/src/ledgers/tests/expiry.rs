//! Plan 1zs slice 2: the age of an authorized but unprepared attempt, R1, R1x, R2 and R3.

use super::*;

fn minutes(n: u64) -> u64 {
    n.saturating_mul(60).saturating_mul(1_000_000)
}

fn after(time: UtcMicros, n: u64) -> UtcMicros {
    UtcMicros::new(time.get().saturating_add(minutes(n)))
}

/// Whether a `withdrawal_reopened` could open it again ([`Ledgers::reopen_check`]): a
/// completed withdrawal's live completion, or a not-paid resolution not yet reopened whose
/// failure was not ambiguous.
fn may_reopen(w: &Withdrawal) -> bool {
    (w.state == State::Completed && w.completions.iter().any(|o| o.ended.is_none()))
        || w.resolutions
            .iter()
            .any(|r| !r.paid && r.ended.is_none() && r.before != State::Ambiguous)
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
    assert_eq!(
        written_times(&l, 27, 1),
        (time, after(time, 90)),
        "an open withdrawal's expired attempt carries its high-water time across a step back"
    );
    l.withdrawals.get_mut(&27).expect("withdrawal").state = State::Failed;
    assert_eq!(
        written_times(&l, 27, 1),
        (time, after(time, 90)),
        "a failed withdrawal's attempt keeps the high-water time it stopped at"
    );
}

/// The `time` and `time_high` the pilot map's `authorizations` entry of (`id`, `attempt`)
/// carries.
fn written_times(l: &Ledgers, id: u64, attempt: u64) -> (UtcMicros, UtcMicros) {
    let entries = l.authorizations_value().expect("the authorizations encode");
    let entry = crate::encoding4::list(&entries)
        .iter()
        .find(|e| {
            let (keys, _) = crate::encoding4::pair(e);
            keys[0] == crate::encoding4::Value::Int(id.into())
                && keys[1] == crate::encoding4::Value::Int(attempt.into())
        })
        .expect("the authorization is written");
    let (_, a) = crate::encoding4::pair(entry);
    let at = |key: &str| {
        let crate::encoding4::Value::Int(n) = crate::encoding4::get(a, key) else {
            panic!("the authorization carries its {key}")
        };
        UtcMicros::new(u64::try_from(*n).expect("a time"))
    };
    (at("time"), at("time_high"))
}

#[tokio::test]
async fn a_recovery_preparation_keeps_its_mark_in_the_snapshot_after_its_withdrawal_ends() {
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
        !w.is_open() && !may_reopen(w),
        "the withdrawal has ended and cannot reopen"
    );
    let (written, high) = written_times(l, 27, 1);
    assert!(
        high.get().saturating_sub(written.get()) > minutes(60),
        "the snapshot carries the recovery preparation's frozen high-water time, so a restore classes it as replay does"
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
    let (db, dropped, _, _) = journal_db_urls(records).await;
    (db, dropped)
}

/// [`journal_db`], with the database owner's URL and the writer's; the records go in in pages of
/// `REPLAY_CHUNK`, each append within the statement bound.
async fn journal_db_urls(
    records: &[Record],
) -> (fbx_io::JournalDb, fbx_test_db::Dropped, String, String) {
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
    let writer_url = format!("{scheme}://{role}:{password}@{host}");
    let mut db = fbx_io::JournalDb::connect(&writer_url, "restore", fbx_budget::DEFAULT_LEASE)
        .await
        .expect("the lease is free");
    for chunk in records.chunks(fbx_budget::REPLAY_CHUNK) {
        db.append(chunk)
            .await
            .expect("the journal takes its records");
    }
    (db, dropped, admin_url, writer_url)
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
    let stepped_objects = [
        (
            "encoding 4",
            crate::encoding4::decode(
                &crate::snapshot::encode_4(chain.head(), &book)
                    .expect("encoding 4 writes a cut after a step back"),
            )
            .expect("encoding 4 decodes"),
        ),
        (
            "encoding 5",
            crate::encoding4::decode_5(
                &crate::snapshot::encode_5(chain.head(), &pruned)
                    .expect("encoding 5 writes a cut after a step back"),
            )
            .expect("encoding 5 decodes"),
        ),
    ];
    let (mut stepped_db, _stepped_dropped) = journal_db(&stepped).await;
    for (what, object) in stepped_objects {
        let (_, restored) = restored(&mut stepped_db, what, &object).await;
        assert_eq!(
            auth_times(&restored),
            auth_times(&book),
            "{what}: a restore takes the cut's high-water time of 61 minutes"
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
        !w.is_open() && may_reopen(w) && !w.attempts.contains_key(&2),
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
    let written = [
        (
            "encoding 4",
            crate::encoding4::decode(
                &crate::snapshot::encode_4(chain.head(), &book)
                    .expect("a closed withdrawal that may reopen is written"),
            )
            .expect("encoding 4 decodes"),
        ),
        (
            "encoding 5",
            crate::encoding4::decode_5(
                &crate::snapshot::encode_5(chain.head(), &pruned)
                    .expect("a closed withdrawal that may reopen is written"),
            )
            .expect("encoding 5 decodes"),
        ),
    ];
    for (what, object) in written {
        let (_, restored) = restored(&mut db, what, &object).await;
        assert_eq!(
            auth_times(&restored),
            auth_times(&book),
            "{what}: a restore keeps the unprepared bump's clock where it stopped"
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
async fn a_restore_takes_a_snapshot_whose_custody_records_show_a_step_back() {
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
    let written = crate::encoding4::decode(
        &crate::snapshot::encode_4(chain.head(), &book)
            .expect("the writer writes a cut after a step back"),
    )
    .expect("the object decodes");
    let (mut db, _dropped) = journal_db(&records).await;
    let (head, restored) = restored(&mut db, "encoding 4", &written).await;
    assert_eq!(auth_times(&restored), auth_times(&book));
    assert_eq!(
        crate::encoding4::state(head, &restored).expect("the restored state"),
        written,
        "the restored writer's state is the snapshot's"
    );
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
async fn an_encoding_5_snapshot_is_written_while_an_authorization_is_unprepared() {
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
    let written = crate::encoding4::decode_5(
        &crate::snapshot::encode_5(chain.head(), &book)
            .expect("an unprepared authorization's high-water time is written"),
    )
    .expect("encoding 5 decodes");
    let (mut db, _dropped) = journal_db(&records).await;
    let (head, restored) = restored(&mut db, "encoding 5", &written).await;
    assert_eq!(auth_times(&restored), auth_times(&book));
    assert_eq!(
        crate::encoding4::state_5(head, &restored).expect("the restored state"),
        written,
        "the restored writer's state is the snapshot's"
    );
}

#[tokio::test]
async fn a_snapshot_after_a_recovery_preparation_is_written_and_restored_with_its_mark() {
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
    let (_, book) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("R1x takes the mined send and its completion together");
    let (mut db, _dropped) = journal_db(&records).await;
    for (what, object) in written_objects(&records).await {
        let (_, restored) = restored(&mut db, what, &object).await;
        assert_eq!(auth_times(&restored), auth_times(&book), "{what}");
        let refused = restored
            .ledgers
            .as_ref()
            .expect("the restored book holds ledgers")
            .broadcast_check(27, 1)
            .expect_err("a restored recovery preparation is never broadcast");
        assert!(
            refused.to_string().contains("never broadcast"),
            "{what}: {refused}"
        );
    }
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

/// The writer `object` restores against the journal in `db`, which a test expects it to take.
async fn restored(
    db: &mut fbx_io::JournalDb,
    what: &str,
    object: &crate::encoding4::Value,
) -> (fbx_journal::Checkpoint, crate::book::Book) {
    crate::restore4::restore(db, object)
        .await
        .expect("the journal database answers")
        .unwrap_or_else(|why| panic!("{what}: a written snapshot is restored: {why}"))
}

/// `records` after `cut`, replayed on a writer restored at `head`.
async fn tail(
    head: fbx_journal::Checkpoint,
    book: crate::book::Book,
    records: &[Record],
    cut: usize,
) -> Result<(fbx_journal::Chain, crate::book::Book), crate::error::WriterError> {
    let used = records[..cut]
        .iter()
        .map(|r| r.position.generation())
        .collect();
    crate::replay::replay_after(
        fbx_journal::Chain::resume(head, fbx_journal::RecordFormat::Two, None),
        book,
        &records[cut..],
        &mut Free,
        used,
    )
    .await
}

/// A time `n` minutes after `time`, or before it when `n` is negative.
fn shifted(time: UtcMicros, n: i64) -> UtcMicros {
    let micros = minutes(n.unsigned_abs());
    UtcMicros::new(
        if n < 0 {
            time.get().checked_sub(micros)
        } else {
            time.get().checked_add(micros)
        }
        .expect("a time"),
    )
}

/// The owner wallets the replayed or restored `book` holds.
fn wallets(book: &crate::book::Book) -> BTreeMap<(String, String), InventoryWallet> {
    book.ledgers
        .as_ref()
        .expect("the book holds ledgers")
        .key_state
        .wallets
        .clone()
}

/// The mainnet vectors' wallets, added at 00:02 and 00:03 and active 24 hours later, with a
/// record past `active_at` and a clock step back to an hour after the add: replay has them
/// active, and no custody record shows it.
fn stepped_wallets() -> Vec<Record> {
    let added = record_at(10).time;
    journal(
        14,
        &[
            (after(added, 24 * 60 + 28), None, clock_sample()),
            (after(added, 60), None, clock_sample()),
        ],
    )
}

#[tokio::test]
async fn a_restore_keeps_an_authorizations_high_water_time_after_a_clock_step_back() {
    let time = record_at(28).time;
    let records = journal(
        29,
        &[
            (after(time, 61), None, clock_sample()),
            (after(time, 30), None, clock_sample()),
            (
                after(time, 30),
                record_at(29).account,
                record_at(29).body.clone(),
            ),
        ],
    );
    let cut = 31;
    let refused = crate::replay::replay(&records, &mut Free)
        .await
        .expect_err("full replay keeps the high-water time at 61 minutes after the step back");
    assert!(
        refused.to_string().contains("more than 60 minutes"),
        "{refused}"
    );
    let (_, replayed) = crate::replay::replay(&records[..cut], &mut Free)
        .await
        .expect("the journal replays to the snapshot's cut");
    let (mut db, _dropped) = journal_db(&records).await;
    for (what, object) in written_objects(&records[..cut]).await {
        let (head, book) = restored(&mut db, what, &object).await;
        assert_eq!(
            auth_times(&book).get(&(27, 1)),
            Some(&(time, after(time, 61))),
            "{what}: the restore keeps the high-water time of 61 minutes, not the covered record's 30"
        );
        assert_eq!(auth_times(&book), auth_times(&replayed), "{what}");
        let refused = tail(head, book, &records, cut)
            .await
            .expect_err("a restored writer refuses the preparation at 30 minutes");
        assert!(
            refused.to_string().contains("more than 60 minutes"),
            "{what}: {refused}"
        );
    }
}

#[tokio::test]
async fn a_restore_after_a_clock_step_back_keeps_a_pending_wallet_active() {
    let records = stepped_wallets();
    let (_, replayed) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("the wallets' journal replays across the step back");
    let active = wallets(&replayed);
    assert!(
        active.len() == 3 && active.values().all(|w| w.state == WalletStatus::Active),
        "replay has every wallet active: {active:?}"
    );
    let (mut db, _dropped) = journal_db(&records).await;
    for (what, object) in written_objects(&records).await {
        let (_, book) = restored(&mut db, what, &object).await;
        assert_eq!(
            wallets(&book),
            active,
            "{what}: the restore uses the snapshot and keeps each wallet active, as replay does"
        );
    }
}

#[tokio::test]
async fn a_snapshot_with_an_unprepared_authorization_is_written_and_restored() {
    let time = record_at(28).time;
    let records = journal(
        29,
        &[
            (after(time, 61), None, clock_sample()),
            (after(time, 30), None, clock_sample()),
        ],
    );
    let (_, replayed) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("the journal replays to its unprepared authorization, after a step back");
    let (mut db, _dropped) = journal_db(&records).await;
    for (what, object) in written_objects(&records).await {
        let (head, book) = restored(&mut db, what, &object).await;
        assert_eq!(auth_times(&book), auth_times(&replayed), "{what}");
        assert_eq!(wallets(&book), wallets(&replayed), "{what}");
        let again = if what == "encoding 4" {
            crate::encoding4::state(head, &book)
        } else {
            crate::encoding4::state_5(head, &book)
        }
        .expect("the restored state");
        assert_eq!(
            again, object,
            "{what}: the restored writer's state is the snapshot's"
        );
    }
}

/// `object` with the pilot map entry `list` keyed `keys` changed by `change`, written again
/// through encoding 4's own checks.
fn planted_raw(
    object: &crate::encoding4::Value,
    list: &str,
    keys: &[crate::encoding4::Value],
    change: impl FnOnce(&mut BTreeMap<String, crate::encoding4::Value>),
) -> crate::encoding4::Value {
    use crate::encoding4::Value;
    let mut object = object.clone();
    let Value::Map(root) = &mut object else {
        panic!("a snapshot map")
    };
    let Some(Value::Map(pilot)) = root.get_mut("pilot") else {
        panic!("a pilot map")
    };
    let Some(Value::Array(entries)) = pilot.get_mut(list) else {
        panic!("the pilot map's {list}")
    };
    let entry = entries
        .iter_mut()
        .find_map(|e| match e {
            Value::Array(fields) if fields[..keys.len()] == *keys => fields.last_mut(),
            _ => None,
        })
        .expect("the entry");
    let Value::Map(fields) = entry else {
        panic!("an entry map")
    };
    change(fields);
    object
}

/// `object` with the pilot map entry `list` keyed `keys` changed by `change`, written again
/// through encoding 4's own checks.
fn planted(
    object: &crate::encoding4::Value,
    list: &str,
    keys: &[crate::encoding4::Value],
    change: impl FnOnce(&mut BTreeMap<String, crate::encoding4::Value>),
) -> crate::encoding4::Value {
    let object = planted_raw(object, list, keys, change);
    crate::encoding4::decode(&crate::encoding4::encode_state(&object).expect("the plant encodes"))
        .expect("the plant decodes")
}

#[tokio::test]
async fn a_snapshot_whose_high_water_time_is_below_the_journals_is_refused() {
    use crate::encoding4::Value;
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
    let written = crate::encoding4::decode(
        &crate::snapshot::encode_4(chain.head(), &book).expect("the cut is written"),
    )
    .expect("the object decodes");
    let (mut db, _dropped) = journal_db(&records).await;
    restored(&mut db, "the written object", &written).await;
    let micros = |t: UtcMicros| Value::Int(t.get().into());
    let wallet = wallets(&book)
        .into_iter()
        .find(|((rail, _), _)| rail == "USDT/ethereum")
        .map(|((rail, address), _)| [Value::Text(rail), Value::Text(address)])
        .expect("the USDT wallet");
    for (what, plant) in [
        (
            "an authorization's time_high below the custody record at 61 minutes",
            planted(
                &written,
                "authorizations",
                &[Value::Int(27), Value::Int(1)],
                |a| {
                    a.insert("time_high".to_owned(), micros(after(time, 30)));
                },
            ),
        ),
        (
            "a wallet's time_high below the custody record at 61 minutes",
            planted(&written, "owner_wallets", &wallet, |w| {
                w.insert(
                    "time_high".to_owned(),
                    micros(UtcMicros::new(after(time, 61).get().saturating_sub(1))),
                );
            }),
        ),
    ] {
        let Err(why) = crate::restore4::restore(&mut db, &plant)
            .await
            .expect("the journal database answers")
        else {
            panic!("{what}: a restore took it")
        };
        assert!(
            why.contains("time_high") && why.contains("below"),
            "{what}: {why}"
        );
    }
}

/// A pinned xorshift64 stream: `count` offsets in minutes, each `low` plus the draw modulo
/// `span`.
fn offsets(state: &mut u64, count: usize, span: u64, low: i64) -> Vec<i64> {
    (0..count)
        .map(|_| {
            *state ^= *state << 13;
            *state ^= *state >> 7;
            *state ^= *state << 17;
            i64::try_from(state.checked_rem(span).expect("a span above 0"))
                .expect("a span")
                .checked_add(low)
                .expect("an offset")
        })
        .collect()
}

#[tokio::test]
async fn a_restore_and_a_full_replay_agree_on_every_clock_derived_state() {
    let mut seed = 2_u64;
    let ages = offsets(&mut seed, 6, 121, -30);
    let activations = offsets(&mut seed, 6, 181, -90);
    assert_eq!(
        (ages.as_slice(), activations.as_slice()),
        (
            &[16, 59, -5, 70, 10, -22][..],
            &[-17, 62, -65, -50, -88, 3][..]
        ),
        "the pinned seed plants a step back past each threshold"
    );
    let authorized = record_at(28).time;
    let mut aging: Vec<(UtcMicros, Option<AccountId>, Body)> = ages
        .iter()
        .map(|n| (shifted(authorized, *n), None, clock_sample()))
        .collect();
    aging.push((
        after(authorized, 1),
        record_at(29).account,
        record_at(29).body.clone(),
    ));
    let active_at = after(record_at(10).time, 24 * 60);
    let waking: Vec<(UtcMicros, Option<AccountId>, Body)> = activations
        .iter()
        .map(|n| (shifted(active_at, *n), None, clock_sample()))
        .collect();
    for (prefix, records) in [(29, journal(29, &aging)), (14, journal(14, &waking))] {
        let full = crate::replay::replay(&records, &mut Free).await;
        let mut full_5 = crate::replay::replay(&records, &mut Free).await;
        if let Ok((_, book)) = full_5.as_mut() {
            book.switch_pruned();
        }
        let (mut db, _dropped) = journal_db(&records).await;
        for cut in prefix..records.len() {
            for (what, object) in written_objects(&records[..cut]).await {
                let (head, book) = restored(&mut db, what, &object).await;
                let resumed = tail(head, book, &records, cut).await;
                let reference = if what == "encoding 4" { &full } else { &full_5 };
                match (reference, resumed) {
                    (Ok((_, replayed)), Ok((chain, book))) => {
                        let state = |b: &crate::book::Book| {
                            if what == "encoding 4" {
                                crate::encoding4::state(chain.head(), b)
                            } else {
                                crate::encoding4::state_5(chain.head(), b)
                            }
                            .expect("the state encodes")
                        };
                        assert_eq!(
                            state(&book),
                            state(replayed),
                            "{what} at cut {cut} of the journal launched at prefix {prefix}"
                        );
                        assert_eq!(auth_times(&book), auth_times(replayed));
                        assert_eq!(wallets(&book), wallets(replayed));
                    }
                    (Err(a), Err(b)) => assert_eq!(
                        a.to_string(),
                        b.to_string(),
                        "{what} at cut {cut}: the same refusal"
                    ),
                    (a, b) => panic!(
                        "{what} at cut {cut}: full replay {:?}, restore and tail {:?}",
                        a.as_ref().err(),
                        b.err()
                    ),
                }
            }
        }
    }
}

/// `object` restored against `records`' journal: `Ok` with the restored book, or the reason a
/// restore passed it over.
async fn restore_of(
    records: &[Record],
    object: &crate::encoding4::Value,
) -> Result<crate::book::Book, String> {
    let (mut db, _dropped) = journal_db(records).await;
    crate::restore4::restore(&mut db, object)
        .await
        .expect("the journal database answers")
        .map(|(_, book)| book)
}

/// The encoding-4 object the writer writes at the end of `records`.
async fn written(records: &[Record]) -> crate::encoding4::Value {
    let (chain, book) = crate::replay::replay(records, &mut Free)
        .await
        .expect("the journal replays");
    crate::encoding4::decode(&crate::snapshot::encode_4(chain.head(), &book).expect("written"))
        .expect("it decodes")
}

/// `object` with authorization (27, 1)'s `time_high` or `time` set to `time`, not written
/// again, so a restore sees what encoding 4's own checks would refuse.
fn authorization_mark(
    object: &crate::encoding4::Value,
    key: &str,
    time: UtcMicros,
) -> crate::encoding4::Value {
    use crate::encoding4::Value;
    planted_raw(
        object,
        "authorizations",
        &[Value::Int(27), Value::Int(1)],
        |a| {
            a.insert(key.to_owned(), Value::Int(time.get().into()));
        },
    )
}

fn plus(time: UtcMicros, micros: u64) -> UtcMicros {
    UtcMicros::new(time.get().checked_add(micros).expect("a time"))
}

fn minus(time: UtcMicros, micros: u64) -> UtcMicros {
    UtcMicros::new(time.get().checked_sub(micros).expect("a time"))
}

/// Asserts encoding 4 refuses `plant` naming `clock_high`, and a restore refuses it for
/// `fragment`.
async fn refused_past_the_clock(
    records: &[Record],
    what: &str,
    plant: &crate::encoding4::Value,
    fragment: &str,
) {
    let encoded =
        crate::encoding4::encode_state(plant).expect_err(&format!("{what}: encoding 4 refuses it"));
    assert!(encoded.contains("clock_high"), "{what}: {encoded}");
    let why = restore_of(records, plant)
        .await
        .err()
        .unwrap_or_else(|| panic!("{what}: a restore took it"));
    assert!(why.contains(fragment), "{what}: {why}");
}

/// The journal's clock high-water a snapshot object carries.
fn clock_high_of(object: &crate::encoding4::Value) -> UtcMicros {
    let crate::encoding4::Value::Int(n) =
        crate::encoding4::get(crate::encoding4::get(object, "pilot"), "clock_high")
    else {
        panic!("the pilot map carries clock_high")
    };
    UtcMicros::new(u64::try_from(*n).expect("a time"))
}

#[tokio::test]
async fn an_authorizations_time_high_above_the_journals_clock_is_refused() {
    let time = record_at(28).time;
    let records = journal(
        29,
        &[
            (after(time, 61), None, clock_sample()),
            (after(time, 30), None, clock_sample()),
        ],
    );
    let object = written(&records).await;
    assert_eq!(clock_high_of(&object), after(time, 61));
    let inside = authorization_mark(&object, "time_high", after(time, 45));
    let book = restore_of(&records, &inside)
        .await
        .expect("a time_high inside the band restores");
    assert_eq!(
        auth_times(&book).get(&(27, 1)),
        Some(&(time, after(time, 45))),
        "the restore takes the carried mark"
    );
    refused_past_the_clock(
        &records,
        "time_high one above the journal's clock high-water",
        &authorization_mark(&object, "time_high", plus(after(time, 61), 1)),
        "above",
    )
    .await;
    for (what, plant) in [
        (
            "time one after the authorization record's",
            authorization_mark(&object, "time", plus(time, 1)),
        ),
        (
            "time one before the authorization record's",
            authorization_mark(&object, "time", minus(time, 1)),
        ),
    ] {
        let why = restore_of(&records, &plant)
            .await
            .err()
            .unwrap_or_else(|| panic!("{what}: a restore took it"));
        assert!(why.contains("not the journal's"), "{what}: {why}");
    }
}

#[tokio::test]
async fn a_recovery_mark_above_the_journals_clock_is_refused() {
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
    let object = written(&records).await;
    assert_eq!(clock_high_of(&object), at);
    restore_of(&records, &authorization_mark(&object, "time_high", at))
        .await
        .expect("the recovery preparation's own mark restores");
    refused_past_the_clock(
        &records,
        "a recovery mark one above the journal's clock high-water",
        &authorization_mark(&object, "time_high", plus(at, 1)),
        "above",
    )
    .await;
}

#[tokio::test]
async fn a_wallets_time_high_above_the_journals_clock_is_refused() {
    use crate::encoding4::Value;
    let records = stepped_wallets();
    let object = written(&records).await;
    let high = after(record_at(10).time, 24 * 60 + 28);
    assert_eq!(clock_high_of(&object), high);
    let wallet = wallets(&restore_of(&records, &object).await.expect("restored"))
        .into_iter()
        .find(|((rail, _), _)| rail == "USDT/ethereum")
        .map(|((rail, address), _)| [Value::Text(rail), Value::Text(address)])
        .expect("the USDT wallet");
    let mark = |time: UtcMicros| {
        planted_raw(&object, "owner_wallets", &wallet, |w| {
            w.insert("time_high".to_owned(), Value::Int(time.get().into()));
        })
    };
    let inside = restore_of(&records, &mark(minus(high, 1)))
        .await
        .expect("a wallet's time_high inside the band restores");
    assert!(
        wallets(&inside)
            .values()
            .all(|w| w.state == WalletStatus::Active),
        "the wallets stay active"
    );
    refused_past_the_clock(
        &records,
        "a wallet's time_high one above the journal's clock high-water",
        &mark(plus(high, 1)),
        "above",
    )
    .await;
}

/// `object` with the pilot map's `clock_high` set to `time`.
fn with_clock_high(object: &crate::encoding4::Value, time: UtcMicros) -> crate::encoding4::Value {
    use crate::encoding4::Value;
    let mut object = object.clone();
    let Value::Map(root) = &mut object else {
        panic!("a snapshot map")
    };
    let Some(Value::Map(pilot)) = root.get_mut("pilot") else {
        panic!("a pilot map")
    };
    pilot.insert("clock_high".to_owned(), Value::Int(time.get().into()));
    object
}

#[tokio::test]
async fn a_clock_high_below_the_journals_records_is_refused() {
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
    let object = written(&records).await;
    assert_eq!(clock_high_of(&object), after(time, 61));
    restore_of(&records, &with_clock_high(&object, after(time, 70)))
        .await
        .expect("a clock_high above every record the restore reads rests on the digest");
    let why = restore_of(
        &records,
        &with_clock_high(&object, minus(after(time, 61), 1)),
    )
    .await
    .expect_err("a clock_high below the custody record at 61 minutes is refused");
    assert!(why.contains("clock_high") && why.contains("below"), "{why}");
}

/// The journal rows a restore of `object` reads, counted by the database: the restore on its own
/// session, every other session ended before and after.
async fn rows_a_restore_reads(records: &[Record], object: &crate::encoding4::Value) -> i64 {
    let (db, _dropped, admin_url, writer_url) = journal_db_urls(records).await;
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let (admin, connection) = tokio_postgres::connect(&admin_url, tokio_postgres::NoTls)
        .await
        .expect("the database owner connects");
    let driven = tokio::spawn(connection);
    admin
        .batch_execute("ANALYZE public.journal")
        .await
        .expect("analyze");
    drop(admin);
    let _ = driven.await;
    let before = fbx_test_db::journal_rows_read(&admin_url).await;
    let mut db = fbx_io::JournalDb::connect(&writer_url, "counted", fbx_budget::DEFAULT_LEASE)
        .await
        .expect("the lease is free");
    crate::restore4::restore(&mut db, object)
        .await
        .expect("the journal database answers")
        .unwrap_or_else(|why| panic!("the snapshot is restored: {why}"));
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    fbx_test_db::journal_rows_read(&admin_url)
        .await
        .checked_sub(before)
        .expect("a count")
}

/// What a restore of `object` reads in its custody scan: its answer, the journal rows the scan
/// reads and the statements the restore runs (counted by a trace of its session before the
/// lease is given back). The rows are
/// counted by the database, the restore on its own session with sequential scans off, every
/// other session ended before and after; the rows of the restore's three reads outside the scan
/// (the newest `format_upgrade`, the oldest `launch` and the record at the cut), counted the same
/// way on their own in the same database, are taken off, since the planner picks their index.
pub(super) async fn reads_of_a_restore(
    records: &[Record],
    object: &crate::encoding4::Value,
) -> (Result<(), String>, i64, usize) {
    let (db, _dropped, admin_url, writer_url) = journal_db_urls(records).await;
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let (admin, connection) = tokio_postgres::connect(&admin_url, tokio_postgres::NoTls)
        .await
        .expect("the database owner connects");
    let driven = tokio::spawn(connection);
    admin
        .batch_execute(
            "ANALYZE public.journal; DO $$ BEGIN EXECUTE format('ALTER DATABASE %I SET enable_seqscan = off', current_database()); END $$",
        )
        .await
        .expect("analyze, and no sequential scan in later sessions");
    drop(admin);
    let _ = driven.await;
    let before = fbx_test_db::journal_rows_read(&admin_url).await;
    let trace = fbx_io::trace::Trace::default();
    let mut db = fbx_io::JournalDb::connect(&writer_url, "counted", fbx_budget::DEFAULT_LEASE)
        .await
        .expect("the lease is free")
        .traced(trace.clone());
    let answer = crate::restore4::restore(&mut db, object)
        .await
        .expect("the journal database answers")
        .map(|_| ());
    let statements = trace
        .events()
        .iter()
        .filter(|e| matches!(e, fbx_io::trace::Event::Op(fbx_budget::Op::Statement)))
        .count();
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let after = fbx_test_db::journal_rows_read(&admin_url).await;
    let through = records.last().expect("records").position.seq();
    let db = fbx_io::JournalDb::connect(&writer_url, "counted", fbx_budget::DEFAULT_LEASE)
        .await
        .expect("the lease is free");
    db.newest_of_kind("format_upgrade", 0, through)
        .await
        .expect("a read");
    db.oldest_of_kind("launch", 0, through)
        .await
        .expect("a read");
    db.record_at(through).await.expect("a read");
    db.release()
        .await
        .expect("a clean stop gives the lease back");
    let others = fbx_test_db::journal_rows_read(&admin_url)
        .await
        .checked_sub(after)
        .expect("a count");
    let rows = after
        .checked_sub(before)
        .and_then(|all| all.checked_sub(others))
        .expect("a count");
    (answer, rows, statements)
}

/// `prefix` vector records, then `count` clock samples a second apart from `from`, then one
/// clock sample stepped back to `last`.
fn stretched(
    prefix: usize,
    planted: &[(UtcMicros, Option<AccountId>, Body)],
    from: UtcMicros,
    count: u64,
    last: UtcMicros,
) -> Vec<Record> {
    let mut all = planted.to_vec();
    all.extend((0..count).map(|i| {
        (
            plus(from, i.checked_mul(1_000_000).expect("a time")),
            None,
            clock_sample(),
        )
    }));
    all.push((last, None, clock_sample()));
    journal(prefix, &all)
}

#[tokio::test]
async fn a_restore_reads_no_more_rows_for_a_longer_journal() {
    let added = record_at(10).time;
    let active = after(added, 24 * 60 + 10);
    let sent = record_at(31).time;
    let bumps: Vec<(UtcMicros, Option<AccountId>, Body)> = (2..=6)
        .map(|n: u64| {
            let (account, bump) = zr::changed(&record_at(28), &[], |body| {
                body["attempt"] = n.into();
                body["kind"] = "bump".into();
            });
            (after(sent, n), account, bump)
        })
        .collect();
    for (what, prefix, planted, from, last) in [
        (
            "three owner wallets active since the journal's start",
            14,
            Vec::new(),
            active,
            after(added, 60),
        ),
        (
            "five unprepared bumps whose marks are above the scan's",
            32,
            bumps,
            after(sent, 10),
            after(sent, 9),
        ),
    ] {
        let mut read = Vec::new();
        for count in [500, 2_500] {
            let records = stretched(prefix, &planted, from, count, last);
            let object = written(&records).await;
            read.push(rows_a_restore_reads(&records, &object).await);
        }
        assert!(
            read[1] <= read[0].saturating_add(50),
            "{what}: a restore read {} journal rows with 500 clock samples and {} with 2,500",
            read[0],
            read[1]
        );
    }
}

#[tokio::test]
async fn a_null_clock_high_is_refused_and_a_step_back_keeps_the_high_water() {
    use crate::encoding4::Value;
    let listed = record_at(9).time;
    let high = after(listed, 300);
    let records = journal(
        10,
        &[
            (high, None, clock_sample()),
            (after(listed, 60), None, clock_sample()),
        ],
    );
    let cut = 11;
    let object = written(&records[..cut]).await;
    assert_eq!(
        clock_high_of(&object),
        high,
        "a map with no authorization and no wallet"
    );
    let mut null = object.clone();
    let Value::Map(root) = &mut null else {
        panic!("a snapshot map")
    };
    let Some(Value::Map(pilot)) = root.get_mut("pilot") else {
        panic!("a pilot map")
    };
    pilot.insert("clock_high".to_owned(), Value::Null);
    let encoded =
        crate::encoding4::encode_state(&null).expect_err("encoding 4 refuses a null clock_high");
    assert!(encoded.contains("time"), "{encoded}");
    let why = restore_of(&records, &null)
        .await
        .expect_err("a restore refuses a null clock_high over a record with a time");
    assert!(why.contains("clock_high"), "{why}");
    let (mut db, _dropped) = journal_db(&records).await;
    let (head, book) = restored(&mut db, "encoding 4", &object).await;
    let (chain, book) = tail(head, book, &records, cut)
        .await
        .expect("the stepped-back record replays");
    let again = crate::encoding4::state(chain.head(), &book).expect("the state");
    assert_eq!(
        clock_high_of(&again),
        high,
        "a record stepped back leaves the journal-wide high-water"
    );
    let (_, full) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("the journal replays");
    assert_eq!(
        again,
        crate::encoding4::state(chain.head(), &full).expect("the replayed state")
    );
}
