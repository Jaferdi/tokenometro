//! Finding a session in the whole history by what the list shows of it.
mod support;

use serde_json::{json, Value};
use support::*;
use tokenometro::config::{App, Ctx, ALL};
use tokenometro::data::data_by;
use tokenometro::ingest::ingest;
use tokenometro::search::find_sessions;

const OPUS: &str = "claude-opus-5-5";
const DAY: i64 = 1440;

fn title(sid: &str, text: &str) -> String {
    json!({"type": "custom-title", "sessionId": sid, "customTitle": text}).to_string()
}

/// A reply of a million uncached tokens in a folder, on a branch.
fn reply(sid: &str, minutes_ago: i64, cwd: &str, branch: &str) -> String {
    let id = format!("m-{sid}-{minutes_ago}");
    let line = record(sid, &now_ts(minutes_ago), &id, OPUS, 1_000_000, 0, 0, cwd);
    let mut d: Value = serde_json::from_str(&line).unwrap();
    d["gitBranch"] = json!(branch);
    d.to_string()
}

fn command(sid: &str, minutes_ago: i64, cwd: &str, cmd: &str) -> String {
    let mut d: Value = serde_json::from_str(&reply(sid, minutes_ago, cwd, "HEAD")).unwrap();
    d["message"]["content"] =
        json!([{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": cmd}}]);
    d.to_string()
}

fn some_sessions(env: &Env) {
    let shop = "/home/ana/code/shop";
    let old = 300 * DAY;
    env.write(
        "aaaa-1.jsonl",
        &[
            title("aaaa-1", "Informe de facturación"),
            reply("aaaa-1", old, shop, "main"),
        ],
    );
    env.write(
        "bbbb-2.jsonl",
        &[
            title("bbbb-2", "FACTURACION: arreglar el IVA"),
            reply("bbbb-2", 50, shop, "feature/7067-vat"),
            reply("bbbb-2", 40, shop, "feature/7067-vat"),
        ],
    );
    env.write(
        "cccc-3.jsonl",
        &[
            reply("cccc-3", 30, "/home/ana/code", "HEAD"),
            command(
                "cccc-3",
                29,
                "/home/ana/code",
                "cd blog && git switch -c feature/7067-posts",
            ),
        ],
    );
}

fn find(app: &App, q: &str) -> Value {
    find_sessions(app, &Ctx::new(), q, ALL, ALL).unwrap()
}

fn ids(r: &Value) -> Vec<&str> {
    let list = r["sessions"].as_array().unwrap();
    assert_eq!(r["total"], json!(list.len()));
    list.iter()
        .map(|x| x["session"].as_str().unwrap())
        .collect()
}

#[test]
fn a_session_is_found_by_what_the_list_shows_of_it() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    some_sessions(&env);
    ingest(&app).unwrap();
    for (q, found) in [
        // with or without accents and capitals, however long ago, the costliest first
        ("facturación", vec!["bbbb-2", "aaaa-1"]),
        ("facturacio\u{301}n", vec!["bbbb-2", "aaaa-1"]),
        ("Facturacion", vec!["bbbb-2", "aaaa-1"]),
        // every word, in any order and wherever each one is
        ("iva FACT", vec!["bbbb-2"]),
        ("shop informe", vec!["aaaa-1"]),
        ("shop posts", vec![]),
        ("code/shop", vec!["bbbb-2", "aaaa-1"]),
        ("vat", vec!["bbbb-2"]),
        ("aaaa-1", vec!["aaaa-1"]),
        // the list does not show whose folder it is
        ("ana", vec![]),
        ("home", vec![]),
        // nothing in it is special
        ("%", vec![]),
        ("' OR 1=1 --", vec![]),
        ("\"", vec![]),
    ] {
        assert_eq!(ids(&find(&app, q)), found, "{q}");
    }
}

#[test]
fn a_ticket_finds_the_same_sessions_as_its_row_of_branches() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    some_sessions(&env);
    ingest(&app).unwrap();
    let found = find(&app, "7067");
    let mut sessions = ids(&found);
    sessions.sort();
    assert_eq!(sessions, ["bbbb-2", "cccc-3"]);
    let r = data_by(&app, &Ctx::new(), 30, ALL, &app.cut_default(), ALL).unwrap();
    let row = &r["branches"][0];
    assert_eq!(
        (&row["task"], &row["sessions"]),
        (&json!("7067"), &json!(2))
    );
    assert_eq!(found["cost"], row["cost"]);
}

#[test]
fn a_row_says_where_a_word_it_does_not_show_was_found() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    some_sessions(&env);
    env.write(
        "eeee-5.jsonl",
        &[
            title("eeee-5", "Release"),
            reply("eeee-5", 9, "/home/ana/code/shop", "main"),
            reply("eeee-5", 8, "/home/ana/code/shop", "main"),
            reply("eeee-5", 7, "/home/ana/code/shop-api", "main"),
        ],
    );
    ingest(&app).unwrap();
    for (q, id, also) in [
        ("vat 7067", "bbbb-2", vec!["feature/7067-vat"]),
        ("7067 posts", "cccc-3", vec!["feature/7067-posts"]),
        ("iva shop", "bbbb-2", vec![]),
        ("shop-api", "eeee-5", vec!["/home/ana/code/shop-api"]),
        (
            "-api main shop-",
            "eeee-5",
            vec!["/home/ana/code/shop-api", "main"],
        ),
    ] {
        let r = find(&app, q);
        assert_eq!(ids(&r), [id], "{q}");
        assert_eq!(r["sessions"][0]["also"], json!(also), "{q}");
    }
}

