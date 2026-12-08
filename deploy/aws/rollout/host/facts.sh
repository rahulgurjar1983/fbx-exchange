set -uo pipefail
id="${1:?usage: facts.sh <rollout id>}"
log="/var/tmp/fbx-$id/watch.log"
exch=fbx-exchange-1
env_of() { docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$exch"; }
echo "FACT exchange_restarts $(docker inspect -f '{{.RestartCount}}' "$exch")"
echo "FACT exchange_started $(docker inspect -f '{{.State.StartedAt}}' "$exch")"
if grep -q 'WATCH end' "$log" 2>/dev/null; then echo "FACT watch_done 1"; else echo "FACT watch_done 0"; fi
python3 -I - "$log" <<'PY'
import re, sys
from datetime import datetime
def when(text):
    m = re.fullmatch(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(?:\.(\d+))?Z", text)
    return datetime.strptime(m.group(1), "%Y-%m-%dT%H:%M:%S").timestamp() + float("0." + (m.group(2) or "0")) if m else None
try:
    lines = open(sys.argv[1]).read().splitlines()
except OSError:
    sys.exit(0)
for line in lines:
    m = re.match(r"(\S+) FIRST markets 200 \(exchange .*started=(\S+) ", line)
    if m and when(m.group(1)) and when(m.group(2)):
        print(f"FACT serve_seconds {when(m.group(1)) - when(m.group(2)):.2f}")
PY
tcp="$(docker exec "$exch" cat /proc/net/tcp /proc/net/tcp6 2>/dev/null)"
ports="$(python3 -I -c '
import sys
found = set()
for line in sys.stdin.read().splitlines()[1:]:
    f = line.split()
    if len(f) > 3 and f[3] == "0A" and not f[1].startswith("0B00007F:"):
        found.add(int(f[1].split(":")[1], 16))
print(",".join(str(p) for p in sorted(found)))
' <<<"$tcp")"
echo "FACT listen_ports ${ports:-none}"
settings="$(env_of | sed -nE 's/^(FBX_[A-Z]+_LISTEN)=.*/\1/p' | paste -sd, -)"
echo "FACT listen_settings ${settings:-none}"
open="$(env_of | sed -nE 's/^FBX_OPEN_REGISTRATION=(.*)$/\1/p')"
echo "FACT open_registration ${open:-unset}"
echo "FACT lease $(docker exec -u postgres fbx-postgres-1 psql -X -At -d journal -c 'SELECT epoch || chr(124) || holder FROM lease' </dev/null)"
echo "FACT identity_migrations $(docker exec -u postgres fbx-postgres-1 psql -X -At -d identity -c 'SELECT string_agg(version::text, chr(44) ORDER BY version) FROM refinery_schema_history' </dev/null)"
sed -nE 's/^(FBX_(EXCHANGE|MINIO|CHRONY|FRONT)_IMAGE=.*)$/FACT image \1/p' /opt/fbx/host.env
