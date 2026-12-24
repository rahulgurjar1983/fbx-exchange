import importlib.util
import sys
from pathlib import Path

VERSION = 4
SPEC = importlib.util.spec_from_file_location("snapshot_encoding", Path(__file__).resolve().parent / "snapshot_encoding.py")
ENCODING = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ENCODING)


def __getattr__(name):
    return getattr(ENCODING, name)


def book(v):
    return ENCODING.book(v, VERSION)


def snapshot(v):
    return ENCODING.snapshot(v, VERSION)


def consistent(state):
    return ENCODING.consistent(state, VERSION)


def main():
    return ENCODING.main(VERSION)


if __name__ == "__main__":
    sys.exit(main())
