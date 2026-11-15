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

/// The custody listener's routes.
pub fn custody<S: Clone + Send + Sync + 'static>(service: S) -> Router {
    Router::<S>::new().with_state(service)
}

/// The operator listener's routes.
pub fn operator<S: Clone + Send + Sync + 'static>(service: S) -> Router {
    Router::<S>::new().with_state(service)
}

/// The verifier listener's routes.
pub fn verifier<S: Clone + Send + Sync + 'static>(service: S) -> Router {
    Router::<S>::new().with_state(service)
}

/// The custody listener's implemented protocol routes.
pub fn custody_api(service: crate::http::ServiceHandle) -> Router {
    Router::new()
        .route("/internal/v1/address", axum::routing::post(address))
        .route("/internal/v1/lease", axum::routing::post(lease))
        .route(
            "/internal/v1/verified_run",
            axum::routing::get(verified_run),
        )
        .with_state(service)
}

/// The operator listener's implemented protocol routes.
pub fn operator_api(service: crate::http::ServiceHandle) -> Router {
    Router::new()
        .route(
            "/operator/v1/house_address",
            axum::routing::post(house_address),
        )
        .with_state(service)
}

async fn address(
    State(service): State<crate::http::ServiceHandle>,
    request: Result<axum::Json<crate::internal_protocol::Address>, JsonRejection>,
) -> Reply {
    let Ok(axum::Json(request)) = request else {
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
