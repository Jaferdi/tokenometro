"""Plan, status line, updates, prices refresh, CLI, i18n, apply and reports."""
import json
import os
import re
import sqlite3
import sys
import threading
import time
import unittest
import urllib.error
import urllib.request
from datetime import date, datetime, timedelta, timezone
from http.server import ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from support import read_text, read, record, Base, now_ts, subagent, req, ROOT  # noqa: E402


class PlanTest(Base):
    def write_plan(self, reset, pct=40):
        z = lambda t: t.strftime("%Y-%m-%dT%H:%M:%S.000Z")
        with open(os.path.join(self.app, "plan.json"), "w") as f:
            json.dump({"at": int(time.time() * 1000), "limits": [
                {"kind": "five_hour", "percentUsed": pct, "resetsAt": z(reset)}]}, f)

    def plan(self):
        con = self.t.connect()
        try:
            prices = self.t.load_prices()
            C = self.t.cost_expr(prices)
            return self.t.plan_info(con, C, "(inp+cw5+cw1h+cr+out)", [])
        finally:
            con.close()

    def test_current_window_has_pct(self):
        self.write_plan(datetime.now(timezone.utc) + timedelta(hours=2))
        w = {x["kind"]: x for x in self.plan()["windows"]}["five_hour"]
        self.assertEqual(w["pct"], 40)

    def test_expired_window_falls_back_to_rolling(self):
        self.write_plan(datetime.now(timezone.utc) - timedelta(hours=1))
        w = {x["kind"]: x for x in self.plan()["windows"]}["five_hour"]
        self.assertIsNone(w["pct"])


class StatuslineForecastTest(unittest.TestCase):
    def setUp(self):
        import statusline
        self.s = statusline
        self.now = datetime(2026, 11, 25, 12, 0, tzinfo=timezone.utc)

    def test_runs_out_before_the_reset(self):
        # opened 2h ago, 70% used: 30% more takes ~51 min, the reset is in 3h
        end = self.s.runs_out(70, self.now + timedelta(hours=3), "five_hour", self.now)
        self.assertAlmostEqual((end - self.now).total_seconds() / 60, 51.4, places=0)

    def test_lasts_until_the_reset_or_too_early_to_tell(self):
        self.assertIsNone(self.s.runs_out(30, self.now + timedelta(hours=3), "five_hour", self.now))
        self.assertIsNone(self.s.runs_out(20, self.now + timedelta(hours=4, minutes=50), "five_hour", self.now))
        self.assertIsNone(self.s.runs_out(100, self.now + timedelta(hours=1), "five_hour", self.now))

    def test_printed_line(self):
        end = self.now + timedelta(minutes=30)
        self.assertTrue(self.s.label("five_hour", 70, end).startswith("5h 70% · runs out "))
        self.assertEqual(self.s.label("seven_day", 20, None), "week 20%")


