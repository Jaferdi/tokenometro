//! Recommendations: benchmark, history, study funnel, autopilot, the turn-by-turn detectors and the cards.
use crate::obj;

use crate::config::{agent_name, App, Ctx, OTHERS};
use crate::data::{fmt_tok, own_agents, plain_plugins, Lists};
use crate::db::{self, f, s, seen_since, SqlArg};
use crate::ingest::{known_agent_meta, tool_prefix};
use crate::paths;
use crate::prices::{price_f, price_of, qualify};
use crate::pyfmt::*;
use crate::settings::{self, apply_items, in_apply};
use crate::timeutil::{self, local, parse_date, total_seconds};
use chrono::{DateTime, FixedOffset, Utc};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

pub type Rec = Obj;

pub const BENCH_DAYS: i64 = 7;
pub const BENCH_WINDOW: i64 = 14;
pub const BENCH_MARGIN: f64 = 25.0;

fn t_str<'a>(t: &'a Obj, k: &str) -> &'a str {
    t.get(k).and_then(|v| v.as_str()).unwrap_or("")
}

// ---------------------------------------------------------------- benchmark

/// Benchmark of an applied improvement: the mean before the change against the mean since.
pub fn _benchmark(
    before: Option<f64>,
    after: Option<f64>,
    days: i64,
    day: Option<&str>,
    unit: &str,
) -> Rec {
    let pct = match (after, before) {
        (Some(a), Some(b)) if b != 0.0 => Some(100.0 * (a - b) / b),
        _ => None,
    };
    let v = if after.is_none() || before.is_none() {
        "nobase"
    } else if days < BENCH_DAYS {
        "waiting"
    } else if before == Some(0.0) {
        if after == Some(0.0) {
            "same"
        } else {
            "worse"
        }
    } else {
        let p = pct.unwrap_or(0.0);
        if p <= -BENCH_MARGIN {
            "better"
        } else if p >= BENCH_MARGIN {
            "worse"
        } else {
            "same"
        }
    };
    let mut m = Obj::new();
    m.insert(
        "before".to_string(),
        before.map(val_f).unwrap_or(Value::Null),
    );
    m.insert("after".to_string(), after.map(val_f).unwrap_or(Value::Null));
    m.insert("pct".to_string(), pct.map(val_f).unwrap_or(Value::Null));
    m.insert("days".to_string(), val_i(days));
    m.insert("verdict".to_string(), val_s(v));
    m.insert("unit".to_string(), val_s(unit));
    m.insert("day".to_string(), day.map(val_s).unwrap_or(Value::Null));
    m
}

