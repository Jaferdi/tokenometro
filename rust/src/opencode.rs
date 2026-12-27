//! OpenCode and its fork Kilo Code: reading their SQLite databases (`~/.local/share/opencode`, `~/.local/share/kilo`) into
//! the same tables as Claude Code, with src='opencode' or 'kilo'.

use crate::codex::text_of;
use crate::config::{client_of, App};
use crate::db::{self, SqlArg};
use crate::ingest::input_head;
use crate::paths::join;
use crate::pyfmt::{clen, dumps_ascii, take_chars, Obj};
use crate::timeutil::local;
use regex::Regex;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, UNIX_EPOCH};

const OVERLAP: i64 = 60_000; // ms read again: another process may commit a slightly older change late
const OPEN: i64 = 86_400_000; // ms an unfinished message is waited for

/// Sessions, messages and parts of one version, and the order of its parts.
struct Tables {
    sessions: &'static str,
    messages: &'static str,
    parts: &'static str,
    order: &'static str,
    kind: &'static str,
}

// An upgraded database keeps both, with the same message ids.
const VERSIONS: [Tables; 2] = [
    Tables {
        sessions: "session_v2",
        messages: "session_message",
        parts: "session_part",
        order: "ordinal",
        kind: "type",
    },
    Tables {
        sessions: "session",
        messages: "message",
        parts: "part",
        order: "id",
        kind: "NULL",
    },
];

/// OpenCode, or a fork that keeps its tables.
pub(crate) struct Agent {
    src: &'static str,
    /// The variable that names another database.
    env: &'static str,
    file: &'static str,
    /// How the databases of the other release channels start.
    channels: &'static [&'static str],
}

pub(crate) const OPENCODE: Agent = Agent {
    src: "opencode",
    env: "OPENCODE_DB",
    file: "opencode.db",
    channels: &["opencode-"],
};

// Kilo Code goes on using the database a channel had before it changed the names
pub(crate) const KILO: Agent = Agent {
    src: "kilo",
    env: "KILO_DB",
    file: "kilo.db",
    channels: &["kilo-", "opencode-"],
};

/// Every session is in one SQLite file per release channel, or in the one the agent's variable names.
pub(crate) fn databases(agent: &Agent, dirs: &[String]) -> Vec<String> {
    let name = std::env::var(agent.env).unwrap_or_default();
    let mut found: Vec<String> = Vec::new();
    for dir in dirs {
        if !name.is_empty() {
            found.push(join(dir, &name));
            continue;
        }
        found.push(join(dir, agent.file));
        let mut others: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".db") && agent.channels.iter().any(|c| n.starts_with(c)))
            .map(|n| join(dir, &n))
            .collect();
        others.sort();
        found.extend(others);
    }
    let mut seen = HashSet::new();
    found.retain(|p| Path::new(p).is_file() && seen.insert(p.clone()));
    found
}

/// Changes when the database does. Reading it may leave an empty -wal behind, which must not count as a change.
fn signature(path: &str) -> Value {
    let mut out: Vec<u64> = Vec::new();
    for p in [path.to_string(), format!("{path}-wal")] {
        let (ms, size) = std::fs::metadata(p)
            .ok()
            .filter(|f| f.len() > 0)
            .map(|f| {
                let ms = f
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_millis() as u64);
                (ms, f.len())
            })
            .unwrap_or((0, 0));
        out.extend([ms, size]);
    }
    // two writes close together can leave date and size as they were; SQLite counts each one in the
    // header (without a WAL, where the -wal file is what changes)
    let mut header = [0u8; 28];
    if std::fs::File::open(path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut header))
        .is_ok()
    {
        out.push(u64::from(u32::from_be_bytes([
            header[24], header[25], header[26], header[27],
        ])));
    }
    json!(out)
}

