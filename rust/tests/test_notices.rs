//! The notices of the system: what each look at the plan tells, once, and the switch of the page. Nothing here shows one.
mod support;

use chrono::{DateTime, Duration, Timelike, Utc};
use serde_json::{json, Value};
use support::*;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::data_by;
use tokenometro::ingest::ingest;
use tokenometro::timeutil::{to_local, today_local, weekday_mon0};
use tokenometro::{db, notices, reports};

const DAY: i64 = 1440;
const OPUS: &str = "claude-opus-5-5";

fn at(minutes: i64) -> DateTime<Utc> {
    Utc::now() + Duration::minutes(minutes)
}

fn set(app: &App, id: &str, lang: &str) -> Vec<String> {
    let mut out = Vec::new();
    notices::set(app, id, lang, &mut |_, title, body| {
        out.push(format!("{title} | {body}"));
        Ok(())
    })
    .unwrap();
    out
}

/// What a look at the plan tells, as if it were made in some minutes.
fn look(app: &App, in_minutes: i64) -> Vec<String> {
    let mut out = Vec::new();
    notices::watch(app, at(in_minutes), &mut |_, title, body| {
        out.push(format!("{title} | {body}"));
        Ok(())
    })
    .unwrap();
    out
}

/// A single notice, that starts like that and ends with that hour: before it goes the day, when it is not today.
fn one(told: &[String], start: &str, end: DateTime<Utc>) {
    let end = to_local(end.fixed_offset()).format(" %H:%M.").to_string();
    let as_wanted = told.len() == 1 && told[0].starts_with(start) && told[0].ends_with(&end);
    assert!(as_wanted, "{start} …{end} is not {told:?}");
}

fn is_on(app: &App) -> Value {
    let r = data_by(app, &Ctx::new(), 7, ALL, &app.cut_default(), ALL).unwrap();
    r["notices"].clone()
}

/// What the status line of Claude Code leaves: the % of each window and when it resets.
fn read_plan(env: &Env, minutes_ago: i64, limits: &[(&str, f64, DateTime<Utc>)]) {
    let limits: Vec<Value> = limits
        .iter()
        .map(|(kind, pct, reset)| {
            let reset = reset.format("%Y-%m-%dT%H:%M:%S.000Z").to_string();
            json!({"kind": kind, "percentUsed": pct, "resetsAt": reset})
        })
        .collect();
    let d = json!({"at": at(-minutes_ago).timestamp_millis(), "limits": limits});
    std::fs::write(env.app_path("plan.json"), d.to_string()).unwrap();
}

/// A message that Claude Code refuses because that window is used up.
fn refusal(minutes_ago: i64, kind: &str, reset: DateTime<Utc>) -> String {
    json!({"type": "assistant", "timestamp": now_ts(minutes_ago), "sessionId": "s", "cwd": "/work/demo",
        "isApiErrorMessage": true, "error": "rate_limit",
        "quotaLimits": {"status": "rejected", "resetsAt": reset.timestamp(), "rateLimitType": kind},
        "message": {"id": format!("{kind}-{minutes_ago}"), "model": "<synthetic>", "role": "assistant",
            "usage": {"input_tokens": 0, "output_tokens": 0, "cache_read_input_tokens": 0}, "content": []}})
    .to_string()
}

fn reply(minutes_ago: i64, tokens: i64) -> String {
    let id = format!("m-{minutes_ago}");
    record(
        "s",
        &now_ts(minutes_ago),
        &id,
        OPUS,
        tokens,
        0,
        0,
        "/work/demo",
    )
}

fn sessions(env: &Env, app: &App, lines: &[String]) {
    env.write("s.jsonl", lines);
    ingest(app).unwrap();
}

/// A session of Codex that writes the % of its window with a reply.
fn codex(env: &Env, app: &App, minutes_ago: i64, pct: f64, minutes: i64, reset: DateTime<Utc>) {
    let line = |kind: &str, payload: Value| {
        json!({"timestamp": now_ts(minutes_ago), "type": kind, "payload": payload}).to_string()
    };
    let id = "11111111-1111-7111-8111-111111111111";
    let window =
        json!({"used_percent": pct, "window_minutes": minutes, "resets_at": reset.timestamp()});
    let limits = json!({"limit_id": "codex", "primary": window, "secondary": null});
    let model = json!({"turn_id": "t1", "cwd": "/work/demo", "model": "gpt-5.3-codex"});
    let lines = [
        line(
            "session_meta",
            json!({"id": id, "session_id": id, "cwd": "/work/demo"}),
        ),
        line("turn_context", model),
        line(
            "event_msg",
            json!({"type": "token_count", "info": null, "rate_limits": limits}),
        ),
    ];
    let dir = std::path::Path::new(&env.home).join(".codex/sessions/2026/12/27");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("rollout-2026-12-27T00-00-00-{id}.jsonl"));
    std::fs::write(file, lines.join("\n") + "\n").unwrap();
    ingest(app).unwrap();
}

