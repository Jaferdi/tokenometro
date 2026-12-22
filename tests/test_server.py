"""HTTP server, demo data and installer."""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request
from datetime import date, datetime, timedelta
from http.server import ThreadingHTTPServer
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from support import read_text, read, Base, req, ROOT, guard_env  # noqa: E402
import demo  # noqa: E402,F401  (needs ROOT on sys.path, set by support)


class DemoAndServerTest(Base):
    clients = {"clients": {"acme": ["/code/acme/"], "blue-harbor": ["/code/blue-harbor/"]}}

    def test_the_demo_child_processes_get_a_fake_home_on_every_os(self):
        real = {"CLAUDE_CONFIG_DIR": "/real/claude", "WSL_DISTRO_NAME": "Ubuntu", "WSL_INTEROP": "/run/WSL/1",
                "TOKENOMETRO_AUTO_APPLY": "1", "TOKENOMETRO_PORT": "1234"}
        with mock.patch.dict(os.environ, real):
            env = demo.child_env("/fake/home", 7999, "es", "EUR")
        self.assertEqual((env["HOME"], env["USERPROFILE"]), ("/fake/home", "/fake/home"))  # Windows reads USERPROFILE
        self.assertEqual((env["TOKENOMETRO_PORT"], env["TOKENOMETRO_LANG"], env["TOKENOMETRO_CURRENCY"]), ("7999", "es", "EUR"))
        for k in ("CLAUDE_CONFIG_DIR", "WSL_DISTRO_NAME", "WSL_INTEROP", "TOKENOMETRO_AUTO_APPLY"):
            self.assertNotIn(k, env)  # the user's own folders and settings must not leak into the demo

    def setUp(self):
        super().setUp()
        demo.generate(self.home)
        self.t.ingest()

    def test_data_has_every_section(self):
        for lang in ("en", "es"):
            self.t.set_lang(lang)
            r = self.t.data(30, self.t.ALL)
            for k in ("kpi_today", "kpi_range", "sessions", "models", "clients", "recs", "compare", "plan", "live"):
                self.assertIn(k, r)
            self.assertGreater(len(r["sessions"]), 10)
            self.assertEqual({c["client"] for c in r["clients"]} - {"acme", "blue-harbor", "otros"}, set())
        json.dumps(r)

    def test_empty_client_does_not_break(self):
        r = self.t.data(7, "nobody")
        self.assertEqual(r["sessions"], [])

    def test_demo_has_branches_and_fixed_cost(self):
        r = self.t.data(30, self.t.ALL)
        self.assertTrue(any(b["task"] == "PAY-142" for b in r["branches"]))
        self.assertGreater(r["fixed"]["measured"], 10)

    def test_weekly_digest_is_written_once(self):
        from datetime import date
        monday = date.today() - timedelta(days=date.today().weekday())
        path = self.t.write_digest(monday)
        self.assertTrue(os.path.basename(path).startswith("tokenometro-week-"))
        text = read_text(path)
        self.assertIn("# Tokenometro", text)
        self.assertIn("PAY-", text)
        with open(path, "w") as f:
            f.write("kept")
        self.t.write_digest(monday)
        self.assertEqual(read_text(path), "kept")

    def test_session_detail(self):
        sid = self.t.data(30, self.t.ALL)["sessions"][0]["session"]
        d = self.t.session_detail(sid)
        self.assertTrue(d["by_model"])

    def test_http_rejects_foreign_host(self):
        srv = ThreadingHTTPServer(("127.0.0.1", 0), self.t.H)
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        port = srv.server_address[1]
        try:
            ok = urllib.request.urlopen(f"http://127.0.0.1:{port}/api/clients", timeout=10)
            self.assertEqual(ok.status, 200)
            req = urllib.request.Request(f"http://127.0.0.1:{port}/api/data", headers={"Host": f"evil.example:{port}"})
            with self.assertRaises(urllib.error.HTTPError) as e:
                urllib.request.urlopen(req, timeout=10)
            self.assertEqual(e.exception.code, 403)
        finally:
            srv.shutdown()
            srv.server_close()

    def test_quit_needs_the_token(self):
        srv = ThreadingHTTPServer(("127.0.0.1", 0), self.t.H)
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        port = srv.server_address[1]
        self.t._TOKEN = "secret-token"
        try:
            for headers in ({}, {"X-Tokenometro-Token": "wrong"}):
                with self.assertRaises(urllib.error.HTTPError) as e:
                    urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{port}/api/quit", headers=headers), timeout=10)
                self.assertEqual(e.exception.code, 403)
            req = urllib.request.Request(f"http://127.0.0.1:{port}/api/quit", headers={"X-Tokenometro-Token": "secret-token"})
            self.assertEqual(urllib.request.urlopen(req, timeout=10).read(), b"bye")
        finally:
            srv.shutdown()
            srv.server_close()


