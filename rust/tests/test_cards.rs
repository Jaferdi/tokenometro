mod support;

use chrono::Duration;
use serde_json::{json, Value};
use support::*;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::{data, CTX_LIMIT};
use tokenometro::db;
use tokenometro::ingest::ingest;
use tokenometro::obj;
use tokenometro::prices::{cost_expr, load_prices};
use tokenometro::pyfmt::*;
use tokenometro::recs;

fn rec_by_id<'a>(res: &'a Obj, id: &str) -> Option<&'a Obj> {
    res.get("recs")?
        .as_array()?
        .iter()
        .filter_map(|v| v.as_object())
        .find(|r| str_of(r, "id") == id)
}

fn data_all(app: &App, days: i64) -> Obj {
    data(app, &Ctx::new(), days, ALL, &app.cut_default()).unwrap()
}

fn rec_for(app: &App, rid: &str) -> Option<Obj> {
    let r = data_all(app, 30);
    rec_by_id(&r, rid).cloned()
}

fn ctx_today_plus(days: i64) -> String {
    (tokenometro::timeutil::today_local() + Duration::days(days))
        .format("%Y-%m-%d")
        .to_string()
}

// ---------------------------------------------------------------- PausesCardTest

const GAP_HOOK: &str = r#"{"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": "python3 tokenometro-x.py"}]}]}}"#;

fn gaps_card(env: &Env, app: &App, hook: bool, since: Option<i64>) -> Vec<Obj> {
    env.write_settings(if hook { GAP_HOOK } else { "{}" });
    ingest(app).unwrap();
    if let Some(days) = since {
        let con = db::connect(app).unwrap();
        db::exec(
            &con,
            "INSERT OR REPLACE INTO seen(key, ts) VALUES ('gap_hook', ?)",
            &[db::s(&now_ts(days * 1440))],
        )
        .unwrap();
    }
    let r = data_all(app, 90);
    r["recs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x.as_object())
        .filter(|x| str_of(x, "id") == "gaps")
        .cloned()
        .collect()
}

#[test]
fn test_without_the_hook_it_is_pending_and_offers_the_prompt() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write("a.jsonl", &paused("s1", 3));
    let cards = gaps_card(&env, &app, false, None);
    let c = &cards[0];
    assert_eq!(
        (str_of(c, "status"), i_of(c, "metric")),
        ("todo".to_string(), 1)
    );
    assert!(!str_of(c, "prompt").is_empty() && !c["tools"].as_array().unwrap().is_empty());
}

#[test]
fn test_a_new_hook_is_under_review_for_a_week_and_earlier_pauses_today_do_not_count() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut lines = paused("s1", 3);
    lines.extend(paused("s2", 0));
    env.write("a.jsonl", &lines);
    let cards = gaps_card(&env, &app, true, None);
    let c = &cards[0];
    assert_eq!(str_of(c, "status"), "warn");
    assert_eq!(i_of(c, "metric"), 0);
    assert_eq!(str_of(c, "prompt"), "");
    assert!(c["tools"].as_array().unwrap().is_empty());
    assert!(str_of(c, "evidence").contains(&ctx_today_plus(7)));
}

#[test]
fn test_after_a_week_with_cheaper_pauses_it_is_done() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut lines = paused("s1", 20);
    lines.extend(paused("s2", 15));
    lines.extend(paused("s3", 12));
    env.write("a.jsonl", &lines);
    let cards = gaps_card(&env, &app, true, Some(10));
    assert_eq!(
        (str_of(&cards[0], "status"), i_of(&cards[0], "metric")),
        ("ok".to_string(), 0)
    );
}

#[test]
fn test_after_a_week_with_the_same_pauses_it_stays_under_review() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut lines = paused("s1", 20);
    lines.extend(paused("s2", 15));
    lines.extend(paused("s3", 5));
    lines.extend(paused("s4", 3));
    env.write("a.jsonl", &lines);
    let cards = gaps_card(&env, &app, true, Some(10));
    assert_eq!(
        (str_of(&cards[0], "status"), i_of(&cards[0], "metric")),
        ("warn".to_string(), 2)
    );
}

#[test]
fn test_removing_the_hook_goes_back_to_pending() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write("a.jsonl", &paused("s1", 3));
    gaps_card(&env, &app, true, Some(10));
    let cards = gaps_card(&env, &app, false, None);
    assert_eq!(cards[0]["status"], "todo");
    let con = db::connect(&app).unwrap();
    assert!(db::q(&con, "SELECT ts FROM seen WHERE key='gap_hook'", &[])
        .unwrap()
        .is_empty());
}

#[test]
fn test_the_hook_is_judged_by_pauses_share_of_the_spend_not_dollars_per_week() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut lines = paused("b1", 20);
    lines.extend(paused("b2", 16));
    lines.extend(paused("b3", 13));
    for i in 0..10 {
        lines.push(record(
            "pad",
            &now_ts(15 * 1440 + i),
            &format!("pad{}", i),
            "claude-opus-5-5",
            5_000_000,
            0,
            0,
            "/work/demo",
        ));
    }
    lines.extend(paused("a1", 5));
    env.write("a.jsonl", &lines);
    let cards = gaps_card(&env, &app, true, Some(10));
    let c = &cards[0];
    assert_eq!(
        (str_of(c, "status"), i_of(c, "metric")),
        ("warn".to_string(), 1)
    );
    let ev = str_of(c, "evidence");
    assert!(ev.contains("50%"), "{}", ev);
    assert!(ev.contains("12%"), "{}", ev);
}

// ---------------------------------------------------------------- ReadsCardTest

const READ_HOOK: &str = r#"{"hooks": {"PreToolUse": [{"matcher": "Read", "hooks": [{"type": "command", "command": "python3 tokenometro-x.py"}]}]}}"#;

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

fn reads_card(env: &Env, app: &App, hook: bool, since: Option<i64>) -> Obj {
    env.write_settings(if hook { READ_HOOK } else { "{}" });
    ingest(app).unwrap();
    if let Some(days) = since {
        let con = db::connect(app).unwrap();
        db::exec(
            &con,
            "INSERT OR REPLACE INTO seen(key, ts) VALUES ('read_guard', ?)",
            &[db::s(&now_ts(days * 1440))],
        )
        .unwrap();
    }
    let r = data_all(app, 30);
    rec_by_id(&r, "reads").expect("reads card").clone()
}

