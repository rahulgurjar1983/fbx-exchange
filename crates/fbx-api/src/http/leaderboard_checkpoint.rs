use fbx_journal::Generation;
use tokio::sync::Mutex;
use tokio_postgres::Client;

use super::leaderboard_db;
use crate::leaderboard::Board;

/// Bump this when the checkpoint format or the meaning of the folded state changes.
const VERSION: i32 = 2;
const ARCHIVE_VERSION: i32 = 3;

async fn journal_hash(journal: &Client, watermark: i64) -> Result<Option<Vec<u8>>, &'static str> {
    let row = leaderboard_db(journal.query_opt(
        "SELECT hash FROM public.journal WHERE seq <= $1 ORDER BY seq DESC LIMIT 1",
        &[&watermark],
    ))
    .await?;
    Ok(row.map(|row| row.get(0)))
}

pub(super) async fn load(
    journal: &Client,
    identity: &Mutex<Client>,
    generation: Generation,
    upper: i64,
    archive: bool,
) -> Result<Option<(i64, Board)>, &'static str> {
    let generation = generation.get().to_be_bytes();
    let version = if archive { ARCHIVE_VERSION } else { VERSION };
    let row = leaderboard_db(async {
        identity
            .lock()
            .await
            .query_opt(
                "SELECT watermark, journal_hash, state FROM public.leaderboard_checkpoint
                 WHERE version = $1 AND generation = $2 AND watermark <= $3",
                &[&version, &generation.as_slice(), &upper],
            )
            .await
    })
    .await?;
    let Some(row) = row else { return Ok(None) };
    let watermark: i64 = row.get(0);
    let expected: &[u8] = row.get(1);
    if journal_hash(journal, watermark).await?.as_deref() != Some(expected) {
        return Ok(None);
    }
    let board = tokio::task::spawn_blocking(move || serde_json::from_slice(row.get(2)))
        .await
        .map_err(|_e| "checkpoint decoding task stopped")?
        .map_err(|_e| "checkpoint could not be decoded")?;
    Ok(Some((watermark, board)))
}

pub(super) async fn save(
    journal: &Client,
    identity: &Mutex<Client>,
    generation: Generation,
    watermark: i64,
    state: &[u8],
    archive: bool,
) -> Result<(), &'static str> {
    let hash = journal_hash(journal, watermark)
        .await?
        .ok_or("checkpoint has no journal record")?;
    let generation = generation.get().to_be_bytes();
    let version = if archive { ARCHIVE_VERSION } else { VERSION };
    leaderboard_db(async {
        identity
            .lock()
            .await
            .execute(
                "INSERT INTO public.leaderboard_checkpoint (version, generation, watermark, journal_hash, state)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (id) DO UPDATE SET version = excluded.version, generation = excluded.generation,
                     watermark = excluded.watermark, journal_hash = excluded.journal_hash, state = excluded.state",
                &[&version, &generation.as_slice(), &watermark, &hash, &state],
            )
            .await
    })
    .await?;
    Ok(())
}
