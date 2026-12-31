//! Plan 1zr slice S3: sweeps and gas top-ups. Each test builds a journal from the pilot-eth
//! vectors' first records, the transactions signed by anvil's accounts (the house is account 0,
//! the seats accounts 1 and 2), and replays it through the writer: a valid control first, then
//! the plant that must be refused for the named check's reason.

use bitcoin::secp256k1::{Message, Secp256k1, SecretKey};
use ed25519_dalek::Signer;
use sha3::{Digest, Keccak256};

use super::zr::{HOUSE, HOUSE_KEY, SEAT_KEY, bytes_of};
use super::*;

const SEAT_1: &str = "0x70997970c51812dc3a010c7d01b50e0d17dc79c8";
const SEAT_2: &str = "0x3c44cdddb6a900fa2b585dd299e03d12fa4293bc";
const SEAT_2_KEY: &str = "5de4111afa1a4b94908f83103eb1f1706367c2e68ca870fc3fb9a804cdab365a";
const OUTSIDE: &str = "0x000000000000000000000000000000000000dead";
const OWNER_WALLET: &str = "0x2dab38adbaa3000ba2e16914e86cb6b30445cb6b";
const TETHER: &str = "0xdac17f958d2ee523a2206206994597c13d831ec7";
const CAP: u128 = 10_000_000_000_000_000;
const TOP_UP_FEE: u128 = 840_000_000_000_000;
const SWEEP_FEE: u128 = 2_400_000_000_000_000;
const CREDITED: u128 = 20_000_000;
const FUNDED: u128 = 1_000_000_000_000_000_000;

const SOURCE: &str = "a sweep's source is a bound deposit address on its rail";
const SWEEPABLE: &str = "a sweep is at most its source's sweepable amount";
const TOP_UP_TERMS: &str = "a top-up pays a seat address of its network within the cap";
const OWN_ADDRESS: &str = "a house operation's transaction pays only our own address";
const WAITS: &str = "a sweep's send waits for its open top-up";
const CLIENT: &str = "a house operation's client_id a journaled one already holds";
const PAUSED: &str = "a house operation is refused while its rail is paused";
const RESERVED: &str = "a nonce is reserved per sender";
const CONSUMED: &str = "a send's nonce is above the sender's consumed nonces";
const TOKEN: &str = "the token is the rail's";
const NETWORK: &str = "a top-up's network is its sweep's network";
const SMALL: u128 = 1_000_000;
const MAX_FEE: u128 = 40_000_000_000;
const PRICE: u128 = 30_000_000_000;
const CANCEL_FEE: u128 = 840_000_000_000_000;
const WITHDRAWN: u128 = 5_000_000;
const SEAT_ACCOUNT: u128 = 0xa001;
const GAS_NEEDED: &str = "an Ethereum completion of a pilot-rules journal carries its gas";
const FAIL_GAS_NEEDED: &str =
    "an Ethereum failure of a pilot-rules journal carries each spender's gas";
const ABOVE_LIMIT: &str = "gas used above the attempt's gas limit";
const ABOVE_PRICE: &str = "an effective price above the attempt's max fee per gas";
const SEAT_SHORT: &str = "a sweep's cancel needs its seat to cover the cancel's own fee";
const HOUSE_GAS_ONLY: &str = "reconciliation lists house operations' gas, never their principal";
const BOOKED_AT_CUT: &str =
    "an out entry names an attempt whose gas a record live at the cut booked";
const LIVE_OUTCOME: &str = "a failed execution of an attempt with a live outcome";
const SPENDER_GAS: &str = "a failure's spender gas is our unbooked attempt's, counted once";

fn house_ledger(asset: Asset) -> AccountId {
    fbx_journal::ledger_id(fbx_journal::Ledger::House, asset)
}

fn suspense_ledger(asset: Asset) -> AccountId {
    fbx_journal::ledger_id(fbx_journal::Ledger::Suspense, asset)
}

#[derive(Clone)]
struct Op {
    id: u64,
    account: AccountId,
    destination: String,
    amount: u128,
}

impl Op {
    fn account(&self) -> AccountId {
        self.account
    }
}

fn fee(used: u128) -> u128 {
    used.checked_mul(PRICE).expect("a small fee")
}

fn gas_json(used: u128, price: u128) -> serde_json::Value {
    serde_json::json!({"effective_price": price.to_string(), "used": used.to_string()})
}

fn spender(txid: &str, gas: Option<u128>) -> serde_json::Value {
    serde_json::json!({
        "block": {"hash": "7f".repeat(32), "height": 26_404_300},
        "gas": gas.map_or(serde_json::Value::Null, |used| gas_json(used, PRICE)),
        "txid": txid,
    })
}

fn withdraw_tx(nonce: u64, amount: u128) -> Tx {
    eth_tx(
        HOUSE_KEY,
        nonce,
        TETHER,
        0,
        &erc20_transfer(OWNER_WALLET, amount),
        60_000,
    )
}

fn cancel_tx(key: &str, nonce: u64, sender: &str) -> Tx {
    eth_tx(key, nonce, sender, 0, &[], 21_000)
}

#[derive(Clone)]
struct Script {
    chain: fbx_journal::Chain,
    records: Vec<Record>,
    time: UtcMicros,
    generation: u128,
    eth: u128,
}

struct Tx {
    raw: String,
    id: String,
    fee: u128,
}

fn eth_tx(key: &str, nonce: u64, to: &str, value: u128, data: &[u8], gas_limit: u128) -> Tx {
    let unsigned = vec![
        uint(1),
        uint(u128::from(nonce)),
        uint(2_000_000_000),
        uint(40_000_000_000),
        uint(gas_limit),
        rlp_string(&bytes_of(to)),
        uint(value),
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
    Tx {
        raw: hex(&raw),
        id: hex(&Keccak256::digest(&raw)),
        fee: gas_limit
            .checked_mul(40_000_000_000)
            .expect("a small gas limit"),
    }
}

fn erc20_transfer(destination: &str, amount: u128) -> Vec<u8> {
    let mut data = vec![0xa9, 0x05, 0x9c, 0xbb];
    data.extend([0_u8; 12]);
    data.extend(bytes_of(destination));
    data.extend([0_u8; 16]);
    data.extend(amount.to_be_bytes());
    data
}

fn top_up_tx(nonce: u64, destination: &str, amount: u128) -> Tx {
    eth_tx(HOUSE_KEY, nonce, destination, amount, &[], 21_000)
}

fn sweep_tx(key: &str, nonce: u64, destination: &str, amount: u128) -> Tx {
    eth_tx(
        key,
        nonce,
        TETHER,
        0,
        &erc20_transfer(destination, amount),
        60_000,
    )
}

async fn refused_with(records: &[Record], reason: &str) {
    let refused = crate::replay::replay(records, &mut Free)
        .await
        .expect_err(reason);
    assert!(refused.to_string().contains(reason), "{reason}: {refused}");
}

async fn taken(records: &[Record], what: &str) -> crate::book::Book {
    match crate::replay::replay(records, &mut Free).await {
        Ok((_, book)) => book,
        Err(e) => panic!("{what} is taken: {e}"),
    }
}

impl Script {
    fn credited() -> Self {
        let vectors = pilot_eth_journal(0);
        let launch = &vectors[0];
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
        let mut records = vec![first];
        for r in &vectors[1..18] {
            records.push(
                chain
                    .append(r.time, r.account, r.body.clone())
                    .expect("a vector record appends"),
            );
        }
        assert_eq!(records, vectors[..18], "the vectors append again unchanged");
        Self {
            chain,
            records,
            time: vectors[17].time,
            generation: launch.position.generation().get(),
            eth: FUNDED,
        }
    }

    fn push(&mut self, account: Option<AccountId>, kind: &str, body: serde_json::Value) -> u64 {
        let mut line = serde_json::json!({
            "account": account.map(|a| format!("{:032x}", a.get())),
            "fmt": 2,
            "gen": format!("{:032x}", self.generation),
            "kind": kind,
            "prev": "0".repeat(64),
            "seq": 1,
            "time": "2026-11-21T01:03:00.000000Z",
        });
        line["body"] = body;
        let parsed = Record::parse_line(&line.to_string())
            .unwrap_or_else(|e| panic!("a {kind} record parses: {e}"));
        let record = self
            .chain
            .append(self.time, parsed.account, parsed.body)
            .expect("a planted record appends");
        let seq = record.position.seq();
        self.records.push(record);
        seq
    }

    fn vector(&mut self, kind: &str, also: &str) {
        let vectors = pilot_eth_journal(0);
        let found = vectors
            .iter()
            .find(|r| {
                let line = r.to_line().expect("line");
                line.contains(&format!("\"kind\":\"{kind}\"")) && line.contains(also)
            })
            .unwrap_or_else(|| panic!("the vectors hold a {kind} with {also}"));
        self.records.push(
            self.chain
                .append(self.time, found.account, found.body.clone())
                .expect("a vector record appends"),
        );
    }

    fn credit_seat_1_again(&mut self) {
        self.vector("deposit_credited", "\"k\":2");
        self.vector("balance", "\"available\":\"23000000\"");
    }

    fn credit_seat_2(&mut self) {
        self.vector("deposit_credited", "\"k\":3");
        self.vector("balance", "\"available\":\"10000000\"");
    }

    fn sweep(&mut self, client: u64, source: &str, amount: u128) -> Op {
        let id = self.push(
            Some(house_ledger(Asset::Usdt)),
            "sweep_requested",
            serde_json::json!({
                "amount": amount.to_string(),
                "client_id": client,
                "rail": "USDT/ethereum",
                "source": source,
            }),
        );
        Op {
            id,
            account: house_ledger(Asset::Usdt),
            destination: HOUSE.to_owned(),
            amount,
        }
    }

    fn top_up(&mut self, client: u64, sweep: &Op, destination: &str, amount: u128) -> Op {
        let id = self.push(
            Some(house_ledger(Asset::Eth)),
            "top_up_requested",
            serde_json::json!({
                "amount": amount.to_string(),
                "client_id": client,
                "destination": destination,
                "rail": "ETH/ethereum",
                "sweep": sweep.id,
            }),
        );
        Op {
            id,
            account: house_ledger(Asset::Eth),
            destination: destination.to_owned(),
            amount,
        }
    }

    fn authorize(&mut self, op: &Op, attempt: u64, kind: &str, destination: &str, nonce: u64) {
        let amount = if kind == "cancel" { 0 } else { op.amount };
        self.push(
            Some(op.account()),
            "attempt_authorized",
            serde_json::json!({
                "amount": amount.to_string(),
                "attempt": attempt,
                "destination": destination,
                "fence": 2,
                "id": op.id,
                "inputs_or_nonce": nonce,
                "kind": kind,
            }),
        );
    }

    fn prepare(&mut self, op: &Op, attempt: u64, kind: &str, tx: &Tx) {
        self.push(
            Some(op.account()),
            "withdrawal_prepared",
            serde_json::json!({
                "attempt": attempt,
                "change": null,
                "expiry": null,
                "fence": 2,
                "id": op.id,
                "kind": kind,
                "network_fee": tx.fee.to_string(),
                "tx": tx.raw,
                "txid": tx.id,
            }),
        );
    }

    fn broadcast(&mut self, op: &Op, attempt: u64) {
        self.push(
            Some(op.account()),
            "withdrawal_broadcast",
            serde_json::json!({
                "attempt": attempt,
                "id": op.id,
                "reason": null,
                "result": "broadcast",
            }),
        );
    }

    fn sent(&mut self, op: &Op, attempt: u64, txid: &str) {
        self.push(
            Some(op.account()),
            "withdrawal_sent",
            serde_json::json!({"attempt": attempt, "id": op.id, "txid": txid}),
        );
    }

    fn send_with(&mut self, op: &Op, attempt: u64, kind: &str, nonce: u64, tx: &Tx) {
        self.authorize(op, attempt, kind, &op.destination.clone(), nonce);
        self.prepare(op, attempt, kind, tx);
        self.broadcast(op, attempt);
        self.sent(op, attempt, &tx.id);
    }

    fn send_top_up(&mut self, op: &Op, nonce: u64) -> String {
        let tx = top_up_tx(nonce, &op.destination, op.amount);
        self.send_with(op, 1, "send", nonce, &tx);
        tx.id
    }

    fn send_sweep(&mut self, op: &Op, key: &str, nonce: u64) -> String {
        let tx = sweep_tx(key, nonce, &op.destination, op.amount);
        self.send_with(op, 1, "send", nonce, &tx);
        tx.id
    }

    fn complete(&mut self, op: &Op, attempt: u64, txid: &str, fee: u128) {
        self.complete_showing(op, attempt, txid, fee, 0);
    }

    fn complete_showing(&mut self, op: &Op, attempt: u64, txid: &str, fee: u128, extra: u128) {
        assert_eq!(fee % MAX_FEE, 0, "a bound of whole gas at the max fee");
        self.complete_gas(op, attempt, txid, fee / MAX_FEE, MAX_FEE, extra);
    }

    fn complete_gas(
        &mut self,
        op: &Op,
        attempt: u64,
        txid: &str,
        used: u128,
        price: u128,
        extra: u128,
    ) {
        let fee = used.checked_mul(price).expect("a small fee");
        self.push(
            Some(op.account()),
            "withdrawal_completed",
            serde_json::json!({
                "attempt": attempt,
                "block": {"hash": "11".repeat(32), "height": 26_404_001},
                "gas": gas_json(used, price),
                "id": op.id,
                "network_fee": fee.to_string(),
                "occurrence": 1,
                "txid": txid,
            }),
        );
        self.eth = self.eth.checked_sub(fee).expect("the house holds the fee");
        let eth = self
            .eth
            .checked_sub(extra)
            .expect("the house holds the fee");
        self.eth_balance(eth);
    }

    fn complete_at_bound(&mut self, op: &Op, attempt: u64, txid: &str, fee: u128) {
        self.push(
            Some(op.account()),
            "withdrawal_completed",
            serde_json::json!({
                "attempt": attempt,
                "block": {"hash": "11".repeat(32), "height": 26_404_001},
                "id": op.id,
                "network_fee": fee.to_string(),
                "occurrence": 1,
                "txid": txid,
            }),
        );
    }

    fn user_balance(&mut self, available: u128, held: u128) {
        self.push(
            Some(AccountId::new(SEAT_ACCOUNT)),
            "balance",
            serde_json::json!({
                "asset": "USDT",
                "available": available.to_string(),
                "book": null,
                "held": held.to_string(),
                "reserved": "0",
            }),
        );
    }

    fn withdrawal(&mut self, client: u64, amount: u128) -> Op {
        let account = AccountId::new(SEAT_ACCOUNT);
        let id = self.push(
            Some(account),
            "withdrawal_requested",
            serde_json::json!({
                "amount": amount.to_string(),
                "client_id": client,
                "fee": "0",
                "rail": "USDT/ethereum",
                "to": OWNER_WALLET,
            }),
        );
        self.user_balance(
            CREDITED.checked_sub(amount).expect("within the credit"),
            amount,
        );
        Op {
            id,
            account,
            destination: OWNER_WALLET.to_owned(),
            amount,
        }
    }

    fn complete_withdrawal(&mut self, op: &Op, attempt: u64, txid: &str, used: u128) {
        self.push(
            Some(op.account()),
            "withdrawal_completed",
            serde_json::json!({
                "attempt": attempt,
                "block": {"hash": "12".repeat(32), "height": 26_404_002},
                "gas": gas_json(used, PRICE),
                "id": op.id,
                "network_fee": fee(used).to_string(),
                "occurrence": 1,
                "txid": txid,
            }),
        );
        self.user_balance(
            CREDITED.checked_sub(op.amount).expect("within the credit"),
            0,
        );
        self.eth = self
            .eth
            .checked_sub(fee(used))
            .expect("the house holds the fee");
        self.eth_balance(self.eth);
    }

    fn execution_body(
        op: &Op,
        attempt: u64,
        txid: &str,
        used: u128,
        price: u128,
    ) -> serde_json::Value {
        serde_json::json!({
            "attempt": attempt,
            "block": {"hash": "ab".repeat(32), "height": 26_404_100},
            "gas": gas_json(used, price),
            "id": op.id,
            "network_fee": used.checked_mul(price).expect("a small fee").to_string(),
            "occurrence": 1,
            "txid": txid,
        })
    }

    fn execution(&mut self, op: &Op, attempt: u64, txid: &str, used: u128) {
        self.push(
            Some(op.account()),
            "attempt_execution_failed",
            Self::execution_body(op, attempt, txid, used, PRICE),
        );
        self.eth = self
            .eth
            .checked_sub(fee(used))
            .expect("the house holds the fee");
        self.eth_balance(self.eth);
    }

    fn fail_with(&mut self, op: &Op, proof: &serde_json::Value, network_fee: u128) {
        self.push(
            Some(op.account()),
            "withdrawal_failed",
            serde_json::json!({
                "id": op.id,
                "network_fee": network_fee.to_string(),
                "occurrence": 1,
                "proof": proof,
            }),
        );
        self.eth = self
            .eth
            .checked_sub(network_fee)
            .expect("the house holds the fee");
        self.eth_balance(self.eth);
    }

    fn suspense_to(&mut self, to: &str, amount: u128) {
        self.push(
            Some(suspense_ledger(Asset::Usdt)),
            "deposit_suspense",
            serde_json::json!({
                "asset": "USDT",
                "block": {"hash": "99".repeat(32), "height": 26_403_720},
                "identity": {
                    "amount": amount.to_string(),
                    "k": 9,
                    "network": "ethereum",
                    "to": to,
                    "token": TETHER,
                    "txid": "98".repeat(32),
                },
                "occurrence": 1,
                "origin": [OUTSIDE],
                "rail": "USDT/ethereum",
                "reason": "unknown_origin",
            }),
        );
        self.push(
            Some(suspense_ledger(Asset::Usdt)),
            "balance",
            serde_json::json!({
                "asset": "USDT",
                "available": amount.to_string(),
                "book": null,
                "held": "0",
                "reserved": "0",
            }),
        );
    }

    fn quarantined_to(&mut self, to: &str, amount: u128) {
        self.push(
            None,
            "deposit_quarantined",
            serde_json::json!({
                "asset": "USDT",
                "block": {"hash": "22".repeat(32), "height": 26_403_710},
                "identity": {
                    "amount": amount.to_string(),
                    "k": 8,
                    "network": "ethereum",
                    "to": to,
                    "token": TETHER,
                    "txid": "33".repeat(32),
                },
                "occurrence": 1,
                "rail": "USDT/ethereum",
                "reason": "over_ceiling",
            }),
        );
    }

    fn eth_balance(&mut self, available: u128) {
        self.push(
            Some(house_ledger(Asset::Eth)),
            "balance",
            serde_json::json!({
                "asset": "ETH",
                "available": available.to_string(),
                "book": null,
                "held": "0",
                "reserved": "0",
            }),
        );
    }

    fn pause(&mut self, rail: &str, nonce: &str) {
        self.push(
            None,
            "rail_paused",
            serde_json::json!({
                "cause": "uncertain_send",
                "nonce": nonce,
                "operators": [],
                "rail": rail,
            }),
        );
    }
}

#[tokio::test]
async fn a_sweep_moves_no_ledger_principal() {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let top_up = s.top_up(2, &sweep, SEAT_1, 5_000_000_000_000_000);
    let gas = s.send_top_up(&top_up, 0);
    s.complete(&top_up, 1, &gas, TOP_UP_FEE);
    let token = s.send_sweep(&sweep, SEAT_KEY, 0);
    let flying = taken(&s.records, "a sweep sent from the seat after its top-up").await;
    let before = flying.ledgers.as_ref().expect("custody");
    let (net, flow) = (
        before.net.get(&Asset::Usdt).copied(),
        before.flow.get(&Asset::Usdt).copied(),
    );
    let mut off_by_one = s.clone();
    off_by_one.complete_showing(&sweep, 1, &token, SWEEP_FEE, 1);
    s.complete(&sweep, 1, &token, SWEEP_FEE);
    let book = taken(&s.records, "the sweep completed").await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(l.house(Asset::Usdt), 0, "the USDT house paid nothing");
    assert_eq!(l.house(Asset::Eth), i128::try_from(s.eth).expect("small"));
    assert_eq!(
        l.outflow.get(&Asset::Usdt).copied().unwrap_or(0),
        0,
        "O never counts a sweep"
    );
    assert_eq!(
        l.outflow.get(&Asset::Eth).copied(),
        Some(i128::try_from(TOP_UP_FEE + SWEEP_FEE).expect("small")),
        "O counts the two network fees"
    );
    assert_eq!(l.net.get(&Asset::Usdt).copied(), net, "N did not move");
    assert_eq!(l.flow.get(&Asset::Usdt).copied(), flow, "G did not move");
    assert!(l.held.is_empty(), "a sweep holds no user's money");
    refused_with(&off_by_one.records, "the journal holds").await;
    let mut principal = Script::credited();
    let swept = principal.sweep(1, SEAT_1, CREDITED);
    let token = principal.send_sweep(&swept, SEAT_KEY, 0);
    principal.complete(&swept, 1, &token, SWEEP_FEE);
    principal.push(
        Some(house_ledger(Asset::Usdt)),
        "balance",
        serde_json::json!({
            "asset": "USDT",
            "available": "0",
            "book": null,
            "held": "0",
            "reserved": "0",
        }),
    );
    refused_with(
        &principal.records,
        "a record the writer writes only inside a transaction",
    )
    .await;
}

#[tokio::test]
async fn a_sweep_beyond_its_sweepable_amount_is_refused() {
    let mut s = Script::credited();
    let mut whole = s.clone();
    whole.sweep(1, SEAT_1, CREDITED);
    taken(&whole.records, "a sweep of the whole credit").await;
    let mut over = s.clone();
    over.sweep(1, SEAT_1, CREDITED + 1);
    refused_with(&over.records, SWEEPABLE).await;
    let mut other = s.clone();
    other.sweep(1, SEAT_2, 1);
    refused_with(&other.records, SWEEPABLE).await;
    let mut outside = s.clone();
    outside.sweep(1, OUTSIDE, 1);
    refused_with(&outside.records, SOURCE).await;
    let mut house = s.clone();
    house.sweep(1, HOUSE, 1);
    refused_with(&house.records, SOURCE).await;

    let first = s.sweep(1, SEAT_1, 12_000_000);
    let mut twice = s.clone();
    twice.sweep(2, SEAT_1, 8_000_000);
    taken(
        &twice.records,
        "the rest of the credit beside an open sweep",
    )
    .await;
    let mut beyond = s.clone();
    beyond.sweep(2, SEAT_1, 8_000_001);
    refused_with(&beyond.records, SWEEPABLE).await;

    let token = s.send_sweep(&first, SEAT_KEY, 0);
    s.complete(&first, 1, &token, SWEEP_FEE);
    let mut done = s.clone();
    done.sweep(2, SEAT_1, 8_000_000);
    taken(&done.records, "the rest beside a completed sweep").await;
    let mut again = s.clone();
    again.sweep(2, SEAT_1, 8_000_001);
    refused_with(&again.records, SWEEPABLE).await;
    s.credit_seat_1_again();
    let mut more = s.clone();
    more.sweep(2, SEAT_1, 11_000_000);
    taken(&more.records, "the rest and the new credit").await;
    let mut beyond_more = s.clone();
    beyond_more.sweep(2, SEAT_1, 11_000_001);
    refused_with(&beyond_more.records, SWEEPABLE).await;
}

#[tokio::test]
async fn only_credits_and_suspense_deposits_to_a_seat_are_sweepable() {
    let mut s = Script::credited();
    s.quarantined_to(SEAT_1, 2_000_000_000_000_000_000);
    s.suspense_to(SEAT_1, 5_000_000);
    let mut whole = s.clone();
    whole.sweep(1, SEAT_1, CREDITED + 5_000_000);
    taken(
        &whole.records,
        "the credit and the suspense deposit, beside a quarantined transfer",
    )
    .await;
    let mut foreign = s.clone();
    foreign.sweep(1, SEAT_1, CREDITED + 5_000_001);
    refused_with(&foreign.records, SWEEPABLE).await;
}

#[tokio::test]
async fn a_top_up_to_an_outside_address_is_refused() {
    let mut s = Script::credited();
    s.credit_seat_2();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let other = s.sweep(2, SEAT_2, 1_000_000);
    let mut paid = s.clone();
    paid.top_up(3, &sweep, SEAT_1, 5_000_000_000_000_000);
    taken(&paid.records, "a top-up to the sweep's own source").await;
    for destination in [OUTSIDE, HOUSE, SEAT_2, OWNER_WALLET] {
        let mut planted = s.clone();
        planted.top_up(3, &sweep, destination, 5_000_000_000_000_000);
        refused_with(&planted.records, TOP_UP_TERMS).await;
    }
    let mut elsewhere = s.clone();
    elsewhere.top_up(3, &other, SEAT_1, 5_000_000_000_000_000);
    refused_with(&elsewhere.records, TOP_UP_TERMS).await;
    let mut paired = s.clone();
    let top_up = paired.top_up(3, &sweep, SEAT_1, 5_000_000_000_000_000);
    let mut of_a_top_up = paired.clone();
    of_a_top_up.top_up(4, &top_up, SEAT_1, 1_000_000_000_000_000);
    refused_with(&of_a_top_up.records, TOP_UP_TERMS).await;
    let mut of_nothing = s.clone();
    let mut missing = sweep.clone();
    missing.id = 9_999;
    of_nothing.top_up(4, &missing, SEAT_1, 1_000_000_000_000_000);
    refused_with(&of_nothing.records, TOP_UP_TERMS).await;
}

#[tokio::test]
async fn a_top_up_above_the_cap_is_refused() {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let mut at_cap = s.clone();
    at_cap.top_up(2, &sweep, SEAT_1, CAP);
    taken(&at_cap.records, "a top-up of exactly the cap").await;
    let mut above = s.clone();
    above.top_up(2, &sweep, SEAT_1, CAP + 1);
    refused_with(&above.records, TOP_UP_TERMS).await;
    let first = s.top_up(2, &sweep, SEAT_1, 6_000_000_000_000_000);
    let mut rest = s.clone();
    rest.top_up(3, &sweep, SEAT_1, 4_000_000_000_000_000);
    taken(&rest.records, "the rest of the cap beside an open top-up").await;
    let mut beyond = s.clone();
    beyond.top_up(3, &sweep, SEAT_1, 4_000_000_000_000_001);
    refused_with(&beyond.records, TOP_UP_TERMS).await;
    let gas = s.send_top_up(&first, 0);
    s.complete(&first, 1, &gas, TOP_UP_FEE);
    let mut done = s.clone();
    done.top_up(3, &sweep, SEAT_1, 4_000_000_000_000_000);
    taken(
        &done.records,
        "the rest of the cap beside a completed top-up",
    )
    .await;
    let mut counted = s.clone();
    counted.top_up(3, &sweep, SEAT_1, 4_000_000_000_000_001);
    refused_with(&counted.records, TOP_UP_TERMS).await;
}

#[tokio::test]
async fn a_sweep_waits_for_its_top_up() {
    let mut s = Script::credited();
    s.credit_seat_2();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let unpaired = s.sweep(2, SEAT_2, 10_000_000);
    let top_up = s.top_up(3, &sweep, SEAT_1, 5_000_000_000_000_000);
    let token = sweep_tx(SEAT_KEY, 0, HOUSE, CREDITED);
    let mut requested = s.clone();
    requested.send_with(&sweep, 1, "send", 0, &token);
    refused_with(&requested.records, WAITS).await;
    let mut alone = s.clone();
    let seat_2 = sweep_tx(SEAT_2_KEY, 0, HOUSE, 10_000_000);
    alone.send_with(&unpaired, 1, "send", 0, &seat_2);
    taken(&alone.records, "a sweep with no top-up needs none").await;
    let gas = s.send_top_up(&top_up, 0);
    let mut flying = s.clone();
    flying.send_with(&sweep, 1, "send", 0, &token);
    refused_with(&flying.records, WAITS).await;
    s.complete(&top_up, 1, &gas, TOP_UP_FEE);
    let mut paid = s.clone();
    paid.send_with(&sweep, 1, "send", 0, &token);
    taken(&paid.records, "a sweep after its top-up completed").await;
}

#[tokio::test]
async fn a_sweep_paying_anyone_but_the_house_is_refused() {
    let mut s = Script::credited();
    s.credit_seat_2();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let mut control = s.clone();
    control.send_sweep(&sweep, SEAT_KEY, 0);
    taken(&control.records, "a sweep to the house").await;
    for destination in [OWNER_WALLET, SEAT_2, SEAT_1, OUTSIDE] {
        let mut planted = s.clone();
        planted.authorize(&sweep, 1, "send", destination, 0);
        refused_with(&planted.records, OWN_ADDRESS).await;
    }
    let mut amount = s.clone();
    let mut short = sweep.clone();
    short.amount = CREDITED - 1;
    amount.authorize(&short, 1, "send", HOUSE, 0);
    refused_with(&amount.records, OWN_ADDRESS).await;

    s.authorize(&sweep, 1, "send", HOUSE, 0);
    let mut signed = s.clone();
    signed.prepare(&sweep, 1, "send", &sweep_tx(SEAT_KEY, 0, HOUSE, CREDITED));
    taken(&signed.records, "the sweep's own transfer to the house").await;
    let sweeps = [
        (
            "a transfer to the owner's wallet",
            sweep_tx(SEAT_KEY, 0, OWNER_WALLET, CREDITED),
        ),
        (
            "a transfer to a seat",
            sweep_tx(SEAT_KEY, 0, SEAT_2, CREDITED),
        ),
        ("another amount", sweep_tx(SEAT_KEY, 0, HOUSE, CREDITED - 1)),
        (
            "ether with the call",
            eth_tx(
                SEAT_KEY,
                0,
                TETHER,
                1,
                &erc20_transfer(HOUSE, CREDITED),
                60_000,
            ),
        ),
        (
            "ether to the owner's wallet",
            eth_tx(SEAT_KEY, 0, OWNER_WALLET, 1_000, &[], 60_000),
        ),
    ];
    for (what, tx) in &sweeps {
        let mut planted = s.clone();
        planted.prepare(&sweep, 1, "send", tx);
        let refused = crate::replay::replay(&planted.records, &mut Free)
            .await
            .expect_err(what);
        assert!(
            refused.to_string().contains(OWN_ADDRESS) || refused.to_string().contains(TOKEN),
            "{what}: {refused}"
        );
    }
    let mut elsewhere = s.clone();
    elsewhere.prepare(
        &sweep,
        1,
        "send",
        &eth_tx(
            SEAT_KEY,
            0,
            OUTSIDE,
            0,
            &erc20_transfer(HOUSE, CREDITED),
            60_000,
        ),
    );
    refused_with(&elsewhere.records, TOKEN).await;
}

#[tokio::test]
async fn a_top_up_pays_only_its_seat_address() {
    let mut t = Script::credited();
    let swept = t.sweep(1, SEAT_1, CREDITED);
    let top_up = t.top_up(2, &swept, SEAT_1, 5_000_000_000_000_000);
    let mut wrong_destination = t.clone();
    wrong_destination.authorize(&top_up, 1, "send", OUTSIDE, 0);
    refused_with(&wrong_destination.records, OWN_ADDRESS).await;
    t.authorize(&top_up, 1, "send", SEAT_1, 0);
    let mut paid = t.clone();
    paid.prepare(
        &top_up,
        1,
        "send",
        &top_up_tx(0, SEAT_1, 5_000_000_000_000_000),
    );
    taken(&paid.records, "a top-up of the seat's address").await;
    let top_ups = [
        (
            "ether to the owner's wallet",
            top_up_tx(0, OWNER_WALLET, 5_000_000_000_000_000),
        ),
        (
            "another amount",
            top_up_tx(0, SEAT_1, 5_000_000_000_000_001),
        ),
        (
            "a call beside the ether",
            eth_tx(HOUSE_KEY, 0, SEAT_1, 5_000_000_000_000_000, &[1], 21_000),
        ),
    ];
    for (what, tx) in &top_ups {
        let mut planted = t.clone();
        planted.prepare(&top_up, 1, "send", tx);
        refused_with_text(&planted.records, OWN_ADDRESS, what).await;
    }
}

async fn refused_with_text(records: &[Record], reason: &str, what: &str) {
    let refused = crate::replay::replay(records, &mut Free)
        .await
        .expect_err(what);
    assert!(
        refused.to_string().contains(reason),
        "{what}: {reason}: {refused}"
    );
}

#[tokio::test]
async fn a_sweep_cancel_self_sends_from_its_source() {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    s.send_sweep(&sweep, SEAT_KEY, 0);
    let mut at_source = s.clone();
    at_source.authorize(&sweep, 2, "cancel", SEAT_1, 0);
    assert_cancel_taken(
        &at_source,
        &sweep,
        SEAT_1,
        "a sweep's cancel self-sending from its source",
    )
    .await;
    for destination in [HOUSE, OWNER_WALLET, OUTSIDE] {
        let mut planted = s.clone();
        planted.authorize(&sweep, 2, "cancel", destination, 0);
        refused_with(&planted.records, OWN_ADDRESS).await;
    }

    let mut t = Script::credited();
    let swept = t.sweep(1, SEAT_1, CREDITED);
    let top_up = t.top_up(2, &swept, SEAT_1, 5_000_000_000_000_000);
    t.send_top_up(&top_up, 0);
    let mut at_house = t.clone();
    at_house.authorize(&top_up, 2, "cancel", HOUSE, 0);
    assert_cancel_taken(
        &at_house,
        &top_up,
        HOUSE,
        "a top-up's cancel self-sending from the house",
    )
    .await;
    let mut to_seat = t.clone();
    to_seat.authorize(&top_up, 2, "cancel", SEAT_1, 0);
    refused_with(&to_seat.records, OWN_ADDRESS).await;
}

/// Replays `script`, whose last record authorizes attempt 2 of `op` as a cancel to `sender`, and
/// checks that the writer took it: the cancel is the newest authorization, it names the sender
/// with nothing, the operation is still open, and no money moved.
async fn assert_cancel_taken(script: &Script, op: &Op, sender: &str, what: &str) {
    let book = taken(&script.records, what).await;
    let l = book.ledgers.as_ref().expect("custody");
    let w = &l.withdrawals[&op.id];
    let cancel = &w.authorized[&2];
    assert_eq!(
        (
            cancel.kind.as_str(),
            cancel.destination.as_str(),
            cancel.amount.as_str()
        ),
        ("cancel", sender, "0"),
        "{what}: the cancel names the sender with nothing"
    );
    assert!(w.is_open(), "{what}: the operation stays open");
    assert_eq!(
        l.house(Asset::Eth),
        i128::try_from(script.eth).expect("small"),
        "{what}: a cancel's authorization moves nothing"
    );
    assert_eq!(l.house(Asset::Usdt), 0, "{what}: no principal moved");
}

#[tokio::test]
async fn a_house_operation_takes_a_cancel_while_sending_or_in_flight() {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let tx = sweep_tx(SEAT_KEY, 0, HOUSE, CREDITED);
    s.authorize(&sweep, 1, "send", HOUSE, 0);
    s.prepare(&sweep, 1, "send", &tx);
    let mut sending = s.clone();
    sending.authorize(&sweep, 2, "cancel", SEAT_1, 0);
    assert_cancel_taken(&sending, &sweep, SEAT_1, "a cancel of a sending sweep").await;
    s.broadcast(&sweep, 1);
    s.sent(&sweep, 1, &tx.id);
    let mut in_flight = s.clone();
    in_flight.authorize(&sweep, 2, "cancel", SEAT_1, 0);
    assert_cancel_taken(&in_flight, &sweep, SEAT_1, "a cancel of an in-flight sweep").await;
    s.complete(&sweep, 1, &tx.id, SWEEP_FEE);
    taken(
        &s.records,
        "the sweep ends by its completion, with no cancel",
    )
    .await;

    let mut t = Script::credited();
    let swept = t.sweep(1, SEAT_1, CREDITED);
    let top_up = t.top_up(2, &swept, SEAT_1, 5_000_000_000_000_000);
    let gas = t.send_top_up(&top_up, 0);
    let mut cancelled = t.clone();
    cancelled.authorize(&top_up, 2, "cancel", HOUSE, 0);
    assert_cancel_taken(
        &cancelled,
        &top_up,
        HOUSE,
        "a cancel of an in-flight top-up",
    )
    .await;
    t.complete(&top_up, 1, &gas, TOP_UP_FEE);
    taken(
        &t.records,
        "the top-up ends by its completion, with no cancel",
    )
    .await;
}

#[tokio::test]
async fn nonces_are_reserved_per_sender_through_real_seat_senders() {
    let mut s = Script::credited();
    s.credit_seat_2();
    let first = s.sweep(1, SEAT_1, CREDITED);
    let second = s.sweep(2, SEAT_2, 4_000_000);
    let third = s.sweep(3, SEAT_2, 4_000_000);
    let gas = s.top_up(4, &first, SEAT_1, 5_000_000_000_000_000);
    let gas_tx = s.send_top_up(&gas, 0);

    let mut other_sender = s.clone();
    other_sender.send_sweep(&second, SEAT_2_KEY, 0);
    taken(
        &other_sender.records,
        "a seat's sweep at the nonce the house holds",
    )
    .await;

    let mut house_again = s.clone();
    let more = house_again.top_up(5, &first, SEAT_1, 5_000_000_000_000_000);
    let tx = top_up_tx(0, SEAT_1, more.amount);
    house_again.send_with(&more, 1, "send", 0, &tx);
    refused_with(&house_again.records, RESERVED).await;
    let mut house_next = s.clone();
    let more = house_next.top_up(5, &first, SEAT_1, 5_000_000_000_000_000);
    let tx = top_up_tx(1, SEAT_1, more.amount);
    house_next.send_with(&more, 1, "send", 1, &tx);
    taken(&house_next.records, "the house's next nonce").await;

    let mut same_seat = other_sender.clone();
    let tx = sweep_tx(SEAT_2_KEY, 0, HOUSE, third.amount);
    same_seat.send_with(&third, 1, "send", 0, &tx);
    refused_with(&same_seat.records, RESERVED).await;
    let mut next_seat = other_sender.clone();
    let tx = sweep_tx(SEAT_2_KEY, 1, HOUSE, third.amount);
    next_seat.send_with(&third, 1, "send", 1, &tx);
    taken(&next_seat.records, "the same seat's next nonce").await;

    s.complete(&gas, 1, &gas_tx, TOP_UP_FEE);
    let mut spent = s.clone();
    let more = spent.top_up(5, &first, SEAT_1, 5_000_000_000_000_000);
    let tx = top_up_tx(0, SEAT_1, more.amount);
    spent.send_with(&more, 1, "send", 0, &tx);
    refused_with(&spent.records, CONSUMED).await;
    let mut after_spent = s.clone();
    let more = after_spent.top_up(5, &first, SEAT_1, 5_000_000_000_000_000);
    let tx = top_up_tx(1, SEAT_1, more.amount);
    after_spent.send_with(&more, 1, "send", 1, &tx);
    taken(
        &after_spent.records,
        "a nonce above the house's consumed one",
    )
    .await;

    let token = s.send_sweep(&first, SEAT_KEY, 0);
    taken(&s.records, "the seat's nonce 0 after the house consumed 0").await;
    s.complete(&first, 1, &token, SWEEP_FEE);
    s.credit_seat_1_again();
    let fourth = s.sweep(6, SEAT_1, 3_000_000);
    let mut seat_spent = s.clone();
    let tx = sweep_tx(SEAT_KEY, 0, HOUSE, fourth.amount);
    seat_spent.send_with(&fourth, 1, "send", 0, &tx);
    refused_with(&seat_spent.records, CONSUMED).await;
    let mut seat_next = s.clone();
    let tx = sweep_tx(SEAT_KEY, 1, HOUSE, fourth.amount);
    seat_next.send_with(&fourth, 1, "send", 1, &tx);
    taken(&seat_next.records, "a nonce above the seat's consumed one").await;
}

#[tokio::test]
async fn house_operations_share_one_client_id_space() {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, 5_000_000);
    let mut distinct = s.clone();
    distinct.sweep(2, SEAT_1, 5_000_000);
    distinct.top_up(3, &sweep, SEAT_1, 5_000_000_000_000_000);
    taken(
        &distinct.records,
        "house operations with distinct client ids",
    )
    .await;
    let mut repeated_sweep = s.clone();
    repeated_sweep.sweep(1, SEAT_1, 5_000_000);
    refused_with(&repeated_sweep.records, CLIENT).await;
    let mut crossed = s.clone();
    crossed.top_up(1, &sweep, SEAT_1, 5_000_000_000_000_000);
    refused_with(&crossed.records, CLIENT).await;
    s.top_up(2, &sweep, SEAT_1, 5_000_000_000_000_000);
    let mut crossed_back = s.clone();
    crossed_back.sweep(2, SEAT_1, 5_000_000);
    refused_with(&crossed_back.records, CLIENT).await;
}

