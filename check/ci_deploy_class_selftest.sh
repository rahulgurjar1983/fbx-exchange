#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit

for t in git python3 tar; do
  command -v "$t" >/dev/null || { echo "$t is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
script="$here/ci_deploy_class.sh"
[ -f "$script" ] || { echo "FAIL: $script is missing" >&2; exit 1; }
root="$(cd "$here/.." && pwd -P)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fails=0
cases=0

g() { git -C "$repo" -c user.name=selftest -c user.email=selftest@invalid -c commit.gpgsign=false "$@"; }

repo="$work/repo"
mkdir -p "$repo"
git -C "$root" archive HEAD | tar -x -C "$repo"
cp "$script" "$repo/check/ci_deploy_class.sh"
chmod +x "$repo/check/ci_deploy_class.sh"
cp "$root/deploy/aws/rollout/auto_input.py" "$repo/deploy/aws/rollout/auto_input.py"
g init -q -b main
g add -A
g commit -q -m base
base="$(g rev-parse HEAD)"

sed -i "s/^Description=.*/Description=The fbx pilot's Compose stack, renamed/" "$repo/deploy/aws/fbx-pilot.service"
g add -A
g commit -q -m reviewed
reviewed="$(g rev-parse HEAD)"
summary="$work/summary-reviewed"
: > "$summary"
set +e
out="$(GITHUB_STEP_SUMMARY="$summary" "$repo/check/ci_deploy_class.sh" "$base" "$reviewed" 2>&1)"
status=$?
set -e
cases=$((cases + 1))
if [ "$status" != 0 ] || ! grep -qx 'AUTO stack' "$summary" || ! grep -q '^NOTE stack-unit: ' "$summary"; then
  echo "FAIL: a range with only a reviewed stop should exit 0 with AUTO and NOTE lines in the step summary: exit $status out=$out summary=$(cat "$summary")" >&2
  fails=$((fails + 1))
fi

g checkout -q -B sign-up "$base"
python3 -I - "$repo/deploy/aws/pilot-settings.json" <<'PY'
import json
import sys
from pathlib import Path

path = Path(sys.argv[1])
settings = json.loads(path.read_text())
settings["sign_up"] = "invited" if settings["sign_up"] == "open" else "open"
path.write_text(json.dumps(settings) + "\n")
PY
g add -A
g commit -q -m sign-up
signup="$(g rev-parse HEAD)"
summary="$work/summary-sign-up"
: > "$summary"
set +e
out="$(GITHUB_STEP_SUMMARY="$summary" "$repo/check/ci_deploy_class.sh" "$base" "$signup" 2>&1)"
status=$?
set -e
cases=$((cases + 1))
if [ "$status" != 0 ] || [ "$(cat "$summary")" != "$out" ] || ! grep -qx 'AUTO stack' "$summary" || [ "$(grep -c '^NOTE sign-up: ' "$summary")" != 1 ]; then
  echo "FAIL: a sign-up setting change should exit 0 with AUTO stack and one sign-up NOTE: exit $status out=$out summary=$(cat "$summary")" >&2
  fails=$((fails + 1))
fi

g checkout -q -B blocking "$base"
sed -i 's/pub const RECORD_FORMAT: u64 = 1;/pub const RECORD_FORMAT: u64 = 2;/' "$repo/crates/fbx-journal/src/record.rs"
g add -A
g commit -q -m blocking
blocking="$(g rev-parse HEAD)"
summary="$work/summary-blocking"
: > "$summary"
set +e
out="$(GITHUB_STEP_SUMMARY="$summary" "$repo/check/ci_deploy_class.sh" "$base" "$blocking" 2>&1)"
status=$?
set -e
cases=$((cases + 1))
if [ "$status" = 0 ] || ! printf '%s' "$out" | grep -q '^PLAN record-format' || ! printf '%s' "$out" | grep -q '^record-format: ' || [ -s "$summary" ]; then
  echo "FAIL: a range with a blocking stop should exit non-zero and print the PLAN and why lines, with no step summary: exit $status out=$out summary=$(cat "$summary")" >&2
  fails=$((fails + 1))
fi

g checkout -q -B added "$base"
n=3
while grep -rqE "RULE_VERSION_$n\\b" "$repo/crates"; do n=$((n + 1)); done
sed -i "s/^pub const RULE_VERSION_2: u32 = 2;\$/&\npub const RULE_VERSION_$n: u32 = $n;/" "$repo/crates/fbx-journal/src/record.rs"
g add -A
g commit -q -m added
added="$(g rev-parse HEAD)"
summary="$work/summary-added"
: > "$summary"
set +e
out="$(GITHUB_STEP_SUMMARY="$summary" "$repo/check/ci_deploy_class.sh" "$base" "$added" 2>&1)"
status=$?
set -e
cases=$((cases + 1))
if [ "$status" != 0 ] || ! grep -qx 'AUTO stack' "$summary" || [ "$(grep -c "^NOTE record-format-added: .*RULE_VERSION_$n\\b" "$summary")" != 1 ]; then
  echo "FAIL: an added rule version line should exit 0 with AUTO stack and one record-format-added NOTE in the step summary: exit $status out=$out summary=$(cat "$summary")" >&2
  fails=$((fails + 1))
fi

g checkout -q -B approved "$base"
python3 -I - "$repo" <<'PY'
import datetime
import hashlib
import json
import sys
from pathlib import Path

repo = Path(sys.argv[1])
settings = repo / "deploy/aws/pilot-settings.json"
settings.write_text(json.dumps({**json.loads(settings.read_text()), "format3_switch": True}) + "\n")
part = {"kind": "setting", "key": "format3_switch", "was": False, "now": True}
body = json.dumps({"stop": "format-switch", "evidence": [part]}, sort_keys=True, separators=(",", ":"))
entry = {"stop": "format-switch", "evidence_sha256": hashlib.sha256(body.encode()).hexdigest(), "date": datetime.date.today().isoformat(),
         "reason": "the owner approved the switch", "rehearsal": "selftest run"}
(repo / "deploy/aws/rollout/approved-stops.json").write_text(json.dumps([entry], indent=2) + "\n")
PY
g add -A
g commit -q -m approved
approved="$(g rev-parse HEAD)"
summary="$work/summary-approved"
: > "$summary"
set +e
out="$(GITHUB_STEP_SUMMARY="$summary" "$repo/check/ci_deploy_class.sh" "$base" "$approved" 2>&1)"
status=$?
set -e
cases=$((cases + 1))
if [ "$status" != 0 ] || ! grep -qx 'AUTO stack' "$summary" || [ "$(grep -c '^NOTE approved-stop format-switch: the owner approved the switch (approved ' "$summary")" != 1 ]; then
  echo "FAIL: an approved format switch should exit 0 with AUTO stack and one approved-stop NOTE in the step summary: exit $status out=$out summary=$(cat "$summary")" >&2
  fails=$((fails + 1))
fi

if [ "$fails" != 0 ]; then
  echo "$fails of $cases cases failed" >&2
  exit 1
fi
echo "PASS: ci_deploy_class.sh reports one NOTE for a sign-up setting change, reports AUTO and NOTE for reviewed stops, and fails with PLAN and why lines for blocking stops ($cases cases)"
