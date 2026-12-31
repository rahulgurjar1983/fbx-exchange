use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use ed25519_dalek::{Signer, SigningKey};
use fbx_core::AccountId;
use fbx_journal::{
    AdjustReason, Asset, AttemptKind, Block, Body, BroadcastResult, Chain, Checkpoint, Custody,
    CustodyEvent, Feed, Generation, Identity, Ledger, OperatorKey, OperatorSignature, PilotEvent,
    PilotKind, Position, Rail, RailHeight, Record, RecordFormat, RecordHash, Segment, SegmentKey,
    Stop, UtcMicros, ledger_of, walk,
};

use super::{FORMAT, Value, decode, encode_state, parts, snapshot, state};
use crate::book::{Book, Tx};
use crate::ledgers::ChainReading;
use crate::replay::{Pace, replay, replay_after};
use crate::writer::Request;

/// Reads JSON text into a [`Value`], keeping integers past 2^64 exact, as the oracle's Python
/// does.
fn json(text: &str) -> Value {
    let mut rest = text;
    let v = parse(&mut rest);
    assert!(rest.trim().is_empty(), "trailing text after the JSON value");
    v
}

fn expect(rest: &mut &str, c: char) {
    *rest = rest.trim_start();
    *rest = rest
        .strip_prefix(c)
        .unwrap_or_else(|| panic!("JSON: expected {c}"));
}

fn hex4(chars: &mut std::str::Chars<'_>) -> u32 {
    let hex: String = chars.by_ref().take(4).collect();
    u32::from_str_radix(&hex, 16).expect("a code unit")
}

fn string(rest: &mut &str) -> String {
    expect(rest, '"');
    let mut chars = rest.chars();
    let mut out = String::new();
    loop {
        match chars.next().expect("JSON: an unterminated string") {
            '"' => break,
            '\\' => match chars.next().expect("JSON: an escape") {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'u' => {
                    let mut code = hex4(&mut chars);
                    if (0xd800..0xdc00).contains(&code) {
                        assert_eq!(chars.next(), Some('\\'), "a surrogate pair");
                        assert_eq!(chars.next(), Some('u'), "a surrogate pair");
                        let low = hex4(&mut chars);
                        let high = code.checked_sub(0xd800).expect("a high surrogate");
                        let low = low.checked_sub(0xdc00).expect("a low surrogate");
                        code = 0x10000_u32
                            .checked_add(high.checked_shl(10).expect("shifted"))
                            .and_then(|c| c.checked_add(low))
                            .expect("a scalar value");
                    }
                    out.push(char::from_u32(code).expect("a scalar value"));
                }
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
    *rest = chars.as_str();
    out
}

fn items_until(rest: &mut &str, close: char, mut item: impl FnMut(&mut &str)) {
    *rest = rest.trim_start();
    if let Some(after) = rest.strip_prefix(close) {
        *rest = after;
        return;
    }
    loop {
        item(rest);
        *rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix(close) {
            *rest = after;
            return;
        }
        expect(rest, ',');
    }
}

fn parse(rest: &mut &str) -> Value {
    *rest = rest.trim_start();
    if let Some(after) = rest.strip_prefix('{') {
        *rest = after;
        let mut map = BTreeMap::new();
        items_until(rest, '}', |r| {
            let key = string(r);
            expect(r, ':');
            map.insert(key, parse(r));
        });
        return Value::Map(map);
    }
    if let Some(after) = rest.strip_prefix('[') {
        *rest = after;
        let mut items = Vec::new();
        items_until(rest, ']', |r| items.push(parse(r)));
        return Value::Array(items);
    }
    if rest.starts_with('"') {
        return Value::Text(string(rest));
    }
    for (word, v) in [
        ("true", Value::Bool(true)),
        ("false", Value::Bool(false)),
        ("null", Value::Null),
    ] {
        if let Some(after) = rest.strip_prefix(word) {
            *rest = after;
            return v;
        }
    }
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || "-+.eE".contains(c)))
        .unwrap_or(rest.len());
    let (number, after) = rest.split_at(end);
    *rest = after;
    number
        .parse::<i128>()
        .map_or_else(|_| Value::Other(number.to_owned()), Value::Int)
}

fn field<'a>(v: &'a Value, key: &str) -> &'a Value {
    let Value::Map(map) = v else {
        panic!("not a map")
    };
    map.get(key).unwrap_or_else(|| panic!("no {key}"))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        write!(s, "{b:02x}").expect("writing to a String cannot fail");
        s
    })
}