#[tokio::test]
async fn a_house_operation_is_refused_while_its_rail_is_paused() {
    let nonce = "0123456789abcdef0123456789abcdef";
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, 5_000_000);
    let mut open = s.clone();
    open.sweep(2, SEAT_1, 5_000_000);
    open.top_up(3, &sweep, SEAT_1, 5_000_000_000_000_000);
    taken(&open.records, "house operations on unpaused rails").await;
    let mut usdt = s.clone();
    usdt.pause("USDT/ethereum", nonce);
    let mut paused_sweep = usdt.clone();
    paused_sweep.sweep(2, SEAT_1, 5_000_000);
    refused_with(&paused_sweep.records, PAUSED).await;
    let mut eth = s.clone();
    eth.pause("ETH/ethereum", nonce);
    let mut paused_top_up = eth.clone();
    paused_top_up.top_up(2, &sweep, SEAT_1, 5_000_000_000_000_000);
    refused_with(&paused_top_up.records, PAUSED).await;
    let mut other_rail = usdt.clone();
    other_rail.top_up(2, &sweep, SEAT_1, 5_000_000_000_000_000);
    taken(
        &other_rail.records,
        "a top-up while only the USDT rail is paused",
    )
    .await;
}

#[tokio::test]
async fn a_house_operation_books_its_failure_resolution_reopening_and_second_payment() {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let token = s.send_sweep(&sweep, SEAT_KEY, 0);
    let (mut failed, cancelled, cancel) = sweep_with_cancel(Some(CANCEL_FEE));
    failed.prepare(&cancelled, 2, "cancel", &cancel);
    failed.broadcast(&cancelled, 2);
    failed.sent(&cancelled, 2, &cancel.id);
    failed.fail_with(
        &cancelled,
        &serde_json::json!([{"attempt": 1, "spenders": [spender(&cancel.id, Some(21_000))]}]),
        fee(21_000),
    );
    let book = taken(&failed.records, "a sweep failed by its seat's mined cancel").await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(l.withdrawals[&cancelled.id].state, State::Failed);
    assert_eq!(
        l.house(Asset::Eth),
        i128::try_from(failed.eth).expect("small"),
        "the ETH house paid the cancel's gas once"
    );
    assert_eq!(l.house(Asset::Usdt), 0, "a failed sweep moves no principal");
    let mut execution = s.clone();
    execution.execution(&sweep, 1, &token, 45_000);
    let book = taken(&execution.records, "a sweep's reverted send").await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(l.withdrawals[&sweep.id].state, State::InFlight);
    assert_eq!(
        l.house(Asset::Eth),
        i128::try_from(FUNDED - fee(45_000)).expect("small"),
        "the ETH house paid the reverted send's gas"
    );
    assert_eq!(
        l.house(Asset::Usdt),
        0,
        "a reverted sweep moves no principal"
    );
    let mut paused = s.clone();
    paused.pause("USDT/ethereum", "0123456789abcdef0123456789abcdef");
    paused.resolve(&sweep, &Resolve::paid(1, 50_000, RESOLVED_NONCE), false);
    let book = taken(
        &paused.records,
        "both operators' paid resolution of a sweep",
    )
    .await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(l.withdrawals[&sweep.id].state, State::Completed);
    assert_eq!(
        l.house(Asset::Eth),
        i128::try_from(FUNDED - fee(50_000)).expect("small"),
        "the ETH house paid the resolved send's gas, not its bound"
    );
    assert_eq!(
        l.house(Asset::Usdt),
        0,
        "a resolved sweep moves no principal"
    );

    let mut control = s.clone();
    control.complete(&sweep, 1, &token, SWEEP_FEE);
    taken(&control.records, "the sweep's completion").await;
    s.complete(&sweep, 1, &token, SWEEP_FEE);
    let mut reopened = s.clone();
    reopened.reopen(&sweep, 1, 1, SWEEP_FEE);
    let book = taken(&reopened.records, "a reorged sweep completion").await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(l.withdrawals[&sweep.id].state, State::InFlight);
    assert_eq!(
        l.house(Asset::Eth),
        i128::try_from(FUNDED).expect("small"),
        "the reopening returned the completion's gas"
    );
    assert_eq!(
        l.sweepable("USDT/ethereum", SEAT_1),
        0,
        "the reopened sweep still holds its source's amount"
    );
    let (mut paid_twice, revived, second) = revived_sweep();
    paid_twice.paid_twice(&revived, 1, &second, 47_000, 2);
    let book = taken(
        &paid_twice.records,
        "the revived send of a completed sweep mined too",
    )
    .await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(
        l.house(Asset::Eth),
        i128::try_from(FUNDED - fee(50_000) - fee(47_000)).expect("small"),
        "the ETH house paid both mined sends' gas"
    );
    assert_eq!(
        l.house(Asset::Usdt),
        0,
        "a second payment of a sweep moves no principal"
    );
    assert_eq!(
        l.sweepable("USDT/ethereum", SEAT_1),
        0,
        "the sweep holds its source's amount once per payment"
    );
}

/// A sweep of seat 1's whole credit whose first send at nonce 0 reverted, whose second send at
/// nonce 1 completed, and whose revert was then reorged away, reviving the first send: the
/// script, the sweep and the first send's transaction id.
fn revived_sweep() -> (Script, Op, String) {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let first = s.send_sweep(&sweep, SEAT_KEY, 0);
    s.execution(&sweep, 1, &first, 45_000);
    let second = sweep_tx(SEAT_KEY, 1, HOUSE, CREDITED);
    s.send_with(&sweep, 2, "send", 1, &second);
    s.complete_gas(&sweep, 2, &second.id, 50_000, PRICE, 0);
    s.reopen(&sweep, 1, 1, fee(45_000));
    (s, sweep, first)
}

const RESOLVED_NONCE: &str = "89abcdef0123456789abcdef01234567";

/// What a resolution names: its attempt and occurrence, its outcome, the receipt's gas used at
/// [`PRICE`], and its signed nonce.
struct Resolve<'a> {
    attempt: u64,
    occurrence: u64,
    outcome: &'a str,
    used: u128,
    nonce: &'a str,
    price: u128,
    gassed: bool,
}

impl<'a> Resolve<'a> {
    fn paid(attempt: u64, used: u128, nonce: &'a str) -> Self {
        Self {
            attempt,
            occurrence: 1,
            outcome: "paid",
            used,
            nonce,
            price: PRICE,
            gassed: true,
        }
    }

    /// The same resolution with its receipt at `price` per gas.
    fn at(self, price: u128) -> Self {
        Self { price, ..self }
    }

    /// The same resolution in record format 2's form: no `gas`, no `network_fee`.
    fn old(self) -> Self {
        Self {
            gassed: false,
            ..self
        }
    }

    /// What the resolution's receipt charged: its gas used times its price.
    fn fee(&self) -> u128 {
        self.used.checked_mul(self.price).expect("a small fee")
    }

    fn not_paid(attempt: u64, used: u128, nonce: &'a str) -> Self {
        Self {
            outcome: "not_paid",
            ..Self::paid(attempt, used, nonce)
        }
    }
}

/// Both operators' `attempt_resolved` of `op` in its pilot-rules form (plan 1zr section 4): the
/// receipt's gas and its product as the network fee. With `stranger`, a key outside the journal
/// signs in place of the first operator.
fn resolution_body(script: &Script, op: &Op, r: &Resolve, stranger: bool) -> serde_json::Value {
    let vectors = pilot_eth_journal(0);
    let template = vectors
        .iter()
        .find(|r| {
            r.to_line()
                .expect("line")
                .contains("\"kind\":\"attempt_resolved\"")
        })
        .expect("the vectors hold a resolution");
    let template: serde_json::Value =
        serde_json::from_str(&template.to_line().expect("line")).expect("json");
    let mut body = serde_json::json!({
        "attempt": r.attempt,
        "block": {"hash": "88".repeat(32), "height": 26_404_200},
        "evidence": "receipt in block 26404200 read on both providers",
        "gas": gas_json(r.used, r.price),
        "id": op.id,
        "network_fee": r.fee().to_string(),
        "nonce": r.nonce,
        "occurrence": r.occurrence,
        "operators": template["body"]["operators"].clone(),
        "outcome": r.outcome,
    });
    if !r.gassed {
        let fields = body.as_object_mut().expect("a body");
        fields.remove("gas");
        fields.remove("network_fee");
    }
    let unsigned = Record::parse_line(
        &serde_json::json!({
            "account": format!("{:032x}", op.account().get()),
            "body": body,
            "fmt": 2,
            "gen": format!("{:032x}", script.generation),
            "kind": "attempt_resolved",
            "prev": "0".repeat(64),
            "seq": 1,
            "time": "2026-11-21T01:03:00.000000Z",
        })
        .to_string(),
    )
    .expect("the unsigned resolution parses");
    let Body::Custody(event) = &unsigned.body else {
        panic!("custody")
    };
    let message = event
        .mainnet_signed_message(
            vectors[0].hash().expect("launch hash"),
            vectors[0].position.generation(),
        )
        .expect("a signed kind");
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../fbx-journal/tests/record_lines_pilot_eth.json"
    ))
    .expect("fixture");
    let mut operators: Vec<serde_json::Value> = doc["operator_secrets"]
        .as_array()
        .expect("secrets")
        .iter()
        .enumerate()
        .map(|(n, secret)| {
            let key = if stranger && n == 0 {
                ed25519_dalek::SigningKey::from_bytes(&[0x42; 32])
            } else {
                ed25519_dalek::SigningKey::from_bytes(
                    &bytes_of(&format!("0x{}", secret.as_str().expect("hex")))
                        .try_into()
                        .expect("32 bytes"),
                )
            };
            serde_json::json!({
                "operator": hex(key.verifying_key().as_bytes()),
                "signature": hex(&key.sign(&message).to_bytes()),
            })
        })
        .collect();
    operators.sort_by_key(|o| o["operator"].as_str().expect("key").to_owned());
    body["operators"] = serde_json::Value::Array(operators);
    body
}

