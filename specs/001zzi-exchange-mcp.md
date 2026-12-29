# Plan 1zzi: the exchange over MCP

Status: plan, class B. Base `19286b9f` (`rtk proxy git rev-parse --short origin/main`).

## What this adds

A local MCP host can start the server from `mcp/` with `uvx`. `get_market` and `get_live` need no
key. `get_market` returns the exchange settings, reference price and batch interval
(`seal_interval_ms`). The API exposes the interval in `markets_answer` in
`crates/fbx-api/src/http.rs`. Check the routes with
`rtk proxy grep -nE '\.route\("/v1/' crates/fbx-api/src/http.rs`; the route table has no public
trades, candles or book endpoints.

The account tools use the key ID and secret from `FBX_KEY` and `FBX_SECRET` and sign according to
spec 1, part 2. Each signed call first reads the current generation and requires `mode` to be
`certification`. The account calls run one at a time per process so their nonces reach the exchange
in order. A lost write reply is reported as an unknown outcome. The adapter sends each write once.

## SDK and registry

Compared the official [Python SDK](https://py.sdk.modelcontextprotocol.io/v2/) and
[TypeScript SDK](https://ts.sdk.modelcontextprotocol.io/v2/serving/stdio) against the
[MCP stdio binding](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio)
and [tool rules](https://modelcontextprotocol.io/specification/2026-07-28/server/tools). Use Python
`MCPServer` from `mcp==2.4.1` for the tool schemas, stdio and version negotiation. Python fits the
existing public signing example and `uvx` runs the package directly from a checkout. An SDK spike
with `uv run --no-project --python /usr/bin/python3 --with mcp==2.4.1 python -I` opened an SDK
server over stdio and returned a successful tool result in both `auto` and `legacy` client modes.
The draft registry metadata uses the [official schema](https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json)
and its [PyPI package format](https://modelcontextprotocol.io/registry/package-types).

## Done when

`uv run --locked --no-editable --project mcp --python /usr/bin/python3 python -I mcp/test_server.py`
drives the stdio server against a loopback exchange. A client can read the market without a key,
then claim test funds, place and see an order, cancel it, and see the cleared list with a trade key.
The fake exchange checks request signatures and the test checks that mainnet sends no signed call.
