import argparse
import json
import shutil
import subprocess
import sys
import time
from datetime import datetime, timezone

NAME = "mainnet_instance_and_volumes_unchanged_and_node_syncing"
PROVEN = (f"in AWS's view i-011bee10bcf21df2a is running, launched before the window, and both volumes keep their one attachment to it from "
          f"before the window; the node's hourly measure line stayed mainnet, synced and rising; both node alarms are OK; no step of this "
          f"rollout targets these ids (pilot_cert_plan.py and play.sh refuse them: T.6, N.4). A change that leaves the node running and "
          f"syncing is not seen")
ACCOUNT = "688090942172"
REGION = "us-east-1"
INSTANCE = "i-011bee10bcf21df2a"
VOLUMES = ("vol-0f0ed20744403daa4", "vol-0c6a3fa453d1ca42c")
MEASURE_GROUP = "fbx-pilot-node-measure"
ALARMS = ("fbx-pilot-node-disk", "fbx-pilot-node-measure-missing")
MEASURE_GAP_S = 5400
BASELINE_S = 10800


def parse_time(text):
    text = str(text).strip()
    if text.isdigit():
        return float(text)
    moment = datetime.fromisoformat(text.replace("Z", "+00:00"))
    if moment.tzinfo is None:
        raise ValueError(f"{text} has no time zone")
    return moment.timestamp()


def window(since=None, baseline=None):
    if (since is None) == (baseline is None):
        raise ValueError("give --since <W0> (after the rollout) or --baseline <W0> (at W0: the 3 h before it), one of them")
    if baseline is not None:
        w0 = parse_time(baseline)
        return w0 - BASELINE_S, w0
    return parse_time(since), None


def window_start(since=None, baseline=None):
    return window(since=since, baseline=baseline)[0]


def instance(answer, since):
    if not isinstance(answer, dict) or answer.get("InstanceId") != INSTANCE:
        return [f"describe-instances answered for {answer.get('InstanceId') if isinstance(answer, dict) else answer!r}, not {INSTANCE}"]
    problems = []
    if (answer.get("State") or {}).get("Name") != "running":
        problems.append(f"{INSTANCE} is {(answer.get('State') or {}).get('Name')}, not running")
    launched = parse_time(answer.get("LaunchTime", ""))
    if launched >= since:
        problems.append(f"{INSTANCE} LaunchTime {answer.get('LaunchTime')} is not before the window's start")
    return problems


def volumes(answer, since):
    by_id = {v.get("VolumeId"): v for v in answer or []}
    if set(by_id) != set(VOLUMES):
        return [f"describe-volumes answered for {sorted(by_id)}, not {sorted(VOLUMES)}"]
    problems = []
    for volume_id in VOLUMES:
        attachments = by_id[volume_id].get("Attachments") or []
        if len(attachments) != 1:
            problems.append(f"{volume_id} has {len(attachments)} attachments, not one")
            continue
        a = attachments[0]
        if a.get("InstanceId") != INSTANCE or a.get("State") != "attached":
            problems.append(f"{volume_id} is {a.get('State')} to {a.get('InstanceId')}, not attached to {INSTANCE}")
        if parse_time(a.get("AttachTime", "")) >= since:
            problems.append(f"{volume_id} was attached at {a.get('AttachTime')}, not before the window's start")
    return problems


def measure(events, since, now):
    lines = []
    for e in events or []:
        try:
            body = json.loads(e["message"])
        except (KeyError, TypeError, ValueError):
            return [f"a measure event is not a JSON line: {str(e)[:120]}"]
        lines.append((e["timestamp"] / 1000, body))
    lines.sort(key=lambda pair: pair[0])
    inside = [(t, body) for t, body in lines if since <= t <= now]
    if not inside:
        return [f"no {MEASURE_GROUP} line since the window's start"]
    problems = []
    marks = [since] + [t for t, _ in inside] + [now]
    gaps = [(b - a, a) for a, b in zip(marks, marks[1:]) if b - a > MEASURE_GAP_S]
    if gaps:
        problems.append(f"{len(gaps)} gaps over {MEASURE_GAP_S} s in {MEASURE_GROUP}, the first {int(gaps[0][0])} s from {int(gaps[0][1])}")
    for t, body in inside:
        if body.get("chain") != "main" or body.get("initialblockdownload") is not False:
            problems.append(f"the line at {int(t)} has chain {body.get('chain')!r} and initialblockdownload {body.get('initialblockdownload')!r}, not main and false")
            break
    blocks = [body.get("blocks") for _, body in inside]
    if not all(isinstance(b, int) for b in blocks):
        problems.append(f"a line has no whole blocks count: {blocks}")
    elif any(b < a for a, b in zip(blocks, blocks[1:])) or blocks[-1] <= blocks[0]:
        problems.append(f"blocks went {blocks[0]} to {blocks[-1]} ({blocks}), not rising")
    return problems


