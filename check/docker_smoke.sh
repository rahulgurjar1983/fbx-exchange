#!/usr/bin/env bash
set -Eeuo pipefail
trap 'echo "FAIL: docker_smoke.sh line $LINENO (called from ${BASH_LINENO[*]}) exited $?: $BASH_COMMAND" >&2' ERR

for tool in docker openssl curl python3 stat find awk grep sed tr wc seq mktemp id timeout ls chmod; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
docker compose version >/dev/null || { echo "docker compose is required" >&2; exit 1; }
[ "$(id -u)" != 0 ] || { echo "run the smoke as a user other than root: the secret-holding services run as its uid" >&2; exit 1; }

root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
project="fbx-smoke-$(openssl rand -hex 4)"
compose=(docker compose -p "$project" -f "$root/deploy/compose.yaml" -f "$root/check/smoke.compose.yaml")
export FBX_SECRETS="$work/secrets" FBX_ENVIRONMENT=local FBX_PORT="" FBX_TAG="$project"
export FBX_RETENTION_DAYS=1 FBX_ARCHIVE_EXPIRY_DAYS=2 FBX_SEAL_INTERVAL_MS=1000 FBX_SMOKE_CHRONYC="$root/check/fixtures/trusted-chronyc"
FBX_UID="$(id -u)" FBX_GID="$(id -g)"
export FBX_UID FBX_GID

redact() {
  python3 -c '
import pathlib, re, sys
secrets = set()
d = pathlib.Path(sys.argv[1])
if d.is_dir():
    for f in d.iterdir():
        if f.is_file():
            for line in f.read_text().splitlines():
                value = line.split("=", 1)[-1].strip()
                for part in re.split(r"[:@/]", value) + [value]:
                    if len(part) >= 16:
                        secrets.add(part)
text = sys.stdin.read()
for value in sorted(secrets, key=len, reverse=True):
    text = text.replace(value, "[redacted]")
text = re.sub(r"(?i)(rootpass|rootuser|password)(\S*\s*[:=]\s*)\S+", r"\1\2[redacted]", text)
sys.stdout.write(text)
' "$FBX_SECRETS"
}

cleanup() {
  code=$?
  if [ "$code" != 0 ]; then timeout 60 "${compose[@]}" logs --no-color --tail 80 2>&1 | redact >&2 || true; fi
  timeout 180 "${compose[@]}" down -v --remove-orphans >/dev/null 2>&1 || true
  timeout 60 docker image rm -f "fbx-exchange:$project" "fbx-minio:$project" "fbx-chrony:$project" "fbx-front:$project" >/dev/null 2>&1 || true
  rm -rf "$work"
  exit "$code"
}
trap cleanup EXIT

must() {
  local what="$1"; shift
  local err
  if ! err="$("$@" 2>&1 >/dev/null)"; then echo "FAIL: $what: $(redact <<<"$err")" >&2; exit 1; fi
}

mkdir -p "$work/partial" && touch "$work/partial/postgres.env"
rc=0; err="$("$root/deploy/make-secrets.sh" "$work/partial" 2>&1 >/dev/null)" || rc=$?
[ "$rc" = 1 ] && grep -q "is not empty" <<<"$err" \
  || { echo "FAIL: make-secrets on a partial directory exited $rc: $err" >&2; exit 1; }
[ "$(ls -A "$work/partial")" = postgres.env ] && [ -z "$(find "$work" -maxdepth 1 -name '.secrets.*')" ] \
  || { echo "FAIL: make-secrets changed a partial directory or left a temporary one" >&2; exit 1; }
mkdir -p "$work/shim" && printf '#!/bin/sh\necho 0\n' > "$work/shim/id" && chmod 755 "$work/shim/id"
mkdir -p "$work/unreadable/inner" && chmod 000 "$work/unreadable"
rc=0; err="$("$root/deploy/make-secrets.sh" "$work/unreadable" 2>&1 >/dev/null)" || rc=$?
chmod 700 "$work/unreadable"
[ "$rc" = 1 ] && grep -q "is not readable" <<<"$err" && [ -d "$work/unreadable/inner" ] \
  || { echo "FAIL: make-secrets on an unreadable directory exited $rc: $err" >&2; exit 1; }
