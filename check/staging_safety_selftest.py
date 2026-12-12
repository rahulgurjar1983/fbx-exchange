import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "check"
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
    if problems:
        print("FAIL T.2 no_server_check_names_the_owner_project_or_testnet4_for_a_mutating_call: " + "; ".join(problems), file=sys.stderr)
        sys.exit(1)
    print("PASS T.2 no_server_check_names_the_owner_project_or_testnet4_for_a_mutating_call: the regtest stack, house, page and browser "
          "checks name neither testnet4 nor the project fbx-staging in a wipe, up, house, Compose or Docker call, and the journey never "
          "wipes the chain it holds coins on")


if __name__ == "__main__":
    main()
