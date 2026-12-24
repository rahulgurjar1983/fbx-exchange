//! Plan 1zt slice 0: the three kill switches replay with their signers, transitions and nonce
//! domains, a stop of a switch already on writes nothing, the halted skip waits for the halt, and
//! a snapshot holds the switches as both oracles encode them.

use ed25519_dalek::Signer;
use fbx_journal::{
    Chain, Checkpoint, PilotEvent, PilotKind, PilotSignature, PilotStop, SkipReason,
};

use super::*;
use crate::book::{Book, Tx};
use crate::encoding4::Value;

fn doc() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../../../fbx-journal/tests/record_lines_kill_switches.json"
    ))
    .expect("the kill-switch vectors")
}

fn journal(name: &str) -> Vec<Record> {
    doc()["journals"]
        .as_array()
        .expect("journals")
        .iter()
        .find(|j| j["name"] == name)
        .unwrap_or_else(|| panic!("no journal {name}"))["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|line| Record::parse_line(line["line"].as_str().expect("line")).expect("a record"))
        .collect()
}

fn secret(hex: &str) -> [u8; 32] {
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(hex.get(i..i.saturating_add(2)).expect("hex"), 16).expect("hex")
        })
        .collect();
    bytes.try_into().expect("32 bytes")
}

/// The vectors' two operator keys, then a stranger's.
fn signing_keys() -> [ed25519_dalek::SigningKey; 3] {
    let d = doc();
    let secrets = d["operator_secrets"].as_array().expect("secrets");
    let mut keys = [0, 1].map(|i| {
        ed25519_dalek::SigningKey::from_bytes(&secret(secrets[i].as_str().expect("secret")))
    });
    keys.sort_by_key(|k| k.verifying_key().to_bytes());
    let [a, b] = keys;
    [a, b, ed25519_dalek::SigningKey::from_bytes(&[7; 32])]
}

fn key_hex(key: &ed25519_dalek::SigningKey) -> String {
    hex(key.verifying_key().as_bytes())
}

/// A switch record of `switch`, signed by `signers` (2 is a stranger) over `generation` and the
/// launch `hash`, its signatures by key rising.
fn switch_event(
    switch: KillSwitch,
    on: bool,
    stop: Option<Position>,
    nonce: u128,
    signers: &[usize],
    hash: RecordHash,
    generation: Generation,
) -> CustodyEvent {
    let build = |operators: Vec<PilotSignature>| {
        let nonce = format!("{nonce:032x}");
        let stop = stop.map(|p| PilotStop {
            r#gen: format!("{:032x}", p.generation().get()),
            seq: p.seq(),
        });
        let kind = match switch {
            KillSwitch::MarketHalt => PilotKind::MarketHalt {
                book: fbx_journal::BOOK.to_owned(),
                nonce,
                on,
                operators,
                stop,
            },
            KillSwitch::DepositsStop => PilotKind::DepositsStop {
                rail: None,
                nonce,
                on,
                operators,
                stop,
            },
            KillSwitch::WithdrawalsStop => PilotKind::WithdrawalsStop {
                rail: None,
                nonce,
                on,
                operators,
                stop,
            },
        };
        CustodyEvent::Pilot(Box::new(PilotEvent::Kind(kind)))
    };
    let message = build(Vec::new())
        .mainnet_signed_message(hash, generation)
        .expect("a signed kind");
    let keys = signing_keys();
    let mut operators: Vec<PilotSignature> = signers
        .iter()
        .map(|i| PilotSignature {
            operator: key_hex(&keys[*i]),
            signature: hex(&keys[*i].sign(&message).to_bytes()),
        })
        .collect();
    operators.sort_by(|a, b| a.operator.cmp(&b.operator));
    build(operators)
}

