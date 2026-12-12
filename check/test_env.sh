#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd -P)"
tag="$(printf '%s' "$root" | sha256sum | cut -c1-16)"
pg="fbx-pg17-$tag"
minio_bin="${MINIO_BIN:-$HOME/.local/bin/minio}"
minio_data="/dev/shm/fbx-minio-$tag"
minio_pid="/dev/shm/fbx-minio-$tag.pid"
minio_log="/dev/shm/fbx-minio-$tag.log"

command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }

ours() {
  [ -r "/proc/$1/cmdline" ] && tr '\0' '\n' <"/proc/$1/cmdline" | grep -qxF "$minio_data"
}

unrecorded() {
  local proc
  local -a args
  for proc in /proc/[0-9]*; do
    [ -O "$proc" ] || continue
    args=()
    mapfile -d '' -t args <"$proc/cmdline" 2>/dev/null || continue
    [ "${#args[@]}" -ge 3 ] && [ "${args[1]}" = server ] && [ "${args[2]}" = "$minio_data" ] && echo "${proc#/proc/}"
  done
  return 0
}

stop_minio() {
  local -a pids=()
  if [ -f "$minio_pid" ]; then
    old=$(head -n 1 "$minio_pid")
    if [ -n "$old" ] && ours "$old"; then pids+=("$old"); fi
  fi
  mapfile -t -O "${#pids[@]}" pids < <(unrecorded)
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  for p in "${pids[@]}"; do
    for _ in $(seq 1 40); do ours "$p" || break; sleep 0.25; done
    if ours "$p"; then echo "MinIO $p did not stop" >&2; exit 1; fi
  done
  rm -f "$minio_pid"
}

minio_api_port() {
  local line port
  [ -f "$1" ] || return 1
  while IFS= read -r line; do
    [[ "$line" =~ ^API:\ http://127\.0\.0\.1:([0-9]{1,5})([[:space:]]|$) ]] || continue
    port=$((10#${BASH_REMATCH[1]}))
    if [ "$port" -ge 1 ] && [ "$port" -le 65535 ]; then
      printf '%s\n' "$port"
      return 0
    fi
  done <"$1"
  return 1
}

stop_pg() {
  if [ -n "$(docker ps -aq --filter name="^$pg\$")" ]; then
    "$(dirname "$0")/remove_test_db.sh" "${FBX_TEST_ENV_REMOVE_BOUND_S:-120}" "name=^$pg\$" "$pg"
  fi
}

minio_died() {
  local rc=0 how
  wait "$started_pid" 2>/dev/null || rc=$?
  if [ "$rc" -gt 128 ]; then
    how="was killed by signal $((rc - 128))"
  else
    how="exited with status $rc"
  fi
  echo "MinIO log $minio_log, its last 40 lines:" >&2
  tail -n 40 "$minio_log" 2>/dev/null | sed 's/^/minio log: /' >&2 || true
  echo "MinIO space: $(df -h /dev/shm 2>/dev/null | tail -n 1)" >&2
  echo "MinIO pid $started_pid $how" >&2
}

if [ "${1:-}" = stop ]; then
  stop_pg
  stop_minio
  rm -rf "$minio_data" "$minio_log"
  exit 0
fi
[ "$#" = 0 ] || { echo "usage: $0 [stop]" >&2; exit 1; }

command -v curl >/dev/null || { echo "curl is required" >&2; exit 1; }
command -v sed >/dev/null || { echo "sed is required" >&2; exit 1; }
command -v flock >/dev/null || { echo "flock is required" >&2; exit 1; }
[ -x "$minio_bin" ] || { echo "MinIO is required at $minio_bin (crates/fbx-io/README.md)" >&2; exit 1; }
command -v sha256sum >/dev/null || { echo "sha256sum is required" >&2; exit 1; }
minio_commit=9e49d5e7a648f00e26f2246f4dc28e6b07f8c84a
minio_sha256=ac0e948b4a1a1bbeab417ae50468a0a20d4f211f516576df7fd1042a14ef5fcb
minio_got="$(sha256sum "$minio_bin" | cut -d ' ' -f 1)"
[ "$minio_got" = "$minio_sha256" ] \
  || { echo "$minio_bin has sha256 $minio_got, not $minio_sha256: build MinIO commit $minio_commit with check/minio-getconfig-race.patch (crates/fbx-io/README.md)" >&2; exit 1; }

stop_pg
docker run -d --name "$pg" --label "fbx.test-env.root=$root" --tmpfs /var/lib/postgresql/data:rw,size=1g \
  -e POSTGRES_PASSWORD=fbxtest -p 127.0.0.1::5432 postgres:17.6@sha256:00bc86618629af00d2937fdc5a5d63db3ff8450acf52f0636ec813c7f4902929 \
  -c fsync=off -c synchronous_commit=off -c full_page_writes=off -c "log_line_prefix=%m [%p] %d %u " >/dev/null
pg_port="$(docker port "$pg" 5432/tcp | sed -n 's|^127\.0\.0\.1:\([0-9]*\)$|\1|p' | head -n 1)"
[ -n "$pg_port" ] || { echo "docker gave $pg no port on 127.0.0.1" >&2; exit 1; }

exec 9>/dev/shm/fbx-test-env.lock
flock 9
stop_minio
rm -rf "$minio_data"
mkdir -p "$minio_data"
MINIO_ROOT_USER=fbxtest MINIO_ROOT_PASSWORD=fbxtest-secret \
  nohup "$minio_bin" server "$minio_data" --address 127.0.0.1:0 >"$minio_log" 2>&1 9>&- &
started_pid=$!
printf '%s\n' "$started_pid" >"$minio_pid"

ready=0
minio_port=""
for _ in $(seq 1 60); do
  kill -0 "$started_pid" 2>/dev/null || { minio_died; echo "MinIO exited; see $minio_log" >&2; exit 1; }
  minio_port="$(minio_api_port "$minio_log")" || minio_port=""
  if [ -n "$minio_port" ] && docker exec "$pg" pg_isready -h 127.0.0.1 -U postgres >/dev/null 2>&1 \
    && curl -sf -o /dev/null "http://127.0.0.1:$minio_port/minio/health/live"; then
    ready=1
    break
  fi
  sleep 1
done
[ "$ready" = 1 ] || { echo "PostgreSQL or MinIO did not start in 60 seconds" >&2; exit 1; }
exec 9>&-

echo "export FBX_TEST_DATABASE_URL=postgres://postgres:fbxtest@127.0.0.1:$pg_port/postgres"
echo "export FBX_TEST_S3_ENDPOINT=http://127.0.0.1:$minio_port FBX_TEST_S3_ACCESS_KEY=fbxtest FBX_TEST_S3_SECRET_KEY=fbxtest-secret"