/// The writer snapshots `records`, and restoring that state through the journal database gives
/// the same state back.
async fn written_and_restored(records: &[Record], what: &str) {
    let (chain, book) = crate::replay::replay(records, &mut Free)
        .await
        .unwrap_or_else(|e| panic!("{what} replays: {e}"));
    crate::snapshot::encode_4(chain.head(), &book)
        .unwrap_or_else(|e| panic!("the writer snapshots {what}: {e}"));
    let restored = Box::pin(restored_then(records, records.len()))
        .await
        .unwrap_or_else(|why| panic!("the restore takes {what}: {why}"));
    assert_eq!(
        crate::encoding4::state(chain.head(), &restored).expect("the restored state"),
        crate::encoding4::state(chain.head(), &book).expect("the replayed state"),
        "{what}: the restored state is the replayed one"
    );
}

/// Plan 1zs slice 15 part 3, merge B (the flip of `a_house_operation_snapshot_waits_for_the_pilot_map`).
#[tokio::test]
async fn a_house_operation_snapshot_is_written_and_restored() {
    let free = Script::credited();
    let (chain, book) = crate::replay::replay(&free.records, &mut Free)
        .await
        .expect("the journal before any house operation");
    crate::snapshot::encode_4(chain.head(), &book)
        .expect("a snapshot of a journal with no house operation");
    let mut held = free.clone();
    held.sweep(1, SEAT_1, CREDITED);
    Box::pin(written_and_restored(
        &held.records,
        "a journal with a sweep",
    ))
    .await;
}

#[tokio::test]
async fn top_ups_of_many_small_sweeps_from_one_seat_share_one_cap() {
    let mut s = Script::credited();
    let first = s.sweep(1, SEAT_1, SMALL);
    let second = s.sweep(2, SEAT_1, SMALL);
    let third = s.sweep(3, SEAT_1, SMALL);
    let top_up = s.top_up(4, &first, SEAT_1, 6_000_000_000_000_000);
    let mut rest = s.clone();
    rest.top_up(5, &second, SEAT_1, 4_000_000_000_000_000);
    taken(
        &rest.records,
        "the rest of the seat's cap through another sweep",
    )
    .await;
    let mut beyond = s.clone();
    beyond.top_up(5, &second, SEAT_1, 4_000_000_000_000_001);
    refused_with(&beyond.records, TOP_UP_TERMS).await;
    s.top_up(5, &second, SEAT_1, 4_000_000_000_000_000);
    let mut drained = s.clone();
    drained.top_up(6, &third, SEAT_1, 1);
    refused_with(&drained.records, TOP_UP_TERMS).await;
    let gas = s.send_top_up(&top_up, 0);
    s.complete(&top_up, 1, &gas, TOP_UP_FEE);
    let mut completed = s.clone();
    completed.top_up(6, &third, SEAT_1, 1);
    refused_with(&completed.records, TOP_UP_TERMS).await;
}

#[tokio::test]
async fn two_seats_each_take_their_own_top_up_cap() {
    let mut s = Script::credited();
    s.credit_seat_2();
    let one = s.sweep(1, SEAT_1, SMALL);
    let two = s.sweep(2, SEAT_2, SMALL);
    s.top_up(3, &one, SEAT_1, CAP);
    let mut other_seat = s.clone();
    other_seat.top_up(4, &two, SEAT_2, CAP);
    taken(&other_seat.records, "the second seat's own cap").await;
    s.top_up(4, &two, SEAT_2, CAP);
    let again_one = s.sweep(5, SEAT_1, SMALL);
    let mut one_more = s.clone();
    one_more.top_up(6, &again_one, SEAT_1, 1);
    refused_with(&one_more.records, TOP_UP_TERMS).await;
    let again_two = s.sweep(6, SEAT_2, SMALL);
    let mut two_more = s.clone();
    two_more.top_up(7, &again_two, SEAT_2, 1);
    refused_with(&two_more.records, TOP_UP_TERMS).await;
}

#[tokio::test]
async fn the_gas_a_completed_sweep_spent_frees_that_much_of_its_seats_cap() {
    let mut s = Script::credited();
    let first = s.sweep(1, SEAT_1, SMALL);
    let second = s.sweep(2, SEAT_1, SMALL);
    let top_up = s.top_up(3, &first, SEAT_1, CAP);
    let gas = s.send_top_up(&top_up, 0);
    s.complete(&top_up, 1, &gas, TOP_UP_FEE);
    let mut full = s.clone();
    full.top_up(4, &second, SEAT_1, 1);
    refused_with(&full.records, TOP_UP_TERMS).await;
    let token = s.send_sweep(&first, SEAT_KEY, 0);
    s.complete(&first, 1, &token, SWEEP_FEE);
    let mut spent = s.clone();
    spent.top_up(4, &second, SEAT_1, SWEEP_FEE);
    taken(&spent.records, "a top-up of the gas the seat spent").await;
    let mut beyond = s.clone();
    beyond.top_up(4, &second, SEAT_1, SWEEP_FEE + 1);
    refused_with(&beyond.records, TOP_UP_TERMS).await;
}

/// Plan 1zr S6 row 7: the index `address_requests` answers counts the seat bindings of the rail's
/// own Ethereum network. No journal holds two Ethereum networks, so a second network's binding is
/// given to the ledger state.
#[tokio::test]
async fn seat_indices_are_counted_per_ethereum_network() {
    let s = Script::credited();
    let book = taken(&s.records, "the seats").await;
    let mut ledgers = book.ledgers.expect("custody");
    let here = ledgers.next_seat_index("USDT/ethereum");
    assert_eq!(
        ledgers.next_seat_index("BTC/bitcoin"),
        None,
        "a Bitcoin rail has no index"
    );
    ledgers.bindings.insert(
        ("USDT/ethereum-sepolia".to_owned(), AccountId::new(0xa001)),
        (
            "0x00000000000000000000000000000000000b0b03".to_owned(),
            Position::new(Generation::new(0), 1),
        ),
    );
    assert_eq!(
        ledgers.next_seat_index("USDT/ethereum"),
        here,
        "another network's binding takes none of this network's indices"
    );
    assert_eq!(ledgers.next_seat_index("USDT/ethereum-sepolia"), Some(2));
    assert_eq!(
        ledgers.next_seat_index("ETH/ethereum-sepolia"),
        Some(2),
        "both rails of a network share its indices"
    );
}

#[tokio::test]
async fn a_top_up_of_another_network_than_its_sweep_is_refused() {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let book = taken(&s.records, "the sweep").await;
    let before = book.ledgers.expect("custody");
    s.top_up(2, &sweep, SEAT_1, 5_000_000_000_000_000);
    let record = s.records.last().expect("the top-up");
    let Body::Custody(CustodyEvent::Pilot(pilot)) = &record.body else {
        panic!("a pilot record")
    };
    let fbx_journal::PilotEvent::Zr(zr) = pilot.as_ref() else {
        panic!("a plan 1zr record")
    };
    let mut control = before.clone();
    control
        .house_request(zr, record.position)
        .expect("the same network is taken");
    let mut other = before;
    other
        .withdrawals
        .get_mut(&sweep.id)
        .expect("the sweep")
        .rail = "USDT/ethereum-sepolia".to_owned();
    let refused = other
        .house_request(zr, record.position)
        .expect_err("another network is refused");
    assert!(refused.to_string().contains(NETWORK), "{refused}");
}

#[tokio::test]
async fn a_sweeps_top_ups_stay_within_the_cap_the_line_checker_states() {
    let mut s = Script::credited();
    let first = s.sweep(1, SEAT_1, SMALL);
    let second = s.sweep(2, SEAT_1, SMALL);
    let token = s.send_sweep(&first, SEAT_KEY, 0);
    s.complete(&first, 1, &token, SWEEP_FEE);
    s.top_up(3, &second, SEAT_1, CAP - SWEEP_FEE * 3);
    let mut within = s.clone();
    within.top_up(4, &second, SEAT_1, SWEEP_FEE * 3);
    taken(
        &within.records,
        "the rest of the sweep's cap, as the line checker counts it",
    )
    .await;
    let mut beyond = s.clone();
    beyond.top_up(4, &second, SEAT_1, SWEEP_FEE * 3 + 1);
    refused_with(&beyond.records, TOP_UP_TERMS).await;
}

/// A sweep of seat 1's whole credit, sent at the seat's nonce 0 after a completed top-up of
/// `top_up` wei (none when `None`), with a cancel authorized at that nonce, and the cancel's
/// transaction: a zero-value self-send from the seat at 21,000 gas and the max fee.
fn sweep_with_cancel(top_up: Option<u128>) -> (Script, Op, Tx) {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    if let Some(amount) = top_up {
        let gas = s.top_up(2, &sweep, SEAT_1, amount);
        let tx = s.send_top_up(&gas, 0);
        s.complete(&gas, 1, &tx, TOP_UP_FEE);
    }
    s.send_sweep(&sweep, SEAT_KEY, 0);
    s.authorize(&sweep, 2, "cancel", SEAT_1, 0);
    (s, sweep, cancel_tx(SEAT_KEY, 0, SEAT_1))
}

fn held(book: &crate::book::Book) -> Option<u128> {
    book.ledgers
        .as_ref()
        .expect("custody")
        .held
        .get(&(AccountId::new(SEAT_ACCOUNT), Asset::Usdt))
        .copied()
}

#[tokio::test]
async fn a_completion_books_actual_gas_not_the_bound() {
    let vectors = pilot_eth_journal(0);
    let reopening = vectors
        .iter()
        .position(|r| {
            r.to_line()
                .expect("line")
                .contains("\"kind\":\"withdrawal_reopened\"")
        })
        .expect("the vectors reopen a sweep");
    let book = taken(
        &vectors[..reopening],
        "the vectors' top-up and sweep, completed with gas below their bounds",
    )
    .await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(
        l.house(Asset::Eth),
        997_870_000_000_000_000,
        "the ETH house paid 21,000 and 50,000 gas at 30 gwei, not 840,000 and 2,400,000 gwei"
    );
    assert_eq!(
        l.outflow.get(&Asset::Eth).copied(),
        Some(630_000_000_000_000 + 1_500_000_000_000_000)
    );

    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let top_up = s.top_up(2, &sweep, SEAT_1, 5_000_000_000_000_000);
    let gas = s.send_top_up(&top_up, 0);
    let withdrawal = s.withdrawal(3, WITHDRAWN);
    let paid = withdraw_tx(1, WITHDRAWN);
    s.send_with(&withdrawal, 1, "send", 1, &paid);
    let mut at_bound = s.clone();
    at_bound.complete_at_bound(&top_up, 1, &gas, TOP_UP_FEE);
    refused_with(&at_bound.records, GAS_NEEDED).await;
    let mut over_limit = s.clone();
    over_limit.complete_gas(&top_up, 1, &gas, 42_000, MAX_FEE / 2, 0);
    refused_with(&over_limit.records, ABOVE_LIMIT).await;
    let mut over_price = s.clone();
    over_price.complete_gas(&top_up, 1, &gas, 21_000, MAX_FEE + 1, 0);
    refused_with(&over_price.records, ABOVE_PRICE).await;
    let mut bound_booked = s.clone();
    bound_booked.complete_gas(&top_up, 1, &gas, 21_000, PRICE, TOP_UP_FEE - fee(21_000));
    refused_with(&bound_booked.records, "the journal holds").await;

    s.complete_gas(&top_up, 1, &gas, 21_000, PRICE, 0);
    s.complete_withdrawal(&withdrawal, 1, &paid.id, 50_000);
    let token = s.send_sweep(&sweep, SEAT_KEY, 0);
    s.complete_gas(&sweep, 1, &token, 50_000, PRICE, 0);
    let book = taken(
        &s.records,
        "a top-up, a withdrawal and a sweep completed with gas",
    )
    .await;
    let l = book.ledgers.as_ref().expect("custody");
    let fees = fee(21_000 + 50_000 + 50_000);
    assert_eq!(
        l.house(Asset::Eth),
        i128::try_from(FUNDED - fees).expect("small"),
        "the ETH house paid each receipt's gas once"
    );
    assert_eq!(
        l.outflow.get(&Asset::Eth).copied(),
        Some(i128::try_from(fees).expect("small"))
    );
    assert_eq!(
        l.outflow.get(&Asset::Usdt).copied(),
        Some(i128::try_from(WITHDRAWN).expect("small")),
        "only the withdrawal's principal left the ledgers"
    );
    assert_eq!(l.house(Asset::Usdt), 0);
    assert_eq!(held(&book), None, "the completion consumed the hold");
}

#[tokio::test]
async fn a_failed_execution_keeps_the_hold_and_frees_the_nonce() {
    let mut s = Script::credited();
    let withdrawal = s.withdrawal(1, WITHDRAWN);
    let first = withdraw_tx(0, WITHDRAWN);
    s.send_with(&withdrawal, 1, "send", 0, &first);
    let sweep = s.sweep(2, SEAT_1, CREDITED);
    let top_up = s.top_up(3, &sweep, SEAT_1, 5_000_000_000_000_000);
    let mut reserved = s.clone();
    reserved.send_with(&top_up, 1, "send", 0, &top_up_tx(0, SEAT_1, top_up.amount));
    refused_with(&reserved.records, RESERVED).await;
    let mut over_limit = s.clone();
    over_limit.push(
        Some(withdrawal.account()),
        "attempt_execution_failed",
        Script::execution_body(&withdrawal, 1, &first.id, 60_001, PRICE),
    );
    refused_with(&over_limit.records, ABOVE_LIMIT).await;

    s.execution(&withdrawal, 1, &first.id, 45_000);
    let book = taken(&s.records, "a withdrawal's reverted send").await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(held(&book), Some(WITHDRAWN), "the hold stays");
    assert_eq!(l.withdrawals[&withdrawal.id].state, State::InFlight);
    assert_eq!(
        l.house(Asset::Eth),
        i128::try_from(FUNDED - fee(45_000)).expect("small"),
        "the ETH house paid the reverted send's gas"
    );
    assert_eq!(
        l.outflow.get(&Asset::Usdt).copied().unwrap_or(0),
        0,
        "no principal left"
    );

    let mut again = s.clone();
    again.push(
        Some(withdrawal.account()),
        "attempt_execution_failed",
        Script::execution_body(&withdrawal, 1, &first.id, 46_000, PRICE),
    );
    refused_with(&again.records, LIVE_OUTCOME).await;
    let mut consumed = s.clone();
    consumed.send_with(&top_up, 1, "send", 0, &top_up_tx(0, SEAT_1, top_up.amount));
    refused_with(&consumed.records, CONSUMED).await;
    let mut house_next = s.clone();
    house_next.send_with(&top_up, 1, "send", 1, &top_up_tx(1, SEAT_1, top_up.amount));
    taken(
        &house_next.records,
        "another house operation at the next nonce",
    )
    .await;
    let mut same_nonce = s.clone();
    same_nonce.send_with(&withdrawal, 2, "send", 0, &withdraw_tx(0, WITHDRAWN));
    refused_with(&same_nonce.records, "authorization does not conflict").await;

    let second = withdraw_tx(1, WITHDRAWN);
    s.send_with(&withdrawal, 2, "send", 1, &second);
    let book = taken(&s.records, "a new send at the next nonce after the revert").await;
    assert_eq!(held(&book), Some(WITHDRAWN), "the hold still stays");
    s.complete_withdrawal(&withdrawal, 2, &second.id, 50_000);
    let book = taken(&s.records, "the new send completed").await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(held(&book), None, "the completion consumed the hold once");
    assert_eq!(
        l.house(Asset::Eth),
        i128::try_from(FUNDED - fee(45_000 + 50_000)).expect("small")
    );
    let mut after_completion = s.clone();
    after_completion.push(
        Some(withdrawal.account()),
        "attempt_execution_failed",
        Script::execution_body(&withdrawal, 2, &second.id, 45_000, PRICE),
    );
    refused_with(&after_completion.records, LIVE_OUTCOME).await;
}

#[tokio::test]
async fn a_failed_sweep_execution_moves_no_principal_and_frees_the_seat_nonce() {
    let mut t = Script::credited();
    let swept = t.sweep(1, SEAT_1, CREDITED);
    let token = t.send_sweep(&swept, SEAT_KEY, 0);
    t.execution(&swept, 1, &token, 45_000);
    let mut more = t.clone();
    more.sweep(2, SEAT_1, 1);
    refused_with(&more.records, SWEEPABLE).await;
    let mut seat_again = t.clone();
    seat_again.send_with(
        &swept,
        2,
        "send",
        0,
        &sweep_tx(SEAT_KEY, 0, HOUSE, CREDITED),
    );
    refused_with(&seat_again.records, "authorization does not conflict").await;
    t.send_with(
        &swept,
        2,
        "send",
        1,
        &sweep_tx(SEAT_KEY, 1, HOUSE, CREDITED),
    );
    let book = taken(&t.records, "the sweep's next send at the seat's next nonce").await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(
        l.house(Asset::Usdt),
        0,
        "a reverted sweep moves no principal"
    );
    assert_eq!(
        l.house(Asset::Eth),
        i128::try_from(FUNDED - fee(45_000)).expect("small")
    );
}

/// Plan 1zs slice 15 part 3, merge B (the flip of `a_snapshot_waits_for_s5_after_a_failed_execution`).
#[tokio::test]
async fn a_snapshot_after_a_failed_execution_is_written_and_restored() {
    let mut alone = Script::credited();
    let only = alone.withdrawal(1, WITHDRAWN);
    let first = withdraw_tx(0, WITHDRAWN);
    alone.send_with(&only, 1, "send", 0, &first);
    Box::pin(written_and_restored(
        &alone.records,
        "a withdrawal in flight",
    ))
    .await;
    alone.execution(&only, 1, &first.id, 45_000);
    Box::pin(written_and_restored(
        &alone.records,
        "a withdrawal's reverted send",
    ))
    .await;
}

fn first_out(op: &Op, amount: u128) -> FinalOut {
    FinalOut {
        id: op.id,
        attempt: 1,
        amount,
    }
}

/// Replays `script` and reconciles `asset` at its head against a chain that holds what the
/// journal owes less `spent`, with `out` the final attempts the journal does not hold yet, and
/// returns the difference the writer would write.
async fn reconcile(
    script: &Script,
    asset: Asset,
    out: Vec<FinalOut>,
    spent: u128,
) -> Result<i128, WriterError> {
    let book = taken(&script.records, "the journal before its reconciliation").await;
    let at = script.records.last().expect("records").position;
    let mut l = book.ledgers.clone().expect("custody");
    let cut = l.cut(asset, at).expect("a cut");
    let mut heights: Vec<RailHeight> = l
        .terms
        .rails()
        .iter()
        .filter(|rail| rail_asset(&rail.id) == Some(asset))
        .map(|rail| RailHeight {
            rail: rail.id.clone(),
            block: Block {
                hash: [7; 32],
                height: 26_404_500,
            },
        })
        .collect();
    heights.sort_by(|x, y| x.rail.cmp(&y.rail));
    let reading = ChainReading {
        heights,
        holdings: u128::try_from(cut.owed)
            .expect("owed is not negative")
            .checked_sub(spent)
            .expect("the chain spent less than it held"),
        final_unjournaled_in: Vec::new(),
        final_unjournaled_out: out,
        foreign: Vec::new(),
    };
    let CustodyEvent::Reconciliation { difference, .. } = l.reconcile_check(asset, at, reading)?
    else {
        panic!("a reconciliation")
    };
    Ok(difference)
}

#[tokio::test]
async fn reconciliation_counts_house_gas_not_principal() {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let top_up = s.top_up(2, &sweep, SEAT_1, 5_000_000_000_000_000);
    s.send_top_up(&top_up, 0);
    let gas = fee(21_000);
    let difference = reconcile(&s, Asset::Eth, vec![first_out(&top_up, gas)], gas)
        .await
        .expect("the top-up's gas in the ETH record");
    assert_eq!(
        difference, 0,
        "the gas the chain spent is counted; the top-up's ETH stays ours at the seat"
    );
    let with_principal = gas + top_up.amount;
    let principal = reconcile(
        &s,
        Asset::Eth,
        vec![first_out(&top_up, with_principal)],
        with_principal,
    )
    .await
    .expect_err("the top-up's principal in the ETH record");
    assert!(
        principal.to_string().contains(HOUSE_GAS_ONLY),
        "{principal}"
    );

    let mut t = Script::credited();
    let flying = t.sweep(1, SEAT_1, CREDITED);
    t.send_sweep(&flying, SEAT_KEY, 0);
    let difference = reconcile(
        &t,
        Asset::Eth,
        vec![first_out(&flying, fee(50_000))],
        fee(50_000),
    )
    .await
    .expect("the sweep's gas in the ETH record");
    assert_eq!(difference, 0);
    let swept = reconcile(&t, Asset::Usdt, vec![first_out(&flying, flying.amount)], 0)
        .await
        .expect_err("a sweep's principal in the USDT record");
    assert!(swept.to_string().contains(HOUSE_GAS_ONLY), "{swept}");
}

#[tokio::test]
async fn reconciliation_refuses_gas_a_live_record_booked_at_the_cut() {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let top_up = s.top_up(2, &sweep, SEAT_1, 5_000_000_000_000_000);
    let gas = s.send_top_up(&top_up, 0);
    s.complete_gas(&top_up, 1, &gas, 21_000, PRICE, 0);
    let booked = reconcile(&s, Asset::Eth, vec![first_out(&top_up, fee(21_000))], 0)
        .await
        .expect_err("gas a live completion booked at the cut");
    assert!(booked.to_string().contains(BOOKED_AT_CUT), "{booked}");
    let difference = reconcile(&s, Asset::Eth, Vec::new(), 0)
        .await
        .expect("the completed top-up's gas is in owed");
    assert_eq!(difference, 0);

    let mut t = Script::credited();
    let withdrawal = t.withdrawal(1, WITHDRAWN);
    let sent = withdraw_tx(0, WITHDRAWN);
    t.send_with(&withdrawal, 1, "send", 0, &sent);
    t.execution(&withdrawal, 1, &sent.id, 45_000);
    let executed = reconcile(&t, Asset::Eth, vec![first_out(&withdrawal, fee(45_000))], 0)
        .await
        .expect_err("gas a live failed execution booked at the cut");
    assert!(executed.to_string().contains(BOOKED_AT_CUT), "{executed}");
}

#[tokio::test]
async fn a_sweep_cancel_needs_its_seat_to_cover_its_own_fee() {
    let (mut exact, sweep, cancel) = sweep_with_cancel(Some(CANCEL_FEE));
    assert_eq!(cancel.fee, CANCEL_FEE, "the cancel's bound");
    exact.prepare(&sweep, 2, "cancel", &cancel);
    taken(&exact.records, "a cancel the seat's top-up covers exactly").await;
    let (mut short, sweep, cancel) = sweep_with_cancel(Some(CANCEL_FEE - 1));
    short.prepare(&sweep, 2, "cancel", &cancel);
    refused_with(&short.records, SEAT_SHORT).await;
    let (mut none, sweep, cancel) = sweep_with_cancel(None);
    none.prepare(&sweep, 2, "cancel", &cancel);
    refused_with(&none.records, SEAT_SHORT).await;
    let (mut wrong_key, sweep, _) = sweep_with_cancel(Some(CANCEL_FEE));
    wrong_key.prepare(&sweep, 2, "cancel", &cancel_tx(HOUSE_KEY, 0, SEAT_1));
    refused_with(
        &wrong_key.records,
        "an Ethereum preparation's signer is the operation's sender",
    )
    .await;

    let spent_by = |top_up: u128| {
        let mut s = Script::credited();
        let sweep = s.sweep(1, SEAT_1, CREDITED);
        let gas = s.top_up(2, &sweep, SEAT_1, top_up);
        let tx = s.send_top_up(&gas, 0);
        s.complete(&gas, 1, &tx, TOP_UP_FEE);
        let token = s.send_sweep(&sweep, SEAT_KEY, 0);
        s.execution(&sweep, 1, &token, 45_000);
        s.send_with(
            &sweep,
            2,
            "send",
            1,
            &sweep_tx(SEAT_KEY, 1, HOUSE, CREDITED),
        );
        s.authorize(&sweep, 3, "cancel", SEAT_1, 1);
        s.prepare(&sweep, 3, "cancel", &cancel_tx(SEAT_KEY, 1, SEAT_1));
        s
    };
    let covered = spent_by(fee(45_000) + CANCEL_FEE);
    taken(
        &covered.records,
        "a cancel the top-up covers after the reverted send's gas",
    )
    .await;
    let spent = spent_by(fee(45_000) + CANCEL_FEE - 1);
    refused_with(&spent.records, SEAT_SHORT).await;

    let mut t = Script::credited();
    let swept = t.sweep(1, SEAT_1, CREDITED);
    let top_up = t.top_up(2, &swept, SEAT_1, CANCEL_FEE);
    t.send_top_up(&top_up, 0);
    t.authorize(&top_up, 2, "cancel", HOUSE, 0);
    t.prepare(&top_up, 2, "cancel", &cancel_tx(HOUSE_KEY, 0, HOUSE));
    taken(
        &t.records,
        "a top-up's cancel from the house, with no seat gate",
    )
    .await;
}

