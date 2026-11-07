#!/usr/bin/env bash
set -euo pipefail

for tool in docker openssl curl python3 stat; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
docker compose version >/dev/null || { echo "docker compose is required" >&2; exit 1; }

root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
project="fbx-smoke-$(openssl rand -hex 4)"
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
compose=(docker compose -p "$project" -f "$root/deploy/compose.yaml" -f "$root/check/smoke.compose.yaml")
export FBX_SECRETS="$work/secrets" FBX_ENVIRONMENT=local FBX_PORT="$port" FBX_TAG="$project"
export FBX_RETENTION_DAYS=1 FBX_SEAL_INTERVAL_MS=1000 FBX_SMOKE_CHRONYC="$root/check/fixtures/trusted-chronyc"
FBX_UID="$(id -u)" FBX_GID="$(id -g)"
export FBX_UID FBX_GID

cleanup() {
  code=$?
  if [ "$code" != 0 ]; then "${compose[@]}" logs --no-color --tail 80 >&2 || true; fi
  "${compose[@]}" down -v --remove-orphans >/dev/null 2>&1 || true
  docker image rm -f "fbx-exchange:$project" "fbx-minio:$project" "fbx-chrony:$project" "fbx-front:$project" >/dev/null 2>&1 || true
  rm -rf "$work"
  exit "$code"
}
trap cleanup EXIT

mkdir -p "$work/partial" && touch "$work/partial/postgres.env"
if "$root/deploy/make-secrets.sh" "$work/partial" >/dev/null 2>&1; then
  echo "FAIL: make-secrets completed a directory that already held a secret" >&2; exit 1
fi
"$root/deploy/make-secrets.sh" "$FBX_SECRETS" >/dev/null
modes="$(stat -c '%a %n' "$FBX_SECRETS" "$FBX_SECRETS"/* | awk '{print $1}' | sort -u | tr '\n' ' ')"
[ "$modes" = "600 700 " ] || { echo "FAIL: the secrets are not owner-only: modes $modes" >&2; exit 1; }
echo "PASS: the secrets are readable by their owner alone (the directory 700, each file 600), and make-secrets refuses to complete a partial directory"

"${compose[@]}" up -d --build --quiet-pull

journal() {
  "${compose[@]}" exec -T postgres psql -U postgres -d journal -tAc "$1"
}

exchange_id="$("${compose[@]}" ps -q exchange)"
exchange_env="$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$exchange_id")"
mounts="$(docker inspect --format '{{range .Mounts}}{{println .Source}}{{end}}' "$exchange_id" | grep -F "$FBX_SECRETS" || true)"
[ "$mounts" = "$FBX_SECRETS/master_key" ] \
  || { echo "FAIL: the exchange mounts from the secrets more than master_key: $mounts" >&2; exit 1; }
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
echo "PASS: the exchange holds only its own credentials (the writer role, the key store role, a bucket-scoped user and master_key): no journal owner, superuser or storage root"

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
mc admin policy attach local consoleAdmin --user fbx-exchange >/dev/null
"${compose[@]}" run --rm -T storage >/dev/null \
  || { echo "FAIL: the storage setup does not run a second time" >&2; exit 1; }
policies="$(mc admin user info --json local fbx-exchange | python3 -c 'import json, sys; print(json.load(sys.stdin).get("policyName"))')"
[ "$policies" = fbx-journal ] || { echo "FAIL: after a second setup fbx-exchange holds '$policies'" >&2; exit 1; }
denied "the exchange's storage user making a bucket after a second setup" "Access Denied" app_mc mb app/fbx-other
"${compose[@]}" run --rm -T databases >/dev/null \
  || { echo "FAIL: the database setup does not run a second time" >&2; exit 1; }
echo "PASS: the bucket keeps every object in compliance mode for 1 day, so even the storage root cannot delete a version; the exchange's user can use it, and is denied making a bucket or reading another; a second storage setup strips a broader policy, and the database setup runs again"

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
if "${compose[@]}" exec -T minio getent hosts chrony >/dev/null 2>&1; then
  echo "FAIL: a container off the clock network can reach chrony" >&2; exit 1
fi
echo "PASS: the image's chronyc reads the chrony container over a network only the exchange shares (leap status ${reading##*,}); whether a real clock is trusted is the certification soak's check, and the server's response to an untrusted one is the binary tests'"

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
  [ "$segments" -ge 1 ] && break
  sleep 1
done
[ "$segments" -ge 1 ] || { echo "FAIL: the exchange put no segment in the bucket in 60 s" >&2; exit 1; }
echo "PASS: the exchange archives $segments objects with its bucket-scoped user"
