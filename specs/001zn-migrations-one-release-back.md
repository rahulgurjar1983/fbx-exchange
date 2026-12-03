# Plan 1zn: a release starts against the next release's schema

Status: plan, 2026-12-04. Class A (migrations and the start path). Source: the X2 upgrade
rehearsal, `~/claude/fbx-next/design-review-2026-11-18/x2-upgrade-rehearsal.txt`, run T7: once the
timer release had applied key-store migrations V10 and V11, the previous release's exchange
exited at every start with `migration V10__cancel_after is missing from the filesystem`, after
taking the lease each time. No release that adds a migration could be rolled back.

## 1. Where migrations run today

| Database | Applied by | When | Refinery 0.8.16 |
| --- | --- | --- | --- |
| Key store (`FBX_KEYS_URL`, `crates/fbx-api/migrations`) | the exchange (`key_store`, `main.rs`) and `fbx-exchange key` | every start, after the lease is taken | default runner |
| Journal (`FBX_JOURNAL_URL`, `crates/fbx-io/migrations`) | the install job (`fbx-exchange install`, `deploy/compose.yaml`) | every stack start, before the exchange | default runner |
| Identity | Kratos's own `migrate sql` | Kratos's job | not ours |

The exchange does not read the journal's migration list at start. A refusal in the install job
stops the stack all the same, so both runners need the rule.

Refinery's `set_abort_missing(true)` (the default) refuses two different cases with one error:
a version the database has applied that the binary lacks (which includes every newer one), and
a version the binary has that the database skipped below its newest (a hole). Its
`set_abort_divergent(true)` refuses a known version whose name or checksum differs. No setting
tolerates newer versions only (`refinery-core-0.8.16/src/traits/mod.rs`, `verify_migrations`).

## 2. The rule

Before any migration runs, `fbx_io::schema_against` reads `refinery_schema_history` and compares
it with the binary's own migrations:

- a version the binary knows, applied with another name or checksum: **refuse** (divergent);
- a version at or below the binary's newest that the binary does not know: **refuse** (a
  migration this release should have);
- a version the binary knows, not applied, below the database's newest: **refuse** (a hole);
- versions above the binary's newest: **tolerate**, and say so: `key store schema is at V11;
  this release knows up to V9; continuing`.

Only then does refinery run, with `set_abort_missing(false)` when the database is ahead (the
check above already refused every hole and unknown older version) and `set_abort_divergent(true)`
always. The exchange checks the key store before it asks for the lease and refuses there, so a
refused start never holds the lease; a key-store failure after the take releases the lease in the
time left, as an archive refusal already does.

Where the operator sees it: the exchange's and the install job's standard output (the pilot's
container log), one line at start.

## 3. What makes this safe: every migration is additive for one release

A previous release runs against the newer schema only if each newer migration leaves its queries
working: new tables and indexes, new columns that are nullable or have a default, and functions
replaced with the same signature. A release that drops, renames or narrows (contract) needs its
own plan, and ships one release after the expand that made the old shape unused.
`check/migrations_additive.py` enforces what a static check can: a migration file not on its
grandfathered list may hold only `CREATE TABLE`, `CREATE [UNIQUE] INDEX`, `ALTER TABLE ... ADD
COLUMN` that is nullable or has a `DEFAULT`, `CREATE OR REPLACE FUNCTION` of a name and argument
list no earlier migration defines differently, `COMMENT ON`, `GRANT`; any other statement needs an
`-- additive: <reason>` line naming why the previous release still works. It cannot prove a
query's meaning is unchanged; review does.

## 4. Checks (each fails first; wrong builds for the refusals and the lease)

Real test PostgreSQL, the real binary (`crates/fbx-api/tests/binary.rs`) and `fbx-io`'s install:

1. A key store and a journal ahead by one additive migration: the exchange starts, a key places
   and cancels an order, and the start line names both versions; the install job passes.
2. A known migration's checksum changed in the history: the start refuses, naming it.
3. A known older migration missing from the history below its newest: the start refuses.
4. Either refusal leaves the lease row untouched (no take); a wrong build that checks after the
   take goes red.
5. `check/migrations_additive_selftest.py`: each forbidden statement fails, each allowed passes,
   the allow-line passes, and every existing migration is listed.
