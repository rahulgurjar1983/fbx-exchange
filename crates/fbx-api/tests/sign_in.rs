#![doc = "Spec 1i: the before-sign-in limits on the `/auth/` proxy, against an in-memory Kratos under a paused clock."]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use fbx_api::auth::{Call, Holdings, Kratos, Limits, Proxy, Reply, Transport};
use fbx_api::{Clock, ClockHealth, ManualClock};
use fbx_journal::UtcMicros;
use serde_json::{Value, json};
use tower::ServiceExt;

const WRONG_PASSWORD: u64 = 4_000_006;
const WRONG_TOTP: u64 = 4_000_008;
const RIGHT_CODE: &str = "123456";
const MINUTE: Duration = Duration::from_mins(1);

#[derive(Debug)]
struct NoAccounts {
    started: tokio::time::Instant,
}

impl Holdings for NoAccounts {
    fn holds_account<'a>(
        &'a self,
        _identity: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send + 'a>> {
        Box::pin(async { Ok(false) })
    }

    fn monotonic(&self) -> Duration {
        self.started.elapsed()
    }
}

/// Holds no accounts, as [`NoAccounts`], on a clock only the test moves.
#[derive(Debug)]
struct OnClock(Arc<ManualClock>);

impl Holdings for OnClock {
    fn holds_account<'a>(
        &'a self,
        _identity: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send + 'a>> {
        Box::pin(async { Ok(false) })
    }

    fn monotonic(&self) -> Duration {
        self.0.monotonic()
    }
}

const HEALTHY: ClockHealth = ClockHealth {
    offset_ns: 0,
    error_ns: 1_000,
    synced: true,
};

