set -euo pipefail
usage="usage: page.sh facts | page.sh switch <registry>/fbx-front@sha256:<64 hex> <commit> | page.sh switch base"
mode="${1:?$usage}"
page=/opt/fbx/page.env
fail() { echo "PAGE FAIL $*" >&2; exit 1; }
revision() { docker image inspect -f '{{ index .Config.Labels "org.opencontainers.image.revision" }}' "$1"; }
base="$(sed -nE 's/^FBX_FRONT_IMAGE=(.*)$/\1/p' /opt/fbx/host.env)"
[ -n "$base" ] || fail "/opt/fbx/host.env names no FBX_FRONT_IMAGE"
state() {
  local c
  for c in $(docker ps -a --filter label=com.docker.compose.project=fbx --format '{{.Names}}' | sort); do
    docker inspect -f '{{.Name}} {{.Id}} {{.State.StartedAt}}' "$c"
  done
}
case "$mode" in
  facts)
    [ "$#" = 1 ] || fail "$usage"
    for c in exchange front; do
      ref="$(docker inspect -f '{{.Config.Image}}' "fbx-$c-1")"
      echo "PAGE $c $ref $(revision "$ref")"
    done
    echo "PAGE base $base"
    if [ -f "$page" ]; then echo "PAGE env $(sed -nE 's/^FBX_PAGE_IMAGE=(.*)$/\1/p' "$page")"; else echo "PAGE env none"; fi
    if systemctl show -p EnvironmentFiles --value fbx-pilot | grep -qE "^$page "; then echo "PAGE unit reads $page"; else echo "PAGE unit ignores $page"; fi
    ;;
  switch)
    ref="${2:?$usage}"
    want="$ref"
    if [ "$ref" = base ]; then
      [ "$#" = 2 ] || fail "$usage"
      want="$base"
    else
      [ "$#" = 3 ] && [[ "$ref" =~ ^[a-z0-9][a-z0-9.:/-]*/fbx-front@sha256:[0-9a-f]{64}$ ]] && [[ "$3" =~ ^[0-9a-f]{40}$ ]] || fail "$usage"
    fi
    envs=()
    reads=no
    while read -r file flag; do
      [ -n "$file" ] || continue
      if [ "$file" = "$page" ]; then reads=yes; continue; fi
      if [ -f "$file" ]; then envs+=(--env-file "$file"); elif [ "$flag" != "(ignore_errors=yes)" ]; then fail "the unit reads $file, which is missing"; fi
    done <<<"$(systemctl show -p EnvironmentFiles --value fbx-pilot)"
    [ "$reads" = yes ] || fail "the unit fbx-pilot does not read $page, so its next start would put back the front image host.env names; a full rollout of a commit that holds the page release comes first"
    dir="$(docker inspect -f '{{ index .Config.Labels "com.docker.compose.project.working_dir" }}' fbx-front-1)"
    files="$(docker inspect -f '{{ index .Config.Labels "com.docker.compose.project.config_files" }}' fbx-front-1)"
    [ -n "$dir" ] && [ -n "$files" ] || fail "fbx-front-1 does not name the Compose files it was made from"
    compose=(docker compose -p fbx --project-directory "$dir")
    IFS=, read -r -a listed <<<"$files"
    for f in "${listed[@]}"; do compose+=(-f "$f"); done
    new="$(mktemp "$page.XXXXXX")"
    trap 'rm -f "$new"' EXIT
    if [ "$ref" != base ]; then printf 'FBX_PAGE_IMAGE=%s\nFBX_PAGE_COMMIT=%s\n' "$ref" "$3" > "$new"; fi
    chmod 0644 "$new"
    [ "$ref" = base ] || docker pull -q "$ref" >/dev/null
    have="$(docker image inspect -f '{{.Id}}' "$want")" || fail "$want is not on the host"
    current=()
    [ ! -f "$page" ] || current=(--env-file "$page")
    now="$("${compose[@]}" "${envs[@]}" "${current[@]}" config --format json)" || fail "docker compose config refused the stack as it is"
    next="$("${compose[@]}" "${envs[@]}" --env-file "$new" config --format json)" || fail "docker compose config refused the stack with the new page image"
    running=""
    for c in $(docker ps -a --filter label=com.docker.compose.project=fbx --format '{{.Names}}'); do
      running+="$(docker inspect -f '{{ index .Config.Labels "com.docker.compose.service" }} {{.Config.Image}}' "$c")"$'\n'
    done
    python3 -I -c '
import json, sys
now, nxt = (json.loads(a)["services"] for a in sys.argv[1:3])
want, base = sys.argv[4], sys.argv[5]
found = []
for line in sys.argv[3].splitlines():
    service, _, image = line.partition(" ")
    if service in now and now[service].get("image") != image:
        found.append("%s runs %s, but the files and settings give %s" % (service, image, now[service].get("image")))
if nxt.get("front", {}).get("image") != want or nxt.get("net", {}).get("image") != base:
    found.append("the new page image gives front %s and net %s, not front %s and net %s" % (nxt.get("front", {}).get("image"), nxt.get("net", {}).get("image"), want, base))
strip = lambda services: {k: (dict(v, image=None) if k == "front" else v) for k, v in services.items()}
moved = sorted(k for k in set(now) | set(nxt) if strip(now).get(k) != strip(nxt).get(k))
if moved:
    found.append("the new page image changes more than the front image: %s" % ", ".join(moved))
print("; ".join(found))
sys.exit(1 if found else 0)
' "$now" "$next" "$running" "$want" "$base" >&2 || fail "the stack would change more than the front image, or does not match what runs; nothing changed"
    before="$(state | grep -v '^/fbx-front-1 ')"
    if [ "$ref" = base ]; then rm -f "$page"; else mv "$new" "$page"; envs+=(--env-file "$page"); fi
    "${compose[@]}" "${envs[@]}" up -d --no-deps --no-build front >/dev/null
    after="$(state | grep -v '^/fbx-front-1 ')"
    [ "$before" = "$after" ] || fail "a container other than fbx-front-1 changed: before [$before], after [$after]"
    [ "$(docker inspect -f '{{.Config.Image}} {{.Image}}' fbx-front-1)" = "$want $have" ] || fail "fbx-front-1 does not run $want"
    echo "PAGE switched $want $(revision "$want")"
    ;;
  *) fail "$usage" ;;
esac
echo DONE
