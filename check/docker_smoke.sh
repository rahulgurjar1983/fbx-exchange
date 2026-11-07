#!/usr/bin/env bash
set -euo pipefail

for tool in docker openssl curl python3 stat; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
docker compose version >/dev/null || { echo "docker compose is required" >&2; exit 1; }
[ "$(id -u)" != 0 ] || { echo "run the smoke as a user other than root: the secret-holding services run as its uid" >&2; exit 1; }

root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
project="fbx-smoke-$(openssl rand -hex 4)"
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
compose=(docker compose -p "$project" -f "$root/deploy/compose.yaml" -f "$root/check/smoke.compose.yaml")
export FBX_SECRETS="$work/secrets" FBX_ENVIRONMENT=local FBX_PORT="$port" FBX_TAG="$project"
export FBX_RETENTION_DAYS=1 FBX_SEAL_INTERVAL_MS=1000 FBX_SMOKE_CHRONYC="$root/check/fixtures/trusted-chronyc"
FBX_UID="$(id -u)" FBX_GID="$(id -g)"
export FBX_UID FBX_GID

redact() {
  python3 -c '
import pathlib, re, sys
secrets = set()
d = pathlib.Path(sys.argv[1])
if d.is_dir():
    for f in d.iterdir():
        if f.is_file():
            for line in f.read_text().splitlines():
                value = line.split("=", 1)[-1].strip()
                for part in re.split(r"[:@/]", value) + [value]:
                    if len(part) >= 16:
                        secrets.add(part)
text = sys.stdin.read()
for value in sorted(secrets, key=len, reverse=True):
    text = text.replace(value, "[redacted]")
text = re.sub(r"(?i)(rootpass|rootuser|password)(\S*\s*[:=]\s*)\S+", r"\1\2[redacted]", text)
sys.stdout.write(text)
' "$FBX_SECRETS"
}

cleanup() {
  code=$?
  if [ "$code" != 0 ]; then "${compose[@]}" logs --no-color --tail 80 2>&1 | redact >&2 || true; fi
  "${compose[@]}" down -v --remove-orphans >/dev/null 2>&1 || true
  docker image rm -f "fbx-exchange:$project" "fbx-minio:$project" "fbx-chrony:$project" "fbx-front:$project" >/dev/null 2>&1 || true
  rm -rf "$work"
  exit "$code"
}
trap cleanup EXIT

mkdir -p "$work/partial" && touch "$work/partial/postgres.env"
rc=0; err="$("$root/deploy/make-secrets.sh" "$work/partial" 2>&1 >/dev/null)" || rc=$?
[ "$rc" = 1 ] && grep -q "is not empty" <<<"$err" \
  || { echo "FAIL: make-secrets on a partial directory exited $rc: $err" >&2; exit 1; }
[ "$(ls -A "$work/partial")" = postgres.env ] && [ -z "$(find "$work" -maxdepth 1 -name '.secrets.*')" ] \
  || { echo "FAIL: make-secrets changed a partial directory or left a temporary one" >&2; exit 1; }
mkdir -p "$work/shim" && printf '#!/bin/sh\necho 0\n' > "$work/shim/id" && chmod 755 "$work/shim/id"
rc=0; err="$(PATH="$work/shim:$PATH" "$root/deploy/make-secrets.sh" "$work/as-root" 2>&1 >/dev/null)" || rc=$?
[ "$rc" = 1 ] && grep -q "not as root" <<<"$err" && [ ! -e "$work/as-root" ] \
  || { echo "FAIL: make-secrets as root exited $rc and wrote $(ls -A "$work/as-root" 2>/dev/null): $err" >&2; exit 1; }
"$root/deploy/make-secrets.sh" "$FBX_SECRETS" >/dev/null
modes="$(stat -c '%a %n' "$FBX_SECRETS" "$FBX_SECRETS"/* | awk '{print $1}' | sort -u | tr '\n' ' ')"
[ "$modes" = "600 700 " ] || { echo "FAIL: the secrets are not owner-only: modes $modes" >&2; exit 1; }
minio_root="$(sed -n 's/^MINIO_ROOT_PASSWORD=//p' "$FBX_SECRETS/minio.env")"
shown="$(printf 'RootPass: %s\npostgres://postgres:%s@postgres\n' "$minio_root" "$minio_root" | redact)"
if grep -qF "$minio_root" <<<"$shown"; then echo "FAIL: a dumped log would show a secret" >&2; exit 1; fi
echo "PASS: the secrets are readable by their owner alone (the directory 700, each file 600); make-secrets refuses a partial directory, leaving it as it was, and refuses root; a dumped log shows no secret"

"${compose[@]}" up -d --wait --quiet-pull postgres
rc=0; "${compose[@]}" run --rm -T -e "FBX_KEYS_PASSWORD=it's" databases >/dev/null 2>&1 || rc=$?
[ "$rc" != 0 ] || { echo "FAIL: the database setup took a password that breaks its SQL" >&2; exit 1; }
keys_roles="$("${compose[@]}" exec -T postgres psql -U postgres -tAc "SELECT count(*) FROM pg_roles WHERE rolname = 'fbx_keys'")"
[ "$keys_roles" = 0 ] || { echo "FAIL: a database setup that failed after creating fbx_keys left it behind" >&2; exit 1; }

