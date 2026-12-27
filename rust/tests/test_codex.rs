mod support;

use chrono::{Duration, NaiveDate, Utc};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use support::*;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::{data_by, year_by, year_card};
use tokenometro::db;
use tokenometro::ingest::ingest;
use tokenometro::paths;
use tokenometro::prices::{cost_expr, load_prices, unpriced_indices};
use tokenometro::pyfmt::Obj;
use tokenometro::reports::{digest, report_by};

const MAIN: &str = "0000aaaa-0000-7000-8000-000000000001";
const SUB: &str = "0000aaaa-0000-7000-8000-000000000002";
const CLAUDE_A: &str = "11111111-1111-4111-a111-111111111111";
const CLAUDE_B: &str = "22222222-2222-4222-a222-222222222222";

fn ts(s: i64) -> String {
    (Utc::now().date_naive().and_hms_opt(12, 0, 0).unwrap() + Duration::seconds(s))
        .format("%Y-%m-%dT%H:%M:%S.000Z")
        .to_string()
}

fn usage(inp: i64, cached: i64, out: i64, reasoning: i64) -> Value {
    json!({"input_tokens": inp, "cached_input_tokens": cached, "cache_write_input_tokens": 0,
        "output_tokens": out, "reasoning_output_tokens": reasoning, "total_tokens": inp + out})
}

fn line(s: i64, kind: &str, payload: Value) -> String {
    json!({"timestamp": ts(s), "type": kind, "payload": payload}).to_string()
}

fn count(s: i64, total: Value, last: Value) -> String {
    line(
        s,
        "event_msg",
        json!({"type": "token_count", "info": {"total_token_usage": total, "last_token_usage": last}}),
    )
}

fn message(s: i64, text: &str) -> String {
    line(
        s,
        "response_item",
        json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]}),
    )
}

fn response(s: i64, thread: &str, id: &str, usage: Value) -> String {
    line(
        s,
        "token_usage_record",
        json!({"thread_id": thread, "session_id": MAIN, "turn_id": "t1", "response_id": id, "usage": usage}),
    )
}

fn main_session() -> Vec<String> {
    vec![
        line(
            0,
            "session_meta",
            json!({"id": MAIN, "session_id": MAIN, "cwd": "/work/demo",
                "originator": "codex_work_desktop", "git": {"branch": "feature/ABC-7"}}),
        ),
        line(
            1,
            "turn_context",
            json!({"turn_id": "t1", "cwd": "/work/demo", "model": "gpt-9"}),
        ),
        message(
            2,
            "<environment_context><cwd>/work/demo</cwd></environment_context>",
        ),
        message(3, "fix the login form"),
        line(
            4,
            "response_item",
            json!({"type": "custom_tool_call", "call_id": "call_1", "name": "exec", "input": "git status --short"}),
        ),
        line(
            5,
            "response_item",
            json!({"type": "custom_tool_call_output", "call_id": "call_1",
                "output": [{"type": "input_text", "text": "M login.py"}]}),
        ),
        response(6, MAIN, "resp_1", usage(1000, 600, 50, 20)),
        count(6, usage(1000, 600, 50, 0), usage(1000, 600, 50, 0)),
        response(7, MAIN, "resp_2", usage(2000, 1500, 100, 0)),
    ]
}

fn write_lines(path: &Path, lines: &[String]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut text = lines.join("\n");
    text.push('\n');
    std::fs::write(path, text).unwrap();
}

fn append(path: &Path, lines: &[String]) {
    let mut text = std::fs::read_to_string(path).unwrap();
    text.push_str(&lines.join("\n"));
    text.push('\n');
    std::fs::write(path, text).unwrap();
}

fn rollout(env: &Env, name: &str, lines: &[String]) -> PathBuf {
    let path = Path::new(&env.home)
        .join(".codex/sessions")
        .join(Utc::now().format("%Y/%m/%d").to_string())
        .join(format!("rollout-{}.jsonl", name));
    write_lines(&path, lines);
    path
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

const RESPONSES: &str = "SELECT id, session, model FROM msgs ORDER BY id";

fn both_responses() -> Value {
    json!([["resp_1", MAIN, "gpt-9"], ["resp_2", MAIN, "gpt-9"]])
}

#[test]
fn reads_each_response_once() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    rollout(&env, "main", &main_session());
    write_lines(
        &Path::new(&env.home).join(".codex/session_index.jsonl"),
        &[json!({"id": MAIN, "thread_name": "Fix the login"}).to_string()],
    );
    ingest(&app).unwrap();
    assert_eq!(
        rows(
            &app,
            "SELECT id, session, model, inp, cr, out, think, sidechain, src, branch FROM msgs ORDER BY id"
        ),
        json!([
            ["resp_1", MAIN, "gpt-9", 400, 600, 50, 20, 0, "codex", "feature/ABC-7"],
            ["resp_2", MAIN, "gpt-9", 500, 1500, 100, 0, 0, "codex", "feature/ABC-7"]
        ])
    );
    // the injected environment context is not a message of the user
    assert_eq!(
        rows(&app, "SELECT chars, src FROM prompts"),
        json!([["fix the login form".len(), "codex"]])
    );
    assert_eq!(
        rows(
            &app,
            "SELECT name, msg_id, result_chars, input_head, src FROM tools"
        ),
        json!([[
            "exec",
            "resp_1",
            "M login.py".len(),
            "git status --short",
            "codex"
        ]])
    );
    assert_eq!(
        rows(&app, "SELECT title FROM titles"),
        json!([["Fix the login"]])
    );
    assert_eq!(ingest(&app).unwrap(), 0);
}

