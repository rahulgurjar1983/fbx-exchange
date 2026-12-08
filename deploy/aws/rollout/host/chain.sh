set -euo pipefail
from="${1:?usage: chain.sh <first seq>}"
[[ "$from" =~ ^[0-9]+$ ]] || { echo "the first seq is a whole number" >&2; exit 1; }
docker exec -i -u postgres fbx-postgres-1 psql -X -At -v ON_ERROR_STOP=1 -d journal <<SQL | grep -vxE 'BEGIN|COMMIT'
BEGIN READ ONLY;
SELECT 'CHAIN count=' || count(*) || ' max=' || max(seq) || ' gaps=' || count(*) FILTER (WHERE ls IS NOT NULL AND seq <> ls + 1)
 || ' bad_hash=' || count(*) FILTER (WHERE hash <> sha256(convert_to(line, 'UTF8')))
 || ' bad_prev=' || count(*) FILTER (WHERE ls IS NOT NULL AND (line::jsonb)->>'prev' <> encode(lh, 'hex'))
 || ' epochs=' || min(epoch) || '..' || max(epoch)
FROM (SELECT seq, hash, line, epoch, lag(seq) OVER (ORDER BY seq) ls, lag(hash) OVER (ORDER BY seq) lh FROM journal WHERE seq >= $from) t;
COMMIT;
SQL
echo DONE
