//! Pi and Command Code: their session files read into the same tables, once per entry, with their own filter and cards.

mod support;

use chrono::{Duration, Utc};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use support::*;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::data_by;
use tokenometro::db;
use tokenometro::ingest::ingest;
use tokenometro::pyfmt::Obj;
use tokenometro::reports::report_by;

const MAIN: &str = "0199aaaa-1111-7111-8111-111111111111";
const FORK: &str = "0199bbbb-2222-7222-8222-222222222222";

fn at(s: i64) -> String {
    let noon = Utc::now().date_naive().and_hms_opt(12, 0, 0).unwrap();
    (noon + Duration::seconds(s))
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

fn header(id: &str) -> Value {
    json!({"type": "session", "version": 3, "id": id, "timestamp": at(0), "cwd": "/work/shop"})
}

fn entry(id: &str, s: i64, kind: &str, rest: Value) -> Value {
    let mut e = json!({"type": kind, "id": id, "parentId": null, "timestamp": at(s)});
    e.as_object_mut()
        .unwrap()
        .extend(rest.as_object().unwrap().clone());
    e
}

fn message(id: &str, s: i64, message: Value) -> Value {
    entry(id, s, "message", json!({ "message": message }))
}

fn save(path: &Path, lines: &[Value]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        path,
        lines.iter().map(|x| format!("{x}\n")).collect::<String>(),
    )
    .unwrap();
}

fn append(path: &Path, text: &str) {
    let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    f.write_all(text.as_bytes()).unwrap();
}

fn pi_file(env: &Env, id: &str) -> PathBuf {
    let name = format!("2026-12-01T10-00-00-000Z_{id}.jsonl");
    PathBuf::from(&env.home)
        .join(".pi/agent/sessions/--work-shop--")
        .join(name)
}

fn usage(inp: i64, out: i64, read: i64, write: i64, cost: f64) -> Value {
    json!({"input": inp, "output": out, "cacheRead": read, "cacheWrite": write,
        "totalTokens": inp + out + read + write, "cost": {"input": 0, "output": 0, "total": cost}})
}

fn reply(id: &str, s: i64, usage: Value, content: Value) -> Value {
    message(
        id,
        s,
        json!({"role": "assistant", "provider": "acme", "model": "acme-9", "content": content, "usage": usage}),
    )
}

fn call(id: &str, command: &str) -> Value {
    json!({"type": "toolCall", "id": id, "name": "bash", "arguments": {"command": command}})
}

fn result(id: &str, s: i64, of: &str, text: &str, error: bool) -> Value {
    message(
        id,
        s,
        json!({"role": "toolResult", "toolCallId": of, "toolName": "bash", "isError": error,
            "content": [{"type": "text", "text": text}]}),
    )
}

fn pi_session() -> Vec<Value> {
    let mut first = usage(400, 50, 600, 50, 0.25);
    first["cacheWrite1h"] = json!(20);
    first["reasoning"] = json!(20);
    vec![
        header(MAIN),
        entry(
            "a0",
            0,
            "model_change",
            json!({"provider": "acme", "modelId": "acme-9"}),
        ),
        message("a1", 1, json!({"role": "user", "content": "fix the login"})),
        reply(
            "a2",
            2,
            first,
            json!([{"type": "thinking", "thinking": "let me see"}, call("call_1", "git status")]),
        ),
        result("a3", 3, "call_1", "M login.py", true),
        reply(
            "a4",
            4,
            usage(500, 100, 1500, 0, 0.5),
            json!([{"type": "text", "text": "done"}]),
        ),
        entry(
            "a5",
            5,
            "session_info",
            json!({"name": "Fix the login form"}),
        ),
    ]
}

fn cmd_file(env: &Env, name: &str) -> PathBuf {
    PathBuf::from(&env.home)
        .join(".commandcode/projects/work-shop")
        .join(name)
}

