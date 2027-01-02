//! The HTTP API (spec 1 part 2, "Endpoints", "Signing a request", "Limits").

mod agent;
mod guest;
mod leaderboard_checkpoint;
mod league_weeks;

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{ConnectInfo, MatchedPath, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use fbx_core::engine::{EngineConfig, Place, QueuedRequest, Reply, TimeInForce};
use fbx_core::{AccountId, Lots, OrderId, Price, Side};
use fbx_io::SegmentStore;
use fbx_journal::{
    Asset, Block, BroadcastResult, CustodyEvent, Generation, Identity, MAX_JSON_INT, MarketLimits,
    OperatorKey, Position, reject_name,
};
use fbx_server::{AccountOpenMax, BookView, Handled, Markets, Request, Writer};
use hmac::Mac;
use ipnet::IpNet;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_postgres::Client;

use crate::clock::Clock;
use crate::feed::Feed;
use crate::keys::{Admission, KeyError, KeyState, Keys, Permissions, Scope};
use crate::leaderboard::{Board, KINDS, LeagueRows, PAGE, Period, Profile, Row, Rules, Sort};
use crate::service::{BackupSource, Refusal, Service, ServiceConfig};
use crate::sign_up::Count;
use crate::signing::{self, Headers, SignError};
use crate::unavailable::{State as Serving, Unavailable};

const TICK: Duration = fbx_budget::TICK;
const REQUESTS_PER_TURN: usize = fbx_budget::REQUESTS_PER_TURN;
const PAGE_MAX: u64 = fbx_budget::HISTORY_PAGE_MAX;
const PAGE_DEFAULT: u64 = 100;
const INTERVAL_1M: &str = concat!("1", "m");
const INTERVAL_5M: &str = concat!("5", "m");
const INTERVAL_1H: &str = concat!("1", "h");
const INTERVAL_1D: &str = concat!("1", "d");
const PENDING_PAGE: usize = 100;
const BUCKETS_BEFORE_SWEEP: usize = fbx_budget::ADDRESS_BUCKETS_BEFORE_SWEEP;
const BUCKETS_MAX: usize = fbx_budget::ADDRESS_BUCKETS_MAX;
/// The query behind an account's history page: its records in a range of positions.
pub const HISTORY_SQL: &str = "SELECT seq, line FROM journal WHERE seq >= $1 AND seq <= $2 \
    AND (line::jsonb ->> 'account') = $3 ORDER BY seq LIMIT $4";
/// The query that finds an account's first record, which is its `account_opened`: one row of
/// the account index.
pub const OPENED_SQL: &str = "SELECT seq, generation, kind FROM journal \
    WHERE (line::jsonb ->> 'account') = $1 ORDER BY seq LIMIT 1";
/// The query that finds the last region-loss recovery whose parent is before a position.
pub const RECOVERY_SQL: &str = "SELECT seq, generation FROM journal \
    WHERE (line::jsonb ->> 'kind') = 'region_loss_recovery' \
    AND ((line::jsonb -> 'body' ->> 'parent_seq')::bigint) < $1 ORDER BY seq DESC LIMIT 1";
/// One backward fill seek and one outcome seek per clear, with an optional time stop.
///
/// A clear's first fill immediately follows its outcome in the same transaction. The initial
/// seek includes `upper + 1` so a clear exactly at `upper` is visible. Each subsequent seek
/// starts below the outcome just read, skipping all of its other fills.
/// The `(kind, seq)` ranges and ordering let `journal_kind_seq` answer both seeks directly.
const TRADES_SQL: &str = "WITH RECURSIVE page(seq, line, n) AS ( \
    VALUES ($1::bigint + 2, NULL::text, 0::bigint) \
    UNION ALL \
    SELECT o.seq, o.line, p.n + 1 FROM page p \
    JOIN LATERAL (SELECT seq FROM journal WHERE kind >= 'fill' AND (kind, seq) < ('fill', p.seq) \
    ORDER BY kind DESC, seq DESC LIMIT 1) f ON true \
    JOIN LATERAL (SELECT seq, line FROM journal \
    WHERE kind >= 'outcome' AND (kind, seq) < ('outcome', f.seq) \
    ORDER BY kind DESC, seq DESC LIMIT 1) o ON true \
    WHERE p.n < $2 AND ($3::text IS NULL OR p.n = 0 \
        OR p.line::jsonb ->> 'time' > $3)) \
    SELECT seq, line FROM page WHERE n > 0 ORDER BY seq DESC";
/// One chunk of the public candles read.
///
/// It takes the newest fills at or before an upper sequence, each
/// fill's own outcome, and for each distinct clear that outcome's time, price and volume, with
/// the chunk's fill count and lowest fill. Fills exist only where a batch traded, so the read
/// walks `journal_kind_seq` over fills and never over the many outcomes that cleared nothing.
pub const CANDLES_SQL: &str = "WITH page AS (SELECT seq FROM journal WHERE kind = 'fill' \
    AND seq <= $1 ORDER BY seq DESC LIMIT $2), \
    stats AS (SELECT COUNT(*) AS n, MIN(seq) AS low FROM page), \
    outs AS (SELECT DISTINCT o.seq AS seq, o.line AS line FROM page p JOIN LATERAL ( \
    SELECT seq, line FROM journal WHERE kind = 'outcome' AND seq < p.seq \
    ORDER BY seq DESC LIMIT 1) o ON true), \
    clears AS (SELECT seq, \
    FLOOR(EXTRACT(EPOCH FROM (line::jsonb ->> 'time')::timestamptz) * 1000000)::bigint AS t, \
    (line::jsonb -> 'body' ->> 'price')::bigint AS price, \
    (line::jsonb -> 'body' ->> 'volume') AS volume FROM outs \
    WHERE (line::jsonb -> 'body' ->> 'result') = 'clear') \
    SELECT c.seq, c.t, c.price, c.volume, stats.n, stats.low \
    FROM stats LEFT JOIN clears c ON true ORDER BY c.seq DESC NULLS LAST";
const TICKER_CLEAR_LIMIT: i64 = 10_000;
const CANDLE_CHUNK_FILLS: i64 = 500;
const CANDLE_CHUNKS_MAX: usize = 40;
/// The signed-in account's fills page, with each fill's liquidity against its joining seal.
/// The outcome seek uses the kind index even for a fill near the end of a large clear.
const FILLS_SQL: &str = "WITH page AS (SELECT seq, line FROM journal \
    WHERE kind = 'fill' AND (line::jsonb ->> 'account') = $1 AND seq <= $2 \
    ORDER BY seq DESC LIMIT $3) \
    SELECT p.seq, p.line, \
    NOT EXISTS (SELECT 1 FROM journal s WHERE s.kind = 'seal' \
    AND s.seq > (p.line::jsonb -> 'body' ->> 'order')::bigint \
    AND s.seq < ((o.line::jsonb -> 'body') ->> 'batch_seq')::bigint) AS arriving \
    FROM page p JOIN LATERAL (SELECT line FROM journal \
    WHERE kind >= 'outcome' AND (kind, seq) < ('outcome', p.seq) \
    ORDER BY kind DESC, seq DESC LIMIT 1) o ON true \
    ORDER BY p.seq DESC";
/// The signed-in account's order-history page, with the same outcome seek for its fills.
const ORDERS_HISTORY_SQL: &str = "SELECT j.seq, j.line, \
    CASE WHEN j.kind = 'fill' THEN COALESCE((\
    SELECT NOT EXISTS (SELECT 1 FROM journal s WHERE s.kind = 'seal' \
    AND s.seq > (j.line::jsonb -> 'body' ->> 'order')::bigint \
    AND s.seq < ((o.line::jsonb -> 'body') ->> 'batch_seq')::bigint) \
    FROM journal o WHERE o.kind >= 'outcome' AND (o.kind, o.seq) < ('outcome', j.seq) \
    ORDER BY o.kind DESC, o.seq DESC LIMIT 1), false) ELSE NULL END AS arriving \
    FROM journal j WHERE (j.line::jsonb ->> 'account') = $1 AND j.seq <= $2 \
    AND j.kind IN ('order_accepted','order_rejected','order_modified','order_replaced', \
    'order_cancelled','order_expired','cancel_all','request_queued','request_refused', \
    'fee_released','fill') \
    ORDER BY j.seq DESC LIMIT $3";
const WEDGED: Duration = fbx_budget::WEDGED;
const ANSWER_WAIT: Duration = fbx_budget::ANSWER_WAIT;
const SWEEP_EVERY: Duration = fbx_budget::ADDRESS_SWEEP_EVERY;
const KRATOS_BOUND: Duration = fbx_budget::KRATOS_BOUND;

/// Signing in with a Kratos session on `/v1` (spec 1 part 2, "Identity: Ory Kratos", item 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionConfig {
    /// Kratos's public API, where each session is checked with `whoami`.
    pub kratos_public: reqwest::Url,
    /// The keys the CSRF tokens are made with.
    pub csrf: CsrfKeys,
    /// The page's origin, the only `Origin` a session's write may carry.
    pub origin: String,
    /// The one bound on `whoami` and a first session's account opening: `SIGN_IN_BOUND`.
    pub sign_in_bound: Duration,
    /// How long an account opening waits for its record, past the request that started it:
    /// `ANSWER_WAIT`.
    pub open_wait: Duration,
}

/// The CSRF keys: the current one, and the one before it with the Unix millisecond it stops
/// being taken (a day after the rotation).
#[derive(Clone, PartialEq, Eq)]
pub struct CsrfKeys {
    /// The key new tokens are made with.
    pub current: [u8; 32],
    /// The previous key and when it stops, if a rotation is under a day old.
    pub previous: Option<([u8; 32], u64)>,
}

impl std::fmt::Debug for CsrfKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CsrfKeys")
            .field("previous_until", &self.previous.map(|(_, until)| until))
            .finish_non_exhaustive()
    }
}

/// The API's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "one flag for each setting")]
pub struct AppConfig {
    /// Requests a second allowed per account over all its keys and sessions.
    pub requests_per_second: u32,
    /// Key management requests a single account may make in a burst.
    pub key_management_burst: u32,
    /// Key management requests replenished per minute for an account.
    pub key_management_per_minute: u32,
    /// Withdrawal requests an account may make in a burst.
    pub withdrawal_burst: u32,
    /// Withdrawal requests replenished per minute for an account.
    pub withdrawal_per_minute: u32,
    /// Requests a second allowed from one address before its key is looked up.
    pub peer_requests_per_second: u32,
    /// The one hop whose `X-Forwarded-For` names the client.
    pub trusted_hop: TrustedHop,
    /// Whether `POST /v1/faucet` exists: outside production (spec 1 rule 16). A claim opens its
    /// account first if it is not open (spec 1b, section 1).
    pub faucet: bool,
    /// Whether a signed-in page may make API keys: outside production, where a key is written
    /// `active` in one statement (spec 1 part 2, API keys, item 1).
    pub make_keys: bool,
    /// Kratos sessions as a way to sign in on `/v1`, with `GET /v1/session`; `None` for keys
    /// alone.
    pub sessions: Option<SessionConfig>,
    /// The ceilings for the whole exchange in one UTC day that the faucet and the feedback
    /// endpoint hold.
    pub daily: crate::sign_up::Daily,
    /// Whether sign-up is open to anyone (`FBX_OPEN_REGISTRATION`): then the faucet also limits
    /// the claims one network may make; with invitations enforced it does not.
    pub open_registration: bool,
    /// Whether only listed addresses may sign up: `FBX_REGISTRATION_INVITES` is set and
    /// `open_registration` is false. `GET /v1/markets` says it as `sign_up`.
    pub invites_enforced: bool,
    /// The bound on each database call a request makes: `LOOKUP_BOUND`.
    pub lookup_bound: Duration,
    /// The commands the service task's queue holds: `REQUEST_QUEUE` (spec 1s section 3).
    pub request_queue: usize,
}

/// The hop that appends the client's address to `X-Forwarded-For` (spec 1 part 2, "The client's
/// address").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustedHop {
    /// One machine: the front reaches the API over loopback; a request from loopback without the
    /// header is local.
    Loopback,
    /// AWS: the load balancer, from these ranges, always sends the header.
    Ranges(Vec<IpNet>),
}

/// What the API is given to start: its keys, its own journal connection, its settings, and where
/// the verified run's position comes from (spec 1o section 1).
#[derive(Debug)]
pub struct Startup {
    /// The signing keys, fenced to this writer's generation.
    pub keys: Keys,
    /// The API's journal connection.
    pub journal: Client,
    /// The API's settings.
    pub config: AppConfig,
    /// Where the verified run's position comes from.
    pub backup: BackupSource,
}

/// The running API: the service task and the state its handlers share.
#[derive(Clone)]
pub struct App {
    state: Arc<AppState>,
}

/// A handle to the serialized exchange service shared by internal listeners.
#[derive(Clone)]
pub struct ServiceHandle {
    state: Arc<AppState>,
    commands: mpsc::Sender<Command>,
    acknowledged: watch::Receiver<Option<Position>>,
    gate: watch::Receiver<Gate>,
    custody_lease_ms: u64,
}

impl std::fmt::Debug for ServiceHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceHandle").finish_non_exhaustive()
    }
}

impl ServiceHandle {
    /// `GET /v1/status` on an internal listener, as on the public one (plan 1zg section 5.4).
    pub(crate) fn status(&self) -> Response {
        self.state.status()
    }

    /// `GET /v1/live` on an internal listener, as on the public one (plan 1zg section 5.4).
    pub(crate) fn live(&self) -> Response {
        crate::unavailable::live(self.state.serving())
    }

    pub(crate) fn startup_head(&self) -> Position {
        self.state.startup_head
    }

    pub(crate) fn set_recovered(&self, open: bool) {
        self.state.recovered.send_replace(open);
    }

    /// Waits until the recovery marker has been cleared by the guard.
    pub async fn wait_until_recovered(&self) {
        self.state.wait_until_recovered().await;
    }

    pub(crate) fn acknowledged_through(&self, at: Position) -> bool {
        self.acknowledged
            .borrow()
            .is_some_and(|head| head.generation() == at.generation() && head.seq() >= at.seq())
    }

    /// The full configured custody lease duration in milliseconds.
    #[must_use]
    pub const fn custody_lease_ms(&self) -> u64 {
        self.custody_lease_ms
    }

