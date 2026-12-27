//! Files written by the tracker: report (CSV/JSON), digest (Markdown/JSON), the weekly digest and improvements files.
use crate::obj;

use crate::change::{change, Change};
use crate::config::{short_path, App, Ctx, ALL, OTHERS, SOURCES};
use crate::data::{branches, first_day, fixed_cost, fmt_tok, recs_file_path};
use crate::db::{self, s, SqlArg};
use crate::paths::join;
use crate::prices::{cost_expr_for, cost_terms_for, currency_cfg, guessed_indices, load_prices};
use crate::pyfmt::*;
use crate::recs::{self, benchmark_text, Rec};
use crate::timeutil::{self, iso_week, weekday_mon0};
use chrono::{Duration, NaiveDate};
use rusqlite::Connection;
use serde_json::Value;
use std::path::Path;

/// A session title comes from a prompt: never let Excel or Sheets run it as a formula.
pub fn _cell(v: &Value) -> Value {
    if let Value::String(x) = v {
        // some spreadsheets split on `;` and tabs too, and the second half could be a formula
        let x = &x.replace([';', '\t'], ",");
        if let Some(c) = x.chars().next() {
            if ['=', '+', '-', '@', '\r'].contains(&c) {
                return val_s(&format!("'{}", x));
            }
        }
        return val_s(x);
    }
    v.clone()
}

fn csv_cell_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(x) => x.clone(),
        other => py_str_value(other),
    }
}

fn csv_field(text: &str) -> String {
    if text.contains(',') || text.contains('"') || text.contains('\r') || text.contains('\n') {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

fn csv_row(fields: &[String]) -> String {
    let mut out = fields
        .iter()
        .map(|f| csv_field(f))
        .collect::<Vec<_>>()
        .join(",");
    out.push_str("\r\n");
    out
}

/// Our CSV rewritten with `;` between fields and a decimal comma.
pub fn csv_for_spanish_excel(text: &str) -> String {
    let (mut out, mut field, mut quoted) = (String::new(), String::new(), false);
    let flush = |out: &mut String, field: &mut String| {
        let number = field
            .split_once('.')
            .is_some_and(|(a, b)| a.parse::<i64>().is_ok() && b.parse::<u64>().is_ok());
        if number {
            out.push_str(&field.replace('.', ","));
        } else if field.contains(';') && !field.starts_with('"') {
            out.push_str(&format!("\"{field}\""));
        } else {
            out.push_str(field);
        }
        field.clear();
    };
    for ch in text.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                field.push(ch);
            }
            ',' if !quoted => {
                flush(&mut out, &mut field);
                out.push(';');
            }
            '\r' | '\n' if !quoted => {
                flush(&mut out, &mut field);
                out.push(ch);
            }
            _ => field.push(ch),
        }
    }
    flush(&mut out, &mut field);
    out
}

fn round_val(v: Option<&Value>, n: usize) -> Value {
    match v {
        None | Some(Value::Null) => Value::Null,
        Some(Value::Number(num)) => {
            if let Some(i) = num.as_i64() {
                val_i(i)
            } else if let Some(f) = num.as_f64() {
                val_f(round_n(f, n))
            } else {
                v.cloned().unwrap_or(Value::Null)
            }
        }
        Some(other) => other.clone(),
    }
}

/// CSV (or JSON) for one month (YYYY-MM), by session or by client, in USD and in the selected currency.
pub fn report(
    app: &App,
    ctx: &Ctx,
    month: &str,
    by: &str,
    client: &str,
    as_json: bool,
) -> Result<String, String> {
    report_by(app, ctx, month, by, client, as_json, ALL)
}

