Every timing of the FBX batch exchange, in one place, with the rule each comes from (fbx-exchange
spec 2). The other crates read their timings here; none keeps its own.

It also holds the gap model. The writer's lease must hold through every statement and bucket
call that can lead to a write. Each such operation is checked first: the check renews the lease
once a threshold has passed since the last renewal began: a third of the lease before a statement
or chrony read on the request and seal paths and before the start's commit of a restored batch's
outcome; a tenth before every bucket call, every statement of the archive and the reconcile, and
every other statement of the start. So from a renewal's start the lease must
cover the worst threshold and the operation after it, then the renew statement. [`worst_gap`]
computes that for each path in [`PATHS`], from the operation bounds: a statement 2.5 s, a chrony
read 500 ms, a bucket get [`bucket_get`] and a bucket put [`bucket_put`], a snapshot decode
[`DECODE_BOUND`] and a replay chunk of [`REPLAY_CHUNK`] records [`REPLAY_CHUNK_BOUND`] (spec 1e).
The tests require it under the lease for every lease from [`MIN_LEASE`] to [`MAX_LEASE`].

This crate does no I/O and reads no clock.
