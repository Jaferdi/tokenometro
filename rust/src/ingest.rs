//! Transcript ingestion: walking ~/.claude/projects, reading new lines, the record handler, secret masking.

use crate::codex;
use crate::config::{reclassify, App};
use crate::db::{self, SqlArg};
use crate::opencode;
use crate::paths::{join, sep, Paths};
use crate::pyfmt::{
    clen, dumps_ascii, dumps_utf8_obj, join_split_ws, py_str_value, py_truthy, read_json,
    small_json, take_chars, val_i, val_s, Obj,
};
use crate::timeutil::local;
use fancy_regex::Regex as FancyRegex;
use regex::bytes::Regex as BytesRegex;
use rusqlite::Connection;
use serde_json::{Number, Value};
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::sync::OnceLock;

pub const HEAD_BYTES: usize = 256;
pub const BATCH_LINES: i64 = 5000;

fn first_type_re() -> &'static BytesRegex {
    static RE: OnceLock<BytesRegex> = OnceLock::new();
    RE.get_or_init(|| BytesRegex::new(r#"(?-u)\A\{\s*"type"\s*:\s*"([^"]+)""#).unwrap())
}

fn wanted_any_re() -> &'static BytesRegex {
    static RE: OnceLock<BytesRegex> = OnceLock::new();
    RE.get_or_init(|| {
        BytesRegex::new(r#"(?-u)"type"\s*:\s*"(?:assistant|user)"|"compact_boundary""#).unwrap()
    })
}

fn secret_res() -> &'static Vec<(FancyRegex, &'static str)> {
    static RE: OnceLock<Vec<(FancyRegex, &'static str)>> = OnceLock::new();
    RE.get_or_init(|| {
        let pats: [(&str, &str); 7] = [
            (r"(?i)\b(bearer|basic)\s+\S+", "${1} ***"),
            (
                r"(?i)(password|passwd|pwd|secret|token|api[_-]?key|authorization|bearer)(\s*[:=]\s*|\s+)\S+",
                "${1}${2}***",
            ),
            (r"(?i)(?<!\S)(--defaults-extra-file=|-p)(?=\S)\S+", "${1}***"),
            (r"(?i)(://)[^/\s:@]+:[^/\s@]+@", "${1}***@"),
            (r"(?i)(?<!\S)(-u|--user)(\s+)\S+:\S+", "${1}${2}***"),
            (r#"(?i)(cookie|set-cookie)(\s*:\s*)[^'"]+"#, "${1}${2}***"),
            (
                r"(?<![/\w+=-])(?=[A-Za-z0-9+_=-]*\d)(?=[A-Za-z0-9+_=-]*[A-Za-z])[A-Za-z0-9+_=-]{32,}",
                "***",
            ),
        ];
        pats.iter()
            .map(|(p, r)| (FancyRegex::new(p).expect("secret regex"), *r))
            .collect()
    })
}

/// Short summary of what the tool was asked, with secrets masked (stored locally only).
pub fn input_head(name: &Value, inp: &Value) -> String {
    let Value::Object(inp) = inp else {
        return String::new();
    };
    let mut v: Option<String> = None;
    for k in [
        "command",
        "file_path",
        "pattern",
        "url",
        "query",
        "skill",
        "description",
        "prompt",
        "path",
    ] {
        if let Some(Value::String(s)) = inp.get(k) {
            if !s.is_empty() {
                let mut val = s.clone();
                if k == "pattern" {
                    if let Some(Value::String(p)) = inp.get("path") {
                        val.push_str("  in ");
                        val.push_str(p);
                    }
                }
                v = Some(val);
                break;
            }
        }
    }
    let mut v = match v {
        Some(x) => x,
        None => inp
            .values()
            .find_map(|x| match x {
                Value::String(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_default(),
    };
    // git commands keep more: the branch tends to come after a long cd and is needed for "By branch / task"
    let lim: usize = if matches!(name, Value::String(n) if n == "Bash") && v.contains("git ") {
        400
    } else {
        160
    };
    v = take_chars(&join_split_ws(&take_chars(&v, 8000)), 4000); // mask before cutting at lim
    for (rx, sub) in secret_res() {
        match rx.try_replacen(&v, 0, *sub) {
            Ok(new) => v = new.into_owned(),
            Err(_) => return "***".to_string(), // never leave a secret unmasked on backtracking failure
        }
    }
    take_chars(&v, lim)
}

/// _text_len(content): characters of text blocks, 6000 for each image.
pub fn text_len(content: Option<&Value>) -> Result<i64, HErr> {
    match content {
        Some(Value::String(s)) => Ok(clen(s) as i64),
        Some(Value::Array(a)) => {
            let mut n = 0i64;
            for b in a {
                let Value::Object(b) = b else { continue };
                match b.get("type").and_then(|t| t.as_str()) {
                    Some("text") => match b.get("text") {
                        Some(Value::String(t)) => n += clen(t) as i64,
                        // Python len() works on lists and dicts too
                        Some(Value::Array(items)) => n += items.len() as i64,
                        Some(Value::Object(items)) => n += items.len() as i64,
                        Some(v) if !py_truthy(v) => {}
                        None => {}
                        _ => return Err(HErr::Skip),
                    },
                    Some("image") => n += 6000,
                    _ => {}
                }
            }
            Ok(n)
        }
        _ => Ok(0),
    }
}

pub fn py_count(hay: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return hay.chars().count() + 1;
    }
    hay.matches(needle).count()
}

/// What a request carries before the conversation: system prompt and tool definitions, in characters.
pub fn shape_parts(shape: &Obj) -> Result<(i64, Obj, i64), HErr> {
    let mut parts = Obj::new();
    let mut deferred = 0i64;
    match shape.get("tools") {
        Some(v) if py_truthy(v) => match v {
            Value::Array(a) => {
                for tl in a {
                    let Value::Object(tl) = tl else { continue };
                    if tl.get("defer_loading").map(py_truthy).unwrap_or(false) {
                        deferred += 1;
                        continue;
                    }
                    let name_val = match tl.get("name") {
                        Some(v) if py_truthy(v) => v.clone(),
                        _ => val_s(""),
                    };
                    let Value::String(name) = &name_val else {
                        return Err(HErr::Skip);
                    };
                    let key = if name.starts_with("mcp__") && py_count(name, "__") >= 2 {
                        format!("mcp:{}", name.split("__").nth(1).unwrap_or(""))
                    } else {
                        "builtin".to_string()
                    };
                    let size = clen(&dumps_utf8_obj(tl)) as i64;
                    let prev = parts.get(&key).and_then(|v| v.as_i64()).unwrap_or(0);
                    parts.insert(key, val_i(prev + size));
                }
            }
            Value::Object(_) | Value::String(_) => {} // iterating keys/chars: none is a dict
            _ => return Err(HErr::Skip),
        },
        _ => {}
    }
    let mut system = 0i64;
    match shape.get("system") {
        Some(v) if py_truthy(v) => match v {
            Value::Array(a) => {
                for s in a {
                    let Value::Object(s) = s else { continue };
                    match s.get("text") {
                        Some(Value::String(t)) => system += clen(t) as i64,
                        Some(v) if !py_truthy(v) => {}
                        None => {}
                        _ => return Err(HErr::Skip),
                    }
                }
            }
            Value::Object(_) | Value::String(_) => {}
            _ => return Err(HErr::Skip),
        },
        _ => {}
    }
    Ok((system, parts, deferred))
}

#[derive(Debug)]
pub enum HErr {
    /// ValueError, TypeError, AttributeError, KeyError in Python: skip the record and go on.
    Skip,
    /// A sqlite error: roll back this file and report it.
    Db(String),
}

impl From<String> for HErr {
    fn from(s: String) -> Self {
        HErr::Db(s)
    }
}

fn as_obj_truthy(v: Option<&Value>) -> Result<Option<&Obj>, HErr> {
    match v {
        None => Ok(None),
        Some(x) if !py_truthy(x) => Ok(None),
        Some(Value::Object(m)) => Ok(Some(m)),
        Some(_) => Err(HErr::Skip),
    }
}

fn oget<'a>(o: Option<&'a Obj>, k: &str) -> Option<&'a Value> {
    o.and_then(|m| m.get(k))
}

fn oget_obj<'a>(o: Option<&'a Obj>, k: &str) -> Result<Option<&'a Obj>, HErr> {
    as_obj_truthy(oget(o, k))
}

