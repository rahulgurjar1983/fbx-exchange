# fbx-io

The I/O side of the FBX batch exchange journal (spec 1, Records 3): `PostgreSQL`, the writer
lease and, in a later change, segment storage in S3.

- [`install`] creates the schema (migrations in `migrations/`, run by refinery) and the writer
  role, quoting every name. The role can read journal and segment rows and call four
  functions (`fbx_acquire`, `fbx_renew`, `fbx_append`, `fbx_define_segment`); it cannot write
  any table itself. Its transactions end after 2 seconds by default (`transaction_timeout`,
  `PostgreSQL` 17).
- The functions do the checking, in the database: each reads the lease row and judges it by
  `clock_timestamp()` after any wait, so a takeover waits for in-flight writers and an old
  writer is fenced, even through its own connection; `fbx_append` checks every line's number,
  generation and previous hash against the tail and hashes it itself; a takeover that waits
  more than 5 seconds ends the writer sessions still holding the lease row, since a session
  can lift its own timeout.
- [`JournalDb`] is the writer's side: it takes the lease, renews it, appends and defines
  segments, and reads segments back from their rows.

The tests need `PostgreSQL` 17 and fail without it:

```sh
docker run -d --name fbx-pg17 -e POSTGRES_PASSWORD=fbxtest -p 127.0.0.1:55432:5432 postgres:17.6
FBX_TEST_DATABASE_URL=postgres://postgres:fbxtest@127.0.0.1:55432/postgres cargo test -p fbx-io
```
