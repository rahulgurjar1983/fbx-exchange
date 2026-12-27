use std::collections::BTreeMap;

use axum::Router;
use axum::extract::State;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde_json::{Value, json};

type Reply = (StatusCode, axum::Json<Value>);

fn malformed() -> Reply {
    (
        axum::http::StatusCode::BAD_REQUEST,
        axum::Json(json!({"code":"malformed"})),
    )
}

fn failed(error: &crate::CustodyError) -> Reply {
    let (status, body) = crate::internal_protocol::error_answer(error);
    (
        StatusCode::from_u16(status).expect("a valid status"),
        axum::Json(body),
    )
}

fn answered(position: fbx_journal::Position, first: bool) -> Reply {
    (
        StatusCode::OK,
        axum::Json(json!({
            "position": {
                "generation": format!("{:032x}", position.generation().get()),
                "seq": position.seq(),
            },
            "first": first,
        })),
    )
}

fn occurrence_answered(position: fbx_journal::Position, first: bool, occurrence: u64) -> Reply {
    (
        StatusCode::OK,
        axum::Json(json!({
            "position": {
                "generation": format!("{:032x}", position.generation().get()),
                "seq": position.seq(),
            },
            "first": first,
            "occurrence": occurrence,
        })),
    )
}

fn records_answered(position: fbx_journal::Position, first: bool, records: u64) -> Reply {
    (
        StatusCode::OK,
        axum::Json(json!({
            "position": {
                "generation": format!("{:032x}", position.generation().get()),
                "seq": position.seq(),
            },
            "first": first,
            "records": records,
        })),
    )
}

fn fence_answered(position: fbx_journal::Position, first: bool, fence: u64) -> Reply {
    (
        StatusCode::OK,
        axum::Json(json!({
            "position": {
                "generation": format!("{:032x}", position.generation().get()),
                "seq": position.seq(),
            },
            "first": first,
            "fence": fence,
        })),
    )
}

fn difference_answered(
    position: fbx_journal::Position,
    first: bool,
    answer: crate::internal_protocol::DifferenceAnswer,
) -> Reply {
    (
        StatusCode::OK,
        axum::Json(json!({
            "position": {
                "generation": format!("{:032x}", position.generation().get()),
                "seq": position.seq(),
            },
            "first": first,
            "difference": answer.difference.to_string(),
            "time": crate::internal_protocol::time_text(answer.time),
        })),
    )
}

/// A listener's router and the calls it routes, built together: every call is listed by the
/// step that routes it.
struct Routes {
    router: Router<crate::http::ServiceHandle>,
    calls: Vec<(&'static str, &'static str)>,
}

impl Routes {
    fn new() -> Self {
        Self {
            router: Router::new(),
            calls: Vec::new(),
        }
    }