#[test]
fn it_says_nothing_until_it_is_turned_on() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    sessions(&env, &app, &[refusal(5, "five_hour", at(90))]);
    assert_eq!(is_on(&app), json!(false));
    assert!(look(&app, 0).is_empty());
    assert!(look(&app, 91).is_empty());
}

#[test]
fn turning_it_on_shows_one_to_try_and_keeps_quiet_about_what_was_already_there() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let reset = at(90);
    sessions(&env, &app, &[refusal(5, "five_hour", reset)]);
    let shown = set(&app, "1", "es");
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(shown[0].starts_with("Avisos activados | "), "{shown:?}");
    assert_eq!(is_on(&app), json!(true));
    assert!(look(&app, 0).is_empty());
    // but it does say when that window is back
    one(&look(&app, 91), "Ya puedes seguir con Claude | ", reset);
    assert!(set(&app, "0", "es").is_empty());
    assert_eq!(is_on(&app), json!(false));
}

#[test]
fn it_stays_off_when_the_system_can_not_show_them() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let fail = |why: &str| {
        let e = notices::set(&app, "1", "en", &mut |_, _, _| Err(why.to_string()));
        assert_eq!(is_on(&app), json!(false));
        e.unwrap_err()
    };
    assert_eq!(fail("notify-send: not found"), "notify-send: not found");
    assert!(fail("DisabledForUser").starts_with("Windows has the notifications turned off"));
}

#[test]
fn little_plan_left_is_told_once_in_each_window() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "en");
    let (reset, next, week) = (at(90), at(299), at(3 * DAY));
    read_plan(
        &env,
        3,
        &[("five_hour", 89.0, reset), ("seven_day", 40.0, week)],
    );
    assert!(look(&app, 0).is_empty());
    read_plan(
        &env,
        2,
        &[("five_hour", 92.0, reset), ("seven_day", 41.0, week)],
    );
    let wanted = "Claude: 8% of the 5-hour window left | It resets ";
    one(&look(&app, 0), wanted, reset);
    read_plan(
        &env,
        1,
        &[("five_hour", 97.0, reset), ("seven_day", 42.0, week)],
    );
    assert!(look(&app, 0).is_empty());
    read_plan(
        &env,
        0,
        &[("five_hour", 91.0, next), ("seven_day", 42.0, week)],
    );
    let wanted = "Claude: 9% of the 5-hour window left | It resets ";
    one(&look(&app, 0), wanted, next);
    // it did not run out: that it is back is no news
    assert!(look(&app, 300).is_empty());
}

#[test]
fn two_windows_that_reset_at_the_same_time_are_two_notices() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "en");
    let reset = at(90);
    read_plan(
        &env,
        2,
        &[("five_hour", 92.0, reset), ("seven_day", 40.0, reset)],
    );
    assert_eq!(look(&app, 0).len(), 1);
    read_plan(
        &env,
        1,
        &[("five_hour", 93.0, reset), ("seven_day", 91.0, reset)],
    );
    let wanted = "Claude: 9% of the weekly window left | It resets ";
    one(&look(&app, 0), wanted, reset);
}

#[test]
fn it_says_when_it_runs_out_at_this_pace() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "en");
    sessions(&env, &app, &[reply(60, 1_000_000)]);
    // 92% in three hours and a half: the other 8% lasts less than the hour and a half to go
    read_plan(&env, 1, &[("five_hour", 92.0, at(90))]);
    let told = look(&app, 0);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains(". At this pace it runs out "), "{told:?}");
}

#[test]
fn what_was_spent_after_the_last_reading_counts_but_never_as_used_up() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "es");
    let reset = at(90);
    read_plan(&env, 30, &[("five_hour", 50.0, reset)]);
    sessions(&env, &app, &[reply(60, 1_000_000), reply(5, 5_000_000)]);
    let wanted = "Claude: queda un 1 % de la ventana de 5 h | Se reinicia ";
    one(&look(&app, 0), wanted, reset);
}

#[test]
fn a_window_used_up_is_told_once_and_without_saying_before_that_it_was_low() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "es");
    let reset = at(90);
    read_plan(&env, 6, &[("five_hour", 97.0, reset)]);
    let mut lines = vec![refusal(5, "five_hour", reset)];
    sessions(&env, &app, &lines);
    let wanted = "Claude se ha quedado sin plan | La ventana de 5 h está agotada. Se reinicia ";
    one(&look(&app, 0), wanted, reset);
    // every new try is refused too
    lines.push(refusal(1, "five_hour", reset));
    sessions(&env, &app, &lines);
    assert!(look(&app, 0).is_empty());
}

