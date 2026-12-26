#!/usr/bin/env bash
set -euo pipefail

command -v jq >/dev/null || { echo "jq is required" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd -P)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mirror='https://mirror.gcr.io'

mkdir -p "$work/bin" "$work/bare"
for tool in bash env cat tee mv rm jq; do ln -s "$(command -v "$tool")" "$work/bin/$tool"; done
for tool in bash env cat tee mv rm; do ln -s "$(command -v "$tool")" "$work/bare/$tool"; done
cat >"$work/bin/sudo" <<'SH'
#!/usr/bin/env bash
echo "$*" >>"$FAKE_LOG"
exec "$@"
SH
cat >"$work/bin/systemctl" <<'SH'
#!/usr/bin/env bash
echo "systemctl $*" >>"$FAKE_LOG"
[ "$*" = "restart docker" ] || exit 3
[ -n "${FAKE_NO_RELOAD:-}" ] || cp "$FBX_DOCKER_DAEMON_JSON" "$FAKE_LIVE"
SH
cat >"$work/bin/docker" <<'SH'
#!/usr/bin/env bash
[ "$*" = "info --format {{json .RegistryConfig.Mirrors}}" ] || exit 3
[ -s "$FAKE_LIVE" ] || { echo '[]'; exit 0; }
jq -c '[(.["registry-mirrors"] // [])[] | . + "/"]' "$FAKE_LIVE"
SH
ln -s "$(command -v cp)" "$work/bin/cp"
chmod +x "$work/bin/sudo" "$work/bin/systemctl" "$work/bin/docker"
for tool in sudo systemctl docker cp; do ln -s "$work/bin/$tool" "$work/bare/$tool"; done

run() {
  local dir="$1" path="$2"; shift 2
  rm -f "$dir/log" "$dir/live"
  env -i PATH="$path" FAKE_LOG="$dir/log" FAKE_LIVE="$dir/live" FBX_DOCKER_DAEMON_JSON="$dir/daemon.json" "$@" \
    "$here/ci_docker_mirror.sh" >"$dir/out" 2>&1
}

mkdir "$work/kept"
printf '%s\n' '{"exec-opts":["native.cgroupdriver=cgroupfs"],"cgroup-parent":"/actions_job"}' >"$work/kept/daemon.json"
run "$work/kept" "$work/bin" || { echo "FAIL: ci_docker_mirror.sh failed on a runner's daemon.json: $(cat "$work/kept/out")" >&2; exit 1; }
got="$(jq -cS . "$work/kept/daemon.json")"
want="$(jq -cnS --arg m "$mirror" '{"exec-opts":["native.cgroupdriver=cgroupfs"],"cgroup-parent":"/actions_job","registry-mirrors":[$m]}')"
[ "$got" = "$want" ] || { echo "FAIL: ci_docker_mirror.sh wrote $got, not the runner's settings plus the mirror $want" >&2; exit 1; }
grep -qx "systemctl restart docker" "$work/kept/log" || { echo "FAIL: ci_docker_mirror.sh did not restart Docker: $(cat "$work/kept/log")" >&2; exit 1; }
grep -qF "PASS: Docker pulls from Docker Hub through $mirror" "$work/kept/out" \
  || { echo "FAIL: ci_docker_mirror.sh did not say which mirror Docker now pulls through: $(cat "$work/kept/out")" >&2; exit 1; }

mkdir "$work/none"
run "$work/none" "$work/bin" || { echo "FAIL: ci_docker_mirror.sh failed with no daemon.json: $(cat "$work/none/out")" >&2; exit 1; }
got="$(jq -c . "$work/none/daemon.json")"
[ "$got" = "{\"registry-mirrors\":[\"$mirror\"]}" ] || { echo "FAIL: ci_docker_mirror.sh wrote $got with no daemon.json, not the mirror alone" >&2; exit 1; }

mkdir "$work/stale"
printf '{}\n' >"$work/stale/daemon.json"
rc=0
run "$work/stale" "$work/bin" FAKE_NO_RELOAD=1 || rc=$?
[ "$rc" != 0 ] || { echo "FAIL: ci_docker_mirror.sh passed although Docker did not report the mirror after its restart: $(cat "$work/stale/out")" >&2; exit 1; }
grep -qF "$mirror" "$work/stale/out" || { echo "FAIL: ci_docker_mirror.sh refused without naming the mirror Docker did not report: $(cat "$work/stale/out")" >&2; exit 1; }

mkdir "$work/nojq"
printf '{}\n' >"$work/nojq/daemon.json"
rc=0
run "$work/nojq" "$work/bare" || rc=$?
[ "$rc" != 0 ] || { echo "FAIL: ci_docker_mirror.sh passed with no jq on PATH" >&2; exit 1; }
grep -qF "jq" "$work/nojq/out" || { echo "FAIL: ci_docker_mirror.sh refused without naming jq: $(cat "$work/nojq/out")" >&2; exit 1; }
[ "$(cat "$work/nojq/daemon.json")" = "{}" ] || { echo "FAIL: ci_docker_mirror.sh changed daemon.json with no jq on PATH" >&2; exit 1; }

echo "PASS: ci_docker_mirror.sh keeps the runner's Docker settings, adds $mirror as Docker Hub's pull-through mirror, restarts Docker and fails unless Docker reports the mirror, and fails with no jq"
