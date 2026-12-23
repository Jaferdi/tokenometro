//! Claude Code statusLine: records plan usage (rate_limits) for Tokenometro and prints it, with a forecast.
use crate::obj;

use crate::config::token_hex16;
use crate::paths::join;
use crate::prices::py_float;
use crate::pyfmt::*;
use crate::timeutil;
use chrono::{Datelike, Duration, TimeZone, Utc};
use serde_json::Value;
use std::io::{Read, Write};
use std::time::{Duration as StdDuration, SystemTime, UNIX_EPOCH};

fn window_seconds(kind: &str) -> f64 {
    if kind == "five_hour" {
        5.0 * 3600.0
    } else {
        7.0 * 86400.0
    }
}

fn window_duration(kind: &str) -> Duration {
    if kind == "five_hour" {
        Duration::hours(5)
    } else {
        Duration::days(7)
    }
}

/// When the window would reach 100% at the pace used since it opened; None if it lasts until the reset,
/// or if it opened too recently for the pace to mean anything (the first 10% of the window).
pub fn runs_out(
    pct: f64,
    reset: chrono::DateTime<chrono::FixedOffset>,
    kind: &str,
    now: chrono::DateTime<Utc>,
) -> Option<chrono::DateTime<Utc>> {
    let start = reset.with_timezone(&Utc) - window_duration(kind);
    let elapsed = (now - start).num_microseconds().unwrap_or(0) as f64 / 1e6;
    if pct <= 0.0 || pct >= 100.0 || elapsed < window_seconds(kind) * 0.1 {
        return None;
    }
    let secs = elapsed * (100.0 - pct) / pct;
    let end = now + Duration::microseconds((secs * 1e6).round() as i64);
    if end < reset.with_timezone(&Utc) {
        Some(end)
    } else {
        None
    }
}

pub fn label(lang: &str, kind: &str, pct: f64, end: Option<chrono::DateTime<Utc>>) -> String {
    let es = lang == "es";
    let name = if kind == "five_hour" {
        "5h"
    } else if es {
        "semana"
    } else {
        "week"
    };
    let mut text = format!("{} {}%", name, pf(pct, 0));
    if let Some(e) = end {
        let local = timeutil::to_local(e.fixed_offset());
        let when = local.format("%H:%M").to_string();
        let mut when = when;
        if kind == "seven_day" {
            let wd = local.weekday().num_days_from_monday() as usize;
            let days_es = ["lun", "mar", "mié", "jue", "vie", "sáb", "dom"];
            let days_en = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
            when = format!("{} {}", if es { days_es[wd] } else { days_en[wd] }, when);
        }
        text.push_str(&format!(
            " · {} {}",
            if es { "se agota" } else { "runs out" },
            when
        ));
    }
    text
}

/// Claude Code calls the statusLine several times per reply: the file is not written again for each one.
const SEEN_EVERY_MS: i64 = 5 * 60 * 1000;