rc=0; err="$(PATH="$work/shim:$PATH" "$root/deploy/make-secrets.sh" "$work/as-root" 2>&1 >/dev/null)" || rc=$?
[ "$rc" = 1 ] && grep -q "not as root" <<<"$err" && [ ! -e "$work/as-root" ] \
  || { echo "FAIL: make-secrets as root exited $rc and wrote $(ls -A "$work/as-root" 2>/dev/null): $err" >&2; exit 1; }
printed="$("$root/deploy/make-secrets.sh" "$FBX_SECRETS")"
secrets_abs="$(cd "$FBX_SECRETS" && pwd -P)"
root_abs="$(cd "$root" && pwd -P)"
for want in "FBX_SECRETS=$(printf '%q' "$secrets_abs")" "FBX_ENVIRONMENT=local" "-f $(printf '%q' "$root_abs/deploy/compose.yaml")"; do
  grep -qF -- "$want" <<<"$printed" \
    || { echo "FAIL: make-secrets did not print $want in its run command: $printed" >&2; exit 1; }
done
modes="$(stat -c '%a %n' "$FBX_SECRETS" "$FBX_SECRETS"/* | awk '{print $1}' | sort -u | tr '\n' ' ')"
[ "$modes" = "600 700 " ] || { echo "FAIL: the secrets are not owner-only: modes $modes" >&2; exit 1; }
for sourced in databases.env storage.env; do
  if grep -qvE '^[A-Z_][A-Z0-9_]*=[A-Za-z0-9]+$' "$FBX_SECRETS/$sourced"; then
    echo "FAIL: $sourced has a line that is not NAME=letters-and-digits, so the smoke cannot source it as shell" >&2; exit 1
  fi
done
minio_root="$(sed -n 's/^MINIO_ROOT_PASSWORD=//p' "$FBX_SECRETS/minio.env")"
shown="$(printf 'RootPass: %s\npostgres://postgres:%s@postgres\n' "$minio_root" "$minio_root" | redact)"
if grep -qF "$minio_root" <<<"$shown"; then echo "FAIL: a dumped log would show a secret" >&2; exit 1; fi
echo "PASS: the secrets are readable by their owner alone (the directory 700, each file 600); make-secrets refuses a partial or unreadable directory, leaving it as it was, and refuses root; a dumped log shows no secret"

must "PostgreSQL did not start" timeout 300 "${compose[@]}" up -d --wait --quiet-pull postgres
databases_script="$(timeout 60 "${compose[@]}" config --format json | python3 -c '
import json, sys
service = json.load(sys.stdin)["services"]["databases"]
if service["entrypoint"] != ["sh", "-c"] or service["user"] != "postgres" or len(service["command"]) != 1:
    sys.exit("the databases service is not one sh -c script run as postgres")
sys.stdout.write(service["command"][0].replace("$$", "$"))
')"
databases_setup() {
  timeout 120 "${compose[@]}" exec -T -u postgres postgres sh -c 'set -a; . /dev/stdin; set +a; exec sh -c "$1"' fbx-databases-setup "$databases_script"
}
pg() {
  timeout 30 "${compose[@]}" exec -T postgres psql -v ON_ERROR_STOP=1 -U postgres -tAc "$1"
}
timeout 60 "${compose[@]}" exec -T postgres psql -U postgres -qc \
  "BEGIN; LOCK TABLE pg_shdescription IN SHARE MODE; SELECT pg_sleep(600); COMMIT;" >/dev/null 2>&1 &
holder=$!
held=0
end=$((SECONDS + 15))
while [ "$SECONDS" -lt "$end" ]; do
  held="$(pg "SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation WHERE c.relname = 'pg_shdescription' AND l.mode = 'ShareLock' AND l.granted")"
  [ "$held" = 1 ] && break
  sleep 0.2
