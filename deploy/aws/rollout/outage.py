import sys
from datetime import datetime

rows = []
for line in open(sys.argv[1]).read().splitlines():
    when, _, state = line.partition(" live=")
    if state:
        rows.append((when, datetime.strptime(when, "%Y-%m-%dT%H:%M:%S.%fZ"), state))
down = next((r for r in rows if r[2] != "200"), None)
if down is None:
    print("OUTAGE /v1/live none seen from this box")
elif rows[-1][2] != "200":
    print(f"OUTAGE /v1/live not back by the end of W8 from {down[0]}")
else:
    gaps = 0
    downtime = 0.0
    began = None
    for _, at, state in rows:
        if state != "200" and began is None:
            began = at
        elif state == "200" and began is not None:
            gaps += 1
            downtime += (at - began).total_seconds()
            began = None
    span = (rows[-1][1] - down[1]).total_seconds()
    print(f"OUTAGE /v1/live downtime {downtime:.2f} s in {gaps} gap{'' if gaps == 1 else 's'}, span {span:.2f} s from {down[0]} to {rows[-1][0]}")
