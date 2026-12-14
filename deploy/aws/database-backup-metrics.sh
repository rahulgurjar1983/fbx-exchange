#!/usr/bin/env bash
set -euo pipefail
command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd)"
cli="${FBX_AWS_CLI_IMAGE:-public.ecr.aws/aws-cli/aws-cli:2.22.0}"
container="${FBX_POSTGRES_CONTAINER:-fbx-postgres-1}"
"$here/database-backup.sh" check
full_age="$("$here/database-backup.sh" info | python3 -I -c '
import json, sys, time
info = json.load(sys.stdin)
fulls = [b["timestamp"]["stop"] for s in info for b in s.get("backup", []) if b.get("type") == "full"]
if not fulls:
    sys.exit("no full backup in the repository")
print(int(time.time() - max(fulls)))
')"
free_kb="$(docker exec -u postgres "$container" df -Pk /var/lib/postgresql/data | awk 'NR == 2 { print $4 }')"
[[ "$free_kb" =~ ^[0-9]+$ ]] || { echo "$container gave no free disk figure for /var/lib/postgresql/data, so the disk exhaustion projection is unknown" >&2; exit 1; }
wal_rate="$(docker exec -u postgres "$container" psql -Atqc 'select wal_bytes / greatest(extract(epoch from now() - pg_postmaster_start_time()), 1) from pg_stat_wal')"
[[ "$wal_rate" =~ ^[0-9]+([.][0-9]+)?$ ]] || { echo "$container gave no WAL growth from pg_stat_wal, so the disk exhaustion projection is unknown" >&2; exit 1; }
exhaustion="$(python3 -I - "$free_kb" "$wal_rate" <<'PY'
import sys
free = int(sys.argv[1]) * 1024
rate = float(sys.argv[2])
print(f"{free / rate / 3600:.3f}" if rate > 0 else "100000")
PY
)"
docker run --rm "$cli" cloudwatch put-metric-data --region us-east-1 --namespace FBX/DatabaseBackup \
  --metric-data "MetricName=WalAgeSeconds,Value=0,Unit=Seconds" "MetricName=FullAgeSeconds,Value=$full_age,Unit=Seconds" \
  "MetricName=WalExhaustionHours,Value=$exhaustion"
echo "WalAgeSeconds 0 (pgbackrest check passed) FullAgeSeconds $full_age WalExhaustionHours $exhaustion"