#[tokio::test]
async fn a_cancelled_sweep_fails_with_its_seats_cancel_gas_once() {
    let (mut s, sweep, cancel) = sweep_with_cancel(Some(2 * CANCEL_FEE));
    s.prepare(&sweep, 2, "cancel", &cancel);
    s.broadcast(&sweep, 2);
    s.sent(&sweep, 2, &cancel.id);
    let proof = |gas: Option<u128>| serde_json::json!([{"attempt": 1, "spenders": [spender(&cancel.id, gas)]}]);
    let mut twice = s.clone();
    twice.fail_with(&sweep, &proof(Some(21_000)), 2 * fee(21_000));
    refused_with(&twice.records, SPENDER_GAS).await;
    let mut unbooked = s.clone();
    unbooked.fail_with(&sweep, &proof(None), 0);
    refused_with(&unbooked.records, SPENDER_GAS).await;
    let mut base = s.clone();
    base.push(
        Some(sweep.account()),
        "withdrawal_failed",
        serde_json::json!({
            "id": sweep.id,
            "network_fee": CANCEL_FEE.to_string(),
            "occurrence": 1,
            "proof": [{"attempt": 1, "spenders": [{
                "block": {"hash": "7f".repeat(32), "height": 26_404_300},
                "txid": cancel.id,
            }]}],
        }),
    );
    refused_with(&base.records, FAIL_GAS_NEEDED).await;

    s.fail_with(&sweep, &proof(Some(21_000)), fee(21_000));
    let book = taken(&s.records, "the sweep failed by its mined cancel").await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(l.withdrawals[&sweep.id].state, State::Failed);
    assert_eq!(
        l.house(Asset::Eth),
        i128::try_from(FUNDED - TOP_UP_FEE - fee(21_000)).expect("small"),
        "the ETH house paid the top-up and the cancel's gas, each once"
    );
    assert_eq!(l.house(Asset::Usdt), 0, "a failed sweep moves no principal");
    let mut again = s.clone();
    let next = again.sweep(3, SEAT_1, CREDITED);
    taken(
        &again.records,
        "the failed sweep's amount is sweepable again",
    )
    .await;
    let mut reused = again.clone();
    reused.send_with(&next, 1, "send", 0, &sweep_tx(SEAT_KEY, 0, HOUSE, CREDITED));
    refused_with(&reused.records, CONSUMED).await;
    again.send_with(&next, 1, "send", 1, &sweep_tx(SEAT_KEY, 1, HOUSE, CREDITED));
    taken(
        &again.records,
        "a sweep at the seat's next nonce after its cancel",
    )
    .await;

    let mut t = Script::credited();
    let swept = t.sweep(1, SEAT_1, CREDITED);
    let top_up = t.top_up(2, &swept, SEAT_1, CANCEL_FEE);
    t.send_top_up(&top_up, 0);
    let stop = cancel_tx(HOUSE_KEY, 0, HOUSE);
    t.authorize(&top_up, 2, "cancel", HOUSE, 0);
    t.prepare(&top_up, 2, "cancel", &stop);
    t.broadcast(&top_up, 2);
    t.sent(&top_up, 2, &stop.id);
    t.fail_with(
        &top_up,
        &serde_json::json!([{"attempt": 1, "spenders": [spender(&stop.id, Some(21_000))]}]),
        fee(21_000),
    );
    let book = taken(&t.records, "a top-up failed by the house's mined cancel").await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(
        l.house(Asset::Eth),
        i128::try_from(FUNDED - fee(21_000)).expect("small"),
        "only the cancel's gas left the ETH house"
    );
    let mut sweep_cancel = t.clone();
    sweep_cancel.send_sweep(&swept, SEAT_KEY, 0);
    sweep_cancel.authorize(&swept, 2, "cancel", SEAT_1, 0);
    sweep_cancel.prepare(&swept, 2, "cancel", &cancel_tx(SEAT_KEY, 0, SEAT_1));
    refused_with(&sweep_cancel.records, SEAT_SHORT).await;
}

#[tokio::test]
async fn a_restore_rebuilds_the_seat_balance_a_sweep_cancel_needs() {
    let (mut short, sweep, cancel) = sweep_with_cancel(Some(CANCEL_FEE - 1));
    short.prepare(&sweep, 2, "cancel", &cancel);
    let (mut exact, sweep, cancel) = sweep_with_cancel(Some(CANCEL_FEE));
    exact.prepare(&sweep, 2, "cancel", &cancel);
    let cut = Script::credited().records.len();
    let (cut_chain, cut_book) = crate::replay::replay(&short.records[..cut], &mut Free)
        .await
        .expect("the journal before any house operation");
    let bytes = crate::snapshot::encode_4(cut_chain.head(), &cut_book)
        .expect("a snapshot before any house operation");
    for (journal, refused) in [(&short, true), (&exact, false)] {
        let full = crate::replay::replay(&journal.records, &mut Free).await;
        let value = crate::encoding4::decode(&bytes).expect("the snapshot decodes");
        let (head, mut book) = crate::encoding4::parts(&value).expect("the snapshot restores");
        book.ledgers
            .as_mut()
            .expect("the restored book holds ledgers")
            .fill_from(cut_book.ledgers.clone().expect("the cut's ledgers"))
            .expect("the snapshot agrees with the journal");
        let used = journal.records[..cut]
            .iter()
            .map(|r| r.position.generation())
            .collect();
        let restored = crate::replay::replay_after(
            fbx_journal::Chain::resume(head, fbx_journal::RecordFormat::Two, None),
            book,
            &journal.records[cut..],
            &mut Free,
            used,
        )
        .await;
        assert_eq!(full.is_err(), refused, "full replay");
        assert_eq!(
            restored.is_err(),
            refused,
            "the restored tail answers as full replay"
        );
        if refused {
            for answer in [full.err(), restored.err()] {
                let why = answer.expect("refused").to_string();
                assert!(why.contains(SEAT_SHORT), "{why}");
            }
        }
    }
    let mut funded = Script::credited();
    let swept = funded.sweep(1, SEAT_1, CREDITED);
    let top_up = funded.top_up(2, &swept, SEAT_1, CANCEL_FEE);
    let tx = funded.send_top_up(&top_up, 0);
    funded.complete(&top_up, 1, &tx, TOP_UP_FEE);
    let (chain, book) = crate::replay::replay(&funded.records, &mut Free)
        .await
        .expect("a funded seat");
    drop((chain, book));
    Box::pin(written_and_restored(
        &funded.records,
        "a seat funded by a completed top-up",
    ))
    .await;
}

const KILLED: &str =
    "a failure proof names the attempts a failed execution killed, with its transaction";
const CHECKER_SEAT: &str = "a sweep's cancel needs its seat to cover the cancel's own fee";
const CHECKER_KILLED: &str = "a failure proof names attempts killed by a failed execution";

/// The checks the independent checker, `check/journal_lines.py`, fails for `records` run as a
/// pilot-eth journal beside the repository's own vector files (plan 1zr section 7). It fails hard
/// when python3 cannot run the checker, and when the checker's exit code and its failures differ.
fn checker_fails(records: &[Record]) -> Vec<String> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repository root");
    let vectors: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../fbx-journal/tests/record_lines_pilot_eth.json"
    ))
    .expect("fixture");
    let lines: Vec<serde_json::Value> = records
        .iter()
        .map(|r| {
            serde_json::json!({
                "hash": r.hash().expect("a hash").to_string(),
                "line": r.to_line().expect("a line"),
            })
        })
        .collect();
    let doc = serde_json::json!({
        "journals": [{"lines": lines, "name": "slice13"}],
        "operator_secrets": vectors["operator_secrets"],
    });
    let path =
        std::env::temp_dir().join(format!("fbx-checker-{:016x}.json", rand::random::<u64>()));
    std::fs::write(&path, doc.to_string()).expect("the journal file is written");
    let tests = root.join("crates/fbx-journal/tests");
    let out = std::process::Command::new("python3")
        .arg("-I")
        .arg(root.join("check/journal_lines.py"))
        .args(
            [
                "record_lines.json",
                "record_lines_format2.json",
                "record_lines_mainnet.json",
                "record_lines_faucet.json",
            ]
            .map(|name| tests.join(name)),
        )
        .arg(&path)
        .output()
        .expect("python3 runs the checker");
    std::fs::remove_file(&path).expect("the journal file is removed");
    let stdout = String::from_utf8(out.stdout).expect("the checker writes UTF-8");
    let fails: Vec<String> = stdout
        .lines()
        .filter(|line| line.starts_with("FAIL "))
        .map(str::to_owned)
        .collect();
    assert_eq!(
        out.status.success(),
        fails.is_empty(),
        "the checker's exit code follows its failures: {fails:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    fails
}

/// Asserts the writer and the checker both take `script`'s journal.
async fn both_take(script: &Script, what: &str) {
    taken(&script.records, what).await;
    assert_eq!(
        checker_fails(&script.records),
        Vec::<String>::new(),
        "{what}"
    );
}

/// Asserts the writer refuses `script`'s journal for `writer` and the checker's first failed
/// check is the one named `checker`; the balances after a refused record may fail after it.
async fn both_refuse(script: &Script, writer: &str, checker: &str) {
    refused_with(&script.records, writer).await;
    let fails = checker_fails(&script.records);
    assert!(
        fails.first().is_some_and(|f| f.contains(checker)),
        "the checker's first refusal is {checker}: {fails:?}"
    );
}

/// A withdrawal of seat 1 whose first send at the house's nonce 0 reverted, a second send at
/// nonce 1, and the house's mined cancel at nonce 1: the first send's transaction and the cancel.
fn killed_withdrawal() -> (Script, Op, Tx, Tx) {
    let mut s = Script::credited();
    let withdrawal = s.withdrawal(1, WITHDRAWN);
    let first = withdraw_tx(0, WITHDRAWN);
    s.send_with(&withdrawal, 1, "send", 0, &first);
    s.execution(&withdrawal, 1, &first.id, 45_000);
    s.send_with(&withdrawal, 2, "send", 1, &withdraw_tx(1, WITHDRAWN));
    let stop = cancel_tx(HOUSE_KEY, 1, HOUSE);
    s.authorize(&withdrawal, 3, "cancel", HOUSE, 1);
    s.prepare(&withdrawal, 3, "cancel", &stop);
    s.broadcast(&withdrawal, 3);
    s.sent(&withdrawal, 3, &stop.id);
    (s, withdrawal, first, stop)
}

impl Script {
    /// A withdrawal's failure with its spenders' gas, the hold back and the ETH house's fee.
    fn fail_withdrawal(&mut self, op: &Op, proof: &serde_json::Value, network_fee: u128) {
        self.push(
            Some(op.account()),
            "withdrawal_failed",
            serde_json::json!({
                "id": op.id,
                "network_fee": network_fee.to_string(),
                "occurrence": 1,
                "proof": proof,
            }),
        );
        self.user_balance(CREDITED, 0);
        self.eth = self
            .eth
            .checked_sub(network_fee)
            .expect("the house holds the fee");
        self.eth_balance(self.eth);
    }
}

/// A spender that is a failed execution's own transaction, in its block, its gas already booked.
fn executed_spender(txid: &str) -> serde_json::Value {
    serde_json::json!({
        "block": {"hash": "ab".repeat(32), "height": 26_404_100},
        "gas": null,
        "txid": txid,
    })
}

#[tokio::test]
async fn a_failure_proof_names_the_attempt_a_failed_execution_killed() {
    let (s, withdrawal, first, stop) = killed_withdrawal();
    let cancel = spender(&stop.id, Some(21_000));
    let mut omits = s.clone();
    omits.fail_withdrawal(
        &withdrawal,
        &serde_json::json!([{"attempt": 2, "spenders": [cancel.clone()]}]),
        fee(21_000),
    );
    both_refuse(&omits, KILLED, CHECKER_KILLED).await;
    let mut other_spender = s.clone();
    other_spender.fail_withdrawal(
        &withdrawal,
        &serde_json::json!([
            {"attempt": 1, "spenders": [cancel.clone()]},
            {"attempt": 2, "spenders": [cancel.clone()]},
        ]),
        fee(21_000),
    );
    both_refuse(&other_spender, KILLED, CHECKER_KILLED).await;

    let mut full = s.clone();
    full.fail_withdrawal(
        &withdrawal,
        &serde_json::json!([
            {"attempt": 1, "spenders": [executed_spender(&first.id)]},
            {"attempt": 2, "spenders": [cancel]},
        ]),
        fee(21_000),
    );
    both_take(
        &full,
        "a failure naming the reverted send with its own transaction",
    )
    .await;
    let book = taken(&full.records, "the failure").await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(l.withdrawals[&withdrawal.id].state, State::Failed);
    assert_eq!(held(&book), None, "the hold is released");
    assert_eq!(
        l.house(Asset::Eth),
        i128::try_from(FUNDED - fee(45_000) - fee(21_000)).expect("small"),
        "the ETH house paid the revert's and the cancel's gas, each once"
    );
}

#[tokio::test]
async fn the_writer_and_the_checker_agree_on_the_sweep_cancel_seat_gate() {
    let (mut exact, sweep, cancel) = sweep_with_cancel(Some(CANCEL_FEE));
    exact.prepare(&sweep, 2, "cancel", &cancel);
    both_take(&exact, "a cancel its seat's top-up covers exactly").await;
    let (mut short, sweep, cancel) = sweep_with_cancel(Some(CANCEL_FEE - 1));
    short.prepare(&sweep, 2, "cancel", &cancel);
    both_refuse(&short, SEAT_SHORT, CHECKER_SEAT).await;
    let (mut none, sweep, cancel) = sweep_with_cancel(None);
    none.prepare(&sweep, 2, "cancel", &cancel);
    both_refuse(&none, SEAT_SHORT, CHECKER_SEAT).await;
}

#[tokio::test]
async fn receipts_replay_alike_through_the_writer_and_the_checker() {
    let mut below = Script::credited();
    let sweep = below.sweep(1, SEAT_1, CREDITED);
    let top_up = below.top_up(2, &sweep, SEAT_1, 5_000_000_000_000_000);
    let gas = below.send_top_up(&top_up, 0);
    let withdrawal = below.withdrawal(3, WITHDRAWN);
    let paid = withdraw_tx(1, WITHDRAWN);
    below.send_with(&withdrawal, 1, "send", 1, &paid);
    below.complete_gas(&top_up, 1, &gas, 21_000, PRICE, 0);
    below.complete_withdrawal(&withdrawal, 1, &paid.id, 50_000);
    let token = below.send_sweep(&sweep, SEAT_KEY, 0);
    below.complete_gas(&sweep, 1, &token, 50_000, PRICE, 0);
    both_take(&below, "completions whose fees are below their bounds").await;

    let mut reverted = Script::credited();
    let only = reverted.withdrawal(1, WITHDRAWN);
    let first = withdraw_tx(0, WITHDRAWN);
    reverted.send_with(&only, 1, "send", 0, &first);
    reverted.execution(&only, 1, &first.id, 45_000);
    both_take(&reverted, "a revert that paid positive gas").await;

    let (mut failed, withdrawal, first, stop) = killed_withdrawal();
    failed.fail_withdrawal(
        &withdrawal,
        &serde_json::json!([
            {"attempt": 1, "spenders": [executed_spender(&first.id)]},
            {"attempt": 2, "spenders": [spender(&stop.id, Some(21_000))]},
        ]),
        fee(21_000),
    );
    both_take(&failed, "a revert, then a failure naming the dead attempt").await;
}

/// Plan 1zs slice 15 part 3, merge B (the flip of `a_restore_refuses_a_journal_the_writer_would_not_snapshot`).
#[tokio::test]
async fn a_restore_takes_the_house_journal_the_writer_snapshots() {
    let mut t = Script::credited();
    t.sweep(1, SEAT_1, CREDITED);
    Box::pin(written_and_restored(&t.records, "a sweep requested")).await;
    let mut s = Script::credited();
    let only = s.withdrawal(1, WITHDRAWN);
    let first = withdraw_tx(0, WITHDRAWN);
    s.send_with(&only, 1, "send", 0, &first);
    s.execution(&only, 1, &first.id, 45_000);
    Box::pin(written_and_restored(
        &s.records,
        "a withdrawal's reverted send",
    ))
    .await;
}

/// Plan 1zs slice 15 part 3, merge B (the flip of `a_snapshot_record_over_a_hold_fails_replay_by_name`).
#[tokio::test]
async fn a_snapshot_record_over_a_house_operation_replays_to_its_digest() {
    let mut s = Script::credited();
    s.sweep(2, SEAT_1, CREDITED);
    let only = s.withdrawal(1, WITHDRAWN);
    let first = withdraw_tx(0, WITHDRAWN);
    s.send_with(&only, 1, "send", 0, &first);
    s.execution(&only, 1, &first.id, 45_000);
    let covers = s.records.last().expect("records").position;
    let (chain, book) = crate::replay::replay(&s.records, &mut Free)
        .await
        .expect("a house operation and a failed execution");
    let bytes = crate::snapshot::encode_4(chain.head(), &book).expect("the writer's snapshot");
    let digest = crate::snapshot::digest(&bytes);
    let record = s
        .chain
        .append(
            s.time,
            None,
            Body::Snapshot {
                covers,
                digest,
                format: fbx_journal::SNAPSHOT_FORMAT_2,
            },
        )
        .expect("a snapshot record appends");
    s.records.push(record);
    taken(&s.records, "a snapshot record naming the writer's digest").await;

    let mut t = Script::credited();
    let sweep = t.sweep(1, SEAT_1, CREDITED);
    let token = t.send_sweep(&sweep, SEAT_KEY, 0);
    t.complete_at_bound(&sweep, 1, &token, SWEEP_FEE);
    refused_with(&t.records, GAS_NEEDED).await;
}

const REOPENED_ONCE: &str = "a reopening returns exactly what it booked, once";
const REVIVED: &str = "a reopened failed execution re-reserves its nonce in every state";
const WRITER_DIFFERS: &str = "but the writer writes";
const BALANCE_MOVE: &str = "the balance is the one before plus its cause's move";
const PAUSE_NONCE: &str = "0123456789abcdef0123456789abcdef";

/// The second payment's fields a reopening reverses and completes in its own transaction.
struct Paid<'a> {
    attempt: u64,
    occurrence: u64,
    txid: &'a str,
    used: u128,
}

impl Script {
    /// A reopening of `op`'s (attempt, occurrence) and the ETH house balance with `refund` back.
    fn reopen(&mut self, op: &Op, attempt: u64, occurrence: u64, refund: u128) {
        self.push(
            Some(op.account()),
            "withdrawal_reopened",
            serde_json::json!({"attempt": attempt, "id": op.id, "occurrence": occurrence}),
        );
        self.eth = self.eth.checked_add(refund).expect("in range");
        self.eth_balance(self.eth);
    }

    /// A reopening of a completion while `paid`'s second payment is live, as the writer writes
    /// it: the reopening, the second payment's reversal and its completion at `next`, each with
    /// the ETH house balance.
    fn reopen_paid_twice(&mut self, op: &Op, attempt: u64, refund: u128, paid: &Paid, next: u64) {
        self.reopen(op, attempt, 1, refund);
        self.unpay(op, paid.attempt, paid.occurrence, fee(paid.used));
        self.push(
            Some(op.account()),
            "withdrawal_completed",
            serde_json::json!({
                "attempt": paid.attempt,
                "block": {"hash": "14".repeat(32), "height": 26_404_004},
                "gas": gas_json(paid.used, PRICE),
                "id": op.id,
                "network_fee": fee(paid.used).to_string(),
                "occurrence": next,
                "txid": paid.txid,
            }),
        );
        self.eth = self.eth.checked_sub(fee(paid.used)).expect("in range");
        self.eth_balance(self.eth);
    }

    /// A failed execution of the same transaction again, re-included in another block at
    /// `occurrence`.
    fn execution_at(&mut self, op: &Op, attempt: u64, txid: &str, used: u128, occurrence: u64) {
        let mut body = Self::execution_body(op, attempt, txid, used, PRICE);
        body["occurrence"] = occurrence.into();
        body["block"] = serde_json::json!({"hash": "ac".repeat(32), "height": 26_404_110});
        self.push(Some(op.account()), "attempt_execution_failed", body);
        self.eth = self.eth.checked_sub(fee(used)).expect("in range");
        self.eth_balance(self.eth);
    }

    /// A completion of a house operation at `occurrence`, with its gas at [`PRICE`].
    fn complete_at(&mut self, op: &Op, attempt: u64, txid: &str, used: u128, occurrence: u64) {
        self.push(
            Some(op.account()),
            "withdrawal_completed",
            serde_json::json!({
                "attempt": attempt,
                "block": {"hash": "13".repeat(32), "height": 26_404_003},
                "gas": gas_json(used, PRICE),
                "id": op.id,
                "network_fee": fee(used).to_string(),
                "occurrence": occurrence,
                "txid": txid,
            }),
        );
        self.eth = self.eth.checked_sub(fee(used)).expect("in range");
        self.eth_balance(self.eth);
    }

    /// A house operation's second payment: the gas only, no principal.
    fn paid_twice(&mut self, op: &Op, attempt: u64, txid: &str, used: u128, occurrence: u64) {
        self.push(
            Some(op.account()),
            "withdrawal_paid_twice",
            serde_json::json!({
                "amount": op.amount.to_string(),
                "attempt": attempt,
                "block": {"hash": "14".repeat(32), "height": 26_404_004},
                "gas": gas_json(used, PRICE),
                "id": op.id,
                "network_fee": fee(used).to_string(),
                "occurrence": occurrence,
                "txid": txid,
            }),
        );
        self.eth = self.eth.checked_sub(fee(used)).expect("in range");
        self.eth_balance(self.eth);
    }

    /// A house operation's second payment reversed: its gas back.
    fn unpay(&mut self, op: &Op, attempt: u64, occurrence: u64, refund: u128) {
        self.push(
            Some(op.account()),
            "withdrawal_paid_twice_reversed",
            serde_json::json!({"attempt": attempt, "id": op.id, "occurrence": occurrence}),
        );
        self.eth = self.eth.checked_add(refund).expect("in range");
        self.eth_balance(self.eth);
    }

    /// Both operators' resolution of `op`, which books its gas from the ETH house.
    fn resolve(&mut self, op: &Op, r: &Resolve, stranger: bool) {
        let body = resolution_body(self, op, r, stranger);
        self.push(Some(op.account()), "attempt_resolved", body);
        self.eth = self.eth.checked_sub(r.fee()).expect("in range");
        self.eth_balance(self.eth);
    }

    /// A withdrawal's failure reversed: the hold back and the failure's fee back.
    fn unfail_withdrawal(&mut self, op: &Op, refund: u128) {
        self.push(
            Some(op.account()),
            "withdrawal_failure_reversed",
            serde_json::json!({"id": op.id, "occurrence": 1}),
        );
        self.user_balance(
            CREDITED.checked_sub(op.amount).expect("within the credit"),
            op.amount,
        );
        self.eth = self.eth.checked_add(refund).expect("in range");
        self.eth_balance(self.eth);
    }
}

/// Asserts the writer refuses `script`'s journal for `writer` and the checker fails the check
/// named `checker` among its failures.
async fn both_refuse_naming(script: &Script, writer: &str, checker: &str) {
    refused_with(&script.records, writer).await;
    let fails = checker_fails(&script.records);
    assert!(
        fails.iter().any(|f| f.contains(checker)),
        "the checker fails {checker}: {fails:?}"
    );
}

fn eth_house(book: &crate::book::Book) -> i128 {
    book.ledgers.as_ref().expect("custody").house(Asset::Eth)
}

fn state_of(book: &crate::book::Book, op: &Op) -> State {
    book.ledgers.as_ref().expect("custody").withdrawals[&op.id].state
}

fn wei(n: u128) -> i128 {
    i128::try_from(n).expect("small")
}