#[test]
fn it_says_when_there_is_plan_again() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "es");
    let reset = at(90);
    let mut lines = vec![reply(30, 1000), refusal(5, "five_hour", reset)];
    sessions(&env, &app, &lines);
    assert_eq!(look(&app, -4).len(), 1);
    lines.push(reply(2, 1000)); // it was on its way
    sessions(&env, &app, &lines);
    assert!(look(&app, 60).is_empty());
    let wanted = "Ya puedes seguir con Claude | La ventana de 5 h se reinició ";
    one(&look(&app, 91), wanted, reset);
    assert!(look(&app, 92).is_empty());
}

#[test]
fn a_computer_that_was_off_does_not_tell_old_news() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "en");
    sessions(&env, &app, &[refusal(5, "five_hour", at(90))]);
    assert_eq!(look(&app, 0).len(), 1);
    assert!(look(&app, 90 + 13 * 60).is_empty());
}

#[test]
fn nobody_needs_to_know_it_when_they_already_went_on() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "en");
    let reset = at(90);
    let mut lines = vec![refusal(20, "five_hour", reset)];
    sessions(&env, &app, &lines);
    assert_eq!(look(&app, -19).len(), 1);
    lines.push(reply(1, 1000)); // a larger plan, or paying for the extra usage
    sessions(&env, &app, &lines);
    read_plan(&env, 0, &[("five_hour", 97.0, reset)]);
    assert!(look(&app, 0).is_empty());
    assert!(look(&app, 91).is_empty());
}

#[test]
fn a_window_that_is_back_is_no_news_while_the_other_is_used_up() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "en");
    // around noon: a minute later it is still the same day
    let hour = to_local(at(0).fixed_offset()).hour();
    let noon = 2 * DAY + (12 - i64::from(hour)) * 60;
    let (reset, week) = (at(90), at(noon));
    let refused = [
        refusal(5, "five_hour", reset),
        refusal(4, "seven_day", week),
    ];
    sessions(&env, &app, &refused);
    // both at once: the one that takes longer is the one to wait for
    let wanted = "Claude has run out of plan | The weekly window is used up. It resets on ";
    one(&look(&app, 0), wanted, week);
    assert!(look(&app, 91).is_empty());
    let wanted = "You can use Claude again | The weekly window reset at ";
    one(&look(&app, noon + 1), wanted, week);
}

#[test]
fn little_plan_left_waits_while_another_window_is_used_up() {
    let _g = lock();
    let (reset, week) = (at(90), at(2 * DAY));
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "en");
    read_plan(&env, 1, &[("seven_day", 92.0, week)]);
    sessions(&env, &app, &[refusal(5, "five_hour", reset)]);
    let wanted = "Claude has run out of plan | The 5-hour window ";
    one(&look(&app, 0), wanted, reset);
    let told = look(&app, 91);
    assert_eq!(told.len(), 2, "{told:?}");
    let [low, back] = [
        "Claude: 8% of the weekly window left | ",
        "You can use Claude again | The 5-hour window ",
    ];
    assert!(told[0].starts_with(low), "{told:?}");
    assert!(told[1].starts_with(back), "{told:?}");
    drop(env);

    let env = Env::new();
    let app = App::new();
    set(&app, "1", "en");
    read_plan(&env, 1, &[("five_hour", 92.0, reset)]);
    sessions(&env, &app, &[refusal(5, "seven_day", week)]);
    let wanted = "Claude has run out of plan | The weekly window ";
    one(&look(&app, 0), wanted, week);
    assert!(look(&app, 91).is_empty());
}

#[test]
fn one_that_fails_is_tried_again_and_does_not_take_the_others_with_it() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "en");
    let limits = [
        ("five_hour", 92.0, at(90)),
        ("seven_day", 95.0, at(2 * DAY)),
    ];
    read_plan(&env, 1, &limits);
    let mut tries = Vec::new();
    let end = notices::watch(&app, at(0), &mut |_, title, _| {
        tries.push(title.to_string());
        match tries.len() {
            4 => Ok(()),
            n => Err(format!("no answer {n}")),
        }
    });
    let [hours, week] = ["8% of the 5-hour", "5% of the weekly"];
    let wanted = [hours, hours, week, week].map(|w| format!("Claude: {w} window left"));
    assert_eq!(tries, wanted);
    assert_eq!(end, Err("no answer 2".to_string()));
}

