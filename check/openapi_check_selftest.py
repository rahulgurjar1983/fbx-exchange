import copy
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import openapi_check as c


def fail(message):
    sys.exit(f"FAIL openapi_check_selftest: {message}")


def without_path(path):
    def plant(t, d):
        del d["paths"][path]
    return plant


def without_method(path, method):
    def plant(t, d):
        del d["paths"][path][method]
    return plant


def without_code(code):
    def plant(t, d):
        del d["x-refusals"][code]
        d["components"]["schemas"]["Error"]["properties"]["code"]["enum"].remove(code)
    return plant


def extra_code(t, d):
    d["x-refusals"]["made_up"] = {"status": [400], "meaning": "a code no code answers"}
    d["components"]["schemas"]["Error"]["properties"]["code"]["enum"].append("made_up")


def wrong_status(t, d):
    d["x-refusals"]["funds"]["status"] = [400]


def wrong_scope(t, d):
    d["paths"]["/v1/orders"]["post"]["x-scope"] = "read"


def dangling_reference(t, d):
    d["paths"]["/v1/markets"]["get"]["responses"]["200"] = {"$ref": "#/components/responses/Nowhere"}


def route_added(t, d):
    old = '            .route("/v1/history", get(history));'
    if old not in t["http"]:
        fail("the planted break expects the history route line once in http.rs")
    t["http"] = t["http"].replace(old, '            .route("/v1/history", get(history))\n            .route("/v1/extra", get(status));')


def method_added(t, d):
    old = '.route("/v1/status", get(status))'
    t["http"] = t["http"].replace(old, '.route("/v1/status", get(status).post(status))')


def code_added(t, d):
    t["http"] = t["http"].replace("fn bad_body(message: &str) -> ApiError {", 'fn bad_body(message: &str) -> ApiError {\n    let _ = ApiError::new(StatusCode::CONFLICT, "brand_new", "x");')


def reject_added(t, d):
    t["kinds"] = t["kinds"].replace('Reject::ZeroSize => "zero_size",', 'Reject::ZeroSize => "zero_size",\n        Reject::Other => "other_reason",')


def unavailable_added(t, d):
    t["unavailable"] = t["unavailable"].replace('Self::Standby => "standby",', 'Self::Standby => "standby",\n            Self::Other => "other_wait",')


def table_edited(t, d):
    marker = "<!-- generated:refusals:begin -->\n"
    if marker not in t["docs"]:
        fail("the planted break expects the refusals marker in docs/index.html")
    t["docs"] = t["docs"].replace(marker, marker + "<tr><td><code>zz</code></td><td>400</td><td>an extra row</td></tr>\n", 1)


def meaning_changed(t, d):
    d["x-refusals"]["funds"]["meaning"] = "changed words that the docs page does not have"


def security_dropped(t, d):
    d["paths"]["/v1/orders"]["post"]["security"] = []


def security_on_a_public_route(t, d):
    d["paths"]["/v1/markets"]["get"]["security"] = [{"session": []}]


def security_without_session_only(t, d):
    d["paths"]["/v1/keys"]["get"]["security"] = [{"signature": []}, {"session": []}]


def field_renamed(t, d):
    schema = d["components"]["schemas"]["OrderRequest"]
    schema["properties"]["time_in_force"] = schema["properties"].pop("tif")
    schema["required"] = ["time_in_force" if n == "tif" else n for n in schema["required"]]


def required_dropped(t, d):
    d["components"]["schemas"]["OrderRequest"]["required"].remove("tif")


def field_added(t, d):
    d["components"]["schemas"]["ModifyRequest"]["properties"]["extra"] = {"type": "integer"}


def optional_made_required(t, d):
    d["components"]["schemas"]["WithdrawalRequest"]["required"].append("expect_account")


def query_renamed(t, d):
    for p in d["paths"]["/v1/history"]["get"]["parameters"]:
        if p["name"] == "from_seq":
            p["name"] = "seq"


