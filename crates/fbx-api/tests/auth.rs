#![doc = "The `/auth/` proxy in front of Kratos (spec 1 part 2, \"Identity: Ory Kratos\", items 2 and 3), against a stub Kratos that records what reaches it."]

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use fbx_api::auth::{Call, Holdings, Kratos, Limits, Proxy, Reply, Transport};
use fbx_api::sign_up::{Ceilings, Count, Open, OpenLimits};
use serde_json::{Value, json};
use tower::ServiceExt;

#[derive(Clone, Debug)]
struct Seen {
    method: Method,
    target: String,
    headers: HeaderMap,
    body: Vec<u8>,
}

const IDENTITY: &str = "0e0db065-4e6d-4b0a-a26e-2d9d9eac20ca";

type Answer = Arc<dyn Fn(&Seen) -> Response + Send + Sync>;

struct Stub {
    seen: Arc<Mutex<Vec<Seen>>>,
    url: String,
}

impl Stub {
    async fn start(answer: Answer) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let app = Router::new().fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
                let log = Arc::clone(&log);
                let answer = Arc::clone(&answer);
                async move {
                    let s = Seen {
                        method,
                        target: uri
                            .path_and_query()
                            .map(ToString::to_string)
                            .unwrap_or_default(),
                        headers,
                        body: body.to_vec(),
                    };
                    log.lock().expect("the log").push(s.clone());
                    answer(&s)
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let url = format!("http://{}", listener.local_addr().expect("an address"));
        tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });
        Self { seen, url }
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().expect("the log").clone()
    }

    fn targets(&self) -> Vec<String> {
        self.seen()
            .into_iter()
            .map(|s| format!("{} {}", s.method, s.target))
            .collect()
    }
}

#[derive(Debug)]
struct Held {
    held: bool,
    started: tokio::time::Instant,
}

impl Held {
    fn new(held: bool) -> Self {
        Self {
            held,
            started: tokio::time::Instant::now(),
        }
    }
}

impl Holdings for Held {
    fn holds_account<'a>(
        &'a self,
        _identity: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, String>> + Send + 'a>>
    {
        let held = self.held;
        Box::pin(async move { Ok(held) })
    }

    fn monotonic(&self) -> std::time::Duration {
        self.started.elapsed()
    }
}

struct Front {
    url: String,
    client: reqwest::Client,
}

impl Front {
    async fn start(public: &Stub, admin: &Stub) -> Self {
        Self::holding(public, admin, false).await
    }

    async fn holding(public: &Stub, admin: &Stub, held: bool) -> Self {
        Self::configured(public, admin, held, None).await
    }

    async fn configured(
        public: &Stub,
        admin: &Stub,
        held: bool,
        invites: Option<&std::path::Path>,
    ) -> Self {
        let proxy = Proxy::new(
            Kratos {
                public: public.url.parse().expect("a URL"),
                admin: admin.url.parse().expect("a URL"),
            },
            Arc::new(Held::new(held)),
        )
        .expect("the proxy builds");
        let proxy = if let Some(path) = invites {
            proxy.with_invites(path.to_owned()).expect("invites load")
        } else {
            proxy
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let url = format!("http://{}", listener.local_addr().expect("an address"));
        let app = proxy
            .router()
            .into_make_service_with_connect_info::<std::net::SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await.expect("the proxy serves") });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("a client");
        Self { url, client }
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = self.client.request(method, format!("{}{path}", self.url));
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let r = req
            .body(body.to_vec())
            .send()
            .await
            .expect("the proxy answers");
        let status = r.status();
        let headers = r.headers().clone();
        (status, headers, r.bytes().await.expect("a body").to_vec())
    }

    async fn get(&self, path: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        self.send(
            Method::GET,
            path,
            &[("cookie", "ory_kratos_session=abc")],
            b"",
        )
        .await
    }

    async fn post_json(&self, path: &str, body: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        self.send(
            Method::POST,
            path,
            &[
                ("content-type", "application/json"),
                ("cookie", "ory_kratos_session=abc"),
            ],
            body.as_bytes(),
        )
        .await
    }
}

fn json_answer(status: StatusCode, body: &Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

fn ok_flow() -> Answer {
    Arc::new(|_| {
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/json"),
                (
                    header::SET_COOKIE,
                    "csrf_token_x=t; Path=/; HttpOnly; SameSite=Lax",
                ),
            ],
            json!({"id": "flow-1", "ui": {"nodes": []}}).to_string(),
        )
            .into_response()
    })
}

fn session(aal: &str) -> Value {
    json!({"id": "s-1", "active": true, "authenticator_assurance_level": aal, "identity": {"id": IDENTITY}})
}

fn whoami(aal: &'static str) -> Answer {
    Arc::new(move |s| {
        if s.target.starts_with("/sessions/whoami") {
            json_answer(StatusCode::OK, &session(aal))
        } else if s.target.starts_with("/self-service/login/browser") {
            json_answer(StatusCode::OK, &json!({"id": "aal2-flow"}))
        } else {
            json_answer(StatusCode::OK, &json!({"state": "success"}))
        }
    })
}

fn identity(credentials: &'static [&'static str]) -> Answer {
    Arc::new(move |s| {
        if s.target == format!("/admin/identities/{IDENTITY}") {
            let creds: serde_json::Map<String, Value> = credentials
                .iter()
                .map(|c| {
                    (
                        (*c).to_owned(),
                        json!({"type": c, "identifiers": ["victim@example.test"]}),
                    )
                })
                .collect();
            json_answer(
                StatusCode::OK,
                &json!({"id": IDENTITY, "credentials": creds}),
            )
        } else {
            json_answer(StatusCode::NOT_FOUND, &json!({"error": {"code": 404}}))
        }
    })
}

fn code(body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body).expect("JSON")["code"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test]
async fn a_flow_submission_that_is_not_a_json_object_is_refused_and_reaches_nothing() {
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = Front::start(&public, &admin).await;
    for (kind, body) in [
        (
            "application/x-www-form-urlencoded",
            "method=password&identifier=a",
        ),
        ("text/plain", "{\"method\":\"password\"}"),
        ("application/json", "[1]"),
        ("application/json", "\"x\""),
        ("application/json", "{\"method\":"),
    ] {
        let (status, _, answer) = front
            .send(
                Method::POST,
                "/auth/self-service/login?flow=f",
                &[("content-type", kind)],
                body.as_bytes(),
            )
            .await;
        assert_eq!(
            (status, code(&answer).as_str()),
            (StatusCode::BAD_REQUEST, "body"),
            "{kind} {body}"
        );
    }
    let (status, _, answer) = front
        .send(
            Method::POST,
            "/auth/self-service/registration?flow=f",
            &[],
            b"{}",
        )
        .await;
    assert_eq!(
        (status, code(&answer).as_str()),
        (StatusCode::BAD_REQUEST, "body"),
        "no content type"
    );
    assert!(
        public.seen().is_empty(),
        "nothing reached Kratos: {:?}",
        public.targets()
    );
    assert!(
        admin.seen().is_empty(),
        "nothing reached the admin API: {:?}",
        admin.targets()
    );
}

#[tokio::test]
async fn a_flow_submission_reaches_kratos_as_the_proxy_own_bytes_and_its_answer_comes_back() {
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = Front::start(&public, &admin).await;
    let (status, headers, body) = front
        .send(
            Method::POST,
            "/auth/self-service/login?flow=f-1",
            &[
                ("content-type", "application/json; charset=utf-8"),
                ("cookie", "ory_kratos_session=abc; csrf_token_x=t"),
                ("authorization", "Bearer x"),
                ("x-forwarded-for", "203.0.113.9"),
                ("origin", "http://127.0.0.1:8080"),
            ],
            b"{ \"password\" : \"p\",\n \"method\": \"password\", \"identifier\":\"a@example.test\" }",
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).expect("JSON")["id"],
        "flow-1"
    );
    assert_eq!(
        headers
            .get_all(header::SET_COOKIE)
            .iter()
            .collect::<Vec<_>>(),
        ["csrf_token_x=t; Path=/; HttpOnly; SameSite=Lax"],
        "Kratos's Set-Cookie comes back"
    );
    let seen = public.seen();
    assert_eq!(seen.len(), 1, "{:?}", public.targets());
    let s = &seen[0];
    assert_eq!(
        (s.method.as_str(), s.target.as_str()),
        ("POST", "/self-service/login?flow=f-1")
    );
    let parsed: Value = serde_json::from_slice(
        b"{\"password\":\"p\",\"method\":\"password\",\"identifier\":\"a@example.test\"}",
    )
    .expect("JSON");
    assert_eq!(
        s.body,
        serde_json::to_vec(&parsed).expect("bytes"),
        "the proxy re-serialises the body"
    );
    assert_eq!(
        s.headers
            .get(header::CONTENT_TYPE)
            .map(axum::http::HeaderValue::as_bytes),
        Some(&b"application/json"[..])
    );
    assert_eq!(
        s.headers
            .get(header::ACCEPT)
            .map(axum::http::HeaderValue::as_bytes),
        Some(&b"application/json"[..])
    );
    assert_eq!(
        s.headers
            .get(header::COOKIE)
            .map(axum::http::HeaderValue::as_bytes),
        Some(&b"ory_kratos_session=abc; csrf_token_x=t"[..])
    );
    for dropped in ["authorization", "x-forwarded-for", "origin"] {
        assert!(
            s.headers.get(dropped).is_none(),
            "{dropped} is not forwarded"
        );
    }
    assert!(
        admin.seen().is_empty(),
        "a login submission makes no admin call"
    );
}