def alarms(answer):
    states = {a.get("AlarmName"): a.get("StateValue") for a in answer or []}
    if set(states) != set(ALARMS):
        return [f"describe-alarms answered for {sorted(states)}, not {sorted(ALARMS)}"]
    return [f"{name} is {states[name]}, not OK" for name in ALARMS if states[name] != "OK"]


def judge(described, volume_answer, events, alarm_answer, since, now):
    problems = []
    for rule in (lambda: instance(described, since), lambda: volumes(volume_answer, since), lambda: measure(events, since, now),
                 lambda: alarms(alarm_answer)):
        try:
            problems += rule()
        except (KeyError, TypeError, ValueError) as e:
            problems.append(f"an answer could not be judged: {type(e).__name__}: {e}")
    return problems


def line(problems):
    return f"FAIL M.1: {'; '.join(problems)}" if problems else f"PASS M.1 {NAME}: {PROVEN}"


def aws(*args):
    r = subprocess.run(["aws", "--region", REGION, *args, "--output", "json"], capture_output=True, text=True, timeout=300, check=False)
    if r.returncode != 0:
        raise RuntimeError(f"aws {' '.join(args[:2])} exited {r.returncode}: {r.stderr.strip()[-300:]}")
    return json.loads(r.stdout or "null")


def main():
    parser = argparse.ArgumentParser(description="M.1 (plan 1zb section 4): AWS reads alone show the mainnet node kept running and syncing since --since.")
    choice = parser.add_mutually_exclusive_group(required=True)
    choice.add_argument("--since", help="after the rollout: the window from W0 to now; W0 in Unix seconds or UTC ISO 8601")
    choice.add_argument("--baseline", help=f"at W0: the window of the {BASELINE_S} s before W0 to now; W0 in Unix seconds or UTC ISO 8601")
    args = parser.parse_args()
    if shutil.which("aws") is None:
        sys.exit("FAIL M.1: aws is required")
    try:
        since, end = window(since=args.since, baseline=args.baseline)
    except ValueError as e:
        sys.exit(f"FAIL M.1: --since {args.since!r} --baseline {args.baseline!r}: {e}")
    try:
        account = aws("sts", "get-caller-identity", "--query", "Account")
        if account != ACCOUNT:
            sys.exit(f"FAIL M.1: these AWS credentials are account {account}, not the pilot's {ACCOUNT}; use AWS_PROFILE=fbx-pilot")
        described = aws("ec2", "describe-instances", "--instance-ids", INSTANCE,
                        "--query", "Reservations[0].Instances[0].{InstanceId:InstanceId,State:State,LaunchTime:LaunchTime}")
        volume_answer = aws("ec2", "describe-volumes", "--volume-ids", *VOLUMES,
                            "--query", "Volumes[].{VolumeId:VolumeId,State:State,Attachments:Attachments}")
        events = aws("logs", "filter-log-events", "--log-group-name", MEASURE_GROUP, "--start-time", str(int((since - MEASURE_GAP_S) * 1000)), *(["--end-time", str(int(end * 1000))] if end is not None else []),
                     "--query", "events[].{timestamp:timestamp,message:message}")
        alarm_answer = aws("cloudwatch", "describe-alarms", "--alarm-names", *ALARMS, "--query", "MetricAlarms[].{AlarmName:AlarmName,StateValue:StateValue}")
    except (RuntimeError, ValueError, subprocess.SubprocessError) as e:
        sys.exit(f"FAIL M.1: {e}")
    said = line(judge(described, volume_answer, events, alarm_answer, since, end if end is not None else time.time()))
    print(said)
    sys.exit(0 if said.startswith("PASS") else 1)


if __name__ == "__main__":
    main()
