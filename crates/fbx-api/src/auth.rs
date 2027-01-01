//! The `/auth/` proxy in front of Ory Kratos (spec 1 part 2, "Identity: Ory Kratos", items 2 and 3).
//!
//! It is the only way to Kratos's public API. It forwards only the routes the assurance table
//! allows, and only JSON it has parsed and written again itself.

use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use rand::Rng;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::http::MonoClock;
use crate::sign_in::{self, Login, Refusal, Tables, Ticket};
use crate::sign_up::{self, Held, Open};
use crate::unavailable::Unavailable;

const FLOWS: [&str; 3] = ["registration", "login", "verification"];
const BODY_LIMIT: usize = 65_536;
const INVITE_FILE_LIMIT: usize = 65_536;
const SETTINGS_METHODS: [(&str, &[&str]); 3] = [
    ("password", &["password"]),
    ("profile", &["traits"]),
    ("totp", &["totp_code", "totp_unlink"]),
];
const SIGN_UP_FIELDS: [(&str, &[&str]); 2] = [
    (
        "/self-service/registration",
        &["method", "traits", "password", "csrf_token"],
    ),
    (
        "/self-service/verification",
        &["method", "email", "code", "csrf_token"],
    ),
];
const UNVERIFIED: &str = "session_verified_address_required";
const SESSION_COOKIE: &str = "ory_kratos_session=";
const ANSWER_HEADERS: [header::HeaderName; 2] = [header::CONTENT_TYPE, header::SET_COOKIE];

/// Where Kratos listens: its public API, which the proxy serves under `/auth/`, and its admin
/// API, which only the proxy reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kratos {
    /// Kratos's public API, on the private `identity-admin` network.
    pub public: reqwest::Url,
    /// Kratos's admin API, on the same network; never served to clients.
    pub admin: reqwest::Url,
}

/// One request the proxy makes to Kratos.
#[derive(Debug, Clone)]
pub struct Call {
    /// The request's method.
    pub method: Method,
    /// The whole URL, on Kratos's public or admin API.
    pub url: reqwest::Url,
    /// The client's cookies, joined into one header, if it sent any.
    pub cookie: Option<HeaderValue>,
    /// The JSON the proxy wrote again itself, if the call has a body.
    pub body: Option<Vec<u8>>,
}

/// Kratos's whole answer to a [`Call`].
#[derive(Debug, Clone)]
pub struct Reply {
    /// Its status.
    pub status: StatusCode,
    /// Its headers; the proxy passes on only the content type and cookies.
    pub headers: HeaderMap,
    /// Its whole body.
    pub body: Bytes,
}

/// How the proxy reaches Kratos: over HTTP in the server, or in memory in a test, so the
/// proxy's one bound over a request can be held under a paused clock, as
/// [`crate::read_within_bound`] holds chrony's.
pub trait Transport: Send + Sync + std::fmt::Debug {
    /// Sends `call` and reads Kratos's whole answer; `None` if Kratos gave none.
    fn send(&self, call: Call) -> Pin<Box<dyn Future<Output = Option<Reply>> + Send + '_>>;
}

#[derive(Debug)]
struct Http(reqwest::Client);

impl Transport for Http {
    fn send(&self, call: Call) -> Pin<Box<dyn Future<Output = Option<Reply>> + Send + '_>> {
        Box::pin(async move {
            let mut req = self
                .0
                .request(call.method, call.url)
                .header(header::ACCEPT, "application/json");
            if let Some(c) = call.cookie {
                req = req.header(header::COOKIE, c);
            }
            if let Some(b) = call.body {
                req = req.header(header::CONTENT_TYPE, "application/json").body(b);
            }
            let answer = req.send().await.ok()?;
            let status = answer.status();
            let headers = answer.headers().clone();
            let body = answer.bytes().await.ok()?;
            Some(Reply {
                status,
                headers,
                body,
            })
        })
    }
}

/// Account state used to enforce the AAL2 settings guard (spec 1 part 2, the assurance table).
pub trait Holdings: Send + Sync + std::fmt::Debug {
    /// Whether `identity` has an opening or open account that requires AAL2 for TOTP enrolment.
    fn holds_account<'a>(
        &'a self,
        identity: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, String>> + Send + 'a>>;

    /// The hop whose `X-Forwarded-For` names the client: the server's own setting, loopback
    /// unless it says otherwise.
    fn trusted_hop(&self) -> crate::http::TrustedHop {
        crate::http::TrustedHop::Loopback
    }

    /// The monotonic time of the clock the service runs on, which the limits before sign-in
    /// read.
    fn monotonic(&self) -> std::time::Duration;

    /// The private identity observations for a test-money exchange, when it has a store.
    fn competition_keys(&self) -> Option<&crate::keys::Keys> {
        None
    }

    /// Whether the existing mailboxes have been imported for a competition.
    fn competition_ready(&self) -> bool {
        true
    }

    /// Whether this process still holds its lease; without it the proxy answers only 503
    /// `stopped` (plan 1zg rule 3).
    fn leased(&self) -> bool {
        true
    }
}

pub use crate::sign_in::Limits;

/// The proxy: build it once, then serve [`Proxy::router`] beside the API.
#[derive(Clone, Debug)]
pub struct Proxy {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    kratos: Kratos,
    transport: Arc<dyn Transport>,
    holdings: Arc<dyn Holdings>,
    tables: Tables,
    invites: Option<PathBuf>,
    open: Option<sign_up::State>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Flow,
    Logout,
    Whoami,
    SettingsRead,
    SettingsSubmit,
}

