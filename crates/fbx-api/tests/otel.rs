#![doc = "The OTLP/HTTP JSON documents, the answer counters and the log line of a refused answer."]

use fbx_api::otel::{AnswerMetrics, AnswerRecord, endpoint_of};
use serde_json::Value;

const A: &str = "01010101010101010101010101010101";
const START: u64 = 1_800_000_000_000_000_000;
const END: u64 = 1_800_000_000_500_000_000;

fn attr<'a>(attrs: &'a Value, key: &str) -> Option<&'a Value> {
    attrs.as_array()?.iter().find_map(|a| {
        if a.get("key")?.as_str()? == key {
            a.get("value")
        } else {
            None
        }
    })
}

fn signed() -> AnswerRecord {
    AnswerRecord {
        route: "/v1/orders".to_owned(),
        method: "POST".to_owned(),
        status: 409,
        code: Some("book_full".to_owned()),
        account: Some(A.to_owned()),
        started_ns: START,
        ended_ns: END,
    }
}

#[test]
fn an_answer_is_counted_by_route_template_status_and_code_and_the_last_answer_keeps_its_account() {
    let metrics = AnswerMetrics::new();
    metrics.record(signed());
    metrics.record(signed());
    metrics.record(AnswerRecord {
        route: "/v1/markets".to_owned(),
        method: "GET".to_owned(),
        status: 200,
        code: None,
        account: None,
        started_ns: START,
        ended_ns: END,
    });
    let counts = metrics.counts();
    assert_eq!(
        counts.get(&("/v1/orders".to_owned(), 409, "book_full".to_owned())),
        Some(&2)
    );
    assert_eq!(
        counts.get(&("/v1/markets".to_owned(), 200, String::new())),
        Some(&1)
    );
    assert_eq!(
        metrics.last_answer().expect("a last answer").route,
        "/v1/markets"
    );
    metrics.record(signed());
    let last = metrics.last_answer().expect("a signed last answer");
    assert_eq!(last.account.as_deref(), Some(A));
    assert_eq!(last.code.as_deref(), Some("book_full"));
}

#[test]
fn the_metrics_document_is_otlp_http_json_with_one_cumulative_sum_per_route_status_and_code() {
    let metrics = AnswerMetrics::new();
    metrics.record(signed());
    metrics.record(signed());
    let time = START + 60_000_000_000;
    let doc = metrics.metrics_document(time);
    let metric = &doc["resourceMetrics"][0]["scopeMetrics"][0]["metrics"][0];
    assert_eq!(metric["name"], "fbx_api_answers_total");
    let sum = &metric["sum"];
    assert_eq!(sum["aggregationTemporality"], 2);
    assert_eq!(sum["isMonotonic"], Value::Bool(true));
    let points = sum["dataPoints"].as_array().expect("data points");
    assert_eq!(points.len(), 1);
    let point = &points[0];
    assert_eq!(point["asInt"], "2");
    assert_eq!(point["timeUnixNano"], time.to_string());
    assert!(
        point["startTimeUnixNano"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    let attrs = &point["attributes"];
    assert_eq!(
        attr(attrs, "route").expect("route")["stringValue"],
        "/v1/orders"
    );
    assert_eq!(attr(attrs, "status").expect("status")["intValue"], "409");
    assert_eq!(
        attr(attrs, "code").expect("code")["stringValue"],
        "book_full"
    );
    let resource = &doc["resourceMetrics"][0]["resource"];
    assert_eq!(
        attr(&resource["attributes"], "service.name").expect("service name")["stringValue"],
        "fbx-exchange"
    );
}

#[test]
fn the_traces_document_has_one_server_span_per_answer_with_its_attributes_and_no_address() {
    let metrics = AnswerMetrics::new();
    metrics.record(signed());
    metrics.record(AnswerRecord {
        route: "/v1/feedback".to_owned(),
        method: "POST".to_owned(),
        status: 415,
        code: Some("feedback".to_owned()),
        account: None,
        started_ns: START,
        ended_ns: END,
    });
    let doc = metrics.traces_document();
    let spans = doc["resourceSpans"][0]["scopeSpans"][0]["spans"]
        .as_array()
        .expect("spans");
    assert_eq!(spans.len(), 2);
    let first = &spans[0];
    assert_eq!(first["name"], "POST /v1/orders");
    assert_eq!(first["kind"], 2);
    assert_eq!(first["startTimeUnixNano"], START.to_string());
    assert_eq!(first["endTimeUnixNano"], END.to_string());
    assert_eq!(first["traceId"].as_str().expect("trace id").len(), 32);
    assert_eq!(first["spanId"].as_str().expect("span id").len(), 16);
    let attrs = &first["attributes"];
    assert_eq!(
        attr(attrs, "http.route").expect("route")["stringValue"],
        "/v1/orders"
    );
    assert_eq!(
        attr(attrs, "http.request.method").expect("method")["stringValue"],
        "POST"
    );
    assert_eq!(
        attr(attrs, "http.response.status_code").expect("status")["intValue"],
        "409"
    );
    assert_eq!(
        attr(attrs, "fbx.code").expect("code")["stringValue"],
        "book_full"
    );
    assert_eq!(
        attr(attrs, "fbx.account").expect("account")["stringValue"],
        A
    );
    let second = &spans[1];
    assert!(attr(&second["attributes"], "fbx.account").is_none());
    let text = doc.to_string();
    assert!(!text.contains("203.0.113"));
    assert!(!text.contains("example.test"));
}

#[test]
fn a_refused_answer_log_line_holds_its_route_method_status_code_and_account_only() {
    let line = signed().log_line();
    let v: Value = serde_json::from_str(&line).expect("JSON");
    assert_eq!(v["kind"], "answer");
    assert_eq!(v["route"], "/v1/orders");
    assert_eq!(v["method"], "POST");
    assert_eq!(v["status"], 409);
    assert_eq!(v["code"], "book_full");
    assert_eq!(v["account"], A);
    let unsigned = AnswerRecord {
        account: None,
        code: None,
        ..signed()
    };
    let v: Value = serde_json::from_str(&unsigned.log_line()).expect("JSON");
    assert!(v.get("account").is_none());
    assert_eq!(v["route"], "/v1/orders");
    assert_eq!(v["status"], 409);
    assert!(v.get("code").is_some());
}

#[test]
fn the_otlp_endpoint_is_off_when_unset_or_blank_and_a_set_one_drops_a_trailing_slash() {
    assert_eq!(endpoint_of(None), None);
    assert_eq!(endpoint_of(Some("")), None);
    assert_eq!(endpoint_of(Some("  \t ")), None);
    assert_eq!(
        endpoint_of(Some(" http://collector.invalid:4318/ ")),
        Some("http://collector.invalid:4318".to_owned())
    );
}
