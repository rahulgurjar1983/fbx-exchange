#![doc = "The operator tool against a real `ssh-agent` and `ssh-keygen` (plan 1zq): every signed pilot record it builds verifies as the writer verifies it, a two-key record with one signature is refused, a record for another journal is refused before the agent is asked, and a dry run changes nothing."]

use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use base64::Engine;
use ed25519_dalek::Signer;
use fbx_journal::{Generation, OperatorKey, Record, RecordHash};
use fbx_operator::{Agent, Pin, Request};

const SECRETS: [&str; 2] = [
    "14fccbaaa7255c078b5b5e2f9a5ec60c07203b626d43ca0f45b981142b9b00d8",
    "490f5dbe7691ae36109623d12506fbbd4582b1603ac948d012cd15dbac16104d",
];

fn required(tool: &str) {
    let found = Command::new(tool)
        .arg("-h")
        .output()
        .unwrap_or_else(|e| panic!("{tool} is required for these tests: {e}"));
    drop(found);
}

fn ssh_string(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&u32::try_from(bytes.len()).expect("short").to_be_bytes());
    out.extend_from_slice(bytes);
}

/// The OpenSSH private key file and public key line of an Ed25519 key from its 32-byte secret,
/// unencrypted, as `ssh-keygen -t ed25519 -N ''` writes one.
fn openssh_key(secret_hex: &str, comment: &str) -> (String, String) {
    let seed: [u8; 32] = (0..32)
        .map(|i| u8::from_str_radix(&secret_hex[2 * i..2 * i + 2], 16).expect("hex"))
        .collect::<Vec<_>>()
        .try_into()
        .expect("32 bytes");
    let public = ed25519_dalek::SigningKey::from_bytes(&seed)
        .verifying_key()
        .to_bytes();
    let mut blob = Vec::new();
    ssh_string(&mut blob, b"ssh-ed25519");
    ssh_string(&mut blob, &public);
    let mut private = Vec::new();
    private.extend_from_slice(&[0, 0, 0, 7, 0, 0, 0, 7]);
    ssh_string(&mut private, b"ssh-ed25519");
    ssh_string(&mut private, &public);
    ssh_string(&mut private, &[seed.as_slice(), public.as_slice()].concat());
    ssh_string(&mut private, comment.as_bytes());
    let mut pad = 1_u8;
    while private.len() % 8 != 0 {
        private.push(pad);
        pad += 1;
    }
    let mut file = b"openssh-key-v1\0".to_vec();
    ssh_string(&mut file, b"none");
    ssh_string(&mut file, b"none");
    ssh_string(&mut file, b"");
    file.extend_from_slice(&1_u32.to_be_bytes());
    ssh_string(&mut file, &blob);
    ssh_string(&mut file, &private);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&file);
    let wrapped: Vec<&str> = b64
        .as_bytes()
        .chunks(70)
        .map(|c| std::str::from_utf8(c).expect("base64"))
        .collect();
    (
        format!(
            "-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n-----END OPENSSH PRIVATE KEY-----\n",
            wrapped.join("\n")
        ),
        format!(
            "ssh-ed25519 {} {comment}\n",
            base64::engine::general_purpose::STANDARD.encode(&blob)
        ),
    )
}

/// A real `ssh-agent` in its own directory holding the named operator keys, stopped on drop.
struct Harness {
    dir: tempfile::TempDir,
    agent: Child,
    socket: PathBuf,
}

impl Harness {
    fn new(keys: &[usize]) -> Self {
        required("ssh-agent");
        required("ssh-add");
        let dir = tempfile::Builder::new()
            .prefix("op")
            .tempdir()
            .expect("a directory");
        let socket = dir.path().join("a");
        let agent = Command::new("ssh-agent")
            .arg("-D")
            .arg("-a")
            .arg(&socket)
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("ssh-agent starts");
        for _ in 0..200 {
            if socket.exists() {
                break;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls every 10 ms until ssh-agent has made its socket"
            )]
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(socket.exists(), "ssh-agent made its socket");
        let h = Self { dir, agent, socket };
        for (n, secret) in SECRETS.iter().enumerate() {
            let (private, public) = openssh_key(secret, &format!("fbx-operator-{}", n + 1));
            let path = h.dir.path().join(format!("op{}", n + 1));
            std::fs::write(&path, private).expect("key file");
            std::fs::write(path.with_extension("pub"), public).expect("public key file");
            set_owner_only(&path);
            if keys.contains(&n) {
                let status = Command::new("ssh-add")
                    .arg("-q")
                    .arg(&path)
                    .env("SSH_AUTH_SOCK", &h.socket)
                    .status()
                    .expect("ssh-add runs");
                assert!(status.success(), "ssh-add took key {n}");
            }
        }
        h
    }