/// The journal's first `prefix` records written again on a fresh chain, then `planted` at the
/// last one's time.
fn with_planted(records: &[Record], prefix: usize, planted: Vec<Body>) -> Vec<Record> {
    let launch = &records[0];
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &launch.body
    else {
        panic!("a format-2 launch")
    };
    let (mut chain, first) =
        Chain::launch_format_2(launch.position.generation(), launch.time, 2, terms.clone())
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
    let time = records[prefix.checked_sub(1).expect("a prefix")].time;
    for body in planted {
        out.push(
            chain
                .append(time, None, body)
                .expect("a planted record appends"),
        );
    }
    out
}

async fn replayed(records: &[Record]) -> (Chain, Book) {
    crate::replay::replay(records, &mut Free)
        .await
        .expect("the journal replays")
}

async fn refused(records: &[Record]) -> String {
    crate::replay::replay(records, &mut Free)
        .await
        .expect_err("the journal is refused")
        .to_string()
}

fn hash_and_generation(records: &[Record]) -> (RecordHash, Generation) {
    (
        records[0].hash().expect("the launch's hash"),
        records[0].position.generation(),
    )
}

fn custody(book: &Book) -> &Ledgers {
    book.ledgers.as_ref().expect("custody")
}

fn nonce_of(record: &Record) -> u128 {
    let Body::Custody(event) = &record.body else {
        panic!("custody")
    };
    event.mainnet_nonce().expect("a signed record's nonce")
}

fn body(event: CustodyEvent) -> Body {
    Body::Custody(event)
}

#[tokio::test]
async fn one_key_stops_two_key_resumes_an_immediate_restop_and_all_three_overlapping_replay() {
    let records = journal("mainnet_switches");
    let (_, through_all) = replayed(&records[..7]).await;
    let l = custody(&through_all);
    assert_eq!(
        KillSwitch::ALL.map(|s| l.switch_stop(s)),
        [
            Some(records[4].position),
            Some(records[5].position),
            Some(records[6].position)
        ],
        "after a stop, its resume and a stop again by the other key, all three are on at their own stops"
    );
    let (_, book) = replayed(&records).await;
    let l = custody(&book);
    assert_eq!(
        KillSwitch::ALL.map(|s| l.switch_stop(s)),
        [None, None, Some(records[12].position)],
        "the recovery's generation resumed the inherited withdrawals stop and stopped again"
    );
    assert_eq!(
        (
            l.key_state.stop_nonces.len(),
            l.key_state.resume_nonces.len()
        ),
        (5, 4),
        "five stops and four resumes"
    );
    let pending = nonce_of(&records[7]);
    assert_eq!(
        nonce_of(&records[6]),
        pending,
        "the withdrawals stop took the pending resume's nonce"
    );
    assert!(
        l.key_state.stop_nonces.contains(&pending) && l.key_state.resume_nonces.contains(&pending),
        "a one-key stop of another switch used the pending resume's nonce and the resume still took it"
    );
    let paused = nonce_of(&records[8]);
    assert!(
        l.nonces.contains(&paused) && l.key_state.resume_nonces.contains(&paused),
        "a one-key rail pause used the pending deposits resume's nonce and the resume still took it"
    );
    let rehearsal = journal("rehearsal_switches");
    let (_, book) = replayed(&rehearsal).await;
    assert_eq!(
        KillSwitch::ALL.map(|s| custody(&book).switch_stop(s)),
        [None, None, Some(rehearsal[7].position)],
        "the rehearsal journal halts, skips while halted, resumes and stops withdrawals"
    );
}

