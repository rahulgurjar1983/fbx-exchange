# fbx-io

The I/O side of the FBX batch exchange journal (spec 1, Records 3): `PostgreSQL`, the writer
lease and, in a later change, segment storage in S3.

- [`install`] creates the schema (migrations in `migrations/`, run by refinery) and the writer
  role. The role can read and insert journal and segment rows but not update, delete or
  truncate them, and every transaction it runs ends after 2 seconds (`transaction_timeout`,
  `PostgreSQL` 17).
- [`JournalDb`] holds the lease. Each writing transaction reads the lease row `FOR SHARE` and
  checks its epoch and expiry, so a takeover waits for it and an old writer is fenced. Appends
  must continue the chain at the tail. A segment is defined under the lease before any upload,
  and its bytes come only from its rows.

The tests need `PostgreSQL` 17 and fail without it:

```sh
docker run -d --name fbx-pg17 -e POSTGRES_PASSWORD=fbxtest -p 127.0.0.1:55432:5432 postgres:17.6
FBX_TEST_DATABASE_URL=postgres://postgres:fbxtest@127.0.0.1:55432/postgres cargo test -p fbx-io
```
