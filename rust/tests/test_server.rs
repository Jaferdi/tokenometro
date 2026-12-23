mod support;

use chrono::Duration;
use serde_json::{json, Value};
use support::*;
use tokenometro::config::{App, Ctx, ALL, OTHERS};
use tokenometro::data::{data, longest_streak, session_detail, year, year_card};
use tokenometro::ingest::ingest;
use tokenometro::install;
use tokenometro::paths;
use tokenometro::pyfmt::*;
use tokenometro::reports;
use tokenometro::start;
use tokenometro::timeutil::{add_days, parse_date, today_local};

// ---------------------------------------------------------------- DemoAndServerTest

fn demo_setup() -> (Env, App) {
    let env = Env::new();
    std::fs::write(
        env.app_path("clients.json"),
        r#"{"clients": {"acme": ["/code/acme/"], "blue-harbor": ["/code/blue-harbor/"]}}"#,
    )
    .unwrap();
    let app = App::new();
    let mut lines = Vec::new();
    for i in 0..12 {
        let sid = format!("demo-session-{:02}", i);
        let cwd = if i % 2 == 0 {
            "/code/acme/checkout-api"
        } else {
            "/code/blue-harbor/mobile-app"
        };
        lines.push(shape(&sid, None, 0, 8_000));
        lines.push(turn(
            &sid,
            &format!("m{:02}", i),
            cwd,
            Some("feature/PAY-142-refunds"),
            40_000,
            i,
            &[],
        ));
    }
    env.write("demo.jsonl", &lines);
    ingest(&app).unwrap();
    (env, app)
}

#[test]
fn test_data_has_every_section() {
    let _g = lock();
    let (env, app) = demo_setup();
    let mut ctx = Ctx::new();
    for lang in ["en", "es"] {
        ctx.set_lang(lang, &app);
        let r = data(&app, &ctx, 30, ALL, &app.cut_default()).unwrap();
        for k in [
            "kpi_today",
            "kpi_range",
            "sessions",
            "models",
            "clients",
            "recs",
            "compare",
            "plan",
            "live",
        ] {
            assert!(r.contains_key(k), "{}", k);
        }
        assert!(r["sessions"].as_array().unwrap().len() > 10);
        for c in r["clients"].as_array().unwrap() {
            let cl = c["client"].as_str().unwrap_or("");
            assert!(["acme", "blue-harbor", "otros"].contains(&cl), "{}", cl);
        }
        let _ = dumps_ascii(&Value::Object(r));
    }
    let _ = env;
}

#[test]
fn test_empty_client_does_not_break() {
    let _g = lock();
    let (_env, app) = demo_setup();
    let r = data(&app, &Ctx::new(), 7, "nobody", &app.cut_default()).unwrap();
    assert!(r["sessions"].as_array().unwrap().is_empty());
}

#[test]
fn test_demo_has_branches_and_fixed_cost() {
    let _g = lock();
    let (_env, app) = demo_setup();
    let r = data(&app, &Ctx::new(), 30, ALL, &app.cut_default()).unwrap();
    assert!(r["branches"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["task"] == "PAY-142"));
    assert!(r["fixed"]["measured"].as_i64().unwrap() > 10);
}

#[test]
fn test_weekly_digest_is_written_once() {
    let _g = lock();
    let (_env, app) = demo_setup();
    let today = tokenometro::timeutil::today_local();
    let monday = today - Duration::days(tokenometro::timeutil::weekday_mon0(today));
    let path = reports::write_digest(&app, Some(monday)).unwrap();
    let base = std::path::Path::new(&path)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(base.starts_with("tokenometro-week-"), "{}", base);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("# Tokenometro"));
    assert!(text.contains("PAY-"));
    std::fs::write(&path, "kept").unwrap();
    reports::write_digest(&app, Some(monday)).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept");
}

#[test]
fn test_session_detail() {
    let _g = lock();
    let (_env, app) = demo_setup();
    let r = data(&app, &Ctx::new(), 30, ALL, &app.cut_default()).unwrap();
    let sid = str_of(
        r["sessions"].as_array().unwrap()[0].as_object().unwrap(),
        "session",
    );
    let d = session_detail(&app, &sid).unwrap();
    assert!(!d["by_model"].as_array().unwrap().is_empty());
}

#[test]
fn test_http_rejects_foreign_host() {
    let _g = lock();
    let (_env, _app) = demo_setup();
    let srv = ServerGuard::start();
    let port = srv.port;
    let (st, _, _) = http(port, "GET", "/api/clients", &[], b"");
    assert_eq!(st, 200);
    let host = format!("evil.example:{}", port);
    let (st, _, _) = http(port, "GET", "/api/data", &[("Host", &host)], b"");
    assert_eq!(st, 403);
}

