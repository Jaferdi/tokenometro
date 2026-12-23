//! Regressions for the findings of the audit; each test names the finding.
mod support;

use serde_json::{json, Value};
use support::{lock, Env};
use tokenometro::prices::{
    cost_expr, model_matches, own_prices, price_f, price_of, unpriced_indices,
};

fn obj(v: Value) -> tokenometro::pyfmt::Obj {
    v.as_object().cloned().unwrap()
}

/// What SQLite charges for a million tokens of each kind to `model`.
fn sql_cost(prices: &tokenometro::pyfmt::Obj, model: &str) -> f64 {
    let con = rusqlite::Connection::open_in_memory().unwrap();
    let sql = format!(
        "SELECT {} FROM (SELECT ?1 model, 1000000 inp, 0 out, 1000000 cr, 0 cw5, 0 cw1h, NULL usd)",
        cost_expr(prices)
    );
    con.query_row(&sql, [model], |r| r.get(0)).unwrap()
}

#[test]
fn a01_another_version_number_is_another_model() {
    for (model, key, same) in [
        ("claude-opus-5", "claude-opus-5", true),
        ("claude-opus-5-20261101", "claude-opus-5", true),
        ("us.anthropic.claude-opus-5-v1:0", "claude-opus-5", true),
        ("claude-opus-5@20261101", "claude-opus-5", true),
        ("claude-opus-5-6", "claude-opus-5", false),
        ("claude-opus-5-6-20261101", "claude-opus-5", false),
        ("claude-opus-50", "claude-opus-5", false),
        ("gpt-5.4", "gpt-5", false),
    ] {
        assert_eq!(model_matches(model, key), same, "{model} / {key}");
        let prices = obj(json!({key: {"input": 100, "cache_read": 0}}));
        let want = if same { 100.0 } else { 4.2 };
        assert_eq!(sql_cost(&prices, model), want, "SQL {model} / {key}");
    }
    let prices = obj(json!({"claude-opus-5": {"input": 5}}));
    let used = [obj(json!({"model": "claude-opus-5-7"}))];
    assert_eq!(unpriced_indices(&used, &prices), [0]);
}

#[test]
fn m49_no_models_at_all_is_still_valid_sql() {
    let prices = obj(json!({"_default": {"input": 1}}));
    assert_eq!(sql_cost(&prices, "claude-opus-5"), 1.2);
}

#[test]
fn m19_m49_a_missing_or_broken_price_list_falls_back_to_the_built_in_one() {
    let _g = support::lock();
    let _env = support::Env::new();
    let app = tokenometro::config::App::new();
    for text in [None, Some("{\"claude-opus-5\": {},}")] {
        if let Some(t) = text {
            std::fs::write(&app.paths.prices, t).unwrap();
        } else {
            let _ = std::fs::remove_file(&app.paths.prices);
        }
        let prices = own_prices(&app.paths);
        assert_eq!(
            price_f(price_of(&prices).get("claude-opus-5"), "input"),
            5.0
        );
    }
    assert_eq!(
        tokenometro::pyfmt::file_errors().len(),
        1,
        "the broken file is reported"
    );
}

#[test]
fn b162_b174_b175_local_prices() {
    let _g = support::lock();
    let _env = support::Env::new();
    let app = tokenometro::config::App::new();
    let _ = std::fs::remove_file(&app.paths.prices);
    std::fs::write(
        &app.paths.prices_local,
        "\u{feff}{\"claude-sonnet-5-5-20261001\": {\"input\": 1.8}, \"claude-opus-6\": {\"input\": \"6\"}, \"_currency\": \"EUR\"}",
    )
    .unwrap();
    let prices = own_prices(&app.paths);
    // the fields left out come from the base model, not from _default
    let p = price_of(&prices);
    assert_eq!(price_f(p.get("claude-sonnet-5-5-20261001"), "output"), 10.0);
    assert_eq!(price_f(p.get("claude-sonnet-5-5-20261001"), "input"), 1.8);
    assert!(
        !prices.contains_key("claude-opus-6"),
        "nothing usable in it"
    );
    assert!(prices["_currency"]["eur_per_usd"].as_f64().unwrap() > 0.0);
}

