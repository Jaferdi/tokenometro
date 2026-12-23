mod support;

use chrono::Duration;
use serde_json::{json, Value};
use support::*;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::data;
use tokenometro::db;
use tokenometro::ingest::ingest;
use tokenometro::obj;
use tokenometro::pyfmt::*;
use tokenometro::recs;
use tokenometro::reports;

fn d(days_ago: i64) -> String {
    (tokenometro::timeutil::today_local() - Duration::days(days_ago))
        .format("%Y-%m-%d")
        .to_string()
}

fn base_rec(status: &str) -> Obj {
    obj! {"id" => val_s("x"), "status" => val_s(status), "impact" => val_f(1.0), "metric" => val_i(1)}
        .as_object()
        .unwrap()
        .clone()
}

fn run_bench(app: &App, mut rec: Obj, rows: &[(i64, &str, f64)]) -> Obj {
    let con = db::connect(app).unwrap();
    for (days_ago, status, impact) in rows {
        db::exec(
            &con,
            "INSERT OR REPLACE INTO recs_hist(day, id, status, impact, metric) VALUES(?,?,?,?,?)",
            &[
                db::s(&d(*days_ago)),
                db::s("x"),
                db::s(status),
                db::f(*impact),
                db::f(1.0),
            ],
        )
        .unwrap();
    }
    let ctx = Ctx::new();
    let slice = std::slice::from_mut(&mut rec);
    recs::attach_history(&con, slice).unwrap();
    recs::attach_applied(&con, app, slice).unwrap();
    recs::attach_benchmark(&con, slice).unwrap();
    recs::attach_benchmark_texts(&ctx, app, slice);
    rec
}

#[test]
fn test_it_compares_the_14_days_before_the_change_with_the_days_since() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut rows: Vec<(i64, &str, f64)> = (11..=20).map(|i| (i, "todo", 10.0)).collect();
    rows.extend((1..=10).map(|i| (i, "ok", 4.0)));
    let rec = run_bench(&app, base_rec("ok"), &rows);
    let bm = rec["benchmark"].as_object().unwrap();
    assert_eq!(
        (str_of(bm, "verdict"), i_of(bm, "days"), str_of(bm, "day")),
        ("better".to_string(), 10, d(10))
    );
    assert!((f_of(bm, "before") - 10.0).abs() < 1e-9);
    assert!((f_of(bm, "after") - 4.0).abs() < 1e-9);
    assert!((f_of(bm, "pct") + 60.0).abs() < 1e-9);
    let text = str_of(bm, "text");
    assert!(text.contains("10.00 $ → 4.00 $ (-60%)"), "{}", text);
    assert!(text.contains("working"), "{}", text);
    let _ = env;
}

#[test]
fn test_it_waits_for_a_full_week() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let mut rows: Vec<(i64, &str, f64)> = (6..=15).map(|i| (i, "todo", 10.0)).collect();
    rows.extend((1..=3).map(|i| (i, "ok", 2.0)));
    let rec = run_bench(&app, base_rec("ok"), &rows);
    let bm = rec["benchmark"].as_object().unwrap();
    assert_eq!(
        (str_of(bm, "verdict"), i_of(bm, "days")),
        ("waiting".to_string(), 3)
    );
    assert!(str_of(bm, "text").contains("measuring: 3 of 7 day(s)"));
}

#[test]
fn test_without_data_from_before_the_change_it_cannot_judge() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let rows: Vec<(i64, &str, f64)> = (1..=10).map(|i| (i, "ok", 4.0)).collect();
    let rec = run_bench(&app, base_rec("ok"), &rows);
    let bm = rec["benchmark"].as_object().unwrap();
    assert_eq!(str_of(bm, "verdict"), "nobase");
    assert!(bm["before"].is_null());
    let text = str_of(bm, "text");
    assert!(text.contains("4.00 $ after the change"), "{}", text);
    assert!(text.contains("no data from before the change"), "{}", text);
}