class UpdateTest(Base):
    def save(self, name, value):
        with open(os.path.join(self.app, name), "w") as f:
            json.dump(value, f)

    def test_versions_agree(self):
        self.assertEqual(read(os.path.join(ROOT, ".claude-plugin", "plugin.json"))["version"], self.t.VERSION)
        self.assertIn(f'version = "{self.t.VERSION}"', read_text(os.path.join(ROOT, "pyproject.toml")))

    def test_newer_release_shows_the_command_for_how_it_was_installed(self):
        self.save("update.json", {"checked": time.time(), "latest": "0.8.9", "url": "https://example.test/r"})
        info = self.t.update_info()
        self.assertEqual((info["latest"], info["how"]), ("0.8.9", "git pull && python3 install.py"))
        self.save("install.json", {"via": "plugin"})
        self.assertEqual(self.t.update_info()["how"], "claude plugin update tokenometro@tokenometro")
        self.save("update.json", {"checked": time.time(), "latest": self.t.VERSION})
        self.assertIsNone(self.t.update_info())

    def test_the_rust_release_asks_to_download_the_executable_whatever_the_install(self):
        self.save("update.json", {"checked": time.time(), "latest": self.t.RUST_FROM, "url": "https://example.test/r"})
        for via in ("git", "plugin", "pipx"):
            self.save("install.json", {"via": via})
            self.assertEqual(self.t.update_info()["how"], self.t.RUST_HOW)
        self.assertIn("tokenometro install", self.t.RUST_HOW)

    def test_check_asks_github_once_a_day_and_can_be_turned_off(self):
        calls = []

        class Resp:
            def __enter__(self):
                return self

            def __exit__(self, *a):
                return False

            def read(self, n):
                return b'{"tag_name": "v99.1.0", "html_url": "https://example.test/r"}'

        real = self.t.urllib.request.urlopen
        self.t.urllib.request.urlopen = lambda req, timeout: calls.append(req.full_url) or Resp()
        try:
            os.environ["TOKENOMETRO_UPDATE_CHECK"] = "0"
            self.t.check_update()
            self.assertEqual(calls, [])
            del os.environ["TOKENOMETRO_UPDATE_CHECK"]
            self.t.check_update()
            self.t.check_update()
            self.assertEqual(calls, ["https://api.github.com/repos/Jaferdi/tokenometro/releases/latest"])
            self.assertEqual(self.t.update_info()["latest"], "99.1.0")
        finally:
            self.t.urllib.request.urlopen = real
            os.environ.pop("TOKENOMETRO_UPDATE_CHECK", None)


