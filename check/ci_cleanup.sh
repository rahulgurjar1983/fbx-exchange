#!/usr/bin/env bash
set -euo pipefail

command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
ws="${GITHUB_WORKSPACE:?GITHUB_WORKSPACE is required}"
ws="$(cd "$ws" && pwd -P)"

projects="$(timeout 60 docker ps -a --format '{{.Label "com.docker.compose.project"}}|{{.Label "com.docker.compose.project.working_dir"}}')" \
  || { echo "could not list Docker's containers" >&2; exit 1; }
removed=0
while IFS='|' read -r project dir; do
  [ -n "$project" ] || continue
  case "$dir" in
    "$ws" | "$ws"/*)
      timeout 180 docker compose -p "$project" down -v --remove-orphans --timeout 5 >/dev/null 2>&1 \
        || { echo "could not take down the Compose project $project" >&2; exit 1; }
      removed=$((removed + 1))
      ;;
  esac
done < <(sort -u <<<"$projects")

envs="$(timeout 60 docker ps -aq --filter "label=fbx.test-env.root=$ws")" \
  || { echo "could not list this checkout's test databases" >&2; exit 1; }
count=0
if [ -n "$envs" ]; then
  mapfile -t ids <<<"$envs"
  count=${#ids[@]}
  timeout 60 docker rm -f -v "${ids[@]}" >/dev/null || { echo "could not remove a test environment's database" >&2; exit 1; }
fi

minio_data="${FBX_CI_MINIO_DATA:-/dev/shm/minio-data}"
minio="minio server $minio_data"
pkill -u "$(id -u)" -f "$minio" || true
for _ in $(seq 1 40); do
  pgrep -u "$(id -u)" -f "$minio" >/dev/null || break
  sleep 0.25
done
if pgrep -u "$(id -u)" -f "$minio" >/dev/null; then
  echo "CI's MinIO did not stop within 10 s" >&2
  exit 1
fi
rm -rf "$minio_data"

echo "PASS: removed $removed Compose project(s) and $count test database(s) left from this repo's checkout"
