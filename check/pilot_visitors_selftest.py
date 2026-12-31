import datetime as dt
import json
import runpy
import tempfile
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "deploy/aws/pilot-visitors.py"


def at(day, hour):
    return int(dt.datetime(2026, 12, day, hour, tzinfo=dt.timezone.utc).timestamp())


def main():
    if not SCRIPT.exists():
        raise SystemExit("FAIL: the pilot visitor counter and report do not exist")
    api = runpy.run_path(str(SCRIPT))
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        db = root / "visitors.sqlite"
        access = root / "front-access.log"
        counts = api["Counts"](db, at(1, 0))
        address, agent = "2001:db8::a", "Mozilla private-agent-string"
        view = "/?utm_source=Launch&ref=partner&ignored=private-query"
        ref = "https://source.example.test:9443/private-path?token=private-token"
        counts.observe(at(1, 1), "/", address, agent, "")
        counts.observe(at(29, 22), view, address, agent, ref)
        counts.observe(at(29, 23), "/index.html", address, agent, "")
        counts.observe(at(29, 23), "/docs/?ref=bad%40example.test", address, agent, "https://[2001:db8::a]/")
        counts.observe(at(29, 23), "/market/", "192.0.2.5", "Googlebot/2.1", "")
        counts.observe(at(29, 23), "/app.js", address, agent, ref)
        counts.observe(at(30, 0), "/", address, agent, ref)
        counts.observe(at(30, 1), "/", address, agent, ref)
        counts.prune(at(30, 2))
        counts.db.close()

        work = root / "funnel"
        work.mkdir()
        for name, data in {
            "started": "person-one|2026-12-29T23:15:00Z\nperson-two|2026-12-29T23:16:00Z\n",
            "verified": "person-one|2026-12-29T23:17:00Z\n",
            "totp": "person-one|2026-12-30T00:01:00Z\n",
            "accounts": "account-one|person-one\n",
            "journal": "".join(f"{kind}|account-one|2026-12-30T00:10:00Z\n" for kind in
                               ("account_opened", "faucet_credit", "order_accepted", "fill")),
            "visitor-events": (
                "2026-12-29|sign_up_opened|sign-up|2\n"
                "2026-12-29|sign_up_left|signup-code|1\n"
                "2026-12-29|sign_up_left|signup-authenticator|1\n"
                "2026-12-30|first_order_placed|trade|1\n"
            ),
        }.items():
            (work / name).write_text(data)
        (root / "front-access.log.1").write_text(json.dumps({
            "ts": at(29, 23), "status": 200, "route": "/",
        }) + "\n")
        access.write_text(json.dumps({"ts": at(30, 0), "status": 502, "route": "other"}) + "\n")
        report = api["report"](db, access, work, at(29, 23), at(30, 2))
        first, second = report["days"]["2026-12-29"], report["days"]["2026-12-30"]
        assert first["page"] == {"/": 1, "/docs/": 1, "/market/": 1}, first
        assert first["distinct"] == {"browser": 1, "known-bot": 1}, first
        assert first["referrer"] == {"(none)": 2, "(other)": 1}, first
        assert second["distinct"] == {"browser": 1}, second
        assert report["total"]["distinct"] == {"browser": 2, "known-bot": 1}, report
        assert first["funnel"]["Create an account opened"] == 2, first
        assert first["funnel"]["first fill"] == 1 and first["stops"]["sign-up accepted"] == 1, first
        assert first["events"] == {"sign_up_left/signup-code": 1, "sign_up_left/signup-authenticator": 1,
                                   "sign_up_opened/sign-up": 2}, first
        assert second["events"] == {"first_order_placed/trade": 1}, second
        assert api["front_fives"](access, at(29, 23), at(30, 2)) == 1
        whole = api["report"](db, access, work, at(29, 22), at(30, 2))
        assert whole["total"]["utm_source"] == {"launch": 1}, whole
        assert whole["total"]["ref"] == {"partner": 1, "(other)": 1}, whole
        assert whole["days"]["2026-12-29"]["distinct"] == first["distinct"], whole
        assert whole["days"]["2026-12-29"]["referrer"]["source.example.test"] == 1, whole
        stored = db.read_bytes() + json.dumps(whole).encode()
        for private in (address, agent, "private-path", "private-token", "private-query", "person-one",
                        "account-one", "bad@example.test", "Googlebot/2.1"):
            assert private.encode() not in stored, private
        counts = api["Counts"](db, at(30, 1))
        counts.observe(at(30, 1), "/", address, agent, ref)
        restarted = api["report"](db, access, work, at(30, 0), at(30, 2))
        assert restarted["total"]["coverage"]["counter-restarts"] == 1, restarted
        counts.prune(at(30, 2) + 30 * 86400)
        assert counts.db.execute("SELECT count(*) FROM counts").fetchone()[0] == 0
        counts.db.close()
        record = root / "visitors-daily.jsonl"
        entry = {"day": "2026-12-29", **whole["days"]["2026-12-29"]}
        line = json.dumps(entry)
        api["keep_day"](record, "2026-12-29", line)
        api["keep_day"](record, "2026-12-29", line)
        assert record.read_text().splitlines() == [line]
        assert record.stat().st_mode & 0o077 == 0
    print("PASS: visitor counts span UTC days, deduplicate browsers, split bots, retain only safe labels and write one private daily line")


