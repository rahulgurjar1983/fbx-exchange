#!/usr/bin/env bash
set -euo pipefail
command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }
cli="${FBX_AWS_CLI_IMAGE:-public.ecr.aws/aws-cli/aws-cli:2.22.0}"
/opt/fbx/deploy/database-backup.sh check
full_age="$(/opt/fbx/deploy/database-backup.sh info | python3 -I -c '
import json, sys, time
info = json.load(sys.stdin)
fulls = [b["timestamp"]["stop"] for s in info for b in s.get("backup", []) if b.get("type") == "full"]
if not fulls:
    sys.exit("no full backup in the repository")
print(int(time.time() - max(fulls)))
')"
docker run --rm "$cli" cloudwatch put-metric-data --region us-east-1 --namespace FBX/DatabaseBackup \
  --metric-data "MetricName=WalAgeSeconds,Value=0,Unit=Seconds" "MetricName=FullAgeSeconds,Value=$full_age,Unit=Seconds"
echo "WalAgeSeconds 0 (pgbackrest check passed) FullAgeSeconds $full_age"