/// Every case `check/snapshot_encoding_4_selftest.py --dump` writes: each planted state with the
/// fragment its refusal names, and each valid state with the oracle's bytes.
fn oracle_cases() -> Vec<Value> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = std::env::temp_dir().join(format!(
        "fbx-encoding4-cases-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&out).expect("a scratch directory");
    let run = Command::new("python3")
        .arg("-I")
        .arg(root.join("check/snapshot_encoding_4_selftest.py"))
        .arg("--dump")
        .arg(&out)
        .output()
        .expect("python3 is required to run the oracle");
    assert!(
        run.status.success(),
        "the oracle's dump failed: {}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let text = std::fs::read_to_string(out.join("cases.json")).expect("the cases");
    std::fs::remove_dir_all(&out).expect("the scratch directory goes");
    let Value::Array(cases) = json(&text) else {
        panic!("the cases are not an array")
    };
    assert!(cases.len() > 150, "the oracle wrote {} cases", cases.len());
    cases
}

fn rail_plant(rails: &str, fragment: &str) {
    let mut state = json(include_str!(
        "../../../../check/snapshot_encoding_4_state.json"
    ));
    let Value::Map(ref mut map) = state else {
        panic!("snapshot map")
    };
    map.insert("rails".to_owned(), json(rails));
    let error = encode_state(&state).expect_err("plant must be refused");
    assert!(
        error.contains(fragment),
        "{error:?} does not contain {fragment:?}"
    );
}

#[test]
fn snapshot_refuses_a_house_address_whose_asset_is_not_its_rails() {
    let mut state = json(include_str!(
        "../../../../check/snapshot_encoding_4_state.json"
    ));
    let houses = array_mut(map_mut(map_mut(&mut state, "custody"), "house_addresses"));
    array_mut(&mut houses[0])[2] = Value::Text("ETH".to_owned());
    let error = encode_state(&state).expect_err("a house address with another asset");
    assert!(
        error.contains("house addresses: asset differs from rail"),
        "{error}"
    );
}

#[test]
fn mixed_mainnet_and_test_rails_are_refused() {
    let mut state = json(include_str!(
        "../../../../check/snapshot_encoding_4_state.json"
    ));
    let Value::Map(ref mut map) = state else {
        panic!("snapshot map")
    };
    let Some(Value::Array(rails)) = map.get_mut("rails") else {
        panic!("rails")
    };
    rails.insert(
        0,
        json(r#"{"rail":"BTC/bitcoin","minimum":10000,"token":null}"#),
    );
    let error = encode_state(&state).expect_err("mixed rails must be refused");
    assert!(
        error.contains("mainnet and test rails cannot be mixed"),
        "{error}"
    );
}

#[test]
fn mainnet_tether_contract_is_pinned() {
    rail_plant(
        r#"[{"rail":"USDT/ethereum","minimum":1000000,"token":"0x1111111111111111111111111111111111111111"}]"#,
        "Tether's pinned contract",
    );
}

#[test]
fn mainnet_rails_require_pilot_state() {
    rail_plant(
        r#"[{"rail":"BTC/bitcoin","minimum":10000,"token":null}]"#,
        "pilot: present exactly for mainnet rails",
    );
}

fn fixture_bytes(state: &str, expected: &str) {
    let value = json(state);
    let bytes = super::snapshot(&value, super::FORMAT).expect("fixture encodes");
    assert_eq!(hex(&bytes), expected.lines().next().expect("fixture hex"));
}

#[test]
fn mainnet_snapshot_matches_published_bytes() {
    fixture_bytes(
        include_str!("../../../../check/snapshot_encoding_4_mainnet_state.json"),
        include_str!("../../../../check/snapshot_encoding_4_mainnet.hex"),
    );
}

#[test]
fn edge_snapshot_matches_published_bytes() {
    fixture_bytes(
        include_str!("../../../../check/snapshot_encoding_4_mainnet_edge_state.json"),
        include_str!("../../../../check/snapshot_encoding_4_mainnet_edge.hex"),
    );
}

#[test]
fn mainnet_snapshot_rejects_malformed_pilot_fields() {
    let original = json(include_str!(
        "../../../../check/snapshot_encoding_4_mainnet_state.json"
    ));
    let mut missing = original.clone();
    let Value::Map(root) = &mut missing else {
        panic!("root")
    };
    let Some(Value::Map(pilot)) = root.get_mut("pilot") else {
        panic!("pilot")
    };
    let Some(Value::Array(wallets)) = pilot.get_mut("owner_wallets") else {
        panic!("wallets")
    };
    let Value::Array(wallet) = &mut wallets[0] else {
        panic!("wallet")
    };
    let Value::Map(wallet) = &mut wallet[2] else {
        panic!("wallet map")
    };
    wallet.remove("state");
    super::snapshot(&missing, super::FORMAT).expect_err("missing wallet field");
    let mut duplicate = original.clone();
    let Value::Map(root) = &mut duplicate else {
        panic!("root")
    };
    let Some(Value::Map(pilot)) = root.get_mut("pilot") else {
        panic!("pilot")
    };
    let Some(Value::Array(auth)) = pilot.get_mut("authorizations") else {
        panic!("authorizations")
    };
    auth.push(auth[0].clone());
    super::snapshot(&duplicate, super::FORMAT).expect_err("duplicate authorization");
    super::origin(&json(r#"["zzzzzzzzzzzzzzzzzzzz","aaaaaaaaaaaaaaaaaaaa"]"#))
        .expect_err("unsorted origin");
}

/// Plan 1zs section 4, slice 15 part 2a: every pilot-rules journal's limits carry `deposit_day`,
/// so a `pilot` map with spec 1m's 50,000 pins and no `deposit_day` is refused, as both oracles
/// refuse the same state.
#[test]
fn a_snapshot_with_spec_1ms_pins_and_no_deposit_day_is_refused() {
    mainnet_cases(&["pins with an empty deposit_day"]);
}

#[test]
fn test_snapshot_keeps_its_existing_bytes() {
    fixture_bytes(
        include_str!("../../../../check/snapshot_encoding_4_state.json"),
        include_str!("../../../../check/snapshot_encoding_4.hex"),
    );
}

fn mainnet_cases(names: &[&str]) {
    let cases = oracle_cases();
    for name in names {
        let case = cases
            .iter()
            .find(|c| field(c, "name") == &Value::Text(format!("mainnet {name}")))
            .expect("oracle case");
        let state = field(case, "state");
        if field(case, "taken") == &Value::Bool(true) {
            let bytes = encode_state(state).expect("oracle accepts state");
            assert_eq!(decode(&bytes).expect("round trip"), *state);
        } else {
            let error = encode_state(state).expect_err("oracle refuses state");
            let Value::Text(fragment) = field(case, "fragment") else {
                panic!("fragment")
            };
            assert!(error.contains(fragment), "{name}: {error}");
        }
    }
}

fn map_mut<'a>(value: &'a mut Value, key: &str) -> &'a mut Value {
    let Value::Map(map) = value else {
        panic!("map")
    };
    map.get_mut(key).expect("field")
}

fn array_mut(value: &mut Value) -> &mut Vec<Value> {
    let Value::Array(array) = value else {
        panic!("array")
    };
    array
}

fn early_mainnet() -> Value {
    oracle_cases()
        .into_iter()
        .find(|c| field(c, "name") == &Value::Text("mainnet early fixture".to_owned()))
        .map(|c| field(&c, "state").clone())
        .expect("fixture")
}

#[test]
fn snapshot_refuses_inconsistent_inventory_and_enrolment() {
    mainnet_cases(&["missing wallet field", "wallet address"]);
    let mut state = early_mainnet();
    array_mut(map_mut(map_mut(&mut state, "pilot"), "enrolled")).clear();
    assert!(
        encode_state(&state)
            .expect_err("unenrolled")
            .contains("acting account is not enrolled")
    );
    let mut state = early_mainnet();
    let wallets = array_mut(map_mut(map_mut(&mut state, "pilot"), "owner_wallets"));
    let wallet = &mut array_mut(&mut wallets[0])[2];
    *map_mut(wallet, "active_at") = Value::Int(0);
    assert!(
        encode_state(&state)
            .expect_err("activation delay")
            .contains("activation delay under 24 hours")
    );
}

#[test]
fn snapshot_refuses_invalid_authorizations_and_fences() {
    mainnet_cases(&["authorization above highest"]);
}

#[test]
fn snapshot_checks_resolution_liveness_and_accounting() {
    mainnet_cases(&[
        "resolution end order",
        "not-paid resolution",
        "ended resolution",
        "repeated resolution",
        "broadcast wrong newest",
        "unprepared attempt failure",
        "disposition null origin",
        "disposition false verdict",
    ]);
}

#[test]
fn snapshot_accepts_unprepared_authorization_and_null_origin() {
    mainnet_cases(&[
        "early fixture",
        "extended fixture",
        "edge fixture",
        "null origin",
        "gapped prepared attempts",
    ]);
}

#[test]
fn the_rust_encoder_refuses_every_state_the_oracle_refuses_for_the_same_reason() {
    let mut refused = 0;
    for case in oracle_cases() {
        if field(&case, "taken") != &Value::Bool(false) {
            continue;
        }
        let Value::Text(name) = field(&case, "name") else {
            panic!("a case has no name")
        };
        match encode_state(field(&case, "state")) {
            Ok(_) => panic!("the Rust encoder took a state with {name}"),
            Err(why) => {
                if let Value::Text(fragment) = field(&case, "fragment") {
                    assert!(
                        why.contains(fragment.as_str()),
                        "a state with {name} was refused for {why:?}, not {fragment:?}"
                    );
                }
            }
        }
        refused += 1;
    }
    assert!(refused > 150, "only {refused} refused cases");
}

#[test]
fn the_rust_encoder_makes_the_oracles_bytes_for_every_valid_state_and_reads_them_back() {
    let published = include_str!("../../../../check/snapshot_encoding_4.hex");
    let mut taken = 0;
    for case in oracle_cases() {
        if field(&case, "taken") != &Value::Bool(true) {
            continue;
        }
        let (Value::Text(name), Value::Text(want)) = (field(&case, "name"), field(&case, "hex"))
        else {
            panic!("a taken case has no name or bytes")
        };
        let given = field(&case, "state");
        let bytes = encode_state(given).unwrap_or_else(|e| panic!("{name}: refused: {e}"));
        assert_eq!(
            &hex(&bytes),
            want,
            "{name}: the bytes differ from the oracle's"
        );
        if name == "the fixed state" {
            assert_eq!(
                published.lines().next(),
                Some(want.as_str()),
                "the committed snapshot_encoding_4.hex"
            );
        }
        assert_eq!(
            &decode(&bytes).unwrap_or_else(|e| panic!("{name}: decode: {e}")),
            given,
            "{name}: the decoder reads the bytes back to the state"
        );
        taken += 1;
    }
    assert!(taken > 10, "only {taken} taken cases");
}

#[test]
fn the_decoder_refuses_bytes_that_are_not_the_canonical_encoding_of_what_they_hold() {
    let fixed = include_str!("../../../../check/snapshot_encoding_4.hex");
    let hex = fixed.lines().next().expect("the bytes");
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
        .collect();
    assert!(decode(&bytes).is_ok(), "the fixed bytes decode");
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(decode(&longer).is_err(), "a trailing byte");
    let format_at = bytes
        .windows(7)
        .position(|w| w == b"\x66format")
        .expect("the format key")
        + 7;
    let mut wide = bytes[..format_at].to_vec();
    wide.extend_from_slice(&[0x18, 0x04]);
    wide.extend_from_slice(&bytes[format_at + 1..]);
    let err = decode(&wide).expect_err("4 in two bytes");
    assert!(err.contains("canonical"), "{err}");
}

const A: AccountId = AccountId::new(1);
const T0: u64 = 1_793_836_800_000_000;
const BTC_RAIL: &str = "BTC/bitcoin-regtest";
const ADDRESS_A: &str = "bcrt1qdepositaddressforaccountaaaaaaaaaa";

/// A format-2 book driven through the writer's own calls, and its chain.
struct Driven {
    book: Book,
    chain: Chain,
}

impl Driven {
    fn launch() -> Self {
        Self::launch_with([
            OperatorKey::from_bytes([1; 32]),
            OperatorKey::from_bytes([3; 32]),
        ])
    }

    fn launch_with(operators: [OperatorKey; 2]) -> Self {
        let terms = Custody::new(
            vec![Rail {
                id: BTC_RAIL.to_owned(),
                minimum: 10_000,
                token: None,
            }],
            operators,
        )
        .expect("custody terms");
        let (mut chain, launch) = Chain::launch_format_2(
            Generation::new(0x5f0c_2b9e_7a1d_4c3b_8e6f_0a9d_2c7b_1e45),
            UtcMicros::new(T0),
            2,
            terms.clone(),
        )
        .expect("a launch");
        chain
            .append(UtcMicros::new(T0), None, Body::BookListed)
            .expect("the listing");
        let mut book = Book::new();
        book.start_custody(terms, true, launch.position)
            .expect("custody starts");
        book.launched(UtcMicros::new(T0));
        Self { book, chain }
    }

    fn step<T>(&mut self, call: impl FnOnce(&mut Book, &mut Tx) -> T) -> T {
        let mut tx = Tx::new(self.chain.clone(), UtcMicros::new(T0 + 1_000));
        let out = call(&mut self.book, &mut tx);
        self.chain = tx.chain;
        out
    }
}

/// A format-2 book with an account, an address, a credit, a withdrawal with an attempt, a
/// cursor and a reconciliation showing a shortage of 1.
fn driven() -> Driven {
    let mut d = Driven::launch();
    d.step(|b, tx| b.request(tx, Request::OpenAccount(A), None))
        .expect("an account");
    d.step(|b, tx| b.address(tx, A, BTC_RAIL, ADDRESS_A))
        .expect("an address");
    let arrived = Identity {
        amount: 100_000_u128.into(),
        k: 0,
        network: "bitcoin-regtest".to_owned(),
        to: ADDRESS_A.to_owned(),
        token: None,
        txid: [7; 32],
    };
    let at = Block {
        hash: [9; 32],
        height: 201,
    };
    d.step(|b, tx| b.credit(tx, BTC_RAIL, arrived, at))
        .expect("a credit");
    let id = d
        .step(|b, tx| {
            b.request_withdrawal(
                tx,
                A,
                BTC_RAIL,
                "bcrt1qtesterwithdrawaladdressxxxxxxxxxxx",
                30_000,
                1,
            )
        })
        .expect("a request")
        .seq();
    d.step(|b, tx| {
        b.prepare(
            tx,
            &CustodyEvent::WithdrawalPrepared {
                id,
                attempt: 1,
                kind: AttemptKind::Send,
                change: Some(1),
                expiry: None,
                network_fee: 1_410,
                tx: vec![2; 40],
                txid: [4; 32],
            },
        )
    })
    .expect("an attempt");
    d.step(|b, tx| b.cursor(tx, BTC_RAIL, Feed::Deposits, at))
        .expect("a cursor");
    let head = d.chain.head().position;
    let cut = d.book.cut(fbx_journal::Asset::Btc, head).expect("a cut");
    d.step(|b, tx| {
        b.reconcile(
            tx,
            fbx_journal::Asset::Btc,
            cut.at,
            ChainReading {
                heights: vec![RailHeight {
                    block: at,
                    rail: BTC_RAIL.to_owned(),
                }],
                holdings: 99_999,
                final_unjournaled_in: Vec::new(),
                final_unjournaled_out: Vec::new(),
                foreign: Vec::new(),
            },
        )
    })
    .expect("a shortage of 1");
    d
}

#[test]
fn a_format_2_books_state_encodes_and_reads_back() {
    let d = driven();
    let written = state(d.chain.head(), &d.book).expect("the state");
    let bytes = encode_state(&written).expect("the writer's state is one the schema takes");
    assert_eq!(decode(&bytes), Ok(written.clone()));
    let custody = field(&written, "custody");
    assert_eq!(
        field(custody, "paused"),
        &Value::Array(vec![Value::Text("BTC".to_owned())])
    );
    assert_eq!(
        field(field(&written, "position"), "seq"),
        &Value::Int(i128::from(d.chain.head().position.seq()))
    );
    let Value::Array(withdrawals) = field(custody, "withdrawals") else {
        panic!("withdrawals")
    };
    let Value::Array(entry) = &withdrawals[0] else {
        panic!("a pair")
    };
    assert_eq!(
        field(&entry[1], "state"),
        &Value::Text("sending".to_owned())
    );
    let Value::Array(cursors) = field(custody, "cursors") else {
        panic!("cursors")
    };
    assert_eq!(cursors.len(), 1);
    assert_eq!(field(&written, "rule_version"), &Value::Int(2));
    assert_eq!(
        field(field(&written, "terms"), "rule_version"),
        &Value::Int(2)
    );
}

#[test]
fn a_book_holding_past_2_64_micro_usdt_snapshots_and_reads_back() {
    const USDT_RAIL: &str = "USDT/ethereum-anvil";
    const USDT_ADDRESS: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
    let terms = Custody::new(
        vec![Rail {
            id: USDT_RAIL.to_owned(),
            minimum: 1_000_000,
            token: Some("0x5FbDB2315678afecb367f032d93F642f64180aa3".to_owned()),
        }],
        [
            OperatorKey::from_bytes([1; 32]),
            OperatorKey::from_bytes([3; 32]),
        ],
    )
    .expect("custody terms");
    let (mut chain, launch) = Chain::launch_format_2(
        Generation::new(0x5f0c_2b9e_7a1d_4c3b_8e6f_0a9d_2c7b_1e45),
        UtcMicros::new(T0),
        2,
        terms.clone(),
    )
    .expect("a launch");
    chain
        .append(UtcMicros::new(T0), None, Body::BookListed)
        .expect("the listing");
    let mut book = Book::new();
    book.start_custody(terms, true, launch.position)
        .expect("custody starts");
    let mut d = Driven { book, chain };
    d.step(|b, tx| b.request(tx, Request::OpenAccount(A), None))
        .expect("an account");
    d.step(|b, tx| b.address(tx, A, USDT_RAIL, USDT_ADDRESS))
        .expect("an address");
    for txid in 1..=19_u8 {
        let arrived = Identity {
            amount: 1_000_000_000_000_000_000_u128.into(),
            k: 0,
            network: "ethereum-anvil".to_owned(),
            to: USDT_ADDRESS.to_owned(),
            token: Some("0x5FbDB2315678afecb367f032d93F642f64180aa3".to_owned()),
            txid: [txid; 32],
        };
        let at = Block {
            hash: [txid; 32],
            height: u64::from(txid),
        };
        d.step(|b, tx| b.credit(tx, USDT_RAIL, arrived, at))
            .expect("a credit at the ceiling");
    }
    let written = state(d.chain.head(), &d.book).expect("a state past 2^64 micro-USDT");
    let bytes = encode_state(&written).expect("encoding 4 holds amounts to 2^126");
    assert_eq!(decode(&bytes), Ok(written.clone()));
    let Value::Array(accounts) = field(field(field(&written, "book"), "engine"), "accounts") else {
        panic!("accounts")
    };
    let Value::Array(entry) = &accounts[0] else {
        panic!("a pair")
    };
    assert_eq!(
        field(field(&entry[1], "funds"), "usdt_available"),
        &Value::Int(19_000_000_000_000_000_000)
    );
}

fn operator_keys() -> [SigningKey; 2] {
    let mut keys = [
        SigningKey::from_bytes(&[5; 32]),
        SigningKey::from_bytes(&[6; 32]),
    ];
    keys.sort_by_key(|k| k.verifying_key().to_bytes());
    keys
}

/// A `house_adjusted` of +5 BTC both operators signed.
fn gain() -> CustodyEvent {
    let blank = OperatorSignature {
        operator: OperatorKey::from_bytes([0; 32]),
        signature: [0; 64],
    };
    let unsigned = CustodyEvent::HouseAdjusted {
        asset: fbx_journal::Asset::Btc,
        amount: 5,
        reason: AdjustReason::Gain,
        nonce: 1,
        evidence: "a test gain".to_owned(),
        operators: [blank; 2],
    };
    let message = unsigned.signed_message().expect("a house_adjusted");
    let operators = operator_keys().map(|k| OperatorSignature {
        operator: OperatorKey::from_bytes(k.verifying_key().to_bytes()),
        signature: k.sign(&message).to_bytes(),
    });
    CustodyEvent::HouseAdjusted {
        asset: fbx_journal::Asset::Btc,
        amount: 5,
        reason: AdjustReason::Gain,
        nonce: 1,
        evidence: "a test gain".to_owned(),
        operators,
    }
}

/// A book with a withdrawal broadcast twice, a reconciliation, a gain after it, and a seal and
/// its outcome; with the outcome's position.
fn adjusted_and_settled() -> (Driven, fbx_journal::Position) {
    let [a, b] = operator_keys().map(|k| OperatorKey::from_bytes(k.verifying_key().to_bytes()));
    let mut d = Driven::launch_with([a, b]);
    d.step(|b, tx| b.request(tx, Request::OpenAccount(A), None))
        .expect("an account");
    d.step(|b, tx| b.address(tx, A, BTC_RAIL, ADDRESS_A))
        .expect("an address");
    let at = Block {
        hash: [9; 32],
        height: 201,
    };
    let arrived = Identity {
        amount: 100_000_u128.into(),
        k: 0,
        network: "bitcoin-regtest".to_owned(),
        to: ADDRESS_A.to_owned(),
        token: None,
        txid: [7; 32],
    };
    d.step(|b, tx| b.credit(tx, BTC_RAIL, arrived, at))
        .expect("a credit");
    let id = d
        .step(|b, tx| {
            b.request_withdrawal(
                tx,
                A,
                BTC_RAIL,
                "bcrt1qtesterwithdrawaladdressxxxxxxxxxxx",
                30_000,
                1,
            )
        })
        .expect("a request")
        .seq();
    d.step(|b, tx| {
        b.prepare(
            tx,
            &CustodyEvent::WithdrawalPrepared {
                id,
                attempt: 1,
                kind: AttemptKind::Send,
                change: Some(1),
                expiry: None,
                network_fee: 1_410,
                tx: vec![2; 40],
                txid: [4; 32],
            },
        )
    })
    .expect("an attempt");
    d.step(|b, tx| {
        b.broadcast(
            tx,
            id,
            1,
            BroadcastResult::Refused,
            Some("fee too low".to_owned()),
        )
    })
    .expect("a refused broadcast");
    d.step(|b, tx| b.broadcast(tx, id, 1, BroadcastResult::Unknown, None))
        .expect("an unknown broadcast");
    let head = d.chain.head().position;
    let cut = d.book.cut(fbx_journal::Asset::Btc, head).expect("a cut");
    d.step(|b, tx| {
        b.reconcile(
            tx,
            fbx_journal::Asset::Btc,
            cut.at,
            ChainReading {
                heights: vec![RailHeight {
                    block: at,
                    rail: BTC_RAIL.to_owned(),
                }],
                holdings: 100_000,
                final_unjournaled_in: Vec::new(),
                final_unjournaled_out: Vec::new(),
                foreign: Vec::new(),
            },
        )
    })
    .expect("a reconciliation");
    d.step(|b, tx| b.adjust_house(tx, gain())).expect("a gain");
    d.step(|b, tx| b.seal(tx, UtcMicros::new(T0 + 60_000_000), None))
        .expect("a seal");
    let outcome = d
        .step(|b, tx| {
            let (outcome, fills) = b.compute()?;
            b.settle(tx, outcome, fills.as_ref(), 1_000)?;
            Ok::<_, crate::error::WriterError>(tx.first())
        })
        .expect("an outcome")
        .expect("its record");
    (d, outcome)
}

#[test]
fn a_books_state_carries_its_broadcasts_in_order_an_adjustment_since_and_its_first_outcome() {
    let (d, outcome) = adjusted_and_settled();
    let written = state(d.chain.head(), &d.book).expect("the state");
    assert_eq!(
        decode(&encode_state(&written).expect("encodes")),
        Ok(written.clone())
    );
    let custody = field(&written, "custody");
    let Value::Array(withdrawals) = field(custody, "withdrawals") else {
        panic!("withdrawals")
    };
    let Value::Array(entry) = &withdrawals[0] else {
        panic!("a pair")
    };
    let broadcast = |result: &str, reason: Value| {
        Value::Map(BTreeMap::from([
            ("attempt".to_owned(), Value::Int(1)),
            ("result".to_owned(), Value::Text(result.to_owned())),
            ("reason".to_owned(), reason),
        ]))
    };
    assert_eq!(
        field(&entry[1], "broadcasts"),
        &Value::Array(vec![
            broadcast("refused", Value::Text("fee too low".to_owned())),
            broadcast("unknown", Value::Null),
        ]),
        "every broadcast, in journal order"
    );
    let Value::Array(reconciled) = field(custody, "reconciled") else {
        panic!("reconciled")
    };
    let Value::Array(btc) = &reconciled[0] else {
        panic!("a pair")
    };
    assert_eq!(field(&btc[1], "adjusted_since"), &Value::Bool(true));
    assert_eq!(
        field(field(&written, "confirmed"), "unconfirmed"),
        &crate::encoding4::build::position(outcome)
    );
    assert_eq!(field(field(&written, "confirmed"), "last"), &Value::Null);
}

#[test]
fn every_valid_oracle_state_restores_to_a_book_that_gives_it_back() {
    let mut restored = 0;
    for case in oracle_cases() {
        if field(&case, "taken") != &Value::Bool(true) {
            continue;
        }
        let Value::Text(name) = field(&case, "name") else {
            panic!("a taken case has no name")
        };
        let given = field(&case, "state");
        if let Value::Map(map) = &case
            && let Some(Value::Text(later)) = map.get("restore_later")
        {
            let Err(why) = parts(given) else {
                panic!(
                    "{name}: restored, though the oracle says a restore takes it only from {later}"
                )
            };
            assert!(
                why.contains(later.as_str()),
                "{name}: refused for {why:?}, not as waiting for {later}"
            );
            continue;
        }
        let (head, book) = parts(given).unwrap_or_else(|e| panic!("{name}: restore: {e}"));
        assert_eq!(
            &state(head, &book).unwrap_or_else(|e| panic!("{name}: state: {e}")),
            given,
            "{name}: the book restored from it gives it back"
        );
        restored += 1;
    }
    assert!(restored > 10, "only {restored} restored");
}

struct Free;

impl Pace for Free {
    async fn pace(&mut self, _op: fbx_budget::Op) -> Result<(), crate::error::WriterError> {
        Ok(())
    }

    fn journal(&mut self) -> Option<&mut fbx_io::JournalDb> {
        None
    }
}

/// One line of the mainnet fixture: its record, its canonical line and its published hash.
struct MainnetSample {
    record: Record,
    line: String,
    hash: String,
}

/// The mainnet fixture's lines, each read as a record and kept with its line and hash.
fn mainnet_vector() -> Vec<MainnetSample> {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("the mainnet fixture");
    doc["journals"][0]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|line| MainnetSample {
            record: Record::parse_line(line["line"].as_str().expect("line")).expect("a record"),
            line: line["line"].as_str().expect("line").to_owned(),
            hash: line["hash"].as_str().expect("hash").to_owned(),
        })
        .collect()
}

/// The mainnet journal's records, as the fixture holds them.
fn mainnet_records() -> Vec<Record> {
    mainnet_vector()
        .into_iter()
        .map(|sample| sample.record)
        .collect()
}

/// The fixture's records cut into segments at each generation's first record.
fn mainnet_segments(records: &[Record]) -> BTreeMap<SegmentKey, Vec<u8>> {
    let mut starts = vec![0_usize];
    starts.extend(
        records
            .iter()
            .enumerate()
            .filter(|(_, record)| {
                matches!(
                    record.body,
                    Body::RegionLossRecovery { .. } | Body::FormatUpgrade { .. }
                )
            })
            .map(|(i, _)| i),
    );
    starts.push(records.len());
    let mut segments = BTreeMap::new();
    for pair in starts.windows(2) {
        let segment = Segment::cut(&records[pair[0]..pair[1]]).expect("a segment of the journal");
        segments.insert(segment.key(), segment.bytes().to_vec());
    }
    segments
}

/// Checks one journaled balance against the state its prefix replays to.
fn check_balance(book: &Book, account: AccountId, balance: &fbx_journal::CustodyBalance) {
    let ledgers = book.ledgers.as_ref().expect("a mainnet book holds ledgers");
    let at = format!(
        "the balance of account {:032x} in {:?}",
        account.get(),
        balance.asset
    );
    match ledger_of(account) {
        Some((role @ (Ledger::House | Ledger::Suspense), asset)) => {
            assert_eq!(balance.asset, asset, "{at}");
            let expected = match role {
                Ledger::House => ledgers.house(asset),
                Ledger::Suspense => ledgers.suspense(asset),
                Ledger::Fees => unreachable!("the role is a house or a suspense"),
            };
            assert_eq!(balance.available, expected, "{at}");
            assert_eq!(
                (balance.held, balance.reserved, balance.book),
                (0, 0, false),
                "{at}"
            );
        }
        Some((Ledger::Fees, asset)) => {
            assert_eq!(balance.asset, asset, "{at}");
            assert_eq!(
                balance.available,
                i128::try_from(book.engine.fee_account()).expect("a fee account below 2^127"),
                "{at}"
            );
            assert_eq!(
                (balance.held, balance.reserved, balance.book),
                (0, 0, false),
                "{at}"
            );
        }
        None => {
            let funds = book.engine.funds(account);
            let (free, reserved) = match balance.asset {
                Asset::Btc => (funds.btc_available, funds.btc_reserved),
                Asset::Usdt => (funds.usdt_available, funds.usdt_reserved),
                other => panic!("{at}: a user balance in {other:?}"),
            };
            let owed = ledgers.debt(account, balance.asset);
            let expected = i128::try_from(free)
                .ok()
                .zip(i128::try_from(owed).ok())
                .and_then(|(free, owed)| free.checked_sub(owed))
                .expect("a position below 2^127");
            assert_eq!(balance.available, expected, "{at}");
            assert_eq!(balance.reserved, reserved, "{at}");
            assert_eq!(balance.held, ledgers.held(account, balance.asset), "{at}");
        }
    }
}

/// Rechains every record after the first to its predecessor, and a generation's first record's
/// parent checkpoint to the same predecessor.
fn rechain(records: &mut [Record]) -> Result<(), fbx_journal::JournalError> {
    for i in 1..records.len() {
        let before = i.checked_sub(1).expect("a record before this one");
        let position = records[before].position;
        let hash = records[before].hash()?;
        if let Body::RegionLossRecovery { parent, .. } | Body::FormatUpgrade { parent, .. } =
            &mut records[i].body
        {
            assert_eq!(
                parent.position, position,
                "a generation's first record follows its parent"
            );
            parent.hash = hash;
        }
        records[i].prev = hash;
    }
    Ok(())
}

fn wallet<'a>(state: &'a Value, rail: &str, address: &str) -> &'a Value {
    let Value::Array(wallets) = field(field(state, "pilot"), "owner_wallets") else {
        panic!("owner wallets")
    };
    wallets
        .iter()
        .find_map(|w| {
            let Value::Array(entry) = w else { return None };
            (entry[0] == Value::Text(rail.to_owned())
                && entry[1] == Value::Text(address.to_owned()))
            .then(|| &entry[2])
        })
        .expect("the wallet")
}

