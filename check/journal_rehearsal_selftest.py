import contextlib
import datetime
import gzip
import hashlib
import io
import json
import re
import subprocess
import sys
import tarfile
import tempfile
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from threading import Thread

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(HERE))
import format2_step
import journal_dump as jd
import journal_rehearsal as jr

FAILS = []
CASES = [0]


def need(cond, what):
    CASES[0] += 1
    if not cond:
        FAILS.append(what)
        print(f"FAIL {what}", flush=True)


def refused(call, words):
    try:
        call()
    except jr.Refused as e:
        return words in str(e)
    return False


def service(env=None, ports=None, **extra):
    return {"environment": env or {}, "ports": ports or [], **extra}


def clean_config():
    return {"services": {
        "postgres": service(),
        "minio": service(),
        "kratos": service(networks={"default": {"aliases": ["kratos-admin"]}}),
        "exchange": service({"FBX_JOURNAL_URL": "postgres://fbx_writer:pw@postgres:5432/journal", "AWS_ACCESS_KEY_ID": "fbx-exchange",
                             "AWS_ENDPOINT_URL": "http://minio:9000", "FBX_KRATOS_ADMIN_URL": "http://kratos-admin:4434/",
                             "FBX_PAGE_ORIGIN": "http://127.0.0.1:8080", "FBX_CHRONY_HOST": "localhost", "FBX_LISTEN": "127.0.0.1:8080"},
                            [{"host_ip": "127.0.0.1", "target": 8081, "published": "40001"}]),
        "front": service(network_mode="service:exchange"),
    }}


def the_loopback_guard():
    home = "/home/someone"
    need(jr.endpoint_problems(clean_config(), home) == [], f"a stack whose endpoints are its own services or loopback passes: {jr.endpoint_problems(clean_config(), home)}")
    cases = (
        ("a journal URL at another address", lambda c: c["services"]["exchange"]["environment"].update(FBX_JOURNAL_URL="postgres://fbx_writer:pw@10.0.4.12:5432/journal"), "10.0.4.12"),
        ("the pilot's public name", lambda c: c["services"]["exchange"]["environment"].update(FBX_KEYS_URL="postgres://k:p@db.fbatchex.com:5432/identity"), "db.fbatchex.com"),
        ("an S3 endpoint at AWS", lambda c: c["services"]["exchange"]["environment"].update(AWS_ENDPOINT_URL="https://s3.us-west-2.amazonaws.com"), "amazonaws.com"),
        ("an S3 key with no endpoint", lambda c: c["services"]["exchange"]["environment"].pop("AWS_ENDPOINT_URL"), "would reach AWS"),
        ("an AWS profile", lambda c: c["services"]["minio"]["environment"].update(AWS_PROFILE="fbx-pilot"), "AWS_PROFILE"),
        ("a port on every interface", lambda c: c["services"]["exchange"]["ports"].append({"host_ip": "0.0.0.0", "target": 8081, "published": "40002"}), "not on loopback"),
        ("a port with no address", lambda c: c["services"]["exchange"]["ports"].append({"target": 8081, "published": "40003"}), "every interface"),
        ("host networking", lambda c: c["services"]["postgres"].update(network_mode="host"), "leaves the project"),
        ("an extra host", lambda c: c["services"]["exchange"].update(extra_hosts=["postgres:10.0.4.12"]), "extra_hosts"),
        ("the AWS credentials mounted", lambda c: c["services"]["exchange"].update(volumes=[{"type": "bind", "source": "/home/someone/.aws", "target": "/root/.aws"}]), ".aws"),
        ("the operator's config mounted", lambda c: c["services"]["exchange"].update(volumes=[{"type": "bind", "source": "/home/someone/.config/fbx/env", "target": "/x"}]), ".config/fbx"),
        ("a host:port at another address", lambda c: c["services"]["exchange"]["environment"].update(FBX_CHRONY_HOST="192.168.1.5:323"), "192.168.1.5"),
    )
    for what, change, words in cases:
        config = clean_config()
        change(config)
        problems = jr.endpoint_problems(config, home)
        need(any(words in p for p in problems), f"the guard refuses {what}: {problems}")
    need(jr.is_loopback("127.0.0.1") and jr.is_loopback("::1") and jr.is_loopback("localhost") and not jr.is_loopback("10.0.0.1"), "loopback is 127/8, ::1 and localhost")
    compose = (HERE / "journal_rehearsal.compose.yaml").read_text()
    need("0.0.0.0" not in compose and "ports" not in compose, "the rehearsal's own compose file publishes nothing")
    text = (HERE / "journal_rehearsal.py").read_text()
    need(text.index("self.guard()") < text.index("def restore(") and "raise Refused(\"the stack could reach something outside itself" in text,
         "the stack refuses to start when its rendered config names anything outside itself")


def archive(tmp, name, files, manifest_edit=None, member_prefix=None):
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w") as tar:
        for rel, data in files.items():
            info = tarfile.TarInfo(f"{member_prefix or name}/{rel}")
            info.size = len(data)
            tar.addfile(info, io.BytesIO(data))
    blob = gzip.compress(buf.getvalue(), mtime=0)
    path = tmp / f"{name}.tar.gz"
    path.write_bytes(blob)
    manifest = {"name": name, "compression": "gzip", "bytes": len(blob), "sha256": hashlib.sha256(blob).hexdigest(), "files": len(files),
                "uploaded_at": "2027-01-01T00:00:00Z", "rollout": "r1"}
    if manifest_edit:
        manifest_edit(manifest)
    (tmp / f"{name}.manifest.json").write_text(json.dumps(manifest) + "\n")
    return path


def the_checksum_refusal():
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        good = archive(tmp, "fbx-good", {"a.txt": b"hello"})
        need(jr.verify_archive(good)["sha256"] == hashlib.sha256(good.read_bytes()).hexdigest(), "an archive matching its manifest is accepted")
        bad = archive(tmp, "fbx-bad", {"a.txt": b"hello"}, lambda m: m.update(sha256="0" * 64))
        need(refused(lambda: jr.verify_archive(bad), "checksum differs"), "an archive whose sha256 differs from the manifest is refused")
        flipped = archive(tmp, "fbx-flip", {"a.txt": b"hello"})
        data = bytearray(flipped.read_bytes())
        data[-5] ^= 1
        flipped.write_bytes(bytes(data))
        need(refused(lambda: jr.verify_archive(flipped), "checksum differs"), "an archive changed after its manifest was written is refused")
        short = archive(tmp, "fbx-short", {"a.txt": b"hello"}, lambda m: m.update(bytes=m["bytes"] + 1))
        need(refused(lambda: jr.verify_archive(short), "checksum differs"), "an archive whose size differs from the manifest is refused")
        alone = tmp / "fbx-alone.tar.gz"
        alone.write_bytes(good.read_bytes())
        need(refused(lambda: jr.verify_archive(alone), "cannot be read"), "an archive with no manifest is refused")
        renamed = archive(tmp, "fbx-named", {"a.txt": b"x"}, lambda m: m.update(name="fbx-other"))
        need(refused(lambda: jr.verify_archive(renamed), "names"), "a manifest naming another backup is refused")
        need(refused(lambda: jr.verify_archive(tmp / "fbx-good.manifest.json"), "not a <name>.tar.gz"), "only a .tar.gz is an archive")
        escape = archive(tmp, "fbx-escape", {"../x": b"x"}, member_prefix="fbx-escape")
        jr.verify_archive(escape)
        out = tmp / "out"
        out.mkdir()
        need(refused(lambda: jr.extract(escape, "fbx-escape", out), "outside") or not (tmp / "x").exists(), "an archive member outside its directory is refused")
        other = archive(tmp, "fbx-other2", {"a": b"x"}, member_prefix="elsewhere")
        need(refused(lambda: jr.extract(other, "fbx-other2", out), "outside"), "an archive holding another top directory is refused")
        need(jr.extract(good, "fbx-good", out).joinpath("a.txt").read_bytes() == b"hello", "a checked archive extracts under its own name")
        need(refused(lambda: jr.archives_in([str(out)]), "no fbx-"), "a directory with no archive is refused")
        text = (HERE / "journal_rehearsal.py").read_text()
        need(text.index("verify_archive(a) for a in archives") < text.index("extract(a, m[\"name\"]"), "every checksum is verified before anything is extracted")


