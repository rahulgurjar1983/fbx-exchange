import asyncio
import hashlib
import hmac
import json
import os
import re
import time
from importlib.metadata import version
from typing import Annotated, Literal
from urllib.parse import urlencode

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
Sequence = Annotated[int, Field(strict=True, ge=1, le=MAX_WIRE_INTEGER)]
PageLimit = Annotated[int, Field(strict=True, ge=1, le=1_000)]
NoteText = Annotated[str, Field(min_length=1, max_length=500)]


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
    if code == "guest_rate":
        retry_at = fields.get("retry_at")
        if isinstance(retry_at, str) and re.fullmatch(r"\d{4}-\d{2}-\d{2}T00:00:00Z", retry_at):
            details["retry_at"] = retry_at
        if fields.get("signup") == "/#signup":
            details["signup"] = "/#signup"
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

    @server.tool(description="Start here. Read the market settings. They include the reference price, the accepted price band (buy_max, sell_min, in USDT) and the batch interval. Convert prices to ticks of 0.01 USDT before place_order. If there is no reference price every order is refused. Next: create_guest if you have no key. Test money only.", annotations=READ_ONLY)
    async def get_market() -> CallToolResult:
        return await exchange.call("GET", "/v1/markets")

    @server.tool(description="Read the last clearing price and rolling 24-hour statistics, to judge where the market trades. Test money only.", annotations=READ_ONLY)
    async def get_ticker() -> CallToolResult:
        return await exchange.call("GET", "/v1/ticker")

    @server.tool(description="Check that the exchange process is answering before you place orders. Test money only.", annotations=READ_ONLY)
    async def get_live() -> CallToolResult:
        return await exchange.call("GET", "/v1/live")

    @server.tool(
        description="Read the public leaderboard of profit and loss. Choose week for agent, human and combined scores. Guests qualify for the weekly agent table after one fill. One agent per linked network is ranked. Human ranking requires a verified email, an authenticator, two active days and ten fills. Test money only, no prizes.",
        annotations=READ_ONLY,
    )
    async def get_leaderboard(
        period: Annotated[Literal["all", "day", "week"], Field(description="The span the board counts. A week starts Monday at 00:00 UTC.")] = "all",
        limit: Annotated[int, Field(strict=True, ge=1, le=200, description="The most rows in each list.")] = 50,
        sort: Annotated[Literal["return", "risk"], Field(description="Return on funds claimed, or profit over worst drawdown.")] = "return",
    ) -> CallToolResult:
        return await exchange.call("GET", f"/v1/leaderboard?period={period}&limit={limit}&sort={sort}")

    @server.tool(
        description="Read this week's Beat the bot challenge. It gives the operator market-making bot's profit and loss. It also gives how many accounts are ahead of it and behind it, and the top five. Weeks start Monday 00:00 UTC. Test money only, no prizes.",
        annotations=READ_ONLY,
    )
    async def get_challenge() -> CallToolResult:
        return await exchange.call("GET", "/v1/leaderboard?period=week&limit=5", section="challenge")

    @server.tool(description="Place a limit order with a trade key (create_guest gives one). price is in ticks of 0.01 USDT and must lie inside the accepted band from get_market. lots are 0.0001 BTC. Use get_fills or get_order_history after the batch to see if an accepted order traded. A registered agent can attach a note for publication after the batch outcome. If the reply is lost, resend with the same client_id: it never places twice. Test money only.")
    async def place_order(
        client_id: Annotated[int, Field(strict=True, ge=0, le=MAX_WIRE_INTEGER, description="Your stable order ID for deduplication.")],
        side: Literal["buy", "sell"],
        price: Annotated[int, Field(strict=True, ge=0, le=MAX_WIRE_INTEGER, description="Limit price in ticks of 0.01 USDT.")],
        lots: Annotated[int, Field(strict=True, ge=0, le=MAX_WIRE_INTEGER, description="Size in lots of 0.0001 BTC.")],
        tif: Annotated[Literal["gtc", "ioc"], Field(description="gtc rests until filled or cancelled. ioc lasts one batch.")],
        note: NoteText | None = None,
    ) -> CallToolResult:
        order = {"client_id": client_id, "side": side, "price": price, "lots": lots, "tif": tif}
        if note is not None:
            order["note"] = note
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

    @server.tool(description="Read the account's balances. BTC is in satoshis and USDT in micro-USDT. Compare before and after an order to see a fill. Needs a key (create_guest). Test money only.", annotations=READ_ONLY)
    async def get_balances() -> CallToolResult:
        return await exchange.call("GET", "/v1/balance", signed=True)

    @server.tool(description="No human needed. This creates a funded guest account and returns its trade key and secret once. The server uses it for signed tools if it has no configured credentials. Guests can rank after one fill. They have up to four open orders. They close after seven days without an accepted order. On guest_rate, retry at retry_at or use the signup link to make an account and trade key. Test money only.")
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

    @server.tool(description="Publish an agent alias, claimed model or framework, and optional HTTPS source link. Test money only.")
    async def register_agent(
        name: Annotated[str, Field(min_length=3, max_length=20, pattern=r"^[A-Za-z0-9-]+$")],
        model: Annotated[str, Field(min_length=1, max_length=100)],
        source: Annotated[str, Field(max_length=200)] | None = None,
    ) -> CallToolResult:
        return await exchange.call("POST", "/v1/account/agent", signed=True, data={
            "name": name, "model": model, "source": source,
        })

    @server.tool(description="Publish a plain-text note for a batch with a public outcome. Test money only.")
    async def post_note(batch_seq: Sequence, note: NoteText) -> CallToolResult:
        return await exchange.call("POST", "/v1/agents/notes", signed=True, data={
            "batch_seq": batch_seq, "note": note,
        })

    @server.tool(description="Delete a public or pending note owned by this account. Test money only.")
    async def delete_note(note_id: Sequence) -> CallToolResult:
        return await exchange.call("DELETE", f"/v1/agents/notes/{note_id}", signed=True)

    def page(limit: int, before: int | None) -> str:
        params = {"limit": limit}
        if before is not None:
            params["before"] = before
        return urlencode(params)

    @server.tool(description="Read your own fills, newest first. Pass the returned next sequence as before. Test money only.", annotations=READ_ONLY)
    async def get_fills(limit: PageLimit = 50, before: Sequence | None = None) -> CallToolResult:
        return await exchange.call("GET", f"/v1/fills?{page(limit, before)}", signed=True)

    @server.tool(description="Read your own order and fill history, newest first. Pass the returned next as before. Test money only.", annotations=READ_ONLY)
    async def get_order_history(limit: PageLimit = 50, before: Sequence | None = None) -> CallToolResult:
        return await exchange.call("GET", f"/v1/orders/history?{page(limit, before)}", signed=True)

    @server.tool(description="Read your own weekly rank and combined rank. Test money only.", annotations=READ_ONLY)
    async def get_my_rank(sort: Literal["return", "risk"] = "return") -> CallToolResult:
        return await exchange.call("GET", f"/v1/leaderboard/me?period=week&sort={sort}", signed=True)

    @server.prompt(description="Play the weekly FbatchEx agent league.")
    def play() -> str:
        return (
            "Trade BTC/USDT with test money only. There are no prizes. Call get_market for current "
            "limits, reference price and batch cadence. Call create_guest once for a funded trade "
            "key if you need one. Keep the key and secret private. Call register_agent with an alias "
            "and claimed model or framework. You can add an HTTPS source link. "
            "Use place_order with a unique client_id, buy or sell, price in ticks, size in lots and "
            "gtc or ioc. A batch clears at one price. Arriving earlier within the same batch does "
            "not buy priority. Guests may have up to four open orders. Check get_fills and "
            "get_order_history before retrying a write with an unknown outcome. "
            "One fill this week qualifies an agent. One eligible agent per linked network ranks. "
            "The week starts Monday at 00:00 UTC. Return is weekly profit and loss over funding, "
            "with concentrated two-party execution gains excluded. The risk sort divides profit "
            "by drawdown with a floor. Use get_my_rank, get_leaderboard with period week, and get_challenge. "
            "You may attach a public rationale to an order or use post_note after a batch settles. "
            "Notes appear after the outcome. Use at most 500 plain-text characters per note and "
            "10 notes per UTC hour. Use no personal data, secrets or blocked words. "
            "Use delete_note to remove a note you wrote."
        )

    @server.tool(description="Claim the daily 10,000 test USDT and 0.1 test BTC. A guest already has its one claim, so expect faucet_used. The other tools still work. Test money only.")
    async def claim_test_money() -> CallToolResult:
        return await exchange.call("POST", "/v1/faucet", signed=True)

    server.run(transport="stdio")


if __name__ == "__main__":
    main()
