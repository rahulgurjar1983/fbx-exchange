set -euo pipefail
heavy_start prepull stop
echo "T0 $(date -u +%FT%T.%3NZ) io $(grep some /proc/pressure/io)"
rc=0
for ref in "$@"; do
  s=$(date +%s.%N)
  r=0
  heavy prepull stop docker pull -q "$ref" >/dev/null 2>&1 || r=$?
  [ "$r" = 0 ] || rc=1
  have="$(docker images --digests --format '{{.Repository}}@{{.Digest}}')"
  echo "PULL rc=$r $(awk -v a="$(date +%s.%N)" -v b="$s" 'BEGIN{printf "%.1f", a-b}') s $ref present=$(grep -cF "${ref#*@}" <<<"$have" || true)"
done
echo "T1 $(date -u +%FT%T.%3NZ) io $(grep some /proc/pressure/io)"
echo "DF $(df -h / | tail -1)"
[ "$rc" = 0 ] || exit 1
echo DONE