fn rail_flags<'a>(state: &'a Value, rail: &str) -> &'a Value {
    let Value::Array(entries) = field(field(state, "pilot"), "rail_flags") else {
        panic!("rail flags")
    };
    entries
        .iter()
        .find_map(|e| {
            let Value::Array(entry) = e else { return None };
            (entry[0] == Value::Text(rail.to_owned())).then(|| &entry[1])
        })
        .expect("the rail's flags")
}

#[tokio::test]
async fn replayed_mainnet_book_matches_snapshot_at_cut() {
    let records = mainnet_records();
    let (chain, book) = replay(&records[..29], &mut Free)
        .await
        .expect("the journal replays to the early cut");
    let early = state(chain.head(), &book).expect("the early cut's state");
    assert_eq!(
        early,
        json(include_str!(
            "../../../../check/snapshot_encoding_4_mainnet_early_state.json"
        )),
        "the replay gives the early fixture's state"
    );
    let bytes = snapshot(&early, FORMAT).expect("the early state encodes");
    assert_eq!(
        decode(&bytes).expect("the early bytes decode"),
        early,
        "the early fixture's bytes read back as its state"
    );

    let (chain, book) = replay(&records[..48], &mut Free)
        .await
        .expect("the journal replays to the record-48 cut");
    let cut = state(chain.head(), &book).expect("the record-48 cut's state");
    assert_eq!(
        cut,
        json(include_str!(
            "../../../../check/snapshot_encoding_4_mainnet_state.json"
        )),
        "the replay gives the record-48 fixture's state"
    );
    let bytes = snapshot(&cut, FORMAT).expect("the record-48 state encodes");
    assert_eq!(
        hex(&bytes),
        include_str!("../../../../check/snapshot_encoding_4_mainnet.hex")
            .lines()
            .next()
            .expect("the published bytes"),
        "the replay's state makes the published bytes"
    );
    assert_eq!(
        decode(&bytes).expect("the record-48 bytes decode"),
        cut,
        "the record-48 bytes read back as its state"
    );
}

#[tokio::test]
async fn restored_mainnet_book_replays_the_same_tail() {
    let records = mainnet_records();
    let (full_chain, full_book) = replay(&records, &mut Free)
        .await
        .expect("the whole journal replays");
    let full = state(full_chain.head(), &full_book).expect("the whole journal's state");
    let (cut_chain, cut_book) = replay(&records[..48], &mut Free)
        .await
        .expect("the journal replays to the cut");
    let cut = state(cut_chain.head(), &cut_book).expect("the cut's state");
    let bytes = snapshot(&cut, FORMAT).expect("the cut state encodes");
    let (head, mut book) =
        parts(&decode(&bytes).expect("the snapshot decodes")).expect("the snapshot restores");
    assert_eq!(head, cut_chain.head(), "the snapshot covers the cut's head");
    book.ledgers
        .as_mut()
        .expect("the restored book holds ledgers")
        .fill_from(cut_book.ledgers.clone().expect("the cut's ledgers"))
        .expect("the snapshot agrees with the journal");
    let used = records[..48]
        .iter()
        .map(|r| r.position.generation())
        .collect();
    let (chain, book) = replay_after(
        Chain::resume(head, RecordFormat::Two, None),
        book,
        &records[48..],
        &mut Free,
        used,
    )
    .await
    .expect("the tail replays from the snapshot");
    assert_eq!(
        state(chain.head(), &book).expect("the replayed state"),
        full,
        "restoring from the snapshot and replaying its tail gives the launch replay's state"
    );
    assert_eq!(chain.head(), full_chain.head());
}

