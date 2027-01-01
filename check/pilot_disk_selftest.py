import json
import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HOST = ROOT / "deploy" / "aws" / "rollout" / "host"
OPS = ROOT / "deploy" / "aws" / "pilot-ops.sh"
RUNBOOK = ROOT / "docs" / "pilot-runbook.md"
DAY = 86400
BUCKET = "fbx-pilot-database-backup-test"
TOOLS = ("bash", "env", "tar", "gzip", "sha256sum", "find", "sort", "awk", "sed", "date", "wc", "tee", "mkdir", "rm", "cat", "head", "tail", "cut",
         "stat", "timeout", "basename", "dirname", "readlink", "mktemp", "ls", "grep", "tr", "du", "df", "cp", "mv", "touch", "sleep", "xargs", "uniq", "printf", "id", "chmod", "mkfifo", "kill", "cmp", "python3", "nproc", "nice", "ionice", "renice", "flock")

FAKE_AWS = r"""#!/usr/bin/env bash
printf 'aws %s\n' "$*" >> "$FAKE_S3/log"
args=("$@")
[ "${args[0]}" = s3 ] || { echo "fake aws: only s3" >&2; exit 2; }
deny() { echo "An error occurred (AccessDenied) when calling the $1 operation: Access Denied" >&2; exit 1; }
case "${args[1]}" in
  cp)
    if [ "${args[2]}" = - ]; then
      [ ! -e "$FAKE_S3/deny" ] || { cat > /dev/null; deny PutObject; }
      key="${args[3]#s3://}"
      case "$key" in "$FAKE_BUCKET"/*) ;; *) echo "fake aws: wrong bucket $key" >&2; exit 2 ;; esac
      mkdir -p "$(dirname "$FAKE_S3/objects/$key")"
      cat > "$FAKE_S3/objects/$key"
      [ ! -e "$FAKE_S3/put-fails" ] || exit 1
    else
      [ ! -e "$FAKE_S3/deny" ] || deny GetObject
      key="${args[2]#s3://}"
      f="$FAKE_S3/objects/$key"
      [ -f "$f" ] || { echo "An error occurred (NoSuchKey) when calling the GetObject operation: The specified key does not exist." >&2; exit 1; }
      case "${args[3]}" in
        -) mode="$(cat "$FAKE_S3/corrupt" 2>/dev/null || echo none)"
           case "$mode" in
             append) case "$key" in *.tar.gz) cat "$f"; printf x ;; *) cat "$f" ;; esac ;;
             flip) case "$key" in *.tar.gz) printf Z; tail -c +2 "$f" ;; *) cat "$f" ;; esac ;;
             *) cat "$f" ;;
           esac ;;
        *) cp "$f" "${args[3]}" ;;
      esac
    fi ;;
  ls)
    prefix="${args[2]#s3://}"
    [ ! -e "$FAKE_S3/deny" ] || deny ListObjectsV2
    for f in "$FAKE_S3/objects/$prefix"*; do
      [ -f "$f" ] || continue
      printf '%s %s %s\n' "$(date -u -r "$f" '+%Y-%m-%d %H:%M:%S')" "$(stat -c %s "$f")" "$(basename "$f")"
    done ;;
  *) echo "fake aws: unknown $*" >&2; exit 2 ;;
esac
"""