enum Session {
    Aal1(String),
    Aal2(String),
}

struct CompetitionSubmission {
    email: String,
    identity: Option<String>,
    client: IpAddr,
}

#[derive(Default)]
struct Submission {
    held: Option<Held>,
    competition: Option<CompetitionSubmission>,
    enrolling: Option<String>,
}

struct Halt(Box<Response>);

impl Halt {
    fn new(r: Response) -> Self {
        Self(Box::new(r))
    }

    fn into_inner(self) -> Response {
        *self.0
    }
}

/// Why the proxy could not be built.
#[derive(Debug)]
pub struct ProxyError(String);

impl std::fmt::Display for ProxyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProxyError {}

impl Proxy {
    /// Builds the proxy's HTTP client for `kratos`, asking `holdings` whether an identity has an
    /// account.
    ///
    /// # Errors
    ///
    /// Fails if the HTTP client cannot be built.
    pub fn new(kratos: Kratos, holdings: Arc<dyn Holdings>) -> Result<Self, ProxyError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(fbx_budget::KRATOS_BOUND)
            .build()
            .map_err(|e| ProxyError(format!("the Kratos client: {e}")))?;
        Ok(Self::with_transport(
            kratos,
            holdings,
            Arc::new(Http(client)),
            Limits::default(),
        ))
    }

    /// Builds the proxy over `transport` instead of HTTP, holding `limits` before sign-in.
    #[must_use]
    pub fn with_transport(
        kratos: Kratos,
        holdings: Arc<dyn Holdings>,
        transport: Arc<dyn Transport>,
        limits: Limits,
    ) -> Self {
        let mut secret = [0_u8; 32];
        rand::rng().fill_bytes(&mut secret);
        let clock = Arc::clone(&holdings);
        let clock = MonoClock(Arc::new(move || clock.monotonic()));
        Self {
            inner: Arc::new(Inner {
                kratos,
                transport,
                holdings,
                tables: Tables::new(limits, secret, clock),
                invites: None,
                open: None,
            }),
        }
    }

    /// Enables invitation checks using a file that must be readable and well formed.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read or parsed, or if the proxy is already shared.
    pub fn with_invites(mut self, path: PathBuf) -> Result<Self, ProxyError> {
        validate_invites(&path)?;
        let inner = Arc::get_mut(&mut self.inner)
            .ok_or_else(|| ProxyError("the proxy is already shared".to_owned()))?;
        inner.invites = Some(path);
        Ok(self)
    }

    /// Opens registration to any address, under the limits of [`crate::sign_up`].
    ///
    /// # Errors
    ///
    /// Fails if the proxy already checks an invite list, which is the other mode, or is already
    /// shared.
    pub fn with_open_registration(mut self, open: Open) -> Result<Self, ProxyError> {
        let inner = Arc::get_mut(&mut self.inner)
            .ok_or_else(|| ProxyError("the proxy is already shared".to_owned()))?;
        if inner.invites.is_some() {
            return Err(ProxyError(
                "open registration and an invite list are two modes, not both".to_owned(),
            ));
        }
        let holdings = Arc::clone(&inner.holdings);
        let clock = MonoClock(Arc::new(move || holdings.monotonic()));
        inner.open = Some(sign_up::State::new(open, &clock));
        Ok(self)
    }

    /// Imports existing Kratos mailboxes for test-money signup and faucet admission.
    ///
    /// # Errors
    ///
    /// Fails if the identity service or the identity store cannot supply a page.
    pub async fn import_competition_mailboxes(&self) -> Result<(), ProxyError> {
        if let Some(keys) = self.inner.holdings.competition_keys() {
            self.inner.import_mailboxes(keys).await.map_err(|_halt| {
                ProxyError(
                    "the competition mailbox import could not read or store the identities".into(),
                )
            })?;
        }
        Ok(())
    }

    /// The `/auth/` routes; everything else under `/auth/` is 404 and reaches nothing.
    pub fn router(&self) -> Router {
        Router::new()
            .route("/auth", axum::routing::any(proxy))
            .route("/auth/", axum::routing::any(proxy))
            .route("/auth/{*rest}", axum::routing::any(proxy))
            .with_state(Arc::clone(&self.inner))
    }
}

fn parse_invites(bytes: &[u8]) -> Result<Vec<String>, ProxyError> {
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        return Err(ProxyError("invite file lacks a final newline".to_owned()));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_invalid| ProxyError("invite file is not UTF-8".to_owned()))?;
    let mut addresses = Vec::new();
    for line in text.split('\n') {
        let address = line.trim_matches(|c: char| c.is_ascii_whitespace());
        if address.is_empty() {
            continue;
        }
        let mut parts = address.split('@');
        let valid_parts = matches!((parts.next(), parts.next(), parts.next()),
            (Some(left), Some(right), None) if !left.is_empty() && !right.is_empty());
        if !valid_parts || !address.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
            return Err(ProxyError(
                "invite file contains a malformed address".to_owned(),
            ));
        }
        addresses.push(address.to_ascii_lowercase());
    }
    Ok(addresses)
}