#[tokio::test]
async fn sign_up_and_sign_in_flows_pass_without_a_session_and_make_no_other_call() {
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = Front::start(&public, &admin).await;
    let mut want = Vec::new();
    for kind in ["registration", "login", "verification"] {
        for (method, path, body) in [
            (Method::GET, format!("/self-service/{kind}/browser"), ""),
            (
                Method::GET,
                format!("/self-service/{kind}/flows?id=f-1"),
                "",
            ),
            (
                Method::POST,
                format!("/self-service/{kind}?flow=f-1"),
                if kind == "login" {
                    "{\"method\":\"password\",\"identifier\":\"a@x.test\",\"password\":\"p\"}"
                } else {
                    "{\"method\":\"password\"}"
                },
            ),
        ] {
            let headers: &[(&str, &str)] = if method == Method::POST {
                &[("content-type", "application/json")]
            } else {
                &[]
            };
            let (status, _, _) = front
                .send(
                    method.clone(),
                    &format!("/auth{path}"),
                    headers,
                    body.as_bytes(),
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{method} {path}");
            want.push(format!("{method} {path}"));
        }
    }
    assert_eq!(
        public.targets(),
        want,
        "each reached Kratos once, with no whoami before it"
    );
    assert!(admin.seen().is_empty());
}

#[tokio::test]
async fn the_login_flow_keeps_its_aal_query() {
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = Front::start(&public, &admin).await;
    let (status, _, _) = front
        .get("/auth/self-service/login/browser?aal=aal2&refresh=true")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        public.targets(),
        ["GET /self-service/login/browser?aal=aal2&refresh=true"]
    );
}

#[tokio::test]
async fn anything_off_the_table_is_404_and_reaches_nothing() {
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = Front::start(&public, &admin).await;
    for (method, path) in [
        (Method::GET, "/auth/admin/identities"),
        (Method::GET, "/auth/self-service/recovery/browser"),
        (Method::GET, "/auth/self-service/registration/api"),
        (Method::GET, "/auth/self-service/login/api"),
        (Method::GET, "/auth/health/ready"),
        (Method::GET, "/auth/schemas/fbx"),
        (Method::GET, "/auth/sessions"),
        (Method::DELETE, "/auth/sessions/whoami"),
        (Method::PUT, "/auth/self-service/login?flow=f"),
        (
            Method::GET,
            "/auth/self-service/login/browser/../../../admin/identities",
        ),
        (Method::GET, "/auth/../admin/identities"),
        (Method::GET, "/auth/self-service/logout/api"),
    ] {
        let (status, _, _) = front.send(method.clone(), path, &[], b"").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
    }
    assert!(public.seen().is_empty(), "{:?}", public.targets());
    assert!(admin.seen().is_empty(), "{:?}", admin.targets());
}

#[tokio::test]
async fn logout_and_whoami_go_to_kratos_as_they_are() {
    let public = Stub::start(Arc::new(|s| {
        if s.target.starts_with("/sessions/whoami") {
            json_answer(
                StatusCode::UNAUTHORIZED,
                &json!({"error": {"id": "session_inactive", "code": 401}}),
            )
        } else {
            json_answer(StatusCode::OK, &json!({"logout_token": "t"}))
        }
    }))
    .await;
    let admin = Stub::start(identity(&[])).await;
    let front = Front::start(&public, &admin).await;
    let (status, _, body) = front.get("/auth/sessions/whoami").await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "no session: Kratos's own answer"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&body).expect("JSON")["error"]["id"],
        "session_inactive"
    );
    assert_eq!(
        front.get("/auth/self-service/logout/browser").await.0,
        StatusCode::OK
    );
    assert_eq!(
        front.get("/auth/self-service/logout?token=t").await.0,
        StatusCode::OK
    );
    assert_eq!(
        public.targets(),
        [
            "GET /sessions/whoami",
            "GET /self-service/logout/browser",
            "GET /self-service/logout?token=t"
        ]
    );
}

#[tokio::test]
async fn an_aal1_session_that_must_step_up_gets_403_aal_with_an_aal2_login_flow() {
    let public = Stub::start(Arc::new(|s| {
        if s.target.starts_with("/self-service/login/browser") {
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "application/json"),
                    (header::SET_COOKIE, "csrf_token_x=step; Path=/; HttpOnly; SameSite=Lax"),
                ],
                json!({"id": "aal2-flow", "requested_aal": "aal2"}).to_string(),
            )
                .into_response()
        } else {
            json_answer(
                StatusCode::FORBIDDEN,
                &json!({"error": {"id": "session_aal2_required", "code": 403}, "redirect_browser_to": "x"}),
            )
        }
    }))
    .await;
    let admin = Stub::start(identity(&["password", "totp"])).await;
    let front = Front::start(&public, &admin).await;
    for path in [
        "/auth/sessions/whoami",
        "/auth/self-service/settings/browser",
        "/auth/self-service/settings/flows?id=s-1",
    ] {
        let (status, headers, body) = front.get(path).await;
        let v: Value = serde_json::from_slice(&body).expect("JSON");
        assert_eq!(
            (status, v["code"].as_str(), v["flow"].as_str()),
            (StatusCode::FORBIDDEN, Some("aal"), Some("aal2-flow")),
            "{path}: {v}"
        );
        assert_eq!(
            headers
                .get_all(header::SET_COOKIE)
                .iter()
                .collect::<Vec<_>>(),
            ["csrf_token_x=step; Path=/; HttpOnly; SameSite=Lax"],
            "{path}: the AAL2 flow's cookie comes back"
        );
    }
    let targets = public.targets();
    assert_eq!(
        targets
            .iter()
            .filter(|t| *t == "GET /self-service/login/browser?aal=aal2")
            .count(),
        3,
        "{targets:?}"
    );
    let step = public
        .seen()
        .into_iter()
        .find(|s| s.target.starts_with("/self-service/login/browser"))
        .expect("a step-up");
    assert_eq!(
        step.headers
            .get(header::COOKIE)
            .map(axum::http::HeaderValue::as_bytes),
        Some(&b"ory_kratos_session=abc"[..]),
        "the step-up flow is started for the caller's session"
    );
}

#[tokio::test]
async fn whoami_and_the_settings_flow_pass_when_kratos_allows_them() {
    let public = Stub::start(whoami("aal1")).await;
    let admin = Stub::start(identity(&["password"])).await;
    let front = Front::start(&public, &admin).await;
    assert_eq!(front.get("/auth/sessions/whoami").await.0, StatusCode::OK);
    assert_eq!(
        front.get("/auth/self-service/settings/browser").await.0,
        StatusCode::OK
    );
    assert_eq!(
        front
            .get("/auth/self-service/settings/flows?id=s-1")
            .await
            .0,
        StatusCode::OK
    );
}

async fn settings(
    aal: &'static str,
    credentials: &'static [&'static str],
    body: Value,
) -> (StatusCode, String, Vec<String>) {
    let public = Stub::start(whoami(aal)).await;
    let admin = Stub::start(identity(credentials)).await;
    let front = Front::start(&public, &admin).await;
    let (status, _, answer) = front
        .post_json("/auth/self-service/settings?flow=s-1", &body.to_string())
        .await;
    let submitted = public
        .targets()
        .into_iter()
        .filter(|t| t.starts_with("POST "))
        .collect();
    let code = serde_json::from_slice::<Value>(&answer)
        .ok()
        .and_then(|v| v["code"].as_str().map(str::to_owned))
        .unwrap_or_default();
    (status, code, submitted)
}

const SUBMITTED: &str = "POST /self-service/settings?flow=s-1";

#[tokio::test]
async fn an_aal1_session_may_add_totp_only_while_the_identity_has_none() {
    let add = json!({"method": "totp", "totp_code": "123456", "csrf_token": "t"});
    let (status, _, sent) = settings("aal1", &["password"], add.clone()).await;
    assert_eq!(
        (status, sent),
        (StatusCode::OK, vec![SUBMITTED.to_owned()]),
        "first TOTP at AAL1"
    );
    let (status, code, sent) = settings("aal1", &["password", "totp"], add).await;
    assert_eq!(
        (status, code.as_str(), sent.len()),
        (StatusCode::FORBIDDEN, "aal", 0),
        "a second TOTP at AAL1"
    );
}

#[tokio::test]
async fn an_aal1_session_may_do_nothing_else_in_settings() {
    for body in [
        json!({"method": "password", "password": "new", "csrf_token": "t"}),
        json!({"method": "profile", "traits": {"email": "b@example.test"}, "csrf_token": "t"}),
        json!({"method": "totp", "totp_unlink": true, "csrf_token": "t"}),
        json!({"method": "totp", "totp_code": "123456", "totp_unlink": true, "csrf_token": "t"}),
        json!({"method": "totp", "csrf_token": "t"}),
    ] {
        let (status, code, sent) = settings("aal1", &["password"], body.clone()).await;
        assert_eq!(
            (status, code.as_str(), sent.len()),
            (StatusCode::FORBIDDEN, "aal", 0),
            "{body}"
        );
    }
}

#[tokio::test]
async fn a_settings_submission_must_name_one_known_method_and_only_its_fields() {
    for aal in ["aal1", "aal2"] {
        for body in [
            json!({"csrf_token": "t"}),
            json!({"csrf_token": "t", "totp_unlink": true}),
            json!({"method": "", "csrf_token": "t", "totp_unlink": true}),
            json!({"method": "password", "password": "new", "totp_unlink": true, "csrf_token": "t"}),
            json!({"method": "profile", "traits": {}, "totp_code": "123456", "csrf_token": "t"}),
            json!({"method": "totp", "TOTP_UNLINK": true, "csrf_token": "t"}),
            json!({"method": "totp", "totp_code": "123456", "Totp_Unlink": true, "csrf_token": "t"}),
            json!({"method": "TOTP", "totp_unlink": true, "csrf_token": "t"}),
            json!({"method": "totp", "totp_code": "123456", "csrf_token": "t", "transient_payload": {}}),
            json!({"method": "lookup_secret", "lookup_secret_disable": true, "csrf_token": "t"}),
            json!({"method": "webauthn", "webauthn_register": "{}", "csrf_token": "t"}),
            json!({"method": "webauthn", "webauthn_remove": "k-1", "csrf_token": "t"}),
            json!({"method": "passkey", "passkey_register": "{}", "csrf_token": "t"}),
            json!({"method": "oidc", "unlink": "google", "csrf_token": "t"}),
            json!({"method": 1, "csrf_token": "t"}),
        ] {
            let (status, code, sent) = settings(aal, &["password", "totp"], body.clone()).await;
            assert_eq!(
                (status, code.as_str(), sent.len()),
                (StatusCode::BAD_REQUEST, "body", 0),
                "{aal}: {body}"
            );
        }
    }
}

