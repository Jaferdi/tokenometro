//! OpenCode and Kilo Code: their databases read into the same tables, once per message, with their own filter and cards.

mod support;

use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::path::PathBuf;
use support::*;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::{data_by, year_by, year_card};
use tokenometro::db;
use tokenometro::ingest::ingest;
use tokenometro::prices::{cost_expr, load_prices};
use tokenometro::pyfmt::Obj;
use tokenometro::reports::report_by;

const MAIN: &str = "ses_main";
const SUB: &str = "ses_sub";
const FORK: &str = "ses_fork";
const CLAUDE_A: &str = "11111111-1111-4111-a111-111111111111";
const CLAUDE_B: &str = "22222222-2222-4222-a222-222222222222";

const V2: &str = "
CREATE TABLE session_v2(id TEXT PRIMARY KEY, parent_id TEXT, fork_session_id TEXT, directory TEXT, title TEXT, time_created INTEGER);
CREATE TABLE session_message(id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT);";
const V2_PARTS: &str = "
CREATE TABLE session_part(message_id TEXT, session_id TEXT, ordinal INTEGER, type TEXT, call_id TEXT, time_created INTEGER,
 time_updated INTEGER, data TEXT, PRIMARY KEY(message_id, ordinal));";
const V1: &str = "
CREATE TABLE session(id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT, time_created INTEGER);
CREATE TABLE message(id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);
CREATE TABLE part(id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);";

fn at(s: i64) -> DateTime<Utc> {
    Utc::now()
        .date_naive()
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_utc()
        + Duration::seconds(s)
}

fn ms(s: i64) -> i64 {
    at(s).timestamp_millis()
}

fn tokens(inp: i64, out: i64, reasoning: i64, read: i64, write: i64) -> Value {
    json!({"input": inp, "output": out, "reasoning": reasoning, "cache": {"read": read, "write": write}})
}

fn tool(call: &str, status: &str, output: &str) -> Value {
    let mut state = json!({"status": status, "input": {"command": "git status"}});
    if status == "completed" {
        state["content"] = json!([{"type": "text", "text": output}]);
    }
    if status == "error" {
        state["error"] = json!({"type": "tool", "message": output});
    }
    json!({"type": "tool", "id": call, "name": "bash", "state": state})
}

fn assistant(s: i64, tok: Value, content: Value, model: &str) -> Value {
    json!({"model": {"id": model, "providerID": "openai"}, "time": {"created": ms(s), "completed": ms(s + 1)},
        "content": content, "tokens": tok})
}

/// A database with OpenCode's own tables, with made-up ids and text.
struct Oc {
    path: PathBuf,
}

impl Oc {
    fn named(env: &Env, name: &str) -> Oc {
        let dir = PathBuf::from(&env.home).join(".local/share/opencode");
        std::fs::create_dir_all(&dir).unwrap();
        Oc {
            path: dir.join(name),
        }
    }

    fn new(env: &Env) -> Oc {
        Oc::named(env, "opencode.db")
    }

    fn kilo(env: &Env, name: &str) -> Oc {
        let dir = PathBuf::from(&env.home).join(".local/share/kilo");
        std::fs::create_dir_all(&dir).unwrap();
        Oc {
            path: dir.join(name),
        }
    }

    fn con(&self) -> Connection {
        Connection::open(&self.path).unwrap()
    }

    fn tables(&self, sql: &str) {
        self.con().execute_batch(sql).unwrap();
    }

    fn session(&self, id: &str, s: i64, parent: Option<&str>, title: &str) {
        self.con()
            .execute(
                "INSERT INTO session_v2 VALUES(?,?,NULL,'/work/shop',?,?)",
                params![id, parent, title, ms(s)],
            )
            .unwrap();
    }

    fn msg(&self, id: &str, sid: &str, s: i64, kind: &str, data: Value) {
        self.con()
            .execute(
                "INSERT INTO session_message VALUES(?1,?2,?3,(SELECT COUNT(*)+1 FROM session_message),?4,?4,?5)",
                params![id, sid, kind, ms(s), data.to_string()],
            )
            .unwrap();
    }

