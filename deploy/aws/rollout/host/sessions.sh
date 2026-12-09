set -euo pipefail
echo "T $(date -u +%FT%T.%3NZ)"
docker exec -i -u postgres fbx-postgres-1 psql -X -At -v ON_ERROR_STOP=1 -d kratos <<'SQL' | sed '/^BEGIN$/d;/^COMMIT$/d'
BEGIN READ ONLY;
SELECT 'NOW ' || extract(epoch FROM now())::bigint;
SELECT 'KRATOS_SESSIONS active ' || count(*) FILTER (WHERE active AND expires_at > now()) || ' total ' || count(*) || ' identities_with_active ' || count(DISTINCT identity_id) FILTER (WHERE active AND expires_at > now()) FROM sessions;
SELECT 'KRATOS_ACTIVE_SESSION ' || left(encode(sha256(convert_to(id::text, 'UTF8')), 'hex'), 16) || ' expires ' || extract(epoch FROM expires_at)::bigint FROM sessions WHERE active AND expires_at > now() ORDER BY 1;
SELECT 'KRATOS_IDENTITIES ' || count(*) FROM identities;
SELECT 'KRATOS_IDENTITY ' || left(encode(sha256(convert_to(id::text, 'UTF8')), 'hex'), 16) FROM identities ORDER BY 1;
COMMIT;
SQL
echo "KRATOS $(docker inspect -f '{{.State.Status}} started={{.State.StartedAt}} restarts={{.RestartCount}}' fbx-kratos-1)"
echo "KRATOS_YML sha256 $(sha256sum /opt/fbx/deploy/kratos/kratos.yml | cut -c1-16) revoke_hook_lines $(grep -c revoke_active_sessions /opt/fbx/deploy/kratos/kratos.yml || true)"
echo DONE
