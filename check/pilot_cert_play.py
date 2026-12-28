import hashlib
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PILOT = ROOT / "deploy" / "pilot"
PLAY = "/repo/deploy/pilot-cert/ansible/node.yml"
CACHE = Path(os.environ.get("FBX_CI_TOOLS", Path.home() / ".cache" / "fbx-ci")) / "downloads"
APT_PINS = ROOT / "check" / "pilot_cert_apt_pins.json"
APT_TOOL = ROOT / "check" / "pilot_cert_apt.py"
INSTANCE = "i-0123456789abcdef0"
OTHER_INSTANCE = "i-0fedcba9876543210"
MAINNET_INSTANCE = "i-011bee10bcf21df2a"
FAKE_IMDS = r"""
import http.server

TOKEN = "fbx-test-imds-token"


class Imds(http.server.BaseHTTPRequestHandler):
    def answer(self, code, body=b""):
        self.send_response(code)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_PUT(self):
        if self.path == "/latest/api/token" and self.headers.get("X-aws-ec2-metadata-token-ttl-seconds"):
            return self.answer(200, TOKEN.encode())
        self.answer(400)

    def do_GET(self):
        if self.headers.get("X-aws-ec2-metadata-token") != TOKEN:
            return self.answer(401)
        if self.path == "/latest/meta-data/instance-id":
            return self.answer(200, open("/etc/fbx-test/imds-id").read().strip().encode())
        self.answer(404)

    def log_message(self, *args):
        pass


http.server.HTTPServer(("169.254.169.254", 80), Imds).serve_forever()
"""
MOUNT = "/srv/bitcoin-testnet4"
RUN_DIR = "/run/bitcoin-testnet4"
COOKIE = f"{RUN_DIR}/rpc.cookie"
USER = "bitcoin-testnet4"
LABEL = "fbx-cert-data"
DISK_NODES = re.compile(r"^(sd|hd|vd|xvd|nvme|mmcblk|md|dm-|nbd|zram|sr)")
BOUND_S = 120
TEST_HOST_CPU_SHARES = 205
AWS_CLI = "/usr/local/lib/fbx/aws-cli"
OTHER_ZIP = "/var/lib/fbx-test/awscli-exe-linux-x86_64-other.zip"
RESOLVED_DIR = "/etc/systemd/resolved.conf.d"
RESOLVED_DROP_IN = f"{RESOLVED_DIR}/10-fbx.conf"
RESOLVED_WANT = "[Resolve]\nLLMNR=no\nMulticastDNS=no\n"
IMAGE_RESOLVED = "[Resolve]\nLLMNR=yes\nMulticastDNS=yes\n"
results = []


def fail(message):
    sys.exit(f"FAIL: {message}")


def check(number, name, problems):
    results.append((number, name, problems))


def docker(*args, check=True, timeout=600, stdin=None):
    r = subprocess.run(["docker", *args], capture_output=True, text=True, timeout=timeout, check=False, input=stdin)
    if check and r.returncode != 0:
        fail(f"docker {args[0]} exited {r.returncode}: {r.stderr.strip()[-800:]}")
    return r


def fetch(url, name):
    CACHE.mkdir(parents=True, exist_ok=True)
    out = CACHE / name
    if not out.is_file():
        fd, part = tempfile.mkstemp(dir=CACHE, prefix=f"{name}.", suffix=".part")
        os.close(fd)
        try:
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
        finally:
            Path(part).unlink(missing_ok=True)
    return out


def stage_packages():
    r = subprocess.run([sys.executable, "-I", str(APT_TOOL), "stage", "--pins", str(APT_PINS)], capture_output=True, text=True, check=False)
    if r.returncode != 0:
        sys.exit(r.stderr.strip() or f"FAIL: {APT_TOOL.name} exited {r.returncode}")
    return r.stdout.strip()


def failure_summary(out):
    failed = re.search(r"^fatal: \[[^]]*\]: FAILED! => .*$", out, re.M)
    if not failed:
        return ""
    tasks = re.findall(r"^TASK \[[^]]*\]", out[:failed.start()], re.M)
    return f"{tasks[-1] if tasks else 'before any task'} failed: {failed.group(0)[:600]}"


def volume(n):
    return f"vol-{n:017x}"


