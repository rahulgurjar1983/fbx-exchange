//! Standard OTLP/HTTP JSON export of answer metrics and request traces, off unless
//! `OTEL_EXPORTER_OTLP_ENDPOINT` is set.
//!
//! Results are counted in memory by route template, status and refusal code; the exporter posts
//! one cumulative sum per answer to `<endpoint>/v1/metrics` and one server span per recent answer
//! to `<endpoint>/v1/traces`, as the OpenTelemetry Protocol's JSON encoding over HTTP.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

const ENDPOINT_VAR: &str = "OTEL_EXPORTER_OTLP_ENDPOINT";
const RESOURCE_SERVICE_NAME: &str = "fbx-exchange";
const METRIC_NAME: &str = "fbx_api_answers_total";
const SPAN_BUFFER: usize = 1_000;

/// One answered public API request, kept for the structured log line and traces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerRecord {
    /// The route template, or `unmatched` for a path no route matched.
    pub route: String,
    /// The HTTP method.
    pub method: String,
    /// The HTTP status answered.
    pub status: u16,
    /// The refusal code, if the answer carries one.
    pub code: Option<String>,
    /// The account, as 32 lower-case hex digits, when the request was signed in.
    pub account: Option<String>,
    /// When the request started, Unix nanoseconds.
    pub started_ns: u64,
    /// When the request ended, Unix nanoseconds.
    pub ended_ns: u64,
}

impl AnswerRecord {
    /// The structured log line for a refused or failed answer: route template, method, status,
    /// code, and the account when signed in, never an address or a body.
    #[must_use]
    pub fn log_line(&self) -> String {
        let mut line = json!({
            "kind": "answer",
            "route": &self.route,
            "method": &self.method,
            "status": self.status,
            "code": &self.code,
        });
        if let Some(account) = &self.account
            && let Value::Object(map) = &mut line
        {
            map.insert("account".to_owned(), Value::from(account.clone()));
        }
        line.to_string()
    }
}

/// The answers counted by route template, status and refusal code, and the recent spans.
#[derive(Debug)]
pub struct AnswerMetrics {
    start_ns: u64,
    counts: Mutex<BTreeMap<(String, u16, String), u64>>,
    spans: Mutex<VecDeque<AnswerRecord>>,
    last: Mutex<Option<AnswerRecord>>,
}

impl Default for AnswerMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl AnswerMetrics {
    /// Empty counts and spans, with the process's start time as the counters' start.
    #[must_use]
    pub fn new() -> Self {
        Self {
            start_ns: unix_nanos(),
            counts: Mutex::new(BTreeMap::new()),
            spans: Mutex::new(VecDeque::new()),
            last: Mutex::new(None),
        }
    }

    /// Counts one answer by route template, status and refusal code, keeps it as the last
    /// answer, and appends its span to the bounded buffer.
    pub fn record(&self, record: AnswerRecord) {
        let key = (
            record.route.clone(),
            record.status,
            record.code.clone().unwrap_or_default(),
        );
        {
            let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
            counts
                .entry(key)
                .and_modify(|n| *n = n.saturating_add(1))
                .or_insert(1);
        }
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(record.clone());
        let mut spans = self.spans.lock().unwrap_or_else(PoisonError::into_inner);
        if spans.len() >= SPAN_BUFFER {
            let _ = spans.pop_front();
        }
        spans.push_back(record);
    }

