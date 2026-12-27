//! The times the plan ran out. Claude Code leaves in the session every message it refuses for that, with the window that
//! is used up and when it resets; Codex writes the % of each window with its replies.
use crate::data::{agent_of_window, span_for};
use crate::db::{self, s};
use crate::obj;
use crate::pyfmt::*;
use crate::timeutil::{parse_iso_keep_offset, to_local};
use chrono::{DateTime, Duration, FixedOffset, Utc};
use rusqlite::Connection;
use serde_json::Value;

const TIME: &str = "%Y-%m-%dT%H:%M:%S";
const LISTED: usize = 5;

struct Hit {
    kind: String,
    at: DateTime<FixedOffset>,
    start: DateTime<FixedOffset>,
}

/// Keeps a message refused for lack of plan as a reading at 100 %. Any other record says nothing of the plan.
pub(crate) fn keep(con: &Connection, record: &Obj, ts: &str) -> Result<(), String> {
    let quota = |k: &str| record.get("quotaLimits")?.get(k);
    let kind = quota("rateLimitType").and_then(Value::as_str).unwrap_or("");
    let window = [
        "five_hour",
        "seven_day",
        "seven_day_opus",
        "seven_day_sonnet",
    ]
    .contains(&kind);
    if !window || quota("status").and_then(Value::as_str) != Some("rejected") {
        return Ok(());
    }
    let reset = quota("resetsAt")
        .and_then(Value::as_i64)
        .and_then(|t| DateTime::from_timestamp(t, 0));
    let start = reset.and_then(|t| t.checked_sub_signed(span_for(kind)));
    let (Some(at), Some(start), Some(reset)) = (parse_iso_keep_offset(ts), start, reset) else {
        return Ok(());
    };
    let at = at.with_timezone(&Utc);
    if at < start || at >= reset {
        return Ok(());
    }
    let row = [
        s(&at.format(TIME).to_string()),
        s(kind),
        s(&start.format(TIME).to_string()),
    ];
    // every new try is refused too: only the first one says how much the window allowed
    db::exec(
        con,
        "DELETE FROM plan_hist WHERE at>?1 AND kind=?2 AND start=?3 AND pct=100",
        &row,
    )?;
    db::exec(
        con,
        "INSERT OR REPLACE INTO plan_hist(at, kind, pct, start) SELECT ?1, ?2, 100, ?3 \
         WHERE NOT EXISTS (SELECT 1 FROM plan_hist WHERE at<?1 AND kind=?2 AND start=?3 AND pct=100)",
        &row,
    )?;
    Ok(())
}

/// Since when a window of Claude has nothing left, and when it resets.
pub fn used_up(
    con: &Connection,
    kind: &str,
    now: DateTime<Utc>,
) -> Result<Option<(DateTime<FixedOffset>, DateTime<FixedOffset>)>, String> {
    let Some(last) = each(con, kind)?.pop() else {
        return Ok(None);
    };
    let reset = last.start + span_for(kind);
    // a reply after what was already on its way: a larger plan, or paying for the extra usage
    let since = (last.at + Duration::minutes(10)).format(TIME).to_string();
    let again = db::q(
        con,
        "SELECT 1 FROM msgs WHERE src='claude' AND ts > ? LIMIT 1",
        &[s(&since)],
    )?;
    let holds = reset > now && again.is_empty();
    Ok(holds.then_some((last.at, reset)))
}

/// The first reading at 100 % of each window, the oldest first.
fn each(con: &Connection, kinds: &str) -> Result<Vec<Hit>, String> {
    let rows = db::q(
        con,
        "SELECT kind, at, start FROM plan_hist WHERE pct >= 100 AND kind GLOB ? ORDER BY at",
        &[s(kinds)],
    )?;
    let mut out: Vec<Hit> = Vec::new();
    for r in &rows {
        let time = |k: &str| parse_iso_keep_offset(&str_of(r, k));
        // the first versions did not keep when a window started
        let (Some(at), Some(start)) = (time("at"), time("start")) else {
            continue;
        };
        let kind = str_of(r, "kind");
        // Codex can move the reset a few seconds from one reply to the next
        let known = |h: &Hit| h.kind == kind && (h.start - start).num_minutes().abs() < 60;
        if !out.iter().any(known) {
            out.push(Hit { kind, at, start });
        }
    }
    Ok(out)
}

