//! `FBX_LAUNCH_TERMS`: the custody terms a test journal is launched with (spec 1z).
//!
//! The file is opened once, without following a link and without waiting on a FIFO, and every
//! check runs on that open file: a regular file, owned by the process's user, with no group or
//! other access, at most [`fbx_budget::LAUNCH_TERMS_MAX`] bytes. Its bytes are then read from
//! the same descriptor, and decoded by [`Custody::from_launch_terms`]. A mainnet rail is accepted
//! only under Money v0 (plan 1zzh V18); a mainnet journal's launch is the ceremony's (spec 1p).
//!
//! [`judge`] then says how the writer starts against the journal's record at `seq` 1. The
//! binary judges twice: before the lease for early errors, and again under the lease, before
//! anything is written, on what the journal then holds.

use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use fbx_journal::{Body, Custody, Record};

/// The setting's name, which every refusal names.
pub const SETTING: &str = "FBX_LAUNCH_TERMS";

/// A launch-terms file opened and checked, not yet read.
#[derive(Debug)]
pub struct Opened {
    file: std::fs::File,
    size: u64,
    path: String,
}

/// How the writer starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// As without the setting: a format-1 launch on an empty journal, else a replay.
    AsBefore,
    /// A format-2 launch of an empty journal with these terms.
    Launch(Box<Custody>),
}

/// Opens `path` once, with no link followed and no wait on a FIFO, and checks the open file
/// ([`check_descriptor`]) against the process's user.
///
/// # Errors
///
/// Names the setting and the path when the file cannot be opened, is a symbolic link, or fails
/// a check.
pub fn open(path: &Path) -> Result<Opened, String> {
    let shown = path.display().to_string();
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| {
            if e.raw_os_error() == Some(libc::ELOOP) {
                format!("{SETTING} {shown} is a symbolic link, which is not followed")
            } else {
                format!("{SETTING} {shown}: {e}")
            }
        })?;
    let metadata = file
        .metadata()
        .map_err(|e| format!("{SETTING} {shown}: {e}"))?;
    let size = check_descriptor(&metadata, rustix::process::geteuid().as_raw())
        .map_err(|e| format!("{SETTING} {shown} {e}"))?;
    Ok(Opened {
        file,
        size,
        path: shown,
    })
}

/// Checks an open launch-terms file's metadata against `uid`, the process's user, and answers
/// its size: a regular file first, then its owner, its mode and its size.
///
/// # Errors
///
/// Says which check failed.
pub fn check_descriptor(metadata: &std::fs::Metadata, uid: u32) -> Result<u64, String> {
    if !metadata.is_file() {
        return Err("is not a regular file".to_owned());
    }
    if metadata.uid() != uid {
        return Err(format!(
            "is owned by uid {}, not by the process's uid {uid}",
            metadata.uid()
        ));
    }
    if metadata.mode() & 0o077 != 0 {
        return Err(format!(
            "has mode {:o}: group or other access is refused",
            metadata.mode() & 0o777
        ));
    }
    let max = u64::try_from(fbx_budget::LAUNCH_TERMS_MAX).map_err(|e| e.to_string())?;
    if metadata.len() > max {
        return Err(format!(
            "is larger than {} bytes",
            fbx_budget::LAUNCH_TERMS_MAX
        ));
    }
    Ok(metadata.len())
}

/// Reads the opened file to its end, at most one byte past its bound, and decodes its terms.
///
/// # Errors
///
/// Names the setting and the path when the read fails, gives other than the size the open
/// file's metadata gave, or when the terms are refused: outside their grammar, refused by
/// [`Custody::new`], or a mainnet journal's.
pub fn read(opened: Opened) -> Result<Custody, String> {
    let Opened { file, size, path } = opened;
    let max = u64::try_from(fbx_budget::LAUNCH_TERMS_MAX).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{SETTING} {path}: {e}"))?;
    if u64::try_from(bytes.len()).ok() != Some(size) {
        return Err(format!(
            "{SETTING} {path} changed while it was read: {} bytes, not {size}",
            bytes.len()
        ));
    }
    let terms = Custody::from_launch_terms(&bytes).map_err(|e| format!("{SETTING} {path}: {e}"))?;
    if terms.is_mainnet() && terms.check_money_v0().is_err() {
        return Err(format!(
            "{SETTING} launches test journals only: {path} names a mainnet rail"
        ));
    }
    Ok(terms)
}

