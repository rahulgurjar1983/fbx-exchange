use std::time::Duration;

use fbx_journal::{
    Body, Checkpoint, Generation, Position, Record, RecordHash, Segment, SegmentKey,
};
use tokio_postgres::{Client, GenericClient, NoTls, Transaction};

use crate::error::IoError;

mod embedded {
    refinery::embed_migrations!("migrations");
}

/// The bound on every writer transaction (spec 1 Records 3), so a stalled old writer cannot
/// hold up a takeover for long.
pub const TRANSACTION_TIMEOUT: &str = "2s";

/// Creates the schema and the writer role in the database `admin` is connected to.
///
/// The role may read and insert journal and segment rows and read and update the lease row;
/// it cannot update, delete or truncate journal or segment rows. Every transaction it runs is
/// ended after [`TRANSACTION_TIMEOUT`].
///
/// # Errors
///
/// Fails if the role name or password holds anything but ASCII letters, digits and `_`, or
/// if a statement or migration fails.
pub async fn install(admin: &mut Client, role: &str, password: &str) -> Result<(), IoError> {
    let plain =
        |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !plain(role) || !plain(password) {
        return Err(IoError::invalid(
            "role and password must be ASCII letters, digits or _",
        ));
    }
    embedded::migrations::runner()
        .run_async(admin)
        .await
        .map_err(IoError::migration)?;
    let database: String = admin
        .query_one("SELECT current_database()", &[])
        .await?
        .get(0);
    admin
        .batch_execute(&format!(
            "DO $$ BEGIN
                 IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = '{role}') THEN
                     CREATE ROLE {role} LOGIN PASSWORD '{password}';
                 END IF;
             END $$;
             ALTER ROLE {role} SET transaction_timeout = '{TRANSACTION_TIMEOUT}';
             GRANT CONNECT ON DATABASE {database} TO {role};
             REVOKE ALL ON journal, segment, lease FROM PUBLIC;
             GRANT SELECT, INSERT ON journal, segment TO {role};
             GRANT SELECT, INSERT, UPDATE ON lease TO {role};"
        ))
        .await?;
    Ok(())
}

/// The journal's database, held by one writer under a lease with an epoch (spec 1 Records 3).
///
/// Every transaction that writes first reads the lease row `FOR SHARE` and checks it shows
/// this writer's epoch and is unexpired; a takeover's `UPDATE` of that row therefore waits for
/// every such transaction to end. A call that finds the lease lost fails with
/// [`IoError::is_fenced`], and the writer must stop.
#[derive(Debug)]
pub struct JournalDb {
    client: Client,
    epoch: i64,
    ttl_ms: i64,
}

impl JournalDb {
    /// Connects and takes the lease for `ttl`: a new lease if none exists, or the next epoch
    /// if the current one has expired.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_held`] if another writer's lease is live, or on a database
    /// error.
    pub async fn connect(url: &str, holder: &str, ttl: Duration) -> Result<Self, IoError> {
        let (mut client, connection) = tokio_postgres::connect(url, NoTls).await?;
        tokio::spawn(connection);
        let ttl_ms =
            i64::try_from(ttl.as_millis()).map_err(|_e| IoError::invalid("lease too long"))?;
        let txn = client.transaction().await?;
        let row = txn
            .query_opt(
                "SELECT epoch, holder, expires_at > now() FROM lease WHERE id = 1 FOR UPDATE",
                &[],
            )
            .await?;
        let epoch: i64 = match row {
            None => {
                txn.execute(
                    "INSERT INTO lease (id, epoch, holder, expires_at)
                     VALUES (1, 1, $1, now() + $2::bigint * interval '1 millisecond')",
                    &[&holder, &ttl_ms],
                )
                .await?;
                1
            }
            Some(row) if row.get::<_, bool>(2) => return Err(IoError::held(row.get(1))),
            Some(_) => txn
                .query_one(
                    "UPDATE lease SET epoch = epoch + 1, holder = $1,
                         expires_at = now() + $2::bigint * interval '1 millisecond'
                     WHERE id = 1 RETURNING epoch",
                    &[&holder, &ttl_ms],
                )
                .await?
                .get(0),
        };
        txn.commit().await?;
        Ok(Self {
            client,
            epoch,
            ttl_ms,
        })
    }

