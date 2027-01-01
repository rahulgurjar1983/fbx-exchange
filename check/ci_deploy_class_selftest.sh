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
cp "$root/deploy/aws/rollout/approvals.py" "$repo/deploy/aws/rollout/approvals.py"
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

g checkout -q -B money "$base"
sed -i 's#BTC/bitcoin-testnet4#BTC/bitcoin#' "$repo/deploy/aws/launch-terms.sh"
g commit -q -am money
money="$(g rev-parse HEAD)"

make_approved() {
g checkout -q -B "$1" "$2"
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
}
make_approved approved "$base"
approved="$(g rev-parse HEAD)"
make_approved approved-money "$money"
approved_money="$(g rev-parse HEAD)"
mkdir -p "$work/bin"
cat > "$work/bin/gh" <<'PY'
#!/usr/bin/env python3
import fnmatch, json, os, subprocess, sys
args = sys.argv[1:]
def die(message):
    print(message, file=sys.stderr)
    sys.exit(1)
if len(args) < 2 or args[0] != "api" or not args[1].startswith("repos/{owner}/{repo}/"):
    die("gh: this stand-in takes api repos/{owner}/{repo}/... only")
rest = args[2:]
if rest not in ([], ["--paginate", "--jq", ".[] | tojson"]):
    die("gh: unknown flag " + " ".join(rest))
answers = json.load(open(os.environ["FAKE_GH"]))
head = subprocess.run(["git", "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()
for pattern, answer in answers.items():
    if fnmatch.fnmatch(args[1], pattern):
        break
else:
    die("gh: Not Found (HTTP 404)")
body = json.loads(json.dumps(answer["body"]).replace("@HEAD", head))
if rest:
    for item in body:
        print(json.dumps(item))
else:
    print(json.dumps(body))
PY
chmod +x "$work/bin/gh"
fake_gh() {
  python3 -I - "$work/fake-gh.json" "$1" <<'PY'
import json
import sys

reviews = [{"user": {"login": "rahulgurjar1983"}, "state": "APPROVED", "commit_id": "@HEAD", "submitted_at": "2027-01-01T00:00:00Z"}] if sys.argv[2] == "owner" else []
pull = {"user": {"login": "builder-bot"}, "head": {"sha": "@HEAD"}, "merged_at": None, "base": {"ref": "main"}}
world = {"repos/{owner}/{repo}/pulls/7": {"body": pull}, "repos/{owner}/{repo}/pulls/7/reviews": {"body": reviews}}
open(sys.argv[1], "w").write(json.dumps(world))
PY
}
fake_gh none
summary="$work/summary-unreviewed"
: > "$summary"
set +e
out="$(PATH="$work/bin:$PATH" FAKE_GH="$work/fake-gh.json" FBX_APPROVAL_PR=7 GITHUB_STEP_SUMMARY="$summary" "$repo/check/ci_deploy_class.sh" "$money" "$approved_money" 2>&1)"
status=$?
set -e
cases=$((cases + 1))
if [ "$status" = 0 ] || ! printf '%s' "$out" | grep -q '^PLAN format-switch,approval-not-reviewed' || [ -s "$summary" ]; then
  echo "FAIL: an approved format switch with no owner review should exit non-zero with PLAN format-switch,approval-not-reviewed: exit $status out=$out summary=$(cat "$summary")" >&2
  fails=$((fails + 1))
fi

fake_gh owner
summary="$work/summary-approved"
: > "$summary"
set +e
out="$(PATH="$work/bin:$PATH" FAKE_GH="$work/fake-gh.json" FBX_APPROVAL_PR=7 GITHUB_STEP_SUMMARY="$summary" "$repo/check/ci_deploy_class.sh" "$money" "$approved_money" 2>&1)"
status=$?
set -e
cases=$((cases + 1))
if [ "$status" != 0 ] || ! grep -qx 'AUTO stack' "$summary" || [ "$(grep -c '^NOTE approved-stop format-switch: the owner approved the switch (approved [0-9-]*)$' "$summary")" != 1 ]; then
  echo "FAIL: an approved format switch should exit 0 with AUTO stack and one approved-stop NOTE in the step summary: exit $status out=$out summary=$(cat "$summary")" >&2
  fails=$((fails + 1))
fi

fake_gh none
summary="$work/summary-pilot-stage"
: > "$summary"
set +e
out="$(PATH="$work/bin:$PATH" FAKE_GH="$work/fake-gh.json" FBX_APPROVAL_PR=7 GITHUB_STEP_SUMMARY="$summary" "$repo/check/ci_deploy_class.sh" "$base" "$approved" 2>&1)"
status=$?
set -e
cases=$((cases + 1))
if [ "$status" != 0 ] || ! grep -qx 'AUTO stack' "$summary" || [ "$(grep -c '^NOTE approved-stop format-switch: the owner approved the switch (approved [0-9-]*) (pilot stage: no owner review)$' "$summary")" != 1 ]; then
  echo "FAIL: at pilot stage an approved format switch with no owner review should exit 0 with AUTO stack and a pilot stage NOTE: exit $status out=$out summary=$(cat "$summary")" >&2
  fails=$((fails + 1))
fi

if [ "$fails" != 0 ]; then
  echo "$fails of $cases cases failed" >&2
  exit 1
fi
echo "PASS: ci_deploy_class.sh reports one NOTE for a sign-up setting change, reports AUTO and NOTE for reviewed stops, and fails with PLAN and why lines for blocking stops ($cases cases)"
