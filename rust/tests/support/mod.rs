//! Shared helpers for the Rust tests: a private fake HOME/TOKENOMETRO_HOME per test and record builders.
#![allow(dead_code)]
#![allow(clippy::too_many_arguments)]

use chrono::{Duration, Utc};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

static LOCK: Mutex<()> = Mutex::new(());

pub fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Env {
    pub tmp: tempfile::TempDir,
    pub home: String,
    pub app: String,
    saved: Vec<(String, Option<String>)>,
}

impl Env {
    pub fn new() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home").to_string_lossy().into_owned();
        let app = tmp.path().join("app").to_string_lossy().into_owned();
        std::fs::create_dir_all(Path::new(&home).join(".claude").join("projects")).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        let repo_prices = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("prices.json");
        std::fs::copy(&repo_prices, Path::new(&app).join("prices.json")).unwrap();
        let mut saved = Vec::new();
        let keys: Vec<String> = std::env::vars()
            .map(|(k, _)| k)
            .filter(|k| {
                k.starts_with("TOKENOMETRO_")
                    || k == "CLAUDE_CONFIG_DIR"
                    || k == "WSL_DISTRO_NAME"
                    || k == "WSL_INTEROP"
                    || k == "LOCALAPPDATA"
            })
            .collect();
        for k in keys {
            saved.push((k.clone(), std::env::var(&k).ok()));
            std::env::remove_var(&k);
        }
        for k in ["HOME", "USERPROFILE"] {
            saved.push((k.to_string(), std::env::var(k).ok()));
            std::env::set_var(k, &home);
        }
        for (k, v) in [
            ("TOKENOMETRO_HOME", app.as_str()),
            ("TOKENOMETRO_PRICE_REFRESH", "0"),
            ("TOKENOMETRO_UPDATE_CHECK", "0"),
        ] {
            std::env::set_var(k, v);
        }
        Env {
            tmp,
            home,
            app,
            saved,
        }
    }

    pub fn projects(&self) -> String {
        Path::new(&self.home)
            .join(".claude")
            .join("projects")
            .to_string_lossy()
            .into_owned()
    }

    pub fn proj(&self) -> String {
        Path::new(&self.projects())
            .join("-work-demo")
            .to_string_lossy()
            .into_owned()
    }

    pub fn app_path(&self, f: &str) -> std::path::PathBuf {
        Path::new(&self.app).join(f)
    }

    pub fn settings(&self) -> String {
        Path::new(&self.home)
            .join(".claude")
            .join("settings.json")
            .to_string_lossy()
            .into_owned()
    }

    pub fn write(&self, name: &str, lines: &[String]) {
        let dir = self.proj();
        std::fs::create_dir_all(&dir).unwrap();
        let mut text = String::new();
        for l in lines {
            text.push_str(l);
            text.push('\n');
        }
        std::fs::write(Path::new(&dir).join(name), text).unwrap();
    }

    pub fn write_at(&self, rel: &str, content: &[u8]) {
        let p = Path::new(&self.home)
            .join(".claude")
            .join("projects")
            .join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    pub fn write_settings(&self, text: &str) {
        let p = self.settings();
        std::fs::create_dir_all(Path::new(&p).parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let now: Vec<String> = std::env::vars()
            .map(|(k, _)| k)
            .filter(|k| {
                k.starts_with("TOKENOMETRO_")
                    || k == "CLAUDE_CONFIG_DIR"
                    || k == "WSL_DISTRO_NAME"
                    || k == "WSL_INTEROP"
                    || k == "LOCALAPPDATA"
            })
            .collect();
        for k in now {
            std::env::remove_var(&k);
        }
        let kept: Vec<(String, Option<String>)> = self.saved.clone();
        for (k, v) in kept {
            match v {
                Some(x) => std::env::set_var(&k, x),
                None => std::env::remove_var(&k),
            }
        }
    }
}

pub fn now_ts(minutes_ago: i64) -> String {
    (Utc::now() - Duration::minutes(minutes_ago))
        .format("%Y-%m-%dT%H:%M:%S.000Z")
        .to_string()
}

pub fn record(
    sid: &str,
    ts: &str,
    mid: &str,
    model: &str,
    inp: i64,
    out: i64,
    cr: i64,
    cwd: &str,
) -> String {
    json!({
        "sessionId": sid, "timestamp": ts, "cwd": cwd, "type": "assistant",
        "message": {"id": mid, "model": model, "usage": {"input_tokens": inp, "output_tokens": out, "cache_read_input_tokens": cr}}
    })
    .to_string()
}

/// One main-conversation request: ctx tokens of context, cw written to the cache (1h if h1), the rest read.
pub fn req(
    sid: &str,
    mid: &str,
    minutes_ago: i64,
    ctx: i64,
    cw: i64,
    model: &str,
    tools: &[(&str, Value)],
    h1: bool,
    miss: Option<&str>,
) -> String {
    let mut d: Value = serde_json::from_str(&record(
        sid,
        &now_ts(minutes_ago),
        mid,
        model,
        10,
        0,
        (ctx - cw - 10).max(0),
        "/work/demo",
    ))
    .unwrap();
    let usage = d
        .pointer_mut("/message/usage")
        .unwrap()
        .as_object_mut()
        .unwrap();
    usage.insert("cache_creation_input_tokens".into(), json!(cw));
    if h1 {
        usage.insert(
            "cache_creation".into(),
            json!({"ephemeral_1h_input_tokens": cw, "ephemeral_5m_input_tokens": 0}),
        );
    }
    let content: Vec<Value> = tools
        .iter()
        .enumerate()
        .map(|(i, (n, inp))| json!({"type": "tool_use", "id": format!("{}_{}", mid, i), "name": n, "input": inp}))
        .collect();
    d.pointer_mut("/message")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("content".into(), json!(content));
    if let Some(m) = miss {
        d.pointer_mut("/message")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert(
                "diagnostics".into(),
                json!({"cache_miss_reason": {"type": m}}),
            );
    }
    d.to_string()
}

pub fn turn(
    sid: &str,
    mid: &str,
    cwd: &str,
    branch: Option<&str>,
    ctx: i64,
    minutes_ago: i64,
    tools: &[(&str, Value)],
) -> String {
    let mut d: Value = serde_json::from_str(&req(
        sid,
        mid,
        minutes_ago,
        ctx,
        0,
        "claude-opus-5-5",
        tools,
        false,
        None,
    ))
    .unwrap();
    d.as_object_mut().unwrap().insert("cwd".into(), json!(cwd));
    if let Some(b) = branch {
        d.as_object_mut()
            .unwrap()
            .insert("gitBranch".into(), json!(b));
    }
    d.to_string()
}

pub fn shape(sid: &str, mcp: Option<&str>, deferred: usize, system: usize) -> String {
    let tool = |n: &str, size: usize| json!({"name": n, "description": "x".repeat(size), "input_schema": {}});
    let mut tools = vec![tool("Bash", 4000), tool("Read", 4000)];
    if let Some(m) = mcp {
        for n in ["a", "b"] {
            tools.push(tool(&format!("mcp__{}__{}", m, n), 10000));
        }
    }
    for i in 0..deferred {
        let mut t = tool(&format!("mcp__later__t{}", i), 50);
        t.as_object_mut()
            .unwrap()
            .insert("defer_loading".into(), json!(true));
        tools.push(t);
    }
    json!({"type": "api-request-shape", "sessionId": sid, "timestamp": now_ts(0),
           "shape": {"system": [{"type": "text", "text": "s".repeat(system)}], "tools": tools}})
    .to_string()
}

pub fn rec(sid: &str, ts: &str, mid: &str) -> String {
    record(
        sid,
        ts,
        mid,
        "claude-opus-5-5",
        1_000_000,
        0,
        0,
        "/work/demo",
    )
}

pub fn record_first_type(sid: &str, ts: &str, mid: &str) -> String {
    let d: Value = serde_json::from_str(&rec(sid, ts, mid)).unwrap();
    let mut m = serde_json::Map::new();
    m.insert("type".into(), d["type"].clone());
    for (k, v) in d.as_object().unwrap() {
        if k != "type" {
            m.insert(k.clone(), v.clone());
        }
    }
    Value::Object(m).to_string()
}

pub fn paused(sid: &str, days_ago: i64) -> Vec<String> {
    paused_cw(sid, days_ago, 2_000_000)
}

pub fn paused_cw(sid: &str, days_ago: i64, cw: i64) -> Vec<String> {
    let mut out = Vec::new();
    for (i, minutes) in [days_ago * 1440 + 120, days_ago * 1440].iter().enumerate() {
        let mut d: Value = serde_json::from_str(&record(
            sid,
            &now_ts(*minutes),
            &format!("{}_{}", sid, i),
            "claude-opus-5-5",
            10,
            0,
            0,
            "/work/demo",
        ))
        .unwrap();
        d.pointer_mut("/message/usage")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("cache_creation_input_tokens".into(), json!(cw));
        out.push(d.to_string());
    }
    out
}

pub fn subagent(sid: &str, mid: &str, agent: &str, minutes_ago: i64, inp: i64) -> String {
    let mut d: Value = serde_json::from_str(&record(
        sid,
        &now_ts(minutes_ago),
        mid,
        "claude-opus-5-5",
        inp,
        0,
        0,
        "/work/demo",
    ))
    .unwrap();
    let o = d.as_object_mut().unwrap();
    o.insert("isSidechain".into(), json!(true));
    o.insert("agentId".into(), json!(agent));
    d.to_string()
}

pub fn result(tool_id: &str, chars: usize, error: bool) -> String {
    json!({"type": "user", "sessionId": "x", "timestamp": now_ts(0), "cwd": "/work/demo",
           "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tool_id, "content": "x".repeat(chars), "is_error": error}]}})
    .to_string()
}

pub fn write_stdin_line(lines: &[String]) -> String {
    let mut s = String::new();
    for l in lines {
        s.push_str(l);
        s.push('\n');
    }
    s
}

pub fn bin_path() -> String {
    env!("CARGO_BIN_EXE_tokenometro").to_string()
}

pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

pub fn http(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> (u16, std::collections::HashMap<String, String>, Vec<u8>) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    let mut req = format!("{} {} HTTP/1.1\r\n", method, path);
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        req.push_str(&format!("Host: 127.0.0.1:{}\r\n", port));
    }
    req.push_str("Connection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{}: {}\r\n", k, v));
    }
    if !body.is_empty() || method == "POST" {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    if !body.is_empty() {
        s.write_all(body).unwrap();
    }
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        match s.read(&mut tmp) {
            Ok(0) => {
                header_end = buf
                    .windows(4)
                    .position(|w| w == b"\r\n\r\n")
                    .map(|i| i + 4)
                    .unwrap_or(buf.len());
                break;
            }
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = i + 4;
                    break;
                }
            }
            Err(_) => {
                header_end = buf.len();
                break;
            }
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let first = head.lines().next().unwrap_or("");
    let status: u16 = first
        .split_whitespace()
        .nth(1)
        .and_then(|x| x.parse().ok())
        .unwrap_or(0);
    let mut hdrs = std::collections::HashMap::new();
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let mut rest = buf[header_end..].to_vec();
    if let Some(cl) = hdrs
        .get("content-length")
        .and_then(|x| x.parse::<usize>().ok())
    {
        while rest.len() < cl {
            match s.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => rest.extend_from_slice(&tmp[..n]),
                Err(_) => break,
            }
        }
        rest.truncate(cl);
    } else if status != 204 {
        let _ = s.read_to_end(&mut rest);
    }
    (status, hdrs, rest)
}

pub struct ServerGuard {
    child: std::process::Child,
    pub port: u16,
}

impl ServerGuard {
    pub fn start() -> ServerGuard {
        use std::process::{Command, Stdio};
        let port = free_port();
        std::env::set_var("TOKENOMETRO_PORT", port.to_string());
        let mut child = Command::new(bin_path())
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < end {
            if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
                use std::io::{Read, Write};
                let _ = s.write_all(b"GET /health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n");
                let mut b = Vec::new();
                if s.read_to_end(&mut b).is_ok() && b.ends_with(b"ok") {
                    return ServerGuard { child, port };
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("server did not start");
    }
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
