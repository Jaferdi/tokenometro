"""Ingestion, database schema, clients, prices and cost."""
import json
import os
import sqlite3
import sys
import threading
import time
import unittest
from datetime import datetime, timezone

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from support import read, record, Base, turn, shape, ROOT, PRICE_FIELDS  # noqa: E402


class PricesTest(unittest.TestCase):
    def test_every_model_has_every_field(self):
        prices = read(os.path.join(ROOT, "prices.json"))
        for name, p in prices.items():
            if name.startswith("_") and name != "_default":
                continue
            for f in PRICE_FIELDS:
                self.assertIsInstance(p.get(f), (int, float), f"{name}.{f}")
                self.assertGreaterEqual(p[f], 0, f"{name}.{f}")

    def test_currency_block(self):
        cur = read(os.path.join(ROOT, "prices.json"))["_currency"]
        self.assertIn(cur["default"], ("USD", "EUR"))
        self.assertGreater(cur["eur_per_usd"], 0)


class CostTest(Base):
    def test_longest_model_name_wins(self):
        ts = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")
        self.write("s.jsonl", [record("s1", ts, "m1", "claude-opus-5-5"), record("s1", ts, "m2", "claude-opus-5")])
        self.t.ingest()
        prices = self.t.load_prices()
        self.assertAlmostEqual(self.cost("claude-opus-5-5"), prices["claude-opus-5-5"]["input"])
        self.assertAlmostEqual(self.cost("claude-opus-5"), prices["claude-opus-5"]["input"])

    def test_unknown_model_uses_default(self):
        ts = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")
        self.write("s.jsonl", [record("s1", ts, "m1", "some-future-model")])
        self.t.ingest()
        self.assertAlmostEqual(self.cost("some-future-model"), self.t.load_prices()["_default"]["input"])

    def test_money_converts_only_for_display(self):
        self.t.set_currency("USD")
        self.assertIn("$", self.t.money(10, 0))
        rate = self.t._currency_cfg()[0]
        self.t.set_currency("EUR")
        self.assertIn("€", self.t.money(10, 0))
        self.assertIn(str(round(10 * rate)), self.t.money(10, 0))


