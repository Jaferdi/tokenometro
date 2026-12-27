//! Background loop: periodic ingest, hourly recommendation snapshot, weekly digest, update check, price refresh, notices.

use crate::config::App;
use crate::db;
use crate::notices;
use crate::paths::tenv;
use crate::prices;
use crate::pyfmt::*;
use crate::timeutil;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

pub const INGEST_EVERY: f64 = 60.0;

fn ureq_agent(timeout_secs: u64) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        // a company that inspects TLS has its own root certificate installed in the system
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build();
    config.into()
}

fn ureq_fetch(
    url: &str,
    user_agent: &str,
    accept: Option<&str>,
    timeout_secs: u64,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let agent = ureq_agent(timeout_secs);
    let mut req = agent
        .get(url)
        .header_raw("User-Agent", user_agent.as_bytes());
    if let Some(a) = accept {
        req = req.header_raw("Accept", a.as_bytes());
    }
    let mut resp = req.call().map_err(|e| e.to_string())?;
    resp.body_mut()
        .with_config()
        .limit(limit as u64)
        .read_to_vec()
        .map_err(|e| e.to_string())
}

pub type FetchFn<'a> =
    dyn FnMut(&str, &str, Option<&str>, u64, usize) -> Result<Vec<u8>, String> + 'a;

/// Once a day, ask GitHub which release is the latest, with no data of yours.
pub fn check_update(app: &App, force: bool) {
    let mut f = |url: &str, ua: &str, accept: Option<&str>, t: u64, limit: usize| {
        ureq_fetch(url, ua, accept, t, limit)
    };
    check_update_with(app, force, &mut f);
}

pub fn check_update_with(app: &App, force: bool, fetch: &mut FetchFn) {
    if tenv("UPDATE_CHECK", "1") == "0" {
        return;
    }
    let mut c = small_json(std::path::Path::new(&app.paths.update_file));
    let checked = c.get("checked").and_then(num_f).unwrap_or(0.0);
    if !force && db::_now_epoch() - checked < 86400.0 {
        return;
    }
    c.insert("checked".to_string(), val_f(db::_now_epoch()));
    let ua = format!("tokenometro/{}", app.version);
    let url = format!("https://api.github.com/repos/{}/releases/latest", app.repo);
    let res = fetch(&url, &ua, Some("application/vnd.github+json"), 5, 65536);
    if let Err(e) = &res {
        log_error("update check", e);
    }
    if let Ok(bytes) = res {
        if let Ok(Value::Object(d)) = serde_json::from_slice::<Value>(&bytes) {
            if let Some(Value::String(tag)) = d.get("tag_name") {
                if !crate::config::version_tuple(tag).is_empty() {
                    c.insert("latest".to_string(), val_s(tag.trim_start_matches('v')));
                    // the page turns this into a link: only ours
                    let repo = format!("https://github.com/{}/", app.repo);
                    let url = match d.get("html_url").and_then(Value::as_str) {
                        Some(v) if v.starts_with(&repo) => val_s(v),
                        _ => val_s(&format!("{repo}releases")),
                    };
                    c.insert("url".to_string(), url);
                }
            }
        }
    }
    let tmp = format!("{}.tmp", app.paths.update_file);
    let text = dumps_ascii(&Value::Object(c));
    if std::fs::write(&tmp, text.as_bytes()).is_ok() {
        let _ = std::fs::rename(&tmp, &app.paths.update_file);
    }
}

/// Once a day, and only if you use a model that prices.json does not know, take its price from LiteLLM's public list.
pub fn refresh_prices(app: &App, force: bool) {
    let mut f = |url: &str, ua: &str, accept: Option<&str>, t: u64, limit: usize| {
        ureq_fetch(url, ua, accept, t, limit)
    };
    refresh_prices_with(app, force, &mut f);
}

