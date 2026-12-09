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
                          {"method": "password", "traits": {"email": address}, "password": secrets.token_urlsafe(18)})
print("uninvited registration answered", status, json.dumps(answer, sort_keys=True)[:200])
sys.exit(0 if status == 403 else 1)
