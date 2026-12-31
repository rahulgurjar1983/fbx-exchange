import hashlib
import json
import os
import posixpath
import re
import subprocess
import sys
import tomllib
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ci_classes

REPO = "repos/{owner}/{repo}"
FULL_EVENTS = {"push", "workflow_dispatch"}
ALWAYS = ["changes", "docs", "ci-gate"]
FOLLOWERS = {"docs", "page"}
PAGE_JOBS = ("page-main", "page-funds")
WALK_JOBS = ("page-walk",)
PAGE_FILES = {f"deploy/front/site/{f}" for f in ("index.html", "app.js", "app.css", "icon.svg", "logo.svg", "logo-dark.svg", "logo-mono.svg", "vendor/qrcode.js")}
EXCHANGE_INPUTS = ("Dockerfile", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "crates", "check/production_binary.sh", "deploy/fbx-chronyc", "deploy/snapshot")
FRONT_INPUTS = ("deploy/front", "deploy/snapshot")
INERT_DIRS = (".github", "docs", "specs", "check")
INERT_SHIPPED = {"check/fbx_request.py", "check/production_binary.sh"}
INERT_OPERATOR = {f"deploy/aws/{n}" for n in (
    "auto-deploy.sh", "page-release.sh", "pilot-rollout.sh", "release-runner.sh", "pilot-ops.sh", "pilot-feedback-watch.sh",
    "pilot-host-state.sh", "pilot-iam-check.sh", "github-aws-login.sh", "pilot-plan-class.py")}
JOB_ROOT = {"crates", "Cargo.lock", "Cargo.toml", "Dockerfile", ".dockerignore", "rust-toolchain.toml"}
JOB_DEPLOY_SKIP = {"aws", "pilot", "pilot-cert", "staging", "recovery"}
JOB_CHECK = ("page_", "front_fingerprint", "openapi_check", "try_page", "kratos_flows", "fbx_request", "ci_slot", "ci_tools", "ci_cleanup")
COMPARE_FILES_CAP = 300
SNAPSHOTS = "upgrade-snapshots"
SHA = re.compile(r"[0-9a-f]{40}")
LEG = re.compile(r"(?P<job>[a-z0-9-]+) \([^()]+\)")
ROOT = Path(__file__).resolve().parent.parent
SNAPSHOT_EVENTS = {"workflow_dispatch", "push"}
SNAPSHOT_WORKFLOW = f".github/workflows/{SNAPSHOTS}.yml"
DEFINITION = "check/ci_release_evidence.py"
POINTER = "deploy/aws/pilot-release"
UPGRADE_FROM = "upgrade-from"
FRESH_S = 36 * 3600
RERUN_WINDOW_S = 30 * 24 * 3600
STAMP = "%Y-%m-%dT%H:%M:%SZ"
NOT_READ = ("README.md", ".gitignore", "docs", "specs", "clippy.toml", "deny.toml")
TOOLING = (".github", "check", "fuzz", "mcp", "deploy/aws", "deploy/pilot", "deploy/pilot-cert", "deploy/staging", "deploy/recovery")
SEPARATE_TARGETS = ("tests", "examples", "benches")
BUILD_ROOT = re.compile(r"\bcargo build\b[^\n]*?\s-p\s+([A-Za-z0-9_-]+)")
WORD = re.compile(r"[A-Za-z0-9_.\-/]+")
JOINED = re.compile(r"""(["'])[^"'\n]+\1\)?(?:\s*/\s*(["'])[^"'\n]+\2)+""")
IMPORT = re.compile(r"^\s*(?:from\s+([\w.]+)\s+import\b|import\s+([\w.]+(?:\s*,\s*[\w.]+)*))", re.M)
QUOTED = re.compile(r"""["']([^"'\n]+)["']""")
RUST_READS = re.compile(r"""\b\w*(?:include|embed)\w*!\s*[(\[{]\s*b?r?#*"([^"]*)"|#\[path\s*=\s*"([^"]*)"\]""")
RUST_COMPUTED = re.compile(r"""\binclude(?:_str|_bytes)?!\s*+[(\[{]\s*+(?!b?r?#*")""")
NOT_ENGINE = (*NOT_READ, *TOOLING, "deploy/front")
ENGINE_TOOLING = re.compile(r"(?:.*/)?\.gitattributes|deploy/aws/(?:push-images\.sh|pilot-play\.sh|launch-terms\.sh|pilot-settings\.json|compose\.[^/]+\.yaml|ansible/pilot-(?:phase|inputs)\.yml)")
IMAGE_PACKAGE = re.compile(r"\s(?:-p|--package|--workspace|--all)\b")
IMAGE_LINE = re.compile(r"(?:# [^=]*|(?:FROM|ARG|WORKDIR|USER|ENV|ENTRYPOINT) .*|RUN (?!--)(?!.*<<).*|COPY(?!.*\.\.)(?: --(?:from|chmod)=\S+)*(?: /?\w[\w./-]*)+ [\w./-]+)?(?<!\\)")
NO_RUN = None