#[test]
fn cached_input_is_not_charged_twice() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    std::fs::write(
        env.app_path("prices.json"),
        json!({"gpt-9": {"input": 2, "output": 10, "cache_read": 0.2, "cache_write_5m": 2, "cache_write_1h": 2}})
            .to_string(),
    )
    .unwrap();
    rollout(&env, "main", &main_session());
    ingest(&app).unwrap();
    let sql = format!(
        "SELECT SUM({}) FROM msgs",
        cost_expr(&load_prices(&app.paths))
    );
    let cost = rows(&app, &sql)[0][0].as_f64().unwrap();
    let expected = (900.0 * 2.0 + 2100.0 * 0.2 + 150.0 * 10.0) / 1e6;
    assert!((cost - expected).abs() < 1e-12, "{} {}", cost, expected);
}

#[test]
fn a_thread_read_in_two_passes_keeps_model_and_session() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let lines = main_session();
    let path = rollout(&env, "main", &lines[..7]);
    ingest(&app).unwrap();
    append(&path, &lines[7..]);
    ingest(&app).unwrap();
    assert_eq!(rows(&app, RESPONSES), both_responses());
}

#[test]
fn duplicate_records_count_once() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut lines = main_session();
    lines.push(lines[6].clone());
    lines.push(lines[8].clone());
    rollout(&env, "main", &lines);
    rollout(&env, "copy", &main_session());
    ingest(&app).unwrap();
    assert_eq!(rows(&app, RESPONSES), both_responses());
    assert_eq!(rows(&app, "SELECT COUNT(*) FROM prompts"), json!([[1]]));
    assert_eq!(rows(&app, "SELECT COUNT(*) FROM tools"), json!([[1]]));
}

#[test]
fn the_automatic_review_hangs_from_its_session() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    rollout(&env, "main", &main_session());
    rollout(
        &env,
        "review",
        &[
            line(
                10,
                "session_meta",
                json!({"id": SUB, "session_id": MAIN, "parent_thread_id": MAIN,
                    "cwd": "/work/demo", "thread_source": "guardian_review"}),
            ),
            line(
                11,
                "turn_context",
                json!({"turn_id": "t9", "model": "codex-auto-review"}),
            ),
            count(11, usage(3000, 2100, 150, 0), usage(2000, 1500, 100, 0)),
            message(12, "review this command"),
            response(13, SUB, "resp_9", usage(800, 0, 10, 0)),
        ],
    );
    ingest(&app).unwrap();
    assert_eq!(
        rows(
            &app,
            "SELECT session, sidechain, agent, model FROM msgs WHERE id NOT IN ('resp_1','resp_2')"
        ),
        json!([[MAIN, 1, SUB, "codex-auto-review"]])
    );
    // the review request is not a message of the user
    assert_eq!(rows(&app, "SELECT COUNT(*) FROM prompts"), json!([[1]]));
}

#[test]
fn older_rollouts_use_the_running_counts() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let first = || usage(1000, 600, 50, 0);
    rollout(
        &env,
        "old",
        &[
            line(0, "session_meta", json!({"id": MAIN, "cwd": "/work/demo"})),
            line(1, "turn_context", json!({"model": "gpt-9"})),
            count(2, first(), first()),
            count(3, first(), first()),
            count(4, usage(3000, 2100, 150, 0), usage(2000, 1500, 100, 0)),
            line(5, "event_msg", json!({"type": "token_count", "info": null})),
        ],
    );
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT inp, cr, out FROM msgs ORDER BY ts"),
        json!([[400, 600, 50], [500, 1500, 100]])
    );
}

#[test]
fn a_record_that_arrives_later_replaces_its_running_count() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let lines = main_session();
    let mut start = lines[..6].to_vec();
    start.push(count(5, usage(1000, 600, 50, 0), usage(1000, 600, 50, 0)));
    let path = rollout(&env, "main", &start);
    ingest(&app).unwrap();
    assert_eq!(rows(&app, "SELECT COUNT(*) FROM msgs"), json!([[1]]));
    append(&path, &lines[6..]);
    ingest(&app).unwrap();
    assert_eq!(rows(&app, RESPONSES), both_responses());
}

#[test]
fn a_fork_that_replays_its_parent_adds_nothing() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    rollout(&env, "main", &main_session());
    rollout(
        &env,
        "sub",
        &[
            line(
                10,
                "session_meta",
                json!({"id": SUB, "session_id": MAIN, "parent_thread_id": MAIN}),
            ),
            // a call of the first reply, which is not repeated
            main_session()[4].clone(),
            response(11, MAIN, "resp_2", usage(2000, 1500, 100, 0)),
        ],
    );
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT id, sidechain FROM msgs ORDER BY id"),
        json!([["resp_1", 0], ["resp_2", 0]])
    );
    assert_eq!(
        rows(&app, "SELECT id, msg_id FROM tools"),
        json!([["call_1", "resp_1"]])
    );
}

#[test]
fn a_fork_read_first_does_not_say_where_its_parent_was_opened() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    rollout(&env, "main", &main_session());
    ingest(&app).unwrap();
    // the archived ones are read first; a fork copies the replies of its parent with the time of the copy
    let fork = [
        line(
            10,
            "session_meta",
            json!({"id": SUB, "forked_from_id": MAIN, "cwd": "/work/demo", "originator": "codex_cli_rs"}),
        ),
        line(
            10,
            "session_meta",
            json!({"id": MAIN, "session_id": MAIN, "cwd": "/work/demo", "originator": "codex_work_desktop"}),
        ),
        response(10, MAIN, "resp_1", usage(1000, 600, 50, 20)),
        response(10, MAIN, "resp_2", usage(2000, 1500, 100, 0)),
    ];
    let archived = Path::new(&env.home).join(".codex/archived_sessions/rollout-fork.jsonl");
    write_lines(&archived, &fork);
    ingest(&app).unwrap();
    // read by a version that did not keep it
    let raw = rusqlite::Connection::open(&app.paths.db).unwrap();
    raw.execute_batch("ALTER TABLE msgs DROP COLUMN effort; ALTER TABLE msgs DROP COLUMN origin")
        .unwrap();
    drop(raw);
    let app = App::new();
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT id, origin FROM msgs ORDER BY id"),
        json!([
            ["resp_1", "codex_work_desktop"],
            ["resp_2", "codex_work_desktop"]
        ])
    );
}