    /// The counts so far by route template, status and refusal code, `""` when there is none.
    #[must_use]
    pub fn counts(&self) -> BTreeMap<(String, u16, String), u64> {
        self.counts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The last answer recorded, with its account when signed in.
    #[must_use]
    pub fn last_answer(&self) -> Option<AnswerRecord> {
        self.last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The OTLP/HTTP JSON metrics document at `time_ns`, one cumulative sum per answer.
    #[must_use]
    pub fn metrics_document(&self, time_ns: u64) -> Value {
        let counts = self.counts();
        let points: Vec<Value> = counts
            .iter()
            .map(|((route, status, code), count)| {
                json!({
                    "attributes": [
                        string_attr("route", route),
                        {"key": "status", "value": {"intValue": status.to_string()}},
                        string_attr("code", code),
                    ],
                    "startTimeUnixNano": self.start_ns.to_string(),
                    "timeUnixNano": time_ns.to_string(),
                    "asInt": count.to_string(),
                })
            })
            .collect();
        json!({
            "resourceMetrics": [{
                "resource": resource(),
                "scopeMetrics": [{
                    "scope": {"name": RESOURCE_SERVICE_NAME},
                    "metrics": [{
                        "name": METRIC_NAME,
                        "description": "Public API answers by route template, status and refusal code",
                        "unit": "1",
                        "sum": {
                            "dataPoints": points,
                            "aggregationTemporality": 2,
                            "isMonotonic": true,
                        }
                    }]
                }]
            }]
        })
    }

    /// The OTLP/HTTP JSON traces document for the buffered answers.
    #[must_use]
    pub fn traces_document(&self) -> Value {
        let spans = self.pending_spans();
        let rendered: Vec<Value> = spans
            .iter()
            .enumerate()
            .map(|(i, span)| {
                let index = u64::try_from(i).unwrap_or(u64::MAX);
                let trace_id = format!("{:016x}{:016x}", span.started_ns | 1, span.ended_ns | 1);
                let span_id = format!(
                    "{:016x}",
                    span.started_ns.saturating_add(index).saturating_add(1)
                );
                let mut attrs = vec![
                    string_attr("http.route", &span.route),
                    string_attr("http.request.method", &span.method),
                    int_attr("http.response.status_code", u64::from(span.status)),
                ];
                if let Some(code) = &span.code {
                    attrs.push(string_attr("fbx.code", code));
                }
                if let Some(account) = &span.account {
                    attrs.push(string_attr("fbx.account", account));
                }
                json!({
                    "traceId": trace_id,
                    "spanId": span_id,
                    "name": format!("{} {}", span.method, span.route),
                    "kind": 2,
                    "startTimeUnixNano": span.started_ns.to_string(),
                    "endTimeUnixNano": span.ended_ns.to_string(),
                    "attributes": attrs,
                })
            })
            .collect();
        json!({
            "resourceSpans": [{
                "resource": resource(),
                "scopeSpans": [{
                    "scope": {"name": RESOURCE_SERVICE_NAME},
                    "spans": rendered,
                }]
            }]
        })
    }

    fn pending_spans(&self) -> Vec<AnswerRecord> {
        self.spans
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    fn acknowledge(&self, count: usize) {
        let mut spans = self.spans.lock().unwrap_or_else(PoisonError::into_inner);
        for _ in 0..count.min(spans.len()) {
            let _ = spans.pop_front();
        }
    }
}

fn resource() -> Value {
    json!({
        "attributes": [string_attr("service.name", RESOURCE_SERVICE_NAME)]
    })
}

fn string_attr(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

fn int_attr(key: &str, value: u64) -> Value {
    json!({"key": key, "value": {"intValue": value.to_string()}})
}

/// The current Unix time in nanoseconds, saturating past `u64::MAX`.
#[must_use]
pub fn unix_nanos() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

/// The OTLP endpoint from a setting: `None` when unset or blank, else with no trailing slash.
#[must_use]
pub fn endpoint_of(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| v.trim_end_matches('/').to_owned())
}

/// The OTLP/HTTP JSON endpoint from `OTEL_EXPORTER_OTLP_ENDPOINT`, or `None` when export is off.
#[must_use]
pub fn endpoint_from_env() -> Option<String> {
    endpoint_of(std::env::var(ENDPOINT_VAR).ok().as_deref())
}

/// Starts the OTLP/HTTP JSON exporter when `OTEL_EXPORTER_OTLP_ENDPOINT` is set; otherwise does
/// nothing. Metrics and traces are sent every [`fbx_budget::OTEL_EXPORT_EVERY`], each request
/// bounded by [`fbx_budget::OTEL_EXPORT_BOUND`].
pub fn spawn_from_env(metrics: &Arc<AnswerMetrics>) {
    let Some(base) = endpoint_from_env() else {
        return;
    };
    let metrics_url = reqwest::Url::parse(&format!("{base}/v1/metrics"));
    let traces_url = reqwest::Url::parse(&format!("{base}/v1/traces"));
    let (Ok(metrics_url), Ok(traces_url)) = (metrics_url, traces_url) else {
        eprintln!("otel: export off: OTEL_EXPORTER_OTLP_ENDPOINT is not a URL");
        return;
    };
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(fbx_budget::OTEL_EXPORT_BOUND)
        .build();
    let Ok(client) = client else {
        eprintln!("otel: export off: the HTTP client did not build");
        return;
    };
    let metrics = Arc::clone(metrics);
    tokio::spawn(async move {
        export_loop(client, metrics_url, traces_url, metrics).await;
    });
}

async fn export_loop(
    client: reqwest::Client,
    metrics_url: reqwest::Url,
    traces_url: reqwest::Url,
    metrics: Arc<AnswerMetrics>,
) {
    let mut every = tokio::time::interval(fbx_budget::OTEL_EXPORT_EVERY);
    loop {
        every.reset();
        every.tick().await;
        if !metrics.counts().is_empty() {
            let body = metrics.metrics_document(unix_nanos()).to_string();
            if let Err(why) = post_json(&client, &metrics_url, &body).await {
                eprintln!("otel: metrics export failed: {why}");
            }
        }
        let pending = metrics.pending_spans();
        if !pending.is_empty() {
            let body = metrics.traces_document().to_string();
            match post_json(&client, &traces_url, &body).await {
                Ok(()) => metrics.acknowledge(pending.len()),
                Err(why) => eprintln!("otel: traces export failed: {why}"),
            }
        }
    }
}

async fn post_json(client: &reqwest::Client, url: &reqwest::Url, body: &str) -> Result<(), String> {
    let sent = client
        .post(url.clone())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body.to_owned())
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                "timeout".to_owned()
            } else if e.is_connect() {
                "connect".to_owned()
            } else {
                "request".to_owned()
            }
        })?;
    let status = sent.status();
    if status.is_success() {
        Ok(())
    } else {
        Err(format!("status {}", status.as_u16()))
    }
}
