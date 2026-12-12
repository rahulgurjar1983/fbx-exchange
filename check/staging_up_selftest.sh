#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
bash_exe="$(command -v bash)" || { echo "FAIL: bash is required" >&2; exit 1; }
faked=(docker openssl curl git systemd-run systemctl)
linked=(python3 sha256sum mktemp id mkdir chmod rm mv cmp stat cat tr cut grep sed head tail od ls dirname date)
for script in up wipe stop; do
  [ -f "$root/deploy/staging/$script.sh" ] || { echo "FAIL: deploy/staging/$script.sh is missing" >&2; exit 1; }
done
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
tools() {
  local dir="$1" skip="$2" t real
  mkdir -p "$dir"
  for t in "${faked[@]}"; do
    [ "$t" != "$skip" ] || continue
    if [ "$t" = docker ]; then
      printf '#!%s\necho "docker $*" >> %q\nif [ "$1 $2" = "volume inspect" ]; then [ -s %q ] || exit 1; cat %q; fi\nexit 0\n' \
        "$bash_exe" "$work/calls" "$work/marker" "$work/marker" > "$dir/docker"
    else
      printf '#!%s\necho "%s $*" >> %q\nexit 0\n' "$bash_exe" "$t" "$work/calls" > "$dir/$t"
    fi
    chmod +x "$dir/$t"
  done
  for t in "${linked[@]}"; do
    [ "$t" != "$skip" ] || continue
    real="$(command -v "$t")" || { echo "FAIL: $t is required" >&2; exit 1; }
    ln -s "$real" "$dir/$t"
  done
}
run() {
  local path="$1" project="$2" script="$3"
  shift 3
  : > "$work/calls"
  set +e
  if [ "$project" = - ]; then
    env -i PATH="$path" HOME="$work/home" FBX_STAGING_ROOT="$work/state" "$bash_exe" "$root/deploy/staging/$script.sh" "$@" > "$work/out" 2>&1
  else
    env -i PATH="$path" HOME="$work/home" FBX_STAGING_ROOT="$work/state" COMPOSE_PROJECT_NAME="$project" \
      "$bash_exe" "$root/deploy/staging/$script.sh" "$@" > "$work/out" 2>&1
  fi
  rc=$?
  set -e
}
said() { tr '\n' ' ' < "$work/out" | cut -c1-240; }
marker() { printf '{"fbx.staging.owner":"%s","fbx.staging.chain":"%s","fbx.staging.launched":"%s"}\n' "$1" "$2" "$3" > "$work/marker"; }
no_marker() { : > "$work/marker"; }
compose_calls() { grep -c '^docker compose' "$work/calls" || true; }
tools "$work/all" ""
fails=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fails=$((fails + 1)); }
no_marker
for script in up wipe stop house; do
  [ -f "$root/deploy/staging/$script.sh" ] || continue
  for case in "fbx regtest" "fbx-pilot regtest" "fbx-cert regtest" "staging regtest" "fbx-staging-ci regtest" \
    "fbx-staging regtest" "fbx-staging-check testnet4" "fbx-staging-check-2 regtest" "fbx-staging/../fbx regtest" "FBX-STAGING testnet4"; do
    read -r project chain <<<"$case"
    run "$work/all" "$project" "$script" "$chain"
    if [ "$rc" != 2 ] || ! grep -q '^refused' "$work/out" || [ -s "$work/calls" ]; then
      bad "$script.sh with the project '$project' on $chain: exit $rc, $(said), calls: $(tr '\n' ';' < "$work/calls")"
    else
      pass "$script.sh refuses the project '$project' on $chain before it runs any tool"
    fi
  done
  for chain in mainnet testnet "regtest extra"; do
    run "$work/all" - "$script" $chain
    if [ "$rc" != 2 ] || [ -s "$work/calls" ]; then
      bad "$script.sh with the arguments '$chain': exit $rc, $(said)"
    else
      pass "$script.sh refuses the arguments '$chain' before it runs any tool"
    fi
  done
  for tool in "${faked[@]}" python3 sha256sum mktemp date; do
    tools "$work/without-$script-$tool" "$tool"
    run "$work/without-$script-$tool" - "$script" regtest
    if [ "$rc" != 1 ] || ! grep -q "$tool is required" "$work/out" || [ -s "$work/calls" ]; then
      bad "$script.sh without $tool: exit $rc, $(said), calls: $(tr '\n' ';' < "$work/calls")"
    else
      pass "$script.sh without $tool stops with exit 1 before it runs any tool"
    fi
  done
done
for args in "regtest --sweep" "regtest --bogus" "regtest --abandon --sweep" "regtest --sweep a b"; do
  run "$work/all" - wipe $args
  if [ "$rc" != 2 ] || [ -s "$work/calls" ]; then
    bad "wipe.sh $args: exit $rc, $(said)"
  else
    pass "wipe.sh refuses '$args' before it runs any tool"
  fi
done
now="$(date +%s)"
for script in wipe stop house; do
  for case in "none" "fbx-staging regtest $now" "fbx-staging-check testnet4 $now" "someone-else regtest $now"; do
    read -r owner chain launched <<<"$case"
    if [ "$owner" = none ]; then no_marker; else marker "$owner" "$chain" "$launched"; fi
    run "$work/all" - "$script" regtest
    if [ "$rc" != 2 ] || ! grep -q '^refused' "$work/out" || [ "$(compose_calls)" != 0 ] || grep -qE '^docker (volume rm|rm|stop|kill)' "$work/calls"; then
      bad "$script.sh with the marker '$case': exit $rc, $(said), calls: $(tr '\n' ';' < "$work/calls")"
    else
      pass "$script.sh refuses the marker '$case' before any Compose or removing call"
    fi
  done
done
marker fbx-staging-check regtest "$((now - 25 * 3600))"
run "$work/all" - up regtest
if [ "$rc" != 2 ] || ! grep -q 'older than' "$work/out" || [ "$(compose_calls)" != 0 ]; then
  bad "up.sh with a journal launched 25 h ago: exit $rc, $(said)"
else
  pass "up.sh refuses a journal launched 25 h ago, past the limit, before any Compose call"
fi
marker fbx-staging-check testnet4 "$now"
run "$work/all" - up regtest
if [ "$rc" != 2 ] || [ "$(compose_calls)" != 0 ]; then
  bad "up.sh regtest with a testnet4 marker: exit $rc, $(said)"
else
  pass "up.sh refuses a marker of another chain before any Compose call"
fi
no_marker
ports() {
  local port="$1" mail="$2" want="$3" out
  set +e
  out="$(env -i PATH="$work/all" HOME="$work/home" FBX_STAGING_ROOT="$work/state" FBX_PORT="$port" FBX_MAIL_PORT="$mail" \
    "$bash_exe" -c '. "$1/deploy/staging/lib.sh"; staging_args regtest; echo "$FBX_PORT $FBX_MAIL_PORT"' _ "$root" 2>&1)"
  rc=$?
  set -e
  if [ "$rc" != 0 ] || [ "$out" != "$want" ]; then
    bad "lib.sh with FBX_PORT='$port' FBX_MAIL_PORT='$mail': exit $rc, '$out', not '$want'"
  else
    pass "lib.sh fixes FBX_PORT and FBX_MAIL_PORT to '$want' for the staging projects"
  fi
}
ports 9999 9998 "8080 8025"
ports "" "" "8080 8025"
[ "$fails" = 0 ] || exit 1
