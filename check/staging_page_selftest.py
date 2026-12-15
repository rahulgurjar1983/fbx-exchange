import ast
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import staging_page as p

BROWSER = Path(__file__).resolve().parent / "page_e2e" / "staging_browser.py"
ADDRESS = "the_funds_view_shows_a_real_deposit_address"
KNOWN = ("the Funds view shows no deposit address for bitcoin-regtest; it says: 'Deposits and withdrawals are not open on this "
         "exchange. BTC on bitcoin-regtest is not supported on this page.'")
OTHER = "a_real_deposit_counts_its_confirmations_and_is_credited_after_final"


def served_env(path):
    tree = ast.parse(Path(path).read_text())
    for node in ast.walk(tree):
        if isinstance(node, ast.FunctionDef) and node.name == "journey":
            for call in ast.walk(node):
                if isinstance(call, ast.Call) and isinstance(call.func, ast.Name) and call.func.id == "serve":
                    return [ast.unparse(arg) for arg in call.args]
    return []


def main():
    problems = []
    if p.expected(ADDRESS, [KNOWN]) != []:
        problems.append(f"the known regtest address failure was not accepted: {p.expected(ADDRESS, [KNOWN])}")
    passed = p.expected(ADDRESS, [])
    if not passed or "remove the expectation" not in passed[0]:
        problems.append(f"the address step passing on regtest was not turned into a failure: {passed}")
    other_text = ["the Funds view shows no deposit address for bitcoin-regtest; it says: 'Loading'"]
    if p.expected(ADDRESS, other_text) != other_text:
        problems.append("a different address failure was hidden behind the known one")
    if p.expected(ADDRESS, [KNOWN, "a second problem"]) != [KNOWN, "a second problem"]:
        problems.append("a second problem on the address step was hidden behind the known one")
    if p.expected(OTHER, ["the deposit was not credited"]) != ["the deposit was not credited"]:
        problems.append("a failure of another step was changed by the expectation")
    if p.expected(OTHER, []) != []:
        problems.append("a passing step that is not expected to fail was turned into a failure")
    if p.browser_exit(0) != []:
        problems.append("a browser that exited 0 was judged a failure")
    for code in (1, -9, None):
        if not p.browser_exit(code):
            problems.append(f"a browser that exited {code} was not judged a failure")
    if p.deposit_sats() != 40000:
        problems.append(f"the staging browser's normal deposit is read as {p.deposit_sats()} sats, not 40000")
    if p.over_cap_sats("50000", 40000) != 50001:
        problems.append(f"a 50000-sat cap over a 40000-sat deposit gave {p.over_cap_sats('50000', 40000)}, not 50001")
    if p.over_cap_sats("40000", 40000) != 40001:
        problems.append("a cap equal to the normal deposit, which still credits it, was refused")
    for bad in ("39999", "0", None, "", "50000.0", 50000):
        try:
            p.over_cap_sats(bad, 40000)
        except p.s.Broken:
            pass
        else:
            problems.append(f"a BTC net cap of {bad!r} was accepted under the 40000-sat normal deposit")
    good = [("1", "a", []), ("2", "b", [])]
    if p.gate(good, 2) != 0:
        problems.append("every step passing did not give exit 0")
    if p.gate(good, 3) != 1:
        problems.append("a missing step did not give exit 1")
    if p.gate([("1", "a", []), ("2", "b", ["x"])], 2) != 1:
        problems.append("a failed step did not give exit 1")
    found = p.browser_problems(BROWSER)
    if found:
        problems.append("the staging browser does not reload, reread and restart the over-cap row: " + "; ".join(found))
    with tempfile.TemporaryDirectory() as tmp:
        broken = Path(tmp) / "staging_browser.py"
        broken.write_text(BROWSER.read_text().replace("page.reload()", 'page.goto("/#funds")').replace('ask("restart")', ""))
        if not p.browser_problems(broken):
            problems.append("a staging browser that navigates to a fragment and never restarts was accepted")
        ask, evidence = Path(tmp) / "ask", Path(tmp) / "evidence"
        ask.mkdir()
        (ask / "outcome.json").write_text('{"steps": []}')
        (ask / "over-cap.png").write_bytes(b"png")
        folder = p.retain(evidence, ask, "ab" * 32)
        kept = sorted(entry.name for entry in folder.iterdir())
        if kept != ["outcome.json", "over-cap.png"]:
            problems.append(f"the retained evidence is {kept}, not the outcome and the over-cap screenshot")
        if (folder / "outcome.json").read_text() != '{"steps": []}':
            problems.append("the retained outcome is not the browser's outcome")
    served = served_env(p.__file__)
    if len(served) != 4 or served[3] != "cenv":
        problems.append(f"the exchange's restart answers are served with {served}, not the Compose environment cenv")
    if problems:
        print("FAIL G.1 the_page_check_fails_on_every_regression_and_accepts_only_the_known_regtest_address_failure: " + "; ".join(problems),
              file=sys.stderr)
        sys.exit(1)
    print("PASS G.1 the_page_check_fails_on_every_regression_and_accepts_only_the_known_regtest_address_failure: the known failure is "
          "accepted only alone and word for word, its passing fails the check, any other failure or a browser exit other than 0 fails it")


if __name__ == "__main__":
    main()