    /// Grants or renews a custody lease in the service task.
    ///
    /// # Errors
    /// Refuses a competing holder or a stopped writer.
    pub async fn custody_lease(&self, holder: u128) -> Result<i64, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyLease { holder, reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    /// Reads the verified backup position at this use.
    ///
    /// # Errors
    /// Refuses with [`crate::CustodyError::Backup`] when no position is inside the freshness
    /// bound, or when the writer has stopped; with [`crate::CustodyError::Clock`] when the clock
    /// cannot be trusted.
    pub async fn verified_run_position(
        &self,
    ) -> Result<crate::BackupPosition, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::VerifiedRunPosition { reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    /// Reads one page of the active chain's segment definitions (spec 1n section 3).
    ///
    /// # Errors
    /// Refuses a generation that is no longer active, a cursor, bound or limit the chain does
    /// not allow, and fails when the journal cannot be read or the service has stopped.
    pub async fn segment_definitions(
        &self,
        generation: Option<Generation>,
        after: u64,
        through: Option<u64>,
        limit: i64,
    ) -> Result<fbx_io::SegmentDefinitions, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::SegmentDefinitions {
                generation,
                after,
                through,
                limit,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    /// Submits a verifier checkpoint, refusing one that is not on the active chain and bucket.
    ///
    /// # Errors
    /// Refuses an invalid checkpoint, and fails when the journal cannot be read or the service
    /// has stopped.
    pub async fn publish_verified_run(
        &self,
        position: crate::BackupPosition,
    ) -> Result<(), crate::CustodyError> {
        let Ok(seq) = i64::try_from(position.checkpoint.position.seq()) else {
            return Err(crate::CustodyError::Refused("checkpoint".to_owned()));
        };
        let row = tokio::time::timeout(
            self.state.config.lookup_bound,
            self.state
                .journal
                .query_opt("SELECT hash FROM journal WHERE seq = $1", &[&seq]),
        )
        .await
        .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
        .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let hash = row
            .and_then(|row| <Vec<u8> as TryInto<[u8; 32]>>::try_into(row.get(0)).ok())
            .map(fbx_journal::RecordHash::from_bytes);
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::PublishVerifiedRun {
                position,
                hash,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    /// Writes an address and waits for the archive to acknowledge the head left by the call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_address_answer(
        &self,
        holder: u128,
        token: i64,
        account: AccountId,
        rail: String,
        address: String,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyAddressAnswer {
                holder,
                token,
                account,
                rail,
                address,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Credits a transfer and waits for the archive to acknowledge the head left by the call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_credit_answer(
        &self,
        holder: u128,
        token: i64,
        rail: String,
        identity: Identity,
        block: Block,
        origin: Option<Vec<Option<String>>>,
    ) -> Result<
        crate::internal_protocol::WriteAnswer<crate::internal_protocol::DispositionAnswer>,
        crate::CustodyError,
    > {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyCreditAnswer {
                holder,
                token,
                rail,
                identity,
                block,
                origin,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Removes a live disposition and waits for the archive to acknowledge the head left by the
    /// call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_removed_answer(
        &self,
        holder: u128,
        token: i64,
        identity: Identity,
        occurrence: u64,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyRemovedAnswer {
                holder,
                token,
                identity,
                occurrence,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Writes a withdrawal preparation and waits for the archive to acknowledge the head left by
    /// the call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_prepared_answer(
        &self,
        holder: u128,
        token: i64,
        event: CustodyEvent,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyPreparedAnswer {
                holder,
                token,
                event,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Writes one broadcast's result and waits for the archive to acknowledge the head left by
    /// the call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_broadcast_answer(
        &self,
        holder: u128,
        token: i64,
        id: u64,
        attempt: u64,
        result: BroadcastResult,
        reason: Option<String>,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyBroadcastAnswer {
                holder,
                token,
                id,
                attempt,
                result,
                reason,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Writes a sent record and waits for the archive to acknowledge the head left by the call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_sent_answer(
        &self,
        holder: u128,
        token: i64,
        id: u64,
        attempt: u64,
        txid: [u8; 32],
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodySentAnswer {
                holder,
                token,
                id,
                attempt,
                txid,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Writes a completion and waits for the archive to acknowledge the head left by the call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_completed_answer(
        &self,
        holder: u128,
        token: i64,
        id: u64,
        landing: fbx_server::Landing,
    ) -> Result<
        crate::internal_protocol::WriteAnswer<crate::internal_protocol::OccurrenceAnswer>,
        crate::CustodyError,
    > {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyCompletedAnswer {
                holder,
                token,
                id,
                landing,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Writes a reopening and waits for the archive to acknowledge the head left by the call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_reopened_answer(
        &self,
        holder: u128,
        token: i64,
        id: u64,
        attempt: u64,
        occurrence: u64,
    ) -> Result<
        crate::internal_protocol::WriteAnswer<crate::internal_protocol::RecordsAnswer>,
        crate::CustodyError,
    > {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyReopenedAnswer {
                holder,
                token,
                id,
                attempt,
                occurrence,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Writes a paid-twice record and waits for the archive to acknowledge the head left by the
    /// call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_paid_twice_answer(
        &self,
        holder: u128,
        token: i64,
        id: u64,
        landing: fbx_server::Landing,
        amount: u128,
    ) -> Result<
        crate::internal_protocol::WriteAnswer<crate::internal_protocol::OccurrenceAnswer>,
        crate::CustodyError,
    > {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyPaidTwiceAnswer {
                holder,
                token,
                id,
                landing,
                amount,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Writes a paid-twice reversal and waits for the archive to acknowledge the head left by the
    /// call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_paid_twice_reversed_answer(
        &self,
        holder: u128,
        token: i64,
        id: u64,
        attempt: u64,
        occurrence: u64,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyPaidTwiceReversedAnswer {
                holder,
                token,
                id,
                attempt,
                occurrence,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Writes a failure and waits for the archive to acknowledge the head left by the call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_failed_answer(
        &self,
        holder: u128,
        token: i64,
        id: u64,
        proof: Vec<fbx_journal::ProofAttempt>,
        network_fee: u128,
    ) -> Result<
        crate::internal_protocol::WriteAnswer<crate::internal_protocol::OccurrenceAnswer>,
        crate::CustodyError,
    > {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyFailedAnswer {
                holder,
                token,
                id,
                proof,
                network_fee,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Writes a failure's reversal and waits for the archive to acknowledge the head left by the
    /// call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_failure_reversed_answer(
        &self,
        holder: u128,
        token: i64,
        id: u64,
        occurrence: u64,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyFailureReversedAnswer {
                holder,
                token,
                id,
                occurrence,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Writes a cursor and waits for the archive to acknowledge the head left by the call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_cursor_answer(
        &self,
        holder: u128,
        token: i64,
        rail: String,
        feed: fbx_journal::Feed,
        position: Block,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyCursorAnswer {
                holder,
                token,
                rail,
                feed,
                position,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Pauses a rail for a cause and waits for the archive to acknowledge the head left by the
    /// call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_rail_pause_answer(
        &self,
        holder: u128,
        token: i64,
        rail: String,
        cause: String,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyRailPauseAnswer {
                holder,
                token,
                rail,
                cause,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Changes a rail's funding stop and waits for the archive to acknowledge the head left by
    /// the call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_funding_stop_answer(
        &self,
        holder: u128,
        token: i64,
        rail: String,
        on: bool,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyFundingStopAnswer {
                holder,
                token,
                rail,
                on,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Authorizes an attempt's exact terms and waits for the archive to acknowledge the head left
    /// by the call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_authorize_answer(
        &self,
        request: crate::internal_protocol::Authorize,
    ) -> Result<
        crate::internal_protocol::WriteAnswer<crate::internal_protocol::FenceAnswer>,
        crate::CustodyError,
    > {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyAuthorizeAnswer {
                request: Box::new(request),
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Allocates an asset's cut. The call writes no record, so nothing waits for the archive.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected cut, or a records outage.
    pub async fn custody_cut_answer(
        &self,
        holder: u128,
        token: i64,
        asset: fbx_journal::Asset,
    ) -> Result<fbx_server::Cut, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyCutAnswer {
                holder,
                token,
                asset,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    /// Writes a reconciliation and waits for the archive to acknowledge the head left by the
    /// call.
    ///
    /// # Errors
    /// Refuses a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_reconcile_answer(
        &self,
        holder: u128,
        token: i64,
        asset: fbx_journal::Asset,
        cut: Position,
        reading: fbx_server::ChainReading,
    ) -> Result<
        crate::internal_protocol::WriteAnswer<crate::internal_protocol::DifferenceAnswer>,
        crate::CustodyError,
    > {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyReconcileAnswer {
                holder,
                token,
                asset,
                cut,
                reading,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Replaces a rail's display-only pending report in the service task.
    ///
    /// # Errors
    /// Refuses a stale lease, a stopped writer, or a records outage.
    pub(crate) async fn custody_pending(
        &self,
        holder: u128,
        token: i64,
        rail: String,
        deposits: Vec<crate::service::PendingDeposit>,
        attempts: Vec<crate::service::PendingAttempt>,
    ) -> Result<(), crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyPendingAnswer {
                holder,
                token,
                rail,
                deposits,
                attempts,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    async fn wait_for_head<T>(
        &self,
        answer: crate::internal_protocol::WriteAnswer<T>,
    ) -> Result<crate::internal_protocol::WriteAnswer<T>, crate::CustodyError> {
        let mut acknowledged = self.acknowledged.clone();
        let mut gate = self.gate.clone();
        let wait = async {
            loop {
                if *gate.borrow_and_update() != Gate::Open {
                    return Err(crate::CustodyError::Failed(
                        "records unavailable".to_owned(),
                    ));
                }
                if acknowledged
                    .borrow_and_update()
                    .is_some_and(|p| p.seq() >= answer.head.seq())
                {
                    return Ok(answer);
                }
                tokio::select! {
                    result = acknowledged.changed() => result.map_err(|e| crate::CustodyError::Failed(e.to_string()))?,
                    result = gate.changed() => result.map_err(|e| crate::CustodyError::Failed(e.to_string()))?,
                }
            }
        };
        tokio::time::timeout(ANSWER_WAIT, wait)
            .await
            .map_err(|_timeout| crate::CustodyError::Failed("archive timed out".to_owned()))?
    }

    /// Writes an operator's house address and waits for the archive to acknowledge the head left
    /// by the call.
    ///
    /// # Errors
    /// Refuses a rejected write, a stopped writer, or an unavailable archive.
    pub async fn house_address_answer(
        &self,
        rail: String,
        address: String,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::OperatorHouseAddressAnswer {
                rail,
                address,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Writes an operator's suspense credit and waits for the archive to acknowledge the head
    /// left by the call.
    ///
    /// # Errors
    /// Refuses a rejected write, a stopped writer, or an unavailable archive.
    pub async fn suspense_credit_answer(
        &self,
        identity: Identity,
        occurrence: u64,
        account: AccountId,
        operator: OperatorKey,
        evidence: String,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::OperatorSuspenseCreditAnswer {
                identity,
                occurrence,
                account,
                operator,
                evidence,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Writes the operators' house adjustment and waits for the archive to acknowledge the head
    /// left by the call.
    ///
    /// # Errors
    /// Refuses a rejected write, a stopped writer, or an unavailable archive.
    pub async fn house_adjust_answer(
        &self,
        event: CustodyEvent,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::OperatorHouseAdjustAnswer { event, reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Writes an operator-signed pilot record and waits for the archive to acknowledge the head
    /// left by the call (plan 1zq).
    ///
    /// # Errors
    /// Refuses a rejected write, a stopped writer, or an unavailable archive.
    pub async fn pilot_record_answer(
        &self,
        event: CustodyEvent,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::OperatorPilotRecordAnswer { event, reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// The journal an operator signs for (plan 1zq, `identity`).
    ///
    /// # Errors
    /// Refuses a journal before record format 2 and a stopped writer.
    pub async fn operator_identity(&self) -> Result<serde_json::Value, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::OperatorIdentity { reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    /// Writes the operators' limits change and waits for the archive to acknowledge the head
    /// left by the call.
    ///
    /// # Errors
    /// Refuses a rejected write, a stopped writer, or an unavailable archive.
    pub async fn limits_change_answer(
        &self,
        event: CustodyEvent,
    ) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::OperatorLimitsChangeAnswer { event, reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Dispatches an address write after checking its custody lease.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_address(
        &self,
        holder: u128,
        token: i64,
        account: AccountId,
        rail: String,
        address: String,
    ) -> Result<Position, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyAddress {
                holder,
                token,
                account,
                rail,
                address,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    /// Returns the queued accounts for a custody rail and, in a pilot-rules journal, the index
    /// the next seat address on it takes (plan 1zr section 6).
    ///
    /// # Errors
    /// Refuses while records are out or the writer has stopped.
    pub async fn address_requests(
        &self,
        rail: String,
    ) -> Result<AddressRequests, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::AddressRequests { rail, reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    /// Writes a custody call of plan 1zr's routes and waits for the archive to acknowledge the
    /// head left by the call (plan 1zr section 6).
    ///
    /// # Errors
    /// Refuses a malformed call, a stale lease, a rejected write, or an unavailable archive.
    pub async fn custody_zr_answer(
        &self,
        holder: u128,
        token: i64,
        call: crate::service::ZrCall,
    ) -> Result<crate::internal_protocol::WriteAnswer<Option<u64>>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::CustodyZrAnswer {
                holder,
                token,
                call,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let answer = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        self.wait_for_head(answer).await
    }

    /// Returns everything the custody service watches on a rail.
    ///
    /// # Errors
    /// Refuses while records are out or the writer has stopped.
    pub async fn watch(&self, rail: String) -> Result<fbx_server::Watch, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::Watch { rail, reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    /// Returns the withdrawals on a rail the state machine takes new attempts of.
    ///
    /// # Errors
    /// Refuses while records are out or the writer has stopped.
    pub async fn withdrawals(
        &self,
        rail: String,
    ) -> Result<Vec<fbx_server::WithdrawalView>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::Withdrawals { rail, reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    /// Returns the journal's launch hash, whether it is mainnet, and its rails.
    ///
    /// # Errors
    /// Refuses while records are out or the writer has stopped.
    pub async fn journal(&self) -> Result<serde_json::Value, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::Journal { reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    /// Returns the asset's reference price now, or `None` when the exchange has none.
    ///
    /// # Errors
    /// Refuses while records are out or the writer has stopped.
    pub async fn reference_price(
        &self,
        asset: fbx_journal::Asset,
    ) -> Result<Option<(fbx_core::Price, Duration)>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::ReferencePrice { asset, reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    /// Returns a rail's flags, pause causes, house address and owner inventory.
    ///
    /// # Errors
    /// Refuses a rail outside the journal's, and while records are out or the writer has
    /// stopped.
    pub async fn rail_state(
        &self,
        rail: String,
    ) -> Result<fbx_server::RailState, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::RailState { rail, reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }

    /// Returns the writer's cap usage for an account and asset on this UTC day (plan 1zb section
    /// 16.2, gap 4).
    ///
    /// # Errors
    /// Refuses a journal with no custody terms, an untrusted clock, and while records are out or
    /// the writer has stopped.
    pub async fn limits_usage(
        &self,
        asset: fbx_journal::Asset,
        account: AccountId,
    ) -> Result<(Position, u64, fbx_server::LimitsUsage), crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::LimitsUsage {
                asset,
                account,
                reply,
            })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        let (position, day, usage) = receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))??;
        let usage = usage.ok_or_else(|| {
            crate::CustodyError::Refused("the journal has no custody terms".to_owned())
        })?;
        Ok((position, day, usage))
    }

    /// Returns the newest cursor of every feed on a rail.
    ///
    /// # Errors
    /// Refuses while records are out or the writer has stopped.
    pub async fn cursors(
        &self,
        rail: String,
    ) -> Result<Vec<(fbx_journal::Feed, Block)>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(Command::Cursors { rail, reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
    }
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    Open,
    Outage,
    Stopped,
}

enum Fail {
    Refused(Refusal),
    Pending,
    Stopped,
}

pub(crate) type Mono = Arc<dyn Fn() -> Duration + Send + Sync>;

/// The service clock's wall time and whether it is in a fault, read when an answer is made.
pub(crate) type Wall = Arc<dyn Fn() -> (fbx_journal::UtcMicros, bool) + Send + Sync>;

/// The band as the service loop last published it, with the service clock's wall reading that
/// judges its outside quote when `/v1/markets` answers (plan 1zl E2).
struct BandWatch {
    rx: watch::Receiver<Band>,
    wall: Wall,
}

/// The service clock's monotonic time, as a `governor` clock, so a limiter refills on the clock
/// the service runs on (spec 1k section 2).
#[derive(Clone)]
pub(crate) struct MonoClock(pub(crate) Mono);

impl std::fmt::Debug for MonoClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonoClock").finish_non_exhaustive()
    }
}

impl governor::clock::Clock for MonoClock {
    type Instant = Duration;

    fn now(&self) -> Duration {
        (self.0)()
    }
}

type KeyManagement = crate::sign_in::Keyed<AccountId>;

struct AppState {
    #[cfg(feature = "test-util")]
    answer_wait_for_test: Mutex<Option<Duration>>,
    #[cfg(feature = "test-util")]
    turns: Arc<Mutex<Vec<(u64, u64)>>>,
    cause: Arc<Mutex<Option<String>>>,
    stop: watch::Sender<bool>,
    recovered: watch::Sender<bool>,
    ended: watch::Receiver<Option<Ended>>,
    commands: mpsc::Sender<Command>,
    acknowledged: watch::Receiver<Option<Position>>,
    unconfirmed: watch::Receiver<Option<Position>>,
    book: watch::Receiver<Option<BookView>>,
    markets: watch::Receiver<Markets>,
    band: BandWatch,
    gate: watch::Receiver<Gate>,
    beat: watch::Receiver<(Duration, Duration)>,
    resuming: watch::Receiver<bool>,
    mono: Mono,
    peers: Mutex<Buckets<IpAddr>>,
    keys: Keys,
    journal: Client,
    generation: String,
    startup_head: Position,
    seal_interval_ms: u64,
    custody_lease_ms: u64,
    rate: Mutex<Buckets<AccountId>>,
    key_management: Mutex<KeyManagement>,
    withdrawal: Mutex<KeyManagement>,
    rails: Vec<fbx_journal::Rail>,
    config: AppConfig,
    kratos: reqwest::Client,
    opening: Mutex<std::collections::HashSet<String>>,
    feedback: crate::sign_up::EndpointLimits,
    answers: Arc<crate::otel::AnswerMetrics>,
    leaderboard: Leaderboard,
    guests: guest::Guests,
    public_origin: OnceLock<String>,
    competition_pending: std::sync::atomic::AtomicBool,
}

struct Opening {
    state: Arc<AppState>,
    identity: String,
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.state
            .opening
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.identity);
    }
}

struct Answer {
    status: StatusCode,
    body: Value,
    watermark: Position,
    deposit: Option<(AccountId, String)>,
    unavailable: Option<Unavailable>,
}

type Replier = oneshot::Sender<Result<Answer, Fail>>;
type PendingAnswer = (Replier, Answer, bool);

enum Read {
    Balance,
    Withdrawals(Option<u64>, usize),
    Deposits(Option<(u64, String)>, usize),
    Open,
    DepositAddress(String),
    Rails,
}

enum CreationError {
    Refused,
    Failed,
}

/// What a limits-usage read answers: the position it was read at, its UTC day, and the sums when
/// the journal has custody terms (plan 1zb section 16.2, gap 4).
type LimitsUsageReply = (Position, u64, Option<fbx_server::LimitsUsage>);

enum Command {
    #[cfg(feature = "test-util")]
    CustodyAddressPaused {
        holder: u128,
        token: i64,
        account: AccountId,
        rail: String,
        address: String,
        checked: oneshot::Sender<()>,
        resume: oneshot::Receiver<()>,
        reply: oneshot::Sender<Result<Position, crate::CustodyError>>,
    },
    #[cfg(feature = "test-util")]
    AddressRequestsPaused {
        rail: String,
        held: oneshot::Sender<()>,
        resume: oneshot::Receiver<()>,
        reply: oneshot::Sender<Result<Vec<AccountId>, crate::CustodyError>>,
    },
    CustodyLease {
        holder: u128,
        reply: oneshot::Sender<Result<i64, crate::CustodyError>>,
    },
    CustodyAddressAnswer {
        holder: u128,
        token: i64,
        account: AccountId,
        rail: String,
        address: String,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    CustodyAddress {
        holder: u128,
        token: i64,
        account: AccountId,
        rail: String,
        address: String,
        reply: oneshot::Sender<Result<Position, crate::CustodyError>>,
    },
    CustodyCreditAnswer {
        holder: u128,
        token: i64,
        rail: String,
        identity: Identity,
        block: Block,
        origin: Option<Vec<Option<String>>>,
        reply: oneshot::Sender<
            Result<
                crate::internal_protocol::WriteAnswer<crate::internal_protocol::DispositionAnswer>,
                crate::CustodyError,
            >,
        >,
    },
    CustodyRemovedAnswer {
        holder: u128,
        token: i64,
        identity: Identity,
        occurrence: u64,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    CustodyPreparedAnswer {
        holder: u128,
        token: i64,
        event: CustodyEvent,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    CustodyBroadcastAnswer {
        holder: u128,
        token: i64,
        id: u64,
        attempt: u64,
        result: BroadcastResult,
        reason: Option<String>,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    CustodySentAnswer {
        holder: u128,
        token: i64,
        id: u64,
        attempt: u64,
        txid: [u8; 32],
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    CustodyCompletedAnswer {
        holder: u128,
        token: i64,
        id: u64,
        landing: fbx_server::Landing,
        reply: oneshot::Sender<
            Result<
                crate::internal_protocol::WriteAnswer<crate::internal_protocol::OccurrenceAnswer>,
                crate::CustodyError,
            >,
        >,
    },
    CustodyReopenedAnswer {
        holder: u128,
        token: i64,
        id: u64,
        attempt: u64,
        occurrence: u64,
        reply: oneshot::Sender<
            Result<
                crate::internal_protocol::WriteAnswer<crate::internal_protocol::RecordsAnswer>,
                crate::CustodyError,
            >,
        >,
    },
    CustodyPaidTwiceAnswer {
        holder: u128,
        token: i64,
        id: u64,
        landing: fbx_server::Landing,
        amount: u128,
        reply: oneshot::Sender<
            Result<
                crate::internal_protocol::WriteAnswer<crate::internal_protocol::OccurrenceAnswer>,
                crate::CustodyError,
            >,
        >,
    },
    CustodyPaidTwiceReversedAnswer {
        holder: u128,
        token: i64,
        id: u64,
        attempt: u64,
        occurrence: u64,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    CustodyFailedAnswer {
        holder: u128,
        token: i64,
        id: u64,
        proof: Vec<fbx_journal::ProofAttempt>,
        network_fee: u128,
        reply: oneshot::Sender<
            Result<
                crate::internal_protocol::WriteAnswer<crate::internal_protocol::OccurrenceAnswer>,
                crate::CustodyError,
            >,
        >,
    },
    CustodyFailureReversedAnswer {
        holder: u128,
        token: i64,
        id: u64,
        occurrence: u64,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    CustodyCursorAnswer {
        holder: u128,
        token: i64,
        rail: String,
        feed: fbx_journal::Feed,
        position: Block,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    CustodyCutAnswer {
        holder: u128,
        token: i64,
        asset: fbx_journal::Asset,
        reply: oneshot::Sender<Result<fbx_server::Cut, crate::CustodyError>>,
    },
    CustodyReconcileAnswer {
        holder: u128,
        token: i64,
        asset: fbx_journal::Asset,
        cut: Position,
        reading: fbx_server::ChainReading,
        reply: oneshot::Sender<
            Result<
                crate::internal_protocol::WriteAnswer<crate::internal_protocol::DifferenceAnswer>,
                crate::CustodyError,
            >,
        >,
    },
    Watch {
        rail: String,
        reply: oneshot::Sender<Result<fbx_server::Watch, crate::CustodyError>>,
    },
    Withdrawals {
        rail: String,
        reply: oneshot::Sender<Result<Vec<fbx_server::WithdrawalView>, crate::CustodyError>>,
    },
    Cursors {
        rail: String,
        reply: oneshot::Sender<Result<Vec<(fbx_journal::Feed, Block)>, crate::CustodyError>>,
    },
    Journal {
        reply: oneshot::Sender<Result<serde_json::Value, crate::CustodyError>>,
    },
    ReferencePrice {
        asset: fbx_journal::Asset,
        reply: oneshot::Sender<Result<Option<(fbx_core::Price, Duration)>, crate::CustodyError>>,
    },
    RailState {
        rail: String,
        reply: oneshot::Sender<Result<fbx_server::RailState, crate::CustodyError>>,
    },
    LimitsUsage {
        asset: fbx_journal::Asset,
        account: AccountId,
        reply: oneshot::Sender<Result<LimitsUsageReply, crate::CustodyError>>,
    },
    CustodyRailPauseAnswer {
        holder: u128,
        token: i64,
        rail: String,
        cause: String,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    CustodyFundingStopAnswer {
        holder: u128,
        token: i64,
        rail: String,
        on: bool,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    CustodyAuthorizeAnswer {
        request: Box<crate::internal_protocol::Authorize>,
        reply: oneshot::Sender<
            Result<
                crate::internal_protocol::WriteAnswer<crate::internal_protocol::FenceAnswer>,
                crate::CustodyError,
            >,
        >,
    },
    CustodyPendingAnswer {
        holder: u128,
        token: i64,
        rail: String,
        deposits: Vec<crate::service::PendingDeposit>,
        attempts: Vec<crate::service::PendingAttempt>,
        reply: oneshot::Sender<Result<(), crate::CustodyError>>,
    },
    OperatorHouseAddressAnswer {
        rail: String,
        address: String,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    OperatorSuspenseCreditAnswer {
        identity: Identity,
        occurrence: u64,
        account: AccountId,
        operator: OperatorKey,
        evidence: String,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    OperatorHouseAdjustAnswer {
        event: CustodyEvent,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    OperatorLimitsChangeAnswer {
        event: CustodyEvent,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    OperatorPilotRecordAnswer {
        event: CustodyEvent,
        reply:
            oneshot::Sender<Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError>>,
    },
    OperatorIdentity {
        reply: oneshot::Sender<Result<serde_json::Value, crate::CustodyError>>,
    },
    #[cfg(feature = "test-util")]
    PauseRepliesForTest {
        paused: bool,
        reply: oneshot::Sender<()>,
    },
    #[cfg(feature = "test-util")]
    ReplaceWriterForTest {
        writer: Box<Writer>,
        reply: oneshot::Sender<()>,
    },
    PendingDepositAnswers {
        reply: oneshot::Sender<usize>,
    },
    ConfigurePrimary {
        reply: oneshot::Sender<()>,
    },
    AddressRequests {
        rail: String,
        reply: oneshot::Sender<Result<AddressRequests, crate::CustodyError>>,
    },
    CustodyZrAnswer {
        holder: u128,
        token: i64,
        call: crate::service::ZrCall,
        reply: oneshot::Sender<
            Result<crate::internal_protocol::WriteAnswer<Option<u64>>, crate::CustodyError>,
        >,
    },
    JournalHead {
        reply: oneshot::Sender<Position>,
    },
    ConfigureBackup {
        bucket: String,
        reply: oneshot::Sender<()>,
    },
    VerifiedRun {
        position: crate::BackupPosition,
        hash: Option<fbx_journal::RecordHash>,
        reply: oneshot::Sender<Result<bool, String>>,
    },
    PublishVerifiedRun {
        position: crate::BackupPosition,
        hash: Option<fbx_journal::RecordHash>,
        reply: oneshot::Sender<Result<(), crate::CustodyError>>,
    },
    VerifiedRunPosition {
        reply: oneshot::Sender<Result<crate::BackupPosition, crate::CustodyError>>,
    },
    WalkUpto {
        reply: oneshot::Sender<Result<Option<fbx_journal::Checkpoint>, String>>,
    },
    NoteWalk {
        page: fbx_io::WalkPage,
        record: bool,
        reply: oneshot::Sender<Result<(), Walked>>,
    },
    SegmentDefinitions {
        generation: Option<Generation>,
        after: u64,
        through: Option<u64>,
        limit: i64,
        reply: oneshot::Sender<Result<fbx_io::SegmentDefinitions, crate::CustodyError>>,
    },
    ChangeScopes {
        change: crate::keys::PendingChange,
        reply: oneshot::Sender<Result<Position, String>>,
    },
    RevokeKey {
        account: AccountId,
        id: [u8; 16],
        reply: oneshot::Sender<Result<Position, String>>,
    },
    CreateKey {
        creation: crate::keys::PendingCreation,
        reply: oneshot::Sender<Result<Position, CreationError>>,
    },
    CancelWithdrawal {
        account: AccountId,
        id: u64,
        reply: Replier,
    },
    Withdrawal {
        account: AccountId,
        rail: String,
        to: String,
        amount: u128,
        client_id: u64,
        reply: Replier,
    },
    Write {
        request: Request,
        reply: Replier,
    },
    GuestPlace {
        request: Request,
        reply: Replier,
    },
    Read {
        account: AccountId,
        read: Read,
        reply: Replier,
    },
}

async fn generation_first(journal: &Client, generation: u128) -> Result<Option<String>, String> {
    fbx_io::generation_first_kind(journal, Generation::new(generation))
        .await
        .map_err(|e| format!("the journal's first record of this generation: {e}"))
}

fn withdrawal_limiter(config: &AppConfig, clock: MonoClock) -> Mutex<KeyManagement> {
    Mutex::new(governor::RateLimiter::hashmap_with_clock(
        crate::sign_in::quota(
            config.withdrawal_per_minute,
            config.withdrawal_burst,
            fbx_budget::WITHDRAWAL_WINDOW,
        ),
        clock,
    ))
}

fn check_rate_config(config: &AppConfig) -> Result<(), String> {
    if config.key_management_burst == 0 {
        return Err("key_management_burst must be above 0".to_owned());
    }
    if config.key_management_per_minute == 0 {
        return Err("key_management_per_minute must be above 0".to_owned());
    }
    if config.withdrawal_burst == 0 {
        return Err("withdrawal_burst must be above 0".to_owned());
    }
    if config.withdrawal_per_minute == 0 {
        return Err("withdrawal_per_minute must be above 0".to_owned());
    }
    if config.request_queue == 0 {
        return Err("request_queue must be above 0".to_owned());
    }
    Ok(())
}

/// Refuses a mainnet journal's start unless its verified-run position comes from the verifier
/// (spec 1o section 1; spec 1m, "Production rules"): `primary` and no source alike.
///
/// # Errors
///
/// Names `FBX_BACKUP_POSITION` when `mainnet` and `backup` is not [`BackupSource::Verifier`].
pub fn check_backup_position(mainnet: bool, backup: &BackupSource) -> Result<(), String> {
    if mainnet && !matches!(backup, BackupSource::Verifier(_)) {
        return Err(
            "FBX_BACKUP_POSITION must be verifier on a mainnet journal; primary and no source \
             are refused (spec 1o section 1)"
                .to_owned(),
        );
    }
    Ok(())
}

/// Checks what a start needs before it reads or writes anything, in this order: the mainnet
/// check ([`check_backup_position`]), then the rate settings.
fn check_start(writer: &Writer, backup: &BackupSource, config: &AppConfig) -> Result<(), String> {
    check_backup_position(writer.mainnet(), backup)?;
    check_rate_config(config)
}

impl App {
    /// Starts importing existing mailboxes without delaying the writer or its listeners.
    /// Competition admission waits for the import to finish.
    pub fn start_competition_import(&self, proxy: crate::auth::Proxy) {
        use std::sync::atomic::Ordering;
        if !self.state.config.faucet {
            return;
        }
        self.state
            .competition_pending
            .store(true, Ordering::Release);
        let state = Arc::clone(&self.state);
        let mut stop = state.stop.subscribe();
        tokio::spawn(async move {
            let mut retry = tokio::time::interval(fbx_budget::KRATOS_BOUND);
            retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = stop.wait_for(|stopped| *stopped) => return,
                    _ = retry.tick() => {}
                }
                if proxy.import_competition_mailboxes().await.is_ok() {
                    state.competition_pending.store(false, Ordering::Release);
                    return;
                }
            }
        });
    }

    /// Sets the origin published in the exchange's `OpenAPI` description.
    pub fn configure_public_origin(&self, origin: String) {
        let _ = self.state.public_origin.set(origin);
    }

    /// Sets the ranking rules and the background reader's database URLs before serving this API.
    pub fn configure_leaderboard(&self, rules: Rules, journal: String, identity: String) {
        let _ = self.state.leaderboard.settings.set(LeaderboardSettings {
            rules,
            journal,
            identity,
        });
    }

    /// Returns the service handle shared with internal listeners.
    #[must_use]
    pub fn service_handle(&self) -> ServiceHandle {
        self.state.service_handle()
    }

    /// Queues a lease request without waiting for its answer.
    ///
    /// # Errors
    /// Fails if the service task has stopped.
    #[cfg(feature = "test-util")]
    pub async fn queue_custody_lease_for_test(
        &self,
        holder: u128,
    ) -> Result<oneshot::Receiver<Result<i64, crate::CustodyError>>, String> {
        let (reply, receive) = oneshot::channel();
        self.state
            .commands
            .send(Command::CustodyLease { holder, reply })
            .await
            .map_err(|e| e.to_string())?;
        Ok(receive)
    }

    /// Dispatches a custody address write paused after its lease check.
    ///
    /// # Errors
    /// Fails if the service task has stopped.
    #[cfg(feature = "test-util")]
    pub async fn pause_custody_address_for_test(
        &self,
        holder: u128,
        token: i64,
        account: AccountId,
        rail: String,
        address: String,
    ) -> Result<
        (
            oneshot::Receiver<()>,
            oneshot::Sender<()>,
            oneshot::Receiver<Result<Position, crate::CustodyError>>,
        ),
        String,
    > {
        let (checked_tx, checked) = oneshot::channel();
        let (resume, resume_rx) = oneshot::channel();
        let (reply, result) = oneshot::channel();
        self.state
            .commands
            .send(Command::CustodyAddressPaused {
                holder,
                token,
                account,
                rail,
                address,
                checked: checked_tx,
                resume: resume_rx,
                reply,
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok((checked, resume, result))
    }

    /// Grants or renews a custody lease in the service task.
    ///
    /// # Errors
    /// Refuses a competing holder or a stopped writer.
    pub async fn custody_lease(&self, holder: u128) -> Result<i64, crate::CustodyError> {
        self.service_handle().custody_lease(holder).await
    }

    /// Dispatches a custody address write in the same turn as its lease check.
    ///
    /// # Errors
    /// Refuses a stale lease or a failed write.
    pub async fn custody_address(
        &self,
        holder: u128,
        token: i64,
        account: AccountId,
        rail: String,
        address: String,
    ) -> Result<Position, crate::CustodyError> {
        self.service_handle()
            .custody_address(holder, token, account, rail, address)
            .await
    }

    /// Dispatches an address-requests read that holds its turn until resumed, then answers.
    ///
    /// # Errors
    /// Fails if the service task has stopped.
    #[cfg(feature = "test-util")]
    pub async fn pause_address_requests_for_test(
        &self,
        rail: String,
    ) -> Result<
        (
            oneshot::Receiver<()>,
            oneshot::Sender<()>,
            oneshot::Receiver<Result<Vec<AccountId>, crate::CustodyError>>,
        ),
        String,
    > {
        let (held_tx, held) = oneshot::channel();
        let (resume, resume_rx) = oneshot::channel();
        let (reply, result) = oneshot::channel();
        self.state
            .commands
            .send(Command::AddressRequestsPaused {
                rail,
                held: held_tx,
                resume: resume_rx,
                reply,
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok((held, resume, result))
    }

    /// Sets the response wait bound for a recovery test.
    #[cfg(feature = "test-util")]
    pub fn set_answer_wait_for_test(&self, wait: Duration) {
        *self
            .state
            .answer_wait_for_test
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(wait);
    }

    /// Pauses or resumes releasing queued answers in a recovery test.
    ///
    /// # Errors
    ///
    /// Fails if the service task has stopped.
    #[cfg(feature = "test-util")]
    pub async fn pause_replies_for_test(&self, paused: bool) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.state
            .commands
            .send(Command::PauseRepliesForTest { paused, reply })
            .await
            .map_err(|e| e.to_string())?;
        receive.await.map_err(|e| e.to_string())
    }

    /// Replaces the service writer in a recovery test.
    ///
    /// # Errors
    ///
    /// Fails if the service task has stopped.
    #[cfg(feature = "test-util")]
    pub async fn replace_writer_for_test(&self, writer: Writer) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.state
            .commands
            .send(Command::ReplaceWriterForTest {
                writer: Box::new(writer),
                reply,
            })
            .await
            .map_err(|e| e.to_string())?;
        receive.await.map_err(|e| e.to_string())
    }

    /// Returns the number of bound-address replies waiting for the archive.
    ///
    /// # Errors
    ///
    /// Fails if the service task has stopped.
    pub async fn pending_deposit_answers(&self) -> Result<usize, String> {
        let (reply, receive) = oneshot::channel();
        self.state
            .commands
            .send(Command::PendingDepositAnswers { reply })
            .await
            .map_err(|e| e.to_string())?;
        receive.await.map_err(|e| e.to_string())
    }

    /// Returns the queued accounts for a custody rail.
    ///
    /// # Errors
    ///
    /// Fails if the service task has stopped.
    pub async fn address_requests(
        &self,
        rail: String,
    ) -> Result<Vec<AccountId>, crate::CustodyError> {
        let (reply, receive) = oneshot::channel();
        self.state
            .commands
            .send(Command::AddressRequests { rail, reply })
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?;
        receive
            .await
            .map_err(|e| crate::CustodyError::Failed(e.to_string()))?
            .map(|requests| requests.accounts)
    }

    /// Returns the writer's current head.
    ///
    /// # Errors
    ///
    /// Fails if the service task has stopped.
    pub async fn journal_head(&self) -> Result<Position, String> {
        let (reply, receive) = oneshot::channel();
        self.state
            .commands
            .send(Command::JournalHead { reply })
            .await
            .map_err(|e| e.to_string())?;
        receive.await.map_err(|e| e.to_string())
    }

    /// Selects the primary archive as the backup position source.
    ///
    /// # Errors
    ///
    /// Fails if the service task has stopped.
    pub async fn configure_primary(&self) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.state
            .commands
            .send(Command::ConfigurePrimary { reply })
            .await
            .map_err(|e| e.to_string())?;
        receive.await.map_err(|e| e.to_string())
    }

    /// Configures the verifier's backup bucket and clears any previously held checkpoint.
    ///
    /// # Errors
    ///
    /// Fails if the service task has stopped.
    pub async fn configure_backup(&self, bucket: String) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.state
            .commands
            .send(Command::ConfigureBackup { bucket, reply })
            .await
            .map_err(|e| e.to_string())?;
        receive.await.map_err(|e| e.to_string())
    }

    /// Submits a verifier checkpoint for validation against the active journal.
    ///
    /// # Errors
    ///
    /// Fails if the sequence is out of range, the journal cannot be read, or the service stops.
    pub async fn verified_run(&self, position: crate::BackupPosition) -> Result<bool, String> {
        let seq = i64::try_from(position.checkpoint.position.seq()).map_err(|e| e.to_string())?;
        let row = tokio::time::timeout(
            self.state.config.lookup_bound,
            self.state
                .journal
                .query_opt("SELECT hash FROM journal WHERE seq = $1", &[&seq]),
        )
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
        let hash = row
            .and_then(|row| <Vec<u8> as TryInto<[u8; 32]>>::try_into(row.get(0)).ok())
            .map(fbx_journal::RecordHash::from_bytes);
        let (reply, receive) = oneshot::channel();
        self.state
            .commands
            .send(Command::VerifiedRun {
                position,
                hash,
                reply,
            })
            .await
            .map_err(|e| e.to_string())?;
        receive.await.map_err(|e| e.to_string())?
    }

    /// Starts the service task, which owns the writer and drives it on `clock`, and returns the
    /// API around it. When this generation began with a region-loss recovery, the recovery's
    /// key sweep runs first, so no key from before the recovery signs in the new generation
    /// until its account confirms it (spec 1 part 2, API keys, item 1).
    ///
    /// # Errors
    ///
    /// Fails, before anything is read or written, if the journal is mainnet and the verified run's
    /// position is the primary's (spec 1o section 1); fails if the journal cannot say how this
    /// generation began, the sweep or catch-up fails, or a catch-up revocation cannot be
    /// journaled.
    ///
    /// # Panics
    ///
    /// Panics if the seal interval does not fit in `u64` milliseconds, or if no HTTP client
    /// can be built for Kratos.
    pub async fn start<C, F>(
        writer: Writer,
        clock: Arc<C>,
        feed: F,
        service: ServiceConfig,
        startup: Startup,
    ) -> Result<Self, String>
    where
        C: Clock + Send + Sync + 'static,
        F: Feed + Send + 'static,
    {
        Box::pin(Self::start_with_recovery(
            writer, clock, feed, service, startup, false,
        ))
        .await
    }

    /// Starts the app and holds routine background writes until the recovery guard opens.
    ///
    /// # Errors
    ///
    /// As [`Self::start`].
    ///
    /// # Panics
    ///
    /// As [`Self::start`].
    #[expect(
        clippy::too_many_lines,
        reason = "builds every part of the app state in one place"
    )]
    pub async fn start_with_recovery<C, F>(
        writer: Writer,
        clock: Arc<C>,
        feed: F,
        service: ServiceConfig,
        startup: Startup,
        recovering: bool,
    ) -> Result<Self, String>
    where
        C: Clock + Send + Sync + 'static,
        F: Feed + Send + 'static,
    {
        let Startup {
            keys,
            journal,
            config,
            backup,
        } = startup;
        check_start(&writer, &backup, &config)?;
        let rails = writer.custody_rails();
        let startup_head = writer.head();
        let current = startup_head.generation().get();
        let first = generation_first(&journal, current).await?;
        if first.as_deref() == Some("region_loss_recovery") {
            keys.recover(current, &writer.keys())
                .await
                .map_err(|e| format!("the recovery's key sweep: {e}"))?;
        }
        let journal_keys = writer.keys();
        let revocations = keys
            .catch_up(&journal_keys)
            .await
            .map_err(|e| format!("key catch-up: {e}"))?;
        let generation = format!("{current:032x}");
        let (commands, rx) = mpsc::channel(config.request_queue);
        let (wakes, ticks) = (Arc::clone(&clock), Arc::clone(&clock));
        let mono: Mono = Arc::new(move || ticks.monotonic());
        let key_clock = MonoClock(Arc::clone(&mono));
        let seal_interval_ms =
            u64::try_from(service.seal_interval.as_millis()).expect("a seal interval in range");
        let custody_lease_ms =
            u64::try_from(service.custody_lease.as_millis()).map_err(|e| e.to_string())?;
        let mut service = Service::new(writer, clock, feed, service);
        service
            .restore_clears()
            .await
            .map_err(|e| format!("the clears inside rule 3's window: {e}"))?;
        service.configure(backup);
        for (id, account) in revocations {
            service
                .revoke_key(account, id)
                .await
                .map_err(|e| format!("key catch-up revocation: {e}"))?;
        }
        let (recovered, recovery) = watch::channel(!recovering);
        let (out, watches) = Outlets::new(&service, &mono);
        let (stop, stop_rx) = watch::channel(false);
        let app = Self {
            state: Arc::new(AppState {
                #[cfg(feature = "test-util")]
                answer_wait_for_test: Mutex::new(None),
                #[cfg(feature = "test-util")]
                turns: Arc::clone(&out.turns),
                cause: Arc::clone(&out.cause),
                stop,
                recovered,
                ended: watches.ended,
                commands,
                acknowledged: watches.acknowledged,
                unconfirmed: watches.unconfirmed,
                book: watches.book,
                markets: watches.markets,
                band: watches.band,
                gate: watches.gate,
                beat: watches.beat,
                resuming: watches.resuming,
                mono,
                peers: Mutex::new(Buckets::default()),
                keys,
                journal,
                generation,
                startup_head,
                seal_interval_ms,
                custody_lease_ms,
                rate: Mutex::new(Buckets::default()),
                key_management: Mutex::new(governor::RateLimiter::hashmap_with_clock(
                    crate::sign_in::quota(
                        config.key_management_per_minute,
                        config.key_management_burst,
                        fbx_budget::KEY_MANAGEMENT_WINDOW,
                    ),
                    key_clock.clone(),
                )),
                withdrawal: withdrawal_limiter(&config, key_clock.clone()),
                rails,
                config,
                kratos: reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .expect("an HTTP client for Kratos"),
                opening: Mutex::new(std::collections::HashSet::new()),
                feedback: crate::sign_up::EndpointLimits::new(&key_clock),
                answers: Arc::new(crate::otel::AnswerMetrics::new()),
                leaderboard: Leaderboard::default(),
                guests: guest::Guests::default(),
                public_origin: OnceLock::new(),
                competition_pending: std::sync::atomic::AtomicBool::new(false),
            }),
        };
        tokio::spawn(run(service, wakes, rx, stop_rx, out, recovery));
        app.resume_provisioning()
            .await
            .map_err(|e| format!("key provisioning: {e}"))?;
        app.resume_changes()
            .await
            .map_err(|e| format!("key changes: {e}"))?;
        Ok(app)
    }

    /// Starts detached provisioning for a production key.
    pub fn provision(&self, id: [u8; 16]) {
        self.state.provision(id);
    }
}

impl AppState {
    fn service_handle(self: &Arc<Self>) -> ServiceHandle {
        ServiceHandle {
            state: Arc::clone(self),
            commands: self.commands.clone(),
            acknowledged: self.acknowledged.clone(),
            gate: self.gate.clone(),
            custody_lease_ms: self.custody_lease_ms,
        }
    }

    async fn wait_until_recovered(&self) {
        let mut recovered = self.recovered.subscribe();
        let _ = recovered.wait_for(|open| *open).await;
    }

    fn revoke(self: &Arc<Self>, id: [u8; 16], account: AccountId, position: Option<Position>) {
        let state = Arc::clone(self);
        tokio::spawn(async move {
            state.wait_until_recovered().await;
            let position = if let Some(position) = position {
                position
            } else {
                let (reply, result) = oneshot::channel();
                if state
                    .commands
                    .send(Command::RevokeKey { account, id, reply })
                    .await
                    .is_err()
                {
                    return;
                }
                let Ok(Ok(position)) = result.await else {
                    return;
                };
                if !matches!(
                    state.keys.mark_journaled(id, "revoke", position).await,
                    Ok(true)
                ) {
                    return;
                }
                position
            };
            state.wait_for_change(id, position, false).await;
        });
    }

    fn change_scopes(self: &Arc<Self>, change: crate::keys::PendingChange) {
        let state = Arc::clone(self);
        tokio::spawn(async move {
            state.wait_until_recovered().await;
            let id = change.id;
            let position = if let Some(position) = change.position {
                position
            } else {
                let (reply, result) = oneshot::channel();
                if state
                    .commands
                    .send(Command::ChangeScopes { change, reply })
                    .await
                    .is_err()
                {
                    return;
                }
                let Ok(Ok(position)) = result.await else {
                    return;
                };
                if !matches!(
                    state.keys.mark_journaled(id, "scopes", position).await,
                    Ok(true)
                ) {
                    return;
                }
                position
            };
            state.wait_for_change(id, position, true).await;
        });
    }

    async fn wait_for_change(&self, id: [u8; 16], position: Position, scopes: bool) {
        let mut acknowledged = self.acknowledged.clone();
        loop {
            if acknowledged
                .borrow_and_update()
                .is_some_and(|p| p.seq() >= position.seq())
            {
                if scopes {
                    let _ = self.keys.finish_scopes(id).await;
                } else {
                    let _ = self.keys.finish_change(id).await;
                }
                return;
            }
            if acknowledged.changed().await.is_err() {
                return;
            }
        }
    }

    fn provision(self: &Arc<Self>, id: [u8; 16]) {
        let state = Arc::clone(self);
        tokio::spawn(async move {
            state.wait_until_recovered().await;
            let Ok(rows) = state.keys.pending_creations().await else {
                return;
            };
            let Some(creation) = rows.into_iter().find(|row| row.id == id) else {
                return;
            };
            let (reply, result) = oneshot::channel();
            if state
                .commands
                .send(Command::CreateKey { creation, reply })
                .await
                .is_err()
            {
                return;
            }
            let position = match result.await {
                Ok(Ok(position)) => position,
                Ok(Err(CreationError::Refused)) => {
                    let _ = state.keys.revoke(id).await;
                    return;
                }
                Ok(Err(CreationError::Failed)) | Err(_) => return,
            };
            let mut acknowledged = state.acknowledged.clone();
            loop {
                if acknowledged
                    .borrow_and_update()
                    .is_some_and(|p| p.seq() >= position.seq())
                {
                    let _ = state.keys.activate(id).await;
                    return;
                }
                if acknowledged.changed().await.is_err() {
                    return;
                }
            }
        });
    }
}

impl App {
    /// Resumes every unfinished production key creation.
    ///
    /// # Errors
    /// Fails if unfinished creations cannot be read.
    pub async fn resume_provisioning(&self) -> Result<(), crate::keys::KeyError> {
        for row in self.state.keys.pending_creations().await? {
            self.provision(row.id);
        }
        Ok(())
    }

    /// Resumes unfinished revocations.
    ///
    /// # Errors
    /// Fails if unfinished changes cannot be read.
    pub async fn resume_changes(&self) -> Result<(), crate::keys::KeyError> {
        for row in self.state.keys.pending_changes().await? {
            if row.kind == "revoke" {
                self.state.revoke(row.id, row.account, row.position);
            } else if row.kind == "scopes" {
                self.state.change_scopes(row);
            }
        }
        Ok(())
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
            .map_err(|f| match f {
                Fail::Refused(r) => r,
                Fail::Pending => Refusal::RecordsUnavailable,
                Fail::Stopped => Refusal::Failed("the writer has stopped".to_owned()),
            })
    }

    /// The background archive walk (plan 1j section 4.2).
    ///
    /// Each walk connects a read-only, lease-free reader to `journal_url`, reads the walk's
    /// reporting cache and asks the service loop for the writer's acknowledged point, then
    /// compares every segment from genesis on startup or from this process's last verified point with
    /// `store`, a page of `REPLAY_CHUNK` keys at a time, never the segment in flight, judging
    /// expiry by `clock`; a page on an untrusted reading fails the walk. Only each
    /// page's verdict goes through the service loop, which records it under the lease, so no
    /// bucket read holds up a request or a seal. It walks once at once, then at each UTC hour
    /// by `clock`; a walk that fails short of a breach is tried again after
    /// `ARCHIVE_WALK_RETRY`. Each walk ends with `archive walk: <n> checked, <e> expired, done
    /// in <ms> ms` to `report`. It ends, giving why, once the writer has stopped, as it does
    /// right after a breach is recorded. A complete audit publishes an archive checkpoint.
    pub fn archive_walk<C: Clock + 'static>(
        &self,
        journal_url: String,
        store: SegmentStore,
        clock: C,
        report: impl Fn(&str) + Send + Sync + 'static,
    ) -> impl Future<Output = String> + Send + 'static {
        let commands = self.state.commands.clone();
        async move {
            let mut from = None;
            let mut complete_prefix = true;
            loop {
                let began = clock.monotonic();
                let wait = match walk_once(
                    &commands,
                    &journal_url,
                    &store,
                    &clock,
                    from,
                    complete_prefix,
                )
                .await
                {
                    Ok((checked, expired, through)) => {
                        from = through;
                        complete_prefix &= expired == 0;
                        let took = clock.monotonic().saturating_sub(began).as_millis();
                        report(&format!(
                            "archive walk: {checked} checked, {expired} expired, done in {took} ms"
                        ));
                        until_next_walk(clock.now())
                    }
                    Err(Walked::Stopped(why)) => return why,
                    Err(Walked::Failed(why)) => {
                        report(&format!(
                            "archive walk: failed, tried again in {} s: {why}",
                            fbx_budget::ARCHIVE_WALK_RETRY.as_secs()
                        ));
                        fbx_budget::ARCHIVE_WALK_RETRY
                    }
                };
                clock.wake_at(clock.monotonic().saturating_add(wait)).await;
            }
        }
    }

    /// Waits until the service task has ended: the writer stopped after a failure and answers
    /// nothing more, so the process should exit and be started again. Gives the cause.
    pub async fn stopped(&self) -> String {
        let mut gate = self.state.gate.clone();
        let _ = gate.wait_for(|g| *g == Gate::Stopped).await;
        cause_text(&self.state.cause)
    }

    /// Stops the service loop and waits for its end (spec 1s section 1, item 4). The loop takes
    /// no request and starts no step after it reads the signal; it answers every waiting answer
    /// and queued command `stopped`, closes the gate, and gives the lease back if the writer was
    /// still running. A second call gives the same result.
    ///
    /// # Errors
    ///
    /// Fails with the text [`App::stopped`]'s arm gives, after "the writer stopped: ", if the
    /// writer had stopped, so it kept its lease; with the error if the release failed; and if the
    /// service task ended with no result.
    pub async fn shutdown(&self) -> Result<(), String> {
        self.state.stop.send_replace(true);
        let mut ended = self.state.ended.clone();
        let end = ended
            .wait_for(Option::is_some)
            .await
            .map_err(|_e| "the service task ended with no result".to_owned())?
            .clone();
        match end {
            Some(Ended::Released) => Ok(()),
            Some(Ended::ReleaseFailed(e)) => Err(format!("the lease was not released: {e}")),
            Some(Ended::Stopped(cause)) => Err(format!("the writer stopped: {cause}")),
            None => Err("the service task ended with no result".to_owned()),
        }
    }

    /// The commands waiting in the service task's queue. It only reads.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub fn queued_for_test(&self) -> usize {
        self.state
            .commands
            .max_capacity()
            .saturating_sub(self.state.commands.capacity())
    }

    /// One pair for each command the service loop took: its turn's number, and the scheduled
    /// steps run so far (spec 1s section 3, item 6). It only reads.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub fn request_turns_for_test(&self) -> Vec<(u64, u64)> {
        self.state
            .turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether the service loop has ended: it has sent its end result, or its sender is gone.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub fn loop_ended_for_test(&self) -> bool {
        self.state.ended.borrow().is_some() || self.state.ended.has_changed().is_err()
    }

    /// The answer metrics of this app: the counters and spans the OTLP exporter reads.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub fn answer_metrics_for_test(&self) -> Arc<crate::otel::AnswerMetrics> {
        Arc::clone(&self.state.answers)
    }

    /// Starts the OTLP/HTTP JSON exporter when `OTEL_EXPORTER_OTLP_ENDPOINT` is set.
    pub fn telemetry(&self) {
        crate::otel::spawn_from_env(&self.state.answers);
    }

    /// Ready once the service loop has beaten at or after `at` on the service's monotonic
    /// clock, so a request's gate judges the loop from a turn taken after a clock moved to `at`.
    #[cfg(feature = "test-util")]
    pub async fn beat_at_for_test(&self, at: Duration) {
        let mut beat = self.state.beat.clone();
        let _ = beat.wait_for(|(beaten, _)| *beaten >= at).await;
    }

    /// Sets the reader's archive watermark before serving a synthetic SQL fixture.
    ///
    /// # Panics
    ///
    /// Panics once the app's state is shared with its router.
    #[cfg(feature = "test-util")]
    pub fn set_read_watermark_for_test(&mut self, position: Position) {
        Arc::get_mut(&mut self.state)
            .expect("before serving the router")
            .acknowledged = watch::channel(Some(position)).1;
    }

    /// Folds the leaderboard to the acknowledged watermark, one page at a time, without the
    /// worker's timer, so a test can read the board once its first fold is done.
    ///
    /// # Panics
    ///
    /// Panics when a fold step fails.
    #[cfg(feature = "test-util")]
    pub async fn fold_leaderboard_for_test(&self) {
        let st = &self.state;
        let mut fold = leaderboard_fold_start(st);
        let mut readers = LeaderboardReaders::default();
        while st.leaderboard.view().warming(st.public_cap_seq()) {
            let (journal, identity) = readers.get(st).await.expect("the leaderboard readers");
            fold.step(st, journal, identity)
                .await
                .expect("a leaderboard fold step");
        }
    }

    /// Serves the routes on `listener` until it fails. The routes read each client's address
    /// from the connection, so they must be served this way, with connect info.
    ///
    /// # Errors
    ///
    /// Fails if the listener does.
    pub async fn serve(&self, listener: tokio::net::TcpListener) -> std::io::Result<()> {
        axum::serve(
            listener,
            self.router()
                .into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    }

    /// The routes, to be served with connect info as [`App::serve`] does. The faucet is one only
    /// when the config allows it.
    pub fn router(&self) -> Router {
        let routes = Router::new()
            .route("/openapi.json", get(openapi))
            .route("/v1/status", get(status))
            .route("/v1/live", get(live))
            .route("/v1/markets", get(markets))
            .route("/v1/ticker", get(ticker))
            .route("/v1/trades", get(trades))
            .route("/v1/candles", get(candles))
            .route("/v1/book", get(book))
            .route("/v1/backup-position", get(backup_position))
            .route("/v1/balance", get(balance))
            .route("/v1/deposit-address", get(deposit_address))
            .route("/v1/rails", get(rails))
            .route("/v1/deposits", get(list_deposits))
            .route("/v1/withdrawals", post(withdrawal).get(list_withdrawals))
            .route("/v1/withdrawals/{id}", delete(cancel_withdrawal))
            .route("/v1/orders/open", get(open_orders))
            .route("/v1/orders/history", get(orders_history))
            .route("/v1/orders", post(place).delete(cancel_all))
            .route("/v1/orders/{id}", patch(modify).delete(cancel))
            .route("/v1/fills", get(fills))
            .route("/v1/history", get(history));
        let routes = routes.route("/v1/feedback", post(feedback));
        let routes = routes.route(
            "/v1/page-error",
            post(page_error).layer(axum::middleware::map_response(uncached_response)),
        );
        let routes = if self.state.config.faucet {
            self.state.leaderboard.worker.get_or_init(|| {
                tokio::spawn(leaderboard_worker(Arc::clone(&self.state)));
            });
            routes
                .route("/v1/faucet", post(faucet))
                .route("/v1/leaderboard", get(leaderboard))
                .route(
                    "/v1/leaderboard/me",
                    get(leaderboard_me).post(leaderboard_profile),
                )
        } else {
            routes
        };
        let routes = if self.state.guests_enabled() {
            self.state.guests.worker.get_or_init(|| {
                tokio::spawn(guest::sweep(Arc::clone(&self.state)));
            });
            routes
                .route(
                    "/v1/guest",
                    post(guest::start_guest).delete(guest::close_guest),
                )
                .route("/v1/account/agent", post(agent::register_agent))
                .route("/v1/league/weeks", get(league_weeks::league_weeks))
                .route("/v1/league/weeks/{week}", get(league_weeks::league_week))
                .route("/v1/agents/notes", get(agent::notes).post(agent::post_note))
                .route("/v1/agents/notes/{id}", delete(agent::delete_note))
        } else {
            routes
        };
        let routes = if self.state.guests_enabled() && self.state.config.sessions.is_some() {
            routes
                .route("/v1/guest/browser", post(guest::start_guest_browser))
                .route("/v1/guest/upgrade", post(guest::upgrade_guest))
        } else {
            routes
        };
        let routes = if self.state.config.sessions.is_some() {
            routes
                .route("/v1/session", get(session))
                .route(
                    "/v1/keys",
                    get(keys_list)
                        .post(keys_make)
                        .layer(axum::middleware::map_response(uncached_response)),
                )
                .route("/v1/keys/{id}", delete(key_revoke).patch(key_scopes))
                .route("/v1/keys/{id}/confirm", post(key_confirm))
                .route("/v1/keys/{id}/addresses", delete(key_addresses_clear))
        } else {
            routes
        };
        routes
            .layer(axum::middleware::from_fn_with_state(
                Arc::clone(&self.state),
                record_answer,
            ))
            .layer(axum::middleware::from_fn(no_store))
            .with_state(Arc::clone(&self.state))
    }
}

const UNMATCHED_ROUTE: &str = "unmatched";

#[derive(Clone)]
struct AnswerCode(String);

#[derive(Debug, Default)]
struct AnswerContext {
    account: Mutex<Option<AccountId>>,
}

tokio::task_local! {
    static ANSWER: Arc<AnswerContext>;
}

fn note_account(account: AccountId) {
    let _ = ANSWER.try_with(|ctx| {
        *ctx.account.lock().unwrap_or_else(PoisonError::into_inner) = Some(account);
    });
}

async fn note_signed_in_account(st: &Arc<AppState>, identity: Option<&str>) {
    let Some(identity) = identity else {
        return;
    };
    if let Ok(Some((account, _open))) = st.bounded(STORE, st.keys.account_of(identity)).await {
        note_account(account);
    }
}

async fn record_answer(
    State(st): State<Arc<AppState>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let route = request.extensions().get::<MatchedPath>().map_or_else(
        || UNMATCHED_ROUTE.to_owned(),
        |path| path.as_str().to_owned(),
    );
    let method = request.method().as_str().to_owned();
    let started_ns = crate::otel::unix_nanos();
    let ctx = Arc::new(AnswerContext::default());
    let response = ANSWER.scope(Arc::clone(&ctx), next.run(request)).await;
    let ended_ns = crate::otel::unix_nanos();
    let status = response.status().as_u16();
    let code = response
        .extensions()
        .get::<AnswerCode>()
        .map(|c| c.0.clone());
    let account = ctx
        .account
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .map(|a| format!("{:032x}", a.get()));
    let record = crate::otel::AnswerRecord {
        route,
        method,
        status,
        code,
        account,
        started_ns,
        ended_ns,
    };
    if status >= StatusCode::BAD_REQUEST.as_u16() {
        eprintln!("{}", record.log_line());
    }
    st.answers.record(record);
    response
}

async fn no_store(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let credentialed =
        request.headers().contains_key("fbx-key") || request.headers().contains_key(header::COOKIE);
    let mut response = next.run(request).await;
    if credentialed {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        );
    }
    response
}

fn gate_state(gate: Gate, now: Duration, beat: Duration, lease_until: Duration) -> Serving {
    match gate {
        Gate::Stopped => Serving::Stopped,
        Gate::Outage | Gate::Open if now >= lease_until => Serving::Stopped,
        Gate::Outage => Serving::Paused,
        Gate::Open if now.saturating_sub(beat) > WEDGED => Serving::Paused,
        Gate::Open => Serving::Serving,
    }
}

fn gate_answer(
    gate: Gate,
    now: Duration,
    beat: Duration,
    lease_until: Duration,
) -> Result<(), ApiError> {
    match gate_state(gate, now, beat, lease_until) {
        Serving::Stopped | Serving::Standby | Serving::Recovering => Err(ApiError::stopped()),
        Serving::Paused => Err(Refusal::RecordsUnavailable.into()),
        Serving::Serving | Serving::Resuming => Ok(()),
    }
}

fn gate_of<C: Clock + 'static, F: Feed>(service: &Service<C, F>) -> Gate {
    if service.writer().is_stopped() || !service.writer().lease_valid() {
        Gate::Stopped
    } else if service.outage() {
        Gate::Outage
    } else {
        Gate::Open
    }
}

async fn create_key_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    creation: crate::keys::PendingCreation,
) -> Result<Position, CreationError> {
    service.create_key(creation).await.map_err(|e| {
        if e.is_refused() {
            CreationError::Refused
        } else {
            CreationError::Failed
        }
    })
}

fn read_command<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    account: AccountId,
    read: &Read,
    reply: Replier,
    pending: &mut Vec<PendingAnswer>,
) {
    let rows = pending_for_read(service, account, read);
    let confirmations = if matches!(read, Read::Withdrawals(..)) {
        service.attempt_confirmations()
    } else {
        std::collections::BTreeMap::new()
    };
    pending.push((
        reply,
        read_answer(
            service.writer(),
            account,
            read,
            &rows,
            &confirmations,
            service.trusted_now(),
        ),
        false,
    ));
}

/// How the service loop ended, which [`App::shutdown`] gives (spec 1s section 1).
#[derive(Debug, Clone)]
enum Ended {
    Released,
    ReleaseFailed(String),
    Stopped(String),
}

/// What the service loop publishes to the API: its watches, its cause of a stop, its end, and
/// for tests the turn of each request it takes.
struct Outlets {
    acked: watch::Sender<Option<Position>>,
    unconfirmed: watch::Sender<Option<Position>>,
    book: watch::Sender<Option<BookView>>,
    gate: watch::Sender<Gate>,
    beat: watch::Sender<(Duration, Duration)>,
    resuming: watch::Sender<bool>,
    mono: Mono,
    markets: watch::Sender<Markets>,
    band: watch::Sender<Band>,
    cause: Arc<Mutex<Option<String>>>,
    ended: watch::Sender<Option<Ended>>,
    #[cfg(feature = "test-util")]
    turns: Arc<Mutex<Vec<(u64, u64)>>>,
}

/// The API's ends of the service loop's watches.
struct Watches {
    acknowledged: watch::Receiver<Option<Position>>,
    unconfirmed: watch::Receiver<Option<Position>>,
    book: watch::Receiver<Option<BookView>>,
    gate: watch::Receiver<Gate>,
    markets: watch::Receiver<Markets>,
    band: BandWatch,
    beat: watch::Receiver<(Duration, Duration)>,
    resuming: watch::Receiver<bool>,
    ended: watch::Receiver<Option<Ended>>,
}

/// The public reference price now with the time it is from (plan 1zj section 4.1), the collar
/// in force, the venue's rails (plan 1zp) and the feed's latest quote, fresh or not (plan 1zl
/// E2), as the service loop last published them (each turn, so at most a step old).
type Band = (
    Option<(fbx_core::Price, fbx_journal::UtcMicros)>,
    fbx_core::Collar,
    Venue,
    Option<crate::feed::Quote>,
    Option<fbx_journal::UtcMicros>,
);

/// Whether the journal is mainnet, whether its houses cover the faucet's credits, and its BTC
/// and USDT rails as `/v1/markets` shows them: each with its network, state, minimum and
/// finality, and on a mainnet journal the owner-wallet delay (plan 1zp section 2), and whether
/// its terms close the faucet by listing no asset. Nothing about any account.
type Venue = (bool, bool, Vec<Value>, bool);

fn venue_of<C: Clock + 'static, F: Feed>(service: &Service<C, F>) -> Venue {
    let writer = service.writer();
    let mainnet = writer.mainnet();
    let faucet = !mainnet && writer.faucet_payable();
    let rails = writer
        .custody_rails()
        .iter()
        .filter_map(|rail| {
            let (asset, scale) = rail_asset_scale(rail.asset())?;
            let mut row = json!({
                "asset": rail.asset(),
                "network": rail.network(),
                "state": rail_state_name(writer, &rail.id, asset),
                "minimum": decimal(rail.minimum, scale),
                "finality": finality(rail.network()),
            });
            if mainnet && let Value::Object(map) = &mut row {
                map.insert(
                    "owner_wallet_delay_hours".to_owned(),
                    json!(fbx_server::OWNER_WALLET_DELAY_MICROS / MICROS_PER_HOUR),
                );
            }
            Some(row)
        })
        .collect();
    (mainnet, faucet, rails, writer.faucet_closed())
}

const MICROS_PER_HOUR: u64 = 3_600_000_000;

const fn rail_asset_scale(asset: &str) -> Option<(Asset, usize)> {
    match asset.as_bytes() {
        b"BTC" => Some((Asset::Btc, 8)),
        b"USDT" => Some((Asset::Usdt, 6)),
        _ => None,
    }
}

/// The rail's strictest state: `paused` (a journaled pause, or the asset's reconciliation
/// pause), then `closing`, then `funding_stop`, else `open` (spec 1m section 5).
fn rail_state_name(writer: &Writer, rail: &str, asset: Asset) -> &'static str {
    let state = writer.rail_state(rail);
    if !state.paused.is_empty() || writer.paused(asset) {
        "paused"
    } else if state.closing {
        "closing"
    } else if state.funding_stop {
        "funding_stop"
    } else {
        "open"
    }
}

/// When a deposit on the network is final: 6 confirmations on Bitcoin (fbx-custody spec 3a-1),
/// the finalized block on Ethereum (spec 1m section 4); `null` elsewhere.
fn finality(network: &str) -> Value {
    if network == "bitcoin" || network.starts_with("bitcoin-") {
        json!({"confirmations": 6})
    } else if network == "ethereum" || network.starts_with("ethereum-") {
        json!({"finalized": true})
    } else {
        Value::Null
    }
}

/// What the loop publishes after each turn beside the service: whether the writer is behind
/// (`resuming`) and the price band with the venue's rails (`/v1/markets`).
fn publish_turn<C: Clock + 'static, F: Feed>(service: &Service<C, F>, out: &Outlets) {
    out.resuming.send_if_modified(|was| {
        let now = service.behind();
        let changed = *was != now;
        *was = now;
        changed
    });
    let band = band_of(service);
    out.band.send_if_modified(|b| {
        let changed = *b != band;
        *b = band;
        changed
    });
    let unconfirmed = service.writer().confirmed().1;
    out.unconfirmed.send_if_modified(|u| {
        let changed = *u != unconfirmed;
        *u = unconfirmed;
        changed
    });
    let book = service.writer().public_book();
    out.book.send_if_modified(|b| {
        let changed = *b != book;
        *b = book;
        changed
    });
}

fn band_of<C: Clock + 'static, F: Feed>(service: &Service<C, F>) -> Band {
    (
        service.public_reference_at(),
        service.writer().engine().config().collar,
        venue_of(service),
        service.outside_quote(),
        service.next_seal(),
    )
}

impl Outlets {
    fn new<C: Clock + 'static, F: Feed>(service: &Service<C, F>, mono: &Mono) -> (Self, Watches) {
        let (acked, acknowledged) =
            watch::channel(service.writer().acknowledged().map(|c| c.position));
        let (unconfirmed, unconfirmed_rx) = watch::channel(service.writer().confirmed().1);
        let (book, book_rx) = watch::channel(service.writer().public_book());
        let (gate, gate_rx) = watch::channel(gate_of(service));
        let (markets, markets_rx) = watch::channel(service.writer().markets());
        let (band, band_rx) = watch::channel(band_of(service));
        let (beat, beat_rx) = watch::channel((
            mono(),
            mono().saturating_add(service.writer().lease_remaining()),
        ));
        let (ended, ended_rx) = watch::channel(None);
        let (resuming, resuming_rx) = watch::channel(service.behind());
        let out = Self {
            acked,
            unconfirmed,
            book,
            gate,
            beat,
            resuming,
            mono: Arc::clone(mono),
            markets,
            band,
            cause: Arc::new(Mutex::new(None)),
            ended,
            #[cfg(feature = "test-util")]
            turns: Arc::new(Mutex::new(Vec::new())),
        };
        let watches = Watches {
            acknowledged,
            unconfirmed: unconfirmed_rx,
            book: book_rx,
            gate: gate_rx,
            markets: markets_rx,
            band: BandWatch {
                rx: band_rx,
                wall: service.wall(),
            },
            beat: beat_rx,
            resuming: resuming_rx,
            ended: ended_rx,
        };
        (out, watches)
    }
}

fn cause_text(cause: &Mutex<Option<String>>) -> String {
    cause
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .unwrap_or_else(|| "its lease lapsed or the service task ended".to_owned())
}

enum Walked {
    Stopped(String),
    Failed(String),
}

fn until_next_walk(now: fbx_journal::UtcMicros) -> Duration {
    let every = u64::try_from(fbx_budget::ARCHIVE_WALK_EVERY.as_micros()).unwrap_or(u64::MAX);
    let next = now
        .get()
        .checked_div(every)
        .and_then(|hours| hours.checked_add(1))
        .and_then(|hours| hours.checked_mul(every))
        .unwrap_or(u64::MAX);
    Duration::from_micros(next.saturating_sub(now.get()))
}

async fn walk_once<C: Clock>(
    commands: &mpsc::Sender<Command>,
    journal_url: &str,
    store: &SegmentStore,
    clock: &C,
    mut from: Option<fbx_journal::Checkpoint>,
    complete_prefix: bool,
) -> Result<(u64, u64, Option<fbx_journal::Checkpoint>), Walked> {
    let ended = |_e| Walked::Stopped("the service loop has ended".to_owned());
    let failed = |e: fbx_io::IoError| Walked::Failed(e.to_string());
    let reader = fbx_io::ArchiveReader::connect(journal_url)
        .await
        .map_err(failed)?;
    let (reply, answer) = oneshot::channel();
    commands
        .send(Command::WalkUpto { reply })
        .await
        .map_err(|_e| Walked::Stopped("the service loop has ended".to_owned()))?;
    let upto = answer.await.map_err(ended)?.map_err(Walked::Stopped)?;
    let cached = reader
        .walk_mark()
        .await
        .map_err(failed)?
        .through
        .map_or(0, |mark| mark.position.seq());
    let (mut checked, mut expired) = (0_u64, 0_u64);
    loop {
        let (now, health) = clock.reading();
        if health.is_fault() {
            return Err(Walked::Failed(
                "the clock is not trusted, so no expiry can be judged".to_owned(),
            ));
        }
        let page = fbx_io::Archiver::walk_page(&reader, store, from, upto, now)
            .await
            .map_err(failed)?;
        checked = checked.saturating_add(page.checked);
        expired = expired.saturating_add(page.expired);
        let breached = page.breach.is_some();
        let done = page.done;
        let through = page.through;
        if through != from || breached {
            let record = breached || through.is_some_and(|mark| mark.position.seq() > cached);
            let (reply, answer) = oneshot::channel();
            commands
                .send(Command::NoteWalk {
                    page,
                    record,
                    reply,
                })
                .await
                .map_err(|_e| Walked::Stopped("the service loop has ended".to_owned()))?;
            answer.await.map_err(ended)??;
        }
        if done {
            if through != upto {
                return Err(Walked::Failed(
                    "the audit did not reach the acknowledged head".to_owned(),
                ));
            }
            if let Some(mark) = through.filter(|_| complete_prefix && expired == 0) {
                let (at, health) = clock.reading();
                if health.is_fault() {
                    return Err(Walked::Failed(
                        "the checkpoint time is untrusted".to_owned(),
                    ));
                }
                let key = reader
                    .segment_ending_at(mark.position)
                    .await
                    .map_err(failed)?;
                Box::pin(store.publish_audit_checkpoint(mark, key, at))
                    .await
                    .map_err(failed)?;
            }
            return Ok((checked, expired, through));
        }
        from = through;
    }
}

enum Woke {
    Stop,
    Wake,
    Command(Box<Command>),
}

/// The service loop (spec 1s section 3). Each turn yields to the runtime, then reads the stop
/// signal, then steps if the clock's wake is due and the loop has not stopped, then takes at
/// most `REQUESTS_PER_TURN` queued commands, then publishes; a turn that did neither waits for
/// the stop, the wake or a command, in that order.
async fn run<C: Clock + 'static, F: Feed>(
    mut service: Service<C, F>,
    clock: C,
    mut rx: mpsc::Receiver<Command>,
    mut stop: watch::Receiver<bool>,
    out: Outlets,
    recovered: watch::Receiver<bool>,
) {
    let mut pending: Vec<PendingAnswer> = Vec::new();
    let mut stopped = false;
    let mut next_wake = clock.monotonic();
    #[cfg(feature = "test-util")]
    let mut replies_paused = false;
    let (mut turn, mut steps) = (0_u64, 0_u64);
    loop {
        tokio::task::consume_budget().await;
        if *stop.borrow() {
            break;
        }
        turn = turn.saturating_add(1);
        let mut busy = false;
        if !stopped && clock.monotonic() >= next_wake {
            busy = true;
            let open = *recovered.borrow();
            if let Err(e) = service.step_with_recovery_gate(open).await {
                *out.cause.lock().unwrap_or_else(PoisonError::into_inner) = Some(e.to_string());
                stopped = true;
            }
            steps = steps.saturating_add(1);
            next_wake = clock.monotonic().saturating_add(TICK);
            if *stop.borrow() {
                break;
            }
        }
        let mut commands = Vec::new();
        while commands.len() < REQUESTS_PER_TURN {
            match rx.try_recv() {
                Ok(command) => commands.push(command),
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => return,
            }
        }
        if !busy && commands.is_empty() {
            let woke = tokio::select! {
                biased;
                Ok(_) = stop.wait_for(|s| *s) => Woke::Stop,
                () = clock.wake_at(next_wake), if !stopped => Woke::Wake,
                command = rx.recv() => match command {
                    Some(command) => Woke::Command(Box::new(command)),
                    None => return,
                },
            };
            match woke {
                Woke::Stop | Woke::Wake => continue,
                Woke::Command(command) => commands.push(*command),
            }
        }
        for command in commands {
            #[cfg(feature = "test-util")]
            out.turns
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((turn, steps));
            dispatch(
                &mut service,
                command,
                stopped,
                &mut pending,
                &out.cause,
                #[cfg(feature = "test-util")]
                &mut replies_paused,
            )
            .await;
        }
        publish_service(&service, &out.mono, &out.beat, &out.markets);
        publish_turn(&service, &out);
        stopped = stopped || service.writer().is_stopped();
        if stopped {
            fail_and_gate(&mut pending, &out.gate, true);
            continue;
        }
        out.acked
            .send_replace(service.writer().acknowledged().map(|c| c.position));
        if service.outage() {
            fail_and_gate(&mut pending, &out.gate, false);
            continue;
        }
        if !service.writer().lease_valid() {
            out.gate.send_replace(Gate::Stopped);
            continue;
        }
        out.gate.send_replace(Gate::Open);
        #[cfg(feature = "test-util")]
        if replies_paused {
            continue;
        }
        pending = release_ready(&mut service, pending);
    }
    finish(service, rx, pending, stopped, out).await;
}

/// The loop's last act on a stop signal (spec 1s section 1, item 4): no command is taken after
/// it, every answer still waiting and every queued command is answered stopped, and the lease is
/// given back only while the loop is running.
async fn finish<C: Clock + 'static, F: Feed>(
    service: Service<C, F>,
    mut rx: mpsc::Receiver<Command>,
    mut pending: Vec<PendingAnswer>,
    stopped: bool,
    out: Outlets,
) {
    rx.close();
    fail_pending(&mut pending, true);
    while let Ok(command) = rx.try_recv() {
        command.reply(Err(Fail::Stopped));
    }
    let lapsed = *out.gate.borrow() == Gate::Stopped;
    out.gate.send_replace(Gate::Stopped);
    let ended = if stopped || service.writer().is_stopped() || lapsed {
        Ended::Stopped(cause_text(&out.cause))
    } else {
        match service.release().await {
            Ok(()) => Ended::Released,
            Err(e) => Ended::ReleaseFailed(e.to_string()),
        }
    };
    out.ended.send_replace(Some(ended));
}

#[expect(clippy::too_many_lines, reason = "one arm for each command")]
async fn dispatch<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    command: Command,
    stopped: bool,
    pending: &mut Vec<PendingAnswer>,
    cause: &Arc<Mutex<Option<String>>>,
    #[cfg(feature = "test-util")] replies_paused: &mut bool,
) {
    match command {
        _ if stopped => command.reply(Err(Fail::Stopped)),
        #[cfg(feature = "test-util")]
        Command::PauseRepliesForTest { paused, reply } => {
            *replies_paused = paused;
            let _ = reply.send(());
        }
        #[cfg(feature = "test-util")]
        Command::ReplaceWriterForTest { writer, reply } => {
            service.replace_writer_for_test(*writer);
            let _ = reply.send(());
        }
        #[cfg(feature = "test-util")]
        command
        @ (Command::CustodyAddressPaused { .. } | Command::AddressRequestsPaused { .. }) => {
            paused_for_test(service, command).await;
        }
        Command::CustodyLease { holder, reply } => {
            let _ = reply.send(custody_lease_answer(service, holder).await);
        }
        Command::CustodyAddressAnswer {
            holder,
            token,
            account,
            rail,
            address,
            reply,
        } => {
            let _ = reply.send(
                custody_address_answer(service, holder, token, account, &rail, address).await,
            );
        }
        Command::CustodyAddress {
            holder,
            token,
            account,
            rail,
            address,
            reply,
        } => {
            let _ = reply.send(
                service
                    .custody_address(holder, token, account, &rail, address)
                    .await,
            );
        }
        Command::CustodyCreditAnswer {
            holder,
            token,
            rail,
            identity,
            block,
            origin,
            reply,
        } => {
            let _ = reply.send(
                custody_credit_answer(service, holder, token, &rail, identity, block, origin).await,
            );
        }
        Command::CustodyRemovedAnswer {
            holder,
            token,
            identity,
            occurrence,
            reply,
        } => {
            let _ = reply
                .send(custody_removed_answer(service, holder, token, identity, occurrence).await);
        }
        Command::CustodyPreparedAnswer {
            holder,
            token,
            event,
            reply,
        } => {
            let _ = reply.send(custody_prepared_answer(service, holder, token, event).await);
        }
        Command::CustodyBroadcastAnswer {
            holder,
            token,
            id,
            attempt,
            result,
            reason,
            reply,
        } => {
            let _ = reply.send(
                custody_broadcast_answer(service, holder, token, id, attempt, result, reason).await,
            );
        }
        Command::CustodySentAnswer {
            holder,
            token,
            id,
            attempt,
            txid,
            reply,
        } => {
            let _ =
                reply.send(custody_sent_answer(service, holder, token, id, attempt, txid).await);
        }
        Command::CustodyCompletedAnswer {
            holder,
            token,
            id,
            landing,
            reply,
        } => {
            let _ = reply.send(custody_completed_answer(service, holder, token, id, landing).await);
        }
        Command::CustodyReopenedAnswer {
            holder,
            token,
            id,
            attempt,
            occurrence,
            reply,
        } => {
            let _ = reply.send(
                custody_reopened_answer(service, holder, token, id, attempt, occurrence).await,
            );
        }
        Command::CustodyPaidTwiceAnswer {
            holder,
            token,
            id,
            landing,
            amount,
            reply,
        } => {
            let _ = reply
                .send(custody_paid_twice_answer(service, holder, token, id, landing, amount).await);
        }
        Command::CustodyPaidTwiceReversedAnswer {
            holder,
            token,
            id,
            attempt,
            occurrence,
            reply,
        } => {
            let _ = reply.send(
                custody_paid_twice_reversed_answer(service, holder, token, id, attempt, occurrence)
                    .await,
            );
        }
        Command::CustodyFailedAnswer {
            holder,
            token,
            id,
            proof,
            network_fee,
            reply,
        } => {
            let _ = reply
                .send(custody_failed_answer(service, holder, token, id, proof, network_fee).await);
        }
        Command::CustodyFailureReversedAnswer {
            holder,
            token,
            id,
            occurrence,
            reply,
        } => {
            let _ = reply.send(
                custody_failure_reversed_answer(service, holder, token, id, occurrence).await,
            );
        }
        Command::CustodyCursorAnswer {
            holder,
            token,
            rail,
            feed,
            position,
            reply,
        } => {
            let _ = reply
                .send(custody_cursor_answer(service, holder, token, &rail, feed, position).await);
        }
        Command::CustodyCutAnswer {
            holder,
            token,
            asset,
            reply,
        } => {
            let _ = reply.send(custody_cut_answer(service, holder, token, asset).await);
        }
        Command::CustodyReconcileAnswer {
            holder,
            token,
            asset,
            cut,
            reading,
            reply,
        } => {
            let _ = reply
                .send(custody_reconcile_answer(service, holder, token, asset, cut, reading).await);
        }
        command @ (Command::Watch { .. }
        | Command::Withdrawals { .. }
        | Command::Cursors { .. }
        | Command::Journal { .. }
        | Command::ReferencePrice { .. }
        | Command::RailState { .. }
        | Command::LimitsUsage { .. }
        | Command::CustodyRailPauseAnswer { .. }
        | Command::CustodyFundingStopAnswer { .. }
        | Command::CustodyAuthorizeAnswer { .. }) => custody_command(service, command).await,
        Command::CustodyPendingAnswer {
            holder,
            token,
            rail,
            deposits,
            attempts,
            reply,
        } => {
            let _ = reply.send(
                custody_pending_answer(service, holder, token, &rail, deposits, attempts).await,
            );
        }
        Command::OperatorHouseAddressAnswer {
            rail,
            address,
            reply,
        } => {
            let _ = reply.send(operator_house_address(service, &rail, address).await);
        }
        Command::OperatorSuspenseCreditAnswer {
            identity,
            occurrence,
            account,
            operator,
            evidence,
            reply,
        } => {
            let _ = reply.send(
                operator_suspense_credit(
                    service, identity, occurrence, account, operator, evidence,
                )
                .await,
            );
        }
        Command::OperatorHouseAdjustAnswer { event, reply } => {
            let _ = reply.send(operator_house_adjust(service, event).await);
        }
        Command::OperatorLimitsChangeAnswer { event, reply } => {
            let _ = reply.send(operator_limits_change(service, event).await);
        }
        Command::OperatorPilotRecordAnswer { event, reply } => {
            let _ = reply.send(operator_pilot_record(service, event).await);
        }
        Command::OperatorIdentity { reply } => {
            let _ = reply.send(service.operator_identity().await);
        }
        Command::PendingDepositAnswers { reply } => {
            let _ = reply.send(
                pending
                    .iter()
                    .filter(|(_, answer, _)| answer.deposit.is_some())
                    .count(),
            );
        }
        Command::AddressRequests { rail, reply } => {
            let _ = reply.send(address_requests(service, &rail));
        }
        Command::CustodyZrAnswer {
            holder,
            token,
            call,
            reply,
        } => {
            let _ = reply.send(custody_zr_answer(service, holder, token, call).await);
        }
        Command::JournalHead { reply } => {
            let _ = reply.send(service.writer().head());
        }
        Command::ConfigurePrimary { reply } => {
            service.configure_primary();
            let _ = reply.send(());
        }
        Command::ConfigureBackup { bucket, reply } => {
            service.configure_backup(bucket);
            let _ = reply.send(());
        }
        Command::VerifiedRun {
            position,
            hash,
            reply,
        } => {
            let _ = reply.send(Ok(service.verified_run(position, hash)));
        }
        Command::PublishVerifiedRun {
            position,
            hash,
            reply,
        } => {
            let _ = reply.send(service.publish_verified_run(position, hash));
        }
        Command::VerifiedRunPosition { reply } => {
            let _ = reply.send(service.verified_run_position());
        }
        Command::WalkUpto { reply } => {
            let _ = reply.send(Ok(service.writer().acknowledged()));
        }
        Command::NoteWalk {
            page,
            record,
            reply,
        } => {
            let result = if record {
                service.note_walk(&page).await
            } else {
                service.note_cached_walk(&page)
            };
            let noted = result.map_err(|e| {
                let why = e.to_string();
                if service.writer().is_stopped() {
                    *cause.lock().unwrap_or_else(PoisonError::into_inner) = Some(why.clone());
                    Walked::Stopped(why)
                } else {
                    Walked::Failed(format!("the writer could not record the page: {why}"))
                }
            });
            let _ = reply.send(noted);
        }
        Command::SegmentDefinitions {
            generation,
            after,
            through,
            limit,
            reply,
        } => {
            let _ = reply.send(
                service
                    .segment_definitions(generation, after, through, limit)
                    .await,
            );
        }
        Command::ChangeScopes { change, reply } => {
            let _ = reply.send(
                service
                    .change_key_scopes(change)
                    .await
                    .map_err(|e| e.to_string()),
            );
        }
        Command::RevokeKey { account, id, reply } => {
            let _ = reply.send(
                service
                    .revoke_key(account, id)
                    .await
                    .map_err(|e| e.to_string()),
            );
        }
        Command::CreateKey { creation, reply } => {
            let _ = reply.send(create_key_answer(service, creation).await);
        }
        Command::CancelWithdrawal { account, id, reply } => cancel_withdrawal_result(
            pending,
            reply,
            service.cancel_withdrawal(account, id).await,
            service.writer().head(),
            id,
        ),
        Command::Withdrawal {
            account,
            rail,
            to,
            amount,
            client_id,
            reply,
        } => withdrawal_result(
            pending,
            reply,
            service
                .withdrawal(account, &rail, to, amount, client_id)
                .await,
            service.writer().head(),
        ),
        Command::Write { request, reply } => {
            queued_write(service, request, reply, pending, cause, None).await;
        }
        Command::GuestPlace { request, reply } => {
            queued_write(
                service,
                request,
                reply,
                pending,
                cause,
                Some(fbx_budget::GUEST_OPEN_ORDERS),
            )
            .await;
        }
        Command::Read { reply, .. } if service.outage() => refuse_outage_read(reply),
        Command::Read {
            account,
            read: Read::DepositAddress(rail),
            reply,
        } => {
            let status = if service.request_address(account, &rail).is_ok() {
                StatusCode::OK
            } else {
                StatusCode::BAD_REQUEST
            };
            let deposit = (status == StatusCode::OK).then_some((account, rail));
            let body = if status == StatusCode::OK {
                json!({"state": "pending", "account": format!("{:032x}", account.get())})
            } else {
                json!({"code": "rail"})
            };
            pending.push((
                reply,
                Answer {
                    status,
                    body,
                    watermark: service.writer().head(),
                    deposit,
                    unavailable: None,
                },
                false,
            ));
        }
        Command::Read {
            account,
            read,
            reply,
        } => read_command(service, account, &read, reply, pending),
    }
}

async fn custody_lease_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
) -> Result<i64, crate::CustodyError> {
    if service.outage() {
        Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ))
    } else {
        service.custody_lease(holder).await
    }
}

async fn custody_address_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    account: AccountId,
    rail: &str,
    address: String,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let position = service
        .custody_address(holder, token, account, rail, address)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

/// The accounts waiting for a deposit address on a rail, and in a pilot-rules journal the index
/// the next seat address takes: `Some(None)` on a Bitcoin rail (plan 1zr section 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressRequests {
    /// The queued accounts, by id.
    pub accounts: Vec<AccountId>,
    /// The next seat index in a pilot-rules journal; `None` in any other journal.
    pub index: Option<Option<u64>>,
}

fn address_requests<C: Clock + 'static, F: Feed>(
    service: &Service<C, F>,
    rail: &str,
) -> Result<AddressRequests, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ))
    } else {
        service.journal_rail(rail)?;
        Ok(AddressRequests {
            accounts: service.writer().address_requests(rail),
            index: service.writer().next_seat_index(rail),
        })
    }
}

async fn custody_zr_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    call: crate::service::ZrCall,
) -> Result<crate::internal_protocol::WriteAnswer<Option<u64>>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let (position, occurrence) = service.custody_zr(holder, token, call).await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        occurrence,
    ))
}

async fn custody_credit_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    rail: &str,
    identity: Identity,
    block: Block,
    origin: Option<Vec<Option<String>>>,
) -> Result<
    crate::internal_protocol::WriteAnswer<crate::internal_protocol::DispositionAnswer>,
    crate::CustodyError,
> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let (position, view) = service
        .custody_credit(holder, token, rail, identity, block, origin)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        crate::internal_protocol::DispositionAnswer::new(&view),
    ))
}

async fn custody_removed_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    identity: Identity,
    occurrence: u64,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let position = service
        .custody_removed(holder, token, identity, occurrence)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

async fn custody_prepared_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    event: CustodyEvent,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let position = service.custody_prepared(holder, token, event).await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

async fn custody_broadcast_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    id: u64,
    attempt: u64,
    result: BroadcastResult,
    reason: Option<String>,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let position = service
        .custody_broadcast(holder, token, id, attempt, result, reason)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

async fn custody_sent_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    id: u64,
    attempt: u64,
    txid: [u8; 32],
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let position = service
        .custody_sent(holder, token, id, attempt, txid)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

async fn custody_completed_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    id: u64,
    landing: fbx_server::Landing,
) -> Result<
    crate::internal_protocol::WriteAnswer<crate::internal_protocol::OccurrenceAnswer>,
    crate::CustodyError,
> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let (position, occurrence) = service
        .custody_completed(holder, token, id, landing)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        crate::internal_protocol::OccurrenceAnswer { occurrence },
    ))
}

async fn custody_reopened_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    id: u64,
    attempt: u64,
    occurrence: u64,
) -> Result<
    crate::internal_protocol::WriteAnswer<crate::internal_protocol::RecordsAnswer>,
    crate::CustodyError,
> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let (position, records) = service
        .custody_reopened(holder, token, id, attempt, occurrence)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        crate::internal_protocol::RecordsAnswer { records },
    ))
}

async fn custody_paid_twice_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    id: u64,
    landing: fbx_server::Landing,
    amount: u128,
) -> Result<
    crate::internal_protocol::WriteAnswer<crate::internal_protocol::OccurrenceAnswer>,
    crate::CustodyError,
> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let (position, occurrence) = service
        .custody_paid_twice(holder, token, id, landing, amount)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        crate::internal_protocol::OccurrenceAnswer { occurrence },
    ))
}

async fn custody_paid_twice_reversed_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    id: u64,
    attempt: u64,
    occurrence: u64,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let position = service
        .custody_paid_twice_reversed(holder, token, id, attempt, occurrence)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

async fn custody_failed_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    id: u64,
    proof: Vec<fbx_journal::ProofAttempt>,
    network_fee: u128,
) -> Result<
    crate::internal_protocol::WriteAnswer<crate::internal_protocol::OccurrenceAnswer>,
    crate::CustodyError,
> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let (position, occurrence) = service
        .custody_failed(holder, token, id, proof, network_fee)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        crate::internal_protocol::OccurrenceAnswer { occurrence },
    ))
}

async fn custody_failure_reversed_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    id: u64,
    occurrence: u64,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let position = service
        .custody_failure_reversed(holder, token, id, occurrence)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

async fn custody_cursor_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    rail: &str,
    feed: fbx_journal::Feed,
    position: Block,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let written = service
        .custody_cursor(holder, token, rail, feed, position)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        written,
        before != head,
        head,
        (),
    ))
}

