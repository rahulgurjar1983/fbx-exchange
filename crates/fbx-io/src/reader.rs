use std::time::Duration;

use fbx_budget::Op;
use fbx_journal::{Position, Segment, SegmentKey, UtcMicros};
use tokio_postgres::{Client, NoTls};

use crate::db::{WalkMark, bounded, next_defined_at, segment_at, segment_page, walk_mark};
use crate::error::IoError;
use crate::trace::{Event, Trace};

/// A read-only journal connection that takes no lease, for the background archive walk.
///
/// Its session refuses every write, so the walk can hold up no seal and change nothing; the
/// writer records the walk's verdict under its lease (plan 1j section 4.2).
#[derive(Debug)]
pub struct ArchiveReader {
    client: Client,
    statement: Duration,
    trace: Option<Trace>,
}

impl ArchiveReader {
    /// Connects to the journal at `url` with every transaction read-only, each statement
    /// bounded by [`fbx_budget::STATEMENT_BOUND`].
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn connect(url: &str) -> Result<Self, IoError> {
        let (client, connection) = tokio_postgres::connect(url, NoTls).await?;
        tokio::spawn(connection);
        client
            .batch_execute("SET default_transaction_read_only = on")
            .await?;
        Ok(Self {
            client,
            statement: fbx_budget::STATEMENT_BOUND,
            trace: None,
        })
    }

    /// Logs every statement from now on to `trace`.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub fn traced(mut self, trace: Trace) -> Self {
        self.trace = Some(trace);
        self
    }

    /// Whether the session refuses writes, as `PostgreSQL` reports it.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    #[cfg(feature = "test-util")]
    pub async fn read_only(&self) -> Result<bool, IoError> {
        let row = self
            .client
            .query_one("SHOW default_transaction_read_only", &[])
            .await?;
        Ok(row.get::<_, String>(0) == "on")
    }

    fn statement(&self) {
        if let Some(trace) = &self.trace {
            trace.push(Event::Op(Op::Statement));
        }
    }

    /// The walk's durable mark, as the writer last recorded it.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a malformed row.
    pub async fn walk_mark(&self) -> Result<WalkMark, IoError> {
        self.statement();
        bounded(self.statement, walk_mark(&self.client)).await
    }

    /// Finds the defined segment ending at an audited journal position.
    ///
    /// # Errors
    ///
    /// Fails on a database error or if no segment ends at the position.
    pub async fn segment_ending_at(&self, position: Position) -> Result<SegmentKey, IoError> {
        self.statement();
        let seq =
            i64::try_from(position.seq()).map_err(|_| IoError::invalid("sequence overflow"))?;
        let generation = position.generation();
        let bytes = generation.get().to_be_bytes();
        bounded(self.statement, async {
            let row = self
                .client
                .query_one(
                    "SELECT first FROM segment WHERE last = $1 AND generation = $2",
                    &[&seq, &bytes.as_slice()],
                )
                .await?;
            let first = u64::try_from(row.get::<_, i64>(0))
                .map_err(|_| IoError::invalid("segment starts at a negative sequence"))?;
            Ok(SegmentKey::new(generation, first))
        })
        .await
    }

    pub(crate) async fn segment(&self, first: u64) -> Result<Option<Segment>, IoError> {
        self.statement();
        bounded(self.statement, segment_at(&self.client, first)).await
    }

    pub(crate) async fn page(&self, first: u64) -> Result<Vec<SegmentKey>, IoError> {
        self.statement();
        bounded(self.statement, segment_page(&self.client, first)).await
    }

    pub(crate) async fn next_defined_at(&self, first: u64) -> Result<Option<UtcMicros>, IoError> {
        self.statement();
        bounded(self.statement, next_defined_at(&self.client, first)).await
    }
}
