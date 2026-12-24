use std::collections::BTreeSet;

/// The listener a call is served on (spec 1o section 3; spec 1n for the verifier).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Listener {
    /// The custody listener, `/internal/v1/`.
    Custody,
    /// The operator listener, `/operator/v1/`.
    Operator,
    /// The verifier listener, `/internal/v1/` on its own address.
    Verifier,
}

/// What a call needs of the custody lease (spec 1o section 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lease {
    /// A custody write: `holder` and `token`, checked against the row and the unexpired lease.
    Fenced,
    /// `lease` itself: `holder` alone.
    Grants,
    /// A read, an operator call or the verifier's: no lease.
    Free,
}

/// The journal the acceptance matrix journals a call's record on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Journal {
    /// A test journal.
    Test,
    /// Spec 1c section 7's mainnet journal: a test journal refuses the call.
    Mainnet,
    /// Both, because the call's mainnet rule differs.
    Both,
    /// A plan 1zr record of a pilot-rules journal: the S6 tests journal it on the pilot-eth
    /// vectors (plan 1zr section 9, "Slice S6 build plan").
    PilotRules,
    /// A mainnet record whose state the matrix's journal never reaches.
    ///
    /// A recovery's suspended wallet, or an uncertain or ambiguous attempt: the operator tests
    /// of plans 1zq and 1zo journal it.
    Elsewhere,
}

/// What a second identical call does (spec 1o section 3's table).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repeat {
    /// A read.
    Read,
    /// Answers the record the first call wrote, with `first` false, and writes nothing.
    Answers,
    /// On a test journal writes another record; on a mainnet journal, with the same result,
    /// answers the record of that result and writes nothing.
    Broadcast,
    /// 409 `refused`, nothing written.
    Refused,
    /// `pending`: replaces the rail's report, no record.
    Replaces,
    /// `cut`: allocates a new pair, no record.
    Allocates,
    /// `lease`: section 4's rules.
    Lease,
    /// The verifier's publication: replaces the held position, no record.
    Publishes,
}

