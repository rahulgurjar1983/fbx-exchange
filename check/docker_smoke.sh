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
compose=(docker compose -p "$project" -f "$root/deploy/compose.yaml")
export FBX_SECRETS="$work/secrets" FBX_ENVIRONMENT=local FBX_PORT="$port" FBX_TAG="$project"
FBX_UID="$(id -u)" FBX_GID="$(id -g)"
export FBX_UID FBX_GID

cleanup() {
  code=$?
  if [ "$code" != 0 ]; then "${compose[@]}" logs --no-color --tail 80 >&2 || true; fi
  "${compose[@]}" down -v --remove-orphans >/dev/null 2>&1 || true
  docker image rm -f "fbx-exchange:$project" "fbx-minio:$project" "fbx-chrony:$project" >/dev/null 2>&1 || true
  rm -rf "$work"
  exit "$code"
}
trap cleanup EXIT

"$root/deploy/make-secrets.sh" "$FBX_SECRETS" >/dev/null
modes="$(stat -c '%a %n' "$FBX_SECRETS" "$FBX_SECRETS"/* | awk '{print $1}' | sort -u | tr '\n' ' ')"
[ "$modes" = "600 700 " ] || { echo "FAIL: the secrets are not owner-only: modes $modes" >&2; exit 1; }
echo "PASS: the secrets are readable by their owner alone (the directory 700, each file 600)"

"${compose[@]}" up -d --build --quiet-pull

journal() {
  "${compose[@]}" exec -T postgres psql -U postgres -d journal -tAc "$1"
}

exchange_env="$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$("${compose[@]}" ps -q exchange)")"
for name in POSTGRES_PASSWORD MINIO_ROOT_PASSWORD FBX_ADMIN_URL FBX_KEYS_PASSWORD FBX_S3_SECRET; do
  if grep -q "^$name=" <<<"$exchange_env"; then
    echo "FAIL: the exchange container holds $name" >&2; exit 1
  fi
done
grep -qx 'AWS_ACCESS_KEY_ID=fbx-exchange' <<<"$exchange_env" \
  || { echo "FAIL: the exchange does not use the bucket-scoped user" >&2; exit 1; }
grep -q '^FBX_KEYS_URL=postgres://fbx_keys:' <<<"$exchange_env" \
  || { echo "FAIL: the exchange does not reach its key store as fbx_keys" >&2; exit 1; }
echo "PASS: the exchange holds only its own credentials: no database owner, superuser or storage root"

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
if mc rm --version-id "$vid" local/fbx-journal/probe >/dev/null 2>&1; then
  echo "FAIL: the storage root deleted a locked version" >&2; exit 1
fi
mc stat --version-id "$vid" local/fbx-journal/probe >/dev/null \
  || { echo "FAIL: the locked version is gone" >&2; exit 1; }
if app_mc mb app/fbx-other >/dev/null 2>&1; then
  echo "FAIL: the exchange's storage user made a bucket" >&2; exit 1
fi
mc mb local/fbx-scratch >/dev/null
if app_mc ls app/fbx-scratch >/dev/null 2>&1; then
  echo "FAIL: the exchange's storage user can read a bucket other than the journal's" >&2; exit 1
fi
echo "PASS: the bucket keeps every object in compliance mode for 1 day, so even the storage root cannot delete a version; the exchange's user can write it, and cannot make buckets or read another"

feed_rc=0
feed="$("${compose[@]}" run --rm --no-deps -T exchange check-feed 2>"$work/feed.err")" || feed_rc=$?
why="$(grep '^fbx-exchange:' "$work/feed.err" || true)"
case "$feed_rc" in
  0) echo "PASS: the image reads the live Coinbase ticker over verified TLS, and the server would use the quote: $feed" ;;
  2) echo "PASS: the image reads the live Coinbase ticker over verified TLS, but the server would not use the quote: $why" ;;
  *) echo "FAIL: check-feed could not read Coinbase from inside the image (exit $feed_rc): $why" >&2; exit 1 ;;
esac

clock=""
for _ in $(seq 1 120); do
  line="$("${compose[@]}" exec -T chrony chronyc -h 127.0.0.1 -p 3230 -n -c tracking)"
  clock="$(python3 - "$line" <<'PY'
import sys
f = sys.argv[1].strip().split(",")
if len(f) != 14:
    sys.exit(f"chronyc gave a line that is not 14 fields: {sys.argv[1]!r}")
if f[13] == "Not synchronised":
    sys.exit(0)
if f[13] != "Normal":
    print(f"untrusted {f[13]}")
    sys.exit(0)
ns = lambda s: round(abs(float(s)) * 1e9)
print(ns(f[4]) + ns(f[11]) + (ns(f[10]) + 1) // 2)
PY
)"
  [ -n "$clock" ] && break
  sleep 1
done
[ -n "$clock" ] || { echo "FAIL: chrony did not synchronise in 120 s" >&2; exit 1; }

if [[ "$clock" =~ ^[0-9]+$ ]] && [ "$clock" -le 1000000 ]; then
  echo "PASS: chrony synchronised; its error bound is ${clock} ns"
  status=""
  for _ in $(seq 1 120); do
    status="$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$port/v1/markets" || true)"
    [ "$status" = 200 ] && break
    sleep 1
  done
  [ "$status" = 200 ] || { echo "FAIL: the clock is trusted but /v1/markets answered '$status'" >&2; exit 1; }
  seals=0
  for _ in $(seq 1 60); do
    seals="$(journal "SELECT count(*) FROM journal WHERE line LIKE '%\"kind\":\"seal\"%'")"
    [ "$seals" -ge 1 ] && break
    sleep 1
  done
  [ "$seals" -ge 1 ] || { echo "FAIL: the clock is trusted but nothing sealed in 60 s" >&2; exit 1; }
  faucet="$(curl -s -o /dev/null -w '%{http_code}' -X POST "http://127.0.0.1:$port/v1/faucet" || true)"
  [ "$faucet" = 401 ] || { echo "FAIL: a local stack should have the faucet, but an unsigned claim answered '$faucet'" >&2; exit 1; }
  echo "PASS: on a trusted clock the front answers, the server seals ($seals batches), and the local stack has the faucet"

  segments="$(mc ls --recursive local/fbx-journal | grep -vc ' probe$' || true)"
  [ "$segments" -ge 1 ] || { echo "FAIL: the clock is trusted but the exchange put no segment in the bucket" >&2; exit 1; }
  echo "PASS: the exchange archives $segments objects with its bucket-scoped user"
else
  echo "PASS: chrony answers, but its clock is not trusted: ${clock}"
  waited=""
  for _ in $(seq 1 60); do
    waited="$("${compose[@]}" logs --no-color exchange 2>&1 | grep -c launch_waits_for_trusted_clock || true)"
    [ "$waited" -ge 1 ] && break
    sleep 1
  done
  [ "$waited" -ge 1 ] || { echo "FAIL: the clock is untrusted but the server did not say it waits" >&2; exit 1; }
  records="$(journal "SELECT count(*) FROM journal")"
  [ "$records" -eq 0 ] || { echo "FAIL: the clock is untrusted yet the journal holds $records records" >&2; exit 1; }
  status="$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$port/v1/markets" || true)"
  [ "$status" = 502 ] || { echo "FAIL: the front should have nothing behind it yet, but answered '$status'" >&2; exit 1; }
  echo "PASS: on an untrusted clock the server waits to launch, writes nothing, and the front answers 502 (spec 1 Records 7)"
fi
