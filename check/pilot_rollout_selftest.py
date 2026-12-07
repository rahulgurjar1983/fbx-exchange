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
      "ecr describe-images "*"--query"*) if [ "$held" = yes ]; then echo "sha256:$(printf '0%.0s' $(seq 64))"; else echo None; fi ;;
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


def evidence(green=True):
    runs = [{"id": 7, "event": "schedule", "head_branch": "main", "head_sha": COMMIT, "path": ".github/workflows/ci.yml",
             "status": "completed", "conclusion": "success", "created_at": "2026-12-03T23:17:00Z"}] if green else []
    return {f"{GH_REPO}/compare/{COMMIT}...main": {"status": "identical", "files": []},
            GH_RUNS: {"total_count": len(runs), "workflow_runs": runs},
            f"{GH_REPO}/actions/runs/7/jobs?per_page=100": {"jobs": [{"name": n, "conclusion": "success"} for n in full_jobs()]},
            f"{GH_REPO}/compare/{COMMIT}...{COMMIT}": {"status": "identical", "files": []}}


FAKE_TOOLS = {
    "dig": r"""#!/usr/bin/env bash
printf 'dig %s\n' "$*" >> "$FAKE/log"
case "$*" in
  "+short NS "*) if [ -e "$FAKE/ns" ]; then python3 -I -c 'import json,sys; [print(r["Value"]) for r in reversed(json.load(open(sys.argv[1]))["ResourceRecords"])]' "$FAKE/ns"; fi ;;
  *) cat "$FAKE/a-record" 2>/dev/null || true ;;
esac
""",
    "date": r"""#!/usr/bin/env bash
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
    "ssh": r"""#!/usr/bin/env bash
printf 'ssh %s\n' "$*" >> "$FAKE/log"
case "$*" in
  *"sh -s") cat > /dev/null; for f in phase state volume exchange; do if [ -e "$FAKE/host-$f" ]; then echo "$f=true"; else echo "$f=false"; fi; done \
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


def main():
    for tool in ("bash", "awk", "sed", "paste", "python3", "sha256sum"):
        if shutil.which(tool) is None:
            sys.exit(f"FAIL: {tool} is required")
    tests = (steps_record_begin_and_end, w8_records_the_host_first, rollback_follows_the_record, locked_versions_stop_r4,
             r4_keeps_a_bucket_from_before, r3_restores_only_its_own, failures_fail, w6_key_journal, rule_set_restore,
             r4_needs_this_stacks_state, w8_pins_the_host_key_before_its_first_ssh, w8_waits_for_the_front_within_a_bound,
             w8_needs_the_exchange_behind_the_front, w8_gives_both_routes_one_bound,
             w8_holds_past_the_records_outage_window, w8_keeps_the_first_host_record, rollout_needs_ci_evidence)
    for test in tests:
        with tempfile.TemporaryDirectory() as tmp:
            test(Rig(Path(tmp)))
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
