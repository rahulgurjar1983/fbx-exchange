set -euo pipefail
exch_env="$(docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' fbx-exchange-1)"
names() { sed -nE 's/^([A-Z0-9_]+)=.*/\1/p' | sort | paste -sd, -; }
echo "T $(date -u +%FT%TZ)"
echo "HOST_ENV_NAMES $(names < /opt/fbx/host.env)"
echo "PHASE_ENV_NAMES $(names < /opt/fbx/phase-exchange.env)"
echo "EXCH_ENV_NAMES $(names <<<"$exch_env")"
for v in FBX_HOLDER FBX_LEASE_MS FBX_LAUNCH_TERMS FBX_FEED_URL FBX_OPEN_REGISTRATION FBX_ACCOUNT_OPEN_MAX FBX_BOOK_OPEN_MAX FBX_COMPRESSED_SNAPSHOTS; do
  echo "SET $v $(printf '%s\n%s\n%s\n' "$(cat /opt/fbx/host.env)" "$(cat /opt/fbx/phase-exchange.env)" "$exch_env" | grep -c "^$v=" || true)"
done
for v in FBX_ACCOUNT_OPEN_MAX FBX_BOOK_OPEN_MAX FBX_COMPRESSED_SNAPSHOTS; do
  host="$(sed -nE "s/^$v=(.+)$/\1/p" /opt/fbx/host.env | tail -n 1)"
  exch="$(sed -nE "s/^$v=(.+)$/\1/p" <<<"$exch_env" | tail -n 1)"
  echo "VALUE $v ${host:--} ${exch:--}"
done
for f in Caddyfile.pilot compose.yaml compose.identity.yaml compose.invites.yaml compose.cert.yaml compose.pilot.yaml compose.pilot-identity.yaml kratos/kratos.yml; do
  echo "FILE_SHA ${f##*/} $(sha256sum "/opt/fbx/deploy/$f" | cut -c1-16)"
done
echo "FILE_SHA invites $(sha256sum /opt/fbx/invites/invites | cut -c1-16)"
dropins=""
if [ -d /etc/systemd/system/fbx-pilot.service.d ]; then dropins="$(find /etc/systemd/system/fbx-pilot.service.d -mindepth 1 -maxdepth 1 -printf '%f\n' | sort | paste -sd, -)"; fi
echo "DROPINS ${dropins:-none}"
echo "LEASE $(docker exec -u postgres fbx-postgres-1 psql -X -At -v ON_ERROR_STOP=1 -d journal -c 'SELECT epoch || chr(124) || holder || chr(124) || expires_at FROM lease' </dev/null)"
echo DONE
