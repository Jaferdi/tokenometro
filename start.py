#!/usr/bin/env python3
"""SessionStart hook: starts Tokenometro in the background unless it is already listening.

  python3 start.py              -> run tracker.py from this folder
  python3 start.py --port 7880  -> on another port
  python3 start.py --restart    -> stop the running one first (only if it is ours) and start again
  python3 start.py --plugin     -> Claude Code plugin: copy the code to the data folder first, then run it from there

It never blocks or prints anything: whatever a SessionStart hook prints goes into the context and costs tokens.
Works on Linux, macOS, WSL and Windows.
"""
import filecmp
import json
import os
import shutil
import socket
import subprocess
import sys
import time
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
CODE = ("tracker.py", "statusline.py", "start.py", "start.sh", "install.py", "install.sh",
        "clients.example.json", "README.md", "README.es.md", "LICENSE")


def data_dir():
    """Where an installed Tokenometro lives: the plugin cache changes on every update, this doesn't."""
    if os.name == "nt":
        return os.path.join(os.environ.get("LOCALAPPDATA") or os.path.expanduser("~\\AppData\\Local"), "tokenometro")
    return os.path.join(os.path.expanduser("~"), ".local", "share", "tokenometro")


def port_from(args):
    if "--port" in args and args.index("--port") + 1 < len(args):
        return args[args.index("--port") + 1]
    return os.environ.get("TOKENOMETRO_PORT") or os.environ.get("CLAUDE_TOKENS_PORT") or "7878"


def listening(port):
    try:
        with socket.create_connection(("127.0.0.1", int(port)), timeout=0.5):
            return True
    except (OSError, ValueError):
        return False


def stop(d, port):
    """Stop the Tokenometro listening on port, proving it is ours with the token it left in d/.control.
    Returns "none" (nothing listening), "stopped", or "unknown" (something else, or a version without /api/quit)."""
    if not listening(port):
        return "none"
    try:
        with open(os.path.join(d, ".control"), encoding="utf-8") as f:
            c = json.load(f)
        if str(c.get("port")) != str(port):
            return "unknown"
        req = urllib.request.Request(f"http://127.0.0.1:{int(port)}/api/quit", headers={"X-Tokenometro-Token": c["token"]})
        urllib.request.urlopen(req, timeout=3).read()
    except (OSError, ValueError, KeyError, TypeError):
        return "unknown"
    for _ in range(50):
        if not listening(port):
            return "stopped"
        time.sleep(0.1)
    return "unknown"


def sync(src, dest):
    """Plugin mode: keep the code and the shipped prices in dest up to date. Returns True if tracker.py or
    prices.json changed: the server reads the currency block of the prices only when it starts."""
    os.makedirs(dest, exist_ok=True)
    changed = False
    for f in CODE:
        s, d = os.path.join(src, f), os.path.join(dest, f)
        if os.path.isfile(s) and not (os.path.isfile(d) and filecmp.cmp(s, d, shallow=False)):
            copy(s, d)
            changed = changed or f == "tracker.py"
    return update_prices(src, dest) or changed


LOCAL_NOTE = ("Your own prices: they win over prices.json, which is replaced on every update. Give only what differs, "
              "e.g. {\"claude-opus-5-5\": {\"input\": 4.5}} or {\"_currency\": {\"eur_per_usd\": 0.95}}. "
              "Restart Tokenometro after editing.")
OLD_CURRENCY = {"por_defecto": "default", "eur_por_usd": "eur_per_usd", "fecha": "date"}