    fn assistant(&self, id: &str, sid: &str, s: i64, tok: Value, content: Value) {
        self.msg(id, sid, s, "assistant", assistant(s, tok, content, "gpt-9"));
    }

    fn change(&self, id: &str, s: i64, data: Value) {
        self.con()
            .execute(
                "UPDATE session_message SET data=?, time_updated=? WHERE id=?",
                params![data.to_string(), ms(s), id],
            )
            .unwrap();
    }

    fn main_session(env: &Env) -> Oc {
        let oc = Oc::new(env);
        oc.tables(V2);
        oc.tables(V2_PARTS);
        oc.session(MAIN, 0, None, "Fix the login");
        oc.msg(
            "msg_1",
            MAIN,
            1,
            "user",
            json!({"text": "fix the login form"}),
        );
        oc.assistant(
            "msg_2",
            MAIN,
            2,
            tokens(400, 30, 20, 600, 50),
            json!([{"type": "text", "text": "ok"}, tool("call_1", "completed", "M login.py")]),
        );
        oc.assistant("msg_3", MAIN, 5, tokens(500, 100, 0, 1500, 0), json!([]));
        oc
    }

    fn add_v1(&self, id: &str, s: i64, data: Value, parts: &[Value]) {
        self.add_v1_to(MAIN, id, s, data, parts);
    }

    fn add_v1_to(&self, sid: &str, id: &str, s: i64, data: Value, parts: &[Value]) {
        let con = self.con();
        con.execute(
            "INSERT INTO message VALUES(?1,?2,?3,?3,?4)",
            params![id, sid, ms(s), data.to_string()],
        )
        .unwrap();
        for (i, p) in parts.iter().enumerate() {
            con.execute(
                "INSERT INTO part VALUES(?1,?2,?3,?4,?4,?5)",
                params![format!("{}_{}", id, i), id, sid, ms(s), p.to_string()],
            )
            .unwrap();
        }
    }

    fn version_1(env: &Env) -> Oc {
        Oc::new(env).with_version_1()
    }

    fn with_version_1(self) -> Oc {
        let oc = self;
        oc.tables(V1);
        oc.con()
            .execute(
                "INSERT INTO session VALUES(?,NULL,'/work/shop','Fix the login',?)",
                params![MAIN, ms(0)],
            )
            .unwrap();
        oc.add_v1(
            "msg_1",
            1,
            json!({"role": "user"}),
            &[
                json!({"type": "text", "text": "hello"}),
                json!({"type": "text", "text": "injected", "synthetic": true}),
            ],
        );
        oc.add_v1(
            "msg_2",
            2,
            json!({"role": "assistant", "modelID": "claude-opus-4.5", "providerID": "x",
                "tokens": tokens(400, 30, 20, 600, 0), "time": {"created": ms(2), "completed": ms(3)}}),
            &[json!({"type": "tool", "callID": "call_1", "tool": "bash",
                "state": {"status": "completed", "input": {"command": "ls"}, "output": "a b"}})],
        );
        oc.add_v1(
            "msg_3",
            4,
            json!({"role": "user"}),
            &[json!({"type": "compaction", "auto": true})],
        );
        oc
    }
}

fn ids(app: &App) -> Value {
    rows(app, "SELECT id FROM msgs ORDER BY id")
}

fn by_src(app: &App, days: i64, src: &str) -> Obj {
    data_by(app, &Ctx::new(), days, ALL, &app.cut_default(), src).unwrap()
}