/// Same report for one agent (one of `SOURCES`); any other `src` means all of them.
pub fn report_by(
    app: &App,
    ctx: &Ctx,
    month: &str,
    by: &str,
    client: &str,
    as_json: bool,
    src: &str,
) -> Result<String, String> {
    let con = db::connect(app)?;
    let prices = load_prices(&app.paths);
    let c_expr = cost_expr_for(&prices, &db::models(&con)?);
    let mut w = "substr(m.day,1,7) = ?".to_string();
    // the first month is for the messages subquery, the second for the WHERE
    let mut args: Vec<SqlArg> = vec![s(month), s(month)];
    if client != ALL {
        w += " AND m.client = ?";
        args.push(s(client));
    }
    let one_agent = SOURCES.contains(&src);
    if one_agent {
        w += " AND m.src = ?";
        args.push(s(src));
    }
    let (rows, head): (Vec<Obj>, Vec<&str>) = if by == "client" {
        args.insert(1, s(month));
        let sql = format!(
            "SELECT m.client, COUNT(DISTINCT m.session) sessions, (SELECT COUNT(*) FROM prompts p WHERE substr(p.day,1,7)=? AND p.client=m.client AND p.session IN (SELECT session FROM msgs WHERE substr(day,1,7)=?){}) messages, SUM(m.inp) input, SUM(m.cw5+m.cw1h) cache_write, SUM(m.cr) cache_read, SUM(m.out) output, SUM({}) cost FROM msgs m WHERE {} GROUP BY m.client ORDER BY cost DESC",
            if one_agent { " AND p.src=m.src" } else { "" },
            c_expr,
            w
        );
        let rows = db::q(&con, &sql, &args)?;
        (rows, vec!["client", "sessions", "messages"])
    } else {
        let sql = format!(
            "SELECT m.client, MIN(m.day) date, m.session, COALESCE(t.title,'') title, MIN(m.project) project, COALESCE(MAX(m.branch),'') branch, GROUP_CONCAT(DISTINCT m.model) models, (SELECT COUNT(*) FROM prompts p WHERE p.session=m.session AND substr(p.day,1,7)=?) messages, SUM(m.inp) input, SUM(m.cw5+m.cw1h) cache_write, SUM(m.cr) cache_read, SUM(m.out) output, SUM({}) cost, MIN(m.src) agent FROM msgs m LEFT JOIN titles t ON t.session=m.session WHERE {} GROUP BY m.session ORDER BY m.client, date",
            c_expr, w
        );
        let mut rows = db::q(&con, &sql, &args)?;
        // the branch and folder most used that month, not the last in alphabetical order
        for r in &mut rows {
            let sid = str_of(r, "session");
            for column in ["project", "branch"] {
                let top = db::q(
                    &con,
                    &format!(
                        "SELECT {column} v FROM msgs WHERE session=? AND substr(day,1,7)=? AND \
                         COALESCE({column},'')<>'' GROUP BY {column} ORDER BY COUNT(*) DESC, v LIMIT 1"
                    ),
                    &[s(&sid), s(month)],
                )?;
                if let Some(v) = top.first().and_then(|t| t.get("v")) {
                    r.insert(column.to_string(), v.clone());
                }
            }
        }
        (
            rows,
            vec![
                "client", "date", "session", "title", "project", "branch", "models", "messages",
            ],
        )
    };
    let rate = currency_cfg(&app.paths).0;
    let eur = ctx.currency(app).code == "EUR" && rate > 0.0;
    if as_json {
        let mut out_rows: Vec<Value> = Vec::new();
        for mut r in rows {
            let client_v = r.get("client").cloned().unwrap_or(Value::Null);
            let client_out = if matches!(&client_v, Value::String(x) if x == OTHERS) {
                val_s(ctx.tr(app, "others", "otros"))
            } else {
                client_v
            };
            r.insert("client".to_string(), client_out);
            if r.contains_key("project") {
                let p = r
                    .get("project")
                    .filter(|v| py_truthy(v))
                    .map(py_str_value)
                    .unwrap_or_default();
                r.insert("project".to_string(), val_s(&short_path(app, ctx, &p)));
            }
            let cost_popped = r.remove("cost");
            let raw_cost = cost_popped.as_ref().and_then(num_f).unwrap_or(0.0);
            let cost_usd = if cost_popped.as_ref().map(py_truthy).unwrap_or(false) {
                let c = cost_popped.as_ref().and_then(num_f).unwrap_or(0.0);
                val_f(round_n(c, 4))
            } else {
                val_i(0)
            };
            r.insert("cost_usd".to_string(), cost_usd.clone());
            if eur {
                r.insert("cost_eur".to_string(), val_f(round_n(raw_cost * rate, 4)));
            }
            for k in ["input", "cache_write", "cache_read", "output"] {
                if let Some(v) = r.remove(k) {
                    r.insert(format!("{}_tokens", k), v);
                }
            }
            out_rows.push(Value::Object(r));
        }
        let payload = obj! {
            "month" => val_s(month),
            "by" => val_s(by),
            "client" => if client == ALL { Value::Null } else { val_s(client) },
            "agent" => if one_agent { val_s(src) } else { Value::Null },
            "rows" => Value::Array(out_rows),
        };
        return Ok(format!("{}\n", dumps_indent(&payload, 2, false)));
    }
    let mut header: Vec<String> = head.iter().map(|x| x.to_string()).collect();
    header.extend(
        [
            "input_tokens",
            "cache_write_tokens",
            "cache_read_tokens",
            "output_tokens",
            "cost_usd",
        ]
        .iter()
        .map(|x| x.to_string()),
    );
    if eur {
        header.push("cost_eur".to_string());
    }
    if by != "client" {
        header.push("agent".to_string());
    }
    let mut out = csv_row(&header);
    for mut r in rows {
        let client_v = r.get("client").cloned().unwrap_or(Value::Null);
        let client_out = if matches!(&client_v, Value::String(x) if x == OTHERS) {
            val_s(ctx.tr(app, "others", "otros"))
        } else {
            client_v
        };
        r.insert("client".to_string(), client_out);
        if r.contains_key("project") {
            let p = r
                .get("project")
                .filter(|v| py_truthy(v))
                .map(py_str_value)
                .unwrap_or_default();
            r.insert("project".to_string(), val_s(&short_path(app, ctx, &p)));
        }
        let mut fields: Vec<String> = Vec::new();
        for k in &head {
            let v = _cell(r.get(*k).unwrap_or(&Value::Null));
            fields.push(csv_cell_text(&v));
        }
        for k in ["input", "cache_write", "cache_read", "output"] {
            fields.push(csv_cell_text(r.get(k).unwrap_or(&Value::Null)));
        }
        let cost_v = r.get("cost").filter(|v| py_truthy(v)).and_then(num_f);
        fields.push(match cost_v {
            Some(c) => py_float_repr(round_n(c, 4)),
            None => "0".to_string(),
        });
        if eur {
            fields.push(match cost_v {
                Some(c) => py_float_repr(round_n(c * rate, 4)),
                None => "0.0".to_string(),
            });
        }
        if by != "client" {
            fields.push(csv_cell_text(r.get("agent").unwrap_or(&Value::Null)));
        }
        out.push_str(&csv_row(&fields));
    }
    Ok(out)
}