FAKE_DOCKER = r"""#!/usr/bin/env bash
printf 'docker %s\n' "$*" >> "$FAKE_DOCKER/log"
rows="$FAKE_DOCKER/images.tsv"
if [ "$1" = run ]; then
  shift
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --rm|-i) shift ;;
      -*) echo "fake docker: option $1" >&2; exit 125 ;;
      *) break ;;
    esac
  done
  image="$1"; shift
  [ ! -e "$FAKE_DOCKER/run-fails" ] || { echo "docker: Error response from daemon: pull access denied for $image" >&2; exit 125; }
  [ "$image" = "public.ecr.aws/aws-cli/aws-cli:2.22.0" ] || { echo "Unable to find image '$image' locally" >&2; exit 125; }
  if [ "$1 $2" = "s3 cp" ] && [ "$3" != - ]; then cat > /dev/null; fi
  exec "$FAKE_BIN/aws-stand-in" "$@"
fi
case "$1 $2" in
  "system df") printf 'Images|%s|%s\n' "$(cat "$FAKE_DOCKER/images-size")" "$(wc -l < "$rows")"; printf 'Containers|1MB|2\n' ;;
  "ps -a") sed 's/^/ctr-/' "$FAKE_DOCKER/in-use" ;;
  "inspect -f") shift 3; for c in "$@"; do echo "sha256:${c#ctr-}0000000000000000000000000000000000000000000000000000"; done ;;
  "image ls") [ ! -e "$FAKE_DOCKER/ls-fails" ] || exit 1; cut -d'|' -f1-4 "$rows" ;;
  "image inspect")
    shift 2
    [ "$1" = -f ] || exit 2
    fmt="$2"; ref="$3"
    line="$(awk -F'|' -v r="$ref" '$1 == r || ($2 "@" $4) == r || ($2 ":" $3) == r {print; exit}' "$rows")"
    [ -n "$line" ] || { echo "Error: No such image: $ref" >&2; exit 1; }
    case "$fmt" in
      "{{.Id}}") echo "sha256:$(cut -d'|' -f1 <<<"$line")0000000000000000000000000000000000000000000000000000" ;;
      "{{.Metadata.LastTagTime}} {{.Created}}") echo "$(cut -d'|' -f5 <<<"$line") $(cut -d'|' -f6 <<<"$line")" ;;
      *) echo "fake docker: format $fmt" >&2; exit 2 ;;
    esac ;;
  "rmi "*|"rmi"*)
    shift
    ref="$1"
    [ ! -e "$FAKE_DOCKER/rmi-fails" ] || { echo "Error response from daemon: unlucky" >&2; exit 1; }
    id="$(awk -F'|' -v r="$ref" '$1 == r || ($2 "@" $4) == r || ($2 ":" $3) == r {print $1; exit}' "$rows")"
    [ -n "$id" ] || { echo "Error: No such image: $ref" >&2; exit 1; }
    if grep -qx "$id" "$FAKE_DOCKER/in-use"; then echo "Error response from daemon: conflict: unable to delete $id (cannot be forced) - image is being used by running container" >&2; exit 1; fi
    echo "$ref" >> "$FAKE_DOCKER/removed"
    grep -v "^$id|" "$rows" > "$rows.new" || true
    mv "$rows.new" "$rows" ;;
  *) echo "fake docker: $*" >&2; exit 2 ;;
esac
"""

results = []


def fail(message):
    print(f"FAIL: {message}")
    sys.exit(1)


def check(name, problems):
    if problems:
        print(f"FAIL {name}: {'; '.join(problems)}")
        sys.exit(1)
    print(f"PASS {name}")


class Host:
    def __init__(self, tmp):
        self.tmp = Path(tmp)
        self.bin = self.tmp / "bin"
        self.plain = self.tmp / "plain"
        self.s3 = self.tmp / "s3"
        self.dk = self.tmp / "docker"
        self.backups = self.tmp / "backups"
        self.env_file = self.tmp / "host.env"
        for d in (self.bin, self.plain, self.s3 / "objects", self.dk, self.backups):
            d.mkdir(parents=True)
        for tool in TOOLS:
            found = shutil.which(tool)
            if found:
                (self.bin / tool).symlink_to(found)
                (self.plain / tool).symlink_to(found)
        (self.bin / "aws-stand-in").write_text(FAKE_AWS)
        (self.bin / "docker").write_text(FAKE_DOCKER)
        (self.bin / "aws-stand-in").chmod(0o755)
        (self.bin / "docker").chmod(0o755)
        self.env_file.write_text(f"FBX_DATABASE_BACKUP_BUCKET={BUCKET}\nFBX_DATABASE_BACKUP_REGION=us-west-2\nFBX_DATABASE_BACKUP_ENDPOINT=s3.us-west-2.amazonaws.com\n")
        (self.dk / "images.tsv").write_text("")
        (self.dk / "in-use").write_text("")
        (self.dk / "images-size").write_text("12.2GB")
        (self.dk / "log").write_text("")
        (self.s3 / "log").write_text("")
        self.pressure = self.tmp / "pressure-io"
        self.pressure.write_text("some avg10=0.50 avg60=0.20 avg300=0.10 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n")

    def make_backup(self, name, age_days, files=3, size=2000):
        d = self.backups / name
        d.mkdir()
        stamp = time.time() - age_days * DAY
        for i in range(files):
            f = d / f"part-{i}.dat"
            f.write_bytes(os.urandom(size))
            os.utime(f, (stamp, stamp))
        os.utime(d, (stamp, stamp))
        return d

    def run(self, script, *args, path=None, extra=None):
        env = {"PATH": f"{path or self.bin}", "FBX_BACKUP_DIR": str(self.backups), "FBX_HOST_ENV": str(self.env_file), "FAKE_S3": str(self.s3),
               "FAKE_BUCKET": BUCKET, "FAKE_DOCKER": str(self.dk), "FAKE_BIN": str(self.bin), "HOME": str(self.tmp), "TZ": "UTC",
               "FBX_ROLLOUT_IO_AVG10_MAX": "10", "FBX_ROLLOUT_IO_WAIT_MS": "0", "FBX_ROLLOUT_IO_POLL_MS": "10",
               "FBX_ROLLOUT_IO_PRESSURE": str(self.pressure), "FBX_ROLLOUT_HEAVY_LOCK": str(self.tmp / "heavy.lock"), **(extra or {})}
        body = Path(script).read_text()
        if Path(script).stem in ("archive", "prune", "prepull"):
            body = (HOST.parent / "heavy.sh").read_text() + body
        r = subprocess.run([str(self.bin / "bash"), "-s", "--", *args], input=body, capture_output=True, text=True, env=env, timeout=120, check=False)
        return r.returncode, r.stdout, r.stderr