async fn custody_cut_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    asset: fbx_journal::Asset,
) -> Result<fbx_server::Cut, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    service.custody_cut(holder, token, asset).await
}

async fn custody_reconcile_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    asset: fbx_journal::Asset,
    cut: Position,
    reading: fbx_server::ChainReading,
) -> Result<
    crate::internal_protocol::WriteAnswer<crate::internal_protocol::DifferenceAnswer>,
    crate::CustodyError,
> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let (position, difference, time) = service
        .custody_reconcile(holder, token, asset, cut, reading)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        crate::internal_protocol::DifferenceAnswer { difference, time },
    ))
}

fn watch<C: Clock + 'static, F: Feed>(
    service: &Service<C, F>,
    rail: &str,
) -> Result<fbx_server::Watch, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ))
    } else {
        service.journal_rail(rail)?;
        Ok(service.writer().watch(rail))
    }
}

fn withdrawals<C: Clock + 'static, F: Feed>(
    service: &Service<C, F>,
    rail: &str,
) -> Result<Vec<fbx_server::WithdrawalView>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ))
    } else {
        service.journal_rail(rail)?;
        Ok(service.writer().withdrawals(rail))
    }
}

fn cursors<C: Clock + 'static, F: Feed>(
    service: &Service<C, F>,
    rail: &str,
) -> Result<Vec<(fbx_journal::Feed, Block)>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ))
    } else {
        service.journal_rail(rail)?;
        Ok(service.writer().cursors(rail))
    }
}

