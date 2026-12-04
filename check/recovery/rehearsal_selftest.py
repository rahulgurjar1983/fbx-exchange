import os
import sys
import tempfile
from pathlib import Path

sys.dont_write_bytecode = True
os.environ["FBX_RIG_DIR"] = tempfile.mkdtemp()
sys.path.insert(0, str(Path(__file__).resolve().parent))
import rehearsal as r

GOOD = {
    "R1": lambda: r.verify_r1("status: disabled"),
    "R2": lambda: r.verify_r2(0, "segments: 3 read, 0 not on the chain\nend: g:3 h\nstop: end\n"),
    "R3": lambda: r.verify_r3([], "/rig/operator/invites"),
    "R4": lambda: r.verify_r4(0, "unsealed secrets/x.tar.age into /s: 15 files", True),
    "R5": lambda: r.verify_r5(0, "P00 INFO: restore command end: completed successfully\nrestored into g14r_postgres in 40.0 s"),
    "R6": lambda: r.verify_r6("f", 0, "90103"),
    "R7": lambda: r.verify_r7(0, "g:3:h", "g:3:h"),
    "R8": lambda: r.verify_r8(0, "lost-owner aa opened at 5 after the database cut 4\nPASS 2 accounts", ["aa"]),
    "R9a": lambda: r.verify_r9a(200, {"reply": "accepted"}),
    "R9": lambda: r.verify_r9({"a": 200, "b": 204}, {"a": 200, "b": (200, 204)}),
    "R9b": lambda: r.verify_r9b(True),
    "P": lambda: r.verify_p([]),
}
PLANTED = {
    "R1": lambda: r.verify_r1("status: enabled"),
    "R2": lambda: r.verify_r2(0, "segments: 3 read, 1 not on the chain\nend: g:3 h\nstop: gap at 2\n"),
    "R3": lambda: r.verify_r3(["g14r_postgres"], "/rig/operator/invites"),
    "R4": lambda: r.verify_r4(0, "unsealed secrets/x.tar.age into /s: 15 files", False),
    "R5": lambda: r.verify_r5(0, ""),
    "R6": lambda: r.verify_r6("f", 1, 'database "journal" does not exist'),
    "R7": lambda: r.verify_r7(0, "g:2:x", "g:3:h"),
    "R8": lambda: r.verify_r8(1, "account aa identity none kratos no\nFAIL aa has 0 owner rows", ["aa"]),
    "R9a": lambda: r.verify_r9a(503, {"code": "records_unavailable"}),
    "R9": lambda: r.verify_r9({"late revoked key (u3), after": 200}, {"late revoked key (u3), after": 401}),
    "R9b": lambda: r.verify_r9b(False),
    "P": lambda: r.verify_p(["1 balance differences"]),
}
failures = 0
for step in GOOD:
    try:
        GOOD[step]()
    except r.StopLine as e:
        failures += 1
        print(f"FAIL {step}: a good observation stopped: {e}")
    try:
        PLANTED[step]()
        failures += 1
        print(f"FAIL {step}: a planted failure did not stop")
    except r.StopLine:
        print(f"PASS {step}: a planted failure stops")
ran = []
order = ["R1", "R2", "R8", "R9a", "R9"]


def stepper(name, planted):
    def step():
        ran.append(name)
        if name == planted:
            PLANTED[name]()
    return step


r.STEPS.parent.mkdir(parents=True, exist_ok=True)
for planted in order:
    ran.clear()
    try:
        r.restore_steps([(n, stepper(n, planted)) for n in order])
        failures += 1
        print(f"FAIL driver: a planted {planted} did not end the restore")
    except SystemExit as e:
        after = ran[ran.index(planted) + 1:]
        if after or "STOP at " + planted not in str(e):
            failures += 1
            print(f"FAIL driver: after a planted {planted} these still ran: {after}")
        elif planted in ("R1", "R2", "R8") and "R9a" in ran:
            failures += 1
            print(f"FAIL driver: a failed {planted} reached serving")
        else:
            print(f"PASS driver: a planted {planted} stops the restore; nothing after it runs, serving included")
if failures:
    sys.exit(f"{failures} failed")
