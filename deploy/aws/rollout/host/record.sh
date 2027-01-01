set -euo pipefail
journal_exclude_dump
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT; chmod 700 "$t"
q() { docker exec -i -u postgres fbx-postgres-1 psql -X -At -F '|' -v ON_ERROR_STOP=1 -d "$1" | sed '/^BEGIN$/d;/^COMMIT$/d'; }
echo "T $(date -u +%FT%T.%3NZ)"
journal_read record | sed '/^$/d' > "$t/summary"
head="$(sed -nE 's/^J_HEAD ([0-9]+) count ([0-9]+|unproven beyond [0-9]+ tail [0-9]+ of [0-9]+)$/\1/p' "$t/summary")"
if [[ ! "$head" =~ ^[0-9]+$ ]] || grep -qE '^J_GEN over-budget' "$t/summary"; then
  cat "$t/summary" >&2
  echo "FAIL: the rollout could not prove the journal head and generations within its evidence budget" >&2
  exit 1
fi
cat "$t/summary"
echo "ORDERS_WINDOW first $((head > FBX_ROLLOUT_JOURNAL_ROWS ? head - FBX_ROLLOUT_JOURNAL_ROWS + 1 : 1)) head $head"
journal_read orders "$head" > "$t/orders"
q identity > "$t/acc" <<'SQL'
BEGIN READ ONLY;
SELECT encode(account,'hex') || '|' || identity || '|' || state FROM account;
COMMIT;
SQL
q kratos > "$t/ids" <<'SQL'
BEGIN READ ONLY;
SELECT i.id || '|' || CASE WHEN EXISTS (SELECT 1 FROM identity_verifiable_addresses a WHERE a.identity_id = i.id AND a.value LIKE 'smoke-%') THEN 'smoke' ELSE 'other' END FROM identities i;
COMMIT;
SQL
q kratos <<'SQL'
BEGIN READ ONLY;
SELECT 'KRATOS_SESSIONS active ' || count(*) FILTER (WHERE active AND expires_at > now()) FROM sessions;
COMMIT;
SQL
python3 -I - "$t" "$FBX_ROLLOUT_JOURNAL_ROWS" <<'PY'
import collections, hashlib, json, sys
d = sys.argv[1]
ids = dict(l.split("|") for l in open(f"{d}/ids").read().split())
acc = [l.split("|") for l in open(f"{d}/acc").read().split()]
tester_acc = {a for a, i, s in acc if ids.get(i) == "other"}
smoke_acc = {a for a, i, s in acc if ids.get(i) == "smoke"}
orphan_acc = {a for a, i, s in acc if i not in ids}
opened, claims, open_, ioc = set(), collections.Counter(), {}, 0
with open(f"{d}/orders") as stream:
    records = [json.loads(line) for line in stream if line.strip()]
if len(records) > int(sys.argv[2]):
    sys.exit("FAIL: rollout order and account history exceeded the indexed evidence budget")
for r in sorted(records, key=lambda r: r["seq"]):
    k, b, a = r["kind"], r["body"], r.get("account")
    if k == "account_opened": opened.add(a)
    elif k == "faucet_credit": claims[a] += 1
    elif k == "order_accepted":
        if b["tif"] == "gtc": open_[r["seq"]] = [a, b["lots"]]
        else: ioc += 1
    elif k == "fill" and b["order"] in open_:
        open_[b["order"]][1] -= b["lots"]
        if open_[b["order"]][1] <= 0: del open_[b["order"]]
    elif k in ("order_cancelled", "order_expired"): open_.pop(b["order"], None)
    elif k == "cancel_all":
        for o in b["cancelled"]: open_.pop(o, None)
    elif k == "order_modified" and b["order"] in open_: open_[b["order"]][1] = b["lots"]
    elif k == "order_replaced" and open_.pop(b["order"], None): open_[r["seq"]] = [a, b["lots"]]
print("KRATOS_IDENTITIES total", len(ids), "non_smoke", sum(v == "other" for v in ids.values()), "smoke", sum(v == "smoke" for v in ids.values()))
print("KEYSTORE_ACCOUNTS total", len(acc), "of_non_smoke_identities", len(tester_acc), "of_smoke_identities", len(smoke_acc), "identity_gone", len(orphan_acc))
for a in sorted(hashlib.sha256(a.encode()).hexdigest()[:16] for a, i, s in acc):
    print("KEYSTORE_ACCOUNT", a)
print("JOURNAL_ACCOUNTS_OPENED", len(opened), "faucet_claims_total", sum(claims.values()), "faucet_claims_by_tester_accounts", sum(claims[a] for a in tester_acc))
t_open = sorted(s for s, (a, l) in open_.items() if a in tester_acc)
print("OPEN_GTC_ORDERS total", len(open_), "tester", len(t_open), "tester_order_ids", t_open, "tester_open_lots", sum(open_[s][1] for s in t_open), "ioc_accepted", ioc)
print("TESTER_ACCOUNTS_WITH_OPEN_ORDERS", len({open_[s][0] for s in t_open}))
PY
echo "PS:"; docker ps -a --format '{{.Names}} {{.Image}} {{.Status}}'
echo "EXCH $(docker inspect -f '{{.Config.Image}} {{.State.StartedAt}} {{.RestartCount}}' fbx-exchange-1)"
echo "DIGESTS:"; grep -E '^FBX_(EXCHANGE|MINIO|CHRONY|FRONT|POSTGRES)_IMAGE=' /opt/fbx/host.env
echo "UNIT $(systemctl is-active fbx-pilot)"
echo "DF $(df -h / | tail -1)"
echo DONE
