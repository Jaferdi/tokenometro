//! Pi and Command Code: reading their sessions (`~/.pi/agent/sessions`, `~/.commandcode/projects`) into the same tables
//! as Claude Code, with src='pi' or 'commandcode'. Command Code writes Pi's format with some names of its own.

use crate::codex::{read_file, skill_file_re, text_of};
use crate::config::App;
use crate::db;
use crate::ingest::{add_to, keep_startup, mark_used, parse_record, part_of, HErr};
use crate::opencode::{dict, flag, num, str_in, Msg, Usage};
use crate::pyfmt::{clen, Obj};
use regex::Regex;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::OnceLock;

/// Command Code keeps other files next to each session.
pub(crate) fn is_session(path: &str) -> bool {
    !path.ends_with(".checkpoints.jsonl") && !path.ends_with(".prompts.jsonl")
}

fn usage(u: &Obj) -> Usage {
    if u.contains_key("inputTokens") {
        let (cr, cw5) = (num(u, "cacheReadTokens"), num(u, "cacheWriteTokens"));
        return Usage {
            // Command Code counts what goes through the cache as input too
            inp: (num(u, "inputTokens") - cr - cw5).max(0),
            cw5,
            cr,
            out: num(u, "outputTokens"),
            usd: u.get("costUsd").and_then(Value::as_f64),
            ..Usage::default()
        };
    }
    let cw1h = num(u, "cacheWrite1h");
    Usage {
        inp: num(u, "input"),
        cw5: (num(u, "cacheWrite") - cw1h).max(0),
        cw1h,
        cr: num(u, "cacheRead"),
        out: num(u, "output"),
        think: num(u, "reasoning"),
        usd: dict(u, "cost").get("total").and_then(Value::as_f64),
    }
}

/// The result of a call goes to the row its call left in `st`.
fn result(
    con: &Connection,
    m: &Msg,
    st: &mut Obj,
    call: Option<&str>,
    content: Option<&Value>,
    failed: bool,
) -> Result<(), String> {
    let calls = st.get_mut("calls").and_then(Value::as_object_mut);
    let tid = calls.zip(call).and_then(|(calls, id)| calls.remove(id));
    match tid.as_ref().and_then(Value::as_str) {
        Some(tid) => m.result(con, tid, &text_of(content), failed),
        None => Ok(()),
    }
}

/// Each skill in the list Pi gives the model: its name and its file.
fn skill_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?m)^ *<skill>\s*<name>([^<]*)</name>\s*<description>[^<]*</description>\s*<location>([^<]*)</location>\s*</skill>\n?",
        )
        .unwrap()
    })
}

/// What a session carries before the conversation comes in its first message: the prompt by sections and the tools.
fn startup(
    con: &Connection,
    src: &str,
    session: &str,
    ts: &str,
    message: &Obj,
    st: &mut Obj,
) -> Result<(), String> {
    let mut tools = Obj::new();
    let added = message.get("toolsAdded").and_then(Value::as_array);
    for tool in added.into_iter().flatten() {
        let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
        add_to(&mut tools, part_of(name), clen(&tool.to_string()) as i64);
    }
    db::exec(
        con,
        "INSERT OR IGNORE INTO shapes(session, ts, system_chars, tools_chars, deferred, parts) SELECT ?1,?2,0,?3,0,?4 \
         WHERE NOT EXISTS (SELECT 1 FROM msgs WHERE session=?1 AND sidechain=0 AND ts<?2)",
        &[
            db::s(session),
            db::s(ts),
            db::i(tools.values().filter_map(Value::as_i64).sum()),
            db::s(&Value::Object(tools).to_string()),
        ],
    )?;

    let mut kinds = Obj::new();
    let whole = clen(&text_of(message.get("content"))) as i64;
    add_to(&mut kinds, "system".into(), whole);
    let sections = dict(message, "sections");
    for (section, text) in sections.iter() {
        let kind = match section.as_str() {
            "skills" => "skills",
            "project_context" => "project_md",
            _ => "system",
        };
        let size = clen(text.as_str().unwrap_or("")) as i64;
        add_to(&mut kinds, kind.into(), size);
    }
    let mut skills = Obj::new();
    // a later change only brings the sections that change
    if let Some(list) = str_in(&sections, "skills") {
        let mut renamed = Obj::new();
        for m in skill_re().captures_iter(list) {
            add_to(&mut skills, m[1].to_string(), clen(&m[0]) as i64);
            let file = m[2].replace('\\', "/");
            let end = file.rmatch_indices('/').nth(1).map_or(0, |(i, _)| i);
            if file[end..] != format!("/{}/SKILL.md", &m[1]) {
                renamed.insert(file[end..].to_string(), json!(m[1]));
            }
        }
        st.insert("skills".into(), Value::Object(renamed));
    }
    for (kind, chars) in kinds {
        let names = (kind == "skills").then(|| std::mem::take(&mut skills));
        let (session, ts) = (db::s(session), db::s(ts));
        let chars = chars.as_i64().unwrap_or(0);
        keep_startup(con, src, session, ts, &kind, chars, names)?;
    }
    Ok(())
}

/// A skill is used by reading its file. `renamed`: the ones that do not have the name of their folder.
fn skills_read(con: &Connection, src: &str, input: &Value, renamed: &Obj) -> Result<(), String> {
    let text = input.to_string().replace(r"\\", "/");
    for m in skill_file_re().captures_iter(&text) {
        mark_used(con, src, "skills", Some(&m[1]))?;
    }
    for (_, name) in renamed.iter().filter(|(file, _)| text.contains(*file)) {
        mark_used(con, src, "skills", name.as_str())?;
    }
    Ok(())
}

