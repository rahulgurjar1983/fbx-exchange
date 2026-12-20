use std::collections::BTreeMap;

use serde_json::{Value, json};

/// Plan 1zr's pilot-eth vectors: `mainnet_usdt` (journal 0) and `rehearsal_sepolia` (journal 1).
pub const PILOT_ETH: &str = include_str!("../../../fbx-journal/tests/record_lines_pilot_eth.json");

/// The rehearsal journal of the pilot-eth vectors.
pub const REHEARSAL: usize = 1;

/// The custody lease holder the journeys write as.
pub const HOLDER: &str = "00000000000000000000000000000001";

/// The record at `seq` of a pilot-eth journal, as JSON.
pub fn line(journal: usize, seq: u64) -> Value {
    let doc: Value = serde_json::from_str(PILOT_ETH).expect("the pilot-eth vectors");
    let at = usize::try_from(seq - 1).expect("a seq");
    serde_json::from_str(
        doc["journals"][journal]["lines"][at]["line"]
            .as_str()
            .expect("a line"),
    )
    .expect("a record")
}

/// The first `through` records of a pilot-eth journal.
pub fn records(journal: usize, through: usize) -> Vec<fbx_journal::Record> {
    let doc: Value = serde_json::from_str(PILOT_ETH).expect("the pilot-eth vectors");
    doc["journals"][journal]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .take(through)
        .map(|l| {
            fbx_journal::Record::parse_line(l["line"].as_str().expect("a line")).expect("a record")
        })
        .collect()
}

/// A custody client of the exchange: the binary's mutual-TLS listener or the in-process router.
pub trait Custody {
    /// Sends one call and answers its status and JSON body.
    async fn call(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Value);
    /// The journal's record at `seq`, as JSON.
    async fn line_at(&self, seq: u64) -> Value;
    /// The journal's head sequence number.
    async fn head(&self) -> u64;
}

/// The written sequence number of each vector operation id the journey has replayed.
#[derive(Debug, Default, Clone)]
pub struct Ids(pub BTreeMap<u64, u64>);

impl Ids {
    /// The written id of vector id `id`; an operation the replayed prefix holds keeps its id.
    #[must_use]
    pub fn of(&self, id: u64) -> u64 {
        self.0.get(&id).copied().unwrap_or(id)
    }
}

fn with_lease(mut body: Value, token: i64) -> Value {
    body["holder"] = json!(HOLDER);
    body["token"] = json!(token);
    body
}

fn pick(body: &Value, names: &[&str]) -> Value {
    Value::Object(
        names
            .iter()
            .map(|n| ((*n).to_owned(), body[*n].clone()))
            .collect(),
    )
}

/// The custody call that writes `record`, with its ids mapped by `ids`; `None` for a record the
/// writer writes beside a call (a `balance`).
#[must_use]
pub fn call_of(record: &Value, ids: &Ids, token: i64) -> Option<(&'static str, Value)> {
    let body = &record["body"];
    let mut mapped = body.clone();
    if let Some(id) = body["id"].as_u64() {
        mapped["id"] = json!(ids.of(id));
    }
    if let Some(sweep) = body["sweep"].as_u64() {
        mapped["sweep"] = json!(ids.of(sweep));
    }
    let (path, names): (&'static str, &[&str]) = match record["kind"].as_str()? {
        "balance" => return None,
        "sweep_requested" => (
            "/internal/v1/sweep",
            &["rail", "source", "amount", "client_id"],
        ),
        "top_up_requested" => (
            "/internal/v1/top_up",
            &["rail", "destination", "amount", "client_id", "sweep"],
        ),
        "attempt_authorized" => (
            "/internal/v1/authorize",
            &[
                "id",
                "attempt",
                "kind",
                "destination",
                "amount",
                "inputs_or_nonce",
            ],
        ),
        "withdrawal_prepared" => (
            "/internal/v1/prepared",
            &[
                "id",
                "attempt",
                "kind",
                "tx",
                "txid",
                "network_fee",
                "change",
                "expiry",
            ],
        ),
        "withdrawal_broadcast" => (
            "/internal/v1/broadcast",
            &["id", "attempt", "result", "reason"],
        ),
        "withdrawal_sent" => ("/internal/v1/sent", &["id", "attempt", "txid"]),
        "withdrawal_completed" => (
            "/internal/v1/completed",
            &["id", "attempt", "txid", "block", "network_fee", "gas"],
        ),
        "withdrawal_paid_twice" => (
            "/internal/v1/paid_twice",
            &[
                "id",
                "attempt",
                "txid",
                "block",
                "amount",
                "network_fee",
                "gas",
            ],
        ),
        "attempt_execution_failed" => (
            "/internal/v1/execution_failed",
            &["id", "attempt", "txid", "block", "gas"],
        ),
        "withdrawal_failed" => ("/internal/v1/failed", &["id", "proof", "network_fee"]),
        "withdrawal_reopened" => ("/internal/v1/reopened", &["id", "attempt", "occurrence"]),
        "deposit_credited" => (
            "/internal/v1/credit",
            &["rail", "identity", "block", "origin"],
        ),
        other => panic!("{other} is not a record the custody listener writes"),
    };
    Some((path, with_lease(pick(&mapped, names), token)))
}