fn year_days(y: &Obj) -> Vec<String> {
    y["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["day"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn test_year_keeps_365_days_across_leap_day_and_clock_changes() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    // one message at noon UTC every day from 2027-02-01 to 2028-04-30: a leap day and three clock changes
    let start = parse_date("2027-02-01").unwrap();
    let lines: Vec<String> = (0..455)
        .map(|i| {
            let ts = add_days(start, i).format("%Y-%m-%dT12:00:00.000Z");
            rec("year-session", &ts.to_string(), &format!("y{:03}", i))
        })
        .collect();
    env.write("year.jsonl", &lines);
    ingest(&app).unwrap();
    let today = parse_date("2028-04-15").unwrap();
    let y = year(&app, &Ctx::new(), ALL, today).unwrap();
    let expected: Vec<String> = (0..365)
        .map(|i| add_days(today, i - 364).format("%Y-%m-%d").to_string())
        .collect();
    assert_eq!(year_days(&y), expected);
    assert!(expected.contains(&"2028-02-29".to_string()));
    assert_eq!(y["from"], "2027-04-17");
    assert_eq!(y["to"], "2028-04-15");
    assert_eq!(y["first"], "2027-02-01");
}

#[test]
fn test_year_agrees_with_the_dashboard_and_filters_by_client() {
    let _g = lock();
    let (env, app) = demo_setup();
    let old: Vec<String> = [3, 6, 7, 40]
        .iter()
        .map(|d| rec("older-session", &now_ts(d * 1440), &format!("old{}", d)))
        .collect();
    env.write("older.jsonl", &old);
    ingest(&app).unwrap();
    let ctx = Ctx::new();
    let since = add_days(today_local(), -6).format("%Y-%m-%d").to_string();
    let total = |y: &Obj, k: &str, from: &str| -> f64 {
        y["days"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["day"].as_str().unwrap() >= from)
            .map(|d| d[k].as_f64().unwrap())
            .sum()
    };
    let mut whole = 0.0;
    for client in ["acme", "blue-harbor", OTHERS] {
        let y = year(&app, &ctx, client, today_local()).unwrap();
        let kpi = data(&app, &ctx, 7, client, &app.cut_default()).unwrap()["kpi_range"].clone();
        assert!(total(&y, "cost", &since) > 0.0, "{}", client);
        for k in ["cost", "tokens"] {
            let (a, b) = (total(&y, k, &since), kpi[k].as_f64().unwrap());
            assert!((a - b).abs() < 1e-6, "{} {}: {} != {}", client, k, a, b);
        }
        whole += total(&y, "cost", "");
    }
    let y = year(&app, &ctx, ALL, today_local()).unwrap();
    assert!((total(&y, "cost", "") - whole).abs() < 1e-6);
    assert!(total(&y, "cost", "") > total(&y, "cost", &since));
}

#[test]
fn test_http_year() {
    let _g = lock();
    let (_env, _app) = demo_setup();
    let srv = ServerGuard::start();
    let port = srv.port;
    let get = |path: &str| -> Value {
        let (st, _, body) = http(port, "GET", path, &[], b"");
        assert_eq!(st, 200, "{}", path);
        serde_json::from_slice(&body).unwrap()
    };
    let all = get("/api/year");
    let acme = get("/api/year?client=acme&cur=usd");
    assert_eq!(acme["currency"]["code"], "USD");
    assert_ne!(all["days"], acme["days"]);
    // an unknown client falls back to everything, as in /api/data, and never reaches the SQL text
    assert_eq!(
        get("/api/year?client=x%27%20OR%201=1--")["days"],
        all["days"]
    );
    // costs stay in dollars whatever the currency: the page converts them with the rate, as in /api/data
    let eur = get("/api/year?cur=eur");
    assert_eq!(eur["currency"], get("/api/data?cur=eur")["currency"]);
    assert_eq!(eur["days"], all["days"]);
    let host = format!("evil.example:{}", port);
    let (st, _, _) = http(port, "GET", "/api/year", &[("Host", &host)], b"");
    assert_eq!(st, 403);
}

#[test]
fn test_http_year_without_data() {
    let _g = lock();
    let _env = Env::new();
    let srv = ServerGuard::start();
    let (st, _, body) = http(srv.port, "GET", "/api/year", &[], b"");
    assert_eq!(st, 200);
    let y: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(y["days"], json!([]));
    assert_eq!(y["first"], Value::Null);
}

#[test]
fn test_longest_streak() {
    let streak = |days: &[&str]| {
        let dates: Vec<_> = days.iter().map(|d| parse_date(d).unwrap()).collect();
        longest_streak(&dates)
    };
    assert_eq!(streak(&[]), 0);
    assert_eq!(streak(&["2028-01-10"]), 1);
    assert_eq!(streak(&["2028-01-10", "2028-01-12", "2028-01-14"]), 1);
    assert_eq!(streak(&["2028-02-28", "2028-02-29", "2028-03-01"]), 3);
    assert_eq!(streak(&["2027-12-30", "2027-12-31", "2028-01-01"]), 3);
    // the longest one, whether it comes first or last
    let (a, b) = (["2028-01-01", "2028-01-02"], ["2028-01-05"]);
    assert_eq!(streak(&[&a[..], &b[..]].concat()), 2);
    assert_eq!(streak(&["2028-01-01", "2028-01-05", "2028-01-06"]), 2);
}

/// A message of that model with those input tokens.
fn used(day: &str, id: &str, model: &str, inp: i64) -> String {
    record(
        "card-session",
        &format!("{}T12:00:00.000Z", day),
        id,
        model,
        inp,
        0,
        0,
        "/work/demo",
    )
}

#[test]
fn test_year_card_adds_up_the_year() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    let (opus, sonnet) = ("claude-opus-5-5", "claude-sonnet-5-5");
    env.write(
        "card.jsonl",
        &[
            // out of the 365 days
            used("2027-01-01", "old", sonnet, 90_000_000),
            used("2028-04-10", "a", opus, 1_000),
            used("2028-04-11", "b", opus, 5_000),
            used("2028-04-12", "c", sonnet, 5_000),
            used("2028-04-14", "d", sonnet, 1_000),
        ],
    );
    ingest(&app).unwrap();
    let today = parse_date("2028-04-15").unwrap();
    let c = year_card(&app, &Ctx::new(), today).unwrap();
    let y = year(&app, &Ctx::new(), ALL, today).unwrap();
    let sum = |k: &str| -> f64 {
        let days = y["days"].as_array().unwrap();
        days.iter().map(|d| d[k].as_f64().unwrap()).sum()
    };
    assert_eq!(c["days_covered"], 365);
    assert_eq!(c["tokens"].as_f64().unwrap(), sum("tokens"));
    assert!((c["cost"].as_f64().unwrap() - sum("cost")).abs() < 1e-9);
    assert_eq!(c["streak"], 3);
    assert_eq!(c["active_days"], 4);
    assert_eq!(c["savings"].as_f64(), Some(0.0));
    // both ties, always the same way: the first model by name and the earliest day
    assert_eq!(c["top_model"], opus);
    assert_eq!(c["busiest_day"]["day"], "2028-04-11");
    let days = c["days"].as_array().unwrap();
    assert_eq!(days.len(), 4);
    for d in days {
        let level = d["level"].as_i64().unwrap();
        assert!((1..=4).contains(&level), "{}", d);
        assert_eq!(d.as_object().unwrap().len(), 2, "{}", d);
    }
}

