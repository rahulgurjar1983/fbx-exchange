//! The HTTP API (spec 1 part 2, "Endpoints", "Signing a request", "Limits").

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use fbx_core::engine::{EngineConfig, Place, QueuedRequest, Reply, TimeInForce};
use fbx_core::{AccountId, Lots, OrderId, Price, Side};
use fbx_journal::{MAX_JSON_INT, Position, reject_name};
use fbx_server::{Handled, Request, Writer};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_postgres::Client;

use crate::clock::Clock;
use crate::feed::Feed;
use crate::keys::{Keys, Scope};
use crate::service::{Refusal, Service, ServiceConfig};
use crate::signing::{self, Headers, SignError};

const TICK: Duration = Duration::from_millis(50);
const PAGE_MAX: i64 = 1_000;
const DAY_MICROS: u64 = 86_400_000_000;

/// The API's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppConfig {
    /// Requests a second allowed per account over all its keys and sessions.
    pub requests_per_second: u32,
}

/// The running API: the service task and the state its handlers share.
#[derive(Clone)]
pub struct App {
    state: Arc<AppState>,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App").finish_non_exhaustive()
    }
}

struct AppState {
    commands: mpsc::Sender<Command>,
    acknowledged: watch::Receiver<Option<Position>>,
    keys: Keys,
    journal: Client,
    generation: String,
    seal_interval_ms: u64,
    rate: Mutex<HashMap<AccountId, Bucket>>,
    config: AppConfig,
}

struct Answer {
    status: StatusCode,
    body: Value,
    watermark: Position,
}

type Replier = oneshot::Sender<Result<Answer, Refusal>>;

enum Read {
    Balance,
    Open,
}

enum Command {
    Write {
        request: Request,
        reply: Replier,
    },
    Read {
        account: AccountId,
        read: Read,
        reply: Replier,
    },
}

impl App {
    /// Starts the service task, which owns the writer and drives it on `clock`, and returns the
    /// API around it.
    ///
    /// # Panics
    ///
    /// Panics if the seal interval does not fit in `u64` milliseconds.
    pub fn start<C, F>(
        writer: Writer,
        clock: C,
        feed: F,
        service: ServiceConfig,
        keys: Keys,
        journal: Client,
        config: AppConfig,
    ) -> Self
    where
        C: Clock + Send + 'static,
        F: Feed + Send + 'static,
    {
        let generation = format!("{:032x}", writer.head().generation().get());
        let (commands, rx) = mpsc::channel(1_024);
        let (ack_tx, acknowledged) = watch::channel(None);
        let seal_interval_ms =
            u64::try_from(service.seal_interval.as_millis()).expect("a seal interval in range");
        let service = Service::new(writer, clock, feed, service);
        tokio::spawn(run(service, rx, ack_tx));
        Self {
            state: Arc::new(AppState {
                commands,
                acknowledged,
                keys,
                journal,
                generation,
                seal_interval_ms,
                rate: Mutex::new(HashMap::new()),
                config,
            }),
        }
    }

    /// Opens an account through the writer, as provisioning does (spec 1 part 2, "Provisioning
    /// an account"), and waits until its record is in the bucket.
    ///
    /// # Errors
    ///
    /// Fails if the service refuses or has stopped.
    pub async fn open_account(&self, account: AccountId) -> Result<(), Refusal> {
        self.state
            .write(Request::OpenAccount(account))
            .await
            .map(|_| ())
    }

    /// The routes.
    pub fn router(&self) -> Router {
        Router::new()
            .route("/v1/markets", get(markets))
            .route("/v1/balance", get(balance))
            .route("/v1/orders/open", get(open_orders))
            .route("/v1/orders", post(place).delete(cancel_all))
            .route(
                "/v1/orders/{id}",
                axum::routing::patch(modify).delete(cancel),
            )
            .route("/v1/faucet", post(faucet))
            .route("/v1/history", get(history))
            .with_state(Arc::clone(&self.state))
    }
}