class ApiError(Exception):
    pass


class GitError(Exception):
    pass


def api(endpoint):
    try:
        r = subprocess.run(["gh", "api", endpoint], capture_output=True, text=True, timeout=120, check=False)
    except (OSError, subprocess.TimeoutExpired) as e:
        raise ApiError(f"gh api {endpoint}: {e}") from e
    if r.returncode != 0:
        raise ApiError(f"gh api {endpoint} exited {r.returncode}: {r.stderr.strip()[-500:]}")
    try:
        return json.loads(r.stdout)
    except json.JSONDecodeError as e:
        raise ApiError(f"gh api {endpoint} gave no JSON: {e}") from e


def ancestor(base, head):
    status = api(f"{REPO}/compare/{base}...{head}").get("status")
    if status not in ("identical", "ahead", "behind", "diverged"):
        raise ApiError(f"compare {base}...{head} has status {status!r}")
    return status in ("identical", "ahead")


def completed(workflow):
    runs = api(f"{REPO}/actions/workflows/{workflow}/runs?branch=main&status=completed&per_page=100").get("workflow_runs")
    if not isinstance(runs, list):
        raise ApiError(f"the {workflow} runs answer has no workflow_runs list")
    return sorted((r for r in runs if r.get("event") in FULL_EVENTS and r.get("head_branch") == "main"
                   and r.get("path") == f".github/workflows/{workflow}"), key=lambda r: r["created_at"], reverse=True)


def latest_on(runs, target):
    return next((r for r in runs if SHA.fullmatch(str(r.get("head_sha"))) and ancestor(r["head_sha"], target)), None)


def job_ends(run, read=None):
    jobs = (read or api)(f"{REPO}/actions/runs/{run['id']}/jobs?per_page=100").get("jobs")
    if not isinstance(jobs, list):
        raise ApiError(f"run {run['id']}'s jobs answer has no jobs list")
    return {j.get("name"): j.get("conclusion") for j in jobs}


def job_of(name):
    leg = LEG.fullmatch(str(name))
    return leg["job"] if leg else name


def changed(evidence, target):
    compare = api(f"{REPO}/compare/{evidence}...{target}")
    files = compare.get("files")
    if not isinstance(files, list):
        raise ApiError(f"compare {evidence}...{target} has no files list")
    if len(files) >= COMPARE_FILES_CAP:
        return None, f"{len(files)} files changed since, at or over the compare API's cap of {COMPARE_FILES_CAP}, so not every path can be classed"
    return sorted({f["filename"] for f in files} | {f["previous_filename"] for f in files if f.get("previous_filename")}), None


def under(path, prefixes):
    return any(path == p or path.startswith(p + "/") for p in prefixes)


def words(path, text):
    if path.endswith((".md", ".log")):
        return []
    if path.endswith(".rs") and not path.endswith("build.rs"):
        return [w for m in RUST_READS.finditer(text) for w in WORD.findall(m.group(1) or m.group(2) or "")]
    joined = ["/".join(QUOTED.findall(m.group(0))) for m in JOINED.finditer(text)]
    return WORD.findall(text) + joined


def modules(path, text):
    if not path.endswith(".py"):
        return set()
    found = set()
    for m in IMPORT.finditer(text):
        for name in (m.group(1) or m.group(2)).split(","):
            found.add(name.strip().split(".")[0])
    return found


def candidates(path, word):
    here = posixpath.dirname(path)
    tries = [word.lstrip("/"), posixpath.join(here, word.lstrip("/"))]
    head, _, rest = word.partition("/")
    if head and rest.startswith(".."):
        tries.append(posixpath.join(here, rest))
    out = set()
    for raw in tries:
        n = posixpath.normpath(raw)
        if n not in (".", "") and not n.startswith(".."):
            out.add(n)
    return out


def separate_target(path):
    parts = path.split("/")
    return len(parts) > 3 and parts[0] == "crates" and parts[2] in SEPARATE_TARGETS


def home(path):
    return next((t for t in TOOLING if under(path, [t])), None)


