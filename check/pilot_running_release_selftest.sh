#!/usr/bin/env bash
set -euo pipefail
name=pilot_running_release_is_the_newest_successful_stack_deployment
root="$(cd "$(dirname "$0")/.." && pwd)"
script="$root/deploy/aws/pilot-running-release.sh"
fake="$(mktemp -d)"
trap 'rm -rf "$fake"' EXIT
mkdir -p "$fake/bin"
a="$(printf 'a%.0s' {1..40})"
b="$(printf 'b%.0s' {1..40})"
c="$(printf 'c%.0s' {1..40})"
cat > "$fake/bin/gh" <<FAKE
#!/usr/bin/env bash
case "\$2" in
  *"deployments?environment=pilot&per_page=100&page=1") echo '[{"id":4,"sha":"$b"},{"id":3,"sha":"$c"}]' ;;
  *"deployments?environment=pilot&per_page=100&page=2") echo '[{"id":2,"sha":"$b"},{"id":1,"sha":"$a"}]' ;;
  *"deployments?environment=pilot"*) echo '[]' ;;
  */deployments/4/statuses*) echo '[{"state":"failure","description":"page rollout"},{"state":"success","description":"other"}]' ;;
  */deployments/3/statuses*) echo '[{"state":"success","description":"page rollout"}]' ;;
  */deployments/2/statuses*) echo '[{"state":"failure","description":"stack rollout"}]' ;;
  */deployments/1/statuses*) echo '[{"state":"success","description":"stack rollout"},{"state":"in_progress","description":"stack"}]' ;;
  *) exit 1 ;;
esac
FAKE
chmod +x "$fake/bin/gh"
got="$(PATH="$fake/bin:$PATH" bash "$script")" || { echo "FAIL $name: it failed on a list with one successful stack deployment" >&2; exit 1; }
[ "$got" = "$a" ] || { echo "FAIL $name: it named '$got', not the successful stack deployment $a (a later page success and a failed stack do not count)" >&2; exit 1; }
front_name=pilot_running_release_finds_the_newest_successful_front_deployment
got="$(PATH="$fake/bin:$PATH" bash "$script" front)" || { echo "FAIL $front_name: front lookup failed" >&2; exit 1; }
[ "$got" = "$c" ] || { echo "FAIL $front_name: it named '$got', want the successful page deployment $c" >&2; exit 1; }
sed -i 's/"success","description":"page rollout"/"inactive","description":"page rollout"/' "$fake/bin/gh"
got="$(PATH="$fake/bin:$PATH" bash "$script" front)" || { echo "FAIL $front_name: stack lookup for front failed" >&2; exit 1; }
[ "$got" = "$a" ] || { echo "FAIL $front_name: it named '$got', want the successful stack deployment $a" >&2; exit 1; }
cat > "$fake/bin/gh" <<'FAKE'
#!/usr/bin/env bash
exit 1
FAKE
if PATH="$fake/bin:$PATH" bash "$script" >/dev/null 2>&1; then echo "FAIL $name: it answered when GitHub did not" >&2; exit 1; fi
echo "PASS $name: deploy/aws/pilot-running-release.sh prints the commit of the newest pilot deployment with a success status whose description starts with stack, skips page and failed ones, and fails when GitHub cannot answer"
echo "PASS $front_name: front uses the newer successful page and falls back to the successful stack across pages"