#[test]
fn test_without_the_hook_it_asks_for_it() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write("a.jsonl", &big_read("s1", 3));
    let c = reads_card(&env, &app, false, None);
    assert_eq!(
        (str_of(&c, "status"), i_of(&c, "metric")),
        ("todo".to_string(), 1)
    );
    assert!(!str_of(&c, "prompt").is_empty());
}

#[test]
fn test_with_the_hook_and_no_big_reads_since_it_is_done() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write("a.jsonl", &big_read("s1", 20));
    let c = reads_card(&env, &app, true, Some(10));
    assert_eq!(
        (
            str_of(&c, "status"),
            i_of(&c, "metric"),
            str_of(&c, "prompt")
        ),
        ("ok".to_string(), 0, String::new())
    );
    assert!(!str_of(&c, "action").contains("PreToolUse"));
    assert!(str_of(&c, "evidence").contains(&ctx_today_plus(-10)));
}

#[test]
fn test_with_the_hook_big_reads_since_keep_it_under_review() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut lines = big_read("s1", 20);
    lines.extend(big_read("s2", 3));
    env.write("a.jsonl", &lines);
    let c = reads_card(&env, &app, true, Some(10));
    assert_eq!(
        (
            str_of(&c, "status"),
            i_of(&c, "metric"),
            str_of(&c, "prompt")
        ),
        ("warn".to_string(), 1, String::new())
    );
    assert!(!str_of(&c, "action").contains("PreToolUse"));
}

#[test]
fn test_with_the_hook_and_nothing_big_in_the_period_the_card_stays_and_says_it_works() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write("a.jsonl", &big_read("s1", 40));
    let c = reads_card(&env, &app, true, Some(10));
    assert_eq!(
        (str_of(&c, "status"), i_of(&c, "metric")),
        ("ok".to_string(), 0)
    );
    assert!(!str_of(&c, "evidence").contains("every reply"));
}

// ---------------------------------------------------------------- OpusAgentsCardTest

fn plugin(env: &Env, agents: &[&str], copies: &[&str]) {
    let cl = std::path::Path::new(&env.home).join(".claude");
    std::fs::create_dir_all(cl.join("agents")).unwrap();
    std::fs::write(
        env.settings(),
        json!({"env": {"CLAUDE_CODE_SUBAGENT_MODEL": "sonnet"}, "enabledPlugins": {"tools@market": true}}).to_string(),
    )
    .unwrap();
    let pdir = cl
        .join("plugins")
        .join("cache")
        .join("market")
        .join("tools")
        .join("1.0.0")
        .join("agents");
    std::fs::create_dir_all(&pdir).unwrap();
    for name in agents {
        std::fs::write(
            pdir.join(format!("{}.md", name)),
            format!(
                "---\nname: {}\ndescription: x\nmodel: opus\n---\nbody\n",
                name
            ),
        )
        .unwrap();
    }
    for name in copies {
        std::fs::write(
            cl.join("agents").join(format!("{}-sonnet.md", name)),
            format!("---\nname: {}-sonnet\nmodel: sonnet\n---\nbody\n", name),
        )
        .unwrap();
    }
}

fn spend(env: &Env, agent_type: &str, agent: &str) {
    let metadir = std::path::Path::new(&env.proj())
        .join("s1")
        .join("subagents");
    std::fs::create_dir_all(&metadir).unwrap();
    std::fs::write(
        metadir.join(format!("agent-{}.meta.json", agent)),
        json!({"agentType": agent_type, "description": "x"}).to_string(),
    )
    .unwrap();
    std::fs::write(
        metadir.join(format!("agent-{}.jsonl", agent)),
        format!("{}\n", subagent("s1", "m1", agent, 60, 1_000_000)),
    )
    .unwrap();
}

fn opus_card(env: &Env, app: &App) -> Option<Obj> {
    ingest(app).unwrap();
    let _ = env;
    let r = data_all(app, 30);
    rec_by_id(&r, "opus-agents").cloned()
}

#[test]
fn test_an_agent_already_copied_as_sonnet_is_not_asked_for_again() {
    let _g = lock();
    let env = Env::new();
    plugin(&env, &["reviewer"], &["reviewer"]);
    let app = App::new();
    assert!(opus_card(&env, &app).is_none());
    spend(&env, "general-purpose", "ag1");
    let c = opus_card(&env, &app).expect("opus-agents card");
    assert_eq!(c["status"], "todo");
    let text = format!("{}{}", str_of(&c, "evidence"), str_of(&c, "prompt"));
    assert!(!text.contains("reviewer"));
    assert!(!str_of(&c, "evidence").contains("These agents set model: opus"));
    assert!(!str_of(&c, "prompt").is_empty());
}

#[test]
fn test_an_agent_without_its_copy_is_listed_in_evidence_and_prompt() {
    let _g = lock();
    let env = Env::new();
    plugin(&env, &["reviewer", "simplifier"], &["simplifier"]);
    let app = App::new();
    let c = opus_card(&env, &app).expect("opus-agents card");
    assert_eq!(c["status"], "info");
    let ev = str_of(&c, "evidence");
    assert!(ev.contains("tools:reviewer"), "{}", ev);
    assert!(!ev.contains("simplifier"), "{}", ev);
    assert!(str_of(&c, "prompt").contains("tools:reviewer"));
    assert!(ev.contains("These agents set model: opus"), "{}", ev);
}

// ---------------------------------------------------------------- FunnelTest

fn hist(app: &App, rid: &str, days: i64, impact: f64, status: &str) {
    let con = db::connect(app).unwrap();
    for d in 0..days {
        let day = (tokenometro::timeutil::today_local() - Duration::days(d))
            .format("%Y-%m-%d")
            .to_string();
        db::exec(
            &con,
            "INSERT OR REPLACE INTO recs_hist(day, id, status, impact, metric) VALUES(?,?,?,?,?)",
            &[
                db::s(&day),
                db::s(rid),
                db::s(status),
                db::f(impact),
                db::f(1.0),
            ],
        )
        .unwrap();
    }
}

fn funnel_rec(rid: &str, impact: Option<f64>, status: &str) -> Obj {
    let mut m = Obj::new();
    m.insert("id".into(), val_s(rid));
    m.insert("status".into(), val_s(status));
    m.insert("impact".into(), impact.map(val_f).unwrap_or(Value::Null));
    m
}

