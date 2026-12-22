mod support;

use chrono::Utc;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use support::*;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::{branches_from_commands, data, fixed_cost, task_of};
use tokenometro::db;
use tokenometro::ingest::{ingest, ingest_with, input_head, maybe_ingest};
use tokenometro::paths;
use tokenometro::prices::{cost_expr, cost_terms, load_prices};
use tokenometro::pyfmt::*;

fn count_msgs(app: &App) -> i64 {
    let con = db::connect(app).unwrap();
    i_of(
        &db::q(&con, "SELECT COUNT(*) c FROM msgs", &[]).unwrap()[0],
        "c",
    )
}

fn ids(app: &App) -> HashSet<String> {
    let con = db::connect(app).unwrap();
    db::q(&con, "SELECT id FROM msgs", &[])
        .unwrap()
        .iter()
        .map(|r| str_of(r, "id"))
        .collect()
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

// ---------------------------------------------------------------- PricesTest

const FIELDS: [&str; 5] = [
    "input",
    "output",
    "cache_read",
    "cache_write_5m",
    "cache_write_1h",
];

#[test]
fn test_every_model_has_every_field() {
    let _g = lock();
    let env = Env::new();
    let prices: Value =
        serde_json::from_str(&std::fs::read_to_string(env.app_path("prices.json")).unwrap())
            .unwrap();
    let mut n = 0;
    for (name, p) in prices.as_object().unwrap() {
        if name.starts_with('_') {
            continue;
        }
        for f in FIELDS {
            let v = p.get(f).and_then(|x| x.as_f64()).unwrap_or(-1.0);
            assert!(v >= 0.0, "{}.{}", name, f);
        }
        n += 1;
    }
    assert!(n > 0);
}

#[test]
fn test_currency_block() {
    let _g = lock();
    let env = Env::new();
    let prices: Value =
        serde_json::from_str(&std::fs::read_to_string(env.app_path("prices.json")).unwrap())
            .unwrap();
    let c = prices["_currency"].as_object().unwrap();
    assert!(["USD", "EUR"].contains(&str_of(c, "default").as_str()));
    assert!(f_of(c, "eur_per_usd") > 0.0);
}

// ---------------------------------------------------------------- CostTest

#[test]
fn test_longest_model_name_wins() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let now = Utc::now().format("%Y-%m-%dT%H:%M:%S.000Z").to_string();
    env.write(
        "s.jsonl",
        &[
            rec_model("claude-opus-5-5", &now, "m1"),
            rec_model("claude-opus-5", &now, "m2"),
        ],
    );
    ingest(&app).unwrap();
    let prices = load_prices(&app.paths);
    assert!(
        (model_cost(&app, "claude-opus-5-5")
            - f_of(prices["claude-opus-5-5"].as_object().unwrap(), "input"))
        .abs()
            < 1e-9
    );
    let five = model_cost(&app, "claude-opus-5");
    assert!((five - f_of(prices["claude-opus-5"].as_object().unwrap(), "input")).abs() < 1e-9);
    assert!((model_cost(&app, "claude-opus-5-5") - 4.0).abs() < 1e-9);
}

fn rec_model(model: &str, ts: &str, mid: &str) -> String {
    record("s1", ts, mid, model, 1_000_000, 0, 0, "/work/demo")
}

#[test]
fn test_unknown_model_uses_default() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let now = Utc::now().format("%Y-%m-%dT%H:%M:%S.000Z").to_string();
    env.write("s.jsonl", &[rec_model("some-future-model", &now, "m1")]);
    ingest(&app).unwrap();
    let prices = load_prices(&app.paths);
    let default = prices["_default"].as_object().unwrap();
    assert!((model_cost(&app, "some-future-model") - f_of(default, "input")).abs() < 1e-9);
}

#[test]
fn test_money_converts_only_for_display() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let _ = env;
    let mut ctx = Ctx::new();
    assert!(ctx.money(&app, 10.0, 0).contains('$'));
    let rate = tokenometro::prices::currency_cfg(&app.paths).0;
    ctx.set_currency("EUR", &app);
    assert!(ctx.money(&app, 10.0, 0).contains('€'));
    assert!(ctx.money(&app, 10.0, 0).starts_with(&pf(10.0 * rate, 0)));
    assert!((model_cost(&app, "claude-opus-5-5")).abs() < 1e-12);
}

// ---------------------------------------------------------------- IngestTest

#[test]
fn test_partial_line_waits_for_its_end() {
    let _g = lock();
    let env = Env::new();
    let ts = "2026-11-25T09:00:00.000Z";
    let mut content = rec("s1", ts, "m1");
    content.push('\n');
    content.push_str("{\"type\":\"assistant\",\"sessionId\":\"s1\"");
    std::fs::create_dir_all(env.proj()).unwrap();
    std::fs::write(std::path::Path::new(&env.proj()).join("s.jsonl"), &content).unwrap();
    let app = App::new();
    ingest(&app).unwrap();
    assert_eq!(count_msgs(&app), 1);
    env.write("s.jsonl", &[rec("s1", ts, "m1"), rec("s1", ts, "m2")]);
    ingest(&app).unwrap();
    assert_eq!(count_msgs(&app), 2);
}

#[test]
fn test_type_first_and_spaces() {
    let _g = lock();
    let env = Env::new();
    let ts = "2026-11-25T09:00:00.000Z";
    let line = record_first_type("s1", ts, "m1").replace("\":\"", "\": \"");
    env.write(
        "s.jsonl",
        &[
            line,
            "{\"type\":\"api-request-blob\",\"body\":{\"type\":\"user\"}}".to_string(),
        ],
    );
    let app = App::new();
    ingest(&app).unwrap();
    assert_eq!(count_msgs(&app), 1);
}