def dependency_names(tables, kinds, inherited):
    names = set()
    for table in tables:
        for kind in kinds:
            for alias, spec in table.get(kind, {}).items():
                if isinstance(spec, dict) and spec.get("workspace"):
                    spec = inherited[alias]
                names.add(spec.get("package", alias) if isinstance(spec, dict) else alias)
    return names


class Tree:
    def __init__(self, root=ROOT):
        self.root, self.listed, self.blobs, self.sets, self.said, self.engines = root, {}, {}, {}, {}, {}

    def git(self, *args, data=None):
        try:
            r = subprocess.run(["git", "-C", str(self.root), *args], capture_output=True, input=data, timeout=300, check=False)
        except (OSError, subprocess.TimeoutExpired) as e:
            raise GitError(f"git {' '.join(args)}: {e}") from e
        if r.returncode != 0:
            raise GitError(f"git {' '.join(args)} exited {r.returncode}: {r.stderr.decode(errors='replace').strip()[-300:]}")
        return r.stdout

    def entries(self, sha):
        if sha not in self.listed:
            self.git("cat-file", "-e", f"{sha}^{{commit}}")
            found = {}
            for item in self.git("ls-tree", "-r", "-z", "--full-tree", sha).split(b"\0"):
                if item:
                    head, path = item.split(b"\t", 1)
                    mode, _, oid = head.decode().split(" ")
                    found[path.decode()] = (mode, oid)
            self.listed[sha] = found
        return self.listed[sha]

    def read(self, oids):
        need = sorted({o for o in oids if o not in self.blobs})
        if need:
            out, at = self.git("cat-file", "--batch", data="".join(f"{o}\n" for o in need).encode()), 0
            for oid in need:
                end = out.index(b"\n", at)
                head = out[at:end].decode().split(" ")
                if len(head) != 3 or head[0] != oid:
                    raise GitError(f"git cat-file --batch answered {out[at:end][:80]!r} for {oid}")
                size = int(head[2])
                self.blobs[oid] = out[end + 1:end + 1 + size]
                at = end + 2 + size
        return [self.blobs[o] for o in oids]

    def text(self, sha, path):
        entry = self.entries(sha).get(path)
        if entry is None:
            return None
        try:
            return self.read([entry[1]])[0].decode()
        except UnicodeDecodeError:
            return None

    def references(self, path, oid):
        key = (path, oid)
        if key not in self.said:
            try:
                text = self.read([oid])[0].decode()
            except UnicodeDecodeError:
                text = ""
            said = {w.lstrip("-") for w in words(path, text)}
            tree_like = path.endswith((".yaml", ".yml")) or posixpath.basename(path).endswith("Dockerfile")
            files = {c for w in said for c in candidates(path, w)}
            dirs = [c for w in said if tree_like and w.startswith(".") for c in candidates(path, w)]
            names = {posixpath.basename(w) for w in said if "." in posixpath.basename(w)}
            self.said[key] = files, dirs, names, {f"{m}.py" for m in modules(path, text)}
        return self.said[key]

    def crates_outside(self, sha):
        entries = self.entries(sha)
        dockerfile, lock = self.text(sha, "Dockerfile"), self.text(sha, "Cargo.lock")
        roots = BUILD_ROOT.findall(dockerfile or "")
        try:
            packages = tomllib.loads(lock or "")["package"]
            local = {p["name"]: [d.split(" ")[0] for d in p.get("dependencies", [])] for p in packages if "source" not in p}
            workspace = tomllib.loads(self.text(sha, "Cargo.toml") or "")["workspace"]
            inherited = workspace.get("dependencies", {})
            dirs = {}
            test_only = {}
            for path in entries:
                parts = path.split("/")
                if len(parts) == 3 and parts[0] == "crates" and parts[2] == "Cargo.toml":
                    manifest = tomllib.loads(self.text(sha, path) or "")
                    name = manifest["package"]["name"]
                    dirs[name] = "/".join(parts[:2])
                    tables = [manifest, *manifest.get("target", {}).values()]
                    build = dependency_names(tables, ("dependencies", "build-dependencies"), inherited)
                    dev = dependency_names(tables, ("dev-dependencies",), inherited)
                    test_only[name] = dev - build
        except (tomllib.TOMLDecodeError, KeyError, TypeError, AttributeError):
            return None, "Cargo.lock or a crate's Cargo.toml cannot be read, so every crate is an input"
        if not roots or any(r not in local for r in roots) or set(dirs) != set(local):
            return None, f"the Dockerfile builds {roots}, which Cargo.lock's workspace packages {sorted(local)} do not place, so every crate is an input"
        closure, queue = set(), list(roots)
        while queue:
            name = queue.pop()
            if name in local and name not in closure:
                closure.add(name)
                queue.extend(dep for dep in local[name] if dep not in test_only[name])
        outside = [dirs[n] for n in sorted(local) if n not in closure]
        manifests = {f"{d}/Cargo.toml" for d in outside}
        return {p for p in entries if under(p, outside) and p not in manifests}, f"the exchange image builds {roots}, whose production dependency closure leaves out {outside}"

    def inputs(self, sha):
        if sha in self.sets:
            return self.sets[sha]
        entries = self.entries(sha)
        outside = self.crates_outside(sha)[0] or set()
        placed = {}
        for path in entries:
            if path in (SNAPSHOT_WORKFLOW, DEFINITION):
                continue
            if under(path, NOT_READ):
                placed[path] = "not read"
            elif under(path, TOOLING) or path in outside or separate_target(path):
                placed[path] = "tooling"
        chosen = {p for p in entries if p not in placed}
        queue = sorted(chosen - {DEFINITION})
        while queue:
            self.read([entries[p][1] for p in queue])
            found = set()
            tooling = [p for p, k in placed.items() if k == "tooling"]
            for path in queue:
                files, dirs, names, imported = self.references(path, entries[path][1])
                found |= {c for c in files if c in placed}
                where = home(path)
                found |= {p for p in tooling if under(p, dirs) or posixpath.basename(p) in imported
                          or (where and posixpath.basename(p) in names and under(p, [where]))}
            queue = sorted(found)
            for path in queue:
                del placed[path]
            chosen |= found
        self.sets[sha] = {p: entries[p] for p in chosen if p != POINTER}
        return self.sets[sha]

    def engine(self, sha):
        if sha in self.engines:
            return self.engines[sha]
        entries = self.entries(sha)
        outside, why = self.crates_outside(sha)
        if outside is None:
            raise GitError(f"{sha}: {why}")
        image = self.text(sha, "Dockerfile")
        if len(IMAGE_PACKAGE.findall(image)) != 1 or not all(IMAGE_LINE.fullmatch(line.rstrip()) for line in image.splitlines()):
            raise GitError(f"{sha}: the Dockerfile builds or copies more than this script can place")
        copied = self.references("Dockerfile", entries["Dockerfile"][1])[0] - {"crates"}
        chosen = {p for p in entries if not under(p, NOT_ENGINE) and p not in outside and not separate_target(p)}
        queue = {p for p in chosen if posixpath.basename(p).startswith("compose.")}
        while queue:
            named = {c for p in queue for part in self.references(p, entries[p][1])[:2] for c in part if under(c, TOOLING)} - copied
            copied |= named
            queue = {c for c in named if c in entries and c.endswith((".yaml", ".yml"))}
        chosen |= {p for p in entries if under(p, copied) or ENGINE_TOOLING.fullmatch(p)}
        queue = chosen
        while queue := {p for p in queue if under(p, ["crates"]) and p.endswith((".rs", ".toml"))}:
            self.read([entries[p][1] for p in queue])
            computed = sorted(p for p in queue if p.endswith(".rs") and RUST_COMPUTED.search(self.text(sha, p) or "include!("))
            if computed:
                raise GitError(f"{sha}: {listed(computed)} cannot be read or includes a file by a computed name")
            named = {f for p in queue for f in self.references(p, entries[p][1])[0]}
            targets = {"/".join(f.split("/")[:3]) for p in queue if p.endswith(".rs") for f in self.references(p, entries[p][1])[0]
                       if separate_target(f + "/") and (f.endswith(".rs") or f not in entries)}
            queue = {f for f in entries if f in named or under(f, targets)} - chosen
            chosen |= queue
        odd = sorted(p for p in chosen if entries[p][0] not in ("100644", "100755"))
        if odd:
            raise GitError(f"{sha}: {listed(odd)} is a link, not a file")
        self.engines[sha] = {p: entries[p] for p in chosen}
        return self.engines[sha]

    def digest(self, sha):
        listed = "".join(f"{m} {o} {p}\n" for p, (m, o) in sorted(self.inputs(sha).items()))
        return hashlib.sha256(("fbx-snapshot-inputs-v1\n" + listed).encode()).hexdigest()

    def differ(self, a, b):
        x, y = self.inputs(a), self.inputs(b)
        return sorted(p for p in set(x) | set(y) if x.get(p) != y.get(p))


