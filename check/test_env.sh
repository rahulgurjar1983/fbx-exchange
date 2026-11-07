#!/usr/bin/env bash
set -euo pipefail

minio_bin="${MINIO_BIN:-$HOME/.local/bin/minio}"
minio_data=/dev/shm/fbx-minio
minio_pid=/dev/shm/fbx-minio.pid
minio_port=9100

command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
command -v curl >/dev/null || { echo "curl is required" >&2; exit 1; }
[ -x "$minio_bin" ] || { echo "MinIO is required at $minio_bin (crates/fbx-io/README.md)" >&2; exit 1; }
minio_commit=9e49d5e7a648f00e26f2246f4dc28e6b07f8c84a
grep -a -q "vcs.revision=$minio_commit" "$minio_bin" \
  || { echo "$minio_bin was not built from MinIO commit $minio_commit (crates/fbx-io/README.md)" >&2; exit 1; }

if [ -n "$(docker ps -aq --filter name='^fbx-pg17$')" ]; then
  docker rm -f fbx-pg17 >/dev/null
fi
docker run -d --name fbx-pg17 --tmpfs /var/lib/postgresql/data:rw,size=4g \
  -e POSTGRES_PASSWORD=fbxtest -p 127.0.0.1:55432:5432 postgres:17.6@sha256:00bc86618629af00d2937fdc5a5d63db3ff8450acf52f0636ec813c7f4902929 >/dev/null

if [ -f "$minio_pid" ]; then
  old=$(head -n 1 "$minio_pid")
  started=$(tail -n +2 "$minio_pid")
  if [ "$(ps -o comm= -p "$old" 2>/dev/null)" = minio ] \
    && [ "$(ps -o lstart= -p "$old" 2>/dev/null)" = "$started" ]; then
    kill "$old"
    for _ in $(seq 1 40); do kill -0 "$old" 2>/dev/null || break; sleep 0.25; done
  fi
  rm -f "$minio_pid"
fi
if (exec 3<>"/dev/tcp/127.0.0.1/$minio_port") 2>/dev/null; then
  echo "port $minio_port is in use by a process this script did not start" >&2
  exit 1
fi
rm -rf "$minio_data"
mkdir -p "$minio_data"
MINIO_ROOT_USER=fbxtest MINIO_ROOT_PASSWORD=fbxtest-secret \
  nohup "$minio_bin" server "$minio_data" --address "127.0.0.1:$minio_port" >/dev/shm/fbx-minio.log 2>&1 &
started_pid=$!
printf '%s\n%s\n' "$started_pid" "$(ps -o lstart= -p "$started_pid")" >"$minio_pid"

ready=0
for _ in $(seq 1 60); do
  kill -0 "$started_pid" 2>/dev/null || { echo "MinIO exited; see /dev/shm/fbx-minio.log" >&2; exit 1; }
  if docker exec fbx-pg17 pg_isready -h 127.0.0.1 -U postgres >/dev/null 2>&1 \
    && curl -sf -o /dev/null "http://127.0.0.1:$minio_port/minio/health/live"; then
    ready=1
    break
  fi
  sleep 1
done
[ "$ready" = 1 ] || { echo "PostgreSQL or MinIO did not start in 60 seconds" >&2; exit 1; }

echo "export FBX_TEST_DATABASE_URL=postgres://postgres:fbxtest@127.0.0.1:55432/postgres"
echo "export FBX_TEST_S3_ENDPOINT=http://127.0.0.1:$minio_port FBX_TEST_S3_ACCESS_KEY=fbxtest FBX_TEST_S3_SECRET_KEY=fbxtest-secret"