// ---------------------------------------------------------------- digest

pub fn digest_path(app: &App, monday: NaiveDate) -> String {
    let (y, wk) = iso_week(monday);
    let name = if app.lang_default == "es" {
        "semana"
    } else {
        "week"
    };
    join(
        &app.paths.reports,
        &format!("tokenometro-{}-{}-W{:02}.md", name, y, wk),
    )
}

/// The last closed week that has work, by its Monday.
fn last_week(con: &Connection) -> Result<Option<NaiveDate>, String> {
    let today = timeutil::today_local();
    let this_week = today - Duration::days(weekday_mon0(today));
    let last = db::q(
        con,
        "SELECT MAX(day) d FROM msgs WHERE day < ?",
        &[s(&this_week.format("%Y-%m-%d").to_string())],
    )?;
    let day = last
        .first()
        .and_then(|r| r.get("d"))
        .and_then(Value::as_str)
        .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
    Ok(day.map(|d| d - Duration::days(weekday_mon0(d))))
}

/// The same week, once its summary is written.
pub fn last_digest(con: &Connection, app: &App) -> Result<Option<NaiveDate>, String> {
    let written = |monday: &NaiveDate| Path::new(&digest_path(app, *monday)).exists();
    Ok(last_week(con)?.filter(written))
}

/// Why a week cost more or less than the one before; the first on record has no other to be compared with.
pub fn week_change(
    con: &Connection,
    app: &App,
    ctx: &Ctx,
    monday: NaiveDate,
) -> Result<Option<Change>, String> {
    let prev = monday - Duration::days(7);
    if first_day(con)?.is_none_or(|first| first > prev) {
        return Ok(None);
    }
    let terms: Obj = cost_terms_for(&load_prices(&app.paths), &db::models(con)?)
        .into_iter()
        .map(|(k, v)| (k, val_s(&v)))
        .collect();
    let days = [prev, monday, monday + Duration::days(6)].map(|d| d.format("%Y-%m-%d").to_string());
    let split = [&days[0], &days[1], &days[2]].map(String::as_str);
    let c = change(con, app, ctx, &terms, split, [1.0, 1.0], "", &[])?;
    Ok(Some(c).filter(Change::explained))
}