"${compose[@]}" up -d --build --quiet-pull

journal() {
  "${compose[@]}" exec -T postgres psql -U postgres -d journal -tAc "$1"
}

exchange_id="$("${compose[@]}" ps -q exchange)"
exchange_env="$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$exchange_id")"
mounts="$(docker inspect --format '{{range .Mounts}}{{.Source}} {{.RW}}{{println}}{{end}}' "$exchange_id" | grep -F "$FBX_SECRETS" || true)"
[ "$mounts" = "$FBX_SECRETS/master_key false" ] \
  || { echo "FAIL: the exchange's secret mounts are not master_key alone, read-only: $mounts" >&2; exit 1; }
install_id="$("${compose[@]}" ps -a -q install)"
install_mounts="$(docker inspect --format '{{range .Mounts}}{{.Source}} {{.RW}}{{println}}{{end}}' "$install_id" | grep -F "$FBX_SECRETS" || true)"
[ "$install_mounts" = "$FBX_SECRETS/writer_password false" ] \
  || { echo "FAIL: install's secret mounts are not writer_password alone, read-only: $install_mounts" >&2; exit 1; }
for name in POSTGRES_PASSWORD MINIO_ROOT_PASSWORD FBX_ADMIN_URL FBX_KEYS_PASSWORD FBX_S3_SECRET; do
  if grep -q "^$name=" <<<"$exchange_env"; then
    echo "FAIL: the exchange container holds $name" >&2; exit 1
  fi
done
grep -qx 'AWS_ACCESS_KEY_ID=fbx-exchange' <<<"$exchange_env" \
  || { echo "FAIL: the exchange does not use the bucket-scoped user" >&2; exit 1; }
grep -q '^FBX_KEYS_URL=postgres://fbx_keys:' <<<"$exchange_env" \
  || { echo "FAIL: the exchange does not reach its key store as fbx_keys" >&2; exit 1; }
grep -q '^FBX_JOURNAL_URL=postgres://fbx_writer:' <<<"$exchange_env" \
  || { echo "FAIL: the exchange does not reach its journal as fbx_writer" >&2; exit 1; }
echo "PASS: the exchange holds only its own credentials (the writer role, the key store role, a bucket-scoped user and master_key, mounted read-only): no journal owner, superuser or storage root"

mc() {
  "${compose[@]}" exec -T minio sh -c 'MC_HOST_local="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000" mc "$@"' mc "$@"
}
app_mc() {
  "${compose[@]}" exec -T minio sh -c 'MC_HOST_app="http://fbx-exchange:$(cat)@127.0.0.1:9000" mc "$@"' mc "$@" \
    < <(sed -n 's/^AWS_SECRET_ACCESS_KEY=//p' "$FBX_SECRETS/exchange.env")
}
lock="$(mc retention info --default --json local/fbx-journal)"
python3 - "$lock" <<'PY' || { echo "FAIL: the bucket's default retention is not compliance for 1 day: $lock" >&2; exit 1; }
import json, sys
r = json.loads(sys.argv[1])
assert r.get("enabled") == "Enabled" and r.get("mode") == "COMPLIANCE" and r.get("validity") == "1DAYS", r
PY
app_mc cp /etc/hostname app/fbx-journal/probe >/dev/null \
  || { echo "FAIL: the exchange's storage user cannot write the journal bucket" >&2; exit 1; }
vid="$(mc stat --json local/fbx-journal/probe | python3 -c 'import json, sys; print(json.load(sys.stdin)["versionID"])')"
[ -n "$vid" ] || { echo "FAIL: the probe object has no version" >&2; exit 1; }
denied() {
  local what="$1" want="$2"; shift 2
  local err
  if err="$("$@" 2>&1)"; then echo "FAIL: $what succeeded" >&2; exit 1; fi
  grep -qi "$want" <<<"$err" || { echo "FAIL: $what failed, but not with '$want': $err" >&2; exit 1; }
}
denied "the storage root deleting a locked version" "WORM" mc rm --version-id "$vid" local/fbx-journal/probe
mc stat --version-id "$vid" local/fbx-journal/probe >/dev/null \
  || { echo "FAIL: the locked version is gone" >&2; exit 1; }
denied "the exchange's storage user making a bucket" "Access Denied" app_mc mb app/fbx-other
mc mb local/fbx-scratch >/dev/null
denied "the exchange's storage user reading another bucket" "Access Denied" app_mc ls app/fbx-scratch
app_mc ls app/fbx-journal >/dev/null \
  || { echo "FAIL: the exchange's storage user cannot list its own bucket" >&2; exit 1; }