pub(crate) fn dict<'a>(d: &'a Obj, k: &str) -> Cow<'a, Obj> {
    match d.get(k) {
        Some(Value::Object(o)) => Cow::Borrowed(o),
        _ => Cow::Owned(Obj::new()),
    }
}

pub(crate) fn str_in<'a>(d: &'a Obj, k: &str) -> Option<&'a str> {
    d.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

pub(crate) fn flag(d: &Obj, k: &str) -> bool {
    d.get(k).map(crate::pyfmt::py_truthy).unwrap_or(false)
}

pub(crate) fn num(d: &Obj, k: &str) -> i64 {
    d.get(k)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(0)
        .max(0)
}

fn text(r: &Row, i: usize) -> Option<String> {
    match r.get_ref(i) {
        Ok(ValueRef::Text(b) | ValueRef::Blob(b)) => Some(String::from_utf8_lossy(b).into_owned()),
        _ => None,
    }
}

fn int(r: &Row, i: usize) -> Option<i64> {
    match r.get_ref(i) {
        Ok(ValueRef::Integer(n)) => Some(n),
        _ => None,
    }
}

fn object(r: &Row, i: usize) -> Obj {
    match text(r, i).map(|s| serde_json::from_str(&s)) {
        Some(Ok(Value::Object(o))) => o,
        _ => Obj::new(),
    }
}

/// What a request used. Each token is in one count only, except `think`, which is part of `out`.
#[derive(Default)]
pub(crate) struct Usage {
    pub inp: i64,
    pub cw5: i64,
    pub cw1h: i64,
    pub cr: i64,
    pub out: i64,
    pub think: i64,
    /// What the agent says it cost.
    pub usd: Option<f64>,
}

impl Usage {
    pub(crate) fn total(&self) -> i64 {
        self.inp + self.cw5 + self.cw1h + self.cr + self.out
    }
}

/// Where and when a message belongs, and the rows that come out of it. `sub`: its own session, when that one is a subagent.
pub(crate) struct Msg {
    src: &'static str,
    pub id: String,
    ts: String,
    day: String,
    hour: i64,
    session: String,
    pub sub: Option<String>,
    /// How hard the model was asked to think, as the agent calls it.
    pub effort: Option<String>,
    cwd: String,
    client: String,
}

impl Msg {
    /// None if `ts` is not a date.
    pub(crate) fn new(
        app: &App,
        src: &'static str,
        id: String,
        ts: &str,
        (session, sub): (&str, Option<&str>),
        cwd: &str,
    ) -> Option<Msg> {
        let lt = local(&json!(ts))?;
        Some(Msg {
            src,
            id,
            ts: ts.to_string(),
            day: lt.format("%Y-%m-%d").to_string(),
            hour: chrono::Timelike::hour(&lt) as i64,
            session: session.to_string(),
            sub: sub.map(str::to_string),
            effort: None,
            cwd: cwd.to_string(),
            client: client_of(app, cwd),
        })
    }

    fn sidechain(&self) -> SqlArg {
        db::i(self.sub.is_some() as i64)
    }

