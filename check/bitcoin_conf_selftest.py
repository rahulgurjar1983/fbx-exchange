import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PILOT = ROOT / "deploy" / "pilot"
ANSIBLE = PILOT / "ansible"
PINS = ANSIBLE / "pins.json"
CACHE = Path(os.environ.get("FBX_CI_TOOLS", Path.home() / ".cache" / "fbx-ci")) / "downloads"
EXPECTED = {
    "chain": ["main"],
    "server": ["1"],
    "prune": ["150000"],
    "blockfilterindex": ["1"],
    "listen": ["0"],
    "disablewallet": ["0"],
    "walletbroadcast": ["0"],
    "rpcbind": ["127.0.0.1"],
    "rpcallowip": ["127.0.0.1"],
}


def fail(message):
    sys.exit(f"FAIL: {message}")


def fetch(url, name):
    CACHE.mkdir(parents=True, exist_ok=True)
    out = CACHE / name
    if not out.is_file():
        part = out.with_suffix(out.suffix + ".part")
        for attempt in range(5):
            try:
                with urllib.request.urlopen(url, timeout=120) as r, open(part, "wb") as f:
                    shutil.copyfileobj(r, f)
                break
            except OSError as e:
                if attempt == 4:
                    fail(f"could not download {url}: {e}")
                time.sleep(10)
        os.replace(part, out)
    return out


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def listeners(port):
    found = []
    for table, width in (("/proc/net/tcp", 8), ("/proc/net/tcp6", 32)):
        for line in Path(table).read_text().splitlines()[1:]:
            fields = line.split()
            address, hexport = fields[1].split(":")
            if fields[3] == "0A" and int(hexport, 16) == port:
                if width == 8:
                    found.append(socket.inet_ntop(socket.AF_INET, bytes.fromhex(address)[::-1]))
                else:
                    raw = bytes.fromhex(address)
                    found.append(socket.inet_ntop(socket.AF_INET6, b"".join(raw[i:i + 4][::-1] for i in range(0, 16, 4))))
    return found


def render(work):
    ansible = shutil.which("ansible")
    if ansible is None:
        fail("ansible is required")
    out = work / "bitcoin.conf"
    r = subprocess.run(
        [ansible, "localhost", "-i", "localhost,", "-c", "local", "-m", "ansible.builtin.template",
         "-a", f"src={ANSIBLE / 'bitcoin.conf.j2'} dest={out} mode=0640",
         "-e", f"@{PINS}", "-e", f"ansible_python_interpreter={sys.executable}"],
        capture_output=True, text=True, env={**os.environ, "ANSIBLE_LOCALHOST_WARNING": "False", "ANSIBLE_INVENTORY_UNPARSED_WARNING": "False"})
    if r.returncode != 0 or not out.is_file():
        fail(f"ansible could not render bitcoin.conf.j2:\n{r.stdout}{r.stderr}")
    return out


def settings(conf):
    found = {}
    for line in conf.read_text().splitlines():
        line = line.split("#", 1)[0].strip()
        if not line:
            continue
        if line.startswith("["):
            fail(f"the rendered bitcoin.conf has a network section {line}; every setting must apply to main")
        key, sep, value = line.partition("=")
        if not sep:
            fail(f"the rendered bitcoin.conf has a line that is not key=value: {line!r}")
        found.setdefault(key.strip(), []).append(value.strip())
    return found


def cli(exe, datadir, port, *args, check=True):
    r = subprocess.run([str(exe), f"-datadir={datadir}", f"-rpcport={port}", *args], capture_output=True, text=True, timeout=180)
    if check and r.returncode != 0:
        fail(f"bitcoin-cli {' '.join(args)}: {r.stderr.strip()}")
    return r.stdout


