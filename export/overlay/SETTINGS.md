# SETTINGS.md: operator only, never exported

This file is for the operator who creates the public repository. The export must leave it out of
the public tree (exclude `SETTINGS.md` when the overlay is copied). It lists the repository
settings to apply, in the order that works for a repository whose first commit does not exist yet.

Run every command as an organisation owner, with a token that has the `repo` and `admin:org`
scopes. Set the two names first; nothing below names a real organisation or repository:

```sh
o='<organisation>'
r='<repository>'
```

Each step ends with the read-back that proves it. A step whose read-back differs stops the cut-over.

## 0. Before anything: the owner's account

These have no API; the owner sets them in the web settings of his own account, under Emails:
"Keep my email addresses private" and "Block command line pushes that expose my email". Builders
then commit as `<id>+<login>@users.noreply.github.com`; the `changes` job fails any pull request
commit that is not a noreply address.

## 1. Create the empty repository: issues, wiki and projects off, squash merges only

```sh
gh api -X POST "orgs/$o/repos" --input - <<EOF
{
  "name": "$r",
  "visibility": "public",
  "auto_init": false,
  "has_issues": false,
  "has_wiki": false,
  "has_projects": false,
  "allow_squash_merge": true,
  "allow_merge_commit": false,
  "allow_rebase_merge": false,
  "allow_auto_merge": false,
  "delete_branch_on_merge": true,
  "squash_merge_commit_title": "PR_TITLE",
  "squash_merge_commit_message": "PR_BODY"
}
EOF
```

## 2. Discussions off, secret scanning and push protection on

```sh
gh api -X PATCH "repos/$o/$r" --input - <<'EOF'
{
  "has_discussions": false,
  "security_and_analysis": {
    "secret_scanning": {"status": "enabled"},
    "secret_scanning_push_protection": {"status": "enabled"}
  }
}
EOF
gh api "repos/$o/$r" --jq '{visibility, has_issues, has_wiki, has_projects, has_discussions, allow_squash_merge, allow_merge_commit, allow_rebase_merge, secret_scanning: .security_and_analysis.secret_scanning.status, push_protection: .security_and_analysis.secret_scanning_push_protection.status}'
```

Expected: `public`, the four `has_*` false, squash true, merge and rebase false, both statuses `enabled`.
A public repository can always be forked; that cannot be turned off.

## 3. Dependabot alerts and private vulnerability reporting on

```sh
gh api -X PUT "repos/$o/$r/vulnerability-alerts"
gh api -X PUT "repos/$o/$r/private-vulnerability-reporting"
gh api -i "repos/$o/$r/vulnerability-alerts" | head -n 1
gh api "repos/$o/$r/private-vulnerability-reporting" --jq .enabled
```

Expected: `HTTP/2.0 204` (alerts on; 404 means off) and `true`. Dependabot security update pull
requests stay off; the daily audit and its private filing cover dependencies.

## 4. Actions: only the selected, SHA-pinned actions

```sh
gh api -X PUT "repos/$o/$r/actions/permissions" --input - <<'EOF'
{"enabled": true, "allowed_actions": "selected", "sha_pinning_required": true}
EOF
gh api -X PUT "repos/$o/$r/actions/permissions/selected-actions" --input - <<'EOF'
{
  "github_owned_allowed": false,
  "verified_allowed": false,
  "patterns_allowed": [
    "actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09",
    "actions/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9",
    "actions/cache/restore@55cc8345863c7cc4c66a329aec7e433d2d1c52a9",
    "actions/cache/save@55cc8345863c7cc4c66a329aec7e433d2d1c52a9",
    "dtolnay/rust-toolchain@683b588c487a69d01f6c6ddf40f036ff682cc2c8",
    "taiki-e/install-action@3a3daafd3b7f23b8f65d9f5ba2db203fb59b79e2",
    "Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0",
    "re-actors/alls-green@b5b5b37504aa4183270bd3d855c52a67f212be35"
  ]
}
EOF
gh api "repos/$o/$r/actions/permissions"
gh api "repos/$o/$r/actions/permissions/selected-actions"
```

Expected: `allowed_actions` `selected`, `sha_pinning_required` true, and exactly the patterns above.
They are the six actions the three workflows use (`actions/cache` through its `restore` and `save`
subpaths), at the commits the workflows pin. Changing a pin means changing this list in the same
pull request. If the organisation's own Actions policy is stricter, the repository cannot loosen
it; if it is looser, this repository setting still applies.

## 5. Workflow token read-only, approval for every outside contributor

```sh
gh api -X PUT "repos/$o/$r/actions/permissions/workflow" --input - <<'EOF'
{"default_workflow_permissions": "read", "can_approve_pull_request_reviews": false}
EOF
gh api -X PUT "repos/$o/$r/actions/permissions/fork-pr-contributor-approval" --input - <<'EOF'
{"approval_policy": "all_external_contributors"}
EOF
gh api "repos/$o/$r/actions/permissions/workflow"
gh api "repos/$o/$r/actions/permissions/fork-pr-contributor-approval"
```

Expected: `read`, `false` and `all_external_contributors`. The workflows also declare
`permissions: contents: read` and reference no repository or organisation secret, so a fork's
pull request run has no secret and no write token even after approval.

## 6. No self-hosted runner and no runner group can serve the repository

