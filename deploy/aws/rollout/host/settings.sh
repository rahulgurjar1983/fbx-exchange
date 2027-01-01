set -euo pipefail
exch_env="$(docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' fbx-exchange-1)"
names() { sed -nE 's/^([A-Z0-9_]+)=.*/\1/p' | sort | paste -sd, -; }
echo "T $(date -u +%FT%TZ)"
echo "HOST_ENV_NAMES $(names < /opt/fbx/host.env)"
echo "PHASE_ENV_NAMES $(names < /opt/fbx/phase-exchange.env)"
echo "EXCH_ENV_NAMES $(names <<<"$exch_env")"
for v in FBX_HOLDER FBX_LEASE_MS FBX_LAUNCH_TERMS FBX_FEED_URL FBX_OPEN_REGISTRATION FBX_ACCOUNT_OPEN_MAX FBX_BOOK_OPEN_MAX FBX_ACCOUNT_ORDER_MAX FBX_ORDER_WINDOW FBX_COMPRESSED_SNAPSHOTS FBX_PRUNED_SNAPSHOTS FBX_POSTGRES_IMAGE FBX_DATABASE_BACKUP_BUCKET FBX_DATABASE_BACKUP_REGION FBX_DATABASE_BACKUP_ENDPOINT FBX_DATA_DIR; do
  echo "SET $v $(printf '%s\n%s\n%s\n' "$(cat /opt/fbx/host.env)" "$(cat /opt/fbx/phase-exchange.env)" "$exch_env" | grep -c "^$v=" || true)"
done
for v in FBX_ACCOUNT_OPEN_MAX FBX_BOOK_OPEN_MAX FBX_ACCOUNT_ORDER_MAX FBX_ORDER_WINDOW FBX_COMPRESSED_SNAPSHOTS FBX_PRUNED_SNAPSHOTS FBX_FORMAT3_SWITCH FBX_FORMAT2_STEP; do
  host="$(sed -nE "s/^$v=(.+)$/\1/p" /opt/fbx/host.env | tail -n 1)"
  exch="$(sed -nE "s/^$v=(.+)$/\1/p" <<<"$exch_env" | tail -n 1)"
  echo "VALUE $v ${host:--} ${exch:--}"
done
for v in FBX_HOLDER FBX_LEASE_MS FBX_LAUNCH_TERMS FBX_FEED_URL FBX_OPEN_REGISTRATION FBX_ACCOUNT_OPEN_MAX FBX_BOOK_OPEN_MAX FBX_ACCOUNT_ORDER_MAX FBX_ORDER_WINDOW FBX_COMPRESSED_SNAPSHOTS FBX_PRUNED_SNAPSHOTS FBX_POSTGRES_IMAGE FBX_DATABASE_BACKUP_BUCKET FBX_DATABASE_BACKUP_REGION FBX_DATABASE_BACKUP_ENDPOINT FBX_DATA_DIR FBX_ARCHIVE_EXPIRY_DAYS; do
  host="$(sed -nE "s/^$v=(.*)$/\1/p" /opt/fbx/host.env | tail -n 1)"
  phase="$(sed -nE "s/^$v=(.*)$/\1/p" /opt/fbx/phase-exchange.env | tail -n 1)"
  exch="$(sed -nE "s/^$v=(.*)$/\1/p" <<<"$exch_env" | tail -n 1)"
  echo "VALUE_HOST $v ${host--}"
  echo "VALUE_PHASE $v ${phase--}"
  echo "VALUE_EXCH $v ${exch--}"
done
echo "UNIT_EXECSTART $(systemctl show -p ExecStart --value fbx-pilot 2>/dev/null || echo -)"
for f in Caddyfile.pilot compose.yaml compose.identity.yaml compose.invites.yaml compose.cert.yaml compose.pilot.yaml compose.pilot-identity.yaml compose.backup.yaml compose.pilot-backup.yaml kratos/kratos.yml; do
  path="/opt/fbx/deploy/$f"; sha=-
  [ ! -f "$path" ] || sha="$(sha256sum "$path" | cut -c1-16)"
  echo "FILE_SHA ${f##*/} $sha"
done
echo "FILE_SHA invites $(sha256sum /opt/fbx/invites/invites | cut -c1-16)"
sha=-; [ ! -f /etc/systemd/system/fbx-pilot.service ] || sha="$(sha256sum /etc/systemd/system/fbx-pilot.service | cut -c1-16)"
echo "FILE_SHA fbx-pilot.service $sha"
dropins=""
if [ -d /etc/systemd/system/fbx-pilot.service.d ]; then dropins="$(find /etc/systemd/system/fbx-pilot.service.d -mindepth 1 -maxdepth 1 -printf '%f\n' | sort | paste -sd, -)"; fi
echo "DROPINS ${dropins:-none}"
echo "LEASE $(docker exec -u postgres fbx-postgres-1 psql -X -At -v ON_ERROR_STOP=1 -d journal -c 'SELECT epoch || chr(124) || holder || chr(124) || expires_at FROM lease' </dev/null)"
echo DONE