done
[ "$held" = 1 ] || { echo "FAIL: the lock that stalls the role's comment was never taken" >&2; exit 1; }
rc=0; databases_setup < <(cat "$FBX_SECRETS/databases.env"; echo "PGOPTIONS='-c lock_timeout=2s'") >"$work/databases.err" 2>&1 || rc=$?
ended="$(pg "SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation, LATERAL pg_terminate_backend(l.pid) t WHERE c.relname = 'pg_shdescription' AND l.mode = 'ShareLock' AND l.granted AND t")"
[ "$ended" = 1 ] || { echo "FAIL: the lock that stalls the role's comment was not still held when the setup ran (ended $ended)" >&2; exit 1; }
wait "$holder" || true
[ "$rc" != 0 ] && grep -q "lock timeout" "$work/databases.err" \
  || { echo "FAIL: the database setup did not stop at the stalled comment (exit $rc): $(redact <"$work/databases.err")" >&2; exit 1; }
[ "$(pg "SELECT count(*) FROM pg_roles WHERE rolname = 'fbx_keys'")" = 0 ] \
  || { echo "FAIL: a database setup that failed after creating fbx_keys left it behind" >&2; exit 1; }

case "${FBX_PREBUILT:-}" in
  loaded)
    built=--no-build
    for n in exchange front minio chrony; do docker tag "fbx-$n:ci-built" "fbx-$n:$project"; done
    ;;
  "") built=--build ;;
  *) echo "FAIL: FBX_PREBUILT is '$FBX_PREBUILT', not loaded or unset" >&2; exit 1 ;;
esac
must "the stack did not start" timeout 1500 "${compose[@]}" up -d "$built" --quiet-pull
databases_id="$(timeout 30 "${compose[@]}" ps -a -q databases)"
ran="$(timeout 30 docker inspect --format '{{json .Config.Cmd}}' "$databases_id" | python3 -c 'import json, sys; sys.stdout.write(json.load(sys.stdin)[0])')"
[ "$ran" = "$databases_script" ] \
  || { echo "FAIL: the database setup the smoke runs in the postgres container is not the script the databases service ran" >&2; exit 1; }
port="$(timeout 30 "${compose[@]}" port exchange 8081 | sed 's/.*://')"
[ -n "$port" ] || { echo "FAIL: the front has no published port" >&2; exit 1; }

journal() {
  timeout 30 "${compose[@]}" exec -T postgres psql -U postgres -d journal -tAc "$1"
}

exchange_id="$(timeout 30 "${compose[@]}" ps -q exchange)"
exchange_env="$(timeout 30 docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$exchange_id")"
mounts="$(timeout 30 docker inspect --format '{{range .Mounts}}{{.Source}} {{.RW}}{{println}}{{end}}' "$exchange_id" | grep -F "$FBX_SECRETS" || true)"
[ "$mounts" = "$FBX_SECRETS/master_key false" ] \
  || { echo "FAIL: the exchange's secret mounts are not master_key alone, read-only: $mounts" >&2; exit 1; }
install_id="$(timeout 30 "${compose[@]}" ps -a -q install)"
install_mounts="$(timeout 30 docker inspect --format '{{range .Mounts}}{{.Source}} {{.RW}}{{println}}{{end}}' "$install_id" | grep -F "$FBX_SECRETS" || true)"
[ "$install_mounts" = "$FBX_SECRETS/writer_password false" ] \
  || { echo "FAIL: install's secret mounts are not writer_password alone, read-only: $install_mounts" >&2; exit 1; }
for name in POSTGRES_PASSWORD MINIO_ROOT_PASSWORD FBX_ADMIN_URL FBX_KEYS_PASSWORD FBX_S3_SECRET; do
  if grep -q "^$name=" <<<"$exchange_env"; then
    echo "FAIL: the exchange container holds $name" >&2; exit 1
  fi
done
grep -qx 'AWS_ACCESS_KEY_ID=fbx-exchange' <<<"$exchange_env" \
  || { echo "FAIL: the exchange does not use the bucket-scoped user" >&2; exit 1; }
grep -q '^FBX_KEYS_URL=postgres://fbx_keys:' <<<"$exchange_env" \
  || { echo "FAIL: the exchange does not reach its key store as fbx_keys" >&2; exit 1; }
grep -q '^FBX_JOURNAL_URL=postgres://fbx_writer:' <<<"$exchange_env" \
  || { echo "FAIL: the exchange does not reach its journal as fbx_writer" >&2; exit 1; }
grep -qx "FBX_ARCHIVE_EXPIRY_DAYS=$FBX_ARCHIVE_EXPIRY_DAYS" <<<"$exchange_env" \
  || { echo "FAIL: the exchange does not get FBX_ARCHIVE_EXPIRY_DAYS=$FBX_ARCHIVE_EXPIRY_DAYS from the stack" >&2; exit 1; }
