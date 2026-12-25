set -euo pipefail
usage="usage: lock.sh take|drop <owner>"
mode="${1:?$usage}"
owner="${2:?$usage}"
[ "$#" = 2 ] && [[ "$owner" =~ ^[a-z0-9][a-z0-9-]{0,63}$ ]] || { echo "$usage" >&2; exit 1; }
lock=/opt/fbx/release.lock
held() { if [ -f "$lock" ]; then cat "$lock"; fi; }
case "$mode" in
  take)
    mkdir -p "${lock%/*}"
    if ( set -o noclobber; printf '%s %s\n' "$owner" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" > "$lock" ) 2>/dev/null; then
      echo "LOCK taken $owner"
    elif [ "$(held | cut -d' ' -f1)" = "$owner" ]; then
      echo "LOCK held $owner"
    else
      echo "LOCK refused: $lock is held by $(held); a full rollout or another page release is open" >&2
      exit 1
    fi
    ;;
  drop)
    if [ ! -f "$lock" ]; then
      echo "LOCK none"
    elif [ "$(held | cut -d' ' -f1)" = "$owner" ]; then
      rm -f "$lock"
      echo "LOCK dropped $owner"
    else
      echo "LOCK refused: $lock is held by $(held), not $owner" >&2
      exit 1
    fi
    ;;
  *) echo "$usage" >&2; exit 1 ;;
esac
echo DONE