#[tokio::test]
async fn an_aal2_session_may_change_settings_but_never_remove_the_last_second_factor() {
    for body in [
        json!({"method": "password", "password": "new", "csrf_token": "t"}),
        json!({"method": "profile", "traits": {"email": "b@example.test"}, "csrf_token": "t"}),
        json!({"method": "totp", "totp_unlink": false, "totp_code": "123456", "csrf_token": "t"}),
    ] {
        let (status, _, sent) = settings("aal2", &["password", "totp"], body.clone()).await;
        assert_eq!(
            (status, sent),
            (StatusCode::OK, vec![SUBMITTED.to_owned()]),
            "{body}"
        );
    }
    let unlink = json!({"method": "totp", "totp_unlink": true, "csrf_token": "t"});
    for held in [
        &["password", "totp"][..],
        &["password", "totp", "lookup_secret"][..],
    ] {
        let creds: &'static [&'static str] = if held.len() == 2 {
            &["password", "totp"]
        } else {
            &["password", "totp", "lookup_secret"]
        };
        let (status, code, sent) = settings("aal2", creds, unlink.clone()).await;
        assert_eq!(
            (status, code.as_str(), sent.len()),
            (StatusCode::FORBIDDEN, "aal", 0),
            "TOTP is the last second factor this stack offers: {held:?}"
        );
    }
}

#[tokio::test]
async fn a_settings_submission_with_no_session_reaches_nothing() {
    let public = Stub::start(Arc::new(|s| {
        if s.target.starts_with("/sessions/whoami") {
            json_answer(
                StatusCode::UNAUTHORIZED,
                &json!({"error": {"id": "session_inactive", "code": 401}}),
            )
        } else {
            json_answer(StatusCode::OK, &json!({}))
        }
    }))
    .await;
    let admin = Stub::start(identity(&["password"])).await;
    let front = Front::start(&public, &admin).await;
    let (status, _, _) = front
        .post_json(
            "/auth/self-service/settings?flow=s-1",
            "{\"method\":\"totp\",\"totp_code\":\"123456\"}",
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        public.targets(),
        ["GET /sessions/whoami"],
        "only the whoami"
    );
    assert!(admin.seen().is_empty());
}

#[tokio::test]
async fn a_silent_kratos_over_http_is_503() {
    let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let quiet = format!("http://{}", silent.local_addr().expect("an address"));
    let admin = Stub::start(identity(&[])).await;
    let front = Front::start(
        &Stub {
            seen: Arc::clone(&admin.seen),
            url: quiet,
        },
        &admin,
    )
    .await;
    let (status, _, body) = tokio::time::timeout(
        fbx_budget::ANSWER_WAIT * 3,
        front.get("/auth/self-service/login/browser"),
    )
    .await
    .expect("the proxy answers a silent Kratos");
    assert_eq!(
        (status, code(&body).as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
    );
    drop(silent);
}

async fn raw(addr: &str, request: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let host = addr.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host)
        .await
        .expect("the proxy");
    stream.write_all(request.as_bytes()).await.expect("sent");
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.expect("read");
    String::from_utf8_lossy(&answer).into_owned()
}

#[tokio::test]
async fn raw_paths_off_the_table_are_404_and_reach_nothing() {
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = Front::start(&public, &admin).await;
    for line in [
        "GET /auth/self-service/login/browser/../../../admin/identities HTTP/1.1",
        "GET /auth/self-service/../admin/identities HTTP/1.1",
        "GET /auth/./sessions/whoami HTTP/1.1",
        "GET /auth/self-service%2Flogin%2Fbrowser HTTP/1.1",
        "GET /auth/self-service/login%2Fbrowser HTTP/1.1",
        "GET /auth//self-service/login/browser HTTP/1.1",
        "GET /auth/self-service//login/browser HTTP/1.1",
        "GET /auth/self-service/login/browser/ HTTP/1.1",
        "GET /auth/Self-Service/Login/Browser HTTP/1.1",
        "GET /auth/sessions/whoami/ HTTP/1.1",
        "HEAD /auth/self-service/login/browser HTTP/1.1",
        "OPTIONS /auth/self-service/login/browser HTTP/1.1",
        "GET /AUTH/self-service/login/browser HTTP/1.1",
    ] {
        let answer = raw(
            &front.url,
            &format!("{line}\r\nHost: x\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert!(
            answer.starts_with("HTTP/1.1 404") || answer.starts_with("HTTP/1.1 405"),
            "{line}: {}",
            answer.lines().next().unwrap_or_default()
        );
    }
    assert!(public.seen().is_empty(), "{:?}", public.targets());
}

#[tokio::test]
async fn an_auth_answer_carries_only_its_type_its_cookies_and_no_store() {
    let public = Stub::start(Arc::new(|_| {
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/json"),
                (
                    header::SET_COOKIE,
                    "csrf_token_x=t; Path=/; HttpOnly; SameSite=Lax",
                ),
                (header::LOCATION, "https://elsewhere.example/"),
                (header::CACHE_CONTROL, "public, max-age=600"),
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
                (header::HeaderName::from_static("x-kratos-internal"), "1"),
            ],
            json!({"id": "flow-1"}).to_string(),
        )
            .into_response()
    }))
    .await;
    let admin = Stub::start(identity(&[])).await;
    let front = Front::start(&public, &admin).await;
    for path in [
        "/auth/self-service/login/browser",
        "/auth/sessions/whoami",
        "/auth/admin/identities",
    ] {
        let (_, headers, _) = front.get(path).await;
        let mut names: Vec<&str> = headers.keys().map(header::HeaderName::as_str).collect();
        names.sort_unstable();
        names.dedup();
        for name in &names {
            assert!(
                [
                    "cache-control",
                    "content-length",
                    "content-type",
                    "date",
                    "set-cookie"
                ]
                .contains(name),
                "{path}: {name} must not come back"
            );
        }
        assert_eq!(
            headers
                .get_all(header::CACHE_CONTROL)
                .iter()
                .collect::<Vec<_>>(),
            ["no-store"],
            "{path}: every /auth answer is no-store"
        );
    }
}

#[tokio::test]
async fn every_cookie_header_reaches_kratos() {
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = Front::start(&public, &admin).await;
    let answer = raw(
        &front.url,
        "GET /auth/self-service/login/browser HTTP/1.1\r\nHost: x\r\nCookie: ory_kratos_session=abc\r\nCookie: csrf_token_x=t\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let seen = public.seen();
    assert_eq!(
        seen[0]
            .headers
            .get_all(header::COOKIE)
            .iter()
            .map(|v| v.to_str().expect("text"))
            .collect::<Vec<_>>()
            .join("; "),
        "ory_kratos_session=abc; csrf_token_x=t"
    );
}

#[tokio::test]
async fn no_second_factor_is_removed_until_spec_3_and_aal1_carries_no_unlink_at_all() {
    let unlink = json!({"method": "totp", "totp_unlink": true, "csrf_token": "t"});
    for creds in [
        &["password", "totp", "webauthn"][..],
        &["password", "totp", "passkey"][..],
    ] {
        let held: &'static [&'static str] = if creds.contains(&"webauthn") {
            &["password", "totp", "webauthn"]
        } else {
            &["password", "totp", "passkey"]
        };
        let (status, code, sent) = settings("aal2", held, unlink.clone()).await;
        assert_eq!(
            (status, code.as_str(), sent.len()),
            (StatusCode::FORBIDDEN, "aal", 0),
            "{held:?}"
        );
    }
    for value in [json!(false), Value::Null] {
        let body = json!({"method": "totp", "totp_code": "123456", "totp_unlink": value, "csrf_token": "t"});
        let (status, code, sent) = settings("aal1", &["password"], body.clone()).await;
        assert_eq!(
            (status, code.as_str(), sent.len()),
            (StatusCode::FORBIDDEN, "aal", 0),
            "{body}"
        );
    }
}

#[tokio::test]
async fn a_settings_submission_reaches_kratos_with_its_flow_alone() {
    let public = Stub::start(whoami("aal2")).await;
    let admin = Stub::start(identity(&["password", "totp"])).await;
    let front = Front::start(&public, &admin).await;
    let (status, _, _) = front
        .post_json(
            "/auth/self-service/settings?flow=s-1&return_to=https%3A%2F%2Felsewhere.example&method=oidc",
            "{\"method\":\"password\",\"password\":\"new\",\"csrf_token\":\"t\"}",
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let posted: Vec<String> = public
        .targets()
        .into_iter()
        .filter(|t| t.starts_with("POST "))
        .collect();
    assert_eq!(posted, [SUBMITTED]);
    let (status, _, _) = front
        .post_json(
            "/auth/self-service/settings?return_to=x",
            "{\"method\":\"password\",\"password\":\"new\"}",
        )
        .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a settings submission names its flow"
    );
}

#[tokio::test]
async fn the_bare_auth_paths_are_the_proxy_own_404() {
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = Front::start(&public, &admin).await;
    for path in ["/auth", "/auth/"] {
        let (status, headers, _) = front.get(path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .map(axum::http::HeaderValue::as_bytes),
            Some(&b"no-store"[..]),
            "{path}"
        );
    }
}

fn stepping(aal: &'static str) -> Answer {
    Arc::new(move |s| {
        if s.target.starts_with("/sessions/whoami") {
            json_answer(StatusCode::OK, &session(aal))
        } else if s.target.starts_with("/self-service/login/browser") {
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "application/json"),
                    (
                        header::SET_COOKIE,
                        "csrf_token_x=step; Path=/; HttpOnly; SameSite=Lax",
                    ),
                ],
                json!({"id": "aal2-flow"}).to_string(),
            )
                .into_response()
        } else {
            json_answer(StatusCode::OK, &json!({"state": "success"}))
        }
    })
}