pub fn refresh_prices_with(app: &App, force: bool, fetch: &mut FetchFn) {
    if tenv("PRICE_REFRESH", "1") == "0" {
        return;
    }
    let mut c = small_json(std::path::Path::new(&app.paths.litellm_file));
    let checked = c.get("checked").and_then(num_f).unwrap_or(0.0);
    let used_rows = match db::connect(app)
        .and_then(|con| db::q(&con, "SELECT DISTINCT model FROM msgs", &[]))
    {
        Ok(rows) => rows,
        Err(e) => {
            log_error("price refresh", &e);
            return;
        }
    };
    let used: Vec<Obj> = used_rows
        .iter()
        .map(|r| {
            let mut m = Obj::new();
            m.insert(
                "model".to_string(),
                r.get("model").cloned().unwrap_or(Value::Null),
            );
            m
        })
        .collect();
    let ours = prices::own_prices(&app.paths);
    let mut need: Vec<Value> = prices::unpriced_indices(&used, &ours)
        .into_iter()
        .map(|i| used[i].get("model").cloned().unwrap_or(Value::Null))
        .collect();
    need.sort_by_key(py_str_value);
    // a model seen for the first time (the first Codex session…) does not wait for tomorrow's check
    let asked = c.get("asked").and_then(Value::as_array);
    let all_asked = need.iter().all(|m| asked.is_some_and(|a| a.contains(m)));
    // nothing to look up costs nothing: leave `checked` alone so a new model is looked up at once
    if need.is_empty() || (!force && db::_now_epoch() - checked < 86400.0 && all_asked) {
        return;
    }
    c.insert("checked".to_string(), val_f(db::_now_epoch()));
    c.insert("asked".to_string(), Value::Array(need.clone()));
    let mut ok = false;
    {
        let ua = format!("tokenometro/{}", app.version);
        let fetched = fetch(
            "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json",
            &ua,
            None,
            15,
            64 << 20,
        );
        if let Err(e) = &fetched {
            log_error("price refresh", e);
        }
        if let Ok(bytes) = fetched {
            if let Ok(raw) = serde_json::from_slice::<Value>(&bytes) {
                ok = true;
                let table = prices::from_litellm(&raw);
                let mut picked = Obj::new();
                for m in &need {
                    let ms = py_str_value(m);
                    let mut best: Option<&String> = None;
                    for k in table.keys() {
                        if ms.contains(k.as_str())
                            && best
                                .map(|b| k.chars().count() > b.chars().count())
                                .unwrap_or(true)
                        {
                            best = Some(k);
                        }
                    }
                    if let Some(b) = best {
                        picked.insert(b.clone(), table[b].clone());
                    }
                }
                c.insert("models".to_string(), Value::Object(picked));
                c.insert(
                    "fetched".to_string(),
                    val_s(&timeutil::today_local().format("%Y-%m-%d").to_string()),
                );
            }
        }
    }
    if !ok {
        // try again in an hour, not tomorrow
        c.insert("checked".to_string(), val_f(db::_now_epoch() - 82800.0));
    }
    let tmp = format!("{}.tmp", app.paths.litellm_file);
    let text = dumps_ascii(&Value::Object(c));
    if std::fs::write(&tmp, text.as_bytes()).is_ok() {
        let _ = std::fs::rename(&tmp, &app.paths.litellm_file);
    }
}

// eprintln! panics when stderr is closed or full, which would end this thread for good
fn log_error(what: &str, e: impl std::fmt::Display) {
    use std::io::Write;
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let line = format!("{what}: {e}");
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    if *last != line {
        let _ = writeln!(std::io::stderr(), "{line}");
        *last = line;
    }
}

/// The background thread: ingest and notices every minute; every hour snapshot, digest, update check and prices.
pub fn loop_(app: Arc<App>) {
    let mut last_snap = 0.0f64;
    loop {
        if app.stop.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        // shows other computers sharing the folder that this server is alive
        if let Ok(f) = std::fs::File::options()
            .append(true)
            .open(&app.paths.control)
        {
            let _ = f.set_modified(std::time::SystemTime::now());
        }
        match crate::ingest::maybe_ingest(&app, INGEST_EVERY) {
            Ok(_) => {}
            Err(e) => log_error("ingest error", e),
        }
        if db::_now_epoch() - last_snap > 3600.0 {
            // a failure waits for the next hour too: it is the whole computation again
            last_snap = db::_now_epoch();
            if let Err(e) = crate::reports::snapshot_recs(&app) {
                log_error("snapshot error", e);
            }
            check_update(&app, false);
            refresh_prices(&app, false);
            // a digest is written once: early in the week, wait for the transcripts that failed
            let unread = !app
                .ingest_state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .errors
                .is_empty();
            let today = crate::timeutil::today_local();
            if !unread || crate::timeutil::weekday_mon0(today) > 1 {
                if let Err(e) = crate::reports::write_digest(&app, None) {
                    log_error("digest error", e);
                }
            }
        }
        if let Err(e) = notices::watch(&app, chrono::Utc::now(), &mut notices::show) {
            log_error("notices", e);
        }
        std::thread::sleep(Duration::from_secs(60));
    }
}