#[test]
fn test_year_card_counts_only_the_days_with_records() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    env.write(
        "card.jsonl",
        &[used("2028-04-13", "a", "claude-opus-5-5", 1_000)],
    );
    ingest(&app).unwrap();
    let covered = |day: &str| {
        let c = year_card(&app, &Ctx::new(), parse_date(day).unwrap()).unwrap();
        c["days_covered"].as_i64().unwrap()
    };
    assert_eq!(covered("2028-04-13"), 1);
    assert_eq!(covered("2028-04-15"), 3);
}

#[test]
fn test_http_year_card_never_names_anything_private() {
    let _g = lock();
    let env = Env::new();
    std::fs::write(
        env.app_path("clients.json"),
        r#"{"clients": {"secretclient": ["/code/secretclient/"]}}"#,
    )
    .unwrap();
    let app = App::new();
    let sid = "secretsession";
    let cwd = "/code/secretclient/secretproject";
    let model =
        "arn:aws:bedrock:eu-west-1:123456789012:inference-profile/eu.anthropic.claude-opus-5-5";
    let title = json!({"type": "custom-title", "sessionId": sid, "customTitle": "secrettitle"});
    env.write(
        "secret.jsonl",
        &[
            turn(sid, "s1", cwd, Some("feature/secretbranch"), 5_000, 5, &[]),
            record(sid, &now_ts(10), "s2", model, 9_000_000, 0, 0, cwd),
            title.to_string(),
        ],
    );
    ingest(&app).unwrap();
    let srv = ServerGuard::start();
    let get = |path: &str| {
        let (st, _, body) = http(srv.port, "GET", path, &[], b"");
        assert_eq!(st, 200, "{}", path);
        String::from_utf8(body).unwrap()
    };
    // the dashboard does show them all, so the names were really read
    let full = get("/api/data?days=30");
    for word in ["client", "project", "branch", "title"] {
        assert!(full.contains(&format!("secret{}", word)), "{}", word);
    }
    let card = get("/api/year-card?cur=eur&client=secretclient");
    for word in ["secret", "123456789012", "/code"] {
        assert!(!card.contains(word), "{} in {}", word, card);
    }
    let card: Value = serde_json::from_str(&card).unwrap();
    assert_eq!(card["currency"]["code"], "EUR");
    assert_eq!(card["top_model"], "eu.anthropic.claude-opus-5-5");
    let host = format!("evil.example:{}", srv.port);
    let (st, _, _) = http(srv.port, "GET", "/api/year-card", &[("Host", &host)], b"");
    assert_eq!(st, 403);
}

