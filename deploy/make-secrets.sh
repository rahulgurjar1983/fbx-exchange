#!/usr/bin/env bash
set -euo pipefail
dir="${1:?usage: deploy/make-secrets.sh <dir>}"
command -v openssl >/dev/null || { echo "openssl is required" >&2; exit 1; }
[ -e "$dir/exchange.env" ] && { echo "$dir already holds secrets; refusing to overwrite them" >&2; exit 1; }
umask 077
mkdir -p "$dir"
chmod 700 "$dir"
pg=$(openssl rand -hex 24)
minio=$(openssl rand -hex 24)
app=$(openssl rand -hex 24)
keys=$(openssl rand -hex 24)
writer=$(openssl rand -hex 24)
printf '%s\n' "$writer" > "$dir/writer_password"
openssl rand -hex 32 > "$dir/master_key"
printf 'POSTGRES_PASSWORD=%s\n' "$pg" > "$dir/postgres.env"
printf 'POSTGRES_PASSWORD=%s\nFBX_KEYS_PASSWORD=%s\n' "$pg" "$keys" > "$dir/databases.env"
printf 'MINIO_ROOT_PASSWORD=%s\n' "$minio" > "$dir/minio.env"
printf 'MINIO_ROOT_PASSWORD=%s\nFBX_S3_SECRET=%s\n' "$minio" "$app" > "$dir/storage.env"
cat > "$dir/install.env" <<ENV
FBX_ADMIN_URL=postgres://postgres:$pg@postgres:5432/journal
AWS_SECRET_ACCESS_KEY=$minio
ENV
cat > "$dir/exchange.env" <<ENV
FBX_JOURNAL_URL=postgres://fbx_writer:$writer@postgres:5432/journal
FBX_KEYS_URL=postgres://fbx_keys:$keys@postgres:5432/identity
AWS_SECRET_ACCESS_KEY=$app
ENV
chmod 600 "$dir"/*
echo "secrets written to $dir, readable by $(id -un) alone; run Compose with FBX_UID=$(id -u) FBX_GID=$(id -g)"