fn card_ids(r: &Obj) -> Vec<String> {
    r["recs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["id"].as_str().unwrap().to_string())
        .collect()
}

fn only_opencode(r: &Obj) {
    let ids = card_ids(r);
    assert!(
        !ids.is_empty() && ids.iter().all(|x| x.starts_with("opencode-")),
        "{:?}",
        ids
    );
}

#[test]
fn reads_each_message_once() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    Oc::main_session(&env);
    ingest(&app).unwrap();
    assert_eq!(
        rows(
            &app,
            "SELECT id, session, model, inp, cw5, cr, out, think, sidechain, project, src FROM msgs ORDER BY id"
        ),
        json!([
            ["msg_2", MAIN, "gpt-9", 400, 50, 600, 50, 20, 0, "/work/shop", "opencode"],
            ["msg_3", MAIN, "gpt-9", 500, 0, 1500, 100, 0, 0, "/work/shop", "opencode"]
        ])
    );
    assert_eq!(
        rows(&app, "SELECT chars, src FROM prompts"),
        json!([["fix the login form".len(), "opencode"]])
    );
    assert_eq!(
        rows(
            &app,
            "SELECT name, msg_id, result_chars, is_error, input_head, src FROM tools"
        ),
        json!([[
            "bash",
            "msg_2",
            "M login.py".len(),
            0,
            "git status",
            "opencode"
        ]])
    );
    assert_eq!(
        rows(&app, "SELECT title FROM titles"),
        json!([["Fix the login"]])
    );
    assert_eq!(ingest(&app).unwrap(), 0);
}

#[test]
fn cost_counts_reasoning_as_output() {
    let _g = lock();
    let env = Env::new();
    std::fs::write(
        env.app_path("prices.json"),
        json!({"gpt-9": {"input": 2, "output": 10, "cache_read": 0.2, "cache_write_5m": 2.5, "cache_write_1h": 2.5}})
            .to_string(),
    )
    .unwrap();
    let app = App::new();
    Oc::main_session(&env);
    ingest(&app).unwrap();
    let sql = format!(
        "SELECT SUM({}) FROM msgs",
        cost_expr(&load_prices(&app.paths))
    );
    let cost = rows(&app, &sql)[0][0].as_f64().unwrap();
    let expected = (900.0 * 2.0 + 50.0 * 2.5 + 2100.0 * 0.2 + 150.0 * 10.0) / 1e6;
    assert!((cost - expected).abs() < 1e-7, "{} {}", cost, expected);
}

/// One reply per model, with 1000 input tokens and the cost OpenCode wrote down.
fn costs(env: &Env, of: &[(&str, Value)]) {
    let oc = Oc::new(env);
    oc.tables(V2);
    oc.session(MAIN, 0, None, "");
    for (i, (model, cost)) in of.iter().enumerate() {
        let i = i as i64;
        let mut data = assistant(i, tokens(1000, 0, 0, 0, 0), json!([]), model);
        data["cost"] = cost.clone();
        oc.msg(&format!("msg_{i}"), MAIN, i, "assistant", data);
    }
}

#[test]
fn a_model_without_a_price_costs_what_opencode_says() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    costs(
        &env,
        &[
            ("acme-9", json!(0.5)),
            ("acme-9-free", json!(0)),
            // with a subscription it is zero too
            ("acme-plan", json!(0)),
            ("claude-opus-5", json!(77)),
        ],
    );
    ingest(&app).unwrap();
    let r = by_src(&app, 7, "opencode");
    let cost = |m: &str| {
        let of = r["models"].as_array().unwrap();
        of.iter().find(|x| x["model"] == m).unwrap()["cost"]
            .as_f64()
            .unwrap()
    };
    assert_eq!(cost("acme-9"), 0.5);
    assert_eq!(cost("acme-9-free"), 0.0);
    assert!(cost("acme-plan") > 0.0);
    assert!(cost("claude-opus-5") < 1.0);
    let unpriced = r["unpriced"].as_array().unwrap();
    assert_eq!(unpriced.len(), 1);
    assert_eq!(unpriced[0]["model"], "acme-plan");
}

#[test]
fn sessions_read_before_the_cost_was_kept_get_it() {
    let _g = lock();
    let env = Env::new();
    costs(&env, &[("acme-9", json!(0.5))]);
    let app = App::new();
    ingest(&app).unwrap();
    let con = db::connect(&app).unwrap();
    con.execute_batch("ALTER TABLE msgs DROP COLUMN usd")
        .unwrap();
    drop(con);
    let app = App::new();
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT inp, usd FROM msgs"),
        json!([[1000, 0.5]])
    );
    assert_eq!(ingest(&app).unwrap(), 0);
}

