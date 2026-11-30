//! The durable marker for a breach that could not be recorded in the journal (plan 1j
//! hardening, Codex round 1 finding 1): one file in a directory the process owns, outside the
//! database and the container, so a kill -9, an OOM kill or a host reboot cannot undo it.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::IoError;

/// The marker in the state directory (`FBX_STATE_DIR`).
#[derive(Debug, Clone)]
pub struct BreachMarker {
    dir: PathBuf,
}

impl BreachMarker {
    /// The marker's file name in the state directory.
    pub const FILE: &'static str = "breach-not-recorded";
    const PARTIAL: &'static str = "breach-not-recorded.partial";
    const PROBE: &'static str = "write-probe";

    /// Opens the state directory `dir`: it must be a directory this process can write, which
    /// is proved by making, syncing and removing a probe file.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_state_dir`], naming the path, if it is missing, not a
    /// directory or not writable.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, IoError> {
        let dir = dir.into();
        let refused = |why: &dyn std::fmt::Display| {
            IoError::state_dir(format!("the state directory {}: {why}", dir.display()))
        };
        let meta = std::fs::metadata(&dir).map_err(|e| refused(&e))?;
        if !meta.is_dir() {
            return Err(refused(&"not a directory"));
        }
        let probe = dir.join(Self::PROBE);
        File::create(&probe)
            .and_then(|f| f.sync_all())
            .and_then(|()| std::fs::remove_file(&probe))
            .map_err(|e| refused(&format!("not writable: {e}")))?;
        Ok(Self { dir })
    }

    /// The marker file's path.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.dir.join(Self::FILE)
    }

    /// Writes the marker naming `key` (the breached segment, or where it starts), the host's
    /// time and `why`, durably: a partial file is written and synced, renamed to
    /// [`BreachMarker::FILE`], and the directory synced, so the marker is on disk when this
    /// returns.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_state_dir`], naming the step, if any step fails.
    pub fn write(&self, key: &str, why: &str) -> Result<(), IoError> {
        let failed = |step: &str, e: std::io::Error| {
            IoError::state_dir(format!(
                "the breach marker {}: {step}: {e}",
                self.path().display()
            ))
        };
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_micros());
        let body = format!("key {key}\nat {at}\nwhy {}\n", why.replace('\n', " "));
        let partial = self.dir.join(Self::PARTIAL);
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&partial)
            .map_err(|e| failed("create", e))?;
        file.write_all(body.as_bytes())
            .map_err(|e| failed("write", e))?;
        file.sync_all().map_err(|e| failed("sync the file", e))?;
        drop(file);
        std::fs::rename(&partial, self.path()).map_err(|e| failed("rename", e))?;
        File::open(&self.dir)
            .and_then(|d| d.sync_all())
            .map_err(|e| failed("sync the directory", e))
    }

    /// Refuses a start when the marker is there (plan 1j hardening): an integrity breach naming
    /// the file, the key, the time and the runbook section that clears it. A partial marker
    /// left by a kill before its rename refuses the same way (Codex round 2 on the hardening,
    /// finding 2).
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_marked_breach`] if the marker or a partial one exists, read or
    /// not, and with [`IoError::is_state_dir`] if the directory cannot be read.
    pub fn refuse_if_marked(&self) -> Result<(), IoError> {
        for path in [self.path(), self.dir.join(Self::PARTIAL)] {
            match std::fs::symlink_metadata(&path) {
                Ok(_) => return Err(IoError::marked_breach(marked(&path))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(IoError::state_dir(format!(
                        "the breach marker {}: {e}",
                        path.display()
                    )));
                }
            }
        }
        Ok(())
    }
}

fn marked(path: &Path) -> String {
    let body = std::fs::read_to_string(path)
        .unwrap_or_else(|e| format!("key unknown (the marker cannot be read: {e})\n"));
    let field = |name: &str| {
        body.lines()
            .find_map(|l| l.strip_prefix(name).and_then(|v| v.strip_prefix(' ')))
            .unwrap_or("unknown")
            .to_owned()
    };
    format!(
        "a breach that could not be recorded is marked in {}: key {} at {} (Unix microseconds), \
         {}; every start refuses until the on-call follows \"Clearing a breach marker\" in \
         docs/pilot-runbook.md",
        path.display(),
        field("key"),
        field("at"),
        field("why"),
    )
}
