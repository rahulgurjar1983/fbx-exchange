#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd -P)"
cd "$root"
for tool in cargo docker; do command -v "$tool" >/dev/null || { echo "FAIL: $tool is required" >&2; exit 1; }; done
env="$(check/test_env.sh)"
eval "$env"
trap 'check/test_env.sh stop' EXIT
cargo +1.96.0 run --release --locked -p fbx-server --example outcome_commit -- "$@"
