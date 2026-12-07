//! The recovery gate (plan 1zp section 14): a restored exchange keeps its public routes closed
//! until every rail of its journal is paused.
//!
//! `fbx-exchange restore` marks the data directory with [`MARKER`] before it reads anything.
//! A start that finds the marker on a journal with pausable rails (a mainnet or rehearsal
//! journal) answers every public request with the typed 503 `recovering`, and serves the
//! operator listener, until each rail's pause is live in the journal. Then it removes the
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
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};

use crate::http::ServiceHandle;
use crate::unavailable::Unavailable;

/// The marker's file name in the exchange's data directory.
pub const MARKER: &str = "recovery-pending";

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
        eprintln!("every rail is paused: the recovered exchange opens its public routes");
        self.open.store(true, Ordering::Release);
        true
    }
}

async fn closed_until_paused(
    State(gate): State<Arc<Gate>>,
    request: Request,
    next: Next,
) -> Response {
    if gate.opened().await {
        next.run(request).await
    } else {
        let mut answer = (
            Unavailable::STATUS,
            axum::Json(serde_json::json!({
                "state": "recovering",
                "code": Unavailable::Recovering.code(),
                "message": "this exchange was restored: it serves after every rail is paused",
                "outcome": Unavailable::Recovering.outcome().name(),
            })),
        )
            .into_response();
        Unavailable::Recovering.mark(&mut answer);
        answer
    }
}

/// `public` as it is served.
///
/// It is closed with the typed 503 `recovering` while `data_dir` carries the marker and a rail
/// of a pilot-rules journal is not paused, `public` itself otherwise. The rails are the
/// journal's custody rails.
///
/// # Errors
///
/// Fails if the marker's presence cannot be determined, or an exchange without an operator
/// listener would stay closed for good.
pub fn guard(
    public: Router,
    data_dir: &Path,
    pilot_rules: bool,
    rails: Vec<String>,
    operator_listener: bool,
    handle: ServiceHandle,
) -> Result<Router, String> {
    let shown = data_dir.join(MARKER).display().to_string();
    if !pending(data_dir).map_err(|e| format!("checking the recovery marker {shown}: {e}"))? {
        return Ok(public);
    }
    if !pilot_rules || rails.is_empty() {
        clear(data_dir).map_err(|e| format!("removing the recovery marker {shown}: {e}"))?;
        return Ok(public);
    }
    if !operator_listener {
        return Err(format!(
            "the recovery marker {shown} keeps this exchange closed until an operator pauses its rails, and FBX_OPERATOR_LISTEN is not set"
        ));
    }
    eprintln!(
        "The exchange was restored: it answers 503 recovering until every rail is paused ({}). Pause them through the operator listener (docs/pilot-runbook.md, R9).",
        rails.join(", ")
    );
    let gate = Arc::new(Gate {
        data_dir: data_dir.to_path_buf(),
        rails,
        handle,
        open: AtomicBool::new(false),
        checking: tokio::sync::Mutex::new(()),
    });
    Ok(public.layer(middleware::from_fn_with_state(gate, closed_until_paused)))
}
