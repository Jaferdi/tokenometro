mod support;

use chrono::Duration;
use serde_json::Value;
use support::*;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::data;
use tokenometro::db;
use tokenometro::ingest::ingest;
use tokenometro::obj;
use tokenometro::pyfmt::*;
use tokenometro::recs;
use tokenometro::reports;
use tokenometro::settings;

fn d(days_ago: i64) -> String {
    (tokenometro::timeutil::today_local() - Duration::days(days_ago))
        .format("%Y-%m-%d")
        .to_string()
}

fn pref(app: &App, on: bool) {
    let con = db::connect(app).unwrap();
    db::exec(
        &con,
        "INSERT OR REPLACE INTO prefs(key, value) VALUES('auto_apply', ?)",
        &[db::s(if on { "1" } else { "0" })],
    )
    .unwrap();
}

fn settings(env: &Env) -> Value {
    serde_json::from_str(&std::fs::read_to_string(env.settings()).unwrap()).unwrap()
}

fn card(rid: &str) -> Obj {
    obj! {
        "id" => val_s(rid), "status" => val_s("todo"), "impact" => val_f(5.0), "metric" => val_i(1),
        "can_apply" => Value::Bool(true), "stage" => val_s("shown"),
        "change" => val_s("autoCompactWindow: 300000")
    }
    .as_object()
    .unwrap()
    .clone()
}

fn with(rec: &Obj, k: &str, v: Value) -> Obj {
    let mut r = rec.clone();
    r.insert(k.to_string(), v);
    r
}

fn applied_ids(app: &App) -> Vec<String> {
    let con = db::connect(app).unwrap();
    db::q(&con, "SELECT id FROM applied", &[])
        .unwrap()
        .iter()
        .map(|r| str_of(r, "id"))
        .collect()
}

fn auto_rows(app: &App) -> Vec<(String, Option<String>)> {
    let con = db::connect(app).unwrap();
    db::q(&con, "SELECT id, verdict FROM auto_applied", &[])
        .unwrap()
        .iter()
        .map(|r| (str_of(r, "id"), opt_str(r, "verdict")))
        .collect()
}

fn age(app: &App, rid: &str, days: i64) {
    let con = db::connect(app).unwrap();
    db::exec(
        &con,
        "UPDATE applied SET day=? WHERE id=?",
        &[db::s(&d(days)), db::s(rid)],
    )
    .unwrap();
    db::exec(
        &con,
        "UPDATE auto_applied SET day=? WHERE id=?",
        &[db::s(&d(days)), db::s(rid)],
    )
    .unwrap();
}

fn setup() -> (Env, App) {
    let env = Env::new();
    env.write_settings("{}\n");
    let app = App::new();
    (env, app)
}