#[tokio::test]
async fn a_stop_by_a_stranger_or_over_another_generation_or_launch_is_refused() {
    let records = journal("mainnet_switches");
    let (hash, generation) = hash_and_generation(&records);
    let fresh = 0x5a5a_u128;
    for signer in [0, 1] {
        replayed(&with_planted(
            &records,
            2,
            vec![body(switch_event(
                KillSwitch::MarketHalt,
                true,
                None,
                fresh,
                &[signer],
                hash,
                generation,
            ))],
        ))
        .await;
    }
    let stranger = refused(&with_planted(
        &records,
        2,
        vec![body(switch_event(
            KillSwitch::MarketHalt,
            true,
            None,
            fresh,
            &[2],
            hash,
            generation,
        ))],
    ))
    .await;
    assert!(
        stranger.contains("unknown or invalid operator"),
        "{stranger}"
    );
    let stale = refused(&with_planted(
        &records,
        2,
        vec![body(switch_event(
            KillSwitch::MarketHalt,
            true,
            None,
            fresh,
            &[0],
            hash,
            Generation::new(generation.get() ^ 1),
        ))],
    ))
    .await;
    assert!(stale.contains("invalid operator signature"), "{stale}");
    let foreign = refused(&with_planted(
        &records,
        2,
        vec![body(switch_event(
            KillSwitch::MarketHalt,
            true,
            None,
            fresh,
            &[0],
            records[1].hash().expect("hash"),
            generation,
        ))],
    ))
    .await;
    assert!(foreign.contains("invalid operator signature"), "{foreign}");
    let stop = records[4].position;
    replayed(&with_planted(
        &records,
        7,
        vec![body(switch_event(
            KillSwitch::MarketHalt,
            false,
            Some(stop),
            fresh,
            &[0, 1],
            hash,
            generation,
        ))],
    ))
    .await;
    let half = refused(&with_planted(
        &records,
        7,
        vec![body(switch_event(
            KillSwitch::MarketHalt,
            false,
            Some(stop),
            fresh,
            &[0, 2],
            hash,
            generation,
        ))],
    ))
    .await;
    assert!(half.contains("unknown or invalid operator"), "{half}");
}

#[tokio::test]
async fn a_resume_names_its_own_switchs_active_stop() {
    let records = journal("mainnet_switches");
    let (hash, generation) = hash_and_generation(&records);
    let fresh = 0x6b6b_u128;
    let resume = |stop: Position| {
        vec![body(switch_event(
            KillSwitch::MarketHalt,
            false,
            Some(stop),
            fresh,
            &[0, 1],
            hash,
            generation,
        ))]
    };
    replayed(&with_planted(&records, 7, resume(records[4].position))).await;
    for (what, stop) in [
        ("the stop already resumed", records[2].position),
        ("another switch's stop", records[5].position),
        ("a resume, which is no stop", records[3].position),
        ("a position past the journal", Position::new(generation, 99)),
    ] {
        let why = refused(&with_planted(&records, 7, resume(stop))).await;
        assert!(
            why.contains("a resume names its own switch's active stop"),
            "{what}: {why}"
        );
    }
    let off = refused(&with_planted(
        &records,
        4,
        vec![body(switch_event(
            KillSwitch::MarketHalt,
            false,
            Some(records[2].position),
            fresh,
            &[0, 1],
            hash,
            generation,
        ))],
    ))
    .await;
    assert!(
        off.contains("a resume names its own switch's active stop"),
        "a resume while off: {off}"
    );
}

#[tokio::test]
async fn a_nonce_is_refused_again_within_its_domain_and_taken_across_them() {
    let records = journal("mainnet_switches");
    let (hash, generation) = hash_and_generation(&records);
    let stop_nonce = nonce_of(&records[2]);
    let resume_nonce = nonce_of(&records[3]);
    let reused_stop = refused(&with_planted(
        &records,
        5,
        vec![body(switch_event(
            KillSwitch::DepositsStop,
            true,
            None,
            stop_nonce,
            &[0],
            hash,
            generation,
        ))],
    ))
    .await;
    assert!(
        reused_stop.contains("a stop's nonce is new to the stop domain"),
        "{reused_stop}"
    );
    let across = with_planted(
        &records,
        5,
        vec![body(switch_event(
            KillSwitch::DepositsStop,
            true,
            None,
            resume_nonce,
            &[0],
            hash,
            generation,
        ))],
    );
    let (_, book) = replayed(&across).await;
    assert!(
        custody(&book).key_state.stop_nonces.contains(&resume_nonce),
        "a stop takes a nonce the resume domain holds"
    );
    let reused_resume = refused(&with_planted(
        &records,
        7,
        vec![body(switch_event(
            KillSwitch::MarketHalt,
            false,
            Some(records[4].position),
            resume_nonce,
            &[0, 1],
            hash,
            generation,
        ))],
    ))
    .await;
    assert!(
        reused_resume.contains("a resume's nonce is new to the resume domain"),
        "{reused_resume}"
    );
    replayed(&with_planted(
        &records,
        7,
        vec![body(switch_event(
            KillSwitch::MarketHalt,
            false,
            Some(records[4].position),
            stop_nonce,
            &[0, 1],
            hash,
            generation,
        ))],
    ))
    .await;
}