    fn get<H, T>(mut self, path: &'static str, handler: H) -> Self
    where
        H: axum::handler::Handler<T, crate::http::ServiceHandle>,
        T: 'static,
    {
        self.router = self.router.route(path, axum::routing::get(handler));
        self.calls.push(("GET", path));
        self
    }

    fn post<H, T>(mut self, path: &'static str, handler: H) -> Self
    where
        H: axum::handler::Handler<T, crate::http::ServiceHandle>,
        T: 'static,
    {
        self.router = self.router.route(path, axum::routing::post(handler));
        self.calls.push(("POST", path));
        self
    }
}

fn custody() -> Routes {
    Routes::new()
        .post("/internal/v1/address", address)
        .get("/internal/v1/address_requests", address_requests)
        .post("/internal/v1/authorize", authorize)
        .post("/internal/v1/broadcast", broadcast)
        .post("/internal/v1/completed", completed)
        .post("/internal/v1/credit", credit)
        .post("/internal/v1/cursor", cursor)
        .get("/internal/v1/cursors", cursors)
        .post("/internal/v1/cut", cut)
        .post("/internal/v1/execution_failed", execution_failed)
        .post("/internal/v1/failed", failed_write)
        .post("/internal/v1/failure_reversed", failure_reversed)
        .post("/internal/v1/funding_stop", funding_stop)
        .get("/internal/v1/journal", journal)
        .post("/internal/v1/lease", lease)
        .post("/internal/v1/paid_twice", paid_twice)
        .post("/internal/v1/paid_twice_reversed", paid_twice_reversed)
        .post("/internal/v1/pending", pending)
        .post("/internal/v1/prepared", prepared)
        .post("/internal/v1/rail_pause", rail_pause)
        .get("/internal/v1/rail_state", rail_state)
        .post("/internal/v1/reconcile", reconcile)
        .post("/internal/v1/recovered", recovered)
        .post("/internal/v1/recovered_executed", recovered_executed)
        .get("/internal/v1/reference_price", reference_price)
        .post("/internal/v1/removed", removed)
        .post("/internal/v1/reopened", reopened)
        .post("/internal/v1/sent", sent)
        .post("/internal/v1/sweep", sweep)
        .post("/internal/v1/top_up", top_up)
        .get("/internal/v1/verified_run", verified_run)
        .get("/internal/v1/watch", watch)
        .get("/internal/v1/withdrawals", withdrawals)
}

fn operator() -> Routes {
    Routes::new()
        .post("/operator/v1/house_address", house_address)
        .post("/operator/v1/suspense_credit", suspense_credit)
        .post("/operator/v1/house_adjust", house_adjust)
        .post("/operator/v1/limits_change", limits_change)
        .get("/operator/v1/identity", identity)
        .post(
            "/operator/v1/pilot/pilot_account_enrolled",
            pilot_account_enrolled,
        )
        .post("/operator/v1/pilot/owner_wallet_added", owner_wallet_added)
        .post(
            "/operator/v1/pilot/owner_wallet_removed",
            owner_wallet_removed,
        )
        .post(
            "/operator/v1/pilot/owner_wallet_confirmed",
            owner_wallet_confirmed,
        )
        .post("/operator/v1/pilot/house_address", pilot_house_address)
        .post("/operator/v1/pilot/rail_paused", rail_paused)
        .post("/operator/v1/pilot/rail_resumed", rail_resumed)
        .post("/operator/v1/pilot/rail_closing", rail_closing)
        .post("/operator/v1/pilot/attempt_resolved", attempt_resolved)
        .get("/internal/v1/limits_usage", limits_usage)
}

fn verifier() -> Routes {
    Routes::new()
        .get("/internal/v1/segment_definitions", segment_definitions)
        .post("/internal/v1/verified_run", publish_verified_run)
}

/// The custody listener's implemented protocol routes.
pub fn custody_api(service: crate::http::ServiceHandle) -> Router {
    with_state_routes(custody().router).with_state(service)
}

/// The calls [`custody_api`] routes, each `(method, path)`, listed by the build of its router.
#[must_use]
pub fn custody_calls() -> Vec<(&'static str, &'static str)> {
    custody().calls
}

/// The operator listener's implemented protocol routes.
pub fn operator_api(service: crate::http::ServiceHandle) -> Router {
    with_state_routes(operator().router).with_state(service)
}

/// The calls [`operator_api`] routes, each `(method, path)`, listed by the build of its router.
#[must_use]
pub fn operator_calls() -> Vec<(&'static str, &'static str)> {
    operator().calls
}

/// The verifier listener's implemented protocol routes.
pub fn verifier_api(service: crate::http::ServiceHandle) -> Router {
    with_state_routes(verifier().router).with_state(service)
}

/// Adds `GET /v1/status` and `GET /v1/live` to an internal listener's routes, and a
/// `Retry-After` to each 503 it answers (plan 1zg section 5.4).
fn with_state_routes(
    router: Router<crate::http::ServiceHandle>,
) -> Router<crate::http::ServiceHandle> {
    router
        .route("/v1/status", axum::routing::get(status))
        .route("/v1/live", axum::routing::get(live))
        .layer(axum::middleware::from_fn(
            crate::unavailable::retry_after_on_503,
        ))
}

async fn status(State(service): State<crate::http::ServiceHandle>) -> axum::response::Response {
    service.status()
}

async fn live(State(service): State<crate::http::ServiceHandle>) -> axum::response::Response {
    service.live()
}

/// The calls [`verifier_api`] routes, each `(method, path)`, listed by the build of its router.
#[must_use]
pub fn verifier_calls() -> Vec<(&'static str, &'static str)> {
    verifier().calls
}

/// The fields a pilot-rules `address` call adds (plan 1zr section 6).
const SIGNED_ADDRESS: [&str; 3] = ["index", "nonce", "operators"];

async fn address(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<Value>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(body)) = request else {
        return malformed();
    };
    if SIGNED_ADDRESS.iter().any(|name| body.get(name).is_some()) {
        return signed_address(&service, body).await;
    }
    let Ok(request) = serde_json::from_value::<crate::internal_protocol::Address>(body) else {
        return malformed();
    };
    match service
        .custody_address_answer(
            request.holder.0,
            request.token,
            fbx_core::AccountId::new(request.account.0),
            request.rail.0,
            request.address.0,
        )
        .await
    {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

/// A pilot-rules `address`: the seat's address with its index, nonce and both operators'
/// signatures, all three or none (plan 1zr section 6). Its body beside `holder`, `token` and
/// `account` is the `deposit_address` record's.
async fn signed_address(service: &crate::http::ServiceHandle, mut body: Value) -> Reply {
    let Some(fields) = body.as_object_mut() else {
        return malformed();
    };
    if !SIGNED_ADDRESS.iter().all(|name| fields.contains_key(*name)) {
        return malformed();
    }
    let (Some(holder), Some(token), Some(account)) = (
        fields.remove("holder"),
        fields.remove("token"),
        fields.remove("account"),
    ) else {
        return malformed();
    };
    let (Ok(holder), Some(token), Ok(account)) = (
        serde_json::from_value::<crate::internal_protocol::Holder>(holder),
        token.as_i64(),
        serde_json::from_value::<crate::internal_protocol::Holder>(account),
    ) else {
        return malformed();
    };
    let Some(rail) = fields
        .get("rail")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return malformed();
    };
    let Ok(event) = fbx_journal::CustodyEvent::pilot_rules("deposit_address", &body) else {
        return malformed();
    };
    zr_answered(
        service,
        holder.0,
        token,
        crate::ZrCall::SignedAddress {
            account: fbx_core::AccountId::new(account.0),
            rail,
            event,
        },
    )
    .await
}

async fn zr_answered(
    service: &crate::http::ServiceHandle,
    holder: u128,
    token: i64,
    call: crate::ZrCall,
) -> Reply {
    match service.custody_zr_answer(holder, token, call).await {
        Ok(answer) => match answer.extras {
            Some(occurrence) => occurrence_answered(answer.position, answer.first, occurrence),
            None => answered(answer.position, answer.first),
        },
        Err(error) => failed(&error),
    }
}

async fn sweep(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Sweep>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    let Ok(event) = request.record() else {
        return malformed();
    };
    let rail = request.rail.0;
    zr_answered(
        &service,
        request.holder.0,
        request.token,
        crate::ZrCall::HouseRequest { rail, event },
    )
    .await
}

async fn top_up(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::TopUp>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    let Ok(event) = request.record() else {
        return malformed();
    };
    let rail = request.rail.0;
    zr_answered(
        &service,
        request.holder.0,
        request.token,
        crate::ZrCall::HouseRequest { rail, event },
    )
    .await
}

async fn execution_failed(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::ExecutionFailed>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    zr_answered(
        &service,
        request.holder.0,
        request.token,
        crate::ZrCall::ExecutionFailed {
            id: request.id.0,
            attempt: request.attempt.0,
            txid: request.txid.0,
            block: request.block.0,
            gas: request.gas.0,
        },
    )
    .await
}

async fn recovered(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Recovered>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    let prepared = request.preparation();
    let landing = fbx_server::Landing {
        attempt: request.attempt.0,
        txid: request.landing.txid.0,
        block: request.landing.block.0,
        network_fee: request.landing.network_fee.0,
    };
    zr_answered(
        &service,
        request.holder.0,
        request.token,
        crate::ZrCall::Recovered {
            id: request.id.0,
            prepared,
            landing,
            gas: request.gas.map(|gas| gas.0),
        },
    )
    .await
}

async fn recovered_executed(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::RecoveredExecuted>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    let prepared = request.preparation();
    zr_answered(
        &service,
        request.holder.0,
        request.token,
        crate::ZrCall::RecoveredExecuted {
            id: request.id.0,
            prepared,
            attempt: request.attempt.0,
            txid: request.landing.txid.0,
            block: request.landing.block.0,
            gas: request.gas.0,
        },
    )
    .await
}

async fn address_requests(
    State(service): State<crate::http::ServiceHandle>,
    query: Result<axum::extract::Query<crate::internal_protocol::RailQuery>, QueryRejection>,
) -> Reply {
    let Ok(axum::extract::Query(query)) = query else {
        return malformed();
    };
    match service.address_requests(query.rail.0).await {
        Ok(requests) => {
            let mut answer = json!({
                "accounts": requests
                    .accounts
                    .iter()
                    .map(|account| format!("{:032x}", account.get()))
                    .collect::<Vec<_>>(),
            });
            if let Some(index) = requests.index {
                answer["index"] = json!(index);
            }
            (StatusCode::OK, axum::Json(answer))
        }
        Err(error) => failed(&error),
    }
}

fn credit_answered(
    position: fbx_journal::Position,
    first: bool,
    extras: &crate::internal_protocol::DispositionAnswer,
) -> Reply {
    let mut body = json!({
        "position": {
            "generation": format!("{:032x}", position.generation().get()),
            "seq": position.seq(),
        },
        "first": first,
        "kind": extras.kind,
        "occurrence": extras.occurrence,
    });
    if let Some(reason) = extras.reason {
        body["reason"] = json!(reason);
    }
    (StatusCode::OK, axum::Json(body))
}

async fn credit(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Credit>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service
        .custody_credit_answer(
            request.holder.0,
            request.token,
            request.rail.0,
            request.identity.0,
            request.block.0,
            request.origin.map(|origin| origin.0),
        )
        .await
    {
        Ok(answer) => credit_answered(answer.position, answer.first, &answer.extras),
        Err(error) => failed(&error),
    }
}

async fn failed_write(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Failed>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    if let Some(proof) = request.proof.1 {
        return zr_answered(
            &service,
            request.holder.0,
            request.token,
            crate::ZrCall::Failed {
                id: request.id.0,
                proof,
                network_fee: request.network_fee.0,
            },
        )
        .await;
    }
    match service
        .custody_failed_answer(
            request.holder.0,
            request.token,
            request.id.0,
            request.proof.0,
            request.network_fee.0,
        )
        .await
    {
        Ok(answer) => occurrence_answered(answer.position, answer.first, answer.extras.occurrence),
        Err(error) => failed(&error),
    }
}

async fn failure_reversed(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::FailureReversed>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service
        .custody_failure_reversed_answer(
            request.holder.0,
            request.token,
            request.id.0,
            request.occurrence.0,
        )
        .await
    {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

async fn cursor(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Cursor>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service
        .custody_cursor_answer(
            request.holder.0,
            request.token,
            request.rail.0,
            request.feed.0,
            request.position.0,
        )
        .await
    {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

async fn cursors(
    State(service): State<crate::http::ServiceHandle>,
    query: Result<axum::extract::Query<crate::internal_protocol::RailQuery>, QueryRejection>,
) -> Reply {
    let Ok(axum::extract::Query(query)) = query else {
        return malformed();
    };
    match service.cursors(query.rail.0).await {
        Ok(listed) => (
            StatusCode::OK,
            axum::Json(crate::internal_protocol::cursors_answer(&listed)),
        ),
        Err(error) => failed(&error),
    }
}

async fn cut(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Cut>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service
        .custody_cut_answer(request.holder.0, request.token, request.asset.0)
        .await
    {
        Ok(cut) => (
            StatusCode::OK,
            axum::Json(crate::internal_protocol::cut_answer(&cut)),
        ),
        Err(error) => failed(&error),
    }
}

async fn reconcile(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Reconcile>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    let reading = fbx_server::ChainReading {
        heights: request
            .heights
            .into_iter()
            .map(|height| fbx_journal::RailHeight {
                block: height.block.0,
                rail: height.rail.0,
            })
            .collect(),
        holdings: request.holdings.0,
        final_unjournaled_in: request
            .final_unjournaled_in
            .into_iter()
            .map(|identity| identity.0)
            .collect(),
        final_unjournaled_out: request
            .final_unjournaled_out
            .into_iter()
            .map(|out| fbx_journal::FinalOut {
                amount: out.amount.0,
                attempt: out.attempt.0,
                id: out.id.0,
            })
            .collect(),
        foreign: request
            .foreign
            .into_iter()
            .map(|identity| identity.0)
            .collect(),
    };
    match service
        .custody_reconcile_answer(
            request.holder.0,
            request.token,
            request.asset.0,
            request.cut.0,
            reading,
        )
        .await
    {
        Ok(answer) => difference_answered(answer.position, answer.first, answer.extras),
        Err(error) => failed(&error),
    }
}

async fn pending(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Pending>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    let crate::internal_protocol::Pending {
        holder,
        token,
        rail,
        deposits,
        attempts,
    } = request;
    let deposits = deposits
        .into_iter()
        .map(|deposit| crate::service::PendingDeposit {
            identity: deposit.identity.0,
            confirmations: deposit.confirmations,
        })
        .collect();
    let attempts = attempts
        .into_iter()
        .map(|attempt| crate::service::PendingAttempt {
            id: attempt.id.0,
            attempt: attempt.attempt.0,
            confirmations: attempt.confirmations,
        })
        .collect();
    match service
        .custody_pending(holder.0, token, rail.0, deposits, attempts)
        .await
    {
        Ok(()) => (StatusCode::OK, axum::Json(json!({}))),
        Err(error) => failed(&error),
    }
}

async fn removed(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Removed>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service
        .custody_removed_answer(
            request.holder.0,
            request.token,
            request.identity.0,
            request.occurrence.0,
        )
        .await
    {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

async fn prepared(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Prepared>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    let event = fbx_journal::CustodyEvent::WithdrawalPrepared {
        id: request.id.0,
        attempt: request.attempt.0,
        kind: request.kind.0,
        change: request.change.0,
        expiry: request.expiry.0,
        network_fee: request.network_fee.0,
        tx: request.tx.0,
        txid: request.txid.0,
    };
    match service
        .custody_prepared_answer(request.holder.0, request.token, event)
        .await
    {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

async fn broadcast(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Broadcast>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service
        .custody_broadcast_answer(
            request.holder.0,
            request.token,
            request.id.0,
            request.attempt.0,
            request.result.0,
            request.reason.0,
        )
        .await
    {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

async fn sent(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Sent>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service
        .custody_sent_answer(
            request.holder.0,
            request.token,
            request.id.0,
            request.attempt.0,
            request.txid.0,
        )
        .await
    {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

async fn completed(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Completed>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    let landing = fbx_server::Landing {
        attempt: request.attempt.0,
        txid: request.txid.0,
        block: request.block.0,
        network_fee: request.network_fee.0,
    };
    if let Some(gas) = request.gas {
        let id = request.id.0;
        let call = crate::ZrCall::Completed {
            id,
            landing,
            gas: gas.map(|gas| gas.0),
        };
        return zr_answered(&service, request.holder.0, request.token, call).await;
    }
    match service
        .custody_completed_answer(request.holder.0, request.token, request.id.0, landing)
        .await
    {
        Ok(answer) => occurrence_answered(answer.position, answer.first, answer.extras.occurrence),
        Err(error) => failed(&error),
    }
}

async fn reopened(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Reopened>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service
        .custody_reopened_answer(
            request.holder.0,
            request.token,
            request.id.0,
            request.attempt.0,
            request.occurrence.0,
        )
        .await
    {
        Ok(answer) => records_answered(answer.position, answer.first, answer.extras.records),
        Err(error) => failed(&error),
    }
}

async fn paid_twice(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::PaidTwice>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    let landing = fbx_server::Landing {
        attempt: request.attempt.0,
        txid: request.txid.0,
        block: request.block.0,
        network_fee: request.network_fee.0,
    };
    if let Some(gas) = request.gas {
        let call = crate::ZrCall::PaidTwice {
            id: request.id.0,
            landing,
            amount: request.amount.0,
            gas: gas.map(|gas| gas.0),
        };
        return zr_answered(&service, request.holder.0, request.token, call).await;
    }
    match service
        .custody_paid_twice_answer(
            request.holder.0,
            request.token,
            request.id.0,
            landing,
            request.amount.0,
        )
        .await
    {
        Ok(answer) => occurrence_answered(answer.position, answer.first, answer.extras.occurrence),
        Err(error) => failed(&error),
    }
}

async fn paid_twice_reversed(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::PaidTwiceReversed>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service
        .custody_paid_twice_reversed_answer(
            request.holder.0,
            request.token,
            request.id.0,
            request.attempt.0,
            request.occurrence.0,
        )
        .await
    {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

async fn watch(
    State(service): State<crate::http::ServiceHandle>,
    query: Result<axum::extract::Query<crate::internal_protocol::RailQuery>, QueryRejection>,
) -> Reply {
    let Ok(axum::extract::Query(query)) = query else {
        return malformed();
    };
    match service.watch(query.rail.0).await {
        Ok(watch) => (
            StatusCode::OK,
            axum::Json(crate::internal_protocol::watch_answer(&watch)),
        ),
        Err(error) => failed(&error),
    }
}

async fn withdrawals(
    State(service): State<crate::http::ServiceHandle>,
    query: Result<axum::extract::Query<crate::internal_protocol::RailQuery>, QueryRejection>,
) -> Reply {
    let Ok(axum::extract::Query(query)) = query else {
        return malformed();
    };
    match service.withdrawals(query.rail.0).await {
        Ok(listed) => (
            StatusCode::OK,
            axum::Json(crate::internal_protocol::withdrawals_answer(&listed)),
        ),
        Err(error) => failed(&error),
    }
}

async fn journal(
    State(service): State<crate::http::ServiceHandle>,
    query: Result<axum::extract::Query<BTreeMap<String, String>>, QueryRejection>,
) -> Reply {
    let Ok(axum::extract::Query(query)) = query else {
        return malformed();
    };
    if !query.is_empty() {
        return malformed();
    }
    match service.journal().await {
        Ok(answer) => (StatusCode::OK, axum::Json(answer)),
        Err(error) => failed(&error),
    }
}

async fn reference_price(
    State(service): State<crate::http::ServiceHandle>,
    query: Result<axum::extract::Query<crate::internal_protocol::AssetQuery>, QueryRejection>,
) -> Reply {
    let Ok(axum::extract::Query(query)) = query else {
        return malformed();
    };
    match service.reference_price(query.asset.0).await {
        Ok(Some((price, age))) => (
            StatusCode::OK,
            axum::Json(crate::internal_protocol::reference_price_answer(price, age)),
        ),
        Ok(None) => (
            crate::unavailable::Unavailable::STATUS,
            axum::Json(crate::unavailable::Unavailable::Price.body()),
        ),
        Err(error) => failed(&error),
    }
}

async fn rail_state(
    State(service): State<crate::http::ServiceHandle>,
    query: Result<axum::extract::Query<crate::internal_protocol::RailQuery>, QueryRejection>,
) -> Reply {
    let Ok(axum::extract::Query(query)) = query else {
        return malformed();
    };
    match service.rail_state(query.rail.0).await {
        Ok(state) => (
            StatusCode::OK,
            axum::Json(crate::internal_protocol::rail_state_answer(&state)),
        ),
        Err(error) => failed(&error),
    }
}

async fn rail_pause(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::RailPause>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service
        .custody_rail_pause_answer(
            request.holder.0,
            request.token,
            request.rail.0,
            request.cause.0,
        )
        .await
    {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

async fn funding_stop(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::FundingStop>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service
        .custody_funding_stop_answer(request.holder.0, request.token, request.rail.0, request.on)
        .await
    {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

async fn authorize(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Authorize>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service.custody_authorize_answer(request).await {
        Ok(answer) => fence_answered(answer.position, answer.first, answer.extras.fence),
        Err(error) => failed(&error),
    }
}

async fn lease(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Lease>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service.custody_lease(request.holder.0).await {
        Ok(token) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({"token":token, "lease_ms":service.custody_lease_ms()})),
        ),
        Err(error) => failed(&error),
    }
}

async fn segment_definitions(
    State(service): State<crate::http::ServiceHandle>,
    query: Result<
        axum::extract::Query<crate::internal_protocol::SegmentDefinitionsQuery>,
        QueryRejection,
    >,
) -> Reply {
    let Ok(axum::extract::Query(query)) = query else {
        return malformed();
    };
    match service
        .segment_definitions(
            query.generation.map(|generation| generation.0),
            query.after.map_or(0, |after| after.0),
            query.through.map(|through| through.0),
            query.limit.map_or(100, |limit| limit.0),
        )
        .await
    {
        Ok(page) => (
            StatusCode::OK,
            axum::Json(crate::internal_protocol::segment_definitions_answer(&page)),
        ),
        Err(error) => failed(&error),
    }
}

async fn verified_run(
    State(service): State<crate::http::ServiceHandle>,
    query: Result<axum::extract::Query<BTreeMap<String, String>>, QueryRejection>,
) -> axum::response::Response {
    let Ok(axum::extract::Query(query)) = query else {
        return malformed().into_response();
    };
    if !query.is_empty() {
        return malformed().into_response();
    }
    match service.verified_run_position().await {
        Ok(run) => (
            StatusCode::OK,
            axum::Json(crate::internal_protocol::VerifiedRunAnswer::new(&run)),
        )
            .into_response(),
        Err(error) => failed(&error).into_response(),
    }
}

async fn publish_verified_run(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::VerifiedRunSubmission>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service.publish_verified_run(request.position()).await {
        Ok(()) => (StatusCode::OK, axum::Json(json!({}))),
        Err(error) => failed(&error),
    }
}

async fn house_address(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::HouseAddress>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service
        .house_address_answer(request.rail.0, request.address.0)
        .await
    {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

async fn suspense_credit(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::SuspenseCredit>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    match service
        .suspense_credit_answer(
            request.identity.0,
            request.occurrence.0,
            fbx_core::AccountId::new(request.account.0),
            request.operator.0,
            request.evidence.0,
        )
        .await
    {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

async fn house_adjust(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::HouseAdjust>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    let event = fbx_journal::CustodyEvent::HouseAdjusted {
        asset: request.asset.0,
        amount: request.amount.0,
        reason: request.reason.0,
        nonce: request.nonce.0,
        evidence: request.evidence.0,
        operators: request.operators.0,
    };
    match service.house_adjust_answer(event).await {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

async fn identity(State(service): State<crate::http::ServiceHandle>) -> Reply {
    match service.operator_identity().await {
        Ok(answer) => (StatusCode::OK, axum::Json(answer)),
        Err(error) => failed(&error),
    }
}

/// Writes an operator-signed pilot record of `kind` from its journaled body (plan 1zq). A body
/// the kind's grammar refuses is malformed; a `rail_paused` with a cause the custody service
/// writes is refused here, since an operator's pause carries cause `operator`; the writer checks
/// the signatures, their count and the nonce.
async fn pilot_record(
    service: &crate::http::ServiceHandle,
    kind: &str,
    request: Result<axum::Json<serde_json::Value>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(body)) = request else {
        return malformed();
    };
    let Ok(event) = fbx_journal::CustodyEvent::from_operator_body(kind, &body) else {
        return malformed();
    };
    if kind == "rail_paused"
        && body.get("cause").and_then(serde_json::Value::as_str) != Some("operator")
    {
        return failed(&crate::CustodyError::Refused(
            "an operator's pause has cause operator".to_owned(),
        ));
    }
    match service.pilot_record_answer(event).await {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}

async fn pilot_account_enrolled(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<serde_json::Value>, JsonRejection>,
) -> Reply {
    pilot_record(&service, "pilot_account_enrolled", request).await
}

async fn owner_wallet_added(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<serde_json::Value>, JsonRejection>,
) -> Reply {
    pilot_record(&service, "owner_wallet_added", request).await
}

async fn owner_wallet_removed(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<serde_json::Value>, JsonRejection>,
) -> Reply {
    pilot_record(&service, "owner_wallet_removed", request).await
}

async fn owner_wallet_confirmed(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<serde_json::Value>, JsonRejection>,
) -> Reply {
    pilot_record(&service, "owner_wallet_confirmed", request).await
}

async fn pilot_house_address(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<serde_json::Value>, JsonRejection>,
) -> Reply {
    pilot_record(&service, "house_address", request).await
}

async fn rail_paused(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<serde_json::Value>, JsonRejection>,
) -> Reply {
    pilot_record(&service, "rail_paused", request).await
}

async fn rail_resumed(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<serde_json::Value>, JsonRejection>,
) -> Reply {
    pilot_record(&service, "rail_resumed", request).await
}

async fn rail_closing(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<serde_json::Value>, JsonRejection>,
) -> Reply {
    pilot_record(&service, "rail_closing", request).await
}

async fn attempt_resolved(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<serde_json::Value>, JsonRejection>,
) -> Reply {
    pilot_record(&service, "attempt_resolved", request).await
}

async fn limits_usage(
    State(service): State<crate::http::ServiceHandle>,
    query: Result<axum::extract::Query<crate::internal_protocol::LimitsUsageQuery>, QueryRejection>,
) -> Reply {
    let Ok(axum::extract::Query(query)) = query else {
        return malformed();
    };
    let account = fbx_core::AccountId::new(query.account.0);
    match service.limits_usage(query.asset.0, account).await {
        Ok((position, day, usage)) => (
            StatusCode::OK,
            axum::Json(crate::internal_protocol::limits_usage_answer(
                &usage,
                position,
                query.asset.0,
                account,
                day,
            )),
        ),
        Err(error) => failed(&error),
    }
}

async fn limits_change(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::LimitsChange>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
        return malformed();
    };
    let event = fbx_journal::CustodyEvent::LimitsChanged {
        limits: Box::new(request.limits.0.with_markets(request.markets.0)),
        nonce: request.nonce.0,
        operators: request.operators.0,
    };
    match service.limits_change_answer(event).await {
        Ok(answer) => answered(answer.position, answer.first),
        Err(error) => failed(&error),
    }
}