hardened="$FBX_UID:$FBX_GID [ALL] [] true [no-new-privileges:true]"
for service in exchange install; do
  id_="$(timeout 30 "${compose[@]}" ps -a -q "$service")"
  got="$(timeout 30 docker inspect --format '{{.Config.User}} {{.HostConfig.CapDrop}} {{.HostConfig.CapAdd}} {{.HostConfig.ReadonlyRootfs}} {{.HostConfig.SecurityOpt}}' "$id_")"
  [ "$got" = "$hardened" ] \
    || { echo "FAIL: $service is not the secrets' owner, capability-free, read-only and without new privileges: $got" >&2; exit 1; }
done
echo "PASS: the exchange holds only its own credentials (the writer role, the key store role, a bucket-scoped user and master_key, mounted read-only): no journal owner, superuser or storage root; it and install run as the secrets' owner, read-only, with no capabilities"

segment_count() {
  local listing
  listing="$(mc ls --recursive local/fbx-journal)" \
    || { echo "FAIL: MinIO's journal bucket could not be listed" >&2; exit 1; }
  grep -cE ' [0-9a-f]{32}/[0-9]{20}$' <<<"$listing" || true
}

mc() {
  timeout 60 "${compose[@]}" exec -T minio sh -c 'MC_HOST_local="http://$MINIO_ROOT_USER:$MINIO_ROOT_PASSWORD@127.0.0.1:9000" mc "$@"' mc "$@"
}
storage_setup() {
  timeout 120 "${compose[@]}" exec -T minio sh -c 'set -a; . /dev/stdin; set +a; exec fbx-storage-setup'
}
app_mc() {
  timeout 60 "${compose[@]}" exec -T minio sh -c 'MC_HOST_app="http://fbx-exchange:$(cat)@127.0.0.1:9000" mc "$@"' mc "$@" \
    < <(sed -n 's/^AWS_SECRET_ACCESS_KEY=//p' "$FBX_SECRETS/exchange.env")
}
lock="$(mc retention info --default --json local/fbx-journal)"
python3 - "$lock" <<'PY' || { echo "FAIL: the bucket's default retention is not compliance for 1 day: $lock" >&2; exit 1; }
import json, sys
r = json.loads(sys.argv[1])
assert r.get("enabled") == "Enabled" and r.get("mode") == "COMPLIANCE" and r.get("validity") == "1DAYS", r
PY
app_mc cp /etc/hostname app/fbx-journal/probe >/dev/null \
  || { echo "FAIL: the exchange's storage user cannot write the journal bucket" >&2; exit 1; }
app_mc cp --retention-mode COMPLIANCE --retention-duration 1d /etc/hostname app/fbx-journal/retained-probe >/dev/null \
  || { echo "FAIL: the exchange's storage user cannot put an object with compliance retention, as each segment and snapshot put does (spec 1n section 1)" >&2; exit 1; }
held="$(app_mc stat --json app/fbx-journal/retained-probe)"
python3 - "$held" <<'PY' || { echo "FAIL: the exchange's storage user cannot read back the retention it set, which a retry checks (spec 1n section 1): $held" >&2; exit 1; }
import json, sys
m = json.loads(sys.argv[1]).get("metadata", {})
assert m.get("X-Amz-Object-Lock-Mode") == "COMPLIANCE" and m.get("X-Amz-Object-Lock-Retain-Until-Date"), m
PY
vid="$(mc stat --json local/fbx-journal/probe | python3 -c 'import json, sys; print(json.load(sys.stdin)["versionID"])')"
[ -n "$vid" ] || { echo "FAIL: the probe object has no version" >&2; exit 1; }
denied() {
  local what="$1" want="$2"; shift 2
  local err
  if err="$("$@" 2>&1)"; then echo "FAIL: $what succeeded" >&2; exit 1; fi
  grep -qi "$want" <<<"$err" || { echo "FAIL: $what failed, but not with '$want': $(redact <<<"$err")" >&2; exit 1; }
}
denied "the storage root deleting a locked version" "WORM" mc rm --version-id "$vid" local/fbx-journal/probe
mc stat --version-id "$vid" local/fbx-journal/probe >/dev/null \
  || { echo "FAIL: the locked version is gone" >&2; exit 1; }
