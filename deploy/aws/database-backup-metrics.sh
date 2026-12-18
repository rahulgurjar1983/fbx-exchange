#!/usr/bin/env bash
set -euo pipefail
command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd)"
cli="${FBX_AWS_CLI_IMAGE:-public.ecr.aws/aws-cli/aws-cli:2.22.0}"
container="${FBX_POSTGRES_CONTAINER:-fbx-postgres-1}"
data=/var/lib/postgresql/data
sample_s="${FBX_WAL_SAMPLE_SECONDS:-120}"
[[ "$sample_s" =~ ^[1-9][0-9]*$ ]] || { echo "FBX_WAL_SAMPLE_SECONDS is not a positive whole number of seconds" >&2; exit 1; }
wal_kb() {
  docker exec -u postgres "$container" du -sk "$data/pg_wal" | awk 'NR == 1 { print $1 }' || true
}
free_kb="$(docker exec -u postgres "$container" df -Pk "$data" | awk 'NR == 2 { print $4 }')"
[[ "$free_kb" =~ ^[0-9]+$ ]] || { echo "$container gave no free disk figure for $data, so the disk exhaustion projection is unknown" >&2; exit 1; }
first="$(wal_kb)"
[[ "$first" =~ ^[0-9]+$ ]] || { echo "$container gave no size for $data/pg_wal, so the disk exhaustion projection is unknown" >&2; exit 1; }
t0="$(date +%s)"
sleep "$sample_s"
second="$(wal_kb)"
[[ "$second" =~ ^[0-9]+$ ]] || { echo "$container gave no size for $data/pg_wal, so the disk exhaustion projection is unknown" >&2; exit 1; }
t1="$(date +%s)"
elapsed=$((t1 - t0))
[ "$elapsed" -ge "$sample_s" ] || elapsed="$sample_s"
exhaustion="$(python3 -I - "$free_kb" "$first" "$second" "$elapsed" <<'PY'
import sys
free = int(sys.argv[1]) * 1024
grew = int(sys.argv[3]) - int(sys.argv[2])
seconds = int(sys.argv[4])
if grew <= 0:
    print("100000")
else:
    print(f"{free / (grew * 1024 / seconds) / 3600:.3f}")
PY
)"
check_rc=0
"$here/database-backup.sh" check || check_rc=$?
full_age=""
if info="$("$here/database-backup.sh" info)"; then
  full_age="$(python3 -I -c '
import json, sys, time
info = json.load(sys.stdin)
fulls = [b["timestamp"]["stop"] for s in info for b in s.get("backup", []) if b.get("type") == "full"]
if not fulls:
    sys.exit("no full backup in the repository")
print(int(time.time() - max(fulls)))
' <<<"$info")" || full_age=""
fi
metrics=("MetricName=WalExhaustionHours,Value=$exhaustion")
[ "$check_rc" = 0 ] && metrics=("MetricName=WalAgeSeconds,Value=0,Unit=Seconds" "${metrics[@]}")
[ -n "$full_age" ] && metrics+=("MetricName=FullAgeSeconds,Value=$full_age,Unit=Seconds")
docker run --rm "$cli" cloudwatch put-metric-data --region us-east-1 --namespace FBX/DatabaseBackup \
  --metric-data "${metrics[@]}"
echo "WalExhaustionHours $exhaustion from ${first} KB to ${second} KB of WAL in ${elapsed} s, ${free_kb} KB free; pgbackrest check exited $check_rc; FullAgeSeconds ${full_age:-unknown}"
exit "$check_rc"
