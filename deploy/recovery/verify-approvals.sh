#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
usage="usage: deploy/recovery/verify-approvals.sh <recovery id> r9-signoff|r11-reopen|no-owners-list|new-incident [--steps <the host's steps.jsonl>] [--r2 <the host's r2.json>] [--after <earlier recovery id> --instance <instance to fence>] (--print | <signature> <signature>)"
for tool in ssh-keygen git python3 sha256sum mktemp sed grep cat; do command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }; done
id="${1:?$usage}"
gate="${2:?$usage}"
shift 2
steps=""
r2=""
after=""
instance=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --steps) steps="${2:?$usage}"; shift 2 ;;
    --r2) r2="${2:?$usage}"; shift 2 ;;
    --after) after="${2:?$usage}"; shift 2 ;;
    --instance) instance="${2:?$usage}"; shift 2 ;;
    *) break ;;
  esac
done
print=0
if [ "${1:-}" = --print ] && [ "$#" = 1 ]; then print=1; elif [ "$#" != 2 ]; then echo "FAIL: two signatures are needed, each by its own key: $usage" >&2; exit 2; fi
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "FAIL: the recovery id is lower-case letters, digits and dashes" >&2; exit 2; }
case "$gate" in r9-signoff | r11-reopen | no-owners-list | new-incident) ;; *) echo "FAIL: $usage" >&2; exit 2 ;; esac
[ -z "$r2" ] || [ "$print" = 1 ] || { echo "FAIL: --r2 is for the witness printing the line; the operator verifies from the record" >&2; exit 2; }
here="$(cd "$(dirname "$0")" && pwd -P)"
repo="$(cd "$here/../.." && pwd -P)"
config="${FBX_PILOT_CONFIG:-$HOME/.config/fbx}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
python3 -I - "$id" "$gate" "$config" "$steps" "$r2" "$after" "$instance" "$(git -C "$repo" rev-parse HEAD)" > "$work/statement" 2> "$work/why" <<'PY' || { echo "FAIL: $(cat "$work/why")" >&2; exit 1; }
import hashlib, json, re, sys
from pathlib import Path
rid, gate, config, steps, r2_file, after, instance, head_commit = sys.argv[1], sys.argv[2], Path(sys.argv[3]), sys.argv[4], sys.argv[5], sys.argv[6], sys.argv[7], sys.argv[8]
STEPS = ("R4.restore_database", "R5.postgres", "R6.catch_up", "R7.verify", "R8.keys_and_sessions", "R8.prove_owners")
def read_steps(required):
    raw = Path(steps).read_bytes()
    lines = [json.loads(l) for l in raw.decode().splitlines() if l.strip()]
    if any(l.get("recovery") != rid for l in lines):
        sys.exit(f"{steps} holds events of another recovery than {rid}")
    for step in required:
        ev = [l for l in lines if l.get("step") == step]
        if not ev or ev[-1].get("event") != "pass":
            sys.exit(f"{step} has not passed in {steps} ({ev[-1].get('event') if ev else 'not run'})")
    head = [l for l in lines if l.get("step") == "R6.catch_up" and l.get("event") == "pass"][-1].get("h_archive") or ""
    if not head:
        sys.exit(f"{steps} records no H_archive")
    return lines, head, hashlib.sha256(raw).hexdigest()
if gate == "new-incident":
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}", after) or not re.fullmatch(r"i-[0-9a-f]{8,17}", instance):
        sys.exit("new-incident needs --after <earlier recovery id> and --instance <the instance to fence>")
    print(f"fbx-recovery-approval-1 recovery={rid} gate=new-incident old={instance} new=- commit={head_commit} head=after:{after} evidence=-")
    sys.exit(0)