fn or_zero(v: Option<&Value>) -> Value {
    match v {
        Some(x) if py_truthy(x) => x.clone(),
        _ => val_i(0),
    }
}

fn num_sub(a: &Value, b: &Value) -> Result<Value, HErr> {
    let ia = match a {
        Value::Number(n) => n.as_i64().map(|x| (true, x, 0.0f64)),
        Value::Bool(x) => Some((true, if *x { 1 } else { 0 }, 0.0)),
        _ => None,
    };
    let ib = match b {
        Value::Number(n) => n.as_i64().map(|x| (true, x, 0.0f64)),
        Value::Bool(x) => Some((true, if *x { 1 } else { 0 }, 0.0)),
        _ => None,
    };
    if let (Some((_, x, _)), Some((_, y, _))) = (ia, ib) {
        return Ok(val_i(x - y));
    }
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(fx), Some(fy)) => Ok(Value::Number(
                Number::from_f64(fx - fy).unwrap_or_else(|| Number::from(0)),
            )),
            _ => Err(HErr::Skip),
        },
        (Value::Bool(x), Value::Number(y)) | (Value::Number(y), Value::Bool(x)) => {
            let fx = if *x { 1.0 } else { 0.0 };
            match a {
                Value::Bool(_) => match y.as_f64() {
                    Some(fy) => Ok(Value::Number(
                        Number::from_f64(fx - fy).unwrap_or_else(|| Number::from(0)),
                    )),
                    None => Err(HErr::Skip),
                },
                _ => match y.as_f64() {
                    Some(fy) => Ok(Value::Number(
                        Number::from_f64(fy - fx).unwrap_or_else(|| Number::from(0)),
                    )),
                    None => Err(HErr::Skip),
                },
            }
        }
        (Value::Bool(x), Value::Bool(y)) => {
            Ok(val_i((if *x { 1 } else { 0 }) - (if *y { 1 } else { 0 })))
        }
        _ => Err(HErr::Skip),
    }
}

