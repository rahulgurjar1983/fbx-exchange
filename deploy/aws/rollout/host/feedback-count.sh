set -euo pipefail
docker exec -i -u postgres fbx-postgres-1 psql -X -At -v ON_ERROR_STOP=1 -d identity <<'SQL'
SELECT 'FEEDBACK_UNLISTED ' || count(*) FILTER (WHERE listed_at IS NULL) || ' SMOKE ' || count(*) FILTER (WHERE listed_at IS NULL AND message LIKE 'rollout smoke %') FROM public.feedback;
SQL
echo DONE