#[test]
fn b062_m47_m69_settings_are_read_and_written_safely() {
    use tokenometro::settings::{read_settings, write_settings};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    let path = file.to_string_lossy().into_owned();
    assert!(read_settings(&path).unwrap().is_empty());
    std::fs::write(&file, "  \n").unwrap();
    assert!(read_settings(&path).unwrap().is_empty());
    std::fs::write(&file, "\u{feff}{\"a\": 1}").unwrap();
    let mut s = read_settings(&path).unwrap();
    assert_eq!(s["a"], 1);
    s.insert("b".into(), json!(2));
    write_settings(&path, &s).unwrap();
    assert_eq!(read_settings(&path).unwrap(), s);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        s.insert("c".into(), json!(3));
        write_settings(&link.to_string_lossy(), &s).unwrap();
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(read_settings(&path).unwrap(), s);
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn m68_m67_b237_data_is_only_for_who_holds_the_key() {
    let _lock = support::lock();
    let _env = support::Env::new();
    let srv = support::ServerGuard::start();
    let none = [("Cookie", "x=1")];
    for path in ["/", "/api/data", "/api/clients", "/api/year-card"] {
        let (st, _, _) = support::http(srv.port, "GET", path, &none, b"");
        assert_eq!(st, 403, "{path}");
    }
    let (st, _, _) = support::http(srv.port, "GET", "/api/login-code", &none, b"");
    assert_eq!(st, 403);
    let control = tokenometro::config::App::new().paths.control;
    let url = tokenometro::start::dashboard_url(&srv.port.to_string(), &control).unwrap();
    let path = url.split_once(&srv.port.to_string()).unwrap().1.to_string();
    let (st, headers, _) = support::http(srv.port, "GET", &path, &none, b"");
    assert_eq!(st, 303);
    let cookie = headers["set-cookie"].split(';').next().unwrap().to_string();
    let (st, headers, _) = support::http(srv.port, "GET", "/", &[("Cookie", &cookie)], b"");
    assert_eq!((st, headers["x-frame-options"].as_str()), (200, "DENY"));
    // the code works once
    let (st, _, _) = support::http(srv.port, "GET", &path, &none, b"");
    assert_eq!(st, 403);
    let cross = [("Sec-Fetch-Site", "cross-site")];
    let (st, _, _) = support::http(srv.port, "GET", "/api/data", &cross, b"");
    assert_eq!(st, 403);
}

#[test]
fn m53_m54_the_first_week_and_using_less_are_not_an_improvement() {
    // one snapshot a day with the impact of the 7 days up to it; the change is on the 15th
    let rows: Vec<(String, String, Option<f64>)> = (1..=28)
        .map(|d| {
            let impact = if d < 21 { 10.0 } else { 5.0 };
            (format!("2026-01-{d:02}"), "warn".to_string(), Some(impact))
        })
        .collect();
    let turns = |after: f64| -> Vec<(String, f64)> {
        (1..=28)
            .map(|d| {
                (
                    format!("2026-01-{d:02}"),
                    if d < 15 { 100.0 } else { after },
                )
            })
            .collect()
    };
    let verdict = |after: f64| {
        let bm = tokenometro::recs::_bench_rows(&rows, Some("2026-01-15"), &turns(after)).unwrap();
        (
            bm["verdict"].as_str().unwrap().to_string(),
            bm["after"].as_f64().unwrap(),
        )
    };
    assert_eq!(verdict(100.0), ("better".to_string(), 5.0));
    // half the work and half the cost: the same cost per turn
    assert_eq!(verdict(50.0), ("same".to_string(), 10.0));
}

#[test]
fn m14_a_long_windows_file_name_is_not_a_secret() {
    let path = r"C:\dev\app\src\CustomerInvoiceRepositoryImplementationTest2.kt";
    assert_eq!(tokenometro::ingest::mask(path), path);
}

#[test]
fn m06_a_second_claude_folder_stays_known() {
    let _g = support::lock();
    let env = support::Env::new();
    let first = format!("{}/one", env.home);
    let second = format!("{}/two", env.home);
    for d in [&first, &second] {
        std::fs::create_dir_all(format!("{d}/projects")).unwrap();
    }
    std::env::set_var("CLAUDE_CONFIG_DIR", &second);
    tokenometro::paths::Paths::new().remember_projects_dirs();
    std::env::set_var("CLAUDE_CONFIG_DIR", &first);
    let read = tokenometro::paths::Paths::new().every_projects_dir();
    assert_eq!(read.len(), 2, "{read:?}");
}

#[test]
fn b063_our_old_statusline_is_replaced_without_asking_for_it() {
    let _g = support::lock();
    let env = support::Env::new();
    let dir = format!("{}/cfg", env.home);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("CLAUDE_CONFIG_DIR", &dir);
    let settings = format!("{dir}/settings.json");
    std::fs::write(
        &settings,
        r#"{"statusLine":{"type":"command","command":"python3 /opt/tokenometro/statusline.py"}}"#,
    )
    .unwrap();
    tokenometro::install::edit_settings("add", false, "7878").unwrap();
    let after = std::fs::read_to_string(&settings).unwrap();
    assert!(!after.contains("statusline.py"), "{after}");
    assert!(after.contains("\"statusLine\""), "{after}");
}

#[test]
fn b113_b114_tickets_from_branch_names() {
    use tokenometro::data::task_of;
    assert_eq!(task_of("eng-123-login").as_deref(), Some("ENG-123"));
    assert_eq!(task_of("feature/ops-123").as_deref(), Some("OPS-123"));
    assert_eq!(task_of("feature/1234-login").as_deref(), Some("1234"));
    assert_eq!(task_of("fix-123").as_deref(), Some("123"));
    assert_eq!(task_of("bump-a1b234c"), None);
    assert_eq!(task_of("report/2026-09"), None);
}

#[test]
fn b116_deleted_branches_and_tags_get_no_cost() {
    use tokenometro::data::branches_from_commands;
    let of = |c: &str| branches_from_commands(&[c.to_string()]).0;
    assert_eq!(of("git push --delete origin feature/old"), None);
    assert_eq!(of("git push origin tag nightly"), None);
    assert_eq!(
        of("git push origin feature/new").as_deref(),
        Some("feature/new")
    );
    assert_eq!(
        of("git branch -m feature/renamed").as_deref(),
        Some("feature/renamed")
    );
    assert_eq!(
        of("git switch \"feature/quoted\"").as_deref(),
        Some("feature/quoted")
    );
}

#[test]
fn b108_spanish_download_uses_semicolons_and_decimal_comma() {
    let csv = "a,b,c\r\n\"x, y; z\",12.5,2026-12\r\nv1.2,-0.25,7\r\n";
    assert_eq!(
        tokenometro::reports::csv_for_spanish_excel(csv),
        "a;b;c\r\n\"x, y; z\";12,5;2026-12\r\nv1.2;-0,25;7\r\n"
    );
}

#[test]
fn b121_imports_in_a_sentence_count_and_quoted_ones_do_not() {
    let _g = lock();
    let _env = Env::new();
    let app = tokenometro::config::App::new();
    let dir = tokenometro::paths::dirname(&app.paths.settings);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(format!("{dir}/extra.md"), "x".repeat(1000)).unwrap();
    let main = "See @extra.md for details.\n`@extra.md`\n```\n@extra.md\n```\n<!-- @extra.md -->\n";
    std::fs::write(format!("{dir}/CLAUDE.md"), main).unwrap();
    let n = tokenometro::data::claude_md_chars(&app.paths, &format!("{dir}/CLAUDE.md"), 0);
    assert_eq!(n, main.len() as i64 + 1000);
}

fn data_after_ingest(days: i64) -> Value {
    let app = tokenometro::config::App::new();
    tokenometro::ingest::ingest(&app).unwrap();
    let ctx = tokenometro::config::Ctx::new();
    Value::Object(tokenometro::data::data(&app, &ctx, days, tokenometro::config::ALL, "").unwrap())
}

fn in_dir(sid: &str, mid: &str, cwd: &str, branch: Option<&str>) -> String {
    let mut d: Value = serde_json::from_str(&support::record(
        sid,
        &support::now_ts(1),
        mid,
        "claude-opus-5-5",
        1_000_000,
        0,
        0,
        cwd,
    ))
    .unwrap();
    if let Some(b) = branch {
        d["gitBranch"] = json!(b);
    }
    d.to_string()
}

#[test]
fn b036_both_reports_count_the_same_messages() {
    let _g = lock();
    let env = Env::new();
    let prompt = |sid: &str, uuid: &str| {
        json!({"type": "user", "uuid": uuid, "sessionId": sid, "timestamp": support::now_ts(2),
               "cwd": "/work/demo", "message": {"role": "user", "content": "hi"}})
        .to_string()
    };
    env.write(
        "a.jsonl",
        &[prompt("a", "u1"), in_dir("a", "m1", "/work/demo", None)],
    );
    env.write("b.jsonl", &[prompt("b", "u2")]);
    let app = tokenometro::config::App::new();
    tokenometro::ingest::ingest(&app).unwrap();
    let ctx = tokenometro::config::Ctx::new();
    let month = &support::now_ts(1)[..7];
    let messages = |by: &str| {
        let out =
            tokenometro::reports::report(&app, &ctx, month, by, tokenometro::config::ALL, true)
                .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["messages"].as_i64().unwrap())
            .sum::<i64>()
    };
    assert_eq!(messages("client"), messages("session"));
}

