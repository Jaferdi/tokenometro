#!/usr/bin/env python3
"""Python vs Rust comparison harness for Tokenometro.

    python rust/compare/compare.py --rust rust/target/release/tokenometro [--fase N] [--datos demo,edge,real]

Runs the original tracker.py (never modified) and the Rust executable on identical copies of the data and
compares their observable output. Prints a short JSON summary, never a full dump.
"""
import argparse
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import traceback

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, ROOT)

TZS_DEFAULT = "UTC,Europe/Madrid,America/Los_Angeles"
PYTHON = sys.executable

DROP_ENV_PREFIX = "TOKENOMETRO_"
DROP_ENV = ("CLAUDE_CONFIG_DIR", "CODEX_HOME", "WSL_DISTRO_NAME", "WSL_INTEROP", "LOCALAPPDATA")


def base_env(home, tz, extra=None):
    env = {k: v for k, v in os.environ.items() if k not in DROP_ENV and not k.startswith(DROP_ENV_PREFIX)}
    env["HOME"] = home
    env["USERPROFILE"] = home
    env["LOCALAPPDATA"] = os.path.join(home, "AppData", "Local")
    if tz:
        env["TZ"] = tz
    env["PYTHONIOENCODING"] = "utf-8"
    env["TOKENOMETRO_UPDATE_CHECK"] = "0"
    env["TOKENOMETRO_PRICE_REFRESH"] = "0"
    if extra:
        env.update(extra)
    return env


def guard_temp_env(env):
    """Abort if an install/uninstall comparison test would write inside the real user profile."""
    tmp = os.path.realpath(tempfile.gettempdir())

    def inside(path, root):
        path, root = os.path.normcase(os.path.realpath(path)), os.path.normcase(os.path.realpath(root))
        try:
            return os.path.commonpath([path, root]) == root
        except ValueError:
            return False

    for k in ("HOME", "USERPROFILE", "LOCALAPPDATA"):
        v = env.get(k)
        if not v or not inside(v, tmp):
            raise RuntimeError("test guard: %s=%r is outside the temporary folder %r" % (k, v, tmp))
    real = [os.environ.get(k) for k in ("HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA")]
    data = os.path.join(env["LOCALAPPDATA"], "tokenometro") if os.name == "nt" else \
        os.path.join(env["HOME"], ".local", "share", "tokenometro")
    for d in (data, os.path.join(env["HOME"], ".claude", "settings.json")):
        if not inside(d, tmp):
            raise RuntimeError("test guard: destination %r is outside the temporary folder %r" % (d, tmp))
        for r in real:
            if not r:
                continue
            for real_dest in (os.path.join(r, "tokenometro"), os.path.join(r, ".claude"),
                              os.path.join(r, ".local", "share", "tokenometro")):
                if inside(d, real_dest):
                    raise RuntimeError("test guard: destination %r falls inside the real user folder %r" % (d, real_dest))


def copy_app(src_files, dest, clients=None, prices_local=None, extra=None):
    os.makedirs(dest, exist_ok=True)
    for name in src_files:
        src = os.path.join(ROOT, name)
        if os.path.isfile(src):
            shutil.copy2(src, os.path.join(dest, name))
    if clients is not None:
        with open(os.path.join(dest, "clients.json"), "w", encoding="utf-8") as f:
            json.dump(clients, f)
    if prices_local is not None:
        with open(os.path.join(dest, "prices.local.json"), "w", encoding="utf-8") as f:
            json.dump(prices_local, f, indent=1)
    if extra:
        for k, v in extra.items():
            with open(os.path.join(dest, k), "w", encoding="utf-8") as f:
                if isinstance(v, str):
                    f.write(v)
                else:
                    json.dump(v, f)


def run(cmd, cwd, env, timeout=180):
    try:
        p = subprocess.run(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout)
        return p.returncode, p.stdout, p.stderr
    except subprocess.TimeoutExpired:
        return -9, b"", b"timeout"


# ---------------------------------------------------------------- datasets

def rjson(d):
    return json.dumps(d, separators=(",", ":"), ensure_ascii=False)


def write_jsonl(path, lines, mode="w"):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    nl = "\r\n" if "crlf" in mode else "\n"
    with open(path, "w", encoding="utf-8", newline="") as f:
        if "partial" in mode:
            # all but the last line, and the last left without its newline
            for i, line in enumerate(lines):
                f.write(line + (nl if i < len(lines) - 1 else ""))
        else:
            for line in lines:
                f.write(line + nl)


