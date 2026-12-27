//! The times the plan ran out: what Claude Code and Codex leave in their sessions, the dial and the history.
mod support;

use chrono::{DateTime, Duration, FixedOffset, Utc};
use serde_json::{json, Value};
use support::*;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::data_by;
use tokenometro::ingest::ingest;
use tokenometro::pyfmt::Obj;
use tokenometro::timeutil::to_local;

const OPUS: &str = "claude-opus-5-5";
const SONNET: &str = "claude-sonnet-4-5";

fn data(app: &App, days: i64, client: &str, src: &str) -> Obj {
    data_by(app, &Ctx::new(), days, client, &app.cut_default(), src).unwrap()
}

fn all(app: &App) -> Obj {
    data(app, 30, ALL, ALL)
}

fn window(r: &Obj, kind: &str) -> Value {
    let windows = r["plan"]["windows"].as_array().unwrap();
    windows.iter().find(|w| w["kind"] == kind).unwrap().clone()
}

fn hits(r: &Obj) -> Vec<Value> {
    r["plan_hits"].as_array().unwrap().clone()
}

fn local(minutes_ago: i64) -> String {
    let t: DateTime<FixedOffset> = (Utc::now() - Duration::minutes(minutes_ago)).fixed_offset();
    to_local(t).format("%Y-%m-%dT%H:%M").to_string()
}

fn about(v: &Value, wanted: i64) -> bool {
    (wanted - 2..=wanted).contains(&v.as_i64().unwrap())
}

fn close(v: &Value, wanted: f64) -> bool {
    (v.as_f64().unwrap() - wanted).abs() < 1e-6
}

fn quota(kind: &str, resets_in: i64) -> Value {
    let reset = (Utc::now() + Duration::minutes(resets_in)).timestamp();
    json!({"status": "rejected", "resetsAt": reset, "rateLimitType": kind, "overageStatus": "rejected",
        "overageDisabledReason": "org_level_disabled", "isUsingOverage": false})
}

/// The answer Claude Code makes up when the plan has nothing left.
fn refusal(sid: &str, minutes_ago: i64, quota: Value) -> String {
    json!({"parentUuid": null, "isSidechain": false, "type": "assistant", "uuid": format!("{sid}-{minutes_ago}"),
        "timestamp": now_ts(minutes_ago), "sessionId": sid, "cwd": "/work/demo", "isApiErrorMessage": true,
        "error": "rate_limit", "apiErrorStatus": 429, "quotaLimits": quota,
        "message": {"id": format!("{sid}-{minutes_ago}"), "model": "<synthetic>", "role": "assistant",
            "usage": {"input_tokens": 0, "output_tokens": 0, "cache_read_input_tokens": 0},
            "content": [{"type": "text", "text": "You've hit your 5-hour limit · resets 2:50pm (Europe/Madrid)"}]}})
    .to_string()
}

/// What the status line of Claude Code leaves: the % of each window and in how many minutes it resets.
fn read_plan(env: &Env, minutes_ago: i64, limits: &[(&str, f64, i64)]) {
    let at = |minutes: i64| Utc::now() + Duration::minutes(minutes);
    let limits: Vec<Value> = limits
        .iter()
        .map(|(kind, pct, resets_in)| {
            let reset = at(*resets_in).format("%Y-%m-%dT%H:%M:%S.000Z").to_string();
            json!({"kind": kind, "percentUsed": pct, "resetsAt": reset})
        })
        .collect();
    let d = json!({"at": at(-minutes_ago).timestamp_millis(), "limits": limits});
    std::fs::write(env.app_path("plan.json"), d.to_string()).unwrap();
}

/// A request that costs `usd` with the prices of the repository: $4 per million.
fn spend(sid: &str, minutes_ago: i64, usd: f64) -> String {
    let tokens = (usd / 4.0 * 1e6) as i64;
    let (ts, id) = (now_ts(minutes_ago), format!("m-{sid}-{minutes_ago}"));
    record(sid, &ts, &id, OPUS, tokens, 0, 0, "/work/demo")
}

#[test]
fn a_refused_message_leaves_the_window_at_100_until_it_resets() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write(
        "s.jsonl",
        &[
            spend("s", 60, 20.0),
            refusal("s", 40, quota("five_hour", 90)),
        ],
    );
    ingest(&app).unwrap();
    let r = all(&app);
    assert!(r["plan"]["source"].is_null());
    let w = window(&r, "five_hour");
    assert_eq!(
        (&w["pct"], &w["full"]),
        (&json!(100.0), &json!(true)),
        "{w}"
    );
    assert_eq!(w["limit_at"], json!(local(40)));
    assert!(about(&w["reset_min"], 90), "{w}");
    assert!(close(&w["cost"], 20.0), "{w}");
    assert!(window(&r, "seven_day")["pct"].is_null());
    // the made-up answer is not a request
    assert_eq!(rows(&app, "SELECT COUNT(*) FROM msgs"), json!([[1]]));
}