def serial(volume_id):
    return volume_id.replace("-", "")


class Host:
    def __init__(self, run, image, extra=()):
        self.name = f"{run}-node"
        self.loops = []
        docker("run", "-d", "--name", self.name, "--cpu-shares", str(TEST_HOST_CPU_SHARES), "--label", f"fbx.test-host.root={ROOT}", "--privileged", "--cgroupns=private", "--tmpfs", "/run", "--tmpfs", "/run/lock",
               "-v", f"{ROOT}:/repo:ro", *extra, image)
        up = self.sh(f"for i in $(seq 1 {BOUND_S}); do s=$(systemctl is-system-running 2>/dev/null || true); "
                     "case $s in running|degraded) echo $s; exit 0 ;; esac; sleep 1; done; systemctl list-jobs; exit 1", check=False, timeout=BOUND_S + 30)
        if up.returncode != 0:
            fail(f"systemd did not come up in the Ubuntu 24.04 test host: {(up.stdout + up.stderr)[-800:]}")
        nodes = [n for n in self.sh("ls /dev").stdout.split() if DISK_NODES.match(n)]
        if nodes:
            fail(f"the test host still sees the build machine's disks {nodes}; the fence did not hold, nothing was run")

    def sh(self, script, check=True, timeout=600, stdin=None):
        r = docker("exec", "-i", self.name, "bash", "-euo", "pipefail", "-c", script, check=False, timeout=timeout, stdin=stdin)
        if check and r.returncode != 0:
            fail(f"{self.name}: {script[:100]!r} exited {r.returncode}: {(r.stdout + r.stderr)[-800:]}")
        return r

    def seed(self):
        pins = json.loads((PILOT / "ansible" / "pins.json").read_text())
        release = f"/var/cache/fbx/bitcoin-{pins['bitcoin_version']}"
        self.sh(f"install -d -m 0755 /var/cache/fbx {release} /opt/fbx /etc/fbx-test /var/lib/fbx-test")
        tarball = f"bitcoin-{pins['bitcoin_version']}-{pins['bitcoin_platform']}.tar.gz"
        files = {tarball: fetch(f"{pins['bitcoin_release_url']}/{tarball}", tarball)}
        for name in ("SHA256SUMS", "SHA256SUMS.asc"):
            files[name] = fetch(f"{pins['bitcoin_release_url']}/{name}", f"bitcoin-{pins['bitcoin_version']}-{name}")
        for name, path in files.items():
            docker("cp", "-L", str(path), f"{self.name}:{release}/{name}")
        verify = fetch(pins["verify_py_url"], f"verify-binaries-{pins['verify_py_commit']}.py")
        if hashlib.sha256(verify.read_bytes()).hexdigest() != pins["verify_py_sha256"]:
            fail(f"{verify} does not have the pinned SHA-256")
        docker("cp", "-L", str(verify), f"{self.name}:/opt/fbx/verify.py")
        cert = json.loads((ROOT / "deploy" / "pilot-cert" / "ansible" / "cert.json").read_text())
        aws_zip = cert["aws_cli_url"].rsplit("/", 1)[1]
        docker("cp", "-L", str(fetch(cert["aws_cli_url"], aws_zip)), f"{self.name}:/var/cache/fbx/{aws_zip}")
        fake_aws = (
            "#!/bin/sh\n"
            "echo \"aws $*\" >> /var/lib/fbx-test/aws.calls\n"
            "case \"$*\" in\n"
            "  'ec2 describe-volumes '*) cat /etc/fbx-test/attached ;;\n"
            "  *) echo \"the test's aws does not answer $*\" >&2; exit 2 ;;\n"
            "esac\n"
        )
        self.sh("cat > /usr/local/bin/aws; chmod 755 /usr/local/bin/aws", stdin=fake_aws)
        self.sh("cat > /usr/local/sbin/fake-imds", stdin=FAKE_IMDS)
        self.sh(f"ip addr add 169.254.169.254/32 dev lo && echo {INSTANCE} > /etc/fbx-test/imds-id")
        docker("exec", "-d", self.name, "python3", "-I", "/usr/local/sbin/fake-imds")
        probe = "import urllib.request as u; u.urlopen(u.Request('http://169.254.169.254/latest/api/token', method='PUT', headers={'X-aws-ec2-metadata-token-ttl-seconds': '60'}), timeout=2)"
        up = self.sh(f"for i in $(seq 1 {BOUND_S}); do python3 -I -c \"{probe}\" 2>/dev/null && exit 0; sleep 1; done; exit 1",
                     check=False, timeout=BOUND_S + 30)
        if up.returncode != 0:
            fail("the test's instance metadata answer did not start")
        self.sh("echo '127.0.0.1 snapshot.ubuntu.com' >> /etc/hosts")
        self.apt_repo(stage_packages())
        self.sh("printf '[cert_custody]\\nlocalhost ansible_connection=local ansible_python_interpreter=/usr/bin/python3\\n' > /etc/fbx-test/inventory")
        self.sh(f"install -d -m 0755 {RESOLVED_DIR} && cat > {RESOLVED_DIR}/00-image.conf && systemctl restart systemd-resolved", stdin=IMAGE_RESOLVED)

    def apt_repo(self, repo):
        self.sh("install -d -m 0755 /var/lib/fbx-test/apt-repo && rm -f /etc/apt/sources.list.d/ubuntu.sources && rm -rf /var/lib/apt/lists")
        docker("cp", "-L", f"{repo}/.", f"{self.name}:/var/lib/fbx-test/apt-repo")
        self.sh("printf 'deb [trusted=yes] file:/var/lib/fbx-test/apt-repo ./\\n' > /etc/apt/sources.list.d/fbx-test.list")

    def invocations(self, *units):
        r = self.sh(" && ".join(f"systemctl show -p InvocationID --value {u}" for u in units), check=False)
        return dict(zip(units, r.stdout.split())) if r.returncode == 0 and len(r.stdout.split()) == len(units) else {}

    def resolver_listeners(self):
        return self.sh("ss -Htuln '( sport = :5355 or sport = :5353 )'").stdout.strip()

    def disk(self, label, links, fs_label=None, serial_short=None, size="96M"):
        label = re.sub(r"[^a-z0-9]+", "-", label)
        self.sh(f"truncate -s {size} /var/lib/fbx-test/{label}.img")
        loop = self.sh(f"n=$(losetup -f) && {{ [ -e \"$n\" ] || mknod -m 0660 \"$n\" b 7 \"${{n#/dev/loop}}\"; }} && losetup --show \"$n\" /var/lib/fbx-test/{label}.img").stdout.strip()
        if not re.fullmatch(r"/dev/loop\d+", loop):
            fail(f"losetup gave {loop!r}")
        self.loops.append(loop)
        if fs_label:
            self.sh(f"mkfs.ext4 -q -L {fs_label} {loop}")
        base = loop.rsplit("/", 1)[1]
        rule = "".join(f'KERNEL=="{base}", SYMLINK+="{link}"\n' for link in links)
        if serial_short:
            rule += f'KERNEL=="{base}", ENV{{ID_SERIAL_SHORT}}="{serial_short}"\n'
        self.sh(f"cat > /etc/udev/rules.d/90-fbx-test-{label}.rules", stdin=rule)
        self.sh(f"udevadm control --reload && udevadm trigger --action=add --settle /sys/class/block/{base}")
        for link in links:
            got = self.sh(f"readlink -f /dev/{link}", check=False).stdout.strip()
            if got != loop:
                fail(f"udev did not make /dev/{link} for {loop}: {got!r}")
        return loop

    def fingerprint(self, loop):
        r = self.sh(f"head -c 8M {loop} | sha256sum; blkid -p -o export {loop} || true")
        return r.stdout

    def play(self, volume_id, attached, connect="0", imds=INSTANCE, tags=None, extra=None):
        self.sh("cat > /etc/fbx-test/attached", stdin=json.dumps(attached))
        self.sh("cat > /etc/fbx-test/imds-id", stdin=imds + "\n")
        extra = {"data_volume_id": volume_id, "cert_instance_id": INSTANCE, **(extra or {})}
        if connect is not None:
            extra["bitcoin_connect"] = connect
        limit = ["--tags", tags] if tags else ["--skip-tags", "timesync,cloudwatch"]
        r = docker("exec", self.name, "ansible-playbook", "-i", "/etc/fbx-test/inventory", PLAY, "-e", json.dumps(extra),
                   *limit, check=False, timeout=1800)
        return r.returncode, r.stdout + r.stderr

    def detach(self):
        docker("exec", self.name, "systemctl", "stop", "bitcoind-testnet4.service", "srv-bitcoin\\x2dtestnet4.mount", check=False, timeout=300)
        for loop in reversed(self.loops):
            docker("exec", self.name, "losetup", "-d", loop, check=False)