#[test]
fn a_shell_command_list_reads_as_a_command() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut lines = main_session();
    let arguments = json!({"command": ["bash", "-lc", "git status"], "workdir": "/work"});
    lines.insert(
        6,
        line(
            5,
            "response_item",
            json!({"type": "function_call", "call_id": "call_2", "name": "shell",
                "arguments": arguments.to_string()}),
        ),
    );
    rollout(&env, "main", &lines);
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT input_head FROM tools WHERE id='call_2'"),
        json!([["bash -lc git status"]])
    );
}

#[test]
fn the_filter_separates_both_agents_everywhere() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let ctx = Ctx::new();
    rollout(&env, "main", &main_session());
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
    assert_eq!(sources, ["claude", "codex"]);
    assert_eq!(all["kpi_range"]["sessions"], 2);

    let codex = by_src(&app, 7, "codex");
    assert_eq!(codex["kpi_range"]["sessions"], 1);
    let sessions = codex["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["session"], MAIN);
    let ids = card_ids(&codex);
    assert!(
        !ids.is_empty() && ids.iter().all(|x| x.starts_with("codex-")),
        "{:?}",
        ids
    );

    let claude = by_src(&app, 7, "claude");
    assert_eq!(claude["kpi_range"]["turns"], 1);
    assert!(!card_ids(&claude).iter().any(|x| x.starts_with("codex-")));
    assert_eq!(by_src(&app, 7, "nope")["src"], ALL);

    let today: NaiveDate = Utc::now().date_naive();
    let year = |src| Value::Object(year_by(&app, &ctx, ALL, today, src).unwrap());
    assert_ne!(year("claude"), year("codex"));
    let mut both: Vec<Value> = year_card(&app, &ctx, today).unwrap()["sources"]
        .as_array()
        .unwrap()
        .clone();
    both.sort_by_key(|x| x.to_string());
    assert_eq!(both, [json!("claude"), json!("codex")]);

    let month = Utc::now().format("%Y-%m").to_string();
    let text = report_by(&app, &ctx, &month, "session", ALL, true, "codex").unwrap();
    let r: Value = serde_json::from_str(&text).unwrap();
    let found = r["rows"].as_array().unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["session"], MAIN);
    assert_eq!(found[0]["agent"], "codex");
    assert_eq!(found[0]["messages"], 1);
    let csv = report_by(&app, &ctx, &month, "session", ALL, false, ALL).unwrap();
    let header: Vec<&str> = csv
        .trim_start_matches('\u{feff}')
        .lines()
        .next()
        .unwrap()
        .split([',', ';'])
        .collect();
    assert_eq!(
        (header[0], *header.last().unwrap()),
        ("client", "agent"),
        "{:?}",
        header
    );
}

#[test]
fn only_codex_gets_only_codex_cards() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    rollout(&env, "main", &main_session());
    ingest(&app).unwrap();
    let r = by_src(&app, 7, ALL);
    assert_eq!(r["sources"].as_array().unwrap().len(), 1);
    let ids = card_ids(&r);
    assert!(
        !ids.is_empty() && ids.iter().all(|x| x.starts_with("codex-")),
        "{:?}",
        ids
    );
}

#[test]
fn a_machine_without_either_agent_still_answers() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    assert_eq!(ingest(&app).unwrap(), 0);
    for src in [ALL, "claude", "codex"] {
        let r = by_src(&app, 30, src);
        assert_eq!(r["sources"], json!([]));
        assert_eq!(r["sessions"], json!([]));
    }
    let today = Utc::now().date_naive();
    year_by(&app, &Ctx::new(), ALL, today, ALL).unwrap();
    year_card(&app, &Ctx::new(), today).unwrap();
}

#[test]
fn cards_read_the_config_but_never_its_tables() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut lines = main_session();
    for i in 0..3 {
        lines.push(line(
            19,
            "response_item",
            json!({"type": "custom_tool_call", "call_id": format!("big_{}", i), "name": "exec", "input": "cat big"}),
        ));
        lines.push(line(
            20 + i,
            "response_item",
            json!({"type": "custom_tool_call_output", "call_id": format!("big_{}", i),
                "output": [{"type": "input_text", "text": "x".repeat(30000)}]}),
        ));
    }
    lines.push(response(
        30,
        MAIN,
        "resp_3",
        usage(200_000, 190_000, 50_000, 45_000),
    ));
    rollout(&env, "main", &lines);
    std::fs::write(
        Path::new(&env.home).join(".codex/config.toml"),
        "model = \"gpt-9\"\nmodel_reasoning_effort = \"high\"\n[mcp_servers.x.env]\nmodel_reasoning_effort = \"secret\"\n",
    )
    .unwrap();
    ingest(&app).unwrap();
    let r = by_src(&app, 7, "codex");
    let card = |id: &str| {
        r["recs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == id)
            .unwrap_or_else(|| panic!("no {} in {:?}", id, card_ids(&r)))
    };
    assert_eq!(card("codex-ctx")["status"], "todo");
    assert_eq!(card("codex-tool-output")["metric"], 3);
    let reasoning = card("codex-reasoning");
    assert_eq!(reasoning["status"], "todo");
    assert!(reasoning["prompt"]
        .as_str()
        .unwrap()
        .contains("model_reasoning_effort"));
    assert_eq!(card("codex-cache")["status"], "ok");
    assert!(!card_ids(&r).contains(&"codex-reviews".to_string()));
    let all = r["recs"].to_string();
    assert!(all.contains("high") && !all.contains("secret"));
}

