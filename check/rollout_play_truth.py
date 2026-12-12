import json
import re
import sys
from pathlib import Path

NAMES = ("HOST_ENV_NAMES", "PHASE_ENV_NAMES", "EXCH_ENV_NAMES")


def value(text, key):
    for line in text.splitlines():
        if line == key or line.startswith(key + " "):
            return line[len(key):].strip()
    return None


def changed_tasks(play):
    names, current = [], None
    for line in play.splitlines():
        m = re.match(r"(TASK|RUNNING HANDLER) \[(.*)\]", line)
        if m:
            current = m.group(2)
        elif current is not None and line.startswith("changed:"):
            if current not in names:
                names.append(current)
    return names


def env_names(text):
    found = set()
    for key in NAMES:
        got = value(text, key)
        if got is not None:
            found |= set(got.split(","))
    return found


def file_shas(text):
    out = {}
    for line in text.splitlines():
        parts = line.split()
        if len(parts) == 3 and parts[0] == "FILE_SHA":
            out[parts[1]] = parts[2]
    return out


def record(outdir, play, before, after):
    out = Path(outdir)
    out.mkdir(parents=True, exist_ok=True)
    (out / "changed-tasks.txt").write_text("\n".join(changed_tasks(play)) + "\n")
    (out / "settings-before.txt").write_text(before)
    (out / "settings-after.txt").write_text(after)


def from_rollout(rollout, outdir):
    rollout = Path(rollout)
    record(outdir, (rollout / "w8.log").read_text(), (rollout / "before" / "settings.txt").read_text(),
           (rollout / "after" / "settings.txt").read_text())


def compare(spec, record_dir):
    record_dir = Path(record_dir)
    problems = []
    tasks = {name for name in (record_dir / "changed-tasks.txt").read_text().splitlines() if name}
    expected = set(spec["expected_changed_tasks"])
    problems += [f"the play changed the task {name!r}, which the input does not list" for name in sorted(tasks - expected)]
    problems += [f"the input lists the task {name!r}, which the play did not change" for name in sorted(expected - tasks)]
    before = (record_dir / "settings-before.txt").read_text()
    after = (record_dir / "settings-after.txt").read_text()
    new = env_names(after) - env_names(before)
    wanted = set(spec["expected_new_settings"])
    problems += [f"the play made the setting {name!r} new, which the input does not list" for name in sorted(new - wanted)]
    problems += [f"the input lists the new setting {name!r}, which the play did not make new" for name in sorted(wanted - new)]
    b, a = file_shas(before), file_shas(after)
    changed = {name for name in set(b) | set(a) if b.get(name) != a.get(name)}
    files = set(spec["expected_changed_files"])
    problems += [f"the play changed {name}, which the input does not list" for name in sorted(changed - files)]
    problems += [f"the input lists {name} changed, which the play did not change" for name in sorted(files - changed)]
    return (1 if problems else 0), ("; ".join(problems) if problems else "ok")


def main():
    if len(sys.argv) == 4 and sys.argv[1] == "compare":
        spec = json.loads(Path(sys.argv[2]).read_text())
        rc, said = compare(spec, sys.argv[3])
        print(said)
        sys.exit(rc)
    if len(sys.argv) == 6 and sys.argv[1] == "record":
        record(sys.argv[2], Path(sys.argv[3]).read_text(), Path(sys.argv[4]).read_text(), Path(sys.argv[5]).read_text())
        print(f"recorded the play's changed tasks and the before and after settings in {sys.argv[2]}")
        return
    if len(sys.argv) == 4 and sys.argv[1] == "from-rollout":
        from_rollout(sys.argv[2], sys.argv[3])
        print(f"recorded the play's changed tasks and the before and after settings in {sys.argv[3]}")
        return
    sys.exit("usage: rollout_play_truth.py compare <input file> <record directory> | record <record directory> <play log> <before settings> <after settings> | from-rollout <rollout directory> <record directory>")


if __name__ == "__main__":
    main()
