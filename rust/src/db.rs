//! SQLite connection, schema, migrations and the q() helper.

use crate::config::App;
use crate::pyfmt::{val_i, val_s, Obj};
use rusqlite::types::{Assign, ToSql, ValueRef};
use rusqlite::{params_from_iter, Connection};
use serde_json::Value;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Number of times the schema DDL has actually run (exposed for the schema-cache test).
#[doc(hidden)]
pub static ENSURE_SCHEMA_CALLS: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Debug)]
pub enum SqlArg {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl ToSql for SqlArg {
    fn to_sql(&self, a: Assign) -> rusqlite::Result<()> {
        match self {
            SqlArg::Null => a.assign_null(),
            SqlArg::Int(i) => a.assign_int(*i),
            SqlArg::Real(f) => a.assign_real(*f),
            SqlArg::Text(s) => a.assign_transient_text(s),
            SqlArg::Blob(b) => a.assign_transient_blob(b),
        }
    }
}

pub fn s(x: &str) -> SqlArg {
    SqlArg::Text(x.to_string())
}

pub fn i(x: i64) -> SqlArg {
    SqlArg::Int(x)
}

pub fn f(x: f64) -> SqlArg {
    SqlArg::Real(x)
}

pub fn n() -> SqlArg {
    SqlArg::Null
}

pub fn b(x: &[u8]) -> SqlArg {
    SqlArg::Blob(x.to_vec())
}

/// Bind a JSON value the way sqlite3 binds the equivalent Python object.
pub fn from_json(v: &Value) -> SqlArg {
    match v {
        Value::Null => SqlArg::Null,
        Value::Bool(x) => SqlArg::Int(if *x { 1 } else { 0 }),
        Value::Number(num) => {
            if let Some(iv) = num.as_i64() {
                SqlArg::Int(iv)
            } else if let Some(u) = num.as_u64() {
                SqlArg::Int(u as i64)
            } else {
                SqlArg::Real(num.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(x) => SqlArg::Text(x.clone()),
        // sqlite3 raises InterfaceError for lists/dicts, which is a sqlite error for _ingest_file.
        Value::Array(_) | Value::Object(_) => SqlArg::Text(crate::pyfmt::dumps_ascii(v)),
    }
}

pub fn err_str(e: impl std::fmt::Display) -> String {
    let s = e.to_string();
    if s.is_empty() {
        "sqlite error".to_string()
    } else {
        s
    }
}

pub fn exec(con: &Connection, sql: &str, args: &[SqlArg]) -> Result<usize, String> {
    con.execute(sql, params_from_iter(args.iter()))
        .map_err(err_str)
}

pub fn exec_batch(con: &Connection, sql: &str) -> Result<(), String> {
    con.execute_batch(sql).map_err(err_str)
}

pub fn models(con: &Connection) -> Result<Vec<String>, String> {
    Ok(q(
        con,
        "SELECT DISTINCT model FROM msgs WHERE model IS NOT NULL",
        &[],
    )?
    .iter()
    .filter_map(|r| r.get("model").and_then(Value::as_str).map(str::to_string))
    .collect())
}

/// Characters per token of the Claude model in use now, to estimate sizes recorded in characters.
pub fn chars_per_token(con: &Connection) -> Result<f64, String> {
    let rows = q(
        con,
        "SELECT model FROM msgs WHERE src='claude' AND sidechain=0 ORDER BY day DESC, ts DESC LIMIT 1",
        &[],
    )?;
    let model = rows
        .first()
        .and_then(|r| r.get("model"))
        .and_then(Value::as_str);
    Ok(model.map_or(2.5, crate::prices::chars_per_token))
}

pub fn q(con: &Connection, sql: &str, args: &[SqlArg]) -> Result<Vec<Obj>, String> {
    // the prices make many of these long, and some are repeated for each window or session
    let mut stmt = con.prepare_cached(sql).map_err(err_str)?;
    let cols: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
    let mut rows = stmt.query(params_from_iter(args.iter())).map_err(|e| {
        format!(
            "{} [SQL: {}]",
            err_str(e),
            sql.chars().take(300).collect::<String>()
        )
    })?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(err_str)? {
        let mut m = Obj::new();
        for (idx, name) in cols.iter().enumerate() {
            let v = match row.get_ref(idx).map_err(err_str)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(x) => val_i(x),
                ValueRef::Real(x) => crate::pyfmt::val_f(x),
                ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
                ValueRef::Blob(t) => {
                    // Python returns bytes; no consumer of q() needs a blob, keep it as text for safety.
                    Value::String(String::from_utf8_lossy(t).into_owned())
                }
            };
            m.insert(name.clone(), v);
        }
        out.push(m);
    }
    Ok(out)
}

/// One scalar value (first column of the first row) if with a plain query; helper for internal SQL.
pub fn q_first_i(con: &Connection, sql: &str, args: &[SqlArg]) -> Result<Option<i64>, String> {
    let rows = q(con, sql, args)?;
    Ok(rows
        .first()
        .and_then(|r| r.values().next())
        .and_then(|v| v.as_i64()))
}

fn table_columns(con: &Connection, table: &str) -> Result<Vec<String>, String> {
    let rows = q(con, &format!("PRAGMA table_info({})", table), &[])?;
    Ok(rows
        .iter()
        .map(|r| {
            r.get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        })
        .collect())
}

pub fn timestamp_utc_ms() -> String {
    let now = chrono::Utc::now();
    now.format("%Y-%m-%dT%H:%M:%S.000Z").to_string()
}

pub fn seen_since(con: &Connection, key: &str, on: bool) -> Result<Option<String>, String> {
    if !on {
        exec(con, "DELETE FROM seen WHERE key=?", &[s(key)])?;
        return Ok(None);
    }
    let now = timestamp_utc_ms();
    exec(
        con,
        "INSERT OR IGNORE INTO seen(key, ts) VALUES (?, ?)",
        &[s(key), s(&now)],
    )?;
    let rows = q(con, "SELECT ts FROM seen WHERE key=?", &[s(key)])?;
    Ok(rows
        .first()
        .and_then(|r| r.get("ts"))
        .and_then(|v| v.as_str())
        .map(|x| x.to_string()))
}

pub fn _ensure_schema(con: &Connection) -> Result<(), String> {
    ENSURE_SCHEMA_CALLS.fetch_add(1, Ordering::SeqCst);
    let _: String = con
        .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
        .map_err(err_str)?;
    // two processes migrating at once would both add the same column: one waits for the other
    con.execute_batch("BEGIN IMMEDIATE").map_err(err_str)?;
    let done = migrate(con).and_then(|_| con.execute_batch("COMMIT").map_err(err_str));
    if done.is_err() {
        let _ = con.execute_batch("ROLLBACK");
    }
    done
}

fn migrate(con: &Connection) -> Result<(), String> {
    con.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS files(path TEXT PRIMARY KEY, offset INTEGER, size INTEGER);
        CREATE TABLE IF NOT EXISTS msgs(id TEXT PRIMARY KEY, ts TEXT, day TEXT, hour INTEGER,
          session TEXT, project TEXT, client TEXT, model TEXT, sidechain INTEGER, agent TEXT,
          inp INTEGER, cw5 INTEGER, cw1h INTEGER, cr INTEGER, out INTEGER, think INTEGER, web INTEGER);
        CREATE TABLE IF NOT EXISTS tools(id TEXT PRIMARY KEY, msg_id TEXT, day TEXT, session TEXT,
          client TEXT, name TEXT, sidechain INTEGER, result_chars INTEGER DEFAULT 0, is_error INTEGER DEFAULT 0);
        CREATE TABLE IF NOT EXISTS prompts(uuid TEXT PRIMARY KEY, day TEXT, session TEXT, client TEXT, chars INTEGER);
        CREATE TABLE IF NOT EXISTS titles(session TEXT PRIMARY KEY, title TEXT);
        CREATE TABLE IF NOT EXISTS compacts(uuid TEXT PRIMARY KEY, day TEXT, session TEXT);
        CREATE TABLE IF NOT EXISTS plan_hist(at TEXT, kind TEXT, pct REAL, cost REAL, PRIMARY KEY(at, kind));
        CREATE TABLE IF NOT EXISTS recs_hist(day TEXT, id TEXT, status TEXT, impact REAL, metric REAL, PRIMARY KEY(day, id));
        DROP INDEX IF EXISTS i_msgs_day;
        CREATE INDEX IF NOT EXISTS i_msgs_day_side ON msgs(day, sidechain);
        CREATE INDEX IF NOT EXISTS i_msgs_session ON msgs(session);
        CREATE INDEX IF NOT EXISTS i_tools_day ON tools(day);
        CREATE INDEX IF NOT EXISTS i_tools_session ON tools(session);
        CREATE INDEX IF NOT EXISTS i_msgs_agent ON msgs(agent);
        CREATE INDEX IF NOT EXISTS i_prompts_session ON prompts(session);
        "#,
    )
    .map_err(err_str)?;
    if !table_columns(con, "tools")?
        .iter()
        .any(|c| c == "input_head")
    {
        con.execute("ALTER TABLE tools ADD COLUMN input_head TEXT", [])
            .map_err(err_str)?;
    }
    if !table_columns(con, "files")?.iter().any(|c| c == "head") {
        con.execute("ALTER TABLE files ADD COLUMN head BLOB", [])
            .map_err(err_str)?;
    }
    con.execute_batch(
        "CREATE TABLE IF NOT EXISTS shapes(session TEXT PRIMARY KEY, ts TEXT, system_chars INTEGER,
        tools_chars INTEGER, deferred INTEGER, parts TEXT)",
    )
    .map_err(err_str)?;
    if !table_columns(con, "msgs")?.iter().any(|c| c == "branch") {
        con.execute("ALTER TABLE msgs ADD COLUMN branch TEXT", [])
            .map_err(err_str)?;
        con.execute("UPDATE files SET offset=0", [])
            .map_err(err_str)?; // read the history again to fill the branch and the request shapes
    }
    if !table_columns(con, "msgs")?.iter().any(|c| c == "miss") {
        con.execute("ALTER TABLE msgs ADD COLUMN miss TEXT", [])
            .map_err(err_str)?;
        con.execute("UPDATE files SET offset=0", [])
            .map_err(err_str)?;
    }
    for tb in ["msgs", "tools", "prompts"] {
        if !table_columns(con, tb)?.iter().any(|c| c == "src") {
            // which agent wrote it
            con.execute(
                &format!("ALTER TABLE {tb} ADD COLUMN src TEXT NOT NULL DEFAULT 'claude'"),
                [],
            )
            .map_err(err_str)?;
        }
    }
    if !table_columns(con, "compacts")?
        .iter()
        .any(|c| c == "sidechain")
    {
        con.execute(
            "ALTER TABLE compacts ADD COLUMN sidechain INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(err_str)?;
    }
    if !table_columns(con, "compacts")?.iter().any(|c| c == "ts") {
        con.execute("ALTER TABLE compacts ADD COLUMN ts TEXT", [])
            .map_err(err_str)?;
    }
    if !table_columns(con, "recs_hist")?
        .iter()
        .any(|c| c == "title")
    {
        con.execute("ALTER TABLE recs_hist ADD COLUMN title TEXT", [])
            .map_err(err_str)?;
    }
    // full path of the file a tool touched: input_head is cut, and two long paths looked like one
    if !table_columns(con, "tools")?.iter().any(|c| c == "file") {
        con.execute_batch("ALTER TABLE tools ADD COLUMN file TEXT; UPDATE files SET offset=0")
            .map_err(err_str)?;
    }
    if !table_columns(con, "files")?.iter().any(|c| c == "tail") {
        con.execute("ALTER TABLE files ADD COLUMN tail BLOB", [])
            .map_err(err_str)?;
    }
    con.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS commands(uuid TEXT PRIMARY KEY, day TEXT, session TEXT, client TEXT, chars INTEGER);
        CREATE TABLE IF NOT EXISTS agents(agent TEXT, session TEXT, meta TEXT, PRIMARY KEY(agent, session));
        DROP INDEX IF EXISTS i_msgs_src;
        CREATE INDEX IF NOT EXISTS i_msgs_model ON msgs(model);
        CREATE TABLE IF NOT EXISTS codex_files(path TEXT PRIMARY KEY, state TEXT);
        CREATE TABLE IF NOT EXISTS applied(id TEXT PRIMARY KEY, at TEXT, day TEXT, prev TEXT, backup TEXT);
        CREATE TABLE IF NOT EXISTS closed_savings(id TEXT, day TEXT, total REAL);
        CREATE TABLE IF NOT EXISTS seen(key TEXT PRIMARY KEY, ts TEXT);
        CREATE TABLE IF NOT EXISTS dismissed(id TEXT PRIMARY KEY, day TEXT, impact REAL);
        CREATE TABLE IF NOT EXISTS prefs(key TEXT PRIMARY KEY, value TEXT);
        CREATE TABLE IF NOT EXISTS auto_applied(id TEXT PRIMARY KEY, day TEXT, verdict TEXT);
        "#,
    )
    .map_err(err_str)?;
    // what each session carries before its first answer, and every skill or agent ever called. Of the
    // transcripts that are gone only the calls to a tool were kept, not what was typed as /name
    if table_columns(con, "startup")?.is_empty() {
        con.execute_batch(
            r#"
            CREATE TABLE startup(session TEXT, kind TEXT, src TEXT, ts TEXT, chars INTEGER, names TEXT,
              PRIMARY KEY(session, kind));
            CREATE TABLE used(src TEXT, kind TEXT, name TEXT, PRIMARY KEY(src, kind, name));
            INSERT OR IGNORE INTO used
              SELECT src, 'skills', input_head FROM tools WHERE name='Skill' AND input_head<>'';
            INSERT OR IGNORE INTO used SELECT 'claude', 'agents', type FROM
              (SELECT CASE WHEN json_valid(meta) THEN json_extract(meta, '$.agentType') END type FROM agents)
              WHERE type IS NOT NULL;
            UPDATE files SET offset=0;
            "#,
        )
        .map_err(err_str)?;
    }
    if !table_columns(con, "applied")?
        .iter()
        .any(|c| c == "settings")
    {
        con.execute("ALTER TABLE applied ADD COLUMN settings TEXT", [])
            .map_err(err_str)?;
    }
    if !table_columns(con, "plan_hist")?
        .iter()
        .any(|c| c == "start")
    {
        con.execute("ALTER TABLE plan_hist ADD COLUMN start TEXT", [])
            .map_err(err_str)?;
    }
    if !table_columns(con, "msgs")?.iter().any(|c| c == "usd") {
        // the cost the agent itself wrote down. OpenCode always had it: its databases are read again
        con.execute_batch(
            "ALTER TABLE msgs ADD COLUMN usd REAL; DELETE FROM codex_files WHERE state LIKE '%\"sig\"%'",
        )
        .map_err(err_str)?;
    }
    if !table_columns(con, "msgs")?.iter().any(|c| c == "effort") {
        // how hard the model was asked to think and the program the session was opened from: both are in the logs
        con.execute_batch(
            "ALTER TABLE msgs ADD COLUMN effort TEXT; ALTER TABLE msgs ADD COLUMN origin TEXT;
             UPDATE files SET offset=0; DELETE FROM codex_files WHERE state LIKE '%\"sig\"%'",
        )
        .map_err(err_str)?;
    }
    // the limits of the plan of Codex are in sessions that were already read, and so are the messages Claude Code refused
    for (index, sql) in [
        (
            "i_plan_hist_kind",
            "CREATE INDEX i_plan_hist_kind ON plan_hist(kind, at);
             UPDATE files SET offset=0 WHERE path LIKE '%rollout-%.jsonl'",
        ),
        (
            "i_plan_hist_full",
            "CREATE INDEX i_plan_hist_full ON plan_hist(at) WHERE pct >= 100;
             UPDATE files SET offset=0 WHERE path NOT LIKE '%rollout-%.jsonl'",
        ),
    ] {
        let done: bool = con
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name=?",
                [index],
                |r| r.get(0),
            )
            .map_err(err_str)?;
        if !done {
            con.execute_batch(sql).map_err(err_str)?;
        }
    }
    remask(con)?;
    Ok(())
}

