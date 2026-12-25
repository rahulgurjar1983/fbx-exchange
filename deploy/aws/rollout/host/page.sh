set -euo pipefail
usage="usage: page.sh facts | page.sh switch <registry>/fbx-front@sha256:<64 hex> <commit> | page.sh switch base"
mode="${1:?$usage}"
page=/opt/fbx/page.env
fail() { echo "PAGE FAIL $*" >&2; exit 1; }
revision() { docker image inspect -f '{{ index .Config.Labels "org.opencontainers.image.revision" }}' "$1"; }
base="$(sed -nE 's/^FBX_FRONT_IMAGE=(.*)$/\1/p' /opt/fbx/host.env)"
[ -n "$base" ] || fail "/opt/fbx/host.env names no FBX_FRONT_IMAGE"
project() { docker ps -a --filter label=com.docker.compose.project=fbx --format '{{.Names}}' | sort; }
state() {
  local c
  for c in $(project); do docker inspect -f '{{.Name}} {{.Id}} {{.State.StartedAt}}' "$c"; done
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
    new="$(mktemp "$page.new.XXXXXX")"
    keep="$(mktemp "$page.keep.XXXXXX")"
    changing=no
    trap 'rm -f "$new"; [ "$changing" = yes ] || rm -f "$keep"' EXIT
    had=no
    if [ -f "$page" ]; then cp -p "$page" "$keep"; had=yes; fi
    current=()
    [ "$had" = no ] || current=(--env-file "$keep")
    if [ "$ref" != base ]; then printf 'FBX_PAGE_IMAGE=%s\nFBX_PAGE_COMMIT=%s\n' "$ref" "$3" > "$new"; fi
    chmod 0644 "$new"
    [ "$ref" = base ] || docker pull -q "$ref" >/dev/null
    have="$(docker image inspect -f '{{.Id}}' "$want")" || fail "$want is not on the host"
    now="$("${compose[@]}" "${envs[@]}" "${current[@]}" config --format json)" || fail "docker compose config refused the stack as it is"
    next="$("${compose[@]}" "${envs[@]}" --env-file "$new" config --format json)" || fail "docker compose config refused the stack with the new page image"
    mapfile -t names < <(project)
    running="[]"
    images="[]"
    if [ "${#names[@]}" != 0 ]; then
      running="$(docker inspect "${names[@]}")"
      mapfile -t made < <(python3 -I -c 'import json, sys; print("\n".join(sorted({c["Image"] for c in json.loads(sys.argv[1])})))' "$running")
      images="$(docker image inspect "${made[@]}")"
    fi
    python3 -I -c '
import json, sys
now, nxt = (json.loads(a) for a in sys.argv[1:3])
running, want, base = json.loads(sys.argv[3]), sys.argv[4], sys.argv[5]
made = {i["Id"]: i.get("Config") or {} for i in json.loads(sys.argv[6])}
plain = lambda v: v.replace("$$", "$") if isinstance(v, str) else [plain(x) for x in v] if isinstance(v, list) else v
services, volumes = now["services"], now.get("volumes") or {}
ids = {c["Config"]["Labels"].get("com.docker.compose.service"): c["Id"] for c in running}
found = []
for service in sorted(set(services) - set(ids)):
    found.append("the files give the service %s, but no container of it is there, so the next start of the unit would make one" % service)
for c in running:
    service = c["Config"]["Labels"].get("com.docker.compose.service")
    s = services.get(service)
    if s is None:
        found.append("%s (%s) is not a service of the files, so the next start of the unit would remove it" % (c["Name"].lstrip("/"), service))
        continue
    image = made.get(c.get("Image"), {})
    said = lambda what, got, model: found.append("%s (%s): %s is %r, the files and settings give %r" % (c["Name"].lstrip("/"), service, what, got, model))
    if service != "front" and c["Config"]["Image"] != s.get("image"):
        said("the image", c["Config"]["Image"], s.get("image"))
    env = {k: v for k, _, v in (e.partition("=") for e in c["Config"].get("Env") or [])}
    for k, v in (s.get("environment") or {}).items():
        if v is not None and env.get(k) != plain(v):
            said("the setting " + k, env.get(k), plain(v))
    for key, field in (("entrypoint", "Entrypoint"), ("command", "Cmd")):
        if s.get(key) is not None and c["Config"].get(field) != plain(s[key]):
            said("the " + key, c["Config"].get(field), plain(s[key]))
    if (s.get("user") or image.get("User") or "") != (c["Config"].get("User") or ""):
        said("the user", c["Config"].get("User"), s.get("user") or image.get("User"))
    if bool(s.get("read_only")) != bool(c["HostConfig"].get("ReadonlyRootfs")):
        said("read_only", c["HostConfig"].get("ReadonlyRootfs"), s.get("read_only"))
    mode = s.get("network_mode") or ""
    held = c["HostConfig"].get("NetworkMode") or ""
    wanted = "container:" + ids.get(mode[8:], "?") if mode.startswith("service:") else mode
    if (mode or held.startswith("container:")) and held != wanted:
        said("the network mode", held, mode)
    model = sorted((v["type"], volumes.get(v["source"], {}).get("name", v["source"]) if v["type"] == "volume" else v.get("source"), v["target"])
                   for v in s.get("volumes") or [] if v.get("type") in ("bind", "volume"))
    targets = {v["target"] for v in s.get("volumes") or []}
    mounts = sorted((m["Type"], m.get("Name") if m["Type"] == "volume" else m.get("Source"), m["Destination"])
                    for m in c.get("Mounts") or [] if m.get("Type") in ("bind", "volume")
                    and not (m["Type"] == "volume" and m["Destination"] in (image.get("Volumes") or {}) and m["Destination"] not in targets))
    if model != mounts:
        said("the mounts", mounts, model)
    tmpfs = sorted(t.split(":")[0] for t in s.get("tmpfs") or [])
    if tmpfs != sorted((c["HostConfig"].get("Tmpfs") or {}).keys()):
        said("the tmpfs mounts", sorted((c["HostConfig"].get("Tmpfs") or {}).keys()), tmpfs)
if nxt["services"].get("front", {}).get("image") != want or nxt["services"].get("net", {}).get("image") != base:
    found.append("the new page image gives front %s and net %s, not front %s and net %s" % (nxt["services"].get("front", {}).get("image"), nxt["services"].get("net", {}).get("image"), want, base))
strip = lambda listed: {k: (dict(v, image=None) if k == "front" else v) for k, v in listed.items()}
moved = sorted(k for k in set(services) | set(nxt["services"]) if strip(services).get(k) != strip(nxt["services"]).get(k))
if moved:
    found.append("the new page image changes more than the front image: %s" % ", ".join(moved))
print("; ".join(found))
sys.exit(1 if found else 0)
' "$now" "$next" "$running" "$want" "$base" "$images" >&2 || fail "what runs is not what the files and settings give, or the new page image changes more than the front image; nothing changed"
    before="$(state | grep -v '^/fbx-front-1 ')"
    put_back() {
      local back
      if [ "$had" = yes ]; then
        if ! { back="$(mktemp "$page.back.XXXXXX")" && cp -p "$keep" "$back" && mv -f "$back" "$page"; }; then fail "$1; putting $page back failed: its previous content is kept in $keep"; fi
      else
        rm -f "$page" || fail "$1; removing $page failed"
      fi
      "${compose[@]}" "${envs[@]}" "${current[@]}" up -d --no-deps --no-build front >/dev/null 2>&1 || echo "PAGE FAIL the front could not be made again on the file put back" >&2
      rm -f "$keep"
      fail "$1; $page is as it was before this switch"
    }
    target=()
    changing=yes
    if [ "$ref" = base ]; then rm -f "$page"; else mv -f "$new" "$page"; target=(--env-file "$page"); fi
    "${compose[@]}" "${envs[@]}" "${target[@]}" up -d --no-deps --no-build front >/dev/null || put_back "docker compose up of the front failed"
    after="$(state | grep -v '^/fbx-front-1 ')"
    [ "$before" = "$after" ] || put_back "a container other than fbx-front-1 changed: before [$before], after [$after]"
    [ "$(docker inspect -f '{{.Config.Image}} {{.Image}}' fbx-front-1)" = "$want $have" ] || put_back "fbx-front-1 does not run $want"
    rm -f "$keep"
    echo "PAGE switched $want $(revision "$want")"
    ;;
  *) fail "$usage" ;;
esac
echo DONE