fn records_open<C: Clock + 'static, F: Feed>(
    service: &Service<C, F>,
) -> Result<(), crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ))
    } else {
        Ok(())
    }
}

async fn custody_command<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    command: Command,
) {
    match command {
        Command::Watch { rail, reply } => {
            let _ = reply.send(watch(service, &rail));
        }
        Command::Withdrawals { rail, reply } => {
            let _ = reply.send(withdrawals(service, &rail));
        }
        Command::Cursors { rail, reply } => {
            let _ = reply.send(cursors(service, &rail));
        }
        Command::Journal { reply } => {
            let _ = reply.send(journal(service).await);
        }
        Command::ReferencePrice { asset, reply } => {
            let _ = reply.send(reference_price(service, asset));
        }
        Command::RailState { rail, reply } => {
            let _ = reply.send(rail_state(service, &rail));
        }
        Command::LimitsUsage {
            asset,
            account,
            reply,
        } => {
            let _ = reply.send(limits_usage(service, account, asset));
        }
        Command::CustodyRailPauseAnswer {
            holder,
            token,
            rail,
            cause,
            reply,
        } => {
            let _ =
                reply.send(custody_rail_pause_answer(service, holder, token, &rail, &cause).await);
        }
        Command::CustodyFundingStopAnswer {
            holder,
            token,
            rail,
            on,
            reply,
        } => {
            let _ =
                reply.send(custody_funding_stop_answer(service, holder, token, &rail, on).await);
        }
        Command::CustodyAuthorizeAnswer { request, reply } => {
            let _ = reply.send(custody_authorize_answer(service, *request).await);
        }
        other => other.reply(Err(Fail::Stopped)),
    }
}

async fn journal<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
) -> Result<serde_json::Value, crate::CustodyError> {
    records_open(service)?;
    let launch = service.launch_hash().await?;
    let writer = service.writer();
    crate::internal_protocol::journal_answer(
        launch,
        writer.mainnet(),
        &writer.custody_rails(),
        writer.custody_terms(),
    )
    .map_err(|e| crate::CustodyError::Failed(e.to_string()))
}

fn reference_price<C: Clock + 'static, F: Feed>(
    service: &Service<C, F>,
    asset: fbx_journal::Asset,
) -> Result<Option<(fbx_core::Price, Duration)>, crate::CustodyError> {
    records_open(service)?;
    Ok(match asset {
        fbx_journal::Asset::Btc => service.custody_price(),
        fbx_journal::Asset::Eth | fbx_journal::Asset::Trx | fbx_journal::Asset::Usdt => None,
    })
}

fn rail_state<C: Clock + 'static, F: Feed>(
    service: &Service<C, F>,
    rail: &str,
) -> Result<fbx_server::RailState, crate::CustodyError> {
    records_open(service)?;
    service.journal_rail(rail)?;
    Ok(service.writer().rail_state(rail))
}

fn limits_usage<C: Clock + 'static, F: Feed>(
    service: &Service<C, F>,
    account: AccountId,
    asset: fbx_journal::Asset,
) -> Result<LimitsUsageReply, crate::CustodyError> {
    records_open(service)?;
    let position = service.writer().head();
    let now = service
        .trusted_now()
        .ok_or_else(|| crate::CustodyError::Failed("the clock is not trusted".to_owned()))?;
    let day = fbx_server::utc_day(now);
    Ok((
        position,
        day,
        service.writer().limits_usage(account, asset, day),
    ))
}

async fn custody_rail_pause_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    rail: &str,
    cause: &str,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    records_open(service)?;
    let before = service.writer().head();
    let position = service
        .custody_rail_pause(holder, token, rail, cause)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

async fn custody_funding_stop_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    rail: &str,
    on: bool,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    records_open(service)?;
    let before = service.writer().head();
    let position = service
        .custody_funding_stop(holder, token, rail, on)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

async fn custody_authorize_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    request: crate::internal_protocol::Authorize,
) -> Result<
    crate::internal_protocol::WriteAnswer<crate::internal_protocol::FenceAnswer>,
    crate::CustodyError,
> {
    records_open(service)?;
    let before = service.writer().head();
    let (position, fence) = service.custody_authorize(request).await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        crate::internal_protocol::FenceAnswer { fence },
    ))
}

async fn custody_pending_answer<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    holder: u128,
    token: i64,
    rail: &str,
    deposits: Vec<crate::service::PendingDeposit>,
    attempts: Vec<crate::service::PendingAttempt>,
) -> Result<(), crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    service
        .custody_pending(holder, token, rail, deposits, attempts)
        .await
}

async fn operator_house_address<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    rail: &str,
    address: String,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let position = service.house_address(rail, address).await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

async fn operator_suspense_credit<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    identity: Identity,
    occurrence: u64,
    account: AccountId,
    operator: OperatorKey,
    evidence: String,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let position = service
        .suspense_credit(identity, occurrence, account, operator, evidence)
        .await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

async fn operator_house_adjust<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    event: CustodyEvent,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let position = service.house_adjust(event).await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

async fn operator_limits_change<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    event: CustodyEvent,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let position = service.limits_change(event).await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

async fn operator_pilot_record<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    event: CustodyEvent,
) -> Result<crate::internal_protocol::WriteAnswer<()>, crate::CustodyError> {
    if service.outage() || !service.writer().lease_valid() {
        return Err(crate::CustodyError::Failed(
            "records unavailable".to_owned(),
        ));
    }
    let before = service.writer().head();
    let position = service.pilot_record(event).await?;
    let head = service.writer().head();
    Ok(crate::internal_protocol::WriteAnswer::new(
        position,
        before != head,
        head,
        (),
    ))
}

async fn queued_write<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    request: Request,
    reply: Replier,
    pending: &mut Vec<PendingAnswer>,
    cause: &Arc<Mutex<Option<String>>>,
    open_cap: Option<usize>,
) {
    match service.handle_with_open_cap(request, open_cap).await {
        Ok(handled) => pending.push((reply, write_answer(&handled), true)),
        Err(refusal) => {
            if service.writer().is_stopped() {
                *cause.lock().unwrap_or_else(PoisonError::into_inner) = Some(match &refusal {
                    Refusal::Failed(why) => why.clone(),
                    other => format!("{other:?}"),
                });
            }
            let _ = reply.send(Err(Fail::Refused(refusal)));
        }
    }
}

#[cfg(feature = "test-util")]
async fn paused_for_test<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    command: Command,
) {
    if let Command::AddressRequestsPaused {
        rail,
        held,
        resume,
        reply,
    } = command
    {
        let _ = held.send(());
        let _ = resume.await;
        let _ = reply.send(address_requests(service, &rail).map(|requests| requests.accounts));
    } else {
        paused_custody_address(service, command).await;
    }
}

#[cfg(feature = "test-util")]
async fn paused_custody_address<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    command: Command,
) {
    if let Command::CustodyAddressPaused {
        holder,
        token,
        account,
        rail,
        address,
        checked,
        resume,
        reply,
    } = command
    {
        let result = match service.check_custody(holder, token) {
            Ok(()) => {
                let _ = checked.send(());
                if resume.await.is_ok() {
                    service
                        .custody_address_checked(account, &rail, address)
                        .await
                } else {
                    Err(crate::CustodyError::Failed("pause cancelled".to_owned()))
                }
            }
            Err(error) => Err(error),
        };
        let _ = reply.send(result);
    }
}

fn withdrawal_result(
    pending: &mut Vec<PendingAnswer>,
    reply: Replier,
    result: Result<(Position, Position, bool), Refusal>,
    head: Position,
) {
    match result {
        Ok((id, watermark, new)) => pending.push((
            reply,
            Answer {
                status: if new {
                    StatusCode::CREATED
                } else {
                    StatusCode::OK
                },
                body: json!({"id": id.seq()}),
                watermark,
                deposit: None,
                unavailable: None,
            },
            true,
        )),
        Err(Refusal::Typed(reason)) => {
            let error = ApiError::from(Refusal::Typed(reason));
            pending.push((
                reply,
                Answer {
                    status: error.status,
                    body: json!({"code": error.code, "message": error.message}),
                    watermark: head,
                    deposit: None,
                    unavailable: error.unavailable,
                },
                false,
            ));
        }
        Err(refusal) => {
            let _ = reply.send(Err(Fail::Refused(refusal)));
        }
    }
}

fn cancel_withdrawal_result(
    pending: &mut Vec<PendingAnswer>,
    reply: Replier,
    result: Result<(Position, Position, bool), Refusal>,
    head: Position,
    id: u64,
) {
    match result {
        Ok((_, watermark, _)) => pending.push((
            reply,
            Answer {
                status: StatusCode::OK,
                body: json!({"id": id, "state": "cancelled"}),
                watermark,
                deposit: None,
                unavailable: None,
            },
            true,
        )),
        Err(refusal) => withdrawal_result(pending, reply, Err(refusal), head),
    }
}

fn publish_service<C: Clock + 'static, F: Feed>(
    service: &Service<C, F>,
    mono: &Mono,
    beat: &watch::Sender<(Duration, Duration)>,
    markets: &watch::Sender<Markets>,
) {
    let now = mono();
    beat.send_replace((now, now.saturating_add(service.writer().lease_remaining())));
    let latest = service.writer().markets();
    markets.send_if_modified(|m| {
        let changed = *m != latest;
        *m = latest;
        changed
    });
}

fn fail_pending(pending: &mut Vec<PendingAnswer>, stopped: bool) {
    for (reply, _, wrote) in pending.drain(..) {
        let failure = if stopped {
            Fail::Stopped
        } else if wrote {
            Fail::Pending
        } else {
            Fail::Refused(Refusal::RecordsUnavailable)
        };
        let _ = reply.send(Err(failure));
    }
}

fn fail_and_gate(pending: &mut Vec<PendingAnswer>, gate: &watch::Sender<Gate>, stopped: bool) {
    fail_pending(pending, stopped);
    gate.send_replace(if stopped { Gate::Stopped } else { Gate::Outage });
}

fn refuse_outage_read(reply: Replier) {
    let _ = reply.send(Err(Fail::Refused(Refusal::RecordsUnavailable)));
}

fn release_ready<C: Clock + 'static, F: Feed>(
    service: &mut Service<C, F>,
    pending: Vec<PendingAnswer>,
) -> Vec<PendingAnswer> {
    let active = service.writer().head().generation();
    let (ready, waiting): (Vec<_>, Vec<_>) = pending.into_iter().partition(|(_, answer, _)| {
        service.is_acknowledged(answer.watermark)
            || (answer.deposit.is_some() && answer.watermark.generation() != active)
    });
    for (reply, mut answer, _) in ready {
        if let Some((account, rail)) = answer.deposit.take()
            && let Some((address, position)) = service.writer().deposit_address(account, &rail)
            && service.address_inside(position)
        {
            answer.body = json!({"state": "ready", "address": address, "account": format!("{:032x}", account.get())});
        }
        let _ = reply.send(Ok(answer));
    }
    waiting
}

fn stopped_custody<T>(reply: oneshot::Sender<Result<T, crate::CustodyError>>) {
    let _ = reply.send(Err(crate::CustodyError::Failed(
        "the writer has stopped".to_owned(),
    )));
}

impl Command {
    fn reply(self, outcome: Result<Answer, Fail>) {
        let reply = match self {
            #[cfg(feature = "test-util")]
            Self::CustodyAddressPaused { reply, .. } => return stopped_custody(reply),
            #[cfg(feature = "test-util")]
            Self::AddressRequestsPaused { reply, .. } => return stopped_custody(reply),
            Self::CustodyLease { reply, .. } => return stopped_custody(reply),
            Self::CustodyAddressAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyAddress { reply, .. } => return stopped_custody(reply),
            Self::CustodyCreditAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyRemovedAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyPreparedAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyBroadcastAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodySentAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyCompletedAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyZrAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyReopenedAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyPaidTwiceAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyPaidTwiceReversedAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyFailedAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyFailureReversedAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyCursorAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyCutAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyReconcileAnswer { reply, .. } => return stopped_custody(reply),
            Self::Watch { reply, .. } => return drop(reply),
            Self::Withdrawals { reply, .. } => return drop(reply),
            Self::Cursors { reply, .. } => return drop(reply),
            Self::Journal { reply } => return stopped_custody(reply),
            Self::ReferencePrice { reply, .. } => return stopped_custody(reply),
            Self::RailState { reply, .. } => return stopped_custody(reply),
            Self::LimitsUsage { reply, .. } => return stopped_custody(reply),
            Self::CustodyRailPauseAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyFundingStopAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyAuthorizeAnswer { reply, .. } => return stopped_custody(reply),
            Self::CustodyPendingAnswer { reply, .. } => return stopped_custody(reply),
            Self::OperatorHouseAddressAnswer { reply, .. } => return stopped_custody(reply),
            Self::OperatorSuspenseCreditAnswer { reply, .. } => return stopped_custody(reply),
            Self::OperatorHouseAdjustAnswer { reply, .. } => return stopped_custody(reply),
            Self::OperatorLimitsChangeAnswer { reply, .. }
            | Self::OperatorPilotRecordAnswer { reply, .. } => return stopped_custody(reply),
            Self::OperatorIdentity { reply } => return stopped_custody(reply),
            #[cfg(feature = "test-util")]
            Self::PauseRepliesForTest { reply, .. } | Self::ReplaceWriterForTest { reply, .. } => {
                drop(reply);
                return;
            }
            Self::PendingDepositAnswers { reply } => return drop(reply),
            Self::AddressRequests { reply, .. } => return drop(reply),
            Self::JournalHead { reply } => return drop(reply),
            Self::ConfigurePrimary { reply } | Self::ConfigureBackup { reply, .. } => {
                return drop(reply);
            }
            Self::VerifiedRun { reply, .. } => {
                let _ = reply.send(Err("the writer has stopped".to_owned()));
                return;
            }
            Self::PublishVerifiedRun { reply, .. } => {
                let _ = reply.send(Err(crate::CustodyError::Failed(
                    "the writer has stopped".to_owned(),
                )));
                return;
            }
            Self::VerifiedRunPosition { reply } => {
                let _ = reply.send(Err(crate::CustodyError::Failed(
                    "the writer has stopped".to_owned(),
                )));
                return;
            }
            Self::SegmentDefinitions { reply, .. } => return stopped_custody(reply),
            Self::WalkUpto { reply } => {
                let _ = reply.send(Err("the writer has stopped".to_owned()));
                return;
            }
            Self::NoteWalk { reply, .. } => {
                let _ = reply.send(Err(Walked::Stopped("the writer has stopped".to_owned())));
                return;
            }
            Self::CreateKey { reply, .. } => {
                let _ = reply.send(Err(CreationError::Failed));
                return;
            }
            Self::RevokeKey { reply, .. } | Self::ChangeScopes { reply, .. } => {
                let _ = reply.send(Err("the writer has stopped".to_owned()));
                return;
            }
            Self::CancelWithdrawal { reply, .. }
            | Self::Withdrawal { reply, .. }
            | Self::Write { reply, .. }
            | Self::GuestPlace { reply, .. }
            | Self::Read { reply, .. } => reply,
        };
        let _ = reply.send(outcome);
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
        deposit: None,
        unavailable: None,
    }
}

fn pending_for_read<C: Clock + 'static, F: Feed>(
    service: &Service<C, F>,
    account: AccountId,
    read: &Read,
) -> Vec<crate::service::PendingRow> {
    if matches!(read, Read::Deposits(None, _)) {
        service.pending_rows(account)
    } else {
        Vec::new()
    }
}

/// The journal's BTC and USDT rails for `account`: limits in force, and, when the clock is
/// trusted (`now`), what the account and the exchange can still withdraw on that UTC day (plan
/// 1zp section 2).
fn rails_answer(writer: &Writer, account: AccountId, now: Option<fbx_journal::UtcMicros>) -> Value {
    let day = now.map(fbx_server::utc_day);
    let rails: Vec<_> = writer
        .custody_rails()
        .iter()
        .filter_map(|rail| {
            let (asset, scale) = rail_asset_scale(rail.asset())?;
            let limits = writer.asset_limits(asset)?;
            let left = day.and_then(|d| writer.day_left(account, asset, d));
            Some(json!({
                "asset": rail.asset(),
                "network": rail.network(),
                "minimum": decimal(rail.minimum, scale),
                "account_day_limit": limits.day.map(|d| decimal(d, scale)),
                "exchange_day_limit": limits.exchange_day.map(|d| decimal(d, scale)),
                "state": rail_state_name(writer, &rail.id, asset),
                "finality": finality(rail.network()),
                "day": now.map(day_text),
                "account_day_left": left.map(|(mine, _)| decimal(mine, scale)),
                "exchange_day_left": left.and_then(|(_, all)| all.map(|a| decimal(a, scale))),
            }))
        })
        .collect();
    json!({ "rails": rails })
}

/// The UTC date of `time`, as `YYYY-MM-DD`.
fn day_text(time: fbx_journal::UtcMicros) -> String {
    crate::internal_protocol::time_text(time)
        .get(..10)
        .unwrap_or_default()
        .to_owned()
}

fn read_answer(
    writer: &Writer,
    account: AccountId,
    read: &Read,
    pending: &[crate::service::PendingRow],
    confirmations: &std::collections::BTreeMap<(String, u64, u64), u64>,
    now: Option<fbx_journal::UtcMicros>,
) -> Answer {
    let engine = writer.engine();
    let open = engine.open_orders(account);
    let body = match read {
        Read::Balance => {
            let f = engine.funds(account);
            let fee: u128 = open.iter().map(|o| o.fee_reserved).sum();
            json!({
                "usdt_available": f.usdt_available.to_string(),
                "usdt_reserved": f.usdt_reserved.to_string(),
                "btc_available": f.btc_available.to_string(),
                "btc_reserved": f.btc_reserved.to_string(),
                "btc_held": decimal(writer.held(account, Asset::Btc), 8),
                "usdt_held": decimal(writer.held(account, Asset::Usdt), 6),
                "fee_reserved": fee.to_string(),
            })
        }
        Read::DepositAddress(_) => unreachable!(),
        Read::Rails => rails_answer(writer, account, now),
        Read::Deposits(before, limit) => {
            deposit_list(writer, account, before.as_ref(), *limit, pending)
        }
        Read::Withdrawals(before, limit) => {
            let mut items = writer.account_withdrawals(account);
            items.sort_by_key(|item| std::cmp::Reverse(item.id));
            items.retain(|item| before.is_none_or(|id| item.id < id));
            let more = items.len() > *limit;
            items.truncate(*limit);
            let next = if more {
                items.last().map(|item| item.id)
            } else {
                None
            };
            let withdrawals: Vec<_> = items.into_iter().map(|item| {
                let (asset, network) = item.rail.split_once('/').unwrap_or(("", ""));
                let scale = if asset == "BTC" { 8 } else { 6 };
                let state = match item.state {
                    fbx_server::WithdrawalState::Requested => "requested",
                    fbx_server::WithdrawalState::Sending => "sending",
                    fbx_server::WithdrawalState::InFlight => "in_flight",
                    fbx_server::WithdrawalState::Completed => "completed",
                    fbx_server::WithdrawalState::Cancelled => "cancelled",
                    fbx_server::WithdrawalState::Failed => "failed",
                    fbx_server::WithdrawalState::Ambiguous => "ambiguous",
                };
                let attempts: Vec<_> = item.attempts.iter().map(|attempt| {
                    let block = item.outcomes.iter().find(|outcome| outcome.attempt == attempt.attempt && outcome.live && !outcome.paid_twice).map(|outcome| json!({"hash": hex_bytes(&outcome.block.hash), "height": outcome.block.height}));
                    json!({"attempt": attempt.attempt, "txid": attempt.sent.then(|| hex_bytes(&attempt.txid)), "block": block, "confirmations": confirmations.get(&(item.rail.clone(), item.id, attempt.attempt))})
                }).collect();
                json!({"id": item.id, "client_id": item.client_id, "asset": asset, "network": network, "to": item.to, "amount": decimal(item.amount, scale), "fee": decimal(item.fee, scale), "state": state, "attempts": attempts})
            }).collect();
            json!({"withdrawals": withdrawals, "next": next, "account": format!("{:032x}", account.get())})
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
        deposit: None,
        unavailable: None,
    }
}

fn deposit_list(
    writer: &Writer,
    account: AccountId,
    before: Option<&(u64, String)>,
    limit: usize,
    pending: &[crate::service::PendingRow],
) -> Value {
    let mut entries = writer.deposits(account);
    entries.retain(|entry| {
        before.is_none_or(|(height, key)| {
            entry.block.height < *height || (entry.block.height == *height && entry.key > *key)
        })
    });
    let more = entries.len() > limit;
    entries.truncate(limit);
    let next = if more {
        entries
            .last()
            .and_then(|entry| serde_json::to_vec(&(entry.block.height, &entry.key)).ok())
            .map(|v| hex_bytes(&v))
    } else {
        None
    };
    let deposits: Vec<_> = entries.iter().map(|entry| {
                let (asset, scale) = match entry.asset { Asset::Btc => ("BTC", 8), Asset::Usdt => ("USDT", 6), Asset::Eth => ("ETH", 18), Asset::Trx => ("TRX", 6) };
                let (state, reason) = match entry.state {
                    fbx_server::DepositState::Credited => ("credited", None),
                    fbx_server::DepositState::Removed => ("removed", None),
                    fbx_server::DepositState::Suspense(reason) => ("suspense", Some(match reason {
                        fbx_journal::SuspenseReason::BelowMinimum => "below_minimum",
                        fbx_journal::SuspenseReason::UnassignedAddress => "unassigned_address",
                        fbx_journal::SuspenseReason::WrongAsset => "wrong_asset",
                        fbx_journal::SuspenseReason::OverLimit => "over_limit",
                        fbx_journal::SuspenseReason::UnknownOrigin => "unknown_origin",
                        fbx_journal::SuspenseReason::RailStopped => "rail_stopped",
                    })),
                };
                json!({"asset": asset, "network": entry.identity.network, "txid": hex_bytes(&entry.identity.txid), "k": entry.identity.k, "amount": decimal(entry.amount, scale), "state": state, "reason": reason, "block": {"hash": hex_bytes(&entry.block.hash), "height": entry.block.height}})
            }).collect();
    if before.is_none() {
        let pending_more = pending.len() > PENDING_PAGE;
        let pending: Vec<_> = pending
            .iter()
            .take(PENDING_PAGE)
            .map(|row| {
                let (asset, network) = row.rail.split_once('/').unwrap_or(("", ""));
                let scale = match asset {
                    "BTC" => 8,
                    "ETH" => 18,
                    "TRX" | "USDT" => 6,
                    _ => 0,
                };
                json!({
                    "asset": asset,
                    "network": network,
                    "txid": hex_bytes(&row.identity.txid),
                    "k": row.identity.k,
                    "amount": decimal_big(&row.identity.amount, scale),
                    "confirmations": row.confirmations,
                })
            })
            .collect();
        let mut body = json!({"pending": pending, "deposits": deposits, "next": next, "account": format!("{:032x}", account.get())});
        if pending_more {
            body["pending_more"] = json!(true);
        }
        body
    } else {
        json!({"deposits": deposits, "next": next, "account": format!("{:032x}", account.get())})
    }
}

/// `units` of a 10^-`scale` unit as a decimal string with no trailing zeros, so each value has
/// one form.
fn decimal(units: u128, scale: usize) -> String {
    decimal_digits(&units.to_string(), scale)
}

fn decimal_big(units: &num_bigint::BigUint, scale: usize) -> String {
    decimal_digits(&units.to_string(), scale)
}

fn decimal_digits(digits: &str, scale: usize) -> String {
    let mut digits = digits.to_owned();
    if digits.len() <= scale {
        digits = format!("{digits:0>width$}", width = scale.saturating_add(1));
    }
    let (whole, fraction) = digits.split_at(digits.len().saturating_sub(scale));
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{fraction}")
    }
}