/// Weekly summary (Monday to Sunday) as Markdown, or JSON: spend against the week before, where it went, what changed.
pub fn digest(app: &App, ctx: &Ctx, monday: NaiveDate, as_json: bool) -> Result<String, String> {
    let sun = monday + Duration::days(6);
    let prev = monday - Duration::days(7);
    let con = db::connect(app)?;
    let prices = load_prices(&app.paths);
    let c_expr = cost_expr_for(&prices, &db::models(&con)?);
    let terms = cost_terms_for(&prices, &db::models(&con)?);
    let mut t = Obj::new();
    for (k, v) in terms {
        t.insert(k, val_s(&v));
    }
    let w = "day >= ? AND day <= ?";
    let a: Vec<SqlArg> = vec![
        s(&monday.format("%Y-%m-%d").to_string()),
        s(&sun.format("%Y-%m-%d").to_string()),
    ];
    let cost = |ww: &str, aa: &[SqlArg]| -> Result<Obj, String> {
        Ok(db::q(
            &con,
            &format!(
                "SELECT COALESCE(SUM({}),0) c, COUNT(DISTINCT session) s FROM msgs WHERE {}",
                c_expr, ww
            ),
            aa,
        )?
        .into_iter()
        .next()
        .unwrap_or_default())
    };
    let now_ = cost(w, &a)?;
    let before = cost(
        w,
        &[
            s(&prev.format("%Y-%m-%d").to_string()),
            s(&(monday - Duration::days(1)).format("%Y-%m-%d").to_string()),
        ],
    )?;
    let why = week_change(&con, app, ctx, monday)?;
    let top = db::q(
        &con,
        &format!(
            "SELECT m.session, COALESCE(t.title,'') title, (SELECT x.project FROM msgs x WHERE x.session=m.session ORDER BY x.ts LIMIT 1) project, SUM({}) cost FROM msgs m LEFT JOIN titles t ON t.session=m.session WHERE m.day >= ? AND m.day <= ? GROUP BY m.session ORDER BY cost DESC LIMIT 5",
            c_expr
        ),
        &a,
    )?;
    let mut br = branches(&con, ctx, app, w, &a, &c_expr)?;
    br.retain(|r| !r.contains_key("none"));
    br.truncate(5);
    // measured on Claude's captured requests; other agents would skew the average, as in the dashboard
    let (fx, _) = fixed_cost(&con, app, "claude", w, &a, &t, f_of(&now_, "c"))?;
    let hist_rows = db::q(
        &con,
        "SELECT day, id, status, impact FROM recs_hist WHERE day <= ? ORDER BY day",
        &[s(&sun.format("%Y-%m-%d").to_string())],
    )?;
    let monday_iso = monday.format("%Y-%m-%d").to_string();
    let mut st: Vec<(String, Obj)> = Vec::new();
    let mut rh: Vec<(String, Vec<(String, String, Option<f64>)>)> = Vec::new();
    for r in &hist_rows {
        let rid = str_of(r, "id");
        let d = str_of(r, "day");
        let status = r.get("status").cloned().unwrap_or(Value::Null);
        let key = if d.as_str() >= monday_iso.as_str() {
            "after"
        } else {
            "before"
        };
        if let Some(e) = st.iter_mut().find(|(id, _)| *id == rid) {
            e.1.insert(key.to_string(), status.clone());
        } else {
            let mut m = Obj::new();
            m.insert(key.to_string(), status.clone());
            st.push((rid.clone(), m));
        }
        let imp = r.get("impact").and_then(num_f);
        if let Some(e) = rh.iter_mut().find(|(id, _)| *id == rid) {
            e.1.push((d, str_of(r, "status"), imp));
        } else {
            rh.push((rid, vec![(d, str_of(r, "status"), imp)]));
        }
    }
    let models = db::q(
        &con,
        &format!(
            "SELECT model, SUM({}) cost, SUM(usd IS NULL) guessed FROM msgs WHERE {} GROUP BY model",
            c_expr, w
        ),
        &a,
    )?;
    // the id means nothing to a reader; the title is the one of the last snapshot that has it
    let titles: std::collections::HashMap<String, String> = db::q(
        &con,
        "SELECT id, title FROM recs_hist WHERE title IS NOT NULL AND title <> '' ORDER BY day",
        &[],
    )?
    .iter()
    .map(|r| (str_of(r, "id"), str_of(r, "title")))
    .collect();
    let title_of = |id: &str| titles.get(id).cloned().unwrap_or_else(|| id.to_string());
    let changed: Vec<(String, Obj)> = st
        .iter()
        .filter(|(_, v)| {
            v.get("after").map(py_truthy).unwrap_or(false) && v.get("after") != v.get("before")
        })
        .cloned()
        .collect();
    let mut bench: Vec<(String, Obj)> = Vec::new();
    for (rid, rows) in &rh {
        // these cards measure their own unit: comparing their dollars would contradict the panel
        if rows.last().is_some_and(|r| r.0 >= monday_iso)
            && rid != "gaps"
            && rid != "reads"
            && rows
                .last()
                .map(|r| r.1 == "warn" || r.1 == "ok")
                .unwrap_or(false)
        {
            if let Some(bm) = recs::_bench_rows(rows, None, &recs::daily_turns(&con)?) {
                bench.push((rid.clone(), bm));
            }
        }
    }
    let model_objs: Vec<Obj> = models.clone();
    let miss_idx = guessed_indices(&model_objs, &prices);
    let miss: Vec<Obj> = miss_idx.iter().map(|i| models[*i].clone()).collect();
    if as_json {
        let top_sessions: Vec<Value> = top
            .iter()
            .map(|r| {
                let project = r
                    .get("project")
                    .filter(|v| py_truthy(v))
                    .map(py_str_value)
                    .unwrap_or_default();
                obj! {
                    "session" => r.get("session").cloned().unwrap_or(Value::Null),
                    "title" => r.get("title").cloned().unwrap_or(Value::Null),
                    "project" => val_s(&short_path(app, ctx, &project)),
                    "cost_usd" => round_val(r.get("cost"), 4),
                }
            })
            .collect();
        let branches_out: Vec<Value> = br
            .iter()
            .map(|r| {
                obj! {
                    "branch" => r.get("branch").cloned().unwrap_or(Value::Null),
                    "task" => r.get("task").cloned().unwrap_or(Value::Null),
                    "repos" => r.get("repos").cloned().unwrap_or(Value::Array(Vec::new())),
                    "cost_usd" => round_val(r.get("cost"), 4),
                }
            })
            .collect();
        let fixed_cost_out = if py_truthy(fx.get("measured").unwrap_or(&Value::Null)) {
            obj! {
                "tokens" => fx.get("base").cloned().unwrap_or(Value::Null),
                "cost_usd" => round_val(fx.get("cost"), 4),
                "share_pct" => round_val(fx.get("share"), 1),
            }
        } else {
            Value::Null
        };
        let rec_changed: Vec<Value> = changed
            .iter()
            .map(|(rid, v)| {
                obj! {
                    "id" => val_s(rid),
                    "before" => v.get("before").cloned().unwrap_or(Value::Null),
                    "after" => v.get("after").cloned().unwrap_or(Value::Null),
                }
            })
            .collect();
        let bench_out: Vec<Value> = bench
            .iter()
            .map(|(rid, bm)| {
                let before_v = bm.get("before").filter(|v| !v.is_null());
                let pct_v = bm.get("pct").filter(|v| !v.is_null());
                obj! {
                    "id" => val_s(rid),
                    "verdict" => bm.get("verdict").cloned().unwrap_or(Value::Null),
                    "before_usd" => if before_v.is_some() { round_val(before_v, 4) } else { Value::Null },
                    "after_usd" => round_val(bm.get("after"), 4),
                    "change_pct" => if pct_v.is_some() { round_val(pct_v, 1) } else { Value::Null },
                    "days" => bm.get("days").cloned().unwrap_or(Value::Null),
                    "since" => bm.get("day").cloned().unwrap_or(Value::Null),
                }
            })
            .collect();
        let told = why.map_or(Value::Null, |c| c.json(app, ctx));
        let renamed = |r: &Value, keys: &[(&str, &str)]| -> Value {
            let of = |(from, to): &(&str, &str)| (to.to_string(), round_val(r.get(*from), 4));
            Value::Object(keys.iter().map(of).collect())
        };
        let list = |name: &str, keys: &[(&str, &str)]| -> Value {
            let rows = told[name].as_array().into_iter().flatten();
            rows.map(|r| renamed(r, keys)).collect()
        };
        let others = match &told["others"] {
            Value::Null => Value::Null,
            x => renamed(
                x,
                &[
                    ("n", "n"),
                    ("was", "previous_cost_usd"),
                    ("now", "cost_usd"),
                ],
            ),
        };
        let payload = obj! {
            "week" => val_i(iso_week(monday).1 as i64),
            "from" => val_s(&monday_iso),
            "to" => val_s(&sun.format("%Y-%m-%d").to_string()),
            "cost_usd" => round_val(now_.get("c"), 4),
            "sessions" => now_.get("s").cloned().unwrap_or(Value::Null),
            "previous_cost_usd" => round_val(before.get("c"), 4),
            "previous_sessions" => before.get("s").cloned().unwrap_or(Value::Null),
            "why" => list("why", &[("id", "reason"), ("was", "previous"), ("now", "now"), ("cost", "change_usd")]),
            "folders" => list("where", &[("folder", "folder"), ("was", "previous_cost_usd"), ("now", "cost_usd")]),
            "other_folders" => others,
            "top_sessions" => Value::Array(top_sessions),
            "branches" => Value::Array(branches_out),
            "fixed_cost" => fixed_cost_out,
            "recommendations_changed" => Value::Array(rec_changed),
            "improvements_benchmark" => Value::Array(bench_out),
            "unpriced_models" => Value::Array(miss.iter().map(|m| m.get("model").cloned().unwrap_or(Value::Null)).collect()),
        };
        return Ok(format!("{}\n", dumps_indent(&payload, 2, false)));
    }
    let now_c = f_of(&now_, "c");
    let before_c = f_of(&before, "c");
    let diff = now_c - before_c;
    let pct = if before_c != 0.0 {
        format!(
            " ({}{}%)",
            if diff >= 0.0 { "+" } else { "" },
            pf(100.0 * diff / before_c, 0)
        )
    } else {
        String::new()
    };
    let names = |s: &str| -> &str {
        match s {
            "todo" => ctx.tr(app, "pending", "pendiente"),
            "warn" => ctx.tr(app, "applied, review", "aplicada, revisar"),
            "ok" => ctx.tr(app, "applied, working", "aplicada, funciona"),
            "info" => ctx.tr(app, "informational", "informativa"),
            _ => "",
        }
    };
    let mut l: Vec<String> = Vec::new();
    let week_no = iso_week(monday).1;
    let sun_iso = sun.format("%Y-%m-%d").to_string();
    l.push(ctx.trf(
        app,
        format!(
            "# Tokenometro · week {} ({} to {})",
            week_no, monday_iso, sun_iso
        ),
        format!(
            "# Tokenometro · semana {} (del {} al {})",
            week_no, monday_iso, sun_iso
        ),
    ));
    l.push(String::new());
    l.push(ctx.trf(
        app,
        format!(
            "**{} eq.** in {} sessions; the week before, {}{}.",
            ctx.money(app, now_c, 2),
            py_str_value(now_.get("s").unwrap_or(&Value::Null)),
            ctx.money(app, before_c, 2),
            pct
        ),
        format!(
            "**{} eq.** en {} sesiones; la semana anterior, {}{}.",
            ctx.money(app, now_c, 2),
            py_str_value(now_.get("s").unwrap_or(&Value::Null)),
            ctx.money(app, before_c, 2),
            pct
        ),
    ));
    l.push(String::new());
    if let Some(why) = &why {
        l.extend(why.markdown(app, ctx));
    }
    if !top.is_empty() {
        l.push(
            ctx.tr(app, "## Costliest sessions", "## Sesiones más caras")
                .to_string(),
        );
        l.push(String::new());
        for r in &top {
            let title = r
                .get("title")
                .filter(|v| py_truthy(v))
                .map(py_str_value)
                .unwrap_or_else(|| {
                    take_chars(&py_str_value(r.get("session").unwrap_or(&Value::Null)), 8)
                });
            // one line and no Markdown of its own: the title comes from a prompt
            let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
            let title = ["\\", "`", "*", "_", "[", "]", "<", "#", "|"]
                .iter()
                .fold(title, |t, c| t.replace(c, &format!("\\{c}")));
            let project = r
                .get("project")
                .filter(|v| py_truthy(v))
                .map(py_str_value)
                .unwrap_or_default();
            l.push(format!(
                "- {} · {} · {}",
                ctx.money(app, f_of(r, "cost"), 2),
                title,
                short_path(app, ctx, &project)
            ));
        }
        l.push(String::new());
    }
    if !br.is_empty() {
        l.push(
            ctx.tr(app, "## By branch / task", "## Por rama / tarea")
                .to_string(),
        );
        l.push(String::new());
        for r in &br {
            let task = r
                .get("task")
                .filter(|v| py_truthy(v))
                .map(py_str_value)
                .unwrap_or_else(|| str_of(r, "branch"));
            let repos: Vec<String> = r
                .get("repos")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().map(py_str_value).collect())
                .unwrap_or_default();
            l.push(format!(
                "- {} · {} · {}",
                ctx.money(app, f_of(r, "cost"), 2),
                task,
                repos.join(", ")
            ));
        }
        l.push(String::new());
    }
    if py_truthy(fx.get("measured").unwrap_or(&Value::Null)) {
        let base = f_of(&fx, "base");
        let share = f_of(&fx, "share");
        l.push(
            ctx.tr(app, "## Fixed cost per session", "## Coste fijo por sesión")
                .to_string(),
        );
        l.push(String::new());
        l.push(ctx.trf(
            app,
            format!(
                "~{} tokens before the conversation starts: {} ({}% of the week).",
                fmt_tok(ctx, app, base),
                ctx.money(app, f_of(&fx, "cost"), 2),
                pf(share, 0)
            ),
            format!(
                "~{} tokens antes de empezar la conversación: {} ({}% de la semana).",
                fmt_tok(ctx, app, base),
                ctx.money(app, f_of(&fx, "cost"), 2),
                pf(share, 0)
            ),
        ));
        l.push(String::new());
    }
    if !changed.is_empty() {
        l.push(
            ctx.tr(
                app,
                "## Recommendations that changed",
                "## Recomendaciones que cambiaron",
            )
            .to_string(),
        );
        l.push(String::new());
        for (rid, v) in &changed {
            let b = v
                .get("before")
                .map(py_str_value)
                .map(|x| {
                    let n = names(&x);
                    if n.is_empty() {
                        "-".to_string()
                    } else {
                        n.to_string()
                    }
                })
                .unwrap_or_else(|| "-".to_string());
            let a = v.get("after").map(py_str_value).unwrap_or_default();
            let an = names(&a);
            let a_disp = if an.is_empty() { a } else { an.to_string() };
            l.push(format!("- {}: {} → {}", title_of(rid), b, a_disp));
        }
        l.push(String::new());
    }
    if !bench.is_empty() {
        l.push(
            ctx.tr(
                app,
                "## Improvements benchmark",
                "## Benchmark de las mejoras",
            )
            .to_string(),
        );
        l.push(String::new());
        for (rid, bm) in &bench {
            l.push(format!(
                "- {}: {}",
                title_of(rid),
                benchmark_text(ctx, app, bm)
            ));
        }
        l.push(String::new());
    }
    if !miss.is_empty() {
        l.push(
            ctx.tr(app, "## Models without a price", "## Modelos sin precio")
                .to_string(),
        );
        l.push(String::new());
        for m in &miss {
            let model = m.get("model").map(py_str_value).unwrap_or_default();
            l.push(ctx.trf(
                app,
                format!(
                    "- {}: valued at _default; add it to prices.local.json.",
                    model
                ),
                format!(
                    "- {}: valorado a _default; añádelo a prices.local.json.",
                    model
                ),
            ));
        }
        l.push(String::new());
    }
    l.push(ctx.trf(
        app,
        format!("Dashboard: http://127.0.0.1:{}", app.port),
        format!("Panel: http://127.0.0.1:{}", app.port),
    ));
    Ok(format!("{}\n", l.join("\n")))
}

