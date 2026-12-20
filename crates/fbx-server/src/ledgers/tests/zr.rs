//! Plan 1zr slice S2: seat and house address indices, both operators' signatures on a seat
//! address, the chain id and token of the rail, nonces per sender, and the signer of every
//! Ethereum preparation.

use bitcoin::secp256k1::{Message, Secp256k1, SecretKey};
use ed25519_dalek::Signer;
use sha3::{Digest, Keccak256};

use super::*;

pub(super) const HOUSE_KEY: &str =
    "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
pub(super) const SEAT_KEY: &str =
    "59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d";
pub(super) const HOUSE: &str = "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266";
const TETHER: &str = "0xdac17f958d2ee523a2206206994597c13d831ec7";
const WALLET: &str = "0x1234567890abcdef1234567890abcdef12345678";
const SEPOLIA: u64 = 11_155_111;
const SIGNED: &str = "a pilot-rules deposit address carries both operators' signatures";

fn operator_secrets() -> Vec<[u8; 32]> {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("fixture");
    doc["operator_secrets"]
        .as_array()
        .expect("secrets")
        .iter()
        .map(|s| {
            bytes_of(&format!("0x{}", s.as_str().expect("hex")))
                .try_into()
                .expect("32 bytes")
        })
        .collect()
}

fn after(i: usize) -> usize {
    i.checked_add(1).expect("an index")
}

fn find(records: &[Record], kind: &str, also: &str) -> usize {
    records
        .iter()
        .position(|r| {
            let line = r.to_line().expect("line");
            line.contains(&format!("\"kind\":\"{kind}\"")) && line.contains(also)
        })
        .unwrap_or_else(|| panic!("the vectors hold a {kind} with {also}"))
}

/// The mainnet vectors' first `prefix` records written again on a fresh chain, then `planted`
/// appended at the last one's time, so the planted records' hashes follow the journal's own.
pub(super) fn mainnet_with(prefix: usize, planted: &[(Option<AccountId>, Body)]) -> Vec<Record> {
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
    let time = records[prefix.checked_sub(1).expect("a prefix")].time;
    for (account, body) in planted {
        out.push(
            chain
                .append(time, *account, body.clone())
                .expect("a planted record appends"),
        );
    }
    out
}

/// `record` with its body changed by `change` and, when it carries `operators`, signed again by
/// the operator secrets `signers` picks (an index past the two is a stranger's key).
pub(super) fn changed(
    record: &Record,
    signers: &[usize],
    change: impl FnOnce(&mut serde_json::Value),
) -> (Option<AccountId>, Body) {
    changed_for(record, record.account, signers, change)
}

/// [`changed`], the record naming `account`; a seat address is signed for that account.
fn changed_for(
    record: &Record,
    account: Option<AccountId>,
    signers: &[usize],
    change: impl FnOnce(&mut serde_json::Value),
) -> (Option<AccountId>, Body) {
    let mut line: serde_json::Value =
        serde_json::from_str(&record.to_line().expect("line")).expect("json");
    line["account"] = account.map_or(serde_json::Value::Null, |a| {
        format!("{:032x}", a.get()).into()
    });
    change(&mut line["body"]);
    let mut parsed = Record::parse_line(&line.to_string()).expect("the changed record parses");
    if line["body"].get("operators").is_some() {
        let records = pilot_records();
        let Body::Custody(event) = &parsed.body else {
            panic!("custody")
        };
        let launch = records[0].hash().expect("launch hash");
        let generation = records[0].position.generation();
        let message = match parsed.account {
            Some(account) if line["kind"] == "deposit_address" => {
                event.seat_signed_message(launch, generation, account)
            }
            _ => event.mainnet_signed_message(launch, generation),
        }
        .expect("a signed kind");
        let mut secrets = operator_secrets();
        secrets.push([7; 32]);
        let mut operators: Vec<serde_json::Value> = signers
            .iter()
            .map(|i| {
                let key = ed25519_dalek::SigningKey::from_bytes(&secrets[*i]);
                serde_json::json!({
                    "operator": hex(key.verifying_key().as_bytes()),
                    "signature": hex(&key.sign(&message).to_bytes()),
                })
            })
            .collect();
        operators.sort_by_key(|o| o["operator"].as_str().expect("key").to_owned());
        line["body"]["operators"] = serde_json::Value::Array(operators);
        parsed = Record::parse_line(&line.to_string()).expect("the signed record parses");
    }
    (parsed.account, parsed.body)
}

pub(super) fn bytes_of(address: &str) -> Vec<u8> {
    address
        .as_bytes()
        .get(2..)
        .expect("0x")
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).expect("ascii"), 16).expect("hex"))
        .collect()
}

/// An EIP-1559 transaction at the vectors' fees (gas limit 60,000, max fee 40 gwei), signed by
/// `key` with libsecp256k1, and its txid.
pub(super) fn signed_tx(
    key: &str,
    chain: u64,
    nonce: u64,
    to: &str,
    data: &[u8],
) -> (String, String) {
    let unsigned = vec![
        uint(u128::from(chain)),
        uint(u128::from(nonce)),
        uint(2_000_000_000),
        uint(40_000_000_000),
        uint(60_000),
        rlp_string(&bytes_of(to)),
        uint(0),
        rlp_string(data),
        rlp_list(&[]),
    ];
    let mut signing = vec![2_u8];
    signing.extend(rlp_list(&unsigned));
    let digest: [u8; 32] = Keccak256::digest(&signing).into();
    let secret = SecretKey::from_slice(&bytes_of(&format!("0x{key}"))).expect("a key");
    let (id, compact) = Secp256k1::new()
        .sign_ecdsa_recoverable(&Message::from_digest(digest), &secret)
        .serialize_compact();
    let strip = |b: &[u8]| {
        b.iter()
            .copied()
            .skip_while(|x| *x == 0)
            .collect::<Vec<u8>>()
    };
    let mut fields = unsigned;
    fields.push(uint(u128::try_from(id.to_i32()).expect("0 or 1")));
    fields.push(rlp_string(&strip(&compact[..32])));
    fields.push(rlp_string(&strip(&compact[32..])));
    let mut raw = vec![2_u8];
    raw.extend(rlp_list(&fields));
    let txid = hex(&Keccak256::digest(&raw));
    (hex(&raw), txid)
}

fn transfer(destination: &str, amount: u128) -> Vec<u8> {
    let mut data = vec![0xa9, 0x05, 0x9c, 0xbb];
    data.extend([0_u8; 12]);
    data.extend(bytes_of(destination));
    data.extend([0_u8; 16]);
    data.extend(amount.to_be_bytes());
    data
}

async fn refused_with(records: &[Record], reason: &str) {
    let refused = crate::replay::replay(records, &mut Free)
        .await
        .expect_err(reason);
    assert!(refused.to_string().contains(reason), "{reason}: {refused}");
}

async fn taken(records: &[Record], what: &str) {
    if let Err(e) = crate::replay::replay(records, &mut Free).await {
        panic!("{what} is taken: {e}");
    }
}

