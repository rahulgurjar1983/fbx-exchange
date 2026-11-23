import json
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
case "$*" in
  "sts get-caller-identity --query Account --output text") if [ "${AWS_PROFILE:-}" = default ]; then echo 361248982964; else cat "$FAKE/account"; fi ;;
  "ecr "*) repo="$(sed -E 's/.*--repository-name ([^ ]+).*/\1/' <<<"$*")"
    held=no; if [ -e "$FAKE/images" ] && [ ! -e "$FAKE/gone-$repo" ]; then held=yes; fi
    case "$*" in
      "ecr describe-images "*"--query"*) if [ "$held" = yes ]; then echo "sha256:$(printf '0%.0s' $(seq 64))"; else echo None; fi ;;
      "ecr describe-images "*) if [ "$held" = yes ]; then echo '{}'; else echo "An error occurred (ImageNotFoundException)" >&2; exit 254; fi ;;
      "ecr batch-delete-image "*) touch "$FAKE/gone-$repo" ;;
    esac ;;
  "iam get-user "*) [ -e "$FAKE/user" ] || exit 254 ;;
  "iam list-access-keys "*) cat "$FAKE/keys" 2>/dev/null | paste -sd' ' - ;;
  "iam update-access-key "*) ;;
  "iam delete-access-key "*) key="$(sed -E 's/.*--access-key-id ([^ ]+).*/\1/' <<<"$*")"; grep -vxF "$key" "$FAKE/keys" > "$FAKE/keys.new" || true; mv "$FAKE/keys.new" "$FAKE/keys" ;;
  "route53 list-resource-record-sets "*) if [ -e "$FAKE/ns" ]; then echo '{"Name":"pilot.fbatchex.com.","Type":"NS","TTL":300,"ResourceRecords":[{"Value":"ns-1.example."}]}'; else echo null; fi ;;
  "route53 change-resource-record-sets "*"--change-batch file://"*) f="$(sed -E 's|.*file://([^ ]+).*|\1|' <<<"$*")"; cp "$f" "$FAKE/last-batch"; if grep -q '"DELETE"' "$f"; then rm -f "$FAKE/ns"; else touch "$FAKE/ns"; fi; echo '{}' ;;
  "s3api head-bucket "*) b="$(sed -E 's/.*--bucket ([^ ]+).*/\1/' <<<"$*")"; [ -e "$FAKE/bucket-$b" ] || exit 254 ;;
  "s3api list-object-versions "*) b="$(sed -E 's/.*--bucket ([^ ]+).*/\1/' <<<"$*")"; cut -f1,2 "$FAKE/bucket-$b" 2>/dev/null || true ;;
  "s3api get-object-retention "*) b="$(sed -E 's/.*--bucket ([^ ]+).*/\1/' <<<"$*")"; v="$(sed -E 's/.*--version-id ([^ ]+).*/\1/' <<<"$*")"; awk -F'\t' -v v="$v" '$2 == v {print $3}' "$FAKE/bucket-$b" ;;
  "s3api delete-object "*) b="$(sed -E 's/.*--bucket ([^ ]+).*/\1/' <<<"$*")"; v="$(sed -E 's/.*--version-id ([^ ]+).*/\1/' <<<"$*")"; awk -F'\t' -v v="$v" '$2 != v' "$FAKE/bucket-$b" > "$FAKE/b.new"; mv "$FAKE/b.new" "$FAKE/bucket-$b" ;;
  "ses describe-active-receipt-rule-set "*"Metadata.Name"*) if [ -e "$FAKE/ruleset" ]; then echo fbx-pilot; else echo None; fi ;;
  "ses describe-active-receipt-rule-set "*) echo store-pilot-mail ;;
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
  "pilot-tf.sh output -json pilot_name_servers") echo '["ns-1.example.org","ns-2.example.net"]' ;;
  "pilot-tf.sh state list") cat "$FAKE/state" 2>/dev/null || true ;;
  "pilot-tf.sh plan -detailed-exitcode") exit "$(cat "$FAKE/plan-exit" 2>/dev/null || echo 0)" ;;
  "ses-smtp-key.sh ") printf 'x\n' > "$FBX_PILOT_CONFIG/pilot-ses-smtp.yml"; chmod 600 "$FBX_PILOT_CONFIG/pilot-ses-smtp.yml"; touch "$FAKE/user"; printf 'AKIAONE\nAKIATWO\n' > "$FAKE/keys" ;;
esac
exit 0
"""
FAKE_TOOLS = {
    "dig": r"""#!/usr/bin/env bash
printf 'dig %s\n' "$*" >> "$FAKE/log"
case "$*" in
  "+short NS "*) if [ -e "$FAKE/ns" ]; then printf 'ns-2.example.net.\nns-1.example.org.\n'; fi ;;
  *) cat "$FAKE/a-record" 2>/dev/null || true ;;
esac
""",
    "curl": "#!/usr/bin/env bash\nprintf 'curl %s\\n' \"$*\" >> \"$FAKE/log\"\nprintf '200 0'\n",
    "ssh": r"""#!/usr/bin/env bash
