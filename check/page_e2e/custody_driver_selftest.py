import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))
import custody_driver as cd
import kratos_flows as k
import page_e2e
import pilot_identity_local as pil

DEST = "tb1pqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqkgkkf5"
ADDRESS_READS = 20


class FundsStack(pil.Stack):
    def compose(self, *args, timeout=600):
        return subprocess.run(["docker", "compose", "-p", self.project, *page_e2e.FUNDS_FILES, *args], env=self.env,
                              capture_output=True, text=True, timeout=timeout, check=False)


def expect(problems, what, got, want):
    if got != want:
        problems.append(f"{what}: got {got!r}, want {want!r}")


def one(listed, key, wid):
    found = [w for w in (listed or {}).get(key, []) if w.get("id") == wid]
    return found[0] if len(found) == 1 else None


def driven(stack, driver, problems):
    user, error = pil.enrolled_user(stack, "funds")
    if error:
        k.fail(error)
    s, session = pil.v1(stack, user["client"], "GET", "/v1/session")
    if s != 200:
        k.fail(f"the funds user's session answered {s}: {session}")
    account = session["account"]
    api = lambda method, path, body=None: pil.v1(stack, user["client"], method, path, body)

    s, a = api("GET", "/v1/deposit-address?asset=BTC&network=bitcoin-testnet4")
    expect(problems, "the address before the custody service binds it", (s, a.get("state")), (200, "pending"))
    s, a = driver.call("GET", f"/internal/v1/address_requests?rail={cd.RAIL}")
    expect(problems, "the address request lists the account", (s, account in (a or {}).get("accounts", [])), (200, True))
    s, a = driver.fenced("/internal/v1/address", {"account": account, "rail": cd.RAIL, "address": cd.BOUND})
    expect(problems, "the address bind", s, 200)
    for _ in range(ADDRESS_READS):
        s, a = api("GET", "/v1/deposit-address?asset=BTC&network=bitcoin-testnet4")
        if a.get("state") == "ready":
            break
        cd.pause()
    expect(problems, "the address after the bind", (s, a.get("state"), a.get("address")), (200, "ready", cd.BOUND))

    deposit = cd.identity(40000, "a1")
    s, _ = driver.fenced("/internal/v1/pending", {"rail": cd.RAIL, "deposits": [{"identity": deposit, "confirmations": 2}], "attempts": []})
    expect(problems, "the pending deposit report", s, 200)
    s, a = api("GET", "/v1/deposits")
    got = [(d.get("txid"), d.get("confirmations"), d.get("amount")) for d in (a or {}).get("pending", [])]
    expect(problems, "the deposit while pending", (s, got, (a or {}).get("deposits")), (200, [("a1" * 32, 2, "0.0004")], []))
    s, a = api("GET", "/v1/balance")
    expect(problems, "the balance while pending", (s, a.get("btc_available")), (200, "0"))
    s, _ = driver.fenced("/internal/v1/credit", {"rail": cd.RAIL, "identity": deposit, "block": cd.block("0c", 100)})
    expect(problems, "the credit", s, 200)
    driver.fenced("/internal/v1/pending", {"rail": cd.RAIL, "deposits": [], "attempts": []})
    s, a = api("GET", "/v1/deposits")
    got = [(d.get("state"), d.get("amount"), (d.get("block") or {}).get("height")) for d in (a or {}).get("deposits", [])]
    expect(problems, "the deposit after the credit", (s, got, (a or {}).get("pending")), (200, [("credited", "0.0004", 100)], []))
    s, a = api("GET", "/v1/balance")
    expect(problems, "the balance after the credit", (s, a.get("btc_available"), a.get("btc_held")), (200, "40000", "0"))

    body = {"asset": "BTC", "network": "bitcoin-testnet4", "to": DEST, "amount": "0.0001"}
    ids = {}
    for n, name in enumerate(("completed", "failed", "reversed"), start=1):
        s, a = api("POST", "/v1/withdrawals", {**body, "client_id": 900 + n})
        expect(problems, f"the withdrawal to be {name}", s, 201)
        ids[name] = (a or {}).get("id")
    for n, name in enumerate(("completed", "failed", "reversed"), start=1):
        txid = f"b{n}" * 32
        s, _ = driver.fenced("/internal/v1/prepared", {"id": ids[name], "attempt": 1, "kind": "send", "tx": "aa", "txid": txid,
                                                       "network_fee": "141", "change": 1, "expiry": None})
        expect(problems, f"prepared for the {name} withdrawal", s, 200)
        s, _ = driver.fenced("/internal/v1/sent", {"id": ids[name], "attempt": 1, "txid": txid})
        expect(problems, f"sent for the {name} withdrawal", s, 200)
    s, _ = driver.fenced("/internal/v1/pending", {"rail": cd.RAIL, "deposits": [], "attempts": [{"id": ids["completed"], "attempt": 1, "confirmations": 1}]})
    expect(problems, "the attempt's confirmations", s, 200)
    s, a = api("GET", "/v1/withdrawals")
    w = one(a, "withdrawals", ids["completed"]) or {}
    expect(problems, "the withdrawal in flight", (s, w.get("state"), [(t.get("txid"), t.get("confirmations")) for t in w.get("attempts", [])]),
           (200, "in_flight", [("b1" * 32, 1)]))
    s, _ = driver.fenced("/internal/v1/completed", {"id": ids["completed"], "attempt": 1, "txid": "b1" * 32, "block": cd.block("0f", 103),
                                                    "network_fee": "141"})
    expect(problems, "the completion", s, 200)
    for name, n in (("failed", 2), ("reversed", 3)):
        s, _ = driver.fenced("/internal/v1/failed", {"id": ids[name], "network_fee": "0", "proof": [
            {"attempt": 1, "spenders": [{"block": cd.block("1" + str(n), 103 + n), "txid": f"c{n}" * 32}]}]})
        expect(problems, f"the failure of the {name} withdrawal", s, 200)
    s, a = api("GET", "/v1/balance")
    expect(problems, "the balance after one completed and two failed", (s, a.get("btc_available"), a.get("btc_held")), (200, "30000", "0"))
    s, a = driver.fenced("/internal/v1/failure_reversed", {"id": ids["reversed"], "occurrence": 1})
    expect(problems, "the failure reversal", s, 200)

    s, a = api("GET", "/v1/withdrawals")
    states = {name: (one(a, "withdrawals", wid) or {}).get("state") for name, wid in ids.items()}
    expect(problems, "the withdrawal states", (s, states), (200, {"completed": "completed", "failed": "failed", "reversed": "in_flight"}))
    done = one(a, "withdrawals", ids["completed"]) or {}
    expect(problems, "the completed attempt", [(t.get("txid"), (t.get("block") or {}).get("height")) for t in done.get("attempts", [])],
           [("b1" * 32, 103)])
    s, a = api("GET", "/v1/balance")
    expect(problems, "the balance after the reversal holds again", (s, a.get("btc_available"), a.get("btc_held")), (200, "20000", "0.0001"))


def main():
    with tempfile.TemporaryDirectory() as tmp:
        stack, driver = None, None
        problems = []
        try:
            project, env, invites, funds = page_e2e.funds_fixture(Path(tmp), "fbx-funds-selftest")
            stack = FundsStack(project, env, invites)
            stack.up()
            driver = cd.Driver(stack.port("exchange", cd.CUSTODY_PORT), funds, "127.0.0.1")
            driven(stack, driver, problems)
        finally:
            if stack is not None:
                down = stack.compose("down", "-v", "--remove-orphans", "--timeout", "5")
                if down.returncode != 0:
                    problems.append(f"the funds stack was not taken down: {down.stderr[-1000:]}")
        name = "a_driven_deposit_reaches_credited_and_a_withdrawal_reaches_completed_failed_and_reversed"
        if problems:
            k.fail(f"{name}: {'; '.join(problems)}")
        k.passed(name)


if __name__ == "__main__":
    main()