#[tokio::test]
async fn a_seat_address_needs_both_operator_signatures() {
    let records = pilot_records();
    let seat = find(&records, "deposit_address", "USDT/ethereum");
    taken(
        &records[..=seat],
        "the vectors' seat address, both operators signing",
    )
    .await;
    let stranger = changed(&records[seat], &[0, 2], |_| {});
    refused_with(&mainnet_with(seat, &[stranger]), SIGNED).await;
    let enrolled = &records[find(&records, "pilot_account_enrolled", "retail-1")];
    let used = changed(&records[seat], &[0, 1], |body| {
        body["nonce"] =
            serde_json::from_str::<serde_json::Value>(&enrolled.to_line().expect("line"))
                .expect("json")["body"]["nonce"]
                .clone();
    });
    refused_with(&mainnet_with(seat, &[used]), SIGNED).await;
    let unsigned = changed(&records[seat], &[], |body| {
        let object = body.as_object_mut().expect("body");
        for name in ["index", "nonce", "operators"] {
            object.remove(name);
        }
    });
    refused_with(&mainnet_with(seat, &[unsigned]), SIGNED).await;
    let (_, signed_for_a) = changed(&records[seat], &[0, 1], |_| {});
    refused_with(
        &mainnet_with(seat, &[(Some(AccountId::new(0xa002)), signed_for_a)]),
        SIGNED,
    )
    .await;
}

#[tokio::test]
async fn ethereum_deposit_addresses_take_the_next_index() {
    let records = pilot_records();
    let seat = find(&records, "deposit_address", "USDT/ethereum");
    let btc = find(&records, "deposit_address", "BTC/bitcoin");
    let next = "an Ethereum deposit address takes the network's next index from 1";
    for index in [0, 2] {
        let planted = changed(&records[seat], &[0, 1], |body| body["index"] = index.into());
        refused_with(&mainnet_with(seat, &[planted]), next).await;
    }
    let indexed = changed(&records[btc], &[0, 1], |body| body["index"] = 0.into());
    refused_with(&mainnet_with(btc, &[indexed]), next).await;
    let second = |index: u64| {
        changed_for(
            &records[seat],
            Some(AccountId::new(0xa002)),
            &[0, 1],
            |body| {
                body["address"] = "0x00000000000000000000000000000000000b0b02".into();
                body["index"] = index.into();
                body["nonce"] = "0000000000000000000000000000b0b2".into();
            },
        )
    };
    let (_, body) = second(2);
    let seat_b = (Some(AccountId::new(0xa002)), body);
    taken(
        &mainnet_with(after(seat), std::slice::from_ref(&seat_b)),
        "a second seat at index 2",
    )
    .await;
    for index in [1, 3] {
        let (_, body) = second(index);
        refused_with(
            &mainnet_with(after(seat), &[(Some(AccountId::new(0xa002)), body)]),
            next,
        )
        .await;
    }
}

#[tokio::test]
async fn a_house_operation_waits_for_both_house_records() {
    let records = pilot_records();
    let sweep = pilot_eth_record("sweep_requested");
    let planted = [(sweep.account, sweep.body.clone())];
    let eth = find(&records, "house_address", "ETH/ethereum");
    refused_with(
        &mainnet_with(eth, &planted),
        "a house operation waits for both house records",
    )
    .await;
    let after = mainnet_with(after(eth), &planted);
    let refused = crate::replay::replay(&after, &mut Free)
        .await
        .expect_err("a sweep of an address no account holds");
    assert!(
        refused
            .to_string()
            .contains("a sweep's source is a bound deposit address on its rail")
            && !refused.to_string().contains("both house records"),
        "{refused}"
    );
}

fn preparation_with(record: &Record, tx: &(String, String)) -> (Option<AccountId>, Body) {
    changed(record, &[], |body| {
        body["tx"] = tx.0.clone().into();
        body["txid"] = tx.1.clone().into();
    })
}

#[tokio::test]
async fn a_mainnet_transaction_with_a_test_chain_id_is_refused() {
    let records = pilot_records();
    let prepared = find(&records, "withdrawal_prepared", "\"fence\":3");
    taken(
        &records[..=prepared],
        "the vectors' USDT preparation on chain 1",
    )
    .await;
    let sepolia = signed_tx(HOUSE_KEY, SEPOLIA, 0, TETHER, &usdt_call(&records));
    refused_with(
        &mainnet_with(prepared, &[preparation_with(&records[prepared], &sepolia)]),
        "the chain id is the rail network's",
    )
    .await;
}

fn usdt_call(records: &[Record]) -> Vec<u8> {
    let prepared = &records[find(records, "withdrawal_prepared", "\"fence\":3")];
    let line: serde_json::Value =
        serde_json::from_str(&prepared.to_line().expect("line")).expect("json");
    let parsed = fbx_journal::ethereum_transaction(&bytes_of(&format!(
        "0x{}",
        line["body"]["tx"].as_str().expect("tx")
    )))
    .expect("the vectors' USDT transaction");
    parsed.data
}

#[tokio::test]
async fn a_preparation_signed_by_the_wrong_key_is_refused() {
    let records = pilot_records();
    let prepared = find(&records, "withdrawal_prepared", "\"fence\":3");
    let call = usdt_call(&records);
    let seat_signed = signed_tx(SEAT_KEY, 1, 0, TETHER, &call);
    let signer = "an Ethereum preparation's signer is the operation's sender";
    refused_with(
        &mainnet_with(
            prepared,
            &[preparation_with(&records[prepared], &seat_signed)],
        ),
        signer,
    )
    .await;
    let sent = prepared
        .checked_add(
            records[prepared..]
                .iter()
                .position(|r| matches!(&r.body, Body::Custody(CustodyEvent::WithdrawalSent { .. })))
                .expect("the USDT preparation is sent"),
        )
        .expect("an index");
    let authorized = changed(
        &records[prepared.checked_sub(1).expect("its authorization")],
        &[],
        |body| {
            body["attempt"] = 2.into();
            body["kind"] = "cancel".into();
            body["amount"] = "0".into();
            body["destination"] = HOUSE.into();
        },
    );
    let cancel = |key: &str| {
        let tx = signed_tx(key, 1, 0, HOUSE, &[]);
        changed(&records[prepared], &[], |body| {
            body["attempt"] = 2.into();
            body["kind"] = "cancel".into();
            body["tx"] = tx.0.clone().into();
            body["txid"] = tx.1.clone().into();
        })
    };
    taken(
        &mainnet_with(after(sent), &[authorized.clone(), cancel(HOUSE_KEY)]),
        "a cancel the house signs",
    )
    .await;
    refused_with(
        &mainnet_with(after(sent), &[authorized, cancel(SEAT_KEY)]),
        signer,
    )
    .await;
}

/// Ledgers started from the rehearsal vectors' terms, holding a requested USDT withdrawal on
/// Sepolia to an active owner wallet, the house address of anvil's account 0, and its send
/// authorized at nonce 0.
fn rehearsal_withdrawal() -> Ledgers {
    let launch = &pilot_eth_journal(1)[0];
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &launch.body
    else {
        panic!("launch")
    };
    assert!(terms.is_rehearsal(), "the rehearsal vectors' terms");
    let mut l =
        Ledgers::start(terms.clone(), &Engine::new(EngineConfig::spec1())).expect("ledgers");
    l.set_pilot_launch_hash(launch.hash().expect("hash"));
    let rail = "USDT/ethereum-sepolia";
    insert_withdrawal(&mut l, 1, rail, Asset::Usdt, AttemptKind::Send, &[]);
    let w = l.withdrawals.get_mut(&1).expect("withdrawal");
    w.state = State::Requested;
    w.attempts.clear();
    w.to = WALLET.to_owned();
    w.amount = 1_000_000;
    w.authorized.insert(
        1,
        Authorization {
            kind: "send".to_owned(),
            destination: WALLET.to_owned(),
            amount: "1000000".to_owned(),
            input: fbx_journal::InputsOrNonce::Nonce(0),
            fence: 1,
            position: Position::new(Generation::new(0), 1),
        },
    );
    let time = record_at(28).time;
    l.key_state.wallets.insert(
        (rail.to_owned(), WALLET.to_owned()),
        InventoryWallet {
            state: WalletStatus::Active,
            added: time,
            active_at: time,
            recovery: None,
            events: Vec::new(),
        },
    );
    l.houses.insert(
        (rail.to_owned(), HOUSE.to_owned()),
        Position::new(Generation::new(0), 0),
    );
    l
}

