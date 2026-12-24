use std::fs::File;
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::{self, Next};
use axum::response::Response;
use fbx_journal::Position;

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
/// nothing when the existing marker is valid.
///
/// # Errors
///
/// Fails if the directory or marker cannot be flushed, or an existing marker is invalid.
pub fn mark(data_dir: &Path) -> io::Result<()> {
    match File::create_new(data_dir.join(MARKER)) {
        Ok(file) => file.sync_all()?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => check_marker(data_dir)?,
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

fn check_marker(data_dir: &Path) -> io::Result<()> {
    let metadata = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(data_dir.join(MARKER))?
        .metadata()?;
    if metadata.is_file() && metadata.len() == 0 {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the recovery marker must be an empty regular file",
        ))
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
    startup_head: Position,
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
            if !state.is_ok_and(|state| {
                state.paused.iter().any(|(cause, at)| {
                    cause == "operator"
                        && at.generation() == self.startup_head.generation()
                        && at.seq() > self.startup_head.seq()
                        && self.handle.acknowledged_through(*at)
                })
            }) {
                return false;
            }
        }
        if let Err(e) = check_marker(&self.data_dir).and_then(|()| clear(&self.data_dir)) {
            eprintln!(
                "the exchange stays closed because checking or removing the recovery marker {} failed: {e}",
                self.data_dir.join(MARKER).display()
            );
            return false;
        }
        eprintln!(
            "fresh operator pauses are acknowledged on every rail: the recovered exchange opens its routes"
        );
        self.open.store(true, Ordering::Release);
        self.handle.set_recovered(true);
        true
    }
}

#[derive(Clone)]
struct Closed {
    gate: Arc<Gate>,
    open: &'static [(&'static str, &'static str)],
}

async fn closed_until_fresh_pauses(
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

/// Holds a recovered exchange closed until the archive acknowledges a fresh signed pause per rail.
///
/// The operator submits each pause after the offline recovery checks. Pauses must follow the
/// journal head read at startup, including on a restart while the marker is still present.
/// Each guarded listener answers `GET /v1/live` 200 with the state `recovering`, and every
/// other request the typed 503 `recovering`, except [`OPERATOR_OPEN`] on the operator listener.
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
    /// Fails if the marker cannot be checked or is invalid, a railless journal cannot remove
    /// it, or a pilot-rules journal with rails has no operator listener.
    pub fn new(
        data_dir: &Path,
        pilot_rules: bool,
        rails: Vec<String>,
        operator_listener: bool,
        handle: ServiceHandle,
    ) -> Result<Self, String> {
        let shown = data_dir.join(MARKER).display().to_string();
        if !pending(data_dir).map_err(|e| format!("checking the recovery marker {shown}: {e}"))? {
            handle.set_recovered(true);
            return Ok(Self { gate: None });
        }
        check_marker(data_dir).map_err(|e| format!("checking the recovery marker {shown}: {e}"))?;
        if !pilot_rules || rails.is_empty() {
            clear(data_dir).map_err(|e| format!("removing the recovery marker {shown}: {e}"))?;
            handle.set_recovered(true);
            return Ok(Self { gate: None });
        }
        if !operator_listener {
            return Err(format!(
                "the recovery marker {shown} keeps this exchange closed until an operator pauses its rails, and FBX_OPERATOR_LISTEN is not set"
            ));
        }
        handle.set_recovered(false);
        let startup_head = handle.startup_head();
        eprintln!(
            "The exchange was restored at startup head {startup_head}: listeners answer 503 recovering until fresh operator pauses are acknowledged for every rail ({}). Follow R9 in the pilot runbook (kept in the private operations repository).",
            rails.join(", ")
        );
        Ok(Self {
            gate: Some(Arc::new(Gate {
                data_dir: data_dir.to_path_buf(),
                rails,
                startup_head,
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
                closed_until_fresh_pauses,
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