    /// This writer's epoch.
    #[must_use]
    pub const fn epoch(&self) -> i64 {
        self.epoch
    }

    /// Extends the lease by its length from now.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_fenced`] if the lease has expired or been taken over.
    pub async fn renew(&mut self) -> Result<(), IoError> {
        let n = self
            .client
            .execute(
                "UPDATE lease SET expires_at = now() + $2::bigint * interval '1 millisecond'
                 WHERE id = 1 AND epoch = $1 AND expires_at > now()",
                &[&self.epoch, &self.ttl_ms],
            )
            .await?;
        if n == 1 {
            Ok(())
        } else {
            Err(IoError::fenced())
        }
    }

    /// Writes records at the end of the journal in one transaction, under the lease.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_fenced`] if the lease is lost, and with
    /// [`IoError::is_chain_break`] unless the records are consecutive, chained, and continue
    /// the journal's last record (or, in an empty journal, start a generation).
    pub async fn append(&mut self, records: &[Record]) -> Result<(), IoError> {
        let Some(first) = records.first() else {
            return Ok(());
        };
        let txn = self.client.transaction().await?;
        check_lease(&txn, self.epoch).await?;
        let mut expected = match tail(&txn).await? {
            Some(tail) => tail,
            None if matches!(
                first.body,
                Body::Launch { .. } | Body::RegionLossRecovery { .. }
            ) =>
            {
                Checkpoint::new(
                    Position::new(
                        first.position.generation(),
                        first.position.seq().saturating_sub(1),
                    ),
                    first.prev,
                )
            }
            None => {
                return Err(IoError::chain_break(
                    "an empty journal starts with a launch or recovery",
                ));
            }
        };
        for record in records {
            let follows = expected.position.seq().checked_add(1) == Some(record.position.seq());
            if !follows || record.prev != expected.hash {
                return Err(IoError::chain_break(record.position));
            }
            let line = record.to_line()?;
            let hash = record.hash()?;
            txn.execute(
                "INSERT INTO journal (seq, generation, line, hash, epoch) VALUES ($1, $2, $3, $4, $5)",
                &[
                    &seq_param(record.position.seq())?,
                    &record.position.generation().get().to_be_bytes().as_slice(),
                    &line,
                    &hash.as_bytes().as_slice(),
                    &self.epoch,
                ],
            )
            .await?;
            expected = Checkpoint::new(record.position, hash);
        }
        txn.commit().await?;
        Ok(())
    }

    /// The journal's last record, or `None` if it is empty.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a malformed row.
    pub async fn tail(&self) -> Result<Option<Checkpoint>, IoError> {
        tail(&self.client).await
    }

    /// Defines the segment of records `first` to `last` under the lease, before any upload
    /// (spec 1 Records 3, archive protocol): its row is committed, and its bytes come only
    /// from the journal rows, so any writer makes the same object.
    ///
    /// # Errors
    ///
    /// Fails with [`IoError::is_fenced`] if the lease is lost, with
    /// [`IoError::is_chain_break`] unless the segment starts right after the last defined one
    /// (or at the journal's first record) and every record in it is present, and on a
    /// database error, including when the segment is already defined.
    pub async fn define_segment(&mut self, first: u64, last: u64) -> Result<Segment, IoError> {
        let txn = self.client.transaction().await?;
        check_lease(&txn, self.epoch).await?;
        let previous: Option<i64> = txn
            .query_opt("SELECT last FROM segment ORDER BY first DESC LIMIT 1", &[])
            .await?
            .map(|r| r.get(0));
        let start: Option<i64> = txn
            .query_one("SELECT min(seq) FROM journal", &[])
            .await?
            .get(0);
        let due = match previous {
            Some(p) => p.checked_add(1),
            None => start,
        };
        if due != Some(seq_param(first)?) {
            return Err(IoError::chain_break(format!(
                "a segment starting at {first}"
            )));
        }
        let segment = build(&txn, first, last).await?;
        txn.execute(
            "INSERT INTO segment (first, last, generation, end_hash, epoch) VALUES ($1, $2, $3, $4, $5)",
            &[
                &seq_param(first)?,
                &seq_param(last)?,
                &segment.key().generation().get().to_be_bytes().as_slice(),
                &segment.end_hash().as_bytes().as_slice(),
                &self.epoch,
            ],
        )
        .await?;
        txn.commit().await?;
        Ok(segment)
    }

