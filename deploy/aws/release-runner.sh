#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
usage="usage: deploy/aws/release-runner.sh seed | run"
[ "$#" = 1 ] || { echo "$usage" >&2; exit 2; }
for tool in aws awk bash cat date dirname grep mkdir mktemp python3 rm sort ssh tail; do command -v "$tool" >/dev/null || { echo "release-runner: $tool is required" >&2; exit 1; }; done
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
pilot_account=688090942172
region=us-east-1
profile=fbx-pilot
store="s3://fbx-pilot-release-$pilot_account-$region-an"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
logs="${FBX_DEPLOY_LOGS:-$HOME/.local/state/fbx-deploy}"
inputs=(pilot-exchange-known_hosts pilot-invites pilot-recovery-recipients pilot-ses-smtp.yml try-host-ssh)
kept_rollouts=3
kept_files=(pilot-page-releases.jsonl pilot-smoke-not-exercised)
say() { echo "release-runner: $*"; }
stop() { echo "release-runner: STOP: $*" >&2; exit 1; }
copy() { aws s3 cp --only-show-errors "$@"; }

seed() {
  local account name id
  export AWS_PROFILE="${AWS_PROFILE:-$profile}"
  account="$(aws sts get-caller-identity --query Account --output text)"
  [ "$account" = "$pilot_account" ] || stop "these AWS credentials are account $account, not the pilot's $pilot_account"
  for name in "${inputs[@]}"; do [ -s "$config/$name" ] || stop "$config/$name is missing or empty"; done
  work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  bash "$here/pilot-tf.sh" output -json > "$work/pilot-outputs.json"
  copy "$work/pilot-outputs.json" "$store/inputs/pilot-outputs.json"
  for name in "${inputs[@]}"; do copy "$config/$name" "$store/inputs/$name"; done
  [ ! -s "$config/pilot-launch-terms.json" ] || copy "$config/pilot-launch-terms.json" "$store/inputs/pilot-launch-terms.json"
  for name in late-checks upgrade-check-requests; do [ ! -f "$logs/$name" ] || copy "$logs/$name" "$store/state/logs/$name"; done
  for name in "${kept_files[@]}"; do [ ! -f "$config/$name" ] || copy "$config/$name" "$store/state/config/$name"; done
  for id in $(rollouts_here); do keep_rollout "$id"; done
  say "the inputs a hosted release needs are in the release bucket: ${inputs[*]} pilot-outputs.json"
}
rollouts_here() {
  local file
  for file in "$config"/pilot-rollout-auto-*.jsonl; do
    [ -f "$file" ] || continue
    file="${file##*/pilot-rollout-}"
    echo "${file%.jsonl}"
  done | sort | tail -n "$kept_rollouts"
}
keep_rollout() {
  [ ! -d "$config/pilot-rollout-$1" ] || copy --recursive "$config/pilot-rollout-$1" "$store/state/config/pilot-rollout-$1" || return "$?"
  [ ! -f "$config/rollout-$1.txt" ] || copy "$config/rollout-$1.txt" "$store/state/config/rollout-$1.txt" || return "$?"
  copy "$config/pilot-rollout-$1.jsonl" "$store/state/config/pilot-rollout-$1.jsonl"
}