#[test]
fn test_small_moves_are_no_clear_change_and_big_ones_are_worse() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let mut same: Vec<(i64, &str, f64)> = (11..=20).map(|i| (i, "todo", 10.0)).collect();
    same.extend((1..=10).map(|i| (i, "ok", 11.0)));
    let rec = run_bench(&app, base_rec("ok"), &same);
    assert_eq!(rec["benchmark"]["verdict"], "same");
    let mut worse: Vec<(i64, &str, f64)> = (11..=20).map(|i| (i, "todo", 10.0)).collect();
    worse.extend((1..=10).map(|i| (i, "warn", 15.0)));
    let rec = run_bench(&app, base_rec("warn"), &worse);
    let bm = rec["benchmark"].as_object().unwrap();
    assert_eq!(
        (str_of(bm, "verdict"), i_of(bm, "days")),
        ("worse".to_string(), 10)
    );
    assert!(str_of(bm, "text").contains("not improving"));
}

#[test]
fn test_pending_or_informational_cards_have_no_benchmark() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let rows: Vec<(i64, &str, f64)> = (1..=10).map(|i| (i, "todo", 10.0)).collect();
    assert!(run_bench(&app, base_rec("todo"), &rows)["benchmark"].is_null());
    let rows: Vec<(i64, &str, f64)> = (1..=10).map(|i| (i, "todo", 10.0)).collect();
    assert!(run_bench(&app, base_rec("info"), &rows)["benchmark"].is_null());
}

#[test]
fn test_the_day_it_was_applied_from_the_dashboard_is_the_change_day() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let mut rows: Vec<(i64, &str, f64)> = (5..=8).map(|i| (i, "todo", 10.0)).collect();
    rows.extend((1..=3).map(|i| (i, "ok", 4.0)));
    let rec = base_rec("ok");
    let mut rec = rec;
    rec.insert(
        "applied".into(),
        obj!{"day" => val_s(&d(3)), "before" => Value::Null, "after" => Value::Null, "days" => val_i(0)},
    );
    let rec = run_bench(&app, rec, &rows);
    let bm = rec["benchmark"].as_object().unwrap();
    assert_eq!(
        (str_of(bm, "day"), i_of(bm, "days"), str_of(bm, "verdict")),
        (d(3), 3, "waiting".to_string())
    );
}

#[test]
fn test_the_snapshot_taken_before_applying_that_same_day_is_not_the_after() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let mut rows: Vec<(i64, &str, f64)> = (1..=8).map(|i| (i, "todo", 10.0)).collect();
    rows.push((0, "todo", 40.0));
    let mut rec = base_rec("ok");
    rec.insert("applied".into(), obj! {"day" => val_s(&d(0))});
    let rec = run_bench(&app, rec, &rows);
    assert!(rec["benchmark"].is_null(), "{:?}", rec["benchmark"]);
    // the next snapshot of the day replaces it, and that one does count
    rows.pop();
    rows.push((0, "ok", 4.0));
    let mut rec = base_rec("ok");
    rec.insert("applied".into(), obj! {"day" => val_s(&d(0))});
    let rec = run_bench(&app, rec, &rows);
    assert_eq!(f_of(rec["benchmark"].as_object().unwrap(), "after"), 4.0);
}

#[test]
fn test_the_text_is_translated() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let mut rows: Vec<(i64, &str, f64)> = (11..=20).map(|i| (i, "todo", 10.0)).collect();
    rows.extend((1..=10).map(|i| (i, "ok", 4.0)));
    let rec = run_bench(&app, base_rec("ok"), &rows);
    let bm = rec["benchmark"].as_object().unwrap().clone();
    let mut ctx = Ctx::new();
    ctx.set_lang("es", &app);
    ctx.set_currency("USD", &app);
    let text = recs::benchmark_text(&ctx, &app, &bm);
    assert!(text.contains("10,00 $ → 4,00 $"), "{}", text);
    assert!(text.contains("funciona"), "{}", text);
}

type Photos = Vec<(i64, Option<f64>)>;

fn photos(days: std::ops::RangeInclusive<i64>, impact: f64) -> Photos {
    days.map(|i| (i, Some(impact))).collect()
}