archived_before="$(mc ls --recursive local/fbx-journal | grep -vc ' probe$' || true)"
mc admin policy attach local consoleAdmin --user fbx-exchange >/dev/null
"${compose[@]}" run --rm -T storage >/dev/null \
  || { echo "FAIL: the storage setup does not run a second time" >&2; exit 1; }
policies="$(mc admin user info --json local fbx-exchange | python3 -c 'import json, sys; print(json.load(sys.stdin).get("policyName"))')"
[ "$policies" = fbx-journal ] || { echo "FAIL: after a second setup fbx-exchange holds '$policies'" >&2; exit 1; }
denied "the exchange's storage user making a bucket after a second setup" "Access Denied" app_mc mb app/fbx-other
"${compose[@]}" exec -T postgres psql -U postgres -qc "ALTER DATABASE identity OWNER TO postgres"
"${compose[@]}" run --rm -T databases >/dev/null \
  || { echo "FAIL: the database setup does not run a second time" >&2; exit 1; }
owner="$("${compose[@]}" exec -T postgres psql -U postgres -tAc "SELECT pg_get_userbyid(datdba) FROM pg_database WHERE datname = 'identity'")"
[ "$owner" = fbx_keys ] || { echo "FAIL: a second database setup left identity owned by $owner" >&2; exit 1; }
echo "PASS: the bucket keeps every object in compliance mode for 1 day, so even the storage root cannot delete a version; the exchange's user can use it, and is denied making a bucket or reading another; a second storage setup strips a broader policy without removing the user; the database setup makes fbx_keys in one transaction and gives identity back to it on a second run"

feed_rc=0
feed="$("${compose[@]}" run --rm --no-deps -T exchange check-feed 2>"$work/feed.err")" || feed_rc=$?
why="$(grep '^fbx-exchange:' "$work/feed.err" || true)"
case "$feed_rc" in
  0) echo "PASS: the image reads the live Coinbase ticker over verified TLS, and the quote passes rule 3 on the host's clock: $feed" ;;
  2) echo "PASS: the image reads the live Coinbase ticker over verified TLS, but the quote fails rule 3 on the host's clock: $why" ;;
  *) echo "FAIL: check-feed could not read Coinbase from inside the image (exit $feed_rc): $why" >&2; exit 1 ;;
esac

reading=""
for _ in $(seq 1 120); do
  if reading="$("${compose[@]}" exec -T exchange /usr/local/bin/fbx-chronyc -n -c tracking 2>"$work/chrony.err")" \
    && [ "$(tr -cd , <<<"$reading" | wc -c)" = 13 ]; then
    break
  fi
  reading=""
  sleep 1
done
[ -n "$reading" ] || { echo "FAIL: the image's chronyc never read the chrony container: $(cat "$work/chrony.err")" >&2; exit 1; }
"${compose[@]}" exec -T minio getent hosts postgres >/dev/null \
  || { echo "FAIL: minio cannot resolve postgres, so the chrony check below proves nothing" >&2; exit 1; }
if "${compose[@]}" exec -T minio getent hosts chrony >/dev/null 2>&1; then
  echo "FAIL: a container off the clock network can reach chrony" >&2; exit 1
fi
echo "PASS: the image's chronyc reads the chrony container over the clock network, which only the exchange (and the front, in its network namespace) shares; minio resolves postgres but not chrony. The serving checks below use a fixed trusted chrony line, so they do not prove a live clock is trusted: that is the AWS certification environment's job (timing phase 1c)"

status=""
for _ in $(seq 1 120); do
  status="$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$port/v1/markets" || true)"
  [ "$status" = 200 ] && break
  sleep 1
done
[ "$status" = 200 ] || { echo "FAIL: on a trusted clock line /v1/markets answered '$status'" >&2; exit 1; }
seals=0
for _ in $(seq 1 60); do
  seals="$(journal "SELECT count(*) FROM journal WHERE line LIKE '%\"kind\":\"seal\"%'")"
  [ "$seals" -ge 1 ] && break
  sleep 1
done
[ "$seals" -ge 1 ] || { echo "FAIL: on a trusted clock line nothing sealed in 60 s" >&2; exit 1; }
faucet="$(curl -s -o /dev/null -w '%{http_code}' -X POST "http://127.0.0.1:$port/v1/faucet" || true)"
[ "$faucet" = 401 ] || { echo "FAIL: a local stack should have the faucet, but an unsigned claim answered '$faucet'" >&2; exit 1; }
echo "PASS: on a trusted clock line the front answers, the server seals ($seals batches), and the local stack has the faucet"
segments=0
for _ in $(seq 1 60); do
  segments="$(mc ls --recursive local/fbx-journal | grep -vc ' probe$' || true)"
  [ "$segments" -gt "$archived_before" ] && break
  sleep 1
done
[ "$segments" -gt "$archived_before" ] || { echo "FAIL: the exchange archived nothing after the second storage setup ($segments objects, $archived_before before it)" >&2; exit 1; }
echo "PASS: the exchange archives with its bucket-scoped user, also after a second storage setup ($archived_before objects before it, $segments after)"