/// One internal call: its listener, method, path, lease rule, the kind of record it journals and
/// where the matrix journals it, and what a second identical call does.
pub type Call = (
    Listener,
    &'static str,
    &'static str,
    Lease,
    Option<(&'static str, Journal)>,
    Repeat,
);

/// The one list of internal calls the acceptance matrix runs (spec 1o Done when 15, 17, 20 and
/// 22), in the order its journaled calls run.
pub const CALLS: [Call; 50] = [
    (
        Listener::Custody,
        "POST",
        "/internal/v1/lease",
        Lease::Grants,
        None,
        Repeat::Lease,
    ),
    (
        Listener::Custody,
        "GET",
        "/internal/v1/verified_run",
        Lease::Free,
        None,
        Repeat::Read,
    ),
    (
        Listener::Custody,
        "GET",
        "/internal/v1/address_requests",
        Lease::Free,
        None,
        Repeat::Read,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/address",
        Lease::Fenced,
        Some(("deposit_address", Journal::Test)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/credit",
        Lease::Fenced,
        Some(("deposit_credited", Journal::Test)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/removed",
        Lease::Fenced,
        Some(("deposit_removed", Journal::Test)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/pending",
        Lease::Fenced,
        None,
        Repeat::Replaces,
    ),
    (
        Listener::Custody,
        "GET",
        "/internal/v1/watch",
        Lease::Free,
        None,
        Repeat::Read,
    ),
    (
        Listener::Custody,
        "GET",
        "/internal/v1/withdrawals",
        Lease::Free,
        None,
        Repeat::Read,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/authorize",
        Lease::Fenced,
        Some(("attempt_authorized", Journal::Mainnet)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/prepared",
        Lease::Fenced,
        Some(("withdrawal_prepared", Journal::Both)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/broadcast",
        Lease::Fenced,
        Some(("withdrawal_broadcast", Journal::Both)),
        Repeat::Broadcast,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/sent",
        Lease::Fenced,
        Some(("withdrawal_sent", Journal::Test)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/completed",
        Lease::Fenced,
        Some(("withdrawal_completed", Journal::Test)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/reopened",
        Lease::Fenced,
        Some(("withdrawal_reopened", Journal::Test)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/paid_twice",
        Lease::Fenced,
        Some(("withdrawal_paid_twice", Journal::Test)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/paid_twice_reversed",
        Lease::Fenced,
        Some(("withdrawal_paid_twice_reversed", Journal::Test)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/failed",
        Lease::Fenced,
        Some(("withdrawal_failed", Journal::Test)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/failure_reversed",
        Lease::Fenced,
        Some(("withdrawal_failure_reversed", Journal::Test)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/sweep",
        Lease::Fenced,
        Some(("sweep_requested", Journal::PilotRules)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/top_up",
        Lease::Fenced,
        Some(("top_up_requested", Journal::PilotRules)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/execution_failed",
        Lease::Fenced,
        Some(("attempt_execution_failed", Journal::PilotRules)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/recovered",
        Lease::Fenced,
        Some(("withdrawal_prepared", Journal::PilotRules)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/recovered_executed",
        Lease::Fenced,
        Some(("withdrawal_prepared", Journal::PilotRules)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/cursor",
        Lease::Fenced,
        Some(("custody_cursor", Journal::Test)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "GET",
        "/internal/v1/cursors",
        Lease::Free,
        None,
        Repeat::Read,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/cut",
        Lease::Fenced,
        None,
        Repeat::Allocates,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/reconcile",
        Lease::Fenced,
        Some(("reconciliation", Journal::Test)),
        Repeat::Refused,
    ),
    (
        Listener::Custody,
        "GET",
        "/internal/v1/journal",
        Lease::Free,
        None,
        Repeat::Read,
    ),
    (
        Listener::Custody,
        "GET",
        "/internal/v1/reference_price",
        Lease::Free,
        None,
        Repeat::Read,
    ),
    (
        Listener::Custody,
        "GET",
        "/internal/v1/rail_state",
        Lease::Free,
        None,
        Repeat::Read,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/rail_pause",
        Lease::Fenced,
        Some(("rail_paused", Journal::Mainnet)),
        Repeat::Answers,
    ),
    (
        Listener::Custody,
        "POST",
        "/internal/v1/funding_stop",
        Lease::Fenced,
        Some(("funding_stop", Journal::Mainnet)),
        Repeat::Refused,
    ),
    (
        Listener::Operator,
        "POST",
        "/operator/v1/house_address",
        Lease::Free,
        Some(("house_address", Journal::Test)),
        Repeat::Answers,
    ),
    (
        Listener::Operator,
        "POST",
        "/operator/v1/suspense_credit",
        Lease::Free,
        Some(("suspense_credited", Journal::Test)),
        Repeat::Answers,
    ),
    (
        Listener::Operator,
        "POST",
        "/operator/v1/house_adjust",
        Lease::Free,
        Some(("house_adjusted", Journal::Test)),
        Repeat::Refused,
    ),
    (
        Listener::Operator,
        "POST",
        "/operator/v1/limits_change",
        Lease::Free,
        Some(("limits_changed", Journal::Test)),
        Repeat::Refused,
    ),
    (
        Listener::Operator,
        "GET",
        "/operator/v1/identity",
        Lease::Free,
        None,
        Repeat::Read,
    ),
    (
        Listener::Operator,
        "GET",
        "/internal/v1/limits_usage",
        Lease::Free,
        None,
        Repeat::Read,
    ),
    (
        Listener::Operator,
        "POST",
        "/operator/v1/pilot/pilot_account_enrolled",
        Lease::Free,
        Some(("pilot_account_enrolled", Journal::Mainnet)),
        Repeat::Refused,
    ),
    (
        Listener::Operator,
        "POST",
        "/operator/v1/pilot/owner_wallet_added",
        Lease::Free,
        Some(("owner_wallet_added", Journal::Mainnet)),
        Repeat::Refused,
    ),
    (
        Listener::Operator,
        "POST",
        "/operator/v1/pilot/owner_wallet_removed",
        Lease::Free,
        Some(("owner_wallet_removed", Journal::Mainnet)),
        Repeat::Refused,
    ),
    (
        Listener::Operator,
        "POST",
        "/operator/v1/pilot/house_address",
        Lease::Free,
        Some(("house_address", Journal::Mainnet)),
        Repeat::Refused,
    ),
    (
        Listener::Operator,
        "POST",
        "/operator/v1/pilot/rail_paused",
        Lease::Free,
        Some(("rail_paused", Journal::Mainnet)),
        Repeat::Refused,
    ),
    (
        Listener::Operator,
        "POST",
        "/operator/v1/pilot/rail_resumed",
        Lease::Free,
        Some(("rail_resumed", Journal::Mainnet)),
        Repeat::Refused,
    ),
    (
        Listener::Operator,
        "POST",
        "/operator/v1/pilot/rail_closing",
        Lease::Free,
        Some(("rail_closing", Journal::Mainnet)),
        Repeat::Refused,
    ),
    (
        Listener::Operator,
        "POST",
        "/operator/v1/pilot/owner_wallet_confirmed",
        Lease::Free,
        Some(("owner_wallet_confirmed", Journal::Elsewhere)),
        Repeat::Refused,
    ),
    (
        Listener::Operator,
        "POST",
        "/operator/v1/pilot/attempt_resolved",
        Lease::Free,
        Some(("attempt_resolved", Journal::Elsewhere)),
        Repeat::Refused,
    ),
    (
        Listener::Verifier,
        "GET",
        "/internal/v1/segment_definitions",
        Lease::Free,
        None,
        Repeat::Read,
    ),
    (
        Listener::Verifier,
        "POST",
        "/internal/v1/verified_run",
        Lease::Free,
        None,
        Repeat::Publishes,
    ),
];

/// Panics, naming each one, unless every call the three internal routers route is on the list
/// under its listener and every listed call is routed there; the routers' calls are read from
/// their own build, the routers the binary serves.
pub fn the_list_is_the_routers() {
    let routed: BTreeSet<(Listener, &str, &str)> = [
        (Listener::Custody, fbx_api::internal::custody_calls()),
        (Listener::Operator, fbx_api::internal::operator_calls()),
        (Listener::Verifier, fbx_api::internal::verifier_calls()),
    ]
    .into_iter()
    .flat_map(|(listener, calls)| {
        calls
            .into_iter()
            .map(move |(method, path)| (listener, method, path))
    })
    .collect();
    let listed: BTreeSet<(Listener, &str, &str)> = CALLS
        .iter()
        .map(|&(listener, method, path, ..)| (listener, method, path))
        .collect();
    assert_eq!(listed.len(), CALLS.len(), "the list names each call once");
    let unlisted: Vec<_> = routed.difference(&listed).collect();
    let unrouted: Vec<_> = listed.difference(&routed).collect();
    assert!(
        unlisted.is_empty() && unrouted.is_empty(),
        "routed but not on the list: {unlisted:?}; on the list but not routed: {unrouted:?}"
    );
}