class PriceRefreshTest(Base):
    LITELLM = {
        "claude-future-9": {"litellm_provider": "anthropic", "input_cost_per_token": 1e-05, "output_cost_per_token": 5e-05,
                            "cache_read_input_token_cost": 1e-06, "cache_creation_input_token_cost": 1.25e-05},
        "claude-opus-5-5": {"litellm_provider": "anthropic", "input_cost_per_token": 9e-05, "output_cost_per_token": 9e-04},
        "claude-x' OR 1=1 --": {"litellm_provider": "anthropic", "input_cost_per_token": 1e-06, "output_cost_per_token": 1e-06},
        "claude-bad": {"litellm_provider": "anthropic", "input_cost_per_token": "free", "output_cost_per_token": 1e-06},
        "gpt-9": {"litellm_provider": "openai", "input_cost_per_token": 1e-06, "output_cost_per_token": 1e-06},
    }

    def setUp(self):
        super().setUp()
        self.calls = []
        test = self

        class Resp:
            def __enter__(self):
                return self

            def __exit__(self, *a):
                return False

            def read(self, n):
                return json.dumps(test.LITELLM).encode()

        def fake(req, timeout):
            self.calls.append(req.full_url)
            if self.fail:
                raise OSError("offline")
            return Resp()
        self.fail = False
        self.real = self.t.urllib.request.urlopen
        self.t.urllib.request.urlopen = fake

    def tearDown(self):
        self.t.urllib.request.urlopen = self.real
        os.environ.pop("TOKENOMETRO_PRICE_REFRESH", None)
        super().tearDown()

    def use(self, *models):
        self.write("s.jsonl", [record("s1", now_ts(), f"m{i}", m) for i, m in enumerate(models)])
        self.t.ingest()

    def test_a_model_we_do_not_know_takes_litellm_price_and_ours_win(self):
        self.use("claude-opus-5-5", "claude-future-9-20270101")
        self.t.refresh_prices()
        p = self.t.load_prices()
        self.assertEqual(p["claude-future-9"], {"input": 10.0, "output": 50.0, "cache_read": 1.0,
                                                "cache_write_5m": 12.5, "cache_write_1h": 20.0})  # 1h: 2x input
        self.assertEqual(p["_sources"], {"claude-future-9": "litellm"})
        self.assertNotEqual(p["claude-opus-5-5"]["input"], 90.0)
        r = self.t.data(7, self.t.ALL)
        self.assertEqual(r["unpriced"], [])
        self.assertEqual(r["litellm"], ["claude-future-9-20270101"])

    def test_local_prices_win_field_by_field_and_are_not_fetched(self):
        with open(os.path.join(self.app, "prices.local.json"), "w") as f:
            json.dump({"_note": "mine", "claude-opus-5-5": {"input": 4.5},
                       "claude-future-9": {"input": 2, "output": 8, "cache_read": 0.2, "cache_write_5m": 2.5, "cache_write_1h": 4},
                       "_currency": {"eur_per_usd": 0.95}}, f)
        repo = read(os.path.join(self.app, "prices.json"))
        self.use("claude-future-9-20270101")
        self.t.refresh_prices()
        self.assertEqual(self.calls, [])  # priced locally: nothing to download
        p = self.t.load_prices()
        self.assertEqual(p["claude-opus-5-5"], dict(repo["claude-opus-5-5"], input=4.5))
        self.assertEqual(p["claude-future-9"]["input"], 2)
        self.assertEqual(p["_currency"], dict(repo["_currency"], eur_per_usd=0.95))
        self.assertEqual(p["_note"], repo["_note"])
        self.assertEqual(self.t.data(7, self.t.ALL)["unpriced"], [])

    def test_bad_local_prices_are_dropped_instead_of_breaking_the_costs(self):
        with open(os.path.join(self.app, "prices.local.json"), "w") as f:
            json.dump({"claude-opus-5-5": {"input": "cheap", "output": 30, "cache_read": True},
                       "claude-x'); DROP TABLE msgs; --": {"input": 1},
                       "claude-sonnet-5-5": 3}, f)
        repo = read(os.path.join(self.app, "prices.json"))
        p = self.t.load_prices()
        self.assertEqual(p["claude-opus-5-5"], dict(repo["claude-opus-5-5"], output=30))
        self.assertEqual(p["claude-sonnet-5-5"], repo["claude-sonnet-5-5"])
        self.assertFalse([k for k in p if "DROP" in k])
        self.use("claude-opus-5-5")
        self.assertGreater(self.cost("claude-opus-5-5"), 0)

    def test_a_broken_local_prices_file_is_ignored(self):
        with open(os.path.join(self.app, "prices.local.json"), "w") as f:
            f.write("{oops")
        self.assertEqual(self.t.load_prices(), read(os.path.join(self.app, "prices.json")))

    def test_unsafe_names_and_values_are_dropped(self):
        table = self.t._from_litellm(self.LITELLM)
        self.assertEqual(set(table), {"claude-future-9", "claude-opus-5-5", "gpt-9"})
        # OpenAI: reading the cache at a tenth of input unless listed, writing it at no extra cost
        self.assertEqual((table["gpt-9"]["cache_read"], table["gpt-9"]["cache_write_5m"], table["gpt-9"]["cache_write_1h"]), (0.1, 1.0, 1.0))

    def test_asks_once_a_day_only_when_needed_and_can_be_turned_off(self):
        self.use("claude-opus-5-5")
        self.t.refresh_prices(force=True)
        self.assertEqual(self.calls, [])  # every model has a price
        self.use("claude-opus-5-5", "claude-future-9")
        os.environ["TOKENOMETRO_PRICE_REFRESH"] = "0"
        self.t.refresh_prices(force=True)
        self.assertEqual(self.calls, [])
        del os.environ["TOKENOMETRO_PRICE_REFRESH"]
        self.t.refresh_prices(force=True)
        self.t.refresh_prices()
        self.assertEqual(self.calls, [self.t.LITELLM_URL])

    def test_offline_changes_nothing(self):
        self.use("claude-future-9")
        self.fail = True
        self.t.refresh_prices()
        self.assertNotIn("claude-future-9", self.t.load_prices())
        self.assertEqual([m["model"] for m in self.t.data(7, self.t.ALL)["unpriced"]], ["claude-future-9"])


class CliTest(unittest.TestCase):
    def test_help_and_unknown_command(self):
        import cli
        self.assertEqual(cli.main(["help"]), 0)
        self.assertEqual(cli.main(["nope"]), 2)


