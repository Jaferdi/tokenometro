"""Dynamic findings: slices of your own data whose cost per turn stands out, with their component and benchmark."""
import json
import os
import sys
import unittest
from datetime import date, timedelta

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from support import Base, record, now_ts  # noqa: E402


def d(days_ago):
    return (date.today() - timedelta(days=days_ago)).isoformat()


def turn(sid, mid, minutes_ago, cwd, branch=None, inp=100_000, cw5=0):
    rec = json.loads(record(sid, now_ts(minutes_ago), mid, inp=inp, cwd=cwd))
    if branch:
        rec["gitBranch"] = branch
    if cw5:
        rec["message"]["usage"]["cache_creation_input_tokens"] = cw5
    return json.dumps(rec)


class DynamicTest(Base):
    clients = {"clients": {"acme": ["/work/acme/"], "beta": ["/work/beta/"]}}

    def recs(self, days=30):
        self.t.ingest()
        con = self.t.connect()
        prices = self.t.load_prices()
        C, T = self.t.cost_expr(prices), self.t.cost_terms(prices)
        self.t.set_lang("en")
        self.t.set_currency("USD")
        try:
            return self.t.dynamic_recs(con, "day >= ?", [d(days)], C, T)
        finally:
            con.close()

    def heavy_and_light(self):
        lines = [turn(f"h{i % 6}", f"ho{i}", 20 * 1440 + 60 + i, "/work/acme/heavy", "feature/big", inp=300_000) for i in range(15)]
        lines += [turn(f"h{i % 6}", f"hr{i}", 60 + i, "/work/acme/heavy", "feature/big", inp=500_000) for i in range(10)]
        lines += [turn(f"l{i % 6}", f"lo{i}", 20 * 1440 + 120 + i, "/work/beta/light", "main", inp=100_000) for i in range(15)]
        lines += [turn(f"l{i % 6}", f"lr{i}", 200 + i, "/work/beta/light", "main", inp=100_000) for i in range(30)]
        return lines

    def test_finds_the_slice_that_costs_more_per_turn_with_its_component_and_benchmark(self):
        self.write("a.jsonl", self.heavy_and_light())
        recs = self.recs()
        self.assertEqual(len(recs), 1)  # project, branch and client are the same sessions: one card
        c = recs[0]
        self.assertRegex(c["id"], r"^dyn-[0-9a-f]{8}$")
        self.assertEqual(c["status"], "todo")
        self.assertIn("3.8× more per turn in project /work/acme/heavy", c["title"])
        self.assertAlmostEqual(c["impact"], 28.0, places=1)
        self.assertAlmostEqual(c["metric"], 1.52, places=2)
        self.assertTrue(c["metric_money"])
        self.assertEqual(c["sample"], {"sessions": 6, "days": 2})
        self.assertIn("uncached input", c["evidence"])
        self.assertIn("new uncached text", c["action"])
        bm = c["benchmark"]
        self.assertEqual((bm["verdict"], bm["unit"], bm["days"]), ("worse", "money", 7))
        self.assertAlmostEqual(bm["before"], 1.2, places=2)
        self.assertAlmostEqual(bm["after"], 2.0, places=2)
        self.t.set_lang("es")
        self.t.dismiss_rec(c["id"])  # the id is valid for the dashboard buttons too

    def test_the_dominant_component_picks_the_advice(self):
        lines = [turn(f"h{i % 6}", f"h{i}", 90 + i, "/work/acme/heavy", inp=1_000, cw5=400_000) for i in range(25)]
        lines += [turn(f"l{i % 6}", f"l{i}", 200 + i, "/work/beta/light", inp=100_000) for i in range(30)]
        self.write("a.jsonl", lines)
        [c] = self.recs()
        self.assertIn("cache writes", c["evidence"])
        self.assertIn("/clear", c["action"])
        self.assertAlmostEqual(c["impact"], (2.004 - 0.4) * 25, places=1)

    def test_nothing_when_all_slices_cost_the_same_per_turn(self):
        lines = [turn(f"s{i % 8}", f"m{i}", 60 + i, "/work/acme/a" if i % 2 else "/work/beta/b", inp=100_000) for i in range(60)]
        self.write("a.jsonl", lines)
        self.assertEqual(self.recs(), [])

    def test_slices_with_too_few_turns_are_ignored(self):
        lines = [turn("h0", f"h{i}", 60 + i, "/work/acme/heavy", inp=500_000) for i in range(5)]
        lines += [turn(f"l{i % 6}", f"l{i}", 90 + i, "/work/beta/light", inp=100_000) for i in range(40)]
        self.write("a.jsonl", lines)
        self.assertEqual(self.recs(), [])

    def test_the_data_endpoint_carries_the_dynamic_card_with_its_benchmark_text(self):
        self.write("a.jsonl", self.heavy_and_light())
        self.t.ingest()
        self.t.set_lang("en")
        self.t.set_currency("USD")
        r = self.t.data(30, self.t.ALL)
        dyn = [x for x in r["recs"] if x["id"].startswith("dyn-")]
        self.assertEqual(len(dyn), 1)
        c = dyn[0]
        self.assertIn(c["stage"], ("study", "shown"))  # the normal study funnel applies to it
        self.assertEqual(c["benchmark"]["verdict"], "worse")
        self.assertIn("→", c["benchmark"]["text"])
        self.assertIn("not improving", c["benchmark"]["text"])
        json.dumps(c)


if __name__ == "__main__":
    unittest.main()
