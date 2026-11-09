# Spec 1e: a start that pages its work between lease renewals

Status: draft, from issue #30 (tier A). It changes no market rule. Spec 2 (the timing budget)
calls this phase 1b-1b.

## Why

`fbx-budget` models every I/O step a lease-held path takes and proves each path's worst gap
between two renewals is under the lease. The start's own work was not modelled: it decodes a
snapshot and replays every record after it, or the whole journal with no snapshot, between two
renewals. That work is CPU, not I/O, and grows with the journal. A long replay can outlast a
15 s lease: the start loses the lease, a new start begins the same replay, and the writer
boot-loops.

## 1. The model

Two operations join `fbx-budget`'s table, both checked at the unit threshold (a tenth of the
lease) like every other step of the start:

| Operation | Bound | What it is |
|---|---|---|
| `Op::Decode` | `DECODE_BOUND` = 2,000 ms | decoding one snapshot object and checking it |
| `Op::ReplayChunk` | `REPLAY_CHUNK_BOUND` = 1,000 ms | replaying one chunk of at most `REPLAY_CHUNK` = 1,000 records |

The `start` path gains both steps. Its worst gap at the 15 s floor stays under the lease.

## 2. The start

- The replay runs in chunks of `REPLAY_CHUNK` records. Before the first record and before each
  chunk after it, the start checks the lease at the unit threshold and notes the chunk as an
  operation, so the trace of a start shows one check and one `ReplayChunk` per chunk. A chunk
  never splits a transaction: it ends at the first transaction boundary at or past the count.
- A restore checks the lease before it decodes a snapshot object and notes the decode as an
  operation.
- `check/timing_literals.py` still holds: the two bounds and the chunk size live in `fbx-budget`.

## Verify

| Claim | Command | Pass |
|---|---|---|
| The two operations, their bounds and the start path are the spec values; every path still fits every allowed lease | `cargo test --locked -p fbx-budget` | `17 passed`, exit 0 |
| A start that replays more than one chunk checks the lease before each; a start from a snapshot checks before the decode | first `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --locked -p fbx-api --test budget` | `11 passed`, exit 0 |
