#!/bin/sh
set -eu
container="${1:?usage: restart-unless-started.sh <container> <epoch seconds when the play began>}"
since="${2:?usage: restart-unless-started.sh <container> <epoch seconds when the play began>}"
started="$(docker inspect -f '{{.State.StartedAt}}' "$container")"
began="$(date -d "$started" +%s)"
if [ "$began" -ge "$since" ]; then
  echo "kept $container: it started at $started, after this play began"
  exit 0
fi
docker restart "$container" >/dev/null
echo "restarted $container: it started at $started, before this play began"