    /// One model request. False when it has no tokens (not finished yet, or it failed).
    pub(crate) fn request(&self, con: &Connection, model: &str, u: &Usage) -> Result<bool, String> {
        if u.total() == 0 {
            return Ok(false);
        }
        // with a subscription, or a price it does not know, the agent writes zero too: that only says "free" of a model
        // with that name
        let name = model.to_lowercase();
        let free = [":free", "-free", "/free"]
            .iter()
            .any(|x| name.ends_with(x));
        let usd = u.usd.filter(|c| *c > 0.0 || free);
        let mut model = model.to_string();
        if model.contains("claude") {
            // some providers write claude-opus-4.5: with dashes it finds its price
            static RE: OnceLock<Regex> = OnceLock::new();
            model = RE
                .get_or_init(|| Regex::new(r"([0-9])\.([0-9])").unwrap())
                .replace_all(&model, "${1}-${2}")
                .into_owned();
        }
        // a row from before `usd` or `effort` existed gets them when its database is read again
        db::exec(
            con,
            "INSERT INTO msgs(id, ts, day, hour, session, project, client, model, sidechain, agent, inp, cw5, cw1h, cr, \
             out, think, web, branch, miss, src, usd, effort) \
             VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,0,NULL,NULL,?,?,?) \
             ON CONFLICT(id) DO UPDATE SET usd=excluded.usd, effort=excluded.effort",
            &[
                db::s(&self.id),
                db::s(&self.ts),
                db::s(&self.day),
                db::i(self.hour),
                db::s(&self.session),
                db::s(&self.cwd),
                db::s(&self.client),
                db::s(&model),
                self.sidechain(),
                self.sub.as_deref().map_or(SqlArg::Null, db::s),
                db::i(u.inp),
                db::i(u.cw5),
                db::i(u.cw1h),
                db::i(u.cr),
                db::i(u.out),
                db::i(u.think),
                db::s(self.src),
                usd.map_or(SqlArg::Null, db::f),
                self.effort.as_deref().map_or(SqlArg::Null, db::s),
            ],
        )?;
        Ok(true)
    }

    pub(crate) fn prompt(&self, con: &Connection, chars: usize) -> Result<(), String> {
        db::exec(
            con,
            "INSERT OR IGNORE INTO prompts(uuid, day, session, client, chars, src) VALUES(?,?,?,?,?,?)",
            &[
                db::s(&self.id),
                db::s(&self.day),
                db::s(&self.session),
                db::s(&self.client),
                db::i(chars as i64),
                db::s(self.src),
            ],
        )
        .map(|_| ())
    }

    /// A tool call of this message. `tid`: the same one its `result` will come with.
    pub(crate) fn call(
        &self,
        con: &Connection,
        tid: &str,
        name: &str,
        input: &Value,
    ) -> Result<(), String> {
        db::exec(
            con,
            "INSERT OR IGNORE INTO tools(id,msg_id,day,session,client,name,sidechain,input_head,src) VALUES(?,?,?,?,?,?,?,?,?)",
            &[
                db::s(tid),
                db::s(&self.id),
                db::s(&self.day),
                db::s(&self.session),
                db::s(&self.client),
                db::s(name),
                self.sidechain(),
                db::s(&input_head(&json!(name), input)),
                db::s(self.src),
            ],
        )
        .map(|_| ())
    }

    pub(crate) fn result(
        &self,
        con: &Connection,
        tid: &str,
        text: &str,
        failed: bool,
    ) -> Result<(), String> {
        db::exec(
            con,
            "UPDATE tools SET result_chars=?, is_error=? WHERE id=? AND src=?",
            &[
                db::i(clen(text) as i64),
                db::i(failed as i64),
                db::s(tid),
                db::s(self.src),
            ],
        )
        .map(|_| ())
    }

    pub(crate) fn compact(&self, con: &Connection) -> Result<(), String> {
        db::exec(
            con,
            "INSERT OR IGNORE INTO compacts(uuid, day, session) VALUES(?,?,?)",
            &[db::s(&self.id), db::s(&self.day), db::s(&self.session)],
        )
        .map(|_| ())
    }
}

/// The request behind a stored message. Input, output, reasoning and cache are separate counts here; reasoning is
/// billed as output.
fn tokens(con: &Connection, m: &Msg, data: &Obj, model: Option<&str>) -> Result<bool, String> {
    let t = dict(data, "tokens");
    let cache = dict(&t, "cache");
    let model = model.unwrap_or("?");
    let think = num(&t, "reasoning");
    m.request(
        con,
        model,
        &Usage {
            inp: num(&t, "input"),
            cw5: num(&cache, "write"),
            cr: num(&cache, "read"),
            out: num(&t, "output") + think,
            think,
            usd: data.get("cost").and_then(Value::as_f64),
            ..Usage::default()
        },
    )
}