#[test]
fn once_the_window_resets_it_says_at_how_much_the_limit_came() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let day = 1440;
    let mut lines = Vec::new();
    for (days, usd) in [(3, 30.0), (2, 10.0), (1, 20.0)] {
        lines.push(spend("s", days * day + 30, usd));
        lines.push(refusal(
            "s",
            days * day,
            quota("five_hour", 60 - days * day),
        ));
    }
    lines.push(spend("s", 5, 1.0));
    env.write("s.jsonl", &lines);
    ingest(&app).unwrap();
    let w = window(&all(&app), "five_hour");
    assert!(w["pct"].is_null() && w["limit_at"].is_null(), "{w}");
    assert!(close(&w["limit_cost"], 20.0), "{w}");
    assert_eq!(w["limit_n"], 3);
}

#[test]
fn a_reply_after_the_refusal_means_that_there_is_plan_again() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut lines = vec![
        spend("s", 60, 20.0),
        refusal("s", 40, quota("five_hour", 90)),
        spend("s", 39, 1.0), // it was already on its way
    ];
    env.write("s.jsonl", &lines);
    ingest(&app).unwrap();
    assert_eq!(window(&all(&app), "five_hour")["pct"], 100.0);
    lines.push(spend("s", 5, 1.0));
    env.write("s.jsonl", &lines);
    ingest(&app).unwrap();
    let r = all(&app);
    assert!(window(&r, "five_hour")["pct"].is_null());
    assert_eq!(hits(&r).len(), 1);
}

#[test]
fn a_refusal_beats_the_last_reading_of_its_window() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    read_plan(
        &env,
        45,
        &[("five_hour", 97.0, 60), ("seven_day", 30.0, 3000)],
    );
    env.write(
        "s.jsonl",
        &[
            spend("s", 60, 20.0),
            refusal("s", 40, quota("five_hour", 60)),
        ],
    );
    ingest(&app).unwrap();
    let r = all(&app);
    assert_eq!(r["plan"]["source"], "statusLine");
    assert_eq!(r["plan"]["windows"].as_array().unwrap().len(), 2);
    assert_eq!(window(&r, "five_hour")["pct"], 100.0);
    let week = window(&r, "seven_day");
    assert_eq!(week["pct"], 30.0);
    assert!(week["limit_at"].is_null());
}

#[test]
fn a_reading_at_100_is_not_a_refused_message() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    read_plan(&env, 40, &[("five_hour", 100.0, 60)]);
    let mut lines = vec![spend("s", 60, 20.0)];
    env.write("s.jsonl", &lines);
    ingest(&app).unwrap();
    all(&app);
    let r = all(&app);
    let w = window(&r, "five_hour");
    assert_eq!((&w["pct"], &w["full"]), (&json!(100.0), &json!(true)));
    assert!(w["limit_at"].is_null(), "{w}");
    // but the window did run out
    assert_eq!(hits(&r)[0]["at"], json!(local(40)));
    lines.push(refusal("s", 20, quota("five_hour", 60)));
    env.write("s.jsonl", &lines);
    ingest(&app).unwrap();
    let r = all(&app);
    assert_eq!(window(&r, "five_hour")["limit_at"], json!(local(20)));
    assert_eq!(hits(&r).len(), 1);
}

#[test]
fn a_refusal_after_some_replies_counts_again() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let refused = |minutes_ago: i64| refusal("s", minutes_ago, quota("five_hour", 100));
    let lines = [
        spend("s", 190, 20.0),
        refused(180),
        spend("s", 120, 5.0),
        refused(90),
        refused(80),
    ];
    env.write("s.jsonl", &lines);
    ingest(&app).unwrap();
    let r = all(&app);
    let w = window(&r, "five_hour");
    assert_eq!(w["pct"], 100.0, "{w}");
    assert_eq!(w["limit_at"], json!(local(90)));
    let found = hits(&r);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["at"], json!(local(180)));
}

