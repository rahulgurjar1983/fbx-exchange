#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
plant() {
  rm -rf "$work/tree"
  mkdir -p "$work/tree/check" "$work/tree/crates/fbx-budget/src" "$work/tree/crates/x/src"
  cp "$root/check/timing_literals.py" "$work/tree/check/"
  : >"$work/tree/crates/fbx-budget/src/lib.rs"
  printf '%s\n' "$1" >"$work/tree/crates/x/src/lib.rs"
}
planted=0
for line in \
  'let a = Duration::from_millis(5);' \
  'let a = Duration::from_secs_f64(0.5);' \
  'let a = Duration::from_days(1);' \
  'let a = Duration::new(3, 0);' \
  'const WAIT_MS: u64 = 2_000;' \
  'const SNAPSHOT_EVERY_MICROS: u64 = 3_600_000_000;' \
  'const HOUR_MICROS: u64 = 3_600_000_000;' \
  'const DAY_MICROS: u64 = 86_400_000_000;' \
  'client.batch_execute("SET lock_timeout = '"'"'5s'"'"'");' \
  'let t = "1_500ms";' \
  'optional("FBX_LEASE_MS", "15_000")'; do
  plant "$line"
  planted=$((planted + 1))
  if python3 "$work/tree/check/timing_literals.py" "$work/tree" >/dev/null 2>&1; then
    echo "FAIL: the literal check passed a planted timing: $line" >&2
    exit 1
  fi
done
plant "$(printf '#[cfg(test)]\nmod tests {\n    fn t() {}\n}\n\nfn real() {\n    let a = Duration::from_millis(5);\n}')"
if python3 "$work/tree/check/timing_literals.py" "$work/tree" >/dev/null 2>&1; then
  echo "FAIL: the literal check passed a timing after a test module" >&2
  exit 1
fi
plant "$(printf 'fn real() {}\n\n#[cfg(test)]\nmod tests {\n    fn t() {\n        let a = Duration::from_millis(5);\n    }\n}')"
python3 "$work/tree/check/timing_literals.py" "$work/tree" >/dev/null \
  || { echo "FAIL: the literal check refused a timing inside a test module" >&2; exit 1; }
plant "$(printf '#[cfg(test)]\nmod tests;\n\nfn real() {\n    let a = Duration::from_millis(5);\n}')"
if python3 "$work/tree/check/timing_literals.py" "$work/tree" >/dev/null 2>&1; then
  echo "FAIL: the literal check passed a timing after a test module declared with no body" >&2
  exit 1
fi
plant "$(printf '#[cfg(test)]\nmod tests {\n    const S: &str = \"{\";\n}\n\nfn real() {\n    let a = Duration::from_millis(5);\n}')"
if python3 "$work/tree/check/timing_literals.py" "$work/tree" >/dev/null 2>&1; then
  echo "FAIL: the literal check passed a timing after a test module holding a brace in a string" >&2
  exit 1
fi
for body in \
  '#[cfg(test)]\nmod tests {\n    /* { */\n}\n\nfn real() {\n    let a = Duration::from_millis(5);\n}' \
  '#[cfg(test)]\nmod tests {\n    const F: &str = r#"\n{\n"#;\n}\n\nfn real() {\n    let a = Duration::from_millis(5);\n}' \
  '/*\n#[cfg(test)]\nmod tests {\n*/\nfn real() {\n    let a = Duration::from_millis(5);\n}\n'; do
  plant "$(printf "$body")"
  if python3 "$work/tree/check/timing_literals.py" "$work/tree" >/dev/null 2>&1; then
    echo "FAIL: the literal check passed a timing hidden by a comment or raw string: $body" >&2
    exit 1
  fi
done
plant "$(printf '#[cfg(test)]\nmod tests {\n    /* } */\n    fn t() {\n        let a = Duration::from_millis(5);\n    }\n}')"
python3 "$work/tree/check/timing_literals.py" "$work/tree" >/dev/null \
  || { echo "FAIL: the literal check refused a test module with a brace in a comment" >&2; exit 1; }
plant 'let a = fbx_budget::TICK;'
python3 "$work/tree/check/timing_literals.py" "$work/tree" >/dev/null \
  || { echo "FAIL: the literal check refused a tree with no timing literal" >&2; exit 1; }
rm -rf "$work/tree/crates/fbx-budget"
if python3 "$work/tree/check/timing_literals.py" "$work/tree" >/dev/null 2>&1; then
  echo "FAIL: the literal check passed a tree with no crates/fbx-budget" >&2
  exit 1
fi
echo "PASS: the literal check refuses each of $planted planted timings, one after a test module, and a tree without fbx-budget, and passes a clean tree and a test module's own timing"