def recap_changed(out):
    m = re.search(r"^localhost\s+:\s+ok=\d+\s+changed=(\d+)\s+unreachable=0\s+failed=0", out, re.M)
    return int(m.group(1)) if m else None


def refused_before_mkfs(host, label, volume_id, links, said, fs_label=None, attached=None, decoy=None, serial_short=None):
    loops = [host.disk(label + f"-{i}", group, fs_label, serial_short or serial(volume_id)) for i, group in enumerate(links)] if links else []
    before = {loop: host.fingerprint(loop) for loop in loops + ([decoy] if decoy else [])}
    rc, out = host.play(volume_id, attached if attached is not None else [INSTANCE])
    problems = []
    if rc == 0:
        problems.append(f"{label}: the play exited 0")
    if said not in out:
        problems.append(f"{label}: the play did not say {said!r}: {failure_summary(out) or out[-700:]}")
    if "TASK [A blank data volume gets ext4" in out or re.search(r"formatted /dev/", out):
        problems.append(f"{label}: the play reached mkfs")
    for loop, print_ in before.items():
        if host.fingerprint(loop) != print_:
            problems.append(f"{label}: {loop} changed")
    if host.sh(f"findmnt -n {MOUNT}", check=False).returncode == 0:
        problems.append(f"{label}: {MOUNT} is mounted")
    return problems


