import sys


def ids(path):
    lines = open(path).read().splitlines()
    counts = [ln.split()[1] for ln in lines if ln.startswith("KRATOS_IDENTITIES ") and len(ln.split()) == 2]
    listed = {ln.split()[1] for ln in lines if ln.startswith("KRATOS_IDENTITY ") and len(ln.split()) == 2}
    if len(counts) != 1 or not counts[0].isdigit() or int(counts[0]) != len(listed):
        sys.exit(f"FAIL: {path} gives KRATOS_IDENTITIES {counts} and {len(listed)} KRATOS_IDENTITY lines")
    return listed


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: identities.py <earlier sessions.txt> <later sessions.txt>")
    earlier, later = ids(sys.argv[1]), ids(sys.argv[2])
    print(len(earlier - later), len(later - earlier))


if __name__ == "__main__":
    main()
