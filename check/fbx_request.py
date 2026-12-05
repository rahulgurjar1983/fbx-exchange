import hashlib
import hmac
import json
import os
import ssl
import stat
import sys
import time
import urllib.error
import urllib.request

USAGE = "usage: fbx_request.py <https://host> <key file> <METHOD> <target> [body]"


def sign(secret, generation, timestamp, nonce, method, target, body):
    message = "\n".join(
        [generation, str(timestamp), str(nonce), method, target, hashlib.sha256(body).hexdigest()]
    ).encode()
    return hmac.new(secret, message, hashlib.sha256).hexdigest()


def read_key(path):
    mode = os.stat(path).st_mode
    if mode & (stat.S_IRWXG | stat.S_IRWXO):
        sys.exit(f"fbx_request: {path} is a key file others can read; chmod 600 it")
    with open(path, encoding="utf-8") as f:
        key = json.loads(f.read())
    if set(key) != {"account", "id", "scope", "secret"}:
        sys.exit(f"fbx_request: {path} is not a line from fbx-exchange key create")
    return key["id"], bytes.fromhex(key["secret"])


def call(base, method, target, body=b"", headers=None, *, timeout=30):
    request = urllib.request.Request(base + target, data=body or None, method=method)
    for name, value in (headers or {}).items():
        request.add_header(name, value)
    if body:
        request.add_header("Content-Type", "application/json")
    context = ssl.create_default_context()
    try:
        with urllib.request.urlopen(request, timeout=timeout, context=context) as answer:
            return answer.status, json.loads(answer.read() or b"null")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"null")


def signed(base, key_file, method, target, body=b"", *, generation=None, timeout=30):
    key_id, secret = read_key(key_file)
    if generation is None:
        status, markets = call(base, "GET", "/v1/markets", timeout=timeout)
        if status != 200:
            sys.exit(f"fbx_request: /v1/markets answered {status}: {markets}")
        generation = markets["generation"]
    now_us = time.time_ns() // 1000
    timestamp = now_us // 1000
    signature = sign(secret, generation, timestamp, now_us, method, target, body)
    return call(
        base,
        method,
        target,
        body,
        {
            "fbx-key": key_id,
            "fbx-generation": generation,
            "fbx-timestamp": str(timestamp),
            "fbx-nonce": str(now_us),
            "fbx-signature": signature,
        },
        timeout=timeout,
    )


def main(argv):
    if len(argv) not in (5, 6) or not argv[1].startswith("https://"):
        sys.exit(USAGE)
    base, key_file, method, target = argv[1].rstrip("/"), argv[2], argv[3].upper(), argv[4]
    body = argv[5].encode() if len(argv) == 6 else b""
    status, answer = signed(base, key_file, method, target, body)
    print(json.dumps({"status": status, "answer": answer}, sort_keys=True))
    return 0 if 200 <= status < 300 else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
