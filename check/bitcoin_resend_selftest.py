import atexit
import hashlib
import json
import queue
import re
import shlex
import subprocess
import sys
import tarfile
import tempfile
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "check"))
import bitcoin_conf_selftest as c
import staging_stack

STAGING, PILOT = ROOT / "deploy/staging", ROOT / "deploy/pilot/ansible"
NOWHERE = "bcrt1" + "q" * 53 + "3xueyj"
T0 = 1_800_000_000
PAST_EXPIRY = 15 * 86400
PAST_RESEND = 36 * 3600 + 1


class Node:
    def __init__(self, bin_dir, datadir, now, *args, conf=""):
        datadir.mkdir()
        (datadir / "bitcoin.conf").write_text(conf)
        self.said = queue.SimpleQueue()
        self.cli = [str(bin_dir / "bitcoin-cli"), f"-datadir={datadir}", "-chain=regtest", f"-rpcport={c.free_port()}", f"-rpccookiefile={datadir}/cookie"]
        self.process = subprocess.Popen(
            [str(bin_dir / "bitcoind"), *args, *self.cli[1:], f"-mocktime={now}", "-rpcbind=127.0.0.1", "-dnsseed=0", "-fixedseeds=0", "-fallbackfee=0.0001",
             "-peertimeout=999999999", "-whitelist=noban,forcerelay,in,out@127.0.0.1", "-debug=mempool", "-printtoconsole=1"],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        atexit.register(self.process.kill)
        threading.Thread(target=lambda: [self.said.put(line) for line in self.process.stdout], daemon=True).start()
        self("-rpcwait", "-rpcwaittimeout=120", "getblockchaininfo")

    def __call__(self, *args):
        r = subprocess.run([*self.cli, *args], capture_output=True, text=True, timeout=180)
        if r.returncode != 0:
            c.fail(f"bitcoin-cli {' '.join(args)[:200]}: {r.stderr.strip()}\n{''.join(self.said.get() for _ in range(self.said.qsize()))[-3000:]}")
        return r.stdout.strip()

    def read(self, *args):
        return json.loads(self(*args))

    def pool(self):
        return set(self.read("getrawmempool"))

    def resend_timer(self):
        self("mockscheduler", "60")
        self("syncwithvalidationinterfacequeue")

    def takes_from_its_peer(self, txids):
        left = set(txids)
        while left:
            line = self.said.get(timeout=60)
            left -= {t for t in left if f"accepted {t}" in line}


def payment(node, wallet, signer):
    made = node.read(f"-rpcwallet={wallet}", "walletcreatefundedpsbt", "[]", json.dumps([{NOWHERE: 1}]), "0", '{"fee_rate": 5}')
    signed = node.read(f"-rpcwallet={signer}", "walletprocesspsbt", made["psbt"])["hex"]
    return node.read("decoderawtransaction", signed)["txid"], signed


def expire(node, now):
    node("setmocktime", str(now))
    node.resend_timer()
    trigger, signed = payment(node, "hot", "hot")
    node("sendrawtransaction", signed)
    if node.pool() != {trigger}:
        c.fail(f"15 days on, the mempool holds {node.pool()}, not {trigger} alone")
    node("generatetoaddress", "1", NOWHERE)
    node("syncwithvalidationinterfacequeue")


def own_sends(node, problems):
    shell = f'. {STAGING}/lib.sh; cli() {{ {shlex.join(node.cli)} "$@"; }}; hand_over hot '
    for name, hand_over in (("deploy/staging/lib.sh", lambda txid: subprocess.run(["bash", "-euc", shell + txid], check=True)),
                            ("check/staging_stack.py", lambda txid: staging_stack.hand_over(node, "hot", txid))):
        txid = node("-rpcwallet=hot", "-named", "sendtoaddress", f"address={NOWHERE}", "amount=1")
        if txid in node.pool():
            problems.append("the wallet's own sendtoaddress reached the mempool")
        try:
            hand_over(txid)
            hand_over(txid)
        except (AttributeError, subprocess.CalledProcessError) as e:
            problems.append(f"{name} cannot hand over a wallet's payment: {e}")
        if txid not in node.pool():
            problems.append(f"{name} left a wallet's payment out of the mempool")


def life(bin_dir, work, resends, args, conf, problems):
    node = Node(bin_dir, work / "node", T0, *args, conf=conf)
    node("createwallet", "device")
    node("createwallet", "hot")
    node("-named", "createwallet", "wallet_name=cold", "disable_private_keys=true", "blank=true")
    keys = [{**{k: d[k] for k in ("desc", "active", "internal", "range")}, "timestamp": "now"}
            for d in node.read("-rpcwallet=device", "listdescriptors")["descriptors"]]
    node("-rpcwallet=cold", "importdescriptors", json.dumps(keys))
    for wallet, blocks in (("hot", "3"), ("cold", "1")):
        node("generatetoaddress", blocks, node(f"-rpcwallet={wallet}", "getnewaddress"))
    node("generatetoaddress", "100", NOWHERE)
    sent = {"cold": payment(node, "cold", "device"), "hot": payment(node, "hot", "hot")}
    node("unloadwallet", "device")

    def hand_over():
        for wallet, (txid, signed) in sent.items():
            node("sendrawtransaction", signed)
            known = node.read(f"-rpcwallet={wallet}", "gettransaction", txid)
            if txid not in node.pool() or (known["confirmations"], known["hex"]) != (0, signed):
                problems.append(f"after sendrawtransaction the mempool or gettransaction lacks the payment of {wallet}")

    def judge(when):
        back = [wallet for wallet, (txid, _) in sent.items() if txid in node.pool()]
        if back != (list(sent) if resends else []):
            problems.append(f"{when}, the node by itself sent the dropped payments of the wallets {back} again")

    hand_over()
    expire(node, T0 + PAST_EXPIRY)
    for wallet in sent:
        node("unloadwallet", wallet)
        node("loadwallet", wallet)
    judge("when its wallets were loaded")
    now = T0 + 2 * PAST_EXPIRY
    expire(node, now)
    port = c.free_port()
    peer = Node(bin_dir, work / "peer", now, "-disablewallet", "-maxtipage=999999999", "-listen=1", f"-bind=127.0.0.1:{port}")
    node("addnode", f"127.0.0.1:{port}", "onetry")
    if peer.read("waitforblock", node("getbestblockhash"), "60000")["height"] != node.read("getblockcount"):
        c.fail("the peer did not take the node's chain")
    for each in (node, peer):
        each("setmocktime", str(now + PAST_RESEND))
    node.resend_timer()
    judge("36 hours after the drop")
    if not resends:
        hand_over()
    peer.takes_from_its_peer({txid for txid, _ in sent.values()})
    if not resends:
        own_sends(node, problems)
        said = re.findall("(?:Config file|Command-line) arg: walletbroadcast=.*", (work / "node/regtest/debug.log").read_text())
        if said != [f'{"Config file" if conf else "Command-line"} arg: walletbroadcast="0"']:
            problems.append(f"the node's log names the setting as {said}")
    for each in (node, peer):
        each.process.kill()
        each.process.wait()


def guarded(unit, conf, work):
    before = re.search(r"^ExecStartPre=(.* )/srv/\S+/bitcoin\.conf$", unit.read_text(), re.M)
    exits = []
    for text in (conf, conf.replace("walletbroadcast=0", "walletbroadcast=1"), conf.replace("walletbroadcast=0\n", "")) if before else ():
        (work / "guarded.conf").write_text(text)
        exits.append(subprocess.run([*before[1].split(), str(work / "guarded.conf")]).returncode)
    return [] if exits == [0, 1, 1] else [f"{unit.name} does not refuse to start without walletbroadcast=0: {exits}"]


def main():
    pins = json.loads(c.PINS.read_text())
    folder = f"bitcoin-{pins['bitcoin_version']}"
    tarball = f"{folder}-{pins['bitcoin_platform']}.tar.gz"
    archive = c.fetch(f"{pins['bitcoin_release_url']}/{tarball}", tarball)
    if f"BITCOIN_SHA256={hashlib.sha256(archive.read_bytes()).hexdigest()}\n" not in (STAGING / "bitcoind/Dockerfile").read_text():
        c.fail(f"{tarball} has not the SHA-256 deploy/staging/bitcoind/Dockerfile pins")
    failed = False
    with tempfile.TemporaryDirectory(prefix="fbx-resend-selftest-", ignore_cleanup_errors=True) as tmp:
        tmp = Path(tmp)
        with tarfile.open(archive) as t:
            t.extractall(tmp, filter="data")
        conf = c.render(tmp).read_text()
        cases = [("control, deploy/pilot's configuration with walletbroadcast=1", ["-walletbroadcast=1"], conf, None),
                 ("deploy/pilot/ansible/bitcoin.conf.j2", [], conf, PILOT / "bitcoind.service")]
        for path in sorted(STAGING.glob("compose.staging*.yaml")):
            if args := re.findall(r"^      - (-(?!regtest$)\S+)$", path.read_text(), re.M):
                cases.append((f"deploy/staging/{path.name}", args, "", None))
        for n, (name, args, text, unit) in enumerate(cases):
            problems = []
            (tmp / str(n)).mkdir()
            life(tmp / folder / "bin", tmp / str(n), n == 0, args, text, problems)
            problems += guarded(unit, text, tmp) if unit else []
            failed = failed or bool(problems)
            print(f"FAIL {name}: {'; '.join(problems)}" if problems else
                  f"PASS {name}: the node by itself sends a dropped payment {'again' if n == 0 else 'never again'}, hot or watch-only", flush=True)
    for path in ("deploy/staging/house.sh", "deploy/staging/wipe.sh", "check/staging_page.py", "check/staging_testnet4_journey.py"):
        if not re.search(r"-named.*(sendtoaddress|sendall)(.*\n){1,6}?.*hand_over", (ROOT / path).read_text()):
            failed = True
            print(f"FAIL {path} sends from a wallet and hands nothing over")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