/// `body` without the fields a written record may differ in from its vector: the `fence` (the
/// writing lease's token), and the ids (mapped by `ids`).
fn comparable(record: &Value, ids: &Ids) -> Value {
    let mut body = record["body"].clone();
    if let Some(map) = body.as_object_mut() {
        map.remove("fence");
        if let Some(id) = map.get("id").and_then(Value::as_u64) {
            map.insert("id".to_owned(), json!(ids.of(id)));
        }
        if let Some(sweep) = map.get("sweep").and_then(Value::as_u64) {
            map.insert("sweep".to_owned(), json!(ids.of(sweep)));
        }
    }
    json!({"account": record["account"], "body": body, "kind": record["kind"]})
}

/// Writes the vector records `from` to `through` of `journal` through the custody calls, each
/// answered 200 with `first` true and written as the vector's body, then each sent again and
/// answered with the same position, `first` false, writing nothing.
pub async fn drive<C: Custody>(
    c: &C,
    journal: usize,
    from: u64,
    through: u64,
    ids: &mut Ids,
    token: i64,
) {
    for seq in from..=through {
        let record = line(journal, seq);
        let Some((path, body)) = call_of(&record, ids, token) else {
            continue;
        };
        let (status, lease) = c
            .call(
                "POST",
                "/internal/v1/lease",
                Some(&json!({"holder": HOLDER})),
            )
            .await;
        assert_eq!(status, 200, "the holder renews its lease: {lease}");
        let (status, answer) = c.call("POST", path, Some(&body)).await;
        assert_eq!(status, 200, "record {seq} through {path}: {answer}");
        assert_eq!(
            answer["first"], true,
            "record {seq} through {path}: {answer}"
        );
        let at = answer["position"]["seq"].as_u64().expect("a position");
        if matches!(
            record["kind"].as_str(),
            Some("sweep_requested" | "top_up_requested")
        ) {
            ids.0.insert(seq, at);
        }
        let written = c.line_at(at).await;
        assert_eq!(
            comparable(&written, ids),
            comparable(&record, ids),
            "record {seq} through {path} is written as the vector's"
        );
        let head = c.head().await;
        let (status, again) = c.call("POST", path, Some(&body)).await;
        assert_eq!(
            (status, again["first"].as_bool(), &again["position"]),
            (200, Some(false), &answer["position"]),
            "record {seq} through {path}, again: {again}"
        );
        assert_eq!(
            c.head().await,
            head,
            "record {seq} through {path}: a repeat writes nothing"
        );
    }
}

