import json
import re
import os
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
AWS = ROOT / "deploy" / "aws"
SCRIPT = AWS / "pilot-rollout.sh"
COMMIT = "0123456789abcdef0123456789abcdef01234567"
WRITES = ("batch-delete-image", "delete-access-key", "update-access-key", "change-resource-record-sets", "delete-object",
          "set-active-receipt-rule-set")
FAKE_AWS = r"""#!/usr/bin/env bash
printf 'aws profile=%s %s\n' "${AWS_PROFILE:-}" "$*" >> "$FAKE/log"
denied() { echo "An error occurred ($1) when calling the $2 operation: $3" >&2; exit 254; }
op="$(cut -d' ' -f2 <<<"$*")"
if [ -e "$FAKE/fail-$op" ]; then denied AccessDenied "$op" "Access Denied"; fi
arg() { sed -nE "s/.*--$1 ([^ ]+).*/\1/p" <<<"$*"; }
case "$*" in
  "ec2 describe-instances --region us-east-1 --filters Name=tag:Name,Values=fbx-pilot-exchange Name=instance-state-name,Values=running --query Reservations[].Instances[].InstanceId --output text") echo i-0123456789abcdef0 ;;
  "sts get-caller-identity --query Account --output text") if [ "${AWS_PROFILE:-}" = default ]; then echo 361248982964; else cat "$FAKE/account"; fi ;;
  "ecr "*) repo="$(arg repository-name "$*")"
    held=no; if [ -e "$FAKE/images" ] && [ ! -e "$FAKE/gone-$repo" ]; then held=yes; fi
    case "$*" in
      "ecr describe-images "*"--query"*) if [ "$held" = yes ]; then echo "sha256:$(printf '%s' "$repo$(arg image-ids "$*")" | sha256sum | cut -c1-64)"; else echo None; fi ;;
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
printf '%s %s phase=%s domain=%s\n' "$(basename "$0")" "$*" "${FBX_PILOT_PHASE:-}" "${FBX_PILOT_DOMAIN:-}" >> "$FAKE/log"
case "$(basename "$0") $*" in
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
    if [ -e "$FAKE/push-fail-$n" ]; then cat "$FAKE/push-fail-$n" >&2; exit 1; fi ;;
  "pilot-play.sh "*) touch "$FAKE/upgraded"; cat "$FAKE/play-output" 2>/dev/null || true; [ ! -e "$FAKE/fail-play" ] || exit 1 ;;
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
    print("https://github.com/example/example/pull/777")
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


def full_jobs():
    import tomllib
    return ["changes", "docs", "ci-gate", *tomllib.loads((ROOT / "check" / "ci_classes.toml").read_text())["classes"]["full"]]


def evidence(green=True, sha=COMMIT):
    runs = [{"id": 7, "event": "schedule", "head_branch": "main", "head_sha": sha, "path": ".github/workflows/ci.yml",
             "status": "completed", "conclusion": "success", "created_at": "2026-12-03T23:17:00Z"}] if green else []
    return {f"{GH_REPO}/compare/{sha}...main": {"status": "identical", "files": []},
            GH_RUNS: {"total_count": len(runs), "workflow_runs": runs},
            f"{GH_REPO}/actions/runs/7/jobs?per_page=100": {"jobs": [{"name": n, "conclusion": "success"} for n in full_jobs()]},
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
if [ "$*" = +%s ] && [ -e "$FAKE/clock" ]; then n="$(cat "$FAKE/clock")"; echo $(( n + 1 )) > "$FAKE/clock"; echo "$n"; exit 0; fi
PATH="${PATH#*:}" exec date "$@"
""",
    "curl": r"""#!/usr/bin/env bash
printf 'curl %s\n' "$*" >> "$FAKE/log"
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
if [[ "$*" == *"bash -s -- "* ]]; then
  cat > /dev/null
  phase=before; [ -e "$FAKE/upgraded" ] && phase=after
  all="$*"; name="${all#*bash -s -- }"; name="${name%% *}"
  [ ! -e "$FAKE/ssh-fail-$name" ] || { echo "ssh: connect to host failed" >&2; exit 255; }
  n=$(( $(cat "$FAKE/calls-$name" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$FAKE/calls-$name"
  f="$FAKE/host/$phase/$name.txt"; [ ! -f "$FAKE/host/$phase/$name.$n.txt" ] || f="$FAKE/host/$phase/$name.$n.txt"
  [ -f "$f" ] || { echo "fake host: no $f" >&2; exit 3; }
  cat "$f"
  exit "$(cat "$FAKE/host/rc-$name" 2>/dev/null || echo 0)"
fi
case "$*" in
  *"sudo -n tee"*) cat > /dev/null ;;
  *"nohup setsid"*) [ ! -e "$FAKE/fail-watch-start" ] || exit 1 ;;
  *pilot-feedback.sh*) touch "$FAKE/feedback-run"; cat "$FAKE/host/feedback.txt" 2>/dev/null || echo "no new feedback" ;;
  *"sh -s") cat > /dev/null; for f in phase state volume; do if [ -e "$FAKE/host-$f" ]; then echo "$f=true"; else echo "$f=false"; fi; done \
              | sed -e 's|^phase=|/opt/fbx/phase=|' -e 's|^state=|/opt/fbx/state=|' -e 's|^volume=|fbx_postgres=|' ;;
  *pilot-wipe.sh) rm -f "$FAKE/host-state" "$FAKE/host-volume"; echo wiped ;;
  *"is-active"*) [ ! -e "$FAKE/host-state" ] && [ ! -e "$FAKE/host-volume" ] ;;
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
    rc, _, _ = rig.run("w8b", "W8", COMMIT)
    host = [l for l in rig.record("w8b") if l["event"] == "host"]
    if rc != 0 or not host or host[0].get("state_dir") is not True or host[0].get("postgres_volume") is not False:
        problems.append(f"W8 did not record state_dir true and postgres_volume false: {rc} {host}")
    if f"pilot-play.sh {COMMIT} phase=certification domain=pilot.fbatchex.com" not in rig.log():
        problems.append("W8 did not run the certification play for pilot.fbatchex.com")
    (rig.fake / "host-state").unlink()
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

    (rig.fake / "images").touch()
    rig.run("full", "W1", COMMIT)
    rig.run("full", "W2")
    rig.run("full", "W3")
    rig.run("full", "W6")
    rig.run("full", "W8", COMMIT)
    (rig.fake / "host-state").touch()
    (rig.fake / "host-volume").touch()
    (rig.fake / "ruleset").write_text("fbx-pilot\n")
    rig.bucket(TEST_BUCKET, [("seg/1", "v1", "2020-01-01T00:00:00Z", "v"), ("seg/1", "m1", "None", "m")])
    rig.bucket(MAIL_BUCKET, [])
    (rig.fake / "state").write_text('aws_s3_bucket.test\naws_ses_email_identity.tester["a"]\naws_s3_bucket.mail\naws_s3_bucket.primary\n')
    rc, out, err = rig.run("full", "rollback")
    log = rig.log()
    if rc != 1 or "R5: state still holds aws_s3_bucket.test aws_ses_email_identity.tester[\"a\"]" not in err or "aws_s3_bucket.primary" in err:
        problems.append(f"R5 did not stop naming the plan's resources still in state: {rc} {err[-400:]}")
    if "pilot-wipe.sh" not in log:
        problems.append("R1 did not wipe a host that held no state before the rollout")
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
    if rc != 0 or rig.log().count("batch-delete-image") != 4 or len(list(rig.fake.glob("gone-fbx-*"))) != 4:
        problems.append(f"after state was cleared the rerun did not finish with R6 deleting the commit in four repositories: {rc} {err[-300:]}")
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
        os.environ["FBX_PILOT_READY_WAIT"] = "1"
        rc, _, err = rig.run("never", "W8", COMMIT)
        curls = [l for l in rig.log().splitlines() if l.startswith("curl ")]
        if rc == 0 or len(curls) < 2 or "000 0" not in err or "within 1 s" not in err:
            problems.append(f"W8 did not retry, then fail naming the last answer and its bound: exit {rc}, {len(curls)} curl calls, {err[-200:]}")
    finally:
        os.environ.pop("FBX_PILOT_READY_EVERY", None)
        os.environ.pop("FBX_PILOT_READY_WAIT", None)
        (rig.fake / "curl-never").unlink(missing_ok=True)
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


def rollout_needs_ci_evidence(rig):
    problems = []
    (rig.fake / "images").touch()
    rc, _, err = rig.run("yes", "W1", COMMIT)
    begin = [l for l in rig.record("yes") if l["event"] == "begin"]
    if rc != 0 or not begin or begin[0].get("evidence") != "yes" or f"push-images.sh {COMMIT} pilot" not in rig.log():
        problems.append(f"with a green FULL run on the commit W1 did not proceed and record evidence yes: {rc} {begin} {err[-300:]}")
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
REPO_VARS = {"fbx-exchange": "FBX_EXCHANGE_IMAGE", "fbx-minio": "FBX_MINIO_IMAGE", "fbx-chrony": "FBX_CHRONY_IMAGE", "fbx-front": "FBX_FRONT_IMAGE"}
STEPS = ["U1", "U2", "U3", "C1", "W1", "U4", "U5", "U6", "C2", "W8", "U7", "U8", "U9", "U10", "F1", "F2", "F3", "U12"]
PLAY = """PLAY [The pilot site] ***
TASK [The stack's settings] ***
changed: [pilot]
TASK [Remove the open registration overlay] ***
changed: [pilot]
TASK [Anything unchanged] ***
ok: [pilot]
RUNNING HANDLER [Restart the stack] ***
changed: [pilot]
PLAY RECAP ***
pilot : ok=51 changed=3 unreachable=0 failed=0 skipped=8 rescued=0 ignored=0
"""
CHANGED = ["The stack's settings", "Remove the open registration overlay", "Restart the stack"]
GOOD_ROUTES = {"routes": [{"path": "/", "status": 200, "content_type": "text/html", "cache_control": "no-cache"},
                          {"path": "/v1/markets", "status": 200, "content_type": "application/json"},
                          {"path": "/admin", "status": 404}]}


def digest(repo, tag):
    import hashlib
    return "sha256:" + hashlib.sha256((repo + "imageTag=" + tag).encode()).hexdigest()


def image_lines(tag):
    return "".join(f"FACT image {var}={REGISTRY}/{repo}@{digest(repo, tag)}\n" for repo, var in REPO_VARS.items())


def canned(phase, commit):
    after = phase == "after"
    head = 3041556 if after else 3030045
    lease = 13 if after else 12
    versions = "18,19,20,21" if after else "18,19,20"
    settings = "FBX_A,FBX_B,FBX_OPEN_REGISTRATION" if after else "FBX_A,FBX_B"
    return {
        "record": f"T 2026-12-08T21:56:10Z\nJ_HEAD {head} count {head}\nJ_GEN 14640d6f\nSEG 3 max_last {head - 30}\n"
                  "WALK through 2712764 breach NULL\n"
                  f"REFINERY {21 if after else 20}\nKRATOS_IDENTITIES total 3 non_smoke 3 smoke 0\n"
                  "KEYSTORE_ACCOUNTS total 19 of_non_smoke_identities 19 of_smoke_identities 0 identity_gone 0\n"
                  "OPEN_GTC_ORDERS total 1 tester 1 tester_order_ids [36341] tester_open_lots 20000 ioc_accepted 4\n"
                  "TESTER_ACCOUNTS_WITH_OPEN_ORDERS 1\nKRATOS_SESSIONS active 1\nDONE\n",
        "settings": f"T x\nHOST_ENV_NAMES {settings}\nLEASE {lease}|holder-{lease}|2026-12-08\nDF /dev/x 20G 6G 13G\n",
        "follow": "T x\nWALK through 2712764 gen 14640d6f breach NULL breach_first NULL epoch 12\nJ_HEAD x\n",
        "pgstate": f"T x\nJ_HEAD {head}\nSNAPSHOT_SEQ {head - 14000}\nLEASE {lease}|holder-{lease}\nSTAT journal seq_scan 212\nREFINERY {versions}\nDONE\n",
        "sessions": "T x\nKRATOS_SESSIONS active 1 total 3 identities_with_active 1\nKRATOS_IDENTITIES 3\nKRATOS running started=x restarts=0\n",
        "snapshots": f"T x\nHEAD {head}\nNEWEST_SNAPSHOT seq {head - 14000} time x epoch {lease}\nEXCH started=x restarts=0\nSNAPSHOT_LOG_LINES:\nEXCH_LOG_LINES 1\n",
        "catchup": "T x\nEPOCH 13 first_seq 1\nCATCHUP seal_skipped 45 in 1 transactions, max per transaction 45\n",
        "chain": f"CHAIN count=11768 max={head} gaps=0 bad_hash=0 bad_prev=0 epochs=12..13\n",
        "facts": f"FACT exchange_restarts 0\nFACT watch_done {1 if after else 0}\n" + (f"FACT serve_seconds 3.6\n" if after else "")
                 + "FACT listen_ports 8080,8081\nFACT listen_settings none\nFACT open_registration false\n"
                 + f"FACT lease {lease}|holder-{lease}\nFACT identity_migrations {'1,9,10' if after else '1,9'}\n"
                 + image_lines(commit if after else FROM_SHA),
        "backup": "T0 x\nBACKUP_CHECK identity_dump ok tables 7\nBACKUP_CHECK kratos_dump ok tables 9\n"
                  "BACKUP_CHECK journal_rows_first ok seq 1481001 prev_matches yes\nBACKUP_CHECK function_saved ok lines 171\n"
                  "BACKUP_CHECK lease_unchanged ok\nBACKUP_CHECK restarts_unchanged ok\nBACKUP_DONE dir /var/backups/fbx-ID rows 1549483 seconds 31.7\n",
        "prepull": "".join(f"PULL rc=0 1.3 s {REGISTRY}/{r}@{digest(r, commit)} present=1\n" for r in REPO_VARS),
        "disk": "DISK_AVAIL_KB 13000000\n",
        "feedback-count": "FEEDBACK_UNLISTED 2 SMOKE 2\n",
    }


class RollRig(Rig):
    def __init__(self, tmp):
        super().__init__(tmp)
        root = tmp / "repo"
        self.root = root
        shutil.copytree(AWS / "rollout", self.repo / "rollout", dirs_exist_ok=True) if (AWS / "rollout").is_dir() else None
        (self.repo / "rollout" / "routes.py").parent.mkdir(exist_ok=True)
        (self.repo / "rollout" / "routes.py").write_text("import os, sys\nsys.exit(int(open(os.path.join(os.environ['FAKE'], 'routes-rc')).read()) if os.path.exists(os.path.join(os.environ['FAKE'], 'routes-rc')) else 0)\n")
        (root / "check").mkdir(exist_ok=True)
        (root / "check" / "pilot_rollout_smoke.py").write_text("import os, sys\nsys.exit(int(open(os.path.join(os.environ['FAKE'], 'smoke-rc')).read()) if os.path.exists(os.path.join(os.environ['FAKE'], 'smoke-rc')) else 0)\n")
        (root / "check" / "pilot_signup_closed.py").write_text("import os\np = os.path.join(os.environ['FAKE'], 'signup-status')\nprint('uninvited registration answered', open(p).read().strip() if os.path.exists(p) else 403)\n")
        (self.repo / "pilot-release").write_text(FROM_SHA + "\n")
        (root / ".gitignore").write_text("__pycache__/\n")
        subprocess.run(["git", "init", "-q", "-b", "main", str(root)], check=True)
        bare = tmp / "origin.git"
        subprocess.run(["git", "init", "-q", "--bare", str(bare)], check=True)
        self.git("remote", "add", "origin", str(bare))
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "release")
        self.git("push", "-q", "origin", "main")
        self.commit = self.git("rev-parse", "HEAD").strip()
        self.root = root
        self.input = tmp / "input.json"
        self.input.write_text(json.dumps({"from": FROM_SHA, "backup_from_seq": 1481000, "expected_changed_tasks": CHANGED,
                                          "expected_migrations": {"journal": [21], "identity": [10]},
                                          "expected_new_settings": ["FBX_OPEN_REGISTRATION"], "new_routes": []}))
        (self.fake / "gh.json").write_text(json.dumps(evidence(sha=self.commit)))
        (self.fake / "images").touch()
        (self.fake / "play-output").write_text(PLAY)
        (self.fake / "clock").write_text("5000000\n")
        (self.fake / "host" / "before").mkdir(parents=True)
        (self.fake / "host" / "after").mkdir(parents=True)
        for phase in ("before", "after"):
            for name, content in canned(phase, self.commit).items():
                (self.fake / "host" / phase / f"{name}.txt").write_text(content)
        (self.fake / "host" / "after" / "feedback-count.2.txt").write_text("FEEDBACK_UNLISTED 0 SMOKE 0\n")
        proc = tmp / "proc"
        (proc / "pressure").mkdir(parents=True)
        (proc / "pressure" / "io").write_text("some avg10=0.00 avg60=1.00 avg300=0.50 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n")
        (proc / "1").mkdir()
        (proc / "1" / "comm").write_text("systemd\n")
        self.proc = proc
        self.env = {"FBX_PILOT_PROC": str(proc), "FBX_PILOT_READY_EVERY": "0", "FBX_PILOT_GAP_EVERY": "0", "FBX_PILOT_WATCH_EVERY": "0",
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
        return [m.group(1) for l in self.log().splitlines() for m in [re.search(r"bash -s -- (\S+)", l)] if m]


def swap(body, old, new):
    if old not in body:
        raise AssertionError(f"{old!r} is not in the canned text")
    return body.replace(old, new)


def advance(r, last):
    for step in ("U1", "U2", "U3", "C1", "W1", "U4", "U5", "U6", "C2", "W8"):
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
    if rc != 75 or "F1" not in out + err or [s for s, _ in done][-1] != "U10":
        problems.append(f"the first run should pass U1 to U10 and stop at F1 as not yet due (75): {rc} {done[-3:]} {err[-300:]}")
    for clock, want in (("5001000", "F2"), ("5003000", "F3"), ("5006000", None)):
        (rig.fake / "clock").write_text(clock + "\n")
        rc, out, err = rig.go()
        if want and rc != 75 or not want and rc != 0:
            problems.append(f"with the clock at {clock} the run exited {rc}, not {75 if want else 0}: {err[-300:]}")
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

    def lunch(r):
        (r.fake / "hhmm").write_text("1100\n")

    def timeshift(r):
        (r.proc / "77").mkdir()
        (r.proc / "77" / "comm").write_text("timeshift\n")

    def busy_io(r):
        (r.proc / "pressure" / "io").write_text("some avg10=30.00 avg60=25.00 avg300=9.00 total=1\n")

    def foreign(r):
        (r.fake / "docker-ps").write_text("some-other-stack-web-1\n")

    stops("dirty", dirty, "the checkout has changes")
    stops("moved", moved, "main has moved")
    stops("other-head", other_head, "HEAD is not")
    stops("no-evidence", no_evidence, "no CI evidence")
    stops("not-live", not_live, "live is not the release")
    stops("release-differs", release_differs, "pilot-release")
    stops("bad-input", bad_input, "input")
    stops("no-input", no_input, "input")
    stops("lunch", lunch, "10:30 and 13:30")
    stops("timeshift", timeshift, "timeshift")
    stops("busy-io", busy_io, "io pressure")
    stops("foreign", foreign, "container")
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


def roll_box_checks_before_w1_and_w8(rig):
    problems = []
    plants = (("timeshift", lambda r: ((r.proc / "77").mkdir(), (r.proc / "77" / "comm").write_text("timeshift\n")), "timeshift"),
              ("io", lambda r: (r.proc / "pressure" / "io").write_text("some avg10=30.00 avg60=25.00 avg300=9.00 total=1\n"), "io pressure"),
              ("lunch", lambda r: (r.fake / "hhmm").write_text("1230\n"), "10:30 and 13:30"))
    for step, before_w in (("C1", "U3"), ("C2", "U6")):
        for what, setup, want in plants:
            r = RollRig(rig.tmp / f"{step}-{what}")
            bad = advance(r, before_w)
            if bad:
                problems.append(f"{step} {what}: {bad}")
                continue
            setup(r)
            rc, out, err = r.go(step=step)
            if rc == 0 or want not in out + err:
                problems.append(f"{step} with {what}: exit {rc}, {(out + err)[-200:]}")
            if shutil.rmtree(r.proc / "77", ignore_errors=True) or True:
                (r.fake / "hhmm").write_text("0900\n")
                (r.proc / "pressure" / "io").write_text("some avg10=0.00 avg60=1.00\n")
            rc, out, err = r.go(step=step)
            if rc != 0:
                problems.append(f"{step} did not pass once the box was idle: {rc} {err[-200:]}")
    r = RollRig(rig.tmp / "all-stops-at-c1")
    for s in ("U1", "U2", "U3"):
        r.go(step=s)
    (r.fake / "hhmm").write_text("1100\n")
    rc, out, err = r.go()
    if rc == 0 or r.began("r", "W1") or "push-images.sh" in r.log():
        problems.append(f"all must stop at C1 before W1 when the box is busy: {rc}")
    check("R.4", "the_box_is_checked_again_just_before_w1_and_before_w8", problems)


def roll_before_record(rig):
    problems = []
    rc, out, err = rig.go(step="U1")
    rc, out, err = rig.go(step="U2")
    d = rig.config / "pilot-rollout-r" / "before"
    want = {"record", "settings", "follow", "pgstate", "sessions", "snapshots", "catchup", "facts"}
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
    rig.host("before", "disk", lambda t: "DISK_AVAIL_KB 2000000\n")
    rc, out, err = rig.go(step="U3")
    if rc == 0 or "free" not in out + err or "backup" in rig.ssh_names():
        problems.append(f"under 3 GiB free on the host U3 should refuse before the backup: {rc} {(out + err)[-200:]}")
    rig.host("before", "disk", lambda t: "DISK_AVAIL_KB 13000000\n")
    rc, out, err = rig.go(step="U3")
    if rc != 0 or "backup" not in rig.ssh_names() or "1481000" not in rig.log():
        problems.append(f"U3 with space should run the backup with the input's backup_from_seq: {rc} {err[-200:]}")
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
    for step in ("U1", "U2", "U3", "C1"):
        rig.go(step=step)
    for n, sig in enumerate(("failed to solve: context deadline exceeded", "failed to resolve source metadata for docker.io/library/golang:1.24.13-trixie: lease does not exist")):
        r = RollRig(rig.tmp / f"retry-{n}")
        for step in ("U1", "U2", "U3", "C1"):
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
    for step in ("U1", "U2", "U3", "C1"):
        r.go(step=step)
    for n in (1, 2, 3):
        (r.fake / f"push-fail-{n}").write_text("failed to solve: context deadline exceeded\n")
    rc, out, err = r.go()
    pushes = [l for l in r.log().splitlines() if l.startswith("push-images.sh")]
    if rc == 0 or len(pushes) != 2 or r.began("r", "U4"):
        problems.append(f"a second failure with a known signature must stop, with exactly one retry: {rc} {len(pushes)} pushes")
    for n, other in enumerate(("no space left on device", "pull access denied", "unauthorized: authentication required")):
        r = RollRig(rig.tmp / f"other-{n}")
        for step in ("U1", "U2", "U3", "C1"):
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
    for step in ("U1", "U2", "U3", "C1", "W1"):
        rc, out, err = rig.go(step=step)
    rc, out, err = rig.go(step="U4")
    if rc != 0 or "prepull" not in rig.ssh_names() or rig.log().count("present") and False:
        problems.append(f"U4: {rc} {err[-200:]}")
    refs = [REGISTRY + "/" + r + "@" + digest(r, rig.commit) for r in REPO_VARS]
    log = rig.log()
    if not all(ref in log for ref in refs):
        problems.append("U4 did not pass the four W1 digests to the host")
    rig.host("before", "prepull", lambda t: t.replace("present=1", "present=0", 1))
    rc, out, err = rig.go(step="U4")
    if rc == 0:
        problems.append("a digest not present after the pull was taken")
    rig.host("before", "prepull", lambda t: t.replace("present=0", "present=1"))

    r = RollRig(rig.tmp / "gap")
    for step in ("U1", "U2", "U3", "C1", "W1", "U4"):
        r.go(step=step)
    seen = int(text(r.fake / "calls-snapshots").strip() or 0)
    (r.fake / "host" / "before" / f"snapshots.{seen + 1}.txt").write_text("HEAD 3040000\nNEWEST_SNAPSHOT seq 3010000 time x epoch 12\nEXCH started=x restarts=0\n")
    (r.fake / "host" / "before" / f"snapshots.{seen + 2}.txt").write_text("HEAD 3041000\nNEWEST_SNAPSHOT seq 3040500 time x epoch 12\nEXCH started=x restarts=0\n")
    rc, out, err = r.go(step="U5")
    if rc != 0 or r.ssh_names().count("snapshots") != 2:
        problems.append(f"a gap of 30000 rows then 500 should wait once and pass: {rc} {r.ssh_names().count('snapshots')} {err[-200:]}")
    r2 = RollRig(rig.tmp / "gap-never")
    for step in ("U1", "U2", "U3", "C1", "W1", "U4"):
        r2.go(step=step)
    r2.host("before", "snapshots", lambda t: "HEAD 3040000\nNEWEST_SNAPSHOT seq 3010000 time x epoch 12\nEXCH started=x restarts=0\n")
    rc, out, err = r2.go(step="U5")
    if rc == 0 or "snapshot" not in out + err or r2.began("r", "U6"):
        problems.append(f"a gap that never closes must stop before the warm: {rc} {(out + err)[-200:]}")
    rc, out, err = r.go(step="U6")
    log = r.log()
    if rc != 0 or "tee /var/tmp/fbx-r/warm.sh" not in log or "tee /var/tmp/fbx-r/watch.sh" not in log or "nohup setsid" not in log:
        problems.append(f"U6 should install warm.sh and watch.sh on the host and start the watcher: {rc} {err[-200:]}")
    r.go(step="U5")
    (r.fake / "fail-watch-start").touch()
    rc, out, err = r.go(step="U6")
    (r.fake / "fail-watch-start").unlink()
    r3 = RollRig(rig.tmp / "warm-fail")
    for step in ("U1", "U2", "U3", "C1", "W1", "U4", "U5"):
        r3.go(step=step)
    (r3.fake / "fail-watch-start").touch()
    rc, out, err = r3.go(step="U6")
    if rc == 0:
        problems.append("a watcher that did not start was taken")
    check("R.8", "prepull_checks_each_digest_the_snapshot_gap_gates_and_the_watcher_starts", problems)


def run_to_w8(r):
    for step in ("U1", "U2", "U3", "C1", "W1", "U4", "U5", "U6", "C2"):
        rc, out, err = r.go(step=step)
        if rc != 0:
            return f"{step} exited {rc}: {(out + err)[-200:]}"
    return None


def roll_w8_and_compare(rig):
    problems = []
    r = RollRig(rig.tmp / "good")
    bad = run_to_w8(r)
    if bad:
        problems.append(bad)
    rc, out, err = r.go()
    if rc != 75 or not r.began("r", "U7") or not [l for l in r.record("r") if l["step"] == "U7" and l["event"] == "end" and l["exit"] == 0]:
        problems.append(f"a clean upgrade should pass W8 and U7 and stop at the first follow-up: {rc} {(out + err)[-300:]}")
    w8log = rig.config / "x"
    plants = [
        ("restarts", 21, "after", "facts", "FACT exchange_restarts 0", "FACT exchange_restarts 1"),
        ("slow-start", 22, "after", "facts", "FACT serve_seconds 3.6", "FACT serve_seconds 60.0"),
        ("no-start-figure", 22, "after", "facts", "FACT serve_seconds 3.6\n", ""),
        ("watch-not-done", 22, "after", "facts", "FACT watch_done 1", "FACT watch_done 0"),
        ("chain-gap", 23, "after", "chain", "gaps=0", "gaps=2"),
        ("bad-hash", 23, "after", "chain", "bad_hash=0", "bad_hash=1"),
        ("bad-prev", 23, "after", "chain", "bad_prev=0", "bad_prev=1"),
        ("head-not-count", 23, "after", "record", "J_HEAD 3041556 count 3041556", "J_HEAD 3041556 count 3041500"),
        ("head-went-back", 23, "after", "record", "J_HEAD 3041556 count 3041556", "J_HEAD 3000000 count 3000000"),
        ("generation", 23, "after", "record", "J_GEN 14640d6f", "J_GEN deadbeef"),
        ("walk-breach", 23, "after", "record", "breach NULL", "breach 2712000"),
        ("identities", 24, "after", "record", "KRATOS_IDENTITIES total 3", "KRATOS_IDENTITIES total 4"),
        ("accounts", 24, "after", "record", "KEYSTORE_ACCOUNTS total 19", "KEYSTORE_ACCOUNTS total 18"),
        ("sessions", 25, "after", "sessions", "KRATOS_SESSIONS active 1", "KRATOS_SESSIONS active 0"),
        ("open-order-lost", 26, "after", "record", "OPEN_GTC_ORDERS total 1 tester 1 tester_order_ids [36341] tester_open_lots 20000", "OPEN_GTC_ORDERS total 0 tester 0 tester_order_ids [] tester_open_lots 0"),
        ("open-order-lots", 26, "after", "record", "tester_open_lots 20000", "tester_open_lots 10000"),
        ("signup-open", 27, "fake", "signup-status", None, "200"),
        ("listener-port", 28, "after", "facts", "FACT listen_ports 8080,8081", "FACT listen_ports 8080,8081,9443"),
        ("listener-setting", 28, "after", "facts", "FACT listen_settings none", "FACT listen_settings FBX_OPERATOR_LISTEN"),
        ("registration-open", 28, "after", "facts", "FACT open_registration false", "FACT open_registration true"),
        ("lease", 29, "after", "settings", "LEASE 13|holder-13", "LEASE 14|holder-14"),
        ("images", 29, "after", "facts", "{commit}", "{from}"),
        ("migrations-missing", 30, "after", "pgstate", "REFINERY 18,19,20,21", "REFINERY 18,19,20"),
        ("migrations-extra", 30, "after", "pgstate", "REFINERY 18,19,20,21", "REFINERY 18,19,20,21,22"),
        ("identity-migrations", 30, "after", "facts", "FACT identity_migrations 1,9,10", "FACT identity_migrations 1,9"),
        ("settings-surprise", 31, "after", "settings", "FBX_OPEN_REGISTRATION", "FBX_OPEN_REGISTRATION,FBX_SURPRISE"),
        ("settings-missing", 31, "after", "settings", "FBX_A,FBX_B,FBX_OPEN_REGISTRATION", "FBX_A,FBX_B"),
    ]
    for name, code, phase, file, old, new in plants:
        p = RollRig(rig.tmp / name)
        bad = run_to_w8(p)
        if bad:
            problems.append(f"{name}: {bad}")
            continue
        if phase == "fake":
            (p.fake / file).write_text(new + "\n")
        else:
            fill = {"commit": digest("fbx-exchange", p.commit), "from": digest("fbx-exchange", FROM_SHA)}
            old, new = fill.get(old[1:-1], old) if old.startswith("{") else old, fill.get(new[1:-1], new) if new.startswith("{") else new
            p.host(phase, file, lambda t, o=old, n=new: swap(t, o, n))
        rc, out, err = p.go()
        ended = [l for l in p.record("r") if l["step"] == "U7" and l["event"] == "end"]
        if rc != code or not ended or ended[-1]["exit"] != code or p.began("r", "U8") or "smoke" in p.log():
            problems.append(f"{name}: expected exit {code} at U7 and nothing after, got {rc}, {ended[-1:] }, {(out + err)[-250:]}")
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

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_port}"
    script = AWS / "rollout" / "routes.py"
    tmp = rig.tmp

    def run_routes(routes, new=None):
        (tmp / "routes.json").write_text(json.dumps(routes))
        (tmp / "in.json").write_text(json.dumps({"new_routes": new or []}))
        r = subprocess.run([sys.executable, "-I", str(script), base, str(tmp / "routes.json"), str(tmp / "in.json")], capture_output=True, text=True, timeout=60)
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
            rc, out = subprocess.run([sys.executable, "-I", str(script), "http://127.0.0.1:1", str(tmp / "routes.json"), str(tmp / "in.json")],
                                     capture_output=True, text=True, timeout=60).returncode, ""
            if rc == 0:
                problems.append("an unreachable origin was taken")
    finally:
        server.shutdown()
    check("R.11", "the_route_check_reads_a_tracked_file_and_names_each_route_that_differs", problems)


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
    if rc != 75 or not (r.fake / "feedback-run").exists() or "feedback-count" not in r.ssh_names():
        problems.append(f"with only smoke rows unread U10 should list them and the run go on: {rc} {(out + err)[-300:]}")
    f = RollRig(rig.tmp / "real-feedback")
    run_to_w8(f)
    for s in ("W8", "U7", "U8", "U9"):
        f.go(step=s)
    f.host("after", "feedback-count", lambda t: "FEEDBACK_UNLISTED 3 SMOKE 2\n")
    rc, out, err = f.go(step="U10")
    if rc != 41 or (f.fake / "feedback-run").exists():
        problems.append(f"an unread row that is not the smoke's must stop U10 with 41 and mark nothing: {rc} {(out + err)[-200:]}")
    f.host("after", "feedback-count", lambda t: "FEEDBACK_UNLISTED 0 SMOKE 0\n")
    rc, out, err = f.go(step="U10")
    if rc != 0:
        problems.append(f"with no unread row U10 should pass: {rc}")
    check("R.12", "the_smoke_stops_the_run_on_failure_and_only_its_own_feedback_rows_are_marked_read", problems)


def roll_follow_up(rig):
    problems = []
    r = RollRig(rig.tmp / "follow")
    run_to_w8(r)
    for s in ("W8", "U7", "U8", "U9", "U10"):
        r.go(step=s)
    rc, out, err = r.go(step="F1")
    if rc != 75 or "not due" not in out + err:
        problems.append(f"F1 before 15 minutes should exit 75 saying not due: {rc} {(out + err)[-200:]}")
    (r.fake / "clock").write_text("5001000\n")
    rc, out, err = r.go(step="F1")
    if rc != 0:
        problems.append(f"F1 after 15 minutes should pass: {rc} {(out + err)[-200:]}")
    (r.fake / "clock").write_text("5002500\n")
    r.host("after", "snapshots", lambda t: t.replace("SNAPSHOT_LOG_LINES:\n", "SNAPSHOT_LOG_LINES:\n2026 records snapshot failed: boom\n"))
    rc, out, err = r.go(step="F2")
    if rc == 0:
        problems.append("a records snapshot failed line was taken at +40 min")
    r.host("after", "snapshots", lambda t: t.replace("2026 records snapshot failed: boom\n", ""))
    r.host("after", "snapshots", lambda t: t.replace("restarts=0", "restarts=1"))
    rc, out, err = r.go(step="F2")
    if rc == 0:
        problems.append("an exchange restart after W8 was taken at +40 min")
    r.host("after", "snapshots", lambda t: t.replace("restarts=1", "restarts=0"))
    rc, out, err = r.go(step="F2")
    if rc != 0:
        problems.append(f"F2 on a healthy host should pass: {rc} {(out + err)[-200:]}")
    (r.fake / "clock").write_text("5005000\n")
    r.host("after", "snapshots", lambda t: swap(t, "epoch 13", "epoch 12"))
    rc, out, err = r.go(step="F3")
    if rc == 0:
        problems.append("at +70 min with no snapshot written by the new process F3 should fail")
    r.host("after", "snapshots", lambda t: swap(t, "epoch 12", "epoch 13"))
    rc, out, err = r.go(step="F3")
    if rc != 0:
        problems.append(f"F3 with a snapshot from the new process's epoch should pass: {rc} {(out + err)[-200:]}")
    check("R.13", "the_follow_ups_wait_until_due_and_fail_on_a_failed_snapshot_a_restart_or_no_new_snapshot", problems)


def roll_close_and_release_pr(rig):
    problems = []
    r = RollRig(rig.tmp / "close")
    for clock in ("5000000", "5001000", "5003000", "5006000"):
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
    gh = [l for l in r.log().splitlines() if l.startswith("gh pr")]
    if len(gh) != 1 or "--draft" not in gh[0] or "merge" in " ".join(gh):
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


def roll_host_scripts_are_files(rig):
    problems = []
    d = AWS / "rollout"
    want = ["record", "settings", "follow", "pgstate", "sessions", "snapshots", "catchup", "chain", "facts", "backup", "prepull", "disk", "feedback-count", "warm", "watch"]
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
    for name in ("compare.py", "routes.py", "routes.json"):
        if not (d / name).is_file():
            problems.append(f"rollout/{name} is missing")
    check("R.15", "the_host_scripts_are_repo_files_with_no_comment_address_or_key_path", problems)


def main():
    for tool in ("bash", "awk", "sed", "paste", "python3", "sha256sum"):
        if shutil.which(tool) is None:
            sys.exit(f"FAIL: {tool} is required")
    tests = (steps_record_begin_and_end, w8_records_the_host_first, rollback_follows_the_record, locked_versions_stop_r4,
             r4_keeps_a_bucket_from_before, r3_restores_only_its_own, failures_fail, w6_key_journal, rule_set_restore,
             r4_needs_this_stacks_state, w8_pins_the_host_key_before_its_first_ssh, w8_waits_for_the_front_within_a_bound,
             w8_needs_the_exchange_behind_the_front, w8_gives_both_routes_one_bound,
             w8_holds_past_the_records_outage_window, w8_keeps_the_first_host_record, rollout_needs_ci_evidence,
             roll_runs_every_step_and_resumes, roll_never_rolls_back, roll_preconditions, roll_box_checks_before_w1_and_w8,
             roll_before_record, roll_backup, roll_w1_retry, roll_prepull_gap_warm, roll_w8_and_compare, roll_routes, routes_script,
             roll_smoke_and_feedback, roll_follow_up, roll_close_and_release_pr, roll_host_scripts_are_files)
    for test in tests:
        with tempfile.TemporaryDirectory() as tmp:
            try:
                test((RollRig if test.__name__.startswith(("roll_", "routes_")) else Rig)(Path(tmp)))
            except (OSError, AssertionError, KeyError, ValueError, subprocess.SubprocessError) as e:
                check(test.__name__, test.__name__, [f"the check itself broke: {e!r}"])
    failed = 0
    for number, name, problems in results:
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    sys.exit(1 if failed or len(results) != len(tests) else 0)


if __name__ == "__main__":
    main()