#[tokio::test]
async fn a_reorged_failed_execution_returns_its_gas_once() {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let tx = sweep_tx(SEAT_KEY, 0, HOUSE, CREDITED);
    s.authorize(&sweep, 1, "send", HOUSE, 0);
    s.prepare(&sweep, 1, "send", &tx);
    s.broadcast(&sweep, 1);
    s.execution(&sweep, 1, &tx.id, 45_000);
    let mut twice = s.clone();
    twice.reopen(&sweep, 1, 1, 2 * fee(45_000));
    both_refuse_naming(&twice, WRITER_DIFFERS, REOPENED_ONCE).await;

    s.reopen(&sweep, 1, 1, fee(45_000));
    both_take(&s, "a reorged revert returns its gas").await;
    let book = taken(&s.records, "the reorged revert").await;
    assert_eq!(
        eth_house(&book),
        wei(FUNDED),
        "the revert's gas came back once"
    );
    assert_eq!(
        state_of(&book, &sweep),
        State::Sending,
        "no later record named the sweep, so it is back in the state the revert replaced"
    );
    let mut other = s.clone();
    other.credit_seat_1_again();
    let next = other.sweep(2, SEAT_1, SMALL);
    other.send_with(&next, 1, "send", 0, &sweep_tx(SEAT_KEY, 0, HOUSE, SMALL));
    both_refuse(&other, REVIVED, REVIVED).await;
    let mut stale = s.clone();
    stale.execution_at(&sweep, 1, &tx.id, 46_000, 1);
    both_refuse_naming(
        &stale,
        "a receipt's occurrence is not next",
        "a failed execution's occurrence is one past",
    )
    .await;

    s.execution_at(&sweep, 1, &tx.id, 46_000, 2);
    both_take(&s, "the revert re-included in another block").await;
    let book = taken(&s.records, "the re-included revert").await;
    assert_eq!(eth_house(&book), wei(FUNDED - fee(46_000)));
    assert_eq!(state_of(&book, &sweep), State::InFlight);
    let mut again = s.clone();
    again.reopen(&sweep, 1, 1, fee(45_000));
    both_refuse_naming(
        &again,
        "the writer writes no record here",
        "a withdrawal_reopened key is once per journal",
    )
    .await;
    s.reopen(&sweep, 1, 2, fee(46_000));
    both_take(&s, "the re-included revert reorged too").await;
    let book = taken(&s.records, "both reverts reorged").await;
    assert_eq!(
        eth_house(&book),
        wei(FUNDED),
        "each revert's gas came back once"
    );
    assert_eq!(state_of(&book, &sweep), State::Sending);

    let (c, completed, _) = revived_sweep();
    both_take(&c, "a reorged revert under a completed sweep").await;
    let book = taken(&c.records, "the revived send of a completed sweep").await;
    assert_eq!(
        state_of(&book, &completed),
        State::Completed,
        "a later record named the sweep, so it stays completed"
    );
    assert_eq!(eth_house(&book), wei(FUNDED - fee(50_000)));
    let mut later = c.clone();
    later.credit_seat_1_again();
    let next = later.sweep(2, SEAT_1, SMALL);
    let mut at_revived = later.clone();
    at_revived.send_with(&next, 1, "send", 0, &sweep_tx(SEAT_KEY, 0, HOUSE, SMALL));
    both_refuse(&at_revived, REVIVED, REVIVED).await;
    later.send_with(&next, 1, "send", 2, &sweep_tx(SEAT_KEY, 2, HOUSE, SMALL));
    both_take(
        &later,
        "a later sweep above the revived and consumed nonces",
    )
    .await;
}

#[tokio::test]
async fn a_reorged_sweep_reopens_and_recompletes_once() {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let token = s.send_sweep(&sweep, SEAT_KEY, 0);
    s.complete_gas(&sweep, 1, &token, 50_000, PRICE, 0);
    let mut twice = s.clone();
    twice.reopen(&sweep, 1, 1, 2 * fee(50_000));
    both_refuse_naming(&twice, WRITER_DIFFERS, REOPENED_ONCE).await;

    s.reopen(&sweep, 1, 1, fee(50_000));
    both_take(&s, "a reorged sweep completion").await;
    let book = taken(&s.records, "the reopened sweep").await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(state_of(&book, &sweep), State::InFlight);
    assert_eq!(eth_house(&book), wei(FUNDED));
    assert_eq!(l.house(Asset::Usdt), 0);
    assert_eq!(l.outflow.get(&Asset::Eth).copied().unwrap_or(0), 0);
    let mut stale = s.clone();
    stale.complete_at(&sweep, 1, &token, 52_000, 1);
    both_refuse_naming(
        &stale,
        "a receipt's occurrence is not next",
        "a completion's occurrence is one past",
    )
    .await;

    s.complete_at(&sweep, 1, &token, 52_000, 2);
    both_take(&s, "the sweep re-included at its next occurrence").await;
    let book = taken(&s.records, "the recompleted sweep").await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(state_of(&book, &sweep), State::Completed);
    assert_eq!(eth_house(&book), wei(FUNDED - fee(52_000)));
    assert_eq!(
        l.outflow.get(&Asset::Eth).copied(),
        Some(wei(fee(52_000))),
        "only the re-included completion's gas left the ledgers"
    );
    let mut more = s.clone();
    more.sweep(2, SEAT_1, 1);
    refused_with(&more.records, SWEEPABLE).await;

    let (mut p, revived, first) = revived_sweep();
    p.paid_twice(&revived, 1, &first, 47_000, 2);
    both_take(&p, "the revived send of a completed sweep mined too").await;
    let paid = Paid {
        attempt: 1,
        occurrence: 2,
        txid: &first,
        used: 47_000,
    };
    let mut alone = p.clone();
    alone.reopen(&revived, 2, 1, fee(50_000));
    alone.credit_seat_1_again();
    both_refuse_naming(
        &alone,
        WRITER_DIFFERS,
        "writes withdrawal_paid_twice_reversed next",
    )
    .await;
    p.reopen_paid_twice(&revived, 2, fee(50_000), &paid, 3);
    both_take(
        &p,
        "a reopening that reverses the second payment and completes it",
    )
    .await;
    let book = taken(&p.records, "the second payment completed in place").await;
    assert_eq!(state_of(&book, &revived), State::Completed);
    assert_eq!(
        eth_house(&book),
        wei(FUNDED - fee(47_000)),
        "only the send still on chain paid gas"
    );
}

#[tokio::test]
async fn an_uncertain_sweep_needs_two_operators_on_a_paused_rail() {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let token = s.send_sweep(&sweep, SEAT_KEY, 0);
    let mut unpaused = s.clone();
    unpaused.resolve(&sweep, &Resolve::paid(1, 50_000, RESOLVED_NONCE), false);
    both_refuse_naming(
        &unpaused,
        "resolution requires a paused rail",
        "an attempt is resolved only while its rail is paused",
    )
    .await;
    s.pause("USDT/ethereum", PAUSE_NONCE);
    let mut one = s.clone();
    one.resolve(&sweep, &Resolve::paid(1, 50_000, RESOLVED_NONCE), true);
    both_refuse_naming(
        &one,
        "unknown or invalid operator",
        "both of the generation's operator keys sign",
    )
    .await;
    let mut over = s.clone();
    over.resolve(&sweep, &Resolve::paid(1, 60_001, RESOLVED_NONCE), false);
    both_refuse_naming(
        &over,
        ABOVE_LIMIT,
        "network_fee is gas used times effective price",
    )
    .await;

    let mut paid = s.clone();
    paid.resolve(&sweep, &Resolve::paid(1, 50_000, RESOLVED_NONCE), false);
    both_take(&paid, "both operators' paid resolution of a sweep").await;
    let book = taken(&paid.records, "the paid resolution").await;
    assert_eq!(state_of(&book, &sweep), State::Completed);
    assert_eq!(eth_house(&book), wei(FUNDED - fee(50_000)));
    assert_eq!(
        book.ledgers.as_ref().expect("custody").house(Asset::Usdt),
        0
    );
    let mut completed = paid.clone();
    completed.complete_gas(&sweep, 1, &token, 50_000, PRICE, 0);
    refused_with(
        &completed.records,
        "a completion of a live resolved attempt",
    )
    .await;
    paid.reopen(&sweep, 1, 1, fee(50_000));
    both_take(&paid, "the resolved sweep's block reorged").await;
    let book = taken(&paid.records, "the reopened resolution").await;
    assert_eq!(state_of(&book, &sweep), State::InFlight);
    assert_eq!(eth_house(&book), wei(FUNDED));

    let mut not_paid = s.clone();
    not_paid.resolve(&sweep, &Resolve::not_paid(1, 45_000, RESOLVED_NONCE), false);
    both_take(&not_paid, "both operators' not_paid resolution of a sweep").await;
    let book = taken(&not_paid.records, "the not_paid resolution").await;
    assert_eq!(state_of(&book, &sweep), State::InFlight);
    assert_eq!(eth_house(&book), wei(FUNDED - fee(45_000)));

    let mut t = Script::credited();
    let swept = t.sweep(1, SEAT_1, CREDITED);
    let top_up = t.top_up(2, &swept, SEAT_1, 5_000_000_000_000_000);
    t.send_top_up(&top_up, 0);
    t.pause("ETH/ethereum", PAUSE_NONCE);
    t.resolve(&top_up, &Resolve::paid(1, 21_000, RESOLVED_NONCE), false);
    both_take(
        &t,
        "both operators' paid resolution of a top-up on the ETH rail",
    )
    .await;
    let book = taken(&t.records, "the resolved top-up").await;
    assert_eq!(state_of(&book, &top_up), State::Completed);
    assert_eq!(
        eth_house(&book),
        wei(FUNDED - fee(21_000)),
        "no principal, the gas only"
    );
}

#[tokio::test]
async fn a_removed_credit_stops_further_sweeps_from_its_address() {
    let mut s = Script::credited();
    s.credit_seat_1_again();
    let sweep = s.sweep(1, SEAT_1, 22_000_000);
    let token = s.send_sweep(&sweep, SEAT_KEY, 0);
    s.complete_gas(&sweep, 1, &token, 50_000, PRICE, 0);
    s.reopen(&sweep, 1, 1, fee(50_000));
    s.complete_at(&sweep, 1, &token, 52_000, 2);
    s.vector("deposit_removed", "\"k\":2");
    s.user_balance(CREDITED, 0);
    both_take(
        &s,
        "a credit removed after its reorged and re-included sweep",
    )
    .await;
    let book = taken(&s.records, "the removal").await;
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(
        l.sweepable("USDT/ethereum", SEAT_1),
        0,
        "the source is below zero"
    );
    let mut below = s.clone();
    below.sweep(2, SEAT_1, 1);
    both_refuse(&below, SWEEPABLE, SWEEPABLE).await;
    let mut at_zero = s.clone();
    at_zero.suspense_to(SEAT_1, 2_000_000);
    at_zero.sweep(2, SEAT_1, 1);
    both_refuse(&at_zero, SWEEPABLE, SWEEPABLE).await;
    s.suspense_to(SEAT_1, 3_000_000);
    let mut one = s.clone();
    one.sweep(2, SEAT_1, SMALL);
    both_take(&one, "a sweep of what the source holds above zero again").await;
    let mut two = s.clone();
    two.sweep(2, SEAT_1, SMALL + 1);
    both_refuse(&two, SWEEPABLE, SWEEPABLE).await;
}

/// The spender a failure proof names for an attempt a `not_paid` resolution killed: the
/// resolved attempt's own transaction in the resolution's block, its gas already booked.
fn resolved_spender(txid: &str) -> serde_json::Value {
    serde_json::json!({
        "block": {"hash": "88".repeat(32), "height": 26_404_200},
        "gas": null,
        "txid": txid,
    })
}

/// A withdrawal of seat 1 whose send at the house's nonce 0 both operators resolved `not_paid`
/// on a paused rail, then a second send at nonce 1 after the rail resumed, and the house's mined
/// cancel at nonce 1: the first send's transaction and the cancel.
fn resolved_withdrawal() -> (Script, Op, Tx, Tx) {
    let mut s = Script::credited();
    let withdrawal = s.withdrawal(1, WITHDRAWN);
    let first = withdraw_tx(0, WITHDRAWN);
    s.send_with(&withdrawal, 1, "send", 0, &first);
    s.pause("USDT/ethereum", PAUSE_NONCE);
    s.resolve(
        &withdrawal,
        &Resolve::not_paid(1, 45_000, RESOLVED_NONCE),
        false,
    );
    s.vector("rail_resumed", "\"rail\":\"USDT/ethereum\"");
    s.send_with(&withdrawal, 2, "send", 1, &withdraw_tx(1, WITHDRAWN));
    let stop = cancel_tx(HOUSE_KEY, 1, HOUSE);
    s.authorize(&withdrawal, 3, "cancel", HOUSE, 1);
    s.prepare(&withdrawal, 3, "cancel", &stop);
    s.broadcast(&withdrawal, 3);
    s.sent(&withdrawal, 3, &stop.id);
    (s, withdrawal, first, stop)
}

#[tokio::test]
async fn a_failure_proof_names_the_attempt_a_not_paid_resolution_killed() {
    let (s, withdrawal, first, stop) = resolved_withdrawal();
    let cancel = spender(&stop.id, Some(21_000));
    let mut omits = s.clone();
    omits.fail_withdrawal(
        &withdrawal,
        &serde_json::json!([{"attempt": 2, "spenders": [cancel.clone()]}]),
        fee(21_000),
    );
    both_refuse(&omits, KILLED, CHECKER_KILLED).await;
    let mut full = s.clone();
    full.fail_withdrawal(
        &withdrawal,
        &serde_json::json!([
            {"attempt": 1, "spenders": [resolved_spender(&first.id)]},
            {"attempt": 2, "spenders": [cancel]},
        ]),
        fee(21_000),
    );
    both_take(
        &full,
        "a failure naming the resolved send with its own transaction",
    )
    .await;
    let book = taken(&full.records, "the failure").await;
    assert_eq!(held(&book), None, "the hold is released");
    assert_eq!(
        eth_house(&book),
        wei(FUNDED - fee(45_000) - fee(21_000)),
        "the ETH house paid the resolved send's and the cancel's gas, each once"
    );
}

#[tokio::test]
async fn a_reorged_failed_execution_under_a_failure_restores_the_hold() {
    let (mut s, withdrawal, first, stop) = killed_withdrawal();
    s.fail_withdrawal(
        &withdrawal,
        &serde_json::json!([
            {"attempt": 1, "spenders": [executed_spender(&first.id)]},
            {"attempt": 2, "spenders": [spender(&stop.id, Some(21_000))]},
        ]),
        fee(21_000),
    );
    let mut execution_first = s.clone();
    execution_first.reopen(&withdrawal, 1, 1, fee(45_000));
    both_take(&execution_first, "the revert reorged under a live failure").await;
    let book = taken(&execution_first.records, "the reorged revert").await;
    assert_eq!(
        state_of(&book, &withdrawal),
        State::Failed,
        "the failure stays until its own reversal"
    );
    assert_eq!(held(&book), None);
    let mut twice = execution_first.clone();
    twice.push(
        Some(withdrawal.account()),
        "withdrawal_failure_reversed",
        serde_json::json!({"id": withdrawal.id, "occurrence": 1}),
    );
    twice.user_balance(CREDITED - 2 * WITHDRAWN, 2 * WITHDRAWN);
    both_refuse_naming(&twice, WRITER_DIFFERS, BALANCE_MOVE).await;
    execution_first.unfail_withdrawal(&withdrawal, fee(21_000));
    let mut failure_first = s.clone();
    failure_first.unfail_withdrawal(&withdrawal, fee(21_000));
    failure_first.reopen(&withdrawal, 1, 1, fee(45_000));
    for (script, what) in [
        (
            &execution_first,
            "the revert reorged, then the failure reversed",
        ),
        (
            &failure_first,
            "the failure reversed, then the revert reorged",
        ),
    ] {
        both_take(script, what).await;
        let book = taken(&script.records, what).await;
        assert_eq!(
            held(&book),
            Some(WITHDRAWN),
            "{what}: the hold is back once"
        );
        assert_eq!(state_of(&book, &withdrawal), State::InFlight, "{what}");
        assert_eq!(
            eth_house(&book),
            wei(FUNDED),
            "{what}: the revert's and the cancel's gas each came back once"
        );
        let mut top_up = script.clone();
        let sweep = top_up.sweep(2, SEAT_1, CREDITED);
        let gas = top_up.top_up(3, &sweep, SEAT_1, 5_000_000_000_000_000);
        let mut at_revived = top_up.clone();
        at_revived.send_with(&gas, 1, "send", 0, &top_up_tx(0, SEAT_1, gas.amount));
        both_refuse(&at_revived, REVIVED, REVIVED).await;
        top_up.send_with(&gas, 1, "send", 2, &top_up_tx(2, SEAT_1, gas.amount));
        both_take(&top_up, "a top-up above the withdrawal's live nonces").await;
    }
}

#[tokio::test]
async fn gas_returns_once_whichever_pair_of_reversals_runs() {
    let (p, revived, first) = revived_sweep();
    let mut p = p;
    p.paid_twice(&revived, 1, &first, 47_000, 2);
    let paid = Paid {
        attempt: 1,
        occurrence: 2,
        txid: &first,
        used: 47_000,
    };
    let mut reopening_first = p.clone();
    reopening_first.reopen_paid_twice(&revived, 2, fee(50_000), &paid, 3);
    let mut reversal_first = p.clone();
    reversal_first.unpay(&revived, 1, 2, fee(47_000));
    reversal_first.reopen(&revived, 2, 1, fee(50_000));
    let mut twice = reversal_first.clone();
    twice.unpay(&revived, 1, 2, fee(47_000));
    both_refuse_naming(
        &twice,
        "the writer writes no record here",
        "a withdrawal_paid_twice_reversed key is once per journal",
    )
    .await;

    let (r, withdrawal, first_send, stop) = resolved_withdrawal();
    let mut r = r;
    r.fail_withdrawal(
        &withdrawal,
        &serde_json::json!([
            {"attempt": 1, "spenders": [resolved_spender(&first_send.id)]},
            {"attempt": 2, "spenders": [spender(&stop.id, Some(21_000))]},
        ]),
        fee(21_000),
    );
    let mut resolution_first = r.clone();
    resolution_first.reopen(&withdrawal, 1, 1, fee(45_000));
    resolution_first.unfail_withdrawal(&withdrawal, fee(21_000));
    let mut failure_first = r.clone();
    failure_first.unfail_withdrawal(&withdrawal, fee(21_000));
    failure_first.reopen(&withdrawal, 1, 1, fee(45_000));

    for (script, op, eth, hold, what) in [
        (
            &reopening_first,
            &revived,
            FUNDED - fee(47_000),
            None,
            "a completion reopened with a live second payment",
        ),
        (
            &reversal_first,
            &revived,
            FUNDED,
            None,
            "a second payment reversed, then its completion reopened",
        ),
        (
            &resolution_first,
            &withdrawal,
            FUNDED,
            Some(WITHDRAWN),
            "a not_paid resolution reopened, then its failure reversed",
        ),
        (
            &failure_first,
            &withdrawal,
            FUNDED,
            Some(WITHDRAWN),
            "a failure reversed, then its not_paid resolution reopened",
        ),
    ] {
        both_take(script, what).await;
        let book = taken(&script.records, what).await;
        assert_eq!(
            eth_house(&book),
            wei(eth),
            "{what}: each gas came back once"
        );
        assert_eq!(held(&book), hold, "{what}");
        assert_ne!(state_of(&book, op), State::Failed, "{what}");
    }
}

/// A sweep of seat 1's whole credit after a completed top-up of `top_up` wei, whose send at the
/// seat's nonce 0 both operators resolved `not_paid` on a paused rail, then a second send at
/// nonce 1 once the rail resumed, and the seat's cancel at nonce 1 prepared.
fn resolved_sweep_cancel(top_up: u128) -> Script {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let gas = s.top_up(2, &sweep, SEAT_1, top_up);
    let tx = s.send_top_up(&gas, 0);
    s.complete(&gas, 1, &tx, TOP_UP_FEE);
    s.send_sweep(&sweep, SEAT_KEY, 0);
    s.pause("USDT/ethereum", PAUSE_NONCE);
    s.resolve(&sweep, &Resolve::not_paid(1, 45_000, RESOLVED_NONCE), false);
    s.vector("rail_resumed", "\"rail\":\"USDT/ethereum\"");
    s.send_with(
        &sweep,
        2,
        "send",
        1,
        &sweep_tx(SEAT_KEY, 1, HOUSE, CREDITED),
    );
    s.authorize(&sweep, 3, "cancel", SEAT_1, 1);
    s.prepare(&sweep, 3, "cancel", &cancel_tx(SEAT_KEY, 1, SEAT_1));
    s
}

#[tokio::test]
async fn a_sweep_cancel_counts_the_gas_a_not_paid_resolution_took_from_its_seat() {
    let exact = resolved_sweep_cancel(fee(45_000) + CANCEL_FEE);
    both_take(
        &exact,
        "a cancel the top-up covers after the resolved send's gas",
    )
    .await;
    let short = resolved_sweep_cancel(fee(45_000) + CANCEL_FEE - 1);
    both_refuse(&short, SEAT_SHORT, CHECKER_SEAT).await;
}

#[tokio::test]
async fn a_bitcoin_receipt_carries_null_gas_and_its_prepared_fee() {
    let records = pilot_records();
    let at = records
        .iter()
        .position(|r| {
            r.to_line()
                .expect("line")
                .contains("\"kind\":\"withdrawal_completed\"")
        })
        .expect("the mainnet vectors complete a Bitcoin withdrawal");
    let completed_with = |gas: serde_json::Value, network_fee: &str| -> Vec<Record> {
        let mut planted = vec![super::zr::changed(&records[at], &[], |body| {
            body["gas"] = gas;
            body["network_fee"] = network_fee.into();
        })];
        for r in &records[at + 1..at + 3] {
            planted.push((r.account, r.body.clone()));
        }
        super::zr::mainnet_with(at, &planted)
    };
    let null = completed_with(serde_json::Value::Null, "1410");
    let book = taken(&null, "a Bitcoin completion with null gas").await;
    assert_eq!(
        checker_fails(&null),
        Vec::<String>::new(),
        "the checker takes the Bitcoin completion with null gas"
    );
    let l = book.ledgers.as_ref().expect("custody");
    assert_eq!(
        l.house(Asset::Btc),
        -1410,
        "the BTC house paid the prepared fee"
    );
    assert_eq!(
        l.held.get(&(AccountId::new(SEAT_ACCOUNT), Asset::Btc)),
        None,
        "the completion consumed the hold"
    );
    let gassed = completed_with(gas_json(21_000, 1), "21000");
    refused_with(
        &gassed,
        "receipt gas only on an Ethereum rail of a pilot-rules journal",
    )
    .await;
    assert!(
        checker_fails(&gassed)
            .iter()
            .any(|f| f.contains("gas is null on a Bitcoin rail")),
        "the checker refuses gas on a Bitcoin completion"
    );

    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, CREDITED);
    let token = s.send_sweep(&sweep, SEAT_KEY, 0);
    s.push(
        Some(sweep.account()),
        "withdrawal_completed",
        serde_json::json!({
            "attempt": 1,
            "block": {"hash": "11".repeat(32), "height": 26_404_001},
            "gas": null,
            "id": sweep.id,
            "network_fee": SWEEP_FEE.to_string(),
            "occurrence": 1,
            "txid": token,
        }),
    );
    s.eth_balance(FUNDED - SWEEP_FEE);
    both_refuse_naming(
        &s,
        GAS_NEEDED,
        "network_fee is gas used times effective price, within the bound",
    )
    .await;
}

#[tokio::test]
async fn the_writer_and_the_checker_share_one_top_up_cap_per_seat_address() {
    let mut s = Script::credited();
    let first = s.sweep(1, SEAT_1, SMALL);
    let second = s.sweep(2, SEAT_1, SMALL);
    s.top_up(3, &first, SEAT_1, 6_000_000_000_000_000);
    let mut rest = s.clone();
    rest.top_up(4, &second, SEAT_1, 4_000_000_000_000_000);
    both_take(&rest, "the rest of the seat's cap through another sweep").await;
    let mut beyond = s.clone();
    beyond.top_up(4, &second, SEAT_1, 4_000_000_000_000_001);
    both_refuse(&beyond, TOP_UP_TERMS, TOP_UP_TERMS).await;

    let mut t = Script::credited();
    let first = t.sweep(1, SEAT_1, SMALL);
    let second = t.sweep(2, SEAT_1, SMALL);
    let top_up = t.top_up(3, &first, SEAT_1, CAP);
    let gas = t.send_top_up(&top_up, 0);
    t.complete(&top_up, 1, &gas, TOP_UP_FEE);
    let token = t.send_sweep(&first, SEAT_KEY, 0);
    t.execution(&first, 1, &token, 45_000);
    let mut freed = t.clone();
    freed.top_up(4, &second, SEAT_1, fee(45_000));
    both_take(&freed, "a top-up of the gas the seat's reverted sweep paid").await;
    let mut more = t.clone();
    more.top_up(4, &second, SEAT_1, fee(45_000) + 1);
    both_refuse(&more, TOP_UP_TERMS, TOP_UP_TERMS).await;
}

impl Script {
    /// Both operators' resolution of a user withdrawal: the withdrawal's balance with
    /// `available` and `held`, then the ETH house paying `house_fee`.
    fn resolve_withdrawal(
        &mut self,
        op: &Op,
        r: &Resolve,
        available: u128,
        held: u128,
        house_fee: u128,
    ) {
        let body = resolution_body(self, op, r, false);
        self.push(Some(op.account()), "attempt_resolved", body);
        self.user_balance(available, held);
        self.eth = self.eth.checked_sub(house_fee).expect("in range");
        self.eth_balance(self.eth);
    }

    /// A reopening of a user withdrawal's completion or paid resolution: the hold back and its
    /// fee back.
    fn reopen_withdrawal(&mut self, op: &Op, attempt: u64, occurrence: u64, refund: u128) {
        self.push(
            Some(op.account()),
            "withdrawal_reopened",
            serde_json::json!({"attempt": attempt, "id": op.id, "occurrence": occurrence}),
        );
        self.user_balance(
            CREDITED.checked_sub(op.amount).expect("within the credit"),
            op.amount,
        );
        self.eth = self.eth.checked_add(refund).expect("in range");
        self.eth_balance(self.eth);
    }
}

const BOUND: u128 = 60_000;

/// A withdrawal of seat 1 sent at the house's nonce 0 on a paused rail: the script, the
/// withdrawal and its send.
fn uncertain_withdrawal() -> (Script, Op, Tx) {
    let mut s = Script::credited();
    let withdrawal = s.withdrawal(1, WITHDRAWN);
    let first = withdraw_tx(0, WITHDRAWN);
    s.send_with(&withdrawal, 1, "send", 0, &first);
    s.pause("USDT/ethereum", PAUSE_NONCE);
    (s, withdrawal, first)
}

