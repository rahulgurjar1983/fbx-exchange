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


def llms_real_money(t, d):
    t["llms"] += "\nTrade with real money today.\n"


BREAKS = {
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
    "a rate default that the description does not state": rate_changed,
    "a signing window that the description does not state": window_changed,
    "a history page size that differs": history_maximum,
    "a route missing from the docs page": docs_without("<code>GET /v1/balance</code>"),
    "a refusal code missing from the docs page": docs_without("<code>self_trade</code>"),
    "a signature in the docs that the scheme does not give": docs_signature,
    "the llms.txt link to the description removed": llms_without("(/openapi.json)"),
    "llms.txt that offers real money": llms_real_money,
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