def main():
    pins = json.loads(PINS.read_text())
    playbook = (ANSIBLE / "node.yml").read_text()
    if not re.search(r"vars_files:\s*\n\s*- pins\.json", playbook) or not re.search(r"src: bitcoin\.conf\.j2\s*\n\s*dest: \"\{\{ node_mount \}\}/bitcoin\.conf\"", playbook):
        fail("deploy/pilot/ansible/node.yml does not write bitcoin.conf.j2 to the datadir with pins.json's values")
    for path in [*ANSIBLE.iterdir(), PILOT / "bitcoin_install.py", PILOT / "node_measure.py"]:
        text = path.read_text()
        for word in re.findall(r"createwallet|loadwallet|restorewallet|-wallet=|^\s*wallet\s*=", text, re.MULTILINE):
            fail(f"{path.relative_to(ROOT)} has {word.strip()!r}: the playbook must create or load no wallet (spec 1p section 6 makes it)")

    work = Path(tempfile.mkdtemp(prefix="fbx-conf-selftest-"))
    node = None
    try:
        conf = render(work)
        got = settings(conf)
        if "dbcache" not in got or not got["dbcache"][0].isdigit():
            fail(f"the rendered bitcoin.conf sets no numeric dbcache: {got.get('dbcache')}")
        got.pop("dbcache")
        if got != EXPECTED:
            fail(f"the rendered bitcoin.conf is {got}, not {EXPECTED}")
        print("PASS: the rendered bitcoin.conf has chain=main, prune=150000, blockfilterindex=1, no txindex, rpcbind=127.0.0.1 alone, listen=0 and no wallet, and the playbook creates no wallet")

        tarball = f"bitcoin-{pins['bitcoin_version']}-{pins['bitcoin_platform']}.tar.gz"
        release = work / "release"
        release.mkdir()
        os.symlink(fetch(f"{pins['bitcoin_release_url']}/{tarball}", tarball), release / tarball)
        for name in ("SHA256SUMS", "SHA256SUMS.asc"):
            os.symlink(fetch(f"{pins['bitcoin_release_url']}/{name}", f"bitcoin-{pins['bitcoin_version']}-{name}"), release / name)
        verify_py = fetch(pins["verify_py_url"], f"verify-binaries-{pins['verify_py_commit']}.py")
        prefix = work / "prefix"
        r = subprocess.run([sys.executable, "-I", str(PILOT / "bitcoin_install.py"), "--release-dir", str(release), "--version", pins["bitcoin_version"],
                            "--verify-py", str(verify_py), "--verify-py-sha256", pins["verify_py_sha256"], "--builders", str(PILOT / "bitcoin-builders"),
                            "--prefix", str(prefix)], capture_output=True, text=True)
        if r.returncode != 0:
            fail(f"the installer refused the real release:\n{r.stdout}{r.stderr}")
        bitcoind, bitcoin_cli = prefix / "bin" / "bitcoind", prefix / "bin" / "bitcoin-cli"

        datadir = work / "datadir"
        datadir.mkdir(mode=0o700)
        shutil.copyfile(conf, datadir / "bitcoin.conf")
        rpc, p2p = free_port(), free_port()
        log = open(work / "bitcoind.out", "w")
        node = subprocess.Popen([str(bitcoind), f"-datadir={datadir}", f"-conf={datadir / 'bitcoin.conf'}", f"-rpcport={rpc}", f"-port={p2p}",
                                 "-connect=0", "-dnsseed=0", "-fixedseeds=0", "-printtoconsole=0"], stdout=log, stderr=subprocess.STDOUT)
        cli(bitcoin_cli, datadir, rpc, "-rpcwait", "-rpcwaittimeout=120", "getblockchaininfo")
        info = json.loads(cli(bitcoin_cli, datadir, rpc, "getblockchaininfo"))
        if info.get("chain") != "main" or info.get("pruned") is not True or not isinstance(info.get("pruneheight"), int):
            fail(f"a real {pins['bitcoin_version']} node on the rendered conf is not a pruned mainnet node: {info}")
        for _ in range(60):
            indexes = json.loads(cli(bitcoin_cli, datadir, rpc, "getindexinfo"))
            if indexes.get("basic block filter index", {}).get("synced"):
                break
            time.sleep(1)
        if set(indexes) != {"basic block filter index"} or not indexes["basic block filter index"].get("synced"):
            fail(f"the node's indexes are {indexes}, not the synced basic block filter index alone")
        wallets = json.loads(cli(bitcoin_cli, datadir, rpc, "listwallets"))
        walletdir = json.loads(cli(bitcoin_cli, datadir, rpc, "listwalletdir"))
        if wallets != [] or walletdir.get("wallets") != []:
            fail(f"the node made or loaded a wallet: listwallets {wallets}, listwalletdir {walletdir}")
        rpc_listen = listeners(rpc)
        if rpc_listen != ["127.0.0.1"]:
            fail(f"the node's RPC listens on {rpc_listen}, not 127.0.0.1 alone")
        if listeners(p2p) or listeners(8333):
            fail(f"the node listens for peers: {listeners(p2p) + listeners(8333)}")
        print(f"PASS: a real Bitcoin Core {pins['bitcoin_version']} on the rendered conf is a pruned mainnet node with the filter index and no txindex, RPC on 127.0.0.1 alone, no peer listener and no wallet")

        out = work / "measure.jsonl"
        for _ in range(2):
            m = subprocess.run([sys.executable, "-I", str(PILOT / "node_measure.py"), "--datadir", str(datadir), "--out", str(out),
                                "--cli", str(bitcoin_cli), f"--cli-arg=-rpcport={rpc}"], capture_output=True, text=True)
            if m.returncode != 0:
                fail(f"node_measure.py failed against the real node:\n{m.stdout}{m.stderr}")
        lines = [json.loads(line) for line in out.read_text().splitlines()]
        if len(lines) != 2:
            fail(f"two measurements wrote {len(lines)} lines")
        for line in lines:
            if not re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ", line.get("time", "")):
                fail(f"a measurement has no UTC time: {line}")
            for field in ("chain", "blocks", "headers", "verificationprogress", "initialblockdownload", "pruned", "pruneheight", "size_on_disk"):
                if line.get(field) != info.get(field) and field not in ("verificationprogress", "size_on_disk"):
                    fail(f"the measurement's {field} is {line.get(field)}, the node's {info.get(field)}")
            sizes = line.get("du_bytes", {})
            if set(sizes) != {"blocks", "chainstate", "indexes"} or not all(isinstance(v, int) and v > 0 for v in sizes.values()):
                fail(f"the measurement's du_bytes are {sizes}")
            if not isinstance(line.get("pruneheight"), int) or line.get("pruned") is not True:
                fail(f"the measurement does not carry pruneheight, which the prune alarm reads: {line}")
        print("PASS: node_measure.py appends one JSON line per run from the real node: getblockchaininfo with pruneheight, and du -sb of blocks, chainstate and indexes")
        cli(bitcoin_cli, datadir, rpc, "stop")
        node.wait(timeout=120)
        node = None
    finally:
        if node is not None:
            node.kill()
            node.wait()
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
