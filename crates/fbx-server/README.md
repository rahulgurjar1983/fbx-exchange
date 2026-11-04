# fbx-server

The writer of the FBX batch exchange: the engine, the journal database and the write-once
bucket in one sequence (spec 1 rule 4 and Records 3 and 4).

- [`Writer::start`] takes a [`fbx_io::JournalDb`] that holds the lease. An empty journal gets
  its launch record. Otherwise the writer writes the journal again: each record that starts a
  transaction names its request, seal or outcome, the writer's own code makes it again on a
  copy of the chain, and the records it writes must equal the journal's, hash for hash. So no
  record can be missing, extra or changed. A batch that has an outcome record is applied as
  recorded (fills, tie rotation, expiries) and never cleared again. A sealed batch with no
  outcome record gets its outcome now, once.
- [`Writer::handle`] takes one [`Request`]. It changes the engine and writes the records it
  causes, with the account's resulting balances, in one database transaction. A repeated
  client order id returns the first answer and writes nothing. A number above 2^53 - 1 is
  refused before the engine sees it, since the journal cannot hold it.
- [`Writer::seal`] and [`Writer::outcome`] write the seal with `C`, then the outcome
  transaction: the outcome with its curves, fills, rotation changes, expiries, balances, then
  the queued requests in writer order.
- [`Writer::archive`] puts the records not yet in the bucket there; the API replies to a
  request only once the position in its [`Handled`] is acknowledged.
- [`Writer::outcome`] returns the outcome record and each queued request's final answer.
- The writer renews its lease once a third of it has passed and checks it before any reply
  that wrote nothing. It counts as stopped from the moment it changes the engine until the
  transaction commits, so a failure, or a caller that drops the call, stops it for good.

The tests need `PostgreSQL` 17 and `MinIO`, as in `crates/fbx-io/README.md`.
