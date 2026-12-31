mod support;

use chrono::{DateTime, Duration, FixedOffset, TimeZone, Utc};
use serde_json::{json, Value};
use std::collections::HashSet;
use support::*;
use tokenometro::background;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::{data, plan_info, update_info};
use tokenometro::db;
use tokenometro::ingest::ingest;
use tokenometro::obj;
use tokenometro::prices::{cost_expr, from_litellm, load_prices};
use tokenometro::pyfmt::*;
use tokenometro::recs;
use tokenometro::reports;
use tokenometro::settings;
use tokenometro::statusline;

fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
}

// ---------------------------------------------------------------- PlanTest

fn write_plan(env: &Env, reset: DateTime<FixedOffset>, pct: Value) {
    let z = reset.format("%Y-%m-%dT%H:%M:%S.000Z").to_string();
    let v = obj! {
        "at" => val_i(Utc::now().timestamp_millis()), "limits" => Value::Array(vec![obj!{
            "kind" => val_s("five_hour"), "percentUsed" => pct, "resetsAt" => val_s(&z)
        }])
    };
    std::fs::write(env.app_path("plan.json"), dumps_ascii(&v)).unwrap();
}

fn plan(env: &Env, app: &App) -> Value {
    let con = db::connect(app).unwrap();
    let prices = load_prices(&app.paths);
    let c = cost_expr(&prices);
    let mut live = Vec::new();
    let r = plan_info(
        &con,
        &Ctx::new(),
        app,
        &c,
        "(inp+cw5+cw1h+cr+out)",
        &mut live,
        Utc::now(),
    )
    .unwrap();
    let _ = env;
    Value::Object(r)
}

#[test]
fn test_current_window_has_pct() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    write_plan(
        &env,
        (Utc::now() + Duration::hours(2)).fixed_offset(),
        val_i(40),
    );
    let p = plan(&env, &app);
    let w = p["windows"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x.as_object())
        .find(|x| str_of(x, "kind") == "five_hour")
        .unwrap();
    assert_eq!(f_of(w, "pct"), 40.0);
    let left = f_of(w, "reset_min");
    assert!((118.0..=120.0).contains(&left), "reset_min = {left}");
}

#[test]
fn test_expired_window_falls_back_to_rolling() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    write_plan(
        &env,
        (Utc::now() - Duration::hours(1)).fixed_offset(),
        val_i(40),
    );
    let p = plan(&env, &app);
    let w = p["windows"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x.as_object())
        .find(|x| str_of(x, "kind") == "five_hour")
        .unwrap();
    assert!(w["pct"].is_null());
}

/// A week's reading taken three hours ago, with Claude's last reply `reply_min` minutes ago.
fn old_reading(env: &Env, file: &std::path::Path, reply_min: i64) -> Value {
    let v = json!({
        "at": (Utc::now() - Duration::hours(3)).timestamp_millis(),
        "limits": [{"kind": "seven_day", "percentUsed": 70,
            "resetsAt": (Utc::now() + Duration::hours(40)).format("%Y-%m-%dT%H:%M:%S.000Z").to_string()}]
    });
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, dumps_ascii(&v)).unwrap();
    env.write("s.jsonl", &[rec("s", &now_ts(reply_min), "m1")]);
    let app = App::new();
    ingest(&app).unwrap();
    plan(env, &app)
}

#[test]
fn test_a_reading_is_stale_when_claude_kept_replying_without_a_new_one() {
    let _g = lock();
    let env = Env::new();
    let p = old_reading(&env, &env.app_path("plan.json"), 5);
    assert_eq!(p["stale"], json!(true));
    let day = p["read"].as_str().unwrap();
    assert!(
        chrono::NaiveDateTime::parse_from_str(day, "%Y-%m-%dT%H:%M").is_ok(),
        "{day}"
    );
}

#[test]
fn test_a_reading_is_not_stale_when_claude_has_not_been_used_since() {
    let _g = lock();
    let env = Env::new();
    let p = old_reading(&env, &env.app_path("plan.json"), 170);
    assert_eq!(p["stale"], json!(false));
    assert_eq!(p["off"], json!(false));
}

