# fbx-io

The I/O side of the FBX batch exchange journal (spec 1, Records 3): `PostgreSQL`, the writer
lease, and segment storage in a write-once S3 bucket.

- [`install`] creates the schema (migrations in `migrations/`, run by refinery) and the writer
  role, quoting every name. The role can read journal and segment rows and call six functions
  (`fbx_acquire`, `fbx_renew`, `fbx_release`, `fbx_append`, `fbx_define_segment`,
  `fbx_custody_lease`); it cannot write any table itself. Its transactions end after 2 seconds
  by default (`transaction_timeout`, `PostgreSQL` 17).
- The functions do the checking, in the database: each reads the lease row and judges it by
  `public.fbx_now()`, which is the database's `clock_timestamp()` in production, after any wait,
  so a takeover waits for in-flight writers and an old writer is fenced, even through its own
  connection; `fbx_append` checks every line's number, generation and previous hash against the
  tail, refuses lines that are not journal records, and hashes each line itself. Tables are
  schema-qualified, `pg_temp` comes last on the functions' search path, and no role may create
  temporary tables or objects in `public`.
- A contender facing a live lease is refused at once. One facing an expired lease waits for
  in-flight writers; after 5 seconds it ends the sessions that block it (found by
  `pg_blocking_pids`) whose transactions are older than its own transaction bound, since a
  session can lift its own timeout. `install` refuses a role that already exists and makes the role with no
  inherited privileges.
- [`JournalDb`] is the writer's side: it takes the lease, renews it, appends and defines
  segments, and reads segments back from their rows.
- [`JournalBounds`] are its three time bounds, set once at connect: the client's bound on each
  statement, the server's on each transaction after the lease is taken, and the server's on
  the transaction that takes the lease. [`JournalDb::connect`] runs on
  [`JournalBounds::PRODUCTION`] (2.5 s, 2 s and 8 s, from `fbx-budget`); a test sets its own
  with [`JournalDb::connect_with`], which refuses a bound under 1 ms or above the longest
  lease, or a transaction bound not under the statement bound.

- [`SegmentStore`] puts each segment create-only (`If-None-Match: *`) with a SHA-256 checksum
  that S3 checks. If the key is taken, it compares the bytes: the same bytes are fine (a second
  writer uploading the same segment), other bytes are an integrity breach.
- [`Archiver`] reconciles with the bucket when a writer starts (the unbroken run of defined
  segments present with their exact bytes is what is acknowledged), then on each step puts any
  defined segment not yet in the bucket, in order, and defines and puts the next one.

The tests need `PostgreSQL` 17 and `MinIO` and fail without them. Each test leaves its database and bucket behind, so start both fresh before every full run: `env=$(check/test_env.sh) && eval "$env"` (it fails hard if a tool is missing or a service does not start) starts them in memory and sets the four `FBX_TEST_*` variables. Each checkout gets its own `PostgreSQL` container and `MinIO` on free ports, so two worktrees can run the tests at once; `check/test_env.sh stop` removes them, and `check/test_env_parallel.sh` proves it. The commands below are the same setup by hand, on fixed ports. `MinIO` stopped publishing
images in October 2025 and is archived, so build its last release from source with Go 1.24.13
(the recipe stops on any other version), from the repo root. It sets the Go build settings that
change the bytes itself, so a `GOFLAGS` or `GOAMD64` in your shell does not reach the build. The build applies `check/minio-getconfig-race.patch`: without it, a bucket
listed while it is being made can lose its Object Lock in the cache of `MinIO` (#179, spec 1w). The
build is reproducible, and `check/test_env.sh` refuses any binary whose sha256 is not
`ac0e948b4a1a1bbeab417ae50468a0a20d4f211f516576df7fd1042a14ef5fcb`:

```sh
fbx="$(pwd)" && src="$(mktemp -d)/minio" && git clone --depth 1 --branch RELEASE.2025-10-15T17-29-55Z https://github.com/minio/minio.git "$src"
cd "$src" && test "$(git rev-parse HEAD)" = 9e49d5e7a648f00e26f2246f4dc28e6b07f8c84a && git apply "$fbx/check/minio-getconfig-race.patch" && test "$(GOTOOLCHAIN=local go version | cut -d ' ' -f 3)" = go1.24.13 && env GOFLAGS= GOEXPERIMENT= CGO_ENABLED=0 GOOS=linux GOARCH=amd64 GOAMD64=v1 GOTOOLCHAIN=local go build -trimpath -o ~/.local/bin/minio . && cd "$fbx"
echo "ac0e948b4a1a1bbeab417ae50468a0a20d4f211f516576df7fd1042a14ef5fcb  $HOME/.local/bin/minio" | sha256sum -c -
mkdir -p /dev/shm/fbx-minio
MINIO_ROOT_USER=fbxtest MINIO_ROOT_PASSWORD=fbxtest-secret ~/.local/bin/minio server /dev/shm/fbx-minio --address 127.0.0.1:9100 &
export FBX_TEST_S3_ENDPOINT=http://127.0.0.1:9100 FBX_TEST_S3_ACCESS_KEY=fbxtest FBX_TEST_S3_SECRET_KEY=fbxtest-secret
```

`MinIO` keeps its data in memory (`/dev/shm`) for the reason given for `PostgreSQL` below. Then `PostgreSQL` 17. The tests create many databases at once, and on a spinning disk the flushes that causes stall every session for seconds, past the tests' 2-second lease and transaction bounds; so the test server never waits for the disk (`fsync`, `synchronous_commit` and `full_page_writes` off). Its data lives in memory too (a 1 GB tmpfs): each test drops the database it makes when it ends, through the dev-only crate `fbx-test-db`, so a run holds only the databases of the tests running at once, and `check/test_db_leftovers.sh` checks that none is left (#86). These settings are for a throwaway test server only:

```sh
docker run -d --name fbx-pg17 --tmpfs /var/lib/postgresql/data:rw,size=1g -e POSTGRES_PASSWORD=fbxtest -p 127.0.0.1:55432:5432 postgres:17.6@sha256:00bc86618629af00d2937fdc5a5d63db3ff8450acf52f0636ec813c7f4902929 -c fsync=off -c synchronous_commit=off -c full_page_writes=off
export FBX_TEST_DATABASE_URL=postgres://postgres:fbxtest@127.0.0.1:55432/postgres
cargo test -p fbx-io
```
