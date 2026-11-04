# fbx-journal

The journal of the FBX batch exchange: journal positions and the sealed-state commitment `C`
(spec 1, Records 2 and rule 11). It does no I/O.

At the seal the writer computes `C = SHA-256(encoding)` and puts it in the seal record. The
encoding, all integers big-endian:

| Field | Bytes |
| --- | --- |
| the tag `fbx-seal-v2` | 11 |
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
