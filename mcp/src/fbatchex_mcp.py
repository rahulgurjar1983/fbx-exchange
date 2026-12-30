import asyncio
import hashlib
import hmac
import json
import os
import re
import time
from importlib.metadata import version
from typing import Annotated, Literal

import httpx2
from mcp.server import MCPServer
from mcp.types import CallToolResult, TextContent, ToolAnnotations
from pydantic import Field


PILOT_URL = "https://pilot.fbatchex.com"
HTTP_TIMEOUT_SECONDS = 10
MAX_WIRE_INTEGER = 2**53 - 1
HEX_ID = re.compile(r"[0-9a-f]{32}")
HEX_SECRET = re.compile(r"[0-9a-f]{64}")
READ_ONLY = ToolAnnotations(readOnlyHint=True)


class ExchangeError(Exception):
    def __init__(self, code, message, **details):
        super().__init__(message)
        self.payload = {"code": code, "message": message, **details}


def tool_result(payload, *, error=False):
    return CallToolResult(
        isError=error,
        structuredContent=payload,
        content=[TextContent(type="text", text=json.dumps(payload))],
    )


def origin_from_env():
    try:
        origin = httpx2.URL(os.environ.get("FBX_API_URL", PILOT_URL))
    except httpx2.InvalidURL:
        raise SystemExit("FBX_API_URL must be an HTTPS origin or a loopback HTTP origin.") from None
    allowed = origin.scheme == "https" or (origin.scheme == "http" and origin.host in {"127.0.0.1", "::1"})
    if not allowed or not origin.is_absolute_url or origin.userinfo or origin.raw_path != b"/" or origin.fragment:
        raise SystemExit("FBX_API_URL must be an HTTPS origin or a loopback HTTP origin.")
    return origin


async def request_json(client, method, target, *, body=b"", headers=None):
    write = method != "GET"
    unknown = {"outcome": "unknown"} if write else {}
    try:
        response = await client.request(method, target, content=body or None, headers=headers)
    except httpx2.RequestError:
        raise ExchangeError("exchange_unreachable", "The exchange did not answer.", **unknown) from None

    try:
        payload = response.json()
    except ValueError:
        payload = None
    if response.is_success:
        if isinstance(payload, dict):
            return payload
        raise ExchangeError("invalid_response", "The exchange returned an invalid JSON object.", **unknown)

    status = response.status_code
    fields = payload if isinstance(payload, dict) else {}
    code = fields.get("code")
    if not isinstance(code, str) or not re.fullmatch(r"[a-z][a-z_]{0,30}", code):
        code = "exchange_http_error"
    details = {"status": status}
    retry_after = response.headers.get("Retry-After", "")
    if re.fullmatch(r"[0-9]{1,9}", retry_after):
        details["retry_after"] = int(retry_after)
    outcome = fields.get("outcome")
    if outcome in ("not_applied", "unknown"):
        details["outcome"] = outcome
    elif write and status >= 500:
        details.update(unknown)
    raise ExchangeError(code, f"The exchange returned HTTP {status} ({code}).", **details)


