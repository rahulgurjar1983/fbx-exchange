import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import try_host

cases = [
    (("inactive", "not-found"), True),
    (("inactive", ""), True),
    (("inactive", "masked"), True),
    (("inactive", "disabled"), True),
    (("active", "not-found"), False),
    (("active", "masked"), False),
    (("inactive", "enabled"), False),
]
for (active, enabled), off in cases:
    assert try_host.timesyncd_off(active, enabled) is off, (active, enabled, off)
print(f"PASS: timesyncd counts as off in {sum(o for _, o in cases)} states and on in {sum(not o for _, o in cases)}, a removed unit (not-found) included")
