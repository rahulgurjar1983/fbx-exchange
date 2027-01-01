import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from release import CONDITIONAL, requirements

ROOT = Path(__file__).resolve().parents[3]
RUNNING = json.loads((Path(__file__).resolve().parent / "running.json").read_text())
VALUE = {"FACT image FBX_EXCHANGE_IMAGE=", "FACT image FBX_MINIO_IMAGE=", "FACT image FBX_CHRONY_IMAGE=", "FACT image FBX_FRONT_IMAGE=",
         "FACT image FBX_POSTGRES_IMAGE=", "UNIT_EXECSTART", "VALUE_HOST FBX_POSTGRES_IMAGE", "VALUE_HOST FBX_DATABASE_BACKUP_BUCKET",
         "VALUE_HOST FBX_DATABASE_BACKUP_REGION", "VALUE_HOST FBX_DATABASE_BACKUP_ENDPOINT", "VALUE_EXCH FBX_DATA_DIR",
         "FILE_SHA compose.backup.yaml", "FILE_SHA compose.pilot-backup.yaml", "FILE_SHA fbx-pilot.service"}
REQUIRED = {
    "facts": ["FACT exchange_id", "FACT exchange_observed", "FACT exchange_restarts", "FACT exchange_started", "FACT exchange_config", "FACT started fbx-postgres-1", "FACT started fbx-kratos-1", "FACT watch_done", "FACT listeners", "FACT listen_settings", "FACT open_registration", "FACT compressed_snapshots",
              "FACT lease", "FACT journal_rules", "FACT ambiguous_not_paid", "FACT identity_migrations", "FACT exchange_listening", "FACT migrations_applied", "FACT sqlstate_25p04",
              "FACT image FBX_EXCHANGE_IMAGE=", "FACT image FBX_MINIO_IMAGE=", "FACT image FBX_CHRONY_IMAGE=", "FACT image FBX_FRONT_IMAGE=",
              "FACT image FBX_POSTGRES_IMAGE=",
              *[f"FACT running {name}" for name in RUNNING]],
    "disk": ["DISK_AVAIL_KB"],
    "feedback-count": ["FEEDBACK_UNLISTED"],
    "settings": ["HOST_ENV_NAMES", "PHASE_ENV_NAMES", "EXCH_ENV_NAMES", "SET FBX_HOLDER", "SET FBX_LEASE_MS", "SET FBX_LAUNCH_TERMS", "SET FBX_FEED_URL",
                 "SET FBX_OPEN_REGISTRATION", "SET FBX_ACCOUNT_OPEN_MAX", "SET FBX_BOOK_OPEN_MAX", "VALUE FBX_ACCOUNT_OPEN_MAX", "VALUE FBX_BOOK_OPEN_MAX",
                 "SET FBX_ACCOUNT_ORDER_MAX", "SET FBX_ORDER_WINDOW", "VALUE FBX_ACCOUNT_ORDER_MAX", "VALUE FBX_ORDER_WINDOW",
                 "SET FBX_COMPRESSED_SNAPSHOTS", "VALUE FBX_COMPRESSED_SNAPSHOTS",
                 "SET FBX_POSTGRES_IMAGE", "SET FBX_DATABASE_BACKUP_BUCKET", "SET FBX_DATABASE_BACKUP_REGION", "SET FBX_DATABASE_BACKUP_ENDPOINT", "SET FBX_DATA_DIR",
                 "VALUE_HOST FBX_POSTGRES_IMAGE", "VALUE_HOST FBX_DATABASE_BACKUP_BUCKET", "VALUE_HOST FBX_DATABASE_BACKUP_REGION",
                 "VALUE_HOST FBX_DATABASE_BACKUP_ENDPOINT", "VALUE_EXCH FBX_DATA_DIR", "UNIT_EXECSTART",
                 "FILE_SHA Caddyfile.pilot", "FILE_SHA compose.yaml", "FILE_SHA compose.identity.yaml",
                 "FILE_SHA compose.invites.yaml", "FILE_SHA compose.cert.yaml", "FILE_SHA compose.pilot.yaml", "FILE_SHA compose.pilot-identity.yaml",
                 "FILE_SHA compose.backup.yaml", "FILE_SHA compose.pilot-backup.yaml", "FILE_SHA fbx-pilot.service",
                 "FILE_SHA kratos.yml", "FILE_SHA invites", "DROPINS", "LEASE"],
    "snapshots": ["HEAD", "NEWEST_SNAPSHOT", "EXCH", "EXCH_LOG_LINES"],
    "sessions": ["NOW", "KRATOS_SESSIONS", "KRATOS_IDENTITIES", "KRATOS", "KRATOS_YML"],
    "pgstate": ["J_HEAD", "SNAPSHOT_SEQ", "LEASE", "STAT", "PG_START", "REFINERY", "EXCH"],
    "record": ["J_HEAD", "J_GEN", "SEG", "WALK", "REFINERY", "KRATOS_IDENTITIES", "KEYSTORE_ACCOUNTS", "JOURNAL_ACCOUNTS_OPENED", "OPEN_GTC_ORDERS",
               "TESTER_ACCOUNTS_WITH_OPEN_ORDERS", "KRATOS_SESSIONS", "EXCH", "UNIT"],
    "chain": ["CHAIN"],
    "backup": ["BACKUP_PLAN", "BACKUP_TOOLS", "BACKUP_PRECHECK"],
}


def value(lines, key):
    for ln in lines:
        if key.endswith("="):
            if ln.startswith(key):
                return ln[len(key):].strip()
        elif ln == key or ln.startswith(key + " "):
            return ln[len(key):].strip()
    return None


def placed(lines, key):
    v = value(lines, key)
    return v is not None and v not in ("", "0", "-")


def main():
    args = sys.argv[1:]
    if not args or args[0] not in REQUIRED or (len(args) != 1 and (len(args) != 3 or args[1] != "--release")):
        sys.exit(f"usage: required.py <{'|'.join(REQUIRED)}> [--release <commit>] < output")
    marks = requirements(ROOT, args[2]) if len(args) == 3 else None
    lines = sys.stdin.read().splitlines()
    problems = []
    if lines[-1:] != ["DONE"]:
        problems.append("the last line is not DONE")
    for key in REQUIRED[args[0]]:
        if marks is not None and key in CONDITIONAL and marks.get(key) is False and not placed(lines, key):
            continue
        v = value(lines, key)
        if v is None:
            problems.append(f"{key} is missing")
        elif not v:
            problems.append(f"{key} is empty")
        elif key in VALUE and v in ("0", "-"):
            problems.append(f"{key} is {v!r}, not a value")
    if args[0] == "backup" and "BACKUP_PRECHECK ok" not in lines:
        problems.append("BACKUP_PRECHECK is not ok")
    print("; ".join(problems) if problems else "ok")
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()