if r2_file:
    r2 = json.loads(Path(r2_file).read_text())
    if r2.get("format") != "fbx-recovery-r2-1" or r2.get("recovery") != rid:
        sys.exit(f"{r2_file} is not recovery {rid}'s r2.json")
    if gate not in ("r9-signoff", "r11-reopen") or not steps:
        sys.exit("--r2 prints the r9-signoff or r11-reopen line, with --steps")
    lines, head, evidence = read_steps(STEPS)
    print(f"fbx-recovery-approval-1 recovery={rid} gate={gate} old={r2['old_instance']} new={r2['new_instance']} commit={r2['commit']} head={head} evidence={evidence}")
    sys.exit(0)
path = config / f"recovery-{rid}.jsonl"
if not path.is_file():
    sys.exit(f"{path} is missing: this machine holds no record of recovery {rid} (a witness prints the line with --r2 <the host's r2.json>)")
record = [json.loads(l) for l in path.read_text().splitlines() if l.strip()]
def last(step, event):
    found = [l for l in record if l.get("step") == step and l.get("event") == event]
    return found[-1] if found else None
r1 = last("R1", "pass")
if not r1:
    sys.exit(f"recovery {rid} has no passed R1")
commits = [l["commit"] for l in record if l.get("step") == "R2" and l.get("commit")]
if not commits:
    sys.exit(f"recovery {rid} has not begun R2, so it names no release commit")
old, new, head, evidence = r1["old_instance"], "-", "-", ""
if gate == "no-owners-list" and r1.get("owners_lists") == "0":
    listing = config / f"recovery-{rid}" / "R1-owners.json"
    evidence = hashlib.sha256(listing.read_bytes()).hexdigest() if listing.is_file() else ""
    if evidence != r1.get("owners_evidence"):
        sys.exit(f"{listing} is not the listing R1 recorded")
elif gate == "no-owners-list":
    r2 = last("R2", "pass")
    if not r2 or not steps:
        sys.exit(f"R1 kept {r1.get('owners_lists')} owners lists of {r1.get('old_host')}; a waiver then needs a passed R2 and --steps whose R8 stopped for no list of the recovered journal")
    new = r2["new_instance"]
    lines, head, evidence = read_steps(STEPS[:-1])
    owners = [l for l in lines if l.get("step") == "R8.prove_owners"]
    if not owners or owners[-1].get("event") != "stop" or not str(owners[-1].get("why", "")).startswith("R8: no owners list of the recovered journal"):
        sys.exit(f"R8 did not stop for no owners list of the recovered journal in {steps}; this approval is only for that stop")
    raw = Path(steps).read_bytes().splitlines(keepends=True)
    last = max(n for n, line in enumerate(raw) if line.strip() and json.loads(line).get("step") == "R8.prove_owners" and json.loads(line).get("event") == "stop")
    evidence = hashlib.sha256(b"".join(raw[:last + 1])).hexdigest()
else:
    r2 = last("R2", "pass")
    if not r2:
        sys.exit(f"recovery {rid} has no passed R2")
    new = r2["new_instance"]
    if not steps:
        sys.exit(f"{gate} needs --steps <the new host's /opt/fbx/recovery/{rid}/steps.jsonl, copied into the record folder>")
    lines, head, evidence = read_steps(STEPS)