# Every prices.json shipped up to 0.7.0 had these values (only its notes changed). Before 0.8.0 the file was never
# updated after the first install, so an installed value that differs from these was edited by hand. Only the
# one-off move to prices.local.json needs it: drop it in 1.0.
SHIPPED_UNTIL_0_7 = {
    "_currency": {"default": "USD", "eur_per_usd": 0.91, "date": "2026-11-19"},
    "claude-fable-5-2": {"input": 8, "output": 40, "cache_read": 0.2, "cache_write_5m": 10.0, "cache_write_1h": 16},
    "claude-fable-5-1": {"input": 10, "output": 50, "cache_read": 0.25, "cache_write_5m": 12.5, "cache_write_1h": 20},
    "claude-fable-5": {"input": 10, "output": 50, "cache_read": 1.0, "cache_write_5m": 12.5, "cache_write_1h": 20},
    "claude-mythos-5-2": {"input": 8, "output": 40, "cache_read": 0.2, "cache_write_5m": 10.0, "cache_write_1h": 16},
    "claude-mythos-5-1": {"input": 10, "output": 50, "cache_read": 0.25, "cache_write_5m": 12.5, "cache_write_1h": 20},
    "claude-opus-5-5": {"input": 4, "output": 20, "cache_read": 0.2, "cache_write_5m": 5.0, "cache_write_1h": 8},
    "claude-opus-5": {"input": 5, "output": 25, "cache_read": 0.5, "cache_write_5m": 6.25, "cache_write_1h": 10},
    "claude-opus-4-8": {"input": 5, "output": 25, "cache_read": 0.5, "cache_write_5m": 6.25, "cache_write_1h": 10},
    "claude-opus-4-7": {"input": 5, "output": 25, "cache_read": 0.5, "cache_write_5m": 6.25, "cache_write_1h": 10},
    "claude-opus-4-6": {"input": 5, "output": 25, "cache_read": 0.5, "cache_write_5m": 6.25, "cache_write_1h": 10},
    "claude-sonnet-5-5": {"input": 2, "output": 10, "cache_read": 0.1, "cache_write_5m": 2.5, "cache_write_1h": 4},
    "claude-sonnet-5": {"input": 2, "output": 10, "cache_read": 0.2, "cache_write_5m": 2.5, "cache_write_1h": 4},
    "claude-sonnet-4-6": {"input": 3, "output": 15, "cache_read": 0.3, "cache_write_5m": 3.75, "cache_write_1h": 6},
    "claude-haiku-5-5": {"input": 0.1, "output": 0.5, "cache_read": 0.01, "cache_write_5m": 0.125, "cache_write_1h": 0.2},
    "claude-haiku-4-5": {"input": 1, "output": 5, "cache_read": 0.1, "cache_write_5m": 1.25, "cache_write_1h": 2},
    "_default": {"input": 4, "output": 20, "cache_read": 0.2, "cache_write_5m": 5.0, "cache_write_1h": 8},
}


def _user_changes(old, new):
    """The hand edits in an installed prices.json from before 0.8.0: whole entries no release shipped and, in the
    others, the fields that differ from what was shipped. A value the new prices.json already has is left out, and
    notes are documentation, not prices."""
    if isinstance(old.get("_moneda"), dict) and "_currency" not in old:
        old = dict(old, _currency={OLD_CURRENCY.get(k, k): v for k, v in old["_moneda"].items()})
    out = {}
    for k, v in old.items():
        if k in ("_note", "_moneda", "_sources") or v == new.get(k):
            continue
        shipped = SHIPPED_UNTIL_0_7.get(k)
        if isinstance(v, dict) and isinstance(shipped, dict):
            now = new.get(k) if isinstance(new.get(k), dict) else {}
            diff = {f: x for f, x in v.items() if f != "_note" and x != shipped.get(f) and x != now.get(f)}
            if diff:
                out[k] = diff
        elif v != shipped:
            out[k] = v
    return out


def update_prices(src, dest):
    """prices.json belongs to the repo and is replaced on every update; the user's own prices live in
    prices.local.json, which always wins. The first time (no prices.local.json yet), the hand edits in the installed
    prices.json are moved there (_user_changes), so nothing is lost. Returns True if prices.json was replaced."""
    s, d, local = (os.path.join(src, "prices.json"), os.path.join(dest, "prices.json"),
                   os.path.join(dest, "prices.local.json"))
    if not os.path.exists(local):
        mine = {}
        try:
            with open(d, encoding="utf-8") as f:
                old = json.load(f)
            with open(s, encoding="utf-8") as f:
                mine = _user_changes(old, json.load(f)) if isinstance(old, dict) else {}
        except (OSError, ValueError):
            pass  # nothing installed yet, or unreadable: there is nothing of the user's to keep
        tmp = f"{local}.tmp{os.getpid()}"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(dict({"_note": LOCAL_NOTE}, **mine), f, indent=1, ensure_ascii=False)
            f.write("\n")
        os.replace(tmp, local)
    if os.path.isfile(s) and not (os.path.isfile(d) and filecmp.cmp(s, d, shallow=False)):
        copy(s, d)
        return True
    return False