/// One tool call of an assistant message. False while its result is still to come.
fn tool(con: &Connection, m: &Msg, part: &Obj) -> Result<bool, String> {
    let state = dict(part, "state");
    let status = str_in(&state, "status").unwrap_or("");
    let call = str_in(part, "callID").or(str_in(part, "id"));
    let name = str_in(part, "tool").or(str_in(part, "name")).unwrap_or("?");
    let Some(call) = call.filter(|_| status != "streaming" && status != "pending") else {
        return Ok(false);
    };
    let tid = format!("{}:{}:{call}", m.src, m.id);
    let input = Value::Object(dict(&state, "input").into_owned());
    m.call(con, &tid, name, &input)?;
    if status != "completed" && status != "error" {
        return Ok(false);
    }
    let err = match state.get("error") {
        Some(Value::Object(o)) => o.get("message"),
        e => e,
    };
    // a command that ran and failed is "completed" too: only its exit code says so
    let code = dict(&state, "metadata").get("exit").and_then(Value::as_i64);
    let failed = status == "error" || code.is_some_and(|c| c != 0);
    let result = [state.get("content"), state.get("output"), err]
        .into_iter()
        .map(text_of)
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    m.result(con, &tid, &result, failed)?;
    Ok(true)
}

/// One stored message, with its parts. True when nothing more is expected of it.
fn message(
    con: &Connection,
    m: &Msg,
    kind: &str,
    data: &Obj,
    parts: &[Obj],
) -> Result<bool, String> {
    let is = |p: &Obj, t: &str| str_in(p, "type") == Some(t);
    let model = dict(data, "model");
    let model = str_in(&model, "id");
    match kind {
        "user" => {
            if m.sub.is_some() {
                return Ok(true);
            }
            if parts.iter().any(|p| is(p, "compaction")) {
                m.compact(con)?; // how version 1 marks a compaction
                return Ok(true);
            }
            let typed = |p: &&Obj| is(p, "text") && !flag(p, "synthetic") && !flag(p, "ignored");
            let chars = clen(&text_of(data.get("text")))
                + parts
                    .iter()
                    .filter(typed)
                    .map(|p| clen(&text_of(p.get("text"))))
                    .sum::<usize>();
            if chars > 0 {
                m.prompt(con, chars)?;
            }
            Ok(true)
        }
        "compaction" => {
            let status = str_in(data, "status");
            if status == Some("running") {
                return Ok(false);
            }
            if status != Some("failed") && m.sub.is_none() {
                m.compact(con)?;
            }
            tokens(con, m, data, model)?;
            Ok(true)
        }
        "assistant" => {
            let mut done = tokens(con, m, data, model.or(str_in(data, "modelID")))?;
            done = done || flag(&dict(data, "time"), "completed");
            let inline = data.get("content").and_then(Value::as_array);
            let inline = inline.into_iter().flatten().filter_map(Value::as_object);
            for p in parts.iter().chain(inline).filter(|p| is(p, "tool")) {
                done = tool(con, m, p)? && done;
            }
            Ok(done)
        }
        _ => Ok(true),
    }
}

struct Session {
    root: String,
    sub: Option<String>,
    cwd: String,
    created: i64,
}

