#!/usr/bin/env bash
set -euo pipefail
shopt -s inherit_errexit
for tool in git bash mktemp grep sed; do command -v "$tool" >/dev/null || { echo "FAIL: $tool is required" >&2; exit 1; }; done
name=push_images_takes_an_existing_tag_only_with_its_commits_label
root="$(cd "$(dirname "$0")/.." && pwd)"
script="$root/deploy/aws/push-images.sh"
[ -f "$script" ] || { echo "FAIL $name: deploy/aws/push-images.sh is missing" >&2; exit 1; }
fake="$(mktemp -d)"
trap 'rm -rf "$fake"' EXIT
mkdir -p "$fake/bin" "$fake/home" "$fake/store"
cat > "$fake/bin/aws" <<'FAKE'
#!/usr/bin/env bash
printf 'aws %s\n' "$*" >> "$FAKE_LOG"
repo=""; prev=""; for a in "$@"; do [ "$prev" = --repository-name ] && repo="$a"; prev="$a"; done
case "$*" in
  "sts get-caller-identity --query Account --output text") echo 688090942172 ;;
  "ecr get-login-password --region "*) echo not-a-real-password ;;
  "ecr describe-images "*"--query imageDetails[0].imageDigest --output text") echo "sha256:$(printf '%s' "$repo" | sha256sum | cut -c1-64)" ;;
  "ecr describe-images "*) [ -z "${FAKE_ECR_ERROR:-}" ] || { echo "An error occurred ($FAKE_ECR_ERROR) when calling the DescribeImages operation" >&2; exit 254; }
    [ -s "$FAKE_STORE/$repo" ] || { echo "An error occurred (ImageNotFoundException) when calling the DescribeImages operation" >&2; exit 254; } ;;
  *) echo "fake aws: unexpected $*" >&2; exit 2 ;;
esac
FAKE
cat > "$fake/bin/docker" <<'FAKE'
#!/usr/bin/env bash
printf 'docker %s\n' "$*" >> "$FAKE_LOG"
case "$1" in
  login) cat > /dev/null ;;
  compose)
    [ "$2" = version ] && exit 0
    label=""; prev=""
    for a in "$@"; do
      if [ "$prev" = -f ] && [ "${a##*/}" != compose.yaml ]; then
        printf 'docker-compose-file %s\n' "$a" >> "$FAKE_LOG"
        sed 's/^/docker-compose-line /' "$a" >> "$FAKE_LOG"
        label="$(sed -n 's/^ *org\.opencontainers\.image\.revision: *"\{0,1\}\([0-9a-f]*\)"\{0,1\} *$/\1/p' "$a" | sort -u | head -n 1)"
      fi
      prev="$a"
    done
    echo "label=$label" > "$FAKE_BUILT" ;;
  push) ref="${!#}"; ref="${ref##*/}"; cp "$FAKE_BUILT" "$FAKE_STORE/${ref%%:*}" ;;
  image) ref="${!#}"; ref="${ref##*/}"; sed -n 's/^label=//p' "$FAKE_STORE/${ref%%@*}" ;;
esac
FAKE
chmod +x "$fake/bin/"*
mkdir -p "$fake/repo/deploy/aws"
cp "$script" "$fake/repo/deploy/aws/"
touch "$fake/repo/deploy/compose.yaml"
git -C "$fake/repo" init -q
git -C "$fake/repo" add -A
git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q -m copy
commit="$(git -C "$fake/repo" rev-parse HEAD)"
git -C "$fake/repo" remote add origin https://github.com/rahulgurjar1983/fbx-exchange.git
git -C "$fake/repo" update-ref refs/remotes/origin/main "$commit"
other="$(printf 'e%.0s' {1..40})"
registry=688090942172.dkr.ecr.us-east-1.amazonaws.com
run() { env -i PATH="$fake/bin:$PATH" HOME="$fake/home" FAKE_LOG="$fake/log" FAKE_STORE="$fake/store" FAKE_BUILT="$fake/built" FAKE_ECR_ERROR="${ecr_error:-}" bash "$fake/repo/deploy/aws/push-images.sh" "${pushed:-$commit}" pilot; }
fail() { cat "$fake/log" "$fake/out" 2>/dev/null; echo "FAIL $name: $1" >&2; exit 1; }
digest_of() { echo "sha256:$(printf '%s' "fbx-$1" | sha256sum | cut -c1-64)"; }

: > "$fake/log"
run > "$fake/out" 2>&1 || fail "it refused a first push"
for service in minio chrony install front; do
  grep -qxF "docker-compose-line   $service:" "$fake/log" || fail "its Compose build did not label the $service build"
