import copy
import importlib.util
import json
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ENCODER = HERE / "snapshot_encoding_5.py"
ENCODER_4 = HERE / "snapshot_encoding_4.py"
FIXTURES = {
    "open": ("snapshot_encoding_5_open_state.json", "snapshot_encoding_5_open.hex"),
    "sealed": ("snapshot_encoding_5_sealed_state.json", "snapshot_encoding_5_sealed.hex"),
    "rotation": ("snapshot_encoding_5_rotation_state.json", "snapshot_encoding_5_rotation.hex"),
    "switch": ("snapshot_encoding_5_switch_state.json", "snapshot_encoding_5_switch.hex"),
}


def load(name):
    return json.loads((HERE / name).read_text())


def run(encoder, state, out):
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as f:
        json.dump(state, f)
    return subprocess.run([sys.executable, "-I", str(encoder), f.name, str(out)], capture_output=True, text=True)


def batches(state):
    return [k for k, _ in state["book"]["batches"]]


def engine(state):
    return state["book"]["engine"]


def refused(encoder, state, out, fragment):
    r = run(encoder, state, out)
    if "Traceback" in r.stderr:
        return f"the encoder crashed: {r.stderr.strip().splitlines()[-1]}"
    if r.returncode == 0:
        return "taken"
    if fragment not in r.stdout:
        return f"refused, but not by the check naming {fragment!r}: {r.stdout.strip()}"
    return None


def taken(encoder, state, out):
    r = run(encoder, state, out)
    if r.returncode != 0:
        return f"refused: {r.stdout.strip()}"
    return None


def main():
    spec = importlib.util.spec_from_file_location("snapshot_encoding_5", ENCODER)
    spec.loader.exec_module(importlib.util.module_from_spec(spec))
    failures = []
    states = {name: load(files[0]) for name, files in FIXTURES.items()}
    with tempfile.TemporaryDirectory() as work:
        out = Path(work) / "out.hex"
        for name, (state_file, hex_file) in FIXTURES.items():
            r = run(ENCODER, states[name], out)
            expected = (HERE / hex_file).read_text()
            if r.returncode != 0 or out.read_text() != expected:
                failures.append(f"the {name} fixture does not encode to the committed {hex_file}: {r.stdout.strip()}")
        rotation = states["rotation"]
        if engine(rotation)["live"]:
            failures.append("the rotation fixture has open orders, so it does not show a rotation reference kept alone")
        if batches(rotation) != sorted({b for _, b in engine(rotation)["rotation"]}):
            failures.append(f"the rotation fixture keeps {batches(rotation)}, not exactly its rotation references")
        open_batches = sorted({o["open"]["batch"] for _, o in engine(states["open"])["live"] if o["open"]["batch"] is not None})
        if not all(b in batches(states["open"]) for b in open_batches):
            failures.append(f"the open fixture keeps {batches(states['open'])}, not its open orders' batches {open_batches}")
        extra = copy.deepcopy(states["open"])
        first = extra["book"]["batches"][0][1]
        extra["book"]["batches"].insert(1, [20, {"gen": first["gen"], "seq": 20}])
        r = run(ENCODER, extra, out)
        if r.returncode != 0 or out.read_text() != (HERE / FIXTURES["open"][1]).read_text():
            failures.append(f"a batch outside K changes the open bytes: {r.stdout.strip()}")

        invalid = copy.deepcopy(states["open"])
        first = invalid["book"]["batches"][0][1]
        invalid["book"]["batches"].insert(1, [20, {"gen": first["gen"], "seq": 21}])
        outcome = refused(ENCODER, invalid, out, "is not at seq")
        if outcome:
            failures.append(f"the encoder takes an invalid batch outside K: {outcome}")

        open_dropped = copy.deepcopy(states["open"])
        live_batch = next(o["open"]["batch"] for _, o in engine(open_dropped)["live"] if o["open"]["batch"] is not None)
        open_dropped["book"]["batches"] = [b for b in open_dropped["book"]["batches"] if b[0] != live_batch]
        sealed_dropped = copy.deepcopy(states["sealed"])
        sealed_batch = engine(sealed_dropped)["sealed"]["batch"]
        sealed_dropped["book"]["batches"] = [b for b in sealed_dropped["book"]["batches"] if b[0] != sealed_batch]
        rotation_dropped = copy.deepcopy(states["rotation"])
        rotation_ref = engine(rotation_dropped)["rotation"][0][1]
        rotation_dropped["book"]["batches"] = [b for b in rotation_dropped["book"]["batches"] if b[0] != rotation_ref]
        gone_relaxed = copy.deepcopy(states["open"])
        gone_relaxed["book"]["engine"]["gone"][0][1][2] = 36
        answer_relaxed = copy.deepcopy(gone_relaxed)
        answer_relaxed["book"]["engine"]["accounts"][0][1]["answers"][0][1]["batch"] = 37

        for name, state, fragment in [
            ("a live order's batch dropped", open_dropped, "has no batches entry"),
            ("the sealed batch dropped", sealed_dropped, "has no batches entry"),
            ("a rotation reference dropped with no open orders", rotation_dropped, "has no batches entry"),
        ]:
            outcome = refused(ENCODER, state, out, fragment)
            if outcome:
                failures.append(f"the encoder takes a state with {name}: {outcome}")
        for name, state in [("a gone batch is not required", gone_relaxed), ("an answer's batch is not required", answer_relaxed)]:
            outcome = taken(ENCODER, state, out)
            if outcome:
                failures.append(f"the encoder refuses {name}: {outcome}")

        four = run(ENCODER_4, load("snapshot_encoding_4_state.json"), out)
        if four.returncode != 0 or out.read_text() != (HERE / "snapshot_encoding_4.hex").read_text():
            failures.append(f"the encoding-4 fixture is no longer byte-identical: {four.stdout.strip()}")
    for failure in failures:
        print(f"FAIL: {failure}")
    if failures:
        return 1
    print(f"PASS: the {len(FIXTURES)} encoding-5 fixtures encode to their fixed bytes; open, sealed and rotation references are kept; gone and answer batches may be absent")
    return 0


if __name__ == "__main__":
    sys.exit(main())
