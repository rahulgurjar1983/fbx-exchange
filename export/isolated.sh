#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C

die() { echo "FAIL $*" >&2; exit 1; }

[ "$#" -eq 1 ] || die "usage: export/isolated.sh <out-dir>"
[ -d "$1" ] || die "$1 is not a directory"
for tool in git cargo python3 docker tar sha256sum; do
  command -v "$tool" >/dev/null 2>&1 || die "$tool is not installed; the isolation proof needs it"
done
[ -n "${FBX_CI_TOOLS:-}" ] || die "FBX_CI_TOOLS is required: the actionlint download is cached there"

work="$(mktemp -d)"
tree="$work/tree"
cleanup() {
  if [ -x "$tree/check/test_env.sh" ]; then (cd "$tree" && check/test_env.sh stop >/dev/null 2>&1) || true; fi
  rm -rf "$work"
}
trap cleanup EXIT
cp -a "$1" "$tree"
cd "$tree"
git init -q
git add -A -f
git -c user.name=isolated -c user.email=isolated@example.test -c commit.gpgsign=false commit -qm "the exported tree"
export CARGO_TARGET_DIR="$work/target"

step() {
  echo "== $*"
  "$@" || die "$* failed in the exported tree"
}

nightly="$(python3 -c 'import sys; sys.path.insert(0, "check"); import fuzz_journal; print(fuzz_journal.NIGHTLY)')"
step cargo +1.96.0 metadata --locked --format-version 1 --no-deps -q > /dev/null
step cargo "+$nightly" metadata --offline --format-version 1 -q --manifest-path fuzz/Cargo.toml > /dev/null
step cargo +1.96.0 fmt --all --check
step cargo +1.96.0 clippy --workspace --all-targets --locked -j 8 -- -D warnings
step cargo +1.96.0 test --workspace --locked --no-run -j 8

version="$(python3 -c 'import sys, yaml; print(yaml.safe_load(open(sys.argv[1]))["env"]["ACTIONLINT_VERSION"])' .github/workflows/ci.yml)"
sha="$(python3 -c 'import sys, yaml; print(yaml.safe_load(open(sys.argv[1]))["env"]["ACTIONLINT_SHA256"])' .github/workflows/ci.yml)"
archive="$(check/ci_download.sh "https://github.com/rhysd/actionlint/releases/download/v$version/actionlint_${version}_linux_amd64.tar.gz" "$sha" "actionlint-$version.tar.gz")"
mkdir "$work/actionlint"
tar -xzf "$archive" -C "$work/actionlint" actionlint
"$work/actionlint/actionlint" -version | head -n 1 | grep -qxF "$version" || die "the unpacked actionlint is not $version"
step "$work/actionlint/actionlint" -no-color
step python3 check/repodocs.py check
step python3 -I check/ci_classes.py check
step check/ci_changes_selftest.sh

eval "$(check/test_env.sh)"
python3 - .github/workflows/ci.yml > "$work/selftests" <<'PY'
import sys
import yaml
steps = yaml.safe_load(open(sys.argv[1]))["jobs"]["selftests"]["steps"]
run = [s["run"] for s in steps if s.get("name") == "spec checks and the self-tests of the check scripts"]
if len(run) != 1:
    sys.exit("the selftests job has no single step of spec checks and self-tests")
lines = [line.strip() for line in run[0].splitlines() if line.strip().startswith(("python3 ", "check/"))]
print("\n".join(lines))
PY
cat >> "$work/selftests" <<'EOF'
python3 check/timing_literals.py
python3 check/network_literals.py
python3 -I check/migrations_additive.py
python3 -I check/migrations_additive_selftest.py
python3 -I check/openapi_check.py
python3 -I check/openapi_check_selftest.py
python3 -I check/page_contrast_selftest.py
python3 -I check/page_logo_selftest.py
python3 -I check/front_fingerprint_selftest.py
python3 -I check/page_e2e/clients_selftest.py
python3 -I check/page_e2e/waits_selftest.py
check/test_db_volume_foreign_selftest.sh
EOF
fails=0
while IFS= read -r line; do
  echo "== $line"
  if ! bash -c "$line" > "$work/out" 2>&1; then
    tail -n 20 "$work/out"
    echo "FAIL $line"
    fails=$((fails + 1))
  else
    tail -n 1 "$work/out"
  fi
done < "$work/selftests"
[ "$fails" = 0 ] || die "$fails check scripts failed in the exported tree"
echo "PASS the exported tree builds, lints and links its tests alone, and its workflows, docs, class table and $(wc -l < "$work/selftests") check scripts pass without the private repository"
