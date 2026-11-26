#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
for tool in git bash mktemp grep sed; do command -v "$tool" >/dev/null || { echo "FAIL W3: $tool is required" >&2; exit 1; }; done
root="$(cd "$(dirname "$0")/.." && pwd)"
script="$root/deploy/pilot-cert/push-custody-image.sh"
[ -f "$script" ] || { echo "FAIL W3 push_custody_image_pushes_one_digest_and_refuses_like_push_images: deploy/pilot-cert/push-custody-image.sh is missing" >&2; exit 1; }
fake="$(mktemp -d)"
trap 'rm -rf "$fake"' EXIT
mkdir -p "$fake/bin" "$fake/home"
cat > "$fake/bin/aws" <<'FAKE'
#!/usr/bin/env bash
printf 'aws %s\n' "$*" >> "$FAKE_LOG"
case "$*" in
  "sts get-caller-identity --query Account --output text") echo "$FAKE_ACCOUNT" ;;
  "ecr get-login-password --region "*) echo not-a-real-password ;;
  "ecr describe-images "*"--query imageDetails[0].imageDigest --output text") echo "$FAKE_DIGEST" ;;
  "ecr describe-images "*) [ -z "${FAKE_ECR_ERROR:-}" ] || { echo "An error occurred ($FAKE_ECR_ERROR) when calling the DescribeImages operation" >&2; exit 254; }
    [ -s "$FAKE_PRESENT" ] || { echo "An error occurred (ImageNotFoundException) when calling the DescribeImages operation" >&2; exit 254; } ;;
  *) echo "fake aws: unexpected $*" >&2; exit 2 ;;
esac
FAKE
cat > "$fake/bin/docker" <<'FAKE'
#!/usr/bin/env bash
printf 'docker %s\n' "$*" >> "$FAKE_LOG"
printf 'docker-config %s\n' "${DOCKER_CONFIG:-}" >> "$FAKE_LOG"
case "$1" in
  login) cat > /dev/null ;;
  build) printf 'docker-build-head %s\n' "$(git -C "${!#}" rev-parse HEAD)" >> "$FAKE_LOG"; printf 'docker-build-dockerfile %s\n' "$(test -f "${!#}/Dockerfile" && echo yes)" >> "$FAKE_LOG"
    label=""; prev=""; for a in "$@"; do [ "$prev" = --label ] && case "$a" in org.opencontainers.image.revision=*) label="${a#*=}" ;; esac; prev="$a"; done
    echo "label=$label" > "$FAKE_BUILT" ;;
  push) cp "$FAKE_BUILT" "$FAKE_PRESENT" ;;
  image) [ "$2" = inspect ] && sed -n 's/^label=//p' "$FAKE_PRESENT" ;;
esac
FAKE
chmod +x "$fake/bin/"*
repo="$fake/fbx-custody"
git init -q "$repo"
printf 'FROM scratch\n' > "$repo/Dockerfile"
git -C "$repo" add -A
git -C "$repo" -c user.name=check -c user.email=check@example.invalid commit -q -m one
first="$(git -C "$repo" rev-parse HEAD)"
printf 'FROM scratch\nUSER 65532\n' > "$repo/Dockerfile"
git -C "$repo" -c user.name=check -c user.email=check@example.invalid commit -q -a -m two
second="$(git -C "$repo" rev-parse HEAD)"
git -C "$repo" remote add origin https://github.com/rahulgurjar1983/fbx-custody.git
git -C "$repo" update-ref refs/remotes/origin/main "$second"
printf 'FROM scratch\nUSER 65533\n' > "$repo/Dockerfile"
git -C "$repo" -c user.name=check -c user.email=check@example.invalid commit -q -a -m local
unmerged="$(git -C "$repo" rev-parse HEAD)"
git -C "$repo" reset -q --hard "$second"
registry=688090942172.dkr.ecr.us-east-1.amazonaws.com
digest="sha256:$(printf 'd%.0s' {1..64})"
run() { env -i PATH="$fake/bin:$PATH" HOME="$fake/home" FAKE_LOG="$fake/log" FAKE_ACCOUNT="${account:-688090942172}" FAKE_DIGEST="${answer-$digest}" FAKE_PRESENT="$fake/present" FAKE_BUILT="$fake/built" FAKE_ECR_ERROR="${ecr_error:-}" bash "$script" "$@"; }
fail() { cat "$fake/log" "$fake/out" 2>/dev/null; echo "FAIL W3 push_custody_image_pushes_one_digest_and_refuses_like_push_images: $1" >&2; exit 1; }

