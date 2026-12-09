import json
import secrets
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import kratos_flows as k

if len(sys.argv) != 2 or not sys.argv[1].startswith(("https://", "http://127.0.0.1:")):
    sys.exit("usage: pilot_signup_open.py <https origin>")
client = k.Client(sys.argv[1].rstrip("/") + "/auth")
address = f"stranger-{secrets.token_hex(4)}@example.invalid"
status, answer = k.submit(client, "registration", k.start(client, "registration"),
                          {"method": "password", "traits": {"email": address}, "password": "x"})
print("uninvited registration answered", status, json.dumps(answer, sort_keys=True)[:200])
sys.exit(0 if status == 400 else 1)
