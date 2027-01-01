#!/usr/bin/env bash
set -euo pipefail

for t in git python3; do
  command -v "$t" >/dev/null || { echo "$t is required" >&2; exit 1; }
done
here="$(cd "$(dirname "$0")" && pwd -P)"
script="$here/ci_changes.sh"
classes="$here/ci_classes.py"
table="$here/ci_classes.toml"
for f in "$script" "$classes" "$table"; do
  [ -f "$f" ] || { echo "FAIL: $f is missing" >&2; exit 1; }
done
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fails=0
cases=0
all="check deploy-cert deploy-host deploy-identity deploy-node deploy-pipeline deploy-play deploy-production deploy-records deploy-rollout docker-smoke fuzz-smoke journal-rehearsal journal-tools lint-deep mcp page-funds page-main page-walk quick recovery selftests selftests-tools upgrade-rehearsal"
full_pr="quick check selftests docker-smoke page-walk fuzz-smoke mcp"
suites="deploy-records deploy-production deploy-rollout deploy-host deploy-play recovery deploy-identity deploy-node deploy-cert"
page="page-walk page-main page-funds"
core_pr="check docker-smoke page-walk fuzz-smoke"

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
  cp "$script" "$classes" "$table" "$repo/check/"
  put README.md
  put Cargo.toml
  put crates/fbx-core/src/lib.rs
  put crates/fbx-api/src/http.rs
  put crates/fbx-io/migrations/V20__bounded_generation_check.sql
  put deploy/aws/main.tf
  put deploy/front/site/app.css
  put docs/pilot-runbook.md
  put docs/guide.md
  put specs/001a-plan.md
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

fresh; put deploy/front/site/app.css "body { margin: 0 }"; head="$(commit page)"
pr "(a) only deploy/front/site/app.css: the page class, none of check, deploy or fuzz" "$page"

fresh; put deploy/front/site/index.html; head="$(commit page-index)"
pr "the page's index.html, which the records suite's pilot front check serves and fingerprints" "$page deploy-host"

fresh; put deploy/front/site/vendor/qrcode.js; head="$(commit page-vendor)"
pr "a vendored page file, which the records suite's pilot front check serves" "$page deploy-host"

fresh; put specs/x.md; head="$(commit docs)"
pr "(b) only specs/x.md: the docs class" ""

fresh; put specs/001a-plan.md changed; put README.md changed; put docs/guide.md changed; head="$(commit docs-more)"
pr "specs, README and docs: the docs class" ""

fresh; put mcp/src/fbatchex_mcp.py; head="$(commit mcp)"
pr "an MCP server change runs the MCP suite" "mcp"

fresh; put crates/fbx-api/src/http.rs changed; head="$(commit api)"
pr "(c) crates/fbx-api/src/http.rs, its deposit and withdrawal routes: the crate jobs and the cert suite" "$core_pr"

fresh; put crates/fbx-api/src/service.rs changed; head="$(commit api-service)"
pr "fbx-api's custody lease in service.rs: the crate jobs, fuzz-smoke and the cert suite among them" "$core_pr"

fresh; put crates/fbx-io/migrations/V21__next.sql; head="$(commit migration)"
pr "(d) crates/fbx-io/migrations/V21.sql: FULL" "$full_pr"

fresh; put .github/workflows/ci.yml changed; head="$(commit workflow)"
pr "(e) .github/workflows/ci.yml: FULL and the self-tests of the rule; the nightly run proves the deep jobs" "$full_pr deploy-pipeline"

fresh; put check/nightly_report.py changed; head="$(commit nightly-reporter)"
pr "a change to the nightly reporter: its pipeline self-test" "deploy-pipeline"

fresh; put deploy/front/site/app.css changed; put crates/fbx-api/src/http.rs changed; put specs/x.md; head="$(commit mixed)"
pr "(f) a mixed page, API and docs change: the union" "$core_pr page-main page-funds"

