#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
umask 077
for tool in aws bash cat cut date dirname grep head mkdir python3 rm sort tail wc; do command -v "$tool" >/dev/null || { echo "feedback-watch: $tool is required" >&2; exit 1; }; done
[ "$#" = 0 ] || { echo "usage: deploy/aws/pilot-feedback-watch.sh (no arguments)" >&2; exit 2; }
here="$(cd "$(dirname "$0")" && pwd)"
logs="${FBX_DEPLOY_LOGS:-$HOME/.local/state/fbx-deploy}"
skips="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}/pilot-smoke-not-exercised"
topic=arn:aws:sns:us-east-1:688090942172:fbx-pilot-alerts
wait_s=86400
export AWS_PROFILE="${AWS_PROFILE:-fbx-pilot}"
mkdir -p "$logs"
day="$(date -u -d yesterday +%F)"
visitors="$logs/visitors-daily.jsonl"
if [ ! -f "$visitors" ] || ! grep -Fq "\"day\": \"$day\"" "$visitors"; then
  if line="$(env -u SSH_AUTH_SOCK bash "$here/pilot-ops.sh" visitor-day "$day" 2>"$logs/visitors-daily.err")"; then
    python3 -I "$here/pilot-visitors.py" keep-day "$visitors" "$day" <<<"$line" 2>>"$logs/visitors-daily.err" ||
      echo "feedback-watch: the private visitor record could not be written" >&2
  else
    echo "feedback-watch: the daily visitor count is unavailable; details are in the private runner record" >&2
  fi
fi
now="$(date +%s)"
at() { date -u -d "@$1" +%FT%TZ; }
keep() { echo "$(at "$now") $*" >> "$logs/feedback-unread.log"; }
over() { [ $((now - $1)) -gt "$wait_s" ]; }
mail=""
said="$(env -u SSH_AUTH_SOCK bash "$here/pilot-rollout.sh" unread unread 2>"$logs/feedback-unread.err")" || said=""
if [[ "$said" =~ ^UNREAD\ ([0-9]+)$ ]]; then
  count="${BASH_REMATCH[1]}"
  read -r since last 2>/dev/null < "$logs/feedback-waiting" || { since="$now"; last=0; }
  [ "$count" -ge "$last" ] || since="$now"
  if [ "$count" = 0 ]; then
    rm -f "$logs/feedback-waiting"
    keep "unread 0"
  else
    echo "$since $count" > "$logs/feedback-waiting"
    keep "unread $count since $(at "$since")"
    if over "$since"; then mail="$count messages from testers or visitors wait unread since $(at "$since"). Show them: ssh admin@<ip> sudo /opt/fbx/deploy/pilot-feedback.sh"$'\n'; fi
  fi
else
  keep "unread unknown: the host gave no count ($logs/feedback-unread.err)"
fi
if [ -s "$skips" ]; then
  since="$(head -n 1 "$skips" | cut -d' ' -f1)"
  what="the smoke has not run whole since $(at "$since"), in $(cut -d' ' -f2 "$skips" | sort -u | wc -l) rollouts; the last one left out $(tail -n 1 "$skips" | cut -d' ' -f3-)"
  keep "smoke not whole: $what"
  if over "$since"; then mail+="$what"$'\n'; fi
fi
if [ -n "$mail" ] && over "$(cat "$logs/feedback-mailed" 2>/dev/null || echo 0)"; then
  if ! aws sns publish --region us-east-1 --topic-arn "$topic" --subject "FBX pilot: something waits for over a day" --message "$mail" >/dev/null 2>"$logs/feedback-mail.err"; then
    keep "mail not sent ($logs/feedback-mail.err)"
    echo "feedback-watch: FAIL: a notice was not sent; the private record on the deploy runner says more" >&2
    exit 1
  fi
  echo "$now" > "$logs/feedback-mailed"
fi
echo "feedback-watch: the private record on the deploy runner is written"
