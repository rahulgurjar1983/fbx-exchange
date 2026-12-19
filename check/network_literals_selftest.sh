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
  cp "$root/check/network_literals.py" "$root/check/journal_lines.py" "$root/check/snapshot_encoding_4.py" "$root/check/snapshot_encoding_5.py" "$work/tree/check/"
}
lint() {
  python3 "$work/tree/check/network_literals.py" "$work/tree" >/dev/null 2>&1
}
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
  'self.terms.is_mainnet()'; do
  fresh
  printf 'fn planted(network: &str) -> bool {\n    %s\n}\n' "$expression" >"$work/tree/crates/fbx-server/src/planted.rs"
  planted=$((planted + 1))
  if lint; then
    echo "FAIL: the network literal check passed a planted Rust form: $expression" >&2
    exit 1
  fi
done
for expression in \
  "network == 'bitcoin'" \
  'network.startswith("ethereum")' \
  'f"BTC/bitcoin-{network}" == network'; do
  fresh
  printf '\n\ndef planted(network):\n    return %s\n' "$expression" >>"$work/tree/check/journal_lines.py"
  planted=$((planted + 1))
  if lint; then
    echo "FAIL: the network literal check passed a planted Python form: $expression" >&2
    exit 1
  fi
done
fresh
printf '#[cfg(test)]\nmod tests {\n    fn t() {}\n}\n\nfn real(network: &str) -> bool {\n    network == "bitcoin"\n}\n' >"$work/tree/crates/fbx-server/src/planted.rs"
if lint; then
  echo "FAIL: the network literal check passed a literal after a test module" >&2
  exit 1
fi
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
if lint; then
  echo "FAIL: the network literal check passed a stale allowlist entry" >&2
  exit 1
fi
fresh
rm -rf "$work/tree/crates/fbx-api/src"
if lint; then
  echo "FAIL: the network literal check passed a tree without a scanned source" >&2
  exit 1
fi
echo "PASS: the network literal check refuses each of $planted planted network forms, one after a test module, a stale allowlist entry and a tree without a scanned source, and passes the tree, a test module's literal and a comment"