def stamp(text):
    try:
        return datetime.strptime(str(text), STAMP).replace(tzinfo=timezone.utc)
    except ValueError:
        return None


def snapshot_runs(now, read):
    base = f"{REPO}/actions/workflows/{SNAPSHOTS}.yml/runs?branch=main&status=completed&per_page=100"
    runs, page = [], 1
    while True:
        listed_runs = read(base if page == 1 else f"{base}&page={page}").get("workflow_runs")
        if not isinstance(listed_runs, list):
            raise ApiError(f"page {page} of the {SNAPSHOTS} runs answer has no workflow_runs list")
        runs += listed_runs
        created = [stamp(r.get("created_at")) for r in listed_runs]
        if None in created:
            raise ApiError(f"page {page} of the {SNAPSHOTS} runs answer holds a run with no readable created_at")
        if len(listed_runs) < 100 or (now - min(created)).total_seconds() > RERUN_WINDOW_S + FRESH_S:
            break
        page += 1
    return sorted((r for r in runs if r.get("event") in SNAPSHOT_EVENTS and r.get("head_branch") == "main" and r.get("path") == SNAPSHOT_WORKFLOW),
                  key=lambda r: str(r.get("updated_at") or r.get("created_at")), reverse=True)


def listed(paths):
    return ", ".join(paths[:20]) + (f" and {len(paths) - 20} more" if len(paths) > 20 else "")