    fn public(&self, n: usize) -> PathBuf {
        self.dir.path().join(format!("op{}.pub", n + 1))
    }

    fn key(&self, n: usize) -> OperatorKey {
        fbx_operator::operator_key(&std::fs::read_to_string(self.public(n)).expect("pub"))
            .expect("an operator key")
    }

    fn agent(&self) -> Agent {
        Agent::new(&self.socket)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        drop(self.agent.kill());
        drop(self.agent.wait());
    }
}

fn set_owner_only(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("0600");
}

/// The mainnet vector journal's launch hash and its current generation, with its two keys.
fn vector_pin() -> Pin {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("the mainnet vectors");
    let lines = doc["journals"][0]["lines"].as_array().expect("lines");
    let parse = |v: &serde_json::Value| {
        Record::parse_line(v["line"].as_str().expect("a line")).expect("a record")
    };
    let launch = parse(&lines[0]);
    let last = parse(lines.last().expect("a last line"));
    let operators: Vec<OperatorKey> = doc["operator_secrets"]
        .as_array()
        .expect("secrets")
        .iter()
        .map(|s| {
            fbx_operator::operator_key(&openssh_key(s.as_str().expect("hex"), "k").1)
                .expect("a key")
        })
        .collect();
    let mut operators: [OperatorKey; 2] = operators.try_into().expect("two keys");
    operators.sort();
    Pin {
        launch_hash: launch.hash().expect("the launch hash"),
        generation: last.position.generation(),
        mainnet: true,
        operators,
    }
}