#[test]
fn test_http_year_card_without_data() {
    let _g = lock();
    let _env = Env::new();
    let srv = ServerGuard::start();
    let (st, _, body) = http(srv.port, "GET", "/api/year-card", &[], b"");
    assert_eq!(st, 200);
    let c: Value = serde_json::from_slice(&body).unwrap();
    for k in ["first", "top_model", "busiest_day"] {
        assert_eq!(c[k], Value::Null, "{}", k);
    }
    for k in ["days_covered", "tokens", "cost", "streak", "active_days"] {
        assert_eq!(c[k].as_f64(), Some(0.0), "{}", k);
    }
    assert_eq!(c["days"], json!([]));
}

#[test]
fn test_quit_needs_the_token() {
    let _g = lock();
    let (env, _app) = demo_setup();
    let srv = ServerGuard::start();
    let port = srv.port;
    for headers in [vec![], vec![("X-Tokenometro-Token", "wrong")]] {
        let (st, _, _) = http(port, "GET", "/api/quit", &headers, b"");
        assert_eq!(st, 403);
    }
    let control: Value =
        serde_json::from_str(&std::fs::read_to_string(env.app_path(".control")).unwrap()).unwrap();
    let token = control["token"].as_str().unwrap().to_string();
    let (st, _, body) = http(
        port,
        "GET",
        "/api/quit",
        &[("X-Tokenometro-Token", &token)],
        b"",
    );
    assert_eq!(st, 200);
    assert_eq!(body, b"bye");
}

#[test]
fn test_a_starting_server_is_not_taken_for_another_accounts() {
    let _g = lock();
    let dir = tempfile::tempdir().unwrap();
    let at = |file: &str| dir.path().join(file).to_string_lossy().into_owned();
    let port = free_port();
    let _server = FakeServer::start(port, "tiny-http (Rust)", Some("key"), Some(at(".control")));
    let ask = |file: &str| start::dashboard_url(&port.to_string(), &at(file));
    let url = ask(".control").unwrap();
    assert!(url.ends_with("/login?code=abc"), "{url}");
    let other = ask("another/.control").unwrap_err();
    assert!(other.contains("belongs to another account"), "{other}");
}

#[test]
fn test_a_starting_server_can_be_stopped() {
    let _g = lock();
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_string_lossy().into_owned();
    let control = paths::join(&d, ".control");
    let port = free_port();
    // left behind by a server that died with the computer
    std::fs::write(&control, json!({"port": port, "token": "old"}).to_string()).unwrap();
    let _server = FakeServer::start(port, "tiny-http (Rust)", Some("key"), Some(control));
    assert_eq!(start::stop(&d, &port.to_string()), "stopped");
    assert_eq!(start::stop(&d, &port.to_string()), "none");
}

#[test]
fn test_a_program_that_never_answers_is_waited_for_only_once() {
    use std::io::Read;
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port().to_string();
    let dirs = ["ours".to_string(), "python".to_string()];
    assert_eq!(start::stop_dirs(&dirs, &port), "unknown");
    silent.set_nonblocking(true).unwrap();
    let mut asked = String::new();
    while let Ok((mut stream, _)) = silent.accept() {
        // Windows and macOS hand it over in the listener's mode, and its end may still be on the way
        stream.set_nonblocking(false).unwrap();
        stream.read_to_string(&mut asked).unwrap();
    }
    assert_eq!(asked.matches("GET ").count(), 1, "{asked}");
}

// ---------------------------------------------------------------- InstallerTest (price migration 0.7->0.8 cases excluded)