def make_edge(home):
    """Hand-written transcripts exercising the awkward corners listed in section 9.1."""
    projects = os.path.join(home, "cfgs", "one", "projects")
    p2 = os.path.join(home, "cfgs", "two", "projects")
    sd = os.path.join(projects, "-home-edge-ñandú-🦀")
    os.makedirs(sd, exist_ok=True)

    def rec(d):
        return rjson(d)

    # 1) secrets of every _SECRET pattern in tool commands
    secrets = [
        "curl -H 'Authorization: Bearer sk-abcdef1234567890' http://example.com",
        "mysql --password=hunter2 -u root",
        "git -c --defaults-extra-file=/tmp/x.ini status",
        "git clone https://user:pa55@example.com/repo.git",
        "curl -u admin:secret https://example.com",
        "curl -H 'Cookie: sessionid=abc123; other=1' http://example.com",
        "export KEY=abcdef0123456789abcdef0123456789",
        "echo 'password = '",
        "git checkout feature/ABC-123-login",
        "cd /home/edge/projects && git switch -c fix/7067-cache",
        "git -C /home/edge/repos/back push origin HEAD:refs/heads/feature/XYZ-9-thing",
        "git checkout -b notabranch1234567",
        "git branch -m old weird/branch/name",
        "git worktree add -b wt/feature-99 ../wt",
        "git push origin 1234abcd",
        "git checkout v1.2.3",
        "cd \"/tmp/my repo\" && git checkout feature/PAY-1",
    ]
    lines = []
    ts0 = "2026-11-20T09:00:00.000Z"
    base = {"sessionId": "11111111-1111-4111-8111-111111111111", "cwd": "/home/edge/ñandú/🦀", "uuid": "u-1"}
    # custom title then assistant with all the tools, then their results
    lines.append(rec({"type": "custom-title", "sessionId": base["sessionId"], "customTitle": "Título con ñ y 🦀 =suma"}))
    content = []
    for i, cmd in enumerate(secrets):
        content.append({"type": "tool_use", "id": f"t{i}", "name": "Bash", "input": {"command": cmd}})
    content.append({"type": "tool_use", "id": "tread", "name": "Read",
                    "input": {"file_path": "/home/edge/ñandú/🦀/src/código.ts", "limit": 10}})
    content.append({"type": "tool_use", "id": "tpat", "name": "Grep", "input": {"pattern": "ñ", "path": "/home/edge/🦀"}})
    content.append({"type": "tool_use", "id": "tnone", "name": "", "input": {"other": "coso"}})
    content.append({"type": "tool_use", "id": "tnoinp", "name": "Weird"})
    content.append({"type": "tool_use", "id": "tlist", "name": "Weird", "input": {"text": "list"}})
    lines.append(rec({**base, "type": "assistant", "timestamp": ts0, "gitBranch": "feature/Ñ-42-cosa",
                      "message": {"id": "m1", "model": "claude-opus-5-5", "usage": {
                          "input_tokens": 120, "output_tokens": 30, "cache_read_input_tokens": 1000,
                          "cache_creation_input_tokens": 500,
                          "cache_creation": {"ephemeral_5m_input_tokens": 200, "ephemeral_1h_input_tokens": 300},
                          "output_tokens_details": {"thinking_tokens": 7},
                          "server_tool_use": {"web_search_requests": 2}},
                          "content": content}}))
    results = [{"type": "tool_result", "tool_use_id": f"t{i}", "content": "x" * (i * 10), "is_error": i % 3 == 0}
               for i in range(len(secrets))]
    results.append({"type": "tool_result", "tool_use_id": "tread", "content": [
        {"type": "text", "text": "ñ" * 100}, {"type": "image", "source": {}}, {"type": "weird"}]})
    results.append({"type": "tool_result", "tool_use_id": "tunknown", "content": 123, "is_error": "yes"})
    results.append({"type": "tool_result", "tool_use_id": "tlist",
                    "content": [{"type": "text", "text": ["a", "b"]}]})
    lines.append(rec({**base, "type": "user", "timestamp": ts0, "uuid": "u-res",
                      "message": {"role": "user", "content": results}}))

    # 2) prompts: normal, excluded prefixes, meta, sidechain, list content, null text
    prompts = [
        {"content": "  Hola ñ 🦀  con espacios\t\n raros ", "uuid": "p1", "ts": "2026-11-20T09:01:00Z"},
        {"content": "<command-name>/clear</command-name>", "uuid": "p2", "ts": "2026-11-20T09:02:00Z"},
        {"content": "<local-command-stdout>x</local-command-stdout>", "uuid": "p3", "ts": "2026-11-20T09:03:00Z"},
        {"content": "<system-reminder>hi", "uuid": "p4", "ts": "2026-11-20T09:04:00Z"},
        {"content": "<task-notification>x", "uuid": "p5", "ts": "2026-11-20T09:05:00Z"},
        {"content": "Caveat: x", "uuid": "p6", "ts": "2026-11-20T09:06:00Z"},
        {"content": "   ", "uuid": "p7", "ts": "2026-11-20T09:07:00Z"},
        {"content": [{"type": "text", "text": "hola"}, {"type": "image"}, {"type": "text", "text": "mundo"}],
         "uuid": "p8", "ts": "2026-11-20T09:08:00Z"},
        {"content": 42, "uuid": "p9", "ts": "2026-11-20T09:09:00Z"},
        {"content": "\x1c<command-hidden>x", "uuid": "p-space", "ts": "2026-11-20T09:09:30Z"},
    ]
    for p in prompts:
        lines.append(rec({**base, "type": "user", "uuid": p["uuid"], "timestamp": p["ts"],
                          "message": {"role": "user", "content": p["content"]}}))
    lines.append(rec({**base, "type": "user", "uuid": "pmeta", "timestamp": "2026-11-20T09:10:00Z", "isMeta": True,
                      "message": {"role": "user", "content": "meta prompt"}}))
    lines.append(rec({**base, "type": "user", "uuid": "pside", "timestamp": "2026-11-20T09:11:00Z", "isSidechain": True,
                      "message": {"role": "user", "content": "side prompt"}}))

    # 3) timestamp forms and malformed records
    tss = ["2026-11-20T09:12:00", "2026-11-20T09:13:00.123+02:00", "2026-11-20T09:14:00.123456Z",
           "2026-11-20 09:15:00", "2026-11-20", "garbage", "", None, 12345,
           "2026-03-29T02:30:00"]  # DST spring-forward gap in Europe/Madrid
    for i, ts in enumerate(tss):
        d = {**base, "type": "assistant", "uuid": f"ts{i}",
             "message": {"id": f"tsm{i}", "model": "claude-sonnet-5-5",
                         "usage": {"input_tokens": 10 + i, "output_tokens": 1}}}
        if ts is not None:
            d["timestamp"] = ts
        else:
            d["timestamp"] = None
        lines.append(rec(d))
    lines.append("{not json at all")
    lines.append("")
    lines.append("[1, 2, 3]")
    lines.append(rec({"type": "assistant", "timestamp": "2026-11-20T09:20:00Z"}))  # no message
    lines.append(rec({**base, "type": "system", "message": "x", "timestamp": "2026-11-20T09:25:00Z", "uuid": "sysmsg"}))

    # 4) weird content types and models
    lines.append(rec({**base, "type": "assistant", "timestamp": "2026-11-20T09:21:00Z", "uuid": "w1",
                      "message": {"id": "w1", "model": "<synthetic>",
                                  "usage": {"input_tokens": 5, "output_tokens": 5}, "content": "text"}}))
    lines.append(rec({**base, "type": "assistant", "timestamp": "2026-11-20T09:21:01Z", "uuid": "w2",
                      "message": {"id": "w2", "model": "claude-haiku-5-5", "usage": {},
                                  "content": [{"type": "tool_use", "id": "wt", "name": "Bash", "input": None}]}}))
    lines.append(rec({**base, "type": "assistant", "timestamp": "2026-11-20T09:21:02Z", "uuid": "w3",
                      "message": {"id": "w3", "model": "claude-haiku-5-5",
                                  "usage": {"input_tokens": 1, "output_tokens": 1, "cache_creation_input_tokens": 100},
                                  "content": 7}}))
    lines.append(rec({**base, "type": "user", "timestamp": "2026-11-20T09:21:03Z", "uuid": "w4", "message": "notadict"}))
    lines.append(rec({**base, "type": "user", "timestamp": "2026-11-20T09:21:04Z", "uuid": "w5",
                      "message": {"content": [{"type": "tool_result", "tool_use_id": "tread",
                                               "content": [{"type": "text", "text": "ok"}, {"type": "text", "text": 5}]}]}}))
    lines.append(rec({**base, "type": "user", "timestamp": "2026-11-20T09:21:05Z", "uuid": "w6",
                      "message": {"content": [{"type": "text", "text": None}]}}))
    lines.append(rec({**base, "type": "user", "timestamp": "2026-11-20T09:21:06Z", "uuid": "w7",
                      "message": {"content": [{"type": "text", "text": "bueno"}, {"type": "text", "text": "otro"}]}}))
    # duplicate message id in the same file: the later record wins
    lines.append(rec({**base, "type": "assistant", "timestamp": "2026-11-20T09:22:00Z", "uuid": "w8",
                      "message": {"id": "m1", "model": "claude-sonnet-5-5",
                                  "usage": {"input_tokens": 999, "output_tokens": 1}}}))
    # compact boundary, shape with mcp/deferred/non-dict entries
    lines.append(rec({**base, "type": "system", "subtype": "compact_boundary", "timestamp": "2026-11-20T09:23:00Z",
                      "uuid": "cb1"}))
    lines.append(rec({**base, "type": "api-request-shape", "timestamp": "2026-11-20T09:24:00Z",
                      "shape": {"system": [{"type": "text", "text": "ñ" * 100}, "x"],
                                "tools": [{"name": "mcp__búsqueda__a", "description": "d" * 100},
                                          {"name": "mcp__x__y__z", "description": "q"},
                                          {"name": "mcp__a__b", "defer_loading": True},
                                          {"name": "plain"}, 5, "x",
                                          # both round to 15 tokens (14.75 vs 15.25): Python keeps insertion order
                                          {"name": "mcp__t3-code__a", "description": "d" * 13},
                                          {"name": "mcp__terminal__a", "description": "d" * 14}]}}))
    write_jsonl(os.path.join(sd, "a-secrets.jsonl"), lines)

    # 5) huge record with "type":"user" inside the payload, but "type" not first
    payload = {"sessionId": base["sessionId"], "cwd": "/home/edge/ñandú/🦀", "type": "custom-title",
               "customTitle": "type\":\"user", "timestamp": "2026-11-20T09:30:00Z", "uuid": "huge"}
    payload["blob"] = "\"type\":\"user\"" * 20000
    write_jsonl(os.path.join(sd, "b-huge.jsonl"), [rec(payload)])

    # 6) partial last line (no newline)
    write_jsonl(os.path.join(sd, "c-partial.jsonl"), [
        rec({**base, "type": "assistant", "timestamp": "2026-11-20T10:00:00Z", "uuid": "part1",
             "message": {"id": "part1", "model": "claude-opus-5-5", "usage": {"input_tokens": 5, "output_tokens": 5}}}),
        rec({**base, "type": "assistant", "timestamp": "2026-11-20T10:01:00Z", "uuid": "part2",
             "message": {"id": "part2", "model": "claude-opus-5-5", "usage": {"input_tokens": 5, "output_tokens": 5}}}),
    ], mode="partial")

    # 7) CRLF file, subagent file and second project folder (duplicate ids across files)
    write_jsonl(os.path.join(sd, "d-crlf.jsonl"), [
        rec({**base, "type": "assistant", "timestamp": "2026-11-20T11:00:00Z", "uuid": "crlf1",
             "message": {"id": "crlf1", "model": "claude-opus-5-5", "usage": {"input_tokens": 6, "output_tokens": 2}}}),
    ], mode="crlf")
    sub = os.path.join(sd, base["sessionId"], "subagents")
    write_jsonl(os.path.join(sub, "agent-a1.jsonl"), [
        rec({**base, "type": "assistant", "timestamp": "2026-11-20T09:02:00Z", "uuid": "sub1", "isSidechain": True,
             "agentId": "a1", "message": {"id": "sub1", "model": "claude-opus-5-5",
                                           "usage": {"input_tokens": 50, "output_tokens": 5}}}),
        rec({**base, "type": "api-request-shape", "timestamp": "2026-11-20T09:02:01Z",
             "shape": {"system": [], "tools": [{"name": "x"}]}}),
    ])
    with open(os.path.join(sub, "agent-a1.meta.json"), "w", encoding="utf-8") as f:
        json.dump({"agentType": "Explore", "description": "Buscar ñ"}, f, ensure_ascii=False)

    # second project folder in cfg two: same message id as m1 in a later-walked folder, and resumed history
    sd2 = os.path.join(p2, "-home-edge-otro")
    write_jsonl(os.path.join(sd2, "z-resumed.jsonl"), [
        rec({"sessionId": "22222222-2222-4222-8222-222222222222", "cwd": "/home/edge/otro", "type": "assistant",
             "timestamp": "2026-11-21T08:00:00Z", "uuid": "other1",
             "message": {"id": "other1", "model": "claude-sonnet-5-5",
                         "usage": {"input_tokens": 8, "output_tokens": 3}}}),
    ])

    # decomposed accent in a branch command: Python's \w does not match combining marks
    write_jsonl(os.path.join(sd2, "nfd-branch.jsonl"), [
        rec({"sessionId": "44444444-4444-4444-8444-444444444444", "cwd": "/home/edge/otro", "type": "assistant",
             "timestamp": "2026-11-21T09:00:00Z", "uuid": "nfd1",
             "message": {"id": "nfd1", "model": "claude-sonnet-5-5",
                         "usage": {"input_tokens": 4, "output_tokens": 2},
                         "content": [{"type": "tool_use", "id": "nfd-tool", "name": "Bash",
                                      "input": {"command": "git switch -c feature/na\u0303ndu\u0301-x"}}]}}),
    ])

    # 8) a file rewritten shorter than its recorded offset is covered by the cross-compat step
    return {"one": os.path.join(home, "cfgs", "one"), "two": os.path.join(home, "cfgs", "two")}