def copy_line(seq, prev, h):
    line = json.dumps({"kind": "seal", "prev": prev, "seq": seq}, separators=(",", ":"))
    return f"{seq}\t\\\\x{'ab' * 16}\t{line}\t\\\\x{h}\t3\n"


def the_backup_chain():
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        h = [f"{i:064x}" for i in range(12)]
        (tmp / "journal-rows-from-0.copy").write_text("".join(copy_line(i, h[i - 1] if i > 1 else "0" * 64, h[i]) for i in range(1, 6)))
        (tmp / "journal-rows-from-5.copy").write_text("".join(copy_line(i, h[i - 1], h[i]) for i in range(6, 11)))
        facts = [jr.copy_facts(p) for p in sorted(tmp.glob("*.copy"))]
        need(facts[0]["first_seq"] == 1 and facts[0]["last_seq"] == 5 and facts[0]["last_hash"] == h[5], f"a copy file's first and last rows are read: {facts[0]}")
        problems, last = jr.backup_chain(facts)
        need(problems == [] and last == 10, f"contiguous incremental backups from row 1 pass: {problems} {last}")
        problems, _ = jr.backup_chain(facts[1:])
        need(any("incremental" in p for p in problems), f"a chain that does not start at row 1 is refused: {problems}")
        broken = [facts[0], {**facts[1], "first_prev": "f" * 64}]
        need(any("links to" in p for p in jr.backup_chain(broken)[0]), "a copy whose first row does not link to the last row before is refused")
        gap = [facts[0], {**facts[1], "from": 6, "first_seq": 7}]
        need(any("fetch every backup between" in p for p in jr.backup_chain(gap)[0]), "a gap between backups is refused")
    backup = (ROOT / "deploy" / "aws" / "rollout" / "host" / "backup.sh").read_text()
    helper = (ROOT / "deploy" / "aws" / "rollout" / "journal.sh").read_text()
    need('copy="$d/journal-rows-from-$from.copy"' in backup and 'journal_copy "$copy_from" "$head"' in backup
         and "COPY (SELECT seq, generation, line, hash, epoch FROM journal WHERE seq > $2 AND seq <= $3 ORDER BY seq)" in helper,
         "the host backup writes journal-rows-from-<from>.copy with the columns the restore copies back")
    need("journal-except-journal-rows.dump" in backup and '"$d/$db.dump"' in backup, "the host backup writes the dumps the restore reads")


def chained_rows(first, last, break_at=None):
    out, prev = [], "0" * 64
    for i in range(1, last + 1):
        line = json.dumps({"kind": "seal", "note": "q\\r", "prev": prev, "seq": i}, separators=(",", ":"))
        h = hashlib.sha256(line.encode()).hexdigest()
        if i >= first:
            out.append(f"{i}\t\\\\x{'ab' * 16}\t{line.replace(chr(92), chr(92) * 2)}\t\\\\x{'f' * 64 if i == break_at else h}\t3\n")
        prev = h
    return "".join(out).encode()


def dump_files(tmp, rows, name="pilot", edit=None):
    copy = tmp / f"{name}.copy.gz"
    Path(str(copy) + ".part").write_bytes(gzip.compress(rows, mtime=0))
    for d in jd.DUMPS:
        Path(f"{tmp}/{name}.{d}.part").write_bytes(b"PGDMP" + d.encode())
    last = rows.splitlines()[-1].decode().split("\t") if rows else ["0", "", "", ""]
    facts = {"first_seq": int(rows.split(b"\t", 1)[0]) if rows else 0, "last_seq": int(last[0]), "head_hash": jr.row_hash(last[3]),
             "rows": rows.count(b"\n"), "isolation": "repeatable read", "read_only": "on", "lock_timeout": "2s", "statement_timeout": "1h",
             "snapshot_at": "2027-01-01T00:00:00Z", "copy_bytes": len(rows), "copy_sha256": hashlib.sha256(rows).hexdigest()}
    (tmp / f"{name}.facts.part").write_text(json.dumps(facts))
    with contextlib.redirect_stdout(io.StringIO()):
        manifest = jd.finish(copy, 1 << 20)
    if edit:
        edit(manifest)
        (tmp / f"{name}.manifest.json").write_text(json.dumps(manifest))
    return copy


def dump_args(copy, manifest=None):
    return jr.argparse.Namespace(dump=str(copy), dump_manifest=manifest, backup=None)


def the_dump_input():
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        (tmp / "in").mkdir()
        rows = chained_rows(1, 40)
        copy = dump_files(tmp / "in", rows)
        (tmp / "w1").mkdir()
        with contextlib.redirect_stdout(io.StringIO()):
            manifests, copies, head, newest = jr.unpack_dump(dump_args(copy), tmp / "w1")
        need(head == 40 and copies[0]["first_seq"] == 1 and copies[0]["last_seq"] == 40 and (newest / "journal-rows-from-0.copy").read_bytes() == rows,
             f"a checked dump becomes the host backup's journal-rows-from-0.copy, chained from row 1: {head} {copies}")
        need(all((newest / d).read_bytes() == b"PGDMP" + d.encode() for d in jd.DUMPS), "the three database dumps sit beside it under the restore's names")
        need(manifests[0]["rows"] == 40 and manifests[0]["sha256"] == hashlib.sha256(copy.read_bytes()).hexdigest(), f"the result records the dump's facts: {manifests}")
        cases = (
            ("wrong", chained_rows(1, 40), lambda m: m["copy"].update(sha256="0" * 64), "checksum differs", "a dump whose SHA-256 differs from its manifest"),
            ("short", chained_rows(1, 40), lambda m: m["copy"].update(bytes=m["copy"]["bytes"] + 1), "checksum differs", "a dump whose size differs from its manifest"),
            ("inner", chained_rows(1, 40), lambda m: m["copy"].update(copy_sha256="0" * 64), "checksum differs", "a copy whose content differs from its manifest"),
            ("dumpsum", chained_rows(1, 40), lambda m: m["files"]["kratos.dump"].update(sha256="0" * 64), "checksum differs", "a database dump that differs from its manifest"),
            ("broken", chained_rows(1, 40, break_at=17), None, "the chain breaks at row 17", "a dump whose chain breaks, with a manifest that matches it"),
            ("late", chained_rows(5, 40), None, "not row 1", "a dump that does not begin at row 1"),
            ("count", chained_rows(1, 40), lambda m: m.update(rows=39), "the manifest says", "a dump whose rows differ from its manifest"),
            ("kind", chained_rows(1, 40), lambda m: m.update(kind="other"), "not a fbx-journal-dump", "a manifest of another kind"),
        )
        for name, rows, edit, words, what in cases:
            (tmp / name).mkdir()
            copy = dump_files(tmp / name, rows, edit=edit)
            (tmp / f"w-{name}").mkdir()
            need(refused(lambda: jr.unpack_dump(dump_args(copy), tmp / f"w-{name}"), words), f"{what} is refused ({words})")
        (tmp / "gone").mkdir()
        copy = dump_files(tmp / "gone", chained_rows(1, 5))
        (tmp / "gone" / "pilot.identity.dump").unlink()
        (tmp / "w-gone").mkdir()
        need(refused(lambda: jr.unpack_dump(dump_args(copy), tmp / "w-gone"), "missing"), "a dump whose database dump is missing is refused")
        elsewhere = tmp / "gone" / "other.manifest.json"
        elsewhere.write_text((tmp / "in" / "pilot.manifest.json").read_text())
        (tmp / "w-else").mkdir()
        need(refused(lambda: jr.unpack_dump(dump_args(tmp / "in" / "pilot.copy.gz", str(elsewhere)), tmp / "w-else"), "missing"),
             "--dump-manifest names the manifest, and the files it lists are read beside it")
    with contextlib.redirect_stderr(io.StringIO()) as err:
        try:
            rc = jr.main(["run", "--backup", "x", "--dump", "y.copy.gz", "--release", "0" * 40, "--previous", "0" * 40, "--work", "/nonexistent-work"])
        except SystemExit as e:
            rc = e.code
    need(rc == 2 and "not allowed with argument" in err.getvalue(), f"--backup and --dump together are refused: {rc} {err.getvalue()[-200:]!r}")
    with contextlib.redirect_stderr(io.StringIO()) as err:
        rc = jr.main(["run", "--backup", "x", "--dump-manifest", "m.json", "--release", "0" * 40, "--previous", "0" * 40, "--work", "/nonexistent-work"])
    need(rc == 2 and "--dump-manifest goes with --dump" in err.getvalue(), f"--dump-manifest without --dump is refused: {rc} {err.getvalue()!r}")
    text = (HERE / "journal_rehearsal.py").read_text()
    need("unpack_dump(args, work) if args.dump else unpack(args, work)" in text, "--dump replaces only the unpacking; the restore and the stages are the backup path's")
    need('"journal-dump", "--out"' in text and "run(nd, built, stages=False, keep_images=True)" in text,
         "the small CI run makes its dump with pilot-ops.sh journal-dump on the fixture's live Postgres and restores it")