: > "$fake/log"; : > "$fake/present"
if account=123456789012 run "$repo" "$first" > "$fake/out" 2>&1; then fail "it ran with another account's credentials"; fi
grep -qF "not the pilot's 688090942172" "$fake/out" || fail "it did not say why it refused another account"
if grep -v '^aws sts get-caller-identity ' "$fake/log" | grep -q .; then fail "it acted before it refused another account"; fi
for words in "" "$repo" "$repo $first extra"; do
  : > "$fake/log"
  read -r -a args <<<"$words"
  if run "${args[@]}" > "$fake/out" 2>&1; then fail "'$words' exited 0"; fi
  grep -qF "usage: deploy/pilot-cert/push-custody-image.sh <fbx-custody checkout> <commit>" "$fake/out" || fail "'$words' did not print its usage"
  if grep -q . "$fake/log"; then fail "'$words' acted before its usage"; fi
done
for words in "$fake/nowhere $first" "$fake/home $first" "$repo not-a-commit"; do
  : > "$fake/log"
  read -r -a args <<<"$words"
  if run "${args[@]}" > "$fake/out" 2>&1; then fail "'$words' exited 0"; fi
  if grep -q '^docker \|^aws ecr ' "$fake/log"; then fail "'$words' reached Docker or ECR"; fi
done

: > "$fake/log"; : > "$fake/present"
run "$repo" "${first:0:12}" > "$fake/out" 2>&1 || fail "it refused a commit of the checkout"
grep -qxF "docker login --username AWS --password-stdin $registry" "$fake/log" || fail "it did not log in to $registry"
grep -qE "^docker build .*-t fbx-custody:$first [^ ]+$" "$fake/log" || fail "it did not build fbx-custody:<the full commit>"
grep -qE "^docker build .*--label org.opencontainers.image.revision=$first( |$)" "$fake/log" || fail "it did not build with the label org.opencontainers.image.revision=$first"
grep -qxF "docker-build-head $first" "$fake/log" || fail "it did not build from a worktree at $first"
grep -qxF "docker-build-dockerfile yes" "$fake/log" || fail "it did not build with fbx-custody's own Dockerfile"
grep -qxF "docker tag fbx-custody:$first $registry/fbx-custody:$first" "$fake/log" || fail "it did not tag the image for $registry"
grep -qxF "docker push -q $registry/fbx-custody:$first" "$fake/log" || fail "it did not push fbx-custody:$first to $registry"
ecr="$(grep '^aws ecr ' "$fake/log")"
if grep -qv -- '--region us-east-1\( \|$\)' <<<"$ecr"; then fail "it called ECR outside us-east-1"; fi
grep -qF -- "--repository-name fbx-custody --image-ids imageTag=$first" <<<"$ecr" || fail "it did not read fbx-custody:$first from ECR"
[ "$(tail -n 1 "$fake/out")" = "fbx-custody $registry/fbx-custody@$digest" ] || fail "its last line is not 'fbx-custody $registry/fbx-custody@$digest'"
configs="$(sed -n 's/^docker-config //p' "$fake/log" | sort -u)"
{ [ "$(grep -c . <<<"$configs")" = 1 ] && [ "$configs" != "$fake/home/.docker" ] && [ -n "$configs" ] && [ ! -e "$configs" ]; } || fail "Docker ran with DOCKER_CONFIG '$configs', not one private folder removed after"
context="$(sed -n 's/^docker build .* \([^ ]*\)$/\1/p' "$fake/log")"
[ ! -e "$context" ] || fail "it left its worktree $context"
[ "$(git -C "$repo" worktree list | grep -c .)" = 1 ] || fail "it left a worktree registered in the checkout: $(git -C "$repo" worktree list)"

: > "$fake/log"
run "$repo" "$first" > "$fake/out" 2>&1 || fail "it refused a commit whose tag is already in ECR"
if grep -q '^docker push ' "$fake/log"; then fail "it pushed a tag already in ECR (tags are immutable)"; fi
[ "$(tail -n 1 "$fake/out")" = "fbx-custody $registry/fbx-custody@$digest" ] || fail "it did not print the digest of the tag already in ECR"
grep -qxF "docker pull -q $registry/fbx-custody@$digest" "$fake/log" || fail "it did not pull the tag already in ECR by describe-images's digest"
grep -qE "^docker image inspect .*org\.opencontainers\.image\.revision.* $registry/fbx-custody@$digest$" "$fake/log" || fail "it did not read the revision label of $registry/fbx-custody@$digest"