#[tokio::test]
async fn an_aal1_settings_refusal_carries_the_aal2_flow_and_its_cookie() {
    let public = Stub::start(stepping("aal1")).await;
    let admin = Stub::start(identity(&["password"])).await;
    let front = Front::start(&public, &admin).await;
    let (status, headers, body) = front
        .post_json(
            "/auth/self-service/settings?flow=s-1",
            "{\"method\":\"password\",\"password\":\"new\",\"csrf_token\":\"t\"}",
        )
        .await;
    let v: Value = serde_json::from_slice(&body).expect("JSON");
    assert_eq!(
        (status, v["code"].as_str(), v["flow"].as_str()),
        (StatusCode::FORBIDDEN, Some("aal"), Some("aal2-flow")),
        "{v}"
    );
    assert_eq!(
        headers
            .get_all(header::SET_COOKIE)
            .iter()
            .collect::<Vec<_>>(),
        ["csrf_token_x=step; Path=/; HttpOnly; SameSite=Lax"]
    );
    assert!(
        public.targets().iter().all(|t| !t.starts_with("POST ")),
        "{:?}",
        public.targets()
    );
}

#[derive(Debug)]
struct InMemory {
    each: Option<std::time::Duration>,
    calls: Mutex<Vec<String>>,
}

impl InMemory {
    fn new(each: Option<std::time::Duration>) -> Arc<Self> {
        Arc::new(Self {
            each,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("the log").clone()
    }
}

impl Transport for InMemory {
    fn send(&self, call: Call) -> Pin<Box<dyn Future<Output = Option<Reply>> + Send + '_>> {
        Box::pin(async move {
            let path = call.url.path().to_owned();
            self.calls
                .lock()
                .expect("the log")
                .push(format!("{} {path}", call.method));
            let Some(each) = self.each else {
                return std::future::pending().await;
            };
            #[expect(
                clippy::disallowed_methods,
                reason = "the Kratos stand-in answers after its set delay"
            )]
            tokio::time::sleep(each).await;
            let body = if path == "/sessions/whoami" {
                session("aal1")
            } else if path.starts_with("/admin/identities/") {
                json!({"id": IDENTITY, "credentials": {"password": {}}})
            } else {
                json!({"id": "late"})
            };
            let mut headers = HeaderMap::new();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            Some(Reply {
                status: StatusCode::OK,
                headers,
                body: Bytes::from(body.to_string()),
            })
        })
    }
}

async fn in_memory(
    kratos: Arc<InMemory>,
    request: Request<Body>,
) -> (StatusCode, Vec<u8>, std::time::Duration) {
    let proxy = Proxy::with_transport(
        Kratos {
            public: "http://kratos-public/".parse().expect("a URL"),
            admin: "http://kratos-admin/".parse().expect("a URL"),
        },
        Arc::new(Held::new(false)),
        kratos,
        Limits::default(),
    );
    let started = tokio::time::Instant::now();
    let answer = tokio::time::timeout(
        fbx_budget::ANSWER_WAIT * 10,
        proxy.router().oneshot(request),
    )
    .await
    .expect("the proxy answers")
    .expect("a router never fails");
    let took = started.elapsed();
    let status = answer.status();
    let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
        .await
        .expect("a body");
    (status, body.to_vec(), took)
}

#[tokio::test(start_paused = true)]
async fn a_late_kratos_answer_inside_the_bound_comes_back_and_a_silent_one_is_503_at_the_bound() {
    let get = || {
        Request::get("/auth/self-service/login/browser")
            .body(Body::empty())
            .expect("a request")
    };
    let late = InMemory::new(Some(fbx_budget::KRATOS_BOUND * 9 / 10));
    let (status, body, took) = in_memory(Arc::clone(&late), get()).await;
    assert_eq!(
        (
            status,
            serde_json::from_slice::<Value>(&body).expect("JSON")["id"].as_str()
        ),
        (StatusCode::OK, Some("late")),
        "an answer at nine tenths of the bound comes back"
    );
    assert!(
        took >= fbx_budget::KRATOS_BOUND * 9 / 10 && took < fbx_budget::KRATOS_BOUND,
        "{took:?}"
    );
    let silent = InMemory::new(None);
    let (status, body, took) = in_memory(Arc::clone(&silent), get()).await;
    assert_eq!(
        (status, code(&body).as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
    );
    assert!(
        took >= fbx_budget::KRATOS_BOUND && took < fbx_budget::ANSWER_WAIT,
        "a silent Kratos is answered at the bound, within the answer wait: {took:?}"
    );
    assert_eq!(silent.calls(), ["GET /self-service/login/browser"]);
}

#[derive(Debug)]
struct Stalled;

impl http_body::Body for Stalled {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        Poll::Pending
    }
}

#[tokio::test(start_paused = true)]
async fn a_stalled_body_is_answered_at_the_bound_and_reaches_nothing() {
    let kratos = InMemory::new(Some(std::time::Duration::ZERO));
    let request = Request::post("/auth/self-service/login?flow=f")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::new(Stalled))
        .expect("a request");
    let (status, body, took) = in_memory(Arc::clone(&kratos), request).await;
    assert_eq!(
        (status, code(&body).as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
    );
    assert!(
        took >= fbx_budget::KRATOS_BOUND && took < fbx_budget::ANSWER_WAIT,
        "a stalled body is answered at the bound, within the answer wait: {took:?}"
    );
    assert!(kratos.calls().is_empty(), "nothing reached Kratos");
}

#[tokio::test(start_paused = true)]
async fn several_kratos_calls_share_one_bound() {
    let kratos = InMemory::new(Some(fbx_budget::KRATOS_BOUND * 9 / 20));
    let request = Request::post("/auth/self-service/settings?flow=s-1")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, "ory_kratos_session=abc")
        .body(Body::from(
            "{\"method\":\"totp\",\"totp_code\":\"123456\",\"csrf_token\":\"t\"}",
        ))
        .expect("a request");
    let (status, body, took) = in_memory(Arc::clone(&kratos), request).await;
    assert_eq!(
        (status, code(&body).as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
    );
    assert!(
        took >= fbx_budget::KRATOS_BOUND && took < fbx_budget::ANSWER_WAIT,
        "three calls of nine twentieths of the bound each are cut at the bound: {took:?}"
    );
    assert_eq!(
        kratos.calls(),
        [
            "GET /sessions/whoami".to_owned(),
            format!("GET /admin/identities/{IDENTITY}"),
            "POST /self-service/settings".to_owned(),
        ]
    );
}

#[tokio::test]
async fn an_aal1_session_may_not_add_totp_once_the_identity_holds_an_account() {
    let public = Stub::start(whoami("aal1")).await;
    let admin = Stub::start(identity(&["password"])).await;
    let front = Front::holding(&public, &admin, true).await;
    let (status, _, body) = front
        .post_json(
            "/auth/self-service/settings?flow=s-1",
            "{\"method\":\"totp\",\"totp_code\":\"123456\",\"csrf_token\":\"t\"}",
        )
        .await;
    assert_eq!(
        (status, code(&body).as_str()),
        (StatusCode::FORBIDDEN, "aal")
    );
    assert!(
        public.targets().iter().all(|t| !t.starts_with("POST ")),
        "nothing submitted: {:?}",
        public.targets()
    );
}

async fn invited_front(public: &Stub, admin: &Stub, path: &std::path::Path) -> Front {
    Front::configured(public, admin, false, Some(path)).await
}

#[tokio::test]
async fn with_invites_an_unlisted_registration_is_403_invite_and_reaches_nothing() {
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("invites");
    std::fs::write(&path, "  Listed@example.test \n").expect("invites");
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = invited_front(&public, &admin, &path).await;
    for body in [
        r#"{"traits":{"email":"other@example.test"}}"#,
        "{}",
        r#"{"traits":{"email":42}}"#,
    ] {
        let (status, _, answer) = front
            .post_json("/auth/self-service/registration?flow=f", body)
            .await;
        assert_eq!(
            (status, code(&answer).as_str()),
            (StatusCode::FORBIDDEN, "invite")
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&answer).expect("JSON")["message"],
            "registration is by invitation"
        );
        assert!(public.seen().is_empty());
    }
    let body = r#"{ "traits": { "email": "LISTED@EXAMPLE.TEST" }, "method": "password" }"#;
    assert_eq!(
        front
            .post_json("/auth/self-service/registration?flow=f", body)
            .await
            .0,
        StatusCode::OK
    );
    let rewritten =
        serde_json::to_vec(&serde_json::from_str::<Value>(body).expect("JSON")).expect("bytes");
    assert_eq!(public.seen()[0].body, rewritten);
}

#[tokio::test]
async fn with_invites_a_verification_naming_an_unlisted_address_reaches_nothing_and_a_code_alone_passes()
 {
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("invites");
    std::fs::write(&path, "listed@example.test\n").expect("invites");
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = invited_front(&public, &admin, &path).await;
    for body in [r#"{"email":"other@example.test"}"#, r#"{"email":null}"#] {
        let (status, _, answer) = front
            .post_json("/auth/self-service/verification?flow=f", body)
            .await;
        assert_eq!(
            (status, code(&answer).as_str()),
            (StatusCode::FORBIDDEN, "invite")
        );
        assert!(public.seen().is_empty());
    }
    for body in [r#"{"code":"123"}"#, r#"{"email":"LISTED@example.test"}"#] {
        assert_eq!(
            front
                .post_json("/auth/self-service/verification?flow=f", body)
                .await
                .0,
            StatusCode::OK
        );
    }
    assert_eq!(public.seen().len(), 2);
}

