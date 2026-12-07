//! The recovery gate (plan 1zp sections 17 and 18): a restored exchange keeps every listener
//! closed until every rail of its journal is paused.
//!
//! `fbx-exchange restore` marks the data directory with [`MARKER`] before it reads anything.
//! A start that finds the marker on a journal with pausable rails (a mainnet or rehearsal
//! journal) answers every request on every listener with the typed 503 `recovering`, except
//! `GET /v1/live` (200, the process answers) and the operator's pin read and one-key pause
//! ([`OPERATOR_OPEN`]), until each rail's pause is live in the journal. Then it removes the
//! marker and opens. A journal without such rails has nothing to pause: its start removes the
//! marker and serves. The marker is a file and not a journal record on purpose: no record kind
//! or pause cause is added, so a mainnet journal's frozen format is not touched.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::{self, Next};
use axum::response::Response;

use crate::http::ServiceHandle;
use crate::unavailable;

/// The marker's file name in the exchange's data directory.
pub const MARKER: &str = "recovery-pending";

/// The operator listener's calls that stay open while the gate holds, each `(method, path)`:
/// the pin read and the one-key pause, the only way to open the gate.
pub const OPERATOR_OPEN: [(&str, &str); 2] = [
    ("GET", "/operator/v1/identity"),
    ("POST", "/operator/v1/pilot/rail_paused"),
];

/// Marks `data_dir` as holding a restored journal, flushed to disk. Marking twice changes
/// nothing.
///
/// # Errors
///
/// Fails if the file or the directory cannot be created or flushed.
pub fn mark(data_dir: &Path) -> io::Result<()> {
    match File::create_new(data_dir.join(MARKER)) {
        Ok(file) => file.sync_all()?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    File::open(data_dir)?.sync_all()
}

/// Whether `data_dir` carries the marker.
///
/// # Errors
///
/// Fails if the marker's presence cannot be determined.
pub fn pending(data_dir: &Path) -> io::Result<bool> {
    match data_dir.join(MARKER).symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => data_dir.metadata().map(|_| false),
        Err(e) => Err(e),
    }
}

fn clear(data_dir: &Path) -> io::Result<()> {
    match std::fs::remove_file(data_dir.join(MARKER)) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    File::open(data_dir)?.sync_all()
}

struct Gate {
    data_dir: PathBuf,
    rails: Vec<String>,
    handle: ServiceHandle,
    open: AtomicBool,
    checking: tokio::sync::Mutex<()>,
}

impl Gate {
    async fn opened(&self) -> bool {
        if self.open.load(Ordering::Acquire) {
            return true;
        }
        let _one_at_a_time = self.checking.lock().await;
        if self.open.load(Ordering::Acquire) {
            return true;
        }
        for rail in &self.rails {
            let state = self.handle.rail_state(rail.clone()).await;
            if !state.is_ok_and(|state| !state.paused.is_empty()) {
                return false;
            }
        }
        if let Err(e) = clear(&self.data_dir) {
            eprintln!(
                "every rail is paused, but the recovery marker {} cannot be removed, so this exchange stays closed: {e}",
                self.data_dir.join(MARKER).display()
            );
            return false;
        }
        eprintln!("every rail is paused: the recovered exchange opens its routes");
        self.open.store(true, Ordering::Release);
        true
    }
}

#[derive(Clone)]
struct Closed {
    gate: Arc<Gate>,
    open: &'static [(&'static str, &'static str)],
}

async fn closed_until_paused(
    State(closed): State<Closed>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    if closed.open.contains(&(method.as_str(), path.as_str())) || closed.gate.opened().await {
        return next.run(request).await;
    }
    if path == "/v1/live" && (method == Method::GET || method == Method::HEAD) {
        unavailable::live(unavailable::State::Recovering)
    } else {
        unavailable::refused(unavailable::State::Recovering)
    }
}

/// Closes a recovered exchange's listeners until every rail of its journal is paused.
///
/// While the gate holds, each guarded listener answers `GET /v1/live` 200 with the state
/// `recovering`, and every other request the typed 503 `recovering`, `/v1/status` included;
/// the operator listener also serves [`OPERATOR_OPEN`]. One gate serves every listener, so the
/// last pause opens them all.
pub struct Guard {
    gate: Option<Arc<Gate>>,
}

impl std::fmt::Debug for Guard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Guard")
            .field("closed", &self.gate.is_some())
            .finish()
    }
}

impl Guard {
    /// The guard of an exchange whose data directory is `data_dir`. It closes nothing unless
    /// `data_dir` carries the marker and the journal is a pilot-rules journal with rails; a
    /// journal without rails loses the marker here.
    ///
    /// # Errors
    ///
    /// Fails if the marker's presence cannot be determined or it cannot be removed, or an
    /// exchange without an operator listener would stay closed for good.
    pub fn new(
        data_dir: &Path,
        pilot_rules: bool,
        rails: Vec<String>,
        operator_listener: bool,
        handle: ServiceHandle,
    ) -> Result<Self, String> {
        let shown = data_dir.join(MARKER).display().to_string();
        if !pending(data_dir).map_err(|e| format!("checking the recovery marker {shown}: {e}"))? {
            return Ok(Self { gate: None });
        }
        if !pilot_rules || rails.is_empty() {
            clear(data_dir).map_err(|e| format!("removing the recovery marker {shown}: {e}"))?;
            return Ok(Self { gate: None });
        }
        if !operator_listener {
            return Err(format!(
                "the recovery marker {shown} keeps this exchange closed until an operator pauses its rails, and FBX_OPERATOR_LISTEN is not set"
            ));
        }
        eprintln!(
            "The exchange was restored: every listener answers 503 recovering until every rail is paused ({}). Pause them through the operator listener (docs/pilot-runbook.md, R9).",
            rails.join(", ")
        );
        Ok(Self {
            gate: Some(Arc::new(Gate {
                data_dir: data_dir.to_path_buf(),
                rails,
                handle,
                open: AtomicBool::new(false),
                checking: tokio::sync::Mutex::new(()),
            })),
        })
    }

    fn closed(&self, router: Router, open: &'static [(&'static str, &'static str)]) -> Router {
        match &self.gate {
            None => router,
            Some(gate) => router.layer(middleware::from_fn_with_state(
                Closed {
                    gate: Arc::clone(gate),
                    open,
                },
                closed_until_paused,
            )),
        }
    }

    /// The public listener's `router` as it is served.
    pub fn public(&self, router: Router) -> Router {
        self.closed(router, &[])
    }

    /// The custody listener's `router` as it is served: every custody call closed.
    pub fn custody(&self, router: Router) -> Router {
        self.closed(router, &[])
    }

    /// The operator listener's `router` as it is served: [`OPERATOR_OPEN`] stays open.
    pub fn operator(&self, router: Router) -> Router {
        self.closed(router, &OPERATOR_OPEN)
    }

    /// The verifier listener's `router` as it is served: every call closed.
    pub fn verifier(&self, router: Router) -> Router {
        self.closed(router, &[])
    }
}

/// `public` as it is served: [`Guard::public`] of the guard [`Guard::new`] makes.
///
/// # Errors
///
/// As [`Guard::new`].
pub fn guard(
    public: Router,
    data_dir: &Path,
    pilot_rules: bool,
    rails: Vec<String>,
    operator_listener: bool,
    handle: ServiceHandle,
) -> Result<Router, String> {
    Ok(Guard::new(data_dir, pilot_rules, rails, operator_listener, handle)?.public(public))
}