/// Session id -> the session it belongs to, itself if it is a subagent, its folder and when it was created.
fn sessions(
    con: &Connection,
    src: &Connection,
    table: &str,
) -> Result<HashMap<String, Session>, String> {
    let mut stmt = src
        .prepare(&format!(
            "SELECT id, parent_id, directory, title, time_created FROM {table}"
        ))
        .map_err(db::err_str)?;
    let mut found = stmt.query([]).map_err(db::err_str)?;
    let mut parents: HashMap<String, Option<String>> = HashMap::new();
    let mut rest = Vec::new();
    while let Some(r) = found.next().map_err(db::err_str)? {
        let Some(id) = text(r, 0) else {
            continue;
        };
        let parent = text(r, 1).filter(|p| !p.is_empty());
        // a task from Kilo Code's old extension has its whole first prompt as the title
        let title = text(r, 3).unwrap_or_default();
        let title = take_chars(title.trim().lines().next().unwrap_or(""), 100);
        if !title.is_empty() && parent.is_none() {
            db::exec(
                con,
                "INSERT OR REPLACE INTO titles VALUES(?,?)",
                &[db::s(&id), db::s(&title)],
            )?;
        }
        parents.insert(id.clone(), parent);
        rest.push((id, text(r, 2).unwrap_or_default(), int(r, 4).unwrap_or(0)));
    }
    let mut out = HashMap::new();
    for (id, cwd, created) in rest {
        let mut root = &id;
        let mut seen = HashSet::from([root]);
        while let Some(Some(parent)) = parents.get(root) {
            if !seen.insert(parent) {
                break;
            }
            root = parent;
        }
        let sub = parents[&id].is_some().then(|| id.clone());
        let root = root.clone();
        out.insert(
            id,
            Session {
                root,
                sub,
                cwd,
                created,
            },
        );
    }
    Ok(out)
}

/// New and changed messages of one version's tables. `st`: last row and latest change seen, and unfinished messages.
fn read(
    con: &Connection,
    app: &App,
    agent: &Agent,
    src: &Connection,
    t: &Tables,
    has_parts: bool,
    st: &mut Obj,
) -> Result<i64, String> {
    let info = sessions(con, src, t.sessions)?;
    let num = |k: &str| st.get(k).and_then(Value::as_i64).unwrap_or(0);
    let (mut last, mut mark) = (num("last"), num("mark"));
    let top: Option<i64> = src
        .query_row(&format!("SELECT MAX(rowid) FROM {}", t.messages), [], |r| {
            r.get(0)
        })
        .map_err(db::err_str)?;
    if top.unwrap_or(0) < last {
        (last, mark) = (0, 0); // VACUUM renumbers the rows
    }
    let mut waiting: BTreeSet<String> = st
        .get("open")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let mut still: Vec<(String, i64)> = Vec::new();
    let (mut n, mut new_last, mut new_mark) = (0i64, last, mark);
    let mut parts_stmt = if has_parts {
        let sql = format!(
            "SELECT data FROM {} WHERE message_id=? ORDER BY {}",
            t.parts, t.order
        );
        Some(src.prepare(&sql).map_err(db::err_str)?)
    } else {
        None
    };

    let mut handle = |r: &Row| -> Result<String, String> {
        let mid = text(r, 1).unwrap_or_default();
        let created = int(r, 4).unwrap_or(0);
        new_last = new_last.max(int(r, 0).unwrap_or(0));
        new_mark = new_mark.max(int(r, 5).unwrap_or(0));
        // what Kilo Code brings from its old extension comes without tokens: the prompts alone would mislead
        if mid.starts_with("msg_migrated_") {
            return Ok(mid);
        }
        let Some(s) = text(r, 2).and_then(|sid| info.get(&sid)) else {
            return Ok(mid);
        };
        // a fork starts with copies of its parent's messages, already counted there
        if created <= 0 || created >= 4_102_444_800_000 || created < s.created {
            return Ok(mid);
        }
        let Some(utc) = chrono::DateTime::from_timestamp_millis(created) else {
            return Ok(mid);
        };
        let ts = utc.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        let own = (s.root.as_str(), s.sub.as_deref());
        let Some(mut m) = Msg::new(app, agent.src, mid.clone(), &ts, own, &s.cwd) else {
            return Ok(mid);
        };
        let data = object(r, 6);
        let mut parts = Vec::new();
        if let Some(stmt) = parts_stmt.as_mut() {
            let mut found = stmt.query([&mid]).map_err(db::err_str)?;
            while let Some(p) = found.next().map_err(db::err_str)? {
                parts.push(object(p, 0));
            }
        }
        let typ = text(r, 3);
        let kind = typ.as_deref().or(str_in(&data, "role")).unwrap_or("");
        // since version 2 it goes with the model
        let model = dict(&data, "model");
        let effort = str_in(&model, "variant").or(str_in(&data, "variant"));
        m.effort = effort.map(str::to_string);
        if !message(con, &m, kind, &data, &parts)? {
            still.push((mid.clone(), created));
        }
        n += 1;
        Ok(mid)
    };

    let cols = format!(
        "SELECT rowid, id, session_id, {}, time_created, time_updated, data FROM {}",
        t.kind, t.messages
    );
    let mut stmt = src
        .prepare(&format!("{cols} WHERE rowid > ? OR time_updated >= ?"))
        .map_err(db::err_str)?;
    let mut rows = stmt.query([last, mark - OVERLAP]).map_err(db::err_str)?;
    while let Some(r) = rows.next().map_err(db::err_str)? {
        waiting.remove(&handle(r)?);
    }
    let mut one = src
        .prepare(&format!("{cols} WHERE id = ?"))
        .map_err(db::err_str)?;
    for mid in &waiting {
        let mut rows = one.query([mid]).map_err(db::err_str)?;
        while let Some(r) = rows.next().map_err(db::err_str)? {
            handle(r)?;
        }
    }
    let open: BTreeSet<String> = still
        .into_iter()
        .filter(|(_, created)| *created > new_mark - OPEN)
        .map(|(mid, _)| mid)
        .collect();
    st.insert("last".into(), json!(new_last));
    st.insert("mark".into(), json!(new_mark));
    st.insert("open".into(), json!(open));
    Ok(n)
}