/// Savings of a recommendation "x" with those snapshots, applied that many days ago (None: never).
fn run_savings(app: &App, applied: Option<i64>, photos: &Photos) -> Value {
    let con = db::connect(app).unwrap();
    for (days_ago, impact) in photos {
        db::exec(
            &con,
            "INSERT INTO recs_hist(day, id, status, impact, metric) VALUES(?,'x','ok',?,1)",
            &[db::s(&d(*days_ago)), impact.map_or(db::SqlArg::Null, db::f)],
        )
        .unwrap();
    }
    if let Some(days_ago) = applied {
        db::exec(
            &con,
            "INSERT INTO applied(id, at, day, prev, backup) VALUES('x','',?,'{}','')",
            &[db::s(&d(days_ago))],
        )
        .unwrap();
    }
    let mut rec = base_rec("ok");
    rec.insert("title".into(), val_s("Card x"));
    recs::savings(&con, &[rec]).unwrap()
}

fn near(v: &Value, want: f64) -> bool {
    (v.as_f64().unwrap() - want).abs() < 1e-9
}

#[test]
fn test_savings_are_a_seventh_of_the_drop_per_calendar_day() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let mut rows = photos(11..=24, 14.0);
    rows.extend(photos(1..=10, 7.0));
    let r = run_savings(&app, Some(10), &rows);
    assert!(near(&r["per_day"], 1.0), "{}", r);
    assert!(near(&r["total"], 10.0), "{}", r);
    assert_eq!(r["since"], d(10));
    assert_eq!(r["waiting"], 0);
    let x = &r["items"][0];
    assert_eq!((&x["id"], &x["title"]), (&json!("x"), &json!("Card x")));
    assert_eq!(
        (&x["day"], &x["verdict"]),
        (&json!(d(10)), &json!("better"))
    );
    assert!(near(&x["total"], 10.0) && near(&x["per_day"], 1.0), "{}", r);
}

#[test]
fn test_savings_with_missing_snapshots_still_count_calendar_days() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let mut rows = photos(21..=34, 14.0);
    rows.extend(photos(14..=20, 7.0));
    rows.extend((1..=5).map(|i| (i, None)));
    let r = run_savings(&app, Some(20), &rows);
    assert!(near(&r["per_day"], 1.0), "{}", r);
    assert!(near(&r["total"], 20.0), "{}", r);
}

#[test]
fn test_only_a_proven_improvement_adds_savings() {
    let _g = lock();
    let before = photos(11..=24, 14.0);
    let with = |after: Photos| [before.clone(), after].concat();
    let cases: Vec<(&str, i64, Photos)> = vec![
        ("waiting", 10, with(photos(5..=10, 1.0))),
        ("waiting", 10, before.clone()),
        ("waiting", 10, with((1..=10).map(|i| (i, None)).collect())),
        ("nobase", 10, photos(1..=10, 1.0)),
        ("same", 10, with(photos(1..=10, 13.0))),
        ("worse", 10, with(photos(1..=10, 28.0))),
    ];
    for (verdict, day, rows) in cases {
        let _env = Env::new();
        let r = run_savings(&App::new(), Some(day), &rows);
        assert_eq!(r["items"][0]["verdict"], verdict, "{}", r);
        assert_eq!(r["waiting"], i64::from(verdict == "waiting"), "{}", r);
        assert!(near(&r["total"], 0.0) && near(&r["per_day"], 0.0), "{}", r);
        assert!(near(&r["items"][0]["total"], 0.0), "{}", r);
        assert!(r["since"].is_null(), "{}", r);
    }
}

#[test]
fn test_savings_ignore_what_was_not_applied_from_the_dashboard() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let mut rows = photos(11..=24, 14.0);
    rows.extend(photos(1..=10, 7.0));
    let r = run_savings(&app, None, &rows);
    assert!(near(&r["total"], 0.0), "{}", r);
    assert_eq!(r["items"], json!([]));
}

