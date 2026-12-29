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
                "2026-12-30|navigation_used|not-a-known-view|9\n"
            ),
        }.items():
            (work / name).write_text(data)
        (root / "front-access.log.1").write_text(json.dumps({
            "ts": at(29, 23), "status": 400, "route": "sign-up-submit",
        }) + "\n")
        access.write_text(json.dumps({"ts": at(30, 0), "status": 502, "route": "other"}) + "\n")
        report = api["report"](db, access, work, at(29, 23), at(30, 2))
        first, second = report["days"]["2026-12-29"], report["days"]["2026-12-30"]
        assert first["page"] == {"/": 1, "/docs/": 1, "/market/": 1}, first
        assert first["distinct"] == {"browser": 1, "known-bot": 1}, first
        assert first["referrer"] == {"(none)": 2, "(other)": 1}, first
        assert second["distinct"] == {"browser": 1}, second
        assert report["total"]["distinct"] == {"browser": 2, "known-bot": 1}, report
        assert first["funnel"]["sign-up submitted"] == 1, first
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


if __name__ == "__main__":
    main()
