set -euo pipefail
chain_rows_max=100000
from="${1:?usage: chain.sh <first seq>}"
[[ "$from" =~ ^[0-9]+$ ]] || { echo "the first seq is a whole number" >&2; exit 1; }
head="$(docker exec -u postgres fbx-postgres-1 psql -X -At -v ON_ERROR_STOP=1 -d journal -c 'SELECT max(seq) FROM journal' </dev/null)"
[[ "$head" =~ ^[0-9]+$ ]] || { echo "the journal gives no head" >&2; exit 1; }
if [ "$from" -lt 1 ] || [ $((head - from)) -gt "$chain_rows_max" ]; then
  echo "chain.sh from $from to the head $head is over chain_rows_max ($chain_rows_max rows); it checks a window, never the whole journal" >&2
  exit 1
fi
docker exec -i -u postgres fbx-postgres-1 psql -X -At -v ON_ERROR_STOP=1 -d journal <<SQL | sed '/^BEGIN$/d;/^COMMIT$/d'
BEGIN READ ONLY;
SELECT 'CHAIN count=' || count(*) || ' max=' || max(seq) || ' gaps=' || count(*) FILTER (WHERE ls IS NOT NULL AND seq <> ls + 1)
 || ' bad_hash=' || count(*) FILTER (WHERE hash <> sha256(convert_to(line, 'UTF8')))
 || ' bad_prev=' || count(*) FILTER (WHERE ls IS NOT NULL AND (line::jsonb)->>'prev' <> encode(lh, 'hex'))
 || ' epochs=' || min(epoch) || '..' || max(epoch)
FROM (SELECT seq, hash, line, epoch, lag(seq) OVER (ORDER BY seq) ls, lag(hash) OVER (ORDER BY seq) lh FROM journal WHERE seq >= $from) t;
COMMIT;
SQL
echo DONE