#[tokio::test]
async fn restore_rejects_pilot_state_that_disagrees_with_journal() {
    let records = mainnet_records();
    let (chain, book) = replay(&records[..48], &mut Free)
        .await
        .expect("the journal replays to the cut");
    let journal = book.ledgers.clone().expect("the cut's ledgers");
    let published = json(include_str!(
        "../../../../check/snapshot_encoding_4_mainnet_state.json"
    ));
    let (head, mut restored) = parts(&published).expect("the published snapshot restores");
    assert_eq!(head, chain.head(), "the snapshot covers the journal's head");
    restored
        .ledgers
        .as_mut()
        .expect("the restored book holds ledgers")
        .fill_from(journal.clone())
        .expect("the published snapshot agrees with the journal");

    let refused = |name: &str, planted: &Value, part: &str| {
        let bytes = snapshot(planted, FORMAT).unwrap_or_else(|e| panic!("{name}: encodes: {e}"));
        decode(&bytes).unwrap_or_else(|e| panic!("{name}: schema-valid: {e}"));
        let Err(error) = parts(planted)
            .unwrap_or_else(|e| panic!("{name}: restores: {e}"))
            .1
            .ledgers
            .expect("ledgers")
            .fill_from(journal.clone())
        else {
            panic!("{name}: the journal agrees");
        };
        assert!(error.contains(part), "{name}: {error}");
    };

    let mut switched = published.clone();
    let wallets = array_mut(map_mut(map_mut(&mut switched, "pilot"), "owner_wallets"));
    *map_mut(&mut array_mut(&mut wallets[1])[2], "active_at") = Value::Int(1_795_219_320_000_001);
    refused("owner wallets", &switched, "owner wallets");

    let mut refenced = published.clone();
    let auths = array_mut(map_mut(map_mut(&mut refenced, "pilot"), "authorizations"));
    *map_mut(&mut array_mut(&mut auths[0])[2], "fence") = Value::Int(1);
    refused("authorizations", &refenced, "authorizations");

    let mut unclaimed = published.clone();
    let dispositions = array_mut(map_mut(map_mut(&mut unclaimed, "custody"), "dispositions"));
    *map_mut(&mut array_mut(&mut dispositions[0])[1], "occurrence") = Value::Int(2);
    refused("dispositions", &unclaimed, "dispositions");

    let mut reseated = published.clone();
    let enrolled = array_mut(map_mut(map_mut(&mut reseated, "pilot"), "enrolled"));
    array_mut(&mut enrolled[0])[0] = Value::Text("auditor".to_owned());
    refused("enrolled seats", &reseated, "enrolled seats");

    let mut flagged = published.clone();
    let flags = array_mut(map_mut(map_mut(&mut flagged, "pilot"), "rail_flags"));
    *map_mut(&mut array_mut(&mut flags[0])[1], "paused") = Value::Bool(true);
    refused("rail flags", &flagged, "rail flags");

    let mut housed = published.clone();
    let rows = array_mut(map_mut(map_mut(&mut housed, "pilot"), "house_records"));
    *map_mut(&mut array_mut(&mut rows[0])[3], "seq") = Value::Int(9);
    refused("house records", &housed, "house records");

    let mut fenced = published.clone();
    *map_mut(map_mut(&mut fenced, "pilot"), "highest_fence") = Value::Int(4);
    refused("highest fence", &fenced, "highest fence");

    let mut launched = published;
    *map_mut(map_mut(&mut launched, "pilot"), "launch_hash") =
        Value::Text("d10361ad5e874502edf0fd98427c98812336e3593e3ba06a7e66ab0e12959651".to_owned());
    refused("launch hash", &launched, "launch hash");
}

/// The state `records[..cut]` replays to, snapshotted, decoded, checked against its parent's
/// ledgers, and replayed from with `records[cut..end]`.
async fn restored_and_replayed(records: &[Record], cut: usize, end: usize) -> (Chain, Book) {
    let (chain, book) = replay(&records[..cut], &mut Free)
        .await
        .expect("the journal replays to the cut");
    let at = state(chain.head(), &book).expect("the cut's state");
    let bytes = snapshot(&at, FORMAT).expect("the cut state encodes");
    let (head, mut restored) =
        parts(&decode(&bytes).expect("the snapshot decodes")).expect("the snapshot restores");
    let cut_ledgers = book.ledgers.clone().expect("the cut's ledgers");
    let restored_ledgers = restored
        .ledgers
        .as_mut()
        .expect("the restored book holds ledgers");
    restored_ledgers.adopt_terms(cut_ledgers.terms());
    restored_ledgers
        .fill_from(cut_ledgers)
        .expect("the snapshot agrees with the journal");
    let used = records[..cut]
        .iter()
        .map(|r| r.position.generation())
        .collect();
    replay_after(
        Chain::resume(head, RecordFormat::Two, None),
        restored,
        &records[cut..end],
        &mut Free,
        used,
    )
    .await
    .expect("the tail replays from the snapshot")
}

#[tokio::test]
async fn recovery_restores_parent_inventory_and_flags() {
    const WALLET: &str = "0xdccca9b9bdd7bfe47e827c8354d18752bf7018de";
    const RECOVERY: &str = "b138fe134010ad1941cee5113e188266";
    let records = mainnet_records();
    let (full_chain, full_book) = replay(&records, &mut Free)
        .await
        .expect("the whole journal replays");
    let full = state(full_chain.head(), &full_book).expect("the whole journal's state");
    let (chain, book) = Box::pin(restored_and_replayed(&records, 58, 59)).await;
    let recovered = state(chain.head(), &book).expect("the recovery's state");
    let suspended = wallet(&recovered, "USDT/ethereum", WALLET);
    assert_eq!(
        field(suspended, "state"),
        &Value::Text("suspended".to_owned()),
        "the recovery suspends the wallet added at its parent's time"
    );
    assert_eq!(
        field(suspended, "recovery"),
        &Value::Text(RECOVERY.to_owned()),
        "the suspension names the recovery"
    );
    for rail in ["BTC/bitcoin", "ETH/ethereum", "USDT/ethereum"] {
        assert_eq!(
            field(rail_flags(&recovered, rail), "paused"),
            &Value::Bool(true),
            "{rail} pauses at the recovery"
        );
    }

    let (chain, book) = replay_after(
        chain,
        book,
        &records[59..60],
        &mut Free,
        std::collections::BTreeSet::new(),
    )
    .await
    .expect("the confirmation replays from the recovery");
    let confirmed = state(chain.head(), &book).expect("the confirmation's state");
    let restored = wallet(&confirmed, "USDT/ethereum", WALLET);
    assert_eq!(
        field(restored, "state"),
        &Value::Text("pending".to_owned()),
        "the confirmation revives the wallet as pending"
    );
    assert_eq!(field(restored, "recovery"), &Value::Null);
    let Value::Array(events) = field(restored, "events") else {
        panic!("wallet events")
    };
    let last = events.last().expect("a confirmation event");
    assert_eq!(field(last, "kind"), &Value::Text("confirmed".to_owned()));
    assert_eq!(field(last, "recovery"), &Value::Text(RECOVERY.to_owned()));

    let (chain, book) = replay_after(
        chain,
        book,
        &records[60..],
        &mut Free,
        std::collections::BTreeSet::new(),
    )
    .await
    .expect("the rest of the journal replays from the confirmation");
    let end = state(chain.head(), &book).expect("the whole journal's state");
    let added = wallet(
        &end,
        "BTC/bitcoin",
        "bc1qaszr7lea5eecl0xvr6vlyz926ujlg3raajzva3",
    );
    assert_eq!(
        field(added, "state"),
        &Value::Text("active".to_owned()),
        "a wallet added after the recovery is active once the deposit-day journey's clock passes its active_at"
    );
    let added = wallet(
        &end,
        "USDT/ethereum",
        "0x1bae2e472bf9dd89980d02960ad4048363cd67d5",
    );
    assert_eq!(
        field(added, "state"),
        &Value::Text("active".to_owned()),
        "the other wallet added after the recovery is active once the deposit-day journey's clock passes its active_at"
    );
    let btc = rail_flags(&end, "BTC/bitcoin");
    assert_eq!(field(btc, "closing"), &Value::Bool(true));
    assert_eq!(field(btc, "paused"), &Value::Bool(false));
    for rail in ["ETH/ethereum", "USDT/ethereum"] {
        let flags = rail_flags(&end, rail);
        assert_eq!(field(flags, "paused"), &Value::Bool(false), "{rail}");
        assert_eq!(field(flags, "closing"), &Value::Bool(false), "{rail}");
    }
    assert_eq!(
        end, full,
        "the restored tail gives the launch replay's state"
    );
}

/// Checks every line and hash of the vector and its chain, and returns its records.
fn check_record_chain(vector: &[MainnetSample]) -> Vec<Record> {
    assert_eq!(
        vector.len(),
        84,
        "the fixture holds the journal's 84 records, the deposit-day journey (plan 1zs slice 15 part 2a) last"
    );
    let mut previous: Option<&MainnetSample> = None;
    for (i, sample) in vector.iter().enumerate() {
        let seq = u64::try_from(i)
            .expect("a record index")
            .checked_add(1)
            .expect("a sequence number");
        assert_eq!(
            sample.record.position.seq(),
            seq,
            "record {i}'s sequence number"
        );
        assert_eq!(
            sample.record.format,
            RecordFormat::Two,
            "record {i}'s format"
        );
        assert_eq!(
            sample
                .record
                .to_line()
                .expect("record {i}'s canonical line"),
            sample.line,
            "record {i}'s line"
        );
        assert_eq!(
            sample.record.hash().expect("record {i}'s hash").to_string(),
            sample.hash,
            "record {i}'s published hash"
        );
        match previous {
            Some(before) => assert_eq!(
                sample.record.prev,
                before.record.hash().expect("the previous record's hash"),
                "record {i}'s prev"
            ),
            None => assert_eq!(
                sample.record.prev,
                RecordHash::ZERO,
                "the launch's prev is the zero hash"
            ),
        }
        if let Body::RegionLossRecovery { parent, orphaned } = &sample.record.body {
            let before = previous.expect("a recovery after its parent");
            assert_eq!(
                *parent,
                Checkpoint::new(
                    before.record.position,
                    before.record.hash().expect("the parent's hash")
                ),
                "the recovery's parent checkpoint"
            );
            assert!(
                orphaned.is_empty(),
                "the fixture's recovery leaves no segment off its generation"
            );
        }
        previous = Some(sample);
    }
    vector.iter().map(|sample| sample.record.clone()).collect()
}

/// Checks the vector's segments walk as the one active chain, and returns its end.
fn check_active_chain(records: &[Record]) -> Checkpoint {
    let segments = mainnet_segments(records);
    let launch_generation = records.first().expect("the launch").position.generation();
    let walked = walk(
        &segments,
        Checkpoint::before_launch(launch_generation),
        None,
    );
    assert_eq!(
        walked.stop,
        Stop::End,
        "the active chain ends at the journal's end"
    );
    assert_eq!(
        walked.records.as_slice(),
        records,
        "the walk reads every record in order"
    );
    assert_eq!(
        walked.active,
        segments.keys().copied().collect::<Vec<_>>(),
        "the walk reads every segment"
    );
    assert!(
        walked.unreached.is_empty(),
        "no segment is off the active chain"
    );
    assert!(!walked.ambiguous, "one chain branches at the recovery");
    let last = records.last().expect("the last record");
    let end = Checkpoint::new(last.position, last.hash().expect("the last record's hash"));
    assert_eq!(walked.end, end, "the walk ends at the last record");
    end
}

/// Checks the replayed state at each published cut and the record-48 cut's published bytes.
async fn check_published_cuts(records: &[Record]) {
    for (end, fixture) in [
        (
            29_usize,
            include_str!("../../../../check/snapshot_encoding_4_mainnet_early_state.json"),
        ),
        (
            48,
            include_str!("../../../../check/snapshot_encoding_4_mainnet_state.json"),
        ),
    ] {
        let (chain, book) = replay(&records[..end], &mut Free)
            .await
            .unwrap_or_else(|e| panic!("the published cut at {end} replays: {e}"));
        assert_eq!(
            state(chain.head(), &book).expect("the cut's state"),
            json(fixture),
            "the replay gives the state published at record {end}"
        );
    }

    let (chain, book) = replay(&records[..48], &mut Free)
        .await
        .expect("the record-48 cut replays");
    let cut = state(chain.head(), &book).expect("the record-48 cut's state");
    let bytes = snapshot(&cut, FORMAT).expect("the record-48 state encodes");
    assert_eq!(
        hex(&bytes),
        include_str!("../../../../check/snapshot_encoding_4_mainnet.hex")
            .lines()
            .next()
            .expect("the published bytes"),
        "the replayed cut encodes to the published bytes"
    );
    assert_eq!(
        decode(&bytes).expect("the published bytes decode"),
        cut,
        "the published bytes read back as the replayed cut"
    );
}