fn fields(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

/// One request of every kind the operator listener takes, as the tool drafts them.
fn every_kind(pin: &Pin) -> Vec<Request> {
    let drafts: Vec<(&str, Vec<(String, String)>)> = vec![
        (
            "pilot_account_enrolled",
            fields(&[
                ("account", "0000000000000000000000000000a003"),
                ("seat", "maker"),
            ]),
        ),
        (
            "owner_wallet_added",
            fields(&[
                ("rail", "BTC/bitcoin"),
                ("address", "bc1qaszr7lea5eecl0xvr6vlyz926ujlg3raajzva3"),
                ("active_at", "2026-11-30T00:00:00.000000Z"),
                ("evidence", "a BIP-322 proof"),
            ]),
        ),
        (
            "owner_wallet_removed",
            fields(&[
                ("rail", "BTC/bitcoin"),
                ("address", "bc1qjs22q3axflnc3p46jayf92vp7ejtr4mr0yyxme"),
            ]),
        ),
        (
            "house_address",
            fields(&[
                ("rail", "BTC/bitcoin"),
                ("asset", "BTC"),
                ("address", "bc1qgrpwwpudufy6ed46ysxcgcy6njtc4jukq3s3ca"),
            ]),
        ),
        ("rail_paused", fields(&[("rail", "ETH/ethereum")])),
        ("rail_resumed", fields(&[("rail", "ETH/ethereum")])),
        ("rail_closing", fields(&[("rail", "ETH/ethereum")])),
        (
            "attempt_resolved",
            fields(&[
                ("id", "27"),
                ("attempt", "1"),
                ("occurrence", "2"),
                ("outcome", "not_paid"),
                ("block.hash", &"ab".repeat(32)),
                ("block.height", "870009"),
                ("evidence", "both operators read the chain"),
            ]),
        ),
    ];
    drafts
        .into_iter()
        .enumerate()
        .map(|(n, (kind, f))| {
            fbx_operator::draft(kind, &f, pin, 0x1000 + u128::try_from(n).expect("small"))
                .unwrap_or_else(|e| panic!("{kind} drafts: {e}"))
        })
        .collect()
}

#[test]
fn every_record_the_tool_signs_through_the_agent_verifies_as_the_writer_verifies_it() {
    let pin = vector_pin();
    let h = Harness::new(&[0, 1]);
    for mut request in every_kind(&pin) {
        let one = request.kind == "rail_paused";
        let signers: &[usize] = if one { &[1] } else { &[0, 1] };
        for n in signers {
            fbx_operator::sign(&mut request, &pin, &h.agent(), &h.key(*n))
                .unwrap_or_else(|e| panic!("{}: {e}", request.kind));
        }
        fbx_operator::verify(&request, &pin)
            .unwrap_or_else(|e| panic!("{} verifies: {e}", request.kind));
        fbx_operator::event(&request)
            .expect("an event")
            .verify_mainnet_operators(&pin.operators, pin.launch_hash, pin.generation)
            .unwrap_or_else(|e| panic!("{}: the journal's own check: {e}", request.kind));
        assert_eq!(
            fbx_operator::needed(&request).expect("a count"),
            if one { 1 } else { 2 }
        );
    }
}

#[test]
fn a_two_key_record_with_one_signature_is_refused_and_a_one_key_pause_is_taken() {
    let pin = vector_pin();
    let h = Harness::new(&[0]);
    for kind in ["rail_resumed", "rail_closing"] {
        let mut request = fbx_operator::draft(kind, &fields(&[("rail", "BTC/bitcoin")]), &pin, 7)
            .expect("a draft");
        fbx_operator::sign(&mut request, &pin, &h.agent(), &h.key(0)).expect("one signature");
        let error = fbx_operator::verify(&request, &pin).expect_err("one of two signatures");
        assert!(error.to_string().contains("2 signatures"), "{error}");
        fbx_operator::sign(&mut request, &pin, &h.agent(), &h.key(1))
            .expect_err("the second key is not in this agent");
    }
    let mut pause =
        fbx_operator::draft("rail_paused", &fields(&[("rail", "BTC/bitcoin")]), &pin, 8)
            .expect("a draft");
    fbx_operator::sign(&mut pause, &pin, &h.agent(), &h.key(0)).expect("one key pauses");
    fbx_operator::verify(&pause, &pin).expect("a pause needs one signature");
    assert_eq!(pause.body["cause"], "operator");
}

#[test]
fn a_record_for_another_journal_generation_or_a_test_rail_is_refused_before_the_agent_is_asked() {
    let pin = vector_pin();
    let nowhere = Agent::new(Path::new("/nonexistent/agent.sock"));
    let key = pin.operators[0];
    let mut other_launch = pin.clone();
    other_launch.launch_hash = RecordHash::ZERO;
    let mut other_generation = pin.clone();
    other_generation.generation = Generation::new(pin.generation.get() ^ 1);
    let request = fbx_operator::draft("rail_resumed", &fields(&[("rail", "BTC/bitcoin")]), &pin, 9)
        .expect("a draft");
    for (name, mine) in [("launch", &other_launch), ("generation", &other_generation)] {
        let error = fbx_operator::sign(&mut request.clone(), mine, &nowhere, &key)
            .expect_err("another journal");
        assert!(error.to_string().contains(name), "{name}: {error}");
        assert!(
            !error.to_string().contains("agent"),
            "{name}: asked the agent: {error}"
        );
    }
    let test_rail = fbx_operator::draft(
        "rail_resumed",
        &fields(&[("rail", "BTC/bitcoin-regtest")]),
        &pin,
        10,
    );
    let error = match test_rail {
        Err(e) => e,
        Ok(mut r) => fbx_operator::sign(&mut r, &pin, &nowhere, &key).expect_err("a test rail"),
    };
    assert!(error.to_string().contains("mainnet"), "{error}");
    assert!(!error.to_string().contains("agent"), "{error}");
    let mut test_pin = pin.clone();
    test_pin.mainnet = false;
    let error = fbx_operator::draft(
        "rail_resumed",
        &fields(&[("rail", "BTC/bitcoin")]),
        &test_pin,
        11,
    )
    .expect_err("a test journal");
    assert!(error.to_string().contains("mainnet"), "{error}");
}

#[test]
fn the_plain_words_name_the_record_the_rail_the_journal_and_the_signatures_still_needed() {
    let pin = vector_pin();
    let request = fbx_operator::draft(
        "rail_resumed",
        &fields(&[("rail", "BTC/bitcoin")]),
        &pin,
        12,
    )
    .expect("a draft");
    let words = fbx_operator::describe(&request).expect("words");
    for needed in [
        "resumes",
        "BTC/bitcoin",
        "Bitcoin mainnet",
        &pin.launch_hash.to_string()[..12],
        &format!("{:032x}", pin.generation.get())[..12],
        "both operators",
        "has 0",
    ] {
        assert!(words.contains(needed), "{needed:?} missing from: {words}");
    }
}

#[test]
fn key_prints_the_journal_operator_key_of_an_openssh_public_key() {
    let h = Harness::new(&[]);
    let output = Command::new(env!("CARGO_BIN_EXE_fbx-operator"))
        .arg("key")
        .arg(h.public(0))
        .output()
        .expect("runs");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).expect("text").trim(),
        h.key(0).to_string()
    );
    assert_eq!(
        h.key(0).to_string(),
        "e7854856b004a426f694186fd7f7f0595a0a32b0d6296c3f2de6dbf669d69683",
        "the vectors' operator key"
    );
}

