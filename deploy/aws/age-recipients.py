import re
import sys
from pathlib import Path

CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
GENERATOR = (0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3)
HRP = "age"
SIZE = 58
BLANK = re.compile(r"\s*(#.*)?$")


def polymod(values):
    chk = 1
    for value in values:
        top = chk >> 25
        chk = (chk & 0x1FFFFFF) << 5 ^ value
        for i in range(5):
            chk ^= GENERATOR[i] if ((top >> i) & 1) else 0
    return chk


def expand(hrp):
    return [ord(c) >> 5 for c in hrp] + [0] + [ord(c) & 31 for c in hrp]


def why_invalid(text):
    if text != text.lower():
        return "it is not lower case"
    position = text.rfind("1")
    if position < 1:
        return "it has no separator with a prefix before it"
    hrp, data = text[:position], text[position + 1:]
    if hrp != HRP:
        return f"its prefix is {hrp!r}, not {HRP!r}"
    if not re.fullmatch(f"[{CHARSET}]{{{SIZE}}}", data):
        return f"it is not {SIZE} Bech32 characters"
    values = [CHARSET.index(c) for c in data]
    if polymod(expand(hrp) + values) != 1:
        return "its Bech32 checksum does not verify"
    return None


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: age-recipients.py <recipients file>")
    try:
        text = Path(sys.argv[1]).read_text()
    except OSError as e:
        sys.exit(f"FAIL: the age recipients file {sys.argv[1]} is unreadable: {e}")
    lines = [ln for ln in text.splitlines() if not BLANK.fullmatch(ln)]
    if not lines:
        sys.exit("FAIL: the age recipients file holds no age1 recipient")
    problems = []
    for line in lines:
        why = why_invalid(line)
        if why:
            problems.append(f"the recipient {line!r} is not valid: {why}")
    if problems:
        sys.exit("FAIL: " + "; ".join(problems))
    print(f"ok: {len(lines)} age1 recipient(s)")


if __name__ == "__main__":
    main()