/// How the writer starts with `terms` against `launch`.
///
/// `terms` are the setting's, none when it is unset; `launch` is the journal's record at `seq`
/// 1, none when the journal is empty. Terms equal the launch's when they are the same
/// [`Custody`]: a later `limits_changed` or recovery does not change the launch record.
///
/// # Errors
///
/// Names the setting when it is set and the journal is not empty: its record at `seq` 1 is no
/// format-2 launch, or launches other terms.
pub fn judge(terms: Option<&Custody>, launch: Option<&Record>) -> Result<Start, String> {
    let Some(terms) = terms else {
        return Ok(Start::AsBefore);
    };
    let Some(launch) = launch else {
        return Ok(Start::Launch(Box::new(terms.clone())));
    };
    match &launch.body {
        Body::Launch {
            custody: Some(launched),
            ..
        } if launched == terms => Ok(Start::AsBefore),
        Body::Launch {
            custody: Some(_), ..
        } => Err(format!("{SETTING} differs from the journal's launch")),
        Body::Launch { custody: None, .. } => Err(format!(
            "{SETTING} needs an empty journal: this one was launched at record format 1, and \
             the setting never upgrades it"
        )),
        _ => Err(format!(
            "{SETTING} needs an empty journal or a format-2 launch at seq 1, not another record"
        )),
    }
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

    /// What `check/journal_lines.py` still stages, or `None` when nothing is: the mainnet vectors'
    /// stage (plan 1zr section 9), plan 1zs's two switches, and each kill switch's effect that
    /// still waits for its slice (plan 1zt section 5.1, decision 12).
    fn staged_form(oracle: &str) -> Option<String> {
        let stage = ["S1", "S2", "final"]
            .into_iter()
            .find(|stage| oracle.contains(&format!("\nMAINNET_FILE_STAGE = \"{stage}\"\n")))
            .expect("check/journal_lines.py names its mainnet vectors' stage (plan 1zr section 9)");
        assert!(
            oracle.contains("\nSTAGES = (\"S1\", \"S2\", \"final\")\n"),
            "the oracle's stages are S1, S2 and final"
        );
        let later = oracle.contains("\nDEPOSIT_DAY_MAINNET_LATER = True\n");
        assert!(
            later || oracle.contains("\nDEPOSIT_DAY_MAINNET_LATER = False\n"),
            "check/journal_lines.py states whether the mainnet-rails journals still wait for plan 1zs's slice 1"
        );
        let age_later = oracle.contains("\nUNPREPARED_AGE_WRITER_LATER = True\n");
        assert!(
            age_later || oracle.contains("\nUNPREPARED_AGE_WRITER_LATER = False\n"),
            "check/journal_lines.py states whether the writer still waits for plan 1zs's slice 2 to enforce R1 to R3"
        );
        let effects_later: Vec<&str> = [
            "HALT_EFFECTS_LATER",
            "DEPOSIT_STOP_EFFECTS_LATER",
            "WITHDRAWAL_STOP_EFFECTS_LATER",
        ]
        .into_iter()
        .filter(|flag| {
            let on = oracle.contains(&format!("\n{flag} = True\n"));
            assert!(
                on || oracle.contains(&format!("\n{flag} = False\n")),
                "check/journal_lines.py states whether {flag}: a kill switch's effect still waits for its slice (plan 1zt section 5.1, decision 12)"
            );
            on
        })
        .collect();
        (stage != "final" || later || age_later || !effects_later.is_empty()).then(|| {
            format!(
                "stage {stage}, deposit_day later {later}, unprepared age later {age_later}, kill-switch effects later {effects_later:?}"
            )
        })
    }

    #[test]
    fn the_oracles_staged_mainnet_form_and_a_launchable_pilot_journal_never_coexist() {
        let oracle = include_str!("../../../check/journal_lines.py");
        let Some(staged) = staged_form(oracle) else {
            return;
        };
        let doc: serde_json::Value = serde_json::from_str(include_str!(
            "../../fbx-journal/tests/record_lines_mainnet.json"
        ))
        .expect("the mainnet vectors");
        let rehearsal: serde_json::Value = serde_json::from_str(include_str!(
            "../../fbx-journal/tests/record_lines_pilot_eth.json"
        ))
        .expect("the pilot-eth vectors");
        let launch_of = |doc: &serde_json::Value, journal: usize| -> serde_json::Value {
            serde_json::from_str(
                doc["journals"][journal]["lines"][0]["line"]
                    .as_str()
                    .expect("line"),
            )
            .expect("the launch")
        };
        let rehearsal_launch = launch_of(&rehearsal, 1);
        assert_eq!(
            rehearsal_launch["body"]["pilot_rules"],
            serde_json::Value::Bool(true),
            "the pilot-eth vectors' second journal is a rehearsal"
        );
        let mut launches = vec![("a mainnet journal", launch_of(&doc, 0))];
        for set in fbx_journal::REHEARSAL_RAILS {
            let mut launch = rehearsal_launch.clone();
            for (rail, id) in launch["body"]["rails"]
                .as_array_mut()
                .expect("rails")
                .iter_mut()
                .zip(set)
            {
                rail["rail"] = id.into();
            }
            launches.push(("a rehearsal journal", launch));
        }
        for (what, launch) in launches {
            let body = &launch["body"];
            let mut terms = serde_json::json!({
                "limits": body["limits"],
                "markets": body["markets"],
                "operators": body["operators"],
                "rails": body["rails"],
            });
            if let Some(rules) = body.get("pilot_rules") {
                terms["pilot_rules"] = rules.clone();
            }
            let dir = tempfile::tempdir().expect("a directory");
            let path = dir.path().join("pilot-terms.json");
            std::fs::write(&path, terms.to_string()).expect("written");
            std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
                .expect("owner-only");
            match super::read(super::open(&path).expect("opens")) {
                Ok(terms) => panic!(
                    "{what} launches while the oracle checks the mainnet vectors at {staged}: {terms:?}"
                ),
                Err(refused) => assert!(
                    refused.contains("launches test journals only")
                        || refused.contains("unknown field `pilot_rules`"),
                    "{what} is refused for its pilot rules, not another reason: {refused}"
                ),
            }
            let record = fbx_journal::Record::parse_line(&launch.to_string())
                .expect("the launch line parses again");
            let fbx_journal::Body::Launch {
                custody: Some(custody),
                ..
            } = &record.body
            else {
                panic!("{what} launches with terms")
            };
            let refused = fbx_server::pilot_launch_refusal(custody).expect_err(&format!(
                "the writer launches {what} while the oracle checks the mainnet vectors at {staged}"
            ));
            assert!(
                refused.to_string().contains(fbx_server::PILOT_LAUNCH_LATER),
                "{what} is refused by the writer for its pilot rules: {refused}"
            );
        }
    }

    fn write_terms(
        dir: &std::path::Path,
        name: &str,
        terms: &serde_json::Value,
    ) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, terms.to_string()).expect("written");
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .expect("owner-only");
        path
    }

    fn money_terms(profile: bool) -> serde_json::Value {
        let mut terms = serde_json::json!({
            "limits": {
                "BTC": {"ceiling": "2100000000000000", "day": "50000", "deposit_day": "50000", "exchange_day": "50000", "net": "50000"},
                "ETH": {"ceiling": "1000000000000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
                "TRX": {"ceiling": "1000000000000000000", "day": null, "deposit_day": null, "exchange_day": null, "net": null},
                "USDT": {"ceiling": "1000000000000000000", "day": "20000000", "deposit_day": "20000000", "exchange_day": "20000000", "net": "20000000"},
            },
            "markets": {"BTC-USDT": {"max_lots": 10000, "max_open": 200, "max_price": 10_000_000_000_u64, "max_value": "1000000000000", "min_price": 1}},
            "operators": [
                "792b2c4a97c91106cd7e61d38978e3a634b340d0cfdf97cd116f28f90ff06964",
                "e7854856b004a426f694186fd7f7f0595a0a32b0d6296c3f2de6dbf669d69683",
            ],
            "rails": [
                {"minimum": "10000", "rail": "BTC/bitcoin", "token": null},
                {"minimum": "0", "rail": "ETH/ethereum", "token": null},
                {"minimum": "1000000", "rail": "USDT/ethereum", "token": fbx_journal::TETHER_CONTRACT},
            ],
        });
        if profile {
            terms["money_v0"] = serde_json::json!({"accounts": 1, "signer": "manual"});
        }
        terms
    }

    #[test]
    fn a_money_v0_terms_file_is_accepted_and_another_mainnet_file_is_refused() {
        let dir = tempfile::tempdir().expect("a directory");
        let money = write_terms(dir.path(), "money.json", &money_terms(true));
        let terms = super::read(super::open(&money).expect("opens")).expect("Money v0 terms");
        assert!(terms.is_money_v0(), "the file selects Money v0");
        let other = write_terms(dir.path(), "mainnet.json", &money_terms(false));
        let refused = super::read(super::open(&other).expect("opens"))
            .expect_err("mainnet terms outside Money v0 are refused");
        assert!(refused.contains("launches test journals only"), "{refused}");
    }
}