#[tokio::test]
async fn with_invites_a_profile_change_to_an_unlisted_address_is_refused() {
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("invites");
    std::fs::write(&path, "listed@example.test\n").expect("invites");
    let public = Stub::start(whoami("aal2")).await;
    let admin = Stub::start(identity(&[])).await;
    let front = invited_front(&public, &admin, &path).await;
    for email in [json!("other@example.test"), Value::Null] {
        let body = json!({"method":"profile", "traits":{"email":email}}).to_string();
        let (status, _, answer) = front
            .post_json("/auth/self-service/settings?flow=s-1", &body)
            .await;
        assert_eq!(
            (status, code(&answer).as_str()),
            (StatusCode::FORBIDDEN, "invite")
        );
        assert!(!public.targets().iter().any(|t| t.starts_with("POST ")));
    }
    assert_eq!(
        front
            .post_json(
                "/auth/self-service/settings?flow=s-1",
                r#"{"method":"profile","traits":{"email":"listed@example.test"}}"#
            )
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn with_invites_a_profile_change_with_no_session_is_answered_as_no_session() {
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("invites");
    std::fs::write(&path, "listed@example.test\n").expect("invites");
    let public = Stub::start(Arc::new(|s| {
        if s.target.starts_with("/sessions/whoami") {
            json_answer(
                StatusCode::UNAUTHORIZED,
                &json!({"error": {"id": "session_inactive", "code": 401}}),
            )
        } else {
            json_answer(StatusCode::OK, &json!({}))
        }
    }))
    .await;
    let admin = Stub::start(identity(&[])).await;
    let front = invited_front(&public, &admin, &path).await;
    for email in ["other@example.test", "listed@example.test"] {
        let body = json!({"method":"profile", "traits":{"email":email}}).to_string();
        let (status, _, _) = front
            .post_json("/auth/self-service/settings?flow=s-1", &body)
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{email}");
    }
}

#[tokio::test]
async fn an_address_added_to_the_invite_file_registers_without_a_restart() {
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("invites");
    std::fs::write(&path, "listed@example.test\n").expect("invites");
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = invited_front(&public, &admin, &path).await;
    let body = r#"{"traits":{"email":"new@example.test"}}"#;
    assert_eq!(
        front
            .post_json("/auth/self-service/registration?flow=f", body)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    std::fs::write(&path, "listed@example.test\nnew@example.test\n").expect("invites");
    assert_eq!(
        front
            .post_json("/auth/self-service/registration?flow=f", body)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(public.seen().len(), 1);
}

#[tokio::test]
async fn an_unreadable_or_malformed_invite_file_closes_registration_with_503() {
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("invites");
    std::fs::write(&path, "listed@example.test\n").expect("invites");
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = invited_front(&public, &admin, &path).await;
    std::fs::remove_file(&path).expect("remove");
    for contents in [
        None,
        Some(vec![b'a'; 65_537]),
        Some(vec![0xff]),
        Some(b"no-at-sign".to_vec()),
        Some(b"a b@example.test".to_vec()),
    ] {
        if let Some(bytes) = contents {
            std::fs::write(&path, bytes).expect("invites");
        }
        let (status, _, answer) = front
            .post_json(
                "/auth/self-service/registration?flow=f",
                r#"{"traits":{"email":"listed@example.test"}}"#,
            )
            .await;
        assert_eq!(
            (status, code(&answer).as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
        );
        assert!(public.seen().is_empty());
    }
}

#[tokio::test]
async fn invite_checks_reload_and_fail_closed_in_memory() {
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("invites");
    std::fs::write(&path, "first@example.test\n").expect("invites");
    let transport = InMemory::new(Some(std::time::Duration::ZERO));
    let proxy = Proxy::with_transport(
        Kratos {
            public: "http://kratos-public/".parse().expect("a URL"),
            admin: "http://kratos-admin/".parse().expect("a URL"),
        },
        Arc::new(Held::new(false)),
        Arc::<InMemory>::clone(&transport),
        Limits::default(),
    )
    .with_invites(path.clone())
    .expect("invites load");
    let request = || {
        Request::post("/auth/self-service/registration?flow=f")
            .header(header::CONTENT_TYPE, "application/json")
            .extension(axum::extract::ConnectInfo(
                "127.0.0.1:1234"
                    .parse::<std::net::SocketAddr>()
                    .expect("address"),
            ))
            .body(Body::from(r#"{"traits":{"email":"NEW@example.test"}}"#))
            .expect("request")
    };
    let send = || proxy.router().oneshot(request());
    assert_eq!(
        send().await.expect("answer").status(),
        StatusCode::FORBIDDEN
    );
    assert!(transport.calls().is_empty());
    std::fs::write(&path, "new@example.test\n").expect("invites");
    assert_eq!(send().await.expect("answer").status(), StatusCode::OK);
    assert_eq!(transport.calls().len(), 1);
    std::fs::write(&path, "invalid").expect("invites");
    assert_eq!(
        send().await.expect("answer").status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(transport.calls().len(), 1);
}

#[tokio::test]
async fn a_cut_off_invite_file_refuses_registration() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("invites");
    std::fs::write(&path, "listed@example.test\n").expect("invites");
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = invited_front(&public, &admin, &path).await;
    std::fs::write(&path, "other@example.test\nlisted@example.test").expect("invites");
    let (status, _, _) = front
        .post_json(
            "/auth/self-service/registration?flow=f",
            r#"{"traits":{"email":"listed@example.test"}}"#,
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(public.seen().is_empty());
}

#[tokio::test]
async fn submissions_forward_only_the_flow_with_or_without_invites() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("invites");
    std::fs::write(&path, "listed@example.test\n").expect("invites");
    for enabled in [false, true] {
        let public = Stub::start(ok_flow()).await;
        let admin = Stub::start(identity(&[])).await;
        let front =
            Front::configured(&public, &admin, false, enabled.then_some(path.as_path())).await;
        for (kind, body) in [
            (
                "registration",
                r#"{"traits":{"email":"listed@example.test"}}"#,
            ),
            ("verification", r#"{"method":"code"}"#),
        ] {
            let url = format!("/auth/self-service/{kind}?flow=f&email=unlisted@example.test");
            assert_eq!(front.post_json(&url, body).await.0, StatusCode::OK);
            assert_eq!(
                public.seen().last().expect("submission").target,
                format!("/self-service/{kind}?flow=f")
            );
            assert_eq!(
                front
                    .post_json(&format!("/auth/self-service/{kind}"), body)
                    .await
                    .0,
                StatusCode::BAD_REQUEST
            );
        }
    }
}

#[tokio::test]
async fn a_submitted_address_with_spaces_is_refused() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("invites");
    std::fs::write(&path, "listed@example.test\n").expect("invites");
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = invited_front(&public, &admin, &path).await;
    let (status, _, answer) = front
        .post_json(
            "/auth/self-service/registration?flow=f",
            r#"{"traits":{"email":" listed@example.test "}}"#,
        )
        .await;
    assert_eq!(
        (status, code(&answer).as_str()),
        (StatusCode::FORBIDDEN, "invite")
    );
    assert!(public.seen().is_empty());
}

#[tokio::test]
async fn malformed_entries_and_oversized_files_refuse_registration() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("invites");
    std::fs::write(&path, "listed@example.test\n").expect("invites");
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = invited_front(&public, &admin, &path).await;
    for entry in ["@", "a@", "@b", "a@@b", "a@b@c", "\u{feff}a@b", "é@b"] {
        std::fs::write(&path, format!("{entry}\n")).expect("invites");
        assert_eq!(
            front
                .post_json(
                    "/auth/self-service/registration?flow=f",
                    r#"{"traits":{"email":"listed@example.test"}}"#
                )
                .await
                .0,
            StatusCode::SERVICE_UNAVAILABLE,
            "{entry:?}"
        );
    }
    let valid = format!("listed@example.test\n{}", "\n".repeat(65_516));
    assert_eq!(valid.len(), 65_536);
    std::fs::write(&path, &valid).expect("invites");
    let body = r#"{"traits":{"email":"listed@example.test"}}"#;
    assert_eq!(
        front
            .post_json("/auth/self-service/registration?flow=f", body)
            .await
            .0,
        StatusCode::OK
    );
    std::fs::write(&path, format!("{valid}\n")).expect("invites");
    assert_eq!(
        front
            .post_json("/auth/self-service/registration?flow=f", body)
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn fifo_invite_files_refuse_registration() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("invites");
    std::fs::write(&path, "listed@example.test\n").expect("invites");
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = invited_front(&public, &admin, &path).await;
    std::fs::remove_file(&path).expect("remove invites");
    let fifo = dir.path().join("fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo")
            .success()
    );
    for symlink in [false, true] {
        if symlink {
            std::os::unix::fs::symlink(&fifo, &path).expect("symlink");
        } else {
            std::fs::rename(&fifo, &path).expect("rename fifo");
        }
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            front.post_json(
                "/auth/self-service/registration?flow=f",
                r#"{"traits":{"email":"listed@example.test"}}"#,
            ),
        )
        .await
        .expect("registration answers promptly");
        assert_eq!(response.0, StatusCode::SERVICE_UNAVAILABLE);
        if !symlink {
            std::fs::rename(&path, &fifo).expect("restore fifo");
        }
    }
    assert!(public.seen().is_empty());
}

#[tokio::test]
async fn login_submissions_forward_only_the_flow() {
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let front = Front::start(&public, &admin).await;
    let body = r#"{"method":"password","identifier":"x","password":"secret"}"#;
    assert_eq!(
        front
            .post_json("/auth/self-service/login?flow=f&identifier=x", body)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(public.targets(), ["POST /self-service/login?flow=f"]);
    assert_eq!(
        front.post_json("/auth/self-service/login", body).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(public.targets(), ["POST /self-service/login?flow=f"]);
}

#[tokio::test]
async fn a_kratos_5xx_reaches_the_client_as_a_typed_503_with_retry_after_and_an_unknown_outcome() {
    for upstream in [
        StatusCode::SERVICE_UNAVAILABLE,
        StatusCode::BAD_GATEWAY,
        StatusCode::GATEWAY_TIMEOUT,
    ] {
        let public = Stub::start(Arc::new(move |_| {
            json_answer(upstream, &json!({"error": {"code": upstream.as_u16()}}))
        }))
        .await;
        let admin = Stub::start(identity(&[])).await;
        let front = Front::start(&public, &admin).await;
        for path in ["/auth/sessions/whoami", "/auth/self-service/logout/browser"] {
            let (status, headers, body) = front.get(path).await;
            let v: Value = serde_json::from_slice(&body).expect("JSON");
            assert_eq!(
                (status, v["code"].as_str(), v["outcome"].as_str()),
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Some("unavailable"),
                    Some("unknown")
                ),
                "Kratos {upstream} on {path}: {v}"
            );
            assert!(
                headers
                    .get("retry-after")
                    .and_then(|r| r.to_str().ok())
                    .and_then(|r| r.parse::<u64>().ok())
                    .is_some_and(|s| s >= 1),
                "Kratos {upstream} on {path}: Retry-After in whole seconds"
            );
        }
    }
}

#[derive(Debug, Default)]
struct Days(
    Mutex<std::collections::HashMap<Count, u32>>,
    tokio::sync::Notify,
);

impl Days {
    fn used(&self, count: Count) -> u32 {
        self.0
            .lock()
            .expect("the days")
            .get(&count)
            .copied()
            .unwrap_or(0)
    }

    async fn come_to(&self, count: Count, n: u32) {
        while self.used(count) != n {
            tokio::time::timeout(fbx_budget::KRATOS_BOUND, self.1.notified())
                .await
                .expect("the day's places are given back");
        }
    }

    fn kinds(&self) -> std::collections::BTreeMap<&'static str, u32> {
        let days = self.0.lock().expect("the days");
        days.iter().map(|(count, n)| (count.kind(), *n)).collect()
    }
}

impl Ceilings for Days {
    fn take<'a>(
        &'a self,
        count: Count,
        ceiling: u32,
    ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send + 'a>> {
        Box::pin(async move {
            let mut days = self.0.lock().expect("the days");
            let used = days.entry(count).or_default();
            if *used >= ceiling {
                return Ok(false);
            }
            *used += 1;
            Ok(true)
        })
    }

    fn give_back<'a>(
        &'a self,
        count: Count,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            let mut days = self.0.lock().expect("the days");
            let used = days.entry(count).or_default();
            *used = used.saturating_sub(1);
            self.1.notify_one();
            Ok(())
        })
    }
}

#[derive(Debug)]
struct Dial {
    started: std::time::Instant,
    skipped: Mutex<std::time::Duration>,
}

impl Dial {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            started: std::time::Instant::now(),
            skipped: Mutex::new(std::time::Duration::ZERO),
        })
    }

    fn skip(&self, by: std::time::Duration) {
        *self.skipped.lock().expect("the dial") += by;
    }
}

