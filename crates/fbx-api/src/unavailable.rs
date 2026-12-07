//! The answers of a process that does not serve right now (plan 1zg section 5.4): each 503's
//! typed code, the wait its `Retry-After` asks for, and what its sender may assume.

use std::time::Duration;

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// Why a request was answered 503.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// The writer lost its lease or stopped.
    Stopped,
    /// A part the request needed (the key store, the identity service, the service task) did
    /// not answer.
    Unavailable,
    /// The clock cannot be trusted; the writer wrote nothing.
    Clock,
    /// A records outage refused the request before the writer.
    RecordsUnavailable,
    /// The request may have been recorded; its answer waits for the bucket.
    RecordsUnavailablePending,
    /// The writer is journaling the scheduled times it missed; it took nothing but a cancel.
    Resuming,
    /// The rail is paused; the writer wrote nothing.
    Paused,
    /// The account is being opened.
    Opening,
    /// A custody read or write in a records outage.
    Records,
    /// No verified backup position is known yet.
    Backup,
    /// No reference price is known (the internal `reference_price`).
    Price,
    /// This process holds no lease: it waits to take over from the writer (plan 1zg slice 2).
    Standby,
    /// A recovered exchange keeps its routes closed until every rail of its journal is paused
    /// (plan 1zp sections 17 and 18).
    Recovering,
}

/// What the sender of a refused request may assume (plan 1zg section 5.4, "Which answers mean
/// not done").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The request surely changed nothing; it may be sent again as it was.
    NotApplied,
    /// The request may have been applied; an order is retried only on its `client_id`, and a
    /// modify or cancel is never resent blind.
    Unknown,
}

impl Outcome {
    /// The answer's `outcome` field.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::NotApplied => "not_applied",
            Self::Unknown => "unknown",
        }
    }
}

impl Unavailable {
    /// The status of every answer this type makes.
    pub const STATUS: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

    /// Every reason, so a test can answer each.
    pub const ALL: [Self; 13] = [
        Self::Stopped,
        Self::Unavailable,
        Self::Clock,
        Self::RecordsUnavailable,
        Self::RecordsUnavailablePending,
        Self::Resuming,
        Self::Paused,
        Self::Opening,
        Self::Records,
        Self::Backup,
        Self::Price,
        Self::Standby,
        Self::Recovering,
    ];

    /// The answer's `code` field.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Unavailable => "unavailable",
            Self::Clock => "clock",
            Self::RecordsUnavailable => "records_unavailable",
            Self::RecordsUnavailablePending => "records_unavailable_pending",
            Self::Resuming => "resuming",
            Self::Paused => "paused",
            Self::Opening => "opening",
            Self::Records => "records",
            Self::Backup => "backup",
            Self::Price => "price",
            Self::Standby => "standby",
            Self::Recovering => "recovering",
        }
    }

    /// The wait the answer's `Retry-After` asks for.
    #[must_use]
    pub const fn retry_after(self) -> Duration {
        match self {
            Self::Stopped
            | Self::Unavailable
            | Self::Resuming
            | Self::Opening
            | Self::Backup
            | Self::Price
            | Self::Standby => fbx_budget::RETRY_AFTER,
            Self::Clock
            | Self::RecordsUnavailable
            | Self::RecordsUnavailablePending
            | Self::Records => fbx_budget::RETRY_AFTER_OUTAGE,
            Self::Paused | Self::Recovering => fbx_budget::RETRY_AFTER_HELD,
        }
    }

    /// Whether the refused request surely changed nothing.
    #[must_use]
    pub const fn outcome(self) -> Outcome {
        match self {
            Self::Resuming
            | Self::RecordsUnavailable
            | Self::Clock
            | Self::Paused
            | Self::Standby
            | Self::Recovering => Outcome::NotApplied,
            Self::Stopped
            | Self::Unavailable
            | Self::RecordsUnavailablePending
            | Self::Opening
            | Self::Records
            | Self::Backup
            | Self::Price => Outcome::Unknown,
        }
    }

    /// Adds the answer's `Retry-After` to `response`.
    pub fn mark(self, response: &mut Response) {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, seconds(self.retry_after()));
    }

    /// The internal listeners' 503 body: `code` and `outcome`; their `Retry-After` is
    /// [`fbx_budget::RETRY_AFTER`], which each internal reason asks for.
    #[must_use]
    pub fn body(self) -> serde_json::Value {
        serde_json::json!({"code": self.code(), "outcome": self.outcome().name()})
    }

    /// A 503 with only `code`, `message` and `outcome`, for routes that carry no watermark.
    #[must_use]
    pub fn answer(self, message: &str) -> Response {
        let mut response = (
            Self::STATUS,
            axum::Json(serde_json::json!({
                "code": self.code(),
                "message": message,
                "outcome": self.outcome().name(),
            })),
        )
            .into_response();
        self.mark(&mut response);
        response
    }
}

