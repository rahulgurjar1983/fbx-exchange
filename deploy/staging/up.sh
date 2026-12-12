#!/usr/bin/env bash
set -euo pipefail
here="$(cd "${BASH_SOURCE[0]%/*}" && pwd -P)"
. "$here/lib.sh"
staging_args "$@"
no_more_args "$@"
fail() {
  echo "FAIL: $*" >&2
  exit 1
}
umask 077

origin="$(origin_effective)" || exit $?
now="$(date +%s)"
if marker_read; then
  own_marker
  [ "$now" -lt "$deadline" ] \
    || refuse "the $chain journal was launched at $(utc "$marker_launched"), older than the $journal_limit_hours h limit (deadline $(utc "$deadline")): run wipe.sh $chain, then up.sh $chain"
  [ ! -f "$state/stopped" ] || refuse "$(cat "$state/stopped")"
  [ -d "$state" ] || refuse "the marker $marker is here but the state $state is not: run wipe.sh $chain"
else
  made="$(docker ps -aq --filter "label=com.docker.compose.project=$project")$(docker volume ls -q --filter "label=com.docker.compose.project=$project")" \
    || fail "docker could not list $project's containers and volumes"
  [ -z "$made" ] && [ ! -e "$state" ] \
    || refuse "$project already has containers, volumes or the state $state, but no ownership marker: it is not this stack's, so nothing is touched"
fi

src="${FBX_CUSTODY_SRC:-}"
[ -n "$src" ] && [ -d "$src/crates/fbx-custody-service" ] && [ -f "$src/Dockerfile" ] \
  || fail "FBX_CUSTODY_SRC must name an fbx-custody checkout: the stack runs the real custody service"
[ -z "$(git -C "$src" status --porcelain)" ] || fail "$src has uncommitted changes; the custody image is built from a commit"
commit="$(git -C "$src" rev-parse HEAD)" || fail "$src is not a git checkout"
FBX_CUSTODY_IMAGE="fbx-custody:staging-$commit"
export FBX_CUSTODY_IMAGE
if ! docker image inspect "$FBX_CUSTODY_IMAGE" >/dev/null 2>&1; then
  docker build -q --label "org.opencontainers.image.revision=$commit" -t "$FBX_CUSTODY_IMAGE" "$src" >/dev/null \
    || fail "the custody image did not build from $src at $commit"
fi

user_manager
if ! marker_read; then
  docker volume create --label "fbx.staging.owner=$project" --label "fbx.staging.chain=$chain" --label "fbx.staging.launched=$now" "$marker" >/dev/null \
    || fail "docker did not make the ownership marker $marker"
  own_marker
fi
mkdir -p "$state"
chmod 700 "$state"
origin_changed=no
if [ -n "$origin" ]; then
  if [ -f "$state/launch" ] && { [ ! -f "$state/origin" ] || [ "$(cat "$state/origin")" != "$origin" ]; }; then
    origin_changed=yes
  fi
  if [ -f "$state/launch" ] && [ ! -f "$state/kratos.yml" ]; then
    origin_changed=yes
  fi
  origin_save "$origin"
  kratos_render "$state/kratos.yml" "$origin" || fail "the Kratos config for $origin could not be written"
  mail_auth_make "$state/mail-auth" || fail "the mailbox password file $state/mail-auth could not be made"
  export FBX_PAGE_ORIGIN="$origin" FBX_KRATOS_CONFIG_FILE="$state/kratos.yml"
  files+=(-f "$here/compose.staging-origin.yaml")
fi
if [ -f "$state/chain" ]; then
  [ "$(cat "$state/chain")" = "$chain" ] || refuse "$state holds a $(cat "$state/chain") journal, not $chain; run wipe.sh $(cat "$state/chain") first"
else
  printf '%s\n' "$chain" > "$state/chain"
fi
[ -d "$state/secrets" ] || "$deploy/make-secrets.sh" "$state/secrets" >/dev/null || fail "make-secrets.sh did not write $state/secrets"

operator_hex() {
  openssl pkey -in "$1" -pubout -outform DER | od -An -tx1 -v | tr -d ' \n' | tail -c 64
}
for n in 1 2; do
  [ -f "$state/operator-$n.pem" ] || openssl genpkey -algorithm ed25519 -out "$state/operator-$n.pem" 2>/dev/null \
    || fail "openssl did not make operator key $n"
done
if [ ! -f "$state/terms.json" ]; then
  work="$(mktemp -d "$state/.terms.XXXXXX")"
  FBX_PILOT_CONFIG="$work" "$BASH" "$deploy/aws/launch-terms.sh" "$(operator_hex "$state/operator-1.pem")" "$(operator_hex "$state/operator-2.pem")" >/dev/null \
    || { rm -rf "$work"; fail "launch-terms.sh did not write the terms"; }
  python3 -I - "$work/pilot-launch-terms.json" "$work/terms.json" "$chain" <<'PY' || { rm -rf "$work"; fail "the terms could not be set to the chain"; }
import json, os, sys
source, target, chain = sys.argv[1:4]
terms = json.load(open(source))
if [r["rail"] for r in terms["rails"]] != ["BTC/bitcoin-testnet4"]:
    sys.exit(f"launch-terms.sh wrote the rails {terms['rails']}, not BTC/bitcoin-testnet4 alone")
terms["rails"][0]["rail"] = f"BTC/bitcoin-{chain}"
fd = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
with os.fdopen(fd, "w") as f:
    f.write(json.dumps(terms, sort_keys=True) + "\n")
PY
  mv -n "$work/terms.json" "$state/terms.json"
  rm -rf "$work"
fi

if [ ! -d "$state/tls" ]; then
  tls="$(mktemp -d "$state/.tls.XXXXXX")"
  for ca in ca client-ca operator-ca; do
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout "$tls/$ca.key" -out "$tls/$ca.pem" -days 7 \
      -subj "/CN=fbx staging $ca" -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign" 2>/dev/null \
      || { rm -rf "$tls"; fail "openssl did not make the $ca CA"; }
  done
  for leaf in "server serverAuth DNS:exchange,DNS:localhost,IP:127.0.0.1 ca" "client clientAuth DNS:custody client-ca" \
    "operator clientAuth DNS:operator operator-ca"; do
    read -r name usage names ca <<<"$leaf"
    printf 'subjectAltName=%s\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=%s\n' "$names" "$usage" > "$tls/$name.ext"
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout "$tls/$name.key" -out "$tls/$name.csr" -subj "/CN=$name" 2>/dev/null \
      && openssl x509 -req -in "$tls/$name.csr" -CA "$tls/$ca.pem" -CAkey "$tls/$ca.key" -CAcreateserial -out "$tls/$name.pem" -days 7 \
        -extfile "$tls/$name.ext" 2>/dev/null \
      || { rm -rf "$tls"; fail "openssl did not make the $name leaf"; }
  done
  chmod 600 "$tls"/*
  mv -T "$tls" "$state/tls"
fi
leaf_keys

docker volume inspect "$FBX_STAGING_CHAIN_VOLUME" >/dev/null 2>&1 \
  || docker volume create --label "fbx.staging.chain=$chain" "$FBX_STAGING_CHAIN_VOLUME" >/dev/null \
  || fail "docker did not make the chain volume $FBX_STAGING_CHAIN_VOLUME"
kept=""
[ ! -f "$state/launch" ] || kept="$(cat "$state/launch")"
export FBX_STAGING_JOURNAL="$kept" FBX_STAGING_WALLET="fbx-staging-${kept:0:16}"
if [ "$origin_changed" = yes ]; then
  compose up -d --wait --quiet-pull --force-recreate kratos \
    || { compose logs --no-color --tail 40 kratos >&2 || true; fail "the identity service did not restart with the public origin"; }
fi
compose up -d --wait --quiet-pull exchange front mailpit bitcoind \
  || { compose logs --no-color --tail 40 exchange bitcoind >&2 || true; fail "the stack did not come up"; }
if [ "$origin_changed" = yes ] && [ -n "$kept" ]; then
  echo "the public origin changed to $origin on the existing journal $kept: the journal, identities, terms, keys and wallets stay; only the identity, mail and front containers restarted"
fi
if [ -n "$origin" ]; then
  echo "the public origin is $origin: the page is at $origin through the tunnel; the mailbox password is in $state/mail-auth"
fi

custody_port="$(compose port exchange 9443 | head -n 1)"
custody_port="${custody_port##*:}"
[[ "$custody_port" =~ ^[0-9]+$ ]] || fail "the exchange publishes no custody listener port"
answer="$(curl -sS --fail --retry 120 --retry-delay 1 --retry-all-errors --max-time 10 \
  --cert "$state/tls/client.pem" --key "$state/tls/client.key" --cacert "$state/tls/ca.pem" \
  "https://localhost:$custody_port/internal/v1/journal")" || fail "GET /internal/v1/journal with the custody leaf did not answer 200"
launch="$(python3 -I -c 'import json, re, sys
v = json.load(sys.stdin).get("launch")
if not isinstance(v, str) or not re.fullmatch("[0-9a-f]{64}", v):
    sys.exit(1)
print(v)' <<<"$answer")" || fail "the journal answer holds no launch hash"
if [ -n "$kept" ]; then
  [ "$kept" = "$launch" ] || fail "the exchange serves the journal $launch, not $kept that this state launched; run wipe.sh $chain first"
else
  printf '%s\n' "$launch" > "$state/launch"
fi
export FBX_STAGING_JOURNAL="$launch" FBX_STAGING_WALLET="fbx-staging-${launch:0:16}"
compose up -d --wait custody || { compose logs --no-color --tail 40 custody >&2 || true; fail "the custody service did not start"; }

if ! systemctl --user is-active --quiet "$timer.timer"; then
  systemctl --user reset-failed "$timer.timer" "$timer.service" >/dev/null 2>&1 || true
  systemd-run --user --quiet --unit "$timer" --on-calendar "$(utc "$deadline")" --timer-property=AccuracySec=1s \
    --setenv=PATH="$PATH" --setenv=HOME="$HOME" ${FBX_STAGING_ROOT:+--setenv=FBX_STAGING_ROOT="$FBX_STAGING_ROOT"} \
    "$BASH" "$here/stop.sh" "$chain" \
    || fail "systemd-run --user could not arm the stop at the deadline; is the user's systemd manager running (loginctl show-user $(id -un) -p Linger)?"
fi
systemctl --user is-active --quiet "$timer.timer" || fail "the stop timer $timer.timer is not active"

page="$(compose port exchange 8081 | head -n 1)"
page_at="http://$page"
[ -z "$origin" ] || page_at="$origin"
echo "PASS: $project is up on $chain: journal $launch, page $page_at, custody $FBX_CUSTODY_IMAGE with the wallet $FBX_STAGING_WALLET, chain volume $FBX_STAGING_CHAIN_VOLUME"
echo "deadline $deadline: the journal was launched at $(utc "$marker_launched"); the stack stops at $(utc "$deadline") ($journal_limit_hours h), then run wipe.sh $chain"