fn rehearsal_preparation(tx: &(String, String)) -> CustodyEvent {
    let records = pilot_records();
    let (_, body) = changed(
        &records[find(&records, "withdrawal_prepared", "\"fence\":3")],
        &[],
        |body| {
            body["id"] = 1.into();
            body["fence"] = 1.into();
            body["tx"] = tx.0.clone().into();
            body["txid"] = tx.1.clone().into();
        },
    );
    let Body::Custody(event) = body else {
        panic!("custody")
    };
    event
}

#[test]
fn rehearsal_transactions_use_the_rail_token() {
    let l = rehearsal_withdrawal();
    let token = l
        .rail("USDT/ethereum-sepolia")
        .expect("rail")
        .token
        .clone()
        .expect("a token");
    assert_ne!(
        token, TETHER,
        "the rehearsal vectors' token is not Tether's"
    );
    let time = record_at(28).time;
    let call = transfer(WALLET, 1_000_000);
    l.prepare_event_check(
        &rehearsal_preparation(&signed_tx(HOUSE_KEY, SEPOLIA, 0, &token, &call)),
        time,
    )
    .expect("a transfer of the rail's token on Sepolia, signed by the house");
    let tether = l
        .prepare_event_check(
            &rehearsal_preparation(&signed_tx(HOUSE_KEY, SEPOLIA, 0, TETHER, &call)),
            time,
        )
        .expect_err("Tether's contract on a rehearsal rail");
    assert!(
        tether.to_string().contains("the token is the rail's"),
        "{tether}"
    );
    let mainnet = l
        .prepare_event_check(
            &rehearsal_preparation(&signed_tx(HOUSE_KEY, 1, 0, &token, &call)),
            time,
        )
        .expect_err("chain id 1 in a rehearsal journal");
    assert!(
        mainnet
            .to_string()
            .contains("the chain id is the rail network's"),
        "{mainnet}"
    );
}

/// A withdrawal `id` on `rail`, requested, whose rail's house address is `house`.
fn sender_withdrawal(l: &mut Ledgers, id: u64, rail: &str, house: &str) {
    let asset = rail_asset(rail).expect("asset");
    insert_withdrawal(l, id, rail, asset, AttemptKind::Send, &[]);
    let w = l.withdrawals.get_mut(&id).expect("withdrawal");
    w.state = State::Requested;
    w.attempts.clear();
    let time = record_at(28).time;
    l.key_state.wallets.insert(
        (rail.to_owned(), String::new()),
        InventoryWallet {
            state: WalletStatus::Active,
            added: time,
            active_at: time,
            recovery: None,
            events: Vec::new(),
        },
    );
    l.houses.insert(
        (rail.to_owned(), house.to_owned()),
        Position::new(Generation::new(0), id),
    );
}

#[test]
fn nonces_are_reserved_per_sender_not_per_network() {
    let send = |l: &mut Ledgers, id: u64, nonce: u64| {
        authorize(
            l,
            id,
            1,
            1,
            "send",
            fbx_journal::InputsOrNonce::Nonce(nonce),
        )
    };
    let mut l = pilot_ledgers();
    sender_withdrawal(&mut l, 1, "USDT/ethereum", "house-a");
    sender_withdrawal(&mut l, 2, "ETH/ethereum", "house-b");
    sender_withdrawal(&mut l, 3, "USDT/ethereum-sepolia", "house-a");
    send(&mut l, 1, 7).expect("the first send at nonce 7");
    send(&mut l, 2, 7).expect("another sender's send on the same network at nonce 7");
    send(&mut l, 3, 7).expect("the same address's send on another network at nonce 7");
    sender_withdrawal(&mut l, 4, "USDT/ethereum", "house-a");
    let held = send(&mut l, 4, 7).expect_err("the same sender's nonce on the same network");
    assert!(
        held.to_string().contains("a nonce is reserved per sender"),
        "{held}"
    );
    let w = l.withdrawals.get_mut(&1).expect("withdrawal 1");
    w.state = State::Completed;
    w.completions.push(Outcome {
        attempt: 1,
        occurrence: 1,
        txid: [7; 32],
        block: fbx_journal::Block {
            hash: [7; 32],
            height: 7,
        },
        network_fee: 1,
        position: Position::new(Generation::new(0), 9),
        ended: None,
    });
    for nonce in [6, 7] {
        let consumed = send(&mut l, 4, nonce).expect_err("a send at or below a consumed nonce");
        assert!(
            consumed
                .to_string()
                .contains("a send's nonce is above the sender's consumed nonces"),
            "{consumed}"
        );
    }
    send(&mut l, 4, 8).expect("a send above the sender's consumed nonce");
}

#[tokio::test]
async fn the_restore_history_refuses_a_seat_address_replay_refuses() {
    let records = pilot_records();
    let seat = find(&records, "deposit_address", "USDT/ethereum");
    let mut history = pilot_ledgers();
    for r in &records[..=seat] {
        if let Body::Custody(event) = &r.body {
            history
                .book_history(r, event)
                .unwrap_or_else(|e| panic!("the vectors' record at {}: {e}", r.position));
        }
    }
    let planted = mainnet_with(
        after(seat),
        &[changed(&records[seat], &[0, 1], |body| {
            body["address"] = "0x00000000000000000000000000000000000a0a02".into();
            body["index"] = 2.into();
            body["nonce"] = "0000000000000000000000000000a0a2".into();
        })],
    );
    let second = planted.last().expect("the planted record");
    let Body::Custody(event) = &second.body else {
        panic!("custody")
    };
    let refused = history
        .book_history(second, event)
        .expect_err("a second Ethereum address for one seat");
    assert!(
        refused.contains("a second address for (account, rail)"),
        "{refused}"
    );
    refused_with(&planted, "a second address for (account, rail)").await;
}

/// Ledgers started from the terms of the rehearsal vectors' journal `journal`: 1 runs on
/// testnet4 and Sepolia, 2 on regtest and anvil.
fn rehearsal_ledgers(journal: usize) -> Ledgers {
    let launch = &pilot_eth_journal(journal)[0];
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &launch.body
    else {
        panic!("launch")
    };
    assert!(terms.is_rehearsal(), "the rehearsal vectors' terms");
    let mut l =
        Ledgers::start(terms.clone(), &Engine::new(EngineConfig::spec1())).expect("ledgers");
    l.set_pilot_launch_hash(launch.hash().expect("hash"));
    l
}

fn body_of(record: &Record) -> serde_json::Value {
    let line: serde_json::Value =
        serde_json::from_str(&record.to_line().expect("line")).expect("json");
    line["body"].clone()
}

fn active_wallet(time: UtcMicros) -> InventoryWallet {
    InventoryWallet {
        state: WalletStatus::Active,
        added: time,
        active_at: time,
        recovery: None,
        events: Vec::new(),
    }
}