struct FakeServer {
    port: u16,
    stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl FakeServer {
    /// control: write it just before the first answer, like a server that is still starting.
    fn start(
        port: u16,
        header: &'static str,
        token: Option<&'static str>,
        control: Option<String>,
    ) -> FakeServer {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stopped.clone();
        let handle = std::thread::spawn(move || {
            while !flag.load(std::sync::atomic::Ordering::SeqCst) {
                let (mut stream, _) = match listener.accept() {
                    Ok(x) => x,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                // listening() connects and sends nothing: that is not a request to answer
                if let Some(file) = control.as_ref().filter(|_| !buf.is_empty()) {
                    let mine = json!({"port": port, "token": token}).to_string();
                    std::fs::write(file, mine).unwrap();
                }
                let text = String::from_utf8_lossy(&buf);
                let path = text
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("")
                    .to_string();
                let tok = text.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.eq_ignore_ascii_case("X-Tokenometro-Token") {
                        Some(v.trim().to_string())
                    } else {
                        None
                    }
                });
                let known = token.is_some() && tok.as_deref() == token;
                let denied = path.starts_with("/api/") && !known;
                let (status, ctype, body): (&str, &str, &str) = if denied {
                    ("403 Forbidden", "text/html", "no")
                } else if path.starts_with("/api/quit") {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    ("200 OK", "text/plain", "bye")
                } else if path.starts_with("/api/login-code") {
                    ("200 OK", "text/plain", "abc")
                } else if path == "/" {
                    ("200 OK", "text/html", "<title>Tokenometro</title>")
                } else if path.starts_with("/health") {
                    ("200 OK", "text/plain", "ok")
                } else {
                    ("404 Not Found", "text/html", "no")
                };
                let resp = format!(
                    "HTTP/1.1 {}\r\nServer: {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status, header, ctype, body.len(), body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        FakeServer {
            port,
            stopped,
            handle: Some(handle),
        }
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn installer_env() -> Env {
    let env = Env::new();
    std::env::set_var("TOKENOMETRO_NO_START", "1");
    std::env::set_var("TOKENOMETRO_PORT", "7998");
    env.guard();
    env
}

fn repo_root() -> String {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

fn installer_src(env: &Env) -> String {
    let src = paths::join(&env.tmp.path().to_string_lossy(), "src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::copy(bin_path(), paths::join(&src, &start::exe_name())).unwrap();
    for f in [
        "prices.json",
        "clients.example.json",
        "README.md",
        "README.es.md",
        "LICENSE",
    ] {
        let p = paths::join(&repo_root(), f);
        if std::path::Path::new(&p).is_file() {
            std::fs::copy(&p, paths::join(&src, f)).unwrap();
        }
    }
    src
}

fn run_installer(
    src: &str,
    env: &Env,
    install_args: &[&str],
    uninstall: bool,
) -> (i32, String, String) {
    let mut cmd = std::process::Command::new(paths::join(src, &start::exe_name()));
    if uninstall {
        cmd.arg("uninstall");
    } else {
        cmd.arg("install");
        for a in install_args {
            cmd.arg(a);
        }
    }
    env.guard();
    cmd.env_remove("TOKENOMETRO_HOME")
        .env_remove("TOKENOMETRO_AUTO_APPLY")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("OPENCODE_DB")
        .env_remove("KILO_DB")
        .env_remove("PI_CODING_AGENT_DIR")
        .env_remove("PI_CODING_AGENT_SESSION_DIR")
        .env("HOME", &env.home)
        .env("USERPROFILE", &env.home)
        .env("LOCALAPPDATA", &env.localappdata)
        .env("TOKENOMETRO_NO_START", "1")
        .env("TOKENOMETRO_PORT", "7998")
        .env("TOKENOMETRO_UPDATE_CHECK", "0")
        .env("TOKENOMETRO_PRICE_REFRESH", "0");
    let out = cmd.output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn install_run(src: &str, env: &Env, args: &[&str]) -> (i32, String, String) {
    run_installer(src, env, args, false)
}

fn uninstall_run(src: &str, env: &Env) -> (i32, String, String) {
    run_installer(src, env, &[], true)
}

fn hooks_of(env: &Env) -> Vec<String> {
    let s: Value = serde_json::from_str(&std::fs::read_to_string(env.settings()).unwrap()).unwrap();
    s.get("hooks")
        .and_then(|h| h.get("SessionStart"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|e| e.get("hooks").and_then(|h| h.as_array()))
                .flatten()
                .filter_map(|h| {
                    // the exec form (command + args) read as one line
                    let mut line = h.get("command")?.as_str()?.to_string();
                    for a in h
                        .get("args")
                        .and_then(|a| a.as_array())
                        .into_iter()
                        .flatten()
                    {
                        line = format!("{} {}", line, a.as_str()?);
                    }
                    Some(line)
                })
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn test_install_replaces_old_hooks_and_uninstall_cleans_up() {
    let _g = lock();
    let env = installer_env();
    let src = installer_src(&env);
    std::fs::write(
        env.settings(),
        json!({"hooks": {"SessionStart": [
            {"hooks": [{"type": "command", "command": "\"$HOME/.local/share/tokenometro/start.sh\""}]},
            {"matcher": "x", "hooks": [{"type": "command", "command": "echo mine"}]}]},
            "statusLine": {"type": "command", "command": "mybar"}})
        .to_string(),
    )
    .unwrap();
    let (rc, out, err) = install_run(&src, &env, &["--statusline"]);
    assert_eq!(rc, 0, "{}", err);
    let hooks = hooks_of(&env);
    assert_eq!(hooks.len(), 2);
    assert!(hooks.iter().any(|h| h == "echo mine"));
    assert!(hooks
        .iter()
        .any(|h| install::is_ours_command(h) && h.contains("start") && h.contains("--port 7998")));
    let dest = paths::data_dir();
    let inst: Value =
        serde_json::from_str(&std::fs::read_to_string(paths::join(&dest, "install.json")).unwrap())
            .unwrap();
    assert_eq!(inst, json!({"via": "git"}));
    let s: Value = serde_json::from_str(&std::fs::read_to_string(env.settings()).unwrap()).unwrap();
    assert_eq!(s["statusLine"]["command"], "mybar");
    assert!(out.contains("--tee"), "{}", out);
    let (rc, _, err) = uninstall_run(&src, &env);
    assert_eq!(rc, 0, "{}", err);
    assert_eq!(hooks_of(&env), vec!["echo mine"]);
}

#[test]
fn test_install_from_a_lone_executable_brings_its_prices() {
    let _g = lock();
    let env = installer_env();
    let src = paths::join(&env.tmp.path().to_string_lossy(), "lone");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::copy(bin_path(), paths::join(&src, &start::exe_name())).unwrap();
    let dest = paths::data_dir();
    env.assert_safe_dest("install dest", &dest);
    std::fs::create_dir_all(&dest).unwrap();
    let mine = r#"{"claude-opus-5-5": {"input": 4.5}}"#;
    std::fs::write(paths::join(&dest, "prices.json"), "{}").unwrap();
    std::fs::write(paths::join(&dest, "prices.local.json"), mine).unwrap();
    let (rc, _, err) = install_run(&src, &env, &[]);
    assert_eq!(rc, 0, "{}", err);
    assert_eq!(
        std::fs::read_to_string(paths::join(&dest, "prices.json")).unwrap(),
        std::fs::read_to_string(paths::join(&repo_root(), "prices.json")).unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(paths::join(&dest, "prices.local.json")).unwrap(),
        mine
    );
}

#[test]
fn test_install_replaces_the_hooks_of_the_rust_executable() {
    let _g = lock();
    let env = installer_env();
    let src = installer_src(&env);
    std::fs::write(
        env.settings(),
        json!({"hooks": {"SessionStart": [
            {"hooks": [{"type": "command", "command": "\"$HOME/.local/share/tokenometro/tokenometro\" start"}]},
            {"hooks": [{"type": "command", "command": "\"C:/Users/x/AppData/tokenometro/tokenometro.exe\" start --port 7999"}]},
            {"hooks": [{"type": "command", "command": "echo tokenometro starts"}]}]},
            "statusLine": {"type": "command", "command": "\"$HOME/.local/share/tokenometro/tokenometro\" statusline"}})
        .to_string(),
    )
    .unwrap();
    let (rc, _, err) = install_run(&src, &env, &["--statusline"]);
    assert_eq!(rc, 0, "{}", err);
    let hooks = hooks_of(&env);
    assert_eq!(hooks.len(), 2, "{:?}", hooks);
    assert!(hooks.iter().any(|h| h == "echo tokenometro starts"));
    assert!(hooks
        .iter()
        .any(|h| install::is_ours_command(h) && h.contains("--port 7998")));
    let s: Value = serde_json::from_str(&std::fs::read_to_string(env.settings()).unwrap()).unwrap();
    let cmd = s["statusLine"]["command"].as_str().unwrap();
    assert!(
        install::is_ours_command(cmd) && cmd.contains("statusline"),
        "{}",
        cmd
    );
    let (rc, _, err) = uninstall_run(&src, &env);
    assert_eq!(rc, 0, "{}", err);
    assert_eq!(hooks_of(&env), ["echo tokenometro starts"]);
}

#[test]
fn test_statusline_is_ours_when_free() {
    let _g = lock();
    let env = installer_env();
    let src = installer_src(&env);
    let (rc, _, err) = install_run(&src, &env, &["--statusline"]);
    assert_eq!(rc, 0, "{}", err);
    let s: Value = serde_json::from_str(&std::fs::read_to_string(env.settings()).unwrap()).unwrap();
    let cmd = s["statusLine"]["command"].as_str().unwrap();
    assert!(
        install::is_ours_command(cmd) && cmd.contains("statusline"),
        "{}",
        cmd
    );
    let (rc, _, _) = uninstall_run(&src, &env);
    assert_eq!(rc, 0);
    let s: Value = serde_json::from_str(&std::fs::read_to_string(env.settings()).unwrap()).unwrap();
    assert!(s.get("statusLine").is_none());
}

#[test]
fn test_install_stops_a_python_server_started_from_the_hook_folder() {
    let _g = lock();
    let env = installer_env();
    let src = installer_src(&env);
    let py_dir = paths::join(
        &paths::join(&env.tmp.path().to_string_lossy(), "python"),
        "tokenometro",
    );
    std::fs::create_dir_all(&py_dir).unwrap();
    std::fs::write(
        paths::join(&py_dir, ".control"),
        json!({"port": 7998, "pid": 1, "token": "python-token"}).to_string(),
    )
    .unwrap();
    let hook = format!("python3 \"{}/start.py\"", py_dir.replace('\\', "/"));
    env.write_settings(
        &json!({
            "hooks": {"SessionStart": [
                {"matcher": "startup", "hooks": [{"type": "command", "command": hook}]},
                {"matcher": "x", "hooks": [{"type": "command", "command": "echo mine"}]}
            ]},
            "statusLine": {"type": "command", "command": "mybar"}
        })
        .to_string(),
    );
    let server = FakeServer::start(7998, "BaseHTTP/0.6 Python/3.12", Some("python-token"), None);
    let (rc, out, err) = install_run(&src, &env, &[]);
    assert_eq!(rc, 0, "{}", err);
    assert!(!out.contains("another program"), "{}", out);
    assert!(!start::listening(&server.port.to_string()));
    assert!(server.stopped.load(std::sync::atomic::Ordering::SeqCst));
    let hooks = hooks_of(&env);
    assert!(hooks.iter().any(|h| h == "echo mine"), "{:?}", hooks);
    assert!(
        hooks
            .iter()
            .any(|h| install::is_ours_command(h) && h.contains("start")),
        "{:?}",
        hooks
    );
    assert!(!hooks.iter().any(|h| h.contains("start.py")), "{:?}", hooks);
    let s: Value = serde_json::from_str(&std::fs::read_to_string(env.settings()).unwrap()).unwrap();
    assert_eq!(s["statusLine"]["command"], "mybar");
}

#[test]
fn test_install_leaves_a_foreign_server_on_the_port_alone() {
    let _g = lock();
    let env = installer_env();
    let src = installer_src(&env);
    let server = FakeServer::start(7998, "nginx/1.27", None, None);
    let (rc, out, err) = install_run(&src, &env, &[]);
    // M-35: not a success, and nothing is left half installed
    assert_eq!(rc, 1, "{}", out);
    assert!(err.contains("used by another program"), "{}", err);
    assert!(!out.contains("Done"), "{}", out);
    assert!(!std::path::Path::new(&env.settings()).exists() || hooks_of(&env).is_empty());
    assert!(start::listening(&server.port.to_string()));
    assert!(!server.stopped.load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn test_invalid_settings_is_left_alone() {
    let _g = lock();
    let env = installer_env();
    let src = installer_src(&env);
    std::fs::write(env.settings(), "{oops").unwrap();
    let (rc, _, _) = install_run(&src, &env, &[]);
    assert_ne!(rc, 0);
    assert_eq!(std::fs::read_to_string(env.settings()).unwrap(), "{oops");
}

#[test]
fn test_the_oldest_and_the_two_newest_settings_backups_are_kept() {
    let _g = lock();
    let env = installer_env();
    let src = installer_src(&env);
    std::fs::write(env.settings(), "{}").unwrap();
    for stamp in ["20200101000000", "20210101000000", "20220101000000"] {
        std::fs::write(
            format!("{}.bak-tokenometro-{}", env.settings(), stamp),
            "{}",
        )
        .unwrap();
    }
    let (rc, _, err) = install_run(&src, &env, &[]);
    assert_eq!(rc, 0, "{}", err);
    let folder = std::path::Path::new(&env.home).join(".claude");
    let mut baks: Vec<String> = std::fs::read_dir(&folder)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter_map(|n| n.split(".bak-tokenometro-").nth(1).map(|x| x.to_string()))
        .collect();
    baks.sort();
    assert_eq!(baks.len(), 3);
    // B-160: the oldest is the one from before Tokenometro
    assert!(baks.contains(&"20200101000000".to_string()));
    assert!(!baks.contains(&"20210101000000".to_string()));
    let year = tokenometro::timeutil::now_local().format("%Y").to_string();
    assert_eq!(&baks.last().unwrap()[..4], year.as_str());
}

#[test]
fn test_harness_guard_refuses_destinations_outside_the_temporary_folder() {
    let _g = lock();
    let env = installer_env();
    env.guard();
    for k in ["HOME", "USERPROFILE", "LOCALAPPDATA"] {
        let v = std::env::var(k).unwrap();
        assert!(env.destination_problem(&v).is_none(), "{}={}", k, v);
    }
    let outside = format!("{}-outside", env.tmp.path().to_string_lossy());
    assert!(env.destination_problem(&outside).is_some());
    for real in env.real_dests() {
        assert!(
            env.destination_problem(real).is_some(),
            "the guard must refuse the real destination {}",
            real
        );
    }
}

#[test]
fn test_plugin_sync_keeps_prices_current_and_reports_code_changes() {
    let _g = lock();
    let env = installer_env();
    let src = installer_src(&env);
    let dest = paths::join(&env.tmp.path().to_string_lossy(), "data");
    env.assert_safe_dest("sync dest", &dest);
    assert!(start::sync(&src, &dest, "1").unwrap().0);
    for f in [
        start::exe_name(),
        "prices.json".to_string(),
        "prices.local.json".to_string(),
    ] {
        assert!(
            std::path::Path::new(&paths::join(&dest, &f)).exists(),
            "{}",
            f
        );
    }
    assert!(!std::path::Path::new(&paths::join(&dest, "clients.json")).exists());
    let local: Value = serde_json::from_str(
        &std::fs::read_to_string(paths::join(&dest, "prices.local.json")).unwrap(),
    )
    .unwrap();
    assert!(local
        .as_object()
        .unwrap()
        .keys()
        .all(|k| k.starts_with('_')));
    std::fs::write(paths::join(&dest, "prices.json"), "{}").unwrap();
    assert!(start::sync(&src, &dest, "1").unwrap().0);
    assert_eq!(
        std::fs::read_to_string(paths::join(&dest, "prices.json")).unwrap(),
        std::fs::read_to_string(paths::join(&repo_root(), "prices.json")).unwrap()
    );
    assert!(!start::sync(&src, &dest, "1").unwrap().0);
}

#[cfg(windows)]
#[test]
fn test_copy_file_waits_for_a_destination_that_is_still_locked() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().to_string_lossy().into_owned();
    let (src, dest) = (paths::join(&dir, "new"), paths::join(&dir, "old"));
    std::fs::write(&src, "new").unwrap();
    std::fs::write(&dest, "old").unwrap();
    // FILE_SHARE_READ only: like the image of a process that is still exiting, it cannot be replaced.
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&dest)
        .unwrap();
    let holder = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        drop(held);
    });
    let copied = start::copy_file(&src, &dest);
    holder.join().unwrap();
    assert_eq!(copied, Ok(()));
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new");
}

#[test]
fn test_copy_file_leaves_nothing_behind_when_it_fails() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().to_string_lossy().into_owned();
    let (src, dest) = (paths::join(&dir, "src"), paths::join(&dir, "dest"));
    std::fs::write(&src, "x").unwrap();
    std::fs::create_dir_all(paths::join(&dest, "inside")).unwrap();
    assert!(start::copy_file(&src, &dest).is_err());
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["dest", "src"]);
}

// Not on macOS: the byte that makes the executable differ would break its code signature.
#[cfg(not(target_os = "macos"))]
#[test]
fn test_plugin_start_brings_the_server_back_when_the_update_fails() {
    struct Stop(String, String);
    impl Drop for Stop {
        fn drop(&mut self) {
            start::stop(&self.0, &self.1);
        }
    }
    let _g = lock();
    let env = installer_env();
    let src = installer_src(&env);
    let exe = paths::join(&src, &start::exe_name());
    let port = free_port().to_string();
    let dest = if cfg!(windows) {
        paths::join(&env.localappdata, "tokenometro")
    } else {
        paths::join(&env.home, ".local/share/tokenometro")
    };
    env.assert_safe_dest("plugin dest", &dest);
    let run = || {
        std::process::Command::new(&exe)
            .args(["start", "--plugin", "--port", &port])
            .env_remove("TOKENOMETRO_HOME")
            .env_remove("TOKENOMETRO_NO_START")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("OPENCODE_DB")
            .env_remove("KILO_DB")
            .env_remove("PI_CODING_AGENT_DIR")
            .env_remove("PI_CODING_AGENT_SESSION_DIR")
            .env("HOME", &env.home)
            .env("USERPROFILE", &env.home)
            .env("LOCALAPPDATA", &env.localappdata)
            .env("TOKENOMETRO_AUTO_APPLY", "0")
            .env("TOKENOMETRO_UPDATE_CHECK", "0")
            .env("TOKENOMETRO_PRICE_REFRESH", "0")
            .status()
            .unwrap()
    };
    let _stop = Stop(dest.clone(), port.clone());
    run();
    assert!(start::listening(&port), "the first start must launch it");

    let readme = paths::join(&dest, "README.md");
    std::fs::remove_file(&readme).unwrap();
    std::fs::create_dir_all(paths::join(&readme, "inside")).unwrap();
    let mut bytes = std::fs::read(&exe).unwrap();
    bytes.push(0);
    std::fs::write(&exe, bytes).unwrap();
    run();
    assert!(
        std::path::Path::new(&paths::join(&src, "start-error.log")).exists(),
        "the update must have failed"
    );
    assert!(start::listening(&port), "the server was left stopped");
}