fn cmd_session(id: &str) -> Vec<Value> {
    let usage = |inp: i64, out: i64, read: i64, write: i64, cost: f64| json!({"inputTokens": inp, "outputTokens": out, "cacheReadTokens": read, "cacheWriteTokens": write, "costUsd": cost});
    let reply = |id: &str, s: i64, usage: Value, content: Value| {
        let mut e = message(id, s, json!({"role": "assistant", "content": content}));
        e["usage"] = usage;
        e["model"] = json!("moonshotai/Kimi-K9");
        e
    };
    vec![
        header(id),
        message(
            "b1",
            1,
            json!({"role": "user", "content": [{"type": "text", "text": "hello"}]}),
        ),
        reply(
            "b2",
            2,
            usage(1000, 40, 900, 10, 0.125),
            json!([{"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {"path": "/work/shop/a.py"}}]),
        ),
        message(
            "b3",
            3,
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1",
                "content": [{"type": "text", "text": "print(1)"}]}]}),
        ),
        reply("b4", 4, usage(0, 0, 0, 0, 0.0), json!([])),
        reply("b5", 5, usage(2000, 60, 0, 0, 0.0), json!([])),
    ]
}

fn by_src(app: &App, src: &str) -> Obj {
    data_by(app, &Ctx::new(), 7, ALL, &app.cut_default(), src).unwrap()
}

fn cards(r: &Obj) -> Vec<Value> {
    r["recs"].as_array().unwrap().clone()
}

#[test]
fn pi_reads_requests_tools_prompts_and_the_name() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    save(&pi_file(&env, MAIN), &pi_session());
    ingest(&app).unwrap();
    assert_eq!(
        rows(
            &app,
            "SELECT session, model, inp, cw5, cw1h, cr, out, think, usd, sidechain, project, src FROM msgs ORDER BY ts"
        ),
        json!([
            [MAIN, "acme-9", 400, 30, 20, 600, 50, 20, 0.25, 0, "/work/shop", "pi"],
            [MAIN, "acme-9", 500, 0, 0, 1500, 100, 0, 0.5, 0, "/work/shop", "pi"]
        ])
    );
    assert_eq!(
        rows(&app, "SELECT chars, session, src FROM prompts"),
        json!([["fix the login".len(), MAIN, "pi"]])
    );
    assert_eq!(
        rows(
            &app,
            "SELECT t.name, m.out, t.result_chars, t.is_error, t.input_head, t.src FROM tools t JOIN msgs m ON m.id = t.msg_id"
        ),
        json!([["bash", 50, "M login.py".len(), 1, "git status", "pi"]])
    );
    assert_eq!(
        rows(&app, "SELECT session, title FROM titles"),
        json!([[MAIN, "Fix the login form"]])
    );
    assert_eq!(ingest(&app).unwrap(), 0);
}

