"""Automatic benchmark of the applied improvements."""
import json
import os
import sys
import unittest
from datetime import date, timedelta

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from support import Base, read_text, now_ts, paused, req, result  # noqa: E402


def d(days_ago):
    return (date.today() - timedelta(days=days_ago)).isoformat()


class BenchmarkTest(Base):
    """Generic benchmark: the card's impact (money wasted) before the change against the days since."""

    def run_bench(self, rec, rows):
        con = self.t.connect()
        con.executemany("INSERT OR REPLACE INTO recs_hist(day, id, status, impact, metric) VALUES(?,?,?,?,?)", rows)
        con.commit()
        self.t.set_lang("en")
        self.t.set_currency("USD")
        self.t.attach_history(con, [rec])
        self.t.attach_applied(con, [rec])
        self.t.attach_benchmark(con, [rec])
        con.close()
        return rec

    def rec(self, status="ok", **kw):
        return dict({"id": "x", "status": status, "impact": 1.0, "metric": 1}, **kw)

    def test_it_compares_the_14_days_before_the_change_with_the_days_since(self):
        rows = [(d(i), "x", "todo", 10.0, 1) for i in range(20, 10, -1)] + \
               [(d(i), "x", "ok", 4.0, 1) for i in range(10, 0, -1)]
        bm = self.run_bench(self.rec("ok"), rows)["benchmark"]
        self.assertEqual((bm["verdict"], bm["days"], bm["day"]), ("better", 10, d(10)))
        self.assertAlmostEqual(bm["before"], 10.0)
        self.assertAlmostEqual(bm["after"], 4.0)
        self.assertAlmostEqual(bm["pct"], -60.0)
        self.assertIn("10.00 $ → 4.00 $ (-60%)", bm["text"])
        self.assertIn("working", bm["text"])

    def test_it_waits_for_a_full_week(self):
        rows = [(d(i), "x", "todo", 10.0, 1) for i in range(15, 5, -1)] + \
               [(d(i), "x", "ok", 2.0, 1) for i in range(3, 0, -1)]
        bm = self.run_bench(self.rec("ok"), rows)["benchmark"]
        self.assertEqual((bm["verdict"], bm["days"]), ("waiting", 3))
        self.assertIn("measuring: 3 of 7 day(s)", bm["text"])

    def test_without_data_from_before_the_change_it_cannot_judge(self):
        rows = [(d(i), "x", "ok", 4.0, 1) for i in range(10, 0, -1)]
        bm = self.run_bench(self.rec("ok"), rows)["benchmark"]
        self.assertEqual(bm["verdict"], "nobase")
        self.assertIsNone(bm["before"])
        self.assertIn("4.00 $ after the change", bm["text"])
        self.assertIn("no data from before the change", bm["text"])

    def test_small_moves_are_no_clear_change_and_big_ones_are_worse(self):
        base = [(d(i), "x", "todo", 10.0, 1) for i in range(20, 10, -1)]
        same = base + [(d(i), "x", "ok", 11.0, 1) for i in range(10, 0, -1)]
        self.assertEqual(self.run_bench(self.rec("ok"), same)["benchmark"]["verdict"], "same")
        worse = base + [(d(i), "x", "warn", 15.0, 1) for i in range(10, 0, -1)]
        bm = self.run_bench(self.rec("warn"), worse)["benchmark"]
        self.assertEqual((bm["verdict"], bm["days"]), ("worse", 10))
        self.assertIn("not improving", bm["text"])

    def test_pending_or_informational_cards_have_no_benchmark(self):
        rows = [(d(i), "x", "todo", 10.0, 1) for i in range(10, 0, -1)]
        self.assertIsNone(self.run_bench(self.rec("todo"), rows)["benchmark"])
        self.assertIsNone(self.run_bench(self.rec("info"), rows)["benchmark"])

    def test_the_day_it_was_applied_from_the_dashboard_is_the_change_day(self):
        rows = [(d(i), "x", "todo", 10.0, 1) for i in range(8, 4, -1)] + \
               [(d(i), "x", "ok", 4.0, 1) for i in range(3, 0, -1)]
        rec = self.rec("ok", applied={"day": d(3), "before": None, "after": None, "days": 0})
        bm = self.run_bench(rec, rows)["benchmark"]
        self.assertEqual((bm["day"], bm["days"], bm["verdict"]), (d(3), 3, "waiting"))

    def test_the_text_is_translated(self):
        bm = self.run_bench(self.rec("ok"), [(d(i), "x", "todo", 10.0, 1) for i in range(20, 10, -1)]
                            + [(d(i), "x", "ok", 4.0, 1) for i in range(10, 0, -1)])["benchmark"]
        self.t.set_lang("es")
        self.t.set_currency("USD")
        text = self.t.benchmark_text(bm)
        self.assertIn("10,00 $ → 4,00 $", text)
        self.assertIn("funciona", text)


