import hashlib
import hmac
import html
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = "deploy/front/site"
FILES = {
    "http": "crates/fbx-api/src/http.rs",
    "unavailable": "crates/fbx-api/src/unavailable.rs",
    "signing": "crates/fbx-api/src/signing.rs",
    "kinds": "crates/fbx-journal/src/kinds.rs",
    "caddy": "deploy/front/Caddyfile",
    "main": "crates/fbx-api/src/main.rs",
    "budget": "crates/fbx-budget/src/lib.rs",
    "openapi": f"{SITE}/openapi.json",
    "llms": f"{SITE}/llms.txt",
    "index": f"{SITE}/api-index.json",
    "mcp": "mcp/src/fbatchex_mcp.py",
    "docs": f"{SITE}/docs/index.html",
    "quickstart": f"{SITE}/docs/quickstart/index.html",
    "skill": f"{SITE}/skill.md",
}
METHODS = ("get", "post", "put", "patch", "delete", "head", "options")
STATUS = {
    "BAD_REQUEST": 400,
    "UNAUTHORIZED": 401,
    "FORBIDDEN": 403,
    "NOT_FOUND": 404,
    "CONFLICT": 409,
    "UNSUPPORTED_MEDIA_TYPE": 415,
    "TOO_MANY_REQUESTS": 429,
    "SERVICE_UNAVAILABLE": 503,
}
SCOPES = {"none", "read", "trade", "withdraw", "session"}
SECURITY = {
    "none": [],
    "read": [{"signature": []}, {"session": []}],
    "trade": [{"signature": []}, {"session": []}],
    "withdraw": [{"signature": []}, {"session": []}],
    "session": [{"session": []}],
}
SIGNED_HEADERS = ["FBX-Key", "FBX-Generation", "FBX-Timestamp", "FBX-Nonce", "FBX-Signature"]


HANDLERS = {}


def handler_of(http, path, method):
    return HANDLERS[(path, method)]


class Broken(Exception):
    pass


def http_source(root):
    path = root / FILES["http"]
    source = path.read_text(encoding="utf-8")
    modules = []
    for module in re.findall(r"^mod (\w+);$", source, re.M):
        child = path.with_suffix("") / f"{module}.rs"
        if not child.is_file():
            raise Broken(f"{child.relative_to(root)} does not exist")
        modules.append(child.read_text(encoding="utf-8"))
    return "\n".join([*modules, source])


def load():
    out = {}
    for name, rel in FILES.items():
        path = ROOT / rel
        if not path.is_file():
            raise Broken(f"{rel} does not exist")
        out[name] = http_source(ROOT) if name == "http" else path.read_text(encoding="utf-8")
    return out


def balanced(text, start):
    depth, quoted, i = 1, False, start
    while i < len(text):
        c = text[i]
        if quoted:
            if c == "\\":
                i += 1
            elif c == '"':
                quoted = False
        elif c == '"':
            quoted = True
        elif c == "(":
            depth += 1
        elif c == ")":
            depth -= 1
            if depth == 0:
                return text[start:i]
        i += 1
    raise Broken("a .route( call in http.rs is never closed")


def function_body(text, name):
    m = re.search(rf"\n(?:pub\(super\) )?async fn {re.escape(name)}\b", text)
    if not m:
        raise Broken(f"http.rs has no handler named {name}")
    end = text.find("\n}\n", m.end())
    if end < 0:
        raise Broken(f"the handler {name} has no end")
    return text[m.start():end]


def scope_of(http, handler):
    body = function_body(http, handler)
    for inner in re.findall(r"\b(\w+_inner)\(", body):
        body += function_body(http, inner)
    if re.search(r"\b(page_account|owned_key|signed_in)\(", body):
        return "session"
    found = set(re.findall(r"Scope::(Read|Trade|Withdraw)\b", body))
    if len(found) > 1:
        raise Broken(f"the handler {handler} names more than one scope: {sorted(found)}")
    return found.pop().lower() if found else "none"