def volume_cases(host):
    decoy = host.disk("decoy", ["sdf", "xvdf"])
    problems = []
    v = volume(1)
    problems += refused_before_mkfs(host, "a disk with a file system", v, [[f"disk/by-id/nvme-Amazon_Elastic_Block_Store_{serial(v)}"]],
                                    "holds", fs_label="other", decoy=decoy)
    v = volume(2)
    problems += refused_before_mkfs(host, "a missing link", v, [], f"nvme-Amazon_Elastic_Block_Store_{serial(v)} is missing", decoy=decoy)
    v = volume(3)
    problems += refused_before_mkfs(host, "two links", v, [[f"disk/by-id/nvme-Amazon_Elastic_Block_Store_{serial(v)}"], [f"disk/by-id/nvme-Amazon_Elastic_Block_Store_{serial(v)}_1"]],
                                    "name 2 devices", decoy=decoy)
    v = volume(4)
    problems += refused_before_mkfs(host, "attached to another instance", v, [[f"disk/by-id/nvme-Amazon_Elastic_Block_Store_{serial(v)}"]],
                                    "TASK [AWS says the data volume is attached to this instance]", attached=[OTHER_INSTANCE], decoy=decoy)
    v = volume(6)
    problems += refused_before_mkfs(host, "a link to a device with another serial", v, [[f"disk/by-id/nvme-Amazon_Elastic_Block_Store_{serial(v)}"]],
                                    f"whose serial is 'vol0dddddddddddddddd', not {serial(v)}", serial_short="vol0dddddddddddddddd", decoy=decoy)
    v = volume(5)
    right = host.disk("right", [f"disk/by-id/nvme-Amazon_Elastic_Block_Store_{serial(v)}", f"disk/by-id/nvme-Amazon_Elastic_Block_Store_{serial(v)}_1"], serial_short=serial(v))
    decoy_before = host.fingerprint(decoy)
    rc, out = host.play(v, [INSTANCE])
    if rc != 0:
        problems.append(f"the right case: the play exited {rc}: {out[-1500:]}")
    else:
        probe = host.sh(f"blkid -p -o export {right}", check=False).stdout
        if "TYPE=ext4" not in probe or f"LABEL={LABEL}" not in probe:
            problems.append(f"the right case: the volume holds {probe!r}, not ext4 {LABEL}")
        mount = host.sh(f"findmnt -n -o SOURCE,OPTIONS {MOUNT}", check=False).stdout.split()
        if len(mount) != 2 or mount[0] != right or not {"noatime", "nodev", "nosuid", "noexec"} <= set(mount[1].split(",")):
            problems.append(f"the right case: {MOUNT} is {mount}, not {right} with noatime,nodev,nosuid,noexec")
        if host.fingerprint(decoy) != decoy_before:
            problems.append("the right case: the decoy /dev/sdf, a blank disk no link names, changed")
    check("N.3", "the_play_formats_only_the_volume_named_by_id", problems)
    return rc == 0, out