fn run_funnel(
    app: &App,
    recs: &mut [Obj],
    span: f64,
    week_cost: f64,
) -> std::collections::HashMap<String, (String, Vec<Value>)> {
    let con = db::connect(app).unwrap();
    recs::funnel(&con, &Ctx::new(), app, recs, span, week_cost).unwrap();
    recs.iter()
        .map(|x| {
            (
                str_of(x, "id"),
                (
                    str_of(x, "stage"),
                    x.get("missing")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default(),
                ),
            )
        })
        .collect()
}

#[test]
fn test_new_findings_wait_until_they_repeat_on_three_days() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    hist(&app, "a", 2, 10.0, "todo");
    hist(&app, "b", 3, 10.0, "todo");
    let mut recs = vec![
        funnel_rec("a", Some(5.0), "todo"),
        funnel_rec("b", Some(5.0), "todo"),
        funnel_rec("c", Some(5.0), "todo"),
    ];
    let got = run_funnel(&app, &mut recs, 7.0, 100.0);
    assert_eq!(got["a"].0, "study");
    assert!(got["a"].1[0].as_str().unwrap().contains("2"));
    assert_eq!(got["b"], ("shown".to_string(), vec![]));
    assert_eq!(got["c"].0, "study");
}

#[test]
fn test_the_bar_is_relative_to_each_users_spend() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    hist(&app, "x", 7, 10.0, "todo");
    let run = |impact: f64, week_cost: f64| {
        let mut recs = vec![funnel_rec("x", Some(impact), "todo")];
        run_funnel(&app, &mut recs, 7.0, week_cost)["x"].0.clone()
    };
    assert_eq!(run(0.5, 20.0), "shown");
    assert_eq!(run(0.5, 1000.0), "study");
    assert_eq!(run(0.05, 2.0), "study");
    assert_eq!(run(3.0, 1000.0), "shown");
}

#[test]
fn test_cards_without_an_amount_only_need_to_repeat() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    hist(&app, "q", 4, 10.0, "todo");
    let mut recs = vec![funnel_rec("q", None, "todo")];
    assert_eq!(
        run_funnel(&app, &mut recs, 7.0, 100.0)["q"],
        ("shown".to_string(), vec![])
    );
}

#[test]
fn test_a_detector_can_ask_for_enough_sessions() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    hist(&app, "s", 7, 10.0, "todo");
    let mut recs = vec![
        {
            let mut r = funnel_rec("s", Some(5.0), "todo");
            r.insert("sample".into(), json!({"sessions": 2, "days": 1}));
            r
        },
        {
            let mut r = funnel_rec("s2", Some(5.0), "todo");
            r.insert("sample".into(), json!({"sessions": 5, "days": 3}));
            r
        },
    ];
    let got = run_funnel(&app, &mut recs, 7.0, 100.0);
    assert_eq!(got["s"].0, "study");
    hist(&app, "s2", 7, 10.0, "todo");
    let mut recs = vec![{
        let mut r = funnel_rec("s2", Some(5.0), "todo");
        r.insert("sample".into(), json!({"sessions": 5, "days": 3}));
        r
    }];
    assert_eq!(run_funnel(&app, &mut recs, 7.0, 100.0)["s2"].0, "shown");
}

#[test]
fn test_applied_cards_are_always_shown() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let mut recs = vec![
        funnel_rec("w", Some(5.0), "warn"),
        funnel_rec("o", Some(5.0), "ok"),
    ];
    let got = run_funnel(&app, &mut recs, 7.0, 100.0);
    assert_eq!(
        (got["w"].0.clone(), got["o"].0.clone()),
        ("shown".to_string(), "shown".to_string())
    );
}

#[test]
fn test_dismissed_until_its_cost_doubles() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    hist(&app, "d", 7, 10.0, "todo");
    recs::dismiss_rec(&app, "d").unwrap();
    let mut recs = vec![funnel_rec("d", Some(5.0), "todo")];
    assert_eq!(run_funnel(&app, &mut recs, 7.0, 100.0)["d"].0, "dismissed");
    hist(&app, "d", 1, 19.0, "todo");
    let mut recs = vec![funnel_rec("d", Some(5.0), "todo")];
    assert_eq!(run_funnel(&app, &mut recs, 7.0, 100.0)["d"].0, "dismissed");
    hist(&app, "d", 1, 25.0, "todo");
    let mut recs = vec![funnel_rec("d", Some(5.0), "todo")];
    assert_eq!(run_funnel(&app, &mut recs, 7.0, 100.0)["d"].0, "shown");
    recs::dismiss_rec(&app, "d").unwrap();
    recs::restore_rec(&app, "d").unwrap();
    let mut recs = vec![funnel_rec("d", Some(5.0), "todo")];
    assert_eq!(run_funnel(&app, &mut recs, 7.0, 100.0)["d"].0, "shown");
}

#[test]
fn test_only_plain_ids_can_be_dismissed() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    for bad in ["", "../x", "A B", &"x".repeat(41)] {
        assert!(recs::dismiss_rec(&app, bad).is_err(), "{}", bad);
    }
}

#[test]
fn test_the_dashboard_data_carries_the_stage() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write("a.jsonl", &paused("s1", 3));
    let r = data_all(&app, 30);
    let recs = r["recs"].as_array().unwrap();
    assert!(!recs.is_empty());
    for x in recs {
        let x = x.as_object().unwrap();
        let st = str_of(x, "stage");
        assert!(
            ["shown", "study", "dismissed"].contains(&st.as_str()),
            "{}",
            st
        );
        assert!(x["missing"].is_array());
    }
}

// ---------------------------------------------------------------- PaceTest

fn pace_days(env: &Env, app: &App, spec: &[(i64, i64)]) -> Obj {
    let mut lines = Vec::new();
    for (d, n) in spec {
        for i in 0..*n {
            lines.push(rec(
                &format!("s{}", d),
                &now_ts(d * 1440),
                &format!("m{}_{}", d, i),
            ));
        }
    }
    env.write("a.jsonl", &lines);
    data_all(app, 30)["pace"].as_object().unwrap().clone()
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

#[test]
fn test_month_end_follows_the_last_seven_days() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    // eight equal requests, seven of them in the last week
    let p = pace_days(&env, &app, &[(1, 2), (3, 5), (10, 1)]);
    let week = model_cost(&app, "claude-opus-5-5") * 7.0 / 8.0;
    assert!((f_of(&p, "rate") - week / 7.0).abs() < 1e-9);
    assert!(f_of(&p, "proj") >= f_of(&p, "month"));
    assert!(p["odd"].is_null());
}

