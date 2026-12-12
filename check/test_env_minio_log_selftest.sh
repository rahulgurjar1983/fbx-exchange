#!/usr/bin/env bash
set -euo pipefail

for tool in sha256sum sed tail df mktemp; do
  command -v "$tool" >/dev/null || { echo "FAIL: $tool is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
work="$(mktemp -d)"
tag="$(printf '%s' "$work" | sha256sum | cut -c1-16)"
log="/dev/shm/fbx-minio-$tag.log"
finish() {
  rm -rf "$work" "/dev/shm/fbx-minio-$tag" "/dev/shm/fbx-minio-$tag.pid" "$log"
}
trap finish EXIT

mkdir -p "$work/check" "$work/bin"
cp "$here/test_env.sh" "$here/remove_test_db.sh" "$work/check/"
printf '#!/usr/bin/env bash\necho boom >&2\nexit 3\n' >"$work/minio"
chmod +x "$work/minio"
got="$(sha256sum "$work/minio" | cut -d ' ' -f 1)"
sed -i "s|^minio_sha256=.*|minio_sha256=$got|" "$work/check/test_env.sh"
grep -qx "minio_sha256=$got" "$work/check/test_env.sh" || { echo "FAIL: could not point the copied test_env.sh at the stand-in MinIO" >&2; exit 1; }

cat >"$work/bin/docker" <<'SH'
#!/usr/bin/env bash
case "$1" in
  ps) ;;
  run) echo fbx-selftest-db ;;
  port) echo 127.0.0.1:5432 ;;
  exec) exit 0 ;;
  rm) ;;
  *) exit 0 ;;
esac
SH
chmod +x "$work/bin/docker"

rc=0
PATH="$work/bin:$PATH" MINIO_BIN="$work/minio" "$work/check/test_env.sh" >"$work/out" 2>"$work/err" || rc=$?
[ "$rc" != 0 ] || { echo "FAIL: test_env.sh passed while its MinIO exited at once" >&2; exit 1; }
grep -q 'MinIO exited; see' "$work/err" || { echo "FAIL: test_env.sh did not keep its MinIO exited message: $(cat "$work/err")" >&2; exit 1; }
grep -q 'boom' "$work/err" || { echo "FAIL: test_env.sh lost what MinIO wrote before it exited: $(cat "$work/err")" >&2; exit 1; }
grep -q '^minio log: boom$' "$work/err" || { echo "FAIL: test_env.sh did not print MinIO's log, marked, on its failure: $(cat "$work/err")" >&2; exit 1; }
grep -q 'MinIO space: .* /dev/shm' "$work/err" || { echo "FAIL: test_env.sh did not print /dev/shm's space: $(cat "$work/err")" >&2; exit 1; }
grep -q 'MinIO pid [0-9]* exited with status 3' "$work/err" || { echo "FAIL: test_env.sh did not say MinIO exited with status 3: $(cat "$work/err")" >&2; exit 1; }
[ ! -s "$work/out" ] || { echo "FAIL: test_env.sh printed an environment after its MinIO exited: $(cat "$work/out")" >&2; exit 1; }

echo "PASS: test_env.sh, when its MinIO exits at once, fails with its usual message and prints MinIO's own last lines marked, /dev/shm's space and how its pid ended before anything removes the log"