def packages_without_upstream(host, ok):
    problems = []
    if not ok:
        problems.append("the right volume case failed, so no package step ran")
    else:
        answers = {line.split()[0] for line in host.sh("getent ahosts snapshot.ubuntu.com", check=False).stdout.splitlines() if line.split()}
        if not answers or not answers <= {"127.0.0.1", "::1"}:
            problems.append("snapshot.ubuntu.com is reachable from the test host, so the package step was not tested without it")
        for pin in json.loads(APT_PINS.read_text())["packages"]:
            got = host.sh(f"dpkg-query -W -f '${{Version}}' {pin['name']}", check=False)
            if got.returncode != 0 or got.stdout.strip() != pin["version"]:
                problems.append(f"the play installed {pin['name']} {got.stdout.strip() or 'not at all'}, not the pinned {pin['version']}")
    check("N.9", "the_package_step_needs_no_live_upstream", problems)


def metadata_refusal(host):
    problems = []
    chrony = host.sh("sha256sum /etc/chrony/chrony.conf").stdout
    for label, answer, tags in (("another instance", OTHER_INSTANCE, None), ("the mainnet instance", MAINNET_INSTANCE, None), ("an empty answer", "", None),
                                ("another instance, a run limited to the timesync tag", OTHER_INSTANCE, "timesync")):
        rc, out = host.play(volume(5), [INSTANCE], imds=answer, tags=tags)
        if rc == 0:
            problems.append(f"{label}: the play exited 0")
        past = re.findall(r"^TASK \[(?!Gathering Facts\]|This host|The instance id the metadata gives\])[^]]*\]", out, re.M)
        if past:
            problems.append(f"{label}: the play went past the metadata check to {past}")
        if answer and f"names {answer}" not in out:
            problems.append(f"{label}: the play did not name {answer}: {out[-600:]}")
    for path in ("/etc/ssh/sshd_config.d/10-fbx.conf", f"/etc/systemd/system/bitcoind-testnet4.service"):
        if host.sh(f"test -e {path}", check=False).returncode == 0:
            problems.append(f"a refused play wrote {path}")
    if host.sh(f"id {USER}", check=False).returncode == 0:
        problems.append(f"a refused play made the user {USER}")
    if host.sh("sha256sum /etc/chrony/chrony.conf").stdout != chrony:
        problems.append("a refused play wrote /etc/chrony/chrony.conf")
    check("N.6", "the_play_refuses_a_host_whose_metadata_names_another_instance", problems)


BLKID_SHIM = """#!/bin/sh
set -eu
if [ -f /etc/fbx-test/replace ]; then
  read -r node major minor < /etc/fbx-test/replace
  rm -f /etc/fbx-test/replace "$node"
  mknod -m 0660 "$node" b "$major" "$minor"
  echo "replaced $node with $major:$minor" >> /var/lib/fbx-test/replace.log
fi
exec /usr/sbin/blkid "$@"
"""