def machine():
    import subprocess
    import sys
    api = runpy.run_path(str(SCRIPT))
    fetches = (
        ("/llms.txt", "Mozilla/5.0 (compatible; GPTBot/1.2; +https://openai.com/gptbot)", "8.8.4.4", "GPTBot"),
        ("/llms-full.txt?token=private-query", "ClaudeBot/1.0", "8.8.4.5", "ClaudeBot"),
        ("/agents/", "Mozilla/5.0 PerplexityBot/1.0", "8.8.4.6", "PerplexityBot"),
        ("/agents/index.html", "CCBot/2.0 (https://commoncrawl.org/faq/)", "8.8.4.7", "CCBot"),
        ("/openapi.json", "python-requests/2.31.0", "8.8.4.8", "python-requests"),
        ("/api-index.json", "curl/8.5.0", "8.8.4.9", "curl"),
        ("/robots.txt", "Mozilla/5.0 (compatible; Google-Extended)", "8.8.4.10", "Google-Extended"),
        ("/sitemap.xml", "mcp-client/0.3 private-agent-string", "8.8.4.11", "MCP client"),
        ("/.well-known/api-catalog", "", "8.8.4.12", "none"),
        ("/llms.txt", "Mozilla/5.0 (X11; Linux x86_64) Firefox/130.0", "8.8.4.13", "browser"),
        ("/llms.txt", "Mozilla/5.0 Googlebot/2.1", "8.8.4.14", "Googlebot"),
        ("/llms.txt", "curl/8.5.0", "10.1.2.3", "(ours)"),
        ("/llms.txt", "curl/8.5.0", "127.0.0.1", "(ours)"),
        ("/llms.txt", "curl/8.5.0", "fd00::7", "(ours)"),
    )
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        db = root / "visitors.sqlite"
        counts = api["Counts"](db, at(30, 0))
        for path, agent, address, _family in fetches:
            counts.observe(at(30, 1), path, address, agent, "")
        counts.observe(at(30, 1), "/nothing-here", "8.8.4.4", "curl/8.5.0", "")
        counts.db.close()
        got = sorted(api["machine_rows"](db, at(30, 0), at(30, 2)))
        want = {}
        for path, _agent, _address, family in fetches:
            key = ("2026-12-30", path.split("?")[0].replace("/agents/index.html", "/agents/"), family)
            want[key] = want.get(key, 0) + 1
        assert got == sorted((*key, n) for key, n in want.items()), got
        assert api["machine_rows"](db, at(30, 2), at(30, 3)) == []
        empty = root / "access.log"
        empty.write_text("")
        for name in ("started", "verified", "totp", "accounts", "journal", "visitor-events"):
            (root / name).write_text("")
        report = api["report"](db, empty, root, at(30, 0), at(30, 2))
        assert report["total"]["page"] == {}, report
        assert set(report["total"]) == set(api["DIMENSIONS"]), report
        stored = db.read_bytes()
        for private in ("8.8.4", "10.1.2.3", "private-query", "private-agent-string", "Firefox", "mcp-client"):
            assert private.encode() not in stored, private
        shown = subprocess.run([sys.executable, "-I", str(SCRIPT), "machine", str(at(30, 0)), str(at(30, 2)),
                                "--database", str(db)], capture_output=True, text=True, check=True).stdout.splitlines()
        assert "2026-12-30|/llms.txt|GPTBot|1" in shown and "2026-12-30|/llms.txt|(ours)|3" in shown, shown
        assert not any("8.8.4" in line for line in shown), shown
    print("PASS: the visitor counter counts each machine-readable file by client family, keeps our own networks apart and stores no address or agent text")