#[test]
fn b117_a_created_branch_may_have_any_name() {
    use tokenometro::data::branches_from_commands;
    for name in [
        "release/2.x",
        "fix/#77-crash",
        "feature/node.js",
        "feature/a+b",
        "12345678",
    ] {
        for cmd in ["git switch -c", "git checkout -b", "git branch -m"] {
            let got = branches_from_commands(&[format!("{cmd} {name}")]).0;
            assert_eq!(got.as_deref(), Some(name), "{cmd} {name}");
        }
    }
    let of = |c: &str| branches_from_commands(&[c.to_string()]).0;
    assert_eq!(of("git push origin 1a2b3c4d"), None);
    assert_eq!(of("git switch notes.txt"), None);
}

#[test]
fn b118_b119_b120_branch_table() {
    let _g = lock();
    let env = Env::new();
    std::fs::write(
        tokenometro::config::App::new().paths.clients_file,
        r#"{"clients": {"Acme": ["/work/acme"], "Beta": ["/work/beta"]}}"#,
    )
    .unwrap();
    env.write(
        "a.jsonl",
        &[
            in_dir("a", "m1", "/work/acme/shop", Some("fix/123-login")),
            in_dir(
                "a",
                "m2",
                "/work/acme/shop/packages/web",
                Some("fix/123-login"),
            ),
            in_dir("a", "m3", "/work/acme/shop", None),
        ],
    );
    env.write(
        "b.jsonl",
        &[in_dir(
            "b",
            "m4",
            "/work/beta/blog",
            Some("feature/123-rss"),
        )],
    );
    let data = data_after_ingest(7);
    let rows = data["branches"].as_array().unwrap();
    assert_eq!(
        rows.len(),
        3,
        "one per client plus the cost without branch: {rows:?}"
    );
    let shop = rows
        .iter()
        .find(|r| r["branch"] == "fix/123-login")
        .unwrap();
    assert_eq!(shop["repos"], json!(["shop"]));
    let total: f64 = data["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["cost"].as_f64().unwrap())
        .sum();
    let table: f64 = rows.iter().map(|r| r["cost"].as_f64().unwrap()).sum();
    assert!((total - table).abs() < 0.01, "{total} / {table}");
}

fn user_rec(uuid: &str, parent: &str, meta: bool, text: &str) -> String {
    json!({"type": "user", "uuid": uuid, "parentUuid": parent, "isMeta": meta, "sessionId": "a",
           "timestamp": support::now_ts(2), "cwd": "/work/demo",
           "message": {"role": "user", "content": text}})
    .to_string()
}

fn count(sql: &str) -> i64 {
    let app = tokenometro::config::App::new();
    let con = tokenometro::db::connect(&app).unwrap();
    con.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn b052_a_command_with_an_expansion_is_a_message() {
    let _g = lock();
    let env = Env::new();
    env.write(
        "a.jsonl",
        &[
            user_rec("u1", "", false, "<command-name>/revisar</command-name>"),
            user_rec("u2", "u1", true, "Review the change"),
            user_rec("u3", "", false, "<command-name>/clear</command-name>"),
            user_rec(
                "u4",
                "u3",
                false,
                "<local-command-stdout></local-command-stdout>",
            ),
        ],
    );
    let app = tokenometro::config::App::new();
    tokenometro::ingest::ingest(&app).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM prompts"), 1);
}

#[test]
fn b041_long_paths_stay_different_files() {
    let _g = lock();
    let env = Env::new();
    let dir = format!("/work/{}", "d".repeat(200));
    let call = |id: &str, file: &str| {
        let mut d: Value = serde_json::from_str(&in_dir("a", id, "/work/demo", None)).unwrap();
        d["message"]["content"] = json!([{"type": "tool_use", "id": id, "name": "Read",
                                          "input": {"file_path": format!("{dir}/{file}")}}]);
        d.to_string()
    };
    env.write("a.jsonl", &[call("t1", "one.rs"), call("t2", "two.rs")]);
    let app = tokenometro::config::App::new();
    tokenometro::ingest::ingest(&app).unwrap();
    assert_eq!(count("SELECT COUNT(DISTINCT file) FROM tools"), 2);
}

#[test]
fn b158_a_rewrite_past_the_first_bytes_is_read_again() {
    let _g = lock();
    let env = Env::new();
    let first = in_dir("a", "m0", "/work/demo", None);
    env.write(
        "a.jsonl",
        &[first.clone(), in_dir("a", "m1", "/work/demo", None)],
    );
    let app = tokenometro::config::App::new();
    tokenometro::ingest::ingest(&app).unwrap();
    let rest = ["n1", "n2", "n3"].map(|m| in_dir("a", m, "/work/demo", None));
    env.write("a.jsonl", &[vec![first], rest.to_vec()].concat());
    tokenometro::ingest::ingest(&app).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM msgs WHERE id LIKE 'n%'"), 3);
}

#[test]
fn b017_a_new_month_elsewhere_leaves_the_old_one_alone() {
    let _g = lock();
    let env = Env::new();
    let clients = tokenometro::config::App::new().paths.clients_file;
    std::fs::write(
        clients,
        r#"{"clients": {"Acme": ["/work/acme"], "Beta": ["/work/beta"]}}"#,
    )
    .unwrap();
    let at = |mid: &str, ts: &str, cwd: &str| {
        support::record("a", ts, mid, "claude-opus-5-5", 1, 0, 0, cwd)
    };
    env.write(
        "a.jsonl",
        &[
            at("m1", "2026-11-10T12:00:00.000Z", "/work/acme"),
            at("m2", "2026-12-10T12:00:00.000Z", "/work/beta"),
            at("m3", "2026-12-10T12:01:00.000Z", "/work/beta"),
        ],
    );
    let app = tokenometro::config::App::new();
    tokenometro::ingest::ingest(&app).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM msgs WHERE client='Acme'"), 1);
}

#[test]
fn b163_the_digest_is_of_the_last_week_with_work() {
    let _g = lock();
    let env = Env::new();
    let app = tokenometro::config::App::new();
    assert_eq!(tokenometro::reports::write_digest(&app, None).unwrap(), "");
    let ts = support::now_ts(60 * 24 * 30);
    env.write("a.jsonl", &[support::rec("a", &ts, "m1")]);
    tokenometro::ingest::ingest(&app).unwrap();
    let path = tokenometro::reports::write_digest(&app, None).unwrap();
    assert!(std::fs::read_to_string(path).unwrap().contains(&ts[..4]));
}

#[test]
fn b164_b009_undo_goes_to_the_file_that_was_changed() {
    let _g = lock();
    let env = Env::new();
    let mut app = tokenometro::config::App::new();
    env.write_settings("{}");
    let first = app.paths.settings.clone();
    tokenometro::settings::apply_rec(&app, "ctx").unwrap();
    let changed = std::fs::read_to_string(&first).unwrap();
    assert_ne!(changed.trim(), "{}");
    app.paths.settings = format!("{first}.other");
    std::fs::write(&app.paths.settings, "{\"a\": 1,}").unwrap();
    assert!(tokenometro::settings::apply_rec(&app, "ctx")
        .unwrap_err()
        .starts_with("settings.json"));
    assert!(tokenometro::settings::read_settings(&app.paths.settings)
        .unwrap_err()
        .starts_with("settings.json"));
    tokenometro::settings::undo_rec(&app, "ctx").unwrap();
    assert!(!std::fs::read_to_string(&first)
        .unwrap()
        .contains("autoCompactWindow"));
}

#[test]
fn b181_options_are_read_from_the_data_folder() {
    let _g = lock();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap().to_string();
    let before = std::env::var("TOKENOMETRO_HOME").ok();
    std::env::set_var("TOKENOMETRO_HOME", &dir);
    std::env::set_var("TOKENOMETRO_CUT", "2026-01-02");
    tokenometro::paths::save_options(&dir).unwrap();
    std::env::remove_var("TOKENOMETRO_CUT");
    assert_eq!(tokenometro::paths::tenv("CUT", ""), "2026-01-02");
    match before {
        Some(v) => std::env::set_var("TOKENOMETRO_HOME", v),
        None => std::env::remove_var("TOKENOMETRO_HOME"),
    }
}

#[test]
fn b155_a_folder_in_use_by_another_computer_is_told_apart() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_str().unwrap();
    let control = dir.path().join(".control");
    std::fs::write(&control, "{\"host\": \"another-pc\"}").unwrap();
    assert_eq!(
        tokenometro::start::used_elsewhere(d).as_deref(),
        Some("another-pc")
    );
    std::fs::File::options()
        .append(true)
        .open(&control)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();
    assert_eq!(tokenometro::start::used_elsewhere(d), None);
}

#[test]
fn b228_the_dashboard_is_computed_again_only_after_a_change() {
    let _g = lock();
    let env = Env::new();
    let app = tokenometro::config::App::new();
    env.write("a.jsonl", &[support::rec("a", &support::now_ts(5), "m1")]);
    tokenometro::ingest::ingest(&app).unwrap();
    let mut runs = 0;
    let mut ask = || {
        tokenometro::data::cached(&app, "k", || {
            runs += 1;
            Ok(String::new())
        })
        .unwrap();
        runs
    };
    assert_eq!(ask(), 1);
    assert_eq!(ask(), 1);
    env.write("b.jsonl", &[support::rec("b", &support::now_ts(1), "m2")]);
    tokenometro::ingest::ingest(&app).unwrap();
    assert_eq!(ask(), 2);
}

#[test]
fn i15_install_and_uninstall_follow_tokenometro_home() {
    let _g = lock();
    let env = Env::new();
    let other = env.tmp.path().join("elsewhere");
    std::env::set_var("TOKENOMETRO_HOME", &other);
    let got = tokenometro::start::data_dir();
    std::env::remove_var("TOKENOMETRO_HOME");
    assert_eq!(std::path::Path::new(&got), other);
}

/// A folder link that needs no special rights: a junction on Windows.
fn link_dir(target: &std::path::Path, link: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let native = |p: &std::path::Path| p.to_string_lossy().replace('/', "\\");
        let out = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", &native(link), &native(target)])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
}

#[test]
fn r53_a_linked_project_folder_is_read_once() {
    let _g = lock();
    let env = Env::new();
    env.write("a.jsonl", &[in_dir("a", "m1", "/work/demo", None)]);
    let projects = std::path::PathBuf::from(env.projects());
    let moved = env.tmp.path().join("moved");
    std::fs::create_dir_all(&moved).unwrap();
    std::fs::write(
        moved.join("b.jsonl"),
        in_dir("b", "m2", "/work/demo", None) + "\n",
    )
    .unwrap();
    link_dir(&moved, &projects.join("linked"));
    // a link back to the top must not loop
    link_dir(&projects, &moved.join("back"));
    let app = tokenometro::config::App::new();
    tokenometro::ingest::ingest(&app).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM msgs"), 2);
    assert_eq!(count("SELECT COUNT(*) FROM files"), 2);
}

#[test]
fn r53_a_custom_folder_with_an_apostrophe_installs_and_uninstalls_clean() {
    let _g = lock();
    let env = Env::new();
    let other = env.tmp.path().join("O'Brien & co");
    std::env::set_var("TOKENOMETRO_HOME", &other);
    let (hook, status) = tokenometro::install::commands("7878");
    tokenometro::install::edit_settings("add", true, "7878").unwrap();
    tokenometro::install::edit_settings("add", true, "7878").unwrap();
    let app = tokenometro::config::App::new();
    let settings = tokenometro::paths::settings_file(&app.paths.home);
    let read =
        || -> Value { serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap() };
    let installed = read();
    tokenometro::install::edit_settings("remove", false, "7878").unwrap();
    let removed = read();
    std::env::remove_var("TOKENOMETRO_HOME");
    assert!(hook.contains("Brien"), "{hook}");
    assert!(status.contains("Brien"), "{status}");
    assert_eq!(
        installed["hooks"]["SessionStart"].as_array().unwrap().len(),
        1
    );
    assert!(removed.get("hooks").is_none(), "{removed}");
    assert!(removed.get("statusLine").is_none(), "{removed}");
}

#[test]
fn r53_reading_again_repairs_the_old_compactions_and_messages() {
    let _g = lock();
    let env = Env::new();
    let compact = json!({"type": "system", "subtype": "compact_boundary", "uuid": "c1",
                         "isSidechain": true, "sessionId": "a", "timestamp": support::now_ts(2),
                         "cwd": "/work/demo"})
    .to_string();
    let mut summary: Value = serde_json::from_str(&user_rec(
        "u1",
        "",
        false,
        "This session is being continued",
    ))
    .unwrap();
    summary["isCompactSummary"] = json!(true);
    env.write(
        "a.jsonl",
        &[
            compact,
            summary.to_string(),
            user_rec("u2", "", false, "[Request interrupted by user]"),
        ],
    );
    let app = tokenometro::config::App::new();
    tokenometro::ingest::ingest(&app).unwrap();
    // what an older version had stored
    tokenometro::db::connect(&app)
        .unwrap()
        .execute_batch(
            "UPDATE compacts SET sidechain=0, ts=NULL;
             INSERT INTO prompts(uuid, day, session, client, chars) VALUES('u1','d','a','c',1),('u2','d','a','c',1);
             UPDATE files SET offset=0",
        )
        .unwrap();
    tokenometro::ingest::ingest(&app).unwrap();
    assert_eq!(
        count("SELECT COUNT(*) FROM compacts WHERE sidechain=1 AND ts IS NOT NULL"),
        1
    );
    assert_eq!(count("SELECT COUNT(*) FROM prompts"), 0);
}

#[test]
fn r53_the_program_in_a_custom_folder_uses_it_without_the_variable() {
    let _g = lock();
    let env = Env::new();
    let other = env.tmp.path().join("custom");
    let run = |program: &std::path::Path, arg: &str, home: Option<&std::path::Path>| {
        let mut c = std::process::Command::new(program);
        c.arg(arg).env("TOKENOMETRO_NO_START", "1");
        if arg == "install" {
            // any free port: the real Tokenometro of this computer may hold 7878
            let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            c.args(["--port", &free.local_addr().unwrap().port().to_string()]);
        }
        match home {
            Some(h) => c.env("TOKENOMETRO_HOME", h),
            None => c.env_remove("TOKENOMETRO_HOME"),
        };
        let out = c.output().unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    let built = std::path::Path::new(env!("CARGO_BIN_EXE_tokenometro"));
    run(built, "install", Some(&other));
    // an older install left in the default folder must not take over
    let name = tokenometro::start::exe_name();
    let default = std::path::PathBuf::from(tokenometro::paths::data_dir());
    std::fs::create_dir_all(&default).unwrap();
    std::fs::write(default.join(&name), "old").unwrap();
    run(&other.join(&name), "ingest", None);
    assert!(other.join("usage.db").is_file());
    assert!(!default.join("usage.db").is_file());
}