#[test]
fn a_dry_run_of_each_command_writes_nothing_asks_no_agent_and_sends_nothing() {
    let pin = vector_pin();
    let dir = tempfile::tempdir().expect("a directory");
    let pin_file = dir.path().join("journal.pin");
    std::fs::write(&pin_file, pin.to_json()).expect("pin");
    let out = dir.path().join("request.json");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_fbx-operator"))
            .args(args)
            .env("SSH_AUTH_SOCK", "/nonexistent/agent.sock")
            .output()
            .expect("runs")
    };
    let pin_arg = pin_file.to_str().expect("path");
    let out_arg = out.to_str().expect("path");
    let draft = run(&[
        "draft",
        "rail_resumed",
        "--pin",
        pin_arg,
        "--set",
        "rail=BTC/bitcoin",
        "--out",
        out_arg,
        "--dry-run",
    ]);
    assert!(draft.status.success(), "{draft:?}");
    assert!(!out.exists(), "a dry-run draft writes no file");
    assert!(String::from_utf8_lossy(&draft.stdout).contains("resumes"));
    let request = fbx_operator::draft("rail_paused", &fields(&[("rail", "BTC/bitcoin")]), &pin, 13)
        .expect("a draft");
    std::fs::write(&out, request.to_json()).expect("request");
    let before = std::fs::read(&out).expect("request");
    let key = dir.path().join("op1.pub");
    std::fs::write(&key, openssh_key(SECRETS[0], "k").1).expect("key");
    let sign = run(&[
        "sign",
        out_arg,
        "--pin",
        pin_arg,
        "--public-key",
        key.to_str().expect("path"),
        "--dry-run",
    ]);
    assert!(
        sign.status.success(),
        "a dry-run sign asks no agent: {sign:?}"
    );
    assert_eq!(
        std::fs::read(&out).expect("request"),
        before,
        "and changes no file"
    );
    let submit_args = |file: &str| {
        run(&[
            "submit",
            file,
            "--pin",
            pin_arg,
            "--server",
            "https://127.0.0.1:1",
            "--ca",
            "/nonexistent",
            "--cert",
            "/nonexistent",
            "--key",
            "/nonexistent",
            "--dry-run",
        ])
    };
    let unsigned = submit_args(out_arg);
    assert!(
        !unsigned.status.success(),
        "an unsigned pause is refused before it is sent, even on a dry run: {unsigned:?}"
    );
    assert!(String::from_utf8_lossy(&unsigned.stderr).contains("1 signature"));
    let h = Harness::new(&[0]);
    let mut signed = request.clone();
    fbx_operator::sign(&mut signed, &pin, &h.agent(), &h.key(0)).expect("one key");
    let signed_file = dir.path().join("signed.json");
    std::fs::write(&signed_file, signed.to_json()).expect("signed");
    let submit = submit_args(signed_file.to_str().expect("path"));
    assert!(
        submit.status.success(),
        "a dry-run submit of a signed pause reaches no server (nothing listens on port 1) and succeeds: {submit:?}"
    );
    assert!(String::from_utf8_lossy(&submit.stdout).contains("would send"));
    for output in [&draft, &sign, &unsigned, &submit] {
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!text.contains("PRIVATE KEY"), "no secret printed: {text}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_server_that_is_not_https_is_refused_before_anything_is_read_or_sent() {
    let pin = vector_pin();
    let h = Harness::new(&[0]);
    let mut pause =
        fbx_operator::draft("rail_paused", &fields(&[("rail", "BTC/bitcoin")]), &pin, 14)
            .expect("a draft");
    fbx_operator::sign(&mut pause, &pin, &h.agent(), &h.key(0)).expect("one key");
    let tls = fbx_operator::Tls {
        ca: PathBuf::from("/nonexistent"),
        cert: PathBuf::from("/nonexistent"),
        key: PathBuf::from("/nonexistent"),
    };
    let error = fbx_operator::submit(&pause, &pin, "http://127.0.0.1:1", &tls)
        .await
        .expect_err("plain http");
    assert!(error.to_string().contains("https"), "{error}");
    let error = fbx_operator::identity("http://127.0.0.1:1", &tls)
        .await
        .expect_err("plain http");
    assert!(error.to_string().contains("https"), "{error}");
}