class IngestTest(Base):
    def count(self):
        con = sqlite3.connect(self.t.DB)
        try:
            return con.execute("SELECT COUNT(*) FROM msgs").fetchone()[0]
        finally:
            con.close()

    def test_partial_line_waits_for_its_end(self):
        ts = "2026-11-25T09:00:00.000Z"
        self.write("s.jsonl", [record("s1", ts, "m1")])
        with open(os.path.join(self.proj, "s.jsonl"), "a") as f:
            f.write('{"type":"assistant","sessionId":"s1"')
        self.t.ingest()
        self.assertEqual(self.count(), 1)
        self.write("s.jsonl", [record("s1", ts, "m1"), record("s1", ts, "m2")])
        self.t.ingest()
        self.assertEqual(self.count(), 2)

    def test_type_first_and_spaces(self):
        ts = "2026-11-25T09:00:00.000Z"
        line = record("s1", ts, "m1", first_type=True).replace('":"', '": "')
        self.write("s.jsonl", [line, '{"type":"api-request-blob","body":{"type":"user"}}'])
        self.t.ingest()
        self.assertEqual(self.count(), 1)

    def test_rewritten_file_is_read_again(self):
        ts = "2026-11-25T09:00:00.000Z"
        self.write("s.jsonl", [record("aaaa", ts, "a1"), record("aaaa", ts, "a2")])
        self.t.ingest()
        self.write("s.jsonl", [record("bbbb", ts, f"b{i}") for i in range(4)])
        self.t.ingest()
        con = sqlite3.connect(self.t.DB)
        ids = {r[0] for r in con.execute("SELECT id FROM msgs")}
        con.close()
        self.assertTrue({"b0", "b1", "b2", "b3"} <= ids)

    def test_malformed_lines_are_skipped(self):
        ts = "2026-11-25T09:00:00.000Z"
        self.write("s.jsonl", ['{"type":"assistant", broken', '{"type":"assistant","message":"not a dict"}',
                               record("s1", ts, "m1")])
        self.t.ingest()
        self.assertEqual(self.count(), 1)

    def test_a_database_error_is_reported_once_and_shown_in_the_panel(self):
        import contextlib
        import io
        ts = "2026-11-25T09:00:00.000Z"
        self.write("s.jsonl", [record("s1", ts, "m1")])
        con = self.t.connect()
        con.execute("CREATE TRIGGER no_files BEFORE INSERT ON files BEGIN SELECT RAISE(ABORT, 'boom'); END")
        con.commit()
        con.close()
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            self.t.ingest()
            self.t.ingest()  # the retry must not print the same failure again
        self.assertEqual(self.count(), 0)  # nothing of the rejected file was saved
        self.assertEqual(err.getvalue().count("ingest error"), 1)
        self.assertIn("s.jsonl", err.getvalue())
        self.assertIn("boom", err.getvalue())
        r = self.t.data(7, self.t.ALL)
        self.assertEqual((r["ingest_errors"]["n"], r["ingest_errors"]["file"], r["ingest_errors"]["error"]),
                         (1, "s.jsonl", "boom"))
        con = self.t.connect()
        con.execute("DROP TRIGGER no_files")
        con.commit()
        con.close()
        self.t.ingest()
        self.assertEqual(self.count(), 1)
        self.assertEqual(self.t.data(7, self.t.ALL)["ingest_errors"]["n"], 0)

    def test_maybe_ingest_skips_when_recent_and_concurrent_callers_scan_once(self):
        ts = "2026-11-25T09:00:00.000Z"
        self.write("s.jsonl", [record("s1", ts, "m1")])
        self.t._last_ingest = 0
        calls = []
        orig = self.t._ingest_file

        def slow(*a, **k):
            calls.append(1)
            time.sleep(0.05)
            return orig(*a, **k)

        self.t._ingest_file = slow
        th = [threading.Thread(target=self.t.maybe_ingest, args=(20,)) for _ in range(3)]
        for x in th:
            x.start()
        for x in th:
            x.join()
        self.assertEqual(len(calls), 1)  # the panel's refresh and the loop at once: one scan
        self.assertEqual(self.count(), 1)
        self.assertEqual(self.t.maybe_ingest(20), 0)  # fresh: another caller inside the window does nothing
        self.write("s.jsonl", [record("s1", ts, "m1"), record("s1", ts, "m2")])
        self.assertEqual(self.t.maybe_ingest(20), 0)  # new lines wait for the window
        self.assertEqual(self.count(), 1)
        self.assertEqual(self.t.maybe_ingest(0), 1)  # window passed
        self.assertEqual(self.count(), 2)


class SchemaCacheTest(Base):
    def test_the_schema_is_checked_once_per_database_and_version(self):
        calls = []
        orig = self.t._ensure_schema

        def counting(con):
            calls.append(1)
            return orig(con)

        self.t._ensure_schema = counting
        for _ in range(2):
            self.t.connect().close()
        self.assertEqual(len(calls), 1)  # second connection: one PRAGMA schema_version, no DDL
        # another process changing the schema (any DDL moves schema_version) is noticed
        raw = sqlite3.connect(self.t.DB)
        raw.execute("ALTER TABLE msgs ADD COLUMN extra TEXT")
        raw.commit()
        raw.close()
        self.t.connect().close()
        self.assertEqual(len(calls), 2)
        # a database file that was deleted is created again
        for f in (self.t.DB, self.t.DB + "-wal", self.t.DB + "-shm"):
            if os.path.exists(f):
                os.remove(f)
        con = self.t.connect()
        try:
            self.assertEqual(len(calls), 3)
            self.assertIn("msgs", [r[0] for r in con.execute("SELECT name FROM sqlite_master WHERE type='table'")])
        finally:
            con.close()


