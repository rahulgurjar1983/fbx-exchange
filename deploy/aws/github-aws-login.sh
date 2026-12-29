#!/usr/bin/env bash
set -euo pipefail
umask 077
role="${1:-}"
[ "$#" = 1 ] && [[ "$role" =~ ^fbx-pilot-[a-z]+$ ]] || { echo "usage: deploy/aws/github-aws-login.sh <fbx-pilot role>" >&2; exit 2; }
for tool in aws awk curl mkdir mktemp python3 rm; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
pilot_account=688090942172
region=us-east-1
profile=fbx-pilot
stop() { echo "github-aws-login: $*" >&2; exit 1; }
[ "${GITHUB_ACTIONS:-}" = true ] || stop "this is for a GitHub Actions job; on the owner's box use AWS_PROFILE=$profile"
[ ! -e "$HOME/.aws/credentials" ] || stop "this box already holds AWS credentials"
[ -n "${ACTIONS_ID_TOKEN_REQUEST_URL:-}" ] && [ -n "${ACTIONS_ID_TOKEN_REQUEST_TOKEN:-}" ] || stop "this job holds no id-token: write permission"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
printf 'header = "Authorization: bearer %s"\nurl = "%s&audience=sts.amazonaws.com"\n' "$ACTIONS_ID_TOKEN_REQUEST_TOKEN" "$ACTIONS_ID_TOKEN_REQUEST_URL" > "$work/request"
curl -sSf --max-time 30 --config "$work/request" -o "$work/answer" 2>/dev/null || stop "GitHub gave no identity token"
python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["value"], end="")' "$work/answer" > "$work/jwt" 2>/dev/null || stop "GitHub's answer holds no identity token"
aws sts assume-role-with-web-identity --region "$region" --role-arn "arn:aws:iam::$pilot_account:role/$role" --role-session-name "github-${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:-1}" \
  --duration-seconds 3600 --web-identity-token "file://$work/jwt" --output json > "$work/session" 2>"$work/error" \
  || stop "AWS did not give this job the role $role ($(awk 'match($0, /\(([A-Za-z]+)\)/) { print substr($0, RSTART + 1, RLENGTH - 2); exit }' "$work/error"))"
mkdir -p "$HOME/.aws"
python3 -I -c '
import json, sys
c = json.load(open(sys.argv[1]))["Credentials"]
keys = c["AccessKeyId"], c["SecretAccessKey"], c["SessionToken"]
open(sys.argv[2] + "/credentials", "w").write("[%s]\naws_access_key_id = %s\naws_secret_access_key = %s\naws_session_token = %s\n" % (sys.argv[3], *keys))
open(sys.argv[2] + "/config", "w").write("[profile %s]\nregion = %s\n" % (sys.argv[3], sys.argv[4]))
print("\n".join("::add-mask::" + k for k in keys))' "$work/session" "$HOME/.aws" "$profile" "$region"
echo "github-aws-login: this job holds the role $role for an hour"
