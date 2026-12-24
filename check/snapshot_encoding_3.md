# Snapshot encoding 3

Encoding 3 is the snapshot object of record format 1 (spec 1a, section 8, kept in the private operations repository).
This file names every field, its CBOR type and its place. `snapshot_encoding_3_state.json` holds
one fixed writer state in the JSON form below. `snapshot_encoding_3.py` encodes that state from
these two files alone, and writes its bytes and their SHA-256 to `snapshot_encoding_3.hex`. The
Rust encoder must make exactly those bytes from the same state, and the Rust decoder must read
them back to it.

## Rules

- CBOR (RFC 8949), definite lengths only. No tags, no floats, no indefinite lengths.
- **Map:** a CBOR map with text keys, written in the order this file lists them, not CBOR's
  sorted order. Every listed key is present, and no other key is.
- **uint:** an unsigned integer (major type 0) in its shortest form, at most 2^64 − 1. A field
  this file bounds more tightly is refused outside its bound.
- **bool:** `false` (0xf4) or `true` (0xf5). **null:** 0xf6.
- **text:** a UTF-8 text string (major type 3). Every text this file names is ASCII.
- **bytes N:** a byte string (major type 2) of exactly N bytes.
- **array:** an array (major type 4) in the order this file gives.
- **pairs:** a map keyed by an id is an array of `[key, value]` arrays, sorted by key rising, keys
  unique. A map keyed by two ids is an array of `[key1, key2, value]`, sorted by key1 then key2.
  Keys compare as unsigned integers, byte strings bytewise, texts by code point.
- **X or null:** the value, or null.

## Value types

| Type | CBOR | JSON form in the state file |
| --- | --- | --- |
| `account` | bytes 16: the account's pseudonymous id | 32 lower-case hex |
| `generation` | bytes 16 | 32 lower-case hex |
| `hash` | bytes 32 | 64 lower-case hex |
| `seq` | uint, 1 to 2^53 − 1: a journal sequence number | integer |
| `position` | map `gen` (`generation`), `seq` (`seq`) | `{"gen": ..., "seq": ...}` |
| `order_id` | uint, 1 to 2^53 − 1: the sequence number of the record that accepted the order | integer |
| `batch` | uint, 1 to 2^53 − 1: the sequence number of the seal that sealed the batch | integer |
| `price` | uint, 0 to 2^53 − 1 ticks of 0.01 USDT | integer |
| `lots` | uint, 0 to 2^53 − 1 lots of 0.0001 BTC | integer |
| `sats` | uint: satoshis. Format 1's engine counts BTC in satoshis, and only whole lots move, so every `sats` value is a multiple of 10,000 (one lot) | integer |
| `micros` | uint: micro-USDT | integer |
| `time` | uint: microseconds since 1970-01-01T00:00:00Z | integer |
| `day` | uint, 0 to 2^32 − 1: whole UTC days since 1970-01-01 | integer |
| `client_id` | uint, 0 to 2^53 − 1 | integer |

## Enums

Each enum value is the text in the first column; the second names the engine value it stands for.

| Enum | Values (text: engine value) |
| --- | --- |
| `side` | `buy`: `Side::Buy`; `sell`: `Side::Sell` |
| `tif` | `gtc`: `TimeInForce::GoodTillCancelled`; `ioc`: `TimeInForce::ImmediateOrCancel` |
| `reject` | `no_reference`, `collar`, `too_large`, `zero_size`, `funds`, `self_trade`, `too_many_open`, `unknown_account`, `account_exists`, `unknown_order`, `already_filled`, `already_cancelled`, `already_expired`, `changed_by_fill`, `faucet_used`, `outcome_pending`: the `Reject` variant of the same name in snake case |
| `gone` | `filled`: `Gone::Filled`; `cancelled`: `Gone::Cancelled`; `expired`: `Gone::Expired` |
| `held_asset` | `BTC`: `Held::Btc`; `USDT`: `Held::Usdt` |
| `request` | `cancel`: `QueuedRequest::Cancel`; `modify`: `QueuedRequest::Modify` |
| `reply` | `accepted`, `rejected`, `cancelled`, `modified`, `replaced`, `done`, `queued`, `cancel_all`: the `Reply` variant of the same name in snake case |

`check/snapshot_encoding_3.py` refuses a text outside these lists, and the Rust tests check that
every engine value has a name here and that the names round-trip.

## Composite types

**`request`** is a map whose first key is `kind`:
- `cancel`: `kind` (`"cancel"`);
- `modify`: `kind` (`"modify"`), `price` (`price`), `lots` (`lots`), `expected` (`lots`).

**`reply`** is a map whose first key is `kind`:
- `accepted`: `kind`, `order` (`order_id`);
- `rejected`: `kind`, `reason` (`reject`);
- `cancelled`, `modified`, `queued`: `kind`, `order` (`order_id`);
- `replaced`: `kind`, `old` (`order_id`), `new` (`order_id`);
- `done`: `kind` alone;
- `cancel_all`: `kind`, `cancelled` (array of `order_id`, rising), `queued` (array of `order_id`,
  rising).