def archived_sha(host, name):
    return hashlib.sha256((host.s3 / "objects" / BUCKET / "host-backups" / f"{name}.tar.gz").read_bytes()).hexdigest()


def setting(name):
    text = (ROOT / "crates" / "fbx-budget" / "src" / "lib.rs").read_text()
    m = re.search(rf"^pub const {name}: Duration = ms\(([0-9_]+)\);$", text, re.M)
    return int(m.group(1).replace("_", "")) if m else None


def archive_packs_verifies_and_removes(tmp):
    problems = []
    h = Host(tmp / "ok")
    h.make_backup("fbx-a1", 40)
    h.make_backup("fbx-a2", 30)
    h.make_backup("fbx-a3", 25, files=5)
    h.make_backup("fbx-a4", 22)
    h.make_backup("fbx-young", 2)
    h.make_backup("fbx-live", 1)
    rc, out, err = h.run(HOST / "archive.sh", "live", "7", "0", "3", "6", "1000000000", "600")
    if rc != 0 or not out.rstrip().endswith("DONE"):
        problems.append(f"archive.sh should finish with DONE and exit 0: {rc} {(out + err)[-300:]}")
    left = sorted(p.name for p in h.backups.iterdir())
    if left != ["fbx-a4", "fbx-live", "fbx-young"]:
        problems.append(f"with three allowed per release the three oldest old directories should go and the rest stay: {left}")
    for name, files in (("fbx-a1", 3), ("fbx-a2", 3), ("fbx-a3", 5)):
        obj = h.s3 / "objects" / BUCKET / "host-backups" / f"{name}.tar.gz"
        man = h.s3 / "objects" / BUCKET / "host-backups" / f"{name}.manifest.json"
        if not obj.is_file() or not man.is_file():
            problems.append(f"{name}: the archive and its manifest should be under host-backups/")
            continue
        m = json.loads(man.read_text())
        if set(m) != {"name", "compression", "bytes", "sha256", "files", "uploaded_at", "rollout"}:
            problems.append(f"{name}: the manifest keys are {sorted(m)}")
        if m.get("name") != name or m.get("compression") != "gzip" or m.get("bytes") != obj.stat().st_size or m.get("sha256") != archived_sha(h, name) or m.get("files") != files or m.get("rollout") != "live":
            problems.append(f"{name}: the manifest does not match the stored object: {m}")
        if not re.fullmatch(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z", str(m.get("uploaded_at"))):
            problems.append(f"{name}: uploaded_at is {m.get('uploaded_at')!r}")
        listing = subprocess.run(f"gzip -dc '{obj}' | tar -t", shell=True, capture_output=True, text=True, env={"PATH": str(h.bin)}).stdout.split()
        if sum(1 for l in listing if l.endswith(".dat")) != files:
            problems.append(f"{name}: the archive lists {listing}")
        if f"ARCHIVE removed {name}" not in out:
            problems.append(f"{name}: the output should say it was removed: {out[-300:]}")
    gets = [l for l in (h.s3 / "log").read_text().splitlines() if l.startswith("aws s3 cp s3://")]
    if len(gets) < 3:
        problems.append(f"each archive should be downloaded again for the check, not trusted by its upload: {gets}")
    check("the_archive_is_packed_uploaded_read_back_verified_and_only_then_removed", problems)


def archive_never_touches_young_live_or_replaced_backups(tmp):
    problems = []
    h = Host(tmp / "kept")
    h.make_backup("fbx-a1", 40)
    h.make_backup("fbx-prev", 8)
    h.make_backup("fbx-live", 9)
    rc, out, err = h.run(HOST / "archive.sh", "live", "7", "0", "3", "6", "1000000000", "600")
    left = sorted(p.name for p in h.backups.iterdir())
    if rc != 0 or left != ["fbx-live", "fbx-prev"]:
        problems.append(f"only fbx-a1 may go: the live release's, the one it replaced (the newest other, even at 8 days) stay: {left} {(out + err)[-300:]}")
    rc, out, err = h.run(HOST / "archive.sh", "live", "7", "0", "3", "6", "1000000000", "600")
    if sorted(p.name for p in h.backups.iterdir()) != left:
        problems.append("a second run found more to remove")
    h2 = Host(tmp / "younger")
    h2.make_backup("fbx-live", 40)
    h2.make_backup("fbx-b", 6)
    h2.make_backup("fbx-c", 1)
    h2.run(HOST / "archive.sh", "live", "7", "0", "3", "6", "1000000000", "600")
    if sorted(p.name for p in h2.backups.iterdir()) != ["fbx-b", "fbx-c", "fbx-live"]:
        problems.append("a backup newer than the set number of days went")
    h3 = Host(tmp / "link")
    h3.make_backup("fbx-live", 1)
    h3.make_backup("fbx-keep", 2)
    h3.make_backup("fbx-real", 40)
    (h3.backups / "fbx-link").symlink_to(h3.backups / "fbx-real")
    rc, out, err = h3.run(HOST / "archive.sh", "live", "7", "0", "3", "6", "1000000000", "600")
    if not (h3.backups / "fbx-link").is_symlink() and not (h3.backups / "fbx-real").exists() and "fbx-link" not in out:
        problems.append("a symbolic link was followed")
    script = (HOST / "archive.sh").read_text()
    if not re.search(r"\b(find|rm)\b[^\n]*(fbx-\*|\"\$dir\"|\"\$d\")", script) and "rm -rf" not in script:
        problems.append("archive.sh names no removal")
    check("a_backup_younger_than_the_setting_the_live_one_and_the_replaced_one_stay", problems)


def archive_failures_leave_the_directory_alone(tmp):
    problems = []
    for mode in ("flip", "append"):
        h = Host(tmp / f"corrupt-{mode}")
        d = h.make_backup("fbx-a1", 40)
        h.make_backup("fbx-live", 1)
        h.make_backup("fbx-recent", 2)
        before = sorted(p.name for p in d.iterdir())
        (h.s3 / "corrupt").write_text(mode)
        rc, out, err = h.run(HOST / "archive.sh", "live", "7", "0", "3", "6", "1000000000", "600")
        if rc != 0 or not out.rstrip().endswith("DONE"):
            problems.append(f"{mode}: a failed check must not fail the script: {rc} {(out + err)[-200:]}")
        if not d.is_dir() or sorted(p.name for p in d.iterdir()) != before:
            problems.append(f"{mode}: the local directory changed after a read-back that did not match")
        if "ARCHIVE fail fbx-a1" not in out or "read-back" not in out:
            problems.append(f"{mode}: the log should say the read-back failed: {out[-300:]}")
        if (h.s3 / "objects" / BUCKET / "host-backups" / "fbx-a1.manifest.json").exists():
            problems.append(f"{mode}: a manifest was written for an archive that did not verify")
    h = Host(tmp / "denied")
    d = h.make_backup("fbx-a1", 40)
    h.make_backup("fbx-live", 1)
    h.make_backup("fbx-recent", 2)
    (h.s3 / "deny").write_text("")
    rc, out, err = h.run(HOST / "archive.sh", "live", "7", "0", "3", "6", "1000000000", "600")
    if rc != 0 or not d.is_dir() or "ARCHIVE skipped: no permission" not in out or not out.rstrip().endswith("DONE"):
        problems.append(f"a refused upload should skip with 'no permission' and keep the directory: {rc} {(out + err)[-300:]}")
    h = Host(tmp / "putfails")
    d = h.make_backup("fbx-a1", 40)
    h.make_backup("fbx-live", 1)
    h.make_backup("fbx-recent", 2)
    (h.s3 / "put-fails").write_text("")
    rc, out, err = h.run(HOST / "archive.sh", "live", "7", "0", "3", "6", "1000000000", "600")
    if rc != 0 or not d.is_dir() or "ARCHIVE fail fbx-a1" not in out:
        problems.append(f"a failed upload should log and keep the directory: {rc} {(out + err)[-300:]}")
    if os.geteuid() != 0:
        h = Host(tmp / "unreadable")
        d = h.make_backup("fbx-a1", 40)
        h.make_backup("fbx-live", 1)
        h.make_backup("fbx-recent", 2)
        (d / "part-1.dat").chmod(0)
        rc, out, err = h.run(HOST / "archive.sh", "live", "7", "0", "3", "6", "1000000000", "600")
        (d / "part-1.dat").chmod(0o644)
        if rc != 0 or not d.is_dir() or "ARCHIVE fail fbx-a1" not in out or (h.s3 / "objects" / BUCKET / "host-backups" / "fbx-a1.manifest.json").exists():
            problems.append(f"a directory tar cannot read whole must not be taken for archived: {rc} {(out + err)[-300:]}")
    h = Host(tmp / "noimage")
    d = h.make_backup("fbx-a1", 40)
    h.make_backup("fbx-live", 1)
    h.make_backup("fbx-recent", 2)
    (h.dk / "run-fails").write_text("")
    rc, out, err = h.run(HOST / "archive.sh", "live", "7", "0", "3", "6", "1000000000", "600")
    if rc != 0 or not d.is_dir() or "ARCHIVE fail fbx-a1" not in out or not out.rstrip().endswith("DONE"):
        problems.append(f"a container that cannot start should log and keep everything: {rc} {(out + err)[-300:]}")
    h = Host(tmp / "image")
    d = h.make_backup("fbx-a1", 40)
    h.make_backup("fbx-live", 1)
    h.make_backup("fbx-recent", 2)
    rc, out, err = h.run(HOST / "archive.sh", "live", "7", "0", "3", "6", "1000000000", "600", extra={"FBX_AWS_CLI_IMAGE": "example/other:1"})
    if not d.is_dir() or "ARCHIVE fail fbx-a1" not in out:
        problems.append(f"the AWS CLI image is the one FBX_AWS_CLI_IMAGE names, and a wrong one keeps the directory: {(out + err)[-200:]}")
    body = (HOST / "archive.sh").read_text()
    if "public.ecr.aws/aws-cli/aws-cli:2.22.0" not in body or re.search(r"(?m)^[^\n]*\baws s3\b", body) or "zstd" in body:
        problems.append("archive.sh should call the pinned aws-cli image through docker run and use only gzip")
    h = Host(tmp / "nobound")
    d = h.make_backup("fbx-a1", 40)
    h.make_backup("fbx-live", 1)
    h.make_backup("fbx-recent", 2)
    rc, out, err = h.run(HOST / "archive.sh", "live", "7", "0", "3", "6", "1000000000", "0")
    if rc != 0 or not d.is_dir() or "time limit" not in out:
        problems.append(f"with no time left nothing should be packed: {rc} {(out + err)[-300:]}")
    h = Host(tmp / "badargs")
    d = h.make_backup("fbx-a1", 40)
    rc, out, err = h.run(HOST / "archive.sh", "live", "x", "0", "3", "6", "1000000000", "600")
    if rc != 0 or not d.is_dir() or not out.rstrip().endswith("DONE") or "ARCHIVE skipped" not in out:
        problems.append(f"bad arguments should skip, not remove: {rc} {(out + err)[-300:]}")
    check("any_failure_logs_why_keeps_the_local_directory_and_never_fails_the_script", problems)


def archive_follows_the_two_day_and_newest_ten_rule(tmp):
    problems = []
    run = lambda h, keep="10", normal="6", backlog="6", gb="1000000000": h.run(HOST / "archive.sh", "live", "2", keep, normal, backlog, gb, "600")
    h = Host(tmp / "fourteen")
    names = ["fbx-live"] + [f"fbx-b{i:02d}" for i in range(2, 15)]
    for i, name in enumerate(names):
        h.make_backup(name, 0.1 + 0.35 * i)
    rc, out, err = run(h)
    left = sorted(p.name for p in h.backups.iterdir())
    want = sorted(names[:10])
    if rc != 0 or left != want:
        problems.append(f"14 backups over five days: only those older than two days and outside the newest ten go (b11 to b14): {left} wanted {want} {(out + err)[-300:]}")
    h = Host(tmp / "ten")
    for i in range(10):
        h.make_backup("fbx-live" if i == 0 else f"fbx-t{i}", 3 + i)
    rc, out, err = run(h)
    if rc != 0 or len(list(h.backups.iterdir())) != 10 or "ARCHIVE removed" in out:
        problems.append(f"with ten backups nothing is archived whatever their age: {rc} {(out + err)[-200:]}")
    h = Host(tmp / "eleven")
    for i in range(11):
        h.make_backup("fbx-live" if i == 0 else f"fbx-e{i:02d}", 3 + i)
    run(h)
    left = sorted(p.name for p in h.backups.iterdir())
    if len(left) != 10 or "fbx-e10" in left:
        problems.append(f"with eleven old backups the eleventh, oldest one goes: {left}")
    h = Host(tmp / "protected")
    h.make_backup("fbx-live", 40)
    h.make_backup("fbx-prev", 39)
    for i in range(10):
        h.make_backup(f"fbx-n{i}", 0.1 + i * 0.1)
    run(h)
    if not (h.backups / "fbx-live").is_dir():
        problems.append("the live release's backup went though old")
    check("the_two_day_newest_ten_rule_picks_exactly_the_old_backups_outside_the_newest_ten", problems)


def archive_takes_more_while_the_backups_are_big(tmp):
    problems = []
    for gb, want in (("1000000000", 3), ("100", 6)):
        h = Host(tmp / f"batch-{gb}")
        for i in range(21):
            h.make_backup("fbx-live" if i == 0 else f"fbx-k{i:02d}", 3 + i, size=4000)
        rc, out, err = h.run(HOST / "archive.sh", "live", "2", "10", "3", "6", gb, "600")
        gone = out.count("ARCHIVE removed")
        if rc != 0 or gone != want:
            problems.append(f"with the switch at {gb} KB {want} should go: {gone} {(out + err)[-200:]}")
    check("the_batch_is_three_and_six_while_the_local_backups_pass_the_switch", problems)


def archive_goes_on_after_a_download_that_reads_stdin(tmp):
    problems = []
    h = Host(tmp / "stdin")
    for i in range(1, 6):
        h.make_backup(f"fbx-o{i}", 20 + i)
    h.make_backup("fbx-live", 1)
    h.make_backup("fbx-recent", 2)
    rc, out, err = h.run(HOST / "archive.sh", "live", "2", "0", "3", "6", "1000000000", "600")
    if rc != 0 or out.count("ARCHIVE removed") != 3:
        problems.append(f"three qualifying backups should all be archived though each download reads its stdin: {out.count('ARCHIVE removed')} {(out + err)[-300:]}")
    done = [l for l in out.splitlines() if l.startswith("ARCHIVE done:")]
    if len(done) != 1 or not re.fullmatch(r"ARCHIVE done: 3 archived, 2 left that qualify, free [0-9]+ KB before, [0-9]+ KB after", done[0]):
        problems.append(f"the step should end with one summary line: {done}")
    h = Host(tmp / "summary-none")
    h.make_backup("fbx-live", 1)
    rc, out, err = h.run(HOST / "archive.sh", "live", "2", "10", "3", "6", "1000000000", "600")
    if not [l for l in out.splitlines() if l.startswith("ARCHIVE done: 0 archived, 0 left that qualify")]:
        problems.append(f"a run that moves nothing still prints its summary: {out[-200:]}")
    h = Host(tmp / "summary-fail")
    h.make_backup("fbx-o1", 30)
    h.make_backup("fbx-live", 1)
    h.make_backup("fbx-recent", 2)
    (h.s3 / "corrupt").write_text("flip")
    rc, out, err = h.run(HOST / "archive.sh", "live", "2", "0", "3", "6", "1000000000", "600")
    if not [l for l in out.splitlines() if l.startswith("ARCHIVE done: 0 archived, 1 left that qualify")] or not (h.backups / "fbx-o1").is_dir():
        problems.append(f"a failed run says so in its summary and keeps the directory: {out[-300:]}")
    check("a_download_that_reads_stdin_does_not_end_the_loop_and_a_summary_always_prints", problems)


def archive_cannot_delete_from_the_bucket(tmp):
    problems = []
    body = (HOST / "archive.sh").read_text()
    for banned in ("s3 rm", "delete-object", "s3api delete", "s3 mv", "--delete"):
        if banned in body:
            problems.append(f"archive.sh uses {banned}")
    if re.search(r"^\s*#(?!!)", body, re.M):
        problems.append("archive.sh has a comment")
    if not re.search(r"^\s*(for|while)\b[^\n]*", body, re.M):
        problems.append("archive.sh has no loop over the directories")
    check("the_archive_step_only_puts_and_reads_objects", problems)


def disk_names_what_fills_the_disk(tmp):
    problems = []
    h = Host(tmp / "disk")
    h.make_backup("fbx-a1", 40, size=4096)
    h.make_backup("fbx-a2", 3, size=4096)
    (h.dk / "images.tsv").write_text("aaaaaaaaaaaa|r/fbx-exchange|<none>|sha256:1|0001-01-01T00:00:00Z|2026-12-01T00:00:00Z\nbbbbbbbbbbbb|r/fbx-front|<none>|sha256:2|0001-01-01T00:00:00Z|2026-12-01T00:00:00Z\n")
    rc, out, err = h.run(HOST / "disk.sh")
    lines = out.splitlines()
    kb = sum(int(x.split()[0]) for x in subprocess.run(["du", "-sk", str(h.backups / "fbx-a1"), str(h.backups / "fbx-a2")], capture_output=True, text=True).stdout.splitlines())
    want = {"BACKUPS_KB": f"BACKUPS_KB {kb} COUNT 2", "IMAGES": "IMAGES_KB 12200000 COUNT 2"}
    if rc != 0 or not any(re.fullmatch(r"DISK_AVAIL_KB [0-9]+", l) for l in lines) or want["BACKUPS_KB"] not in lines or want["IMAGES"] not in lines or lines[-1] != "DONE":
        problems.append(f"disk.sh should print free KB, the backups' KB and count, the images' KB and count, then DONE: {rc} {lines} {err[-200:]}")
    check("disk_sh_reports_the_free_room_the_backups_and_the_images", problems)


def prune_removes_only_what_nothing_needs(tmp):
    problems = []
    h = Host(tmp / "prune")
    now = time.time()
    iso = lambda age: time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(now - age))
    zero = "0001-01-01T00:00:00Z"
    rows = [
        ("c00000000001", "r/fbx-exchange", "<none>", "sha256:cur", zero, iso(9 * DAY)),
        ("p00000000002", "r/fbx-exchange", "<none>", "sha256:prev", zero, iso(9 * DAY)),
        ("0000000000a3", "r/fbx-exchange", "<none>", "sha256:old", zero, iso(5 * DAY)),
        ("0000000000a4", "r/fbx-front", "<none>", "sha256:fresh", zero, iso(3600)),
        ("0000000000a5", "r/fbx-front", "<none>", "sha256:pulled", iso(3600), iso(10 * DAY)),
        ("0000000000a6", "r/fbx-minio", "<none>", "sha256:old2", zero, iso(8 * DAY)),
        ("e00000000007", "r/fbx-chrony", "<none>", "sha256:envref", zero, iso(8 * DAY)),
    ]
    (h.dk / "images.tsv").write_text("".join("|".join(r) + "\n" for r in rows))
    (h.dk / "in-use").write_text("c00000000001\n")
    h.env_file.write_text(h.env_file.read_text() + "FBX_CHRONY_IMAGE=r/fbx-chrony@sha256:envref\n")
    rc, out, err = h.run(HOST / "prune.sh", "r/fbx-exchange@sha256:prev")
    removed = (h.dk / "removed").read_text().split() if (h.dk / "removed").exists() else []
    left = sorted(r.split("|")[0] for r in (h.dk / "images.tsv").read_text().splitlines())
    if rc != 0 or not out.rstrip().endswith("DONE"):
        problems.append(f"prune.sh should finish with DONE: {rc} {(out + err)[-300:]}")
    if left != ["0000000000a4", "0000000000a5", "c00000000001", "e00000000007", "p00000000002"]:
        problems.append(f"only the two old unused images should go; the running one, the replaced one, the one the host names, and those made or pulled in the last day stay: {left} {removed}")
    if "PRUNE removed 2" not in out:
        problems.append(f"the output should count two removed: {out[-300:]}")
    h2 = Host(tmp / "prune-fail")
    (h2.dk / "images.tsv").write_text("0000000000a3|r/fbx-exchange|<none>|sha256:old|0001-01-01T00:00:00Z|" + iso(5 * DAY) + "\n")
    (h2.dk / "rmi-fails").write_text("")
    rc, out, err = h2.run(HOST / "prune.sh")
    if rc != 0 or "PRUNE warn" not in out or not out.rstrip().endswith("DONE"):
        problems.append(f"a failed removal should warn and not fail: {rc} {(out + err)[-300:]}")
    h3 = Host(tmp / "prune-nodocker")
    (h3.dk / "ls-fails").write_text("")
    rc, out, err = h3.run(HOST / "prune.sh")
    if rc != 0 or "PRUNE warn" not in out or not out.rstrip().endswith("DONE"):
        problems.append(f"an image list that fails should warn and not fail: {rc} {(out + err)[-300:]}")
    check("prune_removes_only_images_no_container_the_replaced_release_or_the_last_day_needs", problems)