def make_master(dataset, root):
    """Build the master HOME for a dataset; returns (master_home, extra_env_fn, app_cfg)."""
    home = os.path.join(root, "masters", dataset, "home")
    if os.path.isdir(home):
        return home, None, None
    os.makedirs(os.path.join(home, ".claude"), exist_ok=True)
    if dataset.startswith("demo"):
        seed = int(dataset.split("-")[1]) if "-" in dataset else 7
        import demo
        demo.generate(home, seed)
        with open(os.path.join(home, ".claude", "settings.json"), "w", encoding="utf-8") as f:
            json.dump({}, f)
        clients = {"clients": {"acme": ["/code/acme/"], "blue-harbor": ["/code/blue-harbor/"]},
                   "cut": (time.strftime("%Y-%m-%d", time.localtime(time.time() - 10 * 86400)))}
        return home, None, {"clients": clients}
    if dataset == "edge":
        make_edge(home)

        def env_for(h):
            return {"CLAUDE_CONFIG_DIR": os.path.join(h, "cfgs", "one") + "," + os.path.join(h, "cfgs", "two")}
        clients = {"clients": {"edge": ["/home/edge/", "/code/acme/"], "vacio": "", "_oculto": ["no"]},
                   "projects": {"Mi Proyecto": ["otro"], "_x": ["ignored"]},
                   "cut": "2026-11-15", "_note": "clients for edge"}
        return home, env_for, {"clients": clients}
    raise ValueError(dataset)


# ---------------------------------------------------------------- comparison helpers

def cell(v):
    if isinstance(v, bytes):
        return ("bytes", v.hex())
    if isinstance(v, float):
        return ("float", repr(v))
    return (type(v).__name__, v)