def routes(http):
    start = http.find("pub fn router(&self) -> Router {")
    end = http.find(".with_state(", start)
    if start < 0 or end < 0:
        raise Broken("http.rs has no `pub fn router(&self) -> Router` ending in .with_state(")
    body = http[start:end]
    found = {}
    for m in re.finditer(r"\.route\(", body):
        args = balanced(body, m.end())
        head = re.match(r'\s*"([^"]+)"\s*,(.*)\Z', args, re.S)
        if not head:
            raise Broken(f"a .route( call in http.rs does not start with a path literal: {args[:60]!r}")
        path, chain = head.groups()
        for verb, handler in re.findall(r"\b(get|post|put|patch|delete|head|options)\(\s*(?:\w+::)*(\w+)\s*\)", chain):
            found.setdefault(path, {})[verb] = scope_of(http, handler)
            HANDLERS[(path, verb)] = handler
    if not found:
        raise Broken("the router lists no route")
    return found


def free_calls(http):
    defs = set(re.findall(r"\n(?:pub\(super\) )?(?:async )?fn (\w+)", http))

    def body(name):
        m = re.search(rf"\n(?:pub\(super\) )?(?:async )?fn {name}\b", http)
        return http[m.start():http.find("\n}\n", m.end())]

    def closure(handler):
        seen, todo, text = {handler}, [handler], ""
        while todo:
            text += body(todo.pop())
            for n in re.findall(r"(?<![.\w:])(\w+)\(", text):
                if n in defs and n not in seen:
                    seen.add(n)
                    todo.append(n)
        return text

    return closure


def request_fields(http, handler):
    text = free_calls(http)(handler)
    receiver = r"(?<![\w.])(?:v|q|query|fields|form)"
    refused = set(re.findall(r'(?<![!\w.])fields\.contains_key\("(\w+)"\)\s*\{\s*return Err', text))
    refused |= set(re.findall(r'get\("(\w+)"\)\.is_some\(\) \{', text))
    read = set(re.findall(r'\b(?:word|number)\(&?\w+, "(\w+)"\)', text))
    read |= set(re.findall(receiver + r'\s*\.get\("(\w+)"\)', text))
    read |= set(re.findall(receiver + r'\["(\w+)"\]', text))
    read |= set(re.findall(r'contains_key\("(\w+)"\)', text))
    read |= set(re.findall(r'query_number\(&?\w+, "(\w+)"\)', text))
    must = set(re.findall(r'\b(?:word|number)\(&?\w+, "(\w+)"\)', text))
    must |= set(re.findall(r'!\w+\.contains_key\("(\w+)"\)', text))
    must |= set(re.findall(r'query_number\(&?\w+, "(\w+)"\)\?\s*\.ok_or', text))
    for name in read:
        if re.search(receiver + rf'\s*\.get\("{name}"\)(?:(?!;).){{0,250}}?ok_or', text, re.S):
            must.add(name)
    for group in re.findall(r'\[((?:"\w+",?\s*)+)\]\s*\.iter\(\)\s*\.all\(', text):
        must |= set(re.findall(r'"(\w+)"', group))
    for pair in re.findall(r'let \(Some\(\w+\), Some\(\w+\)\) = \(((?:\w+\.get\("\w+"\),?\s*)+)\)', text):
        must |= set(re.findall(r'"(\w+)"', pair))
    return read - refused, must - refused


def schema_fields(desc, schema):
    schema = desc["components"]["schemas"][schema["$ref"].rsplit("/", 1)[1]] if "$ref" in schema else schema
    if "oneOf" in schema:
        parts = [schema_fields(desc, part) for part in schema["oneOf"]]
        return set().union(*(p[0] for p in parts)), set().union(*(p[1] for p in parts))
    return set(schema.get("properties", {})), set(schema.get("required", []))