fn read_invites(path: &Path) -> Result<Vec<String>, ProxyError> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| ProxyError(format!("cannot read invite file: {e}")))?;
    if !file
        .metadata()
        .map_err(|e| ProxyError(format!("cannot read invite file: {e}")))?
        .is_file()
    {
        return Err(ProxyError("invite file is not a regular file".to_owned()));
    }
    let mut bytes = Vec::new();
    file.take(
        u64::try_from(INVITE_FILE_LIMIT)
            .expect("limit fits")
            .checked_add(1)
            .expect("limit fits"),
    )
    .read_to_end(&mut bytes)
    .map_err(|e| ProxyError(format!("cannot read invite file: {e}")))?;
    if bytes.len() > INVITE_FILE_LIMIT {
        return Err(ProxyError("invite file is too large".to_owned()));
    }
    parse_invites(&bytes)
}

/// Checks that an invite file can be read and contains valid entries.
///
/// # Errors
///
/// Fails if the file cannot be read or parsed.
pub fn validate_invites(path: &Path) -> Result<(), ProxyError> {
    read_invites(path).map(|_| ())
}

fn route(method: &Method, path: &str) -> Option<Route> {
    if *method == Method::GET && path == "/sessions/whoami" {
        return Some(Route::Whoami);
    }
    let rest = path.strip_prefix("/self-service/")?;
    if *method == Method::GET && (rest == "logout/browser" || rest == "logout") {
        return Some(Route::Logout);
    }
    if *method == Method::GET && (rest == "settings/browser" || rest == "settings/flows") {
        return Some(Route::SettingsRead);
    }
    if *method == Method::POST && rest == "settings" {
        return Some(Route::SettingsSubmit);
    }
    FLOWS.iter().find_map(|flow| {
        let tail = rest.strip_prefix(flow)?;
        let get = *method == Method::GET && (tail == "/browser" || tail == "/flows");
        let post = *method == Method::POST && tail.is_empty();
        (get || post).then_some(Route::Flow)
    })
}

fn refuse(status: StatusCode, code: &'static str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"code": code, "message": message})),
    )
        .into_response()
}

fn halt(status: StatusCode, code: &'static str, message: &str) -> Halt {
    Halt::new(refuse(status, code, message))
}

fn unavailable() -> Halt {
    Halt::new(Unavailable::Unavailable.answer("the identity service did not answer"))
}

fn not_found() -> Halt {
    halt(StatusCode::NOT_FOUND, "not_found", "no such route")
}

fn json_body(headers: &HeaderMap, body: &[u8]) -> Result<Vec<u8>, Halt> {
    let bad = |m: &str| halt(StatusCode::BAD_REQUEST, "body", m);
    let kind = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(str::trim);
    if !kind.is_some_and(|k| k.eq_ignore_ascii_case("application/json")) {
        return Err(bad("a Kratos flow takes application/json only"));
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(v @ Value::Object(_)) => {
            serde_json::to_vec(&v).map_err(|_unwritable| bad("the body cannot be written again"))
        }
        Ok(_) => Err(bad("the body must be a JSON object")),
        Err(_unparsed) => Err(bad("the body is not JSON")),
    }
}

fn read_form(form: Option<&[u8]>) -> Value {
    form.and_then(|b| serde_json::from_slice(b).ok())
        .unwrap_or(Value::Null)
}

fn settings_method(form: &Value) -> Result<&'static str, Halt> {
    let bad = |m: &str| halt(StatusCode::BAD_REQUEST, "body", m);
    let fields = form
        .as_object()
        .ok_or_else(|| bad("a settings submission is a JSON object"))?;
    let named = form["method"].as_str().unwrap_or_default();
    let (method, own) = SETTINGS_METHODS
        .iter()
        .find(|(m, _)| *m == named)
        .ok_or_else(|| {
            bad("a settings submission names password, profile or totp as its method")
        })?;
    for key in fields.keys() {
        let known = key == "csrf_token" || key == "method" || own.contains(&key.as_str());
        if !known {
            return Err(bad(
                "a settings submission carries only its method's own fields, in lower case",
            ));
        }
    }
    Ok(method)
}

fn sign_up_fields(path: &str, form: &Value) -> Result<(), Halt> {
    let known = SIGN_UP_FIELDS.iter().any(|(flow, own)| {
        *flow == path
            && form
                .as_object()
                .is_some_and(|fields| fields.keys().all(|key| own.contains(&key.as_str())))
    });
    if known {
        Ok(())
    } else {
        Err(halt(
            StatusCode::BAD_REQUEST,
            "body",
            "a sign-up submission carries only its flow's own fields, in lower case",
        ))
    }
}

/// The same login submission with a password no account has, so Kratos refuses it as it refuses
/// any wrong password and emails nothing.
fn with_no_ones_password(form: &[u8]) -> Result<Vec<u8>, Halt> {
    let mut v: Value = serde_json::from_slice(form).map_err(|_unparsed| unavailable())?;
    let mut drawn = [0_u8; 32];
    rand::rng().fill_bytes(&mut drawn);
    v["password"] = Value::String(crate::signing::hex(&drawn));
    serde_json::to_vec(&v).map_err(|_unwritable| unavailable())
}

/// Whether Kratos emailed a code while it answered a login: it did when it says the address must
/// be verified first, and may have when its answer is lost or a failure of its own.
fn sign_in_emailed(answer: &Result<Reply, Halt>) -> bool {
    answer.as_ref().map_or(true, |a| {
        a.status.is_server_error() || error_id(&a.body).as_deref() == Some(UNVERIFIED)
    })
}