def dump_db(path):
    con = sqlite3.connect(path)
    try:
        tables = [r[0] for r in con.execute(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")]
        out = {}
        for t in tables:
            info = list(con.execute(f"PRAGMA table_info({t})"))
            cols = [r[1] for r in info]
            pk = [r[1] for r in sorted(info, key=lambda r: r[5]) if r[5] > 0]
            order = ", ".join(f'"{c}"' for c in (pk if pk else cols))
            rows = con.execute(f'SELECT * FROM "{t}" ORDER BY {order}').fetchall()
            out[t] = {"cols": cols, "rows": [[cell(v) for v in row] for row in rows]}
        return out
    finally:
        con.close()


def first_diff(a, b, path=""):
    if type(a) is not type(b):
        return f"{path}: {type(a).__name__} != {type(b).__name__}"
    if isinstance(a, dict):
        if list(a.keys()) != list(b.keys()):
            return f"{path}: keys {list(a.keys())[:6]} != {list(b.keys())[:6]}"
        for k in a:
            d = first_diff(a[k], b[k], f"{path}.{k}" if path else str(k))
            if d:
                return d
        return None
    if isinstance(a, (list, tuple)):
        if len(a) != len(b):
            return f"{path}: len {len(a)} != {len(b)}"
        for i, (x, y) in enumerate(zip(a, b)):
            d = first_diff(x, y, f"{path}[{i}]")
            if d:
                return d
        return None
    if a != b:
        sa, sb = repr(a), repr(b)
        return f"{path}: {sa[:120]} != {sb[:120]}"
    return None


def cmp_db(py_db, rs_db):
    try:
        a, b = dump_db(py_db), dump_db(rs_db)
    except Exception as e:
        return {"ok": False, "diff": f"db unreadable: {e}"}
    d = first_diff(a, b, "db")
    return {"ok": True} if d is None else {"ok": False, "diff": d}


def check(name, fn, results):
    try:
        r = fn()
    except Exception as e:
        r = {"ok": False, "diff": f"harness exception: {e}", "trace": traceback.format_exc()[-800:]}
    results[name] = r
    return r


# ---------------------------------------------------------------- phase 1

def cmd_ingest_py(py_app, env):
    return run([PYTHON, os.path.join(py_app, "tracker.py"), "ingest"], py_app, env)


def cmd_ingest_rs(rust, app, env):
    e = dict(env)
    e["TOKENOMETRO_HOME"] = app
    return run([rust, "ingest"], app, e, timeout=180)


def phase1_case(rust, dataset, tz, results, root, env_for=None, app_cfg=None, master_home=None):
    tag = f"fase1/{dataset}/{tz}"
    case = os.path.join(root, "cases", "fase1", dataset, tz.replace("/", "_"))
    os.makedirs(case, exist_ok=True)
    home = os.path.join(case, "home")
    if not os.path.isdir(home):
        shutil.copytree(master_home, home)
    py_app = os.path.join(case, "py_app")
    rs_app = os.path.join(case, "rs_app")
    app_cfg = app_cfg or {}
    if not os.path.isdir(py_app):
        copy_app(("tracker.py", "prices.json"), py_app, clients=app_cfg.get("clients"))
        copy_app(("prices.json",), rs_app, clients=app_cfg.get("clients"))
    env_py = base_env(home, tz, env_for(home) if env_for else None)
    env_rs = base_env(home, tz, env_for(home) if env_for else None)

    def check_run():
        c1, o1, e1 = cmd_ingest_py(py_app, env_py)
        c2, o2, e2 = cmd_ingest_rs(rust, rs_app, env_rs)
        if c1 != 0:
            return {"ok": False, "diff": f"python ingest rc={c1}: {e1.decode('utf-8', 'replace')[-300:]}"}
        if c2 != 0:
            return {"ok": False, "diff": f"rust ingest rc={c2}: {e2.decode('utf-8', 'replace')[-300:]}"}
        m1 = _re.match(rb"^(\d+) (?:new records|registros nuevos)", o1)
        m2 = _re.match(rb"^(\d+) (?:new records|registros nuevos)", o2)
        if not m1 or not m2 or m1.group(1) != m2.group(1):
            results[tag + "/ingest-count"] = {"ok": False, "diff": f"ingest count {m1 and m1.group(1)} != {m2 and m2.group(1)}"}
        else:
            results[tag + "/ingest-count"] = {"ok": True}
        return cmp_db(os.path.join(py_app, "usage.db"), os.path.join(rs_app, "usage.db"))
    check(tag + "/db", check_run, results)

    # idempotent second ingest (incremental with no changes)
    def check_again():
        c1, _, e1 = cmd_ingest_py(py_app, env_py)
        c2, _, e2 = cmd_ingest_rs(rust, rs_app, env_rs)
        if c1 or c2:
            return {"ok": False, "diff": f"rc py={c1} rs={c2} {e1[-150:]} {e2[-150:]}"}
        return cmp_db(os.path.join(py_app, "usage.db"), os.path.join(rs_app, "usage.db"))
    check(tag + "/db-again", check_again, results)


def restore_home(h, master_home):
    if os.path.isdir(h):
        shutil.rmtree(h)
    shutil.copytree(master_home, h)


def phase1_cross(rust, dataset, tz, results, root, env_for=None, app_cfg=None, master_home=None):
    """Python ingests half (files cut mid-line), Rust continues; and the other way round."""
    tag = f"fase1/cross/{dataset}/{tz}"
    case = os.path.join(root, "cases", "cross", dataset, tz.replace("/", "_"))
    if os.path.isdir(case):
        return
    os.makedirs(case, exist_ok=True)
    home = os.path.join(case, "home")
    shutil.copytree(master_home, home)
    # reference: full Python ingest
    ref_app = os.path.join(case, "ref_app")
    copy_app(("tracker.py", "prices.json"), ref_app, clients=(app_cfg or {}).get("clients"))
    env = base_env(home, tz, env_for(home) if env_for else None)
    c, _, e = cmd_ingest_py(ref_app, env)
    if c != 0:
        results[tag] = {"ok": False, "diff": f"reference python ingest failed: {e[-200:]}"}
        return
    ref_db = os.path.join(case, "ref_usage.db")
    shutil.copy2(os.path.join(ref_app, "usage.db"), ref_db)

    def cut_home():
        restore_home(home, master_home)
        for root_dir in home_projects(home, env_for(home) if env_for else None):
            for dirpath, _dirs, files in os.walk(root_dir):
                for fn in files:
                    if not fn.endswith(".jsonl"):
                        continue
                    p = os.path.join(dirpath, fn)
                    data = open(p, "rb").read()
                    if len(data) > 40:
                        cut = len(data) // 2
                        while cut < len(data) and data[cut - 1:cut] == b"\n":
                            cut += 1
                        with open(p, "wb") as f:
                            f.write(data[:cut])
                    else:
                        with open(p, "wb") as f:
                            f.write(data[: max(0, len(data) // 2)])

    for direction in ("py-rs", "rs-py"):
        cut_home()
        app = os.path.join(case, "app_" + direction)
        if os.path.isdir(app):
            shutil.rmtree(app)
        copy_app(("tracker.py", "prices.json"), app, clients=(app_cfg or {}).get("clients"))
        env = base_env(home, tz, env_for(home) if env_for else None)
        if direction == "py-rs":
            c, _, e = cmd_ingest_py(app, env)
            if c:
                results[tag + "/" + direction] = {"ok": False, "diff": f"first python: {e[-200:]}"}
                continue
            restore_home(home, master_home)
            c, _, e = cmd_ingest_rs(rust, app, env)
            if c:
                results[tag + "/" + direction] = {"ok": False, "diff": f"second rust: {e[-200:]}"}
                continue
        else:
            c, _, e = cmd_ingest_rs(rust, app, env)
            if c:
                results[tag + "/" + direction] = {"ok": False, "diff": f"first rust: {e[-200:]}"}
                continue
            restore_home(home, master_home)
            c, _, e = cmd_ingest_py(app, env)
            if c:
                results[tag + "/" + direction] = {"ok": False, "diff": f"second python: {e[-200:]}"}
                continue
        results[tag + "/" + direction] = cmp_db(ref_db, os.path.join(app, "usage.db"))

def home_projects(home, env_extra):
    if env_extra and env_extra.get("CLAUDE_CONFIG_DIR"):
        return [os.path.join(d, "projects") for d in env_extra["CLAUDE_CONFIG_DIR"].split(",")]
    return [os.path.join(home, ".claude", "projects")]


OLD_SCHEMA = """
CREATE TABLE files(path TEXT PRIMARY KEY, offset INTEGER, size INTEGER);
CREATE TABLE msgs(id TEXT PRIMARY KEY, ts TEXT, day TEXT, hour INTEGER,
  session TEXT, project TEXT, client TEXT, model TEXT, sidechain INTEGER, agent TEXT,
  inp INTEGER, cw5 INTEGER, cw1h INTEGER, cr INTEGER, out INTEGER, think INTEGER, web INTEGER);
CREATE TABLE tools(id TEXT PRIMARY KEY, msg_id TEXT, day TEXT, session TEXT,
  client TEXT, name TEXT, sidechain INTEGER, result_chars INTEGER DEFAULT 0, is_error INTEGER DEFAULT 0);
CREATE TABLE prompts(uuid TEXT PRIMARY KEY, day TEXT, session TEXT, client TEXT, chars INTEGER);
CREATE TABLE titles(session TEXT PRIMARY KEY, title TEXT);
CREATE TABLE compacts(uuid TEXT PRIMARY KEY, day TEXT, session TEXT);
"""


def phase1_migration(rust, dataset, tz, results, root, env_for=None, app_cfg=None, master_home=None):
    tag = f"fase1/migration/{dataset}/{tz}"
    case = os.path.join(root, "cases", "migration", dataset, tz.replace("/", "_"))
    if os.path.isdir(case):
        return
    os.makedirs(case, exist_ok=True)
    home = os.path.join(case, "home")
    shutil.copytree(master_home, home)
    res_pair = []
    for which in ("py", "rs"):
        restore_home(home, master_home)
        app = os.path.join(case, "app_" + which)
        copy_app(("tracker.py", "prices.json"), app, clients=(app_cfg or {}).get("clients"))
        con = sqlite3.connect(os.path.join(app, "usage.db"))
        con.executescript(OLD_SCHEMA)
        # pretend an old version had read a bit of the first file and left some rows behind
        first = None
        for root_dir in home_projects(home, env_for(home) if env_for else None):
            for dp, _ds, fs in os.walk(root_dir):
                for fn in sorted(fs):
                    if fn.endswith(".jsonl"):
                        first = os.path.join(dp, fn)
                        break
                if first:
                    break
            if first:
                break
        if first:
            con.execute("INSERT INTO files(path, offset, size) VALUES(?,?,?)", (os.path.abspath(first), 10, 100))
        con.execute("INSERT INTO msgs(id, ts, day, hour, session, model, inp, cw5, cw1h, cr, out, think, web) "
                    "VALUES('old-row','2026-01-01T00:00:00Z','2026-01-01',0,'old-session','claude-opus-5-5',1,0,0,0,0,0,0)")
        con.commit()
        con.close()
        env = base_env(home, tz, env_for(home) if env_for else None)
        if which == "py":
            c, _, e = cmd_ingest_py(app, env)
        else:
            c, _, e = cmd_ingest_rs(rust, app, env)
        res_pair.append((c, e, app))
    if res_pair[0][0] or res_pair[1][0]:
        results[tag] = {"ok": False, "diff": f"rc py={res_pair[0][0]} rs={res_pair[1][0]}: "
                                              f"{res_pair[0][1][-150:]} {res_pair[1][1][-150:]}"}
    else:
        results[tag] = cmp_db(os.path.join(res_pair[0][2], "usage.db"), os.path.join(res_pair[1][2], "usage.db"))

# ---------------------------------------------------------------- phase 2

def json_compare(a, b, path="json"):
    if isinstance(a, bool) or isinstance(b, bool):
        if a is not b:
            return f"{path}: {a!r} != {b!r}"
        return None
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        if isinstance(a, int) and isinstance(b, int):
            return None if a == b else f"{path}: {a} != {b}"
        if abs(a - b) <= 1e-9 * max(1.0, abs(a), abs(b)):
            return None
        return f"{path}: {a!r} != {b!r}"
    if type(a) is not type(b):
        return f"{path}: {type(a).__name__} != {type(b).__name__}"
    if isinstance(a, dict):
        if set(a.keys()) != set(b.keys()):
            return f"{path}: keys differ: {sorted(set(a) ^ set(b))[:6]}"
        for k in a:
            d = json_compare(a[k], b[k], f"{path}.{k}")
            if d:
                return d
        return None
    if isinstance(a, list):
        if len(a) != len(b):
            return f"{path}: len {len(a)} != {len(b)}"
        for i, (x, y) in enumerate(zip(a, b)):
            d = json_compare(x, y, f"{path}[{i}]")
            if d:
                return d
        return None
    if a == b:
        return None
    sa, sb = str(a), str(b)
    i = next((k for k in range(min(len(sa), len(sb))) if sa[k] != sb[k]), min(len(sa), len(sb)))
    return f"{path}: len {len(sa)} != {len(sb)} at {i}: {sa[max(0, i - 50):i + 150]!r} != {sb[max(0, i - 50):i + 150]!r}"


def norm_error_body(b):
    """Older Python's BaseHTTPRequestHandler error page has no <style> block; newer ones do.
    Strip it so the error page is compared by code/message/explanation, not by Python version CSS."""
    if b.startswith(b"<!DOCTYPE HTML>"):
        b = _re.sub(rb"<style[^>]*>.*?</style>\r?\n[ \t]*", b"", b, flags=_re.S)
    return b


def bytes_diff(a, b):
    if a == b:
        return None
    n = min(len(a), len(b))
    i = next((k for k in range(n) if a[k] != b[k]), n)
    ctx = 40
    return (f"bytes differ at {i} (len {len(a)} != {len(b)}): "
            f"{a[max(0, i - ctx):i + ctx]!r} != {b[max(0, i - ctx):i + ctx]!r}")


def run_pair(py_cmd, rs_cmd, py_app, rs_app, app, env_py, env_rs):
    e_py = dict(env_py)
    e_rs = dict(env_rs)
    e_rs["TOKENOMETRO_HOME"] = app
    c1, o1, e1 = run(py_cmd, py_app, e_py)
    c2, o2, e2 = run(rs_cmd, rs_app, e_rs)
    if c1 != 0:
        return None, None, f"python rc={c1}: {e1.decode('utf-8', 'replace')[-300:]}"
    if c2 != 0:
        return None, None, f"rust rc={c2}: {e2.decode('utf-8', 'replace')[-300:]}"
    return o1, o2, None


def prev_month(month):
    y, m = map(int, month.split("-"))
    y, m = (y - 1, 12) if m == 1 else (y, m - 1)
    return f"{y:04d}-{m:02d}"


def phase2_case(rust, dataset, tz, results, root, env_for=None, app_cfg=None, master_home=None):
    tag = f"fase2/{dataset}/{tz}"
    case = os.path.join(root, "cases", "fase2", dataset, tz.replace("/", "_"))
    if os.path.isdir(case):
        return
    os.makedirs(case, exist_ok=True)
    home = os.path.join(case, "home")
    shutil.copytree(master_home, home)
    py_app = os.path.join(case, "py_app")
    rs_app = os.path.join(case, "rs_app")
    copy_app(("tracker.py", "prices.json"), py_app, clients=(app_cfg or {}).get("clients"))
    copy_app(("prices.json",), rs_app, clients=(app_cfg or {}).get("clients"))
    base_extra = env_for(home) if env_for else None
    env_ing = base_env(home, tz, base_extra)
    c1, _, e1 = cmd_ingest_py(py_app, env_ing)
    c2, _, e2 = cmd_ingest_rs(rust, rs_app, env_ing)
    if c1 or c2:
        results[tag + "/setup"] = {"ok": False, "diff": f"ingest rc py={c1} rs={c2}: {e1[-150:]} {e2[-150:]}"}
        return
    clients_cfg = (app_cfg or {}).get("clients") or {}
    client_names = [k for k in (clients_cfg.get("clients") or {}) if not k.startswith("_")]
    client_name = client_names[0] if client_names else "otros"
    now = time.localtime()
    month = time.strftime("%Y-%m", now)
    months = [month, prev_month(month)]

    def py_report(args, env):
        return [PYTHON, os.path.join(py_app, "tracker.py"), "report"] + args

    def rs_report(args):
        return [rust, "report"] + args

    def check_report():
        for mo in months:
            for by in ("session", "client"):
                for client in ("all", client_name):
                    for lang in ("en", "es"):
                        for cur in ("USD", "EUR"):
                            extra = dict(base_extra or {})
                            extra.update(TOKENOMETRO_LANG=lang, TOKENOMETRO_CURRENCY=cur)
                            args = [mo, "--by", by, "--client", client, "--cur", cur]
                            if lang == "es":
                                args += ["--agent", "codex" if cur == "EUR" else "claude"]
                            e_py = base_env(home, tz, extra)
                            e_rs = base_env(home, tz, extra)
                            o1, o2, err = run_pair(py_report(args, e_py), rs_report(args), py_app, rs_app, rs_app, e_py, e_rs)
                            if err:
                                return {"ok": False, "diff": err}
                            d = bytes_diff(o1, o2)
                            if d:
                                return {"ok": False, "diff": f"report {args}: {d}"}
        # JSON variants
        for mo in months[:1]:
            for by in ("session", "client"):
                for lang in ("en", "es"):
                    for cur in ("USD", "EUR"):
                        extra = dict(base_extra or {})
                        extra.update(TOKENOMETRO_LANG=lang, TOKENOMETRO_CURRENCY=cur)
                        args = [mo, "--by", by, "--client", "all", "--cur", cur, "--json"]
                        e_py = base_env(home, tz, extra)
                        e_rs = base_env(home, tz, extra)
                        o1, o2, err = run_pair(py_report(args, e_py), rs_report(args), py_app, rs_app, rs_app, e_py, e_rs)
                        if err:
                            return {"ok": False, "diff": err}
                        try:
                            d = json_compare(json.loads(o1.decode("utf-8")), json.loads(o2.decode("utf-8")), "report")
                        except Exception as ex:
                            d = f"invalid json: {ex}"
                        if d:
                            return {"ok": False, "diff": f"report --json {args}: {d}"}
        return {"ok": True}
    results[tag + "/report"] = check_report()

    today = time.strftime("%Y-%m-%d", now)
    past = time.strftime("%Y-%m-%d", time.localtime(time.time() - 14 * 86400))

    def check_digest():
        for lang in ("en", "es"):
            for cur in ("USD", "EUR"):
                extra = dict(base_extra or {})
                extra.update(TOKENOMETRO_LANG=lang, TOKENOMETRO_CURRENCY=cur)
                e_py = base_env(home, tz, extra)
                e_rs = base_env(home, tz, extra)
                for day in (today, past, None):
                    args = [day] if day else []
                    o1, o2, err = run_pair([PYTHON, os.path.join(py_app, "tracker.py"), "digest"] + args,
                                           [rust, "digest"] + args, py_app, rs_app, rs_app, e_py, e_rs)
                    if err:
                        return {"ok": False, "diff": err}
                    d = bytes_diff(o1, o2)
                    if d:
                        return {"ok": False, "diff": f"digest {args} lang={lang} cur={cur}: {d}"}
                    jargs = args + ["--json"]
                    o1, o2, err = run_pair([PYTHON, os.path.join(py_app, "tracker.py"), "digest"] + jargs,
                                           [rust, "digest"] + jargs, py_app, rs_app, rs_app, e_py, e_rs)
                    if err:
                        return {"ok": False, "diff": err}
                    try:
                        d = json_compare(json.loads(o1.decode("utf-8")), json.loads(o2.decode("utf-8")), "digest")
                    except Exception as ex:
                        d = f"invalid json: {ex}"
                    if d:
                        return {"ok": False, "diff": f"digest --json {jargs} lang={lang} cur={cur}: {d}"}
        return {"ok": True}
    results[tag + "/digest"] = check_digest()

# ---------------------------------------------------------------- phases 3/4: the two servers

import http.client
import re as _re
import socket
import copy
import datetime


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http_req(port, method, path, headers=None, body=None, timeout=60):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        conn.putrequest(method, path, skip_host=True, skip_accept_encoding=True)
        hs = {"Host": f"127.0.0.1:{port}"}
        if headers:
            hs.update(headers)
        for k, v in hs.items():
            conn.putheader(k, v)
        if body is not None:
            if "Content-Length" not in hs:
                conn.putheader("Content-Length", str(len(body)))
        conn.endheaders(body)
        r = conn.getresponse()
        data = r.read()
        ct = r.getheader("Content-Type")
        hdrs = {k.lower(): v for k, v in r.getheaders()}
        return r.status, ct, data, hdrs
    finally:
        conn.close()


def wait_health(proc, port, log_path, timeout=20):
    end = time.time() + timeout
    while time.time() < end:
        if proc.poll() is not None:
            try:
                tail = open(log_path, "rb").read()[-400:].decode("utf-8", "replace")
            except OSError:
                tail = ""
            return f"server exited early rc={proc.returncode}: {tail}"
        try:
            st, _, body, _ = http_req(port, "GET", "/health", timeout=1)
            if st == 200 and body == b"ok":
                return None
        except OSError:
            pass
        time.sleep(0.05)
    return "server did not start listening"


def reports_dir(home, env_extra):
    if env_extra and env_extra.get("CLAUDE_CONFIG_DIR"):
        first = env_extra["CLAUDE_CONFIG_DIR"].split(",")[0]
        return os.path.join(first, "reports")
    return os.path.join(home, ".claude", "reports")


def wait_snapshot(proc, home, env_extra, started, log_path, timeout=60):
    rd = reports_dir(home, env_extra)
    end = time.time() + timeout
    while time.time() < end:
        if proc.poll() is not None:
            try:
                tail = open(log_path, "rb").read()[-400:].decode("utf-8", "replace")
            except OSError:
                tail = ""
            return f"server exited early rc={proc.returncode}: {tail}"
        if os.path.isdir(rd):
            try:
                for fn in os.listdir(rd):
                    try:
                        if os.path.getmtime(os.path.join(rd, fn)) >= started - 2:
                            time.sleep(0.2)
                            return None
                    except OSError:
                        pass
            except OSError:
                pass
        time.sleep(0.1)
    return "background snapshot did not write its reports"


def norm_data(v):
    if isinstance(v, dict):
        # "savings" is only in the Rust version: Python is about to be removed
        return {k: norm_data(x) for k, x in v.items() if k not in ("generated", "savings")}
    if isinstance(v, list):
        return [norm_data(x) for x in v]
    return v


def http_check_pair(py_port, rs_port, method, path, headers_py=None, headers_rs=None, body=None, want_body=True):
    s1, c1, b1, h1 = http_req(py_port, method, path, headers_py, body)
    s2, c2, b2, h2 = http_req(rs_port, method, path, headers_rs, body)
    if s1 != s2:
        return f"{method} {path}: status {s1} != {s2} ({b1[:120]!r} / {b2[:120]!r})"
    if c1 != c2:
        return f"{method} {path}: Content-Type {c1!r} != {c2!r}"
    if want_body:
        d = bytes_diff(norm_error_body(b1), norm_error_body(b2))
        if d:
            return f"{method} {path}: {d}"
    return None


def serve_case(rust, dataset, tz, results, root, phase, env_for=None, app_cfg=None, master_home=None):
    tag = f"serve/{dataset}/{tz}"
    case = os.path.join(root, "cases", "serve", dataset, tz.replace("/", "_"))
    if os.path.isdir(case):
        # a previous phase run in the same invocation may have built it
        if os.path.exists(os.path.join(case, "done.json")):
            return
    os.makedirs(case, exist_ok=True)
    py_home = os.path.join(case, "home_py")
    rs_home = os.path.join(case, "home_rs")
    py_app = os.path.join(case, "py_app")
    rs_app = os.path.join(case, "rs_app")
    if not os.path.isdir(py_home):
        shutil.copytree(master_home, py_home)
        shutil.copytree(master_home, rs_home)
        copy_app(("tracker.py", "prices.json"), py_app, clients=(app_cfg or {}).get("clients"))
        copy_app(("prices.json",), rs_app, clients=(app_cfg or {}).get("clients"))
    base_py_extra = env_for(py_home) if env_for else None
    base_rs_extra = env_for(rs_home) if env_for else None
    env_py_b = base_env(py_home, tz, base_py_extra)
    env_rs_b = base_env(rs_home, tz, base_rs_extra)
    c1, _, e1 = cmd_ingest_py(py_app, env_py_b)
    c2, _, e2 = cmd_ingest_rs(rust, rs_app, env_rs_b)
    if c1 or c2:
        results[tag + "/setup"] = {"ok": False, "diff": f"ingest rc py={c1} rs={c2}: {e1[-150:]} {e2[-150:]}"}
        return
    py_port, rs_port = free_port(), free_port()
    py_log = os.path.join(case, "py.log")
    rs_log = os.path.join(case, "rs.log")
    started = time.time()
    env_py = base_env(py_home, tz, dict(base_py_extra or {}, TOKENOMETRO_PORT=str(py_port)))
    env_rs = base_env(rs_home, tz, dict(base_rs_extra or {}, TOKENOMETRO_PORT=str(rs_port), TOKENOMETRO_HOME=rs_app))
    fpy = open(py_log, "wb")
    frs = open(rs_log, "wb")
    py_proc = subprocess.Popen([PYTHON, os.path.join(py_app, "tracker.py"), "serve"], cwd=py_app, env=env_py,
                               stdin=subprocess.DEVNULL, stdout=fpy, stderr=fpy)
    rs_proc = subprocess.Popen([rust, "serve"], cwd=rs_app, env=env_rs,
                               stdin=subprocess.DEVNULL, stdout=frs, stderr=frs)
    try:
        err = wait_health(py_proc, py_port, py_log) or wait_health(rs_proc, rs_port, rs_log)
        if not err:
            err = wait_snapshot(py_proc, py_home, base_py_extra, started, py_log) or wait_snapshot(rs_proc, rs_home, base_rs_extra, started, rs_log)
        if err:
            results[tag] = {"ok": False, "diff": err}
            return

        # page token from each server's own page
        _, _, page_py, _ = http_req(py_port, "GET", "/")
        _, _, page_rs, _ = http_req(rs_port, "GET", "/")
        m1 = _re.search(rb"const PTOK='([0-9a-f]{32})'", page_py)
        m2 = _re.search(rb"const PTOK='([0-9a-f]{32})'", page_rs)
        tok_py = m1.group(1).decode() if m1 else ""
        tok_rs = m2.group(1).decode() if m2 else ""

        def page_check():
            if not m1 or not m2:
                return {"ok": False, "diff": "page token not found in HTML"}
            s1, c1_, b1, _ = http_req(py_port, "GET", "/")
            s2, c2_, b2, _ = http_req(rs_port, "GET", "/")
            if s1 != s2 or c1_ != c2_:
                return {"ok": False, "diff": f"page status/type {s1}/{c1_} != {s2}/{c2_}"}
            n1 = b1.replace(tok_py.encode(), b"TOKEN")
            n2 = b2.replace(tok_rs.encode(), b"TOKEN")
            d = bytes_diff(n1, n2)
            return {"ok": True} if d is None else {"ok": False, "diff": f"page HTML: {d}"}
        results[tag + "/page"] = page_check()

        clients_cfg = (app_cfg or {}).get("clients") or {}
        client_names = [k for k in (clients_cfg.get("clients") or {}) if not k.startswith("_")]
        today_date = datetime.datetime.now().date()
        cut_default_file = clients_cfg.get("cut")
        if cut_default_file:
            c1cut = cut_default_file
        else:
            c1cut = (today_date - datetime.timedelta(days=10)).isoformat()
        cuts = [c1cut, (today_date - datetime.timedelta(days=3)).isoformat()]
        clients = ["all"] + client_names + ["otros"]

        def data_matrix():
            for days in (1, 7, 30, 365):
                for client in clients:
                    for lang, src in (("en", ""), ("es", ""), ("en", "claude"), ("es", "codex"), ("en", "bad")):
                        for cur in ("USD", "EUR"):
                            for cut in cuts:
                                qs = f"days={days}&client={client}&cut={cut}&lang={lang}&cur={cur}"
                                if src:
                                    qs += f"&src={src}"
                                path = "/api/data?" + qs.replace(" ", "%20")
                                last = None
                                for _attempt in range(3):
                                    s1, c1_, b1, _ = http_req(py_port, "GET", path)
                                    s2, c2_, b2, _ = http_req(rs_port, "GET", path)
                                    if s1 != s2:
                                        last = f"{path}: status {s1} != {s2}"
                                        continue
                                    if c1_ != c2_:
                                        last = f"{path}: Content-Type {c1_!r} != {c2_!r}"
                                        continue
                                    try:
                                        j1, j2 = json.loads(b1), json.loads(b2)
                                    except Exception as ex:
                                        last = f"{path}: invalid JSON: {ex}"
                                        break
                                    d = json_compare(norm_data(j1), norm_data(j2), "data")
                                    if d is None:
                                        last = None
                                        break
                                    last = f"{path}: {d}"
                                if last:
                                    return {"ok": False, "diff": last}
            return {"ok": True}
        results[tag + "/data"] = data_matrix()

        if dataset == "edge":
            def edge_days():
                def one(val, body_cmp):
                    path = f"/api/data?days={val}&client=all&lang=en&cur=USD"
                    last = None
                    for _ in range(3):
                        s1, c1_, b1, _ = http_req(py_port, "GET", path)
                        s2, c2_, b2, _ = http_req(rs_port, "GET", path)
                        if s1 != s2 or c1_ != c2_:
                            last = f"{path}: {s1}/{c1_!r} != {s2}/{c2_!r}"
                            continue
                        if not body_cmp:
                            n1, n2 = norm_error_body(b1), norm_error_body(b2)
                            last = None if n1 == n2 else f"{path}: bodies differ ({n1[:100]!r} != {n2[:100]!r})"
                            if last is None:
                                break
                            continue
                        try:
                            d = json_compare(norm_data(json.loads(b1)), norm_data(json.loads(b2)), "data")
                        except Exception as ex:
                            last = f"{path}: invalid JSON: {ex}"
                            break
                        if d is None:
                            last = None
                            break
                        last = f"{path}: {d}"
                    return last
                for val in ("1_0", "%D9%A1%D9%A0", "9" * 100, "%207%20", "+7", "-5", "0", ""):
                    d = one(val, True)
                    if d:
                        return {"ok": False, "diff": d}
                for val in ("1__0", "_10", "7_"):
                    d = one(val, False)
                    if d:
                        return {"ok": False, "diff": d}
                return {"ok": True}
            results[tag + "/edge-days"] = edge_days()

        def clients_check():
            d = http_check_pair(py_port, rs_port, "GET", "/api/clients")
            return {"ok": True} if not d else {"ok": False, "diff": d}
        results[tag + "/clients"] = clients_check()

        def sessions_check():
            con = sqlite3.connect(os.path.join(py_app, "usage.db"))
            try:
                sids = [r[0] for src in ("claude", "codex") for r in con.execute(
                    "SELECT DISTINCT session FROM msgs WHERE session IS NOT NULL AND src=? ORDER BY session LIMIT 20", (src,))]
            finally:
                con.close()
            for sid in sids:
                p = "/api/session?id=" + sid
                s1, c1_, b1, _ = http_req(py_port, "GET", p)
                s2, c2_, b2, _ = http_req(rs_port, "GET", p)
                if s1 != s2 or c1_ != c2_:
                    return {"ok": False, "diff": f"{p}: status/type {s1}/{c1_} != {s2}/{c2_}"}
                try:
                    d = json_compare(json.loads(b1), json.loads(b2), f"session {sid}")
                except Exception as ex:
                    d = f"invalid JSON: {ex}"
                if d:
                    return {"ok": False, "diff": f"{p}: {d}"}
            return {"ok": True}
        results[tag + "/sessions"] = sessions_check()

        if phase >= 4:
            now = time.localtime()
            month = time.strftime("%Y-%m", now)
            months = [month, prev_month(month)]

            def report_csv_check():
                for mo in months:
                    for by in ("session", "client"):
                        for lang in ("en", "es"):
                            for cur in ("USD", "EUR"):
                                path = f"/api/report.csv?month={mo}&by={by}&client=all&cur={cur}&lang={lang}"
                                if lang == "es":
                                    path += "&src=" + ("codex" if cur == "EUR" else "claude")
                                s1, c1_, b1, h1 = http_req(py_port, "GET", path)
                                s2, c2_, b2, h2 = http_req(rs_port, "GET", path)
                                if s1 != s2 or c1_ != c2_:
                                    return {"ok": False, "diff": f"{path}: status/type {s1}/{c1_} != {s2}/{c2_}"}
                                if h1.get("content-disposition") != h2.get("content-disposition"):
                                    return {"ok": False, "diff": f"{path}: disposition {h1.get('content-disposition')!r} != {h2.get('content-disposition')!r}"}
                                d = bytes_diff(b1, b2)
                                if d:
                                    return {"ok": False, "diff": f"{path}: {d}"}
                return {"ok": True}
            results[tag + "/report_csv"] = report_csv_check()

            def errors_check():
                cases_get = [
                    ("GET", "/health", {"Host": "evil.example"}, None),
                    ("GET", "/api/session?id=bad", None, None),
                    ("GET", "/api/report.csv?month=bad", None, None),
                    ("GET", "/nope", None, None),
                    ("GET", "/api/quit", {"X-Tokenometro-Token": "bad"}, None),
                ]
                for method, path, hdrs, body in cases_get:
                    h1 = dict(hdrs or {})
                    d = http_check_pair(py_port, rs_port, method, path, h1, dict(h1), body)
                    if d:
                        return {"ok": False, "diff": d}
                post_checks = [
                    ("/api/apply", None, b'{"id":"ctx"}', "badtoken"),
                    ("/api/apply", {"Origin": "http://evil.example"}, b'{"id":"ctx"}', "bad_origin"),
                    ("/api/nope", {}, b'{"id":"x"}', "good"),
                    ("/api/apply", {}, b'{"id":"nope"}', "good"),
                    ("/api/undo", {}, b'{"id":"ttl-5m"}', "good"),
                    ("/api/dismiss", {}, b'{"id":"BAD ID"}', "good"),
                    ("/api/auto-apply", {}, b'{"id":"maybe"}', "good"),
                ]
                for path, extra, body, mode in post_checks:
                    hp = dict(extra or {})
                    if mode == "badtoken":
                        hp["X-Tokenometro-Page"] = "0" * 32
                    elif mode == "good":
                        hp["X-Tokenometro-Page"] = tok_py
                    hr = dict(extra or {})
                    if mode == "badtoken":
                        hr["X-Tokenometro-Page"] = "0" * 32
                    elif mode == "good":
                        hr["X-Tokenometro-Page"] = tok_rs
                    d = http_check_pair(py_port, rs_port, "POST", path, hp, hr, body)
                    if d:
                        return {"ok": False, "diff": d}
                return {"ok": True}
            results[tag + "/errors"] = errors_check()

            def settings_check():
                # a settings.json with unusual key order, unknown comment fields and non-ASCII
                original = ('{\n  "zeta": 1.0,\n  "env": {"OTRA": "ñ", "_comment": "keep me"},\n'
                            '  "alpha": [1.0, 2],\n  "autoCompactWindow": null,\n  "texto": "áéí 🦀"\n}\n').encode("utf-8")
                def settings_path(home, extra):
                    if extra and extra.get("CLAUDE_CONFIG_DIR"):
                        return os.path.join(extra["CLAUDE_CONFIG_DIR"].split(",")[0], "settings.json")
                    return os.path.join(home, ".claude", "settings.json")
                p_py = settings_path(py_home, base_py_extra)
                p_rs = settings_path(rs_home, base_rs_extra)
                for p in (p_py, p_rs):
                    os.makedirs(os.path.dirname(p), exist_ok=True)
                    with open(p, "wb") as f:
                        f.write(original)
                def backups(p):
                    d, b = os.path.dirname(p), os.path.basename(p) + ".bak-tokenometro-"
                    try:
                        return sorted(d + "/" + x for x in os.listdir(d) if x.startswith(b))
                    except OSError:
                        return []
                for rid in ("ctx", "subagent-model", "ttl-5m", "ttl-1h"):
                    for action in ("apply", "undo"):
                        hp = {"X-Tokenometro-Page": tok_py}
                        hr = {"X-Tokenometro-Page": tok_rs}
                        body = ('{"id":"%s"}' % rid).encode()
                        s1, c1_, b1, _ = http_req(py_port, "POST", "/api/" + action, hp, body)
                        s2, c2_, b2, _ = http_req(rs_port, "POST", "/api/" + action, hr, body)
                        if s1 != s2 or c1_ != c2_ or b1 != b2:
                            return {"ok": False, "diff": f"{action} {rid}: {s1}/{c1_}/{b1!r} != {s2}/{c2_}/{b2!r}"}
                        a1 = open(p_py, "rb").read()
                        a2 = open(p_rs, "rb").read()
                        d = bytes_diff(a1, a2)
                        if d:
                            return {"ok": False, "diff": f"settings.json after {action} {rid}: {d}"}
                        bk1, bk2 = backups(p_py), backups(p_rs)
                        # Names carry a timestamp to the second, so two operations in the same second
                        # overwrite one backup: only the newest backup's content is comparable.
                        if not bk1 or not bk2:
                            return {"ok": False, "diff": f"missing backup after {action} {rid}"}
                        c1b = open(bk1[-1], "rb").read()
                        c2b = open(bk2[-1], "rb").read()
                        d = bytes_diff(c1b, c2b)
                        if d:
                            return {"ok": False, "diff": f"backup after {action} {rid}: {d}"}
                return {"ok": True}
            results[tag + "/settings"] = settings_check()

            def quit_check():
                def token(app):
                    c = json.load(open(os.path.join(app, ".control"), encoding="utf-8"))
                    return str(c.get("token"))
                t1, t2 = token(py_app), token(rs_app)
                s1, c1_, b1, _ = http_req(py_port, "GET", "/api/quit", {"X-Tokenometro-Token": t1})
                s2, c2_, b2, _ = http_req(rs_port, "GET", "/api/quit", {"X-Tokenometro-Token": t2})
                if s1 != s2 or c1_ != c2_ or b1 != b2:
                    return {"ok": False, "diff": f"quit: {s1}/{c1_}/{b1!r} != {s2}/{c2_}/{b2!r}"}
                for proc in (py_proc, rs_proc):
                    try:
                        proc.wait(timeout=8)
                    except subprocess.TimeoutExpired:
                        return {"ok": False, "diff": "server did not stop after /api/quit"}
                for app in (py_app, rs_app):
                    if os.path.exists(os.path.join(app, ".control")):
                        return {"ok": False, "diff": f".control left behind in {os.path.basename(app)}"}
                return {"ok": True}
            results[tag + "/quit"] = quit_check()
    finally:
        for p in (py_proc, rs_proc):
            if p.poll() is None:
                p.terminate()
                try:
                    p.wait(timeout=5)
                except Exception:
                    p.kill()
        fpy.close()
        frs.close()
        try:
            open(os.path.join(case, "done.json"), "w").write("1")
        except OSError:
            pass

# ---------------------------------------------------------------- phase 5: statusline

def statusline_case(rust, tz, results, root):
    tag = f"statusline/{tz}"
    case = os.path.join(root, "cases", "statusline", tz.replace("/", "_"))
    if os.path.isdir(case) and os.path.exists(os.path.join(case, "done.json")):
        return
    os.makedirs(case, exist_ok=True)
    home = os.path.join(case, "home")
    os.makedirs(os.path.join(home, ".claude"), exist_ok=True)
    py_app = os.path.join(case, "py_app")
    rs_app = os.path.join(case, "rs_app")
    copy_app(("statusline.py",), py_app)
    os.makedirs(rs_app, exist_ok=True)

    def ts(dt):
        return dt.strftime("%Y-%m-%dT%H:%M:%S.000Z")

    now = datetime.datetime.now(datetime.timezone.utc)

    def rl(**kinds):
        d = {}
        for kind, v in kinds.items():
            if v is None:
                continue
            pct, mins = v
            reset = now + datetime.timedelta(minutes=mins)
            d[kind] = {"used_percentage": pct, "resets_at": reset.timestamp()}
        return {"rate_limits": d}

    inputs = {
        "empty": {},
        "no_limits": {"rate_limits": {}},
        "5h_forecast": rl(five_hour=(50, 180)),
        "5h_no_forecast": rl(five_hour=(46, 130)),
        "7d_weekday": rl(seven_day=(50, 6 * 1440)),
        "both": rl(five_hour=(50, 180), seven_day=(50, 6 * 1440)),
        "zero": rl(five_hour=(0, 180)),
        "hundred": rl(five_hour=(100, 180)),
        "just_opened": rl(five_hour=(50, 4 * 60 + 59)),
        "bad_reset": {"rate_limits": {"five_hour": {"used_percentage": 50, "resets_at": "abc"}}},
        "none_reset": {"rate_limits": {"five_hour": {"used_percentage": 50}}},
        "huge_reset": {"rate_limits": {"five_hour": {"used_percentage": 50, "resets_at": "1e300"}}},
        "no_pct": {"rate_limits": {"five_hour": {"resets_at": ts(now + datetime.timedelta(hours=2))}}},
        "string_pct": {"rate_limits": {"five_hour": {"used_percentage": "46", "resets_at": ts(now + datetime.timedelta(hours=2, minutes=10))}}},
        "only_7d_short": rl(seven_day=(80, 120)),
    }

    def run_one(name, payload, lang, tee=False):
        raw = json.dumps(payload).encode("utf-8")
        args = ["--tee"] if tee else []
        e_py = base_env(home, tz, {"TOKENOMETRO_LANG": lang})
        e_rs = base_env(home, tz, {"TOKENOMETRO_LANG": lang, "TOKENOMETRO_HOME": rs_app})
        # each call starts from a clean plan.json
        for app in (py_app, rs_app):
            try:
                os.remove(os.path.join(app, "plan.json"))
            except OSError:
                pass
        p1 = subprocess.run([PYTHON, os.path.join(py_app, "statusline.py")] + args, cwd=py_app, env=e_py,
                            input=raw, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
        p2 = subprocess.run([rust, "statusline"] + args, cwd=rs_app, env=e_rs,
                            input=raw, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
        if p1.returncode != 0 or p2.returncode != 0:
            return f"{name} lang={lang}: rc py={p1.returncode} rs={p2.returncode}: {p1.stderr[-200:]} / {p2.stderr[-200:]}"
        d = bytes_diff(p1.stdout, p2.stdout)
        if d:
            return f"{name} lang={lang}: stdout: {d}"
        f1, f2 = os.path.join(py_app, "plan.json"), os.path.join(rs_app, "plan.json")
        x1, x2 = os.path.exists(f1), os.path.exists(f2)
        if x1 != x2:
            return f"{name} lang={lang}: plan.json exists {x1} != {x2}"
        if x1:
            try:
                j1, j2 = json.load(open(f1, encoding="utf-8")), json.load(open(f2, encoding="utf-8"))
            except Exception as ex:
                return f"{name} lang={lang}: plan.json invalid: {ex}"
            j1.pop("at", None)
            j2.pop("at", None)
            dj = json_compare(j1, j2, "plan.json")
            if dj:
                return f"{name} lang={lang}: plan.json: {dj}"
            for app in (py_app, rs_app):
                extra = [x for x in os.listdir(app) if x.startswith(".plan-") and x.endswith(".tmp")]
                if extra:
                    return f"{name} lang={lang}: leftover temp files in {os.path.basename(app)}: {extra}"
        # tee keeps the raw input and writes plan.json too
        return None

    def check():
        last = None
        for attempt in range(3):
            last = None
            for name, payload in inputs.items():
                for lang in ("en", "es"):
                    d = run_one(name, payload, lang)
                    if d:
                        last = d
                        break
                if last:
                    break
            if not last:
                d = run_one("tee", inputs["both"], "en", tee=True)
                if d:
                    last = d
            if not last:
                return {"ok": True}
            time.sleep(0.3)
        return {"ok": False, "diff": last}
    results[tag] = check()
    try:
        open(os.path.join(case, "done.json"), "w").write("1")
    except OSError:
        pass

# ---------------------------------------------------------------- main

PHASES = {1, 2, 3, 4, 5, 6, 7}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--rust", required=True)
    ap.add_argument("--fase", type=int, default=7)
    ap.add_argument("--datos", default="demo,edge,real")
    ap.add_argument("--tz", default=TZS_DEFAULT)
    ap.add_argument("--seed", default="7,11,23")
    ap.add_argument("--keep", action="store_true")
    args = ap.parse_args()
    rust = os.path.abspath(args.rust)
    if not os.path.isfile(rust) and not rust.lower().endswith(".exe") and os.path.isfile(rust + ".exe"):
        rust += ".exe"
    if not os.path.isfile(rust):
        sys.exit(f"rust executable not found: {rust}")
    tzs = [x for x in args.tz.split(",") if x]
    datasets = [x for x in args.datos.split(",") if x]
    seeds = [int(x) for x in args.seed.split(",") if x]
    root = tempfile.mkdtemp(prefix="tokenometro-compare-")
    results = {}
    try:
        expanded = []
        for d in datasets:
            if d == "demo":
                for s in seeds:
                    expanded.append(f"demo-{s}")
            elif d == "real":
                src = real_copy(root)
                if src:
                    expanded.append("real")
                else:
                    results["real"] = {"ok": True, "skipped": "no local ~/.claude/projects"}
            else:
                expanded.append(d)
        for dataset in expanded:
            master, env_for, app_cfg = make_master(dataset, root)
            if env_for is None and dataset.startswith("demo"):
                env_for = None
            for tz in tzs:
                if args.fase >= 1:
                    phase1_case(rust, dataset, tz, results, root, env_for, app_cfg, master)
                if args.fase == 1 and tz == tzs[0]:
                    phase1_cross(rust, dataset, tz, results, root, env_for, app_cfg, master)
                    phase1_migration(rust, dataset, tz, results, root, env_for, app_cfg, master)
                if args.fase >= 2:
                    phase2_case(rust, dataset, tz, results, root, env_for, app_cfg, master)
                if args.fase >= 3:
                    serve_case(rust, dataset, tz, results, root, args.fase, env_for, app_cfg, master)
        if args.fase >= 5 and not results.get("__statusline_done__"):
            for tz in tzs:
                statusline_case(rust, tz, results, root)
            results["__statusline_done__"] = {"ok": True}
        if args.fase >= 6:
            from install_compare import phase6
            phase6(rust, results, root)
            results.pop("__statusline_done__", None)
        else:
            results.pop("__statusline_done__", None)
        summary = {}
        ok = True
        for k, v in results.items():
            summary[k] = v
            if not v.get("ok"):
                ok = False
        print(json.dumps({"ok": ok, "phase": args.fase, "checks": len(results), "results": summary}, ensure_ascii=False))
        sys.exit(0 if ok else 1)
    finally:
        if not args.keep:
            shutil.rmtree(root, ignore_errors=True)


def real_copy(root):
    """Copy the local Claude Code and Codex history into the temp folder; never printed, deleted with root."""
    home = os.path.expanduser("~")
    candidates = [os.path.join(home, ".claude", "projects")]
    cfg = os.environ.get("CLAUDE_CONFIG_DIR", "")
    if cfg:
        candidates = [os.path.join(p.strip(), "projects") for p in cfg.split(",") if p.strip()]
    src = next((p for p in candidates if os.path.isdir(p)), None)
    if not src:
        return None
    master = os.path.join(root, "masters", "real", "home")
    shutil.copytree(src, os.path.join(master, ".claude", "projects"))
    codex = os.path.join(os.environ.get("CODEX_HOME") or os.path.join(home, ".codex"), "sessions")
    if os.path.isdir(codex):
        shutil.copytree(codex, os.path.join(master, ".codex", "sessions"))
    os.makedirs(os.path.join(master, ".claude"), exist_ok=True)
    with open(os.path.join(master, ".claude", "settings.json"), "w", encoding="utf-8") as f:
        json.dump({}, f)
    return master


if __name__ == "__main__":
    main()
