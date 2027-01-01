set -euo pipefail
set +e
envfile="${FBX_HOST_ENV:-/opt/fbx/host.env}"
day_s=86400
keep=" "
removed=0
kept=0
finish() {
  echo "PRUNE removed $removed kept $kept"
  echo DONE
  exit 0
}
short() { docker image inspect -f '{{.Id}}' "$1" 2>/dev/null | sed 's/^sha256://' | cut -c1-12; }
epoch() { date -u -d "$1" +%s 2>/dev/null; }
heavy_start prune skip || { echo "PRUNE skipped: $HEAVY_REASON"; finish; }
before="$(df -Pk / | awk 'NR == 2 {print $4}')"
rows="$(docker image ls --digests --format '{{.ID}}|{{.Repository}}|{{.Tag}}|{{.Digest}}' 2>/dev/null)" || { echo "PRUNE warn the image list failed"; finish; }
containers="$(docker ps -a -q 2>/dev/null)" || { echo "PRUNE warn the container list failed"; finish; }
if [ -n "$containers" ]; then
  mapfile -t ids <<<"$containers"
  used="$(docker inspect -f '{{.Image}}' "${ids[@]}" 2>/dev/null)" || { echo "PRUNE warn the containers' images could not be read"; finish; }
  for image in $used; do
    image="${image#sha256:}"
    keep="$keep${image:0:12} "
  done
fi
refs=("$@")
if [ -r "$envfile" ]; then
  while IFS= read -r ref; do refs+=("$ref"); done < <(sed -nE 's/^FBX_[A-Z0-9_]*_IMAGE=(.+)$/\1/p' "$envfile")
fi
for ref in "${refs[@]}"; do
  id="$(short "$ref")"
  [ -z "$id" ] || keep="$keep$id "
done
now="$(date +%s)"
while IFS='|' read -r id repo tag digest; do
  [ -n "$id" ] || continue
  case "$keep" in *" $id "*) kept=$((kept + 1)); continue ;; esac
  times="$(docker image inspect -f '{{.Metadata.LastTagTime}} {{.Created}}' "$id" 2>/dev/null)" || { kept=$((kept + 1)); continue; }
  newest=""
  read -ra stamps <<<"$times"
  for t in "${stamps[@]}"; do
    e="$(epoch "$t")" || continue
    if [ -z "$newest" ] || [ "$e" -gt "$newest" ]; then newest="$e"; fi
  done
  if [ -z "$newest" ] || [ $((now - newest)) -lt "$day_s" ]; then kept=$((kept + 1)); continue; fi
  if [ "$tag" != "<none>" ]; then target="$repo:$tag"; elif [ "$digest" != "<none>" ]; then target="$repo@$digest"; else target="$id"; fi
  heavy_between prune skip || { echo "PRUNE skipped: $HEAVY_REASON"; break; }
  if heavy_idle docker rmi "$target" >/dev/null 2>&1; then
    removed=$((removed + 1))
    echo "PRUNE gone $target"
  else
    kept=$((kept + 1))
    echo "PRUNE warn $target could not be removed"
  fi
done <<<"$rows"
after="$(df -Pk / | awk 'NR == 2 {print $4}')"
echo "PRUNE free before $before KB after $after KB"
finish
