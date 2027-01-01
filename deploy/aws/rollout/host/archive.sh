set -euo pipefail
set +e
id="${1:-}"
days="${2:-}"
keep="${3:-}"
normal="${4:-}"
backlog="${5:-}"
backlog_kb="${6:-}"
bound="${7:-}"
root="${FBX_BACKUP_DIR:-/var/backups}"
envfile="${FBX_HOST_ENV:-/opt/fbx/host.env}"
prefix=host-backups
cli="${FBX_AWS_CLI_IMAGE:-public.ecr.aws/aws-cli/aws-cli:2.22.0}"
work=""
finish() {
  [ -z "$work" ] || rm -rf "$work"
  echo DONE
  exit 0
}
skip() {
  echo "ARCHIVE skipped: $*"
  finish
}
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ && "$days" =~ ^[0-9]+$ && "$keep" =~ ^[0-9]+$ && "$normal" =~ ^[0-9]+$ && "$backlog" =~ ^[0-9]+$ && "$backlog_kb" =~ ^[0-9]+$ && "$bound" =~ ^[0-9]+$ ]] || skip "bad arguments"
bucket="$(sed -nE 's/^FBX_DATABASE_BACKUP_BUCKET=(.+)$/\1/p' "$envfile" 2>/dev/null | head -n 1)"
region="$(sed -nE 's/^FBX_DATABASE_BACKUP_REGION=(.+)$/\1/p' "$envfile" 2>/dev/null | head -n 1)"
[ -n "$bucket" ] && [ -n "$region" ] || skip "the host names no backup bucket and region"
[ "$bound" -gt 0 ] || skip "no time limit left"
work="$(mktemp -d)"
start="$(date +%s)"
limit=$((start - days * 86400))

ship_script="$(cat <<'EOS'
name="$1"; bucket="$2"; region="$3"; root="$4"; work="$5"
rm -f "$work/a" "$work/b"
mkfifo "$work/a" "$work/b"
sha256sum < "$work/a" | cut -c1-64 > "$work/up.sha" &
wc -c < "$work/b" > "$work/up.bytes" &
nice -n 19 ionice -c 3 tar -C "$root" -cf - "$name" | nice -n 19 ionice -c 3 gzip -n -6 | tee "$work/a" "$work/b" | nice -n 19 ionice -c 3 docker run --rm -i "$cli" s3 cp - "s3://$bucket/$prefix/$name.tar.gz" --region "$region" 2> "$work/aws.err"
rc=$?
wait
exit "$rc"
EOS
)"
fetch_script="$(cat <<'EOS'
name="$1"; bucket="$2"; region="$3"; work="$4"
rm -f "$work/c"
mkfifo "$work/c"
wc -c < "$work/c" > "$work/down.bytes" &
nice -n 19 ionice -c 3 docker run --rm -i "$cli" s3 cp "s3://$bucket/$prefix/$name.tar.gz" - --region "$region" 2> "$work/aws.err" | tee "$work/c" | sha256sum | cut -c1-64 > "$work/down.sha"
rc=$?
wait
exit "$rc"
EOS
)"
export prefix cli

rows="$(for d in "$root"/fbx-*; do
  { [ -d "$d" ] && [ ! -L "$d" ]; } || continue
  newest="$(find "$d" -type f -printf '%T@\n' | sort -n | tail -n 1)"
  newest="${newest%.*}"
  [ -n "$newest" ] || newest="$(stat -c %Y "$d")"
  echo "$newest ${d##*/}"
done | sort -n)"
total_kb=0
for d in "$root"/fbx-*; do
  { [ -d "$d" ] && [ ! -L "$d" ]; } || continue
  total_kb=$((total_kb + $(du -sk "$d" | cut -f1)))
done
max="$normal"
[ "$total_kb" -le "$backlog_kb" ] || max="$backlog"
newest_names=" "
if [ "$keep" -gt 0 ]; then
  while read -r _ name; do newest_names="$newest_names$name "; done < <(tail -n "$keep" <<<"$rows")
fi
replaced=""
while read -r _ name; do
  [ -n "$name" ] || continue
  [ "$name" = "fbx-$id" ] || replaced="$name"
done <<<"$rows"

permission='AccessDenied|not authorized|Forbidden|UnauthorizedOperation|InvalidAccessKeyId|ExpiredToken|Unable to locate credentials|(^|[^0-9])403([^0-9]|$)'
free_before="$(df -Pk "$root" | awk 'NR == 2 {print $4}')"
todo=""
while read -r newest name; do
  [ -n "$name" ] || continue
  [ "$newest" -lt "$limit" ] || continue
  [ "$name" != "fbx-$id" ] && [ "$name" != "$replaced" ] || continue
  case "$newest_names" in *" $name "*) continue ;; esac
  [[ "$name" =~ ^fbx-[A-Za-z0-9._-]+$ ]] || continue
  todo="$todo$newest $name"$'\n'
