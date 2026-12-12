import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
READER = ROOT / "deploy" / "staging" / "house_funded.py"
TXID = "a4" * 32
FILLER = 200_000


def lines(path, funded):
    with open(path, "w") as f:
        if funded:
            f.write(json.dumps({"kind": "house_funded", "body": {"identity": {"txid": TXID}}}) + "\n")
        for n in range(FILLER):
            f.write(json.dumps({"kind": "balance", "body": {"available": str(n)}}) + "\n")


def piped(path):
    r = subprocess.run(["bash", "-c", 'set -o pipefail; cat "$1" | python3 -I "$2" "$3"', "_", str(path), str(READER), TXID],
                       capture_output=True, text=True, timeout=600, check=False)
    return r.returncode, r.stdout.strip(), r.stderr.strip()[-300:]


def main():
    problems = []
    with tempfile.TemporaryDirectory() as d:
        journal = Path(d) / "journal"
        for funded, want in ((True, "yes"), (False, "no")):
            lines(journal, funded)
            rc, out, err = piped(journal)
            if rc != 0 or out != want:
                problems.append(f"a {FILLER}-line journal {'with' if funded else 'without'} the funding gave exit {rc} and {out!r}, not 0 and {want!r}: {err}")
    if problems:
        print("FAIL H.1 the_pending_funding_is_read_from_a_journal_larger_than_a_pipe: " + "; ".join(problems), file=sys.stderr)
        sys.exit(1)
    print(f"PASS H.1 the_pending_funding_is_read_from_a_journal_larger_than_a_pipe: a {FILLER}-line journal piped under pipefail "
          "answers yes when it holds the funding and no when it does not, with exit 0")


if __name__ == "__main__":
    main()