/// Sends `body` to `path` once more with one field changed and requires a refusal that writes
/// nothing.
pub async fn collides<C: Custody>(c: &C, path: &str, body: &Value, field: &str, value: Value) {
    let mut other = body.clone();
    other[field] = value;
    let (status, lease) = c
        .call(
            "POST",
            "/internal/v1/lease",
            Some(&json!({"holder": HOLDER})),
        )
        .await;
    assert_eq!(status, 200, "the holder renews its lease: {lease}");
    let head = c.head().await;
    let (status, answer) = c.call("POST", path, Some(&other)).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (409, Some("refused")),
        "{path} with another {field}: {answer}"
    );
    assert_eq!(
        c.head().await,
        head,
        "{path} with another {field}: nothing is written"
    );
}

/// The custody call of vector record `seq`, with its ids mapped by `ids`.
#[must_use]
pub fn call_at(journal: usize, seq: u64, ids: &Ids, token: i64) -> (&'static str, Value) {
    call_of(&line(journal, seq), ids, token).expect("a custody record")
}

/// The journal's head among the records custody and operator calls write: every kind but those
/// the service's own schedule writes.
pub const HEAD_SQL: &str = "SELECT coalesce(max(seq), 0) FROM journal WHERE kind NOT IN \
    ('clock_sample', 'seal', 'seal_skipped', 'outcome', 'snapshot', 'segment_confirmed')";

/// The rehearsal journal's Ethereum network's chain id (plan 1zr section 3).
pub const SEPOLIA: u64 = 11_155_111;

/// The rehearsal journal's USDT token.
pub const TOKEN: &str = "0xad83cea67955006af9c6f4c478eeacaf4545271a";

/// The rehearsal journal's Ethereum house address, anvil's account 0.
pub const HOUSE: &str = "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266";

/// Seat B's deposit address on `USDT/ethereum-sepolia`, anvil's account 2.
pub const SEAT_B: &str = "0x3c44cdddb6a900fa2b585dd299e03d12fa4293bc";

/// Anvil's account 2's secret key, which signs seat B's sweeps.
pub const SEAT_B_KEY: &str = "5de4111afa1a4b94908f83103eb1f1706367c2e68ca870fc3fb9a804cdab365a";

/// The vectors' gas limit of a sweep's transaction.
pub const SWEEP_GAS: u128 = 60_000;

/// The vectors' max fee per gas.
pub const MAX_FEE: u128 = 40_000_000_000;

fn bytes_of(hex: &str) -> Vec<u8> {
    let digits = hex.strip_prefix("0x").unwrap_or(hex);
    (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&digits[i..i + 2], 16).expect("hex"))
        .collect()
}

fn hex_of(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        write!(text, "{byte:02x}").expect("writing to a string succeeds");
        text
    })
}

fn rlp_head(base: u8, length: usize) -> Vec<u8> {
    if length < 56 {
        return vec![
            base.checked_add(u8::try_from(length).expect("short"))
                .expect("a header"),
        ];
    }
    let bytes = length.to_be_bytes();
    let skip = bytes.iter().take_while(|b| **b == 0).count();
    let size = u8::try_from(bytes.len() - skip).expect("a size");
    let mut head = vec![
        base.checked_add(55)
            .and_then(|b| b.checked_add(size))
            .expect("a header"),
    ];
    head.extend_from_slice(&bytes[skip..]);
    head
}

fn rlp_string(bytes: &[u8]) -> Vec<u8> {
    if let [byte] = bytes
        && *byte < 0x80
    {
        return vec![*byte];
    }
    let mut out = rlp_head(0x80, bytes.len());
    out.extend_from_slice(bytes);
    out
}

fn rlp_uint(value: u128) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let skip = bytes.iter().take_while(|b| **b == 0).count();
    rlp_string(&bytes[skip..])
}

fn rlp_list(items: &[Vec<u8>]) -> Vec<u8> {
    let payload = items.concat();
    let mut out = rlp_head(0xc0, payload.len());
    out.extend_from_slice(&payload);
    out
}

/// The calldata of an ERC-20 `transfer` of `amount` to `to`.
#[must_use]
pub fn transfer_data(to: &str, amount: u128) -> Vec<u8> {
    let mut data = vec![0xa9, 0x05, 0x9c, 0xbb];
    data.extend([0_u8; 12]);
    data.extend(bytes_of(to));
    data.extend([0_u8; 16]);
    data.extend(amount.to_be_bytes());
    data
}