pub(crate) fn write_private(path: &str, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = Path::new(path).parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| e.to_string())?;
        f.write_all(bytes).map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes).map_err(|e| e.to_string())
    }
}

/// Last week's summary, once: written on the first run after the week ends, never rewritten.
pub fn write_digest(app: &App, monday: Option<NaiveDate>) -> Result<String, String> {
    // with no week asked for: the last closed one that has work, so an absence does not lose it
    let monday = match monday {
        Some(m) => m,
        None => match last_week(&db::connect(app)?)? {
            Some(m) => m,
            None => return Ok(String::new()),
        },
    };
    let path = digest_path(app, monday);
    if Path::new(&path).exists() {
        return Ok(path);
    }
    let mut ctx = Ctx::new();
    ctx.set_lang(&app.lang_default, app);
    let text = digest(app, &ctx, monday, false)?;
    std::fs::create_dir_all(&app.paths.reports).map_err(|e| e.to_string())?;
    let tmp = format!("{}.tmp", path);
    write_private(&tmp, text_newlines(&text).as_bytes())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Same place and style as /informe-semanal: one .md per day in ~/.claude/reports, rewritten every hour.
pub fn write_recs_file(app: &App, ctx: &Ctx, recs: &[Rec], kpi: &Obj) -> Result<(), String> {
    let st = |k: &str| -> &str {
        match k {
            "todo" => ctx.tr(app, "Pending", "Pendiente"),
            "warn" => ctx.tr(app, "Applied, review", "Aplicada, revisar"),
            "ok" => ctx.tr(app, "Applied, working", "Aplicada, funciona"),
            _ => ctx.tr(app, "Informational", "Informativa"),
        }
    };
    // dismissed and still-under-study cards are not things to do
    let recs: Vec<&Rec> = recs
        .iter()
        .filter(|x| {
            !matches!(
                x.get("stage").and_then(|v| v.as_str()),
                Some("dismissed" | "study")
            )
        })
        .collect();
    let now = timeutil::now_local();
    let today = now.format("%Y-%m-%d").to_string();
    let hm = now.format("%H:%M").to_string();
    let base_disp = app.paths.base.replace(&app.paths.home, "~");
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "{} — {}",
        ctx.tr(
            app,
            "# Claude Code usage improvements",
            "# Mejoras de consumo de Claude Code"
        ),
        today
    ));
    lines.push(String::new());
    let kcost = f_of(kpi, "cost");
    lines.push(ctx.trf(
        app,
        format!(
            "Last 7 days, all clients: {} eq. Generated by the tracker ({}) at {}; rewritten every hour.",
            ctx.money(app, kcost, 0),
            base_disp,
            hm
        ),
        format!(
            "Últimos 7 días, todos los clientes: {} eq. Generado por el tracker ({}) a las {}; se reescribe cada hora.",
            ctx.money(app, kcost, 0),
            base_disp,
            hm
        ),
    ));
    lines.push(ctx.trf(
        app,
        format!(
            "To apply one: copy its prompt into Claude Code. Dashboard: http://127.0.0.1:{}",
            app.port
        ),
        format!(
            "Para aplicar una: copia su prompt en Claude Code. Panel: http://127.0.0.1:{}",
            app.port
        ),
    ));
    lines.push(String::new());
    for (n, x) in recs.iter().enumerate() {
        let status = str_of(x, "status");
        let imp = match x.get("impact").filter(|v| py_truthy(v)).and_then(num_f) {
            Some(v) => format!(" · ≈{}", ctx.money(app, v, 0)),
            None => String::new(),
        };
        lines.push(format!(
            "## {}. {} · {}{}",
            n + 1,
            py_str_value(x.get("title").unwrap_or(&Value::Null)),
            st(&status),
            imp
        ));
        lines.push(String::new());
        lines.push(format!(
            "- **{}:** {}",
            ctx.tr(app, "Evidence", "Qué he visto"),
            py_str_value(x.get("evidence").unwrap_or(&Value::Null))
        ));
        lines.push(format!(
            "- **{}:** {}",
            ctx.tr(app, "What to do", "Qué hacer"),
            py_str_value(x.get("action").unwrap_or(&Value::Null))
        ));
        lines.push(format!(
            "- **{}:** {}",
            ctx.tr(app, "How to check", "Cómo comprobarlo"),
            py_str_value(x.get("verify").unwrap_or(&Value::Null))
        ));
        if let Some(bm) = x.get("benchmark").filter(|v| py_truthy(v)) {
            lines.push(format!(
                "- **Benchmark:** {}",
                py_str_value(bm.get("text").unwrap_or(&Value::Null))
            ));
        }
        lines.push(format!(
            "- **{}:** {}",
            ctx.tr(app, "Trade-off", "Contrapartida"),
            py_str_value(x.get("tradeoff").unwrap_or(&Value::Null))
        ));
        if let Some(tools) = x.get("tools").and_then(|v| v.as_array()) {
            for t in tools {
                lines.push(format!(
                    "- **{}:** {} ({}): {} · {}",
                    ctx.tr(app, "With", "Con qué"),
                    py_str_value(t.get("n").unwrap_or(&Value::Null)),
                    py_str_value(t.get("k").unwrap_or(&Value::Null)),
                    py_str_value(t.get("why").unwrap_or(&Value::Null)),
                    py_str_value(t.get("cost").unwrap_or(&Value::Null))
                ));
            }
        }
        if let Some(p) = x.get("prompt").filter(|v| py_truthy(v)) {
            lines.push(String::new());
            lines.push(
                ctx.tr(app, "Prompt for Claude:", "Prompt para Claude:")
                    .to_string(),
            );
            lines.push(String::new());
            lines.push("```text".to_string());
            lines.push(py_str_value(p));
            lines.push("```".to_string());
        }
        lines.push(String::new());
    }
    std::fs::create_dir_all(&app.paths.reports).map_err(|e| e.to_string())?;
    let path = recs_file_path(app, None);
    let tmp = format!("{}.tmp", path);
    write_private(&tmp, text_newlines(&lines.join("\n")).as_bytes())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    prune_recs_files(&app.paths.reports, 14);
    Ok(())
}

