#!/usr/bin/env bash
set -euo pipefail

"$(dirname "$0")/ci_leftover_stop.sh"
command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
ws="${GITHUB_WORKSPACE:?GITHUB_WORKSPACE is required}"
ws="$(cd "$ws" && pwd -P)"
refused() {
  local what="$1" rc="$2" out="$3"
  [ "$rc" != 124 ] || what="$what within its time bound"
  echo "could not $what (exit $rc): ${out:-the error from docker is above}" >&2
  exit 1
}

projects="$(timeout 60 docker ps -a --format '{{.Label "com.docker.compose.project"}}|{{.Label "com.docker.compose.project.working_dir"}}')" \
  || refused "list Docker's containers" $? ""
removed=0
while IFS='|' read -r project dir; do
  [ -n "$project" ] || continue
  case "$dir" in
    "$ws" | "$ws"/*)
      out="$(timeout 180 docker compose -p "$project" down -v --remove-orphans --timeout 5 2>&1)" \
        || refused "take down the Compose project $project" $? "$out"
      removed=$((removed + 1))
      ;;
  esac
done < <(sort -u <<<"$projects")

envs="$(timeout 60 docker ps -aq --filter "label=fbx.test-env.root=$ws")" \
  || refused "list this checkout's test databases" $? ""
count=0
if [ -n "$envs" ]; then
  mapfile -t ids <<<"$envs"
  count=${#ids[@]}
  out="$(timeout 60 docker rm -f -v "${ids[@]}" 2>&1)" || refused "remove a test environment's database" $? "$out"
fi

"$(dirname "$0")/ci_minio_stop.sh"

echo "PASS: removed $removed Compose project(s) and $count test database(s) left from this repo's checkout"
