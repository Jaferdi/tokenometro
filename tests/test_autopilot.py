"""Autopilot: applies by itself the one-click improvements and undoes them when the benchmark says they don't work."""
import contextlib
import io
import json
import os
import sys
import threading
import unittest
import urllib.error
import urllib.request
from datetime import date, timedelta
from http.server import ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from support import Base, read  # noqa: E402


def d(days_ago):
    return (date.today() - timedelta(days=days_ago)).isoformat()


class AutopilotTest(Base):
    def setUp(self):
        super().setUp()
        with open(os.path.join(self.home, ".claude", "settings.json"), "w") as f:
            json.dump({}, f)

    def pref(self, on):
        con = self.t.connect()
        con.execute("INSERT OR REPLACE INTO prefs(key, value) VALUES('auto_apply', ?)", ("1" if on else "0",))
        con.commit()
        con.close()

    def settings(self):
        return read(os.path.join(self.home, ".claude", "settings.json"))

    def card(self, rid="ctx", **kw):
        rec = {"id": rid, "status": "todo", "impact": 5.0, "metric": 1, "can_apply": True, "stage": "shown",
               "change": "autoCompactWindow: 300000"}
        rec.update(kw)
        return rec

    def applied_ids(self):
        con = self.t.connect()
        ids = [r[0] for r in con.execute("SELECT id FROM applied")]
        con.close()
        return ids

    def auto_rows(self):
        con = self.t.connect()
        rows = {r[0]: r[1] for r in con.execute("SELECT id, verdict FROM auto_applied")}
        con.close()
        return rows

    def age(self, rid, days):
        con = self.t.connect()
        con.execute("UPDATE applied SET day=? WHERE id=?", (d(days), rid))
        con.execute("UPDATE auto_applied SET day=? WHERE id=?", (d(days), rid))
        con.commit()
        con.close()

    def test_off_by_default_and_the_switch_saves_the_choice(self):
        self.assertIs(self.t.auto_apply_on(), False)
        self.assertEqual(self.t.auto_apply([self.card()]), [])
        self.assertNotIn("autoCompactWindow", self.settings())
        self.t.set_auto_apply("1")
        self.assertIs(self.t.auto_apply_on(), True)
        self.assertIs(self.t.data(7, self.t.ALL)["auto_apply"], True)
        self.t.set_auto_apply("0")
        self.assertIs(self.t.auto_apply_on(), False)
        with self.assertRaises(ValueError):
            self.t.set_auto_apply("maybe")

    def test_applies_one_card_that_passed_the_study_and_waits_for_its_benchmark(self):
        self.pref(True)
        recs = [self.card("ctx", impact=3.0),
                self.card("subagent-model", impact=8.0, change="CLAUDE_CODE_SUBAGENT_MODEL: \"sonnet\""),
                self.card("ttl-1h", impact=100.0, stage="study"),
                self.card("ttl-5m", impact=99.0, stage="dismissed"),
                self.card("reads", impact=100.0, can_apply=False)]
        self.assertEqual(self.t.auto_apply(recs), ["apply:subagent-model"])  # biggest impact among the shown ones
        self.assertEqual(self.applied_ids(), ["subagent-model"])
        self.assertEqual(self.settings()["env"], {"CLAUDE_CODE_SUBAGENT_MODEL": "sonnet"})
        self.assertEqual(self.auto_rows(), {"subagent-model": None})
        rec = self.card("subagent-model", status="warn")
        con = self.t.connect()
        self.t.attach_applied(con, [rec])
        con.close()
        self.assertTrue(rec["applied"]["auto"])
        # one at a time: nothing new while something was applied in the last week
        self.assertEqual(self.t.auto_apply([self.card("ctx", impact=50.0)]), [])
        self.assertEqual(self.applied_ids(), ["subagent-model"])

    def test_a_manual_apply_is_not_marked_as_autopilot(self):
        self.t.apply_rec("ctx")
        rec = self.card("ctx", status="warn")
        con = self.t.connect()
        self.t.attach_applied(con, [rec])
        con.close()
        self.assertFalse(rec["applied"]["auto"])

    def test_keeps_what_the_benchmark_says_works(self):
        self.pref(True)
        self.assertEqual(self.t.auto_apply([self.card()]), ["apply:ctx"])
        self.age("ctx", 8)
        recs = [self.card("ctx", status="ok", can_apply=False, benchmark={"verdict": "better", "days": 9, "day": d(8)})]
        self.assertEqual(self.t.auto_apply(recs), [])
        self.assertEqual(self.auto_rows(), {"ctx": "kept"})
        self.assertEqual(self.applied_ids(), ["ctx"])
        self.assertEqual(self.settings()["autoCompactWindow"], 300000)

    def test_waits_until_the_benchmark_is_ready(self):
        self.pref(True)
        self.assertEqual(self.t.auto_apply([self.card()]), ["apply:ctx"])
        self.age("ctx", 8)
        recs = [self.card("ctx", status="warn", can_apply=False, benchmark={"verdict": "waiting", "days": 3, "day": d(8)})]
        self.assertEqual(self.t.auto_apply(recs), [])
        self.assertEqual(self.auto_rows(), {"ctx": None})
        self.assertEqual(self.applied_ids(), ["ctx"])
        self.assertEqual(self.settings()["autoCompactWindow"], 300000)

    def test_undoes_what_the_benchmark_says_does_not_improve_and_does_not_retry(self):
        self.pref(True)
        self.assertEqual(self.t.auto_apply([self.card()]), ["apply:ctx"])
        self.age("ctx", 8)
        recs = [self.card("ctx", status="warn", can_apply=False, benchmark={"verdict": "worse", "days": 8, "day": d(8)})]
        self.assertEqual(self.t.auto_apply(recs), ["undo:ctx"])
        self.assertEqual(self.applied_ids(), [])
        self.assertNotIn("autoCompactWindow", self.settings())
        self.assertEqual(self.auto_rows(), {"ctx": "undone"})
        # not tried again, even when the card is pending and shown again
        self.assertEqual(self.t.auto_apply([self.card()]), [])
        self.assertEqual(self.applied_ids(), [])
        self.assertNotIn("autoCompactWindow", self.settings())

    def test_an_undo_that_fails_is_not_taken_as_done(self):
        self.pref(True)
        self.assertEqual(self.t.auto_apply([self.card()]), ["apply:ctx"])
        self.age("ctx", 8)
        with open(os.path.join(self.home, ".claude", "settings.json"), "w") as f:
            f.write("{oops")
        recs = [self.card("ctx", status="warn", can_apply=False, benchmark={"verdict": "worse", "days": 8, "day": d(8)}),
                self.card("subagent-model", impact=8.0, change="CLAUDE_CODE_SUBAGENT_MODEL: \"sonnet\"")]
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            self.assertEqual(self.t.auto_apply(recs), ["error:ctx"])
        self.assertIn("auto-undo error (ctx)", err.getvalue())
        self.assertEqual(self.auto_rows(), {"ctx": None})  # still pending: the next pass tries the undo again
        self.assertEqual(self.applied_ids(), ["ctx"])
        with open(os.path.join(self.home, ".claude", "settings.json"), "w") as f:
            json.dump({"autoCompactWindow": 300000}, f)
        self.assertEqual(self.t.auto_apply(recs), ["undo:ctx", "apply:subagent-model"])
        self.assertEqual(self.auto_rows(), {"ctx": "undone", "subagent-model": None})
        self.assertNotIn("autoCompactWindow", self.settings())

    def test_a_change_that_can_no_longer_be_undone_does_not_block_the_autopilot(self):
        self.pref(True)
        self.assertEqual(self.t.auto_apply([self.card()]), ["apply:ctx"])
        self.age("ctx", 8)
        self.t.APPLY = {k: v for k, v in self.t.APPLY.items() if k != "ctx"}  # a later version dropped it
        recs = [self.card("ctx", status="warn", can_apply=False, benchmark={"verdict": "worse", "days": 8, "day": d(8)}),
                self.card("subagent-model", impact=8.0, change="CLAUDE_CODE_SUBAGENT_MODEL: \"sonnet\"")]
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            self.assertEqual(self.t.auto_apply(recs), ["error:ctx", "apply:subagent-model"])
        self.assertIn("auto-undo error (ctx)", err.getvalue())
        self.assertEqual(self.auto_rows(), {"ctx": "undone", "subagent-model": None})

    def test_undoing_one_by_hand_is_respected(self):
        self.pref(True)
        self.assertEqual(self.t.auto_apply([self.card()]), ["apply:ctx"])
        self.age("ctx", 8)
        self.t.undo_rec("ctx")
        self.assertEqual(self.t.auto_apply([self.card()]), [])
        self.assertEqual(self.auto_rows(), {"ctx": "undone"})
        self.assertEqual(self.applied_ids(), [])
        self.assertNotIn("autoCompactWindow", self.settings())

    def test_a_broken_settings_file_does_not_wedge_the_autopilot(self):
        with open(os.path.join(self.home, ".claude", "settings.json"), "w") as f:
            f.write("{oops")
        self.pref(True)
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            self.assertEqual(self.t.auto_apply([self.card()]), ["error:ctx"])
        self.assertIn("auto-apply error (ctx)", err.getvalue())
        self.assertEqual(self.auto_rows(), {"ctx": "undone"})
        with open(os.path.join(self.home, ".claude", "settings.json"), "w") as f:
            json.dump({}, f)
        self.assertEqual(self.t.auto_apply([self.card()]), [])  # not retried hour after hour

    def test_http_switch_needs_the_page_token(self):
        srv = ThreadingHTTPServer(("127.0.0.1", 0), self.t.H)
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        port = srv.server_address[1]

        def post(body, headers):
            return urllib.request.urlopen(urllib.request.Request(
                f"http://127.0.0.1:{port}/api/auto-apply", data=body, headers=headers, method="POST"), timeout=10)

        tok = {"X-Tokenometro-Page": self.t._PAGE_TOKEN}
        try:
            with self.assertRaises(urllib.error.HTTPError) as e:
                post(b'{"id": "1"}', {})
            self.assertEqual(e.exception.code, 403)
            self.assertEqual(json.loads(post(b'{"id": "1"}', tok).read()), {"ok": True})
            self.assertTrue(self.t.auto_apply_on())
            with self.assertRaises(urllib.error.HTTPError) as e:
                post(b'{"id": "maybe"}', tok)
            self.assertEqual(e.exception.code, 400)
            self.assertEqual(json.loads(post(b'{"id": "0"}', tok).read()), {"ok": True})
            self.assertFalse(self.t.auto_apply_on())
        finally:
            srv.shutdown()
            srv.server_close()

    def test_the_hourly_snapshot_runs_the_autopilot(self):
        self.pref(True)
        seen = []
        orig = self.t.auto_apply
        self.t.auto_apply = lambda recs=None: seen.append(recs) or []
        try:
            self.t.snapshot_recs()
        finally:
            self.t.auto_apply = orig
        self.assertEqual(len(seen), 1)
        self.assertIsInstance(seen[0], list)


if __name__ == "__main__":
    unittest.main()
