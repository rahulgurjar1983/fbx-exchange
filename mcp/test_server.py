import asyncio
import hashlib
import hmac
import json
import sys
import tempfile
import tomllib
import threading
import unittest
from contextlib import asynccontextmanager
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

from mcp.client import Client
from mcp.client.stdio import StdioServerParameters, stdio_client


KEY = bytes(range(16)).hex()
SECRET = bytes(range(32)).hex()
GENERATION = "a" * 32
ORDER = {"client_id": 7, "side": "buy", "price": 10_500_000, "lots": 10, "tif": "gtc"}
TOOLS = {
    "get_market", "get_live", "place_order", "cancel_order", "cancel_all",
    "list_open_orders", "get_balances", "claim_test_money", "get_leaderboard", "get_ticker",
    "get_challenge", "create_guest", "register_agent", "post_note", "delete_note",
    "get_fills", "get_order_history", "get_my_rank",
}
BOARD = {"period": "week", "sort": "return", "ranked": [{"rank": 1, "name": "alpha", "pnl": "1.000000"}], "unranked": []}


CHALLENGE = {"this_week": {"ahead": 1, "behind": 2, "top": []}, "last_week": {"top": []}}


class FakeExchange(HTTPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), ExchangeHandler)
        self.requests = []
        self.orders = {}
        self.last_nonce = 0
        self.market = {
            "market": "BTC/USDT", "mode": "certification", "generation": GENERATION,
            "seal_interval_ms": 500, "reference": {"price": "105000.00"}, "faucet": True,
        }
        self.live_state = "serving"
        self.refusal = None


