set -euo pipefail
echo "T $(date -u +%FT%T.%3NZ)"
docker exec -i -u postgres fbx-postgres-1 psql -X -At -d kratos <<'SQL' | grep -vxE 'BEGIN|COMMIT'
BEGIN READ ONLY;
SELECT 'KRATOS_SESSIONS active ' || count(*) FILTER (WHERE active AND expires_at > now()) || ' total ' || count(*) || ' identities_with_active ' || count(DISTINCT identity_id) FILTER (WHERE active AND expires_at > now()) FROM sessions;
SELECT 'KRATOS_IDENTITIES ' || count(*) FROM identities;
COMMIT;
SQL
echo "KRATOS $(docker inspect -f '{{.State.Status}} started={{.State.StartedAt}} restarts={{.RestartCount}}' fbx-kratos-1)"
echo "KRATOS_YML sha256 $(sha256sum /opt/fbx/deploy/kratos/kratos.yml | cut -c1-16) revoke_hook_lines $(grep -c revoke_active_sessions /opt/fbx/deploy/kratos/kratos.yml || true)"
echo DONE