async fn run<C: Clock, F: Feed>(
    mut service: Service<C, F>,
    mut rx: mpsc::Receiver<Command>,
    acked: watch::Sender<Option<Position>>,
) {
    let mut tick = tokio::time::interval(TICK);
    let mut pending: Vec<(Replier, Answer)> = Vec::new();
    loop {
        tokio::select! {
            command = rx.recv() => {
                let Some(command) = command else { break };
                match command {
                    Command::Write { request, reply } => match service.handle(request).await {
                        Ok(handled) => pending.push((reply, write_answer(&handled))),
                        Err(refusal) => {
                            let _ = reply.send(Err(refusal));
                        }
                    },
                    Command::Read { account, read, reply } => {
                        pending.push((reply, read_answer(service.writer(), account, &read)));
                    }
                }
            }
            _ = tick.tick() => {
                if service.step().await.is_err() || service.writer().is_stopped() {
                    for (reply, _) in pending.drain(..) {
                        let _ = reply.send(Err(Refusal::Failed("the writer stopped".into())));
                    }
                }
            }
        }
        let acknowledged = service.writer().acknowledged().map(|c| c.position);
        acked.send_replace(acknowledged);
        let (ready, waiting): (Vec<_>, Vec<_>) = pending
            .into_iter()
            .partition(|(_, a)| service.is_acknowledged(a.watermark));
        pending = waiting;
        for (reply, answer) in ready {
            let _ = reply.send(Ok(answer));
        }
    }
}

fn id_number(order: OrderId) -> Value {
    u64::try_from(order.get()).map_or(Value::Null, Value::from)
}

fn write_answer(handled: &Handled) -> Answer {
    let (status, body) = match &handled.answer.reply {
        Reply::Accepted { order } => (
            StatusCode::OK,
            json!({"reply": "accepted", "order": id_number(*order)}),
        ),
        Reply::Rejected(reason) => (
            StatusCode::CONFLICT,
            json!({"code": reject_name(*reason), "message": reason.to_string()}),
        ),
        Reply::Cancelled { order } => (
            StatusCode::OK,
            json!({"reply": "cancelled", "order": id_number(*order)}),
        ),
        Reply::Modified { order } => (
            StatusCode::OK,
            json!({"reply": "modified", "order": id_number(*order)}),
        ),
        Reply::Replaced { old, new } => (
            StatusCode::OK,
            json!({"reply": "replaced", "order": id_number(*old), "new": id_number(*new)}),
        ),
        Reply::Queued { order } => (
            StatusCode::OK,
            json!({"reply": "queued", "order": id_number(*order)}),
        ),
        Reply::CancelAll { cancelled, queued } => (
            StatusCode::OK,
            json!({
                "cancelled": cancelled.iter().map(|o| id_number(*o)).collect::<Vec<_>>(),
                "queued": queued.iter().map(|o| id_number(*o)).collect::<Vec<_>>(),
            }),
        ),
        Reply::Done => (StatusCode::OK, json!({"reply": "done"})),
    };
    Answer {
        status,
        body,
        watermark: handled.position,
    }
}

fn read_answer(writer: &Writer, account: AccountId, read: &Read) -> Answer {
    let engine = writer.engine();
    let open = engine.open_orders(account);
    let body = match read {
        Read::Balance => {
            let f = engine.funds(account);
            let fee: u128 = open.iter().map(|o| o.fee_reserved).sum();
            json!({
                "usdt_available": f.usdt_available.to_string(),
                "usdt_reserved": f.usdt_reserved.to_string(),
                "btc_available": f.btc_available_lots,
                "btc_reserved": f.btc_reserved_lots,
                "fee_reserved": fee.to_string(),
            })
        }
        Read::Open => json!({
            "orders": open.iter().map(|o| json!({
                "id": id_number(o.id),
                "side": side_name(o.side),
                "price": o.price.ticks(),
                "lots": o.lots.get(),
                "tif": tif_name(o.tif),
                "batch": o.batch.map(fbx_core::BatchId::get),
                "seq": o.seq.get(),
                "fee_reserved": o.fee_reserved.to_string(),
                "queued": o.queued.iter().map(|(at, r)| queued_json(at.get(), *r)).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        }),
    };
    Answer {
        status: StatusCode::OK,
        body,
        watermark: writer.head(),
    }
}

fn queued_json(at: u64, request: QueuedRequest) -> Value {
    match request {
        QueuedRequest::Cancel => json!({"at": at, "request": "cancel"}),
        QueuedRequest::Modify {
            price,
            lots,
            expected,
        } => json!({
            "at": at,
            "request": "modify",
            "price": price.ticks(),
            "lots": lots.get(),
            "expected": expected.get(),
        }),
    }
}

const fn side_name(side: Side) -> &'static str {
    match side {
        Side::Buy => "buy",
        Side::Sell => "sell",
    }
}

const fn tif_name(tif: TimeInForce) -> &'static str {
    match tif {
        TimeInForce::GoodTillCancelled => "gtc",
        TimeInForce::ImmediateOrCancel => "ioc",
    }
}

struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

impl From<SignError> for ApiError {
    fn from(e: SignError) -> Self {
        let status = if e == SignError::Target {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::UNAUTHORIZED
        };
        Self::new(status, e.code(), format!("refused: {e}"))
    }
}

impl From<Refusal> for ApiError {
    fn from(r: Refusal) -> Self {
        match r {
            Refusal::Clock => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "clock",
                "the clock cannot be trusted",
            ),
            Refusal::RecordsUnavailable => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "records_unavailable",
                "trading paused: records unavailable",
            ),
            Refusal::Opening => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "resuming",
                "journaling the scheduled times missed while down",
            ),
            Refusal::Invalid => {
                Self::new(StatusCode::BAD_REQUEST, "range", "a number above 2^53 - 1")
            }
            Refusal::Failed(m) => Self::new(StatusCode::SERVICE_UNAVAILABLE, "stopped", m),
        }
    }
}