#[tokio::test]
async fn a_stop_of_a_switch_already_on_writes_nothing_and_its_pending_resume_still_resumes() {
    let records = journal("mainnet_switches");
    let (hash, generation) = hash_and_generation(&records);
    let (chain, mut book) = replayed(&records[..5]).await;
    let again = switch_event(
        KillSwitch::MarketHalt,
        true,
        None,
        0x7c7c,
        &[0],
        hash,
        generation,
    );
    let mut tx = Tx::new(chain.clone(), records[4].time);
    let answer = book
        .kill_switch(&mut tx, again.clone())
        .expect("a reassertion is answered");
    assert_eq!(
        answer,
        Switched::Already(records[4].position),
        "the answer is the active stop"
    );
    assert!(tx.records.is_empty(), "a reassertion writes no record");
    assert!(
        !custody(&book).key_state.stop_nonces.contains(&0x7c7c),
        "a reassertion consumes no nonce"
    );
    let stranger = switch_event(
        KillSwitch::MarketHalt,
        true,
        None,
        0x7d7d,
        &[2],
        hash,
        generation,
    );
    let refused_stranger = book
        .kill_switch(&mut tx, stranger)
        .expect_err("a reassertion by a stranger");
    assert!(
        refused_stranger
            .to_string()
            .contains("unknown or invalid operator"),
        "{refused_stranger}"
    );
    let mut resumed = records[..5].to_vec();
    let mut chain = chain;
    resumed.push(
        chain
            .append(
                records[4].time,
                None,
                body(switch_event(
                    KillSwitch::MarketHalt,
                    false,
                    Some(records[4].position),
                    nonce_of(&records[7]),
                    &[0, 1],
                    hash,
                    generation,
                )),
            )
            .expect("appends"),
    );
    let (_, book) = replayed(&resumed).await;
    assert_eq!(
        custody(&book).switch_stop(KillSwitch::MarketHalt),
        None,
        "the resume signed before the reassertion still resumes"
    );
    let journaled = refused(&with_planted(&records, 5, vec![body(again)])).await;
    assert!(
        journaled.contains("a stop of a switch already on: a reassertion writes no record"),
        "{journaled}"
    );
}

/// The format-2 test journal of `record_lines_format2.json`: its launch and listing.
fn test_journal() -> Vec<Record> {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../fbx-journal/tests/record_lines_format2.json"
    ))
    .expect("fixture");
    doc["journals"][1]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|line| Record::parse_line(line["line"].as_str().expect("line")).expect("record"))
        .collect()
}

#[tokio::test]
async fn kill_switches_and_the_halted_skip_are_refused_in_a_test_journal() {
    let test = test_journal();
    replayed(&test).await;
    let (hash, generation) = hash_and_generation(&test);
    for switch in KillSwitch::ALL {
        let why = refused(&with_planted(
            &test,
            test.len(),
            vec![body(switch_event(
                switch,
                true,
                None,
                0x8e8e,
                &[0],
                hash,
                generation,
            ))],
        ))
        .await;
        assert!(why.contains(SWITCH_IN_TEST), "{}: {why}", switch.kind());
    }
    let skip = Body::SealSkipped {
        scheduled: test[1].time,
        reason: SkipReason::MarketHalted,
    };
    let why = refused(&with_planted(&test, test.len(), vec![skip])).await;
    assert!(
        why.contains(
            "a market_halted skip is taken only in a pilot-rules journal while market_halt is on"
        ),
        "{why}"
    );
}