fresh; put deploy/front/site/app.css changed; put fuzz/README.md changed; head="$(commit mixed-fuzz)"
pr "(f) a mixed page and fuzz change: the union" "$page fuzz-smoke"

fresh; put newtool/run.sh; head="$(commit unknown)"
pr "(g) an unknown new top-level path: FULL" "$full_pr"

fresh; put specs/x.md; put newtool/run.sh; head="$(commit unknown-and-docs)"
pr "(g) an unknown path beside a docs file: FULL" "$full_pr"

fresh; put crates/fbx-core/src/lib.rs changed; head="$(commit core)"
pr "fbx-core, matching and money: the crate jobs and the cert suite, which builds and starts the exchange, no other deploy suite and no self-tests" "$core_pr"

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
pr "fbx-server's writer, which the cert suite starts from this commit: the crate jobs and the cert suite" "$core_pr"

fresh; put crates/fbx-journal/src/record.rs; head="$(commit record)"
pr "fbx-journal's record formats: the crate jobs and the cert suite" "$core_pr"

fresh; put crates/fbx-io/src/archive.rs; head="$(commit archive)"
pr "fbx-io's archive: the crate jobs and the cert suite" "$core_pr"

fresh; put crates/fbx-core/src/lib.rs changed; put crates/fbx-api/src/http.rs changed; head="$(commit core-and-api)"
pr "fbx-core and fbx-api together: the union, still no deploy suite" "$core_pr"

fresh; put crates/fbx-server/src/writer.rs; put deploy/pilot/ansible/node.yml; head="$(commit writer-and-node)"
pr "fbx-server and deploy/pilot together: the union" "$core_pr deploy-node deploy-cert"

fresh; put crates/fbx-api/src/internal_tls.rs; head="$(commit custody-tls)"
pr "the custody link in fbx-api: FULL" "$full_pr"

fresh; put crates/fbx-api/migrations/V3__x.sql; head="$(commit api-migration)"
pr "a migration under fbx-api: FULL" "$full_pr"

fresh; put crates/fbx-api/README.md; head="$(commit crate-readme)"
pr "a crate README, which rustdoc and clippy read: the Rust class" "check"

fresh; put Cargo.lock "changed"; head="$(commit lock)"
pr "Cargo.lock: FULL and the deep lints, so cargo audit, deny, hack and udeps run" "$full_pr lint-deep"

fresh; put .cargo/config.toml "[build]"; head="$(commit cargo-config)"
pr "a new Cargo configuration: FULL" "$full_pr"

fresh; printf 'true\n' >> "$repo/check/ci_changes.sh"; head="$(commit decision)"
pr "a change to the decision script: FULL and its self-tests" "$full_pr deploy-pipeline"

fresh; printf '\n' >> "$repo/check/ci_classes.toml"; head="$(commit table)"
pr "a change to the class table: FULL and its self-tests" "$full_pr deploy-pipeline"

fresh; put check/new_helper.py; head="$(commit check-helper)"
pr "a new file under check/ that no entry names: FULL" "$full_pr"

fresh; put deploy/aws/main.tf changed; head="$(commit aws)"
pr "a file of deploy/aws no longer entry names: every deployment suite and the checks that read deploy/aws" "$suites page-walk selftests-tools deploy-pipeline"

fresh; put deploy/aws/terraform/pilot/main.tf; head="$(commit terraform)"
pr "the Terraform modules: the suites that plan them" "deploy-records deploy-production deploy-cert"

fresh; put deploy/aws/ansible/pilot.yml; head="$(commit ansible)"
pr "the pilot's play: the play itself and the suites that read its tasks" "deploy-records deploy-host deploy-rollout deploy-play deploy-cert deploy-pipeline page-walk"

fresh; put deploy/aws/pilot-rollout.sh; head="$(commit rollout)"
pr "the rollout command: its own suite, shellcheck and the pipeline" "deploy-host deploy-rollout deploy-pipeline"