#[test]
fn a_reply_has_the_thinking_level_it_was_sent_with() {
    let _g = lock();
    let env = Env::new();
    let level = |id: &str, s: i64, to: &str| {
        entry(
            id,
            s,
            "thinking_level_change",
            json!({ "thinkingLevel": to }),
        )
    };
    let said = |id: &str, s: i64| reply(id, s, usage(100, 10, 0, 0, 0.1), json!([]));
    // a router can send it with another one than the one chosen
    let mut routed = said("c6", 6);
    routed["message"]["thinkingLevel"] = json!("low");
    let lines = [
        header(MAIN),
        said("c1", 1),
        level("c2", 2, "high"),
        said("c3", 3),
        level("c4", 4, "off"),
        said("c5", 5),
        routed,
    ];
    save(&pi_file(&env, MAIN), &lines);
    let app = App::new();
    ingest(&app).unwrap();
    let sql = "SELECT effort, origin FROM msgs ORDER BY ts";
    let kept = json!([[null, null], ["high", null], ["off", null], ["low", null]]);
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
fn pi_counts_what_is_spent_outside_the_replies() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut nested = result("a3", 3, "call_1", "found it", false);
    nested["message"]["usage"] = usage(70, 7, 0, 0, 0.01);
    save(
        &pi_file(&env, MAIN),
        &[
            header(MAIN),
            reply(
                "a2",
                2,
                usage(10, 1, 0, 0, 0.1),
                json!([call("call_1", "x")]),
            ),
            nested,
            entry(
                "a4",
                4,
                "compaction",
                json!({"summary": "so far", "firstKeptEntryId": "a2", "usage": usage(20, 2, 0, 0, 0.1)}),
            ),
            entry(
                "a5",
                5,
                "branch_summary",
                json!({"summary": "the other way", "usage": usage(30, 3, 0, 0, 0.1)}),
            ),
            entry(
                "a6",
                6,
                "usage",
                json!({"kind": "title", "provider": "acme", "model": "acme-mini", "usage": usage(40, 4, 0, 0, 0.1)}),
            ),
            entry("a7", 7, "custom", json!({"customType": "x", "data": {}})),
        ],
    );
    ingest(&app).unwrap();
    assert_eq!(
        rows(
            &app,
            "SELECT inp, model, sidechain, substr(agent, 1, 6) FROM msgs ORDER BY ts"
        ),
        json!([
            [10, "acme-9", 0, null],
            [70, "?", 1, "call_1"],
            [20, "acme-9", 0, null],
            [30, "acme-9", 0, null],
            [40, "acme-mini", 0, null]
        ])
    );
    assert_eq!(rows(&app, "SELECT session FROM compacts"), json!([[MAIN]]));
}

#[test]
fn calls_with_the_same_id_in_two_sessions_are_two() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    for (id, s) in [(MAIN, 1), (FORK, 50)] {
        let mut nested = result("a3", s + 1, "call_0", "found it", false);
        nested["message"]["usage"] = usage(70, 7, 0, 0, 0.01);
        let call = reply(
            "a2",
            s,
            usage(10, 1, 0, 0, 0.1),
            json!([call("call_0", "x")]),
        );
        save(&pi_file(&env, id), &[header(id), call, nested]);
    }
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT session, result_chars FROM tools ORDER BY 1"),
        json!([[MAIN, 8], [FORK, 8]])
    );
    assert_eq!(by_src(&app, "pi")["agents"].as_array().unwrap().len(), 2);
}

#[test]
fn the_dashboard_opens_a_session_with_an_id_the_user_chose() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    save(
        &pi_file(&env, "x"),
        &[
            header("nightly_run-1.2"),
            reply("a1", 1, usage(1, 1, 0, 0, 0.1), json!([])),
        ],
    );
    ingest(&app).unwrap();
    let srv = ServerGuard::start();
    let path = "/api/session?id=nightly_run-1.2";
    let (st, _, body) = http(srv.port, "GET", path, &[], b"");
    assert_eq!(st, 200);
    let d: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(d["by_model"][0]["model"], "acme-9");
}

#[test]
fn a_copy_of_a_session_does_not_count_twice() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let file = pi_file(&env, MAIN);
    save(&file, &pi_session());
    ingest(&app).unwrap();
    let sql = "SELECT (SELECT COUNT(*) FROM msgs), (SELECT COUNT(*) FROM tools), (SELECT COUNT(*) FROM prompts)";
    assert_eq!(rows(&app, sql), json!([[2, 1, 1]]));

    // a fork: the same entries under another session, and then its own
    let mut fork = pi_session();
    fork[0]["id"] = json!(FORK);
    fork.push(reply("c1", 60, usage(9, 9, 0, 0, 0.1), json!([])));
    save(&pi_file(&env, FORK), &fork);
    ingest(&app).unwrap();
    assert_eq!(rows(&app, sql), json!([[3, 1, 1]]));
    assert_eq!(
        rows(
            &app,
            "SELECT session, COUNT(*) FROM msgs GROUP BY 1 ORDER BY 1"
        ),
        json!([[MAIN, 2], [FORK, 1]])
    );

    // an old file is written again, with other ids, when its session is opened
    let mut upgraded = pi_session();
    upgraded[0]["upgraded"] = json!(true);
    for (i, e) in upgraded.iter_mut().enumerate().skip(1) {
        e["id"] = json!(format!("new{i}"));
    }
    save(&file, &upgraded);
    ingest(&app).unwrap();
    assert_eq!(rows(&app, sql), json!([[3, 1, 1]]));
}

