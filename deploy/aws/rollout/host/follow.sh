set -euo pipefail
q() { docker exec -i -u postgres fbx-postgres-1 psql -At -F '|' -v ON_ERROR_STOP=1 -d "$1" | grep -vxE 'BEGIN|COMMIT'; }
echo "T $(date -u +%FT%TZ)"
q journal <<'SQL'
BEGIN READ ONLY;
SELECT 'WALK through ' || through || ' gen ' || encode(through_generation,'hex') || ' breach ' || coalesce(breach::text,'NULL') || ' breach_first ' || coalesce(breach_first::text,'NULL') || ' epoch ' || epoch FROM archive_walk;
SELECT 'SEG count ' || count(*) || ' max_last ' || max(last) FROM segment;
SELECT 'J_HEAD ' || max(seq) FROM journal;
COMMIT;
SQL
echo "WALK_LOG:"; docker logs fbx-exchange-1 2>&1 | grep -E "archive walk" || echo "(none)"
echo "EXCH_LINES $(docker logs fbx-exchange-1 2>&1 | wc -l)"
q kratos > /tmp/.fbx-ids <<'SQL'
BEGIN READ ONLY;
SELECT i.id || '|' || a.value FROM identities i JOIN identity_verifiable_addresses a ON a.identity_id = i.id ORDER BY i.created_at;
COMMIT;
SQL
python3 -I - /tmp/.fbx-ids /opt/fbx/invites/invites <<'PY'
import hashlib, sys
h = lambda s: hashlib.sha256(s.strip().lower().encode()).hexdigest()
inv = {h(l) for l in open(sys.argv[2]) if l.strip()}
rows = [l.strip().split("|", 1) for l in open(sys.argv[1]) if l.strip()]
for n, (_, addr) in enumerate(rows, 1):
    print(f"IDENTITY {n} smoke={addr.startswith('smoke-')} in_invite_list={h(addr) in inv}")
print("INVITE_LINES", len(inv))
PY
rm -f /tmp/.fbx-ids
echo "INVITES_SHA $(sha256sum /opt/fbx/invites/invites | cut -c1-16) mtime $(stat -c %y /opt/fbx/invites/invites)"