def replaced_node(host):
    problems = []
    v = volume(7)
    right = host.disk("replaced-right", [f"disk/by-id/nvme-Amazon_Elastic_Block_Store_{serial(v)}"], serial_short=serial(v))
    other = host.disk("replaced-other", [])
    right_img, other_img = "/var/lib/fbx-test/replaced-right.img", "/var/lib/fbx-test/replaced-other.img"
    right_number = host.sh(f"stat -c '%Hr %Lr' {right}").stdout.strip()
    other_number = host.sh(f"stat -c '%Hr %Lr' {other}").stdout.strip()
    other_before = host.sh(f"sha256sum {other_img}").stdout.split()[0]
    host.sh("test -x /usr/sbin/blkid && cat > /usr/local/sbin/blkid && chmod 755 /usr/local/sbin/blkid && : > /var/lib/fbx-test/replace.log", stdin=BLKID_SHIM)
    host.sh(f"echo '{right} {other_number}' > /etc/fbx-test/replace")
    try:
        rc, out = host.play(v, [INSTANCE])
    finally:
        host.sh(f"rm -f /usr/local/sbin/blkid /etc/fbx-test/replace {right} && mknod -m 0660 {right} b {right_number}")
    if host.sh("cat /var/lib/fbx-test/replace.log").stdout.strip() != f"replaced {right} with {other_number.replace(' ', ':')}":
        problems.append(f"the device node {right} was not replaced at the format task's first blkid, so nothing was tested: {out[-800:]}")
    if host.sh(f"sha256sum {other_img}").stdout.split()[0] != other_before:
        problems.append(f"{other}, whose device number the node {right} took after the serial check, was written: the play formatted a node it had not checked")
    probe = host.sh(f"blkid -p -o export {right_img}", check=False).stdout
    if "TYPE=ext4" not in probe or f"LABEL={LABEL}" not in probe:
        problems.append(f"the device whose serial the play checked holds {probe!r}, not ext4 {LABEL}: {out[-800:]}")
    check("N.3", "the_play_formats_the_device_it_checked_not_a_node_replaced_after_the_check", problems)


def cli(host, *args, check=True):
    return host.sh(f"runuser -u {USER} -- /usr/local/bin/bitcoin-cli -datadir={MOUNT} {' '.join(args)}", check=check, timeout=300)


def node_listens(host):
    problems = []
    cli(host, "-rpcwait", "-rpcwaittimeout=120", "getblockchaininfo", check=False)
    info = cli(host, "getblockchaininfo", check=False)
    if info.returncode != 0:
        check("N.1", "node_listens_only_on_loopback_48332", [f"the node does not answer RPC: {(info.stdout + info.stderr)[-500:]}"])
        return
    got = json.loads(info.stdout)
    if got.get("chain") != "testnet4" or got.get("pruned") is not True:
        problems.append(f"the node is not a pruned testnet4 node: {got}")
    if host.sh("systemctl is-active bitcoind-testnet4", check=False).stdout.strip() != "active":
        problems.append("bitcoind-testnet4.service is not active")
    pid = host.sh("systemctl show -p MainPID --value bitcoind-testnet4").stdout.strip()
    listen = host.sh("ss -Htlnp").stdout.splitlines()
    mine = sorted(line.split()[3] for line in listen if f"pid={pid}," in line)
    if mine != ["127.0.0.1:48332"]:
        problems.append(f"bitcoind listens on {mine}, not 127.0.0.1:48332 alone")
    if any(":48333" in line.split()[3] for line in listen):
        problems.append("something listens for testnet4 peers on 48333")
    host.sh("systemctl start fbx-node-measure-testnet4.service", check=False)
    line = host.sh("tail -n 1 /var/log/fbx-node-testnet4/measure.jsonl", check=False).stdout.strip()
    try:
        measured = json.loads(line)
    except json.JSONDecodeError:
        measured = {}
    if measured.get("chain") != "testnet4" or set(measured.get("du_bytes", {})) != {"blocks", "chainstate", "indexes"}:
        problems.append(f"the hourly measurement did not read the testnet4 node and its chain directories: {line!r}")
    if host.sh("systemctl is-enabled fbx-node-measure-testnet4.timer bitcoind-testnet4.service", check=False).stdout.split() != ["enabled", "enabled"]:
        problems.append("the node or its measurement timer is not enabled at boot")
    check("N.1", "node_listens_only_on_loopback_48332", problems)