#[test]
fn test_days_before_the_first_record_are_not_free() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let p = pace_days(&env, &app, &[(1, 2), (3, 5)]);
    assert!((f_of(&p, "rate") - model_cost(&app, "claude-opus-5-5") / 3.0).abs() < 1e-9);
    assert!(p["last_month"].is_null());
}

#[test]
fn test_unusual_day_is_flagged_with_its_session() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut spec: Vec<(i64, i64)> = (8..28).map(|d| (d, 1)).collect();
    spec.push((2, 6));
    let p = pace_days(&env, &app, &spec);
    let odd = p["odd"].as_object().expect("odd day");
    assert!((f_of(odd, "ratio") - 6.0).abs() < 1e-3, "{}", odd["ratio"]);
    assert_eq!(str_of(odd, "session"), "s2");
}

#[test]
fn test_a_normal_week_is_not_flagged() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let spec: Vec<(i64, i64)> = (0..28).map(|d| (d, 1)).collect();
    assert!(pace_days(&env, &app, &spec)["odd"].is_null());
}

// ---------------------------------------------------------------- NewDetectorsTest

fn detect(env: &Env, app: &App, lines: &[String], rid: &str) -> Option<Obj> {
    env.write("a.jsonl", lines);
    ingest(app).unwrap();
    rec_for(app, rid)
}

fn tools_list(names: &[&str]) -> Vec<(&'static str, Value)> {
    let mut v = Vec::new();
    for n in names {
        let leaked: &'static str = match *n {
            "Bash" => "Bash",
            "Read" => "Read",
            _ => "Bash",
        };
        v.push((leaked, json!({})));
    }
    v
}

#[test]
fn test_cache_rebuilt_without_a_pause_is_found_with_its_cause() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let lines = vec![
        req(
            "s1",
            "a1",
            30,
            200_000,
            2_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s1",
            "a2",
            29,
            205_000,
            5_000,
            "claude-sonnet-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s2",
            "b1",
            30,
            800_000,
            2_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s2",
            "b2",
            29,
            700_000,
            690_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s3",
            "c1",
            30,
            100_000,
            2_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s3",
            "c2",
            29,
            101_000,
            100_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s4",
            "d1",
            30,
            800_000,
            2_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s4",
            "d2",
            29,
            50_000,
            45_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s5",
            "e1",
            300,
            100_000,
            2_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s5",
            "e2",
            200,
            101_000,
            100_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s6",
            "f1",
            30,
            100_000,
            2_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s6",
            "f2",
            29,
            103_000,
            3_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
    ];
    let r = detect(&env, &app, &lines, "cache-miss").expect("cache-miss");
    assert_eq!(i_of(&r, "metric"), 2);
    assert_eq!(r["sample"], json!({"sessions": 2, "days": 1}));
    assert!(f_of(&r, "impact") > 0.0);
}

#[test]
fn test_switching_model_is_named_as_the_cause() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let lines = vec![
        req(
            "s1",
            "a1",
            30,
            200_000,
            2_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s1",
            "a2",
            29,
            205_000,
            200_000,
            "claude-sonnet-5-5",
            &[],
            false,
            None,
        ),
    ];
    let r = detect(&env, &app, &lines, "cache-miss").expect("cache-miss");
    assert_eq!(i_of(&r, "metric"), 1);
    assert!(str_of(&r, "evidence").contains("model"));
}

#[test]
fn test_the_reason_logged_by_claude_code_wins_over_the_guess() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let lines = vec![
        req(
            "s1",
            "a1",
            30,
            100_000,
            2_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s1",
            "a2",
            29,
            101_000,
            100_000,
            "claude-opus-5-5",
            &[],
            false,
            Some("tools_changed"),
        ),
    ];
    let r = detect(&env, &app, &lines, "cache-miss").expect("cache-miss");
    assert_eq!(i_of(&r, "metric"), 1);
    assert!(str_of(&r, "evidence").contains("MCP"));
    assert!(str_of(&r, "confidence").contains("Claude Code"));
    let con = db::connect(&app).unwrap();
    assert_eq!(
        db::q(&con, "SELECT miss FROM msgs WHERE id='a2'", &[]).unwrap()[0]["miss"],
        "tools_changed"
    );
}

#[test]
fn test_previous_message_not_found_is_deduced_like_unavailable() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let lines = vec![
        req(
            "s1",
            "a1",
            30,
            100_000,
            2_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s1",
            "a2",
            29,
            101_000,
            100_000,
            "claude-opus-5-5",
            &[],
            false,
            Some("previous_message_not_found"),
        ),
    ];
    let r = detect(&env, &app, &lines, "cache-miss").expect("cache-miss");
    assert_eq!(i_of(&r, "metric"), 1);
}

#[test]
fn test_unavailable_reason_falls_back_to_the_guess() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let lines = vec![
        req(
            "s1",
            "a1",
            30,
            200_000,
            2_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
        req(
            "s1",
            "a2",
            29,
            205_000,
            200_000,
            "claude-sonnet-5-5",
            &[],
            false,
            Some("unavailable"),
        ),
    ];
    let r = detect(&env, &app, &lines, "cache-miss").expect("cache-miss");
    assert!(str_of(&r, "evidence").contains("model"));
    assert!(str_of(&r, "confidence").contains("medium"));
}

type ReadStep = Option<(&'static str, &'static str, usize, Option<i64>)>;

fn reads_plan(sid: &str, plan: &[ReadStep]) -> Vec<String> {
    let mut rows = Vec::new();
    let mut ctx = 50_000i64;
    for (i, step) in plan.iter().enumerate() {
        let minutes = 60 - i as i64;
        match step {
            Some((tool, path, chars, ctx_over)) => {
                ctx = ctx_over.unwrap_or(ctx + 1_000);
                let mid = format!("{}_{}", sid, i);
                rows.push(req(
                    sid,
                    &mid,
                    minutes,
                    ctx,
                    1_000,
                    "claude-opus-5-5",
                    &[(tool, json!({"file_path": path}))],
                    false,
                    None,
                ));
                rows.push(result(&format!("{}_0", mid), *chars, false));
            }
            None => {
                ctx += 1_000;
                rows.push(req(
                    sid,
                    &format!("{}_{}", sid, i),
                    minutes,
                    ctx,
                    1_000,
                    "claude-opus-5-5",
                    &[],
                    false,
                    None,
                ));
            }
        }
    }
    for i in 0..10 {
        rows.push(req(
            sid,
            &format!("{}_q{}", sid, i),
            40 - i as i64,
            ctx + 1_000 * i as i64,
            1_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ));
    }
    rows
}