#[test]
fn the_plain_words_show_every_field_an_operator_signs() {
    let pin = vector_pin();
    for request in every_kind(&pin) {
        let words = fbx_operator::describe(&request).expect("words");
        for (name, value) in request.body.as_object().expect("a body") {
            if name == "operators" || name == "nonce" || name == "cause" {
                continue;
            }
            let shown: Vec<String> = match value {
                serde_json::Value::Object(inner) => inner
                    .values()
                    .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
                    .collect(),
                other => vec![
                    other
                        .as_str()
                        .map_or_else(|| other.to_string(), str::to_owned),
                ],
            };
            for text in shown {
                assert!(
                    words.contains(&text),
                    "{}: {name} = {text} is not shown in: {words}",
                    request.kind
                );
            }
        }
    }
}

#[test]
fn an_agent_answer_longer_than_any_signature_is_refused_without_reading_it() {
    let dir = tempfile::Builder::new()
        .prefix("op")
        .tempdir()
        .expect("a directory");
    let socket = dir.path().join("a");
    let listener = std::os::unix::net::UnixListener::bind(&socket).expect("a socket");
    let server = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut stream, _) = listener.accept().expect("a client");
        let mut length = [0_u8; 4];
        stream.read_exact(&mut length).expect("a request length");
        let mut request = vec![0_u8; usize::try_from(u32::from_be_bytes(length)).expect("small")];
        stream.read_exact(&mut request).expect("a request");
        stream
            .write_all(&0xFFFF_FFF0_u32.to_be_bytes())
            .expect("a huge length");
        stream.write_all(&[14]).expect("one byte");
    });
    let pin = vector_pin();
    let error = Agent::new(&socket)
        .sign(&pin.operators[0], b"a message")
        .expect_err("a frame no signature needs");
    assert!(error.to_string().contains("too long"), "{error}");
    server.join().expect("the fake agent");
}

const A003: &str = "0000000000000000000000000000a003";
const A003_BTC: &str = "bc1q5qp2qq4qq2sq9gqz5qp2qq4qq2sq9gqz72pvtg";
const A003_ETH: &str = "0x7a1f2b3c4d5e60718293a4b5c6d7e8f901234567";

fn vector_bodies(kind: &str) -> Vec<(String, Generation, serde_json::Value)> {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../fbx-journal/tests/record_lines_mainnet.json"
    ))
    .expect("the mainnet vectors");
    doc["journals"][0]["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|l| serde_json::from_str::<serde_json::Value>(l["line"].as_str().expect("a line")))
        .map(|l| l.expect("a line's JSON"))
        .filter(|l| l["kind"] == kind)
        .map(|l| {
            (
                l["account"].as_str().expect("an account").to_owned(),
                Generation::new(
                    u128::from_str_radix(l["gen"].as_str().expect("a generation"), 16)
                        .expect("a generation in hex"),
                ),
                l["body"].clone(),
            )
        })
        .collect()
}