/// What `records[..cut]` restores to through the journal database, with `records[cut..]`
/// replayed after it; `Err` names why the restore refused.
async fn restored_then(records: &[Record], cut: usize) -> Result<crate::book::Book, String> {
    let (chain, book) = crate::replay::replay(&records[..cut], &mut Free)
        .await
        .expect("the journal to the cut");
    let value = crate::encoding4::decode(&crate::encoding4::encode_state(
        &crate::encoding4::state(chain.head(), &book).expect("the cut's state"),
    )?)?;
    let (mut db, _dropped) = super::expiry::journal_db(&records[..cut]).await;
    let (head, book) = crate::restore4::restore(&mut db, &value)
        .await
        .expect("the journal database answers")?;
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
    .map_err(|e| e.to_string())?;
    Ok(book)
}

/// Plan 1zs slice 15 part 3, merge A2 (characterisation): the writer's snapshot of the mainnet
/// journal after record 44's transaction (its resolution and the two balances, through record 46)
/// restores, with the rest of the journal replayed after it giving full replay's state. The
/// journal there has an Ethereum rail, so a restore scan derives an `indices` entry, and a live
/// outcome on it at a house nonce, so it derives a `sender_nonces` entry. Its name says what it
/// held before merge B, when the writer wrote plan 1zs's form; from B the form is plan 1zr's.
#[tokio::test]
async fn an_old_form_snapshot_that_restores_today_still_restores() {
    let records = pilot_records();
    let cut = 46;
    let (_, book) = crate::replay::replay(&records[..cut], &mut Free)
        .await
        .expect("the mainnet journal through record 44's transaction");
    let ledgers = book.ledgers.as_ref().expect("custody");
    assert!(
        ledgers.withdrawals.values().any(|w| {
            ethereum_network(network(&w.rail))
                && w.resolutions
                    .iter()
                    .any(|r| r.ended.is_none() && w.authorized.contains_key(&r.attempt))
        }),
        "a live resolution on an Ethereum rail consumed a house nonce"
    );
    let restored = Box::pin(restored_then(&records, cut))
        .await
        .unwrap_or_else(|why| panic!("the old-form snapshot restores: {why}"));
    let (head, full) = crate::replay::replay(&records, &mut Free)
        .await
        .expect("the whole mainnet journal");
    assert_eq!(
        crate::encoding4::state(head.head(), &restored).expect("the restored state"),
        crate::encoding4::state(head.head(), &full).expect("the full state"),
        "restore after record 44's transaction then replay gives full replay's state"
    );
}

/// The gas each sweep cycle's two completions use, at an effective price of 1 wei, and the amount
/// each top-up pays: the sweep's gas, so the seat's outstanding gas returns to 0 every cycle.
const CYCLE_GAS: u128 = 21_000;

/// Seat 1's credit swept one unit at a time in `cycles` cycles, each after `padding` clock
/// samples: each a sweep, its top-up of the sweep's gas sent from the house at the next house
/// nonce and completed with gas, then the sweep sent from the seat at the next seat nonce and
/// completed with gas.
fn sweep_cycles(cycles: u64, padding: u64) -> Script {
    let mut s = Script::credited();
    for n in 0..cycles {
        for _ in 0..padding {
            let sample = s
                .chain
                .append(
                    s.time,
                    None,
                    Body::ClockSample {
                        offset_ns: 0,
                        error_ns: 1,
                    },
                )
                .expect("a clock sample appends");
            s.records.push(sample);
        }
        let client = n.checked_mul(2).expect("a client id");
        let sweep = s.sweep(client.checked_add(1).expect("a client id"), SEAT_1, 1);
        let top_up = s.top_up(
            client.checked_add(2).expect("a client id"),
            &sweep,
            SEAT_1,
            CYCLE_GAS,
        );
        let tx = s.send_top_up(&top_up, n);
        s.complete_gas(&top_up, 1, &tx, CYCLE_GAS, 1, 0);
        let token = s.send_sweep(&sweep, SEAT_KEY, n);
        s.complete_gas(&sweep, 1, &token, CYCLE_GAS, 1, 0);
    }
    s
}

/// What a restore of `records` reads in its scan, the restore run over the writer's state
/// without its house operations (plan 1zs's form of the `pilot` map cannot carry one) and with
/// the ETH house as funded, the gas they paid put back so the object balances: the custody
/// records through the cut by kind, the rows and statements counted
/// ([`super::expiry::reads_of_a_restore`]), and the restore's answer, which must be its first
/// comparison with the journal after the scan, the first sweep's authorization time.
async fn scan_reads(records: &[Record]) -> (BTreeMap<String, usize>, i64, usize) {
    let (chain, mut book) = crate::replay::replay(records, &mut Free)
        .await
        .unwrap_or_else(|e| panic!("the sweep cycles replay: {e}"));
    let ledgers = book.ledgers.as_mut().expect("custody");
    let first = *ledgers
        .withdrawals
        .iter()
        .find(|(_, w)| w.is_house_operation())
        .expect("a house operation")
        .0;
    ledgers.withdrawals.retain(|_, w| !w.is_house_operation());
    ledgers.house_client_ids.clear();
    ledgers
        .house
        .insert(Asset::Eth, i128::try_from(FUNDED).expect("small"));
    let object = crate::encoding4::decode(
        &crate::encoding4::encode_state(
            &crate::encoding4::state(chain.head(), &book).expect("the cut's state"),
        )
        .expect("the state encodes"),
    )
    .expect("the object decodes");
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for r in &records[1..] {
        if matches!(r.body, Body::Custody(_) | Body::RegionLossRecovery { .. }) {
            let line: serde_json::Value =
                serde_json::from_str(&r.to_line().expect("line")).expect("json");
            let n = kinds
                .entry(line["kind"].as_str().expect("a kind").to_owned())
                .or_insert(0);
            *n = n.checked_add(1).expect("a count");
        }
    }
    let (answer, rows, statements) = super::expiry::reads_of_a_restore(records, &object).await;
    assert_eq!(
        answer,
        Err(format!("authorization {first}/1 has no time")),
        "the restore stops at its first comparison, after the scan"
    );
    (kinds, rows, statements)
}

/// Plan 1zs slice 15 part 3, merge A2 (3.2, scan cost): over a house journal of 1 and of 1,100
/// sweep cycles, the restore reads the custody records through the cut in exactly one pass of
/// pages of at most `REPLAY_CHUNK` per kind of its 44 (`restore4::CUSTODY_KINDS`), a short page
/// ending each kind, so no record is read again; besides the scan's pages it runs three
/// statements: the newest `format_upgrade`, the oldest `launch` and the record at the cut. And
/// the rows the database reads for it do not grow with the records of other kinds: the same 10
/// cycles with 400 clock samples before each, 4,000 in all, read no more than 4 rows per
/// custody record, far below the samples.
#[tokio::test]
async fn a_restore_over_a_long_custody_history_reads_each_custody_record_once() {
    let chunk = fbx_budget::REPLAY_CHUNK;
    for cycles in [1, 1_100] {
        let (kinds, rows, statements) =
            Box::pin(scan_reads(&sweep_cycles(cycles, 0).records)).await;
        let absent = 44_usize
            .checked_sub(kinds.len())
            .expect("every custody kind is one the scan reads");
        let custody = kinds
            .values()
            .try_fold(0_usize, |sum, n| sum.checked_add(*n))
            .expect("a count");
        let pages = kinds
            .values()
            .try_fold(absent, |sum, n| {
                n.checked_div(chunk)?.checked_add(1)?.checked_add(sum)
            })
            .expect("a count");
        if cycles > 1 {
            assert!(
                kinds.values().filter(|n| **n > chunk).count() >= 3,
                "the long history passes REPLAY_CHUNK in several kinds: {kinds:?}"
            );
        }
        assert!(
            rows >= i64::try_from(custody).expect("a count"),
            "{cycles} cycles: the scan reads each of the {custody} custody records, not {rows} rows"
        );
        assert_eq!(
            statements,
            pages.checked_add(3).expect("a count"),
            "{cycles} cycles: the statements are the scan's {pages} pages and the three others"
        );
    }
    let (few_kinds, few, few_statements) = Box::pin(scan_reads(&sweep_cycles(10, 0).records)).await;
    let (many_kinds, many, many_statements) =
        Box::pin(scan_reads(&sweep_cycles(10, 400).records)).await;
    assert_eq!(
        few_kinds, many_kinds,
        "the two journals hold the same custody records"
    );
    assert_eq!(
        few_statements, many_statements,
        "and the scan reads them in the same pages"
    );
    let custody = few_kinds
        .values()
        .try_fold(0_i64, |sum, n| sum.checked_add(i64::try_from(*n).ok()?))
        .expect("a count");
    let bound = custody.checked_mul(4).expect("a bound");
    assert!(
        few <= bound && many <= bound,
        "the scan reads {few} rows beside few other records and {many} beside 4,000 clock samples, for {custody} custody records: at most {bound}"
    );
}

/// Plan 1zs slice 15 part 3, merge B (3.4; open question 4, every cut): for every cut of
/// `mainnet_usdt`, `rehearsal_sepolia` and `rehearsal_deposit_day` from the first house operation
/// to the end that ends a transaction, the restore at the cut with the rest replayed after it gives
/// full replay's state. A cut inside a transaction is one replay refuses, and only that refusal is
/// passed over. So is a cut strictly between a `reconciliation` and the earlier cut it names: the
/// writer refuses a reconciliation whose cut is before its newest snapshot, so no journal holds a
/// snapshot there (one such span in each of the two Ethereum journeys).
#[tokio::test]
async fn a_restore_at_every_cut_of_the_house_journeys_equals_full_replay() {
    let mut restores = 0_usize;
    let mut skipped = 0_usize;
    for journal in 0..3 {
        let records = pilot_eth_journal(journal);
        let first = records
            .iter()
            .position(|r| {
                r.to_line()
                    .expect("line")
                    .contains("\"kind\":\"sweep_requested\"")
            })
            .expect("a house operation");
        let (head, full) = crate::replay::replay(&records, &mut Free)
            .await
            .unwrap_or_else(|e| panic!("journal {journal} replays: {e}"));
        let want = crate::encoding4::state(head.head(), &full).expect("the full state");
        let spans: Vec<(u64, u64)> = records
            .iter()
            .filter_map(|r| {
                let line: serde_json::Value =
                    serde_json::from_str(&r.to_line().expect("line")).expect("json");
                (line["kind"] == "reconciliation").then(|| {
                    (
                        line["body"]["cut"]["seq"].as_u64().expect("a cut"),
                        r.position.seq(),
                    )
                })
            })
            .collect();
        for cut in first.checked_add(1).expect("a cut")..=records.len() {
            let at = records[cut.checked_sub(1).expect("a cut")].position.seq();
            if spans.iter().any(|(from, to)| *from < at && at < *to) {
                skipped = skipped.checked_add(1).expect("a count");
                continue;
            }
            if let Err(e) = crate::replay::replay(&records[..cut], &mut Free).await {
                assert!(
                    e.to_string().contains("the journal ends before"),
                    "journal {journal} cut {cut}: {e}"
                );
                continue;
            }
            let back = Box::pin(restored_then(&records, cut))
                .await
                .unwrap_or_else(|why| panic!("journal {journal} cut {cut}: {why}"));
            assert_eq!(
                crate::encoding4::state(head.head(), &back).expect("the restored state"),
                want,
                "journal {journal} cut {cut}: restore then replay gives full replay's state"
            );
            restores = restores.checked_add(1).expect("a count");
        }
    }
    assert!(
        restores > skipped,
        "the journeys hold {restores} restorable cuts and {skipped} inside a reconciliation's span"
    );
}

/// Plan 1zs slice 15 part 3, merge B (row 41): a writer restored after a sweep holds the house
/// operations' client ids, so a later `sweep_requested` repeating the sweep's `client_id` is
/// refused as full replay refuses it.
#[tokio::test]
async fn a_restored_writer_refuses_a_repeated_house_client_id() {
    let mut s = Script::credited();
    s.sweep(1, SEAT_1, 1);
    let cut = s.records.len();
    s.sweep(1, SEAT_1, 1);
    refused_with(&s.records, CLIENT).await;
    let why = Box::pin(restored_then(&s.records, cut))
        .await
        .expect_err("the restored writer refuses the repeated client id");
    assert!(why.contains(CLIENT), "{why}");
}

/// Plan 1zs slice 15 part 3, merge B: a writer restored after a seat's sweep completed at the
/// seat's nonce 0 refuses another sweep's send from the seat at nonce 0, as full replay does.
#[tokio::test]
async fn a_restored_writer_refuses_a_consumed_seat_nonce() {
    let mut s = Script::credited();
    let sweep = s.sweep(1, SEAT_1, 1);
    let token = s.send_sweep(&sweep, SEAT_KEY, 0);
    s.complete(&sweep, 1, &token, SWEEP_FEE);
    let cut = s.records.len();
    let second = s.sweep(2, SEAT_1, 1);
    s.send_sweep(&second, SEAT_KEY, 0);
    refused_with(&s.records, CONSUMED).await;
    let why = Box::pin(restored_then(&s.records, cut))
        .await
        .expect_err("the restored writer refuses the consumed nonce");
    assert!(why.contains(CONSUMED), "{why}");
}

/// Plan 1zs slice 15 part 3, merge B (the flip of
/// `a_resolution_at_its_bound_restores_as_full_replay_and_one_below_is_held`).
#[tokio::test]
async fn a_resolution_at_and_below_its_bound_restores_as_full_replay() {
    let (base, withdrawal, _) = uncertain_withdrawal();
    let at_bound = Resolve::paid(1, BOUND, RESOLVED_NONCE).at(MAX_FEE);
    let mut s = base.clone();
    s.resolve_withdrawal(
        &withdrawal,
        &at_bound,
        CREDITED - WITHDRAWN,
        0,
        at_bound.fee(),
    );
    let (chain, book) = crate::replay::replay(&s.records, &mut Free)
        .await
        .expect("a resolution at its bound");
    crate::snapshot::encode_4(chain.head(), &book).expect(
        "encoding 4 holds a resolution at its bound: its gas is the attempt's limit and max fee",
    );
    let cut = s.records.len();
    s.reopen_withdrawal(&withdrawal, 1, 1, at_bound.fee());
    let restored = Box::pin(restored_then(&s.records, cut))
        .await
        .expect("the restore takes the resolution at its bound");
    let (head, full) = crate::replay::replay(&s.records, &mut Free)
        .await
        .expect("the whole journal");
    let full_state = crate::encoding4::state(head.head(), &full).expect("the full state");
    let restored_state =
        crate::encoding4::state(head.head(), &restored).expect("the restored state");
    assert_eq!(
        restored_state, full_state,
        "a restore at the resolution and its reopening replayed after it give full replay's state"
    );

    let mut below = base.clone();
    let under = Resolve::paid(1, 50_000, RESOLVED_NONCE);
    below.resolve_withdrawal(&withdrawal, &under, CREDITED - WITHDRAWN, 0, under.fee());
    let cut = below.records.len();
    below.reopen_withdrawal(&withdrawal, 1, 1, under.fee());
    Box::pin(written_and_restored(
        &below.records[..cut],
        "a resolution below its bound",
    ))
    .await;
    let restored = Box::pin(restored_then(&below.records, cut))
        .await
        .expect("the restore takes the resolution below its bound");
    let (head, full) = crate::replay::replay(&below.records, &mut Free)
        .await
        .expect("the whole journal below the bound");
    assert_eq!(
        crate::encoding4::state(head.head(), &restored).expect("the restored state"),
        crate::encoding4::state(head.head(), &full).expect("the full state"),
        "a restore at the resolution below its bound and its reopening give full replay's state"
    );
}

/// A withdrawal of seat 1 sent at the house's nonce 0, whose failure names a spender the writer
/// cannot relate to its attempts: it is `ambiguous`, its hold kept, nothing booked (plan 1zo).
/// With `own`, the spender is the send's own transaction, its gas charged by the failure.
fn ambiguous_withdrawal(own: bool) -> (Script, Op, Tx) {
    let mut s = Script::credited();
    let withdrawal = s.withdrawal(1, WITHDRAWN);
    let first = withdraw_tx(0, WITHDRAWN);
    s.send_with(&withdrawal, 1, "send", 0, &first);
    let (txid, gas, network_fee) = if own {
        (first.id.clone(), Some(21_000), fee(21_000))
    } else {
        ("5e".repeat(32), None, 0)
    };
    s.push(
        Some(withdrawal.account()),
        "withdrawal_failed",
        serde_json::json!({
            "id": withdrawal.id,
            "network_fee": network_fee.to_string(),
            "occurrence": 1,
            "proof": [{"attempt": 1, "spenders": [spender(&txid, gas)]}],
        }),
    );
    (s, withdrawal, first)
}

#[tokio::test]
async fn an_ambiguous_ethereum_resolution_books_its_own_receipt() {
    let (s, withdrawal, first) = ambiguous_withdrawal(false);
    both_take(&s, "an ambiguous failure the writer cannot relate").await;
    let mut paid = s.clone();
    let below = Resolve::paid(1, 50_000, RESOLVED_NONCE);
    paid.resolve_withdrawal(&withdrawal, &below, CREDITED - WITHDRAWN, 0, below.fee());
    both_take(
        &paid,
        "a paid resolution of the ambiguous send with its gas",
    )
    .await;
    let book = taken(&paid.records, "the paid resolution").await;
    assert_eq!(state_of(&book, &withdrawal), State::Completed);
    assert_eq!(
        eth_house(&book),
        wei(FUNDED - fee(50_000)),
        "the ETH house paid the receipt's gas, not the bound"
    );
    let mut not_paid = s.clone();
    let reverted = Resolve::not_paid(1, 45_000, RESOLVED_NONCE);
    not_paid.resolve_withdrawal(&withdrawal, &reverted, CREDITED, 0, reverted.fee());
    both_refuse_naming(&not_paid, NOT_PAID_AMBIGUOUS, NOT_PAID_AMBIGUOUS).await;
    let mut executed = s.clone();
    executed.execution(&withdrawal, 1, &first.id, 45_000);
    let book = taken(
        &executed.records,
        "the reverted send's failed execution in place of the not_paid",
    )
    .await;
    assert_eq!(state_of(&book, &withdrawal), State::Ambiguous);
    assert_eq!(
        held(&book),
        Some(WITHDRAWN),
        "the hold waits for a failure that relates"
    );
    assert_eq!(
        eth_house(&book),
        wei(FUNDED - fee(45_000)),
        "the ETH house paid the reverted send's gas once"
    );
    let mut over = s.clone();
    let above = Resolve::paid(1, 60_001, RESOLVED_NONCE);
    over.resolve_withdrawal(&withdrawal, &above, CREDITED - WITHDRAWN, 0, above.fee());
    both_refuse_naming(
        &over,
        ABOVE_LIMIT,
        "network_fee is gas used times effective price, within the bound",
    )
    .await;

    let (charged, withdrawal, _) = ambiguous_withdrawal(true);
    both_take(
        &charged,
        "an ambiguous failure that charged the send's own gas",
    )
    .await;
    let mut twice = charged.clone();
    twice.resolve_withdrawal(
        &withdrawal,
        &reverted,
        CREDITED,
        0,
        fee(21_000) + reverted.fee(),
    );
    both_refuse_naming(&twice, NOT_PAID_AMBIGUOUS, NOT_PAID_AMBIGUOUS).await;
}

/// Plan 1zzc section 6: why the writer and the checker refuse a `not_paid` of an ambiguous
/// withdrawal.
const NOT_PAID_AMBIGUOUS: &str =
    "an ambiguous withdrawal is refunded only by a failure that relates: cancel its live attempts";

/// Plan 1zzc T1, the Ethereum half: both operators' `not_paid` of an ambiguous withdrawal in plan
/// 1zr's form, with its receipt, is refused by the writer's call and changes nothing. No record
/// is written, the snapshot state stays, and the refused record's nonce stays unused, so a later
/// `paid` signed with that nonce is taken, and a replay of the journal and the checker take what
/// the writer wrote.
#[tokio::test]
async fn a_not_paid_of_an_ambiguous_ethereum_withdrawal_is_refused_and_changes_nothing() {
    let (s, withdrawal, _) = ambiguous_withdrawal(false);
    let (chain, mut book) = crate::replay::replay(&s.records, &mut Free)
        .await
        .expect("the ambiguous withdrawal");
    let time = s.records.last().expect("records").time;
    let state = crate::encoding4::state(chain.head(), &book).expect("the state");
    let event = |r: &Resolve| {
        CustodyEvent::pilot_rules(
            "attempt_resolved",
            &resolution_body(&s, &withdrawal, r, false),
        )
        .expect("a plan 1zr resolution")
    };
    let mut tx = crate::book::Tx::new(chain.clone(), time);
    let refused = book
        .pilot_inventory(
            &mut tx,
            event(&Resolve::not_paid(1, 45_000, RESOLVED_NONCE)),
        )
        .expect_err("a not_paid of an ambiguous withdrawal");
    assert!(
        refused.is_refused() && refused.to_string().contains(NOT_PAID_AMBIGUOUS),
        "{refused:?}"
    );
    assert!(tx.records.is_empty(), "a refused not_paid writes nothing");
    assert_eq!(
        crate::encoding4::state(chain.head(), &book).expect("the state"),
        state,
        "the hold, the house, the state and the nonces stay"
    );
    assert_eq!(state_of(&book, &withdrawal), State::Ambiguous);
    let mut tx = crate::book::Tx::new(chain, time);
    let paid = Resolve::paid(1, 50_000, RESOLVED_NONCE);
    book.pilot_inventory(&mut tx, event(&paid))
        .expect("the refused not_paid left its nonce unused");
    assert_eq!(state_of(&book, &withdrawal), State::Completed);
    assert_eq!(
        eth_house(&book),
        wei(FUNDED - paid.fee()),
        "the ETH house paid the paid receipt's gas once"
    );
    let mut journal = s.records.clone();
    journal.extend(tx.records);
    let replayed = taken(&journal, "the writer's records").await;
    assert_eq!(state_of(&replayed, &withdrawal), State::Completed);
    assert_eq!(
        checker_fails(&journal),
        Vec::<String>::new(),
        "the checker takes the writer's records"
    );
}

#[tokio::test]
async fn an_ethereum_resolution_carries_its_gas_beside_any_record() {
    let (s, withdrawal, _) = uncertain_withdrawal();
    let mut old = s.clone();
    let bound = Resolve::paid(1, BOUND, RESOLVED_NONCE).at(MAX_FEE).old();
    old.resolve_withdrawal(&withdrawal, &bound, CREDITED - WITHDRAWN, 0, bound.fee());
    both_refuse_naming(
        &old,
        "an Ethereum resolution of a pilot-rules journal carries its gas",
        "attempt_resolved has exactly its fields",
    )
    .await;

    let mut mixed = Script::credited();
    let withdrawal = mixed.withdrawal(1, WITHDRAWN);
    let first = withdraw_tx(0, WITHDRAWN);
    mixed.send_with(&withdrawal, 1, "send", 0, &first);
    mixed.execution(&withdrawal, 1, &first.id, 45_000);
    mixed.send_with(&withdrawal, 2, "send", 1, &withdraw_tx(1, WITHDRAWN));
    mixed.pause("USDT/ethereum", PAUSE_NONCE);
    let mut control = mixed.clone();
    let second = Resolve::paid(2, 50_000, RESOLVED_NONCE);
    control.resolve_withdrawal(&withdrawal, &second, CREDITED - WITHDRAWN, 0, second.fee());
    both_take(
        &control,
        "a resolution with its gas after a failed execution",
    )
    .await;
    let book = taken(&control.records, "the resolution after a revert").await;
    assert_eq!(eth_house(&book), wei(FUNDED - fee(45_000) - fee(50_000)));
    let bound = Resolve::paid(2, BOUND, RESOLVED_NONCE).at(MAX_FEE).old();
    mixed.resolve_withdrawal(&withdrawal, &bound, CREDITED - WITHDRAWN, 0, bound.fee());
    both_refuse_naming(
        &mixed,
        "an Ethereum resolution of a pilot-rules journal carries its gas",
        "attempt_resolved has exactly its fields",
    )
    .await;
}

/// A record body of `kind` for `account`, as a planted line parses it.
fn planted(
    account: Option<AccountId>,
    kind: &str,
    body: serde_json::Value,
) -> (Option<AccountId>, Body) {
    let mut line = serde_json::json!({
        "account": account.map(|a| format!("{:032x}", a.get())),
        "fmt": 2,
        "gen": "0".repeat(32),
        "kind": kind,
        "prev": "0".repeat(64),
        "seq": 1,
        "time": "2026-11-21T01:03:00.000000Z",
    });
    line["body"] = body;
    let parsed = Record::parse_line(&line.to_string())
        .unwrap_or_else(|e| panic!("a {kind} record parses: {e}"));
    (parsed.account, parsed.body)
}