def never_started(run, read):
    if run.get("conclusion") != "cancelled" or run.get("run_attempt") != 1:
        return False
    try:
        answer = read(f"{REPO}/actions/runs/{run['id']}/jobs?per_page=100")
        jobs = answer["jobs"]
        return isinstance(jobs, list) and answer["total_count"] == len(jobs) and all(
            j["conclusion"] == "cancelled" and not j["runner_id"] and not j["runner_name"] and j["steps"] == [] for j in jobs)
    except (ApiError, KeyError, TypeError, AttributeError):
        return False


def own_run(runs, target, read):
    return next((r for r in runs if r.get("head_sha") == target and not never_started(r, read)), None)


def snapshot_cover(target, host=None, tree=None, now=None, read=None):
    tree, read = tree or Tree(), read or api
    now = now or datetime.now(timezone.utc)
    hours = FRESH_S // 3600
    runs = snapshot_runs(now, read)
    if not runs:
        return NO_RUN, [f"no completed {SNAPSHOTS} run (workflow_dispatch or push) on main among the completed runs a rerun could still change"]
    own = own_run(runs, target, read)
    if own is not None and own.get("conclusion") != "success":
        return False, [f"{target}'s own newest {SNAPSHOTS} run, run {own['id']}, ended {own.get('conclusion')!r}, not success; no run on another commit and no older green one counts"]
    runs = runs if own is None else [own]
    for r in runs:
        at = stamp(r.get("updated_at"))
        if at is None:
            return False, [f"{SNAPSHOTS} run {r.get('id')} on {r.get('head_sha')} has no end time ({r.get('updated_at')!r}), so its age cannot be judged"]
        if at > now:
            return False, [f"{SNAPSHOTS} run {r.get('id')} on {r.get('head_sha')} ended {r['updated_at']}, in the future of {now.strftime(STAMP)}, so its age cannot be judged"]
    fresh = [r for r in runs if (now - stamp(r["updated_at"])).total_seconds() <= FRESH_S and not never_started(r, read)]
    if not fresh:
        return NO_RUN, [f"none of the {len(runs)} completed {SNAPSHOTS} runs started a job and ended within {hours} h of {now.strftime(STAMP)} (the newest ended "
                        f"{runs[0]['updated_at']}): the pilot's journal has grown since"]
    for r in fresh:
        if not SHA.fullmatch(str(r.get("head_sha"))):
            raise ApiError(f"{SNAPSHOTS} run {r.get('id')} has no 40-hex head_sha")
    want = None
    run = None
    for r in fresh:
        if r["head_sha"] == target:
            run = r
            break
        want = want or tree.digest(target)
        if tree.digest(r["head_sha"]) == want:
            run = r
            break
    if run is None:
        newest = fresh[0]["head_sha"]
        return NO_RUN, [f"the snapshot inputs digest of {target} is {want}; none of the {len(fresh)} {SNAPSHOTS} runs that ended within {hours} h is on a commit "
                        f"with that digest; the newest, run {fresh[0]['id']} on {newest} (digest {tree.digest(newest)}), differs in "
                        f"{listed(tree.differ(newest, target))}"]
    sha = run["head_sha"]
    age = (now - stamp(run["updated_at"])).total_seconds() / 3600
    same = "it is the candidate itself" if sha == target else f"its snapshot inputs digest {tree.digest(sha)} equals the digest of {target}, {want}"
    why = [f"the newest {SNAPSHOTS} run within {hours} h with the snapshot inputs of {target} is run {run['id']} on {sha}, ended {run['updated_at']} "
           f"({age:.1f} h before {now.strftime(STAMP)}); {same}"]
    if run.get("conclusion") != "success":
        return False, why + [f"it ended {run.get('conclusion')!r}, not success; an older green run does not count"]
    job = snapshot_job(run, read)
    if job.get("conclusion") != "success":
        return False, why + [f"its {SNAPSHOTS} job ended {job.get('conclusion')!r}, not success"]
    froms = upgraded_from(job, read)
    if len(froms) != 1 or not SHA.fullmatch(next(iter(froms))):
        return False, why + [f"its {SNAPSHOTS} job left {sorted(froms) or 'no'} {UPGRADE_FROM} notice(s), not one commit, so the release it upgraded from is unknown"]
    start = next(iter(froms))
    if host is None:
        why.append(f"it upgraded from {start}; the gate alone does not know the host's release, so needs-snapshots compares it")
    elif host == start:
        why.append(f"it upgraded from {start}, the release the host runs")
    else:
        a, b = tree.digest(host), tree.digest(start)
        if a != b:
            return NO_RUN, why + [f"it upgraded from {start} (its {UPGRADE_FROM} notice), but the host runs {host}, whose snapshot inputs digest is {a}, "
                                  f"not {b}: {listed(tree.differ(host, start))} differ"]
        why.append(f"it upgraded from {start}, and the host's {host} has the same snapshot inputs digest, {a}")
    return True, why + [f"its {SNAPSHOTS} job succeeded"]


