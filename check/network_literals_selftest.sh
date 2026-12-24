#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fresh() {
  rm -rf "$work/tree"
  mkdir -p "$work/tree/check" "$work/tree/crates"
  for crate in fbx-journal fbx-server fbx-api; do
    mkdir -p "$work/tree/crates/$crate"
    cp -R "$root/crates/$crate/src" "$work/tree/crates/$crate/src"
  done
  cp "$root/check/network_literals.py" "$root/check/journal_lines.py" "$root/check/snapshot_encoding.py" "$root/check/snapshot_encoding_4.py" "$root/check/snapshot_encoding_5.py" "$work/tree/check/"
}
lint() {
  python3 "$work/tree/check/network_literals.py" "$work/tree" >"$work/out" 2>&1
}
refused_by() {
  if lint; then
    echo "FAIL: the network literal check passed $2" >&2
    exit 1
  fi
  if ! grep -qF -- "$1" "$work/out"; then
    echo "FAIL: the network literal check refused $2, but not with: $1" >&2
    cat "$work/out" >&2
    exit 1
  fi
}
outside="is a network literal outside the predicate and the listed tables"
fresh
lint || { echo "FAIL: the network literal check refuses the tree as it is" >&2; exit 1; }
planted=0
for expression in \
  'network == "bitcoin"' \
  '"bitcoin" == network' \
  'network != "ethereum"' \
  'matches!(network, "bitcoin")' \
  'match Some(network) { Some("bitcoin") => true, _ => false }' \
  'network.starts_with("bitcoin-")' \
  "network.split('-').next() == Some(\"ethereum\")" \
  'network == "BTC/bitcoin-regtest"' \
  'network == "bcrt"' \
  'bech32::hrp::BC == bech32::hrp::BC' \
  'bitcoin::Network::Regtest == bitcoin::Network::Regtest' \
  'self.terms.is_mainnet()' \
  'self.terms.is_mainnet ()' \
  'self.terms.is_mainnet( )' \
  'bech32::hrp :: BC == part' \
  'bitcoin::Network ::Regtest == network' \
  'network == "bit\x63oin"' \
  'network == "\u{62}crt"' \
  'network == "ethereum\
    "'; do
  fresh
  printf 'fn planted(network: &str) -> bool {\n    %s\n}\n' "$expression" >"$work/tree/crates/fbx-server/src/planted.rs"
  planted=$((planted + 1))
  refused_by "$outside" "a planted Rust form: $expression"
done
for expression in \
  "network == 'bitcoin'" \
  'network.startswith("ethereum")' \
  'f"BTC/bitcoin-{network}" == network' \
  'network == "bit\x63oin"' \
  'network == "\N{LATIN SMALL LETTER B}crt"' \
  'f"bit\x63oin" == network'; do
  fresh
  printf '\n\ndef planted(network):\n    return %s\n' "$expression" >>"$work/tree/check/journal_lines.py"
  planted=$((planted + 1))
  refused_by "$outside" "a planted Python form: $expression"
done
fresh
sed -i 's/        w.rail == "USDT\/ethereum"$/        w.rail == "USDT\/ethereum" || w.rail == "USDT\/ethereum"/' "$work/tree/crates/fbx-server/src/ledgers.rs"
grep -q 'w.rail == "USDT/ethereum" || w.rail == "USDT/ethereum"' "$work/tree/crates/fbx-server/src/ledgers.rs" \
  || { echo "FAIL: the extra-occurrence plant did not apply to resolvable" >&2; exit 1; }
planted=$((planted + 1))
refused_by "'USDT/ethereum' occurs 2 times in resolvable, not the listed 1" "a second occurrence of an allowed literal in resolvable"
fresh
printf '#[cfg(test)]\nmod tests {\n    fn t() {}\n}\n\nfn real(network: &str) -> bool {\n    network == "bitcoin"\n}\n' >"$work/tree/crates/fbx-server/src/planted.rs"
refused_by "$outside" "a literal after a test module"
fresh
printf 'fn real() {}\n\n#[cfg(test)]\nmod tests {\n    fn t(network: &str) -> bool {\n        network == "bitcoin"\n    }\n}\n' >"$work/tree/crates/fbx-server/src/planted.rs"
lint || { echo "FAIL: the network literal check refused a literal inside a test module" >&2; exit 1; }
fresh
printf '/// network == "bitcoin"\nfn real() {}\n// "bcrt"\n' >"$work/tree/crates/fbx-server/src/planted.rs"
lint || { echo "FAIL: the network literal check refused a literal in a comment" >&2; exit 1; }
fresh
sed -i 's/None if network(rail).split(.-.).next() == Some("tron")/None if network(rail).is_empty()/' "$work/tree/crates/fbx-server/src/ledgers.rs"
if grep -q '"tron"' "$work/tree/crates/fbx-server/src/ledgers.rs"; then
  echo "FAIL: the stale-entry plant did not remove the fee coin's Tron literal" >&2
  exit 1
fi
refused_by "'tron' occurs 0 times in fee_coin, not the listed 1" "a stale allowlist entry"
fresh
rm -rf "$work/tree/crates/fbx-api/src"
if lint; then
  echo "FAIL: the network literal check passed a tree without a scanned source" >&2
  exit 1
fi
echo "PASS: the network literal check refuses each of $planted planted network forms (escaped spellings, spaced calls and paths and an extra occurrence in an allowed function among them), one after a test module, a stale allowlist entry and a tree without a scanned source, each by its own message, and passes the tree, a test module's literal and a comment"