#[test]
fn a_rehearsal_owner_wallet_takes_its_networks_address_and_base64_evidence() {
    let records = pilot_eth_journal(2);
    let btc = &records[find(&records, "owner_wallet_added", "bcrt1")];
    let usdt = &records[find(&records, "owner_wallet_added", "USDT/ethereum-anvil")];
    let (b, u) = (body_of(btc), body_of(usdt));
    let text = |v: &serde_json::Value, key: &str| v[key].as_str().expect(key).to_owned();
    let (rail, address) = (text(&b, "rail"), text(&b, "address"));
    assert_eq!(rail, "BTC/bitcoin-regtest");
    let mut l = rehearsal_ledgers(2);
    l.add_inventory_wallet(
        &rail,
        &address,
        &text(&b, "active_at"),
        &text(&b, "evidence"),
        btc.time,
    )
    .expect("a bcrt owner wallet with base64 evidence");
    let added = l
        .key_state
        .wallets
        .get_mut(&(rail.clone(), address.clone()))
        .expect("the wallet");
    added.state = WalletStatus::Suspended;
    added.recovery = Some(Generation::new(1));
    l.confirm_inventory_wallet(&rail, &address, "1", btc.time)
        .expect("its confirmation reads the bcrt form");
    l.remove_inventory_wallet(&rail, &address)
        .expect("its removal reads the bcrt form");
    let usdt_rail = text(&u, "rail");
    l.add_inventory_wallet(
        &usdt_rail,
        &text(&u, "address"),
        &text(&u, "active_at"),
        &text(&u, "evidence"),
        usdt.time,
    )
    .expect("an anvil owner wallet with 0x evidence");
    let token = l
        .rail(&usdt_rail)
        .expect("rail")
        .token
        .clone()
        .expect("a token");
    for (form, rail, address, evidence, reason) in [
        (
            "the mainnet form",
            rail.as_str(),
            "bc1qjs22q3axflnc3p46jayf92vp7ejtr4mr0yyxme",
            text(&b, "evidence"),
            "invalid inventory rail or address",
        ),
        (
            "the testnet4 form",
            rail.as_str(),
            "tb1qjs22q3axflnc3p46jayf92vp7ejtr4mr9zl4q2",
            text(&b, "evidence"),
            "invalid inventory rail or address",
        ),
        (
            "evidence that is not base64 on a Bitcoin wallet",
            rail.as_str(),
            "bcrt1qgrpwwpudufy6ed46ysxcgcy6njtc4jukg7j058",
            "not base64!".to_owned(),
            "invalid owner wallet evidence",
        ),
        (
            "base64 evidence on an Ethereum wallet",
            usdt_rail.as_str(),
            "0x3c44cdddb6a900fa2b585dd299e03d12fa4293bc",
            text(&b, "evidence"),
            "invalid owner wallet evidence",
        ),
        (
            "the rail's own token",
            usdt_rail.as_str(),
            token.as_str(),
            text(&u, "evidence"),
            "invalid inventory rail or address",
        ),
    ] {
        let refused = rehearsal_ledgers(2)
            .add_inventory_wallet(rail, address, &text(&b, "active_at"), &evidence, btc.time)
            .expect_err(form);
        assert!(refused.to_string().contains(reason), "{form}: {refused}");
    }
}

#[test]
fn a_bitcoin_wallet_evidence_is_a_witness_stack() {
    use base64::Engine as _;
    let codec = base64::engine::general_purpose::STANDARD;
    for journal in [1, 2] {
        let records = pilot_eth_journal(journal);
        let btc = &records[find(&records, "owner_wallet_added", "BTC/bitcoin-")];
        let usdt = &records[find(&records, "owner_wallet_added", "USDT/ethereum-")];
        let (b, u) = (body_of(btc), body_of(usdt));
        let text = |v: &serde_json::Value, key: &str| v[key].as_str().expect(key).to_owned();
        let (rail, address, active_at) =
            (text(&b, "rail"), text(&b, "address"), text(&b, "active_at"));
        rehearsal_ledgers(journal)
            .add_inventory_wallet(&rail, &address, &active_at, &text(&b, "evidence"), btc.time)
            .expect("the vectors' witness stack");
        let stack = codec.decode(text(&b, "evidence")).expect("base64");
        let ethereum = text(&u, "evidence");
        assert_eq!(ethereum.len(), 132, "an EIP-191 signature");
        assert!(
            codec
                .decode(&ethereum)
                .is_ok_and(|raw| codec.encode(raw) == ethereum),
            "the EIP-191 form is canonical base64 too"
        );
        let trailing = codec.encode([stack.as_slice(), &[0]].concat());
        let non_minimal = codec.encode([&[0xfd_u8, 2, 0][..], &stack[1..]].concat());
        for (form, evidence) in [
            ("an Ethereum signature", ethereum),
            ("a witness stack with a trailing byte", trailing),
            ("a witness stack with a non-minimal item count", non_minimal),
        ] {
            let refused = rehearsal_ledgers(journal)
                .add_inventory_wallet(&rail, &address, &active_at, &evidence, btc.time)
                .expect_err(form);
            assert!(
                refused
                    .to_string()
                    .contains("invalid owner wallet evidence"),
                "{form}: {refused}"
            );
        }
    }
}

#[test]
fn an_empty_witness_stack_is_not_bitcoin_evidence() {
    let records = pilot_eth_journal(2);
    let btc = &records[find(&records, "owner_wallet_added", "BTC/bitcoin-")];
    let b = body_of(btc);
    let text = |key: &str| b[key].as_str().expect(key).to_owned();
    let refused = rehearsal_ledgers(2)
        .add_inventory_wallet(
            &text("rail"),
            &text("address"),
            &text("active_at"),
            "AA==",
            btc.time,
        )
        .expect_err("an empty witness stack signs nothing");
    assert!(
        refused
            .to_string()
            .contains("invalid owner wallet evidence"),
        "{refused}"
    );
}

#[test]
fn a_rehearsal_bitcoin_withdrawal_is_authorized_and_prepared_on_its_network() {
    let mainnet = pilot_records();
    let authorized = &mainnet[find(&mainnet, "attempt_authorized", "bc1qjs22")];
    let prepared = &mainnet[find(&mainnet, "withdrawal_prepared", "\"change\":1")];
    let Body::Custody(CustodyEvent::Pilot(pilot)) = &authorized.body else {
        panic!("a pilot record")
    };
    let fbx_journal::PilotEvent::Kind(fbx_journal::PilotKind::AttemptAuthorized {
        id,
        amount,
        fence,
        inputs_or_nonce,
        ..
    }) = pilot.as_ref()
    else {
        panic!("an authorization")
    };
    let Body::Custody(preparation) = &prepared.body else {
        panic!("custody")
    };
    let rail = "BTC/bitcoin-testnet4";
    let wallet = "tb1qjs22q3axflnc3p46jayf92vp7ejtr4mr9zl4q2";
    let house = "tb1q7qjvwcn0ae943qldvawkmhaatfvtgxes5alg3m";
    let mut l = rehearsal_ledgers(1);
    insert_withdrawal(&mut l, *id, rail, Asset::Btc, AttemptKind::Send, &[]);
    let w = l.withdrawals.get_mut(id).expect("withdrawal");
    w.state = State::Requested;
    w.attempts.clear();
    w.to = wallet.to_owned();
    w.amount = amount.parse().expect("an amount");
    w.held = w.amount;
    l.key_state.wallets.insert(
        (rail.to_owned(), wallet.to_owned()),
        active_wallet(authorized.time),
    );
    l.houses.insert(
        (rail.to_owned(), house.to_owned()),
        Position::new(Generation::new(0), 0),
    );
    let event = CustodyEvent::Pilot(Box::new(fbx_journal::PilotEvent::Kind(
        fbx_journal::PilotKind::AttemptAuthorized {
            amount: amount.clone(),
            attempt: 1,
            destination: wallet.to_owned(),
            fence: *fence,
            id: *id,
            inputs_or_nonce: inputs_or_nonce.clone(),
            kind: "send".to_owned(),
        },
    )));
    l.inventory_transition(&event, authorized.position, authorized.time)
        .expect("outpoints authorize a testnet4 withdrawal");
    assert!(
        live_authorization(l.withdrawal(*id).expect("withdrawal"), 1),
        "the authorization is live until the withdrawal ends"
    );
    l.prepare_event_check(preparation, prepared.time)
        .expect("the transaction pays the tb wallet and sends its change to the tb house");
}

