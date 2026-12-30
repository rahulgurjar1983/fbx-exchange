#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in aws bash cmp curl date docker git grep mktemp python3 sed sh sha256sum ssh tail tar tr; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
usage="usage: deploy/aws/page-release.sh <commit>"
[ "$#" = 1 ] || { echo "$usage" >&2; exit 1; }
pilot_account=688090942172
domain=pilot.fbatchex.com
ssh_connect_s=30
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
log="$config/pilot-page-releases.jsonl"
refuse() { echo "FAIL page-release: $*" >&2; exit 1; }
account="$(aws sts get-caller-identity --query Account --output text)"
[ "$account" = "$pilot_account" ] || refuse "these AWS credentials are account $account, not the pilot's $pilot_account; use AWS_PROFILE=fbx-pilot"
git -C "$root" fetch -q origin || refuse "git fetch origin failed"
commit="$(git -C "$root" rev-parse --verify --quiet "$1^{commit}")" || refuse "$1 is not a commit in $root"
git -C "$root" merge-base --is-ancestor "$commit" refs/remotes/origin/main || refuse "$commit is not on origin/main"
ip="$(bash "$here/pilot-tf.sh" output -raw exchange_public_ip)"
instance="$(aws ec2 describe-instances --region us-east-1 --filters Name=tag:Name,Values=fbx-pilot-exchange Name=instance-state-name,Values=running --query 'Reservations[].Instances[].InstanceId' --output text)"
[[ "$instance" =~ ^i-[0-9a-f]+$ ]] || refuse "not one running exchange host: $instance"
bash "$here/host-key.sh" "$ip" "$instance" "$config/pilot-exchange-known_hosts" us-east-1 || refuse "host-key.sh could not pin the exchange host's key"
host() {
  local script="$1" out
  shift
  out="$(ssh -o UserKnownHostsFile="$config/pilot-exchange-known_hosts" -o StrictHostKeyChecking=yes -o BatchMode=yes -o IdentitiesOnly=yes \
    -o ConnectTimeout="$ssh_connect_s" -i "$config/try-host-ssh" "admin@$ip" sudo -n bash -s -- "$@" < "$here/rollout/host/$script.sh")" || { printf '%s\n' "$out" >&2; return 1; }
  [ "$(tail -n 1 <<<"$out")" = DONE ] || { printf '%s\n' "$out" >&2; return 1; }
  printf '%s\n' "$out"
}
owner="page-release-$(date -u +%Y%m%d%H%M%S)-$$"
locked=no
work="$(mktemp -d)"
cleanup() {
  rm -rf "$work"
  if [ "$locked" = yes ] && ! host lock drop "$owner" >/dev/null; then echo "page-release: the host lock $owner was not dropped; drop it by hand (docs/pilot-runbook.md)" >&2; fi
}
trap cleanup EXIT
changing=no
interrupted() {
  if [ "$changing" = yes ]; then
    locked=no
    echo "page-release: interrupted while the front was changing; the host lock $owner stays held, as the host is in an unknown state; the owner decides and drops it by hand (docs/pilot-runbook.md)" >&2
  else
    echo "page-release: interrupted before anything changed on the host; the host lock is dropped" >&2
  fi
  exit "$1"
}
trap 'interrupted 130' INT
trap 'interrupted 143' TERM
host lock take "$owner" >/dev/null || refuse "the host lock is held, so a full rollout or another page release is open; nothing changed"
locked=yes
said() { sed -nE "s/^PAGE $1 (.*)$/\1/p" <<<"$facts" | head -n 1; }
facts="$(host page facts)" || refuse "the host's page.sh facts did not finish"
read -r _ exchange_commit <<<"$(said exchange)"
read -r front_ref page_commit <<<"$(said front)"
previous="$(said env)"
for name in exchange_commit page_commit; do
  [[ "${!name:-}" =~ ^[0-9a-f]{40}$ ]] || refuse "the host's ${name%_commit} image names no commit in its revision label: ${!name:-none}"
