#!/usr/bin/env bash
set -euo pipefail

command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
ws="${GITHUB_WORKSPACE:?GITHUB_WORKSPACE is required}"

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
done < <(docker ps -a --format '{{.Label "com.docker.compose.project"}}|{{.Label "com.docker.compose.project.working_dir"}}' | sort -u)

mapfile -t envs < <(docker ps -aq --filter label=fbx.test-env.root)
if [ "${#envs[@]}" -gt 0 ]; then
  timeout 60 docker rm -f "${envs[@]}" >/dev/null || { echo "could not remove a test environment's database" >&2; exit 1; }
fi

pkill -u "$(id -u)" -f "minio server /dev/shm/minio-data" || true
rm -rf /dev/shm/minio-data

echo "PASS: removed $removed Compose project(s) and ${#envs[@]} test database(s) left from this repo's checkout"