#[test]
fn test_reading_the_same_file_again_is_priced() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let plan = vec![Some(("Read", "/w/a.py", 40_000, None)); 4];
    let r = detect(&env, &app, &reads_plan("s1", &plan), "reread").expect("reread");
    assert_eq!(i_of(&r, "metric"), 3);
    assert!(f_of(&r, "impact") > 0.0);
    assert_eq!(r["sample"], json!({"sessions": 1, "days": 1}));
    assert!(str_of(&r, "evidence").contains("a.py ×4"));
}

#[test]
fn test_rereads_after_an_edit_a_compaction_of_images_or_small_are_fine() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut plan: Vec<ReadStep> = vec![
        Some(("Read", "/w/a.py", 40_000, None)),
        Some(("Edit", "/w/a.py", 100, None)),
        Some(("Read", "/w/a.py", 40_000, None)),
        Some(("Read", "/w/b.py", 40_000, Some(800_000))),
        Some(("Read", "/w/b.py", 40_000, Some(50_000))),
    ];
    for _ in 0..5 {
        plan.push(Some(("Read", "/w/shot.png", 6_000, None)));
    }
    for _ in 0..5 {
        plan.push(Some(("Read", "/w/c.py", 1_000, None)));
    }
    assert!(detect(&env, &app, &reads_plan("s1", &plan), "reread").is_none());
}

#[test]
fn test_different_files_are_not_rereads() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let names: Vec<String> = (0..6).map(|i| format!("/w/{}.py", i)).collect();
    let mut rows = Vec::new();
    let mut ctx = 50_000i64;
    for (i, p) in names.iter().enumerate() {
        ctx += 1_000;
        let mid = format!("s1_{}", i);
        rows.push(req(
            "s1",
            &mid,
            60 - i as i64,
            ctx,
            1_000,
            "claude-opus-5-5",
            &[("Read", json!({"file_path": p}))],
            false,
            None,
        ));
        rows.push(result(&format!("{}_0", mid), 40_000, false));
    }
    for i in 0..10 {
        rows.push(req(
            "s1",
            &format!("s1_q{}", i),
            40 - i as i64,
            ctx + 1_000 * i as i64,
            1_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ));
    }
    assert!(detect(&env, &app, &rows, "reread").is_none());
}

#[test]
fn test_huge_tool_outputs_are_priced_by_the_turns_that_carry_them() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut lines = vec![
        req(
            "s1",
            "a1",
            30,
            50_000,
            1_000,
            "claude-opus-5-5",
            &tools_list(&["Bash", "Read"]),
            false,
            None,
        ),
        result("a1_0", 80_000, false),
        result("a1_1", 80_000, false),
    ];
    for i in 2..12 {
        lines.push(req(
            "s1",
            &format!("a{}", i),
            30 - i,
            70_000 + i,
            1_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ));
    }
    let r = detect(&env, &app, &lines, "tool-output").expect("tool-output");
    assert_eq!(i_of(&r, "metric"), 1);
    assert!(str_of(&r, "evidence").contains("Bash"));
    assert!(f_of(&r, "impact") > 0.0);
    assert!(!r["tools"].as_array().unwrap().is_empty());
}

#[test]
fn test_nothing_to_say_when_outputs_are_small() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let lines = vec![
        req(
            "s1",
            "a1",
            30,
            50_000,
            1_000,
            "claude-opus-5-5",
            &tools_list(&["Bash"]),
            false,
            None,
        ),
        result("a1_0", 3_000, false),
        req(
            "s1",
            "a2",
            29,
            51_000,
            1_000,
            "claude-opus-5-5",
            &[],
            false,
            None,
        ),
    ];
    env.write("a.jsonl", &lines);
    ingest(&app).unwrap();
    let r = data_all(&app, 30);
    assert!(rec_by_id(&r, "tool-output").is_none());
    assert!(rec_by_id(&r, "cache-miss").is_none());
}

#[test]
fn test_five_minute_cache_rebuilt_after_short_pauses_suggests_one_hour() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut rows = Vec::new();
    for s in 0..3 {
        for i in 0..5 {
            rows.push(req(
                &format!("s{}", s),
                &format!("s{}_{}", s, i),
                200 - 20 * i,
                300_000 + i,
                if i > 0 { 300_000 } else { 2_000 },
                "claude-opus-5-5",
                &[],
                false,
                None,
            ));
        }
    }
    let r = detect(&env, &app, &rows, "ttl-1h").expect("ttl-1h");
    assert_eq!(
        (
            str_of(&r, "status"),
            i_of(r["sample"].as_object().unwrap(), "sessions")
        ),
        ("todo".to_string(), 3)
    );
    assert!(f_of(&r, "impact") > 0.0);
    assert_eq!(
        tokenometro::settings::apply_items("ttl-1h").unwrap(),
        vec![("promptCacheTtl", val_s("1h"))]
    );
}

#[test]
fn test_one_hour_cache_without_pauses_suggests_five_minutes() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let rows: Vec<String> = (0..20)
        .map(|i| {
            req(
                "s1",
                &format!("a{}", i),
                100 - i,
                100_000 + 1_000 * i,
                20_000,
                "claude-opus-5-5",
                &[],
                true,
                None,
            )
        })
        .collect();
    env.write("a.jsonl", &rows);
    ingest(&app).unwrap();
    let r = rec_for(&app, "ttl-5m").expect("ttl-5m");
    assert_eq!(r["status"], "todo");
    assert!(str_of(&r, "evidence").contains("1-hour"));
    assert!(rec_for(&app, "ttl-1h").is_none());
}

