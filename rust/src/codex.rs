//! OpenAI Codex: reading its rollouts (`~/.codex/sessions`) into the same tables as Claude Code, with src='codex'.

use crate::config::{client_of, App};
use crate::db::{self, SqlArg};
use crate::ingest::{
    add_to, input_head, keep_startup, mark_used, name_or_null, parse_record, save_file_row, HErr,
    BATCH_LINES,
};
use crate::pyfmt::{clen, dumps_ascii, py_str_value, py_truthy, Obj};
use crate::timeutil::{local, parse_iso_keep_offset};
use chrono::{DateTime, Duration, Utc};
use regex::bytes::Regex as BytesRegex;
use regex::Regex;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::sync::OnceLock;

fn wanted_re() -> &'static BytesRegex {
    static RE: OnceLock<BytesRegex> = OnceLock::new();
    RE.get_or_init(|| {
        BytesRegex::new(
            r#"(?-u)"type"\s*:\s*"(?:session_meta|turn_context|token_usage_record|token_count|compacted|message|additional_tools|custom_tool_call|custom_tool_call_output|function_call|function_call_output)""#,
        )
        .unwrap()
    })
}

/// A skill is used by reading its SKILL.md, before any of its scripts: its folder has its name.
pub(crate) fn skill_file_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"([^\\/"'\s]+)[\\/]+SKILL\.md\b"#).unwrap())
}

/// The name in a line of the list of skills Codex gives the model: `- name: description (file: …)`.
fn skill_name(line: &str) -> Option<&str> {
    let skill = line.strip_prefix("- ")?;
    let end = [skill.find(": "), skill.find(" [")]
        .into_iter()
        .flatten()
        .min();
    Some(&skill[..end.unwrap_or(skill.len())])
}

/// Size of the line of each skill in that list.
fn skill_sizes(text: &str) -> Obj {
    let mut sizes = Obj::new();
    let mut listed = false;
    for line in text.lines() {
        if line.starts_with("### ") {
            listed = line.starts_with("### Available");
        } else if let (true, Some(name)) = (listed, skill_name(line)) {
            add_to(&mut sizes, name.to_string(), clen(line) as i64 + 1);
        }
    }
    sizes
}

/// The skills of that list with another name than their folder, which is the last one in the line: name -> folder.
fn renamed_skills(text: &str) -> Obj {
    let renamed = text.lines().filter_map(|line| {
        let name = skill_name(line)?;
        let folder = &skill_file_re().captures_iter(line).last()?[1];
        let same = name.rsplit(':').next() == Some(folder);
        (!same).then(|| (name.to_string(), json!(folder)))
    });
    renamed.collect()
}

/// What Codex adds to the context before the conversation comes as messages, one block after another.
fn startup_block(role: &str, text: &str) -> Option<(String, Option<Obj>)> {
    let tag = text.strip_prefix('<').and_then(|x| x.split_once('>'));
    let plain = |c: char| c.is_ascii_lowercase() || "_- ".contains(c);
    match (role, tag.map(|x| x.0)) {
        ("developer", Some("skills_instructions")) => {
            Some(("skills".to_string(), Some(skill_sizes(text))))
        }
        ("developer", Some(tag)) if tag.chars().all(plain) => Some((tag.to_string(), None)),
        ("user", Some(tag @ "environment_context")) => Some((tag.to_string(), None)),
        ("user", None) if text.starts_with("# AGENTS.md instructions") => {
            Some(("project_md".to_string(), None))
        }
        _ => None,
    }
}

pub(crate) fn text_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a.iter().map(|x| text_of(Some(x))).collect(),
        Some(Value::Object(o)) => o
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    }
}

/// The first value that says something, or null.
fn either(a: Option<&Value>, b: Option<&Value>) -> Value {
    a.filter(|v| py_truthy(v))
        .or(b)
        .cloned()
        .unwrap_or(Value::Null)
}

fn truthy(v: Option<&Value>) -> bool {
    v.map(py_truthy).unwrap_or(false)
}

fn thread_of(st: &Obj) -> String {
    py_str_value(st.get("thread").unwrap_or(&Value::Null))
}