def problems_of_fields(t, desc, router):
    http = t["http"].split("#[cfg(test)]\nmod tests", 1)[0]
    problems = []
    for path, methods in router.items():
        for method in methods:
            handler = handler_of(http, path, method)
            op = desc["paths"].get(path, {}).get(method)
            if op is None:
                continue
            read, must = request_fields(http, handler)
            where = f"{method.upper()} {path}"
            if method == "get":
                got = {p["name"] for p in op.get("parameters", []) if p["in"] == "query"}
                need = {p["name"] for p in op.get("parameters", []) if p["in"] == "query" and p.get("required")}
            else:
                schema = op.get("requestBody", {}).get("content", {}).get("application/json", {}).get("schema")
                got, need = schema_fields(desc, schema) if schema else (set(), set())
            if got != read:
                problems.append(f"{where}: the code reads {sorted(read)} and openapi.json describes {sorted(got)}")
            elif need != must:
                problems.append(f"{where}: the code demands {sorted(must)} and openapi.json requires {sorted(need)}")
    return problems


def code_arms(text, start, arm):
    m = re.search(start, text, re.S)
    if not m:
        raise Broken(f"no match for {start!r}")
    pairs = re.findall(arm, m.group(1))
    if not pairs:
        raise Broken(f"no arm of the form {arm!r} under {start!r}")
    return pairs


def refusals(t):
    http = t["http"].split("#[cfg(test)]\nmod tests", 1)[0]
    found = {}

    def add(code, status):
        found.setdefault(code, set()).add(status)

    for status, code in re.findall(r'StatusCode::([A-Z_]+),\s*"([a-z][a-z_0-9]*)"', http):
        if status not in STATUS:
            raise Broken(f"http.rs answers {code} with StatusCode::{status}, which this check has no number for")
        add(code, STATUS[status])
    for status, code in re.findall(r'(?:ApiError|Self)::new\(\s*([^,]+?),\s*"([a-z][a-z_0-9]*)"', http):
        if not status.startswith("StatusCode::"):
            raise Broken(f"http.rs answers {code} with the status {status!r}, which this check cannot read: name a StatusCode")
    for code in re.findall(r'\{"code":\s*"([a-z][a-z_0-9]*)"', http):
        if code not in found:
            raise Broken(f"http.rs sends the code {code} in a json! body with a status this check cannot read, and no other path answers it")
    for code in re.findall(r'withdrawal_error\("([a-z_]+)"\)', http):
        add(code, 400)
    branch = r"impl From<SignError> for ApiError \{.*?let status = if e == SignError::Target \{\s*StatusCode::BAD_REQUEST\s*\} else \{\s*StatusCode::UNAUTHORIZED\s*\};"
    if not re.search(branch, http, re.S):
        raise Broken("http.rs no longer answers a SignError as 400 for Target and 401 for the rest, in the form this check reads")
    for code in (c for _, c in code_arms(t["signing"], r"pub const fn code\(self\) -> &'static str \{\s*match self \{(.*?)\n        \}",
                                         r'Self::(\w+) => "([a-z_]+)"')):
        add(code, 400 if code == "target" else 401)
    for code in (c for _, c in code_arms(t["unavailable"], r"pub const fn code\(self\) -> &'static str \{\s*match self \{(.*?)\n        \}",
                                         r'Self::(\w+) => "([a-z_]+)"')):
        add(code, 503)
    for code in (c for _, c in code_arms(t["kinds"], r"pub fn reject_name\(reason: Reject\) -> &'static str \{\s*match reason \{(.*?)\n    \}",
                                         r'Reject::(\w+) => "([a-z_]+)"')):
        add(code, 409)
    lost = re.search(r'"code":"([a-z_]+)".*?\}`\s*(\d{3})', t["caddy"], re.S)
    if not lost:
        raise Broken("the Caddyfile answers no typed code for a lost upstream")
    add(lost.group(1), int(lost.group(2)))
    return found