print(f"fbx-recovery-approval-1 recovery={rid} gate={gate} old={old} new={new} commit={commits[-1]} head={head} evidence={evidence}")
PY
if [ "$print" = 1 ]; then cat "$work/statement"; exit 0; fi
commit="$(sed -nE 's/.* commit=([0-9a-f]{40}) .*/\1/p' "$work/statement")"
[ "$(git -C "$repo" rev-parse HEAD)" = "$commit" ] || { echo "FAIL: the checkout is at $(git -C "$repo" rev-parse HEAD), not the release commit $commit: the signers come from that commit" >&2; exit 1; }
[ -z "$(git -C "$repo" status --porcelain)" ] || { echo "FAIL: the checkout has changes; the signers must be the reviewed commit's" >&2; exit 1; }
git -C "$repo" merge-base --is-ancestor "$commit" origin/main 2> /dev/null || { echo "FAIL: $commit is not on origin/main: the signers must come from a reviewed, merged commit" >&2; exit 1; }
git -C "$repo" show "$commit:deploy/recovery/allowed_signers" > "$work/signers" 2> "$work/why" || { echo "FAIL: $commit holds no deploy/recovery/allowed_signers: $(cat "$work/why")" >&2; exit 1; }
python3 -I - "$work/signers" 2> "$work/why" <<'PY' || { echo "FAIL: deploy/recovery/allowed_signers at $commit: $(cat "$work/why")" >&2; exit 1; }
import re, sys
lines = [l for l in open(sys.argv[1]).read().splitlines() if l.strip()]
problems, keys, principals = [], [], []
for n, line in enumerate(lines, 1):
    parts = line.split()
    if len(parts) != 4:
        problems.append(f"line {n} is not '<principal> <options> ssh-ed25519 <key>'")
        continue
    principal, options, kind, key = parts
    if not re.fullmatch(r"[A-Za-z0-9._@-]+", principal):
        problems.append(f"line {n}: the principal {principal!r} is not one plain name (no wildcards or lists)")
    opts = options.split(",")
    for o in opts:
        if not re.fullmatch(r'namespaces="fbx-recovery"|valid-(before|after)="\d{8}(\d{6})?Z?"', o):
            problems.append(f"line {n}: the option {o!r} is refused (only namespaces=\"fbx-recovery\", valid-before and valid-after; never cert-authority)")
    if 'namespaces="fbx-recovery"' not in opts:
        problems.append(f"line {n} does not restrict the key to namespaces=\"fbx-recovery\"")
    if kind != "ssh-ed25519":
        problems.append(f"line {n}: the key type {kind} is not ssh-ed25519")
    keys.append(key)
    principals.append(principal)
if problems:
    sys.exit("; ".join(problems))
if len(keys) < 2:
    sys.exit(f"it lists {len(keys)} keys; the owner adds the two approvers' keys before any approval counts")
if len(set(keys)) != len(keys):
    sys.exit("a key is listed twice: one key is one approver")
if len(set(principals)) != len(principals):
    sys.exit("a principal is listed twice")
PY
seen=()
for sig in "$1" "$2"; do
  principal="$(ssh-keygen -Y find-principals -s "$sig" -f "$work/signers" 2> "$work/why")" || { echo "FAIL: $sig is by no key the signers list, or by an expired one: $(cat "$work/why")" >&2; exit 1; }
  [ "$(grep -c . <<<"$principal")" = 1 ] || { echo "FAIL: $sig matches more than one principal: $principal" >&2; exit 1; }
  said="$(ssh-keygen -Y verify -f "$work/signers" -I "$principal" -n fbx-recovery -s "$sig" < "$work/statement" 2>&1)" \
    || { echo "FAIL: $sig is not $principal's signature of this statement: $(cat "$work/statement") ($said)" >&2; exit 1; }
  fingerprint="$(sed -nE "s/^Good \"fbx-recovery\" signature for .+ with [A-Z0-9-]+ key (SHA256:[A-Za-z0-9+\/]+)$/\1/p" <<<"$said")"
  [ -n "$fingerprint" ] || { echo "FAIL: ssh-keygen did not name the key of $sig: $said" >&2; exit 1; }
  for earlier in "${seen[@]}"; do
    [ "${earlier#* }" != "$fingerprint" ] || { echo "FAIL: both signatures are by one key ($fingerprint, ${earlier%% *}); this needs two people" >&2; exit 1; }
  done
  seen+=("$principal $fingerprint")
done
echo "PASS: $(cat "$work/statement")"
echo "PASS: approved by ${seen[0]%% *} (${seen[0]#* }) and ${seen[1]%% *} (${seen[1]#* })"