/// Checks every balance record against the state its block-ending prefix replays to.
async fn check_balance_blocks(records: &[Record]) {
    let mut checked = 0_usize;
    let mut i = 0_usize;
    while i < records.len() {
        if !matches!(records[i].body, Body::CustodyBalance(_)) {
            i = i.checked_add(1).expect("a record index");
            continue;
        }
        let start = i;
        while i.checked_add(1).is_some_and(|next| {
            next < records.len() && matches!(records[next].body, Body::CustodyBalance(_))
        }) {
            i = i.checked_add(1).expect("a record index");
        }
        let end = i;
        let (_, book) = replay(&records[..=end], &mut Free)
            .await
            .unwrap_or_else(|e| panic!("the balance block ending at {end} replays: {e}"));
        for record in &records[start..=end] {
            let Body::CustodyBalance(balance) = &record.body else {
                unreachable!("a run of balance records")
            };
            let account = record.account.expect("a balance record's account");
            check_balance(&book, account, balance);
            checked = checked.checked_add(1).expect("a balance count");
        }
        i = i.checked_add(1).expect("a record index");
    }
    assert_eq!(
        checked, 23,
        "every balance record is checked, the deposit-day journey's six among them"
    );
}

/// Every line and hash of the mainnet vector, its segments as the active chain, its published
/// cuts, and every balance record against the state its prefix replays to.
#[tokio::test]
async fn mainnet_vector_replays_every_record_and_balance() {
    let vector = mainnet_vector();
    let records = check_record_chain(&vector);
    let end = check_active_chain(&records);
    let (chain, _book) = replay(&records, &mut Free)
        .await
        .expect("the whole journal replays");
    assert_eq!(chain.head(), end, "the replay ends where the walk does");

    check_published_cuts(&records).await;
    check_balance_blocks(&records).await;
}

/// The competing continuation of the recovery's parent generation, holding an account the
/// journal does not.
fn orphaned_continuation(records: &[Record], parent: usize, recovery: usize) -> Record {
    let launch_generation = records.first().expect("the launch").position.generation();
    let orphan_seq = records[parent]
        .position
        .seq()
        .checked_add(1)
        .expect("a sequence number");
    assert_eq!(
        records[recovery].position.seq(),
        orphan_seq,
        "the recovery follows its parent"
    );
    let orphan_account = AccountId::new(0xb001);
    assert!(
        !records
            .iter()
            .any(|record| record.account == Some(orphan_account)),
        "the orphan's account is not the journal's"
    );
    let orphan = Record {
        position: Position::new(launch_generation, orphan_seq),
        format: RecordFormat::Two,
        time: UtcMicros::new(records[parent].time.get().checked_add(1).expect("a time")),
        account: Some(orphan_account),
        prev: records[parent].hash().expect("the parent's hash"),
        body: Body::AccountOpened,
    };
    orphan.to_line().expect("the orphan's line is canonical");
    orphan
}

/// Checks the walk keeps the journal's records, its generation active, and the orphan off it,
/// and returns the records the active chain holds.
fn check_recovery_walk(
    records: &[Record],
    segments: &BTreeMap<SegmentKey, Vec<u8>>,
    orphan_key: SegmentKey,
    recovery_generation: Generation,
    recovery: usize,
) -> Vec<Record> {
    let launch_generation = records.first().expect("the launch").position.generation();
    let walked = walk(segments, Checkpoint::before_launch(launch_generation), None);
    assert_eq!(walked.stop, Stop::End);
    assert_eq!(
        walked.records.as_slice(),
        records,
        "the recovery keeps the journal's records and does not read the orphan's"
    );
    assert_eq!(
        walked.active,
        vec![
            SegmentKey::new(launch_generation, 1),
            SegmentKey::new(recovery_generation, records[recovery].position.seq()),
        ],
        "the recovery's generation is the active chain's latest segment"
    );
    assert_eq!(
        walked.unreached,
        vec![orphan_key],
        "the parent generation's continuation is off the active chain"
    );
    assert!(
        !walked.ambiguous,
        "the recovery is the only branch at its parent"
    );
    let last = records.last().expect("the last record");
    assert_eq!(
        walked.end,
        Checkpoint::new(last.position, last.hash().expect("the last record's hash")),
        "the active chain ends at the journal's end"
    );
    walked.records
}

/// The mainnet recovery makes its generation the active chain's latest and leaves a competing
/// continuation of its parent's generation off it, with the account only that branch holds.
#[tokio::test]
async fn mainnet_recovery_discards_orphaned_state() {
    let records = mainnet_records();
    let recovery = records
        .iter()
        .position(|record| matches!(record.body, Body::RegionLossRecovery { .. }))
        .expect("the fixture's recovery");
    let parent = recovery
        .checked_sub(1)
        .expect("a record before the recovery");
    let launch_generation = records.first().expect("the launch").position.generation();
    let recovery_generation = records[recovery].position.generation();
    assert_ne!(
        recovery_generation, launch_generation,
        "the recovery starts a new generation"
    );
    let orphan = orphaned_continuation(&records, parent, recovery);
    let orphan_account = orphan.account.expect("the orphan's account");

    let mut segments = mainnet_segments(&records);
    let orphan_segment = Segment::cut(std::slice::from_ref(&orphan)).expect("the orphan's segment");
    let orphan_key = orphan_segment.key();
    segments.insert(orphan_key, orphan_segment.bytes().to_vec());
    assert_eq!(
        segments.len(),
        3,
        "the journal's two segments and the orphan's"
    );

    let walked = check_recovery_walk(
        &records,
        &segments,
        orphan_key,
        recovery_generation,
        recovery,
    );

    let (active_chain, active_book) = replay(&walked, &mut Free)
        .await
        .expect("the active chain replays");
    assert!(
        !active_book
            .engine
            .state()
            .accounts
            .contains_key(&orphan_account),
        "the orphan's account is not in the active book"
    );
    let (full_chain, full_book) = replay(&records, &mut Free)
        .await
        .expect("the journal replays");
    assert_eq!(
        state(active_chain.head(), &active_book).expect("the active chain's state"),
        state(full_chain.head(), &full_book).expect("the journal's state"),
        "the active chain gives the journal's state"
    );

    let orphan_position = orphan.position;
    let mut branch = records[..=parent].to_vec();
    branch.push(orphan);
    let (branch_chain, branch_book) = replay(&branch, &mut Free)
        .await
        .expect("the orphan's branch replays from the parent");
    assert_eq!(branch_chain.head().position, orphan_position);
    assert!(
        branch_book
            .engine
            .state()
            .accounts
            .contains_key(&orphan_account),
        "the branch the recovery discards holds the account"
    );
}

/// A change to one record that a replay must refuse by name at a named record.
struct Plant {
    name: &'static str,
    change: fn(&mut [Record]),
    refuses_at: usize,
    refusal: &'static str,
}

fn pilot_event(records: &mut [Record], at: usize) -> &mut PilotEvent {
    let Body::Custody(CustodyEvent::Pilot(pilot)) = &mut records[at].body else {
        panic!("record {at} is not a pilot record")
    };
    pilot.as_mut()
}

fn pilot_kind(records: &mut [Record], at: usize) -> &mut PilotKind {
    let PilotEvent::Kind(kind) = pilot_event(records, at) else {
        panic!("record {at} is not a pilot kind")
    };
    kind
}

fn custody(records: &mut [Record], at: usize) -> &mut CustodyEvent {
    let Body::Custody(event) = &mut records[at].body else {
        panic!("record {at} is not a custody record")
    };
    event
}

fn plant_signature(records: &mut [Record]) {
    let PilotKind::OwnerWalletAdded { operators, .. } = pilot_kind(records, 10) else {
        panic!("record 10 is not an owner wallet's addition")
    };
    let signature = &mut operators
        .first_mut()
        .expect("the first operator's signature")
        .signature;
    let last = signature.pop().expect("a signature digit");
    signature.push(if last == '0' { '1' } else { '0' });
}

fn plant_inventory(records: &mut [Record]) {
    let CustodyEvent::WithdrawalRequested { to, .. } = custody(records, 26) else {
        panic!("record 26 is not a withdrawal request")
    };
    *to = "bc1qaszr7lea5eecl0xvr6vlyz926ujlg3raajzva3".to_owned();
}

fn plant_authorization(records: &mut [Record]) {
    let PilotKind::AttemptAuthorized { fence, .. } = pilot_kind(records, 38) else {
        panic!("record 38 is not an authorization")
    };
    *fence = 1;
}

fn plant_terms(records: &mut [Record]) {
    let PilotEvent::Prepared { base, .. } = pilot_event(records, 39) else {
        panic!("record 39 is not a preparation")
    };
    let CustodyEvent::WithdrawalPrepared { network_fee, .. } = base.as_mut() else {
        panic!("record 39's preparation is not a withdrawal's")
    };
    *network_fee = network_fee.checked_add(1).expect("a fee");
}

fn plant_resolution(records: &mut [Record]) {
    let PilotKind::RailPaused { rail, .. } = pilot_kind(records, 42) else {
        panic!("record 42 is not a pause")
    };
    *rail = "BTC/bitcoin".to_owned();
}

fn plant_flags(records: &mut [Record]) {
    let PilotKind::FundingStop { on, .. } = pilot_kind(records, 25) else {
        panic!("record 25 is not a funding stop")
    };
    *on = true;
}

/// Signature, inventory, authorization, transaction-terms, resolution and flag plants each
/// replay to their own named refusal at their own record, from a journal still canonical.
#[tokio::test]
async fn mainnet_replay_refuses_oracle_plants() {
    replay(&mainnet_records(), &mut Free)
        .await
        .expect("the unplanted journal replays");
    let plants: [Plant; 6] = [
        Plant {
            name: "an owner wallet signature",
            change: plant_signature,
            refuses_at: 10,
            refusal: "invalid operator signature",
        },
        Plant {
            name: "a withdrawal to an address never added",
            change: plant_inventory,
            refuses_at: 26,
            refusal: "a withdrawal to an inactive owner wallet",
        },
        Plant {
            name: "an authorization with a stale fence",
            change: plant_authorization,
            refuses_at: 38,
            refusal: "stale fence",
        },
        Plant {
            name: "an Ethereum preparation whose network_fee is off by one wei",
            change: plant_terms,
            refuses_at: 39,
            refusal: "Ethereum signed terms differ",
        },
        Plant {
            name: "a resolution on a rail that is not paused",
            change: plant_resolution,
            refuses_at: 43,
            refusal: "resolution requires a paused rail",
        },
        Plant {
            name: "a funding stop turned on while on",
            change: plant_flags,
            refuses_at: 25,
            refusal: "a funding_stop that does not change the rail's flag",
        },
    ];
    for plant in plants {
        let mut records = mainnet_records();
        (plant.change)(&mut records);
        rechain(&mut records).unwrap_or_else(|e| panic!("{}: the journal chains: {e}", plant.name));
        for (i, record) in records.iter().enumerate() {
            let line = record
                .to_line()
                .unwrap_or_else(|e| panic!("{}: record {i}: {e}", plant.name));
            assert_eq!(
                Record::parse_line(&line)
                    .unwrap_or_else(|e| panic!("{}: record {i} parses: {e}", plant.name)),
                *record,
                "{}: record {i} is canonical JSON",
                plant.name
            );
        }
        let at = records[plant.refuses_at].position;
        let error = replay(&records, &mut Free).await.expect_err(plant.name);
        assert!(error.is_replay(), "{}: {error}", plant.name);
        let text = error.to_string();
        assert!(
            text.contains(&format!("replay at {at}")),
            "{}: refused at {at}: {text}",
            plant.name
        );
        assert!(
            text.contains(&format!("refused: {}", plant.refusal)),
            "{}: names {:?}: {text}",
            plant.name,
            plant.refusal
        );
    }
}

/// `batches_named` as it was before plan 1zz S0: a scan of every batch for each named one.
fn scanned_batches_named(bk: &Value) -> Result<(), String> {
    use super::{get, list, need, repr};
    let eng = get(bk, "engine");
    let known: Vec<Value> = list(get(bk, "batches"))
        .iter()
        .filter_map(|p| list(p).first().cloned())
        .collect();
    let mut named: Vec<Value> = Vec::new();
    for l in list(get(eng, "live")) {
        named.push(get(get(list(l).get(1).unwrap_or(&Value::Null), "open"), "batch").clone());
    }
    for g in list(get(eng, "gone")) {
        named.push(
            list(list(g).get(1).unwrap_or(&Value::Null))
                .get(2)
                .cloned()
                .unwrap_or(Value::Null),
        );
    }
    for r in list(get(eng, "rotation")) {
        named.push(list(r).get(1).cloned().unwrap_or(Value::Null));
    }
    for acc in list(get(eng, "accounts")) {
        for a in list(get(list(acc).get(1).unwrap_or(&Value::Null), "answers")) {
            named.push(get(list(a).get(1).unwrap_or(&Value::Null), "batch").clone());
        }
    }
    let sealed = get(eng, "sealed");
    if *sealed != Value::Null {
        named.push(get(sealed, "batch").clone());
        named.extend(
            list(get(sealed, "orders"))
                .iter()
                .map(|o| get(o, "batch").clone()),
        );
    }
    for b in &named {
        need(*b == Value::Null || known.contains(b), || {
            format!("batch {} has no batches entry", repr(b))
        })?;
    }
    Ok(())
}