#[test]
fn wsl_reads_the_windows_folder_only_when_there_is_one() {
    let _g = lock();
    let env = Env::new();
    let root = env.tmp.path().join("mnt");
    let user = |u: &str| root.join("c").join("Users").join(u).join(".codex");
    let found = || paths::windows_homes_from_wsl(&root.to_string_lossy(), ".codex", "sessions");
    std::fs::create_dir_all(user("ana").join("sessions")).unwrap();
    std::env::set_var("WSL_DISTRO_NAME", "Ubuntu");
    assert_eq!(found(), [user("ana").to_string_lossy()]);
    std::fs::create_dir_all(user("luis").join("sessions")).unwrap();
    assert!(found().is_empty());
}

#[test]
fn only_officially_published_prices() {
    let _g = lock();
    let env = Env::new();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../prices.json"),
        env.app_path("prices.json"),
    )
    .unwrap();
    let app = App::new();
    let models: Vec<Obj> = ["gpt-5.6-terra", "gpt-5.3-codex", "gpt-5.5-pro"]
        .iter()
        .map(|m| {
            json!({"model": m, "src": "codex"})
                .as_object()
                .unwrap()
                .clone()
        })
        .collect();
    assert_eq!(unpriced_indices(&models, &load_prices(&app.paths)), [2]);
}

#[test]
fn a_database_from_before_codex_is_migrated() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write("s.jsonl", &paused(CLAUDE_A, 1));
    ingest(&app).unwrap();
    let raw = rusqlite::Connection::open(&app.paths.db).unwrap();
    raw.execute_batch(
        "DROP INDEX IF EXISTS i_msgs_src; ALTER TABLE msgs DROP COLUMN src; ALTER TABLE tools DROP COLUMN src;
         ALTER TABLE prompts DROP COLUMN src; DROP TABLE codex_files;",
    )
    .unwrap();
    drop(raw);
    let app = App::new();
    let sql = "SELECT src, COUNT(*) FROM msgs GROUP BY src ORDER BY src";
    ingest(&app).unwrap();
    assert_eq!(rows(&app, sql), json!([["claude", 2]]));
    rollout(&env, "main", &main_session());
    ingest(&app).unwrap();
    assert_eq!(rows(&app, sql), json!([["claude", 2], ["codex", 2]]));
}

#[test]
fn each_reply_keeps_the_effort_of_its_turn_and_the_program_of_its_session() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let turn = |s: i64, effort: Value| {
        let of = json!({"turn_id": "t", "cwd": "/work/demo", "model": "gpt-9", "effort": effort});
        line(s, "turn_context", of)
    };
    let mut lines = main_session();
    lines.extend([
        turn(10, json!("high")),
        response(11, MAIN, "resp_3", usage(1000, 0, 50, 20)),
        turn(12, Value::Null),
        response(13, MAIN, "resp_4", usage(1000, 0, 50, 20)),
    ]);
    rollout(&env, "main", &lines);
    ingest(&app).unwrap();
    let sql = "SELECT id, effort, origin FROM msgs ORDER BY id";
    let kept = json!([
        ["resp_1", null, "codex_work_desktop"],
        ["resp_2", null, "codex_work_desktop"],
        ["resp_3", "high", "codex_work_desktop"],
        ["resp_4", null, "codex_work_desktop"]
    ]);
    assert_eq!(rows(&app, sql), kept);
    let calls = "SELECT id, msg_id FROM tools";
    let linked = rows(&app, calls);
    // read by a version that did not keep them
    let raw = rusqlite::Connection::open(&app.paths.db).unwrap();
    raw.execute_batch("ALTER TABLE msgs DROP COLUMN effort; ALTER TABLE msgs DROP COLUMN origin")
        .unwrap();
    drop(raw);
    let app = App::new();
    ingest(&app).unwrap();
    assert_eq!(rows(&app, sql), kept);
    assert_eq!(rows(&app, calls), linked);
}

#[test]
fn codex_never_changes_the_claude_figures() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write("a.jsonl", &paused(CLAUDE_A, 5));
    // different sizes: with a tie, the largest session depends on the index SQLite picks
    env.write("b.jsonl", &paused_cw(CLAUDE_B, 1, 3_000_000));
    ingest(&app).unwrap();
    let before = by_src(&app, 30, "claude");
    let unfiltered = by_src(&app, 30, ALL);
    rollout(&env, "main", &main_session());
    ingest(&app).unwrap();
    let after = by_src(&app, 30, "claude");
    for key in ["kpi_range", "sessions", "models", "recs"] {
        assert_eq!(before[key], unfiltered[key], "{}", key);
        assert_eq!(before[key], after[key], "{}", key);
    }
    let cards: Value = by_src(&app, 30, ALL)["recs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| !x["id"].as_str().unwrap().starts_with("codex-"))
        .cloned()
        .collect();
    assert_eq!(cards, before["recs"]);
}