#[test]
fn a_reading_from_after_its_reset_is_not_a_time_it_ran_out() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    // a new % of the week is written down with what was known of the other window
    read_plan(
        &env,
        30,
        &[("five_hour", 100.0, -90), ("seven_day", 40.0, 3000)],
    );
    env.write("s.jsonl", &[spend("s", 200, 20.0)]);
    ingest(&app).unwrap();
    all(&app);
    let found = hits(&all(&app));
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn only_the_first_refusal_of_a_window_weighs_in_the_ceiling() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut lines = Vec::new();
    for ago in [2 * 1440, 1440] {
        lines.push(spend("s", ago + 30, 40.0));
        lines.push(refusal("s", ago, quota("five_hour", 60 - ago)));
    }
    lines.push(spend("s", 60, 10.0));
    lines.extend((37..=40).map(|ago| refusal("s", ago, quota("five_hour", 90))));
    env.write("s.jsonl", &lines);
    ingest(&app).unwrap();
    let w = window(&all(&app), "five_hour");
    assert!(close(&w["cap"], 40.0), "{w}");
    assert_eq!(w["limit_at"], json!(local(40)));
}

#[test]
fn each_window_that_ran_out_counts_once_with_who_spent_it() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let title = json!({"type": "custom-title", "customTitle": "Reports", "sessionId": "b"});
    let old = 3 * 1440;
    env.write(
        "a.jsonl",
        &[
            spend("a", old + 400, 50.0), // before that window
            spend("a", old + 100, 5.0),
            refusal("a", old, quota("five_hour", 30 - old)),
            spend("a", 195, 10.0),
            refusal("a", 90, quota("five_hour", 100)),
            refusal("a", 80, quota("five_hour", 100)),
        ],
    );
    env.write(
        "b.jsonl",
        &[
            title.to_string(),
            spend("b", 150, 30.0),
            record(
                "b",
                &now_ts(140),
                "m-son",
                SONNET,
                1_000_000,
                0,
                0,
                "/work/demo",
            ),
            refusal("b", 85, quota("five_hour", 100)),
        ],
    );
    ingest(&app).unwrap();
    let r = all(&app);
    let found = hits(&r);
    assert_eq!(found.len(), 2, "{found:?}");
    let last = &found[0];
    assert_eq!(last["at"], json!(local(90)));
    assert_eq!(
        (&last["src"], &last["kind"]),
        (&json!("claude"), &json!("five_hour"))
    );
    assert!(about(&last["wait_min"], 190), "{last}");
    assert!(close(&last["cost"], 43.0), "{last}");
    assert_eq!(last["sessions_n"], 2);
    let who = &last["sessions"];
    assert_eq!(
        (&who[0]["session"], &who[0]["title"]),
        (&json!("b"), &json!("Reports"))
    );
    assert!(close(&who[0]["cost"], 33.0) && close(&who[1]["cost"], 10.0));
    let models = &last["models"];
    assert_eq!(
        (&models[0]["model"], &models[1]["model"]),
        (&json!(OPUS), &json!(SONNET))
    );
    assert!(close(&models[0]["cost"], 40.0) && close(&models[1]["cost"], 3.0));
    assert!(close(&found[1]["cost"], 5.0), "{}", found[1]);

    // the period is the one chosen, and the limit is of the account: with one client it would say nothing true
    assert_eq!(hits(&data(&app, 2, ALL, ALL)).len(), 1);
    assert_eq!(hits(&data(&app, 30, ALL, "claude")).len(), 2);
    assert!(hits(&data(&app, 30, ALL, "codex")).is_empty());
    assert!(hits(&data(&app, 30, "otros", ALL)).is_empty());
}

#[test]
fn the_weekly_limit_of_one_model_is_not_the_whole_week() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let sonnet = record(
        "s",
        &now_ts(3000),
        "m-son",
        SONNET,
        1_000_000,
        0,
        0,
        "/work/demo",
    );
    env.write(
        "s.jsonl",
        &[
            sonnet,
            spend("s", 2000, 40.0),
            refusal("s", 40, quota("seven_day_opus", 4000)),
        ],
    );
    ingest(&app).unwrap();
    let r = all(&app);
    assert!(window(&r, "seven_day")["pct"].is_null());
    let found = hits(&r);
    assert_eq!(found[0]["kind"], "seven_day_opus");
    assert!(close(&found[0]["cost"], 40.0), "{}", found[0]);
}

#[test]
fn only_a_refusal_with_its_window_counts() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let with = |k: &str, v: Value| {
        let mut q = quota("five_hour", 90);
        q[k] = v;
        q
    };
    let odd = [
        with("status", json!("allowed_warning")),
        with("rateLimitType", json!("overage")),
        with("rateLimitType", json!(5)),
        with("resetsAt", json!("soon")),
        with("resetsAt", json!(i64::MAX)),
        with("resetsAt", json!(Utc::now().timestamp_millis())),
        quota("five_hour", -60), // it had already reset
        quota("five_hour", 400), // longer than the window
        json!([]),
        Value::Null,
    ];
    let mut lines = vec![spend("s", 60, 20.0)];
    lines.extend(
        odd.iter()
            .enumerate()
            .map(|(i, q)| refusal("s", 40 - i as i64, q.clone())),
    );
    env.write("s.jsonl", &lines);
    ingest(&app).unwrap();
    assert_eq!(rows(&app, "SELECT COUNT(*) FROM plan_hist"), json!([[0]]));
    let r = all(&app);
    assert_eq!(r["ingest_errors"]["n"], 0);
    assert!(hits(&r).is_empty());
    assert!(window(&r, "five_hour")["limit_cost"].is_null());
}