#[test]
fn what_is_found_has_the_same_figures_as_in_the_list() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    some_sessions(&env);
    ingest(&app).unwrap();
    let r = data_by(&app, &Ctx::new(), 30, ALL, &app.cut_default(), ALL).unwrap();
    assert_eq!(r["sessions"].as_array().unwrap().len(), 2);
    for x in r["sessions"].as_array().unwrap() {
        let id = x["session"].as_str().unwrap();
        assert!(!x["fit"].is_null(), "{x}");
        let mut row = find(&app, id)["sessions"][0].clone();
        assert_eq!(row.as_object_mut().unwrap().remove("also"), Some(json!([])));
        assert_eq!(row, *x);
    }
}

#[test]
fn a_search_obeys_the_client_and_the_agent() {
    let _g = lock();
    let env = Env::new();
    std::fs::write(
        env.app_path("clients.json"),
        r#"{"clients": {"Blog": ["/home/ana/code/blog"]}}"#,
    )
    .unwrap();
    let app = App::new();
    some_sessions(&env);
    env.write(
        "dddd-4.jsonl",
        &[
            title("dddd-4", "Facturación del blog"),
            reply("dddd-4", 20, "/home/ana/code/blog", "main"),
        ],
    );
    ingest(&app).unwrap();
    let of = |client: &str, src: &str| {
        find_sessions(&app, &Ctx::new(), "facturacion", client, src).unwrap()
    };
    assert_eq!(ids(&of("Blog", ALL)), ["dddd-4"]);
    assert_eq!(ids(&of("otros", ALL)), ["bbbb-2", "aaaa-1"]);
    assert_eq!(ids(&of(ALL, "claude")).len(), 3);
    assert_eq!(ids(&of(ALL, "codex")).len(), 0);
}

#[test]
fn a_common_word_lists_the_costliest_and_counts_them_all() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    for n in 0..70 {
        let sid = format!("many-{n}");
        let mut lines = vec![
            title(&sid, "Nightly job"),
            reply(&sid, 10 + n, "/work/demo", "main"),
        ];
        if n == 65 {
            lines.push(reply(&sid, 5, "/work/demo", "main"));
        }
        env.write(&format!("{sid}.jsonl"), &lines);
    }
    ingest(&app).unwrap();
    let r = find(&app, "nightly");
    assert_eq!(r["total"], 70);
    assert_eq!(r["sessions"].as_array().unwrap().len(), 60);
    assert_eq!(r["sessions"][0]["session"], "many-65");
    let one = find(&app, "many-3")["sessions"][0]["cost"]
        .as_f64()
        .unwrap();
    assert!((r["cost"].as_f64().unwrap() - 71.0 * one).abs() < 1e-6);
}

#[test]
fn the_page_asks_for_it_with_any_text() {
    let _g = lock();
    let env = Env::new();
    let app = App::new();
    some_sessions(&env);
    ingest(&app).unwrap();
    let srv = ServerGuard::start();
    let get = |q: &str| {
        let path = format!("/api/search?q={q}&client=all&src=all&lang=es");
        let (status, _, body) = http(srv.port, "GET", &path, &[], b"");
        assert_eq!(status, 200, "{q}");
        serde_json::from_slice::<Value>(&body).unwrap()
    };
    assert_eq!(get("facturaci%C3%B3n+iva")["total"], 1);
    assert_eq!(get("%25")["total"], 0);
    assert_eq!(get("%22%3Cimg%3E%00")["total"], 0);
}