/// An EIP-1559 transaction on the rehearsal network from the key `secret` at `nonce`, paying
/// `value` wei to `to` with `data`, at gas limit `limit` and the vectors' max fee; its hex and
/// txid.
#[must_use]
pub fn signed_tx(
    secret: &str,
    nonce: u64,
    to: &str,
    value: u128,
    data: &[u8],
    limit: u128,
) -> (String, String) {
    use bitcoin::secp256k1::{Message, Secp256k1, SecretKey};
    use sha3::{Digest, Keccak256};
    let unsigned = vec![
        rlp_uint(u128::from(SEPOLIA)),
        rlp_uint(u128::from(nonce)),
        rlp_uint(2_000_000_000),
        rlp_uint(MAX_FEE),
        rlp_uint(limit),
        rlp_string(&bytes_of(to)),
        rlp_uint(value),
        rlp_string(data),
        rlp_list(&[]),
    ];
    let mut signing = vec![2_u8];
    signing.extend(rlp_list(&unsigned));
    let digest: [u8; 32] = Keccak256::digest(&signing).into();
    let key = SecretKey::from_slice(&bytes_of(secret)).expect("a key");
    let (id, compact) = Secp256k1::new()
        .sign_ecdsa_recoverable(&Message::from_digest(digest), &key)
        .serialize_compact();
    let strip = |b: &[u8]| {
        b.iter()
            .copied()
            .skip_while(|x| *x == 0)
            .collect::<Vec<u8>>()
    };
    let mut fields = unsigned;
    fields.push(rlp_uint(u128::try_from(id.to_i32()).expect("0 or 1")));
    fields.push(rlp_string(&strip(&compact[..32])));
    fields.push(rlp_string(&strip(&compact[32..])));
    let mut raw = vec![2_u8];
    raw.extend(rlp_list(&fields));
    let txid = hex_of(&Keccak256::digest(&raw));
    (hex_of(&raw), txid)
}

/// The vectors' two operator signing keys, by public key rising.
#[must_use]
pub fn operators() -> Vec<ed25519_dalek::SigningKey> {
    let doc: Value = serde_json::from_str(PILOT_ETH).expect("the pilot-eth vectors");
    let mut keys: Vec<ed25519_dalek::SigningKey> = doc["operator_secrets"]
        .as_array()
        .expect("secrets")
        .iter()
        .map(|s| {
            let bytes: [u8; 32] = bytes_of(s.as_str().expect("hex"))
                .try_into()
                .expect("32 bytes");
            ed25519_dalek::SigningKey::from_bytes(&bytes)
        })
        .collect();
    keys.sort_by_key(|k| k.verifying_key().to_bytes());
    keys
}

/// The body of an operator record of `kind` the operator tool drafts from `fields` for the
/// journal `pin` names and the keys `signers` sign; a seat address's body carries its `account`.
#[must_use]
pub fn operator_body(
    pin: &fbx_operator::Pin,
    kind: &str,
    fields: &[(&str, &str)],
    nonce: u128,
    signers: &[ed25519_dalek::SigningKey],
) -> Value {
    use ed25519_dalek::Signer;
    let fields: Vec<(String, String)> = fields
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let mut request = fbx_operator::draft(kind, &fields, pin, nonce).expect("the tool drafts it");
    let message = fbx_operator::message(&request).expect("the signed message");
    for key in signers {
        let list = request.body["operators"].as_array_mut().expect("operators");
        list.push(json!({
            "operator": hex_of(key.verifying_key().as_bytes()),
            "signature": hex_of(&key.sign(&message).to_bytes()),
        }));
        list.sort_by_key(|o| o["operator"].as_str().expect("a key").to_owned());
    }
    let mut body = request.body;
    if let Some(account) = request.account {
        body["account"] = json!(format!("{:032x}", account.get()));
    }
    body
}
