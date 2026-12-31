# Spec 1 amendment: record format 1 — every record names its format, book and assets

Status: approved by Rahul on 2026-11-08 (land format 1 now, with BTC balances in satoshis, spec 3's units). Thirteen adversarial review rounds came before. It comes from the Platform proposal's "What changes now", item 1. It lands before any lasting journal exists, after `fbx-deploy`'s pre-landing check (the Platform proposal's item 1): the AWS account, region and both bucket names recorded, `list-buckets`, `get-object-lock-configuration` showing compliance for seven years, and an empty `list-object-versions` for both. It changes no market rule: the faucet amounts, prices, fees and limits are those of spec 1.

**Format 1 keeps spec 1's market rules exactly.** This document defines format 1's records, which change the Records sections listed below. Section 2's list says what would make a later format, measured from format 1. The record shapes are general so that later formats can grow, but format 1 allows one value each:
- the assets `BTC` (scale 8, so balances count satoshis) and `USDT` (scale 6);
- one book, `BTC-USDT`, with spec 1's terms (section 5);
- one listing, at launch;
- rule version 1 in the launch, the listing and every seal.

Any other asset, book, term or listing is refused under format 1. More books and assets come with the multi-book shard spec and a later format. Spec 1's API names no book, so no request can name an unknown one.