fetch() {
  local name ids id
  copy --recursive "$store/inputs/" "$config/" 2>> "$private" || stop "the release bucket did not give the inputs"
  for name in "${inputs[@]}" pilot-outputs.json; do [ -s "$config/$name" ] || stop "the release bucket holds no $name; run deploy/aws/release-runner.sh seed on the owner's box"; done
  copy --recursive "$store/state/logs/" "$logs/" --exclude 'auto-*' --exclude 'images-ahead-*' 2>> "$private" || stop "the release bucket did not give the last run's state"
  ids="$(aws s3 ls "$store/state/config/" 2>> "$private" | awk '{ print $NF }' | { grep -E '^pilot-rollout-auto-[a-z0-9-]+\.jsonl$' || true; } | sort | tail -n "$kept_rollouts")" || stop "the release bucket did not list the last rollouts"
  for id in $ids; do
    id="${id%.jsonl}"
    copy "$store/state/config/$id.jsonl" "$config/$id.jsonl" 2>> "$private" || stop "the release bucket did not give the record of a rollout"
    copy --recursive "$store/state/config/$id/" "$config/$id/" 2>> "$private" || stop "the release bucket did not give the record of a rollout"
  done
  copy --recursive "$store/state/config/" "$config/" --exclude "*" --include "${kept_files[0]}" --include "${kept_files[1]}" 2>> "$private" || stop "the release bucket did not give the last run's state"
  export FBX_PILOT_OUTPUTS="$config/pilot-outputs.json"
}
tunnel() {
  local instance
  ip="$(bash "$here/pilot-tf.sh" output -raw exchange_public_ip 2>> "$private")" || stop "the outputs name no exchange host"
  echo "::add-mask::$ip"
  instance="$(aws ec2 describe-instances --region "$region" --filters Name=tag:Name,Values=fbx-pilot-exchange Name=instance-state-name,Values=running --query 'Reservations[].Instances[].InstanceId' --output text 2>> "$private")" || stop "AWS did not name the exchange host"
  [[ "$instance" =~ ^i-[0-9a-f]+$ ]] || stop "there is not one running exchange host"
  printf 'aws ec2-instance-connect open-tunnel --profile %s --region %s --instance-id %s\n' "$profile" "$region" "$instance" > "$config/ssh-proxy"
  mkdir -p "$HOME/.ssh"
  printf 'Host %s\n  ProxyCommand %s\n  ControlMaster no\n  ControlPath %s/.ssh/release-%%C\n' "$ip" "$(cat "$config/ssh-proxy")" "$HOME" > "$HOME/.ssh/config"
  ssh -f -N -o ControlMaster=yes -o UserKnownHostsFile="$config/pilot-exchange-known_hosts" -o StrictHostKeyChecking=yes -o BatchMode=yes -o IdentitiesOnly=yes \
    -o ConnectTimeout=30 -o ServerAliveInterval=15 -o ServerAliveCountMax=4 -i "$config/try-host-ssh" "admin@$ip" < /dev/null > /dev/null 2>> "$private" || stop "the exchange host did not answer through the tunnel"
}
finish() {
  local rc=$? lost=no id name
  set +e
  if [ -n "$ip" ]; then ssh -O exit "admin@$ip" > /dev/null 2>&1; fi
  if [ "$fetched" = yes ]; then
    for id in $(rollouts_here); do keep_rollout "$id" 2>> "$private" || lost=yes; done
    for name in "${kept_files[@]}"; do [ ! -f "$config/$name" ] || copy "$config/$name" "$store/state/config/$name" 2>> "$private" || lost=yes; done
    copy --recursive "$logs/" "$store/state/logs/" 2>> "$private" || lost=yes
  fi
  rm -rf "$work" "$HOME/.aws/credentials" "$HOME/.ssh/config" "$config"
  if [ "$lost" = yes ]; then
    echo "release-runner: STOP: the records of this run did not all reach the release bucket" >&2
    [ "$rc" != 0 ] || rc=1
  fi
  exit "$rc"
}
run() {
  local rc=0
  [ "${GITHUB_ACTIONS:-}" = true ] && [ "${GITHUB_REF:-}" = refs/heads/main ] || stop "run is for the hosted job of deploy-pilot.yml on main"
  [ ! -e "$config/pilot.tfvars" ] || stop "this box holds the owner's own configuration; run is for a hosted runner alone"
  mkdir -p "$config" "$logs"
  private="$logs/runner-$(date -u +%Y%m%d-%H%M%S).log"
  work="$(mktemp -d)"
  ip=""
  fetched=no
  trap finish EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
  python3 -m venv "$work/venv" >> "$private" 2>&1 || stop "python3 made no virtual environment"
  "$work/venv/bin/pip" install --quiet --disable-pip-version-check --require-hashes -r "$root/check/ci-deploy-requirements.txt" >> "$private" 2>&1 || stop "Ansible did not install from its pinned hashes"
  export PATH="$work/venv/bin:$PATH"
  bash "$here/github-aws-login.sh" fbx-pilot-release || stop "there is no release role for this job"
  export AWS_PROFILE="$profile"
  unset ACTIONS_ID_TOKEN_REQUEST_TOKEN ACTIONS_ID_TOKEN_REQUEST_URL
  fetch
  fetched=yes
  tunnel
  say "the inputs are here and the host answers through the tunnel"
  export FBX_SHOWN_LOGS="the release bucket, state/logs"
  export FBX_BUILD_CACHE="type=s3,region=$region,bucket=${store#s3://},prefix=cache/"
  bash "$here/auto-deploy.sh" || rc=$?
  bash "$here/pilot-feedback-watch.sh" || rc=$?
  exit "$rc"
}

case "$1" in
  seed) seed ;;
  run) run ;;
  *) echo "$usage" >&2; exit 2 ;;
esac
