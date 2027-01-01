set -euo pipefail
chain_rows_max=100000
from="${1:?usage: chain.sh <first seq>}"
[[ "$from" =~ ^[0-9]+$ ]] || { echo "the first seq is a whole number" >&2; exit 1; }
journal_exclude_dump
head="$(journal_read head)"
[[ "$head" =~ ^[0-9]+$ ]] || { echo "the journal gives no head" >&2; exit 1; }
if [ "$from" -lt 1 ] || [ "$from" -gt "$head" ] || [ "$((head - from + 1))" -gt "$chain_rows_max" ]; then
  echo "chain.sh from $from to the head $head is outside chain_rows_max ($chain_rows_max rows); it checks a window, never the whole journal" >&2
  exit 1
fi
journal_read chain "$from" "$head"
echo DONE
