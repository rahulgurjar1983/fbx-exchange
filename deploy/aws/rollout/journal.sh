journal_exclude_dump() {
  local marker="${FBX_RELEASE_LOCK:-/opt/fbx/release.lock}"
  exec 8>>"$marker.journal-dump"
  if ! flock -x -w "${FBX_ROLLOUT_DUMP_WAIT:?missing journal dump wait budget}" 8; then
    echo "STOP journal-dump: a journal dump holds the host's dump lock; the rollout waited ${FBX_ROLLOUT_DUMP_WAIT} s, touched nothing and stops; run it again after the dump" >&2
    return 1
  fi
}

journal_statement() {
  local arg rows="${FBX_ROLLOUT_JOURNAL_ROWS:?missing rollout journal row budget}" tail="${FBX_ROLLOUT_JOURNAL_TAIL_ROWS:?missing rollout journal tail budget}"
  [[ "$rows" =~ ^[1-9][0-9]*$ && "$tail" =~ ^[1-9][0-9]*$ ]] || return 1
  case "$1" in
    hash | prev | orders | chain | copy)
      [ "$#" -ge 2 ] || return 1
      for arg in "${@:2}"; do [[ "$arg" =~ ^[0-9]+$ ]] || { printf 'rollout journal statement %s takes whole numbers, not %s\n' "$1" "$arg" >&2; return 1; }; done ;;
    not_paid)
      [[ "${2:-}" =~ ^\'[0-9a-f]{32}\'(,\'[0-9a-f]{32}\')*$ ]] || { printf 'rollout journal statement not_paid takes quoted generations\n' >&2; return 1; } ;;
  esac
  case "$1" in
    head) printf '%s\n' 'SELECT coalesce((SELECT seq FROM journal ORDER BY seq DESC LIMIT 1), 0);' ;;
    first) printf '%s\n' 'SELECT coalesce((SELECT seq FROM journal ORDER BY seq LIMIT 1), 0);' ;;
    hash) printf '%s\n' "SELECT encode(hash, 'hex') FROM journal WHERE seq = $2;" ;;
    prev) printf '%s\n' "SELECT line::jsonb->>'prev' FROM journal WHERE seq = $2;" ;;
    state) cat <<'SQL'
SELECT 'J_HEAD ' || (SELECT seq FROM journal ORDER BY seq DESC LIMIT 1)
UNION ALL SELECT 'SNAPSHOT_SEQ ' || coalesce((SELECT seq FROM journal WHERE kind BETWEEN 'snapshot' AND 'snapshot'
    ORDER BY kind DESC, seq DESC LIMIT 1)::text, 'none')
UNION ALL SELECT 'LEASE ' || epoch || '|' || holder FROM lease
UNION ALL SELECT 'STAT journal seq_scan ' || seq_scan || ' seq_tup_read ' || seq_tup_read || ' idx_scan ' || coalesce(idx_scan, 0) || ' n_live_tup ' || n_live_tup FROM pg_stat_user_tables WHERE relname = 'journal'
UNION ALL SELECT 'PG_START ' || pg_postmaster_start_time()
UNION ALL SELECT 'REFINERY ' || string_agg(version::text, ',' ORDER BY version) FROM refinery_schema_history;
SQL
      ;;
    snapshots) cat <<'SQL'
WITH recent AS MATERIALIZED (
    SELECT seq, line, epoch FROM journal WHERE kind BETWEEN 'snapshot' AND 'snapshot'
    ORDER BY kind DESC, seq DESC LIMIT 3
)
SELECT 'HEAD ' || (SELECT seq FROM journal ORDER BY seq DESC LIMIT 1)
UNION ALL SELECT 'NEWEST_SNAPSHOT seq ' || seq || ' time ' || (line::jsonb->>'time') || ' epoch ' || epoch
    FROM (SELECT * FROM recent ORDER BY seq DESC LIMIT 1) newest
UNION ALL SELECT 'SNAPSHOTS_LAST_3 ' || string_agg(seq::text || '@' || substr(line::jsonb->>'time', 12, 8), ' ' ORDER BY seq) FROM recent;
SQL
      ;;
    snapshot_format) printf '%s\n' "SELECT line::jsonb->'body'->>'format' FROM journal WHERE kind BETWEEN 'snapshot' AND 'snapshot' ORDER BY kind DESC, seq DESC LIMIT 1;" ;;
    starts) cat <<SQL