/// `sealed_consistent` as it was before plan 1zz S0: the sealed batch's position found by a scan.
fn scanned_sealed_consistent(bk: &Value) -> Result<(), String> {
    use super::{get, list, need, number};
    let eng = get(bk, "engine");
    let sealed = get(eng, "sealed");
    need(
        (*get(bk, "sealed") == Value::Null) == (*sealed == Value::Null),
        || "book.sealed and engine.sealed disagree on whether a batch is sealed".to_owned(),
    )?;
    let live_sealed: BTreeMap<i128, &Value> = list(get(eng, "live"))
        .iter()
        .filter_map(|l| match list(l) {
            [k, o] if *get(get(o, "open"), "sealed") == Value::Bool(true) => Some((number(k), o)),
            _ => None,
        })
        .collect();
    if *sealed == Value::Null {
        need(live_sealed.is_empty(), || {
            "a live order is sealed but no batch is".to_owned()
        })?;
    } else {
        let at = list(get(bk, "batches"))
            .iter()
            .find(|p| list(p).first() == Some(get(sealed, "batch")))
            .and_then(|p| list(p).get(1));
        need(Some(get(bk, "sealed")) == at, || {
            "book.sealed is not the sealed batch's position".to_owned()
        })?;
        need(get(bk, "reference") == get(sealed, "reference"), || {
            "book.reference is not the sealed batch's frozen reference".to_owned()
        })?;
        let ids: Vec<i128> = list(get(sealed, "orders"))
            .iter()
            .map(|o| number(get(o, "id")))
            .collect();
        need(
            ids == live_sealed.keys().copied().collect::<Vec<_>>(),
            || "the sealed orders are not the sealed live orders".to_owned(),
        )?;
        for o in list(get(sealed, "orders")) {
            let id = number(get(o, "id"));
            let lo = live_sealed.get(&id).copied().unwrap_or(&Value::Null);
            let open = get(lo, "open");
            let same = get(o, "account") == get(lo, "account")
                && ["side", "price", "lots", "batch", "seq"]
                    .iter()
                    .all(|k| get(o, k) == get(open, k));
            need(same, || {
                format!("sealed order {id} differs from its live order")
            })?;
        }
    }
    Ok(())
}

/// A state grown from the fixed state with `rng`: more batches, finished orders and answers
/// naming batches that are and are not in `batches`, then a named batch removed, the sealed
/// position moved, or nothing changed.
fn generated_state(rng: &mut rand::rngs::StdRng) -> Value {
    use rand::Rng;
    let mut state = json(include_str!(
        "../../../../check/snapshot_encoding_4_state.json"
    ));
    let book = map_mut(&mut state, "book");
    let generation = {
        let batches = array_mut(map_mut(book, "batches"));
        let first = array_mut(&mut batches[0]);
        field(&first[1], "gen").clone()
    };
    let extra = rng.random_range(0..40_u32);
    let mut keys: Vec<i128> = vec![15, 32];
    let mut next = 33_i128;
    for _ in 0..extra {
        next = next.saturating_add(rng.random_range(1..4_i128));
        keys.push(next);
    }
    let batches = array_mut(map_mut(book, "batches"));
    for k in keys.iter().skip(2) {
        let mut at = BTreeMap::new();
        at.insert("gen".to_owned(), generation.clone());
        at.insert("seq".to_owned(), Value::Int(*k));
        batches.push(Value::Array(vec![Value::Int(*k), Value::Map(at)]));
    }
    let pick = |rng: &mut rand::rngs::StdRng| match rng.random_range(0..10_u32) {
        0 => Value::Null,
        1 => Value::Int(next.saturating_add(rng.random_range(1..50_i128))),
        _ => Value::Int(keys[rng.random_range(0..keys.len())]),
    };
    let engine = map_mut(book, "engine");
    let gone = array_mut(map_mut(engine, "gone"));
    let account = super::list(&super::list(&gone[0])[1])[0].clone();
    for i in 0..rng.random_range(0..30_i128) {
        gone.push(Value::Array(vec![
            Value::Int(i.saturating_add(1_000)),
            Value::Array(vec![
                account.clone(),
                Value::Text("filled".to_owned()),
                pick(rng),
            ]),
        ]));
    }
    for acc in array_mut(map_mut(engine, "accounts")) {
        for answer in array_mut(map_mut(&mut array_mut(acc)[1], "answers")) {
            if rng.random_range(0..3_u32) == 0 {
                *map_mut(&mut array_mut(answer)[1], "batch") = pick(rng);
            }
        }
    }
    match rng.random_range(0..3_u32) {
        0 => {
            let batches = array_mut(map_mut(book, "batches"));
            let gone = rng.random_range(0..batches.len());
            batches.remove(gone);
        }
        1 => {
            let sealed = map_mut(book, "sealed");
            let seq = map_mut(sealed, "seq");
            *seq = Value::Int(rng.random_range(1..80_i128));
        }
        _ => {}
    }
    state
}

#[test]
fn the_indexed_checks_accept_and_refuse_exactly_as_the_scans_did() {
    use rand::SeedableRng;
    let mut rng = rand::rngs::StdRng::seed_from_u64(0x2026_1211);
    let (mut refused, mut taken) = (0, 0);
    for case in 0..5_000 {
        let state = generated_state(&mut rng);
        let book = field(&state, "book");
        let named = super::batches_named(book, FORMAT);
        assert_eq!(
            named,
            scanned_batches_named(book),
            "case {case}: batches_named"
        );
        let sealed = super::sealed_consistent(book);
        assert_eq!(
            sealed,
            scanned_sealed_consistent(book),
            "case {case}: sealed_consistent"
        );
        if named.is_ok() && sealed.is_ok() {
            taken += 1;
        } else {
            refused += 1;
        }
    }
    assert!(
        taken > 500 && refused > 500,
        "{taken} taken, {refused} refused"
    );
}

/// The fixed state with `batches` more batch entries after its own and `finished` filled orders
/// naming the newest of them, as its book and its head.
fn grown(batches: u64, finished: u64) -> (fbx_journal::Checkpoint, Book) {
    let given = json(include_str!(
        "../../../../check/snapshot_encoding_4_state.json"
    ));
    let (head, mut book) = parts(&given).expect("the fixed state restores");
    let generation = head.position.generation();
    let start = 1_000_000_u64;
    for n in 0..batches {
        let seq = n.saturating_mul(2).saturating_add(start);
        book.batches.insert(seq, Position::new(generation, seq));
    }
    let newest = batches
        .saturating_sub(1)
        .saturating_mul(2)
        .saturating_add(start);
    let mut st = book.engine.state();
    let account = *st.accounts.keys().next().expect("an account");
    for i in 0..finished {
        st.gone.insert(
            fbx_core::OrderId::new(u128::from(i.saturating_add(900_000_000))),
            (
                account,
                fbx_core::engine::Gone::Filled,
                Some(fbx_core::BatchId::new(newest)),
            ),
        );
    }
    book.engine = fbx_core::engine::Engine::from_state(book.engine.config(), st);
    (head, book)
}

const MONEY_TETHER: &str = "0xdac17f958d2ee523a2206206994597c13d831ec7";
const MONEY_BTC_WALLET: &str = "bc1qjs22q3axflnc3p46jayf92vp7ejtr4mr0yyxme";
const MONEY_BTC_DEPOSIT: &str = "bc1qgrpwwpudufy6ed46ysxcgcy6njtc4jukq3s3ca";
const MONEY_TXID: &str = "276af67889ad6bca21a584cf9795bff67f58e383ab06bc2c06b1f58f6f068ad3";
const MONEY_EVIDENCE: &str = "Akcwbo8S6Bi9nnCv2YfUGzTdEIKOR0HIi76HQw2U0PpdMCgs0+hVybsLyXe2LWUnLhyVnHIxUWUM2dEeGWA1HqQAITcTirMKISECkM5k8peO0kOYDmoRrvmf1pLs8yKry2oirlwfVjjB/JY=";
const MONEY_WALLET_ACTIVE: &str = "2026-11-06T00:00:01.000000Z";

fn money_operator(key: &SigningKey) -> String {
    OperatorKey::from_bytes(key.verifying_key().to_bytes()).to_string()
}

