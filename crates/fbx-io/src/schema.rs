//! A database's migration history judged against a release's own migrations (plan 1zn), so a
//! release starts against the schema the next release migrated, and never against a changed or
//! incomplete one.

use refinery::{Migration, Runner};
use tokio_postgres::Client;

/// How a database's applied migrations stand against this release's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schema {
    /// The newest version the database has applied, or `None` before any migration.
    pub database: Option<u32>,
    /// The newest version this release carries.
    pub release: u32,
}

impl Schema {
    /// The start line when the database is ahead of this release, naming both versions; `None`
    /// when it is not.
    #[must_use]
    pub fn ahead_line(&self, what: &str) -> Option<String> {
        self.database.filter(|&d| d > self.release).map(|d| {
            format!(
                "{what} schema is at V{d}; this release knows up to V{}; continuing",
                self.release
            )
        })
    }
}

struct Applied {
    version: u32,
    name: String,
    checksum: String,
}

/// The lock every migrator of a database holds from its judgement to the end of its run, so no
/// history changes between the two (plan 1zn).
const MIGRATION_LOCK: i64 = 0x6662_785f_6d69_6772;

async fn floor(client: &Client) -> Result<Option<u32>, String> {
    let exists: bool = client
        .query_one("SELECT to_regclass('public.schema_floor') IS NOT NULL", &[])
        .await
        .map_err(|e| e.to_string())?
        .get(0);
    if !exists {
        return Ok(None);
    }
    let floor: Option<i32> = client
        .query_one("SELECT max(release) FROM public.schema_floor", &[])
        .await
        .map_err(|e| e.to_string())?
        .get(0);
    floor
        .map(|f| u32::try_from(f).map_err(|_e| format!("the schema floor holds release {f}")))
        .transpose()
}

async fn applied(client: &Client) -> Result<Vec<Applied>, String> {
    let exists: bool = client
        .query_one(
            "SELECT to_regclass('public.refinery_schema_history') IS NOT NULL",
            &[],
        )
        .await
        .map_err(|e| e.to_string())?
        .get(0);
    if !exists {
        return Ok(Vec::new());
    }
    client
        .query(
            "SELECT version, name, checksum FROM public.refinery_schema_history ORDER BY version",
            &[],
        )
        .await
        .map_err(|e| e.to_string())?
        .iter()
        .map(|row| {
            let version: i32 = row.get(0);
            Ok(Applied {
                version: u32::try_from(version)
                    .map_err(|_e| format!("the migration history holds version {version}"))?,
                name: row.get(1),
                checksum: row.get(2),
            })
        })
        .collect()
}

/// Reads the database's migration history and judges it against `known`, this release's
/// migrations, before anything runs.
///
/// # Errors
///
/// Refuses a version this release knows that was applied with another name or checksum
/// (divergent), a version at or below this release's newest that this release does not know,
/// and a version this release knows that is not applied below the database's newest (a hole).
/// Versions above this release's newest are the next release's and are tolerated, unless the
/// database's `schema_floor`, which a contracting migration raises, names a release newer than
/// this one. Fails on a database error.
pub async fn schema_against(client: &Client, known: &[Migration]) -> Result<Schema, String> {
    let release = known.iter().map(Migration::version).max().unwrap_or(0);
    if let Some(floor) = floor(client).await?
        && floor > release
    {
        return Err(format!(
            "the schema floor is V{floor}: a later migration contracted the schema, so a release that knows only up to V{release} cannot run on it; roll forward"
        ));
    }
    let applied = applied(client).await?;
    let database = applied.iter().map(|a| a.version).max();
    for a in &applied {
        if a.version > release {
            continue;
        }
        match known.iter().find(|m| m.version() == a.version) {
            None => {
                return Err(format!(
                    "migration V{}__{} is applied but this release, which knows up to V{release}, does not have it",
                    a.version, a.name
                ));
            }
            Some(m) if m.name() != a.name || m.checksum().to_string() != a.checksum => {
                return Err(format!(
                    "migration V{}__{} is divergent: the database applied it with name {} and checksum {}",
                    m.version(),
                    m.name(),
                    a.name,
                    a.checksum
                ));
            }
            Some(_) => {}
        }
    }
    if let Some(newest) = database
        && let Some(m) = known
            .iter()
            .filter(|m| m.version() < newest && !applied.iter().any(|a| a.version == m.version()))
            .min_by_key(|m| m.version())
    {
        return Err(format!(
            "migration V{}__{} is missing below V{newest} (a hole)",
            m.version(),
            m.name()
        ));
    }
    Ok(Schema { database, release })
}

/// Judges the database with [`schema_against`], then runs `runner`, both under one advisory
/// lock every migrator takes.
///
/// Refinery's own refusal of applied versions it lacks is lifted only when the database is
/// ahead, the case the judgement already allowed; a divergent version is always refused.
///
/// # Errors
///
/// Fails as [`schema_against`] refuses, or as a migration fails.
pub async fn migrate(client: &mut Client, runner: Runner) -> Result<Schema, String> {
    client
        .execute("SELECT pg_advisory_lock($1)", &[&MIGRATION_LOCK])
        .await
        .map_err(|e| e.to_string())?;
    let ran = judged_and_run(client, runner).await;
    let unlocked = client
        .execute("SELECT pg_advisory_unlock($1)", &[&MIGRATION_LOCK])
        .await
        .map_err(|e| e.to_string());
    let schema = ran?;
    unlocked?;
    Ok(schema)
}

async fn judged_and_run(client: &mut Client, runner: Runner) -> Result<Schema, String> {
    let schema = schema_against(client, runner.get_migrations()).await?;
    let ahead = schema.ahead_line("").is_some();
    runner
        .set_abort_missing(!ahead)
        .set_abort_divergent(true)
        .run_async(client)
        .await
        .map_err(|e| e.to_string())?;
    Ok(schema)
}
