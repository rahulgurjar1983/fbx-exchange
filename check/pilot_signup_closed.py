import json
import secrets
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import kratos_flows as k

if len(sys.argv) != 2 or not sys.argv[1].startswith("https://"):
    sys.exit("usage: pilot_signup_closed.py <https origin>")
client = k.Client(sys.argv[1].rstrip("/") + "/auth")
address = f"stranger-{secrets.token_hex(4)}@example.invalid"
status, answer = k.submit(client, "registration", k.start(client, "registration"),
                          {"method": "password", "traits": {"email": address}, "password": "x"})
print("uninvited registration answered", status, json.dumps(answer, sort_keys=True)[:200])
code = answer.get("code") if isinstance(answer, dict) else None
if status != 403 or code != "invite":
    print(f"NOT PROVED sign-up closed: the answer is {status} with code {code}, not the proxy's 403 invite")
    sys.exit(1)
print("PROVED sign-up closed")
