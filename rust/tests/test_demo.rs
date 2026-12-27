//! `tokenometro demo`: the real executable, run against a throwaway home, must leave no trace.

mod support;

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use support::{lock, Env};

/// Every file below `root` with its bytes.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                pending.push(p);
            } else {
                let bytes = std::fs::read(&p).unwrap();
                out.insert(p.strip_prefix(root).unwrap().to_path_buf(), bytes);
            }
        }
    }
    out
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(120);
    while !done() {
        assert!(Instant::now() < end, "timed out waiting: {}", what);
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The demo's temporary folders go to a folder of their own, so leftovers can be counted.
fn demo(temp: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tokenometro"));
    cmd.arg("demo").arg("--no-open").args(args);
    for k in ["TEMP", "TMP", "TMPDIR"] {
        cmd.env(k, temp);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    cmd
}

fn leftovers(temp: &Path) -> usize {
    std::fs::read_dir(temp).unwrap().count()
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn distinct(rows: &Value, key: &str) -> usize {
    let mut names: Vec<&str> = rows
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r[key].as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    names.len()
}

#[test]
fn full_panel_without_touching_the_user_and_nothing_left_behind() {
    let _l = lock();
    let env = Env::new();
    std::fs::write(env.settings(), r#"{"mine":true}"#).unwrap();
    std::fs::write(Path::new(&env.app).join("usage.db"), "my database").unwrap();
    // the executable is enough: it carries its own prices
    std::fs::remove_file(env.app_path("prices.json")).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let before = snapshot(env.tmp.path());

    let port = free_port();
    let mut child = Running(
        demo(temp.path(), &["--port", &port.to_string()])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut lines = BufReader::new(child.0.stdout.take().unwrap()).lines();
    let printed = lines
        .find_map(|l| {
            let l = l.unwrap();
            let at = l.find("/login?code=")?;
            Some(l[at..].split_whitespace().next().unwrap().to_string())
        })
        .expect("the demo prints its address");
    let (_, headers, _) = support::http(port, "GET", &printed, &[], b"");
    let cookie = headers["set-cookie"].split(';').next().unwrap().to_string();
    let data = |days: i64, src: &str| -> Value {
        let url = format!("http://127.0.0.1:{port}/api/data?days={days}&src={src}");
        let mut answer = ureq::get(url).header("Cookie", &cookie).call().unwrap();
        serde_json::from_str(&answer.body_mut().read_to_string().unwrap()).unwrap()
    };
    let agents = tokenometro::config::SOURCES.len();
    let week = &data(7, "all")["sources"];
    assert_eq!(distinct(week, "src"), agents, "{week}");
    let r = data(30, "all");
    assert_eq!(r["demo"], true);
    let codex = r["plan"]["codex"]["windows"].as_array().unwrap();
    assert!(
        codex.iter().any(|w| w["pct"].as_f64() > Some(0.0)),
        "{codex:?}"
    );
    assert_eq!(r["plan_hits"].as_array().unwrap().len(), 3);
    // every agent but Command Code, which does not say
    let efforts = r["efforts"].as_array().unwrap();
    let logged: Vec<&Value> = efforts.iter().filter(|x| !x["effort"].is_null()).collect();
    assert_eq!(distinct(&json!(logged), "src"), agents - 1, "{efforts:?}");
    assert!(distinct(&r["origins"], "origin") > 3, "{}", r["origins"]);
    assert!(r["kpi_range"]["cost"].as_f64().unwrap() > 0.0);
    assert!(distinct(&r["clients"], "client") > 1, "{}", r["clients"]);
    assert!(distinct(&r["models"], "model") > 1, "{}", r["models"]);
    let recs = r["recs"].as_array().unwrap();
    let unused = recs.iter().find(|x| x["id"] == "unused-skills");
    let title = unused.expect("unused-skills")["title"].as_str().unwrap();
    assert!(
        title.contains("10 skill(s) and 2 agent(s)"),
        "the agent that writes tests is the only one in use: {title}"
    );
    // every agent that logs what it loads has its breakdown, and it adds up to the size of the start
    for src in ["claude", "codex", "pi"] {
        let fixed = &data(30, src)["fixed"];
        let parts = fixed["parts"].as_array().unwrap();
        assert!(parts.iter().any(|p| p["k"] == "skills"), "{fixed}");
        assert_eq!(fixed["listed"], fixed["sessions"], "{fixed}");
        let sum: i64 = parts.iter().map(|p| p["tokens"].as_i64().unwrap()).sum();
        assert!(
            (sum - fixed["base"].as_i64().unwrap()).abs() < 20,
            "{fixed}"
        );
    }
    let saved = r["savings"]["total"].as_f64().unwrap();
    let items = r["savings"]["items"].as_array().unwrap();
    let sum: f64 = items.iter().map(|x| x["total"].as_f64().unwrap()).sum();
    assert!(
        saved > 0.0 && (saved - sum).abs() < 1e-9,
        "{}",
        r["savings"]
    );

    // the hardest way to stop it: the parent cannot clean anything itself
    child.0.kill().unwrap();
    wait_until("the server to stop", || {
        TcpStream::connect(("127.0.0.1", port)).is_err()
    });
    wait_until("the folder to go", || leftovers(temp.path()) == 0);
    assert!(before == snapshot(env.tmp.path()), "the demo wrote outside");
}

#[cfg(unix)]
#[test]
fn a_termination_signal_ends_it_cleanly() {
    let _l = lock();
    let _env = Env::new();
    let temp = tempfile::tempdir().unwrap();
    let port = free_port();
    let mut child = Running(
        demo(temp.path(), &["--port", &port.to_string()])
            .spawn()
            .unwrap(),
    );
    wait_until("the demo to listen", || {
        TcpStream::connect(("127.0.0.1", port)).is_ok()
    });
    let sent = Command::new("kill")
        .args(["-INT", &child.0.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
    assert!(child.0.wait().unwrap().success());
    assert_eq!(leftovers(temp.path()), 0);
}

#[test]
fn a_busy_port_is_an_error_and_leaves_no_folder() {
    let _l = lock();
    let _env = Env::new();
    let temp = tempfile::tempdir().unwrap();
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = busy.local_addr().unwrap().port().to_string();
    let out = demo(temp.path(), &["--port", &port]).output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains(&format!("Port {}", port)), "{}", err);
    assert_eq!(leftovers(temp.path()), 0);
}

#[test]
fn no_address_until_the_server_answers() {
    let _l = lock();
    let _env = Env::new();
    let temp = tempfile::tempdir().unwrap();
    let port = free_port();
    let mut child = Running(
        demo(temp.path(), &["--port", &port.to_string()])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut lines = BufReader::new(child.0.stdout.take().unwrap()).lines();
    // printed once it has seen that the port is free: from here on, something there never answers
    assert!(lines.next().unwrap().unwrap().starts_with("Preparing"));
    let _silent = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let printed: Vec<String> = lines.map(Result::unwrap).collect();
    assert!(printed.is_empty(), "{printed:?}");
    assert!(!child.0.wait().unwrap().success());
}

#[test]
fn wrong_options_are_refused() {
    let _l = lock();
    let _env = Env::new();
    let temp = tempfile::tempdir().unwrap();
    for args in [
        &["--port", "0"][..],
        &["--port"],
        &["--lang", "fr"],
        &["--currency", "GBP"],
        &["--nope"],
    ] {
        let out = demo(temp.path(), args).output().unwrap();
        assert!(!out.status.success(), "{:?}", args);
    }
    assert_eq!(leftovers(temp.path()), 0);
}

#[test]
fn same_seed_and_date_give_the_same_files() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-12-21T12:00:00Z")
        .unwrap()
        .to_utc();
    let (a, b, c) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let seed = tokenometro::demo::SEED;
    tokenometro::demo::generate(a.path(), seed, now).unwrap();
    tokenometro::demo::generate(b.path(), seed, now).unwrap();
    tokenometro::demo::generate(c.path(), seed + 1, now).unwrap();
    let first = snapshot(a.path());
    assert!(!first.is_empty());
    assert!(first == snapshot(b.path()));
    assert!(first != snapshot(c.path()));
}