def problems_of_description(desc):
    problems = []
    if desc.get("openapi") != "3.1.0":
        problems.append(f"openapi is {desc.get('openapi')!r}, not '3.1.0'")
    for key in ("title", "version", "description"):
        if not isinstance(desc.get("info", {}).get(key), str) or not desc["info"][key].strip():
            problems.append(f"info.{key} is missing")
    if not desc.get("servers"):
        problems.append("servers is missing")
    schemes = desc.get("components", {}).get("securitySchemes", {})
    refs = []

    def walk(node):
        if isinstance(node, dict):
            for k, v in node.items():
                if k == "$ref":
                    refs.append(v)
                else:
                    walk(v)
        elif isinstance(node, list):
            for v in node:
                walk(v)

    walk(desc)
    for ref in refs:
        if not ref.startswith("#/"):
            problems.append(f"{ref} is not a reference inside the file")
            continue
        node = desc
        for part in ref[2:].split("/"):
            node = node.get(part) if isinstance(node, dict) else None
        if node is None:
            problems.append(f"{ref} points at nothing")
    ids = []
    for path, item in desc.get("paths", {}).items():
        wanted = set(re.findall(r"\{(\w+)\}", path))
        for method, op in item.items():
            if method not in METHODS:
                continue
            where = f"{method.upper()} {path}"
            ids.append(op.get("operationId"))
            if not op.get("summary") or not op.get("operationId"):
                problems.append(f"{where} has no summary or operationId")
            if not op.get("responses") or not any(str(c).startswith("2") for c in op["responses"]):
                problems.append(f"{where} lists no success answer")
            if op.get("x-scope") not in SCOPES:
                problems.append(f"{where} has x-scope {op.get('x-scope')!r}, not one of {sorted(SCOPES)}")
            want = SECURITY.get(op.get("x-scope"))
            if not isinstance(op.get("security"), list):
                problems.append(f"{where} has no security list")
            elif want is not None and op["security"] != want:
                problems.append(f"{where} has x-scope {op.get('x-scope')!r} and security {op['security']}, which should be {want}")
            else:
                for requirement in op["security"]:
                    for name in requirement:
                        if name not in schemes:
                            problems.append(f"{where} names the security scheme {name}, which components do not define")
            declared = {p["name"] for p in item.get("parameters", []) + op.get("parameters", []) if p.get("in") == "path"}
            if declared != wanted:
                problems.append(f"{where} declares path parameters {sorted(declared)}, the path has {sorted(wanted)}")
    if len(ids) != len(set(ids)):
        problems.append("two operations share an operationId")
    return problems


def compare(t, desc):
    problems = problems_of_description(desc)
    router = routes(t["http"])
    described = {
        path: {m: op.get("x-scope") for m, op in item.items() if m in METHODS}
        for path, item in desc.get("paths", {}).items()
    }
    for path in sorted(set(router) | set(described)):
        if path not in described:
            problems.append(f"the router serves {path}, which openapi.json does not describe")
        elif path not in router:
            problems.append(f"openapi.json describes {path}, which the router does not serve")
        else:
            for method in sorted(set(router[path]) | set(described[path])):
                if method not in described[path]:
                    problems.append(f"the router serves {method.upper()} {path}, which openapi.json does not describe")
                elif method not in router[path]:
                    problems.append(f"openapi.json describes {method.upper()} {path}, which the router does not serve")
                elif router[path][method] != described[path][method]:
                    problems.append(
                        f"{method.upper()} {path} takes {router[path][method]!r} in the code and x-scope {described[path][method]!r} in openapi.json")
    code = refusals(t)
    said = desc.get("x-refusals", {})
    listed = desc.get("components", {}).get("schemas", {}).get("Error", {}).get("properties", {}).get("code", {}).get("enum")
    for name in sorted(set(code) | set(said)):
        if name not in said:
            problems.append(f"the code answers {name} ({sorted(code[name])}), which x-refusals does not describe")
        elif name not in code:
            problems.append(f"x-refusals describes {name}, which no code answers")
        else:
            if sorted(said[name].get("status", [])) != sorted(code[name]):
                problems.append(f"{name} is answered with {sorted(code[name])} in the code and {said[name].get('status')} in x-refusals")
            if len(str(said[name].get("meaning", "")).split()) < 4:
                problems.append(f"{name} has no plain-words meaning of its own in x-refusals")
    if listed != sorted(code):
        problems.append("the Error schema's code enum is not the sorted list of the codes the code answers")
    return problems, router, code