/// A bump of the mainnet vectors' Bitcoin withdrawal: the same outpoint, the destination's
/// amount, and 8,000 sat of change to the house, so 2,000 sat of fee; its bytes and txid.
fn bitcoin_bump(spent: &str, destination: &str, house: &str) -> (String, String) {
    let script = |address: &str| {
        address
            .parse::<bitcoin::Address<bitcoin::address::NetworkUnchecked>>()
            .expect("an address")
            .assume_checked()
            .script_pubkey()
    };
    let witness = bitcoin::consensus::encode::deserialize_hex(super::bitcoin_shape::HOUSE_WITNESS)
        .expect("a witness");
    let tx = bitcoin::Transaction {
        version: bitcoin::transaction::Version::TWO,
        lock_time: bitcoin::absolute::LockTime::ZERO,
        input: vec![bitcoin::TxIn {
            previous_output: bitcoin::OutPoint {
                txid: spent.parse().expect("a txid"),
                vout: 0,
            },
            script_sig: bitcoin::ScriptBuf::new(),
            sequence: bitcoin::Sequence(0xFFFF_FFFD),
            witness,
        }],
        output: vec![
            bitcoin::TxOut {
                value: bitcoin::Amount::from_sat(20_000),
                script_pubkey: script(destination),
            },
            bitcoin::TxOut {
                value: bitcoin::Amount::from_sat(8_000),
                script_pubkey: script(house),
            },
        ],
    };
    (
        hex(&bitcoin::consensus::encode::serialize(&tx)),
        tx.compute_txid().to_string(),
    )
}

/// The mainnet vectors up to their Bitcoin withdrawal's completion, then a bump of it
/// authorized and prepared: the journal, the index of the completion in the vectors, the
/// withdrawal's id and account, and the bump's txid.
fn bitcoin_bumped(records: &[Record]) -> (Vec<Record>, usize, u64, Option<AccountId>, String) {
    let line = |i: usize| -> serde_json::Value {
        serde_json::from_str(&records[i].to_line().expect("line")).expect("json")
    };
    let find = |kind: &str, also: &str| {
        records
            .iter()
            .position(|r| {
                let text = r.to_line().expect("line");
                text.contains(&format!("\"kind\":\"{kind}\"")) && text.contains(also)
            })
            .unwrap_or_else(|| panic!("the vectors hold a {kind}"))
    };
    let at = find("withdrawal_completed", "");
    let authorized = line(find("attempt_authorized", ""));
    let auth = &authorized["body"];
    let id = auth["id"].as_u64().expect("an id");
    let house = line(find("house_address", "\"rail\":\"BTC/bitcoin\""))["body"]["address"]
        .as_str()
        .expect("the house")
        .to_owned();
    let destination = auth["destination"]
        .as_str()
        .expect("a destination")
        .to_owned();
    let (tx, txid) = bitcoin_bump(
        auth["inputs_or_nonce"][0]["txid"]
            .as_str()
            .expect("an outpoint"),
        &destination,
        &house,
    );
    let account = records[at].account;
    let prefix = super::zr::mainnet_with(
        at,
        &[
            planted(
                account,
                "attempt_authorized",
                serde_json::json!({
                    "amount": "20000", "attempt": 2, "destination": destination, "fence": 2,
                    "id": id, "inputs_or_nonce": auth["inputs_or_nonce"], "kind": "bump",
                }),
            ),
            planted(
                account,
                "withdrawal_prepared",
                serde_json::json!({
                    "attempt": 2, "change": 1, "expiry": null, "fence": 2, "id": id,
                    "kind": "bump", "network_fee": "2000", "tx": tx, "txid": txid,
                }),
            ),
        ],
    );
    (prefix, at, id, account, txid)
}

#[tokio::test]
async fn a_bitcoin_second_payment_completes_in_place_with_null_gas() {
    let records = pilot_records();
    let (prefix, at, id, account, txid) = bitcoin_bumped(&records);
    let completed: serde_json::Value =
        serde_json::from_str(&records[at].to_line().expect("line")).expect("json");
    let (mut chain, mut book) = crate::replay::replay(&prefix, &mut Free)
        .await
        .expect("the bump is taken");
    let time = prefix.last().expect("records").time;
    let mut journal = prefix.clone();
    let mut old_form = prefix.clone();
    let mut old_body = completed["body"].clone();
    old_body.as_object_mut().expect("a body").remove("gas");
    let mut tail = vec![planted(account, "withdrawal_completed", old_body)];
    tail.extend(
        records[at + 1..at + 3]
            .iter()
            .map(|r| (r.account, r.body.clone())),
    );
    let mut appended = chain.clone();
    for (who, body) in tail {
        old_form.push(appended.append(time, who, body).expect("appends"));
    }
    for event in [
        ("withdrawal_completed", completed["body"].clone()),
        (
            "withdrawal_paid_twice",
            serde_json::json!({
                "amount": "20000", "attempt": 2,
                "block": {"hash": "e1".repeat(32), "height": 870_008},
                "gas": null, "id": id, "network_fee": "2000", "occurrence": 1, "txid": txid,
            }),
        ),
    ] {
        let event = CustodyEvent::pilot_rules(event.0, &event.1).expect("a plan 1zr record");
        let mut tx = crate::book::Tx::new(chain, time);
        book.receipt(&mut tx, event).expect("the writer books it");
        journal.extend(tx.records);
        chain = tx.chain;
    }
    let mut tx = crate::book::Tx::new(chain, time);
    book.reopen(&mut tx, id, 1, 1)
        .expect("the completion's block left the chain");
    let promoted = tx
        .records
        .iter()
        .rev()
        .map(|r| r.to_line().expect("line"))
        .find(|text| text.contains("\"kind\":\"withdrawal_completed\""))
        .expect("the reopening completes the second payment in place");
    assert!(
        promoted.contains("\"gas\":null") && promoted.contains("\"attempt\":2"),
        "a Bitcoin completion in a pilot-rules journal carries null gas: {promoted}"
    );
    journal.extend(tx.records);
    taken(&journal, "a Bitcoin second payment completed in place").await;
    assert_eq!(
        checker_fails(&journal),
        Vec::<String>::new(),
        "the checker takes the writer's Bitcoin records"
    );
    refused_with(&old_form, WRITER_DIFFERS).await;
    assert!(
        checker_fails(&old_form)
            .iter()
            .any(|f| f.contains("withdrawal_completed has exactly its fields")),
        "the checker refuses a Bitcoin completion without its null gas"
    );
}

/// The mainnet vectors up to their Bitcoin withdrawal's completion, sent and in flight, then
/// `tail`, each as the writer would have to write it.
fn bitcoin_in_flight_with(tail: &[(Option<AccountId>, Body)]) -> Vec<Record> {
    let records = pilot_records();
    let at = records
        .iter()
        .position(|r| {
            r.to_line()
                .expect("line")
                .contains("\"kind\":\"withdrawal_completed\"")
        })
        .expect("the mainnet vectors complete a Bitcoin withdrawal");
    super::zr::mainnet_with(at, tail)
}

/// The id of the mainnet vectors' Bitcoin withdrawal: its request's sequence number.
fn bitcoin_withdrawal_id() -> u64 {
    pilot_records()
        .iter()
        .find_map(|r| {
            let line: serde_json::Value =
                serde_json::from_str(&r.to_line().expect("line")).expect("json");
            (line["kind"] == "withdrawal_requested" && line["body"]["rail"] == "BTC/bitcoin")
                .then_some(line["seq"].as_u64().expect("a seq"))
        })
        .expect("the vectors request a Bitcoin withdrawal")
}

/// Both operators' `attempt_resolved` of the Bitcoin withdrawal in record format 2's form, from
/// the vectors' resolution re-signed.
fn bitcoin_resolution(outcome: &str) -> (Option<AccountId>, Body) {
    let records = pilot_records();
    let template = records
        .iter()
        .find(|r| {
            r.to_line()
                .expect("line")
                .contains("\"kind\":\"attempt_resolved\"")
        })
        .expect("the vectors resolve an attempt");
    let id = bitcoin_withdrawal_id();
    super::zr::changed(template, &[0, 1], |body| {
        let fields = body.as_object_mut().expect("a body");
        fields.remove("gas");
        fields.remove("network_fee");
        body["id"] = id.into();
        body["outcome"] = outcome.into();
        body["block"] = serde_json::json!({"hash": "e2".repeat(32), "height": 870_009});
        body["nonce"] = "0f0e0d0c0b0a09080706050403020100".into();
    })
}

#[tokio::test]
async fn a_bitcoin_resolution_is_taken_only_for_an_ambiguous_withdrawal() {
    let id = bitcoin_withdrawal_id();
    let account = Some(AccountId::new(SEAT_ACCOUNT));
    let ambiguous = planted(
        account,
        "withdrawal_failed",
        serde_json::json!({
            "id": id,
            "network_fee": "0",
            "occurrence": 1,
            "proof": [{"attempt": 1, "spenders": [
                {"block": {"hash": "e3".repeat(32), "height": 870_008}, "txid": "5e".repeat(32)},
            ]}],
        }),
    );
    let released = planted(
        account,
        "balance",
        serde_json::json!({
            "asset": "BTC", "available": "30000", "book": null, "held": "0", "reserved": "0",
        }),
    );
    let not_paid =
        bitcoin_in_flight_with(&[ambiguous.clone(), bitcoin_resolution("not_paid"), released]);
    refused_with(&not_paid, NOT_PAID_AMBIGUOUS).await;
    assert!(
        checker_fails(&not_paid)
            .iter()
            .any(|f| f.contains(NOT_PAID_AMBIGUOUS)),
        "the checker refuses a not_paid of an ambiguous Bitcoin withdrawal"
    );
    let paid_out = planted(
        account,
        "balance",
        serde_json::json!({
            "asset": "BTC", "available": "10000", "book": null, "held": "0", "reserved": "0",
        }),
    );
    let house_fee = planted(
        Some(house_ledger(Asset::Btc)),
        "balance",
        serde_json::json!({
            "asset": "BTC", "available": "-1410", "book": null, "held": "0", "reserved": "0",
        }),
    );
    let control =
        bitcoin_in_flight_with(&[ambiguous, bitcoin_resolution("paid"), paid_out, house_fee]);
    let book = taken(
        &control,
        "an ambiguous Bitcoin withdrawal resolved paid in record format 2's form",
    )
    .await;
    assert_eq!(
        book.ledgers.as_ref().expect("custody").withdrawals[&id].state,
        State::Completed
    );
    assert_eq!(
        checker_fails(&control),
        Vec::<String>::new(),
        "the final-stage checker takes the same records"
    );
    let plant = bitcoin_in_flight_with(&[bitcoin_resolution("paid")]);
    refused_with(
        &plant,
        "a Bitcoin withdrawal is resolved only while it is ambiguous",
    )
    .await;
    assert!(
        checker_fails(&plant)
            .iter()
            .any(|f| f.contains("a Bitcoin withdrawal is resolved only while it is ambiguous")),
        "the checker refuses a Bitcoin resolution of a withdrawal that is not ambiguous"
    );
}

/// `script` with a USDT reconciliation cut at its last record, its chain holding what the
/// journal owes, and `out` listed as final and unjournaled with the difference that makes.
async fn usdt_reconciled(script: &Script, out: Vec<FinalOut>) -> Script {
    let book = taken(&script.records, "the journal before its reconciliation").await;
    let at = script.records.last().expect("records").position;
    let mut l = book.ledgers.clone().expect("custody");
    let cut = l.cut(Asset::Usdt, at).expect("a cut");
    let reading = ChainReading {
        heights: vec![RailHeight {
            rail: "USDT/ethereum".to_owned(),
            block: Block {
                hash: [7; 32],
                height: 26_404_500,
            },
        }],
        holdings: u128::try_from(cut.owed).expect("owed is not negative"),
        final_unjournaled_in: Vec::new(),
        final_unjournaled_out: Vec::new(),
        foreign: Vec::new(),
    };
    let mut event = l
        .reconcile_check(Asset::Usdt, at, reading)
        .expect("a reconciliation with no out entry");
    if let CustodyEvent::Reconciliation {
        final_unjournaled_out,
        difference,
        ..
    } = &mut event
    {
        for entry in out {
            *difference = difference
                .checked_add(i128::try_from(entry.amount).expect("small"))
                .expect("in range");
            final_unjournaled_out.push(entry);
        }
    }
    let mut s = script.clone();
    let record = s
        .chain
        .append(s.time, None, Body::Custody(event))
        .expect("the reconciliation appends");
    s.records.push(record);
    s
}

#[tokio::test]
async fn a_usdt_reconciliation_never_lists_a_resolved_withdrawals_principal() {
    let (mut s, withdrawal, _) = uncertain_withdrawal();
    let paid = Resolve::paid(1, 50_000, RESOLVED_NONCE);
    s.resolve_withdrawal(&withdrawal, &paid, CREDITED - WITHDRAWN, 0, paid.fee());
    let control = usdt_reconciled(&s, Vec::new()).await;
    both_take(&control, "a USDT reconciliation after a paid resolution").await;
    let listed = usdt_reconciled(&s, vec![first_out(&withdrawal, WITHDRAWN)]).await;
    refused_with(
        &listed.records,
        "an out entry names a resolved attempt at the cut",
    )
    .await;
    let fails = checker_fails(&listed.records);
    assert!(
        fails
            .iter()
            .any(|f| f.contains("no out entry names an attempt a live resolution names")),
        "the checker refuses the resolved withdrawal's principal in the USDT record: {fails:?}"
    );
}

/// The spender a failure proof names for an attempt the failed execution of `txid` at the block
/// `hash` repeated, `height` killed: that execution's own transaction, its gas already booked.
fn killed_by(txid: &str, hash: &str, height: u64) -> serde_json::Value {
    serde_json::json!({
        "block": {"hash": hash.repeat(32), "height": height},
        "gas": null,
        "txid": txid,
    })
}

/// The 32 bytes of a transaction's id.
fn txid_bytes(tx: &Tx) -> [u8; 32] {
    bytes_of(&format!("0x{}", tx.id))
        .try_into()
        .expect("32 bytes")
}

impl Script {
    /// A user withdrawal's failure at `occurrence` whose proof relates: the hold back and the
    /// ETH house paying `network_fee`.
    fn fail_withdrawal_at(
        &mut self,
        op: &Op,
        occurrence: u64,
        proof: &serde_json::Value,
        network_fee: u128,
    ) {
        self.push(
            Some(op.account()),
            "withdrawal_failed",
            serde_json::json!({
                "id": op.id,
                "network_fee": network_fee.to_string(),
                "occurrence": occurrence,
                "proof": proof,
            }),
        );
        self.user_balance(CREDITED, 0);
        self.eth = self
            .eth
            .checked_sub(network_fee)
            .expect("the house holds the fee");
        self.eth_balance(self.eth);
    }

    /// A failure of `op` naming `attempts`, each spent by a stranger's transaction the writer
    /// cannot relate to our attempts: the withdrawal is ambiguous, nothing moves (plan 1zo).
    fn fail_ambiguous(&mut self, op: &Op, attempts: &[u64]) {
        let proof: Vec<serde_json::Value> = attempts
            .iter()
            .map(|attempt| {
                serde_json::json!({"attempt": attempt, "spenders": [spender(&"5e".repeat(32), None)]})
            })
            .collect();
        self.push(
            Some(op.account()),
            "withdrawal_failed",
            serde_json::json!({
                "id": op.id,
                "network_fee": "0",
                "occurrence": 1,
                "proof": proof,
            }),
        );
    }
}

/// Plan 1zzc T14: a withdrawal ambiguous after its send at nonce 0, then the send's mined,
/// reverted execution: the script and the withdrawal, with the script before the execution.
fn ambiguous_then_executed(paused: bool) -> (Script, Script, Op) {
    let (mut s, withdrawal, first) = ambiguous_withdrawal(false);
    if paused {
        s.pause("USDT/ethereum", PAUSE_NONCE);
    }
    let before = s.clone();
    s.execution(&withdrawal, 1, &first.id, 45_000);
    (before, s, withdrawal)
}

/// Plan 1zzc T14: a failed execution from `ambiguous` books the reverted send's gas from the ETH
/// house once, keeps the hold and the ambiguity, and stores `before` = `ambiguous`; the writer's
/// own call takes it on a paused rail and writes what replay writes; and its reopening returns
/// the gas and the withdrawal to `ambiguous`.
#[tokio::test]
async fn an_execution_from_ambiguous_keeps_it_ambiguous_and_its_reopening_returns_there() {
    let (_, s, withdrawal) = ambiguous_then_executed(false);
    let book = taken(&s.records, "a failed execution of an ambiguous withdrawal").await;
    assert_eq!(state_of(&book, &withdrawal), State::Ambiguous);
    assert_eq!(held(&book), Some(WITHDRAWN), "the hold stays");
    assert_eq!(eth_house(&book), wei(FUNDED - fee(45_000)));
    let ledgers = book.ledgers.as_ref().expect("custody");
    assert_eq!(
        ledgers.executions[&withdrawal.id]
            .iter()
            .map(|e| e.before)
            .collect::<Vec<_>>(),
        [State::Ambiguous],
        "the execution found the withdrawal ambiguous"
    );

    let (before, paused, _) = ambiguous_then_executed(true);
    let (chain, mut book) = crate::replay::replay(&before.records, &mut Free)
        .await
        .expect("an ambiguous withdrawal on a paused rail");
    let first = withdraw_tx(0, WITHDRAWN);
    let mut tx = crate::book::Tx::new(chain, before.time);
    book.execution_failed(
        &mut tx,
        withdrawal.id,
        1,
        txid_bytes(&first),
        fbx_journal::Block {
            hash: [0xab; 32],
            height: 26_404_100,
        },
        crate::ledgers::Gas {
            used: 45_000,
            price: PRICE,
        },
    )
    .expect("the writer takes the execution of an ambiguous withdrawal on a paused rail");
    assert_eq!(
        tx.records,
        paused.records[before.records.len()..],
        "the writer's call writes the execution and the ETH house as replay does"
    );

    let mut reopened = s.clone();
    reopened.reopen(&withdrawal, 1, 1, fee(45_000));
    let book = taken(&reopened.records, "the execution's reopening").await;
    assert_eq!(
        state_of(&book, &withdrawal),
        State::Ambiguous,
        "no later record named the withdrawal, so it is back in the state the execution found"
    );
    assert_eq!(held(&book), Some(WITHDRAWN));
    assert_eq!(eth_house(&book), wei(FUNDED), "the gas came back once");
}

/// Plan 1zzc T7: a withdrawal with two live nonces: its send at nonce 0 reverted, a second send
/// at nonce 1, the revert reorged so nonce 0 is live again, and a bump at nonce 0 authorized but
/// never prepared; a stranger's failure makes it ambiguous. The script, the withdrawal and the
/// first send.
fn two_nonces_ambiguous() -> (Script, Op, Tx) {
    let mut s = Script::credited();
    let withdrawal = s.withdrawal(1, WITHDRAWN);
    let first = withdraw_tx(0, WITHDRAWN);
    s.send_with(&withdrawal, 1, "send", 0, &first);
    s.execution(&withdrawal, 1, &first.id, 45_000);
    s.send_with(&withdrawal, 2, "send", 1, &withdraw_tx(1, WITHDRAWN));
    s.reopen(&withdrawal, 1, 1, fee(45_000));
    s.authorize(&withdrawal, 3, "bump", OWNER_WALLET, 0);
    s.fail_ambiguous(&withdrawal, &[1, 2, 3]);
    (s, withdrawal, first)
}

/// Plan 1zzc T7: the two-nonce ambiguous withdrawal ended: the send at nonce 0 mined and reverted
/// again (from `ambiguous`), our cancel at nonce 1 authorized and prepared (from `ambiguous`), and
/// the failure naming the revert for nonce 0's attempts and the cancel for nonce 1's. With
/// `partial`, the script stops before the failure.
fn two_nonces_ended(partial: bool) -> (Script, Op, Tx) {
    let (mut s, withdrawal, first) = two_nonces_ambiguous();
    s.execution_at(&withdrawal, 1, &first.id, 45_000, 2);
    let stop = cancel_tx(HOUSE_KEY, 1, HOUSE);
    s.authorize(&withdrawal, 4, "cancel", HOUSE, 1);
    s.prepare(&withdrawal, 4, "cancel", &stop);
    if !partial {
        let reverted = killed_by(&first.id, "ac", 26_404_110);
        s.fail_withdrawal_at(
            &withdrawal,
            2,
            &serde_json::json!([
                {"attempt": 1, "spenders": [reverted.clone()]},
                {"attempt": 2, "spenders": [spender(&stop.id, Some(21_000))]},
                {"attempt": 3, "spenders": [reverted]},
            ]),
            fee(21_000),
        );
    }
    (s, withdrawal, first)
}

/// Plan 1zzc T7: an ambiguous Ethereum withdrawal with two live nonces ends by a failed execution
/// from `ambiguous` (nonce 0) and our cancel (nonce 1), then a failure that names each; the
/// execution and the cancel keep it ambiguous and the hold where it is, and every `not_paid`,
/// at either nonce or with gas above the terms, is refused.
#[tokio::test]
async fn an_ethereum_ambiguous_withdrawal_ends_by_a_failed_execution_then_a_failure_that_relates() {
    let (s, withdrawal, _) = two_nonces_ambiguous();
    let book = taken(&s.records, "two live nonces, ambiguous").await;
    assert_eq!(state_of(&book, &withdrawal), State::Ambiguous);
    let (partial, _, _) = two_nonces_ended(true);
    let book = taken(&partial.records, "the revert and the cancel from ambiguous").await;
    assert_eq!(
        state_of(&book, &withdrawal),
        State::Ambiguous,
        "neither the failed execution nor the cancel ends the ambiguity"
    );
    assert_eq!(held(&book), Some(WITHDRAWN), "the hold stays");
    assert_eq!(eth_house(&book), wei(FUNDED - fee(45_000)));
    for (what, r) in [
        ("at nonce 1", Resolve::not_paid(2, 45_000, RESOLVED_NONCE)),
        ("at nonce 0", Resolve::not_paid(1, 45_000, RESOLVED_NONCE)),
        (
            "with gas above the terms",
            Resolve::not_paid(2, 60_001, RESOLVED_NONCE),
        ),
    ] {
        let mut not_paid = partial.clone();
        not_paid.resolve_withdrawal(&withdrawal, &r, CREDITED, 0, r.fee());
        assert!(
            crate::replay::replay(&not_paid.records, &mut Free)
                .await
                .is_err(),
            "a not_paid {what} is refused"
        );
    }
    let (ended, _, _) = two_nonces_ended(false);
    let book = taken(
        &ended.records,
        "the failure naming the revert and the cancel",
    )
    .await;
    assert_eq!(state_of(&book, &withdrawal), State::Failed);
    assert_eq!(held(&book), None, "the hold came back once");
    assert_eq!(
        eth_house(&book),
        wei(FUNDED - fee(45_000) - fee(21_000)),
        "the ETH house paid the revert's and the cancel's gas, each once"
    );
}

/// Plan 1zzc T8: after the refund, the revert at nonce 0 leaves the chain: its reopening is
/// taken, `failure_reversed` holds the withdrawal again, and the send at nonce 0 then completes,
/// paying once.
#[tokio::test]
async fn a_reopened_execution_after_the_refund_is_answered_by_failure_reversed() {
    let (mut s, withdrawal, first) = two_nonces_ended(false);
    s.reopen(&withdrawal, 1, 2, fee(45_000));
    let book = taken(&s.records, "the revert's reopening after the refund").await;
    assert_eq!(
        state_of(&book, &withdrawal),
        State::Failed,
        "a later record named the withdrawal, so the reopening leaves it failed"
    );
    s.push(
        Some(withdrawal.account()),
        "withdrawal_failure_reversed",
        serde_json::json!({"id": withdrawal.id, "occurrence": 2}),
    );
    s.user_balance(CREDITED - WITHDRAWN, WITHDRAWN);
    s.eth = s.eth.checked_add(fee(21_000)).expect("in range");
    s.eth_balance(s.eth);
    let book = taken(&s.records, "the failure's reversal").await;
    assert_eq!(state_of(&book, &withdrawal), State::InFlight);
    assert_eq!(held(&book), Some(WITHDRAWN), "the hold is held again");
    s.push(
        Some(withdrawal.account()),
        "withdrawal_completed",
        serde_json::json!({
            "attempt": 1,
            "block": {"hash": "12".repeat(32), "height": 26_404_402},
            "gas": gas_json(50_000, PRICE),
            "id": withdrawal.id,
            "network_fee": fee(50_000).to_string(),
            "occurrence": 3,
            "txid": first.id,
        }),
    );
    s.user_balance(CREDITED - WITHDRAWN, 0);
    s.eth = s.eth.checked_sub(fee(50_000)).expect("in range");
    s.eth_balance(s.eth);
    let book = taken(&s.records, "the send at nonce 0 completes").await;
    assert_eq!(state_of(&book, &withdrawal), State::Completed);
    assert_eq!(held(&book), None);
    assert_eq!(
        eth_house(&book),
        wei(FUNDED - fee(50_000)),
        "only the completed send's gas is booked"
    );
}

/// Plan 1zzc T9b: a withdrawal ambiguous after its send at nonce 0, with a bump at nonce 0
/// authorized but never prepared: the script before the bump's recovery, the script with its
/// recovery preparation and failed execution, the withdrawal and the bump.
fn unprepared_bump_reverted() -> (Script, Script, Op, Tx) {
    let mut s = Script::credited();
    let withdrawal = s.withdrawal(1, WITHDRAWN);
    let first = withdraw_tx(0, WITHDRAWN);
    s.send_with(&withdrawal, 1, "send", 0, &first);
    s.authorize(&withdrawal, 2, "bump", OWNER_WALLET, 0);
    s.fail_ambiguous(&withdrawal, &[1, 2]);
    let before = s.clone();
    let bump = eth_tx(
        HOUSE_KEY,
        0,
        TETHER,
        0,
        &erc20_transfer(OWNER_WALLET, WITHDRAWN),
        65_000,
    );
    s.prepare(&withdrawal, 2, "bump", &bump);
    s.execution(&withdrawal, 2, &bump.id, 45_000);
    (before, s, withdrawal, bump)
}