#[test]
fn the_variant_of_the_model_is_its_effort() {
    let _g = lock();
    let env = Env::new();
    let oc = Oc::new(&env);
    oc.tables(V2);
    oc.session(MAIN, 0, None, "");
    let mut with = assistant(1, tokens(10, 5, 0, 0, 0), json!([]), "gpt-9");
    with["model"]["variant"] = json!("high");
    oc.msg("msg_a", MAIN, 1, "assistant", with);
    oc.assistant("msg_b", MAIN, 2, tokens(10, 5, 0, 0, 0), json!([]));
    let old = Oc::kilo(&env, "kilo.db").with_version_1();
    let mut data =
        json!({"role": "assistant", "modelID": "gpt-9", "tokens": tokens(10, 5, 0, 0, 0)});
    data["variant"] = json!("low");
    old.add_v1("msg_9", 9, data, &[]);
    let app = App::new();
    ingest(&app).unwrap();
    let sql = "SELECT src, model, effort, origin FROM msgs ORDER BY src DESC, id";
    let kept = json!([
        ["opencode", "gpt-9", "high", null],
        ["opencode", "gpt-9", null, null],
        ["kilo", "claude-opus-4-5", null, null],
        ["kilo", "gpt-9", "low", null]
    ]);
    assert_eq!(rows(&app, sql), kept);
    let con = db::connect(&app).unwrap();
    con.execute_batch("ALTER TABLE msgs DROP COLUMN effort; ALTER TABLE msgs DROP COLUMN origin")
        .unwrap();
    drop(con);
    let app = App::new();
    ingest(&app).unwrap();
    assert_eq!(rows(&app, sql), kept);
}

#[test]
fn a_message_read_half_way_is_completed_later() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let oc = Oc::new(&env);
    oc.tables(V2);
    oc.tables(V2_PARTS);
    oc.session(MAIN, 0, None, "");
    oc.msg(
        "msg_1",
        MAIN,
        1,
        "assistant",
        json!({"model": {"id": "gpt-9"}, "time": {"created": ms(1)}, "content": [tool("call_1", "running", "")]}),
    );
    ingest(&app).unwrap();
    assert_eq!(ids(&app), json!([]));
    assert_eq!(
        rows(&app, "SELECT name, result_chars FROM tools"),
        json!([["bash", 0]])
    );
    oc.assistant("msg_2", MAIN, 900, tokens(10, 5, 0, 0, 0), json!([]));
    ingest(&app).unwrap();
    oc.change(
        "msg_1",
        2,
        assistant(
            1,
            tokens(100, 10, 0, 0, 0),
            json!([tool("call_1", "error", "no such file")]),
            "gpt-9",
        ),
    );
    ingest(&app).unwrap();
    // changed long before the newest one, but still expected
    assert_eq!(ids(&app), json!([["msg_1"], ["msg_2"]]));
    assert_eq!(
        rows(&app, "SELECT result_chars, is_error FROM tools"),
        json!([["no such file".len(), 1]])
    );
}

#[test]
fn a_command_that_exits_with_a_code_is_an_error() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let oc = Oc::new(&env);
    oc.tables(V2);
    oc.session(MAIN, 0, None, "");
    let mut ok = tool("call_0", "completed", "x");
    ok["state"]["metadata"] = json!({"exit": 0});
    let mut failed = tool("call_1", "completed", "x");
    failed["state"]["metadata"] = json!({"exit": 1});
    oc.assistant(
        "msg_1",
        MAIN,
        1,
        tokens(10, 5, 0, 0, 0),
        json!([ok, failed]),
    );
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT id, is_error FROM tools ORDER BY id"),
        json!([["opencode:msg_1:call_0", 0], ["opencode:msg_1:call_1", 1]])
    );
}

