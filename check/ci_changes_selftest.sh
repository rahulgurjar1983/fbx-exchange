#!/usr/bin/env bash
set -euo pipefail

command -v git >/dev/null || { echo "git is required" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd -P)"
script="$here/ci_changes.sh"
list="$here/ci_deploy_paths.txt"
[ -f "$script" ] || { echo "FAIL: $script is missing" >&2; exit 1; }
[ -f "$list" ] || { echo "FAIL: $list is missing" >&2; exit 1; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fails=0
cases=0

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
  cp "$script" "$list" "$repo/check/"
  put README.md
  put Cargo.toml
  put crates/fbx-core/src/lib.rs
  put deploy/aws/main.tf
  put docs/pilot-runbook.md
  put docs/guide.md
  put specs/001a-plan.md
  put specs/001zb-pilot-custody-deploy.md
  put .github/workflows/ci.yml
  put fuzz/README.md
  base="$(commit base)"
  g checkout -q -b pr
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
  local what="$1" want="$2"
  shift 2
  cases=$((cases + 1))
  decide "$@"
  if [ "$want" = fail ]; then
    if [ "$status" = 0 ]; then
      echo "FAIL: $what: answered '$got' (exit 0), want a failed step" >&2
      fails=$((fails + 1))
    fi
  elif [ "$status" != 0 ] || [ "$got" != "deploy=$want" ]; then
    echo "FAIL: $what: answered '$got' (exit $status: $(cat "$work/err-$cases")), want deploy=$want" >&2
    fails=$((fails + 1))
  fi
}

pr() { expect "$1" "$2" pull_request "$base" "$head"; }

fresh; put crates/fbx-core/src/lib.rs changed; head="$(commit rust)"
pr "a Rust-only change" run

fresh; put deploy/aws/main.tf changed; head="$(commit deploy)"
pr "a deploy-only change" run

fresh; put specs/001a-plan.md changed; put README.md changed; put docs/guide.md changed; put fuzz/README.md changed; head="$(commit docs)"
pr "a docs-only change (specs, README, docs, fuzz)" skip

fresh; put .github/workflows/ci.yml changed; head="$(commit workflow)"
pr "a change to the CI workflow" run

fresh; printf 'true\n' >> "$repo/check/ci_changes.sh"; head="$(commit decision)"
pr "a change to the decision script" run

fresh; put .cargo/config.toml "[build]"; head="$(commit cargo-config)"
pr "a new Cargo configuration, which the exchange build reads" run

fresh; put docs/pilot-runbook.md changed; head="$(commit runbook)"
pr "a change to the pilot runbook, which the deploy checks read" run

fresh; put specs/001zb-pilot-custody-deploy.md changed; head="$(commit plan-1zb)"
pr "a change to plan 1zb, which the deploy checks read" run

fresh; put deployx/notes.md; put crates-notes.md; put docs/pilot-runbook.md.old; head="$(commit near-names)"
pr "names that only start like a listed path" skip

fresh; head="$(commit empty)"
pr "an empty diff" run

fresh; head="$base"
pr "a head equal to its base" run

fresh; g mv deploy/aws/main.tf docs/main.tf; head="$(commit rename-out)"
pr "a rename from deploy/ to docs/" run

fresh; g mv docs/guide.md deploy/guide.md; head="$(commit rename-in)"
pr "a rename from docs/ to deploy/" run

fresh; for i in $(seq 1 350); do put "docs/many/page-$i.md"; done; head="$(commit many-docs)"
pr "350 docs files" skip

fresh; for i in $(seq 1 350); do put "docs/many/page-$i.md"; done; put deploy/aws/z-last.tf; head="$(commit many-and-deploy)"
pr "350 docs files and one deploy file" run

fresh; put specs/001a-plan.md changed; head="$(commit behind)"; g checkout -q main; put deploy/aws/main.tf "changed on main"; base="$(commit main-moves)"; g checkout -q pr
pr "a docs-only head behind a base that changed deploy/" skip

fresh; g checkout -q --orphan rewritten; g rm -rqf .; mkdir -p "$repo/check"; cp "$script" "$list" "$repo/check/"; put specs/001a-plan.md rewritten; head="$(commit force-pushed)"
pr "a head force-pushed onto a history unrelated to its base" run

fresh; put specs/001a-plan.md changed; head="$(commit docs)"
expect "a push event with a docs-only diff" run push "$base" "$head"
expect "a manual run" run workflow_dispatch "" ""
expect "a merge queue run" run merge_group "$base" "$head"

fresh; put specs/001a-plan.md changed; head="$(commit docs)"
expect "a base the clone does not have" fail pull_request "$(printf 'f%.0s' {1..40})" "$head"
expect "a head the clone does not have" fail pull_request "$base" "$(printf 'e%.0s' {1..40})"
expect "a short base" fail pull_request "${base:0:12}" "$head"
expect "an empty base" fail pull_request "" "$head"
expect "a base that names a branch" fail pull_request main "$head"
expect "a missing argument" fail pull_request "$base"

fresh; put specs/001a-plan.md changed; : > "$repo/check/ci_deploy_paths.txt"; head="$(commit docs)"
pr "an empty path list" fail

fresh; put specs/001a-plan.md changed; printf 'deploy/*\n' > "$repo/check/ci_deploy_paths.txt"; head="$(commit docs)"
pr "a glob in the path list" fail

fresh; put specs/001a-plan.md changed; printf ':(glob)deploy\n' > "$repo/check/ci_deploy_paths.txt"; head="$(commit docs)"
pr "pathspec magic in the path list" fail

fresh; put specs/001a-plan.md changed; rm "$repo/check/ci_deploy_paths.txt"; head="$(commit docs)"
pr "no path list" fail

if [ "$fails" != 0 ]; then
  echo "$fails of $cases cases failed" >&2
  exit 1
fi
echo "PASS: ci_changes.sh skips the offline deployment checks only for a pull request that changes no listed path, from the merge base, renames both ways, and runs them or fails for every other case ($cases cases)"