fn vector_request(kind: &str, account: &str, body: &serde_json::Value, pin: &Pin) -> Request {
    let text = |name: &str| body[name].as_str().expect(name).to_owned();
    let mut given = vec![
        ("rail".to_owned(), text("rail")),
        ("address".to_owned(), text("address")),
    ];
    if kind == "house_address" {
        given.push(("asset".to_owned(), text("asset")));
    } else {
        given.push(("account".to_owned(), account.to_owned()));
        if let Some(index) = body["index"].as_u64() {
            given.push(("index".to_owned(), index.to_string()));
        }
    }
    let nonce = u128::from_str_radix(&text("nonce"), 16).expect("a nonce");
    fbx_operator::draft(kind, &given, pin, nonce).unwrap_or_else(|e| panic!("{kind} drafts: {e}"))
}

#[test]
fn the_tool_reproduces_the_vectors_indexed_house_addresses_and_signed_seat_addresses_exactly() {
    let pin = vector_pin();
    let h = Harness::new(&[0, 1]);
    let mut seen = Vec::new();
    for kind in ["house_address", "deposit_address"] {
        let vectors = vector_bodies(kind);
        assert!(!vectors.is_empty(), "the vectors hold {kind} records");
        for (account, generation, body) in vectors {
            let pin = Pin {
                generation,
                ..pin.clone()
            };
            let mut request = vector_request(kind, &account, &body, &pin);
            for n in 0..2 {
                fbx_operator::sign(&mut request, &pin, &h.agent(), &h.key(n))
                    .unwrap_or_else(|e| panic!("{kind} signs: {e}"));
            }
            assert_eq!(
                request.body, body,
                "{kind} on {}: the body and both signatures the checker made",
                body["rail"]
            );
            fbx_operator::verify(&request, &pin)
                .unwrap_or_else(|e| panic!("{kind} on {} verifies: {e}", body["rail"]));
            seen.push((kind, body["rail"].as_str().expect("a rail").to_owned()));
        }
    }
    for wanted in [
        ("house_address", "BTC/bitcoin"),
        ("house_address", "USDT/ethereum"),
        ("house_address", "ETH/ethereum"),
        ("deposit_address", "BTC/bitcoin"),
        ("deposit_address", "USDT/ethereum"),
    ] {
        assert!(
            seen.iter().any(|(k, r)| (*k, r.as_str()) == wanted),
            "{wanted:?} is among the vectors the tool reproduced: {seen:?}"
        );
    }
}

fn seat(pin: &Pin, nonce: u128) -> Request {
    fbx_operator::draft(
        "deposit_address",
        &fields(&[
            ("account", A003),
            ("rail", "BTC/bitcoin"),
            ("address", A003_BTC),
        ]),
        pin,
        nonce,
    )
    .expect("a seat address drafts")
}

