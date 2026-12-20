"""Recommendation cards and detectors."""
import json
import os
import sys
import unittest
from datetime import datetime, timedelta

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from support import read, record, Base, now_ts, turn, paused, subagent, req, result  # noqa: E402


class PausesCardTest(Base):
    HOOK = {"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": "python3 x.py"}]}]}}

    def card(self, hook, since=None):
        with open(os.path.join(self.home, ".claude", "settings.json"), "w") as f:
            json.dump(self.HOOK if hook else {}, f)
        self.t.ingest()
        if since is not None:
            con = self.t.connect()
            con.execute("INSERT OR REPLACE INTO seen(key, ts) VALUES ('gap_hook', ?)", (now_ts(since * 1440),))
            con.commit()
            con.close()
        return [r for r in self.t.data(90, self.t.ALL)["recs"] if r["id"] == "gaps"]

    def test_without_the_hook_it_is_pending_and_offers_the_prompt(self):
        self.write("a.jsonl", paused("s1", 3))
        [c] = self.card(False)
        self.assertEqual((c["status"], c["metric"]), ("todo", 1))
        self.assertTrue(c["prompt"] and c["tools"])

    def test_a_new_hook_is_under_review_for_a_week_and_earlier_pauses_today_do_not_count(self):
        self.write("a.jsonl", paused("s1", 3) + paused("s2", 0))
        [c] = self.card(True)
        self.assertEqual((c["status"], c["metric"], c["prompt"], c["tools"]), ("warn", 0, "", []))
        self.assertIn((datetime.now() + timedelta(days=7)).strftime("%Y-%m-%d"), c["evidence"])

    def test_after_a_week_with_cheaper_pauses_it_is_done(self):
        self.write("a.jsonl", paused("s1", 20) + paused("s2", 15) + paused("s3", 12))
        [c] = self.card(True, since=10)
        self.assertEqual((c["status"], c["metric"]), ("ok", 0))

    def test_after_a_week_with_the_same_pauses_it_stays_under_review(self):
        self.write("a.jsonl", paused("s1", 20) + paused("s2", 15) + paused("s3", 5) + paused("s4", 3))
        [c] = self.card(True, since=10)
        self.assertEqual((c["status"], c["metric"]), ("warn", 2))

    def test_removing_the_hook_goes_back_to_pending(self):
        self.write("a.jsonl", paused("s1", 3))
        self.card(True, since=10)
        [c] = self.card(False)
        self.assertEqual(c["status"], "todo")
        con = self.t.connect()
        self.assertIsNone(con.execute("SELECT ts FROM seen WHERE key='gap_hook'").fetchone())
        con.close()

    def test_the_hook_is_judged_by_pauses_share_of_the_spend_not_dollars_per_week(self):
        # other spend in the "before" window: 10 turns of 5M input tokens (200 $) against 60 $ of paused sessions
        pad = [json.dumps(json.loads(record("pad", now_ts(15 * 1440 + i), f"pad{i}", inp=5_000_000))) for i in range(10)]
        self.write("a.jsonl", paused("b1", 20) + paused("b2", 16) + paused("b3", 13) + pad + paused("a1", 5))
        [c] = self.card(True, since=10)
        # pauses cost $7/week after against $21/week before (less than half), but they weigh 50 % of the spend after
        # against 12 % before: dollars per week would call it fixed, the share keeps it under review
        self.assertEqual((c["status"], c["metric"]), ("warn", 1))
        self.assertIn("50%", c["evidence"])
        self.assertIn("12%", c["evidence"])