fn settings_target(path: &str, query: Option<&str>) -> Result<String, Halt> {
    let bad = || {
        halt(
            StatusCode::BAD_REQUEST,
            "body",
            "a settings submission names its flow",
        )
    };
    let mut url =
        reqwest::Url::parse(&format!("http://kratos{path}")).map_err(|_unparsed| bad())?;
    let flow = reqwest::Url::parse(&format!("http://kratos/?{}", query.unwrap_or_default()))
        .map_err(|_unparsed| bad())?
        .query_pairs()
        .find(|(k, _)| k == "flow")
        .map(|(_, v)| v.into_owned())
        .filter(|v| !v.is_empty())
        .ok_or_else(bad)?;
    url.query_pairs_mut().append_pair("flow", &flow);
    Ok(format!(
        "{}?{}",
        url.path(),
        url.query().unwrap_or_default()
    ))
}

pub(crate) fn joined_cookies(headers: &HeaderMap) -> Option<HeaderValue> {
    let parts: Vec<&str> = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';').map(str::trim))
        .filter(|part| {
            !part.is_empty()
                && !part.starts_with("fbx_guest=")
                && !part.starts_with("__Host-fbx_guest=")
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    HeaderValue::from_str(&parts.join("; ")).ok()
}

fn error_id(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    v["error"]["id"].as_str().map(str::to_owned)
}

fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == '-'
            } else {
                c.is_ascii_digit() || ('a'..='f').contains(&c)
            }
        })
}

/// Kratos's answer to the client. A 502, 503 or 504 from Kratos becomes the typed 503
/// `unavailable` with its `Retry-After`, outcome unknown: the identity service may have acted
/// (plan 1zg section 5.4).
fn relay(status: StatusCode, headers: &HeaderMap, body: Bytes) -> Response {
    if status == Unavailable::STATUS
        || status == StatusCode::BAD_GATEWAY
        || status == StatusCode::GATEWAY_TIMEOUT
    {
        return Unavailable::Unavailable.answer("the identity service did not answer");
    }
    let mut r = (status, body).into_response();
    for name in ANSWER_HEADERS {
        for v in headers.get_all(&name) {
            r.headers_mut().append(name.clone(), v.clone());
        }
    }
    r
}

fn into_response(answer: Reply) -> Response {
    relay(answer.status, &answer.headers, answer.body)
}

fn rate() -> Halt {
    halt(
        StatusCode::TOO_MANY_REQUESTS,
        "rate",
        "too many sign-in attempts; wait a minute",
    )
}

fn session_cookie(joined: &HeaderValue) -> Option<String> {
    joined
        .to_str()
        .ok()?
        .split(';')
        .find_map(|c| c.trim().strip_prefix(SESSION_COOKIE))
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn new_session_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| v.strip_prefix(SESSION_COOKIE))
        .and_then(|v| v.split(';').next())
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

impl Inner {
    fn client(&self, headers: &HeaderMap, peer: Option<SocketAddr>) -> Result<IpAddr, Halt> {
        let peer = peer.ok_or_else(unavailable)?;
        crate::http::forwarded_client(
            &self.holdings.trusted_hop(),
            headers,
            crate::http::canonical(peer.ip()),
        )
        .ok_or_else(|| {
            halt(
                StatusCode::BAD_REQUEST,
                "framing",
                "the client's address is missing or malformed",
            )
        })
    }

    async fn login(
        self: &Arc<Self>,
        client: IpAddr,
        login: Login,
        target: &str,
        cookie: Option<HeaderValue>,
        form: Vec<u8>,
    ) -> Result<Response, Halt> {
        let session = cookie.as_ref().and_then(session_cookie);
        let ticket = self
            .tables
            .admit(login, client, session.as_deref())
            .map_err(|refused| match refused {
                Refusal::Rate => rate(),
                Refusal::Session => halt(StatusCode::UNAUTHORIZED, "session", "sign in again"),
            })?;
        let inner = Arc::clone(self);
        let target = target.to_owned();
        tokio::spawn(async move {
            inner
                .forward_login(client, &ticket, &target, cookie, form)
                .await
        })
        .await
        .map_err(|_stopped| unavailable())?
    }

    /// Sends a password step to Kratos with its possible code counted first (see
    /// [`sign_up::State::sign_in`]). Over a limit, only a verified address's own password goes
    /// through, and every wrong password gets one refusal, so the answer does not tell whether
    /// the address has an account.
    async fn password_step(
        &self,
        open: &sign_up::State,
        client: IpAddr,
        identifier: &str,
        target: &str,
        cookie: Option<&HeaderValue>,
        form: Vec<u8>,
    ) -> (Result<Reply, Halt>, bool) {
        let code = open.sign_in(client, identifier).await;
        let over = code.is_none();
        let form = if over && !self.verified(identifier).await {
            match with_no_ones_password(&form) {
                Ok(form) => form,
                Err(halted) => return (Err(halted), over),
            }
        } else {
            form
        };
        let answer = self.public(Method::POST, target, cookie, Some(form)).await;
        if let Some(code) = code
            && !sign_in_emailed(&answer)
        {
            tokio::spawn(open.sign_in_sent_nothing(code).settle(false));
        }
        (answer, over)
    }