/// Bumped when the masking learns new secrets: what is already stored is masked again, once.
const MASK_VERSION: i64 = 1;

fn remask(con: &Connection) -> Result<(), String> {
    let done: i64 = con
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(err_str)?;
    if done >= MASK_VERSION {
        return Ok(());
    }
    let mut changed: Vec<(i64, String)> = Vec::new();
    {
        let mut read = con
            .prepare("SELECT rowid, input_head FROM tools WHERE input_head IS NOT NULL")
            .map_err(err_str)?;
        let rows = read
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(err_str)?;
        for (id, head) in rows.flatten() {
            let masked = crate::ingest::mask(&head);
            if masked != head {
                changed.push((id, masked));
            }
        }
    }
    for (id, head) in changed {
        con.execute(
            "UPDATE tools SET input_head=?1 WHERE rowid=?2",
            rusqlite::params![head, id],
        )
        .map_err(err_str)?;
    }
    con.execute_batch(&format!("PRAGMA user_version={MASK_VERSION}"))
        .map_err(err_str)
}

/// The database holds pieces of commands, paths and titles: only its user may read it.
#[cfg(unix)]
fn make_private(db: &str) {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let _ = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(db);
    for f in [db.to_string(), format!("{db}-wal"), format!("{db}-shm")] {
        let _ = std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o600));
    }
    let data = crate::paths::data_dir();
    if std::path::Path::new(db).parent() == Some(std::path::Path::new(&data)) {
        let _ = std::fs::set_permissions(data, std::fs::Permissions::from_mode(0o700));
    }
}