fn truthy_val(v: Option<&Value>) -> bool {
    v.map(py_truthy).unwrap_or(false)
}

fn ingest_file(
    con: &Connection,
    app: &App,
    path: &str,
    off_in: i64,
    size: i64,
    head: &[u8],
) -> (i64, Option<String>) {
    let mut n = 0i64;
    let sub = format!("{}subagents{}", sep(), sep());
    let is_sub = path.contains(&sub);
    let mut off = off_in;
    if let Err(e) = con.execute_batch("BEGIN") {
        return (0, Some(db::err_str(e)));
    }
    let file = match File::open(path) {
        Ok(f) => f,
        Err(_) => {
            let _ = con.execute_batch("ROLLBACK");
            return (0, None);
        }
    };
    let mut reader = BufReader::with_capacity(1 << 16, file);
    if reader.seek(SeekFrom::Start(off.max(0) as u64)).is_err() {
        let _ = con.execute_batch("ROLLBACK");
        return (0, None);
    }
    let mut pending = 0i64;
    let mut buf: Vec<u8> = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => {
                // an E/S error mid-file: what was not committed yet is lost, like sqlite3.close() would
                let _ = con.execute_batch("ROLLBACK");
                return (n, None);
            }
        }
        if !buf.ends_with(b"\n") {
            break; // still being written: next time
        }
        off += buf.len() as i64;
        // cheap prefilter: big records embed "type":"user" in their payload, so when "type" is the first
        // key its value decides; otherwise look for the wanted types
        if let Some(m) = first_type_re().captures(&buf) {
            let ty = m.get(1).map(|x| x.as_bytes()).unwrap_or(b"");
            let wanted: [&[u8]; 5] = [
                b"assistant",
                b"user",
                b"system",
                b"custom-title",
                b"api-request-shape",
            ];
            if !wanted.contains(&ty) {
                continue;
            }
        } else if !wanted_any_re().is_match(&buf) {
            continue;
        }
        let d: Value = match serde_json::from_slice(&buf) {
            Ok(v) => v,
            Err(_) => continue, // malformed or unexpected record: skip it
        };
        match handle(con, app, &d, is_sub) {
            Ok(()) => {
                n += 1;
                pending += 1;
            }
            Err(HErr::Skip) => {}
            Err(HErr::Db(msg)) => {
                let _ = con.execute_batch("ROLLBACK");
                return (0, Some(msg));
            }
        }
        if pending >= BATCH_LINES {
            if let Err(msg) = save_file_row(con, path, off, size, head) {
                let _ = con.execute_batch("ROLLBACK");
                return (0, Some(msg));
            }
            if let Err(e) = con.execute_batch("COMMIT") {
                let _ = con.execute_batch("ROLLBACK");
                return (0, Some(db::err_str(e)));
            }
            if let Err(e) = con.execute_batch("BEGIN") {
                return (0, Some(db::err_str(e)));
            }
            pending = 0;
        }
    }
    if let Err(msg) = save_file_row(con, path, off, size, head) {
        let _ = con.execute_batch("ROLLBACK");
        return (0, Some(msg));
    }
    if let Err(e) = con.execute_batch("COMMIT") {
        let _ = con.execute_batch("ROLLBACK");
        return (0, Some(db::err_str(e)));
    }
    (n, None)
}