#[test]
fn a_result_that_comes_in_a_later_read_finds_its_call() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let file = pi_file(&env, MAIN);
    let lines = pi_session();
    save(&file, &lines[..4]);
    ingest(&app).unwrap();
    let sql = "SELECT result_chars, is_error FROM tools";
    assert_eq!(rows(&app, sql), json!([[0, 0]]));
    let text = lines[4].to_string();
    append(&file, &text[..40]);
    ingest(&app).unwrap();
    append(&file, &format!("{}\n", &text[40..]));
    ingest(&app).unwrap();
    assert_eq!(rows(&app, sql), json!([["M login.py".len(), 1]]));
}

#[test]
fn pi_sessions_kept_somewhere_else() {
    let _g = lock();
    let env = Env::new();
    let home = PathBuf::from(&env.home);
    let one = |file: PathBuf, id: &str, s: i64| {
        save(
            &file,
            &[
                header(id),
                reply("a1", s, usage(1, 1, 0, 0, 0.1), json!([])),
            ],
        );
    };
    one(home.join(".pi/agent/sessions/p/a_own.jsonl"), "own", 1);
    one(home.join("elsewhere/b_set.jsonl"), "set", 2);
    one(home.join("other/c_env.jsonl"), "env", 3);
    one(home.join("pi2/sessions/p/d_dir.jsonl"), "dir", 4);
    let sessions = || {
        let app = App::new();
        db::exec(&db::connect(&app).unwrap(), "DELETE FROM msgs", &[]).unwrap();
        db::exec(&db::connect(&app).unwrap(), "DELETE FROM files", &[]).unwrap();
        ingest(&app).unwrap();
        rows(&app, "SELECT session FROM msgs ORDER BY ts")
    };
    assert_eq!(sessions(), json!([["own"]]));
    std::fs::write(
        home.join(".pi/agent/settings.json"),
        json!({"sessionDir": "~/elsewhere"}).to_string(),
    )
    .unwrap();
    assert_eq!(sessions(), json!([["own"], ["set"]]));
    std::env::set_var("PI_CODING_AGENT_SESSION_DIR", home.join("other"));
    assert_eq!(sessions(), json!([["own"], ["env"]]));
    std::env::remove_var("PI_CODING_AGENT_SESSION_DIR");
    std::env::set_var("PI_CODING_AGENT_DIR", "~/pi2");
    assert_eq!(sessions(), json!([["dir"]]));
}

#[test]
fn command_code_counts_the_cache_apart_from_the_input() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut lines = cmd_session(MAIN);
    // only Pi says that these carry the prompt
    lines.insert(
        1,
        message("b0", 0, json!({"role": "system", "content": "a notice"})),
    );
    save(&cmd_file(&env, &format!("{MAIN}.jsonl")), &lines);
    ingest(&app).unwrap();
    let r = by_src(&app, "commandcode");
    assert_eq!(r["fixed"]["measured"], 0);
    assert_eq!(
        rows(
            &app,
            "SELECT session, model, inp, cw5, cr, out, usd, project, src FROM msgs ORDER BY ts"
        ),
        json!([
            [
                MAIN,
                "moonshotai/Kimi-K9",
                90,
                10,
                900,
                40,
                0.125,
                "/work/shop",
                "commandcode"
            ],
            [
                MAIN,
                "moonshotai/Kimi-K9",
                2000,
                0,
                0,
                60,
                null,
                "/work/shop",
                "commandcode"
            ]
        ])
    );
    // a tool result comes as a user message, and nobody typed it
    assert_eq!(
        rows(&app, "SELECT chars, src FROM prompts"),
        json!([[5, "commandcode"]])
    );
    assert_eq!(
        rows(&app, "SELECT name, result_chars, input_head FROM tools"),
        json!([["read_file", "print(1)".len(), "/work/shop/a.py"]])
    );
}