def query_optional(t, d):
    for p in d["paths"]["/v1/history"]["get"]["parameters"]:
        if p["name"] == "from_gen":
            p["required"] = False


def body_dropped(t, d):
    del d["paths"]["/v1/withdrawals/{id}"]["delete"]["requestBody"]


def variable_status(t, d):
    t["http"] = t["http"].replace("fn bad_body(message: &str) -> ApiError {", 'fn bad_body(message: &str) -> ApiError {\n    let _ = ApiError::new(status, "brand_new_var", "x");')


def json_code(t, d):
    t["http"] = t["http"].replace("fn bad_body(message: &str) -> ApiError {", 'fn bad_body(message: &str) -> ApiError {\n    let _ = json!({"code": "brand_new_json"});')


def sign_branch_changed(t, d):
    old = "if e == SignError::Target {\n            StatusCode::BAD_REQUEST\n        } else {\n            StatusCode::UNAUTHORIZED\n        }"
    if old not in t["http"]:
        fail("the planted break expects the SignError status branch in http.rs")
    t["http"] = t["http"].replace(old, "if e == SignError::Header {\n            StatusCode::BAD_REQUEST\n        } else {\n            StatusCode::UNAUTHORIZED\n        }")


def auth_note_dropped(t, d):
    d["info"]["description"] = d["info"]["description"].replace("/auth/", "/login/")


def docs_auth_note_dropped(t, d):
    t["docs"] = t["docs"].replace("/auth/", "/login/")


def rate_changed(t, d):
    t["main"] = t["main"].replace('optional("FBX_RATE", "20")', 'optional("FBX_RATE", "21")')


def window_changed(t, d):
    t["budget"] = t["budget"].replace("SIGNED_REQUEST_WINDOW: Duration = ms(5_000)", "SIGNED_REQUEST_WINDOW: Duration = ms(7_000)")


def history_maximum(t, d):
    for p in d["paths"]["/v1/history"]["get"]["parameters"]:
        if p["name"] == "limit":
            p["schema"]["maximum"] = 999


def docs_without(text):
    def plant(t, d):
        if text not in t["docs"]:
            fail(f"the planted break expects {text!r} in docs/index.html")
        t["docs"] = t["docs"].replace(text, "", 1)
    return plant


def docs_signature(t, d):
    marker = "FBX-Signature: "
    at = t["docs"].index(marker) + len(marker)
    flipped = "0" if t["docs"][at] != "0" else "1"
    t["docs"] = t["docs"][:at] + flipped + t["docs"][at + 1:]


def llms_without(text):
    def plant(t, d):
        if text not in t["llms"]:
            fail(f"the planted break expects {text!r} in llms.txt")
        t["llms"] = t["llms"].replace(text, "")
    return plant


def quickstart_without(text):
    def plant(t, d):
        if text not in t["quickstart"]:
            fail(f"the planted break expects {text!r} in docs/quickstart/index.html")
        t["quickstart"] = t["quickstart"].replace(text, "")
    return plant


def llms_stale_liquidity(t, d):
    t["llms"] += "\nTrades need other testers.\n"


def quickstart_stale_liquidity(t, d):
    t["quickstart"] += "<p>Expect this while few people are testing.</p>\n"


def llms_real_money(t, d):
    t["llms"] += "\nTrade with real money today.\n"


def index_without_group(t, d):
    index = json.loads(t["index"])
    index["groups"] = [g for g in index["groups"] if g["name"] != "Market"]
    t["index"] = json.dumps(index)


def index_with_extra_path(t, d):
    index = json.loads(t["index"])
    index["groups"][0]["paths"].append("/v1/made-up")
    t["index"] = json.dumps(index)


def index_link_changed(t, d):
    index = json.loads(t["index"])
    index["links"]["llms"] = "/llms.md"
    t["index"] = json.dumps(index)


def mcp_tool_added(t, d):
    t["mcp"] += "\n    @server.tool(description=\"x\")\n    async def get_candles_made_up() -> CallToolResult:\n        return None\n"