class ReadsCardTest(Base):
    HOOK = {"hooks": {"PreToolUse": [{"matcher": "Read", "hooks": [{"type": "command", "command": "python3 x.py"}]}]}}

    def big_read(self, sid, days_ago):
        mid = f"{sid}_r"
        return [req(sid, mid, days_ago * 1440, 50_000, 1_000, tools=(("Read", {"file_path": "/w/a.py"}),)),
                result(f"{mid}_0", 50_000)]

    def card(self, hook, since=None):
        with open(os.path.join(self.home, ".claude", "settings.json"), "w") as f:
            json.dump(self.HOOK if hook else {}, f)
        self.t.ingest()
        if since is not None:
            con = self.t.connect()
            con.execute("INSERT OR REPLACE INTO seen(key, ts) VALUES ('read_guard', ?)", (now_ts(since * 1440),))
            con.commit()
            con.close()
        return next(r for r in self.t.data(30, self.t.ALL)["recs"] if r["id"] == "reads")

    def test_without_the_hook_it_asks_for_it(self):
        self.write("a.jsonl", self.big_read("s1", 3))
        c = self.card(False)
        self.assertEqual((c["status"], c["metric"]), ("todo", 1))
        self.assertTrue(c["prompt"])

    def test_with_the_hook_and_no_big_reads_since_it_is_done(self):
        self.write("a.jsonl", self.big_read("s1", 20))
        c = self.card(True, since=10)
        self.assertEqual((c["status"], c["metric"], c["prompt"]), ("ok", 0, ""))
        self.assertNotIn("PreToolUse", c["action"])
        self.assertIn((datetime.now() - timedelta(days=10)).strftime("%Y-%m-%d"), c["evidence"])

    def test_with_the_hook_big_reads_since_keep_it_under_review(self):
        self.write("a.jsonl", self.big_read("s1", 20) + self.big_read("s2", 3))
        c = self.card(True, since=10)
        self.assertEqual((c["status"], c["metric"], c["prompt"]), ("warn", 1, ""))
        self.assertNotIn("PreToolUse", c["action"])

    def test_with_the_hook_and_nothing_big_in_the_period_the_card_stays_and_says_it_works(self):
        # the only big read is older than the period shown, so the card has no bad reads to report
        self.write("a.jsonl", self.big_read("s1", 40))
        c = self.card(True, since=10)
        self.assertEqual((c["status"], c["metric"]), ("ok", 0))
        self.assertNotIn("every reply", c["evidence"])


class OpusAgentsCardTest(Base):
    def plugin(self, agents, copies=()):
        """An enabled plugin whose agents set model: opus, and optional ~/.claude/agents/<name>-sonnet.md copies."""
        cl = os.path.join(self.home, ".claude")
        os.makedirs(os.path.join(cl, "agents"), exist_ok=True)
        with open(os.path.join(cl, "settings.json"), "w") as f:
            json.dump({"env": {"CLAUDE_CODE_SUBAGENT_MODEL": "sonnet"}, "enabledPlugins": {"tools@market": True}}, f)
        pdir = os.path.join(cl, "plugins", "cache", "market", "tools", "1.0.0", "agents")
        os.makedirs(pdir, exist_ok=True)
        for name in agents:
            with open(os.path.join(pdir, name + ".md"), "w") as f:
                f.write(f"---\nname: {name}\ndescription: x\nmodel: opus\n---\nbody\n")
        for name in copies:
            with open(os.path.join(cl, "agents", name + "-sonnet.md"), "w") as f:
                f.write(f"---\nname: {name}-sonnet\nmodel: sonnet\n---\nbody\n")

    def spend(self, agent_type, agent="ag1"):
        metadir = os.path.join(self.proj, "s1", "subagents")
        os.makedirs(metadir, exist_ok=True)
        with open(os.path.join(metadir, f"agent-{agent}.meta.json"), "w") as f:
            json.dump({"agentType": agent_type, "description": "x"}, f)
        with open(os.path.join(metadir, f"agent-{agent}.jsonl"), "w") as f:
            f.write(subagent("s1", "m1", agent) + "\n")

    def card(self):
        self.t.ingest()
        self.t.set_lang("en")
        return next((r for r in self.t.data(30, self.t.ALL)["recs"] if r["id"] == "opus-agents"), None)

    def test_an_agent_already_copied_as_sonnet_is_not_asked_for_again(self):
        self.plugin({"reviewer"}, copies=["reviewer"])
        self.assertIsNone(self.card())
        self.spend("general-purpose")
        c = self.card()
        self.assertEqual(c["status"], "todo")
        self.assertNotIn("reviewer", c["evidence"] + c["prompt"])
        self.assertNotIn("These agents set model: opus", c["evidence"])
        self.assertTrue(c["prompt"])

    def test_an_agent_without_its_copy_is_listed_in_evidence_and_prompt(self):
        self.plugin({"reviewer", "simplifier"}, copies=["simplifier"])
        c = self.card()
        self.assertEqual(c["status"], "info")
        self.assertIn("tools:reviewer", c["evidence"])
        self.assertNotIn("simplifier", c["evidence"])
        self.assertIn("tools:reviewer", c["prompt"])
        self.assertIn("These agents set model: opus", c["evidence"])


