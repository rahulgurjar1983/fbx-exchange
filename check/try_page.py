import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CADDY = re.search(r"COPY --from=(caddy:\S+) ", (ROOT / "deploy" / "front" / "Dockerfile").read_text()).group(1)
CERT_CADDYFILE = ROOT / "deploy" / "aws" / "Caddyfile.cert"
FRONT_CADDYFILE = ROOT / "deploy" / "front" / "Caddyfile"
CERT_COMPOSE = ROOT / "deploy" / "aws" / "compose.cert.yaml"
PAGE = ROOT / "deploy" / "aws" / "try"


def fail(message):
    sys.exit(f"FAIL: {message}")


def docker(*args, check=True, timeout=600, capture=True):
    r = subprocess.run(["docker", *args], capture_output=capture, text=True, timeout=timeout, check=False)
    if check and r.returncode != 0:
        fail(f"docker {args[0]} {args[1] if len(args) > 1 else ''} exited {r.returncode}: {(r.stderr or '')[-2000:]}")
    return r


def mount_target():
    found = re.findall(r"^\s*-\s*\./try:(/\S+):ro\s*$", CERT_COMPOSE.read_text(), re.M)
    if len(found) != 1:
        fail(f"compose.cert.yaml mounts ./try read-only {len(found)} times, not once")
    return found[0]


def with_local_certs(text):
    head = "{\n\tadmin off\n"
    if text.count(head) != 1 or not text.startswith(head):
        fail("Caddyfile.cert no longer starts with its global options block")
    return text.replace(head, head + "\tlocal_certs\n\tskip_install_trust\n", 1)


def caddy(name, caddyfile, mounts):
    args = ["run", "-d", "--name", name, "--read-only", "--tmpfs", "/data:mode=1777", "--tmpfs", "/config:mode=1777",
            "--cap-drop", "ALL", "--cap-add", "NET_BIND_SERVICE", "--user", "65532:65532",
            "-v", f"{caddyfile}:/etc/caddy/Caddyfile:ro"]
    for source, target in mounts:
        args += ["-v", f"{source}:{target}:ro"]
    docker(*args, CADDY, "caddy", "run", "--config", "/etc/caddy/Caddyfile", "--adapter", "caddyfile")


def wait_listening(name, port):
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        r = docker("exec", name, "sh", "-c", f"netstat -ltn 2>/dev/null | grep -q ':{port} '", check=False)
        if r.returncode == 0:
            return
        if docker("inspect", "-f", "{{.State.Running}}", name, check=False).stdout.strip() != "true":
            fail(f"{name} stopped: {docker('logs', name, check=False).stderr[-2000:]}")
        time.sleep(0.5)
    fail(f"{name} never listened on {port}: {docker('logs', name, check=False).stderr[-2000:]}")


def production_does_not_serve(name):
    for path in ["/try/", "/try"] + [f"/try/{f.name}" for f in sorted(PAGE.iterdir())]:
        r = docker("exec", name, "wget", "-q", "-S", "-O", "/dev/null", f"http://127.0.0.1:8081{path}", check=False)
        if r.returncode == 0 or " 404 " not in r.stderr:
            fail(f"the production front answered {path} with {r.stderr.strip()[:200]!r}, not 404")
    r = docker("exec", name, "wget", "-q", "-O", "/dev/null", "http://127.0.0.1:8081/", check=False)
    if r.returncode != 0:
        fail(f"the production front did not serve its own page: {r.stderr[-500:]}")
    page = {f.read_bytes() for f in PAGE.iterdir()}
    names = {f.name for f in PAGE.iterdir()} - {"index.html"}
    held = [f for f in (ROOT / "deploy" / "front").rglob("*") if f.is_file() and (f.name in names or f.read_bytes() in page)]
    if held:
        fail(f"the front image's build context holds the key page's files: {held}")
    print("PASS: no page file is in the front image's build context, and deploy/front/Caddyfile with its site answers 404 for /try/ and each page file")


def main():
    if shutil.which("docker") is None:
        fail("docker is required")
    if not PAGE.is_dir():
        fail(f"{PAGE.relative_to(ROOT)} is missing")
    target = mount_target()
    tag = f"fbx-page-test:try-page-{os.getpid()}"
    cert, prod = f"fbx-try-page-cert-{os.getpid()}", f"fbx-try-page-prod-{os.getpid()}"
    with tempfile.TemporaryDirectory() as tmp:
        caddyfile = Path(tmp) / "Caddyfile"
        caddyfile.write_text(with_local_certs(CERT_CADDYFILE.read_text()))
        os.chmod(tmp, 0o755)
        os.chmod(caddyfile, 0o644)
        built = False
        try:
            caddy(prod, FRONT_CADDYFILE, [
                (FRONT_CADDYFILE.parent / "site", "/srv/site"),
                (FRONT_CADDYFILE.parent / "cors.d", "/etc/caddy/cors.d"),
            ])
            wait_listening(prod, 8081)
            production_does_not_serve(prod)
            caddy(cert, caddyfile, [(PAGE, target)])
            wait_listening(cert, 8443)
            docker("build", "-q", "-t", tag, str(ROOT / "check" / "page_e2e"), timeout=2400)
            built = True
            r = docker("run", "--rm", "--network", f"container:{cert}", "--user", f"{os.getuid()}:{os.getgid()}",
                       "--cap-drop", "ALL", "--security-opt", "no-new-privileges:true", "--shm-size", "1g",
                       "-e", "HOME=/tmp", "--tmpfs", "/tmp",
                       "-v", f"{ROOT / 'check' / 'fbx_request.py'}:/check/fbx_request.py:ro",
                       "-v", f"{ROOT / 'check' / 'try_page' / 'browser.py'}:/try_page/browser.py:ro",
                       "--entrypoint", "python3", tag, "-I", "-u", "/try_page/browser.py",
                       check=False, timeout=900, capture=False)
            if r.returncode != 0:
                print(docker("logs", cert, check=False).stderr[-3000:], file=sys.stderr)
                fail(f"the browser run exited {r.returncode}")
        finally:
            docker("rm", "-f", cert, prod, check=False)
            if built:
                docker("image", "rm", tag, check=False)


if __name__ == "__main__":
    main()