#[test]
fn the_plan_of_codex_too() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "es");
    let reset = at(10 * DAY);
    codex(&env, &app, 9, 93.0, 43_200, reset);
    let wanted = "Codex: queda un 7 % de la ventana de 30 días | Se reinicia el ";
    one(&look(&app, 0), wanted, reset);
    codex(&env, &app, 8, 100.0, 43_200, reset);
    let wanted = "Codex se ha quedado sin plan | La ventana de 30 días está agotada. ";
    one(&look(&app, 0), wanted, reset);
    // Claude goes on: it is another plan
    sessions(&env, &app, &[reply(-60, 1000)]);
    let wanted = "Ya puedes seguir con Codex | La ventana de 30 días se reinició ";
    one(&look(&app, 10 * DAY + 1), wanted, reset);
}

#[test]
fn a_reading_that_stopped_says_nothing() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "en");
    let reset = at(90);
    read_plan(&env, 100, &[("five_hour", 95.0, reset)]);
    let mut lines = vec![reply(5, 1000)];
    sessions(&env, &app, &lines);
    assert!(look(&app, 0).is_empty());
    // the messages that Claude refuses do not need it
    lines.push(refusal(3, "five_hour", reset));
    sessions(&env, &app, &lines);
    one(&look(&app, 0), "Claude has run out of plan | ", reset);
}

#[test]
fn a_reading_that_comes_back_does_not_repeat_it() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "en");
    let reset = at(90);
    read_plan(&env, 100, &[("five_hour", 92.0, reset)]);
    assert_eq!(look(&app, -99).len(), 1);
    sessions(&env, &app, &[reply(5, 1000)]);
    assert!(look(&app, -4).is_empty());
    read_plan(&env, 0, &[("five_hour", 93.0, reset)]);
    assert!(look(&app, 0).is_empty());
}

#[test]
fn the_summary_of_the_week_is_for_every_agent() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let closed = weekday_mon0(today_local()) * DAY;
    let turns = |sid: &str, days: i64, n: i64| -> Vec<String> {
        let ts = |i: i64| now_ts(closed + days * DAY + i);
        (0..n)
            .map(|i| {
                record(
                    sid,
                    &ts(i),
                    &format!("{sid}{i}"),
                    OPUS,
                    100_000,
                    0,
                    0,
                    "/work/demo",
                )
            })
            .collect()
    };
    let mut lines = turns("a", 20, 1);
    lines.extend(turns("b", 12, 2));
    lines.extend(turns("c", 5, 3));
    sessions(&env, &app, &lines);
    set(&app, "1", "en");
    assert!(look(&app, 0).is_empty());
    reports::write_digest(&app, None).unwrap();
    let told = look(&app, 0);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0].starts_with("Weekly summary: 50% more spend | From "),
        "{told:?}"
    );
    assert!(
        told[0].ends_with(", mostly because the agent takes more turns."),
        "{told:?}"
    );
    assert!(look(&app, 1).is_empty());
    // one that was already there when it is turned on is not news
    let con = db::connect(&app).unwrap();
    db::exec(&con, "DELETE FROM prefs", &[]).unwrap();
    set(&app, "1", "en");
    assert!(look(&app, 1).is_empty());
}

#[test]
fn another_language_in_the_page_does_not_show_the_one_to_try_again() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    assert_eq!(set(&app, "1", "en").len(), 1);
    assert!(set(&app, "1", "es").is_empty());
    let reset = at(90);
    sessions(&env, &app, &[refusal(5, "five_hour", reset)]);
    one(&look(&app, 0), "Claude se ha quedado sin plan | ", reset);
}

#[test]
fn the_demo_has_the_switch_and_shows_nothing() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    set(&app, "1", "en");
    sessions(&env, &app, &[refusal(5, "five_hour", at(90))]);
    std::env::set_var("TOKENOMETRO_DEMO", "1");
    let told = look(&app, 0);
    set(&app, "0", "en");
    let shown = set(&app, "1", "en");
    std::env::remove_var("TOKENOMETRO_DEMO");
    assert!(told.is_empty() && shown.is_empty(), "{told:?} {shown:?}");
    assert_eq!(is_on(&app), json!(true));
}

#[test]
fn the_switch_needs_the_key_of_the_page() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    set(&app, "1", "en");
    let srv = ServerGuard::start();
    let (_, _, body) = http(srv.port, "GET", "/", &[], b"");
    let page = String::from_utf8_lossy(&body).into_owned();
    let tok = page.split("const PTOK='").nth(1).unwrap()[..32].to_string();
    let post = |headers: &[(&str, &str)], body: &str| {
        http(srv.port, "POST", "/api/notices", headers, body.as_bytes()).0
    };
    assert_eq!(post(&[], r#"{"id": "0"}"#), 403);
    let key = [("X-Tokenometro-Page", tok.as_str())];
    assert_eq!(post(&key, r#"{"id": "maybe"}"#), 400);
    assert_eq!(is_on(&app), json!(true));
    assert_eq!(post(&key, r#"{"id": "0", "lang": "es"}"#), 200);
    assert_eq!(is_on(&app), json!(false));
}