def cookie_only(host):
    problems = []
    stat = host.sh(f"stat -c '%a %U %G' {COOKIE} {RUN_DIR} {MOUNT}", check=False).stdout.splitlines()
    want = [f"640 {USER} {USER}", f"750 {USER} {USER}", f"750 {USER} {USER}"]
    if stat != want:
        problems.append(f"the cookie, its directory and the datadir are {stat}, not {want}")
    host.sh(f"id fbx-probe >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin -G {USER} fbx-probe")
    readable = host.sh(f"runuser -u fbx-probe -- find {MOUNT} {RUN_DIR} -type f -readable 2>/dev/null || true").stdout.split()
    if readable != [COOKIE]:
        problems.append(f"a member of the {USER} group reads {readable}, not the cookie alone")
    readable = host.sh(f"runuser -u nobody -- find {MOUNT} {RUN_DIR} -readable 2>/dev/null || true").stdout.split()
    if readable:
        problems.append(f"another user reads {readable}")
    conf = host.sh(f"stat -c '%a %U' {MOUNT}/bitcoin.conf", check=False).stdout.strip()
    if conf != f"400 {USER}":
        problems.append(f"bitcoin.conf is {conf!r}, not 400 {USER}")
    check("N.2", "cookie_is_group_readable_and_nothing_else_is", problems)


def failed_task(out):
    task = None
    for line in out.splitlines():
        m = re.match(r"^TASK \[(.*)\]", line)
        if m:
            task = m.group(1)
        elif line.startswith("fatal:"):
            return task
    return None


def aws_cli(host, first_ok):
    problems = []
    if not first_ok:
        check("N.7", "the_node_play_installs_the_pinned_aws_cli", ["the first right run failed, so nothing was installed"])
        return
    cert = json.loads((ROOT / "deploy" / "pilot-cert" / "ansible" / "cert.json").read_text())
    version = host.sh(f"{AWS_CLI}/bin/aws --version", check=False)
    if version.returncode != 0 or not version.stdout.startswith("aws-cli/2.40.0 "):
        problems.append(f"{AWS_CLI}/bin/aws --version gave {(version.stdout + version.stderr).strip()[:300]!r}, not aws-cli/2.40.0")
    zip_sha = host.sh(f"sha256sum /var/cache/fbx/{cert['aws_cli_url'].rsplit('/', 1)[1]}", check=False).stdout.split()[:1]
    if zip_sha != [cert["aws_cli_sha256"]]:
        problems.append(f"the AWS CLI zip on the host has SHA-256 {zip_sha}, not the pinned {cert['aws_cli_sha256']}")
    owners = host.sh(f"find {AWS_CLI} ! -type l \\( ! -user root -o -perm /022 \\) -print | head -n 5", check=False).stdout.split()
    if owners:
        problems.append(f"files under {AWS_CLI} are not root's alone or are writable by others: {owners}")
    host.sh(f"python3 -I -c 'import sys, zipfile; z = zipfile.ZipFile(sys.argv[1], \"w\"); z.writestr(\"aws/install\", \"#!/bin/sh\\nexit 0\\n\"); z.close()' {OTHER_ZIP}")
    other_sha = host.sh(f"sha256sum {OTHER_ZIP}").stdout.split()[0]
    before = host.sh(f"{{ find {AWS_CLI} /var/cache/fbx -xdev -printf '%p %s %T@\\n' 2>&1 || true; }} | sort | sha256sum").stdout
    rc, out = host.play(volume(5), [INSTANCE], extra={"aws_cli_url": f"file://{OTHER_ZIP}"})
    if rc == 0:
        problems.append("the play exited 0 with an AWS CLI zip of another SHA-256")
    failed = failed_task(out)
    if failed is None or "pinned by SHA-256" not in failed or "AWS CLI" not in failed:
        problems.append(f"the play did not stop at the AWS CLI's SHA-256 check: {out[-800:]}")
    if host.sh(f"{{ find {AWS_CLI} /var/cache/fbx -xdev -printf '%p %s %T@\\n' 2>&1 || true; }} | sort | sha256sum").stdout != before:
        problems.append(f"a refused zip changed {AWS_CLI} or /var/cache/fbx")
    if host.sh(f"ls -d /var/cache/fbx/aws-cli-{other_sha}", check=False).returncode == 0:
        problems.append("a zip of another SHA-256 was unpacked")
    check("N.7", "the_node_play_installs_the_pinned_aws_cli", problems)


def second_run(host, first_ok):
    problems = []
    if not first_ok:
        problems.append("the first right run failed, so there is nothing to repeat")
    else:
        rc, out = host.play(volume(5), [INSTANCE])
        changed = recap_changed(out)
        if rc != 0 or changed != 0:
            problems.append(f"a second run exited {rc} with changed={changed}: {out[-1500:]}")
    check("N.5", "a_second_run_changes_nothing", problems)