def snapshot_job(run, read):
    jobs = read(f"{REPO}/actions/runs/{run['id']}/jobs?per_page=100").get("jobs")
    if not isinstance(jobs, list):
        raise ApiError(f"run {run['id']}'s jobs answer has no jobs list")
    named = [j for j in jobs if j.get("name") == SNAPSHOTS]
    return named[0] if len(named) == 1 else {"conclusion": f"{len(named)} jobs named {SNAPSHOTS}"}


def upgraded_from(job, read):
    notes = read(f"{REPO}/check-runs/{job['id']}/annotations?per_page=100")
    if not isinstance(notes, list):
        raise ApiError(f"the annotations of job {job['id']} are not a list")
    return {str(n.get("message", "")).strip() for n in notes if n.get("title") == UPGRADE_FROM}


def same_engine(tree, host, target):
    a, b = tree.engine(host), tree.engine(target)
    other = sorted(p for p in set(a) | set(b) if a.get(p) != b.get(p))
    if other:
        return False, f"the host's {host} holds another engine: {listed(other)} differ"
    return True, f"{target} holds the same engine as the host's {host}: the same {len(a)} files make the exchange image, its migrations, its data services and its settings"


def red_on_engine(tree, target, now, read):
    runs = snapshot_runs(now, read)
    own = own_run(runs, target, read)
    for run in runs if own is None else [own]:
        if run.get("head_sha") == target or tree.engine(str(run.get("head_sha"))) == tree.engine(target):
            if never_started(run, read):
                continue
            ended = run.get("conclusion")
            if ended == "success":
                ended = snapshot_job(run, read).get("conclusion")
            if ended != "success":
                return f"the newest {SNAPSHOTS} run on this engine, run {run['id']} on {run['head_sha']}, ended {ended!r}, not success, with no later green one of {target}'s own {SNAPSHOT_WORKFLOW}"
            if tree.entries(run["head_sha"]).get(SNAPSHOT_WORKFLOW) == tree.entries(target).get(SNAPSHOT_WORKFLOW):
                return None
    return None


def engine_cover(target, host, covered, tree, now, read):
    ok, why = covered
    if ok is not NO_RUN or host is None:
        return bool(ok), why
    try:
        same, said = same_engine(tree, host, target)
        red = red_on_engine(tree, target, now or datetime.now(timezone.utc), read or api) if same else None
    except (GitError, ValueError) as e:
        return False, why + [f"the engines of the host's {host} and {target} cannot be compared: {e}"]
    return same and red is None, why + [said] + ([red] if red else [])


def snapshot_verdict(target, host=None):
    tree = Tree()
    return engine_cover(target, host, snapshot_cover(target, None, tree), tree, None, None)