fn prune_recs_files(dir: &str, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut ours: Vec<(String, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let day = name
                .strip_prefix("improvements-")
                .or_else(|| name.strip_prefix("mejoras-"))?
                .strip_suffix(".md")?;
            NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
            Some((day.to_string(), e.path()))
        })
        .collect();
    ours.sort();
    for (_, old) in ours.iter().rev().skip(keep) {
        let _ = std::fs::remove_file(old);
    }
}

/// Daily snapshot of the recommendations (7 days, all clients): what lets you see whether they improve.
pub fn snapshot_recs(app: &App) -> Result<(), String> {
    let mut ctx = Ctx::new();
    ctx.set_lang(&app.lang_default, app);
    let r = crate::data::data(app, &ctx, 7, ALL, &app.cut_default())?;
    let recs_vals = r
        .get("recs")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let recs: Vec<Rec> = recs_vals
        .iter()
        .filter_map(|v| v.as_object().cloned())
        .collect();
    let con = db::connect(app)?;
    let day = timeutil::now_local().format("%Y-%m-%d").to_string();
    for x in &recs {
        let id = str_of(x, "id");
        let status = str_of(x, "status");
        let impact = x.get("impact").cloned().unwrap_or(Value::Null);
        let metric = x.get("metric").cloned().unwrap_or(Value::Null);
        db::exec(
            &con,
            "INSERT OR REPLACE INTO recs_hist(day, id, status, impact, metric, title) VALUES(?,?,?,?,?,?)",
            &[
                s(&day),
                s(&id),
                s(&status),
                db::from_json(&impact),
                db::from_json(&metric),
                s(&str_of(x, "title")),
            ],
        )?;
    }
    drop(con);
    let kpi = r
        .get("kpi_range")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    write_recs_file(app, &ctx, &recs, &kpi)?;
    recs::auto_apply(app, &ctx, Some(&recs))?;
    Ok(())
}
