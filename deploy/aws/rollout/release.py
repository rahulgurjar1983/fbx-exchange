import re
import subprocess
import sys

FIFTH_IMAGE = "FBX_POSTGRES_IMAGE"
BACKUP_SETTINGS = ("FBX_DATABASE_BACKUP_BUCKET", "FBX_DATABASE_BACKUP_REGION", "FBX_DATABASE_BACKUP_ENDPOINT")
DATA_DIR = "FBX_DATA_DIR"
FIFTH_PATHS = ("deploy/aws/compose.pilot-backup.yaml", "deploy/compose.backup.yaml")
BACKUP_PATHS = ("deploy/aws/ansible/pilot-phase.yml", "deploy/compose.backup.yaml")
DATA_DIR_PATHS = ("deploy/compose.yaml",)
OVERLAYS = ("compose.backup.yaml", "compose.pilot-backup.yaml")
OVERLAY_PATHS = {"compose.backup.yaml": "deploy/compose.backup.yaml",
                 "compose.pilot-backup.yaml": "deploy/aws/compose.pilot-backup.yaml"}
CONDITIONAL = (f"FACT image {FIFTH_IMAGE}=", f"VALUE_HOST {FIFTH_IMAGE}",
               *(f"VALUE_HOST {name}" for name in BACKUP_SETTINGS),
               f"VALUE_EXCH {DATA_DIR}",
               *(f"FILE_SHA {name}" for name in OVERLAYS))


def net_image(root, rev):
    r = subprocess.run(["git", "-C", str(root), "show", f"{rev}:deploy/aws/compose.cert.yaml"],
                       capture_output=True, text=True)
    net = re.search(r"(?m)^  net:\n((?:    [^\n]*\n|\n)*)", r.stdout)
    image = re.search(r"(?m)^    image: (\S+)", net[1]) if net else None
    ref = image[1].strip("\"'") if image else ""
    return ref if re.fullmatch(r"[a-z0-9][a-z0-9./:_-]*@sha256:[0-9a-f]{64}", ref) else None


def release_uses(root, rev, needle, paths):
    r = subprocess.run(["git", "-C", str(root), "grep", "-qF", needle, rev, "--", *paths],
                       capture_output=True, text=True)
    if r.returncode == 0:
        return True
    if r.returncode == 1:
        return False
    return None


def release_has(root, rev, path):
    r = subprocess.run(["git", "-C", str(root), "cat-file", "-e", f"{rev}:{path}"],
                       capture_output=True, text=True)
    if r.returncode == 0:
        return True
    if r.returncode in (1, 128):
        return False
    return None


def release_known(root, rev):
    r = subprocess.run(["git", "-C", str(root), "cat-file", "-e", f"{rev}^{{commit}}"],
                       capture_output=True, text=True)
    return r.returncode == 0


def requirements(root, rev):
    if not release_known(root, rev):
        return {key: None for key in CONDITIONAL}
    fifth = release_uses(root, rev, FIFTH_IMAGE, FIFTH_PATHS)
    found = {f"FACT image {FIFTH_IMAGE}=": fifth, f"VALUE_HOST {FIFTH_IMAGE}": fifth}
    for name in BACKUP_SETTINGS:
        found[f"VALUE_HOST {name}"] = release_uses(root, rev, name, BACKUP_PATHS)
    found[f"VALUE_EXCH {DATA_DIR}"] = release_uses(root, rev, DATA_DIR, DATA_DIR_PATHS)
    for name, path in OVERLAY_PATHS.items():
        found[f"FILE_SHA {name}"] = release_has(root, rev, path)
    return found


if __name__ == "__main__":
    print(net_image(*sys.argv[1:]) or "")
