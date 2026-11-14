# fbx-verifier

The verifier of spec 1n, section 2: it reads the active chain's segment definitions from the
exchange, verifies each backup segment's bytes, records, hashes, continuity, versions and
retention against them, and keeps its checkpoint in a file on its own instance. It also makes the
hourly paged version listing of both buckets.

The listener that serves the segment-definition call and accepts the verified run comes with spec
1o slice 4b. This crate holds the core that call drives: `SegmentSource`, `Verifier::pass` and
`Verifier::audit`.

## Tests

`cargo test -p fbx-verifier` needs `PostgreSQL` 17 and `MinIO` with Object Lock, like `fbx-io`; see
`crates/fbx-io/README.md`. Every test creates its own database and buckets and drops the database
when it ends.