done
[[ "$front_ref" =~ ^[a-z0-9][a-z0-9.:/-]*/fbx-front@sha256:[0-9a-f]{64}$ ]] || refuse "fbx-front-1 runs $front_ref, not an fbx-front image named by its digest"
[ "$(said unit)" = "reads /opt/fbx/page.env" ] || refuse "the host's unit fbx-pilot does not read /opt/fbx/page.env, so a restart would put the old page back; roll out a commit that holds the page release first (deploy/aws/pilot-rollout.sh)"
rc=0
answer="$(cd "$root" && bash check/ci_release_evidence.sh page "$commit" "$exchange_commit" "$page_commit" 2>&1)" || rc=$?
case "$rc" in
  0) echo "$answer" ;;
  3) echo "FAIL page-release: $answer" >&2; echo "FAIL page-release: use the full rollout (deploy/aws/pilot-rollout.sh, docs/pilot-runbook.md)" >&2; exit 3 ;;
  *) refuse "no page evidence for $commit (check/ci_release_evidence.sh exited $rc): $answer" ;;
esac
built() {
  local dir="$work/built-$1"
  if [ ! -d "$dir" ]; then
    mkdir -p "$dir"
    if ! git -C "$root" archive "$1" deploy/front/site deploy/front/fingerprint.sh | tar -x -C "$dir"; then rm -rf "$dir"; return 1; fi
    if ! sh "$dir/deploy/front/fingerprint.sh" "$dir/deploy/front/site" >&2; then rm -rf "$dir"; return 1; fi
  fi
  printf '%s\n' "$dir/deploy/front/site"
}
proves() {
  local site ref file got count=0
  site="$(built "$1")" || return 1
  while read -r ref; do
    file="${ref%%\?*}"
    got="$(curl -sS --max-time 20 -D "$work/headers" -o "$work/live" -w '%{http_code}' "https://$domain/$ref")" || got="${got:-000}"
    [ "$got" = 200 ] || { echo "https://$domain/$ref answers $got, not 200" >&2; return 1; }
    cmp -s "$work/live" "$site/${file:-index.html}" || { echo "the live /$ref is not byte-identical to $1's deploy/front/site/${file:-index.html} as the image build makes it" >&2; return 1; }
    tr -d '\r' < "$work/headers" | grep -qix 'cache-control: no-cache' || { echo "the live /$ref does not answer Cache-Control: no-cache, as deploy/aws/Caddyfile.pilot.j2 promises" >&2; return 1; }
    count=$((count + 1))
  done < <(printf '\n'; grep -oE '(href|src)="/[^"?]+\?v=[0-9a-f]{64}"' "$site/index.html" | sed -E 's/^(href|src)="\/(.*)"$/\2/')
  [ "$count" -ge 2 ] || { echo "$1's built index.html names no file of the site" >&2; return 1; }
  echo "the live / and the $((count - 1)) addresses its index.html loads answer 200 with Cache-Control: no-cache and are byte-identical to $1's build"
  printf '{"new_routes":[]}\n' > "$work/routes-input.json"
  python3 -I "$here/rollout/routes.py" "https://$domain" "$here/rollout/routes.json" "$work/routes-input.json" "$site/openapi.json"
}
record() {
  mkdir -p "$config"
  printf '{"time":"%s","commit":"%s","from_page":"%s","exchange":"%s","image":"%s","previous_image":"%s","result":"%s"}\n' \
    "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$commit" "$page_commit" "$exchange_commit" "${image:-}" "$front_ref" "$1" >> "$log"
  chmod 600 "$log"
}
bash "$here/push-images.sh" "$commit" pilot front
digest="$(aws ecr describe-images --region us-east-1 --repository-name fbx-front --image-ids "imageTag=$commit" --query 'imageDetails[0].imageDigest' --output text)"
[[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || refuse "ECR holds no fbx-front image for $commit after the push: $digest"
image="${front_ref%@*}@$digest"
built "$commit" >/dev/null
changing=yes
if host page switch "$image" "$commit" && proves "$commit"; then
  record released
  changing=no
  echo "PASS page-release: the pilot's page runs $commit ($image); the exchange, its database and the journal were not touched; /opt/fbx/page.env on the host names it, and $log keeps this line"
  exit 0
fi
echo "page-release: $commit's page failed a proof; putting back the front image $front_ref ($page_commit)" >&2
back=(base)
[ "$previous" = none ] || back=("$previous" "$page_commit")
if host page switch "${back[@]}" && proves "$page_commit"; then
  record "rolled back"
  changing=no
  echo "ROLLED BACK page-release: $commit's page failed its proof; the pilot serves $page_commit's page again ($front_ref), proved byte for byte" >&2
  exit 1
fi
record "rollback failed"
locked=no
echo "FAIL page-release: $commit's page failed its proof and putting back $front_ref ($page_commit) did not prove either; the host lock $owner stays held, as the host is in an unknown state; the owner decides and drops it by hand (docs/pilot-runbook.md)" >&2
exit 2
