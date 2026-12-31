# fbx-journal

The journal of the FBX batch exchange: journal positions, records, the hash chain, segments,
the active-chain walk and the sealed-state commitment `C` (spec 1, Records 2, 3 and 5, and
rule 11). It does no I/O.

## Records

A record is one line of canonical JSON: keys sorted, no spaces, integers only and none above
2^53 − 1 (so every JSON reader reads them exactly), ids and hashes as lowercase hex, times as
`YYYY-MM-DDThh:mm:ss.ffffffZ`. Its fields are `account`, `body`, `fmt`, `gen`, `kind`, `prev`,
`seq` and `time`. A record's hash is the SHA-256 of its line, and the next record names it as `prev`;
a launch record names 64 zeros. A reader refuses any line that is not exactly the canonical
line of the record it holds. Anyone can check the chain with a JSON parser and SHA-256:
`check/journal_lines.py` does, apart from this crate, on `tests/record_lines.json`.

Kinds so far: `launch`, `clock_sample`, `seal`, `seal_skipped` and `region_loss_recovery`
(Records 2 and 3), and the engine's: `account_opened`, `faucet_credit`, `order_accepted`,
`order_rejected`, `order_cancelled`, `order_modified`, `order_replaced`, `order_expired`,
`request_queued`, `request_refused`, `outcome` (with the two curves) and `fill`. An order's id
is the sequence number of the record that accepted it, and a fill's transaction id is its own
position. The format-1 and format-2 append function takes its kind list from `record_kind`.

Format 3 adds the option kinds of plan 1zzk. An option book name such as
`btc-20270108-0800-100000-c` names its expiry, whole-USDT strike and right. A format-3
`format_upgrade` names its format-2 parent and inherits the parent's terms; it is the only record
that starts a format-3 generation. Another spot book is listed inside the generation by a
`book_listed` record that names its typed id (`tests/record_lines_format3_shape.json`). Option amounts,
prices in named units and contract quantities use canonical unsigned decimal strings, like
custody amounts. Exact source quotes keep their decimal fractions. Format-3 `snapshot`
records name encoding 6. `tests/record_lines_format3.json` pins the record lines, hashes
and an option book's seal preimage.

A segment is consecutive records of one generation, one line each, then a trailer line
`{"segment":{"end_hash":…,"first":…,"gen":…,"last":…}}`, each ending in a line break. Its key
is `<generation as 32 hex digits>/<first sequence number as 20 digits>`. Its bytes depend only
on its records.

[`walk`] follows the active chain through stored segments from a checkpoint, moving to a
recovery's generation at its parent position, and ends at the first missing, failing or
overlapping segment. It follows a recovery only from the last record of a whole, sound segment,
since a recovery point always ends one, so no segment is ever partly on the chain; a recovery
that names the walk's position but cannot branch there stops the walk as an integrity breach
rather than letting it run on into the old tail. It reports the segments it read (from before
launch, the manifest of active-chain objects) and those it never reached; only a walk from
before launch makes those the orphans. A recovery that names the walk's own starting
checkpoint is followed when no stored segment holds that checkpoint, since the caller vouches
for it. Any stored object of the generation at or before the next position that cannot be read
stops the walk, since its extent is unknown, and so
does a recovery whose own segment is damaged.

## The seal commitment

At the seal the writer computes `C = SHA-256(encoding)` and puts it in the seal record. The
encoding, all integers big-endian:

| Field | Bytes |
| --- | --- |
| the tag `fbx-seal-v3` | 11 |
| the book id, ASCII, padded with zero bytes | 40 |
| batch position: generation, then sequence number | 16 + 8 |
| scheduled seal time, microseconds since 1970-01-01T00:00:00Z | 8 |
| rule version | 4 |
| reference: `01` and the price in ticks, or `00` and eight zero bytes | 1 + 8 |
| number of accounts with an open order | 4 |
| per account, by account id ascending: account id, rotation number | 16 + 8 |
| number of open orders | 4 |
| per order, by sequence number then order id: order id, account id, side (`00` buy, `01` sell), price in ticks, remaining lots, batch position | 16 + 16 + 1 + 8 + 8 + 24 |

`tests/seal_commitment.json` publishes five vectors with their encodings and `C`: one with
orders from two generations, and one whose order ids run against their sequence numbers and
use the full 128 bits. `check/seal_commitment.py` recomputes them apart from this crate.