#[test]
fn test_rewritten_file_is_read_again() {
    let _g = lock();
    let env = Env::new();
    let ts = "2026-11-25T09:00:00.000Z";
    let lines = |sid: &str, n: usize| -> Vec<String> {
        (0..n)
            .map(|i| rec(sid, ts, &format!("{}{}", sid, i)))
            .collect()
    };
    env.write("a.jsonl", &lines("a", 3));
    let app = App::new();
    ingest(&app).unwrap();
    // the same file, shorter
    env.write("a.jsonl", &lines("b", 2));
    ingest(&app).unwrap();
    // and then longer than what was read, with another beginning
    env.write("a.jsonl", &lines("c", 5));
    ingest(&app).unwrap();
    let got = ids(&app);
    for id in ["b0", "b1", "c0", "c4"] {
        assert!(got.iter().any(|g| g == id), "{id}: {got:?}");
    }
}

#[test]
fn test_malformed_lines_are_skipped() {
    let _g = lock();
    let env = Env::new();
    let ts = "2026-11-25T09:00:00.000Z";
    env.write(
        "s.jsonl",
        &[
            "{\"type\":\"assistant\", broken".to_string(),
            "{\"type\":\"assistant\",\"message\":\"not a dict\"}".to_string(),
            rec("s1", ts, "m1"),
        ],
    );
    let app = App::new();
    ingest(&app).unwrap();
    assert_eq!(count_msgs(&app), 1);
}