def the_pending_seal_holds_only_its_own_outcome():
    sql = jr.OUTCOME_BLOCK.format(after=41, client_id=900001)
    need("j.seq > 41" in sql and "(NEW.line::jsonb)->'body'->>'batch_seq'" in sql and "j.kind = 'order_accepted'" in sql
         and "->'body'->>'client_id' = '900001'" in sql,
         "the plant holds back only the outcome of the batch after its own order, so an expiry's outcome before it is written and the writer keeps running")
    text = (HERE / "journal_rehearsal.py").read_text()
    need("OUTCOME_BLOCK.format(after=int(before), client_id=int(client_id))" in text and "kind = 'seal' AND seq > {accepted}" in text,
         "the plant waits for the seal of its own order, not any seal")
    need('book.get("as_of")' in text and text.index('book.get("as_of")') < text.index("book = steady(book)"),
         "a state is read only once the exchange has published its book view (as_of set), not the empty answer before the first view")
    need("except (Refused, subprocess.TimeoutExpired, KeyError, ValueError, OSError) as e:" in text,
         "a refused connection to the stack ends the run as a FAIL with its result and logs, not a traceback")


def the_segment_objects():
    rust = (ROOT / "crates" / "fbx-journal" / "src" / "segment.rs").read_text()
    body = rust[rust.index("struct TrailerBody {"):rust.index("}", rust.index("struct TrailerBody {"))]
    need(re.findall(r"^\s+(\w+):", body, re.M) == ["end_hash", "first", "generation", "last"] and '#[serde(rename = "gen")]' in body,
         "the trailer's fields are the Rust TrailerBody's, in its order, gen renamed")
    need("bytes.extend_from_slice(line.as_bytes());\n            bytes.push(b'\\n');" in rust, "each segment line ends with one line break, as the Rust cut writes it")
    key = re.search(r'write!\(f, "([^"]+)", self.generation.get\(\), self.first\)', rust)
    need(key and key.group(1) == "{:032x}/{:020}", "a segment's key is <32 hex generation>/<20 digit first>, as the rehearsal writes it")
    got = jr.segment_bytes(['{"a":1}', '{"b":2}'], "ab" * 16, 7, 8, "cd" * 32)
    need(got == b'{"a":1}\n{"b":2}\n{"segment":{"end_hash":"' + b"cd" * 32 + b'","first":7,"gen":"' + b"ab" * 16 + b'","last":8}}\n', f"segment bytes: {got!r}")
    now = 1_800_000_000
    segs = [{"first": i, "last": i, "last_time": now - (10 - i) * 86400} for i in range(1, 11)]
    picked = [s["first"] for s in jr.needed_segments(segs, now)]
    need(picked == [8, 9, 10], f"the last two segments and every one younger than {jr.SEGMENT_KEEP_DAYS} days are put, the older ones left expired: {picked}")
    need(jr.SEGMENT_KEEP_DAYS > jr.EXPIRY_DAYS + 1, "a segment left out is past the throwaway bucket's expiry even after a day of rehearsal")
    old = [{"first": i, "last": i, "last_time": now - 30 * 86400} for i in range(1, 6)]
    need([s["first"] for s in jr.needed_segments(old, now)] == [4, 5], "an old backup needs only its last two segments")


def rec(kind, **extra):
    return json.dumps({"kind": kind, **extra})


def the_row_judge():
    required = [("format_upgrade", lambda r: r.get("fmt") == 2, "of format 2"), ("snapshot", lambda r: True, "after")]
    rows = [(1, "seal_skipped", rec("seal_skipped")), (2, "format_upgrade", rec("format_upgrade", fmt=2)), (3, "clock_sample", rec("clock_sample")),
            (4, "snapshot", rec("snapshot"))]
    need(jr.judge_new_rows(rows, required) == [], "the step's records in order among heartbeat records pass")
    extra = rows + [(5, "order_accepted", rec("order_accepted", account="aa"))]
    need(any("unexpected order_accepted" in p for p in jr.judge_new_rows(extra, required)), "an order the rehearsal did not make is a failure")
    need(jr.judge_new_rows(extra, required, allowed_accounts={"aa"}) == [], "records of the rehearsal's own account are allowed where named")
    need(any("no snapshot record" in p for p in jr.judge_new_rows(rows[:2], required)), "a missing snapshot after the step is a failure")
    wrong = [(2, "format_upgrade", rec("format_upgrade", fmt=3)), (4, "snapshot", rec("snapshot"))]
    need(any("unexpected format_upgrade" in p for p in jr.judge_new_rows(wrong, required)), "an upgrade of the wrong format is a failure")
    drained = [(1, "outcome", rec("outcome")), (2, "order_expired", rec("order_expired", account="bb")), (3, "fee_released", rec("fee_released", account="bb")),
               (4, "balance", rec("balance", account="bb"))] + rows[1:]
    need(jr.judge_new_rows(drained, required) == [], "an unfilled order's expiry and fee release in a drained outcome are heartbeat records")
    need(any("unexpected house_adjusted" in p for p in jr.judge_new_rows([(1, "house_adjusted", rec("house_adjusted"))], [])), "a refused plant leaves no step record")