    async fn forward_login(
        self: &Arc<Self>,
        client: IpAddr,
        ticket: &Ticket,
        target: &str,
        cookie: Option<HeaderValue>,
        form: Vec<u8>,
    ) -> Result<Response, Halt> {
        let (answer, over) = if let (Some(open), Login::Password(identifier)) =
            (&self.open, Tables::login(ticket))
        {
            self.password_step(open, client, identifier, target, cookie.as_ref(), form)
                .await
        } else {
            let sent = self.public(Method::POST, target, cookie.as_ref(), Some(form));
            (sent.await, false)
        };
        let failed = answer.as_ref().map_or(true, |a| {
            sign_in::is_failure(a.status.as_u16(), &a.body, Tables::login(ticket))
        });
        if self.tables.finish(ticket, failed)
            && let Some(identity) = ticket.identity()
        {
            self.lock_out(identity.to_owned());
        }
        let answer = answer?;
        if over && failed {
            return Err(open_refusal(sign_up::Refusal::SignIn));
        }
        if let Login::Password(identifier) = Tables::login(ticket)
            && let Some(new) = new_session_cookie(&answer.headers)
        {
            let identity = if answer.status == StatusCode::OK {
                let v: Value = serde_json::from_slice(&answer.body).unwrap_or(Value::Null);
                v["session"]["identity"]["id"]
                    .as_str()
                    .filter(|id| is_uuid(id))
                    .map(str::to_owned)
            } else if answer.status == StatusCode::UNPROCESSABLE_ENTITY
                && error_id(&answer.body).as_deref() == Some("browser_location_change_required")
            {
                Some(self.identity_of(identifier).await?)
            } else {
                None
            };
            if let Some(id) = identity {
                self.tables.remember(&new, &id);
            }
        }
        if matches!(Tables::login(ticket), Login::Totp)
            && let (Some(id), Some(keys)) = (ticket.identity(), self.holdings.competition_keys())
            && (answer.status.is_success()
                || (answer.status == StatusCode::UNPROCESSABLE_ENTITY
                    && error_id(&answer.body).as_deref()
                        == Some("browser_location_change_required")
                    && new_session_cookie(&answer.headers).is_some()))
        {
            keys.observe_network(id, client)
                .await
                .map_err(|_failed| unavailable())?;
        }
        Ok(into_response(answer))
    }

    async fn identities(&self, identifier: &str) -> Result<Vec<Value>, Halt> {
        let mut url = reqwest::Url::parse("http://kratos/admin/identities")
            .map_err(|_unparsed| unavailable())?;
        url.query_pairs_mut()
            .append_pair("credentials_identifier", identifier);
        let target = format!("{}?{}", url.path(), url.query().unwrap_or_default());
        let answer = self
            .send(Method::GET, &self.kratos.admin, &target, None, None)
            .await?;
        if !answer.status.is_success() {
            return Err(unavailable());
        }
        serde_json::from_slice(&answer.body).map_err(|_unparsed| unavailable())
    }

    /// Whether `identifier` has an account whose address is verified; no when Kratos cannot say.
    async fn verified(&self, identifier: &str) -> bool {
        self.identities(&sign_up::plain(identifier))
            .await
            .is_ok_and(|found| {
                found.iter().any(|identity| {
                    identity["verifiable_addresses"]
                        .as_array()
                        .is_some_and(|all| all.iter().any(|a| a["verified"] == Value::Bool(true)))
                })
            })
    }

    /// Whether Kratos emailed the code a request asked for: it emails none, and says nothing of
    /// it, when the address has no account. An unread answer counts as emailed.
    async fn emailed(&self, asked: Option<&str>) -> bool {
        let Some(address) = asked else {
            return true;
        };
        self.identities(address)
            .await
            .map_or(true, |found| !found.is_empty())
    }

    async fn identity_of(&self, identifier: &str) -> Result<String, Halt> {
        match self.identities(identifier).await?.as_slice() {
            [one] => one["id"]
                .as_str()
                .filter(|id| is_uuid(id))
                .map(str::to_owned)
                .ok_or_else(unavailable),
            _ => Err(unavailable()),
        }
    }

