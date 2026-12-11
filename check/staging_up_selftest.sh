#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
bash_exe="$(command -v bash)" || { echo "FAIL: bash is required" >&2; exit 1; }
faked=(docker openssl python3 curl git)
linked=(sha256sum mktemp id mkdir chmod rm mv cmp stat cat tr cut grep sed head tail od ls dirname)
for script in up wipe; do
  [ -f "$root/deploy/staging/$script.sh" ] || { echo "FAIL: deploy/staging/$script.sh is missing" >&2; exit 1; }
done
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
tools() {
  local dir="$1" skip="$2" t real
  mkdir -p "$dir"
  for t in "${faked[@]}"; do
    [ "$t" != "$skip" ] || continue
    printf '#!%s\necho "%s $*" >> %q\nexit 0\n' "$bash_exe" "$t" "$work/calls" > "$dir/$t"
    chmod +x "$dir/$t"
  done
  for t in "${linked[@]}"; do
    [ "$t" != "$skip" ] || continue
    real="$(command -v "$t")" || { echo "FAIL: $t is required" >&2; exit 1; }
    ln -s "$real" "$dir/$t"
  done
}
run() {
  local path="$1" project="$2" script="$3" chain="$4"
  : > "$work/calls"
  set +e
  env -i PATH="$path" HOME="$work/home" FBX_STAGING_ROOT="$work/state" COMPOSE_PROJECT_NAME="$project" \
    "$bash_exe" "$root/deploy/staging/$script.sh" $chain > "$work/out" 2>&1
  rc=$?
  set -e
}
said() { tr '\n' ' ' < "$work/out" | cut -c1-240; }
tools "$work/all" ""
fails=0
for script in up wipe; do
  for project in fbx fbx-pilot fbx-cert staging fbx-stagingx "fbx-staging/../fbx" "fbx-staging -p fbx" "FBX-STAGING"; do
    run "$work/all" "$project" "$script" regtest
    if [ "$rc" != 2 ] || ! grep -q '^refused' "$work/out" || [ -s "$work/calls" ]; then
      echo "FAIL $script.sh with the project '$project': exit $rc, $(said), calls: $(tr '\n' ';' < "$work/calls")"
      fails=$((fails + 1))
    else
      echo "PASS $script.sh refuses the project '$project' before it runs any tool"
    fi
  done
  for chain in mainnet testnet "regtest extra"; do
    run "$work/all" fbx-staging "$script" "$chain"
    if [ "$rc" != 2 ] || [ -s "$work/calls" ]; then
      echo "FAIL $script.sh with the chain '$chain': exit $rc, $(said)"
      fails=$((fails + 1))
    else
      echo "PASS $script.sh refuses the chain '$chain' before it runs any tool"
    fi
  done
  for tool in "${faked[@]}" sha256sum mktemp; do
    tools "$work/without-$script-$tool" "$tool"
    run "$work/without-$script-$tool" fbx-staging "$script" regtest
    if [ "$rc" != 1 ] || ! grep -q "$tool is required" "$work/out" || [ -s "$work/calls" ]; then
      echo "FAIL $script.sh without $tool: exit $rc, $(said), calls: $(tr '\n' ';' < "$work/calls")"
      fails=$((fails + 1))
    else
      echo "PASS $script.sh without $tool stops with exit 1 before it runs any tool"
    fi
  done
done
[ "$fails" = 0 ] || exit 1