#[derive(Debug)]
struct OnDial(Arc<Dial>);

impl Holdings for OnDial {
    fn holds_account<'a>(
        &'a self,
        _identity: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, String>> + Send + 'a>>
    {
        Box::pin(async { Ok(false) })
    }

    fn monotonic(&self) -> std::time::Duration {
        self.0.started.elapsed() + *self.0.skipped.lock().expect("the dial")
    }
}

struct Opened {
    front: Front,
    days: Arc<Days>,
    dial: Arc<Dial>,
}

impl Opened {
    async fn start(public: &Stub, admin: &Stub, limits: OpenLimits) -> Self {
        let days = Arc::new(Days::default());
        let dial = Dial::new();
        let proxy = Proxy::new(
            Kratos {
                public: public.url.parse().expect("a URL"),
                admin: admin.url.parse().expect("a URL"),
            },
            Arc::new(OnDial(Arc::clone(&dial))),
        )
        .expect("the proxy builds")
        .with_open_registration(Open::new(Arc::<Days>::clone(&days)).with_limits(limits))
        .expect("open registration builds");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port");
        let url = format!("http://{}", listener.local_addr().expect("an address"));
        let app = proxy
            .router()
            .into_make_service_with_connect_info::<std::net::SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await.expect("the proxy serves") });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("a client");
        Self {
            front: Front { url, client },
            days,
            dial,
        }
    }

    async fn register(&self, from: &str, address: &str) -> (StatusCode, Value) {
        let body = json!({"method": "password", "traits": {"email": address}, "password": "a-long-enough-password"});
        self.submit(from, "registration", &body).await
    }

    async fn resend(&self, from: &str, address: &str) -> (StatusCode, Value) {
        self.submit(
            from,
            "verification",
            &json!({"method": "code", "email": address}),
        )
        .await
    }

    async fn sign_in(&self, from: &str, address: &str, password: &str) -> (StatusCode, Value) {
        let body = json!({"method": "password", "identifier": address, "password": password});
        self.submit(from, "login", &body).await
    }

    async fn code(&self, from: &str) -> (StatusCode, Value) {
        self.submit(
            from,
            "verification",
            &json!({"method": "code", "code": "123456"}),
        )
        .await
    }

    async fn submit(&self, from: &str, flow: &str, body: &Value) -> (StatusCode, Value) {
        let (status, _, answer) = self
            .front
            .send(
                Method::POST,
                &format!("/auth/self-service/{flow}?flow=f"),
                &[
                    ("content-type", "application/json"),
                    ("x-forwarded-for", from),
                ],
                body.to_string().as_bytes(),
            )
            .await;
        (
            status,
            serde_json::from_slice(&answer).unwrap_or(Value::Null),
        )
    }
}

fn weak_passwords_refused() -> Answer {
    Arc::new(|s| {
        if s.method == Method::POST
            && std::str::from_utf8(&s.body).is_ok_and(|b| b.contains("weak@"))
        {
            return json_answer(StatusCode::BAD_REQUEST, &json!({"ui": {"messages": []}}));
        }
        json_answer(
            StatusCode::OK,
            &json!({"id": "flow-1", "ui": {"nodes": []}}),
        )
    })
}

fn posts(stub: &Stub) -> usize {
    stub.targets()
        .iter()
        .filter(|t| t.starts_with("POST "))
        .count()
}

const HOUR: std::time::Duration = fbx_budget::OPEN_WINDOW;

#[tokio::test]
async fn open_registration_lets_an_address_that_no_list_holds_register_verify_and_resend_with_the_default_limits()
 {
    let public = Stub::start(weak_passwords_refused()).await;
    let admin = Stub::start(identity(&[])).await;
    let open = Opened::start(&public, &admin, OpenLimits::default()).await;
    let from = "203.0.113.7";
    assert_eq!(
        open.register(from, "stranger@example.test").await.0,
        StatusCode::OK
    );
    assert_eq!(open.code(from).await.0, StatusCode::OK);
    assert_eq!(
        open.resend(from, "stranger@example.test").await.0,
        StatusCode::OK
    );
    assert_eq!(open.code(from).await.0, StatusCode::OK);
    assert_eq!(posts(&public), 4, "{:?}", public.targets());
}

#[tokio::test]
async fn an_invite_list_and_open_registration_are_two_modes_and_cannot_be_set_together() {
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("invites");
    std::fs::write(&path, "listed@example.test\n").expect("invites");
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let proxy = Proxy::new(
        Kratos {
            public: public.url.parse().expect("a URL"),
            admin: admin.url.parse().expect("a URL"),
        },
        Arc::new(Held::new(false)),
    )
    .expect("the proxy builds")
    .with_invites(path)
    .expect("invites load");
    let refused = proxy.with_open_registration(Open::new(Arc::new(Days::default())));
    assert!(refused.is_err(), "both modes were accepted");
}

#[tokio::test]
async fn open_registration_refuses_the_sign_up_over_one_networks_hourly_limit_in_plain_words_and_takes_another_network_and_the_next_hour()
 {
    let public = Stub::start(weak_passwords_refused()).await;
    let admin = Stub::start(identity(&[])).await;
    let open = Opened::start(
        &public,
        &admin,
        OpenLimits {
            registrations_per_unit: 2,
            ..OpenLimits::default()
        },
    )
    .await;
    let from = "203.0.113.7";
    for n in 0..2 {
        assert_eq!(
            open.register(from, &format!("person{n}@example.test"))
                .await
                .0,
            StatusCode::OK
        );
    }
    let (status, v) = open.register(from, "person2@example.test").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("signup_rate")),
        "{v}"
    );
    let words = v["message"].as_str().expect("words");
    assert!(
        words.contains("your network") && words.contains("hour"),
        "{words}"
    );
    assert_eq!(posts(&public), 2, "the refused sign-up reached Kratos");
    assert_eq!(
        open.register("203.0.113.8", "person3@example.test").await.0,
        StatusCode::OK,
        "another network is not held back"
    );
    open.dial.skip(HOUR);
    assert_eq!(
        open.register(from, "person4@example.test").await.0,
        StatusCode::OK,
        "an hour later the network signs up again"
    );
}

