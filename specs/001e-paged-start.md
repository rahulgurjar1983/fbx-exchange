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
| `Op::Decode` | `DECODE_BOUND` = 2,000 ms | hashing, decoding and checking one snapshot object; on replay, encoding and hashing the book again for one `snapshot` record |
| `Op::ReplayChunk` | `REPLAY_CHUNK_BOUND` = 1,000 ms | replaying one chunk of at most `REPLAY_CHUNK` = 1,000 records, the snapshot records among them paced apart |

The `start` path gains both steps. Its worst gap at the 15 s floor stays the bucket get's
10.625 s: both new steps sit under it at every allowed lease.

**What the bounds assume.** Format 1 puts no bound on a snapshot object's size: the engine
keeps every client order id's first answer, and the book keeps where each was placed, for the
life of the account. So the object grows with the client ids ever used. The two bounds assume
an object of at most 16 MB, which a replay record's work other than a snapshot never nears
(an ordinary record costs a few map operations and one hash). Done-when item 4 measures both
bounds; until it lands they are the spec's estimate, not a measurement, and a snapshot larger
than that is a page for the operator, not a refusal.

## 2. The start

- The replay runs in chunks of `REPLAY_CHUNK` records. Before the first record and before each
  chunk after it, the start checks the lease at the unit threshold and notes the chunk as an
  operation, so the trace of a start shows one check and one `ReplayChunk` per chunk. A chunk
  never splits a transaction: it ends at the first transaction boundary at or past the count.
- A restore checks the lease before it decodes a snapshot object and notes the decode as an
  operation.
- `check/timing_literals.py` still holds: the two bounds and the chunk size live in `fbx-budget`.

## 3. The journal read

The start read the whole journal, or every record after a snapshot, in one statement under
`STATEMENT_BOUND` (2.5 s). A long journal fails that read before any replay begins (issue #47).
The read is now paged: each statement returns at most `RECORDS_PAGE` = 1,000 records, the
start checks the lease at the unit threshold before each page, as before every other
statement of the start, and the read ends at the first page shorter than the limit. The pages
are one statement each in the model, so the `start` path's steps do not change.

## Done when

1. **The model.** The two operations, their bounds and the start path are the spec values, and every path still fits every allowed lease.
2. **The paging.** A start from a snapshot checks before it hashes and decodes the object, before its first replay chunk, and before every `snapshot` record it replays; a start that replays more than one chunk checks before each chunk. The trace of a start shows each operation right after its check.
3. **The paged read.** `RECORDS_PAGE` is the spec value; a start whose journal holds more than one page reads it in pages, each checked at the unit threshold, and replays the same state; the trace shows one statement per page before the first replay chunk.
4. **The measurement** (not in this slice). A test builds the worst chunk the rules allow (a clear with 200 open orders in every account of a book whose object is 16 MB, then a `snapshot` record over it), replays it, and fails if the chunk or the snapshot record outlasts its bound. Its wall time is the bound's evidence; until it lands, item 1's bounds are estimates.
5. **Survival** (not in this slice). The issue asks for a replay longer than the lease. Replaying 1,000 records takes milliseconds, so a 15 s replay needs millions of records, and a test that writes them through the journal would take longer than CI allows and would still measure the box, not the code. Item 2's trace proves that a check precedes every chunk, and item 1's model proves that a chunk under its bound keeps the lease; item 4 makes the bound real. A survival test needs a journal generator that writes records without the writer, which is a sibling of this slice.

## Verify

| Claim | Command | Pass |
|---|---|---|
| Items 1 and 3 | `cargo test --locked -p fbx-budget` | `17 passed`, exit 0 |
| Items 2 and 3 | first `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --locked -p fbx-api --test budget` | `11 passed`, exit 0 |