denied "the exchange's storage user making a bucket" "Access Denied" app_mc mb app/fbx-other
mc mb local/fbx-scratch >/dev/null
denied "the exchange's storage user reading another bucket" "Access Denied" app_mc ls app/fbx-scratch
app_mc ls app/fbx-journal >/dev/null \
  || { echo "FAIL: the exchange's storage user cannot list its own bucket" >&2; exit 1; }
mc admin policy attach local consoleAdmin --user fbx-exchange >/dev/null
marker_secret="$(openssl rand -hex 16)"
mc admin user svcacct add local fbx-exchange --access-key fbx-smoke-marker --secret-key "$marker_secret" >/dev/null
must "the storage setup does not run a second time" storage_setup <"$FBX_SECRETS/storage.env"
mc admin user svcacct info local fbx-smoke-marker >/dev/null \
  || { echo "FAIL: the second storage setup removed fbx-exchange (its service account is gone)" >&2; exit 1; }
mc admin user svcacct rm local fbx-smoke-marker >/dev/null
policies="$(mc admin user info --json local fbx-exchange | python3 -c 'import json, sys; print(json.load(sys.stdin).get("policyName"))')"
[ "$policies" = fbx-journal ] || { echo "FAIL: after a second setup fbx-exchange holds '$policies'" >&2; exit 1; }
denied "the exchange's storage user making a bucket after a second setup" "Access Denied" app_mc mb app/fbx-other
mc admin group add local fbx-admins fbx-exchange >/dev/null
mc admin policy attach local consoleAdmin --group fbx-admins >/dev/null
denied "a storage setup with fbx-exchange in a group" "is in a group" \
  storage_setup < <(cat "$FBX_SECRETS/storage.env"; echo "FBX_S3_SECRET=$(openssl rand -hex 24)")
app_mc ls app/fbx-journal >/dev/null \
  || { echo "FAIL: a refused storage setup changed the exchange's storage secret" >&2; exit 1; }
mc admin group rm local fbx-admins fbx-exchange >/dev/null
must "the storage setup does not run once fbx-exchange is out of the group" storage_setup <"$FBX_SECRETS/storage.env"
app_mc ls app/fbx-journal >/dev/null \
  || { echo "FAIL: after the second setup the exchange's storage user cannot list its bucket" >&2; exit 1; }
archived_before="$(segment_count)"
must "identity could not be given to postgres" pg "ALTER DATABASE identity OWNER TO postgres"
must "the database setup refuses a password with an apostrophe" \
  databases_setup < <(cat "$FBX_SECRETS/databases.env"; echo "FBX_KEYS_PASSWORD='it'\''s a pass'")
must "fbx_keys cannot sign in with the apostrophe password the setup gave it" \
  timeout 60 "${compose[@]}" exec -T -u postgres -e "PGPASSWORD=it's a pass" postgres \
  psql -h postgres -U fbx_keys -d identity -tAc "SELECT 1"
denied "fbx_keys signing in with a password the setup did not give it" "password authentication failed" \
  timeout 60 "${compose[@]}" exec -T -u postgres -e "PGPASSWORD=its a pass" postgres \
  psql -h postgres -U fbx_keys -d identity -tAc "SELECT 1"
must "the database setup does not run a second time" databases_setup <"$FBX_SECRETS/databases.env"
owner="$(pg "SELECT pg_get_userbyid(datdba) FROM pg_database WHERE datname = 'identity'")"
[ "$owner" = fbx_keys ] || { echo "FAIL: a second database setup left identity owned by $owner" >&2; exit 1; }
must "the databases allow unexpected roles to connect or grant a probe role access" pg "
BEGIN;
CREATE ROLE fbx_smoke_probe;
DO \$\$
BEGIN
  IF (SELECT array_agg(rolname::text ORDER BY rolname) FROM pg_roles
      WHERE NOT rolsuper AND has_database_privilege(oid, 'journal', 'CONNECT')) IS DISTINCT FROM ARRAY['fbx_writer']::text[]
     OR (SELECT array_agg(rolname::text ORDER BY rolname) FROM pg_roles
         WHERE NOT rolsuper AND has_database_privilege(oid, 'identity', 'CONNECT')) IS DISTINCT FROM ARRAY['fbx_keys']::text[]
     OR EXISTS (SELECT 1 FROM pg_database d CROSS JOIN pg_roles r
                WHERE d.datname IN ('journal', 'identity') AND r.rolname = 'fbx_smoke_probe'
                  AND (has_database_privilege(r.oid, d.oid, 'CONNECT') OR has_database_privilege(r.oid, d.oid, 'TEMPORARY'))) THEN
    RAISE EXCEPTION 'unexpected database privileges';
  END IF;
