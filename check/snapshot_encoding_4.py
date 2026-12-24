import sys
from pathlib import Path

VERSION = 4
SOURCE = Path(__file__).resolve().parent / "snapshot_encoding.py"
exec(compile(SOURCE.read_text(), str(SOURCE), "exec"))

if __name__ == "__main__":
    sys.exit(main())
