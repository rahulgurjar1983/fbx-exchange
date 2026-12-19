//! Plan 1zs slice 15 part 2b: a rehearsal journal's snapshot is written and restored, and the
//! restore keeps its pilot rules; restore equals replay.

use super::*;

/// The cut at the first record of `kind` in `records`, through that record.
fn cut_at(records: &[Record], kind: &str) -> usize {
    records
        .iter()
        .position(|r| {
            r.to_line()
                .expect("line")
                .contains(&format!("\"kind\":\"{kind}\""))
        })
        .unwrap_or_else(|| panic!("the journal holds a {kind}"))
}

/// The encoding-4 object the writer writes at `cut`, and the cut's replayed book.
async fn written_at(
    records: &[Record],
    cut: usize,
) -> (crate::encoding4::Value, crate::book::Book) {
    let (chain, book) = crate::replay::replay(&records[..cut], &mut Free)
        .await
        .expect("the rehearsal journal replays to the cut");
    let bytes = crate::snapshot::encode_4(chain.head(), &book)
        .expect("the writer writes a rehearsal journal's snapshot");
    (crate::encoding4::decode(&bytes).expect("it decodes"), book)
}

/// `records` after `cut`, replayed on a writer restored at `head`.
async fn after_restore(
    head: fbx_journal::Checkpoint,
    book: crate::book::Book,
    records: &[Record],
    cut: usize,
) -> crate::book::Book {
    let used = records[..cut]
        .iter()
        .map(|r| r.position.generation())
        .collect();
    let (_, book) = crate::replay::replay_after(
        fbx_journal::Chain::resume(head, fbx_journal::RecordFormat::Two, None),
        book,
        &records[cut..],
        &mut Free,
        used,
    )
    .await
    .expect("a restored writer replays the rest of the journal");
    book
}

/// What a writer's custody holds that a record's answer changes: each asset's house and
/// suspense, the held amounts, each withdrawal's state, `deposit_daily` and the pilot rules.
fn summary(book: &crate::book::Book) -> String {
    let l = book.ledgers.as_ref().expect("custody");
    let assets = [Asset::Btc, Asset::Eth, Asset::Trx, Asset::Usdt];
    format!(
        "{:?} {:?} {:?} {:?} {:?} {}",
        assets.map(|a| l.house(a)),
        assets.map(|a| l.suspense(a)),
        l.held,
        l.withdrawals
            .iter()
            .map(|(id, w)| (*id, format!("{:?}", w.state)))
            .collect::<Vec<_>>(),
        l.deposit_daily,
        l.is_pilot_rules()
    )
}

/// The S3 cut of the regtest journal (its Bitcoin `withdrawal_sent`) and the S4 cut of the
/// testnet4 journal (its last record before the first sweep).
fn cuts() -> [(&'static str, Vec<Record>, usize); 2] {
    let regtest = pilot_eth_journal(2);
    let sent = cut_at(&regtest, "withdrawal_sent")
        .checked_add(1)
        .expect("a cut");
    let testnet4 = pilot_eth_journal(1);
    let sweep = cut_at(&testnet4, "sweep_requested");
    [
        ("regtest at its withdrawal_sent", regtest, sent),
        ("testnet4 before its first sweep", testnet4, sweep),
    ]
}

#[tokio::test]
async fn a_rehearsal_snapshot_restores_to_the_replayed_state() {
    for (what, records, cut) in cuts() {
        let (object, replayed) = written_at(&records, cut).await;
        let (mut db, _dropped) = super::expiry::journal_db(&records).await;
        let (head, restored) = crate::restore4::restore(&mut db, &object)
            .await
            .expect("the journal database answers")
            .unwrap_or_else(|why| panic!("{what}: the rehearsal snapshot is restored: {why}"));
        assert_eq!(
            crate::snapshot::encode_4(head, &restored).expect("the restored writer writes"),
            crate::snapshot::encode_4(head, &replayed).expect("the replayed writer writes"),
            "{what}: the restored state is the replayed state"
        );
        let (_, full) = crate::replay::replay(&records, &mut Free)
            .await
            .expect("full replay");
        let continued = after_restore(head, restored, &records, cut).await;
        assert_eq!(
            summary(&continued),
            summary(&full),
            "{what}: the rest of the journal leaves a restored writer where full replay does"
        );
    }
}

#[tokio::test]
async fn a_restored_rehearsal_keeps_its_pilot_rules() {
    for (what, records, cut) in cuts() {
        let (object, _) = written_at(&records, cut).await;
        let (mut db, _dropped) = super::expiry::journal_db(&records).await;
        let (head, restored) = crate::restore4::restore(&mut db, &object)
            .await
            .expect("the journal database answers")
            .unwrap_or_else(|why| panic!("{what}: the rehearsal snapshot is restored: {why}"));
        let l = restored.ledgers.as_ref().expect("custody");
        assert!(
            l.terms().is_rehearsal() && l.is_pilot_rules(),
            "{what}: the restored terms are a rehearsal journal's, as full replay's are"
        );
        let mut next = cut.checked_add(1).expect("a cut");
        while matches!(
            records.get(next).map(|r| &r.body),
            Some(Body::CustodyBalance(_))
        ) {
            next = next.checked_add(1).expect("a cut");
        }
        let (_, replayed) = crate::replay::replay(&records[..next], &mut Free)
            .await
            .expect("full replay through the next record");
        let continued = after_restore(head, restored, &records[..next], cut).await;
        assert_eq!(
            summary(&continued),
            summary(&replayed),
            "{what}: the next pilot-rules record has full replay's answer"
        );
    }
}

/// The object's root map without its `pilot` map.
fn without_pilot(object: &crate::encoding4::Value) -> crate::encoding4::Value {
    let mut object = object.clone();
    let crate::encoding4::Value::Map(root) = &mut object else {
        panic!("a snapshot map")
    };
    root.remove("pilot").expect("a pilot map");
    object
}

#[tokio::test]
async fn a_rehearsal_flag_differing_from_the_launch_is_refused() {
    let records = pilot_eth_journal(2);
    let listed = cut_at(&records, "book_listed")
        .checked_add(1)
        .expect("a cut");
    let (object, _) = written_at(&records, listed).await;
    let (mut db, _dropped) = super::expiry::journal_db(&records).await;
    let Err(why) = crate::restore4::restore(&mut db, &without_pilot(&object))
        .await
        .expect("the journal database answers")
    else {
        panic!("a rehearsal journal's object without its pilot map is restored")
    };
    assert!(why.contains("rehearsal flag"), "{why}");

    let Body::Launch {
        custody: Some(terms),
        ..
    } = &records[0].body
    else {
        panic!("a format-2 launch")
    };
    let test = Custody::new(terms.rails().to_vec(), *terms.operators()).expect("test terms");
    assert!(
        !test.is_rehearsal(),
        "the same rails as a test journal's terms"
    );
    let (mut chain, launch) = fbx_journal::Chain::launch_format_2(
        records[0].position.generation(),
        records[0].time,
        2,
        test,
    )
    .expect("chain");
    let listing = chain
        .append(records[1].time, None, records[1].body.clone())
        .expect("listed");
    let (mut test_db, _test_dropped) = super::expiry::journal_db(&[launch, listing]).await;
    let Err(why) = crate::restore4::restore(&mut test_db, &object)
        .await
        .expect("the journal database answers")
    else {
        panic!("a rehearsal object is restored on a test journal")
    };
    assert!(why.contains("rehearsal flag"), "{why}");
}