END \$\$;
DROP ROLE fbx_smoke_probe;
COMMIT;"
echo "PASS: only the writer can connect to journal and only fbx_keys can connect to identity among non-superusers; a new role has neither CONNECT nor TEMPORARY on either"
echo "PASS: the bucket keeps every object in compliance mode for 1 day, so even the storage root cannot delete a version; the exchange's user can use it, puts with compliance retention and reads that retention back, and is denied making a bucket or reading another; a second storage setup strips a broader policy without removing the user (its service account survives), and refuses a user in a group before touching its secret; the database setup makes fbx_keys in one transaction, takes any password, and gives identity back to it on a second run"

feed_rc=0
feed="$(timeout 120 "${compose[@]}" exec -T exchange /usr/local/bin/fbx-exchange check-feed 2>"$work/feed.err")" || feed_rc=$?
why="$(grep '^fbx-exchange:' "$work/feed.err" || true)"
case "$feed_rc" in
  0) echo "PASS: the image reads the live Coinbase level-1 book over verified TLS, and the quote passes rule 3 on the host's clock: $feed" ;;
  2) grep -q "spec 1 rule 3 takes a quote under 10 s old" <<<"$why" \
       || { echo "FAIL: check-feed exited 2 without naming rule 3's age check: $why" >&2; exit 1; }
     echo "PASS: the image reads the live Coinbase level-1 book over verified TLS, but the quote fails rule 3 on the host's clock: $why" ;;
  3) grep -q "the book gives no quote" <<<"$why" \
       || { echo "FAIL: check-feed exited 3 without saying the book gives no quote: $why" >&2; exit 1; }
     echo "PASS: the image reads the live Coinbase level-1 book over verified TLS; it gives no quote now (an auction, a missing side or a crossed book): $why" ;;
  *) echo "FAIL: check-feed could not read Coinbase from inside the image (exit $feed_rc): $why" >&2; exit 1 ;;
esac

reading=""
end=$((SECONDS + 120))
while [ "$SECONDS" -lt "$end" ]; do
  if reading="$(timeout 20 "${compose[@]}" exec -T exchange /usr/local/bin/fbx-chronyc -n -c tracking 2>"$work/chrony.err")" \
    && [ "$(tr -cd , <<<"$reading" | wc -c)" = 13 ]; then
    break
  fi
  reading=""
  sleep 1
done
[ -n "$reading" ] || { echo "FAIL: the image's chronyc never read the chrony container: $(cat "$work/chrony.err")" >&2; exit 1; }
denied "a configuration command to chrony from the exchange's network namespace" "Not authorised" \
  timeout 20 "${compose[@]}" exec -T exchange chronyc -h chrony -p 3230 add server 192.0.2.1
timeout 20 "${compose[@]}" exec -T minio getent hosts postgres >/dev/null \
  || { echo "FAIL: minio cannot resolve postgres, so the chrony check below proves nothing" >&2; exit 1; }
if timeout 20 "${compose[@]}" exec -T minio getent hosts chrony >/dev/null 2>&1; then
  echo "FAIL: a container off the clock network can reach chrony" >&2; exit 1