#[test]
fn parts_in_their_own_table() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let oc = Oc::main_session(&env);
    oc.assistant("msg_4", MAIN, 7, tokens(10, 5, 0, 0, 0), json!([]));
    oc.con()
        .execute(
            "INSERT INTO session_part VALUES('msg_4', ?, 0, 'tool', 'call_9', 0, 0, ?)",
            params![MAIN, tool("call_9", "completed", "12345").to_string()],
        )
        .unwrap();
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT result_chars FROM tools WHERE msg_id='msg_4'"),
        json!([[5]])
    );
}

#[test]
fn a_database_without_the_parts_table() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let oc = Oc::new(&env);
    oc.tables(V2);
    oc.session(MAIN, 0, None, "");
    oc.assistant("msg_1", MAIN, 1, tokens(10, 5, 0, 0, 0), json!([]));
    ingest(&app).unwrap();
    assert_eq!(ids(&app), json!([["msg_1"]]));
}

#[test]
fn version_1_tables() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    Oc::version_1(&env);
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT id, model, inp, out, think FROM msgs"),
        json!([["msg_2", "claude-opus-4-5", 400, 50, 20]])
    );
    assert_eq!(rows(&app, "SELECT chars FROM prompts"), json!([[5]]));
    assert_eq!(
        rows(&app, "SELECT name, result_chars, input_head FROM tools"),
        json!([["bash", 3, "ls"]])
    );
    assert_eq!(
        rows(&app, "SELECT uuid, session FROM compacts"),
        json!([["msg_3", MAIN]])
    );
}

#[test]
fn an_upgraded_database_does_not_count_twice() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let oc = Oc::version_1(&env);
    ingest(&app).unwrap();
    oc.tables(V2);
    oc.tables(V2_PARTS);
    oc.session(MAIN, 0, None, "Fix the login");
    oc.msg("msg_1", MAIN, 1, "user", json!({"text": "hello"}));
    oc.msg(
        "msg_2",
        MAIN,
        2,
        "assistant",
        assistant(
            2,
            tokens(400, 30, 20, 600, 0),
            json!([tool("call_1", "completed", "a b")]),
            "claude-opus-4.5",
        ),
    );
    oc.msg(
        "msg_3",
        MAIN,
        4,
        "compaction",
        json!({"status": "completed"}),
    );
    oc.assistant("msg_4", MAIN, 6, tokens(10, 5, 0, 0, 0), json!([]));
    ingest(&app).unwrap();
    assert_eq!(ids(&app), json!([["msg_2"], ["msg_4"]]));
    for table in ["prompts", "tools", "compacts"] {
        let sql = format!("SELECT COUNT(*) FROM {}", table);
        assert_eq!(rows(&app, &sql), json!([[1]]), "{}", table);
    }
}

#[test]
fn a_fork_does_not_repeat_its_parent() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let oc = Oc::main_session(&env);
    oc.session(FORK, 100, None, "");
    oc.assistant("msg_f1", FORK, 2, tokens(400, 30, 20, 600, 50), json!([]));
    oc.assistant("msg_f2", FORK, 110, tokens(7, 3, 0, 0, 0), json!([]));
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT id, session FROM msgs ORDER BY id"),
        json!([["msg_2", MAIN], ["msg_3", MAIN], ["msg_f2", FORK]])
    );
}

#[test]
fn a_subagent_hangs_from_its_session() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let oc = Oc::main_session(&env);
    oc.session(SUB, 3, Some(MAIN), "Search");
    oc.msg(
        "msg_s1",
        SUB,
        3,
        "user",
        json!({"text": "look for the form"}),
    );
    oc.assistant(
        "msg_s2",
        SUB,
        4,
        tokens(70, 3, 0, 0, 0),
        json!([tool("call_1", "completed", "x")]),
    );
    oc.msg(
        "msg_s3",
        SUB,
        5,
        "compaction",
        json!({"status": "completed"}),
    );
    ingest(&app).unwrap();
    assert_eq!(
        rows(
            &app,
            "SELECT session, sidechain, agent FROM msgs WHERE id='msg_s2'"
        ),
        json!([[MAIN, 1, SUB]])
    );
    // two tools: the same call id, in two messages
    for (table, n) in [("prompts", 1), ("compacts", 0), ("tools", 2)] {
        let sql = format!("SELECT COUNT(*) FROM {}", table);
        assert_eq!(rows(&app, &sql), json!([[n]]), "{}", table);
    }
    assert_eq!(
        rows(&app, "SELECT title FROM titles"),
        json!([["Fix the login"]])
    );
}