    fn lock_out(self: &Arc<Self>, identity: String) {
        let inner = Arc::clone(self);
        tokio::spawn(async move {
            let target = format!("/admin/identities/{identity}/sessions");
            loop {
                let next = tokio::time::Instant::now()
                    .checked_add(fbx_budget::KRATOS_BOUND)
                    .unwrap_or_else(tokio::time::Instant::now);
                let ended = inner
                    .send(Method::DELETE, &inner.kratos.admin, &target, None, None)
                    .await
                    .is_ok_and(|a| {
                        a.status == StatusCode::NO_CONTENT || a.status == StatusCode::NOT_FOUND
                    });
                if ended {
                    inner.tables.unlock(&identity);
                    return;
                }
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the lock-out retries the Kratos session delete once per `KRATOS_BOUND` until the sessions are gone"
                )]
                tokio::time::sleep_until(next).await;
            }
        });
    }

    async fn send(
        &self,
        method: Method,
        base: &reqwest::Url,
        target: &str,
        cookie: Option<&HeaderValue>,
        body: Option<Vec<u8>>,
    ) -> Result<Reply, Halt> {
        let url = base
            .join(target.trim_start_matches('/'))
            .map_err(|_unjoinable| not_found())?;
        let call = self.transport.send(Call {
            method,
            url,
            cookie: cookie.cloned(),
            body,
        });
        tokio::time::timeout(fbx_budget::KRATOS_BOUND, call)
            .await
            .ok()
            .flatten()
            .ok_or_else(unavailable)
    }

    async fn public(
        &self,
        method: Method,
        target: &str,
        cookie: Option<&HeaderValue>,
        body: Option<Vec<u8>>,
    ) -> Result<Reply, Halt> {
        self.send(method, &self.kratos.public, target, cookie, body)
            .await
    }

    async fn whoami(&self, cookie: Option<&HeaderValue>) -> Result<Reply, Halt> {
        let answer = self
            .public(Method::GET, "/sessions/whoami", cookie, None)
            .await?;
        if answer.status != StatusCode::FORBIDDEN {
            return Ok(answer);
        }
        if error_id(&answer.body).as_deref() == Some("session_aal2_required") {
            return Err(Halt::new(self.step_up(cookie).await));
        }
        Err(Halt::new(into_response(answer)))
    }

    async fn session(&self, cookie: Option<&HeaderValue>) -> Result<Session, Halt> {
        let answer = self.whoami(cookie).await?;
        if !answer.status.is_success() {
            return Err(Halt::new(into_response(answer)));
        }
        let v: Value = serde_json::from_slice(&answer.body).map_err(|_unparsed| unavailable())?;
        let id = v["identity"]["id"].as_str().unwrap_or_default().to_owned();
        let none = || halt(StatusCode::UNAUTHORIZED, "session", "no active session");
        if !is_uuid(&id) || v["active"] != Value::Bool(true) {
            return Err(none());
        }
        match v["authenticator_assurance_level"].as_str() {
            Some("aal2") => Ok(Session::Aal2(id)),
            Some("aal1") => Ok(Session::Aal1(id)),
            _ => Err(none()),
        }
    }

    async fn step_up(&self, cookie: Option<&HeaderValue>) -> Response {
        let answer = match self
            .public(
                Method::GET,
                "/self-service/login/browser?aal=aal2",
                cookie,
                None,
            )
            .await
        {
            Ok(a) => a,
            Err(r) => return r.into_inner(),
        };
        let cookies: Vec<HeaderValue> = answer
            .headers
            .get_all(header::SET_COOKIE)
            .iter()
            .cloned()
            .collect();
        let flow = serde_json::from_slice::<Value>(&answer.body)
            .ok()
            .and_then(|v| v["id"].as_str().map(str::to_owned));
        let Some(flow) = flow else {
            return unavailable().into_inner();
        };
        let mut r = (
            StatusCode::FORBIDDEN,
            axum::Json(json!({
                "code": "aal",
                "message": "sign in with your second factor",
                "flow": flow,
            })),
        )
            .into_response();
        for c in cookies {
            r.headers_mut().append(header::SET_COOKIE, c);
        }
        r
    }

    async fn credentials(&self, identity: &str) -> Result<Vec<String>, Halt> {
        if !is_uuid(identity) {
            return Err(unavailable());
        }
        let answer = self
            .send(
                Method::GET,
                &self.kratos.admin,
                &format!("/admin/identities/{identity}"),
                None,
                None,
            )
            .await?;
        if !answer.status.is_success() {
            return Err(unavailable());
        }
        let v: Value = serde_json::from_slice(&answer.body).map_err(|_unparsed| unavailable())?;
        let map = v["credentials"].as_object().ok_or_else(unavailable)?;
        Ok(map.keys().cloned().collect())
    }

    async fn settings_allowed(
        &self,
        session: &Session,
        method: &str,
        form: &Value,
    ) -> Result<(), Halt> {
        let aal = || {
            halt(
                StatusCode::FORBIDDEN,
                "aal",
                "this change needs a second-factor sign-in",
            )
        };
        let unlinks = !matches!(
            form.get("totp_unlink"),
            None | Some(Value::Null | Value::Bool(false))
        );
        match session {
            Session::Aal1(identity) => {
                let adds_totp = method == "totp"
                    && form["totp_code"].as_str().is_some_and(|c| !c.is_empty())
                    && form.get("totp_unlink").is_none();
                if !adds_totp
                    || self
                        .credentials(identity)
                        .await?
                        .iter()
                        .any(|c| c == "totp")
                {
                    return Err(aal());
                }
                let held = self
                    .holdings
                    .holds_account(identity)
                    .await
                    .map_err(|_unread| unavailable())?;
                if held {
                    return Err(aal());
                }
                Ok(())
            }
            Session::Aal2(_) if method == "totp" && unlinks => Err(aal()),
            Session::Aal2(_) => Ok(()),
        }
    }

    async fn check_invite(&self, email: Option<&Value>) -> Result<(), Halt> {
        let Some(path) = &self.invites else {
            return Ok(());
        };
        let path = path.clone();
        let addresses = tokio::task::spawn_blocking(move || read_invites(&path))
            .await
            .map_err(|_stopped| unavailable())?
            .map_err(|_invalid| unavailable())?;
        if email
            .and_then(Value::as_str)
            .is_some_and(|value| addresses.contains(&value.to_ascii_lowercase()))
        {
            Ok(())
        } else {
            Err(halt(
                StatusCode::FORBIDDEN,
                "invite",
                "registration is by invitation",
            ))
        }
    }

    async fn open_gate(
        &self,
        client: IpAddr,
        path: &str,
        form: Option<&[u8]>,
    ) -> Result<Option<Held>, Halt> {
        let Some(open) = &self.open else {
            return Ok(None);
        };
        let parsed = read_form(form);
        let taken = if path == "/self-service/registration" {
            open.registration(
                client,
                parsed
                    .get("traits")
                    .and_then(|traits| traits.get("email"))
                    .and_then(Value::as_str),
            )
            .await
        } else if path == "/self-service/verification"
            && let Some(email) = parsed.get("email").and_then(Value::as_str)
        {
            open.email(client, email).await
        } else {
            return Ok(None);
        };
        taken.map(Some).map_err(open_refusal)
    }

    async fn import_mailboxes(&self, keys: &crate::keys::Keys) -> Result<(), Halt> {
        let mut target = "/admin/identities?page_size=250".to_owned();
        let mut pages = std::collections::HashSet::new();
        while pages.insert(target.clone()) {
            let page = self
                .send(Method::GET, &self.kratos.admin, &target, None, None)
                .await?;
            if !page.status.is_success() {
                return Err(unavailable());
            }
            let identities: Vec<Value> =
                serde_json::from_slice(&page.body).map_err(|_unparsed| unavailable())?;
            let mail: Vec<_> = identities
                .iter()
                .filter_map(|identity| {
                    let id = identity["id"].as_str().filter(|id| is_uuid(id))?;
                    let address = identity["traits"]["email"].as_str()?;
                    Some((address.to_owned(), id.to_owned()))
                })
                .collect();
            keys.import_mailboxes(&mail)
                .await
                .map_err(|_store| unavailable())?;
            let next = page
                .headers
                .get_all(header::LINK)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .flat_map(|value| value.split(','))
                .filter_map(|value| value.trim().split_once('>'))
                .find(|(_, properties)| {
                    properties
                        .split(';')
                        .any(|part| matches!(part.trim(), "rel=next" | "rel=\"next\""))
                });
            let Some((url, _)) = next else { return Ok(()) };
            let url = self
                .kratos
                .admin
                .join(url.trim_start_matches('<'))
                .map_err(|_invalid| unavailable())?;
            if url.path() != "/admin/identities" {
                return Err(unavailable());
            }
            target = format!("/admin/identities?{}", url.query().ok_or_else(unavailable)?);
        }
        Err(unavailable())
    }

    async fn competition_submit(
        &self,
        target: &str,
        cookie: Option<&HeaderValue>,
        form: Option<Vec<u8>>,
        entry: CompetitionSubmission,
    ) -> Result<Reply, Halt> {
        if entry.email.len() > 320 {
            return Err(halt(
                StatusCode::BAD_REQUEST,
                "signup_address",
                "the email address is too long",
            ));
        }
        if crate::competition::disposable(&entry.email) {
            return Err(halt(
                StatusCode::BAD_REQUEST,
                "disposable_email",
                "use an email provider that keeps your mailbox",
            ));
        }
        let Some(keys) = self.holdings.competition_keys() else {
            return self.public(Method::POST, target, cookie, form).await;
        };
        if !self.holdings.competition_ready() {
            return Err(unavailable());
        }
        let Some(ticket) = keys
            .reserve_signup(&entry.email, entry.identity.as_deref())
            .await
            .map_err(|_failed| unavailable())?
        else {
            return Err(halt(
                StatusCode::BAD_REQUEST,
                "signup_address",
                "that email address cannot be used here",
            ));
        };
        let answer = self.public(Method::POST, target, cookie, form).await;
        if let Ok(reply) = &answer {
            if reply.status.is_success() {
                let response: Value =
                    serde_json::from_slice(&reply.body).map_err(|_failed| unavailable())?;
                let owner = entry
                    .identity
                    .as_deref()
                    .or_else(|| response["identity"]["id"].as_str())
                    .filter(|id| is_uuid(id))
                    .ok_or_else(unavailable)?;
                keys.finish_signup(&ticket, Some(owner), entry.client)
                    .await
                    .map_err(|_failed| unavailable())?;
            } else if reply.status.is_client_error() {
                keys.finish_signup(&ticket, None, entry.client)
                    .await
                    .map_err(|_failed| unavailable())?;
            }
        }
        answer
    }

    async fn guard_settings(
        &self,
        cookie: Option<&HeaderValue>,
        form: Option<&[u8]>,
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
    ) -> Result<Submission, Halt> {
        let parsed = read_form(form);
        let method = settings_method(&parsed)?;
        let session = self.session(cookie).await?;
        let email = parsed["traits"]
            .get("email")
            .filter(|_| method == "profile");
        if let Some(email) = email {
            self.check_invite(Some(email)).await?;
        }
        if let Err(refused) = self.settings_allowed(&session, method, &parsed).await {
            if matches!(session, Session::Aal1(_)) && refused.0.status() == StatusCode::FORBIDDEN {
                return Err(Halt::new(self.step_up(cookie).await));
            }
            return Err(refused);
        }
        let Some(email) = email.and_then(Value::as_str) else {
            let enrolling = match session {
                Session::Aal1(identity) if method == "totp" => Some(identity),
                _ => None,
            };
            return Ok(Submission {
                enrolling,
                ..Submission::default()
            });
        };
        if self.open.is_none() && self.holdings.competition_keys().is_none() {
            return Ok(Submission::default());
        }
        let client = self.client(headers, peer)?;
        let held = if let Some(open) = &self.open {
            Some(
                open.tester_email(client, email)
                    .await
                    .map_err(open_refusal)?,
            )
        } else {
            None
        };
        let competition = match session {
            Session::Aal2(identity) => Some(CompetitionSubmission {
                email: email.to_owned(),
                identity: Some(identity),
                client,
            }),
            Session::Aal1(_) => None,
        };
        Ok(Submission {
            held,
            competition,
            enrolling: None,
        })
    }

    async fn serve(
        self: &Arc<Self>,
        method: Method,
        uri: &Uri,
        headers: &HeaderMap,
        body: &[u8],
        peer: Option<SocketAddr>,
    ) -> Result<Response, Halt> {
        let path = uri.path().strip_prefix("/auth").ok_or_else(not_found)?;
        if path.split('/').any(|s| s == ".." || s == ".") {
            return Err(not_found());
        }
        let kind = route(&method, path).ok_or_else(not_found)?;
        let target = if kind == Route::SettingsSubmit
            || (method == Method::POST
                && matches!(
                    path,
                    "/self-service/registration"
                        | "/self-service/verification"
                        | "/self-service/login"
                )) {
            settings_target(path, uri.query())?
        } else {
            uri.query()
                .map_or_else(|| path.to_owned(), |q| format!("{path}?{q}"))
        };
        let joined = joined_cookies(headers);
        let cookie = joined.as_ref();
        let form = if method == Method::POST {
            Some(json_body(headers, body)?)
        } else {
            None
        };
        let mut submission = Submission::default();
        if method == Method::POST && kind == Route::Flow {
            let client = self.client(headers, peer)?;
            if path == "/self-service/login" {
                let parsed = read_form(form.as_deref());
                let login = sign_in::login_form(&parsed)
                    .map_err(|m| halt(StatusCode::BAD_REQUEST, "body", m))?;
                return self
                    .login(client, login, &target, joined, form.unwrap_or_default())
                    .await;
            }
            if !self.tables.join(client) {
                return Err(rate());
            }
            let parsed = read_form(form.as_deref());
            sign_up_fields(path, &parsed)?;
            submission.held = self.open_gate(client, path, form.as_deref()).await?;
            if self.invites.is_some() {
                if path == "/self-service/registration" {
                    self.check_invite(parsed.get("traits").and_then(|traits| traits.get("email")))
                        .await?;
                } else if path == "/self-service/verification"
                    && let Some(email) = parsed.get("email")
                {
                    self.check_invite(Some(email)).await?;
                }
            }
            if path == "/self-service/registration"
                && (self.open.is_some() || self.holdings.competition_keys().is_some())
                && let Some(email) = parsed["traits"]["email"].as_str()
            {
                submission.competition = Some(CompetitionSubmission {
                    email: email.to_owned(),
                    identity: None,
                    client,
                });
            }
        }
        match kind {
            Route::Flow | Route::Logout => {}
            Route::Whoami => return Ok(into_response(self.whoami(cookie).await?)),
            Route::SettingsRead => {
                self.session(cookie).await?;
            }
            Route::SettingsSubmit => {
                submission = self
                    .guard_settings(cookie, form.as_deref(), headers, peer)
                    .await?;
            }
        }
        self.forward(method, target, joined, form, submission).await
    }

    async fn forward(
        self: &Arc<Self>,
        method: Method,
        target: String,
        cookie: Option<HeaderValue>,
        form: Option<Vec<u8>>,
        submission: Submission,
    ) -> Result<Response, Halt> {
        let Submission {
            held,
            competition,
            enrolling,
        } = submission;
        if let Some(entry) = competition {
            let inner = Arc::clone(self);
            let answer = tokio::spawn(async move {
                let answer = inner
                    .competition_submit(&target, cookie.as_ref(), form, entry)
                    .await;
                if let Some(held) = held {
                    inner.settle(held, &answer);
                }
                answer
            })
            .await
            .map_err(|_failed| unavailable())??;
            return Ok(into_response(answer));
        }
        let answer = self.public(method, &target, cookie.as_ref(), form).await;
        if let (Some(identity), Ok(reply)) = (enrolling, &answer)
            && reply.status.is_success()
            && let Some(new) = new_session_cookie(&reply.headers)
        {
            self.tables.remember(&new, &identity);
        }
        if let Some(held) = held {
            self.settle(held, &answer);
        }
        Ok(into_response(answer?))
    }

    /// Gives back the day's places of a submission Kratos refused or emailed nothing for; a lost
    /// answer keeps them, since Kratos may have acted.
    fn settle(self: &Arc<Self>, held: Held, answer: &Result<Reply, Halt>) {
        let taken = answer.as_ref().map_or_else(
            |halt| halt.0.status().is_server_error(),
            |a| a.status == StatusCode::OK || a.status.is_server_error(),
        );
        let inner = Arc::clone(self);
        tokio::spawn(async move {
            let used = taken && inner.emailed(held.asked()).await;
            held.settle(used).await;
        });
    }
}

fn open_refusal(why: sign_up::Refusal) -> Halt {
    why.answer()
        .map_or_else(unavailable, |(status, code, message)| {
            halt(status, code, message)
        })
}

async fn proxy(State(inner): State<Arc<Inner>>, request: axum::extract::Request) -> Response {
    if !inner.holdings.leased() {
        let mut answer = Unavailable::Stopped.answer("the writer has stopped");
        answer
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return answer;
    }
    let (parts, body) = request.into_parts();
    let peer = parts
        .extensions
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|c| c.0);
    let served = async {
        let body = axum::body::to_bytes(body, BODY_LIMIT)
            .await
            .map_err(|_unread| {
                halt(
                    StatusCode::BAD_REQUEST,
                    "body",
                    "the body could not be read",
                )
            })?;
        inner
            .serve(parts.method, &parts.uri, &parts.headers, &body, peer)
            .await
    };
    let mut answer = match tokio::time::timeout(fbx_budget::KRATOS_BOUND, served).await {
        Ok(Ok(r)) => r,
        Ok(Err(r)) => r.into_inner(),
        Err(_elapsed) => unavailable().into_inner(),
    };
    answer
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    answer
}
