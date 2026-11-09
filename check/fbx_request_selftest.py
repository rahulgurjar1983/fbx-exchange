import json
import os
import pathlib
import subprocess
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import fbx_request

SECRET = bytes(range(32))
GEN = "6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071"
TS = 1_793_869_200_000
BODY = b'{"client_id":7,"side":"buy","price":10500000,"lots":10,"tif":"gtc"}'

post = fbx_request.sign(SECRET, GEN, TS, 1_793_869_200_000_001, "POST", "/v1/orders", BODY)
assert post == "1252049a923d4498ca93d69a64e31427ff1122d43f8fc11f15dd8c6ccaed3d64", post
get = fbx_request.sign(
    SECRET,
    GEN,
    TS,
    1_793_869_200_000_002,
    "GET",
    "/v1/history?from_gen=6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071&from_seq=1&limit=100",
    b"",
)
assert get == "91f21445ab91260b81c08b03ae166e8299fa23f93073ca7519afe60be18e36c9", get

with tempfile.TemporaryDirectory() as d:
    key = pathlib.Path(d) / "key.json"
    key.write_text(json.dumps({"account": "0" * 32, "id": "1" * 32, "scope": "trade", "secret": SECRET.hex()}) + "\n")
    os.chmod(key, 0o644)
    run = subprocess.run(
        [sys.executable, "-I", str(pathlib.Path(__file__).resolve().parent / "fbx_request.py"),
         "https://127.0.0.1:1", str(key), "GET", "/v1/balance"],
        capture_output=True, text=True, check=False,
    )
    assert run.returncode != 0 and "others can read" in run.stderr, (run.returncode, run.stderr)
    assert SECRET.hex() not in run.stdout + run.stderr

print("PASS: fbx_request signs both published vectors and refuses a key file others can read")