fn position_json(p: Option<Position>, generation: &str) -> Value {
    p.map_or_else(
        || json!({"gen": generation, "seq": 0}),
        |p| json!({"gen": format!("{:032x}", p.generation().get()), "seq": p.seq()}),
    )
}

impl AppState {
    fn acknowledged(&self) -> Option<Position> {
        *self.acknowledged.borrow()
    }

    fn error(&self, e: ApiError) -> Response {
        let ApiError {
            status,
            code,
            message,
        } = e;
        let body = json!({
            "code": code,
            "message": message,
            "watermark": position_json(self.acknowledged(), &self.generation),
            "generation": self.generation,
        });
        (status, Json(body)).into_response()
    }

    fn answer(&self, a: Answer) -> Response {
        let mut body = a.body;
        if let Value::Object(map) = &mut body {
            map.insert(
                "watermark".into(),
                position_json(Some(a.watermark), &self.generation),
            );
            map.insert("generation".into(), Value::from(self.generation.clone()));
        }
        (a.status, Json(body)).into_response()
    }

    async fn send(&self, command: impl FnOnce(Replier) -> Command) -> Result<Answer, Refusal> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(command(tx))
            .await
            .map_err(|_e| Refusal::Failed("the service has ended".into()))?;
        rx.await
            .map_err(|_e| Refusal::Failed("the service has ended".into()))?
    }

    async fn write(&self, request: Request) -> Result<Answer, Refusal> {
        self.send(|reply| Command::Write { request, reply }).await
    }

    fn take_token(&self, account: AccountId) -> bool {
        let per_second = u64::from(self.config.requests_per_second);
        let cap = per_second.saturating_mul(1_000);
        let mut rate = self.rate.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        let bucket = rate.entry(account).or_insert(Bucket {
            milli_tokens: cap,
            at: now,
        });
        let elapsed = u64::try_from(now.duration_since(bucket.at).as_millis()).unwrap_or(u64::MAX);
        bucket.milli_tokens = bucket
            .milli_tokens
            .saturating_add(elapsed.saturating_mul(per_second))
            .min(cap);
        bucket.at = now;
        if bucket.milli_tokens >= 1_000 {
            bucket.milli_tokens = bucket.milli_tokens.saturating_sub(1_000);
            true
        } else {
            false
        }
    }

    async fn auth(
        &self,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
        body: &[u8],
        peer: SocketAddr,
        need: Scope,
    ) -> Result<AccountId, ApiError> {
        let target = uri.path_and_query().map_or("", |p| p.as_str());
        if !signing::target_ok(target) {
            return Err(SignError::Target.into());
        }
        if headers.contains_key(header::TRANSFER_ENCODING)
            || headers.get_all(header::CONTENT_LENGTH).iter().count() > 1
        {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "framing",
                "ambiguous framing",
            ));
        }
        let one = |name: &str| -> Result<String, ApiError> {
            let mut values = headers.get_all(name).iter();
            match (values.next(), values.next()) {
                (Some(v), None) => v
                    .to_str()
                    .map(str::to_owned)
                    .map_err(|_e| SignError::Header.into()),
                _ => Err(SignError::Header.into()),
            }
        };
        let h = Headers {
            key: one("fbx-key")?,
            generation: one("fbx-generation")?,
            timestamp: one("fbx-timestamp")?,
            nonce: one("fbx-nonce")?,
            signature: one("fbx-signature")?,
        };
        let now = now_millis();
        let id = signing::precheck(&h, &self.generation, now)?;
        let key = self
            .keys
            .find(id)
            .await
            .map_err(|e| {
                ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "unavailable",
                    e.to_string(),
                )
            })?
            .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "key", "unknown key"))?;
        let signed = signing::verify(
            &h,
            &key.secret,
            &self.generation,
            method.as_str(),
            target,
            body,
            now,
        )?;
        let admitted = self
            .keys
            .admit(signed.key, signed.nonce)
            .await
            .map_err(|e| {
                ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "unavailable",
                    e.to_string(),
                )
            })?;
        if !admitted {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "nonce",
                "a nonce not above the key's last one, or a key that is not active",
            ));
        }
        if need == Scope::Trade && key.scope != Scope::Trade {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "scope",
                "a read key cannot trade",
            ));
        }
        let ip = canonical(peer.ip());
        if !key.ranges.is_empty() && !key.ranges.iter().any(|r| r.contains(&ip)) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "address",
                "this key does not work from here",
            ));
        }
        if !self.take_token(key.account) {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate",
                "over 20 requests a second",
            ));
        }
        Ok(key.account)
    }
}