def ops_prints_the_backups_and_lists_both_places(tmp):
    problems = []
    h = Host(tmp / "ops")
    h.make_backup("fbx-a1", 40, size=4096)
    h.make_backup("fbx-a2", 3, size=4096)
    h.make_backup("fbx-a3", 1, size=4096)
    objects = h.s3 / "objects" / BUCKET / "host-backups"
    objects.mkdir(parents=True)
    (objects / "fbx-gone.tar.gz").write_bytes(b"x" * 1234)
    (objects / "fbx-gone.manifest.json").write_text("{}")
    deploy = h.tmp / "deploy"
    deploy.mkdir()
    (deploy / "pilot-kratos-admin.sh").write_text("container() { echo c; }\n")
    for name in ("psql",):
        pass
    (h.bin / "docker-stand-in").write_text((h.bin / "docker").read_text())
    (h.bin / "docker-stand-in").chmod(0o755)
    (h.bin / "docker").write_text('#!/bin/sh\n[ "$1" != run ] || exec "$FAKE_BIN/docker-stand-in" "$@"\nexit 0\n')
    extra = {"FBX_DEPLOY_DIR": str(deploy)}
    rc, out, err = h.run(OPS, "backup-list", extra=extra)
    lines = out.splitlines()
    local = [l for l in lines if l.startswith("local")]
    arch = [l for l in lines if l.startswith("archived")]
    if rc != 0 or len(local) != 3 or not all(re.search(r"fbx-a[123]\s+\d+ KB\s+\d{4}-\d{2}-\d{2}$", l) for l in local):
        problems.append(f"backup-list should name each local backup with its size and date: {rc} {lines} {err[-300:]}")
    if len(arch) != 1 or "fbx-gone" not in arch[0] or "1234" not in arch[0]:
        problems.append(f"backup-list should name the archived backup with its bytes: {arch}")
    rc, out, err = h.run(OPS, "health", extra=extra)
    line = [l for l in out.splitlines() if l.startswith("backups")]
    oldest = time.strftime("%Y-%m-%d", time.gmtime(time.time() - 40 * DAY))
    newest = time.strftime("%Y-%m-%d", time.gmtime(time.time() - 1 * DAY))
    if len(line) != 1 or " in 3" not in line[0] or f"oldest {oldest}" not in line[0] or f"newest {newest}" not in line[0]:
        problems.append(f"health should print the backups' total, count, oldest and newest date: {rc} {line} {err[-300:]}")
    if not [l for l in out.splitlines() if l.startswith("disk")]:
        problems.append("health lost its disk line")
    check("the_operator_tool_lists_backups_and_reports_their_size_count_and_dates", problems)


