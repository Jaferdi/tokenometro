"""Shared helpers for the Tokenometro tests: a private copy of tracker.py and a fake HOME per test.

Run everything with:  python -m unittest discover -s tests
"""
import importlib.util
import json
import os
import shutil
import sys
import tempfile
import unittest
from datetime import datetime, timedelta, timezone

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
PRICE_FIELDS = ("input", "output", "cache_read", "cache_write_5m", "cache_write_1h")


def read_text(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


def read(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def load_tracker(tmp, clients=None):
    """Import a private copy of tracker.py with HOME pointing at tmp/home."""
    home, app = os.path.join(tmp, "home"), os.path.join(tmp, "app")
    os.makedirs(os.path.join(home, ".claude", "projects"), exist_ok=True)
    os.makedirs(app, exist_ok=True)
    for f in ("tracker.py", "prices.json"):
        shutil.copy(os.path.join(ROOT, f), app)
    if clients is not None:
        with open(os.path.join(app, "clients.json"), "w") as f:
            json.dump(clients, f)
    old = {k: os.environ.get(k) for k in ("HOME", "USERPROFILE", "LOCALAPPDATA")}
    os.environ["HOME"] = os.environ["USERPROFILE"] = home  # Windows reads ~ from USERPROFILE
    os.environ["LOCALAPPDATA"] = os.path.join(tmp, "AppData", "Local")
    for k in [k for k in os.environ if k.startswith("TOKENOMETRO_") or k in ("CLAUDE_CONFIG_DIR", "CODEX_HOME", "WSL_DISTRO_NAME", "WSL_INTEROP")]:
        del os.environ[k]  # a developer's own WSL must not add their Windows logs to the tests
    try:
        spec = importlib.util.spec_from_file_location(f"tracker_{abs(hash(tmp))}", os.path.join(app, "tracker.py"))
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
    finally:
        for k, v in old.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v
    return mod, home, app


def guard_env(env, tmp):
    """Abort if an install/uninstall test would write inside the real user profile."""
    def inside(path, root):
        path, root = os.path.normcase(os.path.realpath(path)), os.path.normcase(os.path.realpath(root))
        try:
            return os.path.commonpath([path, root]) == root
        except ValueError:
            return False

    tmp_real = os.path.realpath(tmp)
    for key in ("HOME", "USERPROFILE", "LOCALAPPDATA"):
        v = env.get(key)
        if not v or not inside(v, tmp_real):
            raise RuntimeError("test guard: %s=%r is outside the temporary folder %r" % (key, v, tmp))
    forbidden = []
    for r in (os.environ.get(k) for k in ("HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA")):
        if not r:
            continue
        forbidden += [os.path.join(r, ".claude"), os.path.join(r, ".local", "share", "tokenometro"),
                      os.path.join(r, "AppData", "Local", "tokenometro"), os.path.join(r, "tokenometro")]
    cc = os.environ.get("CLAUDE_CONFIG_DIR", "").split(",")[0].strip()
    if cc:
        forbidden.append(os.path.expanduser(cc))
    real_home = os.environ.get("TOKENOMETRO_HOME")
    if real_home:
        forbidden.append(real_home)
    dests = [env["HOME"], env["USERPROFILE"], env["LOCALAPPDATA"],
             os.path.join(env["HOME"], ".local", "share", "tokenometro"),
             os.path.join(env["LOCALAPPDATA"], "tokenometro"),
             os.path.join(env["HOME"], ".claude", "settings.json")]
    for d in dests:
        if not inside(d, tmp_real):
            raise RuntimeError("test guard: destination %r is outside the temporary folder %r" % (d, tmp))
        for r in forbidden:
            if inside(d, r):
                raise RuntimeError("test guard: destination %r falls inside the real user folder %r" % (d, r))


def record(sid, ts, mid, model="claude-opus-5-5", inp=1_000_000, out=0, cr=0, cwd="/work/demo", first_type=False):
    d = {"sessionId": sid, "timestamp": ts, "cwd": cwd, "type": "assistant",
         "message": {"id": mid, "model": model, "usage": {"input_tokens": inp, "output_tokens": out,
                                                         "cache_read_input_tokens": cr}}}
    if first_type:
        d = {"type": d.pop("type"), **d}
    return json.dumps(d)


class Base(unittest.TestCase):
    clients = None

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="tokenometro-test-")
        self.t, self.home, self.app = load_tracker(self.tmp, self.clients)
        self.proj = os.path.join(self.home, ".claude", "projects", "-work-demo")
        os.makedirs(self.proj)

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def write(self, name, lines, mode="w"):
        with open(os.path.join(self.proj, name), mode) as f:
            f.write("".join(x + "\n" for x in lines))

    def cost(self, model):
        con = self.t.connect()
        try:
            C = self.t.cost_expr(self.t.load_prices())
            return con.execute(f"SELECT SUM({C}) FROM msgs WHERE model=?", (model,)).fetchone()[0]
        finally:
            con.close()


def now_ts(minutes_ago=0):
    t = datetime.now(timezone.utc) - timedelta(minutes=minutes_ago)
    return t.strftime("%Y-%m-%dT%H:%M:%S.000Z")


def turn(sid, mid, cwd="/work/front", branch=None, ctx=40_000, minutes_ago=0, tools=()):
    d = json.loads(record(sid, now_ts(minutes_ago), mid, inp=ctx, cwd=cwd))
    if branch:
        d["gitBranch"] = branch
    tools = [x if isinstance(x, tuple) else (x, {}) for x in tools]
    d["message"]["content"] = [{"type": "tool_use", "id": f"{mid}_{i}", "name": n, "input": inp} for i, (n, inp) in enumerate(tools)]
    return json.dumps(d)


def shape(sid, mcp=None, deferred=0, system=8_000):
    tool = lambda n, size: {"name": n, "description": "x" * size, "input_schema": {}}
    tools = [tool("Bash", 4_000), tool("Read", 4_000)]
    tools += [tool(f"mcp__{mcp}__{n}", 10_000) for n in ("a", "b")] if mcp else []
    tools += [dict(tool(f"mcp__later__t{i}", 50), defer_loading=True) for i in range(deferred)]
    return json.dumps({"type": "api-request-shape", "sessionId": sid, "timestamp": now_ts(),
                       "shape": {"system": [{"type": "text", "text": "s" * system}], "tools": tools}})


def paused(sid, days_ago, cw=2_000_000):
    """Two turns of one session two hours apart, `days_ago` days back: one pause over 1 h with a big cache write."""
    out = []
    for i, minutes in enumerate((days_ago * 1440 + 120, days_ago * 1440)):
        d = json.loads(record(sid, now_ts(minutes), f"{sid}_{i}", inp=10))
        d["message"]["usage"]["cache_creation_input_tokens"] = cw
        out.append(json.dumps(d))
    return out


def subagent(sid, mid, agent, minutes_ago=60, inp=1_000_000):
    d = json.loads(record(sid, now_ts(minutes_ago), mid, inp=inp))
    d["isSidechain"] = True
    d["agentId"] = agent
    return json.dumps(d)


def req(sid, mid, minutes_ago, ctx, cw=0, model="claude-opus-5-5", tools=(), h1=False, miss=None):
    """One main-conversation request: `ctx` tokens of context, `cw` of them written to the cache (for 1 hour if h1),
    the rest read."""
    d = json.loads(record(sid, now_ts(minutes_ago), mid, model=model, inp=10, cr=max(ctx - cw - 10, 0)))
    d["message"]["usage"]["cache_creation_input_tokens"] = cw
    if h1:
        d["message"]["usage"]["cache_creation"] = {"ephemeral_1h_input_tokens": cw, "ephemeral_5m_input_tokens": 0}
    tools = [t if isinstance(t, tuple) else (t, {}) for t in tools]  # "Bash" or ("Read", {"file_path": "a.py"})
    d["message"]["content"] = [{"type": "tool_use", "id": f"{mid}_{i}", "name": n, "input": inp} for i, (n, inp) in enumerate(tools)]
    if miss:
        d["message"]["diagnostics"] = {"cache_miss_reason": {"type": miss}}
    return json.dumps(d)


def result(tool_id, chars, error=False):
    return json.dumps({"type": "user", "sessionId": "x", "timestamp": now_ts(), "cwd": "/work/demo",
                       "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tool_id,
                                                                "content": "x" * chars, "is_error": error}]}})
