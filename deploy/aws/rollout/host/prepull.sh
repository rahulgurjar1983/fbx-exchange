set -uo pipefail
echo "T0 $(date -u +%FT%T.%3NZ) io $(grep some /proc/pressure/io)"
rc=0
for ref in "$@"; do
  s=$(date +%s.%N)
  docker pull -q "$ref" >/dev/null 2>&1; r=$?
  [ $r = 0 ] || rc=1
  echo "PULL rc=$r $(awk -v a="$(date +%s.%N)" -v b="$s" 'BEGIN{printf "%.1f", a-b}') s $ref present=$(docker images --digests --format '{{.Repository}}@{{.Digest}}' | grep -cF "${ref#*@}")"
done
echo "T1 $(date -u +%FT%T.%3NZ) io $(grep some /proc/pressure/io)"
echo "DF $(df -h / | tail -1)"
exit $rc