    /// Rebuilds the defined segment starting at `first` from its rows.
    ///
    /// # Errors
    ///
    /// Fails on a database error, or if the rows no longer give the defined last number and
    /// end hash.
    pub async fn segment(&self, first: u64) -> Result<Option<Segment>, IoError> {
        let Some(row) = self
            .client
            .query_opt(
                "SELECT last, end_hash FROM segment WHERE first = $1",
                &[&seq_param(first)?],
            )
            .await?
        else {
            return Ok(None);
        };
        let last = seq_value(row.get(0))?;
        let segment = build(&self.client, first, last).await?;
        let end_hash: &[u8] = row.get(1);
        if segment.last() != last || segment.end_hash().as_bytes().as_slice() != end_hash {
            return Err(IoError::chain_break(format!(
                "segment {first} no longer matches its rows"
            )));
        }
        Ok(Some(segment))
    }

    /// The keys of every defined segment, in order.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a malformed row.
    pub async fn segments(&self) -> Result<Vec<SegmentKey>, IoError> {
        self.client
            .query("SELECT generation, first FROM segment ORDER BY first", &[])
            .await?
            .iter()
            .map(|r| Ok(SegmentKey::new(generation(r.get(0))?, seq_value(r.get(1))?)))
            .collect()
    }
}

async fn check_lease(txn: &Transaction<'_>, epoch: i64) -> Result<(), IoError> {
    let row = txn
        .query_opt(
            "SELECT epoch, expires_at > now() FROM lease WHERE id = 1 FOR SHARE",
            &[],
        )
        .await?;
    match row {
        Some(r) if r.get::<_, i64>(0) == epoch && r.get::<_, bool>(1) => Ok(()),
        _ => Err(IoError::fenced()),
    }
}

async fn tail(client: &impl GenericClient) -> Result<Option<Checkpoint>, IoError> {
    client
        .query_opt(
            "SELECT seq, generation, hash FROM journal ORDER BY seq DESC LIMIT 1",
            &[],
        )
        .await?
        .map(|r| {
            let hash: &[u8] = r.get(2);
            Ok(Checkpoint::new(
                Position::new(generation(r.get(1))?, seq_value(r.get(0))?),
                RecordHash::from_bytes(
                    hash.try_into()
                        .map_err(|_e| IoError::invalid("a hash is not 32 bytes"))?,
                ),
            ))
        })
        .transpose()
}

async fn build(client: &impl GenericClient, first: u64, last: u64) -> Result<Segment, IoError> {
    let rows = client
        .query(
            "SELECT line FROM journal WHERE seq BETWEEN $1 AND $2 ORDER BY seq",
            &[&seq_param(first)?, &seq_param(last)?],
        )
        .await?;
    let records = rows
        .iter()
        .map(|r| Record::parse_line(r.get(0)))
        .collect::<Result<Vec<_>, _>>()?;
    let complete = records.first().map(|r| r.position.seq()) == Some(first)
        && records.last().map(|r| r.position.seq()) == Some(last);
    if !complete {
        return Err(IoError::chain_break(format!(
            "records {first} to {last} are not all present"
        )));
    }
    Ok(Segment::cut(&records)?)
}

fn seq_param(seq: u64) -> Result<i64, IoError> {
    i64::try_from(seq).map_err(|_e| IoError::invalid("a sequence number above i64::MAX"))
}

fn seq_value(seq: i64) -> Result<u64, IoError> {
    u64::try_from(seq).map_err(|_e| IoError::invalid("a negative sequence number"))
}

fn generation(bytes: &[u8]) -> Result<Generation, IoError> {
    let raw: [u8; 16] = bytes
        .try_into()
        .map_err(|_e| IoError::invalid("a generation is not 16 bytes"))?;
    Ok(Generation::new(u128::from_be_bytes(raw)))
}
