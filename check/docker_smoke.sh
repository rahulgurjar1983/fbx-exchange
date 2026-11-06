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
export FBX_SECRETS="$work/secrets" FBX_GENERATION="$(openssl rand -hex 16)" FBX_PORT="$port" FBX_TAG="$project"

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

status=""
for _ in $(seq 1 120); do
  status="$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$port/v1/markets" || true)"
  [ "$status" = 200 ] && break
  sleep 1
done
[ "$status" = 200 ] || { echo "FAIL: /v1/markets answered '$status' after 120 s" >&2; exit 1; }
echo "PASS: /v1/markets answers 200"

journal() {
  "${compose[@]}" exec -T postgres psql -U postgres -d journal -tAc "$1"
}

feed="$("${compose[@]}" run --rm --no-deps -T exchange check-feed)" \
  || { echo "FAIL: check-feed could not read Coinbase from inside the image" >&2; exit 1; }
echo "PASS: the image reads the live Coinbase ticker over verified TLS: $feed"

error_ns=""
for _ in $(seq 1 60); do
  error_ns="$(journal "SELECT line::json->'body'->>'error_ns' FROM journal WHERE line LIKE '%\"kind\":\"clock_sample\"%' ORDER BY seq DESC LIMIT 1")"
  [ -n "$error_ns" ] && break
  sleep 1
done
[ -n "$error_ns" ] || { echo "FAIL: no clock sample in 60 s; the server could not read chrony" >&2; exit 1; }
echo "PASS: the server journals chrony's own error bound: ${error_ns} ns"

sleep 30
error_ns="$(journal "SELECT line::json->'body'->>'error_ns' FROM journal WHERE line LIKE '%\"kind\":\"clock_sample\"%' ORDER BY seq DESC LIMIT 1")"
seals="$(journal "SELECT count(*) FROM journal WHERE line LIKE '%\"kind\":\"seal\"%'")"
if [ "$error_ns" -le 1000000 ]; then
  [ "$seals" -ge 1 ] || { echo "FAIL: chrony's error is ${error_ns} ns, within 1 ms, but nothing sealed" >&2; exit 1; }
  echo "PASS: the clock is trusted (${error_ns} ns) and the server sealed $seals batches"
else
  [ "$seals" -eq 0 ] || { echo "FAIL: chrony's error is ${error_ns} ns, over 1 ms, yet $seals batches sealed" >&2; exit 1; }
  echo "PASS: the clock is over 1 ms (${error_ns} ns), so the server sealed nothing (spec 1 Records 7)"
fi