/// Market limits in CCXT's market `limits` keys, with exact decimal strings (record format 2,
/// section 9): sizes in BTC (a lot is 0.0001 BTC), prices and values in USDT (a tick is 0.01
/// USDT, a value counts micro-USDT).
fn ccxt_limits(markets: Option<&MarketLimits>) -> Value {
    let max_lots = markets.map_or(fbx_core::Order::MAX_LOTS.get(), |m| m.max_lots);
    json!({
        "amount": {"max": decimal(u128::from(max_lots), 4), "min": "0.0001"},
        "cost": {"max": markets.map(|m| decimal(m.max_value, 6)), "min": null},
        "leverage": {"max": null, "min": null},
        "price": {
            "max": markets.map(|m| decimal(u128::from(m.max_price), 2)),
            "min": markets.map(|m| decimal(u128::from(m.min_price), 2)),
        },
    })
}

/// The open orders one account may hold under `limits` (or the format 1 limit), and under the
/// live writer's cap, `FBX_ACCOUNT_OPEN_MAX`, when it is lower (spec 1zu section 10).
fn max_open(limits: Option<&MarketLimits>, cap: Option<AccountOpenMax>) -> usize {
    let in_force = limits.map_or(EngineConfig::spec1().max_open_per_account, |m| {
        usize::try_from(m.max_open).unwrap_or(usize::MAX)
    });
    cap.map_or(in_force, |cap| in_force.min(cap.get()))
}

fn markets_json(markets: &Markets) -> Value {
    let in_force = markets.in_force.as_ref();
    json!({
        "max_lots": in_force.map_or(fbx_core::Order::MAX_LOTS.get(), |m| m.max_lots),
        "limits": ccxt_limits(in_force),
        "max_open_orders": max_open(in_force, markets.account_open_max),
        "limits_next": markets.next.as_ref().map(|m| ccxt_limits(Some(m))),
        "max_open_orders_next": markets.next.as_ref().map(|m| max_open(Some(m), markets.account_open_max)),
    })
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
    extra: Vec<(&'static str, Value)>,
    unavailable: Option<Unavailable>,
    retry_after: Option<u64>,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            extra: Vec::new(),
            unavailable: None,
            retry_after: None,
        }
    }

    /// A 503: its code, `Retry-After` and outcome come from `why` (plan 1zg section 5.4).
    fn down(why: Unavailable, message: impl Into<String>) -> Self {
        Self {
            unavailable: Some(why),
            ..Self::new(Unavailable::STATUS, why.code(), message)
        }
    }

    fn with(mut self, name: &'static str, value: Value) -> Self {
        self.extra.push((name, value));
        self
    }

    fn stopped() -> Self {
        Self::down(Unavailable::Stopped, "the writer has stopped")
    }

    fn unavailable(what: &'static str) -> Self {
        Self::down(Unavailable::Unavailable, what)
    }
}

impl From<Fail> for ApiError {
    fn from(f: Fail) -> Self {
        match f {
            Fail::Refused(r) => r.into(),
            Fail::Pending => Self::down(
                Unavailable::RecordsUnavailablePending,
                "the request may have been recorded; read again once records are back",
            ),
            Fail::Stopped => Self::stopped(),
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
            Refusal::Clock => Self::down(Unavailable::Clock, "the clock cannot be trusted"),
            Refusal::RecordsUnavailable => Self::down(
                Unavailable::RecordsUnavailable,
                "trading paused: records unavailable",
            ),
            Refusal::Opening => Self::down(
                Unavailable::Resuming,
                "journaling the scheduled times missed while down",
            ),
            Refusal::Invalid => {
                Self::new(StatusCode::BAD_REQUEST, "range", "a number above 2^53 - 1")
            }
            Refusal::LedgerId => Self::new(
                StatusCode::CONFLICT,
                "ledger_id",
                "an account id starting with ff, the ledgers' prefix",
            ),
            Refusal::Typed(reason) => {
                let (status, code) = match reason {
                    fbx_server::Reason::ClientId => (StatusCode::CONFLICT, "client_id"),
                    fbx_server::Reason::Paused => {
                        return Self::down(Unavailable::Paused, "paused");
                    }
                    fbx_server::Reason::Frozen => (StatusCode::FORBIDDEN, "frozen"),
                    fbx_server::Reason::Insufficient => (StatusCode::CONFLICT, "insufficient"),
                    fbx_server::Reason::Limit => (StatusCode::CONFLICT, "limit"),
                    fbx_server::Reason::Clock => return Self::down(Unavailable::Clock, "clock"),
                    fbx_server::Reason::NoWithdrawal => (StatusCode::NOT_FOUND, "withdrawal"),
                    fbx_server::Reason::NotRequested => (StatusCode::CONFLICT, "state"),
                    fbx_server::Reason::NotEnrolled => (StatusCode::CONFLICT, "not_enrolled"),
                    fbx_server::Reason::Closing => (StatusCode::CONFLICT, "rail_closing"),
                    fbx_server::Reason::NotOwnerWallet => (StatusCode::CONFLICT, "owner_wallet"),
                    fbx_server::Reason::Mainnet => (StatusCode::CONFLICT, "mainnet_unavailable"),
                    fbx_server::Reason::FaucetClosed => (StatusCode::CONFLICT, "faucet_closed"),
                    fbx_server::Reason::ArchiveAuditPending => {
                        (StatusCode::CONFLICT, "archive_audit_pending")
                    }
                    fbx_server::Reason::BookFull => (StatusCode::CONFLICT, "book_full"),
                    fbx_server::Reason::TooManyOpen => (StatusCode::CONFLICT, "too_many_open"),
                    fbx_server::Reason::TooManyOrders => (StatusCode::CONFLICT, "too_many_orders"),
                    fbx_server::Reason::QueueFull => (StatusCode::CONFLICT, "queue_full"),
                };
                Self::new(status, code, code)
            }
            Refusal::Failed(_) => Self::stopped(),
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

    fn public_cap_seq(&self) -> u64 {
        let acknowledged = self.acknowledged().map_or(0, Position::seq);
        let waiting = self
            .unconfirmed
            .borrow()
            .map_or(u64::MAX, |outcome| outcome.seq().saturating_sub(1));
        acknowledged.min(waiting)
    }

    /// The market limits as they stand at the acknowledged watermark, with that watermark: the
    /// watermark is read first, then the limits, which the service publishes before it moves
    /// the watermark; limits set by a record past the watermark wait, up to the answer wait,
    /// for the archive to acknowledge it, and the pair is read again (spec 1 part 2, item 1).
    /// Sequence numbers continue across generations, so they order positions.
    async fn markets_at_watermark(&self) -> Result<(Markets, Option<Position>), ApiError> {
        let mut acknowledged = self.acknowledged.clone();
        let read = async {
            loop {
                let watermark = *acknowledged.borrow_and_update();
                let latest = *self.markets.borrow();
                if latest
                    .at
                    .is_none_or(|at| watermark.is_some_and(|w| w.seq() >= at.seq()))
                {
                    return Some((latest, watermark));
                }
                acknowledged.changed().await.ok()?;
            }
        };
        match tokio::time::timeout(ANSWER_WAIT, read).await {
            Ok(Some(pair)) => Ok(pair),
            _ => Err(Fail::Refused(Refusal::RecordsUnavailable).into()),
        }
    }

    fn error(&self, e: ApiError) -> Response {
        let ApiError {
            status,
            code,
            message,
            extra,
            unavailable,
            retry_after,
        } = e;
        let answer_code = code.to_owned();
        let mut body = json!({
            "code": code,
            "message": message,
            "watermark": position_json(self.acknowledged(), &self.generation),
            "generation": self.generation,
        });
        if let Value::Object(map) = &mut body {
            map.extend(
                extra
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value)),
            );
            if let Some(wait) = retry_after {
                map.insert("retry_after".into(), Value::from(wait));
            }
        }
        if let (Some(why), Value::Object(map)) = (unavailable, &mut body) {
            map.insert("outcome".into(), Value::from(why.outcome().name()));
        }
        let mut response = (status, Json(body)).into_response();
        if let Some(why) = unavailable {
            why.mark(&mut response);
        }
        if let Some(wait) = retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, axum::http::HeaderValue::from(wait));
        }
        response.extensions_mut().insert(AnswerCode(answer_code));
        response
    }

    /// What this process is doing now, as `GET /v1/status` says (plan 1zg section 5.4).
    fn serving(&self) -> Serving {
        if self.commands.is_closed() {
            return Serving::Stopped;
        }
        let (beat, lease_until) = *self.beat.borrow();
        match gate_state(*self.gate.borrow(), (self.mono)(), beat, lease_until) {
            Serving::Serving if *self.resuming.borrow() => Serving::Resuming,
            state => state,
        }
    }

    /// `GET /v1/status`: 200 only while this process holds the lease and serves, else the 503
    /// a request would get now, with its `state`.
    fn status(&self) -> Response {
        let state = self.serving();
        match state.refusal() {
            None => (
                StatusCode::OK,
                Json(json!({"state": state.name(), "generation": self.generation})),
            )
                .into_response(),
            Some(why) => self.error(
                ApiError::down(why, state.message()).with("state", Value::from(state.name())),
            ),
        }
    }

    /// Refuses once this process has lost its lease or stopped: no answer without the lease
    /// (plan 1zg rule 3).
    fn leased(&self) -> Result<(), ApiError> {
        if self.serving() == Serving::Stopped {
            Err(ApiError::stopped())
        } else {
            Ok(())
        }
    }

    fn answer(&self, a: Answer) -> Response {
        let mut body = a.body;
        let answer_code = if a.status.is_client_error() || a.status.is_server_error() {
            body.get("code").and_then(Value::as_str).map(str::to_owned)
        } else {
            None
        };
        if let Value::Object(map) = &mut body {
            map.insert(
                "watermark".into(),
                position_json(Some(a.watermark), &self.generation),
            );
            map.insert("generation".into(), Value::from(self.generation.clone()));
            if let Some(why) = a.unavailable {
                map.insert("outcome".into(), Value::from(why.outcome().name()));
            }
        }
        let mut response = (a.status, Json(body)).into_response();
        if let Some(why) = a.unavailable {
            why.mark(&mut response);
        }
        if let Some(code) = answer_code {
            response.extensions_mut().insert(AnswerCode(code));
        }
        response
    }

    async fn send(
        &self,
        command: impl FnOnce(Replier) -> Command,
        late: Fail,
    ) -> Result<Answer, Fail> {
        #[cfg(feature = "test-util")]
        let wait = self
            .answer_wait_for_test
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .unwrap_or(ANSWER_WAIT);
        #[cfg(not(feature = "test-util"))]
        let wait = ANSWER_WAIT;
        self.send_within(command, late, wait).await
    }

    async fn send_within(
        &self,
        command: impl FnOnce(Replier) -> Command,
        late: Fail,
        wait: Duration,
    ) -> Result<Answer, Fail> {
        let (tx, rx) = oneshot::channel();
        let asked = async {
            self.commands
                .send(command(tx))
                .await
                .map_err(|_e| Fail::Stopped)?;
            rx.await.map_err(|_e| Fail::Stopped)?
        };
        tokio::time::timeout(wait, asked).await.unwrap_or(Err(late))
    }

    fn gate(&self) -> Result<(), ApiError> {
        if self.commands.is_closed() {
            return Err(ApiError::stopped());
        }
        let (beat, lease_until) = *self.beat.borrow();
        gate_answer(*self.gate.borrow(), (self.mono)(), beat, lease_until)
    }

    async fn write(&self, request: Request) -> Result<Answer, Fail> {
        self.send(|reply| Command::Write { request, reply }, Fail::Pending)
            .await
    }

    async fn write_after_open(&self, account: AccountId, request: Request) -> Result<Answer, Fail> {
        open_then(&self.commands, account, request).await
    }

    fn take_token(&self, account: AccountId) -> bool {
        take(
            &self.rate,
            account,
            self.config.requests_per_second,
            (self.mono)(),
        )
    }

    fn take_peer(&self, ip: IpAddr) -> bool {
        take(
            &self.peers,
            address_unit(ip),
            self.config.peer_requests_per_second,
            (self.mono)(),
        )
    }

    fn client(&self, headers: &HeaderMap, peer: IpAddr) -> Result<IpAddr, ApiError> {
        client_address(&self.config.trusted_hop, headers, peer)
    }

    async fn auth(
        self: &Arc<Self>,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
        body: &[u8],
        peer: SocketAddr,
        need: Scope,
    ) -> Result<AccountId, ApiError> {
        let account = if let Some(sessions) = &self.config.sessions
            && !headers.contains_key("fbx-key")
            && headers.contains_key(header::COOKIE)
        {
            self.signed_in(sessions, headers, peer, need).await?.0
        } else {
            self.signed(method, uri, headers, body, peer, need).await?
        };
        self.guest_auth(account, need, uri.path()).await?;
        Ok(account)
    }

    async fn signed_in(
        self: &Arc<Self>,
        sessions: &SessionConfig,
        headers: &HeaderMap,
        peer: SocketAddr,
        need: Scope,
    ) -> Result<(AccountId, String), ApiError> {
        let ip = self.client(headers, canonical(peer.ip()))?;
        if !self.take_peer(ip) {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate",
                format!(
                    "over {} requests a second from one address",
                    self.config.peer_requests_per_second
                ),
            ));
        }
        let opening = std::sync::atomic::AtomicBool::new(false);
        let signing_in = async {
            if let Some(token) = guest::cookie(headers) {
                match self.guest_session(sessions, headers, token, need).await {
                    Err(error) if error.status == StatusCode::UNAUTHORIZED => (),
                    result => return result,
                }
            }
            let (session, identity) = self.session(sessions, headers).await?;
            if need != Scope::Read {
                csrf_ok(sessions, headers, &session, now_millis())?;
            }
            let account = self
                .account_of(&identity, &opening, sessions.open_wait)
                .await?;
            let account = self.promote_guest(&identity).await?.unwrap_or(account);
            Ok::<_, ApiError>((account, session))
        };
        let (account, session) =
            match tokio::time::timeout(sessions.sign_in_bound, signing_in).await {
                Ok(done) => done?,
                Err(_elapsed) if opening.load(std::sync::atomic::Ordering::SeqCst) => {
                    return Err(opening_refusal());
                }
                Err(_elapsed) => return Err(ApiError::unavailable("signing in took too long")),
            };
        note_account(account);
        if !self.take_token(account) {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate",
                format!("over {} requests a second", self.config.requests_per_second),
            ));
        }
        Ok((account, session))
    }

    async fn session(
        &self,
        sessions: &SessionConfig,
        headers: &HeaderMap,
    ) -> Result<(String, String), ApiError> {
        self.kratos_session(sessions, headers, true)
            .await
            .map(|(session, identity, _)| (session, identity))
    }

    async fn kratos_session(
        &self,
        sessions: &SessionConfig,
        headers: &HeaderMap,
        require_aal2: bool,
    ) -> Result<(String, String, bool), ApiError> {
        let none = || {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                "session",
                "no active, verified session",
            )
        };
        let unavailable = || ApiError::unavailable("the identity service did not answer");
        let cookie = crate::auth::joined_cookies(headers).ok_or_else(none)?;
        let url = sessions
            .kratos_public
            .join("sessions/whoami")
            .map_err(|_unjoinable| unavailable())?;
        let asked = self
            .kratos
            .get(url)
            .header(header::ACCEPT, "application/json")
            .header(header::COOKIE, cookie)
            .send();
        let answer = tokio::time::timeout(KRATOS_BOUND, async {
            let r = asked.await.map_err(|_unsent| unavailable())?;
            let status = r.status();
            let body = r.bytes().await.map_err(|_unread| unavailable())?;
            Ok::<_, ApiError>((status, body))
        })
        .await
        .map_err(|_elapsed| unavailable())??;
        let (status, body) = answer;
        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        if status.as_u16() == 200 && (!v["id"].is_string() || !v["identity"]["id"].is_string()) {
            return Err(unavailable());
        }
        match status.as_u16() {
            200 => {}
            401 => return Err(none()),
            403 if v["error"]["id"] == "session_aal2_required" => {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "aal",
                    "sign in with your second factor",
                ));
            }
            _ => return Err(unavailable()),
        }
        let verified = v["identity"]["verifiable_addresses"]
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x["verified"] == Value::Bool(true)));
        let id = v["id"].as_str().unwrap_or_default().to_owned();
        let identity = v["identity"]["id"].as_str().unwrap_or_default().to_owned();
        if v["active"] != Value::Bool(true) || !verified || id.is_empty() || identity.is_empty() {
            return Err(none());
        }
        let aal2 = v["authenticator_assurance_level"] == "aal2";
        if !aal2 && (require_aal2 || v["authenticator_assurance_level"] != "aal1") {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "aal",
                "sign in with your second factor",
            ));
        }
        Ok((id, identity, aal2))
    }

    async fn account_of(
        self: &Arc<Self>,
        identity: &str,
        opening: &std::sync::atomic::AtomicBool,
        wait: Duration,
    ) -> Result<AccountId, ApiError> {
        let in_flight = self
            .opening
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(identity);
        if in_flight {
            opening.store(true, std::sync::atomic::Ordering::SeqCst);
            return Err(opening_refusal());
        }
        let found = self.bounded(STORE, self.keys.account_of(identity)).await?;
        if let Some((account, true)) = found {
            return Ok(account);
        }
        opening.store(true, std::sync::atomic::Ordering::SeqCst);
        let first = self
            .opening
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(identity.to_owned());
        if !first {
            return Err(opening_refusal());
        }
        let held = Opening {
            state: Arc::clone(self),
            identity: identity.to_owned(),
        };
        tokio::spawn(open_account(held, found, wait))
            .await
            .map_err(|_stopped| ApiError::unavailable("the account opening stopped"))?
    }

    async fn signed(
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
        if headers.contains_key(header::TRANSFER_ENCODING) {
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
        let ip = self.client(headers, canonical(peer.ip()))?;
        let now = now_millis();
        let id = signing::precheck(&h, &self.generation, now)?;
        if !self.take_peer(ip) {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate",
                format!(
                    "over {} requests a second from one address",
                    self.config.peer_requests_per_second
                ),
            ));
        }
        let key = self
            .bounded("the key store is unavailable", self.keys.find(id))
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "key", "unknown key"))?;
        note_account(key.account);
        let signed = signing::verify(
            &h,
            &key.secret,
            &self.generation,
            method.as_str(),
            target,
            body,
            now,
        )?;
        if !self.take_token(key.account) {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate",
                format!("over {} requests a second", self.config.requests_per_second),
            ));
        }
        match self
            .bounded(
                "the key store is unavailable",
                self.keys
                    .admit_request(signed.key, signed.nonce, need, ip, self.config.faucet),
            )
            .await?
        {
            Admission::Refused => {
                return Err(ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    "nonce",
                    "a nonce not above the key's last one, or a key that is not active",
                ));
            }
            Admission::Permission => {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "scope",
                    format!("this key lacks the {} permission", scope_name(need)),
                ));
            }
            Admission::Address => {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "address",
                    "this key does not work from here",
                ));
            }
            Admission::Admitted { open: true } => self.remembered(key.id, ip).await?,
            Admission::Admitted { open: false } => (),
        }
        Ok(key.account)
    }
}

struct Bucket {
    milli_tokens: u64,
    at: Duration,
}

struct Buckets<K> {
    map: HashMap<K, Bucket>,
    swept: Duration,
}

impl<K> Default for Buckets<K> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
            swept: Duration::ZERO,
        }
    }
}

fn take<K: std::hash::Hash + Eq>(
    buckets: &Mutex<Buckets<K>>,
    key: K,
    per_second: u32,
    now: Duration,
) -> bool {
    let per_second = u64::from(per_second);
    let cap = per_second.saturating_mul(1_000);
    let mut buckets = buckets.lock().unwrap_or_else(PoisonError::into_inner);
    if buckets.map.len() >= BUCKETS_BEFORE_SWEEP && now.saturating_sub(buckets.swept) >= SWEEP_EVERY
    {
        buckets.swept = now;
        buckets
            .map
            .retain(|_, b| now.saturating_sub(b.at) < fbx_budget::ADDRESS_WINDOW);
    }
    if buckets.map.len() >= BUCKETS_MAX && !buckets.map.contains_key(&key) {
        return false;
    }
    let bucket = buckets.map.entry(key).or_insert(Bucket {
        milli_tokens: cap,
        at: now,
    });
    let elapsed = u64::try_from(now.saturating_sub(bucket.at).as_millis()).unwrap_or(u64::MAX);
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

const STORE: &str = "the identity store is unavailable";

async fn open_account(
    held: Opening,
    found: Option<(AccountId, bool)>,
    wait: Duration,
) -> Result<AccountId, ApiError> {
    let state = &held.state;
    let identity = held.identity.as_str();
    let (mut account, open) = match found {
        Some(row) => row,
        None => {
            state
                .bounded(STORE, state.keys.account_for(identity))
                .await?
        }
    };
    if open {
        return Ok(account);
    }
    loop {
        let request = Request::OpenAccount(account);
        let written = state
            .send_within(
                |reply| Command::Write { request, reply },
                Fail::Pending,
                wait,
            )
            .await;
        match written {
            Ok(a) if a.status == StatusCode::OK => break,
            Ok(a) if a.status == StatusCode::CONFLICT && a.body["code"] == "account_exists" => {
                break;
            }
            Ok(_) => {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "state",
                    "the account could not be opened",
                ));
            }
            Err(Fail::Refused(Refusal::LedgerId)) => {
                account = state
                    .bounded(STORE, state.keys.redraw(identity, account))
                    .await?;
            }
            Err(Fail::Stopped | Fail::Refused(Refusal::Failed(_))) => {
                return Err(ApiError::stopped());
            }
            Err(Fail::Pending | Fail::Refused(_)) => return Err(opening_refusal()),
        }
    }
    state.bounded(STORE, state.keys.mark_open(identity)).await?;
    Ok(account)
}

fn opening_refusal() -> ApiError {
    ApiError::down(
        Unavailable::Opening,
        "the account is being opened; ask again shortly",
    )
}

fn csrf_ok(
    sessions: &SessionConfig,
    headers: &HeaderMap,
    session: &str,
    now_millis: u64,
) -> Result<(), ApiError> {
    let refused = || {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "csrf",
            "a session's write carries its CSRF token and the page's origin",
        )
    };
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if origin != Some(sessions.origin.as_str()) {
        return Err(refused());
    }
    let token = headers
        .get("x-csrf-token")
        .and_then(|v| v.to_str().ok())
        .and_then(unhex32)
        .ok_or_else(refused)?;
    let previous = sessions
        .csrf
        .previous
        .filter(|(_, until)| now_millis < *until)
        .map(|(key, _)| key);
    let matches = std::iter::once(sessions.csrf.current)
        .chain(previous)
        .any(|key| {
            signing::csrf_mac(&key, session.as_bytes())
                .verify_slice(&token)
                .is_ok()
        });
    if matches { Ok(()) } else { Err(refused()) }
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    let mut out = [0; 32];
    hex::decode_to_slice(s, &mut out).ok()?;
    Some(out)
}

/// The CSRF token of a session: lowercase hex HMAC-SHA256 of its id under the current key.
#[must_use]
pub fn csrf_token(keys: &CsrfKeys, session: &str) -> String {
    signing::hex(
        &signing::csrf_mac(&keys.current, session.as_bytes())
            .finalize()
            .into_bytes(),
    )
}

/// The client's address by the trusted hop's rule, or none when its header is missing or
/// malformed: what the `/auth/` proxy keys its limits on.
pub(crate) fn forwarded_client(
    hop: &TrustedHop,
    headers: &HeaderMap,
    peer: IpAddr,
) -> Option<IpAddr> {
    client_address(hop, headers, peer).ok()
}

fn client_address(hop: &TrustedHop, headers: &HeaderMap, peer: IpAddr) -> Result<IpAddr, ApiError> {
    let from_hop = match hop {
        TrustedHop::Loopback => peer.is_loopback(),
        TrustedHop::Ranges(ranges) => ranges.iter().any(|r| r.contains(&peer)),
    };
    if !from_hop {
        return Ok(peer);
    }
    let refused = || match *hop {
        TrustedHop::Loopback => ApiError::from(SignError::Header),
        TrustedHop::Ranges(_) => ApiError::new(
            StatusCode::BAD_REQUEST,
            "framing",
            "the load balancer's X-Forwarded-For is missing or malformed",
        ),
    };
    let mut lines = headers.get_all("x-forwarded-for").iter().peekable();
    if lines.peek().is_none() {
        return match *hop {
            TrustedHop::Loopback => Ok(peer),
            TrustedHop::Ranges(_) => Err(refused()),
        };
    }
    let mut last = None;
    for line in lines {
        let line = line.to_str().map_err(|_e| refused())?;
        last = line.rsplit(',').next().map(str::trim);
    }
    last.and_then(|entry| entry.parse::<IpAddr>().ok())
        .map(canonical)
        .ok_or_else(refused)
}

/// The address unit every per-address limit keys on: an IPv4 address itself, an IPv6 address's
/// /64 (spec 1 part 2, "Limits").
pub(crate) fn address_unit(ip: IpAddr) -> IpAddr {
    match canonical(ip) {
        IpAddr::V6(v6) => IpAddr::V6(std::net::Ipv6Addr::from_bits(
            v6.to_bits() & !((1_u128 << 64) - 1),
        )),
        v4 @ IpAddr::V4(_) => v4,
    }
}

/// The wider unit the before-sign-in limits add: an IPv6 address's /48; an IPv4 address has none.
pub(crate) fn wide_unit(ip: IpAddr) -> Option<IpAddr> {
    match canonical(ip) {
        IpAddr::V6(v6) => Some(IpAddr::V6(std::net::Ipv6Addr::from_bits(
            v6.to_bits() & !((1_u128 << 80) - 1),
        ))),
        IpAddr::V4(_) => None,
    }
}

