#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
bash_exe="$(command -v bash)" || { echo "FAIL: bash is required" >&2; exit 1; }
faked=(docker openssl curl git systemd-run systemctl)
linked=(python3 sha256sum mktemp id mkdir chmod rm mv cmp stat cat tr cut grep sed head tail od ls dirname date)
for script in up wipe stop extend; do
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
set +e
out="$(env -i PATH="$work/all" HOME="$work/home" FBX_STAGING_ROOT="$work/state" FBX_STAGING_FREE_PORTS=1 \
  FBX_PORT="" FBX_MAIL_PORT="" "$bash_exe" -c '. "$1/deploy/staging/lib.sh"; staging_args regtest; echo "$FBX_PORT $FBX_MAIL_PORT"' \
  _ "$root" 2>&1)"
rc=$?
set -e
if [ "$rc" != 0 ] || [ "$out" != " " ]; then
  bad "lib.sh with FBX_STAGING_FREE_PORTS=1: exit $rc, '$out', not the ports left to Docker"
else
  pass "lib.sh leaves the page and mailbox ports to Docker when FBX_STAGING_FREE_PORTS=1"
fi
origin_bad=(http://name.example.com https://name.example.com/ https://name.example.com:8443
  https://name.example.com/path "https://name.example.com?x=1" https:// https://-bad.example.com
  https://bad-.example.com https://name..example.com https://name.example.com. "https://name example.com")
no_marker
for origin in "${origin_bad[@]}"; do
  : > "$work/calls"
  set +e
  env -i PATH="$work/all" HOME="$work/home" FBX_STAGING_ROOT="$work/state" FBX_STAGING_ORIGIN="$origin" \
    "$bash_exe" "$root/deploy/staging/up.sh" regtest > "$work/out" 2>&1
  rc=$?
  set -e
  if [ "$rc" != 2 ] || ! grep -q '^refused' "$work/out" || [ -s "$work/calls" ]; then
    bad "up.sh with the origin '$origin': exit $rc, $(said), calls: $(tr '\n' ';' < "$work/calls")"
  else
    pass "up.sh refuses the origin '$origin' before it runs any tool"
  fi
done
origin_ok="https://staging.example.test"
for origin in "$origin_ok" "https://a.b" "https://stage-1.example.co.uk"; do
  set +e
  out="$(env -i PATH="$work/all" HOME="$work/home" FBX_STAGING_ROOT="$work/origin-lib" \
    "$bash_exe" -c 'here="$1/deploy/staging"; . "$here/lib.sh"; staging_args regtest; origin_validate "$2"; echo ok' \
    _ "$root" "$origin" 2>&1)"
  rc=$?
  set -e
  if [ "$rc" != 0 ] || [ "$(tr -d '\n' <<<"$out")" != ok ]; then
    bad "origin_validate refuses the hostname '$origin': exit $rc, '$out'"
  else
    pass "origin_validate accepts the hostname '$origin'"
  fi
done
rm -rf "$work/kratos.yml"
set +e
render_out="$(env -i PATH="$work/all" HOME="$work/home" FBX_STAGING_ROOT="$work/render-state" \
  "$bash_exe" -c 'here="$1/deploy/staging"; . "$here/lib.sh"; staging_args regtest; kratos_render "$2" "$3"' \
  _ "$root" "$work/kratos.yml" "$origin_ok" 2>&1)"
rc=$?
set -e
if [ "$rc" != 0 ] || [ ! -f "$work/kratos.yml" ]; then
  bad "kratos_render did not write the rendered config: exit $rc, '$render_out'"
else
  problems=()
  for want in "base_url: $origin_ok/auth/" "default_browser_return_url: $origin_ok/" "- $origin_ok/" \
    "ui_url: $origin_ok/error" "ui_url: $origin_ok/signup" "ui_url: $origin_ok/login" \
    "ui_url: $origin_ok/verify" "ui_url: $origin_ok/settings" "default_browser_return_url: $origin_ok/"; do
    grep -qF -- "$want" "$work/kratos.yml" || problems+=("without '$want'")
  done
  grep -q 'http://127.0.0.1:8080' "$work/kratos.yml" && problems+=("with a loopback URL")
  [ "$(grep -c '^    secure: "true"$' "$work/kratos.yml")" = 1 ] || problems+=("without the session cookie's secure flag")
  grep -q '^cookies:$' "$work/kratos.yml" || problems+=("without the continuity cookies' secure flag")
  grep -q '^  secure: "true"$' "$work/kratos.yml" || problems+=("without the continuity cookies' secure flag")
  if [ "${#problems[@]}" != 0 ]; then
    bad "the rendered Kratos config is ${problems[*]}"
  else
    pass "the rendered Kratos config puts $origin_ok in every base and return URL and makes the cookies secure"
  fi
  if grep -q 'http://127.0.0.1:8080' "$root/deploy/kratos/kratos.yml"; then
    pass "the base Kratos config is still the loopback one"
  else
    bad "kratos_render changed the base deploy/kratos/kratos.yml"
  fi
fi
mkdir -p "$work/real-tools"
ln -sf "$(command -v openssl)" "$work/real-tools/openssl"
rm -f "$work/mail-auth"
set +e
mail_out="$(env -i PATH="$work/real-tools:$work/all" HOME="$work/home" FBX_STAGING_ROOT="$work/mail-state" \
  "$bash_exe" -c 'here="$1/deploy/staging"; . "$here/lib.sh"; staging_args regtest; mail_auth_make "$2"' \
  _ "$root" "$work/mail-auth" 2>&1)"
rc=$?
set -e
mail_one="$(sha256sum "$work/mail-auth" 2>/dev/null | cut -d ' ' -f 1)"
env -i PATH="$work/real-tools:$work/all" HOME="$work/home" FBX_STAGING_ROOT="$work/mail-state" \
  "$bash_exe" -c 'here="$1/deploy/staging"; . "$here/lib.sh"; staging_args regtest; mail_auth_make "$2"' \
  _ "$root" "$work/mail-auth" >/dev/null 2>&1 || true
mail_two="$(sha256sum "$work/mail-auth" 2>/dev/null | cut -d ' ' -f 1)"
if [ "$rc" != 0 ] || [ -z "$mail_one" ] || [ "$mail_one" != "$mail_two" ] || [ -n "$mail_out" ] \
  || [ "$(stat -c %a "$work/mail-auth")" != 600 ] || ! grep -Eq '^fbx:[0-9a-f]{32}$' "$work/mail-auth"; then
  bad "mail_auth_make: exit $rc, output '$mail_out', mode '$(stat -c %a "$work/mail-auth" 2>/dev/null)', content '$(cat "$work/mail-auth" 2>/dev/null)'"
else
  pass "mail_auth_make writes one owner-only password file, keeps it on a second call and prints nothing"
fi
rm -rf "$work/keep"
set +e
keep_out="$(env -i PATH="$work/all" HOME="$work/home" FBX_STAGING_ROOT="$work/keep" \
  "$bash_exe" -c 'here="$1/deploy/staging"; . "$here/lib.sh"; staging_args regtest
    mkdir -p "$state"
    printf "https://first.example.com\n" > "$state/origin"
    printf "one=%s\n" "$(origin_effective)"
    FBX_STAGING_ORIGIN=https://second.example.com
    origin_save "$(origin_effective)"
    unset FBX_STAGING_ORIGIN
    printf "two=%s\n" "$(origin_effective)"
    unset FBX_STAGING_ORIGIN
    rm -f "$state/origin"
    printf "none=%s\n" "$(origin_effective)"' _ "$root" 2>&1)"
rc=$?
set -e
if [ "$rc" != 0 ] || [ "$(tr -d '\n' <<<"$keep_out")" != "one=https://first.example.comtwo=https://second.example.comnone=" ]; then
  bad "an origin is not kept across a second up: exit $rc, '$(tr '\n' ' ' <<<"$keep_out")'"
else
  pass "a stored origin is used by the next up without the variable, and a new one replaces it"
fi
launch_hex="$(printf 'ab%.0s' $(seq 32))"
other_hex="$(printf 'cd%.0s' $(seq 32))"
timers() {
  local dir="$1" t real
  mkdir -p "$dir"
  printf '#!%s\necho "docker $*" >> %q\ncase "$*" in\n  "volume inspect"*) [ -s %q ] || exit 1; cat %q ;;\n  *" psql "*) [ ! -f %q ] || exit 1; cat %q ;;\nesac\nexit 0\n' \
    "$bash_exe" "$work/calls" "$work/marker" "$work/marker" "$work/psql-fails" "$work/psql" > "$dir/docker"
  printf '#!%s\necho "systemd-run $*" >> %q\n[ ! -f %q ] || exit 1\nunit=""; cal=""\nwhile [ "$#" -gt 0 ]; do case "$1" in --unit) unit="$2"; shift ;; --on-calendar) cal="$2"; shift ;; esac; shift; done\n[ ! -f %q ] || [[ "$unit" != *-long ]] || exit 1\necho "$unit|$cal" >> %q\nexit 0\n' \
    "$bash_exe" "$work/calls" "$work/run-fails" "$work/long-run-fails" "$work/armed" > "$dir/systemd-run"
  printf '#!%s\necho "systemctl $*" >> %q\nshift\ncase "$1" in\n  is-active) grep -q "^${3%%.timer}|" %q ;;\n  show) [ ! -f %q ] || exit 0; grep "^${5%%.timer}|" %q | head -n 1 | sed -E "s/^[^|]*\\|(.*)$/{ OnCalendar=\\1 ; next_elapse=x }/" ;;\n  stop) [ ! -f %q ] || { kill -9 "$PPID"; exit 0; }; grep -v "^${2%%.timer}|" %q > %q.n || true; mv %q.n %q ;;\n  *) exit 0 ;;\nesac\n' \
    "$bash_exe" "$work/calls" "$work/armed" "$work/show-wrong" "$work/armed" "$work/die-on-stop" "$work/armed" "$work/armed" "$work/armed" "$work/armed" > "$dir/systemctl"
  chmod +x "$dir/docker" "$dir/systemd-run" "$dir/systemctl"
  for t in openssl curl git "${linked[@]}"; do
    real="$(command -v "$t")" || { echo "FAIL: $t is required" >&2; exit 1; }
    ln -sf "$real" "$dir/$t"
  done
}
timers "$work/timers"
short_unit=fbx-staging-stop-fbx-staging-check
long_unit=fbx-staging-stop-fbx-staging-check-long
launched=$((now - 2 * 3600))
long_cal="$(date -u -d "@$((launched + 168 * 3600))" '+%Y-%m-%d %H:%M:%S UTC')"
short_cal="$(date -u -d "@$((launched + 24 * 3600))" '+%Y-%m-%d %H:%M:%S UTC')"
extend_case() {
  local answer="$1"
  rm -rf "$work/state" "$work/psql-fails" "$work/run-fails" "$work/long-run-fails" "$work/show-wrong" "$work/die-on-stop"
  mkdir -p "$work/state/fbx-staging-check"
  printf '%s\n' "$launch_hex" > "$work/state/fbx-staging-check/launch"
  printf 'regtest\n' > "$work/state/fbx-staging-check/chain"
  marker fbx-staging-check regtest "$launched"
  printf '%s|%s\n' "$short_unit" "$short_cal" > "$work/armed"
  if [ "$answer" = fails ]; then : > "$work/psql-fails"; else printf '%s\n' "$answer" > "$work/psql"; fi
}
short_kept() { grep -q "^$short_unit|$short_cal$" "$work/armed" && ! grep -q "^systemctl --user stop $short_unit.timer" "$work/calls"; }
for case in "none:$launch_hex none" "four:$launch_hex 4" "another-launch:$other_hex 5" "no-answer:fails"; do
  name="${case%%:*}"
  extend_case "${case#*:}"
  run "$work/timers" - extend regtest
  if [ "$rc" = 0 ] || grep -q '^systemd-run' "$work/calls" || ! short_kept || [ -e "$work/state/fbx-staging-check/extended" ]; then
    bad "extend.sh with $name: exit $rc, $(said), calls: $(tr '\n' ';' < "$work/calls")"
  else
    pass "extend.sh with $name (no committed encoding-5 record of this launch) arms nothing and keeps the 24 h timer: exit $rc"
  fi
done
extend_case "$launch_hex 5"
: > "$work/run-fails"
run "$work/timers" - extend regtest
if [ "$rc" = 0 ] || ! short_kept || [ -e "$work/state/fbx-staging-check/extended" ]; then
  bad "extend.sh with systemd-run failing: exit $rc, $(said), calls: $(tr '\n' ';' < "$work/calls")"
else
  pass "extend.sh with systemd-run failing exits $rc and keeps the 24 h timer armed"
fi
extend_case "$launch_hex 5"
: > "$work/show-wrong"
run "$work/timers" - extend regtest
if [ "$rc" = 0 ] || ! short_kept || [ -e "$work/state/fbx-staging-check/extended" ]; then
  bad "extend.sh with the long timer's calendar unread: exit $rc, $(said), calls: $(tr '\n' ';' < "$work/calls")"
else
  pass "extend.sh whose long timer does not show its calendar exits $rc and keeps the 24 h timer armed"
fi
extend_case "$launch_hex 5"
: > "$work/die-on-stop"
run "$work/timers" - extend regtest
if [ "$rc" = 0 ] || ! grep -q "^$long_unit|$long_cal$" "$work/armed" || ! grep -q "^$short_unit|" "$work/armed"; then
  bad "extend.sh killed between arming and stopping: exit $rc, armed: $(tr '\n' ';' < "$work/armed")"
else
  pass "extend.sh killed between arming the 168 h timer and stopping the 24 h one leaves both armed"
fi
rm -f "$work/die-on-stop"
run "$work/timers" - extend regtest
if [ "$rc" != 0 ] || [ "$(grep -c "^$long_unit|" "$work/armed")" != 1 ] || grep -q "^$short_unit|" "$work/armed" \
  || [ "$(cat "$work/state/fbx-staging-check/extended" 2>/dev/null)" != "$((launched + 168 * 3600))" ]; then
  bad "extend.sh run again after the kill: exit $rc, $(said), armed: $(tr '\n' ';' < "$work/armed")"
else
  pass "extend.sh run again after the kill keeps the one 168 h timer, stops the 24 h one and records the extension"
fi
extend_case "$launch_hex 5"
run "$work/timers" - extend regtest
first_run="$(grep -n "^systemd-run .*--unit $long_unit" "$work/calls" | head -n 1 | cut -d: -f1)"
first_stop="$(grep -n "^systemctl --user stop $short_unit.timer" "$work/calls" | head -n 1 | cut -d: -f1)"
if [ "$rc" != 0 ] || [ -z "$first_run" ] || [ -z "$first_stop" ] || [ "$first_run" -ge "$first_stop" ] \
  || ! grep -q "^$long_unit|$long_cal$" "$work/armed" || grep -q "^$short_unit|" "$work/armed" || ! grep -q '168 h' "$work/out"; then
  bad "extend.sh on a switched journal: exit $rc, $(said), calls: $(tr '\n' ';' < "$work/calls")"
else
  pass "extend.sh on a journal holding its encoding-5 record arms the 168 h timer at $long_cal, checks it, then stops the 24 h one"
fi
for case in "switched:$launch_hex 5:$long_unit" "not-switched:$launch_hex 4:-"; do
  IFS=: read -r name answer want <<<"$case"
  extend_case "$answer"
  printf '%s\n' "$((launched + 168 * 3600))" > "$work/state/fbx-staging-check/extended"
  : > "$work/armed"
  set +e
  out="$(env -i PATH="$work/timers" HOME="$work/home" FBX_STAGING_ROOT="$work/state" \
    "$bash_exe" -c 'here="$1/deploy/staging"; . "$here/lib.sh"; staging_args regtest; own_marker; restart_deadline' _ "$root" 2>&1)"
  rc=$?
  set -e
  if [ "$want" = - ]; then
    if [ "$rc" = 0 ] || [ -s "$work/armed" ]; then
      bad "a restart of an extended journal whose newest record is not encoding 5: exit $rc, '$out', armed: $(tr '\n' ';' < "$work/armed")"
    else
      pass "a restart of an extended journal whose newest record is not encoding 5 arms nothing and exits $rc"
    fi
  elif [ "$rc" != 0 ] || ! grep -q "^$want|$long_cal$" "$work/armed" || grep -q "^$short_unit|" "$work/armed"; then
    bad "a restart of an extended, switched journal: exit $rc, '$out', armed: $(tr '\n' ';' < "$work/armed")"
  else
    pass "a restart of an extended, switched journal arms the 168 h timer, not the 24 h one"
  fi
done
before_services() {
  set +e
  out="$(env -i PATH="$work/timers" HOME="$work/home" FBX_STAGING_ROOT="$work/state" \
    "$bash_exe" -c 'here="$1/deploy/staging"; . "$here/lib.sh"; staging_args regtest; own_marker; deadline_before_services' _ "$root" 2>&1)"
  rc=$?
  set -e
}
stack_stopped() { grep -qE '^docker compose .* stop( |$)' "$work/calls"; }
for age in 2 25; do
  extend_case fails
  launched=$((now - age * 3600))
  marker fbx-staging-check regtest "$launched"
  printf '%s\n' "$((launched + 168 * 3600))" > "$work/state/fbx-staging-check/extended"
  : > "$work/armed"
  : > "$work/calls"
  before_services
  first_arm="$(grep -n "^systemd-run .*--unit $short_unit " "$work/calls" | head -n 1 | cut -d: -f1 || true)"
  first_up="$(grep -nE '^docker compose .* up ' "$work/calls" | head -n 1 | cut -d: -f1 || true)"
  fallback_cal="$(sed -n "s/^$short_unit|//p" "$work/armed" | head -n 1)"
  fallback_epoch="$(date -u -d "$fallback_cal" +%s 2>/dev/null || printf 0)"
  if [ "$age" = 2 ]; then fallback_ok=$((fallback_epoch == launched + 24 * 3600)); else fallback_ok=$((fallback_epoch >= now + 24 * 3600 && fallback_epoch <= $(date +%s) + 24 * 3600)); fi
  if [ "$rc" = 0 ] || ! stack_stopped || [ -z "$first_arm" ] || [ -z "$first_up" ] || [ "$first_arm" -ge "$first_up" ] \
    || [ "$fallback_ok" != 1 ]; then
    bad "an extended stack aged $age h with a failed query needs a fallback before postgres: exit $rc, calls: $(tr '\n' ';' < "$work/calls")"
  else
    pass "an extended stack aged $age h arms a fallback before postgres and stops after a failed query"
  fi
done
launched=$((now - 2 * 3600))
for case in "reboot-query-fails:fails:-" "reboot-fallback-arm-fails:$launch_hex 5:run-fails" "reboot-long-arm-fails:$launch_hex 5:long-run-fails"; do
  IFS=: read -r name answer plant <<<"$case"
  extend_case "$answer"
  printf '%s\n' "$((launched + 168 * 3600))" > "$work/state/fbx-staging-check/extended"
  : > "$work/armed"
  : > "$work/calls"
  [ "$plant" = - ] || : > "$work/$plant"
  before_services
  if [ "$rc" = 0 ] || ! stack_stopped || grep -qE '^docker compose .* up .*(exchange|custody)' "$work/calls"; then
    bad "an extended stack after a reboot ($name): exit $rc, '$out', calls: $(tr '\n' ';' < "$work/calls")"
  else
    pass "an extended stack after a reboot ($name) starts neither the exchange nor custody, stops the stack and exits $rc"
  fi
done
extend_case "$launch_hex 5"
printf '%s\n' "$((launched + 168 * 3600))" > "$work/state/fbx-staging-check/extended"
: > "$work/armed"
: > "$work/calls"
before_services
if [ "$rc" != 0 ] || stack_stopped || ! grep -q "^$long_unit|$long_cal$" "$work/armed" || grep -q "^$short_unit|" "$work/armed"; then
  bad "an extended, switched stack after a reboot: exit $rc, '$out', armed: $(tr '\n' ';' < "$work/armed")"
else
  pass "an extended, switched stack after a reboot replaces its fallback with the verified 168 h timer"
fi
extend_case "$launch_hex 4"
: > "$work/armed"
: > "$work/calls"
before_services
if [ "$rc" != 0 ] || ! grep -q "^$short_unit|$short_cal$" "$work/armed" || grep -q ' psql ' "$work/calls"; then
  bad "a stack not extended, before its services: exit $rc, '$out', armed: $(tr '\n' ';' < "$work/armed")"
else
  pass "a stack not extended arms its 24 h timer before any service starts"
fi
marker fbx-staging-check regtest "$((now - 25 * 3600))"
mkdir -p "$work/state/fbx-staging-check"
printf '%s\n' "$((now - 25 * 3600 + 168 * 3600))" > "$work/state/fbx-staging-check/extended"
run "$work/all" - up regtest
if grep -q 'older than' "$work/out"; then
  bad "up.sh refused an extended journal launched 25 h ago: $(said)"
else
  pass "up.sh takes the 168 h limit for an extended journal launched 25 h ago"
fi
marker fbx-staging-check regtest "$((now - 169 * 3600))"
run "$work/all" - up regtest
if [ "$rc" != 2 ] || ! grep -q 'older than' "$work/out" || [ "$(compose_calls)" != 0 ]; then
  bad "up.sh with an extended journal launched 169 h ago: exit $rc, $(said)"
else
  pass "up.sh refuses an extended journal launched 169 h ago, past the 168 h limit, before any Compose call"
fi
rm -rf "$work/state"
[ "$fails" = 0 ] || exit 1