class I18nTest(unittest.TestCase):
    def test_same_keys_in_both_languages(self):
        src = read_text(os.path.join(ROOT, "tracker.py"))
        block = src[src.index("const I18N"):]
        en = block[block.index("en:{"):block.index("es:{")]
        es = block[block.index("es:{"):block.index("};")]
        keys = lambda s: set(re.findall(r"(?:^|[{,\s])([a-zA-Z_][a-zA-Z0-9_]*):(?=['\"`(])", s))
        self.assertEqual(keys(en) - keys(es), set(), "missing in es")
        self.assertEqual(keys(es) - keys(en), set(), "missing in en")

    def test_every_used_key_exists(self):
        src = read_text(os.path.join(ROOT, "tracker.py"))
        page = src[src.index("PAGE = r"):]
        block = page[page.index("const I18N"):]
        en = block[block.index("en:{"):block.index("es:{")]
        defined = set(re.findall(r"(?:^|[{,\s])([a-zA-Z_][a-zA-Z0-9_]*):(?=['\"`(])", en))
        used = set(re.findall(r"\bt\('([a-zA-Z0-9_]+)'", page)) | set(re.findall(r'data-i18n(?:-aria|-title)?="([a-zA-Z0-9_]+)"', page))
        self.assertEqual(used - defined, set())


class ApplyTest(Base):
    def settings(self, value=None):
        path = os.path.join(self.home, ".claude", "settings.json")
        if value is not None:
            with open(path, "w") as f:
                json.dump(value, f)
        return read(path)

    def test_apply_sets_the_key_keeps_the_rest_and_undo_puts_it_back(self):
        self.settings({"model": "opus", "env": {"FOO": "1"}})
        self.t.apply_rec("subagent-model")
        self.assertEqual(self.settings(), {"model": "opus", "env": {"FOO": "1", "CLAUDE_CODE_SUBAGENT_MODEL": "sonnet"}})
        self.assertTrue([f for f in os.listdir(os.path.join(self.home, ".claude")) if ".bak-tokenometro-" in f])
        self.t.apply_rec("subagent-model")  # twice is once
        self.t.undo_rec("subagent-model")
        self.assertEqual(self.settings(), {"model": "opus", "env": {"FOO": "1"}})

    def test_undo_leaves_what_you_changed_by_hand(self):
        self.settings({"autoCompactWindow": 200000})
        self.t.apply_rec("ctx")
        self.assertEqual(self.settings()["autoCompactWindow"], 300000)
        self.settings({"autoCompactWindow": 250000})
        self.t.undo_rec("ctx")
        self.assertEqual(self.settings()["autoCompactWindow"], 250000)

    def test_only_known_recommendations(self):
        with self.assertRaises(ValueError):
            self.t.apply_rec("anything")
        with self.assertRaises(ValueError):
            self.t.undo_rec("ctx")

    def test_card_offers_apply_and_then_shows_it_applied(self):
        recs = [{"id": "ctx", "status": "todo"}, {"id": "reads", "status": "todo"}]
        con = self.t.connect()
        self.t.attach_applied(con, recs)
        self.assertEqual([r["can_apply"] for r in recs], [True, False])
        self.t.apply_rec("ctx")
        self.t.attach_applied(con, recs)
        con.close()
        self.assertFalse(recs[0]["can_apply"])
        self.assertEqual(recs[0]["applied"]["day"], datetime.now().strftime("%Y-%m-%d"))

    def test_http_apply_needs_the_page_token(self):
        self.settings({})
        srv = ThreadingHTTPServer(("127.0.0.1", 0), self.t.H)
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        port = srv.server_address[1]
        post = lambda headers: urllib.request.urlopen(urllib.request.Request(
            f"http://127.0.0.1:{port}/api/apply", data=b'{"id": "ctx"}', headers=headers, method="POST"), timeout=10)
        try:
            page = urllib.request.urlopen(f"http://127.0.0.1:{port}/", timeout=10).read().decode()
            self.assertIn(self.t._PAGE_TOKEN, page)
            for headers in ({}, {"X-Tokenometro-Page": "wrong"},
                            {"X-Tokenometro-Page": self.t._PAGE_TOKEN, "Origin": "https://evil.example"}):
                with self.assertRaises(urllib.error.HTTPError) as e:
                    post(headers)
                self.assertEqual(e.exception.code, 403)
            self.assertNotIn("autoCompactWindow", self.settings())
            self.assertEqual(json.loads(post({"X-Tokenometro-Page": self.t._PAGE_TOKEN}).read()), {"ok": True})
            self.assertEqual(self.settings()["autoCompactWindow"], 300000)
        finally:
            srv.shutdown()
            srv.server_close()

    def test_http_apply_answers_json_even_if_the_database_fails(self):
        self.settings({})
        srv = ThreadingHTTPServer(("127.0.0.1", 0), self.t.H)
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        port = srv.server_address[1]
        orig = self.t.apply_rec

        def boom(rid):
            raise sqlite3.OperationalError("database is locked")

        self.t.apply_rec = boom
        try:
            req = urllib.request.Request(f"http://127.0.0.1:{port}/api/apply", data=b'{"id": "ctx"}',
                                         headers={"X-Tokenometro-Page": self.t._PAGE_TOKEN}, method="POST")
            with self.assertRaises(urllib.error.HTTPError) as e:
                urllib.request.urlopen(req, timeout=10)
            self.assertEqual(e.exception.code, 500)
            body = json.loads(e.exception.read())
            self.assertEqual(body["ok"], False)
            self.assertIn("locked", body["error"])
        finally:
            self.t.apply_rec = orig
            srv.shutdown()
            srv.server_close()