#[tokio::test]
async fn open_registration_sends_one_address_no_more_codes_than_its_hourly_limit_whatever_its_case()
{
    let public = Stub::start(weak_passwords_refused()).await;
    let admin = Stub::start(identity(&[])).await;
    let open = Opened::start(
        &public,
        &admin,
        OpenLimits {
            emails_per_address: 3,
            ..OpenLimits::default()
        },
    )
    .await;
    assert_eq!(
        open.register("203.0.113.1", "one@example.test").await.0,
        StatusCode::OK
    );
    assert_eq!(
        open.resend("203.0.113.2", "ONE@example.test").await.0,
        StatusCode::OK
    );
    assert_eq!(
        open.resend("203.0.113.3", "one@example.test").await.0,
        StatusCode::OK
    );
    let (status, v) = open.resend("203.0.113.4", "One@Example.Test").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("email_address_rate")),
        "{v}"
    );
    let words = v["message"].as_str().expect("words");
    assert!(
        words.contains("that address") && words.contains("hour"),
        "{words}"
    );
    assert_eq!(posts(&public), 3, "a fourth code request reached Kratos");
    assert_eq!(
        open.resend("203.0.113.4", "two@example.test").await.0,
        StatusCode::OK,
        "another address is not held back"
    );
    open.dial.skip(HOUR);
    assert_eq!(
        open.resend("203.0.113.4", "one@example.test").await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn open_registration_sends_one_network_no_more_codes_than_its_hourly_limit_across_addresses()
{
    let public = Stub::start(weak_passwords_refused()).await;
    let admin = Stub::start(identity(&[])).await;
    let open = Opened::start(
        &public,
        &admin,
        OpenLimits {
            emails_per_unit: 3,
            ..OpenLimits::default()
        },
    )
    .await;
    let from = "203.0.113.9";
    for n in 0..3 {
        assert_eq!(
            open.resend(from, &format!("a{n}@example.test")).await.0,
            StatusCode::OK
        );
    }
    let (status, v) = open.resend(from, "a3@example.test").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("email_network_rate")),
        "{v}"
    );
    assert!(
        v["message"]
            .as_str()
            .expect("words")
            .contains("your network"),
        "{v}"
    );
    assert_eq!(posts(&public), 3);
    assert_eq!(
        open.code(from).await.0,
        StatusCode::OK,
        "typing the emailed code is not a send and is never held back by this limit"
    );
    assert_eq!(
        open.resend("203.0.113.10", "a3@example.test").await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_registration_counts_its_own_code_email_against_the_address() {
    let public = Stub::start(weak_passwords_refused()).await;
    let admin = Stub::start(identity(&[])).await;
    let open = Opened::start(
        &public,
        &admin,
        OpenLimits {
            emails_per_address: 2,
            ..OpenLimits::default()
        },
    )
    .await;
    assert_eq!(
        open.register("203.0.113.1", "me@example.test").await.0,
        StatusCode::OK
    );
    assert_eq!(
        open.resend("203.0.113.1", "me@example.test").await.0,
        StatusCode::OK
    );
    let (status, v) = open.resend("203.0.113.1", "me@example.test").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("email_address_rate")),
        "{v}"
    );
}

#[tokio::test]
async fn open_registration_pauses_at_the_days_ceiling_and_a_refused_sign_up_does_not_use_the_day() {
    let public = Stub::start(weak_passwords_refused()).await;
    let admin = Stub::start(identity(&[])).await;
    let open = Opened::start(
        &public,
        &admin,
        OpenLimits {
            registrations_per_day: 2,
            ..OpenLimits::default()
        },
    )
    .await;
    for n in 0..3 {
        let (status, _) = open
            .register("203.0.113.5", &format!("weak@example.test{n}"))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(
        open.days.used(Count::Registrations),
        0,
        "a sign-up Kratos refused took a place in the day"
    );
    for n in 0..2 {
        assert_eq!(
            open.register("203.0.113.5", &format!("p{n}@example.test"))
                .await
                .0,
            StatusCode::OK
        );
    }
    let (status, v) = open.register("203.0.113.6", "late@example.test").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("signup_paused")),
        "{v}"
    );
    assert_eq!(
        v["message"].as_str(),
        Some("sign-up is paused for today; try again tomorrow")
    );
    assert_eq!(posts(&public), 5, "the paused sign-up reached Kratos");
    assert_eq!(open.days.used(Count::Registrations), 2);
}

#[tokio::test]
async fn open_registration_pauses_emailed_codes_at_the_days_ceiling_and_a_typed_code_still_passes()
{
    let public = Stub::start(weak_passwords_refused()).await;
    let admin = Stub::start(identity(&[])).await;
    let open = Opened::start(
        &public,
        &admin,
        OpenLimits {
            emails_per_day: 2,
            ..OpenLimits::default()
        },
    )
    .await;
    for n in 0..2 {
        assert_eq!(
            open.resend("203.0.113.1", &format!("p{n}@example.test"))
                .await
                .0,
            StatusCode::OK
        );
    }
    let (status, v) = open.resend("203.0.113.2", "p9@example.test").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("email_paused")),
        "{v}"
    );
    assert_eq!(
        v["message"].as_str(),
        Some("emailed codes are paused for today; try again tomorrow")
    );
    assert_eq!(open.code("203.0.113.2").await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_sign_up_refused_for_the_days_codes_gives_back_its_place_in_the_days_sign_ups() {
    let public = Stub::start(weak_passwords_refused()).await;
    let admin = Stub::start(identity(&[])).await;
    let open = Opened::start(
        &public,
        &admin,
        OpenLimits {
            emails_per_day: 1,
            ..OpenLimits::default()
        },
    )
    .await;
    assert_eq!(
        open.register("203.0.113.1", "me@example.test").await.0,
        StatusCode::OK
    );
    assert_eq!(open.days.used(Count::Registrations), 1);
    assert_eq!(open.days.used(Count::Emails), 1);
    let (status, v) = open.register("203.0.113.2", "you@example.test").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("email_paused")),
        "{v}"
    );
    assert_eq!(open.days.used(Count::Registrations), 1);
    assert_eq!(open.days.used(Count::Emails), 1);
    assert_eq!(posts(&public), 1);
}

#[tokio::test]
async fn a_profile_email_change_is_an_emailed_code_and_counts_against_the_new_address() {
    let public = Stub::start(whoami("aal2")).await;
    let admin = Stub::start(identity(&["password", "totp"])).await;
    let open = Opened::start(
        &public,
        &admin,
        OpenLimits {
            emails_per_address: 1,
            ..OpenLimits::default()
        },
    )
    .await;
    let change = |address: &str| {
        json!({"method": "profile", "traits": {"email": address}, "csrf_token": "t"}).to_string()
    };
    let send = |address: String| {
        let front = &open.front;
        async move {
            front
                .send(
                    Method::POST,
                    "/auth/self-service/settings?flow=s-1",
                    &[
                        ("content-type", "application/json"),
                        ("cookie", "ory_kratos_session=abc"),
                        ("x-forwarded-for", "203.0.113.30"),
                    ],
                    address.as_bytes(),
                )
                .await
        }
    };
    let (status, _, _) = send(change("new@example.test")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, answer) = send(change("NEW@example.test")).await;
    assert_eq!(
        (status, code(&answer).as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "email_address_rate")
    );
}

#[tokio::test]
async fn strangers_who_use_the_days_codes_do_not_stop_a_signed_in_testers_email_change() {
    let public = Stub::start(whoami("aal2")).await;
    let admin = Stub::start(identity(&["password", "totp"])).await;
    let open = Opened::start(
        &public,
        &admin,
        OpenLimits {
            emails_per_day: 1,
            ..OpenLimits::default()
        },
    )
    .await;
    let stranger = "203.0.113.1";
    assert_eq!(
        open.resend(stranger, "a@example.test").await.0,
        StatusCode::OK
    );
    let (status, v) = open.resend(stranger, "b@example.test").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("email_paused"))
    );
    let change = async |n: u32| {
        let body = json!({"method": "profile", "traits": {"email": format!("t{n}@example.test")}, "csrf_token": "t"});
        let from = format!("198.51.{}.{}", n / 200, n % 200 + 1);
        let headers = [
            ("content-type", "application/json"),
            ("cookie", "ory_kratos_session=abc"),
            ("x-forwarded-for", from.as_str()),
        ];
        let target = "/auth/self-service/settings?flow=s-1";
        open.front
            .send(Method::POST, target, &headers, body.to_string().as_bytes())
            .await
    };
    for n in 0..100 {
        let (status, _, answer) = change(n).await;
        assert_eq!(status, StatusCode::OK, "change {n}: {}", code(&answer));
    }
    let (status, _, answer) = change(100).await;
    assert_eq!(
        (status, code(&answer).as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "email_paused"),
        "the testers' own ceiling holds"
    );
    assert_eq!(
        open.days.kinds(),
        [("emails", 1), ("tester_emails", 100)].into()
    );
}

#[tokio::test]
async fn an_email_change_refused_for_want_of_a_second_factor_uses_no_place() {
    let public = Stub::start(whoami("aal1")).await;
    let admin = Stub::start(identity(&["password", "totp"])).await;
    let open = Opened::start(&public, &admin, OpenLimits::default()).await;
    let body =
        json!({"method": "profile", "traits": {"email": "t@example.test"}, "csrf_token": "t"});
    let headers = [
        ("content-type", "application/json"),
        ("cookie", "ory_kratos_session=abc"),
        ("x-forwarded-for", "198.51.100.1"),
    ];
    let target = "/auth/self-service/settings?flow=s-1";
    let (status, _, _) = open
        .front
        .send(Method::POST, target, &headers, body.to_string().as_bytes())
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(open.days.kinds().values().sum::<u32>(), 0);
}

#[tokio::test]
async fn a_code_asked_for_an_address_with_no_account_uses_no_place_and_answers_as_any_other() {
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(Arc::new(|s| {
        let found = if s.target.contains("credentials_identifier=known%40") {
            json!([{"id": IDENTITY}])
        } else {
            json!([])
        };
        json_answer(StatusCode::OK, &found)
    }))
    .await;
    let open = Opened::start(&public, &admin, OpenLimits::default()).await;
    let known = open.resend("203.0.113.1", " Known@example.test").await;
    let unknown = open.resend("203.0.113.2", "nobody@example.test").await;
    assert_eq!(known.0, StatusCode::OK);
    assert_eq!(known, unknown, "the answer tells whether an address exists");
    tokio::time::timeout(fbx_budget::KRATOS_BOUND, open.days.1.notified())
        .await
        .expect("the place of a code that was never mailed is given back");
    assert_eq!(open.days.used(Count::Emails), 1);
}

type Mailed = Arc<Mutex<Vec<String>>>;