/// What was spent in a window until it ran out, by session and model.
fn spent(con: &Connection, c_expr: &str, h: &Hit) -> Result<Vec<Obj>, String> {
    let day = |t: DateTime<FixedOffset>, n: i64| (t + Duration::days(n)).format("%Y-%m-%d");
    db::q(
        con,
        // `day` is only there for its index: it is local, and the times are not
        &format!(
            "SELECT session, (SELECT title FROM titles t WHERE t.session = m.session) title, model, SUM({c_expr}) cost \
             FROM msgs m WHERE day BETWEEN ? AND ? AND src = ? AND ts >= ? AND ts <= ? AND model LIKE ? \
             GROUP BY session, model"
        ),
        &[
            s(&day(h.start, -1).to_string()),
            s(&day(h.at, 1).to_string()),
            s(agent_of_window(&h.kind)),
            s(&h.start.format(TIME).to_string()),
            s(&format!("{}Z", h.at.format(TIME))),
            s(&format!("%{}%", h.kind.strip_prefix("seven_day_").unwrap_or(""))),
        ],
    )
}

/// What had been spent the last times a window ran out, the usual amount, and how many times that was.
pub fn usual(
    con: &Connection,
    c_expr: &str,
    kind: &str,
    now: DateTime<Utc>,
) -> Result<Option<(f64, usize)>, String> {
    let mut costs = Vec::new();
    for h in each(con, kind)?.iter().rev().take(LISTED) {
        let cost: f64 = spent(con, c_expr, h)?.iter().map(|r| f_of(r, "cost")).sum();
        // nothing here: the plan went on another computer or in claude.ai
        if cost > 0.0 && h.at > now - Duration::days(30) {
            costs.push(cost);
        }
    }
    costs.sort_by(f64::total_cmp);
    Ok(costs.get(costs.len() / 2).map(|c| (*c, costs.len())))
}

/// The cost of what shares those keys, the most expensive first.
fn by(rows: &[Obj], keys: &[&str]) -> Vec<Value> {
    let mut out: Vec<(Obj, f64)> = Vec::new();
    for r in rows {
        let own: Obj = keys
            .iter()
            .map(|k| (k.to_string(), r[*k].clone()))
            .collect();
        match out.iter_mut().find(|(x, _)| *x == own) {
            Some((_, cost)) => *cost += f_of(r, "cost"),
            None => out.push((own, f_of(r, "cost"))),
        }
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out.into_iter()
        .map(|(mut x, cost)| {
            x.insert("cost".to_string(), val_f(cost));
            Value::Object(x)
        })
        .collect()
}

/// Every window that ran out since a day, the newest first: what it had allowed, who spent it and how long until the
/// next one.
pub fn history(
    con: &Connection,
    c_expr: &str,
    since: &str,
    agent: impl Fn(&str) -> bool,
) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for h in each(con, "*")?.iter().rev() {
        let at = to_local(h.at).format("%Y-%m-%dT%H:%M").to_string();
        let src = agent_of_window(&h.kind);
        if at.as_str() < since || !agent(src) {
            continue;
        }
        let rows = spent(con, c_expr, h)?;
        let (sessions, models) = (by(&rows, &["session", "title"]), by(&rows, &["model"]));
        let n = sessions.len() as i64;
        let top = |list: Vec<Value>| Value::Array(list.into_iter().take(LISTED).collect());
        out.push(obj! {
            "at" => val_s(&at),
            "src" => val_s(src),
            "kind" => val_s(&h.kind),
            "wait_min" => val_i((h.start + span_for(&h.kind) - h.at).num_minutes()),
            "cost" => val_f(rows.iter().map(|r| f_of(r, "cost")).sum()),
            "sessions_n" => val_i(n),
            "sessions" => top(sessions),
            "models" => top(models),
        });
    }
    Ok(out)
}
