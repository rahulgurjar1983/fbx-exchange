Every timing of the FBX batch exchange, in one place, with the rule each comes from (fbx-exchange
spec 2). The other crates read their timings here; none keeps its own.

It also holds the gap model. The writer's lease must hold through every statement and bucket
call. A lease check renews once a threshold has passed since the last renewal: a third of the
lease before a commit and on the seal path, a tenth before each step of the archive, the
reconcile and the start. At most one bounded operation runs between two checks, so the longest time a lease must
cover is the threshold, the longest operation, and the renew statement itself. [`worst_gap`]
computes it for each path in [`PATHS`]; the tests require it under the lease for every lease
from [`MIN_LEASE`] to an hour.

This crate does no I/O and reads no clock.