#[test]
fn command_code_clones_and_companion_files_add_nothing() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    save(
        &cmd_file(&env, &format!("{MAIN}.jsonl")),
        &cmd_session(MAIN),
    );
    ingest(&app).unwrap();
    save(
        &cmd_file(&env, &format!("{FORK}.jsonl")),
        &cmd_session(FORK),
    );
    let other = [
        header("other"),
        reply("z1", 90, usage(1, 1, 0, 0, 0.1), json!([])),
    ];
    for kind in ["checkpoints", "prompts"] {
        save(&cmd_file(&env, &format!("{MAIN}.{kind}.jsonl")), &other);
    }
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT session, COUNT(*) FROM msgs GROUP BY 1"),
        json!([[MAIN, 2]])
    );
}

#[test]
fn a_model_without_a_price_costs_what_the_agent_says() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    save(&pi_file(&env, MAIN), &pi_session());
    ingest(&app).unwrap();
    let r = by_src(&app, "pi");
    let cost = r["kpi_range"]["cost"].as_f64().unwrap();
    assert!((cost - 0.75).abs() < 1e-9, "{cost}");
    assert_eq!(r["unpriced"], json!([]));
    // and it is shared out among the kinds of token
    let session = &r["sessions"][0];
    let parts = ["c_inp", "c_out", "c_think", "c_cr", "c_cw"].map(|k| session[k].as_f64().unwrap());
    assert!(parts.iter().all(|x| *x > 0.0), "{session}");
    assert!((parts.iter().sum::<f64>() - 0.75).abs() < 1e-9, "{session}");

    // our own price wins, and one request without a cost brings the notice back
    std::fs::write(
        env.app_path("prices.local.json"),
        json!({"acme-9": {"input": 1000, "output": 0, "cache_read": 0, "cache_write_5m": 0, "cache_write_1h": 0}}).to_string(),
    )
    .unwrap();
    let r = by_src(&app, "pi");
    let cost = r["kpi_range"]["cost"].as_f64().unwrap();
    assert!((cost - 0.9).abs() < 1e-9, "{cost}");
    std::fs::remove_file(env.app_path("prices.local.json")).unwrap();
    let con = db::connect(&app).unwrap();
    db::exec(&con, "UPDATE msgs SET usd=NULL WHERE inp=400", &[]).unwrap();
    let r = by_src(&app, "pi");
    assert_eq!(r["unpriced"][0]["model"], "acme-9");
}

#[test]
fn a_cost_of_zero_only_counts_for_a_model_named_free() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    // Pi writes zero for a model of the user's own provider without a price too
    let of = |s: i64, model: &str| {
        let mut r = reply("a", s, usage(1000, 0, 0, 0, 0.0), json!([]));
        r["message"]["model"] = json!(model);
        r
    };
    save(
        &pi_file(&env, MAIN),
        &[header(MAIN), of(1, "acme-9"), of(2, "acme-9:free")],
    );
    let mut lines = cmd_session(FORK);
    lines.last_mut().unwrap()["model"] = json!("MiniMax-M9-Free");
    save(&cmd_file(&env, &format!("{FORK}.jsonl")), &lines);
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT model, usd FROM msgs ORDER BY src, model"),
        json!([
            ["MiniMax-M9-Free", 0.0],
            ["moonshotai/Kimi-K9", 0.125],
            ["acme-9", null],
            ["acme-9:free", 0.0]
        ])
    );
    let r = by_src(&app, ALL);
    let unpriced = r["unpriced"].as_array().unwrap();
    assert_eq!(unpriced.len(), 1, "{unpriced:?}");
    assert_eq!(unpriced[0]["model"], "acme-9");
}

