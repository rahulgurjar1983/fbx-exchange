#!/usr/bin/env bash
set -euo pipefail
umask 077
for tool in aws python3 shred mktemp; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
pilot_account=688090942172
user=fbx-pilot-ses-smtp
here="$(cd "$(dirname "$0")" && pwd)"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || { echo "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot" >&2; exit 1; }
mkdir -p "$config"
dir="$(mktemp -d)"
raw="$dir/access-key.json"
cleanup() {
  if [ -e "$raw" ]; then shred -u "$raw"; fi
  rm -rf "$dir"
}
trap cleanup EXIT
printf '%s\n' "$dir" > "$config/pilot-ses-key.dir"
aws iam create-access-key --user-name "$user" --output json > "$raw"
digest="$(python3 -I -c 'import hashlib, json, sys; print(hashlib.sha256(json.load(open(sys.argv[1]))["AccessKey"]["AccessKeyId"].encode()).hexdigest())' "$raw")"
echo "key_sha256 $digest"
python3 -I "$here/ses-smtp-password.py" "$config/pilot-ses-smtp.yml" --sha256 "$config/pilot-ses-key.sha256" < "$raw" >/dev/null
cleanup
trap - EXIT
[ ! -e "$dir" ] || { echo "FAIL: $dir is still there" >&2; exit 1; }
echo "written $config/pilot-ses-smtp.yml; removed $dir"
