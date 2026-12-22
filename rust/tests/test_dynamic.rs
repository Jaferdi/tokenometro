mod support;

use chrono::Duration;
use serde_json::{json, Value};
use support::*;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::{branches_from_commands, data, task_of};
use tokenometro::db;
use tokenometro::ingest::ingest;
use tokenometro::prices::{cost_expr, cost_terms, load_prices};
use tokenometro::pyfmt::*;
use tokenometro::recs;
use tokenometro::recs::dynamic_recs;

fn d(days_ago: i64) -> String {
    (tokenometro::timeutil::today_local() - Duration::days(days_ago))
        .format("%Y-%m-%d")
        .to_string()
}

fn turn(
    sid: &str,
    mid: &str,
    minutes_ago: i64,
    cwd: &str,
    branch: Option<&str>,
    inp: i64,
    cw5: i64,
) -> String {
    let mut d: Value = serde_json::from_str(&record(
        sid,
        &now_ts(minutes_ago),
        mid,
        "claude-opus-5-5",
        inp,
        0,
        0,
        cwd,
    ))
    .unwrap();
    if let Some(b) = branch {
        d.as_object_mut()
            .unwrap()
            .insert("gitBranch".into(), json!(b));
    }
    if cw5 != 0 {
        d.pointer_mut("/message/usage")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("cache_creation_input_tokens".into(), json!(cw5));
    }
    d.to_string()
}

fn dyn_env() -> (Env, App) {
    let env = Env::new();
    std::fs::write(
        env.app_path("clients.json"),
        r#"{"clients": {"acme": ["/work/acme/"], "beta": ["/work/beta/"]}}"#,
    )
    .unwrap();
    let app = App::new();
    (env, app)
}

fn recs(_env: &Env, app: &App, days: i64) -> Vec<Obj> {
    ingest(app).unwrap();
    let con = db::connect(app).unwrap();
    let prices = load_prices(&app.paths);
    let c_expr = cost_expr(&prices);
    let mut t = Obj::new();
    for (k, v) in cost_terms(&prices) {
        t.insert(k, val_s(&v));
    }
    dynamic_recs(
        &con,
        &Ctx::new(),
        app,
        "day >= ?",
        &[db::s(&d(days))],
        &c_expr,
        &t,
    )
    .unwrap()
}

fn heavy_and_light() -> Vec<String> {
    let mut lines = Vec::new();
    // around noon of yesterday: relative to now, the groups straddled midnight at some hours
    let noon = {
        let day = chrono::Local::now().date_naive() - chrono::Duration::days(1);
        let at = day.and_hms_opt(12, 0, 0).unwrap();
        let at = at.and_local_timezone(chrono::Local).unwrap();
        (chrono::Local::now() - at).num_minutes()
    };
    for i in 0..15 {
        lines.push(turn(
            &format!("h{}", i % 6),
            &format!("ho{}", i),
            20 * 1440 + noon + i,
            "/work/acme/heavy",
            Some("feature/big"),
            300_000,
            0,
        ));
    }
    for i in 0..10 {
        lines.push(turn(
            &format!("h{}", i % 6),
            &format!("hr{}", i),
            noon + i,
            "/work/acme/heavy",
            Some("feature/big"),
            500_000,
            0,
        ));
    }
    for i in 0..15 {
        lines.push(turn(
            &format!("l{}", i % 6),
            &format!("lo{}", i),
            20 * 1440 + noon + 60 + i,
            "/work/beta/light",
            Some("main"),
            100_000,
            0,
        ));
    }
    for i in 0..30 {
        lines.push(turn(
            &format!("l{}", i % 6),
            &format!("lr{}", i),
            noon + 120 + i,
            "/work/beta/light",
            Some("main"),
            100_000,
            0,
        ));
    }
    lines
}