fresh; put deploy/pilot/ansible/node.yml; head="$(commit pilot-node)"
pr "deploy/pilot: the node suite and the cert suite, which reads it" "deploy-node deploy-cert"

fresh; put check/pilot_node.sh; head="$(commit node-suite)"
pr "the node suite's own script: that suite alone" "deploy-node"

fresh; put check/pilot_cert.sh; head="$(commit cert-suite)"
pr "the cert suite's own script: that suite alone" "deploy-cert"

fresh; put check/pilot_deploy.sh; head="$(commit records-suite)"
pr "the records suite's own script: its parts alone" "deploy-records deploy-production deploy-rollout deploy-host deploy-play"

fresh; put check/pilot_play.py; head="$(commit play-suite)"
pr "the play suite's own script: that suite alone" "deploy-play"

fresh; put deploy/recovery/recover.sh; head="$(commit recovery)"
pr "the recovery scripts, which the play installs: their suite and the host suite" "recovery deploy-host"

fresh; put deploy/compose.yaml; head="$(commit stack)"
pr "the stack's compose file: FULL and the deployment suites that read it" "$full_pr deploy-records deploy-host deploy-play deploy-identity deploy-cert"

fresh; put check/github_aws_login_selftest.py; head="$(commit images-login)"
pr "the hosted image build's login selftest runs in deploy-records" "deploy-records"

fresh; put check/journal_lines.py; head="$(commit journal-reader)"
pr "the journal reader: the spec checks, its own planted lines and the rollout suite that classes generations as it does" "selftests journal-tools deploy-rollout"

fresh; put crates/fbx-journal/tests/record_lines_vectors.json; head="$(commit vectors)"
pr "the journal vectors: the crate jobs and the rollout suite that replays them" "$core_pr deploy-rollout"

fresh; put docs/pilot-runbook.md changed; head="$(commit runbook)"
pr "the pilot runbook, which a Rust test and the records suite read" "check deploy-records deploy-host deploy-rollout"

fresh; put specs/001zb-pilot-custody-deploy.md; head="$(commit plan-1zb)"
pr "plan 1zb, which the records and cert suites read" "deploy-cert deploy-records deploy-rollout"

fresh; put check/page_e2e.py; head="$(commit page-check)"
pr "the browser suite's driver, which the identity check imports" "$page docker-smoke deploy-identity"

fresh; put fuzz/README.md changed; head="$(commit fuzz)"
pr "fuzz/: the fuzz smoke" "fuzz-smoke"

fresh; put deployx/notes.md; head="$(commit near-names)"
pr "a name that only starts like a listed path: unknown, FULL" "$full_pr"

fresh; put specs.md; head="$(commit near-file)"
pr "a file named like a listed directory: unknown, FULL" "$full_pr"

fresh; head="$(commit empty)"
pr "an empty diff: FULL" "$full_pr"

fresh; head="$base"
pr "a head equal to its base: FULL" "$full_pr"

fresh; g mv deploy/front/site/app.css crates/app.css; head="$(commit rename-out)"
pr "a rename from the page into crates/: both paths, the union" "$core_pr page-main page-funds"

fresh; g mv crates/fbx-core/src/lib.rs specs/lib.rs; head="$(commit rename-in)"
pr "a rename from fbx-core into specs/: both paths, the union" "$core_pr"

fresh; for i in $(seq 1 350); do put "specs/many/page-$i.md"; done; head="$(commit many-docs)"
pr "350 docs files: the docs class" ""

fresh; for i in $(seq 1 350); do put "specs/many/page-$i.md"; done; put deploy/front/site/z-last.css; head="$(commit many-and-page)"
pr "350 docs files and one page file: the page class" "$page"

fresh; put specs/001a-plan.md changed; head="$(commit behind)"; g checkout -q main; put crates/fbx-core/src/lib.rs "changed on main"; base="$(commit main-moves)"; g checkout -q pr
pr "a docs-only head behind a base that changed fbx-core: the docs class" ""

