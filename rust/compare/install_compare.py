"""Phase 6 comparison: installer, uninstall and the start lifecycle."""
import json
import os
import re
import shutil
import sqlite3
import subprocess
import time

import compare as C


def data_dir(home):
    if os.name == "nt":
        return os.path.join(home, "AppData", "Local", "tokenometro")
    return os.path.join(home, ".local", "share", "tokenometro")


def exe_name(rust):
    return os.path.basename(rust)


SETTINGS_TEMPLATE = {
    "theme": "dark",
    "hooks": {
        "SessionStart": [
            {"matcher": "startup", "hooks": [
                {"type": "command", "command": 'python3 "$HOME/.local/share/tokenometro/start.py"'},
                {"type": "command", "command": 'python3 "$HOME/.local/share/tokenometro/start.sh"', "timeout": 5},
                {"type": "command", "command": "echo other"},
            ]},
            {"matcher": "x", "hooks": []},
        ],
    },
    "unknown": {"keep": [1, 2.5, "ñ"]},
}


def write_settings(home, obj):
    p = os.path.join(home, ".claude", "settings.json")
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "w", encoding="utf-8", newline="") as f:
        if isinstance(obj, bytes):
            f.write(obj.decode("utf-8"))
        else:
            json.dump(obj, f, ensure_ascii=False, indent=2)
            f.write("\n")
    return p


def read_settings(home):
    with open(os.path.join(home, ".claude", "settings.json"), encoding="utf-8") as f:
        return json.load(f)


def make_sources(rust, case, name):
    base = os.path.join(case, name)
    py_src = os.path.join(base, "src_py")
    rs_src = os.path.join(base, "src_rs")
    os.makedirs(py_src, exist_ok=True)
    os.makedirs(rs_src, exist_ok=True)
    for f in ("install.py", "start.py", "statusline.py", "tracker.py", "prices.json",
              "clients.example.json", "README.md", "README.es.md", "LICENSE"):
        s = os.path.join(C.ROOT, f)
        if os.path.isfile(s):
            shutil.copy2(s, os.path.join(py_src, f))
    shutil.copy2(rust, os.path.join(rs_src, exe_name(rust)))
    for f in ("prices.json", "clients.example.json", "README.md", "README.es.md", "LICENSE"):
        s = os.path.join(C.ROOT, f)
        if os.path.isfile(s):
            shutil.copy2(s, os.path.join(rs_src, f))
    return py_src, rs_src


def env_install(home, port="7999"):
    e = C.base_env(home, "UTC", {
        "TOKENOMETRO_PORT": str(port),
        "TOKENOMETRO_NO_START": "1",
    })
    C.guard_temp_env(e)
    return e


def norm_settings(obj, ours_hook="<HOOK>", ours_status="<STATUS>"):
    obj = json.loads(json.dumps(obj))
    hooks = obj.get("hooks")
    if isinstance(hooks, dict):
        ss = hooks.get("SessionStart")
        if isinstance(ss, list):
            for e in ss:
                if isinstance(e, dict) and isinstance(e.get("hooks"), list):
                    for h in e["hooks"]:
                        if isinstance(h, dict) and isinstance(h.get("command"), str) and "tokenometro" in h["command"]:
                            cmd = h["command"]
                            suffix = ""
                            m = re.search(r"\s(--port\s+\d+)\s*$", cmd)
                            if m:
                                suffix = " " + m.group(1)
                            h["command"] = ours_hook + suffix
    sl = obj.get("statusLine")
    if isinstance(sl, dict) and isinstance(sl.get("command"), str):
        if "tokenometro" in sl["command"] and "|" not in sl["command"]:
            sl["command"] = ours_status
    return obj