#[test]
fn test_finds_the_slice_that_costs_more_per_turn_with_its_component_and_benchmark() {
    let _g = lock();
    let (env, app) = dyn_env();
    env.write("a.jsonl", &heavy_and_light());
    let recs = recs(&env, &app, 30);
    assert_eq!(
        recs.len(),
        1,
        "project, branch and client are the same sessions: one card"
    );
    let c = &recs[0];
    let id = str_of(c, "id");
    assert!(
        id.starts_with("dyn-") && id.len() == 12 && id[4..].chars().all(|x| x.is_ascii_hexdigit()),
        "{}",
        id
    );
    assert_eq!(c["status"], "todo");
    let title = str_of(c, "title");
    assert!(
        title.contains("3.8× more per turn in project /work/acme/heavy"),
        "{}",
        title
    );
    assert!((f_of(c, "impact") - 28.0).abs() < 0.1, "{}", c["impact"]);
    assert!((f_of(c, "metric") - 1.52).abs() < 0.01, "{}", c["metric"]);
    assert_eq!(c["metric_money"], true);
    assert_eq!(c["sample"], json!({"sessions": 6, "days": 2}));
    let ev = str_of(c, "evidence");
    assert!(ev.contains("uncached input"), "{}", ev);
    assert!(str_of(c, "action").contains("new uncached text"));
    let bm = c["benchmark"].as_object().unwrap();
    assert_eq!(
        (str_of(bm, "verdict"), str_of(bm, "unit"), i_of(bm, "days")),
        ("worse".to_string(), "money".to_string(), 7)
    );
    assert!((f_of(bm, "before") - 1.2).abs() < 0.01, "{}", bm["before"]);
    assert!((f_of(bm, "after") - 2.0).abs() < 0.01, "{}", bm["after"]);
    recs::dismiss_rec(&app, &id).unwrap();
}

#[test]
fn test_the_dominant_component_picks_the_advice() {
    let _g = lock();
    let (env, app) = dyn_env();
    let mut lines = Vec::new();
    for i in 0..25 {
        lines.push(turn(
            &format!("h{}", i % 6),
            &format!("h{}", i),
            90 + i,
            "/work/acme/heavy",
            None,
            1_000,
            400_000,
        ));
    }
    for i in 0..30 {
        lines.push(turn(
            &format!("l{}", i % 6),
            &format!("l{}", i),
            200 + i,
            "/work/beta/light",
            None,
            100_000,
            0,
        ));
    }
    env.write("a.jsonl", &lines);
    let recs = recs(&env, &app, 30);
    assert_eq!(recs.len(), 1);
    let c = &recs[0];
    assert!(
        str_of(c, "evidence").contains("cache writes"),
        "{}",
        str_of(c, "evidence")
    );
    assert!(
        str_of(c, "action").contains("/clear"),
        "{}",
        str_of(c, "action")
    );
    assert!((f_of(c, "impact") - (2.004 - 0.4) * 25.0).abs() < 0.1);
}

#[test]
fn test_nothing_when_all_slices_cost_the_same_per_turn() {
    let _g = lock();
    let (env, app) = dyn_env();
    let mut lines = Vec::new();
    for i in 0..60 {
        let cwd = if i % 2 == 0 {
            "/work/beta/b"
        } else {
            "/work/acme/a"
        };
        lines.push(turn(
            &format!("s{}", i % 8),
            &format!("m{}", i),
            60 + i,
            cwd,
            None,
            100_000,
            0,
        ));
    }
    env.write("a.jsonl", &lines);
    assert!(recs(&env, &app, 30).is_empty());
}

#[test]
fn test_slices_with_too_few_turns_are_ignored() {
    let _g = lock();
    let (env, app) = dyn_env();
    let mut lines = Vec::new();
    for i in 0..5 {
        lines.push(turn(
            "h0",
            &format!("h{}", i),
            60 + i,
            "/work/acme/heavy",
            None,
            500_000,
            0,
        ));
    }
    for i in 0..40 {
        lines.push(turn(
            &format!("l{}", i % 6),
            &format!("l{}", i),
            90 + i,
            "/work/beta/light",
            None,
            100_000,
            0,
        ));
    }
    env.write("a.jsonl", &lines);
    assert!(recs(&env, &app, 30).is_empty());
}

#[test]
fn test_the_data_endpoint_carries_the_dynamic_card_with_its_benchmark_text() {
    let _g = lock();
    let (env, app) = dyn_env();
    env.write("a.jsonl", &heavy_and_light());
    ingest(&app).unwrap();
    let r = data(&app, &Ctx::new(), 30, ALL, &app.cut_default()).unwrap();
    let dyn_recs: Vec<Obj> = r["recs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x.as_object())
        .filter(|x| str_of(x, "id").starts_with("dyn-"))
        .cloned()
        .collect();
    assert_eq!(dyn_recs.len(), 1);
    let c = &dyn_recs[0];
    assert!(["study", "shown"].contains(&str_of(c, "stage").as_str()));
    let bm = c["benchmark"].as_object().unwrap();
    assert_eq!(str_of(bm, "verdict"), "worse");
    let text = str_of(bm, "text");
    assert!(text.contains("→"), "{}", text);
    assert!(text.contains("21 before: up"), "{}", text);
    let _ = dumps_ascii(&Value::Object(c.clone()));
    let _ = task_of("feature/ABC-1");
    let _ = branches_from_commands(&[]);
}