class ClaudeConfigDirTest(Base):
    def tearDown(self):
        os.environ.pop("CLAUDE_CONFIG_DIR", None)
        super().tearDown()

    def test_defaults_include_dot_config_claude(self):
        newer = os.path.join(self.home, ".config", "claude")
        os.makedirs(os.path.join(newer, "projects"))
        self.assertEqual(self.t._claude_dirs(), [newer, os.path.join(self.home, ".claude")])

    def test_env_list_replaces_defaults_and_skips_empty_folders(self):
        a, b, empty = (os.path.join(self.tmp, x) for x in ("a", "b", "empty"))
        for d in (a, b):
            os.makedirs(os.path.join(d, "projects"))
        os.makedirs(empty)
        os.environ["CLAUDE_CONFIG_DIR"] = f"{a}, {empty} ,{b}"
        self.assertEqual(self.t._claude_dirs(), [a, b])

    def wsl_root(self, *users):
        root = os.path.join(self.tmp, "mnt")
        for u in users:
            os.makedirs(os.path.join(root, "c", "Users", u, ".claude", "projects"), exist_ok=True)
        os.makedirs(os.path.join(root, "c", "Users", "Public"), exist_ok=True)
        return root

    def test_wsl_also_reads_the_windows_folder(self):
        root = self.wsl_root("ana")
        os.environ["WSL_DISTRO_NAME"] = "Ubuntu"
        try:
            self.assertEqual(self.t._windows_dirs_from_wsl(root), [os.path.join(root, "c", "Users", "ana", ".claude")])
        finally:
            os.environ.pop("WSL_DISTRO_NAME")

    def test_wsl_skips_windows_when_several_users_have_claude_or_not_in_wsl(self):
        root = self.wsl_root("ana", "luis")
        os.environ["WSL_DISTRO_NAME"] = "Ubuntu"
        try:
            self.assertEqual(self.t._windows_dirs_from_wsl(root), [])
        finally:
            os.environ.pop("WSL_DISTRO_NAME")
        self.assertEqual(self.t._windows_dirs_from_wsl(self.wsl_root("ana")), [])  # not WSL: never looks

    def test_ingest_reads_every_folder(self):
        other = os.path.join(self.tmp, "other", "projects", "-work-other")
        os.makedirs(other)
        ts = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")
        self.write("s.jsonl", [record("s1", ts, "m1", "claude-opus-5-5")])
        with open(os.path.join(other, "o.jsonl"), "w") as f:
            f.write(record("s2", ts, "m2", "claude-opus-5-5") + "\n")
        self.t.PROJECTS_DIRS = [os.path.join(self.home, ".claude", "projects"), os.path.dirname(other)]
        self.t.ingest()
        con = self.t.connect()
        try:
            self.assertEqual(con.execute("SELECT COUNT(DISTINCT session) FROM msgs").fetchone()[0], 2)
        finally:
            con.close()


class ClientsFileTest(Base):
    def load(self, cfg):
        with open(self.t.CLIENTS_FILE, "w") as f:
            json.dump(cfg, f)
        return self.t._load_groups()[0]

    def test_made_up_clients_from_earlier_installs_are_ignored_but_real_ones_kept(self):
        cfg = {"clients": {"company-a": ["/work/company-a"], "company-b": ["/work/company-b", "/clients/b"],
                           "acme": ["/work/acme"], "company-c": ["/work/company-a", "/x"]}}
        self.assertEqual(set(self.load(cfg)), {"acme", "company-c"})


class SecretsTest(Base):
    def test_masks(self):
        cases = {
            "curl -u admin:hunter2 https://x": "hunter2",
            "git clone https://bob:s3cr3t@github.com/x": "s3cr3t",
            'curl -H "Cookie: sid=abc123" x': "abc123",
            "mysql -psecretpw db": "secretpw",
            "export API_KEY=sk-live-1234567890": "sk-live-1234567890",
            "curl -H 'Authorization: Bearer eyJhbGciOi.payload.sig'": "eyJhbGciOi",
        }
        for cmd, secret in cases.items():
            self.assertNotIn(secret, self.t.input_head("Bash", {"command": cmd}), cmd)
        self.assertEqual(self.t.input_head("Bash", {"command": "ls -la"}), "ls -la")


