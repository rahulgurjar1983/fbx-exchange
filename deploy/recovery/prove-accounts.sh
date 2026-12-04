#!/usr/bin/env bash
set -euo pipefail
command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }
usage="usage: prove-accounts.sh --cut <seq: R6's journal head, the newest record the database backup restored>"
[ "$#" = 2 ] && [ "$1" = --cut ] && [[ "$2" =~ ^[0-9]+$ ]] || { echo "$usage" >&2; exit 2; }
cut="$2"
: "${FBX_COMPOSE:?FBX_COMPOSE must hold the compose arguments the unit runs the stack with}"
read -r -a compose <<<"$FBX_COMPOSE"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
q() { docker compose "${compose[@]}" exec -T postgres psql -X -At -F ' ' -v ON_ERROR_STOP=1 -U postgres -d "$1" -c "$2" </dev/null; }
q journal "SELECT line::jsonb->>'account', min(seq) FROM journal WHERE line::jsonb->>'kind' = 'account_opened' GROUP BY 1" > "$work/opened"
q journal "SELECT DISTINCT ON (line::jsonb->>'account', line::jsonb->'body'->>'asset') line::jsonb->>'account', line::jsonb->'body'->>'asset', line::jsonb->'body'->>'available', line::jsonb->'body'->>'reserved' FROM journal WHERE line::jsonb->>'kind' = 'balance' ORDER BY line::jsonb->>'account', line::jsonb->'body'->>'asset', seq DESC" > "$work/balances"
q identity "SELECT encode(account, 'hex'), identity, state FROM account" > "$work/owners"
q kratos "SELECT id FROM identities" > "$work/identities"
python3 -I - "$work" "$cut" <<'PY'
import sys
from pathlib import Path
w = Path(sys.argv[1])
cut = int(sys.argv[2])
opened = dict((a, int(s)) for a, s in (l.split() for l in (w / "opened").read_text().splitlines() if l.strip()))
owners = {}
for line in (w / "owners").read_text().splitlines():
    account, identity, state = line.split()
    owners.setdefault(account, []).append((identity, state))
identities = set((w / "identities").read_text().split())
balances = {}
for line in (w / "balances").read_text().splitlines():
    account, asset, available, reserved = line.split()
    balances.setdefault(account, []).append(f"{asset}={available}/{reserved}")
problems = []
lost = 0
for account in sorted(opened):
    rows = owners.get(account, [])
    if not rows and opened[account] > cut:
        lost += 1
        print(f"lost-owner {account} opened at {opened[account]} after the database cut {cut} balances {' '.join(sorted(balances.get(account, [])))}")
        continue
    identity = rows[0][0] if len(rows) == 1 else "none"
    held = "yes" if identity in identities else "no"
    print(f"account {account} identity {identity} kratos {held} balances {' '.join(sorted(balances.get(account, [])))}")
    if len(rows) != 1 or rows[0][1] != "open":
        problems.append(f"{account} has {len(rows)} owner rows {rows}")
    elif held != "yes":
        problems.append(f"{account}'s owner {identity} is not a Kratos identity")
for account, rows in sorted(owners.items()):
    if account not in opened and any(state == "open" for _, state in rows):
        problems.append(f"{account} is open in the key store but the journal never opened it")
if problems:
    for p in problems:
        print(f"FAIL {p}")
    sys.exit(1)
print(f"PASS {len(opened) - lost} accounts, each owned by exactly one identity that Kratos holds; {lost} opened after the database cut with no owner (lost-owner lines)")
PY
