#!/usr/bin/env bash
set -euo pipefail

for tool in docker openssl curl; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
docker compose version >/dev/null || { echo "docker compose is required" >&2; exit 1; }

root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
project="fbx-smoke-$(openssl rand -hex 4)"
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
compose=(docker compose -p "$project" -f "$root/deploy/compose.yaml")
export FBX_SECRETS="$work/secrets" FBX_ENVIRONMENT=certification FBX_PORT="$port" FBX_TAG="$project"

cleanup() {
  code=$?
  if [ "$code" != 0 ]; then "${compose[@]}" logs --no-color --tail 80 >&2 || true; fi
  "${compose[@]}" down -v --remove-orphans >/dev/null 2>&1 || true
  docker image rm -f "fbx-exchange:$project" >/dev/null 2>&1 || true
  rm -rf "$work"
  exit "$code"
}
trap cleanup EXIT

"$root/deploy/make-secrets.sh" "$FBX_SECRETS" >/dev/null
"${compose[@]}" up -d --build --quiet-pull

journal() {
  "${compose[@]}" exec -T postgres psql -U postgres -d journal -tAc "$1"
}

feed="$("${compose[@]}" run --rm --no-deps -T exchange check-feed)" \
  || { echo "FAIL: check-feed could not read Coinbase from inside the image" >&2; exit 1; }
echo "PASS: the image reads the live Coinbase ticker over verified TLS: $feed"

error_ns=""
for _ in $(seq 1 120); do
  line="$("${compose[@]}" exec -T chrony chronyc -n -c tracking 2>/dev/null || true)"
  error_ns="$(python3 - "$line" <<'PY'
import sys
f = sys.argv[1].strip().split(",")
if len(f) != 14 or f[13] == "Not synchronised":
    sys.exit(0)
ns = lambda s: round(abs(float(s)) * 1e9)
print(ns(f[4]) + ns(f[11]) + (ns(f[10]) + 1) // 2)
PY
)"
  [ -n "$error_ns" ] && break
  sleep 1
done
[ -n "$error_ns" ] || { echo "FAIL: chrony did not synchronise in 120 s" >&2; exit 1; }
echo "PASS: chrony synchronised; its error bound is ${error_ns} ns"

status=""
if [ "$error_ns" -le 1000000 ]; then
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
  [ "$faucet" = 401 ] || { echo "FAIL: certification should have the faucet, but an unsigned claim answered '$faucet'" >&2; exit 1; }
  echo "PASS: on a trusted clock the front answers, the server seals ($seals batches), and certification has the faucet"
else
  waited=""
  for _ in $(seq 1 60); do
    waited="$("${compose[@]}" logs --no-color exchange 2>&1 | grep -c launch_waits_for_trusted_clock || true)"
    [ "$waited" -ge 1 ] && break
    sleep 1
  done
  [ "$waited" -ge 1 ] || { echo "FAIL: the clock is over 1 ms but the server did not say it waits" >&2; exit 1; }
  records="$(journal "SELECT count(*) FROM journal")"
  [ "$records" -eq 0 ] || { echo "FAIL: the clock is over 1 ms yet the journal holds $records records" >&2; exit 1; }
  status="$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$port/v1/markets" || true)"
  [ "$status" = 502 ] || { echo "FAIL: the front should have nothing behind it yet, but answered '$status'" >&2; exit 1; }
  echo "PASS: on a clock over 1 ms the server waits to launch, writes nothing, and the front answers 502 (spec 1 Records 7)"
fi