printf 'ssh %s\n' "$*" >> "$FAKE/log"
case "$*" in
  *"sh -s") cat > /dev/null; for f in phase state volume; do if [ -e "$FAKE/host-$f" ]; then echo "$f=true"; else echo "$f=false"; fi; done \
              | sed -e 's|^phase=|/opt/fbx/phase=|' -e 's|^state=|/opt/fbx/state=|' -e 's|^volume=|fbx_postgres=|' ;;
  *pilot-wipe.sh) rm -f "$FAKE/host-state" "$FAKE/host-volume"; echo wiped ;;
  *"is-active"*) [ ! -e "$FAKE/host-state" ] && [ ! -e "$FAKE/host-volume" ] ;;
esac
""",
}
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
        shutil.copy(AWS / "terraform" / "pilot" / "stack.tf", self.repo / "terraform" / "pilot" / "stack.tf")
        for name in ("pilot-tf.sh", "push-images.sh", "ses-smtp-key.sh", "pilot-iam-check.sh", "pilot-play.sh"):
            (self.repo / name).write_text(STUB)
        (self.bin / "aws").write_text(FAKE_AWS)
        for name, text in FAKE_TOOLS.items():
            (self.bin / name).write_text(text)
        for f in [*self.bin.iterdir(), *self.repo.glob("*.sh")]:
            f.chmod(0o755)
        (self.fake / "account").write_text("688090942172\n")
        (self.fake / "a-record").write_text("192.0.2.10\n")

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
    w2 = [l for l in lines if l["step"] == "W2"]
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

    (rig.fake / "images").touch()
    rig.run("full", "W1", COMMIT)
    rig.run("full", "W2")
    rig.run("full", "W3")
    rig.run("full", "W6")
    rig.run("full", "W8", COMMIT)
    (rig.fake / "host-state").touch()
    (rig.fake / "host-volume").touch()
    (rig.fake / "ruleset").touch()
    (rig.fake / "bucket-fbx-pilot-test-records-688090942172-us-east-1-an").write_text("seg/1\tv1\t2020-01-01T00:00:00Z\nseg/1\tm1\tNone\n")
    (rig.fake / "bucket-fbx-pilot-mail-688090942172-us-east-1-an").write_text("")
    (rig.fake / "state").write_text('aws_s3_bucket.test\naws_ses_email_identity.tester["a"]\naws_s3_bucket.primary\n')
    rc, out, err = rig.run("full", "rollback")
    log = rig.log()
    if rc != 1 or "R5: state still holds aws_s3_bucket.test aws_ses_email_identity.tester[\"a\"]" not in err or "aws_s3_bucket.primary" in err:
        problems.append(f"R5 did not stop naming the plan's resources still in state: {rc} {err[-400:]}")
    if "pilot-wipe.sh" not in log:
        problems.append("R1 did not wipe a host that held no state before the rollout")
    if text(rig.fake / "keys").strip() or log.count("iam update-access-key") != 2 or (rig.config / "pilot-ses-smtp.yml").exists():
        problems.append("R2 did not deactivate and delete both keys and shred the local SMTP file")
    if (rig.fake / "ns").exists() or "aws profile=default route53 change-resource-record-sets" not in log:
        problems.append("R3 did not delete the NS record in the default account")
    if (rig.fake / "ruleset").exists() or text(rig.fake / "bucket-fbx-pilot-test-records-688090942172-us-east-1-an").strip():
        problems.append("R4 did not deactivate the rule set and delete the expired version and marker")
    if "batch-delete-image" in log:
        problems.append("R6 ran after R5 stopped")
    (rig.fake / "state").write_text("aws_s3_bucket.primary\n")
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
    (rig.fake / "bucket-fbx-pilot-test-records-688090942172-us-east-1-an").write_text("seg/2\tv2\t2099-01-01T00:00:00Z\n")
    (rig.fake / "state").write_text("aws_s3_bucket.test\n")
    rc, _, err = rig.run("locked", "rollback")
    if rc != 3 or "R4: 1 versions are locked until 2099-01-01T00:00:00Z" not in err or "s3api delete-object" in rig.log() or "state list" in rig.log():
        problems.append(f"R4 did not stop with exit 3 and the retain-until date, or deleted a locked version, or R5 ran: {rc} {err[-300:]}")
    check("B.4", "r4_stops_on_a_locked_version_and_names_its_date", problems)


def main():
    for tool in ("bash", "awk", "sed", "paste"):
        if shutil.which(tool) is None:
            sys.exit(f"FAIL: {tool} is required")
    for test in (steps_record_begin_and_end, w8_records_the_host_first, rollback_follows_the_record, locked_versions_stop_r4):
        with tempfile.TemporaryDirectory() as tmp:
            test(Rig(Path(tmp)))
    failed = 0
    for number, name, problems in results:
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    sys.exit(1 if failed or len(results) != 4 else 0)


if __name__ == "__main__":
    main()
