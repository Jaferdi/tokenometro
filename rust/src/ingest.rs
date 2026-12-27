//! Transcript ingestion: walking ~/.claude/projects, reading new lines, the record handler, secret masking.

use crate::codex;
use crate::config::{reclassify, App};
use crate::db::{self, SqlArg};
use crate::limits;
use crate::opencode;
use crate::paths::{join, sep, Paths};
use crate::pi;
use crate::pyfmt::{
    clen, dumps_ascii, dumps_utf8_obj, join_split_ws, py_str_value, py_truthy, read_json,
    small_json, take_chars, val_i, val_s, Obj,
};
use crate::timeutil::local;
use fancy_regex::Regex as FancyRegex;
use regex::bytes::Regex as BytesRegex;
use rusqlite::Connection;
use serde_json::{Number, Value};
use std::collections::{BTreeMap, HashSet};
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
        BytesRegex::new(
            r#"(?-u)"type"\s*:\s*"(?:assistant|user|queued_command|ai-title|skill_listing|agent_listing_delta|deferred_tools_delta|mcp_instructions_delta|instructions|hook_additional_context)"|"compact_boundary""#,
        )
        .unwrap()
    })
}

fn secret_res() -> &'static Vec<(FancyRegex, &'static str)> {
    static RE: OnceLock<Vec<(FancyRegex, &'static str)>> = OnceLock::new();
    RE.get_or_init(|| {
        let pats: [(&str, &str); 12] = [
            // the whole header value, whatever the scheme
            (r#"(?i)(authorization["']?\s*:\s*)[^'"]+"#, "${1}***"),
            (r"(?i)\b(bearer|basic)\s+\S+", "${1} ***"),
            // NAME=value, NAME: value and "name": "value"
            (
                r#"(?i)((?:[\w-]*(?:password|passwd|pwd|secret|token|api[_-]?key|access[_-]?key)[\w-]*|(?<![\w-])(?:\w+_)?pass)\\?["']?\s*[:=]\s*)(\\?"[^"]*"|'[^']*'|[^\s,}]+)"#,
                "${1}***",
            ),
            // --password value; not "pwd && git …"
            (
                r#"(?i)(password|passwd|pwd|secret|token|api[_-]?key|bearer)(\s+)(?![&|;<>$(*])("[^"]*"|'[^']*'|\S+)"#,
                "${1}${2}***",
            ),
            (
                r#"(?i)\b(sshpass\s+-p\s+|docker\s+login\b[^|;&]*?\s-p\s+)("[^"]*"|'[^']*'|\S+)"#,
                "${1}***",
            ),
            (r"(?i)(?<!\S)(--defaults-extra-file=|-p)(?=\S)\S+", "${1}***"),
            // user info of a URL, with or without a user or a password
            (
                r#"(?i)(://)(?:[^/\s"'@:]*:(?!\d+/)[^\s"'@]*|[^/\s"'@:]+)@"#,
                "${1}***@",
            ),
            (
                r#"(?i)(hooks\.slack\.com/services/|discord(?:app)?\.com/api/webhooks/)[^\s"']+"#,
                "${1}***",
            ),
            (r"(?<!\S)(-u|--user)(\s+|=|)[^\s:=-][^\s:]*:\S+", "${1}${2}***"),
            (r#"(?i)(cookie|set-cookie)(\s*:\s*)[^'"]+"#, "${1}${2}***"),
            // tokens with a known prefix, wherever they are
            (
                r"(?<![A-Za-z0-9])(?:gh[pousr]_|github_pat_|glpat-|xox[abposr]-|sk-|AKIA)[A-Za-z0-9_-]{8,}",
                "***",
            ),
            // any other long random-looking run; a branch made of short words is not one
            (
                r"(?<![/\\\w+=-])(?=[A-Za-z0-9+_=-]*\d)(?=[A-Za-z0-9+_=-]*[A-Za-z])(?=[A-Za-z0-9+_=-]*?[A-Za-z0-9+=]{16})[A-Za-z0-9+_=-]{32,}",
                "***",
            ),
        ];
        pats.iter()
            .map(|(p, r)| (FancyRegex::new(p).expect("secret regex"), *r))
            .collect()
    })
}

/// Anything that looks like a secret becomes ***. Also run over what older versions stored.
pub fn mask(text: &str) -> String {
    let mut v = text.to_string();
    for (rx, sub) in secret_res() {
        match rx.try_replacen(&v, 0, *sub) {
            Ok(new) => v = new.into_owned(),
            Err(_) => return "***".to_string(), // never leave a secret unmasked on backtracking failure
        }
    }
    v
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
            .iter()
            .find_map(|(k, x)| match x {
                // the name says it is a secret: the value alone would not
                Value::String(s) if mask(&format!("{k}={s}")) != format!("{k}={s}") => {
                    Some(format!("{k}=***"))
                }
                Value::String(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_default(),
    };
    // git commands keep more: the branch tends to come after a long cd and is needed for "By branch / task"
    let lim: usize = if matches!(name, Value::String(n) if n == "Bash" || n == "PowerShell")
        && v.contains("git ")
    {
        400
    } else {
        160
    };
    v = take_chars(&join_split_ws(&take_chars(&v, 8000)), 4000); // mask before cutting at lim
    v = mask(&v);
    take_chars(&v, lim)
}

/// The whole path, for the tools that read or write one file.
fn file_of(name: &Value, inp: &Value) -> Option<String> {
    let name = name.as_str()?;
    ["Read", "Edit", "Write", "MultiEdit"]
        .contains(&name)
        .then(|| inp.get("file_path").and_then(Value::as_str))
        .flatten()
        .map(mask)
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
                    _ => n += clen(&Value::Object(b.clone()).to_string()) as i64,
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

/// The part of the fixed cost a tool belongs to: its MCP server, or the built-in ones.
pub(crate) fn part_of(tool: &str) -> String {
    if tool.starts_with("mcp__") && py_count(tool, "__") >= 2 {
        format!("mcp:{}", tool.split("__").nth(1).unwrap_or(""))
    } else {
        "builtin".to_string()
    }
}

pub(crate) fn add_to(sizes: &mut Obj, key: String, size: i64) {
    let prev = sizes.get(&key).and_then(Value::as_i64).unwrap_or(0);
    sizes.insert(key, val_i(prev + size));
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
                    add_to(&mut parts, part_of(name), clen(&dumps_utf8_obj(tl)) as i64);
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

/// Size of the lines of each name in a list. A description can bring its own bullets, so the list is
/// cut at its names, in the order they come. One with another name keeps both: `name (other)`.
fn sizes_by_name(list: &str, names: &[&str]) -> Obj {
    let mut starts: Vec<(usize, &str)> = Vec::new();
    let mut at = 0;
    for name in names {
        let line = format!("\n- {name}");
        let found = list[at..].match_indices(&line).find_map(|(i, _)| {
            let (start, end) = (at + i, at + i + line.len());
            let other = list[end..].strip_prefix(" (").and_then(|x| x.find(')'));
            let end = end + other.map_or(0, |n| n + 3);
            let next = list[end..].chars().next();
            matches!(next, None | Some(':' | '\n')).then_some((start, end))
        });
        if let Some((start, end)) = found {
            starts.push((start, &list[start + 3..end]));
            at = end;
        }
    }
    let ends = starts.iter().skip(1).map(|(i, _)| *i).chain([list.len()]);
    let mut sizes = Obj::new();
    for ((start, name), end) in starts.iter().zip(ends) {
        add_to(
            &mut sizes,
            name.to_string(),
            clen(&list[*start..end]) as i64,
        );
    }
    sizes
}

/// A server as Claude Code writes it in the name of its tools.
pub(crate) fn tool_prefix(server: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    server.replace(|c| !plain(c), "_")
}

/// What one of the records Claude Code writes at the start adds to the context: kind, characters and,
/// when it is a list, those of each of its names.
fn startup_parts(a: &Obj) -> Vec<(String, i64, Option<Obj>)> {
    let texts = |k: &str| -> Vec<&str> {
        let list = a.get(k).and_then(Value::as_array).into_iter().flatten();
        list.filter_map(Value::as_str).collect()
    };
    let total = |sizes: &Obj| sizes.values().filter_map(Value::as_i64).sum::<i64>();
    // one line each
    let size = |line: &str| clen(line) as i64 + 1;
    match a.get("type").and_then(Value::as_str) {
        Some("skill_listing") => {
            let list = a.get("content").and_then(Value::as_str).unwrap_or("");
            let list = format!("\n{list}");
            let sizes = sizes_by_name(&list, &texts("names"));
            vec![("skills".into(), clen(&list) as i64, Some(sizes))]
        }
        Some("agent_listing_delta") => {
            let lines = texts("addedLines");
            let built_in = [texts("builtInTypes"), texts("builtInPluginTypes")].concat();
            let mut own = Obj::new();
            for (name, line) in texts("addedTypes").iter().zip(&lines) {
                if !built_in.contains(name) {
                    add_to(&mut own, name.to_string(), size(line));
                }
            }
            let all = lines.iter().map(|l| size(l)).sum();
            vec![("agents".into(), all, Some(own))]
        }
        Some("deferred_tools_delta") => {
            let mut sizes = Obj::new();
            for line in texts("addedLines") {
                add_to(&mut sizes, part_of(line), size(line));
            }
            vec![("tool_names".into(), total(&sizes), Some(sizes))]
        }
        Some("mcp_instructions_delta") => {
            let mut sizes = Obj::new();
            for (name, block) in texts("addedNames").iter().zip(texts("addedBlocks")) {
                let key = format!("mcp:{}", tool_prefix(name));
                add_to(&mut sizes, key, clen(block) as i64);
            }
            vec![("mcp_text".into(), total(&sizes), Some(sizes))]
        }
        Some("instructions") => {
            let mut kinds = Obj::new();
            let files = a.get("files").and_then(Value::as_array);
            for f in files.into_iter().flatten() {
                let text = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("");
                let path = text("path").replace('\\', "/");
                let kind = match text("type") {
                    _ if path.contains("/.claude/rules/") => "rules",
                    "User" => "claude_md",
                    t if t.ends_with("Mem") => "memory",
                    _ => "project_md",
                };
                add_to(&mut kinds, kind.to_string(), clen(text("content")) as i64);
            }
            let chars = |v: Value| v.as_i64().unwrap_or(0);
            kinds
                .into_iter()
                .map(|(k, v)| (k, chars(v), None))
                .collect()
        }
        Some("hook_additional_context") if a.get("hookEvent") == Some(&val_s("SessionStart")) => {
            let all = texts("content").iter().map(|t| clen(t) as i64).sum();
            vec![("hooks".into(), all, None)]
        }
        _ => Vec::new(),
    }
}

/// Only names and sizes, never the text. The agents repeat these records later (after compacting, on
/// resuming), so the ones that come after an answer are not part of the start.
pub(crate) fn keep_startup(
    con: &Connection,
    src: &str,
    session: SqlArg,
    ts: SqlArg,
    kind: &str,
    chars: i64,
    names: Option<Obj>,
) -> Result<(), String> {
    let names = names.map_or_else(db::n, |n| db::s(&Value::Object(n).to_string()));
    db::exec(
        con,
        "INSERT OR IGNORE INTO startup(session, kind, src, ts, chars, names) SELECT ?1,?2,?3,?4,?5,?6 \
         WHERE NOT EXISTS (SELECT 1 FROM msgs WHERE session=?1 AND sidechain=0 AND ts<?4)",
        &[session, db::s(kind), db::s(src), ts, db::i(chars), names],
    )?;
    Ok(())
}

/// A skill or an agent that was called, however it was.
pub(crate) fn mark_used(
    con: &Connection,
    src: &str,
    kind: &str,
    name: Option<&str>,
) -> Result<(), String> {
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        db::exec(
            con,
            "INSERT OR IGNORE INTO used(src, kind, name) VALUES(?,?,?)",
            &[db::s(src), db::s(kind), db::s(name)],
        )?;
    }
    Ok(())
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

/// A short name an agent wrote down, such as an effort level. Anything else counts as not written.
pub(crate) fn name_or_null(v: Option<&Value>) -> SqlArg {
    let name = v.and_then(Value::as_str).unwrap_or("").trim();
    if name.is_empty() {
        db::n()
    } else {
        db::s(&take_chars(name, 40))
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
        Err(e) => {
            let _ = con.execute_batch("ROLLBACK");
            // gone between the listing and now is a normal deletion, anything else is worth knowing
            let worth = e.kind() != std::io::ErrorKind::NotFound;
            return (0, worth.then(|| e.to_string()));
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
            let wanted: [&[u8]; 7] = [
                b"assistant",
                b"user",
                b"system",
                b"custom-title",
                b"ai-title",
                b"attachment",
                b"api-request-shape",
            ];
            if !wanted.contains(&ty) {
                continue;
            }
        } else if !wanted_any_re().is_match(&buf) {
            continue;
        }
        // malformed or unexpected record: skip it
        let Some(d) = parse_record(&buf) else {
            continue;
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
        "INSERT OR REPLACE INTO files(path, offset, size, head, tail) VALUES(?,?,?,?,?)",
        rusqlite::params![path, off, size, head, tail_before(path, off)],
    )
    .map(|_| ())
    .map_err(db::err_str)
}

/// The last bytes already read: a file rewritten past its first ones does not keep them.
fn tail_before(path: &str, off: i64) -> Option<Vec<u8>> {
    let len = off.clamp(0, HEAD_BYTES as i64);
    let mut f = File::open(path).ok()?;
    f.seek(std::io::SeekFrom::Start((off - len).max(0) as u64))
        .ok()?;
    let mut buf = Vec::new();
    f.take(len as u64).read_to_end(&mut buf).ok()?;
    Some(buf)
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
    walk_files(root, ".jsonl", out);
}

pub(crate) fn walk_files(root: &str, ext: &str, out: &mut Vec<String>) {
    walk_once(root, ext, &mut std::collections::HashSet::new(), out);
}

/// Linked folders are followed (projects moved to another disk), and `seen` stops the loops.
fn walk_once(
    root: &str,
    ext: &str,
    seen: &mut std::collections::HashSet<std::path::PathBuf>,
    out: &mut Vec<String>,
) {
    match std::fs::canonicalize(root) {
        Ok(real) if !seen.insert(real.clone()) => return,
        _ => {}
    }
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    let mut links: Vec<String> = Vec::new();
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    for e in rd.flatten() {
        let path = e.path().to_string_lossy().into_owned();
        match e.file_type() {
            Ok(ft) if ft.is_dir() => dirs.push(path),
            Ok(ft) if ft.is_symlink() && e.path().is_dir() => links.push(path),
            _ => files.push(path),
        }
    }
    for f in files {
        if f.ends_with(ext) {
            out.push(f);
        }
    }
    // the real folders first, so their files keep their own path
    for d in dirs.into_iter().chain(links) {
        walk_once(&d, ext, seen, out);
    }
}

/// ingest(): the public entry point that takes the ingest lock.
pub fn ingest(app: &App) -> Result<i64, String> {
    ingest_with(app, &mut std::io::stderr())
}

/// Same as ingest(), writing the "ingest error" warnings to `log` (tests capture stderr this way).
pub fn ingest_with<W: std::io::Write + ?Sized>(app: &App, log: &mut W) -> Result<i64, String> {
    let _g = app.ingest_lock.lock().unwrap_or_else(|e| e.into_inner());
    ingest_locked_with(app, log)
}

pub fn ingest_locked(app: &App) -> Result<i64, String> {
    ingest_locked_with(app, &mut std::io::stderr())
}

/// Walks over the transcripts so far, for the tests.
pub static SCANS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn ingest_locked_with<W: std::io::Write + ?Sized>(app: &App, log: &mut W) -> Result<i64, String> {
    SCANS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let con = db::connect(app)?;
    let known = read_known(&con)?;
    let mut n_lines = 0i64;
    let mut errors: Vec<(String, String)> = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    app.paths.remember_projects_dirs();
    for d in &app.paths.every_projects_dir() {
        walk_jsonl(d, &mut paths);
    }
    let mut logs: BTreeMap<String, &'static str> = BTreeMap::new();
    for (src, dirs) in [
        ("pi", &app.paths.pi_dirs),
        ("commandcode", &app.paths.commandcode_dirs),
    ] {
        let mut found = Vec::new();
        for d in dirs {
            walk_jsonl(d, &mut found);
        }
        logs.extend(
            found
                .into_iter()
                .filter(|p| pi::is_session(p))
                .map(|p| (p, src)),
        );
    }
    paths.extend(logs.keys().cloned());
    // oldest first, so that a fork is read after the session it copies
    paths.sort_by_cached_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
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
        if off > 0 {
            let kept = db::q(
                &con,
                "SELECT hex(tail) t FROM files WHERE path=?",
                &[db::s(path)],
            )?;
            let kept = kept
                .first()
                .and_then(|r| r.get("t"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let now: String = tail_before(path, off)
                .unwrap_or_default()
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect();
            if !kept.is_empty() && kept != now {
                off = 0;
            }
        }
        keep_agent_meta(&con, path)?;
        let (n, err) = if rollouts.contains(path) {
            codex::ingest_file(&con, app, path, off, size, &head)
        } else if let Some(src) = logs.get(path) {
            pi::ingest_file(&con, app, src, path, off, size, &head)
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
    for (agent, dirs) in [
        (&opencode::OPENCODE, &app.paths.opencode_dirs),
        (&opencode::KILO, &app.paths.kilo_dirs),
    ] {
        for path in opencode::databases(agent, dirs) {
            let (n, err) = opencode::ingest_db(&con, app, agent, &path);
            if let Some(e) = err {
                errors.push((path, e));
            } else {
                n_lines += n;
            }
        }
    }
    {
        let mut st = app.ingest_state.lock().unwrap_or_else(|e| e.into_inner());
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
    let last = app
        .ingest_state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .last_ingest;
    // a clock set back must not freeze the ingest until the old time comes round again
    let fresh = |last: f64| (0.0..max_age).contains(&(db::_now_epoch() - last));
    if fresh(last) {
        return Ok(0);
    }
    let _g = app.ingest_lock.lock().unwrap_or_else(|e| e.into_inner());
    let last = app
        .ingest_state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .last_ingest;
    if fresh(last) {
        return Ok(0);
    }
    ingest_locked_with(app, &mut std::io::stderr())
}

/// One JSONL record. A string cut in the middle of an emoji leaves half a UTF-16 pair, which is not
/// valid JSON here: it becomes U+FFFD instead of losing the whole record.
pub fn parse_record(line: &[u8]) -> Option<Value> {
    if let Ok(v) = serde_json::from_slice(line) {
        return Some(v);
    }
    static RE: std::sync::OnceLock<regex::bytes::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::bytes::Regex::new(
            r"(\\[uU][dD][89abAB][0-9a-fA-F]{2}\\u[dD][c-fC-F][0-9a-fA-F]{2}|\\\\)|\\u[dD][89a-fA-F][0-9a-fA-F]{2}",
        )
        .unwrap()
    });
    let fixed = re.replace_all(line, |c: &regex::bytes::Captures| {
        c.get(1)
            .map_or_else(|| br"\ufffd".to_vec(), |kept| kept.as_bytes().to_vec())
    });
    serde_json::from_slice(&fixed).ok()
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
    for d in &paths.every_projects_dir() {
        let Ok(rd) = std::fs::read_dir(d) else {
            continue;
        };
        for e in rd.flatten() {
            // workflows keep their agents in folders below subagents/
            let mut dirs = vec![e.path().join(&sess).join("subagents")];
            while let Some(dir) = dirs.pop() {
                let f = dir.join(format!("agent-{}.meta.json", agent_s));
                if f.is_file() {
                    if let Ok(v) = read_json(&f) {
                        return v;
                    }
                }
                for sub in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                    if sub.file_type().is_ok_and(|t| t.is_dir()) {
                        dirs.push(sub.path());
                    }
                }
            }
        }
    }
    Value::Object(Obj::new())
}

/// Claude Code deletes old transcripts; the type and description of a subagent stay here.
fn keep_agent_meta(con: &Connection, path: &str) -> Result<(), String> {
    let path = std::path::Path::new(path);
    let Some(agent) = path
        .file_stem()
        .and_then(|x| x.to_str())
        .and_then(|x| x.strip_prefix("agent-"))
    else {
        return Ok(());
    };
    // <session>/subagents[/<workflow>]/agent-<id>.jsonl
    let session = path
        .ancestors()
        .find(|a| a.file_name().is_some_and(|n| n == "subagents"))
        .and_then(|a| a.parent())
        .and_then(|a| a.file_name())
        .and_then(|a| a.to_str());
    let (Some(session), Ok(meta)) = (session, read_json(&path.with_extension("meta.json"))) else {
        return Ok(());
    };
    db::exec(
        con,
        "INSERT OR REPLACE INTO agents(agent, session, meta) VALUES(?,?,?)",
        &[db::s(agent), db::s(session), db::s(&meta.to_string())],
    )?;
    // a workflow starts its agents without calling the Agent tool
    let agent_type = meta.get("agentType").and_then(Value::as_str);
    mark_used(con, "claude", "agents", agent_type)
}

/// What was kept at ingest, or else what is still on disk.
pub fn known_agent_meta(
    con: &Connection,
    paths: &Paths,
    session: Option<&Value>,
    agent: Option<&Value>,
) -> Value {
    let kept = db::q(
        con,
        "SELECT meta FROM agents WHERE session=? AND agent=?",
        &[
            session.map_or_else(db::n, db::from_json),
            agent.map_or_else(db::n, db::from_json),
        ],
    )
    .ok()
    .and_then(|rows| {
        let text = rows.first()?.get("meta")?.as_str()?.to_string();
        serde_json::from_str(&text).ok()
    });
    kept.unwrap_or_else(|| agent_meta(paths, session, agent))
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
    if t_str == Some("ai-title") {
        // the generated title never replaces one the user typed
        db::exec(
            con,
            "INSERT OR IGNORE INTO titles(session, title) VALUES(?,?)",
            &[
                db::from_json(dobj.get("sessionId").unwrap_or(&Value::Null)),
                db::from_json(dobj.get("aiTitle").unwrap_or(&Value::Null)),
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
        // what a session starts with is in its first request: the next ones add what a tool search finds
        db::exec(
            con,
            "INSERT INTO shapes(session, ts, system_chars, tools_chars, deferred, parts) VALUES(?,?,?,?,?,?) \
             ON CONFLICT(session) DO UPDATE SET ts=excluded.ts, system_chars=excluded.system_chars, \
             tools_chars=excluded.tools_chars, deferred=excluded.deferred, parts=excluded.parts \
             WHERE excluded.ts < shapes.ts",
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
            "INSERT INTO compacts(uuid, day, session, sidechain, ts) VALUES(?,?,?,?,?)\
             ON CONFLICT(uuid) DO UPDATE SET sidechain=excluded.sidechain, ts=excluded.ts",
            &[
                db::from_json(dobj.get("uuid").unwrap_or(&Value::Null)),
                db::s(&day),
                db::from_json(&session_val),
                db::i(side),
                db::from_json(dobj.get("timestamp").unwrap_or(&Value::Null)),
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
            limits::keep(con, dobj, ts_val.as_str().unwrap_or(""))?;
            return Ok(());
        }
        let u = as_obj_truthy(oget(msg, "usage"))?;
        let cc = oget_obj(u, "cache_creation")?;
        let cw1h = or_zero(oget(cc, "ephemeral_1h_input_tokens"));
        let cw_total = or_zero(oget(u, "cache_creation_input_tokens"));
        let default_cw5 = num_sub(&cw_total, &cw1h)?;
        let mut cw5 = match oget(cc, "ephemeral_5m_input_tokens") {
            Some(v) => or_zero(Some(v)),
            None => or_zero(Some(&default_cw5)),
        };
        // a split that adds up to less than the total leaves writes nobody would pay for
        if cw5.as_f64().unwrap_or(0.0) < default_cw5.as_f64().unwrap_or(0.0) {
            cw5 = default_cw5.clone();
        }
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
        // no single answer gets near this: a broken record would give negative or absurd costs
        let sane = |v: &Value| v.as_u64().is_some_and(|n| n <= 1_000_000_000);
        if ![&inp, &cr, &out, &cw5, &cw1h].into_iter().all(sane) {
            return Err(HErr::Skip);
        }
        db::exec(
            con,
            // a forked session repeats the messages: they stay with whoever had them first
            "INSERT INTO msgs(id, ts, day, hour, session, project, client, model, sidechain, agent,\
             inp, cw5, cw1h, cr, out, think, web, branch, miss, effort, origin) \
             VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)\
             ON CONFLICT(id) DO UPDATE SET \
             session=CASE WHEN excluded.sidechain<msgs.sidechain THEN excluded.session ELSE msgs.session END, \
             agent=CASE WHEN excluded.sidechain<msgs.sidechain THEN excluded.agent ELSE msgs.agent END, \
             sidechain=MIN(msgs.sidechain, excluded.sidechain), model=excluded.model, inp=excluded.inp, cw5=excluded.cw5, \
             cw1h=excluded.cw1h, cr=excluded.cr, out=excluded.out, think=excluded.think, \
             web=excluded.web, miss=excluded.miss, effort=COALESCE(msgs.effort, excluded.effort), \
             origin=COALESCE(msgs.origin, excluded.origin)",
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
                name_or_null(dobj.get("effort")),
                name_or_null(dobj.get("entrypoint")),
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
                        let file = file_of(&b_name, b.get("input").unwrap_or(&Value::Null));
                        db::exec(
                            con,
                            "INSERT INTO tools(id,msg_id,day,session,client,name,sidechain,input_head,file) VALUES(?,?,?,?,?,?,?,?,?) \
                             ON CONFLICT(id) DO UPDATE SET input_head=COALESCE(tools.input_head, excluded.input_head), file=excluded.file",
                            &[
                                db::from_json(b.get("id").unwrap_or(&Value::Null)),
                                db::from_json(&mid),
                                db::s(&day),
                                db::from_json(&session_val),
                                db::s(&cl),
                                db::from_json(&name_val),
                                db::i(side),
                                db::s(&head),
                                file.as_deref().map_or_else(db::n, db::s),
                            ],
                        )?;
                        let input = |k: &str| b.get("input")?.get(k)?.as_str();
                        match b_name.as_str() {
                            Some("Skill") => mark_used(con, "claude", "skills", input("skill"))?,
                            Some("Agent" | "Task") => {
                                mark_used(con, "claude", "agents", input("subagent_type"))?
                            }
                            _ => {}
                        }
                    }
                }
                Value::Object(_) | Value::String(_) => {}
                _ => return Err(HErr::Skip),
            },
            _ => {}
        }
    } else if t_str == Some("attachment") {
        let Some(a) = dobj.get("attachment").and_then(Value::as_object) else {
            return Ok(());
        };
        if side == 0 && !sub && truthy_val(dobj.get("sessionId")) {
            for (kind, chars, names) in startup_parts(a) {
                let (session, ts) = (db::from_json(&session_val), db::from_json(&ts_val));
                keep_startup(con, "claude", session, ts, &kind, chars, names)?;
            }
        }
        // what you send while Claude is working arrives as an attachment, not as a user record
        let text = a.get("prompt").and_then(Value::as_str).unwrap_or("");
        if a.get("type").and_then(Value::as_str) == Some("queued_command")
            && a.get("commandMode").and_then(Value::as_str) == Some("prompt")
            && !truthy_val(dobj.get("isMeta"))
            && !truthy_val(a.get("isMeta"))
            && side == 0
            && !text.trim().is_empty()
        {
            let uuid = a.get("source_uuid").or_else(|| dobj.get("uuid"));
            db::exec(
                con,
                "INSERT OR IGNORE INTO prompts(uuid, day, session, client, chars) VALUES(?,?,?,?,?)",
                &[
                    db::from_json(uuid.unwrap_or(&Value::Null)),
                    db::s(&day),
                    db::from_json(&session_val),
                    db::s(&cl),
                    db::i(clen(text) as i64),
                ],
            )?;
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
                    // the user saying no, or stopping the turn, is not a failure of the tool
                    let denied = matches!(
                        dobj.get("toolDenialKind").and_then(Value::as_str),
                        Some("user-rejected" | "cancelled" | "interrupted")
                    );
                    let is_err = if truthy_val(b.get("is_error")) && !denied {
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
        // the compaction summary and other records Claude Code writes by itself are not messages
        let automatic = ["isMeta", "isCompactSummary", "isVisibleInTranscriptOnly"]
            .iter()
            .any(|k| truthy_val(dobj.get(*k)));
        // a slash command only counts when the model gets its expansion; /clear and friends get none
        let text = match content {
            Some(Value::String(s)) => s.as_str(),
            Some(Value::Array(a)) => a
                .iter()
                .find_map(|b| b.get("text").and_then(Value::as_str))
                .unwrap_or(""),
            _ => "",
        }
        .trim_start();
        let uuid = dobj.get("uuid").unwrap_or(&Value::Null);
        if !has_result && side == 0 && !automatic && text.starts_with("<command-") {
            db::exec(
                con,
                "INSERT OR IGNORE INTO commands(uuid, day, session, client, chars) VALUES(?,?,?,?,?)",
                &[
                    db::from_json(uuid),
                    db::s(&day),
                    db::from_json(&session_val),
                    db::s(&cl),
                    db::i(clen(text) as i64),
                ],
            )?;
            // typing /name uses that skill without the Skill tool
            let typed = text
                .split_once("<command-name>")
                .and_then(|(_, x)| x.split_once("</command-name>"));
            let name = typed.map(|(x, _)| x.trim().trim_start_matches('/'));
            mark_used(con, "claude", "skills", name)?;
        }
        let expansion = truthy_val(dobj.get("isMeta"))
            && !text.is_empty()
            && !["<local-command", "Caveat:", "<system-reminder"]
                .iter()
                .any(|p| text.starts_with(p));
        if side == 0 && expansion {
            db::exec(
                con,
                "INSERT OR IGNORE INTO prompts(uuid, day, session, client, chars) SELECT uuid, day, session, client, chars FROM commands WHERE uuid=?",
                &[db::from_json(dobj.get("parentUuid").unwrap_or(&Value::Null))],
            )?;
        }
        if !has_result && side == 0 {
            let typed = |t: &str| {
                let s = crate::pyfmt::py_lstrip(t);
                !s.is_empty()
                    && ![
                        "<command-",
                        "<local-command",
                        "<system-reminder",
                        "<task-notification",
                        "<bash-input>",
                        "<bash-stdout>",
                        "<bash-stderr>",
                        "[Request interrupted",
                        "Caveat:",
                    ]
                    .iter()
                    .any(|p| s.starts_with(p))
            };
            // one by one: an automatic block must not hide or swell what was typed next to it
            let text: String = match content.filter(|_| !automatic) {
                Some(Value::String(s)) if typed(s) => s.clone(),
                Some(Value::Array(a)) => {
                    let mut parts: Vec<&str> = Vec::new();
                    for b in a {
                        let Value::Object(b) = b else { continue };
                        if b.get("type").and_then(|x| x.as_str()) != Some("text") {
                            continue;
                        }
                        match b.get("text") {
                            None => {}
                            Some(Value::String(t)) if typed(t) => parts.push(t.as_str()),
                            Some(Value::String(_)) => {}
                            Some(_) => return Err(HErr::Skip),
                        }
                    }
                    parts.join(" ")
                }
                _ => String::new(),
            };
            if !text.is_empty() {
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
            } else {
                // reading again repairs what an older version counted; a command with an
                // expansion comes back with the record that follows it
                db::exec(
                    con,
                    "DELETE FROM prompts WHERE uuid=?",
                    &[db::from_json(uuid)],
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
