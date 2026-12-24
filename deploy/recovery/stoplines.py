import re
from pathlib import Path

FIXTURE = "fbx-recover-at"


class StopLine(Exception):
    pass


def stop_unless(ok, why):
    if not ok:
        raise StopLine(why)


def restored(rc, said):
    stop_unless(rc == 0 and "restore command end: completed successfully" in said and "restored into" in said,
                f"R4: the database restore did not report success (exit {rc}): {said[-300:]}")


def promoted(in_recovery, head_rc, head):
    stop_unless(in_recovery == "f" and head_rc == 0 and head.isdigit(),
                f"R5: PostgreSQL is in recovery ({in_recovery}) or the restored cluster holds no journal ({head_rc} {head!r})")


def level(rc, head, h_archive):
    stop_unless(rc == 0 and head is not None and head == h_archive,
                f"R6: catch-up exit {rc}, head {head} is not the archive's {h_archive}")


def verified(rc, result, expected_head):
    head = result.get("head")
    records = result.get("records")
    segments = result.get("segments")
    limit = result.get("limit")
    stop_unless(rc == 0 and head and (expected_head is None or head == expected_head)
                and all(isinstance(n, int) for n in (records, segments, limit))
                and 0 <= segments <= records <= limit == 350_000,
                f"R7: verification failed or disagreed with R6 (exit {rc}): {result}")


def keys_and_sessions(suspended_rc, suspended, sessions_rc, sessions):
    count = suspended.get("suspended")
    stop_unless(suspended_rc == 0 and isinstance(count, int) and count >= 0, "R8: key suspension failed")
    stop_unless(sessions_rc == 0 and sessions == "0", "R8: sessions were not all ended")


def owners_proved(rc, stdout, lost_expected=None):
    lost = sorted(re.findall(r"^lost-owner (\S+) ", stdout, re.M))
    stop_unless(rc == 0 and re.search(r"^PASS ", stdout, re.M), f"R8: prove-accounts refused (exit {rc}): {stdout[-400:]}")
    if lost_expected is not None:
        stop_unless(lost == sorted(lost_expected), f"R8: lost owners {lost}, expected exactly {sorted(lost_expected)}")


def fixture_calls(directory):
    here = Path(__file__).resolve()
    return sorted(p.name for p in Path(directory).iterdir()
                  if p.is_file() and p.resolve() != here and FIXTURE.encode() in p.read_bytes())


def fixture_files(names):
    return sorted(n for n in names if n.rstrip("/").rsplit("/", 1)[-1] == FIXTURE)


def no_fixture(directory, image, names):
    calls = fixture_calls(directory)
    stop_unless(not calls, f"the recovery scripts {calls} name {FIXTURE}, a test fixture that is never part of a recovery")
    held = fixture_files(names)
    stop_unless(not held, f"the exchange image {image} holds {held}: {FIXTURE} is a test fixture and never ships")
