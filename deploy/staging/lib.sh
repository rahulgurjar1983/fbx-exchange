refuse() {
  echo "refused: $*" >&2
  exit 2
}

staging_args() {
  [ "$#" -le 1 ] || refuse "usage: $0 [testnet4|regtest]"
  chain="${1:-testnet4}"
  case "$chain" in
    testnet4 | regtest) ;;
    *) refuse "the chain '$chain' is not testnet4 or regtest" ;;
  esac
  project="${COMPOSE_PROJECT_NAME:-fbx-staging}"
  [[ "$project" =~ ^fbx-staging(-[a-z0-9]+)*$ ]] \
    || refuse "the Compose project '$project' is not fbx-staging or fbx-staging-<suffix>: these scripts never touch another stack"
  local t
  for t in docker openssl python3 curl git sha256sum mktemp id mkdir chmod rm mv cmp stat cat tr cut grep sed head tail od ls dirname; do
    command -v "$t" >/dev/null || { echo "$t is required" >&2; exit 1; }
  done
  deploy="$(cd "$here/.." && pwd -P)"
  state="${FBX_STAGING_ROOT:-$HOME/.local/state}/$project"
  files=(-f "$deploy/compose.yaml" -f "$deploy/compose.identity.yaml" -f "$here/compose.staging.yaml")
  [ "$chain" != regtest ] || files+=(-f "$here/compose.staging-regtest.yaml")
  export FBX_STAGING_STATE="$state" FBX_SECRETS="$state/secrets" FBX_ENVIRONMENT=local
  export FBX_STAGING_CHAIN_VOLUME="$project-$chain-chain"
  FBX_UID="$(id -u)"
  FBX_GID="$(id -g)"
  export FBX_UID FBX_GID
  unset COMPOSE_FILE COMPOSE_PROFILES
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