def problems_of_numbers(t, desc):
    problems = []
    rate = re.search(r'optional\("FBX_RATE", "(\d+)"\)', t["main"])
    peer = re.search(r'optional\(\s*"FBX_PEER_RATE",\s*"(\d+)"\)', t["main"])
    window = re.search(r"pub const SIGNED_REQUEST_WINDOW: Duration = ms\((\d[\d_]*)\);", t["budget"])
    page = re.search(r"pub const HISTORY_PAGE_MAX: u64 = (\d[\d_]*);", t["budget"])
    if not (rate and peer and window and page):
        raise Broken("main.rs or fbx-budget no longer states the rate defaults, the signing window or the history page size in the form this check reads")
    seconds = int(window.group(1).replace("_", "")) // 1000
    words = desc.get("info", {}).get("description", "")
    if "/auth/" not in words:
        problems.append("info.description does not say that the /auth/ proxy is out of scope")
    if "/auth/" not in t["docs"]:
        problems.append("docs/index.html does not say that the /auth/ proxy is out of scope")
    for need in (f"{rate.group(1)} requests a second for each account", f"{peer.group(1)} requests a second from each address",
                 f"{seconds} seconds"):
        if need not in words:
            problems.append(f"info.description does not say {need!r}, which the code's default or budget gives")
    limit = [p for p in desc.get("paths", {}).get("/v1/history", {}).get("get", {}).get("parameters", []) if p.get("name") == "limit"]
    if not limit or limit[0].get("schema", {}).get("maximum") != int(page.group(1).replace("_", "")):
        problems.append("the /v1/history limit parameter's maximum is not the budget's HISTORY_PAGE_MAX")
    return problems


WHO = {
    "none": "anyone",
    "read": "a read or trade key, or a session",
    "trade": "a trade key, or a session",
    "withdraw": "a key that may withdraw, or a session",
    "session": "a signed-in session only (the page)",
}
BEGIN = "<!-- generated:{name}:begin -->"
END = "<!-- generated:{name}:end -->"


def rendered(desc):
    rows = []
    for path, item in desc["paths"].items():
        for method, op in item.items():
            if method in METHODS:
                rows.append(
                    f"<tr><td><code>{method.upper()} {html.escape(path)}</code></td><td>{html.escape(WHO[op['x-scope']])}</td>"
                    f"<td>{html.escape(op['summary'])}</td></tr>")
    codes = []
    for code, said in sorted(desc["x-refusals"].items()):
        status = ", ".join(str(n) for n in said["status"])
        codes.append(f"<tr><td><code>{html.escape(code)}</code></td><td>{status}</td><td>{html.escape(said['meaning'])}</td></tr>")
    return {"routes": "\n".join(rows), "refusals": "\n".join(codes)}


def between(page, name):
    begin, end = BEGIN.format(name=name), END.format(name=name)
    if page.count(begin) != 1 or page.count(end) != 1 or page.index(begin) > page.index(end):
        return None
    return page[page.index(begin) + len(begin):page.index(end)].strip("\n")


def problems_of_tables(t, desc):
    problems = []
    want = rendered(desc)
    for name in want:
        got = between(t["docs"], name)
        if got is None:
            problems.append(f"docs/index.html has no {BEGIN.format(name=name)} ... {END.format(name=name)} pair")
        elif got != want[name]:
            problems.append(f"the {name} table in docs/index.html is not what openapi.json gives: run python3 check/openapi_check.py gen")
    return problems


def generate():
    t = load()
    want = rendered(json.loads(t["openapi"]))
    page = t["docs"]
    for name, text in want.items():
        begin, end = BEGIN.format(name=name), END.format(name=name)
        if between(page, name) is None:
            raise Broken(f"docs/index.html has no {begin} ... {end} pair to fill")
        page = page[:page.index(begin) + len(begin)] + "\n" + text + "\n" + page[page.index(end):]
    (ROOT / FILES["docs"]).write_text(page, encoding="utf-8")