pub(crate) fn save_file_row(
    con: &Connection,
    path: &str,
    off: i64,
    size: i64,
    head: &[u8],
) -> Result<(), String> {
    con.execute(
        "INSERT OR REPLACE INTO files(path, offset, size, head) VALUES(?,?,?,?)",
        rusqlite::params![path, off, size, head],
    )
    .map(|_| ())
    .map_err(db::err_str)
}

fn read_known(
    con: &Connection,
) -> Result<std::collections::HashMap<String, (i64, Option<Vec<u8>>)>, String> {
    let mut stmt = con
        .prepare("SELECT path, offset, head FROM files")
        .map_err(db::err_str)?;
    let mut rows = stmt.query([]).map_err(db::err_str)?;
    let mut known = std::collections::HashMap::new();
    while let Some(r) = rows.next().map_err(db::err_str)? {
        let p: String = r
            .get::<_, Option<String>>(0)
            .map_err(db::err_str)?
            .unwrap_or_default();
        let off: i64 = r
            .get::<_, Option<i64>>(1)
            .map_err(db::err_str)?
            .unwrap_or(0);
        let head: Option<Vec<u8>> = r.get::<_, Option<Vec<u8>>>(2).map_err(db::err_str)?;
        known.insert(p, (off, head));
    }
    Ok(known)
}

pub(crate) fn walk_jsonl(root: &str, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    for e in rd.flatten() {
        let path = e.path().to_string_lossy().into_owned();
        match e.file_type() {
            Ok(ft) if ft.is_dir() => dirs.push(path),
            Ok(ft) if ft.is_symlink() => {
                // os.walk(followlinks=False): a symlink to a directory is listed but not descended,
                // and is not treated as a file either
                if e.path().is_dir() {
                    dirs.push(path);
                } else {
                    files.push(path);
                }
            }
            _ => files.push(path),
        }
    }
    for f in files {
        if f.ends_with(".jsonl") {
            out.push(f);
        }
    }
    for d in dirs {
        walk_jsonl(&d, out);
    }
}