#[test]
fn the_report_command_rejects_an_unknown_agent() {
    let _g = lock();
    let _env = Env::new();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_tokenometro"))
        .args(["report", "--agent", "nope"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let text = String::from_utf8_lossy(&out.stderr) + String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("--agent"), "{}", text);
}

#[test]
fn a_thread_resumed_on_a_newer_version_keeps_its_earlier_turns() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let lines = main_session();
    let turn = |s: i64| {
        line(
            s,
            "turn_context",
            json!({"cwd": "/work/demo", "model": "gpt-9"}),
        )
    };
    let mut start = lines[..6].to_vec();
    start.push(count(6, usage(100, 0, 10, 0), usage(100, 0, 10, 0)));
    start.push(turn(7));
    start.push(count(8, usage(300, 0, 30, 0), usage(200, 0, 20, 0)));
    let path = rollout(&env, "main", &start);
    ingest(&app).unwrap();
    append(
        &path,
        &[
            turn(9),
            count(10, usage(600, 0, 60, 0), usage(300, 0, 30, 0)),
            response(10, MAIN, "resp_1", usage(300, 0, 30, 0)),
            response(11, MAIN, "resp_2", usage(400, 0, 40, 0)),
        ],
    );
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT inp, out FROM msgs ORDER BY ts, inp"),
        json!([[100, 10], [200, 20], [300, 30], [400, 40]])
    );
}

/// What Codex writes before the first answer of a thread, and one of its lists again after it.
fn loaded_session() -> Vec<String> {
    let block = |s: i64, role: &str, text: String| {
        let content = json!([{"type": "input_text", "text": text}]);
        let message = json!({"type": "message", "role": role, "content": content});
        line(s, "response_item", message)
    };
    let tagged = |tag: &str, size: usize| {
        let around = 2 * tag.len() + 5;
        format!("<{tag}>{}</{tag}>", "x".repeat(size - around))
    };
    let skill = |name: &str, size: usize| {
        let head = format!("- {name}: ");
        format!("{head}{}", "d".repeat(size - 1 - head.len()))
    };
    let skills = |rows: &[String]| {
        format!(
            "<skills_instructions>\n### Skill roots\n- `r0` = `/h/.codex/skills`\n### Available skills\n{}\n\
             ### How to use skills\n- Discovery: read SKILL.md\n</skills_instructions>",
            rows.join("\n")
        )
    };
    // {"name":"exec","x":"…"}
    let tool = |name: &str, size: usize| {
        let empty = json!({"name": name, "x": ""}).to_string().len();
        json!({"name": name, "x": "x".repeat(size - empty)})
    };
    let base = "b".repeat(20_000);
    vec![
        line(
            0,
            "session_meta",
            json!({"id": MAIN, "session_id": MAIN, "cwd": "/work/demo",
                "base_instructions": {"text": base}}),
        ),
        line(
            0,
            "response_item",
            json!({"type": "additional_tools", "role": "developer",
                "tools": [tool("functions", 12_000), tool("mcp__repl", 4_000)]}),
        ),
        // the log repeats the instructions as a message
        block(0, "developer", "b".repeat(20_000)),
        block(0, "developer", tagged("permissions instructions", 2_000)),
        block(0, "developer", tagged("app-context", 1_600)),
        block(
            0,
            "developer",
            skills(&[skill("pdf", 2_000), skill("team:ship", 2_400)]),
        ),
        block(
            0,
            "user",
            format!("# AGENTS.md instructions\n{}", "a".repeat(1_975)),
        ),
        block(1, "user", tagged("environment_context", 400)),
        line(
            1,
            "turn_context",
            json!({"turn_id": "t1", "cwd": "/work/demo", "model": "gpt-5.3-codex"}),
        ),
        message(2, "fix the login form"),
        response(3, MAIN, "resp_1", usage(20_000, 4_000, 50, 0)),
        block(4, "developer", skills(&[skill("pdf", 9_000)])),
        response(5, MAIN, "resp_2", usage(30_000, 20_000, 50, 0)),
    ]
}

#[test]
fn the_codex_filter_has_its_own_fixed_cost() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write("s.jsonl", &[rec(CLAUDE_A, &now_ts(0), "m1")]);
    rollout(&env, "main", &loaded_session());
    // a fork repeats its parent's records: they are not another start of the parent
    let mut fork = loaded_session();
    fork.insert(
        0,
        line(
            0,
            "session_meta",
            json!({"id": SUB, "session_id": MAIN, "parent_thread_id": MAIN,
                "base_instructions": {"text": "small"}}),
        ),
    );
    fork.retain(|l| !l.contains("resp_"));
    rollout(&env, "a-fork", &fork);
    ingest(&app).unwrap();
    let r = by_src(&app, 7, "codex");
    let fx = r["fixed"].as_object().unwrap();
    assert_eq!(fx["agent"], "codex");
    assert_eq!(
        json!([fx["sessions"], fx["base"], fx["listed"]]),
        json!([1, 20_000, 1])
    );
    let parts: std::collections::HashMap<&str, i64> = fx["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["k"].as_str().unwrap(), p["tokens"].as_i64().unwrap()))
        .collect();
    for (k, tokens) in [
        ("system", 6_000),
        ("builtin", 3_000),
        ("mcp:repl", 1_000),
        ("project_md", 500),
    ] {
        assert_eq!(parts.get(k), Some(&tokens), "{k}: {parts:?}");
    }
    assert!((1_100..1_200).contains(&parts["skills"]), "{parts:?}");
    let sum: i64 = parts.values().sum();
    assert!((sum - 20_000).abs() <= 5, "{sum} {parts:?}");
    // the first request sends as plain input what is not in the cache yet; the second one reads it all
    let prices = load_prices(&app.paths);
    let price = prices["gpt-5.3-codex"].as_object().unwrap();
    let price = |k: &str| price[k].as_f64().unwrap() / 1e6;
    let cost = 16_000.0 * price("input") + 24_000.0 * price("cache_read");
    let shown = fx["cost"].as_f64().unwrap();
    assert!((shown - cost).abs() < 1e-9, "{shown} {cost}");
    // with both agents in the period the card stays with Claude Code
    assert_eq!(by_src(&app, 7, ALL)["fixed"]["agent"], "claude");
}