#[tokio::test]
async fn a_market_halted_skip_is_taken_only_while_the_halt_is_on() {
    let records = journal("rehearsal_switches");
    let skip = |at: UtcMicros| Body::SealSkipped {
        scheduled: at,
        reason: SkipReason::MarketHalted,
    };
    let later = UtcMicros::new(records[5].time.get().checked_add(1).expect("a time"));
    replayed(&with_planted(&records, 5, vec![skip(later)])).await;
    let why = refused(&with_planted(&records, 6, vec![skip(later)])).await;
    assert!(
        why.contains(
            "a market_halted skip is taken only in a pilot-rules journal while market_halt is on"
        ),
        "{why}"
    );
}

fn hex_of(bytes: &[u8]) -> String {
    hex(bytes)
}

/// A restore of `object` against `records` in memory, as `restore4::restore` books the journal:
/// the object's parts, then the journal's custody records and recoveries through its cut on
/// scratch ledgers, compared by `fill_from`.
fn restored_in_memory(records: &[Record], object: &Value) -> Result<(Checkpoint, Book), String> {
    let (head, mut book) = crate::encoding4::parts(object)?;
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &records[0].body
    else {
        panic!("a format-2 launch")
    };
    let mut scratch = Ledgers::start(terms.clone(), &Engine::new(EngineConfig::spec1()))
        .map_err(|e| e.to_string())?;
    scratch.set_pilot_launch_hash(records[0].hash().expect("hash"));
    let through: Vec<&Record> = records
        .iter()
        .take_while(|r| r.position.seq() <= head.position.seq())
        .collect();
    for r in &through {
        match &r.body {
            Body::Custody(event) => scratch.book_history(r, event)?,
            Body::RegionLossRecovery { parent, .. } => {
                let cut = through
                    .iter()
                    .find(|p| p.position == parent.position)
                    .expect("the recovery's parent is on the chain")
                    .time;
                scratch.inventory_recovery(cut, r.position.generation());
                scratch.region_loss_paused(r.position);
            }
            _ => {}
        }
    }
    scratch.inventory_tick(through.last().expect("a record").time);
    book.ledgers.as_mut().expect("custody").fill_from(scratch)?;
    Ok((head, book))
}

fn pilot_mut<'a>(object: &'a mut Value, key: &str) -> &'a mut Value {
    let Value::Map(root) = object else {
        panic!("a snapshot map")
    };
    let Some(Value::Map(pilot)) = root.get_mut("pilot") else {
        panic!("a pilot map")
    };
    pilot.get_mut(key).unwrap_or_else(|| panic!("no {key}"))
}

