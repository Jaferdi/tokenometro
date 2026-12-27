//! How hard each model was asked to think and where each session was opened from, as every agent writes it down.
mod support;

use serde_json::{json, Value};
use support::*;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::data_by;
use tokenometro::db;
use tokenometro::ingest::ingest;
use tokenometro::pyfmt::Obj;

const OPUS: &str = "claude-opus-5-5";
const SONNET: &str = "claude-sonnet-5-5";
const FROM_ROWS: &str = "SELECT id, effort, origin FROM msgs ORDER BY id";

fn data(app: &App, days: i64, client: &str, src: &str) -> Obj {
    data_by(app, &Ctx::new(), days, client, &app.cut_default(), src).unwrap()
}

/// A reply of a million uncached tokens.
fn reply(
    sid: &str,
    id: &str,
    minutes_ago: i64,
    model: &str,
    effort: Value,
    origin: Value,
) -> String {
    let line = record(
        sid,
        &now_ts(minutes_ago),
        id,
        model,
        1_000_000,
        0,
        0,
        "/work/demo",
    );
    let mut d: Value = serde_json::from_str(&line).unwrap();
    d["effort"] = effort;
    d["entrypoint"] = origin;
    d.to_string()
}

fn some_sessions(env: &Env) {
    let (cli, app) = (json!("cli"), json!("claude-desktop"));
    env.write(
        "a.jsonl",
        &[
            reply("a", "m1", 50, OPUS, json!("max"), cli.clone()),
            reply("a", "m2", 40, OPUS, json!("max"), cli),
            // resumed somewhere else, with another effort
            reply("a", "m3", 30, OPUS, json!("medium"), app.clone()),
        ],
    );
    env.write(
        "b.jsonl",
        &[
            reply("b", "m4", 3 * 1440, SONNET, json!("medium"), app),
            rec("b", &now_ts(20), "m5"),
        ],
    );
}

fn columns(list: &Value, of: &[&str]) -> Value {
    let row = |x: &Value| of.iter().map(|k| x[*k].clone()).collect::<Value>();
    list.as_array().unwrap().iter().map(row).collect()
}

#[test]
fn each_reply_keeps_its_effort_and_where_it_was_opened_from() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    some_sessions(&env);
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, FROM_ROWS),
        json!([
            ["m1", "max", "cli"],
            ["m2", "max", "cli"],
            ["m3", "medium", "claude-desktop"],
            ["m4", "medium", "claude-desktop"],
            ["m5", null, null]
        ])
    );
}

#[test]
fn the_spend_by_effort_never_mixes_two_models() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    some_sessions(&env);
    ingest(&app).unwrap();
    let r = data(&app, 30, ALL, ALL);
    let efforts = columns(&r["efforts"], &["src", "model", "effort", "turns"]);
    assert_eq!(efforts[0], json!(["claude", OPUS, "max", 2]));
    let mut rest = efforts.as_array().unwrap()[1..].to_vec();
    rest.sort_by_key(Value::to_string);
    assert_eq!(
        json!(rest),
        json!([
            ["claude", OPUS, "medium", 1],
            ["claude", OPUS, null, 1],
            ["claude", SONNET, "medium", 1]
        ])
    );
    let sum = |k: &str| -> f64 {
        let list = r[k].as_array().unwrap();
        list.iter().map(|x| x["cost"].as_f64().unwrap()).sum()
    };
    let total = r["kpi_range"]["cost"].as_f64().unwrap();
    assert!(total > 0.0);
    assert!((sum("efforts") - total).abs() < 1e-9);
    assert!((sum("origins") - total).abs() < 1e-9);
}

#[test]
fn a_session_opened_from_two_places_counts_in_both() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    some_sessions(&env);
    ingest(&app).unwrap();
    let origins = |days: i64, client: &str, src: &str| {
        let r = data(&app, days, client, src);
        let mut out = columns(&r["origins"], &["src", "origin", "sessions", "turns"]);
        out.as_array_mut().unwrap().sort_by_key(Value::to_string);
        out
    };
    assert_eq!(
        origins(30, ALL, ALL),
        json!([
            ["claude", "claude-desktop", 2, 2],
            ["claude", "cli", 1, 2],
            ["claude", null, 1, 1]
        ])
    );
    // the period, the client and the agent chosen above count here too
    assert_eq!(
        origins(2, ALL, ALL)[0],
        json!(["claude", "claude-desktop", 1, 1])
    );
    assert_eq!(origins(30, "nobody", ALL), json!([]));
    assert_eq!(origins(30, ALL, "codex"), json!([]));
}

#[test]
fn what_is_not_a_name_is_not_kept() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write(
        "s.jsonl",
        &[
            reply("s", "m1", 9, OPUS, json!(3), json!({"a": 1})),
            reply("s", "m2", 8, OPUS, json!(""), json!(["cli"])),
            reply("s", "m3", 7, OPUS, json!("x".repeat(500)), json!(null)),
        ],
    );
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, FROM_ROWS),
        json!([
            ["m1", null, null],
            ["m2", null, null],
            ["m3", "x".repeat(40), null]
        ])
    );
}

#[test]
fn a_copy_of_a_session_does_not_change_where_it_came_from() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write(
        "a.jsonl",
        &[reply("a", "m1", 9, OPUS, json!("max"), json!("cli"))],
    );
    ingest(&app).unwrap();
    // a fork repeats the messages of its parent, now under the program that made it
    env.write(
        "b.jsonl",
        &[reply(
            "b",
            "m1",
            9,
            OPUS,
            json!("max"),
            json!("claude-vscode"),
        )],
    );
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT session, effort, origin FROM msgs"),
        json!([["a", "max", "cli"]])
    );
}

#[test]
fn what_was_read_by_an_older_version_is_completed_once() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    some_sessions(&env);
    ingest(&app).unwrap();
    let con = db::connect(&app).unwrap();
    con.execute_batch("ALTER TABLE msgs DROP COLUMN effort; ALTER TABLE msgs DROP COLUMN origin")
        .unwrap();
    drop(con);
    // Claude Code deletes old transcripts: what is known of them stays, without this
    std::fs::remove_file(format!("{}/b.jsonl", env.proj())).unwrap();
    let app = App::new();
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, FROM_ROWS),
        json!([
            ["m1", "max", "cli"],
            ["m2", "max", "cli"],
            ["m3", "medium", "claude-desktop"],
            ["m4", null, null],
            ["m5", null, null]
        ])
    );
    assert_eq!(ingest(&app).unwrap(), 0);
}