def phase6(rust, results, root):
    case = os.path.join(root, "cases", "install")
    os.makedirs(case, exist_ok=True)
    rust = os.path.abspath(rust)

    def check(name, fn):
        try:
            r = fn()
        except Exception as e:
            import traceback
            r = {"ok": False, "diff": f"harness exception: {e}: {traceback.format_exc()[-500:]}"}
        results["install/" + name] = r
        if os.environ.get("COMPARE_DEBUG"):
            import sys as _sys
            print(f"install/{name}: {r}", file=_sys.stderr, flush=True)

    def setup(name, initial):
        base = os.path.join(case, name)
        if os.path.isdir(base):
            shutil.rmtree(base)
        os.makedirs(base)
        home_py, home_rs = os.path.join(base, "home_py"), os.path.join(base, "home_rs")
        for h in (home_py, home_rs):
            os.makedirs(os.path.join(h, ".claude", "projects"), exist_ok=True)
            write_settings(h, initial)
        py_src, rs_src = make_sources(rust, base, "src")
        return home_py, home_rs, py_src, rs_src

    def run_install(py_src, home_py, py_args, rs_src, home_rs, rs_args):
        e_py = env_install(home_py)
        e_rs = env_install(home_rs)
        p1 = subprocess.run([C.PYTHON, os.path.join(py_src, "install.py")] + py_args, cwd=py_src, env=e_py,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120)
        p2 = subprocess.run([os.path.join(rs_src, exe_name(rust)), "install"] + rs_args, cwd=rs_src, env=e_rs,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120)
        return p1, p2

    def cmp_settings(home_py, home_rs):
        a = norm_settings(read_settings(home_py))
        b = norm_settings(read_settings(home_rs))
        return C.json_compare(a, b, "settings")

    def t_install():
        home_py, home_rs, py_src, rs_src = setup("install", SETTINGS_TEMPLATE)
        p1, p2 = run_install(py_src, home_py, [], rs_src, home_rs, [])
        if p1.returncode != 0 or p2.returncode != 0:
            return {"ok": False, "diff": f"rc py={p1.returncode} rs={p2.returncode}: {p1.stderr[-200:]} {p2.stderr[-200:]}"}
        d = cmp_settings(home_py, home_rs)
        if d:
            return {"ok": False, "diff": d}
        rs = read_settings(home_rs)
        ss = rs["hooks"]["SessionStart"]
        cmds = [h["command"] for e in ss if isinstance(e, dict) for h in e.get("hooks", []) if isinstance(h, dict)]
        if sum(1 for x in cmds if "tokenometro" in x) != 1:
            return {"ok": False, "diff": f"expected one tokenometro hook, got {cmds}"}
        if any("start.py" in x or "start.sh" in x for x in cmds):
            return {"ok": False, "diff": f"old python hooks left: {cmds}"}
        if not any(x.endswith("--port 7999") for x in cmds if "tokenometro" in x):
            return {"ok": False, "diff": f"custom port missing in hook: {cmds}"}
        if "echo other" not in cmds:
            return {"ok": False, "diff": f"foreign hook lost: {cmds}"}
        # data folders
        dp, dr = data_dir(home_py), data_dir(home_rs)
        for f in ("prices.json", "prices.local.json", "clients.example.json", exe_name(rust)):
            if not os.path.exists(os.path.join(dr, f)):
                return {"ok": False, "diff": f"rust data folder missing {f}"}
        for f in ("prices.json", "prices.local.json", "clients.example.json"):
            a = open(os.path.join(dp, f), "rb").read()
            b = open(os.path.join(dr, f), "rb").read()
            dd = C.bytes_diff(a, b)
            if dd:
                return {"ok": False, "diff": f"{f} differs: {dd}"}
        ip = json.load(open(os.path.join(dr, "install.json"), encoding="utf-8"))
        if ip != {"via": "git"}:
            return {"ok": False, "diff": f"install.json {ip}"}
        # backup of the previous settings
        for home in (home_py, home_rs):
            d = os.path.join(home, ".claude")
            baks = sorted(x for x in os.listdir(d) if x.startswith("settings.json.bak-tokenometro-"))
            if len(baks) != 1:
                return {"ok": False, "diff": f"expected one backup in {os.path.basename(home)}, got {baks}"}
        return {"ok": True}
    check("install", t_install)

    def t_statusline():
        tpl = {"hooks": {"SessionStart": [{"matcher": "startup", "hooks": [{"type": "command", "command": "echo keep"}]}]}}
        home_py, home_rs, py_src, rs_src = setup("statusline", tpl)
        p1, p2 = run_install(py_src, home_py, ["--statusline"], rs_src, home_rs, ["--statusline"])
        if p1.returncode or p2.returncode:
            return {"ok": False, "diff": f"rc py={p1.returncode} rs={p2.returncode}: {p1.stderr[-150:]} {p2.stderr[-150:]}"}
        d = cmp_settings(home_py, home_rs)
        if d:
            return {"ok": False, "diff": d}
        rs = read_settings(home_rs)
        sl = rs.get("statusLine")
        if not (isinstance(sl, dict) and "statusline" in sl.get("command", "") and "tokenometro" in sl.get("command", "")):
            return {"ok": False, "diff": f"statusLine not set: {sl}"}
        # uninstall removes both hook and statusLine
        p1 = subprocess.run([C.PYTHON, os.path.join(py_src, "install.py"), "--uninstall"], cwd=py_src,
                            env=env_install(home_py), stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120)
        p2 = subprocess.run([os.path.join(rs_src, exe_name(rust)), "uninstall"], cwd=rs_src,
                            env=env_install(home_rs), stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120)
        if p1.returncode or p2.returncode:
            return {"ok": False, "diff": f"uninstall rc py={p1.returncode} rs={p2.returncode}: {p1.stderr[-150:]} {p2.stderr[-150:]}"}
        d = cmp_settings(home_py, home_rs)
        if d:
            return {"ok": False, "diff": "after uninstall: " + d}
        for h in (home_py, home_rs):
            txt = json.dumps(read_settings(h))
            if "tokenometro" in txt or "statusLine" in txt:
                return {"ok": False, "diff": f"tokenometro left after uninstall: {txt[:200]}"}
        return {"ok": True}
    check("statusline-uninstall", t_statusline)

    def t_taken():
        tpl = {"statusLine": {"type": "command", "command": "my-own-status --x"}}
        home_py, home_rs, py_src, rs_src = setup("taken", tpl)
        p1, p2 = run_install(py_src, home_py, ["--statusline"], rs_src, home_rs, ["--statusline"])
        if p1.returncode or p2.returncode:
            return {"ok": False, "diff": f"rc py={p1.returncode} rs={p2.returncode}: {p1.stderr[-150:]} {p2.stderr[-150:]}"}
        d = cmp_settings(home_py, home_rs)
        if d:
            return {"ok": False, "diff": d}
        for home in (home_py, home_rs):
            if read_settings(home)["statusLine"]["command"] != "my-own-status --x":
                return {"ok": False, "diff": f"user statusLine touched in {os.path.basename(home)}"}
        out1, out2 = p1.stdout.decode("utf-8", "replace"), p2.stdout.decode("utf-8", "replace")
        for out in (out1, out2):
            if "You already have a statusLine" not in out or "--tee | <your current command>" not in out:
                return {"ok": False, "diff": f"missing statusline-taken note: {out[-300:]}"}
        return {"ok": True}
    check("statusline-taken", t_taken)

    def t_invalid():
        home_py, home_rs, py_src, rs_src = setup("invalid", b"{not json")
        p1, p2 = run_install(py_src, home_py, [], rs_src, home_rs, [])
        if p1.returncode == 0 or p2.returncode == 0:
            return {"ok": False, "diff": f"invalid settings should fail: rc py={p1.returncode} rs={p2.returncode}"}
        for home in (home_py, home_rs):
            b = open(os.path.join(home, ".claude", "settings.json"), "rb").read()
            if b != b"{not json":
                return {"ok": False, "diff": "invalid settings.json was modified"}
        return {"ok": True}
    check("invalid-settings", t_invalid)

    def t_backups():
        tpl = {"a": 1}
        home_py, home_rs, py_src, rs_src = setup("backups", tpl)
        for home in (home_py, home_rs):
            d = os.path.join(home, ".claude")
            for i in range(1, 6):
                with open(os.path.join(d, "settings.json.bak-tokenometro-%013d" % i), "w") as f:
                    f.write("old%d" % i)
        p1, p2 = run_install(py_src, home_py, [], rs_src, home_rs, [])
        if p1.returncode or p2.returncode:
            return {"ok": False, "diff": f"rc py={p1.returncode} rs={p2.returncode}"}
        names = []
        for home in (home_py, home_rs):
            d = os.path.join(home, ".claude")
            olds = sorted(x for x in os.listdir(d) if x.startswith("settings.json.bak-tokenometro-000"))
            names.append(olds)
            total = len([x for x in os.listdir(d) if x.startswith("settings.json.bak-tokenometro-")])
            if total != 3:
                return {"ok": False, "diff": f"expected 3 backups, got {total} in {os.path.basename(home)}"}
        if names[0] != names[1]:
            return {"ok": False, "diff": f"kept backups differ: {names}"}
        return {"ok": True}
    check("backups", t_backups)

    def t_py_to_rust():
        base = os.path.join(case, "py2rust")
        if os.path.isdir(base):
            shutil.rmtree(base)
        os.makedirs(base)
        home = os.path.join(base, "home")
        os.makedirs(os.path.join(home, ".claude", "projects"), exist_ok=True)
        write_settings(home, {"theme": "x"})
        py_src, rs_src = make_sources(rust, base, "src")
        env = env_install(home)
        p1 = subprocess.run([C.PYTHON, os.path.join(py_src, "install.py")], cwd=py_src, env=env,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120)
        if p1.returncode:
            return {"ok": False, "diff": f"python install failed: {p1.stderr[-200:]}"}
        s1 = read_settings(home)
        if "start.py" not in json.dumps(s1, ensure_ascii=False):
            return {"ok": False, "diff": "python hook not installed"}
        p2 = subprocess.run([os.path.join(rs_src, exe_name(rust)), "install"], cwd=rs_src, env=env,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120)
        if p2.returncode:
            return {"ok": False, "diff": f"rust install failed: {p2.stderr[-200:]}"}
        s2 = read_settings(home)
        cmds = [h["command"] for e in s2["hooks"]["SessionStart"] if isinstance(e, dict) for h in e.get("hooks", [])]
        if sum(1 for x in cmds if "tokenometro" in x) != 1:
            return {"ok": False, "diff": f"expected the python hook replaced by one rust hook, got {cmds}"}
        if any("start.py" in x for x in cmds) or not any("start" in x and "tokenometro" in x for x in cmds):
            return {"ok": False, "diff": f"unexpected hooks after py->rust: {cmds}"}
        return {"ok": True}
    check("py-to-rust", t_py_to_rust)

    def t_lifecycle():
        base = os.path.join(case, "lifecycle")
        if os.path.isdir(base):
            shutil.rmtree(base)
        os.makedirs(base)
        home = os.path.join(base, "home")
        os.makedirs(os.path.join(home, ".claude", "projects"), exist_ok=True)
        write_settings(home, {})
        py_src, rs_src = make_sources(rust, base, "src")
        plugin_src = os.path.join(base, "plugin_src")
        shutil.copytree(rs_src, plugin_src)
        port = C.free_port()
        env = C.base_env(home, "UTC", {"TOKENOMETRO_PORT": str(port)})
        dest = data_dir(home)
        os.makedirs(dest, exist_ok=True)
        # log rotation: a log over 1 MB is rotated on launch
        with open(os.path.join(dest, "tracker.log"), "wb") as f:
            f.write(b"x" * 1_100_000)
        exe = os.path.join(dest, exe_name(rust))
        # plugin start: copies code and prices, creates the local prices file, starts the server
        with open(os.path.join(plugin_src, "prices.json"), "w", encoding="utf-8") as f:
            json.dump({"marker": "one", "claude-opus-5-5": {"input": 4, "output": 20, "cache_read": 0.2,
                       "cache_write_5m": 5.0, "cache_write_1h": 8}}, f)
        r = subprocess.run([os.path.join(plugin_src, exe_name(rust)), "start", "--plugin"], cwd=plugin_src, env=env,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
        if r.returncode or r.stdout or r.stderr:
            return {"ok": False, "diff": f"start --plugin rc={r.returncode} out={r.stdout[:100]} err={r.stderr[:200]}"}
        err = C.wait_health(type("P", (), {"poll": lambda self: None})(), port, os.path.join(base, "none"), timeout=8)
        if err:
            return {"ok": False, "diff": "plugin start did not listen: " + err}
        if not os.path.exists(os.path.join(dest, exe_name(rust))):
            return {"ok": False, "diff": "plugin sync did not copy the executable"}
        if json.load(open(os.path.join(dest, "prices.json"), encoding="utf-8")).get("marker") != "one":
            return {"ok": False, "diff": "plugin sync did not copy prices.json"}
        local = json.load(open(os.path.join(dest, "prices.local.json"), encoding="utf-8"))
        if "_note" not in local:
            return {"ok": False, "diff": f"prices.local.json not created with its note: {local}"}
        if json.load(open(os.path.join(dest, "install.json"), encoding="utf-8")).get("via") != "plugin":
            return {"ok": False, "diff": "install.json via != plugin"}
        if not os.path.exists(os.path.join(dest, "tracker.log.1")):
            return {"ok": False, "diff": "log not rotated"}
        ctl = json.load(open(os.path.join(dest, ".control"), encoding="utf-8"))
        pid1 = ctl["pid"]
        # a second start while listening does nothing
        r = subprocess.run([os.path.join(plugin_src, exe_name(rust)), "start", "--plugin"], cwd=plugin_src, env=env,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
        if r.returncode or r.stdout or r.stderr:
            return {"ok": False, "diff": f"second start output: {r.stdout[:100]} {r.stderr[:200]}"}
        ctl2 = json.load(open(os.path.join(dest, ".control"), encoding="utf-8"))
        if ctl2["pid"] != pid1:
            return {"ok": False, "diff": "second start replaced a listening server"}
        # keep the user's local prices untouched; a changed shipped prices.json restarts the server
        my_local = b'{"_note": "mine", "claude-x": {"input": 9}}\n'
        with open(os.path.join(dest, "prices.local.json"), "wb") as f:
            f.write(my_local)
        with open(os.path.join(plugin_src, "prices.json"), "w", encoding="utf-8") as f:
            json.dump({"marker": "two", "claude-opus-5-5": {"input": 4, "output": 20, "cache_read": 0.2,
                       "cache_write_5m": 5.0, "cache_write_1h": 8}}, f)
        r = subprocess.run([os.path.join(plugin_src, exe_name(rust)), "start", "--plugin"], cwd=plugin_src, env=env,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=60)
        if r.returncode or r.stdout or r.stderr:
            return {"ok": False, "diff": f"plugin restart rc={r.returncode} out={r.stdout[:100]} err={r.stderr[:200]}"}
        deadline = time.time() + 8
        ctl3 = None
        while time.time() < deadline:
            try:
                ctl3 = json.load(open(os.path.join(dest, ".control"), encoding="utf-8"))
                if ctl3["pid"] != pid1 and C.http_req(port, "GET", "/health", timeout=2)[0] == 200:
                    break
            except Exception:
                pass
            time.sleep(0.1)
        if not ctl3 or ctl3["pid"] == pid1:
            return {"ok": False, "diff": "plugin update did not restart the server"}
        if json.load(open(os.path.join(dest, "prices.json"), encoding="utf-8")).get("marker") != "two":
            return {"ok": False, "diff": "prices.json not updated"}
        if open(os.path.join(dest, "prices.local.json"), "rb").read() != my_local:
            return {"ok": False, "diff": "prices.local.json was modified"}
        # --restart from the installed executable
        r = subprocess.run([exe, "start", "--restart"], cwd=dest, env=env,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=60)
        if r.returncode or r.stdout or r.stderr:
            return {"ok": False, "diff": f"restart output: {r.stdout[:100]} {r.stderr[:200]}"}
        deadline = time.time() + 8
        pid4 = None
        while time.time() < deadline:
            try:
                c = json.load(open(os.path.join(dest, ".control"), encoding="utf-8"))
                if c["pid"] != ctl3["pid"] and C.http_req(port, "GET", "/health", timeout=2)[0] == 200:
                    pid4 = c["pid"]
                    break
            except Exception:
                pass
            time.sleep(0.1)
        if pid4 is None:
            return {"ok": False, "diff": "--restart did not replace the server"}
        # /api/quit with the token stops it and removes .control
        tok = json.load(open(os.path.join(dest, ".control"), encoding="utf-8"))["token"]
        st, ct, body, _ = C.http_req(port, "GET", "/api/quit", {"X-Tokenometro-Token": tok})
        if st != 200 or body != b"bye":
            return {"ok": False, "diff": f"quit failed: {st} {body}"}
        deadline = time.time() + 8
        while time.time() < deadline and os.path.exists(os.path.join(dest, ".control")):
            time.sleep(0.1)
        if os.path.exists(os.path.join(dest, ".control")):
            return {"ok": False, "diff": ".control left after quit"}
        return {"ok": True}
    check("start-lifecycle", t_lifecycle)
    # stop a server left behind by a failed lifecycle check
    ctl_path = os.path.join(data_dir(os.path.join(case, "lifecycle", "home")), ".control")
    try:
        ctl = json.load(open(ctl_path, encoding="utf-8"))
        try:
            C.http_req(int(ctl["port"]), "GET", "/api/quit", {"X-Tokenometro-Token": str(ctl["token"])}, timeout=3)
        except Exception:
            pass
        time.sleep(0.3)
        if os.path.exists(ctl_path) and os.name == "nt":
            subprocess.run(["taskkill", "/PID", str(ctl["pid"]), "/F"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except Exception:
        pass

    # Phase 6 is done in one shot; compare.main does not need to revisit it.
    results["__install_done__"] = {"ok": True}