pub(crate) fn ingest_db(
    con: &Connection,
    app: &App,
    agent: &Agent,
    path: &str,
) -> (i64, Option<String>) {
    match read_db(con, app, agent, path) {
        Ok(n) => (n, None),
        Err(e) => {
            let _ = con.execute_batch("ROLLBACK");
            (0, Some(e))
        }
    }
}

fn read_db(con: &Connection, app: &App, agent: &Agent, path: &str) -> Result<i64, String> {
    let state: Option<Option<String>> = con
        .query_row("SELECT state FROM codex_files WHERE path=?", [path], |r| {
            r.get(0)
        })
        .optional()
        .map_err(db::err_str)?;
    let mut st = match state.flatten().map(|s| serde_json::from_str(&s)) {
        Some(Ok(Value::Object(o))) => o,
        _ => Obj::new(),
    };
    let sig = signature(path); // before reading: what is written meanwhile is left for the next time
    if st.get("sig") == Some(&sig) {
        return Ok(0);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let src = Connection::open_with_flags(path, flags).map_err(db::err_str)?;
    src.busy_timeout(Duration::from_secs(5))
        .map_err(db::err_str)?;
    src.execute_batch("BEGIN").map_err(db::err_str)?;
    let names: HashSet<String> = src
        .prepare("SELECT name FROM sqlite_master WHERE type='table'")
        .and_then(|mut q| q.query_map([], |r| r.get(0))?.collect())
        .map_err(db::err_str)?;
    db::exec_batch(con, "BEGIN")?;
    let mut n = 0;
    for t in &VERSIONS {
        if names.contains(t.sessions) && names.contains(t.messages) {
            let mut own = match st.get(t.messages) {
                Some(Value::Object(o)) => o.clone(),
                _ => Obj::new(),
            };
            let has_parts = names.contains(t.parts);
            n += read(con, app, agent, &src, t, has_parts, &mut own)?;
            st.insert(t.messages.into(), Value::Object(own));
        }
    }
    st.insert("sig".into(), sig);
    db::exec(
        con,
        "INSERT OR REPLACE INTO codex_files VALUES(?,?)",
        &[db::s(path), db::s(&dumps_ascii(&Value::Object(st)))],
    )?;
    db::exec_batch(con, "COMMIT")?;
    Ok(n)
}