class InstallerTest(unittest.TestCase):
    """install.py and start.py in a throwaway HOME (and LOCALAPPDATA on Windows), without starting the server."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.home = os.path.join(self.tmp, "home")
        os.makedirs(os.path.join(self.home, ".claude", "projects"))
        self.env = {k: v for k, v in os.environ.items()
                    if k not in ("CLAUDE_CONFIG_DIR", "CODEX_HOME", "WSL_DISTRO_NAME", "WSL_INTEROP")
                    and not k.startswith("TOKENOMETRO_")}
        self.env.update(HOME=self.home, USERPROFILE=self.home, LOCALAPPDATA=os.path.join(self.home, "AppData"),
                        TOKENOMETRO_NO_START="1", TOKENOMETRO_PORT="7998", PYTHONIOENCODING="utf-8")
        guard_env(self.env, self.tmp)
        self.settings = os.path.join(self.home, ".claude", "settings.json")

    def install(self, *args):
        import subprocess
        guard_env(self.env, self.tmp)
        return subprocess.run([sys.executable, os.path.join(ROOT, "install.py"), *args], env=self.env,
                              capture_output=True, text=True, encoding="utf-8", timeout=120)

    def hooks(self):
        s = read(self.settings)
        return [h["command"] for e in s.get("hooks", {}).get("SessionStart", []) for h in e.get("hooks", [])]

    def test_install_replaces_old_hooks_and_uninstall_cleans_up(self):
        with open(self.settings, "w", encoding="utf-8") as f:
            json.dump({"hooks": {"SessionStart": [
                {"hooks": [{"type": "command", "command": '"$HOME/.local/share/tokenometro/start.sh"'}]},
                {"matcher": "x", "hooks": [{"type": "command", "command": "echo mine"}]}]},
                "statusLine": {"type": "command", "command": "mybar"}}, f)
        r = self.install("--statusline")
        self.assertEqual(r.returncode, 0, r.stderr)
        hooks = self.hooks()
        self.assertEqual(len(hooks), 2)
        self.assertIn("echo mine", hooks)
        self.assertTrue(any("start.py" in h and "--port 7998" in h for h in hooks))
        dest = os.path.join(self.home, "AppData", "tokenometro") if os.name == "nt" else os.path.join(self.home, ".local", "share", "tokenometro")
        self.assertEqual(read(os.path.join(dest, "install.json")), {"via": "git"})  # picks the update command
        self.assertEqual(read(self.settings)["statusLine"]["command"], "mybar")  # someone else's: untouched
        self.assertIn("--tee", r.stdout)
        r = self.install("--uninstall")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.hooks(), ["echo mine"])

    def test_install_replaces_the_hooks_of_the_rust_executable(self):
        rust = ['"$HOME/.local/share/tokenometro/tokenometro" start',
                '"C:/Users/x/AppData/tokenometro/tokenometro.exe" start --port 7999']
        with open(self.settings, "w", encoding="utf-8") as f:
            json.dump({"hooks": {"SessionStart": [
                {"hooks": [{"type": "command", "command": c}]} for c in rust] + [
                {"hooks": [{"type": "command", "command": "echo tokenometro starts"}]}]},
                "statusLine": {"type": "command", "command": '"$HOME/.local/share/tokenometro/tokenometro" statusline'}}, f)
        r = self.install("--statusline")
        self.assertEqual(r.returncode, 0, r.stderr)
        hooks = self.hooks()
        self.assertEqual(len(hooks), 2, hooks)
        self.assertIn("echo tokenometro starts", hooks)
        self.assertIn("statusline.py", read(self.settings)["statusLine"]["command"])
        self.install("--uninstall")
        self.assertEqual(self.hooks(), ["echo tokenometro starts"])

    def test_statusline_is_ours_when_free(self):
        self.assertEqual(self.install("--statusline").returncode, 0)
        self.assertIn("statusline.py", read(self.settings)["statusLine"]["command"])
        self.install("--uninstall")
        self.assertNotIn("statusLine", read(self.settings))

    def test_invalid_settings_is_left_alone(self):
        with open(self.settings, "w", encoding="utf-8") as f:
            f.write("{oops")
        r = self.install()
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(read_text(self.settings), "{oops")

    def test_only_the_three_newest_settings_backups_are_kept(self):
        folder = os.path.dirname(self.settings)
        with open(self.settings, "w", encoding="utf-8") as f:
            json.dump({}, f)
        for stamp in ("20200101000000", "20210101000000", "20220101000000"):
            with open(self.settings + ".bak-tokenometro-" + stamp, "w", encoding="utf-8") as f:
                f.write("{}")
        self.assertEqual(self.install().returncode, 0)
        baks = sorted(f.split(".bak-tokenometro-")[1] for f in os.listdir(folder) if ".bak-tokenometro-" in f)
        self.assertEqual(len(baks), 3)
        self.assertNotIn("20200101000000", baks)
        self.assertEqual(baks[-1][:4], str(datetime.now().year))  # the newest is the one just made

    def test_plugin_sync_keeps_prices_current_and_reports_code_changes(self):
        import start
        dest = os.path.join(self.tmp, "data")
        self.assertTrue(start.sync(ROOT, dest))
        for f in ("tracker.py", "statusline.py", "prices.json", "prices.local.json"):
            self.assertTrue(os.path.exists(os.path.join(dest, f)), f)
        self.assertFalse(os.path.exists(os.path.join(dest, "clients.json")))  # only the user creates it
        self.assertEqual([k for k in read(os.path.join(dest, "prices.local.json")) if not k.startswith("_")], [])
        with open(os.path.join(dest, "prices.json"), "w", encoding="utf-8") as f:
            f.write("{}")
        self.assertTrue(start.sync(ROOT, dest))  # new prices: the server reads the currency only when it starts
        self.assertEqual(read(os.path.join(dest, "prices.json")), read(os.path.join(ROOT, "prices.json")))
        self.assertFalse(start.sync(ROOT, dest))

    def shipped_prices(self, src, **models):
        os.makedirs(src, exist_ok=True)
        import start
        p = json.loads(json.dumps(start.SHIPPED_UNTIL_0_7))  # what an untouched install from before 0.8.0 has
        p["_note"], p["_currency"]["_note"] = "shipped", "x"
        p.update(models)
        with open(os.path.join(src, "prices.json"), "w", encoding="utf-8") as f:
            json.dump(p, f)
        return p

    def test_an_edited_prices_file_moves_its_changes_to_the_local_file_once(self):
        import start
        src, dest = os.path.join(self.tmp, "src"), os.path.join(self.tmp, "data")
        old = self.shipped_prices(dest)
        old["_note"] = "older note"
        old["claude-opus-5-5"]["input"] = 4.5  # edited by the user
        old["claude-mine-1"] = {"input": 1, "output": 2, "cache_read": 0.1, "cache_write_5m": 1.25, "cache_write_1h": 2}
        old["_currency"]["eur_per_usd"] = 0.95
        with open(os.path.join(dest, "prices.json"), "w", encoding="utf-8") as f:
            json.dump(old, f)
        new = self.shipped_prices(src, **{"gpt-5.3-codex": {"input": 1.75, "output": 14, "cache_read": 0.175,
                                                               "cache_write_5m": 1.75, "cache_write_1h": 1.75}})
        start.update_prices(src, dest)
        self.assertEqual(read(os.path.join(dest, "prices.json")), new)  # the new models reach the install
        local = {k: v for k, v in read(os.path.join(dest, "prices.local.json")).items() if k != "_note"}
        self.assertEqual(local, {"claude-opus-5-5": {"input": 4.5}, "claude-mine-1": old["claude-mine-1"],
                                 "_currency": {"eur_per_usd": 0.95}})
        # later updates replace prices.json, and a price the repo changes is not taken for the user's
        newer = self.shipped_prices(src, **{"claude-opus-5-5": {"input": 3, "output": 15, "cache_read": 0.3,
                                                                  "cache_write_5m": 3.75, "cache_write_1h": 6}})
        start.update_prices(src, dest)
        self.assertEqual(read(os.path.join(dest, "prices.json")), newer)
        self.assertEqual({k: v for k, v in read(os.path.join(dest, "prices.local.json")).items() if k != "_note"}, local)

    def test_an_untouched_prices_file_pins_nothing_even_when_the_repo_changed_a_price(self):
        import start
        src, dest = os.path.join(self.tmp, "src"), os.path.join(self.tmp, "data")
        self.shipped_prices(dest)
        new = self.shipped_prices(src, **{"claude-opus-5": {"input": 4.5, "output": 22, "cache_read": 0.45,
                                                              "cache_write_5m": 5.6, "cache_write_1h": 9}})
        new["_currency"]["eur_per_usd"] = 0.93
        with open(os.path.join(src, "prices.json"), "w", encoding="utf-8") as f:
            json.dump(new, f)
        start.update_prices(src, dest)
        self.assertEqual([k for k in read(os.path.join(dest, "prices.local.json")) if k != "_note"], [])
        self.assertEqual(read(os.path.join(dest, "prices.json")), new)

    def test_an_old_spanish_currency_block_is_kept_under_its_new_name(self):
        import start
        src, dest = os.path.join(self.tmp, "src"), os.path.join(self.tmp, "data")
        old = self.shipped_prices(dest)
        del old["_currency"]
        old["_moneda"] = {"por_defecto": "EUR", "eur_por_usd": 0.93, "fecha": "2026-01-01"}
        with open(os.path.join(dest, "prices.json"), "w", encoding="utf-8") as f:
            json.dump(old, f)
        self.shipped_prices(src)
        start.update_prices(src, dest)
        self.assertEqual(read(os.path.join(dest, "prices.local.json"))["_currency"],
                         {"default": "EUR", "eur_per_usd": 0.93, "date": "2026-01-01"})

    def test_a_null_spanish_currency_block_does_not_break_the_update(self):
        import start
        src, dest = os.path.join(self.tmp, "src"), os.path.join(self.tmp, "data")
        old = self.shipped_prices(dest)
        del old["_currency"]
        old["_moneda"] = None
        with open(os.path.join(dest, "prices.json"), "w", encoding="utf-8") as f:
            json.dump(old, f)
        new = self.shipped_prices(src)
        start.update_prices(src, dest)
        self.assertEqual(read(os.path.join(dest, "prices.json")), new)
        self.assertEqual([k for k in read(os.path.join(dest, "prices.local.json")) if k != "_note"], [])

    def test_a_broken_prices_file_is_replaced_and_not_migrated(self):
        import start
        src, dest = os.path.join(self.tmp, "src"), os.path.join(self.tmp, "data")
        os.makedirs(dest)
        with open(os.path.join(dest, "prices.json"), "w", encoding="utf-8") as f:
            f.write("{oops")
        new = self.shipped_prices(src)
        start.update_prices(src, dest)
        self.assertEqual(read(os.path.join(dest, "prices.json")), new)
        self.assertEqual([k for k in read(os.path.join(dest, "prices.local.json")) if k != "_note"], [])

    def test_install_updates_prices_and_keeps_the_local_ones(self):
        dest = os.path.join(self.env["LOCALAPPDATA"], "tokenometro") if os.name == "nt" \
            else os.path.join(self.home, ".local", "share", "tokenometro")
        os.makedirs(dest)
        with open(os.path.join(dest, "prices.json"), "w", encoding="utf-8") as f:
            json.dump({"claude-opus-5-5": {"input": 4.5}}, f)
        self.assertEqual(self.install().returncode, 0)
        self.assertEqual(read(os.path.join(dest, "prices.json")), read(os.path.join(ROOT, "prices.json")))
        self.assertEqual(read(os.path.join(dest, "prices.local.json"))["claude-opus-5-5"], {"input": 4.5})


if __name__ == "__main__":
    unittest.main()