SELECT encode(generation, 'hex') || chr(9) || line
FROM (VALUES ('launch'), ('format_upgrade'), ('region_loss_recovery')) AS kinds(kind)
CROSS JOIN LATERAL (
    SELECT seq, generation, line FROM journal WHERE kind BETWEEN kinds.kind AND kinds.kind
    ORDER BY kind, seq LIMIT $((rows + 1))
) starts
ORDER BY seq LIMIT $((rows + 1));
SQL
      ;;
    generation) printf '%s\n' "SELECT encode(generation, 'hex') FROM journal ORDER BY seq DESC LIMIT 1;" ;;
    not_paid) cat <<SQL
SELECT CASE WHEN count(*) > $rows THEN 'over-budget'
    ELSE (count(*) FILTER (WHERE line::jsonb #>> '{body,outcome}' = 'not_paid' AND encode(generation, 'hex') IN ($2)))::text END
FROM (SELECT line, generation FROM journal WHERE kind BETWEEN 'attempt_resolved' AND 'attempt_resolved'
      ORDER BY kind, seq LIMIT $((rows + 1))) resolutions;
SQL
      ;;
    record) cat <<SQL
WITH head AS MATERIALIZED (
    SELECT seq, generation FROM journal ORDER BY seq DESC LIMIT 1
), cut AS MATERIALIZED (
    SELECT tips.tip, coalesce(w.through, 0) AS through, w.through_hash, w.breach, w.id IS NOT NULL AS walked
    FROM (SELECT coalesce((SELECT seq FROM head), 0) AS tip) tips
    LEFT JOIN archive_walk w ON w.id = 1
), starts AS MATERIALIZED (
    SELECT generation FROM (VALUES ('launch'), ('format_upgrade'), ('region_loss_recovery')) kinds(kind)
    CROSS JOIN LATERAL (
        SELECT generation FROM journal WHERE kind BETWEEN kinds.kind AND kinds.kind
        ORDER BY kind, seq LIMIT $((rows + 1))
    ) starts LIMIT $((rows + 1))
), generations AS (
    SELECT generation FROM starts UNION SELECT generation FROM head
)
SELECT 'J_HEAD ' || tip || ' count ' || CASE
    WHEN through > tip THEN 'unproved-prefix'
    WHEN through <> 0 AND through_hash IS DISTINCT FROM (SELECT hash FROM journal WHERE seq = cut.through) THEN 'unproved-prefix'
    WHEN walked AND tip - through <= $tail THEN (through + (SELECT count(*) FROM (
        SELECT seq FROM journal WHERE seq > cut.through AND seq <= cut.tip ORDER BY seq LIMIT $((tail + 1))
    ) tail))::text
    ELSE 'unproven beyond ' || through || ' tail ' || (SELECT count(*) FROM (
        SELECT seq FROM journal WHERE seq > cut.tip - $tail AND seq <= cut.tip ORDER BY seq LIMIT $((tail + 1))
    ) tail) || ' of ' || least($tail, tip) END
FROM cut
UNION ALL SELECT 'J_GEN ' || CASE WHEN (SELECT count(*) FROM starts) > $rows THEN 'over-budget'
    ELSE coalesce(string_agg(encode(generation, 'hex'), ',' ORDER BY generation), 'none') END FROM generations
UNION ALL SELECT 'SEG max_last ' || coalesce((SELECT last FROM segment ORDER BY last DESC LIMIT 1), 0)
UNION ALL SELECT CASE WHEN walked THEN 'WALK through ' || through || ' breach ' || coalesce(breach::text, 'NULL') ELSE 'WALK none' END FROM cut
UNION ALL SELECT 'REFINERY ' || max(version) FROM refinery_schema_history;
SQL
      ;;
    orders) cat <<SQL
SELECT line FROM journal
WHERE seq > $(($2 > rows ? $2 - rows : 0)) AND seq <= $2
  AND kind IN ('order_accepted', 'order_cancelled', 'cancel_all', 'order_expired', 'fill',
               'order_modified', 'order_replaced', 'account_opened', 'faucet_credit')
ORDER BY seq;
SQL
      ;;
    chain) cat <<SQL