class FunnelTest(Base):
    """Only studied cards are recommended; the bar is relative to each user's own spend."""

    def hist(self, rid, days, impact=10.0, status="todo"):
        con = self.t.connect()
        con.executemany("INSERT OR REPLACE INTO recs_hist(day, id, status, impact, metric) VALUES(?,?,?,?,?)",
                        [((datetime.now() - timedelta(days=d)).strftime("%Y-%m-%d"), rid, status, impact, 1) for d in range(days)])
        con.commit()
        return con

    def run_funnel(self, recs, span=7, week_cost=100.0):
        con = self.t.connect()
        self.t.funnel(con, recs, span, week_cost)
        con.close()
        return {x["id"]: (x["stage"], x["missing"]) for x in recs}

    def rec(self, rid, impact=5.0, status="todo", **kw):
        return dict({"id": rid, "status": status, "impact": impact}, **kw)

    def test_new_findings_wait_until_they_repeat_on_three_days(self):
        self.hist("a", 2).close()
        self.hist("b", 3).close()
        got = self.run_funnel([self.rec("a"), self.rec("b"), self.rec("c")])
        self.assertEqual(got["a"][0], "study")
        self.assertIn("2", got["a"][1][0])
        self.assertEqual(got["b"], ("shown", []))
        self.assertEqual(got["c"][0], "study")

    def test_the_bar_is_relative_to_each_users_spend(self):
        self.hist("x", 7).close()
        light = self.run_funnel([self.rec("x", impact=0.5)], week_cost=20)       # 0.5 $/week on 20 $/week: worth it
        heavy = self.run_funnel([self.rec("x", impact=0.5)], week_cost=1000)     # same 0.5 $ on 1000 $/week: not yet
        tiny = self.run_funnel([self.rec("x", impact=0.05)], week_cost=2)        # under the 0.25 $ floor
        capped = self.run_funnel([self.rec("x", impact=3)], week_cost=1000)     # 3 $/week always counts, whatever the spend
        self.assertEqual(light["x"][0], "shown")
        self.assertEqual(heavy["x"][0], "study")
        self.assertEqual(tiny["x"][0], "study")
        self.assertEqual(capped["x"][0], "shown")

    def test_cards_without_an_amount_only_need_to_repeat(self):
        self.hist("q", 4).close()
        self.assertEqual(self.run_funnel([self.rec("q", impact=None)])["q"], ("shown", []))

    def test_a_detector_can_ask_for_enough_sessions(self):
        self.hist("s", 7).close()
        got = self.run_funnel([self.rec("s", sample={"sessions": 2, "days": 1}),
                               self.rec("s2", sample={"sessions": 5, "days": 3})])
        self.assertEqual(got["s"][0], "study")
        self.hist("s2", 7).close()
        got = self.run_funnel([self.rec("s2", sample={"sessions": 5, "days": 3})])
        self.assertEqual(got["s2"][0], "shown")

    def test_applied_cards_are_always_shown(self):
        got = self.run_funnel([self.rec("w", status="warn"), self.rec("o", status="ok")])
        self.assertEqual((got["w"][0], got["o"][0]), ("shown", "shown"))

    def test_dismissed_until_its_cost_doubles(self):
        self.hist("d", 7, impact=10).close()
        self.t.dismiss_rec("d")
        self.assertEqual(self.run_funnel([self.rec("d")])["d"][0], "dismissed")
        self.hist("d", 1, impact=19).close()
        self.assertEqual(self.run_funnel([self.rec("d")])["d"][0], "dismissed")
        self.hist("d", 1, impact=25).close()
        self.assertEqual(self.run_funnel([self.rec("d")])["d"][0], "shown")
        self.t.dismiss_rec("d")
        self.t.restore_rec("d")
        self.assertEqual(self.run_funnel([self.rec("d")])["d"][0], "shown")

    def test_only_plain_ids_can_be_dismissed(self):
        for bad in ("", "../x", "A B", "x" * 41):
            with self.assertRaises(ValueError):
                self.t.dismiss_rec(bad)

    def test_the_dashboard_data_carries_the_stage(self):
        self.write("a.jsonl", paused("s1", 3))
        recs = self.t.data(30, self.t.ALL)["recs"]
        self.assertTrue(recs)
        self.assertTrue(all(x["stage"] in ("shown", "study", "dismissed") and isinstance(x["missing"], list) for x in recs))


