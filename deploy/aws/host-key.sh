#!/usr/bin/env bash
set -euo pipefail
umask 077
for tool in aws ssh ssh-keyscan ssh-keygen timeout sed sort awk wc date mktemp cat sleep; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
host="${1:?usage: deploy/aws/host-key.sh <host> <instance id> <known_hosts file> <region>}"
instance="${2:?usage: deploy/aws/host-key.sh <host> <instance id> <known_hosts file> <region>}"
known="${3:?usage: deploy/aws/host-key.sh <host> <instance id> <known_hosts file> <region>}"
region="${4:?usage: deploy/aws/host-key.sh <host> <instance id> <known_hosts file> <region>}"
proxy="${FBX_TRY_SSH_PROXY:-}"
if [ -z "$proxy" ] && [ -s "$(dirname "$known")/ssh-proxy" ]; then proxy="$(cat "$(dirname "$known")/ssh-proxy")"; fi
wait_s="${FBX_TRY_KEY_WAIT:-300}"
every="${FBX_TRY_KEY_EVERY:-10}"
end=$(( $(date +%s) + wait_s ))
fresh="$(mktemp)"
trap 'rm -f "$fresh"' EXIT
bound() {
  local left=$(( end - $(date +%s) ))
  [ "$left" -ge 1 ] || left=1
  [ "$left" -lt "$1" ] && echo "$left" || echo "$1"
}
scan_key() {
  if [ -n "$proxy" ]; then
    : > "$fresh"
    timeout "$(bound 60)" ssh -o ProxyCommand="$proxy" -o ControlPath=none -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile="$fresh" -o HashKnownHosts=no -o HostKeyAlgorithms=ssh-ed25519 -o BatchMode=yes -o LogLevel=ERROR -o PubkeyAuthentication=no -o PasswordAuthentication=no -o KbdInteractiveAuthentication=no -o PreferredAuthentications=none -o IdentitiesOnly=yes -o IdentityFile=none "admin@$host" true </dev/null 2>/dev/null || true
    cat "$fresh"
  else
    timeout "$(bound 20)" ssh-keyscan -t ed25519 "$host" 2>/dev/null || true
  fi
}
console_key() {
  timeout "$(bound 30)" aws ec2 get-console-output --region "$region" --instance-id "$instance" --latest --output text --query Output \
    | sed -n 's/.*\(SHA256:[A-Za-z0-9+/]*\) .*(ED25519).*/\1/p' | sort -u
}
scanned=""
printed=""
console_failed=""
while :; do
  [ -n "$scanned" ] || scanned="$(scan_key)"
  if [ ! -s "$known" ] && [ -z "$printed" ]; then
    if printed="$(console_key)"; then
      console_failed=""
    else
      printed=""
      console_failed=" (get-console-output also failed)"
    fi
  fi
  if [ -n "$scanned" ] && { [ -s "$known" ] || [ -n "$printed" ]; }; then break; fi
  if [ "$(date +%s)" -ge "$end" ]; then
    if [ -z "$scanned" ]; then
      echo "the host gave no SSH host key within $wait_s s$console_failed" >&2
    else
      echo "the console printed no ED25519 host key within $wait_s s$console_failed" >&2
    fi
    exit 1
  fi
  sleep "$(bound "$every")"
done
seen="$(ssh-keygen -lf - <<<"$scanned" | awk '{print $2}')"
if [ -s "$known" ]; then
  [ "$(ssh-keygen -lf "$known" | awk '{print $2}')" = "$seen" ] || { echo "the host's key is not the one pinned in $known" >&2; exit 1; }
else
  [ "$(wc -l <<<"$printed")" = 1 ] || { echo "the console prints more than one ED25519 host key: $printed" >&2; exit 1; }
  [ "$seen" = "$printed" ] || { echo "the host's key is not the one its console printed" >&2; exit 1; }
  printf '%s\n' "$scanned" > "$known"
fi
