import argparse
import contextlib
import datetime
import hashlib
import io
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import ed25519_rfc8032
import journal_lines as jl

FORMAT = "%Y-%m-%dT%H:%M:%S.%fZ"
STARTS = ("launch", "format_upgrade", "region_loss_recovery")


def instant(text):
    return datetime.datetime.strptime(text, FORMAT).replace(tzinfo=datetime.timezone.utc)


def stamp(moment):
    return moment.astimezone(datetime.timezone.utc).strftime(FORMAT)


def canonical(record):
    return jl.canonical(record)


def records_of(doc):
    return [json.loads(item["line"]) for item in doc["journals"][0]["lines"]]


def same_days(times):
    return [times[i].date() == times[j].date() for i in range(len(times)) for j in range(i + 1, len(times))]


def launch_for(doc, loaded, start):
    times = [instant(record["time"]) for record in records_of(doc)]
    base = start.replace(microsecond=0) - (times[loaded - 1] - times[0])
    wanted = same_days(times)
    for minutes in range(24 * 60):
        launch = base - datetime.timedelta(minutes=minutes)
        shift = launch - times[0]
        if same_days([t + shift for t in times]) == wanted:
            return launch
    raise ValueError("no launch keeps the vector's records on the same UTC days")


def shifted(value, shift):
    if isinstance(value, dict):
        return {k: shifted(v, shift) for k, v in value.items()}
    if isinstance(value, list):
        return [shifted(v, shift) for v in value]
    if isinstance(value, str) and jl.TIME.fullmatch(value):
        return stamp(instant(value) + shift)
    return value


def signers(doc):
    keys = {}
    for secret in doc["operator_secrets"]:
        seed = bytes.fromhex(secret)
        keys[ed25519_rfc8032.secret_to_public(seed).hex()] = seed
    return keys


def resign(record, launch_hash, keys):
    body = record["body"]
    sigs = body.get("operators") if isinstance(body, dict) else None
    if not (isinstance(sigs, list) and sigs and all(isinstance(s, dict) for s in sigs)):
        return record
    tag = dict(jl.MAINNET_TAGS, **jl.ZR_TAGS)[record["kind"]]
    seat = record["account"].encode() if record["kind"] == "deposit_address" and isinstance(record["account"], str) else b""
    unsigned = {k: v for k, v in body.items() if k != "operators"}
    message = tag + launch_hash.encode() + record["gen"].encode() + seat + canonical(unsigned).encode()
    body["operators"] = [{"operator": s["operator"], "signature": ed25519_rfc8032.sign(keys[s["operator"]], message).hex()} for s in sigs]
    return record


def retime(doc, launch):
    keys = signers(doc)
    records = records_of(doc)
    shift = launch - instant(records[0]["time"])
    lines = []
    hashes = {}
    launch_hash = None
    for record in records:
        record = shifted(record, shift)
        if lines and record["kind"] not in STARTS and record["seq"] > 1:
            record["prev"] = lines[-1]["hash"]
        if record["kind"] == "region_loss_recovery":
            parent = hashes[(record["body"]["parent_gen"], record["body"]["parent_seq"])]
            record["prev"] = record["body"]["parent_hash"] = parent
        if record["kind"] != "launch":
            record = resign(record, launch_hash, keys)
        line = canonical(record)
        digest = hashlib.sha256(line.encode()).hexdigest()
        if record["kind"] == "launch":
            launch_hash = digest
        lines.append({"line": line, "hash": digest})
        hashes[(record["gen"], record["seq"])] = digest
    journal = dict(doc["journals"][0], lines=lines)
    return {**doc, "journals": [journal]}


def main():
    parser = argparse.ArgumentParser(description="Write the mainnet vector re-timed to launch just before a run, re-chained and re-signed with its own test operator keys.")
    parser.add_argument("--start", required=True, help="the run's start, UTC, as 2026-12-11T12:00:00.000000Z")
    parser.add_argument("--loaded", required=True, type=int, help="how many of its first records the run loads")
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--vector", type=Path, default=jl.LINES_MAINNET)
    args = parser.parse_args()
    doc = json.loads(args.vector.read_text())
    launch = launch_for(doc, args.loaded, instant(args.start))
    made = retime(doc, launch)
    text = json.dumps(made, indent=1, sort_keys=True) + "\n"
    args.out.write_text(text)
    with contextlib.redirect_stdout(io.StringIO()) as said:
        fails = jl.check_mainnet(args.out)
    if fails:
        sys.exit(f"the journal oracle refused {args.out}: {fails} failed\n{said.getvalue()[-2000:]}")
    print(f"launch {stamp(launch)} for a run starting {args.start}, {args.loaded} records loaded, last at {records_of(made)[args.loaded - 1]['time']}")
    print(f"sha256 {hashlib.sha256(text.encode()).hexdigest()} {args.out}")
    print(f"vector sha256 {hashlib.sha256(args.vector.read_bytes()).hexdigest()} {args.vector}")


if __name__ == "__main__":
    main()