def request_blocks(page):
    blocks = []
    for raw in re.findall(r'<pre class="request"[^>]*>(.*?)</pre>', page, re.S):
        blocks.append(html.unescape(re.sub(r"<[^>]+>", "", raw)))
    return blocks


def sign(secret, generation, timestamp, nonce, method, target, body):
    message = "\n".join([generation, timestamp, nonce, method, target, hashlib.sha256(body).hexdigest()]).encode()
    return hmac.new(secret, message, hashlib.sha256).hexdigest()


def problems_of_skill(text):
    label = "skill.md's worked signing example"
    example = re.search(
        r"^### Fake signing example\n\n"
        r"Fake key ID `([0-9a-f]{32})` and fake secret `([0-9a-f]{64})`\.\n\n"
        r"Request \(body has no trailing newline\):\n\n```\n([A-Z]+) (/v1/\S+)\n([^\n]+)\n```\n\n"
        r"Exact signed text \(no trailing newline\):\n\n```\n([^`]+)\n```\n\n"
        r"Resulting headers:\n\n```\n([^`]+)\n```",
        text, re.M,
    )
    if not example:
        return [f"{label} is missing or incomplete"]
    key, secret, method, target, body, signed, headers = example.groups()
    fields = signed.splitlines()
    if len(fields) != 6 or not re.fullmatch(r"[0-9a-f]{32}\n[0-9]{13}\n[0-9]{16}", "\n".join(fields[:3])):
        return [f"{label} must show the six signed fields in order"]
    generation, timestamp, nonce = fields[:3]
    body = body.encode()
    if fields[3:] != [method, target, hashlib.sha256(body).hexdigest()]:
        return [f"{label} signs the wrong method, target or body hash"]
    signature = sign(bytes.fromhex(secret), generation, timestamp, nonce, method, target, body)
    expected = "\n".join(f"{name}: {value}" for name, value in zip(
        SIGNED_HEADERS, (key, generation, timestamp, nonce, signature), strict=True,
    ))
    if headers != expected:
        return [f"{label} shows headers that differ from the signed request"]
    return []


def problems_of_docs(t, desc, router, code):
    problems = []
    page = t["docs"]
    shown = set(re.findall(r"<code>([^<]+)</code>", page))
    for path, methods in router.items():
        for method in methods:
            if f"{method.upper()} {path}" not in shown:
                problems.append(f"docs/index.html does not show <code>{method.upper()} {path}</code>")
    for name in sorted(code):
        if name not in shown:
            problems.append(f"docs/index.html does not show the refusal code <code>{name}</code>")
    key = re.search(r'<code id="fake-secret">([0-9a-f]{64})</code>', page)
    fake_id = re.search(r'<code id="fake-key">([0-9a-f]{32})</code>', page)
    if not key or not fake_id:
        problems.append("docs/index.html names no fake key (code#fake-key and code#fake-secret)")
        return problems
    blocks = request_blocks(page)
    if not blocks:
        problems.append("docs/index.html shows no <pre class=\"request\"> block")
    for block in blocks:
        head, _, rest = block.strip("\n").partition("\n")
        m = re.fullmatch(r"([A-Z]+) (/v1/\S*) HTTP/1\.1", head)
        if not m:
            problems.append(f"a request block starts with {head!r}, not 'METHOD /v1/... HTTP/1.1'")
            continue
        method, target = m.groups()
        meta, _, body = rest.partition("\n\n")
        h = {}
        for line in meta.splitlines():
            if ": " in line:
                name, value = line.split(": ", 1)
                h[name.lower()] = value
        path = target.split("?", 1)[0]
        known = [p for p in router if re.fullmatch(re.sub(r"\{\w+\}", "[^/]+", p), path)]
        if not known or method.lower() not in router[known[0]]:
            problems.append(f"{method} {target} in docs/index.html is not a route of the router")
            continue
        present = [name for name in SIGNED_HEADERS if name.lower() in h]
        if router[known[0]][method.lower()] == "none" and not present:
            continue
        if len(present) != len(SIGNED_HEADERS):
            problems.append(f"{method} {target} in docs/index.html lacks one of {SIGNED_HEADERS}")
            continue
        if h["fbx-key"] != fake_id.group(1):
            problems.append(f"{method} {target} in docs/index.html is not signed with the page's fake key")
        want = sign(bytes.fromhex(key.group(1)), h["fbx-generation"], h["fbx-timestamp"], h["fbx-nonce"], method, target, body.strip("\n").encode())
        if want != h["fbx-signature"]:
            problems.append(f"{method} {target} in docs/index.html shows the signature {h['fbx-signature']}, the scheme gives {want}")
        if h["fbx-timestamp"] != h["fbx-nonce"][:13]:
            problems.append(f"{method} {target} in docs/index.html has a nonce that does not start with its timestamp")
    return problems