#[test]
fn compactions() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let oc = Oc::main_session(&env);
    oc.msg("msg_4", MAIN, 6, "compaction", json!({"status": "running"}));
    oc.msg("msg_5", MAIN, 7, "compaction", json!({"status": "failed"}));
    ingest(&app).unwrap();
    assert_eq!(rows(&app, "SELECT COUNT(*) FROM compacts"), json!([[0]]));
    oc.change(
        "msg_4",
        9,
        json!({"status": "completed", "model": {"id": "gpt-9"}, "tokens": tokens(900, 90, 0, 0, 0)}),
    );
    ingest(&app).unwrap();
    assert_eq!(rows(&app, "SELECT uuid FROM compacts"), json!([["msg_4"]]));
    // summarizing is paid too
    assert_eq!(
        rows(&app, "SELECT inp, out FROM msgs WHERE id='msg_4'"),
        json!([[900, 90]])
    );
}

#[test]
fn every_channel_and_a_database_named_by_the_user() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    Oc::main_session(&env);
    let beta = Oc::named(&env, "opencode-beta.db");
    beta.tables(V2);
    beta.session("ses_beta", 0, None, "");
    beta.assistant("msg_b", "ses_beta", 1, tokens(10, 5, 0, 0, 0), json!([]));
    std::env::set_var("OPENCODE_DB", "opencode-beta.db");
    let read = ingest(&app);
    std::env::remove_var("OPENCODE_DB");
    read.unwrap();
    assert_eq!(ids(&app), json!([["msg_b"]]));
    ingest(&app).unwrap();
    assert_eq!(ids(&app), json!([["msg_2"], ["msg_3"], ["msg_b"]]));
}

#[test]
fn a_broken_database_does_not_stop_the_rest() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let text = "this is not a database, only a text file long enough to look at".repeat(20);
    std::fs::write(Oc::new(&env).path, text).unwrap();
    env.write("s.jsonl", &paused(CLAUDE_A, 1));
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT src, COUNT(*) FROM msgs GROUP BY 1"),
        json!([["claude", 2]])
    );
}

#[test]
fn reading_leaves_the_database_as_it_was() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let oc = Oc::main_session(&env);
    let before = std::fs::read(&oc.path).unwrap();
    ingest(&app).unwrap();
    assert!(before == std::fs::read(&oc.path).unwrap());
}

#[test]
fn the_filter_separates_the_agents_everywhere() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let ctx = Ctx::new();
    Oc::main_session(&env);
    env.write("s.jsonl", &[rec(CLAUDE_A, &now_ts(0), "m1")]);
    ingest(&app).unwrap();

    let all = by_src(&app, 7, ALL);
    let mut sources: Vec<&str> = all["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["src"].as_str().unwrap())
        .collect();
    sources.sort_unstable();
    assert_eq!(sources, ["claude", "opencode"]);

    let r = by_src(&app, 7, "opencode");
    assert_eq!(r["kpi_range"]["sessions"], 1);
    assert_eq!(r["sessions"][0]["session"], MAIN);
    only_opencode(&r);
    // its database does not say what each session loads: only how much it is
    let fx = &r["fixed"];
    assert_eq!(
        json!([fx["agent"], fx["sessions"], fx["base"], fx["parts"]]),
        json!(["opencode", 1, 1050, []])
    );
    assert!(fx["cost"].as_f64().unwrap() > 0.0);
    let claude = by_src(&app, 7, "claude");
    assert_eq!(claude["kpi_range"]["turns"], 1);
    assert!(!card_ids(&claude).iter().any(|x| x.starts_with("opencode-")));
    let codex = by_src(&app, 7, "codex");
    assert_eq!(codex["sessions"], json!([]));

    let today = Utc::now().date_naive();
    let year = |src| Value::Object(year_by(&app, &ctx, ALL, today, src).unwrap());
    assert_ne!(year("claude"), year("opencode"));
    let mut both: Vec<Value> = year_card(&app, &ctx, today).unwrap()["sources"]
        .as_array()
        .unwrap()
        .clone();
    both.sort_by_key(|x| x.to_string());
    assert_eq!(both, [json!("claude"), json!("opencode")]);

    let month = Utc::now().format("%Y-%m").to_string();
    let text = report_by(&app, &ctx, &month, "session", ALL, true, "opencode").unwrap();
    let r: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(r["rows"].as_array().unwrap().len(), 1);
    assert_eq!(r["rows"][0]["agent"], "opencode");
}