/// Kratos with accounts whose password is `right`: an address starting `new` is not verified and
/// is emailed a code at each right password, one starting `old` is verified.
async fn mailing_kratos() -> (Stub, Stub, Mailed) {
    let mailed = Mailed::default();
    let log = Arc::clone(&mailed);
    let public = Stub::start(Arc::new(move |s| {
        if !s.target.starts_with("/self-service/login") {
            return json_answer(StatusCode::OK, &json!({"id": "flow-1"}));
        }
        let form: Value = serde_json::from_slice(&s.body).expect("a form");
        let who = form["identifier"].as_str().expect("an identifier");
        let right = form["password"] == "right";
        if right && who.starts_with("new") {
            log.lock().expect("the mails").push(who.to_owned());
            json_answer(
                StatusCode::FORBIDDEN,
                &json!({"error": {"id": "session_verified_address_required"}}),
            )
        } else if right && who.starts_with("old") {
            json_answer(
                StatusCode::OK,
                &json!({"session": {"identity": {"id": IDENTITY}}}),
            )
        } else {
            json_answer(
                StatusCode::BAD_REQUEST,
                &json!({"ui": {"messages": [{"id": 4_000_006}]}}),
            )
        }
    }))
    .await;
    let admin = Stub::start(Arc::new(|s| {
        let account = |verified: bool| json!([{"id": IDENTITY, "verifiable_addresses": [{"verified": verified}]}]);
        let found = if s.target.contains("credentials_identifier=new") {
            account(false)
        } else if s.target.contains("credentials_identifier=old") {
            account(true)
        } else {
            json!([])
        };
        json_answer(StatusCode::OK, &found)
    }))
    .await;
    (public, admin, mailed)
}

const SIGN_IN_REFUSED: (StatusCode, Option<&str>) =
    (StatusCode::TOO_MANY_REQUESTS, Some("sign_in_code_rate"));

#[tokio::test]
async fn a_code_a_sign_in_sends_counts_against_its_address_and_over_the_limit_none_is_sent() {
    let (public, admin, mailed) = mailing_kratos().await;
    let open = Opened::start(&public, &admin, OpenLimits::default()).await;
    for n in 0..fbx_budget::OPEN_EMAILS_PER_ADDRESS {
        let from = format!("203.0.113.{n}");
        let (status, _) = open.sign_in(&from, "new@example.test", "right").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "sign-in {n}");
    }
    let (status, v) = open
        .sign_in("203.0.113.100", "NEW@example.test", "right")
        .await;
    assert_eq!((status, v["code"].as_str()), SIGN_IN_REFUSED, "{v}");
    let words = v["message"].as_str().expect("words");
    assert!(
        words.contains("wrong email or password") && words.contains("not verified"),
        "{words}"
    );
    let (status, v) = open.resend("203.0.113.101", "new@example.test").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("email_address_rate")),
        "a sign-in's code and a requested one share the address's limit: {v}"
    );
    let sent = usize::try_from(fbx_budget::OPEN_EMAILS_PER_ADDRESS).expect("fits");
    assert_eq!(mailed.lock().expect("the mails").len(), sent);
    assert_eq!(
        open.days.used(Count::Emails),
        fbx_budget::OPEN_EMAILS_PER_ADDRESS
    );
    open.dial.skip(HOUR);
    let (status, _) = open
        .sign_in("203.0.113.102", "new@example.test", "right")
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "an hour later one is sent");
}

#[tokio::test]
async fn the_codes_sign_ins_send_count_against_the_network_across_addresses() {
    let (public, admin, mailed) = mailing_kratos().await;
    let limits = OpenLimits {
        emails_per_unit: 2,
        ..OpenLimits::default()
    };
    let open = Opened::start(&public, &admin, limits).await;
    let from = "203.0.113.7";
    for n in 0..2 {
        let (status, _) = open
            .sign_in(from, &format!("new{n}@example.test"), "right")
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let (status, v) = open.sign_in(from, "new2@example.test", "right").await;
    assert_eq!((status, v["code"].as_str()), SIGN_IN_REFUSED, "{v}");
    assert_eq!(mailed.lock().expect("the mails").len(), 2);
    let (status, _) = open
        .sign_in("203.0.113.8", "new2@example.test", "right")
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "another network is served");
}

#[tokio::test]
async fn a_sign_in_that_sends_no_code_gives_every_place_back_and_one_that_does_keeps_them() {
    let (public, admin, mailed) = mailing_kratos().await;
    let limits = OpenLimits {
        emails_per_address: 1,
        emails_per_unit: 1,
        emails_per_day: 1,
        ..OpenLimits::default()
    };
    let open = Opened::start(&public, &admin, limits).await;
    let from = "203.0.113.7";
    for (who, password, want) in [
        ("old@example.test", "right", StatusCode::OK),
        ("old@example.test", "wrong", StatusCode::BAD_REQUEST),
        ("nobody@example.test", "wrong", StatusCode::BAD_REQUEST),
        ("new@example.test", "wrong", StatusCode::BAD_REQUEST),
        ("new@example.test", "right", StatusCode::FORBIDDEN),
    ] {
        open.days.come_to(Count::Emails, 0).await;
        assert_eq!(open.sign_in(from, who, password).await.0, want, "{who}");
    }
    let (status, v) = open
        .sign_in("203.0.113.8", "new3@example.test", "right")
        .await;
    assert_eq!(
        (status, v["code"].as_str()),
        SIGN_IN_REFUSED,
        "the day's one code is sent: {v}"
    );
    assert_eq!(*mailed.lock().expect("the mails"), ["new@example.test"]);
    assert_eq!(open.days.used(Count::Emails), 1);
}

#[tokio::test]
async fn over_the_limit_a_wrong_password_is_answered_alike_for_every_address_and_a_verified_one_still_signs_in()
 {
    let (public, admin, mailed) = mailing_kratos().await;
    let limits = OpenLimits {
        emails_per_address: 1,
        ..OpenLimits::default()
    };
    let open = Opened::start(&public, &admin, limits).await;
    let mut answers = Vec::new();
    for who in [
        "new@example.test",
        "old@example.test",
        "nobody@example.test",
    ] {
        assert_eq!(open.resend("203.0.113.1", who).await.0, StatusCode::OK);
        answers.push(open.sign_in("203.0.113.2", who, "wrong").await);
    }
    answers.push(
        open.sign_in("203.0.113.2", "new@example.test", "right")
            .await,
    );
    for (status, v) in &answers {
        assert_eq!((*status, v["code"].as_str()), SIGN_IN_REFUSED, "{v}");
        assert_eq!(v, &answers[0].1, "the answer tells of an account");
    }
    let (status, _) = open
        .sign_in("203.0.113.2", "old@example.test", "right")
        .await;
    assert_eq!(status, StatusCode::OK, "a verified address signs in");
    assert!(mailed.lock().expect("the mails").is_empty());
}

#[tokio::test]
async fn a_sign_up_submission_with_a_field_under_another_spelling_reaches_nothing() {
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let open = Opened::start(&public, &admin, OpenLimits::default()).await;
    for (flow, body) in [
        (
            "verification",
            json!({"method": "code", "Email": "a@example.test"}),
        ),
        (
            "verification",
            json!({"method": "code", "email": "a@example.test", "EMAIL": "b@example.test"}),
        ),
        (
            "registration",
            json!({"method": "password", "password": "p", "Traits": {"email": "a@example.test"}}),
        ),
        (
            "registration",
            json!({"method": "password", "password": "p", "trait\u{17f}": {"email": "a@example.test"}}),
        ),
    ] {
        let (status, v) = open.submit("203.0.113.1", flow, &body).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("body")),
            "{body}: {v}"
        );
    }
    assert_eq!(posts(&public), 0, "{:?}", public.targets());
}

#[tokio::test]
async fn a_capital_kratos_folds_to_another_letter_names_the_same_address() {
    let public = Stub::start(ok_flow()).await;
    let admin = Stub::start(identity(&[])).await;
    let limits = OpenLimits {
        emails_per_address: 1,
        ..OpenLimits::default()
    };
    let open = Opened::start(&public, &admin, limits).await;
    let first = open.resend("203.0.113.1", "i@example.test").await;
    assert_eq!(first.0, StatusCode::OK);
    let (status, v) = open.resend("203.0.113.2", "\u{130}@example.test").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("email_address_rate")),
        "{v}"
    );
}

#[tokio::test]
async fn a_sign_up_whose_answer_kratos_lost_keeps_its_places_in_the_day() {
    let public = Stub::start(Arc::new(|_| {
        json_answer(StatusCode::BAD_GATEWAY, &json!({}))
    }))
    .await;
    let admin = Stub::start(identity(&[])).await;
    let open = Opened::start(&public, &admin, OpenLimits::default()).await;
    let (status, _) = open.register("203.0.113.1", "me@example.test").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        open.days.kinds(),
        [("registrations", 1), ("emails", 1)].into(),
        "Kratos may have made the account and sent the code"
    );
}

#[test]
fn the_words_of_a_limit_name_the_window_and_the_budgets_numbers() {
    assert_eq!(
        fbx_budget::OPEN_WINDOW.as_secs(),
        3600,
        "the refusals say an hour"
    );
    assert_eq!(fbx_budget::FEEDBACK_MAX_CHARS, 2000);
    assert!(
        fbx_api::support::Unfit::TooLong.words().contains("2,000"),
        "the refusal for a long message names the budget's number"
    );
}

#[tokio::test]
async fn known_disposable_domains_are_refused_before_kratos() {
    let public = Stub::start(weak_passwords_refused()).await;
    let admin = Stub::start(identity(&[])).await;
    let open = Opened::start(&public, &admin, OpenLimits::default()).await;
    let address = ["stranger", "mailinator.com"].join("@");
    let (status, answer) = open.register("203.0.113.7", &address).await;
    assert_eq!(
        (status, &answer["code"]),
        (StatusCode::BAD_REQUEST, &json!("disposable_email"))
    );
    assert_eq!(posts(&public), 0);
}