def problems_of_llms(t, desc):
    problems = []
    lines = t["llms"].splitlines()
    if not lines or not re.fullmatch(r"# \S.*", lines[0]):
        problems.append("llms.txt does not start with one '# Name' line")
    if not any(line.startswith("> ") for line in lines[:6]):
        problems.append("llms.txt has no '> summary' block quote near its top")
    links = re.findall(r"^- \[([^\]]+)\]\((/[^)\s]*)\)", t["llms"], re.M)
    targets = {u for _, u in links}
    for need in ("/openapi.json", "/docs/"):
        if need not in targets:
            problems.append(f"llms.txt does not link {need} in a '- [name](url)' list item")
    if not any(line.startswith("## ") for line in lines):
        problems.append("llms.txt has no '## ' section")
    for word in ("batch", "reference", "limit", "FBX-Signature", "feedback", "not available", "test money"):
        if word.lower() not in t["llms"].lower():
            problems.append(f"llms.txt never says {word!r}")
    for banned in ("real money", "mainnet"):
        for line in lines:
            if banned in line.lower() and not re.search(r"\b(no|not|never|without)\b", line.lower()):
                problems.append(f"llms.txt says {banned!r} in a line that does not rule it out: {line.strip()!r}")
    return problems


INDEX_LINKS = {"openapi": "/openapi.json", "llms": "/llms.txt", "docs": "/docs/", "quickstart": "/docs/quickstart/", "market": "/market/", "leaderboard": "/leaderboard/", "page": "/"}


def group_paths(desc):
    groups = {}
    for path, item in desc.get("paths", {}).items():
        for method, op in item.items():
            if method in METHODS:
                groups.setdefault(op["tags"][0], set()).add(path)
    return groups


