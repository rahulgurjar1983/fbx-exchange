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


if __name__ == "__main__":
    main()