fn seconds(wait: Duration) -> HeaderValue {
    HeaderValue::from(wait.as_secs())
}

/// What `GET /v1/status` and `GET /v1/live` say this process is doing (plan 1zg section 5.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// This process holds the lease and serves.
    Serving,
    /// The writer is journaling the scheduled times it missed.
    Resuming,
    /// A records outage, or a server loop that has not stepped within its bound, holds trading.
    Paused,
    /// The writer lost its lease or stopped.
    Stopped,
    /// This process waits for the lease another holds.
    Standby,
    /// A restored exchange waits for every rail of its journal to be paused (plan 1zp section
    /// 17).
    Recovering,
}

impl State {
    /// The answers' `state` field.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Serving => "serving",
            Self::Resuming => "resuming",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
            Self::Standby => "standby",
            Self::Recovering => "recovering",
        }
    }

    /// What `GET /v1/status` says in this state.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Serving => "serving",
            Self::Resuming => "journaling the scheduled times missed while down",
            Self::Paused => "trading paused: records unavailable",
            Self::Stopped => "the writer has stopped",
            Self::Standby => "a standby: another process holds the writer lease",
            Self::Recovering => "this exchange was restored: it serves after every rail is paused",
        }
    }

    /// The refusal a request other than a cancel gets in this state, none while serving.
    #[must_use]
    pub const fn refusal(self) -> Option<Unavailable> {
        match self {
            Self::Serving => None,
            Self::Resuming => Some(Unavailable::Resuming),
            Self::Paused => Some(Unavailable::RecordsUnavailable),
            Self::Stopped => Some(Unavailable::Stopped),
            Self::Standby => Some(Unavailable::Standby),
            Self::Recovering => Some(Unavailable::Recovering),
        }
    }
}

/// `GET /v1/live`: 200 with the state in every state.
#[must_use]
pub fn live(state: State) -> Response {
    (
        StatusCode::OK,
        axum::Json(serde_json::json!({"state": state.name()})),
    )
        .into_response()
}

/// The typed 503 a request gets in `state`: `state`, `code`, `message` and `outcome`, with its
/// `Retry-After`. A state that serves answers [`Unavailable::Unavailable`].
#[must_use]
pub fn refused(state: State) -> Response {
    let why = state.refusal().unwrap_or(Unavailable::Unavailable);
    let mut response = (
        Unavailable::STATUS,
        axum::Json(serde_json::json!({
            "state": state.name(),
            "code": why.code(),
            "message": state.message(),
            "outcome": why.outcome().name(),
        })),
    )
        .into_response();
    why.mark(&mut response);
    response
}

/// What every listener of a process without the lease answers (plan 1zg rule 3).
///
/// `GET /v1/live` is 200 with the state, and `HEAD /v1/live` the same with no body (RFC 9110
/// section 9.3.2); every other request, any method on any path `/v1/status` and `/v1/live`
/// included, gets the state's typed 503, never a 405.
pub fn holding(state: State) -> axum::Router {
    let refusal = move || refused(state);
    axum::Router::new()
        .route(
            "/v1/live",
            axum::routing::get(move || async move { live(state) })
                .fallback(move || async move { refusal() }),
        )
        .route(
            "/v1/status",
            axum::routing::any(move || async move { refusal() }),
        )
        .fallback(move || async move { refusal() })
}

/// Gives a 503 from a listener whose answers carry no typed code of their own (the custody,
/// operator and verifier listeners) the shortest `Retry-After`.
pub(crate) async fn retry_after_on_503(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let mut response = next.run(request).await;
    if response.status() == StatusCode::SERVICE_UNAVAILABLE
        && !response.headers().contains_key(header::RETRY_AFTER)
    {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, seconds(fbx_budget::RETRY_AFTER));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::Unavailable;

    #[tokio::test]
    async fn every_typed_503_carries_its_code_retry_after_and_outcome() {
        use http_body_util::BodyExt;
        for why in Unavailable::ALL {
            let answer = why.answer("why");
            assert_eq!(answer.status(), Unavailable::STATUS, "{why:?}");
            let wait = answer
                .headers()
                .get(axum::http::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok());
            assert_eq!(wait, Some(why.retry_after().as_secs()), "{why:?}");
            let body: serde_json::Value = serde_json::from_slice(
                &answer
                    .into_body()
                    .collect()
                    .await
                    .expect("a body")
                    .to_bytes(),
            )
            .expect("JSON");
            assert_eq!(body["code"], why.code(), "{why:?}");
            assert_eq!(body["outcome"], why.outcome().name(), "{why:?}");
            assert_eq!(why.body()["outcome"], why.outcome().name(), "{why:?}");
        }
    }
}
