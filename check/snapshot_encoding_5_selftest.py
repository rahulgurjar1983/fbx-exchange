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
    "ambiguous": ("snapshot_encoding_5_ambiguous_state.json", "snapshot_encoding_5_ambiguous.hex"),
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

        ambiguous = states["ambiguous"]
        if [x[3]["state_before"] for x in ambiguous["pilot"]["executions"]] != ["ambiguous"]:
            failures.append("the ambiguous fixture does not hold one failed execution that found its withdrawal ambiguous (plan 1zzc)")
        requested = copy.deepcopy(ambiguous)
        requested["pilot"]["executions"][0][3]["state_before"] = "requested"
        outcome = refused(ENCODER, requested, out, "execution state_before")
        if outcome:
            failures.append(f"the encoder takes an execution whose state_before is requested: {outcome}")

        switches = load("snapshot_encoding_4_kill_switches_state.json")
        switches["format"] = 5
        outcome = taken(ENCODER, switches, out)
        if outcome:
            failures.append(f"the encoder refuses plan 1zt's kill-switch state: {outcome}")
        for key in ("kill_switches", "switch_nonces", "held", "certification_profile"):
            dropped = copy.deepcopy(switches)
            dropped["pilot"].pop(key)
            outcome = refused(ENCODER, dropped, out, "pilot: keys")
            if outcome:
                failures.append(f"the encoder takes a pilot map without {key}: {outcome}")
        omitted = copy.deepcopy(switches)
        omitted["pilot"]["kill_switches"]["withdrawals_stop"] = None
        outcome = refused(ENCODER, omitted, out, "switch_nonces: the stops are not the resumes plus the active stops")
        if outcome:
            failures.append(f"the encoder takes a pilot map that omits an active stop: {outcome}")
        pilot = load("snapshot_encoding_4_mainnet_state.json")
        pilot["format"] = 5
        outcome = taken(ENCODER, pilot, out)
        if outcome:
            failures.append(f"the encoder refuses a pilot map with plan 1zs's group: {outcome}")
        shared = load("snapshot_encoding_4_rehearsal_house_state.json")
        shared["format"] = 5
        op = dict(shared["pilot"]["house_operations"])[69]
        attempts = dict(op["attempts"])
        attempts[2]["txid"] = attempts[3]["txid"]
        next(a for a in shared["pilot"]["authorizations"] if a[0] == 69 and a[1] == 2)[2]["inputs_or_nonce"] = 9
        next(e for e in shared["pilot"]["sender_nonces"] if e[1] == "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266")[2] = 9
        outcome = taken(ENCODER, shared, out)
        if outcome:
            failures.append(f"a spender txid two attempts share does not name the lower-numbered attempt: {outcome}")
        def wallet(state):
            return state["pilot"]["owner_wallets"][1][2]
        def spec_1m_pins(state):
            for entry in state["limits"]:
                if entry[0] in ("BTC", "USDT"):
                    entry[2:] = [50_000, 40_000, 50_000] if entry[0] == "BTC" else [50_000_000] * 3
            state["pilot"].update(deposit_day=[], deposit_daily=[])
        def spec_1m(state):
            for k in ("deposit_day", "deposit_daily"):
                state["pilot"].pop(k)
            for _, _, a in state["pilot"]["authorizations"]:
                a.pop("time")
                a.pop("time_high")
            for _, _, w in state["pilot"]["owner_wallets"]:
                w.pop("time_high")
        for name, change, fragment in [
            ("spec 1m's pilot map without plan 1zs's group", spec_1m, "pilot: keys"),
            ("a pilot map without plan 1zr's four, the form before merge B", lambda s: [s["pilot"].pop(k) for k in ("house_operations", "executions", "indices", "sender_nonces")], "pilot: keys"),
            ("an authorization without its time_high", lambda s: s["pilot"]["authorizations"][0][2].pop("time_high"), "authorization: keys"),
            ("a wallet without its time_high", lambda s: wallet(s).pop("time_high"), "owner wallet: keys"),
            ("a pending wallet whose time_high reaches its active_at", lambda s: wallet(s).update(state="pending", time_high=wallet(s)["active_at"]), "a pending wallet's time_high reaches its active_at"),
            ("an active wallet whose time_high is before its active_at", lambda s: wallet(s).update(time_high=wallet(s)["active_at"] - 1), "an active wallet's time_high is before its active_at"),
            ("an authorization's time_high above the journal's clock_high", lambda s: s["pilot"]["authorizations"][0][2].update(time_high=s["pilot"]["clock_high"] + 1), "above the journal's clock_high"),
            ("a pilot map without clock_high", lambda s: s["pilot"].pop("clock_high"), "pilot: keys"),
            ("a null clock_high", lambda s: s["pilot"].update(clock_high=None), "time: None is not"),
            ("a deposit_day for BTC alone", lambda s: s["pilot"].update(deposit_day=[["BTC", 180000]]), "deposit_day: not exactly BTC and USDT"),
            ("spec 1m's pins with an empty deposit_day", spec_1m_pins, "deposit_day: not exactly BTC and USDT"),
        ]:
            planted = copy.deepcopy(pilot)
            change(planted)
            outcome = refused(ENCODER, planted, out, fragment)
            if outcome:
                failures.append(f"the encoder takes a pilot map with {name}: {outcome}")

        selftest_4 = importlib.util.spec_from_file_location("snapshot_encoding_4_selftest", HERE / "snapshot_encoding_4_selftest.py")
        changes = importlib.util.module_from_spec(selftest_4)
        selftest_4.loader.exec_module(changes)
        rehearsal = load("snapshot_encoding_4_rehearsal_state.json")
        rehearsal["format"] = 5
        outcome = taken(ENCODER, rehearsal, out)
        if outcome:
            failures.append(f"the encoder refuses the rehearsal state in encoding 5: {outcome}")
        for name, (change, fragment) in changes.rehearsal_changes().items():
            planted = copy.deepcopy(rehearsal)
            change(planted)
            outcome = taken(ENCODER, planted, out) if fragment is None else refused(ENCODER, planted, out, fragment)
            if outcome:
                failures.append(f"rehearsal {name}: {outcome}")

        for fixture in changes.ZR_FIXTURES:
            state = changes.zr_state(fixture)
            state["format"] = 5
            outcome = taken(ENCODER, state, out)
            if outcome:
                failures.append(f"the encoder refuses the {fixture} fixture in encoding 5: {outcome}")
        for name, (fixture, change, fragment) in changes.zr_changes().items():
            planted = changes.zr_state(fixture)
            planted["format"] = 5
            change(planted)
            outcome = refused(ENCODER, planted, out, fragment)
            if outcome:
                failures.append(f"plan 1zr plant {name}: {outcome}")
        for name, state in changes.zr_controls().items():
            state["format"] = 5
            outcome = taken(ENCODER, state, out)
            if outcome:
                failures.append(f"plan 1zr control {name}: {outcome}")

        four = run(ENCODER_4, load("snapshot_encoding_4_state.json"), out)
        if four.returncode != 0 or out.read_text() != (HERE / "snapshot_encoding_4.hex").read_text():
            failures.append(f"the encoding-4 fixture is no longer byte-identical: {four.stdout.strip()}")
    for failure in failures:
        print(f"FAIL: {failure}")
    if failures:
        return 1
    print(f"PASS: the {len(FIXTURES)} encoding-5 fixtures encode to their fixed bytes; open, sealed and rotation references are kept; gone and answer batches may be absent; a pilot map needs plan 1zs's group; a rehearsal pilot map is taken with its network's forms and token set")
    return 0


if __name__ == "__main__":
    sys.exit(main())