BREAKS = {
    "a route group of the description missing from llms.txt": llms_without("- **Market**"),
    "a public route missing from llms.txt": llms_without("/v1/book"),
    "the llms.txt link to the API index removed": llms_without("/api-index.json"),
    "the llms.txt line on what the MCP server leaves out removed": llms_without("Not in the MCP server"),
    "an MCP tool llms.txt does not name": mcp_tool_added,
    "a route group missing from the API index": index_without_group,
    "a route in the API index that openapi.json does not have": index_with_extra_path,
    "an API index link that points elsewhere": index_link_changed,
    "the docs page link to the API index removed": docs_without('every route group is listed in <a href="/api-index.json">'),
    "a path missing from the description": without_path("/v1/orders/open"),
    "a method missing from the description": without_method("/v1/orders", "delete"),
    "a key route missing from the description": without_path("/v1/keys/{id}/addresses"),
    "a refusal code missing from the description": without_code("collar"),
    "a refusal code only the description has": extra_code,
    "a refusal's status that differs": wrong_status,
    "a scope that differs from the handler's": wrong_scope,
    "a reference that points at nothing": dangling_reference,
    "a route added to the router": route_added,
    "a method added to a route": method_added,
    "an ApiError code added to http.rs": code_added,
    "a reject name added": reject_added,
    "an unavailable code added": unavailable_added,
    "a row added by hand to a generated table in the docs page": table_edited,
    "a meaning changed in the description but not in the docs page": meaning_changed,
    "a security list dropped from a signed route": security_dropped,
    "a session security on a public route": security_on_a_public_route,
    "a key accepted on a session-only route": security_without_session_only,
    "a request field renamed in the description": field_renamed,
    "a required field dropped from the description": required_dropped,
    "a request field the parser never reads": field_added,
    "an optional field made required": optional_made_required,
    "a query parameter renamed in the description": query_renamed,
    "a required query parameter made optional": query_optional,
    "a request body the parser reads left out": body_dropped,
    "a code sent with a variable status": variable_status,
    "a code in a json! body that no other path answers": json_code,
    "a SignError status branch changed": sign_branch_changed,
    "the /auth/ scope note dropped from the description": auth_note_dropped,
    "the /auth/ scope note dropped from the docs page": docs_auth_note_dropped,
    "a rate default that the description does not state": rate_changed,
    "a signing window that the description does not state": window_changed,
    "a history page size that differs": history_maximum,
    "a route missing from the docs page": docs_without("<code>GET /v1/balance</code>"),
    "a refusal code missing from the docs page": docs_without("<code>self_trade</code>"),
    "a signature in the docs that the scheme does not give": docs_signature,
    "the llms.txt link to the description removed": llms_without("(/openapi.json)"),
    "llms.txt that offers real money": llms_real_money,
    "llms.txt that does not say the operator's bot quotes both sides on test funds": llms_without("The operator runs a bot that quotes both sides on test funds"),
    "the quickstart that does not say the operator's bot quotes both sides on test funds": quickstart_without("The operator runs a bot that quotes both sides on test funds"),
    "llms.txt that still says trades need other testers": llms_stale_liquidity,
    "the quickstart that still says few people are testing": quickstart_stale_liquidity,
}


def main():
    try:
        base = c.load()
        clean, router, code = c.check(base)
    except (c.Broken, json.JSONDecodeError) as e:
        fail(str(e))
    if clean:
        fail(f"the real tree has problems before any plant: {clean[:3]}")
    for name, plant in BREAKS.items():
        t = dict(base)
        desc = copy.deepcopy(json.loads(base["openapi"]))
        plant(t, desc)
        t["openapi"] = json.dumps(desc)
        try:
            found, _, _ = c.check(t)
        except c.Broken as e:
            found = [str(e)]
        if not found:
            fail(f"{name}: the check stayed green")
    print(f"PASS openapi_check_selftest: the real tree is clean, and {len(BREAKS)} planted breaks each turn the check red")
    return 0


if __name__ == "__main__":
    sys.exit(main())
