#![doc = "Signed requests (spec 1 part 2, \"Signing a request\"): the published test vectors, the target and framing rules, and every refusal before admission."]

use fbx_api::signing::{Headers, SignError, Signed, message, sign, verify};

const SECRET: [u8; 32] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31,
];
const GEN: &str = "6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071";
const KEY: &str = "00112233445566778899aabbccddeeff";
const TS: u64 = 1_793_869_200_000;
const BODY: &[u8] = br#"{"client_id":7,"side":"buy","price":10500000,"lots":10,"tif":"gtc"}"#;

fn headers(nonce: u64, signature: String) -> Headers {
    Headers {
        key: KEY.to_owned(),
        generation: GEN.to_owned(),
        timestamp: TS.to_string(),
        nonce: nonce.to_string(),
        signature,
    }
}

#[test]
fn the_published_vectors_sign_and_verify() {
    let post = sign(
        &SECRET,
        GEN,
        TS,
        1_793_869_200_000_001,
        "POST",
        "/v1/orders",
        BODY,
    );
    assert_eq!(
        post,
        "1252049a923d4498ca93d69a64e31427ff1122d43f8fc11f15dd8c6ccaed3d64"
    );
    let get = sign(
        &SECRET,
        GEN,
        TS,
        1_793_869_200_000_002,
        "GET",
        "/v1/history?from_gen=6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071&from_seq=1&limit=100",
        b"",
    );
    assert_eq!(
        get,
        "91f21445ab91260b81c08b03ae166e8299fa23f93073ca7519afe60be18e36c9"
    );
    let m = message(
        GEN,
        "1793869200000",
        "1793869200000001",
        "POST",
        "/v1/orders",
        BODY,
    );
    assert_eq!(
        m,
        format!(
            "{GEN}\n1793869200000\n1793869200000001\nPOST\n/v1/orders\n2758400f5ebfbb3d5daea20907525e07bc3bfa04dd663852041b6840bdc2d328"
        )
        .into_bytes()
    );
}

fn checked(
    h: &Headers,
    method: &str,
    target: &str,
    body: &[u8],
    now: u64,
) -> Result<Signed, SignError> {
    verify(h, &SECRET, GEN, method, target, body, now)
}

#[test]
fn a_correct_request_verifies_and_names_its_key_and_nonce() {
    let sig = sign(&SECRET, GEN, TS, 5, "POST", "/v1/orders", BODY);
    let ok = checked(&headers(5, sig), "POST", "/v1/orders", BODY, TS + 4_999).expect("verifies");
    assert_eq!(
        ok.key,
        [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff
        ]
    );
    assert_eq!(ok.nonce, 5);
}

#[test]
fn every_refusal_before_admission_has_its_code() {
    let sig = sign(&SECRET, GEN, TS, 5, "POST", "/v1/orders", BODY);
    let good = headers(5, sig.clone());
    for (target, code) in [
        ("/v1/orders%2F1", SignError::Target),
        ("/v1/../keys", SignError::Target),
        ("/v1/history?from_seq=1&from_seq=2", SignError::Target),
        ("/v1/orders#x", SignError::Target),
        ("/v2/orders", SignError::Target),
    ] {
        assert_eq!(
            checked(&good, "POST", target, BODY, TS),
            Err(code),
            "{target}"
        );
    }
    let old = checked(&good, "POST", "/v1/orders", BODY, TS + 5_001);
    assert_eq!(old, Err(SignError::Timestamp));
    let ahead = checked(&good, "POST", "/v1/orders", BODY, TS - 5_001);
    assert_eq!(ahead, Err(SignError::Timestamp));
    let mut stale = good.clone();
    stale.generation = "c0ffee00112233445566778899aabbcc".to_owned();
    assert_eq!(
        checked(&stale, "POST", "/v1/orders", BODY, TS),
        Err(SignError::Generation)
    );
    let changed_body = checked(&good, "POST", "/v1/orders", b"{}", TS);
    assert_eq!(changed_body, Err(SignError::Signature));
    let changed_target = checked(&good, "POST", "/v1/orders/1", BODY, TS);
    assert_eq!(changed_target, Err(SignError::Signature));
    let mut short = good.clone();
    short.signature = sig[..62].to_owned();
    assert_eq!(
        checked(&short, "POST", "/v1/orders", BODY, TS),
        Err(SignError::Header)
    );
    let mut flipped = good.clone();
    let last = if sig.ends_with('0') { "1" } else { "0" };
    flipped.signature = format!("{}{last}", &sig[..63]);
    assert_eq!(
        checked(&flipped, "POST", "/v1/orders", BODY, TS),
        Err(SignError::Signature)
    );
    let mut upper = good.clone();
    upper.signature = sig.to_uppercase();
    assert_eq!(
        checked(&upper, "POST", "/v1/orders", BODY, TS),
        Err(SignError::Header)
    );
    for bad_nonce in ["0", "9007199254740992", "-1", "1e3", ""] {
        let mut h = good.clone();
        h.nonce = bad_nonce.to_owned();
        assert_eq!(
            checked(&h, "POST", "/v1/orders", BODY, TS),
            Err(SignError::Header),
            "{bad_nonce}"
        );
    }
    let mut bad_key = good;
    bad_key.key = "not hex".to_owned();
    assert_eq!(
        checked(&bad_key, "POST", "/v1/orders", BODY, TS),
        Err(SignError::Header)
    );
}
