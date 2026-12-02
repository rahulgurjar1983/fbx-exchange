#![doc = "The durable marker for a breach that could not be recorded (plan 1j hardening, Codex round 1 finding 1)."]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use fbx_io::BreachMarker;
use rand::Rng;

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("fbx-marker-{:032x}", rand::rng().random::<u128>()));
        std::fs::create_dir(&path).expect("a fresh directory");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .expect("owner only");
        Self(path)
    }

    fn mode(&self, mode: u32) {
        std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(mode))
            .expect("the mode changes");
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .expect("the directory reads")
            .map(|e| {
                e.expect("an entry")
                    .file_name()
                    .into_string()
                    .expect("a name")
            })
            .collect();
        names.sort();
        names
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const KEY: &str = "6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071/00000000000000000004";

#[test]
fn an_empty_state_dir_refuses_nothing_and_keeps_nothing() {
    let dir = Dir::new();
    let marker = BreachMarker::open(&dir.0).expect("an empty writable directory");
    marker.refuse_if_marked().expect("no marker, no refusal");
    assert!(
        dir.names().is_empty(),
        "opening leaves nothing: {:?}",
        dir.names()
    );
}

#[test]
fn a_written_marker_refuses_every_later_start_naming_its_key_time_and_runbook_section() {
    let dir = Dir::new();
    let marker = BreachMarker::open(&dir.0).expect("an empty writable directory");
    marker
        .write(KEY, "the breach row failed: permission denied (42501)")
        .expect("the marker is written");
    assert_eq!(
        dir.names(),
        [BreachMarker::FILE],
        "one file, no temporary left"
    );
    let again = BreachMarker::open(&dir.0).expect("the directory opens again");
    let e = again
        .refuse_if_marked()
        .expect_err("a marked breach refuses the start");
    assert!(e.is_marked_breach(), "a marked breach, not {e}");
    assert!(
        e.is_integrity_breach(),
        "a marked breach is an integrity breach: {e}"
    );
    let said = e.to_string();
    assert!(said.contains(KEY), "names the key: {said}");
    assert!(said.contains("(42501)"), "names why the row failed: {said}");
    assert!(said.contains(" at "), "names when: {said}");
    assert!(
        said.contains("\"Clearing a breach marker\" in docs/pilot-runbook.md"),
        "names the runbook section: {said}"
    );
    assert!(
        said.contains(&dir.0.join(BreachMarker::FILE).display().to_string()),
        "names the file: {said}"
    );
}

#[test]
fn a_missing_a_plain_file_or_a_read_only_state_dir_is_refused_naming_the_path() {
    let dir = Dir::new();
    let missing = dir.0.join("missing");
    let file = dir.0.join("file");
    std::fs::write(&file, b"").expect("a plain file");
    let read_only = dir.0.join("read-only");
    std::fs::create_dir(&read_only).expect("a directory");
    std::fs::set_permissions(&read_only, std::fs::Permissions::from_mode(0o500))
        .expect("read and search only");
    for path in [&missing, &file, &read_only] {
        let e = BreachMarker::open(path).expect_err("not a writable directory");
        assert!(e.is_state_dir(), "a state directory refusal, not {e}");
        assert!(
            e.to_string().contains(&path.display().to_string()),
            "names {}: {e}",
            path.display()
        );
    }
    std::fs::set_permissions(&read_only, std::fs::Permissions::from_mode(0o700))
        .expect("writable again");
}

#[test]
fn a_marker_that_cannot_be_made_durable_fails_its_write() {
    let dir = Dir::new();
    let marker = BreachMarker::open(&dir.0).expect("an empty writable directory");
    dir.mode(0o500);
    let e = marker
        .write(KEY, "the breach row failed")
        .expect_err("no file can be made");
    assert!(e.is_state_dir(), "a state directory failure, not {e}");
    dir.mode(0o300);
    let e = marker
        .write(KEY, "the breach row failed")
        .expect_err("the file is made but the directory cannot be opened to sync it");
    assert!(e.is_state_dir(), "a state directory failure, not {e}");
    assert!(e.to_string().contains("sync"), "says the sync failed: {e}");
}

#[test]
fn a_partial_marker_left_by_a_kill_before_its_rename_refuses_the_start() {
    let partial = format!("{}.partial", BreachMarker::FILE);
    for body in ["", "key 6f1c3e2a"] {
        let dir = Dir::new();
        std::fs::write(dir.0.join(&partial), body).expect("a partial marker");
        let marker = BreachMarker::open(&dir.0).expect("the directory opens");
        let e = marker
            .refuse_if_marked()
            .expect_err("a partial marker refuses the start");
        assert!(e.is_marked_breach(), "a marked breach, not {e}");
        let said = e.to_string();
        assert!(
            said.contains(&dir.0.join(&partial).display().to_string()),
            "names the partial file: {said}"
        );
        assert!(
            said.contains("\"Clearing a breach marker\" in docs/pilot-runbook.md"),
            "names the runbook section: {said}"
        );
    }
}

#[test]
fn a_marker_that_is_not_readable_refuses_the_start_too() {
    let dir = Dir::new();
    let marker = BreachMarker::open(&dir.0).expect("an empty writable directory");
    marker.write(KEY, "why").expect("the marker is written");
    let file: &Path = &dir.0.join(BreachMarker::FILE);
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o000)).expect("unreadable");
    let e = marker
        .refuse_if_marked()
        .expect_err("a marker that is there refuses, read or not");
    assert!(e.is_marked_breach(), "a marked breach, not {e}");
}
