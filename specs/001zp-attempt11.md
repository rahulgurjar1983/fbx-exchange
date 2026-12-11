# G14 attempt 11 plan

Use the existing S3 conditional create and Compliance retention used for segments. AWS's
conditional-write and Object Lock documentation confirm that a locked version alone does
not prevent another version at the same key. Use the existing archive policy's
`If-None-Match: *` requirement for checkpoints as well.
[AWS conditional writes](https://docs.aws.amazon.com/AmazonS3/latest/userguide/conditional-writes.html)
[AWS Object Lock](https://docs.aws.amazon.com/AmazonS3/latest/userguide/object-lock.html)

On each completed audit, archive the checked segment end, record hash, UTC time, audit run
identifier and the previous checkpoint object's key and SHA-256. Start each process's
background audit at genesis, then use its own verified progress on subsequent hourly runs.
The database keeps the breach latch and may keep progress for reporting. R2 checks the
latest archive checkpoint against the database and archived segment, falls back to
genesis when it cannot use the checkpoint, and keeps its existing bounds. When it refuses
for distance, run the offline audit with trading stopped, then repeat R2.

Tests first. On server 1, start `check/test_env.sh` before
`cargo +1.96.0 test -p fbx-io --locked recovery_` and stop it afterwards. Plant a database
mark ahead of the archive checkpoint and an archive checkpoint with the wrong hash. Plant
archive prefix corruption and confirm R2's bounded result, the restored background
audit's breach, the independent walk's refusal and the harness's refusal to resume rails.
Run `python3 -B check/recovery/rehearsal_selftest.py` to exercise the named stop lines.

Run `check/recovery/rehearse.sh` once with `FBX_RIG_GROW_TO=150000`, followed by a separate
short corruption rehearsal. Record exit codes and the suffix and full-walk measurements
from `steps.jsonl`. Certification tests trading and the rail release stop line. Production
operators must hold custody stopped and both rails paused until the independent walk passes
and the two-key resumes are archived. Re-run the owning checks after rebasing.