def needs_snapshots(host, target, tree=None, now=None, read=None):
    tree = tree or Tree()
    ok, why = engine_cover(target, host, snapshot_cover(target, host, tree, now, read), tree, now, read)
    return ("no" if ok else "yes"), [f"to deploy {target} on a host running {host}"] + why


def full_verdict(target):
    classes, paths = ci_classes.load()
    required = sorted(set(ALWAYS) | set(classes[ci_classes.FULL]))
    if not ancestor(target, "main"):
        return False, [f"{target} is not on main"]
    full = completed("ci.yml")
    if not full:
        return False, ["no completed FULL run (push or workflow_dispatch) of ci.yml on main among the last 100 completed runs"]
    run = latest_on(full, target)
    if run is None:
        return False, [f"none of the {len(full)} completed FULL runs is on {target} or an ancestor of it"]
    evidence, why = run["head_sha"], [f"the latest FULL run on {target} or an ancestor is run {run['id']} on {run['head_sha']}"]
    if run.get("conclusion") != "success":
        return False, why + [f"it ended {run.get('conclusion')!r}, not success; an older green run does not count"]
    ended = job_ends(run)
    present = {job_of(name) for name in ended}
    missing = [name for name in required if name not in present]
    optional = ci_classes.every(classes) - set(classes[ci_classes.FULL])
    not_green = sorted(f"{name} {c}" for name, c in ended.items() if c != "success" and not (c == "skipped" and job_of(name) in optional))
    if missing or not_green:
        return False, why + [f"it is not a whole FULL run: missing jobs {missing}, jobs not green {not_green}"]
    why.append(f"all {len(required)} jobs of the FULL class succeeded")
    if evidence == target:
        return True, why
    names, cap = changed(evidence, target)
    if names is None:
        return False, why + [cap]
    above = sorted(f"{n} ({ci_classes.classify(n, paths)[0]})" for n in names if ci_classes.classify(n, paths)[0] not in FOLLOWERS)
    if above:
        return False, why + [f"since {evidence}, {len(above)} changed path(s) are above the docs and page classes: {', '.join(above[:20])}"]
    return True, why + [f"since {evidence}, {len(names)} changed path(s), all in the docs or page class"]


def verdict(target, host=None):
    ok, why = full_verdict(target)
    if not ok:
        return ok, why
    ok, more = snapshot_verdict(target, host)
    return ok, why + more


def listing(path, sha):
    entries = api(f"{REPO}/contents{'/' + path if path else ''}?ref={sha}")
    if not isinstance(entries, list) or not all(isinstance(e, dict) and isinstance(e.get("name"), str) and isinstance(e.get("sha"), str) for e in entries):
        raise ApiError(f"the listing of {path or 'the root'} at {sha} is not a list of named entries")
    return {e["name"]: e["sha"] for e in entries}


def job_inputs(sha):
    found = {n: s for n, s in listing("", sha).items() if n in JOB_ROOT}
    found.update({f"deploy/{n}": s for n, s in listing("deploy", sha).items() if n not in JOB_DEPLOY_SKIP})
    found.update({f"check/{n}": s for n, s in listing("check", sha).items() if n.startswith(JOB_CHECK)})
    return found


def inert(name):
    if name in INERT_SHIPPED:
        return False
    return name == "README.md" or under(name, INERT_DIRS) or name in INERT_OPERATOR


def page_only(name):
    return name in PAGE_FILES or inert(name)


def blocks_page(running, name):
    if running == "stack":
        return not page_only(name)
    if running == "exchange":
        return under(name, EXCHANGE_INPUTS)
    return under(name, FRONT_INPUTS) and name not in PAGE_FILES


def page_runs(target):
    pulls = api(f"{REPO}/commits/{target}/pulls")
    if not isinstance(pulls, list):
        raise ApiError(f"the pull requests answer for {target} is not a list")
    runs = []
    for head in [p["head"]["sha"] for p in pulls if p.get("merge_commit_sha") == target and p.get("merged_at")]:
        found = api(f"{REPO}/actions/workflows/ci.yml/runs?head_sha={head}&event=pull_request&status=completed&per_page=100").get("workflow_runs")
        if not isinstance(found, list):
            raise ApiError(f"the pull request runs answer for {head} has no workflow_runs list")
        runs += sorted((r for r in found if r.get("head_sha") == head and r.get("event") == "pull_request"
                        and r.get("path") == ".github/workflows/ci.yml"), key=lambda r: r["created_at"], reverse=True)[:1]
    return runs + [r for r in completed("ci.yml") if r.get("head_sha") == target][:1]