class PaceTest(Base):
    def days(self, spec):
        """spec: {days_ago: requests}, one request of 1M input tokens each, at this same time of day."""
        self.write("a.jsonl", [record(f"s{d}", now_ts(d * 1440), f"m{d}_{i}") for d, n in spec.items() for i in range(n)])
        return self.t.data(30, self.t.ALL)["pace"]

    def test_month_end_follows_the_last_seven_days(self):
        p = self.days({1: 2, 3: 5})
        self.assertAlmostEqual(p["rate"], self.cost("claude-opus-5-5") / 7)  # 7 requests over 7 days
        self.assertGreaterEqual(p["proj"], p["month"])
        self.assertIsNone(p["odd"])  # under 10 days to compare with

    def test_unusual_day_is_flagged_with_its_session(self):
        spec = {d: 1 for d in range(8, 28)}
        spec[2] = 6
        p = self.days(spec)
        self.assertIsNotNone(p["odd"])
        self.assertAlmostEqual(p["odd"]["ratio"], 6, places=3)
        self.assertEqual(p["odd"]["session"], "s2")

    def test_a_normal_week_is_not_flagged(self):
        p = self.days({d: 1 for d in range(0, 28)})
        self.assertIsNone(p["odd"])


class NewDetectorsTest(Base):
    def rec(self, rid):
        return next((r for r in self.t.data(30, self.t.ALL)["recs"] if r["id"] == rid), None)

    def test_cache_rebuilt_without_a_pause_is_found_with_its_cause(self):
        self.write("a.jsonl", [
            req("s1", "a1", 30, 200_000, 2_000), req("s1", "a2", 29, 205_000, 5_000, model="claude-sonnet-5-5"),   # model switch
            req("s2", "b1", 30, 800_000, 2_000), req("s2", "b2", 29, 700_000, 690_000),                          # trimmed
            req("s3", "c1", 30, 100_000, 2_000), req("s3", "c2", 29, 101_000, 100_000),                          # no cause
            req("s4", "d1", 30, 800_000, 2_000), req("s4", "d2", 29, 50_000, 45_000),                            # compaction: no
            req("s5", "e1", 300, 100_000, 2_000), req("s5", "e2", 200, 101_000, 100_000),                        # pause: no
            req("s6", "f1", 30, 100_000, 2_000), req("s6", "f2", 29, 103_000, 3_000),                            # normal turn: no
        ])
        r = self.rec("cache-miss")
        self.assertEqual(r["metric"], 2)       # trimmed + no cause; the model switch wrote 5K only, under 20K
        self.assertEqual(r["sample"], {"sessions": 2, "days": 1})
        self.assertGreater(r["impact"], 0)

    def test_switching_model_is_named_as_the_cause(self):
        self.write("a.jsonl", [req("s1", "a1", 30, 200_000, 2_000), req("s1", "a2", 29, 205_000, 200_000, model="claude-sonnet-5-5")])
        r = self.rec("cache-miss")
        self.assertEqual(r["metric"], 1)
        self.assertIn("model", r["evidence"])

    def test_the_reason_logged_by_claude_code_wins_over_the_guess(self):
        self.write("a.jsonl", [req("s1", "a1", 30, 100_000, 2_000), req("s1", "a2", 29, 101_000, 100_000, miss="tools_changed")])
        r = self.rec("cache-miss")
        self.assertEqual(r["metric"], 1)
        self.assertIn("MCP", r["evidence"])
        self.assertIn("Claude Code", r["confidence"])
        con = self.t.connect()
        self.assertEqual(con.execute("SELECT miss FROM msgs WHERE id='a2'").fetchone()[0], "tools_changed")
        con.close()

    def test_cache_dropped_by_the_server_is_left_out_of_the_impact(self):
        self.write("a.jsonl", [req("s1", "a1", 30, 100_000, 2_000), req("s1", "a2", 29, 101_000, 100_000, miss="previous_message_not_found")])
        self.assertIsNone(self.rec("cache-miss"))

    def test_cache_dropped_by_the_server_is_mentioned_but_not_counted(self):
        self.write("a.jsonl", [req("s1", "a1", 30, 100_000, 2_000), req("s1", "a2", 29, 101_000, 100_000, miss="previous_message_not_found"),
                               req("s2", "b1", 30, 100_000, 2_000), req("s2", "b2", 29, 101_000, 100_000, miss="system_changed")])
        r = self.rec("cache-miss")
        self.assertEqual(r["metric"], 1)
        self.assertIn("server had already dropped", r["evidence"])

    def test_unavailable_reason_falls_back_to_the_guess(self):
        self.write("a.jsonl", [req("s1", "a1", 30, 200_000, 2_000),
                               req("s1", "a2", 29, 205_000, 200_000, model="claude-sonnet-5-5", miss="unavailable")])
        r = self.rec("cache-miss")
        self.assertIn("model", r["evidence"])
        self.assertIn("medium", r["confidence"])

    def reads(self, plan, sid="s1"):
        """plan: list of (tool, path, chars) per turn, or None for a turn without tools; then 10 quiet turns."""
        rows, ctx = [], 50_000
        for i, step in enumerate(plan):
            ctx = step[3] if step and len(step) > 3 else ctx + 1_000
            if step:
                rows += [req(sid, f"{sid}_{i}", 60 - i, ctx, 1_000, tools=((step[0], {"file_path": step[1]}),)),
                         result(f"{sid}_{i}_0", step[2])]
            else:
                rows.append(req(sid, f"{sid}_{i}", 60 - i, ctx, 1_000))
        rows += [req(sid, f"{sid}_q{i}", 40 - i, ctx + 1_000 * i, 1_000) for i in range(10)]
        return rows

    def test_reading_the_same_file_again_is_priced(self):
        self.write("a.jsonl", self.reads([("Read", "/w/a.py", 40_000)] * 4))
        r = self.rec("reread")
        self.assertEqual(r["metric"], 3)
        self.assertGreater(r["impact"], 0)
        self.assertEqual(r["sample"], {"sessions": 1, "days": 1})
        self.assertIn("a.py ×4", r["evidence"])

    def test_rereads_after_an_edit_a_compaction_of_images_or_small_are_fine(self):
        self.write("a.jsonl", self.reads([("Read", "/w/a.py", 40_000), ("Edit", "/w/a.py", 100), ("Read", "/w/a.py", 40_000),
                                          ("Read", "/w/b.py", 40_000, 800_000), ("Read", "/w/b.py", 40_000, 50_000)]
                                         + [("Read", "/w/shot.png", 6_000)] * 5 + [("Read", "/w/c.py", 1_000)] * 5))
        self.assertIsNone(self.rec("reread"))

    def test_different_files_are_not_rereads(self):
        self.write("a.jsonl", self.reads([("Read", f"/w/{i}.py", 40_000) for i in range(6)]))
        self.assertIsNone(self.rec("reread"))

    def test_huge_tool_outputs_are_priced_by_the_turns_that_carry_them(self):
        self.write("a.jsonl", [req("s1", "a1", 30, 50_000, 1_000, tools=("Bash", "Read")), result("a1_0", 80_000), result("a1_1", 80_000)]
                   + [req("s1", f"a{i}", 30 - i, 70_000 + i, 1_000) for i in range(2, 12)])
        r = self.rec("tool-output")
        self.assertEqual(r["metric"], 1)        # Read has its own card
        self.assertIn("Bash", r["evidence"])
        self.assertGreater(r["impact"], 0)
        self.assertTrue(r["tools"])              # no bashOutputMaxChars in settings: suggest it

    def test_nothing_to_say_when_outputs_are_small(self):
        self.write("a.jsonl", [req("s1", "a1", 30, 50_000, 1_000, tools=("Bash",)), result("a1_0", 3_000),
                               req("s1", "a2", 29, 51_000, 1_000)])
        self.assertIsNone(self.rec("tool-output"))
        self.assertIsNone(self.rec("cache-miss"))

    def test_five_minute_cache_rebuilt_after_short_pauses_suggests_one_hour(self):
        rows = []
        for s in range(3):  # every turn 20 minutes after the last: each one writes the whole context again
            rows += [req(f"s{s}", f"s{s}_{i}", 200 - 20 * i, 300_000 + i, 300_000 if i else 2_000) for i in range(5)]
        self.write("a.jsonl", rows)
        r = self.rec("ttl-1h")
        self.assertEqual((r["status"], r["sample"]["sessions"]), ("todo", 3))
        self.assertGreater(r["impact"], 0)
        self.assertEqual(self.t.APPLY["ttl-1h"], {"promptCacheTtl": "1h"})

    def test_one_hour_cache_without_pauses_suggests_five_minutes(self):
        rows = [req("s1", f"a{i}", 100 - i, 100_000 + 1_000 * i, 20_000, h1=True) for i in range(20)]
        self.write("a.jsonl", rows)
        r = self.rec("ttl-5m")
        self.assertEqual(r["status"], "todo")
        self.assertIn("1-hour", r["evidence"])
        self.assertIsNone(self.rec("ttl-1h"))

    def test_one_hour_cache_that_pays_off_says_nothing(self):
        rows = []
        for s in range(3):
            rows += [req(f"s{s}", f"s{s}_{i}", 200 - 20 * i, 300_000 + i, 2_000, h1=True) for i in range(5)]
        self.write("a.jsonl", rows)
        self.assertIsNone(self.rec("ttl-5m"))
        self.assertIsNone(self.rec("ttl-1h"))

    def test_runs_of_three_failures_of_the_same_tool_are_counted(self):
        rows = []
        for i in range(4):  # Bash fails four times in a row, then works
            rows += [req("s1", f"a{i}", 30 - i, 50_000, 1_000, tools=("Bash",)), result(f"a{i}_0", 100, error=i < 4)]
        rows += [req("s1", "b0", 20, 50_000, 1_000, tools=("Bash",)), result("b0_0", 100)]
        for i in range(2):  # two failures only: not a loop
            rows += [req("s2", f"c{i}", 30 - i, 50_000, 1_000, tools=("Read",)), result(f"c{i}_0", 100, error=True)]
        self.write("a.jsonl", rows)
        r = self.rec("error-loops")
        self.assertEqual((r["metric"], r["sample"]), (1, {"sessions": 1, "days": 1}))
        self.assertIn("Bash: 1 (4 tries", r["evidence"])
        self.assertNotIn("Read", r["evidence"])

    def test_heavy_global_claude_md_is_flagged_and_light_one_is_not(self):
        fx = {"parts": [{"k": "claude_md", "tokens": 6_000}], "base": 30_000, "cost": 30.0, "sessions": 10}
        r = self.t.claude_md_rec(fx)
        self.assertAlmostEqual(r["impact"], 30.0 * 4_000 / 30_000 * 0.5)
        self.assertEqual(r["metric"], 6_000)
        fx["parts"][0]["tokens"] = 2_000
        self.assertIsNone(self.t.claude_md_rec(fx))


if __name__ == "__main__":
    unittest.main()