pub(crate) fn canonical(ip: IpAddr) -> IpAddr {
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

async fn status(State(st): Shared) -> Response {
    st.status()
}

async fn live(State(st): Shared) -> Response {
    crate::unavailable::live(st.serving())
}

async fn backup_position(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = st.leased() {
        return st.error(e);
    }
    let client = match st.client(&headers, canonical(peer.ip())) {
        Ok(client) => client,
        Err(e) => return st.error(e),
    };
    if !st.take_peer(client) {
        let mut refused = st.error(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate",
            format!(
                "over {} requests a second from one address",
                st.config.peer_requests_per_second
            ),
        ));
        refused.headers_mut().insert(
            header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        );
        return refused;
    }
    let mut wait = fbx_budget::RETRY_AFTER;
    let (status, body) = match st.service_handle().verified_run_position().await {
        Ok(run) => (
            StatusCode::OK,
            serde_json::to_value(crate::internal_protocol::VerifiedRunAnswer::new(&run))
                .expect("an answer"),
        ),
        Err(error) => {
            if error == crate::CustodyError::Clock {
                wait = Unavailable::Clock.retry_after();
            }
            let (status, body) = crate::internal_protocol::error_answer(&error);
            (StatusCode::from_u16(status).expect("a valid status"), body)
        }
    };
    let answer_code = if status.is_client_error() || status.is_server_error() {
        body.get("code").and_then(Value::as_str).map(str::to_owned)
    } else {
        None
    };
    let mut response = (status, Json(body)).into_response();
    if let Some(code) = answer_code {
        response.extensions_mut().insert(AnswerCode(code));
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    if response.status() == Unavailable::STATUS {
        response.headers_mut().insert(
            header::RETRY_AFTER,
            axum::http::HeaderValue::from(wait.as_secs()),
        );
    }
    response
}

async fn markets(State(st): Shared) -> Response {
    let mut response = markets_answer(&st).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

/// The outside quote as `/v1/markets` serves it (plan 1zl E2).
///
/// While spec 1 rule 3 counts the feed's quote usable at `now`, its mid, its own time and its
/// age in whole milliseconds at `now`, with a `null` reason; otherwise `null` with the reason:
/// `clock` while the clock is in a fault, `none` with no quote or a zero mid, `stale` once it is
/// 10 seconds old, else `unusable` (ahead of the clock by more than 1 second, or above
/// 2^53 − 1).
fn outside_json(
    quote: Option<crate::feed::Quote>,
    now: fbx_journal::UtcMicros,
    fault: bool,
) -> (Value, Value) {
    let reason = match quote.filter(|q| q.mid.ticks() > 0) {
        _ if fault => "clock",
        None => "none",
        Some(q) if crate::reference::usable(&q, now) => {
            return (
                json!({
                    "price": decimal(u128::from(q.mid.ticks()), 2),
                    "time": crate::internal_protocol::time_text(q.time),
                    "age_ms": now.get().saturating_sub(q.time.get()) / 1_000,
                }),
                Value::Null,
            );
        }
        Some(q)
            if Duration::from_micros(now.get().saturating_sub(q.time.get()))
                >= fbx_budget::QUOTE_AGE =>
        {
            "stale"
        }
        Some(_) => "unusable",
    };
    (Value::Null, json!(reason))
}

async fn markets_answer(st: &AppState) -> Response {
    if let Err(e) = st.gate() {
        return st.error(e);
    }
    let (latest, watermark) = match st.markets_at_watermark().await {
        Ok(read) => read,
        Err(e) => return st.error(e),
    };
    let (reference, collar, (mainnet, faucet, rails, _), quote, next_batch) =
        st.band.rx.borrow().clone();
    let (now, fault) = (st.band.wall)();
    let (outside, outside_reason) = outside_json(quote, now, fault);
    let mut body = markets_json(&latest);
    let listing = fbx_journal::format_1_listing();
    if let Value::Object(map) = &mut body {
        map.extend([
            (
                "book_listed".to_owned(),
                json!({
                    "book": listing["book"],
                    "tick": listing["tick"],
                    "lot": listing["lot"],
                    "max_lots": listing["max_lots"],
                }),
            ),
            ("market".to_owned(), json!("BTC/USDT")),
            (
                "reference".to_owned(),
                reference.map_or(Value::Null, |(price, at)| {
                    json!({"price": decimal(u128::from(price.ticks()), 2), "time": crate::internal_protocol::time_text(at)})
                }),
            ),
            ("outside".to_owned(), outside),
            ("outside_reason".to_owned(), outside_reason),
            (
                "collar_percent".to_owned(),
                json!(decimal(u128::from(collar.basis_points()), 2)),
            ),
            (
                "accepted".to_owned(),
                reference
                    .and_then(|(price, _)| collar.accepted(price))
                    .map_or(Value::Null, |(buy_max, sell_min)| {
                        json!({
                            "buy_max": decimal(u128::from(buy_max.ticks()), 2),
                            "sell_min": decimal(u128::from(sell_min.ticks()), 2),
                        })
                    }),
            ),
            ("tick".to_owned(), json!("0.01")),
            ("lot".to_owned(), json!("0.0001")),
            ("seal_interval_ms".to_owned(), json!(st.seal_interval_ms)),
            ("server_time".to_owned(), json!(crate::internal_protocol::time_text(now))),
            (
                "next_batch_at".to_owned(),
                json!(next_batch.filter(|_| !fault).map(crate::internal_protocol::time_text)),
            ),
            (
                "taker_fee_micros".to_owned(),
                json!(u64::try_from(EngineConfig::spec1().taker_fee).unwrap_or(u64::MAX)),
            ),
            (
                "watermark".to_owned(),
                position_json(watermark, &st.generation),
            ),
            ("generation".to_owned(), json!(st.generation)),
            (
                "mode".to_owned(),
                json!(if mainnet { "mainnet" } else { "certification" }),
            ),
            ("faucet".to_owned(), json!(st.config.faucet && faucet)),
            ("guest".to_owned(), json!(st.guests_enabled())),
            ("rails".to_owned(), Value::Array(rails)),
            (
                "sign_up".to_owned(),
                json!(if st.config.invites_enforced {
                    "invited"
                } else {
                    "open"
                }),
            ),
        ]);
    }
    (StatusCode::OK, Json(body)).into_response()
}

async fn read(st: &AppState, account: AccountId, read: Read) -> Response {
    let deposit = matches!(
        &read,
        Read::DepositAddress(_) | Read::Deposits(..) | Read::Withdrawals(..)
    );
    if let Err(e) = st.gate() {
        return st.error(
            if deposit && e.unavailable == Some(Unavailable::RecordsUnavailable) {
                ApiError::down(Unavailable::Records, "the archive is unavailable")
            } else {
                e
            },
        );
    }
    match st
        .send(
            |reply| Command::Read {
                account,
                read,
                reply,
            },
            Fail::Refused(Refusal::RecordsUnavailable),
        )
        .await
    {
        Ok(a) => st.answer(a),
        Err(Fail::Refused(Refusal::RecordsUnavailable)) if deposit => st.error(ApiError::down(
            Unavailable::Records,
            "the archive is unavailable",
        )),
        Err(r) => st.error(r.into()),
    }
}

async fn session(State(st): Shared, ConnectInfo(peer): Peer, headers: HeaderMap) -> Response {
    let Some(sessions) = st.config.sessions.clone() else {
        return st.error(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "no sessions here",
        ));
    };
    if headers.contains_key("fbx-key") {
        return st.error(ApiError::new(
            StatusCode::FORBIDDEN,
            "scope",
            "the session route takes a signed-in session, not a key",
        ));
    }
    match st.signed_in(&sessions, &headers, peer, Scope::Read).await {
        Ok((account, session)) => match opened_at(&st, account).await {
            Ok(opened) => {
                let is_guest = guest::is_session(&session);
                let guest_email_attached = if is_guest {
                    match st
                        .bounded(STORE, st.keys.guest_email_attached(account))
                        .await
                    {
                        Ok(attached) => attached,
                        Err(error) => return st.error(error),
                    }
                } else {
                    false
                };
                let body = json!({
                    "account": format!("{:032x}", account.get()),
                    "csrf": csrf_token(&sessions.csrf, &session),
                    "guest": is_guest,
                    "guest_email_attached": guest_email_attached,
                    "opened": opened,
                    "watermark": position_json(st.acknowledged(), &st.generation),
                    "generation": st.generation,
                });
                let mut answer = (StatusCode::OK, Json(body)).into_response();
                if !is_guest
                    && guest::cookie(&headers).is_some()
                    && let Err(error) = guest::set_cookie(&st, &mut answer, "")
                {
                    return st.error(error);
                }
                answer
            }
            Err(e) => st.error(e),
        },
        Err(e) => st.error(e),
    }
}

async fn opened_at(st: &AppState, account: AccountId) -> Result<Value, ApiError> {
    let row = st
        .bounded(
            "the journal is unavailable",
            st.journal
                .query_opt(OPENED_SQL, &[&format!("{:032x}", account.get())]),
        )
        .await?
        .filter(|row| row.get::<_, String>(2) == "account_opened")
        .ok_or_else(|| ApiError::unavailable("the journal is unavailable"))?;
    Ok(json!({
        "gen": signing::hex(&row.get::<_, Vec<u8>>(1)),
        "seq": row.get::<_, i64>(0),
    }))
}

impl crate::sign_up::Ceilings for App {
    fn take(
        &self,
        count: crate::sign_up::Count,
        ceiling: u32,
    ) -> crate::sign_up::Settled<'_, bool> {
        Box::pin(async move {
            self.state
                .bounded(STORE, self.state.keys.take_daily(count, ceiling))
                .await
                .map_err(|e| e.message)
        })
    }

    fn give_back(&self, count: crate::sign_up::Count) -> crate::sign_up::Settled<'_, ()> {
        Box::pin(async move {
            self.state
                .bounded(STORE, self.state.keys.give_back_daily(count))
                .await
                .map_err(|e| e.message)
        })
    }
}

impl crate::auth::Holdings for App {
    fn competition_keys(&self) -> Option<&Keys> {
        self.state.config.faucet.then_some(&self.state.keys)
    }

    fn competition_ready(&self) -> bool {
        !self
            .state
            .competition_pending
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn leased(&self) -> bool {
        self.state.leased().is_ok()
    }

    fn trusted_hop(&self) -> TrustedHop {
        self.state.config.trusted_hop.clone()
    }

    fn monotonic(&self) -> Duration {
        (self.state.mono)()
    }

    fn holds_account<'a>(
        &'a self,
        identity: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, String>> + Send + 'a>>
    {
        Box::pin(async move {
            let keys = &self.state.keys;
            if self.state.guests_enabled() {
                keys.holds_full_account(identity).await
            } else {
                keys.holds_account(identity).await
            }
            .map_err(|e| e.to_string())
        })
    }
}

async fn deposit_address(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let account = match st
        .auth(&method, &uri, &headers, &body, peer, Scope::Read)
        .await
    {
        Ok(account) => account,
        Err(e) => return st.error(e),
    };
    let query = Query::<HashMap<String, String>>::try_from_uri(&uri);
    let Ok(Query(query)) = query else {
        return st.error(ApiError::new(
            StatusCode::BAD_REQUEST,
            "rail",
            "invalid rail",
        ));
    };
    let (Some(asset), Some(network)) = (query.get("asset"), query.get("network")) else {
        return st.error(ApiError::new(
            StatusCode::BAD_REQUEST,
            "rail",
            "invalid rail",
        ));
    };
    read(
        &st,
        account,
        Read::DepositAddress(format!("{asset}/{network}")),
    )
    .await
}

async fn rails(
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
        Ok(account) => read(&st, account, Read::Rails).await,
        Err(e) => st.error(e),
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

/// Opens `account` (which writes nothing if it is open) and, only once that is answered and not
/// refused, writes `request`, both under the one answer wait (spec 1b, section 1).
async fn open_then(
    commands: &mpsc::Sender<Command>,
    account: AccountId,
    request: Request,
) -> Result<Answer, Fail> {
    let asked = async {
        let (opened, open_rx) = oneshot::channel();
        commands
            .send(Command::Write {
                request: Request::OpenAccount(account),
                reply: opened,
            })
            .await
            .map_err(|_e| Fail::Stopped)?;
        open_rx.await.map_err(|_e| Fail::Stopped)??;
        let (reply, rx) = oneshot::channel();
        commands
            .send(Command::Write { request, reply })
            .await
            .map_err(|_e| Fail::Stopped)?;
        rx.await.map_err(|_e| Fail::Stopped)?
    };
    tokio::time::timeout(ANSWER_WAIT, asked)
        .await
        .unwrap_or(Err(Fail::Pending))
}

async fn write(st: &AppState, request: Result<Request, ApiError>) -> Response {
    match request {
        Ok(request) => write_request(st, request, None).await,
        Err(error) => st.error(error),
    }
}

async fn write_request(st: &AppState, request: Request, note: Option<&str>) -> Response {
    if let Err(e) = st.gate() {
        return st.error(e);
    }
    let account = match request {
        Request::Place(place) => place.account,
        Request::Cancel { account, .. }
        | Request::Modify { account, .. }
        | Request::CancelAll(account)
        | Request::OpenAccount(account)
        | Request::Faucet(account, _) => account,
    };
    let guest = match st.guest_trade(account).await {
        Ok(guest) => guest,
        Err(error) => return st.error(error),
    };
    if note.is_some()
        && let Err(error) = agent::take_note(st, account).await
    {
        return st.error(error);
    }
    let result = if guest.is_some() && matches!(request, Request::Place(_)) {
        st.send(
            |reply| Command::GuestPlace { request, reply },
            Fail::Pending,
        )
        .await
    } else {
        st.write(request).await
    };
    match result {
        Ok(mut answer) => {
            if guest.is_some() && matches!(request, Request::Place(_)) {
                st.guest_note_order(account, &answer).await;
            }
            if let Some(note) = note
                && answer.status == StatusCode::OK
                && answer.body["reply"] == "accepted"
                && let Some(order) = answer.body["order"].as_i64()
            {
                answer.body["note_id"] = json!(agent::note_order(st, account, order, note).await);
            }
            st.answer(answer)
        }
        Err(error) => st.error(error.into()),
    }
}

fn bad_body(message: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "body", message)
}

fn no_op(v: &Value) -> Result<(), ApiError> {
    if v.get("op").is_some() {
        return Err(bad_body(
            "op is not taken yet: a repeat with one op is not recorded as one",
        ));
    }
    Ok(())
}

fn optional_json(body: &[u8]) -> Result<Value, ApiError> {
    if body.is_empty() {
        return Ok(Value::Null);
    }
    let v = parse_json(body)?;
    if v.is_object() {
        Ok(v)
    } else {
        Err(bad_body("the body is a JSON object or empty"))
    }
}

fn parse_json(body: &[u8]) -> Result<Value, ApiError> {
    serde_json::from_slice(body).map_err(|_e| bad_body("the body is not JSON"))
}

fn number(v: &Value, name: &str) -> Result<u64, ApiError> {
    let field = v
        .get(name)
        .ok_or_else(|| bad_body(&format!("{name} is missing")))?;
    if !field.is_number() {
        return Err(bad_body(&format!("{name} is not a number")));
    }
    let n = field.as_u64().ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "range",
            format!("{name} is not a whole number from 0 to 2^53 - 1"),
        )
    })?;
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
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "no such order",
        ));
    }
    match raw.parse::<u64>() {
        Ok(n) if n <= MAX_JSON_INT => Ok(OrderId::new(u128::from(n))),
        _ => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "range",
            "an order id is from 0 to 2^53 - 1",
        )),
    }
}

fn withdrawal_error(code: &'static str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, code, format!("invalid {code}"))
}

fn expected_account(body: &[u8], account: AccountId) -> Result<(), ApiError> {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return Ok(());
    };
    let Some(field) = v.get("expect_account") else {
        return Ok(());
    };
    let named = field
        .as_str()
        .filter(|t| t.len() == 32 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .and_then(|t| u128::from_str_radix(t, 16).ok())
        .ok_or_else(|| withdrawal_error("expect_account"))?;
    if named != account.get() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "account",
            "the request names another account",
        ));
    }
    Ok(())
}

fn withdrawal_amount(raw: &str, precision: u32) -> Option<u128> {
    let (whole, fraction) = raw.split_once('.').unwrap_or((raw, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || (raw.contains('.') && fraction.is_empty())
        || fraction.len() > usize::try_from(precision).ok()?
    {
        return None;
    }
    let scale = 10_u128.checked_pow(precision)?;
    let units = whole.parse::<u128>().ok()?.checked_mul(scale)?;
    let fractional = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<u128>().ok()?.checked_mul(
            10_u128.checked_pow(precision.checked_sub(u32::try_from(fraction.len()).ok()?)?)?,
        )?
    };
    units
        .checked_add(fractional)
        .filter(|n| *n <= fbx_journal::AMOUNT_BOUND)
}

fn hex_bytes(bytes: &[u8]) -> String {
    signing::hex(bytes)
}

async fn list_deposits(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let account = match st
        .auth(&method, &uri, &headers, &body, peer, Scope::Read)
        .await
    {
        Ok(account) => account,
        Err(e) => return st.error(e),
    };
    let Ok(Query(query)) = Query::<HashMap<String, String>>::try_from_uri(&uri) else {
        return st.error(withdrawal_error("cursor"));
    };
    let before = match query.get("before") {
        Some(raw) => {
            let decoded = (|| {
                if !raw.len().is_multiple_of(2) || !raw.is_ascii() {
                    return None;
                }
                let bytes = raw
                    .as_bytes()
                    .chunks_exact(2)
                    .map(|pair| {
                        std::str::from_utf8(pair)
                            .ok()
                            .and_then(|s| u8::from_str_radix(s, 16).ok())
                    })
                    .collect::<Option<Vec<_>>>()?;
                serde_json::from_slice::<(u64, String)>(&bytes).ok()
            })();
            match decoded {
                Some(value) => Some(value),
                None => return st.error(withdrawal_error("cursor")),
            }
        }
        None => None,
    };
    let limit = match query.get("limit") {
        Some(raw) => match raw.parse::<usize>() {
            Ok(n @ 1..=100) => n,
            _ => return st.error(withdrawal_error("limit")),
        },
        None => 50,
    };
    read(&st, account, Read::Deposits(before, limit)).await
}

async fn list_withdrawals(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let account = match st
        .auth(&method, &uri, &headers, &body, peer, Scope::Read)
        .await
    {
        Ok(account) => account,
        Err(e) => return st.error(e),
    };
    let Ok(Query(query)) = Query::<HashMap<String, String>>::try_from_uri(&uri) else {
        return st.error(withdrawal_error("cursor"));
    };
    let before = match query.get("before") {
        Some(raw) => match raw.parse::<u64>() {
            Ok(id) if id > 0 && id <= MAX_JSON_INT => Some(id),
            _ => return st.error(withdrawal_error("cursor")),
        },
        None => None,
    };
    let limit = match query.get("limit") {
        Some(raw) => match raw.parse::<usize>() {
            Ok(n @ 1..=100) => n,
            _ => return st.error(withdrawal_error("limit")),
        },
        None => 50,
    };
    read(&st, account, Read::Withdrawals(before, limit)).await
}

fn custody_records_error(error: ApiError) -> ApiError {
    if error.unavailable == Some(Unavailable::RecordsUnavailable) {
        ApiError::down(Unavailable::Records, "the archive is unavailable")
    } else {
        error
    }
}

async fn cancel_withdrawal(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
    body: Bytes,
) -> Response {
    let account = match st
        .auth(&method, &uri, &headers, &body, peer, Scope::Withdraw)
        .await
    {
        Ok(account) => account,
        Err(e) => return st.error(e),
    };
    if let Err(e) = expected_account(&body, account) {
        return st.error(e);
    }
    let admitted = {
        let limiter = st.withdrawal.lock().unwrap_or_else(PoisonError::into_inner);
        crate::sign_in::admitted(&limiter, &account)
    };
    if !admitted {
        return st.error(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate",
            "over the withdrawal limit",
        ));
    }
    let Some(id) = path
        .ok()
        .and_then(|Path(raw)| raw.parse::<u64>().ok())
        .filter(|id| *id > 0 && *id <= MAX_JSON_INT)
    else {
        return st.error(withdrawal_error("withdrawal"));
    };
    if let Err(e) = st.gate() {
        return st.error(custody_records_error(e));
    }
    match st
        .send(
            |reply| Command::CancelWithdrawal { account, id, reply },
            Fail::Pending,
        )
        .await
    {
        Ok(answer) => st.answer(answer),
        Err(e) => st.error(custody_records_error(e.into())),
    }
}

async fn withdrawal(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let account = match st
        .auth(&method, &uri, &headers, &body, peer, Scope::Withdraw)
        .await
    {
        Ok(account) => account,
        Err(e) => return st.error(e),
    };
    if let Err(e) = expected_account(&body, account) {
        return st.error(e);
    }
    let admitted = {
        let limiter = st.withdrawal.lock().unwrap_or_else(PoisonError::into_inner);
        crate::sign_in::admitted(&limiter, &account)
    };
    if !admitted {
        return st.error(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate",
            "over the withdrawal limit",
        ));
    }
    let parsed = (|| {
        let v = parse_json(&body)?;
        let asset = v
            .get("asset")
            .and_then(Value::as_str)
            .ok_or_else(|| withdrawal_error("rail"))?;
        let network = v
            .get("network")
            .and_then(Value::as_str)
            .ok_or_else(|| withdrawal_error("rail"))?;
        let rail = format!("{asset}/{network}");
        let terms = st
            .rails
            .iter()
            .find(|r| r.id == rail && matches!(asset, "BTC" | "USDT"))
            .ok_or_else(|| withdrawal_error("rail"))?;
        let to = v
            .get("to")
            .and_then(Value::as_str)
            .and_then(|a| fbx_journal::withdrawal_address(network, a))
            .ok_or_else(|| withdrawal_error("address"))?;
        let amount = v
            .get("amount")
            .and_then(Value::as_str)
            .and_then(|a| withdrawal_amount(a, if asset == "BTC" { 8 } else { 6 }))
            .filter(|a| *a >= terms.minimum)
            .ok_or_else(|| withdrawal_error("amount"))?;
        let client_id = v
            .get("client_id")
            .and_then(Value::as_u64)
            .filter(|id| *id > 0 && *id <= MAX_JSON_INT)
            .ok_or_else(|| withdrawal_error("client_id"))?;
        Ok::<_, ApiError>((rail, to, amount, client_id))
    })();
    let (rail, to, amount, client_id) = match parsed {
        Ok(parsed) => parsed,
        Err(e) => return st.error(e),
    };
    if let Err(e) = st.gate() {
        return st.error(custody_records_error(e));
    }
    match st
        .send(
            |reply| Command::Withdrawal {
                account,
                rail,
                to,
                amount,
                client_id,
                reply,
            },
            Fail::Pending,
        )
        .await
    {
        Ok(answer) => st.answer(answer),
        Err(e) => st.error(custody_records_error(e.into())),
    }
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
    let v = match parse_json(&body) {
        Ok(v) => v,
        Err(error) => return st.error(error),
    };
    let requested = (|| {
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
        let note = match v.get("note") {
            None => None,
            Some(Value::String(text)) => Some(agent::note_text(text)?),
            Some(_) => return Err(bad_body("note is text")),
        };
        Ok((
            Request::Place(Place {
                account,
                client_id: number(&v, "client_id")?,
                side,
                price: Price::new(number(&v, "price")?),
                lots: Lots::new(number(&v, "lots")?),
                tif,
            }),
            note,
        ))
    })();
    match requested {
        Ok((request, note)) => write_request(&st, request, note).await,
        Err(error) => st.error(error),
    }
}

async fn modify(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    id: Result<Path<String>, PathRejection>,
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
    let Ok(Path(id)) = id else {
        return st.error(SignError::Target.into());
    };
    let request = (|| {
        let v = parse_json(&body)?;
        no_op(&v)?;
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
    id: Result<Path<String>, PathRejection>,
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
    let Ok(Path(id)) = id else {
        return st.error(SignError::Target.into());
    };
    let request = optional_json(&body)
        .and_then(|v| no_op(&v))
        .and_then(|()| order_id(&id))
        .map(|order| Request::Cancel { account, order });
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
        Ok(account) => {
            let request = optional_json(&body)
                .and_then(|v| no_op(&v))
                .map(|()| Request::CancelAll(account));
            write(&st, request).await
        }
        Err(e) => st.error(e),
    }
}

impl AppState {
    async fn remembered(&self, key: [u8; 16], ip: IpAddr) -> Result<(), ApiError> {
        let remembered = self
            .bounded(
                "the key store is unavailable",
                self.keys.remember(key, address_unit(ip)),
            )
            .await?;
        if remembered {
            Ok(())
        } else {
            Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "address",
                "this key has been used from 64 addresses; clear them on the page",
            ))
        }
    }

    async fn page_account(
        self: &Arc<Self>,
        headers: &HeaderMap,
        peer: SocketAddr,
        need: Scope,
    ) -> Result<AccountId, ApiError> {
        let Some(sessions) = self.config.sessions.clone() else {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "no sessions here",
            ));
        };
        if headers.contains_key("fbx-key") {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "scope",
                "keys are managed by a signed-in session, not a key",
            ));
        }
        self.signed_in(&sessions, headers, peer, need)
            .await
            .map(|(account, _)| account)
    }

    fn take_key_management(&self, account: AccountId) -> Result<(), ApiError> {
        let limiter = self
            .key_management
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if crate::sign_in::admitted(&limiter, &account) {
            Ok(())
        } else {
            Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate",
                "over the key_management limit",
            ))
        }
    }

    async fn owned_key(
        self: &Arc<Self>,
        headers: &HeaderMap,
        peer: SocketAddr,
        id: &str,
    ) -> Result<[u8; 16], ApiError> {
        let account = self.page_account(headers, peer, Scope::Trade).await?;
        let none = || ApiError::new(StatusCode::NOT_FOUND, "not_found", "no such key");
        let key = key_id(id).ok_or_else(none)?;
        let owner = self
            .bounded("the key store is unavailable", self.keys.owner(key))
            .await?;
        if owner != Some(account) {
            return Err(none());
        }
        Ok(key)
    }
}

fn key_id(hex: &str) -> Option<[u8; 16]> {
    if hex.len() != 32
        || !hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let mut id = [0_u8; 16];
    for (b, pair) in id.iter_mut().zip(hex.as_bytes().chunks(2)) {
        *b = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(id)
}

async fn uncached_response(r: Response) -> Response {
    uncached(r)
}

fn uncached(mut r: Response) -> Response {
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    r
}

impl AppState {
    fn generation_id(&self) -> u128 {
        u128::from_str_radix(&self.generation, 16).unwrap_or_default()
    }

    fn keys_answer(&self, mut body: Value) -> Response {
        if let Some(fields) = body.as_object_mut() {
            fields.insert(
                "watermark".to_owned(),
                position_json(self.acknowledged(), &self.generation),
            );
            fields.insert("generation".to_owned(), json!(self.generation));
        }
        uncached((StatusCode::OK, Json(body)).into_response())
    }
}

const fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Read => "read",
        Scope::Trade => "trade",
        Scope::Withdraw => "withdraw",
    }
}

const fn state_name(state: KeyState) -> &'static str {
    match state {
        KeyState::Creating => "creating",
        KeyState::Active => "active",
        KeyState::Suspended => "suspended",
        KeyState::Revoked => "revoked",
    }
}

async fn keys_list(State(st): Shared, ConnectInfo(peer): Peer, headers: HeaderMap) -> Response {
    let account = match st.page_account(&headers, peer, Scope::Read).await {
        Ok(a) => a,
        Err(e) => return st.error(e),
    };
    match st
        .bounded("the key store is unavailable", st.keys.list(account))
        .await
    {
        Ok(keys) => {
            let keys: Vec<Value> = keys
                .iter()
                .map(|k| {
                    json!({
                        "id": signing::hex(&k.id),
                        "scope": scope_name(if k.permissions.can_trade() { Scope::Trade } else { Scope::Read }),
                        "permissions": k.permissions.names(),
                        "withdraw": k.permissions.can_withdraw(),
                        "ranges": k.ranges.iter().map(ToString::to_string).collect::<Vec<_>>(),
                        "state": state_name(k.state),
                        "addresses": k.addresses.iter().map(ToString::to_string).collect::<Vec<_>>(),
                        "pending": k.pending.as_ref().map(|(permissions, ranges)| json!({
                            "permissions": permissions.names(),
                            "withdraw": permissions.can_withdraw(),
                            "ranges": ranges.iter().map(ToString::to_string).collect::<Vec<_>>(),
                        })),
                    })
                })
                .collect();
            st.keys_answer(json!({"keys": keys}))
        }
        Err(e) => st.error(e),
    }
}

fn key_form(body: &[u8]) -> Result<(Scope, Vec<IpNet>), ApiError> {
    let bad = |m: &str| ApiError::new(StatusCode::BAD_REQUEST, "body", m);
    let v: Value = serde_json::from_slice(body).map_err(|_e| bad("the body is not JSON"))?;
    let fields = v.as_object().ok_or_else(|| bad("a key is a JSON object"))?;
    if fields.len() != 2 || !fields.contains_key("scope") || !fields.contains_key("ranges") {
        return Err(bad(
            "a key names its scope and its ranges, and nothing else",
        ));
    }
    let scope = match v["scope"].as_str() {
        Some("read") => Scope::Read,
        Some("trade") => Scope::Trade,
        _ => return Err(bad("a key's scope is read or trade")),
    };
    let ranges = v["ranges"]
        .as_array()
        .ok_or_else(|| bad("a key's ranges are a list"))?
        .iter()
        .map(|r| r.as_str().and_then(|r| r.parse::<IpNet>().ok()))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| bad("each range is an address range, such as 203.0.113.0/24"))?;
    Ok((scope, ranges))
}

async fn keys_make(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    uncached(keys_make_inner(st, peer, headers, body).await)
}

async fn keys_make_inner(
    st: Arc<AppState>,
    peer: SocketAddr,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let account = match st.page_account(&headers, peer, Scope::Trade).await {
        Ok(a) => a,
        Err(e) => return st.error(e),
    };
    if let Err(e) = st.take_key_management(account) {
        return st.error(e);
    }
    if let Err(e) = st.gate() {
        return st.error(e);
    }
    let guest = match st.guest_trade(account).await {
        Ok(guest) => guest,
        Err(error) => return st.error(error),
    };
    if !st.config.make_keys && guest.is_none() {
        return production_make(&st, account, &body).await;
    }
    let (scope, ranges) = match key_form(&body) {
        Ok(f) => f,
        Err(e) => return st.error(e),
    };
    if guest.is_some() {
        match st.bounded(STORE, st.keys.list(account)).await {
            Ok(keys) if keys.iter().any(|key| key.state != KeyState::Revoked) => {
                return st.error(ApiError::new(
                    StatusCode::CONFLICT,
                    "state",
                    "the guest already has an API key",
                ));
            }
            Ok(_) => (),
            Err(error) => return st.error(error),
        }
    }
    match st
        .bounded(
            "the key store is unavailable",
            st.keys.create_active(account, scope, &ranges),
        )
        .await
    {
        Ok((id, secret)) => {
            st.keys_answer(json!({"id": signing::hex(&id), "secret": signing::hex(&secret)}))
        }
        Err(e) => st.error(e),
    }
}

fn production_form(body: &[u8]) -> Result<([u8; 16], Permissions, Vec<IpNet>), ApiError> {
    let bad = || {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "body",
            "invalid production key request",
        )
    };
    let v: Value = serde_json::from_slice(body).map_err(|_error| bad())?;
    let fields = v.as_object().ok_or_else(bad)?;
    if fields.len() != 4
        || !["operation_id", "permissions", "ip_ranges", "withdraw"]
            .iter()
            .all(|k| fields.contains_key(*k))
    {
        return Err(bad());
    }
    let operation = v["operation_id"]
        .as_str()
        .and_then(|value| key_id(&value.to_ascii_lowercase()))
        .ok_or_else(bad)?;
    let names = v["permissions"]
        .as_array()
        .ok_or_else(bad)?
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()
        .ok_or_else(bad)?;
    let permissions = Permissions::new(&names).map_err(|_error| bad())?;
    if v["withdraw"].as_bool() != Some(permissions.can_withdraw()) {
        return Err(bad());
    }
    let ranges = v["ip_ranges"]
        .as_array()
        .ok_or_else(bad)?
        .iter()
        .map(|r| r.as_str().and_then(|s| s.parse().ok()))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(bad)?;
    Ok((operation, permissions, ranges))
}

async fn production_make(st: &Arc<AppState>, account: AccountId, body: &[u8]) -> Response {
    let (operation, permissions, ranges) = match production_form(body) {
        Ok(form) => form,
        Err(e) => return st.error(e),
    };
    let made = match st
        .bounded(
            "the key store is unavailable",
            st.keys
                .create_production(account, operation, permissions, &ranges),
        )
        .await
    {
        Ok(made) => made,
        Err(e) => return st.error(e),
    };
    let id = signing::hex(&made.id);
    if !made.inserted {
        return (
            StatusCode::OK,
            Json(json!({"key_id": id, "state": state_name(made.state)})),
        )
            .into_response();
    }
    st.provision(made.id);
    let delivery = async {
        loop {
            if st.keys.consume_delivery(made.id).await? {
                return Ok::<_, KeyError>(true);
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls the key store each tick until the new key's delivery is consumed"
            )]
            tokio::time::sleep(fbx_budget::TICK).await;
        }
    };
    if matches!(
        tokio::time::timeout(fbx_budget::KEY_DELIVERY_WAIT, delivery).await,
        Ok(Ok(true))
    ) && let Some(secret) = made.secret
    {
        return (
            StatusCode::CREATED,
            Json(json!({"key_id": id, "state": "active", "secret": signing::hex(&secret)})),
        )
            .into_response();
    }
    let state = st
        .bounded("the key store is unavailable", st.keys.list(account))
        .await
        .ok()
        .and_then(|keys| keys.into_iter().find(|key| key.id == made.id))
        .map_or(made.state, |key| key.state);
    (
        StatusCode::ACCEPTED,
        Json(json!({"key_id": id, "state": state_name(state)})),
    )
        .into_response()
}

fn scopes_form(body: &[u8]) -> Result<(Permissions, Vec<IpNet>), ApiError> {
    let bad = || ApiError::new(StatusCode::BAD_REQUEST, "body", "invalid key request");
    let mut form: Value = serde_json::from_slice(body).map_err(|_error| bad())?;
    let fields = form.as_object_mut().ok_or_else(bad)?;
    if fields.contains_key("operation_id") {
        return Err(bad());
    }
    fields.insert(
        "operation_id".into(),
        json!("00000000000000000000000000000000"),
    );
    let encoded = serde_json::to_vec(&form).map_err(|_error| bad())?;
    let (_, permissions, mut ranges) = production_form(&encoded)?;
    ranges.sort_unstable_by_key(ToString::to_string);
    ranges.dedup();
    Ok((permissions, ranges))
}

async fn key_scopes(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    uncached(key_scopes_inner(st, peer, id, headers, body).await)
}

async fn key_scopes_inner(
    st: Arc<AppState>,
    peer: SocketAddr,
    id: String,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let account = match st.page_account(&headers, peer, Scope::Trade).await {
        Ok(a) => a,
        Err(e) => return st.error(e),
    };
    if let Err(e) = st.take_key_management(account) {
        return st.error(e);
    }
    let Some(key) = key_id(&id) else {
        return st.error(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "no such key",
        ));
    };
    if let Err(e) = st.gate() {
        return st.error(e);
    }
    let (permissions, ranges) = match scopes_form(&body) {
        Ok(v) => v,
        Err(e) => return st.error(e),
    };
    let guest = match st.guest_trade(account).await {
        Ok(guest) => guest,
        Err(error) => return st.error(error),
    };
    if guest.is_some() && permissions.can_withdraw() {
        return st.error(ApiError::new(
            StatusCode::FORBIDDEN,
            "scope",
            "guest keys are for test-money trading",
        ));
    }
    match st
        .bounded(
            "the key store is unavailable",
            st.keys.begin_scopes(key, account, permissions, &ranges),
        )
        .await
    {
        Ok(true) => (),
        Ok(false) => {
            return st.error(ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "no such key",
            ));
        }
        Err(e) => return st.error(e),
    }
    st.change_scopes(crate::keys::PendingChange {
        id: key,
        account,
        kind: "scopes".into(),
        position: None,
        permissions: permissions
            .names()
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        ranges: ranges.iter().map(ToString::to_string).collect(),
    });
    let delivery = async {
        loop {
            if !st
                .keys
                .pending_changes()
                .await?
                .iter()
                .any(|row| row.id == key && row.kind == "scopes")
            {
                return Ok::<_, KeyError>(());
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls the key store each tick until the scope change is pending"
            )]
            tokio::time::sleep(fbx_budget::TICK).await;
        }
    };
    let archived = matches!(
        tokio::time::timeout(fbx_budget::KEY_DELIVERY_WAIT, Box::pin(delivery)).await,
        Ok(Ok(()))
    );
    let status = if archived {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    (status, Json(json!({"key_id": id, "permissions": permissions.names(), "ip_ranges": ranges.iter().map(ToString::to_string).collect::<Vec<_>>(), "withdraw": permissions.can_withdraw()}))).into_response()
}

