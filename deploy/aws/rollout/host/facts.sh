set -euo pipefail
id="${1:?usage: facts.sh <rollout id>}"
[[ "$id" =~ ^[a-z0-9][a-z0-9-]{0,39}$ ]] || { echo "the rollout id is lower-case letters, digits and dashes" >&2; exit 1; }
journal_exclude_dump
log="/var/tmp/fbx-$id/watch.log"
exch=fbx-exchange-1
pgq() { docker exec -u postgres fbx-postgres-1 psql -X -At -v ON_ERROR_STOP=1 -d "$1" -c "$2" </dev/null; }
observed="$(date -u +%FT%T.%NZ)"
read -r exchange_id restarts started <<<"$(docker inspect -f '{{.Id}} {{.RestartCount}} {{.State.StartedAt}}' "$exch")"
echo "FACT exchange_id $exchange_id"
echo "FACT exchange_observed $observed"
echo "FACT exchange_restarts $restarts"
echo "FACT exchange_started $started"
echo "FACT exchange_config $({ docker inspect -f '{{.Config.Image}}' "$exch"; docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$exch" | sort; } | sha256sum | cut -c1-16)"
for c in fbx-postgres-1 fbx-kratos-1; do echo "FACT started $c $(docker inspect -f '{{.State.StartedAt}}' "$c")"; done
echo "FACT visitor_counter $(systemctl show -p ActiveState --value fbx-visitor-count 2>/dev/null || echo unread)"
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
newest="$(journal_read snapshot_format)"
echo "FACT newest_snapshot_format ${newest:-none}"
echo "FACT lease $(pgq journal 'SELECT epoch || chr(124) || holder FROM lease')"
starts="$(journal_read starts)"
if [ -n "$starts" ] && [ "$(printf '%s\n' "$starts" | wc -l)" -gt "$FBX_ROLLOUT_JOURNAL_ROWS" ]; then
  echo "FAIL: rollout generation starts exceeded the indexed evidence budget" >&2
  exit 1
fi
newest="$(journal_read generation)"
rules="$(python3 -I -c '
import json, re, sys
MAINNET_RAILS = {"BTC/bitcoin", "ETH/ethereum", "USDT/ethereum"}
REHEARSAL_SETS = ({"BTC/bitcoin-testnet4", "ETH/ethereum-sepolia", "USDT/ethereum-sepolia"}, {"BTC/bitcoin-regtest", "ETH/ethereum-anvil", "USDT/ethereum-anvil"})
def pilot(rails, pilot_rules):
    named = {r["rail"] for r in (rails if isinstance(rails, list) else []) if isinstance(r, dict) and isinstance(r.get("rail"), str)}
    names = {r.get("rail") for r in rails if isinstance(r, dict)} if isinstance(rails, list) else set()
    rehearsal = isinstance(rails, list) and len(names) == len(rails) and names in REHEARSAL_SETS and pilot_rules is True
    return any(rail in MAINNET_RAILS for rail in named) or rehearsal
found = {}
for row in sys.stdin.read().splitlines():
    if not row:
        continue
    gen, _, line = row.partition("\t")
    try:
        record = json.loads(line)
    except ValueError:
        record = None
    body = record.get("body") if isinstance(record, dict) else None
    kind = record.get("kind") if isinstance(record, dict) else None
    rules = "unknown"
    if gen in found:
        found[gen] = rules
        continue
    if re.fullmatch("[0-9a-f]{32}", gen) and isinstance(body, dict) and record.get("gen") == gen:
        if kind == "launch":
            rules = "pilot" if pilot(body.get("rails"), body.get("pilot_rules")) else "test"
        elif kind == "format_upgrade":
            rules = "pilot" if pilot(body.get("rails"), None) else "test"
        elif kind == "region_loss_recovery":
            rules = found.get(body.get("parent_gen"), "unknown")
    found[gen] = rules
newest = sys.argv[1]
if newest and newest not in found:
    found[newest] = "unknown"
print(",".join(f"{gen}:{rules}" for gen, rules in found.items()))
' "$newest" <<<"$starts")"
echo "FACT journal_rules $rules"
pilots="$(tr ',' '\n' <<<"$rules" | sed -nE "s/^([0-9a-f]{32}):pilot$/'\1'/p" | paste -sd, -)"
count=0
if [ -n "$pilots" ]; then
  count="$(journal_read not_paid "$pilots")"
  [[ "$count" =~ ^[0-9]+$ ]] || { echo "FAIL: rollout withdrawal resolutions exceeded the indexed evidence budget" >&2; exit 1; }
fi
echo "FACT ambiguous_not_paid $count"
echo "FACT identity_migrations $(pgq identity 'SELECT string_agg(version::text, chr(44) ORDER BY version) FROM refinery_schema_history')"
stamp='[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+Z'
stamped="$(docker logs --timestamps "$exchange_id" 2>&1)"
exlog="$(sed -nE "s/^$stamp //p" <<<"$stamped")"
sed -nE "s/^($stamp) fbx-exchange: the writer stopped: .*\$/FACT writer_stop \\1/p" <<<"$stamped"
inlog="$(docker logs fbx-install-1 2>&1)"
echo "FACT exchange_listening $(sed -nE 's/^listening (.*)$/\1/p' <<<"$exlog" | paste -sd, -)"
echo "FACT migrations_applied $(grep -c 'migrations applied' <<<"$inlog" || true)"
echo "FACT sqlstate_25p04 $(printf '%s\n%s\n' "$exlog" "$inlog" | grep -c '25P04' || true)"
sed -nE 's/^(FBX_[A-Z0-9_]*_IMAGE=.*)$/FACT image \1/p' /opt/fbx/host.env
images="$(sed -nE 's/^FBX_[A-Z0-9_]*_IMAGE=(.*)$/\1/p' /opt/fbx/host.env)"
if [ -f /opt/fbx/page.env ]; then
  page="$(sed -nE 's/^FBX_PAGE_IMAGE=(.*)$/\1/p' /opt/fbx/page.env)"
  echo "FACT page_image $page"
  echo "FACT page_commit $(sed -nE 's/^FBX_PAGE_COMMIT=(.*)$/\1/p' /opt/fbx/page.env)"
  images="$(printf '%s\n%s' "$images" "$page")"
fi
for c in $(docker ps --format '{{.Names}}'); do
  ref="$(docker inspect -f '{{.Config.Image}}' "$c")"
  [ -n "$ref" ] || continue
  case "$c" in
    fbx-net-1 | fbx-postgres-1) ;;
    *) grep -qxF -- "$ref" <<<"$images" || continue ;;
  esac
  have="$(docker inspect -f '{{.Image}}' "$c")"
  want="$(docker image inspect -f '{{.Id}}' "$ref" 2>/dev/null || true)"
  if [ -n "$have" ] && [ "$have" = "$want" ]; then same=yes; else same=no; fi
  echo "FACT running $c $ref $same"
done
echo DONE
