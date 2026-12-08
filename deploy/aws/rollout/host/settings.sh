set -euo pipefail
echo "T $(date -u +%FT%TZ)"
echo "HOST_ENV_NAMES $(sed -nE 's/^([A-Z0-9_]+)=.*/\1/p' /opt/fbx/host.env | sort | paste -sd, -)"
echo "PHASE_ENV_NAMES $(sed -nE 's/^([A-Z0-9_]+)=.*/\1/p' /opt/fbx/phase-exchange.env | sort | paste -sd, -)"
echo "EXCH_ENV_NAMES $(docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' fbx-exchange-1 | sed -nE 's/^([A-Z0-9_]+)=.*/\1/p' | sort | paste -sd, -)"
for v in FBX_HOLDER FBX_LEASE_MS FBX_LAUNCH_TERMS FBX_FEED_URL FBX_OPEN_REGISTRATION; do
  n=$( { cat /opt/fbx/host.env /opt/fbx/phase-exchange.env; docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' fbx-exchange-1; } | grep -c "^$v=" || true)
  echo "SET $v $n"
done
echo "CADDYFILE_SHA $(sha256sum /opt/fbx/deploy/Caddyfile.pilot | cut -c1-16)"
echo "COMPOSE_SHA $(cd /opt/fbx/deploy && sha256sum compose.yaml compose.identity.yaml compose.invites.yaml compose.cert.yaml compose.pilot.yaml compose.pilot-identity.yaml | cut -c1-16 | paste -sd, -)"
echo "DROPINS $(ls /etc/systemd/system/fbx-pilot.service.d 2>/dev/null | paste -sd, - || true)"
echo "LEASE $(docker exec -u postgres fbx-postgres-1 psql -At -d journal -c 'SELECT epoch || chr(124) || holder || chr(124) || expires_at FROM lease' </dev/null)"
echo "INVITES_SHA $(sha256sum /opt/fbx/invites/invites | cut -c1-16) lines $(grep -c . /opt/fbx/invites/invites || true)"
echo "DF $(df -h / | tail -1)"