```sh
gh api "repos/$o/$r/actions/runners" --jq .total_count
gh api "orgs/$o/actions/runners" --jq .total_count
gh api "orgs/$o/actions/runner-groups" --jq '.runner_groups[] | {id, name, default, visibility, allows_public_repositories}'
```

Expected: `0`, `0`, and every group with `allows_public_repositories` false. For any group that
shows true:

```sh
gh api -X PATCH "orgs/$o/actions/runner-groups/<id>" --input - <<'EOF'
{"allows_public_repositories": false}
EOF
```

Also stop the organisation from offering self-hosted runners to any repository, then read it back:

```sh
gh api -X PUT "orgs/$o/actions/permissions/self-hosted-runners" --input - <<'EOF'
{"enabled_repositories": "none"}
EOF
gh api "orgs/$o/actions/permissions/self-hosted-runners"
```

Expected: `"enabled_repositories": "none"`. If this endpoint answers 404 for the organisation's
plan, set the same thing in the web settings (Organisation, Actions, Runners) and record a
screenshot; the three read-backs above are still required. In the repository itself, the
`changes` job fails any workflow with a `runs-on` other than `ubuntu-24.04`.

## 7. The ruleset on `main`, created disabled before the first push

The repository has no commit yet, so the ruleset is created now with `enforcement: disabled`; the
first commit can then be pushed to `main`, and the rules switch on in two stages after it.

```sh
cat > main-ruleset.json <<'EOF'
{
  "name": "main",
  "target": "branch",
  "enforcement": "disabled",
  "bypass_actors": [],
  "conditions": {"ref_name": {"include": ["refs/heads/main"], "exclude": []}},
  "rules": [
    {"type": "deletion"},
    {"type": "non_fast_forward"},
    {"type": "required_linear_history"},
    {"type": "pull_request", "parameters": {
      "required_approving_review_count": 0,
      "dismiss_stale_reviews_on_push": true,
      "require_code_owner_review": false,
      "require_last_push_approval": false,
      "required_review_thread_resolution": true,
      "allowed_merge_methods": ["squash"]
    }}
  ]
}
EOF
id="$(gh api -X POST "repos/$o/$r/rulesets" --input main-ruleset.json --jq .id)"
echo "$id"
```

`required_approving_review_count` is 0 because the owner is the only maintainer and cannot approve
his own pull request; raise it to 1 when a second maintainer exists.

## 8. Push the first commit, then enforce stage 1

Push the single commit P under the noreply identity (cut-over step 7). Then:

```sh
gh api "repos/$o/$r/commits/main" --jq '{sha, parents: (.parents | length), author: .commit.author.email, committer: .commit.committer.email}'
jq '.enforcement = "active"' main-ruleset.json > stage1.json
gh api -X PUT "repos/$o/$r/rulesets/$id" --input stage1.json
gh api "repos/$o/$r/rulesets/$id" --jq '{enforcement, rules: [.rules[].type]}'
```

Expected: P's sha, 0 parents, two noreply addresses; then `active` with `deletion`,
`non_fast_forward`, `required_linear_history` and `pull_request`. From here no one pushes to `main`
directly.

## 9. The first green `ci-gate`, then enforce stage 2

The push of P started a `push` run, which runs only the `main` class. Start a full run by hand on
`main` and wait for `ci-gate` to pass on P:

```sh
gh workflow run ci.yml --repo "$o/$r" --ref main
gh run list --repo "$o/$r" --workflow ci.yml --event workflow_dispatch --limit 1 --json databaseId,headSha,status,conclusion
gh api "repos/$o/$r/commits/<P>/check-runs?check_name=ci-gate" --jq '.check_runs[] | {app: .app.slug, conclusion}'
```

Only when that shows `github-actions` and `success`, require `ci-gate` and turn on the merge queue:

```sh
jq '.enforcement = "active" | .rules += [
  {"type": "required_status_checks", "parameters": {
    "strict_required_status_checks_policy": false,
    "do_not_enforce_on_create": false,
    "required_status_checks": [{"context": "ci-gate", "integration_id": 15368}]
  }},
  {"type": "merge_queue", "parameters": {
    "check_response_timeout_minutes": 240,
    "grouping_strategy": "ALLGREEN",
    "max_entries_to_build": 5,
    "max_entries_to_merge": 5,
    "merge_method": "SQUASH",
    "min_entries_to_merge": 1,
    "min_entries_to_merge_wait_minutes": 5
  }}
]' main-ruleset.json > stage2.json
gh api -X PUT "repos/$o/$r/rulesets/$id" --input stage2.json
gh api "repos/$o/$r/rulesets/$id" --jq '{enforcement, bypass: .bypass_actors, rules: [.rules[] | {type, parameters}]}'
```

Expected: `active`, no bypass actors, the six rules, the status check `ci-gate` from integration
15368 (the GitHub Actions app, so a status posted by anything else does not count) and a squash
merge queue. The queue runs `ci.yml` on `merge_group`, which is a full run, and `ci-gate` there
allows no skipped job. `check_response_timeout_minutes` is 240 because the longest job,
`page-funds`, may take up to 150 minutes.

## 10. Read everything back once more

Run every read-back of steps 2 to 9 again after stage 2 and keep the output with the cut-over
record; the gate before the first push (plan section 6) needs it.
