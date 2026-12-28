import json
import secrets
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import kratos_flows as k


def refused_by_kratos(flow, status, answer):
    if status != 400:
        return f"the answer is {status}, not Kratos's 400"
    if not isinstance(answer, dict):
        return "the answer is not a JSON object"
    if "code" in answer:
        return f"the exchange's proxy refused it ({answer['code']}) before Kratos saw it"
    if answer.get("id") != flow.get("id"):
        return f"the answer is flow {answer.get('id')}, not the flow {flow.get('id')} this probe started"
    for node in (answer.get("ui") or {}).get("nodes") or []:
        if (node.get("attributes") or {}).get("name") == "password" and any(m.get("type") == "error" for m in node.get("messages") or []):
            return None
    return "the password node carries no error message"


if len(sys.argv) != 2 or not sys.argv[1].startswith("https://"):
    sys.exit("usage: pilot_signup_open.py <https origin>")
client = k.Client(sys.argv[1].rstrip("/") + "/auth")
address = f"stranger-{secrets.token_hex(4)}@example.invalid"
flow = k.start(client, "registration")
status, answer = k.submit(client, "registration", flow, {"method": "password", "traits": {"email": address}, "password": "x"})
print("uninvited registration answered", status, json.dumps(answer, sort_keys=True)[:200])
code = answer.get("code") if status == 429 and isinstance(answer, dict) else None
if code in ("signup_paused", "email_paused"):
    print(f"PAUSED sign-up open: the day has no place left (429 {code}), so Kratos's own answer was not exercised")
    sys.exit(0)
why = refused_by_kratos(flow, status, answer)
if why:
    print(f"NOT PROVED sign-up open: {why}")
    sys.exit(1)
print("PROVED sign-up open")