/// ingest(): the public entry point that takes the ingest lock.
pub fn ingest(app: &App) -> Result<i64, String> {
    ingest_with(app, &mut std::io::stderr())
}

/// Same as ingest(), writing the "ingest error" warnings to `log` (tests capture stderr this way).
pub fn ingest_with<W: std::io::Write + ?Sized>(app: &App, log: &mut W) -> Result<i64, String> {
    let _g = app.ingest_lock.lock().unwrap();
    ingest_locked_with(app, log)
}

pub fn ingest_locked(app: &App) -> Result<i64, String> {
    ingest_locked_with(app, &mut std::io::stderr())
}

fn ingest_locked_with<W: std::io::Write + ?Sized>(app: &App, log: &mut W) -> Result<i64, String> {
    let con = db::connect(app)?;
    let known = read_known(&con)?;
    let mut n_lines = 0i64;
    let mut errors: Vec<(String, String)> = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    for d in &app.paths.projects_dirs {
        walk_jsonl(d, &mut paths);
    }
    let mut found: Vec<String> = Vec::new();
    for d in &app.paths.codex_dirs {
        walk_jsonl(d, &mut found);
    }
    let rollouts: HashSet<String> = found.into_iter().collect();
    let mut sorted: Vec<String> = rollouts.iter().cloned().collect();
    sorted.sort();
    paths.extend(sorted);
    for path in &paths {
        let (mut off, old_head) = known.get(path).cloned().unwrap_or((0, None));
        let size = match std::fs::metadata(path) {
            Ok(m) => m.len() as i64,
            Err(_) => continue,
        };
        if size == off {
            continue;
        }
        let head = match File::open(path).and_then(|mut f| {
            let mut buf = vec![0u8; HEAD_BYTES];
            let n = f
                .read(&mut buf)
                .map_err(|e| std::io::Error::new(e.kind(), e.to_string()))?;
            buf.truncate(n);
            Ok(buf)
        }) {
            Ok(h) => h,
            Err(_) => continue,
        };
        // transcripts only grow; if it shrank or its start changed, it was rewritten: read it again
        if size < off
            || old_head
                .as_ref()
                .map(|h| {
                    !h.is_empty()
                        && head
                            .get(..h.len())
                            .map(|x| x != h.as_slice())
                            .unwrap_or(true)
                })
                .unwrap_or(false)
        {
            off = 0;
        }
        let (n, err) = if rollouts.contains(path) {
            codex::ingest_file(&con, app, path, off, size, &head)
        } else {
            ingest_file(&con, app, path, off, size, &head)
        };
        if let Some(e) = err {
            errors.push((path.clone(), e));
        } else {
            n_lines += n;
        }
    }
    for index in &app.paths.codex_indexes {
        codex::read_titles(&con, &known, index);
    }
    for path in opencode::databases(&app.paths.opencode_dirs) {
        let (n, err) = opencode::ingest_db(&con, app, &path);
        if let Some(e) = err {
            errors.push((path, e));
        } else {
            n_lines += n;
        }
    }
    {
        let mut st = app.ingest_state.lock().unwrap();
        st.errors = errors.clone();
        // warn once per file and error (a retry of the same failure stays quiet), grouping identical errors
        let new: Vec<(String, String)> = errors
            .iter()
            .filter(|e| !st.warned.contains(e))
            .cloned()
            .collect();
        for e in &new {
            if !st.warned.contains(e) {
                st.warned.push(e.clone());
            }
        }
        st.warned.retain(|e| errors.contains(e)); // a failure that went away warns again if it comes back
        let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
        for (path, err) in &new {
            if let Some(g) = grouped.iter_mut().find(|(e, _)| e == err) {
                g.1.push(path.clone());
            } else {
                grouped.push((err.clone(), vec![path.clone()]));
            }
        }
        for (err, ps) in grouped {
            let more = if ps.len() > 1 {
                format!(" (+{} more)", ps.len() - 1)
            } else {
                String::new()
            };
            let _ = writeln!(log, "ingest error: {}: {}{}", ps[0], err, more);
        }
        let need_reclassify = n_lines != 0 || st.last_ingest == 0.0;
        if need_reclassify {
            reclassify(&con, app)?;
        }
        st.last_ingest = db::_now_epoch();
    }
    Ok(n_lines)
}

