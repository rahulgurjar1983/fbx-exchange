//! `FBX_LAUNCH_TERMS`: the custody terms a test journal is launched with (spec 1z).

/// Checks an open launch-terms file's metadata against `uid`, the process's user, and answers
/// its size.
///
/// # Errors
///
/// Accepts every file until spec 1z slice Z3 checks them.
pub fn check_descriptor(metadata: &std::fs::Metadata, _uid: u32) -> Result<u64, String> {
    Ok(metadata.len())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn a_file_of_another_owner_is_refused() {
        let uid = rustix::process::geteuid().as_raw();
        assert_ne!(
            uid, 0,
            "the test runs as a user other than root, so a root-owned file is another owner's"
        );
        let root_owned = std::fs::File::open("/etc/hostname")
            .expect("/etc/hostname opens")
            .metadata()
            .expect("its metadata");
        assert_eq!(root_owned.uid(), 0, "/etc/hostname is root's");
        let refused = super::check_descriptor(&root_owned, uid)
            .expect_err("a file of another owner is refused");
        assert!(refused.contains("owned by uid 0"), "{refused}");
    }
}
