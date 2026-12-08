set -euo pipefail
mode="${1:-full}"
case "$mode" in full | quick | indexes | measure) ;; *) echo "usage: warm.sh full|quick|indexes|measure" >&2; exit 1 ;; esac
q() { docker exec -u postgres fbx-postgres-1 psql -X -At -v ON_ERROR_STOP=1 -d journal -c "$1" </dev/null; }
rels=$(q "SELECT r::text || ' ' || pg_relation_filepath(r) || ' ' || pg_relation_size(r)/1048576 FROM unnest('{journal,journal_kind_seq,journal_pkey,journal_hash_key}'::regclass[]) r")
heap=$(echo "$rels" | awk '$1=="journal"{print $2}'); heapmb=$(echo "$rels" | awk '$1=="journal"{print $3}')
kind=$(echo "$rels" | awk '$1=="journal_kind_seq"{print $2}'); pkey=$(echo "$rels" | awk '$1=="journal_pkey"{print $2}'); hkey=$(echo "$rels" | awk '$1=="journal_hash_key"{print $2}')
MP=$(docker inspect -f '{{range .Mounts}}{{if eq .Destination "/var/lib/postgresql/data"}}{{.Source}}{{end}}{{end}}' fbx-postgres-1)
cached() {
python3 -I - "$MP" "$heap" "$kind" "$pkey" "$hkey" <<'PY'
import ctypes, os, sys
libc = ctypes.CDLL("libc.so.6", use_errno=True)
libc.mmap.restype = ctypes.c_void_p
libc.mmap.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_long]
libc.munmap.argtypes = [ctypes.c_void_p, ctypes.c_size_t]
libc.mincore.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_ubyte)]
P = os.sysconf("SC_PAGE_SIZE")
def res(p):
    s = os.path.getsize(p)
    if not s: return 0, 0
    n = (s + P - 1) // P; fd = os.open(p, os.O_RDONLY)
    a = libc.mmap(None, s, 1, 1, fd, 0); v = (ctypes.c_ubyte * n)(); libc.mincore(a, s, v); libc.munmap(a, s); os.close(fd)
    return n, sum(x & 1 for x in v)
root = sys.argv[1]; out = []
for name, rel in zip(("heap", "kind_seq", "pkey", "hash_key"), sys.argv[2:]):
    b = os.path.join(root, rel); d = os.path.dirname(b)
    t = c = 0
    for p in [b] + sorted(os.path.join(d, x) for x in os.listdir(d) if os.path.join(d, x).startswith(b + ".")):
        x, y = res(p); t += x; c += y
    out.append(f"{name} {c*P/1048576:.1f}/{t*P/1048576:.1f}")
print("CACHED " + "; ".join(out))
PY
}
echo "WARM_$mode T $(date -u +%FT%T.%3NZ) heap ${heapmb}MB $heap kind_seq $kind pkey $pkey hash_key $hkey"
if [ "$mode" = full ]; then echo "BEFORE $(cached)"; fi
if [ "$mode" = measure ]; then echo "NOW $(date -u +%FT%T.%3NZ) $(cached)"; echo DONE; exit 0; fi
s=$(date +%s.%N)
if [ "$mode" = indexes ]; then heapcmd=":"; else
  last=$(docker exec -u postgres fbx-postgres-1 sh -c "cd \"\$PGDATA\"; ls $heap $heap.[0-9]* 2>/dev/null | sort -t. -k2 -n | tail -1")
  lastmb=$(docker exec -u postgres fbx-postgres-1 sh -c "cd \"\$PGDATA\"; echo \$(( \$(stat -c %s $last) / 1048576 ))")
  skip=$(( lastmb > 64 ? lastmb - 64 : 0 ))
  heapcmd="dd if=$last of=/dev/null bs=1M skip=$skip status=none"
fi
rc=0
docker exec -u postgres fbx-postgres-1 sh -c "set -e; cd \"\$PGDATA\"; $heapcmd; for f in $kind $kind.[0-9]* $pkey $pkey.[0-9]* $hkey $hkey.[0-9]*; do if [ -f \"\$f\" ]; then dd if=\"\$f\" of=/dev/null bs=1M status=none; fi; done" || rc=$?
echo "WARM_$mode rc=$rc took $(awk -v a="$(date +%s.%N)" -v b="$s" 'BEGIN{printf "%.2f", a-b}') s heap_cmd: $heapcmd"
if [ "$mode" != quick ]; then echo "AFTER $(cached)"; fi
[ "$rc" = 0 ] || exit "$rc"
echo DONE