def runbook_restore_commands_fetch_and_verify(tmp):
    problems = []
    text = RUNBOOK.read_text()
    m = re.search(r"```bash restore-archived-backup\n(.*?)```", text, re.S)
    if not m:
        fail("docs/pilot-runbook.md has no ```bash restore-archived-backup block")
    block = m.group(1)
    if "pilot-ops.sh backup-list" not in text:
        problems.append("the runbook does not name pilot-ops.sh backup-list")
    h = Host(tmp / "restore")
    d = h.make_backup("fbx-a1", 40, files=4)
    h.make_backup("fbx-live", 1)
    h.make_backup("fbx-recent", 2)
    original = {p.name: p.read_bytes() for p in d.iterdir()}
    h.run(HOST / "archive.sh", "live", "7", "0", "3", "6", "1000000000", "600")
    if d.exists():
        problems.append("setup: fbx-a1 was not archived")
    dest = h.tmp / "restored"
    dest.mkdir()
    env = {"PATH": str(h.bin), "FAKE_BIN": str(h.bin), "FAKE_DOCKER": str(h.dk), "FAKE_S3": str(h.s3), "FAKE_BUCKET": BUCKET, "name": "fbx-a1", "bucket": BUCKET, "region": "us-west-2", "dest": str(dest), "HOME": str(h.tmp)}
    r = subprocess.run([str(h.bin / "bash"), "-eo", "pipefail", "-c", block], capture_output=True, text=True, env=env, timeout=60, check=False)
    back = dest / "fbx-a1"
    got = {p.name: p.read_bytes() for p in back.iterdir()} if back.is_dir() else {}
    if r.returncode != 0 or got != original:
        problems.append(f"the runbook's commands should bring the directory back byte for byte: {r.returncode} {(r.stdout + r.stderr)[-300:]}")
    if "verified" not in r.stdout.lower():
        problems.append(f"the commands should say the checksum matched: {r.stdout[-200:]}")
    (h.s3 / "objects" / BUCKET / "host-backups" / "fbx-a1.tar.gz").write_bytes(b"damaged")
    shutil.rmtree(back)
    r = subprocess.run([str(h.bin / "bash"), "-eo", "pipefail", "-c", block], capture_output=True, text=True, env=env, timeout=60, check=False)
    if r.returncode == 0 or back.exists():
        problems.append(f"a fetched archive whose checksum differs must fail and unpack nothing: {r.returncode} {(r.stdout + r.stderr)[-200:]}")
    check("the_runbook_fetches_an_archived_backup_and_refuses_one_whose_checksum_differs", problems)