/// The 5-minute cache applied that many minutes ago: (minutes ago, 1-hour cache) of each reply.
fn ttl_apply(applied_ago: i64, replies: &[(i64, bool)]) -> (Env, App) {
    let env = Env::new();
    let app = App::new();
    let rows: Vec<String> = replies
        .iter()
        .enumerate()
        .map(|(i, (ago, h1))| {
            let ctx = 100_000 + 1_000 * i as i64;
            let id = format!("a{i}");
            req(
                "s1",
                &id,
                *ago,
                ctx,
                20_000,
                "claude-opus-5-5",
                &[],
                *h1,
                None,
            )
        })
        .collect();
    env.write("a.jsonl", &rows);
    std::fs::create_dir_all(env.tmp.path().join("home").join(".claude")).unwrap();
    ingest(&app).unwrap();
    tokenometro::settings::apply_rec(&app, "ttl-5m").unwrap();
    let at = tokenometro::timeutil::now_local() - Duration::minutes(applied_ago);
    db::exec(
        &db::connect(&app).unwrap(),
        "UPDATE applied SET at=?, day=?",
        &[
            db::s(&at.format("%Y-%m-%dT%H:%M:%S").to_string()),
            db::s(&at.format("%Y-%m-%d").to_string()),
        ],
    )
    .unwrap();
    (env, app)
}

fn ttl_applied(applied_ago: i64, replies: &[(i64, bool)]) -> Obj {
    let (_env, app) = ttl_apply(applied_ago, replies);
    data_all(&app, 30)
}

fn minutes(range: std::ops::Range<i64>, h1: bool) -> Vec<(i64, bool)> {
    range.rev().map(|ago| (ago, h1)).collect()
}

#[test]
fn test_what_a_session_wrote_before_applying_the_cache_setting_does_not_count_against_it() {
    let _g = lock();
    let replies = [minutes(31..60, true), minutes(20..30, false)].concat();
    let res = ttl_applied(30, &replies);
    let r = rec_by_id(&res, "ttl-5m").unwrap();
    assert_eq!(str_of(r, "status"), "ok", "{}", str_of(r, "evidence"));
    assert_eq!(f_of(r, "impact"), 0.0);
    assert!(str_of(r, "evidence").contains("no longer lose money"));
}

#[test]
fn test_a_reply_asked_for_before_applying_the_cache_setting_does_not_count_against_it() {
    let _g = lock();
    let res = ttl_applied(30, &[(32, true), (31, true), (29, true)]);
    let r = rec_by_id(&res, "ttl-5m").unwrap();
    assert_eq!(f_of(r, "impact"), 0.0);
    // with nothing to check it with, it does not say it works either
    assert_eq!(str_of(r, "status"), "warn");
    assert!(str_of(r, "evidence").contains("Not enough replies since then"));
}

#[test]
fn test_a_cache_setting_with_no_effect_is_reported_with_what_it_cost_since() {
    let _g = lock();
    let res = ttl_applied(30, &[minutes(31..60, true), minutes(20..30, true)].concat());
    let r = rec_by_id(&res, "ttl-5m").unwrap();
    assert_eq!(str_of(r, "status"), "warn");
    assert!(str_of(r, "evidence").contains("not taking effect"));
    // 9 replies: the first of the 10 since the change may have been asked for before it
    let all = 9.0 * 20_000.0 * (8.0 - 5.0) / 1e6;
    assert!(
        (f_of(r, "impact") - all).abs() < 1e-6,
        "{}",
        f_of(r, "impact")
    );
}

#[test]
fn test_a_pause_in_the_first_week_does_not_swap_the_applied_cache_card_for_the_opposite_one() {
    let _g = lock();
    let since = [(29, false), (28, false), (10, false)];
    let res = ttl_applied(30, &[vec![(32, true), (31, true)], since.to_vec()].concat());
    assert!(rec_by_id(&res, "ttl-1h").is_none());
    let r = rec_by_id(&res, "ttl-5m").unwrap();
    assert_eq!(str_of(r, "status"), "warn");
    assert!(f_of(r, "impact") > 0.0);
    let ev = str_of(r, "evidence");
    assert!(ev.contains("use the 5-minute cache"), "{}", ev);
    assert!(ev.contains("too soon"), "{}", ev);
    // with a week behind it, the opposite advice can come up
    let res = ttl_applied(8 * 1440, &[vec![(9 * 1440, true)], since.to_vec()].concat());
    assert!(rec_by_id(&res, "ttl-5m").is_none());
    assert_eq!(rec_by_id(&res, "ttl-1h").unwrap()["status"], "todo");
}

#[test]
fn test_pauses_from_before_applying_the_cache_setting_say_nothing_about_it() {
    let _g = lock();
    let old = [300, 280, 260, 240, 220].map(|ago| (ago, false)).to_vec();
    let res = ttl_applied(30, &[old.clone(), minutes(26..30, true)].concat());
    let ev = str_of(rec_by_id(&res, "ttl-5m").unwrap(), "evidence");
    assert!(ev.contains("not taking effect"), "{}", ev);
    let res = ttl_applied(30, &[old, minutes(26..30, false)].concat());
    let r = rec_by_id(&res, "ttl-5m").unwrap();
    assert_eq!(str_of(r, "status"), "ok", "{}", str_of(r, "evidence"));
    assert_eq!(f_of(r, "impact"), 0.0);
}

#[test]
fn test_the_cache_card_does_not_say_it_works_while_another_session_ignores_it() {
    let _g = lock();
    let since = [119, 100, 80, 60].map(|ago| (ago, false)).to_vec();
    let (env, app) = ttl_apply(120, &[vec![(130, true)], since].concat());
    let ignores_it = req(
        "s2",
        "b0",
        50,
        100_000,
        20_000,
        "claude-opus-5-5",
        &[],
        true,
        None,
    );
    env.write("b.jsonl", &[ignores_it]);
    ingest(&app).unwrap();
    let res = data_all(&app, 30);
    let ev = str_of(rec_by_id(&res, "ttl-5m").unwrap(), "evidence");
    assert!(ev.contains("too soon"), "{}", ev);
    assert!(!ev.contains("is working"), "{}", ev);
}

#[test]
fn test_a_cache_setting_removed_by_hand_is_no_longer_on_trial() {
    let _g = lock();
    let (_env, app) = ttl_apply(30, &[(32, true), (29, false), (28, false), (10, false)]);
    std::fs::write(&app.paths.settings, "{}").unwrap();
    let res = data_all(&app, 30);
    assert!(rec_by_id(&res, "ttl-5m").is_none());
    let r = rec_by_id(&res, "ttl-1h").unwrap();
    assert_eq!(str_of(r, "status"), "todo");
    assert_eq!(r["can_apply"], true);
}

#[test]
fn test_one_hour_cache_that_pays_off_says_nothing() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut rows = Vec::new();
    for s in 0..3 {
        for i in 0..5 {
            rows.push(req(
                &format!("s{}", s),
                &format!("s{}_{}", s, i),
                200 - 20 * i,
                300_000 + i,
                2_000,
                "claude-opus-5-5",
                &[],
                true,
                None,
            ));
        }
    }
    env.write("a.jsonl", &rows);
    ingest(&app).unwrap();
    assert!(rec_for(&app, "ttl-5m").is_none());
    assert!(rec_for(&app, "ttl-1h").is_none());
}