#[test]
fn a_rehearsal_house_pair_shares_one_address() {
    let mut l = rehearsal_ledgers(1);
    let at = Position::new(Generation::new(0), 6);
    let house = |rail: &str, address: &str, asset| CustodyEvent::HouseAddress {
        rail: rail.to_owned(),
        address: address.to_owned(),
        asset,
    };
    l.add_mainnet_house_address(&house("ETH/ethereum-sepolia", HOUSE, Asset::Eth), at)
        .expect("the ETH house");
    let refused = l
        .add_mainnet_house_address(
            &house(
                "USDT/ethereum-sepolia",
                "0x70997970c51812dc3a010c7d01b50e0d17dc79c8",
                Asset::Usdt,
            ),
            at,
        )
        .expect_err("a second house address on Sepolia");
    assert!(
        refused
            .to_string()
            .contains("different house addresses on one Ethereum network"),
        "{refused}"
    );
    l.add_mainnet_house_address(&house("USDT/ethereum-sepolia", HOUSE, Asset::Usdt), at)
        .expect("the pair shares one address");
}

#[test]
fn a_rehearsal_ethereum_origin_is_one_address() {
    let one = [Some(
        "0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b".to_owned(),
    )];
    let two = [
        Some("0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b".to_owned()),
        Some("0x3be124f372021865d8e1c19cc2c721baf7aa25ed".to_owned()),
    ];
    for rail in [
        "USDT/ethereum",
        "USDT/ethereum-sepolia",
        "USDT/ethereum-anvil",
        "ETH/ethereum-anvil",
    ] {
        check_origin(rail, &one).expect(rail);
        let refused = check_origin(rail, &two).expect_err(rail);
        assert!(
            refused
                .to_string()
                .contains("an Ethereum deposit's origin is its one Transfer log's from"),
            "{rail}: {refused}"
        );
    }
    for rail in ["BTC/bitcoin", "BTC/bitcoin-testnet4", "BTC/bitcoin-regtest"] {
        check_origin(rail, &two).expect("a Bitcoin origin names its inputs");
    }
}

/// The object a published hex fixture holds: its first line's bytes, decoded.
fn published(hex: &str) -> crate::encoding4::Value {
    let line = hex.lines().next().expect("the published bytes");
    let bytes: Vec<u8> = line
        .as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).expect("ASCII"), 16).expect("hex"))
        .collect();
    crate::encoding4::decode(&bytes).expect("the decoder takes the published fixture")
}

/// `check/snapshot_encoding_4_house.hex`: the pilot-eth vectors' `mainnet_usdt` at record 51,
/// in plan 1zr's form of the `pilot` map.
fn house_object() -> crate::encoding4::Value {
    published(include_str!(
        "../../../../../check/snapshot_encoding_4_house.hex"
    ))
}

/// The custody records of `records` booked on scratch ledgers started from its launch, as the
/// restore's scan books them: in journal order, each custody record by `book_history` and a
/// recovery by its cut, the clock moved by every record read and then by the last one.
fn scanned(records: &[Record]) -> Ledgers {
    let Body::Launch {
        custody: Some(terms),
        ..
    } = &records[0].body
    else {
        panic!("a format-2 launch")
    };
    let mut scratch =
        Ledgers::start(terms.clone(), &Engine::new(EngineConfig::spec1())).expect("ledgers");
    scratch.set_pilot_launch_hash(records[0].hash().expect("the launch hash"));
    for r in &records[1..] {
        match &r.body {
            Body::Custody(event) => scratch
                .book_history(r, event)
                .unwrap_or_else(|why| panic!("the scan books the record at {}: {why}", r.position)),
            Body::RegionLossRecovery { parent, .. } => {
                let at = records
                    .iter()
                    .find(|p| p.position == parent.position)
                    .expect("the recovery's parent");
                scratch.inventory_recovery(at.time, r.position.generation());
                scratch.region_loss_paused(r.position);
            }
            _ => continue,
        }
        scratch.inventory_tick(r.time);
    }
    scratch.inventory_tick(records.last().expect("records").time);
    scratch
}

/// The map ending the entry of `key`'s array of `pilot` whose first items are `first`.
fn pilot_entry<'a>(
    object: &'a mut crate::encoding4::Value,
    key: &str,
    first: &[i128],
) -> &'a mut std::collections::BTreeMap<String, crate::encoding4::Value> {
    use crate::encoding4::Value;
    let Value::Map(root) = object else {
        panic!("a snapshot map")
    };
    let Some(Value::Map(pilot)) = root.get_mut("pilot") else {
        panic!("a pilot map")
    };
    let Some(Value::Array(entries)) = pilot.get_mut(key) else {
        panic!("the pilot map's {key}")
    };
    let entry = entries
        .iter_mut()
        .find(|e| {
            matches!(e, Value::Array(items)
                if items.len() > first.len()
                    && items.iter().zip(first).all(|(item, id)| *item == Value::Int(*id)))
        })
        .unwrap_or_else(|| panic!("{key} holds {first:?}"));
    let Value::Array(items) = entry else {
        panic!("an entry")
    };
    let Some(Value::Map(fields)) = items.last_mut() else {
        panic!("{key} {first:?} ends with its map")
    };
    fields
}

/// The integer at `key` of `fields`, changed by `change`.
fn bump(
    fields: &mut std::collections::BTreeMap<String, crate::encoding4::Value>,
    key: &str,
    change: impl FnOnce(i128) -> i128,
) {
    let Some(crate::encoding4::Value::Int(n)) = fields.get_mut(key) else {
        panic!("an integer at {key}")
    };
    *n = change(*n);
}

/// One more than `n`.
fn one_more(n: i128) -> i128 {
    n.checked_add(1).expect("a small number")
}

/// The gas map of `fields`: its `used` doubled and its `effective_price` halved, the same product.
fn regas(fields: &mut std::collections::BTreeMap<String, crate::encoding4::Value>) {
    let Some(crate::encoding4::Value::Map(gas)) = fields.get_mut("gas") else {
        panic!("a gas map")
    };
    bump(gas, "used", |n| n.checked_mul(2).expect("a small gas"));
    bump(gas, "effective_price", |n| {
        assert_eq!(n.checked_rem(2), Some(0), "an even price");
        n.checked_div(2).expect("a price")
    });
}

/// The completion of `attempt` and `occurrence` among `fields`' completions.
fn completion(
    fields: &mut std::collections::BTreeMap<String, crate::encoding4::Value>,
    attempt: i128,
    occurrence: i128,
) -> &mut std::collections::BTreeMap<String, crate::encoding4::Value> {
    use crate::encoding4::Value;
    let Some(Value::Array(completions)) = fields.get_mut("completions") else {
        panic!("completions")
    };
    completions
        .iter_mut()
        .find_map(|c| match c {
            Value::Map(m)
                if m.get("attempt") == Some(&Value::Int(attempt))
                    && m.get("occurrence") == Some(&Value::Int(occurrence)) =>
            {
                Some(m)
            }
            _ => None,
        })
        .expect("the completion")
}

