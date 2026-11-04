#!/usr/bin/env bash
set -euo pipefail

minio_bin="${MINIO_BIN:-$HOME/.local/bin/minio}"
minio_data=/dev/shm/fbx-minio

command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
[ -x "$minio_bin" ] || { echo "MinIO is required at $minio_bin (crates/fbx-io/README.md)" >&2; exit 1; }

if [ -n "$(docker ps -aq --filter name='^fbx-pg17$')" ]; then
  docker rm -f fbx-pg17 >/dev/null
fi
docker run -d --name fbx-pg17 --tmpfs /var/lib/postgresql/data:rw,size=4g \
  -e POSTGRES_PASSWORD=fbxtest -p 127.0.0.1:55432:5432 postgres:17.6 >/dev/null

if pgrep -x minio >/dev/null; then
  pkill -x minio
  for _ in $(seq 1 20); do pgrep -x minio >/dev/null || break; sleep 0.5; done
fi
rm -rf "$minio_data"
mkdir -p "$minio_data"
MINIO_ROOT_USER=fbxtest MINIO_ROOT_PASSWORD=fbxtest-secret \
  nohup "$minio_bin" server "$minio_data" --address 127.0.0.1:9100 >/dev/shm/fbx-minio.log 2>&1 &

ready=0
for _ in $(seq 1 60); do
  if docker exec fbx-pg17 pg_isready -h 127.0.0.1 -U postgres >/dev/null 2>&1 \
    && curl -sf -o /dev/null http://127.0.0.1:9100/minio/health/live; then
    ready=1
    break
  fi
  sleep 1
done
[ "$ready" = 1 ] || { echo "PostgreSQL or MinIO did not start in 60 seconds" >&2; exit 1; }

echo "export FBX_TEST_DATABASE_URL=postgres://postgres:fbxtest@127.0.0.1:55432/postgres"
echo "export FBX_TEST_S3_ENDPOINT=http://127.0.0.1:9100 FBX_TEST_S3_ACCESS_KEY=fbxtest FBX_TEST_S3_SECRET_KEY=fbxtest-secret"
