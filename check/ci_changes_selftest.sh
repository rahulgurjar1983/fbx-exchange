#!/usr/bin/env bash
set -euo pipefail

for t in git python3; do
  command -v "$t" >/dev/null || { echo "$t is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
script="$here/ci_changes.sh"
classes="$here/ci_classes.py"
table="$here/ci_classes.toml"
tables=("$table")
for f in "$script" "$classes" "$table"; do
  [ -f "$f" ] || { echo "FAIL: $f is missing" >&2; exit 1; }
done
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fails=0
cases=0
all="check docker-smoke fuzz-smoke page-funds page-main quick selftests speed test"
full_pr="$all"
core_pr="check test speed docker-smoke page-main page-funds fuzz-smoke"

g() { git -C "$repo" -c user.name=selftest -c user.email=selftest@invalid -c commit.gpgsign=false "$@"; }

put() {
  mkdir -p "$(dirname "$repo/$1")"
  printf '%s\n' "${2:-$1}" > "$repo/$1"
}

commit() {
  g add -A
  g commit -q --allow-empty -m "$1"
  g rev-parse HEAD
}

fresh() {
  repo="$work/repo-$cases"
  mkdir -p "$repo/check"
  git init -q -b main "$repo"
  cp "$script" "$classes" "${tables[@]}" "$repo/check/"
  put README.md
  put Cargo.toml
  put crates/fbx-core/src/lib.rs
  put crates/fbx-api/src/http.rs
  put crates/fbx-io/migrations/V20__bounded_generation_check.sql
  put deploy/front/site/app.css
  put docs/guide.md
  put .github/workflows/ci.yml
  put fuzz/README.md
  base="$(commit base)"
  g checkout -q -b pr
}

skip_of() {
  local run=" $1 " job out=()
  for job in $all; do
    [[ "$run" == *" $job "* ]] || out+=("\"$job\"")
  done
  local IFS=,
  echo "skip=[${out[*]}]"
}

decide() {
  local out="$work/github-output-$cases"
  : > "$out"
  set +e
  got="$(cd "$work" && GITHUB_OUTPUT="$out" "$repo/check/ci_changes.sh" "$@" 2>"$work/err-$cases")"
  status=$?
  set -e
  if [ "$status" = 0 ] && [ "$(cat "$out")" != "$got" ]; then
    echo "FAIL: the step output '$(cat "$out")' differs from the printed answer '$got'" >&2
    fails=$((fails + 1))
  fi
}

expect() {
  local what="$1" run="$2" want
  shift 2
  cases=$((cases + 1))
  decide "$@"
  if [ "$run" = fail ]; then
    if [ "$status" = 0 ]; then
      echo "FAIL: $what: answered '$got' (exit 0), want a failed step" >&2
      fails=$((fails + 1))
    fi
    return
  fi
  want="$(skip_of "$run")"
  if [ "$status" != 0 ] || [ "$got" != "$want" ]; then
    echo "FAIL: $what: answered '$got' (exit $status: $(cat "$work/err-$cases")), want $want (runs: $run)" >&2
    fails=$((fails + 1))
  fi
}

pr() { expect "$1" "$2" pull_request "$base" "$head"; }

[ -z "${CI_CHANGES_HARNESS:-}" ] || return 0

fresh; put deploy/front/site/app.css "body { margin: 0 }"; head="$(commit page)"
pr "(a) only deploy/front/site/app.css: the page class, none of check, deploy or fuzz" "page-main page-funds"

fresh; put deploy/front/site/index.html; head="$(commit page-index)"
pr "the page's index.html: the page class" "page-main page-funds"

fresh; put deploy/front/site/vendor/qrcode.js; head="$(commit page-vendor)"
pr "a vendored page file: the page class" "page-main page-funds"

fresh; put docs/x.md; head="$(commit docs)"
pr "(b) only docs/x.md: the docs class" ""

fresh; put README.md changed; put docs/guide.md changed; head="$(commit docs-more)"
pr "README and docs: the docs class" ""

fresh; put crates/fbx-api/src/http.rs changed; head="$(commit api)"
pr "(c) crates/fbx-api/src/http.rs, its deposit and withdrawal routes: the crate jobs" "$core_pr"

fresh; put crates/fbx-api/src/service.rs changed; head="$(commit api-service)"
pr "fbx-api's custody lease in service.rs: the crate jobs, fuzz-smoke among them" "$core_pr"

fresh; put crates/fbx-io/migrations/V21__next.sql; head="$(commit migration)"
pr "(d) crates/fbx-io/migrations/V21.sql: FULL" "$full_pr"

fresh; put .github/workflows/ci.yml changed; head="$(commit workflow)"
pr "(e) .github/workflows/ci.yml: FULL" "$full_pr"

fresh; put deploy/front/site/app.css changed; put crates/fbx-api/src/http.rs changed; put docs/x.md; head="$(commit mixed)"
pr "(f) a mixed page, API and docs change: the union" "$core_pr"

fresh; put deploy/front/site/app.css changed; put fuzz/README.md changed; head="$(commit mixed-fuzz)"
pr "(f) a mixed page and fuzz change: the union" "page-main page-funds fuzz-smoke"

fresh; put newtool/run.sh; head="$(commit unknown)"
pr "(g) an unknown new top-level path: FULL" "$full_pr"

fresh; put docs/x.md; put newtool/run.sh; head="$(commit unknown-and-docs)"
pr "(g) an unknown path beside a docs file: FULL" "$full_pr"

fresh; put crates/fbx-core/src/lib.rs changed; head="$(commit core)"
pr "fbx-core, matching and money: the crate jobs, the image and the pages, no self-tests" "$core_pr"

fresh; put crates/fbx-core/src/engine.rs; head="$(commit core-engine)"
pr "fbx-core's engine: the crate jobs, not the node, cert, records or host suite" "$core_pr"

fresh; put crates/fbx-verifier/src/verifier.rs; head="$(commit verifier)"
pr "fbx-verifier, which the exchange image does not hold: the crate jobs" "$core_pr"

fresh; put crates/fbx-operator/src/lib.rs; head="$(commit operator)"
pr "fbx-operator: the crate jobs" "$core_pr"

fresh; put crates/fbx-new/src/lib.rs; head="$(commit new-crate)"
pr "a new crate: the crate jobs" "$core_pr"

fresh; put crates/fbx-budget/tests/budget.rs; head="$(commit budget-test)"
pr "a test of fbx-budget: the crate jobs" "$core_pr"

fresh; put crates/fbx-server/src/writer.rs; head="$(commit writer)"
pr "fbx-server's writer: the crate jobs" "$core_pr"

fresh; put crates/fbx-journal/src/record.rs; head="$(commit record)"
pr "fbx-journal's record formats: the crate jobs" "$core_pr"

fresh; put crates/fbx-io/src/archive.rs; head="$(commit archive)"
pr "fbx-io's archive: the crate jobs" "$core_pr"

fresh; put crates/fbx-core/src/lib.rs changed; put crates/fbx-api/src/http.rs changed; head="$(commit core-and-api)"
pr "fbx-core and fbx-api together: the union" "$core_pr"

fresh; put crates/fbx-api/src/internal_tls.rs; head="$(commit custody-tls)"
pr "the custody link in fbx-api: FULL" "$full_pr"

fresh; put crates/fbx-api/migrations/V3__x.sql; head="$(commit api-migration)"
pr "a migration under fbx-api: FULL" "$full_pr"

fresh; put crates/fbx-api/README.md; head="$(commit crate-readme)"
pr "a crate README, which rustdoc and clippy read: the Rust class" "check test speed"

fresh; put Cargo.lock "changed"; head="$(commit lock)"
pr "Cargo.lock: FULL, so cargo audit and cargo deny run" "$full_pr"

fresh; put .cargo/config.toml "[build]"; head="$(commit cargo-config)"
pr "a new Cargo configuration: FULL" "$full_pr"

fresh; printf 'true\n' >> "$repo/check/ci_changes.sh"; head="$(commit decision)"
pr "a change to the decision script: FULL" "$full_pr"

fresh; printf '\n' >> "$repo/check/ci_classes.toml"; head="$(commit table)"
pr "a change to the class table: FULL" "$full_pr"

fresh; put check/new_helper.py; head="$(commit check-helper)"
pr "a new file under check/ that no entry names: FULL" "$full_pr"

fresh; put check/page_e2e.py; head="$(commit page-check)"
pr "the browser suite's driver, which the identity check imports" "page-main page-funds docker-smoke"

fresh; put fuzz/README.md changed; head="$(commit fuzz)"
pr "fuzz/: the fuzz smoke" "fuzz-smoke"

fresh; put deployx/notes.md; head="$(commit near-names)"
pr "a name that only starts like a listed path: unknown, FULL" "$full_pr"

fresh; put docs.md; head="$(commit near-file)"
pr "a file named like a listed directory: unknown, FULL" "$full_pr"

fresh; head="$(commit empty)"
pr "an empty diff: FULL" "$full_pr"

fresh; head="$base"
pr "a head equal to its base: FULL" "$full_pr"

fresh; g mv deploy/front/site/app.css crates/app.css; head="$(commit rename-out)"
pr "a rename from the page into crates/: both paths, the union" "$core_pr"

fresh; g mv crates/fbx-core/src/lib.rs docs/lib.rs; head="$(commit rename-in)"
pr "a rename from fbx-core into docs/: both paths, the union" "$core_pr"

fresh; for i in $(seq 1 350); do put "docs/many/page-$i.md"; done; head="$(commit many-docs)"
pr "350 docs files: the docs class" ""

fresh; for i in $(seq 1 350); do put "docs/many/page-$i.md"; done; put deploy/front/site/z-last.css; head="$(commit many-and-page)"
pr "350 docs files and one page file: the page class" "page-main page-funds"

fresh; put docs/guide.md changed; head="$(commit behind)"; g checkout -q main; put crates/fbx-core/src/lib.rs "changed on main"; base="$(commit main-moves)"; g checkout -q pr
pr "a docs-only head behind a base that changed fbx-core: the docs class" ""

fresh; g checkout -q --orphan rewritten; g rm -rqf .; mkdir -p "$repo/check"; cp "$script" "$classes" "${tables[@]}" "$repo/check/"; put docs/guide.md rewritten; head="$(commit force-pushed)"
pr "a head force-pushed onto a history unrelated to its base: FULL" "$full_pr"

fresh; put docs/guide.md changed; head="$(commit docs)"
expect "a push to main with a docs-only diff: the main class, which runs every job so the caches stay warm" "$all" push "$base" "$head"
expect "a scheduled run: FULL" "$all" schedule "" ""
expect "a manual run: FULL" "$all" workflow_dispatch "" ""
expect "a merge queue run: FULL" "$all" merge_group "$base" "$head"

fresh; put docs/guide.md changed; head="$(commit docs)"
expect "a base the clone does not have" fail pull_request "$(printf 'f%.0s' {1..40})" "$head"
expect "a head the clone does not have" fail pull_request "$base" "$(printf 'e%.0s' {1..40})"
expect "a short base" fail pull_request "${base:0:12}" "$head"
expect "an empty base" fail pull_request "" "$head"
expect "a base that names a branch" fail pull_request main "$head"
expect "a missing argument" fail pull_request "$base"

fresh; put docs/guide.md changed; : > "$repo/check/ci_classes.toml"; head="$(commit docs)"
pr "an empty class table" fail

fresh; put docs/guide.md changed; printf '[classes]\nfull = []\nmain = ["quick"]\n[paths]\n"docs/*" = "full"\n' > "$repo/check/ci_classes.toml"; head="$(commit docs)"
pr "a glob in the class table" fail

fresh; put docs/guide.md changed; sed -i 's/^"docs" = "docs"$/"docs" = "doc"/' "$repo/check/ci_classes.toml"; head="$(commit docs)"
pr "a path naming a class that does not exist" fail

fresh; put docs/guide.md changed; sed -i '/^full = /s/"selftests", //' "$repo/check/ci_classes.toml"; head="$(commit docs)"
pr "a full class that drops a job a class runs" fail

fresh; put docs/guide.md changed; rm "$repo/check/ci_classes.toml"; head="$(commit docs)"
pr "no class table" fail

fresh; put docs/guide.md changed; rm "$repo/check/ci_classes.py"; head="$(commit docs)"
pr "no classifier" fail

cases=$((cases + 1))
root="$(cd "$here/.." && pwd -P)"
if ! out="$(python3 -I "$classes" check "$root" 2>&1)"; then
  echo "FAIL: the repo's tracked paths and class table: $out" >&2
  fails=$((fails + 1))
fi

small='[classes]\nfull = ["quick"]\nmain = ["quick"]\n[paths]\n"docs" = "full"\n'
cases=$((cases + 1))
fresh; printf "$small" > "$repo/check/ci_classes.toml"; commit small >/dev/null
if ! out="$(python3 -I "$classes" check "$repo" 2>&1)"; then
  echo "FAIL: a table whose every entry matches a tracked file is refused: $out" >&2
  fails=$((fails + 1))
fi
cases=$((cases + 1))
fresh; printf "$small"'"crates/fbx-gone" = "full"\n' > "$repo/check/ci_classes.toml"; commit stale >/dev/null
if python3 -I "$classes" check "$repo" >/dev/null 2>&1; then
  echo "FAIL: a table entry that matches no tracked file is taken" >&2
  fails=$((fails + 1))
fi

if [ "$fails" != 0 ]; then
  echo "$fails of $cases cases failed" >&2
  exit 1
fi
echo "PASS: ci_changes.sh selects jobs by change class from the merge base, a mixed pull request takes the union, a crate path the crate jobs, an unknown path, a migration, the workflow, a push to main's own class and every other event as stated, renames both ways, a missing commit or bad table fails, and every tracked path maps to one class ($cases cases)"
