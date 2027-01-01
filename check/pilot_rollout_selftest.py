import contextlib
import decimal
import hashlib
import io
import json
import re
import os
import select
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parent.parent
AWS = ROOT / "deploy" / "aws"
JOURNAL_SCRIPTS = ("backup", "chain", "facts", "full_replay", "pgstate", "record", "snapshots")
HEAVY_SCRIPTS = ("backup", "full_replay", "prepull", "prune", "archive")
SCRIPT = AWS / "pilot-rollout.sh"
COMMIT = "0123456789abcdef0123456789abcdef01234567"
WRITES = ("batch-delete-image", "delete-access-key", "update-access-key", "change-resource-record-sets", "delete-object",
          "set-active-receipt-rule-set")
FAKE_AWS = r"""#!/usr/bin/env bash
printf 'aws profile=%s %s\n' "${AWS_PROFILE:-}" "$*" >> "$FAKE/log"
denied() { echo "An error occurred ($1) when calling the $2 operation: $3" >&2; exit 254; }
op="$(cut -d' ' -f2 <<<"$*")"
arg() { sed -nE "s/.*--$1 ([^ ]+).*/\1/p" <<<"$*"; }
repo_arg="$(arg repository-name "$*")"
if [ -e "$FAKE/fail-$op" ]; then denied AccessDenied "$op" "Access Denied"; fi
if [ -n "$repo_arg" ] && [ -e "$FAKE/fail-$op-$repo_arg" ]; then denied AccessDenied "$op" "Access Denied"; fi
if [ -n "$repo_arg" ] && [ -e "$FAKE/err-$op-$repo_arg" ]; then cat "$FAKE/err-$op-$repo_arg" >&2; exit 254; fi
case "$*" in
  "ec2 describe-instances --region us-east-1 --filters Name=tag:Name,Values=fbx-pilot-exchange Name=instance-state-name,Values=running --query Reservations[].Instances[].InstanceId --output text") echo i-0123456789abcdef0 ;;
  "sts get-caller-identity --query Account --output text") if [ "${AWS_PROFILE:-}" = default ]; then echo 361248982964; else cat "$FAKE/account"; fi ;;
  "ecr "*) repo="$(arg repository-name "$*")"
    held=no; if [ -e "$FAKE/images" ] && [ ! -e "$FAKE/gone-$repo" ]; then held=yes; fi
    tag="$(sed -nE 's/.*imageTag=([^ ]+).*/\1/p' <<<"$*")"
    case "$*" in
      "ecr describe-images "*"--query"*) if [ "$held" = yes ] && [ -e "$FAKE/no-tag-$repo-$tag" ]; then denied ImageNotFoundException DescribeImages "The image with imageId does not exist"; elif [ "$held" = yes ] && [ ! -e "$FAKE/no-digest-$repo-$tag" ]; then echo "sha256:$(printf '%s' "$repo$(arg image-ids "$*")" | sha256sum | cut -c1-64)"; else echo None; fi ;;
      "ecr describe-images "*) if [ "$held" = yes ]; then echo '{}'; else denied ImageNotFoundException DescribeImages "no image"; fi ;;
      "ecr batch-delete-image "*) touch "$FAKE/gone-$repo" ;;
    esac ;;
  "iam get-user "*) [ -e "$FAKE/user" ] || denied NoSuchEntity GetUser "The user cannot be found." ;;
  "iam list-access-keys "*) [ -e "$FAKE/user" ] || denied NoSuchEntity ListAccessKeys "The user cannot be found."
    if [ -s "$FAKE/keys" ]; then paste -sd'\t' "$FAKE/keys"; else echo; fi ;;
  "iam update-access-key "*) ;;
  "iam delete-access-key "*) key="$(arg access-key-id "$*")"; grep -vxF "$key" "$FAKE/keys" > "$FAKE/keys.new" || true; mv "$FAKE/keys.new" "$FAKE/keys" ;;
  "route53 list-resource-record-sets "*) if [ -e "$FAKE/ns" ]; then python3 -I -c 'import json,sys; print(json.dumps(json.load(open(sys.argv[1])), indent=4))' "$FAKE/ns"; else echo null; fi ;;
  "route53 change-resource-record-sets "*"--change-batch file://"*) f="$(sed -E 's|.*file://([^ ]+).*|\1|' <<<"$*")"; cp "$f" "$FAKE/last-batch"
    python3 -I - "$f" "$FAKE/ns" <<'PY' || denied InvalidChangeBatch ChangeResourceRecordSets "the record does not match"
import json, os, sys
change = json.load(open(sys.argv[1]))["Changes"][0]
rrs, ns = change["ResourceRecordSet"], sys.argv[2]
canon = lambda r: json.dumps({**r, "ResourceRecords": sorted(r["ResourceRecords"], key=lambda v: v["Value"])}, sort_keys=True)
if change["Action"] == "UPSERT":
    json.dump(rrs, open(ns, "w"))
elif change["Action"] == "DELETE" and os.path.exists(ns) and canon(json.load(open(ns))) == canon(rrs):
    os.unlink(ns)
else:
    sys.exit(1)
PY
    echo '{}' ;;
  "s3api head-bucket "*) b="$(arg bucket "$*")"; [ -e "$FAKE/bucket-$b" ] || denied 404 HeadBucket "Not Found" ;;
  "s3api list-object-versions "*) b="$(arg bucket "$*")"; kind=v; case "$*" in *DeleteMarkers*) kind=m ;; esac
    rows="$(awk -F'\t' -v k="$kind" '$4 == k {print $1 "\t" $2}' "$FAKE/bucket-$b")"; if [ -n "$rows" ]; then printf '%s\n' "$rows"; else echo None; fi ;;
  "s3api list-buckets "*) b="$(sed -nE "s/.*Name=='([^']+)'.*/\1/p" <<<"$*")"
    if [ -e "$FAKE/bucket-$b" ]; then cat "$FAKE/created-$b" 2>/dev/null || date -u +%Y-%m-%dT%H:%M:%S+00:00; else echo; fi ;;
  "s3api head-object "*) b="$(arg bucket "$*")"; v="$(arg version-id "$*")"; awk -F'\t' -v v="$v" '$2 == v && $4 == "v" {print $3}' "$FAKE/bucket-$b" ;;
  "s3api delete-object "*) b="$(arg bucket "$*")"; v="$(arg version-id "$*")"; awk -F'\t' -v v="$v" '$2 != v' "$FAKE/bucket-$b" > "$FAKE/b.new"; mv "$FAKE/b.new" "$FAKE/bucket-$b" ;;
  "cloudwatch describe-alarms "*) cat "$FAKE/alarms" 2>/dev/null || echo ;;
  "ses describe-active-receipt-rule-set "*"Metadata.Name"*) if [ -e "$FAKE/ruleset" ]; then cat "$FAKE/ruleset"; else echo None; fi ;;
  "ses describe-active-receipt-rule-set "*) echo store-pilot-mail ;;
  "ses set-active-receipt-rule-set "*"--rule-set-name "*) arg rule-set-name "$*" > "$FAKE/ruleset" ;;
  "ses set-active-receipt-rule-set "*) rm -f "$FAKE/ruleset" ;;
  "sesv2 get-email-identity "*"VerifiedForSendingStatus"*) echo True ;;
  "sesv2 get-email-identity "*"DkimAttributes.Status"*) echo SUCCESS ;;
  "sesv2 get-email-identity "*"MailFromDomainStatus"*) echo SUCCESS ;;
  "sesv2 list-email-identities "*) echo "tester-a@example.test tester-b@example.test" ;;
  *) echo "fake aws: unexpected $*" >&2; exit 2 ;;
esac
"""
STUB = r"""#!/usr/bin/env bash
asked="$(basename "$0")"
if [ "$asked ${1:-}" = "pilot-tf.sh output" ] && [ -n "${FBX_PILOT_OUTPUTS:-}" ]; then [ -s "$FBX_PILOT_OUTPUTS" ] || exit 1; asked=outputs-file; fi
printf '%s %s phase=%s domain=%s\n' "$asked" "$*" "${FBX_PILOT_PHASE:-}" "${FBX_PILOT_DOMAIN:-}" >> "$FAKE/log"
case "$(basename "$0") $*" in
  "pilot-tf.sh output -json") [ ! -e "$FAKE/fail-outputs" ] || exit 1; echo '{"exchange_public_ip":{"value":"192.0.2.10"}}' ;;
  "pilot-tf.sh output -raw exchange_public_ip") echo 192.0.2.10 ;;
  "pilot-tf.sh output -raw registry") echo 688090942172.dkr.ecr.us-east-1.amazonaws.com ;;
  "pilot-tf.sh output -raw test_bucket") echo fbx-pilot-test-records-688090942172-us-east-1-an ;;
  "pilot-tf.sh output -raw mail_bucket") echo fbx-pilot-mail-688090942172-us-east-1-an ;;
  "pilot-tf.sh output -json pilot_name_servers") cat "$FAKE/name-servers" 2>/dev/null || echo '["ns-1.example.org","ns-2.example.net"]' ;;
  "pilot-tf.sh apply") [ ! -e "$FAKE/fail-apply" ] || exit 1 ;;
  "pilot-tf.sh state list") [ ! -e "$FAKE/fail-state-list" ] || exit 1; cat "$FAKE/state" 2>/dev/null || true ;;
  "pilot-tf.sh state show -no-color "*) address="$4"; grep -qxF "$address" "$FAKE/state" 2>/dev/null || { echo "No instance found for the given address!" >&2; exit 1; }
    case "$address" in aws_s3_bucket.test) name=fbx-pilot-test-records-688090942172-us-east-1-an ;; *) name=fbx-pilot-mail-688090942172-us-east-1-an ;; esac
    if [ -e "$FAKE/state-id-$address" ]; then name="$(cat "$FAKE/state-id-$address")"; fi
    printf '# %s:\nresource "aws_s3_bucket" "%s" {\n    arn                         = "arn:aws:s3:::%s"\n    bucket                      = "%s"\n' "$address" "${address#aws_s3_bucket.}" "$name" "$name"
    if [ "$name" != MISSING ]; then printf '    id                          = "%s"\n' "$name"; fi
    printf '}\n' ;;
  "pilot-tf.sh plan -detailed-exitcode") exit "$(cat "$FAKE/plan-exit" 2>/dev/null || echo 0)" ;;
  "host-key.sh "*) [ ! -e "$FAKE/fail-host-key" ] || exit 1 ;;
  "push-images.sh "*) n=$(( $(cat "$FAKE/push-n" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$FAKE/push-n"
    if [ "$n" = 1 ] && [ -e "$FAKE/push-then-io" ]; then cp "$FAKE/push-then-io" "$FBX_PILOT_PROC/pressure/io"; if [ -e "$FAKE/io-low" ]; then echo $(( $(cat "$FAKE/clock") + 25 )) > "$FAKE/io-low-at"; fi; fi
    if [ -e "$FAKE/push-fail-$n" ]; then cat "$FAKE/push-fail-$n" >&2; exit 1; fi ;;
  "pilot-play.sh "*) if [ -e "$FAKE/play-waits-live" ]; then for _ in $(seq 200); do [ -s "$FAKE/live-answers" ] || break; sleep 0.05; done; fi
    touch "$FAKE/upgraded"; cat "$FAKE/play-output" 2>/dev/null || true; [ ! -e "$FAKE/fail-play" ] || exit 1 ;;
  "compare-stub "*) ;;
  "ses-smtp-key.sh ") [ ! -e "$FAKE/crash-before-create" ] || exit 1
    if [ -e "$FAKE/other-key" ]; then echo AKIAOTHER00000000001 >> "$FAKE/keys"; fi
    n=$(( $(cat "$FAKE/created" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$FAKE/created"
    key="$(printf 'AKIANEW%013d' "$n")"; echo "$key" >> "$FAKE/keys"
    [ ! -e "$FAKE/crash-after-create" ] || exit 1
    echo "key_sha256 $(printf '%s' "$key" | sha256sum | cut -c1-64)"
    [ ! -e "$FAKE/fail-smtp-script" ] || exit 1
    printf 'courier:\n  smtp:\n    connection_uri: smtp://%s:pw%s@email-smtp.us-east-1.amazonaws.com:587/\n' "$key" "$n" > "$FBX_PILOT_CONFIG/pilot-ses-smtp.yml"
    chmod 600 "$FBX_PILOT_CONFIG/pilot-ses-smtp.yml"; echo "written $FBX_PILOT_CONFIG/pilot-ses-smtp.yml; removed /tmp/x" ;;
esac
exit 0
"""
FAKE_GH = r"""#!/usr/bin/env python3
import json, os, sys
path = os.path.join(os.environ["FAKE"], "gh.json")
with open(os.path.join(os.environ["FAKE"], "log"), "a") as log:
    log.write("gh " + " ".join(sys.argv[1:]) + "\n")
if sys.argv[1:3] == ["pr", "create"]:
    if os.path.exists(os.path.join(os.environ["FAKE"], "fail-pr-create")):
        sys.exit("pull request create failed: HTTP 502")
    open(os.path.join(os.environ["FAKE"], "pr-open"), "w").write("https://github.com/example/example/pull/777\n")
    print("https://github.com/example/example/pull/777")
    sys.exit(0)
if sys.argv[1:3] == ["pr", "list"]:
    p = os.path.join(os.environ["FAKE"], "pr-open")
    print(open(p).read().strip() if os.path.exists(p) else "")
    sys.exit(0)
if not os.path.exists(path):
    sys.exit("error connecting to api.github.com")
answers = json.load(open(path))
if sys.argv[1:2] != ["api"] or len(sys.argv) != 3 or sys.argv[2] not in answers:
    sys.exit(f"gh: Not Found (HTTP 404) {sys.argv[1:]}")
print(json.dumps(answers[sys.argv[2]]))
"""
EVIDENCE_FILES = ("ci_release_evidence.sh", "ci_release_evidence.py", "ci_classes.py", "ci_classes.toml")
GH_REPO = "repos/{owner}/{repo}"
GH_RUNS = f"{GH_REPO}/actions/workflows/ci.yml/runs?branch=main&status=completed&per_page=100"
GH_SNAPSHOT_RUNS = f"{GH_REPO}/actions/workflows/upgrade-snapshots.yml/runs?branch=main&status=completed&per_page=100"


def full_jobs():
    import tomllib
    return ["changes", "docs", "ci-gate", *tomllib.loads((ROOT / "check" / "ci_classes.toml").read_text())["classes"]["full"]]


def evidence(green=True, sha=COMMIT, snapshots=True):
    runs = [{"id": 7, "event": "push", "head_branch": "main", "head_sha": sha, "path": ".github/workflows/ci.yml",
             "status": "completed", "conclusion": "success", "created_at": "2026-12-03T23:17:00Z"}] if green else []
    snapshot_runs = [{"id": 8, "event": "workflow_dispatch", "head_branch": "main", "head_sha": sha, "path": ".github/workflows/upgrade-snapshots.yml",
                      "status": "completed", "conclusion": "success", "created_at": "2026-12-04T10:00:00Z",
                      "updated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}] if snapshots else []
    return {f"{GH_REPO}/compare/{sha}...main": {"status": "identical", "files": []},
            GH_RUNS: {"total_count": len(runs), "workflow_runs": runs},
            GH_SNAPSHOT_RUNS: {"total_count": len(snapshot_runs), "workflow_runs": snapshot_runs},
            f"{GH_REPO}/actions/runs/7/jobs?per_page=100": {"jobs": [{"name": n, "conclusion": "success"} for n in full_jobs()]},
            f"{GH_REPO}/actions/runs/8/jobs?per_page=100": {"jobs": [{"id": 9008, "name": "upgrade-snapshots", "conclusion": "success"}]},
            f"{GH_REPO}/check-runs/9008/annotations?per_page=100": [{"path": ".github", "annotation_level": "notice", "title": "upgrade-from", "message": FROM_SHA}],
            f"{GH_REPO}/compare/{sha}...{sha}": {"status": "identical", "files": []}}


FAKE_TOOLS = {
    "dig": r"""#!/usr/bin/env bash
printf 'dig %s\n' "$*" >> "$FAKE/log"
case "$*" in
  "+short NS "*) if [ -e "$FAKE/ns" ]; then python3 -I -c 'import json,sys; [print(r["Value"]) for r in reversed(json.load(open(sys.argv[1]))["ResourceRecords"])]' "$FAKE/ns"; fi ;;
  *) cat "$FAKE/a-record" 2>/dev/null || true ;;
esac
""",
    "date": r"""#!/usr/bin/env bash
if [ "$*" = +%H%M ]; then cat "$FAKE/hhmm" 2>/dev/null || echo 0900; exit 0; fi
exec 9> "$FAKE/clock.lock"
flock 9
if [ "$*" = +%s ] && [ -e "$FAKE/curl-clock-ms" ]; then echo $(( $(cat "$FAKE/curl-clock-ms") / 1000 )); exit 0; fi
if [ "$*" = +%s ] && [ -e "$FAKE/clock" ]; then n="$(cat "$FAKE/clock")"; echo $(( n + 1 )) > "$FAKE/clock"
  if [ -e "$FAKE/io-low-at" ] && [ "$n" -ge "$(cat "$FAKE/io-low-at")" ]; then cp "$FAKE/io-low" "$FBX_PILOT_PROC/pressure/io"; rm "$FAKE/io-low-at"; fi
  echo "$n"; exit 0; fi
exec 9>&-
PATH="${PATH#*:}" exec date "$@"
""",
    "sleep": r"""#!/usr/bin/env bash
case "${1:-}" in
  "" | *[!0-9]*) PATH="${PATH#*:}" exec sleep "$@" ;;
esac
echo "$1" >> "$FAKE/sleeps"
if [ -e "$FAKE/clock" ]; then echo $(( $(cat "$FAKE/clock") + $1 )) > "$FAKE/clock"; fi
""",
    "curl": r"""#!/usr/bin/env bash
if [ "${!#}" = https://pilot.fbatchex.com/v1/live ]; then
  echo x >> "$FAKE/live-calls"
  answer=200; if [ -s "$FAKE/live-answers" ]; then answer="$(head -1 "$FAKE/live-answers")"; sed -i 1d "$FAKE/live-answers"; fi
  printf '%s' "$answer"; [ "$answer" != 000 ] || exit 28; exit 0
fi
printf 'curl %s\n' "$*" >> "$FAKE/log"
out=""; headers=""; prev=""; for a in "$@"; do [ "$prev" != -o ] || out="$a"; [ "$prev" != -D ] || headers="$a"; prev="$a"; done
if [ -n "$out" ] && [ -d "$FAKE/site" ]; then
  site="$FAKE/site"; n="$(cat "$FAKE/calls-page" 2>/dev/null || echo 0)"; [ ! -d "$FAKE/site-$n" ] || site="$FAKE/site-$n"
  url="${!#}"; path="${url#https://pilot.fbatchex.com/}"; path="${path%%\?*}"; cp "$site/${path:-index.html}" "$out"
  if [ -n "$headers" ]; then if [ -e "$FAKE/no-cache-header-$n" ]; then printf 'HTTP/2 200\r\n\r\n' > "$headers"; else printf 'HTTP/2 200\r\ncache-control: no-cache\r\n\r\n' > "$headers"; fi; fi
  printf 200; exit 0
fi
if [ -e "$FAKE/curl-clock-ms" ]; then echo $(( $(cat "$FAKE/curl-clock-ms") + 500 )) > "$FAKE/curl-clock-ms"; fi
if [ -e "$FAKE/exchange-down" ] && [ "${!#}" = https://pilot.fbatchex.com/v1/markets ]; then printf '502 0'; exit 0; fi
if [ -e "$FAKE/records-out-after" ] && [ "${!#}" = https://pilot.fbatchex.com/v1/markets ]; then
  left="$(cat "$FAKE/records-out-after")"
  if [ "$left" -le 0 ]; then printf '503 0'; exit 0; fi
  echo $(( left - 1 )) > "$FAKE/records-out-after"
fi
if [ -e "$FAKE/curl-never" ]; then printf '000 0'; echo "curl: (35) tlsv1 alert internal error" >&2; exit 35; fi
left="$(cat "$FAKE/curl-fails" 2>/dev/null || echo 0)"
if [ "$left" -gt 0 ]; then echo $(( left - 1 )) > "$FAKE/curl-fails"; printf '000 0'; echo "curl: (35) tlsv1 alert internal error" >&2; exit 35; fi
printf '200 0'
""",
    "docker": r"""#!/usr/bin/env bash
printf 'docker %s\n' "$*" >> "$FAKE/log"
cat "$FAKE/docker-ps" 2>/dev/null || true
""",
    "ssh": r"""#!/usr/bin/env bash
printf 'ssh %s\n' "$*" >> "$FAKE/log"
if [[ "$*" == *"bash -s"* ]]; then
  body="$(cat)"; name=unknown; up="$(cat "$FAKE/hostdir")/.."
  for f in "$(cat "$FAKE/hostdir")"/*.sh; do
    if [ "$(cat "$f")" = "$body" ]; then name="$(basename "$f" .sh)"; fi
    if [ "$(cat "$up/journal.sh" "$f")" = "$body" ]; then name="$(basename "$f" .sh)"; fi
    if [ "$(cat "$up/heavy.sh" "$f")" = "$body" ]; then name="$(basename "$f" .sh)"; fi
    if [ "$(cat "$up/journal.sh" "$up/heavy.sh" "$f")" = "$body" ]; then name="$(basename "$f" .sh)"; fi
  done
  all="$*"; args=""; [[ "$all" != *"bash -s -- "* ]] || args="${all#*bash -s -- }"
  printf 'hostscript %s %s\n' "$name" "$args" >> "$FAKE/log"
  if [ "$name" = full_replay ]; then
    read -r -a given <<<"$args"
    if [ "${#given[@]}" != 3 ] || [[ ! "${given[0]}" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || [[ ! "${given[1]}" =~ ^[a-z0-9][a-z0-9.:/-]*/fbx-exchange@sha256:[0-9a-f]{64}$ ]] || [[ ! "${given[2]}" =~ ^[0-9a-f]{40}$ ]]; then
      echo "usage: full_replay.sh <rollout id> <registry>/fbx-exchange@sha256:<digest> <commit>" >&2; exit 1
    fi
    verdict="$(cat "$FAKE/replay-${given[2]}" 2>/dev/null)" || { echo "fake host: no replay verdict for ${given[2]}" >&2; exit 3; }
    case "$verdict" in
      ok) printf 'REPLAY_SAID REPLAY ok records=28 generations=1\nFACT full_replay %s ok\nDONE\n' "${given[2]}" ;;
      refused) printf 'REPLAY_SAID fbx-exchange: the full replay refused the journal: planted refusal\nFACT full_replay %s refused\nDONE\n' "${given[2]}" ;;
      other-commit) printf 'REPLAY_SAID REPLAY ok records=28 generations=1\nFACT full_replay %s ok\nDONE\n' "$(printf '%040d' 7)" ;;
      silent) ;;
      fail) echo "FULL_REPLAY FAIL planted failure" >&2; exit 1 ;;
      *) echo "fake host: unknown replay verdict $verdict" >&2; exit 3 ;;
    esac
    exit 0
  fi
  if [ "$name" = snapshots ] && [ -e "$FAKE/clock" ]; then cat "$FAKE/clock" >> "$FAKE/snapshots-clock"; fi
  [ "$name" != backup ] || [[ " $args " != *" check "* ]] || name=backup-check
  phase=before; [ -e "$FAKE/upgraded" ] && phase=after
  [ ! -e "$FAKE/ssh-fail-$name" ] || { echo "ssh: connect to host failed" >&2; exit 255; }
  n=$(( $(cat "$FAKE/calls-$name" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$FAKE/calls-$name"
  if [ -e "$FAKE/hang-$name.$n" ]; then printf x > "$FAKE/hang-ack.$n"; read -r _ < "$FAKE/hang-hold.$n"; fi
  if [ -e "$FAKE/stall-$name.$n" ]; then echo x > "$FAKE/hanging"; sleep 30.5; fi
  if [ "$name" = lock ] && [ -e "$FAKE/real-lock" ]; then
    read -r -a given <<<"$args"
    envs="${all#*sudo -n }"; envs="${envs%%bash -s*}"
    if [[ "$envs" == "env "* ]]; then read -r -a pairs <<<"${envs#env }"; export "${pairs[@]}"; fi
    sed "s|/opt/fbx/release.lock|$FAKE/release.lock|" <<<"$body" > "$FAKE/lock-run.sh"
    bash "$FAKE/lock-run.sh" "${given[@]}"
    exit $?
  fi
  f="$FAKE/host/$phase/$name.txt"; [ ! -f "$FAKE/host/$phase/$name.$n.txt" ] || f="$FAKE/host/$phase/$name.$n.txt"
  [ -f "$f" ] || { echo "fake host: no $f" >&2; exit 3; }
  if [ "$name $phase" = "snapshots after" ] && [ "$(cat "$FAKE/clock" 2>/dev/null || echo 5000400)" -lt 5000400 ]; then awk '/^NEWEST_SNAPSHOT/ { $NF -= 1 } 1' "$f"; else cat "$f"; fi
  exit "$(cat "$FAKE/host/rc-$name" 2>/dev/null || echo 0)"
fi
case "$*" in
  *"watch.sh stop"*) rm -f "$FAKE/host-watcher"; echo DONE ;;
  *"warm.sh measure"*) printf 'WARM_measure T x\nNOW x CACHED heap 1/2\nDONE\n' ;;
  *"sudo -n tee"*) cat > /dev/null ;;
  *"nohup setsid"*) [ ! -e "$FAKE/fail-watch-start" ] || exit 1; touch "$FAKE/host-watcher" ;;
  *pilot-feedback.sh*) touch "$FAKE/feedback-run"; cat "$FAKE/host/feedback.txt" 2>/dev/null || echo "no new feedback" ;;
  *"sudo -n docker ps --format "*) [ ! -e "$FAKE/docker-down" ] || exit 1; [ -e "$FAKE/exchange-gone" ] || echo fbx-exchange-1; echo fbx-postgres-1 ;;
  *"sudo -n docker volume ls -q") if [ -e "$FAKE/docker-down" ]; then echo "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?" >&2; exit 1; fi
    if [ -e "$FAKE/host-volume" ]; then echo fbx_postgres; fi; if [ -e "$FAKE/host-exchange" ]; then echo fbx_exchange-data; fi ;;
  *"sh -s") cat > /dev/null; for f in phase state volume exchange; do if [ -e "$FAKE/host-$f" ] && { [ ! -e "$FAKE/docker-down" ] || [ "$f" = phase ] || [ "$f" = state ]; }; then echo "$f=true"; else echo "$f=false"; fi; done \
              | sed -e 's|^phase=|/opt/fbx/phase=|' -e 's|^state=|/opt/fbx/state=|' -e 's|^volume=|fbx_postgres=|' -e 's|^exchange=|fbx_exchange-data=|' ;;
  *pilot-wipe.sh) rm -f "$FAKE/host-state" "$FAKE/host-volume" "$FAKE/host-exchange"; echo wiped ;;
  *"is-active"*) [ ! -e "$FAKE/host-state" ] && [ ! -e "$FAKE/host-volume" ] && [ ! -e "$FAKE/host-exchange" ] ;;
esac
""",
}
TEST_BUCKET = "fbx-pilot-test-records-688090942172-us-east-1-an"
MAIL_BUCKET = "fbx-pilot-mail-688090942172-us-east-1-an"
OLD_KEY = "AKIAOLD0000000000000"
OTHER_KEY = "AKIAOTHER00000000001"
PRIOR_NS = {"Name": "pilot.fbatchex.com.", "Type": "NS", "TTL": 172800, "ResourceRecords": [{"Value": "ns-old.example.com."}]}
results = []


def text(path):
    return path.read_text() if path.exists() else ""


def check(number, name, problems):
    results.append((number, name, problems))


class Rig:
    def __init__(self, tmp):
        self.tmp = tmp
        self.fake, self.config, self.bin = tmp / "fake", tmp / "config", tmp / "bin"
        self.repo = tmp / "repo" / "deploy" / "aws"
        for d in (self.fake, self.config, self.bin, self.repo / "terraform" / "pilot"):
            d.mkdir(parents=True)
        if SCRIPT.is_file():
            shutil.copy(SCRIPT, self.repo / "pilot-rollout.sh")
        budget = tmp / "repo" / "crates" / "fbx-budget" / "src"
        budget.mkdir(parents=True)
        shutil.copy(ROOT / "crates" / "fbx-budget" / "src" / "lib.rs", budget / "lib.rs")
        shutil.copy(AWS / "terraform" / "pilot" / "stack.tf", self.repo / "terraform" / "pilot" / "stack.tf")
        shutil.copy(AWS / "pilot-host-state.sh", self.repo / "pilot-host-state.sh")
        (self.repo / "rollout").mkdir(exist_ok=True)
        for name in ("outage.py", "journal.sh", "heavy.sh"):
            shutil.copy(AWS / "rollout" / name, self.repo / "rollout" / name)
        (self.repo / "ansible").mkdir()
        for name in ("pilot.yml", "pilot-inputs.yml", "pilot-common.yml", "pilot-phase.yml", "pilot-unit.yml", "pilot-resolved.yml"):
            shutil.copy(AWS / "ansible" / name, self.repo / "ansible" / name)
        for name in ("pilot-tf.sh", "push-images.sh", "ses-smtp-key.sh", "pilot-iam-check.sh", "pilot-play.sh", "host-key.sh"):
            (self.repo / name).write_text(STUB)
        (self.bin / "aws").write_text(FAKE_AWS)
        for name, text in FAKE_TOOLS.items():
            (self.bin / name).write_text(text)
        (self.bin / "gh").write_text(FAKE_GH)
        (tmp / "repo" / "check").mkdir()
        for name in EVIDENCE_FILES:
            if (ROOT / "check" / name).is_file():
                shutil.copy(ROOT / "check" / name, tmp / "repo" / "check" / name)
        (self.fake / "gh.json").write_text(json.dumps(evidence()))
        for f in [*self.bin.iterdir(), *self.repo.glob("*.sh")]:
            f.chmod(0o755)
        (self.fake / "account").write_text("688090942172\n")
        (self.fake / "a-record").write_text("192.0.2.10\n")
        (self.fake / "user").touch()
        (self.fake / "hostdir").write_text(str(self.repo / "rollout" / "host"))
        shutil.copytree(AWS / "rollout" / "host", self.repo / "rollout" / "host", dirs_exist_ok=True)
        for phase in ("before", "after"):
            (self.fake / "host" / phase).mkdir(parents=True, exist_ok=True)
            (self.fake / "host" / phase / "facts.txt").write_text(canned(phase, COMMIT)["facts"])
            (self.fake / "host" / phase / "lock.txt").write_text(canned(phase, COMMIT)["lock"])

    def bucket(self, name, rows):
        (self.fake / f"bucket-{name}").write_text("".join("\t".join(r) + "\n" for r in rows))

    def rows(self, name):
        p = self.fake / f"bucket-{name}"
        return [l.split("\t") for l in p.read_text().splitlines()] if p.exists() else None

    def ns(self):
        p = self.fake / "ns"
        return json.loads(p.read_text()) if p.exists() else None

    def log(self):
        p = self.fake / "log"
        return p.read_text() if p.exists() else ""

    def run(self, *args):
        (self.fake / "log").write_text("")
        env = {**os.environ, "PATH": f"{self.bin}:{os.environ['PATH']}", "FAKE": str(self.fake), "FBX_PILOT_CONFIG": str(self.config),
               "AWS_PROFILE": "fbx-pilot"}
        r = subprocess.run(["bash", str(self.repo / "pilot-rollout.sh"), *args], env=env, capture_output=True, text=True,
                           timeout=120, check=False)
        return r.returncode, r.stdout, r.stderr

    def record(self, rollout):
        p = self.config / f"pilot-rollout-{rollout}.jsonl"
        return [json.loads(l) for l in p.read_text().splitlines()] if p.exists() else []

    def ran(self, rollout, r):
        return r in [l["step"] for l in self.record(rollout) if l["event"] == "rollback"]

    def writes(self):
        return [l for l in self.log().splitlines() if l.startswith("aws ") and any(w in l for w in WRITES)]


def steps_record_begin_and_end(rig):
    problems = []
    (rig.fake / "account").write_text("361248982964\n")
    rc, _, err = rig.run("wrong", "W1", COMMIT)
    if rc == 0 or "not the pilot's 688090942172" not in err or rig.record("wrong") or "push-images.sh" in rig.log():
        problems.append(f"with the management account's credentials W1 exited {rc} or acted or wrote a record")
    (rig.fake / "account").write_text("688090942172\n")
    (rig.fake / "images").touch()
    rc, out, err = rig.run("first", "W1", COMMIT)
    lines = rig.record("first")
    if rc != 0 or [(l["step"], l["event"]) for l in lines] != [("W1", "begin"), ("W1", "end")] or lines[-1].get("exit") != 0 \
            or lines[0].get("commit") != COMMIT:
        problems.append(f"W1 did not record its begin with the commit and its end with exit 0: {rc} {lines} {err[-300:]}")
    p = rig.config / "pilot-rollout-first.jsonl"
    if p.exists() and stat.S_IMODE(p.stat().st_mode) != 0o600:
        problems.append("the rollout record is not 0600")
    if f"push-images.sh {COMMIT} pilot" not in rig.log():
        problems.append("W1 did not push the commit's images")
    (rig.fake / "images").unlink()
    rc, _, err = rig.run("gate", "W1", COMMIT)
    lines = rig.record("gate")
    if rc == 0 or not lines or lines[-1].get("exit") in (0, None) or "has no image" not in err:
        problems.append(f"with no image after the push W1 exited {rc} and recorded {lines[-1:]}")
    rc, _, _ = rig.run("first", "W2")
    lines = rig.record("first")
    w2 = [l for l in lines if l["step"] == "W2" and l["event"] in ("begin", "end")]
    if rc != 0 or len(w2) != 2 or "aws_s3_bucket.test" not in w2[0].get("resources", []) or "aws_route53_zone.pilot" not in w2[0].get("resources", []):
        problems.append(f"W2 did not record the resources it adds: {rc} {w2}")
    for rollout in ("first", "gate"):
        p = rig.config / f"pilot-rollout-{rollout}.jsonl"
        if p.exists() and "@" in p.read_text():
            problems.append("a rollout record holds an address")
    check("B.1", "each_step_records_its_begin_and_end_and_fails_on_its_gate", problems)


def w8_records_the_host_first(rig):
    problems = []
    (rig.fake / "a-record").write_text("198.51.100.1\n")
    rc, _, err = rig.run("w8", "W8", COMMIT)
    lines = rig.record("w8")
    if rc == 0 or "pilot-play.sh" in rig.log() or "resolves to" not in err:
        problems.append(f"with the name pointing elsewhere W8 exited {rc} or ran the play")
    if [(l["step"], l["event"]) for l in lines][:2] != [("W8", "host"), ("W8", "begin")]:
        problems.append(f"W8 did not record the host's state before it began: {lines}")
    (rig.fake / "a-record").write_text("192.0.2.10\n")
    (rig.fake / "host-state").touch()
    (rig.fake / "host-exchange").touch()
    rc, _, _ = rig.run("w8b", "W8", COMMIT)
    host = [l for l in rig.record("w8b") if l["event"] == "host"]
    if rc != 0 or not host or host[0].get("state_dir") is not True or host[0].get("postgres_volume") is not False or host[0].get("exchange_data_volume") is not True:
        problems.append(f"W8 did not record state_dir true, postgres_volume false and exchange_data_volume true: {rc} {host}")
    if f"pilot-play.sh {COMMIT} phase=certification domain=pilot.fbatchex.com" not in rig.log():
        problems.append("W8 did not run the certification play for pilot.fbatchex.com")
    (rig.fake / "host-state").unlink()
    (rig.fake / "host-exchange").unlink()
    check("B.2", "w8_records_the_host_before_it_begins_and_waits_for_the_name", problems)


def rollback_follows_the_record(rig):
    problems = []
    rc, out, err = rig.run("empty", "rollback")
    if rc != 0 or rig.writes() or "ssh " in rig.log() or len([l for l in out.splitlines() if l.startswith("PASS R")]) != 6:
        problems.append(f"a rollback of a rollout that did nothing exited {rc}, wrote {rig.writes()} or reached the host: {out[-400:]} {err[-300:]}")

    (rig.fake / "host-volume").touch()
    rig.run("kept", "W8", COMMIT)
    rig.run("kept", "W6")
    rc, out, err = rig.run("kept", "rollback")
    if rc != 1 or "R1: host state existed before rollout kept; not wiped; the owner decides" not in err:
        problems.append(f"R1 did not stop on host state from before the rollout: {rc} {err[-300:]}")
    if "pilot-wipe.sh" in rig.log() or any(" iam " in l for l in rig.log().splitlines()):
        problems.append("R1 wiped the host or a later R step ran after R1 stopped")
    (rig.fake / "host-volume").unlink(missing_ok=True)
    (rig.config / "pilot-ses-smtp.yml").unlink(missing_ok=True)
    (rig.fake / "keys").unlink(missing_ok=True)

    (rig.fake / "host-exchange").touch()
    rig.run("kept2", "W8", COMMIT)
    rc, out, err = rig.run("kept2", "rollback")
    if rc != 1 or "R1: host state existed before rollout kept2; not wiped; the owner decides" not in err:
        problems.append(f"R1 did not stop on an exchange data volume from before the rollout: {rc} {err[-300:]}")
    (rig.fake / "host-exchange").unlink(missing_ok=True)

    (rig.fake / "images").touch()
    rig.run("full", "W1", COMMIT)
    rig.run("full", "W2")
    rig.run("full", "W3")
    rig.run("full", "W6")
    rig.run("full", "W8", COMMIT)
    (rig.fake / "host-state").touch()
    (rig.fake / "host-volume").touch()
    (rig.fake / "host-exchange").touch()
    (rig.fake / "ruleset").write_text("fbx-pilot\n")
    rig.bucket(TEST_BUCKET, [("seg/1", "v1", "2020-01-01T00:00:00Z", "v"), ("seg/1", "m1", "None", "m")])
    rig.bucket(MAIL_BUCKET, [])
    (rig.fake / "state").write_text('aws_s3_bucket.test\naws_ses_email_identity.tester["a"]\naws_s3_bucket.mail\naws_s3_bucket.primary\n')
    rc, out, err = rig.run("full", "rollback")
    log = rig.log()
    if rc != 1 or "R5: state still holds aws_s3_bucket.test aws_ses_email_identity.tester[\"a\"]" not in err or "aws_s3_bucket.primary" in err:
        problems.append(f"R5 did not stop naming the plan's resources still in state: {rc} {err[-400:]}")
    if "pilot-wipe.sh" not in log or (rig.fake / "host-exchange").exists():
        problems.append("R1 did not wipe a host that held no state before the rollout, the exchange data volume included")
    if text(rig.fake / "keys").strip() or log.count("iam update-access-key") != 1 or (rig.config / "pilot-ses-smtp.yml").exists():
        problems.append("R2 did not deactivate and delete the key W6 made and shred the local SMTP file")
    if (rig.fake / "ns").exists() or "aws profile=default route53 change-resource-record-sets" not in log:
        problems.append("R3 did not delete the NS record in the default account")
    if (rig.fake / "ruleset").exists() or text(rig.fake / "bucket-fbx-pilot-test-records-688090942172-us-east-1-an").strip():
        problems.append("R4 did not deactivate the rule set and delete the expired version and marker")
    if "batch-delete-image" in log:
        problems.append("R6 ran after R5 stopped")
    (rig.fake / "state").write_text("aws_s3_bucket.primary\n")
    (rig.fake / f"bucket-{TEST_BUCKET}").unlink()
    (rig.fake / f"bucket-{MAIL_BUCKET}").unlink()
    rc, out, err = rig.run("full", "rollback")
    if rc != 0 or rig.log().count("batch-delete-image") != 5 or len(list(rig.fake.glob("gone-fbx-*"))) != 5:
        problems.append(f"after state was cleared the rerun did not finish with R6 deleting the commit in five repositories: {rc} {err[-300:]}")
    order = [l["step"] for l in rig.record("full") if l["event"] == "rollback"]
    if order[-6:] != ["R1", "R2", "R3", "R4", "R5", "R6"]:
        problems.append(f"the rerun's R steps ran in the order {order[-6:]}")
    check("B.3", "rollback_reads_the_record_and_runs_r1_to_r6_in_order", problems)


def locked_versions_stop_r4(rig):
    problems = []
    rig.run("locked", "W2")
    rig.bucket(TEST_BUCKET, [("seg/2", "v2", "2099-01-01T00:00:00Z", "v")])
    (rig.fake / "state").write_text("aws_s3_bucket.test\n")
    rc, _, err = rig.run("locked", "rollback")
    if rc != 3 or "R4: 1 versions are locked until 2099-01-01T00:00:00Z" not in err or "s3api delete-object" in rig.log() or rig.ran("locked", "R5"):
        problems.append(f"R4 did not stop with exit 3 and the retain-until date, or deleted a locked version, or R5 ran: {rc} {err[-300:]}")
    check("B.4", "r4_stops_on_a_locked_version_and_names_its_date", problems)


def canon(record):
    if record is None:
        return None
    return {**record, "ResourceRecords": sorted(record["ResourceRecords"], key=lambda r: r["Value"])}


def r4_keeps_a_bucket_from_before(rig):
    problems = []
    old = [("seg/0", "v0", "2020-01-01T00:00:00Z", "v")]
    rig.bucket(TEST_BUCKET, old)
    rc, _, _ = rig.run("pre", "W2")
    before = [l for l in rig.record("pre") if l["event"] == "before"]
    if rc != 0 or len(before) != 1 or before[0].get("test_bucket") != TEST_BUCKET or before[0].get("test_bucket_existed") is not True \
            or before[0].get("mail_bucket_existed") is not False:
        problems.append(f"W2 did not journal, before its apply, that the test bucket was there and the mail bucket was not: {rc} {before}")
    log = rig.log()
    if "pilot-tf.sh apply" not in log or not -1 < log.find("s3api head-bucket") < log.find("pilot-tf.sh apply"):
        problems.append("W2 did not read the buckets before the apply")
    (rig.fake / "ruleset").write_text("fbx-pilot\n")
    rc, _, err = rig.run("pre", "rollback")
    want = f"R4: {TEST_BUCKET} existed before rollout pre; its versions are not deleted; the owner decides"
    if rc != 1 or want not in err:
        problems.append(f"R4 did not stop on a bucket from before the rollout: {rc} {err[-300:]}")
    if rig.writes() or rig.rows(TEST_BUCKET) != [list(r) for r in old] or text(rig.fake / "ruleset").strip() != "fbx-pilot":
        problems.append(f"R4 changed something while it stopped: {rig.writes()}")
    if rig.ran("pre", "R5"):
        problems.append("R5 ran after R4 stopped")
    (rig.fake / "ruleset").unlink(missing_ok=True)
    (rig.fake / f"bucket-{TEST_BUCKET}").unlink(missing_ok=True)
    rig.run("again", "W2")
    rig.bucket(TEST_BUCKET, old)
    (rig.fake / "state").write_text("aws_s3_bucket.test\n")
    rc, _, _ = rig.run("again", "W2")
    if rc != 0 or len([l for l in rig.record("again") if l["event"] == "before"]) != 1:
        problems.append(f"a second W2 journaled the buckets again: {rc}")
    rc, _, err = rig.run("again", "rollback")
    if rc != 1 or "R5: state still holds aws_s3_bucket.test" not in err or rig.rows(TEST_BUCKET) != []:
        problems.append(f"after a second W2, R4 did not empty the bucket the first W2 made: {rc} {rig.rows(TEST_BUCKET)} {err[-300:]}")
    check("B.5", "r4_stops_on_a_bucket_that_existed_before_w2", problems)


def r3_restores_only_its_own(rig):
    problems = []
    (rig.fake / "ns").write_text(json.dumps(PRIOR_NS))
    rc1, _, _ = rig.run("prior", "W3")
    rc2, _, err = rig.run("prior", "W3")
    if rc1 != 0 or rc2 != 0:
        problems.append(f"W3 over an earlier delegation exited {rc1} then {rc2}: {err[-300:]}")
    if canon(rig.ns()) == canon(PRIOR_NS):
        problems.append("W3 did not write the pilot zone's servers")
    rc, _, err = rig.run("prior", "rollback")
    if rc != 0 or canon(rig.ns()) != canon(PRIOR_NS):
        problems.append(f"R3 did not put back the delegation from before the rollout: {rc} {rig.ns()} {err[-300:]}")
    if '"UPSERT"' not in text(rig.fake / "last-batch"):
        problems.append("R3 did not restore the prior record with an UPSERT")
    rc, _, _ = rig.run("prior", "rollback")
    if rc != 0 or "change-resource-record-sets" in rig.log():
        problems.append(f"a second rollback changed the restored record again: {rc}")

    (rig.fake / "ns").unlink(missing_ok=True)
    rig.run("moved", "W3")
    third = {"Name": "pilot.fbatchex.com.", "Type": "NS", "TTL": 300, "ResourceRecords": [{"Value": "ns-third.example.net."}]}
    (rig.fake / "ns").write_text(json.dumps(third))
    rc, _, err = rig.run("moved", "rollback")
    if rc != 1 or "R3: the NS record for pilot.fbatchex.com is not the one rollout moved wrote; not changed; the owner decides" not in err:
        problems.append(f"R3 did not stop on a delegation it did not write: {rc} {err[-300:]}")
    if canon(rig.ns()) != canon(third) or "change-resource-record-sets" in rig.log():
        problems.append("R3 changed a delegation it did not write")
    if "R4" in [l["step"] for l in rig.record("moved") if l["event"] == "rollback"]:
        problems.append("R4 ran after R3 stopped")

    (rig.fake / "ns").unlink(missing_ok=True)
    rc1, _, _ = rig.run("changed", "W3")
    installed = rig.ns()
    (rig.fake / "name-servers").write_text('["ns-7.example.org","ns-8.example.net"]')
    (rig.fake / "fail-change-resource-record-sets").touch()
    rc2, _, _ = rig.run("changed", "W3")
    (rig.fake / "fail-change-resource-record-sets").unlink(missing_ok=True)
    (rig.fake / "name-servers").unlink(missing_ok=True)
    if rc1 != 0 or rc2 == 0 or canon(rig.ns()) != canon(installed):
        problems.append(f"W3 then a retry with other servers whose UPSERT fails exited {rc1} and {rc2} and left {rig.ns()}")
    rc, _, err = rig.run("changed", "rollback")
    if rc != 0 or rig.ns() is not None:
        problems.append(f"after a failed retry with other servers R3 did not remove the record the first W3 wrote: {rc} {rig.ns()} {err[-300:]}")
    check("B.6", "r3_restores_the_prior_delegation_and_stops_on_one_it_did_not_write", problems)


def failures_fail(rig):
    problems = []
    (rig.fake / "fail-head-bucket").touch()
    rc, _, _ = rig.run("w2deny", "W2")
    if rc == 0 or "pilot-tf.sh apply" in rig.log():
        problems.append(f"with head-bucket denied W2 exited {rc} or applied")
    (rig.fake / "fail-head-bucket").unlink(missing_ok=True)
    expired = [("seg/1", "v1", "2020-01-01T00:00:00Z", "v")]
    for op in ("list-object-versions", "head-object", "head-bucket"):
        rollout = f"deny-{op}"
        rig.run(rollout, "W2")
        rig.bucket(TEST_BUCKET, expired)
        (rig.fake / "state").write_text("aws_s3_bucket.test\n")
        (rig.fake / f"fail-{op}").touch()
        rc, out, _ = rig.run(rollout, "rollback")
        (rig.fake / f"fail-{op}").unlink(missing_ok=True)
        if rc == 0 or "PASS R4" in out or rig.rows(TEST_BUCKET) != [list(r) for r in expired] or rig.ran(rollout, "R5"):
            problems.append(f"with {op} denied R4 exited {rc}, passed, deleted or let R5 run")
    (rig.fake / f"bucket-{TEST_BUCKET}").unlink(missing_ok=True)
    (rig.fake / "state").unlink(missing_ok=True)
    rig.run("iam", "W6")
    (rig.fake / "fail-get-user").touch()
    rc, out, _ = rig.run("iam", "rollback")
    (rig.fake / "fail-get-user").unlink(missing_ok=True)
    if rc == 0 or "PASS R2" in out or not text(rig.fake / "keys").strip() or not (rig.config / "pilot-ses-smtp.yml").exists():
        problems.append(f"with get-user denied R2 exited {rc}, passed or revoked")
    rig.run("state", "W2")
    (rig.fake / "fail-state-list").touch()
    rc, out, _ = rig.run("state", "rollback")
    (rig.fake / "fail-state-list").unlink(missing_ok=True)
    if rc == 0 or "PASS R5" in out:
        problems.append(f"with state list failing R5 exited {rc} or passed")
    check("B.7", "an_aws_failure_that_is_not_not_found_fails_the_step", problems)


def w6_key_journal(rig):
    problems = []
    smtp = rig.config / "pilot-ses-smtp.yml"
    (rig.fake / "keys").write_text(OLD_KEY + "\n")
    rc1, _, _ = rig.run("key", "W6")
    rc2, _, err = rig.run("key", "W6")
    made = text(rig.fake / "created").strip()
    if rc1 != 0 or rc2 != 0 or made != "1":
        problems.append(f"two runs of W6 exited {rc1} and {rc2} and made {made or 0} keys, not one: {err[-300:]}")
    record = text(rig.config / "pilot-rollout-key.jsonl")
    keys = [l for l in rig.record("key") if l["event"] == "key"]
    if not keys or "AKIA" in record:
        problems.append(f"W6 did not journal its key as a SHA-256 alone: {keys}")
    rc, _, err = rig.run("key", "rollback")
    if rc != 0 or text(rig.fake / "keys").split() != [OLD_KEY] or smtp.exists() or OLD_KEY in rig.log():
        problems.append(f"R2 did not revoke only the key W6 made: {rc} {text(rig.fake / 'keys').split()} {err[-300:]}")

    smtp.write_text(f"courier:\n  smtp:\n    connection_uri: smtp://{OLD_KEY}:pw@email-smtp.us-east-1.amazonaws.com:587/\n")
    smtp.chmod(0o600)
    rc, _, err = rig.run("foreign", "W6")
    if rc == 0 or "holds a key this rollout did not make" not in err or text(rig.fake / "created").strip() != "1":
        problems.append(f"W6 made a key over an SMTP file of another key: {rc} {err[-300:]}")
    rc, _, _ = rig.run("foreign", "rollback")
    if rc != 0 or not smtp.exists() or OLD_KEY not in text(rig.fake / "keys"):
        problems.append(f"R2 removed a key or file this rollout did not make: {rc}")
    smtp.unlink(missing_ok=True)

    (rig.fake / "fail-smtp-script").touch()
    rc, _, _ = rig.run("broken", "W6")
    (rig.fake / "fail-smtp-script").unlink(missing_ok=True)
    if rc == 0 or not [l for l in rig.record("broken") if l["event"] == "key"]:
        problems.append(f"a W6 whose script failed after making the key exited {rc} or did not journal the key")
    rc, _, _ = rig.run("broken", "rollback")
    if rc != 0 or text(rig.fake / "keys").split() != [OLD_KEY]:
        problems.append(f"R2 did not revoke the key a failed W6 made: {rc} {text(rig.fake / 'keys').split()}")

    (rig.fake / "other-key").touch()
    rc, _, _ = rig.run("busy", "W6")
    (rig.fake / "other-key").unlink()
    rc2, _, _ = rig.run("busy", "rollback")
    if rc != 0 or rc2 != 0 or sorted(text(rig.fake / "keys").split()) != sorted([OLD_KEY, OTHER_KEY]) or OTHER_KEY in rig.log():
        problems.append(f"W6 claimed, or R2 revoked, a key another actor made during W6: {rc} {rc2} {text(rig.fake / 'keys').split()}")
    (rig.fake / "keys").write_text(OLD_KEY + "\n")

    made = text(rig.fake / "created").strip()
    (rig.fake / "crash-after-create").touch()
    rc1, _, _ = rig.run("crash", "W6")
    (rig.fake / "crash-after-create").unlink()
    lost = [k for k in text(rig.fake / "keys").split() if k != OLD_KEY]
    rc2, _, err2 = rig.run("crash", "W6")
    if rc1 == 0 or rc2 == 0 or "ownership unclear" not in err2 or text(rig.fake / "created").strip() != str(int(made) + 1):
        problems.append(f"after a crash between the create and the key line, a retry of W6 exited {rc2} or made another key: {err2[-300:]}")
    rc, _, err = rig.run("crash", "rollback")
    want = "R2: a key appeared after rollout crash began making one and is not journaled; ownership unclear; the owner decides"
    if rc != 1 or want not in err or text(rig.fake / "keys").split() != [OLD_KEY, *lost] or "delete-access-key" in rig.log():
        problems.append(f"R2 did not stop on a key a crashed W6 may have made: {rc} {err[-300:]}")
    (rig.fake / "keys").write_text(OLD_KEY + "\n")

    made = text(rig.fake / "created").strip()
    (rig.fake / "crash-before-create").touch()
    rc1, _, _ = rig.run("early", "W6")
    (rig.fake / "crash-before-create").unlink()
    rc2, _, err2 = rig.run("early", "W6")
    rc3, _, _ = rig.run("early", "rollback")
    if rc1 == 0 or rc2 != 0 or text(rig.fake / "created").strip() != str(int(made) + 1) or rc3 != 0 or text(rig.fake / "keys").split() != [OLD_KEY]:
        problems.append(f"after a crash before the create, the retry exited {rc2} or rollback {rc3} left {text(rig.fake / 'keys').split()}: {err2[-300:]}")
    check("B.8", "w6_reuses_its_journaled_key_and_r2_revokes_only_journaled_keys", problems)


def rule_set_restore(rig):
    problems = []
    (rig.fake / "ruleset").write_text("other-set\n")
    rig.run("rs", "W2")
    (rig.fake / "ruleset").write_text("fbx-pilot\n")
    rc, _, err = rig.run("rs", "rollback")
    if rc != 0 or text(rig.fake / "ruleset").strip() != "other-set" or "set-active-receipt-rule-set --region us-east-1 --rule-set-name other-set" not in rig.log():
        problems.append(f"R4 did not make the rule set active before the rollout active again: {rc} {text(rig.fake / 'ruleset')!r} {err[-300:]}")
    (rig.fake / "ruleset").unlink(missing_ok=True)
    rig.run("rs2", "W2")
    (rig.fake / "ruleset").write_text("someone-else\n")
    rc, _, _ = rig.run("rs2", "rollback")
    if rc != 0 or text(rig.fake / "ruleset").strip() != "someone-else" or "set-active-receipt-rule-set" in rig.log():
        problems.append(f"R4 changed a rule set this rollout did not make active: {rc}")
    (rig.fake / "ruleset").write_text("fbx-pilot\n")
    rig.run("rs3", "W2")
    rc, _, _ = rig.run("rs3", "rollback")
    if rc != 0 or text(rig.fake / "ruleset").strip() != "fbx-pilot" or "set-active-receipt-rule-set" in rig.log():
        problems.append(f"R4 turned off a rule set that was active before the rollout: {rc}")
    check("B.9", "r4_restores_the_prior_receipt_rule_set_and_leaves_another", problems)


def r4_needs_this_stacks_state(rig):
    problems = []
    theirs = [("seg/9", "v9", "2020-01-01T00:00:00Z", "v")]

    def stops(rollout, why):
        rc, _, err = rig.run(rollout, "rollback")
        head = f"R4: {TEST_BUCKET} is not the bucket rollout {rollout} made ("
        tail = "); its versions are not deleted; the owner decides"
        said = [l for l in err.splitlines() if l.startswith(head) and l.endswith(tail)]
        if rc != 1 or not said or rig.rows(TEST_BUCKET) != [list(r) for r in theirs] or rig.writes():
            problems.append(f"{why}: R4 exited {rc}, wrote {rig.writes()} or did not say the bucket is not this rollout's: {err[-300:]}")

    def reset():
        for name in ("state", f"bucket-{TEST_BUCKET}", f"created-{TEST_BUCKET}", "state-id-aws_s3_bucket.test"):
            (rig.fake / name).unlink(missing_ok=True)

    (rig.fake / "fail-apply").touch()
    rc, _, _ = rig.run("appear", "W2")
    (rig.fake / "fail-apply").unlink()
    before = [l for l in rig.record("appear") if l["event"] == "before"]
    if rc == 0 or not before or before[0].get("test_bucket_existed") is not False:
        problems.append(f"W2 with a failing apply exited {rc} or did not journal the test bucket absent: {before}")
    rig.bucket(TEST_BUCKET, theirs)
    stops("appear", "a bucket that appeared after W2's failed apply, not in state")
    reset()

    for rollout, state_id in (("stale", "fbx-pilot-other-records-688090942172-us-east-1-an"), ("noid", "MISSING")):
        rig.run(rollout, "W2")
        rig.bucket(TEST_BUCKET, theirs)
        (rig.fake / "state").write_text("aws_s3_bucket.test\n")
        (rig.fake / "state-id-aws_s3_bucket.test").write_text(state_id)
        stops(rollout, f"a state address whose id is {state_id}")
        reset()

    rig.run("older", "W2")
    rig.bucket(TEST_BUCKET, theirs)
    (rig.fake / "state").write_text("aws_s3_bucket.test\n")
    (rig.fake / f"created-{TEST_BUCKET}").write_text("2020-01-01T00:00:00+00:00\n")
    stops("older", "a bucket created before W2 began")
    reset()

    rig.run("undated", "W2")
    rig.bucket(TEST_BUCKET, theirs)
    (rig.fake / "state").write_text("aws_s3_bucket.test\n")
    (rig.fake / f"created-{TEST_BUCKET}").write_text("2026-13-45T99:99:99Z\n")
    stops("undated", "a creation date that is no date")
    reset()

    rig.run("good", "W2")
    rig.bucket(TEST_BUCKET, theirs)
    (rig.fake / "state").write_text("aws_s3_bucket.test\n")
    rc, _, err = rig.run("good", "rollback")
    if rc != 1 or "R5: state still holds aws_s3_bucket.test" not in err or rig.rows(TEST_BUCKET) != []:
        problems.append(f"R4 did not empty the bucket W2 made, named in state and newer than W2: {rc} {rig.rows(TEST_BUCKET)} {err[-300:]}")
    reset()
    check("B.10", "r4_stops_on_a_bucket_absent_from_this_stacks_state", problems)


def w8_pins_the_host_key_before_its_first_ssh(rig):
    problems = []
    rc, _, err = rig.run("key", "W8", COMMIT)
    log = rig.log().splitlines()
    pin = f"host-key.sh 192.0.2.10 i-0123456789abcdef0 {rig.config}/pilot-exchange-known_hosts us-east-1 phase= domain="
    pinned = [i for i, l in enumerate(log) if l == pin]
    ssh = [i for i, l in enumerate(log) if l.startswith("ssh ")]
    if rc != 0 or not pinned or not ssh or pinned[0] > ssh[0]:
        problems.append(f"W8 did not run host-key.sh with pilot-play.sh's arguments before its first ssh: {rc} {err[-200:]} {log}")
    bare = [l for l in log if l.startswith("ssh ") and " -o IdentitiesOnly=yes " not in l]
    if bare:
        problems.append(f"W8 ran ssh without -o IdentitiesOnly=yes, so an agent offering many keys is refused: {bare}")
    (rig.fake / "fail-host-key").touch()
    rc, _, _ = rig.run("nokey", "W8", COMMIT)
    if rc == 0 or any(l.startswith("ssh ") for l in rig.log().splitlines()) or "pilot-play.sh" in rig.log():
        problems.append(f"W8 went on to ssh or the play when host-key.sh failed: {rc}")
    if any(l["event"] == "begin" for l in rig.record("nokey")):
        problems.append("W8 began when host-key.sh failed")
    (rig.fake / "fail-host-key").unlink()
    check("B.11", "w8_pins_the_host_key_before_its_first_ssh", problems)


def w8_waits_for_the_front_within_a_bound(rig):
    problems = []
    (rig.fake / "curl-fails").write_text("2\n")
    os.environ["FBX_PILOT_READY_EVERY"] = "0"
    try:
        rc, _, err = rig.run("slow", "W8", COMMIT)
        curls = [l for l in rig.log().splitlines() if l.startswith("curl ") and l.endswith(" https://pilot.fbatchex.com/")]
        if rc != 0 or len(curls) != 3:
            problems.append(f"W8 did not poll the front until it answered 200 0: exit {rc}, {len(curls)} curl calls, {err[-200:]}")
        (rig.fake / "curl-never").touch()
        (rig.fake / "curl-clock-ms").write_text("0\n")
        os.environ["FBX_PILOT_READY_WAIT"] = "1"
        rc, _, err = rig.run("never", "W8", COMMIT)
        curls = [l for l in rig.log().splitlines() if l.startswith("curl ")]
        if rc == 0 or len(curls) != 2 or "000 0" not in err or "within 1 s" not in err:
            problems.append(f"W8 did not retry, then fail naming the last answer and its bound: exit {rc}, {len(curls)} curl calls, {err[-200:]}")
    finally:
        os.environ.pop("FBX_PILOT_READY_EVERY", None)
        os.environ.pop("FBX_PILOT_READY_WAIT", None)
        (rig.fake / "curl-never").unlink(missing_ok=True)
        (rig.fake / "curl-clock-ms").unlink(missing_ok=True)
    check("B.12", "w8_waits_for_the_front_within_a_bound", problems)


def w8_needs_the_exchange_behind_the_front(rig):
    problems = []
    (rig.fake / "exchange-down").touch()
    os.environ["FBX_PILOT_READY_EVERY"] = "0"
    os.environ["FBX_PILOT_READY_WAIT"] = "1"
    try:
        rc, _, err = rig.run("down", "W8", COMMIT)
        urls = [l.split()[-1] for l in rig.log().splitlines() if l.startswith("curl ")]
        if rc == 0:
            problems.append("W8 passed while / answered 200 0 and /v1/markets, the route to the exchange, answered 502")
        if "https://pilot.fbatchex.com/v1/markets" not in urls:
            problems.append(f"W8 never asked https://pilot.fbatchex.com/v1/markets: {urls}")
        if "https://pilot.fbatchex.com/v1/markets gives 502 0" not in err or "within 1 s" not in err:
            problems.append(f"W8 did not fail naming /v1/markets, its last answer and its bound: {err[-300:]}")
        (rig.fake / "exchange-down").unlink()
        rc, _, err = rig.run("up", "W8", COMMIT)
        urls = [l.split()[-1] for l in rig.log().splitlines() if l.startswith("curl ")]
        if rc != 0 or "https://pilot.fbatchex.com/v1/markets" not in urls:
            problems.append(f"W8 did not pass once /v1/markets answered 200 0: exit {rc}, {urls}, {err[-200:]}")
    finally:
        os.environ.pop("FBX_PILOT_READY_EVERY", None)
        os.environ.pop("FBX_PILOT_READY_WAIT", None)
    check("B.13", "w8_needs_the_exchange_behind_the_front", problems)


def w8_gives_both_routes_one_bound(rig):
    problems = []
    (rig.fake / "clock").write_text("1000\n")
    (rig.fake / "curl-fails").write_text("2\n")
    (rig.fake / "exchange-down").touch()
    os.environ["FBX_PILOT_READY_EVERY"] = "0"
    os.environ["FBX_PILOT_READY_WAIT"] = "4"
    try:
        rc, _, err = rig.run("bound", "W8", COMMIT)
        urls = [l.split()[-1] for l in rig.log().splitlines() if l.startswith("curl ")]
        front = urls.count("https://pilot.fbatchex.com/")
        markets = urls.count("https://pilot.fbatchex.com/v1/markets")
        if rc == 0 or front != 3 or markets != 2:
            problems.append(f"with a clock that ticks 1 s a read and a 4 s bound, / answering on its third poll and /v1/markets never, "
                            f"W8 should poll / 3 times and /v1/markets 2 times and fail: exit {rc}, / {front}, /v1/markets {markets}, {err[-200:]}")
    finally:
        os.environ.pop("FBX_PILOT_READY_EVERY", None)
        os.environ.pop("FBX_PILOT_READY_WAIT", None)
    check("B.14", "w8_gives_both_routes_one_bound", problems)


def w8_holds_past_the_records_outage_window(rig):
    problems = []
    outage_ms = int(re.search(r"pub const RECORDS_OUTAGE: Duration = ms\(([0-9_]+)\);",
                              (ROOT / "crates" / "fbx-budget" / "src" / "lib.rs").read_text())[1].replace("_", ""))
    (rig.fake / "clock").write_text("1000\n")
    (rig.fake / "records-out-after").write_text("1\n")
    os.environ["FBX_PILOT_READY_EVERY"] = "0"
    try:
        rc, _, err = rig.run("out", "W8", COMMIT)
        markets = [l for l in rig.log().splitlines() if l.startswith("curl ") and l.endswith(" https://pilot.fbatchex.com/v1/markets")]
        if rc == 0 or len(markets) != 2 or "https://pilot.fbatchex.com/v1/markets gives 503 0" not in err \
                or f"{outage_ms} ms" not in err:
            problems.append(f"/v1/markets answered 200 0, then 503 0 after the records window: W8 should ask twice and fail naming "
                            f"503 0 and RECORDS_OUTAGE ({outage_ms} ms): exit {rc}, {len(markets)} asks, {err[-300:]}")
        (rig.fake / "records-out-after").unlink()
        (rig.fake / "clock").write_text("1000\n")
        (rig.fake / "log").write_text("")
        rc, out, err = rig.run("held", "W8", COMMIT)
        lines = rig.log().splitlines()
        asks = [i for i, l in enumerate(lines) if l.startswith("curl ") and l.endswith(" https://pilot.fbatchex.com/v1/markets")]
        if rc != 0 or len(asks) != 2:
            problems.append(f"with /v1/markets answering 200 0 throughout W8 should ask it twice and pass: exit {rc}, {len(asks)} asks, {err[-300:]}")
    finally:
        os.environ.pop("FBX_PILOT_READY_EVERY", None)
    check("B.15", "w8_holds_past_the_records_outage_window", problems)


def w8_keeps_the_first_host_record(rig):
    problems = []
    rc, _, err = rig.run("again", "W8", COMMIT)
    (rig.fake / "host-state").touch()
    (rig.fake / "host-volume").touch()
    rc2, _, err2 = rig.run("again", "W8", COMMIT)
    host = [l for l in rig.record("again") if l["step"] == "W8" and l["event"] == "host"]
    if rc != 0 or rc2 != 0 or len(host) != 1 or host[0].get("state_dir") is not False or host[0].get("postgres_volume") is not False:
        problems.append(f"a second W8 recorded the host again, so R1 would read the state the first W8 made: {rc} {rc2} {host} {err2[-200:]}")
    rc, _, err = rig.run("again", "rollback")
    if "R1: host state existed" in err or "pilot-wipe.sh" not in rig.log():
        problems.append(f"R1 did not wipe the host the rollout's first W8 found empty: {rc} {err[-300:]}")
    check("B.16", "w8_keeps_the_first_host_record", problems)


def w8_without_an_input_reads_the_journal_rules_when_the_host_holds_a_database(rig):
    problems = []
    facts = rig.fake / "host" / "before" / "facts.txt"
    base = facts.read_text()
    (rig.fake / "host-volume").touch()
    for label, text, says in (("pilot", swap(base, *PILOT_RULES), ("pilot-rules", "input")),
                              ("unknown", swap(base, f"{TEST_GEN}:test", f"{TEST_GEN}:unknown"), ("journal_rules",)),
                              ("missing", swap(base, f"FACT journal_rules {TEST_GEN}:test\n", ""), ("journal_rules",)),
                              ("not-a-count", swap(base, "FACT ambiguous_not_paid 0", "FACT ambiguous_not_paid x"), ("ambiguous_not_paid",)),
                              ("pilot-not-paid", swap(swap(base, *PILOT_RULES), "FACT ambiguous_not_paid 0", "FACT ambiguous_not_paid 1"), (PILOT_GEN, "not_paid"))):
        facts.write_text(text)
        rc, out, err = rig.run(f"bare-{label}", "W8", COMMIT)
        log = rig.log()
        if rc == 0 or "pilot-play.sh" in log or "hostscript facts " not in log or any(w not in err for w in says):
            problems.append(f"W8 without an input on a host with a database and journal_rules {label} should read the facts and stop before the play, naming {says}: {rc} {err[-300:]}")
    facts.write_text(base)
    rc, out, err = rig.run("bare-test", "W8", COMMIT)
    log = rig.log()
    if rc != 0 or "hostscript facts" not in log or f"pilot-play.sh {COMMIT}" not in log:
        problems.append(f"W8 without an input on a test-rules host should read the facts and play as today: {rc} {err[-300:]}")
    facts.write_text(swap(base, *PILOT_RULES))
    (rig.fake / "docker-down").touch()
    rc, out, err = rig.run("bare-docker-down", "W8", COMMIT)
    log = rig.log()
    if rc == 0 or "pilot-play.sh" in log or "Docker volumes" not in err:
        problems.append(f"W8 without an input on a host whose docker cannot list volumes cannot tell whether it holds a journal and should stop before the play: {rc} {err[-300:]}")
    (rig.fake / "docker-down").unlink()
    (rig.fake / "host-volume").unlink()
    rc, out, err = rig.run("bare-fresh", "W8", COMMIT)
    log = rig.log()
    if rc != 0 or "hostscript facts" in log or f"pilot-play.sh {COMMIT}" not in log:
        problems.append(f"W8 without an input on a host with no database holds no journal, so it plays without the facts: {rc} {err[-300:]}")
    facts.write_text(base)
    check("B.17", "w8_without_an_input_reads_the_journal_rules_when_the_host_holds_a_database_and_stops_unknown_or_pilot_rules", problems)


def rollout_needs_ci_evidence(rig):
    problems = []
    (rig.fake / "images").touch()
    rc, _, err = rig.run("yes", "W1", COMMIT)
    begin = [l for l in rig.record("yes") if l["event"] == "begin"]
    if rc != 0 or not begin or begin[0].get("evidence") != "yes" or f"push-images.sh {COMMIT} pilot" not in rig.log():
        problems.append(f"with a green FULL run on the commit W1 did not proceed and record evidence yes: {rc} {begin} {err[-300:]}")
    (rig.fake / "gh.json").write_text(json.dumps(evidence(snapshots=False)))
    rc, _, err = rig.run("no-snapshots", "W1", COMMIT)
    if rc == 0 or "no CI evidence" not in err or "no completed upgrade-snapshots run" not in err or rig.record("no-snapshots"):
        problems.append(f"with a green FULL run and no upgrade-snapshots run W1 did not refuse, naming the script's reason: {rc} {rig.record('no-snapshots')} {err[-300:]}")
    (rig.fake / "gh.json").write_text(json.dumps(evidence(green=False)))
    for step in ("W1", "W8"):
        rc, _, err = rig.run(f"no-{step.lower()}", step, COMMIT)
        if rc == 0 or "no CI evidence" not in err or "no completed FULL run" not in err or rig.record(f"no-{step.lower()}") \
                or "push-images.sh" in rig.log() or "host-key.sh" in rig.log() or "pilot-play.sh" in rig.log():
            problems.append(f"with no FULL run {step} did not refuse before acting, naming the script's reason: {rc} {rig.record(f'no-{step.lower()}')} {err[-300:]}")
    os.environ["FBX_ROLLOUT_WITHOUT_EVIDENCE"] = "hotfix \"cancel\" path, owner asked 2026-12-04"
    try:
        rc, _, err = rig.run("over", "W1", COMMIT)
    finally:
        os.environ.pop("FBX_ROLLOUT_WITHOUT_EVIDENCE", None)
    begin = [l for l in rig.record("over") if l["event"] == "begin"]
    if rc != 0 or not begin or begin[0].get("evidence") != "override" \
            or begin[0].get("override_reason") != "hotfix \"cancel\" path, owner asked 2026-12-04" \
            or not str(begin[0].get("evidence_answer", "")).startswith("no: ") or "push-images.sh" not in rig.log():
        problems.append(f"an override naming its reason did not proceed and record the reason and the script's answer: {rc} {begin} {err[-300:]}")
    os.environ["FBX_ROLLOUT_WITHOUT_EVIDENCE"] = ""
    try:
        rc, _, err = rig.run("blank", "W1", COMMIT)
    finally:
        os.environ.pop("FBX_ROLLOUT_WITHOUT_EVIDENCE", None)
    if rc == 0 or rig.record("blank"):
        problems.append(f"an override with no reason was taken: {rc} {err[-300:]}")
    (rig.fake / "gh.json").unlink()
    rc, _, err = rig.run("down", "W1", COMMIT)
    if rc == 0 or "could not be read" not in err or "api.github.com" not in err or rig.record("down") or "push-images.sh" in rig.log():
        problems.append(f"with the GitHub API unreachable W1 did not refuse naming the failure: {rc} {rig.record('down')} {err[-300:]}")
    check("E.1", "rollout_needs_ci_evidence", problems)


FROM_SHA = "1" * 40
REGISTRY = "688090942172.dkr.ecr.us-east-1.amazonaws.com"
REPO_VARS = {"fbx-exchange": "FBX_EXCHANGE_IMAGE", "fbx-minio": "FBX_MINIO_IMAGE", "fbx-chrony": "FBX_CHRONY_IMAGE", "fbx-front": "FBX_FRONT_IMAGE", "fbx-postgres": "FBX_POSTGRES_IMAGE"}
TEST_GEN = "7e57" * 8
PILOT_GEN = "9170" * 8
STEPS =["U1", "U2", "U3", "W1", "U4", "U6", "C2", "W8", "U7", "U8", "U9", "U10", "F3", "U12"]
PLAY = """PLAY [The pilot site] ***
TASK [The stack's settings] ***
changed: [pilot]
TASK [The backup and sealing timers run with the stack] ***
changed: [pilot]
TASK [Anything unchanged] ***
ok: [pilot]
RUNNING HANDLER [Restart the stack] ***
changed: [pilot]
PLAY RECAP ***
pilot : ok=51 changed=3 unreachable=0 failed=0 skipped=8 rescued=0 ignored=0
"""
CHANGED = ["The stack's settings", "The backup and sealing timers run with the stack", "Restart the stack"]
IO_HIGH = "some avg10=30.00 avg60=25.00 avg300=9.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n"
GOOD_ROUTES = {"routes": [{"path": "/", "status": 200, "content_type": "text/html", "cache_control": "no-cache"},
                          {"path": "/v1/markets", "status": 200, "content_type": "application/json"},
                          {"path": "/admin", "status": 404}]}


def digest(repo, tag):
    import hashlib
    return "sha256:" + hashlib.sha256((repo + "imageTag=" + tag).encode()).hexdigest()


def image_lines(tag):
    return "".join(f"FACT image {var}={REGISTRY}/{repo}@{digest(repo, tag)}\n" for repo, var in REPO_VARS.items())


def running_lines(tag):
    return "".join(f"FACT running {name} {REGISTRY}/{repo}@{digest(repo, tag)} yes\n"
                   for name, repo in (("fbx-exchange-1", "fbx-exchange"), ("fbx-front-1", "fbx-front"), ("fbx-net-1", "fbx-front"),
                                      ("fbx-postgres-1", "fbx-postgres")))


IDS = ["a1" * 8, "b2" * 8, "c3" * 8]
SESSION = "d4" * 8
NEW_ID = "e5" * 8
ACCOUNTS = [f"{n:016x}" for n in range(19)]
NOW_AFTER = 1796766296
FAR = 4102444800


def sessions_text(ids=IDS, sessions=((SESSION, FAR),), now=NOW_AFTER, total=3):
    return (f"T x\nNOW {now}\nKRATOS_SESSIONS active {len(sessions)} total {total} identities_with_active {len(sessions)}\n"
            + "".join(f"KRATOS_ACTIVE_SESSION {h} expires {e}\n" for h, e in sessions)
            + f"KRATOS_IDENTITIES {len(ids)}\n" + "".join(f"KRATOS_IDENTITY {i}\n" for i in ids)
            + "KRATOS running started=x restarts=0\nKRATOS_YML sha256 5d3c82b8 revoke_hook_lines 1\nDONE\n")


FILES = {"Caddyfile.pilot": "8653e4e9a0c3d2f1", "compose.yaml": "1111111111111111", "compose.identity.yaml": "2222222222222222",
         "compose.invites.yaml": "3333333333333333", "compose.cert.yaml": "4444444444444444", "compose.pilot.yaml": "5555555555555555",
         "compose.pilot-identity.yaml": "209668fa11223344", "kratos.yml": "5d3c82b8634158fd", "invites": "6666666666666666",
         "compose.backup.yaml": "b7b7b7b7b7b7b7b7", "compose.pilot-backup.yaml": "c8c8c8c8c8c8c8c8", "fbx-pilot.service": "d9d9d9d9d9d9d9d9"}
STARTED_BEFORE = "2026-12-07T22:42:27.293829813Z"
STARTED_AFTER = "2026-12-08T21:38:14.016015085Z"


WATCHED = f"FACT watch_done 1\nFACT serve_seconds 3.6\nFACT serve_started {STARTED_AFTER}\n"
UNWATCHED = "FACT watch_done 0\n"


def canned(phase, commit):
    after = phase == "after"
    head = 3041556 if after else 3030045
    lease = 13 if after else 12
    versions = "18,19,20,21" if after else "18,19,20"
    settings = "FBX_A,FBX_B,FBX_OPEN_REGISTRATION" if after else "FBX_A,FBX_B"
    refs = {repo: f"{REGISTRY}/{repo}@{digest(repo, commit if after else FROM_SHA)}" for repo in REPO_VARS}
    open_registration = "true" if after else "false"
    files = {**FILES, **({"compose.pilot-identity.yaml": "7e57ab1e55667788"} if after else {})}
    return {
        "record": f"T 2026-12-08T21:56:10Z\nJ_HEAD {head} count {head}\nJ_GEN 14640d6f\nSEG 3 max_last {head - 30}\n"
                  "WALK through 2712764 breach NULL\n"
                  f"REFINERY {21 if after else 20}\nKRATOS_IDENTITIES total 3 non_smoke 3 smoke 0\n"
                  "KEYSTORE_ACCOUNTS total 19 of_non_smoke_identities 19 of_smoke_identities 0 identity_gone 0\n"
                  + "".join(f"KEYSTORE_ACCOUNT {a}\n" for a in ACCOUNTS) +
                  "OPEN_GTC_ORDERS total 1 tester 1 tester_order_ids [36341] tester_open_lots 20000 ioc_accepted 4\n"
                  "TESTER_ACCOUNTS_WITH_OPEN_ORDERS 1\nKRATOS_SESSIONS active 1\nJOURNAL_ACCOUNTS_OPENED 19 faucet_claims_total 3 faucet_claims_by_tester_accounts 3\n"
                  "EXCH x 2026-12-08T22:42:27Z 0\nUNIT active\nDONE\n",
        "settings": f"T x\nHOST_ENV_NAMES {settings}\nPHASE_ENV_NAMES FBX_PHASE_A\nEXCH_ENV_NAMES {settings},FBX_LISTEN\n"
                    f"SET FBX_HOLDER 0\nSET FBX_LEASE_MS 0\nSET FBX_LAUNCH_TERMS 0\nSET FBX_FEED_URL 0\nSET FBX_OPEN_REGISTRATION {2 if after else 0}\nSET FBX_ACCOUNT_OPEN_MAX 0\nSET FBX_ACCOUNT_ORDER_MAX 0\nSET FBX_ORDER_WINDOW 0\nSET FBX_BOOK_OPEN_MAX 2\n"
                    "VALUE FBX_ACCOUNT_OPEN_MAX - -\nVALUE FBX_BOOK_OPEN_MAX 190 190\n"
                    "VALUE FBX_ACCOUNT_ORDER_MAX - -\nVALUE FBX_ORDER_WINDOW - -\n"
                    "SET FBX_COMPRESSED_SNAPSHOTS 0\nVALUE FBX_COMPRESSED_SNAPSHOTS - -\n"
                    "SET FBX_PRUNED_SNAPSHOTS 0\nVALUE FBX_PRUNED_SNAPSHOTS - -\n"
                    "SET FBX_POSTGRES_IMAGE 0\nSET FBX_DATABASE_BACKUP_BUCKET 0\nSET FBX_DATABASE_BACKUP_REGION 0\nSET FBX_DATABASE_BACKUP_ENDPOINT 0\nSET FBX_DATA_DIR 0\n"
                    + f"VALUE_HOST FBX_POSTGRES_IMAGE {refs['fbx-postgres']}\nVALUE_PHASE FBX_POSTGRES_IMAGE -\nVALUE_EXCH FBX_POSTGRES_IMAGE -\n"
                    + "VALUE_HOST FBX_DATABASE_BACKUP_BUCKET fbx-pilot-database-backup-688090942172-us-west-2-an\nVALUE_PHASE FBX_DATABASE_BACKUP_BUCKET -\nVALUE_EXCH FBX_DATABASE_BACKUP_BUCKET -\n"
                    + "VALUE_HOST FBX_DATABASE_BACKUP_REGION us-west-2\nVALUE_PHASE FBX_DATABASE_BACKUP_REGION -\nVALUE_EXCH FBX_DATABASE_BACKUP_REGION -\n"
                    + "VALUE_HOST FBX_DATABASE_BACKUP_ENDPOINT s3.us-west-2.amazonaws.com\nVALUE_PHASE FBX_DATABASE_BACKUP_ENDPOINT -\nVALUE_EXCH FBX_DATABASE_BACKUP_ENDPOINT -\n"
                    + "VALUE_HOST FBX_DATA_DIR -\nVALUE_PHASE FBX_DATA_DIR -\nVALUE_EXCH FBX_DATA_DIR /var/lib/fbx\n"
                    + f"VALUE_HOST FBX_OPEN_REGISTRATION {open_registration}\nVALUE_PHASE FBX_OPEN_REGISTRATION -\nVALUE_EXCH FBX_OPEN_REGISTRATION {open_registration}\n"
                    + "VALUE_HOST FBX_TERMS_COMPOSE \nVALUE_PHASE FBX_TERMS_COMPOSE -\nVALUE_EXCH FBX_TERMS_COMPOSE -\n"
                    + "UNIT_EXECSTART { path=/usr/bin/docker ; argv[]=/usr/bin/docker compose -p fbx -f compose.yaml -f compose.identity.yaml -f compose.invites.yaml -f compose.cert.yaml -f compose.pilot.yaml -f compose.pilot-identity.yaml -f compose.backup.yaml -f compose.pilot-backup.yaml up -d --no-build --remove-orphans ; }\n"
                    + "".join(f"FILE_SHA {name} {sha}\n" for name, sha in files.items())
                    + f"DROPINS none\nLEASE {lease}|holder-{lease}|2026-12-08\nDONE\n",
        "pgstate": f"T x\nJ_HEAD {head}\nSNAPSHOT_SEQ {head - 14000}\nLEASE {lease}|holder-{lease}\nSTAT journal seq_scan 212\nPG_START x\nREFINERY {versions}\nEXCH x\nDONE\n",
        "sessions": sessions_text(now=NOW_AFTER if after else NOW_AFTER - 3600),
        "snapshots": f"T 2026-12-08T21:12:06.622Z\nHEAD {head}\nNEWEST_SNAPSHOT seq {head - 14000} time 2026-12-08T21:00:00.037745Z epoch {lease}\n"
                     f"SNAPSHOTS_LAST_3 {head - 42000}@19:00:00 {head - 28000}@20:00:00 {head - 14000}@21:00:00\n"
                     f"EXCH started={STARTED_AFTER if after else STARTED_BEFORE} restarts=0\nSNAPSHOT_LOG_LINES:\nEXCH_LOG_LINES 1\nDONE\n",
        "chain": f"CHAIN count=11768 max={head} gaps=0 bad_hash=0 bad_prev=0 epochs=12..13\nDONE\n",
        "facts": f"FACT exchange_id {'b' * 64 if after else 'a' * 64}\nFACT exchange_observed {STARTED_AFTER if after else STARTED_BEFORE}\nFACT exchange_restarts 0\nFACT exchange_started {STARTED_AFTER if after else STARTED_BEFORE}\nFACT watch_done {1 if after else 0}\n"
                 + (f"FACT serve_seconds 3.6\nFACT serve_started {STARTED_AFTER}\n" if after else "")
                 + "FACT listeners *:8000,*:8443,127.0.0.1:8080\nFACT listen_settings none\nFACT open_registration false\nFACT visitor_counter active\n"
                 + f"FACT lease {lease}|holder-{lease}\nFACT journal_rules {TEST_GEN}:test\nFACT ambiguous_not_paid 0\nFACT identity_migrations {'1,9,10' if after else '1,9'}\n"
                 + "FACT exchange_listening FBX_LISTEN 127.0.0.1:8080\nFACT migrations_applied 1\nFACT sqlstate_25p04 0\nFACT compressed_snapshots unset\n"
                 + "FACT pruned_snapshots unset\nFACT backup_position primary\nFACT newest_snapshot_format 4\n"
                 + f"FACT exchange_config {'cfg-after' if after else 'cfg-before'}\nFACT started fbx-postgres-1 {STARTED_AFTER if after else STARTED_BEFORE}\nFACT started fbx-kratos-1 {STARTED_AFTER if after else STARTED_BEFORE}\n"
                 + image_lines(commit if after else FROM_SHA) + running_lines(commit if after else FROM_SHA) + "DONE\n",
        "backup": "T0 x\nBACKUP_PLAN previous /var/backups/fbx-p9/journal-rows-from-1481000.copy last 3020000 from 3020000 head 3030045 previous_matches yes\n"
                  "BACKUP_CHECK identity_dump ok tables 7\nBACKUP_CHECK kratos_dump ok tables 9\n"
                  "BACKUP_CHECK journal_rows_first ok seq 3020001 prev_matches yes\nBACKUP_CHECK function_saved ok lines 171\n"
                  "BACKUP_CHECK lease_unchanged ok\nBACKUP_CHECK restarts_unchanged ok\n"
                  "BACKUP_DONE dir /var/backups/fbx-ID first 3020001 last 3030045 rows 10045 seconds 31.7\nDONE\n",
        "backup-check": "BACKUP_PLAN previous /var/backups/fbx-p9/journal-rows-from-1481000.copy last 3020000 from 3020000 head 3030045 previous_matches yes\n"
                        "BACKUP_TOOLS timeout ionice pg_dump\nBACKUP_PRECHECK ok\nDONE\n",
        "prepull": "".join(f"PULL rc=0 1.3 s {REGISTRY}/{r}@{digest(r, commit)} present=1\n" for r in REPO_VARS) + "DONE\n",
        "disk": "DISK_AVAIL_KB 13000000\nBACKUPS_KB 23068672 COUNT 75\nIMAGES_KB 12582912 COUNT 111\nDONE\n",
        "prune": "PRUNE removed 0\nDONE\n",
        "archive": "ARCHIVE skipped: nothing is older than the limit\nDONE\n",
        "lock": "LOCK taken rollout\nDONE\n",
        "feedback-count": "FEEDBACK_UNLISTED 2 SMOKE 2\nDONE\n",
    }


class RollRig(Rig):
    def __init__(self, tmp):
        super().__init__(tmp)
        root = tmp / "repo"
        self.root = root
        shutil.copytree(AWS / "rollout", self.repo / "rollout", dirs_exist_ok=True) if (AWS / "rollout").is_dir() else None
        (self.repo / "rollout" / "routes.py").parent.mkdir(exist_ok=True)
        (self.repo / "rollout" / "routes.py").write_text("import os, sys\nsys.exit(int(open(os.path.join(os.environ['FAKE'], 'routes-rc')).read()) if os.path.exists(os.path.join(os.environ['FAKE'], 'routes-rc')) else 0)\n")
        (self.repo / "rollout" / "tasks.py").write_text("import sys\nsys.exit(0 if len(sys.argv) == 3 else 'usage: tasks.py <input file> <commit>')\n")
        (root / "check").mkdir(exist_ok=True)
        (root / "check" / "pilot_rollout_smoke.py").write_text("import os, sys\nopen(os.path.join(os.environ['FAKE'], 'smoke-args'), 'w').write(' '.join(sys.argv[1:]))\np = os.path.join(os.environ['FAKE'], 'smoke-out')\nprint(open(p).read() if os.path.exists(p) else '')\nsys.exit(int(open(os.path.join(os.environ['FAKE'], 'smoke-rc')).read()) if os.path.exists(os.path.join(os.environ['FAKE'], 'smoke-rc')) else 0)\n")
        for kind, default in (("closed", 403), ("open", 400)):
            (root / "check" / f"pilot_signup_{kind}.py").write_text(
                "import os\nf = os.environ['FAKE']\nopen(os.path.join(f, 'signup-calls'), 'a').write('" + kind + "\\n')\n"
                "p = os.path.join(f, 'signup-status')\ns = open(p).read().strip() if os.path.exists(p) else '" + str(default) + "'\n"
                "print('uninvited registration answered', s)\n"
                "if s == '429':\n    print('PAUSED sign-up open: the day has no place left (429 signup_paused)')\n"
                "if s == '" + str(default) + "' and not os.path.exists(os.path.join(f, 'signup-unproved')):\n    print('PROVED sign-up " + kind + "')\n")
        (self.repo / "pilot-release").write_text(FROM_SHA + "\n")
        (root / ".gitignore").write_text("__pycache__/\n")
        subprocess.run(["git", "init", "-q", "-b", "main", str(root)], check=True)
        bare = tmp / "origin.git"
        subprocess.run(["git", "init", "-q", "--bare", str(bare)], check=True)
        subprocess.run(["git", "-C", str(bare), "config", "receive.autogc", "false"], check=True)
        self.git("remote", "add", "origin", str(bare))
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "release")
        self.git("push", "-q", "origin", "main")
        self.commit = self.git("rev-parse", "HEAD").strip()
        self.root = root
        self.input = tmp / "input.json"
        self.input.write_text(json.dumps({"from": FROM_SHA, "expected_changed_tasks": CHANGED,
                                          "expected_migrations": {"journal": [21], "identity": [10]},
                                          "expected_new_settings": ["FBX_OPEN_REGISTRATION"],
                                          "expected_changed_files": ["compose.pilot-identity.yaml"], "new_routes": []}))
        (self.fake / "gh.json").write_text(json.dumps(evidence(sha=self.commit)))
        (self.fake / "images").touch()
        (self.fake / "play-output").write_text(PLAY)
        (self.fake / "clock").write_text("5000000\n")
        (self.fake / "host" / "before").mkdir(parents=True, exist_ok=True)
        (self.fake / "host" / "after").mkdir(parents=True, exist_ok=True)
        for phase in ("before", "after"):
            for name, content in canned(phase, self.commit).items():
                (self.fake / "host" / phase / f"{name}.txt").write_text(content)
        proc = tmp / "proc"
        (proc / "pressure").mkdir(parents=True)
        (proc / "pressure" / "io").write_text("some avg10=0.00 avg60=1.00 avg300=0.50 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n")
        (proc / "1").mkdir()
        (proc / "1" / "comm").write_text("systemd\n")
        self.proc = proc
        self.env = {"FBX_PILOT_PROC": str(proc), "FBX_PILOT_READY_EVERY": "0", "FBX_PILOT_OUTAGE_EVERY": "0.05", "FBX_PILOT_GAP_EVERY": "0", "FBX_PILOT_WATCH_EVERY": "0",
                    "FBX_PILOT_GAP_WAIT": "5", "FBX_PILOT_WATCH_WAIT": "5", "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@invalid",
                    "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@invalid"}

    def git(self, *args):
        ident = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@invalid", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@invalid"}
        return subprocess.run(["git", "-C", str(self.root), *args], capture_output=True, text=True, check=True, env={**os.environ, **ident}).stdout

    def host(self, phase, name, change):
        p = self.fake / "host" / phase / f"{name}.txt"
        p.write_text(change(p.read_text()))

    def go(self, rollout="r", step="all", extra=()):
        (self.fake / "log").write_text("")
        env = {**os.environ, **self.env, "PATH": f"{self.bin}:{os.environ['PATH']}", "FAKE": str(self.fake), "FBX_PILOT_CONFIG": str(self.config),
               "AWS_PROFILE": "fbx-pilot"}
        r = subprocess.run(["bash", str(self.repo / "pilot-rollout.sh"), rollout, step, self.commit, str(self.input), *extra],
                           env=env, capture_output=True, text=True, timeout=300, check=False, cwd=self.root)
        return r.returncode, r.stdout, r.stderr

    def steps(self, rollout="r"):
        return [(l["step"], l["event"], l.get("exit")) for l in self.record(rollout)]

    def began(self, rollout, step):
        return any(l["step"] == step and l["event"] == "begin" for l in self.record(rollout))

    def ssh_names(self):
        return [l.split()[1] for l in self.log().splitlines() if l.startswith("hostscript ")]

    def hostscript_args(self, name):
        return [l.split(" ", 2)[2] if len(l.split(" ", 2)) > 2 else "" for l in self.log().splitlines() if l.startswith(f"hostscript {name} ")]

    def host_state(self):
        import hashlib
        h = hashlib.sha256()
        for p in sorted([*(self.fake / "host").rglob("*"), *self.fake.glob("host-*")]):
            h.update(str(p.relative_to(self.fake)).encode())
            if p.is_file():
                h.update(p.read_bytes())
        return h.hexdigest()


def swap(body, old, new):
    if old not in body:
        raise AssertionError(f"{old!r} is not in the canned text")
    return body.replace(old, new)


def advance(r, last):
    for step in ("U1", "U2", "U3", "W1", "U4", "U6", "C2", "W8"):
        rc, out, err = r.go(step=step)
        if rc != 0:
            return f"{step} exited {rc}: {(out + err)[-200:]}"
        if step == last:
            return None
    return None


def stops_at(rig, step, rc, err, out=""):
    last = [l for l in rig.record("r") if l["event"] == "end"]
    return bool(last) and last[-1]["step"] == step and last[-1]["exit"] == rc


def roll_runs_every_step_and_resumes(rig):
    problems = []
    rc, out, err = rig.go()
    done = [(s, e) for s, e, x in rig.steps() if e == "end" and x == 0]
    if rc != 75 or "F3" not in out + err or [s for s, _ in done][-1] != "U10":
        problems.append(f"the first run should pass U1 to U10 and stop at F3 as not yet due (75): {rc} {done[-3:]} {err[-300:]}")
    good = canned("after", rig.commit)["snapshots"]
    for clock, body, want in (("5000300", good, 75), ("5001000", swap(good, "restarts=0", "restarts=1"), 1), ("5001000", good, 0)):
        (rig.fake / "clock").write_text(clock + "\n")
        rig.host("after", "snapshots", lambda t: body)
        rc, out, err = rig.go()
        if rc != want or rig.began("r", "U12") != (want == 0) or ends_of(rig, "F3")[-1:] != [want]:
            problems.append(f"with the clock at {clock} the run should resume at F3, exit {want} and reach U12 only when F3 passed: {rc} {rig.steps()[-3:]} {err[-300:]}")
    order = [s for s, e, x in rig.steps() if e == "end" and x == 0]
    uniq = []
    for s in order:
        if s not in uniq:
            uniq.append(s)
    if uniq != STEPS:
        problems.append(f"the steps that ended 0, in order, were {uniq}, not {STEPS}")
    if any(order.count(s) != 1 for s in STEPS if s not in ("C1", "C2")):
        problems.append(f"a finished step ran again on resume: {order}")
    w = [l for l in rig.record("r") if l["step"] in ("W1", "W8") and l["event"] == "begin"]
    if len(w) != 2 or any(l.get("evidence") != "yes" for l in w):
        problems.append(f"W1 and W8 should each begin once with evidence yes: {w}")
    rc, out, err = rig.go()
    if rc != 0 or "SKIP" not in out:
        problems.append(f"a run after the end should skip everything and exit 0: {rc} {out[-200:]}")
    check("R.1", "all_runs_every_step_in_order_stops_where_it_fails_and_resumes", problems)


def roll_never_rolls_back(rig):
    problems = []
    rig.go()
    log = rig.log()
    journal = text(rig.config / "pilot-rollout-r.jsonl")
    if not rig.began("r", "U1"):
        problems.append("the command did not run at all, so nothing is proved")
    for bad in ("rollback", "pilot-wipe", "apply", "R1", "p1-20261126", "faucet", "/v1/orders"):
        if bad in log.replace("--no-rollback", "") or f'"step":"{bad}"' in journal:
            problems.append(f"the rollout touched {bad}")
    if "FBX_OPEN_REGISTRATION=true" in log or "invites_enforced=false" in log:
        problems.append("the rollout turned sign-up on")
    if any(" iam " in l or "route53" in l for l in log.splitlines()):
        problems.append("the rollout wrote IAM or DNS")
    check("R.2", "the_command_has_no_rollback_wipe_or_open_signup_path", problems)


def roll_preconditions(rig):
    problems = []

    def stops(name, setup, want, steps_not_run=("U2", "U3", "W1", "W8")):
        r = RollRig(rig.tmp / name)
        setup(r)
        rc, out, err = r.go()
        if rc == 0 or want not in out + err or any(r.began("r", s) for s in steps_not_run) or "backup" in r.ssh_names() or "push-images.sh" in r.log():
            problems.append(f"{name}: exit {rc}, wanted '{want}' and no later step: {(out + err)[-250:]}")

    def dirty(r):
        (r.root / "deploy" / "aws" / "pilot-release").write_text("changed\n")

    def moved(r):
        (r.root / "x").write_text("x")
        r.git("add", "-A")
        r.git("commit", "-q", "-m", "next")
        r.git("push", "-q", "origin", "main")
        r.git("checkout", "-q", "--detach", r.commit)

    def other_head(r):
        (r.root / "x").write_text("x")
        r.git("add", "-A")
        r.git("commit", "-q", "-m", "next")

    def no_evidence(r):
        (r.fake / "gh.json").write_text(json.dumps(evidence(green=False, sha=r.commit)))

    def not_live(r):
        r.host("before", "facts", lambda t: t.replace(digest("fbx-exchange", FROM_SHA), digest("fbx-exchange", "2" * 40)))

    def not_running(r):
        old = f"FACT running fbx-front-1 {REGISTRY}/fbx-front@{digest('fbx-front', FROM_SHA)} yes"
        r.host("before", "facts", lambda t: swap(t, old, old.replace(digest("fbx-front", FROM_SHA), digest("fbx-front", "2" * 40))))

    def release_differs(r):
        i = json.loads(r.input.read_text())
        i["from"] = "2" * 40
        r.input.write_text(json.dumps(i))

    def bad_input(r):
        i = json.loads(r.input.read_text())
        i["surprise"] = 1
        r.input.write_text(json.dumps(i))

    def no_input(r):
        r.input.unlink()

    def new_repo(r):
        r.host("before", "facts", lambda t: "\n".join(ln for ln in t.splitlines() if not ln.startswith("FACT image FBX_POSTGRES_IMAGE=")) + "\n")

    def new_repo_kept(r):
        new_repo(r)
        (r.fake / f"no-tag-fbx-postgres-{FROM_SHA}").touch()

    def postgres_differs(r):
        r.host("before", "facts", lambda t: t.replace(digest("fbx-postgres", FROM_SHA), digest("fbx-postgres", "2" * 40)))

    stops("dirty", dirty, "the checkout has changes")
    stops("moved", moved, "main has moved")
    stops("other-head", other_head, "HEAD is not")
    stops("no-evidence", no_evidence, "no CI evidence")
    stops("not-live", not_live, "live is not the release")
    stops("not-running", not_running, "live is not the release")
    stops("release-differs", release_differs, "pilot-release")
    stops("bad-input", bad_input, "input")
    stops("no-input", no_input, "input")
    stops("new-repo", new_repo, "is new to it, but ECR holds")
    stops("postgres-differs", postgres_differs, "live is not the release")
    r = RollRig(rig.tmp / "new-repo-kept")
    new_repo_kept(r)
    rc, out, err = r.go(step="U1")
    end = [l for l in r.record("r") if l["event"] == "end"]
    if rc != 0 or not end or end[-1].get("step") != "U1" or end[-1].get("exit") != 0 or r.began("r", "U2"):
        problems.append(f"a repository the from release never built, with no digest of its from tag in ECR, should pass U1: {rc} {end[-1:]} {(out + err)[-300:]}")
    r = RollRig(rig.tmp / "main-moved")
    (r.root / "x").write_text("x")
    r.git("add", "-A")
    r.git("commit", "-q", "-m", "next")
    r.git("push", "-q", "origin", "main")
    r.git("reset", "-q", "--hard", r.commit)
    rc, out, err = r.go()
    if rc == 0 or "main has moved" not in out + err or r.began("r", "U2"):
        problems.append(f"origin/main past the commit did not stop U1: {rc} {(out + err)[-250:]}")
    check("R.3", "preconditions_stop_the_rollout_before_it_reads_or_changes_anything", problems)


def roll_registry_failures_stop_u1(rig):
    problems = []

    def case(name, repo, marker, want_refuse, says):
        r = RollRig(rig.tmp / name)
        var = REPO_VARS[repo]
        r.host("before", "facts", lambda t: "\n".join(ln for ln in t.splitlines() if not ln.startswith(f"FACT image {var}=")) + "\n")
        marker(r)
        rc, out, err = r.go(step="U1")
        said = out + err
        if want_refuse:
            if rc == 0 or repo not in said or says not in said or r.began("r", "U2") or "push-images.sh" in r.log():
                problems.append(f"{name}: a registry answer that is not image-not-found should stop U1 naming {repo} and {says!r}: {rc} {said[-400:]}")
        elif rc != 0 or not r.began("r", "U1") or r.began("r", "U2"):
            problems.append(f"{name}: a confirmed image-not-found answer is the only absence, and the host's missing {var} should pass U1: {rc} {said[-400:]}")
        return r

    case("denied", "fbx-minio", lambda r: (r.fake / "fail-describe-images-fbx-minio").touch(), True, "AccessDenied")
    case("timeout", "fbx-minio", lambda r: (r.fake / "err-describe-images-fbx-minio").write_text("Read timeout on endpoint URL: 10.0.0.1\n"), True, "Read timeout")
    case("malformed", "fbx-minio", lambda r: (r.fake / f"no-digest-fbx-minio-{FROM_SHA}").touch(), True, "not a digest")
    case("not-found", "fbx-minio", lambda r: (r.fake / f"no-tag-fbx-minio-{FROM_SHA}").touch(), False, "")
    r = RollRig(rig.tmp / "unknown-image")
    r.host("before", "facts", lambda t: t.replace("DONE\n", f"FACT image FBX_EXTRA_IMAGE={REGISTRY}/fbx-extra@sha256:{'a' * 64}\nDONE\n"))
    rc, out, err = r.go(step="U1")
    if rc == 0 or "FBX_EXTRA_IMAGE" not in out + err or r.began("r", "U2"):
        problems.append(f"an image variable the comparison does not know should stop U1 naming it: {rc} {(out + err)[-400:]}")
    check("R.37", "a_registry_error_never_reads_as_a_new_repository_and_an_unknown_image_variable_stops_u1", problems)


def busy_box(r):
    (r.fake / "hhmm").write_text("1100\n")
    (r.proc / "77").mkdir()
    (r.proc / "77" / "comm").write_text("timeshift\n")
    (r.proc / "pressure" / "io").write_text(IO_HIGH)
    (r.fake / "docker-ps").write_text("some-other-stack-web-1\n")


def roll_a_busy_box_stops_no_rollout(rig):
    problems = []
    r = RollRig(rig.tmp / "busy-box")
    busy_box(r)
    rc, out, err = r.go()
    if rc != 75 or not r.began("r", "U10") or "DECLINED" in out + err:
        problems.append(f"load, a container, the hour and a Timeshift process on this box have nothing to do with the exchange, so the rollout should go on to F3: {rc} {(out + err)[-300:]}")
    check("R.4", "a_busy_box_stops_no_rollout", problems)


def roll_asks_terraform_once(rig):
    problems = []
    rc, out, err = rig.go()
    asks = [l for l in rig.log().splitlines() if l.startswith("pilot-tf.sh output ")]
    ssh = [l for l in rig.log().splitlines() if l.startswith("ssh ")]
    if rc != 75 or len(asks) != 1 or not asks[0].startswith("pilot-tf.sh output -json ") or len(ssh) < 20 or any(" admin@192.0.2.10 " not in l for l in ssh):
        problems.append(f"each ask runs terraform init and costs about 22 s on the owner's box, so one rollout should ask once for all outputs and every step read them from the file: {rc} {asks[:3]} {len(ssh)} ssh calls")
    r = RollRig(rig.tmp / "no-outputs")
    (r.fake / "real-lock").touch()
    (r.fake / "fail-outputs").touch()
    rc, out, err = r.go()
    if rc != 1 or r.began("r", "U1") or "FAIL U1: Terraform did not give its outputs" not in err.splitlines():
        problems.append(f"with no outputs U1 should stop before it begins and say so: {rc} {(out + err)[-300:]}")
    check("R.52", "one_rollout_asks_terraform_once_for_all_its_outputs", problems)


def roll_before_record(rig):
    problems = []
    rc, out, err = rig.go(step="U1")
    rc, out, err = rig.go(step="U2")
    d = rig.config / "pilot-rollout-r" / "before"
    want = {"record", "settings", "pgstate", "sessions", "snapshots", "facts", "chain"}
    got = {p.stem for p in d.glob("*.txt")} if d.is_dir() else set()
    if rc != 0 or not want <= got or not (rig.config / "pilot-rollout-r" / "alarms-before.txt").exists():
        problems.append(f"U2 did not write the before-record files {sorted(want)} and the alarm list: {rc} {sorted(got)} {err[-200:]}")
    if rig.ssh_names().index("record") > rig.ssh_names().index("sessions") if "sessions" in rig.ssh_names() else True:
        problems.append("record.sh should run first, before the reads that touch the page cache")
    if not (rig.config / "pilot-rollout-r").is_dir() or oct((rig.config / "pilot-rollout-r").stat().st_mode & 0o777) != "0o700":
        problems.append("the rollout's record directory is not 0700")
    r = RollRig(rig.tmp / "fail")
    r.go(step="U1")
    (r.fake / "ssh-fail-record").touch()
    rc, out, err = r.go(step="U2")
    if rc == 0 or not stops_at(r, "U2", rc, err):
        problems.append(f"an ssh failure in the before-record exited {rc}")
    (r.fake / "ssh-fail-record").unlink()
    r.host("before", "record", lambda t: t.replace("DONE\n", ""))
    rc, out, err = r.go(step="U2")
    if rc == 0:
        problems.append("a before-record that did not finish (no DONE line) was taken")
    check("R.5", "the_before_record_reads_the_host_read_only_and_fails_on_a_short_answer", problems)


def roll_backup(rig):
    problems = []
    for step in ("U1", "U2"):
        rig.go(step=step)
    rig.host("before", "disk", lambda t: "DISK_AVAIL_KB 2000000\nBACKUPS_KB 23068672 COUNT 75\nIMAGES_KB 12582912 COUNT 111\nDONE\n")
    rc, out, err = rig.go(step="U3")
    if rc == 0 or "free" not in out + err or "backup" in rig.ssh_names():
        problems.append(f"under 3 GiB free on the host U3 should refuse before the backup: {rc} {(out + err)[-200:]}")
    for said in ("backups hold 23068672 KB in 75 directories", "images hold 12582912 KB in 111 images"):
        if said not in out + err:
            problems.append(f"U3's refusal should name the two biggest users of the disk ({said!r}): {(out + err)[-300:]}")
    rig.host("before", "disk", lambda t: "DISK_AVAIL_KB 13000000\nDONE\n")
    rc, out, err = rig.go(step="U3")
    if rc != 0 or rig.hostscript_args("backup") != ["r run"]:
        problems.append(f"U3 with space should run the backup as backup.sh <id> run, the start taken from the previous backup on the host: "
                        f"{rc} {rig.hostscript_args('backup')} {err[-200:]}")
    i = json.loads(rig.input.read_text())
    i["backup_from_seq"] = 1481000
    rig.input.write_text(json.dumps(i))
    rc, out, err = rig.go(step="U3")
    if rc == 0 or "backup" in rig.ssh_names():
        problems.append(f"an input that still names backup_from_seq was taken: {rc} {(out + err)[-200:]}")
    first = RollRig(rig.tmp / "first")
    i = json.loads(first.input.read_text())
    i["first_backup"] = True
    first.input.write_text(json.dumps(i))
    for s in ("U1", "U2"):
        first.go(step=s)
    rc, out, err = first.go(step="U3")
    if rc != 0 or first.hostscript_args("backup") != ["r run first_backup"]:
        problems.append(f"with first_backup true U3 should pass it to backup.sh: {rc} {first.hostscript_args('backup')} {err[-200:]}")
    r = RollRig(rig.tmp / "no-previous")
    for s in ("U1", "U2"):
        r.go(step=s)
    r.host("before", "backup", lambda t: "BACKUP_PRECHECK FAIL no earlier backup under /var/backups and the input does not say first_backup\n")
    (r.fake / "host" / "rc-backup").write_text("1\n")
    rc, out, err = r.go()
    if rc == 0 or r.began("r", "W1") or "push-images.sh" in r.log() or "no earlier backup" not in out + err:
        problems.append(f"a backup that found no earlier one must stop U3 naming why: {rc} {(out + err)[-200:]}")
    for what, old, new in (("a dump check", "BACKUP_CHECK identity_dump ok", "BACKUP_CHECK identity_dump FAIL"),
                           ("a missing done line", "BACKUP_DONE", "BACKUP_FINISHED"),
                           ("the lease moving", "BACKUP_CHECK lease_unchanged ok", "BACKUP_CHECK lease_unchanged FAIL")):
        r = RollRig(rig.tmp / what.replace(" ", "-"))
        for s in ("U1", "U2"):
            r.go(step=s)
        r.host("before", "backup", lambda t, o=old, n=new: t.replace(o, n))
        rc, out, err = r.go()
        if rc == 0 or r.began("r", "W1") or "push-images.sh" in r.log():
            problems.append(f"{what}: U3 exited {rc} or W1 began")
    check("R.6", "the_backup_needs_space_first_and_every_one_of_its_checks", problems)


def roll_w1_retry(rig):
    problems = []
    for step in ("U1", "U2", "U3"):
        rig.go(step=step)
    for n, sig in enumerate(("failed to solve: context deadline exceeded", "failed to resolve source metadata for docker.io/library/golang:1.24.13-trixie: lease does not exist")):
        r = RollRig(rig.tmp / f"retry-{n}")
        for step in ("U1", "U2", "U3"):
            r.go(step=step)
        (r.fake / "push-fail-1").write_text(sig + "\n")
        rc, out, err = r.go()
        pushes = [l for l in r.log().splitlines() if l.startswith("push-images.sh")]
        w1 = [(l["event"], l.get("exit")) for l in r.record("r") if l["step"] == "W1"]
        retry = [l for l in r.record("r") if l["step"] == "W1" and l["event"] == "retry"]
        if len(pushes) != 2 or len(retry) != 1:
            problems.append(f"'{sig[:30]}' should be pushed twice with one retry note: {len(pushes)} pushes, {w1}, {retry}")
        if not r.began("r", "U4"):
            problems.append(f"after the retry passed the rollout should go on to U4: {rc} {(out + err)[-200:]}")
    r = RollRig(rig.tmp / "twice")
    for step in ("U1", "U2", "U3"):
        r.go(step=step)
    for n in (1, 2, 3):
        (r.fake / f"push-fail-{n}").write_text("failed to solve: context deadline exceeded\n")
    rc, out, err = r.go()
    pushes = [l for l in r.log().splitlines() if l.startswith("push-images.sh")]
    if rc == 0 or len(pushes) != 2 or r.began("r", "U4"):
        problems.append(f"a second failure with a known signature must stop, with exactly one retry: {rc} {len(pushes)} pushes")
    for n, other in enumerate(("no space left on device", "pull access denied", "unauthorized: authentication required")):
        r = RollRig(rig.tmp / f"other-{n}")
        for step in ("U1", "U2", "U3"):
            r.go(step=step)
        (r.fake / "push-fail-1").write_text(other + "\n")
        rc, out, err = r.go()
        pushes = [l for l in r.log().splitlines() if l.startswith("push-images.sh")]
        expect_retry = False
        if (len(pushes) == 2) != expect_retry or (rc == 0) != expect_retry:
            problems.append(f"'{other}': {len(pushes)} pushes, exit {rc}; only the two named signatures may retry")
    check("R.7", "w1_retries_once_for_two_named_buildkit_transients_and_stops_on_anything_else", problems)


def roll_prepull_gap_warm(rig):
    problems = []
    for step in ("U1", "U2", "U3", "W1"):
        rc, out, err = rig.go(step=step)
    rc, out, err = rig.go(step="U4")
    if rc != 0 or "prepull" not in rig.ssh_names() or rig.log().count("present") and False:
        problems.append(f"U4: {rc} {err[-200:]}")
    refs = [REGISTRY + "/" + r + "@" + digest(r, rig.commit) for r in REPO_VARS]
    log = rig.log()
    if not all(ref in log for ref in refs):
        problems.append("U4 did not pass every W1 digest to the host")
    rig.host("before", "prepull", lambda t: t.replace("present=1", "present=0", 1))
    rc, out, err = rig.go(step="U4")
    if rc == 0:
        problems.append("a digest not present after the pull was taken")
    rig.host("before", "prepull", lambda t: t.replace("present=0", "present=1"))

    r = RollRig(rig.tmp / "gap")
    bad = advance(r, "U4")
    if bad:
        problems.append(bad)
    r.host("before", "snapshots", lambda t: t.replace("NEWEST_SNAPSHOT seq 3016045", "NEWEST_SNAPSHOT seq 3000045"))
    rc, out, err = r.go(step="U6")
    log = r.log()
    if rc != 0 or "tee /var/tmp/fbx-r/warm.sh" not in log or "tee /var/tmp/fbx-r/watch.sh" not in log or "nohup setsid" not in log:
        problems.append(f"U6 should install warm.sh and watch.sh on the host and start the watcher: {rc} {err[-200:]}")
    rc, out, err = r.go(step="C2")
    if rc != 0 or r.ssh_names() != ["snapshots", "facts"] or "replays 30000 rows" not in out:
        problems.append(f"a newest snapshot 30000 rows behind the head should be named and wait for nothing: {rc} {r.ssh_names()} {(out + err)[-200:]}")
    r3 = RollRig(rig.tmp / "warm-fail")
    for step in ("U1", "U2", "U3", "W1", "U4"):
        r3.go(step=step)
    (r3.fake / "fail-watch-start").touch()
    rc, out, err = r3.go(step="U6")
    if rc == 0:
        problems.append("a watcher that did not start was taken")
    check("R.8", "prepull_checks_each_digest_the_snapshot_gap_is_named_and_the_watcher_starts", problems)


def run_to_w8(r):
    for step in ("U1", "U2", "U3", "W1", "U4", "U6", "C2"):
        rc, out, err = r.go(step=step)
        if rc != 0:
            return f"{step} exited {rc}: {(out + err)[-200:]}"
    return None


NET_IMAGE = "debian:trixie-slim@sha256:" + "a" * 64


def roll_pinned_net_is_prepulled_and_its_first_recreation_allows_an_exchange_restart(rig):
    problems = []
    manifest = rig.repo / "compose.cert.yaml"
    manifest.write_text(f"services:\n  net:\n    image: {NET_IMAGE}\n")
    rig.git("add", str(manifest))
    rig.git("commit", "-qm", "pin net")
    rig.commit = rig.git("rev-parse", "HEAD").strip()
    (rig.fake / "gh.json").write_text(json.dumps(evidence(sha=rig.commit)))
    for phase in ("before", "after"):
        for name, content in canned(phase, rig.commit).items():
            (rig.fake / "host" / phase / f"{name}.txt").write_text(content)
    rig.host("before", "prepull", lambda t: swap(t, "DONE\n", f"PULL rc=0 1.3 s {NET_IMAGE} present=1\nDONE\n"))
    for step in ("U1", "U2", "U3", "W1", "U4"):
        rc, out, err = rig.go(step=step)
        if rc:
            problems.append(f"{step} exited {rc}: {(out + err).strip().splitlines()[-1:]}")
    if not any(NET_IMAGE in args.split() for args in rig.hostscript_args("prepull")):
        problems.append("U4 did not request the pinned net base")
    rig.host("after", "facts", lambda t: swap(swap(t, "FACT exchange_config cfg-after", "FACT exchange_config cfg-before"),
                                                f"FACT running fbx-net-1 {REGISTRY}/fbx-front@{digest('fbx-front', rig.commit)} yes",
                                                f"FACT running fbx-net-1 {NET_IMAGE} yes"))
    for step in ("U6", "C2", "W8", "U7"):
        rc, out, err = rig.go(step=step)
        if rc:
            problems.append(f"{step} exited {rc}: {(out + err).strip().splitlines()[-1:]}")
    check("R.42", "the_rollout_prepulls_net_and_accepts_the_exchange_restart_when_net_changes", problems)


def roll_w8_and_compare(rig):
    problems = []
    r = RollRig(rig.tmp / "good")
    bad = run_to_w8(r)
    if bad:
        problems.append(bad)
    rc, out, err = r.go()
    if rc != 75 or not r.began("r", "U7") or not [l for l in r.record("r") if l["step"] == "U7" and l["event"] == "end" and l["exit"] == 0]:
        problems.append(f"a clean upgrade should pass W8 and U7 and stop at the first follow-up: {rc} {(out + err)[-300:]}")
    exch_now = f"FACT running fbx-exchange-1 {REGISTRY}/fbx-exchange@{{commit}} yes"
    plants = [
        ("restarts", 21, "after", "facts", "FACT exchange_restarts 0", "FACT exchange_restarts 1"),
        ("slow-start", 22, "after", "facts", "FACT serve_seconds 3.6", "FACT serve_seconds 60.0"),
        ("no-start-figure", 22, "after", "facts", "FACT serve_seconds 3.6\n", ""),
        ("watch-not-done", 22, "after", "facts", WATCHED, UNWATCHED),
        ("served-while-the-watcher-still-runs", 0, "after", "facts", "FACT watch_done 1", "FACT watch_done 0"),
        ("chain-gap", 23, "after", "chain", "gaps=0", "gaps=2"),
        ("bad-hash", 23, "after", "chain", "bad_hash=0", "bad_hash=1"),
        ("bad-prev", 23, "after", "chain", "bad_prev=0", "bad_prev=1"),
        ("head-not-count", 23, "after", "record", "J_HEAD 3041556 count 3041556", "J_HEAD 3041556 count 3041500"),
        ("head-unproven-with-a-whole-tail-passes", 0, "after", "record", "J_HEAD 3041556 count 3041556", "J_HEAD 3041556 count unproven beyond 1000000 tail 200000 of 200000"),
        ("head-unproven-before-passes", 0, "taken", "record", "J_HEAD 3030045 count 3030045", "J_HEAD 3030045 count unproven beyond 1000000 tail 200000 of 200000"),
        ("head-unproven-with-a-gap-in-the-tail", 23, "after", "record", "J_HEAD 3041556 count 3041556", "J_HEAD 3041556 count unproven beyond 1000000 tail 199999 of 200000"),
        ("head-unproved-prefix", 23, "after", "record", "J_HEAD 3041556 count 3041556", "J_HEAD 3041556 count unproved-prefix"),
        ("head-went-back", 23, "after", "record", "J_HEAD 3041556 count 3041556", "J_HEAD 3000000 count 3000000"),
        ("generation", 23, "after", "record", "J_GEN 14640d6f", "J_GEN deadbeef"),
        ("walk-breach", 23, "after", "record", "breach NULL", "breach 2712000"),
        ("identity-new-passes", 0, "after", "sessions", sessions_text(), sessions_text(ids=IDS + [NEW_ID])),
        ("identity-lost", 24, "after", "sessions", sessions_text(), sessions_text(ids=IDS[1:])),
        ("identity-list-short-of-its-count", 24, "after", "sessions", f"KRATOS_IDENTITY {IDS[0]}\n", ""),
        ("accounts-count-not-the-list", 24, "after", "record", "KEYSTORE_ACCOUNTS total 19", "KEYSTORE_ACCOUNTS total 18"),
        ("account-new-passes", 0, "after", "record", "KEYSTORE_ACCOUNTS total 19 of_non_smoke_identities 19 of_smoke_identities 0 identity_gone 0\n",
         "KEYSTORE_ACCOUNTS total 20 of_non_smoke_identities 20 of_smoke_identities 0 identity_gone 0\nKEYSTORE_ACCOUNT 00000000000000ff\n"),
        ("account-lost", 24, "after", "record", f"KEYSTORE_ACCOUNTS total 19 of_non_smoke_identities 19 of_smoke_identities 0 identity_gone 0\nKEYSTORE_ACCOUNT {ACCOUNTS[0]}\n",
         "KEYSTORE_ACCOUNTS total 18 of_non_smoke_identities 18 of_smoke_identities 0 identity_gone 0\n"),
        ("sessions-count-not-the-list", 25, "after", "sessions", "KRATOS_SESSIONS active 1", "KRATOS_SESSIONS active 0"),
        ("session-new-passes", 0, "after", "sessions", sessions_text(), sessions_text(sessions=((SESSION, FAR), ("f6" * 8, FAR)))),
        ("session-table-lost", 25, "after", "sessions", sessions_text(), sessions_text(sessions=(), total=0)),
        ("session-expired-passes", 0, "after", "sessions", sessions_text(), sessions_text(sessions=(), now=FAR + 60)),
        ("open-order-count-not-the-list", 26, "after", "record", "tester 1 tester_order_ids [36341]", "tester 1 tester_order_ids []"),
        ("open-order-lots-grew", 26, "after", "record", "tester_open_lots 20000", "tester_open_lots 30000"),
        ("signup-open", 27, "fake", "signup-status", None, "200"),
        ("signup-paused-on-an-invited-pilot", 27, "fake", "signup-status", None, "429"),
        ("listener-port", 28, "after", "facts", "FACT listeners *:8000,*:8443,127.0.0.1:8080", "FACT listeners *:8000,*:8443,*:9443,127.0.0.1:8080"),
        ("listener-on-all-addresses", 28, "after", "facts", "FACT listeners *:8000,*:8443,127.0.0.1:8080", "FACT listeners *:8000,*:8080,*:8443"),
        ("visitor-counter-down", 33, "after", "facts", "FACT visitor_counter active", "FACT visitor_counter failed"),
        ("visitor-counter-unread", 33, "after", "facts", "FACT visitor_counter active\n", ""),
        ("listener-setting", 28, "after", "facts", "FACT listen_settings none", "FACT listen_settings FBX_OPERATOR_LISTEN"),
        ("registration-open", 28, "after", "facts", "FACT open_registration false", "FACT open_registration true"),
        ("lease", 29, "after", "settings", "LEASE 13|holder-13", "LEASE 14|holder-14"),
        ("exchange-started-though-nothing-it-runs-changed", 21, "after", "facts", "FACT exchange_config cfg-after", "FACT exchange_config cfg-before"),
        ("exchange-config-unread", 21, "after", "facts", "FACT exchange_config cfg-after\n", ""),
        ("postgres-started-though-its-image-did-not-change", 21, "taken", "facts", f"fbx-postgres@{{pg_from}} yes", f"fbx-postgres@{{pg_commit}} yes"),
        ("kratos-started-though-nothing-it-runs-changed", 21, "after", "settings", "FILE_SHA compose.pilot-identity.yaml 7e57ab1e55667788", "FILE_SHA compose.pilot-identity.yaml 209668fa11223344"),
        ("images", 29, "after", "facts", "{commit}", "{from}"),
        ("running-image-old", 29, "after", "facts", exch_now, exch_now.replace("{commit}", "{from}")),
        ("running-image-not-the-ref", 29, "after", "facts", exch_now, exch_now[:-3] + "no"),
        ("migrations-missing", 30, "after", "pgstate", "REFINERY 18,19,20,21", "REFINERY 18,19,20"),
        ("migrations-extra", 30, "after", "pgstate", "REFINERY 18,19,20,21", "REFINERY 18,19,20,21,22"),
        ("identity-migrations", 30, "after", "facts", "FACT identity_migrations 1,9,10", "FACT identity_migrations 1,9"),
        ("settings-surprise", 31, "after", "settings", "HOST_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION", "HOST_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION,FBX_SURPRISE"),
        ("settings-missing", 31, "after", "settings", "HOST_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION", "HOST_ENV_NAMES FBX_B,FBX_OPEN_REGISTRATION"),
        ("phase-setting-new", 31, "after", "settings", "PHASE_ENV_NAMES FBX_PHASE_A", "PHASE_ENV_NAMES FBX_PHASE_A,FBX_PHASE_B"),
        ("exchange-setting-new", 31, "after", "settings", "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION,FBX_LISTEN", "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION,FBX_LISTEN,FBX_SURPRISE"),
        ("setting-set-twice", 31, "after", "settings", "SET FBX_HOLDER 0", "SET FBX_HOLDER 1"),
        ("account-open-max-set", 31, "after", "settings", "SET FBX_ACCOUNT_OPEN_MAX 0", "SET FBX_ACCOUNT_OPEN_MAX 1"),
        ("account-order-max-set", 31, "after", "settings", "SET FBX_ACCOUNT_ORDER_MAX 0", "SET FBX_ACCOUNT_ORDER_MAX 1"),
        ("order-window-set", 31, "after", "settings", "SET FBX_ORDER_WINDOW 0", "SET FBX_ORDER_WINDOW 1"),
        ("book-open-max-set", 31, "after", "settings", "SET FBX_BOOK_OPEN_MAX 2", "SET FBX_BOOK_OPEN_MAX 3"),
        ("book-open-max-unread", 31, "after", "settings", "SET FBX_BOOK_OPEN_MAX 2\n", ""),
        ("book-open-max-value-changed-same-count", 34, "after", "settings", "VALUE FBX_BOOK_OPEN_MAX 190 190", "VALUE FBX_BOOK_OPEN_MAX 10000 10000"),
        ("book-open-max-exchange-differs", 34, "after", "settings", "VALUE FBX_BOOK_OPEN_MAX 190 190", "VALUE FBX_BOOK_OPEN_MAX 190 10000"),
        ("book-open-max-value-unread", 34, "after", "settings", "VALUE FBX_BOOK_OPEN_MAX 190 190\n", ""),
        ("book-open-max-absent-both-sides", 34, "both", "settings", "SET FBX_BOOK_OPEN_MAX 2\nVALUE FBX_ACCOUNT_OPEN_MAX - -\nVALUE FBX_BOOK_OPEN_MAX 190 190\n",
         "SET FBX_BOOK_OPEN_MAX 0\nVALUE FBX_ACCOUNT_OPEN_MAX - -\nVALUE FBX_BOOK_OPEN_MAX - -\n"),
        ("compressed-snapshots-set", 31, "after", "settings", "SET FBX_COMPRESSED_SNAPSHOTS 0", "SET FBX_COMPRESSED_SNAPSHOTS 2"),
        ("compressed-snapshots-unread", 31, "after", "settings", "SET FBX_COMPRESSED_SNAPSHOTS 0\n", ""),
        ("compressed-snapshots-on-without-the-input", 34, "after", "settings", "VALUE FBX_COMPRESSED_SNAPSHOTS - -", "VALUE FBX_COMPRESSED_SNAPSHOTS true true"),
        ("compressed-snapshots-value-unread", 34, "after", "settings", "VALUE FBX_COMPRESSED_SNAPSHOTS - -\n", ""),
        ("caddyfile-changed", 31, "after", "settings", "FILE_SHA Caddyfile.pilot 8653e4e9a0c3d2f1", "FILE_SHA Caddyfile.pilot deadbeefa0c3d2f1"),
        ("invites-changed", 31, "after", "settings", "FILE_SHA invites 6666666666666666", "FILE_SHA invites 7777777777777777"),
        ("file-gone", 31, "after", "settings", "FILE_SHA kratos.yml 5d3c82b8634158fd\n", ""),
        ("serve-measured-for-the-old-process", 22, "after", "facts", f"FACT serve_started {STARTED_AFTER}", f"FACT serve_started {STARTED_BEFORE}"),
        ("dropin-added", 31, "after", "settings", "DROPINS none", "DROPINS override.conf"),
        ("exchange-listens-elsewhere", 33, "after", "facts", "FACT exchange_listening FBX_LISTEN 127.0.0.1:8080", "FACT exchange_listening FBX_LISTEN 0.0.0.0:8080"),
        ("no-migrations-line", 33, "after", "facts", "FACT migrations_applied 1", "FACT migrations_applied 0"),
        ("idle-transaction-timeout", 33, "after", "facts", "FACT sqlstate_25p04 0", "FACT sqlstate_25p04 2"),
        ("facts-unfinished", 1, "after", "facts", "DONE\n", ""),
    ]
    p = RollRig(rig.tmp / "plants")
    bad = run_to_w8(p)
    if bad:
        problems.append(f"plants: {bad}")
    rc, out, err = p.go(step="W8")
    if rc != 0:
        problems.append(f"plants: W8 exited {rc}: {(out + err)[-200:]}")
    fill = {"{commit}": digest("fbx-exchange", p.commit), "{from}": digest("fbx-exchange", FROM_SHA),
            "{pg_commit}": digest("fbx-postgres", p.commit), "{pg_from}": digest("fbx-postgres", FROM_SHA)}

    def filled(text):
        for k, v in fill.items():
            text = text.replace(k, v)
        return text

    for n, (name, code, phase, file, old, new) in enumerate(plants):
        taken = p.config / "pilot-rollout-r" / "before" / f"{file}.txt"
        target = p.fake / file if phase == "fake" else taken if phase == "taken" else p.fake / "host" / ("after" if phase == "both" else phase) / f"{file}.txt"
        kept = target.read_text() if target.exists() else None
        taken_kept = taken.read_text() if phase == "both" else None
        if phase == "fake":
            target.write_text(new + "\n")
        elif phase == "taken":
            target.write_text(swap(kept, filled(old), filled(new)))
        else:
            p.host("after" if phase == "both" else phase, file, lambda t, o=filled(old), w=filled(new): swap(t, o, w))
        if phase == "both":
            taken.write_text(swap(taken_kept, filled(old), filled(new)))
        (p.config / "pilot-rollout-r" / "after" / "taken").unlink(missing_ok=True)
        rc, out, err = p.go() if n == 0 else p.go(step="U7")
        ended = [l for l in p.record("r") if l["step"] == "U7" and l["event"] == "end"]
        if rc != code or not ended or ended[-1]["exit"] != code:
            problems.append(f"{name}: expected exit {code} at U7, got {rc}, {ended[-1:]}, {(out + err)[-250:]}")
        if n == 0 and (p.began("r", "U8") or "smoke" in p.log()):
            problems.append(f"{name}: a step after U7 ran after U7 stopped")
        if kept is None:
            target.unlink()
        else:
            target.write_text(kept)
        if taken_kept is not None:
            taken.write_text(taken_kept)
    (p.config / "pilot-rollout-r" / "after" / "taken").unlink(missing_ok=True)
    rc, out, err = p.go(step="U7")
    if rc != 0:
        problems.append(f"with every plant put back U7 should pass again: {rc} {(out + err)[-250:]}")
    before = p.config / "pilot-rollout-r" / "before"
    empty = [(23, "record", "J_GEN"), (23, "record", "J_HEAD"), (24, "sessions", "KRATOS_IDENTITIES"), (24, "record", "KEYSTORE_ACCOUNTS"),
             (25, "sessions", "KRATOS_SESSIONS"), (26, "record", "OPEN_GTC_ORDERS"), (26, "record", "TESTER_ACCOUNTS_WITH_OPEN_ORDERS"),
             (29, "settings", "LEASE"), (30, "pgstate", "REFINERY"), (30, "facts", "FACT identity_migrations"),
             (31, "settings", "HOST_ENV_NAMES"), (31, "settings", "PHASE_ENV_NAMES"), (31, "settings", "EXCH_ENV_NAMES"),
             (31, "settings", "SET FBX_HOLDER"), (31, "settings", "FILE_SHA invites"), (31, "settings", "DROPINS")]
    for code, file, prefix in empty:
        b, a = before / f"{file}.txt", p.fake / "host" / "after" / f"{file}.txt"
        kb, ka = b.read_text(), a.read_text()
        blank = lambda t: re.sub(rf"^{re.escape(prefix)}( .*)?$", prefix, t, flags=re.M)
        if blank(kb) == kb or blank(ka) == ka:
            problems.append(f"both-empty {prefix}: the canned {file} has no such line")
        b.write_text(blank(kb))
        a.write_text(blank(ka))
        (p.config / "pilot-rollout-r" / "after" / "taken").unlink(missing_ok=True)
        rc, out, err = p.go(step="U7")
        if rc != code:
            problems.append(f"both sides empty for {prefix} ({file}): U7 exited {rc}, not {code}: {(out + err)[-200:]}")
        b.write_text(kb)
        a.write_text(ka)
    ok = RollRig(rig.tmp / "boundary")
    run_to_w8(ok)
    ok.host("after", "facts", lambda t: t.replace("FACT serve_seconds 3.6", "FACT serve_seconds 59.9"))
    rc, out, err = ok.go()
    if rc != 75:
        problems.append(f"a start in 59.9 s is within the 60 s bound and should pass: {rc} {(out + err)[-200:]}")
    for name, play, why in (("play-unexpected", PLAY.replace("TASK [Anything unchanged] ***\nok:", "TASK [Anything unchanged] ***\nchanged:"), "an unexpected changed task"),
                            ("play-short", PLAY.replace("RUNNING HANDLER [Restart the stack] ***\nchanged:", "RUNNING HANDLER [Restart the stack] ***\nok:"), "an expected task that did not change"),
                            ("play-failed", PLAY.replace("failed=0", "failed=1"), "a failed recap"),
                            ("play-unreachable", PLAY.replace("unreachable=0", "unreachable=1"), "an unreachable recap")):
        p = RollRig(rig.tmp / name)
        run_to_w8(p)
        (p.fake / "play-output").write_text(play)
        rc, out, err = p.go(step="W8")
        rc2, out2, err2 = p.go(step="U7")
        if rc2 != 32:
            problems.append(f"{why}: U7 exited {rc2}, not 32: {(out2 + err2)[-250:]}")
    check("R.9", "every_stop_condition_after_w8_is_an_exit_code_and_stops_before_anything_else", problems)


def roll_routes(rig):
    problems = []
    r = RollRig(rig.tmp / "routes")
    run_to_w8(r)
    r.go(step="W8")
    r.go(step="U7")
    (r.fake / "routes-rc").write_text("1\n")
    rc, out, err = r.go(step="U8")
    if rc == 0:
        problems.append("a failing route check was taken")
    (r.fake / "routes-rc").write_text("0\n")
    rc, out, err = r.go(step="U8")
    if rc != 0:
        problems.append(f"a passing route check failed U8: {rc} {err[-200:]}")
    check("R.10", "a_failing_public_route_check_fails_the_step", problems)


def routes_script(rig):
    problems = []
    import http.server
    import threading

    class H(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            table = {"/": (200, "text/html; charset=utf-8", "no-cache", b'<script src="/app.js?v=%s"></script>' % hashlib_sha(b"APP").encode()),
                     "/app.js": (200, "text/javascript", "no-cache", b"APP"),
                     "/v1/markets": (200, "application/json", "no-store", b"{}"),
                     "/v1/status": (200, "application/json", "", json.dumps(bodies["/v1/status"]).encode()),
                     "/llms.txt": (200, "", "no-cache", b"x" * 100),
                     "/admin": (404, "text/plain", "no-store", b"")}
            status, ctype, cache, body = table.get(self.path.split("?")[0], (404, "text/plain", "", b""))
            self.send_response(status)
            if ctype:
                self.send_header("Content-Type", ctype)
            if cache:
                self.send_header("Cache-Control", cache)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *a):
            return

    def hashlib_sha(b):
        import hashlib
        return hashlib.sha256(b).hexdigest()

    bodies = {"/v1/status": {"state": "serving", "generation": "g"}}
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_port}"
    script = AWS / "rollout" / "routes.py"
    tmp = rig.tmp

    status_schema = {"type": "object", "required": ["generation", "state"], "properties": {"generation": {}, "state": {}}}
    (tmp / "openapi.json").write_text(json.dumps({"paths": {"/v1/status": {"get": {"responses": {"200": {"content": {"application/json": {
        "schema": {"$ref": "#/components/schemas/Status"}}}}}}}}, "components": {"schemas": {"Status": status_schema}}}))

    def run_routes(routes, new=None):
        (tmp / "routes.json").write_text(json.dumps(routes))
        (tmp / "in.json").write_text(json.dumps({"new_routes": new or []}))
        r = subprocess.run([sys.executable, "-I", str(script), base, str(tmp / "routes.json"), str(tmp / "in.json"), str(tmp / "openapi.json")],
                           capture_output=True, text=True, timeout=60)
        return r.returncode, r.stdout + r.stderr

    good = {"routes": [{"path": "/", "status": 200, "content_type": "text/html", "cache_control": "no-cache", "fingerprints": True},
                       {"path": "/v1/markets", "status": 200, "content_type": "application/json"},
                       {"path": "/admin", "status": 404}]}
    try:
        if not script.exists():
            problems.append("deploy/aws/rollout/routes.py is missing")
        else:
            rc, out = run_routes(good)
            if rc != 0:
                problems.append(f"matching routes failed: {out[-200:]}")
            for what, change in (("wrong status", {"path": "/admin", "status": 200}), ("wrong content type", {"path": "/v1/markets", "status": 200, "content_type": "text/html"}),
                                 ("wrong cache control", {"path": "/", "status": 200, "cache_control": "no-store"}),
                                 ("empty content type where one is wanted", {"path": "/llms.txt", "status": 200, "content_type": "text/plain"}),
                                 ("a route that is missing", {"path": "/docs/", "status": 200})):
                routes = {"routes": [change]}
                rc, out = run_routes(routes)
                if rc == 0 or change["path"] not in out:
                    problems.append(f"{what} was taken or not named: {rc} {out[-200:]}")
            rc, out = run_routes({"routes": []}, new=[{"path": "/docs/", "status": 200}])
            if rc == 0 or "/docs/" not in out:
                problems.append("a new route from the input file was not checked")
            rc, out = run_routes({"routes": [{"path": "/llms.txt", "status": 200}]}, new=[{"path": "/llms.txt", "status": 200, "content_type": "text/plain"}])
            if rc == 0:
                problems.append("a new route did not override the standing expectation for its path")
            index = {"routes": [{"path": "/", "status": 200, "fingerprints": True}]}
            rc, out = run_routes(index)
            if rc != 0:
                problems.append(f"fingerprinted refs that match the served bytes failed: {out[-200:]}")
            rc, out = subprocess.run([sys.executable, "-I", str(script), "http://127.0.0.1:1", str(tmp / "routes.json"), str(tmp / "in.json"),
                                      str(tmp / "openapi.json")], capture_output=True, text=True, timeout=60).returncode, ""
            if rc == 0:
                problems.append("an unreachable origin was taken")
            shaped = {"routes": [{"path": "/v1/status", "status": 200, "content_type": "application/json", "shape": True}]}
            rc, out = run_routes(shaped)
            if rc != 0:
                problems.append(f"a body with exactly the schema's keys failed the shape check: {out[-200:]}")
            for what, body in (("a required key missing", {"state": "serving"}), ("a key the schema does not have", {"state": "s", "generation": "g", "surprise": 1}),
                               ("no JSON object", ["state"])):
                bodies["/v1/status"] = body
                rc, out = run_routes(shaped)
                if rc == 0 or "/v1/status" not in out or "shape" not in out:
                    problems.append(f"{what} in /v1/status was taken by the shape check: {rc} {out[-200:]}")
            bodies["/v1/status"] = {"state": "serving", "generation": "g"}
            standing = json.loads((AWS / "rollout" / "routes.json").read_text())["routes"]
            if sorted(r["path"] for r in standing if r.get("shape")) != ["/v1/live", "/v1/markets", "/v1/status"]:
                problems.append("routes.json should check the shape of /v1/markets, /v1/status and /v1/live against the commit's openapi.json")
    finally:
        server.shutdown()
    check("R.11", "the_route_check_reads_a_tracked_file_names_each_route_that_differs_and_checks_json_shapes", problems)


def roll_smoke_and_feedback(rig):
    problems = []
    r = RollRig(rig.tmp / "smoke")
    run_to_w8(r)
    for s in ("W8", "U7", "U8"):
        r.go(step=s)
    (r.fake / "smoke-rc").write_text("1\n")
    rc, out, err = r.go()
    if rc == 0 or r.began("r", "U10") or r.began("r", "F1"):
        problems.append(f"a failed smoke should stop before the feedback step: {rc}")
    (r.fake / "smoke-rc").write_text("0\n")
    rc, out, err = r.go()
    if rc != 75 or "feedback-count" not in r.ssh_names() or "pilot-feedback.sh" in r.log() or (r.fake / "feedback-run").exists():
        problems.append(f"with only the smoke's rows unread U10 should pass and mark nothing read (marking is the owner's step): {rc} {(out + err)[-300:]}")
    f = RollRig(rig.tmp / "real-feedback")
    run_to_w8(f)
    for s in ("W8", "U7", "U8", "U9"):
        f.go(step=s)
    f.host("after", "feedback-count", lambda t: "FEEDBACK_UNLISTED 3 SMOKE 2\nDONE\n")
    rc, out, err = f.go()
    if rc != 75 or ends_of(f, "U10") != [0] or not f.began("r", "F3") or "pilot-feedback.sh" in f.log():
        problems.append(f"an unread row that is not the smoke's must not stop the run at U10: {rc} {f.steps()[-3:]} {(out + err)[-200:]}")
    if "1 unread" not in out:
        problems.append(f"U10 should name the count of unread rows that are not the smoke's (1): {(out + err)[-200:]}")
    rc, out, err = through(f, ("5001000",))
    body = text(f.config / "rollout-r.txt")
    if rc != 0 or "1 unread" not in body or (f.fake / "feedback-run").exists() or "pilot-feedback.sh" in f.log():
        problems.append(f"the run should end with the count (1) in its record file and nothing marked read: {rc} {body[-600:]} {(out + err)[-200:]}")
    for said in ("", "FEEDBACK_UNLISTED  SMOKE 2\n", "FEEDBACK_UNLISTED some SMOKE 2\n", "FEEDBACK_UNLISTED 1 SMOKE 2\n", "FEEDBACK_UNLISTED 2 SMOKE 2\n" * 2):
        r.host("after", "feedback-count", lambda t: said + "DONE\n")
        rc, out, err = r.go(step="U10")
        if rc != 1 or "gave no feedback count" not in err:
            problems.append(f"U10 took {said!r} as a count: {rc} {(out + err)[-200:]}")
    r.host("after", "feedback-count", lambda t: "FEEDBACK_UNLISTED 0 SMOKE 0\nDONE\n")
    rc, out, err = r.go(step="U10")
    if rc != 0:
        problems.append(f"with no unread row U10 should pass: {rc}")
    check("R.12", "the_smoke_stops_the_run_on_failure_u10_marks_nothing_and_strangers_rows_are_counted_in_the_record_and_stop_nothing", problems)


def next_ask(r):
    began = int(next(l for l in r.record("r") if l["step"] == "U7" and l["event"] == "begin")["t"])
    return began, (began // 3600 + 1) * 3600 + 120


def answers(r, *bodies):
    n = int(text(r.fake / "calls-snapshots"))
    for i, body in enumerate(bodies, 1):
        (r.fake / "host" / "after" / f"snapshots.{n + i}.txt").write_text(body)


def asked(r, args):
    before = len(text(r.fake / "snapshots-clock").split())
    rc, out, err = r.go(**args)
    return rc, out + err, [int(x) for x in text(r.fake / "snapshots-clock").split()][before:]


def old_snapshot(r):
    return swap(canned("after", r.commit)["snapshots"], "epoch 13", "epoch 12")


def roll_follow_up(rig):
    problems = []
    r = RollRig(rig.tmp / "follow")
    r.go()
    _, due = next_ask(r)
    (r.fake / "clock").write_text(f"{due - 60}\n")
    answers(r, old_snapshot(r))
    rc, said, taken = asked(r, {"step": "F3"})
    if rc != 75 or "not due" not in said or len(taken) != 1:
        problems.append(f"F3 before 2 minutes past the next hour should ask once and exit 75 saying not due: {rc} {taken} {said[-200:]}")
    (r.fake / "clock").write_text(f"{due}\n")
    boom = "2026 records snapshot failed: boom\n"
    long_line = "2026 records snapshot written: " + "x" * 1000000 + "\n"
    good = canned("after", r.commit)["snapshots"]
    for name, body in (("a records snapshot failed line", swap(good, "SNAPSHOT_LOG_LINES:\n", "SNAPSHOT_LOG_LINES:\n" + boom)),
                       ("a failed line followed by a long log line", swap(good, "SNAPSHOT_LOG_LINES:\n", "SNAPSHOT_LOG_LINES:\n" + boom + long_line)),
                       ("an exchange restart after W8", swap(good, "restarts=0", "restarts=1")),
                       ("a failed line before any new snapshot", swap(old_snapshot(r), "SNAPSHOT_LOG_LINES:\n", "SNAPSHOT_LOG_LINES:\n" + boom)),
                       ("a restart before any new snapshot", swap(old_snapshot(r), "restarts=0", "restarts=1"))):
        for extra in ((), ("--wait",)):
            answers(r, body)
            rc, said, taken = asked(r, {"step": "F3", "extra": extra})
            if rc != 1 or len(taken) != 1:
                problems.append(f"{name} should stop F3 {' '.join(extra)} with 1 at the first reading, with no second one: {rc} {taken} {said[-200:]}")
    (r.fake / "exchange-gone").touch()
    rc, said, taken = asked(r, {"step": "F3", "extra": ("--wait",)})
    if rc != 1 or "the exchange does not run" not in said or taken:
        problems.append(f"an exchange that does not run should stop F3 at once: {rc} {taken} {said[-200:]}")
    for name, bodies, want in (("recovers", [FAILED_LINE], 46), ("never-recovers", [], 1)):
        b = RollRig(rig.tmp / f"follow-{name}")
        b.env["FBX_PILOT_FOLLOW_EVERY"] = "300"
        b.go()
        began, _ = next_ask(b)
        snapshot_lines(b, [FAILED_LINE, WORKS_LINE] if bodies else [FAILED_LINE])
        failing = swap(old_snapshot(b), "SNAPSHOT_LOG_LINES:\n", "SNAPSHOT_LOG_LINES:\n" + FAILED_LINE)
        answers(b, failing, failing)
        rc, said, taken = asked(b, {"extra": ("--wait",)})
        if rc != want or ends_of(b, "F3")[-1:] != [want] or b.began("r", "U12") != bool(bodies) or (len(taken) != 3 if bodies else taken[-1] < began + 4200):
            problems.append(f"{name}: with --wait F3 should ask on while a failed snapshot has no newer one, close a recovery as a breach and stop at its bound: {rc} {[t - began for t in taken]} {said[-200:]}")
    w = RollRig(rig.tmp / "follow-later")
    w.env["FBX_PILOT_FOLLOW_EVERY"] = "30"
    w.go()
    answers(w, old_snapshot(w), swap(old_snapshot(w), "restarts=0", "restarts=1"))
    rc, said, taken = asked(w, {"extra": ("--wait",)})
    if rc != 1 or len(taken) != 2 or "restarted after W8" not in said or w.began("r", "U12"):
        problems.append(f"a restart while all --wait waits for the snapshot should stop it at the reading that shows it: {rc} {taken} {said[-200:]}")
    check("R.13", "a_failure_line_or_a_restart_before_it_still_stops", problems)


def roll_follow_up_without_a_new_snapshot(rig):
    problems = []
    r = RollRig(rig.tmp / "no-new")
    r.env["FBX_PILOT_FOLLOW_EVERY"] = "300"
    r.go()
    began, due = next_ask(r)
    r.host("after", "snapshots", lambda t: old_snapshot(r))
    (r.fake / "clock").write_text(f"{due}\n")
    rc, said, taken = asked(r, {"step": "F3"})
    if rc != 75 or len(taken) != 1 or "PASS F3" in said:
        problems.append(f"with no snapshot of the new process yet and time left, F3 without --wait should read once and exit 75: {rc} {taken} {said[-200:]}")
    (r.fake / "clock").write_text(f"{due - 60}\n")
    rc, said, taken = asked(r, {"extra": ("--wait",)})
    if rc != 1 or r.began("r", "U12") or "not from the new process" not in said or taken[1] < due or not began + 4200 <= taken[-1] <= began + 4230:
        problems.append(f"with no snapshot of the new process all --wait should ask until 70 minutes after U7 began, then fail F3: {rc} {[t - began for t in taken]} {said[-200:]}")
    rc, said, taken = asked(r, {"step": "F3"})
    if rc != 1 or len(taken) != 1:
        problems.append(f"after 70 minutes with no snapshot of the new process F3 should fail at once: {rc} {taken} {said[-200:]}")
    check("R.56", "no_new_snapshot_in_70_minutes_fails", problems)


def roll_late_reading(rig):
    problems = []
    r = RollRig(rig.tmp / "late")

    def late(rollout="r", *mode):
        (r.fake / "log").write_text("")
        env = {**os.environ, **r.env, "PATH": f"{r.bin}:{os.environ['PATH']}", "FAKE": str(r.fake), "FBX_PILOT_CONFIG": str(r.config), "AWS_PROFILE": "fbx-pilot"}
        p = subprocess.run(["bash", str(r.repo / "pilot-rollout.sh"), rollout, "late", *mode], env=env, capture_output=True, text=True, timeout=60, check=False, cwd=r.root)
        return p.returncode, p.stdout, p.stderr

    through(r, ("5000000", "5001000", "5003000", "5006000"))
    began = int(next(l for l in r.record("r") if l["step"] == "U7" and l["event"] == "begin")["t"])
    journal = text(r.config / "pilot-rollout-r.jsonl")
    good = canned("after", r.commit)["snapshots"]
    section = "SNAPSHOT_LOG_LINES:\n"
    for name, at, body, want, first in (
            ("early", began + 4100, good, 75, "LATE not due: "), ("healthy", began + 4200, good, 0, "LATE ok: "),
            ("no-snapshot-of-the-new-process", began + 4200, old_snapshot(r), 3, "LATE failed: "),
            ("restarted", began + 4200, swap(good, "restarts=0", "restarts=1"), 3, "LATE restarted: "),
            ("made-again", began + 4200, swap(good, STARTED_AFTER, "2026-12-08T22:30:00.000000001Z"), 3, "LATE restarted: "),
            ("failing", began + 4200, swap(good, section, section + FAILED_LINE), 3, "LATE failed: "),
            ("recovered", began + 4200, swap(good, section, section + FAILED_LINE + WORKS_LINE), 46, "LATE breach: "),
            ("recovered-a-day-later", began + 86400, swap(good, section, section + FAILED_LINE + WORKS_LINE + (FAILED_LINE + WORKS_LINE).replace("T20:", "T21:")).replace("08T21:00:00.0", "08T22:00:00.0"), 46, "LATE breach: "),
            ("recovered-with-no-later-snapshot", began + 4200, swap(good, section, section + (FAILED_LINE + WORKS_LINE).replace("T20:", "T21:")).replace("T21:12:06", "T21:20:06"), 3, "LATE failed: "),
            ("failing-for-19-minutes", began + 4200, swap(good, section, section + FAILED_LINE + WORKS_LINE + FAILED_LINE.replace("T20:", "T21:")).replace("T21:12:06", "T21:19:06"), 75, "LATE waiting: "),
            ("failing-since-the-hour-before", began + 4200, swap(good, section, section + FAILED_LINE + FAILED_LINE.replace("T20:", "T21:")), 3, "LATE failed: "),
            ("short-answer", began + 4200, swap(good, "DONE\n", ""), 1, None)):
        r.host("after", "snapshots", lambda t, body=body: body)
        (r.fake / "clock").write_text(f"{at}\n")
        rc, out, err = late()
        if rc != want or (not out.startswith(first) or len(out.splitlines()) != 1 if first else "LATE" in out) or r.ssh_names() != ([] if name == "early" else ["snapshots"]):
            problems.append(f"{name}: late should exit {want} with one line '{first}' from one reading of the host: {rc} {r.ssh_names()} {out[-200:]} {err[-200:]}")
    r.host("after", "snapshots", lambda t: old_snapshot(r))
    breaches = [l for l in r.record("r") if l["event"] == "breach"]
    if [(l["step"], l["failures"], l["last_failed_at"]) for l in breaches] != [("late", 1, FAILED_AT)] or "BREACH" not in text(r.config / "pilot-rollout-r" / "snapshots-late-verdict.txt"):
        problems.append(f"late should journal a breach of the rollout once and keep the judge's words: {breaches}")
    (r.fake / "clock").write_text(f"{began + 700}\n")
    rc, out, err = late("r", "now")
    if rc != 0 or not out.startswith("LATE ok: ") or r.ssh_names() != ["snapshots"]:
        problems.append(f"late now should read the host whatever the age, and miss no hourly snapshot that is not due yet: {rc} {r.ssh_names()} {out[-200:]} {err[-200:]}")
    r.host("after", "snapshots", lambda t: good)
    (r.fake / "clock").write_text(f"{began + 4200}\n")
    for name, want, first in (("ssh-fail-snapshots", 1, None), ("docker-down", 1, None), ("exchange-gone", 3, "LATE gone: ")):
        (r.fake / name).touch()
        rc, out, err = late()
        if rc != want or (not out.startswith(first) if first else "LATE" in out or "FAIL late: " not in err):
            problems.append(f"{name}: a host that does not answer is unread, never ok, and an exchange that does not run is gone: {rc} {out[-200:]} {err[-200:]}")
        (r.fake / name).unlink()
    rc, out, err = late("other")
    if rc != 1 or "LATE" in out or r.ssh_names() or (r.config / "pilot-rollout-other.jsonl").exists() or [l for l in text(r.config / "pilot-rollout-r.jsonl").removeprefix(journal).splitlines() if '"event":"breach"' not in l]:
        problems.append(f"a rollout this box holds no record of should not read as ok, and late journals nothing but a breach: {rc} {r.ssh_names()} {out[-200:]} {err[-200:]}")
    check("R.57", "the_late_reading_names_a_restart_or_a_failed_snapshot_after_the_rollout_closed", problems)


def roll_w1_retry_waits_for_the_box_to_calm(rig):
    problems = []
    sig = "failed to solve: context deadline exceeded\n"
    high = "some avg10=40.00 avg60=44.63 avg300=30.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n"
    low = "some avg10=0.00 avg60=3.00 avg300=5.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n"

    def planted(name, calms):
        r = RollRig(rig.tmp / name)
        r.env.update({"FBX_PILOT_IO_WAIT": "300", "FBX_PILOT_IO_EVERY": "10"})
        for step in ("U1", "U2", "U3"):
            r.go(step=step)
        (r.fake / "push-fail-1").write_text(sig)
        (r.fake / "push-then-io").write_text(high)
        if calms:
            (r.fake / "io-low").write_text(low)
        return r

    r = planted("io-calms", True)
    rc, out, err = r.go()
    pushes = [l for l in r.log().splitlines() if l.startswith("push-images.sh")]
    retry = [l for l in r.record("r") if l["step"] == "W1" and l["event"] == "retry"]
    sleeps = text(r.fake / "sleeps").split() if (r.fake / "sleeps").exists() else []
    if rc != 75 or len(pushes) != 2 or len(retry) != 1 or not r.began("r", "U4") or "10" not in sleeps:
        problems.append(f"io pressure high after the failed build and low 25 s later: W1 should wait, retry once and the rollout go on: "
                        f"exit {rc}, {len(pushes)} pushes, {len(retry)} retry notes, sleeps {sleeps[:3]}, {(out + err)[-200:]}")
    r = planted("io-stays-high", False)
    (r.tmp / "tmpdir").mkdir()
    r.env["TMPDIR"] = str(r.tmp / "tmpdir")
    rc, out, err = r.go()
    w1 = [l["event"] for l in r.record("r") if l["step"] == "W1" and l["event"] in ("retry", "retry_refused")]
    if w1 != ["retry"]:
        problems.append(f"after the bounded wait the retry should run though the box is still busy: {w1}")
    if list((r.tmp / "tmpdir").iterdir()):
        problems.append(f"a retry left a temporary file behind: {[p.name for p in (r.tmp / 'tmpdir').iterdir()]}")
    pushes = [l for l in r.log().splitlines() if l.startswith("push-images.sh")]
    waited = sum(int(n) for n in text(r.fake / "sleeps").split()) if (r.fake / "sleeps").exists() else 0
    if rc != 75 or len(pushes) != 2 or not r.began("r", "U4"):
        problems.append(f"io pressure high throughout: W1 should wait, then retry once and the rollout go on: "
                        f"exit {rc}, {len(pushes)} pushes, {(out + err)[-200:]}")
    if not 250 <= waited <= 300:
        problems.append(f"the wait before the retry should last up to the 300 s bound and not past it, not {waited} s")
    for var in ("FBX_PILOT_IO_EVERY", "FBX_PILOT_FOLLOW_EVERY"):
        for bad in ("0", "-5", "x", "1.5", ""):
            q = RollRig(rig.tmp / f"every-{var.lower()}-{bad or 'empty'}")
            q.env[var] = bad
            rc, out, err = q.go(extra=("--wait",))
            if rc != 1 or f"{var} must be a positive whole number of seconds" not in out + err or q.record("r"):
                problems.append(f"{var}={bad!r} must be refused before any step runs: exit {rc}, {len(q.record('r'))} journal lines, {(out + err)[-200:]}")
    check("R.23", "the_w1_retry_waits_a_bounded_time_for_io_pressure_to_fall_then_goes_on", problems)


def roll_all_waits_for_the_follow_up(rig):
    problems = []
    r = RollRig(rig.tmp / "wait")
    r.env["FBX_PILOT_FOLLOW_EVERY"] = "30"
    rc, out, err = r.go()
    if rc != 75:
        problems.append(f"all without --wait should stop at F3 as not due: {rc} {(out + err)[-200:]}")
    _, due = next_ask(r)
    answers(r, old_snapshot(r), old_snapshot(r))
    rc, said, taken = asked(r, {"extra": ("--wait",)})
    done = [s for s, e, x in r.steps() if e == "end" and x == 0]
    if rc != 0 or [s for s in ("F3", "U12") if s not in done] or "PASS all" not in said or r.began("r", "F1") or r.began("r", "F2"):
        problems.append(f"all --wait should wait for F3 alone and finish through U12: exit {rc}, {done[-5:]}, {said[-300:]}")
    if len(taken) != 3 or taken[0] > due - 300 or not due <= taken[1] <= due + 30 or taken[-1] > due + 60:
        problems.append(f"F3 should ask once at its start, then 2 minutes after the next hour, then every 30 s, and end at the first snapshot of the new process: {[t - due for t in taken]}")
    x = RollRig(rig.tmp / "already-in")
    x.go()
    _, due = next_ask(x)
    (x.fake / "clock").write_text(f"{due - 100}\n")
    rc, said, taken = asked(x, {"extra": ("--wait",)})
    if rc != 0 or len(taken) != 1 or taken[0] >= due or "PASS all" not in said:
        problems.append(f"a snapshot the new process wrote before F3 began should end it at its first reading: {rc} {[t - due for t in taken]} {said[-200:]}")
    s = RollRig(rig.tmp / "wait-early")
    s.env["FBX_PILOT_FOLLOW_EVERY"] = "30"
    s.go()
    (s.fake / "clock").write_text("4000000\n")
    rc, out, err = s.go(extra=("--wait",))
    if rc != 1 or "F3" in [st for st, e, x in s.steps() if e == "end" and x == 0] or not re.search(r"the clock stands \d+ s before U7 began", out + err):
        problems.append(f"a clock standing before U7's start must refuse, not wait: exit {rc}, {(out + err)[-200:]}")
    t = RollRig(rig.tmp / "args")
    for step, extra in (("all", ("--now",)), ("all", ("--wait", "x")), ("F3", ("--now",)), ("F3", ("--wait", "x")), ("U3", ("--wait",)), ("C2", ("--wait",))):
        rc, out, err = t.go(step=step, extra=extra)
        if rc != 1 or "only --wait may follow the input file" not in out + err or t.record("r"):
            problems.append(f"{step} {' '.join(extra)} must be refused before the pin line and any step: exit {rc}, "
                            f"{len(t.record('r'))} journal lines, {(out + err)[-200:]}")
    for step in ("F1", "F2", "C1", "U5", "idle"):
        rc, out, err = t.go(step=step)
        if rc != 1 or "usage: " not in out + err or t.record("r"):
            problems.append(f"{step} is no step any more: exit {rc}, {len(t.record('r'))} journal lines, {(out + err)[-200:]}")
    check("R.24", "the_follow_up_ends_at_the_first_snapshot_of_the_new_process", problems)


def host_facts_use_the_last_arming(rig):
    problems = []
    h = HostRig(rig.tmp / "rearmed")
    w = h.script("watch")
    (w.parent / "watch.log").write_text(
        "2026-12-08T21:00:00.000Z WATCH armed; unit active; exchange started=2026-12-07T22:00:00.000Z\n"
        "2026-12-08T21:10:03.000Z FIRST markets 200 (exchange running started=2026-12-08T21:10:00.000Z restarts=0)\n"
        "2026-12-08T21:12:00.000Z WATCH end; rewarms=0\n"
        "2026-12-08T22:00:00.000Z WATCH armed; unit active; exchange started=2026-12-08T21:10:00.000Z\n"
        "2026-12-08T22:00:05.000Z FIRST markets 200 (exchange running started=2026-12-08T21:10:00.000Z restarts=0)\n"
        "2026-12-08T22:10:13.500Z FIRST markets 200 (exchange running started=2026-12-08T22:10:10.000Z restarts=0)\n"
        "2026-12-08T22:12:00.000Z WATCH end; rewarms=0\n")
    rc, out, err = h.run("facts", "r")
    serve = re.search(r"^FACT serve_seconds ([0-9.]+)$", out, re.M)
    started = re.search(r"^FACT serve_started (\S+)$", out, re.M)
    if rc != 0 or not serve or serve.group(1) != "3.50" or not started or started.group(1) != "2026-12-08T22:10:10.000Z":
        problems.append(f"after an exchange A to B, the watcher armed again and B to C, facts.sh should report C's 3.50 s: {rc} "
                        f"{serve.group(0) if serve else 'no serve_seconds'} {started.group(0) if started else 'no serve_started'}")
    (w.parent / "watch.log").write_text(
        "2026-12-08T21:00:00.000Z WATCH armed; unit active; exchange started=2026-12-07T22:00:00.000Z\n"
        "2026-12-08T21:10:03.000Z FIRST markets 200 (exchange running started=2026-12-08T21:10:00.000Z restarts=0)\n"
        "2026-12-08T21:12:00.000Z WATCH end; rewarms=0\n"
        "2026-12-08T22:00:00.000Z WATCH armed; unit active; exchange started=2026-12-08T21:10:00.000Z\n"
        "2026-12-08T22:12:00.000Z WATCH end; rewarms=0\n")
    rc, out, err = h.run("facts", "r")
    if rc != 0 or "FACT serve_seconds" in out or "FACT serve_started" in out:
        problems.append(f"a FIRST line before the last arming and none after it must give no serve_seconds, so U7 stops as not measured: {rc} {out[:200]!r}")
    check("H.8", "facts_time_the_exchange_after_the_last_arming_of_the_watcher", problems)


def roll_close_and_release_pr(rig):
    problems = []
    r = RollRig(rig.tmp / "close")
    for clock in ("5000000", "5001000"):
        (r.fake / "clock").write_text(clock + "\n")
        rc, out, err = r.go()
    if rc != 0:
        problems.append(f"the run did not finish: {rc} {(out + err)[-300:]}")
    record = r.config / "rollout-r.txt"
    body = text(record)
    if not record.exists() or oct(record.stat().st_mode & 0o777) != "0o600" or r.commit not in body or "U7" not in body \
            or digest("fbx-exchange", r.commit) not in body or "BACKUP_DONE" not in body:
        problems.append("the rollout record file is missing, not 0600, or lacks the commit, the digests, the backup line or the comparison")
    if re.search(r"[\w.]+@[\w-]+\.\w+", body.replace("@sha256", "")):
        problems.append("the rollout record holds an address")
    gh = [l for l in r.log().splitlines() if l.startswith("gh pr create")]
    if len(gh) != 1 or "--draft" not in gh[0] or "merge" in " ".join(l for l in r.log().splitlines() if l.startswith("gh ")):
        problems.append(f"U12 should open one draft PR by gh and never merge: {gh}")
    if "pull/777" not in out + text(r.config / "pilot-rollout-r.jsonl") and "#777" not in out + err:
        problems.append("U12 did not print the PR number")
    heads = subprocess.run(["git", "-C", str(r.tmp / "origin.git"), "show", "pilot-release-r:deploy/aws/pilot-release"], capture_output=True, text=True)
    if heads.returncode != 0 or heads.stdout.strip() != r.commit:
        problems.append(f"the pilot-release branch on origin should hold the rolled commit: {heads.stdout.strip()} {heads.stderr[-100:]}")
    main_file = subprocess.run(["git", "-C", str(r.tmp / "origin.git"), "show", "main:deploy/aws/pilot-release"], capture_output=True, text=True).stdout.strip()
    if main_file != FROM_SHA:
        problems.append("U12 changed main itself")
    status = r.git("status", "--porcelain").strip()
    if status or r.git("rev-parse", "HEAD").strip() != r.commit:
        problems.append(f"the rollout checkout was edited: {status}")
    r.go()
    if len([l for l in r.log().splitlines() if l.startswith("gh pr")]) != 0:
        problems.append("a re-run opened a second PR")
    check("R.14", "the_last_step_writes_the_record_and_opens_one_draft_pilot_release_pr_and_never_merges", problems)


def through(r, clocks=("5000000",)):
    rc, out, err = 0, "", ""
    for clock in clocks:
        (r.fake / "clock").write_text(clock + "\n")
        rc, out, err = r.go()
    return rc, out, err


def roll_pins_commit_and_input(rig):
    problems = []
    r = RollRig(rig.tmp / "pin")
    rc, out, err = r.go()
    if rc != 75:
        problems.append(f"the first run should stop at F3 as not due: {rc} {(out + err)[-200:]}")
    pins = [l for l in r.record("r") if l["event"] == "pinned"]
    import hashlib
    sha = hashlib.sha256(r.input.read_bytes()).hexdigest()
    if not r.record("r") or r.record("r")[0].get("event") != "pinned" or len(pins) != 1 or pins[0].get("commit") != r.commit \
            or pins[0].get("input_sha256") != sha:
        problems.append(f"the journal's first record should pin the commit and the input's sha256: {r.record('r')[:1]}")
    first = r.commit
    begins = len([l for l in r.record("r") if l["event"] == "begin"])
    (r.root / "y").write_text("y")
    r.git("add", "-A")
    r.git("commit", "-q", "-m", "newer")
    r.git("push", "-q", "origin", "main")
    newer = r.git("rev-parse", "HEAD").strip()
    (r.fake / "gh.json").write_text(json.dumps(evidence(sha=newer)))
    r.commit = newer
    for step in ("all", "W8", "U7", "W1"):
        rc, out, err = r.go(step=step)
        if rc != 42 or first not in out + err or newer not in out + err:
            problems.append(f"{step} with a newer commit than the journal pinned should exit 42 naming both: {rc} {(out + err)[-300:]}")
    if len([l for l in r.record("r") if l["event"] == "begin"]) != begins or "pilot-play.sh" in r.log() or "push-images.sh" in r.log():
        problems.append("a step began, or the play or a push ran, for a commit the journal did not pin")
    r.commit = first
    r.git("checkout", "-q", "--detach", first)
    i = json.loads(r.input.read_text())
    i["new_routes"] = [{"path": "/x", "status": 200}]
    r.input.write_text(json.dumps(i))
    other = hashlib.sha256(r.input.read_bytes()).hexdigest()
    rc, out, err = r.go()
    if rc != 42 or sha not in out + err or other not in out + err:
        problems.append(f"another input under the same rollout id should exit 42 naming both sha256s: {rc} {(out + err)[-300:]}")
    if len([l for l in r.record("r") if l["event"] == "begin"]) != begins:
        problems.append("a step began for an input the journal did not pin")
    check("R.16", "the_journal_pins_the_commit_and_input_and_refuses_another_with_42", problems)


def roll_u10_tidies_the_host_after_the_smoke_and_never_fails_for_it(rig):
    problems = []
    f = RollRig(rig.tmp / "tidy")
    run_to_w8(f)
    for s in ("W8", "U7", "U8", "U9"):
        f.go(step=s)
    rc, out, err = f.go(step="U10")
    previous = [f"{REGISTRY}/{r}@{digest(r, FROM_SHA)}" for r in REPO_VARS]
    got = f.hostscript_args("prune")
    if rc != 0 or len(got) != 1 or sorted(got[0].split()) != sorted(previous):
        problems.append(f"after the smoke U10 should prune with the five images the release replaced as the ones to keep: {rc} {got} {(out + err)[-200:]}")
    bound = re.search(r"^pub const HOST_BACKUP_ARCHIVE_BOUND: Duration = ms\(([0-9_]+)\);$", (ROOT / "crates" / "fbx-budget" / "src" / "lib.rs").read_text(), re.M)
    want = f"r 2 10 3 6 15728640 {int(bound.group(1).replace('_', '')) // 1000}" if bound else "no bound in fbx-budget"
    if f.hostscript_args("archive") != [want]:
        problems.append(f"U10 should archive with the rollout id, 2 days, the newest 10 kept, 3 or 6 directories, the 15 GB switch and the budget's seconds: {f.hostscript_args('archive')} wanted {want}")
    order = f.ssh_names()
    if "prune" in order and "archive" in order and order.index("prune") > order.index("archive"):
        problems.append(f"images are pruned before backups are archived: {order}")
    for name in ("prune", "archive"):
        g = RollRig(rig.tmp / f"tidy-fail-{name}")
        run_to_w8(g)
        for s in ("W8", "U7", "U8", "U9"):
            g.go(step=s)
        (g.fake / f"ssh-fail-{name}").touch()
        rc, out, err = g.go(step="U10")
        if rc != 0 or "WARN" not in out + err or ends_of(g, "U10") != [0]:
            problems.append(f"a host that cannot {name} must only warn, U10 still passes: {rc} {(out + err)[-300:]}")
    n = RollRig(rig.tmp / "tidy-early")
    run_to_w8(n)
    n.go(step="U10")
    if "prune" in n.ssh_names() or "archive" in n.ssh_names():
        problems.append("nothing is pruned or archived before the smoke passed")
    check("R.62", "u10_prunes_images_and_archives_old_backups_only_after_the_smoke_and_never_fails_for_it", problems)


def roll_backup_fresh_at_c2(rig):
    problems = []
    r = RollRig(rig.tmp / "age")
    bad = advance(r, "U6")
    if bad:
        check("R.17", "c2_refuses_a_stale_before_record_or_backup_with_43", [bad])
        return
    t = int([l for l in r.record("r") if l["step"] == "U2" and l["event"] == "begin"][-1]["t"])
    (r.fake / "clock").write_text(f"{t + 7200 + 60}\n")
    rc, out, err = r.go(step="C2")
    if rc != 43 or "before-record" not in out + err or "7200" not in out + err:
        problems.append(f"a before-record more than 7200 s old at C2 should stop with 43 naming the bound: {rc} {(out + err)[-300:]}")
    (r.fake / "clock").write_text(f"{t + 60}\n")
    rc, out, err = r.go(step="C2")
    if rc != 0:
        problems.append(f"a fresh before-record and backup should pass C2: {rc} {(out + err)[-300:]}")
    s = RollRig(rig.tmp / "rows")
    bad = advance(s, "U6")
    if bad:
        problems.append(bad)
    s.host("before", "snapshots", lambda x: x.replace("HEAD 3030045", "HEAD 3090100").replace("NEWEST_SNAPSHOT seq 3016045", "NEWEST_SNAPSHOT seq 3090000"))
    rc, out, err = s.go()
    if rc != 43 or s.began("r", "W8") or "pilot-play.sh" in s.log() or "60055" not in out + err or "60000" not in out + err:
        problems.append(f"a journal head 60055 rows past the backup's last row should stop all at C2 with 43 before W8: {rc} {(out + err)[-300:]}")
    check("R.17", "c2_refuses_a_stale_before_record_or_backup_with_43", problems)


def roll_waits_are_bounded(rig):
    problems = []
    r = RollRig(rig.tmp / "ssh")
    r.go()
    bare = [l for l in r.log().splitlines() if l.startswith("ssh ") and not all(o in l for o in ("-o ConnectTimeout=", "-o ServerAliveInterval=", "-o ServerAliveCountMax="))]
    if bare or not [l for l in r.log().splitlines() if l.startswith("ssh ")]:
        problems.append(f"every ssh to the host should carry ConnectTimeout, ServerAliveInterval and ServerAliveCountMax: {bare[:2]}")
    for name, step, setup in (("c2-stale", "all", lambda x: (x.fake / "clock").write_text("5100000\n")),
                              ("c2-alone", "C2", lambda x: (x.fake / "clock").write_text("5100000\n")),
                              ("w8-fails", "W8", lambda x: (x.fake / "fail-play").touch())):
        x = RollRig(rig.tmp / name)
        bad = advance(x, "U6")
        if bad:
            problems.append(f"{name}: {bad}")
            continue
        if not (x.fake / "host-watcher").exists():
            problems.append(f"{name}: U6 did not arm the watcher on the fake host")
        if step == "W8":
            x.go(step="C2")
        setup(x)
        rc, out, err = x.go(step=step)
        if rc == 0 or (x.fake / "host-watcher").exists() or "watch.sh stop" not in x.log():
            problems.append(f"{name}: after {step} stopped ({rc}) the watcher should be stopped on the host: "
                            f"watcher left {(x.fake / 'host-watcher').exists()} {(out + err)[-200:]}")
    check("R.18", "ssh_calls_are_bounded_and_a_refusal_after_u6_stops_the_watcher", problems)


def roll_close_recounts_and_reruns(rig):
    problems = []
    for name, at_u12, want in (("lost", IDS, 24), ("new", IDS + [NEW_ID, "f7" * 8], 0)):
        r = RollRig(rig.tmp / f"recount-{name}")
        r.host("after", "sessions", lambda t: sessions_text(ids=IDS + [NEW_ID]))
        through(r)
        (r.fake / "clock").write_text("5006000\n")
        rc, out, err = r.go(step="F3")
        if rc != 0 or not [l for l in r.record("r") if l["step"] == "U7" and l["event"] == "end" and l["exit"] == 0]:
            problems.append(f"{name}: an identity made between U2 and U7 should pass U7, then F3: {rc} {(out + err)[-200:]}")
        r.host("after", "sessions", lambda t, ids=at_u12: sessions_text(ids=ids))
        rc, out, err = r.go()
        if want == 24 and (rc != 24 or (r.config / "rollout-r.txt").exists() or "gh pr" in r.log() or "1 identities" not in out + err):
            problems.append(f"an identity in U7's after-record and gone at U12 should stop U12 with 24, naming 1 lost, before the record and PR: {rc} {(out + err)[-300:]}")
        if want == 0 and (rc != 0 or "1 new" not in out + err):
            problems.append(f"an identity new since U7's after-record should pass U12 and print 1 new: {rc} {(out + err)[-300:]}")
    c = RollRig(rig.tmp / "partial")
    through(c)
    (c.fake / "clock").write_text("5006000\n")
    (c.fake / "fail-pr-create").touch()
    rc, out, err = c.go()
    if rc == 0:
        problems.append("U12 passed while the pull request could not be opened")
    (c.fake / "fail-pr-create").unlink()
    rc, out, err = c.go(step="U12")
    creates = [l for l in c.log().splitlines() if l.startswith("gh pr create")]
    heads = subprocess.run(["git", "-C", str(c.tmp / "origin.git"), "show", "pilot-release-r:deploy/aws/pilot-release"], capture_output=True, text=True)
    trees = c.git("worktree", "list", "--porcelain").count("worktree ")
    if rc != 0 or len(creates) != 1 or heads.stdout.strip() != c.commit or trees != 1:
        problems.append(f"U12 rerun after a push without a PR should finish with one PR, the branch on origin and no worktree left: "
                        f"{rc} {creates} {heads.stdout.strip()} worktrees {trees} {(out + err)[-300:]}")
    rc, out, err = c.go(step="U12")
    if rc != 0 or [l for l in c.log().splitlines() if l.startswith("gh pr create")]:
        problems.append(f"a third U12 should find the open PR and open none: {rc} {(out + err)[-200:]}")
    check("R.19", "u12_finds_every_identity_of_u7s_after_record_and_reruns_after_a_partial_push", problems)


def roll_release_recorded_by_github_deployments(rig):
    problems = []
    r = RollRig(rig.tmp / "deployed-release")
    (r.repo / "pilot-release").write_text("3" * 40 + "\n")
    r.git("add", "-A")
    r.git("commit", "-q", "-m", "the pointer file goes stale")
    r.git("push", "-q", "origin", "main")
    r.commit = r.git("rev-parse", "HEAD").strip()
    (r.fake / "gh.json").write_text(json.dumps(evidence(sha=r.commit)))
    for phase in ("before", "after"):
        for name, content in canned(phase, r.commit).items():
            (r.fake / "host" / phase / f"{name}.txt").write_text(content)
    r.env["FBX_PILOT_RELEASE"] = FROM_SHA
    rc, out, err = r.go(extra=("--wait",))
    ends = [l for l in r.record("r") if l["step"] == "U12" and l["event"] == "end"]
    if "SKIP F3: " not in out or r.began("r", "F3") or r.ssh_names()[-1:] != ["lock"] or "not read yet" not in text(r.config / "rollout-r.txt"):
        problems.append(f"with FBX_PILOT_RELEASE set, the release should close in one run without F3's hour and its record should say the follow-up is still to come: {r.ssh_names()[-4:]} {out[-300:]}")
    if rc != 0 or not ends or ends[-1]["exit"] != 0 or "PASS all" not in out:
        problems.append(f"with FBX_PILOT_RELEASE naming the input's from, all should pass U1 although deploy/aws/pilot-release names another commit, and end through U12: {rc} {ends[-1:]} {(out + err)[-300:]}")
    if [l for l in r.log().splitlines() if l.startswith("gh pr")]:
        problems.append("with FBX_PILOT_RELEASE set, U12 asked gh about a pull request")
    branch = subprocess.run(["git", "-C", str(r.tmp / "origin.git"), "rev-parse", "--verify", "--quiet", "refs/heads/pilot-release-r"], capture_output=True, text=True)
    if branch.returncode == 0:
        problems.append("with FBX_PILOT_RELEASE set, U12 pushed a pilot-release branch")
    if not (r.config / "rollout-r.txt").exists() or "GitHub deployment" not in out + err:
        problems.append(f"with FBX_PILOT_RELEASE set, U12 should still write its record and say the caller records the release: {(out + err)[-300:]}")
    events = [(s, e) for s, e, x in r.steps()]
    if events.count(("U2", "end")) != 1 or not events.index(("U2", "end")) < events.index(("U6", "begin")) or "PASS U2: " not in out:
        problems.append(f"in an automatic release the slow before-record should be there before the watcher is armed: {events}")
    f = RollRig(rig.tmp / "deployed-release-no-record")
    f.env["FBX_PILOT_RELEASE"] = FROM_SHA
    (f.fake / "real-lock").touch()
    (f.fake / "ssh-fail-record").touch()
    rc, out, err = f.go()
    if rc == 0 or not f.began("r", "W1") or f.began("r", "U6") or f.began("r", "W8") or held_by(f) is not None or not err.splitlines()[-1].startswith("DECLINED U2: "):
        problems.append(f"an automatic release whose before-record failed should run it beside the backup and the images, and decline at U2 before anything changes: {rc} {held_by(f)} {(out + err)[-300:]}")
    for name, value, want in (("other", "2" * 40, "not the input's from"), ("short", "abc123", "not a full 40-hex commit")):
        x = RollRig(rig.tmp / f"deployed-release-{name}")
        x.env["FBX_PILOT_RELEASE"] = value
        rc, out, err = x.go()
        if rc == 0 or want not in out + err or "FBX_PILOT_RELEASE" not in out + err or x.began("r", "U2"):
            problems.append(f"{name}: FBX_PILOT_RELEASE={value} should stop U1 before U2 with '{want}': {rc} {(out + err)[-250:]}")
    lost = RollRig(rig.tmp / "deployed-release-lost")
    lost.env["FBX_PILOT_RELEASE"] = FROM_SHA
    lost.host("after", "sessions", lambda t: sessions_text(ids=IDS + [NEW_ID]))
    for step in STEPS[:-2]:
        lost.go(step=step)
    lost.host("after", "sessions", lambda t: sessions_text(ids=IDS))
    rc, out, err = lost.go()
    if rc != 24 or (lost.config / "rollout-r.txt").exists() or "1 identities" not in out + err:
        problems.append(f"with FBX_PILOT_RELEASE set, an identity gone since U7 should still stop U12 with 24 before its record: {rc} {(out + err)[-300:]}")
    check("R.51", "a_release_recorded_as_a_github_deployment_replaces_the_pointer_file_at_u1_and_the_pull_request_at_u12", problems)


def script_number(name):
    found = re.search(rf"^{name}=([0-9]+)$", SCRIPT.read_text(), re.M)
    return int(found.group(1)) if found else None


def roll_page_state_reads_the_host_page_and_writes_nothing(rig):
    problems = []

    def state(name, args, setup=lambda r: None):
        r = RollRig(rig.tmp / f"page-state-{name}")
        setup(r)
        env = {**os.environ, **r.env, "PATH": f"{r.bin}:{os.environ['PATH']}", "FAKE": str(r.fake), "FBX_PILOT_CONFIG": str(r.config), "AWS_PROFILE": "fbx-pilot"}
        p = subprocess.run(["bash", str(r.repo / "pilot-rollout.sh"), "r", "page-state", *args], env=env, capture_output=True, text=True, timeout=120, check=False, cwd=r.root)
        wrote = (r.config / "pilot-rollout-r.jsonl").exists() or [n for n in r.ssh_names() if n != "facts"]
        return p.returncode, p.stdout + p.stderr, wrote

    page = "3" * 40
    live = lambda r: r.host("before", "facts", lambda t: t.replace("\nDONE\n", f"\nFACT page_image {REGISTRY}/fbx-front@{digest('fbx-front', page)}\nFACT page_commit {page}\nDONE\n"))
    broken = lambda r: r.host("before", "facts", lambda t: t.replace("\nDONE\n", f"\nFACT page_image {REGISTRY}/fbx-front@{digest('fbx-front', page)}\nFACT page_commit \nDONE\n"))
    for name, args, setup, want_rc, want in (("none", [], lambda r: None, 0, "PAGE none"), ("live", [], live, 0, f"PAGE live {page}"),
                                             ("no-commit", [], broken, 1, "page commit"), ("args", [page], lambda r: None, 1, "page-state takes")):
        rc, out, wrote = state(name, args, setup)
        if rc != want_rc or want not in out or wrote or (want_rc == 0 and out.strip().splitlines()[:1] != [want]):
            problems.append(f"{name}: page-state should exit {want_rc} saying '{want}', read only facts and write no record: {rc} {wrote} {out[-300:]}")
    check("R.55", "page_state_reads_the_hosts_page_release_read_only", problems)


def roll_runs_compares_the_host_with_a_release_and_writes_nothing(rig):
    problems = []

    def runs(name, args, setup=lambda r: None):
        r = RollRig(rig.tmp / f"runs-{name}")
        setup(r)
        env = {**os.environ, **r.env, "PATH": f"{r.bin}:{os.environ['PATH']}", "FAKE": str(r.fake), "FBX_PILOT_CONFIG": str(r.config), "AWS_PROFILE": "fbx-pilot"}
        p = subprocess.run(["bash", str(r.repo / "pilot-rollout.sh"), "r", "runs", *args], env=env, capture_output=True, text=True, timeout=120, check=False, cwd=r.root)
        wrote = (r.config / "pilot-rollout-r.jsonl").exists() or "push-images.sh" in r.log() or [n for n in r.ssh_names() if n != "facts"]
        return p.returncode, p.stdout + p.stderr, wrote

    rc, out, wrote = runs("same", [FROM_SHA])
    if rc != 0 or not out.startswith("RUNS ") or wrote:
        problems.append(f"a host that runs the release's images should answer RUNS, exit 0, read only facts and write no record: {rc} {wrote} {out[-300:]}")
    rc, out, wrote = runs("other", ["2" * 40])
    if rc != 3 or not out.startswith("DIFFERS live is not the release") or wrote:
        problems.append(f"a host that runs another release should answer DIFFERS, exit 3, and write nothing: {rc} {wrote} {out[-300:]}")
    rc, out, wrote = runs("front", [FROM_SHA], lambda r: r.host("before", "facts", lambda t: t.replace(digest("fbx-front", FROM_SHA), digest("fbx-front", "2" * 40))))
    if rc != 3 or "DIFFERS" not in out or wrote:
        problems.append(f"a host whose front runs another image should answer DIFFERS: {rc} {out[-300:]}")
    for name, args in (("none", []), ("short", ["abc"]), ("two", [FROM_SHA, FROM_SHA])):
        rc, out, wrote = runs(f"args-{name}", args)
        if rc in (0, 3) or wrote:
            problems.append(f"runs with {args} should be refused before reading the host: {rc} {out[-200:]}")
    check("R.54", "runs_compares_the_host_with_a_release_read_only", problems)


def roll_u1_takes_a_commit_on_main_in_automatic_mode(rig):
    problems = []
    for auto in (True, False):
        r = RollRig(rig.tmp / f"on-main-{auto}")
        if auto:
            r.env["FBX_PILOT_RELEASE"] = FROM_SHA
        (r.root / "x").write_text("x")
        r.git("add", "-A")
        r.git("commit", "-q", "-m", "a later merge")
        r.git("push", "-q", "origin", "main")
        r.git("checkout", "-q", "--detach", r.commit)
        rc, out, err = r.go(step="U1")
        if auto and (rc != 0 or "main has moved" in out + err):
            problems.append(f"with FBX_PILOT_RELEASE set, a commit on main that is no longer its head should pass U1: {rc} {(out + err)[-300:]}")
        if not auto and (rc == 0 or "main has moved" not in out + err):
            problems.append(f"by hand, a commit that is no longer main's head should still stop U1: {rc} {(out + err)[-300:]}")
    o = RollRig(rig.tmp / "off-main")
    o.env["FBX_PILOT_RELEASE"] = FROM_SHA
    (o.root / "y").write_text("y")
    o.git("add", "-A")
    o.git("commit", "-q", "-m", "never pushed")
    o.commit = o.git("rev-parse", "HEAD").strip()
    rc, out, err = o.go(step="U1")
    if rc == 0 or "not on main" not in out + err or o.began("r", "U2"):
        problems.append(f"with FBX_PILOT_RELEASE set, a commit main never held should stop U1: {rc} {(out + err)[-300:]}")
    check("R.53", "u1_in_automatic_mode_takes_a_commit_on_main_and_by_hand_needs_mains_head", problems)


def roll_outage_measured(rig):
    problems = []
    r = RollRig(rig.tmp / "outage")
    bad = run_to_w8(r)
    if bad:
        problems.append(bad)
    (r.fake / "live-answers").write_text("200\n000\n000\n502\n200\n")
    (r.fake / "play-waits-live").touch()
    rc, out, err = r.go(step="W8")
    f = r.config / "pilot-rollout-r" / "w8-outage.txt"
    body = text(f)
    m = re.search(r"^OUTAGE /v1/live downtime ([0-9.]+) s in (\d+) gaps?, span ([0-9.]+) s from \S+ to \S+$", body, re.M)
    if rc != 0 or not m or float(m.group(1)) <= 0 or m.group(2) != "1" or float(m.group(3)) < float(m.group(1)) or "live=000" not in body or "live=502" not in body:
        problems.append(f"W8 should poll /v1/live from this box through the play and record the outage as downtime, gaps and span: {rc} {body[-300:]} {(out + err)[-200:]}")
    measured = r.tmp / "pilot-rollout-evidence-outage.txt"
    measured.write_text("2026-12-29T13:57:24.653Z live=200\n2026-12-29T14:00:02.683Z live=000\n2026-12-29T14:00:04.193Z live=200\n"
                        "2026-12-29T14:03:37.722Z live=000\n2026-12-29T14:03:48.589Z live=200\n2026-12-29T14:03:52.296Z live=000\n2026-12-29T14:03:58.522Z live=200\n")
    said = subprocess.run(["python3", "-I", str(AWS / "rollout" / "outage.py"), str(measured)], capture_output=True, text=True)
    want = "OUTAGE /v1/live downtime 18.60 s in 3 gaps, span 235.84 s from 2026-12-29T14:00:02.683Z to 2026-12-29T14:03:58.522Z"
    if said.returncode != 0 or said.stdout.strip() != want:
        problems.append(f"the three gaps of release auto-20261229-133747 (1.51 s, 10.87 s, 6.23 s of 235.84 s) should read as downtime 18.60 s in 3 gaps: {said.returncode} {said.stdout!r} {said.stderr[-200:]}")
    measured.write_text("2026-12-29T14:00:00.000Z live=200\n2026-12-29T14:00:02.000Z live=000\n")
    said = subprocess.run(["python3", "-I", str(AWS / "rollout" / "outage.py"), str(measured)], capture_output=True, text=True)
    if said.returncode != 0 or said.stdout.strip() != "OUTAGE /v1/live not back by the end of W8 from 2026-12-29T14:00:02.000Z":
        problems.append(f"an outage with no answer by the end of W8 should say so: {said.stdout!r}")
    measured.write_text("2026-12-29T14:00:00.000Z live=200\n")
    said = subprocess.run(["python3", "-I", str(AWS / "rollout" / "outage.py"), str(measured)], capture_output=True, text=True)
    if said.returncode != 0 or said.stdout.strip() != "OUTAGE /v1/live none seen from this box":
        problems.append(f"a W8 with no gap should say none was seen: {said.stdout!r}")
    (r.fake / "play-waits-live").unlink()
    rc, out, err = through(r)
    (r.fake / "clock").write_text("5006000\n")
    rc, out, err = r.go()
    if rc != 0 or "OUTAGE /v1/live downtime" not in text(r.config / "rollout-r.txt"):
        problems.append(f"the record file should carry the outage W8 measured: {rc} {(out + err)[-200:]}")
    check("R.20", "w8_measures_the_outage_of_v1_live_and_the_record_keeps_it", problems)


def roll_probe(rig):
    problems = []
    r = RollRig(rig.tmp / "probe")
    (r.fake / "host" / "before" / "facts.txt").write_text(host_facts(rig.tmp / "probe-facts", FROM_SHA, after=False))
    want = {"facts", "chain", "disk", "feedback-count", "settings", "snapshots", "sessions", "pgstate", "record", "backup"}
    before = r.host_state()

    def probe():
        (r.fake / "log").write_text("")
        env = {**os.environ, **r.env, "PATH": f"{r.bin}:{os.environ['PATH']}", "FAKE": str(r.fake), "FBX_PILOT_CONFIG": str(r.config), "AWS_PROFILE": "fbx-pilot"}
        x = subprocess.run(["bash", str(r.repo / "pilot-rollout.sh"), "r", "probe"], env=env, capture_output=True, text=True, timeout=300, cwd=r.root)
        return x.returncode, x.stdout, x.stderr

    rc, out, err = probe()
    ran = set(r.ssh_names())
    if rc != 0 or not want <= ran or any(f"PROBE {n} PASS" not in out for n in want):
        problems.append(f"probe should run every read-only host script and print PASS for each: {rc} ran {sorted(ran)} {(out + err)[-400:]}")
    if [a for a in r.hostscript_args("backup") if a.split()[1:2] != ["check"]]:
        problems.append(f"probe ran the backup in another mode than check: {r.hostscript_args('backup')}")
    log = r.log()
    if r.host_state() != before or any(w in log for w in ("tee ", "mkdir", "nohup", "pilot-feedback", "pilot-wipe", "watch.sh", "warm.sh", "pilot-play", "push-images")):
        problems.append("probe changed the fake host or sent a command that writes")
    if any(l["event"] in ("begin", "end", "pinned") for l in r.record("r")):
        problems.append(f"probe wrote a journal step: {r.record('r')}")
    for name, file, change, says in (("empty fact", "facts", lambda t: swap(t, "FACT identity_migrations 1,9,10", "FACT identity_migrations "), "identity_migrations"),
                                     ("no DONE", "sessions", lambda t: swap(t, "DONE\n", ""), "DONE"),
                                     ("empty line", "settings", lambda t: swap(t, "HOST_ENV_NAMES FBX_A,FBX_B", "HOST_ENV_NAMES"), "HOST_ENV_NAMES")):
        kept = (r.fake / "host" / "before" / f"{file}.txt").read_text()
        r.host("before", file, change)
        rc, out, err = probe()
        if rc == 0 or f"PROBE {file} FAIL" not in out + err or says not in out + err or "PROBE disk PASS" not in out:
            problems.append(f"{name} in {file}.sh should fail the probe naming the script and the fact, and the probe go on: {rc} {(out + err)[-300:]}")
        (r.fake / "host" / "before" / f"{file}.txt").write_text(kept)
    (r.fake / "ssh-fail-pgstate").touch()
    rc, out, err = probe()
    (r.fake / "ssh-fail-pgstate").unlink()
    if rc == 0 or "chain" in r.ssh_names() or "PROBE chain FAIL" not in out + err:
        problems.append(f"with pgstate failing the probe must not run chain.sh (it would hash the whole journal) and must count it failed: {rc} {r.ssh_names()} {(out + err)[-300:]}")
    for state, change in (("closed", None), ("open", ("FACT open_registration false", "FACT open_registration true")),
                          ("closed", ("FACT open_registration false", "FACT open_registration unset"))):
        kept = (r.fake / "host" / "before" / "facts.txt").read_text()
        if change:
            r.host("before", "facts", lambda t, c=change: swap(t, *c))
        rc, out, err = probe()
        (r.fake / "host" / "before" / "facts.txt").write_text(kept)
        if rc != 0 or f"PROBE sign-up {state}" not in out or f"PROBE sign-up {'open' if state == 'closed' else 'closed'}" in out:
            problems.append(f"probe should report the host's sign-up as {state} ({change}): {rc} {out[-300:]}")
    check("P.1", "probe_runs_every_read_only_host_script_changes_nothing_and_fails_on_an_empty_fact", problems)


def roll_host_script_arguments(rig):
    problems = []
    full = RollRig(rig.tmp / "args-log")
    logs = []
    for clock in ("5000000", "5001000", "5003000", "5006000"):
        (full.fake / "clock").write_text(clock + "\n")
        rc, out, err = full.go()
        logs.append(full.log())
    if rc != 0:
        problems.append(f"the rollout did not finish: {rc} {(out + err)[-200:]}")
    lines = [l for log in logs for l in log.splitlines() if l.startswith("hostscript ")]
    for line in lines:
        parts = line.split(" ", 2)
        name, args = parts[1], (parts[2] if len(parts) > 2 else "").split()
        want = {"facts": [["r"]], "chain": None, "backup": [["r", "run"]], "prepull": None, "prune": None, "archive": [["r", "2", "10", "3", "6", "15728640", "1200"]], "lock": [["take", "rollout-r"], ["drop", "rollout-r"]]}.get(name, [[]])
        if name == "chain":
            ok = len(args) == 1 and args[0].isdigit()
        elif name == "prepull":
            ok = len(args) == len(REPO_VARS) and all("@sha256:" in a for a in args)
        elif name == "prune":
            ok = len(args) == len(REPO_VARS) and all("@sha256:" in a for a in args)
        else:
            ok = args in want
        if not ok:
            problems.append(f"{name}.sh got the arguments {args}: the host script's first argument must be its own first input, not its name")
    if not lines:
        problems.append("no host script ran")
    for mode in ("take", "drop"):
        if f"hostscript lock {mode} rollout-r" not in lines:
            problems.append(f"the rollout should {mode} the host lock under its own id (lock.sh {mode} rollout-r), so a page release cannot run while it is open: {sorted(set(lines))[:8]}")
    check("R.21", "each_host_script_gets_its_own_arguments_first", problems)


FAKE_DOCKER_HOST = r"""#!/usr/bin/env python3
import json, os, subprocess, sys
root = os.environ["FAKE_HOST"]
st = json.load(open(os.path.join(root, "state.json")))
a = sys.argv[1:]
with open(os.path.join(root, "docker.log"), "a") as log:
    log.write(" ".join(a) + "\n")
if st.get("fail"):
    sys.exit("Cannot connect to the Docker daemon")
phase = None
if "restart" in st and a[:1] == ["inspect"] and a[3:4] == ["fbx-exchange-1"]:
    r = st["restart"]
    def bump(name):
        path = os.path.join(root, name)
        n = int(open(path).read()) + 1 if os.path.exists(path) else 1
        open(path, "w").write(str(n))
        return n
    units = int(open(os.path.join(root, "unit-calls")).read()) if os.path.exists(os.path.join(root, "unit-calls")) else 0
    if units <= r["active_calls"]:
        phase = "old"
    else:
        k = bump("exchange-calls-after-leave")
        phase = "old" if k <= r["old_calls"] else "absent" if k <= r["old_calls"] + r["gone_calls"] else "new"
        if phase == "new":
            bump("new-calls")
    open(os.path.join(root, "last-phase"), "w").write(phase)
if a[0] == "inspect" and a[1] != "-f":
    out = []
    for name in a[1:]:
        c = st["containers"][name]
        cfg = c.get("inspect", {})
        out.append({"Name": "/" + name, "Id": c.get("cid", name), "Image": c.get("id", ""),
                    "Config": {"Image": c.get("ref", ""), "Labels": c.get("labels", {}), "Env": c.get("env", []), "Entrypoint": cfg.get("entrypoint"),
                               "Cmd": cfg.get("command"), "User": cfg.get("user", "")},
                    "HostConfig": {"NetworkMode": cfg.get("network_mode", "fbx_default"), "ReadonlyRootfs": cfg.get("read_only", False), "Tmpfs": cfg.get("tmpfs")},
                    "Mounts": cfg.get("mounts", [])})
    print(json.dumps(out))
    sys.exit(0)
if a[0] == "inspect":
    fmt, name = a[2], a[3]
    c = st["containers"].get(name)
    if name == "fbx-exchange-1" and phase == "absent":
        sys.exit(f"Error: No such object: {name}")
    if name == "fbx-exchange-1" and phase == "new":
        c = {**c, "started": st["restart"]["new_started"]}
    if c is None:
        sys.exit(f"Error: No such object: {name}")
    out = fmt
    for label, value in c.get("labels", {}).items():
        out = out.replace('{{ index .Config.Labels "%s" }}' % label, value)
    for token, value in (("{{.Name}}", "/" + name), ("{{.Id}}", c.get("cid", name)),
                         ("{{range .Config.Env}}{{println .}}{{end}}", "".join(e + "\n" for e in c.get("env", []))),
                         ("{{.RestartCount}}", str(c.get("restarts", 0))), ("{{.State.StartedAt}}", c.get("started", "2026-12-08T22:42:27.294Z")),
                         ("{{.Config.Image}}", c.get("ref", "")), ("{{.Image}}", c.get("id", "")), ("{{.State.Pid}}", str(c.get("pid", 0))),
                         ("{{.State.Health.Status}}", "healthy"), ("{{.State.Status}}", "running")):
        out = out.replace(token, value)
    print(out)
elif a[:2] == ["image", "inspect"] and a[2] != "-f":
    print(json.dumps([{"Id": ref, "Config": st.get("image_cfg", {}).get(ref, {})} for ref in a[2:]]))
elif a[:2] == ["image", "inspect"]:
    ref = a[-1]
    if ref not in st["images"]:
        sys.exit(f"Error: No such image: {ref}")
    print(st.get("revisions", {}).get(ref, "") if "Labels" in a[3] else st["images"][ref])
elif a[0] == "pull":
    st["images"][a[-1]] = "sha256:pulled"
    json.dump(st, open(os.path.join(root, "state.json"), "w"))
elif a[0] == "compose":
    env = {}
    for i, w in enumerate(a[:-1]):
        if w == "--env-file":
            env.update(dict(l.split("=", 1) for l in open(a[i + 1]).read().splitlines() if "=" in l))
    front = env.get("FBX_PAGE_IMAGE") or env["FBX_FRONT_IMAGE"]
    if "--format" in a:
        model = json.loads(json.dumps(st["model"]))
        for name, image in (("front", front), ("exchange", env["FBX_EXCHANGE_IMAGE"])):
            model[name]["image"] = image
        model["net"].setdefault("image", env["FBX_FRONT_IMAGE"])
        print(json.dumps({"services": model}))
    elif a[-5:] == ["up", "-d", "--no-deps", "--no-build", "front"]:
        fails = st.pop("up_fails", None)
        if fails != "before":
            c = st["containers"]["fbx-front-1"]
            c.update({"ref": front, "id": st["images"][front], "cid": "front-made-again-" + front[-6:]})
        json.dump(st, open(os.path.join(root, "state.json"), "w"))
        if fails:
            sys.exit("Error response from daemon: planted failure")
    else:
        sys.exit(f"fake docker: unexpected compose {a}")
elif a[0] == "logs":
    sys.stdout.write(st["logs"].get(a[-1], ""))
elif a[0] == "ps":
    print("\n".join(st["containers"]))
elif a[0] == "exec":
    rest = a[1:]
    env = {**os.environ, "PATH": os.environ["FAKE_PG"] + ":" + os.environ["PATH"]}
    while rest and rest[0].startswith("-"):
        if rest[0] == "-e":
            key, _, value = rest[1].partition("=")
            env[key] = value
        rest = rest[2:] if rest[0] in ("-u", "-e") else rest[1:]
    name, cmd = rest[0], rest[1:]
    if name == "fbx-exchange-1" and cmd[:1] == ["cat"]:
        sys.stdout.write(st["tcp"])
        sys.exit(0)
    sys.exit(subprocess.run(cmd, env=env).returncode)
else:
    sys.exit(f"fake docker: unexpected {a}")
"""
FAKE_PSQL = r"""#!/usr/bin/env python3
import hashlib, json, os, re, sys
st = json.load(open(os.path.join(os.environ["FAKE_HOST"], "state.json")))
a = sys.argv[1:]
db = a[a.index("-d") + 1]
sql = a[a.index("-c") + 1] if "-c" in a else sys.stdin.read()
if "\\setenv FBX_ROLLOUT_BACKEND" in sql:
    assert "renice -n 19" in sql and "ionice -c 3" in sql and "\\if :SHELL_ERROR" in sql
    assert "-c statement_timeout=3000" in os.environ["PGOPTIONS"] and "-c lock_timeout=250" in os.environ["PGOPTIONS"]
    sql = sql.split("\\endif\n", 1)[1].strip()
if "BACKUP_COPY FAIL" in sql:
    assert "BEGIN READ ONLY;" in sql and "renice -n 19" in sql and "ionice -c 3" in sql
    sql = next(line.rstrip(";") for line in sql.splitlines() if line.startswith("COPY ("))
if "BEGIN" in sql:
    if "tx" not in st:
        sys.exit("fake psql: this fake answers single statements only")
    for stmt in [x.strip() for x in sql.split(";") if x.strip()]:
        if stmt.startswith("BEGIN"):
            print("BEGIN")
        elif stmt == "COMMIT":
            print("COMMIT")
        else:
            for key, out in st["tx"].items():
                if key in stmt:
                    if out == "FAIL":
                        sys.exit("ERROR:  planted failure")
                    print(out)
                    break
    sys.exit(0)
j = st["journal"]
TEST_GEN = "7e57" * 8
TEST_LAUNCH = json.dumps({"account": None, "body": {"rails": [{"minimum": "10000", "rail": "BTC/bitcoin-testnet4", "token": None}]}, "fmt": 2, "gen": TEST_GEN,
                          "kind": "launch", "prev": "0" * 64, "seq": 1, "time": "2026-11-26T00:00:00.000000Z"}, separators=(",", ":"), sort_keys=True)
h = lambda n: hashlib.sha256(f"row{n}".encode()).hexdigest()
def seq(pattern):
    return int(re.search(pattern, sql).group(1))
if db == "identity" and "refinery_schema_history" in sql:
    print("1,9,10")
elif db != "journal":
    sys.exit(f"fake psql: unexpected database {db}")
elif sql.startswith("COPY ("):
    for statement in sql.splitlines():
        window = re.search(r"seq > (\d+) AND seq <= (\d+)", statement)
        start, end = map(int, window.groups()) if window else (seq(r"seq > (\d+)"), j["head"])
        for n in range(max(start + 1, j["min"]), min(end, j["head"]) + 1):
            if not j.get("skip") or not j["skip"][0] <= n <= j["skip"][1]:
                print(f"{n}\t\\\\x0a\t{{\"prev\":\"{h(n - 1)}\"}}\t\\\\x{h(n)}\t13")
elif "'J_HEAD '" in sql and "'J_GEN '" in sql:
    default = {"'J_HEAD '": f"J_HEAD {j['head']} count {j['head']}", "'J_GEN '": f"J_GEN {TEST_GEN}"}
    for key in ("'J_HEAD '", "'J_GEN '", "'SEG '", "'WALK through '", "'REFINERY '"):
        print(st.get("tx", {}).get(key, default.get(key, "")))
elif "'SNAPSHOTS_LAST_3 '" in sql:
    for key in ("'HEAD '", "'NEWEST_SNAPSHOT", "'SNAPSHOTS_LAST_3"):
        print(st["tx"][key])
elif "'SNAPSHOT_SEQ '" in sql:
    sys.exit("ERROR: planted failure")
elif sql.startswith("SELECT line FROM journal\nWHERE seq > "):
    print(st.get("tx", {}).get("SELECT line FROM journal", ""))
elif sql.startswith("SELECT encode(generation, 'hex') || chr(9) || line"):
    for gen, line in j.get("rows", [[TEST_GEN, TEST_LAUNCH]]):
        try:
            kind = json.loads(line).get("kind")
        except (ValueError, AttributeError):
            kind = None
        if kind in ("launch", "format_upgrade", "region_loss_recovery"):
            print(f"{gen}\t{line}")
elif sql.rstrip(";") == "SELECT encode(generation, 'hex') FROM journal ORDER BY seq DESC LIMIT 1":
    rows = j.get("rows", [[TEST_GEN, TEST_LAUNCH]])
    if rows:
        print(rows[-1][0])
elif "'not_paid'" in sql and "kind BETWEEN 'attempt_resolved'" in sql:
    gens = set(re.findall(r"[0-9a-f]{32}", sql))
    found = [json.loads(line) for gen, line in j.get("rows", [[TEST_GEN, TEST_LAUNCH]]) if gen in gens]
    print(sum(1 for r in found if r["kind"] == "attempt_resolved" and r["body"].get("outcome") == "not_paid"))
elif "max(seq) FROM journal" in sql or "SELECT coalesce((SELECT seq FROM journal ORDER BY seq DESC LIMIT 1)" in sql:
    print(j["head"])
elif "min(seq) FROM journal" in sql or "SELECT coalesce((SELECT seq FROM journal ORDER BY seq LIMIT 1)" in sql:
    print(j["min"])
elif "encode(hash, 'hex') FROM journal WHERE seq" in sql:
    n = seq(r"seq = (\d+)")
    print(h(n) if j["min"] <= n <= j["head"] else "")
elif "->>'prev' FROM journal WHERE seq" in sql:
    print(h(seq(r"seq = (\d+)") - 1))
elif "FROM lease" in sql:
    print("13|holder-13|2026-12-09" if "expires_at" in sql else "13|holder-13")
elif "pg_get_functiondef" in sql:
    print("CREATE OR REPLACE FUNCTION public.fbx_append()\n AS $$ x $$")
elif "pg_stat_user_tables" in sql:
    print("212 seq_tup_read 0")
elif "->'body'->>'format' FROM journal WHERE kind BETWEEN 'snapshot'" in sql:
    print(j.get("newest_format", "4"))
else:
    sys.exit(f"fake psql: unexpected SQL {sql[:80]}")
"""
FAKE_PG_DUMP = r"""#!/usr/bin/env python3
import json, os, sys, time
st = json.load(open(os.path.join(os.environ["FAKE_HOST"], "state.json")))
if st.get("dump_hang"):
    time.sleep(60)
sys.stdout.write("PGDMP fake dump\n")
"""
FAKE_PG_RESTORE = r"""#!/usr/bin/env python3
import sys
sys.stdin.read()
print("1; 1259 16390 TABLE DATA public account x")
"""
FAKE_REPLAY_DOCKER = r"""#!/usr/bin/env python3
import json, os, re, sys
root = os.environ["FAKE_HOST"]
path = os.path.join(root, "state.json")
st = json.load(open(path))
a = sys.argv[1:]
with open(os.path.join(root, "docker.log"), "a") as log:
    log.write(" ".join(a) + "\n")
def save():
    with open(path + ".part", "w") as f:
        json.dump(st, f)
    os.replace(path + ".part", path)
def note(**entry):
    with open(os.path.join(root, "replay.log"), "a") as log:
        log.write(json.dumps(entry) + "\n")
def can_connect(role, db, password=None, tcp=False):
    d = st["dbs"].get(db)
    if d is None or role not in st["roles"]:
        return False
    if tcp and role != "postgres" and (password is None or password != st["passwords"].get(role)):
        return False
    return role == "postgres" or d["public"] or role in d["grants"]
def options(rest):
    flags, env = {}, {}
    while rest and rest[0].startswith("-"):
        flag = rest.pop(0)
        if flag in ("--rm", "--read-only", "-i"):
            flags[flag] = True
        elif flag == "-e":
            k, eq, v = rest.pop(0).partition("=")
            env[k] = v if eq else os.environ.get(k)
            flags.setdefault("-e", []).append((k, bool(eq)))
        else:
            flags[flag] = rest.pop(0)
    return flags, env
USAGE = ("fbx-exchange: usage: fbx-exchange restore check [--generation <32 hex>] | fbx-exchange restore catch-up [--generation <32 hex>] | "
         "fbx-exchange restore verify | fbx-exchange restore audit | fbx-exchange restore suspend-keys | fbx-exchange restore mark")
pgc = st.get("pgc", "fbx-postgres-1")
if st.get("fail"):
    sys.exit("Cannot connect to the Docker daemon")
if a[:2] == ["image", "inspect"]:
    sys.exit(0 if a[-1] in st["replay_images"] else "Error: No such image: " + a[-1])
if a[:2] == ["rm", "-f"]:
    st["containers"].pop(a[2], None)
    save()
    sys.exit(0)
if a[:3] == ["ps", "-aq", "--filter"]:
    name = re.fullmatch(r"name=\^(.*)\$", a[3]).group(1)
    print("c0ffee" if name in st["containers"] else "")
    sys.exit(0)
if a[:3] == ["inspect", "-f", "{{.State.OOMKilled}}"]:
    c = st["containers"].get(a[3])
    if c is None:
        sys.exit("Error: No such object: " + a[3])
    print("true" if c.get("oom") else "false")
    sys.exit(0)
if a[0] == "run":
    rest = a[1:]
    flags, env = options(rest)
    image, args = rest[0], rest[1:]
    url = env.get("FBX_JOURNAL_URL") or ""
    m = re.fullmatch(r"postgres://([a-z0-9_]+):([0-9a-f]+)@127\.0\.0\.1:5432/([a-z0-9_]+)", url)
    note(run=True, image=image, args=args, flags={k: v for k, v in flags.items() if k != "-e"}, env_named=flags.get("-e", []),
         role=m.group(1) if m else None, db=m.group(3) if m else None)
    if flags.get("--pull") != "never" or flags.get("--network") != f"container:{pgc}" or "--rm" in flags:
        sys.exit("fake docker: a replay run must not be --rm and needs --pull never and the postgres container's network")
    if not flags.get("--memory") or flags.get("--memory-swap") != flags.get("--memory") or not flags.get("--cpus") or not flags.get("--pids-limit"):
        sys.exit("fake docker: a replay run without --memory, an equal --memory-swap, --cpus and --pids-limit")
    behaviour = st["replay_images"].get(image)
    if behaviour is None:
        sys.exit("Unable to find image locally")
    name = flags.get("--name", "")
    st["containers"][name] = {}
    save()
    if behaviour == "hang":
        sys.exit(124)
    if behaviour == "oom":
        st["containers"][name]["oom"] = True
        save()
        sys.exit(137)
    if args != ["restore", "replay"] or behaviour == "old":
        print(USAGE, file=sys.stderr)
        sys.exit(2)
    if not m:
        print("fbx-exchange: FBX_JOURNAL_URL is required", file=sys.stderr)
        sys.exit(2)
    role, password, db = m.groups()
    if not can_connect(role, db, password, tcp=True):
        print(f'fbx-exchange: FBX_JOURNAL_URL: db error: FATAL: password authentication failed for user "{role}"', file=sys.stderr)
        sys.exit(2)
    rows = st["dbs"][db]["rows"]
    if behaviour == "ok":
        print(f"REPLAY ok records={len(rows)} generations=1")
        sys.exit(0)
    if behaviour == "miscount":
        print(f"REPLAY ok records={len(rows) + 1} generations=1")
        sys.exit(0)
    print("fbx-exchange: the full replay refused the journal: at 6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071:1: rule version 2", file=sys.stderr)
    sys.exit(2)
if a[0] != "exec":
    sys.exit(f"fake docker: unexpected {a}")
rest = a[1:]
flags, env = options(rest)
container, cmd = rest[0], rest[1:]
if container != pgc:
    sys.exit("Error: No such container: " + container)
read_only = "-c default_transaction_read_only=on" in env.get("PGOPTIONS", "")
bounded = False
while cmd and cmd[0] in ("timeout", "nice", "ionice"):
    bounded = True
    cmd = cmd[4:] if cmd[0] == "timeout" else cmd[3:]
tool = cmd[0]
if tool == "sh":
    missing = st.get("missing_tool")
    sys.exit(1 if missing and f"command -v {missing}" in cmd[2] else 0)
if tool == "df":
    print("Filesystem 1024-blocks Used Available Capacity Mounted on")
    print(f"/dev/nvme0n1p1 9999999 1 {st['free_kb']} 1% {cmd[-1]}")
    sys.exit(0)
def opt(name):
    return cmd[cmd.index(name) + 1] if name in cmd else None
db = opt("-d")
if tool == "pg_dump":
    schema_only = "--exclude-table-data=journal" in cmd
    note(db=db, tool=tool, read_only=read_only, bounded=bounded, write=False, schema_only=schema_only)
    rows = [] if schema_only else list(st["dbs"][db]["rows"])
    sys.stdout.write("".join(f"ROW {n}\n" for n in rows))
    sys.exit(0)
if tool == "pg_restore":
    body = sys.stdin.read()
    note(db=db, tool=tool, read_only=read_only, bounded=bounded, write=True, flags=[c for c in cmd if c.startswith("--")],
         pgoptions=env.get("PGOPTIONS"))
    if db not in st["dbs"] or read_only:
        sys.exit(f"pg_restore: error: cannot restore into {db}")
    st = json.load(open(path))
    st["dbs"][db]["rows"] = [int(l.split()[1]) for l in body.splitlines() if l.startswith("ROW ")]
    save()
    sys.exit(0)
if tool != "psql":
    sys.exit(f"fake docker: unexpected tool {cmd}")
role = opt("-U") or "postgres"
tcp = opt("-h") is not None
if (opt("-c") or "").startswith("COPY public.journal"):
    if db == "journal" or read_only:
        sys.exit("the replay tried to load rows into the live or read-only database")
    st["dbs"][db]["rows"] = [int(row.split("\t", 1)[0]) for row in sys.stdin]
    note(db=db, tool=tool, role=role, read_only=read_only, write=True, sql=opt("-c"), bounded=bounded)
    save()
    sys.exit(0)
source = "" if "-c" in cmd else sys.stdin.read()
if "\\setenv FBX_ROLLOUT_BACKEND" in source:
    assert all(f"-c {option}" in env["PGOPTIONS"] for option in ("statement_timeout=3000", "lock_timeout=250"))
    assert "renice -n 19" in source and "ionice -c 3" in source and bounded and read_only
    source = source.split("\\endif\n", 1)[1]
script = [opt("-c")] if "-c" in cmd else [s for s in source.splitlines() if s.strip()]
variables = {}
statements = []
for line in script:
    if mv := re.fullmatch(r"\\set (\w+) (\S+)", line):
        variables[mv.group(1)] = mv.group(2)
    else:
        statements.append(line.rstrip(";"))
if not can_connect(role, db, env.get("PGPASSWORD"), tcp=tcp):
    note(db=db, tool=tool, role=role, read_only=read_only, write=False, sql=" ; ".join(statements), refused=True)
    sys.exit(f'psql: error: connection to server failed: FATAL:  password authentication failed for user "{role}"' if tcp and role != "postgres"
             else f'psql: error: FATAL:  permission denied for database "{db}"')
for sql in statements:
    write = bool(re.match(r"(CREATE|DROP|GRANT|REVOKE|INSERT|UPDATE|DELETE|ALTER)\b", sql))
    note(db=db, tool=tool, role=role, read_only=read_only, write=write, sql=sql, stdin="-c" not in cmd)
    if write and read_only:
        sys.exit("ERROR:  cannot execute in a read-only transaction")
    rows = st["dbs"][db]["rows"]
    def out(v):
        print(v)
    if m := re.fullmatch(r"SELECT count\(\*\) FROM pg_database WHERE datname = '(\w+)'", sql):
        out(1 if m.group(1) in st["dbs"] else 0)
    elif m := re.fullmatch(r"SELECT count\(\*\) FROM pg_roles WHERE rolname = '(\w+)'", sql):
        out(1 if m.group(1) in st["roles"] else 0)
    elif sql == "SELECT pg_database_size('journal')":
        out(st["size"])
    elif sql == "SELECT coalesce(sum(size), 0) FROM pg_ls_waldir()":
        out(st["wal"])
    elif sql in ("SELECT coalesce(max(seq), 0) FROM journal", "SELECT coalesce((SELECT seq FROM journal ORDER BY seq DESC LIMIT 1), 0)"):
        out(max(rows, default=0))
    elif sql == "SELECT coalesce((SELECT seq FROM journal ORDER BY seq LIMIT 1), 0)":
        out(min(rows, default=0))
    elif m := re.fullmatch(r"COPY \(SELECT seq, generation, line, hash, epoch FROM journal WHERE seq > (\d+) AND seq <= (\d+) ORDER BY seq\) TO STDOUT", sql):
        low, high = map(int, m.groups())
        for i, n in enumerate(rows):
            if low < n <= high and not (st.get("short") == "tail" and i == len(rows) - 1 or st.get("short") == "gap" and i == 5):
                out(f"{n}\tcopy")
    elif sql == "SELECT count(*) || ' ' || coalesce(min(seq), 0) || ' ' || coalesce(max(seq), 0) FROM journal":
        out(f"{len(rows)} {min(rows, default=0)} {max(rows, default=0)}")
    elif m := re.fullmatch(r"SELECT count\(\*\) \|\| ' ' \|\| coalesce\(min\(seq\), 0\) FROM journal WHERE seq <= (\d+)", sql):
        kept = [n for n in rows if n <= int(m.group(1))]
        out(f"{len(kept)} {min(kept, default=0)}")
    elif m := re.fullmatch(r"CREATE DATABASE (\w+)", sql):
        st["dbs"][m.group(1)] = {"rows": [], "public": True, "grants": [], "readers": []}
    elif m := re.fullmatch(r"REVOKE ALL ON DATABASE (\w+) FROM PUBLIC", sql):
        st["dbs"][m.group(1)]["public"] = False
    elif m := re.fullmatch(r"CREATE ROLE (\w+) LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS CONNECTION LIMIT 2 PASSWORD :'pw'", sql):
        if not re.fullmatch(r"[0-9a-f]{48}", variables.get("pw", "")):
            sys.exit("fake psql: the role's password is not 48 hex digits set by \\set pw")
        st["roles"].append(m.group(1))
        st["passwords"][m.group(1)] = variables["pw"]
    elif m := re.fullmatch(r"ALTER ROLE (\w+) SET (work_mem|statement_timeout) = '[0-9]+(MB|s)'", sql):
        st.setdefault("role_settings", {}).setdefault(m.group(1), []).append(m.group(2))
    elif m := re.fullmatch(r"GRANT CONNECT ON DATABASE (\w+) TO (\w+)", sql):
        st["dbs"][m.group(1)]["grants"].append(m.group(2))
    elif sql == "REVOKE EXECUTE ON ALL FUNCTIONS IN SCHEMA public FROM PUBLIC":
        pass
    elif m := re.fullmatch(r"GRANT SELECT ON ALL TABLES IN SCHEMA public TO (\w+)", sql):
        st["dbs"][db]["readers"].append(m.group(1))
    elif m := re.fullmatch(r"SELECT has_database_privilege\('(\w+)', '(\w+)', 'CONNECT'\)", sql):
        d = st["dbs"].get(m.group(2))
        out("t" if d and (d["public"] or m.group(1) in d["grants"]) else "f")
    elif m := re.fullmatch(r"DROP DATABASE IF EXISTS (\w+) WITH \(FORCE\)", sql):
        if st.get("drop_fails"):
            sys.exit("ERROR:  planted drop failure")
        st["dbs"].pop(m.group(1), None)
    elif m := re.fullmatch(r"DROP ROLE IF EXISTS (\w+)", sql):
        if m.group(1) in st["roles"]:
            st["roles"].remove(m.group(1))
        st["passwords"].pop(m.group(1), None)
        for d in st["dbs"].values():
            d["grants"] = [g for g in d["grants"] if g != m.group(1)]
    elif sql == "SELECT 1":
        out(1)
    elif sql == "SELECT current_user || ' ' || current_database()":
        out(f"{role} {db}")
    else:
        sys.exit(f"fake psql: unexpected SQL {sql}")
    save()
sys.exit(0)
"""
TCP = ("  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
       "   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000 64999 0 1 1\n"
       "   1: 0B00007F:A1B2 00000000:0000 0A 00000000:00000000 00:00000000 00000000 0 0 2 1\n"
       "   2: 00000000:1F40 00000000:0000 0A 00000000:00000000 00:00000000 00000000 65532 0 3 1\n"
       "   3: 0100007F:1F90 0100007F:C000 01 00000000:00000000 00:00000000 00000000 64999 0 4 1\n"
       "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
       "   0: 00000000000000000000000000000000:20FB 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000 65532 0 5 1\n")


FAKE_UNIT = r"""#!/usr/bin/env python3
import json, os, sys
root = os.environ["FAKE_HOST"]
st = json.load(open(os.path.join(root, "state.json")))
if "EnvironmentFiles" in sys.argv:
    print(st.get("envfiles", ""))
    sys.exit(0)
if "ActiveState" in sys.argv:
    print(st.get("visitor_counter", "active"))
    sys.exit(0)
r = st.get("restart")
if not r:
    print("active")
    sys.exit(0)
path = os.path.join(root, "unit-calls")
n = int(open(path).read()) + 1 if os.path.exists(path) else 1
open(path, "w").write(str(n))
up = n <= r["active_calls"] or n > r["active_calls"] + r["down_calls"]
print("active" if up else "deactivating")
sys.exit(0 if up else 3)
"""
FAKE_NSENTER = r"""#!/usr/bin/env python3
import json, os, sys
root = os.environ["FAKE_HOST"]
st = json.load(open(os.path.join(root, "state.json")))
read = lambda name, default: open(os.path.join(root, name)).read() if os.path.exists(os.path.join(root, name)) else default
phase, new = read("last-phase", "old"), int(read("new-calls", "0"))
up = phase == "old" or (phase == "new" and new >= st["restart"]["serves_after"])
sys.stdout.write("200" if up else "000")
sys.exit(0 if up else 7)
"""


class HostRig:
    def __init__(self, tmp, commit=COMMIT):
        self.tmp = tmp
        self.bin, self.pg, self.scripts = tmp / "bin", tmp / "pg", tmp / "scripts"
        for d in (self.bin, self.pg, self.scripts, tmp / "opt" / "fbx" / "deploy" / "kratos", tmp / "opt" / "fbx" / "invites", tmp / "var" / "backups",
                  tmp / "var" / "tmp" / "fbx-r"):
            d.mkdir(parents=True, exist_ok=True)
        (self.bin / "docker").write_text(FAKE_DOCKER_HOST)
        (self.bin / "systemctl").write_text(FAKE_UNIT)
        (self.bin / "nsenter").write_text(FAKE_NSENTER)
        (self.pg / "psql").write_text(FAKE_PSQL)
        (self.pg / "pg_dump").write_text(FAKE_PG_DUMP)
        (self.pg / "pg_restore").write_text(FAKE_PG_RESTORE)
        for f in [*self.bin.iterdir(), *self.pg.iterdir()]:
            f.chmod(0o755)
        opt = tmp / "opt" / "fbx"
        refs = {repo: f"{REGISTRY}/{repo}@{digest(repo, commit)}" for repo in REPO_VARS}
        (opt / "host.env").write_text("".join(f"{var}={refs[repo]}\n" for repo, var in REPO_VARS.items()) + "FBX_OPEN_REGISTRATION=false\n")
        (opt / "phase-exchange.env").write_text("FBX_LAUNCH_TERMS=x\n")
        for f in ("Caddyfile.pilot", "compose.yaml", "compose.identity.yaml", "compose.invites.yaml", "compose.cert.yaml", "compose.pilot.yaml",
                  "compose.pilot-identity.yaml", "kratos/kratos.yml"):
            (opt / "deploy" / f).write_text(f + "\n")
        (opt / "invites" / "invites").write_text("x\n")
        self.state = {
            "containers": {"fbx-exchange-1": {"env": ["FBX_LISTEN=127.0.0.1:8080", "FBX_OPEN_REGISTRATION=false"], "ref": refs["fbx-exchange"], "id": "sha256:e1"},
                           "fbx-front-1": {"ref": refs["fbx-front"], "id": "sha256:f1"}, "fbx-net-1": {"ref": refs["fbx-front"], "id": "sha256:f1", "pid": 0},
                           "fbx-postgres-1": {}, "fbx-kratos-1": {}, "fbx-install-1": {}},
            "images": {refs["fbx-exchange"]: "sha256:e1", refs["fbx-front"]: "sha256:f1"},
            "logs": {"fbx-exchange-1": "listening FBX_LISTEN 127.0.0.1:8080\n",
                     "fbx-install-1": "journal: already installed; migrations applied, writer role fbx_writer brought up to date\n"},
            "tcp": TCP, "journal": {"head": 300, "min": 1}}
        self.save()

    def save(self):
        (self.tmp / "state.json").write_text(json.dumps(self.state))

    def script(self, name, bounds=()):
        body = (AWS / "rollout" / "host" / f"{name}.sh").read_text()
        if name in HEAVY_SCRIPTS:
            body = (AWS / "rollout" / "heavy.sh").read_text() + body
        if name in JOURNAL_SCRIPTS:
            body = (AWS / "rollout" / "journal.sh").read_text() + body
        for old, new in (("/opt/fbx/", f"{self.tmp}/opt/fbx/"), ("/var/backups", f"{self.tmp}/var/backups"), ("/var/tmp/fbx-", f"{self.tmp}/var/tmp/fbx-"),
                         ("/etc/systemd/system/", f"{self.tmp}/etc/systemd/system/"), *bounds):
            body = body.replace(old, new)
        target = self.scripts / f"{name}.sh"
        if name in ("watch", "warm"):
            target = self.tmp / "var" / "tmp" / "fbx-r" / f"{name}.sh"
        target.write_text(body)
        return target

    def env(self):
        return {**os.environ, "PATH": f"{self.bin}:{os.environ['PATH']}", "FAKE_HOST": str(self.tmp), "FAKE_PG": str(self.pg),
                "FBX_RELEASE_LOCK": str(self.tmp / "opt/fbx/release.lock"), "FBX_ROLLOUT_DUMP_WAIT": "0",
                "FBX_ROLLOUT_JOURNAL_STATEMENT_MS": "3000", "FBX_ROLLOUT_JOURNAL_LOCK_MS": "250",
                "FBX_ROLLOUT_JOURNAL_ROWS": "4096", "FBX_ROLLOUT_JOURNAL_TAIL_ROWS": "8192", "FBX_ROLLOUT_JOURNAL_COPY_ROWS": "100",
                "FBX_ROLLOUT_IO_AVG10_MAX": "10", "FBX_ROLLOUT_IO_WAIT_MS": "0", "FBX_ROLLOUT_IO_POLL_MS": "10",
                "FBX_ROLLOUT_IO_PRESSURE": self.quiet(), "FBX_ROLLOUT_HEAVY_LOCK": str(self.tmp / "heavy.lock")}

    def quiet(self):
        path = self.tmp / "pressure-io"
        path.write_text("some avg10=0.50 avg60=0.20 avg300=0.10 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n")
        return str(path)

    def run(self, name, *args, bounds=(), timeout=60):
        r = subprocess.run(["bash", str(self.script(name, bounds)), *args], env=self.env(), capture_output=True, text=True, timeout=timeout)
        return r.returncode, r.stdout, r.stderr

    def previous(self, first, last, corrupt=False):
        import hashlib
        d = self.tmp / "var" / "backups" / "fbx-p9"
        d.mkdir(parents=True, exist_ok=True)
        h = lambda n: hashlib.sha256(f"row{n}".encode()).hexdigest()
        rows = [f"{n}\t\\\\x0a\t{{}}\t\\\\x{('0' * 64) if corrupt and n == last else h(n)}\t12" for n in range(first, last + 1)]
        (d / f"journal-rows-from-{first - 1}.copy").write_text("\n".join(rows) + "\n")


FACTS_TCP = ("  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
             "   0: 00000000:1F40 00000000:0000 0A 00000000:00000000 00:00000000 00000000 65532 0 5 1\n"
             "   1: 00000000:20FB 00000000:0000 0A 00000000:00000000 00:00000000 00000000 65532 0 6 1\n"
             "   2: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000 65532 0 7 1\n")


def host_facts(tmp, tag, after=True):
    h = HostRig(tmp, commit=tag)
    refs = {repo: f"{REGISTRY}/{repo}@{digest(repo, tag)}" for repo in REPO_VARS}
    started = "2026-12-08T22:42:27.294Z"
    h.state["containers"] = {
        "fbx-exchange-1": {"env": ["FBX_LISTEN=127.0.0.1:8080", "FBX_OPEN_REGISTRATION=false"],
                            "ref": refs["fbx-exchange"], "id": "sha256:e1", "started": started},
        "fbx-front-1": {"ref": refs["fbx-front"], "id": "sha256:f1"},
        "fbx-net-1": {"ref": refs["fbx-front"], "id": "sha256:f1", "pid": 0},
        "fbx-postgres-1": {"ref": refs["fbx-postgres"], "id": "sha256:p1"},
        "fbx-kratos-1": {"started": STARTED_BEFORE},
        "fbx-install-1": {},
    }
    h.state["images"] = {refs["fbx-exchange"]: "sha256:e1", refs["fbx-front"]: "sha256:f1", refs["fbx-postgres"]: "sha256:p1"}
    h.state["logs"] = {"fbx-exchange-1": "listening FBX_LISTEN 127.0.0.1:8080\n",
                       "fbx-install-1": "journal: already installed; migrations applied, writer role fbx_writer brought up to date\n"}
    h.state["tcp"] = FACTS_TCP
    h.save()
    if after:
        watch = h.tmp / "var" / "tmp" / "fbx-r" / "watch.log"
        watch.write_text(f"2026-12-08T22:42:00Z WATCH armed; exchange started={STARTED_BEFORE}\n"
                         f"2026-12-08T22:42:29.294Z FIRST markets 200 (exchange started={started} ok)\n"
                         "WATCH end\n")
    rc, out, err = h.run("facts", "r")
    if rc != 0 or out.rstrip().splitlines()[-1:] != ["DONE"]:
        raise AssertionError(f"facts.sh on the stub host exited {rc}: {(out + err)[-300:]}")
    return out


def host_scripts_fail_hard(rig):
    problems = []
    h = HostRig(rig.tmp / "fail")
    h.state["fail"] = True
    h.save()
    calls = {"record": (), "settings": (), "pgstate": (), "sessions": (), "snapshots": (), "chain": ("1",), "facts": ("r",), "backup": ("r", "check"),
             "prepull": (f"{REGISTRY}/fbx-exchange@{digest('fbx-exchange', COMMIT)}",), "feedback-count": (), "warm": ("measure",), "full_replay": ("r", f"{REGISTRY}/fbx-exchange@{digest('fbx-exchange', COMMIT)}", COMMIT)}
    for name, args in calls.items():
        rc, out, err = h.run(name, *args)
        if rc == 0 or out.rstrip().endswith("DONE"):
            problems.append(f"{name}.sh with docker failing exited {rc} or still printed DONE: {out[-160:]!r}")
    rc, out, err = h.run("disk")
    if rc != 0 or out.rstrip().splitlines()[-1:] != ["DONE"]:
        problems.append(f"disk.sh, which needs no docker, should finish with DONE: {rc} {out!r} {err[-100:]}")
    for f in sorted((AWS / "rollout" / "host").glob("*.sh")):
        if f.read_text().splitlines()[:1] != ["set -euo pipefail"]:
            problems.append(f"{f.name} does not start with set -euo pipefail")
    check("H.1", "every_host_script_fails_hard_and_prints_done_only_on_success", problems)


def host_facts_read_the_host(rig):
    problems = []
    h = HostRig(rig.tmp / "facts")
    rc, out, err = h.run("facts", "r")
    want = ["FACT listeners *:8000,*:8443,127.0.0.1:8080", "FACT exchange_listening FBX_LISTEN 127.0.0.1:8080", "FACT migrations_applied 1",
            "FACT sqlstate_25p04 0", "FACT identity_migrations 1,9,10", "FACT lease 13|holder-13", "FACT open_registration false", "FACT listen_settings none", "FACT visitor_counter active",
            f"FACT running fbx-exchange-1 {REGISTRY}/fbx-exchange@{digest('fbx-exchange', COMMIT)} yes",
            f"FACT running fbx-net-1 {REGISTRY}/fbx-front@{digest('fbx-front', COMMIT)} yes",
            "FACT started fbx-postgres-1 2026-12-08T22:42:27.294Z", "FACT started fbx-kratos-1 2026-12-08T22:42:27.294Z"]
    lines = out.splitlines()
    if not any(re.fullmatch(r"FACT exchange_id \S+", l) for l in lines) or not any(re.fullmatch(r"FACT exchange_observed \d{4}-\d\d-\d\dT[0-9:.]+Z", l) for l in lines):
        problems.append(f"facts.sh names no exchange container id or reading time: {out[-300:]}")
    if not any(re.fullmatch(r"FACT exchange_config [0-9a-f]{16}", l) for l in lines):
        problems.append(f"facts.sh names no 16 hex digit FACT exchange_config: {out[-300:]}")
    if rc != 0 or lines[-1:] != ["DONE"] or [w for w in want if w not in lines]:
        problems.append(f"facts.sh on a healthy fake host: {rc} missing {[w for w in want if w not in lines]} {err[-200:]}")
    h.state["tcp"] = TCP + "   1: 00000000000000000000000000000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000 1 0 6 1\n"
    h.state["containers"]["fbx-front-1"]["id"] = "sha256:other"
    h.state["containers"]["fbx-net-1"].update(ref=NET_IMAGE, id="sha256:net")
    h.state["images"][NET_IMAGE] = "sha256:net"
    h.state["logs"]["fbx-exchange-1"] += "ERROR: SQLSTATE 25P04 idle-in-transaction timeout\n" \
        "2026-12-08T22:45:01.123456789Z fbx-exchange: the writer stopped: the writer's transaction outlasted its transaction_timeout\n"
    h.save()
    rc, out, err = h.run("facts", "r")
    lines = out.splitlines()
    for w in ("FACT listeners *:8000,*:8080,*:8443,127.0.0.1:8080", f"FACT running fbx-front-1 {REGISTRY}/fbx-front@{digest('fbx-front', COMMIT)} no",
              f"FACT running fbx-net-1 {NET_IMAGE} yes", "FACT sqlstate_25p04 1", "FACT writer_stop 2026-12-08T22:45:01.123456789Z"):
        if w not in lines:
            problems.append(f"facts.sh did not report {w!r}: {out[-300:]}")
    h.state["containers"]["fbx-exchange-1"]["env"] = []
    del h.state["logs"]["fbx-install-1"]
    h.state["journal"] = {"head": 300, "min": 1}
    h.save()
    rc, out, err = h.run("pgstate")
    if rc == 0 or "DONE" in out:
        problems.append(f"pgstate.sh against a database that cannot answer its queries printed DONE or exited 0: {rc}")
    env = h.tmp / "opt" / "fbx" / "host.env"
    env.write_text(env.read_text() + f"FBX_EXTRA_IMAGE={REGISTRY}/fbx-extra@sha256:{'a' * 64}\n")
    rc, out, err = h.run("facts", "r")
    if rc != 0 or f"FACT image FBX_EXTRA_IMAGE={REGISTRY}/fbx-extra@sha256:{'a' * 64}" not in out.splitlines():
        problems.append(f"facts.sh should name every FBX_*_IMAGE the host's env holds, so an unknown sixth image is visible: {out[-300:]}")
    check("H.2", "facts_reads_listen_addresses_running_images_and_logs", problems)


def host_snapshots_print_every_snapshot_line(rig):
    problems = []
    h = HostRig(rig.tmp / "snapshot-lines")
    h.state["tx"] = {"'HEAD '": "HEAD 300", "'NEWEST_SNAPSHOT": "NEWEST_SNAPSHOT seq 290 time 2026-12-11T07:02:00.184024Z epoch 13",
                     "'SNAPSHOTS_LAST_3": "SNAPSHOTS_LAST_3 270@05:00:00 280@06:02:00 290@07:02:00"}
    planted = [f"2026-12-11T0{i}:00:04.600323385Z fbx-exchange: records snapshot {'failed: storage: timeout' if i % 2 == 0 else 'works again'}" for i in range(7)]
    h.state["logs"]["fbx-exchange-1"] += "".join(l + "\n" for l in planted)
    h.save()
    rc, out, err = h.run("snapshots")
    section = out.split("SNAPSHOT_LOG_LINES:\n", 1)[-1].split("EXCH_LOG_LINES", 1)[0].splitlines()
    if rc != 0 or out.rstrip().splitlines()[-1:] != ["DONE"] or [l for l in planted if not any(l in s for s in section)]:
        problems.append(f"snapshots.sh should print every snapshot line since the start, not the last five: {rc} {section} {err[-200:]}")
    check("H.9", "snapshots_prints_every_snapshot_line_of_the_running_exchange_so_no_failure_falls_out_of_the_evidence", problems)


def host_settings_name_the_backup_files_and_the_unit(rig):
    problems = []
    h = HostRig(rig.tmp / "settings-names")
    rc, out, err = h.run("settings")
    lines = out.splitlines()
    missing = [f"SET {name} " for name in NEW_SETTINGS if not any(l.startswith(f"SET {name} ") for l in lines)]
    missing += [f"FILE_SHA {name} -" for name in ("compose.backup.yaml", "compose.pilot-backup.yaml") if f"FILE_SHA {name} -" not in lines]
    if rc != 0 or lines[-1:] != ["DONE"] or missing:
        problems.append(f"settings.sh on a host that has not met the backup release should still finish and say which settings and files it looks for: {rc} missing {missing} {(out + err)[-300:]}")
    unit = h.tmp / "etc" / "systemd" / "system" / "fbx-pilot.service"
    unit.parent.mkdir(parents=True, exist_ok=True)
    unit.write_text("[Unit]\nDescription=the stack\n")
    for name in ("compose.backup.yaml", "compose.pilot-backup.yaml"):
        (h.tmp / "opt" / "fbx" / "deploy" / name).write_text(name + "\n")
    rc, out, err = h.run("settings")
    lines = out.splitlines()
    for name, path in (("compose.backup.yaml", h.tmp / "opt" / "fbx" / "deploy" / "compose.backup.yaml"),
                       ("compose.pilot-backup.yaml", h.tmp / "opt" / "fbx" / "deploy" / "compose.pilot-backup.yaml"),
                       ("fbx-pilot.service", unit)):
        want = f"FILE_SHA {name} {hashlib.sha256(path.read_bytes()).hexdigest()[:16]}"
        if want not in lines:
            problems.append(f"settings.sh should hash {name} once the host holds it: {want} is not in {[l for l in lines if 'FILE_SHA' in l]}")
    if rc != 0 or lines[-1:] != ["DONE"]:
        problems.append(f"settings.sh with the backup files on the host exited {rc}: {(out + err)[-300:]}")
    check("H.10", "settings_names_the_backup_overlays_the_unit_and_the_new_settings_and_says_so_before_they_arrive", problems)


def host_backup_takes_its_start_from_the_last_backup(rig):
    problems = []
    import time
    h = HostRig(rig.tmp / "plan")
    h.previous(101, 200)
    mine = h.tmp / "var" / "backups" / "fbx-r"
    rc, out, err = h.run("backup", "r", "check")
    if rc != 0 or "BACKUP_PLAN previous" not in out or " last 200 from 200 head 300 previous_matches yes" not in out or "BACKUP_PRECHECK ok" not in out \
            or out.splitlines()[-1:] != ["DONE"] or mine.exists():
        problems.append(f"backup.sh check should plan from the previous backup's last row and take nothing: {rc} {out[-300:]} {err[-200:]}")
    rc, out, err = h.run("backup", "r", "run")
    copy = mine / "journal-rows-from-200.copy"
    if rc != 0 or "BACKUP_DONE dir" not in out or " first 201 last 300 " not in out or not copy.exists() or len(copy.read_text().splitlines()) != 100 \
            or out.splitlines()[-1:] != ["DONE"] or list(mine.glob("*.part")):
        problems.append(f"backup.sh run should copy rows 201 to 300 after the previous backup's 200: {rc} {out[-300:]} {err[-200:]}")
    h.state["journal"]["head"] = 350
    h.save()
    rc, out, err = h.run("backup", "r", "run")
    if rc != 0 or " first 301 last 350 " not in out:
        problems.append(f"a second backup under the same id should start after its own first copy: {rc} {out[-300:]}")
    for name, setup, says in (
            ("no-previous", lambda x: None, "no earlier backup"),
            ("gap", lambda x: (x.previous(101, 200), x.state["journal"].update({"skip": [201, 204]}), x.save()), "journal_rows_first FAIL"),
            ("other-journal", lambda x: x.previous(101, 200, corrupt=True), "not this journal"),
            ("head-behind", lambda x: (x.previous(101, 200), x.state["journal"].update({"head": 200}), x.save()), "is not past row 200")):
        x = HostRig(rig.tmp / name)
        setup(x)
        rc, out, err = x.run("backup", "r", "run")
        if rc == 0 or says not in out + err or out.rstrip().endswith("DONE"):
            problems.append(f"{name}: backup.sh exited {rc} without saying {says!r}: {(out + err)[-300:]}")
        if name in ("no-previous", "other-journal", "head-behind") and list((x.tmp / "var" / "backups" / "fbx-r").glob("*.dump")):
            problems.append(f"{name}: backup.sh took dumps before refusing")
    x = HostRig(rig.tmp / "gap-rerun")
    x.previous(101, 200)
    x.state["journal"].update({"skip": [201, 204]})
    x.save()
    rc1, out1, _ = x.run("backup", "r", "run")
    x.state["journal"]["head"] = 350
    x.save()
    rc2, out2, err2 = x.run("backup", "r", "run")
    left = sorted(f.name for f in (x.tmp / "var" / "backups" / "fbx-r").glob("journal-rows-from-*.copy"))
    if rc1 == 0 or rc2 == 0 or "journal_rows_first FAIL" not in out2 or left:
        problems.append(f"a refused backup must leave no copy a rerun takes as the previous backup: first {rc1}, rerun {rc2}, left {left}, {(out2 + err2)[-200:]}")
    x = HostRig(rig.tmp / "first")
    rc, out, err = x.run("backup", "r", "run", "first_backup")
    if rc != 0 or " first 1 last 300 " not in out:
        problems.append(f"with first_backup and no earlier backup the copy should start at the journal's first row: {rc} {(out + err)[-300:]}")
    x = HostRig(rig.tmp / "hang")
    x.previous(101, 200)
    x.state["dump_hang"] = True
    x.save()
    began = time.monotonic()
    rc, out, err = x.run("backup", "r", "run", bounds=(("dump_max_s=600", "dump_max_s=2"), ("dump_kill_after_s=10", "dump_kill_after_s=1")), timeout=50)
    took = time.monotonic() - began
    if rc == 0 or took > 20 or out.rstrip().endswith("DONE"):
        problems.append(f"a pg_dump that hangs should be killed at dump_max_s and fail the backup: exit {rc} after {took:.1f} s")
    check("H.3", "backup_starts_after_the_previous_backup_refuses_a_gap_and_bounds_pg_dump", problems)


def host_watcher_times_the_new_exchange(rig):
    problems = []
    import time
    from datetime import datetime, timezone
    h = HostRig(rig.tmp / "restart")
    h.state["containers"]["fbx-exchange-1"]["started"] = "2026-12-07T22:42:27.293829813Z"
    h.state["containers"]["fbx-net-1"]["pid"] = 4242
    h.state["restart"] = {"active_calls": 2, "down_calls": 4, "old_calls": 2, "gone_calls": 2, "serves_after": 2,
                          "new_started": datetime.fromtimestamp(time.time(), timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f000Z")}
    h.save()
    h.script("warm")
    w = h.script("watch", bounds=(("watch_after_s=300", "watch_after_s=10"),))
    p = subprocess.Popen(["bash", str(w)], env=h.env(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    try:
        rc = p.wait(timeout=40)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, 9)
        rc = None
    log = text(w.parent / "watch.log")
    if rc != 0 or "WATCH end" not in log:
        problems.append(f"the watcher did not end after the restart: {rc} {log[-300:]!r}")
    if "000000" in log:
        problems.append(f"the watcher logged a doubled 000 code: {[l for l in log.splitlines() if '000000' in l][:1]}")
    first = [l for l in log.splitlines() if "FIRST markets 200" in l]
    if len(first) != 1 or "2026-12-07T22:42:27" in first[0]:
        problems.append(f"FIRST markets 200 must be the new exchange's, not the old one still answering while the unit deactivates: {first}")
    rc, out, err = h.run("facts", "r")
    serve = re.search(r"^FACT serve_seconds ([0-9.]+)$", out, re.M)
    started = re.search(r"^FACT serve_started (\S+)$", out, re.M)
    if rc != 0 or not serve or not 0 < float(serve.group(1)) < 60 or not started or started.group(1) != h.state["restart"]["new_started"]:
        problems.append(f"facts.sh should time the new exchange, started before the watcher saw the unit leave active, not the old one: {rc} "
                        f"{serve.group(0) if serve else 'no serve_seconds'} {started.group(0) if started else 'no serve_started'}")
    (w.parent / "watch.log").write_text(
        "2026-12-08T21:29:50.000Z WATCH armed; unit active; exchange started=2026-12-07T22:42:27.29Z\n"
        "2026-12-08T21:37:54.661Z UNIT left active: deactivating; last keep-warm pass done\n"
        "2026-12-08T21:37:54.836Z FIRST markets 200 (exchange running started=2026-12-07T22:42:27.29Z restarts=0)\n"
        "2026-12-08T21:39:00.000Z WATCH end; rewarms=0\n")
    rc, out, err = h.run("facts", "r")
    if "FACT serve_seconds" in out:
        problems.append(f"facts.sh took a FIRST line of an exchange started before the unit left active (the live p10 log): {out[:200]!r}")
    check("H.7", "the_watcher_and_facts_time_only_an_exchange_other_than_the_one_running_when_armed", problems)


def roll_u7_rerun_keeps_the_first_after_record(rig):
    problems = []
    a = RollRig(rig.tmp / "transient")
    bad = run_to_w8(a)
    a.go(step="W8")
    a.host("after", "facts", lambda t: swap(t, WATCHED, UNWATCHED))
    rc, out, err = a.go(step="U7")
    if rc != 22:
        problems.append(f"a watcher that had not finished should stop U7 with 22: {bad} {rc} {(out + err)[-200:]}")
    a.host("after", "facts", lambda t: swap(t, UNWATCHED, WATCHED))
    a.host("after", "sessions", lambda t: sessions_text(ids=IDS[1:]))
    rc, out, err = a.go()
    takes = [n for n in a.ssh_names() if n in ("record", "sessions", "settings", "pgstate", "snapshots", "chain")]
    evidence = a.config / "pilot-rollout-r" / "snapshots-70.txt"
    if rc != 75 or takes != ["snapshots"] or a.ssh_names().index("snapshots") < a.ssh_names().index("feedback-count") or not evidence.exists():
        problems.append(f"a rerun of all after U7 stopped should take facts again and keep the first after-record, with F3's one reading of the snapshots, after U10, and no other ({takes}), then pass U7: "
                        f"{rc} {(out + err)[-300:]}")
    b = RollRig(rig.tmp / "loss")
    run_to_w8(b)
    b.go(step="W8")
    b.host("after", "sessions", lambda t: sessions_text(ids=IDS[1:]))
    rc, out, err = b.go(step="U7")
    if rc != 24:
        problems.append(f"an identity gone at the first after-record should stop U7 with 24: {rc}")
    b.host("after", "sessions", lambda t: sessions_text())
    rc, out, err = b.go()
    if rc != 24:
        problems.append(f"a rerun must not replace the after-record taken right after the restart with a later one that hides a loss: {rc} {(out + err)[-200:]}")
    c = RollRig(rig.tmp / "signup-blip")
    run_to_w8(c)
    c.go(step="W8")
    (c.fake / "signup-status").write_text("nothing\n")
    rc, out, err = c.go(step="U7")
    if rc != 27:
        problems.append(f"a sign-up probe that got no answer should stop U7 with 27: {rc}")
    (c.fake / "signup-status").write_text("403\n")
    rc, out, err = c.go()
    if rc != 75:
        problems.append(f"a rerun should take the sign-up probe again and pass with 403: {rc} {(out + err)[-200:]}")
    asides = sorted(f.name for f in (c.config / "pilot-rollout-r" / "after").glob("facts-*.txt"))
    if not asides:
        problems.append("a rerun should keep the first facts.txt beside the new one with its time")
    for name, plant, code in (("signup-open", lambda x: (x.fake / "signup-status").write_text("200\n"), 27),
                              ("registration-open", lambda x: x.host("after", "facts", lambda t: swap(t, "FACT open_registration false", "FACT open_registration true")), 28)):
        d = RollRig(rig.tmp / f"rerun-{name}")
        run_to_w8(d)
        d.go(step="W8")
        d.host("after", "facts", lambda t: swap(t, WATCHED, UNWATCHED))
        rc, out, err = d.go(step="U7")
        d.host("after", "facts", lambda t: swap(t, UNWATCHED, WATCHED))
        plant(d)
        rc, out, err = d.go()
        if rc != code:
            problems.append(f"{name} found on the rerun must stop U7 with {code}, though the first take's probe said 403: {rc} {(out + err)[-200:]}")
    e = RollRig(rig.tmp / "no-compare")
    run_to_w8(e)
    e.go(step="W8")
    e.host("after", "facts", lambda t: swap(t, WATCHED, UNWATCHED))
    e.go(step="U7")
    e.host("after", "facts", lambda t: swap(t, UNWATCHED, WATCHED))
    (e.config / "pilot-rollout-r" / "compare.txt").unlink(missing_ok=True)
    rc, out, err = e.go(step="U7")
    if rc != 0:
        problems.append(f"a rerun after a first take whose compare.txt is missing should compare again and pass: {rc} {(out + err)[-200:]}")
    check("R.22", "a_u7_rerun_retakes_facts_and_the_signup_probe_and_keeps_the_first_after_record", problems)


FAILED_RESTART = """PLAY [The pilot site] ***
TASK [The stack's settings] ***
changed: [pilot]
TASK [The backup and sealing timers run with the stack] ***
changed: [pilot]
RUNNING HANDLER [Restart the stack] ***
fatal: [pilot]: FAILED! => {"msg": "Unable to restart service fbx-pilot: Job for fbx-pilot.service failed. failed to create network fbx_default: Error response from daemon: Pool overlaps with other one on this address space"}
PLAY RECAP ***
pilot : ok=50 changed=2 unreachable=0 failed=1 skipped=8 rescued=0 ignored=0
"""
RECOVERY = ("2026-12-10T20:27:37Z systemctl stop fbx-pilot; docker network rm fbx_identity-admin fbx_identity-store fbx_mail-out; "
            "docker compose ... create --no-build databases; systemctl start fbx-pilot; 20:27:45Z exchange started\n")


def failed_restart(r, play=FAILED_RESTART):
    bad = run_to_w8(r)
    (r.fake / "play-output").write_text(play)
    (r.fake / "fail-play").touch()
    (r.fake / "live-answers").write_text("200\n000\n000\n")
    (r.fake / "play-waits-live").touch()
    rc, out, err = r.go(step="W8")
    (r.fake / "play-waits-live").unlink()
    (r.fake / "fail-play").unlink()
    (r.fake / "play-output").write_text(PLAY.replace("changed=3", "changed=0").replace("changed: [pilot]", "ok: [pilot]"))
    return bad, rc, out + err


def roll_w8_recovered_by_hand_is_closed(rig):
    problems = []
    r = RollRig(rig.tmp / "recovered")
    bad = run_to_w8(r)
    note = r.tmp / "recovery.txt"
    note.write_text(RECOVERY)
    rc, out, err = r.go(step="W8R", extra=(str(note),))
    if rc == 0:
        problems.append(f"W8R before any W8 should be refused: {rc} {(out + err)[-200:]}")
    bad, rc, said = failed_restart(r)
    if bad or rc == 0:
        problems.append(f"the planted failed restart should fail W8: {bad} {rc} {said[-200:]}")
    rolldir = r.config / "pilot-rollout-r"
    kept = (text(rolldir / "w8.log"), text(rolldir / "w8-outage.txt"))
    plays = len([l for l in r.log().splitlines() if l.startswith("pilot-play.sh ")])
    rc, out, err = r.go()
    if rc != 44 or "W8R" not in out + err or (text(rolldir / "w8.log"), text(rolldir / "w8-outage.txt")) != kept \
            or [l for l in r.log().splitlines() if l.startswith("pilot-play.sh ")]:
        problems.append(f"all after a W8 whose play reached the restart and failed should stop with 44 naming W8R, run no play and keep w8.log and w8-outage.txt: "
                        f"{rc} {plays} {(out + err)[-300:]}")
    for label, extra, setup in (("no file", (), None), ("an empty file", (str(r.tmp / "empty.txt"),), lambda: (r.tmp / "empty.txt").write_text("")),
                                ("a host not on W1's images", (str(note),),
                                 lambda: r.host("after", "facts", lambda t: t.replace(digest("fbx-exchange", r.commit), digest("fbx-exchange", FROM_SHA)))),
                                ("a host not on W1's postgres image", (str(note),),
                                 lambda: r.host("after", "facts", lambda t: t.replace(digest("fbx-postgres", r.commit), digest("fbx-postgres", FROM_SHA)))),
                                ("an exchange that does not answer", (str(note),), lambda: (r.fake / "exchange-down").touch())):
        if setup:
            setup()
        rc, out, err = r.go(step="W8R", extra=extra)
        if rc == 0 or [l for l in r.record("r") if l["step"] == "W8R" and l["event"] == "recovered"]:
            problems.append(f"W8R with {label} should be refused and record no recovery: {rc} {(out + err)[-200:]}")
        r.host("after", "facts", lambda t: t.replace(digest("fbx-exchange", FROM_SHA), digest("fbx-exchange", r.commit))
               .replace(digest("fbx-postgres", FROM_SHA), digest("fbx-postgres", r.commit)))
        (r.fake / "exchange-down").unlink(missing_ok=True)
    rc, out, err = r.go(step="W8R", extra=(str(note),))
    rec = [l for l in r.record("r") if l["step"] == "W8R" and l["event"] == "recovered"]
    outage = text(rolldir / "w8-outage.txt")
    if rc != 0 or len(rec) != 1 or rec[0].get("budget") != "breached" or text(rolldir / "w8-recovery.txt") != RECOVERY \
            or not outage.startswith(kept[1]) or not re.search(r"^OUTAGE /v1/live budget breached: down from \S+, not back by the end of W8; back by \S+ \(W8R\)$", outage, re.M):
        problems.append(f"W8R should keep W8's outage lines, add the breach, keep what was done and journal budget breached: {rc} {rec} {outage[-300:]} {(out + err)[-200:]}")
    if rec and (rec[0].get("failed_task") != "Restart the stack" or rec[0].get("outstanding") != "Restart the stack"
                or rec[0].get("handler") != "failed" or rec[0].get("skipped") != []):
        problems.append(f"W8R's journal should keep the failed handler, that it failed and the work outstanding: {rec}")
    if "Restart the stack" not in out or "outstanding" not in out or "did not complete" not in out or "ran after" in out:
        problems.append(f"W8R should name the failed handler, that the stack's restart did not complete and the work outstanding: {(out + err)[-300:]}")
    rc, out, err = r.go()
    ends = {(l["step"], l["exit"]) for l in r.record("r") if l["event"] == "end"}
    if rc != 75 or ("U7", 45) not in ends or ("U7", 0) in ends or not {("U8", 0), ("U9", 0), ("U10", 0)} <= ends \
            or [l for l in r.log().splitlines() if l.startswith("pilot-play.sh ")]:
        problems.append(f"after W8R, all should skip W8, end U7 with 45 (not a pass), run U8 to U10 and wait for F3: {rc} {sorted(ends)} {(out + err)[-300:]}")
    if "FAIL play" not in text(rolldir / "compare.txt"):
        problems.append("U7's comparison after W8R should still name the failed play")
    rc, out, err = through(r, ("5001000",))
    body = text(r.config / "rollout-r.txt")
    pr = text(rolldir / "release-pr-body.txt")
    if rc != 0 or "budget breached" not in body or RECOVERY.strip() not in body or "U7 did not pass" not in body \
            or "recovered by hand" not in pr or len([l for l in r.log().splitlines() if l.startswith("gh pr create")]) != 1:
        problems.append(f"U12 should close the rollout with the breach, what was done and U7 not passed in the record and the release PR: {rc} {body[-400:]} {pr} {(out + err)[-200:]}")
    p = RollRig(rig.tmp / "recovered-after-restart-u12")
    pnote = p.tmp / "recovery.txt"
    pnote.write_text(RECOVERY)
    bad, rc, said = failed_restart(p, FAILED_BEFORE_RESTART)
    if bad or rc == 0:
        problems.append(f"the planted failure after the forced restart should fail W8: {bad} {rc} {said[-200:]}")
    else:
        p.go(step="W8R", extra=(str(pnote),))
        p.go()
        through(p, ("5001000", "5003000", "5006000"))
        body = text(p.config / "rollout-r.txt") if (p.config / "rollout-r.txt").exists() else ""
        prp = p.config / "pilot-rollout-r" / "release-pr-body.txt"
        pr = text(prp) if prp.exists() else ""
        if "W8's restart failed" in body or "W8's restart failed" in pr or STANZA not in body \
                or "after the forced restart ran" not in body or "after the forced restart ran" not in pr:
            problems.append(f"U12's record and pull request should say the forced restart ran and a later task failed, not that the restart failed: "
                            f"{body[-400:]} {pr[-300:]}")
    u = RollRig(rig.tmp / "recovered-and-more")
    failed_restart(u)
    u.go(step="W8R", extra=(str(note),)) if note.exists() else None
    u.host("after", "facts", lambda t: swap(t, "FACT exchange_restarts 0", "FACT exchange_restarts 1"))
    rc, out, err = u.go()
    if rc != 21 or any(l["step"] == "U8" for l in u.record("r")):
        problems.append(f"after W8R a comparison that fails more than the play should stop U7 with its own code and run nothing after: {rc} {(out + err)[-200:]}")
    v = RollRig(rig.tmp / "recovered-other-change")
    failed_restart(v, FAILED_RESTART.replace("RUNNING HANDLER", "TASK [Something the input does not expect] ***\nchanged: [pilot]\nRUNNING HANDLER"))
    rc, out, err = v.go(step="W8R", extra=(str(note),))
    v.go()
    if any(l["step"] == "U7" and l["event"] == "end" and l["exit"] in (0, 45) for l in v.record("r")) or any(l["step"] == "U8" for l in v.record("r")):
        problems.append(f"after W8R a play that also changed a task the input does not expect must stop U7 with 32, not 45: {[(l['step'], l.get('exit')) for l in v.record('r') if l['event'] == 'end']}")
    w = RollRig(rig.tmp / "restart-fine-serving-not")
    run_to_w8(w)
    (w.fake / "exchange-down").touch()
    rc, out, err = w.go(step="W8")
    (w.fake / "exchange-down").unlink()
    rc2, out2, err2 = w.go(step="W8R", extra=(str(note),))
    rc3, out3, err3 = w.go(step="U7")
    if rc == 0 or rc2 == 0 or rc3 == 0:
        problems.append(f"a W8 whose restart passed but whose front did not answer is not a restart recovered by hand: W8R must refuse it and U7 must not pass after it: W8 {rc}, W8R {rc2}, U7 {rc3} {(out3 + err3)[-200:]}")
    for label, change in (("renames the failed task", lambda t: t.replace(STANZA, "A renamed stanza task")),
                          ("adds a task", lambda t: t.replace(
                              "  handlers:", "    - name: A task added later\n      ansible.builtin.debug:\n        msg: x\n\n  handlers:", 1))):
        z = RollRig(rig.tmp / ("later-commit-" + label.split()[0]))
        znote = z.tmp / "recovery.txt"
        znote.write_text(RECOVERY)
        bad, rc, said = failed_restart(z, FAILED_BEFORE_RESTART)
        if bad or rc == 0:
            problems.append(f"the planted failure before the restart should fail W8 when a later commit {label}: {bad} {rc} {said[-200:]}")
            continue
        pb = z.root / "deploy" / "aws" / "ansible" / "pilot.yml"
        pb.write_text(change(pb.read_text()))
        z.git("add", "-A")
        z.git("commit", "-q", "-m", "later")
        rc, out, err = z.go(step="W8R", extra=(str(znote),))
        rec = [l for l in z.record("r") if l["step"] == "W8R" and l["event"] == "recovered"]
        if rc != 0 or len(rec) != 1 or rec[0].get("failed_task") != STANZA or rec[0].get("skipped") != [TIMERS]:
            problems.append(f"W8R must read the playbook at the release commit, not the working tree, when a later commit {label}: "
                            f"{rc} {rec} {(out + err)[-400:]}")
    check("R.31", "a_w8_whose_restart_failed_is_closed_by_w8r_which_records_the_breach_u7_does_not_pass_and_the_read_only_checks_still_run", problems)


FAILED_AFTER_RESTART = """PLAY [The pilot site] ***
TASK [The stack's settings] ***
changed: [pilot]
RUNNING HANDLER [Restart the stack] ***
changed: [pilot]
TASK [The database backup stanza, so the host archives WAL from the stack's first start] ***
fatal: [pilot]: FAILED! => {"msg": "fbx-postgres-1 has no pgbackrest; the stack is not on the release's postgres image"}
PLAY RECAP ***
pilot : ok=50 changed=2 unreachable=0 failed=1 skipped=8 rescued=0 ignored=0
"""
FAILED_BEFORE_RESTART = """PLAY [The pilot site] ***
TASK [The stack's settings] ***
changed: [pilot]
TASK [The database backup stanza, so the host archives WAL from the stack's first start] ***
fatal: [pilot]: FAILED! => {"msg": "fbx-postgres-1 has no pgbackrest; the stack is not on the release's postgres image"}
RUNNING HANDLER [Restart the stack] ***
changed: [pilot]
PLAY RECAP ***
pilot : ok=50 changed=2 unreachable=0 failed=1 skipped=8 rescued=0 ignored=0
"""
FAILED_BEFORE_RESTART_WITHOUT_HANDLER = """PLAY [The pilot site] ***
TASK [The stack's settings] ***
changed: [pilot]
TASK [The database backup stanza, so the host archives WAL from the stack's first start] ***
fatal: [pilot]: FAILED! => {"msg": "the container has no pgbackrest"}
PLAY RECAP ***
pilot : ok=10 changed=1 unreachable=0 failed=1 skipped=40 rescued=0 ignored=0
"""
EMPTY_HANDLER = """PLAY [The pilot site] ***
TASK [The stack's settings] ***
fatal: [pilot]: FAILED! => {"msg": "the unit did not restart"}
RUNNING HANDLER [Restart the stack] ***
PLAY RECAP ***
pilot : ok=10 changed=0 unreachable=0 failed=1 skipped=40 rescued=0 ignored=0
"""
EMPTY_HANDLER_THEN_FAILURE = """PLAY [The pilot site] ***
TASK [The stack's settings] ***
changed: [pilot]
RUNNING HANDLER [Restart the stack] ***
TASK [The database backup stanza, so the host archives WAL from the stack's first start] ***
fatal: [pilot]: FAILED! => {"msg": "the container has no pgbackrest"}
PLAY RECAP ***
pilot : ok=10 changed=1 unreachable=0 failed=1 skipped=8 rescued=0 ignored=0
"""
HANDLER_BEFORE_AND_SKIPPED = """PLAY [The pilot site] ***
TASK [The stack's settings] ***
changed: [pilot]
RUNNING HANDLER [Restart the stack] ***
changed: [pilot]
TASK [The database backup stanza, so the host archives WAL from the stack's first start] ***
fatal: [pilot]: FAILED! => {"msg": "the container has no pgbackrest"}
PLAY RECAP ***
pilot : ok=10 changed=2 unreachable=0 failed=1 skipped=8 rescued=0 ignored=0
"""
HANDLER_FAILED_AFTER_TASK = """PLAY [The pilot site] ***
TASK [The database backup stanza, so the host archives WAL from the stack's first start] ***
fatal: [pilot]: FAILED! => {"msg": "the container has no pgbackrest"}
RUNNING HANDLER [Restart the stack] ***
fatal: [pilot]: FAILED! => {"msg": "Unable to restart service fbx-pilot: Job for fbx-pilot.service failed"}
PLAY RECAP ***
pilot : ok=10 changed=0 unreachable=0 failed=1 skipped=8 rescued=0 ignored=0
"""
P14_W8 = ROOT / "check" / "fixtures" / "rollout-p14-w8" / "w8.log"
STANZA = "The database backup stanza, so the host archives WAL from the stack's first start"
TIMERS = "The backup and sealing timers run with the stack"
MISSING_TASK = FAILED_BEFORE_RESTART.replace(STANZA, "A task the playbook no longer has")


def recovered(directory, input_file, mode=(), root=None, commit=None):
    if commit is None:
        commit = subprocess.run(["git", "-C", str(ROOT), "rev-parse", "HEAD"], capture_output=True, text=True, check=True).stdout.strip()
    return subprocess.run([sys.executable, "-I", str(AWS / "rollout" / "recovered.py"), str(directory), str(input_file), *mode,
                           "--root", str(root or ROOT), "--commit", commit], capture_output=True, text=True)


def roll_w8_failure_before_or_after_the_restart_is_closed(rig):
    problems = []
    r = RollRig(rig.tmp / "before-restart")
    note = r.tmp / "recovery.txt"
    note.write_text(RECOVERY)
    bad, rc, said = failed_restart(r, FAILED_BEFORE_RESTART)
    if bad or rc == 0:
        problems.append(f"the planted failure before the restart should fail W8: {bad} {rc} {said[-200:]}")
    else:
        rc, out, err = r.go(step="W8R", extra=(str(note),))
        rec = [l for l in r.record("r") if l["step"] == "W8R" and l["event"] == "recovered"]
        if rc != 0 or len(rec) != 1 or f"failure at {STANZA}" not in out or "ran after it" not in out \
                or f"skipped after the failure: {TIMERS}" not in out \
                or rec[0].get("failed_task") != STANZA or rec[0].get("outstanding") != STANZA \
                or rec[0].get("handler") != "after" or rec[0].get("skipped") != [TIMERS]:
            problems.append(f"W8R should close a W8 whose task failed and whose forced restart handler ran after it, naming the failed task, the handler and every skipped task: {rc} {rec} {(out + err)[-400:]}")
    a = RollRig(rig.tmp / "after-restart")
    anote = a.tmp / "recovery.txt"
    anote.write_text(RECOVERY)
    bad, rc, said = failed_restart(a, FAILED_AFTER_RESTART)
    if bad or rc == 0:
        problems.append(f"the planted failure after the restart should fail W8: {bad} {rc} {said[-200:]}")
    else:
        rc, out, err = a.go(step="W8R", extra=(str(anote),))
        rec = [l for l in a.record("r") if l["step"] == "W8R" and l["event"] == "recovered"]
        if rc != 0 or len(rec) != 1 or STANZA not in out or "outstanding" not in out or "ran before it" not in out \
                or rec[0].get("failed_task") != STANZA or rec[0].get("outstanding") != STANZA \
                or rec[0].get("handler") != "before" or rec[0].get("skipped") != [TIMERS]:
            problems.append(f"W8R should close a W8 whose play restarted the stack and then failed at the stanza, naming the failed task, the handler before it and the work outstanding: {rc} {rec} {(out + err)[-400:]}")
    v = RollRig(rig.tmp / "no-handler")
    vnote = v.tmp / "recovery.txt"
    vnote.write_text(RECOVERY)
    bad, rc, said = failed_restart(v, FAILED_BEFORE_RESTART_WITHOUT_HANDLER)
    if bad or rc == 0:
        problems.append(f"the planted failure without the handler should fail W8: {bad} {rc} {said[-200:]}")
    else:
        rc, out, err = v.go(step="W8R", extra=(str(vnote),))
        if rc == 0 or [l for l in v.record("r") if l["step"] == "W8R" and l["event"] == "recovered"]:
            problems.append(f"W8R must refuse a play that failed before the stack was restarted and did not run the handler: {rc} {(out + err)[-300:]}")
    changed_input = rig.tmp / "changed.json"
    changed_input.write_text(json.dumps({"expected_changed_tasks": CHANGED}))
    m = rig.tmp / "failed-task-missing"
    m.mkdir()
    (m / "w8.log").write_text(MISSING_TASK)
    got = recovered(m, changed_input)
    if got.returncode == 0 or "not in the playbook" not in got.stdout + got.stderr \
            or "A task the playbook no longer has" not in got.stdout + got.stderr:
        problems.append(f"a failed task the playbook does not name must be refused, not recorded as having skipped nothing: "
                        f"{got.returncode} {(got.stdout + got.stderr)[-300:]}")
    u = rig.tmp / "playbook-unreadable"
    u.mkdir()
    (u / "w8.log").write_text(HANDLER_BEFORE_AND_SKIPPED)
    got = recovered(u, changed_input, commit="0" * 40)
    if got.returncode == 0 or "unreadable" not in got.stdout + got.stderr:
        problems.append(f"a playbook that cannot be read at the release commit must be refused, not recorded as having skipped nothing: "
                        f"{got.returncode} {(got.stdout + got.stderr)[-300:]}")
    h = rig.tmp / "handler-failed"
    h.mkdir()
    (h / "w8.log").write_text(FAILED_RESTART)
    got = recovered(h, changed_input)
    task = recovered(h, changed_input, ("task",))
    handler = recovered(h, changed_input, ("handler",))
    skipped = recovered(h, changed_input, ("skipped",))
    if got.returncode != 0 or "failed at Restart the stack" not in got.stdout or handler.stdout.strip() != "failed" \
            or task.stdout.strip() != "Restart the stack" or json.loads(skipped.stdout) != []:
        problems.append(f"a handler that failed is recorded as failed, not as having run: {got.returncode} {handler.stdout!r} {task.stdout!r} "
                        f"{skipped.stdout!r} {(got.stdout + got.stderr)[-300:]}")
    b = rig.tmp / "handler-before-and-skipped"
    b.mkdir()
    (b / "w8.log").write_text(HANDLER_BEFORE_AND_SKIPPED)
    got = recovered(b, changed_input)
    handler = recovered(b, changed_input, ("handler",))
    skipped = recovered(b, changed_input, ("skipped",))
    if got.returncode != 0 or handler.stdout.strip() != "before" or json.loads(skipped.stdout) != [TIMERS] \
            or "ran before it" not in got.stdout or TIMERS not in got.stdout:
        problems.append(f"a failure after the handler must record the handler before it and every task skipped later: {got.returncode} "
                        f"{handler.stdout!r} {skipped.stdout!r} {(got.stdout + got.stderr)[-300:]}")
    f = rig.tmp / "handler-failed-after-task"
    f.mkdir()
    (f / "w8.log").write_text(HANDLER_FAILED_AFTER_TASK)
    got = recovered(f, changed_input)
    if got.returncode == 0 or "Restart the stack" not in got.stdout + got.stderr or "failed" not in got.stdout + got.stderr:
        problems.append(f"a task failure followed by a forced restart handler that failed must be refused, not recorded as the restart having run: "
                        f"{(got.stdout + got.stderr)[-300:]}")
    for name, play in (("empty-handler", EMPTY_HANDLER), ("empty-handler-then-failure", EMPTY_HANDLER_THEN_FAILURE)):
        q = rig.tmp / name
        q.mkdir()
        (q / "w8.log").write_text(play)
        got = recovered(q, changed_input)
        if got.returncode == 0 or "did not run" not in got.stdout + got.stderr:
            problems.append(f"a {name} play must be refused because its handler did not run: {(got.stdout + got.stderr)[-300:]}")
    w = RollRig(rig.tmp / "empty-handler-w8r")
    wnote = w.tmp / "recovery.txt"
    wnote.write_text(RECOVERY)
    bad, rc, said = failed_restart(w, EMPTY_HANDLER)
    if bad or rc == 0:
        problems.append(f"the planted failure with an empty handler should fail W8: {bad} {rc} {said[-200:]}")
    else:
        rc, out, err = w.go(step="W8R", extra=(str(wnote),))
        if rc == 0 or [l for l in w.record("r") if l["step"] == "W8R" and l["event"] == "recovered"]:
            problems.append(f"W8R must refuse a play whose handler block is empty, so the restart did not run: {rc} {(out + err)[-300:]}")
    d = rig.tmp / "real-p14"
    d.mkdir()
    shutil.copyfile(P14_W8, d / "w8.log")
    got = recovered(d, P14_INPUT)
    if got.returncode != 0 or STANZA not in got.stdout or "ran afterwards" not in got.stdout:
        problems.append(f"the real p14 W8 log, with its failed stanza and the forced restart after it, must be closable: {got.returncode} {(got.stdout + got.stderr)[-400:]}")
    task = recovered(d, P14_INPUT, ("task",))
    handler = recovered(d, P14_INPUT, ("handler",))
    skipped = recovered(d, P14_INPUT, ("skipped",))
    if task.returncode != 0 or task.stdout.strip() != STANZA or handler.stdout.strip() != "after" \
            or json.loads(skipped.stdout) != [TIMERS]:
        problems.append(f"the real p14 W8 log must name its failed task, the handler after it and the timers task it skipped: {task.returncode} {task.stdout!r} {handler.stdout!r} {skipped.stdout!r} {task.stderr[-200:]}")
    (d / "w8.log").write_text(re.sub(r"(?ms)^RUNNING HANDLER \[Restart the stack\].*?(?=^PLAY RECAP)", "", P14_W8.read_text()))
    got = recovered(d, P14_INPUT)
    if got.returncode == 0:
        problems.append(f"a p14 log whose handler did not run must be refused: {(got.stdout + got.stderr)[-300:]}")
    check("R.40", "a_w8_whose_forced_restart_ran_after_or_before_a_failure_is_closed_by_w8r_and_the_failure_is_kept_while_a_play_without_the_handler_is_not", problems)


FAILED_AT = "2026-12-08T20:00:04.600323385Z"
WORKS_AT = "2026-12-08T20:02:02.570114201Z"
FAILED_LINE = f"{FAILED_AT} fbx-exchange: records snapshot failed: storage: request has timed out: operation timeout (all attempts including retries) occurred after 3.75s\n"
WORKS_LINE = f"{WORKS_AT} fbx-exchange: records snapshot works again\n"


def snapshot_lines(r, lines, newest=None, epoch=None):
    def change(t):
        t = re.sub(r"(?s)SNAPSHOT_LOG_LINES:\n.*?EXCH_LOG_LINES", lambda _: "SNAPSHOT_LOG_LINES:\n" + "".join(lines) + "EXCH_LOG_LINES", t)
        if newest:
            t = re.sub(r"(?m)^(NEWEST_SNAPSHOT seq \d+ time )\S+", lambda m: m.group(1) + newest, t)
        if epoch is not None:
            t = re.sub(r"(?m)^(NEWEST_SNAPSHOT .* epoch )\d+$", lambda m: m.group(1) + str(epoch), t)
        return t
    r.host("after", "snapshots", change)


def ends_of(r, step):
    return [l["exit"] for l in r.record("r") if l["step"] == step and l["event"] == "end"]


def roll_snapshot_failed_and_recovered_is_a_breach(rig):
    problems = []
    r = RollRig(rig.tmp / "breach")
    through(r)
    snapshot_lines(r, [FAILED_LINE, WORKS_LINE])
    (r.fake / "clock").write_text("5001000\n")
    rc, out, err = r.go()
    breach = [l for l in r.record("r") if l["step"] == "F3" and l["event"] == "breach"]
    rolldir = r.config / "pilot-rollout-r"
    verdict = rolldir / "snapshots-70-verdict.txt"
    if 46 not in ends_of(r, "F3") or 0 in ends_of(r, "F3") or len(breach) != 1 or breach[0].get("last_failed_at") != FAILED_AT \
            or breach[0].get("works_again_at") != WORKS_AT or not verdict.exists() or "BREACH" not in text(verdict):
        problems.append(f"a failed snapshot followed by works again and a newer snapshot from the new process should end F3 with 46 and journal the breach: "
                        f"{ends_of(r, 'F3')} {breach} {(out + err)[-300:]}")
    body = text(r.config / "rollout-r.txt") if (r.config / "rollout-r.txt").exists() else ""
    pr = text(rolldir / "release-pr-body.txt") if (rolldir / "release-pr-body.txt").exists() else ""
    if rc != 46 or "PASS all" in out or "CLOSED all" not in out + err or 46 not in ends_of(r, "F3") or 0 not in ends_of(r, "U12"):
        problems.append(f"all should close the rollout through F3 and U12 and end with 46 and CLOSED, never PASS: {rc} {ends_of(r, 'F3')} {ends_of(r, 'U12')} {(out + err)[-300:]}")
    if "breach" not in body or FAILED_AT not in body or WORKS_AT not in body or "not a pass" not in pr or "snapshot" not in pr \
            or len([l for l in r.log().splitlines() if l.startswith("gh pr create")]) != 1:
        problems.append(f"U12's record and the release PR should name the snapshot breach, its times and not a pass: {body[-500:]} {pr}")
    rc, out, err = r.go()
    if rc != 46 or "PASS all" in out or [l for l in r.log().splitlines() if l.startswith("gh pr")]:
        problems.append(f"a rerun of a closed rollout with a breach should end 46 again, open no PR and never say PASS: {rc} {(out + err)[-200:]}")
    for label, lines, newest, epoch in (
            ("a failure with no recovery", [FAILED_LINE], None, None),
            ("a recovery and a failure after it", [FAILED_LINE, WORKS_LINE, FAILED_LINE.replace("20:00:04", "20:30:04")], None, None),
            ("a recovery whose newest snapshot is older than the failure", [FAILED_LINE, WORKS_LINE], "2026-12-08T19:59:59.000001Z", None),
            ("a recovery whose newest snapshot is from the old process", [FAILED_LINE, WORKS_LINE], None, 12),
            ("a failed line the judge cannot read", ["2026 records snapshot failed: boom\n", WORKS_LINE], None, None),
            ("a works again line before the failure", [WORKS_LINE.replace("20:02:02", "19:59:02"), FAILED_LINE.replace("records snapshot failed", "records snapshot failed again")], None, None),
            ("status lines out of time order", [FAILED_LINE.replace("20:00:04", "20:03:04"), FAILED_LINE, WORKS_LINE], None, None),
            ("a log line that names a newer snapshot from the new process", [FAILED_LINE, WORKS_LINE,
             "NEWEST_SNAPSHOT seq 1 time 2026-12-08T23:00:00.000001Z epoch 99 records snapshot\n"], "2026-12-08T19:59:59.000001Z", 12),
            ("a log line that ends the log section early", [FAILED_LINE, WORKS_LINE, "EXCH_LOG_LINES 1 snapshot\n",
             FAILED_LINE.replace("20:00:04", "20:40:04")], None, None)):
        f = RollRig(rig.tmp / ("bad-" + re.sub(r"\W+", "-", label)))
        through(f)
        snapshot_lines(f, lines, newest, epoch)
        (f.fake / "clock").write_text("5001000\n")
        rc, out, err = f.go()
        if rc != 1 or ends_of(f, "F3")[-1:] != [1] or [l for l in f.record("r") if l["event"] == "breach"] or f.began("r", "U12"):
            problems.append(f"{label}: F3 should refuse with 1, journal no breach and run nothing after: {rc} {ends_of(f, 'F3')} {(out + err)[-300:]}")
        (f.fake / "clock").write_text("5006000\n")
        rc, out, err = f.go(step="U12")
        if rc == 0 or (f.config / "rollout-r.txt").exists() or [l for l in f.log().splitlines() if l.startswith("gh pr")]:
            problems.append(f"{label}: U12 run by hand after F3 refused should refuse, write no record and open no PR: {rc} {(out + err)[-200:]}")
    g = RollRig(rig.tmp / "breach-and-restart")
    through(g)
    snapshot_lines(g, [FAILED_LINE, WORKS_LINE])
    g.host("after", "snapshots", lambda t: swap(t, "restarts=0", "restarts=1"))
    (g.fake / "clock").write_text("5001000\n")
    rc, out, err = g.go()
    if rc != 1 or ends_of(g, "F3")[-1:] != [1] or [l for l in g.record("r") if l["event"] == "breach"]:
        problems.append(f"a failed and recovered snapshot with a restart should refuse F3 with 1, no breach: {rc} {(out + err)[-200:]}")
    snapshot_lines(g, [FAILED_LINE, WORKS_LINE, f"{WORKS_AT} fbx-exchange: snapshot note EXCH started=x restarts=0\n"])
    rc, out, err = g.go(step="F3")
    if rc != 1 or [l for l in g.record("r") if l["event"] == "breach"]:
        problems.append(f"a restarts=0 inside a log line must not hide the EXCH line's restart: {rc} {(out + err)[-200:]}")
    k = RollRig(rig.tmp / "pass-then-refused")
    through(k)
    (k.fake / "clock").write_text("5001000\n")
    rc, out, err = k.go(step="F3")
    snapshot_lines(k, [FAILED_LINE])
    rc2, out2, err2 = k.go(step="F3")
    if rc != 0 or rc2 != 1:
        problems.append(f"the planted F3 refusal after a pass did not happen: {rc} {rc2} {(out2 + err2)[-200:]}")
    rc, out, err = k.go(step="U12")
    if rc == 0 or (k.config / "rollout-r.txt").exists():
        problems.append(f"U12 must refuse while F3's last end is a refusal, even after an earlier pass: {rc} {(out + err)[-200:]}")
    h = RollRig(rig.tmp / "rerun-keeps")
    through(h)
    snapshot_lines(h, [FAILED_LINE])
    (h.fake / "clock").write_text("5001000\n")
    h.go()
    first = text(h.config / "pilot-rollout-r" / "snapshots-70.txt")
    snapshot_lines(h, [FAILED_LINE, WORKS_LINE])
    rc, out, err = h.go()
    kept = [p for p in (h.config / "pilot-rollout-r").glob("snapshots-70-*.txt") if p.name != "snapshots-70-verdict.txt" and text(p) == first]
    if 46 not in ends_of(h, "F3") or len(kept) != 1:
        problems.append(f"a rerun of F3 after a refusal should keep the first evidence and end 46 on the recovered evidence: {ends_of(h, 'F3')} {[p.name for p in kept]} {(out + err)[-200:]}")
    check("R.32", "a_records_snapshot_that_failed_recovered_and_was_followed_by_a_newer_snapshot_is_a_breach_exit_46_all_closes_through_u12_and_never_passes", problems)


def later_rollout(r, later="s", later_from=None, u1=0, w8=0, sha=None, at="2099-01-01T00:00:00Z"):
    later_input = r.tmp / f"input-{later}.json"
    later_input.write_text(json.dumps({**json.loads(r.input.read_text()), "from": later_from or r.commit}))
    pinned = sha or hashlib.sha256(later_input.read_bytes()).hexdigest()
    other = "2" * 40
    lines = [{"rollout": later, "step": "pin", "event": "pinned", "time": at, "commit": other, "input_sha256": pinned}]
    for step, rc in (("U1", u1), ("W8", w8)):
        lines.append({"rollout": later, "step": step, "event": "begin", "time": at, "commit": other})
        lines.append({"rollout": later, "step": step, "event": "end", "time": at, "exit": rc})
    (r.config / f"pilot-rollout-{later}.jsonl").write_text("".join(json.dumps(l, separators=(",", ":")) + "\n" for l in lines))
    return later_input


def roll_superseded_closes_a_recovered_w8(rig):
    problems = []
    note = rig.tmp / "recovery.txt"
    note.write_text(RECOVERY)
    r = RollRig(rig.tmp / "superseded")
    bad, rc, said = failed_restart(r)
    if bad or rc == 0:
        problems.append(f"the planted failed restart should fail W8: {bad} {rc} {said[-200:]}")
    for label, setup in (("a later U1 that did not pass", lambda: later_rollout(r, u1=1)),
                         ("a later input that does not start from this commit", lambda: later_rollout(r, later_from="3" * 40)),
                         ("a later journal pinned to another input", lambda: later_rollout(r, sha="4" * 64)),
                         ("a later W8 that did not pass", lambda: later_rollout(r, w8=2)),
                         ("a later rollout pinned and run before this W8 ended", lambda: later_rollout(r, at="2000-01-01T00:00:00Z"))):
        later_input = setup()
        rc, out, err = r.go(step="superseded", extra=(str(note), "s", str(later_input)))
        if rc in (0, 47) or [l for l in r.record("r") if l["event"] == "closed"]:
            problems.append(f"superseded with {label} should be refused and journal nothing: {rc} {(out + err)[-200:]}")
    later_input = later_rollout(r)
    for label, extra in (("no file", (str(r.tmp / "missing.txt"), "s", str(later_input))), ("itself as the later rollout", (str(note), "r", str(r.input)))):
        rc, out, err = r.go(step="superseded", extra=extra)
        if rc in (0, 47) or [l for l in r.record("r") if l["event"] == "closed"]:
            problems.append(f"superseded with {label} should be refused: {rc} {(out + err)[-200:]}")
    rolldir = r.config / "pilot-rollout-r"
    kept = text(rolldir / "w8-outage.txt")
    host = r.host_state()
    rc, out, err = r.go(step="superseded", extra=(str(note), "s", str(later_input)))
    closed = [l for l in r.record("r") if l["step"] == "superseded" and l["event"] == "closed"]
    body = text(r.config / "rollout-r.txt") if (r.config / "rollout-r.txt").exists() else ""
    outage = text(rolldir / "w8-outage.txt")
    if rc != 47 or ends_of(r, "superseded")[-1:] != [47] or len(closed) != 1 or closed[0].get("budget") != "breached" or closed[0].get("by") != "s" \
            or closed[0].get("failed_task") != "Restart the stack" or closed[0].get("outstanding") != "Restart the stack" \
            or closed[0].get("handler") != "failed" or closed[0].get("skipped") != [] \
            or text(rolldir / "w8-recovery.txt") != RECOVERY or not outage.startswith(kept) or "(superseded by s)" not in outage \
            or "superseded by s" not in body or RECOVERY.strip() not in body or "not a pass" not in body or "did not complete" not in body:
        problems.append(f"superseded should exit 47, journal closed with the breached budget, the failed handler and its state, keep what was done and write the record: {rc} {closed} {outage[-200:]} {body[-300:]} {(out + err)[-200:]}")
    if r.ssh_names() or [l for l in r.log().splitlines() if l.startswith(("gh pr", "pilot-play.sh"))] or r.host_state() != host:
        problems.append(f"superseded must not touch the host or open a PR: {r.log()[-300:]}")
    rc, out, err = r.go(step="superseded", extra=(str(note), "s", str(later_input)))
    if rc in (0, 47) or len([l for l in r.record("r") if l["event"] == "closed"]) != 1:
        problems.append(f"a second superseded should be refused: {rc} {(out + err)[-200:]}")
    rc, out, err = r.go()
    if rc == 0 or [l for l in r.log().splitlines() if l.startswith("pilot-play.sh")] or r.began("r", "U7"):
        problems.append(f"all after superseded should refuse and run nothing: {rc} {(out + err)[-200:]}")
    w = RollRig(rig.tmp / "superseded-after-w8r")
    failed_restart(w)
    w.go(step="W8R", extra=(str(note),))
    rc, out, err = w.go(step="superseded", extra=(str(note), "s", str(later_rollout(w))))
    if rc in (0, 47):
        problems.append(f"superseded after W8R should be refused: W8R is the close for a host still on this release: {rc} {(out + err)[-200:]}")
    p = RollRig(rig.tmp / "superseded-w8-passed")
    run_to_w8(p)
    p.go(step="W8")
    rc, out, err = p.go(step="superseded", extra=(str(note), "s", str(later_rollout(p))))
    if rc in (0, 47):
        problems.append(f"superseded after a W8 that passed should be refused: {rc} {(out + err)[-200:]}")
    q = RollRig(rig.tmp / "superseded-p14-shape")
    failed_restart(q, FAILED_BEFORE_RESTART)
    rc, out, err = q.go(step="superseded", extra=(str(note), "s", str(later_rollout(q))))
    closed = [l for l in q.record("r") if l["step"] == "superseded" and l["event"] == "closed"]
    if rc != 47 or len(closed) != 1 or closed[0].get("failed_task") != STANZA or closed[0].get("outstanding") != STANZA \
            or closed[0].get("handler") != "after" or closed[0].get("skipped") != [TIMERS]:
        problems.append(f"superseded should close the real p14 shape, a failed task and the forced restart handler after it, naming the failed task, the handler and every skipped task: {rc} {closed} {(out + err)[-400:]}")
    check("R.33", "a_w8_whose_restart_failed_on_a_host_a_later_rollout_moved_on_is_closed_by_superseded_exit_47_never_a_pass_and_touches_nothing", problems)


def host_watcher_sees_an_exchange_restart_with_the_unit_active(rig):
    problems = []
    import time
    h = HostRig(rig.tmp / "active-reload")
    fresh = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime()) + ".000000000Z"
    h.state["containers"]["fbx-exchange-1"]["started"] = STARTED_BEFORE
    h.state["containers"]["fbx-net-1"]["pid"] = 4242
    h.state["restart"] = {"active_calls": 1000, "down_calls": 0, "old_calls": 0, "gone_calls": 0, "serves_after": 0, "new_started": fresh}
    h.save()
    h.script("warm")
    w = h.script("watch", bounds=(("watch_after_s=300", "watch_after_s=1"), ("watch_armed_max_s=1800", "watch_armed_max_s=20")))
    p = subprocess.Popen(["bash", str(w)], env=h.env(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    try:
        for _ in range(100):
            if (w.parent / "watch.pid").exists():
                break
            time.sleep(0.05)
        time.sleep(0.3)
        h.state["containers"]["fbx-exchange-1"]["started"] = fresh
        h.save()
        try:
            rc = p.wait(timeout=20)
        except subprocess.TimeoutExpired:
            os.killpg(p.pid, 9)
            rc = None
    finally:
        if p.poll() is None:
            os.killpg(p.pid, 9)
    log = text(w.parent / "watch.log")
    if rc != 0 or "EXCHANGE restarted" not in log or "WATCH timeout" in log or "WATCH end" not in log:
        problems.append(f"the watcher should end on an exchange restart while the unit stays active, not time out: {rc} {log[-300:]!r}")
    rc, out, err = h.run("facts", "r")
    serve = re.search(r"^FACT serve_seconds ([0-9.]+)$", out, re.M)
    started = re.search(r"^FACT serve_started (\S+)$", out, re.M)
    if rc != 0 or not serve or not 0 < float(serve.group(1)) < 20 or not started or started.group(1) != fresh:
        problems.append(f"facts.sh should time the exchange restarted while the unit stayed active: {rc} "
                        f"{serve.group(0) if serve else 'no serve_seconds'} {started.group(0) if started else 'no serve_started'}")
    check("H.10", "the_watcher_times_an_exchange_restarted_by_a_reload_while_the_unit_stays_active", problems)


def host_watcher_is_bounded_and_stoppable(rig):
    problems = []
    import time
    h = HostRig(rig.tmp / "bound")
    h.script("warm")
    w = h.script("watch", bounds=(("watch_armed_max_s=1800", "watch_armed_max_s=2"),))
    p = subprocess.Popen(["bash", str(w)], env=h.env(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    try:
        rc = p.wait(timeout=20)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, 9)
        rc = None
    log = text(w.parent / "watch.log")
    if rc != 0 or "WATCH timeout" not in log or (w.parent / "watch.pid").exists():
        problems.append(f"a watcher whose unit never leaves active should stop itself at watch_armed_max_s: exit {rc}, log {log[-200:]!r}")
    s = HostRig(rig.tmp / "stop")
    s.script("warm")
    w = s.script("watch")
    p = subprocess.Popen(["bash", str(w)], env=s.env(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    try:
        for _ in range(100):
            if (w.parent / "watch.pid").exists():
                break
            time.sleep(0.05)
        r = subprocess.run(["bash", str(w), "stop"], env=s.env(), capture_output=True, text=True, timeout=20)
        try:
            rc = p.wait(timeout=10)
        except subprocess.TimeoutExpired:
            rc = None
        if r.returncode != 0 or r.stdout.strip().splitlines()[-1:] != ["DONE"] or rc is None or (w.parent / "watch.pid").exists() \
                or "WATCH stopped" not in text(w.parent / "watch.log"):
            problems.append(f"watch.sh stop should end a running watcher: stop exited {r.returncode} {r.stdout[-100:]!r}, watcher {rc}")
    finally:
        if p.poll() is None:
            os.killpg(p.pid, 9)
    check("H.4", "the_watcher_stops_at_its_bound_and_on_watch_sh_stop", problems)


def host_chain_refuses_a_wide_window(rig):
    problems = []
    h = HostRig(rig.tmp / "chain")
    bound = (("chain_rows_max=100000", "chain_rows_max=50"),)
    for args, says in (((), ""), (("x1",), ""), (("0",), "chain_rows_max"), (("1",), "chain_rows_max"), (("200",), "chain_rows_max")):
        rc, out, err = h.run("chain", *args, bounds=bound)
        if rc == 0 or out.rstrip().endswith("DONE") or says not in out + err:
            problems.append(f"chain.sh {list(args)} with the journal head at 300 and a 50-row window should refuse{' naming ' + says if says else ''}: {rc} {(out + err)[-160:]}")
    if "chain_rows_max=100000" not in (AWS / "rollout" / "host" / "chain.sh").read_text():
        problems.append("chain.sh does not name its window chain_rows_max=100000")
    check("H.5", "chain_sh_refuses_a_missing_start_or_a_span_over_its_window", problems)


def host_record_follows_a_changed_order(rig):
    problems = []
    h = HostRig(rig.tmp / "changed")
    row = lambda seq, kind, **body: json.dumps({"seq": seq, "kind": kind, "account": "aa", "body": body})
    h.state["tx"] = {"SELECT line FROM journal": "\n".join((
        row(10, "order_accepted", tif="gtc", lots=50), row(11, "order_accepted", tif="gtc", lots=40), row(12, "order_accepted", tif="gtc", lots=30),
        row(13, "order_modified", order=10, lots=20), row(14, "order_replaced", order=11, lots=70, price=1), row(15, "fill", order=14, lots=5),
        row(16, "order_replaced", order=12, lots=9, price=1), row(17, "order_cancelled", order=16))),
        "encode(account": "aa|id-1|open", "FROM identities i": "id-1|other"}
    h.save()
    rc, out, err = h.run("record")
    if rc != 0 or "OPEN_GTC_ORDERS total 2 tester 2 tester_order_ids [10, 14] tester_open_lots 85 " not in out:
        problems.append(f"record.sh should follow a changed order: its size after a modify, its new number after a replace: {rc} {[l for l in out.splitlines() if 'ORDERS' in l or 'UNHANDLED' in l]} {err[-200:]}")
    check("H.14", "record_sh_follows_an_order_a_user_changed", problems)


def host_record_on_a_fresh_host(rig):
    problems = []
    h = HostRig(rig.tmp / "fresh")
    h.state["containers"]["fbx-kratos-1"] = {}
    h.state["tx"] = {"'J_HEAD '": "J_HEAD 0 count 0", "'J_GEN '": "J_GEN none", "'SEG '": "SEG 0 max_last 0", "'WALK through '": "WALK through 0 breach NULL",
                     "'REFINERY '": "REFINERY 21", "'KRATOS_SESSIONS active '": "KRATOS_SESSIONS active 0 total 0 identities_with_active 0",
                     "'NOW '": "NOW 1765300000", "'KRATOS_IDENTITIES '": "KRATOS_IDENTITIES 0"}
    h.save()
    rc, out, err = h.run("record")
    for want in ("KRATOS_IDENTITIES total 0", "KEYSTORE_ACCOUNTS total 0", "OPEN_GTC_ORDERS total 0", "TESTER_ACCOUNTS_WITH_OPEN_ORDERS 0"):
        if want not in out:
            problems.append(f"record.sh on a host with no order, account or identity should print {want!r}: {rc} {(out + err)[-200:]}")
    if rc != 0 or out.rstrip().splitlines()[-1:] != ["DONE"]:
        problems.append(f"record.sh on a fresh host should finish with DONE: {rc} {(out + err)[-200:]}")
    rc, out, err = h.run("sessions")
    if rc != 0 or "KRATOS_IDENTITIES 0" not in out or "KRATOS_IDENTITY " in out or out.rstrip().splitlines()[-1:] != ["DONE"]:
        problems.append(f"sessions.sh on a fresh host should print zero identities and DONE: {rc} {(out + err)[-200:]}")
    h.state["tx"]["encode(account"] = "FAIL"
    h.save()
    rc, out, err = h.run("record")
    if rc == 0 or out.rstrip().endswith("DONE"):
        problems.append(f"record.sh with the account query failing should exit non-zero without DONE: {rc}")
    check("H.6", "record_and_sessions_print_zero_on_a_fresh_host_and_fail_on_a_failed_query", problems)


def host_record_with_the_walk_far_behind(rig):
    problems = []
    h = HostRig(rig.tmp / "walk-behind")
    h.state["containers"]["fbx-kratos-1"] = {}
    base = {"'J_GEN '": "J_GEN 14640d6f", "'SEG '": "SEG max_last 11514909", "'WALK through '": "WALK through 9545513 breach NULL",
            "'REFINERY '": "REFINERY 27", "'KRATOS_SESSIONS active '": "KRATOS_SESSIONS active 0 total 0 identities_with_active 0",
            "'NOW '": "NOW 1765300000", "'KRATOS_IDENTITIES '": "KRATOS_IDENTITIES 0"}
    for head, ok in (("J_HEAD 11514909 count unproven beyond 9545513 tail 200000 of 200000", True),
                     ("J_HEAD 11514909 count unproven beyond 9545513 tail 199999 of 200000", True),
                     ("J_HEAD 11514909 count unproved-prefix", False)):
        h.state["tx"] = {"'J_HEAD '": head, **base}
        h.save()
        rc, out, err = h.run("record")
        done = rc == 0 and out.rstrip().splitlines()[-1:] == ["DONE"] and head in out
        if done != ok:
            problems.append(f"record.sh with {head!r} should {'print it and finish with DONE' if ok else 'fail without DONE'}: {rc} {(out + err)[-200:]}")
    check("H.15", "record_sh_gives_the_head_when_the_archive_walk_is_far_behind_and_fails_an_unproved_prefix", problems)


def roll_host_scripts_are_files(rig):
    problems = []
    d = AWS / "rollout"
    want = ["record", "settings", "pgstate", "sessions", "snapshots", "chain", "facts", "backup", "prepull", "disk", "feedback-count", "warm", "watch", "full_replay", "prune", "archive"]
    for name in want:
        p = d / "host" / f"{name}.sh"
        if not p.is_file():
            problems.append(f"{p.name} is missing")
            continue
        body = p.read_text()
        if re.search(r"^\s*#(?!!)", body, re.M) or re.search(r"\s#\s", body.replace("'#'", "")):
            problems.append(f"{p.name} has a comment")
        r = subprocess.run(["bash", "-n", str(p)], capture_output=True, text=True)
        if r.returncode != 0:
            problems.append(f"{p.name} does not parse: {r.stderr[-100:]}")
        if re.search(r"\b(?!127\.0\.0\.1\b)\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}\b|@[a-z0-9-]+\.[a-z]{2,}|\b\d{12}\b|\.pem|try-host-ssh", body):
            problems.append(f"{p.name} holds an address, account id or key path")
    for gone in ("follow", "catchup"):
        if (d / "host" / f"{gone}.sh").exists():
            problems.append(f"{gone}.sh is still there though no step compares what it collects")
    for name in ("compare.py", "routes.py", "routes.json", "required.py"):
        if not (d / name).is_file():
            problems.append(f"rollout/{name} is missing")
    check("R.15", "the_host_scripts_are_repo_files_with_no_comment_address_or_key_path", problems)


P13_FROM = "8103059d1d494dbdb692dd09c3076c2dfed83937"
P14_INPUT = AWS / "rollout" / "inputs" / "p14-20261213.json"
P14_FROM = "6795c4921d2b365fda53ed36d54bd0cf5b59b7b5"
P14_CHANGED = ["The stack's unit", "The script that makes the secrets", "The stack's settings", "The script that wipes the host's state",
               "The smoke and reset scripts", "The recovery directory", "The recovery scripts (docs/pilot-runbook.md, Recovery)",
               "The owner's age recipients for the sealed secrets copy", "The database backup cipher pass, made on the host once",
               "The backup and sealing units", "The stack's files", "The backup and sealing timers run with the stack", "Restart the stack"]
P14_HANDLERS = ("Restart the stack",)
P14_SETTINGS = ["FBX_POSTGRES_IMAGE", "FBX_DATABASE_BACKUP_BUCKET", "FBX_DATABASE_BACKUP_REGION", "FBX_DATABASE_BACKUP_ENDPOINT", "FBX_DATA_DIR"]
P14_ACCOUNT_OPEN_MAX = 20
P14_BACKUP_SHA = "b7b7b7b7b7b7b7b7"
P14_PILOT_BACKUP_SHA = "c8c8c8c8c8c8c8c8"


def play_names():
    import yaml
    play = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())[0]

    def expand(tasks):
        found = []
        for task in tasks:
            imported = task.get("ansible.builtin.import_tasks")
            found += expand(yaml.safe_load((AWS / "ansible" / imported).read_text())) if imported else [task]
        return found
    return expand(play["tasks"]), play.get("handlers") or []


def p14_host(phase, text, name):
    if name == "facts":
        if phase == "before":
            text = re.sub(r"(?m)^FACT image FBX_POSTGRES_IMAGE=.*\n", "", text)
            text = swap(text, "FACT identity_migrations 1,9", "FACT identity_migrations 1,9,10")
        return text
    if name != "settings":
        if phase == "after" and name == "pgstate":
            return swap(text, "REFINERY 18,19,20,21", "REFINERY 18,19,20,22,23")
        return text
    text = swap(text, "VALUE FBX_ACCOUNT_OPEN_MAX - -", f"VALUE FBX_ACCOUNT_OPEN_MAX {P14_ACCOUNT_OPEN_MAX} {P14_ACCOUNT_OPEN_MAX}")
    if phase == "before":
        text = swap(text, "SET FBX_OPEN_REGISTRATION 0", "SET FBX_OPEN_REGISTRATION 2")
        for f in ("compose.backup.yaml", "compose.pilot-backup.yaml"):
            text = swap(text, f"FILE_SHA {f} {FILES[f]}", f"FILE_SHA {f} -")
        return text
    text = swap(text, "HOST_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION", f"HOST_ENV_NAMES FBX_A,FBX_B,{','.join(P14_SETTINGS[:4])}")
    text = swap(text, "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION,FBX_LISTEN", "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_DATA_DIR,FBX_LISTEN")
    for setting in P14_SETTINGS:
        text = swap(text, f"SET {setting} 0", f"SET {setting} 1")
    text = swap(text, f"FILE_SHA compose.yaml {FILES['compose.yaml']}", "FILE_SHA compose.yaml 2222222222222222")
    text = swap(text, f"FILE_SHA compose.pilot.yaml {FILES['compose.pilot.yaml']}", "FILE_SHA compose.pilot.yaml 6666666666666666")
    text = swap(text, "FILE_SHA compose.pilot-identity.yaml 7e57ab1e55667788", f"FILE_SHA compose.pilot-identity.yaml {FILES['compose.pilot-identity.yaml']}")
    text = swap(text, f"FILE_SHA compose.backup.yaml {FILES['compose.backup.yaml']}", f"FILE_SHA compose.backup.yaml {P14_BACKUP_SHA}")
    text = swap(text, f"FILE_SHA compose.pilot-backup.yaml {FILES['compose.pilot-backup.yaml']}", f"FILE_SHA compose.pilot-backup.yaml {P14_PILOT_BACKUP_SHA}")
    return swap(text, f"FILE_SHA fbx-pilot.service {FILES['fbx-pilot.service']}", "FILE_SHA fbx-pilot.service e9e9e9e9e9e9e9e9")


def p14_play():
    play = "PLAY [The pilot site] ***\n" + "".join(f"{'RUNNING HANDLER' if n in P14_HANDLERS else 'TASK'} [{n}] ***\nchanged: [pilot]\n" for n in P14_CHANGED)
    return play + f"TASK [Anything unchanged] ***\nok: [pilot]\nPLAY RECAP ***\npilot : ok=70 changed={len(P14_CHANGED)} unreachable=0 failed=0 skipped=14 rescued=0 ignored=0\n"


def p14_rig(tmp, name, spec=None):
    r = RollRig(tmp / name)
    (r.repo / "pilot-release").write_text(P14_FROM + "\n")
    (r.repo / "compose.pilot-backup.yaml").write_text("services:\n  postgres:\n    image: ${FBX_POSTGRES_IMAGE}\n")
    (r.repo / "fbx-pilot.service").write_text("[Service]\nExecStart=/usr/bin/docker compose -p fbx -f compose.yaml -f compose.backup.yaml -f compose.pilot-backup.yaml up -d --no-build --remove-orphans\n")
    r.git("add", "-A")
    r.git("commit", "-qm", "the p14 release")
    r.git("push", "-q", "origin", "main")
    r.commit = r.git("rev-parse", "HEAD").strip()
    (r.fake / "gh.json").write_text(json.dumps(evidence(sha=r.commit)))
    r.input.write_text(json.dumps({**(spec or json.loads(P14_INPUT.read_text())), "from": P14_FROM}))
    (r.fake / "play-output").write_text(p14_play())
    (r.fake / f"no-tag-fbx-postgres-{P14_FROM}").touch()
    for phase in ("before", "after"):
        for file, content in canned(phase, r.commit).items():
            for repo in REPO_VARS:
                content = content.replace(digest(repo, FROM_SHA), digest(repo, P14_FROM))
            (r.fake / "host" / phase / f"{file}.txt").write_text(p14_host(phase, content, file))
    (r.fake / "host" / "after" / "facts.txt").write_text(host_facts(tmp / f"{name}-facts", r.commit))
    return r


OLD_HOST_FIXTURE = ROOT / "check" / "fixtures" / "rollout-p14-old-host"
FIXTURE_TOKENS = {"fbx-exchange": "a1" * 32, "fbx-minio": "b2" * 32, "fbx-chrony": "c3" * 32, "fbx-front": "d4" * 32}


def p14_old_host_files(commit):
    files = {}
    for path in sorted(OLD_HOST_FIXTURE.glob("*.txt")):
        text = path.read_text()
        for repo, token in FIXTURE_TOKENS.items():
            text = text.replace(token, digest(repo, commit)[len("sha256:"):])
        if path.name == "facts.txt":
            text = swap(text, "FACT identity_migrations", f"FACT visitor_counter active\nFACT journal_rules {TEST_GEN}:test\nFACT ambiguous_not_paid 0\nFACT identity_migrations")
            text = f"FACT exchange_id {'a' * 64}\nFACT exchange_observed 2026-12-11T06:21:00.000000000Z\n" + text
        files[path.name] = text
    return files


def p14_old_host_after(before, frm, to):
    def swap_all(text, old, new):
        if old not in text:
            raise AssertionError(f"{old!r} is not in the old-host record")
        return text.replace(old, new)

    old = lambda repo: digest(repo, frm)
    new = lambda repo: digest(repo, to)
    registry = lambda text: text.replace("000000000000.dkr.ecr.us-east-1.amazonaws.com", REGISTRY)
    after = {}
    f = registry(before["facts.txt"])
    for repo in REPO_VARS:
        f = f.replace("@" + old(repo), "@" + new(repo))
    f = swap_all(f, "FACT lease 17|fbx-exchange-1-00000000", "FACT lease 18|fbx-exchange-1-00000000")
    f = swap_all(f, "FACT watch_done 0", "FACT watch_done 1")
    f = swap_all(f, f"FACT exchange_id {'a' * 64}", f"FACT exchange_id {'b' * 64}")
    f = swap_all(f, "FACT exchange_observed 2026-12-11T06:21:00.000000000Z", "FACT exchange_observed 2026-12-12T17:31:00.000000000Z")
    f = swap_all(f, "FACT exchange_config 1f2e3d4c5b6a7988", "FACT exchange_config 8a97b6c5d4e3f2a1")
    f = swap_all(f, "FACT started fbx-postgres-1 2026-12-11T06:20:30.000000000Z", "FACT started fbx-postgres-1 2026-12-12T17:29:59.000000000Z")
    f = swap_all(f, "FACT exchange_started 2026-12-11T06:20:34.203145097Z",
                 "FACT exchange_started 2026-12-12T17:30:00.000000000Z")
    f = swap_all(f, "FACT exchange_listening", "FACT serve_seconds 3.60\nFACT serve_started 2026-12-12T17:30:00.000000000Z\nFACT exchange_listening")
    f = swap_all(f, "FACT image FBX_FRONT_IMAGE=", "FACT image FBX_POSTGRES_IMAGE=" + REGISTRY + "/fbx-postgres@" + new("fbx-postgres") + "\nFACT image FBX_FRONT_IMAGE=")
    f = swap_all(f, "FACT running fbx-postgres-1 postgres:17.6 yes",
                 "FACT running fbx-postgres-1 " + REGISTRY + "/fbx-postgres@" + new("fbx-postgres") + " yes")
    after["facts.txt"] = f
    r = registry(before["record.txt"])
    for repo in REPO_VARS:
        r = r.replace("@" + old(repo), "@" + new(repo))
    r = swap_all(r, "J_HEAD 4692523 count 4692523", "J_HEAD 4692923 count 4692923")
    after["record.txt"] = r
    p = registry(before["pgstate.txt"])
    for repo in REPO_VARS:
        p = p.replace("@" + old(repo), "@" + new(repo))
    p = swap_all(p, "J_HEAD 4692420", "J_HEAD 4692920")
    p = swap_all(p, "LEASE 17|fbx-exchange-1-00000000", "LEASE 18|fbx-exchange-1-00000000")
    p = swap_all(p, "REFINERY 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21",
                 "REFINERY 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23")
    after["pgstate.txt"] = p
    s = before["settings.txt"]
    s = swap_all(s, "FBX_TERMS_COMPOSE,FBX_UID",
                 "FBX_TERMS_COMPOSE,FBX_UID,FBX_POSTGRES_IMAGE,FBX_DATABASE_BACKUP_BUCKET,FBX_DATABASE_BACKUP_REGION,FBX_DATABASE_BACKUP_ENDPOINT")
    s = swap_all(s, ",FBX_LISTEN,", ",FBX_DATA_DIR,FBX_LISTEN,")
    for name in ("FBX_POSTGRES_IMAGE", "FBX_DATABASE_BACKUP_BUCKET", "FBX_DATABASE_BACKUP_REGION", "FBX_DATABASE_BACKUP_ENDPOINT", "FBX_DATA_DIR"):
        s = swap_all(s, f"SET {name} 0", f"SET {name} 1")
    s = swap_all(s, "VALUE_HOST FBX_POSTGRES_IMAGE \n", "VALUE_HOST FBX_POSTGRES_IMAGE " + REGISTRY + "/fbx-postgres@" + new("fbx-postgres") + "\n")
    s = swap_all(s, "VALUE_HOST FBX_DATABASE_BACKUP_BUCKET \n", "VALUE_HOST FBX_DATABASE_BACKUP_BUCKET fbx-pilot-database-backup-000000000000-us-west-2-an\n")
    s = swap_all(s, "VALUE_HOST FBX_DATABASE_BACKUP_REGION \n", "VALUE_HOST FBX_DATABASE_BACKUP_REGION us-west-2\n")
    s = swap_all(s, "VALUE_HOST FBX_DATABASE_BACKUP_ENDPOINT \n", "VALUE_HOST FBX_DATABASE_BACKUP_ENDPOINT s3.us-west-2.amazonaws.com\n")
    s = swap_all(s, "VALUE_EXCH FBX_DATA_DIR \n", "VALUE_EXCH FBX_DATA_DIR /var/lib/fbx\n")
    s = swap_all(s, "FILE_SHA compose.yaml 398493487e952623", "FILE_SHA compose.yaml 1111111111111111")
    s = swap_all(s, "FILE_SHA compose.pilot.yaml 0f76f2a980a4a9c3", "FILE_SHA compose.pilot.yaml 5555555555555555")
    s = swap_all(s, "FILE_SHA compose.backup.yaml -", "FILE_SHA compose.backup.yaml b7b7b7b7b7b7b7b7")
    s = swap_all(s, "FILE_SHA compose.pilot-backup.yaml -", "FILE_SHA compose.pilot-backup.yaml c8c8c8c8c8c8c8c8")
    s = swap_all(s, "FILE_SHA fbx-pilot.service 2f7808f25d4b2cf0", "FILE_SHA fbx-pilot.service e9e9e9e9e9e9e9e9")
    s = swap_all(s, "compose.pilot-identity.yaml $FBX_TERMS_COMPOSE",
                 "compose.pilot-identity.yaml -f compose.backup.yaml -f compose.pilot-backup.yaml $FBX_TERMS_COMPOSE")
    s = swap_all(s, "LEASE 17|fbx-exchange-1-00000000|", "LEASE 18|fbx-exchange-1-00000000|")
    after["settings.txt"] = s
    se = swap_all(before["sessions.txt"], "NOW 1797094780", "NOW 1797098380")
    after["sessions.txt"] = se
    sn = registry(before["snapshots.txt"])
    for repo in REPO_VARS:
        sn = sn.replace("@" + old(repo), "@" + new(repo))
    sn = swap_all(sn, "HEAD 4692237", "HEAD 4692923")
    sn = swap_all(sn, "NEWEST_SNAPSHOT seq 4678211 time 2026-12-12T16:01:00.132694Z epoch 17",
                  "NEWEST_SNAPSHOT seq 4692823 time 2026-12-12T17:30:00.037745Z epoch 18")
    sn = swap_all(sn, "EXCH started=2026-12-11T06:20:34.203145097Z restarts=0",
                  "EXCH started=2026-12-12T17:30:00.000000000Z restarts=0")
    after["snapshots.txt"] = sn
    after["chain.txt"] = before["chain.txt"]
    after["disk.txt"] = before["disk.txt"]
    after["feedback-count.txt"] = before["feedback-count.txt"]
    return after


def p14_old_host_rig(tmp, name, spec=None):
    r = RollRig(tmp / name)
    phase = r.repo / "ansible" / "pilot-phase.yml"
    phase.write_text("".join(ln + "\n" for ln in phase.read_text().splitlines() if "FBX_DATABASE_BACKUP_" not in ln))
    r.git("add", "-A")
    r.git("commit", "-qm", "the release before the fifth image")
    r.git("push", "-q", "origin", "main")
    r.commit = r.git("rev-parse", "HEAD").strip()
    frm = r.commit
    (r.repo / "compose.pilot-backup.yaml").write_text("services:\n  postgres:\n    image: ${FBX_POSTGRES_IMAGE}\n")
    (r.repo / "fbx-pilot.service").write_text(
        "[Service]\nExecStart=/usr/bin/docker compose -p fbx -f compose.yaml -f compose.backup.yaml -f compose.pilot-backup.yaml up -d --no-build --remove-orphans\n")
    (r.repo / "ansible" / "pilot-phase.yml").write_text(
        "FBX_DATABASE_BACKUP_BUCKET=x\nFBX_DATABASE_BACKUP_REGION=x\nFBX_DATABASE_BACKUP_ENDPOINT=x\n")
    (r.root / "deploy" / "compose.yaml").write_text("services:\n  exchange:\n    environment:\n      FBX_DATA_DIR: ${FBX_DATA_DIR}\n")
    (r.root / "deploy" / "compose.backup.yaml").write_text("services:\n  postgres:\n    image: ${FBX_POSTGRES_IMAGE}\n")
    (r.repo / "pilot-release").write_text(frm + "\n")
    r.git("add", "-A")
    r.git("commit", "-qm", "the p14 target release")
    r.git("push", "-q", "origin", "main")
    r.commit = r.git("rev-parse", "HEAD").strip()
    (r.fake / "gh.json").write_text(json.dumps(evidence(sha=r.commit)))
    r.input.write_text(json.dumps({**(spec or json.loads(P14_INPUT.read_text())), "from": frm}))
    (r.fake / "play-output").write_text(p14_play())
    (r.fake / f"no-tag-fbx-postgres-{frm}").touch()
    before = p14_old_host_files(frm)
    for file, content in before.items():
        (r.fake / "host" / "before" / file).write_text(content)
    (r.fake / "host" / "before" / "backup.txt").write_text(
        "BACKUP_PLAN previous /var/backups/fbx-p13-00000000/journal-rows-from-4692827.copy last 4692827 from 4692827 head 4692829 previous_matches yes\n"
        "BACKUP_CHECK identity_dump ok tables 7\nBACKUP_CHECK kratos_dump ok tables 9\n"
        "BACKUP_CHECK journal_rows_first ok seq 4692828 prev_matches yes\nBACKUP_CHECK function_saved ok lines 171\n"
        "BACKUP_CHECK lease_unchanged ok\nBACKUP_CHECK restarts_unchanged ok\n"
        "BACKUP_DONE dir /var/backups/fbx-r first 4692828 last 4692829 rows 2 seconds 31.7\nDONE\n")
    (r.fake / "host" / "before" / "prepull.txt").write_text(
        "".join(f"PULL rc=0 1.3 s {REGISTRY}/{repo}@{digest(repo, r.commit)} present=1\n" for repo in REPO_VARS) + "DONE\n")
    after = p14_old_host_after(before, frm, r.commit)
    for file, content in after.items():
        (r.fake / "host" / "after" / file).write_text(content)
    r.frm = frm
    return r


def roll_p14_probe_a_four_image_release_before_the_fifth(rig):
    problems = []
    r = p14_old_host_rig(rig.tmp, "old-probe")
    rc, out, err = r.go(step="probe")
    names = ("facts", "disk", "feedback-count", "settings", "snapshots", "sessions", "pgstate", "record", "chain", "backup")
    if rc != 0 or any(f"PROBE {name} PASS" not in out for name in names):
        problems.append(f"the probe must pass a host on a four-image release, with the fifth image and the backup settings absent: {rc} {(out + err)[-600:]}")
    facts = (r.fake / "host" / "before" / "facts.txt").read_text()
    settings = (r.fake / "host" / "before" / "settings.txt").read_text()
    required = r.repo / "rollout" / "required.py"
    for mode, text, says in (
            ("facts", facts, ["FBX_POSTGRES_IMAGE"]),
            ("settings", settings, ["FBX_POSTGRES_IMAGE", "FBX_DATABASE_BACKUP_BUCKET", "FBX_DATABASE_BACKUP_REGION",
                                    "FBX_DATABASE_BACKUP_ENDPOINT", "FBX_DATA_DIR", "compose.backup.yaml", "compose.pilot-backup.yaml"])):
        x = subprocess.run([sys.executable, "-I", str(required), mode], input=text, capture_output=True, text=True, timeout=60)
        missing = [s for s in says if s not in x.stdout]
        if x.returncode == 0 or missing:
            problems.append(f"the four-image record judged after the rollout must fail naming {missing or says}: {x.returncode} {x.stdout[-300:]}")
    five = p14_host("after", canned("after", r.commit)["settings"], "settings")
    five = swap(five, "VALUE_HOST FBX_DATABASE_BACKUP_REGION us-west-2", "VALUE_HOST FBX_DATABASE_BACKUP_REGION -")
    five_facts = "\n".join(ln for ln in host_facts(rig.tmp / "five-facts", r.commit).splitlines() if not ln.startswith("FACT image FBX_POSTGRES_IMAGE=")) + "\n"
    for mode, text, says in (("settings", five, "FBX_DATABASE_BACKUP_REGION"), ("facts", five_facts, "FBX_POSTGRES_IMAGE")):
        for args in ([mode, "--release", r.commit], [mode]):
            x = subprocess.run([sys.executable, "-I", str(required), *args], input=text, capture_output=True, text=True, timeout=60)
            if x.returncode == 0 or says not in x.stdout:
                problems.append(f"a five-image record missing {says} must fail required.py {args}: {x.returncode} {x.stdout[-250:]}")
    check("P.2", "the_probe_judges_a_four_image_host_by_the_release_it_runs_and_an_after_host_by_the_target", problems)


def roll_p14_path_from_a_four_image_host(rig):
    problems = []
    r = p14_old_host_rig(rig.tmp, "old-path")
    rc, out, err = r.go(step="probe")
    if rc != 0:
        problems.append(f"the probe refused the host before the rollout: {rc} {(out + err)[-500:]}")
    bad = advance(r, "W8")
    if bad:
        problems.append(f"a step before W8 refused the four-image host: {bad}")
    else:
        rc, out, err = r.go(step="U7")
        if rc != 0:
            problems.append(f"U7 refused a correct after-state: {rc} {(out + err)[-600:]}")
    check("R.39", "p14_from_a_four_image_host_probes_runs_u1_to_w8_and_passes_u7_on_the_target", problems)


def host_facts_reports_the_postgres_image_whatever_its_registry(rig):
    problems = []
    h = HostRig(rig.tmp / "old-postgres")
    env = h.tmp / "opt" / "fbx" / "host.env"
    env.write_text("".join(ln + "\n" for ln in env.read_text().splitlines() if not ln.startswith("FBX_POSTGRES_IMAGE=")))
    h.state["containers"]["fbx-postgres-1"] = {"ref": "postgres:17.6", "id": "sha256:p1"}
    h.state["images"]["postgres:17.6"] = "sha256:p1"
    h.save()
    rc, out, err = h.run("facts", "r")
    want = "FACT running fbx-postgres-1 postgres:17.6 yes"
    if rc != 0 or want not in out.splitlines() or out.rstrip().splitlines()[-1:] != ["DONE"]:
        problems.append(f"facts.sh must report the running postgres image even when host.env does not name its registry: {rc} {out[-400:]} {err[-200:]}")
    x = subprocess.run([sys.executable, "-I", str(AWS / "rollout" / "required.py"), "facts", "--release", P14_FROM],
                       input=out, capture_output=True, text=True, timeout=60)
    if x.returncode != 0 or x.stdout.strip() != "ok":
        problems.append(f"a four-image release's facts with the running postgres image must pass required.py: {x.returncode} {x.stdout[-300:]}")
    check("H.11", "facts_names_the_running_postgres_image_whatever_registry_its_container_comes_from", problems)


REHEARSAL_RAILS = [{"minimum": "10000", "rail": "BTC/bitcoin-testnet4", "token": None}, {"minimum": "0", "rail": "ETH/ethereum-sepolia", "token": None},
                   {"minimum": "0", "rail": "USDT/ethereum-sepolia", "token": "0x" + "ab" * 20}]


def journal_line(gen, kind, body, seq=1):
    return json.dumps({"account": None, "body": body, "fmt": 2, "gen": gen, "kind": kind, "prev": "0" * 64, "seq": seq,
                       "time": "2026-11-26T00:00:00.000000Z"}, separators=(",", ":"), sort_keys=True)


def journal_facts(tmp, rows):
    h = HostRig(tmp)
    h.state["journal"]["rows"] = rows
    h.save()
    rc, out, err = h.run("facts", "r")
    lines = out.splitlines()
    rules = [ln[len("FACT journal_rules "):] for ln in lines if ln.startswith("FACT journal_rules ")]
    count = [ln[len("FACT ambiguous_not_paid "):] for ln in lines if ln.startswith("FACT ambiguous_not_paid ")]
    return rc, out + err, rules, count


def host_facts_class_each_generation_by_its_first_record_as_the_checker_does(rig):
    import contextlib
    import io
    problems = []
    sys.path.insert(0, str(ROOT / "check"))
    import journal_lines
    vectors = ROOT / "crates" / "fbx-journal" / "tests"
    n = 0
    for path in sorted(vectors.glob("record_lines*.json")):
        doc = json.loads(path.read_text())
        if isinstance(doc, dict) and "journals" not in doc:
            continue
        journals = [{"lines": doc}] if isinstance(doc, list) else doc["journals"]
        for k, journal in enumerate(journals):
            items = journal["lines"]
            replayed = journal_lines.Journal(f"{path.name} {k}")
            with contextlib.redirect_stdout(io.StringIO()):
                journal_lines.run(replayed, items)
            rows = [[json.loads(it["line"])["gen"], it["line"]] for it in items]
            order = list(dict.fromkeys(g for g, _ in rows))
            want = ",".join(f"{g}:{'pilot' if replayed.generations[g].mainnet else 'test'}" if g in replayed.generations else f"{g}:unknown" for g in order)
            rc, said, rules, count = journal_facts(rig.tmp / f"vector-{n}", rows)
            n += 1
            if rc != 0 or rules != [want]:
                problems.append(f"{path.name} journal {k}: facts.sh should class its generations as journal_lines.py does, {want}, not {rules}: {rc} {said[-200:]}")
    if n < 5:
        problems.append(f"only {n} vector journals were read")
    a, b = "a1" * 16, "b2" * 16
    pilot_launch = journal_line(a, "launch", {"pilot_rules": True, "rails": REHEARSAL_RAILS})
    for label, rows, want in (
            ("a line that is not JSON", [[a, "not json"]], f"{a}:unknown"),
            ("a first record that starts no generation", [[a, journal_line(a, "balance", {})]], f"{a}:unknown"),
            ("a first record of another generation", [[a, journal_line(b, "launch", {"rails": REHEARSAL_RAILS})]], f"{a}:unknown"),
            ("a recovery whose parent is not before it", [[a, journal_line(a, "region_loss_recovery", {"parent_gen": b, "parent_seq": 1})]], f"{a}:unknown"),
            ("pilot_rules on rails outside the rehearsal sets", [[a, journal_line(a, "launch", {"pilot_rules": True, "rails": REHEARSAL_RAILS[:2]})]], f"{a}:test"),
            ("a newest generation with no start record", [[a, journal_line(a, "launch", {"rails": REHEARSAL_RAILS})], [b, journal_line(b, "balance", {}, seq=2)]],
             f"{a}:test,{b}:unknown"),
            ("a generation started twice", [[a, journal_line(a, "launch", {"rails": REHEARSAL_RAILS})], [a, journal_line(a, "format_upgrade", {"rails": REHEARSAL_RAILS}, seq=2)]],
             f"{a}:unknown"),
            ("a recovery of a pilot-rules generation", [[a, pilot_launch], [b, journal_line(b, "region_loss_recovery", {"parent_gen": a, "parent_seq": 1}, seq=2)]],
             f"{a}:pilot,{b}:pilot")):
        rc, said, rules, count = journal_facts(rig.tmp / f"case-{len(problems)}-{abs(hash(label))}", rows)
        if rc != 0 or rules != [want]:
            problems.append(f"{label}: facts.sh should report journal_rules {want}, never test for what it cannot class: {rules} {rc} {said[-200:]}")
    resolved = lambda gen, seq, outcome: [gen, journal_line(gen, "attempt_resolved", {"outcome": outcome}, seq=seq)]
    rows = [[a, pilot_launch], resolved(a, 2, "not_paid"), resolved(a, 3, "paid"), resolved(a, 4, "not_paid"),
            [b, journal_line(b, "launch", {"rails": REHEARSAL_RAILS}, seq=5)], resolved(b, 6, "not_paid")]
    rc, said, rules, count = journal_facts(rig.tmp / "count", rows)
    if rc != 0 or rules != [f"{a}:pilot,{b}:test"] or count != ["2"]:
        problems.append(f"facts.sh should count the not_paid resolutions in pilot-rules generations only, 2: {rules} {count} {rc} {said[-200:]}")
    rc, said, rules, count = journal_facts(rig.tmp / "test-only", [[b, journal_line(b, "launch", {"rails": REHEARSAL_RAILS})]])
    if rc != 0 or rules != [f"{b}:test"] or count != ["0"]:
        problems.append(f"a test-rules journal should give journal_rules {b}:test and ambiguous_not_paid 0: {rules} {count} {rc} {said[-200:]}")
    rc, said, rules, count = journal_facts(rig.tmp / "empty", [])
    x = subprocess.run([sys.executable, "-I", str(AWS / "rollout" / "required.py"), "facts"], input=said, capture_output=True, text=True, timeout=60)
    if rc != 0 or rules != [""] or x.returncode == 0 or "FACT journal_rules is empty" not in x.stdout:
        problems.append(f"an empty journal table should give an empty journal_rules, which required.py refuses: {rules} {rc} {x.stdout[-200:]}")
    facts = host_facts(rig.tmp / "required", COMMIT)
    good = subprocess.run([sys.executable, "-I", str(AWS / "rollout" / "required.py"), "facts"], input=facts, capture_output=True, text=True, timeout=60)
    if good.returncode != 0:
        problems.append(f"required.py should accept facts.sh's output on a test-rules host: {good.stdout[-200:]}")
    for key in ("FACT journal_rules", "FACT ambiguous_not_paid"):
        bad = "".join(ln + "\n" for ln in facts.splitlines() if not ln.startswith(key + " "))
        x = subprocess.run([sys.executable, "-I", str(AWS / "rollout" / "required.py"), "facts"], input=bad, capture_output=True, text=True, timeout=60)
        if x.returncode == 0 or f"{key} is missing" not in x.stdout:
            problems.append(f"required.py should refuse facts without {key}: {x.returncode} {x.stdout[-200:]}")
    check("H.12", "facts_classes_each_generation_by_its_first_record_as_journal_lines_does_and_counts_ambiguous_not_paid_in_pilot_rules_ones", problems)


REPLAY_IMAGE = f"{REGISTRY}/fbx-exchange@{digest('fbx-exchange', COMMIT)}"
REPLAY_SCRATCH = f"fbx_replay_{COMMIT[:12]}"
REPLAY_ROLE = f"{REPLAY_SCRATCH}_reader"
REPLAY_SIZE, REPLAY_WAL = 4096000, 1024000
REPLAY_FREE_KB = 3 * (REPLAY_SIZE + REPLAY_WAL) // 1024


def replay_host(tmp, behaviour="ok", **plants):
    h = HostRig(tmp)
    (h.bin / "docker").write_text(FAKE_REPLAY_DOCKER)
    (h.bin / "docker").chmod(0o755)
    h.state.update({"dbs": {"journal": {"rows": list(range(1, 301)), "public": False, "grants": ["fbx_writer"], "readers": []},
                            "postgres": {"rows": [], "public": True, "grants": [], "readers": []}},
                    "roles": ["postgres", "fbx_writer"], "passwords": {"fbx_writer": "f" * 48}, "replay_images": {REPLAY_IMAGE: behaviour},
                    "containers": {}, "size": REPLAY_SIZE, "wal": REPLAY_WAL, "free_kb": 100000, **plants})
    h.save()
    return h


def replay_run(h, *args, env=None):
    r = subprocess.run(["bash", str(h.script("full_replay")), *(args or ("r", REPLAY_IMAGE, COMMIT))], env={**h.env(), **(env or {})},
                       capture_output=True, text=True, timeout=120)
    return r.returncode, r.stdout, r.stderr


def replay_log(h):
    p = h.tmp / "replay.log"
    return [json.loads(ln) for ln in p.read_text().splitlines()] if p.exists() else []


def replay_left(h):
    st = json.loads((h.tmp / "state.json").read_text())
    return [d for d in st["dbs"] if d.startswith("fbx_replay_")], [r for r in st["roles"] if r.startswith("fbx_replay_")], st


def replay_password_leaks(h, out, err):
    passwords = set()
    for ln in (h.tmp / "docker.log").read_text().splitlines() if (h.tmp / "docker.log").exists() else []:
        passwords.update(re.findall(r"[0-9a-f]{48}", ln))
    created = [e for e in replay_log(h) if e.get("sql", "").startswith(f"CREATE ROLE {REPLAY_ROLE} ")]
    seen = json.loads((h.tmp / "seen-passwords.json").read_text()) if (h.tmp / "seen-passwords.json").exists() else []
    texts = [out, err, (h.tmp / "docker.log").read_text() if (h.tmp / "docker.log").exists() else "",
             (h.tmp / "replay.log").read_text() if (h.tmp / "replay.log").exists() else ""]
    return created, [p for p in seen if any(p in t for t in texts)], passwords


def host_full_replay_copies_replays_and_drops_and_never_writes_the_live_journal(rig):
    problems = []
    h = replay_host(rig.tmp / "replay-ok")
    original = FAKE_REPLAY_DOCKER
    (h.bin / "docker").write_text(original.replace('        st["passwords"][m.group(1)] = variables["pw"]',
                                                   '        st["passwords"][m.group(1)] = variables["pw"]\n'
                                                   '        open(os.path.join(root, "seen-passwords.json"), "w").write(json.dumps([variables["pw"]]))'))
    rc, out, err = replay_run(h)
    lines = out.splitlines()
    dbs, roles, st = replay_left(h)
    log = replay_log(h)
    runs = [e for e in log if e.get("run")]
    if rc != 0 or lines[-1:] != ["DONE"] or f"FACT full_replay {COMMIT} ok" not in lines or not any(ln.startswith("REPLAY_SAID exit 0: REPLAY ok records=300") for ln in lines):
        problems.append(f"a replaying image should give ok after a full copy: {rc} {out[-300:]} {err[-300:]}")
    if dbs or roles or st["containers"] or REPLAY_ROLE in st["passwords"]:
        problems.append(f"the scratch database, role, its password and the container should be gone after an ok run: {dbs} {roles} {st['containers']}")
    if st["dbs"]["journal"]["rows"] != list(range(1, 301)):
        problems.append("the live journal changed")
    journal = [e for e in log if e.get("db") == "journal" and e.get("role", "postgres") == "postgres"]
    if not journal or [e for e in journal if not e["read_only"] or e["write"]]:
        problems.append(f"every command naming the live journal must be read-only and write nothing: {[e for e in journal if not e['read_only'] or e['write']]}")
    written = sorted({e["db"] for e in log if e.get("write")})
    if written != sorted(["postgres", REPLAY_SCRATCH]):
        problems.append(f"only postgres and the scratch database may be written, not {written}")
    restore = [e for e in log if e.get("tool") == "pg_restore"]
    dump = [e for e in log if e.get("tool") == "pg_dump"]
    if len(restore) != 1 or restore[0]["db"] != REPLAY_SCRATCH or "--single-transaction" not in restore[0]["flags"] or not restore[0]["bounded"] \
            or len(dump) != 1 or dump[0]["db"] != "journal" or not dump[0]["bounded"] or not dump[0]["schema_only"]:
        problems.append(f"one bounded journal schema dump into one bounded single-transaction scratch restore: {dump} {restore}")
    copies = [e["sql"] for e in journal if e.get("sql", "").startswith("COPY (")]
    if len(copies) != 3 or not any("seq > 200 AND seq <= 300" in c for c in copies):
        problems.append(f"the live copy should use bounded ranges up to the pinned head: {copies}")
    restore_options = (restore[0].get("pgoptions") or "") if restore else ""
    if not all(f"-c {s}=" in restore_options for s in ("maintenance_work_mem", "work_mem", "statement_timeout")):
        problems.append(f"the restore's own backend should run under maintenance_work_mem, work_mem and statement_timeout: {restore_options!r}")
    if sorted(st.get("role_settings", {}).get(REPLAY_ROLE, [])) != ["statement_timeout", "work_mem"]:
        problems.append("the scratch role should carry work_mem and statement_timeout")
    probes = [e for e in log if e.get("role") == REPLAY_ROLE and e.get("db") == "journal"]
    if not probes or not any(e.get("sql", "").startswith("SELECT has_database_privilege('" + REPLAY_ROLE + "', 'journal'") for e in log):
        problems.append("the script should check, by privilege and by a real connection, that its role cannot open the live journal")
    if not any(e.get("role") == REPLAY_ROLE and e.get("db") == REPLAY_SCRATCH and not e.get("refused") for e in log):
        problems.append("the scratch role should open the scratch database over TCP with its password before the replay")
    if len(runs) != 1 or runs[0]["role"] != REPLAY_ROLE or runs[0]["db"] != REPLAY_SCRATCH or runs[0]["args"] != ["restore", "replay"] \
            or runs[0]["image"] != REPLAY_IMAGE or ["FBX_JOURNAL_URL", False] not in [list(x) for x in runs[0]["env_named"]]:
        problems.append(f"the image should run restore replay once, as the scratch role against the scratch database, its URL passed by name: {runs}")
    created, leaked, _ = replay_password_leaks(h, out, err)
    seen_file = h.tmp / "seen-passwords.json"
    if not created or not created[0].get("stdin") or not seen_file.exists():
        problems.append("the scratch role should be made on psql's standard input, with a password")
    if leaked:
        problems.append("the scratch role's password shows in an argument, the call log or the output")
    flags = runs[0]["flags"] if runs else {}
    if flags.get("--memory") != "768m" or flags.get("--memory-swap") != "768m" or flags.get("--cpus") != "0.5" or flags.get("--pids-limit") != "256":
        problems.append(f"the replay should run with --memory 768m, --memory-swap 768m, --cpus 0.5 and --pids-limit 256: {flags}")
    h = replay_host(rig.tmp / "replay-password-per-run")
    (h.bin / "docker").write_text(original.replace('        st["passwords"][m.group(1)] = variables["pw"]',
                                                   '        st["passwords"][m.group(1)] = variables["pw"]\n'
                                                   '        open(os.path.join(root, "seen-passwords.json"), "a").write(variables["pw"] + "\\n")'))
    replay_run(h)
    replay_run(h)
    drawn = (h.tmp / "seen-passwords.json").read_text().split() if (h.tmp / "seen-passwords.json").exists() else []
    if len(drawn) != 2 or drawn[0] == drawn[1]:
        problems.append(f"each run should draw its own password: {len(drawn)} drawn")
    for label, behaviour, says in (("refuses", "refuses", "rule version 2"), ("old-image", "old", "usage: fbx-exchange restore check"),
                                   ("miscount", "miscount", "records=301"), ("killed-for-memory", "oom", "killed for memory")):
        h = replay_host(rig.tmp / f"replay-{label}", behaviour)
        rc, out, err = replay_run(h)
        lines = out.splitlines()
        dbs, roles, st = replay_left(h)
        said = [ln for ln in lines if ln.startswith("REPLAY_SAID ")]
        if rc != 0 or lines[-1:] != ["DONE"] or f"FACT full_replay {COMMIT} refused" not in lines or not said or says not in said[0] or dbs or roles or st["containers"]:
            problems.append(f"{label}: the script should say refused with {says!r}, and remove its copy, role and container: {rc} {out[-300:]} {err[-200:]} {dbs} {roles}")
    for label, plants, says, created in (
            ("short-tail", {"short": "tail"}, "the copy is short", True),
            ("short-gap", {"short": "gap"}, "the copy is short", True),
            ("no-pg-restore", {"missing_tool": "pg_restore"}, "lacks psql", False),
            ("no-ionice", {"missing_tool": "ionice"}, "lacks psql", False),
            ("image-not-here", {"replay_images": {}}, "is not on the host", False),
            ("disk-one-kb-short", {"free_kb": REPLAY_FREE_KB - 1}, "at least three times", False),
            ("disk-short-without-the-wal", {"free_kb": 3 * REPLAY_SIZE // 1024 + 1}, "at least three times", False),
            ("journal-open-to-public", {"dbs": {"journal": {"rows": list(range(1, 301)), "public": True, "grants": ["fbx_writer"], "readers": []},
                                                "postgres": {"rows": [], "public": True, "grants": [], "readers": []}}}, "may connect to the live journal", True),
            ("replay-past-its-bound", {"replay_images": {REPLAY_IMAGE: "hang"}}, "did not finish within", True),
            ("drop-fails", {"drop_fails": True}, "could not be removed", True)):
        h = replay_host(rig.tmp / f"replay-{label}", **plants)
        rc, out, err = replay_run(h)
        dbs, roles, st = replay_left(h)
        log = replay_log(h)
        made = any(e.get("sql") == f"CREATE DATABASE {REPLAY_SCRATCH}" for e in log)
        if rc == 0 or "FACT full_replay" in out or "DONE" in out or says not in err or made != created:
            problems.append(f"{label}: the script should fail hard with no verdict, saying {says!r}, {'after' if created else 'before'} making its copy: {rc} {out[-200:]} {err[-300:]}")
        if label != "drop-fails" and (dbs or roles or st["containers"]):
            problems.append(f"{label}: the scratch database, role and container should be gone on this failure path too: {dbs} {roles} {st['containers']}")
        if st["dbs"]["journal"]["rows"] != list(range(1, 301)) or [e for e in log if e.get("db") == "journal" and e.get("role", "postgres") == "postgres" and (not e["read_only"] or e["write"])]:
            problems.append(f"{label}: the live journal was written or read without the read-only setting")
    h = replay_host(rig.tmp / "replay-disk-at-the-boundary", free_kb=REPLAY_FREE_KB)
    rc, out, err = replay_run(h)
    if rc != 0 or f"FACT full_replay {COMMIT} ok" not in out.splitlines():
        problems.append(f"free space of exactly three times the journal and WAL size should pass: {rc} {err[-200:]}")
    h = replay_host(rig.tmp / "replay-named-postgres", pgc="fbx-pg-e2e-1234")
    rc, out, err = replay_run(h, env={"FBX_REPLAY_POSTGRES": "fbx-pg-e2e-1234"})
    runs = [e for e in replay_log(h) if e.get("run")]
    if rc != 0 or f"FACT full_replay {COMMIT} ok" not in out.splitlines() or not runs or runs[0]["flags"].get("--network") != "container:fbx-pg-e2e-1234":
        problems.append(f"FBX_REPLAY_POSTGRES should move every call to the named container: {rc} {err[-200:]} {runs}")
    h = replay_host(rig.tmp / "replay-named-postgres-unsafe")
    rc, out, err = replay_run(h, env={"FBX_REPLAY_POSTGRES": "x; rm -rf /"})
    if rc == 0 or replay_log(h):
        problems.append(f"FBX_REPLAY_POSTGRES should take a container name only: {rc} {err[-200:]}")
    h = replay_host(rig.tmp / "replay-leftover")
    h.state["dbs"][REPLAY_SCRATCH] = {"rows": [7], "public": False, "grants": [], "readers": []}
    h.save()
    rc, out, err = replay_run(h)
    dbs, roles, st = replay_left(h)
    if rc == 0 or "already there" not in err or dbs != [REPLAY_SCRATCH] or st["dbs"][REPLAY_SCRATCH]["rows"] != [7] or "DONE" in out:
        problems.append(f"a scratch database left by an earlier run should stop the script and be left as found: {rc} {dbs} {err[-200:]}")
    for args in (("r", REPLAY_IMAGE), ("r", REPLAY_IMAGE.replace("fbx-exchange", "fbx-front"), COMMIT), ("r", REPLAY_IMAGE.split("@")[0] + ":latest", COMMIT),
                 ("r", REPLAY_IMAGE, COMMIT[:12]), ("R", REPLAY_IMAGE, COMMIT)):
        h = replay_host(rig.tmp / f"replay-args-{len(problems)}-{abs(hash(args))}")
        rc, out, err = replay_run(h, *args)
        if rc == 0 or replay_log(h) or "DONE" in out:
            problems.append(f"full_replay.sh {args} should refuse its arguments before it touches anything: {rc} {err[-200:]}")
    check("H.13", "full_replay_copies_the_journal_checks_the_copy_replays_it_as_a_role_that_cannot_open_the_live_journal_and_drops_it_on_every_path", problems)


P16_PLAY_INPUTS = [
    "deploy/aws/ansible/pilot.yml",
    "deploy/aws/ansible/pilot-inputs.yml",
    "deploy/aws/ansible/pilot-common.yml",
    "deploy/aws/ansible/pilot-resolved.yml",
    "deploy/aws/ansible/pilot-phase.yml",
    "deploy/aws/ansible/pilot-unit.yml",
    "deploy/aws/chrony.host.conf",
    "deploy/aws/terraform/pilot/stack.tf",
    "deploy/kratos/identity.schema.json",
    "deploy/kratos/templates",
    "deploy/aws/kratos.pilot.yml.j2",
    "deploy/aws/pilot-wipe.sh",
    "deploy/aws/pilot-kratos-admin.sh",
    "deploy/aws/pilot-smoke-invite.sh",
    "deploy/aws/pilot-smoke-cleanup.sh",
    "deploy/aws/pilot-reset-identity.sh",
    "deploy/aws/pilot-invites-replace.sh",
    "deploy/aws/pilot-feedback.sh",
    "check/fbx_request.py",
    "deploy/database-backup.sh",
    "deploy/aws/database-backup-metrics.sh",
    "deploy/make-secrets.sh",
    "deploy/recovery",
    "deploy/aws/fbx-pilot.service",
    "deploy/aws/fbx-database-backup@.service",
    "deploy/aws/fbx-database-backup-full.timer",
    "deploy/aws/fbx-database-backup-diff.timer",
    "deploy/aws/fbx-database-backup-check.service",
    "deploy/aws/fbx-database-backup-check.timer",
    "deploy/aws/fbx-seal-secrets.service",
    "deploy/aws/fbx-seal-secrets.timer",
    "deploy/compose.yaml",
    "deploy/compose.identity.yaml",
    "deploy/compose.invites.yaml",
    "deploy/compose.backup.yaml",
    "deploy/aws/compose.cert.yaml",
    "deploy/aws/compose.pilot.yaml",
    "deploy/aws/compose.pilot-identity.yaml",
    "deploy/aws/compose.pilot-custody.yaml",
    "deploy/aws/compose.pilot-backup.yaml",
    "deploy/aws/compose.pilot-terms.yaml",
    "deploy/aws/Caddyfile.pilot.j2",
]


P17_INPUT = AWS / "rollout" / "inputs" / "p17-20261214.json"
P17_CHANGED = ["The stack's settings", "Restart the stack"]
P17_HANDLERS = ("Restart the stack",)
P17_ACCOUNT_OPEN_MAX = 20
P17_HOST_ENV = "FBX_A,FBX_B,FBX_POSTGRES_IMAGE,FBX_DATABASE_BACKUP_BUCKET,FBX_DATABASE_BACKUP_REGION,FBX_DATABASE_BACKUP_ENDPOINT"


def p17_host(tag, lease, compressed):
    files = {}
    for name, content in canned("after", tag).items():
        if name == "settings":
            content = content.replace("HOST_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION", f"HOST_ENV_NAMES {P17_HOST_ENV}")
            content = content.replace("VALUE FBX_ACCOUNT_OPEN_MAX - -", f"VALUE FBX_ACCOUNT_OPEN_MAX {P17_ACCOUNT_OPEN_MAX} {P17_ACCOUNT_OPEN_MAX}")
            content = content.replace("LEASE 13|", f"LEASE {lease}|")
            if compressed == "true":
                content = content.replace(f"HOST_ENV_NAMES {P17_HOST_ENV}", f"HOST_ENV_NAMES {P17_HOST_ENV},FBX_COMPRESSED_SNAPSHOTS")
                content = content.replace("EXCH_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION,FBX_LISTEN",
                                          "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_COMPRESSED_SNAPSHOTS,FBX_OPEN_REGISTRATION,FBX_LISTEN")
                content = content.replace("SET FBX_COMPRESSED_SNAPSHOTS 0", "SET FBX_COMPRESSED_SNAPSHOTS 2")
                content = content.replace("VALUE FBX_COMPRESSED_SNAPSHOTS - -", "VALUE FBX_COMPRESSED_SNAPSHOTS true true")
        elif name == "pgstate":
            content = content.replace("LEASE 13|", f"LEASE {lease}|")
        elif name == "facts":
            content = content.replace("FACT lease 13|", f"FACT lease {lease}|")
            content = content.replace("FACT exchange_config cfg-after", f"FACT exchange_config cfg-{tag[:8]}")
            if compressed == "true":
                content = content.replace("FACT compressed_snapshots unset", "FACT compressed_snapshots true")
        files[name] = content
    return files


def p17_play():
    play = "PLAY [The pilot site] ***\n" + "".join(f"{'RUNNING HANDLER' if n in P17_HANDLERS else 'TASK'} [{n}] ***\nchanged: [pilot]\n"
                                                  for n in P17_CHANGED)
    return play + f"TASK [Anything unchanged] ***\nok: [pilot]\nPLAY RECAP ***\npilot : ok=68 changed={len(P17_CHANGED)} unreachable=0 failed=0 skipped=14 rescued=0 ignored=0\n"


def p17_rig(tmp, name, spec=None):
    r = RollRig(tmp / name)
    (r.repo / "compose.pilot-backup.yaml").write_text("services:\n  postgres:\n    image: ${FBX_POSTGRES_IMAGE}\n")
    (r.repo / "fbx-pilot.service").write_text(
        "[Service]\nExecStart=/usr/bin/docker compose -p fbx -f compose.yaml -f compose.backup.yaml -f compose.pilot-backup.yaml up -d --no-build --remove-orphans\n")
    (r.repo / "ansible" / "pilot-phase.yml").write_text(
        "FBX_DATABASE_BACKUP_BUCKET=x\nFBX_DATABASE_BACKUP_REGION=x\nFBX_DATABASE_BACKUP_ENDPOINT=x\n")
    (r.root / "deploy").mkdir(exist_ok=True)
    (r.root / "deploy" / "compose.yaml").write_text("services:\n  exchange:\n    environment:\n      FBX_DATA_DIR: ${FBX_DATA_DIR}\n")
    (r.root / "deploy" / "compose.backup.yaml").write_text("services:\n  postgres:\n    image: ${FBX_POSTGRES_IMAGE}\n")
    r.git("add", "-A")
    r.git("commit", "-qm", "the release p16 deployed, with the .z readers")
    frm = r.git("rev-parse", "HEAD").strip()
    (r.repo / "pilot-release").write_text(frm + "\n")
    r.git("add", "-A")
    r.git("commit", "-qm", "the p17 release")
    r.git("push", "-q", "origin", "main")
    r.commit = r.git("rev-parse", "HEAD").strip()
    r.input.write_text(json.dumps({**(spec or json.loads(P17_INPUT.read_text())), "from": frm}))
    (r.fake / "gh.json").write_text(json.dumps(evidence(sha=r.commit)))
    (r.fake / "play-output").write_text(p17_play())
    for phase, tag, lease, compressed in (("before", frm, 13, "unset"), ("after", r.commit, 14, "true")):
        for file, content in p17_host(tag, lease, compressed).items():
            (r.fake / "host" / phase / f"{file}.txt").write_text(content)
    r.frm = frm
    return r


P18_INPUT = AWS / "rollout" / "inputs" / "p18-20261215.json"
P18_FROM = "41b029009d875af0faba167d5ab18090bb6685b1"
P18_CHANGED = ["The stack's settings", "The stack's files", "Restart the stack"]
P18_HANDLERS = ("Restart the stack",)
P18_ACCOUNT_OPEN_MAX = 20
P18_PLAY_CHANGED = ["deploy/aws/ansible/pilot-inputs.yml", "deploy/aws/ansible/pilot-phase.yml", "deploy/aws/compose.pilot.yaml"]
P18_COMPOSE_ADDED = ["FBX_ACCOUNT_ORDER_MAX:", "FBX_ORDER_WINDOW:"]
P18_NAME = "p18s_input_starts_at_the_release_p17_meant_to_leave_turns_compressed_snapshots_on_and_names_the_stack_file_train_1_changed"


def p18_git(root, *args):
    return subprocess.run(["git", "-C", str(root), *args], capture_output=True, text=True, check=False)


def p18_target(root):
    found = p18_git(root, "log", "-1", "--format=%H", "--", str(P18_INPUT.relative_to(ROOT)))
    return found.stdout.strip() if found.returncode == 0 else ""


def p18_diff(root, target, path):
    shown = p18_git(root, "diff", P18_FROM, target, "--", path)
    lines = shown.stdout.splitlines()
    added = [l[1:].strip() for l in lines if l.startswith("+") and not l.startswith("+++")]
    removed = [l[1:].strip() for l in lines if l.startswith("-") and not l.startswith("---")]
    return shown.returncode, added, removed


def p18_trace(root, target):
    problems = []
    migrations = p18_git(root, "diff", "--name-only", P18_FROM, target, "--", "crates/fbx-io/migrations", "crates/fbx-api/migrations")
    if migrations.returncode != 0 or migrations.stdout.strip():
        problems.append(f"there are migrations from {P18_FROM} to {target}, so the input's none is wrong: {migrations.stdout.strip() or migrations.stderr.strip()}")
    inputs = p18_git(root, "diff", "--name-only", P18_FROM, target, "--", *P16_PLAY_INPUTS)
    if inputs.returncode != 0 or sorted(inputs.stdout.split()) != sorted(P18_PLAY_CHANGED):
        problems.append(f"the play inputs that changed from {P18_FROM} to {target} are {inputs.stdout.split() or inputs.stderr.strip()}, not the traced {P18_PLAY_CHANGED}")
    rc, added, removed = p18_diff(root, target, "deploy/aws/compose.pilot.yaml")
    if rc != 0 or added != P18_COMPOSE_ADDED or removed:
        problems.append(f"compose.pilot.yaml from {P18_FROM} to {target} adds {added} and removes {removed}, not only the pass-through names {P18_COMPOSE_ADDED}, which stay unset while the input leaves their limits out")
    rc, added, removed = p18_diff(root, target, "deploy/aws/ansible/pilot-phase.yml")
    guarded = [l for l in added if "account_order_max is defined" in l or "order_window is defined" in l or l == "{% endif %}"]
    if rc != 0 or removed or guarded != added or len(added) != 4:
        problems.append(f"pilot-phase.yml from {P18_FROM} to {target} changes more than the two settings written only when the input names them: added {added}, removed {removed}")
    rc, added, removed = p18_diff(root, target, "deploy/aws/ansible/pilot-inputs.yml")
    names = [l for l in added if l.startswith("- name:")]
    asserts = [l for l in added if l == "ansible.builtin.assert:"]
    if rc != 0 or removed or not names or len(names) != len(asserts):
        problems.append(f"pilot-inputs.yml from {P18_FROM} to {target} adds tasks that are not asserts, which never report changed: added {added}, removed {removed}")
    repos = [re.findall(r"(?m)^repos=.*$", p18_git(root, "show", f"{rev}:deploy/aws/pilot-rollout.sh").stdout) for rev in (P18_FROM, target)]
    if not repos[0] or repos[0] != repos[1]:
        problems.append(f"the rollout's image repositories differ from {P18_FROM} to {target}: {repos}")
    for rev in (P18_FROM, target):
        if p18_git(root, "grep", "-qE", "^pub const SNAPSHOT_COMPRESSED_BYTES_MAX:", rev, "--", "crates/fbx-budget/src/lib.rs").returncode != 0:
            problems.append(f"{rev} does not hold the .z readers (no pub const SNAPSHOT_COMPRESSED_BYTES_MAX in its crates/fbx-budget/src/lib.rs), so U1 and W8 refuse compression on")
    return problems


def p18_later_commits(work, target):
    problems = []
    clone = work / "clone"
    work.mkdir(parents=True, exist_ok=True)
    cloned = subprocess.run(["git", "clone", "-q", str(ROOT), str(clone)], capture_output=True, text=True)
    if cloned.returncode != 0:
        return [f"could not clone the checkout to try later commits: {cloned.stderr.strip()}"]

    def commit(path, content, message):
        (clone / path).parent.mkdir(parents=True, exist_ok=True)
        (clone / path).write_text(content)
        p18_git(clone, "add", "-f", path)
        p18_git(clone, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", message)

    held = p18_target(clone)
    if held != target:
        return [f"the clone's commit holding p18's input is {held!r}, not {target}"]
    want = p18_trace(ROOT, target)
    commit("crates/fbx-io/migrations/V999__p18_later.sql", "SELECT 1;\n", "a later journal migration")
    commit("deploy/aws/ansible/pilot-unit.yml", "- later\n", "a later play input")
    commit("deploy/aws/compose.pilot.yaml", "services: {}\n", "a later stack file")
    if p18_trace(clone, held) != want:
        problems.append(f"commits after the one holding p18's input changed what its guards see: {p18_trace(clone, held)}")
    commit(str(P18_INPUT.relative_to(ROOT)), P18_INPUT.read_text() + "\n", "the input's commit moves on")
    moved = p18_target(clone)
    seen = p18_trace(clone, moved)
    for what in ("there are migrations", "the play inputs that changed", "compose.pilot.yaml from"):
        if moved == held or not any(p.startswith(what) for p in seen):
            problems.append(f"a change before the input's commit {moved} must be seen ({what}), but the guards saw {seen}")
    return problems


def p18_rig(tmp, name, spec):
    r = p17_rig(tmp, name, spec=spec)
    play = "PLAY [The pilot site] ***\n" + "".join(f"{'RUNNING HANDLER' if n in P18_HANDLERS else 'TASK'} [{n}] ***\nchanged: [pilot]\n" for n in P18_CHANGED)
    play += f"TASK [Anything unchanged] ***\nok: [pilot]\nPLAY RECAP ***\npilot : ok=68 changed={len(P18_CHANGED)} unreachable=0 failed=0 skipped=14 rescued=0 ignored=0\n"
    (r.fake / "play-output").write_text(play)
    after = r.fake / "host" / "after" / "settings.txt"
    old = f"FILE_SHA compose.pilot.yaml {FILES['compose.pilot.yaml']}\n"
    after.write_text(after.read_text().replace(old, "FILE_SHA compose.pilot.yaml 5e18a0c3d2f1e18a\n"))
    return r


def roll_p18_input(rig):
    problems = []
    if not P18_INPUT.is_file():
        check("L.19", P18_NAME, [f"{P18_INPUT.relative_to(ROOT)} does not exist: rollout p18 of train 1 onto the release the pilot runs has no reviewed input"])
        return
    spec = json.loads(P18_INPUT.read_text())
    validated = subprocess.run([sys.executable, "-I", str(AWS / "rollout" / "input.py"), str(P18_INPUT)], capture_output=True, text=True)
    if validated.returncode != 0:
        problems.append(f"the input selftest refuses p18: {(validated.stdout + validated.stderr)[-300:]}")
    target = p18_target(ROOT)
    if re.fullmatch(r"[0-9a-f]{40}", target) is None:
        check("L.19", P18_NAME, problems + [f"p18's input has no commit in this checkout: {target!r}"])
        return
    if spec.get("from") != P18_FROM:
        problems.append(f"p18's input starts from {spec.get('from')}, not the release the pilot runs, {P18_FROM}")
    tasks, handlers = play_names()
    names = {t.get("name") for t in tasks} | {h.get("name") for h in handlers}
    for name in spec.get("expected_changed_tasks", []):
        if name not in names:
            problems.append(f"the input expects the task {name!r}, which pilot.yml does not have")
    if sorted(spec.get("expected_changed_tasks", [])) != sorted(P18_CHANGED):
        problems.append(f"the input expects the changed tasks {spec.get('expected_changed_tasks')}, not the traced {P18_CHANGED}")
    by_name = {t.get("name"): t for t in tasks}
    files = json.dumps(by_name.get("The stack's files") or {})
    if "compose.pilot.yaml" not in files or "Restart the stack" not in files:
        problems.append("pilot.yml's \"The stack's files\" no longer copies compose.pilot.yaml and notifies the restart, so the input's reason to expect it changed is gone")
    if spec.get("expected_new_settings") != ["FBX_COMPRESSED_SNAPSHOTS"]:
        problems.append(f"the input expects the new settings {spec.get('expected_new_settings')}, not [\"FBX_COMPRESSED_SNAPSHOTS\"]")
    if spec.get("expected_changed_files") != ["compose.pilot.yaml"]:
        problems.append(f"the input expects the changed files {spec.get('expected_changed_files')}, not [\"compose.pilot.yaml\"]")
    if spec.get("expected_migrations") != {"journal": [], "identity": []}:
        problems.append(f"the input expects the migrations {spec.get('expected_migrations')}, not none")
    if spec.get("account_open_max") != P18_ACCOUNT_OPEN_MAX or spec.get("sign_up") != "invited" or any(k in spec for k in ("book_open_max", "account_order_max", "order_window")):
        problems.append(f"the input should keep account_open_max {P18_ACCOUNT_OPEN_MAX} as live, leave book_open_max, account_order_max and order_window to the play and keep sign-up invited: {spec}")
    if spec.get("compressed_snapshots") is not True:
        problems.append(f"the input should turn compressed_snapshots on: {spec}")
    problems += p18_trace(ROOT, target)
    cases = (("p18's input", spec, True, ""),
             ("an input without the stack's files", {**spec, "expected_changed_tasks": [n for n in spec.get("expected_changed_tasks", []) if n != "The stack's files"]}, False, "The stack's files"),
             ("an input without the changed stack file", {**spec, "expected_changed_files": []}, False, "compose.pilot.yaml changed"),
             ("an input naming the order budget as new", {**spec, "expected_new_settings": ["FBX_ACCOUNT_ORDER_MAX", "FBX_COMPRESSED_SNAPSHOTS"]}, False, "FBX_ACCOUNT_ORDER_MAX"))
    for i, (label, given, want_pass, names_it) in enumerate(cases):
        r = p18_rig(rig.tmp, f"p18-{i}", given)
        rc, out, err = r.go(step="probe")
        if rc != 0 or any(f"PROBE {name} PASS" not in out for name in ("facts", "settings", "snapshots", "sessions", "pgstate", "record", "chain", "backup")):
            problems.append(f"{label}: the probe refused the host before the rollout: {rc} {(out + err)[-400:]}")
            continue
        bad = run_to_w8(r)
        if bad:
            problems.append(f"{label}: {bad}")
            continue
        r.go(step="W8")
        plays = [l.split() for l in r.log().splitlines() if l.startswith("pilot-play.sh ")]
        rc, out, err = r.go(step="U7")
        compared = r.config / "pilot-rollout-r" / "compare.txt"
        said = text(compared) if compared.exists() else ""
        if want_pass and (rc != 0 or not plays or f"account_open_max={P18_ACCOUNT_OPEN_MAX}" not in plays[0] or "compressed_snapshots=true" not in plays[0]
                          or any(a.startswith(("book_open_max", "account_order_max", "order_window")) for a in plays[0])):
            problems.append(f"{label}: W8 should pass account_open_max={P18_ACCOUNT_OPEN_MAX} and compressed_snapshots=true and no other limit, and U7 should pass on a host changed as traced: {rc} {plays} {(out + err + said)[-400:]}")
        if not want_pass and (rc == 0 or names_it not in out + err + said):
            problems.append(f"{label}: U7 did not stop naming {names_it} on a host changed as traced: {rc} {(out + err + said)[-300:]}")
    problems += p18_later_commits(rig.tmp / "p18-later", target)
    check("L.19", P18_NAME, problems)


LIVE_NAME = "the_live_pilot_release_names_the_newest_inputs_from_or_a_commit_that_holds_that_input_and_no_input_names"


def input_chain():
    chain = {}
    for path in sorted((AWS / "rollout" / "inputs").glob("p*.json")):
        m = re.fullmatch(r"p([0-9]+)-[0-9]+\.json", path.name)
        if m:
            chain[int(m.group(1))] = (path, json.loads(path.read_text())["from"])
    return chain


def commit_holds(pointer, path):
    rel = str(path.relative_to(ROOT))
    if subprocess.run(["git", "-C", str(ROOT), "cat-file", "-e", f"{pointer}^{{commit}}"],
                      capture_output=True, text=True).returncode != 0:
        return 2
    shown = subprocess.run(["git", "-C", str(ROOT), "show", f"{pointer}:{rel}"],
                           capture_output=True, text=True)
    if shown.returncode != 0:
        return 1
    return 0 if shown.stdout == path.read_text() else 1


def pointer_record():
    rel = str((AWS / "pilot-release").relative_to(ROOT))
    found = subprocess.run(["git", "-C", str(ROOT), "log", "-1", "--format=%H", "--", rel], capture_output=True, text=True)
    if found.returncode != 0 or not found.stdout.strip():
        return None
    commit = found.stdout.strip()

    def value(rev):
        shown = subprocess.run(["git", "-C", str(ROOT), "show", f"{rev}:{rel}"], capture_output=True, text=True)
        return shown.stdout.strip() if shown.returncode == 0 else None
    return commit, value(commit), value(f"{commit}^")


def pointer_problems(pointer, chain, record, holds):
    if re.fullmatch(r"[0-9a-f]{40}", pointer) is None:
        return [f"deploy/aws/pilot-release holds {pointer!r}, not one full 40-character commit"]
    newest = max(chain)
    path, frm = chain[newest]
    if pointer == frm:
        if holds(pointer, path) == 2:
            return [f"deploy/aws/pilot-release names {pointer}, the newest input {path.name}'s from, but this checkout does not hold that commit"]
        return []
    if pointer in {f for _, f in chain.values()}:
        return [f"deploy/aws/pilot-release names {pointer}, the from of an input older than {path.name}; that rollout has run, but the pointer still names the release before it, so it is stale"]
    if record is None:
        return [f"deploy/aws/pilot-release names {pointer}, neither the newest input {path.name}'s from {frm} nor a value this checkout records moving the file to"]
    commit, recorded, before = record
    if pointer != recorded:
        return [f"deploy/aws/pilot-release names {pointer}, but the newest recorded move of the file set it to {recorded} in {commit}; the pointer is not the target that move recorded"]
    if before != frm:
        return [f"the newest recorded move of deploy/aws/pilot-release went from {before}, not the newest input {path.name}'s from {frm}; the pointer does not record that input's target"]
    held = holds(pointer, path)
    if held == 2:
        return [f"deploy/aws/pilot-release names {pointer}, which is not a commit this checkout holds; the newest input {path.name} starts from {frm}"]
    if held == 1:
        return [f"deploy/aws/pilot-release names {pointer}, which does not hold the newest input {path.name} it records as its target"]
    return []


def pilot_release_pointer(rig):
    problems = []
    chain = input_chain()
    if not chain:
        problems.append("deploy/aws/rollout/inputs holds no pN-*.json input")
        check("L.16", LIVE_NAME, problems)
        return
    raw = (AWS / "pilot-release").read_text().strip()
    problems += pointer_problems(raw, chain, pointer_record(), commit_holds)
    newest = max(chain)
    path, frm = chain[newest]
    older = sorted(n for n in chain if n < newest and chain[n][1] != frm)
    fake_holds = lambda pointer, name: 0
    if pointer_problems(frm, chain, None, fake_holds):
        problems.append(f"a pointer still naming the newest input's from {frm} should pass before that rollout runs")
    if not pointer_problems(frm, chain, None, lambda pointer, name: 2):
        problems.append(f"a pointer naming the newest input's from {frm} was taken as a commit although this checkout does not hold it")
    if older and not pointer_problems(chain[older[-1]][1], chain, None, fake_holds):
        problems.append("a pointer naming an earlier input's from should be called stale")
    target = "6" * 40
    move = ("c" * 40, target, frm)
    if pointer_problems(target, chain, move, fake_holds):
        problems.append(f"a recorded move from {frm} to a commit that holds {path.name} should pass as the newest rollout's target")
    if not pointer_problems(target, chain, ("c" * 40, "8" * 40, frm), fake_holds):
        problems.append("a pointer that is not the value the newest recorded move set was taken as that move's target")
    if not pointer_problems(target, chain, ("c" * 40, target, "9" * 40), fake_holds):
        problems.append("a recorded move that did not start from the newest input's from was taken as that input's target")
    if not pointer_problems(target, chain, move, lambda pointer, name: 1):
        problems.append(f"a target that does not hold the newest input {path.name} was taken as that input's target")
    if not pointer_problems(target, chain, move, lambda pointer, name: 2):
        problems.append("a target this checkout does not hold was taken as the newest input's target")
    if not pointer_problems(target, chain, None, fake_holds):
        problems.append("a pointer that is no input's from and has no recorded move was taken on trust")
    for bad in ("6" * 39, "6" * 41, "main", "", "6" * 40 + "\n"):
        if not pointer_problems(bad, chain, move, fake_holds):
            problems.append(f"a pointer holding {bad!r} was taken as one full 40-character commit")
    after_next = {**chain, newest + 1: (path.with_name(f"p{newest + 1}-20991231.json"), target)}
    if pointer_problems(target, after_next, None, lambda pointer, name: 1):
        problems.append(f"after an input starts from {target}, a pointer still at that from should pass before its rollout runs")
    next_target = "7" * 40
    if pointer_problems(next_target, after_next, ("d" * 40, next_target, target), fake_holds):
        problems.append("after that rollout a recorded move from the newer input's from should pass as its target while no newer input exists")
    if commit_holds(P13_FROM, Path(__file__).resolve()) != 1:
        problems.append("a commit that holds an older version of a file was taken as holding the reviewed version")
    check("L.16", LIVE_NAME, problems)


def deploy_records_checkout_has_history(rig):
    problems = []
    import yaml
    workflow = yaml.safe_load((ROOT / ".github" / "workflows" / "ci.yml").read_text())
    job = (workflow.get("jobs") or {}).get("deploy-rollout") or {}
    checkout = next((step for step in job.get("steps") or []
                     if str(step.get("uses", "")).partition("@")[0] == "actions/checkout"), None)
    if checkout is None:
        problems.append("the deploy-rollout job has no actions/checkout step")
    else:
        depth = (checkout.get("with") or {}).get("fetch-depth")
        if depth != 0:
            problems.append(f"the deploy-rollout checkout has fetch-depth {depth!r}, not 0: this selftest diffs the tree against earlier releases and reads the commit that moved deploy/aws/pilot-release, so it needs the full history")
    check("L.17", "the_deploy_rollout_checkout_fetches_the_history_this_selftest_compares_against", problems)


TASKS_HISTORY = (("p18-20261215", "431560dc8efe5f6056be168fec22f87339803cff"), ("p19-20261216", "50eb643a3ba1cdd424430969fa6db00e9ccfe6b1"),
                 ("p20-20261217", "04fa8af187c2fd982e6b500c5179cdeccef85b92"))
P21_TASKS_INPUT = AWS / "rollout" / "inputs" / "p21-20261218.json"
P21_TARGET = "2c55531ea5acdcdec1f74f6ba49dabc9e3aacdc3"
SMOKE_TASK = "The smoke and reset scripts"
WIPE_TASK = "The script that wipes the host's state"
GIT_IDENT = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@invalid", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@invalid"}


def rollout_tasks():
    import importlib.util
    sys.dont_write_bytecode = True
    found = importlib.util.spec_from_file_location("rollout_tasks", AWS / "rollout" / "tasks.py")
    module = importlib.util.module_from_spec(found)
    found.loader.exec_module(module)
    return module


def play_files(dest):
    tracked = subprocess.run(["git", "-C", str(ROOT), "ls-files", "deploy", "check/fbx_request.py"], capture_output=True, text=True, check=True).stdout.split()
    for rel in tracked:
        if (ROOT / rel).is_file() and not (dest / rel).exists():
            (dest / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / rel, dest / rel)


def in_repo(repo, *args):
    return subprocess.run(["git", "-C", str(repo), *args], capture_output=True, text=True, check=True, env={**os.environ, **GIT_IDENT}).stdout.strip()


def commit_all(repo, message):
    in_repo(repo, "add", "-A")
    in_repo(repo, "commit", "-q", "-m", message)
    return in_repo(repo, "rev-parse", "HEAD")


def held(commit):
    return subprocess.run(["git", "-C", str(ROOT), "cat-file", "-e", f"{commit}^{{commit}}"], capture_output=True).returncode == 0


def refusal(tasks, *args):
    try:
        return f"no refusal: {tasks.check(*args)}"
    except tasks.Refused as e:
        return str(e)


def input_tasks_follow_the_diff(rig):
    problems = []
    tasks = rollout_tasks()
    chain = input_chain()
    for name, target in TASKS_HISTORY:
        spec = json.loads((AWS / "rollout" / "inputs" / f"{name}.json").read_text())
        number = int(name[1:].split("-")[0])
        if number + 1 in chain and chain[number + 1][1] != target:
            problems.append(f"{name}'s target {target} is not the next input's from {chain[number + 1][1]}")
        missing = [c for c in (spec["from"], target) if not held(c)]
        if missing:
            problems.append(f"{name}: the commits {missing} are not in this checkout; this check needs them (the deploy-records checkout fetches the full history)")
            continue
        said = tasks.check(ROOT, spec, target)
        if said:
            problems.append(f"{name}, which rolled out from {spec['from']} to {target}, should pass: {said}")
    p21 = json.loads(P21_TASKS_INPUT.read_text())
    missing = [c for c in (p21["from"], P21_TARGET) if not held(c)]
    if missing:
        problems.append(f"p21: the commits {missing} are not in this checkout; this check needs them (the deploy-records checkout fetches the full history)")
    else:
        said = tasks.check(ROOT, p21, P21_TARGET)
        if len(said) != 1 or SMOKE_TASK not in said[0] or "no changed source" not in said[0]:
            problems.append(f"p21's input, from {p21['from']} to {P21_TARGET}, should be refused for listing {SMOKE_TASK!r} with no changed source, and for nothing else: {said}")
        without = {**p21, "expected_changed_tasks": [n for n in p21["expected_changed_tasks"] if n != SMOKE_TASK]}
        said = tasks.check(ROOT, without, P21_TARGET)
        if said:
            problems.append(f"p21's input without {SMOKE_TASK!r} should pass for {p21['from']} to {P21_TARGET}: {said}")
    repo = rig.tmp / "play"
    repo.mkdir()
    play_files(repo)
    in_repo(repo, "init", "-q", "-b", "main")
    first = commit_all(repo, "the release running")
    wipe = repo / "deploy" / "aws" / "pilot-wipe.sh"
    wipe.write_text(wipe.read_text() + "true\n")
    second = commit_all(repo, "the wipe script changes")
    base = {"from": first, "expected_changed_tasks": ["The stack's settings", "Restart the stack"]}
    said = tasks.check(repo, base, second)
    if not any(WIPE_TASK in s and "must change" in s and "deploy/aws/pilot-wipe.sh" in s for s in said):
        problems.append(f"an input that omits {WIPE_TASK!r}, whose source deploy/aws/pilot-wipe.sh changed, should be refused naming it: {said}")
    said = tasks.check(repo, {**base, "expected_changed_tasks": [*base["expected_changed_tasks"], WIPE_TASK]}, second)
    if said:
        problems.append(f"an input that lists {WIPE_TASK!r}, whose source changed, should pass: {said}")
    said = tasks.check(repo, {**base, "expected_changed_tasks": [*base["expected_changed_tasks"], WIPE_TASK, "The stack's files"]}, second)
    if len(said) != 1 or "The stack's files" not in said[0] or "cannot change" not in said[0]:
        problems.append(f"an input that lists 'The stack's files', none of whose sources changed, should be refused naming it: {said}")
    said = tasks.check(repo, {**base, "expected_changed_tasks": [*base["expected_changed_tasks"], WIPE_TASK, "A task the play never had"]}, second)
    if len(said) != 1 or "A task the play never had" not in said[0]:
        problems.append(f"an input that lists a task the play does not have should be refused naming it: {said}")
    book = repo / "deploy" / "aws" / "ansible" / "pilot.yml"
    marker = f"    - name: {WIPE_TASK}\n"
    if marker not in book.read_text():
        problems.append(f"pilot.yml has no task {WIPE_TASK!r} to put a new task before")
    else:
        book.write_text(book.read_text().replace(marker, "    - name: A task nobody classed\n      ansible.builtin.file:\n        path: /opt/fbx/new\n        state: directory\n\n" + marker))
        third = commit_all(repo, "a new task")
        said = tasks.check(repo, {**base, "expected_changed_tasks": [*base["expected_changed_tasks"], WIPE_TASK]}, third)
        if not any("A task nobody classed" in s and "does not class" in s for s in said):
            problems.append(f"a play with a task the classification does not hold should be refused naming it: {said}")
    table = {**tasks.classes(), WIPE_TASK: {"class": "never", "why": "a wrong class"}}
    said = refusal(tasks, repo, {**base, "expected_changed_tasks": [*base["expected_changed_tasks"], WIPE_TASK]}, second, table)
    if WIPE_TASK not in said or "classed never" not in said:
        problems.append(f"a copy task classed never should be refused, since the play can report it changed: {said}")
    said = refusal(tasks, repo, {**base, "from": "5" * 40}, second)
    if "not in this checkout" not in said:
        problems.append(f"a from commit the checkout does not hold should fail the check, not pass or skip it: {said}")
    spec_file = rig.tmp / "unheld.json"
    spec_file.write_text(json.dumps({**json.loads(P21_TASKS_INPUT.read_text()), "from": "5" * 40}))
    r = subprocess.run([sys.executable, "-I", str(AWS / "rollout" / "tasks.py"), str(spec_file), "HEAD"], capture_output=True, text=True)
    if r.returncode == 0 or "not in this checkout" not in r.stdout + r.stderr:
        problems.append(f"tasks.py should exit non-zero naming a from commit the checkout does not hold: {r.returncode} {(r.stdout + r.stderr)[-300:]}")
    parent = subprocess.run(["git", "-C", str(ROOT), "rev-parse", "HEAD^1", "HEAD"], capture_output=True, text=True)
    if parent.returncode != 0 or len(parent.stdout.split()) != 2:
        problems.append(f"this checkout holds no parent of HEAD, so the input files this change adds or changes cannot be listed: {parent.stderr.strip()}")
    else:
        before, head = parent.stdout.split()
        changed = subprocess.run(["git", "-C", str(ROOT), "diff", "--name-only", "--diff-filter=AM", before, head, "--", "deploy/aws/rollout/inputs"],
                                 capture_output=True, text=True)
        if changed.returncode != 0:
            problems.append(f"git diff {before} {head} failed: {changed.stderr.strip()}")
        for rel in changed.stdout.split():
            try:
                said = tasks.check(ROOT, json.loads((ROOT / rel).read_text()), head)
            except tasks.Refused as e:
                said = [str(e)]
            problems += [f"{rel}, added or changed by {head}: {s}" for s in said]
    check("L.20", "an_inputs_changed_tasks_hold_every_task_whose_source_changed_from_its_from_and_none_that_cannot_change", problems)


KRATOS_TASK = "Kratos's pilot configuration"
UNREAD_STRUCTURES = (
    ("roles", "  hosts: pilot\n", "  hosts: pilot\n  roles:\n    - fbx\n"),
    ("pre_tasks", "  hosts: pilot\n", "  hosts: pilot\n  pre_tasks:\n    - name: An early task\n      ansible.builtin.debug:\n        msg: early\n"),
    ("post_tasks", "  hosts: pilot\n", "  hosts: pilot\n  post_tasks:\n    - name: A late task\n      ansible.builtin.debug:\n        msg: late\n"),
    *((key, f"    - name: {WIPE_TASK}\n", f"    - name: A structure\n      {body}\n\n    - name: {WIPE_TASK}\n") for key, body in (
        ("include_tasks", "ansible.builtin.include_tasks: other.yml"),
        ("include_role", "ansible.builtin.include_role:\n        name: fbx"),
        ("import_role", "ansible.builtin.import_role:\n        name: fbx"),
        ("import_playbook", "ansible.builtin.import_playbook: other.yml"),
        ("block", "block:\n        - name: An inner task\n          ansible.builtin.debug:\n            msg: inner"),
        ("rescue", "rescue:\n        - name: An inner task\n          ansible.builtin.debug:\n            msg: inner"),
        ("always", "always:\n        - name: An inner task\n          ansible.builtin.debug:\n            msg: inner"))),
    ("a second play", "  handlers:\n", "  handlers:\n    - name: Restart nothing\n      ansible.builtin.debug:\n        msg: none\n\n- name: A second play\n  hosts: pilot\n  tasks:\n    - name: A task of the second play\n      ansible.builtin.debug:\n        msg: second\n\n  handlers:\n"),
    ("a second play (a bare dash)", "  handlers:\n", "  handlers:\n    - name: Restart nothing\n      ansible.builtin.debug:\n        msg: none\n\n-\n  name: A second play\n  hosts: pilot\n  tasks:\n    - name: A task of the second play\n      ansible.builtin.debug:\n        msg: second\n\n  handlers:\n", "a second play"),
    ("a play key the reader does not know", "  hosts: pilot\n", "  hosts: pilot\n  serial: 1\n", "serial"),
    ("a play-level line that is no key", "  hosts: pilot\n", "  hosts: pilot\n  - stray\n", "- stray"),
)


def input_says(tmp, label, spec):
    path = tmp / f"{label}.json"
    path.write_text(json.dumps(spec))
    r = subprocess.run([sys.executable, "-I", str(AWS / "rollout" / "input.py"), str(path)], capture_output=True, text=True)
    return r.returncode, r.stdout + r.stderr


def input_task_exceptions(rig):
    problems = []
    tasks = rollout_tasks()
    repo = rig.tmp / "play"
    repo.mkdir()
    play_files(repo)
    in_repo(repo, "init", "-q", "-b", "main")
    first = commit_all(repo, "the release running")
    template = repo / "deploy" / "aws" / "kratos.pilot.yml.j2"
    template.write_text(template.read_text() + "{# a note that renders nothing #}\n")
    second = commit_all(repo, "a Jinja comment")
    base = {"from": first, "expected_changed_tasks": ["The stack's settings", "Restart the stack"]}
    said = tasks.check(repo, base, second)
    if len(said) != 1 or KRATOS_TASK not in said[0] or "must change" not in said[0] or "expected_task_exceptions" not in said[0]:
        problems.append(f"a Jinja comment in {template.name} should refuse an input that omits {KRATOS_TASK!r}, and the refusal should name expected_task_exceptions: {said}")
    excepted = {**base, "expected_task_exceptions": {KRATOS_TASK: "a Jinja comment; the rendered file is the same"}}
    said = tasks.check(repo, excepted, second)
    if said:
        problems.append(f"an input that names {KRATOS_TASK!r} in expected_task_exceptions should pass the Jinja comment: {said}")
    repaired = {"from": second, "expected_changed_tasks": ["The stack's settings", WIPE_TASK, "Restart the stack"]}
    said = tasks.check(repo, repaired, second)
    if len(said) != 1 or WIPE_TASK not in said[0] or "cannot change" not in said[0] or "expected_task_exceptions" not in said[0]:
        problems.append(f"an input that lists {WIPE_TASK!r}, none of whose sources changed, should be refused naming it and expected_task_exceptions: {said}")
    said = tasks.check(repo, {**repaired, "expected_task_exceptions": {WIPE_TASK: "the host's copy has the wrong mode; the copy repairs it"}}, second)
    if said:
        problems.append(f"an input that names {WIPE_TASK!r} in expected_task_exceptions should pass when the host's copy is repaired: {said}")
    said = tasks.check(repo, {**excepted, "expected_task_exceptions": {**excepted["expected_task_exceptions"], "A task the play never had": "a reason"}}, second)
    if len(said) != 1 or "A task the play never had" not in said[0] or "expected_task_exceptions" not in said[0]:
        problems.append(f"an exception naming a task the play does not have should be refused naming it: {said}")
    spec = json.loads(P21_TASKS_INPUT.read_text())
    for label, value, ok in (("a reason", {SMOKE_TASK: "the host's copy is repaired"}, True), ("an empty reason", {SMOKE_TASK: ""}, False),
                             ("a blank reason", {SMOKE_TASK: "  "}, False), ("an empty name", {"": "a reason"}, False),
                             ("a list", [SMOKE_TASK], False), ("a number as the reason", {SMOKE_TASK: 1}, False)):
        rc, out = input_says(rig.tmp, label.replace(" ", "-"), {**spec, "expected_task_exceptions": value})
        if ok and rc != 0:
            problems.append(f"input.py should take expected_task_exceptions with {label}: {rc} {out[-300:]}")
        if not ok and (rc == 0 or "expected_task_exceptions" not in out):
            problems.append(f"input.py should refuse expected_task_exceptions with {label}, naming the field: {rc} {out[-300:]}")
    rc, out = input_says(rig.tmp, "old", spec)
    if rc != 0:
        problems.append(f"an input without expected_task_exceptions should stay valid: {rc} {out[-300:]}")
    book = repo / "deploy" / "aws" / "ansible" / "pilot.yml"
    plain = book.read_text()
    for key, old, new, *says in UNREAD_STRUCTURES:
        if old not in plain:
            problems.append(f"pilot.yml has no {old.strip()!r} to add {key} at")
            continue
        book.write_text(plain.replace(old, new, 1))
        mutated = commit_all(repo, f"the play uses {key}")
        said = refusal(tasks, repo, {**base, "expected_changed_tasks": [*base["expected_changed_tasks"], KRATOS_TASK]}, mutated)
        if (says[0] if says else key) not in said or "pilot.yml" not in said or said.startswith("no refusal"):
            problems.append(f"a play that uses {key} should fail the check, naming {key} and pilot.yml: {said}")
        book.write_text(plain)
        commit_all(repo, f"the play stops using {key}")
    marker = f"    - name: {WIPE_TASK}\n"
    book.write_text(plain.replace(marker, "    -\n      name: A bare-dash task nobody classed\n      ansible.builtin.debug:\n        msg: bare\n\n" + marker, 1))
    bare = commit_all(repo, "a task written with a bare dash")
    said = refusal(tasks, repo, {**base, "expected_changed_tasks": [*base["expected_changed_tasks"], KRATOS_TASK]}, bare)
    if "A bare-dash task nobody classed" not in said or "does not class" not in said:
        problems.append(f"a task written as a bare dash and an indented name should be read, and refused as unclassed naming it: {said}")
    book.write_text(plain)
    commit_all(repo, "the bare-dash task goes")
    check("L.21", "an_input_may_except_a_named_task_with_a_reason_and_the_reader_refuses_play_structure_it_does_not_read", problems)


def append_to(path, text):
    path.write_text(path.read_text() + text)


def NET_IMAGE_PIN(root):
    return re.search(r"(?m)^  net:\n(?:    [^\n]*\n)*?    image: (\S+)", (root / "deploy" / "aws" / "compose.cert.yaml").read_text())[1]


def tasks_rig(tmp, name, change, spec):
    r = RollRig(tmp / name)
    shutil.copy(AWS / "rollout" / "tasks.py", r.repo / "rollout" / "tasks.py")
    play_files(r.root)
    frm = commit_all(r.root, "the release running")
    change(r)
    (r.repo / "pilot-release").write_text(frm + "\n")
    r.commit = commit_all(r.root, "the release")
    r.git("push", "-q", "origin", "main")
    (r.fake / "gh.json").write_text(json.dumps(evidence(sha=r.commit)))
    r.input.write_text(json.dumps({**json.loads(r.input.read_text()), "from": frm, **spec}))
    for phase in ("before", "after"):
        for file, content in canned(phase, r.commit).items():
            for repo in REPO_VARS:
                content = content.replace(digest(repo, FROM_SHA), digest(repo, frm))
            for tag in (frm, r.commit):
                content = content.replace(f"FACT running fbx-net-1 {REGISTRY}/fbx-front@{digest('fbx-front', tag)} yes",
                                          f"FACT running fbx-net-1 {NET_IMAGE_PIN(r.root)} yes")
            if file == "prepull":
                content = content.replace("DONE\n", f"PULL rc=0 1.3 s {NET_IMAGE_PIN(r.root)} present=1\nDONE\n")
            (r.fake / "host" / phase / f"{file}.txt").write_text(content)
    return r


def u1_stopped_before_the_host(r, *says):
    rc, out, err = r.go(step="U1")
    if rc == 0 or any(s not in out + err for s in says) or "facts" in r.ssh_names() or r.began("r", "U2"):
        return f"exit {rc}, host scripts run {r.ssh_names()}: {(out + err)[-400:]}"
    return None


def u1_passed(r):
    rc, out, err = r.go(step="U1")
    end = [l for l in r.record("r") if l["event"] == "end"]
    if rc != 0 or not end or end[-1].get("step") != "U1" or end[-1].get("exit") != 0:
        return f"exit {rc} {end[-1:]}: {(out + err)[-400:]}"
    return None


def roll_u1_refuses_tasks_the_diff_contradicts(rig):
    problems = []
    wipe = lambda r: append_to(r.repo / "pilot-wipe.sh", "true\n")
    bad = u1_stopped_before_the_host(tasks_rig(rig.tmp, "omits", wipe, {"expected_changed_tasks": CHANGED}), WIPE_TASK, "must change")
    if bad:
        problems.append(f"U1 should stop naming {WIPE_TASK!r}, whose source changed, before it reads the host: {bad}")
    bad = u1_passed(tasks_rig(rig.tmp, "lists", wipe, {"expected_changed_tasks": [*CHANGED, WIPE_TASK]}))
    if bad:
        problems.append(f"U1 should pass an input that lists {WIPE_TASK!r}, whose source changed: {bad}")
    check("R.42", "u1_refuses_an_input_whose_changed_tasks_the_diff_from_its_from_contradicts_before_it_reads_the_host", problems)


def roll_task_exceptions_reach_the_log_and_the_record(rig):
    problems = []
    reason = "a Jinja comment; the rendered file is the same"
    comment = lambda r: append_to(r.repo / "kratos.pilot.yml.j2", "{# a note that renders nothing #}\n")
    r = tasks_rig(rig.tmp, "noted", comment, {"expected_changed_tasks": CHANGED, "expected_task_exceptions": {KRATOS_TASK: reason}})
    rc, out, err = r.go(step="U1")
    if rc != 0 or KRATOS_TASK not in out or reason not in out:
        problems.append(f"U1's output should name the excepted task {KRATOS_TASK!r} and its reason: {rc} {(out + err)[-400:]}")
    for clock in ("5000000", "5001000", "5003000", "5006000"):
        (r.fake / "clock").write_text(clock + "\n")
        rc, out, err = r.go()
    body = text(r.config / "rollout-r.txt")
    if rc != 0 or "expected_task_exceptions" not in body or f"{KRATOS_TASK}: {reason}" not in body:
        problems.append(f"the rollout record should carry the excepted task and its reason: {rc} {(out + err)[-300:]} {body[-500:]}")
    plain = tasks_rig(rig.tmp, "plain", lambda r: None, {"expected_changed_tasks": CHANGED})
    for clock in ("5000000", "5001000", "5003000", "5006000"):
        (plain.fake / "clock").write_text(clock + "\n")
        rc, out, err = plain.go()
    body = text(plain.config / "rollout-r.txt")
    if rc != 0 or "expected_task_exceptions: none" not in body:
        problems.append(f"the rollout record of an input without exceptions should say none: {rc} {(out + err)[-300:]} {body[-500:]}")
    check("R.44", "u1_prints_each_task_exception_with_its_reason_and_the_rollout_record_carries_them", problems)


def roll_u1_takes_task_exceptions_and_refuses_unread_play_structure(rig):
    problems = []
    comment = lambda r: append_to(r.repo / "kratos.pilot.yml.j2", "{# a note that renders nothing #}\n")
    bad = u1_stopped_before_the_host(tasks_rig(rig.tmp, "comment", comment, {"expected_changed_tasks": CHANGED}), KRATOS_TASK, "expected_task_exceptions")
    if bad:
        problems.append(f"U1 should stop naming {KRATOS_TASK!r} and expected_task_exceptions after a Jinja comment, before it reads the host: {bad}")
    reason = {KRATOS_TASK: "a Jinja comment; the rendered file is the same"}
    bad = u1_passed(tasks_rig(rig.tmp, "comment-excepted", comment, {"expected_changed_tasks": CHANGED, "expected_task_exceptions": reason}))
    if bad:
        problems.append(f"U1 should pass the Jinja comment when the input names {KRATOS_TASK!r} in expected_task_exceptions: {bad}")
    repaired = {"expected_changed_tasks": [*CHANGED, WIPE_TASK]}
    bad = u1_stopped_before_the_host(tasks_rig(rig.tmp, "repair", lambda r: None, repaired), WIPE_TASK, "cannot change", "expected_task_exceptions")
    if bad:
        problems.append(f"U1 should stop an input that lists {WIPE_TASK!r} with no changed source, naming expected_task_exceptions, before it reads the host: {bad}")
    bad = u1_passed(tasks_rig(rig.tmp, "repair-excepted", lambda r: None, {**repaired, "expected_task_exceptions": {WIPE_TASK: "the host's copy has the wrong mode"}}))
    if bad:
        problems.append(f"U1 should pass {WIPE_TASK!r} named in expected_task_exceptions: {bad}")
    bad = u1_stopped_before_the_host(tasks_rig(rig.tmp, "empty-reason", lambda r: None, {"expected_changed_tasks": CHANGED, "expected_task_exceptions": {WIPE_TASK: ""}}), "expected_task_exceptions")
    if bad:
        problems.append(f"U1 should refuse an exception with an empty reason before it reads the host: {bad}")
    key, old, new = UNREAD_STRUCTURES[0][:3]
    book = lambda r: (r.repo / "ansible" / "pilot.yml").write_text((r.repo / "ansible" / "pilot.yml").read_text().replace(old, new, 1))
    bad = u1_stopped_before_the_host(tasks_rig(rig.tmp, "roles", book, {"expected_changed_tasks": CHANGED}), key, "pilot.yml")
    if bad:
        problems.append(f"U1 should stop a play that uses {key}, before it reads the host: {bad}")
    check("R.43", "u1_takes_a_named_task_exception_with_a_reason_and_refuses_play_structure_it_does_not_read_before_it_reads_the_host", problems)


def roll_u7_checks_the_backup_runs_where_the_play_places_it(rig):
    problems = []
    ok = p14_rig(rig.tmp, "backup-ok")
    plays, rc, out = u7_of(ok)
    if rc != 0:
        problems.append(f"the p14 input on a host changed as traced should pass U7: {rc} {out[-400:]}")
    other = f"{REGISTRY}/fbx-postgres@{digest('fbx-postgres', '2' * 40)}"
    for name, change, says, code in (
            ("postgres image absent", lambda x: ("after", "settings", f"VALUE_HOST FBX_POSTGRES_IMAGE {REGISTRY}/fbx-postgres@{digest('fbx-postgres', x.commit)}", "VALUE_HOST FBX_POSTGRES_IMAGE -"), "FBX_POSTGRES_IMAGE", 31),
            ("data dir zero", lambda x: ("after", "settings", "VALUE_EXCH FBX_DATA_DIR /var/lib/fbx", "VALUE_EXCH FBX_DATA_DIR 0"), "FBX_DATA_DIR", 31),
            ("postgres container elsewhere", lambda x: ("after", "facts", f"FACT running fbx-postgres-1 {REGISTRY}/fbx-postgres@{digest('fbx-postgres', x.commit)} yes", f"FACT running fbx-postgres-1 {other} yes"), "fbx-postgres-1", 29),
            ("unit without an overlay", lambda x: ("after", "settings", " -f compose.pilot-backup.yaml", ""), "compose.pilot-backup.yaml", 31),
            ("changed file missing", lambda x: ("after", "settings", f"FILE_SHA compose.backup.yaml {P14_BACKUP_SHA}", "FILE_SHA compose.backup.yaml -"), "compose.backup.yaml", 31)):
        x = p14_rig(rig.tmp, "backup-" + re.sub(r"\W+", "-", name))
        _, got, said = u7_of(x, (change(x),))
        if got != code or says not in said:
            problems.append(f"{name}: U7 should stop with {code} naming {says}: {got} {said[-400:]}")
    r = p14_rig(rig.tmp, "backup-fifth-omitted", spec={**json.loads(P14_INPUT.read_text()),
                                                        "expected_new_settings": [s for s in P14_SETTINGS if s != "FBX_POSTGRES_IMAGE"]})
    _, got, said = u7_of(r)
    if got == 0 or "FBX_POSTGRES_IMAGE" not in said:
        problems.append(f"a release whose own tree places the fifth image must have the input list it as a new setting: {got} {said[-400:]}")
    base = canned("after", COMMIT)["settings"]
    facts = host_facts(rig.tmp / "required-facts", COMMIT)
    for mode, text, mutate, says in (
            ("settings", base, lambda t: swap(t, f"VALUE_HOST FBX_POSTGRES_IMAGE {REGISTRY}/fbx-postgres@{digest('fbx-postgres', COMMIT)}", "VALUE_HOST FBX_POSTGRES_IMAGE -"), "FBX_POSTGRES_IMAGE"),
            ("settings", base, lambda t: swap(t, "VALUE_EXCH FBX_DATA_DIR /var/lib/fbx", "VALUE_EXCH FBX_DATA_DIR 0"), "FBX_DATA_DIR"),
            ("settings", base, lambda t: re.sub(r"(?m)^UNIT_EXECSTART .*$", "UNIT_EXECSTART -", t), "UNIT_EXECSTART"),
            ("settings", base, lambda t: swap(t, f"FILE_SHA compose.backup.yaml {FILES['compose.backup.yaml']}", "FILE_SHA compose.backup.yaml -"), "compose.backup.yaml"),
            ("facts", facts, lambda t: swap(t, f"FACT image FBX_POSTGRES_IMAGE={REGISTRY}/fbx-postgres@{digest('fbx-postgres', COMMIT)}", "FACT image FBX_POSTGRES_IMAGE=0"), "FBX_POSTGRES_IMAGE")):
        good = subprocess.run([sys.executable, "-I", str(AWS / "rollout" / "required.py"), mode], input=text, capture_output=True, text=True, timeout=60)
        bad = subprocess.run([sys.executable, "-I", str(AWS / "rollout" / "required.py"), mode], input=mutate(text), capture_output=True, text=True, timeout=60)
        if good.returncode != 0 or bad.returncode == 0 or says not in bad.stdout:
            problems.append(f"required.py should accept the traced {mode} record and refuse the bad one naming {says}: {good.returncode} {bad.returncode} {bad.stdout[-200:]}")
    check("R.38", "u7_sees_the_running_postgres_image_the_effective_unit_both_overlays_the_placed_values_and_every_required_file", problems)


def open_rig(tmp, name, sign_up="open"):
    r = RollRig(tmp / name)
    spec = json.loads(r.input.read_text())
    if sign_up is not None:
        spec["sign_up"] = sign_up
    r.input.write_text(json.dumps(spec))
    if sign_up == "open":
        r.host("after", "facts", lambda t: swap(t, "FACT open_registration false", "FACT open_registration true"))
    return r


def roll_open_sign_up_is_a_rollout_input(rig):
    problems = []
    r = open_rig(rig.tmp, "open")
    bad = run_to_w8(r)
    if bad:
        problems.append(bad)
    rc, out, err = r.go(step="W8")
    plays = [l for l in r.log().splitlines() if l.startswith("pilot-play.sh ")]
    want = f"pilot-play.sh {r.commit} invites_enforced=false phase=certification domain=pilot.fbatchex.com"
    if rc != 0 or plays != [want]:
        problems.append(f"sign_up open should make W8 pass invites_enforced=false and nothing else: {rc} {plays}")
    rc, out, err = r.go(step="U7")
    if rc != 0 or "sign-up: closed -> open" not in out or "PASS listeners" not in out or "PASS signup" not in out:
        problems.append(f"an open rollout that ends open should pass U7 and name the change: {rc} {(out + err)[-300:]}")
    if text(r.fake / "signup-calls").split() != ["open"]:
        problems.append(f"U7 of an open rollout should run the open probe only: {text(r.fake / 'signup-calls')!r}")
    rc, out, err = r.go()
    if rc != 75 or text(r.fake / "smoke-args") != "https://pilot.fbatchex.com open":
        problems.append(f"U9 of an open rollout should run the smoke in open mode: {rc} {text(r.fake / 'smoke-args')!r}")
    d = RollRig(rig.tmp / "default")
    run_to_w8(d)
    d.go(step="W8")
    plays = [l for l in d.log().splitlines() if l.startswith("pilot-play.sh ")]
    d.go()
    if "invites_enforced" in "".join(plays) or text(d.fake / "smoke-args") != "https://pilot.fbatchex.com" or text(d.fake / "signup-calls").split() != ["closed"]:
        problems.append(f"with no sign_up the rollout must stay as it was: {plays} {text(d.fake / 'smoke-args')!r} {text(d.fake / 'signup-calls')!r}")
    c = open_rig(rig.tmp, "closing", sign_up="invited")
    c.host("before", "facts", lambda t: swap(t, "FACT open_registration false", "FACT open_registration true"))
    run_to_w8(c)
    c.go(step="W8")
    rc, out, err = c.go(step="U7")
    if rc != 0 or "sign-up: open -> closed" not in out or text(c.fake / "signup-calls").split() != ["closed"]:
        problems.append(f"an invited rollout of an open host should close it and prove it closed: {rc} {(out + err)[-300:]}")
    plants = (
        ("open-requested-host-ends-closed", 28, lambda x: x.host("after", "facts", lambda t: swap(t, "FACT open_registration true", "FACT open_registration false"))),
        ("probe-answers-invitation", 27, lambda x: (x.fake / "signup-status").write_text("403\n")),
        ("probe-registered-someone", 27, lambda x: (x.fake / "signup-status").write_text("200\n")),
        ("probe-no-answer", 27, lambda x: (x.fake / "signup-status").write_text("nothing\n")),
        ("probe-400-not-proved-open", 27, lambda x: (x.fake / "signup-unproved").write_text("")),
        ("identity-lost", 24, lambda x: x.host("after", "sessions", lambda t: sessions_text(ids=IDS[1:]))),
        ("account-lost", 24, lambda x: x.host("after", "record", lambda t: swap(t, f"KEYSTORE_ACCOUNT {ACCOUNTS[0]}\n", "")
                                              .replace("KEYSTORE_ACCOUNTS total 19", "KEYSTORE_ACCOUNTS total 18"))),
    )
    for name, code, plant in plants:
        x = open_rig(rig.tmp, name)
        run_to_w8(x)
        x.go(step="W8")
        plant(x)
        rc, out, err = x.go(step="U7")
        ended = [l for l in x.record("r") if l["step"] == "U7" and l["event"] == "end"]
        if rc != code or not ended or ended[-1]["exit"] != code:
            problems.append(f"{name}: an open rollout should stop U7 with {code}, got {rc}: {(out + err)[-250:]}")
    u = RollRig(rig.tmp / "closed-403-not-proved")
    run_to_w8(u)
    u.go(step="W8")
    (u.fake / "signup-unproved").write_text("")
    rc, out, err = u.go(step="U7")
    if rc != 27:
        problems.append(f"a closed probe that answered 403 without proving the proxy's invite refusal should stop U7 with 27: {rc} {(out + err)[-250:]}")
    n = open_rig(rig.tmp, "strangers")
    n.host("after", "sessions", lambda t: sessions_text(ids=IDS + [NEW_ID, "f7" * 8]))
    run_to_w8(n)
    n.go(step="W8")
    rc, out, err = n.go(step="U7")
    if rc != 0 or "identities: 2 new since the before-record" not in out:
        problems.append(f"identities made by strangers must not fail an open rollout, and U7 reports how many: {rc} {(out + err)[-300:]}")
    check("R.25", "open_sign_up_is_a_reviewed_input_the_play_the_probe_and_the_comparison_follow", problems)


def orders_line(ids, lots, accounts=1):
    return f"OPEN_GTC_ORDERS total {len(ids)} tester {len(ids)} tester_order_ids {ids} tester_open_lots {lots} ioc_accepted 4\nTESTER_ACCOUNTS_WITH_OPEN_ORDERS {accounts}\n"


def roll_testers_own_acts_are_reported(rig):
    problems = []
    r = RollRig(rig.tmp / "acts")
    bad = run_to_w8(r)
    r.go(step="W8")
    rc, out, err = r.go(step="U7")
    problems += [f"the rig should pass U7 before any act: {bad} {rc} {(out + err)[-200:]}"] if bad or rc != 0 else []
    rolldir = r.config / "pilot-rollout-r"
    first, more = "d4" * 8, [f"{n:016x}" for n in (1, 2, 3)]
    signed = lambda names, **kw: sessions_text(sessions=tuple((n, FAR) for n in names), **kw)
    three = signed(more, total=9)
    early = sessions_text(sessions=((more[0], NOW_AFTER - 60), (more[1], FAR), (more[2], FAR)), total=9)
    old = orders_line([36341], 20000)
    acts = (
        ("the only signed-in tester logs out", 0, "sessions", signed([first]), signed([]), "1 ended before they expire"),
        ("five wrong codes delete one tester's rows", 0, "sessions", signed([first], total=9), signed([], total=6), "1 ended before they expire"),
        ("two of three log out", 0, "sessions", three, signed(more[:1], total=9), "2 ended before they expire"),
        ("two testers log out and a third session expires", 0, "sessions", early, signed([], total=9), "2 ended before they expire"),
        ("nobody was signed in and one tester's few rows go", 0, "sessions", signed([], total=9), signed([], total=7), "0 ended before they expire"),
        ("the session table is lost and someone signs in again", 25, "sessions", signed([first], total=9), signed(more[:1], total=1), "the session table lost its rows"),
        ("the session table is lost with nobody signed in", 25, "sessions", signed([], total=9), signed([], total=0), "the session table lost its rows"),
        ("three signed-in testers are all signed out", 25, "sessions", three, signed([], total=9), "every session of 3 or more testers"),
        ("the session count is not said", 25, "sessions", three, three.replace(" total 9", ""), "KRATOS_SESSIONS"),
        ("a tester cancels the order", 0, "record", old, orders_line([], 0, 0), "0 new, 1 gone"),
        ("a part of the order fills", 0, "record", old, orders_line([36341], 10000), "0 new, 0 gone"),
        ("a tester places an order after the before-record", 0, "record", old, orders_line([36341, 3030046], 30000, 2), "1 new, 0 gone"),
        ("an order older than the before-record appears", 26, "record", old, orders_line([36341, 3030045], 30000, 2), "no journal row after the before-record"),
        ("an order past the journal's head appears", 26, "record", old, orders_line([36341, 3041557], 30000, 2), "no journal row after the before-record"),
        ("one more account holds orders and no order is new", 26, "record", old, orders_line([36341], 20000, 2), "no journal row after the before-record"),
    )
    for what, code, name, before, after, says in acts:
        b, a = rolldir / "before" / f"{name}.txt", rolldir / "after" / f"{name}.txt"
        kept = b.read_text(), a.read_text()
        for f, body, said in ((b, kept[0], before), (a, kept[1], after)):
            f.write_text(said if name == "sessions" else swap(body, old, said))
        rc, out, err = r.go(step="U7")
        if rc != code or says not in out:
            problems.append(f"{what}: U7 should end {code} and say {says!r}: {rc} {[l for l in out.splitlines() if re.search('session|order', l)]} {err[-200:]}")
        b.write_text(kept[0])
        a.write_text(kept[1])
    still = rolldir / "after" / "record.txt"
    still.write_text(swap(swap(still.read_text(), "J_HEAD 3041556 count 3041556", "J_HEAD 3030045 count 3030045"), old, orders_line([], 0, 0)))
    rc, out, err = r.go(step="U7")
    if rc != 26 or "no journal row after the before-record" not in out:
        problems.append(f"an order gone from a journal with no new row should stop U7 with 26: {rc} {(out + err)[-250:]}")
    r.go(rollout="again", step="U2")
    if r.ssh_names().index("pgstate") > r.ssh_names().index("record"):
        problems.append("U2 should read the journal's head before the orders, or an order placed between the two reads looks unexplained")
    check("R.58", "u7_reports_what_testers_did_themselves_and_stops_on_a_lost_table_a_mass_sign_out_or_an_order_no_row_explains", problems)


SMOKE_AT_FAKES = """import json, os, sys, types
here, mode, plan = sys.argv[1], sys.argv[2], json.loads(sys.argv[3])
sys.path.insert(0, here)
import kratos_flows as k, pilot_smoke as ps, pilot_rollout_smoke as smoke
trace = os.environ.get("FBX_SMOKE_TRACE")
def note(event):
    if trace:
        with open(trace, "a") as f:
            f.write(event + "\\n")
state = {"next": 0, "orders": {}}
class C:
    def __init__(self, base, jar=None):
        self.base, self.jar = base, jar
    def call(self, method, path, body=None, extra=None, *, timeout=30):
        if path == "/v1/feedback":
            note("feedback")
            return tuple(plan.get("feedback", [200, {"received": True}]))
        return self.ready(method, path, body, extra)
    def ready(self, method, path, body=None, extra=None, tries=None, wait=None):
        if path == "/v1/guest/browser" and method == "POST":
            note("guest create")
            if "guest" in plan:
                return tuple(plan["guest"])
            self.jar = "guest"
            return (200, {"guest": True})
        if path == "/v1/balance" and self.jar == "guest":
            note("guest balance")
            return (200, {"usdt_available": "10000.000000"})
        if path == "/v1/markets":
            note("markets")
            return (200, plan.get("markets", {"reference": {"price": "105100.00"}, "accepted": {"buy_max": "115610.00", "sell_min": "94590.00"}, "lot": "0.0001", "seal_interval_ms": 500}))
        if path == "/v1/session":
            if self.jar == "guest" and state.get("guest_closed"):
                return (401, {"code": "session"})
            return (200, {"account": self.jar or "a", "csrf": "csrf", "opened": {"gen": "g", "seq": 1}})
        if path.startswith("/v1/history"):
            note("history")
            n = state["orders"].get(self.jar)
            filled = n is not None and not plan.get("no_fill")
            return (200, {"entries": [{"kind": "fill", "body": {"order": n, "lots": 1, "price": 10510000}}] if filled else []})
        return (404, {"code": "not_found"})
def ssh(cmd, **kw):
    note("ssh " + cmd)
    return types.SimpleNamespace(returncode=0, stdout="0 0 0 0", stderr="")
def code(address, since, seen=()):
    return ("key", b"", None if seen and "code" in plan else "123456")
ps.Pilot = lambda *a: types.SimpleNamespace(auth="auth", ssh=ssh, code=code)
def sign_in(auth, address, *a):
    note("sign_in " + address)
    return types.SimpleNamespace(jar=address), 200, {"authenticator_assurance_level": "aal2"}
ps.sign_in = sign_in
def session_write(c, o, method, path, body=None):
    if path == "/v1/session":
        return (200, {"account": c.jar, "csrf": "csrf", "opened": {"gen": "g", "seq": 1}})
    if path == "/v1/faucet":
        if c.jar == "guest":
            note("guest claim refused")
            return (409, {"code": "faucet_used"})
        note("faucet")
        return tuple(plan.get("faucet", [200, {"reply": "done"}]))
    if path == "/v1/orders" and method == "POST":
        if c.jar == "guest" or body["client_id"] > 2:
            note("guest trade " + body["side"])
        else:
            note("order " + body["side"])
        if "orders" in plan:
            return tuple(plan["orders"])
        state["next"] += 1
        state["orders"][c.jar] = state["next"]
        return (200, {"reply": "accepted", "order": state["next"]})
    if path == "/v1/orders" and method == "DELETE":
        note("cancel")
        return tuple(plan.get("cancel", [200, {"cancelled": [], "queued": []}]))
    if path == "/v1/feedback":
        note("feedback")
        return (200, {"received": True})
    if path == "/v1/guest" and method == "DELETE" and c.jar == "guest":
        note("guest close")
        state["guest_closed"] = True
        return (200, {"cancelled": [], "queued": []})
    return (404, {"code": "not_found"})
ps.session_write = session_write
k.Client = C
k.start = lambda *a: {"ui": {"nodes": [{"attributes": {"id": "totp_secret_key", "text": {"text": "GEZDGNBVGY3TQOJQ"}}}]}}
def submit(c, kind, flow, body):
    note("submit " + kind)
    return tuple(plan.get("code" if "email" in body else kind, [200, {"state": "passed_challenge"}]))
k.submit = submit
k.step_after = lambda after: 1
sys.argv = ["pilot_rollout_smoke.py", "https://x", mode]
smoke.main()
"""


def the_smoke_names_the_part_a_full_day_kept_it_from(rig):
    problems = []
    full = lambda code: [429, {"code": code, "message": "try again tomorrow"}]
    trace = rig.config / "smoke-trace"
    for what, mode, plan, want, skipped in (
            ("a day with places", "open", {}, 0, None),
            ("no sign-up place left", "open", {"registration": full("signup_paused")}, 0, "sign-up"),
            ("no emailed code left for the sign-up", "open", {"registration": full("email_paused")}, 0, "sign-up"),
            ("no emailed code left for the smoke's request", "open", {"code": full("email_paused")}, 0, "verification"),
            ("no signed-out feedback left", "invited", {"feedback": full("feedback_paused")}, 0, "signed-out feedback"),
            ("no code left on an invited pilot", "invited", {"registration": full("email_paused")}, 1, None),
            ("no code left for a request on an invited pilot", "invited", {"code": full("email_paused")}, 1, None),
            ("no sign-up place on an invited pilot", "invited", {"registration": full("signup_paused")}, 1, None),
            ("too many sign-ups from this network", "open", {"registration": full("signup_rate")}, 1, None),
            ("too much feedback from this network", "open", {"feedback": full("feedback_rate")}, 1, None),
            ("a pause without 429", "open", {"registration": [503, {"code": "signup_paused"}]}, 1, None)):
        trace.unlink(missing_ok=True)
        x = subprocess.run([sys.executable, "-I", "-c", SMOKE_AT_FAKES, str(ROOT / "check"), mode, json.dumps(plan)], capture_output=True, text=True,
                           timeout=60, check=False,
                           env={**os.environ, "FBX_PILOT_CONFIG": str(rig.config), "FBX_SMOKE_TRACE": str(trace)})
        named = re.findall(r"^\[[^]]*\] NOT EXERCISED ([^:]+): 429 [a-z]+_paused$", x.stdout, re.M)
        events = trace.read_text().splitlines() if trace.exists() else []
        if x.returncode != want or named != ([skipped] if skipped else []):
            problems.append(f"{what}, {mode}: the smoke should exit {want} and name {skipped} as not exercised: {x.returncode} {named} {(x.stdout + x.stderr)[-300:]}")
        elif want == 0 and skipped in (None, "signed-out feedback"):
            whole = events.count("faucet") == 2 and events.count("order sell") == 1 and events.count("order buy") == 1 \
                and events.count("cancel") == 4 and events.count("history") >= 4 \
                and all(e in events for e in ("guest create", "guest balance", "guest claim refused",
                                               "guest trade sell", "guest trade buy", "guest close")) \
                and len([e for e in events if e.startswith("sign_in ")]) == 2 \
                and any("pilot-smoke-cleanup.sh " in e and "--count" not in e for e in events)
            if not whole:
                problems.append(f"{what}, {mode}: a whole smoke should sign in both accounts, claim the faucet twice, place a sell and a buy, "
                                f"read fills, cancel twice and clean up: {events}")
        elif "faucet" in events:
            problems.append(f"{what}, {mode}: the smoke reached the faucet though it should stop earlier: {events}")
    check("R.59", "the_smoke_passes_a_full_day_only_by_naming_the_part_it_did_not_exercise", problems)


def roll_a_smoke_with_a_part_left_out_is_counted_until_one_runs_whole(rig):
    problems = []
    r = open_rig(rig.tmp, "paused")
    run_to_w8(r)
    r.go(step="W8")
    (r.fake / "signup-status").write_text("429\n")
    rc, out, err = r.go(step="U7")
    if rc != 0 or "NOTE sign-up: open, but Kratos's own answer was not exercised" not in out:
        problems.append(f"U7 should pass a probe the full day paused and say what it did not see: {rc} {(out + err)[-300:]}")
    left = r.config / "pilot-smoke-not-exercised"
    (r.fake / "smoke-out").write_text("[01:02:03Z] NOT EXERCISED sign-up: 429 signup_paused\n")
    rc, out, err = r.go()
    if rc != 75 or "the smoke left out sign-up: 429 signup_paused" not in out or "registered, verified" in out or not re.fullmatch(r"\d+ r sign-up: 429 signup_paused\n", text(left)):
        problems.append(f"U9 should pass, say what the smoke left out and count it for the feedback watch: {rc} {text(left)!r} {(out + err)[-300:]}")
    rc, out, err = through(r, ("5001000",))
    if rc != 0 or "NOT EXERCISED sign-up" not in text(r.config / "rollout-r.txt"):
        problems.append(f"the record file should name the part the smoke left out: {rc} {(out + err)[-200:]}")
    (r.fake / "smoke-out").unlink()
    rc, out, err = r.go(step="U9")
    if rc != 0 or left.exists() or "no faucet" in out or "no order" in out or "claimed the faucet" not in out or "filled" not in out:
        problems.append(f"a whole smoke should end the count and name the faucet claim and the fill: {rc} {left.exists()} {out[-300:]}")
    env = {**os.environ, **r.env, "PATH": f"{r.bin}:{os.environ['PATH']}", "FAKE": str(r.fake), "FBX_PILOT_CONFIG": str(r.config), "AWS_PROFILE": "fbx-pilot"}
    for said, want in (("FEEDBACK_UNLISTED 5 SMOKE 2\nDONE\n", (0, "UNREAD 3\n")), ("DONE\n", (1, ""))):
        r.host("after", "feedback-count", lambda t: said)
        x = subprocess.run(["bash", str(r.repo / "pilot-rollout.sh"), "unread-1", "unread"], env=env, capture_output=True, text=True, timeout=120, check=False, cwd=r.root)
        if (x.returncode, x.stdout) != want or (r.config / "pilot-rollout-unread-1.jsonl").exists():
            problems.append(f"unread should print the count alone, write no record and fail without one: {x.returncode} {x.stdout!r} {x.stderr[-200:]}")
    check("R.60", "a_smoke_or_probe_a_full_day_paused_passes_names_the_part_and_stays_counted_until_a_whole_one", problems)


ROLLOUT_SMOKE_MARKET = {"market": "BTC/USDT", "tick": "0.01", "lot": "0.0001",
                        "reference": {"price": "105100.00", "time": "2026-12-04T03:14:07.250000Z"},
                        "collar_percent": "10", "accepted": {"buy_max": "115610.00", "sell_min": "94590.00"},
                        "generation": "3d3c734b3f46c707dd2fe9226d1e3cfc", "faucet": True, "sign_up": "invited", "seal_interval_ms": 500}
ROLLOUT_SMOKE_RUN = "20261210t010203z-0123abcd"
ROLLOUT_SMOKE_A = f"smoke-{ROLLOUT_SMOKE_RUN}-a@pilot.fbatchex.com"
ROLLOUT_SMOKE_B = f"smoke-{ROLLOUT_SMOKE_RUN}-b@pilot.fbatchex.com"
ROLLOUT_SMOKE_ORIGIN = "https://pilot.fbatchex.com"


def the_smoke_claims_the_faucet_trades_reads_fills_cancels_and_cleans_both(rig):
    number, name = "R.61", "both_smoke_accounts_prove_their_own_fill_even_when_resting_orders_take_one_side"
    problems = []
    guest_account = "guest"
    sys.path.insert(0, str(ROOT / "check"))
    try:
        import pilot_smoke_selftest as pss
        import kratos_flows as k
        import pilot_smoke as ps
        import pilot_rollout_smoke as smoke
    finally:
        sys.path.pop(0)

    class RolloutHost(pss.SmokeHost):
        def __init__(self, **scenario):
            super().__init__(**scenario)
            self.open_registration = scenario.get("open_registration", False)
            self.market = scenario.get("market", ROLLOUT_SMOKE_MARKET)
            self.faucet_reply = scenario.get("faucet_reply")
            self.order_reply = scenario.get("order_reply")
            self.cancel_reply = scenario.get("cancel_reply")
            self.guest_reply = scenario.get("guest_reply")
            self.guest_active = False
            self.fill_sides = scenario.get("fill_sides", ("sell", "buy"))
            self.liquid_side = scenario.get("liquid_side")
            self.fill_price = scenario.get("fill_price", 10510000)
            self.calls, self.registered, self.open_orders, self.fills = [], [], {}, {}
            self.cancelling = set()
            self.elapsed, self.sleeps = 0, []
            self.order_seq = 0

        def sleep(self, seconds):
            self.sleeps.append(seconds)
            self.elapsed += seconds
            if seconds >= self.market["seal_interval_ms"] / 1000:
                for acct in self.cancelling:
                    self.open_orders[acct] = []
                self.cancelling.clear()
                if self.liquid_side is None:
                    self.cross()
                else:
                    for acct, orders in self.open_orders.items():
                        for order in orders[:]:
                            if order["side"] == self.liquid_side:
                                orders.remove(order)
                                self.fills.setdefault(acct, []).append(order["id"])

        def ticks(self, field):
            accepted = self.market.get("accepted") if isinstance(self.market, dict) else None
            if not isinstance(accepted, dict) or not isinstance(accepted.get(field), str):
                return None
            try:
                return int(decimal.Decimal(accepted[field]) * 100)
            except decimal.InvalidOperation:
                return None

        def place(self, account, body):
            reference = self.market.get("reference") if isinstance(self.market, dict) else None
            accepted = self.market.get("accepted") if isinstance(self.market, dict) else None
            if not isinstance(reference, dict) or not isinstance(accepted, dict):
                return (409, {"code": "no_reference", "message": "no_reference"})
            try:
                price, lots = int(body.get("price")), int(body.get("lots"))
            except (TypeError, ValueError):
                return (400, {"code": "body", "message": "body"})
            side = body.get("side")
            if side not in ("buy", "sell") or body.get("tif") not in ("gtc", "ioc") or lots < 1:
                return (400, {"code": "body", "message": "body"})
            if (side == "sell" and price < self.ticks("sell_min")) or (side == "buy" and price > self.ticks("buy_max")):
                return (409, {"code": "collar", "message": "collar"})
            if account in self.cancelling:
                return (409, {"code": "self_trade"})
            self.order_seq += 1
            order = {**body, "id": self.order_seq, "account": account}
            self.orders.append(order)
            self.open_orders.setdefault(account, []).append(order)
            return (200, {"reply": "accepted", "order": order["id"]})

        def cross(self):
            for a_account, a_orders in list(self.open_orders.items()):
                for a_order in list(a_orders):
                    for b_account, b_orders in list(self.open_orders.items()):
                        if b_account == a_account:
                            continue
                        for b_order in list(b_orders):
                            sell = a_order if a_order.get("side") == "sell" else b_order
                            buy = b_order if a_order.get("side") == "sell" else a_order
                            if a_order.get("side") == b_order.get("side") or buy.get("price", 0) < sell.get("price", 0):
                                continue
                            self.open_orders[a_account].remove(a_order)
                            self.open_orders[b_account].remove(b_order)
                            for acct, order in ((a_account, a_order), (b_account, b_order)):
                                if order.get("side") in self.fill_sides:
                                    self.fills.setdefault(acct, []).append(order["id"])
                            return

        def faucet_answer(self, account):
            reply = self.faucet_reply
            return reply(account) if callable(reply) else reply

        def order_answer(self, account, body):
            reply = self.order_reply
            return reply(account, body) if callable(reply) else reply

        def cancel_answer(self, account):
            reply = self.cancel_reply
            return reply(account) if callable(reply) else reply

    class RolloutStub(pss.SmokeStub):
        def account(self):
            if self.server.host.guest_active and "fbx_guest=rollout-guest" in (self.headers.get("Cookie") or "").split("; "):
                return guest_account
            return super().account()

        def kratos(self, kind, fid, body):
            h = self.server.host
            if kind == "registration":
                email = body["traits"]["email"]
                if not h.open_registration and email not in h.invited:
                    return self.send(403, {"code": "invite"})
                h.registered.append(email)
                h.identities[email] = {"password": body["password"], "totp": False,
                                       "account": pss.ACCOUNT if email.endswith(f"-a@{pss.DOMAIN}") else pss.OTHER_ACCOUNT}
                return self.signed(200, {"identity": {"traits": {"email": email}}}, h.new_session(email))
            return super().kratos(kind, fid, body)

        def do_GET(self):
            h = self.server.host
            path, _, query = self.path.partition("?")
            acct = self.account()
            if path == "/v1/session" and acct == guest_account:
                return self.send(200, {"account": acct, "guest": True, "csrf": pss.CSRF,
                                       "opened": {"gen": pss.GENERATION, "seq": 1}})
            if path == "/v1/markets":
                h.calls.append({"method": "GET", "path": path})
                return self.send(200, h.market)
            if path == "/v1/orders/open":
                return self.send(200, {"orders": h.open_orders.get(acct, [])}) if acct else self.refuse(401, "session")
            if path == "/v1/history":
                if acct is None:
                    return self.refuse(401, "session")
                h.calls.append({"method": "GET", "path": path, "account": acct, "query": query})
                entries = [{"position": {"gen": pss.GENERATION, "seq": n + 1}, "time": "2026-12-04T03:14:07Z",
                            "kind": "fill", "body": {"order": order, "lots": 1, "price": h.fill_price, "fee": 0}}
                           for n, order in enumerate(h.fills.get(acct, []))]
                return self.send(200, {"entries": entries, "next": None, "watermark": {"gen": pss.GENERATION, "seq": 1},
                                       "generation": pss.GENERATION})
            return super().do_GET()

        def do_POST(self):
            h = self.server.host
            path, _, query = self.path.partition("?")
            if path == "/v1/guest/browser":
                body = self.body()
                h.calls.append({"method": "POST", "path": path, "origin": self.headers.get("Origin"), "body": body})
                if self.headers.get("Origin") != h.origin or body:
                    return self.refuse(403, "csrf")
                if h.guest_reply is not None:
                    return self.send(*h.guest_reply)
                h.credit(guest_account, "btc", pss.BTC_FAUCET_SATS)
                h.credit(guest_account, "usdt", pss.USDT_FAUCET_MICROS)
                h.guest_active = True
                return self.send(200, {"guest": True}, headers={"Content-Type": "application/json",
                                 "Set-Cookie": "fbx_guest=rollout-guest; Path=/; HttpOnly; SameSite=Lax"})
            if path == "/v1/feedback":
                s = self.session()
                if s is None:
                    body = self.body()
                    h.calls.append({"method": "POST", "path": path, "account": None, "body": body,
                                    "origin": self.headers.get("Origin"), "csrf": self.headers.get("X-CSRF-Token")})
                else:
                    _, body = self.written()
                    if body is None:
                        return
                    h.calls.append({"method": "POST", "path": path, "account": self.account(), "body": body,
                                    "origin": self.headers.get("Origin"), "csrf": self.headers.get("X-CSRF-Token")})
                return self.send(200, {"received": True})
            if path in ("/v1/faucet", "/v1/orders"):
                acct = self.account()
                if acct is None:
                    self.body()
                    return self.refuse(401, "session")
                _, body = self.written()
                if body is None:
                    return
                h.calls.append({"method": "POST", "path": path, "account": acct, "body": body,
                                "origin": self.headers.get("Origin"), "csrf": self.headers.get("X-CSRF-Token")})
                if path == "/v1/faucet":
                    if acct == guest_account:
                        return self.refuse(409, "faucet_used")
                    reply = h.faucet_answer(acct)
                    if reply is not None:
                        return self.send(*reply)
                    h.credit(acct, "btc", pss.BTC_FAUCET_SATS)
                    h.credit(acct, "usdt", pss.USDT_FAUCET_MICROS)
                    return self.send(200, {"reply": "done"})
                reply = h.order_answer(acct, body)
                return self.send(*(reply if reply is not None else h.place(acct, body)))
            return super().do_POST()

        def do_DELETE(self):
            h = self.server.host
            if self.path in ("/v1/orders", "/v1/guest"):
                acct = self.account()
                if acct is None:
                    self.body()
                    return self.refuse(401, "session")
                _, body = self.written()
                if body is None:
                    return
                h.calls.append({"method": "DELETE", "path": self.path, "account": acct, "body": body,
                                "origin": self.headers.get("Origin"), "csrf": self.headers.get("X-CSRF-Token")})
                if self.path == "/v1/guest":
                    if acct != guest_account:
                        return self.refuse(403, "scope")
                    h.guest_active = False
                    h.open_orders[acct] = []
                    return self.send(200, {"cancelled": [], "queued": []})
                reply = h.cancel_answer(acct)
                if reply is not None:
                    return self.send(*reply)
                cancelled = [o["id"] for o in h.open_orders.get(acct, [])]
                if h.liquid_side and cancelled:
                    h.cancelling.add(acct)
                    return self.send(200, {"cancelled": [], "queued": cancelled})
                h.open_orders[acct] = []
                return self.send(200, {"cancelled": cancelled, "queued": []})
            return super().do_DELETE()

    class RolloutPilot:
        def __init__(self, origin, host):
            self.auth, self.host, self.calls, self.cleaned, self.invited_runs, self.codes = origin + "/auth", host, [], [], [], 0

        def ssh(self, command, check=True):
            self.calls.append(command)
            if "pilot-smoke-invite.sh add " in command:
                run = command.rsplit(" ", 1)[-1]
                self.invited_runs.append(run)
                self.host.invited |= {f"smoke-{run}-a@{pss.DOMAIN}", f"smoke-{run}-b@{pss.DOMAIN}"}
            elif "pilot-smoke-cleanup.sh --count " in command:
                run = command.rsplit(" ", 1)[-1]
                left = [e for e in self.host.identities if e.startswith(f"smoke-{run}-")]
                return subprocess.CompletedProcess(command, 0, f"{len(left)} identities and 0 invites\n", "")
            elif "pilot-smoke-cleanup.sh " in command:
                run = command.rsplit(" ", 1)[-1]
                gone = [e for e in list(self.host.identities) if e.startswith(f"smoke-{run}-")]
                for email in gone:
                    del self.host.identities[email]
                    for s in self.host.sessions.values():
                        if s["email"] == email:
                            s["revoked"] = True
                self.cleaned.extend(gone)
            return subprocess.CompletedProcess(command, 0, "", "")

        def code(self, address, since, seen=()):
            self.codes += 1
            code = f"{100000 + self.codes}"
            self.host.codes[address] = code
            return f"mail-{self.codes}", pss.MAIL.replace(b"482913", code.encode()), code

    counter = [0]

    def run_case(mode, fill_wait=None, **scenario):
        counter[0] += 1
        host = RolloutHost(open_registration=(mode == "open"), **scenario)
        with pss.stub(RolloutStub, host=host) as (origin, host):
            host.origin = ROLLOUT_SMOKE_ORIGIN
            pilot = RolloutPilot(origin, host)
            fast = rig.tmp / f"fast-budget-{counter[0]}.rs"
            text = k.BUDGET.read_text()
            for old, new in (("pub const RETRY_AFTER: Duration = ms(2_000);", "pub const RETRY_AFTER: Duration = ms(1);"),
                             ("pub const RETRY_AFTER_HELD: Duration = ms(60_000);", "pub const RETRY_AFTER_HELD: Duration = ms(1);")):
                if old not in text:
                    raise RuntimeError(f"the budget does not declare {old}")
                text = text.replace(old, new)
            fast.write_text(text)
            real_init, real_budget, real_step, real_pilot, real_run_id, real_fill = k.Client.__init__, k.BUDGET, k.step_after, ps.Pilot, ps.run_id, ps.FILL_WAIT_S
            old_argv, real_time, said = sys.argv, smoke.time, io.StringIO()
            try:
                k.BUDGET = fast
                k.step_after = lambda after: int(after) + 1
                k.Client.__init__ = lambda self, base, jar=None: real_init(self, base.replace(ROLLOUT_SMOKE_ORIGIN, origin), jar)
                ps.Pilot = lambda origin_arg, config_arg: pilot
                ps.run_id = lambda: ROLLOUT_SMOKE_RUN
                smoke.time = SimpleNamespace(monotonic=lambda: host.elapsed, sleep=host.sleep, strftime=time.strftime, gmtime=time.gmtime)
                ps.FILL_WAIT_S = fill_wait if fill_wait is not None else 6
                sys.argv = ["pilot_rollout_smoke.py", ROLLOUT_SMOKE_ORIGIN, mode]
                with contextlib.redirect_stdout(said):
                    try:
                        smoke.main()
                        code = 0
                    except SystemExit as exit_:
                        code = exit_.code if isinstance(exit_.code, int) else 1
            finally:
                k.Client.__init__, k.BUDGET, k.step_after, ps.Pilot, ps.run_id, ps.FILL_WAIT_S = real_init, real_budget, real_step, real_pilot, real_run_id, real_fill
                smoke.time = real_time
                sys.argv = old_argv
        return code, said.getvalue(), host, pilot

    def cleaned_both(host, pilot):
        count = [c for c in pilot.calls if "pilot-smoke-cleanup.sh --count " in c]
        return sorted(pilot.cleaned) == sorted([ROLLOUT_SMOKE_A, ROLLOUT_SMOKE_B]) and not host.identities and len(count) == 1

    for mode in ("invited", "open"):
        code, said, host, pilot = run_case(mode)
        guest_start = next((i for i, c in enumerate(host.calls) if c["path"] == "/v1/guest/browser"), len(host.calls))
        tester_calls = host.calls[:guest_start]
        guest_calls = host.calls[guest_start:]
        faucet = [c for c in tester_calls if c["path"] == "/v1/faucet"]
        orders = [c for c in tester_calls if c["method"] == "POST" and c["path"] == "/v1/orders"]
        history = [c for c in tester_calls if c["path"] == "/v1/history"]
        cancel = [c for c in tester_calls if c["method"] == "DELETE" and c["path"] == "/v1/orders"]
        invites = [c for c in pilot.calls if "pilot-smoke-invite.sh add " in c]
        order_at = [i for i, c in enumerate(tester_calls) if c["method"] == "POST" and c["path"] == "/v1/orders"]
        history_at = [i for i, c in enumerate(tester_calls) if c["path"] == "/v1/history"]
        cancel_at = [i for i, c in enumerate(tester_calls) if c["method"] == "DELETE" and c["path"] == "/v1/orders"]
        if code != 0 or "RESULT PASS" not in said or "NOT EXERCISED" in said:
            problems.append(f"{mode}: the whole smoke should pass: {code} {said[-400:]}")
        if not cleaned_both(host, pilot):
            problems.append(f"{mode}: the cleanup should remove both smoke identities {pilot.cleaned} and count none left")
        if sorted(host.registered) != sorted([ROLLOUT_SMOKE_A, ROLLOUT_SMOKE_B]):
            problems.append(f"{mode}: both smoke addresses should register, not {host.registered}")
        if len(invites) != (0 if mode == "open" else 1):
            problems.append(f"{mode}: the invite command ran {len(invites)} times")
        if len(faucet) != 2 or {c["account"] for c in faucet} != {pss.ACCOUNT, pss.OTHER_ACCOUNT} \
                or any(c["origin"] != ROLLOUT_SMOKE_ORIGIN or c["csrf"] != pss.CSRF or c["body"] != {} for c in faucet):
            problems.append(f"{mode}: both accounts should claim the faucet with the session's CSRF token and origin: {faucet}")
        if not any(c["method"] == "GET" and c["path"] == "/v1/markets" for c in host.calls):
            problems.append(f"{mode}: the smoke never read /v1/markets")
        if len(orders) != 2 or [(c["account"], c["body"].get("side")) for c in orders] != [(pss.ACCOUNT, "sell"), (pss.OTHER_ACCOUNT, "buy")]:
            problems.append(f"{mode}: the first account should place the sell and the second the buy: {orders}")
        else:
            price = int(decimal.Decimal(ROLLOUT_SMOKE_MARKET["reference"]["price"]) * 100)
            if any(c["body"].get("lots") != 1 or c["body"].get("tif") != "gtc" or c["body"].get("client_id") != 1 for c in orders):
                problems.append(f"{mode}: both orders should be one lot, gtc, client_id 1: {orders}")
            if any(c["body"].get("price") != price for c in orders):
                problems.append(f"{mode}: both orders should be priced at the reference's {price} ticks: {orders}")
            if orders[1]["body"].get("price", 0) < orders[0]["body"].get("price", 0):
                problems.append(f"{mode}: the buy should cross the sell: {orders}")
            if any(c["origin"] != ROLLOUT_SMOKE_ORIGIN or c["csrf"] != pss.CSRF for c in orders):
                problems.append(f"{mode}: the orders should carry the session's origin and CSRF token: {orders}")
        if {c["account"] for c in history} != {pss.ACCOUNT, pss.OTHER_ACCOUNT} or any("from_gen=" not in c["query"] or "from_seq=" not in c["query"] for c in history):
            problems.append(f"{mode}: both accounts should read their history from their opening position: {history}")
        if len(cancel) != 2 or {c["account"] for c in cancel} != {pss.ACCOUNT, pss.OTHER_ACCOUNT} \
                or any(c["origin"] != ROLLOUT_SMOKE_ORIGIN or c["csrf"] != pss.CSRF for c in cancel):
            problems.append(f"{mode}: both accounts should cancel what is left with the session's origin and CSRF token: {cancel}")
        if order_at and cancel_at and history_at and min(cancel_at) <= max(history_at):
            problems.append(f"{mode}: the cancels should follow the fills read: orders {order_at}, history {history_at}, cancel {cancel_at}")
        guest_writes = [c for c in guest_calls if c.get("account") == guest_account and c["method"] != "GET"]
        if [(c["method"], c["path"]) for c in guest_writes] != [
                ("POST", "/v1/faucet"), ("POST", "/v1/orders"), ("DELETE", "/v1/orders"), ("DELETE", "/v1/guest")]:
            problems.append(f"{mode}: the guest should check its claim, trade and close: {guest_writes}")
        expected_fills = {pss.ACCOUNT: 2, pss.OTHER_ACCOUNT: 1, guest_account: 1}
        fills = {acct: len(host.fills.get(acct, [])) for acct in expected_fills}
        if host.guest_active or any(host.open_orders.values()) or fills != expected_fills:
            problems.append(f"{mode}: the tester and guest orders should fill and leave nothing open: fills {host.fills}, open {host.open_orders}")
        tester_guest_order = [c["body"]["client_id"] for c in guest_calls if c.get("account") == pss.ACCOUNT
                              and c["method"] == "POST" and c["path"] == "/v1/orders"]
        if tester_guest_order != [3]:
            problems.append(f"{mode}: the guest's counterparty should use a fresh order ID: {tester_guest_order}")

    for liquid_side, interval in (("sell", 500), ("buy", 750)):
        code, said, host, pilot = run_case("open", liquid_side=liquid_side, market={**ROLLOUT_SMOKE_MARKET, "seal_interval_ms": interval})
        if code != 0 or "PASS both accounts read their fills (2 of 2)" not in said or not cleaned_both(host, pilot):
            summary = [line.split("] ", 1)[-1] for line in said.splitlines() if "accounts read their fills" in line or "RESULT" in line]
            problems.append(f"resting liquidity fills only the {liquid_side}: expected both accounts to pass, got exit {code} {summary}")
        if not host.sleeps or any(wait > interval / 1000 for wait in host.sleeps):
            problems.append(f"{liquid_side} liquidity: the fill wait exceeded the {interval} ms batch clock: {host.sleeps}")
        if any(host.open_orders.values()):
            problems.append(f"{liquid_side} liquidity: the smoke left open orders")
    code, said, host, pilot = run_case("open", fill_price=11561001)
    if code != 1 or "RESULT FAIL" not in said or not cleaned_both(host, pilot):
        problems.append("a fill above the collar must fail the smoke and still clean up")

    full = lambda code: (429, {"code": code, "message": "try again tomorrow"})
    cases = (
        ("faucet paused for the day", "invited", {"faucet_reply": full("faucet_paused")}, 0, "NOT EXERCISED faucet: 429 faucet_paused"),
        ("faucet rate for the network", "open", {"faucet_reply": full("faucet_rate")}, 0, "NOT EXERCISED faucet: 429 faucet_rate"),
        ("faucet used today", "invited", {"faucet_reply": (409, {"code": "faucet_used", "message": "x"})}, 0, "NOT EXERCISED faucet: 409 faucet_used"),
        ("faucet closed", "invited", {"faucet_reply": (409, {"code": "faucet_closed", "message": "x"})}, 0, "NOT EXERCISED faucet: 409 faucet_closed"),
        ("the second account refused the faucet", "open", {"faucet_reply": lambda a: None if a == pss.ACCOUNT else full("faucet_rate")}, 0,
         "NOT EXERCISED faucet: 429 faucet_rate"),
        ("guest limit reached", "open", {"guest_reply": full("guest_rate")}, 0, "NOT EXERCISED guest creation: 429 guest_rate"),
        ("guest route missing", "open", {"guest_reply": (404, {"code": "not_found"})}, 1, None),
        ("the sell refused a day limit", "invited", {"order_reply": lambda a, b: full("orders_paused")}, 0, "NOT EXERCISED orders: 429 orders_paused"),
        ("the buy refused a day limit", "invited", {"order_reply": lambda a, b: full("orders_paused") if b.get("side") == "buy" else None}, 0,
         "NOT EXERCISED orders: 429 orders_paused"),
        ("the faucet refused a rate limit", "invited", {"faucet_reply": (429, {"code": "rate", "message": "x"})}, 1, None),
        ("the faucet refused with 500", "invited", {"faucet_reply": (500, {"code": "unavailable", "message": "x"})}, 1, None),
        ("the sell refused outside the collar", "invited", {"order_reply": lambda a, b: (409, {"code": "collar", "message": "x"})}, 1, None),
        ("the buy refused a rate limit", "invited", {"order_reply": lambda a, b: (429, {"code": "rate", "message": "x"}) if b.get("side") == "buy" else None}, 1, None),
        ("the cancel refused", "invited", {"cancel_reply": lambda a: (500, {"code": "unavailable", "message": "x"})}, 1, None),
    )
    for what, mode, scenario, want, expected in cases:
        code, said, host, pilot = run_case(mode, **scenario)
        stripped = [re.sub(r"^\[[^]]*\] ", "", line) for line in said.splitlines()]
        named = [line for line in stripped if line.startswith("NOT EXERCISED ")]
        if code != want or named != ([expected] if expected else []) or ("RESULT PASS" in said) != (want == 0):
            problems.append(f"{what}: the smoke should exit {want} and name {expected or 'none'}: {code} {named} {said[-400:]}")
        if not cleaned_both(host, pilot):
            problems.append(f"{what}: the cleanup should still remove both smoke identities {pilot.cleaned}")
        if what.startswith("the sell") or what.startswith("the buy"):
            if len([c for c in host.calls if c["path"] == "/v1/faucet"]) != 2:
                problems.append(f"{what}: both faucet claims should happen before an order refusal")

    code, said, host, pilot = run_case("invited", fill_sides=(), fill_wait=0.75)
    if code != 1 or "NOT EXERCISED" in said or "RESULT FAIL" not in said or not cleaned_both(host, pilot):
        problems.append(f"no fill: the smoke should fail and still clean up both identities: {code} {said[-300:]}")
    if host.elapsed > 0.75 or any(host.open_orders.values()):
        problems.append(f"no fill: the wait ran for {host.elapsed} s or the smoke left open orders")
    code, said, host, pilot = run_case("invited", market={"reference": None, "accepted": None})
    if code != 1 or "NOT EXERCISED" in said or "RESULT FAIL" not in said or not cleaned_both(host, pilot):
        problems.append(f"no reference: the smoke should fail before an order and still clean up both identities: {code} {said[-300:]}")
    check(number, name, problems)


def limit_rig(tmp, name, **keys):
    r = RollRig(tmp / name)
    spec = json.loads(r.input.read_text())
    spec.update(keys)
    r.input.write_text(json.dumps(spec))
    return r


def u7_of(r, phase_files=()):
    for phase, file, old, new in phase_files:
        r.host(phase, file, lambda t, o=old, w=new: swap(t, o, w))
    run_to_w8(r)
    r.go(step="W8")
    plays = [l for l in r.log().splitlines() if l.startswith("pilot-play.sh ")]
    rc, out, err = r.go(step="U7")
    return plays, rc, out + err


def roll_book_and_account_limits_are_rollout_inputs(rig):
    problems = []
    plays, rc, out = u7_of(RollRig(rig.tmp / "limits-default"))
    if rc != 0 or any("open_max" in p for p in plays):
        problems.append(f"with no limit in the input W8 should pass none and U7 should want the play's 190: {rc} {plays} {out[-200:]}")
    plays, rc, out = u7_of(limit_rig(rig.tmp, "book-named", book_open_max=250))
    if not plays or "book_open_max=250" not in plays[0].split() or rc != 34 or "FBX_BOOK_OPEN_MAX" not in out:
        problems.append(f"book_open_max 250 should go to the play, and a host still on 190 should stop U7 with 34 naming it: {rc} {plays} {out[-200:]}")
    plays, rc, out = u7_of(limit_rig(rig.tmp, "book-kept", book_open_max=250),
                           (("after", "settings", "VALUE FBX_BOOK_OPEN_MAX 190 190", "VALUE FBX_BOOK_OPEN_MAX 250 250"),))
    if rc != 0:
        problems.append(f"a host that runs the input's book_open_max 250 should pass U7: {rc} {out[-200:]}")
    held = (("before", "settings", "SET FBX_ACCOUNT_OPEN_MAX 0", "SET FBX_ACCOUNT_OPEN_MAX 2"),
            ("after", "settings", "SET FBX_ACCOUNT_OPEN_MAX 0", "SET FBX_ACCOUNT_OPEN_MAX 2"))
    plays, rc, out = u7_of(limit_rig(rig.tmp, "account-named", account_open_max=20), held)
    if not plays or "account_open_max=20" not in plays[0].split() or rc != 34 or "FBX_ACCOUNT_OPEN_MAX" not in out:
        problems.append(f"account_open_max 20 should go to the play, and a host without it should stop U7 with 34 naming it: {rc} {plays} {out[-200:]}")
    plays, rc, out = u7_of(limit_rig(rig.tmp, "account-kept", account_open_max=20),
                           held + (("after", "settings", "VALUE FBX_ACCOUNT_OPEN_MAX - -", "VALUE FBX_ACCOUNT_OPEN_MAX 20 20"),))
    if rc != 0:
        problems.append(f"a host that runs the input's account_open_max 20 should pass U7: {rc} {out[-200:]}")
    for key, value in (("account_order_max", 2000), ("order_window", 345600)):
        plays, rc, out = u7_of(limit_rig(rig.tmp, f"{key}-named", **{key: value}))
        if not plays or f"{key}={value}" not in plays[0].split() or rc != 34 or f"FBX_{key.upper()}" not in out:
            problems.append(f"{key} {value} should go to the play, and a host without it should stop U7 with 34 naming it: {rc} {plays} {out[-200:]}")
        kept = (("after", "settings", "VALUE FBX_BOOK_OPEN_MAX 190 190", f"VALUE FBX_BOOK_OPEN_MAX 190 190\nVALUE FBX_{key.upper()} {value} {value}"),)
        plays, rc, out = u7_of(limit_rig(rig.tmp, f"{key}-kept", **{key: value}), kept)
        if rc != 0:
            problems.append(f"a host that runs the input's {key} {value} should pass U7: {rc} {out[-200:]}")
    for key, says, values in (("book_open_max", "a whole number from 1 to 10000", (0, 10001, "190", 1.5, True, None, -1)),
                              ("account_open_max", "a whole number from 1 to 200", (0, 201, "20", 2.0, False, None)),
                              ("account_order_max", "a whole number from 1 to 2000", (0, 2001, "2000", 2.0, False, None)),
                              ("order_window", "a whole number from 1 to 345600", (0, 345601, "345600", 1.5, True, None, -1))):
        for v in values:
            r = limit_rig(rig.tmp, f"bad-{key}-{abs(hash(repr(v)))}", **{key: v})
            rc, out, err = r.go()
            if rc == 0 or f"has a {key} of {json.dumps(v)}; it is {says}" not in out + err or r.record("r") \
                    or any(l.startswith(("ssh ", "pilot-play.sh", "hostscript")) for l in r.log().splitlines()):
                problems.append(f"{key} {v!r} should be refused before any step, naming {key}: {rc} {(out + err)[-200:]}")
    check("R.30", "the_book_and_account_limits_and_the_place_budget_are_reviewed_inputs_the_play_and_u7_follow", problems)


def roll_compressed_snapshots_are_a_rollout_input(rig):
    problems = []
    plays, rc, out = u7_of(RollRig(rig.tmp / "compressed-default"))
    if rc != 0 or any("compressed_snapshots" in p for p in plays):
        problems.append(f"with no compressed_snapshots in the input W8 should pass none and U7 should want it unset: {rc} {plays} {out[-200:]}")
    plays, rc, out = u7_of(limit_rig(rig.tmp, "compressed-off", compressed_snapshots=False))
    if rc != 0 or any("compressed_snapshots" in p for p in plays):
        problems.append(f"compressed_snapshots false should pass none to the play and want it unset: {rc} {plays} {out[-200:]}")
    on = (("after", "settings", "HOST_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION", "HOST_ENV_NAMES FBX_A,FBX_B,FBX_COMPRESSED_SNAPSHOTS,FBX_OPEN_REGISTRATION"),
          ("after", "settings", "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION,FBX_LISTEN", "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_COMPRESSED_SNAPSHOTS,FBX_OPEN_REGISTRATION,FBX_LISTEN"),
          ("after", "settings", "SET FBX_COMPRESSED_SNAPSHOTS 0", "SET FBX_COMPRESSED_SNAPSHOTS 2"),
          ("after", "facts", "FACT compressed_snapshots unset", "FACT compressed_snapshots true"))
    named = {"compressed_snapshots": True, "expected_new_settings": ["FBX_OPEN_REGISTRATION", "FBX_COMPRESSED_SNAPSHOTS"]}
    plays, rc, out = u7_of(readers_rig(rig.tmp, "compressed-named", **named), on)
    if not plays or "compressed_snapshots=true" not in plays[0].split() or rc != 34 or "FBX_COMPRESSED_SNAPSHOTS" not in out:
        problems.append(f"compressed_snapshots true should go to the play, and a host whose exchange does not run it should stop U7 with 34 naming it: {rc} {plays} {out[-200:]}")
    kept = on + (("after", "settings", "VALUE FBX_COMPRESSED_SNAPSHOTS - -", "VALUE FBX_COMPRESSED_SNAPSHOTS true true"),)
    plays, rc, out = u7_of(readers_rig(rig.tmp, "compressed-kept", **named), kept)
    if rc != 0:
        problems.append(f"a host that runs compressed_snapshots true as the input says should pass U7: {rc} {out[-200:]}")
    plays, rc, out = u7_of(readers_rig(rig.tmp, "compressed-unexpected", compressed_snapshots=True), kept)
    if rc != 31 or "FBX_COMPRESSED_SNAPSHOTS" not in out:
        problems.append(f"compressed_snapshots true without FBX_COMPRESSED_SNAPSHOTS in expected_new_settings should stop U7 with 31 naming it: {rc} {out[-200:]}")
    for v in ("true", 1, 0, None, "false", ["true"]):
        r = limit_rig(rig.tmp, f"bad-compressed-{abs(hash(repr(v)))}", compressed_snapshots=v)
        rc, out, err = r.go()
        if rc == 0 or f"has a compressed_snapshots of {json.dumps(v)}; it is true or false, and leaving it out means false" not in out + err or r.record("r") \
                or any(l.startswith(("ssh ", "pilot-play.sh", "hostscript")) for l in r.log().splitlines()):
            problems.append(f"compressed_snapshots {v!r} should be refused before any step, naming compressed_snapshots: {rc} {(out + err)[-200:]}")
    check("R.34", "compressed_snapshots_is_a_reviewed_input_the_play_and_u7_follow", problems)


READERS = "pub const SNAPSHOT_COMPRESSED_BYTES_MAX: usize = 1;\n"
NO_READERS = "pub const SNAPSHOT_BYTES_MAX: usize = 1;\n"


def readers_rig(tmp, name, from_readers=True, commit_readers=True, **keys):
    r = limit_rig(tmp, name, **keys)
    old = r.commit
    lib = r.root / "crates" / "fbx-budget" / "src" / "lib.rs"
    lib.parent.mkdir(parents=True, exist_ok=True)
    base = "".join(ln for ln in (lib.read_text() if lib.exists() else "").splitlines(keepends=True) if "SNAPSHOT_COMPRESSED_BYTES_MAX" not in ln)
    marker = {True: READERS, False: NO_READERS}
    lib.write_text(base + marker.get(from_readers, from_readers))
    r.git("add", "-A")
    r.git("commit", "-qm", "the release running before the rollout")
    running = r.git("rev-parse", "HEAD").strip()
    lib.write_text(base + marker.get(commit_readers, commit_readers))
    (r.repo / "pilot-release").write_text(running + "\n")
    r.git("add", "-A")
    r.git("commit", "-qm", "the release the rollout rolls")
    r.git("push", "-q", "origin", "main")
    r.commit = r.git("rev-parse", "HEAD").strip()
    spec = json.loads(r.input.read_text())
    spec["from"] = running
    r.input.write_text(json.dumps(spec))
    (r.fake / "gh.json").write_text(json.dumps(evidence(sha=r.commit)))
    for f in (r.fake / "host").rglob("*.txt"):
        t = f.read_text()
        for repo in REPO_VARS:
            t = t.replace(digest(repo, old), digest(repo, r.commit)).replace(digest(repo, FROM_SHA), digest(repo, running))
        f.write_text(t)
    return r


SWITCH_READERS = "pub const SNAPSHOT_SWITCH_READERS: u32 = 5;\n"
NO_SWITCH_READERS = "pub const SNAPSHOT_FORMAT_5: u32 = 5;\n"


def switch_rig(tmp, name, from_readers=True, commit_readers=True, **keys):
    r = limit_rig(tmp, name, **keys)
    old = r.commit
    kinds = r.root / "crates" / "fbx-journal" / "src" / "kinds.rs"
    kinds.parent.mkdir(parents=True, exist_ok=True)
    marker = {True: SWITCH_READERS, False: NO_SWITCH_READERS}
    kinds.write_text(marker.get(from_readers, from_readers))
    r.git("add", "-A")
    r.git("commit", "-qm", "the release running before the rollout")
    running = r.git("rev-parse", "HEAD").strip()
    kinds.write_text(marker.get(commit_readers, commit_readers))
    (r.repo / "pilot-release").write_text(running + "\n")
    r.git("add", "-A")
    r.git("commit", "-qm", "the release the rollout rolls")
    r.git("push", "-q", "origin", "main")
    r.commit = r.git("rev-parse", "HEAD").strip()
    spec = json.loads(r.input.read_text())
    spec["from"] = running
    r.input.write_text(json.dumps(spec))
    (r.fake / "gh.json").write_text(json.dumps(evidence(sha=r.commit)))
    for f in (r.fake / "host").rglob("*.txt"):
        t = f.read_text()
        for repo in REPO_VARS:
            t = t.replace(digest(repo, old), digest(repo, r.commit)).replace(digest(repo, FROM_SHA), digest(repo, running))
        f.write_text(t)
    return r


PRUNED_ON = (("after", "settings", "HOST_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION", "HOST_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION,FBX_PRUNED_SNAPSHOTS"),
             ("after", "settings", "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION,FBX_LISTEN", "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION,FBX_PRUNED_SNAPSHOTS,FBX_LISTEN"),
             ("after", "settings", "SET FBX_PRUNED_SNAPSHOTS 0", "SET FBX_PRUNED_SNAPSHOTS 2"),
             ("after", "facts", "FACT pruned_snapshots unset", "FACT pruned_snapshots true"))


def roll_pruned_snapshots_are_a_rollout_input(rig):
    problems = []
    plays, rc, out = u7_of(RollRig(rig.tmp / "pruned-default"))
    if rc != 0 or any("pruned_snapshots" in p for p in plays):
        problems.append(f"with no pruned_snapshots in the input W8 should pass none and U7 should want it unset: {rc} {plays} {out[-200:]}")
    plays, rc, out = u7_of(limit_rig(rig.tmp, "pruned-off", pruned_snapshots=False))
    if rc != 0 or any("pruned_snapshots" in p for p in plays):
        problems.append(f"pruned_snapshots false should pass none to the play and want it unset: {rc} {plays} {out[-200:]}")
    named = {"pruned_snapshots": True, "expected_new_settings": ["FBX_OPEN_REGISTRATION", "FBX_PRUNED_SNAPSHOTS"]}
    plays, rc, out = u7_of(switch_rig(rig.tmp, "pruned-named", **named), PRUNED_ON)
    if not plays or "pruned_snapshots=true" not in plays[0].split() or rc != 34 or "FBX_PRUNED_SNAPSHOTS" not in out:
        problems.append(f"pruned_snapshots true should go to the play, and a host whose exchange does not run it should stop U7 with 34 naming it: {rc} {plays} {out[-200:]}")
    kept = PRUNED_ON + (("after", "settings", "VALUE FBX_PRUNED_SNAPSHOTS - -", "VALUE FBX_PRUNED_SNAPSHOTS true true"),)
    plays, rc, out = u7_of(switch_rig(rig.tmp, "pruned-kept", **named), kept)
    if rc != 0:
        problems.append(f"a host that runs pruned_snapshots true as the input says should pass U7: {rc} {out[-200:]}")
    plays, rc, out = u7_of(switch_rig(rig.tmp, "pruned-unexpected", pruned_snapshots=True), kept)
    if rc != 31 or "FBX_PRUNED_SNAPSHOTS" not in out:
        problems.append(f"pruned_snapshots true without FBX_PRUNED_SNAPSHOTS in expected_new_settings should stop U7 with 31 naming it: {rc} {out[-200:]}")
    plays, rc, out = u7_of(RollRig(rig.tmp / "pruned-on-without-the-input"),
                           (("after", "settings", "VALUE FBX_PRUNED_SNAPSHOTS - -", "VALUE FBX_PRUNED_SNAPSHOTS true true"),))
    if rc != 34 or "FBX_PRUNED_SNAPSHOTS" not in out:
        problems.append(f"an exchange that prunes while the input does not say so should stop U7 with 34: {rc} {out[-200:]}")
    for v in ("true", 1, 0, None, "false", ["true"]):
        r = limit_rig(rig.tmp, f"bad-pruned-{abs(hash(repr(v)))}", pruned_snapshots=v)
        rc, out, err = r.go()
        if rc == 0 or f"has a pruned_snapshots of {json.dumps(v)}; it is true or false, and leaving it out means false" not in out + err or r.record("r") \
                or any(l.startswith(("ssh ", "pilot-play.sh", "hostscript")) for l in r.log().splitlines()):
            problems.append(f"pruned_snapshots {v!r} should be refused before any step, naming pruned_snapshots: {rc} {(out + err)[-200:]}")
    check("R.45", "pruned_snapshots_is_a_reviewed_input_the_play_and_u7_follow", problems)


def roll_pruned_snapshots_need_the_switch_readers_everywhere(rig):
    problems = []
    touched = ("pilot-play.sh", "push-images.sh")
    stopped = lambda r: r.began("r", "U2") or any(t in r.log() for t in touched)
    for name, keys, facts, said in (
            ("on-without-running-readers", {"from_readers": False}, (), "does not hold the switch readers"),
            ("on-to-a-release-without-readers", {"commit_readers": False}, (), "does not hold the switch readers"),
            ("on-with-the-verifier", {}, (("FACT backup_position primary", "FACT backup_position verifier"),), "verifier"),
            ("on-position-unread", {}, (("FACT backup_position primary\n", ""),), "backup_position"),
            ("on-pruning-unread", {}, (("FACT pruned_snapshots unset\n", ""),), "pruned_snapshots"),
            ("on-newest-unread", {}, (("FACT newest_snapshot_format 4\n", ""),), "newest_snapshot_format"),
            ("marker-in-a-comment", {"from_readers": "// pub const SNAPSHOT_SWITCH_READERS: u32 = 5;\n"}, (), "does not hold the switch readers"),
            ("marker-a-longer-name", {"from_readers": "pub const SNAPSHOT_SWITCH_READERS_OLD: u32 = 5;\n"}, (), "does not hold the switch readers")):
        r = switch_rig(rig.tmp, f"switch-{name}", pruned_snapshots=True, **keys)
        for old, new in facts:
            r.host("before", "facts", lambda t, o=old, w=new: swap(t, o, w))
        rc, out, err = r.go()
        if rc == 0 or said not in out + err or stopped(r):
            problems.append(f"{name}: turning pruned snapshots on should stop at U1 naming {said!r} before anything is touched: {rc} {(out + err)[-300:]}")
    for name, old, new, said in (("pruning-host", "FACT pruned_snapshots unset", "FACT pruned_snapshots true", "prunes snapshots"),
                                 ("switched-journal", "FACT newest_snapshot_format 4", "FACT newest_snapshot_format 5", "holds the switch")):
        r = switch_rig(rig.tmp, f"switch-{name}-to-no-readers", from_readers=True, commit_readers=False)
        r.host("before", "facts", lambda t, o=old, w=new: swap(t, o, w))
        rc, out, err = r.go()
        if rc == 0 or said not in out + err or stopped(r):
            problems.append(f"{name}: a rollout to a release without the switch readers should stop at U1: {rc} {(out + err)[-300:]}")
        r = switch_rig(rig.tmp, f"switch-{name}-stale-at-w8", from_readers=True, commit_readers=False)
        bad = run_to_w8(r)
        r.host("before", "facts", lambda t, o=old, w=new: swap(t, o, w))
        rc, out, err = r.go(step="W8")
        if bad or rc == 0 or said not in out + err or "pilot-play.sh" in r.log():
            problems.append(f"{name}: W8 should read the host again and refuse a release without the switch readers: {bad} {rc} {(out + err)[-300:]}")
    r = switch_rig(rig.tmp, "switch-readers-then-on", pruned_snapshots=True,
                   expected_new_settings=["FBX_OPEN_REGISTRATION", "FBX_PRUNED_SNAPSHOTS"])
    plays, rc, out = u7_of(r, PRUNED_ON + (("after", "settings", "VALUE FBX_PRUNED_SNAPSHOTS - -", "VALUE FBX_PRUNED_SNAPSHOTS true true"),))
    if rc != 0 or not plays or plays[0].split()[1] != r.commit or "pruned_snapshots=true" not in plays[0].split():
        problems.append(f"a rollout from a release with the switch readers may turn pruning on and pass U7: {rc} {plays} {out[-300:]}")
    for sha, label in (("431560dc8efe5f6056be168fec22f87339803cff", "the pinned pre-S2a reader"),
                       ("87a96401b693ebbc812ac4c265e42c7e2ad4a335", "the pilot release before slice 15 part 3, merge B")):
        r = subprocess.run(["git", "-C", str(ROOT), "cat-file", "-e", f"{sha}^{{commit}}"], capture_output=True, text=True, check=False)
        if r.returncode != 0:
            problems.append(f"{label} {sha} is not in this clone; fetch the history")
            continue
        r = subprocess.run(["git", "-C", str(ROOT), "grep", "-qE", "^pub const SNAPSHOT_SWITCH_READERS:", sha, "--", "crates/fbx-journal/src/kinds.rs"],
                           capture_output=True, text=True, check=False)
        if r.returncode != 1:
            problems.append(f"{label} {sha} holds the switch readers' marker, so the guard would let it read a switched journal (git grep exit {r.returncode})")
        r = subprocess.run(["git", "-C", str(ROOT), "grep", "-qE", "^pub const SNAPSHOT_FORMAT_5:", sha, "--", "crates/fbx-journal/src/kinds.rs"],
                           capture_output=True, text=True, check=False)
        if sha.startswith("431560dc") and r.returncode != 0:
            problems.append(f"{label} should hold SNAPSHOT_FORMAT_5, which is why it is no marker (git grep exit {r.returncode})")
    head = (ROOT / "crates" / "fbx-journal" / "src" / "kinds.rs").read_text()
    if not any(l.startswith("pub const SNAPSHOT_SWITCH_READERS:") for l in head.splitlines()):
        problems.append("this tree's crates/fbx-journal/src/kinds.rs does not declare SNAPSHOT_SWITCH_READERS")
    check("R.46", "pruned_snapshots_need_the_switch_readers_in_both_releases_and_no_unreported_verifier_checked_at_u1_and_w8", problems)


def roll_compressed_snapshots_need_readers_in_the_running_release(rig):
    problems = []
    touched = ("pilot-play.sh", "push-images.sh")
    r = readers_rig(rig.tmp, "on-without-running-readers", from_readers=False, compressed_snapshots=True)
    rc, out, err = r.go()
    if rc == 0 or "does not hold the .z readers" not in out + err or r.began("r", "U2") or any(t in r.log() for t in touched):
        problems.append(f"compression on while the running release has no readers should stop at U1 before anything is touched: {rc} {(out + err)[-300:]}")
    r = readers_rig(rig.tmp, "on-to-a-release-without-readers", commit_readers=False, compressed_snapshots=True)
    rc, out, err = r.go()
    if rc == 0 or "does not hold the .z readers" not in out + err or r.began("r", "U2") or any(t in r.log() for t in touched):
        problems.append(f"compression on with a rolled release that has no readers should stop at U1: {rc} {(out + err)[-300:]}")
    r = readers_rig(rig.tmp, "compressing-host-to-no-readers", from_readers=True, commit_readers=False)
    r.host("before", "facts", lambda t: swap(t, "FACT compressed_snapshots unset", "FACT compressed_snapshots true"))
    rc, out, err = r.go()
    if rc == 0 or "the host writes compressed snapshots" not in out + err or r.began("r", "U2") or any(t in r.log() for t in touched):
        problems.append(f"a release change to a commit without readers on a compressing host should stop at U1: {rc} {(out + err)[-300:]}")
    r = readers_rig(rig.tmp, "readers-then-on", compressed_snapshots=True,
                    expected_new_settings=["FBX_OPEN_REGISTRATION", "FBX_COMPRESSED_SNAPSHOTS"])
    on = (("after", "settings", "HOST_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION", "HOST_ENV_NAMES FBX_A,FBX_B,FBX_COMPRESSED_SNAPSHOTS,FBX_OPEN_REGISTRATION"),
          ("after", "settings", "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION,FBX_LISTEN", "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_COMPRESSED_SNAPSHOTS,FBX_OPEN_REGISTRATION,FBX_LISTEN"),
          ("after", "settings", "SET FBX_COMPRESSED_SNAPSHOTS 0", "SET FBX_COMPRESSED_SNAPSHOTS 2"),
          ("after", "settings", "VALUE FBX_COMPRESSED_SNAPSHOTS - -", "VALUE FBX_COMPRESSED_SNAPSHOTS true true"),
          ("after", "facts", "FACT compressed_snapshots unset", "FACT compressed_snapshots true"))
    plays, rc, out = u7_of(r, on)
    if rc != 0 or not plays or plays[0].split()[1] != r.commit or "compressed_snapshots=true" not in plays[0].split():
        problems.append(f"a rollout from a release with the readers may turn compression on and pass U7: {rc} {plays} {out[-300:]}")
    r = readers_rig(rig.tmp, "stale-at-w8", from_readers=True, commit_readers=False)
    bad = run_to_w8(r)
    r.host("before", "facts", lambda t: swap(t, "FACT compressed_snapshots unset", "FACT compressed_snapshots true"))
    rc, out, err = r.go(step="W8")
    if bad or rc == 0 or "the host writes compressed snapshots" not in out + err or "pilot-play.sh" in r.log():
        problems.append(f"W8 should read the host again and refuse a release without readers once the host compresses: {bad} {rc} {(out + err)[-300:]}")
    for label, text in (("a-comment", "// pub const SNAPSHOT_COMPRESSED_BYTES_MAX: usize = 1;\n"),
                        ("a-longer-name", "pub const SNAPSHOT_COMPRESSED_BYTES_MAX_OLD: usize = 1;\n")):
        r = readers_rig(rig.tmp, f"marker-in-{label}", from_readers=text, compressed_snapshots=True)
        rc, out, err = r.go()
        if rc == 0 or "does not hold the .z readers" not in out + err or r.began("r", "U2"):
            problems.append(f"the marker in {label} is not the declaration and should stop U1: {rc} {(out + err)[-300:]}")
    r = readers_rig(rig.tmp, "running-image-changed-before-w8", compressed_snapshots=True)
    bad = run_to_w8(r)
    r.host("before", "facts", lambda t: t.replace(digest("fbx-exchange", json.loads(r.input.read_text())["from"]), digest("fbx-exchange", "other")))
    rc, out, err = r.go(step="W8")
    if bad or rc == 0 or "live is not the release" not in out + err or "pilot-play.sh" in r.log():
        problems.append(f"W8 with compression on should check again that the host runs the input's from release: {bad} {rc} {(out + err)[-300:]}")
    r = readers_rig(rig.tmp, "on-fact-unread", compressed_snapshots=True)
    r.host("before", "facts", lambda t: swap(t, "FACT compressed_snapshots unset\n", ""))
    rc, out, err = r.go()
    if rc == 0 or r.began("r", "U2") or any(t in r.log() for t in touched):
        problems.append(f"a host that does not say whether it compresses should stop at U1: {rc} {(out + err)[-300:]}")
    check("R.35", "compressed_snapshots_need_the_readers_in_the_running_release_checked_at_u1_and_again_at_w8", problems)


STATES = 'pub(crate) const EXECUTION_STATES_BEFORE: [&str; 3] = ["sending", "in_flight", "ambiguous"];\n'
PR_B_ONLY = 'pub(crate) const NOT_PAID_AMBIGUOUS: &str = "not_paid_ambiguous";\n'
PILOT_RULES = (f"FACT journal_rules {TEST_GEN}:test", f"FACT journal_rules {TEST_GEN}:test,{PILOT_GEN}:pilot")
UNTOUCHED = ("pilot-play.sh", "push-images.sh")


def states_rig(tmp, name, from_marker=STATES, commit_marker=STATES, pilot=True, **keys):
    r = limit_rig(tmp, name, **keys)
    old = r.commit
    src = r.root / "crates" / "fbx-server" / "src" / "encoding4.rs"
    src.parent.mkdir(parents=True, exist_ok=True)
    src.write_text("pub(crate) fn decode() {}\n" + from_marker)
    r.git("add", "-A")
    r.git("commit", "-qm", "the release running before the rollout")
    running = r.git("rev-parse", "HEAD").strip()
    src.write_text("pub(crate) fn decode() {}\n" + commit_marker)
    (r.repo / "pilot-release").write_text(running + "\n")
    r.git("add", "-A")
    r.git("commit", "-qm", "the release the rollout rolls")
    r.git("push", "-q", "origin", "main")
    r.commit = r.git("rev-parse", "HEAD").strip()
    spec = json.loads(r.input.read_text())
    spec["from"] = running
    r.input.write_text(json.dumps(spec))
    (r.fake / "gh.json").write_text(json.dumps(evidence(sha=r.commit)))
    for f in (r.fake / "host").rglob("*.txt"):
        t = f.read_text()
        for repo in REPO_VARS:
            t = t.replace(digest(repo, old), digest(repo, r.commit)).replace(digest(repo, FROM_SHA), digest(repo, running))
        f.write_text(t)
    if pilot:
        r.host("before", "facts", lambda t: swap(t, *PILOT_RULES))
    return r


def stopped_at_u1(r, rc, said):
    return rc != 0 and not r.began("r", "U2") and not any(t in r.log() for t in UNTOUCHED) and "FAIL U1:" in said


def roll_host_journal_rules_are_read_and_anything_unknown_stops(rig):
    problems = []
    for label, change in (("missing", lambda t: swap(t, f"FACT journal_rules {TEST_GEN}:test\n", "")),
                          ("empty", lambda t: swap(t, f"FACT journal_rules {TEST_GEN}:test\n", "FACT journal_rules \n")),
                          ("unknown", lambda t: swap(t, f"{TEST_GEN}:test", f"{TEST_GEN}:unknown")),
                          ("mainnet", lambda t: swap(t, f"{TEST_GEN}:test", f"{TEST_GEN}:mainnet")),
                          ("capitals", lambda t: swap(t, f"{TEST_GEN}:test", f"{TEST_GEN}:TEST")),
                          ("no-rules", lambda t: swap(t, f"{TEST_GEN}:test", TEST_GEN)),
                          ("trailing-comma", lambda t: swap(t, f"{TEST_GEN}:test", f"{TEST_GEN}:test,")),
                          ("short-generation", lambda t: swap(t, f"{TEST_GEN}:test", "7e57:test")),
                          ("second-unknown", lambda t: swap(t, f"{TEST_GEN}:test", f"{TEST_GEN}:test,{PILOT_GEN}:unknown"))):
        r = RollRig(rig.tmp / f"rules-{label}")
        r.host("before", "facts", change)
        rc, out, err = r.go()
        if not stopped_at_u1(r, rc, out + err) or "journal_rules" not in out + err:
            problems.append(f"journal_rules {label} should stop U1 naming journal_rules before anything is touched, never be read as test: {rc} {(out + err)[-300:]}")
    for label, change in (("missing", lambda t: swap(t, "FACT ambiguous_not_paid 0\n", "")),
                          ("empty", lambda t: swap(t, "FACT ambiguous_not_paid 0\n", "FACT ambiguous_not_paid \n")),
                          ("text", lambda t: swap(t, "FACT ambiguous_not_paid 0", "FACT ambiguous_not_paid none")),
                          ("negative", lambda t: swap(t, "FACT ambiguous_not_paid 0", "FACT ambiguous_not_paid -1"))):
        r = RollRig(rig.tmp / f"count-{label}")
        r.host("before", "facts", change)
        rc, out, err = r.go()
        if not stopped_at_u1(r, rc, out + err) or "ambiguous_not_paid" not in out + err:
            problems.append(f"ambiguous_not_paid {label} should stop U1 naming ambiguous_not_paid before anything is touched: {rc} {(out + err)[-300:]}")
    r = states_rig(rig.tmp, "pilot-with-a-not-paid")
    r.host("before", "facts", lambda t: swap(t, "FACT ambiguous_not_paid 0", "FACT ambiguous_not_paid 1"))
    rc, out, err = r.go()
    if not stopped_at_u1(r, rc, out + err) or PILOT_GEN not in out + err or "not_paid" not in out + err:
        problems.append(f"a pilot-rules host with an ambiguous not_paid should stop U1 naming its generation: {rc} {(out + err)[-300:]}")
    r = RollRig(rig.tmp / "test-rules-rolls")
    bad = advance(r, "W8")
    rc, out, err = r.go(step="U7")
    if bad or rc != 0 or not r.began("r", "W8"):
        problems.append(f"a test-rules host with neither marker should roll as today, U1 to W8 and U7: {bad} {rc} {(out + err)[-300:]}")
    r = RollRig(rig.tmp / "rules-change-before-w8")
    bad = run_to_w8(r)
    r.host("before", "facts", lambda t: swap(t, f"{TEST_GEN}:test", f"{TEST_GEN}:unknown"))
    rc, out, err = r.go(step="W8")
    if bad or rc == 0 or "journal_rules" not in out + err or "pilot-play.sh" in r.log():
        problems.append(f"W8 should read the host again and stop on an unknown journal_rules before the play: {bad} {rc} {(out + err)[-300:]}")
    check("R.47", "the_host_journal_rules_and_ambiguous_not_paid_stop_u1_and_w8_when_missing_unknown_or_above_zero_and_a_test_rules_host_rolls_as_today", problems)


def roll_a_pilot_rules_host_needs_the_marker_everywhere_and_both_full_replays(rig):
    problems = []
    for label, frm, to, says in (("rollback-target-without", "", STATES, "rollback target"),
                                 ("rollback-target-pr-b", PR_B_ONLY, STATES, "rollback target"),
                                 ("rollback-target-old-set", 'pub(crate) const EXECUTION_STATES_BEFORE: [&str; 2] = ["sending", "in_flight"];\n', STATES, "rollback target"),
                                 ("rollback-target-comment", "// " + STATES, STATES, "rollback target"),
                                 ("rollback-target-longer-name", STATES.replace("EXECUTION_STATES_BEFORE", "EXECUTION_STATES_BEFORE_OLD"), STATES, "rollback target"),
                                 ("release-without", STATES, "", "does not hold the capability marker"),
                                 ("release-pr-b", STATES, PR_B_ONLY, "does not hold the capability marker")):
        r = states_rig(rig.tmp, f"marker-{label}", from_marker=frm, commit_marker=to)
        rc, out, err = r.go()
        who = json.loads(r.input.read_text())["from"] if says == "rollback target" else r.commit
        if not stopped_at_u1(r, rc, out + err) or says not in out + err or who not in out + err or "EXECUTION_STATES_BEFORE" not in out + err:
            problems.append(f"{label}: a pilot-rules host should stop U1 naming {who[:12]} and EXECUTION_STATES_BEFORE: {rc} {(out + err)[-300:]}")
    for label, var, tag in (("standby-pr-b", "FBX_STANDBY_EXCHANGE_IMAGE", "b" * 40), ("writer-unknown", "FBX_EXCHANGE_IMAGE", "c" * 40)):
        r = states_rig(rig.tmp, f"image-{label}")
        line = f"FACT image {var}={REGISTRY}/fbx-exchange@{digest('fbx-exchange', tag)}\n"
        if var == "FBX_EXCHANGE_IMAGE":
            r.host("before", "facts", lambda t: re.sub(r"(?m)^FACT image FBX_EXCHANGE_IMAGE=.*\n", line, t))
        else:
            r.host("before", "facts", lambda t: swap(t, "FACT image FBX_MINIO_IMAGE=", line + "FACT image FBX_MINIO_IMAGE="))
        rc, out, err = r.go()
        if not stopped_at_u1(r, rc, out + err) or var not in out + err or "EXECUTION_STATES_BEFORE" not in out + err:
            problems.append(f"{label}: a pilot-rules host whose {var} is neither release's image should stop U1 naming it: {rc} {(out + err)[-300:]}")
    r = states_rig(rig.tmp, "marker-everywhere")
    replays_say(r, ok=(rollback_of(r), r.commit))
    calls, bad = replays_by_step(r, ("U1", "U2", "U3", "W1", "U4", "U6", "C2", "W8"))
    want = {"U1": [replay_args(rollback_of(r))], "W8": [replay_args(rollback_of(r)), replay_args(r.commit)]}
    if bad or calls != want or f"pilot-play.sh {r.commit}" not in r.log():
        problems.append(f"with the marker everywhere and both full replays ok a pilot-rules host goes on: U1 replays with the rollback target's image, "
                        f"W8 with both, and the play runs: {bad} {calls}")
    r = states_rig(rig.tmp, "test-rules-no-marker", from_marker="", commit_marker="", pilot=False)
    rc, out, err = r.go(step="U1")
    if rc != 0:
        problems.append(f"a test-rules host whose releases carry neither marker should pass U1 as today: {rc} {(out + err)[-300:]}")
    r = states_rig(rig.tmp, "pilot-rules-before-w8", from_marker="", commit_marker="", pilot=False)
    bad = run_to_w8(r)
    r.host("before", "facts", lambda t: swap(t, *PILOT_RULES))
    rc, out, err = r.go(step="W8")
    if bad or rc == 0 or "EXECUTION_STATES_BEFORE" not in out + err or "pilot-play.sh" in r.log():
        problems.append(f"W8 should read the host again and stop a pilot-rules host without the marker before the play: {bad} {rc} {(out + err)[-300:]}")
    check("R.48", "a_pilot_rules_host_needs_the_marker_in_the_rollback_target_the_release_and_every_writer_image_and_both_full_replays", problems)


def rollback_of(r):
    return json.loads(r.input.read_text())["from"]


def replay_args(commit):
    return f"r {REGISTRY}/fbx-exchange@{digest('fbx-exchange', commit)} {commit}"


def replays_say(r, **verdicts):
    for verdict, commits in verdicts.items():
        for commit in commits:
            (r.fake / f"replay-{commit}").write_text(verdict.replace("_", "-"))


def replays_by_step(r, steps):
    calls = {}
    for step in steps:
        rc, out, err = r.go(step=step)
        args = r.hostscript_args("full_replay")
        if args:
            calls[step] = args
        if rc != 0:
            return calls, f"{step} exited {rc}: {(out + err)[-300:]}"
    return calls, None


def roll_a_pilot_rules_host_goes_on_only_when_both_full_replays_say_ok(rig):
    problems = []
    upto_c2 = ("U1", "U2", "U3", "W1", "U4", "U6", "C2")
    r = states_rig(rig.tmp, "replay-rollback-refuses")
    replays_say(r, refused=(rollback_of(r),), ok=(r.commit,))
    rc, out, err = r.go()
    image = f"{REGISTRY}/fbx-exchange@{digest('fbx-exchange', rollback_of(r))}"
    if not stopped_at_u1(r, rc, out + err) or rollback_of(r) not in out + err or image not in out + err or "planted refusal" not in out + err:
        problems.append(f"the rollback target's image refusing the full replay should stop U1 naming it, its image and what it said: {rc} {(out + err)[-300:]}")
    r = states_rig(rig.tmp, "replay-rollback-refuses-at-w8")
    replays_say(r, ok=(rollback_of(r), r.commit))
    calls, bad = replays_by_step(r, upto_c2)
    replays_say(r, refused=(rollback_of(r),))
    rc, out, err = r.go(step="W8")
    if bad or rc == 0 or "pilot-play.sh" in r.log() or rollback_of(r) not in out + err or "planted refusal" not in out + err:
        problems.append(f"the rollback target's image refusing at W8 should stop W8 before the play: {bad} {rc} {(out + err)[-300:]}")
    r = states_rig(rig.tmp, "replay-release-refuses")
    replays_say(r, ok=(rollback_of(r),), refused=(r.commit,))
    calls, bad = replays_by_step(r, upto_c2)
    rc, out, err = r.go(step="W8")
    image = f"{REGISTRY}/fbx-exchange@{digest('fbx-exchange', r.commit)}"
    if bad or calls != {"U1": [replay_args(rollback_of(r))]} or rc == 0 or "pilot-play.sh" in r.log() or r.commit not in out + err \
            or image not in out + err or "planted refusal" not in out + err:
        problems.append(f"the release's image refusing the full replay should stop W8 before the play, naming it and its image: {bad} {calls} {rc} {(out + err)[-300:]}")
    for label, verdict in (("silent", "silent"), ("exits-non-zero", "fail"), ("another-commit", "other-commit")):
        r = states_rig(rig.tmp, f"replay-rollback-{label}")
        replays_say(r, ok=(r.commit,), **{verdict.replace("-", "_"): (rollback_of(r),)})
        rc, out, err = r.go()
        if not stopped_at_u1(r, rc, out + err) or rollback_of(r) not in out + err:
            problems.append(f"a full replay script that {label} gives no ok for the rollback target, so U1 stops naming it: {rc} {(out + err)[-300:]}")
        r = states_rig(rig.tmp, f"replay-release-{label}")
        replays_say(r, ok=(rollback_of(r),), **{verdict.replace("-", "_"): (r.commit,)})
        bad = run_to_w8(r)
        rc, out, err = r.go(step="W8")
        if bad or rc == 0 or "pilot-play.sh" in r.log() or r.commit not in out + err:
            problems.append(f"a full replay script that {label} gives no ok for the release, so W8 stops before the play: {bad} {rc} {(out + err)[-300:]}")
    r = states_rig(rig.tmp, "replay-script-missing")
    replays_say(r, ok=(rollback_of(r), r.commit))
    bad = run_to_w8(r)
    (r.repo / "rollout" / "host" / "full_replay.sh").unlink()
    rc, out, err = r.go(step="W8")
    if bad or rc == 0 or "pilot-play.sh" in r.log() or "full_replay" not in out + err or rollback_of(r) not in out + err:
        problems.append(f"a missing full replay script should stop W8 before the play, naming the release it could not replay with: {bad} {rc} {(out + err)[-300:]}")
    r = states_rig(rig.tmp, "replay-test-rules", pilot=False)
    calls, bad = replays_by_step(r, (*upto_c2, "W8"))
    if bad or calls or f"pilot-play.sh {r.commit}" not in r.log():
        problems.append(f"a test-rules host never runs the full replay and plays as today: {bad} {calls}")
    check("R.49", "a_pilot_rules_host_goes_on_only_when_both_releases_replay_the_host_journal_in_full_and_a_test_rules_host_runs_no_replay", problems)


NEW_SETTINGS = ["FBX_POSTGRES_IMAGE", "FBX_DATABASE_BACKUP_BUCKET", "FBX_DATABASE_BACKUP_REGION", "FBX_DATABASE_BACKUP_ENDPOINT", "FBX_DATA_DIR"]


def roll_knows_five_images_and_the_backup_settings(rig):
    problems = []
    r = RollRig(rig.tmp / "names")
    env = {**os.environ, **r.env, "PATH": f"{r.bin}:{os.environ['PATH']}", "FAKE": str(r.fake), "FBX_PILOT_CONFIG": str(r.config), "AWS_PROFILE": "fbx-pilot"}

    def probe():
        (r.fake / "log").write_text("")
        x = subprocess.run(["bash", str(r.repo / "pilot-rollout.sh"), "r", "probe"], env=env, capture_output=True, text=True, timeout=300, cwd=r.root)
        return x.returncode, x.stdout, x.stderr

    rc, out, err = probe()
    if rc != 0 or "PROBE facts PASS" not in out or "PROBE settings PASS" not in out:
        problems.append(f"probe on a host that names five images and the backup settings should pass: {rc} {(out + err)[-400:]}")
    for file, change, says in (
            ("facts", lambda t: "\n".join(ln for ln in t.splitlines() if not ln.startswith("FACT image FBX_POSTGRES_IMAGE=")) + "\n", "FBX_POSTGRES_IMAGE"),
            ("settings", lambda t: t.replace("SET FBX_DATABASE_BACKUP_BUCKET 0\n", ""), "FBX_DATABASE_BACKUP_BUCKET"),
            ("settings", lambda t: t.replace("FILE_SHA compose.backup.yaml", "FILE_SHA other.yaml"), "compose.backup.yaml")):
        kept = (r.fake / "host" / "before" / f"{file}.txt").read_text()
        r.host("before", file, change)
        rc, out, err = probe()
        if rc == 0 or f"PROBE {file} FAIL" not in out + err or says not in out + err:
            problems.append(f"a {file}-record without {says} should fail the probe naming it: {rc} {(out + err)[-300:]}")
        (r.fake / "host" / "before" / f"{file}.txt").write_text(kept)
    host_before = "HOST_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION"
    host_after = f"{host_before},{','.join(NEW_SETTINGS[:4])}"
    exch_before = "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION,FBX_LISTEN"
    exch_after = "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_OPEN_REGISTRATION,FBX_DATA_DIR,FBX_LISTEN"
    sets = tuple(("after", "settings", f"SET {name} 0", f"SET {name} 1") for name in NEW_SETTINGS)
    r = limit_rig(rig.tmp, "names-kept", expected_new_settings=["FBX_OPEN_REGISTRATION", *NEW_SETTINGS])
    plays, rc, out = u7_of(r, (("after", "settings", host_before, host_after), ("after", "settings", exch_before, exch_after), *sets))
    if rc != 0:
        problems.append(f"U7 should pass when the host names the new settings the input expects, the exchange's own FBX_DATA_DIR among them: {rc} {out[-400:]}")
    r = RollRig(rig.tmp / "backup-file-changed")
    plays, rc, out = u7_of(r, (("after", "settings", f"FILE_SHA compose.backup.yaml {FILES['compose.backup.yaml']}",
                                "FILE_SHA compose.backup.yaml a0a0a0a0a0a0a0a0"),))
    if rc != 31 or "compose.backup.yaml" not in out:
        problems.append(f"a backup overlay the host changed and the input does not expect should stop U7 with 31 naming it: {rc} {out[-300:]}")
    r = RollRig(rig.tmp / "unit-changed")
    plays, rc, out = u7_of(r, (("after", "settings", f"FILE_SHA fbx-pilot.service {FILES['fbx-pilot.service']}",
                                "FILE_SHA fbx-pilot.service a1a1a1a1a1a1a1a1"),))
    if rc != 31 or "fbx-pilot.service" not in out:
        problems.append(f"a unit the host changed and the input does not expect should stop U7 with 31 naming it: {rc} {out[-300:]}")
    for path in sorted((AWS / "rollout" / "inputs").glob("*.json")):
        rc = subprocess.run([sys.executable, "-I", str(AWS / "rollout" / "input.py"), str(path)], capture_output=True, text=True, timeout=60).returncode
        if rc != 0:
            problems.append(f"an input for a release before this one, {path.name}, no longer validates")
    check("R.36", "the_rollout_names_five_images_both_backup_overlays_and_the_unit_so_u7_sees_them", problems)


def roll_open_sign_up_is_refused_before_anything_changes(rig):
    problems = []
    for value in ("everyone", "OPEN", "", True, 1, None, ["open"]):
        r = open_rig(rig.tmp, f"bad-{abs(hash(repr(value)))}", sign_up=value)
        spec = json.loads(r.input.read_text())
        spec["sign_up"] = value
        r.input.write_text(json.dumps(spec))
        rc, out, err = r.go()
        if rc == 0 or f"has a sign_up of {json.dumps(value)}; it is \"invited\" or \"open\", and leaving it out means invited" not in out + err or r.record("r") or any(l.startswith(("ssh ", "pilot-play.sh", "hostscript")) for l in r.log().splitlines()):
            problems.append(f"sign_up {value!r} should be refused before any step, naming sign_up: {rc} {(out + err)[-200:]} {r.record('r')[:1]}")
    c = open_rig(rig.tmp, "custody")
    c.host("before", "facts", lambda t: swap(t, "FACT listen_settings none", "FACT listen_settings FBX_CUSTODY_LISTEN"))
    rc, out, err = c.go()
    if rc == 0 or "custody" not in out + err or c.began("r", "U2") or c.began("r", "W8") or "pilot-play.sh" in c.log() or "push-images.sh" in c.log():
        problems.append(f"sign_up open on a host with custody listeners must stop at U1 before anything changes: {rc} {(out + err)[-250:]}")
    i = open_rig(rig.tmp, "custody-invited", sign_up="invited")
    i.host("before", "facts", lambda t: swap(t, "FACT listen_settings none", "FACT listen_settings FBX_CUSTODY_LISTEN"))
    rc, out, err = i.go(step="U1")
    if rc != 0:
        problems.append(f"an invited rollout must not be refused for custody listeners at U1: {rc} {(out + err)[-200:]}")
    w = open_rig(rig.tmp, "w8-alone")
    rc, out, err = w.go(step="W8")
    if rc == 0 or "U1" not in out + err or "pilot-play.sh" in w.log():
        problems.append(f"W8 of an open rollout must refuse until U1 has passed: {rc} {(out + err)[-250:]}")
    w = open_rig(rig.tmp, "custody-after-u1")
    bad = run_to_w8(w)
    if bad:
        problems.append(bad)
    else:
        w.host("before", "facts", lambda t: swap(t, "FACT listen_settings none", "FACT listen_settings FBX_CUSTODY_LISTEN"))
        rc, out, err = w.go(step="W8")
        if rc == 0 or "custody listeners" not in out + err or "pilot-play.sh" in w.log():
            problems.append(f"W8 should refuse custody listeners added after U1, before the play: exit {rc} {(out + err)[-250:]}")
    p = RollRig(rig.tmp / "w8-other-input")
    rc, out, err = p.go(step="U1")
    if rc != 0:
        problems.append(f"U1 of the invited input should pass: {rc} {(out + err)[-200:]}")
    journal = (p.config / "pilot-rollout-r.jsonl").read_text()
    spec = json.loads(p.input.read_text())
    spec["sign_up"] = "open"
    other = p.tmp / "other.json"
    other.write_text(json.dumps(spec))
    p.input = other
    rc, out, err = p.go(step="W8")
    if rc != 42 or "pilot-play.sh" in p.log() or (p.config / "pilot-rollout-r.jsonl").read_text() != journal or "input sha256" not in out + err:
        problems.append(f"W8 given another input than the one U1 pinned must exit 42 before the play, journal unchanged: {rc} {(out + err)[-250:]}")
    q = RollRig(rig.tmp / "obsolete-keep-sign-up")
    q.input.write_text(json.dumps({**json.loads(q.input.read_text()), "sign_up_kept": True}))
    rc, out, err = q.go(step="U1")
    if rc == 0 or "has keys" not in out + err or "sign_up_kept" not in out + err or q.record("r"):
        problems.append(f"the removed sign_up_kept key should be refused before U1: exit {rc} {(out + err)[-200:]}")
    check("R.26", "a_bad_sign_up_value_or_open_with_custody_is_refused_before_any_step_changes_anything", problems)


KRATOS_FLOW_ID = "66d047bd-8df1-4244-9762-33ba363bfc40"
KRATOS_SHORT_PASSWORD = {
    "expires_at": "2026-12-09T23:00:04.090691908Z", "id": KRATOS_FLOW_ID, "issued_at": "2026-12-09T22:00:04.090691908Z",
    "organization_id": None, "request_url": "http://127.0.0.1:36855/self-service/registration/browser", "state": "choose_method",
    "type": "browser",
    "ui": {"action": f"http://127.0.0.1:4433/self-service/registration?flow={KRATOS_FLOW_ID}", "method": "POST", "nodes": [
        {"attributes": {"disabled": False, "name": "csrf_token", "node_type": "input", "required": True, "type": "hidden", "value": "c"},
         "group": "default", "messages": [], "meta": {}, "type": "input"},
        {"attributes": {"autocomplete": "email", "disabled": False, "name": "traits.email", "node_type": "input", "required": True,
                        "type": "email", "value": "stranger-0a1b2c3d@example.invalid"},
         "group": "default", "messages": [], "meta": {"label": {"context": {"name": "traits.email", "title": "Email"}, "id": 1070002,
                                                                "text": "Email", "type": "info"}}, "type": "input"},
        {"attributes": {"disabled": False, "name": "password", "node_type": "input", "type": "text"}, "group": "default",
         "messages": [{"context": {"actual_length": 1, "min_length": 8}, "id": 4000032,
                       "text": "The password must be at least 8 characters long, but got 1.", "type": "error"}],
         "meta": {}, "type": "input"},
        {"attributes": {"disabled": False, "name": "method", "node_type": "input", "type": "submit", "value": "profile"}, "group": "profile",
         "messages": [], "meta": {"label": {"id": 1040001, "text": "Sign up", "type": "info"}}, "type": "input"}]}}
KRATOS_CSRF_REFUSAL = {"error": {"code": 403, "status": "Forbidden", "id": "security_csrf_violation",
                                 "reason": "Please retry the flow and optionally clear your cookies."}}


PROBE_AT_LOCAL = """import runpy, sys
here, name, origin = sys.argv[1:4]
sys.path.insert(0, here)
import kratos_flows as k
real = k.Client.__init__
k.Client.__init__ = lambda self, base, jar=None: real(self, base.replace("https://pilot.fbatchex.com", origin), jar)
sys.argv = [here + "/" + name, "https://pilot.fbatchex.com"]
runpy.run_path(sys.argv[0], run_name="__main__")
"""


def kratos_flow(flow_id=KRATOS_FLOW_ID, password_messages=None):
    flow = json.loads(json.dumps(KRATOS_SHORT_PASSWORD))
    flow["id"] = flow_id
    if password_messages is not None:
        flow["ui"]["nodes"][2]["messages"] = password_messages
    return flow


def run_signup_probe(name, answers):
    import http.server
    import threading
    seen = []
    state = {}

    class H(http.server.BaseHTTPRequestHandler):
        def reply(self, status, body):
            data = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            seen.append(("GET", self.path, None))
            flow = kratos_flow(password_messages=[])
            flow["state"] = "choose_method"
            self.reply(200, flow)

        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            seen.append(("POST", self.path, body))
            self.reply(*state["answer"])

        def log_message(self, *a):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    origin = f"http://127.0.0.1:{server.server_address[1]}"
    out = []
    try:
        for label, status, body, rc_want in answers:
            state["answer"] = (status, body)
            seen.clear()
            x = subprocess.run([sys.executable, "-I", "-c", PROBE_AT_LOCAL, str(ROOT / "check"), f"pilot_signup_{name}.py", origin],
                               capture_output=True, text=True, timeout=60, check=False)
            out.append((label, status, rc_want, x, [b for m, path, b in seen if m == "POST"], [path for m, path, _ in seen if m == "POST"]))
    finally:
        server.shutdown()
    return out


def probe_problems(name, results):
    problems = []
    for label, status, rc_want, x, posts, paths in results:
        proved = re.search(rf"^PROVED sign-up {name}$", x.stdout, re.M)
        if x.returncode != rc_want or bool(proved) != (rc_want == 0) or f"answered {status}" not in x.stdout:
            problems.append(f"the {name} probe against {label} should exit {rc_want} and print PROVED only on a pass: {x.returncode} {(x.stdout + x.stderr)[-250:]}")
        if len(posts) != 1:
            problems.append(f"the {name} probe should send exactly one submission against {label}, sent {len(posts)}")
            continue
        body = posts[0]
        if paths != [f"/auth/self-service/registration?flow={KRATOS_FLOW_ID}"] or not str(body["traits"]["email"]).endswith("@example.invalid") \
                or len(body["password"]) >= 8 or body["method"] != "password":
            problems.append(f"the {name} probe's submission must be one Kratos refuses and no mail can reach, to the flow it started: {paths} "
                            f"{body['traits']} password length {len(body['password'])}")
    return problems


def signup_open_probe_script(rig):
    framing = {"code": "framing", "message": "the client's address is missing or malformed"}
    results = run_signup_probe("open", (
        ("Kratos's observed 400 for a one-character password", 400, kratos_flow(), 0),
        ("the proxy's own 400 framing", 400, framing, 1),
        ("the proxy's own 400 body", 400, {"code": "body", "message": "the body is not JSON"}, 1),
        ("a flow object that also carries a code", 400, {**kratos_flow(), "code": "body"}, 1),
        ("the proxy's 403 invite", 403, {"code": "invite", "message": "registration is by invitation"}, 1),
        ("a 200 that registered someone", 200, {"identity": {"id": "x"}, "session": None}, 1),
        ("a 400 flow object of a different flow", 400, kratos_flow(flow_id="00000000-0000-4000-8000-000000000000"), 1),
        ("a 400 flow object with no error on the password node", 400, kratos_flow(password_messages=[]), 1),
        ("a 400 flow object with only an info message on the password node", 400,
         kratos_flow(password_messages=[{"id": 1070001, "text": "Password", "type": "info"}]), 1),
        ("429 signup_rate", 429, {"code": "signup_rate", "message": "too many sign-ups from your network; try again in an hour"}, 1),
        ("a pause without 429", 503, {"code": "signup_paused", "message": "x"}, 1),
    ))
    problems = probe_problems("open", results)
    for label, _, _, x, _, _ in run_signup_probe("open", [(code, 429, {"code": code, "message": "x"}, 0) for code in ("signup_paused", "email_paused")]):
        if x.returncode != 0 or f"PAUSED sign-up open: the day has no place left (429 {label})" not in x.stdout or "PROVED" in x.stdout:
            problems.append(f"a full day's 429 {label} should end the open probe with PAUSED, never PROVED: {x.returncode} {(x.stdout + x.stderr)[-250:]}")
    check("R.27", "the_open_probe_passes_only_on_kratos_refusing_the_password_of_its_own_flow_never_on_a_proxy_refusal_but_says_so_when_the_day_is_full", problems)


def signup_closed_probe_script(rig):
    results = run_signup_probe("closed", (
        ("the proxy's 403 invite", 403, {"code": "invite", "message": "registration is by invitation"}, 0),
        ("a Kratos CSRF 403 with no code", 403, KRATOS_CSRF_REFUSAL, 1),
        ("a 403 with another code", 403, {"code": "aal", "message": "x"}, 1),
        ("an open host's Kratos 400 flow object", 400, kratos_flow(), 1),
        ("an open host's full day", 429, {"code": "signup_paused", "message": "x"}, 1),
        ("a 200 that registered someone", 200, {"identity": {"id": "x"}, "session": None}, 1),
    ))
    check("R.29", "the_closed_probe_passes_only_on_the_proxys_invite_refusal_and_sends_a_password_kratos_refuses", probe_problems("closed", results))


def smoke_open_mode_skips_the_invite(rig):
    problems = []
    sys.path.insert(0, str(ROOT / "check"))
    try:
        import pilot_rollout_smoke as m
    finally:
        sys.path.pop(0)
    run = "20261210t010203z-0123abcd"
    if m.invite_commands("invited", run) != [f"sudo -n /opt/fbx/deploy/pilot-smoke-invite.sh add {run}"]:
        problems.append(f"an invited smoke should add its temporary address to the invite list first: {m.invite_commands('invited', run)}")
    if m.invite_commands("open", run) != []:
        problems.append(f"an open smoke must not put its address on the invite list: {m.invite_commands('open', run)}")
    for argv, want in ((["https://x"], "invited"), (["https://x", "open"], "open"), (["https://x", "invited"], "invited")):
        if m.mode_of(argv) != want:
            problems.append(f"{argv} should mean {want}: {m.mode_of(argv)}")
    for argv in (["https://x", "everyone"], ["https://x", "open", "more"], []):
        try:
            m.mode_of(argv)
            problems.append(f"{argv} should be refused")
        except SystemExit:
            pass
    check("R.28", "the_smoke_registers_an_address_on_no_list_when_sign_up_is_open", problems)


def a_commit_in_a_temp_clone_starts_no_background_git_clean_up(rig):
    problems = []
    origin, clone, marker = rig.tmp / "gc-origin", rig.tmp / "gc-clone", rig.tmp / "gc-started"
    own = {**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}
    bare = {k: v for k, v in own.items() if k in ("GIT_CONFIG_GLOBAL", "GIT_CONFIG_NOSYSTEM") or not k.startswith("GIT_CONFIG_")}
    ident = ["-c", "user.name=t", "-c", "user.email=t@t"]

    def git(env, *args):
        subprocess.run(["git", *args], check=True, env=env)

    git(own, "init", "-q", str(origin))
    for name in ("a", "b"):
        (origin / name).write_text(name + "\n")
        git(own, "-C", str(origin), "add", name)
        git(own, "-C", str(origin), *ident, "commit", "-qm", name)
        git(own, "-C", str(origin), "repack", "-dq")
    git(own, "clone", "-q", str(origin), str(clone))
    packs = sorted(p.name for p in (clone / ".git" / "objects" / "pack").glob("*.pack"))
    if len(packs) != 2:
        problems.append(f"the temp clone should hold the two packs of its origin, as a local clone of the checkout does: {packs}")
    hook = clone / ".git" / "hooks" / "pre-auto-gc"
    hook.write_text(f"#!/bin/sh\necho started >> '{marker}'\nexit 1\n")
    hook.chmod(0o755)
    for key, value in (("gc.auto", "1"), ("gc.autoPackLimit", "1"), ("gc.autoDetach", "true"), ("maintenance.auto", "true"),
                       ("maintenance.gc.enabled", "true"), ("core.hooksPath", str(hook.parent))):
        git(own, "-C", str(clone), "config", key, value)
    for name, env in (("control", bare), ("c", own)):
        marker.unlink(missing_ok=True)
        (clone / name).write_text(name + "\n")
        git(env, "-C", str(clone), "add", name)
        git(env, "-C", str(clone), *ident, "commit", "-qm", name)
        if name == "control" and not marker.exists():
            version = subprocess.run(["git", "--version"], capture_output=True, text=True).stdout.strip()
            problems.append(f"the control commit, without the selftest's git settings and with automatic gc on in the clone, did not start "
                            f"git's automatic gc, so this case cannot prove anything on this git ({version})")
            break
        if name == "c" and marker.exists():
            problems.append("a commit in a temp clone with more packs than gc.autoPackLimit started git's automatic gc, which goes on in the "
                            "background and races the removal of the temp folder (#473)")
    check("R.50", "a_commit_in_a_temp_clone_starts_no_background_git_clean_up", problems)


PAGE_HEAD = "9" * 40
PAGE_INDEX = ('<!doctype html><link rel="icon" href="/icon.svg"><link rel="stylesheet" href="/app.css">'
              '<script src="/vendor/qrcode.js"></script><script src="/app.js"></script>\n')


def page_listings(sha, crates="c" * 40):
    return {f"{GH_REPO}/contents?ref={sha}": [{"name": n, "sha": h} for n, h in (("crates", crates), ("Cargo.lock", "1" * 40), ("README.md", "2" * 40))],
            f"{GH_REPO}/contents/deploy?ref={sha}": [{"name": n, "sha": h} for n, h in (("front", "3" * 40), ("compose.yaml", "4" * 40), ("aws", sha))],
            f"{GH_REPO}/contents/check?ref={sha}": [{"name": n, "sha": h} for n, h in (("page_e2e", "5" * 40), ("pilot_rollout_selftest.py", sha))]}


def page_rig(rig, name, change=None):
    r = RollRig(rig.tmp / name)
    site = r.root / "deploy" / "front" / "site"
    (site / "vendor").mkdir(parents=True)
    shutil.copy(ROOT / "deploy" / "front" / "fingerprint.sh", site.parent / "fingerprint.sh")
    for f, body in (("index.html", PAGE_INDEX), ("app.css", "body { color: #111 }\n"), ("app.js", "console.log('old')\n"), ("openapi.json", "{}\n"),
                    ("icon.svg", "<svg/>\n"), ("vendor/qrcode.js", "function qrcode() {}\n")):
        (site / f).write_text(body)
    if (AWS / "page-release.sh").is_file():
        shutil.copy(AWS / "page-release.sh", r.repo / "page-release.sh")
    r.git("add", "-A")
    r.git("commit", "-q", "-m", "page old")
    r.old = r.git("rev-parse", "HEAD").strip()
    change = change or {"deploy/front/site/app.js": "console.log('new')\n", "deploy/front/site/vendor/qrcode.js": "function qrcode() { return 1 }\n",
                        "README.md": "the page shows more\n", "check/page_e2e/browser.py": "print('new journey')\n"}
    for path, body in change.items():
        (r.root / path).parent.mkdir(parents=True, exist_ok=True)
        (r.root / path).write_text(body)
    r.git("add", "-A")
    r.git("commit", "-q", "-m", "page new")
    r.new = r.git("rev-parse", "HEAD").strip()
    r.git("push", "-q", "origin", "main")
    front = f"{REGISTRY}/fbx-front@{digest('fbx-front', r.old)}"
    r.image = f"{REGISTRY}/fbx-front@{digest('fbx-front', r.new)}"
    before = r.fake / "host" / "before"
    (before / "page.1.txt").write_text(f"PAGE exchange {REGISTRY}/fbx-exchange@{digest('fbx-exchange', r.old)} {r.old}\nPAGE front {front} {r.old}\n"
                                       f"PAGE base {front}\nPAGE env none\nPAGE unit reads /opt/fbx/page.env\nDONE\n")
    (before / "page.2.txt").write_text(f"PAGE switched {r.image} {r.new}\nDONE\n")
    (before / "page.3.txt").write_text(f"PAGE switched {front} {r.old}\nDONE\n")
    for n, commit in ((2, r.new), (3, r.old)):
        page_built(r, commit, r.fake / f"site-{n}")
    (r.fake / "site").mkdir()
    jobs = [{"name": n, "conclusion": "success"} for n in ("changes", "docs", "page-main", "page-funds", "ci-gate")]
    r.gh = {f"{GH_REPO}/compare/{r.new}...main": {"status": "identical", "files": []},
            f"{GH_REPO}/compare/{r.old}...{r.new}": {"status": "ahead", "files": [{"filename": p} for p in sorted(change)]},
            f"{GH_REPO}/commits/{r.new}/pulls": [{"number": 600, "merge_commit_sha": r.new, "merged_at": "2026-12-24T01:00:00Z", "head": {"sha": PAGE_HEAD}}],
            f"{GH_REPO}/actions/workflows/ci.yml/runs?head_sha={PAGE_HEAD}&event=pull_request&status=completed&per_page=100":
                {"workflow_runs": [{"id": 61, "event": "pull_request", "head_sha": PAGE_HEAD, "path": ".github/workflows/ci.yml",
                                    "conclusion": "success", "created_at": "2026-12-24T00:30:00Z"}]},
            f"{GH_REPO}/actions/runs/61/jobs?per_page=100": {"jobs": jobs},
            GH_RUNS: {"total_count": 0, "workflow_runs": []},
            **page_listings(r.new), **page_listings(PAGE_HEAD)}
    (r.fake / "gh.json").write_text(json.dumps(r.gh))
    return r


def page_built(r, commit, dest):
    work = dest.parent / f"built-{commit}"
    work.mkdir(exist_ok=True)
    subprocess.run(["bash", "-c", 'git -C "$1" archive "$2" deploy/front/site | tar -x -C "$3" && sh "$4" "$3/deploy/front/site"', "_",
                    str(r.root), commit, str(work), str(ROOT / "deploy" / "front" / "fingerprint.sh")], check=True)
    shutil.copytree(work / "deploy" / "front" / "site", dest)


def page_go(r, path=None):
    (r.fake / "log").write_text("")
    env = {**os.environ, **r.env, "PATH": path or f"{r.bin}:{os.environ['PATH']}", "FAKE": str(r.fake), "FBX_PILOT_CONFIG": str(r.config),
           "AWS_PROFILE": "fbx-pilot"}
    p = subprocess.run([shutil.which("bash"), str(r.repo / "page-release.sh"), r.new], env=env, capture_output=True, text=True, timeout=120,
                       check=False, cwd=r.root)
    return p.returncode, p.stdout, p.stderr


def page_lines(r):
    p = r.config / "pilot-page-releases.jsonl"
    return [json.loads(l) for l in p.read_text().splitlines()] if p.exists() else []


def page_release_ships_a_page_only_change(rig):
    problems = []
    r = page_rig(rig, "released")
    rc, out, err = page_go(r)
    said = out + err
    if rc != 0 or "PASS page-release" not in said:
        problems.append(f"a page-only change with green page jobs should be released: {rc} {said[-500:]}")
    if f"push-images.sh {r.new} pilot front" not in r.log():
        problems.append(f"it should build and push the front image alone for {r.new}: {r.log()[-300:]}")
    locks = r.hostscript_args("lock")
    if r.hostscript_args("page") != ["facts", f"switch {r.image} {r.new}"]:
        problems.append(f"it should read the host, then switch the front alone to {r.image} by its digest: {r.hostscript_args('page')}")
    if len(locks) != 2 or not locks[0].startswith("take page-release-") or locks[1] != "drop " + locks[0].split()[1]:
        problems.append(f"it should take the host lock under its own name first and drop the same lock at the end: {locks}")
    ssh = [l for l in r.log().splitlines() if l.startswith("ssh ")]
    if set(r.ssh_names()) != {"page", "lock"} or len(ssh) != 4 or "pilot-play.sh" in r.log():
        problems.append(f"it should reach the host only through lock.sh and page.sh, never the play, the exchange, postgres, the journal, backups or snapshots: {r.ssh_names()} {ssh}")
    fetched = [l.split()[-1] for l in r.log().splitlines() if l.startswith("curl ")]
    paths = sorted(f.split("?")[0] for f in fetched[1:])
    if fetched[:1] != ["https://pilot.fbatchex.com/"] or paths != [f"https://pilot.fbatchex.com/{p}" for p in ("app.css", "app.js", "icon.svg", "vendor/qrcode.js")] \
            or not all(re.search(r"\?v=[0-9a-f]{64}$", f) for f in fetched[1:]):
        problems.append(f"it should fetch / and every address the built index.html loads, with its ?v= fingerprint: {fetched}")
    lines = page_lines(r)
    if len(lines) != 1 or lines[0].get("result") != "released" or lines[0].get("commit") != r.new or lines[0].get("from_page") != r.old:
        problems.append(f"the operator log should keep one released line naming the commit and the page before it: {lines}")
    check("G.1", "a_page_only_change_with_green_page_jobs_is_released_to_the_front_alone_and_proved_at_every_address_the_page_loads", problems)


def page_release_refuses_a_rust_change(rig):
    problems = []
    for path in ("crates/fbx-core/src/lib.rs", "deploy/front/site/openapi.json", "deploy/front/site/docs/index.html", "deploy/front/site/terms/index.html",
                 "deploy/front/site/llms.txt", "deploy/aws/pilot-release", "deploy/aws/rollout/routes.json", "check/fbx_request.py", "deploy/aws/pilot-visitors.py"):
        r = page_rig(rig, "refused-" + re.sub(r"[^a-z0-9]+", "-", path), {"deploy/front/site/app.js": "console.log('new')\n", path: "changed\n"})
        rc, out, err = page_go(r)
        if rc != 3 or "use the full rollout" not in err or path not in err:
            problems.append(f"a change holding {path} should be refused with exit 3, naming it and the full rollout: {rc} {(out + err)[-300:]}")
        if "push-images.sh" in r.log() or "switch" in " ".join(r.hostscript_args("page")) or page_lines(r):
            problems.append(f"with {path} changed nothing should be built, switched or logged: {r.log()[-300:]}")
    check("G.2", "a_change_outside_the_page_files_a_page_release_may_change_is_refused_with_use_the_full_rollout", problems)


def page_release_ignores_paths_that_cannot_change_the_host(rig):
    problems = []
    inert = {".github/workflows/ci.yml": "changed\n", "check/pilot_rollout_smoke.py": "changed\n", "check/clearing_cases.py": "changed\n",
             "docs/pilot-runbook.md": "changed\n", "specs/001zzl-more-markets.md": "changed\n", "deploy/aws/pilot-ops.sh": "changed\n"}
    r = page_rig(rig, "released-beside-inert", {"deploy/front/site/app.js": "console.log('new')\n", **inert})
    rc, out, err = page_go(r)
    if rc != 0 or "PASS page-release" not in out + err:
        problems.append(f"CI, check, spec, doc and operator-tool changes beside a page change should not refuse the page release: {rc} {(out + err)[-500:]}")
    check("G.2a", "ci_check_spec_doc_and_operator_tool_changes_beside_a_page_change_do_not_refuse_a_page_release", problems)


def page_release_needs_green_page_jobs(rig):
    problems = []
    r = page_rig(rig, "red")
    r.gh[f"{GH_REPO}/actions/runs/61/jobs?per_page=100"]["jobs"][3]["conclusion"] = "failure"
    (r.fake / "gh.json").write_text(json.dumps(r.gh))
    rc, out, err = page_go(r)
    if rc == 0 or "no page evidence" not in err or "page-funds failure" not in err:
        problems.append(f"page jobs not green should be refused, naming the job: {rc} {(out + err)[-400:]}")
    if "push-images.sh" in r.log() or "switch" in " ".join(r.hostscript_args("page")):
        problems.append(f"nothing should be built or switched: {r.log()[-300:]}")
    check("G.3", "a_page_change_whose_page_jobs_are_not_green_is_refused", problems)


def page_release_rolls_back_a_page_that_differs(rig):
    problems = []
    for name, plant, says in (("app", lambda r: (r.fake / "site-2" / "app.js").write_text("console.log('other')\n"), "is not byte-identical"),
                              ("vendor", lambda r: (r.fake / "site-2" / "vendor" / "qrcode.js").write_text("function other() {}\n"), "vendor/qrcode.js?v="),
                              ("cache", lambda r: (r.fake / "no-cache-header-2").touch(), "Cache-Control: no-cache")):
        r = page_rig(rig, "differs-" + name)
        plant(r)
        rc, out, err = page_go(r)
        if rc != 1 or says not in err or "ROLLED BACK" not in err:
            problems.append(f"{name}: a live address unlike the commit's build should fail the proof, roll back and say so: {rc} {(out + err)[-500:]}")
        if r.hostscript_args("page") != ["facts", f"switch {r.image} {r.new}", "switch base"]:
            problems.append(f"{name}: it should put the previous front image back: {r.hostscript_args('page')}")
        if [l.get("result") for l in page_lines(r)] != ["rolled back"]:
            problems.append(f"{name}: the operator log should say rolled back: {page_lines(r)}")
    check("G.4", "a_failed_proof_at_any_address_the_page_loads_puts_the_previous_front_image_back_proves_it_and_says_so", problems)


def page_release_needs_every_tool(rig):
    problems = []
    r = page_rig(rig, "tools")
    farm = r.tmp / "farm"
    farm.mkdir()
    for tool in ("bash", "env", "git", "grep", "mktemp", "python3", "sed", "sh", "sha256sum", "tar", "cat", "cut", "head", "tail", "tr"):
        (farm / tool).symlink_to(shutil.which(tool))
    rc, out, err = page_go(r, path=f"{r.bin}:{farm}")
    if rc == 0 or "cmp is required" not in err or r.log().strip():
        problems.append(f"with cmp missing it should stop before acting, naming cmp: {rc} {(out + err)[-300:]} {r.log()[-200:]}")
    check("G.5", "a_missing_tool_stops_the_page_release_before_it_acts", problems)


def page_release_needs_the_job_inputs_of_the_target(rig):
    problems = []
    r = page_rig(rig, "moved")
    r.gh.update(page_listings(PAGE_HEAD, crates="d" * 40))
    (r.fake / "gh.json").write_text(json.dumps(r.gh))
    rc, out, err = page_go(r)
    if rc != 1 or "no page evidence" not in err or "other page job inputs" not in err or "crates" not in err:
        problems.append(f"page jobs that ran on other crates than the target's should be refused, naming crates: {rc} {(out + err)[-400:]}")
    if "push-images.sh" in r.log() or "switch" in " ".join(r.hostscript_args("page")):
        problems.append(f"nothing should be built or switched: {r.log()[-300:]}")
    check("G.9", "page_jobs_that_tested_other_crates_or_build_files_than_the_target_are_not_page_evidence", problems)


def page_release_waits_for_the_host_lock(rig):
    problems = []
    for holder in ("rollout 2026-12-24T03:00:00Z", "page-release-20261224030000-77 2026-12-24T03:00:00Z"):
        r = page_rig(rig, "locked-" + holder.split()[0][:12])
        (r.fake / "host" / "before" / "lock.txt").write_text(f"LOCK refused: /opt/fbx/release.lock is held by {holder}\n")
        (r.fake / "host" / "rc-lock").write_text("1\n")
        rc, out, err = page_go(r)
        if rc != 1 or "host lock is held" not in err or holder not in err:
            problems.append(f"with the lock held by {holder} the page release should refuse, naming the holder: {rc} {(out + err)[-300:]}")
        if r.hostscript_args("page") or "push-images.sh" in r.log() or len(r.hostscript_args("lock")) != 1:
            problems.append(f"with the lock held by {holder} it should read nothing, build nothing and not drop the other holder's lock: {r.log()[-300:]}")
    check("G.11", "a_page_release_refuses_while_a_rollout_or_another_page_release_holds_the_host_lock", problems)


PAGE_TASK = "A rollout runs its own front image, so no page release outlives it"


def page_on_host(r, page, listed=True):
    old = f"FACT running fbx-front-1 {REGISTRY}/fbx-front@{digest('fbx-front', FROM_SHA)} yes\n"
    ref = f"{REGISTRY}/fbx-front@{digest('fbx-front', page)}"
    r.host("before", "facts", lambda t: swap(t, old, f"FACT page_image {ref}\nFACT page_commit {page}\nFACT running fbx-front-1 {ref} yes\n"))
    if listed:
        page_task_listed(r)


def page_task_listed(r):
    i = json.loads(r.input.read_text())
    i["expected_changed_tasks"] = [*i["expected_changed_tasks"], PAGE_TASK]
    r.input.write_text(json.dumps(i))
    (r.fake / "play-output").write_text(swap(PLAY, "TASK [Anything unchanged]", f"TASK [{PAGE_TASK}] ***\nchanged: [pilot]\nTASK [Anything unchanged]"))


def roll_keeps_a_newer_page_release(rig):
    problems = []
    for name, held in (("held", True), ("older", False)):
        r = RollRig(rig.tmp / name)
        page = r.commit
        if not held:
            r.git("checkout", "-q", "-b", "side")
            (r.root / "side").write_text("x\n")
            r.git("add", "-A")
            r.git("commit", "-q", "-m", "a page release main does not hold")
            page = r.git("rev-parse", "HEAD").strip()
            r.git("checkout", "-q", "main")
        page_on_host(r, page)
        rc, out, err = r.go()
        if held and (rc != 75 or not r.began("r", "W8") or "holds it" not in out + err):
            problems.append(f"a rollout of a commit that holds the page release should pass U1 with the front already newer and go on: {rc} {(out + err)[-400:]}")
        if not held and (rc == 0 or "would put an older page back" not in out + err or r.began("r", "U2")):
            problems.append(f"a rollout of a commit that does not hold the page release should stop at U1: {rc} {(out + err)[-400:]}")
    check("G.6", "a_full_rollout_after_a_page_release_keeps_the_newer_page", problems)


def roll_input_names_the_page_env_task_exactly_when_the_host_has_a_page_release(rig):
    problems = []
    for name, page, listed, says in (("page-unlisted", True, False, "add it to the input's expected_changed_tasks"),
                                     ("none-listed", False, True, "remove it from the input's expected_changed_tasks")):
        for step in ("U1", "W8"):
            r = RollRig(rig.tmp / f"{name}-{step}")
            if page:
                page_on_host(r, r.commit, listed=False)
            if listed:
                page_task_listed(r)
            rc, out, err = r.go(step=step)
            if rc == 0 or says not in out + err or PAGE_TASK not in out + err or "pilot-play.sh" in r.log() or r.hostscript_args("lock") and step == "U1":
                problems.append(f"{name}: {step} should refuse before anything changes, naming the task and saying to {says.split(' it ')[0]} it: {rc} {(out + err)[-300:]} {r.hostscript_args('lock')}")
    check("G.14", "u1_and_w8_refuse_an_input_that_does_not_name_the_page_env_task_exactly_when_the_host_has_a_page_release", problems)


def roll_u1_refusal_takes_no_lock(rig):
    problems = []
    rig.host("before", "facts", lambda t: t.replace(digest("fbx-exchange", FROM_SHA), digest("fbx-exchange", "2" * 40)))
    rc, out, err = rig.go(step="U1")
    if rc == 0 or "live is not the release" not in out + err or rig.hostscript_args("lock"):
        problems.append(f"a U1 refusal should leave the host lock untaken, so the next rollout id is not blocked: {rc} {rig.hostscript_args('lock')} {(out + err)[-200:]}")
    check("G.16", "a_u1_refusal_takes_no_host_lock", problems)


DECLINED_W1 = "DECLINED W1: the step exited 1 and printed no FAIL line"


def refuse_the_push(r):
    (r.fake / "push-fail-1").write_text("ERROR: failed to push: unauthorized\n")


def lock_rig(rig, name):
    r = RollRig(rig.tmp / name)
    (r.fake / "real-lock").touch()
    return r


def held_by(r):
    p = r.fake / "release.lock"
    return p.read_text().split(" ")[0] if p.exists() else None


def a_stop_before_the_play_releases_the_rollouts_own_lock(rig):
    problems = []
    r = lock_rig(rig, "decline-w1-lock")
    refuse_the_push(r)
    rc, out, err = r.go()
    lines = err.splitlines()
    stop = next((i for i, l in enumerate(lines) if l.startswith("STOP W1: exit 1;")), None)
    if rc != 1 or held_by(r) is not None or "hostscript lock drop rollout-r" not in r.log() or r.began("r", "U4"):
        problems.append(f"a stop at W1 should exit 1 as before, run nothing after it and drop the rollout's own host lock: {rc} {held_by(r)} {(out + err)[-300:]}")
    if stop is None or not stop < len(lines) - 1 or lines[-1] != DECLINED_W1 or [l for l in (out + err).splitlines() if l.startswith("DECLINED")] != [DECLINED_W1]:
        problems.append(f"after the STOP line the rollout should print one line '{DECLINED_W1}' last: {lines[-4:]}")
    (r.fake / "push-fail-1").unlink()
    rc, out, err = r.go(rollout="r2")
    if rc != 75 or held_by(r) != "rollout-r2" or not r.began("r2", "W8") or [(s, x) for s, e, x in r.steps("r2") if s == "W1" and e == "end"] != [("W1", 0)]:
        problems.append(f"the next rollout should take the lock under its own id, pass W1 and go on to F3: {rc} {held_by(r)} {(out + err)[-300:]}")
    u = lock_rig(rig, "decline-u1")
    (u.root / "later.txt").write_text("later\n")
    u.git("add", "-A")
    u.git("commit", "-qm", "main moves on")
    u.git("push", "-q", "origin", "HEAD:main")
    u.git("checkout", "-q", u.commit)
    rc, out, err = u.go()
    said = [l for l in err.splitlines() if l.startswith("DECLINED")]
    if rc != 1 or held_by(u) is not None or len(said) != 1 or not said[0].startswith("DECLINED U1: main has moved past") or err.splitlines()[-1:] != said:
        problems.append(f"a stop at U1 before it took the lock finds no lock to drop (LOCK none) and is a decline: {rc} {held_by(u)} {said} {err[-300:]}")
    w = lock_rig(rig, "decline-w1")
    (w.fake / "push-fail-1").write_text("ERROR: failed to push: unauthorized\n")
    rc, out, err = w.go()
    said = [l for l in err.splitlines() if l.startswith("DECLINED")]
    if rc == 0 or held_by(w) is not None or len(said) != 1 or not said[0].startswith("DECLINED W1: ") or w.began("r", "U4"):
        problems.append(f"a stop at W1, before the play, should drop the lock U1 took and be a decline: {rc} {held_by(w)} {said} {err[-300:]}")
    check("G.18", "a_stop_before_the_play_releases_the_rollouts_own_lock", problems)


def a_stop_before_the_play_never_releases_another_rollouts_lock(rig):
    problems = []
    r = lock_rig(rig, "decline-other-u1")
    (r.fake / "release.lock").write_text("rollout-other 2026-12-26T20:22:40Z\n")
    rc, out, err = r.go()
    said = [l for l in (out + err).splitlines() if l.startswith("NOT DECLINED U1: ")]
    if rc != 1 or (r.fake / "release.lock").read_text() != "rollout-other 2026-12-26T20:22:40Z\n" or r.began("r", "U2") \
            or [l for l in (out + err).splitlines() if l.startswith("DECLINED")] or len(said) != 1 or "rollout-r" not in said[0]:
        problems.append(f"a U1 stop on another rollout's lock should keep that lock, print no DECLINED line, say the lock was not dropped and exit 1: {rc} {said} {(out + err)[-400:]}")
    for name, change in (("other", lambda x: (x.fake / "release.lock").write_text("page-release-20261226-9 2026-12-26T20:22:40Z\n")),
                         ("unanswered", lambda x: (x.fake / "ssh-fail-lock").touch())):
        c = lock_rig(rig, f"decline-{name}-w1")
        failed = advance(c, "U3")
        if failed:
            problems.append(f"{name}: U1 to U3 should pass first: {failed}")
            continue
        change(c)
        kept = (c.fake / "release.lock").read_text()
        refuse_the_push(c)
        rc, out, err = c.go()
        said = [l for l in (out + err).splitlines() if l.startswith("NOT DECLINED W1: ")]
        if rc != 1 or (c.fake / "release.lock").read_text() != kept or [l for l in (out + err).splitlines() if l.startswith("DECLINED")] or len(said) != 1 or c.began("r", "U4"):
            problems.append(f"{name}: a W1 stop whose lock drop is refused or unanswered should keep the lock, print no DECLINED line, say so and exit 1: {rc} {said} {(out + err)[-400:]}")
    check("G.19", "a_stop_before_the_play_never_releases_another_rollouts_lock", problems)


def a_stop_at_or_after_the_play_keeps_the_lock(rig):
    problems = []
    refusal = "rollout r declined at W1 and dropped its host lock; the host may have changed since its U1; start a new rollout id"
    for name, change in (("same-host", None),
                         ("changed-host", lambda x: x.host("before", "facts", lambda t: t.replace(digest("fbx-exchange", FROM_SHA), digest("fbx-exchange", "2" * 40))))):
        r = lock_rig(rig, f"decline-then-resume-{name}")
        refuse_the_push(r)
        rc, out, err = r.go()
        stop = [l for l in err.splitlines() if l.startswith("STOP W1: exit 1;")]
        if rc != 1 or held_by(r) is not None or DECLINED_W1 not in err.splitlines() or len(stop) != 1 or "run the same command again" in stop[0] \
                or "start a new rollout id" not in stop[0]:
            problems.append(f"{name}: the first run should decline at W1, drop the lock and say in its STOP line to start a new rollout id, not to run the same command again: {rc} {held_by(r)} {stop} {err[-300:]}")
        (r.fake / "push-fail-1").unlink()
        if change:
            change(r)
            rc, out, err = r.go(rollout="fresh")
            if rc == 0 or not any(l.startswith("FAIL U1: live is not the release") for l in err.splitlines()):
                problems.append(f"{name}: a fresh rollout's U1 should refuse the changed host: {rc} {err[-300:]}")
        began = [s for s, e, x in r.steps("r") if e == "begin"]
        for step in ("all", "U4", "C2", "W8", "U9"):
            rc, out, err = r.go(step=step)
            if rc == 0 or f"FAIL {step}: {refusal}" not in err.splitlines() or held_by(r) is not None or [s for s, e, x in r.steps("r") if e == "begin"] != began \
                    or r.ssh_names() or r.began("r", "W8"):
                problems.append(f"{name}: resuming the declined rollout with {step} should refuse with '{refusal}', take no lock, call no host script and play nothing: {rc} {held_by(r)} {r.ssh_names()} {(out + err)[-400:]}")
    s = lock_rig(rig, "after-the-play-u9")
    (s.fake / "smoke-rc").write_text("1\n")
    rc, out, err = s.go()
    if rc != 1 or held_by(s) != "rollout-r" or "STOP U9: exit 1;" not in err or [l for l in (out + err).splitlines() if "DECLINED" in l] or "hostscript lock drop" in s.log():
        problems.append(f"a stop at U9, after the play, should keep the lock with no DECLINED line and no drop: {rc} {held_by(s)} {(out + err)[-400:]}")
    p = lock_rig(rig, "failed-w8-then-resume")
    (p.fake / "fail-play").touch()
    rc, out, err = p.go()
    if rc != 1 or held_by(p) != "rollout-r" or "STOP W8: exit 1; the journal" not in err or [l for l in (out + err).splitlines() if "DECLINED" in l]:
        problems.append(f"a failed W8 should stop and keep the rollout's lock: {rc} {held_by(p)} {(out + err)[-400:]}")
    for step, plant in (("U6", lambda: (p.fake / "fail-watch-start").touch()),
                        ("C2", lambda: ((p.fake / "fail-watch-start").unlink(), (p.fake / "host" / "rc-snapshots").write_text("1\n")))):
        plant()
        rc, out, err = p.go()
        if rc == 0 or held_by(p) != "rollout-r" or f"STOP {step}: exit" not in err or [l for l in (out + err).splitlines() if "DECLINED" in l] \
                or "hostscript lock drop" in p.log():
            problems.append(f"resuming after a failed W8, a stop at {step} comes after the play began and should keep the lock with no DECLINED line and no drop: {rc} {held_by(p)} {(out + err)[-400:]}")
    check("G.20", "a_stop_at_or_after_the_play_keeps_the_lock", problems)


def a_failed_automatic_smoke_closes_the_rollout_and_drops_its_lock(rig):
    problems = []
    r = lock_rig(rig, "failed-automatic-smoke")
    r.env["FBX_PILOT_RELEASE"] = FROM_SHA
    (r.fake / "smoke-rc").write_text("1\n")
    rc, out, err = r.go()
    events = r.steps()
    if rc != 1 or ("W8", "end", 0) not in events or ("U9", "end", 1) not in events or r.began("r", "U10"):
        problems.append(f"the automatic rollout should pass W8 and stop at the failing smoke: exit {rc}, steps {events[-4:]} {(out + err)[-300:]}")
    if held_by(r) is not None or r.hostscript_args("lock")[-1:] != ["drop rollout-r"] or ("all", "live-closed", None) not in events:
        problems.append(f"failed U9 should close the rollout and drop its own lock after W8 passed: lock owner {held_by(r)}, steps {events[-3:]}")
    for step in ("all", "U9", "U12"):
        rc, out, err = r.go(step=step)
        if rc == 0 or "start a new rollout id" not in err or r.ssh_names():
            problems.append(f"{step} should refuse the closed rollout id before calling the host: exit {rc}, host calls {r.ssh_names()}")
    check("G.24", "a_failed_automatic_smoke_closes_the_rollout_and_drops_its_lock", problems)


def close_drops_the_lock_of_a_rollout_whose_play_passed_and_refuses_one_whose_play_did_not(rig):
    problems = []
    r = lock_rig(rig, "close-after-w8")
    r.host("after", "facts", lambda t: t.replace("FACT exchange_restarts 0", "FACT exchange_restarts 1"))
    rc, out, err = r.go()
    events = r.steps()
    if rc == 0 or ("W8", "end", 0) not in events or ("U7", "end", 21) not in events or held_by(r) != "rollout-r":
        problems.append(f"without the automatic release a failed U7 should keep the lock: exit {rc}, lock {held_by(r)}, steps {events[-4:]} {(out + err)[-300:]}")
    rc, out, err = r.go(step="close")
    events = r.steps()
    if rc != 0 or held_by(r) is not None or ("all", "live-closed", None) not in events or r.hostscript_args("lock")[-1:] != ["drop rollout-r"]:
        problems.append(f"close should drop the rollout's own lock and record live-closed: exit {rc}, lock {held_by(r)}, steps {events[-3:]} {(out + err)[-300:]}")
    rc, out, err = r.go(step="close")
    if rc != 0:
        problems.append(f"a second close should find nothing left to do: exit {rc} {(out + err)[-200:]}")
    e = lock_rig(rig, "close-before-w8")
    (e.fake / "fail-play").touch()
    rc, out, err = e.go()
    rc, out, err = e.go(step="close")
    if rc == 0 or held_by(e) != "rollout-r" or "FAIL close:" not in err:
        problems.append(f"close after a failed W8 should refuse and keep the lock: exit {rc}, lock {held_by(e)} {(out + err)[-200:]}")
    check("G.25", "close_drops_the_lock_of_a_rollout_whose_play_passed_and_refuses_one_whose_play_did_not", problems)


def older_page_on_host(r):
    r.git("checkout", "-q", "-b", "side")
    (r.root / "side").write_text("x\n")
    r.git("add", "-A")
    r.git("commit", "-q", "-m", "a page release main does not hold")
    page = r.git("rev-parse", "HEAD").strip()
    r.git("checkout", "-q", "main")
    page_on_host(r, page)


def a_u1_stop_on_a_host_unlike_its_records_is_a_halt_not_a_decline(rig):
    problems = []
    other = "FACT image FBX_OTHER_IMAGE=" + REGISTRY + "/fbx-other@sha256:" + "0" * 64 + "\n"
    writer = f"FACT image FBX_EXCHANGE_IMAGE={REGISTRY}/fbx-exchange@{digest('fbx-exchange', 'c' * 40)}\n"
    for name, states, make, said in (
            ("live-differs", False, lambda r: r.host("before", "facts", lambda t: t.replace(digest("fbx-exchange", FROM_SHA), digest("fbx-exchange", "2" * 40))), "live is not the release"),
            ("unknown-image", False, lambda r: r.host("before", "facts", lambda t: other + t), "the host's host.env names an image variable"),
            ("host-does-not-say", False, lambda r: r.host("before", "facts", lambda t: swap(t, "FACT ambiguous_not_paid 0\n", "")), "the host does not say"),
            ("owner-decides", True, lambda r: r.host("before", "facts", lambda t: swap(t, "FACT ambiguous_not_paid 0", "FACT ambiguous_not_paid 1")), "the owner decides"),
            ("page-task-without-page", False, page_task_listed, "the host runs no page release"),
            ("page-without-task", False, lambda r: page_on_host(r, r.commit, listed=False), "the host runs a page release"),
            ("older-page", False, older_page_on_host, "the pilot's page runs"),
            ("writer-unknown", True, lambda r: r.host("before", "facts", lambda t: re.sub(r"(?m)^FACT image FBX_EXCHANGE_IMAGE=.*\n", writer, t)), ", but its writer image "),
            ("exchange-not-by-digest", True, lambda r: r.host("before", "facts", lambda t: re.sub(r"(?m)^FACT image FBX_EXCHANGE_IMAGE=" + re.escape(REGISTRY), "FACT image FBX_EXCHANGE_IMAGE=" + REGISTRY.upper(), t)),
             ", but its FBX_EXCHANGE_IMAGE is not an fbx-exchange image named by its digest")):
        if states:
            r = states_rig(rig.tmp, f"halt-u1-{name}")
            (r.fake / "real-lock").touch()
        else:
            r = lock_rig(rig, f"halt-u1-{name}")
        make(r)
        rc, out, err = r.go()
        lines = (out + err).splitlines()
        fail = [l for l in lines if l.startswith("FAIL U1: ")]
        if rc != 1 or not fail or said not in fail[-1] or [l for l in lines if l.startswith("DECLINED")] or len([l for l in lines if l.startswith("NOT DECLINED U1: ")]) != 1 \
                or "hostscript lock drop" in r.log() or held_by(r) is not None or r.began("r", "U2") or [e for s, e, x in r.steps("r") if e in ("declined", "declining")]:
            problems.append(f"{name}: a U1 stop because the host is not what the records say should stay a halt: no DECLINED line, one NOT DECLINED U1 line, no drop and no declined event: {rc} {fail[-1:]} {(out + err)[-400:]}")
    check("G.21", "a_u1_stop_on_a_host_unlike_its_records_is_a_halt_not_a_decline", problems)


def a_kill_during_the_decline_leaves_an_id_that_cannot_resume(rig):
    import signal
    import time
    problems = []
    r = lock_rig(rig, "decline-killed")
    refuse_the_push(r)
    (r.fake / "stall-lock.3").touch()
    env = {**os.environ, **r.env, "PATH": f"{r.bin}:{os.environ['PATH']}", "FAKE": str(r.fake), "FBX_PILOT_CONFIG": str(r.config), "AWS_PROFILE": "fbx-pilot"}
    proc = subprocess.Popen(["bash", str(r.repo / "pilot-rollout.sh"), "r", "all", r.commit, str(r.input)], env=env, cwd=r.root,
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    deadline = time.monotonic() + 120
    while not (r.fake / "hanging").exists() and proc.poll() is None and time.monotonic() < deadline:
        time.sleep(0.1)
    hung = (r.fake / "hanging").exists()
    os.killpg(proc.pid, signal.SIGKILL)
    proc.wait()
    if not hung or held_by(r) != "rollout-r" or [s for s, e, x in r.steps("r") if e == "declining"] != ["W1"]:
        problems.append(f"a rollout killed while its decline drops the lock should have journaled the decline first: hung {hung} {held_by(r)} {r.steps('r')[-4:]}")
    (r.fake / "push-fail-1").unlink()
    (r.fake / "stall-lock.3").unlink()
    began = [s for s, e, x in r.steps("r") if e == "begin"]
    for step in ("all", "U4", "W8", "U9"):
        rc, out, err = r.go(step=step)
        said = [l for l in err.splitlines() if l.startswith(f"FAIL {step}: rollout r began a decline at W1")]
        if rc == 0 or len(said) != 1 or "start a new rollout id" not in said[0] or [s for s, e, x in r.steps("r") if e == "begin"] != began or r.ssh_names() or r.began("r", "W8"):
            problems.append(f"resuming a rollout killed during its decline with {step} should refuse, take no lock and play nothing: {rc} {r.ssh_names()} {(out + err)[-400:]}")
    check("G.22", "a_kill_during_the_decline_leaves_an_id_that_cannot_resume", problems)


def a_stale_c2_in_a_declined_all_says_to_start_a_new_rollout_id(rig):
    problems = []
    r = lock_rig(rig, "decline-c2-stale")
    bad = advance(r, "U6")
    if bad:
        check("G.23", "a_stale_c2_in_a_declined_all_says_to_start_a_new_rollout_id", [bad])
        return
    r.host("before", "snapshots", lambda x: x.replace("HEAD 3030045", "HEAD 3090100").replace("NEWEST_SNAPSHOT seq 3016045", "NEWEST_SNAPSHOT seq 3090000"))
    rc, out, err = r.go()
    fail = [l for l in err.splitlines() if l.startswith("FAIL C2: ")]
    if rc != 43 or not any(l.startswith("DECLINED C2: ") for l in err.splitlines()) or not fail or "start a new rollout id" not in fail[-1] or "the same all command" in fail[-1]:
        problems.append(f"a stale C2 that declines the rollout should say to start a new rollout id, not to run the same all command: {rc} {fail[-1:]} {err[-300:]}")
    check("G.23", "a_stale_c2_in_a_declined_all_says_to_start_a_new_rollout_id", problems)


def page_release_interrupted(rig):
    import signal
    problems = []
    for call, keeps in ((1, False), (2, True)):
        r = page_rig(rig, f"interrupted-{call}")
        (r.fake / f"hang-page.{call}").touch()
        os.mkfifo(r.fake / f"hang-ack.{call}")
        os.mkfifo(r.fake / f"hang-hold.{call}")
        (r.fake / "log").write_text("")
        env = {**os.environ, **r.env, "PATH": f"{r.bin}:{os.environ['PATH']}", "FAKE": str(r.fake), "FBX_PILOT_CONFIG": str(r.config), "AWS_PROFILE": "fbx-pilot"}
        proc = subprocess.Popen([shutil.which("bash"), str(r.repo / "page-release.sh"), r.new], env=env, cwd=r.root, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True, start_new_session=True)
        fd = os.open(r.fake / f"hang-ack.{call}", os.O_RDONLY | os.O_NONBLOCK)
        ready = select.poll()
        ready.register(fd, select.POLLIN)
        try:
            reached = bool(ready.poll(60_000))
            if reached:
                os.read(fd, 1)
        finally:
            os.close(fd)
        if not reached:
            os.killpg(proc.pid, signal.SIGKILL)
            out, err = proc.communicate(timeout=60)
            problems.append(f"the fake host did not reach its hang within 60 s: {proc.returncode} {(out + err)[-300:]}")
            continue
        os.killpg(proc.pid, signal.SIGINT)
        out, err = proc.communicate(timeout=60)
        locks = r.hostscript_args("lock")
        dropped = any(l.startswith("drop ") for l in locks)
        if proc.returncode == 0 or dropped == keeps or ("stays held" in err) != keeps:
            problems.append(f"Ctrl-C {'while the front was changing should keep' if keeps else 'before anything changed should drop'} the host lock and say so: "
                            f"{proc.returncode} {locks} {err[-300:]}")
    check("G.17", "ctrl_c_before_the_switch_drops_the_host_lock_and_during_it_keeps_it", problems)


def page_release_keeps_the_lock_when_its_rollback_does_not_prove(rig):
    problems = []
    r = page_rig(rig, "rollback-fails")
    (r.fake / "site-2" / "app.js").write_text("console.log('other')\n")
    (r.fake / "site-3" / "app.js").write_text("console.log('neither')\n")
    rc, out, err = page_go(r)
    locks = r.hostscript_args("lock")
    if rc != 2 or "stays held" not in err or len(locks) != 1 or not locks[0].startswith("take page-release-"):
        problems.append(f"a rollback that does not prove should exit 2 and keep the host lock: {rc} {locks} {err[-300:]}")
    check("G.15", "a_page_release_whose_rollback_does_not_prove_keeps_the_host_lock", problems)


def host_facts_report_a_page_release(rig):
    problems = []
    h = HostRig(rig.tmp / "page-facts")
    ref = f"{REGISTRY}/fbx-front@{digest('fbx-front', '3' * 40)}"
    (h.tmp / "opt" / "fbx" / "page.env").write_text(f"FBX_PAGE_IMAGE={ref}\nFBX_PAGE_COMMIT={'3' * 40}\n")
    h.state["containers"]["fbx-front-1"] = {"ref": ref, "id": "sha256:f3"}
    h.state["images"][ref] = "sha256:f3"
    h.save()
    rc, out, err = h.run("facts", "r")
    lines = out.splitlines()
    for want in (f"FACT page_image {ref}", f"FACT page_commit {'3' * 40}", f"FACT running fbx-front-1 {ref} yes"):
        if want not in lines:
            problems.append(f"facts.sh should report {want!r}: {rc} {out[-300:]} {err[-200:]}")
    check("G.7", "facts_reports_the_page_release_and_the_front_it_runs", problems)


def page_host(rig, name, plant=None):
    h = HostRig(rig.tmp / f"page-{name}")
    opt = h.tmp / "opt" / "fbx"
    base = f"{REGISTRY}/fbx-front@{digest('fbx-front', COMMIT)}"
    files = ",".join(f"{opt}/deploy/{f}" for f in ("compose.yaml", "compose.cert.yaml", "compose.pilot.yaml"))
    caddy = {"type": "bind", "source": f"{opt}/deploy/Caddyfile.pilot", "target": "/etc/caddy/Caddyfile"}
    postgres, exchange = (f"{REGISTRY}/{r}@{digest(r, COMMIT)}" for r in ("fbx-postgres", "fbx-exchange"))
    h.state["model"] = {"exchange": {"environment": {"FBX_LISTEN": "127.0.0.1:8080", "FBX_ACCOUNT_OPEN_MAX": None, "FBX_PRICE": "$$5"}, "network_mode": "service:net"},
                        "net": {"image": NET_IMAGE, "entrypoint": ["sleep", "infinity"], "environment": {}, "user": "65532:65532"},
                        "front": {"network_mode": "service:net", "volumes": [caddy]},
                        "postgres": {"image": postgres, "command": ["sh", "-c", "echo $$POSTGRES_PASSWORD"],
                                     "volumes": [{"type": "volume", "source": "postgres", "target": "/var/lib/postgresql/data"}]},
                        "install": {"image": exchange}}
    shown = {"exchange": {"network_mode": "container:fbx-net-1"}, "net": {"entrypoint": ["sleep", "infinity"], "user": "65532:65532"},
             "front": {"network_mode": "container:fbx-net-1", "user": "65532:65532",
                       "mounts": [{"Type": "bind", "Source": caddy["source"], "Destination": caddy["target"]}, {"Type": "volume", "Name": "a" * 64, "Destination": "/srv/cache"}]},
             "postgres": {"command": ["sh", "-c", "echo $POSTGRES_PASSWORD"], "mounts": [{"Type": "volume", "Name": "postgres", "Destination": "/var/lib/postgresql/data"}]},
             "install": {}}
    h.state["image_cfg"] = {i: {"User": "65532:65532", "Volumes": {"/srv/cache": {}}} for i in ("sha256:f1", "sha256:pulled")}
    h.state["containers"].pop("fbx-kratos-1")
    h.state["containers"]["fbx-net-1"].update(ref=NET_IMAGE, id="sha256:net")
    h.state["images"][NET_IMAGE] = "sha256:net"
    h.state["containers"]["fbx-postgres-1"]["ref"] = postgres
    h.state["containers"]["fbx-install-1"]["ref"] = exchange
    for c, service in (("fbx-exchange-1", "exchange"), ("fbx-net-1", "net"), ("fbx-front-1", "front"), ("fbx-postgres-1", "postgres"), ("fbx-install-1", "install")):
        h.state["containers"][c]["labels"] = {"com.docker.compose.service": service, "com.docker.compose.project.working_dir": f"{opt}/deploy",
                                              "com.docker.compose.project.config_files": files}
        h.state["containers"][c]["inspect"] = shown[service]
    h.state["containers"]["fbx-exchange-1"]["env"] = [*h.state["containers"]["fbx-exchange-1"]["env"], "FBX_ACCOUNT_OPEN_MAX", "FBX_PRICE=$5"]
    h.state["revisions"] = {PAGE_NEW: "3" * 40, base: COMMIT}
    h.state["envfiles"] = f"{opt}/host.env (ignore_errors=no)\n{opt}/page.env (ignore_errors=yes)"
    if plant:
        plant(h)
    h.save()
    return h, opt, base


PAGE_NEW = f"{REGISTRY}/fbx-front@{digest('fbx-front', '3' * 40)}"


def host_page_switch_replaces_the_front_alone(rig):
    problems = []
    rows = (("switch", None, None),
            ("drift", lambda h: h.state["containers"]["fbx-exchange-1"].update(ref=f"{REGISTRY}/fbx-exchange@{digest('fbx-exchange', '4' * 40)}"), "the image"),
            ("net-drift", lambda h: h.state["containers"]["fbx-net-1"]["inspect"].update(entrypoint=["sleep", "60"]), "fbx-net-1 (net): the entrypoint"),
            ("net-setting", lambda h: h.state["model"]["net"]["environment"].update(TZ="UTC"), "fbx-net-1 (net): the setting TZ"),
            ("unit", lambda h: h.state.update(envfiles=""), "does not read"),
            ("up-fails", lambda h: h.state.update(up_fails="before"), "docker compose up of the front failed"),
            ("up-half", lambda h: h.state.update(up_fails="after"), "docker compose up of the front failed"),
            ("user-drift", lambda h: h.state["containers"]["fbx-front-1"]["inspect"].update(user="0:0"), "fbx-front-1 (front): the user"),
            ("orphan", lambda h: h.state["containers"].update({"fbx-old-1": dict(h.state["containers"]["fbx-install-1"], labels={"com.docker.compose.service": "old"})}),
             "is not a service of the files"),
            ("missing", lambda h: h.state["model"].update(kratos={}), "the service kratos, but no container of it"))
    for name, plant, refused in rows:
        h, opt, base = page_host(rig, name, plant)
        rc, out, err = h.run("page", "switch", PAGE_NEW, "3" * 40)
        st = json.loads((h.tmp / "state.json").read_text())
        ups = [l for l in text(h.tmp / "docker.log").splitlines() if " up " in f" {l} "]
        others = {c: (st["containers"][c].get("ref"), st["containers"][c].get("cid")) for c in ("fbx-exchange-1", "fbx-net-1")}
        kept = others == {c: (h.state["containers"][c].get("ref"), h.state["containers"][c].get("cid")) for c in others}
        page, front = text(opt / "page.env"), st["containers"]["fbx-front-1"]["ref"]
        if refused is None and (rc != 0 or out.splitlines()[-2:] != [f"PAGE switched {PAGE_NEW} {'3' * 40}", "DONE"] or front != PAGE_NEW
                                or not kept or len(ups) != 1 or page != f"FBX_PAGE_IMAGE={PAGE_NEW}\nFBX_PAGE_COMMIT={'3' * 40}\n"):
            problems.append(f"switch should write page.env and make only fbx-front-1 again on {PAGE_NEW}: {rc} {out[-200:]} {err[-300:]} {ups} {page!r}")
        if refused and not name.startswith("up-") and (rc == 0 or refused not in err or ups or page or not kept):
            problems.append(f"{name}: switch should refuse before any change, saying {refused!r}: {rc} {err[-300:]} {ups} {page!r}")
        if name.startswith("up-") and (rc == 0 or refused not in err or page or front != base or not kept):
            problems.append(f"{name}: a failed Compose up should leave page.env as it was (none) and the old front serving: {rc} {err[-300:]} {page!r} {front}")
    for name, fails in (("kept", "before"), ("replaced", None)):
        older = f"{REGISTRY}/fbx-front@{digest('fbx-front', '2' * 40)}"
        before = f"FBX_PAGE_IMAGE={older}\nFBX_PAGE_COMMIT={'2' * 40}\n"
        h, opt, base = page_host(rig, f"had-{name}", lambda h: h.state.update(up_fails=fails) if fails else None)
        (opt / "page.env").write_text(before)
        inode = (opt / "page.env").stat().st_ino
        rc, out, err = h.run("page", "switch", PAGE_NEW, "3" * 40)
        left = sorted(x.name for x in opt.glob("page.env.*"))
        page = text(opt / "page.env")
        if fails and (rc == 0 or page != before or left):
            problems.append(f"a failed Compose up over an earlier page release should leave page.env byte for byte as it was and no temporary file: {rc} {page!r} {left} {err[-200:]}")
        if not fails and (rc != 0 or page != f"FBX_PAGE_IMAGE={PAGE_NEW}\nFBX_PAGE_COMMIT={'3' * 40}\n" or (opt / "page.env").stat().st_ino == inode or left):
            problems.append(f"switch should rename a new page.env into place, not write over the old one, and leave no temporary file: {rc} {page!r} {left} {err[-200:]}")
    h, opt, base = page_host(rig, "half-way", lambda h: h.state["containers"]["fbx-front-1"].update(ref=PAGE_NEW, id="sha256:pulled"))
    h.state["images"][PAGE_NEW] = "sha256:pulled"
    h.save()
    rc, out, err = h.run("page", "switch", "base")
    st = json.loads((h.tmp / "state.json").read_text())
    if rc != 0 or st["containers"]["fbx-front-1"]["ref"] != base or (opt / "page.env").exists():
        problems.append(f"switch base should reconcile a front left on the new image with page.env already put back: {rc} {err[-300:]} {st['containers']['fbx-front-1']['ref']}")
    check("G.8", "the_host_switch_makes_only_the_front_again_refuses_any_drift_and_puts_page_env_back_when_compose_fails", problems)


def roll_holds_its_own_lock_at_every_step_that_changes_the_host(rig):
    problems = []
    held = []
    for step in ("U1", "U2", "U3", "W1", "U4", "U6", "C2", "W8", "U7", "U8", "U9", "U10"):
        rc, out, err = rig.go(step=step)
        if rc != 0:
            problems.append(f"{step} exited {rc}: {(out + err)[-200:]}")
            break
        if "take rollout-r" in rig.hostscript_args("lock"):
            held.append(step)
        if [a for a in rig.hostscript_args("lock") if a != "take rollout-r"]:
            problems.append(f"{step} used the host lock under another name or dropped it: {rig.hostscript_args('lock')}")
    if held != ["U1", "U3", "U4", "U6", "W8", "U9"]:
        problems.append(f"the rollout should hold the lock rollout-r at U1 and at each later step that changes the host (U3, U4, U6, W8, U9), not {held}")
    check("G.13", "a_rollout_holds_the_host_lock_under_its_own_id_at_every_step_that_changes_the_host", problems)


def w8_without_an_input_holds_the_lock_until_it_passes(rig):
    problems = []
    rc, out, err = rig.run("bare", "W8", COMMIT)
    log = rig.log().splitlines()
    locks = [l for l in log if l.startswith("hostscript lock ")]
    play = next((i for i, l in enumerate(log) if l.startswith("pilot-play.sh ")), None)
    if rc != 0 or locks != ["hostscript lock take rollout-bare", "hostscript lock drop rollout-bare"] or play is None \
            or not log.index(locks[0]) < play < log.index(locks[1]):
        problems.append(f"W8 without an input should take the lock rollout-bare before the play and drop it after it passes: {rc} {locks} {err[-200:]}")
    (rig.fake / "fail-play").touch()
    rc, out, err = rig.run("bare-fails", "W8", COMMIT)
    (rig.fake / "fail-play").unlink()
    locks = [l for l in rig.log().splitlines() if l.startswith("hostscript lock ")]
    if rc == 0 or locks != ["hostscript lock take rollout-bare-fails"]:
        problems.append(f"a failed W8 without an input should keep its lock, so no page release runs on a host it left half changed: {rc} {locks}")
    check("B.18", "w8_without_an_input_holds_the_host_lock_from_before_the_play_until_it_passes", problems)


def host_lock_is_shared_by_rollouts_and_page_releases(rig):
    problems = []
    h = HostRig(rig.tmp / "lock")
    steps = (("take", "rollout-a", 0, "LOCK taken rollout-a"), ("take", "rollout-b", 1, "held by rollout-a"), ("take", "page-release-1", 1, "held by rollout-a"),
             ("take", "rollout-a", 0, "LOCK held rollout-a"), ("drop", "rollout-b", 1, "not rollout-b"), ("drop", "page-release-1", 1, "not page-release-1"),
             ("drop", "rollout-a", 0, "LOCK dropped rollout-a"), ("take", "page-release-1", 0, "LOCK taken page-release-1"),
             ("take", "page-release-2", 1, "held by page-release-1"), ("take", "rollout-a", 1, "held by page-release-1"),
             ("drop", "page-release-1", 0, "LOCK dropped page-release-1"))
    for mode, owner, want, says in steps:
        rc, out, err = h.run("lock", mode, owner)
        if (rc != 0) != bool(want) or says not in out + err or (rc == 0) != out.rstrip().endswith("DONE"):
            problems.append(f"lock.sh {mode} {owner} should exit {'non-zero' if want else 0} saying {says!r}: {rc} {(out + err)[-200:]}")
    check("G.12", "one_host_lock_serves_rollouts_and_page_releases_and_refuses_a_second_holder", problems)


def run_one(test):
    with tempfile.TemporaryDirectory() as tmp:
        try:
            test((RollRig if test.__name__.startswith(("roll_", "routes_")) else Rig)(Path(tmp)))
        except Exception as e:
            check(test.__name__, test.__name__, [f"the check itself broke: {e!r}"])


def order(result):
    m = re.fullmatch(r"([A-Z])\.(\d+)", result[0])
    return (m.group(1), int(m.group(2))) if m else ("~", 0)


def backup_metrics_project_disk_exhaustion(rig):
    problems = []
    d = rig.tmp / "metrics"
    d.mkdir()
    shutil.copy(AWS / "database-backup-metrics.sh", d / "database-backup-metrics.sh")
    shutil.copy(ROOT / "deploy" / "database-backup.sh", d / "database-backup.sh")
    bin = d / "bin"
    bin.mkdir()
    (bin / "sleep").write_text("#!/bin/sh\nexit 0\n")
    (bin / "sleep").chmod(0o755)
    (bin / "date").write_text('#!/bin/sh\nn="$(cat "$FAKE/date-count" 2>/dev/null || echo 0)"\necho $((n + 1))\necho $((n + 1)) > "$FAKE/date-count"\n')
    (bin / "date").chmod(0o755)
    docker = bin / "docker"
    docker.write_text(r"""#!/bin/sh
printf 'docker %s\n' "$*" >> "$FAKE/log"
case "$*" in
  *"command -v pgbackrest"*) exit 0 ;;
  *"pgbackrest check"*) exit "$(cat "$FAKE/check-rc")" ;;
  *"pgbackrest info"*) if [ "$(cat "$FAKE/info-rc")" = 0 ]; then printf '[{"backup":[{"type":"full","timestamp":{"stop":%s}}]}]\n' "$(($(date +%s) - 100))"; else exit 1; fi ;;
  *"df -Pk /var/lib/postgresql/data"*) printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\noverlay 1000000 1 %s 1%% /var/lib/postgresql/data\n' "$(cat "$FAKE/free")" ;;
  *"du -sk /var/lib/postgresql/data/pg_wal"*)
    n="$(cat "$FAKE/du-count" 2>/dev/null || echo 0)"
    echo $((n + 1)) > "$FAKE/du-count"
    sed -n "$((n + 1))p" "$FAKE/wal-kb" | awk '{ printf "%s\t/var/lib/postgresql/data/pg_wal\n", $1 }'
    if [ -e "$FAKE/du-vanished" ] && [ "$n" = 0 ]; then exit 1; fi ;;
  *"psql "*) exit 3 ;;
  *"put-metric-data"*)
    after=0
    data=0
    for a in "$@"; do
      if [ "$after" = 1 ]; then
        case "$a" in
          --*) after=2 ;;
          *)
            names="$(printf '%s\n' "$a" | grep -o 'MetricName=' | wc -l)"
            twice="$(printf '%s\n' "$a" | tr ',' '\n' | sed 's/=.*//' | sort | uniq -d | head -n 1)"
            if [ "$names" != 1 ] || [ -n "$twice" ]; then
              printf 'Error parsing parameter --metric-data: Second instance of key "%s" encountered for input:\n%s\n' "${twice:-MetricName}" "$a" >&2
              exit 252
            fi
            data=$((data + 1))
            printf 'datum %s\n' "$a" >> "$FAKE/log" ;;
        esac
      fi
      [ "$a" = --metric-data ] && after=1
    done
    [ "$data" -gt 0 ] || { echo "argument --metric-data: expected at least one argument" >&2; exit 252; } ;;
  *) exit 2 ;;
esac
""")
    docker.chmod(0o755)
    env = {**os.environ, "PATH": f"{bin}:{os.environ['PATH']}", "FAKE": str(d), "FBX_WAL_SAMPLE_SECONDS": "60"}
    all_three = ["FullAgeSeconds", "WalAgeSeconds", "WalExhaustionHours"]
    cases = (("an archive failure with WAL growing 16 MiB a minute", 1, 1, "8388608", ("0", "16384"), 8.53, ["WalExhaustionHours"]),
             ("archiving healthy with no WAL growth", 0, 0, "8388608", ("16384", "16384"), 100000.0, all_three),
             ("a checkpoint that shrank the WAL", 1, 0, "8388608", ("32768", "16384"), 100000.0, ["FullAgeSeconds", "WalExhaustionHours"]),
             ("archiving healthy with no full backup known", 0, 1, "8388608", ("16384", "16384"), 100000.0, ["WalAgeSeconds", "WalExhaustionHours"]))
    for label, check_rc, info_rc, free_kb, sizes, hours, names in cases:
        (d / "check-rc").write_text(f"{check_rc}\n")
        (d / "info-rc").write_text(f"{info_rc}\n")
        (d / "free").write_text(free_kb + "\n")
        (d / "wal-kb").write_text("\n".join(sizes) + "\n")
        (d / "log").write_text("")
        (d / "du-count").unlink(missing_ok=True)
        (d / "date-count").unlink(missing_ok=True)
        r = subprocess.run(["bash", str(d / "database-backup-metrics.sh")], env=env, capture_output=True, text=True)
        log = text(d / "log")
        found = re.search(r"MetricName=WalExhaustionHours,Value=([0-9.]+)", log)
        if found is None or abs(float(found.group(1)) - hours) > 0.05:
            problems.append(f"{label}: WalExhaustionHours should be {hours} from {free_kb} KB free and the WAL samples {sizes}: "
                            f"{r.returncode} {log[-300:]} {(r.stdout + r.stderr)[-300:]}")
        if r.returncode != check_rc:
            problems.append(f"{label}: the metrics should publish and then exit {check_rc}, the check's status: {r.returncode} {(r.stdout + r.stderr)[-300:]}")
        if "WalExhaustionHours" not in r.stdout:
            problems.append(f"{label}: the metrics should print WalExhaustionHours: {r.stdout[-200:]}")
        if log.count("du -sk /var/lib/postgresql/data/pg_wal") != 2:
            problems.append(f"{label}: the rate should come from two samples of pg_wal, not one: {log[-300:]}")
        if "psql " in log:
            problems.append(f"{label}: the rate must not come from Postgres cumulative counters: {log[-300:]}")
        if (check_rc == 0) != ("MetricName=WalAgeSeconds" in log):
            problems.append(f"{label}: WalAgeSeconds is published only when the check passed: {log[-300:]}")
        sent = sorted(m.group(1) for m in re.finditer(r"^datum MetricName=([A-Za-z]+),", log, re.M))
        if sent != names:
            problems.append(f"{label}: the AWS CLI should get the metrics {names}, each as its own --metric-data argument, not {sent}: "
                            f"{r.returncode} {log[-300:]} {(r.stdout + r.stderr)[-300:]}")
    (d / "check-rc").write_text("1\n")
    (d / "info-rc").write_text("1\n")
    (d / "free").write_text("8388608\n")
    (d / "wal-kb").write_text("0\n16384\n")
    (d / "log").write_text("")
    (d / "du-count").unlink(missing_ok=True)
    (d / "date-count").unlink(missing_ok=True)
    (d / "du-vanished").touch()
    r = subprocess.run(["bash", str(d / "database-backup-metrics.sh")], env=env, capture_output=True, text=True)
    (d / "du-vanished").unlink(missing_ok=True)
    log = text(d / "log")
    found = re.search(r"MetricName=WalExhaustionHours,Value=([0-9.]+)", log)
    if found is None or abs(float(found.group(1)) - 8.53) > 0.05 or r.returncode != 1:
        problems.append(f"a WAL segment that vanishes during the first sample (du exits 1 after printing its total) must not stop the metric: "
                        f"{r.returncode} {log[-300:]} {(r.stdout + r.stderr)[-300:]}")
    (d / "check-rc").write_text("0\n")
    (d / "info-rc").write_text("0\n")
    (d / "free").write_text("8388608\n")
    (d / "wal-kb").write_text("0\n16384\n")
    (d / "log").write_text("")
    (d / "du-count").unlink(missing_ok=True)
    (d / "date-count").unlink(missing_ok=True)
    zero = subprocess.run(["bash", str(d / "database-backup-metrics.sh")], env={**env, "FBX_WAL_SAMPLE_SECONDS": "0"}, capture_output=True, text=True)
    if zero.returncode == 0 or "FBX_WAL_SAMPLE_SECONDS" not in zero.stdout + zero.stderr:
        problems.append(f"a zero sample window should be refused before sampling, not used: {zero.returncode} {(zero.stdout + zero.stderr)[-300:]}")
    check("R.41", "the_backup_metrics_publish_the_projected_disk_exhaustion_from_two_recent_wal_samples_even_when_the_archive_check_fails", problems)


def main():
    os.environ.update({"GIT_CONFIG_COUNT": "2", "GIT_CONFIG_KEY_0": "gc.auto", "GIT_CONFIG_VALUE_0": "0",
                       "GIT_CONFIG_KEY_1": "maintenance.auto", "GIT_CONFIG_VALUE_1": "false"})
    for tool in ("bash", "awk", "flock", "sed", "paste", "python3", "sha256sum", "timeout", "ionice", "nice"):
        if shutil.which(tool) is None:
            sys.exit(f"FAIL: {tool} is required")
    serial = (steps_record_begin_and_end, w8_records_the_host_first, rollback_follows_the_record, locked_versions_stop_r4,
              r4_keeps_a_bucket_from_before, r3_restores_only_its_own, failures_fail, w6_key_journal, rule_set_restore,
              r4_needs_this_stacks_state, w8_pins_the_host_key_before_its_first_ssh, w8_waits_for_the_front_within_a_bound,
              w8_needs_the_exchange_behind_the_front, w8_gives_both_routes_one_bound,
              w8_holds_past_the_records_outage_window, w8_keeps_the_first_host_record, w8_without_an_input_reads_the_journal_rules_when_the_host_holds_a_database,
              rollout_needs_ci_evidence, w8_without_an_input_holds_the_lock_until_it_passes,
              the_smoke_claims_the_faucet_trades_reads_fills_cancels_and_cleans_both)
    parallel = (roll_runs_every_step_and_resumes, roll_never_rolls_back, roll_preconditions, roll_registry_failures_stop_u1, roll_a_busy_box_stops_no_rollout, roll_asks_terraform_once,
                roll_before_record, roll_backup, roll_w1_retry, roll_prepull_gap_warm, roll_pinned_net_is_prepulled_and_its_first_recreation_allows_an_exchange_restart,
                roll_w8_and_compare, roll_routes, routes_script,
                roll_smoke_and_feedback, roll_follow_up, roll_w1_retry_waits_for_the_box_to_calm, roll_all_waits_for_the_follow_up, roll_follow_up_without_a_new_snapshot, roll_late_reading, host_facts_use_the_last_arming,
                roll_close_and_release_pr, roll_host_scripts_are_files, roll_pins_commit_and_input,
                roll_u10_tidies_the_host_after_the_smoke_and_never_fails_for_it, roll_backup_fresh_at_c2, roll_waits_are_bounded, roll_close_recounts_and_reruns, roll_release_recorded_by_github_deployments,
                roll_u1_takes_a_commit_on_main_in_automatic_mode, roll_runs_compares_the_host_with_a_release_and_writes_nothing, roll_page_state_reads_the_host_page_and_writes_nothing, roll_outage_measured, roll_probe,
                roll_host_script_arguments, host_scripts_fail_hard, host_facts_read_the_host, host_snapshots_print_every_snapshot_line, host_backup_takes_its_start_from_the_last_backup,
                host_watcher_is_bounded_and_stoppable, host_watcher_sees_an_exchange_restart_with_the_unit_active, host_chain_refuses_a_wide_window, host_record_on_a_fresh_host, host_record_with_the_walk_far_behind, host_record_follows_a_changed_order,
                host_watcher_times_the_new_exchange, roll_u7_rerun_keeps_the_first_after_record, roll_w8_recovered_by_hand_is_closed, roll_w8_failure_before_or_after_the_restart_is_closed, roll_snapshot_failed_and_recovered_is_a_breach,
                roll_superseded_closes_a_recovered_w8, roll_p18_input,
                pilot_release_pointer, deploy_records_checkout_has_history, input_tasks_follow_the_diff, roll_u1_refuses_tasks_the_diff_contradicts,
                input_task_exceptions, roll_u1_takes_task_exceptions_and_refuses_unread_play_structure, roll_task_exceptions_reach_the_log_and_the_record,
                roll_u7_checks_the_backup_runs_where_the_play_places_it,
                roll_p14_probe_a_four_image_release_before_the_fifth, roll_p14_path_from_a_four_image_host,
                host_facts_reports_the_postgres_image_whatever_its_registry,
                roll_open_sign_up_is_a_rollout_input, roll_open_sign_up_is_refused_before_anything_changes,
                roll_testers_own_acts_are_reported, the_smoke_names_the_part_a_full_day_kept_it_from,
                roll_a_smoke_with_a_part_left_out_is_counted_until_one_runs_whole,
                roll_book_and_account_limits_are_rollout_inputs, roll_compressed_snapshots_are_a_rollout_input,
                roll_compressed_snapshots_need_readers_in_the_running_release,
                roll_pruned_snapshots_are_a_rollout_input, roll_pruned_snapshots_need_the_switch_readers_everywhere,
                roll_host_journal_rules_are_read_and_anything_unknown_stops, roll_a_pilot_rules_host_needs_the_marker_everywhere_and_both_full_replays,
                roll_a_pilot_rules_host_goes_on_only_when_both_full_replays_say_ok, host_full_replay_copies_replays_and_drops_and_never_writes_the_live_journal,
                host_facts_class_each_generation_by_its_first_record_as_the_checker_does,
                roll_knows_five_images_and_the_backup_settings, host_settings_name_the_backup_files_and_the_unit,
                backup_metrics_project_disk_exhaustion,
                signup_open_probe_script, smoke_open_mode_skips_the_invite, signup_closed_probe_script,
                a_commit_in_a_temp_clone_starts_no_background_git_clean_up,
                page_release_ships_a_page_only_change, page_release_refuses_a_rust_change, page_release_ignores_paths_that_cannot_change_the_host, page_release_needs_green_page_jobs,
                page_release_rolls_back_a_page_that_differs, page_release_needs_every_tool, roll_keeps_a_newer_page_release,
                host_facts_report_a_page_release, host_page_switch_replaces_the_front_alone,
                page_release_needs_the_job_inputs_of_the_target, page_release_waits_for_the_host_lock, host_lock_is_shared_by_rollouts_and_page_releases,
                roll_holds_its_own_lock_at_every_step_that_changes_the_host, roll_input_names_the_page_env_task_exactly_when_the_host_has_a_page_release,
                roll_u1_refusal_takes_no_lock, page_release_keeps_the_lock_when_its_rollback_does_not_prove, page_release_interrupted,
                a_stop_before_the_play_releases_the_rollouts_own_lock, a_stop_before_the_play_never_releases_another_rollouts_lock,
                a_stop_at_or_after_the_play_keeps_the_lock, a_failed_automatic_smoke_closes_the_rollout_and_drops_its_lock,
                close_drops_the_lock_of_a_rollout_whose_play_passed_and_refuses_one_whose_play_did_not,
                a_u1_stop_on_a_host_unlike_its_records_is_a_halt_not_a_decline,
                a_kill_during_the_decline_leaves_an_id_that_cannot_resume, a_stale_c2_in_a_declined_all_says_to_start_a_new_rollout_id)
    for test in serial:
        run_one(test)
    from concurrent.futures import ThreadPoolExecutor
    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(run_one, parallel))
    failed = 0
    for number, name, problems in sorted(results, key=order):
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    sys.exit(1 if failed or len(results) != len(serial) + len(parallel) else 0)


if __name__ == "__main__":
    main()
