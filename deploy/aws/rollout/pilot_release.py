import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SHA = re.compile(r"[0-9a-f]{40}")
POINTER = "deploy/aws/pilot-release"
ENVIRONMENT = "pilot"
STACK = "stack"
DECLINED = re.compile(r"declined [a-z0-9-]+ at [A-Z0-9]+: ")


class ReadError(Exception):
    pass


def get(path):
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
    repo = os.environ.get("GITHUB_REPOSITORY")
    if not token or not repo:
        raise ReadError("GH_TOKEN (or GITHUB_TOKEN) and GITHUB_REPOSITORY (owner/name) are required")
    base = os.environ.get("GITHUB_API_URL") or "https://api.github.com"
    request = urllib.request.Request(f"{base}/repos/{repo}/{path}", headers={
        "Authorization": f"Bearer {token}", "Accept": "application/vnd.github+json", "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "fbx-pilot-release"})
    try:
        with urllib.request.urlopen(request, timeout=60) as answer:
            return json.loads(answer.read())
    except (urllib.error.URLError, OSError, ValueError) as e:
        raise ReadError(f"GET {path}: {e}") from e


def kind(status):
    return ((status.get("description") or "") + " ").split(" ")[0]


def declined(statuses):
    return bool(statuses) and statuses[0].get("state") == "inactive" and bool(DECLINED.match(statuses[0].get("description") or ""))


def last_stack(read=get):
    seen, declines, page = 0, 0, 1
    while True:
        deployments = read(f"deployments?environment={ENVIRONMENT}&per_page=100&page={page}")
        if not isinstance(deployments, list):
            raise ReadError(f"page {page} of the {ENVIRONMENT} deployments answer is not a list")
        if not deployments:
            return None, None, seen - declines
        for deployment in deployments:
            seen += 1
            statuses = read(f"deployments/{deployment['id']}/statuses?per_page=100")
            if not isinstance(statuses, list):
                raise ReadError(f"the statuses of deployment {deployment['id']} are not a list")
            if declined(statuses):
                declines += 1
                continue
            if any(s.get("state") == "success" and kind(s) == STACK for s in statuses):
                if not SHA.fullmatch(str(deployment.get("sha"))):
                    raise ReadError(f"deployment {deployment['id']} names {deployment.get('sha')!r}, not a 40-hex commit")
                return deployment["sha"], deployment["id"], seen
        page += 1


def pointer(ref, root=ROOT):
    r = subprocess.run(["git", "-C", str(root), "show", f"{ref}:{POINTER}"], capture_output=True, text=True, timeout=60, check=False)
    text = r.stdout.strip()
    if r.returncode != 0 or not SHA.fullmatch(text):
        raise ReadError(f"no successful {STACK} deployment in environment {ENVIRONMENT}, and {POINTER} at {ref} holds no commit: "
                        f"{(r.stderr.strip() or text)[:200]}")
    return text


def main():
    args = sys.argv[1:]
    if args and (len(args) != 2 or args[0] != "--fallback"):
        print("usage: deploy/aws/rollout/pilot_release.py [--fallback <git ref>]", file=sys.stderr)
        sys.exit(2)
    ref = args[1] if args else "HEAD"
    try:
        sha, deployment, seen = last_stack()
        if not sha and seen:
            raise ReadError(f"{seen} {ENVIRONMENT} deployment(s) exist, but none has a success status whose description starts with {STACK}; "
                            f"{POINTER} is read only before the first deployment")
        print(f"{sha} deployment {deployment}" if sha else f"{pointer(ref)} file {ref}")
    except (ReadError, KeyError, TypeError, AttributeError, subprocess.TimeoutExpired) as e:
        print(f"FAIL: the pilot's release could not be read: {e}", file=sys.stderr)
        sys.exit(2)


if __name__ == "__main__":
    main()
