#!/usr/bin/env bash
set -euo pipefail
for tool in ssh-keygen mktemp grep sed date; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
root="$(cd "$(dirname "$0")/.." && pwd)"
script="$root/deploy/aws/host-key.sh"
[ -x "$script" ] || { echo "FAIL: $script is missing" >&2; exit 1; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
ssh-keygen -q -t ed25519 -N '' -f "$work/real" -C h
ssh-keygen -q -t ed25519 -N '' -f "$work/other" -C h
real_fp="$(ssh-keygen -lf "$work/real.pub" | awk '{print $2}')"
other_fp="$(ssh-keygen -lf "$work/other.pub" | awk '{print $2}')"
mkdir "$work/bin"
cat > "$work/bin/ssh-keyscan" <<'STUB'
#!/usr/bin/env bash
n=$(( $(cat "$STUB_DIR/scans" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$STUB_DIR/scans"
[ -z "${STUB_SCAN_SLEEP:-}" ] || sleep "$STUB_SCAN_SLEEP"
[ "$n" -gt "${STUB_SCAN_AFTER:-0}" ] || exit 1
printf '%s %s\n' "${@: -1}" "$(cut -d' ' -f1,2 "$STUB_DIR/real.pub")"
STUB
cat > "$work/bin/aws" <<'STUB'
#!/usr/bin/env bash
n=$(( $(cat "$STUB_DIR/consoles" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$STUB_DIR/consoles"
region=""; while [ $# -gt 0 ]; do case "$1" in --region) region="$2" ;; --region=*) region="${1#--region=}" ;; esac; shift; done
[ "$region" = "$STUB_REGION" ] || { echo "no such instance in region $region" >&2; exit 254; }
[ -z "${STUB_AWS_SLEEP:-}" ] || sleep "$STUB_AWS_SLEEP"
[ "$n" -ne "${STUB_AWS_FAIL_AT:-0}" ] && [ -z "${STUB_AWS_FAIL_ALWAYS:-}" ] || { echo "throttled" >&2; exit 255; }
[ "$n" -gt "${STUB_CONSOLE_AFTER:-0}" ] || { echo "booting"; exit 0; }
echo "<14>Nov  8 cloud-init: 256 ${STUB_CONSOLE_FP} root@ip (ED25519)"
STUB
cat > "$work/bin/ssh" <<'STUB'
#!/usr/bin/env bash
sleep "${STUB_SSH_SLEEP:-0}"
if [ -n "${STUB_SSH_KEY:-}" ] && [[ "$*" == *"-o ProxyCommand=tunnel to the host "* ]] && [[ "$*" == *"-o ControlPath=none "* ]]; then
  file="$(sed -nE 's/.*-o UserKnownHostsFile=([^ ]+) .*/\1/p' <<<"$*")"
  printf 'cert.example %s\n' "$(cut -d' ' -f1,2 "$STUB_SSH_KEY")" >> "$file"
fi
exit 255
STUB
chmod 755 "$work/bin/ssh-keyscan" "$work/bin/aws" "$work/bin/ssh"
export STUB_DIR="$work" PATH="$work/bin:$PATH" FBX_TRY_KEY_EVERY=1 STUB_REGION=xx-test-1
unset FBX_TRY_SSH_PROXY
fresh() { rm -f "$work/scans" "$work/consoles" "$work/known"; }
calls() { cat "$work/$1" 2>/dev/null || echo 0; }

fresh
STUB_SCAN_AFTER=2 STUB_CONSOLE_AFTER=2 STUB_AWS_FAIL_AT=1 STUB_CONSOLE_FP="$real_fp" FBX_TRY_KEY_WAIT=30 \
  "$script" cert.example i-1 "$work/known" xx-test-1 >/dev/null 2>"$work/err" || { echo "FAIL: a host that boots slowly and a console call that fails once were not waited out: $(cat "$work/err")" >&2; exit 1; }
[ "$(ssh-keygen -lf "$work/known" | awk '{print $2}')" = "$real_fp" ] || { echo "FAIL: the console's key was not pinned" >&2; exit 1; }
[ "$(stat -c %a "$work/known")" = 600 ] || { echo "FAIL: the pin is not owner-only" >&2; exit 1; }

fresh
rc=0; STUB_CONSOLE_FP="$other_fp" FBX_TRY_KEY_WAIT=30 "$script" cert.example i-1 "$work/known" xx-test-1 >/dev/null 2>"$work/err" || rc=$?
[ "$rc" = 1 ] && grep -q "not the one its console printed" "$work/err" && [ ! -e "$work/known" ] \
  || { echo "FAIL: a key other than the console's was not refused ($rc): $(cat "$work/err")" >&2; exit 1; }

fresh
start=$(date +%s)
rc=0; STUB_SCAN_AFTER=999 STUB_CONSOLE_FP="$real_fp" FBX_TRY_KEY_WAIT=3 "$script" cert.example i-1 "$work/known" xx-test-1 >/dev/null 2>"$work/err" || rc=$?
took=$(( $(date +%s) - start ))
[ "$rc" = 1 ] && grep -q "gave no SSH host key within 3 s" "$work/err" && [ "$took" -le 6 ] \
  || { echo "FAIL: a host with no key did not fail by name within the wait ($rc, ${took}s): $(cat "$work/err")" >&2; exit 1; }

fresh
rc=0; STUB_CONSOLE_AFTER=999 STUB_CONSOLE_FP="$real_fp" FBX_TRY_KEY_WAIT=3 "$script" cert.example i-1 "$work/known" xx-test-1 >/dev/null 2>"$work/err" || rc=$?
[ "$rc" = 1 ] && grep -q "console printed no ED25519 host key within 3 s" "$work/err" \
  || { echo "FAIL: a console with no key did not fail by name ($rc): $(cat "$work/err")" >&2; exit 1; }

fresh
printf 'cert.example %s\n' "$(cut -d' ' -f1,2 "$work/real.pub")" > "$work/known"
STUB_CONSOLE_FP="$other_fp" FBX_TRY_KEY_WAIT=30 "$script" cert.example i-1 "$work/known" xx-test-1 >/dev/null 2>"$work/err" \
  || { echo "FAIL: the pinned key was refused: $(cat "$work/err")" >&2; exit 1; }
[ "$(calls consoles)" = 0 ] || { echo "FAIL: a pinned host still read the console" >&2; exit 1; }

printf 'cert.example %s\n' "$(cut -d' ' -f1,2 "$work/other.pub")" > "$work/known"
rc=0; FBX_TRY_KEY_WAIT=30 STUB_CONSOLE_FP="$real_fp" "$script" cert.example i-1 "$work/known" xx-test-1 >/dev/null 2>"$work/err" || rc=$?
[ "$rc" = 1 ] && grep -q "not the one pinned" "$work/err" \
  || { echo "FAIL: a key other than the pin was not refused ($rc)" >&2; exit 1; }

fresh
start=$(date +%s)
rc=0; STUB_SCAN_SLEEP=30 STUB_CONSOLE_FP="$real_fp" FBX_TRY_KEY_WAIT=3 "$script" cert.example i-1 "$work/known" xx-test-1 >/dev/null 2>"$work/err" || rc=$?
took=$(( $(date +%s) - start ))
[ "$rc" = 1 ] && [ "$took" -le 6 ] || { echo "FAIL: a key scan that hangs ran past the 3 s wait ($rc, ${took}s)" >&2; exit 1; }

fresh
rc=0; STUB_AWS_FAIL_ALWAYS=1 STUB_CONSOLE_FP="$real_fp" FBX_TRY_KEY_WAIT=3 "$script" cert.example i-1 "$work/known" xx-test-1 >/dev/null 2>"$work/err" || rc=$?
[ "$rc" = 1 ] && grep -q "get-console-output also failed" "$work/err" \
  || { echo "FAIL: a console call that keeps failing was not named ($rc): $(cat "$work/err")" >&2; exit 1; }

fresh
rc=0; STUB_AWS_FAIL_AT=1 STUB_CONSOLE_AFTER=999 STUB_CONSOLE_FP="$real_fp" FBX_TRY_KEY_WAIT=3 "$script" cert.example i-1 "$work/known" xx-test-1 >/dev/null 2>"$work/err" || rc=$?
[ "$rc" = 1 ] && grep -q "console printed no ED25519 host key" "$work/err" && ! grep -q "also failed" "$work/err" \
  || { echo "FAIL: one failed console call was blamed after later calls answered ($rc): $(cat "$work/err")" >&2; exit 1; }

fresh
start=$(date +%s)
rc=0; STUB_AWS_SLEEP=30 STUB_CONSOLE_FP="$real_fp" FBX_TRY_KEY_WAIT=3 "$script" cert.example i-1 "$work/known" xx-test-1 >/dev/null 2>"$work/err" || rc=$?
took=$(( $(date +%s) - start ))
[ "$rc" = 1 ] && [ "$took" -le 6 ] || { echo "FAIL: a console call that hangs ran past the 3 s wait ($rc, ${took}s)" >&2; exit 1; }

fresh
start=$(date +%s)
rc=0; FBX_TRY_SSH_PROXY="relay %h %p" STUB_SSH_SLEEP=30 STUB_CONSOLE_FP="$real_fp" FBX_TRY_KEY_WAIT=3 "$script" cert.example i-1 "$work/known" xx-test-1 >/dev/null 2>"$work/err" || rc=$?
took=$(( $(date +%s) - start ))
[ "$rc" = 1 ] && grep -q "gave no SSH host key" "$work/err" && [ "$took" -le 6 ] || { echo "FAIL: a relayed scan that hangs ran past the 3 s wait ($rc, ${took}s)" >&2; exit 1; }

printf 'cert.example %s\n' "$(cut -d' ' -f1,2 "$work/real.pub")" > "$work/known"
echo "tunnel to the host" > "$work/ssh-proxy"
STUB_SSH_KEY="$work/real.pub" FBX_TRY_KEY_WAIT=3 "$script" cert.example i-1 "$work/known" xx-test-1 >/dev/null 2>"$work/err" || { echo "FAIL: a pinned host was not checked through the proxy the file beside its known_hosts names: $(cat "$work/err")" >&2; exit 1; }
if STUB_SSH_KEY="$work/other.pub" FBX_TRY_KEY_WAIT=3 "$script" cert.example i-1 "$work/known" xx-test-1 >/dev/null 2>"$work/err"; then echo "FAIL: another key seen through the proxy was taken" >&2; exit 1; fi
grep -q "not the one pinned" "$work/err" || { echo "FAIL: another key seen through the proxy was not named: $(cat "$work/err")" >&2; exit 1; }

echo "PASS: host-key.sh waits out a booting host and a failed console call, pins the console's key owner-only, refuses another key, fails by name within its wait even when a scan, a relayed scan or a console call hangs, reads the console in the region it is given, names a console call that keeps failing and only then, and checks a pinned host without the console"