fresh; g checkout -q --orphan rewritten; g rm -rqf .; mkdir -p "$repo/check"; cp "$script" "$classes" "$table" "$repo/check/"; put specs/001a-plan.md rewritten; head="$(commit force-pushed)"
pr "a head force-pushed onto a history unrelated to its base: FULL" "$full_pr"

fresh; put crates/fbx-io/migrations/V21__next.sql; head="$(commit migration-again)"
pr "a pull request that is FULL still leaves the scheduled-only upgrade rehearsal out" "$full_pr"

fresh; put specs/001a-plan.md changed; head="$(commit docs)"
expect "a push to main, even a docs-only diff: FULL, so each merge carries its deploy's evidence, and no deep job" "$full_pr" push "$base" "$head"
expect "the nightly run: every job" "$all" schedule "" ""
expect "a manual run: FULL" "$full_pr" workflow_dispatch "" ""
expect "a merge queue run: FULL" "$full_pr" merge_group "$base" "$head"

fresh; put specs/001a-plan.md changed; head="$(commit docs)"
expect "a base the clone does not have" fail pull_request "$(printf 'f%.0s' {1..40})" "$head"
expect "a head the clone does not have" fail pull_request "$base" "$(printf 'e%.0s' {1..40})"
expect "a short base" fail pull_request "${base:0:12}" "$head"
expect "an empty base" fail pull_request "" "$head"
expect "a base that names a branch" fail pull_request main "$head"
expect "a missing argument" fail pull_request "$base"

fresh; put specs/001a-plan.md changed; : > "$repo/check/ci_classes.toml"; head="$(commit docs)"
pr "an empty class table" fail

fresh; put specs/001a-plan.md changed; printf '[classes]\nfull = []\nmain = ["quick"]\n[paths]\n"specs/*" = "full"\n' > "$repo/check/ci_classes.toml"; head="$(commit docs)"
pr "a glob in the class table" fail

fresh; put specs/001a-plan.md changed; sed -i 's/^"specs" = "docs"$/"specs" = "doc"/' "$repo/check/ci_classes.toml"; head="$(commit docs)"
pr "a path naming a class that does not exist" fail

fresh; put specs/001a-plan.md changed; sed -i '/^full = /s/, "fuzz-smoke"//' "$repo/check/ci_classes.toml"; head="$(commit docs)"
pr "a full class that drops a job a class runs" fail

fresh; put specs/001a-plan.md changed; sed -i '/^deep = /s/"journal-tools", //' "$repo/check/ci_classes.toml"; head="$(commit docs)"
pr "a deep class that drops a job a class runs, so no nightly run is said to start it" fail

fresh; put specs/001a-plan.md changed; sed -i '/^deep = /s/"journal-tools"/"journal-tools", "check"/' "$repo/check/ci_classes.toml"; head="$(commit docs)"
pr "a job both FULL and deep" fail

fresh; put specs/001a-plan.md changed; rm "$repo/check/ci_classes.toml"; head="$(commit docs)"
pr "no class table" fail

fresh; put specs/001a-plan.md changed; rm "$repo/check/ci_classes.py"; head="$(commit docs)"
pr "no classifier" fail

cases=$((cases + 1))
root="$(cd "$here/.." && pwd -P)"
if ! out="$(python3 -I "$classes" check "$root" 2>&1)"; then
  echo "FAIL: the repo's tracked paths and class table: $out" >&2
  fails=$((fails + 1))
fi

small='[classes]\nfull = ["quick"]\nmain = ["quick"]\n[paths]\n"specs" = "full"\n'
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
echo "PASS: ci_changes.sh selects jobs by change class from the merge base, a mixed pull request takes the union, a crate path the crate jobs, an unknown path, a migration and a push to main FULL, the nightly run every job, renames both ways, a missing commit or bad table fails, and every tracked path maps to one class ($cases cases)"