struct Bucket {
    milli_tokens: u64,
    at: Instant,
}

fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 @ IpAddr::V4(_) => v4,
    }
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

type Shared = State<Arc<AppState>>;
type Peer = ConnectInfo<SocketAddr>;

async fn markets(State(st): Shared) -> Response {
    let body = json!({
        "market": "BTC/USDT",
        "tick": "0.01",
        "lot": "0.0001",
        "seal_interval_ms": st.seal_interval_ms,
        "taker_fee_micros": u64::try_from(EngineConfig::spec1().taker_fee).unwrap_or(u64::MAX),
        "max_lots": fbx_core::Order::MAX_LOTS.get(),
        "watermark": position_json(st.acknowledged(), &st.generation),
        "generation": st.generation,
    });
    (StatusCode::OK, Json(body)).into_response()
}

async fn read(st: &AppState, account: AccountId, read: Read) -> Response {
    match st
        .send(|reply| Command::Read {
            account,
            read,
            reply,
        })
        .await
    {
        Ok(a) => st.answer(a),
        Err(r) => st.error(r.into()),
    }
}

async fn balance(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match st
        .auth(&method, &uri, &headers, &body, peer, Scope::Read)
        .await
    {
        Ok(account) => read(&st, account, Read::Balance).await,
        Err(e) => st.error(e),
    }
}

async fn open_orders(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match st
        .auth(&method, &uri, &headers, &body, peer, Scope::Read)
        .await
    {
        Ok(account) => read(&st, account, Read::Open).await,
        Err(e) => st.error(e),
    }
}

async fn write(st: &AppState, request: Result<Request, ApiError>) -> Response {
    let request = match request {
        Ok(r) => r,
        Err(e) => return st.error(e),
    };
    match st.write(request).await {
        Ok(a) => st.answer(a),
        Err(r) => st.error(r.into()),
    }
}

fn bad_body(message: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "body", message)
}

fn parse_json(body: &[u8]) -> Result<Value, ApiError> {
    serde_json::from_slice(body).map_err(|_e| bad_body("the body is not JSON"))
}

fn number(v: &Value, name: &str) -> Result<u64, ApiError> {
    let field = v
        .get(name)
        .ok_or_else(|| bad_body(&format!("{name} is missing")))?;
    let n = field
        .as_u64()
        .ok_or_else(|| bad_body(&format!("{name} is not a whole number")))?;
    if n > MAX_JSON_INT {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "range",
            format!("{name} is above 2^53 - 1"),
        ));
    }
    Ok(n)
}

fn word<'a>(v: &'a Value, name: &str) -> Result<&'a str, ApiError> {
    v.get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| bad_body(&format!("{name} is missing")))
}

fn order_id(raw: &str) -> Result<OrderId, ApiError> {
    let n: u64 = raw
        .parse()
        .map_err(|_e| ApiError::new(StatusCode::NOT_FOUND, "not_found", "no such order"))?;
    if n > MAX_JSON_INT {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "range",
            "an order id above 2^53 - 1",
        ));
    }
    Ok(OrderId::new(u128::from(n)))
}

async fn place(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let account = match st
        .auth(&method, &uri, &headers, &body, peer, Scope::Trade)
        .await
    {
        Ok(a) => a,
        Err(e) => return st.error(e),
    };
    let request = (|| {
        let v = parse_json(&body)?;
        let side = match word(&v, "side")? {
            "buy" => Side::Buy,
            "sell" => Side::Sell,
            _ => return Err(bad_body("side is buy or sell")),
        };
        let tif = match word(&v, "tif")? {
            "gtc" => TimeInForce::GoodTillCancelled,
            "ioc" => TimeInForce::ImmediateOrCancel,
            _ => return Err(bad_body("tif is gtc or ioc")),
        };
        Ok(Request::Place(Place {
            account,
            client_id: number(&v, "client_id")?,
            side,
            price: Price::new(number(&v, "price")?),
            lots: Lots::new(number(&v, "lots")?),
            tif,
        }))
    })();
    write(&st, request).await
}

