//! Pi and Command Code: reading their sessions (`~/.pi/agent/sessions`, `~/.commandcode/projects`) into the same tables
//! as Claude Code, with src='pi' or 'commandcode'. Command Code writes Pi's format with some names of its own.

use crate::codex::{read_file, text_of};
use crate::config::App;
use crate::db;
use crate::ingest::{parse_record, HErr};
use crate::opencode::{dict, flag, num, str_in, Msg, Usage};
use crate::pyfmt::{clen, Obj};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::Path;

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

/// One entry of a session. `st` carries what earlier ones said: session, folder, model and calls without a result.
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
            let chars = clen(&text);
            if results.is_empty() && chars > 0 {
                m.id = own(&chars.to_string());
                m.prompt(con, chars)?;
            }
        }
        "assistant" => {
            m.request(con, &model, &used)?;
            for p in parts(&["toolCall", "tool_use"]) {
                let Some(call) = str_in(p, "id") else {
                    continue;
                };
                let input = p.get("arguments").or(p.get("input"));
                let input = input.unwrap_or(&Value::Null);
                let name = str_in(p, "name").unwrap_or("?");
                m.call(con, &own(call), name, input)?;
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
