#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd -P)"
[ -f "$here/ci_classes.private.toml" ] || { echo "FAIL: $here/ci_classes.private.toml is missing" >&2; exit 1; }
CI_CHANGES_HARNESS=1
. "$here/ci_changes_selftest.sh"
tables=("$here/ci_classes.toml" "$here/ci_classes.private.toml")
all="check deploy-cert deploy-host deploy-node deploy-records docker-smoke fuzz-smoke page-funds page-main quick selftests upgrade-rehearsal"
full_pr="check deploy-cert deploy-host deploy-node deploy-records docker-smoke fuzz-smoke page-funds page-main quick selftests"
core_pr="check docker-smoke page-main page-funds fuzz-smoke deploy-cert"
eval "public_$(declare -f fresh)"
fresh() {
  public_fresh
  g checkout -q main
  put deploy/aws/main.tf
  put docs/pilot-runbook.md
  put specs/001a-plan.md
  base="$(commit private-base)"
  g checkout -q -B pr
}

fresh; put deploy/front/site/index.html; head="$(commit page-index)"
pr "the page's index.html, which the records suite's pilot front check serves and fingerprints" "page-main page-funds deploy-records deploy-host"

fresh; put deploy/front/site/vendor/qrcode.js; head="$(commit page-vendor)"
pr "a vendored page file, which the records suite's pilot front check serves" "page-main page-funds deploy-records deploy-host"

fresh; put specs/x.md; head="$(commit docs)"
pr "only specs/x.md: the docs class" ""

fresh; put crates/fbx-core/src/lib.rs changed; head="$(commit core)"
pr "fbx-core: the crate jobs and the cert suite, which builds and starts the exchange, no other deploy suite and no self-tests" "$core_pr"

fresh; put crates/fbx-server/src/writer.rs; put deploy/pilot/ansible/node.yml; head="$(commit writer-and-node)"
pr "fbx-server and deploy/pilot together: the union" "$core_pr deploy-node"

fresh; put deploy/aws/main.tf changed; head="$(commit aws)"
pr "deploy/aws: the three offline deployment suites and the checks that read deploy/aws" "deploy-records deploy-host deploy-node deploy-cert docker-smoke page-main selftests"

fresh; put deploy/pilot/ansible/node.yml; head="$(commit pilot-node)"
pr "deploy/pilot: the node suite and the cert suite, which reads it" "deploy-node deploy-cert"

fresh; put check/pilot_node.sh; head="$(commit node-suite)"
pr "the node suite's own script: that suite alone" "deploy-node"

fresh; put check/pilot_cert.sh; head="$(commit cert-suite)"
pr "the cert suite's own script: that suite alone" "deploy-cert"

fresh; put check/pilot_deploy.sh; head="$(commit records-suite)"
pr "the records suite's own script: that suite alone" "deploy-records deploy-host"

fresh; put docs/pilot-runbook.md changed; head="$(commit runbook)"
pr "the pilot runbook, which the records suite reads" "check deploy-records deploy-host"

fresh; put specs/001zb-pilot-custody-deploy.md; head="$(commit plan-1zb)"
pr "plan 1zb, which the records and cert suites read" "deploy-cert deploy-records deploy-host"

fresh; put crates/fbx-io/migrations/V21__next.sql; head="$(commit migration)"
pr "a pull request that is FULL still leaves the scheduled-only upgrade rehearsal out" "$full_pr"

fresh; put specs/001a-plan.md changed; head="$(commit docs-push)"
expect "a push to main, even a docs-only diff: FULL, so each merge carries its deploy's evidence" "$all" push "$base" "$head"
expect "a scheduled run: FULL, with the upgrade rehearsal" "$all" schedule "" ""

fresh; put specs/001a-plan.md changed; printf 'extends = "other.toml"\n' > "$repo/check/ci_classes.private.toml"; head="$(commit bad-extension)"
pr "a private table that extends another file" fail

fresh; put specs/001a-plan.md changed; printf '[pathz]\n"deploy" = "docs"\n' >> "$repo/check/ci_classes.toml"; head="$(commit public-extra-table)"
pr "a public table with an extra top-level table, beside the private extension" fail

if [ "$fails" != 0 ]; then
  echo "$fails of $cases cases failed" >&2
  exit 1
fi
echo "PASS: the private class table extends the public one: deploy, runbook and plan paths start their deployment suites, a push to main runs FULL, the scheduled upgrade rehearsal stays out of a pull request, a private table that extends another file fails, and so does a public table with an extra top-level table ($cases cases)"