#[test]
fn test_runs_of_three_failures_of_the_same_tool_are_counted() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let mut rows = Vec::new();
    for i in 0..4 {
        rows.push(req(
            "s1",
            &format!("a{}", i),
            30 - i,
            50_000,
            1_000,
            "claude-opus-5-5",
            &tools_list(&["Bash"]),
            false,
            None,
        ));
        rows.push(result(&format!("a{}_0", i), 100, true));
    }
    rows.push(req(
        "s1",
        "b0",
        20,
        50_000,
        1_000,
        "claude-opus-5-5",
        &tools_list(&["Bash"]),
        false,
        None,
    ));
    rows.push(result("b0_0", 100, false));
    for i in 0..2 {
        rows.push(req(
            "s2",
            &format!("c{}", i),
            30 - i,
            50_000,
            1_000,
            "claude-opus-5-5",
            &tools_list(&["Read"]),
            false,
            None,
        ));
        rows.push(result(&format!("c{}_0", i), 100, true));
    }
    let r = detect(&env, &app, &rows, "error-loops").expect("error-loops");
    assert_eq!(i_of(&r, "metric"), 1);
    assert_eq!(r["sample"], json!({"sessions": 1, "days": 1}));
    assert!(str_of(&r, "evidence").contains("Bash: 1 (4 tries"));
    assert!(!str_of(&r, "evidence").contains("Read"));
}

#[test]
fn test_heavy_global_claude_md_is_flagged_and_light_one_is_not() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let ctx = Ctx::new();
    let mut fx = obj! {
        "parts" => Value::Array(vec![obj!{"k" => val_s("claude_md"), "tokens" => val_i(6_000)}]),
        "base" => val_i(30_000), "cost" => val_f(30.0), "sessions" => val_i(10)
    }
    .as_object()
    .unwrap()
    .clone();
    let r = recs::claude_md_rec(&ctx, &app, &fx).expect("claude-md");
    assert!((f_of(&r, "impact") - 30.0 * 4_000.0 / 30_000.0 * 0.5).abs() < 1e-9);
    assert_eq!(i_of(&r, "metric"), 6_000);
    fx["parts"] = Value::Array(vec![
        obj! {"k" => val_s("claude_md"), "tokens" => val_i(2_000)},
    ]);
    assert!(recs::claude_md_rec(&ctx, &app, &fx).is_none());
    let _ = CTX_LIMIT;
}

// ---------------------------------------------------------------- UnusedSkillsCardTest

const SKILLS: &[(&str, usize)] = &[
    ("ship", 3_000),
    ("tools:plan", 3_000),
    ("anthropic-skills:docx", 3_000),
    // an MCP server announces this one
    ("docs:help", 3_000),
];
const AGENTS: &[(&str, usize)] = &[
    ("Explore", 3_000),
    ("qa", 3_000),
    ("tools:lint", 3_000),
    // from a project: it is not the user's to move
    ("front-tests", 3_000),
];

/// Only the name inside the file counts, and the file can be in a subfolder.
fn own_agent(env: &Env, name: &str) {
    let dir = std::path::Path::new(&env.home).join(".claude/agents/team");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("first.md"),
        format!("---\nname: {name}\ndescription: x\n---\nname: body\n"),
    )
    .unwrap();
}

/// What a session loads and one reply, that many days ago.
fn announced(
    env: &Env,
    days: i64,
    skills: &[(&str, usize)],
    agents: &[(&str, usize)],
    used: &[(&str, Value)],
) {
    let (sid, at) = (format!("s{days}"), days * 1440 + 5);
    env.write(
        &format!("{sid}.jsonl"),
        &[
            attachment(&sid, at, skill_listing(skills)),
            attachment(&sid, at, agent_listing(agents, &["Explore"])),
            shape(&sid, None, 0, 1_000),
            turn(
                &sid,
                &format!("m-{sid}"),
                "/work/front",
                None,
                40_000,
                at - 1,
                used,
            ),
        ],
    );
}

fn unused_card(env: &Env, skills: &[(&str, usize)], agents: &[(&str, usize)]) -> Option<Obj> {
    for days in [20, 3, 2, 1] {
        announced(env, days, skills, agents, &[]);
    }
    let app = App::new();
    ingest(&app).unwrap();
    rec_for(&app, "unused-skills")
}

#[test]
fn test_skills_and_agents_never_used_are_priced_with_how_to_turn_them_off() {
    let _g = lock();
    let env = Env::new();
    plugin(&env, &["lint"], &[]);
    own_agent(&env, "qa");
    let card = unused_card(&env, SKILLS, AGENTS).expect("unused-skills");
    assert_eq!(card["status"], "todo");
    let title = str_of(&card, "title");
    assert!(title.contains("3 skill(s) and 2 agent(s)"), "{title}");
    // 15,000 characters at 2.5 per token
    assert_eq!(i_of(&card, "metric"), 6_000);
    let app = App::new();
    let r = data_all(&app, 30);
    let cost = f_of(r["fixed"].as_object().unwrap(), "cost");
    assert!((f_of(&card, "impact") - cost * 6_000.0 / 40_000.0).abs() < 1e-9);

    let evidence = str_of(&card, "evidence");
    assert!(evidence.contains(&ctx_today_plus(-20)), "{evidence}");
    assert!(evidence.contains("on average, ~6K"), "{evidence}");
    // a plugin goes as a whole, so it is the heaviest one
    assert!(evidence.contains(": plugin tools (~2K), "), "{evidence}");
    let action = str_of(&card, "action");
    for way in [
        "/plugin",
        "/skills",
        "~/.claude/agents",
        "claude.ai",
        "docx",
    ] {
        assert!(action.contains(way), "{way}: {action}");
    }
    let prompt = str_of(&card, "prompt");
    for name in ["tools", "ship", "qa"] {
        assert!(prompt.contains(&format!(": {name}")), "{name}: {prompt}");
    }
    let all = format!("{title}{evidence}{action}{prompt}");
    for name in ["help", "Explore", "front-tests"] {
        assert!(!all.contains(name), "{name}: {all}");
    }

    let mut es = Ctx::new();
    es.set_lang("es", &app);
    let r = data(&app, &es, 30, ALL, &app.cut_default()).unwrap();
    let card = rec_by_id(&r, "unused-skills").unwrap();
    let title = str_of(card, "title");
    assert!(title.contains("3 skill(s) y 2 agente(s)"), "{title}");
}