/// A plant: the part it changes and how it changes an object.
type Plant = (&'static str, fn(&mut crate::encoding4::Value));

/// The restore's refusal of an object whose `part` differs from the journal's records.
fn differs(part: &str) -> String {
    format!("its custody {part} differ from what the journal's records give")
}

/// Plan 1zs slice 15 part 3, merge A2 (rows 40 and 42): `book_history` over every custody record of
/// each pilot-eth journal gives what full replay gives: the history parts the restore compares,
/// the failed executions, the receipt gas the writer keeps (none for a resolution at its bound),
/// the failures whose spenders carry gas and the house operations' client ids.
#[tokio::test]
async fn a_restore_scan_books_every_plan_1zr_record_as_replay_does() {
    for journal in 0..3 {
        let records = pilot_eth_journal(journal);
        let (_, full) = crate::replay::replay(&records, &mut Free)
            .await
            .unwrap_or_else(|e| panic!("journal {journal} replays: {e}"));
        let full = full.ledgers.expect("custody");
        let scan = scanned(&records);
        assert!(
            !scan.house_client_ids.is_empty() && !scan.receipt_gas.is_empty(),
            "journal {journal} holds house operations and receipt gas"
        );
        assert_eq!(scan.executions, full.executions, "journal {journal}");
        assert_eq!(scan.receipt_gas, full.receipt_gas, "journal {journal}");
        assert_eq!(scan.gas_failures, full.gas_failures, "journal {journal}");
        assert_eq!(
            scan.house_client_ids, full.house_client_ids,
            "journal {journal}"
        );
        full.clone()
            .fill_from(scan)
            .unwrap_or_else(|why| panic!("journal {journal}'s history parts: {why}"));
    }
}

/// Plan 1zs slice 15 part 3, merge A2 (row 42): the `_house` object agrees with the scan of
/// `mainnet_usdt` through record 51 on every part, and an object differing from it in one plan
/// 1zr value is refused by that value's part.
#[tokio::test]
async fn an_object_differing_from_the_journal_in_any_plan_1zr_value_is_refused() {
    let records = pilot_eth_journal(0);
    let scan = scanned(&records[..51]);
    let fill = |object: &crate::encoding4::Value| {
        let (_, book) = crate::encoding4::parts(object)?;
        book.ledgers.expect("custody").fill_from(scan.clone())
    };
    fill(&house_object()).expect("the house object agrees with the journal's records");
    let plants: [Plant; 5] = [
        ("house operations", |o| {
            bump(
                pilot_entry(o, "house_operations", &[39]),
                "amount",
                one_more,
            );
        }),
        ("executions", |o| {
            regas(pilot_entry(o, "executions", &[39, 1, 1]));
        }),
        ("indices", |o| {
            let Some(crate::encoding4::Value::Int(n)) = pilot_index(o, "indices", 0).last_mut()
            else {
                panic!("an index")
            };
            *n = one_more(*n);
        }),
        ("sender nonces", |o| {
            let Some(crate::encoding4::Value::Int(n)) =
                pilot_index(o, "sender_nonces", 0).last_mut()
            else {
                panic!("a nonce")
            };
            *n = one_more(*n);
        }),
        ("house operations", |o| {
            regas(completion(pilot_entry(o, "house_operations", &[20]), 1, 1));
        }),
    ];
    for (part, plant) in plants {
        let mut object = house_object();
        plant(&mut object);
        assert_eq!(fill(&object).expect_err(part), differs(part));
    }
}

/// The items of the entry at `index` of `key`'s array of `pilot`.
fn pilot_index<'a>(
    object: &'a mut crate::encoding4::Value,
    key: &str,
    index: usize,
) -> &'a mut Vec<crate::encoding4::Value> {
    use crate::encoding4::Value;
    let Value::Map(root) = object else {
        panic!("a snapshot map")
    };
    let Some(Value::Map(pilot)) = root.get_mut("pilot") else {
        panic!("a pilot map")
    };
    let Some(Value::Array(entries)) = pilot.get_mut(key) else {
        panic!("the pilot map's {key}")
    };
    let Some(Value::Array(items)) = entries.get_mut(index) else {
        panic!("{key} holds an entry at {index}")
    };
    items
}

/// Plan 1zs slice 15 part 3, merge B (the flip of A2's
/// `a_house_object_is_refused_by_the_hold_while_it_stands`): over `mainnet_usdt` through record 51
/// and no snapshot record, the restore takes the `_house` object, and the restored writer's state
/// is the object again.
#[tokio::test]
async fn a_house_object_restores_to_itself() {
    let records = pilot_eth_journal(0);
    let (mut db, _dropped) = super::expiry::journal_db(&records[..51]).await;
    let object = house_object();
    let (head, book) = crate::restore4::restore(&mut db, &object)
        .await
        .expect("the journal database answers")
        .unwrap_or_else(|why| panic!("the restore takes the house object: {why}"));
    assert_eq!(
        crate::encoding4::state(head, &book).expect("the restored state"),
        object,
        "the restored writer's state is the object"
    );
}

/// Plan 1zs slice 15 part 3, merge B (A2 as built, item 7): the ledgers an object in plan 1zr's
/// form gives count, in O, a house operation's gas and never its amount, and each live failed
/// execution's gas, so the restored `_house` writer is conserved as the oracle found the object.
#[test]
fn a_restored_house_object_counts_house_gas_and_executions_in_o() {
    let (_, book) = crate::encoding4::parts(&house_object()).expect("the house object's parts");
    book.ledgers
        .as_ref()
        .expect("custody")
        .conserved(book.engine.fee_account())
        .expect("the restored ledgers are conserved");
}

/// Plan 1zs slice 15 part 3, merge B (row 54): the writer's own snapshots of `mainnet_usdt` at
/// record 51 and of `rehearsal_sepolia` at record 91 are the line checker's published `_house` and
/// `_rehearsal_house` fixtures, state and bytes.
#[tokio::test]
async fn the_house_snapshot_fixtures_are_the_writers_bytes() {
    for (journal, cut, fixture) in [
        (
            0,
            51,
            include_str!("../../../../../check/snapshot_encoding_4_house.hex"),
        ),
        (
            1,
            91,
            include_str!("../../../../../check/snapshot_encoding_4_rehearsal_house.hex"),
        ),
    ] {
        let records = pilot_eth_journal(journal);
        let (chain, book) = crate::replay::replay(&records[..cut], &mut Free)
            .await
            .unwrap_or_else(|e| panic!("journal {journal} to record {cut}: {e}"));
        let bytes = crate::snapshot::encode_4(chain.head(), &book)
            .unwrap_or_else(|e| panic!("the writer snapshots journal {journal} at {cut}: {e}"));
        assert_eq!(
            crate::encoding4::decode(&bytes).expect("the writer's bytes decode"),
            published(fixture),
            "journal {journal} at {cut}: the writer's state is the fixture's"
        );
        let written = hex(&bytes);
        assert_eq!(
            Some(written.as_str()),
            fixture.lines().next(),
            "journal {journal} at {cut}: the writer's bytes are the fixture's"
        );
    }
}

/// Plan 1zs slice 15 part 3, merge B (review round 1; row 39): the writer's snapshot of the
/// mainnet journal after record 44's transaction holds, on record 44's resolution at its bound,
/// the `gas` of record 44's body.
#[tokio::test]
async fn a_resolution_at_its_bound_snapshots_with_its_receipt_gas() {
    use crate::encoding4::{Value, get, list};
    let records = pilot_records();
    let body: serde_json::Value =
        serde_json::from_str(&records[43].to_line().expect("line")).expect("json");
    assert_eq!(
        body["kind"], "attempt_resolved",
        "record 44 is the resolution"
    );
    let gas = &body["body"]["gas"];
    let (chain, book) = crate::replay::replay(&records[..46], &mut Free)
        .await
        .expect("the mainnet journal through record 44's transaction");
    let state = crate::encoding4::decode(
        &crate::snapshot::encode_4(chain.head(), &book).expect("the writer's snapshot"),
    )
    .expect("the snapshot decodes");
    let resolution = list(get(get(&state, "custody"), "withdrawals"))
        .iter()
        .flat_map(|w| list(get(&list(w)[1], "resolutions")).to_vec())
        .next()
        .expect("record 44's resolution");
    let number = |key: &str| {
        Value::Int(gas[key].as_str().map_or_else(
            || i128::from(gas[key].as_u64().expect("a number")),
            |t| t.parse().expect("a number"),
        ))
    };
    assert_eq!(*get(get(&resolution, "gas"), "used"), number("used"));
    assert_eq!(
        *get(get(&resolution, "gas"), "effective_price"),
        number("effective_price")
    );
}

