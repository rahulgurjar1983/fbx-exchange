import contextlib
import io
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "check"
sys.path.insert(0, str(CHECK))
import staging_stack as s

GUARDED = [CHECK / "staging_stack.py", CHECK / "staging_house.py", CHECK / "staging_page.py",
           CHECK / "page_e2e" / "staging_browser.py"]
JOURNEY = CHECK / "staging_testnet4_journey.py"
MUTATING = re.compile(r"wipe\.sh|(?<![\w-])up\.sh|(?<![\w-])house\.sh|(?<![\w-])compose\b|(?<![\w-])docker\b")
TESTNET4 = re.compile(r"(?<![\w-])testnet4(?![\w-])")
OWNER = re.compile(r"(?<![\w-])fbx-staging(?![\w-])")


def offenders(path):
    found = []
    for number, line in enumerate(path.read_text().splitlines(), 1):
        if MUTATING.search(line) and (TESTNET4.search(line) or OWNER.search(line)):
            found.append(f"{path.relative_to(ROOT)}:{number}: {line.strip()}")
    return found


def main():
    problems = []
    for path in GUARDED:
        problems += offenders(path)
    if "wipe.sh" in JOURNEY.read_text():
        problems.append(f"{JOURNEY.relative_to(ROOT)} calls wipe.sh: the journey holds the owner's testnet4 coins and must never wipe them")
    for lines in (["HTTP/1.1 200 OK"], ["Set-Cookie: csrf=abc; Path=/; Secure"], ["Set-Cookie: csrf=abc; Path=/; HttpOnly"]):
        if not s.cookie_problems(lines):
            problems.append(f"the cookie check accepted {lines}")
    if s.cookie_problems(["HTTP/1.1 302 Found", "Set-Cookie: csrf=abc; Path=/; Secure; HttpOnly; SameSite=Lax"]) != []:
        problems.append("the cookie check refused a Secure and HttpOnly cookie")
    held = (len(s.results), len(s.skips))
    with contextlib.redirect_stdout(io.StringIO()) as out:
        s.skip("9", "a_case", "the reason it was not run")
    if len(s.results) != held[0] or len(s.skips) != held[1] + 1 or "SKIP 9 a_case: the reason it was not run" not in out.getvalue():
        problems.append(f"a skipped case was not printed as SKIP with its reason and kept out of the results: {out.getvalue()!r}")
    if problems:
        print("FAIL T.2 no_server_check_names_the_owner_project_or_testnet4_for_a_mutating_call: " + "; ".join(problems), file=sys.stderr)
        sys.exit(1)
    print("PASS T.2 no_server_check_names_the_owner_project_or_testnet4_for_a_mutating_call: the regtest stack, house, page and browser "
          "checks name neither testnet4 nor the project fbx-staging in a wipe, up, house, Compose or Docker call, and the journey never "
          "wipes the chain it holds coins on")


STAGING = ROOT / "deploy" / "staging"


def protections():
    problems = []
    lib = (STAGING / "lib.sh").read_text()
    short = re.findall(r"(?m)^journal_limit_hours=([0-9]+)$", lib)
    long = re.findall(r"(?m)^journal_long_hours=([0-9]+)$", lib)
    if short != ["24"]:
        problems.append(f"lib.sh's journal_limit_hours is {short}, not the one 24")
    if len(long) != 1 or int(long[0]) <= 24:
        problems.append(f"lib.sh's journal_long_hours is {long}, not one limit over 24")
    compose = (STAGING / "compose.staging.yaml").read_text()
    if long and int(long[0]) > 24 and not re.search(r'(?m)^      FBX_PRUNED_SNAPSHOTS: "true"$', compose):
        problems.append("a limit over 24 h without FBX_PRUNED_SNAPSHOTS: \"true\" for the staging exchange")
    extend = (STAGING / "extend.sh").read_text() if (STAGING / "extend.sh").exists() else ""
    if not extend:
        problems.append("deploy/staging/extend.sh is missing")
    for need, why in (("journal_switched", "reads the journal for its encoding-5 record"),
                      ('arm_timer "$long_timer"', "arms the long timer")):
        if need not in extend:
            problems.append(f"extend.sh no longer {why}")
    if 'arm_timer "$long_timer"' in extend and 'systemctl --user stop "$timer.timer"' in extend \
            and extend.index('arm_timer "$long_timer"') > extend.index('systemctl --user stop "$timer.timer"'):
        problems.append("extend.sh stops the 24 h timer before it arms the long one")
    if 'systemctl --user stop "$timer.timer"' not in extend:
        problems.append("extend.sh never stops the 24 h timer")
    up = (STAGING / "up.sh").read_text()
    first_service = up.find("compose up -d --wait --quiet-pull exchange")
    if "deadline_before_services" not in up:
        problems.append("up.sh arms no deadline timer")
    elif first_service < 0 or up.index("deadline_before_services") > first_service:
        problems.append("up.sh starts the exchange before it arms a deadline")
    wipe = (STAGING / "wipe.sh").read_text()
    for need, why in (("still hold coins", "refuses while a wallet holds coins"), ("--sweep)", "takes --sweep"),
                      ('"$long_timer.timer"', "stops the long timer"), ('"$timer.timer"', "stops the 24 h timer")):
        if need not in wipe:
            problems.append(f"wipe.sh no longer {why}")
    if problems:
        print("FAIL T.3 staging_keeps_its_deadline_timers_and_wallet_protections_and_lifts_the_limit_only_with_pruned_snapshots: "
              + "; ".join(problems), file=sys.stderr)
        sys.exit(1)
    print("PASS T.3 staging_keeps_its_deadline_timers_and_wallet_protections_and_lifts_the_limit_only_with_pruned_snapshots: "
          "24 h until the journal switched, a longer limit only with FBX_PRUNED_SNAPSHOTS true, the long timer armed before the "
          "short one stops, and wipe.sh's balance refusal, --sweep and timer stops kept")


if __name__ == "__main__":
    main()
    protections()