#[test]
fn test_a_database_error_is_reported_once_and_shown_in_the_panel() {
    let _g = lock();
    let env = Env::new();
    let ts = "2026-11-25T09:00:00.000Z";
    env.write("s.jsonl", &[rec("s1", ts, "m1")]);
    let app = App::new();
    let con = db::connect(&app).unwrap();
    db::exec(
        &con,
        "CREATE TRIGGER no_files BEFORE INSERT ON files BEGIN SELECT RAISE(ABORT, 'boom'); END",
        &[],
    )
    .unwrap();
    drop(con);
    let mut err = Vec::new();
    ingest_with(&app, &mut err).unwrap();
    ingest_with(&app, &mut err).unwrap(); // the retry must not print the same failure again
    let err_text = String::from_utf8_lossy(&err).into_owned();
    assert_eq!(count_msgs(&app), 0); // nothing of the rejected file was saved
    assert_eq!(err_text.matches("ingest error").count(), 1, "{}", err_text);
    assert!(err_text.contains("s.jsonl"), "{}", err_text);
    assert!(err_text.contains("boom"), "{}", err_text);
    let r = data(&app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    assert_eq!(
        (
            i_of(r["ingest_errors"].as_object().unwrap(), "n"),
            str_of(r["ingest_errors"].as_object().unwrap(), "file"),
            str_of(r["ingest_errors"].as_object().unwrap(), "error")
        ),
        (1, "s.jsonl".to_string(), "boom".to_string())
    );
    let con = db::connect(&app).unwrap();
    db::exec(&con, "DROP TRIGGER no_files", &[]).unwrap();
    drop(con);
    ingest(&app).unwrap();
    assert_eq!(count_msgs(&app), 1);
    let r = data(&app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    assert_eq!(i_of(r["ingest_errors"].as_object().unwrap(), "n"), 0);
}

#[test]
fn test_maybe_ingest_skips_when_recent_and_concurrent_callers_scan_once() {
    let _g = lock();
    let env = Env::new();
    let ts = "2026-11-25T09:00:00.000Z";
    env.write("s.jsonl", &[rec("s1", ts, "m1")]);
    let app = Arc::new(App::new());
    tokenometro::ingest::SCANS.store(0, Ordering::SeqCst);
    let handles: Vec<_> = (0..3)
        .map(|_| {
            let a = app.clone();
            std::thread::spawn(move || maybe_ingest(&a, 20.0).unwrap())
        })
        .collect();
    let scanned: i64 = handles.into_iter().map(|h| h.join().unwrap()).sum();
    assert_eq!(scanned, 1);
    // one scan for all three callers: a second one would add nothing and go unnoticed above
    assert_eq!(tokenometro::ingest::SCANS.load(Ordering::SeqCst), 1);
    assert_eq!(count_msgs(&app), 1);
    assert_eq!(maybe_ingest(&app, 20.0).unwrap(), 0);
    env.write("s.jsonl", &[rec("s1", ts, "m1"), rec("s1", ts, "m2")]);
    assert_eq!(maybe_ingest(&app, 20.0).unwrap(), 0);
    assert_eq!(count_msgs(&app), 1);
    assert_eq!(maybe_ingest(&app, 0.0).unwrap(), 1);
    assert_eq!(count_msgs(&app), 2);
}

// ---------------------------------------------------------------- SchemaCacheTest

#[test]
fn test_the_schema_is_checked_once_per_database_and_version() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    db::ENSURE_SCHEMA_CALLS.store(0, Ordering::SeqCst);
    for _ in 0..2 {
        drop(db::connect(&app).unwrap());
    }
    assert_eq!(db::ENSURE_SCHEMA_CALLS.load(Ordering::SeqCst), 1); // second connection: one PRAGMA schema_version, no DDL
                                                                   // another process changing the schema (any DDL moves schema_version) is noticed
    let raw = rusqlite::Connection::open(env.app_path("usage.db")).unwrap();
    raw.execute_batch("ALTER TABLE msgs ADD COLUMN extra TEXT")
        .unwrap();
    drop(raw);
    drop(db::connect(&app).unwrap());
    assert_eq!(db::ENSURE_SCHEMA_CALLS.load(Ordering::SeqCst), 2);
    // a database file that was deleted is created again
    for f in ["usage.db", "usage.db-wal", "usage.db-shm"] {
        std::fs::remove_file(env.app_path(f)).ok();
    }
    let con = db::connect(&app).unwrap();
    assert_eq!(db::ENSURE_SCHEMA_CALLS.load(Ordering::SeqCst), 3);
    assert!(db::q(
        &con,
        "SELECT name FROM sqlite_master WHERE type='table'",
        &[]
    )
    .unwrap()
    .iter()
    .any(|r| str_of(r, "name") == "msgs"));
}

// ---------------------------------------------------------------- ClaudeConfigDirTest

#[test]
fn test_defaults_include_dot_config_claude() {
    let _g = lock();
    let env = Env::new();
    let newer = paths::join(&env.home, ".config/claude");
    std::fs::create_dir_all(std::path::Path::new(&newer).join("projects")).unwrap();
    assert_eq!(
        paths::claude_dirs(&env.home),
        vec![newer, paths::join(&env.home, ".claude")]
    );
}

#[test]
fn test_env_list_replaces_defaults_and_skips_empty_folders() {
    let _g = lock();
    let env = Env::new();
    let tmp = env.tmp.path().to_string_lossy().into_owned();
    let a: String = paths::join(&tmp, "a");
    let b: String = paths::join(&tmp, "b");
    let empty: String = paths::join(&tmp, "empty");
    for d in [&a, &b] {
        std::fs::create_dir_all(std::path::Path::new(d).join("projects")).unwrap();
    }
    std::fs::create_dir_all(&empty).unwrap();
    std::env::set_var("CLAUDE_CONFIG_DIR", format!("{}, {} ,{}", a, empty, b));
    assert_eq!(paths::claude_dirs(&env.home), vec![a, b]);
}

fn wsl_root(env: &Env, users: &[&str]) -> String {
    let root = paths::join(&env.tmp.path().to_string_lossy(), "mnt");
    for u in users {
        std::fs::create_dir_all(paths::join(
            &root,
            &format!("c/Users/{}/.claude/projects", u),
        ))
        .unwrap();
    }
    std::fs::create_dir_all(paths::join(&root, "c/Users/Public")).unwrap();
    root
}

#[test]
fn test_wsl_also_reads_the_windows_folder() {
    let _g = lock();
    let env = Env::new();
    let root = wsl_root(&env, &["ana"]);
    std::env::set_var("WSL_DISTRO_NAME", "Ubuntu");
    let got = paths::windows_dirs_from_wsl(&env.home, &root);
    let expect = paths::join(
        &paths::join(&paths::join(&paths::join(&root, "c"), "Users"), "ana"),
        ".claude",
    );
    assert_eq!(got, vec![expect]);
}

#[test]
fn test_wsl_skips_windows_when_several_users_have_claude_or_not_in_wsl() {
    let _g = lock();
    let env = Env::new();
    let root = wsl_root(&env, &["ana", "luis"]);
    std::env::set_var("WSL_DISTRO_NAME", "Ubuntu");
    assert!(paths::windows_dirs_from_wsl(&env.home, &root).is_empty());
    std::env::remove_var("WSL_DISTRO_NAME");
    let root2 = wsl_root(&env, &["ana"]);
    assert!(paths::windows_dirs_from_wsl(&env.home, &root2).is_empty());
}

#[test]
fn test_ingest_reads_every_folder() {
    let _g = lock();
    let env = Env::new();
    let other_projects = paths::join(&env.tmp.path().to_string_lossy(), "other/projects");
    std::fs::create_dir_all(paths::join(&other_projects, "-work-other")).unwrap();
    let ts = Utc::now().format("%Y-%m-%dT%H:%M:%S.000Z").to_string();
    env.write("s.jsonl", &[rec_model("claude-opus-5-5", &ts, "m1")]);
    std::fs::write(
        paths::join(&paths::join(&other_projects, "-work-other"), "o.jsonl"),
        format!(
            "{}\n",
            record(
                "s2",
                &ts,
                "m2",
                "claude-opus-5-5",
                1_000_000,
                0,
                0,
                "/work/demo"
            )
        ),
    )
    .unwrap();
    std::env::set_var(
        "CLAUDE_CONFIG_DIR",
        format!(
            "{},{}",
            paths::join(&env.home, ".claude"),
            paths::join(&env.tmp.path().to_string_lossy(), "other")
        ),
    );
    let app = App::new();
    ingest(&app).unwrap();
    let con = db::connect(&app).unwrap();
    let r = db::q(&con, "SELECT COUNT(DISTINCT session) n FROM msgs", &[]).unwrap();
    assert_eq!(i_of(&r[0], "n"), 2);
}

// ---------------------------------------------------------------- ClientsFileTest

#[test]
fn test_notes_are_ignored_and_a_single_path_is_a_list() {
    let _g = lock();
    let env = Env::new();
    std::fs::write(
        env.app_path("clients.json"),
        r#"{"clients": {"_note": "x", "acme": "/work/acme", "beta": ["/work/beta", "/x"]}}"#,
    )
    .unwrap();
    let app = App::new();
    assert_eq!(
        app.clients,
        vec![
            ("acme".to_string(), vec!["/work/acme".to_string()]),
            (
                "beta".to_string(),
                vec!["/work/beta".to_string(), "/x".to_string()]
            ),
        ]
    );
}

// ---------------------------------------------------------------- SecretsTest

#[test]
fn test_masks() {
    let cases = [
        ("curl -u admin:hunter2 https://x", "hunter2"),
        ("git clone https://bob:s3cr3t@github.com/x", "s3cr3t"),
        ("curl -H \"Cookie: sid=abc123\" x", "abc123"),
        ("mysql -psecretpw db", "secretpw"),
        ("export API_KEY=sk-live-1234567890", "sk-live-1234567890"),
        (
            "curl -H 'Authorization: Bearer eyJhbGciOi.payload.sig'",
            "eyJhbGciOi",
        ),
        // M-51, M-52, B-182
        (
            r#"curl -d '{"user":"bob","password":"hunter2"}' x"#,
            "hunter2",
        ),
        (
            "export AWS_SECRET_ACCESS_KEY=wJalrXUt/K7MDENG/bPxRfi",
            "K7MDENG",
        ),
        ("DB_PASS=hunter2 ./run", "hunter2"),
        (
            "git clone https://ghp_abcdefghij1234567890@github.com/x/y",
            "ghp_abc",
        ),
        ("redis-cli -u redis://:hunter2@localhost:6379", "hunter2"),
        (
            "curl https://hooks.slack.com/services/T000/B000/abcdef",
            "abcdef",
        ),
        ("sshpass -p hunter2 ssh a@b", "hunter2"),
        ("docker login -u bob -p hunter2", "hunter2"),
        ("curl --user=admin:hunter2 https://x", "hunter2"),
        ("curl -H 'Authorization: token abc123def' x", "abc123def"),
        ("tool --password \"my secret words\"", "secret words"),
    ];
    for (cmd, secret) in cases {
        let got = input_head(&json!("Bash"), &json!({"command": cmd}));
        assert!(!got.contains(secret), "{} -> {}", cmd, got);
    }
    // B-183
    let got = input_head(&json!("mcp__x__login"), &json!({"password": "hunter2"}));
    assert!(!got.contains("hunter2"), "{got}");
    // what only looks like one stays: B-039, B-040 and plain words
    for cmd in [
        "pwd && git status",
        "git switch -c feature/x",
        "git checkout 123-add-the-new-login-page-for-admins",
        "tokenometro report --by client",
        "curl http://localhost:8080/a@b",
    ] {
        assert_eq!(input_head(&json!("Bash"), &json!({"command": cmd})), cmd);
    }
    assert_eq!(
        input_head(&json!("Bash"), &json!({"command": "ls -la"})),
        "ls -la"
    );
}

// ---------------------------------------------------------------- BranchAndFixedCostTest

#[test]
fn test_task_comes_from_the_branch_name() {
    for (branch, task) in [
        ("feature/7067", Some("7067")),
        ("fix/ABC-123-login", Some("ABC-123")),
        ("task/18499-ui", Some("18499")),
        ("main", None),
        ("feature/v2", None),
        ("release/1.10", None),
        ("", None),
    ] {
        assert_eq!(task_of(branch), task.map(|s| s.to_string()), "{}", branch);
    }
}

fn turn_n(
    sid: &str,
    mid: &str,
    cwd: &str,
    branch: Option<&str>,
    ctx: i64,
    minutes_ago: i64,
    tools: &[(&str, Value)],
) -> String {
    turn(sid, mid, cwd, branch, ctx, minutes_ago, tools)
}

fn ts_now_z() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%S.000Z").to_string()
}