async fn key_revoke(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let account = match st.page_account(&headers, peer, Scope::Trade).await {
        Ok(account) => account,
        Err(e) => return st.error(e),
    };
    if let Err(e) = st.take_key_management(account) {
        return st.error(e);
    }
    let Some(key) = key_id(&id) else {
        return st.error(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "no such key",
        ));
    };
    if let Err(e) = st.gate() {
        return st.error(e);
    }
    match st
        .bounded(
            "the key store is unavailable",
            st.keys.begin_revoke(key, account),
        )
        .await
    {
        Ok(Some(true)) => st.revoke(key, account, None),
        Ok(Some(false)) => (),
        Ok(None) => {
            return st.error(ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "no such key",
            ));
        }
        Err(e) => return st.error(e),
    }
    let delivery = async {
        loop {
            if !st
                .keys
                .pending_changes()
                .await?
                .iter()
                .any(|row| row.id == key && row.kind == "revoke")
            {
                return Ok::<_, KeyError>(());
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "polls the key store each tick until the revoke is pending"
            )]
            tokio::time::sleep(fbx_budget::TICK).await;
        }
    };
    if matches!(
        tokio::time::timeout(fbx_budget::KEY_DELIVERY_WAIT, Box::pin(delivery)).await,
        Ok(Ok(()))
    ) {
        st.keys_answer(json!({"done": true}))
    } else {
        (StatusCode::ACCEPTED, Json(json!({"done": false}))).into_response()
    }
}

async fn key_confirm(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let account = match st.page_account(&headers, peer, Scope::Trade).await {
        Ok(account) => account,
        Err(e) => return st.error(e),
    };
    if let Err(e) = st.take_key_management(account) {
        return st.error(e);
    }
    let Some(key) = key_id(&id) else {
        return st.error(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "no such key",
        ));
    };
    match st
        .bounded("the key store is unavailable", st.keys.owner(key))
        .await
    {
        Ok(Some(owner)) if owner == account => (),
        Ok(_) => {
            return st.error(ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "no such key",
            ));
        }
        Err(e) => return st.error(e),
    }
    if let Err(e) = st.gate() {
        return st.error(e);
    }
    match st
        .bounded(
            "the key store is unavailable",
            st.keys.confirm(key, st.generation_id()),
        )
        .await
    {
        Ok(true) => st.keys_answer(json!({"done": true})),
        Ok(false) => st.error(ApiError::new(
            StatusCode::CONFLICT,
            "state",
            "only a suspended key is confirmed",
        )),
        Err(e) => st.error(e),
    }
}

async fn key_addresses_clear(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let key = match st.owned_key(&headers, peer, &id).await {
        Ok(k) => k,
        Err(e) => return st.error(e),
    };
    if let Err(e) = st.gate() {
        return st.error(e);
    }
    match st
        .bounded("the key store is unavailable", st.keys.clear_addresses(key))
        .await
    {
        Ok(()) => st.keys_answer(json!({"done": true})),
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
    if let Err(e) = st.gate() {
        return st.error(e);
    }
    let client = match st.client(&headers, canonical(peer.ip())) {
        Ok(client) => client,
        Err(e) => return st.error(e),
    };
    match claim_faucet(&st, account, client, false).await {
        Ok(answer) => answer,
        Err(error) => st.error(error),
    }
}

async fn claim_faucet(
    st: &Arc<AppState>,
    account: AccountId,
    client: IpAddr,
    api_guest: bool,
) -> Result<Response, ApiError> {
    let guest = st.guest_trade(account).await?;
    if guest.is_some() {
        st.guest_claim_available(account).await?;
    }
    if st
        .competition_pending
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(ApiError::unavailable(
            "the identity service is loading the competition",
        ));
    }
    let quota = if api_guest {
        None
    } else {
        let network_exempt = st
            .bounded(STORE, st.keys.faucet_network_exempt(account.get()))
            .await?;
        if !network_exempt
            && st.config.open_registration
            && let Err(wait) = st.feedback.take_faucet(client)
        {
            let retry_after = wait.map(|wait| {
                let round_up = u64::from(wait.subsec_nanos() != 0);
                wait.as_secs().saturating_add(round_up)
            });
            let message = retry_after.map_or_else(
                || "too many faucet claims from your network; try again later".to_owned(),
                |wait| {
                    format!("too many faucet claims from your network; try again in {wait} seconds")
                },
            );
            return Err(ApiError {
                retry_after,
                ..ApiError::new(StatusCode::TOO_MANY_REQUESTS, "faucet_rate", message)
            });
        }
        Some(reserve_faucet_quota(st, account, client, network_exempt).await?)
    };
    if guest.is_some()
        && let Err(error) = st.guest_claim_reserve(account).await
    {
        if !api_guest {
            give_back_later(st, Count::Faucet);
            return_faucet_quota_later(st, quota);
        }
        return Err(error);
    }
    let answered = st
        .write_after_open(account, Request::Faucet(account, 0))
        .await;
    let paid = answered.as_ref().is_ok_and(|a| a.status.is_success());
    let unknown = answered.as_ref().map_or_else(
        |fail| matches!(fail, Fail::Pending),
        |a| a.unavailable.is_some(),
    );
    if !paid && !unknown {
        if guest.is_some() {
            st.guest_claim_return(account).await;
        }
        if !api_guest {
            give_back_later(st, Count::Faucet);
            return_faucet_quota_later(st, quota);
        }
    }
    Ok(st.answer(answered?))
}

async fn reserve_faucet_quota(
    st: &Arc<AppState>,
    account: AccountId,
    client: IpAddr,
    network_exempt: bool,
) -> Result<crate::competition::FaucetQuota, ApiError> {
    let quota = st
        .bounded(
            STORE,
            st.keys
                .take_faucet_quota(account.get(), client, network_exempt),
        )
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "faucet_rate",
                "too many faucet claims from your network or sign-in address; try again later",
            )
        })?;
    match st
        .bounded(
            STORE,
            st.keys
                .take_daily(Count::Faucet, st.config.daily.faucet_claims),
        )
        .await
    {
        Ok(true) => Ok(quota),
        Ok(false) => {
            return_faucet_quota_later(st, Some(quota));
            Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "faucet_paused",
                "the faucet has paid its limit for today; try again tomorrow",
            ))
        }
        Err(error) => {
            return_faucet_quota_later(st, Some(quota));
            Err(error)
        }
    }
}

fn return_faucet_quota_later(st: &Arc<AppState>, quota: Option<crate::competition::FaucetQuota>) {
    if let Some(quota) = quota {
        let state = Arc::clone(st);
        tokio::spawn(async move {
            let _ = state
                .bounded(STORE, state.keys.return_faucet_quota(&quota))
                .await;
        });
    }
}

fn give_back_later(st: &Arc<AppState>, count: Count) {
    let state = Arc::clone(st);
    tokio::spawn(async move {
        let _ = state
            .bounded(STORE, state.keys.give_back_daily(count))
            .await;
    });
}

async fn signed_in_identity(st: &Arc<AppState>, headers: &HeaderMap) -> Option<String> {
    let sessions = st.config.sessions.as_ref()?;
    if !headers.contains_key(header::COOKIE) {
        return None;
    }
    st.session(sessions, headers)
        .await
        .ok()
        .map(|(_, identity)| identity)
}

fn feedback_refused(words: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "feedback", words)
}

fn feedback_sent(body: &[u8]) -> Result<(String, bool, String), ApiError> {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let exact = ["message", "may_reply", "view"]
        .iter()
        .all(|name| v.get(name).is_some())
        && v.as_object().is_some_and(|fields| fields.len() == 3);
    let (true, Some(message), Some(may_reply), Some(view)) = (
        exact,
        v.get("message").and_then(Value::as_str),
        v.get("may_reply").and_then(Value::as_bool),
        v.get("view").and_then(Value::as_str),
    ) else {
        return Err(feedback_refused(
            "send a message, whether we may reply, and the page you were on",
        ));
    };
    let message = match crate::support::clean_message(message) {
        Ok(message) => message,
        Err(unfit) => return Err(feedback_refused(unfit.words())),
    };
    if !crate::support::view_ok(view) {
        return Err(feedback_refused("the page you were on is not one we know"));
    }
    Ok((message.to_owned(), may_reply, view.to_owned()))
}

async fn feedback(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(e) = st.leased() {
        return st.error(e);
    }
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"));
    if !json {
        return st.error(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "feedback",
            "feedback is sent as JSON",
        ));
    }
    let client = match st.client(&headers, canonical(peer.ip())) {
        Ok(client) => client,
        Err(e) => return st.error(e),
    };
    if !st.take_peer(client) {
        return st.error(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate",
            format!(
                "over {} requests a second from one address",
                st.config.peer_requests_per_second
            ),
        ));
    }
    let (message, may_reply, view) = match feedback_sent(&body) {
        Ok(sent) => sent,
        Err(e) => return st.error(e),
    };
    let identity = signed_in_identity(&st, &headers).await;
    note_signed_in_account(&st, identity.as_deref()).await;
    if !st.feedback.take(client, identity.as_deref()) {
        return st.error(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "feedback_rate",
            "you have sent a lot of feedback; try again in an hour",
        ));
    }
    let day = st.config.daily.feedback;
    let counted = identity.is_none();
    if counted {
        match st
            .bounded(STORE, st.keys.take_daily(Count::Feedback, day))
            .await
        {
            Ok(true) => (),
            Ok(false) => {
                return st.error(ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "feedback_paused",
                    "feedback is paused for today; try again tomorrow",
                ));
            }
            Err(e) => return st.error(e),
        }
    }
    let agent = crate::support::clean_agent(
        headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok()),
    );
    let stored = st
        .bounded(
            STORE,
            st.keys.add_feedback(&crate::support::NewFeedback {
                identity: identity.as_deref(),
                view: &view,
                agent: &agent,
                message: &message,
                may_reply,
            }),
        )
        .await;
    match stored {
        Ok(_) => Json(json!({"received": true})).into_response(),
        Err(e) => {
            if counted {
                give_back_later(&st, Count::Feedback);
            }
            st.error(e)
        }
    }
}

fn page_error_refused(words: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "page_error", words)
}

fn page_error_sent(body: &[u8]) -> Result<(String, String, Option<i32>, Option<String>), ApiError> {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let exact = ["message", "status", "code", "view"]
        .iter()
        .all(|name| v.get(name).is_some())
        && v.as_object().is_some_and(|fields| fields.len() == 4);
    let (true, Some(message), Some(view), Some(status), Some(code)) = (
        exact,
        v.get("message").and_then(Value::as_str),
        v.get("view").and_then(Value::as_str),
        v.get("status"),
        v.get("code"),
    ) else {
        return Err(page_error_refused(
            "send the message, the page you were on, the status and the code",
        ));
    };
    let message = match crate::support::clean_message(message) {
        Ok(message) => message.to_owned(),
        Err(crate::support::Unfit::Empty) => return Err(page_error_refused("say what went wrong")),
        Err(crate::support::Unfit::TooLong) => {
            return Err(page_error_refused(
                "a page error is 2,000 characters at most",
            ));
        }
        Err(crate::support::Unfit::Markup) => {
            return Err(page_error_refused(
                "a page error cannot contain < or > or control characters",
            ));
        }
    };
    if !crate::support::view_ok(view) {
        return Err(page_error_refused(
            "the page you were on is not one we know",
        ));
    }
    let status = if status.is_null() {
        None
    } else {
        let n = status
            .as_i64()
            .filter(|n| (0..=599).contains(n))
            .ok_or_else(|| {
                page_error_refused("the status is a whole number from 0 to 599 or null")
            })?;
        Some(i32::try_from(n).map_err(|_e| {
            page_error_refused("the status is a whole number from 0 to 599 or null")
        })?)
    };
    let code = if code.is_null() {
        None
    } else {
        Some(
            code.as_str()
                .filter(|c| crate::support::code_ok(c))
                .ok_or_else(|| {
                    page_error_refused("the code is lower-case letters, digits and _ or null")
                })?
                .to_owned(),
        )
    };
    Ok((message, view.to_owned(), status, code))
}

async fn page_error(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(e) = st.leased() {
        return st.error(e);
    }
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"));
    if !json {
        return st.error(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "page_error",
            "page errors are sent as JSON",
        ));
    }
    let client = match st.client(&headers, canonical(peer.ip())) {
        Ok(client) => client,
        Err(e) => return st.error(e),
    };
    if !st.take_peer(client) {
        return st.error(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate",
            format!(
                "over {} requests a second from one address",
                st.config.peer_requests_per_second
            ),
        ));
    }
    let (message, view, status, code) = match page_error_sent(&body) {
        Ok(sent) => sent,
        Err(e) => return st.error(e),
    };
    let identity = signed_in_identity(&st, &headers).await;
    note_signed_in_account(&st, identity.as_deref()).await;
    if !st.feedback.take(client, identity.as_deref()) {
        return st.error(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "page_error_rate",
            "you have sent a lot of page errors; try again in an hour",
        ));
    }
    let day = st.config.daily.feedback;
    let counted = identity.is_none();
    if counted {
        match st
            .bounded(STORE, st.keys.take_daily(Count::Feedback, day))
            .await
        {
            Ok(true) => (),
            Ok(false) => {
                return st.error(ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "page_error_paused",
                    "page errors are paused for today; try again tomorrow",
                ));
            }
            Err(e) => return st.error(e),
        }
    }
    let stored = st
        .bounded(
            STORE,
            st.keys.add_page_error(&crate::support::NewPageError {
                identity: identity.as_deref(),
                view: &view,
                status,
                code: code.as_deref(),
                message: &message,
            }),
        )
        .await;
    match stored {
        Ok(_) => Json(json!({"received": true})).into_response(),
        Err(e) => {
            if counted {
                give_back_later(&st, Count::Feedback);
            }
            st.error(e)
        }
    }
}

async fn history(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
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
    let Ok(Query(q)) = query else {
        return st.error(SignError::Target.into());
    };
    let page = history_page(&st, account, &q).await;
    if let Err(e) = st.gate() {
        return st.error(e);
    }
    match page {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => st.error(e),
    }
}

fn query_number(q: &HashMap<String, String>, name: &str) -> Result<Option<u64>, ApiError> {
    let Some(raw) = q.get(name) else {
        return Ok(None);
    };
    let n: u64 = raw.parse().map_err(|_e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "range",
            format!("{name} is a whole number from 0 to 2^53 - 1"),
        )
    })?;
    if n > MAX_JSON_INT {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "range",
            format!("{name} is above 2^53 - 1"),
        ));
    }
    Ok(Some(n))
}

impl AppState {
    /// Runs one database call under the config's lookup bound, answering `what` as unavailable
    /// if it fails or runs out.
    async fn bounded<T, E: 'static>(
        &self,
        what: &'static str,
        call: impl Future<Output = Result<T, E>>,
    ) -> Result<T, ApiError> {
        match tokio::time::timeout(self.config.lookup_bound, call).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => {
                let error: &dyn std::any::Any = &error;
                if matches!(
                    error.downcast_ref::<KeyError>(),
                    Some(
                        KeyError::WithdrawNeedsRange
                            | KeyError::InvalidPermission(_)
                            | KeyError::InvalidRange(_),
                    )
                ) {
                    Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "permissions",
                        "invalid key permissions or ranges",
                    ))
                } else if matches!(error.downcast_ref::<KeyError>(), Some(KeyError::Revoked)) {
                    Err(ApiError::new(
                        StatusCode::CONFLICT,
                        "revoked",
                        "key is revoked",
                    ))
                } else if matches!(error.downcast_ref::<KeyError>(), Some(KeyError::Pending)) {
                    Err(ApiError::new(
                        StatusCode::CONFLICT,
                        "pending",
                        "key change is pending",
                    ))
                } else if matches!(error.downcast_ref::<KeyError>(), Some(KeyError::Conflict)) {
                    Err(ApiError::new(
                        StatusCode::CONFLICT,
                        "conflict",
                        "operation id names a different request",
                    ))
                } else if error
                    .downcast_ref::<KeyError>()
                    .is_some_and(KeyError::is_stopped)
                {
                    Err(ApiError::stopped())
                } else {
                    Err(ApiError::unavailable(what))
                }
            }
            _ => Err(ApiError::unavailable(what)),
        }
    }
}

async fn generation_at(st: &AppState, seq: i64) -> Result<Option<String>, ApiError> {
    Ok(st
        .bounded(
            "the journal is unavailable",
            st.journal
                .query_opt("SELECT generation FROM journal WHERE seq = $1", &[&seq]),
        )
        .await?
        .map(|row| signing::hex(&row.get::<_, Vec<u8>>(0))))
}

async fn recovery_point(st: &AppState, seq: i64) -> Result<Option<Value>, ApiError> {
    let row = st
        .bounded(
            "the journal is unavailable",
            st.journal.query_opt(RECOVERY_SQL, &[&seq]),
        )
        .await?;
    Ok(row
        .map(|r| json!({"gen": signing::hex(&r.get::<_, Vec<u8>>(1)), "seq": r.get::<_, i64>(0)})))
}

async fn history_page(
    st: &AppState,
    account: AccountId,
    q: &HashMap<String, String>,
) -> Result<Value, ApiError> {
    st.gate()?;
    let from_gen = q
        .get("from_gen")
        .ok_or_else(|| bad_body("from_gen is missing"))?
        .clone();
    if from_gen.len() != 32
        || !from_gen
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "range",
            "from_gen is 32 lower-case hex",
        ));
    }
    let from_seq = query_number(q, "from_seq")?.ok_or_else(|| bad_body("from_seq is missing"))?;
    let limit = query_number(q, "limit")?
        .unwrap_or(PAGE_MAX)
        .clamp(1, PAGE_MAX);
    let from_seq = i64::try_from(from_seq).unwrap_or(i64::MAX);
    let limit = i64::try_from(limit).unwrap_or(1);
    let acknowledged = st.acknowledged();
    let watermark = position_json(acknowledged, &st.generation);
    let last = acknowledged.map_or(0, |p| i64::try_from(p.seq()).unwrap_or(i64::MAX));
    let orphaned = match generation_at(st, from_seq).await? {
        Some(generation) => generation != from_gen,
        None => from_gen != st.generation,
    };
    if orphaned {
        return Err(match recovery_point(st, from_seq).await? {
            Some(recovery) => ApiError::new(
                StatusCode::CONFLICT,
                "off_chain",
                "that position is not on the active chain",
            )
            .with("recovery", recovery),
            None => ApiError::new(
                StatusCode::BAD_REQUEST,
                "range",
                "from_gen is not the generation at that position",
            ),
        });
    }
    let rows = st
        .bounded(
            "the journal is unavailable",
            st.journal.query(
                HISTORY_SQL,
                &[&from_seq, &last, &format!("{:032x}", account.get()), &limit],
            ),
        )
        .await?;
    let mut entries = Vec::with_capacity(rows.len());
    let mut after = None;
    for row in rows {
        let seq: i64 = row.get(0);
        let line: String = row.get(1);
        let record: Value = serde_json::from_str(&line)
            .map_err(|_e| ApiError::unavailable("the journal is unavailable"))?;
        entries.push(json!({
            "position": {"gen": record.get("gen"), "seq": seq},
            "time": record.get("time"),
            "kind": record.get("kind"),
            "body": record.get("body"),
        }));
        after = Some(seq.saturating_add(1));
    }
    let next = match after {
        None => Value::Null,
        Some(seq) => {
            let generation = generation_at(st, seq)
                .await?
                .unwrap_or_else(|| st.generation.clone());
            json!({"gen": generation, "seq": seq})
        }
    };
    Ok(json!({
        "entries": entries,
        "next": next,
        "watermark": watermark,
        "generation": st.generation,
    }))
}

fn public_no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

fn public_limit(st: &AppState, headers: &HeaderMap, ip: IpAddr) -> Result<(), ApiError> {
    let client = st.client(headers, canonical(ip))?;
    if st.take_peer(client) {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate",
            format!(
                "over {} requests a second from one address",
                st.config.peer_requests_per_second
            ),
        ))
    }
}

fn page_params(q: &HashMap<String, String>) -> Result<(u64, Option<u64>), ApiError> {
    let limit = query_number(q, "limit")?
        .unwrap_or(PAGE_DEFAULT)
        .clamp(1, PAGE_MAX);
    let before = query_number(q, "before")?;
    Ok((limit, before))
}

fn upper_bound(cap: u64, before: Option<u64>) -> Option<i64> {
    let upper = match before {
        Some(0) => return None,
        Some(before) => cap.min(before.saturating_sub(1)),
        None => cap,
    };
    (upper > 0).then(|| i64::try_from(upper).unwrap_or(i64::MAX))
}

fn page_next(more: bool, last: Option<u64>) -> Value {
    if more {
        last.map_or(Value::Null, |seq| json!(seq))
    } else {
        Value::Null
    }
}

async fn trades(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> Response {
    match trades_answer(&st, &headers, peer.ip(), query).await {
        Ok(v) => public_no_store((StatusCode::OK, Json(v)).into_response()),
        Err(e) => public_no_store(st.error(e)),
    }
}

async fn trades_answer(
    st: &AppState,
    headers: &HeaderMap,
    ip: IpAddr,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> Result<Value, ApiError> {
    st.gate()?;
    public_limit(st, headers, ip)?;
    let Ok(Query(q)) = query else {
        return Err(bad_body("invalid query"));
    };
    let (limit, before) = page_params(&q)?;
    let Some(upper) = upper_bound(st.public_cap_seq(), before) else {
        return Ok(json!({
            "trades": [],
            "next": Value::Null,
            "watermark": position_json(st.acknowledged(), &st.generation),
            "generation": st.generation,
        }));
    };
    let fetch = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
    let rows = st
        .bounded(
            "the journal is unavailable",
            st.journal
                .query(TRADES_SQL, &[&upper, &fetch, &None::<&str>]),
        )
        .await?;
    let keep = usize::try_from(limit).unwrap_or(usize::MAX);
    let more = rows.len() > keep;
    let mut trades = Vec::new();
    let mut last = None;
    for row in rows.iter().take(keep) {
        let seq = u64::try_from(row.get::<_, i64>(0))
            .map_err(|_e| ApiError::unavailable("the journal is unavailable"))?;
        let line: String = row.get(1);
        let record: Value = serde_json::from_str(&line)
            .map_err(|_e| ApiError::unavailable("the journal is unavailable"))?;
        let body = &record["body"];
        let price = body["price"]
            .as_u64()
            .ok_or_else(|| ApiError::unavailable("the journal is unavailable"))?;
        let volume = body["volume"]
            .as_str()
            .ok_or_else(|| ApiError::unavailable("the journal is unavailable"))?;
        let time = record["time"]
            .as_str()
            .ok_or_else(|| ApiError::unavailable("the journal is unavailable"))?;
        let generation = record["gen"]
            .as_str()
            .ok_or_else(|| ApiError::unavailable("the journal is unavailable"))?;
        let batch_gen = body["batch_gen"]
            .as_str()
            .ok_or_else(|| ApiError::unavailable("the journal is unavailable"))?;
        let batch_seq = body["batch_seq"]
            .as_u64()
            .ok_or_else(|| ApiError::unavailable("the journal is unavailable"))?;
        trades.push(json!({
            "position": {"gen": generation, "seq": seq},
            "batch": {"gen": batch_gen, "seq": batch_seq},
            "time": time,
            "price": price,
            "volume": volume,
        }));
        last = Some(seq);
    }
    Ok(json!({
        "trades": trades,
        "next": page_next(more, last),
        "watermark": position_json(st.acknowledged(), &st.generation),
        "generation": st.generation,
    }))
}

async fn ticker(State(st): Shared, ConnectInfo(peer): Peer, headers: HeaderMap) -> Response {
    match ticker_answer(&st, &headers, peer.ip()).await {
        Ok(v) => public_no_store((StatusCode::OK, Json(v)).into_response()),
        Err(e) => public_no_store(st.error(e)),
    }
}

async fn ticker_answer(st: &AppState, headers: &HeaderMap, ip: IpAddr) -> Result<Value, ApiError> {
    st.gate()?;
    public_limit(st, headers, ip)?;
    let (now, fault) = (st.band.wall)();
    if fault {
        return Err(ApiError::down(Unavailable::Clock, "clock"));
    }
    let day = u64::try_from(fbx_budget::CANDLE_1D_MICROS).expect("a positive day");
    let since = crate::internal_protocol::time_text(fbx_journal::UtcMicros::new(
        now.get().saturating_sub(day),
    ));
    let as_of = crate::internal_protocol::time_text(now);
    let rows = match upper_bound(st.public_cap_seq(), None) {
        Some(upper) => {
            let fetch = TICKER_CLEAR_LIMIT + 1;
            st.bounded(
                "the journal is unavailable",
                st.journal.query(TRADES_SQL, &[&upper, &fetch, &since]),
            )
            .await?
        }
        None => Vec::new(),
    };
    let unavailable = || ApiError::unavailable("the journal is unavailable");
    let mut last = Value::Null;
    let mut previous_price = None;
    let mut high = None;
    let mut low = None;
    let mut volume_lots = 0_u128;
    let mut volume_microusdt = 0_u128;
    let mut batches = 0_u64;
    for row in &rows {
        let line: String = row.get(1);
        let record: Value = serde_json::from_str(&line).map_err(|_e| unavailable())?;
        let time = record["time"].as_str().ok_or_else(unavailable)?;
        if time > as_of.as_str() {
            continue;
        }
        let price = record["body"]["price"].as_u64().ok_or_else(unavailable)?;
        if last.is_null() {
            last = json!({"price": price, "time": time});
        }
        if time <= since.as_str() {
            previous_price = Some(price);
            break;
        }
        let lots = record["body"]["volume"]
            .as_str()
            .ok_or_else(unavailable)?
            .parse::<u128>()
            .map_err(|_e| unavailable())?;
        high = Some(high.map_or(price, |p: u64| p.max(price)));
        low = Some(low.map_or(price, |p: u64| p.min(price)));
        batches = batches.saturating_add(1);
        volume_lots = volume_lots.saturating_add(lots);
        volume_microusdt = volume_microusdt.saturating_add(lots.saturating_mul(u128::from(price)));
    }
    let complete = previous_price.is_some()
        || i64::try_from(rows.len()).is_ok_and(|count| count <= TICKER_CLEAR_LIMIT);
    Ok(json!({
        "as_of": as_of,
        "since": since,
        "last": last,
        "day": complete.then(|| json!({
            "high": high,
            "low": low,
            "volume_lots": volume_lots.to_string(),
            "volume_microusdt": volume_microusdt.to_string(),
            "batches": batches,
            "previous_price": previous_price,
        })),
        "watermark": position_json(st.acknowledged(), &st.generation),
        "generation": st.generation,
    }))
}

async fn candles(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> Response {
    match candles_answer(&st, &headers, peer.ip(), query).await {
        Ok(v) => public_no_store((StatusCode::OK, Json(v)).into_response()),
        Err(e) => public_no_store(st.error(e)),
    }
}

async fn candles_answer(
    st: &AppState,
    headers: &HeaderMap,
    ip: IpAddr,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> Result<Value, ApiError> {
    st.gate()?;
    public_limit(st, headers, ip)?;
    let Ok(Query(q)) = query else {
        return Err(bad_body("invalid query"));
    };
    let raw = q
        .get("interval")
        .cloned()
        .ok_or_else(|| bad_body("interval is missing"))?;
    let interval = if raw == INTERVAL_1M {
        fbx_budget::CANDLE_1M_MICROS
    } else if raw == INTERVAL_5M {
        fbx_budget::CANDLE_5M_MICROS
    } else if raw == INTERVAL_1H {
        fbx_budget::CANDLE_1H_MICROS
    } else if raw == INTERVAL_1D {
        fbx_budget::CANDLE_1D_MICROS
    } else {
        return Err(bad_body("interval is 1m, 5m, 1h or 1d"));
    };
    let (limit, before) = page_params(&q)?;
    let Some(upper) = upper_bound(st.public_cap_seq(), before) else {
        return Ok(json!({
            "interval": raw,
            "candles": [],
            "next": Value::Null,
            "watermark": position_json(st.acknowledged(), &st.generation),
            "generation": st.generation,
        }));
    };
    let keep = usize::try_from(limit).unwrap_or(usize::MAX);
    let (buckets, more) = candle_buckets(st, upper, interval, keep).await?;
    let mut candles = Vec::new();
    let mut last = None;
    for bucket in buckets.iter().take(keep) {
        let start = u64::try_from(bucket.start)
            .map_err(|_e| ApiError::unavailable("the journal is unavailable"))?;
        candles.push(json!({
            "start": crate::internal_protocol::time_text(fbx_journal::UtcMicros::new(start)),
            "open": bucket.open,
            "high": bucket.high,
            "low": bucket.low,
            "close": bucket.close,
            "volume": bucket.volume.to_string(),
        }));
        last = Some(
            u64::try_from(bucket.first_seq)
                .map_err(|_e| ApiError::unavailable("the journal is unavailable"))?,
        );
    }
    Ok(json!({
        "interval": raw,
        "candles": candles,
        "next": page_next(more, last),
        "watermark": position_json(st.acknowledged(), &st.generation),
        "generation": st.generation,
    }))
}

struct CandleBucket {
    start: i64,
    open: i64,
    high: i64,
    low: i64,
    close: i64,
    volume: u128,
    first_seq: i64,
}

/// The newest candles at or before `upper`, newest first, and whether older ones exist. The
/// journal is read in chunks of fills, newest first, until one more bucket than `keep` is seen
/// or the fills run out, so the work follows the buckets asked for and not the journal's length.
/// After `CANDLE_CHUNKS_MAX` chunks the bucket still open is left out of the page.
async fn candle_buckets(
    st: &AppState,
    upper: i64,
    interval: i64,
    keep: usize,
) -> Result<(Vec<CandleBucket>, bool), ApiError> {
    let unavailable = || ApiError::unavailable("the journal is unavailable");
    let mut buckets: Vec<CandleBucket> = Vec::new();
    let mut ceiling = upper;
    let mut lowest_seen = i64::MAX;
    for chunk in 0..CANDLE_CHUNKS_MAX {
        let rows = st
            .bounded(
                "the journal is unavailable",
                st.journal
                    .query(CANDLES_SQL, &[&ceiling, &CANDLE_CHUNK_FILLS]),
            )
            .await?;
        let mut fills = 0_i64;
        let mut low = None;
        for row in &rows {
            fills = row.get::<_, i64>(4);
            low = row.get::<_, Option<i64>>(5);
            let Some(seq) = row.get::<_, Option<i64>>(0) else {
                continue;
            };
            if seq >= lowest_seen {
                continue;
            }
            lowest_seen = seq;
            let time: i64 = row.try_get(1).map_err(|_e| unavailable())?;
            let price: i64 = row.try_get(2).map_err(|_e| unavailable())?;
            let volume: u128 = row
                .try_get::<_, String>(3)
                .map_err(|_e| unavailable())?
                .parse()
                .map_err(|_e| unavailable())?;
            let start = time.div_euclid(interval).saturating_mul(interval);
            match buckets.last_mut() {
                Some(bucket) if bucket.start == start => {
                    bucket.open = price;
                    bucket.high = bucket.high.max(price);
                    bucket.low = bucket.low.min(price);
                    bucket.volume = bucket.volume.saturating_add(volume);
                    bucket.first_seq = seq;
                }
                _ => buckets.push(CandleBucket {
                    start,
                    open: price,
                    high: price,
                    low: price,
                    close: price,
                    volume,
                    first_seq: seq,
                }),
            }
        }
        if buckets.len() > keep {
            return Ok((buckets, true));
        }
        let Some(low) = low.filter(|_| fills >= CANDLE_CHUNK_FILLS) else {
            return Ok((buckets, false));
        };
        if chunk.saturating_add(1) == CANDLE_CHUNKS_MAX {
            buckets.pop();
            return Ok((buckets, true));
        }
        ceiling = low.saturating_sub(1);
        if ceiling < 1 {
            return Ok((buckets, false));
        }
    }
    Ok((buckets, false))
}

async fn book(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> Response {
    match book_answer(&st, &headers, peer.ip(), query) {
        Ok(v) => public_no_store((StatusCode::OK, Json(v)).into_response()),
        Err(e) => public_no_store(st.error(e)),
    }
}

fn book_level(price: u64, size: u128) -> Value {
    json!({"price": price, "size": size.to_string()})
}

fn resting_order_json(order: &fbx_server::RestingOrder) -> Value {
    json!({
        "price": order.price.ticks(),
        "size": order.lots.get().to_string(),
        "batch": order.batch,
    })
}

fn book_answer(
    st: &AppState,
    headers: &HeaderMap,
    ip: IpAddr,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> Result<Value, ApiError> {
    st.gate()?;
    public_limit(st, headers, ip)?;
    let Ok(Query(q)) = query else {
        return Err(bad_body("invalid query"));
    };
    let depth = q
        .get("depth")
        .cloned()
        .ok_or_else(|| bad_body("depth is missing"))?;
    let depth: u8 = match depth.as_str() {
        "1" => 1,
        "2" => 2,
        "3" => 3,
        _ => return Err(bad_body("depth is 1, 2 or 3")),
    };
    let view = st.book.borrow().clone();
    let as_of = view
        .as_ref()
        .map(|view| crate::internal_protocol::time_text(view.time));
    let resting = view.map_or_else(Vec::new, |view| view.resting);
    let (bids, asks) = if depth == 3 {
        let mut bids: Vec<_> = resting
            .iter()
            .filter(|order| order.side == Side::Buy)
            .collect();
        let mut asks: Vec<_> = resting
            .iter()
            .filter(|order| order.side == Side::Sell)
            .collect();
        bids.sort_by_key(|order| {
            (
                std::cmp::Reverse(order.price.ticks()),
                order.batch,
                order.lots.get(),
            )
        });
        asks.sort_by_key(|order| (order.price.ticks(), order.batch, order.lots.get()));
        (
            bids.into_iter().map(resting_order_json).collect::<Vec<_>>(),
            asks.into_iter().map(resting_order_json).collect::<Vec<_>>(),
        )
    } else {
        let mut bid_map: BTreeMap<u64, u128> = BTreeMap::new();
        let mut ask_map: BTreeMap<u64, u128> = BTreeMap::new();
        for order in &resting {
            let map = match order.side {
                Side::Buy => &mut bid_map,
                Side::Sell => &mut ask_map,
            };
            let entry = map.entry(order.price.ticks()).or_default();
            *entry = entry.saturating_add(u128::from(order.lots.get()));
        }
        let levels = if depth == 1 {
            1
        } else {
            fbx_budget::BOOK_LEVELS_SHOWN
        };
        (
            bid_map
                .iter()
                .rev()
                .take(levels)
                .map(|(price, size)| book_level(*price, *size))
                .collect::<Vec<_>>(),
            ask_map
                .iter()
                .take(levels)
                .map(|(price, size)| book_level(*price, *size))
                .collect::<Vec<_>>(),
        )
    };
    Ok(json!({
        "bids": bids,
        "asks": asks,
        "as_of": as_of,
        "watermark": position_json(st.acknowledged(), &st.generation),
        "generation": st.generation,
    }))
}

async fn fills(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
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
    let Ok(Query(q)) = query else {
        return st.error(SignError::Target.into());
    };
    match fills_answer(&st, account, &q).await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => st.error(e),
    }
}

async fn fills_answer(
    st: &AppState,
    account: AccountId,
    q: &HashMap<String, String>,
) -> Result<Value, ApiError> {
    st.gate()?;
    let (limit, before) = page_params(q)?;
    let cap = st.acknowledged().map_or(0, Position::seq);
    let empty = || {
        Ok(json!({
            "fills": [],
            "next": Value::Null,
            "watermark": position_json(st.acknowledged(), &st.generation),
            "generation": st.generation,
        }))
    };
    let Some(upper) = upper_bound(cap, before) else {
        return empty();
    };
    let fetch = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
    let owner = format!("{:032x}", account.get());
    let rows = st
        .bounded(
            "the journal is unavailable",
            st.journal.query(FILLS_SQL, &[&owner, &upper, &fetch]),
        )
        .await?;
    let keep = usize::try_from(limit).unwrap_or(usize::MAX);
    let more = rows.len() > keep;
    let mut fills = Vec::new();
    let mut last = None;
    for row in rows.iter().take(keep) {
        let seq = u64::try_from(row.get::<_, i64>(0))
            .map_err(|_e| ApiError::unavailable("the journal is unavailable"))?;
        let line: String = row.get(1);
        let arriving: bool = row.get(2);
        let record: Value = serde_json::from_str(&line)
            .map_err(|_e| ApiError::unavailable("the journal is unavailable"))?;
        let body = &record["body"];
        fills.push(json!({
            "position": {"gen": record["gen"], "seq": seq},
            "time": record["time"],
            "order": body["order"],
            "price": body["price"],
            "lots": body["lots"],
            "fee": body["fee"],
            "liquidity": if arriving { "arriving" } else { "resting" },
        }));
        last = Some(seq);
    }
    Ok(json!({
        "fills": fills,
        "next": page_next(more, last),
        "watermark": position_json(st.acknowledged(), &st.generation),
        "generation": st.generation,
    }))
}

async fn orders_history(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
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
    let Ok(Query(q)) = query else {
        return st.error(SignError::Target.into());
    };
    match orders_history_page(&st, account, &q).await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => st.error(e),
    }
}

async fn orders_history_page(
    st: &AppState,
    account: AccountId,
    q: &HashMap<String, String>,
) -> Result<Value, ApiError> {
    st.gate()?;
    let (limit, before) = page_params(q)?;
    let cap = st.acknowledged().map_or(0, Position::seq);
    let empty = || {
        Ok(json!({
            "entries": [],
            "next": Value::Null,
            "watermark": position_json(st.acknowledged(), &st.generation),
            "generation": st.generation,
        }))
    };
    let Some(upper) = upper_bound(cap, before) else {
        return empty();
    };
    let fetch = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
    let owner = format!("{:032x}", account.get());
    let rows = st
        .bounded(
            "the journal is unavailable",
            st.journal
                .query(ORDERS_HISTORY_SQL, &[&owner, &upper, &fetch]),
        )
        .await?;
    let keep = usize::try_from(limit).unwrap_or(usize::MAX);
    let more = rows.len() > keep;
    let mut entries = Vec::new();
    let mut last = None;
    for row in rows.iter().take(keep) {
        let seq = u64::try_from(row.get::<_, i64>(0))
            .map_err(|_e| ApiError::unavailable("the journal is unavailable"))?;
        let line: String = row.get(1);
        let arriving: Option<bool> = row.get(2);
        let record: Value = serde_json::from_str(&line)
            .map_err(|_e| ApiError::unavailable("the journal is unavailable"))?;
        let mut entry = json!({
            "position": {"gen": record["gen"], "seq": seq},
            "time": record["time"],
            "kind": record["kind"],
            "body": record["body"],
        });
        if record["kind"].as_str() == Some("fill") {
            entry["liquidity"] = json!(if arriving.unwrap_or(false) {
                "arriving"
            } else {
                "resting"
            });
        }
        entries.push(entry);
        last = Some(seq);
    }
    Ok(json!({
        "entries": entries,
        "next": page_next(more, last),
        "watermark": position_json(st.acknowledged(), &st.generation),
        "generation": st.generation,
    }))
}

/// The records the leaderboard folds, in sequence order, after the last one it has.
const LEADERBOARD_SQL: &str = "SELECT seq, line, hash FROM journal WHERE kind = ANY($1::text[]) \
    AND seq > $2 AND seq <= $2 + LEAST($4, $3::bigint - $2) ORDER BY seq LIMIT $4";

#[derive(Default)]
struct Leaderboard {
    settings: OnceLock<LeaderboardSettings>,
    worker: OnceLock<()>,
    view: RwLock<LeaderboardView>,
    profile_update: tokio::sync::Mutex<()>,
}

struct LeaderboardSettings {
    rules: Rules,
    journal: String,
    identity: String,
}

#[derive(Default)]
struct LeaderboardView {
    rows: [Vec<Row>; 3],
    last_week: Vec<Row>,
    league: LeagueRows,
    week_start: Option<i64>,
    profiles: HashMap<String, Profile>,
    salt: Vec<u8>,
    reference: Option<u64>,
    watermark: Option<Position>,
}

impl Leaderboard {
    fn view(&self) -> RwLockReadGuard<'_, LeaderboardView> {
        self.view.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn view_mut(&self) -> RwLockWriteGuard<'_, LeaderboardView> {
        self.view.write().unwrap_or_else(PoisonError::into_inner)
    }
}

impl LeaderboardView {
    fn rows(&self, period: Period) -> &[Row] {
        &self.rows[match period {
            Period::All => 0,
            Period::Day => 1,
            Period::Week => 2,
        }]
    }

    fn warming(&self, cap: u64) -> bool {
        self.watermark.is_none_or(|watermark| watermark.seq() > cap)
    }

    fn period_rows(&self, period: Period, now: i64, cap: u64) -> (&[Row], bool) {
        if period == Period::Week && self.week_start != Some(crate::leaderboard::week_start(now)) {
            return (&[], true);
        }
        (self.rows(period), self.warming(cap))
    }
}

#[derive(Default)]
struct LeaderboardReaders {
    journal: Option<Client>,
    identity: Option<tokio::sync::Mutex<Client>>,
}

async fn leaderboard_connect(url: &str) -> Result<Client, &'static str> {
    let open = async {
        let (client, connection) = tokio_postgres::connect(url, tokio_postgres::NoTls).await?;
        tokio::spawn(connection);
        let bound = fbx_budget::LEADERBOARD_STATEMENT_BOUND.as_millis();
        client
            .batch_execute(&format!(
                "SET statement_timeout = '{bound}ms'; SET lock_timeout = '{bound}ms'"
            ))
            .await?;
        Ok::<_, tokio_postgres::Error>(client)
    };
    tokio::time::timeout(fbx_budget::CONNECT_BOUND, open)
        .await
        .map_err(|_e| "connection timed out")?
        .map_err(|_e| "connection failed")
}

impl LeaderboardReaders {
    async fn get<'a>(
        &'a mut self,
        st: &'a AppState,
    ) -> Result<(&'a Client, &'a tokio::sync::Mutex<Client>), &'static str> {
        if let Some(settings) = st.leaderboard.settings.get() {
            if self.journal.as_ref().is_none_or(Client::is_closed) {
                self.journal = Some(leaderboard_connect(&settings.journal).await?);
            }
            if self
                .identity
                .as_mut()
                .is_none_or(|client| client.get_mut().is_closed())
            {
                self.identity = Some(tokio::sync::Mutex::new(
                    leaderboard_connect(&settings.identity).await?,
                ));
            }
        }
        Ok((
            self.journal.as_ref().unwrap_or(&st.journal),
            self.identity.as_ref().unwrap_or_else(|| st.keys.store()),
        ))
    }
}

