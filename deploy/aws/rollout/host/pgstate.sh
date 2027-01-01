set -euo pipefail
journal_exclude_dump
echo "T $(date -u +%FT%T.%3NZ)"
journal_read state
echo "EXCH $(docker inspect -f '{{.Config.Image}} {{.State.StartedAt}} restarts={{.RestartCount}}' fbx-exchange-1)"
echo DONE