fn manual_clock() -> Arc<ManualClock> {
    Arc::new(ManualClock::new(
        UtcMicros::new(1_794_096_000_000_000),
        HEALTHY,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lookup {
    Found,
    Empty,
    Two,
    Silent,
}

#[derive(Debug)]
struct World {
    identities: Vec<(String, String, String, bool)>,
    sessions: HashMap<String, String>,
    next: u64,
    calls: Vec<String>,
    delete_fails: bool,
    silent_deletes: bool,
    lookup: Lookup,
    silent_logins: bool,
}

#[derive(Debug)]
struct Fake {
    world: Mutex<World>,
    gate: Option<tokio::sync::Semaphore>,
}

impl Fake {
    fn new(gated: bool) -> Arc<Self> {
        Arc::new(Self {
            world: Mutex::new(World {
                identities: vec![
                    ("plain@x.test".into(), id(1), "right".into(), false),
                    ("two@x.test".into(), id(2), "right".into(), true),
                    ("other@x.test".into(), id(3), "right".into(), true),
                ],
                sessions: HashMap::new(),
                next: 0,
                calls: Vec::new(),
                delete_fails: false,
                silent_deletes: false,
                lookup: Lookup::Found,
                silent_logins: false,
            }),
            gate: gated.then(|| tokio::sync::Semaphore::new(0)),
        })
    }

    fn with<T>(&self, f: impl FnOnce(&mut World) -> T) -> T {
        f(&mut self.world.lock().expect("the world"))
    }

    fn calls(&self) -> Vec<String> {
        self.with(|w| w.calls.clone())
    }

    fn count(&self, prefix: &str) -> usize {
        self.calls()
            .iter()
            .filter(|c| c.starts_with(prefix))
            .count()
    }

    fn release(&self, n: usize) {
        self.gate.as_ref().expect("a gated Kratos").add_permits(n);
    }

    fn login(&self, call: &Call) -> Option<Reply> {
        let query = call.url.query().unwrap_or_default().to_owned();
        if query.contains("flow=expired") {
            return Some(reply(
                StatusCode::GONE,
                &json!({"error": {"id": "self_service_flow_expired"}}),
                None,
            ));
        }
        if query.contains("flow=csrf") {
            return Some(reply(
                StatusCode::BAD_REQUEST,
                &json!({"error": {"id": "security_csrf_violation"}}),
                None,
            ));
        }
        if query.contains("flow=unverified") {
            return Some(reply(
                StatusCode::FORBIDDEN,
                &json!({"error": {"id": "session_verified_address_required"}}),
                None,
            ));
        }
        let form: Value = serde_json::from_slice(call.body.as_deref().unwrap_or_default()).ok()?;
        let cookie = call
            .cookie
            .as_ref()
            .and_then(|c| c.to_str().ok())
            .and_then(|c| c.strip_prefix("ory_kratos_session="))
            .map(str::to_owned);
        self.with(|w| match form["method"].as_str() {
            Some("password") => {
                let email = form["identifier"].as_str().unwrap_or_default().to_lowercase();
                let found = w.identities.iter().find(|i| i.0 == email).cloned();
                match found {
                    Some((_, identity, password, totp)) if form["password"] == password.as_str() => {
                        w.next += 1;
                        let session = format!("s{}", w.next);
                        w.sessions.insert(session.clone(), identity.clone());
                        let set = format!("ory_kratos_session={session}; Path=/; HttpOnly; SameSite=Lax");
                        Some(if totp {
                            reply(
                                StatusCode::UNPROCESSABLE_ENTITY,
                                &json!({"error": {"id": "browser_location_change_required"}}),
                                Some(&set),
                            )
                        } else {
                            reply(
                                StatusCode::OK,
                                &json!({"session": {"id": session, "identity": {"id": identity}}}),
                                Some(&set),
                            )
                        })
                    }
                    _ => Some(reply(
                        StatusCode::BAD_REQUEST,
                        &json!({"ui": {"messages": [{"id": WRONG_PASSWORD, "type": "error"}], "nodes": []}}),
                        None,
                    )),
                }
            }
            Some("totp") => match cookie.and_then(|c| w.sessions.get(&c).cloned()) {
                None => Some(reply(StatusCode::UNAUTHORIZED, &json!({"error": {"id": "session_aal1_required"}}), None)),
                Some(_) if form["totp_code"] == RIGHT_CODE => Some(reply(StatusCode::OK, &json!({"session": {}}), None)),
                Some(_) => Some(reply(
                    StatusCode::BAD_REQUEST,
                    &json!({"ui": {"messages": [], "nodes": [{"messages": [{"id": WRONG_TOTP}]}]}}),
                    None,
                )),
            },
            _ => Some(reply(StatusCode::BAD_REQUEST, &json!({}), None)),
        })
    }

    fn admin(&self, call: &Call) -> Option<Reply> {
        let path = call.url.path().to_owned();
        self.with(|w| {
            if call.method == Method::DELETE {
                if w.silent_deletes {
                    return None;
                }
                if w.delete_fails {
                    return Some(reply(StatusCode::INTERNAL_SERVER_ERROR, &json!({}), None));
                }
                let identity = path
                    .trim_start_matches("/admin/identities/")
                    .trim_end_matches("/sessions");
                w.sessions.retain(|_, i| i != identity);
                return Some(reply(StatusCode::NO_CONTENT, &Value::Null, None));
            }
            let wanted = call
                .url
                .query_pairs()
                .find(|(k, _)| k == "credentials_identifier")
                .map(|(_, v)| v.to_lowercase())
                .unwrap_or_default();
            let ids: Vec<Value> = w
                .identities
                .iter()
                .filter(|i| i.0 == wanted)
                .map(|i| json!({"id": i.1}))
                .collect();
            match w.lookup {
                Lookup::Found => Some(reply(StatusCode::OK, &Value::Array(ids), None)),
                Lookup::Empty => Some(reply(StatusCode::OK, &json!([]), None)),
                Lookup::Two => Some(reply(
                    StatusCode::OK,
                    &json!([{"id": id(8)}, {"id": id(9)}]),
                    None,
                )),
                Lookup::Silent => None,
            }
        })
    }
}

fn id(n: u8) -> String {
    format!("00000000-0000-4000-8000-0000000000{n:02x}")
}

fn reply(status: StatusCode, body: &Value, cookie: Option<&str>) -> Reply {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if let Some(c) = cookie {
        headers.append(
            header::SET_COOKIE,
            HeaderValue::from_str(c).expect("a cookie"),
        );
    }
    let body = if body.is_null() {
        Bytes::new()
    } else {
        Bytes::from(body.to_string())
    };
    Reply {
        status,
        headers,
        body,
    }
}

impl Transport for Fake {
    fn send(&self, call: Call) -> Pin<Box<dyn Future<Output = Option<Reply>> + Send + '_>> {
        Box::pin(async move {
            let line = format!(
                "{} {}{}",
                call.method,
                call.url.path(),
                call.url
                    .query()
                    .map(|q| format!("?{q}"))
                    .unwrap_or_default()
            );
            self.with(|w| w.calls.push(line));
            let path = call.url.path().to_owned();
            if path == "/self-service/login" {
                if let Some(gate) = &self.gate {
                    gate.acquire().await.expect("the gate").forget();
                }
                if self.with(|w| w.silent_logins) {
                    return std::future::pending().await;
                }
                return self.login(&call);
            }
            if path.starts_with("/admin/") {
                let answer = self.admin(&call);
                if answer.is_none() {
                    return std::future::pending().await;
                }
                return answer;
            }
            if path == "/sessions/whoami" {
                let known = call
                    .cookie
                    .as_ref()
                    .and_then(|c| c.to_str().ok())
                    .and_then(|c| c.strip_prefix("ory_kratos_session="))
                    .is_some_and(|c| self.with(|w| w.sessions.contains_key(c)));
                return Some(if known {
                    reply(StatusCode::OK, &json!({"active": true}), None)
                } else {
                    reply(
                        StatusCode::UNAUTHORIZED,
                        &json!({"error": {"id": "session_inactive"}}),
                        None,
                    )
                });
            }
            Some(reply(StatusCode::OK, &json!({}), None))
        })
    }
}

fn transport(fake: &Arc<Fake>) -> Arc<dyn Transport> {
    let t: Arc<dyn Transport> = Arc::<Fake>::clone(fake);
    t
}

#[derive(Clone)]
struct Front {
    proxy: Proxy,
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Answer {
    fn code(&self) -> &str {
        self.body["code"].as_str().unwrap_or_default()
    }

    fn cookie(&self) -> String {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|v| v.strip_prefix("ory_kratos_session="))
            .and_then(|v| v.split(';').next())
            .expect("a session cookie")
            .to_owned()
    }
}

impl Front {
    fn new(fake: &Arc<Fake>, limits: Limits) -> Self {
        Self::holding(
            fake,
            limits,
            Arc::new(NoAccounts {
                started: tokio::time::Instant::now(),
            }),
        )
    }

    fn on_clock(fake: &Arc<Fake>, limits: Limits, clock: &Arc<ManualClock>) -> Self {
        Self::holding(fake, limits, Arc::new(OnClock(Arc::clone(clock))))
    }

    fn holding(fake: &Arc<Fake>, limits: Limits, holdings: Arc<dyn Holdings>) -> Self {
        let proxy = Proxy::with_transport(
            Kratos {
                public: "http://kratos-public/".parse().expect("a URL"),
                admin: "http://kratos-admin/".parse().expect("a URL"),
            },
            holdings,
            transport(fake),
            limits,
        );
        Self { proxy }
    }

    async fn post(&self, from: &str, target: &str, body: &Value, cookie: Option<&str>) -> Answer {
        let mut request = Request::post(target)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-forwarded-for", from);
        if let Some(c) = cookie {
            request = request.header(header::COOKIE, format!("ory_kratos_session={c}"));
        }
        let mut request = request
            .body(Body::from(body.to_string()))
            .expect("a request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
        let answer = self
            .proxy
            .router()
            .oneshot(request)
            .await
            .expect("a router never fails");
        let status = answer.status();
        let headers = answer.headers().clone();
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX)
            .await
            .expect("a body");
        Answer {
            status,
            headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    async fn password(&self, from: &str, email: &str, password: &str) -> Answer {
        self.post(
            from,
            "/auth/self-service/login?flow=f",
            &json!({"method": "password", "identifier": email, "password": password, "csrf_token": "t"}),
            None,
        )
        .await
    }

    async fn totp(&self, from: &str, cookie: &str, code: &str) -> Answer {
        self.post(
            from,
            "/auth/self-service/login?flow=f",
            &json!({"method": "totp", "totp_code": code, "csrf_token": "t"}),
            Some(cookie),
        )
        .await
    }
}

async fn settle() {
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
}

const HOME: &str = "192.0.2.10";

#[tokio::test(start_paused = true)]
async fn five_wrong_passwords_at_once_all_reach_kratos_and_the_sixth_waits_out_the_minute() {
    let fake = Fake::new(true);
    let front = Front::new(&fake, Limits::default());
    let mut held = tokio::task::JoinSet::new();
    for _ in 0..5 {
        let f = front.clone();
        held.spawn(async move { f.password(HOME, "two@x.test", "wrong").await.status });
    }
    settle().await;
    assert_eq!(
        fake.count("POST /self-service/login"),
        5,
        "all five reached Kratos"
    );
    let sixth = front.password(HOME, "two@x.test", "wrong").await;
    assert_eq!(
        (sixth.status, sixth.code()),
        (StatusCode::TOO_MANY_REQUESTS, "rate"),
        "a sixth while five are in flight"
    );
    fake.release(5);
    while let Some(done) = held.join_next().await {
        assert_eq!(
            done.expect("a task"),
            StatusCode::BAD_REQUEST,
            "each of the five gets Kratos's answer"
        );
    }
    let later = front.password(HOME, "two@x.test", "wrong").await;
    assert_eq!(
        later.status,
        StatusCode::TOO_MANY_REQUESTS,
        "a sixth later in the minute"
    );
    assert_eq!(
        fake.count("POST /self-service/login"),
        5,
        "neither sixth reached Kratos"
    );
    tokio::time::advance(MINUTE + Duration::from_secs(1)).await;
    fake.release(1);
    let next = front.password(HOME, "two@x.test", "wrong").await;
    assert_eq!(
        next.status,
        StatusCode::BAD_REQUEST,
        "after the minute the next reaches Kratos"
    );
    assert_eq!(fake.count("POST /self-service/login"), 6);
    assert!(
        fake.count("GET /admin/") + fake.count("DELETE /admin/") == 0,
        "a failed sign-in makes no admin call"
    );
}

#[tokio::test(start_paused = true)]
async fn an_unknown_email_is_refused_the_same_way_and_the_identifier_case_does_not_matter() {
    let fake = Fake::new(false);
    let front = Front::new(&fake, Limits::default());
    for _ in 0..5 {
        assert_eq!(
            front.password(HOME, "Nobody@X.test", "wrong").await.status,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            front.password(HOME, "two@x.test", "wrong").await.status,
            StatusCode::BAD_REQUEST
        );
    }
    let unknown = front.password(HOME, "nobody@x.test", "wrong").await;
    let known = front.password(HOME, "TWO@x.test", "wrong").await;
    assert_eq!(
        (unknown.status, known.status),
        (StatusCode::TOO_MANY_REQUESTS, StatusCode::TOO_MANY_REQUESTS)
    );
    assert_eq!(
        unknown.body, known.body,
        "the same refusal for an email that exists and one that does not"
    );
    assert_eq!(
        unknown.headers.get(header::CACHE_CONTROL),
        Some(&HeaderValue::from_static("no-store"))
    );
    assert_eq!(fake.count("POST /self-service/login"), 10);
    assert_eq!(fake.count("GET /admin/"), 0);
}

#[tokio::test(start_paused = true)]
async fn only_kratos_wrong_password_and_wrong_code_answers_count() {
    let fake = Fake::new(false);
    let front = Front::new(&fake, Limits::default());
    for flow in ["expired", "csrf", "unverified"] {
        for _ in 0..5 {
            let a = front
                .post(
                    HOME,
                    &format!("/auth/self-service/login?flow={flow}"),
                    &json!({"method": "password", "identifier": "two@x.test", "password": "wrong", "csrf_token": "t"}),
                    None,
                )
                .await;
            assert_ne!(
                a.status,
                StatusCode::TOO_MANY_REQUESTS,
                "{flow}: {}",
                a.body
            );
        }
    }
    for _ in 0..5 {
        assert_eq!(
            front.password(HOME, "two@x.test", "wrong").await.status,
            StatusCode::BAD_REQUEST
        );
    }
    tokio::time::advance(MINUTE / 2).await;
    assert_eq!(
        front.password(HOME, "two@x.test", "wrong").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    tokio::time::advance(MINUTE / 2 + Duration::from_secs(1)).await;
    assert_eq!(
        front.password(HOME, "two@x.test", "wrong").await.status,
        StatusCode::BAD_REQUEST,
        "a minute after the last failure the next reaches Kratos: a 429 does not extend the count"
    );
    assert_eq!(fake.count("POST /self-service/login"), 15 + 5 + 1);
}

#[tokio::test(start_paused = true)]
async fn the_password_step_remembers_the_identity_from_a_200_or_by_one_lookup_on_a_422() {
    let fake = Fake::new(false);
    let front = Front::new(&fake, Limits::default());
    let plain = front.password(HOME, "plain@x.test", "right").await;
    assert_eq!(plain.status, StatusCode::OK);
    assert_eq!(
        fake.count("GET /admin/"),
        0,
        "a 200 names its identity: no admin call"
    );
    let wrong = front.totp(HOME, &plain.cookie(), "000000").await;
    assert_eq!(
        wrong.status,
        StatusCode::BAD_REQUEST,
        "the 200's cookie is remembered for a later TOTP step"
    );
    let stepped = front.password(HOME, "Two@x.test", "right").await;
    assert_eq!(stepped.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        fake.calls()
            .iter()
            .filter(|c| c.starts_with("GET /admin/"))
            .collect::<Vec<_>>(),
        ["GET /admin/identities?credentials_identifier=Two%40x.test"],
        "one lookup of the identifier"
    );
    let code = front.totp(HOME, &stepped.cookie(), RIGHT_CODE).await;
    assert_eq!(
        code.status,
        StatusCode::OK,
        "the 422's cookie is remembered"
    );
    tokio::time::advance(Duration::from_hours(23)).await;
    let late = front.totp(HOME, &stepped.cookie(), "000000").await;
    assert_eq!(
        late.status,
        StatusCode::BAD_REQUEST,
        "remembered 23 hours on"
    );
    tokio::time::advance(Duration::from_hours(2)).await;
    let gone = front.totp(HOME, &stepped.cookie(), "000000").await;
    assert_eq!(
        (gone.status, gone.code()),
        (StatusCode::UNAUTHORIZED, "session"),
        "forgotten past the session lifespan"
    );
}

#[tokio::test(start_paused = true)]
async fn a_lookup_that_finds_none_two_or_no_answer_is_503() {
    for lookup in [Lookup::Empty, Lookup::Two, Lookup::Silent] {
        let fake = Fake::new(false);
        fake.with(|w| w.lookup = lookup);
        let front = Front::new(&fake, Limits::default());
        let a = front.password(HOME, "two@x.test", "right").await;
        assert_eq!(
            (a.status, a.code()),
            (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
            "{lookup:?}"
        );
        assert!(
            a.headers.get(header::SET_COOKIE).is_none(),
            "{lookup:?}: no session cookie with the 503"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_login_body_names_one_method_and_only_its_own_fields() {
    let fake = Fake::new(false);
    let front = Front::new(&fake, Limits::default());
    for body in [
        json!({"method": "webauthn", "csrf_token": "t"}),
        json!({"method": "password", "identifier": "two@x.test", "password": "p", "totp_code": "1", "csrf_token": "t"}),
        json!({"identifier": "two@x.test", "password": "p", "csrf_token": "t"}),
        json!({"method": "password", "Identifier": "two@x.test", "password": "p", "csrf_token": "t"}),
        json!({"method": "totp", "totp_code": "1", "identifier": "two@x.test", "csrf_token": "t"}),
        json!({"method": ["password"], "identifier": "two@x.test", "password": "p"}),
    ] {
        let a = front
            .post(HOME, "/auth/self-service/login?flow=f", &body, Some("s1"))
            .await;
        assert_eq!(
            (a.status, a.code()),
            (StatusCode::BAD_REQUEST, "body"),
            "{body}"
        );
    }
    assert!(
        fake.calls().is_empty(),
        "nothing reached Kratos: {:?}",
        fake.calls()
    );
}

impl Front {
    async fn get(&self, target: &str, cookie: &str) -> StatusCode {
        let mut request = Request::get(target)
            .header(header::COOKIE, format!("ory_kratos_session={cookie}"))
            .body(Body::empty())
            .expect("a request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
        self.proxy
            .router()
            .oneshot(request)
            .await
            .expect("a router never fails")
            .status()
    }

    async fn stepped(&self) -> String {
        let a = self.password(HOME, "two@x.test", "right").await;
        assert_eq!(a.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", a.body);
        a.cookie()
    }
}

#[tokio::test(start_paused = true)]
async fn five_wrong_codes_lock_the_identity_out_and_end_its_sessions() {
    let fake = Fake::new(false);
    let front = Front::new(&fake, Limits::default());
    let cookie = front.stepped().await;
    for n in 0..5 {
        let a = front.totp(HOME, &cookie, "000000").await;
        assert_eq!(
            a.status,
            StatusCode::BAD_REQUEST,
            "code {n}: Kratos's answer, with no wait"
        );
    }
    settle().await;
    let delete = format!("DELETE /admin/identities/{}/sessions", id(2));
    assert_eq!(fake.count(&delete), 1, "{:?}", fake.calls());
    assert_eq!(
        front.get("/auth/sessions/whoami", &cookie).await,
        StatusCode::UNAUTHORIZED,
        "the session is ended"
    );
    let sixth = front.totp(HOME, &cookie, RIGHT_CODE).await;
    assert_eq!(
        (sixth.status, sixth.code()),
        (StatusCode::TOO_MANY_REQUESTS, "rate")
    );
    assert_eq!(
        fake.count("POST /self-service/login"),
        1 + 5,
        "the sixth reached nothing"
    );
    let admin: Vec<String> = fake
        .calls()
        .into_iter()
        .filter(|c| c.contains("/admin/"))
        .collect();
    assert_eq!(
        admin,
        [
            "GET /admin/identities?credentials_identifier=two%40x.test".to_owned(),
            delete
        ],
        "the proxy's only admin calls are the lookup and the delete"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failing_delete_is_retried_and_the_lockout_holds_past_the_failures_expiry() {
    let fake = Fake::new(false);
    let front = Front::new(&fake, Limits::default());
    let cookie = front.stepped().await;
    fake.with(|w| w.delete_fails = true);
    for _ in 0..5 {
        assert_eq!(
            front.totp(HOME, &cookie, "000000").await.status,
            StatusCode::BAD_REQUEST
        );
    }
    settle().await;
    let delete = format!("DELETE /admin/identities/{}/sessions", id(2));
    assert_eq!(fake.count(&delete), 1);
    tokio::time::advance(fbx_budget::KRATOS_BOUND).await;
    settle().await;
    assert_eq!(fake.count(&delete), 2, "retried after KRATOS_BOUND");
    tokio::time::advance(MINUTE + Duration::from_secs(1)).await;
    settle().await;
    let locked = front.totp(HOME, &cookie, RIGHT_CODE).await;
    assert_eq!(
        locked.status,
        StatusCode::TOO_MANY_REQUESTS,
        "still locked out after the failures expire"
    );
    assert_eq!(fake.count("POST /self-service/login"), 1 + 5);
    fake.with(|w| w.delete_fails = false);
    tokio::time::advance(fbx_budget::KRATOS_BOUND).await;
    settle().await;
    let done = fake.count(&delete);
    tokio::time::advance(fbx_budget::KRATOS_BOUND * 3).await;
    settle().await;
    assert_eq!(fake.count(&delete), done, "no retry after the 204");
    let after = front.totp(HOME, &cookie, RIGHT_CODE).await;
    assert_eq!(
        after.status,
        StatusCode::UNAUTHORIZED,
        "the lockout ended with its delete; Kratos has no session for it"
    );
    assert_eq!(fake.count("POST /self-service/login"), 1 + 5 + 1);
}

#[tokio::test(start_paused = true)]
async fn a_fifth_code_kratos_never_answers_locks_out_too() {
    let fake = Fake::new(false);
    let front = Front::new(&fake, Limits::default());
    let cookie = front.stepped().await;
    for _ in 0..4 {
        assert_eq!(
            front.totp(HOME, &cookie, "000000").await.status,
            StatusCode::BAD_REQUEST
        );
    }
    fake.with(|w| w.silent_logins = true);
    let fifth = front.totp(HOME, &cookie, "000000").await;
    assert_eq!(
        (fifth.status, fifth.code()),
        (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
    );
    settle().await;
    assert_eq!(
        fake.count(&format!("DELETE /admin/identities/{}/sessions", id(2))),
        1
    );
    fake.with(|w| w.silent_logins = false);
    assert_eq!(
        front.totp(HOME, &cookie, RIGHT_CODE).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test(start_paused = true)]
async fn passwords_kratos_never_answers_count_as_failures() {
    let fake = Fake::new(false);
    fake.with(|w| w.silent_logins = true);
    let front = Front::new(&fake, Limits::default());
    for _ in 0..5 {
        assert_eq!(
            front.password(HOME, "two@x.test", "maybe").await.status,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    fake.with(|w| w.silent_logins = false);
    assert_eq!(
        front.password(HOME, "two@x.test", "right").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(fake.count("POST /self-service/login"), 5);
}

#[tokio::test(start_paused = true)]
async fn a_client_that_goes_away_leaves_its_guess_in_flight_until_kratos_answers() {
    let fake = Fake::new(true);
    let front = Front::new(&fake, Limits::default());
    let mut gone = tokio::task::JoinSet::new();
    for _ in 0..5 {
        let f = front.clone();
        gone.spawn(async move { f.password(HOME, "two@x.test", "wrong").await.status });
    }
    settle().await;
    gone.abort_all();
    settle().await;
    assert_eq!(
        front.password(HOME, "two@x.test", "wrong").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    fake.release(5);
    settle().await;
    assert_eq!(
        front.password(HOME, "two@x.test", "wrong").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        fake.count("POST /self-service/login"),
        5,
        "five failures recorded though their clients left"
    );
}

#[tokio::test(start_paused = true)]
async fn a_totp_step_with_a_cookie_the_proxy_does_not_know_is_401() {
    let fake = Fake::new(false);
    let front = Front::new(&fake, Limits::default());
    let a = front.totp(HOME, "never-seen", RIGHT_CODE).await;
    assert_eq!((a.status, a.code()), (StatusCode::UNAUTHORIZED, "session"));
    assert!(fake.calls().is_empty());
}

#[tokio::test(start_paused = true)]
async fn login_submissions_are_limited_per_64_and_per_48() {
    let fake = Fake::new(false);
    let front = Front::new(&fake, Limits::default());
    let mut n = 0;
    let mut wrong = async |from: &str| {
        n += 1;
        front
            .password(from, &format!("u{n}@x.test"), "wrong")
            .await
            .status
    };
    for _ in 0..60 {
        assert_eq!(wrong("2001:db8:1:1::1").await, StatusCode::BAD_REQUEST);
    }
    assert_eq!(
        wrong("2001:db8:1:1::1").await,
        StatusCode::TOO_MANY_REQUESTS,
        "the 61st from one /64"
    );
    assert_eq!(
        wrong("2001:db8:1:1::2").await,
        StatusCode::TOO_MANY_REQUESTS,
        "another address in that /64"
    );
    for _ in 0..60 {
        assert_eq!(
            wrong("2001:db8:1:2::1").await,
            StatusCode::BAD_REQUEST,
            "another /64 of the /48 passes"
        );
    }
    for net in 3..11 {
        for _ in 0..60 {
            assert_eq!(
                wrong(&format!("2001:db8:1:{net:x}::1")).await,
                StatusCode::BAD_REQUEST
            );
        }
    }
    assert_eq!(
        wrong("2001:db8:1:b::1").await,
        StatusCode::TOO_MANY_REQUESTS,
        "the 601st from one /48"
    );
    assert_eq!(
        wrong("192.0.2.77").await,
        StatusCode::BAD_REQUEST,
        "an IPv4 address is its own unit"
    );
    assert_eq!(fake.count("POST /self-service/login"), 600 + 1);
}

#[tokio::test(start_paused = true)]
async fn registration_and_verification_are_limited_per_unit_and_per_48() {
    let fake = Fake::new(false);
    let front = Front::new(&fake, Limits::default());
    let join = async |from: &str, verify: bool| {
        let (target, body) = if verify {
            (
                "/auth/self-service/verification?flow=v",
                json!({"method": "code", "email": "a@x.test", "csrf_token": "t"}),
            )
        } else {
            (
                "/auth/self-service/registration?flow=r",
                json!({"method": "password", "traits": {"email": "a@x.test"}, "password": "p", "csrf_token": "t"}),
            )
        };
        front.post(from, target, &body, None).await.status
    };
    for _ in 0..5 {
        assert_eq!(join("2001:db8:5:1::1", false).await, StatusCode::OK);
        assert_eq!(join("2001:db8:5:1::1", true).await, StatusCode::OK);
    }
    assert_eq!(
        join("2001:db8:5:1::1", false).await,
        StatusCode::TOO_MANY_REQUESTS,
        "the 11th from a unit"
    );
    assert_eq!(
        join("2001:db8:5:1::9", true).await,
        StatusCode::TOO_MANY_REQUESTS,
        "a verification counts the same"
    );
    for net in 2..11 {
        for _ in 0..10 {
            assert_eq!(
                join(&format!("2001:db8:5:{net:x}::1"), false).await,
                StatusCode::OK
            );
        }
    }
    assert_eq!(
        join("2001:db8:5:b::1", false).await,
        StatusCode::TOO_MANY_REQUESTS,
        "the 101st from one /48"
    );
}

#[tokio::test(start_paused = true)]
async fn a_full_failure_table_evicts_no_live_key_and_refuses_a_new_one() {
    let fake = Fake::new(false);
    let front = Front::new(
        &fake,
        Limits {
            failure_keys: 3,
            ..Limits::default()
        },
    );
    for _ in 0..4 {
        assert_eq!(
            front.password(HOME, "two@x.test", "wrong").await.status,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        front
            .password("192.0.2.11", "b@x.test", "wrong")
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        front
            .password("192.0.2.12", "c@x.test", "wrong")
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    let new = front.password("192.0.2.13", "d@x.test", "wrong").await;
    assert_eq!(
        (new.status, new.code()),
        (StatusCode::TOO_MANY_REQUESTS, "rate"),
        "a new key in a full table"
    );
    assert_eq!(
        front.password(HOME, "two@x.test", "wrong").await.status,
        StatusCode::BAD_REQUEST,
        "the fifth"
    );
    assert_eq!(
        front.password(HOME, "two@x.test", "wrong").await.status,
        StatusCode::TOO_MANY_REQUESTS,
        "its count kept"
    );
    tokio::time::advance(MINUTE + Duration::from_secs(1)).await;
    assert_eq!(
        front
            .password("192.0.2.13", "d@x.test", "wrong")
            .await
            .status,
        StatusCode::BAD_REQUEST,
        "an expired key's slot is free"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failure_table_full_of_submissions_in_flight_refuses_a_new_key() {
    let fake = Fake::new(true);
    let front = Front::new(
        &fake,
        Limits {
            failure_keys: 2,
            ..Limits::default()
        },
    );
    let mut held = tokio::task::JoinSet::new();
    for email in ["x@x.test", "y@x.test"] {
        let f = front.clone();
        held.spawn(async move { f.password(HOME, email, "wrong").await.status });
    }
    settle().await;
    assert_eq!(
        front.password(HOME, "z@x.test", "wrong").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    fake.release(2);
    while let Some(done) = held.join_next().await {
        assert_eq!(done.expect("a task"), StatusCode::BAD_REQUEST);
    }
}

#[tokio::test(start_paused = true)]
async fn every_totp_submission_takes_a_pending_slot_and_frees_it_without_a_lockout() {
    let fake = Fake::new(true);
    let front = Front::new(
        &fake,
        Limits {
            pending: 1,
            ..Limits::default()
        },
    );
    fake.release(2);
    let two = front.stepped().await;
    let other = front.password(HOME, "other@x.test", "right").await;
    assert_eq!(other.status, StatusCode::UNPROCESSABLE_ENTITY);
    let first = {
        let f = front.clone();
        tokio::spawn(async move { f.totp(HOME, &two, "000000").await.status })
    };
    settle().await;
    let second = front.totp("192.0.2.20", &other.cookie(), "000000").await;
    assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS, "no free slot");
    fake.release(1);
    assert_eq!(first.await.expect("a task"), StatusCode::BAD_REQUEST);
    fake.release(1);
    let again = front.totp("192.0.2.20", &other.cookie(), "000000").await;
    assert_eq!(
        again.status,
        StatusCode::BAD_REQUEST,
        "the slot was freed without a lockout"
    );
}

#[test]
fn kratos_states_the_session_lifespan_the_proxy_remembers_identities_for() {
    let config = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../deploy/kratos/kratos.yml"
    ))
    .expect("the Kratos config");
    let mut in_session = false;
    let mut lifespan = None;
    for line in config.lines() {
        if !line.starts_with(' ') && !line.is_empty() {
            in_session = line == "session:";
            continue;
        }
        if in_session && let Some(v) = line.strip_prefix("  lifespan: ") {
            lifespan = Some(v.trim().to_owned());
        }
    }
    let hours = fbx_budget::KRATOS_SESSION_LIFESPAN.as_secs() / 3600;
    assert_eq!(fbx_budget::KRATOS_SESSION_LIFESPAN.as_secs() % 3600, 0);
    assert_eq!(
        lifespan,
        Some(format!("{hours}h")),
        "session.lifespan in deploy/kratos/kratos.yml"
    );
}

#[tokio::test(start_paused = true)]
async fn a_delete_kratos_never_answers_is_retried_every_kratos_bound_from_each_start() {
    let fake = Fake::new(false);
    let front = Front::new(&fake, Limits::default());
    let cookie = front.stepped().await;
    fake.with(|w| w.silent_deletes = true);
    for _ in 0..5 {
        assert_eq!(
            front.totp(HOME, &cookie, "000000").await.status,
            StatusCode::BAD_REQUEST
        );
    }
    settle().await;
    let delete = format!("DELETE /admin/identities/{}/sessions", id(2));
    assert_eq!(fake.count(&delete), 1);
    for n in 2..5 {
        tokio::time::advance(fbx_budget::KRATOS_BOUND).await;
        settle().await;
        assert_eq!(
            fake.count(&delete),
            n,
            "attempt {n} starts one KRATOS_BOUND after the last"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_totp_submission_with_an_unknown_cookie_still_takes_its_address_token() {
    let fake = Fake::new(false);
    let front = Front::new(&fake, Limits::default());
    for _ in 0..60 {
        let a = front.totp(HOME, "never-seen", RIGHT_CODE).await;
        assert_eq!(a.status, StatusCode::UNAUTHORIZED);
    }
    let next = front.password(HOME, "two@x.test", "wrong").await;
    assert_eq!(
        (next.status, next.code()),
        (StatusCode::TOO_MANY_REQUESTS, "rate"),
        "the 61st login submission from the unit"
    );
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn an_address_limit_refills_on_the_holdings_clock() {
    let fake = Fake::new(false);
    let clock = manual_clock();
    let front = Front::on_clock(
        &fake,
        Limits {
            login_per_unit: 1,
            ..Limits::default()
        },
        &clock,
    );
    let first = front.password(HOME, "plain@x.test", "right").await;
    assert_eq!(first.status, StatusCode::OK, "the first is admitted");
    let refused = front.password(HOME, "plain@x.test", "right").await;
    assert_eq!(
        (refused.status, refused.code()),
        (StatusCode::TOO_MANY_REQUESTS, "rate"),
        "the burst of one is spent"
    );
    clock.advance(fbx_budget::SIGN_IN_WINDOW.saturating_sub(Duration::from_millis(1)));
    let early = front.password(HOME, "plain@x.test", "right").await;
    assert_eq!(
        (early.status, early.code()),
        (StatusCode::TOO_MANY_REQUESTS, "rate"),
        "1 ms short of the minute on the holdings clock"
    );
    clock.advance(Duration::from_millis(1));
    let refilled = front.password(HOME, "plain@x.test", "right").await;
    assert_eq!(
        refilled.status,
        StatusCode::OK,
        "a minute on the holdings clock refills the bucket: {}",
        refilled.body
    );
    assert_eq!(fake.count("POST /self-service/login"), 2);
}

#[tokio::test]
async fn a_failure_window_ends_on_the_holdings_clock() {
    let fake = Fake::new(false);
    let clock = manual_clock();
    let front = Front::on_clock(&fake, Limits::default(), &clock);
    for _ in 0..fbx_budget::SIGN_IN_FAILURES {
        assert_eq!(
            front.password(HOME, "two@x.test", "wrong").await.status,
            StatusCode::BAD_REQUEST
        );
    }
    let refused = front.password(HOME, "two@x.test", "wrong").await;
    assert_eq!(
        (refused.status, refused.code()),
        (StatusCode::TOO_MANY_REQUESTS, "rate"),
        "the failures fill the window"
    );
    clock.advance(fbx_budget::SIGN_IN_WINDOW);
    let next = front.password(HOME, "two@x.test", "wrong").await;
    assert_eq!(
        next.status,
        StatusCode::BAD_REQUEST,
        "the window ends on the holdings clock and the next reaches Kratos: {}",
        next.body
    );
    assert_eq!(fake.count("POST /self-service/login"), 6);
}

#[tokio::test]
async fn a_remembered_session_ages_on_the_holdings_clock() {
    let fake = Fake::new(false);
    let clock = manual_clock();
    let front = Front::on_clock(&fake, Limits::default(), &clock);
    clock.advance(fbx_budget::SIGN_IN_WINDOW);
    let plain = front.password(HOME, "plain@x.test", "right").await;
    assert_eq!(plain.status, StatusCode::OK);
    let cookie = plain.cookie();
    clock.advance(fbx_budget::KRATOS_SESSION_LIFESPAN.saturating_sub(Duration::from_millis(1)));
    let found = front.totp(HOME, &cookie, RIGHT_CODE).await;
    assert_eq!(
        found.status,
        StatusCode::OK,
        "1 ms short of the lifespan the TOTP step finds the identity: {}",
        found.body
    );
    clock.advance(Duration::from_millis(1));
    let aged = front.totp(HOME, &cookie, RIGHT_CODE).await;
    assert_eq!(
        (aged.status, aged.code()),
        (StatusCode::UNAUTHORIZED, "session"),
        "at the lifespan on the holdings clock the cookie is forgotten"
    );
}