done <<<"$rows"
qualify="$(grep -c . <<<"$todo")"
done_count=0
if [ "$qualify" -gt 0 ]; then
  heavy_start archive skip || skip "$HEAVY_REASON"
fi
while read -r newest name <&3; do
  [ -n "$name" ] || continue
  [ "$done_count" -lt "$max" ] || break
  heavy_between archive skip || { echo "ARCHIVE skipped: $HEAVY_REASON"; break; }
  left=$((bound - ($(date +%s) - start)))
  if [ "$left" -le 0 ]; then
    echo "ARCHIVE skipped: the time limit of $bound s is used up"
    break
  fi
  rc=0
  timeout -k 5 "$left" bash -o pipefail -c "$ship_script" _ "$name" "$bucket" "$region" "$root" "$work" < /dev/null || rc=$?
  if [ "$rc" != 0 ]; then
    if [ "$rc" = 124 ] || [ "$rc" = 137 ]; then echo "ARCHIVE fail $name: the time limit of $bound s ran out while packing; the directory stays"
    elif grep -qE "$permission" "$work/aws.err" 2>/dev/null; then echo "ARCHIVE skipped: no permission to put under $prefix/ ($(tail -n 1 "$work/aws.err"))"
    else echo "ARCHIVE fail $name: the upload failed ($(tail -n 1 "$work/aws.err" 2>/dev/null)); the directory stays"; fi
    break
  fi
  sha="$(cat "$work/up.sha" 2>/dev/null)"
  bytes="$(tr -d ' \n' < "$work/up.bytes" 2>/dev/null)"
  if ! [[ "$sha" =~ ^[0-9a-f]{64}$ && "$bytes" =~ ^[1-9][0-9]*$ ]]; then
    echo "ARCHIVE fail $name: no local checksum or size was taken; the directory stays"
    break
  fi
  left=$((bound - ($(date +%s) - start)))
  rc=0
  if [ "$left" -gt 0 ]; then
    timeout -k 5 "$left" bash -o pipefail -c "$fetch_script" _ "$name" "$bucket" "$region" "$work" < /dev/null || rc=$?
  else
    rc=124
  fi
  if [ "$rc" != 0 ]; then
    if grep -qE "$permission" "$work/aws.err" 2>/dev/null; then echo "ARCHIVE skipped: no permission to read back under $prefix/ ($(tail -n 1 "$work/aws.err"))"
    else echo "ARCHIVE fail $name: the read-back failed ($(tail -n 1 "$work/aws.err" 2>/dev/null)); the directory stays"; fi
    break
  fi
  back_sha="$(cat "$work/down.sha" 2>/dev/null)"
  back_bytes="$(tr -d ' \n' < "$work/down.bytes" 2>/dev/null)"
  if [ "$back_sha" != "$sha" ] || [ "$back_bytes" != "$bytes" ]; then
    echo "ARCHIVE fail $name: the read-back differs (sent $bytes bytes $sha, got ${back_bytes:-none} bytes ${back_sha:-none}); the directory stays"
    break
  fi
  files="$(find "$root/$name" -type f | wc -l | tr -d ' ')"
  manifest="{\"name\":\"$name\",\"compression\":\"gzip\",\"bytes\":$bytes,\"sha256\":\"$sha\",\"files\":$files,\"uploaded_at\":\"$(date -u +%FT%TZ)\",\"rollout\":\"$id\"}"
  if ! printf '%s\n' "$manifest" | nice -n 19 ionice -c 3 docker run --rm -i "$cli" s3 cp - "s3://$bucket/$prefix/$name.manifest.json" --region "$region" 2> "$work/aws.err"; then
    echo "ARCHIVE fail $name: the manifest was not written ($(tail -n 1 "$work/aws.err")); the directory stays"
    break
  fi
  if [ -d "$root/$name" ] && [ ! -L "$root/$name" ] && rm -rf -- "${root:?}/$name"; then
    echo "ARCHIVE removed $name bytes $bytes sha256 $sha files $files"
    done_count=$((done_count + 1))
  else
    echo "ARCHIVE fail $name: the local directory could not be removed"
    break
  fi
done 3<<<"$todo"
[ "$done_count" -gt 0 ] || echo "ARCHIVE none moved"
free_after="$(df -Pk "$root" | awk 'NR == 2 {print $4}')"
echo "ARCHIVE done: $done_count archived, $((qualify - done_count)) left that qualify, free $free_before KB before, $free_after KB after"
finish
