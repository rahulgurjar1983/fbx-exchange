set -euo pipefail
id="${1:?usage: facts.sh <rollout id>}"
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "the rollout id is lower-case letters, digits and dashes" >&2; exit 1; }
log="/var/tmp/fbx-$id/watch.log"
exch=fbx-exchange-1
pgq() { docker exec -u postgres fbx-postgres-1 psql -X -At -v ON_ERROR_STOP=1 -d "$1" -c "$2" </dev/null; }
echo "FACT exchange_restarts $(docker inspect -f '{{.RestartCount}}' "$exch")"
echo "FACT exchange_started $(docker inspect -f '{{.State.StartedAt}}' "$exch")"
if [ -f "$log" ] && grep -q 'WATCH end' "$log"; then echo "FACT watch_done 1"; else echo "FACT watch_done 0"; fi
if [ -f "$log" ]; then
  python3 -I - "$log" <<'PY'
import re, sys
from datetime import datetime
def when(text):
    m = re.fullmatch(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(?:\.(\d+))?Z", text)
    return datetime.strptime(m.group(1), "%Y-%m-%dT%H:%M:%S").timestamp() + float("0." + (m.group(2) or "0")) if m else None
armed = None
found = None
for line in open(sys.argv[1]).read().splitlines():
    a = re.match(r"\S+ WATCH armed; .*exchange started=([^; ]+)", line)
    if a:
        armed = a.group(1)
        found = None
        continue
    m = re.match(r"(\S+) FIRST markets 200 \(exchange .*started=(\S+) ", line)
    if found is None and m and armed is not None and m.group(2) != armed and when(m.group(1)) and when(m.group(2)):
        found = (when(m.group(1)) - when(m.group(2)), m.group(2))
if found:
    print(f"FACT serve_seconds {found[0]:.2f}")
    print(f"FACT serve_started {found[1]}")
PY
fi
tcp="$(docker exec "$exch" cat /proc/net/tcp /proc/net/tcp6)"
listeners="$(python3 -I -c '
import ipaddress, sys
found = set()
for line in sys.stdin.read().splitlines():
    f = line.split()
    if len(f) < 4 or f[0] == "sl" or f[3] != "0A" or f[1].startswith("0B00007F:"):
        continue
    addr, port = f[1].split(":")
    raw = bytes.fromhex(addr)
    if len(raw) == 4:
        ip = ipaddress.IPv4Address(raw[::-1])
    else:
        ip = ipaddress.IPv6Address(b"".join(raw[i:i + 4][::-1] for i in range(0, 16, 4)))
        ip = ip.ipv4_mapped or ip
    found.add(("*" if ip.is_unspecified else str(ip)) + ":" + str(int(port, 16)))
print(",".join(sorted(found)))
' <<<"$tcp")"
echo "FACT listeners $listeners"
env="$(docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$exch")"
settings="$(sed -nE 's/^(FBX_[A-Z]+_LISTEN)=.*/\1/p' <<<"$env" | paste -sd, -)"
echo "FACT listen_settings ${settings:-none}"
open="$(sed -nE 's/^FBX_OPEN_REGISTRATION=(.*)$/\1/p' <<<"$env")"
echo "FACT open_registration ${open:-unset}"
compressed="$(sed -nE 's/^FBX_COMPRESSED_SNAPSHOTS=(.*)$/\1/p' <<<"$env")"
echo "FACT compressed_snapshots ${compressed:-unset}"
pruned="$(sed -nE 's/^FBX_PRUNED_SNAPSHOTS=(.*)$/\1/p' <<<"$env")"
echo "FACT pruned_snapshots ${pruned:-unset}"
position="$(sed -nE 's/^FBX_BACKUP_POSITION=(.*)$/\1/p' <<<"$env")"
echo "FACT backup_position ${position:-verifier}"
newest="$(pgq journal "SELECT line::jsonb->'body'->>'format' FROM journal WHERE kind = 'snapshot' ORDER BY seq DESC LIMIT 1")"
echo "FACT newest_snapshot_format ${newest:-none}"
echo "FACT lease $(pgq journal 'SELECT epoch || chr(124) || holder FROM lease')"
echo "FACT identity_migrations $(pgq identity 'SELECT string_agg(version::text, chr(44) ORDER BY version) FROM refinery_schema_history')"
exlog="$(docker logs "$exch" 2>&1)"
inlog="$(docker logs fbx-install-1 2>&1)"
echo "FACT exchange_listening $(sed -nE 's/^listening (.*)$/\1/p' <<<"$exlog" | paste -sd, -)"
echo "FACT migrations_applied $(grep -c 'migrations applied' <<<"$inlog" || true)"
echo "FACT sqlstate_25p04 $(printf '%s\n%s\n' "$exlog" "$inlog" | grep -c '25P04' || true)"
sed -nE 's/^(FBX_[A-Z0-9_]*_IMAGE=.*)$/FACT image \1/p' /opt/fbx/host.env
images="$(sed -nE 's/^FBX_[A-Z0-9_]*_IMAGE=(.*)$/\1/p' /opt/fbx/host.env)"
for c in $(docker ps --format '{{.Names}}'); do
  ref="$(docker inspect -f '{{.Config.Image}}' "$c")"
  [ -n "$ref" ] || continue
  if ! grep -qxF -- "$ref" <<<"$images" && [ "$c" != fbx-postgres-1 ]; then continue; fi
  have="$(docker inspect -f '{{.Image}}' "$c")"
  want="$(docker image inspect -f '{{.Id}}' "$ref" 2>/dev/null || true)"
  if [ -n "$have" ] && [ "$have" = "$want" ]; then same=yes; else same=no; fi
  echo "FACT running $c $ref $same"
done
echo DONE
