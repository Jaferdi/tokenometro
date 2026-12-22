"""Codex: its rollouts read into the same tables, the agent filter, its own cards and its prices."""
import csv
import io
import json
import os
import sqlite3
import sys
import unittest
from datetime import datetime, timedelta, timezone

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from support import record, Base, paused  # noqa: E402


def codex_usage(inp, cached, out, reasoning=0):
    return {"input_tokens": inp, "cached_input_tokens": cached, "cache_write_input_tokens": 0,
            "output_tokens": out, "reasoning_output_tokens": reasoning, "total_tokens": inp + out}


def codex(ts, kind, payload):
    return json.dumps({"timestamp": ts, "type": kind, "payload": payload})


def codex_count(total, last):
    return {"type": "token_count", "info": {"total_token_usage": total, "last_token_usage": last}}


class CodexTest(Base):
    """Rollouts shaped like Codex's own (~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl), with made-up ids and text."""
    MAIN, SUB = "0000aaaa-0000-7000-8000-000000000001", "0000aaaa-0000-7000-8000-000000000002"

    def setUp(self):
        super().setUp()
        day = datetime.now(timezone.utc).replace(hour=12, minute=0, second=0, microsecond=0)
        self.ts = lambda s: (day + timedelta(seconds=s)).strftime("%Y-%m-%dT%H:%M:%S.000Z")
        self.dir = os.path.join(self.home, ".codex", "sessions", *day.strftime("%Y %m %d").split())
        os.makedirs(self.dir)

    def rollout(self, name, lines, mode="w"):
        with open(os.path.join(self.dir, f"rollout-{name}.jsonl"), mode, encoding="utf-8") as f:
            f.write("".join(x + "\n" for x in lines))

    def main_session(self):
        ts = self.ts
        return [
            codex(ts(0), "session_meta", {"id": self.MAIN, "session_id": self.MAIN, "cwd": "/work/demo",
                                          "originator": "codex_work_desktop", "git": {"branch": "feature/ABC-7"}}),
            codex(ts(1), "turn_context", {"turn_id": "t1", "cwd": "/work/demo", "model": "gpt-9"}),
            codex(ts(2), "response_item", {"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "<environment_context><cwd>/work/demo</cwd></environment_context>"}]}),
            codex(ts(3), "response_item", {"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "fix the login form"}]}),
            codex(ts(4), "response_item", {"type": "custom_tool_call", "call_id": "call_1", "name": "exec",
                                           "input": "git status --short"}),
            codex(ts(5), "response_item", {"type": "custom_tool_call_output", "call_id": "call_1",
                                           "output": [{"type": "input_text", "text": "M login.py"}]}),
            codex(ts(6), "token_usage_record", {"thread_id": self.MAIN, "session_id": self.MAIN, "turn_id": "t1",
                                                "response_id": "resp_1", "usage": codex_usage(1000, 600, 50, 20)}),
            codex(ts(6), "event_msg", codex_count(codex_usage(1000, 600, 50), codex_usage(1000, 600, 50))),
            codex(ts(7), "token_usage_record", {"thread_id": self.MAIN, "session_id": self.MAIN, "turn_id": "t1",
                                                "response_id": "resp_2", "usage": codex_usage(2000, 1500, 100)}),
        ]

    def rows(self, sql, args=()):
        con = self.t.connect()
        try:
            return con.execute(sql, args).fetchall()
        finally:
            con.close()

    def test_reads_each_response_once_with_cached_input_apart(self):
        self.rollout("main", self.main_session())
        with open(os.path.join(self.home, ".codex", "session_index.jsonl"), "w", encoding="utf-8") as f:
            f.write(json.dumps({"id": self.MAIN, "thread_name": "Fix the login"}) + "\n")
        self.t.ingest()
        self.assertEqual(self.rows("SELECT id, session, model, inp, cr, out, think, sidechain, src, branch FROM msgs ORDER BY id"), [
            ("resp_1", self.MAIN, "gpt-9", 400, 600, 50, 20, 0, "codex", "feature/ABC-7"),
            ("resp_2", self.MAIN, "gpt-9", 500, 1500, 100, 0, 0, "codex", "feature/ABC-7")])
        self.assertEqual(self.rows("SELECT chars, src FROM prompts"), [(len("fix the login form"), "codex")])  # not the injected context
        self.assertEqual(self.rows("SELECT name, msg_id, result_chars, input_head, src FROM tools"),
                         [("exec", "resp_1", len("M login.py"), "git status --short", "codex")])
        self.assertEqual(self.rows("SELECT title FROM titles WHERE session=?", (self.MAIN,)), [("Fix the login",)])
        self.assertEqual(self.t.ingest(), 0)  # nothing new: nothing read again

    def test_cost_uses_the_cache_read_price(self):
        with open(os.path.join(self.app, "prices.json"), "w") as f:
            json.dump({"gpt-9": {"input": 2, "output": 10, "cache_read": 0.2, "cache_write_5m": 2, "cache_write_1h": 2}}, f)
        self.rollout("main", self.main_session())
        self.t.ingest()
        self.assertAlmostEqual(self.cost("gpt-9"), (900 * 2 + 2100 * 0.2 + 150 * 10) / 1e6)

    def test_reading_in_two_steps_keeps_the_model_and_session(self):
        lines = self.main_session()
        self.rollout("main", lines[:7])
        self.t.ingest()
        self.rollout("main", lines[7:], "a")
        self.t.ingest()
        self.assertEqual(self.rows("SELECT id, model, session FROM msgs ORDER BY id"),
                         [("resp_1", "gpt-9", self.MAIN), ("resp_2", "gpt-9", self.MAIN)])

    def test_an_automatic_review_counts_as_a_subagent_of_its_session(self):
        self.rollout("main", self.main_session())
        self.rollout("sub", [
            codex(self.ts(10), "session_meta", {"id": self.SUB, "session_id": self.MAIN, "parent_thread_id": self.MAIN,
                                                "cwd": "/work/demo", "thread_source": "guardian_review"}),
            codex(self.ts(11), "turn_context", {"turn_id": "t9", "model": "codex-auto-review"}),
            # a fork starts by repeating its parent's numbers: only its own records count
            codex(self.ts(11), "event_msg", codex_count(codex_usage(3000, 2100, 150), codex_usage(2000, 1500, 100))),
            codex(self.ts(12), "response_item", {"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "review this command"}]}),
            codex(self.ts(13), "token_usage_record", {"thread_id": self.SUB, "session_id": self.MAIN, "response_id": "resp_9",
                                                      "usage": codex_usage(800, 0, 10)}),
        ])
        self.t.ingest()
        self.assertEqual(self.rows("SELECT session, sidechain, agent, model FROM msgs WHERE id NOT IN ('resp_1', 'resp_2')"),
                         [(self.MAIN, 1, self.SUB, "codex-auto-review")])
        self.assertEqual(self.rows("SELECT COUNT(*) FROM prompts"), [(1,)])  # the review request is not your message

    def test_older_rollouts_without_records_use_the_running_count(self):
        self.rollout("old", [
            codex(self.ts(0), "session_meta", {"id": self.MAIN, "cwd": "/work/demo"}),
            codex(self.ts(1), "turn_context", {"model": "gpt-9"}),
            codex(self.ts(2), "event_msg", codex_count(codex_usage(1000, 600, 50), codex_usage(1000, 600, 50))),
            codex(self.ts(3), "event_msg", codex_count(codex_usage(1000, 600, 50), codex_usage(1000, 600, 50))),  # repeated
            codex(self.ts(4), "event_msg", codex_count(codex_usage(3000, 2100, 150), codex_usage(2000, 1500, 100))),
            codex(self.ts(5), "event_msg", {"type": "token_count", "info": None}),
        ])
        self.t.ingest()
        self.assertEqual(self.rows("SELECT inp, cr, out FROM msgs ORDER BY ts"), [(400, 600, 50), (500, 1500, 100)])

    def test_a_record_after_running_counts_replaces_them(self):
        lines = self.main_session()
        early = codex(self.ts(5), "event_msg", codex_count(codex_usage(1000, 600, 50), codex_usage(1000, 600, 50)))
        self.rollout("main", lines[:6] + [early])
        self.t.ingest()
        self.assertEqual(len(self.rows("SELECT * FROM msgs")), 1)
        self.rollout("main", lines[6:], "a")
        self.t.ingest()
        self.assertEqual(self.rows("SELECT id FROM msgs ORDER BY id"), [("resp_1",), ("resp_2",)])

    def test_filter_by_agent_and_cards_only_from_claude(self):
        self.rollout("main", self.main_session())
        now = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")
        self.write("s.jsonl", [record("11111111-1111-4111-a111-111111111111", now, "m1")])
        self.t.ingest()
        both = self.t.data(7, self.t.ALL)
        self.assertEqual(sorted(x["src"] for x in both["sources"]), ["claude", "codex"])
        self.assertEqual(both["kpi_range"]["sessions"], 2)
        only = self.t.data(7, self.t.ALL, src="codex")
        self.assertEqual(only["kpi_range"]["sessions"], 1)
        self.assertEqual([x["session"] for x in only["sessions"]], [self.MAIN])
        self.assertTrue(only["recs"])
        self.assertTrue(all(x["id"].startswith("codex-") for x in only["recs"]))  # no Claude Code card on Codex
        self.assertFalse(any(x["id"].startswith("codex-") for x in self.t.data(7, self.t.ALL, src="claude")["recs"]))
        self.assertEqual(self.t.data(7, self.t.ALL, src="claude")["kpi_range"]["turns"], 1)
        self.assertEqual(self.t.data(7, self.t.ALL, src="nope")["src"], self.t.ALL)
        r = json.loads(self.t.report(datetime.now().strftime("%Y-%m"), as_json=True, src="codex"))
        self.assertEqual([(x["session"], x["agent"]) for x in r["rows"]], [(self.MAIN, "codex")])
        self.assertEqual(r["rows"][0]["messages"], 1)
        head = next(csv.reader(io.StringIO(self.t.report(datetime.now().strftime("%Y-%m")))))
        self.assertEqual((head[0], head[-1]), ("client", "agent"))  # added at the end: existing columns keep their place

    def test_codex_only_user_gets_no_claude_cards(self):
        self.rollout("main", self.main_session())
        self.t.ingest()
        recs = self.t.data(7, self.t.ALL)["recs"]
        self.assertTrue(recs)
        self.assertTrue(all(x["id"].startswith("codex-") for x in recs))

    def test_a_fork_replaying_its_parents_records_leaves_them_in_the_parent(self):
        self.rollout("main", self.main_session())
        self.t.ingest()
        self.rollout("sub", [
            codex(self.ts(10), "session_meta", {"id": self.SUB, "session_id": self.MAIN, "parent_thread_id": self.MAIN}),
            codex(self.ts(11), "token_usage_record", {"thread_id": self.MAIN, "session_id": self.MAIN, "response_id": "resp_2",
                                                      "usage": codex_usage(2000, 1500, 100)}),
        ])
        self.t.ingest()
        self.assertEqual(self.rows("SELECT id, sidechain FROM msgs ORDER BY id"), [("resp_1", 0), ("resp_2", 0)])

    def test_shell_calls_with_a_command_list_keep_the_command(self):
        lines = self.main_session()
        call = codex(self.ts(4), "response_item", {"type": "function_call", "call_id": "call_2", "name": "shell",
                                                   "arguments": json.dumps({"command": ["bash", "-lc", "git status"], "workdir": "/work"})})
        self.rollout("main", lines[:6] + [call] + lines[6:])
        self.t.ingest()
        self.assertEqual(self.rows("SELECT input_head FROM tools WHERE id='call_2'"), [("bash -lc git status",)])

    def test_codex_cards_follow_its_own_data_and_config(self):
        os.makedirs(os.path.join(self.home, ".codex"), exist_ok=True)
        with open(os.path.join(self.home, ".codex", "config.toml"), "w", encoding="utf-8") as f:
            f.write('model = "gpt-9"\nmodel_reasoning_effort = "high"\n[mcp_servers.x.env]\nmodel_reasoning_effort = "secret"\n')
        self.assertEqual(self.t.codex_config(), {"model": "gpt-9", "model_reasoning_effort": "high", "agents_chars": 0})
        lines = self.main_session()
        big = [codex(self.ts(20 + i), "response_item", {"type": "custom_tool_call_output", "call_id": f"call_{i}", "output": "x" * 30000})
               for i in range(3)]
        calls = [codex(self.ts(19), "response_item", {"type": "custom_tool_call", "call_id": f"call_{i}", "name": "exec", "input": "cat big"})
                 for i in range(3)]
        heavy = codex(self.ts(30), "token_usage_record", {"thread_id": self.MAIN, "session_id": self.MAIN, "response_id": "resp_3",
                                                         "usage": codex_usage(200_000, 190_000, 50_000, 45_000)})
        self.rollout("main", lines + calls + big + [heavy])
        self.t.ingest()
        recs = {x["id"]: x for x in self.t.data(7, self.t.ALL, src="codex")["recs"]}
        self.assertEqual(recs["codex-ctx"]["status"], "todo")
        self.assertEqual(recs["codex-tool-output"]["metric"], 3)
        self.assertEqual(recs["codex-reasoning"]["status"], "todo")
        self.assertIn("model_reasoning_effort", recs["codex-reasoning"]["prompt"])
        self.assertEqual(recs["codex-cache"]["status"], "ok")
        self.assertNotIn("codex-reviews", recs)  # no automatic reviews in this thread

    def test_wsl_also_finds_the_windows_codex_folder(self):
        root = os.path.join(self.tmp, "mnt")
        os.makedirs(os.path.join(root, "c", "Users", "ana", ".codex", "sessions"))
        os.environ["WSL_DISTRO_NAME"] = "Ubuntu"
        try:
            self.assertEqual(self.t._windows_dirs_from_wsl(root, ".codex", "sessions"),
                             [os.path.join(root, "c", "Users", "ana", ".codex")])
            os.makedirs(os.path.join(root, "c", "Users", "luis", ".codex", "sessions"))
            self.assertEqual(self.t._windows_dirs_from_wsl(root, ".codex", "sessions"), [])  # shared PC: CODEX_HOME decides
        finally:
            os.environ.pop("WSL_DISTRO_NAME")

    def test_codex_models_are_priced_without_a_network(self):
        prices = self.t.load_prices()
        for m in ("gpt-5.6-terra", "gpt-5.3-codex"):
            self.assertFalse(self.t.unpriced([{"model": m}], prices), m)
        self.assertTrue(self.t.unpriced([{"model": "gpt-5.5-pro"}], prices))  # left to LiteLLM, never priced as gpt-5.5

    def test_an_older_database_gets_the_agent_column_and_keeps_its_rows(self):
        self.write("s.jsonl", paused("11111111-1111-4111-a111-111111111111", 1))
        self.t.ingest()
        con = self.t.connect()
        con.execute("DROP INDEX i_msgs_src")
        for table in ("msgs", "tools", "prompts"):
            con.execute(f"ALTER TABLE {table} DROP COLUMN src")
        con.execute("DROP TABLE codex_files")
        con.commit()
        con.close()
        self.assertEqual(self.rows("SELECT src, COUNT(*) FROM msgs GROUP BY 1"), [("claude", 2)])
        self.rollout("main", self.main_session())
        self.t.ingest()
        self.assertEqual(self.rows("SELECT src, COUNT(*) FROM msgs GROUP BY 1 ORDER BY 1"), [("claude", 2), ("codex", 2)])

    def test_codex_never_changes_the_claude_figures(self):
        self.write("s.jsonl", paused("11111111-1111-4111-a111-111111111111", 5) + paused("22222222-2222-4222-a222-222222222222", 1))
        self.t.ingest()
        before = self.t.data(30, self.t.ALL, src="claude")
        self.rollout("main", self.main_session())
        self.t.ingest()
        after = self.t.data(30, self.t.ALL, src="claude")
        for key in ("kpi_range", "sessions", "models", "recs"):
            self.assertEqual(after[key], before[key], key)
        cards = [x for x in self.t.data(30, self.t.ALL)["recs"] if not x["id"].startswith("codex-")]
        self.assertEqual(cards, before["recs"])  # nor the cards when both agents are shown


if __name__ == "__main__":
    unittest.main()