class ExchangeHandler(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def reply(self, status, payload, headers=None):
        body = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        for name, value in (headers or {}).items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(body)

    def authorized(self, body):
        if self.headers.get("FBX-Key") != KEY or "Transfer-Encoding" in self.headers:
            return False
        generation = self.headers.get("FBX-Generation", "")
        stamp = self.headers.get("FBX-Timestamp", "")
        nonce = self.headers.get("FBX-Nonce", "")
        if generation != self.server.market["generation"] or not stamp.isdecimal() or not nonce.isdecimal():
            return False
        if not self.server.last_nonce < int(nonce) <= 2**53 - 1:
            return False
        if abs(int(stamp) - int(nonce) // 1000) > 1:
            return False
        message = "\n".join((generation, stamp, nonce, self.command, self.path, hashlib.sha256(body).hexdigest()))
        signature = hmac.digest(bytes.fromhex(SECRET), message.encode(), "sha256").hex()
        if not hmac.compare_digest(signature, self.headers.get("FBX-Signature", "")):
            return False
        self.server.last_nonce = int(nonce)
        return True

    def dispatch(self):
        server = self.server
        signed = any(name.lower().startswith("fbx-") for name in self.headers)
        server.requests.append((self.command, self.path, signed))
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        match self.command, self.path:
            case "GET", "/v1/markets" if not signed:
                return self.reply(200, server.market)
            case "GET", "/v1/ticker" if not signed:
                return self.reply(200, {"last": None, "day": {"batches": 0}})
            case "GET", "/v1/live" if not signed:
                return self.reply(200, {"state": server.live_state})
            case "GET", "/v1/leaderboard?period=week&limit=5" if not signed:
                return self.reply(200, {**BOARD, "challenge": CHALLENGE, "warming": False})
            case "GET", "/v1/leaderboard?period=week&limit=5&sort=risk" if not signed:
                return self.reply(200, BOARD)
            case "GET", "/v1/leaderboard?period=all&limit=50&sort=return" if not signed:
                return self.reply(200, {**BOARD, "period": "all"})
            case "POST", "/v1/guest" if not signed and not body:
                return self.reply(200, {"id": KEY, "secret": SECRET})
        if not self.authorized(body):
            return self.reply(401, {"code": "signature"})
        if server.refusal is not None:
            return self.reply(*server.refusal)
        generation = server.market["generation"]
        position = {"generation": generation, "watermark": {"gen": generation, "seq": 42}}
        match self.command, self.path:
            case "POST", "/v1/account/agent":
                return self.reply(200, {"agent": json.loads(body)})
            case "POST", "/v1/agents/notes":
                return self.reply(200, {"note_id": json.loads(body)["batch_seq"]})
            case "DELETE", "/v1/agents/notes/41":
                return self.reply(200, {"deleted": 41})
            case "POST", "/v1/orders" if json.loads(body) == {**ORDER, "note": "Auction thesis"}:
                return self.reply(200, {"order": 41, "note_id": 42})
            case "GET", "/v1/fills?limit=3&before=42":
                return self.reply(200, {"fills": [{"order": 41}]})
            case "GET", "/v1/orders/history?limit=3":
                return self.reply(200, {"entries": [{"order": 41}]})
            case "GET", "/v1/leaderboard/me?period=week&sort=return":
                return self.reply(200, {"rank": 1})
            case "GET", "/v1/balance":
                return self.reply(200, {"usdt_available": "10000000000", **position})
            case "GET", "/v1/orders/open":
                return self.reply(200, {"orders": list(server.orders.values()), **position})
            case "POST", "/v1/faucet" if not body:
                return self.reply(200, {"reply": "done", **position})
            case "POST", "/v1/orders" if json.loads(body) == ORDER:
                server.orders[41] = {
                    "id": 41, "side": ORDER["side"], "price": ORDER["price"], "lots": ORDER["lots"],
                    "tif": ORDER["tif"], "batch": None, "seq": 42, "fee_reserved": "0", "queued": [],
                }
                return self.reply(200, {"order": 41, "reply": "accepted", **position})
            case "DELETE", "/v1/orders/41" if not body and 41 in server.orders:
                del server.orders[41]
                return self.reply(200, {"order": 41, "reply": "cancelled", **position})
            case "DELETE", "/v1/orders" if not body:
                cancelled = list(server.orders)
                server.orders.clear()
                return self.reply(200, {"cancelled": cancelled, "queued": [], **position})
        return self.reply(400, {"code": "unexpected_request"})

    do_GET = do_POST = do_DELETE = dispatch


class StdioTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.exchange = FakeExchange()
        thread = threading.Thread(target=self.exchange.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(self.exchange.server_close)
        self.addCleanup(thread.join)
        self.addCleanup(self.exchange.shutdown)

    @asynccontextmanager
    async def connect(self, *, key="", secret="", mode="auto"):
        env = {
            "FBX_API_URL": f"http://127.0.0.1:{self.exchange.server_port}",
            "FBX_KEY": key,
            "FBX_SECRET": secret,
        }
        params = StdioServerParameters(command=sys.executable, args=["-I", "-m", "fbatchex_mcp"], env=env)
        with tempfile.TemporaryFile(mode="w+") as stderr:
            try:
                async with Client(stdio_client(params, errlog=stderr), mode=mode, read_timeout_seconds=10) as client:
                    yield client
            except Exception:
                stderr.seek(0)
                if "No module named fbatchex_mcp" in stderr.read():
                    self.fail("The fbatchex_mcp server module is missing")
                raise
            finally:
                stderr.seek(0)
                logs = stderr.read()
                for credential in (key, secret):
                    if credential:
                        self.assertFalse(credential in logs, "a credential leaked to stderr")

    async def call(self, client, name, args=None, *, error=False):
        result = await client.call_tool(name, args)
        self.assertEqual(bool(result.is_error), error, result.content)
        payload = json.loads(result.content[0].text)
        self.assertEqual(result.structured_content, payload)
        return payload

    async def test_public_tools_and_missing_key(self):
        async with self.connect() as client:
            tools = (await client.list_tools()).tools
            self.assertEqual({tool.name for tool in tools}, TOOLS)
            for tool in tools:
                self.assertIn("test money only", tool.description.lower())
            self.assertEqual(await self.call(client, "get_market"), self.exchange.market)
            self.assertEqual(await self.call(client, "get_live"), {"state": "serving"})
            self.assertEqual(await self.call(client, "get_ticker"), {"last": None, "day": {"batches": 0}})
            missing = await self.call(client, "get_balances", error=True)
            self.assertEqual(missing["code"], "key_required")
        self.assertEqual(self.exchange.requests, [
            ("GET", "/v1/markets", False), ("GET", "/v1/live", False), ("GET", "/v1/ticker", False),
        ])

    async def test_guest_uses_one_unsigned_post_and_returns_the_credential(self):
        async with self.connect() as client:
            self.assertEqual(await self.call(client, "create_guest"), {"id": KEY, "secret": SECRET})
            self.assertEqual(self.exchange.requests, [("POST", "/v1/guest", False)])
            balance = await self.call(client, "get_balances")
            self.assertEqual(balance["usdt_available"], "10000000000")
        self.assertEqual(self.exchange.requests[1:], [("GET", "/v1/markets", False), ("GET", "/v1/balance", True)])

    async def test_leaderboard_is_a_public_read_of_the_route_with_its_period_limit_and_sort(self):
        async with self.connect() as client:
            board = await self.call(client, "get_leaderboard", {"period": "week", "limit": 5, "sort": "risk"})
            self.assertEqual(board, BOARD)
            self.assertEqual((await self.call(client, "get_leaderboard"))["period"], "all")
            refused = await client.call_tool("get_leaderboard", {"period": "year"})
            self.assertTrue(refused.is_error)
        self.assertEqual(self.exchange.requests, [
            ("GET", "/v1/leaderboard?period=week&limit=5&sort=risk", False),
            ("GET", "/v1/leaderboard?period=all&limit=50&sort=return", False),
        ])

    async def test_challenge_reads_the_week_without_a_key(self):
        async with self.connect() as client:
            self.assertEqual(await self.call(client, "get_challenge"), {**CHALLENGE, "warming": False})
        self.assertEqual(self.exchange.requests, [("GET", "/v1/leaderboard?period=week&limit=5", False)])

    async def test_agent_league_tools_and_play_prompt(self):
        async with self.connect(key=KEY, secret=SECRET) as client:
            prompts = (await client.list_prompts()).prompts
            self.assertIn("play", {prompt.name for prompt in prompts})
            prompt = (await client.get_prompt("play")).messages[0].content.text
            self.assertLess(len(prompt.split()), 300)
            self.assertIn("create_guest", prompt)
            profile = {"name": "Auction-Owl", "model": "Test framework", "source": "https://example.org/code"}
            self.assertEqual(await self.call(client, "register_agent", profile), {"agent": profile})
            self.assertEqual((await self.call(client, "place_order", {**ORDER, "note": "Auction thesis"}))["note_id"], 42)
            self.assertEqual((await self.call(client, "post_note", {"batch_seq": 41, "note": "A note"}))["note_id"], 41)
            self.assertEqual((await self.call(client, "delete_note", {"note_id": 41}))["deleted"], 41)
            self.assertEqual((await self.call(client, "get_fills", {"limit": 3, "before": 42}))["fills"], [{"order": 41}])
            self.assertEqual((await self.call(client, "get_order_history", {"limit": 3}))["entries"], [{"order": 41}])
            self.assertEqual((await self.call(client, "get_my_rank"))["rank"], 1)

    async def test_signed_trade_journey_and_generation_change(self):
        async with self.connect(key=KEY, secret=SECRET, mode="legacy") as client:
            self.assertEqual((await self.call(client, "claim_test_money"))["reply"], "done")
            balance = await self.call(client, "get_balances")
            self.assertEqual(balance["usdt_available"], "10000000000")
            self.assertEqual((await self.call(client, "place_order", ORDER))["order"], 41)
            opened = await self.call(client, "list_open_orders")
            self.assertEqual(opened["orders"], [{
                "id": 41, "side": "buy", "price": 10_500_000, "lots": 10, "tif": "gtc", "batch": None,
                "seq": 42, "fee_reserved": "0", "queued": [],
            }])
            self.exchange.market["generation"] = "b" * 32
            self.assertEqual((await self.call(client, "cancel_order", {"order_id": 41}))["reply"], "cancelled")
            self.assertEqual((await self.call(client, "list_open_orders"))["orders"], [])
            await self.call(client, "place_order", ORDER)
            self.assertEqual((await self.call(client, "cancel_all"))["cancelled"], [41])
            self.assertEqual((await self.call(client, "list_open_orders"))["orders"], [])
        self.assertEqual([r[:2] for r in self.exchange.requests if r[2]], [
            ("POST", "/v1/faucet"), ("GET", "/v1/balance"), ("POST", "/v1/orders"),
            ("GET", "/v1/orders/open"), ("DELETE", "/v1/orders/41"), ("GET", "/v1/orders/open"),
            ("POST", "/v1/orders"), ("DELETE", "/v1/orders"), ("GET", "/v1/orders/open"),
        ])

    async def test_mainnet_and_missing_mode_block_signed_requests(self):
        async with self.connect(key=KEY, secret=SECRET) as client:
            self.exchange.market["mode"] = "mainnet"
            result = await self.call(client, "place_order", ORDER, error=True)
            self.assertEqual(result["code"], "test_money_only")
            del self.exchange.market["mode"]
            result = await self.call(client, "get_balances", error=True)
            self.assertEqual(result["code"], "test_money_only")
        self.assertEqual(self.exchange.requests, [("GET", "/v1/markets", False)] * 2)

    async def test_refusal_preserves_outcome_without_repeating_write_or_echoing_credentials(self):
        self.exchange.refusal = (503, {
            "code": "pending", "message": f"echo {KEY} {SECRET}", "outcome": "unknown",
        }, {"Retry-After": "2"})
        async with self.connect(key=KEY, secret=SECRET) as client:
            refusal = await self.call(client, "place_order", ORDER, error=True)
            self.assertEqual({key: refusal[key] for key in ("code", "status", "outcome", "retry_after")}, {
                "code": "pending", "status": 503, "outcome": "unknown", "retry_after": 2,
            })
            self.assertFalse(KEY in str(refusal) or SECRET in str(refusal), "a credential leaked into a tool result")
        self.assertEqual(self.exchange.requests, [("GET", "/v1/markets", False), ("POST", "/v1/orders", True)])

    async def test_signed_calls_serialize_and_redirects_do_not_forward_credentials(self):
        async with self.connect(key=KEY, secret=SECRET) as client:
            await asyncio.gather(self.call(client, "list_open_orders"), self.call(client, "get_balances"))
            self.assertEqual([r[2] for r in self.exchange.requests], [False, True, False, True])
            self.exchange.refusal = (307, {}, {"Location": "/v1/faucet"})
            result = await self.call(client, "place_order", ORDER, error=True)
            self.assertEqual(result["status"], 307)
        self.assertEqual(self.exchange.requests[-2:], [("GET", "/v1/markets", False), ("POST", "/v1/orders", True)])

    async def test_get_live_returns_state_when_exchange_is_recovering(self):
        self.exchange.live_state = "recovering"
        async with self.connect() as client:
            self.assertEqual(await self.call(client, "get_live"), {"state": "recovering"})


class RegistryManifestTests(unittest.TestCase):
    def setUp(self):
        here = Path(__file__).resolve().parent
        self.manifest = json.loads((here / "server.json").read_text())
        self.version = tomllib.loads((here / "pyproject.toml").read_text())["project"]["version"]

    def test_registry_description_fits_the_registry_limit(self):
        self.assertLessEqual(len(self.manifest["description"]), 100)

    def test_registry_versions_equal_the_package_version(self):
        self.assertEqual(self.manifest["version"], self.version)
        self.assertEqual([p["version"] for p in self.manifest["packages"]], [self.version])

    def test_registry_name_is_the_published_name(self):
        self.assertEqual(self.manifest["name"], "io.github.rahulgurjar1983/fbatchex-mcp")


if __name__ == "__main__":
    unittest.main(verbosity=2)