/// One entry of a session. `st` carries what earlier ones said: session, folder, model, calls without a result and
/// skills with another name.
fn handle(
    con: &Connection,
    app: &App,
    src: &'static str,
    name: &str,
    d: &Obj,
    st: &mut Obj,
) -> Result<(), HErr> {
    let kind = str_in(d, "type").unwrap_or("");
    let session = str_in(st, "session").unwrap_or(name).to_string();
    match kind {
        "session" => {
            for (key, field) in [("session", "id"), ("cwd", "cwd")] {
                if let Some(v) = str_in(d, field) {
                    st.insert(key.into(), json!(v));
                }
            }
            return Ok(());
        }
        "session_info" => {
            if let Some(title) = str_in(d, "name") {
                db::exec(
                    con,
                    "INSERT OR REPLACE INTO titles VALUES(?,?)",
                    &[db::s(&session), db::s(title)],
                )?;
            }
            return Ok(());
        }
        "model_change" => {
            if let Some(model) = str_in(d, "modelId").or(str_in(d, "model")) {
                st.insert("model".into(), json!(model));
            }
            return Ok(());
        }
        "thinking_level_change" => {
            st.insert("effort".into(), json!(str_in(d, "thinkingLevel")));
            return Ok(());
        }
        _ => {}
    }

    let message = dict(d, "message");
    let content = message.get("content");
    let parts = |types: &[&str]| -> Vec<&Obj> {
        content
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .filter(|p| str_in(p, "type").is_some_and(|t| types.contains(&t)))
            .collect()
    };
    let used = message.get("usage").or(d.get("usage"));
    let used = used
        .and_then(Value::as_object)
        .map(usage)
        .unwrap_or_default();
    let model = str_in(&message, "responseModel")
        .or(str_in(&message, "model"))
        .or(str_in(d, "model"))
        .or(str_in(st, "model"))
        .unwrap_or("?")
        .to_string();
    let ts = str_in(d, "timestamp").unwrap_or("");
    // a fork copies entries with their time, and an old session gets new ids when it is opened again: with the time as
    // its name each one counts once
    let own = |what: &str| format!("{src}:{ts}:{what}");
    let id = own(&used.total().to_string());
    let cwd = str_in(st, "cwd").unwrap_or("").to_string();
    let Some(mut m) = Msg::new(app, src, id, ts, (&session, None), &cwd) else {
        return Err(HErr::Skip);
    };

    match str_in(&message, "role").unwrap_or(kind) {
        "system" if src == "pi" => startup(con, src, &session, ts, &message, st)?,
        "user" => {
            let results = parts(&["tool_result"]);
            for r in &results {
                let failed = flag(r, "is_error");
                result(
                    con,
                    &m,
                    st,
                    str_in(r, "tool_use_id"),
                    r.get("content"),
                    failed,
                )?;
            }
            let text = text_of(content);
            // what `/skill:name` becomes
            let skill = text.strip_prefix("<skill name=\"");
            let skill = skill.and_then(|x| x.split_once('"')).map(|x| x.0);
            mark_used(con, src, "skills", skill)?;
            let chars = clen(&text);
            if results.is_empty() && chars > 0 {
                m.id = own(&chars.to_string());
                m.prompt(con, chars)?;
            }
        }
        "assistant" => {
            // its own is the one it was sent with, after going through a router
            let effort = str_in(&message, "thinkingLevel").or(str_in(st, "effort"));
            m.effort = effort.map(str::to_string);
            m.request(con, &model, &used)?;
            for p in parts(&["toolCall", "tool_use"]) {
                let Some(call) = str_in(p, "id") else {
                    continue;
                };
                let input = p.get("arguments").or(p.get("input"));
                let input = input.unwrap_or(&Value::Null);
                let name = str_in(p, "name").unwrap_or("?");
                m.call(con, &own(call), name, input)?;
                skills_read(con, src, input, &dict(st, "skills"))?;
                if let Value::Object(calls) = st.entry("calls").or_insert_with(|| json!({})) {
                    calls.insert(call.to_string(), json!(own(call)));
                }
            }
            st.insert("model".into(), json!(model));
        }
        "toolResult" => {
            let call = str_in(&message, "toolCallId");
            result(con, &m, st, call, content, flag(&message, "isError"))?;
            // a tool that used a model on its own does not say which. Some models give their calls the same ids in
            // every session
            m.sub = call.map(|c| format!("{c} {ts}"));
            m.request(con, "?", &used)?;
        }
        "compaction" => {
            m.compact(con)?;
            m.request(con, &model, &used)?;
        }
        "branch_summary" | "usage" => {
            m.request(con, &model, &used)?;
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn ingest_file(
    con: &Connection,
    app: &App,
    src: &'static str,
    path: &str,
    off: i64,
    size: i64,
    head: &[u8],
) -> (i64, Option<String>) {
    let name = Path::new(path).file_stem().unwrap_or_default();
    let name = name.to_string_lossy();
    // <date>_<session>.jsonl in Pi
    let dated = name.split_once('_').filter(|_| src == "pi");
    let name = dated.map_or(&*name, |(_, id)| id);
    read_file(con, path, off, size, head, |line, st| {
        match parse_record(line) {
            Some(Value::Object(d)) => handle(con, app, src, name, &d, st),
            _ => Err(HErr::Skip),
        }
    })
}
