import copy
import json
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE))
import rollout_play_truth as truth

INPUT = ROOT / "deploy" / "aws" / "rollout" / "inputs" / "p14-20261213.json"
SAMPLE = HERE / "fixtures" / "rollout-play"
fails = []
total = 0


def need(ok, what):
    global total
    total += 1
    if not ok:
        fails.append(what)


def compared(spec_dir, says):
    rc, said = truth.compare(json.loads(INPUT.read_text()), spec_dir)
    need(rc != 0 and says in said, f"{spec_dir.name}: {said}")


def edit_tasks(record, change):
    path = record / "changed-tasks.txt"
    path.write_text(change(path.read_text()))


def main():
    spec = json.loads(INPUT.read_text())
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        truth.from_rollout(SAMPLE, tmp / "sample")
        rc, said = truth.compare(spec, tmp / "sample")
        need(rc == 0, f"the p14 input should match the recorded play: {said}")
        truth.from_rollout(SAMPLE, tmp / "rollout")
        rc, said = truth.compare(spec, tmp / "rollout")
        need(rc == 0, f"the record taken from a rollout directory should match the same play: {said}")
        truth.record(tmp / "record", (SAMPLE / "w8.log").read_text(), (SAMPLE / "before" / "settings.txt").read_text(),
                     (SAMPLE / "after" / "settings.txt").read_text())
        rc, said = truth.compare(spec, tmp / "record")
        need(rc == 0, f"the record written from the play log and the two settings files should match: {said}")
        custody = tmp / "custody"
        truth.from_rollout(SAMPLE, custody)
        edit_tasks(custody, lambda t: t.replace("\n", "\nThe custody listeners' settings\n", 1))
        compared(custody, "The custody listeners' settings")
        missing = tmp / "missing-task"
        truth.from_rollout(SAMPLE, missing)
        edit_tasks(missing, lambda t: t.replace("The stack's files\n", ""))
        compared(missing, "The stack's files")
        extra = tmp / "extra-task"
        truth.from_rollout(SAMPLE, extra)
        edit_tasks(extra, lambda t: t + "A task the input never heard of\n")
        compared(extra, "A task the input never heard of")
        setting = tmp / "extra-setting"
        truth.from_rollout(SAMPLE, setting)
        path = setting / "settings-after.txt"
        path.write_text(path.read_text().replace("EXCH_ENV_NAMES FBX_A,FBX_B,FBX_DATA_DIR,FBX_LISTEN", "EXCH_ENV_NAMES FBX_A,FBX_B,FBX_DATA_DIR,FBX_LISTEN,FBX_SOMETHING_NEW"))
        compared(setting, "FBX_SOMETHING_NEW")
        absent = tmp / "missing-setting"
        truth.from_rollout(SAMPLE, absent)
        path = absent / "settings-after.txt"
        path.write_text(path.read_text().replace(",FBX_DATA_DIR", ""))
        compared(absent, "FBX_DATA_DIR")
        file = tmp / "extra-file"
        truth.from_rollout(SAMPLE, file)
        path = file / "settings-after.txt"
        path.write_text(path.read_text().replace("FILE_SHA compose.identity.yaml 2222222222222222", "FILE_SHA compose.identity.yaml 2222222222222223"))
        compared(file, "compose.identity.yaml")
        same = tmp / "same-file"
        truth.from_rollout(SAMPLE, same)
        path = same / "settings-after.txt"
        path.write_text(path.read_text().replace("FILE_SHA compose.pilot.yaml 6666666666666666", "FILE_SHA compose.pilot.yaml 5555555555555555"))
        compared(same, "compose.pilot.yaml")
        other = copy.deepcopy(spec)
        other["expected_changed_tasks"] = other["expected_changed_tasks"][:-1]
        rc, said = truth.compare(other, tmp / "sample")
        need(rc != 0 and spec["expected_changed_tasks"][-1] in said, f"an input that omits a changed task should fail naming it: {said}")
    if fails:
        print(f"FAIL: {len(fails)} of {total} cases failed")
        for why in fails:
            print(f"  {why}")
        sys.exit(1)
    print(f"PASS: the recorded play's changed tasks, new settings and changed files match the p14 input, and each missing or extra one fails ({total} cases)")


if __name__ == "__main__":
    main()