def page_verdict(target, running):
    if not ancestor(target, "main"):
        return "no", [f"{target} is not on main"]
    why = []
    for name, sha in running:
        if not ancestor(sha, target):
            return "full", [f"the pilot's {name} runs {sha}, which is not {target} or an ancestor of it"]
        names, cap = ([], None) if sha == target else changed(sha, target)
        if names is None:
            return "full", [cap]
        above = sorted(n for n in names if blocks_page(name, n))
        if above:
            return "full", [f"since {sha}, which the pilot's {name} runs, {len(above)} changed path(s) are {'not files a page release may change' if name == 'stack' else 'inputs of its image that a page release does not change'}: {', '.join(above[:20])}"]
        why.append(f"since {sha}, which the pilot's {name} runs, {len(names)} changed path(s), none that a page release may not change")
    want = job_inputs(target)
    for run in page_runs(target):
        event = run.get("event")
        said = f"ci.yml run {run['id']} ({event}) on {run.get('head_sha')}"
        if event != "pull_request" and event not in FULL_EVENTS:
            why.append(f"{said} is neither a pull request nor a release run")
            continue
        if run.get("conclusion") != "success":
            why.append(f"{said} ended {run.get('conclusion')!r}, not success")
            continue
        ended = job_ends(run)
        wanted = PAGE_JOBS if event == "pull_request" else WALK_JOBS
        not_green = [f"{j} {ended.get(j)}" for j in wanted if ended.get(j) != "success"]
        if not_green:
            why.append(f"{said} did not pass the page jobs: {', '.join(not_green)}")
            continue
        tested = job_inputs(run["head_sha"])
        other = sorted(k for k in set(tested) | set(want) if tested.get(k) != want.get(k))
        if other:
            why.append(f"{said} tested other page job inputs than {target}: {', '.join(other[:20])}")
            continue
        return "yes", why + [f"{said} passed {' and '.join(wanted)} on the same page job inputs as {target} (crates, the Rust build files, deploy/ but aws, pilot, pilot-cert, staging and recovery, and the page checks)"]
    return "no", why + [f"neither the pull request that made {target} (with {' and '.join(PAGE_JOBS)}) nor a FULL run on it (with {' and '.join(WALK_JOBS)}) passed on the page job inputs {target} holds; start a FULL run on it (docs/pilot-runbook.md)"]


def main():
    args = sys.argv[1:]
    if args[:1] == ["needs-snapshots"]:
        if len(args) != 3 or not all(SHA.fullmatch(a) for a in args[1:]):
            print("usage: ci_release_evidence.sh needs-snapshots <host's 40-hex commit> <candidate's 40-hex commit>", file=sys.stderr)
            sys.exit(2)
        try:
            said, why = needs_snapshots(args[1], args[2])
        except (ApiError, GitError, KeyError, TypeError, AttributeError, ValueError) as e:
            print(f"FAIL: the snapshot evidence could not be read: {e}", file=sys.stderr)
            sys.exit(2)
        print(f"{said} " + "; ".join(why))
        sys.exit(0)
    if len(args) == 4 and args[0] == "page" and all(SHA.fullmatch(a) for a in args[1:]):
        try:
            stack = os.environ.get("FBX_PILOT_RELEASE", "")
            said, why = page_verdict(args[1], [("exchange", args[2]), ("page", args[3]), ("stack", stack if SHA.fullmatch(stack) else args[2])])
        except (ApiError, GitError, ci_classes.TableError, KeyError, TypeError, AttributeError) as e:
            print(f"FAIL: the page evidence could not be read: {e}", file=sys.stderr)
            sys.exit(2)
        print(f"{said}: " + "; ".join(why))
        sys.exit({"yes": 0, "no": 1, "full": 3}[said])
    if len(args) != 1 or not SHA.fullmatch(args[0]):
        print("usage: ci_release_evidence.sh <40-hex commit sha> | ci_release_evidence.sh page <commit> <exchange's commit> <page's commit> | ci_release_evidence.sh needs-snapshots <host's commit> <candidate's commit>", file=sys.stderr)
        sys.exit(2)
    host = os.environ.get("FBX_PILOT_RELEASE", "")
    try:
        ok, why = verdict(args[0], host if SHA.fullmatch(host) else None)
    except (ApiError, GitError, ci_classes.TableError, KeyError, TypeError, AttributeError) as e:
        print(f"FAIL: the evidence could not be read: {e}", file=sys.stderr)
        sys.exit(2)
    print(("yes: " if ok else "no: ") + "; ".join(why))
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