/// One line for a benchmark: «12,30 $ → 4,10 $ (-67%) · funciona».
pub fn benchmark_text(ctx: &Ctx, app: &App, bm: &Obj) -> String {
    let es = ctx.is_es(app);
    let unit = match bm.get("unit") {
        Some(v) if py_truthy(v) => py_str_value(v),
        _ => "money".to_string(),
    };
    let fmt = |v: f64| -> String {
        if unit == "money" {
            ctx.money(app, v, 2)
        } else if unit == "percent" {
            format!("{}%", ctx.fnum(app, v, 1))
        } else {
            format!("{}{}", ctx.fnum(app, v, 1), ctx.tr(app, "/day", "/día"))
        }
    };
    let mut parts: Vec<String> = Vec::new();
    let before = bm.get("before").filter(|v| !v.is_null()).and_then(num_f);
    let after = bm.get("after").filter(|v| !v.is_null()).and_then(num_f);
    if let (Some(b), Some(a)) = (before, after) {
        let pct = bm.get("pct").filter(|v| !v.is_null()).and_then(num_f);
        let mut s = format!("{} → {}", fmt(b), fmt(a));
        if let Some(p) = pct {
            s.push_str(&format!(
                " ({}{}%)",
                if p > 0.0 { "+" } else { "" },
                ctx.fnum(app, p, 0)
            ));
        }
        parts.push(s);
    } else if let Some(a) = after {
        let f = fmt(a);
        parts.push(if es {
            format!("{} después del cambio", f)
        } else {
            format!("{} after the change", f)
        });
    }
    let verdict = bm.get("verdict").map(py_str_value).unwrap_or_default();
    let days = bm.get("days").and_then(num_i).unwrap_or(0);
    let weeks = bm.get("weeks").is_some_and(py_truthy);
    let word = match verdict.as_str() {
        "better" if weeks => ctx
            .tr(
                app,
                "last 7 days vs the 21 before: down",
                "últimos 7 días frente a los 21 anteriores: baja",
            )
            .to_string(),
        "same" if weeks => ctx
            .tr(
                app,
                "last 7 days vs the 21 before: no clear change",
                "últimos 7 días frente a los 21 anteriores: sin cambio claro",
            )
            .to_string(),
        "worse" if weeks => ctx
            .tr(
                app,
                "last 7 days vs the 21 before: up",
                "últimos 7 días frente a los 21 anteriores: sube",
            )
            .to_string(),
        "nobase" if weeks => ctx
            .tr(
                app,
                "no data from the three weeks before",
                "sin datos de las tres semanas anteriores",
            )
            .to_string(),
        "waiting" => {
            if es {
                format!("midiendo: {} de {} día(s)", days, BENCH_DAYS)
            } else {
                format!("measuring: {} of {} day(s)", days, BENCH_DAYS)
            }
        }
        "better" => ctx.tr(app, "working", "funciona").to_string(),
        "same" => ctx
            .tr(app, "no clear change", "sin cambio claro")
            .to_string(),
        "worse" => ctx.tr(app, "not improving", "no mejora").to_string(),
        "nobase" => ctx
            .tr(
                app,
                "no data from before the change",
                "sin datos de antes del cambio",
            )
            .to_string(),
        _ => String::new(),
    };
    parts.push(word);
    parts
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Benchmark of a card from its [(day, status, impact)] snapshots. None if there is nothing to compare.
pub fn _bench_rows(
    rows: &[(String, String, Option<f64>)],
    day: Option<&str>,
    turns: &[(String, f64)],
) -> Option<Rec> {
    let mut day = day.filter(|d| !d.is_empty()).map(|d| d.to_string());
    if day.is_none() {
        for (d, st, _imp) in rows.iter().rev() {
            if st == "warn" || st == "ok" {
                day = Some(d.clone());
            } else {
                break;
            }
        }
    }
    let day = day?;
    let day_date = parse_date(&day)?;
    let after: Vec<(&str, f64)> = rows
        .iter()
        // a snapshot of that day where the card is still pending was taken before the change
        .filter(|(d, st, _)| d.as_str() > day.as_str() || (*d == day && st != "todo"))
        .filter_map(|(d, _, imp)| Some((d.as_str(), (*imp)?)))
        .collect();
    let last = after.last()?.0.to_string();
    // each snapshot covers the 7 days up to it: the first ones still hold days before the change
    let clean_from = (day_date + chrono::Duration::days(BENCH_DAYS - 1))
        .format("%Y-%m-%d")
        .to_string();
    let clean: Vec<f64> = after
        .iter()
        .filter(|(d, _)| *d >= clean_from.as_str())
        .map(|(_, v)| *v)
        .collect();
    let lo = (day_date - chrono::Duration::days(BENCH_WINDOW))
        .format("%Y-%m-%d")
        .to_string();
    let before: Vec<f64> = rows
        .iter()
        .filter(|(d, _, imp)| {
            d.as_str() >= lo.as_str() && d.as_str() < day.as_str() && imp.is_some()
        })
        .map(|(_, _, imp)| imp.unwrap())
        .collect();
    let before_mean = if before.is_empty() {
        None
    } else {
        Some(before.iter().sum::<f64>() / before.len() as f64)
    };
    let used: Vec<f64> = if clean.is_empty() {
        after.iter().map(|(_, v)| *v).collect()
    } else {
        clean.clone()
    };
    let mut after_mean = used.iter().sum::<f64>() / used.len() as f64;
    let mut before_mean = before_mean;
    // using Claude less is not an improvement: compare at the same number of turns per day
    let from = (day_date - chrono::Duration::days(BENCH_WINDOW + BENCH_DAYS - 1))
        .format("%Y-%m-%d")
        .to_string();
    let per_day = |a: &str, b: &str| -> f64 {
        let inside: Vec<&(String, f64)> = turns
            .iter()
            .filter(|(d, _)| d.as_str() >= a && d.as_str() < b)
            .collect();
        let first = turns.first().map_or(a, |(d, _)| d.as_str()).max(a);
        let days = match (parse_date(first), parse_date(b)) {
            (Some(x), Some(y)) => timeutil::days_between(y, x).max(1),
            _ => 1,
        };
        inside.iter().map(|(_, n)| n).sum::<f64>() / days as f64
    };
    let after_end = parse_date(&last).map(|d| {
        (d + chrono::Duration::days(1))
            .format("%Y-%m-%d")
            .to_string()
    })?;
    let (was, is) = (per_day(&from, &day), per_day(&day, &after_end));
    if was > 0.0 {
        if is > 0.0 {
            after_mean *= was / is;
        } else {
            before_mean = None;
        }
    }
    let mut seen = after.len() as i64;
    if clean.is_empty() {
        seen = seen.min(BENCH_DAYS - 1);
    }
    Some(_benchmark(
        before_mean,
        Some(after_mean),
        seen,
        Some(&day),
        "money",
    ))
}

/// Main conversation turns of each day, oldest first.
pub(crate) fn daily_turns(con: &rusqlite::Connection) -> Result<Vec<(String, f64)>, String> {
    let rows = db::q(
        con,
        "SELECT day, COUNT(*) n FROM msgs WHERE sidechain=0 AND day<>'' GROUP BY day ORDER BY day",
        &[],
    )?;
    Ok(rows
        .iter()
        .map(|r| (str_of(r, "day"), f_of(r, "n")))
        .collect())
}

type BenchHist = Vec<(String, Vec<(String, String, Option<f64>)>)>;

fn bench_hist(con: &rusqlite::Connection) -> Result<BenchHist, String> {
    let rows = db::q(
        con,
        "SELECT id, day, status, impact FROM recs_hist ORDER BY day",
        &[],
    )?;
    let mut hist: BenchHist = Vec::new();
    for r in &rows {
        let rid = str_of(r, "id");
        let entry = (
            str_of(r, "day"),
            str_of(r, "status"),
            r.get("impact").and_then(num_f),
        );
        if let Some(h) = hist.iter_mut().find(|(id, _)| *id == rid) {
            h.1.push(entry);
        } else {
            hist.push((rid, vec![entry]));
        }
    }
    Ok(hist)
}

/// Benchmark of a card from its [(day, status, impact)] snapshots. None if there is nothing to compare.
/// (Python's _bench_rows; kept separate from benchmark management code.)
pub fn attach_benchmark(con: &rusqlite::Connection, recs: &mut [Rec]) -> Result<(), String> {
    let hist = bench_hist(con)?;
    let turns = daily_turns(con)?;
    for x in recs.iter_mut() {
        if !x.contains_key("benchmark") {
            x.insert("benchmark".to_string(), Value::Null);
        }
        let status = str_of(x, "status");
        let is_none = matches!(x.get("benchmark"), Some(Value::Null) | None);
        if is_none && (status == "warn" || status == "ok") {
            let id = str_of(x, "id");
            let h = hist
                .iter()
                .find(|(rid, _)| *rid == id)
                .map(|(_, h)| h.clone())
                .unwrap_or_default();
            let applied_day = x
                .get("applied")
                .and_then(|v| if v.is_object() { v.as_object() } else { None })
                .and_then(|m| m.get("day"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let bm = _bench_rows(&h, applied_day.as_deref(), &turns);
            x.insert(
                "benchmark".to_string(),
                bm.map(Value::Object).unwrap_or(Value::Null),
            );
        }
    }
    Ok(())
}

pub fn attach_benchmark_texts(ctx: &Ctx, app: &App, recs: &mut [Rec]) {
    for x in recs.iter_mut() {
        // once the setting is in place the card must not keep asking for it
        let id = str_of(x, "id");
        if x.contains_key("applied")
            && matches!(id.as_str(), "ttl-5m" | "ttl-1h" | "subagent-model")
        {
            x.insert(
                "action".to_string(),
                val_s(ctx.tr(
                    app,
                    "Nothing to do: the setting is already in place.",
                    "Nada que hacer: el ajuste ya está puesto.",
                )),
            );
            x.insert("prompt".to_string(), val_s(""));
        }
        let text = match x.get("benchmark") {
            Some(Value::Object(bm)) if !bm.is_empty() => Some(benchmark_text(ctx, app, bm)),
            _ => None,
        };
        if let Some(t) = text {
            if let Some(Value::Object(bm)) = x.get_mut("benchmark") {
                bm.insert("text".to_string(), val_s(&t));
            }
        }
    }
}

pub fn attach_history(con: &rusqlite::Connection, recs: &mut [Rec]) -> Result<(), String> {
    let rows = db::q(
        con,
        "SELECT id, day, status, impact, metric FROM recs_hist ORDER BY day",
        &[],
    )?;
    let mut by: Vec<(String, Vec<Obj>)> = Vec::new();
    for r in &rows {
        let id = str_of(r, "id");
        let entry = obj! {
            "d" => r.get("day").cloned().unwrap_or(Value::Null),
            "s" => r.get("status").cloned().unwrap_or(Value::Null),
            "i" => r.get("impact").cloned().unwrap_or(Value::Null),
            "m" => r.get("metric").cloned().unwrap_or(Value::Null),
        };
        let entry = match entry {
            Value::Object(m) => m,
            _ => Obj::new(),
        };
        if let Some(h) = by.iter_mut().find(|(rid, _)| *rid == id) {
            h.1.push(entry);
        } else {
            by.push((id, vec![entry]));
        }
    }
    let now = timeutil::now_local();
    let today = now.format("%Y-%m-%d").to_string();
    let week = (now - chrono::Duration::days(7))
        .format("%Y-%m-%d")
        .to_string();
    let pend = ["todo", "warn"];
    for x in recs.iter_mut() {
        let id = str_of(x, "id");
        let h = by
            .iter()
            .find(|(rid, _)| *rid == id)
            .map(|(_, h)| h.clone())
            .unwrap_or_default();
        let hist: Vec<Value> = h
            .iter()
            .rev()
            .take(14)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|e| {
                obj! {
                    "d" => e.get("d").cloned().unwrap_or(Value::Null),
                    "s" => e.get("s").cloned().unwrap_or(Value::Null),
                }
            })
            .collect();
        x.insert("hist".to_string(), Value::Array(hist));
        let x_pend = pend.contains(&str_of(x, "status").as_str());
        let mut since: Option<String> = None;
        for e in h.iter().rev() {
            // a day with snapshots but none of this card: it was gone, so the wait starts after it
            if let Some(next) = since.as_deref() {
                let d = str_of(e, "d");
                if rows.iter().any(|r| {
                    let day = str_of(r, "day");
                    day > d && day.as_str() < next
                }) {
                    break;
                }
            }
            let e_pend = pend.contains(&str_of(e, "s").as_str());
            // applied and under review is not the same wait as never applied
            if e_pend != x_pend || (x_pend && str_of(e, "s") != str_of(x, "status")) {
                break;
            }
            since = opt_str(e, "d");
        }
        x.insert(
            "since".to_string(),
            since.map(|x| val_s(&x)).unwrap_or(Value::Null),
        );
        let old = h.iter().find(|e| {
            let d = str_of(e, "d");
            d.as_str() >= week.as_str() && d.as_str() < today.as_str()
        });
        let trend = match old {
            Some(e) => Value::Object(
                match obj! {
                    "d" => e.get("d").cloned().unwrap_or(Value::Null),
                    "m" => e.get("m").cloned().unwrap_or(Value::Null),
                    "i" => e.get("i").cloned().unwrap_or(Value::Null),
                } {
                    Value::Object(m) => m,
                    _ => Obj::new(),
                },
            ),
            None => Value::Null,
        };
        x.insert("trend".to_string(), trend);
    }
    Ok(())
}

/// Mark what can be applied with one click and, for what was, compare its metric before and after that day.
pub fn attach_applied(
    con: &rusqlite::Connection,
    app: &App,
    recs: &mut [Rec],
) -> Result<(), String> {
    let done_rows = db::q(con, "SELECT id, day FROM applied", &[])?;
    let auto_rows = db::q(
        con,
        "SELECT id, day FROM auto_applied WHERE verdict IS NOT 'undone'",
        &[],
    )?;
    let done: Vec<(String, Option<String>)> = done_rows
        .iter()
        .map(|r| (str_of(r, "id"), opt_str(r, "day")))
        .collect();
    let auto: HashSet<(String, Option<String>)> = auto_rows
        .iter()
        .map(|r| (str_of(r, "id"), opt_str(r, "day")))
        .collect();
    for x in recs.iter_mut() {
        let id = str_of(x, "id");
        let mut a = done.iter().find(|(rid, _)| *rid == id);
        if a.is_some() && !crate::settings::in_force(app, &id) {
            a = None;
            x.insert("withdrawn".to_string(), Value::Bool(true));
        }
        let can_apply = in_apply(&id)
            && a.is_none()
            && str_of(x, "status") == "todo"
            && !x.get("no_apply").map(py_truthy).unwrap_or(false);
        x.insert("can_apply".to_string(), Value::Bool(can_apply));
        if let Some(items) = apply_items(&id) {
            let change = items
                .iter()
                .map(|(k, v)| {
                    format!(
                        "{}: {}",
                        k.split('.').next_back().unwrap_or(k),
                        dumps_ascii(v)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            x.insert("change".to_string(), val_s(&change));
        }
        if let Some((_, Some(day))) = a {
            let m = db::q(
                con,
                "SELECT AVG(CASE WHEN day < ? THEN metric END) before, AVG(CASE WHEN day >= date(?, '+6 days') AND day > ? THEN metric END) after,\
                 SUM(day > ?) days FROM recs_hist WHERE id=? AND day >= date(?, '-14 days')",
                &[s(day), s(day), s(day), s(day), s(&id), s(day)],
            )?;
            let m = m.first().cloned().unwrap_or_default();
            let days = match m.get("days") {
                Some(Value::Number(n)) if n.as_i64().map(|x| x != 0).unwrap_or(false) => {
                    m.get("days").cloned().unwrap()
                }
                Some(Value::Number(n)) if n.as_f64().map(|x| x != 0.0).unwrap_or(false) => {
                    m.get("days").cloned().unwrap()
                }
                _ => val_i(0),
            };
            let applied = obj! {
                "day" => val_s(day),
                "before" => m.get("before").cloned().unwrap_or(Value::Null),
                "after" => m.get("after").cloned().unwrap_or(Value::Null),
                "days" => days,
                "auto" => Value::Bool(auto.contains(&(id.clone(), Some(day.clone())))),
            };
            x.insert("applied".to_string(), applied);
        }
    }
    Ok(())
}

/// Estimated savings of what was applied from the dashboard, in dollars. Each snapshot already covers 7 days,
/// so the daily rate is a seventh of the drop and it is multiplied by calendar days: adding the snapshots up
/// would count the same money up to 7 times.
pub fn savings(con: &rusqlite::Connection, recs: &[Rec]) -> Result<Value, String> {
    let hist = bench_hist(con)?;
    let turns = daily_turns(con)?;
    let today = timeutil::today_local();
    let mut items: Vec<Value> = Vec::new();
    let (mut total, mut per_day, mut waiting) = (0.0, 0.0, 0);
    let mut since = Value::Null;
    for r in &db::q(con, "SELECT id, day FROM applied ORDER BY day, id", &[])? {
        if recs
            .iter()
            .any(|x| str_of(x, "id") == str_of(r, "id") && x.contains_key("withdrawn"))
        {
            continue;
        }
        let id = str_of(r, "id");
        let day = str_of(r, "day");
        let Some(date) = parse_date(&day) else {
            continue;
        };
        let bm = hist
            .iter()
            .find(|(rid, _)| *rid == id)
            .and_then(|(_, h)| _bench_rows(h, Some(&day), &turns));
        // no snapshot since the change yet: it is still being measured
        let verdict = bm
            .as_ref()
            .map_or("waiting".to_string(), |b| str_of(b, "verdict"));
        let mean = |k: &str| bm.as_ref().and_then(|b| b.get(k)).and_then(num_f);
        let rate = match (verdict.as_str(), mean("before"), mean("after")) {
            ("better", Some(b), Some(a)) => (b - a) / 7.0,
            _ => 0.0,
        };
        let saved = rate * timeutil::days_between(today, date).max(0) as f64;
        if verdict == "better" && since.is_null() {
            since = val_s(&day);
        }
        if verdict == "waiting" {
            waiting += 1;
        }
        total += saved;
        per_day += rate;
        let title = recs
            .iter()
            .find(|x| str_of(x, "id") == id)
            .map_or(id.clone(), |x| str_of(x, "title"));
        items.push(obj! {
            "id" => val_s(&id),
            "title" => val_s(&title),
            "day" => val_s(&day),
            "total" => val_f(saved),
            "per_day" => val_f(rate),
            "verdict" => val_s(&verdict),
        });
    }
    for r in &db::q(con, "SELECT SUM(total) t FROM closed_savings", &[])? {
        total += r.get("t").and_then(num_f).unwrap_or(0.0);
    }
    Ok(obj! {
        "total" => val_f(total),
        "per_day" => val_f(per_day),
        "since" => since,
        "waiting" => val_i(waiting),
        "items" => Value::Array(items),
    })
}

// ---------------------------------------------------------------- study funnel

pub const STUDY_DAYS: i64 = 3;
pub const STUDY_SESSIONS: i64 = 3;
pub const STUDY_SHARE: f64 = 0.01;
pub const STUDY_FLOOR: f64 = 0.25;
pub const STUDY_CAP: f64 = 2.0;

/// A pending card is only recommended once it holds up.
pub fn funnel(
    con: &rusqlite::Connection,
    ctx: &Ctx,
    app: &App,
    recs: &mut [Rec],
    span: f64,
    week_cost: f64,
) -> Result<(), String> {
    let today = timeutil::today_local();
    let week = (today - chrono::Duration::days(6))
        .format("%Y-%m-%d")
        .to_string();
    let seen_rows = db::q(
        con,
        "SELECT id, COUNT(*) FROM recs_hist WHERE day >= ? AND status IN ('todo', 'warn') GROUP BY id",
        &[s(&week)],
    )?;
    let seen: Vec<(String, i64)> = seen_rows
        .iter()
        .map(|r| (str_of(r, "id"), i_of(r, "COUNT(*)")))
        .collect();
    let last_rows = db::q(
        con,
        "SELECT id, COALESCE(impact, metric) impact FROM recs_hist h WHERE day = (SELECT MAX(day) FROM recs_hist WHERE id = h.id)",
        &[],
    )?;
    let last: Vec<(String, Option<f64>)> = last_rows
        .iter()
        .map(|r| (str_of(r, "id"), r.get("impact").and_then(num_f)))
        .collect();
    let gone_rows = db::q(con, "SELECT id, impact FROM dismissed", &[])?;
    let gone: Vec<(String, Option<f64>)> = gone_rows
        .iter()
        .map(|r| (str_of(r, "id"), r.get("impact").and_then(num_f)))
        .collect();
    let floor = STUDY_FLOOR.max((STUDY_SHARE * week_cost).min(STUDY_CAP));
    for x in recs.iter_mut() {
        x.insert("missing".to_string(), Value::Array(Vec::new()));
        x.insert("stage".to_string(), val_s("shown"));
        if str_of(x, "status") != "todo" {
            continue;
        }
        let id = str_of(x, "id");
        if let Some((_, was)) = gone.iter().find(|(rid, _)| *rid == id) {
            let now = last
                .iter()
                .find(|(rid, _)| *rid == id)
                .and_then(|(_, v)| *v);
            let doubling = match (was, now) {
                (Some(w), Some(n)) if *w != 0.0 && n != 0.0 => n >= 2.0 * w,
                // dismissed at zero: back as soon as there is something again
                (Some(w), Some(n)) if *w == 0.0 => n > 0.0,
                _ => false,
            };
            if !doubling {
                x.insert("stage".to_string(), val_s("dismissed"));
                continue;
            }
            db::exec(con, "DELETE FROM dismissed WHERE id=?", &[s(&id)])?;
        }
        let mut missing: Vec<Value> = Vec::new();
        let n = seen
            .iter()
            .find(|(rid, _)| *rid == id)
            .map(|(_, n)| *n)
            .unwrap_or(0);
        if n < STUDY_DAYS {
            missing.push(val_s(&ctx.trf(
                app,
                format!("seen on {} of the last 7 days; needs {}", n, STUDY_DAYS),
                format!("vista {} de los últimos 7 días; necesita {}", n, STUDY_DAYS),
            )));
        }
        if let Some(impact) = x.get("impact").filter(|v| !v.is_null()).and_then(num_f) {
            // an amount counted only since a date is spread over those days, not over the period
            let days = x
                .get("impact_since")
                .and_then(Value::as_str)
                .and_then(|d| d.get(..10))
                .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                .map_or(span, |d| {
                    (((today - d).num_days() + 1) as f64).clamp(1.0, span.max(1.0))
                });
            let wk = impact / days * 7.0;
            if wk < floor {
                missing.push(val_s(&ctx.trf(
                    app,
                    format!(
                        "saves about {}/week; needs {}/week for your spend",
                        ctx.money(app, wk, 2),
                        ctx.money(app, floor, 2)
                    ),
                    format!(
                        "ahorra unos {}/semana; con tu gasto necesita {}/semana",
                        ctx.money(app, wk, 2),
                        ctx.money(app, floor, 2)
                    ),
                )));
            }
        }
        let smp = match x.get("sample") {
            Some(Value::Object(m)) => Some(m.clone()),
            _ => None,
        };
        if let Some(smp) = smp {
            if let Some(sess_v) = smp.get("sessions").filter(|v| !v.is_null()) {
                let sessions = num_f(sess_v).unwrap_or(0.0);
                let days = smp.get("days").and_then(num_f).unwrap_or(0.0);
                // looking at one day, asking for two would keep every card under study
                if sessions < STUDY_SESSIONS as f64 || (days < 2.0 && span > 1.0) {
                    let sv = py_str_value(sess_v);
                    let dv = smp
                        .get("days")
                        .map(py_str_value)
                        .unwrap_or_else(|| "0".to_string());
                    missing.push(val_s(&ctx.trf(
                        app,
                        format!(
                            "found in {} session(s) on {} day(s); needs {} on 2 days",
                            sv, dv, STUDY_SESSIONS
                        ),
                        format!(
                            "encontrada en {} sesión(es) y {} día(s); necesita {} en 2 días",
                            sv, dv, STUDY_SESSIONS
                        ),
                    )));
                }
            }
        }
        if !missing.is_empty() {
            x.insert("missing".to_string(), Value::Array(missing));
            x.insert("stage".to_string(), val_s("study"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- dismissed / restore

pub fn _rec_id(rid: &str) -> Result<String, String> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\A[a-z0-9-]{1,40}\z").unwrap());
    if !re.is_match(rid) {
        return Err("unknown recommendation".to_string());
    }
    Ok(rid.to_string())
}

/// «Not for me»: hidden until its cost doubles; the last snapshot's impact is the reference.
pub fn dismiss_rec(app: &App, rid: &str) -> Result<(), String> {
    let rid = _rec_id(rid)?;
    let con = db::connect(app)?;
    let row = db::q(
        &con,
        "SELECT COALESCE(impact, metric) impact FROM recs_hist WHERE id=? ORDER BY day DESC LIMIT 1",
        &[s(&rid)],
    )?;
    let impact = row
        .first()
        .and_then(|r| r.get("impact"))
        .cloned()
        .unwrap_or(Value::Null);
    let today = timeutil::today_local().format("%Y-%m-%d").to_string();
    db::exec(
        &con,
        "INSERT OR REPLACE INTO dismissed(id, day, impact) VALUES (?, ?, ?)",
        &[s(&rid), s(&today), db::from_json(&impact)],
    )?;
    Ok(())
}

pub fn restore_rec(app: &App, rid: &str) -> Result<(), String> {
    let rid = _rec_id(rid)?;
    let con = db::connect(app)?;
    db::exec(&con, "DELETE FROM dismissed WHERE id=?", &[s(&rid)])?;
    Ok(())
}

// ---------------------------------------------------------------- autopilot

fn env_default_auto_apply() -> String {
    let v = crate::paths::tenv("AUTO_APPLY", "0").trim().to_lowercase();
    if ["1", "true", "yes", "on"].contains(&v.as_str()) {
        "1"
    } else {
        "0"
    }
    .to_string()
}

pub(crate) fn pref(con: &rusqlite::Connection, key: &str, default: &str) -> Result<String, String> {
    let rows = db::q(con, "SELECT value FROM prefs WHERE key=?", &[s(key)])?;
    Ok(rows
        .first()
        .and_then(|r| r.get("value"))
        .map(|v| match v {
            Value::String(x) => x.clone(),
            Value::Null => default.to_string(),
            other => py_str_value(other),
        })
        .unwrap_or_else(|| default.to_string()))
}

/// Autopilot, off by default.
pub fn auto_apply_on(con: Option<&rusqlite::Connection>, app: &App) -> Result<bool, String> {
    let default = env_default_auto_apply();
    let on = match con {
        Some(c) => pref(c, "auto_apply", &default)? == "1",
        None => {
            let c = db::connect(app)?;
            pref(&c, "auto_apply", &default)? == "1"
        }
    };
    Ok(on)
}

/// Dashboard switch for the autopilot: '1' or '0'.
/// Undone by the user, applied by the autopilot or by hand: the autopilot leaves it alone.
pub fn reject(app: &App, rid: &str) -> Result<(), String> {
    let con = db::connect(app)?;
    db::exec(
        &con,
        "INSERT OR REPLACE INTO auto_applied(id, day, verdict) VALUES(?,?,'undone')",
        &[
            s(rid),
            s(&timeutil::today_local().format("%Y-%m-%d").to_string()),
        ],
    )?;
    Ok(())
}

pub fn set_auto_apply(app: &App, v: &str) -> Result<bool, String> {
    let v = v.trim().to_lowercase();
    if !["0", "1", "true", "false", "on", "off"].contains(&v.as_str()) {
        return Err("auto_apply must be 1 or 0".to_string());
    }
    let on = if ["1", "true", "on"].contains(&v.as_str()) {
        "1"
    } else {
        "0"
    };
    let con = db::connect(app)?;
    db::exec(
        &con,
        "INSERT OR REPLACE INTO prefs(key, value) VALUES('auto_apply', ?)",
        &[s(on)],
    )?;
    Ok(on == "1")
}

/// Autopilot (opt-in): applies by itself the one-click improvements that passed the study filter and benchmarks them.
pub fn auto_apply(app: &App, ctx: &Ctx, recs: Option<&[Rec]>) -> Result<Vec<String>, String> {
    auto_apply_with(app, ctx, recs, &mut std::io::stderr(), &in_apply)
}

/// Same as auto_apply(), writing the "auto-apply/auto-undo error" warnings to `log` and asking
/// `has_apply(id)` whether this version can still undo a change (tests capture stderr and drop a change this way).
pub fn auto_apply_with<W: std::io::Write + ?Sized>(
    app: &App,
    ctx: &Ctx,
    recs: Option<&[Rec]>,
    log: &mut W,
    has_apply: &dyn Fn(&str) -> bool,
) -> Result<Vec<String>, String> {
    if !auto_apply_on(None, app)? {
        return Ok(Vec::new());
    }
    let owned: Vec<Rec>;
    let recs_slice: &[Rec] = match recs {
        Some(r) => r,
        None => {
            let d = crate::data::data(app, ctx, 7, "all", &app.cut_default())?;
            owned = d
                .get("recs")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_object().cloned())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            &owned
        }
    };
    let mut actions: Vec<String> = Vec::new();
    let con = db::connect(app)?;
    let done = db::q(&con, "SELECT id, day, verdict FROM auto_applied", &[])?;
    let by: HashMap<String, &Rec> = recs_slice.iter().map(|x| (str_of(x, "id"), x)).collect();
    let mut failed = false;
    for a in &done {
        let id = str_of(a, "id");
        if !matches!(a.get("verdict"), Some(Value::Null) | None) {
            continue;
        }
        let applied_exists =
            !db::q(&con, "SELECT 1 FROM applied WHERE id=?", &[s(&id)])?.is_empty();
        if !applied_exists {
            // undone by hand: respect it and do not try again
            db::exec(
                &con,
                "UPDATE auto_applied SET verdict='undone' WHERE id=?",
                &[s(&id)],
            )?;
            continue;
        }
        let bm: Obj = by
            .get(&id)
            .and_then(|x| x.get("benchmark"))
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let verdict = bm.get("verdict").map(py_str_value).unwrap_or_default();
        let bm_days = bm.get("days").and_then(num_i).unwrap_or(0);
        if verdict == "better" {
            db::exec(
                &con,
                "UPDATE auto_applied SET verdict='kept' WHERE id=?",
                &[s(&id)],
            )?;
        } else if (verdict == "worse" || verdict == "same") && bm_days >= BENCH_DAYS {
            if !has_apply(&id) {
                // a later version dropped this change, so it can never be undone from here
                db::exec(
                    &con,
                    "UPDATE auto_applied SET verdict='undone' WHERE id=?",
                    &[s(&id)],
                )?;
                let _ = writeln!(
                    log,
                    "auto-undo error ({}): this version can no longer undo it",
                    id
                );
                actions.push(format!("error:{}", id));
                continue;
            }
            if let Err(e) = settings::undo_rec(app, &id) {
                let _ = writeln!(log, "auto-undo error ({}): {}", id, e);
                actions.push(format!("error:{}", id));
                failed = true;
                continue;
            }
            db::exec(
                &con,
                "UPDATE auto_applied SET verdict='undone' WHERE id=?",
                &[s(&id)],
            )?;
            actions.push(format!("undo:{}", id));
        }
    }
    if failed {
        return Ok(actions);
    }
    let cut = (timeutil::today_local() - chrono::Duration::days(BENCH_DAYS))
        .format("%Y-%m-%d")
        .to_string();
    if !db::q(
        &con,
        "SELECT 1 FROM applied WHERE day > ? LIMIT 1",
        &[s(&cut)],
    )?
    .is_empty()
    {
        return Ok(actions);
    }
    let tried_rows = db::q(
        &con,
        "SELECT id FROM auto_applied WHERE verdict='undone'",
        &[],
    )?;
    let tried: HashSet<String> = tried_rows.iter().map(|r| str_of(r, "id")).collect();
    let cand: Vec<&Rec> = recs_slice
        .iter()
        .filter(|x| {
            let id = str_of(x, "id");
            matches!(x.get("can_apply"), Some(Value::Bool(true)))
                && str_of(x, "stage") == "shown"
                && !tried.contains(&id)
        })
        .collect();
    if cand.is_empty() {
        return Ok(actions);
    }
    let mut pick: Option<&Rec> = None;
    let mut pick_impact = 0.0f64;
    for x in cand {
        let imp = x.get("impact").and_then(num_f).unwrap_or(0.0);
        if pick.is_none() || imp > pick_impact {
            pick = Some(x);
            pick_impact = imp;
        }
    }
    let pick = pick.unwrap();
    let pick_id = str_of(pick, "id");
    db::exec(
        &con,
        "INSERT OR REPLACE INTO auto_applied(id, day, verdict) VALUES(?,?,NULL)",
        &[
            s(&pick_id),
            s(&timeutil::today_local().format("%Y-%m-%d").to_string()),
        ],
    )?;
    drop(con);
    if let Err(e) = settings::apply_rec(app, &pick_id) {
        let con = db::connect(app)?;
        db::exec(
            &con,
            "UPDATE auto_applied SET verdict='undone' WHERE id=?",
            &[s(&pick_id)],
        )?;
        let _ = writeln!(log, "auto-apply error ({}): {}", pick_id, e);
        actions.push(format!("error:{}", pick_id));
        return Ok(actions);
    }
    actions.push(format!("apply:{}", pick_id));
    Ok(actions)
}

// ---------------------------------------------------------------- turn-by-turn detectors

#[derive(Clone, Debug)]
pub struct ChainRow {
    pub id: String,
    pub session: String,
    pub day: String,
    pub model: String,
    pub ctx: f64,
    pub cw: f64,
    pub cw5: f64,
    pub cw1h: f64,
    pub cr: f64,
    pub loss: f64,
    pub crp: f64,
    pub miss: Option<String>,
    pub t: Option<DateTime<FixedOffset>>,
    /// Claude summarised the conversation between the previous request and this one
    pub compacted: bool,
}

pub type Chain = Vec<(String, Vec<ChainRow>)>;

/// Main-conversation requests in order, with what each cache write would have cost at the read price.
pub fn main_chain(
    con: &rusqlite::Connection,
    w: &str,
    a: &[SqlArg],
    t: &Obj,
) -> Result<Chain, String> {
    let cr = t_str(t, "cr");
    let loss = format!(
        "({} - {})",
        t_str(t, "cw"),
        cr.replace("cr*", "(cw5+cw1h)*")
    );
    let crp = cr.replace("cr*", "1*");
    let sql = format!(
        "SELECT id, session, ts, day, model, inp+cw5+cw1h+cr ctx, cw5+cw1h cw, cw5, cw1h, cr, {} loss, {} crp, miss FROM msgs WHERE sidechain=0 AND {} ORDER BY session, ts",
        loss, crp, w
    );
    let rows = db::q(con, &sql, a)?;
    let compacts: Vec<(String, DateTime<FixedOffset>)> = db::q(
        con,
        "SELECT session, ts FROM compacts WHERE sidechain=0 AND ts IS NOT NULL",
        &[],
    )?
    .iter()
    .filter_map(|r| {
        Some((
            str_of(r, "session"),
            local(r.get("ts").unwrap_or(&Value::Null))?,
        ))
    })
    .collect();
    let mut by: Chain = Vec::new();
    for r in rows {
        let session = str_of(&r, "session");
        let row = ChainRow {
            id: str_of(&r, "id"),
            session: session.clone(),
            day: str_of(&r, "day"),
            model: str_of(&r, "model"),
            ctx: f_of(&r, "ctx"),
            cw: f_of(&r, "cw"),
            cw5: f_of(&r, "cw5"),
            cw1h: f_of(&r, "cw1h"),
            cr: f_of(&r, "cr"),
            loss: f_of(&r, "loss"),
            crp: f_of(&r, "crp"),
            miss: opt_str(&r, "miss"),
            t: local(r.get("ts").unwrap_or(&Value::Null)),
            compacted: false,
        };
        if let Some(e) = by.last_mut().filter(|(s, _)| *s == session) {
            let mut row = row;
            if let (Some(from), Some(to)) = (e.1.last().and_then(|p| p.t), row.t) {
                row.compacted = compacts
                    .iter()
                    .any(|(s, at)| *s == session && *at > from && *at <= to);
            }
            e.1.push(row);
        } else {
            by.push((session, vec![row]));
        }
    }
    Ok(by)
}

fn miss_causes_map() -> HashMap<&'static str, &'static str> {
    let mut m = HashMap::new();
    m.insert("model_changed", "model");
    m.insert("system_changed", "config");
    m.insert("tools_changed", "config");
    m.insert("messages_changed", "trim");
    m
}

#[derive(Default)]
struct Cause {
    n: i64,
    cost: f64,
    sessions: HashSet<String>,
    days: HashSet<String>,
}

/// The cache is written again in full although the previous request was under a minute or so before: the prefix changed.
pub fn cache_miss_rec(ctx: &Ctx, app: &App, chain: &Chain) -> Option<Rec> {
    let es = ctx.is_es(app);
    let map = miss_causes_map();
    let window = crate::data::read_config(app)
        .get("autoCompactWindow")
        .and_then(Value::as_f64)
        .filter(|w| *w > 0.0);
    let mut order: Vec<String> = Vec::new();
    let mut causes: HashMap<String, Cause> = HashMap::new();
    let mut known = 0i64;
    for (_, rows) in chain {
        for pair in rows.windows(2) {
            let p = &pair[0];
            let r = &pair[1];
            let (Some(pt), Some(rt)) = (p.t, r.t) else {
                continue;
            };
            let dt = total_seconds(rt, pt);
            if dt >= 300.0 {
                continue;
            }
            if r.compacted
                || r.cw <= 20000.0
                || r.cw <= 0.5 * r.ctx
                || !(0.6 * p.ctx <= r.ctx && r.ctx <= 1.5 * p.ctx)
            {
                continue;
            }
            let k: &str = match r.miss.as_deref().and_then(|m| map.get(m).copied()) {
                Some(k) => {
                    known += 1;
                    k
                }
                None => {
                    if r.model != p.model {
                        "model"
                    } else if r.ctx < 0.95 * p.ctx {
                        "trim"
                    } else {
                        "other"
                    }
                }
            };
            // a rewritten history is only a trim near the limit when the conversation was near it
            let k = if k == "trim" && p.ctx < 0.75 * window.unwrap_or(200_000.0) {
                "history"
            } else {
                k
            };
            if !causes.contains_key(k) {
                order.push(k.to_string());
            }
            let c = causes.entry(k.to_string()).or_default();
            c.n += 1;
            // only what the previous request had cached was paid again: the rest is new
            let again = r.cw.min((p.ctx - r.cr).max(0.0));
            c.cost += r.loss.max(0.0) * again / r.cw;
            c.sessions.insert(r.session.clone());
            c.days.insert(r.day.clone());
        }
    }
    if causes.is_empty() {
        return None;
    }
    let total: f64 = causes.values().map(|c| c.cost).sum();
    let n: i64 = causes.values().map(|c| c.n).sum();
    let mut main_key = order[0].clone();
    let mut main_cost = causes[&main_key].cost;
    for k in order.iter().skip(1) {
        if causes[k].cost > main_cost {
            main_key = k.clone();
            main_cost = causes[k].cost;
        }
    }
    let names = |k: &str| -> &'static str {
        match k {
            "model" => {
                if es {
                    "cambio de modelo a mitad de sesión"
                } else {
                    "model changed mid-session"
                }
            }
            "trim" => {
                if es {
                    "contexto recortado cerca del límite"
                } else {
                    "context trimmed near the limit"
                }
            }
            "history" => {
                if es {
                    "cambió el historial de mensajes"
                } else {
                    "message history changed"
                }
            }
            "config" => {
                if es {
                    "cambió el prompt de sistema o las herramientas (MCP, plugins, una actualización…)"
                } else {
                    "system prompt or tools changed (MCP, plugins, an update…)"
                }
            }
            _ => {
                if es {
                    "sin causa visible (modo rápido, nivel de esfuerzo, MCP sin búsqueda de herramientas…)"
                } else {
                    "no visible cause (fast mode, effort level, MCP without tool search…)"
                }
            }
        }
    };
    let mut sorted_keys: Vec<String> = order.clone();
    sorted_keys.sort_by(|a, b| {
        causes[b]
            .cost
            .partial_cmp(&causes[a].cost)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let parts = sorted_keys
        .iter()
        .map(|k| {
            format!(
                "{}: {} ({})",
                names(k),
                causes[k].n,
                ctx.money(app, causes[k].cost, 1)
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let exact = known > 0 && known as f64 >= 0.8 * n as f64;
    let action = match main_key.as_str() {
        "model" => ctx.tr(app,
            "Pick the model when the session starts and keep it: every switch (/model, plan modes that change model) starts the cache from zero for the whole conversation. If you need another model, open a new session.",
            "Elige el modelo al empezar la sesión y mantenlo: cada cambio (/model, modos de plan que cambian de modelo) empieza la caché de cero con toda la conversación. Si necesitas otro modelo, abre una sesión nueva.").to_string(),
        // never suggest a limit at or above the one already set
        "trim" if window.is_some_and(|w| w <= 300_000.0) => ctx.tr(app,
            "Don't let sessions get near the context limit: when they do, old content is cleared and the whole cache is written again. Compact or /clear before that, when switching tasks.",
            "No dejes que las sesiones se acerquen al límite de contexto: entonces se borra contenido antiguo y la caché entera se vuelve a escribir. Compacta o haz /clear antes, al cambiar de tarea.").to_string(),
        "trim" => ctx.tr(app,
            "Don't let sessions get near the context limit: when they do, old content is cleared and the whole cache is written again, several times. Compact or /clear earlier (autoCompactWindow lower, e.g. 300000).",
            "No dejes que las sesiones se acerquen al límite de contexto: entonces se borra contenido antiguo y la caché entera se vuelve a escribir, varias veces. Compacta o haz /clear antes (autoCompactWindow más bajo, p. ej. 300000).").to_string(),
        "history" => ctx.tr(app,
            "Something rewrote earlier messages: a pile of screenshots or images being dropped, or going back in the conversation. /clear once the images are no longer needed, and start a new session instead of editing an old turn.",
            "Algo reescribió mensajes anteriores: una tanda de capturas o imágenes que se descarta, o volver atrás en la conversación. Haz /clear cuando las imágenes ya no hagan falta, y abre una sesión nueva en vez de editar un turno antiguo.").to_string(),
        "config" => ctx.tr(app,
            "Avoid changing the model, effort, MCP servers or plugins in the middle of a long session, and start a new one after updating Claude Code: any change in the tools or the system prompt invalidates the cache.",
            "Evita cambiar de modelo o de esfuerzo, servidores MCP o plugins en mitad de una sesión larga, y empieza una nueva después de actualizar Claude Code: cualquier cambio en las herramientas o el prompt de sistema invalida la caché.").to_string(),
        _ => ctx.tr(app,
            "Set fast mode and the effort level when the session starts, and leave MCP servers and settings alone until it ends: changing them can invalidate the cache.",
            "Elige el modo rápido y el nivel de esfuerzo al empezar la sesión, y no toques servidores MCP ni ajustes hasta acabarla: cambiarlos puede invalidar la caché.").to_string(),
    };
    let mut sessions: HashSet<String> = HashSet::new();
    let mut days: HashSet<String> = HashSet::new();
    for c in causes.values() {
        sessions.extend(c.sessions.iter().cloned());
        days.extend(c.days.iter().cloned());
    }
    let confidence = if exact {
        ctx.tr(
            app,
            "high: Claude Code logs the cause",
            "alta: la causa la registra Claude Code",
        )
    } else {
        ctx.tr(
            app,
            "high for the amount, medium for the cause",
            "alta en el importe, media en la causa",
        )
    };
    Some(
        match obj! {
            "id" => val_s("cache-miss"),
            "title" => val_s(ctx.tr(app, "The cache was rebuilt from scratch without a pause", "La caché se rehízo entera sin que hubiera pausa")),
            "status" => val_s("todo"),
            "impact" => val_f(total),
            "impact_note" => val_s(ctx.tr(app, "measured: each rewrite minus what those tokens cost read from the cache", "medido: cada reescritura menos lo que esos tokens cuestan leídos de la caché")),
            "confidence" => val_s(confidence),
            "evidence" => val_s(&ctx.trf(app,
                format!("{} time(s) a request wrote the whole conversation to the cache again less than 5 minutes after the previous one, in {} session(s): {}. By cause: {}.", n, sessions.len(), ctx.money(app, total, 1), parts),
                format!("{} vez(es) una petición volvió a escribir toda la conversación en la caché menos de 5 minutos después de la anterior, en {} sesión(es): {}. Por causa: {}.", n, sessions.len(), ctx.money(app, total, 1), parts))),
            "action" => val_s(&action),
            "verify" => val_s(ctx.tr(app, "This card's amount drops and the main cause disappears from the list.", "El importe de esta tarjeta baja y la causa principal desaparece de la lista.")),
            "tradeoff" => val_s(ctx.tr(app, "None to speak of; it is about when you change things, not what you use.", "Ninguna relevante; es cuándo cambias las cosas, no qué usas.")),
            "metric" => val_i(n),
            "metric_label" => val_s(ctx.tr(app, "cache rebuilds without a pause", "cachés rehechas sin pausa")),
            "sample" => obj!{"sessions" => val_i(sessions.len() as i64), "days" => val_i(days.len() as i64)},
            "tools" => Value::Array(Vec::new()),
            "prompt" => val_s(""),
        } {
            Value::Object(m) => m,
            _ => Obj::new(),
        },
    )
}

/// A tool result over ~5K tokens stays in the context and is read again on every later turn.
pub fn tool_output_rec(
    con: &rusqlite::Connection,
    ctx: &Ctx,
    app: &App,
    w: &str,
    a: &[SqlArg],
    chain: &Chain,
    cfg: &Obj,
) -> Result<Option<Rec>, String> {
    let cpt = db::chars_per_token(con)?;
    let es = ctx.is_es(app);
    let mut after: HashMap<String, (f64, f64)> = HashMap::new();
    for (_, rows) in chain {
        let mut nxt = rows.len();
        for i in (0..rows.len()).rev() {
            if i + 1 < rows.len() && (rows[i + 1].compacted || rows[i + 1].ctx < 0.6 * rows[i].ctx)
            {
                nxt = i + 1;
            }
            after.insert(rows[i].id.clone(), ((nxt - i - 1) as f64, rows[i].crp));
        }
    }
    let sql = format!(
        "SELECT name, msg_id, session, day, result_chars FROM tools WHERE sidechain=0 AND name != 'Read' AND result_chars > 20000 AND {}",
        w
    );
    let rows = db::q(con, &sql, a)?;
    struct OutAcc {
        n: i64,
        cost: f64,
        sessions: HashSet<String>,
        days: HashSet<String>,
        tokens: f64,
    }
    let mut order: Vec<String> = Vec::new();
    let mut by: HashMap<String, OutAcc> = HashMap::new();
    for r in &rows {
        let name = str_of(r, "name");
        let (turns, price) = after
            .get(&str_of(r, "msg_id"))
            .copied()
            .unwrap_or((0.0, 0.0));
        let ch = f_of(r, "result_chars");
        if !by.contains_key(&name) {
            order.push(name.clone());
        }
        let b = by.entry(name).or_insert_with(|| OutAcc {
            n: 0,
            cost: 0.0,
            sessions: HashSet::new(),
            days: HashSet::new(),
            tokens: 0.0,
        });
        b.n += 1;
        b.tokens += ch / cpt;
        b.cost += (ch / cpt - 2500.0).max(0.0) * turns * price * 0.5;
        b.sessions.insert(str_of(r, "session"));
        b.days.insert(str_of(r, "day"));
    }
    if by.is_empty() {
        return Ok(None);
    }
    let total: f64 = by.values().map(|b| b.cost).sum();
    let n: i64 = by.values().map(|b| b.n).sum();
    let mut sorted: Vec<String> = order.clone();
    sorted.sort_by(|x, y| {
        by[y]
            .cost
            .partial_cmp(&by[x].cost)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let top: Vec<String> = sorted.iter().take(3).cloned().collect();
    let parts = top
        .iter()
        .map(|k| {
            let b = &by[k];
            format!(
                "{}: {} (~{} tokens, {})",
                k,
                b.n,
                fmt_tok(ctx, app, b.tokens),
                ctx.money(app, b.cost, 2)
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let limit = cfg
        .get("bashOutputMaxChars")
        .cloned()
        .unwrap_or(Value::Null);
    let limit_truthy = py_truthy(&limit);
    let bash = top.iter().any(|k| k == "Bash");
    let tip = if bash {
        if limit_truthy {
            let lv = py_str_value(&limit);
            ctx.trf(
                app,
                format!(
                    " bashOutputMaxChars is {}; lower it if Bash still leads.",
                    lv
                ),
                format!(
                    " bashOutputMaxChars está en {}; bájalo si Bash sigue en cabeza.",
                    lv
                ),
            )
        } else {
            ctx.tr(
                app,
                " Setting bashOutputMaxChars caps what a command can return.",
                " Con bashOutputMaxChars se pone un tope a lo que puede devolver un comando.",
            )
            .to_string()
        }
    } else {
        String::new()
    };
    let mut sessions: HashSet<String> = HashSet::new();
    let mut days: HashSet<String> = HashSet::new();
    for b in by.values() {
        sessions.extend(b.sessions.iter().cloned());
        days.extend(b.days.iter().cloned());
    }
    let tools = if limit_truthy || !bash {
        Vec::new()
    } else {
        vec![obj! {
            "n" => val_s("bashOutputMaxChars"),
            "k" => val_s(ctx.tr(app, "setting", "ajuste")),
            "why" => val_s(ctx.tr(app, "caps what a Bash command can return", "pone tope a lo que devuelve un comando de Bash")),
            "cost" => val_s(ctx.tr(app, "free", "gratis")),
        }]
    };
    let rec = match obj! {
        "id" => val_s("tool-output"),
        "title" => val_s(ctx.tr(app, "Huge tool outputs stay in the context", "Salidas enormes de herramientas se quedan en el contexto")),
        "status" => val_s("todo"),
        "impact" => val_f(total),
        "impact_note" => val_s(ctx.tr(app, "estimate: tokens over 2.5K × later turns until a compaction × cache read price, halved", "estimación: tokens por encima de 2,5K × turnos siguientes hasta compactar × precio de lectura de caché, a la mitad")),
        "confidence" => val_s(ctx.tr(app, "medium", "media")),
        "evidence" => val_s(&ctx.trf(app,
            format!("{} tool result(s) over ~5K tokens in {} session(s). Each one is read again on every later turn: ~{}. Biggest: {}.", n, sessions.len(), ctx.money(app, total, 2), parts),
            format!("{} resultado(s) de herramientas de más de ~5K tokens en {} sesión(es). Cada uno se vuelve a leer en cada turno siguiente: ~{}. Los mayores: {}.", n, sessions.len(), ctx.money(app, total, 2), parts))),
        "action" => val_s(&ctx.trf(app,
            format!("Ask for only what you need: filter commands (| tail -n 50, grep, --quiet), have scripts print a short summary instead of everything, and send long searches to a subagent so only its conclusion comes back.{}", tip),
            format!("Pide solo lo que necesitas: filtra los comandos (| tail -n 50, grep, --quiet), haz que los scripts impriman un resumen corto en vez de todo y manda las búsquedas largas a un subagente para que solo vuelva la conclusión.{}", tip))),
        "verify" => val_s(ctx.tr(app, "This card's count and amount drop.", "El número y el importe de esta tarjeta bajan.")),
        "tradeoff" => val_s(ctx.tr(app, "Sometimes the full output is what you need; then it is worth it.", "A veces la salida entera es lo que hace falta; entonces compensa.")),
        "metric" => val_i(n),
        "metric_label" => val_s(ctx.tr(app, "outputs over ~5K tokens", "salidas de más de ~5K tokens")),
        "sample" => obj!{"sessions" => val_i(sessions.len() as i64), "days" => val_i(days.len() as i64)},
        "tools" => Value::Array(tools),
        "prompt" => val_s(ctx.tr(app,
            "Add to my CLAUDE.md a short rule: filter command output (tail, grep, --quiet) and have scripts print a summary, never whole logs. Show me the diff before saving.",
            "Añade a mi CLAUDE.md una regla corta: filtrar la salida de los comandos (tail, grep, --quiet) y que los scripts impriman un resumen, nunca logs enteros. Enséñame el diff antes de guardar.")),
    } {
        Value::Object(m) => m,
        _ => Obj::new(),
    };
    let _ = es;
    Ok(Some(rec))
}

const NOT_TEXT: [&str; 9] = [
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".svg", ".pdf", ".ipynb",
];

/// The same file Read again in the same stretch of a conversation.
pub fn reread_rec(
    con: &rusqlite::Connection,
    ctx: &Ctx,
    app: &App,
    w: &str,
    a: &[SqlArg],
    chain: &Chain,
) -> Result<Option<Rec>, String> {
    let cpt = db::chars_per_token(con)?;
    let mut after: HashMap<String, (f64, f64)> = HashMap::new();
    let mut seg: HashMap<String, (i64, usize)> = HashMap::new();
    for (_, rows) in chain {
        let mut nxt = rows.len();
        for i in (0..rows.len()).rev() {
            if i + 1 < rows.len() && rows[i + 1].ctx < 0.6 * rows[i].ctx {
                nxt = i + 1;
            }
            after.insert(rows[i].id.clone(), ((nxt - i - 1) as f64, rows[i].crp));
        }
        let mut part = 0i64;
        for (i, r) in rows.iter().enumerate() {
            if i > 0 && (r.compacted || r.ctx < 0.6 * rows[i - 1].ctx) {
                part += 1;
            }
            seg.insert(r.id.clone(), (part, i));
        }
    }
    let sql = format!(
        "SELECT id, name, msg_id, session, day, COALESCE(file, input_head) f, result_chars ch FROM tools WHERE sidechain=0 AND name IN ('Read', 'Edit', 'Write', 'MultiEdit') AND COALESCE(input_head, '') != '' AND COALESCE(is_error, 0) = 0 AND {} ORDER BY rowid",
        w
    );
    let rows = db::q(con, &sql, a)?;
    let mut calls: Vec<Obj> = rows
        .into_iter()
        .filter(|r| {
            seg.contains_key(&str_of(r, "msg_id")) && {
                let f = str_of(r, "f").to_lowercase();
                !NOT_TEXT.iter().any(|x| f.ends_with(x))
            }
        })
        .collect();
    calls.sort_by_key(|x| (str_of(x, "session"), seg[&str_of(x, "msg_id")].1));
    // a subagent may have edited the file between two reads of the main conversation
    let mut sub_edits: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for r in db::q(
        con,
        &format!(
            "SELECT t.session, COALESCE(t.file, t.input_head) f, m.ts FROM tools t JOIN msgs m ON m.id = t.msg_id WHERE t.sidechain=1 AND t.name IN ('Edit', 'Write', 'MultiEdit') AND COALESCE(t.is_error, 0) = 0 AND t.session IN (SELECT DISTINCT session FROM msgs WHERE {w})"
        ),
        a,
    )? {
        let session = str_of(&r, "session");
        let Some(at) = local(r.get("ts").unwrap_or(&Value::Null)) else {
            continue;
        };
        if let Some((_, rows)) = chain.iter().find(|(s, _)| *s == session) {
            let before = rows.iter().take_while(|m| m.t.is_some_and(|t| t <= at)).count();
            sub_edits
                .entry((session, str_of(&r, "f")))
                .or_default()
                .push(before.saturating_sub(1));
        }
    }
    let mut seen: HashMap<(String, i64, String), (f64, usize)> = HashMap::new();
    // per file: re-reads, and the stretches that had one (each also paid a first read)
    let mut by_file: Vec<(String, i64, HashSet<(String, i64)>)> = Vec::new();
    let mut n = 0i64;
    let mut tokens = 0.0f64;
    let mut cost = 0.0f64;
    let mut sessions: HashSet<String> = HashSet::new();
    let mut days: HashSet<String> = HashSet::new();
    for r in &calls {
        let session = str_of(r, "session");
        let msg_id = str_of(r, "msg_id");
        let f = str_of(r, "f");
        let (seg_part, at) = seg[&msg_id];
        let key = (session.clone(), seg_part, f.clone());
        if str_of(r, "name") != "Read" {
            seen.remove(&key);
            continue;
        }
        let ch = f_of(r, "ch");
        let (mut prev, last) = seen.get(&key).copied().unwrap_or((0.0, at));
        if sub_edits
            .get(&(session.clone(), f.clone()))
            .is_some_and(|edits| edits.iter().any(|e| *e >= last && *e < at))
        {
            prev = 0.0;
        }
        seen.insert(key, (prev.max(ch), at));
        if prev == 0.0 || ch < 4000.0 {
            continue;
        }
        let (turns, price) = after.get(&msg_id).copied().unwrap_or((0.0, 0.0));
        let tk = ch.min(prev) / cpt;
        n += 1;
        tokens += tk;
        cost += tk * turns * price * 0.5;
        sessions.insert(session.clone());
        days.insert(str_of(r, "day"));
        if let Some(e) = by_file.iter_mut().find(|(x, _, _)| *x == f) {
            e.1 += 1;
            e.2.insert((session.clone(), seg_part));
        } else {
            by_file.push((f, 1, HashSet::from([(session.clone(), seg_part)])));
        }
    }
    if n < 3 {
        return Ok(None);
    }
    let mut sorted_files = by_file.clone();
    sorted_files.sort_by_key(|x| std::cmp::Reverse(x.1));
    let top = sorted_files
        .iter()
        .take(3)
        .map(|(f, k, firsts)| format!("{} ×{}", crate::paths::basename(f), k + firsts.len() as i64))
        .collect::<Vec<_>>()
        .join(", ");
    let rec = match obj! {
        "id" => val_s("reread"),
        "title" => val_s(ctx.tr(app, "The same file is read again in the same conversation", "Se vuelve a leer el mismo fichero en la misma conversación")),
        "status" => val_s("todo"),
        "impact" => val_f(cost),
        "impact_note" => val_s(ctx.tr(app, "estimate: repeated tokens (up to the largest earlier read) × later turns until a compaction × cache read price, halved", "estimación: tokens repetidos (hasta la mayor lectura anterior) × turnos siguientes hasta compactar × precio de lectura de caché, a la mitad")),
        "confidence" => val_s(ctx.tr(app, "medium: the range read (offset/limit) is not logged", "media: el tramo leído (offset/limit) no queda registrado")),
        "evidence" => val_s(&ctx.trf(app,
            format!("{} time(s) a file already in the context was read again, with no edit or compaction in between, in {} session(s): ~{} tokens carried twice, ~{}. Most repeated: {}.", n, sessions.len(), fmt_tok(ctx, app, tokens), ctx.money(app, cost, 2), top),
            format!("{} vez/veces se volvió a leer un fichero que ya estaba en el contexto, sin edición ni compactación entre medias, en {} sesión(es): ~{} tokens acarreados dos veces, ~{}. Los más repetidos: {}.", n, sessions.len(), fmt_tok(ctx, app, tokens), ctx.money(app, cost, 2), top))),
        "action" => val_s(ctx.tr(app,
            "Before opening a file already read in this conversation again, use what is already in the context; if you need another part, ask only for that range (offset/limit) or find it with Grep.",
            "Antes de volver a abrir un fichero ya leído en esta conversación, usa lo que ya está en el contexto; si necesitas otra parte, pide solo ese rango (offset/limit) o búscala con Grep.")),
        "verify" => val_s(ctx.tr(app, "This card's count and amount drop.", "El número y el importe de esta tarjeta bajan.")),
        "tradeoff" => val_s(ctx.tr(app, "After a long detour the model may need the file fresh; then reading it again is right.", "Tras un desvío largo el modelo puede necesitar el fichero fresco; entonces releerlo es lo correcto.")),
        "metric" => val_i(n),
        "metric_label" => val_s(ctx.tr(app, "repeated reads", "relecturas")),
        "sample" => obj!{"sessions" => val_i(sessions.len() as i64), "days" => val_i(days.len() as i64)},
        "tools" => Value::Array(Vec::new()),
        "prompt" => val_s(ctx.tr(app,
            "Add to my CLAUDE.md a short rule: don't read again a file already read in this conversation unless it changed; for another part use offset/limit or Grep. Show me the diff before saving.",
            "Añade a mi CLAUDE.md una regla corta: no volver a leer un fichero ya leído en esta conversación salvo que haya cambiado; para otra parte, offset/limit o Grep. Enséñame el diff antes de guardar.")),
    } {
        Value::Object(m) => m,
        _ => Obj::new(),
    };
    Ok(Some(rec))
}

fn long_cache(rows: &[ChainRow]) -> bool {
    rows.iter().map(|r| r.cw1h).sum::<f64>() > rows.iter().map(|r| r.cw5).sum::<f64>()
}

/// Which cache duration pays off, measured on the user's own pauses.
pub fn ttl_rec(
    con: &rusqlite::Connection,
    ctx: &Ctx,
    app: &App,
    chain: &Chain,
    prices: &Obj,
    cfg: &Obj,
) -> Result<Option<Rec>, String> {
    let lookup = price_of(prices);
    #[derive(Default, Clone)]
    struct Acc {
        extra: f64,
        kept: f64,
        lost: f64,
        pauses: i64,
        sessions: HashSet<String>,
        days: HashSet<String>,
    }
    let done_rows = db::q(
        con,
        "SELECT id, at, day FROM applied WHERE id IN ('ttl-1h', 'ttl-5m')",
        &[],
    )?;
    let done: HashMap<String, Option<String>> = done_rows
        .iter()
        .map(|r| (str_of(r, "id"), opt_str(r, "day")))
        .collect();
    // one row at most: applying one of the two closes the other
    let since = done_rows.first().and_then(|r| local(r.get("at")?));
    let mut one = Acc::default();
    let mut five = Acc::default();
    // the longer cache is wasted most where there are no pauses: every session that paid it counts
    let mut paid_long = Acc::default();
    let mut parts: Vec<&[ChainRow]> = Vec::new();
    for (_, rows) in chain {
        // after applying, only what happened since says whether the setting works, also in open sessions
        let from = since.map_or(0, |at| {
            let cut = rows.partition_point(|r| r.t.is_none_or(|t| t < at));
            // the first reply after the change may have been asked for before it
            cut + cut.min(1)
        });
        parts.extend(rows.get(from..).filter(|p| !p.is_empty()));
    }
    let replied_since = !parts.is_empty();
    for rows in parts {
        let h1 = long_cache(rows);
        for r in rows {
            let p = lookup.get(&r.model);
            let extra = r.cw * (price_f(p, "cache_write_1h") - price_f(p, "cache_write_5m")) / 1e6;
            if h1 {
                paid_long.sessions.insert(r.session.clone());
                paid_long.days.insert(r.day.clone());
                one.extra += extra;
            } else {
                five.extra += extra;
            }
        }
        for pair in rows.windows(2) {
            let prev = &pair[0];
            let r = &pair[1];
            let (Some(pt), Some(rt)) = (prev.t, r.t) else {
                continue;
            };
            let dt = total_seconds(rt, pt);
            if !(dt > 300.0 && dt <= 3600.0) {
                continue;
            }
            let p = lookup.get(&r.model);
            if h1 {
                one.kept += r.cr.min(prev.ctx)
                    * (price_f(p, "cache_write_5m") - price_f(p, "cache_read"))
                    / 1e6;
                one.pauses += 1;
                one.sessions.insert(r.session.clone());
                one.days.insert(r.day.clone());
            } else {
                five.lost += r.cw.min(prev.ctx)
                    * (price_f(p, "cache_write_1h") - price_f(p, "cache_read"))
                    / 1e6;
                five.pauses += 1;
                five.sessions.insert(r.session.clone());
                five.days.insert(r.day.clone());
            }
        }
    }
    let ttl_cfg = cfg.get("promptCacheTtl").cloned().unwrap_or(Value::Null);
    let ttl_is_5m = ttl_cfg == val_s("5m");
    let ttl_is_1h = ttl_cfg == val_s("1h");
    let to5 = if one.extra > one.kept && (!ttl_is_5m || done.contains_key("ttl-5m")) {
        one.extra - one.kept
    } else {
        0.0
    };
    let to1 = if five.lost > five.extra && (!ttl_is_1h || done.contains_key("ttl-1h")) {
        five.lost - five.extra
    } else {
        0.0
    };
    if to5 == 0.0 && to1 == 0.0 && done.is_empty() {
        return Ok(None);
    }
    let advice = if if to5 != 0.0 || to1 != 0.0 {
        to5 >= to1
    } else {
        done.contains_key("ttl-5m")
    } {
        "ttl-5m"
    } else {
        "ttl-1h"
    };
    let save = if advice == "ttl-5m" { to5 } else { to1 };
    let d = if advice == "ttl-5m" {
        &paid_long
    } else {
        &five
    };
    // a pause or two prove nothing: for a week the applied card stays, instead of giving way to the opposite one
    let today = timeutil::today_local();
    let on_trial = done_rows.first().filter(|r| {
        settings::in_force(app, &str_of(r, "id"))
            && parse_date(&str_of(r, "day"))
                .is_some_and(|day| timeutil::days_between(today, day) < BENCH_DAYS)
    });
    let rid = &on_trial.map_or(advice.to_string(), |r| str_of(r, "id"));
    let applied_day = done.get(rid).cloned().flatten().filter(|x| !x.is_empty());
    let status = if applied_day.is_none() {
        "todo"
    } else if save != 0.0 || !replied_since {
        "warn"
    } else {
        "ok"
    };
    let es = ctx.is_es(app);
    let (mut evidence, action) = if advice == "ttl-5m" {
        let ev = ctx.trf(app,
            format!("Your sessions use the 1-hour cache: writing it cost {} more than a 5-minute one, and it only saved {} across {} pause(s) of 5 to 60 minutes. Net: {} lost.", ctx.money(app, one.extra, 1), ctx.money(app, one.kept, 1), one.pauses, ctx.money(app, save, 1)),
            format!("Tus sesiones usan la caché de 1 hora: escribirla costó {} más que la de 5 minutos, y solo ahorró {} en {} pausa(s) de 5 a 60 minutos. Neto: {} perdidos.", ctx.money(app, one.extra, 1), ctx.money(app, one.kept, 1), one.pauses, ctx.money(app, save, 1)));
        let act = ctx.tr(app,
            "Set \"promptCacheTtl\": \"5m\": what the longer cache saves on your pauses of 5 to 60 minutes doesn't cover what writing it costs.",
            "Pon \"promptCacheTtl\": \"5m\": lo que la caché larga ahorra en tus pausas de 5 a 60 minutos no cubre lo que cuesta escribirla.").to_string();
        (ev, act)
    } else {
        let ev = ctx.trf(app,
            format!("Your sessions use the 5-minute cache and were rebuilt after {} pause(s) of 5 to 60 minutes: {}. A 1-hour cache would have cost {} more to write. Net: {} lost.", five.pauses, ctx.money(app, five.lost, 1), ctx.money(app, five.extra, 1), ctx.money(app, save, 1)),
            format!("Tus sesiones usan la caché de 5 minutos y se rehicieron tras {} pausa(s) de 5 a 60 minutos: {}. La de 1 hora habría costado {} más de escribir. Neto: {} perdidos.", five.pauses, ctx.money(app, five.lost, 1), ctx.money(app, five.extra, 1), ctx.money(app, save, 1)));
        let act = ctx.tr(app,
            "Set \"promptCacheTtl\": \"1h\": you often stop for a few minutes, and each time the whole conversation is written again.",
            "Pon \"promptCacheTtl\": \"1h\": paras a menudo unos minutos y cada vez se vuelve a escribir toda la conversación.").to_string();
        (ev, act)
    };
    if let Some(day) = &applied_day {
        let prefix = ctx.trf(
            app,
            format!("Applied on {}. ", day),
            format!("Aplicado el {}. ", day),
        );
        evidence = prefix
            + if save != 0.0 {
                evidence.push_str(if rid == advice {
                    ctx.tr(
                        app,
                        " The other duration keeps being written, so the setting is not taking effect.",
                        " Se sigue escribiendo la otra duración, así que el ajuste no está surtiendo efecto.",
                    )
                } else {
                    ctx.tr(
                        app,
                        " With less than a week of data it is too soon to change it back.",
                        " Con menos de una semana de datos es pronto para cambiarlo.",
                    )
                });
                &evidence
            } else if replied_since {
                ctx.tr(app, "The sessions in this period no longer lose money on the cache duration.", "Las sesiones de este periodo ya no pierden dinero por la duración de la caché.")
            } else {
                ctx.tr(
                    app,
                    "Not enough replies since then in this period to check it with.",
                    "Desde entonces no hay respuestas suficientes en este periodo para comprobarlo.",
                )
            };
    }
    let sample = if applied_day.is_none() {
        obj! {"sessions" => val_i(d.sessions.len() as i64), "days" => val_i(d.days.len() as i64)}
    } else {
        Value::Null
    };
    let sym = ctx.sym(app);
    let _ = es;
    let rec = match obj! {
        "id" => val_s(rid),
        "title" => val_s(ctx.tr(app, "The cache duration doesn't fit how you pause", "La duración de la caché no encaja con tus pausas")),
        "status" => val_s(status),
        "impact" => val_f(save),
        "impact_note" => val_s(ctx.tr(app, "simulated on your own requests with the other duration, at prices.json", "simulado sobre tus propias peticiones con la otra duración, con prices.json")),
        "confidence" => val_s(ctx.tr(app, "high", "alta")),
        "evidence" => val_s(&evidence),
        "action" => val_s(&action),
        "verify" => val_s(ctx.tr(app, "A week later this card no longer finds a net loss.", "Una semana después esta tarjeta ya no encuentra pérdida neta.")),
        "tradeoff" => val_s(ctx.tr(app, "On a subscription this changes how fast you use your limits, not a bill. Subagents have their own setting (subagentPromptCacheTtl), and the CLAUDE_CODE_PROMPT_CACHE_TTL variable wins over this one.", "Con suscripción esto cambia lo rápido que gastas tus límites, no una factura. Los subagentes tienen su propio ajuste (subagentPromptCacheTtl), y la variable CLAUDE_CODE_PROMPT_CACHE_TTL manda sobre este.")),
        "metric" => val_f(round_n(save, 2)),
        "metric_money" => Value::Bool(true),
        "metric_label" => val_s(&ctx.trf(app, format!("{} lost net", sym), format!("{} perdidos netos", sym))),
        "sample" => sample,
        "tools" => Value::Array(Vec::new()),
        "prompt" => val_s(""),
    } {
        Value::Object(m) => m,
        _ => Obj::new(),
    };
    Ok(Some(rec))
}

/// Half of Codex's 258K window: past it every reply resends a lot and compaction is near.
const CODEX_CTX: i64 = 128_000;

#[derive(Default)]
struct CodexConfig {
    effort: String,
    compact_limit: i64,
    agents_chars: i64,
}

/// The few top-level keys of ~/.codex/config.toml the Codex cards need (plain values only; nothing else is read).
fn codex_config(home: &str) -> CodexConfig {
    let mut out = CodexConfig::default();
    let dir = std::path::Path::new(home);
    let text = std::fs::read(dir.join("config.toml")).unwrap_or_default();
    for line in String::from_utf8_lossy(&text).lines() {
        // tables (mcp_servers, plugins…) may carry secrets: stop before them
        if line.trim_start().starts_with('[') {
            break;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim_start();
        let value = value.strip_prefix('"').unwrap_or(value);
        let value = value.split(['"', '#']).next().unwrap_or("").trim();
        match key.trim() {
            "model_reasoning_effort" => out.effort = value.to_lowercase(),
            "model_auto_compact_token_limit" => {
                out.compact_limit = value.replace('_', "").parse().unwrap_or(0)
            }
            _ => {}
        }
    }
    out.agents_chars = std::fs::metadata(dir.join("AGENTS.md"))
        .ok()
        .filter(|m| m.is_file())
        .map_or(0, |m| m.len() as i64);
    out
}

/// Improvement cards for Codex, from its own rows (`w` already keeps only them) and its config.toml.
/// The actions are Codex's (/new, /compact, config.toml, AGENTS.md), never Claude Code's.
pub fn codex_recs(
    con: &rusqlite::Connection,
    ctx: &Ctx,
    app: &App,
    w: &str,
    a: &[SqlArg],
    t: &Obj,
) -> Result<Vec<Rec>, String> {
    let (p_inp, p_cr, p_out, p_cw) = (
        t_str(t, "inp"),
        t_str(t, "cr"),
        t_str(t, "out"),
        t_str(t, "cw"),
    );
    let all = format!("{p_inp}+{p_cr}+{p_out}+{p_cw}");
    let p_think = p_out.replace("out*", "think*");
    let rows = db::q(
        con,
        &format!(
            "SELECT COUNT(*) turns, COALESCE(SUM(inp),0) inp, COALESCE(SUM(cr),0) cr, COALESCE(SUM(think),0) think, \
             COALESCE(SUM(out),0) out, COALESCE(SUM({all}),0) cost, \
             COALESCE(SUM({p_inp}),0) c_inp, COALESCE(SUM({p_think}),0) c_think, \
             COALESCE(SUM(CASE WHEN sidechain=1 THEN {all} END),0) c_sub, \
             COUNT(DISTINCT CASE WHEN sidechain=1 THEN agent END) subs FROM msgs WHERE {w}"
        ),
        a,
    )?;
    let Some(k) = rows.first().filter(|k| i_of(k, "turns") > 0) else {
        return Ok(Vec::new());
    };
    let cfg = codex_config(&app.paths.codex_home);
    let cost = f_of(k, "cost");
    let pct = |x: f64| if cost != 0.0 { 100.0 * x / cost } else { 0.0 };
    let tok = |n: f64| fmt_tok(ctx, app, n);
    let money = |v: f64| ctx.money(app, v, 2);
    let mut recs: Vec<Rec> = Vec::new();
    let mut add = |fields: Value| {
        let Value::Object(fields) = fields else {
            return;
        };
        let mut m = Obj::new();
        m.insert(
            "confidence".to_string(),
            val_s(ctx.tr(app, "medium", "media")),
        );
        m.insert("tools".to_string(), Value::Array(Vec::new()));
        m.extend(fields);
        let title = format!("Codex: {}", str_of(&m, "title"));
        m.insert("title".to_string(), val_s(&title));
        recs.push(m);
    };

    // 1) Long threads: every reply resends the whole conversation
    let limit = cfg.compact_limit != 0;
    let big = db::q(
        con,
        &format!(
            "SELECT session, MAX((inp+cr)) peak, SUM((CASE WHEN (inp+cr)>{CODEX_CTX} THEN ({p_inp}+{p_cr})*(1-{CODEX_CTX}.0/(inp+cr)) ELSE 0 END)) over \
             FROM msgs WHERE sidechain=0 AND {w} GROUP BY session HAVING peak > {CODEX_CTX} ORDER BY peak DESC"
        ),
        a,
    )?;
    let c_over: f64 = big.iter().map(|x| f_of(x, "over")).sum::<f64>() + 0.0;
    let line = tok(CODEX_CTX as f64);
    let (top_en, top_es) = big.first().map_or_else(Default::default, |x| {
        let peak = tok(f_of(x, "peak"));
        (
            format!(" (the largest reached {peak})"),
            format!(" (el mayor llegó a {peak})"),
        )
    });
    let (auto_en, auto_es) = if limit {
        Default::default()
    } else {
        (
            format!("With model_auto_compact_token_limit = {CODEX_CTX} in ~/.codex/config.toml Codex compacts by itself before it gets that big."),
            format!("Con model_auto_compact_token_limit = {CODEX_CTX} en ~/.codex/config.toml Codex compacta solo antes de crecer tanto."),
        )
    };
    add(obj! {
        "id" => val_s("codex-ctx"),
        "title" => val_s(&ctx.trf(app,
            format!("Long threads resend the whole conversation (over {line})"),
            format!("Los hilos largos reenvían toda la conversación (más de {line})"))),
        "status" => val_s(if big.is_empty() { "ok" } else if limit { "warn" } else { "todo" }),
        "impact" => val_f(c_over),
        "impact_note" => val_s(ctx.tr(app, "upper bound: cost of the context above the line", "techo: coste del contexto por encima de la línea")),
        "evidence" => val_s(&ctx.trf(app,
            format!("{} thread(s) went past {line} tokens of context{top_en}. Each reply resends it all: the part above the line cost ~{} ({}% of Codex's cost).", big.len(), money(c_over), pf(pct(c_over), 0)),
            format!("{} hilo(s) pasaron de {line} tokens de contexto{top_es}. Cada respuesta lo reenvía entero: la parte por encima costó ~{} (el {}% del coste de Codex).", big.len(), money(c_over), pf(pct(c_over), 0)))),
        "action" => val_s(&ctx.trf(app,
            format!("Start a new thread (/new) when you switch task and /compact a long one before carrying on. {auto_en}"),
            format!("Abre un hilo nuevo (/new) al cambiar de tarea y haz /compact en uno largo antes de seguir. {auto_es}"))),
        "verify" => val_s(&ctx.trf(app,
            format!("New threads stop going past {line}."),
            format!("Los hilos nuevos dejan de pasar de {line}."))),
        "tradeoff" => val_s(ctx.tr(app, "Compacting loses detail of the conversation.", "Compactar pierde detalle de la conversación.")),
        "metric" => val_i(big.len() as i64),
        "metric_label" => val_s(&ctx.trf(app, format!("threads over {line}"), format!("hilos de más de {line}"))),
        "prompt" => val_s(&if limit { String::new() } else { ctx.trf(app,
            format!("Add model_auto_compact_token_limit = {CODEX_CTX} at the top level of ~/.codex/config.toml, before any [table], without touching any other line. Show me the diff before saving."),
            format!("Añade model_auto_compact_token_limit = {CODEX_CTX} en el nivel superior de ~/.codex/config.toml, antes de cualquier [tabla], sin tocar ninguna otra línea. Enséñame el diff antes de guardar.")) }),
    });

    // 2) Cache: OpenAI caches the repeated start of each request by itself; a low share means the start keeps changing
    let (inp, cr, c_inp) = (f_of(k, "inp"), f_of(k, "cr"), f_of(k, "c_inp"));
    let hit = if inp + cr != 0.0 {
        100.0 * cr / (inp + cr)
    } else {
        0.0
    };
    let good = hit >= 80.0;
    add(obj! {
        "id" => val_s("codex-cache"),
        "title" => val_s(ctx.tr(app, "Input read from the cache", "Entrada leída de la caché")),
        "status" => val_s(if good { "ok" } else { "todo" }),
        "impact" => val_f(if good { 0.0 } else { c_inp * 0.5 }),
        "impact_note" => val_s(ctx.tr(app, "if half of the uncached input came from the cache", "si la mitad de la entrada sin caché viniera de ella")),
        "confidence" => val_s(ctx.tr(app, "high", "alta")),
        "evidence" => val_s(&ctx.trf(app,
            format!("{}% of the input came from the cache, at a tenth of the price. The rest ({} tokens) cost {}.", pf(hit, 0), tok(inp), money(c_inp)),
            format!("El {}% de la entrada salió de la caché, a una décima parte del precio. El resto ({} tokens) costó {}.", pf(hit, 0), tok(inp), money(c_inp)))),
        "action" => val_s(if good {
            ctx.tr(app, "Keep it: do not switch model inside a thread and do not edit AGENTS.md mid-task; after a long pause, a new thread is cheaper.",
                "Mantenerlo: no cambies de modelo dentro de un hilo ni edites AGENTS.md a mitad de tarea; tras una pausa larga, un hilo nuevo sale más barato.")
        } else {
            ctx.tr(app, "The start of the requests keeps changing: avoid switching model inside a thread, editing AGENTS.md mid-task and resuming threads after long pauses.",
                "El principio de las peticiones cambia mucho: evita cambiar de modelo dentro de un hilo, editar AGENTS.md a mitad de tarea y retomar hilos tras pausas largas.")
        }),
        "verify" => val_s(ctx.tr(app, "The share stays over 80%.", "El porcentaje se mantiene por encima del 80%.")),
        "tradeoff" => val_s(ctx.tr(app, "None.", "Ninguna.")),
        "metric" => val_f(round_n(hit, 1)),
        "metric_label" => val_s(ctx.tr(app, "% of input from the cache", "% de la entrada desde la caché")),
        "prompt" => val_s(""),
    });

    // 3) Reasoning: billed as output, the dearest token
    let (effort, c_think) = (&cfg.effort, f_of(k, "c_think"));
    let out = f_of(k, "out");
    let think_pct = if out != 0.0 {
        100.0 * f_of(k, "think") / out
    } else {
        0.0
    };
    let heavy =
        matches!(effort.as_str(), "high" | "xhigh" | "max" | "ultra") && pct(c_think) > 10.0;
    let (eff_en, eff_es) = if effort.is_empty() {
        (
            "; config.toml does not set model_reasoning_effort.".to_string(),
            "; config.toml no fija model_reasoning_effort.".to_string(),
        )
    } else {
        (
            format!("; model_reasoning_effort is \"{effort}\"."),
            format!("; model_reasoning_effort está en \"{effort}\"."),
        )
    };
    add(obj! {
        "id" => val_s("codex-reasoning"),
        "title" => val_s(ctx.tr(app, "Reasoning effort", "Esfuerzo de razonamiento")),
        "status" => val_s(if heavy { "todo" } else { "ok" }),
        "impact" => val_f(if heavy { c_think * 0.5 } else { 0.0 }),
        "impact_note" => val_s(ctx.tr(app, "assuming half the reasoning one level lower", "suponiendo la mitad de razonamiento un nivel más abajo")),
        "evidence" => val_s(&ctx.trf(app,
            format!("Reasoning is {}% of what the model writes and cost {} ({}% of Codex's cost){eff_en}", pf(think_pct, 0), money(c_think), pf(pct(c_think), 0)),
            format!("El razonamiento es el {}% de lo que escribe el modelo y costó {} (el {}% del coste de Codex){eff_es}", pf(think_pct, 0), money(c_think), pf(pct(c_think), 0)))),
        "action" => val_s(if heavy {
            ctx.tr(app, "Use medium for everyday work and raise it only for hard problems (/reasoning changes it for one chat).",
                "Usa medium para el día a día y súbelo solo para problemas difíciles (/reasoning lo cambia para un chat).")
        } else {
            ctx.tr(app, "It is not weighing much: leave it as it is.", "No pesa mucho: déjalo como está.")
        }),
        "verify" => val_s(ctx.tr(app, "Reasoning drops below 10% of Codex's cost.", "El razonamiento baja del 10% del coste de Codex.")),
        "tradeoff" => val_s(ctx.tr(app, "Less effort can mean worse answers on hard problems.", "Menos esfuerzo puede dar peores respuestas en problemas difíciles.")),
        "metric" => val_f(round_n(think_pct, 1)),
        "metric_label" => val_s(ctx.tr(app, "% of output that is reasoning", "% de la salida que es razonamiento")),
        "prompt" => val_s(if heavy {
            ctx.tr(app, "Set model_reasoning_effort = \"medium\" at the top level of ~/.codex/config.toml without touching any other line. Show me the diff before saving.",
                "Pon model_reasoning_effort = \"medium\" en el nivel superior de ~/.codex/config.toml sin tocar ninguna otra línea. Enséñame el diff antes de guardar.")
        } else { "" }),
    });

    // 4) Automatic reviews: a second model looks at each command that needs approval
    let subs = i_of(k, "subs");
    if subs > 0 {
        let c_sub = f_of(k, "c_sub");
        let share = pct(c_sub);
        let dear = share > 25.0;
        add(obj! {
            "id" => val_s("codex-reviews"),
            "title" => val_s(ctx.tr(app, "Automatic command reviews", "Revisiones automáticas de comandos")),
            "status" => val_s(if dear { "todo" } else { "info" }),
            "impact" => val_f(if dear { c_sub * 0.5 } else { 0.0 }),
            "impact_note" => val_s(ctx.tr(app, "if half of the reviews were not needed", "si la mitad de las revisiones sobraran")),
            "evidence" => val_s(&ctx.trf(app,
                format!("{subs} automatic review(s) cost {} ({}% of Codex's cost). Each command that needs approval is checked by another model before it runs.", money(c_sub), pf(share, 0)),
                format!("{subs} revisión(es) automática(s) costaron {} (el {}% del coste de Codex). Cada comando que necesita aprobación lo revisa otro modelo antes de ejecutarse.", money(c_sub), pf(share, 0)))),
            "action" => val_s(if dear {
                ctx.tr(app, "In a folder you trust, give Codex the permissions it keeps asking for, so fewer commands need a review.",
                    "En una carpeta de confianza, dale a Codex los permisos que pide una y otra vez, así menos comandos necesitan revisión.")
            } else {
                ctx.tr(app, "They cost little: worth keeping for the safety they give.", "Cuestan poco: compensa mantenerlas por la seguridad que dan.")
            }),
            "verify" => val_s(ctx.tr(app, "Reviews drop below 25% of Codex's cost.", "Las revisiones bajan del 25% del coste de Codex.")),
            "tradeoff" => val_s(ctx.tr(app, "Fewer reviews means fewer checks before a command runs.", "Menos revisiones son menos comprobaciones antes de ejecutar.")),
            "metric" => val_f(round_n(share, 1)),
            "metric_label" => val_s(ctx.tr(app, "% of Codex's cost on reviews", "% del coste de Codex en revisiones")),
            "prompt" => val_s(""),
        });
    }

    // 5) Big command outputs stay in the thread and are resent on every reply
    let outs = db::q(
        con,
        &format!("SELECT COUNT(*) n, COALESCE(SUM(result_chars),0) ch, COALESCE(MAX(result_chars),0) top FROM tools WHERE result_chars > 20000 AND {w}"),
        a,
    )?;
    let outs = outs.into_iter().next().unwrap_or_default();
    let n = i_of(&outs, "n");
    let many = n >= 3;
    let (sum, top) = (tok(f_of(&outs, "ch") / 4.0), tok(f_of(&outs, "top") / 4.0));
    add(obj! {
        "id" => val_s("codex-tool-output"),
        "title" => val_s(ctx.tr(app, "Long command outputs stay in the thread", "Las salidas largas de comandos se quedan en el hilo")),
        "status" => val_s(if many { "todo" } else { "ok" }),
        "impact" => Value::Null,
        "impact_note" => val_s(ctx.tr(app, "cannot be converted to money exactly: it fills the context and is resent on every reply",
            "no se puede pasar a dinero con exactitud: llena el contexto y se reenvía en cada respuesta")),
        "evidence" => val_s(&ctx.trf(app,
            format!("{n} command(s) returned over ~5K tokens (~{sum} in total, the largest ~{top})."),
            format!("{n} comando(s) devolvieron más de ~5K tokens (~{sum} en total, el mayor ~{top})."))),
        "action" => val_s(if many {
            ctx.tr(app, "Ask in AGENTS.md to cut long outputs at the source: rg -m, head / Select-Object -First, --stat before a full diff.",
                "Pide en AGENTS.md cortar las salidas largas en origen: rg -m, head / Select-Object -First, --stat antes del diff completo.")
        } else {
            ctx.tr(app, "Outputs are short: nothing to do.", "Las salidas son cortas: nada que hacer.")
        }),
        "verify" => val_s(ctx.tr(app, "Fewer than 3 outputs over ~5K tokens in the period.", "Menos de 3 salidas de más de ~5K tokens en el periodo.")),
        "tradeoff" => val_s(ctx.tr(app, "Sometimes it will have to run a command twice to see more.", "A veces tendrá que repetir un comando para ver más.")),
        "metric" => val_i(n),
        "metric_label" => val_s(ctx.tr(app, "outputs over ~5K tokens", "salidas de más de ~5K tokens")),
        "prompt" => val_s(if many {
            ctx.tr(app, "Add a short rule to ~/.codex/AGENTS.md (create it if missing, keep what is there): limit command output at the source (rg -m 50, head -n 100 or Select-Object -First 100, git diff --stat before the full diff) and read files by ranges. Show me the diff before saving.",
                "Añade una regla corta a ~/.codex/AGENTS.md (créalo si no existe y conserva lo que haya): limitar la salida de los comandos en origen (rg -m 50, head -n 100 o Select-Object -First 100, git diff --stat antes del diff completo) y leer ficheros por tramos. Enséñame el diff antes de guardar.")
        } else { "" }),
    });

    // 6) A long global AGENTS.md is sent with every request
    let chars = cfg.agents_chars;
    if chars > 8000 {
        let (turns, size) = (i_of(k, "turns"), tok(chars as f64 / 4.0));
        add(obj! {
            "id" => val_s("codex-agents-md"),
            "title" => val_s(ctx.tr(app, "Your AGENTS.md goes with every request", "Tu AGENTS.md va en cada petición")),
            "status" => val_s("todo"),
            "impact" => Value::Null,
            "impact_note" => val_s(ctx.tr(app, "read from the cache: cheap, but on every turn", "se lee de la caché: barato, pero en cada turno")),
            "evidence" => val_s(&ctx.trf(app,
                format!("~/.codex/AGENTS.md has {chars} characters (~{size} tokens) and goes into all {turns} requests."),
                format!("~/.codex/AGENTS.md tiene {chars} caracteres (~{size} tokens) y va en las {turns} peticiones."))),
            "action" => val_s(ctx.tr(app, "Keep only the rules that apply everywhere; move the rest to each project's AGENTS.md.",
                "Deja solo las reglas que valen para todo; lo demás, al AGENTS.md de cada proyecto.")),
            "verify" => val_s(ctx.tr(app, "It drops under 8,000 characters.", "Baja de 8.000 caracteres.")),
            "tradeoff" => val_s(ctx.tr(app, "None if what moves goes to the right project.", "Ninguna si lo que se mueve va al proyecto correcto.")),
            "metric" => val_i(chars),
            "metric_label" => val_s(ctx.tr(app, "characters", "caracteres")),
            "prompt" => val_s(ctx.tr(app, "Review ~/.codex/AGENTS.md and propose a shorter version that keeps only the rules for every project. Show me the diff before saving.",
                "Revisa ~/.codex/AGENTS.md y propón una versión más corta que deje solo las reglas para todos los proyectos. Enséñame el diff antes de guardar.")),
        });
    }
    Ok(recs)
}

/// The window depends on the model; past this every reply resends a lot with any of them.
const LONG_CTX: i64 = 128_000;

/// Improvement cards for OpenCode, Pi, Kilo Code and Command Code, from the rows of one of them (`w` already keeps only
/// those) and the size of its global AGENTS.md. The four share /new, /compact and compacting by themselves only when
/// the window is almost full.
pub fn agent_recs(
    con: &rusqlite::Connection,
    ctx: &Ctx,
    app: &App,
    w: &str,
    a: &[SqlArg],
    t: &Obj,
    src: &str,
) -> Result<Vec<Rec>, String> {
    let name = agent_name(src);
    let (rules, rules_file) = match src {
        "pi" => ("~/.pi/agent/AGENTS.md", &app.paths.pi_agents),
        "kilo" => ("~/.config/kilo/AGENTS.md", &app.paths.kilo_agents),
        "commandcode" => ("~/.commandcode/AGENTS.md", &app.paths.commandcode_agents),
        _ => ("~/.config/opencode/AGENTS.md", &app.paths.opencode_agents),
    };
    let (p_inp, p_cr, p_out, p_cw) = (
        t_str(t, "inp"),
        t_str(t, "cr"),
        t_str(t, "out"),
        t_str(t, "cw"),
    );
    let all = format!("{p_inp}+{p_cr}+{p_out}+{p_cw}");
    let rows = db::q(
        con,
        &format!(
            "SELECT COUNT(*) turns, COALESCE(SUM(inp+cw5+cw1h),0) fresh, COALESCE(SUM(cr),0) cr, COALESCE(SUM({all}),0) cost, \
             COALESCE(SUM({p_inp}+{p_cw}),0) c_fresh, COALESCE(SUM(CASE WHEN sidechain=1 THEN {all} END),0) c_sub, \
             COUNT(DISTINCT CASE WHEN sidechain=1 THEN agent END) subs FROM msgs WHERE {w}"
        ),
        a,
    )?;
    let Some(k) = rows.first().filter(|k| i_of(k, "turns") > 0) else {
        return Ok(Vec::new());
    };
    let cost = f_of(k, "cost");
    let pct = |x: f64| if cost != 0.0 { 100.0 * x / cost } else { 0.0 };
    let tok = |n: f64| fmt_tok(ctx, app, n);
    let money = |v: f64| ctx.money(app, v, 2);
    let mut recs: Vec<Rec> = Vec::new();
    let mut add = |fields: Value| {
        let Value::Object(fields) = fields else {
            return;
        };
        let mut m = Obj::new();
        m.insert(
            "confidence".to_string(),
            val_s(ctx.tr(app, "medium", "media")),
        );
        m.insert("tools".to_string(), Value::Array(Vec::new()));
        m.extend(fields);
        for (k, start) in [("id", format!("{src}-")), ("title", format!("{name}: "))] {
            let text = start + &str_of(&m, k);
            m.insert(k.to_string(), val_s(&text));
        }
        recs.push(m);
    };

    // 1) Long sessions: every reply resends the whole conversation
    let size = "(inp+cr+cw5+cw1h)";
    let big = db::q(
        con,
        &format!(
            "SELECT session, MAX({size}) peak, SUM((CASE WHEN {size}>{LONG_CTX} THEN ({p_inp}+{p_cr}+{p_cw})*(1-{LONG_CTX}.0/{size}) ELSE 0 END)) over \
             FROM msgs WHERE sidechain=0 AND {w} GROUP BY session HAVING peak > {LONG_CTX} ORDER BY peak DESC"
        ),
        a,
    )?;
    let c_over: f64 = big.iter().map(|x| f_of(x, "over")).sum::<f64>() + 0.0;
    let line = tok(LONG_CTX as f64);
    let (top_en, top_es) = big.first().map_or_else(Default::default, |x| {
        let peak = tok(f_of(x, "peak"));
        (
            format!(" (the largest reached {peak})"),
            format!(" (la mayor llegó a {peak})"),
        )
    });
    add(obj! {
        "id" => val_s("ctx"),
        "title" => val_s(&ctx.trf(app,
            format!("Long sessions resend the whole conversation (over {line})"),
            format!("Las sesiones largas reenvían toda la conversación (más de {line})"))),
        "status" => val_s(if big.is_empty() { "ok" } else { "todo" }),
        "impact" => val_f(c_over),
        "impact_note" => val_s(ctx.tr(app, "upper bound: cost of the context above the line", "techo: coste del contexto por encima de la línea")),
        "evidence" => val_s(&ctx.trf(app,
            format!("{} session(s) went past {line} tokens of context{top_en}. Each reply resends it all: the part above the line cost ~{} ({}% of {name}'s cost).", big.len(), money(c_over), pf(pct(c_over), 0)),
            format!("{} sesión(es) pasaron de {line} tokens de contexto{top_es}. Cada respuesta lo reenvía entero: la parte por encima costó ~{} (el {}% del coste de {name}).", big.len(), money(c_over), pf(pct(c_over), 0)))),
        "action" => val_s(&ctx.trf(app,
            format!("Start a new session (/new) when you switch task and /compact a long one before carrying on. {name} only compacts by itself when the model's window is almost full."),
            format!("Abre una sesión nueva (/new) al cambiar de tarea y haz /compact en una larga antes de seguir. {name} solo compacta por su cuenta cuando la ventana del modelo está casi llena."))),
        "verify" => val_s(&ctx.trf(app,
            format!("New sessions stop going past {line}."),
            format!("Las sesiones nuevas dejan de pasar de {line}."))),
        "tradeoff" => val_s(ctx.tr(app, "Compacting loses detail of the conversation.", "Compactar pierde detalle de la conversación.")),
        "metric" => val_i(big.len() as i64),
        "metric_label" => val_s(&ctx.trf(app, format!("sessions over {line}"), format!("sesiones de más de {line}"))),
        "prompt" => val_s(""),
    });

    // 2) Cache: a low share means the start of the requests keeps changing, or the provider does not cache
    let (fresh, cr, c_fresh) = (f_of(k, "fresh"), f_of(k, "cr"), f_of(k, "c_fresh"));
    let hit = if fresh + cr != 0.0 {
        100.0 * cr / (fresh + cr)
    } else {
        0.0
    };
    let good = hit >= 80.0;
    add(obj! {
        "id" => val_s("cache"),
        "title" => val_s(ctx.tr(app, "Input read from the cache", "Entrada leída de la caché")),
        "status" => val_s(if good { "ok" } else { "todo" }),
        "impact" => val_f(if good { 0.0 } else { c_fresh * 0.5 }),
        "impact_note" => val_s(ctx.tr(app, "if half of the uncached input came from the cache", "si la mitad de la entrada sin caché viniera de ella")),
        "evidence" => val_s(&ctx.trf(app,
            format!("{}% of the input came from the cache, which is much cheaper. The rest ({} tokens) cost {}.", pf(hit, 0), tok(fresh), money(c_fresh)),
            format!("El {}% de la entrada salió de la caché, que es mucho más barata. El resto ({} tokens) costó {}.", pf(hit, 0), tok(fresh), money(c_fresh)))),
        "action" => val_s(if good {
            ctx.tr(app, "Keep it: do not switch model inside a session and do not edit AGENTS.md mid-task; after a long pause, a new session is cheaper.",
                "Mantenerlo: no cambies de modelo dentro de una sesión ni edites AGENTS.md a mitad de tarea; tras una pausa larga, una sesión nueva sale más barata.")
        } else {
            ctx.tr(app, "Avoid switching model inside a session, editing AGENTS.md mid-task and resuming sessions after long pauses. Some providers do not cache at all: check yours.",
                "Evita cambiar de modelo dentro de una sesión, editar AGENTS.md a mitad de tarea y retomar sesiones tras pausas largas. Algunos proveedores no tienen caché: comprueba el tuyo.")
        }),
        "verify" => val_s(ctx.tr(app, "The share stays over 80%.", "El porcentaje se mantiene por encima del 80%.")),
        "tradeoff" => val_s(ctx.tr(app, "None.", "Ninguna.")),
        "metric" => val_f(round_n(hit, 1)),
        "metric_label" => val_s(ctx.tr(app, "% of input from the cache", "% de la entrada desde la caché")),
        "prompt" => val_s(""),
    });

    // 3) Subagents: without a model of their own they run on the one of the session that calls them
    let subs = i_of(k, "subs");
    if subs > 0 {
        let c_sub = f_of(k, "c_sub");
        let share = pct(c_sub);
        let dear = share > 25.0;
        let (cost_en, cost_es) = (
            format!("cost {} ({}% of {name}'s cost)", money(c_sub), pf(share, 0)),
            format!(
                "costaron {} (el {}% del coste de {name})",
                money(c_sub),
                pf(share, 0)
            ),
        );
        let config = if src == "kilo" {
            "kilo.json"
        } else {
            "opencode.json"
        };
        let (evidence, action, prompt) = if src == "pi" {
            (
                ctx.trf(app,
                    format!("{subs} tool call(s) used a model on their own and {cost_en}. Pi has no subagents: an extension runs them."),
                    format!("{subs} llamada(s) a herramientas usaron un modelo por su cuenta y {cost_es}. Pi no trae subagentes: los lanza una extensión.")),
                ctx.tr(app, "Give the extension that runs them a cheaper model for searching and reading.",
                    "Da a la extensión que los lanza un modelo más barato para buscar y leer.").to_string(),
                ctx.tr(app, "Find which of my Pi extensions runs subagents or calls a model on its own, and propose a cheaper model, from the providers I already have, for what only searches or reads. Show me the diff before saving.",
                    "Busca cuál de mis extensiones de Pi lanza subagentes o llama a un modelo por su cuenta y propón un modelo más barato, de los proveedores que ya tengo, para lo que solo busca o lee. Enséñame el diff antes de guardar.").to_string(),
            )
        } else {
            (
                ctx.trf(app,
                    format!("{subs} subagent(s) {cost_en}. A subagent without a model of its own uses the one of the session that calls it."),
                    format!("{subs} subagente(s) {cost_es}. Un subagente sin modelo propio usa el de la sesión que lo llama.")),
                ctx.trf(app,
                    format!("Give the subagents that search or read a cheaper model in {config}."),
                    format!("Da a los subagentes que buscan o leen un modelo más barato en {config}.")),
                ctx.trf(app,
                    format!("Look at the subagents I use in {name} and propose a cheaper model, from the providers I already have, for the ones that only search or read. Set it in {config} with the keys my {name} version uses, without touching anything else. Show me the diff before saving."),
                    format!("Mira los subagentes que uso en {name} y propón un modelo más barato, de los proveedores que ya tengo, para los que solo buscan o leen. Ponlo en {config} con las claves que use mi versión de {name}, sin tocar nada más. Enséñame el diff antes de guardar.")),
            )
        };
        add(obj! {
            "id" => val_s("subagents"),
            "title" => val_s(ctx.tr(app, "Subagents", "Subagentes")),
            "status" => val_s(if dear { "todo" } else { "info" }),
            "impact" => val_f(if dear { c_sub * 0.5 } else { 0.0 }),
            "impact_note" => val_s(ctx.tr(app, "assuming a model at half the price", "suponiendo un modelo a mitad de precio")),
            "evidence" => val_s(&evidence),
            "action" => val_s(if dear {
                &action
            } else {
                ctx.tr(app, "They cost little: leave them as they are.", "Cuestan poco: déjalos como están.")
            }),
            "verify" => val_s(&ctx.trf(app,
                format!("Subagents drop below 25% of {name}'s cost."),
                format!("Los subagentes bajan del 25% del coste de {name}."))),
            "tradeoff" => val_s(ctx.tr(app, "A cheaper model can miss things on hard tasks.", "Un modelo más barato puede fallar en tareas difíciles.")),
            "metric" => val_f(round_n(share, 1)),
            "metric_label" => val_s(&ctx.trf(app,
                format!("% of {name}'s cost on subagents"),
                format!("% del coste de {name} en subagentes"))),
            "prompt" => val_s(if dear { &prompt } else { "" }),
        });
    }

    // 4) Big tool outputs stay in the session and are resent on every reply
    let outs = db::q(
        con,
        &format!("SELECT COUNT(*) n, COALESCE(SUM(result_chars),0) ch, COALESCE(MAX(result_chars),0) top FROM tools WHERE result_chars > 20000 AND {w}"),
        a,
    )?;
    let outs = outs.into_iter().next().unwrap_or_default();
    let n = i_of(&outs, "n");
    let many = n >= 3;
    let (sum, top) = (tok(f_of(&outs, "ch") / 4.0), tok(f_of(&outs, "top") / 4.0));
    add(obj! {
        "id" => val_s("tool-output"),
        "title" => val_s(ctx.tr(app, "Long tool outputs stay in the session", "Las salidas largas de herramientas se quedan en la sesión")),
        "status" => val_s(if many { "todo" } else { "ok" }),
        "impact" => Value::Null,
        "impact_note" => val_s(ctx.tr(app, "cannot be converted to money exactly: it fills the context and is resent on every reply",
            "no se puede pasar a dinero con exactitud: llena el contexto y se reenvía en cada respuesta")),
        "evidence" => val_s(&ctx.trf(app,
            format!("{n} call(s) returned over ~5K tokens (~{sum} in total, the largest ~{top})."),
            format!("{n} llamada(s) devolvieron más de ~5K tokens (~{sum} en total, la mayor ~{top})."))),
        "action" => val_s(if many {
            ctx.tr(app, "Ask in AGENTS.md to cut long outputs at the source: rg -m, head / Select-Object -First, --stat before a full diff.",
                "Pide en AGENTS.md cortar las salidas largas en origen: rg -m, head / Select-Object -First, --stat antes del diff completo.")
        } else {
            ctx.tr(app, "Outputs are short: nothing to do.", "Las salidas son cortas: nada que hacer.")
        }),
        "verify" => val_s(ctx.tr(app, "Fewer than 3 outputs over ~5K tokens in the period.", "Menos de 3 salidas de más de ~5K tokens en el periodo.")),
        "tradeoff" => val_s(ctx.tr(app, "Sometimes it will have to run a command twice to see more.", "A veces tendrá que repetir un comando para ver más.")),
        "metric" => val_i(n),
        "metric_label" => val_s(ctx.tr(app, "outputs over ~5K tokens", "salidas de más de ~5K tokens")),
        "prompt" => val_s(&if many {
            ctx.trf(app,
                format!("Add a short rule to {rules} (create it if missing, keep what is there): limit command output at the source (rg -m 50, head -n 100 or Select-Object -First 100, git diff --stat before the full diff) and read files by ranges. Show me the diff before saving."),
                format!("Añade una regla corta a {rules} (créalo si no existe y conserva lo que haya): limitar la salida de los comandos en origen (rg -m 50, head -n 100 o Select-Object -First 100, git diff --stat antes del diff completo) y leer ficheros por tramos. Enséñame el diff antes de guardar."))
        } else { String::new() }),
    });

    // 5) A long global AGENTS.md is sent with every request
    let chars = std::fs::metadata(rules_file)
        .ok()
        .filter(|m| m.is_file())
        .map_or(0, |m| m.len() as i64);
    if chars > 8000 {
        let (turns, size) = (i_of(k, "turns"), tok(chars as f64 / 4.0));
        add(obj! {
            "id" => val_s("agents-md"),
            "title" => val_s(ctx.tr(app, "Your AGENTS.md goes with every request", "Tu AGENTS.md va en cada petición")),
            "status" => val_s("todo"),
            "impact" => Value::Null,
            "impact_note" => val_s(ctx.tr(app, "cheap when it is read from the cache, but on every turn", "barato cuando se lee de la caché, pero en cada turno")),
            "evidence" => val_s(&ctx.trf(app,
                format!("{rules} has {chars} characters (~{size} tokens) and goes into all {turns} requests."),
                format!("{rules} tiene {chars} caracteres (~{size} tokens) y va en las {turns} peticiones."))),
            "action" => val_s(ctx.tr(app, "Keep only the rules that apply everywhere; move the rest to each project's AGENTS.md.",
                "Deja solo las reglas que valen para todo; lo demás, al AGENTS.md de cada proyecto.")),
            "verify" => val_s(ctx.tr(app, "It drops under 8,000 characters.", "Baja de 8.000 caracteres.")),
            "tradeoff" => val_s(ctx.tr(app, "None if what moves goes to the right project.", "Ninguna si lo que se mueve va al proyecto correcto.")),
            "metric" => val_i(chars),
            "metric_label" => val_s(ctx.tr(app, "characters", "caracteres")),
            "prompt" => val_s(&ctx.trf(app,
                format!("Review {rules} and propose a shorter version that keeps only the rules for every project. Show me the diff before saving."),
                format!("Revisa {rules} y propón una versión más corta que deje solo las reglas para todos los proyectos. Enséñame el diff antes de guardar."))),
        });
    }
    Ok(recs)
}

/// A tool that fails three or more times in a row in the same conversation: each retry is a full request.
// failures minutes apart, or of another command, are not one stubborn retry
fn same_attempt(before: &Obj, now: &Obj) -> bool {
    let at = |r: &Obj| local(r.get("ts").unwrap_or(&Value::Null));
    if let (Some(a), Some(b)) = (at(before), at(now)) {
        if total_seconds(b, a) > 600.0 {
            return false;
        }
    }
    let program = |r: &Obj| {
        str_of(r, "head")
            .split_whitespace()
            .next()
            .map(str::to_string)
    };
    str_of(now, "name") != "Bash" || program(before) == program(now)
}

pub fn error_loops_rec(
    con: &rusqlite::Connection,
    ctx: &Ctx,
    app: &App,
    w: &str,
    a: &[SqlArg],
    c_expr: &str,
) -> Result<Option<Rec>, String> {
    let sql = format!(
        // parallel calls of one request are one attempt, and its cost counts once
        "SELECT t.session, t.name, MAX(COALESCE(t.is_error,0)) is_error, t.day, m.ts ts, MAX(t.input_head) head, {} cost FROM tools t JOIN msgs m ON m.id = t.msg_id WHERE t.sidechain=0 AND {} GROUP BY t.session, t.msg_id, t.name ORDER BY t.session, m.ts",
        qualify(c_expr, "m.model"),
        w.replace("day", "t.day").replace("client", "t.client").replace("src", "t.src")
    );
    let rows = db::q(con, &sql, a)?;
    #[derive(Default, Clone)]
    struct LoopAcc {
        n: i64,
        tries: i64,
        cost: f64,
        sessions: HashSet<String>,
        days: HashSet<String>,
    }
    let mut order: Vec<String> = Vec::new();
    let mut loops: HashMap<String, LoopAcc> = HashMap::new();
    let mut run: Vec<Obj> = Vec::new();
    let close = |run: &Vec<Obj>, order: &mut Vec<String>, loops: &mut HashMap<String, LoopAcc>| {
        if run.len() >= 3 {
            let name = str_of(&run[0], "name");
            if !loops.contains_key(&name) {
                order.push(name.clone());
            }
            let b = loops.entry(name).or_default();
            b.n += 1;
            b.tries += run.len() as i64;
            b.cost += run[1..].iter().map(|x| f_of(x, "cost")).sum::<f64>();
            b.sessions.insert(str_of(&run[0], "session"));
            b.days.insert(str_of(&run[0], "day"));
        }
    };
    for r in &rows {
        let is_err = py_truthy(r.get("is_error").unwrap_or(&Value::Null));
        if !run.is_empty()
            && (str_of(r, "session") != str_of(&run[run.len() - 1], "session")
                || str_of(r, "name") != str_of(&run[run.len() - 1], "name")
                || !is_err
                || !same_attempt(&run[run.len() - 1], r))
        {
            close(&run, &mut order, &mut loops);
            run.clear();
        }
        if is_err {
            run.push(r.clone());
        }
    }
    close(&run, &mut order, &mut loops);
    if loops.is_empty() {
        return Ok(None);
    }
    let total: f64 = loops.values().map(|b| b.cost).sum();
    let n: i64 = loops.values().map(|b| b.n).sum();
    let mut sorted = order.clone();
    sorted.sort_by(|x, y| {
        loops[y]
            .cost
            .partial_cmp(&loops[x].cost)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let top: Vec<String> = sorted.iter().take(3).cloned().collect();
    let parts_en = top
        .iter()
        .map(|k| {
            let b = &loops[k];
            format!(
                "{}: {} ({} tries, {})",
                k,
                b.n,
                b.tries,
                ctx.money(app, b.cost, 2)
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let parts_es = top
        .iter()
        .map(|k| {
            let b = &loops[k];
            format!(
                "{}: {} ({} intentos, {})",
                k,
                b.n,
                b.tries,
                ctx.money(app, b.cost, 2)
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let mut sessions: HashSet<String> = HashSet::new();
    let mut days: HashSet<String> = HashSet::new();
    for b in loops.values() {
        sessions.extend(b.sessions.iter().cloned());
        days.extend(b.days.iter().cloned());
    }
    let rec = match obj! {
        "id" => val_s("error-loops"),
        "title" => val_s(ctx.tr(app, "A tool kept failing and was retried again and again", "Una herramienta fallaba y se reintentaba una y otra vez")),
        "status" => val_s("todo"),
        "impact" => val_f(total),
        "impact_note" => val_s(ctx.tr(app, "measured: the requests that issued the retries, not the first try", "medido: las peticiones de los reintentos, sin contar el primer intento")),
        "confidence" => val_s(ctx.tr(app, "high for the amount, medium for how much is avoidable", "alta en el importe, media en cuánto se puede evitar")),
        "evidence" => val_s(&ctx.trf(app,
            format!("{} run(s) of 3 or more failures in a row in {} session(s): {}. {}.", n, sessions.len(), ctx.money(app, total, 2), parts_en),
            format!("{} racha(s) de 3 o más fallos seguidos en {} sesión(es): {}. {}.", n, sessions.len(), ctx.money(app, total, 2), parts_es))),
        "action" => val_s(ctx.tr(app, "When the same tool fails twice, stop and change the approach: read the error, check the path, the options or the environment, or ask. For scripts and browser automation, keep the ones that work and reuse them.", "Cuando la misma herramienta falla dos veces, para y cambia de enfoque: lee el error, revisa la ruta, las opciones o el entorno, o pregunta. Con scripts y automatización del navegador, guarda los que funcionan y reutilízalos.")),
        "verify" => val_s(ctx.tr(app, "This card's runs and amount drop.", "Las rachas y el importe de esta tarjeta bajan.")),
        "tradeoff" => val_s(ctx.tr(app, "None to speak of.", "Ninguna relevante.")),
        "metric" => val_i(n),
        "metric_label" => val_s(ctx.tr(app, "runs of 3+ failures", "rachas de 3+ fallos")),
        "sample" => obj!{"sessions" => val_i(sessions.len() as i64), "days" => val_i(days.len() as i64)},
        "tools" => Value::Array(Vec::new()),
        "prompt" => val_s(ctx.tr(app, "Add to my ~/.claude/CLAUDE.md a short rule: if the same tool fails twice in a row, stop, explain the error and change the approach instead of retrying. Show me the diff before saving.", "Añade a mi ~/.claude/CLAUDE.md una regla corta: si la misma herramienta falla dos veces seguidas, parar, explicar el error y cambiar de enfoque en vez de reintentar. Enséñame el diff antes de guardar.")),
    } {
        Value::Object(m) => m,
        _ => Obj::new(),
    };
    Ok(Some(rec))
}

/// The global CLAUDE.md (with its @imports) is read on every turn of every session.
pub fn claude_md_rec(ctx: &Ctx, app: &App, fx: &Obj) -> Option<Rec> {
    let parts = fx
        .get("parts")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let md_val = parts
        .iter()
        .filter_map(|p| p.as_object())
        .find(|p| str_of(p, "k") == "claude_md")
        .and_then(|p| p.get("tokens").cloned())
        .unwrap_or(val_i(0));
    let md = num_f(&md_val).unwrap_or(0.0);
    let base = f_of(fx, "base");
    if md <= 2500.0 || base == 0.0 {
        return None;
    }
    let save = f_of(fx, "cost") * (md - 2000.0) / base * 0.5;
    let sessions = i_of(fx, "sessions");
    let rec = match obj! {
        "id" => val_s("claude-md"),
        "title" => val_s(ctx.tr(app, "Your CLAUDE.md is read on every single turn", "Tu CLAUDE.md se lee en cada turno")),
        "status" => val_s("todo"),
        "impact" => val_f(save),
        "impact_note" => val_s(ctx.tr(app, "its share of the fixed cost, only the part over 2K tokens, halved", "su parte del coste fijo, solo lo que pasa de 2K tokens, a la mitad")),
        "confidence" => val_s(ctx.tr(app, "medium", "media")),
        "evidence" => val_s(&ctx.trf(app,
            format!("~/.claude/CLAUDE.md and its @imports take ~{} tokens and go into every request of {} session(s). Trimming it to ~2K would save about {} in the period.", fmt_tok(ctx, app, md), sessions, ctx.money(app, save, 2)),
            format!("~/.claude/CLAUDE.md y sus @imports ocupan ~{} tokens y van en cada petición de {} sesión(es). Dejarlo en ~2K ahorraría unos {} en el periodo.", fmt_tok(ctx, app, md), sessions, ctx.money(app, save, 2)))),
        "action" => val_s(ctx.tr(app, "Keep in CLAUDE.md only what applies to almost every task. Move procedures and long reference to skills (loaded only when used) or to files you point to, and import project-specific files only in that project.", "Deja en CLAUDE.md solo lo que aplica a casi todas las tareas. Pasa procedimientos y referencias largas a skills (se cargan solo al usarlas) o a ficheros que se citen, e importa lo de cada proyecto solo en ese proyecto.")),
        "verify" => val_s(ctx.tr(app, "The fixed cost card shows CLAUDE.md smaller.", "La tarjeta de coste fijo muestra CLAUDE.md más pequeño.")),
        "tradeoff" => val_s(ctx.tr(app, "An instruction moved to a skill is only followed when the skill loads.", "Una instrucción que pasa a una skill solo se sigue cuando la skill se carga.")),
        "metric" => md_val.clone(),
        "metric_label" => val_s(ctx.tr(app, "tokens in CLAUDE.md", "tokens en CLAUDE.md")),
        "tools" => Value::Array(Vec::new()),
        "prompt" => val_s(ctx.tr(app, "Read my ~/.claude/CLAUDE.md and its @imports and propose, section by section, what to keep, what to move to a skill and what to drop, aiming at under 2K tokens. Don't change anything until I approve the diff.", "Lee mi ~/.claude/CLAUDE.md y sus @imports y propón, sección a sección, qué dejar, qué pasar a una skill y qué quitar, para que quede por debajo de 2K tokens. No cambies nada hasta que apruebe el diff.")),
    } {
        Value::Object(m) => m,
        _ => Obj::new(),
    };
    Some(rec)
}

/// An MCP server whose tools are loaded in every session but almost never used costs its share of the fixed cost.
pub fn mcp_rec(
    con: &rusqlite::Connection,
    ctx: &Ctx,
    app: &App,
    w: &str,
    a: &[SqlArg],
    fx: &Obj,
) -> Result<Vec<Rec>, String> {
    let servers = match fx.get("servers") {
        Some(Value::Object(m)) => m.clone(),
        _ => return Ok(Vec::new()),
    };
    if servers.is_empty() || f_of(fx, "base") == 0.0 {
        return Ok(Vec::new());
    }
    // the use is counted in every session, so it is compared with every session, not only
    // with the few that logged which tools they had
    let total = db::q(
        con,
        &format!("SELECT COUNT(DISTINCT session) n FROM msgs WHERE {w}"),
        a,
    )?
    .first()
    .map(|r| i_of(r, "n"))
    .unwrap_or(0);
    // one card per server: saying no to one must not hide the others
    let mut out = Vec::new();
    for (srv, srv_val) in &servers {
        let Some(s_obj) = srv_val.as_object() else {
            continue;
        };
        let tokens = f_of(s_obj, "tokens");
        let sessions = i_of(s_obj, "sessions");
        if tokens < 2000.0 || sessions < 3 {
            continue;
        }
        let pat = format!("{}%", format!("mcp__{}__", srv).replace('_', "\\_"));
        let mut args: Vec<SqlArg> = vec![s(&pat)];
        args.extend(a.iter().cloned());
        let rows = db::q(
            con,
            &format!(
                "SELECT COUNT(DISTINCT session) n FROM tools WHERE name LIKE ? ESCAPE '\\' AND {}",
                w
            ),
            &args,
        )?;
        let used = rows.first().map(|r| i_of(r, "n")).unwrap_or(0);
        if used * 5 >= total.max(sessions) {
            continue;
        }
        let cost = f_of(fx, "cost") * tokens / f_of(fx, "base") * sessions as f64
            / i_of(fx, "measured").max(1) as f64;
        let total = total.max(sessions);
        let rec = match obj! {
            "id" => val_s(&format!("mcp-{:08x}", crc32(srv.as_bytes()))),
            "title" => val_s(&ctx.trf(app,
                format!("The MCP server {} is loaded in {} of {} sessions and almost never used", srv, sessions, total),
                format!("El servidor MCP {} se carga en {} de {} sesiones y casi no se usa", srv, sessions, total))),
            "status" => val_s("todo"),
            "impact" => val_f(cost),
            "impact_note" => val_s(ctx.tr(app, "its share of the fixed cost of every session", "su parte del coste fijo de cada sesión")),
            "confidence" => val_s(ctx.tr(app, "medium", "media")),
            "evidence" => val_s(&ctx.trf(app,
                format!("Its tool definitions take ~{} tokens in each request of {} session(s); its tools were used in {} of {}. Every reply reads them again: ~{} in the period.", fmt_tok(ctx, app, tokens), sessions, used, total, ctx.money(app, cost, 2)),
                format!("Sus definiciones ocupan ~{} tokens en cada petición de {} sesión(es); sus herramientas se usaron en {} de {}. Cada respuesta las vuelve a leer: ~{} en el periodo.", fmt_tok(ctx, app, tokens), sessions, used, total, ctx.money(app, cost, 2)))),
            "action" => val_s(&ctx.trf(app,
                format!("Disable {} where you don't need it (/mcp, or enable it per project), or turn on tool search so its tools load only when needed.", srv),
                format!("Desactiva {} donde no lo necesites (/mcp, o actívalo solo en su proyecto), o activa la búsqueda de herramientas para que se carguen solo al usarlas.", srv))),
            "verify" => val_s(ctx.tr(app, "The fixed cost card shows that server smaller or gone.", "La tarjeta de coste fijo lo muestra más pequeño o ya no sale.")),
            "tradeoff" => val_s(ctx.tr(app, "When you do need it, you enable it again.", "Cuando lo necesites, hay que volver a activarlo.")),
            "metric" => val_i(round_int(tokens)),
            "metric_label" => val_s(ctx.tr(app, "tokens per request", "tokens por petición")),
            "tools" => Value::Array(vec![obj! {
                "n" => val_s("/mcp"),
                "k" => val_s(ctx.tr(app, "command", "comando")),
                "why" => val_s(ctx.tr(app, "enable or disable servers", "activar o desactivar servidores")),
                "cost" => val_s(ctx.tr(app, "free", "gratis")),
            }]),
            "prompt" => val_s(&ctx.trf(app,
                format!("Check where the MCP server {} is configured (~/.claude.json, .mcp.json or a plugin) and propose how to enable it only in the projects that use it. Show me the diff before saving.", srv),
                format!("Mira dónde está configurado el servidor MCP {} (~/.claude.json, .mcp.json o un plugin) y propón cómo activarlo solo en los proyectos que lo usan. Enséñame el diff antes de guardar.", srv))),
        } {
            Value::Object(m) => m,
            _ => Obj::new(),
        };
        out.push(rec);
    }
    Ok(out)
}

/// How long something has to be on offer before not using it means something.
const UNUSED_DAYS: i64 = 14;

/// Every request carries the name and description of each skill and agent: what the ones never called cost,
/// and how to turn off each of them.
pub fn unused_rec(
    con: &rusqlite::Connection,
    ctx: &Ctx,
    app: &App,
    agent: &str,
    fx: &Obj,
    lists: &Lists,
) -> Result<Option<Rec>, String> {
    let claude = agent == "claude";
    let sessions = i_of(fx, "listed");
    if sessions < 3 {
        return Ok(None);
    }
    let rows = db::q(con, "SELECT kind, name FROM used WHERE src=?", &[s(agent)])?;
    let used: Vec<(String, String)> = rows
        .iter()
        .map(|r| (str_of(r, "kind"), str_of(r, "name")))
        .collect();
    // the prefix is optional when it is typed
    let short = |name: &str| name.rsplit(':').next().unwrap_or(name).to_lowercase();
    let calls: HashSet<(&str, String)> = used.iter().map(|(k, n)| (k.as_str(), short(n))).collect();
    // `name (other)` can be called with both
    let is_used = |kind: &str, name: &str| {
        let mut names = name.trim_end_matches(')').split(" (");
        names.any(|n| calls.contains(&(kind, short(n))))
    };

    // a plugin is turned off whole: using anything of it keeps the rest
    let (mut plugins, own) = if claude {
        (plain_plugins(app), own_agents(app))
    } else {
        Default::default()
    };
    for (kind, name) in used.iter().chain(lists.keys()) {
        if let Some((plugin, _)) = name.split_once(':').filter(|_| is_used(kind, name)) {
            plugins.remove(plugin);
        }
    }
    if !plugins.is_empty() {
        for r in db::q(
            con,
            "SELECT DISTINCT name FROM tools WHERE name LIKE 'mcp\\_\\_plugin\\_%' ESCAPE '\\'",
            &[],
        )? {
            let tool = str_of(&r, "name");
            plugins.retain(|p, _| !tool.starts_with(&format!("mcp__plugin_{}_", tool_prefix(p))));
        }
    }
    // what Claude does not see is not in the lists, and it can be typed without the prefix
    plugins.retain(|_, dir| {
        let files = ["commands", "skills"].map(|d| paths::glob_dir(&paths::join(dir, d)));
        !files.iter().flatten().any(|file| {
            let name = file.file_stem().unwrap_or_default().to_string_lossy();
            is_used("skills", &name)
        })
    });

    // what the last sessions still load, if it is not new. Opening the lists of thousands of sessions
    // takes long: the ones just before that date are enough
    let old = timeutil::today_local() - chrono::Duration::days(UNUSED_DAYS);
    let rows = db::q(
        con,
        "SELECT kind, key name FROM (SELECT kind, ts, names, \
         ROW_NUMBER() OVER (PARTITION BY kind ORDER BY ts DESC) n, \
         ROW_NUMBER() OVER (PARTITION BY kind, ts < ?2 ORDER BY ts DESC) before FROM startup \
         WHERE src=?1 AND kind IN ('skills', 'agents')), json_each(names) \
         WHERE n <= 5 OR (ts < ?2 AND before <= 50) \
         GROUP BY kind, key HAVING MIN(n) <= 5 AND MIN(ts) < ?2",
        &[s(agent), s(&old.format("%Y-%m-%d").to_string())],
    )?;
    let settled: HashSet<(String, String)> = rows
        .iter()
        .map(|r| (str_of(r, "kind"), str_of(r, "name")))
        .collect();

    // how it is turned off, and its name -> tokens per session
    let mut off: BTreeMap<(&str, &str), f64> = BTreeMap::new();
    let (mut skills, mut agents, mut cost) = (0, 0, 0.0);
    for (item, (tokens, _, price)) in lists {
        let (kind, name) = (item.0.as_str(), item.1.as_str());
        if is_used(kind, name) || !settled.contains(item) {
            continue;
        }
        let key = match name.split_once(':') {
            Some(("anthropic-skills", skill)) if claude => ("claude.ai", skill),
            Some((plugin, _)) if plugins.contains_key(plugin) => ("plugin", plugin),
            // from an MCP server, or from a plugin that is not turned on here
            Some(_) if claude => continue,
            None if kind == "agents" && !own.contains(name) => continue,
            _ => (kind, name),
        };
        *off.entry(key).or_default() += tokens / sessions as f64;
        cost += price;
        if kind == "skills" {
            skills += 1;
        } else {
            agents += 1;
        }
    }
    let tokens: f64 = off.values().sum();
    if tokens < 2000.0 {
        return Ok(None);
    }

    let count = |and: &str, an_agent: &str| match (skills, agents) {
        (n, 0) => format!("{n} skill(s)"),
        (0, n) => format!("{n} {an_agent}"),
        (n, m) => format!("{n} skill(s) {and} {m} {an_agent}"),
    };
    let (what_en, what_es) = (count("and", "agent(s)"), count("y", "agente(s)"));
    let mut top: Vec<_> = off.iter().collect();
    top.sort_by(|a, b| b.1.total_cmp(a.1));
    let top: Vec<String> = top
        .iter()
        .take(5)
        .map(|((way, name), n)| {
            let plugin = if *way == "plugin" { "plugin " } else { "" };
            format!("{plugin}{name} (~{})", fmt_tok(ctx, app, **n))
        })
        .collect();
    let top = top.join(", ");
    let first = db::q(
        con,
        "SELECT MIN(ts) ts FROM startup WHERE src=? AND kind IN ('skills', 'agents')",
        &[s(agent)],
    )?;
    let since = first
        .first()
        .and_then(|r| local(&r["ts"]))
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default();

    let names = |way: &str| -> String {
        let of_way = off.keys().filter(|(w, _)| *w == way);
        of_way.map(|(_, n)| *n).collect::<Vec<_>>().join(", ")
    };
    let mut action: Vec<String> = Vec::new();
    let mut prompt: Vec<String> = Vec::new();
    let mut step = |way: &str, act: (&str, &str), ask: (&str, &str)| {
        let list = names(way);
        if !list.is_empty() {
            action.push(ctx.tr(app, act.0, act.1).replace("{}", &list));
            if !ask.0.is_empty() {
                prompt.push(format!("{}: {list}.", ctx.tr(app, ask.0, ask.1)));
            }
        }
    };
    if claude {
        step("plugin",
            ("Turn off the plugins in /plugin > Installed.", "Desactiva los plugins en /plugin > Installed."),
            ("Plugins to turn off in enabledPlugins of ~/.claude/settings.json, after checking what else each one brings",
             "Plugins que desactivar en enabledPlugins de ~/.claude/settings.json, tras mirar qué más trae cada uno"));
        step("skills",
            ("Leave the skills that are not from a plugin only for when you type them: \"user-invocable-only\" in skillOverrides of ~/.claude/settings.json (/skills does it for one project).",
             "Deja las skills que no son de un plugin solo para cuando las escribas tú: \"user-invocable-only\" en skillOverrides de ~/.claude/settings.json (/skills lo hace en un solo proyecto)."),
            ("Skills to set to \"user-invocable-only\" in skillOverrides of ~/.claude/settings.json, without touching the files of any project (disable-model-invocation: true in the frontmatter if it is a file of ~/.claude/commands)",
             "Skills que poner a \"user-invocable-only\" en skillOverrides de ~/.claude/settings.json, sin tocar los ficheros de ningún proyecto (disable-model-invocation: true en el frontmatter si es un fichero de ~/.claude/commands)"));
        step(
            "agents",
            (
                "Move the agents out of ~/.claude/agents.",
                "Saca los agentes de ~/.claude/agents.",
            ),
            (
                "Agents to move from ~/.claude/agents to a folder that is not loaded",
                "Agentes que mover de ~/.claude/agents a una carpeta que no se cargue",
            ),
        );
        step("claude.ai",
            ("The ones from claude.ai ({}) are turned off there, in Customize > Skills. Some of Anthropic's always come: only syncClaudeAiSkills: false in ~/.claude/settings.json stops them, and it stops all of them.",
             "Las de claude.ai ({}) se desactivan allí, en Customize > Skills. Algunas de Anthropic vienen siempre: solo las quita syncClaudeAiSkills: false en ~/.claude/settings.json, y las quita todas."),
            ("", ""));
    } else if agent == "pi" {
        step("skills",
            ("Turn them off with pi config. To keep one for when you type /skill:name, put disable-model-invocation: true in the frontmatter of its SKILL.md instead.",
             "Desactívalas con pi config. Si quieres conservar alguna para cuando escribas /skill:nombre, pon en su lugar disable-model-invocation: true en el frontmatter de su SKILL.md."),
            ("Skills to turn off in ~/.pi/agent/settings.json, each one as -path in \"skills\", or in the \"skills\" of its package if it comes from one (without touching the files of the skills)",
             "Skills que desactivar en ~/.pi/agent/settings.json, cada una como -ruta en \"skills\", o en el \"skills\" de su paquete si viene de uno (sin tocar los ficheros de las skills)"));
    } else {
        step("skills",
            ("Turn them off in ~/.codex/config.toml: a [[skills.config]] entry with enabled = false for each one, or its whole plugin.",
             "Desactívalas en ~/.codex/config.toml: una entrada [[skills.config]] con enabled = false por cada una, o su plugin entero."),
            ("Skills to turn off in ~/.codex/config.toml, with a [[skills.config]] entry and enabled = false, or with their plugin if all of its skills are here (don't show or touch any other line of the file)",
             "Skills que desactivar en ~/.codex/config.toml, con una entrada [[skills.config]] y enabled = false, o con su plugin si están aquí todas las suyas (no enseñes ni toques ninguna otra línea del fichero)"));
    }
    if !prompt.is_empty() {
        prompt.insert(0, ctx.trf(app,
            format!("I have not used any of these since {since}, and their descriptions go into every request. Propose how to stop loading them and show me the diff before saving."),
            format!("No he usado nada de esto desde el {since}, y sus descripciones van en cada petición. Propón cómo dejar de cargarlo y enséñame el diff antes de guardar.")));
    }
    let title = ctx.trf(
        app,
        format!("Your sessions load {what_en} you don't use"),
        format!("Tus sesiones cargan {what_es} que no usas"),
    );
    let money = ctx.money(app, cost, 2);
    let size = fmt_tok(ctx, app, tokens);
    let rec = match obj! {
        "id" => val_s(&if claude { "unused-skills".to_string() } else { format!("{agent}-unused-skills") }),
        "title" => val_s(&if claude { title } else { format!("{}: {title}", agent_name(agent)) }),
        "status" => val_s("todo"),
        "impact" => val_f(cost),
        "impact_note" => val_s(ctx.tr(app, "their share of the fixed cost of every session", "su parte del coste fijo de cada sesión")),
        "confidence" => val_s(ctx.tr(app, "medium", "media")),
        "evidence" => val_s(&ctx.trf(app,
            format!("Every request carries the name and description of each skill and agent. Not one of these has been used since {since}: on average, ~{size} tokens in each of {sessions} session(s), ~{money} in the period. The heaviest: {top}."),
            format!("Cada petición lleva el nombre y la descripción de cada skill y agente. Estos no se han usado ni una vez desde el {since}: de media, ~{size} tokens en cada una de {sessions} sesión(es), ~{money} en el periodo. Los que más ocupan: {top}."))),
        "action" => val_s(&action.join(" ")),
        "verify" => val_s(ctx.tr(app, "In new sessions, the fixed cost card shows skills and agents smaller.", "En las sesiones nuevas, la tarjeta de coste fijo muestra skills y agentes más pequeños.")),
        "tradeoff" => val_s(if claude {
            ctx.tr(app, "Claude stops picking them by itself: you have to type /name, or turn the plugin or the agent back on. An agent can count on one of these skills. If the descriptions were being cut to fit, the ones that stay grow back a little.",
                "Claude deja de elegirlos por su cuenta: hay que escribir /nombre, o volver a activar el plugin o el agente. Un agente puede contar con una de estas skills. Si las descripciones se estaban recortando para caber, las que se quedan crecen un poco.")
        } else if agent == "pi" {
            ctx.tr(app, "Pi stops picking them by itself. The ones turned off with pi config do not answer to /skill:name either, until you turn them back on.",
                "Pi deja de elegirlas por su cuenta. Las que desactives con pi config tampoco responden a /skill:nombre hasta que las vuelvas a activar.")
        } else {
            ctx.tr(app, "Codex stops picking them by itself. If the descriptions were being cut to fit, the ones that stay grow back a little.",
                "Codex deja de elegirlas por su cuenta. Si las descripciones se estaban recortando para caber, las que se quedan crecen un poco.")
        }),
        "metric" => val_i(round_int(tokens)),
        "metric_label" => val_s(ctx.tr(app, "tokens per session", "tokens por sesión")),
        "tools" => Value::Array(Vec::new()),
        "prompt" => val_s(&prompt.join(" ")),
    } {
        Value::Object(m) => m,
        _ => Obj::new(),
    };
    Ok(Some(rec))
}

// ---------------------------------------------------------------- dynamic findings

pub const DYN_MIN_TURNS: f64 = 20.0;
pub const DYN_RATIO: f64 = 1.5;
pub const DYN_FLOOR: f64 = 0.5;
pub const DYN_MAX: usize = 3;

struct DynCand {
    dim: &'static str,
    expr: String,
    raw: Value,
    raw_str: String,
    label: String,
    r: Obj,
    turns: f64,
    cpt: f64,
    rest_cpt: f64,
    excess: f64,
    comp: &'static str,
    comp_excess: f64,
}

// the same slice under another name, or a branch that is most of its project
fn same_messages(a: &DynCand, b: &DynCand) -> bool {
    if a.turns == b.turns && (a.excess - b.excess).abs() <= 0.02 * a.excess {
        return true;
    }
    let inside = |branch: &DynCand, project: &DynCand| {
        branch.dim == "branch"
            && project.dim == "project"
            && branch.raw_str.split('\u{1f}').next() == Some(&project.raw_str)
            && branch.turns > 0.5 * project.turns
    };
    inside(a, b) || inside(b, a)
}

/// Dynamic findings: slices (project, branch, client) whose cost per main turn stands out against the rest.
pub fn dynamic_recs(
    con: &rusqlite::Connection,
    ctx: &Ctx,
    app: &App,
    w: &str,
    a: &[SqlArg],
    c_expr: &str,
    t: &Obj,
) -> Result<Vec<Rec>, String> {
    let total = db::q(
        con,
        &format!(
            "SELECT COUNT(*) turns, COALESCE(SUM({}),0) cost, COALESCE(SUM({}),0) inp, COALESCE(SUM({}),0) cw, COALESCE(SUM({}),0) cr, COALESCE(SUM({}),0) out FROM msgs WHERE sidechain=0 AND {}",
            c_expr, t_str(t, "inp"), t_str(t, "cw"), t_str(t, "cr"), t_str(t, "out"), w
        ),
        a,
    )?;
    let total = total.into_iter().next().unwrap_or_default();
    let total_turns = f_of(&total, "turns");
    let total_cost = f_of(&total, "cost");
    if total_turns == 0.0 || total_cost == 0.0 {
        return Ok(Vec::new());
    }
    // a session belongs to the folder it started in, however it moved around afterwards
    // worked out once: asking on every row sorted each session thousands of times
    con.execute_batch(
        "DROP TABLE IF EXISTS temp.started_in;
         CREATE TEMP TABLE started_in(session TEXT PRIMARY KEY, project TEXT, ts TEXT);
         INSERT OR IGNORE INTO started_in SELECT session, project, MIN(ts) FROM msgs WHERE sidechain=0 AND session IS NOT NULL GROUP BY session;",
    )
    .map_err(|e| e.to_string())?;
    let project = "(SELECT s.project FROM started_in s WHERE s.session = msgs.session)";
    // Windows paths differ only in case for the same folder
    let fold = if cfg!(windows) { " COLLATE NOCASE" } else { "" };
    // two repositories both have a main branch
    let branch = format!(
        "CASE WHEN COALESCE(branch, '') = '' THEN '' ELSE {project} || char(31) || branch END"
    );
    let dims: [(&'static str, &str, &'static str, &'static str); 3] = [
        ("project", project, "project", "el proyecto"),
        ("branch", branch.as_str(), "branch", "la rama"),
        ("client", "client", "client", "el cliente"),
    ];
    let mut cand: Vec<DynCand> = Vec::new();
    for (dim, expr, label_en, label_es) in dims {
        let label = ctx.tr(app, label_en, label_es).to_string();
        let rows = db::q(
            con,
            &format!(
                "SELECT {} seg, COUNT(*) turns, SUM({}) cost, SUM({}) inp, SUM({}) cw, SUM({}) cr, SUM({}) out, COUNT(DISTINCT session) sessions, COUNT(DISTINCT day) days FROM msgs WHERE sidechain=0 AND {} GROUP BY 1{fold}",
                expr, c_expr, t_str(t, "inp"), t_str(t, "cw"), t_str(t, "cr"), t_str(t, "out"), w
            ),
            a,
        )?;
        for r in rows {
            let raw = r.get("seg").cloned().unwrap_or(Value::Null);
            if !py_truthy(&raw)
                || (dim == "branch" && py_str_value(&raw).ends_with("\u{1f}HEAD"))
                || (dim == "client" && raw == val_s(OTHERS))
            {
                continue;
            }
            let turns = f_of(&r, "turns");
            let rest = total_turns - turns;
            if turns < DYN_MIN_TURNS || rest < DYN_MIN_TURNS {
                continue;
            }
            let rcost = f_of(&r, "cost");
            let cpt = rcost / turns;
            let rest_cpt = (total_cost - rcost) / rest;
            if rest_cpt <= 0.0 || cpt < rest_cpt * DYN_RATIO {
                continue;
            }
            let excess = (cpt - rest_cpt) * turns;
            if excess < DYN_FLOOR {
                continue;
            }
            let mut ex: [(&'static str, f64); 4] =
                [("inp", 0.0), ("cw", 0.0), ("cr", 0.0), ("out", 0.0)];
            for e in ex.iter_mut() {
                let rk = f_of(&r, e.0);
                let tk = f_of(&total, e.0);
                e.1 = (rk / turns - (tk - rk) / rest) * turns;
            }
            let mut comp = ex[0].0;
            let mut comp_val = ex[0].1;
            for (k, v) in ex.iter().skip(1) {
                if *v > comp_val {
                    comp = k;
                    comp_val = *v;
                }
            }
            let raw_str = if py_truthy(&raw) {
                py_str_value(&raw)
            } else {
                String::new()
            };
            cand.push(DynCand {
                dim,
                expr: expr.to_string(),
                raw,
                raw_str,
                label: label.clone(),
                r,
                turns,
                cpt,
                rest_cpt,
                excess,
                comp,
                comp_excess: comp_val,
            });
        }
    }
    cand.sort_by(|x, y| {
        y.excess
            .partial_cmp(&x.excess)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut picked: Vec<&DynCand> = Vec::new();
    for c in &cand {
        if picked.len() >= DYN_MAX {
            break;
        }
        if picked.iter().any(|p| same_messages(p, c)) {
            continue;
        }
        picked.push(c);
    }
    let today = timeutil::today_local();
    let week_ago = (today - chrono::Duration::days(BENCH_DAYS))
        .format("%Y-%m-%d")
        .to_string();
    let month_ago = (today - chrono::Duration::days(4 * BENCH_DAYS))
        .format("%Y-%m-%d")
        .to_string();
    let today_iso = today.format("%Y-%m-%d").to_string();
    let comps = |k: &str| -> String {
        match k {
            "inp" => ctx
                .tr(app, "uncached input", "entrada sin caché")
                .to_string(),
            "cw" => ctx
                .tr(app, "cache writes", "escrituras de caché")
                .to_string(),
            "cr" => ctx.tr(app, "cache reads", "lecturas de caché").to_string(),
            _ => ctx.tr(app, "output", "salida").to_string(),
        }
    };
    let actions = |k: &str| -> String {
        match k {
            "cw" => ctx.tr(app,
                "Shorter sessions and fewer changes mid-session there: /clear between tasks and keep the model, effort and MCP servers stable so the cache is not rewritten.",
                "Sesiones más cortas y menos cambios a mitad de sesión ahí: /clear entre tareas y mantén estables el modelo, el esfuerzo y los servidores MCP para que no se reescriba la caché.").to_string(),
            "cr" => ctx.tr(app,
                "The conversations there get big: /compact or /clear earlier, and read files by ranges.",
                "Ahí las conversaciones se hacen grandes: /compact o /clear antes y lee los ficheros por rangos.").to_string(),
            "out" => ctx.tr(app,
                "Answers there are long: ask for shorter answers and check how much of it is thinking.",
                "Ahí las respuestas son largas: pide respuestas más cortas y mira cuánto es thinking.").to_string(),
            _ => ctx.tr(app,
                "There is a lot of new uncached text: reuse context and keep the prompt prefix stable so it hits the cache.",
                "Ahí hay mucho texto nuevo sin caché: reutiliza contexto y mantén estable el prefijo para que entre en caché.").to_string(),
        }
    };
    let mut out: Vec<Rec> = Vec::new();
    for c in picked {
        let r = &c.r;
        let name = if c.dim == "project" {
            crate::config::short_path(app, ctx, &c.raw_str)
        } else if let Some((repo, branch)) = c.raw_str.split_once('\u{1f}') {
            format!("{branch} ({})", crate::config::short_path(app, ctx, repo))
        } else {
            c.raw_str.clone()
        };
        let ratio = c.cpt / c.rest_cpt;
        let mut br_args = vec![
            s(&week_ago),
            s(&month_ago),
            s(&today_iso),
            db::from_json(&c.raw),
        ];
        br_args.extend(a[1..].iter().cloned());
        let br_rows = db::q(
            con,
            &format!(
                "SELECT CASE WHEN day >= ? THEN 1 ELSE 0 END af, COUNT(*), SUM({}) FROM msgs WHERE sidechain=0 AND src='claude' AND day >= ? AND day <= ? AND {} = ?{fold} AND {} GROUP BY 1",
                c_expr,
                c.expr,
                w.replacen("day >= ?", "1=1", 1)
            ),
            &br_args,
        )?;
        let mut br0: Option<(f64, f64)> = None;
        let mut br1: Option<(f64, f64)> = None;
        for row in &br_rows {
            let vals: Vec<&Value> = row.values().collect();
            let af = vals.first().and_then(|v| num_i(v)).unwrap_or(-1);
            let n = vals.get(1).and_then(|v| num_f(v)).unwrap_or(0.0);
            let co = vals.get(2).and_then(|v| num_f(v)).unwrap_or(0.0);
            if af == 0 {
                br0 = Some((n, co));
            } else if af == 1 {
                br1 = Some((n, co));
            }
        }
        let mean = |x: Option<(f64, f64)>| {
            x.and_then(|(n, co)| if n != 0.0 { Some(co / n) } else { None })
        };
        let mut bm = _benchmark(mean(br0), mean(br1), BENCH_DAYS, Some(&week_ago), "money");
        bm.insert("weeks".to_string(), Value::Bool(true));
        let share = 100.0 * c.excess / total_cost;
        let id = format!(
            "dyn-{:08x}",
            crc32(format!("{}:{}", c.dim, c.raw_str).as_bytes())
        );
        let turns_txt = py_str_value(r.get("turns").unwrap_or(&Value::Null));
        let sessions_val = r.get("sessions").cloned().unwrap_or(Value::Null);
        let days_val = r.get("days").cloned().unwrap_or(Value::Null);
        let comp_name = comps(c.comp);
        let rec = match obj! {
            "id" => val_s(&id),
            "title" => val_s(&ctx.trf(app,
                format!("{}× more per turn in {} {}", ctx.fnum(app, ratio, 1), c.label, name),
                format!("{}× más por turno en {} {}", ctx.fnum(app, ratio, 1), c.label, name))),
            "status" => val_s("todo"),
            "impact" => val_f(c.excess),
            "benchmark" => Value::Object(bm),
            "impact_note" => val_s(ctx.tr(app, "excess over the cost per turn of the rest, in the period", "exceso sobre el coste por turno del resto, en el periodo")),
            "confidence" => val_s(ctx.tr(app, "medium: automatic scan of your data", "media: escaneo automático de tus datos")),
            "evidence" => val_s(&ctx.trf(app,
                format!("{} main turn(s) in {} cost {} ({} per turn); the rest cost {} per turn. Most of the gap is {}: {} more in the period. Excess in total: ≈{} ({}% of the main conversation's cost).",
                    turns_txt, name, ctx.money(app, f_of(r, "cost"), 2), ctx.money(app, c.cpt, 2), ctx.money(app, c.rest_cpt, 2), comp_name, ctx.money(app, c.comp_excess, 2), ctx.money(app, c.excess, 2), ctx.fnum(app, share, 0)),
                format!("{} turno(s) principal(es) en {} costaron {} ({} por turno); el resto costó {} por turno. La mayor parte de la diferencia es {}: {} más en el periodo. Exceso total: ≈{} ({}% del coste de la conversación principal).",
                    turns_txt, name, ctx.money(app, f_of(r, "cost"), 2), ctx.money(app, c.cpt, 2), ctx.money(app, c.rest_cpt, 2), comp_name, ctx.money(app, c.comp_excess, 2), ctx.money(app, c.excess, 2), ctx.fnum(app, share, 0)))),
            "action" => val_s(&actions(c.comp)),
            "verify" => val_s(ctx.tr(app, "Its cost per turn gets close to the rest and this card disappears.", "Su coste por turno se acerca al del resto y esta tarjeta desaparece.")),
            "tradeoff" => val_s(ctx.tr(app, "Work there may be longer or harder: a higher cost per turn is not always waste.", "Puede que ahí el trabajo sea más largo o difícil: más coste por turno no siempre es desperdicio.")),
            "metric" => val_f(round_n(c.cpt, 2)),
            "metric_money" => Value::Bool(true),
            "metric_label" => val_s(ctx.tr(app, "per main turn", "por turno principal")),
            "sample" => obj!{"sessions" => sessions_val, "days" => days_val},
            "tools" => Value::Array(Vec::new()),
            "prompt" => val_s(""),
        } {
            Value::Object(m) => m,
            _ => Obj::new(),
        };
        out.push(rec);
    }
    Ok(out)
}

// ---------------------------------------------------------------- recommendations

/// Improvements based on the period data and the real configuration. Ordered: pending ones by impact.
pub fn recommendations(
    con: &rusqlite::Connection,
    ctx: &Ctx,
    app: &App,
    w: &str,
    a: &[SqlArg],
    cut: &str,
    k: &Obj,
    c_expr: &str,
    t: &Obj,
    ctx_expr: &str,
) -> Result<Vec<Rec>, String> {
    let _es = ctx.is_es(app);
    let cfg = crate::data::read_config(app);
    let mut recs: Vec<Rec> = Vec::new();
    let cost = f_of(k, "cost");
    let acw = cfg.get("autoCompactWindow").cloned().unwrap_or(Value::Null);
    let limit_v = if py_truthy(&acw) {
        acw.clone()
    } else {
        val_i(300000)
    };
    let limit = num_f(&limit_v).unwrap_or(300000.0);
    let limit = if limit == 0.0 { 300000.0 } else { limit };
    let cfg_truthy = |key: &str| cfg.get(key).map(py_truthy).unwrap_or(false);

    // 1) Context above the limit / autocompact
    let mut p1: Vec<SqlArg> = vec![s(cut), f(limit * 1.1)];
    p1.extend(a.iter().cloned());
    let after_big = db::q(
        con,
        &format!(
            "SELECT COUNT(DISTINCT session) n FROM msgs WHERE sidechain=0 AND day >= ? AND {} > ? AND {}",
            ctx_expr, w
        ),
        &p1,
    )?
    .first()
    .map(|r| i_of(r, "n"))
    .unwrap_or(0);
    let applied = py_truthy(&acw);
    // sessions from before the change cannot count against it
    let since_change = db::q(con, "SELECT day FROM applied WHERE id='ctx'", &[])?
        .first()
        .map(|r| str_of(r, "day"))
        .filter(|d| d.as_str() > cut);
    let after_big = match &since_change {
        Some(day) => {
            let mut args = p1.clone();
            args[0] = s(day);
            db::q(
                con,
                &format!(
                    "SELECT COUNT(DISTINCT session) n FROM msgs WHERE sidechain=0 AND day > ? AND {ctx_expr} > ? AND {w}"
                ),
                &args,
            )?
            .first()
            .map(|r| i_of(r, "n"))
            .unwrap_or(0)
        }
        None => after_big,
    };
    let mut seen: Vec<String> = Vec::new();
    if cfg.get("statusline").map(py_truthy).unwrap_or(false) {
        seen.push("statusLine".to_string());
    }
    if let Some(Value::Array(arr)) = cfg.get("ctx_plugins") {
        for x in arr {
            seen.push(py_str_value(x));
        }
    }
    // before and after the cut do not depend on the period on screen
    let all_time = w.replacen("day >= ?", "1=1", 1);
    let ss_all = format!(
        " AND session IN (SELECT DISTINCT session FROM msgs WHERE {})",
        all_time
    );
    let mut pc: Vec<SqlArg> = vec![s(cut), s(cut)];
    pc.extend(a[1..].iter().cloned());
    let cmp_ = db::q(
        con,
        &format!(
            "SELECT SUM(day >= ?) af, SUM(day < ?) bf FROM compacts WHERE sidechain=0 {}",
            ss_all
        ),
        &pc,
    )?
    .into_iter()
    .next()
    .unwrap_or_default();
    let dd = db::q(
        con,
        &format!(
            "SELECT COUNT(DISTINCT CASE WHEN day >= ? THEN day END) af, COUNT(DISTINCT CASE WHEN day < ? THEN day END) bf FROM msgs WHERE {}",
            all_time
        ),
        &pc,
    )?
    .into_iter()
    .next()
    .unwrap_or_default();
    let n_af = f_of(&dd, "af");
    let rate = |n: f64, d: f64| -> String {
        if d != 0.0 {
            format!("{}{}", ctx.fnum(app, n / d, 1), ctx.tr(app, "/day", "/día"))
        } else {
            "-".to_string()
        }
    };
    // the count and the excess of the period are measured against the fixed reference
    let over_str = fmt_tok(ctx, app, crate::data::CTX_LIMIT as f64);
    let limit11_str = fmt_tok(ctx, app, limit * 1.1);
    let big_sessions = py_str_value(k.get("big_sessions").unwrap_or(&Value::Null));
    let over = f_of(k, "over");
    let pct_over = if cost != 0.0 {
        100.0 * over / cost
    } else {
        0.0
    };
    // only a configured limit explains where sessions stop growing
    let (why_en, why_es) = if py_truthy(&acw) && f_of(&dd, "af") > 0.0 {
        (
            ", because autocompact only steps in there",
            ", porque el autocompact solo actúa ahí",
        )
    } else {
        ("", "")
    };
    let mut ev_ctx = ctx.trf(app,
        format!("{} session(s) grew past {} tokens. Every reply resends the whole conversation, so the excess cost ~{} ({}% of the period). Since {}: {} session(s) still went above {}{}. Compactions (Claude summarising the chat): {} before the cut → {} after; each one costs a summary and a cache rewrite.",
            big_sessions, over_str, ctx.money(app, over, 0), pf(pct_over, 0), cut, after_big, limit11_str, why_en, rate(f_of(&cmp_, "bf"), f_of(&dd, "bf")), rate(f_of(&cmp_, "af"), n_af)),
        format!("{} sesión(es) pasaron de {} tokens. Cada respuesta reenvía toda la conversación, así que el exceso costó ~{} ({}% del periodo). Desde el {}: {} sesión(es) aún pasaron de {}{}. Compactaciones (Claude resume la charla): {} antes del corte → {} después; cada una cuesta un resumen y reescribir la caché.",
            big_sessions, over_str, ctx.money(app, over, 0), pf(pct_over, 0), cut, after_big, limit11_str, why_es, rate(f_of(&cmp_, "bf"), f_of(&dd, "bf")), rate(f_of(&cmp_, "af"), n_af)));
    if !seen.is_empty() {
        let joined = seen.join(", ");
        ev_ctx.push_str(&ctx.trf(
            app,
            format!(" You see the context with {}.", joined),
            format!(" Ves el contexto con {}.", joined),
        ));
    }
    let ctx_action = if applied {
        let acw_s = py_str_value(&acw);
        let mut s = ctx.trf(
            app,
            format!("You already have autoCompactWindow={}", acw_s),
            format!("Ya tienes autoCompactWindow={}", acw_s),
        );
        if !seen.is_empty() {
            let joined = seen.join(", ");
            s.push_str(&ctx.trf(
                app,
                format!(" and {}: when it turns yellow", joined),
                format!(" y {}: cuando se ponga en amarillo", joined),
            ));
        } else {
            s.push_str(ctx.tr(
                app,
                ". Before reaching the limit",
                ". Antes de llegar al límite",
            ));
        }
        s.push_str(ctx.tr(
            app,
            ", save the state to memory and /clear, instead of letting it compact.",
            ", guarda el estado en memoria y /clear, en vez de dejar que compacte.",
        ));
        s
    } else {
        ctx.tr(app,
            "\"autoCompactWindow\": 300000 in ~/.claude/settings.json and /clear when switching tasks.",
            "\"autoCompactWindow\": 300000 en ~/.claude/settings.json y /clear al cambiar de tarea.").to_string()
    };
    let ctx_prompt = if applied {
        ctx.tr(app,
            "Before continuing, save this task's state to Auto Memory (done, decisions, files touched, tests and their result, next step) in the task's file, without duplicating what is already there. Tell me in one line where it was saved so I can /clear and resume from there.",
            "Antes de seguir, guarda en Auto Memory el estado de esta tarea (hecho, decisiones, ficheros tocados, pruebas y su resultado, siguiente paso) en el fichero de la tarea, sin duplicar lo que ya esté. Dime en una línea dónde quedó para hacer /clear y retomarla desde ahí.").to_string()
    } else {
        ctx.tr(app,
            "With the update-config skill, add \"autoCompactWindow\": 300000 to ~/.claude/settings.json without touching any other key. Show me the diff before saving.",
            "Con la skill update-config, añade \"autoCompactWindow\": 300000 a ~/.claude/settings.json sin tocar ninguna otra clave. Enséñame el diff antes de guardar.").to_string()
    };
    // nothing over the limit and nothing applied to follow: there is nothing to say
    if applied || f_of(k, "big_sessions") > 0.0 {
        recs.push(match obj! {
        "id" => val_s("ctx"),
        "title" => val_s(&ctx.trf(app, format!("Long conversations cost extra (context above {})", over_str), format!("Las conversaciones largas cuestan de más (contexto sobre {})", over_str))),
        "status" => val_s(if applied { if after_big != 0 { "warn" } else { "ok" } } else { "todo" }),
        "impact" => k.get("over").cloned().unwrap_or(Value::Null),
        "impact_note" => val_s(ctx.tr(app, "upper bound: cost of the resent excess; compacting costs a summary and rewriting the cache", "techo: coste del exceso reenviado; compactar cuesta un resumen y reescribir la caché")),
        "confidence" => val_s(ctx.tr(app, "medium", "media")),
        "evidence" => val_s(&ev_ctx),
        "action" => val_s(&ctx_action),
        "verify" => val_s(ctx.tr(app, "Fewer sessions go over the limit. A lower autocompact limit means more compactions, not fewer.", "Menos sesiones pasan del límite. Un límite de autocompact más bajo trae más compactaciones, no menos.")),
        "tradeoff" => val_s(ctx.tr(app, "Every compaction loses conversation detail: it may force re-reading files.", "Cada compactación pierde detalle de la conversación: puede obligar a releer ficheros.")),
        "metric" => val_i(if applied { after_big } else { round_int(f_of(k, "big_sessions")) }),
        "metric_label" => val_s(ctx.tr(app, "sessions over the limit", "sesiones por encima del límite")),
        "sample_days" => val_i(n_af as i64),
        "tools" => Value::Array(vec![obj! {
            "n" => val_s("/context"),
            "k" => val_s(ctx.tr(app, "command", "comando")),
            "why" => val_s(ctx.tr(app, "see how much the session takes before continuing", "ver cuánto ocupa la sesión antes de seguir")),
            "cost" => val_s(ctx.tr(app, "free", "gratis")),
        }]),
        "prompt" => val_s(&ctx_prompt),
        "no_apply" => Value::Bool(cfg_truthy("acw_override")),
    } {
        Value::Object(m) => m,
        _ => Obj::new(),
    });
    }

    // 2) Long pauses: the cache expires and is rewritten in full
    let pauses = |where_sql: &str, args: &[SqlArg]| -> Result<(i64, f64), String> {
        // the previous message is looked up before filtering: an overnight pause starts outside the period
        let rows = db::q(
            con,
            &format!(
                "SELECT session, ts, {}, prev_ts FROM (SELECT *, LAG(ts) OVER (PARTITION BY session ORDER BY ts) prev_ts FROM msgs WHERE sidechain=0 AND src='claude') AS msgs WHERE {} ORDER BY session, ts",
                t_str(t, "cw"),
                where_sql
            ),
            args,
        )?;
        let mut n = 0i64;
        let mut cost = 0.0f64;
        for r in &rows {
            let tt = r.get("ts").and_then(local);
            let before = r.get("prev_ts").and_then(local);
            if let (Some(tt), Some(before)) = (tt, before) {
                if total_seconds(tt, before) > 3600.0 {
                    n += 1;
                    cost += r.values().nth(2).and_then(num_f).unwrap_or(0.0);
                }
            }
        }
        Ok((n, cost))
    };
    let (gaps, gcost) = pauses(w, a)?;
    let gap_hook = cfg_truthy("gap_hook");
    let hook_ts = if cfg_truthy("unreadable") {
        None
    } else {
        seen_since(con, "gap_hook", gap_hook)?
    };
    let gaps_status: &str;
    let gaps_metric: Value;
    let gaps_label: String;
    let gaps_impact: f64;
    let gaps_bench: Value;
    let gaps_evidence: String;
    if let Some(hts) = &hook_ts {
        // The hook doesn't stop pauses, it stops paying for them: what counts is the share of the spend that goes to
        // pauses after it compared with the four weeks before.
        let on = local(&Value::String(hts.clone()))
            .ok_or_else(|| "invalid seen timestamp".to_string())?;
        let hook_day = on.format("%Y-%m-%d").to_string();
        let days_on = (Utc::now() - on.with_timezone(&Utc))
            .num_microseconds()
            .unwrap_or(0) as f64
            / 1e6
            / 86400.0;
        let (_, c_after) = pauses("ts >= ? AND prev_ts >= ?", &[s(hts), s(hts)])?;
        let tot_after = db::q(
            con,
            &format!(
                "SELECT COALESCE(SUM({}),0) c FROM msgs WHERE ts >= ? AND src='claude'",
                c_expr
            ),
            &[s(hts)],
        )?
        .first()
        .map(|r| f_of(r, "c"))
        .unwrap_or(0.0);
        let share_after = if tot_after != 0.0 {
            c_after / tot_after
        } else {
            0.0
        };
        let first_row = db::q(
            con,
            "SELECT MIN(ts) FROM msgs WHERE sidechain=0 AND src='claude'",
            &[],
        )?;
        let first_val = first_row
            .first()
            .and_then(|r| r.values().next().cloned())
            .filter(py_truthy)
            .unwrap_or_else(|| val_s(hts));
        let first = local(&first_val).unwrap_or(on);
        let span = 28.0f64.min((on - first).num_microseconds().unwrap_or(0) as f64 / 1e6 / 86400.0);
        let frm = (on - chrono::Duration::microseconds((span * 86400.0 * 1e6).round() as i64))
            .with_timezone(&Utc)
            .format("%Y-%m-%dT%H:%M:%S.000Z")
            .to_string();
        let (_, c_before) = if span >= 1.0 {
            pauses(
                "ts >= ? AND ts < ? AND prev_ts >= ?",
                &[s(&frm), s(hts), s(&frm)],
            )?
        } else {
            (0, 0.0)
        };
        let tot_before = if span >= 1.0 {
            db::q(
                con,
                &format!(
                    "SELECT COALESCE(SUM({}),0) c FROM msgs WHERE ts >= ? AND ts < ? AND src='claude'",
                    c_expr
                ),
                &[s(&frm), s(hts)],
            )?
            .first()
            .map(|r| f_of(r, "c"))
            .unwrap_or(0.0)
        } else {
            0.0
        };
        let share_before = if tot_before != 0.0 {
            c_before / tot_before
        } else {
            0.0
        };
        let pct = |share: f64| -> String {
            format!(
                "{}%",
                ctx.fnum(app, 100.0 * share, if share < 0.1 { 1 } else { 0 })
            )
        };
        let good = share_after <= (share_before * 0.5).max(0.01);
        // the verdict looks at all your use; the figures on the card obey period and client
        let mut shown_args = a.to_vec();
        shown_args.extend([s(hts), s(hts)]);
        let (n_shown, c_shown) = pauses(&format!("{w} AND ts >= ? AND prev_ts >= ?"), &shown_args)?;
        // passed only by being negligible: it cannot also read as "not improving"
        let negligible = good && share_after > share_before * 0.5;
        let ready = (on + chrono::Duration::days(7))
            .format("%Y-%m-%d")
            .to_string();
        let status = if days_on >= 7.0 && good { "ok" } else { "warn" };
        let verdict = if days_on < 7.0 {
            ctx.trf(app,
                format!("It will count as working on {} if pauses weigh less than half of what they weighed in your spend before (or under 1 %).", ready),
                format!("Se dará por funcionando el {} si las pausas pesan menos de la mitad que antes en tu gasto (o por debajo del 1 %).", ready))
        } else if negligible {
            ctx.tr(
                app,
                "Working: pauses weigh under 1 % of your spend.",
                "Funciona: las pausas pesan menos del 1 % de tu gasto.",
            )
            .to_string()
        } else if good {
            ctx.tr(
                app,
                "Working: pauses are now less than half of what they weighed in your spend before.",
                "Funciona: las pausas pesan ahora menos de la mitad en tu gasto que antes.",
            )
            .to_string()
        } else {
            ctx.tr(app, "Still high: when the warning shows, save the state and /clear instead of resending.", "Sigue alto: cuando salte el aviso, guarda el estado y haz /clear en vez de reenviar.").to_string()
        };
        gaps_evidence = ctx.trf(app,
            format!("Hook on since {}. In this view, {} pause(s) over 1 h since then cost {}. Over all your use they are {} of the spend; before the hook they were {}. {}", hook_day, n_shown, ctx.money(app, c_shown, 1), pct(share_after), pct(share_before), verdict),
            format!("Hook puesto desde el {}. En esta vista, {} pausa(s) de más de 1 h desde entonces costaron {}. En todo tu uso son el {} del gasto; antes del hook eran el {}. {}", hook_day, n_shown, ctx.money(app, c_shown, 1), pct(share_after), pct(share_before), verdict));
        gaps_status = status;
        gaps_metric = val_i(n_shown);
        gaps_label = ctx
            .tr(app, "pauses since the hook", "pausas desde el hook")
            .to_string();
        gaps_impact = c_shown;
        let bench_before = if tot_before != 0.0 && span >= 1.0 && !negligible {
            Some(100.0 * share_before)
        } else {
            None
        };
        gaps_bench = Value::Object(_benchmark(
            bench_before,
            Some(100.0 * share_after),
            days_on as i64,
            Some(&hook_day),
            "percent",
        ));
    } else {
        gaps_status = "todo";
        gaps_metric = val_i(gaps);
        gaps_label = ctx
            .tr(app, "pauses over 1 h", "pausas de más de 1 h")
            .to_string();
        gaps_impact = gcost;
        gaps_bench = Value::Null;
        gaps_evidence = ctx.trf(app,
            format!("{} time(s) you resumed a session after more than 1 h idle. The cache had expired, so the first reply had to save the whole conversation again: {}.", gaps, ctx.money(app, gcost, 1)),
            format!("{} vez(es) retomaste una sesión tras más de 1 h parada. La caché había caducado, así que la primera respuesta tuvo que guardar otra vez toda la conversación: {}.", gaps, ctx.money(app, gcost, 1)));
    }
    if gaps != 0 || hook_ts.is_some() {
        let tools = if hook_ts.is_some() {
            Vec::new()
        } else {
            vec![obj! {
                "n" => val_s("Hook UserPromptSubmit"),
                "k" => val_s("hook"),
                "why" => val_s(ctx.tr(app, "warns you when you return from a long pause, before you pay for the cache rewrite", "te avisa al volver de una pausa larga, antes de pagar la reescritura de la caché")),
                "cost" => val_s(ctx.tr(app, "0 tokens: runs locally", "0 tokens: corre en local")),
            }]
        };
        let prompt = if hook_ts.is_some() {
            String::new()
        } else {
            ctx.tr(app,
                "With the update-config skill, create a UserPromptSubmit hook in ~/.claude/settings.json (script ~/.claude/hooks/tokenometro-cache-gap.py, keep that name; only bash or standard-library python3). It must read transcript_path from the input JSON, check the timestamp of the last assistant reply (the current prompt may already be written) and, if more than 60 minutes have passed and the transcript is over 1 MB, block the message ONCE per session (exit 2, marker in a temp file) with: \"The cache has expired. Save the state and /clear, or resend the message to continue\". On any error, exit 0 with no output. Test it with a sample JSON before enabling it and show me the diff.",
                "Con la skill update-config, crea un hook UserPromptSubmit en ~/.claude/settings.json (script ~/.claude/hooks/tokenometro-cache-gap.py, respeta ese nombre; solo bash o python3 de la biblioteca estándar). Debe leer transcript_path del JSON de entrada, mirar la marca de tiempo de la última respuesta del asistente (el prompt actual puede estar ya escrito) y, si han pasado más de 60 minutos y el transcript pesa más de 1 MB, bloquear el mensaje UNA sola vez por sesión (exit 2, marca en un fichero temporal) con: «La caché ha caducado. Guarda el estado y haz /clear, o reenvía el mensaje para seguir». En cualquier error, exit 0 sin salida. Pruébalo con un JSON de ejemplo antes de activarlo y enséñame el diff.").to_string()
        };
        recs.push(match obj! {
            "id" => val_s("gaps"),
            "title" => val_s(ctx.tr(app, "Pauses over 1 h make the cache expire", "Las pausas de más de 1 h hacen caducar la caché")),
            "status" => val_s(gaps_status),
            "impact" => val_f(gaps_impact),
            "benchmark" => gaps_bench,
            "impact_note" => val_s(ctx.tr(app, "measured: cache write of the first turn after each pause", "medido: escritura de caché del primer turno tras cada pausa")),
            "confidence" => val_s(ctx.tr(app, "high", "alta")),
            "evidence" => val_s(&gaps_evidence),
            "action" => val_s(ctx.tr(app, "Before leaving (lunch, meeting, end of day): /compact, or save the state to memory and /clear when you come back. Resuming a huge session the next day is the most expensive case.", "Antes de irte (comida, reunión, fin del día): /compact, o guarda el estado en memoria y al volver /clear. Retomar una sesión enorme al día siguiente es lo más caro.")),
            "verify" => val_s(ctx.tr(app, "A week after adding the hook, pauses weigh under half in your weekly spend compared with the four weeks before.", "Una semana después de poner el hook, las pausas pesan en el gasto semanal menos de la mitad que en las cuatro semanas anteriores.")),
            "tradeoff" => val_s(ctx.tr(app, "None to speak of; /clear requires leaving the state written down.", "Ninguna relevante; /clear exige dejar el estado apuntado.")),
            "metric" => gaps_metric,
            "metric_label" => val_s(&gaps_label),
            "tools" => Value::Array(tools),
            "prompt" => val_s(&prompt),
        } {
            Value::Object(m) => m,
            _ => Obj::new(),
        });
    }

    // 3) Subagents on Opus despite CLAUDE_CODE_SUBAGENT_MODEL
    // "dear" is whatever costs more than Sonnet today, not one model name
    let prices = crate::prices::load_prices(&app.paths);
    let lookup = crate::prices::price_of(&prices);
    let sonnet = lookup.get("claude-sonnet-5-6").clone();
    // the share of a row's cost that the same tokens at Sonnet's price would not have cost
    let cheaper = |x: &Obj| {
        let at_sonnet: f64 = [
            ("inp", "input"),
            ("out", "output"),
            ("cr", "cache_read"),
            ("cw5", "cache_write_5m"),
            ("cw1h", "cache_write_1h"),
        ]
        .iter()
        .map(|(tokens, price)| f_of(x, tokens) * price_f(&sonnet, price) / 1e6)
        .sum();
        1.0 - at_sonnet / f_of(x, "cost").max(1e-9)
    };
    const TOKENS: &str = "SUM(inp) inp, SUM(out) out, SUM(cr) cr, SUM(cw5) cw5, SUM(cw1h) cw1h";
    // since the cut, whatever period is on screen
    let scope = w.replacen("day >= ?", "1=1", 1);
    let mut p_opus: Vec<SqlArg> = vec![s(cut)];
    p_opus.extend(a[1..].iter().cloned());
    let opus = db::q(
        con,
        &format!(
            "SELECT agent, session, model, {TOKENS}, SUM({}) cost FROM msgs WHERE sidechain=1 AND day >= ? AND {} GROUP BY agent, model",
            c_expr, scope
        ),
        &p_opus,
    )?;
    let mut by_type: Vec<(String, f64)> = Vec::new();
    let mut saved: HashMap<String, f64> = HashMap::new();
    let mut dear: Vec<String> = Vec::new();
    let mut extra_cheap: Vec<(String, f64)> = Vec::new();
    for x in &opus {
        let model = str_of(x, "model");
        let ratio = cheaper(x);
        let meta = known_agent_meta(con, &app.paths, x.get("session"), x.get("agent"));
        let t = meta
            .get("agentType")
            .filter(|v| py_truthy(v))
            .map(py_str_value)
            .unwrap_or_else(|| "?".to_string());
        let c = f_of(x, "cost");
        if ratio <= 0.01 {
            if ratio < -0.01 {
                // moving these to Sonnet would cost more
                extra_cheap.push((t, c * (1.0 / (1.0 - ratio) - 1.0)));
            }
            continue;
        }
        *saved.entry(t.clone()).or_default() += c * ratio;
        if !dear.contains(&model) {
            dear.push(model);
        }
        if let Some(e) = by_type.iter_mut().find(|(name, _)| *name == t) {
            e.1 += c;
        } else {
            by_type.push((t, c));
        }
    }
    let subagent_model_val = cfg.get("subagent_model").cloned().unwrap_or(Value::Null);
    let subagent_model_truthy = py_truthy(&subagent_model_val);
    let plugin_agents: Vec<String> = match cfg.get("opus_plugin_agents") {
        Some(Value::Array(arr)) => arr.iter().map(py_str_value).collect(),
        _ => Vec::new(),
    };
    let listed = |key: &str| -> HashSet<String> {
        match cfg.get(key) {
            Some(Value::Array(arr)) => arr.iter().map(py_str_value).collect(),
            _ => HashSet::new(),
        }
    };
    let own_model = listed("own_model_agents");
    // the variable does not reach these: an agent's own model, and the built-in Explore and Plan
    let follows = |t: &str| !own_model.contains(t) && t != "Explore" && t != "Plan";
    let declared_opus: Vec<(String, f64)> = by_type
        .iter()
        .filter(|(t, _)| listed("own_opus_agents").contains(t))
        .cloned()
        .collect();
    dear.sort();
    let dear = dear.join(", ");
    // a variable that itself names a dear model is the cause, and a forced one beats definitions
    let variable = subagent_model_truthy.then(|| py_str_value(&subagent_model_val));
    let variable_is_dear = variable
        .as_deref()
        .is_some_and(|m| ["opus", "fable", "mythos"].iter().any(|x| m.contains(x)));
    let forced = cfg_truthy("subagent_force") && subagent_model_truthy;
    let plugin_agents = if variable_is_dear || forced {
        Vec::new()
    } else {
        plugin_agents
    };
    let opus_types = if subagent_model_truthy {
        by_type.clone()
    } else {
        declared_opus
    };
    if !opus_types.is_empty() || (subagent_model_truthy && !plugin_agents.is_empty()) {
        let by_type = opus_types;
        let tot: f64 = by_type.iter().map(|(_, c)| *c).sum();
        let pending: Vec<String> = plugin_agents.iter().take(6).cloned().collect();
        let listing = pending.join(", ");
        let mut sorted_types = by_type.clone();
        sorted_types.sort_by(|x, y| y.1.partial_cmp(&x.1).unwrap_or(std::cmp::Ordering::Equal));
        let cost_line = if !by_type.is_empty() {
            let mut s = ctx.trf(
                app,
                format!("Since {}: ", cut),
                format!("Desde el {}: ", cut),
            );
            s.push_str(
                &sorted_types
                    .iter()
                    .map(|(t, c)| format!("{} {}", t, ctx.money(app, *c, 1)))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            s.push_str(". ");
            s
        } else {
            String::new()
        };
        let sm_s = if subagent_model_truthy {
            py_str_value(&subagent_model_val)
        } else {
            "…".to_string()
        };
        let mut ev = cost_line;
        if variable_is_dear {
            ev.push_str(&ctx.trf(app,
                format!("CLAUDE_CODE_SUBAGENT_MODEL={sm_s} is what sends them to that model: set it to sonnet. "),
                format!("Lo que los manda a ese modelo es CLAUDE_CODE_SUBAGENT_MODEL={sm_s}: ponla en sonnet. ")));
        }
        if !pending.is_empty() {
            ev.push_str(&ctx.trf(app,
                format!("These agents set model: opus in their own definition, which overrides CLAUDE_CODE_SUBAGENT_MODEL={}: ", sm_s),
                format!("Estos agentes fijan model: opus en su definición, lo que anula CLAUDE_CODE_SUBAGENT_MODEL={}: ", sm_s)));
            ev.push_str(&listing);
            ev.push('.');
        }
        let prompt = if !pending.is_empty() {
            ctx.trf(app,
                format!("Copy these agents to ~/.claude/agents/ from the latest version of the plugin cache: {}. In each copy change model: opus to model: sonnet in the frontmatter and add the suffix -sonnet to the name. Do not touch the plugin cache. Then add a line to ~/.claude/CLAUDE.md so the -sonnet copies are used unless I ask for Opus, and tell me how to invoke them.", listing),
                format!("Copia a ~/.claude/agents/ estos agentes desde la última versión de la caché de plugins: {}. En cada copia cambia en el frontmatter model: opus por model: sonnet y añade el sufijo -sonnet al name. No toques la caché del plugin. Después añade una línea a ~/.claude/CLAUDE.md para que se usen las copias -sonnet salvo que pida Opus, y dime cómo invocarlas.", listing))
        } else {
            let mut names: Vec<String> = by_type.iter().map(|(t, _)| t.clone()).collect();
            names.sort();
            let names_joined = names.join(", ");
            ctx.trf(app,
                format!("These subagents spent Opus since {}: {}. Find each one's definition (plugin cache or ~/.claude/agents/). Without editing the plugin cache, copy the ones that set model: opus to ~/.claude/agents/ with model: sonnet and a -sonnet suffix in the name (skip those that already have a -sonnet copy), then add a line to ~/.claude/CLAUDE.md so the -sonnet copies are used unless I ask for Opus, and tell me how to invoke them.", cut, names_joined),
                format!("Estos subagentes gastaron Opus desde el {}: {}. Busca la definición de cada uno (caché de plugins o ~/.claude/agents/). Sin tocar la caché del plugin, copia a ~/.claude/agents/ los que fijan model: opus con model: sonnet y el sufijo -sonnet en el name (salta los que ya tengan copia -sonnet) y después añade una línea a ~/.claude/CLAUDE.md para que se usen las copias -sonnet salvo que pida Opus, y dime cómo invocarlas.", cut, names_joined))
        };
        let sym = ctx.sym(app);
        let title = if by_type.is_empty() {
            ctx.tr(
                app,
                "Some agents set a model dearer than Sonnet in their definition",
                "Hay agentes con un modelo más caro que Sonnet en su definición",
            )
        } else {
            ctx.tr(
                app,
                "Helper agents still run on models dearer than Sonnet",
                "Hay subagentes que siguen usando modelos más caros que Sonnet",
            )
        };
        let reviews = by_type
            .iter()
            .map(|(t, _)| t)
            .chain(&pending)
            .any(|t| t.contains("review"));
        let tradeoff = if reviews {
            ctx.tr(app, "Some are code reviews: Sonnet may find fewer issues. Keep Opus only on the final reviewer if you value it more.", "Algunos son revisiones de código: Sonnet puede encontrar menos. Dejar Opus solo en el revisor final si se valora más.")
        } else {
            ctx.tr(
                app,
                "Sonnet may do these tasks worse. Keep Opus on the ones where you value it more.",
                "Sonnet puede hacer peor estas tareas. Dejar Opus en las que se valore más.",
            )
        };
        recs.push(match obj! {
            "id" => val_s("opus-agents"),
            "title" => val_s(title),
            "impact_since" => val_s(cut),
            "status" => val_s(if !by_type.is_empty() { "todo" } else { "info" }),
            "impact" => val_f(by_type.iter().filter_map(|(t, _)| saved.get(t)).sum()),
            "impact_note" => val_s(ctx.tr(app, "the same tokens at Sonnet's price", "los mismos tokens a precio de Sonnet")),
            "confidence" => val_s(ctx.tr(app, "medium", "media")),
            "evidence" => val_s(&if dear.is_empty() { ev.clone() } else { format!("{ev} ({dear})") }),
            "action" => val_s(ctx.tr(app, "Do not edit the plugin cache (it is overwritten on update). Either ask in the global CLAUDE.md to pass model: sonnet when launching those agents, or copy the agent to ~/.claude/agents/ with model: sonnet and use the copy.", "No editar la caché del plugin (se pisa al actualizar). O bien pedir en el CLAUDE.md global que al lanzar esos agentes se pase model: sonnet, o copiar el agente a ~/.claude/agents/ con model: sonnet y usar la copia.")),
            "verify" => val_s(ctx.tr(app, "This card's amount drops to 0 and «Costliest subagents» shows them on Sonnet.", "El importe de esta tarjeta baja a 0 y «Subagentes más caros» los muestra con Sonnet.")),
            "tradeoff" => val_s(tradeoff),
            "metric" => val_f(round_n(tot, 2)),
            "metric_label" => val_s(&ctx.trf(app, format!("{} of subagents on Opus since the cut", sym), format!("{} de subagentes con Opus desde el corte", sym))),
            "metric_money" => Value::Bool(true),
            "tools" => Value::Array(vec![obj! {
                "n" => val_s("~/.claude/agents/"),
                "k" => val_s(ctx.tr(app, "own agent", "agente propio")),
                "why" => val_s(ctx.tr(app, "a copy with model: sonnet is not overwritten when the plugin updates", "una copia con model: sonnet no se pisa al actualizar el plugin")),
                "cost" => val_s(ctx.tr(app, "cheaper per call", "más barato por llamada")),
            }]),
            "prompt" => val_s(&prompt),
        } {
            Value::Object(m) => m,
            _ => Obj::new(),
        });
    }

    // 3b) No default model for subagents: they inherit the main one, often Opus
    let mine_rows = db::q(
        con,
        "SELECT day FROM applied WHERE id='subagent-model'",
        &[],
    )?;
    let mine = mine_rows.first().and_then(|r| opt_str(r, "day"));
    let net: f64 = by_type
        .iter()
        .filter(|(t, _)| follows(t))
        .filter_map(|(t, _)| saved.get(t))
        .sum::<f64>()
        - extra_cheap
            .iter()
            .filter(|(t, _)| follows(t))
            .map(|(_, c)| *c)
            .sum::<f64>();
    if (!subagent_model_truthy && net > 0.0) || mine.is_some() {
        let since = mine.clone().unwrap_or_else(|| cut.to_string());
        // what they cost, and how much of it Sonnet would have saved
        let (after, avoidable): (f64, f64) = if mine.is_some() {
            let mut pa: Vec<SqlArg> = vec![s(&since)];
            pa.extend(a[1..].iter().cloned());
            let rows = db::q(
                con,
                &format!(
                    "SELECT agent, session, {TOKENS}, SUM({}) cost FROM msgs WHERE sidechain=1 AND (model LIKE '%opus%' OR model LIKE '%fable%' OR model LIKE '%mythos%') AND day >= ? AND {} GROUP BY agent, model",
                    c_expr, scope
                ),
                &pa,
            )?;
            rows.iter()
                .filter(|x| {
                    let meta = known_agent_meta(con, &app.paths, x.get("session"), x.get("agent"));
                    let t = meta.get("agentType").map(py_str_value).unwrap_or_default();
                    follows(&t)
                })
                .fold((0.0, 0.0), |(cost, save), r| {
                    let c = f_of(r, "cost");
                    (cost + c, save + c * cheaper(r).max(0.0))
                })
        } else {
            let cost = by_type
                .iter()
                .filter(|(t, _)| follows(t))
                .map(|(_, c)| *c)
                .sum();
            (cost, net)
        };
        let status = if mine.is_some() {
            if after < 0.5 {
                "ok"
            } else {
                "warn"
            }
        } else {
            "todo"
        };
        let sym = ctx.sym(app);
        recs.push(match obj! {
            "id" => val_s("subagent-model"),
            "impact_since" => val_s(&since),
            "title" => val_s(ctx.tr(app, "Subagents run on the main model (Opus) by default", "Los subagentes usan por defecto el modelo principal (Opus)")),
            "status" => val_s(status),
            "impact" => val_f(avoidable),
            "impact_note" => val_s(ctx.tr(app, "the same tokens at Sonnet's price", "los mismos tokens a precio de Sonnet")),
            "confidence" => val_s(ctx.tr(app, "medium", "media")),
            "evidence" => val_s(&ctx.trf(app,
                format!("Since {}, subagents on Opus cost {}. Without CLAUDE_CODE_SUBAGENT_MODEL each subagent uses the model of the session that launched it, even for searching or reading files.", since, ctx.money(app, after, 2)),
                format!("Desde el {}, los subagentes con Opus costaron {}. Sin CLAUDE_CODE_SUBAGENT_MODEL cada subagente usa el modelo de la sesión que lo lanza, aunque solo sea para buscar o leer ficheros.", since, ctx.money(app, after, 2)))),
            "action" => val_s(ctx.tr(app, "Set \"env\": {\"CLAUDE_CODE_SUBAGENT_MODEL\": \"sonnet\"} in ~/.claude/settings.json; an agent that needs Opus can still ask for it.", "Pon \"env\": {\"CLAUDE_CODE_SUBAGENT_MODEL\": \"sonnet\"} en ~/.claude/settings.json; un agente que necesite Opus puede seguir pidiéndolo.")),
            "verify" => val_s(ctx.tr(app, "«Costliest subagents» shows Sonnet and this card's amount drops.", "«Subagentes más caros» muestra Sonnet y el importe de esta tarjeta baja.")),
            "tradeoff" => val_s(ctx.tr(app, "Subagents doing reviews or hard research may do a bit worse, and those of Haiku sessions would cost more.", "Los subagentes que revisan código o investigan algo difícil pueden hacerlo algo peor, y los de sesiones en Haiku costarían más.")),
            "metric" => val_f(round_n(after, 2)),
            "metric_money" => Value::Bool(true),
            "metric_label" => val_s(&ctx.trf(app, format!("{} of subagents on Opus", sym), format!("{} de subagentes con Opus", sym))),
            "tools" => Value::Array(Vec::new()),
            "prompt" => val_s(ctx.tr(app, "With the update-config skill, add \"env\": {\"CLAUDE_CODE_SUBAGENT_MODEL\": \"sonnet\"} to ~/.claude/settings.json without touching any other key. Show me the diff before saving.", "Con la skill update-config, añade \"env\": {\"CLAUDE_CODE_SUBAGENT_MODEL\": \"sonnet\"} a ~/.claude/settings.json sin tocar ninguna otra clave. Enséñame el diff antes de guardar.")),
        } {
            Value::Object(m) => m,
            _ => Obj::new(),
        });
    }

    // 4) Large and repeated reads of the same file
    let rr = db::q(
        con,
        &format!(
            "SELECT session, COALESCE(file, input_head) f, COUNT(*) n, SUM(result_chars) ch FROM tools WHERE sidechain=0 AND name='Read' AND result_chars > 20000 AND input_head IS NOT NULL AND {} GROUP BY session, f HAVING n > 1 ORDER BY ch DESC",
            w
        ),
        a,
    )?;
    let big = db::q(
        con,
        &format!(
            "SELECT COUNT(*) n, COALESCE(SUM(result_chars),0) ch FROM tools WHERE sidechain=0 AND name='Read' AND result_chars > 40000 AND {}",
            w
        ),
        a,
    )?
    .into_iter()
    .next()
    .unwrap_or_default();
    let big_n = i_of(&big, "n");
    let big_ch = f_of(&big, "ch");
    // With the hook on, what counts is whether big reads still get through after it, not the ones before.
    let guard_ts = if cfg_truthy("unreadable") {
        None
    } else {
        seen_since(con, "read_guard", cfg_truthy("read_guard"))?
    };
    // before and after the hook have their own dates: only the client and agent filters apply
    let scope = w.replacen("day >= ?", "1=1", 1);
    let big_after: i64 = if let Some(g) = &guard_ts {
        let mut args: Vec<SqlArg> = a[1..].to_vec();
        args.push(s(g));
        db::q(
            con,
            &format!(
                "SELECT COUNT(*) n FROM tools WHERE sidechain=0 AND name='Read' AND result_chars > 40000 AND {} AND msg_id IN (SELECT id FROM msgs WHERE ts >= ?)",
                scope
            ),
            &args,
        )?
        .first()
        .map(|r| i_of(r, "n"))
        .unwrap_or(0)
    } else {
        0
    };
    let cpt = db::chars_per_token(con)?;
    if !rr.is_empty() || big_n != 0 || guard_ts.is_some() {
        let rep_tok: f64 = rr.iter().map(|x| f_of(x, "ch")).sum::<f64>() / cpt;
        let ex = rr.first();
        let guard_day: Option<String> = guard_ts
            .as_ref()
            .and_then(|g| local(&val_s(g)))
            .map(|d| d.format("%Y-%m-%d").to_string());
        let status = if guard_ts.is_some() {
            if big_after != 0 {
                "warn"
            } else {
                "ok"
            }
        } else if cfg_truthy("read_rule") {
            "warn"
        } else {
            "todo"
        };
        let action = if guard_ts.is_none() {
            ctx.tr(app,
                "The written rule is not enough: a PreToolUse hook on Read that rejects (exit 2) reading files over ~400 lines without a limit, with the message «use Grep, then offset/limit».",
                "La regla escrita no basta: un hook PreToolUse sobre Read que rechace (exit 2) leer sin limit ficheros de más de ~400 líneas, con el mensaje «usa Grep y luego offset/limit».").to_string()
        } else if big_after != 0 {
            ctx.tr(app,
                "The hook lets through reads with a large limit and files with few but very long lines: ask for shorter ranges, or lower the hook's threshold.",
                "El hook deja pasar lecturas con un limit grande y ficheros de pocas líneas muy largas: pide rangos más cortos o baja el umbral del hook.").to_string()
        } else {
            ctx.tr(app, "Nothing to do: your hook already stops whole-file reads. Keep using Grep and offset/limit.", "Nada que hacer: tu hook ya corta las lecturas enteras. Sigue con Grep y offset/limit.").to_string()
        };
        let gd = guard_day.clone().unwrap_or_default();
        let evidence = if guard_ts.is_some() && big_n == 0 && rr.is_empty() {
            ctx.trf(app,
                format!("Read hook on since {}: no read of over ~10K tokens since then, so it works.", gd),
                format!("Hook sobre Read puesto desde el {}: ninguna lectura de más de ~10K tokens desde entonces, así que funciona.", gd))
        } else {
            let ex_part_en = match ex {
                Some(e) => {
                    let n = py_str_value(e.get("n").unwrap_or(&Value::Null));
                    format!(", e.g. {} ×{}", crate::paths::basename(&str_of(e, "f")), n)
                }
                None => String::new(),
            };
            let ex_part_es = match ex {
                Some(e) => {
                    let n = py_str_value(e.get("n").unwrap_or(&Value::Null));
                    format!(
                        ", p. ej. {} ×{}",
                        crate::paths::basename(&str_of(e, "f")),
                        n
                    )
                }
                None => String::new(),
            };
            let rule_suffix = cfg_truthy("read_rule") && guard_ts.is_none();
            ctx.trf(app,
                format!("{}{} read(s) of over ~10K tokens (~{} in total); each one stays in the conversation and is resent on every reply. {} large file(s) were read several times in the same session (~{}){}.{}",
                    if guard_ts.is_some() { format!("Read hook on since {}: {} read(s) of over ~10K tokens since then. ", gd, big_after) } else { String::new() },
                    big_n, fmt_tok(ctx, app, big_ch / cpt), rr.len(), fmt_tok(ctx, app, rep_tok), ex_part_en,
                    if rule_suffix { " The read-by-range rule is already in your global CLAUDE.md and it still happens." } else { "" }),
                format!("{}{} lectura(s) de más de ~10K tokens (~{} en total); cada una se queda en la conversación y se reenvía en cada respuesta. {} fichero(s) grandes se leyeron varias veces en la misma sesión (~{}){}.{}",
                    if guard_ts.is_some() { format!("Hook sobre Read puesto desde el {}: desde entonces, {} lectura(s) de más de ~10K tokens. ", gd, big_after) } else { String::new() },
                    big_n, fmt_tok(ctx, app, big_ch / cpt), rr.len(), fmt_tok(ctx, app, rep_tok), ex_part_es,
                    if rule_suffix { " La regla de leer por rangos ya está en tu CLAUDE.md global y aun así pasa." } else { "" }))
        };
        let bench = if let Some(g) = &guard_ts {
            let gdt = local(&val_s(g));
            let days_on = match gdt {
                Some(d) => {
                    (Utc::now() - d.with_timezone(&Utc))
                        .num_microseconds()
                        .unwrap_or(0) as f64
                        / 1e6
                        / 86400.0
                }
                None => 0.0,
            };
            let lo = parse_date(&gd)
                .map(|d| {
                    (d - chrono::Duration::days(7))
                        .format("%Y-%m-%d")
                        .to_string()
                })
                .unwrap_or_default();
            let mut args: Vec<SqlArg> = a[1..].to_vec();
            args.push(s(&lo));
            args.push(s(&gd));
            let n_before = db::q(
                con,
                &format!(
                    "SELECT COUNT(*) n FROM tools WHERE sidechain=0 AND name='Read' AND result_chars > 40000 AND {} AND day >= ? AND day < ?",
                    scope
                ),
                &args,
            )?
            .first()
            .map(|r| f_of(r, "n"))
            .unwrap_or(0.0);
            Value::Object(_benchmark(
                Some(n_before / 7.0),
                Some(big_after as f64 / days_on.max(1.0)),
                days_on as i64,
                Some(&gd),
                "rate",
            ))
        } else {
            Value::Null
        };
        let mut tools: Vec<Value> = Vec::new();
        if !cfg_truthy("read_guard") {
            tools.push(obj! {
                "n" => val_s(ctx.tr(app, "PreToolUse hook on Read", "Hook PreToolUse sobre Read")),
                "k" => val_s("hook"),
                "why" => val_s(ctx.tr(app, "stops the whole-file read before it enters the context", "corta la lectura entera antes de que entre en el contexto")),
                "cost" => val_s(ctx.tr(app, "0 tokens: runs locally", "0 tokens: corre en local")),
            });
        }
        if cfg_truthy("cbm") {
            tools.push(obj! {
                "n" => val_s("codebase-memory-mcp"),
                "k" => val_s(ctx.tr(app, "MCP (already installed)", "MCP (ya instalado)")),
                "why" => val_s(ctx.tr(app, "get_code_snippet returns only the function you want, not the file", "get_code_snippet devuelve solo la función que buscas, no el fichero")),
                "cost" => val_s(ctx.tr(app, "fewer tokens per query", "menos tokens por consulta")),
            });
        }
        // the variable only reaches Explore when it is forced: otherwise it uses the conversation's model
        let forced_model = cfg
            .get("subagent_model")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty() && cfg.get("subagent_force").is_some_and(py_truthy));
        let runs_on = match forced_model {
            Some(m) => ctx.trf(app, format!("runs on {m}"), format!("va con {m}")),
            None => ctx
                .tr(
                    app,
                    "uses the conversation's model",
                    "usa el modelo de la conversación",
                )
                .to_string(),
        };
        tools.push(obj! {
            "n" => val_s("Explore"),
            "k" => val_s(ctx.tr(app, "subagent", "subagente")),
            "why" => val_s(ctx.tr(app, "«where is X used» sweeps stay in its context and only the conclusion reaches you", "los barridos «dónde se usa X» se quedan en su contexto y a ti solo llega la conclusión")),
            "cost" => val_s(&runs_on),
        });
        let prompt = if cfg_truthy("read_guard") {
            String::new()
        } else {
            ctx.tr(app,
                "With the update-config skill, create a PreToolUse hook with matcher Read in ~/.claude/settings.json (script ~/.claude/hooks/tokenometro-read-guard.py, keep that name; only standard bash or python3). If the call has no limit and the file has more than 400 lines, exit with code 2 and the message \"File of N lines: locate with Grep and read with offset/limit\". It must not affect images, PDFs or files under 400 lines, and on any error it must exit 0. Test it with two sample JSONs (short and long file) and show me the diff before enabling it.",
                "Con la skill update-config, crea un hook PreToolUse con matcher Read en ~/.claude/settings.json (script ~/.claude/hooks/tokenometro-read-guard.py, respeta ese nombre; solo bash o python3 estándar). Si la llamada no trae limit y el fichero tiene más de 400 líneas, que salga con exit 2 y el mensaje «Fichero de N líneas: localiza con Grep y lee con offset/limit». Que no afecte a imágenes, PDF ni ficheros de menos de 400 líneas, y que ante cualquier error salga con exit 0. Pruébalo con dos JSON de ejemplo (fichero corto y largo) y enséñame el diff antes de activarlo.").to_string()
        };
        let metric = if guard_ts.is_some() {
            val_i(big_after)
        } else {
            val_i(big_n)
        };
        let metric_label = if guard_ts.is_some() {
            ctx.tr(
                app,
                "reads of over ~10K tokens since the hook",
                "lecturas de más de ~10K tokens desde el hook",
            )
        } else {
            ctx.tr(
                app,
                "reads of over ~10K tokens",
                "lecturas de más de ~10K tokens",
            )
        };
        recs.push(match obj! {
            "id" => val_s("reads"),
            "title" => val_s(ctx.tr(app, "Reading whole files fills the context", "Leer ficheros enteros llena el contexto")),
            "status" => val_s(status),
            "impact" => Value::Null,
            "benchmark" => bench,
            "impact_note" => val_s(ctx.tr(app, "cannot be converted to money exactly: it fills the context and brings compaction forward", "no se puede pasar a dinero con exactitud: llena el contexto y adelanta la compactación")),
            "confidence" => val_s(ctx.tr(app, "high", "alta")),
            "evidence" => val_s(&evidence),
            "action" => val_s(&action),
            "verify" => val_s(ctx.tr(app, "Open a session in «Costliest sessions»: «Biggest calls» no longer has Reads of over 10K tokens.", "Abre una sesión en «Sesiones más caras»: «Llamadas más gordas» deja de tener Read de más de 10K tokens.")),
            "tradeoff" => val_s(ctx.tr(app, "The occasional legitimate whole-file read will have to be done in chunks.", "Algún caso legítimo de leer el fichero entero tendrá que hacerse por tramos.")),
            "metric" => metric,
            "metric_label" => val_s(metric_label),
            "tools" => Value::Array(tools),
            "prompt" => val_s(&prompt),
        } {
            Value::Object(m) => m,
            _ => Obj::new(),
        });
    }

    // 5) See the context while working
    let big_sessions_k = f_of(k, "big_sessions");
    let over_k = f_of(k, "over");
    if seen.is_empty() && (big_sessions_k != 0.0 || over_k != 0.0) {
        recs.push(match obj! {
            "id" => val_s("statusline"),
            "title" => val_s(ctx.tr(app, "You cannot see how full the context is while you work", "No ves cuánto contexto llevas mientras trabajas")),
            "status" => val_s("todo"),
            "impact" => Value::Null,
            "impact_note" => val_s(ctx.tr(app, "does not save by itself: it makes it visible when to /clear", "no ahorra por sí sola: hace visible cuándo hacer /clear")),
            "confidence" => val_s(ctx.tr(app, "medium", "media")),
            "evidence" => val_s(&ctx.trf(app,
                format!("You have no statusLine (the bar at the bottom of Claude Code) and {} session(s) went over {} tokens in the period. Today you only find out with /context or on this dashboard, after the cost is paid.", py_str_value(k.get("big_sessions").unwrap_or(&Value::Null)), over_str),
                format!("No tienes statusLine (la barra inferior de Claude Code) y {} sesión(es) pasaron de {} tokens en el periodo. Hoy solo lo notas con /context o en este panel, cuando el coste ya está pagado.", py_str_value(k.get("big_sessions").unwrap_or(&Value::Null)), over_str))),
            "action" => val_s(ctx.tr(app, "A statusLine with the context % of the limit and the session cost.", "Una statusLine con el % de contexto sobre el límite y el coste de la sesión.")),
            "verify" => val_s(ctx.tr(app, "New sessions stop showing up in «Over 300K».", "Las sesiones nuevas dejan de aparecer en «Sobre 300K».")),
            "tradeoff" => val_s(ctx.tr(app, "None: it is a local command, it does not spend model tokens.", "Ninguna: es un comando local, no gasta tokens del modelo.")),
            "metric" => k.get("big_sessions").cloned().unwrap_or(Value::Null),
            "metric_label" => val_s(ctx.tr(app, "sessions above the limit", "sesiones por encima del límite")),
            "tools" => Value::Array(vec![obj! {
                "n" => val_s("statusline-setup"),
                "k" => val_s(ctx.tr(app, "Claude Code agent", "agente de Claude Code")),
                "why" => val_s(ctx.tr(app, "configures it for you", "la configura por ti")),
                "cost" => val_s(ctx.tr(app, "one call, once", "una llamada, una vez")),
            }]),
            "prompt" => val_s(&ctx.trf(app,
                format!("Use the statusline-setup agent to configure a statusLine that shows the model, the context tokens of the current session and its % of {} (amber from 70 %, red from 90 %). Local script in ~/.claude/, no new dependencies; show me the settings.json diff before saving.", py_str_value(&limit_v)),
                format!("Usa el agente statusline-setup para configurar una statusLine que muestre el modelo, los tokens de contexto de la sesión actual y su % sobre {} (en ámbar desde el 70 %, en rojo desde el 90 %). Script local en ~/.claude/, sin dependencias nuevas; enséñame el diff de settings.json antes de guardar.", py_str_value(&limit_v)))),
        } {
            Value::Object(m) => m,
            _ => Obj::new(),
        });
    }

    // 6) Expensive output: only if it really weighs
    let c_out = f_of(k, "c_out");
    if cost != 0.0 && c_out / cost > 0.25 {
        let mut tools: Vec<Value> = Vec::new();
        if cfg_truthy("caveman") {
            tools.push(obj! {
                "n" => val_s("caveman"),
                "k" => val_s(ctx.tr(app, "skill (already installed)", "skill (ya instalada)")),
                "why" => val_s(ctx.tr(app, "cuts output a lot", "recorta mucho la salida")),
                "cost" => val_s(ctx.tr(app, "readability is lost", "se pierde legibilidad")),
            });
        }
        recs.push(match obj! {
            "id" => val_s("output"),
            "title" => val_s(ctx.tr(app, "Long answers: what the model writes is a big part of the cost", "Respuestas largas: lo que escribe el modelo pesa mucho en el coste")),
            "status" => val_s("todo"),
            "impact" => val_f(c_out * 0.3),
            "impact_note" => val_s(ctx.tr(app, "assuming 30 % less output", "suponiendo un 30 % menos de salida")),
            "confidence" => val_s(ctx.tr(app, "low", "baja")),
            "evidence" => val_s(&ctx.trf(app,
                format!("Output (what the model writes, including its reasoning) is {}% of the period's cost. It is the most expensive kind of token.", pf(100.0 * c_out / cost, 0)),
                format!("La salida (lo que escribe el modelo, con su razonamiento) es el {}% del coste del periodo. Es el tipo de token más caro.", pf(100.0 * c_out / cost, 0)))),
            "action" => val_s(ctx.tr(app, "Ask for shorter answers in the global CLAUDE.md or enable a compressed-reply mode.", "Pedir respuestas más cortas en el CLAUDE.md global o activar un modo de respuesta comprimida.")),
            "verify" => val_s(ctx.tr(app, "This card's share of cost in output drops below 25 %.", "El % del coste en salida de esta tarjeta baja de 25 %.")),
            "tradeoff" => val_s(ctx.tr(app, "Less explained answers.", "Respuestas menos explicadas.")),
            "metric" => val_f(round_n(100.0 * c_out / cost, 1)),
            "metric_label" => val_s(ctx.tr(app, "% of cost on output", "% del coste en salida")),
            "tools" => Value::Array(tools),
            "prompt" => val_s(ctx.tr(app, "Review ~/.claude/CLAUDE.md and propose a short rule so answers are briefer without losing what is needed.", "Revisa ~/.claude/CLAUDE.md y propón una regla corta para que las respuestas sean más breves sin perder lo necesario.")),
        } {
            Value::Object(m) => m,
            _ => Obj::new(),
        });
    }

    let rank = |s: &str| -> i32 {
        match s {
            "todo" => 0,
            "warn" => 1,
            "info" => 2,
            "ok" => 3,
            _ => 0,
        }
    };
    recs.sort_by(|x, y| {
        let sx = str_of(x, "status");
        let sy = str_of(y, "status");
        let ix = x.get("impact").and_then(num_f).unwrap_or(0.0);
        let iy = y.get("impact").and_then(num_f).unwrap_or(0.0);
        (rank(&sx), -ix)
            .partial_cmp(&(rank(&sy), -iy))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(recs)
}