def copy(s, d):
    """Copy aside and swap, so a server starting at that moment never reads half a tracker.py."""
    tmp = f"{d}.tmp{os.getpid()}"
    shutil.copy2(s, tmp)
    os.replace(tmp, d)


def mark(d, via):
    """Remember how this copy was installed, so the update notice shows the right command."""
    p = os.path.join(d, "install.json")
    try:
        with open(p, encoding="utf-8") as f:
            if json.load(f).get("via") == via:
                return
    except (OSError, ValueError, AttributeError):
        pass
    try:
        with open(p, "w", encoding="utf-8") as f:
            json.dump({"via": via}, f)
    except OSError:
        pass


def take_lock(d):
    """Two sessions opening at once: only the one that creates the lock starts it. A lock older than a minute
    is stale (whoever held it died); it is removed and taken again, so only one racer wins it."""
    lock = os.path.join(d, ".starting")
    for _ in range(2):
        try:
            os.mkdir(lock)
            return True
        except FileExistsError:
            try:
                if time.time() - os.path.getmtime(lock) <= 60:
                    return False
                os.rmdir(lock)
            except OSError:
                return False
        except OSError:
            return False
    return False


def release_lock(d):
    try:
        os.rmdir(os.path.join(d, ".starting"))
    except OSError:
        pass


def launch(d, port):
    log = os.path.join(d, "tracker.log")
    try:
        if os.path.getsize(log) > 1_048_576:  # keep the log small
            os.replace(log, log + ".1")
    except OSError:
        pass
    env = dict(os.environ, TOKENOMETRO_PORT=str(port))
    kw = {}
    exe = sys.executable
    if os.name == "nt":
        # no console window, and not killed when the Claude Code terminal closes
        kw["creationflags"] = 0x00000008 | 0x00000200 | 0x08000000  # DETACHED_PROCESS | NEW_PROCESS_GROUP | NO_WINDOW
        w = os.path.join(os.path.dirname(exe), "pythonw.exe")
        exe = w if os.path.exists(w) else exe
    else:
        kw["start_new_session"] = True
    with open(log, "ab") as out, open(os.devnull, "rb") as devnull:
        subprocess.Popen([exe, os.path.join(d, "tracker.py"), "serve"], cwd=d, env=env,
                         stdin=devnull, stdout=out, stderr=out, close_fds=True, **kw)


def main(args):
    port = port_from(args)
    d = data_dir() if "--plugin" in args else HERE
    os.makedirs(d, exist_ok=True)
    stopped = False
    # the lock covers the plugin copy too: two sessions opening at once must not both rewrite tracker.py
    locked = take_lock(d)
    try:
        if "--plugin" in args and locked:
            mark(d, "plugin")
        if "--plugin" in args and locked and sync(HERE, d):  # plugin updated: restart the old server
            stopped = stop(d, port) == "stopped"
        if "--restart" in args:
            stopped = stop(d, port) == "stopped" or stopped
        if listening(port) or not (locked or stopped):
            return
        launch(d, port)
        for _ in range(30):  # hold the lock until it listens, so a session opening now doesn't start a second one
            if listening(port):
                break
            time.sleep(0.1)
    finally:
        if locked:
            release_lock(d)


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except Exception as e:  # a hook must never break the session; leave a trace for whoever looks at the log
        try:
            with open(os.path.join(HERE, "start-error.log"), "a", encoding="utf-8") as f:
                f.write(f"{time.strftime('%Y-%m-%d %H:%M:%S')} {e!r}\n")
        except OSError:
            pass