/// Plan 1zzc T9b: the never-prepared bump's signature was mined and reverted. Its recovery
/// preparation is taken from `ambiguous` only with its failed execution in the same
/// transaction, through the writer's call and in replay alike; the gas is booked once from the
/// ETH house and the withdrawal stays ambiguous until the failure that names the execution; the
/// execution's reopening revives the nonce, and `failure_reversed` holds the withdrawal again.
#[tokio::test]
async fn a_mined_reverted_unprepared_ethereum_send_ends_by_recovery_and_execution_then_a_failure_that_relates()
 {
    let (before, mut s, withdrawal, bump) = unprepared_bump_reverted();
    let cut = before.records.len();
    let alone = crate::replay::replay(&s.records[..=cut], &mut Free)
        .await
        .expect_err("a recovery preparation without its failed execution");
    assert!(
        alone.to_string().contains("only with its final completion"),
        "{alone}"
    );
    let (chain, mut book) = crate::replay::replay(&before.records, &mut Free)
        .await
        .expect("the ambiguous withdrawal with its unprepared bump");
    let Body::Custody(event) = &s.records[cut].body else {
        panic!("the bump's preparation")
    };
    let mut tx = crate::book::Tx::new(chain.clone(), before.time);
    let refused = book
        .prepare(&mut tx, event)
        .expect_err("the writer refuses the recovery preparation alone");
    assert!(
        refused
            .to_string()
            .contains("only with its final completion"),
        "{refused}"
    );
    let mut tx = crate::book::Tx::new(chain, before.time);
    book.prepare_recovery_executed(
        &mut tx,
        event,
        crate::ledgers::Landing {
            attempt: 2,
            txid: txid_bytes(&bump),
            block: fbx_journal::Block {
                hash: [0xab; 32],
                height: 26_404_100,
            },
            network_fee: fee(45_000),
        },
        crate::ledgers::Gas {
            used: 45_000,
            price: PRICE,
        },
    )
    .expect("the writer takes the recovery preparation with its failed execution");
    assert_eq!(
        tx.records,
        s.records[cut..],
        "the writer writes the preparation, the execution and the ETH house as replay does"
    );
    let book = taken(
        &s.records,
        "the recovery preparation and its failed execution",
    )
    .await;
    assert_eq!(state_of(&book, &withdrawal), State::Ambiguous);
    assert_eq!(held(&book), Some(WITHDRAWN), "the hold stays");
    assert_eq!(
        eth_house(&book),
        wei(FUNDED - fee(45_000)),
        "the ETH house paid the reverted bump's gas once"
    );
    let reverted = killed_by(&bump.id, "ab", 26_404_100);
    s.fail_withdrawal_at(
        &withdrawal,
        2,
        &serde_json::json!([
            {"attempt": 1, "spenders": [reverted.clone()]},
            {"attempt": 2, "spenders": [reverted]},
        ]),
        0,
    );
    let book = taken(&s.records, "the failure naming the execution").await;
    assert_eq!(state_of(&book, &withdrawal), State::Failed);
    assert_eq!(held(&book), None, "the hold came back once");
    assert_eq!(eth_house(&book), wei(FUNDED - fee(45_000)));
    s.reopen(&withdrawal, 2, 1, fee(45_000));
    s.push(
        Some(withdrawal.account()),
        "withdrawal_failure_reversed",
        serde_json::json!({"id": withdrawal.id, "occurrence": 2}),
    );
    s.user_balance(CREDITED - WITHDRAWN, WITHDRAWN);
    s.eth_balance(s.eth);
    let book = taken(&s.records, "the execution reorged and the failure reversed").await;
    assert_eq!(state_of(&book, &withdrawal), State::InFlight);
    assert_eq!(held(&book), Some(WITHDRAWN), "the hold is held again");
    assert_eq!(eth_house(&book), wei(FUNDED));
}

/// The writer's encoding-4 and encoding-5 objects of the state `records` replay to, each with
/// its bytes, as a restore decodes them.
async fn objects_of(records: &[Record]) -> [(&'static str, Vec<u8>, crate::encoding4::Value); 2] {
    let (chain, book) = crate::replay::replay(records, &mut Free)
        .await
        .expect("the journal replays");
    let (_, mut pruned) = crate::replay::replay(records, &mut Free)
        .await
        .expect("the journal replays again");
    pruned.switch_pruned();
    let four = crate::snapshot::encode_4(chain.head(), &book).expect("encoding 4 is written");
    let five = crate::snapshot::encode_5(chain.head(), &pruned).expect("encoding 5 is written");
    [
        (
            "encoding 4",
            four.clone(),
            crate::encoding4::decode(&four).expect("encoding 4 decodes"),
        ),
        (
            "encoding 5",
            five.clone(),
            crate::encoding4::decode_5(&five).expect("encoding 5 decodes"),
        ),
    ]
}

/// The state `book` holds at `head` in `what`'s encoding.
fn state_in(
    what: &str,
    head: fbx_journal::Checkpoint,
    book: &crate::book::Book,
) -> crate::encoding4::Value {
    if what == "encoding 4" {
        crate::encoding4::state(head, book)
    } else {
        crate::encoding4::state_5(head, book)
    }
    .expect("the state encodes")
}

/// Plan 1zzc T15: the writer snapshots an ambiguous withdrawal whose failed execution found it
/// `ambiguous` in encodings 4 and 5, as the new fixed states' bytes; each object restores, and
/// with the execution's reopening replayed after it gives full replay's state, back in
/// `ambiguous`; and a snapshot after the reopening restores too.
#[tokio::test]
async fn a_snapshot_holding_an_ambiguous_execution_restores_before_and_after_its_reopening() {
    let (_, s, withdrawal) = ambiguous_then_executed(false);
    let cut = s.records.len();
    let mut reopened = s.clone();
    reopened.reopen(&withdrawal, 1, 1, fee(45_000));
    let fixed = [
        include_str!("../../../../../check/snapshot_encoding_4_ambiguous.hex"),
        include_str!("../../../../../check/snapshot_encoding_5_ambiguous.hex"),
    ];
    let (head, full) = crate::replay::replay(&reopened.records, &mut Free)
        .await
        .expect("the whole journal");
    let (_, mut full_pruned) = crate::replay::replay(&reopened.records, &mut Free)
        .await
        .expect("the whole journal again");
    full_pruned.switch_pruned();
    for ((what, bytes, object), published) in objects_of(&s.records).await.into_iter().zip(fixed) {
        assert_eq!(
            hex(&bytes),
            published.lines().next().expect("the published bytes"),
            "{what}: the writer's bytes are the new fixed state's"
        );
        let (mut db, _dropped) = super::expiry::journal_db(&reopened.records).await;
        let (at, book) = crate::restore4::restore(&mut db, &object)
            .await
            .expect("the journal database answers")
            .unwrap_or_else(|why| {
                panic!("{what}: the snapshot of the ambiguous execution restores: {why}")
            });
        assert_eq!(
            state_in(what, at, &book),
            object,
            "{what}: the restored state is the snapshot's"
        );
        assert_eq!(state_of(&book, &withdrawal), State::Ambiguous, "{what}");
        let used = reopened.records[..cut]
            .iter()
            .map(|r| r.position.generation())
            .collect();
        let (chain, book) = crate::replay::replay_after(
            fbx_journal::Chain::resume(at, fbx_journal::RecordFormat::Two, None),
            book,
            &reopened.records[cut..],
            &mut Free,
            used,
        )
        .await
        .unwrap_or_else(|e| panic!("{what}: the reopening replays after the restore: {e}"));
        let reference = if what == "encoding 4" {
            &full
        } else {
            &full_pruned
        };
        assert_eq!(
            state_in(what, chain.head(), &book),
            state_in(what, head.head(), reference),
            "{what}: restore then the reopening gives full replay's state"
        );
        assert_eq!(state_of(&book, &withdrawal), State::Ambiguous, "{what}");
    }
    for (what, _, object) in objects_of(&reopened.records).await {
        let (mut db, _dropped) = super::expiry::journal_db(&reopened.records).await;
        let (at, book) = crate::restore4::restore(&mut db, &object)
            .await
            .expect("the journal database answers")
            .unwrap_or_else(|why| {
                panic!("{what}: the snapshot after the reopening restores: {why}")
            });
        assert_eq!(state_in(what, at, &book), object, "{what}");
    }
}

/// Plan 1zzc T11, the exits half: the line checker takes every exit from `ambiguous` the writer
/// takes on Ethereum: a failed execution and its reopening, the two-nonce ending by a failed
/// execution and our cancel then a failure that relates, and a recovery preparation with its
/// failed execution then a failure naming it.
#[tokio::test]
async fn the_checker_takes_every_exit_from_ambiguous_the_writer_takes() {
    let (_, mut executed, withdrawal) = ambiguous_then_executed(false);
    executed.reopen(&withdrawal, 1, 1, fee(45_000));
    let (ended, _, _) = two_nonces_ended(false);
    let (_, mut recovered, withdrawal, bump) = unprepared_bump_reverted();
    let reverted = killed_by(&bump.id, "ab", 26_404_100);
    recovered.fail_withdrawal_at(
        &withdrawal,
        2,
        &serde_json::json!([
            {"attempt": 1, "spenders": [reverted.clone()]},
            {"attempt": 2, "spenders": [reverted]},
        ]),
        0,
    );
    for (what, script) in [
        (
            "a failed execution from ambiguous and its reopening",
            &executed,
        ),
        (
            "two nonces ended by a failed execution and a cancel",
            &ended,
        ),
        (
            "a recovery preparation with its failed execution",
            &recovered,
        ),
    ] {
        both_take(script, what).await;
    }
}

/// Plan 1zzc, Codex round 1 P2-1: the never-prepared bump of `unprepared_bump_reverted` was mined
/// and paid instead: the script before its recovery and the script with its recovery preparation
/// and its final completion with the receipt gas, as an ordinary Ethereum completion carries it.
fn unprepared_bump_paid() -> (Script, Script, Op, Tx) {
    let (before, _, withdrawal, bump) = unprepared_bump_reverted();
    let mut s = before.clone();
    s.prepare(&withdrawal, 2, "bump", &bump);
    s.complete_withdrawal(&withdrawal, 2, &bump.id, 50_000);
    (before, s, withdrawal, bump)
}

/// Plan 1zzc, Codex round 1 P2-1: recovery form (a) on Ethereum. A stray authorized bump of an
/// ambiguous withdrawal paid; its recovery preparation is taken with its final completion
/// carrying the receipt gas, through the writer's call and in replay alike: the hold leaves as
/// paid and the ETH house pays the gas once; the checker takes it; and a recovery completion
/// without its gas is refused as any Ethereum completion without gas is.
#[tokio::test]
async fn a_mined_paid_unprepared_ethereum_send_completes_from_ambiguous_with_its_gas_once() {
    let (before, s, withdrawal, bump) = unprepared_bump_paid();
    let cut = before.records.len();
    let (chain, mut book) = crate::replay::replay(&before.records, &mut Free)
        .await
        .expect("the ambiguous withdrawal with its unprepared bump");
    let Body::Custody(event) = &s.records[cut].body else {
        panic!("the bump's preparation")
    };
    let mut tx = crate::book::Tx::new(chain, before.time);
    book.prepare_recovery_with_gas(
        &mut tx,
        event,
        crate::ledgers::Landing {
            attempt: 2,
            txid: txid_bytes(&bump),
            block: fbx_journal::Block {
                hash: [0x12; 32],
                height: 26_404_002,
            },
            network_fee: fee(50_000),
        },
        crate::ledgers::Gas {
            used: 50_000,
            price: PRICE,
        },
    )
    .expect("the writer takes the recovery preparation with its completion and gas");
    assert_eq!(
        tx.records,
        s.records[cut..],
        "the writer writes the preparation, the completion with its gas and both balances as replay does"
    );
    let book = taken(
        &s.records,
        "the recovery preparation and its completion with gas",
    )
    .await;
    assert_eq!(state_of(&book, &withdrawal), State::Completed);
    assert_eq!(held(&book), None, "the hold leaves as paid");
    assert_eq!(
        eth_house(&book),
        wei(FUNDED - fee(50_000)),
        "the ETH house paid the bump's gas once"
    );
    assert_eq!(
        checker_fails(&s.records),
        Vec::<String>::new(),
        "the checker takes the writer's records"
    );
    let mut gasless = before.clone();
    gasless.prepare(&withdrawal, 2, "bump", &bump);
    gasless.complete_at_bound(&withdrawal, 2, &bump.id, bump.fee);
    gasless.user_balance(CREDITED - WITHDRAWN, 0);
    gasless.eth_balance(FUNDED - bump.fee);
    refused_with(&gasless.records, GAS_NEEDED).await;
}

/// Issue #495 review: the recovery preparation of `script`'s bump, the record at `before`'s end,
/// with a final record at a block height no record can carry (above 2^53 - 1) is refused with
/// nothing taken; then the final record at `block` is taken and the writer writes what replay
/// reads. `execution` picks a failed execution, else a completion with its gas.
async fn an_unencodable_recovery_final_is_refused(
    before: &Script,
    script: &Script,
    bump: &Tx,
    used: u128,
    block: fbx_journal::Block,
    execution: bool,
) {
    let cut = before.records.len();
    let (chain, mut book) = crate::replay::replay(&before.records, &mut Free)
        .await
        .expect("the ambiguous withdrawal with its unprepared bump");
    let Body::Custody(event) = &script.records[cut].body else {
        panic!("the bump's preparation")
    };
    let unchanged = crate::encoding4::state(chain.head(), &book).expect("the state encodes");
    let gas = crate::ledgers::Gas { used, price: PRICE };
    let landing = |block| crate::ledgers::Landing {
        attempt: 2,
        txid: txid_bytes(bump),
        block,
        network_fee: fee(used),
    };
    let recover = |book: &mut crate::book::Book, tx: &mut crate::book::Tx, block| {
        if execution {
            book.prepare_recovery_executed(tx, event, landing(block), gas)
        } else {
            book.prepare_recovery_with_gas(tx, event, landing(block), gas)
        }
    };
    let mut tx = crate::book::Tx::new(chain.clone(), before.time);
    let refused = recover(
        &mut book,
        &mut tx,
        fbx_journal::Block {
            hash: block.hash,
            height: 1 << 53,
        },
    )
    .expect_err("a final record at a height past 2^53 - 1");
    assert!(
        refused.is_refused()
            && refused
                .to_string()
                .contains("a number a JSON reader may not read exactly"),
        "{refused}"
    );
    assert_eq!(
        crate::encoding4::state(chain.head(), &book).expect("the state encodes"),
        unchanged,
        "the refusal moves nothing"
    );
    let mut tx = crate::book::Tx::new(chain, before.time);
    recover(&mut book, &mut tx, block).expect("the right final record is then taken");
    assert_eq!(
        tx.records,
        script.records[cut..],
        "the writer writes what replay reads"
    );
}

/// Issue #495 review: a recovery completion with its gas at a height no record can carry is
/// refused with nothing taken, and the right completion is then taken.
#[tokio::test]
async fn a_recovery_completion_with_gas_no_record_can_carry_is_refused_and_moves_nothing() {
    let (before, script, _, bump) = unprepared_bump_paid();
    an_unencodable_recovery_final_is_refused(
        &before,
        &script,
        &bump,
        50_000,
        fbx_journal::Block {
            hash: [0x12; 32],
            height: 26_404_002,
        },
        false,
    )
    .await;
}

/// Issue #495 review: a recovery's failed execution at a height no record can carry is refused
/// with nothing taken, and the right failed execution is then taken.
#[tokio::test]
async fn a_recovery_execution_no_record_can_carry_is_refused_and_moves_nothing() {
    let (before, script, _, bump) = unprepared_bump_reverted();
    an_unencodable_recovery_final_is_refused(
        &before,
        &script,
        &bump,
        45_000,
        fbx_journal::Block {
            hash: [0xab; 32],
            height: 26_404_100,
        },
        true,
    )
    .await;
}

/// Plan 1zzc, Codex round 1 P2-2: an ambiguous withdrawal with two live nonces: its send at
/// nonce 0 reverted and was reorged (nonce 0 live again), a second send at nonce 1, and a bump at
/// nonce 0 authorized but never prepared; a stranger's failure makes it ambiguous. The script
/// before the bump's recovery, then with its recovery preparation and failed execution, and the
/// withdrawal, the bump and our cancel at nonce 1.
fn two_nonces_unprepared_reverted() -> (Script, Script, Op, Tx, Tx) {
    let mut s = Script::credited();
    let withdrawal = s.withdrawal(1, WITHDRAWN);
    let first = withdraw_tx(0, WITHDRAWN);
    s.send_with(&withdrawal, 1, "send", 0, &first);
    s.execution(&withdrawal, 1, &first.id, 45_000);
    s.send_with(&withdrawal, 2, "send", 1, &withdraw_tx(1, WITHDRAWN));
    s.reopen(&withdrawal, 1, 1, fee(45_000));
    s.authorize(&withdrawal, 3, "bump", OWNER_WALLET, 0);
    s.fail_ambiguous(&withdrawal, &[1, 2, 3]);
    let before = s.clone();
    let bump = eth_tx(
        HOUSE_KEY,
        0,
        TETHER,
        0,
        &erc20_transfer(OWNER_WALLET, WITHDRAWN),
        65_000,
    );
    s.prepare(&withdrawal, 3, "bump", &bump);
    s.execution(&withdrawal, 3, &bump.id, 45_000);
    let stop = cancel_tx(HOUSE_KEY, 1, HOUSE);
    (before, s, withdrawal, bump, stop)
}

/// Plan 1zzc, Codex round 1 P2-2: with two live nonces, the never-prepared bump at nonce 0 was
/// mined and reverted. Recovery form (b) records its preparation and failed execution as a
/// prepared attempt's failed execution would be recorded: it kills nonce 0 only and the
/// withdrawal stays ambiguous with its hold. Our cancel at nonce 1 is final; a failure that omits
/// nonce 0's killer is refused, and the one naming the execution for nonce 0 and the cancel for
/// nonce 1 returns the hold. The execution's reopening is taken and `failure_reversed` holds the
/// withdrawal again. The writer's call, replay and the checker agree.
#[tokio::test]
async fn two_live_nonces_end_by_a_recovered_reverted_send_and_a_cancel_then_a_failure_that_relates()
{
    let (before, mut s, withdrawal, bump, stop) = two_nonces_unprepared_reverted();
    let cut = before.records.len();
    let (chain, mut book) = crate::replay::replay(&before.records, &mut Free)
        .await
        .expect("two live nonces, ambiguous, with an unprepared bump");
    let Body::Custody(event) = &s.records[cut].body else {
        panic!("the bump's preparation")
    };
    let mut tx = crate::book::Tx::new(chain, before.time);
    book.prepare_recovery_executed(
        &mut tx,
        event,
        crate::ledgers::Landing {
            attempt: 3,
            txid: txid_bytes(&bump),
            block: fbx_journal::Block {
                hash: [0xab; 32],
                height: 26_404_100,
            },
            network_fee: fee(45_000),
        },
        crate::ledgers::Gas {
            used: 45_000,
            price: PRICE,
        },
    )
    .expect("the writer takes form (b) with another nonce live");
    assert_eq!(
        tx.records,
        s.records[cut..],
        "the writer writes what replay writes"
    );
    let book = taken(&s.records, "form (b) at nonce 0 with nonce 1 live").await;
    assert_eq!(
        state_of(&book, &withdrawal),
        State::Ambiguous,
        "nonce 1 is still live, so the withdrawal stays ambiguous"
    );
    assert_eq!(
        held(&book),
        Some(WITHDRAWN),
        "form (b) refunds nothing on its own"
    );
    s.authorize(&withdrawal, 4, "cancel", HOUSE, 1);
    s.prepare(&withdrawal, 4, "cancel", &stop);
    let reverted = killed_by(&bump.id, "ab", 26_404_100);
    let mut omits = s.clone();
    omits.fail_withdrawal_at(
        &withdrawal,
        2,
        &serde_json::json!([{"attempt": 2, "spenders": [spender(&stop.id, Some(21_000))]}]),
        fee(21_000),
    );
    both_refuse(&omits, KILLED, CHECKER_KILLED).await;
    s.fail_withdrawal_at(
        &withdrawal,
        2,
        &serde_json::json!([
            {"attempt": 1, "spenders": [reverted.clone()]},
            {"attempt": 2, "spenders": [spender(&stop.id, Some(21_000))]},
            {"attempt": 3, "spenders": [reverted]},
        ]),
        fee(21_000),
    );
    let book = taken(
        &s.records,
        "the failure naming the execution and the cancel",
    )
    .await;
    assert_eq!(state_of(&book, &withdrawal), State::Failed);
    assert_eq!(held(&book), None, "the hold came back once");
    assert_eq!(
        eth_house(&book),
        wei(FUNDED - fee(45_000) - fee(21_000)),
        "the ETH house paid the reverted bump's and the cancel's gas, each once"
    );
    s.reopen(&withdrawal, 3, 1, fee(45_000));
    s.push(
        Some(withdrawal.account()),
        "withdrawal_failure_reversed",
        serde_json::json!({"id": withdrawal.id, "occurrence": 2}),
    );
    s.user_balance(CREDITED - WITHDRAWN, WITHDRAWN);
    s.eth = s.eth.checked_add(fee(21_000)).expect("in range");
    s.eth_balance(s.eth);
    both_take(&s, "the execution reorged and the failure reversed").await;
    let book = taken(&s.records, "the failure reversed").await;
    assert_eq!(state_of(&book, &withdrawal), State::InFlight);
    assert_eq!(held(&book), Some(WITHDRAWN), "the hold is held again");
    assert_eq!(eth_house(&book), wei(FUNDED));
}

/// Plan 1zzc section 15, PR E review round 1 (Codex P2, issue #495): a recovery call of
/// `unprepared_bump_paid`'s bump through the writer's entry for custody calls, after every record,
/// that its final outcome's check refuses for `why`, moves nothing: the state after it encodes as
/// the state before it. What the refused call put in its own transaction is the caller's to drop,
/// as the writer's custody call drops it.
async fn a_refused_recovery_moves_nothing(then: crate::book::RecoveryFinal, why: &str) {
    let (before, s, _, _) = unprepared_bump_paid();
    let cut = before.records.len();
    let (chain, mut book) = crate::replay::replay(&before.records, &mut Free)
        .await
        .expect("the ambiguous withdrawal with its unprepared bump");
    let Body::Custody(event) = &s.records[cut].body else {
        panic!("the bump's preparation")
    };
    let unchanged = crate::encoding4::state(chain.head(), &book).expect("the state encodes");
    let later = UtcMicros::new(before.time.get().checked_add(1).expect("in range"));
    let mut tx = crate::book::Tx::new(chain.clone(), later);
    let refused = book
        .recover(&mut tx, event, then)
        .expect_err("a recovery its final outcome's check refuses");
    assert!(
        refused.is_refused() && refused.to_string().contains(why),
        "{refused}"
    );
    assert_eq!(
        crate::encoding4::state(chain.head(), &book).expect("the state encodes"),
        unchanged,
        "the refusal moves nothing"
    );
}

fn paid_bump_landing(txid: [u8; 32], used: u128) -> crate::ledgers::Landing {
    crate::ledgers::Landing {
        attempt: 2,
        txid,
        block: fbx_journal::Block {
            hash: [0x12; 32],
            height: 26_404_002,
        },
        network_fee: fee(used),
    }
}

/// Plan 1zzc section 15, PR E round 1: a `recovered` call on Ethereum without gas is refused and
/// moves nothing.
#[tokio::test]
async fn a_recovery_without_gas_on_ethereum_is_refused_and_moves_nothing() {
    let (_, _, _, bump) = unprepared_bump_paid();
    a_refused_recovery_moves_nothing(
        crate::book::RecoveryFinal::Completion(paid_bump_landing(txid_bytes(&bump), 50_000), None),
        GAS_NEEDED,
    )
    .await;
}

/// Plan 1zzc section 15, PR E round 1: a `recovered` call with gas above the bump's gas limit is
/// refused and moves nothing.
#[tokio::test]
async fn a_recovery_with_gas_above_its_terms_is_refused_and_moves_nothing() {
    let (_, _, _, bump) = unprepared_bump_paid();
    a_refused_recovery_moves_nothing(
        crate::book::RecoveryFinal::Completion(
            paid_bump_landing(txid_bytes(&bump), 70_000),
            Some(crate::ledgers::Gas {
                used: 70_000,
                price: PRICE,
            }),
        ),
        "gas used above the attempt's gas limit",
    )
    .await;
}

/// Plan 1zzc section 15, PR E round 1: a `recovered` call whose landing names another txid than
/// the bump's is refused and moves nothing.
#[tokio::test]
async fn a_recovery_whose_landing_is_another_txid_is_refused_and_moves_nothing() {
    a_refused_recovery_moves_nothing(
        crate::book::RecoveryFinal::Completion(
            paid_bump_landing([0x11; 32], 50_000),
            Some(crate::ledgers::Gas {
                used: 50_000,
                price: PRICE,
            }),
        ),
        "a txid other than the attempt's",
    )
    .await;
}