It changes these parts of spec 1: Units and limits (BTC balances count satoshis; order sizes stay in lots of 10,000 satoshis), Records 1 (the event list gains the launch listing, as launch config, and fee releases; its account events other than `account_opened`, its identity events, its operator events, and the kinds of later milestones are deferred, section 4), Records 2 (Fields: replacement text in section 1), Records 4 (the order of balance records, and IOC expiries and fee releases interleaved by order id), Records 7 (the outcome carries the clock's error), rule 11's encoding of `C`, Records 6 and Done-when item 3 (the snapshot; the identity-store rebuild and drill move to spec 2), Records 9 and Done-when item 4 (their owner, section 10), the journal database and the Python checks.

## 1. The envelope

Every record line has exactly these top-level keys, in canonical JSON as today: `account` (string or `null`), `body` (object), `fmt` (integer), `gen` (string), `kind` (string), `prev` (string), `seq` (integer), `time` (string). Only `fmt` is new.

- `fmt` is the record format, `1` for every record under this amendment. It is inside the hashed line.
- A reader for format N reads formats 1 to N. It refuses a missing `fmt`, 0, a negative value, a value that is not an integer, and a value above N, naming the value. A format change sets `fmt` to the next integer, and no two formats share a value. The planned-upgrade record of a later format carries the new `fmt` and is the first record of its generation, so a reader for N refuses a record with `fmt` N + 1 before it decodes the body into a kind: a line with `fmt` 2 whose body is valid only under format 2 is refused naming `fmt: 2`, not for its body.
- A missing or extra top-level key is refused, as today.
- **Records 2 is replaced by the field list below.** Besides adding `fmt`, it makes `account` nullable for records that belong to no account and states `kind` and `body` explicitly. Its generation rules stand:
  - a generation starts at the launch (`seq` 1, `prev` 64 zero hex, a new random 32-hex `gen`; a launch on a non-empty journal is refused) or at a `region_loss_recovery` (a new random 32-hex `gen` that differs from every earlier generation of the journal, `seq` one past its parent's, `prev` the parent's hash);
  - under format 1, no other record starts one;
  - sequence numbers are gapless and continue across generations;
  - transaction and batch ids are positions.

  Spelled out, every record has a journal position (`gen`, 32 lower-case hex; `seq`, an integer from 1 to 2^53 − 1), a UTC timestamp (`time`, exactly `YYYY-MM-DDThh:mm:ss.ffffffZ`), the account's pseudonymous id (`account`, 32 lower-case hex, or `null` for a record that belongs to no account), the SHA-256 of the previous record (`prev`, 64 lower-case hex), its kind (`kind`), its body (`body`) and its record format (`fmt`). A batch id is the position of the `seal` record that sealed the batch; a transaction id is a fill record's own position (RTS 2025/416 Annex Table 2 field 8 is the record's `time`). A position is the 16-byte generation then a big-endian 64-bit sequence number: `C` encodes the batch id as those 24 bytes and an order id as 16 bytes with the upper 64 bits zero; transaction ids are not in `C`. Canonical JSON is as today: object keys sorted by code point, no white space, integers only up to 2^53 − 1, and amounts that can pass 2^53 written as decimal strings of digits with no leading zero.

## 2. Changing the format later

- **A format change is any of these:**
  - adding, removing or renaming a field in the envelope or in any kind, a nested field and an array element's field included;
  - a new or removed kind;
  - a change to a field's JSON type, unit, meaning or allowed values;
  - a new or changed cross-field rule or replay check;
  - a new rule version or a change to the engine configuration, which also needs a new snapshot encoding. Rule version 3 (2026-12-31) is brought by record format 3 and its encoding 6, not by a format-1 or format-2 record: see record format 2, section 9; Encoding 3 is format 1's: it pins `record_format` 1 and `rule_version` 1, so a new record format or rule version needs a new encoding;
  - a set-aside field taking a value;
  - a change to canonical JSON, to the record hash, to the commitment `C`'s tag, field order or encoding, to the id grammar, or to a fixed order such as Records 4's;
  - any change to the envelope;
  - any asset, book or term other than format 1's.
- **The snapshot encoding** is named by the `snapshot` record's `format` field. A snapshot object is not a record. Under format 1 the field is 1, 2 or 3, and the record parser refuses any other value, 0 and 4 included. A writer rebuilds and checks a snapshot record only for encoding 3. A `snapshot` record of any encoding must cover the record just before it, or replay refuses it. One of encoding 1 or 2 is accepted but neither decoded nor used, and is reported (section 8). Any change to the snapshot object's fields, types, units, meaning, order or byte encoding is a new encoding. The one exception: an encoding may be widened in place to allow a new value of an existing field when no journal that could hold the value is retained anywhere, and no existing journal can reach it. The spec that does so names the journals that could hold it, and states how the rollout's inventory shows none is retained and refuses a host that holds one (plan 1zzc section 8 is the first). A new encoding widens this field's allowed values, so it is a record format change, and readers learn it first.
- **A book's tick is the unit of its prices.** In format 1 the only tick is spec 1's, 0.01 USDT, so `price`, `reference` and `curves` are in ticks of 0.01 USDT. Format 1 has no way to change a term, because a term change needs the operator event kind of a later format.
- **Where a format can change:** every record's `fmt` equals the `fmt` of its generation's first record. A recovery, and later a move, keeps its parent's format; one with a different `fmt` is refused. After launch, the only place a format may change is a planned-upgrade record that starts a new generation. That kind does not exist in format 1. The spec that brings format 2 defines it, and amends Records 2, 3 and 6, rule 11's `C`, the chain walk, the replay and the database to match; its tests show a format-1 journal upgrading to format 2 and an old reader refusing the new format by name. Format 1 is the only format here.
- **Old records:** a writer keeps the schema, decoder, validators and state-transition rules of every format it reads, each pinned by its vectors. It decodes, validates and applies each record under its own `fmt` and the rule version in force for its generation: the `launch`'s, or the planned-upgrade record's that started it; a recovery keeps its parent's, and a `seal` and `book_listed` must name that version, while no other record carries one; and re-encodes it byte for byte under that format; a record that does not re-encode is refused. The spec that brings format 2 tests a mixed journal: format-1 records, the planned upgrade, and format-2 records.
- **Readers first** (`platform.md`, direction item 3, quoted in full): "A new format goes out readers first. The list of required readers of each journal is kept in git. Each reader reports to `fbx-control` its id, its build, the formats it reads and its journals. A writer writes a new format only when every required reader has reported that format within the last hour. If `fbx-control` cannot be reached, it does not write it. After `fbx-control` is rebuilt, readers report again before any new format is written." Being deployed is not enough. A format with no required reader outside `fbx-exchange` needs no gate, and format 1 and the format that brings the operator event kind (format 2) are such formats. The spec that brings the first gated format tests that a writer refuses until every required reader has reported, when `fbx-control` cannot be reached, and after `fbx-control` is rebuilt until the readers report again.
- **Pilot-rules replay checks added in place** under plan 1zzc section 8's condition (no pilot-rules journal retained, gate G5 closed) are listed in that section. Plan 1zs section 2.5, the signed shape of a Bitcoin preparation (issue #503), is one.

## 3. Ids and the asset list

**Ids are ASCII only.** Book ids and asset ids are separate namespaces, and a book is named only by a `book` field. `client_id` is an integer from 0 to 2^53 − 1, unique per account and book.
- A book id matches `^[A-Z0-9]+(-[A-Z0-9]+)*$`, 1 to 40 characters.
- An asset id matches the same pattern, 1 to 24 characters.
- Each is unique within a venue, across every journal of that venue. Each asset has the same scale in every journal. The control plane keeps that true across journals; within one journal, replay checks it.

**The asset list.** `launch` holds `rule_version` and `assets`, an array of `{"asset": id, "scale": integer}`:
- an amount of an asset is an integer count of 10^-scale of one unit;
- in format 1 the list is exactly `[{"asset":"BTC","scale":8},{"asset":"USDT","scale":6}]`, so BTC counts in satoshis and USDT in micro-USDT. Spec 1 counted BTC balances in lots; spec 3 (approved 2026-11-08) moves them to satoshis, and format 1 carries that from its first record, so no journal ever holds BTC in lots;
- any other list, and any record naming another asset, is refused.

## 4. Every kind format 1 supports

Format 1 records the market and the money: what the writer journals at milestone 2, with books and assets named. It has no kinds for these, and the first lasting journal cannot record them until their owners land:
- the kinds of spec 1's later milestones: `segment_confirmed`, `trade_report_late`, `checkpoint` and the incident record. Each comes with its milestone as a later format, under section 2, before the feature it serves goes live;
- operator events and config changes other than `clock_sample`, which format 1 has (listing after launch, delisting, term and fee changes, moves, an operator's cancel, the halt): the control events spec, in format 2 (`platform.md`);
- login, logout, failed logins, sessions, second factors, API keys and identity changes (spec 1 Records 1, Records 6's identity events): the identity spec (spec 2), with its own record kinds and format. Until then the API key store keeps keys, no account event other than `account_opened` is journaled, and Records 6's rebuild of the identity store from the journal and its drill move to spec 2. Certification under format 1 holds test accounts only, so no real person's identity depends on the journal before spec 2 lands; spec 2 lands before production.

A record about one book names it in `book`. A record about one asset names it in `asset`, except a fill's fee and a `fee_released`, which are in the book's `settlement` asset; a book's terms name theirs in `base`, `quote` and `settlement`. In the Book column, "yes" means the body has `book` as a book id, and "yes or `null`" means `book` is always there and may be `null`.

**Grammars the table uses:**
- **Times:** every time, `scheduled` included, is `YYYY-MM-DDThh:mm:ss.ffffffZ`, as `time` in section 1.
- **Hex:** "32 hex" and "64 hex" mean lower-case hex of that length.
- **Segment keys:** `<32 hex>/<first sequence number as exactly 20 decimal digits, zero-padded>`, with a value from 1 to 2^53 − 1, as Records 3 names segments.
- **Integers:**
  - positions are from 1 to 2^53 − 1: `order`, `queued_at` when not `null`, `batch_seq`, `covers_seq` and `parent_seq`;
  - `rotation.number` is the batch's sequence number, from 1 to 2^53 − 1. Its generation is the batch's, which the outcome record before it names in `batch_gen`; the pair is the batch's position;
  - prices are from 0 to 2^53 − 1 ticks: `price` (also in `outcome` when not `null`), `reference` when not `null`, and each curve point's price. An `order_accepted`'s `reference` is never `null`. An `order_rejected` and a modify's `request_refused` carry the reference in force when the request was handled, whatever the reason, and `null` only when none existed (a `no_reference` rejection always has `null`). A cancel's `request_refused` has `reference` `null`;
  - counts and amounts are from 0 to 2^53 − 1: `client_id`, `lots`, `expected`, `fee`, `error_ns` and `clock_error_ns`; `released` is from 1 to 2^53 − 1;
  - a sequence number is a position's `seq`; with its record's `gen` it is that position. `queued_at` is the sequence number of the record that queued the request (`request_queued`, or the `cancel_all` for a cancel it queued), `null` for a request taken at once. An order id is the sequence number of the record that accepted the order. With that record's `gen` it is the order's acceptance position (Records 4). Sequence numbers continue across generations, so the id is unique on the active chain. `C` encodes it as 16 bytes, big-endian, with the upper 64 bits zero, as today;
  - `day` is the UTC day: whole days since 1970-01-01T00:00:00Z of the claim's time, from 0 to 2^32 − 1;
  - `rule_version` is 1 in format 1, and `format` is 1, 2 or 3 (section 2);
  - `clock_error_ns` is from 0 to 2^53 − 1;
  - `offset_ns` is from −(2^53 − 1) to 2^53 − 1.
- **Arrays** are in a fixed order, part of the line:
  - `curves` by price, rising;
  - `orphaned` by segment key;
  - `cancelled` and `queued` by order id, rising;
  - `assets` and `credits` by asset id.
- **Decimal strings:** decimal digits for amounts that can pass 2^53: zero is `"0"` and no other value has a leading zero. `available`, `reserved`, `amount`, `volume` and each curve point's D and S are non-negative decimal strings, at most 2^64 − 1.
- **The `request` field:** in `request_queued` and `request_refused` it is the string `cancel`, or the string `modify`, with `expected`, `lots` and `price` as sibling integer fields only for `modify`.

| Kind | `account` | Body fields (JSON type) | Book |
| --- | --- | --- | --- |
| `launch` | `null` | `assets` (array, section 3), `rule_version` (integer) | no |
| `book_listed` (new) | `null` | section 5 | yes, the book it lists |
| `clock_sample` | `null` | `error_ns` (integer), `offset_ns` (integer) | no |
| `seal` | `null` | `book`, `commitment` (64 hex), `reference` (integer ticks or `null`), `rule_version` (integer), `scheduled` (time string) | yes |
| `seal_skipped` | `null` | `book`, `reason` (`clock`, `records`, `outcome`, `late` or `restart`), `scheduled` (time string) | yes |
| `region_loss_recovery` | `null` | `orphaned` (array of segment keys), `parent_gen` (32 hex), `parent_hash` (64 hex), `parent_seq` (integer) | no |
| `account_opened` | the account | empty object | no |
| `faucet_credit` | the account | `credits` (array, section 6), `day` (integer) | no |
| `balance` | the account | `asset`, `available` (decimal string), `book` (book id or `null`, section 6), `reserved` (decimal string) | yes or `null` |
| `order_accepted` | the account | `book`, `client_id`, `lots`, `price` (integers), `reference` (integer or `null`), `side` (`buy` or `sell`), `tif` (`gtc` or `ioc`) | yes |
| `order_rejected` | the account | as `order_accepted`, plus `reason` (a reject name, below) | yes |
| `order_cancelled` | the account | `book`, `order` (integer), `queued_at` (integer or `null`) | yes |
| `order_modified` | the account | `book`, `lots`, `order` (integers), `queued_at` (integer or `null`) | yes |
| `order_replaced` | the account | `book`, `lots`, `order`, `price` (integers), `queued_at` (integer or `null`), `reference` (integer or `null`); the new order keeps the old order's `client_id`, `side` and `tif`, found by following `order` through any earlier `order_replaced` records to the first `order_accepted` | yes |
| `order_expired` | the account | `book`, `order` (integer) | yes |
| `cancel_all` | the account | `cancelled`, `queued` (arrays of order ids) | no: account-wide (rule 5) |
| `request_queued` | the account | `book`, `order` (integer), `request` (`cancel`, or `modify` with `expected`, `lots`, `price` integers) | yes |
| `request_refused` | the account | as `request_queued`, plus `queued_at` (integer or `null`), `reason` (a reject name), `reference` (integer or `null`) | yes |
| `outcome` | `null` | `batch_gen` (32 hex), `batch_seq` (integer), `book`, `clock_error_ns` (integer, below), `curves` (array of `[price in ticks, D lots as a decimal string, S lots as a decimal string]`), `price` (integer or `null`), `reason` (`collar`, `no_reference` or `null`), `result` (`clear`, `no_trade` or `hold`), `volume` (decimal string or `null`) | yes |
| `fill` | the account | `book`, `fee` (integer micro-USDT), `lots`, `order`, `price` (integers) | yes |
| `fee_released` (new) | the account | `book`, `order` (integer), `released` (integer micro-USDT) | yes |
| `rotation` | the account | `number` (integer) | no: per account (rule 11) |
| `snapshot` | `null` | `covers_gen` (32 hex), `covers_seq` (integer), `digest` (64 hex), `format` (integer, the snapshot encoding) | no |

- **The outcome's clock error (Records 7):** `clock_error_ns` is the error estimate of the clock reading used to stamp the outcome's `time`, clamped to 2^53 − 1. A clock that is not synchronised, or whose last read failed or went stale, has no bound: 2^53 − 1. A synchronised clock whose error is above 1 ms reports that error, for example 2,000,000. A value above 1,000,000 marks the outcome's time as uncertain, as rule 13 reports it. A batch whose outcome is written when the writer starts again takes the reading the start used. The service passes that reading's error to the writer with the outcome's time.
- **The outcome's fields agree:**
  - `clear` has a `price` and a `volume` of at least `"1"`, and `reason` `null`;
  - `no_trade` has `price`, `volume` and `reason` all `null`;
  - `hold` has `reason` `collar` or `no_reference`, `price` and `volume` `null`, and `curves` `[]`;
  - `clear` and `no_trade` carry one curve point per limit price in the sealed batch; a `no_trade` carries `curves: []` when no order was sealed, and only then.
- **Reject names, by record:**
  - `order_rejected` (a place): `zero_size`, `too_large`, `no_reference`, `collar`, `self_trade`, `too_many_open`, `unknown_account`, `funds` or `outcome_pending`;
  - `request_refused` with `request: cancel`: `unknown_order`, `already_filled`, `already_cancelled`, `already_expired` or `outcome_pending`;
  - `request_refused` with `request: modify`: the cancel names, `changed_by_fill`, and the place names a modify can meet: `zero_size`, `too_large`, `no_reference`, `collar`, `self_trade` and `funds`.
  - `account_exists` and `faucet_used` are answers that write no record, so no format-1 record carries them.
- **Units:** prices are integer ticks of 0.01 USDT and sizes integer lots, as in Units and limits.
- **Fee releases (spec 1 Records 4):** only an outcome writes `fee_released`. Each sealed order whose fee reserve is given back without being charged gets one, naming the order's book and the `released` micro-USDT, from 1 to 2^53 − 1, in the book's settlement asset (USDT). A release of 0 writes no record. The engine reports each release by order id, so the writer writes the records from the engine's own result. An immediate cancel's fee release is not a record: it is part of the cancel's balance block, as rule 7 describes.
- **Book checks on replay:**
- a `rotation`'s account is a tie winner of the clear and in the sealed batch, and its `number` is the outcome's `batch_seq`;
- `order_modified` leaves the price unchanged and only cuts the size; a modify that changes the price or raises the size is written as `order_replaced`, with the old order in `order` and the new id as the record's own sequence number;
- an `outcome`'s `batch_gen` and `batch_seq` are the position of the `seal` that sealed its batch, and its `book` is that seal's;
- a `fee_released`'s `book` is the book of the `order` it names; it carries no `asset`: like a fill's `fee`, it is in the book's `settlement` asset;
- a queued request's `queued_at` names the record that queued it. When that record is a `cancel_all`, the account matches and the order is in its `queued` array, and the cancel's book is the order's book; otherwise it is a `request_queued`, and the account, order and book match;
  - every record whose `book` is not `null` names a listed book, except the first `book_listed`, which names the book it lists. Only a `balance` record's `book` may be `null`. Every other record naming that book comes after it;
  - `order_accepted` names the book the order was placed in; its order id is its own sequence number (Records 4);
  - `order_rejected` names the book the rejected request was for;
  - `order_cancelled`, `order_modified`, `order_replaced` and `order_expired` name the book of the order they name. In `order_replaced`, `order` is the old order, and the new order's id is the record's own sequence number;
  - `request_queued` and `request_refused` name the target order's book, or, for an `unknown_order` refusal, the book the request was for;
  - in format 1 every one of these is `BTC-USDT`;
  - a `fill` or `outcome` record's book is its batch's;
  - a `balance` record's book is set by the record in its transaction that caused it (section 6);
  - a seal's `C` is computed again from the book the record names.

## 5. `book_listed`

**The launch transaction** is exactly two records: `launch`, then one `book_listed`. The writer appends both in one database transaction when it starts on an empty journal, so a failure writes neither. A replay reads `launch` and then expects `book_listed` as the next record. `book_listed` is not a request: replay checks its terms and changes no engine state. A `book_listed` anywhere else is refused.

Under format 1 every field has exactly the value below, and any other value is refused:

| Field | JSON type | Value | Meaning |
| --- | --- | --- | --- |
| `book` | string | `"BTC-USDT"` | the book id |
| `product` | string | `"spot"` | |
| `base` | string | `"BTC"` | |
| `quote` | string | `"USDT"` | |
| `settlement` | string | `"USDT"` | the asset trades settle in; for spot, the quote |
| `tick` | integer | `10000` | the price step: one price unit in quote smallest units (micro-USDT) per whole base unit, 0.01 USDT. Sections 2 and 4 call this unit a tick |
| `lot` | integer | `10000` | the size step, in base smallest units per lot: 1 lot of 0.0001 BTC is 10,000 satoshis |
| `max_lots` | integer | `10000000` | the largest order, in lots: 1,000 BTC |
| `rule_version` | integer | `1` | equal to the launch's, which is 1 |
| `expiry`, `strike`, `option_type`, `exercise_style`, `settlement_style`, `instrument_id` | `null` | `null` | set aside for later formats |

Price × size settles exactly: a price of p ticks and a size of n lots cost p × n × tick × lot / 10^base_scale micro-USDT, where base_scale is the base asset's scale in `launch` (8 for BTC): p × n × 10,000 × 10,000 / 10^8, which is p × n micro-USDT, as spec 1 says. A later format that allows other terms must require 10^base_scale to divide tick × lot.

- The book's precision is its `tick` and `lot`, and it has no other precision field. An asset's precision is its `scale` in `launch`, which the Platform proposal's asset catalogue calls precision.
- The venue's market identifier code is a venue property, not a book term. It goes in the venue's config with the licence.
- **Records 1 gains, as launch config (not an operator event):** the book listing in the launch transaction. It carries no proposer or approver. Listing a book later is an operator event, with both, in a later format.

## 6. Balances and the faucet

**`balance.book`** is always present:
- It is the book of the record in the same transaction that caused the block: after `order_accepted`, `order_cancelled`, `order_modified`, `order_replaced`, `order_expired`, `fill` or `fee_released`, that record's book.
- It is `null` after `cancel_all` (its immediate cancellations) and after `faucet_credit`. That `null` is format 1's: a multi-book format keys such a block by book. A cancellation that `cancel_all` queues for the outcome is written then as `order_cancelled`, and its block carries that record's book.

**Records 4's order.** The outcome transaction keeps spec 1's order: the outcome, then its fills by order id, then rotations by account id ascending, then IOC expiries and fee releases together by order id (an order's expiry before its release), then one balance block, then the queued requests, each that changes a balance followed by its own block. Every other request that changes a balance writes its record and then its block; a request that changes none writes no block. Only the order within a block changes: by account id ascending, then by `book` with `null` first and then book ids ascending, then by asset id ascending. With the assets `BTC` and `USDT`, spec 1's "USDT before BTC" becomes "BTC before USDT". Only the order of records within a block changes, never an amount.

**The fee account** gets no balance records, as today. Its balance is the sum of the `fee` fields of the fills.

**`faucet_credit.credits`** is an array, sorted by asset id, of `{"asset": id, "amount": decimal string}`, in the asset's units. Spec 1's daily credit is 0.1 BTC and 10,000 USDT: `[{"asset":"BTC","amount":"10000000"},{"asset":"USDT","amount":"10000000000"}]`. These are the same amounts as today's `btc_lots: 1000` (1,000 lots of 10,000 satoshis) and `usdt_micros: 10000000000`.
- The writer and the replay refuse any other amounts, an unknown asset, an asset twice and an empty array.
- One claim per account per `day`, as today.

## 7. The commitment `C` (rule 11)

- The tag becomes `fbx-seal-v3`.
- The book id follows the tag as 40 bytes of ASCII, padded with zero bytes. Every other field keeps its order. Both encoders refuse an id outside section 3's grammar before encoding, so no two ids pad to the same bytes (a NUL is ASCII).
- The rule version stays, because no market rule changes.
- The five published vectors are written again by hand. `check/seal_commitment.py` and the Rust journal must both match them.

## 8. The snapshot (Records 6)

The snapshot encoding goes from 2 to 3. It is named `format` both in the snapshot object and in the `snapshot` record, as today.

**Encoding 3's rules.** It is CBOR (RFC 8949) with definite lengths. Every map is written in the field order given here, not CBOR's sorted order. An integer is CBOR's unsigned or negative integer in its shortest form. A time is an unsigned integer of microseconds since 1970. A generation is a 16-byte string, a hash a 32-byte string, and an account id a 16-byte string. A position is a map `gen`, `seq`. An enum defined in section 4 is the text of its name there; the schema names every other enum, and a check confirms every engine enum value has a name. A map keyed by an id is an array of `[key, value]` pairs, sorted by key. Reordering, adding or removing a field is a new encoding.

**Encoding 3's top two levels**, in this order:

| Field | CBOR value |
| --- | --- |
| `format` | 3 |
| `position`, `hash` | the record it covers |
| `rule_version` | 1 |
| `record_format` | 1 |
| `assets` | as in `launch`: an array of maps `asset`, `scale` |
| `terms` | `book_listed`'s fields from `product` to `rule_version` and the set-aside ones, in section 5's order, without `book` |
| `book` | a map, below |

The `book` map, in this order:

| Field | CBOR value |
| --- | --- |
| `engine` | the engine (its configuration, the fee, collar and open-order limit, is not stored: it is rebuilt from `rule_version` 1, and the round trip checks it): each account's funds (BTC in satoshis, USDT in micro-USDT, each asset in its smallest unit at the `assets` scale), faucet day and client order id answers (rejections included); the open orders with their priority, batch, reserve (a sell's in satoshis, a buy's in micro-USDT) and fee reserve; the filled, cancelled and expired orders; every account's rotation number; the accounts opened this batch; the sealed batch with its frozen reference and orders; the queued requests; the fee account |
| `batches` | the seal position of each batch id the book has sealed, by batch id; every open order's batch is in it |
| `sealed` | the sealed batch's position, or `null` |
| `reference` | the frozen reference in ticks, or `null` |
| `placed` | the position of each client order id's first answer (the engine's answers hold the answers themselves; the round trip checks the two agree), by account, then client id. Format 1 has one book, so the key names none; the multi-book spec brings a new encoding keyed by account, book and client id |
| `last_clear` | `[price in ticks, time]`, or `null` |
| `last_scheduled` | a time, or `null` |
| `recovered_at` | a time, or `null` |
| `launched_at` | the launch time, or `null` |

**The full schema** of the `engine` map, field by field, and one fixed writer state are spec files. Writing them and having them reviewed was this amendment's first Done-when step, a gate before any code (fbx-exchange #31): `check/snapshot_encoding_3.md` and `check/snapshot_encoding_3_state.json`. The schema names every field, its CBOR type and order, how a map keyed by a pair (such as `placed`, by account then client id) is an array of `[key, key, value]` sorted by both keys, and the text name of every enum value (an order's state, a reserve, an answer). `check/snapshot_encoding_3.py` is a second encoder, written in Python from those two files only: it imports and runs nothing from the Rust code. It writes the bytes of the fixed state to `check/snapshot_encoding_3.hex` with their SHA-256. The Rust encoder must make exactly those bytes from the same state file, and the Rust decoder must read them back to that state.

A restore tries the journal-named snapshots newest first and uses the first that passes. It checks, as today, that the object exists, that its digest is the one named, that it decodes, that its `format` equals the record's `format`, that its rule version equals the one in force at the snapshot's position, that the object's `position` equals the record's `covers`, both its `covers_gen` and its `covers_seq`, and its `hash` equals the hash of the record at that position, and that the record covers the record just before it. The journal database holds the active chain: the old generation up to the recovery point, the recovery record, and the new generation after it. It never holds the old generation's orphaned records after the recovery point, because a recovery record must follow the database's tail (Records 3). "On the journal" therefore means on the active chain, and a snapshot covering an orphaned record cannot pass. For an object whose own `format` is 3 it also checks, and an object of encoding 1 or 2 is passed over before these checks, that `sealed` is null exactly when the engine has no sealed batch, and while one is sealed that `sealed` is its position and `reference` its frozen reference (after an outcome the book keeps its last frozen reference, so `reference` may be set with no sealed batch), that each open order's batch has a `batches` entry, that `placed` equals the engine's answers, and that `record_format` equals the record format of the journal at the snapshot's position, and that `assets` and the book's terms equal the journal's `launch` and `book_listed`. A snapshot failing any check is passed over and reported. Encodings 1 and 2 are passed over too, as today, and the writer uses an older snapshot or replays from the launch. An object whose own `format` differs from its record's `format` is passed over. Replay rebuilds and checks only encoding-3 snapshot records. It accepts one of encoding 1 or 2 only when its `covers` is the record before it, and does not decode or use it, as section 2 says.

## 9. The database and the Python checks

- **A migration** adds `fmt` to `fbx_append`'s exact key set. It refuses a line whose `fmt` is missing or not the integer 1, and adds `book_listed` and `fee_released` to `record_kind`. It also adds the envelope checks the database lacks today: `account` is `null` or matches `^[0-9a-f]{32}$`, and `seq` is an integral JSON number from 1 to 2^53 − 1 (so 1.5, `true` and a string are refused). It adds a stored `kind` column, set by `fbx_append`, with an index, so the snapshot lookup reads the index rather than casting every line. The database keeps its chain checks: continuity, the first record a launch, a recovery's parent. Rust checks the bodies and their order: the database does not refuse a launch transaction without `book_listed`, and replay does, as it refuses any journal it would not write.
- **`check/journal_lines.py`** is a spec oracle written from this text and spec 1's Records 2: the envelope grammar in section 1, the kinds in section 4, and the values in sections 3, 5 and 6. It validates every field of the hand-written vectors in `crates/fbx-journal/tests/record_lines.json`, which are rewritten under format 1 with a `book_listed` vector. It refuses a missing, extra or wrongly typed field in every kind.
- **`check/seal_commitment.py`** checks the `fbx-seal-v3` vectors.
- The Python checks are spec oracles, not tests of the code. They check the vectors against this text, so they pass once vectors and text agree. The tests that must fail before the code are the Rust tests that check the Rust journal against those same vectors.

## 10. Left to later specs

- More assets and books, listing after launch, delisting, products other than spot, term changes, fee changes and moving a book. Each is an operator event in a later format. The spec that brings format 2 must bring the operator event kind, not only the planned-upgrade kind.
- A contract `multiplier`, for the product formats that need one.
- The asset identity beyond id and scale: a display symbol, the chain and the issuer.
- **The RTS 2025/416 export (Records 9).** This amendment amends spec 1's Done-when item 4 and Records 9 to name their owner: the Records export spec, `specs/records-export.md` (not spec 2, the identity spec), due before spec 1 is complete. That spec does not exist yet, and spec 1 is not complete until it is approved and its Done-when passes. Its Done-when carries every Records 9 requirement: the field file `records/rts-2025-416-fields.csv`; a sample export `records/rts-2025-416-sample.csv` made from a test journal; any time range exported as JSON lines; one day exported in under an hour; and `python3 check/rts_export.py`, which prints one `PASS` per field, fails if any Annex field number is missing from the field file or a supplied field is empty in the sample, and exits 0 only when all pass. The field file marks every field the venue does not export "not applicable" with its reason. This amendment only fixes where the export reads each field:
  - the instrument from `book_listed.book`, until there is an `instrument_id`; its asset and price currency from `book_listed.base` and `quote`;
  - the venue code from the venue's config;
  - the order: its id (above), its `client_id`, `side`, `price`, `lots`, `tif`, its time and its record kind; a rejection's `reason`, with the rejection's own position as its order identity, since a rejected order has no id; for `order_modified` the same id, its `price` from the order and its `lots` from the record; for `order_replaced` the old id in `order`, the new id in its own sequence number, and `client_id`, `side` and `tif` from the old order through the replacement chain;
  - a transaction: one row per buy fill and none per sell fill; its id is the buy fill record's own position (rule 13); its order id is the fill's `order`; the buyer is the buy fill's account and the seller the venue; its execution time is the outcome's `time`, and its publication time the `time` of the `segment_confirmed` record that makes it public; price and quantity convert from ticks and lots by the book's `tick`, `lot` and the assets' scales; the fee is in the book's `settlement` asset. Because the publication time needs `segment_confirmed`, the Records export spec lands with that milestone's format, and spec 1 is complete only after both; the export test supplies the publication time from a `segment_confirmed` record, and "not applicable" is never the answer for that field;
  - the client: "not applicable until spec 2", which maps the account's pseudonymous id to the client and lands before production;
  - a cancellation from its record kind: a user's cancel is `order_cancelled` with its account, cancel-all is one row per order it names, from its `cancelled` array at once and from each queued `order_cancelled` at the outcome, and IOC expiry is `order_expired`. A cancellation row's time is its record's `time`: the `cancel_all`'s for an immediate cancellation, the queued `order_cancelled`'s for a queued one. Each cancellation row follows the order's acceptance and replacement chain and takes its fields from the latest `order_modified` or `order_replaced`. A `request_refused` is "not applicable" with its reason (no order changed). Format 1 has no operator cancel, so that field is "not applicable until operator events".

  Balances are not order records and are not exported. Any field marked "not applicable" carries its reason, as Records 9 requires. MiCA's ISO 20022 records are spec 5's.

## Done when

The work comes in steps, each with its tests committed before its code:
0. **The gate.** `check/snapshot_encoding_3.md`, `check/snapshot_encoding_3_state.json` and `check/snapshot_encoding_3.py` are written from section 8 and reviewed, and `python3 check/snapshot_encoding_3.py` writes `check/snapshot_encoding_3.hex`. No code lands before. The engine change is in scope too: `release_fee` returns the amount released (an underflow is an error, not ignored), and `apply_outcome` gives the releases by order id, tested for the exact amount.

The `fmt` change lands first: its tests fail on the tree before this amendment because they read `fmt`. Each body check then lands with a test that fails on the tree that reads `fmt` but lacks that check. The artifacts are:
- `crates/fbx-journal/tests/record_lines.json`, the record vectors;
- `crates/fbx-journal/tests/seal_commitment.json`, the `C` vectors;
- `check/snapshot_encoding_3.md`, `check/snapshot_encoding_3_state.json`, `check/snapshot_encoding_3.py` and `check/snapshot_encoding_3.hex`, the encoding-3 schema, state, second encoder and vector;
- the test journals and snapshot objects, each in its own database `fbx_test_<16 hex>` and bucket `fbx-test-<16 hex>`.

They run with `env=$(check/test_env.sh) && eval "$env"`, then `cargo test --locked -p fbx-core -p fbx-journal -p fbx-server -p fbx-io -p fbx-api`, expecting exit 0. The spec oracles run with `python3 check/journal_lines.py`, `python3 check/seal_commitment.py` and `python3 check/snapshot_encoding_3.py` (which reads only `check/`), expecting every line `PASS` and exit 0.

1. **Lines.** Rust writes each kind's line exactly as its hand-written vector. Python and Rust each refuse a missing, extra or wrongly typed field, in every kind.
2. **The envelope and the grammars.**
   - Rust and the database refuse:
     - a line whose `fmt` is missing, 0, negative, 1.0, 1.5, a string or 2, or that has an extra top-level key;
     - a `gen` of 31 characters or in upper case;
     - a `prev` of 63 or 65 characters;
     - an `account` of 31 or 33 characters;
     - a line of a kind the database does not know, refused, while `book_listed` and `fee_released` lines are taken (and refused on the tree before the migration);
     - a `seq` of 1.5, `true` or a string;
     - a `time` without microseconds;
     - a `seq` of 0 or 2^53;
     - an unknown `kind`.
   - Rust refuses a wrong `side`, `tif`, `result`, outcome `reason`, skip `reason` or reject name, and integers out of range:
     - for counts and amounts (`client_id`, `lots`, `price`, `expected`, `fee`, `error_ns`, `clock_error_ns`): −1 and 2^53 refused, 0 and 2^53 − 1 taken;
     - for positions (`order`, `queued_at` when not `null`, `batch_seq`, `covers_seq`, `parent_seq`, `rotation.number`): 0 and 2^53 refused, 1 and 2^53 − 1 taken, one test per field;
     - for prices (`price`, `reference`, a curve point's price): −1 and 2^53 refused, 0 and 2^53 − 1 taken;
     - `offset_ns` at ±(2^53 − 1) taken and ±2^53 refused; `day` at 0 and 2^32 − 1 taken and 2^32 refused;
     - a decimal string with a leading zero, a sign, a fraction or a value of 2^64 refused, and `"0"` taken, in each decimal field;
     - `commitment`, `digest` and `parent_hash` of 63 or 65 hex, and `batch_gen`, `covers_gen` and `parent_gen` of 31 or 33 hex, refused; each of these, `prev` and `account` with one upper-case or one non-hex character, refused;
     - a `scheduled` time without microseconds, and a sequence gap, refused.
   - The database takes a `book_listed` line.
3. **Launch and listing.**
   - A writer on an empty journal writes `launch` and `book_listed` in one transaction, and a failure writes neither.
   - The journal replays from them.
   - Replay refuses:
     - a `book_listed` anywhere but right after `launch`, or a second one;
     - a missing `book_listed`;
     - each field of section 5 with any other value or JSON type, each set-aside field with a value, and a `multiplier` field;
     - an asset list other than format 1's.
   - The id grammar refuses empty, `-`, lower case, too long, non-ASCII, and a leading, trailing or double hyphen.
   - A launch `gen` of 32 zeros, a recovery `gen` equal to an earlier generation's, and a launch on a non-empty journal are refused.
   - A segment key with 19 or 21 digits, upper-case hex, or a value of 0 or 2^53 is refused.
   - A generation start other than a launch or a recovery is refused, and so is a recovery whose `seq`, `prev` or `gen` breaks its parent.
   - A launch or a seal with a rule version other than 1 is refused.
   - `launch` and `book_listed` lines carry `fmt` 1, and either with another `fmt` is refused.
   - Records naming the book before its listing are refused, and the launch listing itself is accepted.
4. **Book, asset and order.**
   - Replay refuses a record naming an unlisted book, a `seal_skipped` among them; an order, `request_queued` or `request_refused` record in a book other than its order's; a fill or outcome in a book other than its batch's; a balance record whose book is not its cause's; and a `null` book on any kind but `balance`.
   - A journal with a faucet credit and a cancel-all replays, and both balance records have `book: null`. A balance's `book` is the book for a reserve, a release and a fill, and a non-null balance book naming an unlisted book is refused.
   - `order_accepted`'s order id is its own sequence number, and an order accepted in a second generation keeps that rule; `C` encodes such an id as 16 bytes with the upper 64 zero.
   - The outcome's `clock_error_ns`, through `fbx-api`'s service: a trusted reading of at most 1 ms carries that bound; a synchronised reading with a 2 ms error carries 2,000,000; an unsynchronised one carries 2^53 − 1; one written when the writer starts again carries the start's reading.
   - An outcome is refused when its fields disagree: `clear` without a price or a volume, with a volume of `"0"`, with a reason, or with no curve point; `no_trade` with a price, volume or reason, or with no curve point while an order was sealed; `hold` without a reason, with a price, with a volume, or with any curve point. An empty batch's `no_trade` with `curves: []` is taken.
   - An outcome whose `batch_gen`, `batch_seq` or `book` is not its seal's is refused; a `fee_released` naming another book than its order's is refused; a queued request whose `queued_at` names a record of another account, order or book is refused; a cancel whose `queued_at` names a `cancel_all` that does not list its order is refused; several cancels queued by one `cancel_all`, and a queued request across a generation change, replay.
   - `order_accepted` with `reference` `null`, a `no_reference` with a reference, and a cancel's `request_refused` with a reference are refused. After a clear, a zero-size, too-large, unknown-account and `outcome_pending` place, a `collar` and a `funds` rejection, and a queued modify refused `changed_by_fill`, each carry the reference in force; before any clear or quote they carry `null`.
   - A rotation for an account that did not win the tie, or with a `number` other than the outcome's `batch_seq`, is refused. A same-price size cut writes `order_modified`; a price change writes `order_replaced`.
   - A `fee_released` vector is in `record_lines.json`; the record has no `asset`, and the balance record the release changes names `USDT`.
   - `order_replaced`'s new order keeps the old `client_id`, `side` and `tif`: a repeat of that id gives the replaced order's answer, and a replacement of a replacement finds them through the chain.
   - A rejected place, a queued cancel, and a queued modify refused at the outcome each write no balance block; a `cancel_all` with immediate cancellations writes one `book: null` block.
   - A restore passes over a sealed snapshot whose two copies of the sealed batch, the frozen reference or an order's batch differ, and reports it, and uses a snapshot taken after an outcome whose `reference` is the last frozen one while no batch is sealed; an encoding-2 object is reported as encoding 2, not as a missing `record_format`.
   - A `clock_sample` vector is in `record_lines.json`, and a format-1 journal writes and replays one.
   - `day` 0 and 2^32 − 1 are taken, 2^32 refused, and a claim at 23:59:59.999999Z and one at 00:00:00Z the next day are two days.
   - Each reject name outside its record's list is refused: `order_rejected` with `unknown_order`, `already_filled`, `already_cancelled`, `already_expired` or `changed_by_fill`; a cancel's `request_refused` with a place name or `changed_by_fill`; a modify's `request_refused` with `too_many_open` or `unknown_account`; any record with `account_exists` or `faucet_used`.
   - An unfilled sealed GTC buy's fee reserve released at the outcome writes one `fee_released` with its order, book and `released`, and the outcome's only balance change is that release; a release of 0 writes none; `released` 0, 2^53 or a string is refused, and 1 and 2^53 − 1 taken; a `fee_released` naming another book than its order's is refused; an immediate cancel writes no `fee_released`.
   - A fill has no `asset` field and a balance has one (the Platform proposal's bar); a record naming an asset other than `BTC` or `USDT` is refused in every kind that names one.
   - The balance blocks, each in its own transaction: a faucet credit's block has `book` `null`; after an immediate cancel-all the block's `book` is `null`; a cancellation it queued, written at the outcome, carries the book. The exact order of a whole outcome transaction is checked with two fills, rotations in two accounts, two IOC buys whose expiries and fee releases interleave by order id, the balance block, a queued request, and a queued modify refused at the outcome, which writes no block. An outcome with no balance change (an empty batch's `no_trade`) writes no block, and an outcome whose only change is a fee release writes that block alone.
   - An empty batch seals, its outcome is `no_trade` with `curves: []`, and it replays.
   - A rotation after a generation change pairs its `number` with the batch's `batch_gen`.
   - A fill's `fee` follows rule 7, and a replay refuses any other:
     - an aggressive buy pays 4,000 micro-USDT;
     - an aggressive sell pays `min(4,000, price × lots)` in micro-USDT, its proceeds in that outcome. A sell of 1 lot at 1 tick pays 1;
     - a passive fill pays 0.
   - Balance records follow section 6's order: one faucet-credit transaction, and one outcome transaction with a fill and a queued cancel, checking the exact order and positions of every record across both.
   - The same `client_id` from one account in one book gives the first answer again.
   - The engine counts satoshis, read from the engine itself, not from records (red on an engine that counts lots): after a faucet claim `funds` reports 10,000,000 satoshis available; a sell of 1 lot moves exactly 10,000 from available to reserved and its open order holds 10,000; a sell of the largest order, 10,000,000 lots, needs and reserves 10^11 satoshis; a buy fill of 1 lot adds 10,000 to the buyer's available.
   - BTC balances are satoshis: a sell of n lots reserves n × 10,000 satoshis and a release gives the same back; a buy fill of n lots credits n × 10,000 satoshis; a sell fill debits them from the reserve; the BTC sum over accounts after a fill equals the sum before. Under format 1 only whole lots move, so the writer refuses to append, and a replay refuses, a BTC balance record whose `available` or `reserved` is not a multiple of 10,000; a writer-side test shows the append refused and nothing written. Spec 3's deposits, in a later format, lift that rule.
   - A faucet claim credits exactly 10,000,000 satoshis (1,000 lots) and 10,000,000,000 micro-USDT. A replay refuses other amounts, an unknown or repeated asset, an empty array, and a second claim in one day.
5. **`C`.**
   - The `fbx-seal-v3` vectors match in Python and Rust. One of the five spans two generations, as rule 11 asks.
   - Changing the book id changes `C`.
   - A replay refuses a `seal` whose `C` was made for another book.
6. **Restart.**
   - A format-1 journal holds no identity event, and spec 2 is a gate before production (Done-when item 3's identity-store clause is spec 2's).
   - A format-1 journal replays into the same writer state from the launch, and from an encoding-3 snapshot taken after a seal, an outcome, a queued request and a repeated client order id.
   - A snapshot taken after the launch and before any seal, restored, gives the same first scheduled time as a replay from the launch.
   - A restore uses the newest snapshot that passes, and passes over and reports each of these:
     - an encoding-1 or encoding-2 snapshot;
     - terms or assets that differ from the journal's;
     - a missing object;
     - a digest that differs;
     - an object that does not decode;
     - a wrong `format`, rule version or `record_format`;
     - a position or hash not on the journal.
   - A format-1 journal holding an encoding-2 `snapshot` record that follows the record it covers replays, and that snapshot is not used.
   - The round trip after a recovery restores the recovery time, the last scheduled time, the batch positions of orders opened before the snapshot, and the frozen reference.
   - The `snapshot` vector in `record_lines.json` uses `format: 3`, with a separate encoding-2 vector. The Rust encoder makes exactly the bytes in `check/snapshot_encoding_3.hex` from the oracle's state, and the Rust decoder reads them back to it.
   - The round trip covers a last clear, a rotation number after a tie, the fee account after a fill, a first answer that is a rejection, a snapshot taken while a batch is sealed, and the launch time.
   - A restore also passes over a snapshot whose `covers` is not the record before it, and an object whose own `format` is 0 under a record whose `format` is 3. Of two that pass, it uses the newer.
   - A restore passes over an object whose `position` is record A's and `hash` record B's, both on the chain, and replay refuses an encoding-3 `snapshot` record whose `covers` is two records back.
   - A restore passes over an object with the right `covers_seq` and another generation, and replay refuses an encoding-1 or encoding-2 `snapshot` record whose `covers` is not the record before it.
   - `snapshot.format` −1, 0, 4, 2^32 − 1, 2^32, 1.5, `3.0` and a string are refused, and 1, 2 and 3 are taken.
   - A reordered `curves`, `orphaned`, `cancelled`, `queued`, `assets` or `credits` array is refused.
   - `order_replaced`'s new order is found by the record's own sequence number.
   - A replay refuses a record whose `fmt` differs from its generation's first record, and a recovery whose `fmt` differs from its parent's.