#[test]
fn a_seat_address_with_one_signature_a_strangers_signature_or_another_seats_account_is_refused() {
    let pin = vector_pin();
    let h = Harness::new(&[0, 1]);
    let mut one = seat(&pin, 0x5001);
    fbx_operator::sign(&mut one, &pin, &h.agent(), &h.key(0)).expect("one signature");
    let error = fbx_operator::verify(&one, &pin).expect_err("one of two signatures");
    assert!(
        error.to_string().contains("needs 2 signatures; it has 1"),
        "{error}"
    );
    let mut both = seat(&pin, 0x5002);
    for n in 0..2 {
        fbx_operator::sign(&mut both, &pin, &h.agent(), &h.key(n)).expect("a signature");
    }
    fbx_operator::verify(&both, &pin).expect("both operators signed this seat's address");
    let mut elsewhere: serde_json::Value =
        serde_json::from_str(&both.to_json()).expect("the request file");
    elsewhere["account"] = "0000000000000000000000000000a004".into();
    let elsewhere = Request::parse(&elsewhere.to_string()).expect("a request file");
    let error = fbx_operator::verify(&elsewhere, &pin)
        .expect_err("a signature made for one seat binds no other");
    assert!(error.to_string().contains("signature"), "{error}");
    assert_ne!(
        fbx_operator::message(&both).expect("a message"),
        fbx_operator::message(&elsewhere).expect("a message"),
        "the signed bytes name the seat"
    );
    let stranger = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
    let stranger_key = OperatorKey::from_bytes(stranger.verifying_key().to_bytes());
    let mut forged = seat(&pin, 0x5003);
    fbx_operator::sign(&mut forged, &pin, &h.agent(), &h.key(0)).expect("a real signature");
    let message = fbx_operator::message(&forged).expect("a message");
    fbx_operator::add_signature(
        &mut forged,
        stranger_key,
        stranger.sign(&message).to_bytes(),
    )
    .expect("the file takes it");
    let error = fbx_operator::verify(&forged, &pin).expect_err("a stranger's key");
    assert!(
        error.to_string().contains("unknown or invalid operator"),
        "{error}"
    );
    let nowhere = Agent::new(Path::new("/nonexistent/agent.sock"));
    let error = fbx_operator::sign(&mut seat(&pin, 0x5004), &pin, &nowhere, &stranger_key)
        .expect_err("not this journal's key");
    assert!(
        error
            .to_string()
            .contains("not one of this journal's operator keys"),
        "{error}"
    );
}

#[test]
fn the_tool_sets_a_house_address_index_and_takes_a_seat_index_only_where_the_rail_needs_one() {
    let pin = vector_pin();
    let draft =
        |kind: &str, pairs: &[(&str, &str)]| fbx_operator::draft(kind, &fields(pairs), &pin, 3);
    let refused = |result: Result<Request, fbx_operator::Error>, words: &str| {
        let error = result.expect_err(words);
        assert!(error.to_string().contains(words), "{words}: {error}");
    };
    refused(
        draft(
            "house_address",
            &[
                ("rail", "BTC/bitcoin"),
                ("asset", "BTC"),
                ("address", A003_BTC),
                ("index", "0"),
            ],
        ),
        "the tool sets a house address's index",
    );
    refused(
        draft(
            "deposit_address",
            &[
                ("account", A003),
                ("rail", "BTC/bitcoin"),
                ("address", A003_BTC),
                ("index", "1"),
            ],
        ),
        "a Bitcoin seat address has no index",
    );
    refused(
        draft(
            "deposit_address",
            &[
                ("account", A003),
                ("rail", "USDT/ethereum"),
                ("address", A003_ETH),
            ],
        ),
        "an Ethereum seat address needs its index",
    );
    refused(
        draft(
            "deposit_address",
            &[
                ("account", A003),
                ("rail", "USDT/ethereum"),
                ("address", A003_ETH),
                ("index", "0"),
            ],
        ),
        "index 0 is the house's",
    );
    refused(
        draft(
            "deposit_address",
            &[("rail", "BTC/bitcoin"), ("address", A003_BTC)],
        ),
        "a seat address needs its account",
    );
    refused(
        draft(
            "deposit_address",
            &[
                ("account", "a003"),
                ("rail", "BTC/bitcoin"),
                ("address", A003_BTC),
            ],
        ),
        "an account is 32 hex characters",
    );
    refused(
        draft(
            "pilot_account_enrolled",
            &[("account", A003), ("seat", "maker"), ("index", "1")],
        ),
        "only a house or seat address has an index",
    );
}

#[test]
fn an_ethereum_house_address_is_index_0_and_a_seat_index_is_outside_its_body_with_its_account() {
    let pin = vector_pin();
    let draft =
        |kind: &str, pairs: &[(&str, &str)]| fbx_operator::draft(kind, &fields(pairs), &pin, 3);
    let house = draft(
        "house_address",
        &[
            ("rail", "ETH/ethereum"),
            ("asset", "ETH"),
            ("address", A003_ETH),
        ],
    )
    .expect("a house address");
    assert_eq!(house.body["index"], 0, "the Ethereum house is index 0");
    let seat = draft(
        "deposit_address",
        &[
            ("account", A003),
            ("rail", "USDT/ethereum"),
            ("address", A003_ETH),
            ("index", "2"),
        ],
    )
    .expect("an Ethereum seat address");
    assert_eq!(seat.body["index"], 2);
    assert!(
        seat.body.get("account").is_none(),
        "the account is outside the body"
    );
}