fn arg_of(st: &Obj, k: &str) -> SqlArg {
    db::from_json(st.get(k).unwrap_or(&Value::Null))
}

fn cwd_of(st: &Obj) -> &str {
    st.get("cwd").and_then(Value::as_str).unwrap_or("")
}

fn usage(
    con: &Connection,
    app: &App,
    st: &mut Obj,
    mid: &str,
    ts: &Value,
    u: Option<&Value>,
) -> Result<(), HErr> {
    let (Some(lt), Some(u)) = (local(ts), u.and_then(Value::as_object)) else {
        return Ok(());
    };
    let num = |k: &str| u.get(k).and_then(Value::as_i64).unwrap_or(0);
    // OpenAI counts cached (and cache-written) tokens inside input_tokens and reasoning inside output_tokens
    let cr = num("cached_input_tokens");
    let cw = num("cache_write_input_tokens");
    let inp = (num("input_tokens") - cr - cw).max(0);
    let sub = truthy(st.get("sub"));
    let model = either(st.get("model"), Some(&json!("?")));
    let [effort, origin] = ["effort", "origin"].map(|k| name_or_null(st.get(k)));
    // one that was read before these two were kept; the copy of a fork has another time, and says nothing of it
    db::exec(
        con,
        "UPDATE msgs SET effort=COALESCE(effort, ?), origin=COALESCE(origin, ?) WHERE id=? AND ts=?",
        &[
            effort.clone(),
            origin.clone(),
            db::s(mid),
            db::from_json(ts),
        ],
    )?;
    let added = db::exec(
        con,
        "INSERT OR IGNORE INTO msgs(id, ts, day, hour, session, project, client, model, sidechain, agent, \
         inp, cw5, cw1h, cr, out, think, web, branch, miss, src, effort, origin) \
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?,0,?,?,?,0,?,NULL,'codex',?,?)",
        &[
            db::s(mid),
            db::from_json(ts),
            db::s(&lt.format("%Y-%m-%d").to_string()),
            db::i(chrono::Timelike::hour(&lt) as i64),
            arg_of(st, "session"),
            db::s(cwd_of(st)),
            db::s(&client_of(app, cwd_of(st))),
            db::from_json(&model),
            db::i(sub as i64),
            if sub {
                arg_of(st, "thread")
            } else {
                SqlArg::Null
            },
            db::i(inp),
            db::i(cw),
            db::i(cr),
            db::i(num("output_tokens")),
            db::i(num("reasoning_output_tokens")),
            arg_of(st, "branch"),
            effort,
            origin,
        ],
    )?;
    if let Some(Value::Array(calls)) = st.get("calls") {
        if !calls.is_empty() && added > 0 {
            let ph = vec!["?"; calls.len()].join(",");
            let mut args = vec![db::s(mid)];
            args.extend(calls.iter().map(db::from_json));
            db::exec(
                con,
                &format!("UPDATE tools SET msg_id=? WHERE id IN ({ph})"),
                &args,
            )?;
        }
        st.insert("calls".into(), json!([]));
    }
    Ok(())
}

/// The usual window a length stands for: Codex may write 299 minutes for its 5 hours.
fn window_minutes(m: i64) -> i64 {
    [300, 1_440, 10_080, 43_200]
        .into_iter()
        .find(|usual| (m - usual).abs() * 20 <= *usual)
        .unwrap_or(m)
}