def problems_of_discovery(t, desc):
    problems = []
    tags = [x["name"] for x in desc.get("tags", [])]
    section = re.search(r"^## Route groups\n(.*?)(?=^## |\Z)", t["llms"], re.M | re.S)
    if not section:
        problems.append("llms.txt has no '## Route groups' section")
    else:
        for tag in tags:
            if not re.search(rf"^- \*\*{re.escape(tag)}\*\*", section.group(1), re.M):
                problems.append(f"llms.txt's route groups do not list {tag!r}, a group of openapi.json")
    groups = group_paths(desc)
    for path in sorted(groups.get("Market", set())):
        if path not in t["llms"]:
            problems.append(f"llms.txt does not name the public route {path}")
    if "/api-index.json" not in t["llms"]:
        problems.append("llms.txt does not link /api-index.json")
    if not re.search(r"every route group is listed in <a href=\"/api-index\.json\">", t["docs"]):
        problems.append("the docs page does not link /api-index.json")
    index = json.loads(t["index"])
    for name, target in INDEX_LINKS.items():
        if index.get("links", {}).get(name) != target:
            problems.append(f"api-index.json links {name} to {index.get('links', {}).get(name)!r}, not {target!r}")
    if not str(index.get("links", {}).get("mcp", "")).startswith("https://") or "uvx fbatchex-mcp" not in str(index.get("mcp_start", "")):
        problems.append("api-index.json does not link the MCP server and give its start command 'uvx fbatchex-mcp'")
    listed = {g.get("name"): set(g.get("paths", [])) for g in index.get("groups", [])}
    for name in sorted(set(listed) | set(groups)):
        if name not in listed:
            problems.append(f"api-index.json does not list the route group {name!r}")
        elif name not in groups:
            problems.append(f"api-index.json lists {name!r}, which openapi.json has no routes for")
        elif listed[name] != groups[name]:
            problems.append(f"api-index.json's group {name!r} lists {sorted(listed[name] ^ groups[name])} differently from openapi.json")
    for g in index.get("groups", []):
        if len(str(g.get("about", "")).split()) < 3:
            problems.append(f"api-index.json's group {g.get('name')!r} has no one-line description")
    tools = re.findall(r"@server\.tool\(.*?\)\s*\n\s*async def (\w+)", t["mcp"], re.S)
    if not tools:
        problems.append("the MCP server source lists no tool")
    for tool in tools:
        if tool not in t["llms"]:
            problems.append(f"llms.txt does not name the MCP tool {tool}")
    if "Not in the MCP server" not in t["llms"]:
        problems.append("llms.txt does not say which features the MCP server leaves out ('Not in the MCP server')")
    return problems


LIQUIDITY_WORDS = ("the operator runs a bot that quotes both sides on test funds", "liquidity is never guaranteed")
STALE_LIQUIDITY = ("trades need other testers", "while few people are testing")


def problems_of_liquidity(t):
    problems = []
    for name in ("llms", "quickstart"):
        text = " ".join(t[name].split()).lower()
        problems += [f"{name} does not say {word!r}" for word in LIQUIDITY_WORDS if word not in text]
        problems += [f"{name} still says {word!r}" for word in STALE_LIQUIDITY if word in text]
    return problems


def check(t):
    desc = json.loads(t["openapi"])
    problems, router, code = compare(t, desc)
    problems += problems_of_fields(t, desc, router)
    problems += problems_of_numbers(t, desc)
    problems += problems_of_tables(t, desc)
    problems += problems_of_docs(t, desc, router, code)
    problems += problems_of_skill(t["skill"])
    problems += problems_of_llms(t, desc)
    problems += problems_of_discovery(t, desc)
    problems += problems_of_liquidity(t)
    return problems, router, code


def main():
    if sys.argv[1:] == ["gen"]:
        try:
            generate()
        except Broken as e:
            print(f"FAIL: {e}")
            return 1
        print("generated the routes and refusals tables of docs/index.html from openapi.json")
        return 0
    if sys.argv[1:]:
        print("usage: openapi_check.py [gen]")
        return 1
    try:
        problems, router, code = check(load())
    except (Broken, json.JSONDecodeError) as e:
        print(f"FAIL: {e}")
        return 1
    if problems:
        for p in problems:
            print(f"FAIL: {p}")
        return 1
    operations = sum(len(m) for m in router.values())
    print(f"PASS: openapi.json describes the {len(router)} paths and {operations} operations of the router, each with the scope and security its handler takes and the request fields its parser reads")
    print(f"PASS: openapi.json describes the {len(code)} refusal codes the code can answer, each with its status, and no other")
    print("PASS: docs/index.html shows every route and code, and each signed example request carries the signature the scheme gives")
    print("PASS: skill.md's worked example shows the exact signed text and matching request headers")
    print("PASS: llms.txt follows llmstxt.org, links the description and the docs, and rules out real money")
    print("PASS: llms.txt lists every route group and public route, the MCP tools and what the server leaves out, and api-index.json lists the same groups and routes as openapi.json")
    print("PASS: llms.txt and the quickstart say the operator runs a bot that quotes both sides on test funds, and liquidity is never guaranteed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
