#!/bin/sh
set -eu
export MC_HOST_local="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@minio:9000"
bound="${FBX_MC_BOUND_S:-30}"
exec 3>&2
mc() {
  started="$(date +%s)"
  if timeout "$bound" mc "$@"; then rc=0; else rc=$?; fi
  if [ "$rc" = 124 ]; then
    echo "storage: mc $1 $2 $3 did not answer within $bound s" >&3
    exit 1
  fi
  echo "storage: mc $1 $2 $3 took $(( $(date +%s) - started )) s" >&3
  return "$rc"
}
grouped() {
  printf '%s' "$1" | grep -q '"memberOf":\[[^]]'
}
mc admin policy create local fbx-journal /etc/fbx/journal-policy.json >/dev/null
if info="$(mc admin user info local fbx-exchange --json 2>&1)"; then
  if grouped "$info"; then
    echo "storage: fbx-exchange is in a group, whose policies it would hold too; take it out first" >&2
    exit 1
  fi
elif ! printf '%s' "$info" | grep -qi 'does not exist'; then
  echo "storage: fbx-exchange could not be read; changing nothing" >&2
  exit 1
fi
printf '%s\n' "$FBX_S3_SECRET" | mc admin user add local fbx-exchange >/dev/null
info="$(mc admin user info local fbx-exchange --json)"
held="$(printf '%s' "$info" | sed -n 's/.*"policyName":"\([^"]*\)".*/\1/p' | tr , ' ')"
for policy in $held; do
  [ "$policy" = fbx-journal ] || mc admin policy detach local "$policy" --user fbx-exchange >/dev/null
done
case " $held " in
  *" fbx-journal "*) ;;
  *) mc admin policy attach local fbx-journal --user fbx-exchange >/dev/null ;;
esac
info="$(mc admin user info local fbx-exchange --json)"
if grouped "$info" || ! printf '%s' "$info" | grep -q '"policyName":"fbx-journal"'; then
  echo "storage: fbx-exchange holds more than policy fbx-journal" >&2
  exit 1
fi
echo "storage: user fbx-exchange holds only policy fbx-journal"