#[test]
fn only_opencode_gets_only_opencode_cards() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    Oc::main_session(&env);
    ingest(&app).unwrap();
    let r = by_src(&app, 7, ALL);
    assert_eq!(r["sources"].as_array().unwrap().len(), 1);
    only_opencode(&r);
}

#[test]
fn cards_with_something_to_improve() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let oc = Oc::new(&env);
    oc.tables(V2);
    oc.session(MAIN, 0, None, "Long one");
    oc.session(SUB, 0, Some(MAIN), "Search");
    let big = "x".repeat(20_001);
    let calls: Vec<Value> = (0..3)
        .map(|i| tool(&format!("call_{}", i), "completed", &big))
        .collect();
    oc.assistant(
        "msg_1",
        MAIN,
        1,
        tokens(200_000, 1000, 9000, 1000, 0),
        json!(calls),
    );
    oc.assistant("msg_2", SUB, 2, tokens(150_000, 10, 0, 0, 0), json!([]));
    let config = PathBuf::from(&env.home).join(".config/opencode");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("AGENTS.md"), "y".repeat(9000)).unwrap();
    ingest(&app).unwrap();
    let r = by_src(&app, 7, "opencode");
    let status: Vec<(String, String)> = r["recs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["id"].as_str().unwrap().to_string(),
                x["status"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    for id in ["ctx", "cache", "subagents", "tool-output", "agents-md"] {
        let id = format!("opencode-{}", id);
        let found = status.iter().find(|(x, _)| *x == id);
        assert!(
            found.is_some_and(|(_, s)| s != "ok"),
            "{} in {:?}",
            id,
            status
        );
    }
}

#[test]
fn kilo_code_has_its_own_databases_filter_and_cards() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    Oc::kilo(&env, "kilo.db").with_version_1();
    let other = Oc::new(&env);
    other.tables(V2);
    other.session("ses_other", 0, None, "");
    other.assistant("msg_o", "ses_other", 1, tokens(10, 5, 0, 0, 0), json!([]));
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT id, src FROM msgs ORDER BY id"),
        json!([["msg_2", "kilo"], ["msg_o", "opencode"]])
    );
    assert_eq!(
        rows(&app, "SELECT chars, src FROM prompts"),
        json!([[5, "kilo"]])
    );
    assert_eq!(
        rows(&app, "SELECT id, src, result_chars FROM tools"),
        json!([["kilo:msg_2:call_1", "kilo", 3]])
    );
    let r = by_src(&app, 7, "kilo");
    assert_eq!(r["kpi_range"]["sessions"], 1);
    assert_eq!(r["sessions"][0]["title"], "Fix the login");
    let recs = r["recs"].as_array().unwrap();
    assert!(!recs.is_empty());
    for c in recs {
        assert!(c["id"].as_str().unwrap().starts_with("kilo-"));
        assert!(!c.to_string().to_lowercase().contains("opencode"), "{c}");
    }
}