done
[ "$(grep -c "^docker-compose-line  *org\.opencontainers\.image\.revision: \"\{0,1\}$commit\"\{0,1\}$" "$fake/log")" = 4 ] || fail "its Compose build did not set org.opencontainers.image.revision=$commit on the four builds"
for service in exchange minio chrony front; do
  grep -qxF "docker push -q $registry/fbx-$service:$commit" "$fake/log" || fail "it did not push fbx-$service"
  grep -qxF "fbx-$service $registry/fbx-$service@$(digest_of "$service")" "$fake/out" || fail "it did not print fbx-$service's digest"
done

: > "$fake/log"
run > "$fake/out" 2>&1 || fail "it refused tags already in ECR whose label is the commit"
if grep -q '^docker push \|^docker tag ' "$fake/log"; then fail "it pushed or tagged a tag already in ECR"; fi
for service in exchange minio chrony front; do
  grep -qxF "docker pull -q $registry/fbx-$service@$(digest_of "$service")" "$fake/log" || fail "it did not pull fbx-$service by describe-images's digest"
  grep -qE "^docker image inspect .*org\.opencontainers\.image\.revision.* $registry/fbx-$service@$(digest_of "$service")$" "$fake/log" || fail "it did not read fbx-$service's revision label"
  grep -qxF "fbx-$service $registry/fbx-$service@$(digest_of "$service")" "$fake/out" || fail "it did not print fbx-$service's digest for the tag already in ECR"
done

for stored in "label=$other" "label=" "label=${commit:0:12}"; do
  echo "$stored" > "$fake/store/fbx-front"
  : > "$fake/log"
  if run > "$fake/out" 2>&1; then fail "it took fbx-front:$commit already in ECR whose image says '$stored'"; fi
  if grep -q '^docker push \|^docker tag ' "$fake/log"; then fail "it pushed or tagged over fbx-front:$commit whose image says '$stored'"; fi
  if grep -q '^fbx-front ' "$fake/out"; then fail "it printed an image line for fbx-front whose image says '$stored'"; fi
  grep -qF "revision label" "$fake/out" || fail "it did not say fbx-front's revision label is wrong ('$stored')"
done

rm -f "$fake/store/"*
: > "$fake/log"
if ecr_error=AccessDeniedException run > "$fake/out" 2>&1; then fail "it went on when describe-images failed with AccessDeniedException"; fi
if grep -q '^docker push \|^docker tag ' "$fake/log"; then fail "it pushed when describe-images failed with AccessDeniedException, not ImageNotFoundException"; fi
if grep -q '^fbx-[a-z]* ' "$fake/out"; then fail "it printed an image line when describe-images failed"; fi
provenance() {
  : > "$fake/log"
  if run > "$fake/out" 2>&1; then fail "it ran with $1"; fi
  if grep -v '^docker compose version$' "$fake/log" | grep -q '^docker \|^aws ecr '; then fail "it reached Docker or ECR with $1"; fi
  grep -qF "$2" "$fake/out" || fail "with $1 it did not say '$2': $(tail -n 1 "$fake/out")"
}
rm -f "$fake/store/"*
for url in https://github.com/someone/fbx-exchange.git https://github.com/rahulgurjar1983/fbx-custody.git https://github.com/rahulgurjar1983/fbx-exchange.git.evil; do
  git -C "$fake/repo" remote set-url origin "$url"
  provenance "origin $url" "not fbx-exchange"
done
git -C "$fake/repo" remote remove origin
provenance "no origin" "not fbx-exchange"
git -C "$fake/repo" remote add origin git@github.com:rahulgurjar1983/fbx-exchange.git
git -C "$fake/repo" update-ref refs/remotes/origin/main "$commit"
touch "$fake/repo/untracked"
provenance "an untracked file in the checkout" "not clean"
rm "$fake/repo/untracked"
echo changed >> "$fake/repo/deploy/compose.yaml"
provenance "a changed file in the checkout" "not clean"
git -C "$fake/repo" checkout -q -- deploy/compose.yaml
git -C "$fake/repo" -c user.name=check -c user.email=check@example.invalid commit -q --allow-empty -m local
pushed="$(git -C "$fake/repo" rev-parse HEAD)" provenance "a commit not on origin/main" "origin/main"
git -C "$fake/repo" reset -q --hard "$commit"
: > "$fake/log"
run > "$fake/out" 2>&1 || fail "it refused origin git@github.com:rahulgurjar1983/fbx-exchange.git with the commit on origin/main: $(tail -n 1 "$fake/out")"
echo "PASS push_images_builds_only_a_clean_fbx_exchange_commit_on_origin_main: deploy/aws/push-images.sh refuses an origin not github.com/rahulgurjar1983/fbx-exchange (or none), a dirty tree and a commit not on origin/main before Docker or ECR, and takes the ssh origin form"
echo "PASS $name: deploy/aws/push-images.sh builds the four images with org.opencontainers.image.revision=<commit> through a Compose file of its own; a tag already in ECR is pulled by describe-images's digest and taken only when its label is the commit (another commit's, an empty or a short label is refused with no push and no image line); a describe-images error other than ImageNotFoundException stops it"