pub fn main(args: &[String]) {
    // Paths::new() looks for Claude's folders, which on WSL means walking the Windows disks
    let out_path = join(&crate::paths::base_dir(), "plan.json");
    let lang_raw = std::env::var("TOKENOMETRO_LANG")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "en".to_string());
    let lang = take_chars(&lang_raw, 2).to_lowercase();

    let mut raw: Vec<u8> = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut raw);
    let tee = args.iter().any(|a| a == "--tee");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let source = if text.is_empty() {
        "{}".to_string()
    } else {
        text.clone()
    };
    let d: Value = serde_json::from_str(&source).unwrap_or(Value::Object(Obj::new()));
    let d_obj = d.as_object();
    let rl = d_obj
        .and_then(|m| m.get("rate_limits"))
        .filter(|v| py_truthy(v))
        .and_then(|v| v.as_object());
    struct Limit {
        kind: String,
        percent_used: Value,
        reset_text: String,
        reset: chrono::DateTime<chrono::FixedOffset>,
    }
    let mut limits: Vec<Limit> = Vec::new();
    for kind in ["five_hour", "seven_day"] {
        let w = rl
            .and_then(|m| m.get(kind))
            .filter(|v| py_truthy(v))
            .and_then(|v| v.as_object());
        let Some(w) = w else { continue };
        match w.get("used_percentage") {
            None | Some(Value::Null) => continue,
            _ => {}
        }
        let resets_v = w.get("resets_at");
        let secs = match resets_v {
            Some(v) => match py_float(v) {
                Some(f) if f.is_finite() => f,
                _ => continue,
            },
            None => continue,
        };
        let whole = secs.floor();
        if whole < i64::MIN as f64 || whole > i64::MAX as f64 {
            continue;
        }
        let nanos = ((secs - whole) * 1e9).round().clamp(0.0, 999_999_999.0) as u32;
        let Some(reset_utc) = Utc.timestamp_opt(whole as i64, nanos).single() else {
            continue;
        };
        let reset = reset_utc.fixed_offset();
        let reset_text = format!("{}.000Z", reset.format("%Y-%m-%dT%H:%M:%S"));
        limits.push(Limit {
            kind: kind.to_string(),
            percent_used: w.get("used_percentage").cloned().unwrap_or(Value::Null),
            reset_text,
            reset,
        });
    }
    let old: Value = std::fs::read_to_string(&out_path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let stored: Vec<Value> = old
        .get("limits")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    // an idle session still reports what it last saw: within one window usage only grows
    let mut arr = stored.clone();
    for x in &limits {
        let new = obj! {
            "kind" => val_s(&x.kind),
            "percentUsed" => x.percent_used.clone(),
            "resetsAt" => val_s(&x.reset_text),
        };
        let Some(i) = arr
            .iter()
            .position(|o| o.get("kind").and_then(Value::as_str) == Some(x.kind.as_str()))
        else {
            arr.push(new);
            continue;
        };
        let reset = arr[i].get("resetsAt").and_then(Value::as_str).unwrap_or("");
        let pct = arr[i].get("percentUsed").and_then(py_float).unwrap_or(0.0);
        let newer_window = x.reset_text.as_str() > reset;
        if newer_window || (x.reset_text == reset && py_float(&x.percent_used).unwrap_or(0.0) > pct)
        {
            arr[i] = new;
        }
    }
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let old_ms = |k: &str| old.get(k).and_then(Value::as_i64);
    let changed = arr != stored;
    let same = limits.iter().any(|x| {
        x.reset > Utc::now()
            && arr.iter().any(|o| {
                o.get("kind").and_then(Value::as_str) == Some(x.kind.as_str())
                    && o.get("resetsAt").and_then(Value::as_str) == Some(x.reset_text.as_str())
                    && o.get("percentUsed").and_then(py_float) == py_float(&x.percent_used)
            })
    });
    let seen = old_ms("seen").or(old_ms("at")).unwrap_or(0);
    // the same % again is also a reading, or a plan that hardly moves would look like a source that stopped.
    // `at` stays: each one is a row of plan_hist, and the same % with more spent would raise the estimated cap
    if changed || (same && now_ms - seen >= SEEN_EVERY_MS) {
        let at_ms = old_ms("at").filter(|_| !changed).unwrap_or(now_ms);
        let payload = obj! {
            "limits" => Value::Array(arr), "at" => val_i(at_ms), "seen" => val_i(now_ms)
        };
        let text = dumps_ascii(&payload);
        if let Some(parent) = std::path::Path::new(&out_path).parent() {
            let name = format!(".plan-{}.tmp", token_hex16());
            let tmp = parent.join(name);
            let write_it = || -> std::io::Result<()> {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    let mut f = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&tmp)?;
                    f.write_all(text.as_bytes())?;
                }
                #[cfg(not(unix))]
                {
                    let mut f = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&tmp)?;
                    f.write_all(text.as_bytes())?;
                }
                Ok(())
            };
            match write_it() {
                Ok(()) => {
                    if std::fs::rename(&tmp, &out_path).is_err() {
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
                Err(_) => {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }
    // keep the unused import honest when compiling without unix cfg
    let _ = StdDuration::from_secs(0);
    if tee {
        // Python reads stdin and writes stdout in text mode: newlines get os.linesep on Windows.
        let shown = text_newlines(&String::from_utf8_lossy(&raw));
        let _ = std::io::stdout().write_all(shown.as_bytes());
        let _ = std::io::stdout().flush();
        return;
    }
    let now = Utc::now();
    let mut parts: Vec<String> = Vec::new();
    for x in &limits {
        let Some(pct) = py_float(&x.percent_used) else {
            continue;
        };
        let end = runs_out(pct, x.reset, &x.kind, now);
        parts.push(label(&lang, &x.kind, pct, end));
    }
    print_text(&parts.join("  "));
}