#[test]
fn a_subagent_can_be_the_one_that_is_refused() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut d: Value = serde_json::from_str(&refusal("s", 40, quota("five_hour", 90))).unwrap();
    d["isSidechain"] = json!(true);
    d["agentId"] = json!("a1");
    env.write("s.jsonl", &[spend("s", 60, 20.0)]);
    env.write_at(
        &format!("{}/s/subagents/agent-a1.jsonl", env.proj()),
        format!("{d}\n").as_bytes(),
    );
    ingest(&app).unwrap();
    assert_eq!(window(&all(&app), "five_hour")["pct"], 100.0);
}

#[test]
fn a_codex_window_at_100_counts_too() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let at = |minutes_ago: i64, kind: &str, payload: Value| {
        json!({"timestamp": now_ts(minutes_ago), "type": kind, "payload": payload}).to_string()
    };
    let reading = |minutes_ago: i64, pct: f64, jitter: i64| {
        let reset = (Utc::now() + Duration::minutes(60)).timestamp() + jitter;
        let primary = json!({"used_percent": pct, "window_minutes": 300, "resets_at": reset});
        let limits = json!({"limit_id": "codex", "primary": primary});
        at(
            minutes_ago,
            "event_msg",
            json!({"type": "token_count", "info": null, "rate_limits": limits}),
        )
    };
    let id = "0000aaaa-0000-7000-8000-000000000001";
    let usage = json!({"input_tokens": 1_000_000, "cached_input_tokens": 0, "output_tokens": 0,
        "reasoning_output_tokens": 0, "total_tokens": 1_000_000});
    let spent = |minutes_ago: i64, response: &str| {
        at(
            minutes_ago,
            "token_usage_record",
            json!({"thread_id": id, "session_id": id, "turn_id": "t1", "response_id": response, "usage": usage}),
        )
    };
    let lines = [
        at(
            100,
            "session_meta",
            json!({"id": id, "session_id": id, "cwd": "/work/demo"}),
        ),
        at(
            100,
            "turn_context",
            json!({"turn_id": "t1", "cwd": "/work/demo", "model": "gpt-5.3-codex"}),
        ),
        spent(90, "r1"),
        reading(89, 60.0, 0),
        spent(80, "r2"),
        reading(79, 100.0, 1),
        spent(70, "r3"), // with credits it goes on
        reading(69, 104.0, -2),
    ];
    let day = Utc::now().format("%Y/%m/%d").to_string();
    env.write_at(
        &format!("{}/.codex/sessions/{day}/rollout-x-{id}.jsonl", env.home),
        format!("{}\n", lines.join("\n")).as_bytes(),
    );
    ingest(&app).unwrap();
    let r = all(&app);
    let found = hits(&r);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        (&found[0]["src"], &found[0]["kind"]),
        (&json!("codex"), &json!("codex:300"))
    );
    assert_eq!(found[0]["at"], json!(local(79)));
    let total = rows(&app, "SELECT COUNT(*) FROM msgs WHERE src='codex'");
    assert_eq!(total, json!([[3]]));
    let whole = r["kpi_range"]["cost"].as_f64().unwrap();
    assert!(close(&found[0]["cost"], whole * 2.0 / 3.0), "{}", found[0]);
}

#[test]
fn refusals_in_sessions_read_by_an_older_version() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write(
        "s.jsonl",
        &[
            spend("s", 60, 20.0),
            refusal("s", 40, quota("five_hour", 90)),
        ],
    );
    ingest(&app).unwrap();
    let msgs = rows(&app, "SELECT * FROM msgs ORDER BY id");
    let raw = rusqlite::Connection::open(&app.paths.db).unwrap();
    raw.execute_batch("DROP INDEX i_plan_hist_full; DELETE FROM plan_hist;")
        .unwrap();
    drop(raw);
    let app = App::new();
    ingest(&app).unwrap();
    assert_eq!(hits(&all(&app)).len(), 1);
    assert_eq!(rows(&app, "SELECT * FROM msgs ORDER BY id"), msgs);
}
