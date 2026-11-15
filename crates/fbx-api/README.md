# fbx-api

The FBX batch exchange's server process (spec 1 part 2): the writer driven on its own clock.

For pilot production, `FBX_BUCKET` and `FBX_BACKUP_BUCKET` name the primary and backup
S3 buckets. Set `FBX_PRIMARY_REGION`, `FBX_BACKUP_REGION`, `FBX_PRIMARY_ACCOUNT_ID`,
and `FBX_BACKUP_ACCOUNT_ID` to their AWS regions and bucket-owner account IDs. The regions
and bucket names must differ. The process checks the bucket owners, regions, versioning,
Object Lock defaults and primary replication configuration before starting the writer.
Pilot production uses AWS S3 endpoints and refuses custom endpoint settings and path-style
storage. Certification continues to use the configured S3-compatible endpoint.