/// Three cuts: all three switches on, the rehearsal's two on, and the mainnet journal at its
/// recovery, whose withdrawals stop is a parent-generation position in the recovery's generation.
#[tokio::test]
async fn the_writer_snapshots_the_switches_as_both_oracles_do_and_a_restore_keeps_them() {
    for (name, cut, published) in [
        (
            "mainnet_switches",
            7,
            include_str!("../../../../../check/snapshot_encoding_4_kill_switches.hex"),
        ),
        (
            "rehearsal_switches",
            4,
            include_str!("../../../../../check/snapshot_encoding_4_kill_switches_rehearsal.hex"),
        ),
        (
            "mainnet_switches",
            11,
            include_str!("../../../../../check/snapshot_encoding_4_kill_switches_recovered.hex"),
        ),
    ] {
        let records = journal(name);
        let (chain, book) = replayed(&records[..cut]).await;
        let bytes = crate::snapshot::encode_4(chain.head(), &book).expect("the writer writes");
        assert_eq!(
            Some(hex_of(&bytes).as_str()),
            published.lines().next(),
            "{name}: the writer's bytes are the oracles'"
        );
        let object = crate::encoding4::decode(&bytes).expect("it decodes");
        let (head, restored) = restored_in_memory(&records, &object)
            .unwrap_or_else(|why| panic!("{name}: the snapshot restores: {why}"));
        assert_eq!(
            crate::snapshot::encode_4(head, &restored).expect("the restored writer writes"),
            bytes,
            "{name}: the restored writer is the replayed one"
        );
        let used = records[..cut]
            .iter()
            .map(|r| r.position.generation())
            .collect();
        let (_, continued) = crate::replay::replay_after(
            Chain::resume(head, fbx_journal::RecordFormat::Two, None),
            restored,
            &records[cut..],
            &mut Free,
            used,
        )
        .await
        .expect("the tail replays on the restored writer");
        let (_, full) = replayed(&records).await;
        let state = |b: &Book| {
            let l = custody(b);
            (
                KillSwitch::ALL.map(|s| l.switch_stop(s)),
                l.key_state.stop_nonces.clone(),
                l.key_state.resume_nonces.clone(),
            )
        };
        assert_eq!(
            state(&continued),
            state(&full),
            "{name}: snapshot and tail give full replay's switches"
        );
    }
}

#[tokio::test]
async fn a_restore_refuses_switches_the_journal_does_not_give_and_state_later_slices_bring() {
    let records = journal("mainnet_switches");
    let (chain, book) = replayed(&records[..7]).await;
    let object = crate::encoding4::decode(
        &crate::snapshot::encode_4(chain.head(), &book).expect("the writer writes"),
    )
    .expect("it decodes");
    restored_in_memory(&records, &object).expect("the control restores");
    let mut resumed_stop = object.clone();
    let Value::Map(switches) = pilot_mut(&mut resumed_stop, "kill_switches") else {
        panic!("a map")
    };
    let Some(Value::Map(halt)) = switches.get_mut("market_halt") else {
        panic!("the market halt is on")
    };
    halt.insert(
        "position".to_owned(),
        crate::encoding4::build::position(records[2].position),
    );
    let Err(why) = restored_in_memory(&records, &resumed_stop) else {
        panic!("an active stop at a resumed stop's position is restored")
    };
    assert!(why.contains("its custody kill switches differ"), "{why}");
    let mut other_nonce = object.clone();
    let Value::Array(stops) = get_mut(pilot_mut(&mut other_nonce, "switch_nonces"), "stop") else {
        panic!("an array")
    };
    *stops.last_mut().expect("a stop nonce") = Value::Text("ff".repeat(16));
    let Err(why) = restored_in_memory(&records, &other_nonce) else {
        panic!("a stop nonce the journal never used is restored")
    };
    assert!(why.contains("its custody switch nonces differ"), "{why}");
    let mut held = object.clone();
    *pilot_mut(&mut held, "held") = Value::Array(vec![Value::Array(vec![
        crate::encoding4::build::position(records[2].position),
        Value::Text("{}".to_owned()),
        Value::Int(1),
        Value::Text("0000000000000000000000000000a001".to_owned()),
    ])]);
    let Err(why) = crate::encoding4::parts(&held) else {
        panic!("a held arrival is restored before slice 2")
    };
    assert!(why.contains("plan 1zt slice 2"), "{why}");
    let mut profile = object;
    *pilot_mut(&mut profile, "certification_profile") = Value::Bool(true);
    let Err(why) = crate::encoding4::parts(&profile) else {
        panic!("a certification profile is restored before slice 1")
    };
    assert!(why.contains("plan 1zt slice 1"), "{why}");
}

fn get_mut<'a>(v: &'a mut Value, key: &str) -> &'a mut Value {
    let Value::Map(m) = v else { panic!("a map") };
    m.get_mut(key).unwrap_or_else(|| panic!("no {key}"))
}