async fn leaderboard_db<T, E>(call: impl Future<Output = Result<T, E>>) -> Result<T, &'static str> {
    tokio::time::timeout(fbx_budget::LEADERBOARD_STATEMENT_BOUND, call)
        .await
        .map_err(|_e| "read timed out")?
        .map_err(|_e| "read failed")
}

struct LeaderboardFold {
    board: Board,
    rules: Rules,
    kinds: Vec<String>,
    started: bool,
    cursor: i64,
    saved: i64,
    target: Option<Position>,
    refresh_at: Duration,
    salt: Vec<u8>,
    archive: bool,
    closed: Option<league_weeks::ClosedWeek>,
}

impl LeaderboardFold {
    async fn step(
        &mut self,
        st: &AppState,
        journal: &Client,
        identity: &tokio::sync::Mutex<Client>,
    ) -> Result<(), &'static str> {
        let Some(ack) = st.acknowledged() else {
            return Ok(());
        };
        let cap = st.public_cap_seq().min(ack.seq());
        let generation = st.startup_head.generation();
        if self
            .target
            .is_none_or(|target| target.generation() != ack.generation() || target.seq() > cap)
        {
            let links = leaderboard_db(async {
                let client = identity.lock().await;
                Keys::competition_links_on(&client).await
            })
            .await?;
            let upper = i64::try_from(cap).unwrap_or(i64::MAX);
            if !self.started {
                match leaderboard_checkpoint::load(
                    journal,
                    identity,
                    generation,
                    upper,
                    self.archive,
                )
                .await
                {
                    Ok(Some((cursor, board)))
                        if board.rules() == self.rules && board.links() == &links =>
                    {
                        self.board = board;
                        self.cursor = cursor;
                        self.saved = cursor;
                    }
                    Ok(_) => self.board.set_links(links),
                    Err(why) => {
                        eprintln!("fbx-exchange: leaderboard checkpoint ignored: {why}");
                        self.board.set_links(links);
                    }
                }
            } else if self.cursor > upper || self.board.links() != &links {
                self.reset();
                self.board.set_links(links);
            }
            self.started = true;
            self.target = Some(Position::new(ack.generation(), cap));
            self.refresh_at = (st.mono)().saturating_add(fbx_budget::LEADERBOARD_REFRESH);
        }
        let target = self.target.ok_or("no public watermark")?;
        let upper = i64::try_from(target.seq()).unwrap_or(i64::MAX);
        if self.cursor < upper && self.closed.is_none() {
            self.page(journal, upper, leaderboard_now(st)).await?;
        }
        if let Some(closed) = &self.closed {
            if self.salt.is_empty() {
                self.salt = leaderboard_db(async {
                    Keys::leaderboard_salt_on(&*identity.lock().await).await
                })
                .await?;
            }
            league_weeks::save(st, identity, &self.board, closed, &self.salt).await?;
            self.closed = None;
        }
        if self.cursor >= upper && target.seq() <= st.public_cap_seq() {
            self.save(journal, identity, generation).await?;
            if target.seq() <= st.public_cap_seq() {
                self.publish(st, journal, identity, target).await?;
                self.target = None;
            }
        }
        Ok(())
    }

    async fn page(&mut self, journal: &Client, upper: i64, now: i64) -> Result<(), &'static str> {
        let rows = leaderboard_db(
            journal.query(LEADERBOARD_SQL, &[&self.kinds, &self.cursor, &upper, &PAGE]),
        )
        .await?;
        let mut board = std::mem::take(&mut self.board);
        let through = self.cursor.saturating_add(PAGE).min(upper);
        let archive = self.archive;
        let folded = tokio::task::spawn_blocking(move || {
            for row in rows {
                let record: Value = serde_json::from_str(row.get::<_, &str>(1)).ok()?;
                if archive
                    && let Some(start) = board
                        .week_before(crate::leaderboard::parse_time(record["time"].as_str()?).ok()?)
                {
                    let seq: i64 = row.get(0);
                    if start >= crate::leaderboard::week_start(now) {
                        return Some((board, seq.saturating_sub(1), None));
                    }
                    let activity = board.take_week_activity();
                    board.fold(&record).ok()?;
                    return Some((
                        board,
                        seq,
                        Some(league_weeks::ClosedWeek {
                            start,
                            seq,
                            hash: row.get(2),
                            activity,
                        }),
                    ));
                }
                board.fold(&record).ok()?;
            }
            Some((board, through, None))
        })
        .await;
        let Ok(Some((board, cursor, closed))) = folded else {
            self.reset();
            return Err("journal record could not be folded");
        };
        self.board = board;
        self.cursor = cursor;
        self.closed = closed;
        Ok(())
    }

    fn reset(&mut self) {
        self.board = Board::with_rules(self.rules);
        if self.archive {
            self.board.archive_weeks();
        }
        self.started = false;
        self.cursor = 0;
        self.saved = 0;
        self.target = None;
        self.closed = None;
    }

    async fn save(
        &mut self,
        journal: &Client,
        identity: &tokio::sync::Mutex<Client>,
        generation: Generation,
    ) -> Result<(), &'static str> {
        if self.saved == self.cursor {
            return Ok(());
        }
        let board = std::mem::take(&mut self.board);
        let encoded = tokio::task::spawn_blocking(move || {
            let state = serde_json::to_vec(&board);
            (board, state)
        })
        .await;
        let Ok((board, state)) = encoded else {
            self.reset();
            return Err("checkpoint encoding task stopped");
        };
        self.board = board;
        let result = match state {
            Ok(state) => {
                leaderboard_checkpoint::save(
                    journal,
                    identity,
                    generation,
                    self.cursor,
                    &state,
                    self.archive,
                )
                .await
            }
            Err(_) => Err("checkpoint could not be encoded"),
        };
        match result {
            Ok(()) => self.saved = self.cursor,
            Err(why) => eprintln!("fbx-exchange: leaderboard checkpoint was not saved: {why}"),
        }
        Ok(())
    }

    async fn publish(
        &mut self,
        st: &AppState,
        journal: &Client,
        identity: &tokio::sync::Mutex<Client>,
        watermark: Position,
    ) -> Result<(), &'static str> {
        let _update = st.leaderboard.profile_update.lock().await;
        let now = leaderboard_now(st);
        let week_start = crate::leaderboard::week_start(now);
        let (profiles, guests, agents, operator_times) = leaderboard_db(async {
            let client = identity.lock().await;
            if self.salt.is_empty() {
                self.salt = Keys::leaderboard_salt_on(&client).await?;
            }
            Keys::leaderboard_backfill_operators_on(journal, &client).await?;
            Ok::<_, KeyError>((
                Keys::leaderboard_profiles_on(&client).await?,
                Keys::guest_board_on(&client).await?,
                if st.guests_enabled() {
                    Keys::agents_on(&client, Some(week_start)).await?
                } else {
                    HashMap::new()
                },
                Keys::leaderboard_operator_times_on(&client).await?,
            ))
        })
        .await?;
        self.board.set_guests(guests);
        let reference = leaderboard_open(st)
            .ok()
            .flatten()
            .or(self.board.reference());
        let (week, league, last_week) = self.board.league_week(reference, now, &profiles, &agents);
        let mut rows = [
            self.board
                .linked_rows(reference, Period::All, now, &profiles),
            self.board
                .linked_rows(reference, Period::Day, now, &profiles),
            week,
        ];
        for row in &mut rows[0] {
            row.operator_since = operator_times.get(&row.account).copied();
        }
        *st.leaderboard.view_mut() = LeaderboardView {
            rows,
            last_week,
            league,
            week_start: Some(week_start),
            salt: self.salt.clone(),
            profiles,
            reference,
            watermark: Some(watermark),
        };
        Ok(())
    }
}

fn leaderboard_fold_start(st: &AppState) -> LeaderboardFold {
    let rules = st
        .leaderboard
        .settings
        .get()
        .map_or_else(Rules::default, |s| s.rules);
    let archive = st.guests_enabled();
    let mut board = Board::with_rules(rules);
    if archive {
        board.archive_weeks();
    }
    LeaderboardFold {
        board,
        rules,
        kinds: KINDS.iter().map(|kind| (*kind).to_owned()).collect(),
        started: false,
        cursor: 0,
        saved: 0,
        target: None,
        refresh_at: Duration::ZERO,
        salt: Vec::new(),
        archive,
        closed: None,
    }
}

async fn leaderboard_worker(st: Arc<AppState>) {
    let mut fold = leaderboard_fold_start(&st);
    let mut readers = LeaderboardReaders::default();
    let mut stop = st.stop.subscribe();
    let mut ended = st.ended.clone();
    let mut tick = tokio::time::interval(fbx_budget::LEADERBOARD_PAGE_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut retry_at = Duration::ZERO;
    loop {
        tokio::select! {
            _ = stop.wait_for(|stopped| *stopped) => return,
            _ = ended.wait_for(Option::is_some) => return,
            _ = tick.tick() => {}
        }
        let now = (st.mono)();
        if now < retry_at
            || (fold.target.is_none() && now < fold.refresh_at)
            || !*st.recovered.borrow()
            || st
                .competition_pending
                .load(std::sync::atomic::Ordering::Acquire)
        {
            continue;
        }
        let result = match readers.get(&st).await {
            Ok((journal, identity)) => fold.step(&st, journal, identity).await,
            Err(why) => Err(why),
        };
        if let Err(why) = result {
            eprintln!("fbx-exchange: leaderboard refresh failed: {why}");
            retry_at = (st.mono)().saturating_add(fbx_budget::LEADERBOARD_REFRESH);
        }
        tick.reset();
    }
}

fn leaderboard_now(st: &AppState) -> i64 {
    let (now, _) = (st.band.wall)();
    i64::try_from(now.get()).unwrap_or(i64::MAX)
}

fn leaderboard_gone() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "not_found", "no leaderboard here")
}

fn leaderboard_open(st: &AppState) -> Result<Option<u64>, ApiError> {
    let band = st.band.rx.borrow();
    if band.2.0 {
        return Err(leaderboard_gone());
    }
    Ok(band.0.as_ref().map(|(price, _)| price.ticks()))
}

fn period_query(q: &HashMap<String, String>) -> Result<Period, ApiError> {
    let Some(text) = q.get("period") else {
        return Ok(Period::All);
    };
    Period::parse(text).ok_or_else(|| bad_body("period is all, day or week"))
}

fn leaderboard_sort(q: &HashMap<String, String>) -> Result<Sort, ApiError> {
    let Some(text) = q.get("sort") else {
        return Ok(Sort::Return);
    };
    Sort::parse(text).ok_or_else(|| bad_body("sort is return or risk"))
}

async fn openapi(State(st): Shared) -> Response {
    const DESCRIPTION: &str = include_str!("../../../deploy/front/site/openapi.json");
    static DOCUMENT: OnceLock<Value> = OnceLock::new();
    let mut document = DOCUMENT
        .get_or_init(|| serde_json::from_str(DESCRIPTION).expect("the checked OpenAPI description"))
        .clone();
    document["servers"] = json!([{"url": public_origin(&st)}]);
    public_no_store(Json(document).into_response())
}

fn public_origin(st: &AppState) -> &str {
    st.public_origin
        .get()
        .map(String::as_str)
        .or_else(|| {
            st.config
                .sessions
                .as_ref()
                .map(|sessions| sessions.origin.as_str())
        })
        .unwrap_or("http://127.0.0.1:8081")
}

async fn leaderboard(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> Response {
    match leaderboard_answer(&st, &headers, peer.ip(), query) {
        Ok(v) => public_no_store((StatusCode::OK, Json(v)).into_response()),
        Err(e) => public_no_store(st.error(e)),
    }
}

fn leaderboard_answer(
    st: &AppState,
    headers: &HeaderMap,
    ip: IpAddr,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> Result<Value, ApiError> {
    public_limit(st, headers, ip)?;
    leaderboard_open(st)?;
    let Ok(Query(q)) = query else {
        return Err(bad_body("invalid query"));
    };
    let period = period_query(&q)?;
    let sort = leaderboard_sort(&q)?;
    let limit = query_number(&q, "limit")?.map_or(crate::leaderboard::DEFAULT_LIMIT, |n| {
        usize::try_from(n)
            .unwrap_or(crate::leaderboard::MAX_LIMIT)
            .clamp(1, crate::leaderboard::MAX_LIMIT)
    });
    let view = st.leaderboard.view();
    let now = leaderboard_now(st);
    let (rows, warming) = view.period_rows(period, now, st.public_cap_seq());
    let mut board =
        crate::leaderboard::render(rows, &view.profiles, &view.salt, period, sort, limit);
    if let Value::Object(map) = &mut board {
        if period == Period::Week {
            let last = if warming {
                &[]
            } else {
                view.last_week.as_slice()
            };
            let empty = LeagueRows::default();
            let league = if warming { &empty } else { &view.league };
            if st.guests_enabled() {
                map.insert(
                    "league".to_owned(),
                    crate::leaderboard::league_render(
                        league,
                        &view.profiles,
                        &view.salt,
                        sort,
                        limit,
                    ),
                );
            }
            map.insert(
                "challenge".to_owned(),
                crate::leaderboard::challenge(
                    view.rows(Period::All),
                    &league.combined,
                    last,
                    &view.profiles,
                    &view.salt,
                    now,
                ),
            );
        }
        map.extend([
            (
                "reference".to_owned(),
                view.reference
                    .map_or(Value::Null, |ticks| json!(decimal(u128::from(ticks), 2))),
            ),
            (
                "watermark".to_owned(),
                position_json(view.watermark, &st.generation),
            ),
            ("warming".to_owned(), json!(warming)),
            ("generation".to_owned(), json!(st.generation)),
        ]);
    }
    Ok(board)
}

async fn leaderboard_me(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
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
    match leaderboard_me_answer(&st, account, query).await {
        Ok(v) => public_no_store((StatusCode::OK, Json(v)).into_response()),
        Err(e) => public_no_store(st.error(e)),
    }
}

async fn leaderboard_me_answer(
    st: &AppState,
    account: AccountId,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> Result<Value, ApiError> {
    st.gate()?;
    leaderboard_open(st)?;
    let Ok(Query(q)) = query else {
        return Err(bad_body("invalid query"));
    };
    let period = period_query(&q)?;
    let sort = leaderboard_sort(&q)?;
    let changeable = st
        .bounded(STORE, st.keys.leaderboard_changeable_at(account.get()))
        .await?;
    let view = st.leaderboard.view();
    let now = leaderboard_now(st);
    let (rows, warming) = view.period_rows(period, now, st.public_cap_seq());
    let id = format!("{:032x}", account.get());
    let mut me = crate::leaderboard::standing(rows, &view.profiles, &view.salt, period, sort, &id);
    if period == Period::Week && !warming {
        let league = &view.league;
        if league.agents.iter().any(|row| row.account == id) {
            me = crate::leaderboard::standing(
                &league.agents,
                &view.profiles,
                &view.salt,
                period,
                sort,
                &id,
            );
            me["agent"] = json!(true);
        }
        let combined = crate::leaderboard::standing(
            &league.combined,
            &view.profiles,
            &view.salt,
            period,
            sort,
            &id,
        );
        me["combined_rank"] = combined["rank"].clone();
    }
    if let Value::Object(map) = &mut me {
        if view.salt.is_empty() && view.profiles.get(&id).is_none_or(|p| p.name.is_none()) {
            map.insert("name".to_owned(), Value::Null);
        }
        if period == Period::Week {
            map.insert(
                "week_starts_at".to_owned(),
                json!(crate::leaderboard::week_text(
                    crate::leaderboard::week_start(now)
                )),
            );
        }
        map.extend([
            ("name_changeable_at".to_owned(), json!(changeable)),
            (
                "watermark".to_owned(),
                position_json(view.watermark, &st.generation),
            ),
            ("warming".to_owned(), json!(warming)),
            ("generation".to_owned(), json!(st.generation)),
        ]);
    }
    Ok(me)
}

fn profile_sent(body: &[u8]) -> Result<(Option<String>, Option<bool>), ApiError> {
    let sent = "send a name, whether to hide, or both";
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let Some(fields) = v.as_object() else {
        return Err(bad_body(sent));
    };
    if fields.keys().any(|key| key != "name" && key != "hidden") {
        return Err(bad_body(sent));
    }
    let name = match v.get("name") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err(bad_body("name is text")),
    };
    let hidden = match v.get("hidden") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(flag)) => Some(*flag),
        Some(_) => return Err(bad_body("hidden is true or false")),
    };
    if name.is_none() && hidden.is_none() {
        return Err(bad_body(sent));
    }
    Ok((name, hidden))
}

async fn leaderboard_profile(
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
    match leaderboard_profile_answer(&st, account, &body).await {
        Ok(v) => public_no_store((StatusCode::OK, Json(v)).into_response()),
        Err(e) => public_no_store(st.error(e)),
    }
}

async fn leaderboard_profile_answer(
    st: &AppState,
    account: AccountId,
    body: &[u8],
) -> Result<Value, ApiError> {
    st.leased()?;
    leaderboard_open(st)?;
    if st.guest_trade(account).await?.is_some() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "scope",
            "add an authenticator to set a leaderboard profile",
        ));
    }
    let (name, hidden) = profile_sent(body)?;
    if let Some(name) = &name
        && let Err(fault) = crate::leaderboard::check_name(name)
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "name_unfit",
            fault.words(),
        ));
    }
    let _update =
        tokio::time::timeout(st.config.lookup_bound, st.leaderboard.profile_update.lock())
            .await
            .map_err(|_e| ApiError::unavailable(STORE))?;
    let set = tokio::time::timeout(
        st.config.lookup_bound,
        st.keys
            .leaderboard_set(account.get(), name.as_deref(), hidden),
    )
    .await
    .map_err(|_elapsed| ApiError::unavailable(STORE))?;
    match set {
        Ok(()) => {}
        Err(crate::leaderboard::Refusal::Taken) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "name_taken",
                "another account has that name",
            ));
        }
        Err(crate::leaderboard::Refusal::ChangedToday) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "name_changed_today",
                "a name can change once a day",
            ));
        }
        Err(crate::leaderboard::Refusal::Store(_)) => return Err(ApiError::unavailable(STORE)),
    }
    let id = format!("{:032x}", account.get());
    {
        let mut view = st.leaderboard.view_mut();
        let profile = view.profiles.entry(id.clone()).or_default();
        if let Some(name) = name {
            profile.name = Some(name);
        }
        if let Some(hidden) = hidden {
            profile.hidden = hidden;
        }
    }
    let profile = st
        .bounded(STORE, st.keys.leaderboard_profiles())
        .await?
        .remove(&id)
        .unwrap_or_default();
    st.leaderboard
        .view_mut()
        .profiles
        .insert(id.clone(), profile.clone());
    let changeable = st
        .bounded(STORE, st.keys.leaderboard_changeable_at(account.get()))
        .await?;
    let shown = if let Some(name) = profile.name {
        name
    } else {
        let salt = st.bounded(STORE, st.keys.leaderboard_salt()).await?;
        crate::leaderboard::default_name(&salt, &id)
    };
    Ok(json!({
        "name": shown,
        "hidden": profile.hidden,
        "name_changeable_at": changeable,
        "watermark": position_json(st.acknowledged(), &st.generation),
        "generation": st.generation,
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use serde_json::json;

    use fbx_core::AccountId;
    use fbx_server::Request;
    use tokio::sync::mpsc;

    use super::{
        Buckets, Command, Fail, Gate, MAX_JSON_INT, Refusal, gate_answer, number, open_then, take,
    };

    #[tokio::test]
    async fn a_refused_open_queues_no_claim() {
        let (tx, mut rx) = mpsc::channel(8);
        let looped = tokio::spawn(async move {
            let mut seen = Vec::new();
            while let Some(command) = rx.recv().await {
                if let Command::Write { request, reply } = command {
                    seen.push(matches!(request, Request::OpenAccount(_)));
                    let _ = reply.send(Err(Fail::Refused(Refusal::Opening)));
                }
            }
            seen
        });
        let account = AccountId::new(7);
        let answer = open_then(&tx, account, Request::Faucet(account, 1)).await;
        assert!(matches!(answer, Err(Fail::Refused(Refusal::Opening))));
        drop(tx);
        assert_eq!(
            looped.await.expect("the loop ends"),
            vec![true],
            "only the open was queued; the claim waits for the open's answer"
        );
    }

    #[test]
    fn an_open_gate_with_a_fresh_beat_is_stopped_once_the_lease_has_run_out() {
        let now = Duration::from_secs(100);
        let fresh = Duration::from_millis(99_950);
        let code = |r: Result<(), super::ApiError>| r.err().map(|e| e.code);
        assert_eq!(
            code(gate_answer(
                Gate::Open,
                now,
                fresh,
                now + Duration::from_secs(1)
            )),
            None
        );
        assert_eq!(
            code(gate_answer(Gate::Open, now, fresh, now)),
            Some("stopped"),
            "the lease ran out though the loop beat 50 ms ago"
        );
        assert_eq!(
            code(gate_answer(
                Gate::Open,
                now,
                Duration::from_secs(94),
                now + Duration::from_secs(1)
            )),
            Some("records_unavailable")
        );
        assert_eq!(
            code(gate_answer(
                Gate::Stopped,
                now,
                fresh,
                now + Duration::from_secs(1)
            )),
            Some("stopped")
        );
    }

    #[test]
    fn an_outage_gate_is_stopped_once_the_lease_has_run_out() {
        let now = Duration::from_secs(100);
        let fresh = Duration::from_millis(99_950);
        let code = |r: Result<(), super::ApiError>| r.err().map(|e| e.code);
        assert_eq!(
            code(gate_answer(
                Gate::Outage,
                now,
                fresh,
                now + Duration::from_secs(1)
            )),
            Some("records_unavailable")
        );
        assert_eq!(
            code(gate_answer(Gate::Outage, now, fresh, now)),
            Some("stopped"),
            "an outage the loop published before its lease ran out is stopped once it has"
        );
        assert_eq!(
            code(gate_answer(
                Gate::Outage,
                now,
                Duration::from_secs(94),
                Duration::from_secs(99)
            )),
            Some("stopped"),
            "a wedged loop in an outage past its lease is stopped"
        );
    }

    #[test]
    fn a_body_number_above_the_journal_bound_is_range_at_the_api() {
        let refused = number(&json!({"client_id": MAX_JSON_INT + 1}), "client_id")
            .expect_err("above 2^53 - 1");
        assert_eq!(refused.code, "range");
        assert!(matches!(
            number(&json!({"client_id": MAX_JSON_INT}), "client_id"),
            Ok(MAX_JSON_INT)
        ));
    }

    #[test]
    fn the_address_buckets_never_hold_more_than_a_hundred_thousand() {
        let buckets = Mutex::new(Buckets::default());
        let now = Duration::from_secs(10);
        for key in 0..100_000_u32 {
            assert!(take(&buckets, key, 100, now), "{key}");
        }
        assert!(
            !take(&buckets, 100_000, 100, now),
            "a new address over the bound is refused"
        );
        assert!(take(&buckets, 7, 100, now), "a known one is still served");
        assert_eq!(buckets.lock().expect("a lock").map.len(), 100_000);
        let later = now + Duration::from_secs(1);
        assert!(
            take(&buckets, 100_000, 100, later),
            "a second on, the idle buckets are full and dropped"
        );
        assert_eq!(buckets.lock().expect("a lock").map.len(), 1);
    }
}