class BranchAndFixedCostTest(Base):
    def test_task_comes_from_the_branch_name(self):
        for branch, task in (("feature/7067", "7067"), ("fix/ABC-123-login", "ABC-123"), ("task/18499-ui", "18499"),
                             ("main", None), ("feature/v2", None), ("release/1.10", None), ("", None), (None, None)):
            self.assertEqual(self.t.task_of(branch), task, branch)

    def test_a_task_spans_repos_and_other_branches_keep_their_name(self):
        self.write("a.jsonl", [turn("s1", "m1", "/work/front", "feature/7067"), turn("s2", "m2", "/work/back", "feature/7067"),
                               turn("s3", "m3", "/work/front", "main"), turn("s4", "m4", "/work/nogit")])
        self.t.ingest()
        rows = {r["task"] or r["branch"]: r for r in self.t.data(7, self.t.ALL)["branches"]}
        self.assertEqual(set(rows), {"7067", "main"})
        self.assertEqual(rows["7067"]["repos"], ["back", "front"])
        self.assertEqual(rows["7067"]["sessions"], 2)

    def test_branch_comes_from_git_commands_outside_a_repo(self):
        f = self.t.branches_from_commands
        self.assertEqual(f(["cd /w/front && git fetch -q && git switch -c feature/7118 origin/develop"]), ("feature/7118", {"front"}))
        self.assertEqual(f(["git -C api-docs switch -q -c feature/7067 origin/develop --no-track"]), ("feature/7067", {"api-docs"}))
        self.assertEqual(f(["git push -u origin HEAD:feature/7174"])[0], "feature/7174")
        self.assertEqual(f(["git branch -m feature/7144 feature/7174"])[0], "feature/7174")
        self.assertEqual(f(["git show origin/feature/7067:a.txt", "git switch develop", "git checkout -- a.py"]), (None, set()))
        self.assertEqual(f(["git push -u origin", "git checkout -q package-lock.json", "git checkout 29683599d7",
                            "git checkout --theirs apps/web/src/routes.ts", "git checkout src/app.ts"]), (None, set()))
        self.assertEqual(f(["git checkout feature/7067"])[0], "feature/7067")
        self.assertEqual(f(["git checkout feature/7067", "git checkout -b fix-login"])[0], "fix-login")
        self.assertEqual(f(["git checkout apps/web/src", "git checkout docker/Dockerfile", "git push origin v1.2.0",
                            'git commit -m "fix: git checkout feature/old"', "git push origin refs/tags/v2"]), (None, set()))
        self.assertEqual(f(["git checkout -qb feature/7067"])[0], "feature/7067")
        self.assertEqual(f(["git switch -t origin/feature/7067"])[0], "feature/7067")
        self.assertEqual(f(["git worktree add -b feature/12 ../wt origin/develop"])[0], "feature/12")
        self.assertEqual(f(["git switch -c feature/1", "git push origin feature/2"])[0], "feature/1")
        self.assertEqual(f(['cd "../my repo" && git switch -c feature/7', "cd .. && git switch feature/7"]),
                         ("feature/7", {"my repo"}))
        self.assertEqual(f(["git switch -c feature/8"]), ("feature/8", set()))
        self.assertEqual(f(["git switch feature/1", "git push origin feature/2", "git push origin feature/2"])[0], "feature/2")

    def test_sessions_outside_a_repo_join_their_task(self):
        bash = lambda c: ("Bash", {"command": c})
        self.write("a.jsonl", [turn("s1", "m1", "/work/front", "feature/7067"),
                               turn("s2", "m2", "/work", tools=[bash("cd /work/back && git switch -c feature/7067 origin/develop")]),
                               turn("s3", "m3", "/work", tools=[bash("git -C /work/x push origin feature/9001")]),
                               turn("s4", "m4", "/work", tools=[bash("git status")])])
        self.t.ingest()
        rows = {r["task"] or r["branch"]: r for r in self.t.data(7, self.t.ALL)["branches"]}
        self.assertEqual(set(rows), {"7067", "9001"})
        self.assertEqual(rows["7067"]["repos"], ["back", "front"])
        self.assertEqual(rows["7067"]["sessions"], 2)
        self.assertEqual(rows["9001"]["repos"], ["x"])

    def test_a_session_with_a_logged_branch_is_not_counted_twice(self):
        bash = lambda c: ("Bash", {"command": c})
        self.write("a.jsonl", [turn("s1", "m1", "/work", tools=[bash("git switch -c feature/500 origin/develop")]),
                               turn("s1", "m2", "/work/front", "feature/600")])
        self.t.ingest()
        self.assertEqual([r["task"] for r in self.t.data(7, self.t.ALL)["branches"]], ["600"])

    def test_git_commands_keep_a_longer_head(self):
        cmd = "cd /" + "a" * 200 + "/repo && git fetch -q && git switch -c feature/7118 origin/develop"
        self.assertIn("feature/7118", self.t.input_head("Bash", {"command": cmd}))
        self.assertEqual(len(self.t.input_head("Bash", {"command": "echo " + "x" * 300})), 160)

    def test_fixed_cost_parts_ignore_subagents_and_deferred_tools(self):
        self.write("s1.jsonl", [shape("s1", mcp="docs", deferred=3), turn("s1", "m1")])
        sub = os.path.join(self.proj, "s1", "subagents")
        os.makedirs(sub)
        with open(os.path.join(sub, "agent-x.jsonl"), "w") as f:
            f.write(shape("s1", system=10) + "\n")
        self.t.ingest()
        fx = self.t.data(7, self.t.ALL)["fixed"]
        parts = {p["k"]: p["tokens"] for p in fx["parts"]}
        self.assertEqual(parts["system"], 2_000)
        self.assertIn("mcp:docs", parts)
        self.assertNotIn("mcp:later", parts)
        self.assertEqual(fx["deferred"], 3)
        self.assertEqual(fx["servers"]["docs"]["sessions"], 1)

    def test_fixed_cost_is_the_smallest_context_read_on_every_turn(self):
        self.write("s1.jsonl", [turn("s1", "m1", ctx=50_000, minutes_ago=3), turn("s1", "m2", ctx=30_000, minutes_ago=2),
                                turn("s1", "m3", ctx=90_000, minutes_ago=1)])
        self.t.ingest()
        p = self.t.load_prices()["claude-opus-5-5"]
        fx = self.t.data(7, self.t.ALL)["fixed"]
        self.assertEqual(fx["base"], 30_000)
        self.assertAlmostEqual(fx["cost"], 30_000 * (3 * p["cache_read"] + p["cache_write_5m"]) / 1e6, places=6)

    def test_heavy_unused_mcp_server_is_recommended(self):
        lines = []
        for i in range(4):
            lines += [shape(f"s{i}", mcp="docs"), turn(f"s{i}", f"m{i}", minutes_ago=i)]
        self.write("a.jsonl", lines)
        self.t.ingest()
        self.assertIn("mcp", [r["id"] for r in self.t.data(7, self.t.ALL)["recs"]])
        self.write("b.jsonl", [turn(f"s{i}", f"u{i}", tools=["mcp__docs__a"]) for i in range(2)])
        self.t.ingest()
        self.assertNotIn("mcp", [r["id"] for r in self.t.data(7, self.t.ALL)["recs"]])

    def test_old_database_gets_the_branch_and_reads_history_again(self):
        con = sqlite3.connect(self.t.DB)
        con.executescript("""CREATE TABLE files(path TEXT PRIMARY KEY, offset INTEGER, size INTEGER);
            CREATE TABLE msgs(id TEXT PRIMARY KEY, ts TEXT, day TEXT, hour INTEGER, session TEXT, project TEXT, client TEXT,
              model TEXT, sidechain INTEGER, agent TEXT, inp INTEGER, cw5 INTEGER, cw1h INTEGER, cr INTEGER, out INTEGER,
              think INTEGER, web INTEGER);
            INSERT INTO files VALUES('x.jsonl', 500, 500);""")
        con.commit()
        con.close()
        con = self.t.connect()
        try:
            self.assertIn("branch", [r[1] for r in con.execute("PRAGMA table_info(msgs)")])
            self.assertEqual(con.execute("SELECT offset FROM files").fetchone()[0], 0)
        finally:
            con.close()


if __name__ == "__main__":
    unittest.main()