/// Plan 1zs slice 15 part 3, merge B (row 38): the writer's snapshot of `rehearsal_sepolia` at
/// record 91 holds on each failure spender the gas its `withdrawal_failed` record carries.
#[tokio::test]
async fn a_failure_snapshots_with_each_spenders_gas() {
    use crate::encoding4::{Value, get, list, text_str};
    let records = pilot_eth_journal(1);
    let (chain, book) = crate::replay::replay(&records[..91], &mut Free)
        .await
        .expect("rehearsal_sepolia to record 91");
    let state = crate::encoding4::decode(
        &crate::snapshot::encode_4(chain.head(), &book).expect("the writer's snapshot"),
    )
    .expect("the snapshot decodes");
    let mut snapshot = std::collections::BTreeMap::new();
    let p = get(&state, "pilot");
    for w in list(get(p, "house_operations"))
        .iter()
        .chain(list(get(get(&state, "custody"), "withdrawals")))
    {
        for f in list(get(&list(w)[1], "failures")) {
            for e in list(get(f, "proof")) {
                for s in list(get(e, "spenders")) {
                    snapshot.insert(text_str(get(s, "txid")).to_owned(), get(s, "gas").clone());
                }
            }
        }
    }
    let mut journal = std::collections::BTreeMap::new();
    for r in &records[..91] {
        let line: serde_json::Value =
            serde_json::from_str(&r.to_line().expect("line")).expect("json");
        if line["kind"] != "withdrawal_failed" {
            continue;
        }
        for e in line["body"]["proof"].as_array().expect("proof") {
            for s in e["spenders"].as_array().expect("spenders") {
                let gas = match &s["gas"] {
                    serde_json::Value::Null => Value::Null,
                    g => crate::encoding4::build::map([
                        (
                            "effective_price",
                            Value::Int(
                                g["effective_price"]
                                    .as_str()
                                    .expect("text")
                                    .parse()
                                    .expect("a number"),
                            ),
                        ),
                        (
                            "used",
                            Value::Int(
                                g["used"].as_str().expect("text").parse().expect("a number"),
                            ),
                        ),
                    ]),
                };
                journal.insert(s["txid"].as_str().expect("txid").to_owned(), gas);
            }
        }
    }
    assert!(
        journal.values().any(|g| *g != Value::Null),
        "the journal holds a failure whose spender carries gas"
    );
    assert_eq!(snapshot, journal, "each spender's gas is the record's");
}

/// Plan 1zs slice 15 part 3, merge B (rows 51 and 52): the decoder refuses a `pilot` map without
/// plan 1zr's four keys, the form the writer wrote before merge B, by "pilot: keys".
#[test]
fn a_pilot_map_without_plan_1zrs_keys_is_refused() {
    use crate::encoding4::Value;
    let mut object = published(include_str!(
        "../../../../../check/snapshot_encoding_4_mainnet_early_zr.hex"
    ));
    let Value::Map(root) = &mut object else {
        panic!("a snapshot map")
    };
    let Some(Value::Map(pilot)) = root.get_mut("pilot") else {
        panic!("a pilot map")
    };
    for key in ["house_operations", "executions", "indices", "sender_nonces"] {
        pilot.remove(key);
    }
    let refused = crate::encoding4::encode_state(&object).expect_err("the form before merge B");
    assert!(refused.contains("pilot: keys"), "{refused}");
}

/// Plan 1zs slice 15 part 3, merge A2 (review round 2): two `_house` objects, each consistent on
/// its own bytes so the decoder takes it, are refused by the restore over `mainnet_usdt` through
/// record 51 and no snapshot record, each by the part it differs in and before the hold: a sweep's
/// amount one higher (with its send's authorized amount, as the decoder requires), and a
/// completion's gas with twice the `used` and half the `effective_price`; from merge B a
/// completion carries its gas, so the restore names its operation's part for both.
#[tokio::test]
async fn a_new_form_object_with_one_wrong_value_is_refused() {
    let records = pilot_eth_journal(0);
    let plants: [Plant; 2] = [
        ("house operations", |o| {
            bump(
                pilot_entry(o, "house_operations", &[39]),
                "amount",
                one_more,
            );
            bump(
                pilot_entry(o, "authorizations", &[39, 1]),
                "amount",
                one_more,
            );
        }),
        ("house operations", |o| {
            regas(completion(pilot_entry(o, "house_operations", &[20]), 1, 1));
        }),
    ];
    for (part, plant) in plants {
        let mut planted = house_object();
        plant(&mut planted);
        let object = crate::encoding4::decode(
            &crate::encoding4::encode_state(&planted)
                .unwrap_or_else(|why| panic!("{part}: the plant encodes: {why}")),
        )
        .unwrap_or_else(|why| panic!("{part}: the decoder takes the plant: {why}"));
        let (mut db, _dropped) = super::expiry::journal_db(&records[..51]).await;
        let Err(why) = crate::restore4::restore(&mut db, &object)
            .await
            .expect("the journal database answers")
        else {
            panic!("{part}: the restore took a wrong value")
        };
        assert_eq!(why, differs(part));
    }
}

/// Plan 1zs slice 15 part 3, merge A2 (review rounds 2 and 3; A1's pass-over flipped): over the
/// mainnet journal through record 29 and no snapshot record, the restore takes the oracle's object
/// of record 29 in plan 1zr's form of the `pilot` map, and the rest of the journal replayed after
/// it gives full replay's state.
#[tokio::test]
async fn a_new_form_object_without_house_operations_restores() {
    let records = pilot_records();
    let (mut db, _dropped) = super::expiry::journal_db(&records[..29]).await;
    let object = published(include_str!(
        "../../../../../check/snapshot_encoding_4_mainnet_early_zr.hex"
    ));
    let (head, book) = crate::restore4::restore(&mut db, &object)
        .await
        .expect("the journal database answers")
        .unwrap_or_else(|why| panic!("the restore takes the record-29 object: {why}"));
    let used = records[..29]
        .iter()
        .map(|r| r.position.generation())
        .collect();
    let (chain, restored) = crate::replay::replay_after(
        fbx_journal::Chain::resume(head, fbx_journal::RecordFormat::Two, None),
        book,
        &records[29..],
        &mut Free,
        used,
    )
    .await
    .expect("the rest of the journal replays after the restore");
    let (full_chain, full) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("the whole mainnet journal");
    assert_eq!(
        crate::encoding4::state(chain.head(), &restored).expect("the restored state"),
        crate::encoding4::state(full_chain.head(), &full).expect("the full state"),
        "restore at record 29 then replay gives full replay's state"
    );
}