pub fn maybe_ingest(app: &App, max_age: f64) -> Result<i64, String> {
    let last = app.ingest_state.lock().unwrap().last_ingest;
    if db::_now_epoch() - last < max_age {
        return Ok(0);
    }
    let _g = app.ingest_lock.lock().unwrap();
    let last = app.ingest_state.lock().unwrap().last_ingest;
    if db::_now_epoch() - last < max_age {
        return Ok(0);
    }
    ingest_locked_with(app, &mut std::io::stderr())
}

/// glob */<session>/subagents/agent-<id>.meta.json across the projects folders.
pub fn agent_meta(paths: &Paths, session: Option<&Value>, agent: Option<&Value>) -> Value {
    let sess = match session {
        Some(v) if py_truthy(v) => py_str_value(v),
        _ => "?".to_string(),
    };
    let agent_s = match agent {
        Some(v) => py_str_value(v),
        None => "None".to_string(),
    };
    for d in &paths.projects_dirs {
        let Ok(rd) = std::fs::read_dir(d) else {
            continue;
        };
        for e in rd.flatten() {
            let f = e
                .path()
                .join(&sess)
                .join("subagents")
                .join(format!("agent-{}.meta.json", agent_s));
            if f.is_file() {
                if let Ok(v) = read_json(&f) {
                    return v;
                }
            }
        }
    }
    Value::Object(Obj::new())
}

// ---- app-aware handler: identical to the Python _handle, with client_of(cwd) from the App ----