def resolver_off(host, first_ok):
    number, name = "N.8", "node_play_answers_no_llmnr_or_mdns_and_restarts_only_systemd_resolved"
    if not first_ok:
        check(number, name, ["the first right run failed, so there is nothing to repeat"])
        return
    problems = []
    units = ("systemd-resolved", "bitcoind-testnet4", "docker")
    host.sh(f"systemctl enable --now docker.service && rm -f {RESOLVED_DROP_IN} && systemctl restart systemd-resolved")
    active = host.sh(f"systemctl is-active {' '.join(units)}", check=False).stdout.split()
    if active != ["active"] * len(units):
        check(number, name, [f"the stand-in's {', '.join(units)} are {active}, not all active before the play, so it proves nothing"])
        return
    if ":5355" not in host.resolver_listeners():
        check(number, name, ["with the image's drop-in alone nothing listens on 5355 in the stand-in, so it proves nothing"])
        return
    before = host.invocations(*units)
    rc, out = host.play(volume(5), [INSTANCE])
    after = host.invocations(*units)
    if rc != 0:
        problems.append(f"the node play exited {rc}: {out[-800:]}")
    got = host.sh(f"cat {RESOLVED_DROP_IN}", check=False).stdout
    if got != RESOLVED_WANT:
        problems.append(f"{RESOLVED_DROP_IN} holds {got!r}, not {RESOLVED_WANT!r}")
    mode = host.sh(f"stat -c '%a %U %G' {RESOLVED_DROP_IN}", check=False).stdout.split()
    if mode != ["644", "root", "root"]:
        problems.append(f"{RESOLVED_DROP_IN} is {mode}, not 644 root root")
    left = host.resolver_listeners()
    if left:
        problems.append(f"after the node play something still listens on 5355 or 5353: {left}")
    if not before or not after or before["systemd-resolved"] == after["systemd-resolved"]:
        problems.append(f"systemd-resolved was not restarted: {before} then {after}")
    for unit in units[1:]:
        if not before or not after or before[unit] != after[unit]:
            problems.append(f"the node play restarted {unit}: {before.get(unit)} then {after.get(unit)}")
    check(number, name, problems)


def build(run):
    tag = f"{run}-ubuntu"
    r = subprocess.run(["docker", "build", "-q", "-t", tag, "--build-context", f"requirements={ROOT / 'check'}", str(ROOT / "check" / "pilot_cert")],
                       capture_output=True, text=True, timeout=3600, check=False)
    if r.returncode != 0:
        fail(f"the Ubuntu 24.04 test host did not build: {r.stderr[-1500:]}")
    return tag


def main():
    if shutil.which("docker") is None:
        fail("docker is required")
    if not Path(ROOT / PLAY.removeprefix("/repo/")).is_file():
        fail(f"{PLAY.removeprefix('/repo/')} is missing")
    run = f"fbx-test-{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    image = None
    host = None
    try:
        image = build(run)
        host = Host(run, image, ["--mount", "type=volume,dst=/var/lib/docker"])
        host.seed()
        metadata_refusal(host)
        ok, _ = volume_cases(host)
        packages_without_upstream(host, ok)
        if ok:
            node_listens(host)
            cookie_only(host)
        else:
            check("N.1", "node_listens_only_on_loopback_48332", ["the right volume case failed, so no node ran"])
            check("N.2", "cookie_is_group_readable_and_nothing_else_is", ["the right volume case failed, so no node ran"])
        second_run(host, ok)
        resolver_off(host, ok)
        aws_cli(host, ok)
        replaced_node(host)
    finally:
        if host is not None:
            host.detach()
        names = docker("ps", "-aq", "--filter", f"name=^{run}-", check=False).stdout.split()
        if names:
            docker("rm", "-f", "-v", *names, check=False, timeout=300)
        if image:
            docker("image", "rm", image, check=False)
    failed = 0
    for number, name, problems in sorted(results):
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    want = {"N.1", "N.2", "N.3", "N.5", "N.6", "N.7", "N.8", "N.9"}
    if failed or {number for number, _, _ in results} != want or len({name for _, name, _ in results}) != len(results):
        sys.exit(1)


if __name__ == "__main__":
    main()