#[test]
fn the_fixed_cost_of_all_is_the_one_of_an_agent_that_logs_what_it_loads() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    save(
        &cmd_file(&env, &format!("{FORK}.jsonl")),
        &cmd_session(FORK),
    );
    ingest(&app).unwrap();
    assert_eq!(by_src(&app, ALL)["fixed"]["agent"], "commandcode");
    save(&pi_file(&env, MAIN), &pi_session());
    ingest(&app).unwrap();
    assert_eq!(by_src(&app, ALL)["fixed"]["agent"], "pi");
}

#[test]
fn the_fixed_cost_without_a_price_is_part_of_what_the_agent_says() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let reply = |s: i64, inp: i64, read: i64, cost: f64| {
        reply("a", s, usage(inp, 0, read, 0, cost), json!([]))
    };
    // 1000 tokens before the conversation: all of the first request, half of the next one, a quarter of the last one
    save(
        &pi_file(&env, MAIN),
        &[
            header(MAIN),
            reply(1, 1000, 0, 0.001),
            reply(2, 0, 2000, 0.001),
            reply(3, 0, 4000, 0.002),
        ],
    );
    ingest(&app).unwrap();
    let r = by_src(&app, "pi");
    let fixed = &r["fixed"];
    assert_eq!(json!([fixed["agent"], fixed["base"]]), json!(["pi", 1000]));
    let figures = ["cost", "share"].map(|k| fixed[k].as_f64().unwrap());
    assert!(
        (figures[0] - 0.002).abs() < 1e-9 && (figures[1] - 50.0).abs() < 1e-6,
        "{figures:?}"
    );
}

/// The skills Pi offers to the model: name, characters and file of each one.
fn skills(list: &[(&str, usize, &str)]) -> String {
    let row = |name: &str, about: &str, file: &str| {
        format!("  <skill>\n    <name>{name}</name>\n    <description>{about}</description>\n    <location>{file}</location>\n  </skill>\n")
    };
    let rows: String = list
        .iter()
        .map(|(name, size, file)| row(name, &"d".repeat(size - row(name, "", file).len()), file))
        .collect();
    format!("<skills>\nUse the read tool to load a skill's file.\n\n<available_skills>\n{rows}</available_skills>\n</skills>")
}

fn loads(id: &str, s: i64, sections: Value, tools: Value) -> Value {
    message(
        id,
        s,
        json!({"role": "system", "content": "", "sections": sections, "toolsAdded": tools}),
    )
}

