#!/usr/bin/env bash
set -euo pipefail
dir="${1:?usage: deploy/make-secrets.sh <dir>}"
command -v openssl >/dev/null || { echo "openssl is required" >&2; exit 1; }
[ -e "$dir/runtime.env" ] && { echo "$dir already holds secrets; refusing to overwrite them" >&2; exit 1; }
mkdir -p "$dir"
chmod 711 "$dir"
pg=$(openssl rand -hex 24)
minio=$(openssl rand -hex 24)
writer=$(openssl rand -hex 24)
umask 077
printf '%s\n' "$writer" > "$dir/writer_password"
openssl rand -hex 32 > "$dir/master_key"
cat > "$dir/runtime.env" <<ENV
POSTGRES_PASSWORD=$pg
MINIO_ROOT_PASSWORD=$minio
AWS_SECRET_ACCESS_KEY=$minio
FBX_ADMIN_URL=postgres://postgres:$pg@postgres:5432/journal
FBX_JOURNAL_URL=postgres://fbx_writer:$writer@postgres:5432/journal
FBX_KEYS_URL=postgres://postgres:$pg@postgres:5432/identity
ENV
chmod 644 "$dir/writer_password" "$dir/master_key" "$dir/runtime.env"
echo "secrets written to $dir (readable by the containers' user; for a single-user dev host only)"