**`answer`** is a map `reply` (`reply`), `batch` (`batch` or null).

**`funds`** is a map `btc_available` (`sats`), `btc_reserved` (`sats`), `usdt_available`
(`micros`), `usdt_reserved` (`micros`).

**`held`** is a map `asset` (`held_asset`), `amount` (`sats` for `BTC`, `micros` for `USDT`).

**`open_order`** is a map, in this order: `id` (`order_id`), `side` (`side`), `price` (`price`),
`lots` (`lots`), `batch` (`batch` or null), `seq` (`seq`), `tif` (`tif`), `sealed` (bool), `held`
(`held`), `fee_reserved` (`micros`). The requests queued against an order are not stored with it:
the engine keeps them once, in `engine.queued`, and an order's view of them is derived from there.

**`order`** (a sealed order as the core sees it) is a map `id` (`order_id`), `account`
(`account`), `side` (`side`), `price` (`price`), `lots` (`lots`), `batch` (`batch`), `seq` (`seq`).

## The object

The top level is a map, in this order:

| Key | Type |
| --- | --- |
| `format` | uint, exactly 3 |
| `position` | `position`: the record the snapshot covers |
| `hash` | `hash`: that record's SHA-256 |
| `rule_version` | uint, exactly 1 |
| `record_format` | uint, exactly 1 |
| `assets` | array of maps `asset` (text), `scale` (uint), sorted by asset id: exactly `[{"asset":"BTC","scale":8},{"asset":"USDT","scale":6}]` |
| `terms` | map, below |
| `book` | map, below |

**`terms`** holds `book_listed`'s fields from `product` to `rule_version` and the set-aside ones,
in the amendment's section 5 order, without `book`: `product` (text `"spot"`), `base` (text
`"BTC"`), `quote` (text `"USDT"`), `settlement` (text `"USDT"`), `tick` (uint 10000), `lot` (uint
10000), `max_lots` (uint 10000000), `rule_version` (uint 1), `expiry`, `strike`, `option_type`,
`exercise_style`, `settlement_style`, `instrument_id` (each null).

**`book`** is a map, in this order:

| Key | Type |
| --- | --- |
| `engine` | map, below |
| `batches` | pairs of `batch` → `position`: the seal position of each batch id the book has sealed; each position's `seq` equals its key. An open order names its batch by id, and this gives that batch's full position |
| `sealed` | `position` or null: the sealed batch's seal |
| `reference` | `price` or null: the sealed batch's frozen reference; after an outcome, the last one |
| `placed` | pairs of `account`, `client_id` → `position`: where each client order id was first answered |
| `last_clear` | array `[price, time]`, or null |
| `last_scheduled` | `time` or null |
| `recovered_at` | `time` or null |
| `launched_at` | `time` or null |

**`engine`** is a map, in this order. The engine's configuration (collar, open-order limit, taker
fee) is not stored: the decoder rebuilds it from `rule_version` 1.

| Key | Type |
| --- | --- |
| `accounts` | pairs of `account` → map `funds` (`funds`), `faucet_day` (`day` or null), `answers` (pairs of `client_id` → `answer`) |
| `live` | pairs of `order_id` → map `account` (`account`), `open` (`open_order`); each `open.id` equals its key |
| `gone` | pairs of `order_id` → array `[account, gone, batch or null]` |
| `rotation` | pairs of `account` → `batch`: each account's rotation number |
| `opened_this_batch` | array of `account`, rising, unique |
| `sealed` | null, or a map `batch` (`batch`), `reference` (`price` or null), `orders` (array of `order`, by order id rising, unique: the engine seals its live orders in id order) |
| `queued` | array of `[seq, account, order_id, request]`, in the order the engine applies them: `seq` never falls. Entries with one `seq` (a cancel-all's queued cancels) keep the engine's order, which the bytes carry; the decoder keeps the array order |
| `fee_account` | `micros` |

## Consistency

The object is one the writer could have made, so these hold, and the encoder refuses a state
that breaks one:

- Every batch id the state names is a key of `book.batches`: a live order's `batch`, a sealed
  order's `batch`, `engine.sealed.batch`, a gone order's batch, a rotation number and an answer's
  `batch`.
- `book.sealed` is null exactly when `engine.sealed` is null. While a batch is sealed,
  `book.sealed` is `batches[engine.sealed.batch]` and `book.reference` equals
  `engine.sealed.reference`. After an outcome the book keeps its last frozen reference, so with no
  sealed batch `book.reference` may still be set.
- The keys of `book.placed` are exactly the pairs (account, client id) of every account's
  `answers`.
- While a batch is sealed, its orders are exactly the live orders whose `sealed` is true, and each
  has that live order's account, side, price, lots, batch and seq. With no sealed batch, no live
  order is sealed.

## The JSON state file

`snapshot_encoding_3_state.json` is one JSON object with the top-level keys above, each in the
JSON form of its type. A map is a JSON object with the same keys. Pairs, arrays and `[...]`
tuples are JSON arrays. An enum is its text. Null is `null`. Key order in the JSON does not
matter: the encoder takes the order from this file.