/// Plan 1zs slice 15 part 3, merge B (row 41; review round 1): the writer restored from the
/// `_house` object holds the house operations' client ids at their records' positions, as full
/// replay does: the object gives each a placeholder position, and `fill_from` takes the
/// journal's.
#[tokio::test]
async fn a_restored_writer_holds_the_house_client_ids_replay_gives() {
    let records = pilot_eth_journal(0);
    let (mut db, _dropped) = super::expiry::journal_db(&records[..51]).await;
    let (_, book) = crate::restore4::restore(&mut db, &house_object())
        .await
        .expect("the journal database answers")
        .unwrap_or_else(|why| panic!("the restore takes the house object: {why}"));
    let (_, full) = crate::replay::replay(&records[..51], &mut Free)
        .await
        .expect("mainnet_usdt to record 51");
    let restored = &book.ledgers.as_ref().expect("custody").house_client_ids;
    assert!(!restored.is_empty(), "the journal holds house operations");
    assert_eq!(
        restored,
        &full.ledgers.as_ref().expect("custody").house_client_ids,
        "the client ids and their records' positions are full replay's"
    );
}

/// Counts the entries a derivation reads.
#[derive(Default)]
struct Counted(std::cell::Cell<usize>);

impl crate::encoding4::Reads for Counted {
    fn read(&self, n: usize) {
        self.0.set(self.0.get().saturating_add(n));
    }
}

/// Ledgers holding one user withdrawal on `USDT/ethereum` from the house, with `n` sends, the
/// i-th at nonce i with txid `txid(i)`, and a live failure whose proof names every send as a
/// spender; with `twin`, send 2 has send 1's txid.
fn many_spenders(n: u64, twin: bool) -> Ledgers {
    let at = Position::new(Generation::new(0), 1);
    let txid = |i: u64| {
        let mut t = [0_u8; 32];
        t[24..].copy_from_slice(&i.to_be_bytes());
        t
    };
    let sent = |i: u64| if twin && i == 2 { txid(1) } else { txid(i) };
    let mut l = super::pilot_ledgers();
    l.add_house_address("USDT/ethereum", HOUSE, at);
    l.withdrawals.insert(
        1,
        Withdrawal {
            operation: Operation::Withdrawal,
            account: AccountId::new(0xa001),
            client_id: 1,
            rail: "USDT/ethereum".to_owned(),
            asset: Asset::Usdt,
            to: WALLET.to_owned(),
            amount: 1,
            held: 1,
            state: State::InFlight,
            attempts: (1..=n)
                .map(|i| {
                    (
                        i,
                        Attempt {
                            kind: AttemptKind::Send,
                            tx: Vec::new(),
                            txid: sent(i),
                            network_fee: 1,
                            change: None,
                            expiry: None,
                            prepared: at,
                            sent: Some(at),
                            broadcasts: Vec::new(),
                        },
                    )
                })
                .collect(),
            authorized: (1..=n)
                .map(|i| {
                    (
                        i,
                        Authorization {
                            kind: "send".to_owned(),
                            destination: WALLET.to_owned(),
                            amount: "1".to_owned(),
                            input: fbx_journal::InputsOrNonce::Nonce(i),
                            fence: 1,
                            position: at,
                        },
                    )
                })
                .collect(),
            broadcasts: Vec::new(),
            completions: Vec::new(),
            paid_twice: Vec::new(),
            failures: vec![Failure {
                occurrence: 1,
                proof: vec![fbx_journal::ProofAttempt {
                    attempt: 1,
                    spenders: (1..=n)
                        .map(|i| fbx_journal::Spender {
                            block: fbx_journal::Block {
                                hash: [1; 32],
                                height: 1,
                            },
                            txid: sent(i),
                        })
                        .collect(),
                }],
                network_fee: 0,
                position: at,
                ended: None,
            }],
            resolutions: Vec::new(),
            touched: 0,
            reopenings: BTreeMap::new(),
        },
    );
    l
}

/// Plan 1zs slice 15 part 3, merge B (review round 1): deriving `sender_nonces`, which the
/// encoder writes and the restore's comparison derives from both sides, reads each attempt and
/// each failure spender of an operation once: exactly 2n entries for n sends all named as
/// spenders, at 1,000 and at 2,000 sends.
#[test]
fn deriving_sender_nonces_reads_each_attempt_and_spender_once() {
    for n in [1_000_u64, 2_000] {
        let l = many_spenders(n, false);
        let reads = Counted::default();
        let derived = l.sender_nonces_value_as(&reads);
        assert_eq!(
            crate::encoding4::list(&derived).len(),
            1,
            "{n} sends: one sender consumed nonces"
        );
        assert_eq!(
            reads.0.get(),
            usize::try_from(n.checked_mul(2).expect("a count")).expect("a count"),
            "{n} sends: each attempt and each spender read once"
        );
    }
}

/// Plan 1zs slice 15 part 3, merge B (review round 1): a spender whose txid two attempts share
/// is the lower-numbered attempt, as the scan from the front found it, so it consumes that
/// attempt's nonce.
#[test]
fn a_spender_names_the_first_attempt_with_its_txid() {
    let mut l = many_spenders(2, true);
    let w = l.withdrawals.get_mut(&1).expect("the withdrawal");
    w.failures[0].proof[0].spenders.truncate(1);
    let derived = l.sender_nonces_value();
    let entries = crate::encoding4::list(&derived);
    assert_eq!(entries.len(), 1, "one sender");
    assert_eq!(
        crate::encoding4::list(&entries[0])[2],
        crate::encoding4::Value::Int(1),
        "the spender consumes attempt 1's nonce, not attempt 2's"
    );
}

/// Plan 1zs slice 15 part 3, merge B (review round 2): a failure spender whose txid two attempts
/// of an operation share names the lower-numbered attempt in the decoder too, as in the writer
/// (`a_spender_names_the_first_attempt_with_its_txid`). In `_rehearsal_house`, top-up 69's bump
/// (attempt 2) takes its cancel's txid (attempt 3, a live failure's spender) and nonce 9: the
/// object whose house sender has consumed nonce 9 is taken.
#[test]
fn the_decoder_names_the_first_attempt_with_a_shared_txid() {
    use crate::encoding4::Value;
    let mut object = published(include_str!(
        "../../../../../check/snapshot_encoding_4_rehearsal_house.hex"
    ));
    let txid = |fields: &std::collections::BTreeMap<String, Value>| fields["txid"].clone();
    let attempts = pilot_entry(&mut object, "house_operations", &[69]);
    let Some(Value::Array(list)) = attempts.get_mut("attempts") else {
        panic!("attempts")
    };
    let mut by_number = std::collections::BTreeMap::new();
    for entry in list.iter_mut() {
        let Value::Array(items) = entry else {
            panic!("an attempt")
        };
        let (Some(Value::Int(n)), Some(Value::Map(fields))) =
            (items.first().cloned(), items.get_mut(1))
        else {
            panic!("[number, map]")
        };
        by_number.insert(n, fields);
    }
    let cancel = txid(by_number.get(&3).expect("attempt 3"));
    by_number
        .get_mut(&2)
        .expect("attempt 2")
        .insert("txid".to_owned(), cancel);
    pilot_entry(&mut object, "authorizations", &[69, 2])
        .insert("inputs_or_nonce".to_owned(), Value::Int(9));
    let house = Value::Text("0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266".to_owned());
    let Value::Map(root) = &mut object else {
        panic!("a snapshot map")
    };
    let Some(Value::Map(pilot)) = root.get_mut("pilot") else {
        panic!("a pilot map")
    };
    let Some(Value::Array(nonces)) = pilot.get_mut("sender_nonces") else {
        panic!("sender_nonces")
    };
    for entry in nonces.iter_mut() {
        if let Value::Array(items) = entry
            && items.get(1) == Some(&house)
        {
            items[2] = Value::Int(9);
        }
    }
    crate::encoding4::encode_state(&object)
        .expect("the decoder names attempt 2, at nonce 9, for the shared txid");
}