def budget_names_the_bound_and_the_runbook_the_decision(tmp):
    problems = []
    bound = setting("HOST_BACKUP_ARCHIVE_BOUND")
    if bound is None or not 0 < bound <= 1_800_000:
        problems.append(f"fbx-budget should name HOST_BACKUP_ARCHIVE_BOUND in ms, at most half an hour: {bound}")
    rollout = (ROOT / "deploy" / "aws" / "pilot-rollout.sh").read_text()
    if "HOST_BACKUP_ARCHIVE_BOUND" not in rollout:
        problems.append("pilot-rollout.sh does not read HOST_BACKUP_ARCHIVE_BOUND from fbx-budget")
    for setting_line in ("backup_archive_after_days=2", "backup_keep_newest=10", "backup_archive_max_dirs=3", "backup_archive_max_dirs_backlog=6", "backup_backlog_gb=15"):
        if len(re.findall(rf"^{setting_line}$", rollout, re.M)) != 1:
            problems.append(f"pilot-rollout.sh should name {setting_line} once")
    check("the_time_limit_is_in_fbx_budget_and_the_seven_days_are_named_once", problems)


def main():
    for tool in TOOLS[:6]:
        if shutil.which(tool) is None:
            sys.exit(f"FAIL: {tool} is required")
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        for test in (archive_packs_verifies_and_removes, archive_never_touches_young_live_or_replaced_backups, archive_failures_leave_the_directory_alone,
                     archive_follows_the_two_day_and_newest_ten_rule, archive_takes_more_while_the_backups_are_big, archive_goes_on_after_a_download_that_reads_stdin, archive_cannot_delete_from_the_bucket, disk_names_what_fills_the_disk, prune_removes_only_what_nothing_needs,
                     ops_prints_the_backups_and_lists_both_places, runbook_restore_commands_fetch_and_verify,
                     budget_names_the_bound_and_the_runbook_the_decision):
            test(tmp)


if __name__ == "__main__":
    main()
