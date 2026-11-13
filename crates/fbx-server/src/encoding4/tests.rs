use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use fbx_core::AccountId;
use fbx_journal::{
    AttemptKind, Block, Body, Chain, Custody, CustodyEvent, Feed, Generation, Identity,
    OperatorKey, Rail, RailHeight, UtcMicros,
};

use super::{Value, decode, encode_state, state};
use crate::book::{Book, Tx};
use crate::ledgers::ChainReading;
use crate::writer::Request;

/// Reads JSON text into a [`Value`], keeping integers past 2^64 exact, as the oracle's Python
/// does.
fn json(text: &str) -> Value {
    let mut at = 0_usize;
    let v = parse(text.as_bytes(), &mut at);
    skip(text.as_bytes(), &mut at);
    assert_eq!(at, text.len(), "trailing text after the JSON value");
    v
}

fn skip(b: &[u8], at: &mut usize) {
    while b.get(*at).is_some_and(u8::is_ascii_whitespace) {
        *at += 1;
    }
}

fn expect(b: &[u8], at: &mut usize, c: u8) {
    skip(b, at);
    assert_eq!(b.get(*at), Some(&c), "JSON: expected {}", c as char);
    *at += 1;
}

fn string(b: &[u8], at: &mut usize) -> String {
    expect(b, at, b'"');
    let mut out = String::new();
    loop {
        let c = *b.get(*at).expect("JSON: an unterminated string");
        *at += 1;
        match c {
            b'"' => return out,
            b'\\' => {
                let e = *b.get(*at).expect("JSON: an escape");
                *at += 1;
                match e {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'r' => out.push('\r'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'u' => {
                        let hex = std::str::from_utf8(&b[*at..*at + 4]).expect("hex");
                        *at += 4;
                        let mut code = u32::from_str_radix(hex, 16).expect("a code unit");
                        if (0xd800..0xdc00).contains(&code) {
                            assert_eq!(&b[*at..*at + 2], b"\\u", "a surrogate pair");
                            let low = std::str::from_utf8(&b[*at + 2..*at + 6]).expect("hex");
                            *at += 6;
                            let low = u32::from_str_radix(low, 16).expect("a code unit");
                            code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                        }
                        out.push(char::from_u32(code).expect("a scalar value"));
                    }
                    _ => panic!("JSON: a bad escape"),
                }
            }
            _ => {
                let start = *at - 1;
                let width = match c {
                    0..=0x7f => 1,
                    0xc0..=0xdf => 2,
                    0xe0..=0xef => 3,
                    _ => 4,
                };
                out.push_str(std::str::from_utf8(&b[start..start + width]).expect("UTF-8"));
                *at = start + width;
            }
        }
    }
}

fn parse(b: &[u8], at: &mut usize) -> Value {
    skip(b, at);
    match b.get(*at).copied().expect("JSON: a value") {
        b'{' => {
            *at += 1;
            let mut map = BTreeMap::new();
            skip(b, at);
            if b.get(*at) == Some(&b'}') {
                *at += 1;
                return Value::Map(map);
            }
            loop {
                let key = string(b, at);
                expect(b, at, b':');
                map.insert(key, parse(b, at));
                skip(b, at);
                let c = b[*at];
                *at += 1;
                if c == b'}' {
                    return Value::Map(map);
                }
                assert_eq!(c, b',', "JSON: a map");
            }
        }
        b'[' => {
            *at += 1;
            let mut items = Vec::new();
            skip(b, at);
            if b.get(*at) == Some(&b']') {
                *at += 1;
                return Value::Array(items);
            }
            loop {
                items.push(parse(b, at));
                skip(b, at);
                let c = b[*at];
                *at += 1;
                if c == b']' {
                    return Value::Array(items);
                }
                assert_eq!(c, b',', "JSON: an array");
            }
        }
        b'"' => Value::Text(string(b, at)),
        b't' => {
            *at += 4;
            Value::Bool(true)
        }
        b'f' => {
            *at += 5;
            Value::Bool(false)
        }
        b'n' => {
            *at += 4;
            Value::Null
        }
        _ => {
            let start = *at;
            while b
                .get(*at)
                .is_some_and(|c| c.is_ascii_digit() || b"-+.eE".contains(c))
            {
                *at += 1;
            }
            let number = std::str::from_utf8(&b[start..*at]).expect("ASCII");
            number
                .parse::<i128>()
                .map_or_else(|_| Value::Other(number.to_owned()), Value::Int)
        }
    }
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
        let terms = Custody::new(
            vec![Rail {
                id: BTC_RAIL.to_owned(),
                minimum: 10_000,
                token: None,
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

#[test]
fn a_format_2_books_state_encodes_and_reads_back() {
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