/// How much of the plan is gone, which Codex writes with every reply: one or two windows, of any length.
fn keep_limits(con: &Connection, limits: Option<&Value>, ts: &str) -> Result<(), HErr> {
    let (Some(limits), Some(at)) = (
        limits.and_then(Value::as_object),
        parse_iso_keep_offset(ts).map(|t| t.with_timezone(&Utc)),
    ) else {
        return Ok(());
    };
    // other ids are the quota of one model, apart from the plan
    let id = limits.get("limit_id").and_then(Value::as_str);
    if id.is_some_and(|id| !id.eq_ignore_ascii_case("codex")) {
        return Ok(());
    }
    for key in ["primary", "secondary"] {
        let num = |k: &str| limits.get(key)?.get(k)?.as_f64();
        let minutes = num("window_minutes").map_or(0, |m| window_minutes(m as i64));
        // up to 0.46 it was the time left
        let reset = num("resets_at")
            .or_else(|| num("resets_in_seconds").map(|left| at.timestamp() as f64 + left));
        let (Some(pct), Some(reset), true) = (num("used_percent"), reset, minutes > 0) else {
            continue;
        };
        let Some(start) = DateTime::from_timestamp(reset as i64 - minutes * 60, 0) else {
            continue;
        };
        db::exec(
            con,
            "INSERT OR REPLACE INTO plan_hist(at, kind, pct, start) VALUES(?,?,?,?)",
            &[
                db::s(&at.format("%Y-%m-%dT%H:%M:%S").to_string()),
                db::s(&format!("codex:{minutes}")),
                db::f(pct),
                db::s(&start.format("%Y-%m-%dT%H:%M:%S").to_string()),
            ],
        )?;
    }
    Ok(())
}

/// A fork starts by copying the lines of its parent, all at once and with the time of the copy: a limit there
/// looks new and is not.
fn is_copied(st: &Obj, ts: &str) -> bool {
    let since = st.get("copied").and_then(Value::as_str);
    match (
        since.and_then(parse_iso_keep_offset),
        parse_iso_keep_offset(ts),
    ) {
        (Some(since), Some(at)) => at - since < Duration::seconds(5),
        _ => false,
    }
}