def ours_split():
    import os
    import subprocess
    import sys
    api = runpy.run_path(str(SCRIPT))
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        db = root / "visitors.sqlite"
        listed = root / "ours-networks"
        listed.write_text("# our own networks\n198.51.100.0/24\n2001:db8:77::/48\n")
        counts = api["Counts"](db, at(30, 0), ours=listed)
        agent = "Mozilla private-agent-string"
        counts.observe(at(30, 1), "/", "198.51.100.7", agent, "")
        counts.observe(at(30, 1), "/docs/?ref=ours", "2001:db8:77::1", agent, "https://ours.example.test/")
        counts.observe(at(30, 1), "/", "10.1.2.3", agent, "")
        counts.observe(at(30, 1), "/", "8.8.4.4", agent, "")
        counts.observe(at(30, 1), "/llms.txt", "198.51.100.8", "curl/8.5.0", "")
        counts.observe(at(30, 1), "/openapi.json", "8.8.4.4", "curl/8.5.0", "")
        listed.write_text("198.51.100.0/24\n203.0.113.0/24\nnot-a-network\n")
        os.utime(listed, (at(30, 1) + 5, at(30, 1) + 5))
        counts.observe(at(30, 1), "/llms.txt", "203.0.113.9", "curl/8.5.0", "")
        counts.observe(at(30, 1), "/", "2001:db8:77::1", agent, "")
        counts.db.close()
        empty = root / "access.log"
        empty.write_text("")
        for name in ("started", "verified", "totp", "accounts", "journal", "visitor-events"):
            (root / name).write_text("")
        report = api["report"](db, empty, root, at(30, 0), at(30, 2))
        total = report["total"]
        assert total["page"] == {"/": 1}, total
        assert total["distinct"] == {"browser": 1}, total
        assert total["referrer"] == {"(none)": 1}, total
        assert total["funnel"]["front page seen"] == 1, total
        assert total["ours"] == {"page views": 4}, total
        got = api["machine_rows"](db, at(30, 0), at(30, 2))
        assert got == [("2026-12-30", "/llms.txt", "(ours)", 2), ("2026-12-30", "/openapi.json", "curl", 1)], got
        assert api["split_from"](db) == at(30, 0), api["split_from"](db)
        stored = db.read_bytes()
        for private in ("198.51.100", "203.0.113", "2001:db8:77", "ours.example.test", "private-agent-string"):
            assert private.encode() not in stored, private
        shown = subprocess.run([sys.executable, "-I", str(SCRIPT), "report", str(at(30, 0)), str(at(30, 2)), str(root),
                                "--database", str(db), "--access", str(empty)],
                               capture_output=True, text=True, check=True).stdout
        assert "ours excluded from every count above" in shown and "page views 4" in shown, shown
        assert "from 2026-12-30 00:00 UTC" in shown, shown
        fresh = root / "fresh.sqlite"
        counts = api["Counts"](fresh, at(30, 0), ours=root / "missing-file")
        counts.observe(at(30, 1), "/", "10.1.2.3", agent, "")
        counts.observe(at(30, 1), "/", "198.51.100.7", agent, "")
        counts.db.close()
        lone = api["report"](fresh, empty, root, at(30, 0), at(30, 2))["total"]
        assert lone["page"] == {"/": 1} and lone["ours"] == {"page views": 1}, lone
    print("PASS: the visitor counter tells our own networks from outside at count time, re-reads the file when it changes, and shows when the split began")


if __name__ == "__main__":
    main()
    machine()
    ours_split()
