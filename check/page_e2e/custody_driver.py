import json
import ssl
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import page_e2e

RAIL = "BTC/bitcoin-testnet4"
NETWORK = "bitcoin-testnet4"
HOLDER = "00000000000000000000000000000001"
BOUND = "tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx"
CUSTODY_PORT = 9443
CALL_TIMEOUT_S = 30
POLL_S = 1


def compose(project, env, *args, timeout=600):
    return subprocess.run(["docker", "compose", "-p", project, *page_e2e.FUNDS_FILES, *args], env=env, capture_output=True,
                          text=True, timeout=timeout, check=False)


def pause():
    time.sleep(POLL_S)


def identity(amount, txid):
    return {"amount": str(amount), "k": 0, "network": NETWORK, "to": BOUND, "token": None, "txid": txid * 32}


def block(prefix, height):
    return {"hash": prefix * 32, "height": height}


class Driver:
    def __init__(self, port, funds, host):
        self.ctx = ssl.create_default_context(cafile=str(Path(funds) / "ca.pem"))
        self.ctx.load_cert_chain(str(Path(funds) / "client.pem"), str(Path(funds) / "client.key"))
        self.base = f"https://{host}:{port}"
        self.token = None

    def call(self, method, path, body=None):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(self.base + path, data=data, method=method, headers={"Content-Type": "application/json"})
        try:
            r = urllib.request.urlopen(req, context=self.ctx, timeout=CALL_TIMEOUT_S)
        except urllib.error.HTTPError as e:
            r = e
        raw = r.read()
        return r.status, (json.loads(raw) if raw else None)

    def lease(self):
        s, a = self.call("POST", "/internal/v1/lease", {"holder": HOLDER})
        if s != 200 or not isinstance(a, dict) or not isinstance(a.get("token"), int):
            sys.exit(f"FAIL: the custody lease answered {s}: {a}")
        self.token = a["token"]
        return a

    def fenced(self, path, fields):
        self.lease()
        return self.call("POST", path, {"holder": HOLDER, "token": self.token, **fields})
