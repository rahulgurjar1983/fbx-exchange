#!/usr/bin/env bash
set -euo pipefail
dir="${1:?usage: deploy/make-secrets.sh <dir> [<launch terms file>]}"
terms="${2:-}"
[ -z "$terms" ] || [ -f "$terms" ] || { echo "the launch terms $terms are not a file" >&2; exit 1; }
command -v openssl >/dev/null || { echo "openssl is required" >&2; exit 1; }
[ "$(id -u)" != 0 ] || { echo "run make-secrets not as root: the secret-holding services run as its uid" >&2; exit 1; }
if [ -e "$dir" ]; then
  listing="$(ls -A "$dir")" || { echo "$dir is not readable; refusing to overwrite or complete it" >&2; exit 1; }
  if [ -n "$listing" ]; then
    echo "$dir is not empty; refusing to overwrite or complete it" >&2
    exit 1
  fi
fi
umask 077
parent="$(dirname "$dir")"
mkdir -p "$parent"
tmp="$(mktemp -d "$parent/.secrets.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
pg=$(openssl rand -hex 24)
minio=$(openssl rand -hex 24)
app=$(openssl rand -hex 24)
keys=$(openssl rand -hex 24)
writer=$(openssl rand -hex 24)
kratos=$(openssl rand -hex 24)
printf '%s\n' "$writer" > "$tmp/writer_password"
openssl rand -hex 32 > "$tmp/master_key"
openssl rand -hex 32 > "$tmp/csrf_key"
printf 'POSTGRES_PASSWORD=%s\n' "$pg" > "$tmp/postgres.env"
printf 'POSTGRES_PASSWORD=%s\nFBX_KEYS_PASSWORD=%s\n' "$pg" "$keys" > "$tmp/databases.env"
printf 'MINIO_ROOT_PASSWORD=%s\n' "$minio" > "$tmp/minio.env"
printf 'MINIO_ROOT_PASSWORD=%s\nFBX_S3_SECRET=%s\n' "$minio" "$app" > "$tmp/storage.env"
cat > "$tmp/install.env" <<ENV
FBX_ADMIN_URL=postgres://postgres:$pg@postgres:5432/journal
AWS_SECRET_ACCESS_KEY=$minio
ENV
cat > "$tmp/exchange.env" <<ENV
FBX_JOURNAL_URL=postgres://fbx_writer:$writer@postgres:5432/journal
FBX_KEYS_URL=postgres://fbx_keys:$keys@postgres:5432/identity
FBX_BACKUP_POSITION=primary
AWS_SECRET_ACCESS_KEY=$app
ENV
cat > "$tmp/pilot-install.env" <<ENV
FBX_ADMIN_URL=postgres://postgres:$pg@postgres:5432/journal
ENV
cat > "$tmp/pilot-exchange.env" <<ENV
FBX_JOURNAL_URL=postgres://fbx_writer:$writer@postgres:5432/journal
FBX_KEYS_URL=postgres://fbx_keys:$keys@postgres:5432/identity
ENV
printf 'POSTGRES_PASSWORD=%s\nFBX_KRATOS_PASSWORD=%s\n' "$pg" "$kratos" > "$tmp/kratos-database.env"
cat > "$tmp/kratos.env" <<ENV
DSN=postgres://kratos:$kratos@postgres:5432/kratos?sslmode=disable
SECRETS_COOKIE=$(openssl rand -hex 32)
SECRETS_CIPHER=$(openssl rand -hex 16)
ENV
printf 'PGBACKREST_REPO1_CIPHER_PASS=%s\n' "$(openssl rand -hex 32)" > "$tmp/pgbackrest.env"
[ -z "$terms" ] || cp "$terms" "$tmp/launch-terms.json"
printf '*\n' > "$tmp/.gitignore"
chmod 600 "$tmp"/* "$tmp/.gitignore"
chmod 700 "$tmp"
mv -T "$tmp" "$dir"
trap - EXIT
root="$(cd "$(dirname "$0")/.." && pwd -P)"
printf 'secrets written to %s, readable by %s alone; run: FBX_SECRETS=%q FBX_ENVIRONMENT=local FBX_UID=%s FBX_GID=%s docker compose -f %q up\n' \
  "$dir" "$(id -un)" "$(cd "$dir" && pwd -P)" "$(id -u)" "$(id -g)" "$root/deploy/compose.yaml"