class ReportTest(Base):
    clients = {"clients": {"acme": ["/work/"]}}

    def setUp(self):
        super().setUp()
        now = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")
        # 1M input tokens of claude-opus-5-5 today, plus a model prices.json does not know
        self.write("s.jsonl", [record("11111111-1111-4111-a111-111111111111", now, "m1"),
                               record("11111111-1111-4111-a111-111111111111", now, "m2", "claude-future-9", inp=10)])
        self.t.ingest()

    def test_unpriced_models_are_reported(self):
        names = [m["model"] for m in self.t.data(7, self.t.ALL)["unpriced"]]
        self.assertEqual(names, ["claude-future-9"])

    def test_csv_report(self):
        import csv
        import io
        month = datetime.now().strftime("%Y-%m")
        self.t.set_currency("EUR")
        rows = list(csv.DictReader(io.StringIO(self.t.report(month, "session"))))
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["client"], "acme")
        self.assertGreater(float(rows[0]["cost_usd"]), 0)
        self.assertIn("cost_eur", rows[0])
        by_client = list(csv.DictReader(io.StringIO(self.t.report(month, "client"))))
        self.assertEqual([r["client"] for r in by_client], ["acme"])
        self.assertEqual(self.t.report("1999-01", "session").count("\n"), 1)  # header only

    def test_json_report_and_digest(self):
        month = datetime.now().strftime("%Y-%m")
        self.t.set_currency("EUR")
        r = json.loads(self.t.report(month, "session", as_json=True))
        self.assertEqual(r["month"], month)
        self.assertEqual(len(r["rows"]), 1)
        row = r["rows"][0]
        self.assertEqual(row["client"], "acme")
        self.assertGreater(row["cost_usd"], 0)
        self.assertIn("cost_eur", row)
        self.assertEqual(row["input_tokens"], 1_000_010)
        self.assertEqual(json.loads(self.t.report("1999-01", "client", as_json=True))["rows"], [])
        today = date.today()
        d = json.loads(self.t.digest(today - timedelta(days=today.weekday()), as_json=True))
        self.assertGreater(d["cost_usd"], 0)
        self.assertEqual(d["sessions"], 1)
        self.assertEqual(d["unpriced_models"], ["claude-future-9"])
        self.assertEqual(d["top_sessions"][0]["session"], "11111111-1111-4111-a111-111111111111")

    def test_csv_cells_are_never_formulas(self):
        self.assertEqual(self.t._cell('=HYPERLINK("http://x")'), '\'=HYPERLINK("http://x")')
        self.assertEqual(self.t._cell("@SUM(A1)"), "'@SUM(A1)")
        self.assertEqual(self.t._cell("Add refund endpoint"), "Add refund endpoint")
        self.assertEqual(self.t._cell(-3.5), -3.5)


if __name__ == "__main__":
    unittest.main()