SELECT 'CHAIN count=' || count(*) || ' max=' || max(seq) || ' gaps=' || count(*) FILTER (WHERE ls IS NOT NULL AND seq <> ls + 1)
 || ' bad_hash=' || count(*) FILTER (WHERE hash <> sha256(convert_to(line, 'UTF8')))
 || ' bad_prev=' || count(*) FILTER (WHERE ls IS NOT NULL AND (line::jsonb)->>'prev' <> encode(lh, 'hex'))
 || ' epochs=' || min(epoch) || '..' || max(epoch)
FROM (SELECT seq, hash, line, epoch, lag(seq) OVER (ORDER BY seq) ls, lag(hash) OVER (ORDER BY seq) lh
      FROM journal WHERE seq BETWEEN $2 AND $3) window_rows;
SQL
      ;;
    copy) printf '%s\n' "COPY (SELECT seq, generation, line, hash, epoch FROM journal WHERE seq > $2 AND seq <= $3 ORDER BY seq) TO STDOUT;" ;;
    *) printf 'Unknown rollout journal statement %s\n' "$1" >&2; return 1 ;;
  esac
}

journal_psql() {
  local statement="${FBX_ROLLOUT_JOURNAL_STATEMENT_MS:?missing rollout journal statement bound}"
  local lock="${FBX_ROLLOUT_JOURNAL_LOCK_MS:?missing rollout journal lock bound}"
  [[ "$statement" =~ ^[1-9][0-9]*$ && "$lock" =~ ^[1-9][0-9]*$ && "$lock" -lt "$statement" ]] || return 1
  {
    cat <<'PSQL'
SELECT pg_backend_pid() AS rollout_backend \gset
\setenv FBX_ROLLOUT_BACKEND :rollout_backend
\! renice -n 19 -p "$FBX_ROLLOUT_BACKEND" >/dev/null && ionice -c 3 -p "$FBX_ROLLOUT_BACKEND"
\if :SHELL_ERROR
\warn 'FAIL: the rollout journal backend could not be given idle priority'
SELECT 1 / 0;
\endif
PSQL
    cat
  } | docker exec -i -u postgres     -e "PGOPTIONS=-c default_transaction_read_only=on -c statement_timeout=$statement -c lock_timeout=$lock -c enable_seqscan=off -c enable_bitmapscan=off -c max_parallel_workers_per_gather=0 -c temp_file_limit=0 -c jit=off"     "${journal_container:-fbx-postgres-1}" "$@" nice -n 19 ionice -c 3 psql -X -q -At -v ON_ERROR_STOP=1 -d journal -f -
}

journal_read() {
  journal_statement "$@" | journal_psql
}

journal_copy() {
  local start="$1" end="$2" low="$1" high="$2" chunk="${FBX_ROLLOUT_JOURNAL_COPY_ROWS:?missing rollout journal copy row budget}" next
  shift 2
  [[ "$start" =~ ^[0-9]+$ && "$end" =~ ^[0-9]+$ ]] || return 1
  [[ "$chunk" =~ ^[1-9][0-9]*$ ]] || return 1
  {
    while [ "$low" -lt "$high" ]; do
      next=$high
      if [ "$((high - low))" -gt "$chunk" ]; then next=$((low + chunk)); fi
      journal_statement copy "$low" "$next" || return
      low=$next
    done
  } | journal_psql "$@" | python3 -I -c '
import sys
seq, end = map(int, sys.argv[1:])
for row in sys.stdin.buffer:
    seq += 1
    if row.split(b"\t", 1)[0] != str(seq).encode() or seq > end:
        sys.exit(f"journal copy did not give row {seq} in sequence")
    sys.stdout.buffer.write(row)
if seq != end:
    sys.exit(f"journal copy ended at {seq}, expected {end}")
' "$start" "$end"
}

journal_load_replay() {
  local db="$1" options="$2"
  shift 2
  [[ "$db" =~ ^fbx_replay_[0-9a-f]{12}$ ]] || return 1
  docker exec -i -u postgres -e "PGOPTIONS=$options" "$journal_container" "$@" nice -n 19 ionice -c 3 \
    psql -X -At -v ON_ERROR_STOP=1 -d "$db" -c 'COPY public.journal (seq, generation, line, hash, epoch) FROM STDIN'
}