fi
exchange_id="$(timeout 30 "${compose[@]}" ps -q exchange)"
chrony_id="$(timeout 30 "${compose[@]}" ps -q chrony)"
[ -n "$exchange_id" ] && [ -n "$chrony_id" ] || { echo "FAIL: the exchange or chrony container is missing" >&2; exit 1; }
on_clock=()
for id in $(timeout 30 "${compose[@]}" ps -q -a); do
  nets="$(timeout 20 docker inspect --format '{{range $k, $v := .NetworkSettings.Networks}}{{$k}} {{end}}' "$id")" \
    || { echo "FAIL: container $id could not be inspected" >&2; exit 1; }
  mode="$(timeout 20 docker inspect --format '{{.HostConfig.NetworkMode}}' "$id")" \
    || { echo "FAIL: container $id could not be inspected" >&2; exit 1; }
  case "$mode" in container:"$chrony_id"*|service:chrony) echo "FAIL: container $id shares chrony's network namespace ($mode)" >&2; exit 1 ;; esac
  case " $nets " in *" ${project}_clock "*) [ "$id" = "$chrony_id" ] || on_clock+=("$id") ;; esac
done
[ "${#on_clock[@]}" = 1 ] && [ "${on_clock[0]}" = "$exchange_id" ] \
  || { echo "FAIL: the clock network holds ${#on_clock[@]} containers besides chrony, not the exchange alone: ${on_clock[*]}" >&2; exit 1; }
echo "PASS: the image's chronyc reads the chrony container over the clock network, which only the exchange (and the front, in its network namespace) shares, and which takes monitoring commands only (a configuration command is not authorised); minio resolves postgres but not chrony. The serving checks below use a fixed trusted chrony line, so they do not prove a live clock is trusted: that is the AWS certification environment's job (timing phase 1c)"

front_id="$(timeout 30 "${compose[@]}" ps -q front)"
front="$(timeout 30 docker inspect --format '{{.Config.User}} {{.HostConfig.CapDrop}} {{.HostConfig.CapAdd}} {{.HostConfig.ReadonlyRootfs}} {{.HostConfig.SecurityOpt}}' "$front_id")"
[ "$front" = "65532:65532 [ALL] [] true [no-new-privileges:true]" ] \
  || { echo "FAIL: the front is not non-root, capability-free and read-only: $front" >&2; exit 1; }
bindings=""
for id_ in $(timeout 30 "${compose[@]}" ps -a -q); do
  bindings+="$(timeout 30 docker inspect --format '{{range $p, $b := .HostConfig.PortBindings}}{{range $b}}{{.HostIp}} {{end}}{{end}}' "$id_")"
done
[ "$bindings" = "127.0.0.1 " ] || { echo "FAIL: the stack's published ports are not one, on loopback: '$bindings'" >&2; exit 1; }

status=""
end=$((SECONDS + 120))
while [ "$SECONDS" -lt "$end" ]; do
  status="$(curl -s --connect-timeout 2 --max-time 5 -o /dev/null -w '%{http_code}' "http://127.0.0.1:$port/v1/markets" || true)"
  [ "$status" = 200 ] && break
  sleep 1
done
[ "$status" = 200 ] || { echo "FAIL: on a trusted clock line /v1/markets answered '$status'" >&2; exit 1; }
seals=0
end=$((SECONDS + 60))
while [ "$SECONDS" -lt "$end" ]; do
  seals="$(journal "SELECT count(*) FROM journal WHERE line LIKE '%\"kind\":\"seal\"%'")"
  [ "$seals" -ge 1 ] && break
  sleep 1
done
[ "$seals" -ge 1 ] || { echo "FAIL: on a trusted clock line nothing sealed in 60 s" >&2; exit 1; }
faucet="$(curl -s --connect-timeout 2 --max-time 5 -o /dev/null -w '%{http_code}' -X POST "http://127.0.0.1:$port/v1/faucet" || true)"
[ "$faucet" = 401 ] || { echo "FAIL: a local stack should have the faucet, but an unsigned claim answered '$faucet'" >&2; exit 1; }
echo "PASS: on a trusted clock line the front (non-root, no capabilities, read-only, on loopback alone) answers, the server seals ($seals batches), and the local stack has the faucet"
segments=0
end=$((SECONDS + 60))
while [ "$SECONDS" -lt "$end" ]; do
  segments="$(segment_count)"
  [ "$segments" -gt "$archived_before" ] && break
  sleep 1
done
[ "$segments" -gt "$archived_before" ] || { echo "FAIL: the exchange archived nothing after the second storage setup ($segments segments, $archived_before before it)" >&2; exit 1; }
echo "PASS: the exchange archives with its bucket-scoped user, also after a second storage setup ($archived_before segments before it, $segments after)"