#[test]
fn test_savings_stay_in_dollars_whatever_the_currency_period_or_client() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let mut rows = photos(11..=24, 14.0);
    rows.extend(photos(1..=10, 7.0));
    run_savings(&app, Some(10), &rows);
    for (currency, days, client) in [("USD", 30, ALL), ("EUR", 7, "nobody")] {
        let mut ctx = Ctx::new();
        ctx.set_currency(currency, &app);
        let r = data(&app, &ctx, days, client, &app.cut_default()).unwrap();
        assert!(near(&r["savings"]["total"], 10.0), "{}", r["savings"]);
    }
}

fn write_hooks(env: &Env, hooks: Value) {
    env.write_settings(&json!({"hooks": hooks}).to_string());
}

fn seen(app: &App, key: &str, days: i64) {
    let con = db::connect(app).unwrap();
    db::exec(
        &con,
        "INSERT OR REPLACE INTO seen(key, ts) VALUES (?, ?)",
        &[db::s(key), db::s(&now_ts(days * 1440))],
    )
    .unwrap();
}

fn big_read(sid: &str, days_ago: i64) -> Vec<String> {
    let mid = format!("{}_r", sid);
    vec![
        req(
            sid,
            &mid,
            days_ago * 1440,
            50_000,
            1_000,
            "claude-opus-5-5",
            &[("Read", json!({"file_path": "/w/a.py"}))],
            false,
            None,
        ),
        result(&format!("{}_0", mid), 50_000, false),
    ]
}