def the_state_compare():
    base = {"accounts": {"a": {"balance": {"USDT": {"available": "5"}}, "orders": [{"id": 1, "price": 9}, {"id": 2, "price": 9}]}},
            "book": {"bids": [[9, 2]]}, "leaderboard": {"rows": [{"total": "5"}]}}
    same = json.loads(json.dumps(base))
    same["accounts"]["a"]["balance"]["USDT"]["held"] = "0"
    need(jr.compare_states(base, same) == [], "the same state, with a field added by the newer format, is no difference")
    moved = json.loads(json.dumps(base))
    moved["accounts"]["a"]["orders"].reverse()
    need(any("priority" in p for p in jr.compare_states(base, moved)), "two orders swapped in priority are a difference")
    paid = json.loads(json.dumps(base))
    paid["accounts"]["a"]["balance"]["USDT"]["available"] = "6"
    need(any("balance" in p for p in jr.compare_states(base, paid)), "a changed balance is a difference")
    gone = json.loads(json.dumps(base))
    gone["accounts"] = {}
    need(any("no longer read" in p for p in jr.compare_states(base, gone)), "an account that no longer reads is a difference")
    board = json.loads(json.dumps(base))
    board["leaderboard"]["rows"][0]["total"] = "4"
    need(any("leaderboard" in p for p in jr.compare_states(base, board)), "a changed leaderboard total is a difference")
    need(jr.steady({"as_of": "2027-01-01T00:00:00Z", "bids": [{"batch": 4}], "watermark": 1}) == {"bids": [{"batch": 4}]},
         "the time a view was read and its watermark are not part of the state")
    board_a = {"ranked": [], "unranked": [{"name": "trader-1", "fills": 0, "fees": "0.000000", "pnl": "1.500000", "not_counted": "0.000000", "days": 0},
                                      {"name": "guest", "fills": 2, "fees": "0.008000", "pnl": "-1.000000", "not_counted": "0.000000", "days": 1}], "operator": []}
    board_b = {**board_a, "unranked": [dict(board_a["unranked"][1]), {**board_a["unranked"][0], "name": "trader-9"}]}
    need(jr.board_totals(board_a) == jr.board_totals(board_b), "the leaderboard's totals do not depend on the order of tied rows or their salted names")
    board_c = {**board_a, "unranked": [board_a["unranked"][0], {**board_a["unranked"][1], "fills": 3}]}
    need(jr.board_totals(board_a) != jr.board_totals(board_c), "a changed fill count changes the leaderboard's totals")
    need(jr.board_totals({"code": "not_found"}) == {"code": "not_found"}, "an answer that is not a board is compared as it is")
    expired = json.loads(json.dumps(base))
    expired["accounts"]["a"]["orders"] = expired["accounts"]["a"]["orders"][1:]
    need(jr.compare_states(base, expired, expired={1}) == [], "an order a recorded expiry removed is not a difference")


def the_bounds_come_from_the_code():
    b = jr.budgets()
    need(b["start_bound_s"] == 60 and b["writer_transaction_s"] == 2, f"the start bound and the writer's limit are read from crates/fbx-budget/src/lib.rs: {b}")
    need(b["instance"] == "t3.small" and b["cpus"] == 2 and b["memory_bytes"] == 2 * 1024**3, f"the exchange is held to the pilot instance's CPUs and memory: {b}")
    text = (HERE / "journal_rehearsal.py").read_text()
    for flag in ("cpus: ${FBX_CPUS", "mem_limit: ${FBX_MEMORY", "memswap_limit: ${FBX_MEMORY"):
        need(flag in (HERE / "journal_rehearsal.compose.yaml").read_text(), f"the exchange container carries {flag}")
    need("NanoCpus" in text and "out.append(f\"the exchange ran with NanoCpus" in text, "the flags the container ran with are read back and judged")
    need("not facts[\"served_s\"] < b[\"start_bound_s\"]" in text and "not facts[\"peak_memory_bytes\"] < b[\"memory_bytes\"]" in text
         and "ms >= self.bounds[\"writer_transaction_s\"] * 1000" in text, "a start, a memory peak or a writer statement over its bound fails")


def the_refusal_lines_are_the_codes():
    server = (ROOT / "crates" / "fbx-server" / "src" / "format2_step.rs").read_text() + (ROOT / "crates" / "fbx-server" / "src" / "writer.rs").read_text()
    api = (ROOT / "crates" / "fbx-api" / "src" / "main.rs").read_text()
    io_db = (ROOT / "crates" / "fbx-io" / "src" / "db.rs").read_text()
    need('"format-2 step refused: {check}: {reason}; starting on record format {on}"' in server and 'format!("no file at {shown}")' in api and '"step-file"' in api,
         "the no-file line is the one the exchange prints")
    need('format!("funding record {n} is refused: {e}")' in server and '("funding",' in server, "the bad-signature line is the one the writer prints")
    need('"format-2 step: record format 2 started, {funded} house funding records applied, snapshot written"' in server, "the step's line is the writer's")
    need('"format-2 step: the head generation is already record format 2, {funded} new house funding records applied"' in server, "the repeat line is the writer's")
    need('"format switch refused: {check}: {reason}; starting on record format 2"' in server and '"the database has no schema_floor"' in io_db, "the no-floor line is the writer's")
    need('"format switch: record format 3 started, settlement house opened, snapshot written"' in server, "the switch line is the writer's")
    need(f'STEP_FILE: &str = "{format2_step.FILE}"' in server and 'FBX_DATA_DIR: /var/lib/fbx' in (ROOT / "deploy" / "compose.yaml").read_text(), "the step file sits where the exchange reads it")
    need('"fbx-settle-house"' in server and jr.SETTLEMENT_HOUSE == b"fbx-settle-house".hex(), "the settlement house is the writer's")
    need("if self.book.is_sealed() {" in server and "writer.outcome(now, clock_error_ns).await?;" in server,
         "a pending seal is completed before the step (spec 1zzk rules 53 and 64), so the rehearsal requires its outcome before the upgrade")


def the_reader_release_is_detected():
    need(not jr.reader_release_present(ROOT), "this tree has no V28 floor, so the reader stages are skipped by name")
    with tempfile.TemporaryDirectory() as t:
        m = Path(t) / "crates" / "fbx-io" / "migrations"
        m.mkdir(parents=True)
        (m / "V28__schema_floor.sql").write_text("CREATE TABLE public.schema_floor (release integer PRIMARY KEY);\n")
        need(jr.reader_release_present(t), "a tree whose V28 creates schema_floor is the reader release")
    with contextlib.redirect_stderr(io.StringIO()) as err:
        rc = jr.main(["run", "--backup", "x", "--release", "0" * 40, "--previous", "0" * 40, "--work", "/nonexistent-work", "--format3"])
    need(rc == 2 and "--format3 needs a --reader-release" in err.getvalue(), f"asking for the format-3 step without the reader release refuses: {rc} {err.getvalue()!r}")
    text = (HERE / "journal_rehearsal.py").read_text()
    need('if args.format3 and "reader" not in images:' in text, "a reader release without the floor refuses --format3 too")


def the_work_directory_and_keys():
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        (tmp / "full").mkdir()
        (tmp / "full" / "x").write_text("x")
        need(refused(lambda: jr.work_dir(tmp / "full"), "not empty"), "a work directory that is not empty is refused")
        need(jr.work_dir(tmp / "new").is_dir(), "a new work directory is made")
        doc = jr.rehearsal_step_file(tmp / "new")
        need(format2_step.problems_of(doc, None) == [], "the rehearsal's own step file passes format2_step.py verify")
        need(all(p.stat().st_mode & 0o077 == 0 for p in (tmp / "new").glob("*.pem")), "the throwaway operator keys are owner-only, inside the work directory")
        need(sorted(p.name for p in (tmp / "new").iterdir()) == ["rehearsal-operator-1.pem", "rehearsal-operator-2.pem"], "nothing else is left by signing")
        bad = jr.broken_signature(doc)
        need(any("does not verify" in p for p in format2_step.problems_of(bad, None)), "the planted bad signature is one that does not verify")
        need(format2_step.problems_of(doc, None) == [], "planting the bad signature leaves the good file intact")
    text = (HERE / "journal_rehearsal.py").read_text()
    need("~/.ssh" not in text and "~/.config/fbx" not in text and ".aws/credentials" not in text, "the tool reads no private key outside its work directory")


