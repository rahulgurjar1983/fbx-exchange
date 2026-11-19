#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
command -v cargo >/dev/null || { echo "FAIL: cargo is not on PATH" >&2; exit 1; }
command -v tar >/dev/null || { echo "FAIL: tar is not on PATH" >&2; exit 1; }
cargo +1.96.0 --version >/dev/null || { echo "FAIL: toolchain 1.96.0 is missing" >&2; exit 1; }
cargo +1.96.0 clippy --version >/dev/null || { echo "FAIL: clippy is missing from toolchain 1.96.0" >&2; exit 1; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/tree"
tar -C "$root" --exclude=./target --exclude=./.git -cf - . | tar -C "$work/tree" -xf -
planted="$work/tree/crates/fbx-budget/tests/planted.rs"
clippy() {
  (cd "$work/tree" && env -u RUSTFLAGS -u RUSTDOCFLAGS -u CARGO_BUILD_RUSTFLAGS CARGO_TARGET_DIR="$work/target" \
    cargo +1.96.0 clippy -p fbx-budget "$@" --locked --color never -- -D warnings)
}
plant() {
  printf '#![doc = "A sleep planted by the sleep lint self-test."]\n\n#[test]\nfn planted() {\n%b}\n' "$1" >"$planted"
}
sleep_line='    std::thread::sleep(std::time::Duration::ZERO);\n'
kept="    #[expect(clippy::disallowed_methods, reason = \"a planted kept wait\")]\n$sleep_line"
over_none='    #[expect(clippy::disallowed_methods, reason = "a planted kept wait")]\n    std::thread::yield_now();\n'
no_reason="    #[expect(clippy::disallowed_methods)]\n$sleep_line"
allowed="    #[allow(clippy::disallowed_methods, reason = \"a planted kept wait\")]\n$sleep_line"
failing=(
  "a bare sleep|-D clippy::disallowed-methods|$sleep_line"
  "a kept sleep and a second bare sleep|-D clippy::disallowed-methods|$kept$sleep_line"
  "an #[expect] over no sleep|-D unfulfilled-lint-expectations|$over_none"
  "an #[expect] with no reason|-D clippy::allow-attributes-without-reason|$no_reason"
  "an #[allow] with a reason over a sleep|-D clippy::allow-attributes|$allowed"
)
passing=(
  "a sleep under a statement #[expect] with a reason|$kept"
)
for case in "${failing[@]}"; do
  IFS='|' read -r name lint body <<<"$case"
  plant "$body"
  if out="$(clippy --test planted 2>&1)"; then
    echo "FAIL: clippy passed $name" >&2
    exit 1
  fi
  grep -qF -e "$lint" <<<"$out" || { echo "FAIL: clippy refused $name but did not name $lint" >&2; echo "$out" >&2; exit 1; }
done
for case in "${passing[@]}"; do
  IFS='|' read -r name body <<<"$case"
  plant "$body"
  out="$(clippy --test planted 2>&1)" || { echo "FAIL: clippy refused $name" >&2; echo "$out" >&2; exit 1; }
done
rm "$planted"
out="$(clippy --all-targets 2>&1)" || { echo "FAIL: clippy refused the clean copy" >&2; echo "$out" >&2; exit 1; }
echo "PASS: clippy refuses each of ${#failing[@]} plants by its lint, and passes ${#passing[@]} kept sleep and the clean copy"