#[test]
fn kilo_code_counts_what_is_added_to_a_task_of_its_old_extension() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let kilo = Oc::kilo(&env, "kilo.db");
    kilo.tables(V1);
    // it brings the text without the tokens, with the whole first prompt as the title
    let task = "ses_migrated_1";
    kilo.con()
        .execute(
            "INSERT INTO session VALUES(?,NULL,'/work/shop',?,?)",
            params![task, format!("Old task\n{}", "x".repeat(500)), ms(0)],
        )
        .unwrap();
    let user = |text: &str| {
        (
            json!({"role": "user"}),
            [json!({"type": "text", "text": text})],
        )
    };
    let reply = |tok: Value| json!({"role": "assistant", "modelID": "gpt-9", "tokens": tok});
    let call = json!({"type": "tool", "callID": "call_1", "tool": "bash",
        "state": {"status": "completed", "input": {"command": "ls"}, "output": "a b"}});
    let (data, parts) = user("old");
    kilo.add_v1_to(task, "msg_migrated_1", 1, data, &parts);
    kilo.add_v1_to(
        task,
        "msg_migrated_2",
        2,
        reply(tokens(0, 0, 0, 0, 0)),
        &[call],
    );
    ingest(&app).unwrap();
    for table in ["msgs", "prompts", "tools"] {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        assert_eq!(rows(&app, &sql), json!([[0]]), "{table}");
    }
    let (data, parts) = user("carry on");
    kilo.add_v1_to(task, "msg_1", 3, data, &parts);
    kilo.add_v1_to(task, "msg_2", 4, reply(tokens(400, 30, 0, 600, 0)), &[]);
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT id, session, inp, src FROM msgs"),
        json!([["msg_2", task, 400, "kilo"]])
    );
    assert_eq!(
        rows(&app, "SELECT chars FROM prompts"),
        json!([["carry on".len()]])
    );
    assert_eq!(
        rows(&app, "SELECT title FROM titles"),
        json!([["Old task"]])
    );
}

#[test]
fn kilo_code_channels_and_a_database_named_by_the_user() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let fill = |oc: Oc, id: &str| {
        oc.tables(V2);
        oc.session(id, 0, None, "");
        oc.assistant(
            &format!("msg_{id}"),
            id,
            1,
            tokens(1, 1, 0, 0, 0),
            json!([]),
        );
    };
    fill(Oc::kilo(&env, "kilo-dev.db"), "a");
    // from before it changed the names
    fill(Oc::kilo(&env, "opencode-rc.db"), "b");
    fill(Oc::kilo(&env, "copy.db"), "c");
    std::env::set_var("KILO_DB", "copy.db");
    let read = ingest(&app);
    std::env::remove_var("KILO_DB");
    read.unwrap();
    assert_eq!(ids(&app), json!([["msg_c"]]));
    ingest(&app).unwrap();
    assert_eq!(ids(&app), json!([["msg_a"], ["msg_b"], ["msg_c"]]));
}

#[test]
fn opencode_never_changes_the_claude_figures() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write("a.jsonl", &paused(CLAUDE_A, 5));
    // different sizes: with a tie, the largest session depends on the index SQLite picks
    env.write("b.jsonl", &paused_cw(CLAUDE_B, 1, 3_000_000));
    ingest(&app).unwrap();
    let before = by_src(&app, 30, "claude");
    Oc::main_session(&env);
    ingest(&app).unwrap();
    let after = by_src(&app, 30, "claude");
    for key in ["kpi_range", "sessions", "models", "recs"] {
        assert_eq!(before[key], after[key], "{}", key);
    }
    let cards: Value = by_src(&app, 30, ALL)["recs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| !x["id"].as_str().unwrap().starts_with("opencode-"))
        .cloned()
        .collect();
    assert_eq!(cards, before["recs"]);
}

#[test]
fn test_the_dashboard_opens_a_session() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    Oc::main_session(&env);
    ingest(&app).unwrap();
    let srv = ServerGuard::start();
    let get = |id: &str| {
        let path = format!("/api/session?id={}", id);
        http(srv.port, "GET", &path, &[], b"")
    };
    let (st, _, body) = get(MAIN);
    assert_eq!(st, 200);
    let d: Value = serde_json::from_slice(&body).unwrap();
    assert!(!d["by_model"].as_array().unwrap().is_empty());
    for bad in ["ses_", "ses_a%27", "..", "a%2Fb", ""] {
        assert_eq!(get(bad).0, 400, "{}", bad);
    }
}