/// One line of a Codex rollout. `st` carries what earlier lines said (thread, model, cwd) across reads.
/// Newer versions write a token_usage_record per response; older ones only the running token_count.
fn handle(con: &Connection, app: &App, d: &Value, st: &mut Obj) -> Result<(), HErr> {
    let Some(d) = d.as_object() else {
        return Err(HErr::Skip);
    };
    let Some(p) = d.get("payload").and_then(Value::as_object) else {
        return Ok(());
    };
    let ts = either(d.get("timestamp"), Some(&json!("")));
    let ts_s = py_str_value(&ts);
    let kind = p.get("type").and_then(Value::as_str).unwrap_or("");
    let mode_rec = st.get("mode").and_then(Value::as_str) == Some("rec");
    match d.get("type").and_then(Value::as_str).unwrap_or("") {
        "session_meta" => {
            let thread = either(p.get("id"), st.get("thread"));
            // a subagent (an automatic review, a fork) points at the session it belongs to: its cost goes there
            let parent = either(p.get("parent_thread_id"), Some(&thread));
            let session = either(p.get("session_id"), Some(&parent));
            let sub = py_truthy(&session) && session != thread;
            let forked = truthy(p.get("parent_thread_id")) || truthy(p.get("forked_from_id"));
            let cwd = either(p.get("cwd"), st.get("cwd"));
            let git = p.get("git").and_then(Value::as_object);
            let branch = either(git.and_then(|g| g.get("branch")), st.get("branch"));
            // a fork repeats its parent's line after its own
            let own = st.entry("own").or_insert_with(|| thread.clone()).clone();
            let system = clen(&text_of(p.get("base_instructions")));
            if own == session && system > 0 {
                db::exec(
                    con,
                    "INSERT OR IGNORE INTO shapes(session, ts, system_chars, tools_chars, deferred, parts) \
                     VALUES(?,?,?,0,0,'{}')",
                    &[db::from_json(&session), db::from_json(&ts), db::i(system as i64)],
                )?;
            }
            if forked || own != thread {
                st.insert("copied".into(), json!(ts_s));
            }
            st.insert("thread".into(), thread);
            st.insert("session".into(), session);
            st.insert("sub".into(), json!(sub));
            st.insert("forked".into(), json!(forked));
            st.insert("cwd".into(), cwd);
            st.insert("branch".into(), branch);
            // of its own line, not of its parent's
            st.entry("origin")
                .or_insert_with(|| either(p.get("originator"), None));
        }
        "turn_context" => {
            let model = either(p.get("model"), st.get("model"));
            let cwd = either(p.get("cwd"), st.get("cwd"));
            st.insert("model".into(), model);
            st.insert("cwd".into(), cwd);
            st.insert("effort".into(), either(p.get("effort"), None));
            st.remove("count");
        }
        "token_usage_record" => {
            let thread = thread_of(st);
            if !mode_rec {
                st.insert("mode".into(), json!("rec"));
                // its token_count may come first; those of earlier turns have no record to replace them
                if let Some(last) = st.remove("count") {
                    db::exec(con, "DELETE FROM msgs WHERE id=?", &[db::from_json(&last)])?;
                }
            }
            let u = either(p.get("usage"), p.get("turn_token_usage"));
            let mid = match p.get("response_id").filter(|v| py_truthy(v)) {
                Some(v) => py_str_value(v),
                None => format!("codex:{thread}:r:{ts_s}"),
            };
            usage(con, app, st, &mid, &ts, Some(&u))?;
        }
        "event_msg" if kind == "token_count" => {
            if !is_copied(st, &ts_s) {
                keep_limits(con, p.get("rate_limits"), &ts_s)?;
            }
            let info = p.get("info").and_then(Value::as_object);
            let total = info
                .and_then(|i| i.get("total_token_usage"))
                .and_then(|t| t.get("total_tokens"));
            // the same count is repeated after some events
            let Some(total) = total.filter(|t| py_truthy(t)) else {
                return Ok(());
            };
            if mode_rec || st.get("total") == Some(total) {
                return Ok(());
            }
            let first = st.insert("total".into(), total.clone()).is_none();
            if first && truthy(st.get("forked")) {
                return Ok(()); // a fork starts by repeating its parent's last call
            }
            let mid = format!("codex:{}:{}", thread_of(st), py_str_value(total));
            let last = info.and_then(|i| i.get("last_token_usage"));
            usage(con, app, st, &mid, &ts, last)?;
            st.insert("count".into(), json!(mid));
        }
        "compacted" if !truthy(st.get("sub")) => {
            if let Some(lt) = local(&ts) {
                db::exec(
                    con,
                    "INSERT OR IGNORE INTO compacts(uuid, day, session) VALUES(?,?,?)",
                    &[
                        db::s(&format!("codex:{}:{ts_s}", thread_of(st))),
                        db::s(&lt.format("%Y-%m-%d").to_string()),
                        arg_of(st, "session"),
                    ],
                )?;
            }
        }
        "response_item" => {
            if let Some(lt) = local(&ts) {
                let day = lt.format("%Y-%m-%d").to_string();
                response_item(con, app, p, kind, &day, &ts_s, st)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn response_item(
    con: &Connection,
    app: &App,
    p: &Obj,
    kind: &str,
    day: &str,
    ts: &str,
    st: &mut Obj,
) -> Result<(), HErr> {
    let client = client_of(app, cwd_of(st));
    let sub = truthy(st.get("sub"));
    let main = st.get("own") == st.get("session");
    let call_id = p.get("call_id").filter(|v| py_truthy(v));
    match (kind, call_id) {
        // its first request carries them; the ones that come later are changes
        ("additional_tools", _) if main => {
            let mut parts = Obj::new();
            let tools = p.get("tools").and_then(Value::as_array);
            for tool in tools.into_iter().flatten() {
                let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
                let part = match name.strip_prefix("mcp__") {
                    Some(server) => format!("mcp:{}", server.split("__").next().unwrap_or("")),
                    None => "builtin".to_string(),
                };
                add_to(&mut parts, part, clen(&tool.to_string()) as i64);
            }
            let size = parts.values().filter_map(Value::as_i64).sum();
            db::exec(
                con,
                "UPDATE shapes SET tools_chars=?1, parts=?2 WHERE session=?3 AND parts='{}' \
                 AND NOT EXISTS (SELECT 1 FROM msgs WHERE session=?3 AND sidechain=0 AND ts<?4)",
                &[
                    db::i(size),
                    db::s(&Value::Object(parts).to_string()),
                    arg_of(st, "session"),
                    db::s(ts),
                ],
            )?;
        }
        ("message", _) => {
            let role = p.get("role").and_then(Value::as_str).unwrap_or("");
            let texts: Vec<String> = p
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|c| c.get("type").and_then(Value::as_str) == Some("input_text"))
                .map(|c| text_of(Some(c)))
                .collect();
            for list in texts
                .iter()
                .filter(|x| x.starts_with("<skills_instructions>"))
            {
                let skills = st.entry("skills").or_insert_with(|| json!({}));
                if let Value::Object(skills) = skills {
                    skills.extend(renamed_skills(list)); // the lists after the first only bring what changes
                }
            }
            if sub {
                return Ok(());
            }
            for text in &texts {
                if let (true, Some((block, names))) = (main, startup_block(role, text)) {
                    let (session, size) = (arg_of(st, "session"), clen(text) as i64);
                    keep_startup(con, "codex", session, db::s(ts), &block, size, names)?;
                }
                if let Some((name, _)) = text
                    .strip_prefix("<skill>\n<name>")
                    .and_then(|x| x.split_once("</name>"))
                {
                    mark_used(con, "codex", "skills", Some(name))?;
                }
            }
            // context the app injects (<environment_context>…) comes as a user message too
            let typed = |x: &String| !x.trim().is_empty() && !x.trim_start().starts_with('<');
            if role == "user" && texts.iter().any(typed) {
                db::exec(
                    con,
                    "INSERT OR IGNORE INTO prompts(uuid, day, session, client, chars, src) VALUES(?,?,?,?,?,'codex')",
                    &[
                        db::s(&format!("codex:{}:{ts}", thread_of(st))),
                        db::s(day),
                        arg_of(st, "session"),
                        db::s(&client),
                        db::i(texts.iter().map(|x| clen(x) as i64).sum()),
                    ],
                )?;
            }
        }
        ("custom_tool_call" | "function_call", Some(id)) => {
            let name = either(p.get("name"), Some(&json!("?")));
            let raw = |k: &str| json!({"command": p.get(k).cloned().unwrap_or(Value::Null)});
            let mut arg = if kind == "function_call" {
                p.get("arguments")
                    .and_then(Value::as_str)
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_else(|| raw("arguments"))
            } else {
                raw("input")
            };
            // older shell calls: ["bash", "-lc", "..."]
            if let Some(Value::Array(parts)) = arg.get("command") {
                let line: Vec<String> = parts.iter().map(py_str_value).collect();
                arg["command"] = json!(line.join(" "));
            }
            db::exec(
                con,
                "INSERT OR IGNORE INTO tools(id,msg_id,day,session,client,name,sidechain,input_head,src) \
                 VALUES(?,NULL,?,?,?,?,?,?,'codex')",
                &[
                    db::from_json(id),
                    db::s(day),
                    arg_of(st, "session"),
                    db::s(&client),
                    db::from_json(&name),
                    db::i(sub as i64),
                    db::s(&input_head(&name, &arg)),
                ],
            )?;
            for m in skill_file_re().captures_iter(&arg.to_string()) {
                mark_used(con, "codex", "skills", Some(&m[1]))?;
                let renamed = st.get("skills").and_then(Value::as_object);
                for (name, _) in renamed.into_iter().flatten().filter(|x| x.1 == &m[1]) {
                    mark_used(con, "codex", "skills", Some(name))?;
                }
            }
            if let Value::Array(calls) = st.entry("calls").or_insert_with(|| json!([])) {
                calls.push(id.clone());
            }
        }
        ("custom_tool_call_output" | "function_call_output", Some(id)) => {
            db::exec(
                con,
                "UPDATE tools SET result_chars=? WHERE id=? AND src='codex'",
                &[
                    db::i(clen(&text_of(p.get("output"))) as i64),
                    db::from_json(id),
                ],
            )?;
        }
        _ => {}
    }
    Ok(())
}

fn save(
    con: &Connection,
    path: &str,
    off: i64,
    size: i64,
    head: &[u8],
    st: &Obj,
) -> Result<(), String> {
    db::exec(
        con,
        "INSERT OR REPLACE INTO codex_files VALUES(?,?)",
        &[db::s(path), db::s(&dumps_ascii(&Value::Object(st.clone())))],
    )?;
    save_file_row(con, path, off, size, head)?;
    db::exec_batch(con, "COMMIT")
}

pub(crate) fn ingest_file(
    con: &Connection,
    app: &App,
    path: &str,
    off: i64,
    size: i64,
    head: &[u8],
) -> (i64, Option<String>) {
    read_file(con, path, off, size, head, |line, st| {
        if !wanted_re().is_match(&line[..line.len().min(400)]) {
            return Err(HErr::Skip);
        }
        handle(con, app, &parse_record(line).ok_or(HErr::Skip)?, st)
    })
}

/// The new lines of a session file that only grows. `handle` gets each one, with a state that lasts from one read to
/// the next.
pub(crate) fn read_file(
    con: &Connection,
    path: &str,
    off: i64,
    size: i64,
    head: &[u8],
    handle: impl FnMut(&[u8], &mut Obj) -> Result<(), HErr>,
) -> (i64, Option<String>) {
    let mut n = 0i64;
    let res = read_lines(con, path, off, size, head, &mut n, handle);
    if res.is_err() || !con.is_autocommit() {
        let _ = con.execute_batch("ROLLBACK");
    }
    match res {
        Ok(()) => (n, None),
        Err(msg) => (0, Some(msg)),
    }
}

fn read_lines(
    con: &Connection,
    path: &str,
    mut off: i64,
    size: i64,
    head: &[u8],
    n: &mut i64,
    mut handle: impl FnMut(&[u8], &mut Obj) -> Result<(), HErr>,
) -> Result<(), String> {
    let mut st = Obj::new();
    if off != 0 {
        let row: Option<Option<String>> = con
            .query_row("SELECT state FROM codex_files WHERE path=?", [path], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db::err_str)?;
        if let Some(Ok(Value::Object(o))) = row.flatten().map(|s| serde_json::from_str(&s)) {
            st = o;
        }
    }
    let Ok(file) = File::open(path) else {
        return Ok(());
    };
    let mut reader = BufReader::with_capacity(1 << 16, file);
    if reader.seek(SeekFrom::Start(off.max(0) as u64)).is_err() {
        return Ok(());
    }
    db::exec_batch(con, "BEGIN")?;
    let mut pending = 0i64;
    let mut buf: Vec<u8> = Vec::new();
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf).is_err() {
            return Ok(()); // what was not committed yet is read again next time
        }
        if !buf.ends_with(b"\n") {
            break; // the end, or a line still being written
        }
        off += buf.len() as i64;
        match handle(&buf, &mut st) {
            Ok(()) => {
                *n += 1;
                pending += 1;
            }
            Err(HErr::Skip) => {}
            Err(HErr::Db(msg)) => return Err(msg),
        }
        if pending >= BATCH_LINES {
            save(con, path, off, size, head, &st)?;
            db::exec_batch(con, "BEGIN")?;
            pending = 0;
        }
    }
    save(con, path, off, size, head, &st)
}

/// Thread names, from Codex's own index.
pub(crate) fn read_titles(
    con: &Connection,
    known: &HashMap<String, (i64, Option<Vec<u8>>)>,
    index: &str,
) {
    let Ok(size) = std::fs::metadata(index).map(|m| m.len() as i64) else {
        return;
    };
    if known.get(index).map(|k| k.0) == Some(size) {
        return;
    }
    let Ok(bytes) = std::fs::read(index) else {
        return;
    };
    let write = || -> Result<(), String> {
        db::exec_batch(con, "BEGIN")?;
        for line in String::from_utf8_lossy(&bytes).lines() {
            let Ok(d) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if truthy(d.get("id")) && truthy(d.get("thread_name")) {
                db::exec(
                    con,
                    "INSERT OR REPLACE INTO titles VALUES(?,?)",
                    &[db::from_json(&d["id"]), db::from_json(&d["thread_name"])],
                )?;
            }
        }
        db::exec(
            con,
            "INSERT OR REPLACE INTO files(path, offset, size, head) VALUES(?,?,?,NULL)",
            &[db::s(index), db::i(size), db::i(size)],
        )?;
        db::exec_batch(con, "COMMIT")
    };
    if write().is_err() {
        let _ = con.execute_batch("ROLLBACK");
    }
}
