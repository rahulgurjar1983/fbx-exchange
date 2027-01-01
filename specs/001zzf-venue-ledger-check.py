import sys
from pathlib import Path


SPEC = Path(__file__).with_name("001zzf-venue-ledger.md")
REQUIREMENTS = {
    "shared spend has a durable atomic boundary": (
        "atomic compare-and-reserve",
        "before a book accepts an order or custody accepts a withdrawal",
        "crash, retry and replay",
    ),
    "clock slots and order retries are book-scoped in replay": (
        "per-book schedule watermarks",
        "(account, book, client_id)",
        "same scheduled time and client_id",
    ),
    "restart restores the public reference by book": (
        "apply the age and publication checks per book",
        "publish each clear only for its own book",
    ),
    "format allocation and mainnet migration gate writer rollout": (
        "1zx already assigns format 3 and rule version 3",
        "prove an owner-approved migration on a copy of a mainnet journal",
        "before any venue-ledger writer is enabled",
    ),
}


def main():
    source = sys.stdin.read() if sys.argv[1:] == ["-"] else SPEC.read_text(encoding="utf-8")
    decision = " ".join(source.replace("`", "").split())
    failed = False
    for requirement, clauses in REQUIREMENTS.items():
        missing = [clause for clause in clauses if clause not in decision]
        if missing:
            failed = True
            print(f"FAIL {requirement}: missing {'; '.join(missing)}")
        else:
            print(f"PASS {requirement}")
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
