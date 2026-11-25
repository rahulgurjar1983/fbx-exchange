import json
import ssl
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

RAIL = "BTC/bitcoin-testnet4"
NETWORK = "bitcoin-testnet4"
HOLDER = "00000000000000000000000000000001"
BOUND = "tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx"
CUSTODY_PORT = 9443
OPERATOR_PORT = 9444
CALL_TIMEOUT_S = 30
POLL_S = 1


def pause():
    time.sleep(POLL_S)


def identity(amount, txid):
    return {"amount": str(amount), "k": 0, "network": NETWORK, "to": BOUND, "token": None, "txid": txid * 32}


def block(prefix, height):
    return {"hash": prefix * 32, "height": height}


class Driver:
    def __init__(self, port, funds, host, role="client"):
        self.ctx = ssl.create_default_context(cafile=str(Path(funds) / "ca.pem"))
        self.ctx.load_cert_chain(str(Path(funds) / f"{role}.pem"), str(Path(funds) / f"{role}.key"))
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