class ExplicitBenchmarkTest(Base):
    """Cards that measure their own benchmark: pauses (share of the spend) and reads (big reads per day)."""

    def settings(self, hooks):
        with open(os.path.join(self.home, ".claude", "settings.json"), "w") as f:
            json.dump({"hooks": hooks}, f)

    def seen(self, key, days):
        con = self.t.connect()
        con.execute("INSERT OR REPLACE INTO seen(key, ts) VALUES (?, ?)", (key, now_ts(days * 1440)))
        con.commit()
        con.close()

    def test_pauses_benchmark_is_the_share_of_the_spend(self):
        self.write("a.jsonl", paused("s1", 20) + paused("s2", 15) + paused("s3", 12))
        self.settings({"UserPromptSubmit": [{"hooks": [{"type": "command", "command": "python3 x.py"}]}]})
        self.t.ingest()
        self.seen("gap_hook", 10)
        self.t.set_lang("en")
        self.t.set_currency("USD")
        c = next(r for r in self.t.data(90, self.t.ALL)["recs"] if r["id"] == "gaps")
        bm = c["benchmark"]
        self.assertEqual((bm["verdict"], bm["unit"], bm["days"]), ("better", "percent", 10))
        self.assertAlmostEqual(bm["before"], 50.0, places=1)
        self.assertAlmostEqual(bm["after"], 0.0, places=1)
        self.assertIn("50.0% → 0.0% (-100%)", bm["text"])

    def big_read(self, sid, days_ago):
        mid = f"{sid}_r"
        return [req(sid, mid, days_ago * 1440, 50_000, 1_000, tools=(("Read", {"file_path": "/w/a.py"}),)),
                result(f"{mid}_0", 50_000)]

    def test_reads_benchmark_is_big_reads_per_day_before_and_after_the_hook(self):
        self.settings({"PreToolUse": [{"matcher": "Read", "hooks": [{"type": "command", "command": "python3 x.py"}]}]})
        self.write("a.jsonl", self.big_read("s1", 15))
        self.t.ingest()
        self.seen("read_guard", 10)
        self.t.set_lang("en")
        self.t.set_currency("USD")
        c = next(r for r in self.t.data(30, self.t.ALL)["recs"] if r["id"] == "reads")
        bm = c["benchmark"]
        self.assertEqual((bm["verdict"], bm["unit"], bm["days"]), ("better", "rate", 10))
        self.assertAlmostEqual(bm["before"], 1 / 7.0, places=3)
        self.assertAlmostEqual(bm["after"], 0.0)
        self.assertIn("/day", bm["text"])
        self.assertIn("(-100%)", bm["text"])


class BenchmarkReportsTest(Base):
    def test_the_improvements_file_includes_the_benchmark(self):
        self.t.set_lang("en")
        self.t.set_currency("USD")
        rec = {"id": "x", "title": "T", "status": "ok", "impact": 1.0, "evidence": "e", "action": "a", "verify": "v",
               "tradeoff": "t", "tools": [], "prompt": "",
               "benchmark": {"verdict": "better", "unit": "money", "before": 10.0, "after": 4.0, "pct": -60.0,
                             "days": 10, "day": d(10), "text": "10.00 $ → 4.00 $ (-60%) · working"}}
        self.t.write_recs_file([rec], {"cost": 1.0})
        self.assertIn("- **Benchmark:** 10.00 $ → 4.00 $ (-60%) · working", read_text(self.t.recs_file_path()))

    def test_the_weekly_digest_has_a_benchmark_section(self):
        self.t.set_lang("en")
        self.t.set_currency("USD")
        today = date.today()
        monday = today - timedelta(days=today.weekday() + 7)
        con = self.t.connect()
        rows = [((monday - timedelta(days=i)).isoformat(), "x", "todo", 10.0, 1) for i in range(1, 11)]
        rows += [((monday + timedelta(days=i)).isoformat(), "x", "ok", 4.0, 1) for i in range(7)]
        con.executemany("INSERT OR REPLACE INTO recs_hist(day, id, status, impact, metric) VALUES(?,?,?,?,?)", rows)
        con.commit()
        con.close()
        md = self.t.digest(monday)
        self.assertIn("## Improvements benchmark", md)
        self.assertIn("- x: 10.00 $ → 4.00 $ (-60%) · working", md)
        js = json.loads(self.t.digest(monday, as_json=True))
        self.assertEqual(js["improvements_benchmark"][0]["verdict"], "better")
        self.assertEqual(js["improvements_benchmark"][0]["days"], 7)


if __name__ == "__main__":
    unittest.main()
