//! chrony's tracking report (`chronyc -c tracking`) read into the clock's health (spec 1
//! Records 7).

use std::fmt;
use std::time::Duration;

use crate::clock::ClockHealth;

const FIELDS: usize = 14;
/// How long one `chronyc` read may take.
pub const CHRONY_READ_TIMEOUT: Duration = fbx_budget::CHRONY_READ_BOUND;

/// Why `chronyc` gave no reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChronyError {
    /// It ran but gave no line in time, or exited with an error: chronyd may not be up yet.
    Unavailable(String),
    /// It could not run, or wrote what chrony never writes: the setting is wrong.
    Broken(String),
}

impl fmt::Display for ChronyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(m) | Self::Broken(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for ChronyError {}

/// Runs `chronyc -n -c tracking` once, bounded by 500 ms, and reads its line.
///
/// # Errors
///
/// [`ChronyError::Unavailable`] if it takes over 500 ms or exits with an error (with what it
/// wrote to stderr, cut to 200 characters); [`ChronyError::Broken`] if it cannot be run or its
/// output is not a tracking line.
pub async fn read_chronyc(chronyc: &str) -> Result<ClockHealth, ChronyError> {
    read_chronyc_within(chronyc, CHRONY_READ_TIMEOUT).await
}

pub(crate) async fn read_chronyc_within(
    chronyc: &str,
    bound: Duration,
) -> Result<ClockHealth, ChronyError> {
    read_within(bound, async {
        let out = tokio::process::Command::new(chronyc)
            .args(["-n", "-c", "tracking"])
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| ChronyError::Broken(format!("chronyc did not run: {e}")))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let said: String = stderr.trim().chars().take(200).collect();
            return Err(ChronyError::Unavailable(format!(
                "chronyc exited with {}: {said}",
                out.status
            )));
        }
        String::from_utf8(out.stdout)
            .map_err(|e| ChronyError::Broken(format!("chronyc output: {e}")))
    })
    .await
}

/// Holds the 500 ms bound over any reader of the tracking line and parses what it gives.
///
/// The bound is a property of the reader's own time (spec 1d, section 1), so a test can hold
/// it under a paused clock with no `chronyc` and no load.
///
/// # Errors
///
/// [`ChronyError::Unavailable`] if `read` takes over 500 ms; `read`'s own error if it fails
/// inside the bound; [`ChronyError::Broken`] if its line is not a tracking line.
pub async fn read_within_bound(
    read: impl Future<Output = Result<String, ChronyError>>,
) -> Result<ClockHealth, ChronyError> {
    read_within(CHRONY_READ_TIMEOUT, read).await
}

async fn read_within(
    bound: Duration,
    read: impl Future<Output = Result<String, ChronyError>>,
) -> Result<ClockHealth, ChronyError> {
    let line = tokio::time::timeout(bound, read).await.map_err(|_e| {
        ChronyError::Unavailable(format!("chronyc took over {} ms", bound.as_millis()))
    })??;
    parse_tracking(&line).map_err(|e| ChronyError::Broken(e.to_string()))
}

/// A tracking line chrony would not write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackingError(String);

impl fmt::Display for TrackingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "chrony tracking: {}", self.0)
    }
}

impl std::error::Error for TrackingError {}

/// Reads one line of `chronyc -c tracking`.
///
/// The offset is the clock minus UTC: chrony's "system time" field is the correction still to
/// apply, positive when the clock is slow. The error bound is chrony's own: the absolute offset
/// plus the root dispersion plus half the root delay, rounded up to the nanosecond. The clock is
/// synchronised only when the leap status is "Normal": a leap second announced is lost sync, as
/// the Amazon Time Sync endpoint smears leap seconds and never announces one. An unsynchronised
/// line claims no error bound.
///
/// # Errors
///
/// Refuses a line without 14 fields, a number that is not chrony's decimal seconds with at most
/// nine places, and an unknown leap status.
pub fn parse_tracking(line: &str) -> Result<ClockHealth, TrackingError> {
    let line = line.strip_suffix('\n').unwrap_or(line);
    let fields: Vec<&str> = line.split(',').collect();
    if fields.len() != FIELDS {
        return Err(TrackingError(format!(
            "{} fields, not {FIELDS}",
            fields.len()
        )));
    }
    let field = |i: usize| fields.get(i).copied().unwrap_or_default();
    let correction = nanos(field(4))?;
    let root_delay = nanos(field(10))?;
    let root_dispersion = nanos(field(11))?;
    let synced = match field(13) {
        "Normal" => true,
        "Insert second" | "Delete second" | "Not synchronised" => false,
        other => return Err(TrackingError(format!("leap status {other:?}"))),
    };
    let offset = correction.checked_neg().ok_or_else(|| range(field(4)))?;
    let error = correction
        .unsigned_abs()
        .checked_add(root_dispersion.unsigned_abs())
        .and_then(|e| e.checked_add(root_delay.unsigned_abs().div_ceil(2)))
        .ok_or_else(|| range(field(11)))?;
    Ok(ClockHealth {
        offset_ns: i64::try_from(offset).map_err(|_e| range(field(4)))?,
        error_ns: if synced {
            u64::try_from(error).map_err(|_e| range(field(11)))?
        } else {
            u64::MAX
        },
        synced,
    })
}

fn range(s: &str) -> TrackingError {
    TrackingError(format!("{s:?} is out of range"))
}

fn nanos(s: &str) -> Result<i128, TrackingError> {
    let bad = || TrackingError(format!("{s:?} is not decimal seconds"));
    let (negative, digits) = s.strip_prefix('-').map_or((false, s), |rest| (true, rest));
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let decimal = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !decimal(whole) || (!frac.is_empty() && !decimal(frac)) || frac.len() > 9 {
        return Err(bad());
    }
    let seconds: i128 = whole.parse().map_err(|_e| bad())?;
    let padded = format!("{frac:0<9}");
    let fraction: i128 = padded.parse().map_err(|_e| bad())?;
    let total = seconds
        .checked_mul(1_000_000_000)
        .and_then(|n| n.checked_add(fraction))
        .ok_or_else(bad)?;
    if negative {
        total.checked_neg().ok_or_else(bad)
    } else {
        Ok(total)
    }
}