fn branches_map(app: &App) -> std::collections::HashMap<String, Obj> {
    let r = data(app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    r["branches"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x.as_object())
        .filter(|x| !x.contains_key("none"))
        .map(|x| {
            let t = x
                .get("task")
                .filter(|v| py_truthy(v))
                .map(py_str_value)
                .unwrap_or_else(|| str_of(x, "branch"));
            (t, x.clone())
        })
        .collect()
}

#[test]
fn test_a_task_spans_repos_and_other_branches_keep_their_name() {
    let _g = lock();
    let env = Env::new();
    env.write(
        "a.jsonl",
        &[
            turn_n(
                "s1",
                "m1",
                "/work/front",
                Some("feature/7067"),
                40_000,
                0,
                &[],
            ),
            turn_n(
                "s2",
                "m2",
                "/work/back",
                Some("feature/7067"),
                40_000,
                1,
                &[],
            ),
            turn_n("s3", "m3", "/work/front", Some("main"), 40_000, 2, &[]),
            turn_n("s4", "m4", "/work/nogit", None, 40_000, 3, &[]),
        ],
    );
    let app = App::new();
    ingest(&app).unwrap();
    let rows = branches_map(&app);
    let keys: HashSet<String> = rows.keys().cloned().collect();
    assert_eq!(
        keys,
        HashSet::from(["7067".to_string(), "main".to_string()])
    );
    assert_eq!(rows["7067"]["repos"], json!(["back", "front"]));
    assert_eq!(rows["7067"]["sessions"], 2);
}

#[test]
fn test_branch_comes_from_git_commands_outside_a_repo() {
    let f = |cmds: &[&str]| -> (Option<String>, HashSet<String>) {
        let v: Vec<String> = cmds.iter().map(|s| s.to_string()).collect();
        branches_from_commands(&v)
    };
    let set = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<HashSet<_>>();
    assert_eq!(
        f(&["cd /w/front && git fetch -q && git switch -c feature/7118 origin/develop"]),
        (Some("feature/7118".into()), set(&["front"]))
    );
    assert_eq!(
        f(&["git -C api-docs switch -q -c feature/7067 origin/develop --no-track"]),
        (Some("feature/7067".into()), set(&["api-docs"]))
    );
    assert_eq!(
        f(&["git push -u origin HEAD:feature/7174"]).0,
        Some("feature/7174".into())
    );
    assert_eq!(
        f(&["git branch -m feature/7144 feature/7174"]).0,
        Some("feature/7174".into())
    );
    assert_eq!(
        f(&[
            "git show origin/feature/7067:a.txt",
            "git switch develop",
            "git checkout -- a.py"
        ]),
        (None, set(&[]))
    );
    assert_eq!(
        f(&[
            "git push -u origin",
            "git checkout -q package-lock.json",
            "git checkout 29683599d7",
            "git checkout --theirs apps/web/src/routes.ts",
            "git checkout src/app.ts"
        ]),
        (None, set(&[]))
    );
    assert_eq!(
        f(&["git checkout feature/7067"]).0,
        Some("feature/7067".into())
    );
    assert_eq!(
        f(&["git checkout feature/7067", "git checkout -b fix-login"]).0,
        Some("fix-login".into())
    );
    assert_eq!(
        f(&[
            "git checkout apps/web/src",
            "git checkout docker/Dockerfile",
            "git push origin v1.2.0",
            "git commit -m \"fix: git checkout feature/old\"",
            "git push origin refs/tags/v2"
        ]),
        (None, set(&[]))
    );
    assert_eq!(
        f(&["git checkout -qb feature/7067"]).0,
        Some("feature/7067".into())
    );
    assert_eq!(
        f(&["git switch -t origin/feature/7067"]).0,
        Some("feature/7067".into())
    );
    assert_eq!(
        f(&["git worktree add -b feature/12 ../wt origin/develop"]).0,
        Some("feature/12".into())
    );
    assert_eq!(
        f(&["git switch -c feature/1", "git push origin feature/2"]).0,
        Some("feature/1".into())
    );
    assert_eq!(
        f(&[
            "cd \"../my repo\" && git switch -c feature/7",
            "cd .. && git switch feature/7"
        ]),
        (Some("feature/7".into()), set(&["my repo"]))
    );
    assert_eq!(
        f(&["git switch -c feature/8"]),
        (Some("feature/8".into()), set(&[]))
    );
    assert_eq!(
        f(&[
            "git switch feature/1",
            "git push origin feature/2",
            "git push origin feature/2"
        ])
        .0,
        Some("feature/2".into())
    );
}

#[test]
fn test_sessions_outside_a_repo_join_their_task() {
    let _g = lock();
    let env = Env::new();
    let bash = |c: &str| vec![("Bash".to_string(), json!({"command": c}))];
    let t = |c: &str| -> Vec<(&str, Value)> {
        bash(c)
            .into_iter()
            .map(|(k, v)| (Box::leak(k.into_boxed_str()) as &str, v))
            .collect()
    };
    env.write(
        "a.jsonl",
        &[
            turn_n(
                "s1",
                "m1",
                "/work/front",
                Some("feature/7067"),
                40_000,
                0,
                &[],
            ),
            turn_n(
                "s2",
                "m2",
                "/work",
                None,
                40_000,
                1,
                &t("cd /work/back && git switch -c feature/7067 origin/develop"),
            ),
            turn_n(
                "s3",
                "m3",
                "/work",
                None,
                40_000,
                2,
                &t("git -C /work/x push origin feature/9001"),
            ),
            turn_n("s4", "m4", "/work", None, 40_000, 3, &t("git status")),
        ],
    );
    let app = App::new();
    ingest(&app).unwrap();
    let rows = branches_map(&app);
    let keys: HashSet<String> = rows.keys().cloned().collect();
    assert_eq!(
        keys,
        HashSet::from(["7067".to_string(), "9001".to_string()])
    );
    assert_eq!(rows["7067"]["repos"], json!(["back", "front"]));
    assert_eq!(rows["7067"]["sessions"], 2);
    assert_eq!(rows["9001"]["repos"], json!(["x"]));
}

#[test]
fn test_a_session_with_a_logged_branch_is_not_counted_twice() {
    let _g = lock();
    let env = Env::new();
    let cmd: &'static str = "git switch -c feature/500 origin/develop";
    env.write(
        "a.jsonl",
        &[
            turn_n(
                "s1",
                "m1",
                "/work",
                None,
                40_000,
                0,
                &[("Bash", json!({"command": cmd}))],
            ),
            turn_n(
                "s1",
                "m2",
                "/work/front",
                Some("feature/600"),
                40_000,
                1,
                &[],
            ),
        ],
    );
    let app = App::new();
    ingest(&app).unwrap();
    let r = data(&app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    let tasks: Vec<Value> = r["branches"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x.get("none").is_none())
        .map(|x| x["task"].clone())
        .collect();
    assert_eq!(tasks, vec![json!("600")]);
}

#[test]
fn test_git_commands_keep_a_longer_head() {
    let cmd = format!(
        "cd /{}repo && git fetch -q && git switch -c feature/7118 origin/develop",
        "a".repeat(200)
    );
    assert!(input_head(&json!("Bash"), &json!({"command": cmd})).contains("feature/7118"));
    assert_eq!(
        input_head(
            &json!("Bash"),
            &json!({"command": format!("echo {}", "x".repeat(300))})
        )
        .chars()
        .count(),
        160
    );
}

#[test]
fn test_fixed_cost_parts_ignore_subagents_and_deferred_tools() {
    let _g = lock();
    let env = Env::new();
    env.write(
        "s1.jsonl",
        &[
            shape("s1", Some("docs"), 3, 8_000),
            turn_n("s1", "m1", "/work/front", None, 40_000, 0, &[]),
        ],
    );
    let sub = std::path::Path::new(&env.proj())
        .join("s1")
        .join("subagents");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(
        sub.join("agent-x.jsonl"),
        format!("{}\n", shape("s1", None, 0, 10)),
    )
    .unwrap();
    let app = App::new();
    ingest(&app).unwrap();
    let r = data(&app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    let fx = r["fixed"].as_object().unwrap();
    let parts: std::collections::HashMap<String, i64> = fx["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p.as_object())
        .map(|p| (str_of(p, "k"), i_of(p, "tokens")))
        .collect();
    assert_eq!(parts["system"], 3_200);
    assert!(parts.contains_key("mcp:docs"));
    assert!(!parts.contains_key("mcp:later"));
    assert_eq!(fx["deferred"], 3);
    assert_eq!(fx["servers"]["docs"]["sessions"], 1);
}

#[test]
fn test_fixed_cost_is_the_smallest_context_read_on_every_turn() {
    let _g = lock();
    let env = Env::new();
    // the first reply writes the whole context to the cache, the later ones read it
    let cached = |mid: &str, ctx: i64, minutes: i64, field: &str| {
        let mut d: Value =
            serde_json::from_str(&turn_n("s1", mid, "/work/front", None, ctx, minutes, &[]))
                .unwrap();
        let usage = d["message"]["usage"].as_object_mut().unwrap();
        usage.insert("input_tokens".into(), json!(0));
        usage.insert(field.into(), json!(ctx));
        d.to_string()
    };
    env.write(
        "s1.jsonl",
        &[
            cached("m1", 50_000, 3, "cache_creation_input_tokens"),
            cached("m2", 30_000, 2, "cache_read_input_tokens"),
            cached("m3", 90_000, 1, "cache_read_input_tokens"),
        ],
    );
    let app = App::new();
    ingest(&app).unwrap();
    let p = load_prices(&app.paths)["claude-opus-5-5"]
        .as_object()
        .unwrap()
        .clone();
    let r = data(&app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    let fx = r["fixed"].as_object().unwrap();
    assert_eq!(i_of(fx, "base"), 30_000);
    // M-39: one write and two reads, not one write and three reads
    let expect = 30_000.0 * (2.0 * f_of(&p, "cache_read") + f_of(&p, "cache_write_5m")) / 1e6;
    assert!((f_of(fx, "cost") - expect).abs() < 1e-6, "{fx:?}");
}

#[test]
fn test_fixed_cost_parts_sort_by_rounded_tokens_keeping_insertion_order() {
    let _g = lock();
    let env = Env::new();
    // t3-code: 59 bytes / 2.5 = 23.6 -> 24 tokens; terminal: 61 bytes / 2.5 = 24.4 -> 24 tokens.
    // Python sorts by the rounded token count with a stable sort, so t3-code stays first even though its raw value is smaller.
    let shape = json!({
        "type": "api-request-shape", "sessionId": "s1", "timestamp": now_ts(0),
        "shape": {"system": [], "tools": [
            {"name": "mcp__t3-code__a", "description": "d".repeat(13)},
            {"name": "mcp__terminal__a", "description": "d".repeat(14)}
        ]}
    })
    .to_string();
    env.write(
        "s1.jsonl",
        &[
            shape,
            // small enough for both to be over the 2% that gets a line of its own
            turn_n("s1", "m1", "/work/front", None, 1_000, 0, &[]),
        ],
    );
    let app = App::new();
    ingest(&app).unwrap();
    let r = data(&app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    let parts = r["fixed"]["parts"].as_array().unwrap();
    let names: Vec<String> = parts
        .iter()
        .filter_map(|p| p.as_object())
        .map(|p| str_of(p, "k"))
        .collect();
    let pos = |name: &str| names.iter().position(|n| n == name).unwrap();
    assert!(pos("mcp:t3-code") < pos("mcp:terminal"), "{:?}", names);
    for p in parts {
        let p = p.as_object().unwrap();
        if ["mcp:t3-code", "mcp:terminal"].contains(&str_of(p, "k").as_str()) {
            assert_eq!(i_of(p, "tokens"), 24);
        }
    }
}

#[test]
fn test_heavy_unused_mcp_server_is_recommended() {
    let _g = lock();
    let env = Env::new();
    let mut lines = Vec::new();
    for i in 0..4 {
        lines.push(shape(&format!("s{}", i), Some("docs"), 0, 8_000));
        lines.push(turn_n(
            &format!("s{}", i),
            &format!("m{}", i),
            "/work/front",
            None,
            40_000,
            i,
            &[],
        ));
    }
    env.write("a.jsonl", &lines);
    let app = App::new();
    ingest(&app).unwrap();
    let r = data(&app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    assert!(r["recs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["id"].as_str().is_some_and(|i| i.starts_with("mcp-"))));
    env.write(
        "b.jsonl",
        &(0..2)
            .map(|i| {
                turn_n(
                    &format!("s{}", i),
                    &format!("u{}", i),
                    "/work/front",
                    None,
                    40_000,
                    10 + i,
                    &[("mcp__docs__a", json!({}))],
                )
            })
            .collect::<Vec<_>>(),
    );
    ingest(&app).unwrap();
    let r = data(&app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    assert!(!r["recs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["id"].as_str().is_some_and(|i| i.starts_with("mcp-"))));
}

#[test]
fn test_startup_records_keep_names_and_sizes_but_not_the_text() {
    let _g = lock();
    let env = Env::new();
    let instructions =
        |typ: &str, text: &str| json!({"path": "/h/x.md", "type": typ, "content": text});
    let at_start = [
        // a description can bring its own bullets
        json!({"type": "skill_listing", "names": ["pdf", "pdf-forms", "publish"],
               "content": "- pdf: SECRET\n- pdf too\n- pdf-forms\n- publish (push): SECRET"}),
        agent_listing(&[("Explore", 100), ("team:qa", 200)], &["Explore"]),
        json!({"type": "deferred_tools_delta",
               "addedLines": ["WebFetch", "mcp__docs__search", "mcp__docs__get"]}),
        json!({"type": "mcp_instructions_delta",
               "addedNames": ["docs", "plugin:git hub:x"], "addedBlocks": ["SECRET", "## SECRET"]}),
        json!({"type": "instructions", "files": [
            instructions("User", "SECRET"), instructions("User", "SECRET 1"),
            instructions("Project", "SECRET 22"), instructions("AutoMem", "SECRET 333"),
            {"path": r"C:\h\.claude\rules\go.md", "type": "User", "content": "SECRET 4444"},
            {"path": "/work/demo/.claude/rules/api/go.md", "type": "Project", "content": "SECRET"}]}),
        json!({"type": "hook_additional_context", "hookEvent": "SessionStart",
               "content": ["SECRET", "12345"]}),
        json!({"type": "hook_additional_context", "hookEvent": "UserPromptSubmit",
               "content": ["SECRET"]}),
    ];
    let mut lines: Vec<String> = at_start.map(|a| attachment("s1", 5, a)).to_vec();
    lines.push(turn_n("s1", "m1", "/work/demo", None, 40_000, 4, &[]));
    env.write("s1.jsonl", &lines);
    let app = App::new();
    ingest(&app).unwrap();
    assert_eq!(
        rows(
            &app,
            "SELECT kind, src, chars, names FROM startup ORDER BY kind"
        ),
        json!([
            ["agents", "claude", 300, r#"{"team:qa":200}"#],
            ["claude_md", "claude", 14, null],
            ["hooks", "claude", 11, null],
            [
                "mcp_text",
                "claude",
                15,
                r#"{"mcp:docs":6,"mcp:plugin_git_hub_x":9}"#
            ],
            ["memory", "claude", 10, null],
            ["project_md", "claude", 9, null],
            ["rules", "claude", 17, null],
            [
                "skills",
                "claude",
                61,
                r#"{"pdf":24,"pdf-forms":12,"publish (push)":25}"#
            ],
            ["tool_names", "claude", 42, r#"{"builtin":9,"mcp:docs":33}"#],
        ])
    );
}

#[test]
fn test_startup_records_after_the_first_answer_do_not_count() {
    let _g = lock();
    let env = Env::new();
    let mut aside: Value =
        serde_json::from_str(&attachment("s1", 11, agent_listing(&[("qa", 700)], &[]))).unwrap();
    aside["isSidechain"] = json!(true);
    env.write(
        "s1.jsonl",
        &[
            aside.to_string(),
            attachment("s1", 10, skill_listing(&[("pdf", 100)])),
            turn_n("s1", "m1", "/work/demo", None, 40_000, 9, &[]),
            // Claude Code repeats them after compacting or resuming
            attachment("s1", 8, skill_listing(&[("pdf", 5_000)])),
            attachment("s1", 8, agent_listing(&[("qa", 900)], &[])),
        ],
    );
    env.write_at(
        "-work-demo/s1/subagents/agent-x.jsonl",
        format!(
            "{}\n",
            attachment("s1", 10, agent_listing(&[("qa", 800)], &[]))
        )
        .as_bytes(),
    );
    let app = App::new();
    ingest(&app).unwrap();
    let kept = || rows(&app, "SELECT kind, chars FROM startup");
    assert_eq!(kept(), json!([["skills", 100]]));
    db::exec(
        &db::connect(&app).unwrap(),
        "UPDATE files SET offset=0",
        &[],
    )
    .unwrap();
    ingest(&app).unwrap();
    assert_eq!(kept(), json!([["skills", 100]]));
}

#[test]
fn test_tools_loaded_later_are_not_part_of_the_start() {
    let _g = lock();
    let env = Env::new();
    let mut first: Value = serde_json::from_str(&shape("s1", None, 0, 1_000)).unwrap();
    first["timestamp"] = json!(now_ts(5));
    env.write(
        "s1.jsonl",
        &[
            first.to_string(),
            turn_n("s1", "m1", "/work/demo", None, 40_000, 4, &[]),
            // a tool search adds the definitions of what it finds
            shape("s1", Some("docs"), 0, 1_000),
        ],
    );
    let app = App::new();
    ingest(&app).unwrap();
    let kept = || rows(&app, "SELECT ts, parts LIKE '%docs%' FROM shapes");
    let start = json!([[first["timestamp"], 0]]);
    assert_eq!(kept(), start);
    // before, the last one was the one that stayed
    db::connect(&app)
        .unwrap()
        .execute_batch(&format!(
            r#"UPDATE shapes SET ts='{}', parts='{{"mcp:docs":1}}'; UPDATE files SET offset=0;"#,
            now_ts(0)
        ))
        .unwrap();
    ingest(&app).unwrap();
    assert_eq!(kept(), start);
}

#[test]
fn test_every_use_of_a_skill_or_an_agent_is_remembered() {
    let _g = lock();
    let env = Env::new();
    let tools = [
        ("Skill", json!({"skill": "team:ship", "args": "now"})),
        (
            "Agent",
            json!({"subagent_type": "qa", "description": "look"}),
        ),
        (
            "Task",
            json!({"subagent_type": "Explore", "prompt": "find"}),
        ),
        ("Agent", json!({"description": "no type"})),
    ];
    let typed = json!({"type": "user", "uuid": "u1", "sessionId": "s1", "timestamp": now_ts(3), "cwd": "/work/demo",
        "message": {"role": "user", "content":
            "<command-message>caveman is running</command-message>\n<command-name>/caveman</command-name>"}});
    env.write(
        "s1.jsonl",
        &[
            turn_n("s1", "m1", "/work/demo", None, 40_000, 4, &tools),
            typed.to_string(),
        ],
    );
    // a workflow starts its agents without the Agent tool: only their own file says the type
    let own = "-work-demo/s1/subagents/workflows/w1/agent-x";
    env.write_at(
        &format!("{own}.jsonl"),
        subagent("s1", "m2", "x", 2, 9).as_bytes(),
    );
    env.write_at(&format!("{own}.meta.json"), br#"{"agentType": "reviewer"}"#);
    let app = App::new();
    ingest(&app).unwrap();
    assert_eq!(
        rows(&app, "SELECT src, kind, name FROM used ORDER BY kind, name"),
        json!([
            ["claude", "agents", "Explore"],
            ["claude", "agents", "qa"],
            ["claude", "agents", "reviewer"],
            ["claude", "skills", "caveman"],
            ["claude", "skills", "team:ship"],
        ])
    );
}

#[test]
fn test_old_database_keeps_the_uses_whose_transcript_is_gone() {
    let _g = lock();
    let _env = Env::new();
    let app = App::new();
    let con = db::connect(&app).unwrap();
    con.execute_batch(
        r#"DROP TABLE startup; DROP TABLE used;
         INSERT INTO tools(id, name, input_head) VALUES('t1', 'Skill', 'pdf'), ('t2', 'Bash', 'ls'), ('t3', 'Skill', '');
         INSERT INTO agents VALUES('x', 's0', '{"agentType":"qa"}'), ('y', 's0', '{}'), ('z', 's0', 'broken');
         INSERT INTO files(path, offset, size) VALUES('x.jsonl', 500, 500);"#,
    )
    .unwrap();
    db::_ensure_schema(&con).unwrap();
    assert_eq!(
        rows(&app, "SELECT src, kind, name FROM used ORDER BY kind"),
        json!([["claude", "agents", "qa"], ["claude", "skills", "pdf"]])
    );
    assert_eq!(rows(&app, "SELECT offset FROM files"), json!([[0]]));
}

fn fixed_parts(app: &App) -> (Obj, std::collections::HashMap<String, i64>) {
    let r = data(app, &Ctx::new(), 7, ALL, &app.cut_default()).unwrap();
    let fx = r["fixed"].as_object().unwrap().clone();
    let parts = fx["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p.as_object())
        .map(|p| (str_of(p, "k"), i_of(p, "tokens")))
        .collect();
    (fx, parts)
}

/// A session that logs what it loads: 7,000 tokens of lists, instructions and hooks.
fn listed_session(sid: &str, ctx: i64) -> Vec<String> {
    let file = |typ: &str, size: usize| json!({"type": typ, "content": "i".repeat(size)});
    let mut lines: Vec<String> = [
        skill_listing(&[("pdf", 2_000), ("ship", 2_999)]),
        agent_listing(&[("Explore", 500), ("qa", 2_000)], &["Explore"]),
        json!({"type": "instructions", "files":
            [file("User", 5_000), file("Project", 2_500), file("AutoMem", 1_250),
             {"path": "/h/.claude/rules/go.md", "type": "User", "content": "r".repeat(500)}]}),
        json!({"type": "hook_additional_context", "hookEvent": "SessionStart",
               "content": ["h".repeat(750)]}),
        json!({"type": "mcp_instructions_delta", "addedNames": ["docs"],
               "addedBlocks": ["m".repeat(987)]}),
        json!({"type": "deferred_tools_delta", "addedLines": ["mcp__docs__x", "WebFetch"]}),
    ]
    .map(|a| attachment(sid, 5, a))
    .to_vec();
    lines.push(shape(sid, Some("docs"), 3, 8_000));
    lines.push(turn_n(
        sid,
        &format!("m-{sid}"),
        "/work/front",
        None,
        ctx,
        4,
        &[],
    ));
    lines
}

#[test]
fn test_fixed_cost_tells_apart_what_a_session_loads() {
    let _g = lock();
    let env = Env::new();
    // the log says what that session carried; the file on disk may have changed since
    std::fs::write(
        std::path::Path::new(&env.home).join(".claude/CLAUDE.md"),
        "x".repeat(50_000),
    )
    .unwrap();
    env.write("s1.jsonl", &listed_session("s1", 40_000));
    let app = App::new();
    ingest(&app).unwrap();
    let (fx, parts) = fixed_parts(&app);
    for (k, tokens) in [
        ("system", 3_200),
        ("skills", 2_000),
        ("agents", 1_000),
        ("claude_md", 2_000),
        ("project_md", 1_000),
        ("rules", 200),
        ("memory", 500),
        ("hooks", 300),
    ] {
        assert_eq!(parts.get(k), Some(&tokens), "{k}: {parts:?}");
    }
    // a server weighs its definitions, its instructions and the names of what it leaves on demand
    let docs = i_of(fx["servers"]["docs"].as_object().unwrap(), "tokens");
    assert!((parts["mcp:docs"] - docs - 400).abs() <= 1, "{parts:?}");
    assert!(!parts.contains_key("rest"), "{parts:?}");
    let sum: i64 = parts.values().sum();
    assert!((sum - 40_000).abs() <= 5, "{sum} {parts:?}");
    assert!(parts["first"] > 0);
    assert_eq!(fx["listed"], 1);
}

#[test]
fn test_fixed_cost_parts_never_add_up_to_more_than_the_base() {
    let _g = lock();
    let env = Env::new();
    env.write("s1.jsonl", &listed_session("s1", 10_000));
    let app = App::new();
    ingest(&app).unwrap();
    let (fx, parts) = fixed_parts(&app);
    assert_eq!(fx["base"], 10_000);
    let sum: i64 = parts.values().sum();
    assert!((sum - 10_000).abs() <= 5, "{sum} {parts:?}");
    assert!(!parts.contains_key("first"), "{parts:?}");
}

#[test]
fn test_fixed_cost_parts_come_from_the_sessions_that_log_them_all() {
    let _g = lock();
    let env = Env::new();
    env.write("new.jsonl", &listed_session("new", 40_000));
    env.write(
        "old.jsonl",
        &[
            shape("old", Some("docs"), 0, 8_000),
            turn_n("old", "m-old", "/work/front", None, 40_000, 3, &[]),
        ],
    );
    let app = App::new();
    ingest(&app).unwrap();
    let (fx, parts) = fixed_parts(&app);
    assert_eq!(
        (&fx["measured"], &fx["listed"]),
        (&json!(2), &json!(1)),
        "{fx:?}"
    );
    assert_eq!(parts["skills"], 2_000);
    assert!(!parts.contains_key("rest"), "{parts:?}");
}

#[test]
fn test_fixed_cost_puts_small_servers_together() {
    let _g = lock();
    let env = Env::new();
    let session = |sid: &str, tools: &[&str]| {
        env.write(
            &format!("{sid}.jsonl"),
            &[
                attachment(
                    sid,
                    5,
                    json!({"type": "deferred_tools_delta", "addedLines": tools}),
                ),
                shape(sid, Some("docs"), 0, 8_000),
                turn_n(
                    sid,
                    &format!("m-{sid}"),
                    "/work/front",
                    None,
                    40_000,
                    4,
                    &[],
                ),
            ],
        );
        let app = App::new();
        ingest(&app).unwrap();
        let mut servers: Vec<String> = fixed_parts(&app).1.into_keys().collect();
        servers.retain(|k| k.starts_with("mcp"));
        servers.sort();
        servers
    };
    let long = format!("mcp__one__{}", "x".repeat(400));
    assert_eq!(session("s1", &[&long]), ["mcp:docs", "mcp:one"]);
    let other = format!("mcp__two__{}", "x".repeat(400));
    assert_eq!(session("s1b", &[&long, &other]), ["mcp:docs", "mcp_rest"]);
}

#[test]
fn test_old_database_gets_the_branch_and_reads_history_again() {
    let _g = lock();
    let env = Env::new();
    let con = rusqlite::Connection::open(env.app_path("usage.db")).unwrap();
    con.execute_batch(
        "CREATE TABLE files(path TEXT PRIMARY KEY, offset INTEGER, size INTEGER);
         CREATE TABLE msgs(id TEXT PRIMARY KEY, ts TEXT, day TEXT, hour INTEGER, session TEXT, project TEXT, client TEXT,
           model TEXT, sidechain INTEGER, agent TEXT, inp INTEGER, cw5 INTEGER, cw1h INTEGER, cr INTEGER, out INTEGER,
           think INTEGER, web INTEGER);
         INSERT INTO files VALUES('x.jsonl', 500, 500);",
    )
    .unwrap();
    drop(con);
    let app = App::new();
    let con = db::connect(&app).unwrap();
    let cols: Vec<String> = db::q(&con, "PRAGMA table_info(msgs)", &[])
        .unwrap()
        .iter()
        .map(|r| str_of(r, "name"))
        .collect();
    assert!(cols.contains(&"branch".to_string()));
    assert_eq!(
        i_of(
            &db::q(&con, "SELECT offset FROM files", &[]).unwrap()[0],
            "offset"
        ),
        0
    );
    let _ = ts_now_z();
    let _ = cost_terms(&load_prices(&app.paths));
    let _ = fixed_cost;
}