def event(action, at_s, code=None):
    attrs = {"name": "fbx-jr-x-exchange-1"}
    if code is not None:
        attrs["exitCode"] = str(code)
    return {"Type": "container", "Action": action, "status": action, "timeNano": int(at_s * 10**9), "time": int(at_s), "Actor": {"ID": "c0ffee", "Attributes": attrs}}


def stamp(at_s, text):
    whole = int(at_s)
    frac = round((at_s - whole) * 10**9)
    return datetime.datetime.fromtimestamp(whole, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S") + f".{frac:09d}Z {text}"


def the_restart_reasons():
    t = 1_798_844_472.0
    need(jr.stamp_ns("2027-01-01T23:01:12.646100081Z") == 1_798_844_472 * 10**9 + 646_100_081, f"a log stamp reads to the nanosecond: {jr.stamp_ns('2027-01-01T23:01:12.646100081Z')}")
    need(jr.stamp_ns("not a stamp") is None, "a line without a stamp has no time")
    lines = [stamp(t + 0.6, "listening FBX_LISTEN 127.0.0.1:8080"),
             stamp(t + 172.0, "listening FBX_LISTEN 127.0.0.1:8080"),
             stamp(t + 172.2, "standby: holder fbx-exchange-1-887182f0 waits for the writer lease"),
             stamp(t + 184.5, "takeover: epoch 3352 from fbx-exchange-1-69174bbe by fbx-exchange-1-887182f0 after 12321 ms"),
             stamp(t + 400.0, "fbx-exchange: FBX_SEAL_INTERVAL_MS is not a number: \"x\"")]
    events = [event("oom", t + 169.9), event("die", t + 170.0, 137), event("oom", t + 350.0), event("die", t + 350.1, 137), event("die", t + 400.1, 1)]
    got = jr.attempts(events, lines)
    need([a["exit"] for a in got] == [137, 137, 1], f"each ended attempt carries its exit code: {got}")
    need(got[0]["oom"] and got[1]["oom"] and not got[2]["oom"], f"a kernel memory kill is told from another exit: {got}")
    need("killed for memory" in got[0]["reason"] and "killed for memory" not in got[2]["reason"], f"the kill reason is named: {got}")
    need(got[0]["last_error"] is None and got[0]["last_line"] == "listening FBX_LISTEN 127.0.0.1:8080", f"an attempt that printed only its listening line has no error line: {got[0]}")
    need(got[1]["last_error"] is None and got[1]["last_line"].startswith("takeover: epoch 3352"), f"lease lines are not taken as an attempt's error: {got[1]}")
    need(got[2]["last_error"] == "fbx-exchange: FBX_SEAL_INTERVAL_MS is not a number: \"x\"", f"an attempt's last error line is its own: {got[2]}")
    need(jr.kill_reason(137, False) == "killed by SIGKILL" and jr.kill_reason(143, False) == "killed by SIGTERM" and jr.kill_reason(2, False) == "exited 2",
         "an exit code without a memory kill names its signal or its code")
    need(jr.give_up(got[:1]), "a memory kill ends the stage at once: the next attempt replays the same rows into the same limit")
    one = [{"exit": 1, "oom": False, "reason": "exited 1", "last_error": "x", "last_line": "x"}]
    need(jr.MAX_ATTEMPTS <= 3 and not jr.give_up(one) and jr.give_up(one * jr.MAX_ATTEMPTS), f"attempts are capped at {jr.MAX_ATTEMPTS}")
    problem = jr.never_served({"attempts": got, "said": [ln.split(" ", 1)[1] for ln in lines], "within": 1200})
    need("3 attempts ended" in problem and "exit 137" in problem and "killed for memory" in problem and "exit 1" in problem
         and "FBX_SEAL_INTERVAL_MS is not a number" in problem and "printed no error line" in problem, f"the failure line carries each attempt's exit, reason and last error line: {problem}")
    quiet = jr.never_served({"attempts": [], "said": ["listening FBX_LISTEN 127.0.0.1:8080", "start: from the launch"], "within": 1200})
    need("no attempt ended" in quiet and "1200" in quiet and "start: from the launch" in quiet, f"a start still running at the deadline says so: {quiet}")
    plant = {"served_s": None, "attempts": [{"exit": 1, "oom": False, "reason": "exited 1", "last_error": jr.RESTART_PLANT_LINE + "\"rehearsal\"", "last_line": ""}] * 3,
             "said": [], "within": 900}
    need(jr.restart_plant_problems(plant, 20.0) == [], f"the planted bad setting ends in capped attempts, each naming its error: {jr.restart_plant_problems(plant, 20.0)}")
    need(any("gave up only after" in p for p in jr.restart_plant_problems(plant, 900.0)), "a plant that took the whole deadline did not fail fast")
    need(any("no attempt" in p for p in jr.restart_plant_problems({**plant, "attempts": []}, 20.0)), "a plant with no ended attempt is a failure")
    need(any("served" in p for p in jr.restart_plant_problems({**plant, "served_s": 3.0}, 20.0)), "a plant that served is a failure")
    text = (HERE / "journal_rehearsal.py").read_text()
    need("give_up(found)" in text and "self.attempts(" in text and "never_served(facts)" in text and '"--filter", "event=die", "--filter", "event=oom"' in text,
         "a start watches the container's die and memory events, gives up by the cap and fails with each attempt's reason")
    need('"FBX_SEAL_INTERVAL_MS": RESTART_PLANT_VALUE' in text, "the restart plant sets a seal interval the exchange refuses")
    api = (ROOT / "crates" / "fbx-api" / "src" / "main.rs").read_text()
    need('format!("{name} is not a number: {value:?}")' in api and 'number("FBX_SEAL_INTERVAL_MS", &interval)' in api and 'eprintln!("fbx-exchange: {e}");' in api,
         "the plant's error line is the one the exchange prints for a seal interval that is not a number")
    need(jr.RESTART_PLANT_LINE == "fbx-exchange: FBX_SEAL_INTERVAL_MS is not a number: ", "the plant expects the exchange's own words")


def the_cold_start_stages():
    need(jr.STAGES[:5] == ("plant_restart_reason", "a0_cold_replay", "a0_cold_start", "a0_seed_snapshot", "a_format1_start"),
         f"the cold start from the first record is measured before stage a, which then starts from a snapshot: {jr.STAGES[:5]}")
    b = {"memory_bytes": 2 * 1024**3, "cpus": 2, "start_bound_s": 60.0}
    good = {"verifier_ok": True, "verifier_said": "REPLAY ok records=1000 generations=1", "rows": 1000, "verifier_s": 10.0, "verifier_exit": 0,
            "verifier_peak_memory_bytes": 300 * 2**20}
    need(jr.cold_replay_problems(good, b) == [], f"a windowed replay that ends under the memory limit passes: {jr.cold_replay_problems(good, b)}")
    need(jr.rows_per_s(good) == 100.0, f"the replay's rate is rows over seconds: {jr.rows_per_s(good)}")
    killed = {**good, "verifier_ok": False, "verifier_exit": 137, "verifier_said": "memory.peak 2147483648"}
    need(any("exit 137" in p and "killed" in p for p in jr.cold_replay_problems(killed, b)), f"a killed replay names its kill: {jr.cold_replay_problems(killed, b)}")
    fat = {**good, "verifier_peak_memory_bytes": 2 * 1024**3}
    need(any("peak memory" in p for p in jr.cold_replay_problems(fat, b)), "a replay at the memory limit fails")
    need(jr.host_memory_bytes("MemTotal:       148000000 kB\nMemFree: 1 kB\n") == 148000000 * 1024, "the host's memory is read from /proc/meminfo")
    lifted = jr.seed_env(b, "MemTotal:       148000000 kB\n")
    need(lifted == {"FBX_MEMORY": f"{148000000 * 1024}b"}, f"the seed start lifts only the memory limit, to the host's: {lifted}")
    need(jr.seed_env(b, "MemTotal:       1000 kB\n") is None, "a host no bigger than the pilot cannot seed a snapshot the pilot's size cannot")
    served = {"budgets": b, "stages": {"a0_cold_replay": {"problems": [], "measured": {"rows": 11533562, "replay_s": 1800.0, "rows_per_s": 6407.5, "peak_memory_bytes": 400 * 2**20}},
                                       "a0_cold_start": {"problems": [], "measured": {"served_s": 12.5, "peak_memory_bytes": 90 * 2**20}}}}
    line = jr.cold_start_line(served)
    need("served 12.5 s" in line and "1800" in line and "11533562" in line, f"a cold start that served states its time: {line}")
    oom = {"budgets": b, "stages": {"a0_cold_replay": served["stages"]["a0_cold_replay"],
                                    "a0_cold_start": {"problems": ["the exchange never served: 1 attempts ended"], "measured": {"served_s": None},
                                                      "attempts": [{"exit": 137, "oom": True, "reason": "killed for memory (OOM)", "last_error": None, "last_line": "listening"}]},
                                    "a0_seed_snapshot": {"problems": [], "measured": {"served_s": 2400.0, "peak_memory_bytes": 9 * 2**30}}}}
    line = jr.cold_start_line(oom)
    need("cannot finish in 2048 MiB" in line and "2400" in line and "9216 MiB" in line and "restore replay" in line and "1800" in line,
         f"a cold start the pilot's memory cannot finish says so, with the lifted start's time and memory and the windowed replay's time: {line}")
    need("not reached" in jr.cold_start_line({"budgets": b, "stages": {}}), "no cold start measured says so")
    text = (HERE / "journal_rehearsal.py").read_text()
    need("cold_start_line(result)" in text[text.index("def summary("):text.index("class Stack")], "the printed summary states the cold start time")
    go = text[text.index("    def go(self"):text.index("    def b(self")]
    need(go.index("self.restart_plant(") < go.index("self.a0(") < go.index('"a: format-1 start"'), "the restart plant and the cold start run before stage a")
    need("start: from the snapshot at {self.seeded}" in text, "stage a after a seed must start from the seeded snapshot")
    need('self.skip("a0_seed_snapshot"' in text, "a cold start that served needs no seed, and says so by name")
    need('s.env["FBX_MEMORY"] = f"{s.bounds' in text, "the seed's lifted memory is put back before stage a")
    tail = text[text.index("def selftest("):]
    need('"plant_restart_reason", "a0_cold_replay", "a0_cold_start"' in tail, "the small rehearsal requires the restart plant, the cold replay and the cold start to pass")
    need('"a0_seed_snapshot"' in tail, "the small rehearsal requires the seed to be skipped by name")


def the_cold_start_is_recorded_not_bounded():
    b = {"memory_bytes": 2 * 1024**3, "cpus": 2, "start_bound_s": 60.0}
    base = {"nano_cpus": 2 * 10**9, "memory_limit_bytes": b["memory_bytes"], "memory_swap_bytes": b["memory_bytes"], "oom_killed": False,
            "served_s": 1500.0, "peak_memory_bytes": 900 * 2**20, "restarts": "0", "attempts": [], "said": [], "within": 7200}
    need(jr.cold_start_problems(base, b) == [], f"a start from row 1 that serves within the container's limits passes, however long past the 60 s start bound: {jr.cold_start_problems(base, b)}")
    killed = {**base, "served_s": None, "oom_killed": True,
              "attempts": [{"exit": 137, "oom": True, "reason": jr.kill_reason(137, True), "last_error": None, "last_line": "listening FBX_LISTEN 127.0.0.1:8080"}]}
    got = jr.cold_start_problems(killed, b)
    need(any("exit 137" in p and "killed for memory" in p for p in got), f"a release without the bounded replay is a named FAIL with the kill reason: {got}")
    need(any("peak memory" in p for p in jr.cold_start_problems({**base, "peak_memory_bytes": b["memory_bytes"]}, b)), "a cold start at the memory limit fails")
    need(any("NanoCpus" in p for p in jr.cold_start_problems({**base, "memory_limit_bytes": 1}, b)), "a cold start outside the pilot's size fails")
    hung = {**base, "served_s": None}
    need(any("no attempt ended" in p for p in jr.cold_start_problems(hung, b)), "a cold start that never served by the cap fails, saying it was still running")
    need(jr.cold_start_within(300.0) == max(jr.COLD_START_FLOOR_S, 300.0 * jr.COLD_START_HEADROOM), "the cold start's cap is the windowed replay's time with headroom")
    need(jr.cold_start_within(1.0) == jr.COLD_START_FLOOR_S, "a tiny journal's cap is the floor")
    need(jr.cold_start_within(None) == jr.COLD_START_CEILING_S and jr.cold_start_within(10**9) == jr.COLD_START_CEILING_S, "with no replay measure, or a huge one, the cap is the ceiling")
    need(jr.COLD_START_HEADROOM >= 3 and jr.COLD_START_CEILING_S >= 4 * 3600, "the cap leaves room for the writer's snapshot and a loaded host")
    line = jr.cold_start_line({"budgets": b, "stages": {"a0_cold_start": {"problems": [], "measured": {"served_s": 1500.0, "rows_per_s": 7688.9, "peak_memory_bytes": 900 * 2**20,
                                                                                                        "snapshot_before_serving": True}}}})
    need("served 1500.0 s" in line and "7688.9 rows/s" in line and "snapshot written before serving: yes" in line, f"the cold start line records rate and snapshot: {line}")
    text = (HERE / "journal_rehearsal.py").read_text()
    a0 = text[text.index("    def a0(self"):text.index("    def seed(self")]
    need("cold_start_problems(facts, s.bounds)" in a0 and "self.started(" not in a0 and "within=cold_start_within(" in a0,
         "the cold start is judged by the container's limits and its cap, not by the 60 s start bound")
    need('"snapshot_before_serving"' in a0 and '"rows_per_s"' in a0, "the cold start records its rate and whether a snapshot was written before serving")
    go = text[text.index("    def go(self"):text.index("    def b(self")]
    need('self.started("a: format-1 start"' in go, "stage a, which starts from the snapshot, keeps the 60 s start bound")


def the_cold_start_leaves_a_snapshot_for_stage_a():
    said = ["listening FBX_LISTEN 127.0.0.1:8080", "replay: 20000 records replayed, at g:20000",
            "replay: no snapshot after 11533562 records: a storage error; the hourly snapshot tries again", "start: from the launch, 0 passed over"]
    need(jr.start_snapshot_line(said) == said[2], f"the cold start keeps the exchange's own line about its snapshot: {jr.start_snapshot_line(said)}")
    need(jr.start_snapshot_line(["replay: snapshot at g:9 after 60000 records"]) == "replay: snapshot at g:9 after 60000 records", "a written snapshot's line is kept")
    need(jr.start_snapshot_line(said[:2]) is None and jr.start_snapshot_line(None) is None, "no line is no line")
    need(jr.pilot_compressed_snapshots() in ("true", "false"), "the compressed setting is read from the pilot's settings file")
    need(jr.needs_seed(2053.8, "g:9", 60.0) is None, "a cold start that left a snapshot needs no seed")
    need(jr.needs_seed(0.5, None, 60.0) is None, "a cold start inside the start bound lets stage a replay from row 1")
    need(jr.needs_seed(2053.8, None, 60.0) is not None, "a cold start past the start bound with no snapshot is seeded")
    need(jr.needs_seed(None, None, 60.0) is not None, "a cold start that did not serve is seeded")
    text = (HERE / "journal_rehearsal.py").read_text()
    a0 = text[text.index("    def a0(self"):text.index("    def seed(self")]
    need('snapshot_line=' in a0 and "start_snapshot_line(facts[\"said\"])" in a0, "the cold start's record says why no snapshot was written, in the exchange's words")
    need("needs_seed(" in a0 and a0.rstrip().endswith("return self.seed()"),
         "a cold start that left no usable snapshot over a long journal runs the seed stage, never a skip")
    go = text[text.index("    def go(self"):text.index("    def b(self")]
    need("no snapshot to start from" in go and "not self.short" in go, "stage a refuses to start a long journal from row 1 again")
    seed = text[text.index("    def seed(self"):text.index("    def go(self")]
    need('facts["writer_statement_max_ms"]' in seed, "the seed start's record has the measure every start's record has")
    prepare = text[text.index("    def prepare(self"):text.index("    def guard(self")]
    need('"FBX_COMPRESSED_SNAPSHOTS": pilot_compressed_snapshots()' in prepare, "the exchange writes its snapshots as the pilot does")


def the_restore_is_fast():
    text = (HERE / "journal_rehearsal.py").read_text()
    body = text[text.index("def restore(stack"):text.index("def put_segments(")]
    need('"--section=pre-data", "--section=data"' in body and '"--section=post-data"' in body, "the journal's schema loads without its indexes, constraints and triggers; they come after the rows")
    need(body.index('"--section=pre-data", "--section=data"') < body.index("COPY public.journal") < body.index('"--section=post-data"'), "the rows load between the two sections")
    need("maintenance_work_mem=" in body and "max_wal_size" in body and "ALTER SYSTEM RESET max_wal_size" in body and "ALTER SYSTEM RESET checkpoint_timeout" in body,
         "the index builds get memory and the load is not cut by WAL checkpoints; the settings are put back before the stages measure anything")
    need("SELECT count(*) FROM journal" not in body and "coalesce(max(seq), 0)" not in body and 'chain["count"]' in body and 'chain["max"]' in body,
         "the row count and the head come from the one chain check, not two more scans of the table")
    need("parts[" in body and '"restore_parts"' in text, "each part of the restore is timed and kept in the result")
    runbook = (ROOT / "docs" / "pilot-runbook.md").read_text()
    section = runbook[runbook.index("## Rehearsing the upgrades on a copy of the real journal"):runbook.index("## A Bitcoin payment the node dropped")]
    need("about 30 minutes" not in section and "8,135 s" in section and "7,422 s" in section, "the runbook gives the measured restore, not the old guess")
    need("a0_cold_replay" in section and "a0_cold_start" in section and "a0_seed_snapshot" in section and "plant_restart_reason" in section, "the runbook lists the cold start stages")


def the_wiring():
    ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text()
    up = (ROOT / ".github" / "workflows" / "upgrade-snapshots.yml").read_text()
    job = ci[ci.index("\n  journal-rehearsal:\n"):ci.index("\n  ci-gate:\n")]
    sibling = ci[ci.index("\n  upgrade-rehearsal:\n"):ci.index("\n  journal-rehearsal:\n")]
    need("'journal-rehearsal')" in job and "'upgrade-rehearsal')" in sibling, "the small run is decided by the same class gate as its sibling upgrade-rehearsal")
    need("python3 -I check/journal_rehearsal_selftest.py" in job and 'python3 -I check/journal_rehearsal.py selftest --release "$(git rev-parse HEAD)" --previous "$(cat deploy/aws/pilot-release)"' in job,
         "the job runs the unit tests, then the small rehearsal from the release deploy/aws/pilot-release names to this commit")
    need("permissions:" not in job, "a job a pull request starts asks for no permissions")
    need("journal-rehearsal]" in ci[ci.index("\n  ci-gate:\n"):], "ci-gate waits for the small run")
    need("journal_rehearsal" not in up, "upgrade-snapshots, which the deploy waits for, is unchanged")
    need("'python3 -I check/journal_rehearsal_selftest.py'" in ci, "the selftests job runs these unit tests on a full run")
    classes = (HERE / "ci_classes.toml").read_text()
    need('journal-rehearsal = ["selftests", "journal-rehearsal"]' in classes and 'deep = ["journal-rehearsal",' in classes,
         "a change to the rehearsal runs the unit tests and the small run, and the nightly run runs it")
    classes = (HERE / "ci_classes.toml").read_text()
    for f in ("check/journal_rehearsal.py", "check/journal_rehearsal_selftest.py", "check/journal_rehearsal.compose.yaml"):
        need(f'"{f}" =' in classes, f"{f} has a CI class")
    runbook = (ROOT / "docs" / "pilot-runbook.md").read_text()
    need("## Rehearsing the upgrades on a copy of the real journal" in runbook and "python3 -I check/journal_rehearsal.py run" in runbook, "the runbook gives the command")


@contextlib.contextmanager
def account_fixture(work):
    generation = "a" * 32
    funds = {f"{asset}_{kind}": "0" for asset in ("btc", "usdt") for kind in ("available", "reserved", "held")}
    funds["fee_reserved"] = "0"
    routes = {"/v1/balance": funds, "/v1/orders/open": {"orders": []}, "/v1/fills": {"fills": []}}
    fixture = {"polls": 0, "reads": [], "failure": None}

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            status, response = 200, {"generation": generation, "watermark": {"gen": generation, "seq": 9 if fixture["polls"] < 3 else 10}}
            if self.path == "/v1/live":
                response = {"state": "serving"}
            elif self.path == "/v1/status":
                fixture["polls"] += 1
                if fixture["polls"] == 1:
                    status, response = 503, {"state": "resuming", "code": "resuming"}
                else:
                    response["state"] = "serving"
            elif self.path == "/v1/book?depth=3":
                response.update(bids=[], asks=[], as_of=None if 0 < fixture["polls"] < 4 else "2027-01-01T00:00:00Z")
            elif self.path == "/v1/leaderboard":
                response.update(ranked=[], unranked=[], operator=[], warming=fixture["polls"] < 5)
            elif self.path in routes:
                fixture["reads"].append((self.path, fixture["polls"]))
                if fixture["polls"] < 5:
                    status, response = 503, {"code": "stopped"}
                elif fixture["failure"] and fixture["failure"][0] == self.path:
                    _, status, response = fixture["failure"]
                else:
                    response.update(routes[self.path])
            self.send_response(status)
            self.end_headers()
            self.wfile.write(response if isinstance(response, bytes) else json.dumps(response).encode())

        def log_message(self, *args):
            return

    key = work / "read.json"
    key.write_text(json.dumps({"account": "fixture", "id": "read", "scope": "read", "secret": "00" * 32}))
    key.chmod(0o600)
    with HTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            stack = jr.Stack(work, "release", "previous", None, [], jr.budgets())
            stack.base = f"http://127.0.0.1:{server.server_port}"
            stack.accounts = [("fixture", key)]
            stack.head = lambda **kw: (10, 1)
            yield stack, fixture
        finally:
            server.shutdown()
            thread.join()


def the_account_state_waits_and_rejects_errors():
    with tempfile.TemporaryDirectory() as tmp, account_fixture(Path(tmp)) as (stack, fixture):
        need(jr.fbx_request.call(stack.base, "GET", "/v1/live")[0] == 200, "the fixture is live before its account state is ready")
        before = stack.state()
        routes = ["/v1/balance", "/v1/orders/open", "/v1/fills"]
        need(fixture["reads"] == [(route, 5) for route in routes], f"no account reads precede the serving writer, acknowledged head, book and leaderboard: {fixture['reads']}")
        need(jr.compare_states(before, {**before, "accounts": {"fixture": {**before["accounts"]["fixture"], "fills": [{"order": 4}]}}})
             == ["fixture: fills [] -> [{'order': 4}]"], "fills are part of the state comparison")
        fixture["polls"] = 5
        for route, status, response in (("/v1/balance", 503, {"code": "stopped"}), ("/v1/orders/open", 200, {}),
                                        ("/v1/fills", 503, b"unavailable")):
            fixture["failure"] = (route, status, response)
            fixture["reads"].clear()
            need(refused(stack.state, f"{route} answered {status} while taking the before state"), f"{route} HTTP {status} or invalid shape names the before state and yields no comparison value")
            need([got for got, _ in fixture["reads"]].count(route) == 1, f"{route} is read once even if it fails")


def the_bad_plant_leaves_the_format2_attempt_visible():
    with tempfile.TemporaryDirectory() as tmp, account_fixture(Path(tmp)) as (stack, fixture):
        fixture["polls"] = 5
        facts = {"served_s": 1, "replay_s": 1, "peak_memory_bytes": 1, "writer_statement_max_ms": 0,
                 "start_line": "start: from the launch", "said": [jr.LINES["no_file"], jr.LINES["bad_signature"]]}
        stack.tag = stack.trade_key = stack.place_step_file = lambda _: None
        stack.compose = lambda *args, **kw: None
        stack.rows_after = lambda _: []
        stack.read_keys = lambda: []
        stack.verifier = lambda _: {"verifier_ok": True, "rows": 10}
        stack.remove_step_file = lambda: None
        stack.restart = lambda label, env: facts

        def pending_seal(_):
            raise jr.Refused("the pending-seal order answered 409")

        stack.pending_seal = pending_seal
        result = {"stages": {}}

        class FixtureRun(jr.Run):
            def restart_plant(self):
                return

            def a0(self, release):
                self.short = True
                return True

            def started(self, label, env):
                if label == "plant_no_funding_file":
                    fixture["failure"] = ("/v1/balance", 503, {"code": "stopped"})
                elif label == "plant_bad_signature":
                    fixture["failure"] = None
                return facts, []

        stages = result["stages"]
        with contextlib.redirect_stdout(io.StringIO()):
            try:
                FixtureRun(stack, result).go({"funding": [{"operators": [{"signature": "00"}]}]},
                                             {"release": {"fbx-exchange": "release"}, "previous": {}}, {}, None)
            except jr.Refused:
                pass
        need(stages.get("plant_no_funding_file", {}).get("problems") == ["/v1/balance answered 503 while taking the after state"],
             f"the planted failure names the read and compares no HTTP error as state: {stages.get('plant_no_funding_file')}")
        need(stages.get("plant_bad_signature", {}).get("problems") == [], "the next plant still compares its own state")
        need(stages.get("b_format2_step", {}).get("problems") == ["the pending-seal order answered 409"], "the attempt to plant stage b's seal is reported under b_format2_step")
        need(all("b_format2_step" in stages.get(name, {}).get("skipped", "") for name in jr.STAGES[jr.STAGES.index("b_format2_step") + 1:]),
             "stages that require a successful format-2 step name b_format2_step as the reason they were skipped")


def the_cold_start_measures_the_snapshot():
    t = 1_798_844_472.0
    generation = "a" * 32
    start = stamp(t + 20, "start: from the launch, 0 passed over")
    snapshot = stamp(t + 23.25, f"replay: snapshot at {generation}:80000 after 80000 records")
    measure = getattr(jr, "replay_timing", lambda *args: {})
    need(measure([start, snapshot], t, t + 24.5) == {"replay_s": 20, "snapshot_write_s": 3.25, "replay_end_to_serving_s": 4.5},
         "the snapshot log measures the write separately from the full time between replay and serving")
    need(measure([start], t, t + 21).get("snapshot_write_s", "missing") is None, "a short replay has no startup snapshot write time")
    bounds = jr.budgets()
    snap = {"time": stamp(t + 22, "").split()[0].replace(".000000000", ".000000"), "body": {"covers_gen": generation, "covers_seq": 80000}}
    facts = {"served_s": 24.5, "replay_s": 20, "snapshot_write_s": 3.25, "replay_end_to_serving_s": 4.5, "peak_memory_bytes": 1, "within": 900,
             "nano_cpus": bounds["cpus"] * 10**9, "memory_limit_bytes": bounds["memory_bytes"], "memory_swap_bytes": bounds["memory_bytes"],
             "oom_killed": False, "restarts": "0", "start_line": start.split(" ", 1)[1], "said": [snapshot.split(" ", 1)[1]], "attempts": []}
    got = []
    stack = jr.argparse.Namespace(bounds=bounds, head=lambda: (79999, 1), started_at=lambda: t, restart=lambda *a, **kw: facts,
                                  verifier=lambda *a, **kw: {"rows": 79999, "verifier_s": 20, "verifier_ok": True, "verifier_peak_memory_bytes": 1,
                                                             "verifier_exit": 0, "verifier_said": "REPLAY ok"},
                                  slow_statements=lambda _: (0, []), psql=lambda *args: json.dumps(snap), compose=lambda *a, **kw: None,
                                  object_size=lambda key: got.append(key) or 43210)
    result = {"stages": {}}
    with contextlib.redirect_stdout(io.StringIO()):
        jr.Run(stack, result).a0({"fbx-exchange": "release"})
    measured = result["stages"]["a0_cold_start"]["measured"]
    need(got == [f"snapshots/{generation}/{80000:020}"] and measured.get("snapshot_bytes") == 43210
         and measured.get("snapshot_write_s") == 3.25 and measured.get("replay_end_to_serving_s") == 4.5,
         f"the cold start records the throwaway object's size and both startup intervals: {measured}")


def main():
    for case in (the_loopback_guard, the_checksum_refusal, the_backup_chain, the_dump_input, the_pending_seal_holds_only_its_own_outcome, the_segment_objects, the_row_judge, the_state_compare,
                 the_bounds_come_from_the_code, the_refusal_lines_are_the_codes, the_reader_release_is_detected, the_work_directory_and_keys, the_restart_reasons,
                 the_cold_start_stages, the_cold_start_is_recorded_not_bounded, the_cold_start_leaves_a_snapshot_for_stage_a, the_restore_is_fast, the_wiring,
                 the_account_state_waits_and_rejects_errors, the_bad_plant_leaves_the_format2_attempt_visible, the_cold_start_measures_the_snapshot):
        case()
    if FAILS:
        sys.exit(f"FAIL: {len(FAILS)} of {CASES[0]} journal rehearsal cases")
    print(f"PASS: the journal rehearsal's guard keeps the stack on loopback and its own services, refuses an archive that does not match its manifest, "
          f"rebuilds the journal only from a full chain of backups, and judges rows, states and bounds from the code ({CASES[0]} cases)")


if __name__ == "__main__":
    main()