#[test]
fn a_seat_address_and_an_indexed_house_address_are_shown_in_plain_words() {
    let pin = vector_pin();
    let words = fbx_operator::describe(
        &fbx_operator::draft(
            "deposit_address",
            &fields(&[
                ("account", A003),
                ("rail", "USDT/ethereum"),
                ("address", A003_ETH),
                ("index", "2"),
            ]),
            &pin,
            0x6001,
        )
        .expect("a draft"),
    )
    .expect("words");
    for shown in [A003, A003_ETH, "USDT/ethereum", "index 2", "both operators"] {
        assert!(words.contains(shown), "{shown} is in: {words}");
    }
    let house = fbx_operator::describe(
        &fbx_operator::draft(
            "house_address",
            &fields(&[
                ("rail", "BTC/bitcoin"),
                ("asset", "BTC"),
                ("address", A003_BTC),
            ]),
            &pin,
            0x6002,
        )
        .expect("a draft"),
    )
    .expect("words");
    assert!(house.contains("index null"), "{house}");
}

#[test]
fn a_seat_address_is_dry_run_like_any_record_but_is_never_posted() {
    let pin = vector_pin();
    let dir = tempfile::tempdir().expect("a directory");
    let pin_file = dir.path().join("journal.pin");
    std::fs::write(&pin_file, pin.to_json()).expect("pin");
    let out = dir.path().join("seat.json");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_fbx-operator"))
            .args(args)
            .env("SSH_AUTH_SOCK", "/nonexistent/agent.sock")
            .output()
            .expect("runs")
    };
    let pin_arg = pin_file.to_str().expect("path");
    let out_arg = out.to_str().expect("path");
    let drafted = run(&[
        "draft",
        "deposit_address",
        "--pin",
        pin_arg,
        "--set",
        &format!("account={A003}"),
        "--set",
        "rail=BTC/bitcoin",
        "--set",
        &format!("address={A003_BTC}"),
        "--out",
        out_arg,
        "--dry-run",
    ]);
    assert!(drafted.status.success(), "{drafted:?}");
    assert!(!out.exists(), "a dry-run draft writes no file");
    assert!(String::from_utf8_lossy(&drafted.stdout).contains(A003));
    let h = Harness::new(&[0, 1]);
    let mut signed = seat(&pin, 0x6003);
    for n in 0..2 {
        fbx_operator::sign(&mut signed, &pin, &h.agent(), &h.key(n)).expect("a signature");
    }
    std::fs::write(&out, signed.to_json()).expect("the signed file");
    let before = std::fs::read(&out).expect("the file");
    let key = dir.path().join("op1.pub");
    std::fs::write(&key, openssh_key(SECRETS[0], "k").1).expect("key");
    let dry_sign = run(&[
        "sign",
        out_arg,
        "--pin",
        pin_arg,
        "--public-key",
        key.to_str().expect("path"),
        "--dry-run",
    ]);
    assert!(
        dry_sign.status.success(),
        "a dry-run sign asks no agent: {dry_sign:?}"
    );
    assert_eq!(
        std::fs::read(&out).expect("the file"),
        before,
        "and changes no file"
    );
    for dry in [false, true] {
        let mut args = vec![
            "submit",
            out_arg,
            "--pin",
            pin_arg,
            "--server",
            "https://127.0.0.1:1",
            "--ca",
            "/nonexistent",
            "--cert",
            "/nonexistent",
            "--key",
            "/nonexistent",
        ];
        if dry {
            args.push("--dry-run");
        }
        let submit = run(&args);
        assert!(
            !submit.status.success(),
            "a seat address is not posted: {submit:?}"
        );
        let stderr = String::from_utf8_lossy(&submit.stderr);
        assert!(stderr.contains("address call"), "dry {dry}: {stderr}");
        assert!(
            !stderr.contains("reading"),
            "dry {dry}: reached for a file: {stderr}"
        );
    }
}