#[test]
fn pi_tells_apart_what_a_session_loads() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let tool = |name: &str, size: usize| {
        let empty = json!({"name": name, "description": ""}).to_string().len();
        json!({"name": name, "description": "x".repeat(size - empty)})
    };
    let text = |size: usize| "x".repeat(size);
    let list = skills(&[
        ("pdf", 2000, "/h/.pi/agent/skills/pdf/SKILL.md"),
        ("notes", 1000, r"C:\h\.pi\agent\skills\team-notes\SKILL.md"),
    ]);
    let around = list.len() - 3000;
    let reply =
        |s: i64, inp: i64, read: i64| reply("a", s, usage(inp, 10, read, 0, 0.1), json!([]));
    let start = |s: i64| {
        loads(
            "a",
            s,
            // "rules" is a section of its own prompt, not a folder of rules
            json!({"preamble": text(1000), "rules": text(600), "mcp_servers": text(400),
                "project_context": text(1200), "skills": list, "docs": null}),
            json!([
                tool("bash", 2400),
                tool("read", 1600),
                tool("mcp__docs__search", 800)
            ]),
        )
    };
    let change = loads(
        "a",
        3,
        json!({"skills": text(9000), "addendum": text(9000)}),
        json!([tool("mcp__other__x", 9000)]),
    );
    let lines = [
        header(MAIN),
        start(1),
        reply(2, 5000, 0),
        change,
        reply(4, 100, 6000),
    ];
    save(&pi_file(&env, MAIN), &lines);
    // from before Pi wrote it down, opened again with a version that does
    let old = [
        header(FORK),
        reply(11, 5000, 0),
        start(12),
        reply(13, 100, 6000),
    ];
    save(&pi_file(&env, FORK), &old);
    ingest(&app).unwrap();
    assert_eq!(
        rows(
            &app,
            "SELECT session, kind, chars, names, src FROM startup ORDER BY kind"
        ),
        json!([
            [MAIN, "project_md", 1200, null, "pi"],
            [
                MAIN,
                "skills",
                3000 + around,
                r#"{"pdf":2000,"notes":1000}"#,
                "pi"
            ],
            [MAIN, "system", 2000, null, "pi"],
        ])
    );
    let r = by_src(&app, "pi");
    let fixed = &r["fixed"];
    assert_eq!(
        json!([
            fixed["base"],
            fixed["sessions"],
            fixed["listed"],
            fixed["measured"]
        ]),
        json!([5000, 2, 1, 1])
    );
    let parts = fixed["parts"].as_array().unwrap();
    let of = |k: &str| {
        let part = parts.iter().find(|p| p["k"] == k);
        part.unwrap_or_else(|| panic!("{k}: {parts:?}"))["tokens"]
            .as_i64()
            .unwrap()
    };
    assert_eq!(
        ["system", "builtin", "project_md", "mcp:docs"].map(of),
        [500, 1000, 300, 200]
    );
    assert_eq!(of("skills"), (3000 + around as i64 + 2) / 4);
    let sum: i64 = parts.iter().map(|p| p["tokens"].as_i64().unwrap()).sum();
    assert!((sum - 5000).abs() <= 3, "{parts:?}");
    assert!(of("first") > 0);
}

#[test]
fn pi_skills_never_used_get_their_own_card() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let folder = "/h/.pi/agent/skills";
    let file = |end: &str| format!("{folder}/{end}");
    let files = [
        "pdf/SKILL.md",
        "team-notes/SKILL.md",
        "review.md",
        "ship/SKILL.md",
        "ads/SKILL.md",
        "seo/SKILL.md",
    ]
    .map(file);
    let names = ["pdf", "notes", "review", "ship", "ads", "seo"];
    let offer: Vec<(&str, usize, &str)> = names
        .iter()
        .zip(&files)
        .map(|(name, file)| (*name, 5000, file.as_str()))
        .collect();
    let read = |id: &str, args: Value| json!({"type": "toolCall", "id": id, "name": "read", "arguments": args});
    for (i, days) in [20, 3, 2, 1].into_iter().enumerate() {
        let id = format!("{}{i}", &MAIN[..MAIN.len() - 1]);
        let s = -days * 86_400;
        let typed = format!(
            "<skill name=\"ship\" location=\"{}\">\nSECRET\n</skill>\n\nnow",
            files[3]
        );
        let calls = json!([
            read("c1", json!({"path": files[0]})),
            // its folder has another name
            read("c2", json!({"command": format!("cat {} | head", files[1])})),
            read("c3", json!({"path": files[2].replace('/', "\\")})),
            read("c4", json!({"path": "/work/shop/README.md"})),
        ]);
        save(
            &pi_file(&env, &id),
            &[
                header(&id),
                loads("a0", s, json!({"skills": skills(&offer)}), json!([])),
                message("a1", s + 1, json!({"role": "user", "content": typed})),
                // a change only brings the sections that change
                loads("a2", s + 2, json!({"model": "acme-9"}), json!([])),
                reply("a3", s + 3, usage(20_000, 10, 0, 0, 0.1), calls),
            ],
        );
    }
    ingest(&app).unwrap();
    for src in ["pi", ALL] {
        let r = data_by(&app, &Ctx::new(), 30, ALL, &app.cut_default(), src).unwrap();
        let card = cards(&r)
            .into_iter()
            .find(|x| x["id"] == "pi-unused-skills")
            .unwrap_or_else(|| panic!("{src}"));
        let text = |k: &str| card[k].as_str().unwrap();
        assert!(text("title").starts_with("Pi: "), "{}", text("title"));
        assert!(text("title").contains("2 skill(s)"), "{}", text("title"));
        assert!(text("prompt").contains(": ads, seo."), "{}", text("prompt"));
        let all = card.to_string();
        assert!(all.contains("pi config"), "{all}");
        assert!(!all.contains("odex") && !all.contains(".claude"), "{all}");
    }
}