#[test]
fn the_claude_md_of_the_user_is_not_part_of_codex() {
    let _g = lock();
    let env = Env::new();
    let claude_md = Path::new(&env.home).join(".claude/CLAUDE.md");
    std::fs::write(claude_md, "x".repeat(2_000)).unwrap();
    // only the instructions are known, not what comes after them
    let mut lines = main_session();
    lines.retain(|l| !l.contains("environment_context"));
    lines[0] = line(
        0,
        "session_meta",
        json!({"id": MAIN, "session_id": MAIN, "cwd": "/work/demo",
            "base_instructions": {"text": "b".repeat(1_000)}}),
    );
    rollout(&env, "main", &lines);
    let app = App::new();
    ingest(&app).unwrap();
    let r = by_src(&app, 7, "codex");
    assert_eq!(
        r["fixed"]["parts"],
        json!([{"k": "rest", "tokens": 750}, {"k": "system", "tokens": 250}])
    );
}

#[test]
fn codex_skills_in_the_list_and_their_uses() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut lines = loaded_session();
    let command = |s: i64, id: &str, cmd: &str| {
        let input = json!({"cmd": cmd}).to_string();
        line(
            s,
            "response_item",
            json!({"type": "function_call", "call_id": id, "name": "exec_command", "arguments": input}),
        )
    };
    lines.extend([
        command(
            6,
            "c1",
            r"Get-Content -Raw 'C:\Users\x\.codex\skills\imagegen\SKILL.md'",
        ),
        // the folder of a project
        command(7, "c2", "python /work/sheets/scripts/run.py --all"),
        command(8, "c3", "cat README.md"),
        message(
            9,
            "<skill>\n<name>team:ship</name>\n<path>/h/ship/SKILL.md</path>\nSECRET</skill>",
        ),
    ]);
    rollout(&env, "main", &lines);
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT names FROM startup WHERE kind='skills'"),
        json!([[r#"{"pdf":2000,"team:ship":2400}"#]])
    );
    assert_eq!(
        rows(&app, "SELECT src, kind, name FROM used ORDER BY name"),
        json!([
            ["codex", "skills", "imagegen"],
            ["codex", "skills", "team:ship"],
        ])
    );
}

#[test]
fn codex_skills_never_used_get_their_own_card() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let day = |lines: Vec<String>, days: i64, id: &str| -> Vec<String> {
        let (now, then) = (ts(0), ts(-days * 86_400));
        lines
            .iter()
            .map(|l| {
                l.replace(&now[..10], &then[..10])
                    .replace(MAIN, id)
                    .replace("resp_", &format!("{id}_"))
                    // a list worth a card
                    .replace("- pdf: ", &format!("- pdf: {}", "p".repeat(10_000)))
            })
            .collect()
    };
    for (i, days) in [20, 3, 2, 1].into_iter().enumerate() {
        let id = format!("{}{i}", &MAIN[..MAIN.len() - 1]);
        rollout(&env, &id, &day(loaded_session(), days, &id));
    }
    ingest(&app).unwrap();
    for src in ["codex", ALL] {
        let r = by_src(&app, 30, src);
        let card = r["recs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == "codex-unused-skills")
            .unwrap_or_else(|| panic!("{src}: {:?}", card_ids(&r)));
        let text = |k: &str| card[k].as_str().unwrap();
        assert!(text("title").starts_with("Codex: "), "{}", text("title"));
        assert!(text("title").contains("2 skill(s)"), "{}", text("title"));
        assert!(
            text("prompt").contains(": pdf, team:ship."),
            "{}",
            text("prompt")
        );
        let all = card.to_string();
        assert!(
            all.contains("[[skills.config]]") && !all.contains(".claude"),
            "{all}"
        );
    }
    assert!(!card_ids(&by_src(&app, 30, "claude")).contains(&"codex-unused-skills".to_string()));
}

#[test]
fn a_codex_skill_is_also_known_by_its_folder() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let list = |title: &str, row: &str| {
        let text = format!("<skills_instructions>\n### {title}\n{row}\n</skills_instructions>");
        line(
            10,
            "response_item",
            json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": text}]}),
        )
    };
    let read = |file: &str| {
        let input = format!("shell({})", json!({"cmd": format!("cat '{file}'")}));
        line(
            11,
            "response_item",
            json!({"type": "custom_tool_call", "call_id": file, "name": "exec", "input": input}),
        )
    };
    let mut main = main_session();
    main.push(list(
        "Available skills",
        // the description can name another file: its own goes last
        "- pdf-tools: see old/SKILL.md (file: r0/pdf/SKILL.md)\n- pdf-forms: Fill it (file: r1/pdf/SKILL.md)",
    ));
    let path = rollout(&env, "main", &main);
    ingest(&app).unwrap(); // the list is kept until the skill is read, maybe hours later
    append(
        &path,
        &[
            read(r"C:\Users\x\.codex\skills\pdf\SKILL.md"),
            list(
                "Added or updated skills:",
                "- team:ship: Send it (file: r0/deploy/SKILL.md)",
            ),
            read("/h/skills/deploy/SKILL.md"),
        ],
    );
    let sub = [
        line(
            0,
            "session_meta",
            json!({"id": SUB, "session_id": MAIN, "cwd": "/work/demo"}),
        ),
        list(
            "Available skills",
            "- web-search: Find it (file: r0/search/SKILL.md)",
        ),
        read("/h/skills/search/SKILL.md"),
    ];
    rollout(&env, "sub", &sub);
    ingest(&app).unwrap();
    assert_eq!(
        rows(
            &app,
            "SELECT name FROM used WHERE src='codex' AND kind='skills' ORDER BY name"
        ),
        json!([
            ["deploy"],
            ["pdf"],
            ["pdf-forms"],
            ["pdf-tools"],
            ["search"],
            ["team:ship"],
            ["web-search"]
        ])
    );
}

