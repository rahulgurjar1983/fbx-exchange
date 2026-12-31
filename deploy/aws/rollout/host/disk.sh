set -euo pipefail
root="${FBX_BACKUP_DIR:-/var/backups}"
echo "DISK_AVAIL_KB $(df -Pk / | awk 'NR == 2 {print $4}')"
count=0
kb=0
for d in "$root"/fbx-*; do
  { [ -d "$d" ] && [ ! -L "$d" ]; } || continue
  count=$((count + 1))
  kb=$((kb + $(du -sk "$d" | cut -f1)))
done
echo "BACKUPS_KB $kb COUNT $count"
if out="$(docker system df --format '{{.Type}}|{{.Size}}|{{.TotalCount}}' 2>/dev/null)"; then
  awk -F'|' '$1 == "Images" {
    n = $2 + 0; u = $2; sub(/^[0-9.]+/, "", u)
    f = (u == "TB") ? 1000000000 : (u == "GB") ? 1000000 : (u == "MB") ? 1000 : (u == "kB" || u == "KB") ? 1 : 0.001
    printf "IMAGES_KB %.0f COUNT %d\n", n * f, $3
  }' <<<"$out"
else
  echo "IMAGES_KB unknown COUNT unknown"
fi
echo DONE