#[test]
fn test_a_stale_reading_says_when_its_source_is_off() {
    let _g = lock();
    let env = Env::new();
    let own = env.app_path("plan.json");
    assert_eq!(old_reading(&env, &own, 5)["off"], json!(true));
    env.write_settings(r#"{"statusLine": {"type": "command", "command": "x"}}"#);
    assert_eq!(old_reading(&env, &own, 5)["off"], json!(false));
    std::fs::remove_file(&own).unwrap();

    let plugin = App::new()
        .paths
        .sub_meter_glob
        .replace('*', "better-claude-1");
    let plugin = std::path::Path::new(&plugin);
    for (on, off) in [
        ("true", false),
        ("false", true),
        (r#"true, "sub-meter@old": false"#, false),
    ] {
        env.write_settings(&format!(
            r#"{{"enabledPlugins": {{"sub-meter@better-claude": {on}}}}}"#
        ));
        let p = old_reading(&env, plugin, 5);
        assert_eq!(p["source"], json!("sub-meter"));
        assert_eq!(p["off"], json!(off), "enabled: {on}");
    }
}

/// Runs `tokenometro statusline` as Claude Code does, with the week at `pct`.
fn run_statusline(pct: i64, resets_at: i64) {
    use std::io::Write;
    let mut child = std::process::Command::new(bin_path())
        .arg("statusline")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let sent =
        json!({"rate_limits": {"seven_day": {"used_percentage": pct, "resets_at": resets_at}}});
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(sent.to_string().as_bytes()).unwrap();
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn test_a_statusline_that_repeats_the_same_figure_is_not_stale() {
    let _g = lock();
    let env = Env::new();
    let file = env.app_path("plan.json");
    let read =
        || -> Value { serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap() };
    assert_eq!(old_reading(&env, &file, 5)["stale"], json!(true));
    let (app, before) = (App::new(), read());
    let reset = DateTime::parse_from_rfc3339(before["limits"][0]["resetsAt"].as_str().unwrap())
        .unwrap()
        .timestamp();

    // an idle session repeats the lower figure it saw long ago
    run_statusline(60, reset);
    assert_eq!(plan(&env, &app)["stale"], json!(true));

    run_statusline(70, reset);
    assert_eq!(plan(&env, &app)["stale"], json!(false));
    // each `at` is a row of plan_hist, and the same % with more spent would raise the estimated cap
    assert_eq!(read()["at"], before["at"]);

    let mut stopped = read();
    let seen = Utc::now() - Duration::hours(2);
    stopped["seen"] = json!(seen.timestamp_millis());
    std::fs::write(&file, dumps_ascii(&stopped)).unwrap();
    let p = plan(&env, &app);
    assert_eq!(p["stale"], json!(true));
    let shown = tokenometro::timeutil::to_local(seen.fixed_offset());
    assert_eq!(p["read"], json!(shown.format("%Y-%m-%dT%H:%M").to_string()));
}

// ---------------------------------------------------------------- StatuslineForecastTest

#[test]
fn test_runs_out_before_the_reset() {
    let now = utc(2026, 11, 25, 12, 0);
    let end = statusline::runs_out(
        70.0,
        (now + Duration::hours(3)).fixed_offset(),
        "five_hour",
        now,
    )
    .unwrap();
    let mins = (end - now).num_microseconds().unwrap() as f64 / 60e6;
    assert!((mins - 51.4).abs() < 0.5, "{}", mins);
}

#[test]
fn test_lasts_until_the_reset_or_too_early_to_tell() {
    let now = utc(2026, 11, 25, 12, 0);
    assert!(statusline::runs_out(
        30.0,
        (now + Duration::hours(3)).fixed_offset(),
        "five_hour",
        now
    )
    .is_none());
    assert!(statusline::runs_out(
        20.0,
        (now + Duration::minutes(290)).fixed_offset(),
        "five_hour",
        now
    )
    .is_none());
    assert!(statusline::runs_out(
        100.0,
        (now + Duration::hours(1)).fixed_offset(),
        "five_hour",
        now
    )
    .is_none());
}

#[test]
fn test_printed_line() {
    let now = utc(2026, 11, 25, 12, 0);
    let end = now + Duration::minutes(30);
    assert!(statusline::label("en", "five_hour", 70.0, Some(end)).starts_with("5h 70% · runs out "));
    assert_eq!(statusline::label("en", "seven_day", 20.0, None), "week 20%");
}

// ---------------------------------------------------------------- UpdateTest

fn save_app(env: &Env, name: &str, v: Value) {
    std::fs::write(env.app_path(name), dumps_ascii(&v)).unwrap();
}

#[test]
fn test_the_rust_release_asks_to_download_the_executable_whatever_the_install() {
    let _g = lock();
    let env = Env::new();
    std::env::set_var("TOKENOMETRO_UPDATE_CHECK", "1");
    let app = App::new();
    save_app(
        &env,
        "update.json",
        json!({"checked": Utc::now().timestamp() as f64, "latest": "999.0.0", "url": "https://example.test/r"}),
    );
    for via in ["git", "plugin", "pipx"] {
        save_app(&env, "install.json", json!({ "via": via }));
        assert_eq!(
            update_info(&app).unwrap()["how"],
            tokenometro::data::RUST_HOW
        );
    }
    save_app(
        &env,
        "update.json",
        json!({"checked": Utc::now().timestamp() as f64, "latest": tokenometro::data::RUST_FROM, "url": "https://example.test/r"}),
    );
    assert!(update_info(&app).unwrap().is_null());
    assert!(tokenometro::data::RUST_HOW.contains("tokenometro install"));
}

#[test]
fn test_check_asks_github_once_a_day_and_can_be_turned_off() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let c2 = calls.clone();
    let mut f =
        |url: &str, _ua: &str, _acc: Option<&str>, _t: u64, _l: usize| -> Result<Vec<u8>, String> {
            c2.borrow_mut().push(url.to_string());
            Ok(br#"{"tag_name": "v99.1.0", "html_url": "https://example.test/r"}"#.to_vec())
        };
    std::env::set_var("TOKENOMETRO_UPDATE_CHECK", "0");
    background::check_update_with(&app, false, &mut f);
    assert!(calls.borrow().is_empty());
    std::env::set_var("TOKENOMETRO_UPDATE_CHECK", "1");
    background::check_update_with(&app, false, &mut f);
    background::check_update_with(&app, false, &mut f);
    assert_eq!(
        *calls.borrow(),
        vec!["https://api.github.com/repos/Jaferdi/tokenometro/releases/latest"]
    );
    assert_eq!(update_info(&app).unwrap()["latest"], "99.1.0");
    let _ = env;
}

// ---------------------------------------------------------------- PriceRefreshTest

const LITELLM: &str = r#"{
  "claude-future-9": {"litellm_provider": "anthropic", "input_cost_per_token": 1e-05, "output_cost_per_token": 5e-05,
                      "cache_read_input_token_cost": 1e-06, "cache_creation_input_token_cost": 1.25e-05},
  "claude-opus-5-5": {"litellm_provider": "anthropic", "input_cost_per_token": 9e-05, "output_cost_per_token": 9e-04},
  "claude-x' OR 1=1 --": {"litellm_provider": "anthropic", "input_cost_per_token": 1e-06, "output_cost_per_token": 1e-06},
  "claude-bad": {"litellm_provider": "anthropic", "input_cost_per_token": "free", "output_cost_per_token": 1e-06},
  "gpt-9": {"litellm_provider": "openai", "input_cost_per_token": 1e-06, "output_cost_per_token": 1e-06},
  "opencode_go/gpt-9": {"litellm_provider": "opencode_go", "input_cost_per_token": 7e-06, "output_cost_per_token": 7e-06},
  "deepseek-v9": {"litellm_provider": "deepseek", "input_cost_per_token": 5e-06, "output_cost_per_token": 5e-06},
  "opencode_go/deepseek-v9": {"litellm_provider": "opencode_go", "input_cost_per_token": 3e-07, "output_cost_per_token": 1.2e-06,
                              "cache_read_input_token_cost": 6e-09},
  "opencode_go/bad' OR 1=1 --": {"litellm_provider": "opencode_go", "input_cost_per_token": 1e-06, "output_cost_per_token": 1e-06},
  "elsewhere/qwen-9": {"litellm_provider": "elsewhere", "input_cost_per_token": 1e-06, "output_cost_per_token": 1e-06}
}"#;
const LITELLM_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";

fn use_models(env: &Env, app: &App, models: &[&str]) {
    let lines: Vec<String> = models
        .iter()
        .enumerate()
        .map(|(i, m)| {
            record(
                "s1",
                &now_ts(0),
                &format!("m{}", i),
                m,
                1_000_000,
                0,
                0,
                "/work/demo",
            )
        })
        .collect();
    env.write("s.jsonl", &lines);
    ingest(app).unwrap();
}

fn model_cost(app: &App, model: &str) -> f64 {
    let con = db::connect(app).unwrap();
    let prices = load_prices(&app.paths);
    let c = cost_expr(&prices);
    let rows = db::q(
        &con,
        &format!("SELECT SUM({}) s FROM msgs WHERE model=?", c),
        &[db::s(model)],
    )
    .unwrap();
    f_of(&rows[0], "s")
}

fn lite_fetch(
    calls: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    fail: std::rc::Rc<std::cell::Cell<bool>>,
) -> impl FnMut(&str, &str, Option<&str>, u64, usize) -> Result<Vec<u8>, String> {
    move |url: &str, _ua: &str, _acc: Option<&str>, _t: u64, _l: usize| {
        calls.borrow_mut().push(url.to_string());
        if fail.get() {
            Err("offline".into())
        } else {
            Ok(LITELLM.as_bytes().to_vec())
        }
    }
}

fn fetch_pair() -> (
    std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    std::rc::Rc<std::cell::Cell<bool>>,
) {
    (
        std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
        std::rc::Rc::new(std::cell::Cell::new(false)),
    )
}

#[test]
fn test_a_model_we_do_not_know_takes_litellm_price_and_ours_win() {
    let _g = lock();
    let env = Env::new();
    std::env::set_var("TOKENOMETRO_PRICE_REFRESH", "1");
    let app = App::new();
    use_models(&env, &app, &["claude-opus-5-5", "claude-future-9-20270101"]);
    let (calls, fail) = fetch_pair();
    let mut f = lite_fetch(calls.clone(), fail);
    background::refresh_prices_with(&app, false, &mut f);
    let p = load_prices(&app.paths);
    let fut = p["claude-future-9"].as_object().unwrap();
    assert!((f_of(fut, "input") - 10.0).abs() < 1e-9);
    assert!((f_of(fut, "output") - 50.0).abs() < 1e-9);
    assert!((f_of(fut, "cache_read") - 1.0).abs() < 1e-9);
    assert!((f_of(fut, "cache_write_5m") - 12.5).abs() < 1e-9);
    assert!((f_of(fut, "cache_write_1h") - 20.0).abs() < 1e-9);
    assert_eq!(p["_sources"], json!({"claude-future-9": "litellm"}));
    assert_ne!(p["claude-opus-5-5"]["input"], 90.0);
    let r = data(&app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    assert!(r["unpriced"].as_array().unwrap().is_empty());
    assert_eq!(r["litellm"], json!(["claude-future-9-20270101"]));
    assert_eq!(*calls.borrow(), vec![LITELLM_URL]);
}

#[test]
fn test_local_prices_win_field_by_field_and_are_not_fetched() {
    let _g = lock();
    let env = Env::new();
    std::env::set_var("TOKENOMETRO_PRICE_REFRESH", "1");
    std::fs::write(
        env.app_path("prices.local.json"),
        r#"{"_note": "mine", "claude-opus-5-5": {"input": 4.5},
            "claude-future-9": {"input": 2, "output": 8, "cache_read": 0.2, "cache_write_5m": 2.5, "cache_write_1h": 4},
            "_currency": {"eur_per_usd": 0.95}}"#,
    )
    .unwrap();
    let repo: Value =
        serde_json::from_str(&std::fs::read_to_string(env.app_path("prices.json")).unwrap())
            .unwrap();
    let app = App::new();
    use_models(&env, &app, &["claude-future-9-20270101"]);
    let (calls, fail) = fetch_pair();
    let mut f = lite_fetch(calls.clone(), fail);
    background::refresh_prices_with(&app, false, &mut f);
    assert!(calls.borrow().is_empty());
    let p = load_prices(&app.paths);
    assert_eq!(p["claude-opus-5-5"]["input"], 4.5);
    assert_eq!(
        p["claude-opus-5-5"]["output"],
        repo["claude-opus-5-5"]["output"]
    );
    assert_eq!(p["claude-future-9"]["input"], 2);
    assert_eq!(p["_currency"]["eur_per_usd"], 0.95);
    assert_eq!(p["_note"], repo["_note"]);
    assert!(
        data(&app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap()["unpriced"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn test_bad_local_prices_are_dropped_instead_of_breaking_the_costs() {
    let _g = lock();
    let env = Env::new();
    std::env::set_var("TOKENOMETRO_PRICE_REFRESH", "0");
    std::fs::write(
        env.app_path("prices.local.json"),
        r#"{"claude-opus-5-5": {"input": "cheap", "output": 30, "cache_read": true},
            "claude-x'); DROP TABLE msgs; --": {"input": 1}, "claude-sonnet-5-5": 3}"#,
    )
    .unwrap();
    let repo: Value =
        serde_json::from_str(&std::fs::read_to_string(env.app_path("prices.json")).unwrap())
            .unwrap();
    let app = App::new();
    let p = load_prices(&app.paths);
    assert_eq!(
        p["claude-opus-5-5"]["input"],
        repo["claude-opus-5-5"]["input"]
    );
    assert_eq!(p["claude-opus-5-5"]["output"], 30);
    assert_eq!(p["claude-sonnet-5-5"], repo["claude-sonnet-5-5"]);
    assert!(!p.keys().any(|k| k.contains("DROP")));
    use_models(&env, &app, &["claude-opus-5-5"]);
    assert!(model_cost(&app, "claude-opus-5-5") > 0.0);
}

#[test]
fn test_a_broken_local_prices_file_is_ignored() {
    let _g = lock();
    let env = Env::new();
    std::env::set_var("TOKENOMETRO_PRICE_REFRESH", "0");
    std::fs::write(env.app_path("prices.local.json"), "{oops").unwrap();
    let app = App::new();
    let repo: Value =
        serde_json::from_str(&std::fs::read_to_string(env.app_path("prices.json")).unwrap())
            .unwrap();
    assert_eq!(load_prices(&app.paths), repo.as_object().unwrap().clone());
}

#[test]
fn test_unsafe_names_and_values_are_dropped() {
    let tbl = from_litellm(&serde_json::from_str::<Value>(LITELLM).unwrap());
    let keys: HashSet<String> = tbl.keys().cloned().collect();
    assert_eq!(
        keys,
        HashSet::from([
            "claude-future-9".to_string(),
            "claude-opus-5-5".to_string(),
            "gpt-9".to_string(),
            "deepseek-v9".to_string()
        ])
    );
}

#[test]
fn test_opencode_go_prices_the_models_their_maker_does_not() {
    let tbl = from_litellm(&serde_json::from_str::<Value>(LITELLM).unwrap());
    assert_eq!(
        tbl["deepseek-v9"],
        serde_json::json!({"input": 0.3, "output": 1.2, "cache_read": 0.006, "cache_write_5m": 0.3, "cache_write_1h": 0.3})
    );
    // OpenAI's own price, not the one OpenCode Go lists
    assert_eq!(tbl["gpt-9"]["input"], 1.0);

    let _g = lock();
    let env = Env::new();
    std::env::set_var("TOKENOMETRO_PRICE_REFRESH", "1");
    let app = App::new();
    use_models(&env, &app, &["deepseek-v9"]);
    let (calls, fail) = fetch_pair();
    background::refresh_prices_with(&app, true, &mut lite_fetch(calls, fail));
    assert_eq!(load_prices(&app.paths)["deepseek-v9"]["output"], 1.2);
}

#[test]
fn test_asks_once_a_day_only_when_needed_and_can_be_turned_off() {
    let _g = lock();
    let env = Env::new();
    std::env::set_var("TOKENOMETRO_PRICE_REFRESH", "1");
    let app = App::new();
    use_models(&env, &app, &["claude-opus-5-5"]);
    let (calls, fail) = fetch_pair();
    let mut f = lite_fetch(calls.clone(), fail);
    background::refresh_prices_with(&app, true, &mut f);
    assert!(calls.borrow().is_empty());
    use_models(&env, &app, &["claude-opus-5-5", "claude-future-9"]);
    std::env::set_var("TOKENOMETRO_PRICE_REFRESH", "0");
    background::refresh_prices_with(&app, true, &mut f);
    assert!(calls.borrow().is_empty());
    std::env::set_var("TOKENOMETRO_PRICE_REFRESH", "1");
    background::refresh_prices_with(&app, true, &mut f);
    background::refresh_prices_with(&app, false, &mut f);
    assert_eq!(*calls.borrow(), vec![LITELLM_URL]);
}

#[test]
fn test_offline_changes_nothing() {
    let _g = lock();
    let env = Env::new();
    std::env::set_var("TOKENOMETRO_PRICE_REFRESH", "1");
    let app = App::new();
    use_models(&env, &app, &["claude-future-9"]);
    let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let fail = std::rc::Rc::new(std::cell::Cell::new(true));
    let mut f = lite_fetch(calls, fail);
    background::refresh_prices_with(&app, false, &mut f);
    assert!(!load_prices(&app.paths).contains_key("claude-future-9"));
    let r = data(&app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    let names: Vec<Value> = r["unpriced"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["model"].clone())
        .collect();
    assert_eq!(names, vec![json!("claude-future-9")]);
}

// ---------------------------------------------------------------- CliTest

#[test]
fn test_help_and_unknown_command() {
    let c = std::process::Command::new(bin_path())
        .arg("help")
        .status()
        .unwrap()
        .code()
        .unwrap();
    assert_eq!(c, 0);
    let c = std::process::Command::new(bin_path())
        .arg("nope")
        .status()
        .unwrap()
        .code()
        .unwrap();
    assert_eq!(c, 2);
}

// ---------------------------------------------------------------- I18nTest

fn i18n_keys(s: &str) -> HashSet<String> {
    let re =
        fancy_regex::Regex::new(r#"(?:^|[{,\s])([a-zA-Z_][a-zA-Z0-9_]*):(?=['\"`(])"#).unwrap();
    re.captures_iter(s)
        .filter_map(|c| c.ok())
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect()
}

fn page_src() -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets")
            .join("page.html"),
    )
    .unwrap()
}

#[test]
fn test_same_keys_in_both_languages() {
    let src = page_src();
    let block = &src[src.find("const I18N").unwrap()..];
    let en = &block[block.find("en:{").unwrap()..block.find("es:{").unwrap()];
    let es_start = block.find("es:{").unwrap();
    let es = &block[es_start..es_start + block[es_start..].find("};").unwrap()];
    let (ke, ks) = (i18n_keys(en), i18n_keys(es));
    assert!(
        ke.difference(&ks).next().is_none(),
        "missing in es: {:?}",
        ke.difference(&ks).collect::<Vec<_>>()
    );
    assert!(
        ks.difference(&ke).next().is_none(),
        "missing in en: {:?}",
        ks.difference(&ke).collect::<Vec<_>>()
    );
}

#[test]
fn test_every_used_key_exists() {
    let page = page_src();
    let block = &page[page.find("const I18N").unwrap()..];
    let en = &block[block.find("en:{").unwrap()..block.find("es:{").unwrap()];
    let defined = i18n_keys(en);
    let mut used = HashSet::new();
    let t_re = regex::Regex::new(r"\bt\('([a-zA-Z0-9_]+)'").unwrap();
    for c in t_re.captures_iter(&page) {
        used.insert(c[1].to_string());
    }
    let d_re = regex::Regex::new(r#"data-i18n(?:-aria|-title)?="([a-zA-Z0-9_]+)""#).unwrap();
    for c in d_re.captures_iter(&page) {
        used.insert(c[1].to_string());
    }
    let missing: Vec<_> = used.difference(&defined).cloned().collect();
    assert!(missing.is_empty(), "{:?}", missing);
}

// ---------------------------------------------------------------- ApplyTest

fn settings_parsed(env: &Env) -> Value {
    serde_json::from_str(&std::fs::read_to_string(env.settings()).unwrap()).unwrap()
}

fn page_token(body: &str) -> String {
    let i = body.find("const PTOK='").expect("PTOK");
    body[i + "const PTOK='".len()..i + "const PTOK='".len() + 32].to_string()
}

#[test]
fn test_apply_sets_the_key_keeps_the_rest_and_undo_puts_it_back() {
    let _g = lock();
    let env = Env::new();
    env.write_settings(r#"{"model": "opus", "env": {"FOO": "1"}}"#);
    let app = App::new();
    settings::apply_rec(&app, "subagent-model").unwrap();
    assert_eq!(
        settings_parsed(&env),
        json!({"model": "opus", "env": {"FOO": "1", "CLAUDE_CODE_SUBAGENT_MODEL": "sonnet"}})
    );
    let names: Vec<String> = std::fs::read_dir(std::path::Path::new(&env.home).join(".claude"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".bak-tokenometro-"))
        .collect();
    assert!(!names.is_empty());
    settings::apply_rec(&app, "subagent-model").unwrap();
    settings::undo_rec(&app, "subagent-model").unwrap();
    assert_eq!(
        settings_parsed(&env),
        json!({"model": "opus", "env": {"FOO": "1"}})
    );
}

#[test]
fn test_undo_leaves_what_you_changed_by_hand() {
    let _g = lock();
    let env = Env::new();
    env.write_settings(r#"{"autoCompactWindow": 200000}"#);
    let app = App::new();
    settings::apply_rec(&app, "ctx").unwrap();
    assert_eq!(settings_parsed(&env)["autoCompactWindow"], 300000);
    env.write_settings(r#"{"autoCompactWindow": 250000}"#);
    settings::undo_rec(&app, "ctx").unwrap();
    assert_eq!(settings_parsed(&env)["autoCompactWindow"], 250000);
}

#[test]
fn test_only_known_recommendations() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    assert!(settings::apply_rec(&app, "anything").is_err());
    assert!(settings::undo_rec(&app, "ctx").is_err());
}

#[test]
fn test_card_offers_apply_and_then_shows_it_applied() {
    let _g = lock();
    let env = Env::new();
    env.write_settings("{}");
    let app = App::new();
    let mut recs = vec![
        obj! {"id" => val_s("ctx"), "status" => val_s("todo")}
            .as_object()
            .unwrap()
            .clone(),
        obj! {"id" => val_s("reads"), "status" => val_s("todo")}
            .as_object()
            .unwrap()
            .clone(),
    ];
    let con = db::connect(&app).unwrap();
    recs::attach_applied(&con, &app, &mut recs).unwrap();
    assert_eq!(
        (
            recs[0]["can_apply"].as_bool().unwrap(),
            recs[1]["can_apply"].as_bool().unwrap()
        ),
        (true, false)
    );
    settings::apply_rec(&app, "ctx").unwrap();
    recs::attach_applied(&con, &app, &mut recs).unwrap();
    assert_eq!(recs[0]["can_apply"], false);
    assert_eq!(
        recs[0]["applied"]["day"],
        tokenometro::timeutil::today_local()
            .format("%Y-%m-%d")
            .to_string()
    );
}

#[test]
fn test_http_apply_needs_the_page_token() {
    let _g = lock();
    let env = Env::new();
    env.write_settings("{}");
    let _app = App::new();
    let srv = ServerGuard::start();
    let port = srv.port;
    let (st, _, body) = http(port, "GET", "/", &[], b"");
    assert_eq!(st, 200);
    let tok = page_token(&String::from_utf8_lossy(&body));
    let post =
        |headers: &[(&str, &str)]| http(port, "POST", "/api/apply", headers, b"{\"id\": \"ctx\"}");
    for h in [
        vec![],
        vec![("X-Tokenometro-Page", "wrong")],
        vec![
            ("X-Tokenometro-Page", &tok),
            ("Origin", "https://evil.example"),
        ],
    ] {
        let (st, _, _) = post(&h);
        assert_eq!(st, 403);
    }
    assert!(settings_parsed(&env).get("autoCompactWindow").is_none());
    let (st, _, body) = post(&[("X-Tokenometro-Page", &tok)]);
    assert_eq!(st, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({"ok": true})
    );
    assert_eq!(settings_parsed(&env)["autoCompactWindow"], 300000);
}

#[test]
fn test_http_apply_answers_json_even_if_the_database_fails() {
    let _g = lock();
    let env = Env::new();
    env.write_settings("{}");
    let app = App::new();
    let con = db::connect(&app).unwrap();
    db::exec(
        &con,
        "CREATE TRIGGER fail_applied BEFORE INSERT ON applied BEGIN SELECT RAISE(ABORT, 'database is locked'); END",
        &[],
    )
    .unwrap();
    drop(con);
    let srv = ServerGuard::start();
    let port = srv.port;
    let tok = page_token(&String::from_utf8_lossy(
        &http(port, "GET", "/", &[], b"").2,
    ));
    let (st, ctype, body) = http(
        port,
        "POST",
        "/api/apply",
        &[("X-Tokenometro-Page", &tok)],
        b"{\"id\": \"ctx\"}",
    );
    assert_eq!(st, 500);
    assert!(ctype
        .get("content-type")
        .map(|x| x.starts_with("application/json"))
        .unwrap_or(false));
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["ok"], false);
    assert!(
        v["error"].as_str().unwrap().contains("locked"),
        "{}",
        v["error"]
    );
}

// ---------------------------------------------------------------- ReportTest

fn report_env() -> (Env, App) {
    let env = Env::new();
    std::fs::write(
        env.app_path("clients.json"),
        r#"{"clients": {"acme": ["/work/"]}}"#,
    )
    .unwrap();
    let app = App::new();
    let now = Utc::now().format("%Y-%m-%dT%H:%M:%S.000Z").to_string();
    let sid = "11111111-1111-4111-a111-111111111111";
    env.write(
        "s.jsonl",
        &[
            record(
                sid,
                &now,
                "m1",
                "claude-opus-5-5",
                1_000_000,
                0,
                0,
                "/work/demo",
            ),
            record(sid, &now, "m2", "claude-future-9", 10, 0, 0, "/work/demo"),
        ],
    );
    ingest(&app).unwrap();
    (env, app)
}

fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut q = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if q {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    q = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' {
            q = true;
        } else if c == ',' {
            row.push(std::mem::take(&mut field));
        } else if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
        } else if c == '\n' {
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
        } else {
            field.push(c);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn csv_dicts(text: &str) -> Vec<std::collections::HashMap<String, String>> {
    let rows = parse_csv(text);
    if rows.is_empty() {
        return Vec::new();
    }
    let head = &rows[0];
    rows[1..]
        .iter()
        .filter(|r| !r.is_empty())
        .map(|r| head.iter().cloned().zip(r.iter().cloned()).collect())
        .collect()
}

#[test]
fn test_unpriced_models_are_reported() {
    let _g = lock();
    let (_env, app) = report_env();
    let r = data(&app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    let names: Vec<Value> = r["unpriced"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["model"].clone())
        .collect();
    assert_eq!(names, vec![json!("claude-future-9")]);
}

#[test]
fn test_csv_report() {
    let _g = lock();
    let (_env, app) = report_env();
    let month = tokenometro::timeutil::now_local()
        .format("%Y-%m")
        .to_string();
    let mut ctx = Ctx::new();
    ctx.set_currency("EUR", &app);
    let rows = csv_dicts(&reports::report(&app, &ctx, &month, "session", ALL, false).unwrap());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["client"], "acme");
    assert!(rows[0]["cost_usd"].parse::<f64>().unwrap() > 0.0);
    assert!(rows[0].contains_key("cost_eur"));
    let by_client = csv_dicts(&reports::report(&app, &ctx, &month, "client", ALL, false).unwrap());
    let clients: Vec<&str> = by_client.iter().map(|r| r["client"].as_str()).collect();
    assert_eq!(clients, vec!["acme"]);
    assert_eq!(
        reports::report(&app, &ctx, "1999-01", "session", ALL, false)
            .unwrap()
            .matches('\n')
            .count(),
        1
    );
}

#[test]
fn test_json_report_and_digest() {
    let _g = lock();
    let (_env, app) = report_env();
    let month = tokenometro::timeutil::now_local()
        .format("%Y-%m")
        .to_string();
    let mut ctx = Ctx::new();
    ctx.set_currency("EUR", &app);
    let r: Value =
        serde_json::from_str(&reports::report(&app, &ctx, &month, "session", ALL, true).unwrap())
            .unwrap();
    assert_eq!(r["month"], month);
    assert_eq!(r["rows"].as_array().unwrap().len(), 1);
    let row = r["rows"][0].as_object().unwrap();
    assert_eq!(str_of(row, "client"), "acme");
    assert!(f_of(row, "cost_usd") > 0.0);
    assert!(row.contains_key("cost_eur"));
    assert_eq!(i_of(row, "input_tokens"), 1_000_010);
    let r2: Value =
        serde_json::from_str(&reports::report(&app, &ctx, "1999-01", "client", ALL, true).unwrap())
            .unwrap();
    assert!(r2["rows"].as_array().unwrap().is_empty());
    let today = tokenometro::timeutil::today_local();
    let monday = today - Duration::days(tokenometro::timeutil::weekday_mon0(today));
    let d: Value =
        serde_json::from_str(&reports::digest(&app, &ctx, monday, true).unwrap()).unwrap();
    assert!(d["cost_usd"].as_f64().unwrap() > 0.0);
    assert_eq!(d["sessions"], 1);
    assert_eq!(d["unpriced_models"], json!(["claude-future-9"]));
    assert_eq!(
        d["top_sessions"][0]["session"],
        "11111111-1111-4111-a111-111111111111"
    );
}

#[test]
fn test_csv_cells_are_never_formulas() {
    assert_eq!(
        reports::_cell(&val_s("=HYPERLINK(\"http://x\")")),
        "'=HYPERLINK(\"http://x\")"
    );
    assert_eq!(reports::_cell(&val_s("@SUM(A1)")), "'@SUM(A1)");
    assert_eq!(
        reports::_cell(&val_s("Add refund endpoint")),
        "Add refund endpoint"
    );
    assert_eq!(reports::_cell(&val_f(-3.5)), -3.5);
}