#[test]
fn the_weekly_summary_takes_the_fixed_cost_from_claude_only() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write("s.jsonl", &[rec(CLAUDE_A, &now_ts(0), "m1")]);
    ingest(&app).unwrap();
    db::exec(
        &db::connect(&app).unwrap(),
        "INSERT INTO shapes(session, ts, system_chars, parts) VALUES(?,?,?,?)",
        &[db::s(CLAUDE_A), db::s(&now_ts(0)), db::i(400), db::s("{}")],
    )
    .unwrap();
    let today = tokenometro::timeutil::today_local();
    let monday = today - Duration::days(tokenometro::timeutil::weekday_mon0(today));
    let fixed = || -> Value {
        let text = digest(&app, &Ctx::new(), monday, true).unwrap();
        let d: Value = serde_json::from_str(&text).unwrap();
        json!([d["fixed_cost"]["tokens"], d["fixed_cost"]["cost_usd"]])
    };
    let claude = fixed();
    assert!(claude[0].as_f64().unwrap() > 0.0);
    rollout(&env, "main", &main_session());
    ingest(&app).unwrap();
    assert_eq!(rows(&app, "SELECT COUNT(*) FROM msgs"), json!([[3]]));
    assert_eq!(fixed(), claude);
}

// ---------------------------------------------------------------- the plan of Codex

fn at(minutes_ago: i64, kind: &str, payload: Value) -> String {
    json!({"timestamp": now_ts(minutes_ago), "type": kind, "payload": payload}).to_string()
}

fn window(pct: f64, minutes: i64, resets_in: i64) -> Value {
    let reset = (Utc::now() + Duration::minutes(resets_in)).timestamp();
    json!({"used_percent": pct, "window_minutes": minutes, "resets_at": reset})
}

/// What Codex writes after a reply; the first one of a turn may come without any count.
fn reading(minutes_ago: i64, limits: Value) -> String {
    at(
        minutes_ago,
        "event_msg",
        json!({"type": "token_count", "info": null, "rate_limits": limits}),
    )
}

/// A session that is open now: a response 20 minutes ago, before the reading, and the rest of its lines.
fn open_session(rest: &[String]) -> Vec<String> {
    let mut lines = vec![
        at(
            21,
            "session_meta",
            json!({"id": MAIN, "session_id": MAIN, "cwd": "/work/demo"}),
        ),
        at(
            21,
            "turn_context",
            json!({"turn_id": "t1", "cwd": "/work/demo", "model": "gpt-5.3-codex"}),
        ),
        spent(20, "resp_1"),
    ];
    lines.extend_from_slice(rest);
    lines
}

fn spent(minutes_ago: i64, id: &str) -> String {
    at(
        minutes_ago,
        "token_usage_record",
        json!({"thread_id": MAIN, "session_id": MAIN, "turn_id": "t1", "response_id": id,
            "usage": usage(100_000, 0, 10_000, 0)}),
    )
}

fn codex_plan(app: &App) -> Value {
    by_src(app, 30, ALL)["plan"]["codex"].clone()
}

fn kinds(plan: &Value) -> Vec<&str> {
    let windows = plan["windows"].as_array().unwrap();
    windows
        .iter()
        .map(|w| w["kind"].as_str().unwrap())
        .collect()
}

#[test]
fn the_free_plan_of_codex_has_one_window_of_30_days() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let limits = json!({"limit_id": "codex", "primary": window(50.0, 43_200, 14_400), "secondary": null,
        "plan_type": "free"});
    rollout(
        &env,
        "main",
        &open_session(&[reading(19, limits), spent(5, "resp_2")]),
    );
    ingest(&app).unwrap();
    let plan = codex_plan(&app);
    assert_eq!(kinds(&plan), ["codex:43200"], "{plan}");
    assert_eq!(plan["source"], "Codex");
    assert_eq!(plan["stale"], false);
    assert!((19..=20).contains(&plan["age_min"].as_i64().unwrap()));
    let w = &plan["windows"][0];
    assert_eq!(w["pct"], 50.0);
    assert!((14_398..=14_400).contains(&w["reset_min"].as_i64().unwrap()));
    // half the plan went in the first response: the second one takes the other half
    let (cost, cap) = (w["cost"].as_f64().unwrap(), w["cap"].as_f64().unwrap());
    assert!(cost > 0.0 && (cap - cost).abs() < 1e-9, "{w}");
    assert_eq!(w["pct_now"], 100.0);
    assert_eq!(w["full"], true);
}

#[test]
fn five_hours_and_a_week_of_codex() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    // Codex rounds the windows down, can go over 100 % and used to give the seconds left instead of the time
    let limits = json!({"primary": window(104.0, 299, 100),
        "secondary": {"used_percent": 30.5, "window_minutes": 10_079, "resets_in_seconds": 86_400}});
    rollout(&env, "main", &open_session(&[reading(10, limits)]));
    ingest(&app).unwrap();
    let plan = codex_plan(&app);
    assert_eq!(kinds(&plan), ["codex:300", "codex:10080"], "{plan}");
    let (short, long) = (&plan["windows"][0], &plan["windows"][1]);
    assert_eq!(
        (&short["pct"], &short["full"]),
        (&json!(104.0), &json!(true))
    );
    assert_eq!((&long["pct"], &long["full"]), (&json!(30.5), &json!(false)));
    assert!((1_428..=1_430).contains(&long["reset_min"].as_i64().unwrap()));
}