class Exchange:
    def __init__(self):
        self.origin = origin_from_env()
        self.key = os.environ.get("FBX_KEY", "")
        self.secret = os.environ.get("FBX_SECRET", "")
        self.last_nonce = 0
        self.signed_calls = asyncio.Lock()

    def sign(self, generation, method, target, body):
        now_us = time.time_ns() // 1_000
        self.last_nonce = max(now_us, self.last_nonce + 1)
        if not 1 <= self.last_nonce <= MAX_WIRE_INTEGER:
            raise ExchangeError("nonce_range", "The local clock cannot supply a valid exchange nonce.")
        timestamp = str(now_us // 1_000)
        nonce = str(self.last_nonce)
        message = "\n".join((generation, timestamp, nonce, method, target, hashlib.sha256(body).hexdigest()))
        signature = hmac.digest(bytes.fromhex(self.secret), message.encode(), "sha256").hex()
        return {
            "FBX-Key": self.key,
            "FBX-Generation": generation,
            "FBX-Timestamp": timestamp,
            "FBX-Nonce": nonce,
            "FBX-Signature": signature,
        }

    async def signed_request(self, client, method, target, data):
        if not HEX_ID.fullmatch(self.key) or not HEX_SECRET.fullmatch(self.secret):
            raise ExchangeError("key_required", "Set FBX_KEY and FBX_SECRET to a valid exchange API key.")

        async with self.signed_calls:
            market = await request_json(client, "GET", "/v1/markets")
            if market.get("mode") != "certification":
                raise ExchangeError("test_money_only", "Account tools require a certification exchange (test money only).")
            generation = market.get("generation")
            if not isinstance(generation, str) or not HEX_ID.fullmatch(generation):
                raise ExchangeError("invalid_generation", "The exchange did not report a valid generation.")

            body = b"" if data is None else json.dumps(data, separators=(",", ":")).encode()
            headers = self.sign(generation, method, target, body)
            if body:
                headers["Content-Type"] = "application/json"
            payload = await request_json(client, method, target, body=body, headers=headers)
            wire = json.dumps(payload).lower()
            if any(value in wire for value in (self.key, self.secret, headers["FBX-Signature"])):
                details = {"outcome": "unknown"} if method != "GET" else {}
                raise ExchangeError("invalid_response", "The exchange returned credential material.", **details)
            return payload

    async def call(self, method, target, *, signed=False, data=None, section=None):
        try:
            async with httpx2.AsyncClient(
                base_url=self.origin, timeout=HTTP_TIMEOUT_SECONDS, follow_redirects=False, trust_env=False,
            ) as client:
                if signed:
                    payload = await self.signed_request(client, method, target, data)
                else:
                    payload = await request_json(client, method, target)
                if section is not None:
                    selected = payload.get(section)
                    if not isinstance(selected, dict):
                        raise ExchangeError("invalid_response", f"The exchange did not return {section} scores.")
                    payload = {**selected, "warming": payload.get("warming", False)}
                return tool_result(payload)
        except ExchangeError as refusal:
            return tool_result(refusal.payload, error=True)


def main():
    exchange = Exchange()
    server = MCPServer("FbatchEx", version=version("fbatchex-mcp"), log_level="WARNING")

    @server.tool(description="Start here. Read the market settings, the reference price, the accepted price band (buy_max, sell_min, in USDT) and the batch interval. Convert prices to ticks of 0.01 USDT before place_order. If there is no reference price every order is refused. Next: create_guest if you have no key. Test money only.", annotations=READ_ONLY)
    async def get_market() -> CallToolResult:
        return await exchange.call("GET", "/v1/markets")

    @server.tool(description="Read the last clearing price and rolling 24-hour statistics, to judge where the market trades. Test money only.", annotations=READ_ONLY)
    async def get_ticker() -> CallToolResult:
        return await exchange.call("GET", "/v1/ticker")

    @server.tool(description="Check that the exchange process is answering before you place orders. Test money only.", annotations=READ_ONLY)
    async def get_live() -> CallToolResult:
        return await exchange.call("GET", "/v1/live")

    @server.tool(
        description="Read the public leaderboard of profit and loss on test money. A guest is listed apart and is not ranked; ranking needs a normal account with a verified email, at least 2 active days and 10 fills. Test money only, no prizes.",
        annotations=READ_ONLY,
    )
    async def get_leaderboard(
        period: Annotated[Literal["all", "day", "week"], Field(description="The span the board counts. A week starts Monday at 00:00 UTC.")] = "all",
        limit: Annotated[int, Field(strict=True, ge=1, le=200, description="The most rows in each list.")] = 50,
        sort: Annotated[Literal["return", "risk"], Field(description="Return on funds claimed, or profit over worst drawdown.")] = "return",
    ) -> CallToolResult:
        return await exchange.call("GET", f"/v1/leaderboard?period={period}&limit={limit}&sort={sort}")

    @server.tool(
        description="Read this week's Beat the bot challenge: the operator market-making bot's profit and loss, how many accounts are ahead of and behind it, and the top five. Weeks start Monday 00:00 UTC. Test money only, no prizes.",
        annotations=READ_ONLY,
    )
    async def get_challenge() -> CallToolResult:
        return await exchange.call("GET", "/v1/leaderboard?period=week&limit=5", section="challenge")

    @server.tool(description="Place a limit order with a trade key (create_guest gives one). price is in ticks of 0.01 USDT and must lie inside the accepted band from get_market; lots are 0.0001 BTC. accepted means the order is on the book, not that it traded. After about one batch read list_open_orders (still resting) and get_balances (what changed). If the reply is lost, resend with the same client_id: it never places twice. Test money only.")
    async def place_order(
        client_id: Annotated[int, Field(strict=True, ge=0, le=MAX_WIRE_INTEGER, description="Your stable order ID for deduplication.")],
        side: Literal["buy", "sell"],
        price: Annotated[int, Field(strict=True, ge=0, le=MAX_WIRE_INTEGER, description="Limit price in ticks of 0.01 USDT.")],
        lots: Annotated[int, Field(strict=True, ge=0, le=MAX_WIRE_INTEGER, description="Size in lots of 0.0001 BTC.")],
        tif: Annotated[Literal["gtc", "ioc"], Field(description="gtc rests until filled or cancelled. ioc lasts one batch.")],
    ) -> CallToolResult:
        order = {"client_id": client_id, "side": side, "price": price, "lots": lots, "tif": tif}
        return await exchange.call("POST", "/v1/orders", signed=True, data=order)

    @server.tool(description="Cancel one resting order by the order id place_order returned. The answer says cancelled, queued (applies after this batch) or already_filled. Test money only.")
    async def cancel_order(
        order_id: Annotated[int, Field(strict=True, ge=0, le=MAX_WIRE_INTEGER, description="The exchange order ID.")],
    ) -> CallToolResult:
        return await exchange.call("DELETE", f"/v1/orders/{order_id}", signed=True)

    @server.tool(description="Cancel every open order on the account. Use it at the end of a run so no stale quotes stay. Test money only.")
    async def cancel_all() -> CallToolResult:
        return await exchange.call("DELETE", "/v1/orders", signed=True)

    @server.tool(description="Read the account's open orders: orders that are still resting after place_order. An order missing from this list has filled or been cancelled. Needs a key (create_guest). Test money only.", annotations=READ_ONLY)
    async def list_open_orders() -> CallToolResult:
        return await exchange.call("GET", "/v1/orders/open", signed=True)

    @server.tool(description="Read the account's balances. BTC is in satoshis and USDT in micro-USDT; compare before and after an order to see a fill. Needs a key (create_guest). Test money only.", annotations=READ_ONLY)
    async def get_balances() -> CallToolResult:
        return await exchange.call("GET", "/v1/balance", signed=True)

    @server.tool(description="No human needed: create a funded guest account and return its trade key and secret once. The server then uses it for place_order, cancel_order, list_open_orders and get_balances. Guests have fewer open orders, cannot rank, and close after seven days without an accepted order. If the network's daily allowance is used the answer is 429 faucet_rate or guest_rate: tell the user to sign up at the pilot page and set FBX_KEY and FBX_SECRET. Test money only.")
    async def create_guest() -> CallToolResult:
        async with exchange.signed_calls:
            result = await exchange.call("POST", "/v1/guest")
            if result.is_error:
                return result
            credentials = result.structured_content or {}
            key, secret = credentials.get("id"), credentials.get("secret")
            if not isinstance(key, str) or not HEX_ID.fullmatch(key) or not isinstance(secret, str) or not HEX_SECRET.fullmatch(secret):
                return tool_result({"code": "invalid_response", "message": "The exchange returned an invalid guest credential."}, error=True)
            if not exchange.key and not exchange.secret:
                exchange.key, exchange.secret = key, secret
            return result

    @server.tool(description="Claim the daily 10,000 test USDT and 0.1 test BTC. A guest already has its one claim, so expect faucet_used; the other tools still work. Test money only.")
    async def claim_test_money() -> CallToolResult:
        return await exchange.call("POST", "/v1/faucet", signed=True)

    server.run(transport="stdio")


if __name__ == "__main__":
    main()