/// Another session, where the user types a command.
fn typed(env: &Env, name: &str) {
    let text = format!("<command-name>/{name}</command-name>");
    let line = json!({"type": "user", "uuid": "u1", "sessionId": "s9", "timestamp": now_ts(3), "cwd": "/work/front",
        "message": {"role": "user", "content": text}});
    env.write("s9.jsonl", &[line.to_string()]);
}

#[test]
fn test_a_skill_typed_with_its_other_name_is_used() {
    let _g = lock();
    let own = [("ship", 6_000), ("publish (push)", 6_000)];
    let tokens = |env: &Env| {
        i_of(
            &unused_card(env, &own, &[]).expect("unused-skills"),
            "metric",
        )
    };
    {
        let env = Env::new();
        assert_eq!(tokens(&env), 4_800);
    }
    for name in ["push", "publish"] {
        let env = Env::new();
        typed(&env, name);
        assert_eq!(tokens(&env), 2_400, "{name}");
    }
}

#[test]
fn test_what_was_used_once_is_left_alone() {
    let _g = lock();
    let env = Env::new();
    plugin(&env, &["lint"], &[]);
    own_agent(&env, "qa");
    typed(&env, "plan");
    let card = unused_card(&env, SKILLS, AGENTS).expect("unused-skills");
    // using anything of a plugin keeps all of it
    assert!(str_of(&card, "title").contains("2 skill(s) and 1 agent(s)"));
    assert!(!str_of(&card, "prompt").contains("tools"));

    let uses = [
        ("Skill", json!({"skill": "ship"})),
        ("Agent", json!({"subagent_type": "qa"})),
    ];
    announced(&env, 0, SKILLS, AGENTS, &uses);
    // only docx is left, under the 2,000 tokens that are worth a card
    assert!(unused_card(&env, SKILLS, AGENTS).is_none());
}

#[test]
fn test_plugins_that_do_something_else_are_left_alone() {
    let _g = lock();
    let own = [("ship", 6_000), ("tools:plan", 6_000)];
    let count = |env: &Env| {
        let card = unused_card(env, &own, &[]).expect("unused-skills");
        i_of(&card, "metric")
    };
    let cached = ".claude/plugins/cache/market/tools/1.0.0";
    let put = |env: &Env, file: &str, text: &str| {
        let path = std::path::Path::new(&env.home).join(cached).join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    {
        let env = Env::new();
        plugin(&env, &[], &[]);
        assert_eq!(count(&env), 4_800);
        put(&env, "hooks/hooks.json", "{}");
        assert_eq!(count(&env), 2_400);
    }
    {
        let env = Env::new();
        plugin(&env, &[], &[]);
        put(
            &env,
            ".claude-plugin/plugin.json",
            r#"{"name": "tools", "lspServers": {}}"#,
        );
        assert_eq!(count(&env), 2_400);
    }
    {
        // its MCP server is used
        let env = Env::new();
        plugin(&env, &[], &[]);
        let call = [("mcp__plugin_tools_db__query", json!({}))];
        announced(&env, 4, &own, &[], &call);
        assert_eq!(count(&env), 2_400);
    }
    {
        // Claude Code only leaves letters, digits, _ and - of its name
        let env = Env::new();
        env.write_settings(r#"{"enabledPlugins": {"my.tools@market": true}}"#);
        let folder = ".claude/plugins/cache/market/my.tools/1.0.0";
        std::fs::create_dir_all(std::path::Path::new(&env.home).join(folder)).unwrap();
        let own = [("ship", 6_000), ("my.tools:plan", 6_000)];
        let count = || {
            i_of(
                &unused_card(&env, &own, &[]).expect("unused-skills"),
                "metric",
            )
        };
        assert_eq!(count(), 4_800);
        let call = [("mcp__plugin_my_tools_db__query", json!({}))];
        announced(&env, 4, &own, &[], &call);
        assert_eq!(count(), 2_400);
    }
    for file in ["commands/release.md", "skills/release/SKILL.md"] {
        // Claude does not see this one, so it is not in the list, and it was typed without the prefix
        let env = Env::new();
        plugin(&env, &[], &[]);
        put(&env, file, "---\ndisable-model-invocation: true\n---\n");
        assert_eq!(count(&env), 4_800);
        typed(&env, "release");
        assert_eq!(count(&env), 2_400, "{file}");
    }
    {
        // turned on by a project, not here
        let env = Env::new();
        env.write_settings(r#"{"enabledPlugins": {"tools@market": false}}"#);
        assert_eq!(count(&env), 2_400);
    }
}

#[test]
fn test_new_skills_and_those_no_longer_loaded_do_not_count() {
    let _g = lock();
    let env = Env::new();
    announced(&env, 21, &[("ship", 6_000), ("gone", 6_000)], &[], &[]);
    let now = [("ship", 6_000), ("fresh", 6_000)];
    for days in [5, 4] {
        announced(&env, days, &now, &[], &[]);
    }
    let card = unused_card(&env, &now, &[]);
    // "fresh" is in the list of 20 days ago too
    assert!(str_of(&card.unwrap(), "prompt").contains("fresh, ship"));
    std::fs::remove_file(std::path::Path::new(&env.proj()).join("s20.jsonl")).unwrap();
    std::fs::remove_file(env.app_path("usage.db")).unwrap();
    let app = App::new();
    ingest(&app).unwrap();
    let card = rec_for(&app, "unused-skills").expect("unused-skills");
    let all = format!("{}{}", str_of(&card, "evidence"), str_of(&card, "prompt"));
    assert!(
        all.contains("ship") && !all.contains("fresh") && !all.contains("gone"),
        "{all}"
    );
}

#[test]
fn test_a_short_list_or_too_few_sessions_get_no_card() {
    let _g = lock();
    {
        let env = Env::new();
        assert!(unused_card(&env, &[("ship", 4_900)], &[]).is_none());
    }
    let env = Env::new();
    for days in [20, 1] {
        announced(&env, days, &[("ship", 9_000)], &[], &[]);
    }
    let app = App::new();
    ingest(&app).unwrap();
    assert!(rec_for(&app, "unused-skills").is_none());
}