#[test]
fn test_pauses_benchmark_is_the_share_of_the_spend() {
    let _g = lock();
    let env = Env::new();
    let mut lines = paused("s1", 20);
    lines.extend(paused("s2", 15));
    lines.extend(paused("s3", 12));
    env.write("a.jsonl", &lines);
    write_hooks(
        &env,
        json!({"UserPromptSubmit": [{"hooks": [{"type": "command", "command": "python3 tokenometro-x.py"}]}]}),
    );
    let app = App::new();
    ingest(&app).unwrap();
    seen(&app, "gap_hook", 10);
    let r = data(&app, &Ctx::new(), 90, ALL, &app.cut_default()).unwrap();
    let c = r["recs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x.as_object())
        .find(|x| str_of(x, "id") == "gaps")
        .unwrap();
    let bm = c["benchmark"].as_object().unwrap();
    assert_eq!(
        (str_of(bm, "verdict"), str_of(bm, "unit"), i_of(bm, "days")),
        ("better".to_string(), "percent".to_string(), 10)
    );
    assert!(
        (f_of(bm, "before") - 50.0).abs() < 0.1,
        "before {}",
        bm["before"]
    );
    assert!(f_of(bm, "after").abs() < 0.1);
    assert!(
        str_of(bm, "text").contains("50.0% → 0.0% (-100%)"),
        "{}",
        str_of(bm, "text")
    );
}

#[test]
fn test_reads_benchmark_is_big_reads_per_day_before_and_after_the_hook() {
    let _g = lock();
    let env = Env::new();
    write_hooks(
        &env,
        json!({"PreToolUse": [{"matcher": "Read", "hooks": [{"type": "command", "command": "python3 tokenometro-x.py"}]}]}),
    );
    env.write("a.jsonl", &big_read("s1", 15));
    let app = App::new();
    ingest(&app).unwrap();
    seen(&app, "read_guard", 10);
    let r = data(&app, &Ctx::new(), 30, ALL, &app.cut_default()).unwrap();
    let c = r["recs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x.as_object())
        .find(|x| str_of(x, "id") == "reads")
        .unwrap();
    let bm = c["benchmark"].as_object().unwrap();
    assert_eq!(
        (str_of(bm, "verdict"), str_of(bm, "unit"), i_of(bm, "days")),
        ("better".to_string(), "rate".to_string(), 10)
    );
    assert!(
        (f_of(bm, "before") - 1.0 / 7.0).abs() < 0.001,
        "{}",
        bm["before"]
    );
    assert!(f_of(bm, "after").abs() < 1e-9);
    let text = str_of(bm, "text");
    assert!(text.contains("/day"), "{}", text);
    assert!(text.contains("(-100%)"), "{}", text);
}

#[test]
fn test_the_improvements_file_includes_the_benchmark() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let rec = obj! {
        "id" => val_s("x"), "title" => val_s("T"), "status" => val_s("ok"), "impact" => val_f(1.0),
        "evidence" => val_s("e"), "action" => val_s("a"), "verify" => val_s("v"), "tradeoff" => val_s("t"),
        "tools" => Value::Array(Vec::new()), "prompt" => val_s(""),
        "benchmark" => obj!{"verdict" => val_s("better"), "unit" => val_s("money"), "before" => val_f(10.0),
            "after" => val_f(4.0), "pct" => val_f(-60.0), "days" => val_i(10), "day" => val_s(&d(10)),
            "text" => val_s("10.00 $ → 4.00 $ (-60%) · working")}
    }
    .as_object()
    .unwrap()
    .clone();
    let kpi = obj! {"cost" => val_f(1.0)}.as_object().unwrap().clone();
    reports::write_recs_file(&app, &Ctx::new(), &[rec], &kpi).unwrap();
    let text = std::fs::read_to_string(tokenometro::data::recs_file_path(&app, None)).unwrap();
    assert!(
        text.contains("- **Benchmark:** 10.00 $ → 4.00 $ (-60%) · working"),
        "{}",
        text
    );
}

#[test]
fn test_the_weekly_digest_has_a_benchmark_section() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let today = tokenometro::timeutil::today_local();
    let monday = today - Duration::days(tokenometro::timeutil::weekday_mon0(today) + 7);
    let con = db::connect(&app).unwrap();
    for i in 1..=10 {
        let day = (monday - Duration::days(i)).format("%Y-%m-%d").to_string();
        db::exec(
            &con,
            "INSERT OR REPLACE INTO recs_hist(day, id, status, impact, metric) VALUES(?,?,?,?,?)",
            &[
                db::s(&day),
                db::s("x"),
                db::s("todo"),
                db::f(10.0),
                db::f(1.0),
            ],
        )
        .unwrap();
    }
    for i in 0..7 {
        let day = (monday + Duration::days(i)).format("%Y-%m-%d").to_string();
        db::exec(
            &con,
            "INSERT OR REPLACE INTO recs_hist(day, id, status, impact, metric) VALUES(?,?,?,?,?)",
            &[db::s(&day), db::s("x"), db::s("ok"), db::f(4.0), db::f(1.0)],
        )
        .unwrap();
    }
    let md = reports::digest(&app, &Ctx::new(), monday, false).unwrap();
    assert!(md.contains("## Improvements benchmark"), "{}", md);
    assert!(
        md.contains("- x: 10.00 $ → 4.00 $ (-60%) · working"),
        "{}",
        md
    );
    let js: Value =
        serde_json::from_str(&reports::digest(&app, &Ctx::new(), monday, true).unwrap()).unwrap();
    assert_eq!(js["improvements_benchmark"][0]["verdict"], "better");
    assert_eq!(js["improvements_benchmark"][0]["days"], 7);
}

#[test]
fn test_switching_cache_cards_keeps_what_the_first_one_saved() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut rows = photos(11..=24, 14.0);
    rows.extend(photos(1..=10, 7.0));
    let con = db::connect(&app).unwrap();
    for (days_ago, impact) in &rows {
        db::exec(
            &con,
            "INSERT INTO recs_hist(day, id, status, impact, metric) VALUES(?,'ttl-5m','ok',?,1)",
            &[db::s(&d(*days_ago)), impact.map_or(db::SqlArg::Null, db::f)],
        )
        .unwrap();
    }
    std::fs::create_dir_all(env.tmp.path().join("home").join(".claude")).unwrap();
    tokenometro::settings::apply_rec(&app, "ttl-5m").unwrap();
    db::exec(&con, "UPDATE applied SET day=?", &[db::s(&d(10))]).unwrap();
    tokenometro::settings::apply_rec(&app, "ttl-1h").unwrap();
    let r = recs::savings(&con, &[]).unwrap();
    assert!(near(&r["total"], 10.0), "{}", r);
}