#[test]
fn each_one_has_its_filter_report_and_cards() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let ctx = Ctx::new();
    save(&pi_file(&env, MAIN), &pi_session());
    save(
        &cmd_file(&env, &format!("{FORK}.jsonl")),
        &cmd_session(FORK),
    );
    env.write(
        "s.jsonl",
        &[rec(
            "11111111-1111-4111-a111-111111111111",
            &now_ts(0),
            "m1",
        )],
    );
    ingest(&app).unwrap();
    assert_eq!(by_src(&app, ALL)["sources"].as_array().unwrap().len(), 3);
    let month = Utc::now().format("%Y-%m").to_string();
    for (src, name, session) in [("pi", "Pi", MAIN), ("commandcode", "Command Code", FORK)] {
        let r = by_src(&app, src);
        assert_eq!(r["kpi_range"]["sessions"], 1);
        assert_eq!(r["sessions"][0]["session"], session);
        assert!(!cards(&r).is_empty());
        for c in cards(&r) {
            assert!(c["id"].as_str().unwrap().starts_with(&format!("{src}-")));
            assert!(c["title"]
                .as_str()
                .unwrap()
                .starts_with(&format!("{name}: ")));
            assert!(!c.to_string().contains("OpenCode"), "{c}");
        }
        let text = report_by(&app, &ctx, &month, "session", ALL, true, src).unwrap();
        let r: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(r["rows"].as_array().unwrap().len(), 1);
        assert_eq!(r["rows"][0]["agent"], src);
    }
}

#[test]
fn pi_cards_with_something_to_improve() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let big = "x".repeat(20_001);
    let mut lines = vec![header(MAIN)];
    for i in 0..3 {
        let id = format!("call_{i}");
        lines.push(reply(
            "a",
            10 * i,
            usage(200_000, 100, 0, 0, 1.0),
            json!([call(&id, "ls")]),
        ));
        let mut r = result("b", 10 * i + 1, &id, &big, false);
        r["message"]["usage"] = usage(150_000, 100, 0, 0, 1.0);
        lines.push(r);
    }
    save(&pi_file(&env, MAIN), &lines);
    std::fs::write(
        PathBuf::from(&env.home).join(".pi/agent/AGENTS.md"),
        "y".repeat(9000),
    )
    .unwrap();
    ingest(&app).unwrap();
    let recs = cards(&by_src(&app, "pi"));
    for id in ["ctx", "cache", "subagents", "tool-output", "agents-md"] {
        let id = format!("pi-{id}");
        let c = recs
            .iter()
            .find(|x| x["id"] == json!(id))
            .unwrap_or_else(|| panic!("{id}"));
        assert_eq!(c["status"], "todo", "{id}");
        let text = c.to_string();
        assert!(!text.contains("opencode") && !text.contains("OpenCode"));
    }
}
