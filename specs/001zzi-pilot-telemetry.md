# Plan 1zzi: see what users do and what breaks

Status: plan, 2026-12-29. Class B (read models, identity database, routine deploy tooling). The
pilot has been open to the public since 2026-12-29 with test money. The operator has `pilot-ops.sh
who` and `health`; neither says which step people stop at or which refusal codes they meet.

## 1. Two operator commands

`deploy/aws/pilot-ops.sh funnel [hours]` (default 24, from 1 to 720) reads the identity store, the
journal and the front and exchange logs on the host and prints, per UTC hour of sign-up and in
total, how many people started sign-up, verified the email code, enrolled the authenticator,
opened an account, claimed test money, placed a first order and got a first fill; where they stop;
and the median time between each pair of steps. A person is a Kratos identity; the stages come
from `kratos.identities.created_at`, `identity_verifiable_addresses.verified_at`,
`identity_credentials` of type `totp`, and the journal's first `account_opened`, `faucet_credit`,
`order_accepted` and `fill` per account joined through `identity.account`. The cohort is the people
whose sign-up started in the window. The output holds counts and times only: never an email
address, an identity id or an address.

`deploy/aws/pilot-ops.sh errors [hours]` prints every refusal code the API answered in the window:
4xx by status, code and route template; 429 by limit code and route; 5xx by status, code and route;
then the page errors stored in the identity database by view, status and code, and the front log's
5xx count. It reads the exchange's own answer lines (section 2) and never prints a request body, an
address, an email or an account id.

## 2. The exchange's answers

The public router wraps every route in one middleware. It records each answer by route template
(`MatchedPath`), status and refusal code in memory, and for a refused or failed answer (status 400
or above) writes one JSON line to standard error:
`{"kind":"answer","route":...,"method":...,"status":...,"code":...,"account":...}`, with `account`
only when a key or session signed the request in. No address and no body are written. The code
comes from the response the API already builds (`ApiError` and write `Answer` carry it); a mapped
route that answers without one logs `code: null`. This is the same channel as the exchange's
existing log lines; `health` gains the exchange's 5xx count from it.

## 3. Page errors

`deploy/front/site/report.js`, loaded before `app.js`, reports the page's own uncaught JavaScript
errors and failed requests to `POST /v1/page-error` with `{"message","view","status","code"}`. The
message is cut to 300 characters, with addresses, URLs, `<`, `>` and control characters removed;
a request path is reduced to its shape (ids become `:id`, the query dropped); duplicate reports
are dropped for 60 seconds; the report sends no cookies. No stack, no body, no address.

The endpoint takes no key and needs no sign-in, as feedback does, and holds feedback's limits: the
same per-identity and per-network buckets (`EndpointLimits`) and the same daily ceiling
(`daily.feedback`, `Count::Feedback`); its refusals are `page_error` (400, 415),
`page_error_rate` and `page_error_paused` (429) beside the shared `rate` (429). A row goes to the
identity database's `page_error` table (migration V11: `received_at`, nullable `identity`, `view`,
nullable `status` and `code`, `message`), read by `pilot-ops.sh errors`. Feedback's cleaning rules
apply (`support::clean_message`, `view_ok`) plus `code_ok`: lower-case letters, digits and `_`.

## 4. OpenTelemetry

Traces and metrics leave through the standard OTLP/HTTP JSON protocol of the OpenTelemetry
specification: `POST <OTEL_EXPORTER_OTLP_ENDPOINT>/v1/metrics` and `/v1/traces` with
`Content-Type: application/json`, off unless `OTEL_EXPORTER_OTLP_ENDPOINT` is set. The metrics
document carries one cumulative sum, `fbx_api_answers_total`, per route template, status and code
with the attributes `route`, `status`, `code`; the traces document carries one server span per
recent answer with the same attributes and the account when signed in, in a bounded buffer of
1,000. Export runs every `fbx_budget::OTEL_EXPORT_EVERY` (60 s), each request bounded by
`OTEL_EXPORT_BOUND` (5 s); a failed export logs its kind or status only, never the endpoint or a
body. `App::start` in the binary calls `App::telemetry`, so a collector can be attached later by
setting the environment variable, with no code change and no new container in this slice.

Searched 2026-12-29: the standard Rust exporter is `opentelemetry-otlp`
(docs.rs/opentelemetry-otlp), which sends OTLP over gRPC or HTTP (protobuf or JSON) to any
collector (opentelemetry.io/docs/languages/rust/exporters/). This workspace has no
`opentelemetry*` crate in `Cargo.toml` or `Cargo.lock` (only `tracing` transitively), and this slice
may not run Cargo, so it cannot update `Cargo.lock` for their crate graph; the workspace also
denies more than one version of any crate (`deny.toml`). The exporter here therefore speaks the
same standard OTLP/HTTP JSON wire format over the existing `reqwest` and `serde_json`, with no new
dependency. When a Cargo slice adds the standard crates, it replaces this module behind the same
endpoint setting and documents.

## 5. Checks

`check/pilot_ops_report_selftest.py` runs `pilot-ops.sh funnel` and `errors` through a stand-in
`ssh` and `docker` against fixtures and checks totals, per-hour rows, stop counts, medians, refusal
groups, page-error counts, bad hours refused before the host, and no address or email in output.
`check/page_error_report_selftest.py` runs `report.js` under Node with a stand-in `window` and
`fetch` and checks the request's fields, sanitising, dedupe and the endpoint path; it also checks
`app.js` calls it. Rust tests in `crates/fbx-api/tests` cover the endpoint, its limits, storage,
the answer counters and log line, and the OTLP documents and off-by-default endpoint. `PASS` from
the two local selftests; on the build server `cargo +1.96.0 test -p fbx-api --locked` (needs Cargo,
not run in this slice).