fn money_terms() -> Custody {
    let keys = operator_keys();
    let operators: Vec<String> = keys.iter().map(money_operator).collect();
    let file = serde_json::json!({
        "limits": {
            "BTC": {"ceiling": "2100000000000000", "day": "50000", "deposit_day": "50000", "exchange_day": "50000", "net": "50000"},
            "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
            "TRX": {"ceiling": "1000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
            "USDT": {"ceiling": "1000000000000000000", "day": "20000000", "deposit_day": "20000000", "exchange_day": "20000000", "net": "20000000"},
        },
        "markets": {"BTC-USDT": {"max_lots": 10000, "max_open": 200, "max_price": 10_000_000_000_u64, "max_value": "1000000000000", "min_price": 1}},
        "money_v0": {"accounts": 1, "signer": "manual"},
        "operators": operators,
        "rails": [
            {"minimum": "10000", "rail": "BTC/bitcoin", "token": null},
            {"minimum": "0", "rail": "ETH/ethereum", "token": null},
            {"minimum": "1000000", "rail": "USDT/ethereum", "token": MONEY_TETHER},
        ],
    });
    Custody::from_launch_terms(file.to_string().as_bytes()).expect("Money v0 terms")
}

fn money_signature_hex(bytes: &[u8; 64]) -> String {
    hex(bytes)
}

fn money_operators(message: &[u8], keys: &[SigningKey; 2]) -> Vec<fbx_journal::PilotSignature> {
    let mut operators: Vec<fbx_journal::PilotSignature> = keys
        .iter()
        .map(|key| fbx_journal::PilotSignature {
            operator: money_operator(key),
            signature: money_signature_hex(&key.sign(message).to_bytes()),
        })
        .collect();
    operators.sort_by(|a, b| a.operator.cmp(&b.operator));
    operators
}

fn money_signed_kind(
    keys: &[SigningKey; 2],
    launch: RecordHash,
    generation: Generation,
    kind: impl Fn(Vec<fbx_journal::PilotSignature>) -> PilotKind,
) -> CustodyEvent {
    let bare = CustodyEvent::Pilot(Box::new(PilotEvent::Kind(kind(Vec::new()))));
    let message = bare
        .mainnet_signed_message(launch, generation)
        .expect("a signed message");
    let operators = money_operators(&message, keys);
    CustodyEvent::Pilot(Box::new(PilotEvent::Kind(kind(operators))))
}

fn money_deposit_address(
    keys: &[SigningKey; 2],
    account: AccountId,
    address: &str,
    nonce: &str,
    launch: RecordHash,
    generation: Generation,
) -> CustodyEvent {
    let placeholders = |signature: String| {
        let mut entries: Vec<serde_json::Value> = keys
            .iter()
            .map(|key| {
                serde_json::json!({"operator": money_operator(key), "signature": signature.clone()})
            })
            .collect();
        entries.sort_by(|a, b| a["operator"].as_str().cmp(&b["operator"].as_str()));
        entries
    };
    let mut body = serde_json::json!({
        "address": address,
        "index": null,
        "nonce": nonce,
        "operators": placeholders("00".repeat(64)),
        "rail": "BTC/bitcoin",
    });
    let draft = CustodyEvent::pilot_rules("deposit_address", &body).expect("a draft address");
    let message = draft
        .seat_signed_message(launch, generation, account)
        .expect("a seat message");
    let operators: Vec<serde_json::Value> = money_operators(&message, keys)
        .into_iter()
        .map(|p| serde_json::json!({"operator": p.operator, "signature": p.signature}))
        .collect();
    body["operators"] = serde_json::Value::Array(operators);
    CustodyEvent::pilot_rules("deposit_address", &body).expect("a signed address")
}

fn money_btc_script(address: &str) -> String {
    let parsed = address
        .parse::<bitcoin::Address<bitcoin::address::NetworkUnchecked>>()
        .expect("an address");
    let address = parsed
        .require_network(bitcoin::Network::Bitcoin)
        .expect("a mainnet address");
    hex(address.script_pubkey().as_bytes())
}

fn money_authorization_event(body: serde_json::Value) -> CustodyEvent {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("the mainnet fixture");
    let line = doc["journals"][0]["lines"][28]["line"]
        .as_str()
        .expect("line");
    let mut value: serde_json::Value = serde_json::from_str(line).expect("record JSON");
    value["body"] = body;
    let record = Record::parse_line(&value.to_string()).expect("the complete terms parse");
    let Body::Custody(event) = record.body else {
        panic!("custody")
    };
    event
}

struct MoneyDriven {
    book: Book,
    chain: Chain,
    records: Vec<Record>,
}

impl MoneyDriven {
    fn new() -> Self {
        let terms = money_terms();
        let (mut chain, launch) = Chain::launch_format_2(
            Generation::new(0x5f0c_2b9e_7a1d_4c3b_8e6f_0a9d_2c7b_1e45),
            UtcMicros::new(T0),
            2,
            terms.clone(),
        )
        .expect("a Money v0 launch");
        let listed = chain
            .append(UtcMicros::new(T0), None, Body::BookListed)
            .expect("the listing");
        let mut book = Book::new();
        book.start_custody(terms, true, launch.position)
            .expect("Money v0 custody");
        book.set_pilot_launch_hash(launch.hash().expect("launch hash"));
        book.launched(UtcMicros::new(T0));
        Self {
            book,
            chain,
            records: vec![launch, listed],
        }
    }

    fn step<T>(&mut self, time: u64, call: impl FnOnce(&mut Book, &mut Tx) -> T) -> T {
        let mut tx = Tx::new(self.chain.clone(), UtcMicros::new(time));
        let out = call(&mut self.book, &mut tx);
        self.records.extend(tx.records.iter().cloned());
        self.chain = tx.chain;
        out
    }
}

fn money_journal_with_authorization() -> Vec<Record> {
    let mut d = MoneyDriven::new();
    let keys = operator_keys();
    let launch = d.records[0].hash().expect("launch hash");
    let generation = d.records[0].position.generation();
    d.step(T0 + 1_000, |b, tx| {
        b.request(tx, Request::OpenAccount(A), None)
    })
    .expect("an account");
    let enrol = money_signed_kind(&keys, launch, generation, |operators| {
        PilotKind::PilotAccountEnrolled {
            account: format!("{:032x}", A.get()),
            nonce: "01".repeat(16),
            operators,
            seat: "retail-1".to_owned(),
        }
    });
    d.step(T0 + 2_000, |b, tx| b.pilot_inventory(tx, enrol))
        .expect("enrolment");
    let wallet = money_signed_kind(&keys, launch, generation, |operators| {
        PilotKind::OwnerWalletAdded {
            active_at: MONEY_WALLET_ACTIVE.to_owned(),
            address: MONEY_BTC_WALLET.to_owned(),
            evidence: MONEY_EVIDENCE.to_owned(),
            nonce: "02".repeat(16),
            operators,
            rail: "BTC/bitcoin".to_owned(),
        }
    });
    d.step(T0 + 3_000, |b, tx| b.pilot_inventory(tx, wallet))
        .expect("owner wallet");
    let deposit = money_deposit_address(
        &keys,
        A,
        MONEY_BTC_DEPOSIT,
        &"03".repeat(16),
        launch,
        generation,
    );
    d.step(T0 + 90_000_000_000, |b, tx| {
        b.signed_address(tx, A, deposit)
    })
    .expect("deposit address");
    let identity = Identity {
        amount: 30_000_u128.into(),
        k: 0,
        network: "bitcoin".to_owned(),
        to: MONEY_BTC_DEPOSIT.to_owned(),
        token: None,
        txid: [7; 32],
    };
    let block = Block {
        hash: [9; 32],
        height: 201,
    };
    d.step(T0 + 90_000_001_000, |b, tx| {
        b.credit_from(
            tx,
            "BTC/bitcoin",
            identity,
            block,
            &[Some(MONEY_BTC_WALLET.to_owned())],
        )
    })
    .expect("a deposit");
    let id = d
        .step(T0 + 90_000_002_000, |b, tx| {
            b.request_withdrawal(tx, A, "BTC/bitcoin", MONEY_BTC_WALLET, 20_000, 1)
        })
        .expect("a withdrawal")
        .seq();
    let terms = serde_json::json!({
        "bitcoin": {
            "fee": "1410",
            "input_values": ["21410"],
            "inputs": [{"sequence": 4_294_967_293_u64, "txid": MONEY_TXID, "vout": 0}],
            "lock_time": 0,
            "outputs": [{"amount": "20000", "script": money_btc_script(MONEY_BTC_WALLET)}],
            "version": 2,
        }
    });
    let body = serde_json::json!({
        "amount": "20000",
        "attempt": 1,
        "destination": MONEY_BTC_WALLET,
        "fence": 1,
        "id": id,
        "inputs_or_nonce": [{"txid": MONEY_TXID, "vout": 0}],
        "kind": "send",
        "terms": terms,
    });
    let event = money_authorization_event(body);
    d.step(T0 + 90_000_003_000, |b, tx| b.pilot_inventory(tx, event))
        .expect("the complete terms are authorized");
    d.records
}

#[tokio::test]
async fn a_snapshot_and_restore_of_a_money_authorization_equals_replay() {
    let records = money_journal_with_authorization();
    let (full_chain, full_book) = replay(&records, &mut Free)
        .await
        .expect("the Money v0 journal replays");
    let full = state(full_chain.head(), &full_book).expect("its state");
    let Value::Array(authorizations) = field(field(&full, "pilot"), "authorizations") else {
        panic!("the full replay's authorizations")
    };
    assert_eq!(
        authorizations.len(),
        1,
        "the full replay holds the new body's authorization"
    );
    let (keys, authorization) = super::pair(&authorizations[0]);
    assert_eq!(keys.len(), 2, "an authorization pair's keys");
    assert_eq!(keys.get(1), Some(&Value::Int(1)), "attempt 1");
    let Value::Map(fields) = authorization else {
        panic!("an authorization body")
    };
    assert_eq!(fields.len(), 9);
    assert_eq!(
        field(authorization, "kind"),
        &Value::Text("send".to_owned())
    );
    assert_eq!(field(authorization, "fence"), &Value::Int(1));
    let before = records.len().saturating_sub(1);
    let (chain, book) = Box::pin(restored_and_replayed(&records, before, records.len())).await;
    assert_eq!(
        state(chain.head(), &book).expect("the restored state"),
        full,
        "a snapshot before the authorization replays the new body to the replay's state"
    );
    let (chain, book) = Box::pin(restored_and_replayed(
        &records,
        records.len(),
        records.len(),
    ))
    .await;
    let restored = state(chain.head(), &book).expect("the restored state");
    assert_eq!(
        field(field(&restored, "pilot"), "authorizations"),
        field(field(&full, "pilot"), "authorizations"),
        "the restored state holds the new body's authorization"
    );
    assert_eq!(
        restored, full,
        "a snapshot holding the new body restores to the replay's state"
    );
}

fn encode_and_decode(head: fbx_journal::Checkpoint, book: &Book) -> std::time::Duration {
    let started = std::time::Instant::now();
    let bytes = crate::snapshot::encode_4(head, book).expect("the grown state encodes");
    let value = decode(&bytes).expect("and decodes");
    parts(&value).expect("and restores");
    started.elapsed()
}

#[test]
fn a_snapshot_with_many_batches_and_many_finished_orders_encodes_in_linear_time() {
    let (head, without) = grown(200_000, 0);
    let (_, with) = grown(200_000, 20_000);
    let base = encode_and_decode(head, &without).min(encode_and_decode(head, &without));
    let named = encode_and_decode(head, &with).min(encode_and_decode(head, &with));
    assert!(
        named < base * 2,
        "200,000 batches and 20,000 finished orders naming the newest took {named:?} to encode \
         and decode, the same state without them {base:?}"
    );
}

/// The records of the pilot-eth vectors' journal `journal`: 1 is the testnet4 and Sepolia
/// rehearsal, 2 the regtest and anvil one.
fn pilot_eth_records(journal: usize) -> Vec<Record> {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fbx-journal/tests/record_lines_pilot_eth.json"
    ))
    .expect("the pilot-eth fixture");
    doc["journals"][journal]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|line| Record::parse_line(line["line"].as_str().expect("line")).expect("a record"))
        .collect()
}

/// The regtest rehearsal journal's cut at its `withdrawal_sent` record (plan 1zs slice 15
/// part 2b, S3): a live Bitcoin authorization, a `bcrt` house and wallet and `deposit_daily`.
fn rehearsal_cut(records: &[Record]) -> usize {
    records
        .iter()
        .position(|r| {
            r.to_line()
                .expect("line")
                .contains("\"kind\":\"withdrawal_sent\"")
        })
        .expect("the rehearsal journal sends its Bitcoin withdrawal")
        .checked_add(1)
        .expect("a cut")
}

fn rehearsal_state() -> Value {
    json(include_str!(
        "../../../../check/snapshot_encoding_4_rehearsal_state.json"
    ))
}

#[tokio::test]
async fn the_rehearsal_snapshot_fixture_is_the_writers_bytes() {
    let records = pilot_eth_records(2);
    let end = rehearsal_cut(&records);
    let (chain, book) = replay(&records[..end], &mut Free)
        .await
        .expect("the rehearsal cut replays");
    let written = crate::snapshot::encode_4(chain.head(), &book)
        .expect("the writer writes the rehearsal cut's snapshot");
    assert_eq!(
        hex(&written),
        include_str!("../../../../check/snapshot_encoding_4_rehearsal.hex")
            .lines()
            .next()
            .expect("the published bytes"),
        "the writer's bytes are the published bytes"
    );
    let cut = state(chain.head(), &book).expect("the rehearsal cut's state");
    assert_eq!(
        cut,
        rehearsal_state(),
        "the replay gives the published state"
    );
    assert_eq!(
        decode(&written).expect("the published bytes decode"),
        cut,
        "the published bytes read back as the replayed cut"
    );
}

#[test]
fn a_pilot_map_on_a_rehearsal_rail_set_is_taken() {
    let state = rehearsal_state();
    let bytes = encode_state(&state).expect("a pilot map on the regtest and anvil rails");
    assert_eq!(decode(&bytes).expect("round trip"), state);
}

#[test]
fn a_pilot_map_on_rails_that_are_not_pilot_capable_is_refused() {
    let mut state = rehearsal_state();
    array_mut(map_mut(&mut state, "rails")).insert(
        2,
        json(r#"{"rail":"TRX/tron-nile","minimum":0,"token":null}"#),
    );
    let error = encode_state(&state).expect_err("a pilot map beside a tron-nile rail");
    assert!(
        error.contains("pilot: only on mainnet or rehearsal rails"),
        "{error}"
    );
}

/// Plan 1zs slice 15 part 2b: each planted rehearsal state of the oracle's dump is refused
/// with the fragment both oracles name, and each taken one is taken.
#[test]
fn the_rehearsal_plants_are_refused_as_both_oracles_refuse_them() {
    let cases = oracle_cases();
    let rehearsal: Vec<&Value> = cases
        .iter()
        .filter(|c| matches!(field(c, "name"), Value::Text(n) if n.starts_with("rehearsal ")))
        .collect();
    for name in [
        "rehearsal a mainnet owner wallet",
        "rehearsal a testnet4 owner wallet",
        "rehearsal a testnet4 house address",
        "rehearsal the rail's token as a house address",
        "rehearsal the rail's token as a seat address",
        "rehearsal the rail's token as an owner wallet",
        "rehearsal two owner wallets swapped",
        "rehearsal two Ethereum house addresses on one network",
        "rehearsal an ETH and a USDT house sharing one address",
        "rehearsal a pilot map beside a tron-nile rail",
    ] {
        assert!(
            rehearsal
                .iter()
                .any(|c| field(c, "name") == &Value::Text(name.to_owned())),
            "the oracle plants {name}"
        );
    }
    for case in rehearsal {
        let Value::Text(name) = field(case, "name") else {
            panic!("a name")
        };
        let state = field(case, "state");
        if field(case, "taken") == &Value::Bool(true) {
            let bytes = encode_state(state).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(decode(&bytes).expect("round trip"), *state, "{name}");
        } else {
            let error = encode_state(state).expect_err(name);
            let Value::Text(fragment) = field(case, "fragment") else {
                panic!("fragment")
            };
            assert!(error.contains(fragment), "{name}: {error}");
        }
    }
}

fn unhex_line(published: &str) -> Vec<u8> {
    let hex = published.lines().next().expect("the published bytes");
    hex.as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).expect("ASCII"), 16).expect("hex"))
        .collect()
}