fn handle(con: &Connection, app: &App, d: &Value, sub: bool) -> Result<(), HErr> {
    let Value::Object(dobj) = d else {
        return Err(HErr::Skip);
    };
    let t = dobj.get("type");
    let t_str = t.and_then(|v| v.as_str());
    if t_str == Some("custom-title") {
        db::exec(
            con,
            "INSERT OR REPLACE INTO titles(session, title) VALUES(?,?)",
            &[
                db::from_json(dobj.get("sessionId").unwrap_or(&Value::Null)),
                db::from_json(dobj.get("customTitle").unwrap_or(&Value::Null)),
            ],
        )?;
        return Ok(());
    }
    if t_str == Some("api-request-shape") {
        if sub || !truthy_val(dobj.get("sessionId")) {
            return Ok(());
        }
        let shape = as_obj_truthy(dobj.get("shape"))?;
        let empty = Obj::new();
        let shape_obj = shape.unwrap_or(&empty);
        let (system, parts, deferred) = shape_parts(shape_obj)?;
        let tools_chars: i64 = parts.values().filter_map(|v| v.as_i64()).sum();
        let parts_json = dumps_ascii(&Value::Object(parts));
        let ts = match dobj.get("timestamp") {
            Some(v) if py_truthy(v) => db::from_json(v),
            _ => db::s(""),
        };
        db::exec(
            con,
            "INSERT OR REPLACE INTO shapes(session, ts, system_chars, tools_chars, deferred, parts) VALUES(?,?,?,?,?,?)",
            &[
                db::from_json(dobj.get("sessionId").unwrap_or(&Value::Null)),
                ts,
                db::i(system),
                db::i(tools_chars),
                db::i(deferred),
                db::s(&parts_json),
            ],
        )?;
        return Ok(());
    }
    let ts_val = match dobj.get("timestamp") {
        Some(v) if py_truthy(v) => v.clone(),
        _ => val_s(""),
    };
    let Some(lt) = local(&ts_val) else {
        return Ok(());
    };
    let day = lt.format("%Y-%m-%d").to_string();
    let hour = chrono::Timelike::hour(&lt) as i64;
    let session_val = dobj.get("sessionId").cloned().unwrap_or(Value::Null);
    let cwd_val = match dobj.get("cwd") {
        Some(v) if py_truthy(v) => v.clone(),
        _ => val_s(""),
    };
    let cwd = match &cwd_val {
        Value::String(s) => s.clone(),
        _ => return Err(HErr::Skip),
    };
    let cl = crate::config::client_of(app, &cwd);
    let side = if truthy_val(dobj.get("isSidechain")) {
        1i64
    } else {
        0i64
    };
    if t_str == Some("system")
        && dobj.get("subtype").and_then(|v| v.as_str()) == Some("compact_boundary")
    {
        db::exec(
            con,
            "INSERT OR IGNORE INTO compacts(uuid, day, session) VALUES(?,?,?)",
            &[
                db::from_json(dobj.get("uuid").unwrap_or(&Value::Null)),
                db::s(&day),
                db::from_json(&session_val),
            ],
        )?;
        return Ok(());
    }
    if t_str == Some("assistant") {
        let msg = as_obj_truthy(dobj.get("message"))?;
        let u_truthy = msg
            .and_then(|m| m.get("usage"))
            .map(py_truthy)
            .unwrap_or(false);
        if !u_truthy {
            return Ok(());
        }
        let model_raw = match oget(msg, "model") {
            Some(v) if py_truthy(v) => v.clone(),
            _ => val_s("?"),
        };
        let Value::String(model) = &model_raw else {
            return Err(HErr::Skip);
        };
        if model.starts_with('<') {
            return Ok(());
        }
        let u = as_obj_truthy(oget(msg, "usage"))?;
        let cc = oget_obj(u, "cache_creation")?;
        let cw1h = or_zero(oget(cc, "ephemeral_1h_input_tokens"));
        let cw_total = or_zero(oget(u, "cache_creation_input_tokens"));
        let default_cw5 = num_sub(&cw_total, &cw1h)?;
        let cw5 = match oget(cc, "ephemeral_5m_input_tokens") {
            Some(v) => or_zero(Some(v)),
            None => or_zero(Some(&default_cw5)),
        };
        let think = or_zero(oget(
            oget_obj(u, "output_tokens_details")?,
            "thinking_tokens",
        ));
        let web = or_zero(oget(oget_obj(u, "server_tool_use")?, "web_search_requests"));
        let mid = match oget(msg, "id") {
            Some(v) if py_truthy(v) => v.clone(),
            _ => dobj.get("uuid").cloned().unwrap_or(Value::Null),
        };
        let diagnostics = oget_obj(msg, "diagnostics")?;
        let miss = oget(oget_obj(diagnostics, "cache_miss_reason")?, "type")
            .cloned()
            .unwrap_or(Value::Null);
        let branch = match dobj.get("gitBranch") {
            Some(v) if py_truthy(v) => db::from_json(v),
            _ => db::n(),
        };
        let agent = dobj.get("agentId").map(db::from_json).unwrap_or(db::n());
        let inp = or_zero(oget(u, "input_tokens"));
        let cr = or_zero(oget(u, "cache_read_input_tokens"));
        let out = or_zero(oget(u, "output_tokens"));
        db::exec(
            con,
            "INSERT OR REPLACE INTO msgs(id, ts, day, hour, session, project, client, model, sidechain, agent,\
             inp, cw5, cw1h, cr, out, think, web, branch, miss) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            &[
                db::from_json(&mid),
                db::from_json(&ts_val),
                db::s(&day),
                db::i(hour),
                db::from_json(&session_val),
                db::from_json(&cwd_val),
                db::s(&cl),
                db::s(model),
                db::i(side),
                agent,
                db::from_json(&inp),
                db::from_json(&cw5),
                db::from_json(&cw1h),
                db::from_json(&cr),
                db::from_json(&out),
                db::from_json(&think),
                db::from_json(&web),
                branch,
                if miss.is_null() { db::n() } else { db::from_json(&miss) },
            ],
        )?;
        match oget(msg, "content") {
            Some(v) if py_truthy(v) => match v {
                Value::Array(a) => {
                    for b in a {
                        let Value::Object(b) = b else { continue };
                        if b.get("type").and_then(|x| x.as_str()) != Some("tool_use") {
                            continue;
                        }
                        let b_name = b.get("name").cloned().unwrap_or(Value::Null);
                        let name_val = match &b_name {
                            v if py_truthy(v) => v.clone(),
                            _ => val_s("?"),
                        };
                        let head = input_head(&b_name, b.get("input").unwrap_or(&Value::Null));
                        db::exec(
                            con,
                            "INSERT OR IGNORE INTO tools(id,msg_id,day,session,client,name,sidechain,input_head) VALUES(?,?,?,?,?,?,?,?)",
                            &[
                                db::from_json(b.get("id").unwrap_or(&Value::Null)),
                                db::from_json(&mid),
                                db::s(&day),
                                db::from_json(&session_val),
                                db::s(&cl),
                                db::from_json(&name_val),
                                db::i(side),
                                db::s(&head),
                            ],
                        )?;
                    }
                }
                Value::Object(_) | Value::String(_) => {}
                _ => return Err(HErr::Skip),
            },
            _ => {}
        }
    } else if t_str == Some("user") {
        let msg = as_obj_truthy(dobj.get("message"))?;
        let content = oget(msg, "content");
        let mut has_result = false;
        if let Some(Value::Array(a)) = content {
            for b in a {
                let Value::Object(b) = b else { continue };
                if b.get("type").and_then(|x| x.as_str()) == Some("tool_result") {
                    has_result = true;
                    let rc = text_len(b.get("content"))?;
                    let is_err = if truthy_val(b.get("is_error")) {
                        1i64
                    } else {
                        0i64
                    };
                    db::exec(
                        con,
                        "UPDATE tools SET result_chars=?, is_error=? WHERE id=?",
                        &[
                            db::i(rc),
                            db::i(is_err),
                            db::from_json(b.get("tool_use_id").unwrap_or(&Value::Null)),
                        ],
                    )?;
                }
            }
        }
        if !has_result && side == 0 && !truthy_val(dobj.get("isMeta")) {
            let text: String = match content {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(a)) => {
                    let mut parts: Vec<&str> = Vec::new();
                    for b in a {
                        let Value::Object(b) = b else { continue };
                        if b.get("type").and_then(|x| x.as_str()) != Some("text") {
                            continue;
                        }
                        match b.get("text") {
                            None => parts.push(""),
                            Some(Value::String(t)) => parts.push(t.as_str()),
                            Some(_) => return Err(HErr::Skip),
                        }
                    }
                    parts.join(" ")
                }
                _ => String::new(),
            };
            let s = crate::pyfmt::py_lstrip(&text);
            if !s.is_empty()
                && ![
                    "<command-",
                    "<local-command",
                    "<system-reminder",
                    "<task-notification",
                    "Caveat:",
                ]
                .iter()
                .any(|p| s.starts_with(p))
            {
                db::exec(
                    con,
                    "INSERT OR IGNORE INTO prompts(uuid, day, session, client, chars) VALUES(?,?,?,?,?)",
                    &[
                        db::from_json(dobj.get("uuid").unwrap_or(&Value::Null)),
                        db::s(&day),
                        db::from_json(&session_val),
                        db::s(&cl),
                        db::i(clen(&text) as i64),
                    ],
                )?;
            }
        }
    }
    Ok(())
}

#[allow(dead_code)]
fn _keep_types(
    _: SqlArg,
    _: &HashSet<u8>,
    _: fn(&str) -> String,
    _: fn() -> Value,
    _: fn(&str, &str) -> String,
) {
    let _ = join("a", "b");
    let _ = small_json(std::path::Path::new("."));
}
