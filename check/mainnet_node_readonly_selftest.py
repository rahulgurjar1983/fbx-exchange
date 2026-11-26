import copy
import json
import subprocess
import sys
import tempfile
from datetime import datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "check" / "mainnet_node_readonly.py"
ANSWERS = ROOT / "check" / "fixtures" / "mainnet_node_readonly_answers.json"
results = []
FAKE_AWS = r"""#!/bin/sh
echo "aws $*" >> "$FAKE/log"
case "$*" in
  *"sts get-caller-identity"*) echo '"688090942172"' ;;
  *"ec2 describe-instances"*) cat "$FAKE/describe_instances.json" ;;
  *"ec2 describe-volumes"*) cat "$FAKE/describe_volumes.json" ;;
  *"logs filter-log-events"*) cat "$FAKE/filter_log_events.json" ;;
  *"cloudwatch describe-alarms"*) cat "$FAKE/describe_alarms.json" ;;
  *) exit 2 ;;
esac
"""


def main():
    if not CHECK.is_file():
        sys.exit(f"FAIL: {CHECK.relative_to(ROOT)} is missing")
    sys.path.insert(0, str(ROOT / "check"))
    import mainnet_node_readonly as m

    a = json.loads(ANSWERS.read_text())
    now = datetime.fromisoformat(a["recorded_at"].replace("Z", "+00:00")).timestamp()
    first = a["filter_log_events"][0]["timestamp"] / 1000
    since = first - 600
    passed = ("PASS M.1 mainnet_instance_and_volumes_unchanged_and_node_syncing: in AWS's view i-011bee10bcf21df2a is running, launched before "
              "the window, and both volumes keep their one attachment to it from before the window; the node's hourly measure line stayed "
              "mainnet, synced and rising; both node alarms are OK; no step of this rollout targets these ids (pilot_cert_plan.py and play.sh "
              "refuse them: T.6, N.4). A change that leaves the node running and syncing is not seen")

    def run(answers=None, at_since=since, at_now=now):
        answers = answers or a
        return m.line(m.judge(answers["describe_instances"], answers["describe_volumes"], answers["filter_log_events"],
                              answers["describe_alarms"], at_since, at_now))

    def changed(edit):
        answers = copy.deepcopy(a)
        edit(answers)
        return run(answers)

    def event(answers, index, **fields):
        body = json.loads(answers["filter_log_events"][index]["message"])
        body.update(fields)
        answers["filter_log_events"][index]["message"] = json.dumps(body)

    def volume(answers, volume_id):
        return next(v for v in answers["describe_volumes"] if v["VolumeId"] == volume_id)

    launched = datetime.fromisoformat(a["describe_instances"]["LaunchTime"]).timestamp()
    breaks = {
        "the_answer_is_the_running_mainnet_instance": [
            ("another instance's answer", changed(lambda x: x["describe_instances"].update(InstanceId="i-0123456789abcdef0"))),
            ("a stopped instance", changed(lambda x: x["describe_instances"]["State"].update(Name="stopped"))),
        ],
        "launch_time_is_before_the_window": [
            ("a launch after --since", run(at_since=launched - 1)),
        ],
        "both_volumes_keep_their_one_attachment": [
            ("a volume attached after --since", changed(lambda x: volume(x, m.VOLUMES[0])["Attachments"][0].update(AttachTime="2026-11-24T00:00:00+00:00"))),
            ("a detached volume", changed(lambda x: volume(x, m.VOLUMES[1])["Attachments"][0].update(State="detached"))),
            ("a volume on another instance", changed(lambda x: volume(x, m.VOLUMES[1])["Attachments"][0].update(InstanceId="i-0123456789abcdef0"))),
            ("a volume with two attachments", changed(lambda x: volume(x, m.VOLUMES[0])["Attachments"].append(dict(volume(x, m.VOLUMES[0])["Attachments"][0])))),
            ("a volume missing from the answer", changed(lambda x: x.update(describe_volumes=[volume(x, m.VOLUMES[0])]))),
        ],
        "an_hourly_measure_line_across_the_window": [
            ("a missing hour", changed(lambda x: x["filter_log_events"].pop(1) and x["filter_log_events"].pop(1))),
            ("no line near the end", run(at_now=now + m.MEASURE_GAP_S)),
            ("no line near the start", run(at_since=first - m.MEASURE_GAP_S - 1)),
            ("no lines", changed(lambda x: x.update(filter_log_events=[]))),
            ("a line that is not JSON", changed(lambda x: x["filter_log_events"][2].update(message="not json"))),
        ],
        "every_line_is_mainnet_and_synced": [
            ("a testnet4 line", changed(lambda x: event(x, 1, chain="testnet4"))),
            ("a line in initial block download", changed(lambda x: event(x, 2, initialblockdownload=True))),
        ],
        "blocks_rise": [
            ("blocks falling", changed(lambda x: event(x, 2, blocks=977000))),
            ("blocks standing still", changed(lambda x: [event(x, i, blocks=977285) for i in range(len(x["filter_log_events"]))])),
        ],
        "both_node_alarms_are_ok": [
            ("an alarm in ALARM", changed(lambda x: x["describe_alarms"][0].update(StateValue="ALARM"))),
            ("an alarm missing", changed(lambda x: x.update(describe_alarms=x["describe_alarms"][1:]))),
            ("an alarm with no data", changed(lambda x: x["describe_alarms"][1].update(StateValue="INSUFFICIENT_DATA"))),
        ],
    }
    got = run()
    results.append(("recorded_answers_pass", [] if got == passed else [f"spike 17's answers give {got!r}, not {passed!r}"]))
    for name, cases in breaks.items():
        problems = [f"{what} gives {said!r}, not a FAIL M.1 line" for what, said in cases if not said.startswith("FAIL M.1: ")]
        results.append((name, problems))
    if m.parse_time("2026-11-23T18:00:00Z") != m.parse_time("1795456800"):
        results.append(("since_takes_iso_or_unix", ["--since 2026-11-23T18:00:00Z and 1795456800 differ"]))

    baseline = []
    w0 = int(a["filter_log_events"][-1]["timestamp"] / 1000) + 60
    start = getattr(m, "window_start", None)
    if start is None:
        baseline.append("mainnet_node_readonly.py has no window_start: --baseline <W0> is not built")
    else:
        if start(baseline=str(int(w0))) != w0 - 10800:
            baseline.append(f"--baseline {int(w0)} starts at {start(baseline=str(int(w0)))}, not the 3 h (10800 s) before W0")
        said = run(at_since=start(baseline=str(int(w0))), at_now=w0)
        if said != passed:
            baseline.append(f"the recorded answers judged as a baseline just after the last line give {said!r}, not the PASS line")
        said = run(at_since=start(since=str(int(w0))), at_now=w0)
        if not said.startswith("FAIL M.1: no fbx-pilot-node-measure line since the window's start"):
            baseline.append(f"--since W0 at W0 gives {said!r}, not the empty-window FAIL the rollout saw")
        for kwargs in ({}, {"since": "1", "baseline": "1"}):
            try:
                start(**kwargs)
                baseline.append(f"window_start({kwargs}) did not refuse: --since and --baseline are one or the other")
            except ValueError:
                pass
    for argv in (["--baseline", "2026-11-26T06:59:16Z", "--since", "2026-11-26T06:59:16Z"], []):
        r = subprocess.run([sys.executable, "-I", str(CHECK), *argv], capture_output=True, text=True, timeout=60, env={"PATH": "/nonexistent"})
        if r.returncode == 0 or "--since" not in r.stderr or "--baseline" not in r.stderr:
            baseline.append(f"mainnet_node_readonly.py {' '.join(argv) or '(no window)'} exited {r.returncode} without naming --since and --baseline: {r.stderr.strip()[-200:]}")
    results.append(("baseline_window_is_the_3_h_before_w0", baseline))

    ends = []
    window = getattr(m, "window", None)
    if window is None:
        ends.append("mainnet_node_readonly.py has no window(): the baseline's end is not W0")
    else:
        mid = int(a["filter_log_events"][2]["timestamp"] / 1000) + 60
        if window(baseline=str(mid)) != (mid - 10800, mid):
            ends.append(f"window(baseline={mid}) is {window(baseline=str(mid))}, not ({mid - 10800}, {mid})")
        if window(since=str(mid))[1] is not None:
            ends.append("window(since=...) has an end; after W11 the window runs to now")
        later = copy.deepcopy(a)
        event(later, 3, blocks=977000)
        start_, end_ = window(baseline=str(mid))
        said = m.line(m.judge(later["describe_instances"], later["describe_volumes"], later["filter_log_events"], later["describe_alarms"], start_, end_))
        if said != passed:
            ends.append(f"a falling line after W0 changed the baseline's verdict: {said!r}")
        late = m.line(m.judge(a["describe_instances"], a["describe_volumes"], a["filter_log_events"][:1] + a["filter_log_events"][3:], a["describe_alarms"],
                              *window(baseline=str(mid))))
        if not late.startswith("FAIL M.1"):
            ends.append(f"a baseline whose lines before W0 are too few passed on a line after W0: {late!r}")
    with tempfile.TemporaryDirectory() as tmp:
        fake = Path(tmp)
        for key in ("describe_instances", "describe_volumes", "filter_log_events", "describe_alarms"):
            (fake / f"{key}.json").write_text(json.dumps(a[key]))
        (fake / "aws").write_text(FAKE_AWS)
        (fake / "aws").chmod(0o755)
        w0 = int(a["filter_log_events"][-1]["timestamp"] / 1000) + 60
        r = subprocess.run([sys.executable, "-I", str(CHECK), "--baseline", str(w0)], capture_output=True, text=True, timeout=60,
                           env={"PATH": f"{fake}:/usr/bin:/bin", "FAKE": str(fake)})
        asked = (fake / "log").read_text() if (fake / "log").exists() else ""
        want = f"--start-time {(w0 - 10800 - 5400) * 1000} --end-time {w0 * 1000}"
        if r.returncode != 0 or r.stdout.strip() != passed:
            ends.append(f"mainnet_node_readonly.py --baseline {w0} on the recorded answers exited {r.returncode}: {(r.stdout + r.stderr).strip()[-300:]}")
        if want not in asked:
            ends.append(f"--baseline {w0} did not ask filter-log-events for {want}: {asked.strip()[-400:]}")
    results.append(("baseline_window_ends_at_w0_through_the_cli", ends))

    failed = 0
    for name, problems in results:
        if problems:
            failed += 1
            print(f"FAIL M.1 {name} self-test: {'; '.join(problems)}")
        else:
            print(f"PASS M.1 {name} self-test")
    if failed:
        sys.exit(1)


if __name__ == "__main__":
    main()
