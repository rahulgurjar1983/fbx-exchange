# Spec 1g: the stack waits for the real PostgreSQL server

Status: draft, 2026-11-09, carried in fbx-exchange PR #50 (spec 1f). A fix to the Compose stack of spec 1; no market rule changes.

## Why

The PostgreSQL image's first boot runs `initdb`, starts a temporary server that listens on the
Unix socket alone, runs the init scripts, stops it, and starts the real server. The stack's health
check was `pg_isready -U postgres`, which uses the socket, so it can pass against the temporary
server. The database setup (`depends_on: service_healthy`) then connects while that server shuts
down: `FATAL: the database system is shutting down`. The Docker smoke met this on a slower box on
2026-11-09 (fbx-exchange PR #50's run 42572308856). `check/test_env.sh` already probes over TCP.

## The fix

The health check is `pg_isready -U postgres -h 127.0.0.1`. The temporary server listens on no TCP
port, so the check passes only once the real server is up.

## Done when

`check/pg_ready.py` confirms the stack's health check is the TCP form, then starts the pinned
image fresh and polls over TCP every 50 ms, asking the server that answers for its process id. The
first answer must come from the real server: its id is the one on the second "ready to accept
connections" line in the log, and not the one on the first (the temporary server's). Comparing
process ids, not times, leaves no slack for a probe that the temporary server answered.

## Verify

| Claim | Command | Pass |
|---|---|---|
| Done when | `python3 check/pg_ready.py` (needs Docker and PyYAML) | two `PASS` lines, exit 0 |