/// Plan 1zs slice 15 part 3, merge A1: the decoder reads each published object in plan 1zr's form
/// of the `pilot` map (the made-up one and the two house cuts, values from the line checker's
/// replay) as the oracles' state, and encodes it back to the same bytes.
#[test]
fn the_decoder_takes_the_oracles_plan_1zr_fixtures() {
    for (name, state, published) in [
        (
            "pilot_eth",
            include_str!("../../../../check/snapshot_encoding_4_pilot_eth_state.json"),
            include_str!("../../../../check/snapshot_encoding_4_pilot_eth.hex"),
        ),
        (
            "house",
            include_str!("../../../../check/snapshot_encoding_4_house_state.json"),
            include_str!("../../../../check/snapshot_encoding_4_house.hex"),
        ),
        (
            "rehearsal_house",
            include_str!("../../../../check/snapshot_encoding_4_rehearsal_house_state.json"),
            include_str!("../../../../check/snapshot_encoding_4_rehearsal_house.hex"),
        ),
    ] {
        let bytes = unhex_line(published);
        let read = decode(&bytes).unwrap_or_else(|e| panic!("{name}: the decoder refuses: {e}"));
        assert_eq!(
            read,
            json(state),
            "{name}: the bytes hold the oracle's state"
        );
        assert_eq!(
            hex(&encode_state(&read).unwrap_or_else(|e| panic!("{name}: {e}"))),
            hex(&bytes),
            "{name}: the state encodes back to the same bytes"
        );
    }
}

/// Plan 1zs slice 15 part 3, merge A1 (3.4): each plant of plan 1zr's form in the oracle's dump
/// is refused with the text both oracles name, by the checks the decoder runs on what it reads;
/// a plant whose types still encode is refused on its bytes too.
#[test]
fn the_decoder_refuses_each_planted_plan_1zr_state() {
    let cases = oracle_cases();
    let planted: Vec<&Value> = cases
        .iter()
        .filter(|c| {
            matches!(field(c, "name"), Value::Text(n) if n.starts_with("pilot-rules "))
                && field(c, "taken") == &Value::Bool(false)
        })
        .collect();
    assert!(
        planted.len() >= 21,
        "the oracle plants {} plan 1zr states",
        planted.len()
    );
    for case in planted {
        let (Value::Text(name), Value::Text(fragment)) =
            (field(case, "name"), field(case, "fragment"))
        else {
            panic!("a plant has a name and a fragment")
        };
        let state = field(case, "state");
        let refused = encode_state(state).expect_err(name);
        assert!(refused.contains(fragment.as_str()), "{name}: {refused}");
        if let Ok(bytes) = snapshot(state, FORMAT) {
            let read = decode(&bytes).expect_err(name);
            assert!(read.contains(fragment.as_str()), "{name}: {read}");
        }
    }
}

/// Plan 1zs slice 15 part 3, merge A1 (plan 1zr check 5): a live authorization reserves its nonce
/// per network and sender, so seat A's sweep and the house's user withdrawal each hold nonce 1 on
/// ethereum-sepolia in the testnet4 and Sepolia journal at its sweep 2's send (values from the
/// line checker's replay), and the decoder takes that object and gives back its bytes.
#[test]
fn a_nonce_is_reserved_per_sender_so_a_seat_and_the_house_may_hold_the_same_one() {
    use super::{get, list, number, pair};
    let state = json(include_str!(
        "../../../../check/snapshot_encoding_4_nonce_control_state.json"
    ));
    let held: Vec<(i128, i128)> = list(get(get(&state, "pilot"), "authorizations"))
        .iter()
        .filter(|e| *get(pair(e).1, "live") == Value::Bool(true))
        .map(|e| {
            (
                number(&pair(e).0[0]),
                number(get(pair(e).1, "inputs_or_nonce")),
            )
        })
        .collect();
    assert!(
        held.len() == 2 && held[0].1 == held[1].1,
        "two operations hold one live nonce: {held:?}"
    );
    let bytes = unhex_line(include_str!(
        "../../../../check/snapshot_encoding_4_nonce_control.hex"
    ));
    let read = decode(&bytes).unwrap_or_else(|e| panic!("the decoder refuses: {e}"));
    assert_eq!(read, state, "the bytes hold the oracle's state");
    assert_eq!(
        hex(&encode_state(&read).expect("the state encodes")),
        hex(&bytes)
    );
}

/// Codex round 1 on plan 1zs slice 15 part 3, merge A1: checking an object in plan 1zr's form reads
/// each failed execution a bounded number of times, however many operations it holds. The object
/// is the rehearsal house cut with 20,000 more requested sweeps and its ended execution of sweep 68
/// replaced by 20,000 ended copies; a per-operation scan of the executions would read them 20,000
/// times each. The work is counted by a reader that exists only in this test, not timed.
#[test]
fn checking_a_large_new_form_object_reads_each_execution_a_bounded_number_of_times() {
    use super::{FORMAT, Reads, encode_state_as, get, list, number, pair, text_str};
    struct Counted(std::cell::Cell<u64>);
    impl Reads for Counted {
        fn read(&self, n: usize) {
            let n = u64::try_from(n).unwrap_or(u64::MAX);
            self.0.set(self.0.get().saturating_add(n));
        }
    }
    const MORE: i128 = 20_000;
    let plus = |a: i128, b: i128| a.checked_add(b).expect("in range");
    let mut state = json(include_str!(
        "../../../../check/snapshot_encoding_4_rehearsal_house_state.json"
    ));
    let at = number(get(get(&state, "position"), "seq"));
    let seat = text_str(pair(&list(get(get(&state, "custody"), "addresses"))[2]).1).to_owned();
    let template = json(&format!(
        r#"{{"kind":"sweep","client_id":0,"rail":"USDT/ethereum-sepolia","address":"{seat}","amount":1000000,"sweep":null,"state":"requested","attempts":[],"broadcasts":[],"completions":[],"paid_twice":[],"failures":[],"newest_broadcast":[],"resolutions":[]}}"#
    ));
    let pilot = map_mut(&mut state, "pilot");
    let houses = array_mut(map_mut(pilot, "house_operations"));
    for n in 1..=MORE {
        let mut op = template.clone();
        *map_mut(&mut op, "client_id") = Value::Int(plus(1_000, n));
        houses.push(Value::Array(vec![Value::Int(plus(at, n)), op]));
    }
    let executions = array_mut(map_mut(pilot, "executions"));
    let ended = executions
        .iter()
        .position(|x| list(x)[0] == Value::Int(68))
        .expect("sweep 68's ended execution");
    let copy = executions.remove(ended);
    for n in 1..=MORE {
        let mut x = copy.clone();
        array_mut(&mut x)[2] = Value::Int(n);
        executions.push(x);
    }
    let total = u64::try_from(executions.len()).expect("a count");
    *map_mut(map_mut(&mut state, "position"), "seq") = Value::Int(plus(plus(at, MORE), 1));
    let counted = Counted(std::cell::Cell::new(0));
    encode_state_as(&state, FORMAT, &counted).expect("the large object is taken");
    let visits = counted.0.get();
    assert!(
        visits <= total.saturating_mul(16),
        "the checks read {visits} execution entries for {total} executions and {MORE} more operations"
    );
}

/// Sets `key` in the map `v`, whether or not it holds one.
fn put(v: &mut Value, key: &str, x: Value) {
    let Value::Map(m) = v else { panic!("a map") };
    m.insert(key.to_owned(), x);
}

/// The rehearsal house cut with a long retry history on sweep 68: 20,000 more authorized and
/// prepared bumps, 20,000 broadcasts of its last one, an ended not-paid resolution of each, and an
/// ended failure whose proof names each.
fn long_retry_state(more: i128) -> Value {
    use super::{get, list, number, pair};
    let plus = |a: i128, b: i128| a.checked_add(b).expect("in range");
    let mut state = json(include_str!(
        "../../../../check/snapshot_encoding_4_rehearsal_house_state.json"
    ));
    let at = number(get(get(&state, "position"), "seq"));
    let generation = get(get(&state, "position"), "gen").clone();
    let first = plus(at, 1);
    let start = plus(first, more);
    let last = plus(more, 1);
    let sweep = list(get(get(&state, "pilot"), "house_operations"))
        .iter()
        .position(|e| number(&pair(e).0[0]) == 68)
        .expect("sweep 68");
    let send = list(get(get(&state, "pilot"), "authorizations"))
        .iter()
        .position(|e| number(&pair(e).0[0]) == 68)
        .expect("sweep 68's send");
    let position = |seq: i128| {
        let mut p = json(r#"{"seq":0}"#);
        put(&mut p, "gen", generation.clone());
        put(&mut p, "seq", Value::Int(seq));
        p
    };
    let pilot = map_mut(&mut state, "pilot");
    let auths = array_mut(map_mut(pilot, "authorizations"));
    let template = auths[send].clone();
    let tail = auths.split_off(send.checked_add(1).expect("an index"));
    for n in 2..=last {
        let mut a = template.clone();
        let entry = array_mut(&mut a);
        entry[1] = Value::Int(n);
        put(&mut entry[2], "kind", Value::Text("bump".to_owned()));
        put(&mut entry[2], "position", position(plus(first, n)));
        auths.push(a);
    }
    auths.extend(tail);
    let op = &mut array_mut(&mut array_mut(map_mut(pilot, "house_operations"))[sweep])[1];
    let prepared = array_mut(map_mut(op, "attempts"))[0].clone();
    for n in 2..=last {
        let mut a = prepared.clone();
        let entry = array_mut(&mut a);
        entry[0] = Value::Int(n);
        put(&mut entry[1], "kind", Value::Text("bump".to_owned()));
        put(&mut entry[1], "txid", Value::Text(format!("{n:064x}")));
        array_mut(map_mut(op, "attempts")).push(a);
    }
    let mut result = "broadcast";
    for _ in 0..more {
        result = if result == "broadcast" {
            "unknown"
        } else {
            "broadcast"
        };
        array_mut(map_mut(op, "broadcasts")).push(json(&format!(
            r#"{{"attempt":{last},"result":"{result}","reason":null}}"#
        )));
    }
    array_mut(map_mut(op, "newest_broadcast")).push(json(&format!(r#"[{last},"{result}"]"#)));
    for n in 2..=last {
        let mut r = json(&format!(
            r#"{{"attempt":{n},"occurrence":1,"outcome":"not_paid","block":{{"hash":"{h}","height":26404400}},"network_fee":1500000000000000,"before":"in_flight","untouched":false,"gas":{{"effective_price":30000000000,"used":50000}}}}"#,
            h = "5d".repeat(32)
        ));
        put(&mut r, "started_at", position(start));
        put(&mut r, "ended_at", position(plus(start, 1)));
        array_mut(map_mut(op, "resolutions")).push(r);
    }
    let spender = format!(
        r#"{{"block":{{"hash":"{}","height":26404401}},"gas":null,"txid":"{}"}}"#,
        "5e".repeat(32),
        "5f".repeat(32)
    );
    let proof: Vec<String> = (2..=last)
        .map(|n| format!(r#"{{"attempt":{n},"spenders":[{spender}]}}"#))
        .collect();
    array_mut(map_mut(op, "failures")).push(json(&format!(
        r#"{{"occurrence":1,"live":false,"proof":[{}],"network_fee":0}}"#,
        proof.join(",")
    )));
    put(
        map_mut(&mut state, "position"),
        "seq",
        Value::Int(plus(start, 1)),
    );
    state
}

/// Codex round 3 on plan 1zs slice 15 part 3, merge A1: checking a house operation with a long
/// retry history reads each of its attempts, broadcasts, resolutions and proof entries a bounded
/// number of times; a search per broadcast, per resolution or per proof entry would read them
/// 20,000 times each. The work is counted by a reader that exists only in this test.
#[test]
fn checking_a_long_retry_history_reads_each_entry_a_bounded_number_of_times() {
    use super::{FORMAT, Reads, encode_state_as};
    struct Counted(std::cell::Cell<u64>);
    impl Reads for Counted {
        fn read(&self, n: usize) {
            let n = u64::try_from(n).unwrap_or(u64::MAX);
            self.0.set(self.0.get().saturating_add(n));
        }
    }
    const MORE: i128 = 20_000;
    let state = long_retry_state(MORE);
    let entries = u64::try_from(MORE).expect("a count").saturating_mul(4);
    let counted = Counted(std::cell::Cell::new(0));
    encode_state_as(&state, FORMAT, &counted).expect("the long retry history is taken");
    let visits = counted.0.get();
    assert!(
        visits <= entries.saturating_mul(16),
        "the checks read {visits} entries for {entries} attempts, broadcasts, resolutions and proof entries"
    );
}

#[tokio::test]
async fn format_2_replay_keeps_the_published_hash_and_writer_refuses_format_3() {
    let records = mainnet_records();
    let (chain, book) = replay(&records[..48], &mut Free)
        .await
        .expect("format 2 replays");
    let bytes = snapshot(
        &state(chain.head(), &book).expect("state at the cut"),
        FORMAT,
    )
    .expect("encode state");
    assert_eq!(
        hex(&crate::snapshot::digest(&bytes)),
        "7a0eb50deecc42bae19130068c20e3c135483af6d1bedd34a2c9859aaa9e8d2c",
    );

    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fbx-journal/tests/record_lines_format3.json"
    ))
    .expect("format-3 fixture");
    let records: Vec<_> = fixture["lines"]
        .as_array()
        .expect("fixture lines")
        .iter()
        .take(3)
        .map(|row| Record::parse_line(row["line"].as_str().expect("line")).expect("readable"))
        .collect();
    let refused = replay(&records, &mut Free)
        .await
        .expect_err("writer refuses");
    assert!(refused.to_string().contains("record format 3"), "{refused}");
}
