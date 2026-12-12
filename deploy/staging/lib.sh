journal_limit_hours=24

refuse() {
  echo "refused: $*" >&2
  exit 2
}

staging_args() {
  chain="${1:-testnet4}"
  case "$chain" in
    testnet4) project=fbx-staging ;;
    regtest) project=fbx-staging-check ;;
    *) refuse "the chain '$chain' is not testnet4 or regtest" ;;
  esac
  [ -z "${COMPOSE_PROJECT_NAME+set}" ] || [ "$COMPOSE_PROJECT_NAME" = "$project" ] \
    || refuse "COMPOSE_PROJECT_NAME is '$COMPOSE_PROJECT_NAME'; the $chain stack is always the project $project, and these scripts never touch another"
  local t
  for t in docker openssl python3 curl git systemd-run systemctl sha256sum mktemp id mkdir chmod rm mv cmp stat cat tr cut grep sed head tail od ls dirname date; do
    command -v "$t" >/dev/null || { echo "$t is required" >&2; exit 1; }
  done
  deploy="$(cd "$here/.." && pwd -P)"
  state="${FBX_STAGING_ROOT:-$HOME/.local/state}/$project"
  marker="$project-marker"
  timer="fbx-staging-stop-$project"
  files=(-f "$deploy/compose.yaml" -f "$deploy/compose.identity.yaml" -f "$here/compose.staging.yaml")
  [ "$chain" != regtest ] || files+=(-f "$here/compose.staging-regtest.yaml")
  export FBX_STAGING_STATE="$state" FBX_SECRETS="$state/secrets" FBX_ENVIRONMENT=local
  export FBX_STAGING_CHAIN_VOLUME="$project-$chain-chain" FBX_TAG="$project"
  if [ "${FBX_STAGING_FREE_PORTS:-}" = 1 ]; then
    export FBX_PORT= FBX_MAIL_PORT=
  else
    export FBX_PORT=8080 FBX_MAIL_PORT=8025
  fi
  FBX_UID="$(id -u)"
  FBX_GID="$(id -g)"
  export FBX_UID FBX_GID
  unset COMPOSE_FILE COMPOSE_PROFILES COMPOSE_PROJECT_NAME
}

no_more_args() {
  [ "$#" -le 1 ] || refuse "usage: $0 [testnet4|regtest]"
}

marker_read() {
  local labels
  labels="$(docker volume inspect -f '{{json .Labels}}' "$marker" 2>/dev/null)" || return 1
  read -r marker_owner marker_chain marker_launched < <(python3 -I -c 'import json, sys
v = json.loads(sys.argv[1]) or {}
print(v.get("fbx.staging.owner", "-"), v.get("fbx.staging.chain", "-"), v.get("fbx.staging.launched", "-"))' "$labels") \
    || return 1
}

own_marker() {
  marker_read || refuse "$project has no ownership marker ($marker): up.sh did not make it, so nothing is touched"
  [ "$marker_owner" = "$project" ] || refuse "the marker $marker names the owner '$marker_owner', not $project: nothing is touched"
  [ "$marker_chain" = "$chain" ] || refuse "$project holds a $marker_chain journal, not $chain: nothing is touched"
  [[ "$marker_launched" =~ ^[0-9]+$ ]] || refuse "the marker $marker holds no launch time: nothing is touched"
  deadline=$((marker_launched + journal_limit_hours * 3600))
}

user_manager() {
  if [ -z "${XDG_RUNTIME_DIR:-}" ]; then
    local runtime="/run/user/$FBX_UID"
    [ -d "$runtime" ] && [ "$(stat -c %u "$runtime")" = "$FBX_UID" ] \
      || { echo "FAIL: XDG_RUNTIME_DIR is unset and $runtime is not this user's, so the stop timer has no user manager" >&2; exit 1; }
    export XDG_RUNTIME_DIR="$runtime"
  fi
  systemctl --user show-environment >/dev/null \
    || { echo "FAIL: the user's systemd manager does not answer (loginctl show-user $(id -un) -p Linger); the stack cannot be stopped at its deadline" >&2; exit 1; }
}

utc() {
  date -u -d "@$1" '+%Y-%m-%d %H:%M:%S UTC'
}

origin_validate() {
  local value="$1"
  [ -n "$value" ] || refuse "the public origin is empty: give https://<hostname>"
  [ "${#value}" -le 253 ] || refuse "the public origin '$value' is longer than a hostname"
  [[ "$value" =~ ^https://[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)+$ ]] \
    || refuse "the public origin '$value' is not https://<hostname> with no port, path or trailing slash"
  [[ "$value" =~ [a-z] ]] || refuse "the public origin '$value' names no hostname"
}

origin_effective() {
  local value="${FBX_STAGING_ORIGIN:-}"
  if [ -z "$value" ] && [ -f "$state/origin" ]; then
    value="$(cat "$state/origin")"
  fi
  [ -z "$value" ] || origin_validate "$value"
  printf '%s' "$value"
}

origin_save() {
  printf '%s\n' "$1" > "$state/.origin.part"
  chmod 600 "$state/.origin.part"
  mv -f "$state/.origin.part" "$state/origin"
}

kratos_render() {
  local target="$1" origin="$2"
  sed -e "s#http://127.0.0.1:8080#${origin}#g" \
    -e 's/^    same_site: Lax$/    same_site: Lax\n    secure: "true"/' \
    "$deploy/kratos/kratos.yml" > "$target.part"
  printf '\ncookies:\n  secure: "true"\n' >> "$target.part"
  chmod 644 "$target.part"
  mv -f "$target.part" "$target"
}

mail_auth_make() {
  local path="$1" password
  [ ! -f "$path" ] || return 0
  password="$(openssl rand -hex 16)" || return 1
  [ -n "$password" ] || return 1
  printf 'fbx:%s\n' "$password" > "$path.part"
  chmod 600 "$path.part"
  mv -f "$path.part" "$path"
}

compose() {
  docker compose -p "$project" --project-directory "$deploy" "${files[@]}" "$@"
}

spki() {
  openssl x509 -in "$1" -pubkey -noout | openssl pkey -pubin -outform DER | sha256sum | cut -d ' ' -f 1
}

leaf_keys() {
  if [ -f "$state/tls/client.pem" ] && [ -f "$state/tls/operator.pem" ]; then
    FBX_CUSTODY_LEAF_KEYS="$(spki "$state/tls/client.pem")"
    FBX_OPERATOR_LEAF_KEYS="$(spki "$state/tls/operator.pem")"
  else
    FBX_CUSTODY_LEAF_KEYS=none
    FBX_OPERATOR_LEAF_KEYS=none
  fi
  [ -n "$FBX_CUSTODY_LEAF_KEYS" ] && [ -n "$FBX_OPERATOR_LEAF_KEYS" ] || { echo "FAIL: the leaves' SPKI digests could not be read" >&2; exit 1; }
  export FBX_CUSTODY_LEAF_KEYS FBX_OPERATOR_LEAF_KEYS
}

stack_env() {
  leaf_keys
  local launch=""
  [ ! -f "$state/launch" ] || launch="$(cat "$state/launch")"
  export FBX_CUSTODY_IMAGE="${FBX_CUSTODY_IMAGE:-fbx-custody:none}" FBX_STAGING_JOURNAL="$launch" FBX_STAGING_WALLET="fbx-staging-${launch:0:16}"
}
