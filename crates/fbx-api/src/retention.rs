//! The records retention per phase (spec 1n, "Retention per phase"): the one check `install`, the
//! server and `fbx-recover-at` read `FBX_ENVIRONMENT` and `FBX_RETENTION_DAYS` through.

use std::time::Duration;

/// The bucket default production keeps: seven calendar years with two leap days.
pub const PRODUCTION_RETENTION_DAYS: i32 = 2557;

/// The phases `FBX_ENVIRONMENT` may name.
pub const ENVIRONMENTS: [&str; 3] = ["local", "certification", "production"];

/// The records retention `FBX_RETENTION_DAYS` gives: the default `install` sets on the bucket and
/// the lock the writer puts on each segment and snapshot, which a walk of the bucket checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    /// The bucket's default retention in days.
    pub bucket_days: i32,
    /// The span each segment and snapshot is locked for after its last record, and checked for.
    pub record: Duration,
}

/// Why `FBX_RETENTION_DAYS` stops `install`, the server or `fbx-recover-at` at start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetentionRefused {
    /// The value is not a whole number.
    NotANumber(String),
    /// The value is under one day.
    BelowOneDay,
    /// Production with any value but [`PRODUCTION_RETENTION_DAYS`].
    NotProduction(i32),
}

impl std::fmt::Display for RetentionRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotANumber(value) => write!(f, "FBX_RETENTION_DAYS is not a number: {value:?}"),
            Self::BelowOneDay => f.write_str("FBX_RETENTION_DAYS must be at least 1"),
            Self::NotProduction(days) => write!(
                f,
                "FBX_RETENTION_DAYS must be {PRODUCTION_RETENTION_DAYS} in production, not {days}: \
                 the bucket keeps that default and each record is locked for RECORD_RETENTION, \
                 {} days (spec 1 Records 3, spec 1n)",
                fbx_budget::RECORD_RETENTION
                    .as_secs()
                    .checked_div(fbx_budget::RETENTION_DAY.as_secs())
                    .unwrap_or_default()
            ),
        }
    }
}

impl std::error::Error for RetentionRefused {}

/// The retention `value` (`FBX_RETENTION_DAYS`) gives in `environment` (`FBX_ENVIRONMENT`).
///
/// Production takes only [`PRODUCTION_RETENTION_DAYS`] and locks and checks each record for
/// `RECORD_RETENTION`; any other phase locks and checks each record for the days given.
///
/// # Errors
///
/// Refuses a value that is not a whole number, one under a day, and in production any value but
/// [`PRODUCTION_RETENTION_DAYS`].
pub fn retention_for(environment: &str, value: &str) -> Result<Retention, RetentionRefused> {
    let days: i32 = value
        .parse()
        .map_err(|_e| RetentionRefused::NotANumber(value.to_owned()))?;
    let count = u32::try_from(days)
        .ok()
        .filter(|d| *d >= 1)
        .ok_or(RetentionRefused::BelowOneDay)?;
    if environment == "production" {
        if days != PRODUCTION_RETENTION_DAYS {
            return Err(RetentionRefused::NotProduction(days));
        }
        return Ok(Retention {
            bucket_days: days,
            record: fbx_budget::RECORD_RETENTION,
        });
    }
    Ok(Retention {
        bucket_days: days,
        record: fbx_budget::RETENTION_DAY.saturating_mul(count),
    })
}

/// Why `FBX_ARCHIVE_EXPIRY_DAYS` stops the server at start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpiryRefused {
    /// The value is not a whole number.
    NotANumber(String),
    /// The value is under one day.
    BelowOneDay,
    /// Production with any value: nothing expires there.
    InProduction,
    /// Any phase but production without a value.
    Missing,
}

impl std::fmt::Display for ExpiryRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotANumber(value) => {
                write!(f, "FBX_ARCHIVE_EXPIRY_DAYS is not a number: {value:?}")
            }
            Self::BelowOneDay => f.write_str("FBX_ARCHIVE_EXPIRY_DAYS must be at least 1"),
            Self::InProduction => f.write_str(
                "FBX_ARCHIVE_EXPIRY_DAYS is refused in production: its bucket expires nothing, so \
                 every missing segment is a breach (plan 1j section 4.2)",
            ),
            Self::Missing => f.write_str(
                "FBX_ARCHIVE_EXPIRY_DAYS must be set outside production: the days after which the \
                 records bucket's lifecycle expires an object (certification: test_expiry_days in \
                 the pilot Terraform, kept in the private operations repository; a MinIO stack: 2); without it the archive \
                 walk takes an expired segment for a breach and stops trading (plan 1j section 4.2)",
            ),
        }
    }
}

impl std::error::Error for ExpiryRefused {}

/// The bucket's expiry `value` (`FBX_ARCHIVE_EXPIRY_DAYS`, unset as `None`) gives in `environment`.
///
/// After it, counted to the next 00:00 UTC, a missing segment is expired, not a breach (plan 1j
/// section 4.2). Every phase but production names its bucket's expiry; production sets none.
///
/// # Errors
///
/// Refuses any value in production, and elsewhere no value, a value that is not a whole number
/// or one under a day.
pub fn archive_expiry_for(
    environment: &str,
    value: Option<&str>,
) -> Result<Option<Duration>, ExpiryRefused> {
    let production = environment == "production";
    let value = match (value, production) {
        (None, true) => return Ok(None),
        (None, false) => return Err(ExpiryRefused::Missing),
        (Some(_), true) => return Err(ExpiryRefused::InProduction),
        (Some(value), false) => value,
    };
    let days: i64 = value
        .parse()
        .map_err(|_e| ExpiryRefused::NotANumber(value.to_owned()))?;
    let count = u32::try_from(days)
        .ok()
        .filter(|d| *d >= 1)
        .ok_or(ExpiryRefused::BelowOneDay)?;
    Ok(Some(fbx_budget::RETENTION_DAY.saturating_mul(count)))
}

/// `value` (`FBX_ENVIRONMENT`) when it names one of [`ENVIRONMENTS`].
///
/// # Errors
///
/// Refuses any other value, naming the ones accepted.
pub fn environment_named(value: String) -> Result<String, String> {
    if ENVIRONMENTS.contains(&value.as_str()) {
        Ok(value)
    } else {
        Err(format!(
            "FBX_ENVIRONMENT must be local, certification or production, not {value:?}"
        ))
    }
}