#[test]
fn the_newest_codex_reading_wins_and_other_quotas_do_not_count() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let plan_of = |pct: f64| json!({"limit_id": "codex", "primary": window(pct, 10_080, 900)});
    rollout(
        &env,
        "a",
        &open_session(&[
            reading(12, plan_of(40.0)),
            reading(
                2,
                json!({"limit_id": "codex_other", "primary": window(90.0, 300, 90)}),
            ),
            reading(1, Value::Null),
        ]),
    );
    rollout(&env, "b", &[reading(15, plan_of(39.0))]);
    ingest(&app).unwrap();
    let plan = codex_plan(&app);
    assert_eq!(kinds(&plan), ["codex:10080"], "{plan}");
    assert_eq!(plan["windows"][0]["pct"], 40.0);
}

#[test]
fn the_limits_a_fork_copies_from_its_parent_are_not_new() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let plan_of = |pct: f64| json!({"limit_id": "codex", "primary": window(pct, 10_080, 900)});
    let meta = |payload: Value| {
        json!({"timestamp": now_ts(3), "type": "session_meta", "payload": payload}).to_string()
    };
    rollout(&env, "a", &open_session(&[reading(19, plan_of(40.0))]));
    rollout(&env, "b", &[reading(10, plan_of(70.0))]);
    let fork = rollout(
        &env,
        "c",
        &[
            meta(json!({"id": "fork", "forked_from_id": MAIN})),
            meta(json!({"id": MAIN})),
            reading(3, plan_of(40.0)),
        ],
    );
    ingest(&app).unwrap();
    assert_eq!(codex_plan(&app)["windows"][0]["pct"], 70.0);
    append(&fork, &[reading(1, plan_of(71.0))]);
    ingest(&app).unwrap();
    assert_eq!(codex_plan(&app)["windows"][0]["pct"], 71.0);
}

#[test]
fn a_codex_window_that_has_reset_keeps_no_percentage() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let limits = json!({"primary": window(80.0, 300, -5), "secondary": window(20.0, 10_080, 600)});
    rollout(&env, "main", &open_session(&[reading(19, limits)]));
    ingest(&app).unwrap();
    let plan = codex_plan(&app);
    assert!(plan["windows"][0]["pct"].is_null(), "{plan}");
    assert!(plan["windows"][0]["cost"].as_f64().unwrap() > 0.0);
    assert_eq!(plan["windows"][1]["pct"], 20.0);
}

#[test]
fn codex_without_a_reading_shows_what_was_spent() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write("a.jsonl", &[rec(CLAUDE_A, &now_ts(3), "m1")]);
    ingest(&app).unwrap();
    assert!(codex_plan(&app).is_null());
    rollout(&env, "main", &open_session(&[]));
    ingest(&app).unwrap();
    let plan = codex_plan(&app);
    assert!(plan["source"].is_null(), "{plan}");
    assert_eq!(kinds(&plan), ["codex:300", "codex:10080"]);
    assert!(plan["windows"][0]["cost"].as_f64().unwrap() > 0.0);
}

#[test]
fn limits_of_codex_sessions_read_by_an_older_version() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let limits = json!({"primary": window(61.0, 43_200, 14_400)});
    rollout(&env, "main", &open_session(&[reading(10, limits)]));
    ingest(&app).unwrap();
    let msgs = rows(&app, "SELECT * FROM msgs ORDER BY id");
    let raw = rusqlite::Connection::open(&app.paths.db).unwrap();
    raw.execute_batch("DROP INDEX i_plan_hist_kind; DELETE FROM plan_hist;")
        .unwrap();
    drop(raw);
    let app = App::new();
    ingest(&app).unwrap();
    assert_eq!(codex_plan(&app)["windows"][0]["pct"], 61.0);
    assert_eq!(rows(&app, "SELECT * FROM msgs ORDER BY id"), msgs);
}

#[test]
fn each_plan_only_counts_its_own_agent() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let reset = (Utc::now() + Duration::hours(2)).format("%Y-%m-%dT%H:%M:%S.000Z");
    std::fs::write(
        env.app_path("plan.json"),
        json!({"at": (Utc::now() - Duration::minutes(1)).timestamp_millis(),
            "limits": [{"kind": "five_hour", "percentUsed": 40, "resetsAt": reset.to_string()}]})
        .to_string(),
    )
    .unwrap();
    env.write("a.jsonl", &[rec(CLAUDE_A, &now_ts(3), "m1")]);
    ingest(&app).unwrap();
    let alone = by_src(&app, 30, ALL)["plan"].clone();
    let limits = json!({"primary": window(50.0, 300, 100)});
    rollout(
        &env,
        "main",
        &open_session(&[spent(5, "resp_2"), reading(1, limits)]),
    );
    ingest(&app).unwrap();
    let r = by_src(&app, 30, ALL);
    for key in ["cost", "tokens", "cap", "cap_n", "left", "pct"] {
        assert_eq!(
            r["plan"]["windows"][0][key], alone["windows"][0][key],
            "{key}"
        );
    }
    let share = |sid: &str| -> Value {
        let live = r["live"].as_array().unwrap();
        live.iter().find(|x| x["session"] == sid).unwrap()["plan"].clone()
    };
    assert_eq!(share(MAIN)["codex:300"]["pct"], 50.0, "{}", r["live"]);
    assert_eq!(share(MAIN).as_object().unwrap().len(), 1);
    assert!(share(CLAUDE_A)["five_hour"]["pct"].as_f64().unwrap() > 0.0);
    assert_eq!(share(CLAUDE_A).as_object().unwrap().len(), 1);
}
