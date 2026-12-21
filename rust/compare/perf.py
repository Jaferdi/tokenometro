#!/usr/bin/env python3
"""Performance report (section 9.4): Python tracker vs the Rust executable, 5 runs, median.

    python rust/compare/perf.py --rust rust/target/release/tokenometro [--datos demo,real]
"""
import argparse
import datetime
import json
import os
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, HERE)
import compare as C  # noqa: E402

PYTHON = sys.executable


def timed(fn):
    t = time.perf_counter()
    r = fn()
    return time.perf_counter() - t, r


def med(fn, n=5):
    vals = []
    for i in range(n):
        d, _ = timed(fn)
        vals.append(d)
    return statistics.median(vals)


def record_line(i, now):
    return json.dumps({
        "sessionId": "bench-session", "timestamp": now, "cwd": "/work/bench", "type": "assistant",
        "message": {"id": f"bench-{i}", "model": "claude-opus-5-5",
                    "usage": {"input_tokens": 1000, "output_tokens": 10, "cache_read_input_tokens": 2000,
                              "cache_creation_input_tokens": 500}},
    }, separators=(",", ":"))


def rss_kb(pid):
    if sys.platform == "win32":
        try:
            import ctypes
            from ctypes import wintypes
            class PMC(ctypes.Structure):
                _fields_ = [("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD),
                            ("PeakWorkingSetSize", ctypes.c_size_t), ("WorkingSetSize", ctypes.c_size_t),
                            ("QuotaPeakPagedPoolUsage", ctypes.c_size_t), ("QuotaPagedPoolUsage", ctypes.c_size_t),
                            ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t), ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                            ("PagefileUsage", ctypes.c_size_t), ("PeakPagefileUsage", ctypes.c_size_t)]
            k32 = ctypes.WinDLL("kernel32", use_last_error=True)
            psapi = ctypes.WinDLL("psapi", use_last_error=True)
            k32.OpenProcess.restype = wintypes.HANDLE
            h = k32.OpenProcess(0x0400 | 0x0010, False, int(pid))
            if not h:
                return None
            pmc = PMC()
            pmc.cb = ctypes.sizeof(pmc)
            ok = psapi.GetProcessMemoryInfo(wintypes.HANDLE(h), ctypes.byref(pmc), pmc.cb)
            k32.CloseHandle(wintypes.HANDLE(h))
            return pmc.WorkingSetSize / 1024.0 if ok else None
        except Exception:
            return None
    if sys.platform == "darwin":
        try:
            return float(subprocess.check_output(["ps", "-o", "rss=", "-p", str(pid)]).strip()) 
        except Exception:
            return None
    try:
        for line in open(f"/proc/{pid}/status"):
            if line.startswith("VmRSS:"):
                return float(line.split()[1])
    except OSError:
        pass
    return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--rust", required=True)
    ap.add_argument("--datos", default="demo")
    ap.add_argument("--runs", type=int, default=5)
    args = ap.parse_args()
    rust = os.path.abspath(args.rust)
    if not os.path.isfile(rust) and not rust.lower().endswith(".exe") and os.path.isfile(rust + ".exe"):
        rust += ".exe"
    datasets = [x for x in args.datos.split(",") if x]
    out = {}
    for dataset in datasets:
        root = tempfile.mkdtemp(prefix="tokenometro-perf-")
        try:
            home = os.path.join(root, "home")
            os.makedirs(os.path.join(home, ".claude"), exist_ok=True)
            if dataset == "demo":
                sys.path.insert(0, ROOT)
                import demo
                demo.generate(home, 7)
            elif dataset == "real":
                src = os.path.join(os.path.expanduser("~"), ".claude", "projects")
                os.makedirs(os.path.join(home, ".claude"), exist_ok=True)
                shutil.copytree(src, os.path.join(home, ".claude", "projects"))
            else:
                raise SystemExit("unknown dataset " + dataset)
            with open(os.path.join(home, ".claude", "settings.json"), "w") as f:
                json.dump({}, f)
            py_app, rs_app = os.path.join(root, "py_app"), os.path.join(root, "rs_app")
            C.copy_app(("tracker.py", "start.py", "statusline.py", "prices.json"), py_app)
            C.copy_app(("prices.json",), rs_app)
            shutil.copy2(rust, os.path.join(rs_app, os.path.basename(rust)))
            base_extra = {"TOKENOMETRO_UPDATE_CHECK": "0", "TOKENOMETRO_PRICE_REFRESH": "0"}
            env = C.base_env(home, "UTC", base_extra)
            env_rs = dict(env, TOKENOMETRO_HOME=rs_app)
            py_cmd = [PYTHON, os.path.join(py_app, "tracker.py")]
            rs_exe = os.path.join(rs_app, os.path.basename(rust))
            rs_cmd = [rust]

            def run_py_ingest():
                p = subprocess.run(py_cmd + ["ingest"], cwd=py_app, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                assert p.returncode == 0

            def run_rs_ingest():
                p = subprocess.run(rs_cmd + ["ingest"], cwd=rs_app, env=env_rs, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                assert p.returncode == 0

            # cold ingest: empty database every time; alternate order so the file cache is fair
            cold_py, cold_rs = [], []
            for i in range(args.runs):
                for app in (py_app, rs_app):
                    for f in ("usage.db", "usage.db-wal", "usage.db-shm"):
                        try:
                            os.remove(os.path.join(app, f))
                        except OSError:
                            pass
                if i % 2 == 0:
                    d, _ = timed(run_py_ingest); cold_py.append(d)
                    d, _ = timed(run_rs_ingest); cold_rs.append(d)
                else:
                    d, _ = timed(run_rs_ingest); cold_rs.append(d)
                    d, _ = timed(run_py_ingest); cold_py.append(d)
            # incremental without changes (both databases are up to date now)
            same_py = med(run_py_ingest, args.runs)
            same_rs = med(run_rs_ingest, args.runs)
            # incremental with a new 1000-line file each run
            new_py, new_rs = [], []
            bench_dir = os.path.join(home, ".claude", "projects", "-bench")
            os.makedirs(bench_dir, exist_ok=True)
            now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")
            for i in range(args.runs):
                path = os.path.join(bench_dir, f"new-{i}.jsonl")
                with open(path, "w", encoding="utf-8") as f:
                    for j in range(1000):
                        f.write(record_line(i * 1000 + j, now) + "\n")
                if i % 2 == 0:
                    d, _ = timed(run_py_ingest); new_py.append(d)
                    d, _ = timed(run_rs_ingest); new_rs.append(d)
                else:
                    d, _ = timed(run_rs_ingest); new_rs.append(d)
                    d, _ = timed(run_py_ingest); new_py.append(d)

            # servers for /api/data latency and memory
            srv = {}
            for name, cmd, cwd, e in (
                ("py", [PYTHON, os.path.join(py_app, "tracker.py"), "serve"], py_app, env),
                ("rs", [rust, "serve"], rs_app, env_rs),
            ):
                port = C.free_port()
                ee = dict(e, TOKENOMETRO_PORT=str(port))
                started = time.time()
                proc = subprocess.Popen(cmd, cwd=cwd, env=ee, stdin=subprocess.DEVNULL,
                                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                C.wait_health(proc, port, os.path.join(root, "none.log"), timeout=20)
                reports = home + "/.claude/reports"
                end = time.time() + 60
                while time.time() < end:
                    if os.path.isdir(reports) and any(os.path.getmtime(os.path.join(reports, x)) >= started - 2 for x in os.listdir(reports)):
                        break
                    time.sleep(0.1)
                time.sleep(0.2)
                srv[name] = (proc, port)
            # warm-up then latency
            for name in ("py", "rs"):
                _, port = srv[name]
                C.http_req(port, "GET", "/api/data?days=30", timeout=120)
            lat = {}
            for name in ("py", "rs"):
                proc, port = srv[name]
                vals = []
                for _ in range(max(args.runs, 5)):
                    d, _ = timed(lambda p=port: C.http_req(p, "GET", "/api/data?days=30", timeout=120))
                    vals.append(d)
                lat[name] = statistics.median(vals)
            rss = {}
            for name in ("py", "rs"):
                proc, port = srv[name]
                rss[name] = rss_kb(proc.pid)
            # start hook while the server is already listening
            start_t = {}
            for name, cmd, cwd, e in (
                ("py", [PYTHON, os.path.join(py_app, "start.py")], py_app, dict(env, TOKENOMETRO_PORT=str(srv["py"][1]))),
                ("rs", [rs_exe, "start"], rs_app, dict(env_rs, TOKENOMETRO_PORT=str(srv["rs"][1]))),
            ):
                def run_start(cmd=cmd, cwd=cwd, e=e):
                    subprocess.run(cmd, cwd=cwd, env=e, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
                start_t[name] = med(run_start, args.runs)
            for proc, _ in srv.values():
                try:
                    proc.terminate(); proc.wait(timeout=5)
                except Exception:
                    proc.kill()
            # statusline: one whole run
            sl_input = json.dumps({"rate_limits": {"five_hour": {"used_percentage": 46, "resets_at": time.time() + 7200},
                                                   "seven_day": {"used_percentage": 61, "resets_at": time.time() + 2 * 86400}}}).encode()
            sl = {}
            for name, cmd, cwd, e in (
                ("py", [PYTHON, os.path.join(py_app, "statusline.py")], py_app, env),
                ("rs", [rust, "statusline"], rs_app, env_rs),
            ):
                def run_sl(cmd=cmd, cwd=cwd, e=e):
                    subprocess.run(cmd, cwd=cwd, env=e, input=sl_input, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
                sl[name] = med(run_sl, args.runs * 2)
            out[dataset] = {
                "ingest_cold_s": {"python": statistics.median(cold_py), "rust": statistics.median(cold_rs)},
                "ingest_no_changes_s": {"python": same_py, "rust": same_rs},
                "ingest_new_1000_lines_s": {"python": statistics.median(new_py), "rust": statistics.median(new_rs)},
                "api_data_days30_s": lat,
                "server_rss_kb": rss,
                "statusline_s": sl,
                "start_hook_listening_s": start_t,
                "binary_size_bytes": os.path.getsize(rust),
            }
        finally:
            shutil.rmtree(root, ignore_errors=True)
    print(json.dumps(out, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