#[test]
fn test_off_by_default_and_the_switch_saves_the_choice() {
    let _g = lock();
    let (env, app) = setup();
    assert!(!recs::auto_apply_on(None, &app).unwrap());
    assert!(recs::auto_apply(&app, &Ctx::new(), Some(&[card("ctx")]))
        .unwrap()
        .is_empty());
    assert!(settings(&env).get("autoCompactWindow").is_none());
    assert!(recs::set_auto_apply(&app, "1").unwrap());
    assert!(recs::auto_apply_on(None, &app).unwrap());
    let r = data(&app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    assert_eq!(r["auto_apply"], true);
    assert!(!recs::set_auto_apply(&app, "0").unwrap());
    assert!(!recs::auto_apply_on(None, &app).unwrap());
    assert!(recs::set_auto_apply(&app, "maybe").is_err());
}

#[test]
fn test_applies_one_card_that_passed_the_study_and_waits_for_its_benchmark() {
    let _g = lock();
    let (env, app) = setup();
    pref(&app, true);
    let recs = vec![
        with(&card("ctx"), "impact", val_f(3.0)),
        with(&card("subagent-model"), "impact", val_f(8.0)),
        with(
            &with(&card("ttl-1h"), "impact", val_f(100.0)),
            "stage",
            val_s("study"),
        ),
        with(
            &with(&card("ttl-5m"), "impact", val_f(99.0)),
            "stage",
            val_s("dismissed"),
        ),
        with(
            &with(&card("reads"), "impact", val_f(100.0)),
            "can_apply",
            Value::Bool(false),
        ),
    ];
    let actions = recs::auto_apply(&app, &Ctx::new(), Some(&recs)).unwrap();
    assert_eq!(actions, vec!["apply:subagent-model".to_string()]);
    assert_eq!(applied_ids(&app), vec!["subagent-model"]);
    assert_eq!(
        settings(&env)["env"],
        serde_json::json!({"CLAUDE_CODE_SUBAGENT_MODEL": "sonnet"})
    );
    assert_eq!(auto_rows(&app), vec![("subagent-model".to_string(), None)]);
    let mut rec = with(&card("subagent-model"), "status", val_s("warn"));
    let con = db::connect(&app).unwrap();
    recs::attach_applied(&con, &app, std::slice::from_mut(&mut rec)).unwrap();
    assert_eq!(rec["applied"]["auto"], true);
    // one at a time: nothing new while something was applied in the last week
    let actions = recs::auto_apply(
        &app,
        &Ctx::new(),
        Some(&[with(&card("ctx"), "impact", val_f(50.0))]),
    )
    .unwrap();
    assert!(actions.is_empty());
    assert_eq!(applied_ids(&app), vec!["subagent-model"]);
}

#[test]
fn test_a_manual_apply_is_not_marked_as_autopilot() {
    let _g = lock();
    let (_env, app) = setup();
    settings::apply_rec(&app, "ctx").unwrap();
    let mut rec = with(&card("ctx"), "status", val_s("warn"));
    let con = db::connect(&app).unwrap();
    recs::attach_applied(&con, &app, std::slice::from_mut(&mut rec)).unwrap();
    assert_eq!(rec["applied"]["auto"], false);
}

#[test]
fn test_keeps_what_the_benchmark_says_works() {
    let _g = lock();
    let (env, app) = setup();
    pref(&app, true);
    assert_eq!(
        recs::auto_apply(&app, &Ctx::new(), Some(&[card("ctx")])).unwrap(),
        vec!["apply:ctx"]
    );
    age(&app, "ctx", 8);
    let rec = with(
        &with(
            &with(&card("ctx"), "status", val_s("ok")),
            "can_apply",
            Value::Bool(false),
        ),
        "benchmark",
        obj! {"verdict" => val_s("better"), "days" => val_i(9), "day" => val_s(&d(8))},
    );
    assert!(recs::auto_apply(&app, &Ctx::new(), Some(&[rec]))
        .unwrap()
        .is_empty());
    assert_eq!(
        auto_rows(&app),
        vec![("ctx".to_string(), Some("kept".to_string()))]
    );
    assert_eq!(applied_ids(&app), vec!["ctx"]);
    assert_eq!(settings(&env)["autoCompactWindow"], 300000);
}

#[test]
fn test_waits_until_the_benchmark_is_ready() {
    let _g = lock();
    let (env, app) = setup();
    pref(&app, true);
    assert_eq!(
        recs::auto_apply(&app, &Ctx::new(), Some(&[card("ctx")])).unwrap(),
        vec!["apply:ctx"]
    );
    age(&app, "ctx", 8);
    let rec = with(
        &with(
            &with(&card("ctx"), "status", val_s("warn")),
            "can_apply",
            Value::Bool(false),
        ),
        "benchmark",
        obj! {"verdict" => val_s("waiting"), "days" => val_i(3), "day" => val_s(&d(8))},
    );
    assert!(recs::auto_apply(&app, &Ctx::new(), Some(&[rec]))
        .unwrap()
        .is_empty());
    assert_eq!(auto_rows(&app), vec![("ctx".to_string(), None)]);
    assert_eq!(applied_ids(&app), vec!["ctx"]);
    assert_eq!(settings(&env)["autoCompactWindow"], 300000);
}

#[test]
fn test_undoes_what_the_benchmark_says_does_not_improve_and_does_not_retry() {
    let _g = lock();
    let (env, app) = setup();
    pref(&app, true);
    assert_eq!(
        recs::auto_apply(&app, &Ctx::new(), Some(&[card("ctx")])).unwrap(),
        vec!["apply:ctx"]
    );
    age(&app, "ctx", 8);
    let rec = with(
        &with(
            &with(&card("ctx"), "status", val_s("warn")),
            "can_apply",
            Value::Bool(false),
        ),
        "benchmark",
        obj! {"verdict" => val_s("worse"), "days" => val_i(8), "day" => val_s(&d(8))},
    );
    assert_eq!(
        recs::auto_apply(&app, &Ctx::new(), Some(&[rec])).unwrap(),
        vec!["undo:ctx"]
    );
    assert!(applied_ids(&app).is_empty());
    assert!(settings(&env).get("autoCompactWindow").is_none());
    assert_eq!(
        auto_rows(&app),
        vec![("ctx".to_string(), Some("undone".to_string()))]
    );
    // not tried again, even when the card is pending and shown again
    assert!(recs::auto_apply(&app, &Ctx::new(), Some(&[card("ctx")]))
        .unwrap()
        .is_empty());
    assert!(applied_ids(&app).is_empty());
    assert!(settings(&env).get("autoCompactWindow").is_none());
}

#[test]
fn test_an_undo_that_fails_is_not_taken_as_done() {
    let _g = lock();
    let (env, app) = setup();
    pref(&app, true);
    assert_eq!(
        recs::auto_apply(&app, &Ctx::new(), Some(&[card("ctx")])).unwrap(),
        vec!["apply:ctx"]
    );
    age(&app, "ctx", 8);
    env.write_settings("{oops");
    let recs2 = vec![
        with(
            &with(
                &with(&card("ctx"), "status", val_s("warn")),
                "can_apply",
                Value::Bool(false),
            ),
            "benchmark",
            obj! {"verdict" => val_s("worse"), "days" => val_i(8), "day" => val_s(&d(8))},
        ),
        with(&card("subagent-model"), "impact", val_f(8.0)),
    ];
    let mut err = Vec::new();
    let actions = recs::auto_apply_with(
        &app,
        &Ctx::new(),
        Some(&recs2),
        &mut err,
        &settings::in_apply,
    )
    .unwrap();
    assert_eq!(actions, vec!["error:ctx"]);
    assert!(
        String::from_utf8_lossy(&err).contains("auto-undo error (ctx)"),
        "{}",
        String::from_utf8_lossy(&err)
    );
    assert_eq!(auto_rows(&app), vec![("ctx".to_string(), None)]);
    assert_eq!(applied_ids(&app), vec!["ctx"]);
    env.write_settings("{\"autoCompactWindow\": 300000}\n");
    let actions = recs::auto_apply(&app, &Ctx::new(), Some(&recs2)).unwrap();
    assert_eq!(
        actions,
        vec!["undo:ctx".to_string(), "apply:subagent-model".to_string()]
    );
    assert_eq!(
        auto_rows(&app),
        vec![
            ("ctx".to_string(), Some("undone".to_string())),
            ("subagent-model".to_string(), None)
        ]
    );
    assert!(settings(&env).get("autoCompactWindow").is_none());
}

#[test]
fn test_a_change_that_can_no_longer_be_undone_does_not_block_the_autopilot() {
    let _g = lock();
    let (env, app) = setup();
    pref(&app, true);
    assert_eq!(
        recs::auto_apply(&app, &Ctx::new(), Some(&[card("ctx")])).unwrap(),
        vec!["apply:ctx"]
    );
    age(&app, "ctx", 8);
    let recs2 = vec![
        with(
            &with(
                &with(&card("ctx"), "status", val_s("warn")),
                "can_apply",
                Value::Bool(false),
            ),
            "benchmark",
            obj! {"verdict" => val_s("worse"), "days" => val_i(8), "day" => val_s(&d(8))},
        ),
        with(&card("subagent-model"), "impact", val_f(8.0)),
    ];
    // a later version dropped "ctx" from its APPLY table
    let has_apply = |id: &str| id != "ctx";
    let mut err = Vec::new();
    let actions =
        recs::auto_apply_with(&app, &Ctx::new(), Some(&recs2), &mut err, &has_apply).unwrap();
    assert_eq!(
        actions,
        vec!["error:ctx".to_string(), "apply:subagent-model".to_string()]
    );
    assert!(
        String::from_utf8_lossy(&err).contains("auto-undo error (ctx)"),
        "{}",
        String::from_utf8_lossy(&err)
    );
    assert_eq!(
        auto_rows(&app),
        vec![
            ("ctx".to_string(), Some("undone".to_string())),
            ("subagent-model".to_string(), None)
        ]
    );
    assert_eq!(
        settings(&env)["env"]["CLAUDE_CODE_SUBAGENT_MODEL"],
        "sonnet"
    );
}

#[test]
fn test_undoing_one_by_hand_is_respected() {
    let _g = lock();
    let (env, app) = setup();
    pref(&app, true);
    assert_eq!(
        recs::auto_apply(&app, &Ctx::new(), Some(&[card("ctx")])).unwrap(),
        vec!["apply:ctx"]
    );
    age(&app, "ctx", 8);
    settings::undo_rec(&app, "ctx").unwrap();
    assert!(recs::auto_apply(&app, &Ctx::new(), Some(&[card("ctx")]))
        .unwrap()
        .is_empty());
    assert_eq!(
        auto_rows(&app),
        vec![("ctx".to_string(), Some("undone".to_string()))]
    );
    assert!(applied_ids(&app).is_empty());
    assert!(settings(&env).get("autoCompactWindow").is_none());
}

#[test]
fn test_a_broken_settings_file_does_not_wedge_the_autopilot() {
    let _g = lock();
    let (env, app) = setup();
    env.write_settings("{oops");
    pref(&app, true);
    let mut err = Vec::new();
    let actions = recs::auto_apply_with(
        &app,
        &Ctx::new(),
        Some(&[card("ctx")]),
        &mut err,
        &settings::in_apply,
    )
    .unwrap();
    assert_eq!(actions, vec!["error:ctx"]);
    assert!(
        String::from_utf8_lossy(&err).contains("auto-apply error (ctx)"),
        "{}",
        String::from_utf8_lossy(&err)
    );
    assert_eq!(
        auto_rows(&app),
        vec![("ctx".to_string(), Some("undone".to_string()))]
    );
    env.write_settings("{}\n");
    assert!(recs::auto_apply(&app, &Ctx::new(), Some(&[card("ctx")]))
        .unwrap()
        .is_empty());
}

#[test]
fn test_http_switch_needs_the_page_token() {
    let _g = lock();
    let (env, app) = setup();
    let srv = ServerGuard::start();
    let port = srv.port;
    let (st, _, body) = http(port, "GET", "/", &[], b"");
    assert_eq!(st, 200);
    let page = String::from_utf8_lossy(&body).into_owned();
    let tok = page.split("const PTOK='").nth(1).unwrap()[..32].to_string();
    let (st, _, _) = http(port, "POST", "/api/auto-apply", &[], b"{\"id\": \"1\"}");
    assert_eq!(st, 403);
    let (st, _, body) = http(
        port,
        "POST",
        "/api/auto-apply",
        &[("X-Tokenometro-Page", &tok)],
        b"{\"id\": \"1\"}",
    );
    assert_eq!(st, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        serde_json::json!({"ok": true})
    );
    assert!(recs::auto_apply_on(None, &app).unwrap());
    let (st, _, _) = http(
        port,
        "POST",
        "/api/auto-apply",
        &[("X-Tokenometro-Page", &tok)],
        b"{\"id\": \"maybe\"}",
    );
    assert_eq!(st, 400);
    let (st, _, body) = http(
        port,
        "POST",
        "/api/auto-apply",
        &[("X-Tokenometro-Page", &tok)],
        b"{\"id\": \"0\"}",
    );
    assert_eq!(st, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        serde_json::json!({"ok": true})
    );
    assert!(!recs::auto_apply_on(None, &app).unwrap());
    let _ = env;
}

#[test]
fn test_the_hourly_snapshot_runs_the_autopilot() {
    let _g = lock();
    let (env, app) = setup();
    pref(&app, true);
    let sid = "snap-session";
    env.write(
        "s.jsonl",
        &[
            shape(sid, None, 0, 4000),
            subagent(sid, "sub1", "a1", 30, 1_000_000),
            subagent(sid, "sub2", "a2", 20, 1_000_000),
            subagent(sid, "sub3", "a3", 10, 1_000_000),
        ],
    );
    ingest(&app).unwrap();
    let con = db::connect(&app).unwrap();
    for i in 0..3 {
        db::exec(
            &con,
            "INSERT OR REPLACE INTO recs_hist(day, id, status, impact, metric) VALUES(?,?,?,?,?)",
            &[
                db::s(&d(i)),
                db::s("subagent-model"),
                db::s("todo"),
                db::f(6.0),
                db::f(1.0),
            ],
        )
        .unwrap();
    }
    reports::snapshot_recs(&app).unwrap();
    assert!(applied_ids(&app).contains(&"subagent-model".to_string()));
    assert_eq!(
        settings(&env)["env"]["CLAUDE_CODE_SUBAGENT_MODEL"],
        "sonnet"
    );
    assert_eq!(auto_rows(&app), vec![("subagent-model".to_string(), None)]);
}