async fn modify(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let account = match st
        .auth(&method, &uri, &headers, &body, peer, Scope::Trade)
        .await
    {
        Ok(a) => a,
        Err(e) => return st.error(e),
    };
    let request = (|| {
        let v = parse_json(&body)?;
        Ok(Request::Modify {
            account,
            order: order_id(&id)?,
            price: Price::new(number(&v, "price")?),
            lots: Lots::new(number(&v, "lots")?),
            expected: Lots::new(number(&v, "expected")?),
        })
    })();
    write(&st, request).await
}

async fn cancel(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let account = match st
        .auth(&method, &uri, &headers, &body, peer, Scope::Trade)
        .await
    {
        Ok(a) => a,
        Err(e) => return st.error(e),
    };
    let request = order_id(&id).map(|order| Request::Cancel { account, order });
    write(&st, request).await
}

async fn cancel_all(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match st
        .auth(&method, &uri, &headers, &body, peer, Scope::Trade)
        .await
    {
        Ok(account) => write(&st, Ok(Request::CancelAll(account))).await,
        Err(e) => st.error(e),
    }
}

async fn faucet(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let account = match st
        .auth(&method, &uri, &headers, &body, peer, Scope::Trade)
        .await
    {
        Ok(a) => a,
        Err(e) => return st.error(e),
    };
    let micros = now_millis().saturating_mul(1_000);
    let day = u32::try_from(micros.checked_div(DAY_MICROS).unwrap_or(0)).unwrap_or(u32::MAX);
    write(&st, Ok(Request::Faucet(account, day))).await
}

async fn history(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    Query(q): Query<HashMap<String, String>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let account = match st
        .auth(&method, &uri, &headers, &body, peer, Scope::Read)
        .await
    {
        Ok(a) => a,
        Err(e) => return st.error(e),
    };
    match history_page(&st, account, &q).await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => st.error(e),
    }
}

async fn history_page(
    st: &AppState,
    account: AccountId,
    q: &HashMap<String, String>,
) -> Result<Value, ApiError> {
    let get = |name: &str| {
        q.get(name)
            .ok_or_else(|| bad_body(&format!("{name} is missing")))
    };
    let from_gen = get("from_gen")?.clone();
    let from_seq: i64 = get("from_seq")?
        .parse()
        .map_err(|_e| bad_body("from_seq is a whole number"))?;
    let limit: i64 = q
        .get("limit")
        .map_or(Ok(PAGE_MAX), |l| l.parse())
        .map_err(|_e| bad_body("limit is a whole number"))?
        .clamp(1, PAGE_MAX);
    let acknowledged = st.acknowledged();
    let watermark = position_json(acknowledged, &st.generation);
    let last = acknowledged.map_or(0, |p| i64::try_from(p.seq()).unwrap_or(i64::MAX));
    let unavailable = |e: tokio_postgres::Error| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            e.to_string(),
        )
    };
    if let Some(row) = st
        .journal
        .query_opt(
            "SELECT generation FROM journal WHERE seq = $1",
            &[&from_seq],
        )
        .await
        .map_err(unavailable)?
    {
        let generation: Vec<u8> = row.get(0);
        if signing::hex(&generation) != from_gen {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "off_chain",
                "that position is not on the active chain",
            ));
        }
    }
    let rows = st
        .journal
        .query(
            "SELECT seq, line FROM journal WHERE seq >= $1 AND seq <= $2 \
             AND (line::jsonb ->> 'account') = $3 \
             AND (line::jsonb ->> 'kind') <> 'identity_change' ORDER BY seq LIMIT $4",
            &[&from_seq, &last, &format!("{:032x}", account.get()), &limit],
        )
        .await
        .map_err(unavailable)?;
    let mut entries = Vec::with_capacity(rows.len());
    let mut next = json!({"gen": from_gen, "seq": from_seq});
    for row in rows {
        let seq: i64 = row.get(0);
        let line: String = row.get(1);
        let record: Value = serde_json::from_str(&line).map_err(|e| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                e.to_string(),
            )
        })?;
        let generation = record.get("gen").cloned().unwrap_or(Value::Null);
        entries.push(json!({
            "position": {"gen": generation, "seq": seq},
            "time": record.get("time"),
            "kind": record.get("kind"),
            "body": record.get("body"),
        }));
        next = json!({"gen": generation, "seq": seq.saturating_add(1)});
    }
    Ok(json!({
        "entries": entries,
        "next": next,
        "watermark": watermark,
        "generation": st.generation,
    }))
}