pub fn connect(app: &App) -> Result<Connection, String> {
    #[cfg(unix)]
    make_private(&app.paths.db);
    let con = Connection::open(&app.paths.db).map_err(err_str)?;
    con.busy_timeout(Duration::from_secs(30)).map_err(err_str)?;
    if crate::demo::is_demo() {
        // one commit per file: not waiting for the disk halves the demo's ingest, and its database is
        // thrown away anyway
        con.execute_batch("PRAGMA synchronous=OFF")
            .map_err(err_str)?;
    }
    let ver: i64 = con
        .query_row("PRAGMA schema_version", [], |r| r.get(0))
        .map_err(err_str)?;
    let cached = app.schema.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let same = matches!(&cached, Some((db, v)) if db == &app.paths.db && *v == ver);
    if !same {
        let mut guard = app.schema.lock().unwrap_or_else(|e| e.into_inner());
        let ver: i64 = con
            .query_row("PRAGMA schema_version", [], |r| r.get(0))
            .map_err(err_str)?;
        let same = matches!(&*guard, Some((db, v)) if db == &app.paths.db && *v == ver);
        if !same {
            _ensure_schema(&con)?;
            let ver: i64 = con
                .query_row("PRAGMA schema_version", [], |r| r.get(0))
                .map_err(err_str)?;
            *guard = Some((app.paths.db.clone(), ver));
        }
    }
    Ok(con)
}

pub fn _now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[allow(dead_code)]
pub fn _val_s(s: &str) -> Value {
    val_s(s)
}