for stored in "label=$second" "label=" "label=${first:0:12}"; do
  : > "$fake/log"; echo "$stored" > "$fake/present"
  if run "$repo" "$first" > "$fake/out" 2>&1; then fail "it took a tag already in ECR whose image says '$stored', not label=$first"; fi
  if grep -q '^docker push \|^docker tag ' "$fake/log"; then fail "it pushed or tagged over a tag in ECR whose image says '$stored'"; fi
  if grep -q '^fbx-custody ' "$fake/out"; then fail "it printed an image line for a tag whose image says '$stored'"; fi
  grep -qF "revision label" "$fake/out" || fail "it did not say the revision label of the image in ECR is wrong ('$stored')"
done

: > "$fake/log"; : > "$fake/present"
if ecr_error=AccessDeniedException run "$repo" "$first" > "$fake/out" 2>&1; then fail "it went on when describe-images failed with AccessDeniedException"; fi
if grep -q '^docker push \|^docker tag ' "$fake/log"; then fail "it pushed when describe-images failed with AccessDeniedException, not ImageNotFoundException"; fi
if grep -q '^fbx-custody ' "$fake/out"; then fail "it printed an image line when describe-images failed"; fi

provenance() {
  : > "$fake/log"; : > "$fake/present"
  if run "$repo" "$2" > "$fake/out" 2>&1; then fail "it ran with $1"; fi
  if grep -q '^docker \|^aws ecr ' "$fake/log"; then fail "it reached Docker or ECR with $1"; fi
  grep -qF "$3" "$fake/out" || fail "with $1 it did not say '$3': $(tail -n 1 "$fake/out")"
}
provenance "a commit not on origin/main" "$unmerged" "origin/main"
for url in https://github.com/someone/fbx-custody.git https://github.com/rahulgurjar1983/fbx-exchange.git https://github.com/rahulgurjar1983/fbx-custody.git.evil git@example.invalid:rahulgurjar1983/fbx-custody.git; do
  git -C "$repo" remote set-url origin "$url"
  provenance "origin $url" "$first" "not fbx-custody"
done
git -C "$repo" remote remove origin
provenance "no origin" "$first" "not fbx-custody"
for url in git@github.com:rahulgurjar1983/fbx-custody.git https://github.com/rahulgurjar1983/fbx-custody; do
  git -C "$repo" remote add origin "$url"
  git -C "$repo" update-ref refs/remotes/origin/main "$second"
  : > "$fake/log"; : > "$fake/present"
  run "$repo" "$first" > "$fake/out" 2>&1 || fail "it refused origin $url: $(tail -n 1 "$fake/out")"
  git -C "$repo" remote remove origin
done
git -C "$repo" remote add origin https://github.com/rahulgurjar1983/fbx-custody.git
git -C "$repo" update-ref refs/remotes/origin/main "$second"
touch "$repo/untracked"
provenance "an untracked file in the checkout" "$first" "not clean"
rm "$repo/untracked"
printf 'FROM scratch\nUSER 1\n' > "$repo/Dockerfile"
provenance "a changed file in the checkout" "$first" "not clean"
git -C "$repo" checkout -q -- Dockerfile

for bad in None "" "sha256:abc" "sha256:$(printf 'D%.0s' {1..64})"; do
  : > "$fake/log"; : > "$fake/present"
  if answer="$bad" run "$repo" "$first" > "$fake/out" 2>&1; then fail "it passed a describe-images digest '$bad'"; fi
  if grep -q '^fbx-custody ' "$fake/out"; then fail "it printed an image line for a digest '$bad'"; fi
done
echo "PASS W3 an_existing_tag_is_taken_only_with_its_commits_label: deploy/pilot-cert/push-custody-image.sh builds with org.opencontainers.image.revision=<commit>; a tag already in ECR is pulled by describe-images's digest and taken only when its label is the commit (another commit's, an empty or a short label is refused with no push and no image line); a describe-images error other than ImageNotFoundException stops it; an origin not github.com/rahulgurjar1983/fbx-custody (or none), a dirty tree or a commit not on origin/main is refused before Docker or ECR"
echo "PASS W3 push_custody_image_pushes_one_digest_and_refuses_like_push_images: deploy/pilot-cert/push-custody-image.sh refuses another account before any call, prints its usage for any argument count but two before any call, refuses a missing checkout, a folder that is no repository and a name that is no commit before Docker or ECR; builds fbx-custody:<full commit> from a fresh worktree with fbx-custody's own Dockerfile under a private DOCKER_CONFIG, pushes it to the pilot's registry in us-east-1 unless the tag is there, prints describe-images's digest and fails on one that is not sha256 and 64 hex digits; leaves no worktree"
